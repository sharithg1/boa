use super::*;
use crate::model::Table;

#[test]
fn trigger_events_from_definitions() {
    assert_eq!(
        trigger_events(
            "CREATE TRIGGER touch BEFORE INSERT OR UPDATE ON public.t FOR EACH ROW EXECUTE FUNCTION f()"
        ),
        "BEFORE INSERT OR UPDATE"
    );
    assert_eq!(
        trigger_events(
            "CREATE CONSTRAINT TRIGGER c AFTER DELETE ON t DEFERRABLE FOR EACH ROW EXECUTE FUNCTION f()"
        ),
        "AFTER DELETE"
    );
    assert_eq!(
        trigger_events(
            "CREATE TRIGGER v INSTEAD OF UPDATE OF a, b ON v FOR EACH ROW EXECUTE FUNCTION f()"
        ),
        "INSTEAD OF UPDATE OF a, b"
    );
    // A trigger named like a keyword: the first timing keyword is the timing.
    assert_eq!(
        trigger_events(
            "CREATE TRIGGER \"after\" BEFORE TRUNCATE ON t FOR EACH STATEMENT EXECUTE FUNCTION f()"
        ),
        "BEFORE TRUNCATE"
    );
    assert_eq!(trigger_events("nonsense"), "");
}

#[test]
fn routine_ddl_adds_the_statement_end_and_comment() {
    let def = "CREATE OR REPLACE FUNCTION public.add(a integer, b integer)\n RETURNS integer\n LANGUAGE sql\nAS $function$ select a + b $function$\n";
    assert_eq!(
        routine_ddl(
            def,
            false,
            "public.add(a integer, b integer)",
            Some("'sums'")
        ),
        format!(
            "{};\n\nCOMMENT ON FUNCTION public.add(a integer, b integer) IS 'sums';\n",
            def.trim_end()
        )
    );
    assert_eq!(
        routine_ddl(
            "CREATE OR REPLACE PROCEDURE p()\n BEGIN ATOMIC\nEND",
            true,
            "p()",
            None
        ),
        "CREATE OR REPLACE PROCEDURE p()\n BEGIN ATOMIC\nEND;\n"
    );
    assert!(routine_ddl("x", true, "s.p()", Some("'c'")).contains("COMMENT ON PROCEDURE s.p()"));
}

#[test]
fn sequence_ddl_shapes() {
    let mut p = SequenceParts {
        qualified: "public.ticket".into(),
        ty: "integer".into(),
        start: 1000,
        increment: 10,
        min: 1,
        max: 2147483647,
        cache: 5,
        comment: Some("'tickets'".into()),
        ..SequenceParts::default()
    };
    assert_eq!(
        sequence_ddl(&p),
        "CREATE SEQUENCE public.ticket
    AS integer
    START WITH 1000
    INCREMENT BY 10
    MINVALUE 1
    MAXVALUE 2147483647
    CACHE 5;

COMMENT ON SEQUENCE public.ticket IS 'tickets';
"
    );
    p.comment = None;
    p.cycle = true;
    p.unlogged = true;
    p.owner = Some(("public.orders.id".into(), false));
    let ddl = sequence_ddl(&p);
    assert!(ddl.starts_with("CREATE UNLOGGED SEQUENCE public.ticket\n"));
    assert!(ddl.contains("    CACHE 5\n    CYCLE;\n"));
    assert!(ddl.ends_with("\nALTER SEQUENCE public.ticket OWNED BY public.orders.id;\n"));
    p.owner = Some(("public.orders.id".into(), true));
    let ddl = sequence_ddl(&p);
    assert!(ddl.starts_with("-- The identity sequence of public.orders.id"));
    assert!(!ddl.contains("OWNED BY"));
}

