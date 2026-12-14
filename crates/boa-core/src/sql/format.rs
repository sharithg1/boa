//! "Reformat SQL" (DataGrip's ⌥⌘L): re-lays out a script's whitespace and
//! keyword case, and nothing else.
//!
//! Built on the console's own tokenizer ([`super::tokenize`]), so it reads the
//! SQL exactly as highlighting and statement splitting do, in both dialects
//! (Snowflake's `//` comments and `\` escapes included). Every token is copied
//! byte for byte except keywords, whose case follows [`KeywordCase`]: string
//! literals, quoted names, dollar-quoted bodies, comments, numbers, operators
//! and parameters never change. Only the whitespace between tokens does, and
//! never where that could change how the SQL reads:
//!
//! - tokens that touch in the input (`B'101'`, `a[1]`, `x::int`, `t.*`,
//!   `U&'…'`, `@>`) still touch;
//! - two string literals stay on separate lines when they were (Postgres
//!   joins `'a'` newline `'b'` into one literal);
//! - a `--` / `//` comment always ends its line;
//! - an operator run is only split where Postgres splits it anyway (`=-1` is
//!   `=` and `-1`).
//!
//! The layout, for queries (SELECT / WITH / INSERT / UPDATE / DELETE / VALUES
//! / MERGE, and the query of a `CREATE VIEW … AS`, `EXPLAIN …`): each clause
//! on its own line, a list clause (SELECT, GROUP BY, ORDER BY, SET, VALUES,
//! RETURNING, FROM) with more than one item one item per line, indented;
//! AND / OR of WHERE, HAVING and JOIN … ON conditions on their own lines;
//! subqueries and CTEs indented inside their parentheses; CASE with one WHEN /
//! ELSE per line; a CREATE TABLE's columns one per line. Other statements keep
//! to one line (with tidy spacing). Comments stay where they were: at the end
//! of a line, or on a line of their own. Blank lines survive (one at most)
//! where a line starts anyway, e.g. between statements.
//!
//! The output is stable: formatting it again gives the same text.

use serde::{Deserialize, Serialize};

use super::chars::{is_blank, is_space};
use super::dialect::Dialect;
use super::tokenize::{TokenKind, tokenize_fine};

/// How Reformat SQL writes keywords (`select` → `SELECT`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeywordCase {
    #[default]
    Upper,
    Lower,
    /// As typed.
    Preserve,
}

impl KeywordCase {
    /// All, in the order Settings lists them.
    pub const ALL: [KeywordCase; 3] = [Self::Upper, Self::Lower, Self::Preserve];
}

/// The indent widths Settings offers (spaces).
pub const INDENT_CHOICES: [u32; 2] = [2, 4];
/// The default indent width.
pub const DEFAULT_INDENT: u32 = 4;

/// Reformat SQL's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatOptions {
    pub keyword_case: KeywordCase,
    /// Spaces per indent level.
    pub indent: usize,
    pub dialect: Dialect,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            keyword_case: KeywordCase::Upper,
            indent: DEFAULT_INDENT as usize,
            dialect: Dialect::Postgres,
        }
    }
}

/// Formats `sql`. Leading and trailing whitespace is kept as it is (so a
/// formatted selection keeps its place among the lines around it).
pub fn format_sql(sql: &str, opts: &FormatOptions) -> String {
    let (lead, body, trail) = split_blank_ends(sql);
    let mut out = String::with_capacity(sql.len() + sql.len() / 4);
    out.push_str(lead);
    Formatter::new(body, opts).run(&mut out);
    out.push_str(trail);
    out
}

/// [`format_sql`] and where the caret at byte `caret` of `sql` lands in the
/// result: by the same token, at the same place in it (or before the same
/// token when the caret was in whitespace).
pub fn format_with_caret(sql: &str, caret: usize, opts: &FormatOptions) -> (String, usize) {
    let out = format_sql(sql, opts);
    let caret = map_caret(sql, &out, caret);
    (out, caret)
}

/// `s` as (leading whitespace, the rest, trailing whitespace).
fn split_blank_ends(s: &str) -> (&str, &str, &str) {
    let body_start = s.len() - s.trim_start_matches(is_space).len();
    let body_end = s.trim_end_matches(is_space).len().max(body_start);
    (&s[..body_start], &s[body_start..body_end], &s[body_end..])
}

