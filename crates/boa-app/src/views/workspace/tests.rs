//! The consoles in the real main window: tabs through the keymap, database
//! cycling, the status bar's caret, and (with `PGHOST`) running, cancelling,
//! errors in the Output log, paging and table tabs against the local server.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use boa_core::connections::{ConnConfig, SavedConnection};
use boa_core::state::prefs::Scope;
use gpui::{Entity, TestAppContext, VisualTestContext};

use crate::app_state::AppState;
use crate::grid::GridEvent;
use crate::models::catalogs::DbKey;
use crate::models::connections::ConnState;
use crate::models::console::Console;
use crate::models::workspaces::Workspaces;
use crate::tests::{FAKE_CONNECTION, TempDir, init, layout_open, open_empty, open_main};
use crate::views::bottom_panel::BottomView;
use crate::views::root::RootView;

fn workspaces(vcx: &mut VisualTestContext) -> Entity<Workspaces> {
    vcx.update(|_, cx| AppState::global(cx).workspaces.clone())
}

fn labels(vcx: &mut VisualTestContext) -> (Vec<String>, Option<String>) {
    vcx.update(|_, cx| {
        let ws = AppState::global(cx).workspaces.read(cx);
        let tabs = ws
            .active_workspace()
            .map(|w| w.tabs.iter().map(|t| t.label().to_string()).collect())
            .unwrap_or_default();
        (tabs, ws.active_tab().map(|t| t.label().to_string()))
    })
}

fn draw(vcx: &mut VisualTestContext) {
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.run_until_parked();
}

#[gpui::test]
fn cmd_t_cmd_w_and_option_digits_drive_the_tabs(cx: &mut TestAppContext) {
    let dir = TempDir::new("tabs");
    init(cx, dir.path());
    let (root, mut vcx) = open_main(cx);
    assert_eq!(
        labels(&mut vcx),
        (vec!["console_1".into()], Some("console_1".into()))
    );
    vcx.simulate_keystrokes("cmd-t");
    vcx.simulate_keystrokes("cmd-t");
    assert_eq!(
        labels(&mut vcx),
        (
            vec!["console_1".into(), "console_2".into(), "console_3".into()],
            Some("console_3".into())
        )
    );
    // The new console's editor has the focus: typing goes into it.
    draw(&mut vcx);
    vcx.simulate_input("select 3");
    draw(&mut vcx);
    assert_eq!(
        vcx.update(|_, cx| root.read(cx).editor_text(cx)),
        "select 3"
    );
    vcx.simulate_keystrokes("alt-1");
    assert_eq!(labels(&mut vcx).1.as_deref(), Some("console_1"));
    draw(&mut vcx);
    assert!(
        vcx.update(|_, cx| root.read(cx).editor_text(cx))
            .starts_with("-- Boa SQL console")
    );
    vcx.simulate_keystrokes("alt-9");
    assert_eq!(
        labels(&mut vcx).1.as_deref(),
        Some("console_1"),
        "no 9th tab"
    );
    vcx.simulate_keystrokes("alt-3");
    vcx.simulate_keystrokes("cmd-w");
    assert_eq!(
        labels(&mut vcx),
        (
            vec!["console_1".into(), "console_2".into()],
            Some("console_2".into())
        )
    );
    vcx.simulate_keystrokes("cmd-w");
    vcx.simulate_keystrokes("cmd-w");
    assert_eq!(labels(&mut vcx), (vec![], None));
    draw(&mut vcx);
    assert!(
        vcx.update(|_, cx| root.read(cx).workspace().read(cx).editor(cx))
            .is_none()
    );
    // (Nothing left to close: ⌘W closes the window, see views::root's
    // shortcut tests.) ⌥N opens a console on the selected database again.
    vcx.simulate_keystrokes("alt-n");
    assert_eq!(
        labels(&mut vcx),
        (vec!["console_1".into()], Some("console_1".into()))
    );
}

