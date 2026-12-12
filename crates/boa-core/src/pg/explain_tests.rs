//! `Pg::explain_with` against a live server (skipped without PGHOST): plans
//! parse, EXPLAIN ANALYZE is always undone (in its own transaction, or a
//! savepoint inside the user's), Manual mode and read-only sessions hold.
//! Uses its own schema `boa_explain_test`.

use super::tests::live_config;
use super::{CancelHandle, Pg};
use crate::explain::ExplainMode;
use crate::tx::TxState;

const ID: &str = "explain";
const RO: &str = "explain-ro";

async fn connected() -> Option<(Pg, String)> {
    let Some((mut config, password)) = live_config() else {
        eprintln!("PGHOST not set: skipping live Postgres test");
        return None;
    };
    let db = config.database.clone();
    let pg = Pg::default();
    config.id = ID.into();
    pg.connect(config.clone(), password.clone()).await.unwrap();
    config.id = RO.into();
    config.read_only = true;
    pg.connect(config, password).await.unwrap();
    Some((pg, db))
}

async fn count(pg: &Pg, db: &str, sql: &str) -> String {
    let r = pg.query(ID, db, sql, 10, 0).await.unwrap();
    r.rows[0][0].clone().unwrap()
}

#[tokio::test]
async fn live_explain() {
    let Some((pg, db)) = connected().await else {
        return;
    };
    let cancel = CancelHandle::new();
    for sql in [
        "create schema if not exists boa_explain_test",
        "create table if not exists boa_explain_test.items (id int primary key, note text)",
        "delete from boa_explain_test.items",
        "insert into boa_explain_test.items select g, 'n' || g from generate_series(1, 100) g",
    ] {
        pg.query(ID, &db, sql, 10, 0).await.unwrap();
    }
    let rows = "select count(*)::text from boa_explain_test.items";

    // Plain EXPLAIN: costs, no times; nothing runs.
    let e = pg
        .explain_with(
            ID,
            &db,
            "delete from boa_explain_test.items;",
            ExplainMode::Plan,
            &cancel,
        )
        .await
        .unwrap();
    assert!(!e.plan.analyzed && !e.rolled_back);
    assert_eq!(e.plan.root().title, "Delete on boa_explain_test.items");
    assert_eq!(e.tx, TxState::Idle);
    assert_eq!(e.sql, "delete from boa_explain_test.items;");
    assert!(e.json.trim_start().starts_with('['));
    assert_eq!(count(&pg, &db, rows).await, "100");

    // EXPLAIN ANALYZE of a write: it ran (rows measured), then was rolled back.
    let e = pg
        .explain_with(
            ID,
            &db,
            "delete from boa_explain_test.items where id <= 40",
            ExplainMode::Analyze,
            &cancel,
        )
        .await
        .unwrap();
    assert!(e.plan.analyzed && e.rolled_back);
    assert!(e.plan.execution_ms.is_some());
    let scan = &e.plan.nodes[1];
    assert_eq!(scan.actual.unwrap().rows, 40.);
    assert_eq!(e.tx, TxState::Idle);
    assert_eq!(count(&pg, &db, rows).await, "100");

    // Inside the user's transaction: a savepoint, so the transaction (and
    // what it did before) stays.
    pg.query(ID, &db, "begin", 10, 0).await.unwrap();
    pg.query(
        ID,
        &db,
        "delete from boa_explain_test.items where id = 100",
        10,
        0,
    )
    .await
    .unwrap();
    let e = pg
        .explain_with(
            ID,
            &db,
            "delete from boa_explain_test.items",
            ExplainMode::Analyze,
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(e.tx, TxState::Active);
    assert_eq!(count(&pg, &db, rows).await, "99");
    // A failing one leaves the transaction usable, not aborted.
    let err = pg
        .explain_with(
            ID,
            &db,
            "select 1 / 0 from boa_explain_test.items",
            ExplainMode::Analyze,
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code.as_deref(), Some("22012"));
    assert_eq!(err.tx, Some(TxState::Active));
    assert_eq!(count(&pg, &db, rows).await, "99");
    pg.query(ID, &db, "rollback", 10, 0).await.unwrap();
    assert_eq!(count(&pg, &db, rows).await, "100");

    // Outside a transaction a failure is rolled back too.
    let err = pg
        .explain_with(ID, &db, "select 1 / 0", ExplainMode::Analyze, &cancel)
        .await
        .unwrap_err();
    assert_eq!(err.tx, Some(TxState::Idle));

    // Manual mode: no transaction is left open by either.
    pg.set_tx_mode(ID, &db, true).await.unwrap();
    for mode in [ExplainMode::Plan, ExplainMode::Analyze] {
        let e = pg
            .explain_with(
                ID,
                &db,
                "update boa_explain_test.items set note = 'x'",
                mode,
                &cancel,
            )
            .await
            .unwrap();
        assert_eq!(e.tx, TxState::Idle, "{mode:?}");
    }
    pg.set_tx_mode(ID, &db, false).await.unwrap();
    assert_eq!(
        count(
            &pg,
            &db,
            "select count(*)::text from boa_explain_test.items where note = 'x'"
        )
        .await,
        "0"
    );

    // Read-only: plans fine, but ANALYZE of a write fails as running it would.
    let e = pg
        .explain_with(
            RO,
            &db,
            "insert into boa_explain_test.items values (1000, 'ro')",
            ExplainMode::Plan,
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(e.plan.root().title, "Insert on boa_explain_test.items");
    let err = pg
        .explain_with(
            RO,
            &db,
            "insert into boa_explain_test.items values (1000, 'ro')",
            ExplainMode::Analyze,
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(err.code.as_deref(), Some("25006"));
    assert!(err.hint.unwrap().contains("read-only"));
    let e = pg
        .explain_with(
            RO,
            &db,
            "select * from boa_explain_test.items where id = 5",
            ExplainMode::Analyze,
            &cancel,
        )
        .await
        .unwrap();
    assert!(e.plan.analyzed);
    assert_eq!(e.tx, TxState::Idle);

    // What EXPLAIN can't take is refused before it reaches the server.
    let err = pg
        .explain_with(ID, &db, "select 1; select 2", ExplainMode::Plan, &cancel)
        .await
        .unwrap_err();
    assert!(err.message.starts_with("Explain one statement"));

    pg.query(ID, &db, "drop schema boa_explain_test cascade", 10, 0)
        .await
        .unwrap();
}
