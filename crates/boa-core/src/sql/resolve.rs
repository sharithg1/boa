//! Name resolution over a console's SQL, for the editor's navigation:
//!
//! - [`definition_at`]: what the name at a caret refers to (Go to
//!   Declaration): a table, view or column of the catalog, a schema, or an
//!   alias, CTE or output column declared in the statement;
//! - [`describe`]: what the editor's hover card says about a catalog
//!   target (a column's type, a table's size);
//! - [`unresolved`]: table and column references that name nothing in the
//!   loaded catalog (the editor's warnings);
//! - [`usages_at`]: the names in the statement that refer to the same thing
//!   as the one at the caret (usage highlights);
//! - [`rename_ranges`]: every occurrence of an alias or CTE in its statement
//!   (in-place rename).
//!
//! It reuses completion's lexer and scope (`complete.rs`): the tables a
//! statement refers to (with aliases, schema qualification and the search
//! path) and its CTEs. No parser, so the warnings are deliberately timid:
//! they only flag what is certainly wrong. A name is never flagged when its
//! schema's catalog is not loaded, when it is a CTE, an alias, a function, a
//! `pg_catalog` / `information_schema` object, or a table the script creates
//! (or alters) itself; unqualified columns only in single-level statements
//! whose every table is known. When in doubt, nothing is flagged.
//!
//! Offsets are bytes, as everywhere in [`crate::sql`].

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::complete::{
    Catalog, Cte, Ref, Tok, TokType, closing_paren, enclosing_parens, find_table, get, is_name,
    is_name_or_word, is_punct, is_word, lex_in, scope,
};
use super::dialect::Dialect;
use crate::model::{Schema, Table, TableKind};

/// Where unqualified names are looked up, and the dialect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveOptions {
    /// The console's default schema (searched after `search_path`).
    pub default_schema: Option<String>,
    /// Schemas whose tables need no qualifier (Postgres search_path).
    /// [`unresolved`] flags unqualified tables only when all of them are
    /// loaded; empty when unknown (never flags them).
    pub search_path: Vec<String>,
    pub dialect: Dialect,
}

impl Default for ResolveOptions {
    fn default() -> Self {
        Self {
            default_schema: None,
            search_path: vec!["public".to_owned()],
            dialect: Dialect::Postgres,
        }
    }
}

/// What a name declared in the statement is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocalKind {
    /// A table alias (`FROM orders o`).
    Alias,
    /// A CTE (`WITH totals AS (…)`).
    Cte,
    /// An output column (`sum(total) AS revenue`).
    Output,
}

/// What a name refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A schema of the catalog (names as the catalog has them).
    Schema { schema: String },
    /// A table or view of the catalog.
    Table {
        schema: String,
        table: String,
        kind: TableKind,
    },
    /// A column of a table or view of the catalog.
    Column {
        schema: String,
        table: String,
        kind: TableKind,
        column: String,
    },
    /// A name declared in the statement: its declaration's byte range.
    Local {
        kind: LocalKind,
        range: Range<usize>,
    },
}

/// The name at a caret and what it refers to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    /// The name's byte range (quotes included).
    pub origin: Range<usize>,
    pub target: Target,
}

/// A reference that names nothing in the loaded catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub range: Range<usize>,
    pub message: String,
}

/// System columns every Postgres table has.
const SYSTEM_COLUMNS: &[&str] = &["oid", "ctid", "xmin", "xmax", "cmin", "cmax", "tableoid"];

/// Bare words that are values, fields or clause words rather than columns,
/// and that the keyword list doesn't have.
const NOT_COLUMNS: &[&str] = &[
    "excluded",
    "new",
    "old",
    "of",
    "current_date",
    "current_time",
    "current_timestamp",
    "localtime",
    "localtimestamp",
    "current_user",
    "session_user",
    "system_user",
    "user",
    "current_role",
    "current_schema",
    "current_catalog",
    "default",
    "epoch",
    "year",
    "month",
    "day",
    "hour",
    "minute",
    "second",
    "milliseconds",
    "microseconds",
    "week",
    "quarter",
    "dow",
    "doy",
    "isodow",
    "isoyear",
    "julian",
    "century",
    "decade",
    "millennium",
    "timezone",
    "timezone_hour",
    "timezone_minute",
    "both",
    "leading",
    "trailing",
    "nothing",
    "ordinality",
    "unbounded",
    "preceding",
    "following",
    "current",
    "row",
    "rows",
    "range",
    "groups",
    "ties",
    "others",
    "nulls",
    "first",
    "last",
    "any",
    "some",
    "all",
    "array",
    "true",
    "false",
    "null",
    "unknown",
    "conflict",
    "sysdate",
    // FOR [NO KEY] UPDATE / SHARE [SKIP LOCKED | NOWAIT]
    "no",
    "key",
    "share",
    "skip",
    "locked",
    "nowait",
];

/// A name or quoted identifier token (keywords included).
fn is_ident_tok(t: &Tok<'_>) -> bool {
    matches!(t.ty, TokType::Word | TokType::Ident)
}

fn range(t: &Tok<'_>) -> Range<usize> {
    t.start..t.end
}

fn has_column(t: &Table, name: &str) -> bool {
    t.columns.iter().any(|c| c.name.to_lowercase() == name)
}

/// A name token's identity (see `Stmt::keys`): a quoted name exactly as
/// spelled, a bare one folded the dialect's way.
fn name_key(sql: &str, t: &Tok<'_>, dialect: Dialect) -> String {
    match t.ty {
        TokType::Ident => {
            let quote = sql[t.start..].chars().next().unwrap_or('"');
            let inner = sql
                .get(t.start + 1..if t.open { t.end } else { t.end - 1 })
                .unwrap_or_default();
            inner.replace(&format!("{quote}{quote}"), &quote.to_string())
        }
        _ => dialect.fold(&t.name),
    }
}

/// The type of `CAST(x AS type)` starts at token `k`.
fn is_cast_type(toks: &[Tok<'_>], parens: &[Option<usize>], k: usize) -> bool {
    is_word(get(toks, k as isize - 1), &["as"])
        && parens[k].is_some_and(|p| is_word(get(toks, p as isize - 1), &["cast", "try_cast"]))
}

/// The query a token belongs to: the parenthesis around it (None: the
/// statement itself) and which branch of its UNION / INTERSECT / EXCEPT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Scope {
    paren: Option<usize>,
    branch: usize,
}