#[gpui::test]
fn option_arrows_cycle_databases(cx: &mut TestAppContext) {
    let dir = TempDir::new("cycle");
    init(cx, dir.path());
    let (_root, mut vcx) = open_main(cx);
    vcx.update(|_, cx| {
        let prefs = AppState::global(cx).prefs.clone();
        prefs.update(cx, |p, cx| {
            p.update(cx, |p| {
                p.scopes.insert(FAKE_CONNECTION.into(), Scope::All);
            })
        });
    });
    let active = |vcx: &mut VisualTestContext| {
        vcx.update(|_, cx| {
            AppState::global(cx)
                .workspaces
                .read(cx)
                .active
                .clone()
                .map(|k| k.database)
        })
    };
    assert_eq!(active(&mut vcx).as_deref(), Some("boa_dev"));
    vcx.simulate_keystrokes("alt-down");
    assert_eq!(active(&mut vcx).as_deref(), Some("boa_dev2"));
    // Its own (empty) workspace.
    assert_eq!(labels(&mut vcx), (vec![], None));
    vcx.simulate_keystrokes("alt-down");
    assert_eq!(active(&mut vcx).as_deref(), Some("boa_dev"));
    vcx.simulate_keystrokes("alt-up");
    assert_eq!(active(&mut vcx).as_deref(), Some("boa_dev2"));
    vcx.simulate_keystrokes("alt-up");
    assert_eq!(labels(&mut vcx).1.as_deref(), Some("console_1"));
}

#[gpui::test]
fn without_a_database_the_shortcuts_do_nothing(cx: &mut TestAppContext) {
    let dir = TempDir::new("empty");
    init(cx, dir.path());
    let (root, mut vcx) = open_empty(cx);
    vcx.simulate_keystrokes("cmd-t");
    vcx.simulate_keystrokes("alt-n");
    assert_eq!(labels(&mut vcx), (vec![], None));
    assert!(
        vcx.update(|_, cx| root.read(cx).workspace().read(cx).editor(cx))
            .is_none()
    );
    let crumbs = vcx.update(|_, cx| crate::views::status_bar::StatusBar::crumbs(cx));
    assert!(crumbs.is_empty());
}

#[gpui::test]
fn the_status_bar_shows_the_crumbs_and_the_caret(cx: &mut TestAppContext) {
    let dir = TempDir::new("caret");
    init(cx, dir.path());
    let (root, mut vcx) = open_main(cx);
    draw(&mut vcx);
    let crumbs = vcx.update(|_, cx| crate::views::status_bar::StatusBar::crumbs(cx));
    assert_eq!(
        crumbs.iter().map(|c| c.to_string()).collect::<Vec<_>>(),
        ["fake server", "boa_dev", "console_1"]
    );
    let editor = vcx.update(|_, cx| root.read(cx).workspace().read(cx).editor(cx).unwrap());
    let state = vcx.update(|_, cx| editor.read(cx).state().clone());
    vcx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_selected_range(3..3, cx)
        })
    });
    draw(&mut vcx);
    let caret = vcx.update(|_, cx| root.read(cx).status_bar().read(cx).caret);
    assert_eq!(caret.map(|c| c.to_string()).as_deref(), Some("1:4"));
    // A table tab: schema › table crumbs, no caret.
    let key = DbKey {
        connection_id: FAKE_CONNECTION.into(),
        database: "boa_dev".into(),
    };
    let ws = workspaces(&mut vcx);
    vcx.update(|_, cx| ws.update(cx, |w, cx| w.open_table(key, "public", "orders", true, cx)));
    draw(&mut vcx);
    let crumbs = vcx.update(|_, cx| crate::views::status_bar::StatusBar::crumbs(cx));
    assert_eq!(crumbs.len(), 4);
    assert_eq!(crumbs[3].as_ref(), "orders");
    let caret = vcx.update(|_, cx| root.read(cx).status_bar().read(cx).caret);
    assert_eq!(caret, None);
}