/// Maps byte `caret` of `before` to `after`, which has the same non-blank
/// characters (keyword case aside) with other whitespace.
fn map_caret(before: &str, after: &str, caret: usize) -> usize {
    let caret = super::chars::floor_boundary(before, caret);
    let (lead, body, _) = split_blank_ends(before);
    // In the leading or trailing whitespace (kept as is): the same distance
    // from that end.
    if caret <= lead.len() {
        return caret;
    }
    if caret >= lead.len() + body.len() {
        return after.len() - (before.len() - caret);
    }
    let k = before[..caret].chars().filter(|c| !is_space(*c)).count();
    // Right after whitespace: before the next token; else after the k-th char.
    let before_next = before[..caret].chars().next_back().is_some_and(is_space);
    let mut seen = 0;
    for (i, c) in after.char_indices() {
        if is_space(c) {
            continue;
        }
        if before_next && seen == k {
            return i;
        }
        seen += 1;
        if !before_next && seen == k {
            return i + c.len_utf8();
        }
    }
    after.len()
}

// ── Pieces ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum K {
    Keyword,
    /// A name (or anything else word-like the tokenizer left plain).
    Word,
    /// A name followed by `(`.
    Function,
    Type,
    /// "quoted" or `quoted` name.
    Quoted,
    String,
    Number,
    Param,
    LineComment,
    BlockComment,
    Open,
    Close,
    OpenBracket,
    CloseBracket,
    Comma,
    Semi,
    Dot,
    /// `::`
    Cast,
    /// A lone `:` (Snowflake paths, array slices).
    Colon,
    /// Any other operator run (`=`, `->>`, `@>`, `*`).
    Op,
}

impl K {
    fn is_comment(self) -> bool {
        matches!(self, K::LineComment | K::BlockComment)
    }

    /// A word, literal or parameter: two of them that touch must keep touching.
    fn is_atom(self) -> bool {
        matches!(
            self,
            K::Keyword
                | K::Word
                | K::Function
                | K::Type
                | K::Quoted
                | K::String
                | K::Number
                | K::Param
        )
    }

    /// Something a `.` can join to a name.
    fn is_name(self) -> bool {
        matches!(
            self,
            K::Keyword | K::Word | K::Function | K::Type | K::Quoted
        )
    }
}

#[derive(Debug, Clone)]
struct Piece<'a> {
    k: K,
    text: &'a str,
    /// Lower-cased text of word-like pieces ("" for others).
    low: String,
    /// No whitespace (or comment) between it and the previous piece.
    glued: bool,
    /// Newlines in the whitespace before it.
    newlines: usize,
}

impl Piece<'_> {
    fn is(&self, word: &str) -> bool {
        self.low == word
    }
}

/// Characters of operator runs: the tokenizer's operators, plus `#`, `?` and
/// `@` (which it leaves plain), so `@>`, `?|` and `#>>` stay whole.
fn is_op_char(c: char) -> bool {
    "=<>!+-*/%|&^~#?@".contains(c)
}

/// Postgres's own reading of an operator run: one that ends in `+` or `-`
/// without any of ``~ ! @ # % ^ & | ` ?`` is split before that last char
/// (`=-1` is `=` then `-1`). Splitting there never changes the SQL.
fn split_op_run(run: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = run;
    while rest.len() > 1
        && rest.ends_with(['+', '-'])
        && !rest.contains(['~', '!', '@', '#', '%', '^', '&', '|', '`', '?'])
    {
        parts.push(&rest[rest.len() - 1..]);
        rest = &rest[..rest.len() - 1];
    }
    parts.push(rest);
    parts.reverse();
    parts
}

fn new_piece(k: K, text: &str, glued: bool, newlines: usize) -> Piece<'_> {
    let low = if matches!(k, K::Keyword | K::Word | K::Function | K::Type) {
        text.to_lowercase()
    } else {
        String::new()
    };
    Piece {
        k,
        text,
        low,
        glued,
        newlines,
    }
}

/// Reads the input as pieces, with the whitespace before each.
struct Lexer<'a> {
    sql: &'a str,
    out: Vec<Piece<'a>>,
    glued: bool,
    newlines: usize,
    /// An operator run being collected: its byte range.
    op: Option<(usize, usize)>,
}

impl<'a> Lexer<'a> {
    fn push(&mut self, k: K, text: &'a str) {
        self.out.push(new_piece(k, text, self.glued, self.newlines));
        self.glued = true;
        self.newlines = 0;
    }

