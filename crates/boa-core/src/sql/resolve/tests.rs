use super::*;
use crate::model::Column;

fn col(name: &str) -> Column {
    Column {
        name: name.into(),
        ty: "text".into(),
        ..Column::default()
    }
}
fn table(name: &str, columns: &[&str]) -> Table {
    Table {
        name: name.into(),
        columns: columns.iter().map(|c| col(c)).collect(),
        ..Table::default()
    }
}
fn view(name: &str, columns: &[&str]) -> Table {
    Table {
        kind: TableKind::View,
        ..table(name, columns)
    }
}
fn schema(name: &str, tables: Vec<Table>) -> Schema {
    Schema {
        name: name.into(),
        tables,
        ..Schema::default()
    }
}

fn schemas() -> Vec<Schema> {
    vec![
        schema(
            "public",
            vec![
                table("users", &["id", "email", "created_at", "payload"]),
                table("orders", &["id", "user_id", "total", "status"]),
                view("active_users", &["id", "email"]),
            ],
        ),
        schema("billing", vec![table("invoices", &["id", "amount"])]),
    ]
}

/// `sql` with `|` at the caret: the text and the caret.
fn caret(sql: &str) -> (String, usize) {
    let pos = sql.find('|').expect("a | marks the caret");
    (sql.replacen('|', "", 1), pos)
}

fn def(sql: &str) -> Option<Target> {
    let (sql, pos) = caret(sql);
    definition_at(&sql, pos, &schemas(), &ResolveOptions::default()).map(|d| d.target)
}

fn table_t(schema: &str, table: &str) -> Option<Target> {
    Some(Target::Table {
        schema: schema.into(),
        table: table.into(),
        kind: TableKind::Table,
    })
}

fn column_t(schema: &str, table: &str, column: &str) -> Option<Target> {
    Some(Target::Column {
        schema: schema.into(),
        table: table.into(),
        kind: TableKind::Table,
        column: column.into(),
    })
}

// --- go to declaration -------------------------------------------------------

#[test]
fn tables_resolve_through_the_search_path_and_schemas() {
    assert_eq!(def("select * from ord|ers"), table_t("public", "orders"));
    assert_eq!(
        def("select * from orders|"),
        table_t("public", "orders"),
        "caret just after"
    );
    assert_eq!(
        def("select * from billing.inv|oices"),
        table_t("billing", "invoices")
    );
    assert_eq!(
        def("select * from bil|ling.invoices"),
        Some(Target::Schema {
            schema: "billing".into()
        })
    );
    assert_eq!(
        def("select * from active_us|ers"),
        Some(Target::Table {
            schema: "public".into(),
            table: "active_users".into(),
            kind: TableKind::View,
        })
    );
    assert_eq!(
        def("select * from \"Orders|\""),
        table_t("public", "orders")
    );
    assert_eq!(def("select * from nowh|ere"), None);
}

#[test]
fn aliases_jump_to_their_declaration_and_declarations_to_their_table() {
    let sql = "select o|.total from orders o";
    let at = caret(sql).0.rfind('o').unwrap();
    assert_eq!(
        def(sql),
        Some(Target::Local {
            kind: LocalKind::Alias,
            range: at..at + 1
        })
    );
    assert_eq!(
        def("select o.total from orders o|"),
        table_t("public", "orders")
    );
    assert_eq!(
        def("select o.tot|al from orders o"),
        column_t("public", "orders", "total")
    );
    assert_eq!(
        def("select u.email from public.users as u where u.i|d = 1"),
        column_t("public", "users", "id")
    );
    // A table named in FROM qualifies its columns.
    assert_eq!(
        def("select orders.sta|tus from orders"),
        column_t("public", "orders", "status")
    );
    assert_eq!(
        def("select ord|ers.status from orders"),
        table_t("public", "orders")
    );
    assert_eq!(
        def("select public.orders.to|tal from public.orders"),
        column_t("public", "orders", "total")
    );
}

#[test]
fn bare_columns_resolve_to_a_table_of_the_statement() {
    assert_eq!(
        def("select ema|il from users"),
        column_t("public", "users", "email")
    );
    assert_eq!(
        def("select email from users u join orders o on o.user_id = u.id where tot|al > 0"),
        column_t("public", "orders", "total")
    );
    assert_eq!(def("select nope| from users"), None);
}