#[test]
fn type_ddl_shapes() {
    let mood = TypeParts {
        qualified: "public.mood".into(),
        kind: TypeKind::Enum,
        labels: vec!["'sad'".into(), "'it''s ok'".into()],
        comment: Some("'feelings'".into()),
        ..TypeParts::default()
    };
    assert_eq!(
        type_ddl(&mood),
        "CREATE TYPE public.mood AS ENUM (\n    'sad',\n    'it''s ok'\n);\n\nCOMMENT ON TYPE public.mood IS 'feelings';\n"
    );
    let empty = TypeParts {
        qualified: "public.e".into(),
        ..TypeParts::default()
    };
    assert_eq!(type_ddl(&empty), "CREATE TYPE public.e AS ENUM ();\n");

    let pct = TypeParts {
        qualified: "public.percent".into(),
        kind: TypeKind::Domain,
        base_type: "numeric(5,2)".into(),
        default: Some("0".into()),
        not_null: true,
        checks: vec![
            (
                "percent_check".into(),
                "CHECK (VALUE >= 0::numeric AND VALUE <= 100::numeric)".into(),
            ),
            ("percent_not_null".into(), "NOT NULL".into()),
        ],
        ..TypeParts::default()
    };
    assert_eq!(
        type_ddl(&pct),
        "CREATE DOMAIN public.percent AS numeric(5,2)
    DEFAULT 0
    NOT NULL
    CONSTRAINT percent_check CHECK (VALUE >= 0::numeric AND VALUE <= 100::numeric);
"
    );

    let range = TypeParts {
        qualified: "public.money_range".into(),
        kind: TypeKind::Composite,
        attributes: vec![
            ("low".into(), "numeric(10,2)".into(), None),
            (
                "\"High\"".into(),
                "numeric(10,2)".into(),
                Some("'top'".into()),
            ),
        ],
        ..TypeParts::default()
    };
    assert_eq!(
        type_ddl(&range),
        "CREATE TYPE public.money_range AS (
    low numeric(10,2),
    \"High\" numeric(10,2)
);

COMMENT ON COLUMN public.money_range.\"High\" IS 'top';
"
    );
}

#[test]
fn trigger_and_extension_ddl() {
    let def = "CREATE TRIGGER touch BEFORE UPDATE ON public.t FOR EACH ROW EXECUTE FUNCTION f()";
    assert_eq!(
        trigger_ddl(def, "O", "touch", "public.t", None),
        format!("{def};\n")
    );
    assert_eq!(
        trigger_ddl(def, "D", "touch", "public.t", Some("'x'")),
        format!(
            "{def};\nALTER TABLE public.t DISABLE TRIGGER touch;\n\nCOMMENT ON TRIGGER touch ON public.t IS 'x';\n"
        )
    );
    assert!(trigger_ddl(def, "A", "touch", "public.t", None).contains("ENABLE ALWAYS TRIGGER"));
    assert_eq!(
        extension_ddl("citext", "public", "'1.6'", Some("'text'")),
        "CREATE EXTENSION IF NOT EXISTS citext WITH SCHEMA public VERSION '1.6';\n\nCOMMENT ON EXTENSION citext IS 'text';\n"
    );
}

#[test]
fn attaches_objects_to_their_schemas_and_tables() {
    let schema = |name: &str, tables: &[&str]| Schema {
        name: name.into(),
        tables: tables
            .iter()
            .map(|t| Table {
                name: (*t).into(),
                ..Table::default()
            })
            .collect(),
        ..Schema::default()
    };
    let mut schemas = vec![schema("public", &["users"]), schema("audit", &["users"])];
    let routine = |name: &str| Routine {
        name: name.into(),
        ..Routine::default()
    };
    let trigger = |name: &str| Trigger {
        name: name.into(),
        ..Trigger::default()
    };
    attach_objects(
        &mut schemas,
        Objects {
            routines: vec![
                ("public".into(), routine("f")),
                ("gone".into(), routine("g")),
            ],
            sequences: vec![(
                "audit".into(),
                Sequence {
                    name: "s".into(),
                    ..Sequence::default()
                },
            )],
            types: vec![(
                "public".into(),
                UserType {
                    name: "mood".into(),
                    ..UserType::default()
                },
            )],
            triggers: vec![
                (("audit".into(), "users".into()), trigger("t")),
                (("audit".into(), "gone".into()), trigger("u")),
            ],
        },
    );
    assert_eq!(schemas[0].routines, vec![routine("f")]);
    assert!(schemas[1].routines.is_empty());
    assert_eq!(schemas[1].sequences[0].name, "s");
    assert_eq!(schemas[0].types[0].name, "mood");
    assert!(schemas[0].tables[0].triggers.is_empty());
    assert_eq!(schemas[1].tables[0].triggers, vec![trigger("t")]);
}