    /// Splits the operator run into `.` `[` `]` `::` `:` and operator chunks.
    fn flush_op(&mut self) {
        let Some((a, z)) = self.op.take() else {
            return;
        };
        let run = &self.sql[a..z];
        let b = run.as_bytes();
        let mut chunk: Option<usize> = None;
        let mut i = 0;
        while i <= b.len() {
            let single = match b.get(i) {
                None => None,
                Some(b'.') => Some((K::Dot, 1)),
                Some(b'[') => Some((K::OpenBracket, 1)),
                Some(b']') => Some((K::CloseBracket, 1)),
                Some(b':') if b.get(i + 1) == Some(&b':') => Some((K::Cast, 2)),
                Some(b':') => Some((K::Colon, 1)),
                Some(_) => {
                    chunk.get_or_insert(i);
                    i += 1;
                    continue;
                }
            };
            if let Some(s) = chunk.take() {
                for part in split_op_run(&run[s..i]) {
                    self.push(K::Op, part);
                }
            }
            match single {
                Some((k, len)) => {
                    self.push(k, &run[i..i + len]);
                    i += len;
                }
                None => break,
            }
        }
    }
}

fn lex(sql: &str, dialect: Dialect) -> Vec<Piece<'_>> {
    let mut lx = Lexer {
        sql,
        out: Vec::new(),
        glued: true,
        newlines: 0,
        op: None,
    };
    for t in tokenize_fine(sql, dialect) {
        let text = t.text(sql);
        let is_op = t.kind == TokenKind::Operator
            || (t.kind == TokenKind::Plain && text.len() == 1 && text.chars().all(is_op_char));
        if is_op {
            match &mut lx.op {
                Some((_, z)) if *z == t.start => *z = t.end,
                _ => {
                    lx.flush_op();
                    lx.op = Some((t.start, t.end));
                }
            }
            continue;
        }
        lx.flush_op();
        if t.kind == TokenKind::Plain && is_blank(text) {
            lx.glued = false;
            lx.newlines += text.matches('\n').count();
            continue;
        }
        let quoted = text.starts_with(['"', '`']);
        let k = match t.kind {
            TokenKind::Keyword => K::Keyword,
            TokenKind::Type => K::Type,
            TokenKind::Function if quoted => K::Quoted,
            TokenKind::Function => K::Function,
            TokenKind::String => K::String,
            TokenKind::Number => K::Number,
            TokenKind::Param => K::Param,
            TokenKind::Comment if text.starts_with("/*") => K::BlockComment,
            TokenKind::Comment => K::LineComment,
            _ => match text {
                "(" => K::Open,
                ")" => K::Close,
                "," => K::Comma,
                ";" => K::Semi,
                _ if quoted => K::Quoted,
                _ => K::Word,
            },
        };
        lx.push(k, text);
    }
    lx.flush_op();
    let pieces = merge_prefixed_literals(sql, lx.out);
    if dialect.is_snowflake() {
        merge_stage_paths(sql, pieces)
    } else {
        pieces
    }
}

/// A Snowflake stage (`@stage/path/file.csv`, `@~/x`, `@%t`, `@db.s.st/p/`)
/// as one word: its `/` are no operators to space. It runs from the `@` to
/// whitespace, a comma, `;`, a bracket, a string or a comment.
fn merge_stage_paths<'a>(sql: &'a str, pieces: Vec<Piece<'a>>) -> Vec<Piece<'a>> {
    let base = sql.as_ptr() as usize;
    let offset = |p: &Piece| p.text.as_ptr() as usize - base;
    let part = |q: &Piece| {
        q.glued
            && !matches!(
                q.k,
                K::Comma
                    | K::Semi
                    | K::Open
                    | K::Close
                    | K::String
                    | K::LineComment
                    | K::BlockComment
            )
    };
    let mut out: Vec<Piece<'a>> = Vec::with_capacity(pieces.len());
    let mut i = 0;
    while i < pieces.len() {
        let p = &pieces[i];
        // `@name` comes as a parameter, `@~/` and `@%` as operator runs.
        if !matches!(p.k, K::Param | K::Op | K::Word) || !p.text.starts_with('@') {
            out.push(p.clone());
            i += 1;
            continue;
        }
        let mut z = i + 1;
        while z < pieces.len() && part(&pieces[z]) {
            z += 1;
        }
        let last = &pieces[z - 1];
        let text = &sql[offset(p)..offset(last) + last.text.len()];
        out.push(new_piece(K::Word, text, p.glued, p.newlines));
        i = z;
    }
    out
}