#[test]
fn ctes_and_output_columns_are_local() {
    let sql = "with totals as (select 1) select * from tot|als";
    let (s, _) = caret(sql);
    let at = s.find("totals").unwrap();
    assert_eq!(
        def(sql),
        Some(Target::Local {
            kind: LocalKind::Cte,
            range: at..at + 6
        })
    );
    // Column lists and MATERIALIZED, a second CTE after a comma.
    let sql = "with a(x) as materialized (select 1), b as not materialized (select 2) \
               select * from a, b|";
    let (s, _) = caret(sql);
    let at = s.find("b as").unwrap();
    assert_eq!(
        def(sql),
        Some(Target::Local {
            kind: LocalKind::Cte,
            range: at..at + 1
        })
    );
    // t.col of a CTE: the CTE.
    let sql = "with t as (select 1 as v) select t.v| from t";
    let (s, _) = caret(sql);
    let at = s.find("t as").unwrap();
    assert_eq!(
        def(sql),
        Some(Target::Local {
            kind: LocalKind::Cte,
            range: at..at + 1
        })
    );
    let sql = "select sum(total) as revenue from orders order by reve|nue";
    let (s, _) = caret(sql);
    let at = s.find("revenue").unwrap();
    assert_eq!(
        def(sql),
        Some(Target::Local {
            kind: LocalKind::Output,
            range: at..at + 7
        })
    );
}

#[test]
fn functions_keywords_and_other_statements_resolve_to_nothing() {
    assert_eq!(def("select cou|nt(*) from orders"), None);
    assert_eq!(def("sel|ect 1"), None);
    assert_eq!(def("select 1 |"), None);
    assert_eq!(def("select now()::te|xt"), None);
    // The alias lives in another statement.
    assert_eq!(def("select 1 from orders o; select o|.id"), None);
    assert_eq!(def("-- from orde|rs\nselect 1"), None);
}

// --- usages and rename -------------------------------------------------------

fn texts(sql: &str, ranges: &[Range<usize>]) -> Vec<String> {
    ranges.iter().map(|r| sql[r.clone()].to_owned()).collect()
}

#[test]
fn usages_of_an_alias_a_column_and_a_cte() {
    let (sql, pos) =
        caret("select o.id, o.total from orders o| where o.total > 1; select o from x o");
    let u = usages_at(&sql, pos, &schemas(), &ResolveOptions::default());
    assert_eq!(texts(&sql, &u), ["o", "o", "o", "o"]);
    assert!(
        u.iter().all(|r| r.end < sql.find(';').unwrap()),
        "same statement only"
    );

    let (sql, pos) = caret("select o.total, total from orders o where o.tot|al > 1");
    let u = usages_at(&sql, pos, &schemas(), &ResolveOptions::default());
    assert_eq!(texts(&sql, &u), ["total", "total", "total"]);

    let (sql, pos) = caret("with t| as (select 1) select * from t join t t2 on true");
    let u = usages_at(&sql, pos, &schemas(), &ResolveOptions::default());
    assert_eq!(texts(&sql, &u), ["t", "t", "t"]);

    let (sql, pos) = caret("select cou|nt(*) from orders");
    assert!(usages_at(&sql, pos, &schemas(), &ResolveOptions::default()).is_empty());
}

#[test]
fn rename_covers_locals_only() {
    let (sql, pos) = caret("select o.id from orders o| where o.total > 1");
    let r = rename_ranges(&sql, pos, &schemas(), &ResolveOptions::default()).unwrap();
    assert_eq!(texts(&sql, &r), ["o", "o", "o"]);

    let (sql, pos) = caret("with tot|als as (select 1) select * from totals");
    let r = rename_ranges(&sql, pos, &schemas(), &ResolveOptions::default()).unwrap();
    assert_eq!(r.len(), 2);

    let (sql, pos) = caret("select * from ord|ers");
    assert_eq!(
        rename_ranges(&sql, pos, &schemas(), &ResolveOptions::default()),
        None
    );
}

// --- warnings ---------------------------------------------------------------

fn problems_in(sql: &str, schemas: &[Schema], opts: &ResolveOptions) -> Vec<(String, String)> {
    unresolved(sql, schemas, opts)
        .into_iter()
        .map(|p| (sql[p.range].to_owned(), p.message))
        .collect()
}

fn problems(sql: &str) -> Vec<(String, String)> {
    problems_in(sql, &schemas(), &ResolveOptions::default())
}

