//! [`Console`]: one console tab (Workspace.tsx `QueryView`, store.ts
//! `runQuery` / `pageResult` / `cancelQuery` / `results` / `running` /
//! `failed`): its SQL, run / cancel, its latest result (one result tab per
//! console in the Database Output panel), paging, and the Output log lines
//! it writes. Created per tab by [`super::workspaces::Workspaces`].
//!
//! Running: connect first when needed ([`Connections::ensure_connected`]),
//! then the guard rails (`boa_core::state::guards::check_run`: read-only
//! escape → not run; destructive → [`ConsoleEvent::ConfirmRun`], the view
//! asks and calls [`Console::execute`]), then `Backend::run_query` with
//! `prefs.rowLimit` rows.
//!
//! Explaining ([`Console::explain`], Postgres only) takes the same path:
//! the statement is wrapped (`boa_core::explain::explain_sql`, which also
//! refuses what EXPLAIN can't take), the guard rails check the wrapped
//! statement (EXPLAIN ANALYZE of a write counts as running it, so it asks
//! first: [`ConsoleEvent::ConfirmExplain`]), then `Backend::explain` (which
//! rolls EXPLAIN ANALYZE back). The plan is kept beside the rows
//! ([`Console::plan`]); the result tab shows the newer of the two, and
//! [`Console::set_view`] switches. Running a typed `EXPLAIN [ANALYZE] …`
//! ([`Console::run`]) takes this path as well (`boa_core::explain::typed_plan`):
//! its ANALYZE is rolled back like the action's, and its own options give way
//! to the viewer's; one with its own `FORMAT` runs as typed.
//!
//! [`Connections::ensure_connected`]: super::connections::Connections::ensure_connected

use std::sync::Arc;
use std::time::Instant;

use boa_core::error::CmdError;
use boa_core::explain::{ExplainMode, Explained, explain_sql, typed_plan};
use boa_core::grid::conn_tag::is_production;
use boa_core::model::QueryResult;
use boa_core::pg::CancelHandle;
use boa_core::sql::Dialect;
use boa_core::sql::guard::Risk;
use boa_core::state::guards::{RunContext, RunGuard, check_redis_run, check_run_in};
use boa_core::state::history::OutputEntry;
use gpui::{Context, EventEmitter, SharedString, Task};
use kit::toasts::NewToast;

use super::catalogs::DbKey;
use super::layout::PanelKind;
use super::workspaces::{TabId, now_ms};
use crate::app_state::AppState;
use crate::grid::error::RunError;

/// The latest result of a console (store.ts `ResultSet`).
#[derive(Debug, Clone)]
pub struct ConsoleResult {
    pub sql: String,
    pub result: Arc<QueryResult>,
    /// Rows skipped before this page.
    pub offset: usize,
    /// `prefs.rowLimit` when it ran.
    pub page_size: usize,
    pub ms: u64,
    /// Which run produced it (pages of one run keep it; store.ts `at`).
    pub run: u64,
}

/// The latest plan of a console (Explain / Explain Analyze).
#[derive(Debug, Clone)]
pub struct ConsolePlan {
    pub explained: Arc<Explained>,
    /// The EXPLAIN statement sent (the Output log's).
    pub sql: String,
    /// Which run produced it (shares the counter with [`ConsoleResult::run`]).
    pub run: u64,
}

/// Which of its outputs a console's result tab shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResultView {
    #[default]
    Rows,
    Plan,
}

/// What a console asks of its view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsoleEvent {
    /// A destructive statement: ask first ("Run a destructive statement?"),
    /// then [`Console::execute`] it.
    ConfirmRun {
        sql: String,
        risks: Vec<Risk>,
        production: bool,
    },
    /// EXPLAIN ANALYZE of a destructive statement: ask first, then
    /// [`Console::execute_explain`] it (`sql` is the statement, unwrapped).
    ConfirmExplain {
        sql: String,
        mode: ExplainMode,
        risks: Vec<Risk>,
        production: bool,
    },
}