/// `B'1010'`, `X'1F'` and `U&'…'` / `U&"…"` as one piece: a space after the
/// prefix would change them.
fn merge_prefixed_literals<'a>(sql: &'a str, pieces: Vec<Piece<'a>>) -> Vec<Piece<'a>> {
    let base = sql.as_ptr() as usize;
    let offset = |p: &Piece| p.text.as_ptr() as usize - base;
    let mut out: Vec<Piece<'a>> = Vec::with_capacity(pieces.len());
    let mut i = 0;
    while i < pieces.len() {
        let p = &pieces[i];
        let lit =
            |q: Option<&Piece>| q.is_some_and(|q| q.glued && matches!(q.k, K::String | K::Quoted));
        let bx = p.k == K::Word && matches!(p.low.as_str(), "b" | "x") && {
            let n = pieces.get(i + 1);
            lit(n) && n.is_some_and(|n| n.k == K::String)
        };
        let u = p.k == K::Word
            && p.low == "u"
            && pieces
                .get(i + 1)
                .is_some_and(|q| q.glued && q.k == K::Op && q.text == "&")
            && lit(pieces.get(i + 2));
        let take = if bx {
            2
        } else if u {
            3
        } else {
            1
        };
        if take > 1 {
            let last = &pieces[i + take - 1];
            let (a, z) = (offset(p), offset(last) + last.text.len());
            out.push(Piece {
                k: last.k,
                text: &sql[a..z],
                low: String::new(),
                glued: p.glued,
                newlines: p.newlines,
            });
        } else {
            out.push(p.clone());
        }
        i += take;
    }
    out
}

// ── Layout ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    /// A statement at the top level.
    Stmt,
    /// A parenthesised query.
    Sub,
    /// Other parentheses or brackets: one line.
    Inline,
    /// A CREATE TABLE's column list.
    Ddl,
    /// CASE … END.
    Case,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Clause {
    None,
    Select,
    From,
    Where,
    GroupBy,
    Having,
    OrderBy,
    Join,
    Set,
    Values,
    Returning,
    With,
    Other,
}

impl Clause {
    /// Clauses whose items go one per line when there are several.
    fn is_list(self) -> bool {
        matches!(
            self,
            Clause::Select
                | Clause::From
                | Clause::GroupBy
                | Clause::OrderBy
                | Clause::Set
                | Clause::Values
                | Clause::Returning
        )
    }

    /// Clauses whose AND / OR start lines.
    fn breaks_conditions(self) -> bool {
        matches!(self, Clause::Where | Clause::Having | Clause::Join)
    }
}

#[derive(Debug, Clone)]
struct Frame {
    kind: FrameKind,
    /// Indent level of the frame's clauses (CASE: of the CASE line).
    base: usize,
    /// Indent level of the line the parenthesis opened on (closes there).
    open_indent: usize,
    /// A query: clauses start lines.
    query: bool,
    /// The first word of the statement, lower-cased.
    first: Option<String>,
    /// Something was written in this frame.
    seen: bool,
    clause: Clause,
    /// The clause's items go one per line.
    list: bool,
    /// WITH: the next CTE starts a line at the clause's own level.
    flat: bool,
    /// The list's first item still has to start its line (after the
    /// clause's words: GROUP BY, SELECT DISTINCT ON (…)).
    start_pending: bool,
    /// Pieces up to this index belong to the clause's words.
    phrase_until: Option<usize>,
    /// BETWEEN seen, its AND not yet.
    between: bool,
    /// CREATE … TABLE seen before any top-level parenthesis.
    create_table: bool,
}

impl Frame {
    fn new(kind: FrameKind, base: usize, open_indent: usize) -> Self {
        Self {
            kind,
            base,
            open_indent,
            query: kind == FrameKind::Sub,
            first: None,
            seen: false,
            clause: Clause::None,
            list: false,
            flat: false,
            start_pending: false,
            phrase_until: None,
            between: false,
            create_table: false,
        }
    }

    fn is_statement(&self) -> bool {
        matches!(self.kind, FrameKind::Stmt | FrameKind::Sub)
    }
}

/// A line break before a piece, to indent level `indent`.
#[derive(Debug, Clone, Copy)]
struct Brk {
    indent: usize,
}

const JOIN_WORDS: [&str; 7] = [
    "inner", "left", "right", "full", "outer", "cross", "natural",
];
const QUERY_STARTS: [&str; 8] = [
    "select", "with", "insert", "update", "delete", "values", "merge", "table",
];

struct Formatter<'a> {
    p: Vec<Piece<'a>>,
    opts: FormatOptions,
    /// For each `(` / `[`: the index of its closing piece.
    closing: Vec<Option<usize>>,
    stack: Vec<Frame>,
    out_start: usize,
    /// Indent level of the current output line.
    line_indent: usize,
    /// A line comment was written: the next piece starts a line.
    force_nl: bool,
    /// The break the previous piece asked for before the next one.
    pending: Option<Brk>,
    /// The previous piece written (comments included).
    prev: Option<usize>,
    /// The previous piece that is not a comment.
    prev_sig: Option<usize>,
    /// A newline in the input since `prev_sig`.
    nl_since_sig: bool,
}