/// The branch of what follows a set operation's last branch: its ORDER BY,
/// LIMIT… belong to the whole, and see only the first branch's outputs.
const TAIL: usize = usize::MAX;

/// Each token's [`Scope`]. Only parentheses holding a query make one, not
/// those of an expression, a function call or a list.
fn scopes(toks: &[Tok<'_>], parens: &[Option<usize>], dialect: Dialect) -> Vec<Scope> {
    const QUERY: &[&str] = &[
        "select", "with", "values", "update", "insert", "delete", "merge", "table",
    ];
    let holds_query = |p: usize| {
        let first = (p + 1..toks.len()).find(|&i| !is_punct(toks.get(i), "("));
        first.is_some_and(|i| is_word(toks.get(i), QUERY))
    };
    let mut branches: HashMap<Option<usize>, usize> = HashMap::new();
    (0..toks.len())
        .map(|k| {
            let mut paren = parens[k];
            while let Some(p) = paren.filter(|&p| !holds_query(p)) {
                paren = parens[p];
            }
            let branch = branches.entry(paren).or_default();
            if parens[k] == paren && *branch != TAIL {
                let t = toks.get(k);
                if is_word(t, &["union", "intersect", "except"])
                    || (dialect.is_snowflake() && is_word(t, &["minus"]))
                {
                    *branch += 1;
                } else if *branch > 0 && is_word(t, &["order", "limit", "offset", "fetch"]) {
                    *branch = TAIL;
                }
            }
            Scope {
                paren,
                branch: *branch,
            }
        })
        .collect()
}

/// One statement, analysed.
struct Stmt<'a, 's> {
    /// Its tokens, comments dropped.
    toks: Vec<Tok<'a>>,
    refs: Vec<Ref<'s>>,
    ctes: Vec<Cte>,
    /// `expr AS name` output columns: the name tokens.
    outputs: Vec<usize>,
    /// Names declared some other way, that nothing resolves to: a derived
    /// table's or a function's alias, an output alias without AS. They still
    /// hide a name of an outer query.
    others: Vec<usize>,
    /// Each token's innermost enclosing `(` (None: top level).
    parens: Vec<Option<usize>>,
    scopes: Vec<Scope>,
    /// Each token's identity as a name: a quoted one exactly as spelled, a
    /// bare one folded (`x` and `"x"` are one name in Postgres, `"X"`
    /// another). Locals (aliases, CTEs, outputs) are matched by it.
    keys: Vec<String>,
    dialect: Dialect,
}

impl<'a, 's> Stmt<'a, 's> {
    fn new(toks: Vec<Tok<'a>>, cat: &Catalog<'s>, sql: &str, dialect: Dialect) -> Self {
        let (refs, ctes) = scope(&toks, cat);
        let keys = toks.iter().map(|t| name_key(sql, t, dialect)).collect();
        let parens = enclosing_parens(&toks);
        let scopes = scopes(&toks, &parens, dialect);
        let mut stmt = Self {
            toks,
            refs,
            ctes,
            outputs: Vec::new(),
            others: Vec::new(),
            parens,
            scopes,
            keys,
            dialect,
        };
        let declared: Vec<usize> = (1..stmt.toks.len()).filter(|&k| stmt.declares(k)).collect();
        for k in declared {
            let output = is_word(stmt.toks.get(k - 1), &["as"])
                && stmt.parens[k] == stmt.scopes[k].paren
                && !is_punct(stmt.toks.get(k + 1), "(")
                && !stmt.in_from(k);
            if output {
                stmt.outputs.push(k);
            } else {
                stmt.others.push(k);
            }
        }
        // `WITH users AS (SELECT … FROM users)`: the table, not the CTE.
        // (Snowflake lets a CTE read itself without RECURSIVE: left unknown.)
        for i in 0..stmt.refs.len() {
            let r = &stmt.refs[i];
            if r.cte
                && !dialect.is_snowflake()
                && stmt.ref_cte(r).is_none()
                && let Some((schema, table)) = find_table(cat, std::slice::from_ref(&r.name))
            {
                let r = &mut stmt.refs[i];
                (r.cte, r.schema, r.table) = (false, Some(schema), Some(table));
            }
        }
        stmt
    }

    /// Whether the name at `k` is declared there, by AS or by following a
    /// value or a name (`count(*) n`, `(SELECT …) s`), and isn't a
    /// reference's own or a CTE.
    fn declares(&self, k: usize) -> bool {
        let t = &self.toks;
        let before = t.get(k - 1);
        let by_as = is_word(before, &["as"]);
        let after_paren = is_punct(before, ")");
        is_name(t.get(k))
            && (by_as
                || after_paren
                || is_punct(before, "]")
                || is_name(before)
                || before.is_some_and(|b| matches!(b.ty, TokType::Number | TokType::String))
                || is_word(before, &["end", "null", "true", "false"]))
            && !is_punct(t.get(k + 1), ".")
            // `AS s(a, b)`, `(SELECT …) s(a, b)`; else a function call.
            && (by_as || after_paren || !is_punct(t.get(k + 1), "("))
            && !is_cast_type(t, &self.parens, k)
            && !self.is_label(k)
            && !self.ctes.iter().any(|c| c.tok == k)
            && !self
                .refs
                .iter()
                .any(|r| r.alias_tok == Some(k) || r.parts.contains(&k))
    }

    /// A word that only looks like a name: a named argument (`days => 1`),
    /// `extract(day FROM …)`, a collation, a window or a constraint.
    fn is_label(&self, k: usize) -> bool {
        let t = &self.toks;
        let (before, after) = (get(t, k as isize - 1), t.get(k + 1));
        (is_punct(after, "=") && is_punct(t.get(k + 2), ">"))
            || (is_punct(after, ":") && is_punct(t.get(k + 2), "="))
            || (is_punct(before, "(") && is_word(after, &["from"]))
            || is_word(before, &["collate", "constraint", "window", "over"])
    }

    /// How many queries out from token `k` the scope `scope` is: 0 its own,
    /// 1 the one around it… None when `k` can't see it (another subquery, a
    /// CTE's body, another branch of a UNION).
    fn reach(&self, k: usize, scope: Scope) -> Option<usize> {
        let mut at = self.scopes[k];
        let mut n = 0;
        while at != scope {
            at = self.scopes[at.paren?];
            n += 1;
        }
        Some(n)
    }

    /// How far out the reference `r` is from token `k` ([`Self::reach`]).
    fn ref_reach(&self, k: usize, r: &Ref<'s>) -> Option<usize> {
        self.reach(k, self.scopes[*r.parts.first()?])
    }

    /// The reference matching `pred` that token `k` sees, and how far out:
    /// the innermost query's (an inner name shadows an outer one).
    fn visible(&self, k: usize, pred: impl Fn(&Ref<'s>) -> bool) -> Option<(usize, &Ref<'s>)> {
        self.refs
            .iter()
            .filter(|r| pred(r))
            .filter_map(|r| Some((self.ref_reach(k, r)?, r)))
            .min_by_key(|(n, _)| *n)
    }

    /// The FROM item the name at `k` stands for: the innermost one with that
    /// alias, or that name and no alias. None when something unknown of that
    /// name hides it ([`Self::hidden`]).
    fn source(&self, k: usize, qualifier: bool) -> Option<&Ref<'s>> {
        let (n, r) = self.named(k)?;
        (!self.hidden(k, n, qualifier)).then_some(r)
    }

    /// The innermost FROM item called like token `k`, and how far out it is.
    fn named(&self, k: usize) -> Option<(usize, &Ref<'s>)> {
        let name = self.name(k);
        self.visible(k, |r| match r.alias_tok {
            Some(a) => self.same(a, k),
            None if r.cte => r.parts.last().is_some_and(|&p| self.same(p, k)),
            None => r.name == name,
        })
    }

    /// Whether one of the `others` called like token `k` is at most `n`
    /// queries out. An output alias doesn't hide a name from a qualifier.
    fn hidden(&self, k: usize, n: usize, qualifier: bool) -> bool {
        self.others.iter().any(|&o| {
            self.same(o, k)
                && (!qualifier || self.in_from(o))
                && self.reach(k, self.scopes[o]).is_some_and(|m| m <= n)
        })
    }

    /// The clause token `k` is in, in its own query: `select`, `where`,
    /// `order`… (the last clause keyword before it at that query's level).
    fn clause(&self, k: usize) -> Option<&str> {
        const CLAUSES: &[&str] = &[
            "select",
            "from",
            "where",
            "group",
            "having",
            "order",
            "qualify",
            "window",
            "limit",
            "offset",
            "returning",
            "set",
            "values",
            "on",
            "join",
        ];
        (0..k)
            .rev()
            .find(|&i| {
                self.parens[i] == self.scopes[k].paren
                    && is_word(self.toks.get(i), CLAUSES)
                    // DISTINCT ON (…), IS DISTINCT FROM, WITHIN GROUP (…)
                    && !is_word(get(&self.toks, i as isize - 1), &["distinct", "within"])
            })
            .map(|i| self.toks[i].name.as_ref())
    }

    fn in_from(&self, k: usize) -> bool {
        matches!(self.clause(k), Some("from" | "join" | "on"))
    }

    /// Whether the bare name at `k` may be the output column `o`: in the
    /// ORDER BY, GROUP BY, HAVING or QUALIFY of the same query (not in the
    /// expression that defines it, nor WHERE).
    fn sees_output(&self, k: usize, o: usize) -> bool {
        let (at, of) = (self.scopes[k], self.scopes[o]);
        at.paren == of.paren
            && (at.branch == of.branch || (at.branch == TAIL && of.branch == 0))
            && matches!(
                self.clause(k),
                Some("group" | "having" | "order" | "qualify")
            )
    }

    /// Whether the name at `k` is a whole ORDER BY item (parentheses aside):
    /// in an expression, Postgres only reads input columns.
    fn whole_item(&self, k: usize) -> bool {
        const AFTER: &[&str] = &[
            "asc", "desc", "nulls", "using", "limit", "offset", "fetch", "for",
        ];
        let t = &self.toks;
        let (mut a, mut b) = (k, k + 1);
        while a > 0 && is_punct(t.get(a - 1), "(") && is_punct(t.get(b), ")") {
            (a, b) = (a - 1, b + 1);
        }
        let before = get(t, a as isize - 1);
        let after = t.get(b);
        self.parens[a] == self.scopes[k].paren
            && (is_word(before, &["by"]) || is_punct(before, ","))
            && (after.is_none()
                || is_punct(after, ",")
                || is_punct(after, ")")
                || is_word(after, AFTER))
    }

    fn name(&self, k: usize) -> &str {
        &self.toks[k].name
    }

    fn local(&self, kind: LocalKind, k: usize) -> Target {
        Target::Local {
            kind,
            range: range(&self.toks[k]),
        }
    }

    /// The first and last name tokens of the dotted name around `k`.
    fn chain(&self, k: usize) -> (usize, usize) {
        let t = &self.toks;
        let mut a = k;
        while a >= 2 && is_punct(t.get(a - 1), ".") && is_name_or_word(t.get(a - 2)) {
            a -= 2;
        }
        let mut b = k;
        while is_punct(t.get(b + 1), ".") && is_name_or_word(t.get(b + 2)) {
            b += 2;
        }
        (a, b)
    }

    /// Whether token `a` and token `b` spell the same name.
    fn same(&self, a: usize, b: usize) -> bool {
        self.keys[a] == self.keys[b]
    }

    /// The CTE named like token `k` that `k` sees: the innermost WITH around
    /// it (a nested WITH shadows an outer one).
    fn cte_at(&self, k: usize) -> Option<&Cte> {
        self.ctes
            .iter()
            .filter(|c| self.same(c.tok, k) && self.after_cte(c, k))
            .filter_map(|c| {
                let with = self.scopes[c.tok].paren;
                let mut at = self.scopes[k].paren;
                let mut n = 0;
                while at != with {
                    at = self.scopes[at?].paren;
                    n += 1;
                }
                Some((n, c))
            })
            .min_by_key(|(n, _)| *n)
            .map(|(_, c)| c)
    }

    /// Whether `c` is declared by token `k`: after its body, or anywhere in
    /// a WITH RECURSIVE.
    fn after_cte(&self, c: &Cte, k: usize) -> bool {
        let t = &self.toks;
        let recursive = (0..c.tok)
            .rev()
            .find(|&i| self.parens[i] == self.parens[c.tok] && is_word(t.get(i), &["with"]))
            .is_some_and(|i| is_word(t.get(i + 1), &["recursive"]));
        recursive
            || (c.tok..t.len())
                .find(|&i| self.parens[i] == self.parens[c.tok] && is_word(t.get(i), &["as"]))
                .and_then(|i| (i..t.len()).find(|&i| is_punct(t.get(i), "(")))
                .and_then(|open| closing_paren(t, open))
                .is_some_and(|close| k > close)
    }

    /// The CTE a reference to one reads.
    fn ref_cte(&self, r: &Ref<'s>) -> Option<&Cte> {
        self.cte_at(*r.parts.last()?)
    }

    /// What a qualifier (`o` of `o.id`, `public.orders` of
    /// `public.orders.id`; its name tokens) stands for. `k`: the token it
    /// is used at (names are scoped).
    fn qualifier(&self, q: &[usize], k: usize) -> Option<Qual<'s>> {
        match *q {
            [q] => {
                let r = self.source(q, true)?;
                let cte = || self.ref_cte(r).map(|c| c.tok);
                match r.alias_tok {
                    Some(tok) => Some(Qual::Alias {
                        tok,
                        table: table_of(r),
                        cte: if r.cte { cte() } else { None },
                    }),
                    None if r.cte => cte().map(Qual::Cte),
                    None => table_of(r).map(|(s, t)| Qual::Table(s, t)),
                }
            }
            [s, q] => {
                let (s, name) = (self.name(s), self.name(q));
                let (_, r) = self.visible(k, |r| {
                    r.alias.is_none()
                        && r.name == name
                        && r.schema.is_some_and(|x| x.to_lowercase() == s)
                })?;
                table_of(r).map(|(s, t)| Qual::Table(s, t))
            }
            _ => None,
        }
    }

    /// What the name token at `k` refers to. `declarations`: a declaration
    /// (alias, CTE, output column) refers to itself, as for usages; else an
    /// alias declaration refers to its table, and the others to nothing.
    fn target(&self, k: usize, declarations: bool) -> Option<Target> {
        let t = self.toks.get(k)?;
        if !is_ident_tok(t) {
            return None;
        }
        if self.ctes.iter().any(|c| c.tok == k) {
            return declarations.then(|| self.local(LocalKind::Cte, k));
        }
        if self.outputs.contains(&k) {
            return declarations.then(|| self.local(LocalKind::Output, k));
        }
        for r in &self.refs {
            if r.alias_tok == Some(k) {
                if declarations {
                    return Some(self.local(LocalKind::Alias, k));
                }
                return self.ref_target(r);
            }
            if let Some(i) = r.parts.iter().position(|&p| p == k) {
                let n = r.parts.len();
                return if i + 1 == n {
                    self.ref_target(r)
                } else if i + 2 == n {
                    r.schema.map(|s| Target::Schema {
                        schema: s.to_owned(),
                    })
                } else {
                    None
                };
            }
        }
        let (a, b) = self.chain(k);
        // A function call, a type after `::` or in CAST(x AS type), a field
        // of `(row).field`.
        let before = get(&self.toks, a as isize - 1);
        if is_punct(self.toks.get(b + 1), "(")
            || is_punct(before, ":")
            || is_punct(before, ".")
            || is_cast_type(&self.toks, &self.parens, a)
            || self.is_label(k)
            || self.others.contains(&k)
        {
            return None;
        }
        let parts: Vec<usize> = (a..=b).step_by(2).collect();
        let i = (k - a) / 2;
        // `x.*`: every name is a qualifier.
        let star = is_punct(self.toks.get(b + 1), ".");
        let last = parts.len() - usize::from(!star);
        if last == 0 {
            if !is_name(Some(t)) {
                return None;
            }
            return self.bare(k);
        }
        if i == last {
            let column = self.name(parts[last]);
            return match self.qualifier(&parts[..last], k)? {
                Qual::Alias {
                    table: Some((s, tbl)),
                    ..
                }
                | Qual::Table(s, tbl) => column_target(s, tbl, column),
                // A CTE's column: Go to Declaration goes to the CTE, but it
                // isn't the CTE (its usages, its rename).
                Qual::Alias { cte: Some(c), .. } | Qual::Cte(c) => {
                    (!declarations).then(|| self.local(LocalKind::Cte, c))
                }
                Qual::Alias { .. } => None,
            };
        }
        if i + 1 == last {
            return match self.qualifier(&parts[..=i], k)? {
                Qual::Alias { tok, .. } => Some(self.local(LocalKind::Alias, tok)),
                Qual::Cte(c) => Some(self.local(LocalKind::Cte, c)),
                Qual::Table(s, tbl) => Some(table_target(s, tbl)),
            };
        }
        // The schema of schema.table.column.
        let q = self.qualifier(&parts[i..=i + 1], k)?;
        match q {
            Qual::Table(s, _) => Some(Target::Schema {
                schema: s.to_owned(),
            }),
            _ => None,
        }
    }

    fn ref_target(&self, r: &Ref<'s>) -> Option<Target> {
        if r.cte {
            return self.ref_cte(r).map(|c| self.local(LocalKind::Cte, c.tok));
        }
        table_of(r).map(|(s, t)| table_target(s, t))
    }

    /// The bare name at `k` in an expression, as SQL resolves it: in ORDER
    /// BY an output column first; else a column of the tables `k` sees
    /// (innermost query first); then an output column (GROUP BY, HAVING,
    /// QUALIFY), an alias, CTE or table (a whole-row reference). Those last
    /// ones only when every table `k` sees has known columns: else the name
    /// may be a column nobody knows, and it is left unresolved.
    fn bare(&self, k: usize) -> Option<Target> {
        let name = self.name(k);
        let ordering = self.clause(k) == Some("order");
        let output = self
            .outputs
            .iter()
            .copied()
            .find(|&o| self.same(o, k) && self.sees_output(k, o));
        if let Some(o) = output.filter(|_| ordering && self.whole_item(k)) {
            return Some(self.local(LocalKind::Output, o));
        }
        // How far out the nearest FROM item with unknown columns is.
        let unknown = self
            .refs
            .iter()
            .filter(|r| r.table.is_none())
            .filter_map(|r| self.ref_reach(k, r))
            .chain(
                self.others
                    .iter()
                    .filter(|&&o| self.in_from(o))
                    .filter_map(|&o| self.reach(k, self.scopes[o])),
            )
            .min();
        let column = self
            .refs
            .iter()
            .filter_map(|r| {
                let (s, t) = table_of(r)?;
                Some((self.ref_reach(k, r)?, column_target(s, t, name)?))
            })
            .min_by_key(|(n, _)| *n);
        if let Some((n, column)) = column {
            // A nearer item may have the column; and in an ORDER BY
            // expression, only Postgres is sure to prefer the input column.
            let sure = unknown.is_none_or(|u| n <= u)
                && !(ordering && output.is_some() && self.dialect.is_snowflake());
            return sure.then_some(column);
        }
        if unknown.is_some() {
            return None;
        }
        if let Some(o) = output {
            return Some(self.local(LocalKind::Output, o));
        }
        let r = self.source(k, false)?;
        match r.alias_tok {
            Some(a) => Some(self.local(LocalKind::Alias, a)),
            None => self.ref_target(r),
        }
    }

    /// Whether the name at `k`, spelled like a local `kind` but not resolved
    /// to it, might still be it: a rename that left it out could break the
    /// statement.
    fn may_be(&self, k: usize, kind: LocalKind) -> bool {
        let t = &self.toks;
        if !is_name(t.get(k)) || self.is_label(k) || self.others.contains(&k) {
            return false;
        }
        if let Some(r) = self.refs.iter().find(|r| r.parts.contains(&k)) {
            // Snowflake: a CTE that may read itself.
            return kind == LocalKind::Cte
                && r.cte
                && self.ref_cte(r).is_none()
                && self.dialect.is_snowflake();
        }
        let resolved = self.target(k, true);
        if kind == LocalKind::Output {
            // JOIN … USING (id) joins on both sides' column.
            let using = self.parens[k].is_some_and(|p| is_word(get(t, p as isize - 1), &["using"]));
            if using {
                return true;
            }
        }
        let (a, b) = self.chain(k);
        let before = get(t, a as isize - 1);
        let path = is_punct(before, ":")
            && (self.dialect.is_snowflake() || is_punct(get(t, a as isize - 2), ":"));
        if resolved.is_some()
            || path
            || is_punct(t.get(b + 1), "(")
            || is_cast_type(t, &self.parens, a)
        {
            return false;
        }
        let dotted = is_punct(get(t, k as isize - 1), ".");
        match kind {
            LocalKind::Alias | LocalKind::Cte => {
                // A nearer derived table's or function's alias: not it.
                !dotted && !self.named(k).is_some_and(|(n, _)| self.hidden(k, n, true))
            }
            LocalKind::Output => {
                // `x.v` of a known table is that table's (or an error).
                let parts: Vec<usize> = (a..k).step_by(2).collect();
                !is_punct(t.get(k + 1), ".")
                    && !matches!(
                        self.qualifier(&parts, k),
                        Some(Qual::Table(..) | Qual::Alias { table: Some(_), .. })
                    )
            }
        }
    }
}

