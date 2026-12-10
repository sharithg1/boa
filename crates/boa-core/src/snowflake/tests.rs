//! Unit tests (no server) and live tests against a Snowflake account. The
//! live tests run only with `BOA_SNOWFLAKE_ACCOUNT`, `BOA_SNOWFLAKE_USER`,
//! a way to sign in and `BOA_SNOWFLAKE_DATABASE` (a database the role can
//! read), plus `BOA_SNOWFLAKE_WAREHOUSE` and optionally `BOA_SNOWFLAKE_ROLE`.
//! The sign-in is `BOA_SNOWFLAKE_PRIVATE_KEY_PATH` (a PKCS#8 key, with
//! `BOA_SNOWFLAKE_PRIVATE_KEY_PASSPHRASE` if it is encrypted) or else
//! `BOA_SNOWFLAKE_PASSWORD` (with MFA, each sign-in waits for a Duo push).
//! They only read: they create nothing.

use super::*;
use crate::connections::{DbKind, SnowflakeSettings, SslMode};
use chrono::{FixedOffset, NaiveDate, TimeZone, Utc};

fn v(s: &str) -> Value {
    Some(s.to_owned())
}

fn config(settings: SnowflakeSettings, user: &str) -> ConnConfig {
    ConnConfig {
        kind: DbKind::Snowflake,
        id: "sf-test".into(),
        name: "snowflake test".into(),
        host: String::new(),
        port: 443,
        user: user.into(),
        database: String::new(),
        ssl_mode: SslMode::VerifyFull,
        read_only: false,
        environment: None,
        color: None,
        ssh: None,
        snowflake: Some(settings),
    }
}

#[test]
fn account_identifiers_from_urls_and_hosts() {
    assert_eq!(normalize_account(" myorg-myaccount "), "myorg-myaccount");
    assert_eq!(
        normalize_account("https://myorg-myaccount.snowflakecomputing.com/console#/x"),
        "myorg-myaccount"
    );
    assert_eq!(
        normalize_account("HTTPS://xy12345.us-east-1.SnowflakeComputing.com"),
        "xy12345.us-east-1"
    );
    assert_eq!(
        normalize_account("xy12345.eu-west-1.aws.snowflakecomputing.cn"),
        "xy12345.eu-west-1.aws"
    );
    assert_eq!(normalize_account(""), "");
}

#[test]
fn connection_urls_for_display() {
    assert_eq!(
        connection_url(
            "ME",
            "https://myorg-acct.snowflakecomputing.com",
            "ANALYTICS"
        ),
        "snowflake://ME@myorg-acct/ANALYTICS"
    );
    assert_eq!(connection_url(" ", "acct", "DB"), "snowflake://acct/DB");
}

#[test]
fn home_is_expanded_in_key_paths() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    assert_eq!(
        expand_home("~/.ssh/sf.p8"),
        PathBuf::from(home).join(".ssh/sf.p8")
    );
    assert_eq!(expand_home(" /k/sf.p8 "), PathBuf::from("/k/sf.p8"));
}

#[test]
fn type_names_as_snowflake_shows_them() {
    assert_eq!(type_name("fixed", Some(38), Some(0), None), "NUMBER(38,0)");
    assert_eq!(type_name("fixed", Some(10), Some(2), None), "NUMBER(10,2)");
    assert_eq!(type_name("fixed", None, None, None), "NUMBER");
    assert_eq!(type_name("real", None, None, None), "FLOAT");
    assert_eq!(type_name("text", None, None, Some(MAX_TEXT)), "VARCHAR");
    assert_eq!(type_name("text", None, None, Some(20)), "VARCHAR(20)");
    assert_eq!(type_name("binary", None, None, Some(MAX_BINARY)), "BINARY");
    assert_eq!(
        type_name("timestamp_ntz", None, Some(9), None),
        "TIMESTAMP_NTZ(9)"
    );
    assert_eq!(type_name("variant", None, None, None), "VARIANT");
    assert_eq!(type_name("boolean", None, None, None), "BOOLEAN");
    // The grid's value kinds read these names.
    use crate::grid::values::{ValueKind, value_kind};
    assert_eq!(value_kind("NUMBER(10,2)"), ValueKind::Number);
    assert_eq!(value_kind("VARIANT"), ValueKind::Json);
    assert_eq!(value_kind("TIMESTAMP_TZ(9)"), ValueKind::Temporal);
}

