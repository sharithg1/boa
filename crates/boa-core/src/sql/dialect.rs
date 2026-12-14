//! What differs between the SQL dialects Boa speaks, for the pure SQL and
//! grid logic: how unquoted names fold (Postgres to lower case, Snowflake to
//! UPPER case), so which names need "double quotes"; string literals
//! (Snowflake reads `\` as an escape inside '…'); comments (Snowflake also
//! has `//`); `col:field` paths into Snowflake VARIANTs; and a few keywords
//! and types for highlighting.
//!
//! Every function that takes no dialect is Postgres's, as before; the
//! `*_in(…, Dialect)` variants take one.

use crate::connections::DbKind;

/// The SQL dialect of a connection. Postgres is the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Dialect {
    #[default]
    Postgres,
    Snowflake,
}

/// Snowflake keywords beyond the shared [`super::KEYWORDS`], lower-case, sorted.
pub const SNOWFLAKE_KEYWORDS: &[&str] = &[
    "at",
    "before",
    "call",
    "changes",
    "clone",
    "cluster",
    "connect",
    "copy",
    "describe",
    "flatten",
    "format",
    "ignore",
    "immediate",
    "list",
    "match_recognize",
    "matched",
    "merge",
    "minus",
    "overwrite",
    "pipe",
    "pivot",
    "qualify",
    "regexp",
    "respect",
    "rlike",
    "role",
    "sample",
    "secure",
    "stage",
    "start",
    "stream",
    "tablesample",
    "task",
    "transient",
    "undrop",
    "unpivot",
    "unset",
    "use",
    "warehouse",
];

/// Snowflake type names beyond the shared [`super::TYPES`], lower-case, sorted.
pub const SNOWFLAKE_TYPES: &[&str] = &[
    "array",
    "byteint",
    "number",
    "object",
    "string",
    "timestamp_ltz",
    "timestamp_ntz",
    "timestamp_tz",
    "variant",
    "vector",
];

/// Snowflake's reserved words (they always need quotes as names), lower-case, sorted.
const SNOWFLAKE_RESERVED: &[&str] = &[
    "account",
    "all",
    "alter",
    "and",
    "any",
    "as",
    "between",
    "by",
    "case",
    "cast",
    "check",
    "column",
    "connect",
    "connection",
    "constraint",
    "create",
    "cross",
    "current",
    "current_date",
    "current_time",
    "current_timestamp",
    "current_user",
    "database",
    "delete",
    "distinct",
    "drop",
    "else",
    "exists",
    "false",
    "following",
    "for",
    "from",
    "full",
    "grant",
    "group",
    "gscluster",
    "having",
    "ilike",
    "in",
    "increment",
    "inner",
    "insert",
    "intersect",
    "into",
    "is",
    "issue",
    "join",
    "lateral",
    "left",
    "like",
    "localtime",
    "localtimestamp",
    "minus",
    "natural",
    "not",
    "null",
    "of",
    "on",
    "or",
    "order",
    "organization",
    "qualify",
    "regexp",
    "revoke",
    "right",
    "rlike",
    "row",
    "rows",
    "sample",
    "schema",
    "select",
    "set",
    "some",
    "start",
    "table",
    "tablesample",
    "then",
    "to",
    "trigger",
    "true",
    "try_cast",
    "union",
    "unique",
    "update",
    "using",
    "values",
    "view",
    "when",
    "whenever",
    "where",
    "with",
];

impl Dialect {
    /// The dialect of a connection kind (Redis has none; it gets Postgres's).
    pub fn of(kind: DbKind) -> Self {
        match kind {
            DbKind::Snowflake => Self::Snowflake,
            DbKind::Postgres | DbKind::Redis => Self::Postgres,
        }
    }

    pub fn is_snowflake(self) -> bool {
        self == Self::Snowflake
    }

    /// An unquoted name as the server stores it: lower case for Postgres,
    /// UPPER case for Snowflake.
    pub fn fold(self, name: &str) -> String {
        match self {
            Self::Postgres => name.to_lowercase(),
            Self::Snowflake => name.to_uppercase(),
        }
    }

    /// `lower` (already lower-cased) is a keyword to highlight.
    pub fn is_keyword(self, lower: &str) -> bool {
        super::tokenize::is_keyword(lower)
            || (self.is_snowflake() && SNOWFLAKE_KEYWORDS.binary_search(&lower).is_ok())
    }

    /// `lower` (already lower-cased) is a type name to highlight.
    pub fn is_type(self, lower: &str) -> bool {
        super::tokenize::is_type(lower)
            || (self.is_snowflake() && SNOWFLAKE_TYPES.binary_search(&lower).is_ok())
    }

    /// An identifier as SQL: bare when the server folds the bare name back to
    /// exactly `name` (Postgres: plain lower case; Snowflake: plain UPPER
    /// case) and it is no keyword, else "double-quoted".
    pub fn quote_ident(self, name: &str) -> String {
        match self {
            Self::Postgres => super::tokenize::quote_ident(name),
            Self::Snowflake => {
                let b = name.as_bytes();
                let bare = matches!(b.first(), Some(c) if c.is_ascii_uppercase() || *c == b'_')
                    && b[1..].iter().all(|c| {
                        c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_' || *c == b'$'
                    })
                    && {
                        let lower = name.to_ascii_lowercase();
                        SNOWFLAKE_RESERVED.binary_search(&lower.as_str()).is_err()
                            && !super::tokenize::is_keyword(&lower)
                    };
                if bare {
                    name.to_owned()
                } else {
                    format!("\"{}\"", name.replace('"', "\"\""))
                }
            }
        }
    }