// ── Live (PGHOST) ─────────────────────────────────────────────────────────

/// Waits (real time) for `done`, letting GPUI and the backend work.
fn wait_until(
    vcx: &mut VisualTestContext,
    what: &str,
    mut done: impl FnMut(&mut VisualTestContext) -> bool,
) {
    let start = Instant::now();
    loop {
        vcx.run_until_parked();
        if done(vcx) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "timed out waiting for {what}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn await_task<T: 'static>(
    vcx: &mut VisualTestContext,
    task: impl std::future::Future<Output = T> + 'static,
) -> T {
    let slot: Rc<RefCell<Option<T>>> = Rc::default();
    let out = slot.clone();
    vcx.update(|_, cx| {
        cx.spawn(async move |_| {
            let value = task.await;
            *out.borrow_mut() = Some(value);
        })
        .detach()
    });
    wait_until(vcx, "a backend call", |_| slot.borrow().is_some());
    slot.borrow_mut().take().unwrap()
}

const LIVE: &str = "live";

/// Saves and connects the local server (PGHOST …) as connection "live" and
/// tells the Connections model; None without PGHOST.
fn live_database(vcx: &mut VisualTestContext) -> Option<DbKey> {
    let env = |k: &str, d: &str| {
        std::env::var(k)
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| d.to_owned())
    };
    let host = std::env::var("PGHOST").ok().filter(|h| !h.is_empty())?;
    let database = env("PGDATABASE", "boa_dev");
    let config = ConnConfig {
        kind: Default::default(),
        id: LIVE.into(),
        name: "Local".into(),
        host,
        port: env("PGPORT", "5432").parse().unwrap_or(5432),
        user: env("PGUSER", "boa"),
        database: database.clone(),
        ssl_mode: Default::default(),
        read_only: false,
        environment: None,
        color: None,
        ssh: None,
        snowflake: None,
    };
    let backend = vcx.update(|_, cx| AppState::global(cx).backend.clone());
    await_task(
        vcx,
        backend.save_connection(config.clone(), Some(env("PGPASSWORD", "boa")), true),
    )
    .expect("save");
    let info = await_task(vcx, backend.connect(LIVE, None)).expect("connect");
    vcx.update(|_, cx| {
        let conns = AppState::global(cx).connections.clone();
        conns.update(cx, |c, cx| {
            c.saved.push(SavedConnection {
                config,
                has_password: true,
            });
            c.state.insert(
                LIVE.into(),
                ConnState::Connected {
                    server_version: info.server_version,
                    databases: info.databases,
                },
            );
            cx.notify();
        });
    });
    Some(DbKey {
        connection_id: LIVE.into(),
        database,
    })
}

/// A console on the live database holding `sql`, shown and focused.
fn live_console(vcx: &mut VisualTestContext, key: &DbKey, sql: &str) -> Entity<Console> {
    let ws = workspaces(vcx);
    let (key, sql) = (key.clone(), sql.to_owned());
    vcx.update(|_, cx| ws.update(cx, |w, cx| w.new_query_tab_with(key, sql, cx)));
    draw(vcx);
    vcx.update(|_, cx| {
        AppState::global(cx)
            .workspaces
            .read(cx)
            .active_tab()
            .and_then(|t| t.console().cloned())
            .unwrap()
    })
}

/// ⌘↵ twice (arm, run) in the focused console.
fn arm_and_run(vcx: &mut VisualTestContext) {
    vcx.simulate_keystrokes("cmd-enter");
    draw(vcx);
    vcx.simulate_keystrokes("cmd-enter");
    draw(vcx);
}

fn live_window(
    cx: &mut TestAppContext,
    name: &str,
) -> Option<(TempDir, Entity<RootView>, VisualTestContext, DbKey)> {
    std::env::var("PGHOST").ok().filter(|h| !h.is_empty())?;
    let dir = TempDir::new(name);
    init(cx, dir.path());
    // The backend answers from its own threads.
    cx.executor().allow_parking();
    let (root, mut vcx) = open_main(cx);
    let key = live_database(&mut vcx)?;
    Some((dir, root, vcx, key))
}