#[test]
fn show_columns_data_types() {
    assert_eq!(
        show_column_type(r#"{"type":"FIXED","precision":38,"scale":0,"nullable":false}"#),
        ("NUMBER(38,0)".into(), Some(false))
    );
    assert_eq!(
        show_column_type(
            r#"{"type":"TEXT","length":16777216,"byteLength":16777216,"nullable":true,"fixed":false}"#
        ),
        ("VARCHAR".into(), Some(true))
    );
    assert_eq!(
        show_column_type(r#"{"type":"TIMESTAMP_LTZ","precision":0,"scale":9,"nullable":true}"#),
        ("TIMESTAMP_LTZ(9)".into(), Some(true))
    );
    assert_eq!(
        show_column_type(r#"{"type":"VECTOR","vectorElementType":"float","dimension":3}"#),
        ("VECTOR(FLOAT, 3)".into(), None)
    );
    assert_eq!(
        show_column_type("NUMBER(38,0)"),
        ("NUMBER(38,0)".into(), None)
    );
    assert_eq!(show_column_type(r#"{"x":1}"#), (r#"{"x":1}"#.into(), None));
}

#[test]
fn cells_as_grid_text() {
    assert_eq!(cell_text(&CellValue::Null), None);
    assert_eq!(cell_text(&CellValue::Boolean(true)), v("true"));
    assert_eq!(cell_text(&CellValue::Integer(-42)), v("-42"));
    assert_eq!(
        cell_text(&CellValue::Integer(99_999_999_999_999_999_999_999_999_999)),
        v("99999999999999999999999999999")
    );
    assert_eq!(cell_text(&CellValue::Float(1.5)), v("1.5"));
    assert_eq!(cell_text(&CellValue::Float(f64::NAN)), v("NaN"));
    assert_eq!(cell_text(&CellValue::Float(f64::NEG_INFINITY)), v("-inf"));
    assert_eq!(cell_text(&CellValue::Float(1e20)), v("1e20"));
    assert_eq!(cell_text(&CellValue::String("ab".into())), v("ab"));
    let day = NaiveDate::from_ymd_opt(2024, 2, 29).unwrap();
    assert_eq!(cell_text(&CellValue::Date(day)), v("2024-02-29"));
    let t = day.and_hms_milli_opt(13, 4, 5, 120).unwrap();
    assert_eq!(cell_text(&CellValue::Time(t.time())), v("13:04:05.120"));
    assert_eq!(
        cell_text(&CellValue::TimestampNtz(day.and_hms_opt(1, 2, 3).unwrap())),
        v("2024-02-29 01:02:03")
    );
    assert_eq!(
        cell_text(&CellValue::TimestampNtz(t)),
        v("2024-02-29 13:04:05.120")
    );
    assert_eq!(
        cell_text(&CellValue::TimestampLtz(Utc.from_utc_datetime(&t))),
        v("2024-02-29 13:04:05.120 +00:00")
    );
    let tz = FixedOffset::east_opt(-8 * 3600).unwrap();
    assert_eq!(
        cell_text(&CellValue::TimestampTz(tz.from_local_datetime(&t).unwrap())),
        v("2024-02-29 13:04:05.120 -08:00")
    );
    assert_eq!(
        cell_text(&CellValue::Json(serde_json::json!({"a": [1, null]}))),
        v(r#"{"a":[1,null]}"#)
    );
    assert_eq!(
        cell_text(&CellValue::Binary(vec![0xde, 0xad, 0x01].into())),
        v("DEAD01")
    );
}

fn show(columns: &[&str], rows: &[&[&str]]) -> ShowRows {
    ShowRows::new(
        columns,
        rows.iter()
            .map(|r| {
                r.iter()
                    .map(|c| (!c.is_empty()).then(|| (*c).to_owned()))
                    .collect()
            })
            .collect(),
    )
}

#[test]
fn catalog_from_show_commands() {
    let tables = show(
        &[
            "created_on",
            "name",
            "database_name",
            "schema_name",
            "kind",
            "rows",
            "bytes",
        ],
        &[
            &["x", "ORDERS", "DB", "PUBLIC", "TABLE", "12", "2048"],
            &["x", "CUSTOMERS", "DB", "PUBLIC", "TABLE", "3", "1024"],
        ],
    );
    let views = show(&["created_on", "name"], &[&["x", "ACTIVE_CUSTOMERS"]]);
    let n = r#"{"type":"FIXED","precision":38,"scale":0,"nullable":false}"#;
    let t = r#"{"type":"TEXT","length":16777216,"nullable":true}"#;
    let columns = show(
        &[
            "table_name",
            "schema_name",
            "column_name",
            "data_type",
            "null?",
            "default",
            "kind",
        ],
        &[
            &["CUSTOMERS", "PUBLIC", "ID", n, "NOT_NULL", "", "COLUMN"],
            &["CUSTOMERS", "PUBLIC", "EMAIL", t, "true", "'x'", "COLUMN"],
            &["ORDERS", "PUBLIC", "ID", n, "NOT_NULL", "", "COLUMN"],
            &[
                "ORDERS",
                "PUBLIC",
                "CUSTOMER_ID",
                n,
                "NOT_NULL",
                "",
                "COLUMN",
            ],
            &["ACTIVE_CUSTOMERS", "PUBLIC", "ID", n, "true", "", "COLUMN"],
            &["GONE", "PUBLIC", "ID", n, "true", "", "COLUMN"],
        ],
    );
    let pks = show(
        &[
            "schema_name",
            "table_name",
            "column_name",
            "key_sequence",
            "constraint_name",
        ],
        &[
            &["PUBLIC", "CUSTOMERS", "ID", "1", "SYS_CONSTRAINT_1"],
            &["PUBLIC", "ORDERS", "ID", "1", "SYS_CONSTRAINT_2"],
        ],
    );
    let fks = show(
        &[
            "pk_schema_name",
            "pk_table_name",
            "pk_column_name",
            "fk_table_name",
            "fk_column_name",
            "key_sequence",
            "fk_name",
        ],
        &[&[
            "PUBLIC",
            "CUSTOMERS",
            "ID",
            "ORDERS",
            "CUSTOMER_ID",
            "1",
            "ORDERS_FK",
        ]],
    );
    let s = schema_from_show("PUBLIC", &tables, &views, &columns, &pks, &fks);
    assert_eq!(s.name, "PUBLIC");
    let names: Vec<&str> = s.tables.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["ACTIVE_CUSTOMERS", "CUSTOMERS", "ORDERS"]);

    let view = &s.tables[0];
    assert_eq!(view.kind, TableKind::View);
    assert_eq!(view.columns.len(), 1);
    assert!(view.constraints.is_empty());

    let customers = &s.tables[1];
    assert_eq!(customers.kind, TableKind::Table);
    assert_eq!((customers.rows, customers.size_bytes), (3, 1024));
    assert_eq!(customers.columns[0].ty, "NUMBER(38,0)");
    assert!(customers.columns[0].pk && !customers.columns[0].nullable);
    assert!(!customers.columns[1].pk && customers.columns[1].nullable);
    assert_eq!(customers.columns[1].default.as_deref(), Some("'x'"));
    assert_eq!(customers.constraints[0].kind, ConstraintKind::PrimaryKey);
    assert_eq!(customers.constraints[0].definition, "PRIMARY KEY (ID)");

    let orders = &s.tables[2];
    let fk = orders
        .constraints
        .iter()
        .find(|c| c.kind == ConstraintKind::ForeignKey)
        .unwrap();
    assert_eq!(fk.name, "ORDERS_FK");
    assert_eq!(fk.columns, ["CUSTOMER_ID"]);
    assert_eq!(
        fk.definition,
        "FOREIGN KEY (CUSTOMER_ID) REFERENCES PUBLIC.CUSTOMERS (ID)"
    );
    let r = fk.references.as_ref().unwrap();
    assert_eq!(
        (r.schema.as_str(), r.table.as_str()),
        ("PUBLIC", "CUSTOMERS")
    );
    assert_eq!(r.columns, ["ID"]);
}

#[test]
fn schemas_public_first_without_information_schema() {
    let s = show(
        &["created_on", "name"],
        &[
            &["x", "STAGING"],
            &["x", "INFORMATION_SCHEMA"],
            &["x", "PUBLIC"],
            &["x", "ANALYTICS"],
        ],
    );
    assert_eq!(schema_names(&s), ["PUBLIC", "ANALYTICS", "STAGING"]);
}

#[test]
fn statement_heads_and_queries() {
    assert_eq!(
        leading_keyword("  -- c\n// d\n/* e */ (Select 1)"),
        "select"
    );
    assert_eq!(leading_keyword("USE DATABASE x"), "use");
    assert_eq!(leading_keyword(""), "");
    assert!(is_query("select * from t"));
    assert!(is_query("with a as (select 1) select * from a"));
    assert!(is_query("show tables"));
    assert!(is_query("describe table t"));
    assert!(!is_query("select 1; select 2"));
    assert!(!is_query("insert into t values (1)"));
    assert!(!is_query("create table t (a int)"));
    assert!(!is_query("use database x"));
    assert!(!is_query(
        "with a as (select 1) insert into t select * from a"
    ));
}

#[test]
fn result_scan_reads_one_more_row() {
    assert_eq!(
        result_scan_sql("01b2-c3'd", 100, 200),
        "select * from table(result_scan('01b2-c3''d')) limit 101 offset 200"
    );
}

#[test]
fn pager_keeps_one_page_and_knows_about_more() {
    let row = |i: usize| move || vec![Some(i.to_string())];
    // Page 2 of 3-row pages: partitions of 4, 4, 4 rows.
    let mut p = Pager::new(3, 3);
    assert!(!p.skip_partition(4)); // rows 0..4 overlap the page
    for i in 0..4 {
        p.push(row(i));
    }
    assert!(p.wants_more());
    for i in 4..8 {
        p.push(row(i));
    }
    assert!(!p.wants_more());
    let (rows, more) = p.finish();
    assert_eq!(rows, [[v("3")], [v("4")], [v("5")]]);
    assert!(more);

    // A whole partition before the page is skipped undecoded.
    let mut p = Pager::new(10, 5);
    assert!(p.skip_partition(4));
    assert!(p.skip_partition(6));
    assert!(!p.skip_partition(1));
    p.push(row(10));
    let (rows, more) = p.finish();
    assert_eq!(rows, [[v("10")]]);
    assert!(!more);

    // Exactly a page: no more.
    let mut p = Pager::new(0, 2);
    p.push(row(0));
    p.push(row(1));
    assert!(!p.finish().1);
}

#[test]
fn sign_in_settings_are_checked_before_any_request() {
    let dir = std::env::temp_dir().join(format!("boa-sf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = |name: &str, pem: &str| {
        let p = dir.join(name);
        std::fs::write(&p, pem).unwrap();
        p.to_string_lossy().into_owned()
    };
    let settings = |auth, key: Option<String>| SnowflakeSettings {
        account: "myorg-acct".into(),
        auth,
        private_key_path: key,
        ..SnowflakeSettings::default()
    };
    let err = |cfg: &ConnConfig, pw: Option<&str>| client(cfg, pw).err().unwrap();

    let mut no_account = config(settings(SnowflakeAuth::Browser, None), "me");
    no_account.snowflake.as_mut().unwrap().account = " ".into();
    assert!(err(&no_account, None).message.contains("account"));
    assert!(
        err(&config(settings(SnowflakeAuth::Browser, None), " "), None)
            .message
            .contains("user")
    );
    assert!(
        err(&config(settings(SnowflakeAuth::KeyPair, None), "me"), None)
            .message
            .contains("private key")
    );
    let missing = dir.join("missing.p8").to_string_lossy().into_owned();
    assert!(
        err(
            &config(settings(SnowflakeAuth::KeyPair, Some(missing)), "me"),
            None
        )
        .message
        .starts_with("Can't read the private key")
    );
    let pkcs1 = key(
        "rsa.pem",
        "-----BEGIN RSA PRIVATE KEY-----\nAAAA\n-----END RSA PRIVATE KEY-----\n",
    );
    let e = err(
        &config(settings(SnowflakeAuth::KeyPair, Some(pkcs1)), "me"),
        None,
    );
    assert!(e.message.contains("PKCS#1") && e.hint.unwrap().contains("openssl pkcs8"));
    let enc = key(
        "enc.p8",
        "-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n",
    );
    let cfg = config(settings(SnowflakeAuth::KeyPair, Some(enc)), "me");
    assert_eq!(err(&cfg, None).code.as_deref(), Some("password_required"));
    assert_eq!(
        err(&cfg, Some("")).code.as_deref(),
        Some("password_required")
    );
    let cfg = config(settings(SnowflakeAuth::Password, None), "me");
    assert_eq!(err(&cfg, None).code.as_deref(), Some("password_required"));
    // Browser SSO builds a client without opening anything yet.
    assert!(client(&config(settings(SnowflakeAuth::Browser, None), "me"), None).is_ok());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn unopened_connections_are_not_connected() {
    let sf = Snowflake::default();
    assert!(!sf.is_open("x"));
    let e = sf.list_databases("x").await.unwrap_err();
    assert_eq!(e.code.as_deref(), Some("not_connected"));
    let cancel = CancelHandle::new();
    let e = sf
        .query("x", "DB", "select 1", 10, 0, &cancel)
        .await
        .unwrap_err();
    assert_eq!(e.code.as_deref(), Some("not_connected"));
    // Cancelling nothing is fine.
    sf.cancel("x", "DB").await.unwrap();
}

// ── Live ─────────────────────────────────────────────────────────────────

/// The live account's config and its key passphrase or password, or None
/// (tests skip).
fn live() -> Option<(ConnConfig, Option<String>, String)> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let (Some(account), Some(user), Some(database)) = (
        var("BOA_SNOWFLAKE_ACCOUNT"),
        var("BOA_SNOWFLAKE_USER"),
        var("BOA_SNOWFLAKE_DATABASE"),
    ) else {
        eprintln!("BOA_SNOWFLAKE_* not set: skipping");
        return None;
    };
    let key = var("BOA_SNOWFLAKE_PRIVATE_KEY_PATH");
    let (auth, secret) = match (&key, var("BOA_SNOWFLAKE_PASSWORD")) {
        (Some(_), _) => (
            SnowflakeAuth::KeyPair,
            var("BOA_SNOWFLAKE_PRIVATE_KEY_PASSPHRASE"),
        ),
        (None, Some(password)) => (SnowflakeAuth::Password, Some(password)),
        (None, None) => {
            eprintln!(
                "Neither BOA_SNOWFLAKE_PRIVATE_KEY_PATH nor BOA_SNOWFLAKE_PASSWORD: skipping"
            );
            return None;
        }
    };
    let mut cfg = config(
        SnowflakeSettings {
            account,
            warehouse: var("BOA_SNOWFLAKE_WAREHOUSE"),
            role: var("BOA_SNOWFLAKE_ROLE"),
            auth,
            private_key_path: key,
        },
        &user,
    );
    let database = Dialect::Snowflake.object_name(&database);
    cfg.database.clone_from(&database);
    Some((cfg, secret, database))
}

#[tokio::test(flavor = "multi_thread")]
async fn live_snowflake_explorer_and_ddl() {
    let Some((cfg, pass, db)) = live() else {
        return;
    };
    let version = Snowflake::test(&cfg, pass.as_deref()).await.unwrap();
    assert!(version.starts_with("Snowflake "), "{version}");

    let sf = Snowflake::default();
    let info = sf.connect(cfg.clone(), pass).await.unwrap();
    assert!(info.databases.contains(&db), "{:?}", info.databases);
    sf.ping(&cfg.id).await.unwrap();
    let schemas = sf.list_schemas(&cfg.id, &db).await.unwrap();
    assert!(!schemas.iter().any(|s| s == "INFORMATION_SCHEMA"));
    let catalog = sf.introspect(&cfg.id, &db, &schemas).await.unwrap();
    assert_eq!(catalog.len(), schemas.len());
    if let Some((schema, table)) = catalog
        .iter()
        .find_map(|s| s.tables.first().map(|t| (s.name.clone(), t.name.clone())))
    {
        let ddl = sf.table_ddl(&cfg.id, &db, &schema, &table).await.unwrap();
        assert!(ddl.to_ascii_lowercase().starts_with("create"), "{ddl}");
    }
    sf.disconnect(&cfg.id).await;
    assert!(!sf.is_open(&cfg.id));
}

#[tokio::test(flavor = "multi_thread")]
async fn live_snowflake_paging_cancel_and_export() {
    let Some((cfg, pass, db)) = live() else {
        return;
    };
    let sf = Arc::new(Snowflake::default());
    sf.connect(cfg.clone(), pass).await.unwrap();
    let id = cfg.id.clone();
    let none = CancelHandle::new();

    let sql = "select seq4() as n, 'row ' || n as label, n * 1.5 as half \
               from table(generator(rowcount => 250)) order by n";
    let first = sf.query(&id, &db, sql, 100, 0, &none).await.unwrap();
    assert_eq!(first.rows.len(), 100);
    assert!(first.truncated && first.pageable);
    assert_eq!(first.columns[0].name, "N");
    assert_eq!(first.rows[0][0].as_deref(), Some("0"));
    let last = sf.query(&id, &db, sql, 100, 200, &none).await.unwrap();
    assert_eq!(last.rows.len(), 50);
    assert!(!last.truncated);
    assert_eq!(last.rows[0][0].as_deref(), Some("200"));

    // Values: VARIANT as JSON, BINARY as hex, a scaled NUMBER as its digits.
    let r = sf
        .query(
            &id,
            &db,
            "select parse_json('{\"a\":[1,2]}') as v, to_binary('DEAD', 'HEX') as b, 12.50::number(10,2) as d",
            10,
            0,
            &none,
        )
        .await
        .unwrap();
    assert_eq!(r.rows[0][0].as_deref(), Some(r#"{"a":[1,2]}"#));
    assert_eq!(r.rows[0][1].as_deref(), Some("DEAD"));
    assert_eq!(r.rows[0][2].as_deref(), Some("12.50"));

    // Refused before anything is sent.
    let e = sf.query(&id, &db, "begin", 10, 0, &none).await.unwrap_err();
    assert_eq!(e.code.as_deref(), Some("unsupported"));

    // Cancel a running statement.
    let cancel = CancelHandle::new();
    let run = {
        let (sf, id, db, cancel) = (sf.clone(), id.clone(), db.clone(), cancel.clone());
        tokio::spawn(async move {
            sf.query(&id, &db, "call system$wait(30)", 10, 0, &cancel)
                .await
        })
    };
    let started = Instant::now();
    while !cancel.is_running() && started.elapsed() < Duration::from_secs(20) {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    cancel.cancel().await.unwrap();
    let e = run.await.unwrap().unwrap_err();
    assert_eq!(e.code.as_deref(), Some("57014"), "{e:?}");
    assert!(started.elapsed() < Duration::from_secs(25));

    // CSV export of the whole result.
    let dir = std::env::temp_dir().join(format!("boa-sf-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dest = dir.join("out.csv");
    let opts = CsvOptions {
        delimiter: ',',
        header: true,
    };
    let res = sf
        .export_csv(&id, &db, sql, &dest, opts, |_| {}, &none)
        .await
        .unwrap();
    assert_eq!(res.rows, 250);
    let text = std::fs::read_to_string(&dest).unwrap();
    assert!(
        text.starts_with("N,LABEL,HALF\r\n0,row 0,"),
        "{}",
        &text[..40]
    );
    assert_eq!(text.lines().count(), 251);
    std::fs::remove_dir_all(&dir).unwrap();

    // A read-only connection refuses writes.
    let mut ro = cfg.clone();
    ro.id = format!("{}-ro", cfg.id);
    ro.read_only = true;
    sf.connect(ro.clone(), live().and_then(|l| l.1))
        .await
        .unwrap();
    let e = sf
        .query(&ro.id, &db, "create table boa_nope (a int)", 10, 0, &none)
        .await
        .unwrap_err();
    assert_eq!(e.code.as_deref(), Some("read_only"));
    assert!(
        sf.query(&ro.id, &db, "select 1", 10, 0, &none)
            .await
            .is_ok()
    );
}