fn flagged(sql: &str) -> Vec<String> {
    problems(sql).into_iter().map(|p| p.0).collect()
}

#[test]
fn unknown_tables_are_flagged() {
    assert_eq!(
        problems("select * from orderz"),
        [("orderz".to_owned(), "Unknown table “orderz”".to_owned())]
    );
    assert_eq!(
        problems("select * from billing.nope"),
        [(
            "nope".to_owned(),
            "Unknown table “nope” in schema “billing”".to_owned()
        )]
    );
    assert_eq!(flagged("insert into nope (a) values (1)"), ["nope"]);
    assert_eq!(flagged("update nope set a = 1"), ["nope"]);
    assert_eq!(flagged("delete from nope where true"), ["nope"]);
    assert_eq!(flagged("select 1 from users join nope on true"), ["nope"]);
    assert_eq!(flagged("explain analyze select * from nope"), ["nope"]);
    assert_eq!(flagged("create view v as select * from nope"), ["nope"]);
    assert_eq!(flagged("select 1;\nselect * from \"Nope\""), ["\"Nope\""]);
}

#[test]
fn unknown_columns_are_flagged() {
    assert_eq!(
        problems("select o.totl from orders o"),
        [(
            "totl".to_owned(),
            "Unknown column “totl” in table public.orders".to_owned()
        )]
    );
    assert_eq!(flagged("select orders.nope from orders"), ["nope"]);
    assert_eq!(
        problems("select emial from users"),
        [("emial".to_owned(), "Unknown column “emial”".to_owned())]
    );
    assert_eq!(
        flagged("update users set emial = 'x' where id = 1"),
        ["emial"]
    );
    assert_eq!(
        flagged("insert into orders (id, totl) values (1, 2)"),
        ["totl"]
    );
    assert_eq!(
        flagged("select u.email, o.nope, missing from users u join orders o on o.user_id = u.id"),
        ["nope", "missing"]
    );
    assert_eq!(flagged("select id from users where emial = 'x'"), ["emial"]);
    assert_eq!(
        flagged("select * from users u join orders o on o.user_id = u.id where u.emial = 1"),
        ["emial"]
    );
}

