use super::*;
use crate::sql::split_statements_in;
use crate::sql::tokenize::tokenize_fine;

fn fmt(sql: &str) -> String {
    format_sql(sql, &FormatOptions::default())
}

fn fmt_in(sql: &str, dialect: Dialect) -> String {
    format_sql(
        sql,
        &FormatOptions {
            dialect,
            ..FormatOptions::default()
        },
    )
}

/// What must survive formatting: every token's text (keywords: up to case,
/// operator runs: as runs), whether two adjacent string literals are on
/// separate lines (Postgres joins them otherwise), and the statements.
fn reading(sql: &str, dialect: Dialect) -> (Vec<(bool, String)>, Vec<bool>, usize) {
    let mut toks: Vec<(bool, String)> = Vec::new();
    let mut joins = Vec::new();
    // Newline since the last string literal (None: the last token wasn't one).
    let mut since_string: Option<bool> = None;
    let mut prev_op = false;
    for t in tokenize_fine(sql, dialect) {
        let text = t.text(sql);
        if t.kind == TokenKind::Plain && is_blank(text) {
            if let Some(nl) = &mut since_string {
                *nl |= text.contains('\n');
            }
            continue;
        }
        if t.kind == TokenKind::Comment {
            // Comments are whitespace to Postgres's string continuation.
            toks.push((false, text.to_owned()));
            prev_op = false;
            continue;
        }
        if t.kind == TokenKind::String {
            if let Some(nl) = since_string {
                joins.push(nl);
            }
            since_string = Some(false);
        } else {
            since_string = None;
        }
        let op = t.kind == TokenKind::Operator
            || (t.kind == TokenKind::Plain && text.len() == 1 && text.chars().all(is_op_char));
        if op && prev_op {
            toks.last_mut()
                .expect("an operator before")
                .1
                .push_str(text);
        } else if t.kind == TokenKind::Keyword {
            toks.push((true, text.to_lowercase()));
        } else {
            toks.push((false, text.to_owned()));
        }
        prev_op = op;
    }
    (toks, joins, split_statements_in(sql, dialect).len())
}

/// Formatting `sql` keeps its reading, is stable, and maps every caret.
#[track_caller]
fn assert_safe_in(sql: &str, opts: &FormatOptions) -> String {
    let out = format_sql(sql, opts);
    let (a, b) = (reading(sql, opts.dialect), reading(&out, opts.dialect));
    assert_eq!(a.0, b.0, "tokens changed:\n{sql}\n---\n{out}");
    assert_eq!(a.1, b.1, "string continuation changed:\n{sql}\n---\n{out}");
    assert_eq!(a.2, b.2, "statements changed:\n{sql}\n---\n{out}");
    let again = format_sql(&out, opts);
    assert_eq!(out, again, "not stable:\n{sql}\n--- once\n{out}\n--- twice");
    for caret in (0..=sql.len()).filter(|&c| sql.is_char_boundary(c)) {
        let at = map_caret(sql, &out, caret);
        assert!(at <= out.len() && out.is_char_boundary(at), "caret {caret}");
    }
    out
}

#[track_caller]
fn assert_safe(sql: &str) -> String {
    assert_safe_in(sql, &FormatOptions::default())
}

#[test]
fn lays_out_a_query_clause_by_clause() {
    assert_eq!(
        assert_safe(
            "select c.name, count(*) as orders, sum(o.total) as revenue from public.orders o \
             join public.customers c on c.id = o.customer_id where o.total > 10 and c.country = 'NZ' \
             group by c.name order by revenue desc limit 50;"
        ),
        "\
SELECT
    c.name,
    count(*) AS orders,
    sum(o.total) AS revenue
FROM public.orders o
JOIN public.customers c ON c.id = o.customer_id
WHERE o.total > 10
    AND c.country = 'NZ'
GROUP BY c.name
ORDER BY revenue DESC
LIMIT 50;"
    );
    // One item: on the clause's line.
    assert_eq!(assert_safe("select * from t"), "SELECT *\nFROM t");
}