/// One console.
#[derive(Debug)]
pub struct Console {
    pub key: DbKey,
    pub tab_id: TabId,
    pub title: SharedString,
    pub sql: String,
    /// The toolbar's default schema (completion ranks it first); None: the
    /// database's first schema in scope.
    pub default_schema: Option<String>,
    pub result: Option<ConsoleResult>,
    /// The latest plan (Explain / Explain Analyze).
    pub plan: Option<ConsolePlan>,
    /// Which of `result` / `plan` the result tab shows (see [`Self::view`]).
    view: ResultView,
    /// What is in flight is an EXPLAIN (the tab's spinner, the toolbar).
    pub explaining: Option<ExplainMode>,
    /// When the statement (or page) in flight started.
    pub running: Option<Instant>,
    /// The last statement failed (the strip under the editor), until the next run.
    pub failed: Option<RunError>,
    runs: u64,
    /// Connecting before a run.
    connect: Option<Task<()>>,
    /// The statement or page in flight.
    task: Option<Task<()>>,
    /// Cancels it (also while it waits behind another operation on the session).
    cancel: Option<CancelHandle>,
}

impl EventEmitter<ConsoleEvent> for Console {}

impl Console {
    pub fn new(key: DbKey, tab_id: TabId, title: SharedString, sql: impl Into<String>) -> Self {
        Self {
            key,
            tab_id,
            title,
            sql: sql.into(),
            default_schema: None,
            result: None,
            plan: None,
            view: ResultView::Rows,
            explaining: None,
            running: None,
            failed: None,
            runs: 0,
            connect: None,
            task: None,
            cancel: None,
        }
    }

    /// The editor's text changed.
    pub fn set_sql(&mut self, sql: String) {
        self.sql = sql;
    }

    pub fn set_default_schema(&mut self, schema: Option<String>, cx: &mut Context<Self>) {
        self.default_schema = schema;
        cx.notify();
    }

    /// Drops the failure strip (its ×).
    pub fn dismiss_failure(&mut self, cx: &mut Context<Self>) {
        if self.failed.take().is_some() {
            cx.notify();
        }
    }

    /// There is a result or a plan (the console has a result tab).
    pub fn has_output(&self) -> bool {
        self.result.is_some() || self.plan.is_some()
    }

    /// What the result tab shows: the chosen view, or the one there is.
    pub fn view(&self) -> ResultView {
        match (self.view, &self.result, &self.plan) {
            (_, None, Some(_)) => ResultView::Plan,
            (_, Some(_), None) => ResultView::Rows,
            (view, _, _) => view,
        }
    }

    /// Shows the rows or the plan in the result tab (both must exist to switch).
    pub fn set_view(&mut self, view: ResultView, cx: &mut Context<Self>) {
        if self.view != view {
            self.view = view;
            cx.notify();
        }
    }

    /// Drops the result and the plan (closing its result tab).
    pub fn close_result(&mut self, cx: &mut Context<Self>) {
        let had = self.has_output();
        self.result = None;
        self.plan = None;
        if had {
            if let Some(state) = AppState::try_global(cx).cloned() {
                let id = self.tab_id.clone();
                state.workspaces.update(cx, |w, cx| {
                    if w.bottom_view.as_ref() == Some(&id) {
                        w.set_bottom_view(None, cx);
                    }
                });
            }
            cx.notify();
        }
    }

    /// Runs one statement (the armed one, or the selection): connects first
    /// when needed, checks the guard rails, then executes. Nothing while
    /// another statement of this console runs.
    pub fn run(&mut self, sql: String, cx: &mut Context<Self>) {
        self.begin(sql, None, cx);
    }

    /// EXPLAINs one statement (the selection or the one under the caret),
    /// like [`Self::run`]: connects first, refuses what EXPLAIN can't take,
    /// checks the guard rails (EXPLAIN ANALYZE runs it), then explains.
    pub fn explain(&mut self, sql: String, mode: ExplainMode, cx: &mut Context<Self>) {
        self.begin(sql, Some(mode), cx);
    }

    fn begin(&mut self, sql: String, explain: Option<ExplainMode>, cx: &mut Context<Self>) {
        let text = sql.trim().to_owned();
        if text.is_empty() || self.running.is_some() {
            return;
        }
        self.failed = None;
        cx.notify();
        let Some(state) = AppState::try_global(cx).cloned() else {
            return;
        };
        let id = self.key.connection_id.clone();
        let connect = if state.connections.read(cx).is_connected(&id) {
            None
        } else {
            Some(
                state
                    .connections
                    .update(cx, |c, cx| c.ensure_connected(&id, cx)),
            )
        };
        self.connect = Some(cx.spawn(async move |this, cx| {
            if let Some(connect) = connect {
                let _ = connect.await;
            }
            this.update(cx, |this, cx| this.after_connect(text, explain, cx))
                .ok();
        }));
    }