/// The `boa_fx` fixtures (scripts/dev-fixtures.sql), read only: what the
/// explorer lists and the DDL of each kind (skipped without PGHOST).
#[tokio::test(flavor = "multi_thread")]
async fn live_objects_of_the_fixtures() {
    let Some((config, password)) = super::super::tests::live_config() else {
        eprintln!("PGHOST not set: skipping live Postgres test");
        return;
    };
    let pg = Pg::default();
    pg.connect(config.clone(), password).await.unwrap();
    let db = config.database.clone();
    let started = std::time::Instant::now();
    let schemas = pg
        .introspect("test", &db, &["boa_fx".to_owned()])
        .await
        .unwrap();
    eprintln!("introspected boa_fx in {:?}", started.elapsed());
    let Some(fx) = schemas.first() else {
        eprintln!("no boa_fx schema (run scripts/dev-fixtures.sh): skipping");
        return;
    };

    // Tables, views and materialized views apart.
    let kind = |name: &str| fx.tables.iter().find(|t| t.name == name).unwrap().kind;
    assert_eq!(
        kind("daily_lines"),
        crate::model::TableKind::MaterializedView
    );
    assert_eq!(kind("active_products"), crate::model::TableKind::View);
    assert_eq!(kind("counters"), crate::model::TableKind::Table);

    // Functions and procedures, none of citext's.
    let names: Vec<String> = fx.routines.iter().map(Routine::signature).collect();
    assert!(
        names.contains(&"slow(seconds double precision)".to_owned()),
        "{names:?}"
    );
    let bump = fx.routines.iter().find(|r| r.name == "bump").unwrap();
    assert_eq!(bump.kind, RoutineKind::Procedure);
    assert_eq!(bump.result, None);
    assert_eq!(bump.signature(), "bump(counter text, step integer)");
    let slow_rows = fx.routines.iter().find(|r| r.name == "slow_rows").unwrap();
    assert_eq!(slow_rows.kind, RoutineKind::Function);
    assert_eq!(slow_rows.language, "plpgsql");
    assert!(slow_rows.result.as_deref().unwrap().starts_with("TABLE("));
    assert!(
        !fx.routines.iter().any(|r| r.name.starts_with("citext")),
        "extension functions are left out: {names:?}"
    );

    // Sequences: free-standing and owned.
    let seq = |name: &str| fx.sequences.iter().find(|s| s.name == name).unwrap();
    assert_eq!(seq("ticket_no").ty, "integer");
    assert_eq!(seq("ticket_no").owned_by, None);
    assert_eq!(
        seq("counters_id_seq").owned_by.as_deref(),
        Some("counters.id")
    );

    // Types: enum labels in order, the domain's base type, composite
    // attributes; not citext, not the tables' row types.
    let ty = |name: &str| fx.types.iter().find(|t| t.name == name);
    let mood = ty("mood").unwrap();
    assert_eq!(
        (mood.kind, mood.labels.as_slice()),
        (
            TypeKind::Enum,
            &["sad".to_owned(), "ok".to_owned(), "happy".to_owned()][..]
        )
    );
    assert_eq!(
        ty("percent").unwrap().base_type.as_deref(),
        Some("numeric(5,2)")
    );
    let range = ty("money_range").unwrap();
    assert_eq!(range.kind, TypeKind::Composite);
    let attrs: Vec<(&str, &str)> = range
        .attributes
        .iter()
        .map(|a| (a.name.as_str(), a.ty.as_str()))
        .collect();
    assert_eq!(
        attrs,
        [
            ("low", "numeric(10,2)"),
            ("high", "numeric(10,2)"),
            ("currency", "character(3)")
        ]
    );
    assert!(ty("citext").is_none() && ty("counters").is_none());

    // Triggers on their table.
    let counters = fx.tables.iter().find(|t| t.name == "counters").unwrap();
    assert_eq!(counters.triggers.len(), 1);
    assert_eq!(counters.triggers[0].name, "counters_touch");
    assert_eq!(
        trigger_events(&counters.triggers[0].definition),
        "BEFORE INSERT OR UPDATE"
    );

    // Extensions, per database.
    let ext = pg.extensions("test", &db).await.unwrap();
    let citext = ext.iter().find(|e| e.name == "citext").unwrap();
    assert_eq!(citext.schema, "boa_fx");
    assert!(!citext.version.is_empty());

    // The DDL of each kind.
    let ddl = |object: DbObject| {
        let pg = &pg;
        let db = db.clone();
        async move { pg.object_ddl("test", &db, &object).await }
    };
    let s = |x: &str| x.to_owned();
    let slow = fx.routines.iter().find(|r| r.name == "slow").unwrap();
    assert_eq!(slow.arg_types, "701");
    let f = ddl(DbObject::Routine {
        schema: s("boa_fx"),
        name: s("slow"),
        args: slow.args.clone(),
        arg_types: slow.arg_types.clone(),
    })
    .await
    .unwrap();
    assert!(
        f.starts_with(
            "CREATE OR REPLACE FUNCTION boa_fx.slow(seconds double precision DEFAULT 10)"
        ),
        "{f}"
    );
    assert!(
        f.contains("COMMENT ON FUNCTION boa_fx.slow(seconds double precision) IS 'Sleeps"),
        "{f}"
    );
    let p = ddl(DbObject::Routine {
        schema: s("boa_fx"),
        name: s("bump"),
        args: bump.args.clone(),
        arg_types: bump.arg_types.clone(),
    })
    .await
    .unwrap();
    assert!(
        p.starts_with("CREATE OR REPLACE PROCEDURE boa_fx.bump("),
        "{p}"
    );
    assert!(p.contains("COMMENT ON PROCEDURE"), "{p}");
    let missing = ddl(DbObject::Routine {
        schema: s("boa_fx"),
        name: s("slow"),
        args: s("integer"),
        arg_types: s("23"),
    })
    .await
    .unwrap_err();
    assert_eq!(missing.message, "boa_fx.slow(integer) not found");

    let q = ddl(DbObject::Sequence {
        schema: s("boa_fx"),
        name: s("ticket_no"),
    })
    .await
    .unwrap();
    assert!(q.starts_with("CREATE SEQUENCE boa_fx.ticket_no\n    AS integer\n    START WITH 1000\n    INCREMENT BY 10\n"), "{q}");
    assert!(
        q.contains("CACHE 5;") && q.contains("COMMENT ON SEQUENCE"),
        "{q}"
    );
    let q = ddl(DbObject::Sequence {
        schema: s("boa_fx"),
        name: s("counters_id_seq"),
    })
    .await
    .unwrap();
    assert!(
        q.ends_with("ALTER SEQUENCE boa_fx.counters_id_seq OWNED BY boa_fx.counters.id;\n"),
        "{q}"
    );

    let t = |name: &str| {
        ddl(DbObject::Type {
            schema: s("boa_fx"),
            name: s(name),
        })
    };
    assert_eq!(
        t("mood").await.unwrap(),
        "CREATE TYPE boa_fx.mood AS ENUM (\n    'sad',\n    'ok',\n    'happy'\n);\n"
    );
    let d = t("percent").await.unwrap();
    assert!(
        d.starts_with("CREATE DOMAIN boa_fx.percent AS numeric(5,2)\n    CONSTRAINT "),
        "{d}"
    );
    assert!(d.contains("CHECK (VALUE >= 0"), "{d}");
    assert_eq!(
        t("money_range").await.unwrap(),
        "CREATE TYPE boa_fx.money_range AS (\n    low numeric(10,2),\n    high numeric(10,2),\n    currency character(3)\n);\n\nCOMMENT ON TYPE boa_fx.money_range IS 'A composite type';\n"
    );

    let tr = ddl(DbObject::Trigger {
        schema: s("boa_fx"),
        table: s("counters"),
        name: s("counters_touch"),
    })
    .await
    .unwrap();
    assert_eq!(
        tr,
        "CREATE TRIGGER counters_touch BEFORE INSERT OR UPDATE ON boa_fx.counters FOR EACH ROW EXECUTE FUNCTION boa_fx.touch_counter();\n\nCOMMENT ON TRIGGER counters_touch ON boa_fx.counters IS 'Never negative';\n"
    );
    let e = ddl(DbObject::Extension { name: s("citext") })
        .await
        .unwrap();
    assert!(
        e.starts_with("CREATE EXTENSION IF NOT EXISTS citext WITH SCHEMA boa_fx VERSION '"),
        "{e}"
    );

    // A console changing the session's search path after the explorer
    // loaded: the routine's identity arguments now render differently
    // (`m mood` → `m boa_fx.mood`), but its DDL is still found.
    let set = |sql: &'static str| {
        let (pg, db) = (&pg, db.clone());
        async move { pg.query("test", &db, sql, 1, 0).await.unwrap() }
    };
    set("set search_path = boa_fx, public").await;
    let schemas = pg
        .introspect("test", &db, &["boa_fx".to_owned()])
        .await
        .unwrap();
    let cheer = schemas[0]
        .routines
        .iter()
        .find(|r| r.name == "cheer")
        .unwrap()
        .clone();
    assert_eq!(cheer.args, "m mood");
    set("set search_path = pg_catalog").await;
    let c = ddl(DbObject::Routine {
        schema: s("boa_fx"),
        name: s("cheer"),
        args: cheer.args.clone(),
        arg_types: cheer.arg_types.clone(),
    })
    .await
    .unwrap();
    assert!(
        c.starts_with("CREATE OR REPLACE FUNCTION boa_fx.cheer(m boa_fx.mood)"),
        "{c}"
    );
    set("reset search_path").await;

    // Tables still go through table_ddl.
    let table = ddl(DbObject::Table {
        schema: s("boa_fx"),
        name: s("counters"),
    })
    .await
    .unwrap();
    assert!(table.starts_with("CREATE TABLE boa_fx.counters"), "{table}");
    pg.disconnect("test").await;
}