#[test]
fn indents_subqueries_ctes_and_case() {
    assert_eq!(
        assert_safe(
            "with recursive r as (select 1 n union all select n+1 from r where n<10), s as (select 2) \
             select n, row_number() over (partition by n order by n desc) from r \
             where n in (select n from s where n between 1 and 2 and n <> 3) or n is distinct from 4"
        ),
        "\
WITH RECURSIVE r AS (
    SELECT 1 n
    UNION ALL
    SELECT n + 1
    FROM r
    WHERE n < 10
),
s AS (
    SELECT 2
)
SELECT
    n,
    row_number() OVER (PARTITION BY n ORDER BY n DESC)
FROM r
WHERE n IN (
    SELECT n
    FROM s
    WHERE n BETWEEN 1 AND 2
        AND n <> 3
)
    OR n IS DISTINCT FROM 4"
    );
    assert_eq!(
        assert_safe(
            "select case when a then 1 when b then case x when 1 then 2 end else 3 end as x, y from t"
        ),
        "\
SELECT
    CASE
        WHEN a THEN 1
        WHEN b THEN CASE x
            WHEN 1 THEN 2
        END
        ELSE 3
    END AS x,
    y
FROM t"
    );
}

#[test]
fn lays_out_writes_and_ddl() {
    assert_eq!(
        assert_safe(
            "insert into t (a, b) values (1, 2), (3, 4) on conflict (a) do update set b = excluded.b, a = 1 returning *;\n\n\n\
             update t set a = 1 from u where t.id = u.id;delete from t using u where t.id=u.id"
        ),
        "\
INSERT INTO t (a, b)
VALUES
    (1, 2),
    (3, 4)
ON conflict (a) DO UPDATE SET
    b = excluded.b,
    a = 1
RETURNING *;

UPDATE t
SET a = 1
FROM u
WHERE t.id = u.id;
DELETE FROM t
USING u
WHERE t.id = u.id"
    );
    assert_eq!(
        assert_safe(
            "create table if not exists s.t (id bigint primary key, total numeric(12,2) not null default 0, check (total >= 0));"
        ),
        "\
CREATE TABLE IF NOT EXISTS s.t (
    id bigint PRIMARY KEY,
    total numeric(12, 2) NOT NULL DEFAULT 0,
    CHECK (total >= 0)
);"
    );
    // The query of a view or an EXPLAIN is laid out; other statements keep to a line.
    assert_eq!(
        assert_safe("create view v as select a, b from t; explain analyze select 1"),
        "CREATE VIEW v AS\nSELECT\n    a,\n    b\nFROM t;\nEXPLAIN ANALYZE\nSELECT 1"
    );
    assert_eq!(
        assert_safe("set search_path = a,b;grant select , insert on t to bob"),
        "SET search_path = a, b;\nGRANT SELECT, INSERT ON t TO bob"
    );
}

#[test]
fn keeps_postgres_syntax_whole() {
    assert_eq!(
        assert_safe(
            "select a :: text, b->>'k', c->'x'#>>'{y}', arr[1:2], array[1,2], x @> '{\"a\":1}'::jsonb, \
             $1, -1, a=-1, t.*, (r).f, x ?| array['a'], 2 ^ - 3, 'a' || 'b' from t where id = any($2)"
        ),
        "\
SELECT
    a::text,
    b ->> 'k',
    c -> 'x' #>> '{y}',
    arr[1:2],
    array[1, 2],
    x @> '{\"a\":1}'::jsonb,
    $1,
    -1,
    a = -1,
    t.*,
    (r).f,
    x ?| array['a'],
    2 ^ -3,
    'a' || 'b'
FROM t
WHERE id = ANY($2)"
    );
    // Prefixed literals and names that touch keep touching.
    assert_eq!(
        assert_safe("select B'101', X'1f', U&'d\\0061t', U&\"d\\0061t\", E'it\\'s', 1e3, t1.c"),
        "SELECT\n    B'101',\n    X'1f',\n    U&'d\\0061t',\n    U&\"d\\0061t\",\n    E'it\\'s',\n    1e3,\n    t1.c"
    );
}