    fn after_connect(
        &mut self,
        text: String,
        explain: Option<ExplainMode>,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = AppState::try_global(cx).cloned() else {
            return;
        };
        let id = self.key.connection_id.clone();
        let (connected, saved) = {
            let conns = state.connections.read(cx);
            (conns.is_connected(&id), conns.get(&id).cloned())
        };
        let at = now_ms();
        if !connected {
            let name = saved
                .as_ref()
                .map_or("Connection", |s| s.config.name.as_str());
            let error = RunError::plain(format!("{name} is not connected"));
            self.fail(text, at, error, cx);
            return;
        }
        let ctx = RunContext {
            read_only: saved.as_ref().is_some_and(|s| s.config.read_only),
            production: saved
                .as_ref()
                .is_some_and(|s| is_production(crate::views::env_tag(s.config.environment))),
            confirm_destructive: state.prefs.read(cx).get().confirm_destructive,
        };
        let redis = saved.as_ref().is_some_and(|s| s.config.kind.is_redis());
        let postgres = saved
            .as_ref()
            .is_some_and(|s| crate::views::workspace::explains(s.config.kind));
        // A typed `EXPLAIN [ANALYZE] …` run with ⌘↵ opens the plan viewer too
        // (unless it sets its own FORMAT: then its rows, as typed).
        let explain = explain.or_else(|| typed_plan(&text).filter(|_| postgres));
        if let Some(mode) = explain {
            if !postgres {
                let error = RunError::plain("Query plans are only available for PostgreSQL");
                self.fail(text, at, error, cx);
                return;
            }
            let wrapped = match explain_sql(&text, mode) {
                Ok(wrapped) => wrapped,
                Err(message) => {
                    self.fail(text, at, RunError::plain(message), cx);
                    return;
                }
            };
            match check_run_in(&wrapped, ctx, Dialect::Postgres) {
                RunGuard::Go => self.execute_explain(text, mode, cx),
                RunGuard::Blocked(message) => {
                    self.fail(wrapped, at, RunError::plain(message), cx);
                }
                RunGuard::Confirm(risks) => cx.emit(ConsoleEvent::ConfirmExplain {
                    sql: text,
                    mode,
                    risks,
                    production: ctx.production,
                }),
            }
            return;
        }
        let guard = if redis {
            check_redis_run(&text, ctx)
        } else {
            let dialect = saved
                .as_ref()
                .map_or_else(Dialect::default, |s| Dialect::of(s.config.kind));
            check_run_in(&text, ctx, dialect)
        };
        match guard {
            RunGuard::Go => self.execute(text, cx),
            RunGuard::Blocked(message) => self.fail(text, at, RunError::plain(message), cx),
            RunGuard::Confirm(risks) => cx.emit(ConsoleEvent::ConfirmRun {
                sql: text,
                risks,
                production: ctx.production,
            }),
        }
    }