impl<'a> Formatter<'a> {
    fn new(sql: &'a str, opts: &FormatOptions) -> Self {
        let p = lex(sql, opts.dialect);
        let closing = match_parens(&p);
        Self {
            p,
            opts: *opts,
            closing,
            stack: vec![Frame::new(FrameKind::Stmt, 0, 0)],
            out_start: 0,
            line_indent: 0,
            force_nl: false,
            pending: None,
            prev: None,
            prev_sig: None,
            nl_since_sig: false,
        }
    }

    fn run(mut self, out: &mut String) {
        self.out_start = out.len();
        for i in 0..self.p.len() {
            if self.p[i].newlines > 0 {
                self.nl_since_sig = true;
            }
            if self.p[i].k.is_comment() {
                self.comment(i, out);
            } else {
                self.piece(i, out);
                self.prev_sig = Some(i);
                self.nl_since_sig = false;
            }
            self.prev = Some(i);
        }
    }

    fn top(&self) -> &Frame {
        self.stack.last().expect("the root frame stays")
    }

    fn top_mut(&mut self) -> &mut Frame {
        self.stack.last_mut().expect("the root frame stays")
    }

    fn low(&self, i: Option<usize>) -> &str {
        i.map_or("", |i| self.p[i].low.as_str())
    }

    fn next_sig(&self, i: usize) -> Option<usize> {
        (i + 1..self.p.len()).find(|&j| !self.p[j].k.is_comment())
    }

    fn prev_sig_of(&self, i: usize) -> Option<usize> {
        (0..i).rev().find(|&j| !self.p[j].k.is_comment())
    }

    /// Writes `text` after a line break to `brk` (or `force_nl`), else after `sep`.
    fn write(&mut self, out: &mut String, text: &str, brk: Option<Brk>, sep: &str, blank: bool) {
        let started = out.len() > self.out_start;
        if started && (brk.is_some() || self.force_nl) {
            let indent = brk.map_or(self.line_indent, |b| b.indent);
            out.push('\n');
            if blank && !out.ends_with("\n\n") {
                out.push('\n');
            }
            for _ in 0..indent * self.opts.indent {
                out.push(' ');
            }
            self.line_indent = indent;
        } else if started {
            out.push_str(sep);
        }
        self.force_nl = false;
        out.push_str(text);
    }

    fn comment(&mut self, i: usize, out: &mut String) {
        let c = &self.p[i];
        let (text, line, newlines) = (c.text, c.k == K::LineComment, c.newlines);
        let started = out.len() > self.out_start;
        if started && !self.force_nl && newlines == 0 {
            // At the end of the line it was on.
            out.push(' ');
            out.push_str(text);
        } else {
            // On a line of its own, where the next piece would go.
            let brk = Some(self.pending.unwrap_or(Brk {
                indent: self.line_indent,
            }));
            self.write(out, text, brk, "", newlines >= 2);
        }
        // The line ends after it (when something follows).
        self.force_nl = line;
    }