#[test]
fn digit_dollar_tags_and_bare_point_numbers_stay_whole() {
    // Postgres reads both as one literal; formatting must not reach inside.
    assert_eq!(
        fmt("select $fn1$ select  1 $fn1$"),
        "SELECT $fn1$ select  1 $fn1$"
    );
    assert_eq!(
        fmt("select 1.e-2,1.e+2 ,1."),
        "SELECT\n    1.e-2,\n    1.e+2,\n    1."
    );
    assert_eq!(fmt("select t1.c from t1"), "SELECT t1.c\nFROM t1");
    for sql in [
        "select $fn1$ select  1 $fn1$",
        "select 1.e-2 + 1. - .5e3",
        "select t1.c",
    ] {
        assert_safe(sql);
    }
    // Digit separators (Postgres 16) through to the exponent.
    assert_eq!(fmt("select 1_000e-2"), "SELECT 1_000e-2");
    assert_safe("select 1_000e-2 - 1_0.5_0");
}

#[test]
fn nested_block_comments_hide_their_quotes() {
    // A quote inside the outer comment must not open a string.
    let sql = "select /* outer /* inner */ don't */ 'select  1'";
    assert_eq!(fmt(sql), "SELECT /* outer /* inner */ don't */ 'select  1'");
    assert_safe(sql);
}

#[test]
fn snowflake_stage_paths_stay_whole() {
    let sf = |sql| fmt_in(sql, Dialect::Snowflake);
    assert_eq!(
        sf("copy into t from @mystage/path/file.csv"),
        "COPY INTO t FROM @mystage/path/file.csv"
    );
    assert_eq!(sf("list @~/staged/"), "LIST @~/staged/");
    assert_eq!(
        sf("select $1 from @db.s.st/a-b/c.csv (file_format => 'f')"),
        "SELECT $1\nFROM @db.s.st/a-b/c.csv (file_format => 'f')"
    );
    let opts = FormatOptions {
        dialect: Dialect::Snowflake,
        ..FormatOptions::default()
    };
    for sql in [
        "copy into t from @mystage/path/file.csv",
        "put file:///tmp/x.csv @%t/in/",
        "select a / b from @s/p",
    ] {
        assert_safe_in(sql, &opts);
    }
    // Postgres's @ is an operator (absolute value): no stage there.
    assert_eq!(fmt("select @ a/b"), "SELECT @ a / b");
    assert_safe("select @-5/2, @a/b");
}

#[test]
fn string_literals_comments_and_dollar_bodies_survive_byte_for_byte() {
    let body = "$body$\n  select  1 ;  -- keep   me\n   from   x\n$body$";
    let sql = format!(
        "create function f() returns int as {body} language sql;\n\
         select 'a  b', \"Odd  Name\", 'it''s ; -- not a comment' -- tail  ;  \n\
         /*  block\n   comment */ from t"
    );
    let out = assert_safe(&sql);
    for kept in [
        body,
        "'a  b'",
        "\"Odd  Name\"",
        "'it''s ; -- not a comment'",
        "-- tail  ;  ",
        "/*  block\n   comment */",
    ] {
        assert!(out.contains(kept), "{kept:?} in\n{out}");
    }
    // Words inside comments and strings keep their case.
    assert_eq!(
        assert_safe("select 1 -- select from\n, 'from'"),
        "SELECT\n    1 -- select from\n    ,\n    'from'"
    );
}

#[test]
fn adjacent_string_literals_keep_their_lines() {
    // On separate lines Postgres joins them into one literal; on one line it
    // is an error. Either way the formatter leaves it so.
    assert_eq!(
        assert_safe("select 'a'\n'b', 'c' 'd'"),
        "SELECT\n    'a'\n    'b',\n    'c' 'd'"
    );
    assert_eq!(
        assert_safe("select 'a' /* x */\n'b'"),
        "SELECT 'a' /* x */\n'b'"
    );
}

#[test]
fn comments_stay_at_the_end_of_their_line_or_on_their_own() {
    assert_eq!(
        assert_safe(
            "-- head\n\n\nselect a, -- first\n-- own line\nb /* inline */ from t -- after from\n\
             /* before where */\nwhere x; -- after\n-- next\nselect 2"
        ),
        "\
-- head

SELECT
    a, -- first
    -- own line
    b /* inline */
FROM t -- after from
/* before where */
WHERE x; -- after
-- next
SELECT 2"
    );
    // A trailing line comment never swallows the next token.
    assert_eq!(assert_safe("select 1 --x\n+ 2"), "SELECT 1 --x\n+ 2");
    assert_eq!(
        assert_safe("select count( -- c\n*) from t"),
        "SELECT count( -- c\n*)\nFROM t"
    );
}