    /// Runs `sql` now (after the guard rails said go, or the user confirmed).
    pub fn execute(&mut self, sql: String, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let Some(state) = AppState::try_global(cx).cloned() else {
            return;
        };
        let page_size = state.prefs.read(cx).get().page_size() as usize;
        let (id, db) = (self.key.connection_id.clone(), self.key.database.clone());
        self.failed = None;
        self.running = Some(Instant::now());
        cx.notify();
        let at = now_ms();
        let query = state.backend.run_query(&id, &db, &sql, page_size, 0);
        self.cancel = query.cancel_handle();
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = query.await;
            this.update(cx, |this, cx| {
                this.finish_run(sql, at, page_size, result, cx)
            })
            .ok();
        }));
    }

    /// Explains `sql` now (after the guard rails said go, or the user
    /// confirmed). Nothing while another statement of this console runs.
    pub fn execute_explain(&mut self, sql: String, mode: ExplainMode, cx: &mut Context<Self>) {
        if self.running.is_some() {
            return;
        }
        let Some(state) = AppState::try_global(cx).cloned() else {
            return;
        };
        let (id, db) = (self.key.connection_id.clone(), self.key.database.clone());
        self.failed = None;
        self.running = Some(Instant::now());
        self.explaining = Some(mode);
        cx.notify();
        let at = now_ms();
        let task = state.backend.explain(&id, &db, &sql, mode);
        self.cancel = task.cancel_handle();
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.finish_explain(sql, mode, at, result, cx)
            })
            .ok();
        }));
    }

    fn finish_explain(
        &mut self,
        sql: String,
        mode: ExplainMode,
        at: f64,
        result: Result<Explained, CmdError>,
        cx: &mut Context<Self>,
    ) {
        self.running = None;
        self.explaining = None;
        super::transactions::report(&self.key, &result, cx);
        // The Output log and the history get what was sent.
        let sent = explain_sql(&sql, mode).unwrap_or(sql);
        let explained = match result {
            Ok(explained) => explained,
            Err(err) => {
                let error = RunError::from_cmd(&err, &sent);
                self.fail_with(sent, at, now_ms() - at, error, cx);
                return;
            }
        };
        let Some(state) = AppState::try_global(cx).cloned() else {
            return;
        };
        let mut entry = self.base_entry(&sent, at);
        entry.ms = explained.ms as f64;
        entry.note = Some(plan_note(&explained));
        self.runs += 1;
        self.plan = Some(ConsolePlan {
            explained: Arc::new(explained),
            sql: sent,
            run: self.runs,
        });
        self.view = ResultView::Plan;
        let id = self.key.connection_id.clone();
        let tab = self.tab_id.clone();
        state.workspaces.update(cx, |w, cx| {
            w.log(&id, entry, None, true, cx);
            w.set_bottom_view(Some(tab), cx);
        });
        state
            .layout
            .update(cx, |l, cx| l.set_open(PanelKind::Bottom, true, cx));
        cx.notify();
    }

    fn base_entry(&self, sql: &str, at: f64) -> OutputEntry {
        OutputEntry {
            sql: sql.to_owned(),
            database: self.key.database.clone(),
            at,
            source: Some(self.title.to_string()),
            ..OutputEntry::default()
        }
    }

    fn finish_run(
        &mut self,
        sql: String,
        at: f64,
        page_size: usize,
        result: Result<QueryResult, CmdError>,
        cx: &mut Context<Self>,
    ) {
        self.running = None;
        // Phase 6: every outcome reports the session's transaction state.
        super::transactions::report(&self.key, &result, cx);
        let Some(state) = AppState::try_global(cx).cloned() else {
            return;
        };
        let id = self.key.connection_id.clone();
        match result {
            Ok(res) => {
                let mut entry = self.base_entry(&sql, at);
                entry.ms = res.ms as f64;
                let has_rows = !res.columns.is_empty();
                if has_rows {
                    entry.rows = Some(res.rows.len() as f64);
                    entry.truncated = res.truncated;
                    self.runs += 1;
                    self.view = ResultView::Rows;
                    self.result = Some(ConsoleResult {
                        sql: sql.clone(),
                        ms: res.ms,
                        result: Arc::new(res),
                        offset: 0,
                        page_size,
                        run: self.runs,
                    });
                } else {
                    entry.affected = Some(res.affected.unwrap_or(0) as f64);
                }
                let view = has_rows.then(|| self.tab_id.clone());
                state.workspaces.update(cx, |w, cx| {
                    w.log(&id, entry, None, true, cx);
                    w.set_bottom_view(view, cx);
                });
                // DDL (Redis: writes) may have changed the tree.
                let redis = state
                    .connections
                    .read(cx)
                    .get(&id)
                    .is_some_and(|c| c.config.kind.is_redis());
                let changed = if redis {
                    boa_core::redis::changes_keys(&sql)
                } else {
                    is_ddl(&sql)
                };
                if changed {
                    let key = self.key.clone();
                    state.catalogs.update(cx, |c, cx| c.load(key, true, cx));
                }
            }
            Err(err) => {
                let error = RunError::from_cmd(&err, &sql);
                self.fail_with(sql, at, now_ms() - at, error, cx);
                return;
            }
        }
        state
            .layout
            .update(cx, |l, cx| l.set_open(PanelKind::Bottom, true, cx));
        cx.notify();
    }

    fn fail(&mut self, sql: String, at: f64, error: RunError, cx: &mut Context<Self>) {
        self.fail_with(sql, at, 0., error, cx);
    }

    /// Logs a failed run and shows it: the strip under the editor, the
    /// Output log in the Database Output panel.
    fn fail_with(
        &mut self,
        sql: String,
        at: f64,
        ms: f64,
        error: RunError,
        cx: &mut Context<Self>,
    ) {
        self.running = None;
        if let Some(state) = AppState::try_global(cx).cloned() {
            let mut entry = self.base_entry(&sql, at);
            entry.ms = ms.max(0.);
            entry.error = Some(error.message.clone());
            entry.detail = error.detail.clone();
            let id = self.key.connection_id.clone();
            let excerpt = error.excerpt.clone();
            state.workspaces.update(cx, |w, cx| {
                w.log(&id, entry, excerpt, true, cx);
                w.set_bottom_view(None, cx);
            });
            state
                .layout
                .update(cx, |l, cx| l.set_open(PanelKind::Bottom, true, cx));
        }
        self.failed = Some(error);
        cx.notify();
    }

    /// Asks the server to cancel this console's running statement (it then
    /// fails with 57014; store.ts `cancelQuery`).
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.running.is_none() {
            return;
        }
        let Some(state) = AppState::try_global(cx).cloned() else {
            return;
        };
        let cancel = match &self.cancel {
            Some(handle) => state.backend.cancel(handle),
            None => state
                .backend
                .cancel_query(&self.key.connection_id, &self.key.database),
        };
        let toasts = state.toasts.clone();
        cx.spawn(async move |_, cx| {
            if let Err(err) = cancel.await {
                toasts.update(cx, |t, cx| {
                    t.push(NewToast::error("Cancel failed").body(err.message), cx);
                });
            }
        })
        .detach();
    }

    /// Shows another page of the result by re-running its statement with an
    /// offset (store.ts `pageResult`: stateless LIMIT/OFFSET paging; only
    /// pageable results; the Output log gets a line, the history doesn't).
    pub fn page(&mut self, offset: usize, cx: &mut Context<Self>) {
        let Some(current) = self.result.clone() else {
            return;
        };
        if !current.result.pageable || self.running.is_some() {
            return;
        }
        let Some(state) = AppState::try_global(cx).cloned() else {
            return;
        };
        let (id, db) = (self.key.connection_id.clone(), self.key.database.clone());
        self.running = Some(Instant::now());
        cx.notify();
        let at = now_ms();
        let query = state
            .backend
            .run_query(&id, &db, &current.sql, current.page_size, offset);
        self.cancel = query.cancel_handle();
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = query.await;
            this.update(cx, |this, cx| {
                this.finish_page(current, offset, at, result, cx)
            })
            .ok();
        }));
    }

    fn finish_page(
        &mut self,
        page: ConsoleResult,
        offset: usize,
        at: f64,
        result: Result<QueryResult, CmdError>,
        cx: &mut Context<Self>,
    ) {
        self.running = None;
        super::transactions::report(&self.key, &result, cx);
        let Some(state) = AppState::try_global(cx).cloned() else {
            return;
        };
        let id = self.key.connection_id.clone();
        let mut entry = self.base_entry(&page.sql, at);
        entry.offset = Some(offset as f64);
        match result {
            Ok(res) => {
                entry.ms = res.ms as f64;
                entry.rows = Some(res.rows.len() as f64);
                entry.truncated = res.truncated;
                state
                    .workspaces
                    .update(cx, |w, cx| w.log(&id, entry, None, false, cx));
                // Closed or re-run meanwhile: drop this page.
                if self.result.as_ref().is_some_and(|r| r.run == page.run) {
                    self.result = Some(ConsoleResult {
                        ms: res.ms,
                        result: Arc::new(res),
                        offset,
                        ..page
                    });
                }
            }
            Err(err) => {
                let error = RunError::from_cmd(&err, &page.sql);
                entry.ms = (now_ms() - at).max(0.);
                entry.error = Some(error.message.clone());
                entry.detail = error.detail.clone();
                state.workspaces.update(cx, |w, cx| {
                    w.log(&id, entry, error.excerpt.clone(), false, cx)
                });
                state.toasts.update(cx, |t, cx| {
                    t.push(
                        NewToast::error("Could not load page").body(error.message),
                        cx,
                    );
                });
            }
        }
        cx.notify();
    }
}

/// The Output log's outcome for a plan: `plan with 7 nodes in 12 ms`, and
/// for EXPLAIN ANALYZE that its changes were rolled back.
pub fn plan_note(e: &Explained) -> String {
    let n = e.plan.nodes.len();
    let mut note = format!(
        "plan with {n} node{} in {} ms",
        if n == 1 { "" } else { "s" },
        e.ms
    );
    if e.rolled_back {
        note.push_str("; ran in a transaction that was rolled back");
    }
    note
}

/// `/^\s*(create|drop|alter)\b/i`: the statement may have changed the tree.
pub fn is_ddl(sql: &str) -> bool {
    let word: String = sql
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect::<String>()
        .to_ascii_lowercase();
    matches!(word.as_str(), "create" | "drop" | "alter")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ddl_statements_reload_the_catalog() {
        assert!(is_ddl("create table x (a int)"));
        assert!(is_ddl("  DROP view v"));
        assert!(is_ddl("\nAlter table t add c int"));
        assert!(!is_ddl("select 1"));
        assert!(!is_ddl("created_at"));
        assert!(!is_ddl("-- create\nselect 1"));
    }
}