#[gpui::test]
fn live_run_shows_the_result_in_the_database_output(cx: &mut TestAppContext) {
    let Some((_dir, root, mut vcx, key)) = live_window(cx, "live-run") else {
        return;
    };
    let console = live_console(
        &mut vcx,
        &key,
        "select id, name from public.customers order by id",
    );
    arm_and_run(&mut vcx);
    wait_until(&mut vcx, "the result", |vcx| {
        vcx.update(|_, cx| console.read(cx).result.is_some())
    });
    let (rows, truncated, page_size) = vcx.update(|_, cx| {
        let r = console.read(cx).result.clone().unwrap();
        (r.result.rows.len(), r.result.truncated, r.page_size)
    });
    // prefs.rowLimit (500 by default), not the backend's maximum.
    assert_eq!((rows, truncated, page_size), (500, true, 500));
    draw(&mut vcx);
    let tab_id = vcx.update(|_, cx| console.read(cx).tab_id.clone());
    let bottom = vcx.update(|_, cx| root.read(cx).bottom_panel().clone());
    assert_eq!(
        vcx.update(|_, cx| bottom.read(cx).view(cx)),
        BottomView::Result(tab_id)
    );
    assert!(
        vcx.update(|_, cx| bottom.read(cx).shown().is_some()),
        "the grid got the page"
    );
    assert!(layout_open(
        &mut vcx,
        crate::models::layout::PanelKind::Bottom
    ));
    let line = vcx.update(|_, cx| AppState::global(cx).workspaces.read(cx).output(LIVE)[0].clone());
    let outcome = crate::views::bottom_panel::output_outcome(&line.entry);
    assert!(
        outcome.starts_with("500 rows retrieved starting from 1 in "),
        "{outcome}"
    );
    assert!(outcome.ends_with(" (more available)"), "{outcome}");
    assert_eq!(line.entry.source.as_deref(), Some("console_1"));
    // A statement without rows: "N rows affected", the Output log shows.
    let console = live_console(
        &mut vcx,
        &key,
        "create temporary table boa_consoles_tmp as select 1 as x union all select 2",
    );
    arm_and_run(&mut vcx);
    wait_until(&mut vcx, "the statement", |vcx| {
        vcx.update(|_, cx| console.read(cx).running.is_none())
            && vcx.update(|_, cx| AppState::global(cx).workspaces.read(cx).output(LIVE).len()) >= 2
    });
    let line = vcx.update(|_, cx| AppState::global(cx).workspaces.read(cx).output(LIVE)[0].clone());
    assert_eq!(line.entry.affected, Some(2.), "{line:?}");
    assert_eq!(
        vcx.update(|_, cx| bottom.read(cx).view(cx)),
        BottomView::Output
    );
}

#[gpui::test]
fn live_cancel_stops_a_slow_statement(cx: &mut TestAppContext) {
    let Some((_dir, _root, mut vcx, key)) = live_window(cx, "live-cancel") else {
        return;
    };
    let console = live_console(&mut vcx, &key, "select boa_fx.slow(5)");
    let started = Instant::now();
    arm_and_run(&mut vcx);
    wait_until(&mut vcx, "the run to start", |vcx| {
        vcx.update(|_, cx| console.read(cx).running.is_some())
    });
    std::thread::sleep(Duration::from_millis(300));
    vcx.update(|_, cx| console.update(cx, |c, cx| c.cancel(cx)));
    wait_until(&mut vcx, "the cancel", |vcx| {
        vcx.update(|_, cx| console.read(cx).running.is_none())
    });
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "cancelled, not finished: {:?}",
        started.elapsed()
    );
    let failed = vcx
        .update(|_, cx| console.read(cx).failed.clone())
        .expect("failed");
    assert!(failed.message.starts_with("[57014]"), "{}", failed.message);
}