#[test]
fn keeps_leading_and_trailing_whitespace() {
    assert_eq!(fmt("\n  select 1  \n\n"), "\n  SELECT 1  \n\n");
    assert_eq!(fmt(""), "");
    assert_eq!(fmt(" \n "), " \n ");
    assert_eq!(fmt("-- only"), "-- only");
}

#[test]
fn keyword_case_and_indent_width_follow_the_options() {
    let sql = "Select a, b From t Where x = 'Select'";
    let with = |keyword_case, indent| {
        assert_safe_in(
            sql,
            &FormatOptions {
                keyword_case,
                indent,
                dialect: Dialect::Postgres,
            },
        )
    };
    assert_eq!(
        with(KeywordCase::Upper, 4),
        "SELECT\n    a,\n    b\nFROM t\nWHERE x = 'Select'"
    );
    assert_eq!(
        with(KeywordCase::Lower, 2),
        "select\n  a,\n  b\nfrom t\nwhere x = 'Select'"
    );
    assert_eq!(
        with(KeywordCase::Preserve, 2),
        "Select\n  a,\n  b\nFrom t\nWhere x = 'Select'"
    );
    // A name after a dot is not a keyword.
    assert_eq!(fmt("select u.order from u"), "SELECT u.order\nFROM u");
}

#[test]
fn snowflake_comments_escapes_and_paths() {
    let sf = |sql: &str| {
        assert_safe_in(
            sql,
            &FormatOptions {
                dialect: Dialect::Snowflake,
                ..FormatOptions::default()
            },
        )
    };
    assert_eq!(
        sf(
            "select v:Customer.name::string, v:items[0], 'it\\'s' // a comment, really\nfrom t qualify row_number() over (order by x) = 1"
        ),
        "\
SELECT
    v:Customer.name::string,
    v:items[0],
    'it\\'s' // a comment, really
FROM t
QUALIFY row_number() OVER (ORDER BY x) = 1"
    );
    // Path steps named like keywords keep their case.
    assert_eq!(
        sf("select v:select, v:from from t"),
        "SELECT\n    v:select,\n    v:from\nFROM t"
    );
    assert_eq!(
        sf("select a from t minus select a from u"),
        "SELECT a\nFROM t\nMINUS\nSELECT a\nFROM u"
    );
    // In Postgres `//` is an operator and `minus` a name.
    assert_eq!(fmt_in("select 4 // 2", Dialect::Postgres), "SELECT 4 // 2");
}

#[test]
fn caret_stays_with_its_token() {
    let sql = "select a,b from t where x=1";
    let opts = FormatOptions::default();
    // In `from` (after "fr"), before `b`, at the end.
    for (caret, want_before) in [
        (sql.find("from").unwrap() + 2, "SELECT\n    a,\n    b\nFR"),
        // Between `,` and `b`: after the comma.
        (sql.find('b').unwrap(), "SELECT\n    a,"),
        (sql.len(), "SELECT\n    a,\n    b\nFROM t\nWHERE x = 1"),
        (0, ""),
    ] {
        let (out, at) = format_with_caret(sql, caret, &opts);
        assert_eq!(&out[..at], want_before, "caret {caret}");
    }
    // In whitespace: before the next token.
    let (out, at) = format_with_caret("select   1", 7, &opts);
    assert_eq!(&out[at..], "1");
    // In trailing whitespace: the same distance from the end.
    let (out, at) = format_with_caret("select 1\n\n", 9, &opts);
    assert_eq!((out.as_str(), at), ("SELECT 1\n\n", 9));
}

#[test]
fn the_dev_fixtures_keep_their_reading_and_are_stable() {
    assert_safe(include_str!("../../../../../scripts/dev-fixtures.sql"));
}