/// What a qualifier stands for.
enum Qual<'s> {
    /// A table alias: its token, and its table or CTE (`cte`: the CTE's token).
    Alias {
        tok: usize,
        table: Option<(&'s str, &'s Table)>,
        cte: Option<usize>,
    },
    Cte(usize),
    Table(&'s str, &'s Table),
}

fn table_of<'s>(r: &Ref<'s>) -> Option<(&'s str, &'s Table)> {
    Some((r.schema?, r.table?))
}

fn table_target(schema: &str, t: &Table) -> Target {
    Target::Table {
        schema: schema.to_owned(),
        table: t.name.clone(),
        kind: t.kind,
    }
}

fn column_target(schema: &str, t: &Table, column: &str) -> Option<Target> {
    let c = t.columns.iter().find(|c| c.name.to_lowercase() == column)?;
    Some(Target::Column {
        schema: schema.to_owned(),
        table: t.name.clone(),
        kind: t.kind,
        column: c.name.clone(),
    })
}

/// The statements' token index ranges (split at `;`, the `;` left out).
fn statement_ranges(toks: &[Tok<'_>]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut lo = 0;
    for (i, t) in toks.iter().enumerate() {
        if is_punct(Some(t), ";") {
            out.push(lo..i);
            lo = i + 1;
        }
    }
    out.push(lo..toks.len());
    out
}

fn without_comments<'a>(toks: &[Tok<'a>]) -> Vec<Tok<'a>> {
    toks.iter()
        .filter(|t| t.ty != TokType::Comment)
        .cloned()
        .collect()
}