#[gpui::test]
fn live_errors_show_their_position_in_the_output_log(cx: &mut TestAppContext) {
    let Some((_dir, _root, mut vcx, key)) = live_window(cx, "live-error") else {
        return;
    };
    let console = live_console(&mut vcx, &key, "select *\nfrom boa_no_such_table");
    arm_and_run(&mut vcx);
    wait_until(&mut vcx, "the error", |vcx| {
        vcx.update(|_, cx| console.read(cx).failed.is_some())
    });
    let failed = vcx.update(|_, cx| console.read(cx).failed.clone()).unwrap();
    assert!(failed.message.starts_with("[42P01] "), "{}", failed.message);
    let line = vcx.update(|_, cx| AppState::global(cx).workspaces.read(cx).output(LIVE)[0].clone());
    assert_eq!(line.entry.error.as_deref(), Some(failed.message.as_str()));
    let (text, caret) = line.excerpt.expect("position");
    assert_eq!(text, "LINE 2: from boa_no_such_table");
    assert_eq!(caret, format!("{}^", " ".repeat("LINE 2: from ".len())));
    assert_eq!(
        crate::views::bottom_panel::output_outcome(&line.entry),
        format!("ERROR: {}", failed.message)
    );
}

#[gpui::test]
fn live_paging_fetches_the_next_page(cx: &mut TestAppContext) {
    let Some((_dir, root, mut vcx, key)) = live_window(cx, "live-paging") else {
        return;
    };
    vcx.update(|_, cx| {
        let prefs = AppState::global(cx).prefs.clone();
        prefs.update(cx, |p, cx| p.update(cx, |p| p.row_limit = 100));
    });
    let console = live_console(&mut vcx, &key, "select id from public.orders order by id");
    arm_and_run(&mut vcx);
    wait_until(&mut vcx, "the first page", |vcx| {
        vcx.update(|_, cx| console.read(cx).result.is_some())
    });
    let first = vcx.update(|_, cx| console.read(cx).result.clone().unwrap());
    assert_eq!(
        (first.result.rows.len(), first.offset, first.result.pageable),
        (100, 0, true)
    );
    // The grid's pager asks; the console fetches.
    let grid = vcx.update(|_, cx| root.read(cx).bottom_panel().read(cx).grid().clone());
    vcx.update(|_, cx| {
        grid.update(cx, |_, cx| {
            cx.emit(GridEvent::PageRequested { offset: 100 })
        })
    });
    wait_until(&mut vcx, "the second page", |vcx| {
        vcx.update(|_, cx| {
            console
                .read(cx)
                .result
                .as_ref()
                .is_some_and(|r| r.offset == 100)
        })
    });
    let second = vcx.update(|_, cx| console.read(cx).result.clone().unwrap());
    assert_eq!(second.run, first.run, "a page of the same run");
    assert_ne!(second.result.rows[0][0], first.result.rows[0][0]);
    let line = vcx.update(|_, cx| AppState::global(cx).workspaces.read(cx).output(LIVE)[0].clone());
    assert_eq!(line.entry.offset, Some(100.));
    assert!(crate::views::bottom_panel::output_outcome(&line.entry).contains("starting from 101"));
}

#[gpui::test]
fn live_table_tabs_load_their_first_page(cx: &mut TestAppContext) {
    let Some((_dir, root, mut vcx, key)) = live_window(cx, "live-table") else {
        return;
    };
    let ws = workspaces(&mut vcx);
    let k = key.clone();
    vcx.update(|_, cx| ws.update(cx, |w, cx| w.open_table(k, "public", "customers", true, cx)));
    draw(&mut vcx);
    let table = vcx.update(|_, cx| {
        AppState::global(cx)
            .workspaces
            .read(cx)
            .active_tab()
            .unwrap()
            .table()
            .unwrap()
            .clone()
    });
    wait_until(&mut vcx, "the table's rows", |vcx| {
        vcx.update(|_, cx| table.read(cx).result.is_some())
    });
    let (rows, sql) = vcx.update(|_, cx| {
        let t = table.read(cx);
        (t.result.as_ref().unwrap().rows.len(), t.sql.clone())
    });
    assert_eq!(rows, 500);
    assert_eq!(sql, "select * from public.customers");
    draw(&mut vcx);
    let grid = vcx.update(|_, cx| root.read(cx).workspace().read(cx).grid_of(&table));
    assert!(grid.is_some(), "the table tab has its grid");
}