#[test]
fn formats_unfinished_and_odd_sql_without_losing_anything() {
    // An unfinished escape at the very end (it used to panic).
    assert_eq!(fmt("select E'\\"), "SELECT E'\\");
    assert_eq!(fmt_in("select '\\", Dialect::Snowflake), "SELECT '\\");
    for sql in [
        "select E'\\",
        "select (",
        "select )",
        "select ((a)",
        "select case when",
        "select 'open",
        "select $$ open",
        "select /* open",
        "select a from t where",
        ") ) select ,, ;; from",
        "end; case; when; (select",
        "select a[1",
        "select x::",
        "select - - 1, a - -1, a--1\n, 1",
        "select 1from t",
        "select a.  b, a . 5, 1 . x, a. *",
        "select :name, a[lo:hi], $1::int, @x",
        "create table t(a int, b text) ; create table u as select 1",
        "insert into t default values; select * from t for update; select * from t for no key update",
        "merge into t using s on t.id = s.id when matched then update set a = 1 when not matched then insert (a) values (1)",
        "select a from t union (select b from u) order by 1 offset 5 rows fetch next 3 rows only",
        "select x from t left join lateral (select 1) s on true, w where left(x, 1) = 'a'",
        "select * from (values (1, 'a'), (2, 'b')) v(id, name)",
        "select coalesce((select max(x) from t), 0), exists (select 1)",
        "select a from t group by rollup (a, b), cube (c)",
        "select timestamp with time zone '2020-01-01', interval '1 day', x::timestamp(3) with time zone",
        "do $$ begin raise notice 'x'; end $$;",
        "select 1;\r\nselect 2;\r\n",
        "SELECT\tA\tFROM\tT",
        "select é, \"Tâble\", '😀' from naïve",
        "select a from t window w as (partition by b) order by a",
    ] {
        assert_safe(sql);
        assert_safe_in(
            sql,
            &FormatOptions {
                dialect: Dialect::Snowflake,
                ..FormatOptions::default()
            },
        );
    }
}

/// A tiny deterministic PRNG (xorshift), so the fuzz needs no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[(self.next() % items.len() as u64) as usize]
    }
}

#[test]
fn random_token_soup_keeps_its_reading_and_is_stable() {
    const PARTS: &[&str] = &[
        "select",
        "from",
        "where",
        "and",
        "or",
        "between",
        "group",
        "by",
        "order",
        "join",
        "left",
        "on",
        "case",
        "when",
        "then",
        "else",
        "end",
        "with",
        "as",
        "union",
        "all",
        "insert",
        "into",
        "values",
        "update",
        "set",
        "delete",
        "create",
        "table",
        "distinct",
        "limit",
        "in",
        "is",
        "not",
        "null",
        "a",
        "b",
        "t.c",
        "count",
        "x1",
        "(",
        ")",
        "(",
        ")",
        ",",
        ",",
        ";",
        "[",
        "]",
        ".",
        "*",
        "-",
        "+",
        "=",
        "->>",
        "::",
        ":",
        "@>",
        "||",
        "<=",
        "'s'",
        "'a b'",
        "E'q\\'r'",
        "'--x'",
        "\"Q n\"",
        "$$ a  b $$",
        "$t$ x $t$",
        "$1",
        ":p",
        "1",
        "2.5",
        "-- c",
        "/* c */",
        "// c",
        "B'1'",
        "U&'x'",
        "e",
        "u",
        "&",
        "'",
    ];
    const GAPS: &[&str] = &["", " ", " ", " ", "  ", "\n", "\n\n", "\t", " \n "];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for round in 0..3000 {
        let n = 1 + (rng.next() % 30) as usize;
        let mut sql = String::new();
        for _ in 0..n {
            sql.push_str(rng.pick(PARTS));
            sql.push_str(rng.pick(GAPS));
        }
        let dialect = if round % 3 == 0 {
            Dialect::Snowflake
        } else {
            Dialect::Postgres
        };
        let keyword_case = KeywordCase::ALL[round % 3];
        assert_safe_in(
            &sql,
            &FormatOptions {
                keyword_case,
                indent: 2 + 2 * (round % 2),
                dialect,
            },
        );
    }
}