/// The statement around the name at byte `pos` (inside it, or just after it)
/// and the name's index in it.
fn at<'a, 's>(
    sql: &str,
    toks: &[Tok<'a>],
    pos: usize,
    cat: &Catalog<'s>,
    dialect: Dialect,
) -> Option<(Stmt<'a, 's>, usize)> {
    let g = toks
        .iter()
        .position(|t| is_ident_tok(t) && t.start <= pos && pos < t.end)
        .or_else(|| toks.iter().position(|t| is_ident_tok(t) && t.end == pos))?;
    let r = statement_ranges(toks)
        .into_iter()
        .find(|r| r.contains(&g))?;
    let start = toks[g].start;
    let stmt = Stmt::new(without_comments(&toks[r]), cat, sql, dialect);
    let k = stmt.toks.iter().position(|t| t.start == start)?;
    Some((stmt, k))
}

fn catalog<'s>(schemas: &'s [Schema], opts: &'s ResolveOptions) -> Catalog<'s> {
    Catalog {
        schemas,
        search_path: &opts.search_path,
        default_schema: opts.default_schema.as_deref(),
    }
}

/// What the name at byte `pos` of `sql` refers to (Go to Declaration).
/// None off a name, or when it refers to nothing known (a function, a
/// keyword, a table of a schema that isn't loaded…). On an alias's
/// declaration, its table.
pub fn definition_at(
    sql: &str,
    pos: usize,
    schemas: &[Schema],
    opts: &ResolveOptions,
) -> Option<Definition> {
    let cat = catalog(schemas, opts);
    let toks = lex_in(sql, opts.dialect);
    let (stmt, k) = at(sql, &toks, pos, &cat, opts.dialect)?;
    let target = stmt.target(k, false)?;
    Some(Definition {
        origin: range(&stmt.toks[k]),
        target,
    })
}

/// The hover card of a catalog target, as markdown: a column's type and
/// constraints and its table, a table's kind and size, a schema's tables.
/// None for a local name, or when the catalog doesn't have the target.
pub fn describe(target: &Target, schemas: &[Schema]) -> Option<String> {
    let schema_of = |name: &str| schemas.iter().find(|s| s.name == name);
    let table_of =
        |schema: &str, table: &str| schema_of(schema)?.tables.iter().find(|t| t.name == table);
    match target {
        Target::Schema { schema } => {
            let s = schema_of(schema)?;
            Some(format!(
                "schema {}\n\n{}",
                code(schema),
                plural(s.tables.len(), "table", "tables")
            ))
        }
        Target::Table { schema, table, .. } => {
            let t = table_of(schema, table)?;
            let mut about = vec![plural(t.columns.len(), "column", "columns")];
            if t.kind == TableKind::Table && t.rows >= 0 {
                about.push(format!(
                    "~{} rows",
                    crate::grid::format::compact_count(t.rows as u64)
                ));
            }
            Some(format!(
                "{} {}\n\n{}",
                t.kind.as_str(),
                code(&format!("{schema}.{table}")),
                about.join(" · ")
            ))
        }
        Target::Column {
            schema,
            table,
            column,
            ..
        } => {
            let t = table_of(schema, table)?;
            let c = t.columns.iter().find(|c| &c.name == column)?;
            let mut line = format!("{} **{}**", code(&c.name), c.ty);
            if c.pk {
                line.push_str(" · primary key");
            } else if !c.nullable {
                line.push_str(" · not null");
            }
            if let Some(default) = c.default.as_deref().filter(|d| !d.is_empty()) {
                line.push_str(" · default ");
                line.push_str(&code(default));
            }
            Some(format!(
                "{line}\n\ncolumn of {} {}",
                t.kind.as_str(),
                code(&format!("{schema}.{table}"))
            ))
        }
        Target::Local { .. } => None,
    }
}

/// `text` as a markdown code span (names keep their underscores).
fn code(text: &str) -> String {
    if text.contains('`') {
        format!("`` {text} ``")
    } else {
        format!("`{text}`")
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The names of the statement that refer to what the name at `pos` refers
/// to, its declaration included, in order. Empty when it refers to nothing
/// known.
pub fn usages_at(
    sql: &str,
    pos: usize,
    schemas: &[Schema],
    opts: &ResolveOptions,
) -> Vec<Range<usize>> {
    let cat = catalog(schemas, opts);
    let toks = lex_in(sql, opts.dialect);
    let Some((stmt, k)) = at(sql, &toks, pos, &cat, opts.dialect) else {
        return Vec::new();
    };
    let Some(target) = stmt.target(k, true) else {
        return Vec::new();
    };
    (0..stmt.toks.len())
        .filter(|&i| stmt.target(i, true).as_ref() == Some(&target))
        .map(|i| range(&stmt.toks[i]))
        .collect()
}

/// Every occurrence of the alias, CTE or output column at `pos` in its
/// statement (declaration included), for renaming it in place. None when the
/// name at `pos` isn't one, or when the statement has the same name somewhere
/// it can't tell apart (a CTE's output read through the CTE, a column of a
/// table that isn't loaded): renaming only some would break the query.
pub fn rename_ranges(
    sql: &str,
    pos: usize,
    schemas: &[Schema],
    opts: &ResolveOptions,
) -> Option<Vec<Range<usize>>> {
    let cat = catalog(schemas, opts);
    let toks = lex_in(sql, opts.dialect);
    let (stmt, k) = at(sql, &toks, pos, &cat, opts.dialect)?;
    let target = stmt.target(k, true)?;
    let Target::Local { kind, .. } = target else {
        return None;
    };
    // NATURAL JOIN joins on output names without naming them.
    if kind == LocalKind::Output && stmt.toks.iter().any(|t| is_word(Some(t), &["natural"])) {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..stmt.toks.len() {
        if stmt.target(i, true).as_ref() == Some(&target) {
            out.push(range(&stmt.toks[i]));
        } else if stmt.same(i, k) && stmt.may_be(i, kind) {
            return None;
        }
    }
    Some(out)
}

// --- warnings ---------------------------------------------------------------

/// Tables the script makes or changes itself (lower-cased last names):
/// `CREATE [TEMP …] TABLE / VIEW name`, `SELECT … INTO name`,
/// `ALTER TABLE name`, `… RENAME TO name`. Their columns are unknown.
fn script_tables(toks: &[Tok<'_>]) -> HashSet<String> {
    const MODIFIERS: &[&str] = &[
        "or",
        "replace",
        "global",
        "local",
        "temp",
        "temporary",
        "unlogged",
        "transient",
        "volatile",
        "materialized",
        "recursive",
        "secure",
        "external",
        "foreign",
        "table",
        "view",
        "if",
        "not",
        "exists",
        "only",
    ];
    let mut out = HashSet::new();
    let name_at = |j: usize| -> Option<String> {
        let mut j = j;
        while is_word(toks.get(j), MODIFIERS) {
            j += 1;
        }
        if !is_name(toks.get(j)) {
            return None;
        }
        while is_punct(toks.get(j + 1), ".") && is_name_or_word(toks.get(j + 2)) {
            j += 2;
        }
        Some(toks[j].name.to_string())
    };
    for (k, t) in toks.iter().enumerate() {
        if t.ty != TokType::Word {
            continue;
        }
        let name = match t.name.as_ref() {
            // The created object's kind must come before its name.
            "create" => {
                let mut j = k + 1;
                while is_word(toks.get(j), MODIFIERS) && !is_word(toks.get(j), &["table", "view"]) {
                    j += 1;
                }
                if !is_word(toks.get(j), &["table", "view"]) {
                    continue;
                }
                name_at(j)
            }
            "alter" if is_word(toks.get(k + 1), &["table", "view"]) => name_at(k + 1),
            "into" if !is_word(get(toks, k as isize - 1), &["insert", "merge", "copy"]) => {
                name_at(k + 1)
            }
            "to" if is_word(get(toks, k as isize - 1), &["rename"]) => name_at(k + 1),
            _ => None,
        };
        out.extend(name);
    }
    out
}

/// Where the checked part of a statement starts, and its kind: `EXPLAIN …`
/// checks its statement; `CREATE … AS SELECT` from its query.
fn body(stmt: &[Tok<'_>]) -> Option<(usize, String)> {
    let mut k = 0;
    if is_word(stmt.first(), &["explain"]) {
        k = 1;
        while is_word(stmt.get(k), &["analyze", "analyse", "verbose"]) {
            k += 1;
        }
        if is_punct(stmt.get(k), "(") {
            k = super::complete::closing_paren(stmt, k)? + 1;
        }
    }
    let first = stmt.get(k).filter(|t| t.ty == TokType::Word)?;
    match first.name.as_ref() {
        "select" | "with" | "insert" | "update" | "delete" | "table" | "values" => {
            Some((k, first.name.to_string()))
        }
        "create" => {
            let s = (k..stmt.len()).find(|&i| is_word(stmt.get(i), &["select"]))?;
            Some((s, "create".to_owned()))
        }
        _ => None,
    }
}

/// Table and column references of `sql` that name nothing in the loaded
/// catalog `schemas` (the introspected schemas only). Never flags what it
/// can't be sure of: see the module docs.
pub fn unresolved(sql: &str, schemas: &[Schema], opts: &ResolveOptions) -> Vec<Problem> {
    if schemas.is_empty() {
        return Vec::new();
    }
    let cat = catalog(schemas, opts);
    let toks = lex_in(sql, opts.dialect);
    let all = without_comments(&toks);
    let made = script_tables(&all);
    let loaded: HashSet<String> = schemas.iter().map(|s| s.name.to_lowercase()).collect();
    // The script moves the search path (SET search_path, Snowflake's USE):
    // unqualified names may live anywhere.
    let path_moved = all.iter().any(|t| {
        t.ty == TokType::Word
            && (t.name == "search_path" || (opts.dialect.is_snowflake() && t.name == "use"))
    });
    // Unqualified tables are judged only when every schema they may live in
    // is loaded (an empty path: never).
    let bare_tables = !opts.search_path.is_empty()
        && opts
            .search_path
            .iter()
            .all(|s| loaded.contains(&s.to_lowercase()))
        && !path_moved;
    let mut out = Vec::new();
    for r in statement_ranges(&toks) {
        let mut stmt = Stmt::new(without_comments(&toks[r]), &cat, sql, opts.dialect);
        if !bare_tables {
            // Where an unqualified table lives is a guess (completion's
            // any-schema fallback): its columns aren't checked.
            for r in stmt.refs.iter_mut().filter(|r| r.parts.len() == 1) {
                r.table = None;
            }
        }
        let Some((from, kind)) = body(&stmt.toks) else {
            continue;
        };
        let checker = Checker {
            sql,
            stmt: &stmt,
            from,
            made: &made,
            loaded: &loaded,
            dialect: opts.dialect,
        };
        checker.tables(bare_tables, &mut out);
        checker.qualified_columns(&mut out);
        if from == 0 && matches!(kind.as_str(), "select" | "insert" | "update" | "delete") {
            checker.bare_columns(&mut out);
        }
    }
    out.sort_by_key(|p| p.range.start);
    out.dedup_by_key(|p| p.range.start);
    out
}

struct Checker<'c, 'a, 's> {
    sql: &'c str,
    stmt: &'c Stmt<'a, 's>,
    /// The first token checked.
    from: usize,
    made: &'c HashSet<String>,
    loaded: &'c HashSet<String>,
    dialect: Dialect,
}

impl Checker<'_, '_, '_> {
    fn toks(&self) -> &[Tok<'_>] {
        &self.stmt.toks
    }

    /// Whether a reference reads a table that must exist (not a CTE, a
    /// function, a table the script makes, or an `INTO` that creates).
    fn reads_table(&self, r: &Ref<'_>) -> bool {
        if r.cte || r.parts.is_empty() || self.made.contains(&r.name) {
            return false;
        }
        let last = *r.parts.last().unwrap_or(&0);
        match r.clause.as_str() {
            "from" | "join" | "update" => !is_punct(self.toks().get(last + 1), "("),
            // INSERT INTO t; SELECT … INTO t creates it.
            "into" => is_word(
                get(self.toks(), r.parts[0] as isize - 2),
                &["insert", "merge"],
            ),
            _ => false,
        }
    }

    fn tables(&self, bare_tables: bool, out: &mut Vec<Problem>) {
        for r in &self.stmt.refs {
            if r.parts.first().is_none_or(|&p| p < self.from) || !self.reads_table(r) {
                continue;
            }
            if r.table.is_some() || r.name.starts_with("pg_") {
                continue;
            }
            let last = &self.toks()[*r.parts.last().unwrap_or(&0)];
            let shown = sql_text(self.sql, last);
            let message = match r.parts.as_slice() {
                [_] if bare_tables => format!("Unknown table {shown}"),
                [s, _] => {
                    let schema = self.toks()[*s].name.to_string();
                    if !self.loaded.contains(&schema)
                        || schema == "information_schema"
                        || schema.starts_with("pg_")
                    {
                        continue;
                    }
                    format!(
                        "Unknown table {shown} in schema {}",
                        sql_text(self.sql, &self.toks()[*s])
                    )
                }
                _ => continue,
            };
            out.push(Problem {
                range: range(last),
                message,
            });
        }
    }

    fn in_ref(&self, k: usize) -> bool {
        self.stmt
            .refs
            .iter()
            .any(|r| r.alias_tok == Some(k) || r.parts.contains(&k))
    }

    /// `alias.column` / `table.column` whose table is known and lacks the column.
    fn qualified_columns(&self, out: &mut Vec<Problem>) {
        let toks = self.toks();
        for k in self.from..toks.len() {
            if !is_ident_tok(&toks[k]) || self.in_ref(k) {
                continue;
            }
            let (a, b) = self.stmt.chain(k);
            if b != k || a == k {
                continue;
            }
            if is_punct(toks.get(k + 1), "(") || is_punct(get(toks, a as isize - 1), ":") {
                continue;
            }
            let parts: Vec<usize> = (a..b).step_by(2).collect();
            let column = self.stmt.name(k);
            let (schema, t) = match self.stmt.qualifier(&parts, k) {
                Some(Qual::Alias { table: Some(t), .. }) => t,
                Some(Qual::Table(s, t)) => (s, t),
                _ => continue,
            };
            if self.made.contains(&t.name.to_lowercase())
                || has_column(t, column)
                || SYSTEM_COLUMNS.contains(&column)
            {
                continue;
            }
            out.push(Problem {
                range: range(&toks[k]),
                message: format!(
                    "Unknown column {} in {} {}",
                    sql_text(self.sql, &toks[k]),
                    t.kind.as_str(),
                    self.dialect.qualified(schema, &t.name)
                ),
            });
        }
    }

    /// Whether unqualified columns can be checked: one level (a single
    /// SELECT, no CTE, LATERAL, derived table or `USING` table), and every
    /// table is a known table of the loaded catalog.
    fn bare_columns_checkable(&self) -> bool {
        let toks = self.toks();
        let words = |w: &str| {
            toks.iter()
                .filter(|t| t.ty == TokType::Word && t.name == w)
                .count()
        };
        if words("select") > 1 || words("with") > 0 || words("lateral") > 0 {
            return false;
        }
        let insert = is_word(toks.first(), &["insert"]);
        if !insert && words("values") > 0 {
            return false;
        }
        // `DELETE … USING t`, `MERGE … USING` (`JOIN … USING (col)` is fine).
        let using_table = toks.iter().enumerate().any(|(k, t)| {
            t.ty == TokType::Word && t.name == "using" && !is_punct(toks.get(k + 1), "(")
        });
        if using_table || self.stmt.refs.is_empty() {
            return false;
        }
        for r in &self.stmt.refs {
            if !self.reads_table(r) || r.table.is_none() {
                return false;
            }
            // `FROM t AS x(a, b)`: renamed columns.
            if !r.insert && is_punct(toks.get(r.end_tok as usize + 1), "(") {
                return false;
            }
        }
        // FROM / JOIN followed by `(`: a parenthesized join or a subquery.
        let parens = enclosing_parens(toks);
        for (k, t) in toks.iter().enumerate() {
            if is_word(Some(t), &["from", "join"]) && is_punct(toks.get(k + 1), "(") {
                return false;
            }
            // `FROM a JOIN b ON …, c`: a table the scope doesn't list.
            if is_punct(Some(t), ",")
                && parens[k].is_none()
                && self.after_from(k)
                && !self.stmt.refs.iter().any(|r| r.end_tok == k as isize - 1)
            {
                return false;
            }
        }
        true
    }

    /// Whether token `k` is in a FROM clause (after FROM, before the next
    /// clause), at the top level.
    fn after_from(&self, k: usize) -> bool {
        const ENDS: &[&str] = &[
            "where",
            "group",
            "having",
            "order",
            "limit",
            "offset",
            "window",
            "returning",
            "for",
            "on",
            "fetch",
            "qualify",
            "set",
        ];
        let toks = self.toks();
        let parens = enclosing_parens(toks);
        for i in (0..k).rev() {
            if parens[i].is_some() {
                continue;
            }
            if is_word(toks.get(i), ENDS) {
                // `JOIN b ON …, c` is still the FROM list.
                if toks[i].name == "on" {
                    return true;
                }
                return false;
            }
            if is_word(toks.get(i), &["from"]) {
                return true;
            }
        }
        false
    }

    /// Unqualified column names that no table of the statement has.
    fn bare_columns(&self, out: &mut Vec<Problem>) {
        if !self.bare_columns_checkable() {
            return;
        }
        let toks = self.toks();
        let mut columns: HashSet<String> = HashSet::new();
        let mut names: HashSet<&str> = HashSet::new();
        for r in &self.stmt.refs {
            if let Some(t) = r.table {
                columns.extend(t.columns.iter().map(|c| c.name.to_lowercase()));
            }
            names.insert(r.name.as_str());
            names.extend(r.alias.as_deref());
        }
        // Output names, with AS or without (`count(*) n`, `a b`).
        let mut declared: HashSet<&str> = HashSet::new();
        for k in 1..toks.len() {
            let prev = &toks[k - 1];
            let follows_value =
                matches!(prev.ty, TokType::Ident | TokType::Number | TokType::String)
                    || is_name(Some(prev))
                    || is_punct(Some(prev), ")")
                    || is_word(Some(prev), &["end", "null", "true", "false"]);
            let declares = is_word(Some(prev), &["as", "window"]) || follows_value;
            if declares && is_name(toks.get(k)) && !self.in_ref(k) {
                declared.insert(self.stmt.name(k));
            }
        }
        for k in self.from..toks.len() {
            let t = &toks[k];
            if !is_name(Some(t)) || self.in_ref(k) {
                continue;
            }
            let name = t.name.as_ref();
            let before = get(toks, k as isize - 1);
            let after = toks.get(k + 1);
            let skip = is_punct(before, ".")
                || is_punct(after, ".")
                || is_punct(after, "(")
                || is_punct(before, ":")
                || is_word(before, &["as", "collate", "constraint", "window", "over"])
                || (is_punct(after, "=") && is_punct(toks.get(k + 2), ">"))
                || (is_punct(before, "(") && is_word(after, &["from"]))
                || self.dialect.is_type(name)
                || NOT_COLUMNS.contains(&name)
                || SYSTEM_COLUMNS.contains(&name)
                || name.contains('$')
                || name.starts_with("pg_")
                || names.contains(name)
                || declared.contains(name)
                || columns.contains(name);
            if skip {
                continue;
            }
            out.push(Problem {
                range: range(t),
                message: format!("Unknown column {}", sql_text(self.sql, t)),
            });
        }
    }
}

/// A name as written in `sql`, in quotes for a message: “orders”.
fn sql_text(sql: &str, t: &Tok<'_>) -> String {
    let text = sql.get(t.start..t.end).unwrap_or_default();
    let text = if t.ty == TokType::Ident && text.len() >= 2 {
        &text[1..text.len() - 1]
    } else {
        text
    };
    format!("\u{201c}{text}\u{201d}")
}

#[cfg(test)]
mod tests;