    /// `schema.table`, each part quoted as needed.
    pub fn qualified(self, schema: &str, table: &str) -> String {
        format!("{}.{}", self.quote_ident(schema), self.quote_ident(table))
    }

    /// A string literal for `v`, or `NULL`. Postgres: as
    /// `grid_edits::sql_literal` (`E''` when there are backslashes).
    /// Snowflake reads `\` as an escape in '…', so it is doubled.
    pub fn string_literal(self, v: Option<&str>) -> String {
        match self {
            Self::Postgres => crate::grid::grid_edits::sql_literal(v),
            Self::Snowflake => match v {
                None => "NULL".into(),
                Some(v) => format!("'{}'", v.replace('\\', "\\\\").replace('\'', "''")),
            },
        }
    }

    /// A name as the user typed it in a setting (`analytics`, `"Mixed Case"`)
    /// as the server stores it: quoted names exactly, bare ones folded.
    pub fn object_name(self, typed: &str) -> String {
        let t = typed.trim();
        if let Some(inner) = t
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .filter(|s| !s.is_empty())
        {
            return inner.replace("\"\"", "\"");
        }
        self.fold(t)
    }

    /// Backslash escapes inside '…' strings (`'it\'s'`).
    pub(crate) fn backslash_strings(self) -> bool {
        self.is_snowflake()
    }

    /// `/* a /* b */ c */` is one comment (Postgres nests them).
    pub(crate) fn nested_comments(self) -> bool {
        !self.is_snowflake()
    }

    /// `//` starts a line comment.
    pub(crate) fn slash_comments(self) -> bool {
        self.is_snowflake()
    }

    /// `x:field` is a path into a semi-structured value, not a `:name` parameter.
    pub(crate) fn colon_paths(self) -> bool {
        self.is_snowflake()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_lists_are_sorted_lower_case() {
        for list in [SNOWFLAKE_KEYWORDS, SNOWFLAKE_TYPES, SNOWFLAKE_RESERVED] {
            assert!(list.windows(2).all(|w| w[0] < w[1]), "{list:?}");
            assert!(list.iter().all(|w| *w == w.to_lowercase()));
        }
    }

    #[test]
    fn folds_and_quotes_like_each_server() {
        let (pg, sf) = (Dialect::Postgres, Dialect::Snowflake);
        assert_eq!(pg.fold("Email"), "email");
        assert_eq!(sf.fold("Email"), "EMAIL");
        assert_eq!(pg.quote_ident("users"), "users");
        assert_eq!(pg.quote_ident("USERS"), "\"USERS\"");
        assert_eq!(sf.quote_ident("USERS"), "USERS");
        assert_eq!(sf.quote_ident("ORDER_ID$2"), "ORDER_ID$2");
        assert_eq!(sf.quote_ident("users"), "\"users\"");
        assert_eq!(sf.quote_ident("Users"), "\"Users\"");
        assert_eq!(sf.quote_ident("ORDER"), "\"ORDER\"");
        assert_eq!(sf.quote_ident("QUALIFY"), "\"QUALIFY\"");
        assert_eq!(sf.quote_ident("1ST"), "\"1ST\"");
        assert_eq!(sf.quote_ident("A\"B"), "\"A\"\"B\"");
        assert_eq!(sf.quote_ident(""), "\"\"");
        assert_eq!(sf.qualified("PUBLIC", "My Table"), "PUBLIC.\"My Table\"");
        assert_eq!(pg.qualified("public", "users"), "public.users");
    }

    #[test]
    fn string_literals_escape_what_the_server_reads() {
        let (pg, sf) = (Dialect::Postgres, Dialect::Snowflake);
        assert_eq!(pg.string_literal(Some("it's")), "'it''s'");
        assert_eq!(pg.string_literal(Some("a\\b")), "E'a\\\\b'");
        assert_eq!(sf.string_literal(Some("it's")), "'it''s'");
        assert_eq!(sf.string_literal(Some("a\\b")), "'a\\\\b'");
        assert_eq!(sf.string_literal(None), "NULL");
    }

    #[test]
    fn typed_names_become_stored_names() {
        let sf = Dialect::Snowflake;
        assert_eq!(sf.object_name(" analytics "), "ANALYTICS");
        assert_eq!(sf.object_name("\"Mixed Case\""), "Mixed Case");
        assert_eq!(sf.object_name("\"a\"\"b\""), "a\"b");
        assert_eq!(Dialect::Postgres.object_name("Boa_Dev"), "boa_dev");
        assert_eq!(sf.object_name(""), "");
    }

    #[test]
    fn snowflake_adds_keywords_and_types() {
        let (pg, sf) = (Dialect::Postgres, Dialect::Snowflake);
        assert!(sf.is_keyword("qualify") && !pg.is_keyword("qualify"));
        assert!(sf.is_keyword("select") && pg.is_keyword("select"));
        assert!(sf.is_type("variant") && !pg.is_type("variant"));
        assert!(sf.is_type("timestamp_ntz"));
        assert_eq!(Dialect::of(DbKind::Snowflake), sf);
        assert_eq!(Dialect::of(DbKind::Redis), pg);
    }
}