// ── Explain (live) ────────────────────────────────────────────────────────

#[gpui::test]
fn live_explain_shows_the_plan_in_the_result_tab(cx: &mut TestAppContext) {
    use crate::models::console::ResultView;
    let Some((_dir, root, mut vcx, key)) = live_window(cx, "live-explain") else {
        return;
    };
    let console = live_console(
        &mut vcx,
        &key,
        "select c.country, count(*)\nfrom public.customers c\njoin public.orders o on o.customer_id = c.id\ngroup by 1;",
    );
    // ⌘⇧E: plain EXPLAIN of the statement under the caret.
    vcx.simulate_keystrokes("cmd-shift-e");
    wait_until(&mut vcx, "the plan", |vcx| {
        vcx.update(|_, cx| console.read(cx).plan.is_some())
    });
    draw(&mut vcx);
    let (view, analyzed, rolled_back, sent) = vcx.update(|_, cx| {
        let c = console.read(cx);
        let plan = c.plan.as_ref().unwrap();
        (
            c.view(),
            plan.explained.plan.analyzed,
            plan.explained.rolled_back,
            plan.sql.clone(),
        )
    });
    assert_eq!(view, ResultView::Plan);
    assert!(!analyzed && !rolled_back);
    assert!(
        sent.starts_with("EXPLAIN (FORMAT JSON, VERBOSE, COSTS, SETTINGS) select c.country"),
        "{sent}"
    );
    let tab_id = vcx.update(|_, cx| console.read(cx).tab_id.clone());
    let bottom = vcx.update(|_, cx| root.read(cx).bottom_panel().clone());
    assert_eq!(
        vcx.update(|_, cx| bottom.read(cx).view(cx)),
        BottomView::Result(tab_id)
    );
    let plan_view = vcx.update(|_, cx| bottom.read(cx).plan_view().clone());
    assert!(vcx.update(|_, cx| plan_view.read(cx).shown().is_some()));
    let line = vcx.update(|_, cx| AppState::global(cx).workspaces.read(cx).output(LIVE)[0].clone());
    let outcome = crate::views::bottom_panel::output_outcome(&line.entry);
    assert!(outcome.starts_with("plan with "), "{outcome}");
    assert_eq!(line.entry.sql, sent);

    // Running it shows the rows; the plan stays, a switch away.
    arm_and_run(&mut vcx);
    wait_until(&mut vcx, "the rows", |vcx| {
        vcx.update(|_, cx| console.read(cx).result.is_some())
    });
    assert_eq!(
        vcx.update(|_, cx| console.read(cx).view()),
        ResultView::Rows
    );
    assert!(vcx.update(|_, cx| console.read(cx).plan.is_some()));
    vcx.update(|_, cx| console.update(cx, |c, cx| c.set_view(ResultView::Plan, cx)));
    draw(&mut vcx);

    // ⌘⌥⇧E: EXPLAIN ANALYZE, measured and rolled back.
    vcx.simulate_keystrokes("cmd-alt-shift-e");
    wait_until(&mut vcx, "the analyzed plan", |vcx| {
        vcx.update(|_, cx| {
            console
                .read(cx)
                .plan
                .as_ref()
                .is_some_and(|p| p.explained.plan.analyzed)
        })
    });
    draw(&mut vcx);
    let (rolled_back, shown_run, run) = vcx.update(|_, cx| {
        let plan = console.read(cx).plan.clone().unwrap();
        (
            plan.explained.rolled_back,
            plan_view.read(cx).shown().map(|(_, run)| run),
            plan.run,
        )
    });
    assert!(rolled_back);
    assert_eq!(shown_run, Some(run), "the viewer shows the new plan");
    let line = vcx.update(|_, cx| AppState::global(cx).workspaces.read(cx).output(LIVE)[0].clone());
    assert!(
        crate::views::bottom_panel::output_outcome(&line.entry).ends_with("rolled back"),
        "{line:?}"
    );

    // Closing the tab drops both.
    vcx.update(|_, cx| console.update(cx, |c, cx| c.close_result(cx)));
    assert!(!vcx.update(|_, cx| console.read(cx).has_output()));
}