/// The warnings must never cry wolf: each of these is valid SQL (or can't
/// be judged without a parser or a catalog that isn't loaded).
#[test]
fn no_false_positives() {
    let ok = [
        // CTEs, with column lists, MATERIALIZED, recursive.
        "with t as (select 1 as x) select x from t",
        "with t(a) as (select 1) select a from t",
        "with t as materialized (select 1) select * from t",
        "with recursive r(n) as (select 1 union all select n + 1 from r where n < 5) select n from r",
        // Aliases, output columns, implicit aliases.
        "select u.id from users u",
        "select total as t2 from orders order by t2",
        "select count(*) n from orders order by n",
        "select case when total > 1 then 'a' else 'b' end bucket from orders order by bucket",
        "select status s, count(*) from orders group by s",
        // Functions, in FROM too.
        "select * from generate_series(1, 3) g",
        "select now(), count(*) from users",
        "select * from unnest(array[1, 2]) as x(n)",
        "select extract(epoch from created_at) from users",
        "select substring(email from 2 for 3), trim(both ' ' from email) from users",
        "select date_part('year', created_at) from users",
        "select make_interval(days => 1) from users",
        // Catalog schemas, pg_ names.
        "select * from information_schema.tables",
        "select * from pg_catalog.pg_class",
        "select * from pg_tables",
        "select relname from pg_class",
        // Tables the script makes.
        "create temp table tmp as select 1 as a; select a, zzz from tmp",
        "select * into newt from users; select whatever from newt",
        "create table if not exists public.made (id int); insert into made (id, x) values (1, 2)",
        "create or replace view v2 as select 1 as x; select x, y from v2",
        "alter table users add column nickname text; select nickname from users",
        "alter table users rename to people; select * from people",
        // Schemas that aren't loaded; a moved search path.
        "select * from other.thing",
        "select a.b.c.d from users",
        "set search_path to elsewhere; select * from thing",
        // Values, types, specials.
        "select date '2020-01-01', current_date, current_user, localtimestamp from users",
        "select id::text, cast(id as text), id::numeric(12, 2) from users",
        "select ctid, xmin, tableoid from users",
        "select * from users where email is distinct from 'x'",
        "select * from users where email is not distinct from 'x'",
        "select * from orders where total > any (array[1, 2])",
        "select interval '1 day', true, false, null from users",
        "select email collate \"C\" from users",
        "select email from users order by email desc nulls last limit 10 offset 5",
        "select row_number() over w from users window w as (order by id)",
        "select u from users u",
        "select users from users",
        "select payload ->> 'channel' from users",
        // Locks and upserts.
        "select * from orders for update of orders",
        "select * from orders for no key update",
        "insert into orders (id, user_id) values (1, 2) on conflict (id) do update set total = excluded.total",
        "insert into orders (id) values (1) on conflict on constraint orders_pkey do nothing",
        "insert into orders (id, user_id) select id, id from users",
        // Joins the scope can't fully see: no bare-column checks.
        "select * from users join orders using (id)",
        "select amount from users u join orders o on o.user_id = u.id, billing.invoices i",
        "select whatever from users u, lateral (select 1 as v) x",
        "delete from orders using users where orders.user_id = users.id and whatever = 1",
        "select whatever from (select 1 as whatever) s",
        "select * from users u where exists (select 1 from orders o where o.user_id = u.id)",
        "select (select max(total) from orders o2 where o2.user_id = u.id) from users u",
        // Unknown qualifiers aren't judged.
        "select x.id from users",
        "select new.id, old.id from users",
        // DDL and other statements.
        "create table foo (id int); drop table bar; truncate baz; grant select on users to bob",
        "revoke all on users from bob",
        "create index on users (lower(email))",
        "comment on table users is 'x'",
        "select 1",
        "values (1, 2)",
        "table users",
        // Strings, comments, parameters.
        "select 'from nowhere' from users -- from nope\n",
        "select /* from nope */ email from users where id = $1",
        "select email from users where id = :id",
        "begin; select 1; commit",
        // Quoted identifiers.
        "select \"Email\" from \"Users\"",
        "select * from \"public\".\"orders\"",
        "select email as \"E-mail\" from users",
        // More shapes.
        "select email from users where id in (select user_id from orders)",
        "update orders set total = 0 from users where users.id = orders.user_id",
        "with x as (select 1) insert into orders select * from x",
        "select * from users natural join orders",
        "select id from users union select id from orders",
        "select json_build_object('a', email), coalesce(email, '') from users",
        "insert into users default values",
        "select * from users tablesample system (10)",
        "select percentile_cont(0.5) within group (order by total) from orders",
        "select id from users order by id fetch first 5 rows only",
        "select email from users group by 1 having count(*) > 1",
        "select * from users where (id, email) = (1, 'x')",
        "select 'a;b' from users; select 1",
        "select * from orders for update skip locked",
    ];
    let wrong: Vec<_> = ok
        .iter()
        .map(|sql| (sql, problems(sql)))
        .filter(|(_, p)| !p.is_empty())
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn nothing_is_flagged_without_a_loaded_catalog() {
    assert!(unresolved("select * from nope", &[], &ResolveOptions::default()).is_empty());
    // Only `billing` loaded: unqualified names may live in `public`.
    let billing: Vec<Schema> = schemas()
        .into_iter()
        .filter(|s| s.name == "billing")
        .collect();
    assert_eq!(
        problems_in(
            "select * from nope; select * from billing.nope2",
            &billing,
            &ResolveOptions::default()
        )
        .into_iter()
        .map(|p| p.0)
        .collect::<Vec<_>>(),
        ["nope2"]
    );
    // A search path that is loaded checks unqualified names again; the
    // default schema alone doesn't (it isn't where the server looks).
    let opts = ResolveOptions {
        default_schema: Some("billing".into()),
        ..ResolveOptions::default()
    };
    assert_eq!(problems_in("select * from nope", &billing, &opts), []);
    let opts = ResolveOptions {
        search_path: vec!["billing".into()],
        ..ResolveOptions::default()
    };
    assert_eq!(
        problems_in("select * from nope", &billing, &opts)
            .into_iter()
            .map(|p| p.0)
            .collect::<Vec<_>>(),
        ["nope"]
    );
}

#[test]
fn snowflake_names_fold_to_upper_case() {
    let sf = vec![schema("PUBLIC", vec![table("ORDERS", &["ID", "TOTAL"])])];
    let opts = ResolveOptions {
        default_schema: Some("PUBLIC".into()),
        search_path: vec!["PUBLIC".into()],
        dialect: Dialect::Snowflake,
    };
    assert_eq!(problems_in("select id, total from orders", &sf, &opts), []);
    assert_eq!(
        problems_in(
            "select o.nope from Orders o; select * from nope",
            &sf,
            &opts
        )
        .into_iter()
        .map(|p| p.0)
        .collect::<Vec<_>>(),
        ["nope", "nope"]
    );
    // The session's schema unknown (no search path): only qualified names.
    let unknown = ResolveOptions {
        search_path: Vec::new(),
        default_schema: None,
        dialect: Dialect::Snowflake,
    };
    assert_eq!(
        problems_in(
            "select nope from orders; select * from nope; select * from public.nope",
            &sf,
            &unknown
        )
        .into_iter()
        .map(|p| p.0)
        .collect::<Vec<_>>(),
        ["nope"]
    );
    // USE moves the default schema.
    assert_eq!(
        problems_in("use schema other; select * from nope", &sf, &opts),
        []
    );
}

#[test]
fn describe_shows_a_columns_type_and_its_table() {
    let mut s = schemas();
    let orders = &mut s[0].tables[1];
    orders.rows = 98_120;
    orders.columns[0] = Column {
        name: "id".into(),
        ty: "bigint".into(),
        pk: true,
        default: Some("nextval('orders_id_seq'::regclass)".into()),
        ..Column::default()
    };
    orders.columns[1] = Column {
        name: "user_id".into(),
        ty: "integer".into(),
        nullable: false,
        ..Column::default()
    };
    orders.columns[2] = Column {
        name: "total".into(),
        ty: "numeric(10,2)".into(),
        nullable: true,
        ..Column::default()
    };
    let opts = ResolveOptions::default();
    let hover = |sql: &str, at: &str| {
        let pos = sql.find(at).unwrap() + 1;
        let def = definition_at(sql, pos, &s, &opts).unwrap();
        describe(&def.target, &s).unwrap()
    };
    let sql = "select o.total, o.user_id, id from orders o";
    assert_eq!(
        hover(sql, "total"),
        "`total` **numeric(10,2)**\n\ncolumn of table `public.orders`"
    );
    assert_eq!(
        hover(sql, "user_id"),
        "`user_id` **integer** · not null\n\ncolumn of table `public.orders`"
    );
    assert_eq!(
        hover(sql, "id from"),
        "`id` **bigint** · primary key · default `nextval('orders_id_seq'::regclass)`\n\n\
         column of table `public.orders`"
    );
    assert_eq!(
        hover(sql, "orders o"),
        "table `public.orders`\n\n4 columns · ~98k rows"
    );
    assert_eq!(
        hover("select id from active_users", "active_users"),
        "view `public.active_users`\n\n2 columns"
    );
    // A local name has no card.
    let def = definition_at(sql, sql.find("o.total").unwrap(), &s, &opts).unwrap();
    assert_eq!(describe(&def.target, &s), None);
}

// --- scoping (review findings) -------------------------------------------------

fn rename(sql: &str) -> Option<Vec<String>> {
    let (sql, pos) = caret(sql);
    let r = rename_ranges(&sql, pos, &schemas(), &ResolveOptions::default())?;
    Some(texts(&sql, &r))
}

fn renamed(sql: &str, to: &str) -> String {
    let (text, pos) = caret(sql);
    let mut ranges = rename_ranges(&text, pos, &schemas(), &ResolveOptions::default()).unwrap();
    ranges.reverse();
    let mut out = text.clone();
    for r in ranges {
        out.replace_range(r, to);
    }
    out
}

#[test]
fn a_ctes_columns_are_not_the_cte() {
    assert_eq!(
        renamed("with t| as (select 1 as v) select t.v from t", "renamed"),
        "with renamed as (select 1 as v) select renamed.v from renamed"
    );
    // Go to Declaration on the column still goes to the CTE.
    assert!(matches!(
        def("with t as (select 1 as v) select t.v| from t"),
        Some(Target::Local {
            kind: LocalKind::Cte,
            ..
        })
    ));
}

#[test]
fn an_inner_alias_shadows_an_outer_one() {
    let sql = "select x.id from users x| where exists (select 1 from orders x where x.total = 1)";
    assert_eq!(
        renamed(sql, "u"),
        "select u.id from users u where exists (select 1 from orders x where x.total = 1)"
    );
    // x.total is orders.total, not an unknown column of users.
    assert_eq!(flagged(&sql.replace('|', "")), Vec::<String>::new());
    assert_eq!(
        def("select x.id from users x where exists (select 1 from orders x where x.to|tal = 1)"),
        column_t("public", "orders", "total")
    );
    // An outer alias is still seen from inside (a correlated subquery).
    assert_eq!(
        def("select 1 from users u where exists (select 1 from orders o where o.user_id = u.i|d)"),
        column_t("public", "users", "id")
    );
    // A CTE body's alias isn't seen outside it.
    assert_eq!(
        def("with c as (select * from orders o) select o.to|tal from c"),
        None
    );
}

#[test]
fn an_output_alias_is_not_the_column_it_is_made_of() {
    assert_eq!(
        renamed("select id as id| from users order by id", "renamed"),
        "select id as renamed from users order by renamed"
    );
    assert_eq!(
        def("select i|d as id from users order by id"),
        column_t("public", "users", "id")
    );
    // WHERE can't use an output alias: the table's column.
    assert_eq!(
        def("select email as id from users where i|d = 1"),
        column_t("public", "users", "id")
    );
    assert_eq!(
        rename("select total * 2 as t| from orders group by t having t > 1")
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn a_cast_type_is_not_a_name() {
    assert_eq!(
        renamed("select cast(id as text), text.id from users text|", "u"),
        "select cast(id as text), u.id from users u"
    );
    assert_eq!(def("select cast(id as te|xt) from users text"), None);
}

#[test]
fn snowflake_slash_comments_are_comments() {
    let sf = vec![schema("PUBLIC", vec![table("ORDERS", &["ID", "TOTAL"])])];
    let opts = ResolveOptions {
        default_schema: Some("PUBLIC".into()),
        search_path: vec!["PUBLIC".into()],
        dialect: Dialect::Snowflake,
    };
    assert_eq!(
        problems_in(
            "select * from public.orders // from public.nope",
            &sf,
            &opts
        ),
        []
    );
    assert_eq!(
        problems_in(r"select 'it\'s' from public.orders", &sf, &opts),
        []
    );
    // In Postgres `//` is no comment (an operator): still checked.
    assert_eq!(flagged("select 1 // 2 from public.nope"), ["nope"]);
}

#[test]
fn quoted_names_differing_in_case_are_different_aliases() {
    // `x` and `"X"` are two aliases in Postgres; `x` and `"x"` one.
    assert_eq!(
        renamed(
            r#"select x.id, "X".id from users x| join orders "X" on x.id = "X".id"#,
            "u"
        ),
        r#"select u.id, "X".id from users u join orders "X" on u.id = "X".id"#
    );
    assert_eq!(
        rename(r#"select "x".id from users x|"#).unwrap(),
        [r#""x""#, "x"]
    );
}

#[test]
fn a_column_wins_over_a_whole_row_alias_of_the_same_name() {
    // Postgres reads `total` as orders.total, not the row alias.
    assert_eq!(
        def("select tot|al from orders total"),
        column_t("public", "orders", "total")
    );
    assert_eq!(
        rename("select total from orders total|").unwrap(),
        ["total"]
    );
    // A whole-row reference where no column has the name.
    assert!(matches!(
        def("select o| from orders o"),
        Some(Target::Local {
            kind: LocalKind::Alias,
            ..
        })
    ));
    // Unknown columns (a table not loaded): it might be one, so nothing.
    assert_eq!(def("select o| from nowhere o"), None);
}

#[test]
fn escape_strings_and_nested_comments_hide_their_contents() {
    assert_eq!(
        renamed(r"select E'it\'s x \'done', x.id from users x|", "u"),
        r"select E'it\'s x \'done', u.id from users u"
    );
    assert_eq!(
        renamed(
            "select /* outer /* inner */ from orders x */ x.id from users x|",
            "u"
        ),
        "select /* outer /* inner */ from orders x */ u.id from users u"
    );
    assert_eq!(
        flagged("select 1 /* a /* b */ from public.nope */ from users"),
        Vec::<String>::new()
    );
}

#[test]
fn a_nested_with_shadows_an_outer_cte() {
    let sql = "with t| as (select 1 as v) select t.v from t \
               where exists (with t as (select 2 as v) select 1 from t where t.v = 2)";
    assert_eq!(
        renamed(sql, "r"),
        "with r as (select 1 as v) select r.v from r \
         where exists (with t as (select 2 as v) select 1 from t where t.v = 2)"
    );
}

// --- query scopes: set operations, CTE bodies, shadowing ---------------------

/// What renaming the name at `|` to `zz` gives; None when it is declined.
fn renamed_zz(sql: &str) -> Option<String> {
    let (text, pos) = caret(sql);
    let ranges = rename_ranges(&text, pos, &schemas(), &ResolveOptions::default())?;
    let mut out = text;
    for r in ranges.into_iter().rev() {
        out.replace_range(r, "zz");
    }
    Some(out)
}

/// Each renames to exactly this (None: declined, nothing edited).
fn assert_renames(cases: &[(&str, Option<&str>)]) {
    let wrong: Vec<String> = cases
        .iter()
        .filter_map(|(sql, want)| {
            let got = renamed_zz(sql);
            (got.as_deref() != *want).then(|| format!("{sql}\n   got {got:?}\n  want {want:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn rename_follows_sql_scopes() {
    assert_renames(&[
        // 1. `x.*` is a use of x.
        (
            "with c as (select 1 as v) select x.* from c x|",
            Some("with c as (select 1 as v) select zz.* from c zz"),
        ),
        (
            "select total.* from orders total|",
            Some("select zz.* from orders zz"),
        ),
        // 2. An output read through its CTE: not followed, so declined.
        ("with c as (select 1 as v|) select c.v from c", None),
        ("with c as (select 1 as v|) select v from c", None),
        // 3. Each branch of a set operation has its own aliases.
        (
            "select x.id from users x| union all select x.id from orders x",
            Some("select zz.id from users zz union all select x.id from orders x"),
        ),
        (
            "select x.id from users x union all select x.id from orders x|",
            Some("select x.id from users x union all select zz.id from orders zz"),
        ),
        // 4. A nonrecursive CTE isn't visible in its own body.
        (
            "with users| as (select id from users) select * from users",
            Some("with zz as (select id from users) select * from zz"),
        ),
        (
            "with recursive t| as (select 1 union all select 1 from t) select * from t",
            Some("with recursive zz as (select 1 union all select 1 from zz) select * from zz"),
        ),
        // 5. Parentheses around an ORDER BY / GROUP BY item.
        (
            "select 1 as v| order by (v)",
            Some("select 1 as zz order by (zz)"),
        ),
        (
            "select 1 as v| group by ((v))",
            Some("select 1 as zz group by ((zz))"),
        ),
        // 6. A named argument's label.
        (
            "select make_interval(days => 1), days.id from orders days|",
            Some("select make_interval(days => 1), zz.id from orders zz"),
        ),
        (
            "select f(days := 1), days.id from orders days|",
            Some("select f(days := 1), zz.id from orders zz"),
        ),
    ]);
}

#[test]
fn rename_stops_at_other_scopes_or_declines() {
    assert_renames(&[
        // A derived table's alias shadows too (never the outer x).
        (
            "select x.id from users x| where exists (select 1 from (select 1 as id) x where x.id = 1)",
            Some(
                "select zz.id from users zz where exists (select 1 from (select 1 as id) x where x.id = 1)",
            ),
        ),
        // ORDER BY an expression reads input columns, not outputs.
        (
            "select id + 1 as total| from orders order by total + 1",
            Some("select id + 1 as zz from orders order by total + 1"),
        ),
        // ORDER BY after a UNION names the first branch's outputs.
        (
            "select 1 as v| union select 2 as v order by v",
            Some("select 1 as zz union select 2 as v order by zz"),
        ),
        // USING joins on the CTE's output.
        (
            "with c as (select 1 as id|) select 1 from c join orders using (id)",
            None,
        ),
        // A schema-qualified table isn't the CTE of the same name.
        (
            "with users| as (select 1 as v) select users.id from public.users",
            Some("with zz as (select 1 as v) select users.id from public.users"),
        ),
    ]);
}

#[test]
fn warnings_respect_branches_and_shadowing() {
    let wrong: Vec<_> = [
        "select x.id from users x union all select x.total from orders x",
        "select x.id from users x where exists (select 1 from (select 1 as foo) x where x.foo = 1)",
        "select x.id from users x where exists (select 1 from generate_series(1, 3) x where x.foo = 1)",
        "with users as (select id as foo from users) select users.foo from users",
    ]
    .into_iter()
    .filter(|sql| !flagged(sql).is_empty())
    .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}