    fn piece(&mut self, i: usize, out: &mut String) {
        let k = self.p[i].k;
        let mut brk = self.pending.take();
        let mut after: Option<Brk> = None;
        let mut sep = self.sep(i);
        let mut push_case = false;
        let mut pop_after = false;
        let mut ddl_open = false;

        // The first item of a list clause starts its own line.
        {
            let top = self.top();
            let in_phrase = top.phrase_until.is_some_and(|z| i <= z)
                || (k == K::Keyword && matches!(self.p[i].low.as_str(), "by" | "distinct" | "all"))
                || (self.p[i].is("on") && self.low(self.prev_sig) == "distinct")
                || (k == K::Open
                    && self.low(self.prev_sig) == "on"
                    && top.clause == Clause::Select)
                || self.p[i].is("top")
                || (k == K::Number && self.low(self.prev_sig) == "top");
            if top.start_pending && !in_phrase && k != K::Semi {
                let indent = top.base + 1;
                self.top_mut().start_pending = false;
                brk = Some(brk.unwrap_or(Brk { indent }));
            }
        }

        match k {
            K::Semi => {
                self.write(out, self.p[i].text, None, "", false);
                self.stack.truncate(1);
                self.stack[0] = Frame::new(FrameKind::Stmt, 0, 0);
                self.pending = Some(Brk { indent: 0 });
                return;
            }
            K::Close | K::CloseBracket => {
                while self.stack.len() > 1 && self.top().kind == FrameKind::Case {
                    self.stack.pop();
                }
                if self.stack.len() > 1 {
                    let f = self.stack.pop().expect("more than the root");
                    if matches!(f.kind, FrameKind::Sub | FrameKind::Ddl) {
                        brk = Some(Brk {
                            indent: f.open_indent,
                        });
                    }
                }
            }
            K::Comma => {
                let top = self.top();
                after = match top.kind {
                    FrameKind::Stmt | FrameKind::Sub if top.list => Some(Brk {
                        indent: top.base + 1,
                    }),
                    FrameKind::Stmt | FrameKind::Sub if top.flat => Some(Brk { indent: top.base }),
                    FrameKind::Ddl => Some(Brk { indent: top.base }),
                    _ => None,
                };
            }
            K::Open => {
                if self.is_ddl_open(i) {
                    ddl_open = true;
                    sep = " ";
                }
            }
            K::Keyword => {
                let low = self.p[i].low.clone();
                self.maybe_start_query(i);
                let top = self.top().clone();
                if top.is_statement() && top.query {
                    if let Some(clause) = self.clause_start(i, &top) {
                        // ON CONFLICT … DO UPDATE SET: SET stays on its line.
                        let inline = low == "set" && self.low(self.prev_sig) == "update";
                        if top.seen && !inline {
                            brk = Some(Brk { indent: top.base });
                        }
                        self.start_clause(i, clause);
                    } else if matches!(low.as_str(), "and" | "or") && top.clause.breaks_conditions()
                    {
                        if top.between && low == "and" {
                            self.top_mut().between = false;
                        } else {
                            brk = Some(brk.unwrap_or(Brk {
                                indent: top.base + 1,
                            }));
                        }
                    } else if low == "between" {
                        self.top_mut().between = true;
                    }
                }
                match low.as_str() {
                    "case" if top.kind != FrameKind::Inline => push_case = true,
                    "when" | "else" if top.kind == FrameKind::Case => {
                        brk = Some(Brk {
                            indent: top.base + 1,
                        });
                    }
                    "end" if top.kind == FrameKind::Case => {
                        brk = Some(Brk { indent: top.base });
                        pop_after = true;
                    }
                    "table"
                        if top.kind == FrameKind::Stmt
                            && top.first.as_deref() == Some("create") =>
                    {
                        self.top_mut().create_table = true;
                    }
                    _ => {}
                }
            }
            _ => {}
        }

        // Two literals on separate lines must stay so (Postgres joins them).
        if k == K::String
            && self.prev_sig.is_some_and(|j| self.p[j].k == K::String)
            && self.nl_since_sig
            && brk.is_none()
        {
            brk = Some(Brk {
                indent: self.line_indent,
            });
        }
        // A block comment that ended its line still does.
        if brk.is_none()
            && self.p[i].newlines > 0
            && self.prev.is_some_and(|j| self.p[j].k == K::BlockComment)
        {
            brk = Some(Brk {
                indent: self.line_indent,
            });
        }
        // Words and literals that touch keep touching, whatever the layout
        // says; so do names and their `.` `:` `::` `[` (Snowflake reads
        // `v:x` as a path, `v :x` as a parameter).
        let glued = self.p[i].glued
            && self.prev.is_some_and(|j| {
                let pk = self.p[j].k;
                let joint = |k: K| matches!(k, K::Dot | K::Colon | K::Cast);
                j + 1 == i
                    && ((k.is_atom() && pk.is_atom())
                        || joint(k)
                        || joint(pk)
                        || k == K::OpenBracket
                        || (k == K::Param && self.p[i].text.starts_with(':')))
            });
        if glued {
            brk = None;
            sep = "";
        }

        let blank = self.p[i].newlines >= 2;
        let text = self.cased(i);
        self.write(out, &text, brk, sep, blank);

        // After writing: frames that start here.
        if self.top().first.is_none() && self.top().kind == FrameKind::Stmt {
            let low = self.p[i].low.clone();
            let top = self.top_mut();
            top.query = QUERY_STARTS.contains(&low.as_str());
            top.first = Some(low);
            if top.query
                && let Some(c) = self.clause_start(i, &self.top().clone())
            {
                self.start_clause(i, c);
            }
        }
        self.top_mut().seen = true;
        match k {
            K::Open => {
                let next = self.next_sig(i);
                let sub = next.is_some_and(|j| {
                    self.p[j].k == K::Keyword
                        && matches!(self.p[j].low.as_str(), "select" | "with" | "values")
                });
                let (base, open) = (self.line_indent + 1, self.line_indent);
                if sub {
                    self.stack.push(Frame::new(FrameKind::Sub, base, open));
                    self.pending = Some(Brk { indent: base });
                } else if ddl_open {
                    self.top_mut().create_table = false;
                    self.stack.push(Frame::new(FrameKind::Ddl, base, open));
                    self.pending = Some(Brk { indent: base });
                } else {
                    let close = self.closing[i];
                    let top = self.top_mut();
                    if top.start_pending && top.clause == Clause::Select {
                        // SELECT DISTINCT ON (…): part of the clause's words.
                        top.phrase_until = close;
                    }
                    self.stack.push(Frame::new(FrameKind::Inline, base, open));
                }
            }
            K::OpenBracket => self.stack.push(Frame::new(FrameKind::Inline, 0, 0)),
            _ => {}
        }
        if push_case {
            let base = self.line_indent;
            self.stack.push(Frame::new(FrameKind::Case, base, base));
        }
        if pop_after {
            self.stack.pop();
        }
        if after.is_some() {
            self.pending = after;
        }
    }