#[gpui::test]
fn live_explain_analyze_of_a_destructive_statement_asks_first(cx: &mut TestAppContext) {
    use crate::models::console::ConsoleEvent;
    let Some((_dir, _root, mut vcx, key)) = live_window(cx, "live-explain-guard") else {
        return;
    };
    let backend = vcx.update(|_, cx| AppState::global(cx).backend.clone());
    for sql in [
        "create schema if not exists boa_explain_ui",
        "create table if not exists boa_explain_ui.t (id int)",
        "truncate boa_explain_ui.t",
        "insert into boa_explain_ui.t select generate_series(1, 10)",
    ] {
        await_task(
            &mut vcx,
            backend.run_query(&key.connection_id, &key.database, sql, 10, 0),
        )
        .unwrap();
    }
    let console = live_console(&mut vcx, &key, "delete from boa_explain_ui.t");
    let asked: Rc<RefCell<Vec<ConsoleEvent>>> = Rc::default();
    let _sub = vcx.update(|_, cx| {
        let asked = asked.clone();
        cx.subscribe(&console, move |_, e: &ConsoleEvent, _| {
            asked.borrow_mut().push(e.clone())
        })
    });
    // Plain EXPLAIN plans only: no question.
    vcx.simulate_keystrokes("cmd-shift-e");
    wait_until(&mut vcx, "the plan", |vcx| {
        vcx.update(|_, cx| console.read(cx).plan.is_some())
    });
    assert!(asked.borrow().is_empty());
    // EXPLAIN ANALYZE would run the DELETE without a WHERE: asks.
    vcx.simulate_keystrokes("cmd-alt-shift-e");
    wait_until(&mut vcx, "the question", |_| !asked.borrow().is_empty());
    draw(&mut vcx);
    let ConsoleEvent::ConfirmExplain { sql, mode, .. } = asked.borrow()[0].clone() else {
        panic!("{:?}", asked.borrow());
    };
    assert_eq!(sql, "delete from boa_explain_ui.t");
    assert_eq!(mode, boa_core::explain::ExplainMode::Analyze);
    assert!(vcx.update(gpui_component::WindowExt::has_active_dialog));
    // Enter is Cancel in the guard dialog: nothing runs.
    vcx.simulate_keystrokes("enter");
    draw(&mut vcx);
    assert!(!vcx.update(gpui_component::WindowExt::has_active_dialog));
    assert!(vcx.update(|_, cx| console.read(cx).running.is_none()));
    // Confirmed: it runs, measured, and is rolled back.
    vcx.update(|_, cx| console.update(cx, |c, cx| c.execute_explain(sql.clone(), mode, cx)));
    wait_until(&mut vcx, "the analyzed plan", |vcx| {
        vcx.update(|_, cx| {
            console
                .read(cx)
                .plan
                .as_ref()
                .is_some_and(|p| p.explained.plan.analyzed)
        })
    });
    let deleted = vcx.update(|_, cx| {
        let plan = console.read(cx).plan.clone().unwrap();
        plan.explained
            .plan
            .nodes
            .iter()
            .find_map(|n| n.actual.filter(|_| n.node_type == "Seq Scan"))
            .map(|a| a.rows)
    });
    assert_eq!(deleted, Some(10.), "the DELETE ran");
    let left = await_task(
        &mut vcx,
        backend.run_query(
            &key.connection_id,
            &key.database,
            "select count(*)::text from boa_explain_ui.t",
            10,
            0,
        ),
    )
    .unwrap();
    assert_eq!(
        left.rows[0][0].as_deref(),
        Some("10"),
        "and was rolled back"
    );
    await_task(
        &mut vcx,
        backend.run_query(
            &key.connection_id,
            &key.database,
            "drop schema boa_explain_ui cascade",
            10,
            0,
        ),
    )
    .unwrap();
}