    /// Clause `clause` starts at piece `i` in the top frame.
    fn start_clause(&mut self, i: usize, clause: Clause) {
        let list = clause.is_list() && self.clause_has_comma(i);
        let flat = clause == Clause::With && self.clause_has_comma(i);
        let f = self.top_mut();
        f.clause = clause;
        f.list = list;
        f.flat = flat;
        f.start_pending = list;
        f.phrase_until = None;
        f.between = false;
    }

    /// The piece's text, a keyword in the chosen case.
    fn cased(&self, i: usize) -> String {
        let p = &self.p[i];
        match (p.k, self.opts.keyword_case) {
            (K::Keyword, KeywordCase::Upper) => p.text.to_uppercase(),
            (K::Keyword, KeywordCase::Lower) => p.low.clone(),
            _ => p.text.to_owned(),
        }
    }

    /// A statement that isn't a query (EXPLAIN, CREATE VIEW … AS) reaching its query.
    fn maybe_start_query(&mut self, i: usize) {
        let top = self.top();
        if top.kind != FrameKind::Stmt || top.query || top.first.is_none() {
            return;
        }
        let low = self.p[i].low.as_str();
        let prev = self.prev_sig.map(|j| &self.p[j]);
        let prev_low = prev.map_or("", |p| p.low.as_str());
        let lead = matches!(prev_low, "as" | "explain" | "analyze" | "verbose");
        let starts = match low {
            "select" => {
                lead || prev_low == "for"
                    || (top.first.as_deref() == Some("explain")
                        && prev.is_some_and(|p| p.k == K::Close))
            }
            "with" | "values" | "insert" | "update" | "delete" => lead,
            _ => false,
        };
        if starts {
            self.top_mut().query = true;
        }
    }

    /// The parenthesis of `CREATE TABLE t (`.
    fn is_ddl_open(&self, i: usize) -> bool {
        let top = self.top();
        top.kind == FrameKind::Stmt
            && top.create_table
            && !self.next_sig(i).is_some_and(|j| {
                self.p[j].k == K::Keyword
                    && matches!(self.p[j].low.as_str(), "select" | "with" | "values")
            })
    }

    /// The clause keyword `i` starts, in query frame `frame` (None: not one).
    fn clause_start(&self, i: usize, frame: &Frame) -> Option<Clause> {
        let p = &self.p[i];
        if p.k != K::Keyword {
            return None;
        }
        let prev = self.low(self.prev_sig_of(i));
        let next = self.low(self.next_sig(i));
        Some(match p.low.as_str() {
            "select" => Clause::Select,
            "from" if !matches!(prev, "distinct" | "delete") => Clause::From,
            "where" => Clause::Where,
            "group" if next == "by" && prev != "within" => Clause::GroupBy,
            "order" if next == "by" => Clause::OrderBy,
            "having" => Clause::Having,
            "qualify" => Clause::Where,
            "limit" | "offset" | "fetch" => Clause::Other,
            "union" | "intersect" | "except" | "minus" => Clause::Other,
            "window" => Clause::Other,
            "returning" => Clause::Returning,
            "values" if prev != "default" => Clause::Values,
            "set" => Clause::Set,
            "with" if !frame.seen => Clause::With,
            "insert" if prev != "then" => Clause::Other,
            "update" if !matches!(prev, "for" | "do" | "then" | "key") => Clause::Other,
            "delete" if !matches!(prev, "on" | "then") => Clause::Other,
            "merge" => Clause::Other,
            "using" if frame.clause != Clause::Join => Clause::Other,
            "on" if next == "conflict" => Clause::Other,
            "for" if matches!(next, "update" | "share" | "no" | "key") => Clause::Other,
            "when" if frame.first.as_deref() == Some("merge") => Clause::Other,
            "join" if !JOIN_WORDS.contains(&prev) => Clause::Join,
            w if JOIN_WORDS.contains(&w) && !JOIN_WORDS.contains(&prev) && self.joins(i) => {
                Clause::Join
            }
            _ => return None,
        })
    }

    /// `LEFT [OUTER] JOIN`…: the words after `i` reach JOIN.
    fn joins(&self, i: usize) -> bool {
        let mut j = i;
        while let Some(n) = self.next_sig(j) {
            match self.p[n].low.as_str() {
                "join" => return true,
                w if JOIN_WORDS.contains(&w) => j = n,
                _ => return false,
            }
        }
        false
    }

    /// The clause started at `i` has a comma of its own (before its end: the
    /// next clause, `;`, or the parenthesis around it).
    fn clause_has_comma(&self, i: usize) -> bool {
        let probe = Frame::new(FrameKind::Stmt, 0, 0);
        let mut probe = Frame {
            seen: true,
            query: true,
            ..probe
        };
        probe.first = self.top().first.clone();
        let mut depth = 0usize;
        let mut j = i + 1;
        while j < self.p.len() {
            match self.p[j].k {
                K::Open | K::OpenBracket => depth += 1,
                K::Close | K::CloseBracket => {
                    if depth == 0 {
                        return false;
                    }
                    depth -= 1;
                }
                K::Semi => return false,
                K::Comma if depth == 0 => return true,
                K::Keyword if depth == 0 && self.clause_start(j, &probe).is_some() => {
                    // GROUP BY's BY, a JOIN's continuation… are not starts.
                    return false;
                }
                _ => {}
            }
            j += 1;
        }
        false
    }

    /// The space between the previous piece and piece `i`, on one line.
    fn sep(&self, i: usize) -> &'static str {
        let Some(pi) = self.prev else {
            return "";
        };
        let (prev, cur) = (&self.p[pi], &self.p[i]);
        if prev.k.is_comment() {
            return " ";
        }
        let glued = cur.glued;
        use K::*;
        match (prev.k, cur.k) {
            (_, Comma | Semi) => "",
            (Open | OpenBracket, _) => "",
            (_, Close | CloseBracket) => "",
            (_, Dot) => {
                if glued || prev.k.is_name() {
                    ""
                } else {
                    " "
                }
            }
            (Dot, _) => {
                if glued || cur.k.is_name() || (cur.k == Op && cur.text == "*") {
                    ""
                } else {
                    " "
                }
            }
            (_, Cast) => {
                if glued
                    || prev.k.is_name()
                    || matches!(prev.k, String | Number | Param | Close | CloseBracket)
                {
                    ""
                } else {
                    " "
                }
            }
            (Cast, _) => {
                if glued || cur.k.is_name() {
                    ""
                } else {
                    " "
                }
            }
            (Colon, _) | (_, Colon) | (_, OpenBracket) | (_, Open) => {
                if glued || (cur.k == Open && self.is_unary(pi)) {
                    ""
                } else {
                    " "
                }
            }
            (Op, Op) => " ",
            (CloseBracket, Op) | (_, Op) => " ",
            (Op, _) if self.is_unary(pi) => "",
            (a, b) if glued && a.is_atom() && b.is_atom() => "",
            (CloseBracket, _) if glued => "",
            _ => " ",
        }
    }

    /// Operator `i` is a sign (`-1`, `= -x`), not a binary minus.
    fn is_unary(&self, i: usize) -> bool {
        let p = &self.p[i];
        if p.k != K::Op || !matches!(p.text, "-" | "+") {
            return false;
        }
        match self.prev_sig_of(i).map(|j| &self.p[j]) {
            None => true,
            Some(q) => match q.k {
                K::Open | K::OpenBracket | K::Comma | K::Op | K::Cast | K::Colon | K::Semi => true,
                K::Keyword => !matches!(
                    q.low.as_str(),
                    "end"
                        | "null"
                        | "true"
                        | "false"
                        | "current_date"
                        | "current_time"
                        | "current_timestamp"
                ),
                _ => false,
            },
        }
    }
}

/// For each `(` / `[`: the index of the piece closing it (None: unclosed).
/// A `;` closes everything.
fn match_parens(p: &[Piece]) -> Vec<Option<usize>> {
    let mut closing = vec![None; p.len()];
    let mut open: Vec<usize> = Vec::new();
    for (i, piece) in p.iter().enumerate() {
        match piece.k {
            K::Open | K::OpenBracket => open.push(i),
            K::Close | K::CloseBracket => {
                if let Some(o) = open.pop() {
                    closing[o] = Some(i);
                }
            }
            K::Semi => open.clear(),
            _ => {}
        }
    }
    closing
}

#[cfg(test)]
mod tests;