#[gpui::test]
fn live_explain_refuses_several_statements(cx: &mut TestAppContext) {
    let Some((_dir, _root, mut vcx, key)) = live_window(cx, "live-explain-refuse") else {
        return;
    };
    let console = live_console(&mut vcx, &key, "select 1;\nselect 2;");
    vcx.simulate_keystrokes("cmd-a");
    draw(&mut vcx);
    vcx.simulate_keystrokes("cmd-shift-e");
    wait_until(&mut vcx, "the refusal", |vcx| {
        vcx.update(|_, cx| console.read(cx).failed.is_some())
    });
    let failed = vcx.update(|_, cx| console.read(cx).failed.clone()).unwrap();
    assert!(
        failed
            .message
            .starts_with("Explain one statement at a time"),
        "{}",
        failed.message
    );
    assert!(vcx.update(|_, cx| console.read(cx).plan.is_none()));
}

/// ⌘↵ on a typed `EXPLAIN ANALYZE …` opens the plan viewer (rolled back like
/// the action); one with its own FORMAT runs as typed, into rows.
#[gpui::test]
fn live_running_a_typed_explain_shows_the_plan(cx: &mut TestAppContext) {
    use crate::models::console::ResultView;
    let Some((_dir, _root, mut vcx, key)) = live_window(cx, "live-explain-typed") else {
        return;
    };
    let console = live_console(
        &mut vcx,
        &key,
        "EXPLAIN ANALYZE select count(*) from public.orders;",
    );
    arm_and_run(&mut vcx);
    wait_until(&mut vcx, "the plan", |vcx| {
        vcx.update(|_, cx| console.read(cx).plan.is_some())
    });
    let (view, analyzed, rolled_back, sent, rows) = vcx.update(|_, cx| {
        let c = console.read(cx);
        let plan = c.plan.as_ref().unwrap();
        (
            c.view(),
            plan.explained.plan.analyzed,
            plan.explained.rolled_back,
            plan.sql.clone(),
            c.result.is_some(),
        )
    });
    assert_eq!(view, ResultView::Plan);
    assert!(analyzed && rolled_back && !rows);
    assert!(
        sent.starts_with("EXPLAIN (FORMAT JSON, VERBOSE, COSTS, SETTINGS, ANALYZE")
            && sent.ends_with("select count(*) from public.orders"),
        "{sent}"
    );

    // Replayed from the history (what was sent, Boa's own options): explained
    // again, still rolled back, not run as typed.
    let console = live_console(&mut vcx, &key, &format!("{sent};"));
    arm_and_run(&mut vcx);
    wait_until(&mut vcx, "the replayed plan", |vcx| {
        vcx.update(|_, cx| console.read(cx).plan.is_some())
    });
    assert!(vcx.update(|_, cx| {
        let c = console.read(cx);
        let plan = c.plan.as_ref().unwrap();
        plan.explained.rolled_back && c.result.is_none() && plan.sql == sent
    }));

    // Its own FORMAT: the server's output, as rows.
    let console = live_console(&mut vcx, &key, "explain (format json) select 1;");
    arm_and_run(&mut vcx);
    wait_until(&mut vcx, "the rows", |vcx| {
        vcx.update(|_, cx| console.read(cx).result.is_some())
    });
    assert_eq!(
        vcx.update(|_, cx| console.read(cx).view()),
        ResultView::Rows
    );
}
