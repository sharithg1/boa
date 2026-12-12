//! The SQL editor pane: gpui-component's code editor wrapped in our
//! [`SqlEditor`], with the Tauri console's behaviour on top (Workspace.tsx
//! `QueryView`):
//!
//! - highlighting from the ported tokenizer (`highlight`), schema / table /
//!   column names coloured once the catalog is set ([`SqlEditor::set_schemas`]);
//! - **arm-then-run** (⌘↵): the selection runs at once; otherwise the first
//!   ⌘↵ arms (fills) the statement under the caret and, when the caret is in a
//!   subquery, offers the enclosing statements in a chooser (↑ ↓, Enter, Esc);
//!   Enter or ⌘↵ again runs the armed one by emitting [`RunStatement`]. A
//!   caret move, an edit or losing focus disarms. The toolbar's Run
//!   ([`SqlEditor::run_or_arm`] with `direct`) skips arming when there is
//!   nothing to choose between;
//! - our own **completion popup** (`crate::views::completion_popup`), drawn
//!   at the word's start from the editor's layout: typing a name character,
//!   `.` or `"` opens it, Ctrl+Space asks explicitly (and stays explicit
//!   while erasing), ↑ ↓ PgUp PgDn move, Enter inserts before the rest of the
//!   word, Tab replaces the whole word, Esc closes; `count(|)` puts the caret
//!   inside, a schema (`billing.`) re-opens on its tables;
//! - a DataGrip-style right-click menu with each item's key ([`context_menu_rows`]);
//! - **Reformat SQL** (⌥⌘L or the right-click menu;
//!   [`SqlEditor::reformat`]): the selection, else the whole console, through `boa_core::sql::format` with the Settings prefs,
//!   as one edit ⌘Z undoes;
//! - the statement under the caret is outlined while the editor has focus;
//! - [`SqlEditorEvent`] reports text changes and the caret (status bar);
//! - find / replace (⌘F / ⌘R, `find`), floating over the top-right corner;
//! - Go to Declaration (⌘B, ⌘-click), unresolved-name warnings, usages of
//!   the name under the caret and in-place rename (⇧F6) (`nav`).
//!
//! gpui-component's own completion menu is not used (no provider is set).

mod completion;
pub mod find;
pub(crate) mod highlight;
pub mod nav;
mod outline;
mod statement;

/// A demo catalog (`public.customers` / `orders`, `billing.invoices`) for tests.
#[cfg(test)]
pub(crate) use completion::tests::demo_schemas;
pub use completion::{
    Accept, Move, VISIBLE_ROWS, accept, complete_at, complete_at_in, is_trigger, moved,
};
pub use highlight::{SharedCatalog, SqlHighlighter, style_runs, token_style};
pub use statement::{
    sql_to_run, sql_to_run_in, statement_on, statement_on_in, statements_on, statements_on_in,
};

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use boa_core::sql::{
    Catalog, CompletionResult, Dialect, FormatOptions, Schema, Span, Target, format_sql,
    format_with_caret,
};
use gpui::{
    Action, App, AppContext as _, Context, Entity, EntityInputHandler as _, EventEmitter,
    FocusHandle, Focusable, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Window, actions, div, px,
};
use gpui_component::input::{
    self, Editor, EditorState, GutterStyle, IndentInline, InputEditsEvent, InputEvent, TabSize,
};
use gpui_component::kbd::Kbd;
use gpui_component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_component::native_menu::NativeMenu;

use crate::actions::{
    CloseFind, Confirm, Dismiss, ExecuteStatement, FindInConsole, FindNext, FindPrevious,
    GoToDeclaration, ReformatSql, RenameInStatement, ReplaceAllMatches, ReplaceInConsole,
    ReplaceMatch, RunOrArm, SelectNext, SelectPageDown, SelectPageUp, SelectPrevious,
    SwitchFindField, ToggleFindCase, ToggleFindRegex, ToggleFindWholeWord,
};
use crate::theme::{self, ActivePalette as _, Palette};

actions!(
    sql_editor,
    [
        /// Tab: accept the open completion (replacing the whole word), else indent.
        AcceptCompletionOrIndent,
        /// Ctrl+Space: explicit completion (lists items for an empty prefix,
        /// e.g. the foreign-key conditions after `JOIN t ON`).
        TriggerCompletion,
    ]
);

/// One row of the console's right-click menu: label, enabled, action. `None`
/// is a separator.
pub type MenuRow = Option<(&'static str, bool, Box<dyn Action>)>;

/// The key "Execute" shows. Its [`ExecuteStatement`] has no key of its own
/// (a click runs at once, as the toolbar's ▷), so the menu can't look it up;
/// this is the key of [`RunOrArm`], which runs the same statement.
pub const EXECUTE_HINT: &str = "cmd-enter";

/// The console's right-click menu, grouped as DataGrip's editor menu:
/// clipboard, Execute, Reformat (SQL consoles only), then Select All. Drawn
/// by gpui-component's `PopupMenu`, which shows each action's key from the
/// keymap (macOS's native menu can't), in place of the input's native menu
/// (Go to Definition and Show Code Actions, always off without a language
/// server, are gone with it).
pub fn context_menu_rows(sql: bool, selection: bool) -> Vec<MenuRow> {
    let mut rows: Vec<MenuRow> = vec![
        Some(("Cut", selection, Box::new(input::Cut))),
        Some(("Copy", selection, Box::new(input::Copy))),
        Some(("Paste", true, Box::new(input::Paste))),
        None,
        Some(("Execute", true, Box::new(ExecuteStatement))),
    ];
    if sql {
        rows.push(None);
        rows.push(Some(("Reformat SQL", true, Box::new(ReformatSql))));
    }
    rows.push(None);
    rows.push(Some(("Select All", true, Box::new(input::SelectAll))));
    rows
}

/// Key context of the editor pane (around gpui-component's `Input` context).
pub const KEY_CONTEXT: &str = "SqlEditor";
/// Added to the pane's context while the completion popup is open (its keys
/// are bound in `SqlCompletion > Input`).
pub const COMPLETION_CONTEXT: &str = "SqlCompletion";
/// Added while a statement is armed (`StatementChooser > Input`).
pub const CHOOSER_CONTEXT: &str = "StatementChooser";

/// A demo script (dev runs and tests): a few statements against the local
/// `customers` / `orders` tables.
pub const SAMPLE_SQL: &str = "\
-- Boa SQL console
-- Cmd+Enter arms the statement under the caret, Enter (or Cmd+Enter) runs it.
-- Ctrl+Space completes; after JOIN t ON it offers the foreign-key conditions.

select id, name, email, country, created_at
from public.customers
order by created_at desc
limit 100;

select c.name, count(*) as orders, sum(o.total) as revenue
from public.orders o
join public.customers c on c.id = o.customer_id
group by c.name
order by revenue desc
limit 50;

-- every order: 100k rows, paged by Settings → row limit
select * from public.orders;

select status, count(*), avg(total)::numeric(12, 2) as avg_total
from public.orders
where placed_at > now() - interval '30 days'
  and payload ->> 'channel' = 'web'
group by status;
";

/// Registers the editor's key bindings (all of Boa's live in
/// `crate::keymap`). Call once at startup, after `gpui_component::init`.
pub fn init(cx: &mut App) {
    crate::keymap::init(cx);
}

/// Emitted when the user runs SQL: the selection, or the armed statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunStatement {
    pub sql: String,
}

impl EventEmitter<RunStatement> for SqlEditor {}

/// The caret, 1-based (store.ts `cursor`: the column counts UTF-16 units, as JS did).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaretPos {
    pub line: usize,
    pub col: usize,
}

impl std::fmt::Display for CaretPos {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

/// What else the editor reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqlEditorEvent {
    /// The text changed (read it with [`SqlEditor::text`]).
    Changed,
    /// The caret moved; None when the editor lost focus or has a selection.
    Caret(Option<CaretPos>),
    /// Go to Declaration on a catalog object: reveal it in the Database
    /// Explorer (a table or a column's table also opens).
    Reveal(Target),
}

impl EventEmitter<SqlEditorEvent> for SqlEditor {}

/// The open completion list.
#[derive(Debug, Clone)]
pub struct OpenCompletion {
    pub result: CompletionResult,
    pub selected: usize,
    /// Opened with Ctrl+Space: stays open as the prefix is erased.
    pub explicit: bool,
}

/// The armed statement (and its enclosing ones, outermost first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Armed {
    pub items: Vec<Span>,
    pub selected: usize,
    /// The caret when it was armed.
    pub at: usize,
}

impl Armed {
    pub fn range(&self) -> Range<usize> {
        let s = self.items[self.selected];
        s.from..s.to
    }
}

/// The SQL editor pane.
pub struct SqlEditor {
    state: Entity<EditorState>,
    schemas: Arc<Vec<Schema>>,
    catalog: SharedCatalog,
    palette: Palette,
    default_schema: Option<String>,
    /// A Redis console: commands are lines (`boa_core::redis::command_at`),
    /// no SQL completion.
    redis: bool,
    /// The SQL dialect: how statements split, highlight and complete.
    dialect: Dialect,
    /// The statement under the caret (focused, no selection).
    outlined: Option<Range<usize>>,
    /// What is drawn: (range, armed).
    drawn: Option<(Range<usize>, bool)>,
    completion: Option<OpenCompletion>,
    armed: Option<Armed>,
    /// The text inserted by accepting a completion: that edit doesn't reopen the list.
    accepting: Option<String>,
    caret: Option<CaretPos>,
    /// The text the last caret check saw.
    last_text: SharedString,
    list_scroll: ScrollHandle,
    /// The find bar (built on the first ⌘F).
    find: Option<find::Find>,
    nav: nav::Nav,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for SqlEditor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqlEditor")
            .field("schemas", &self.schemas.len())
            .field("default_schema", &self.default_schema)
            .field("outlined", &self.outlined)
            .field("armed", &self.armed)
            .field(
                "completion",
                &self.completion.as_ref().map(|c| c.result.items.len()),
            )
            .finish_non_exhaustive()
    }
}

/// UTF-16 offsets of a byte range (the input handler's unit).
fn utf16_range(text: &str, range: Range<usize>) -> Range<usize> {
    let start = text
        .get(..range.start)
        .map_or(0, |s| s.encode_utf16().count());
    let len = text
        .get(range.start..range.end)
        .map_or(0, |s| s.encode_utf16().count());
    start..start + len
}

/// The part of `old` that differs from `new` (a byte range of `old`, on char
/// boundaries) and what replaces it: the common start and end are kept.
pub fn changed_part<'n>(old: &str, new: &'n str) -> (Range<usize>, &'n str) {
    let mut head = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(head) || !new.is_char_boundary(head) {
        head -= 1;
    }
    let room = old.len().min(new.len()) - head;
    let mut tail = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - tail) || !new.is_char_boundary(new.len() - tail) {
        tail -= 1;
    }
    (head..old.len() - tail, &new[head..new.len() - tail])
}

/// The 1-based caret position of byte `offset`.
pub fn caret_pos(text: &str, offset: usize) -> CaretPos {
    let before = text.get(..offset.min(text.len())).unwrap_or(text);
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    CaretPos {
        line: before.matches('\n').count() + 1,
        col: before[line_start..].encode_utf16().count() + 1,
    }
}

impl SqlEditor {
    /// An editor on [`SAMPLE_SQL`], caret on its first statement (dev runs, tests).
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let first = SAMPLE_SQL.find("\nselect").map_or(0, |i| i + 1);
        let this = Self::with_text(SAMPLE_SQL, window, cx);
        this.state
            .update(cx, |state, cx| state.set_selected_range(first..first, cx));
        this
    }

    /// An editor on `text` (a console's SQL), caret at the start.
    pub fn with_text(
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let palette = cx
            .try_global::<Palette>()
            .cloned()
            .unwrap_or_else(Palette::dark);
        let catalog: SharedCatalog = Rc::new(RefCell::new(None));
        let text: SharedString = text.into();
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .line_number(true)
                .soft_wrap(false)
                .folding(false)
                .tab_size(TabSize {
                    tab_size: 4,
                    hard_tabs: false,
                })
                .default_value(text);
            state.set_highlighter_factory(highlight::factory(catalog.clone(), palette.clone()), cx);
            state
        });
        let subscriptions = vec![
            cx.subscribe_in(&state, window, Self::on_input_event),
            cx.subscribe_in(&state, window, Self::on_edits),
            // Caret moves notify the state without an event.
            cx.observe_in(&state, window, |this, _, window, cx| {
                this.on_selection(window, cx)
            }),
            // A new colour theme: highlight with its colours.
            cx.observe_global::<Palette>(Self::on_theme),
        ];
        // The window focuses the workspace right after building it; take
        // the focus once that has happened (React's `autoFocus`).
        let focus = state.clone();
        window.defer(cx, move |window, cx| {
            focus.update(cx, |state, cx| state.focus(window, cx));
        });
        let mut this = Self {
            state,
            schemas: Arc::new(Vec::new()),
            catalog,
            palette,
            default_schema: None,
            redis: false,
            dialect: Dialect::Postgres,
            outlined: None,
            drawn: None,
            completion: None,
            armed: None,
            accepting: None,
            caret: None,
            last_text: SharedString::default(),
            list_scroll: ScrollHandle::new(),
            find: None,
            nav: nav::Nav::default(),
            _subscriptions: subscriptions,
        };
        this.install_nav(cx);
        this
    }

    /// The editor state (gpui-component's), for callers that need more.
    pub fn state(&self) -> &Entity<EditorState> {
        &self.state
    }

    /// The SQL in the editor.
    pub fn text(&self, cx: &App) -> SharedString {
        self.state.read(cx).value()
    }

    /// Replaces the SQL (undo history cleared), caret at the start.
    pub fn set_text(
        &mut self,
        text: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text: SharedString = text.into();
        self.state
            .update(cx, |state, cx| state.set_value(text, window, cx));
        self.refresh_warnings(cx);
    }

    /// The byte range of the outlined statement (the one under the caret,
    /// while the editor has focus and nothing is selected).
    pub fn outlined_statement(&self) -> Option<Range<usize>> {
        self.outlined.clone()
    }

    /// The armed statement and its alternatives, if any.
    pub fn armed(&self) -> Option<&Armed> {
        self.armed.as_ref()
    }

    /// The open completion list, if any.
    pub fn completion(&self) -> Option<&OpenCompletion> {
        self.completion.as_ref()
    }

    /// The caret (1-based), while focused without a selection.
    pub fn caret(&self) -> Option<CaretPos> {
        self.caret
    }

    /// The schemas completion and highlighting use.
    pub fn schemas(&self) -> &Arc<Vec<Schema>> {
        &self.schemas
    }

    /// Uses `schemas` (the database's catalog) for completion and highlighting.
    pub fn set_schemas(&mut self, schemas: impl Into<Arc<Vec<Schema>>>, cx: &mut Context<Self>) {
        let schemas = schemas.into();
        if Arc::ptr_eq(&schemas, &self.schemas) {
            return;
        }
        *self.catalog.borrow_mut() = Some(Catalog::from_schemas(&schemas));
        self.schemas = schemas;
        // A new highlighter re-tokenizes with the catalog.
        let factory = self.highlighter_factory();
        self.state
            .update(cx, |state, cx| state.set_highlighter_factory(factory, cx));
        self.refresh_warnings(cx);
        cx.notify();
    }

    /// Makes this a Redis console: ⌘↵ runs the command on the caret's line
    /// (or the selection), and there is no SQL completion.
    pub fn set_redis(&mut self, redis: bool, cx: &mut Context<Self>) {
        if self.redis != redis {
            self.redis = redis;
            self.completion = None;
            let factory = self.highlighter_factory();
            self.state
                .update(cx, |state, cx| state.set_highlighter_factory(factory, cx));
            self.refresh_warnings(cx);
            cx.notify();
        }
    }

    /// The SQL dialect of the console's connection (Snowflake or Postgres).
    pub fn set_dialect(&mut self, dialect: Dialect, cx: &mut Context<Self>) {
        if self.dialect != dialect {
            self.dialect = dialect;
            self.completion = None;
            let factory = self.highlighter_factory();
            self.state
                .update(cx, |state, cx| state.set_highlighter_factory(factory, cx));
            self.refresh_warnings(cx);
            cx.notify();
        }
    }

    pub fn dialect(&self) -> Dialect {
        self.dialect
    }

    /// The colour theme changed: the highlighter keeps its own copy of the
    /// palette (it styles runs without an `App`), so give it a new one.
    fn on_theme(&mut self, cx: &mut Context<Self>) {
        let palette = cx.palette().clone();
        if palette == self.palette {
            return;
        }
        self.palette = palette;
        self.repaint_find(cx);
        self.repaint_nav(cx);
        let factory = self.highlighter_factory();
        self.state
            .update(cx, |state, cx| state.set_highlighter_factory(factory, cx));
        cx.notify();
    }

    /// The highlighter for this console's language.
    fn highlighter_factory(&self) -> gpui_component::input::InputHighlighterFactory {
        if self.redis {
            highlight::redis_factory(self.palette.clone())
        } else {
            highlight::factory_in(self.catalog.clone(), self.palette.clone(), self.dialect)
        }
    }

    /// A Redis console.
    pub fn is_redis(&self) -> bool {
        self.redis
    }

    /// The statement (Redis: the command line) under byte `pos`.
    fn statement_at(&self, text: &str, pos: usize) -> Option<Range<usize>> {
        if self.redis {
            boa_core::redis::command_at(text, pos)
        } else {
            statement_on_in(text, pos, self.dialect)
        }
    }

    /// The console's default schema (completion ranks it first).
    pub fn set_default_schema(&mut self, schema: Option<String>) {
        self.default_schema = schema;
    }

    fn default_schema(&self) -> Option<&str> {
        self.default_schema
            .as_deref()
            .or_else(|| self.schemas.first().map(|s| s.name.as_str()))
    }

    /// Runs the selection, or the statement under the caret, at once (no
    /// arming). Emits [`RunStatement`] and returns the SQL; None on a blank
    /// line between statements.
    pub fn run(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let state = self.state.read(cx);
        let (text, selection) = (state.value(), state.selected_range());
        let sql = if self.redis {
            let selected = text.get(selection.clone()).unwrap_or_default();
            if selected.trim().is_empty() {
                text[self.statement_at(&text, selection.start)?].to_owned()
            } else {
                selected.to_owned()
            }
        } else {
            sql_to_run_in(&text, selection, self.dialect)?
        };
        cx.emit(RunStatement { sql: sql.clone() });
        Some(sql)
    }

    /// What Explain takes (no arming): the armed statement if there is one
    /// (and disarms), else the selection, else the statement under the
    /// caret. None in a Redis console or on a blank line between statements.
    pub fn take_explain_target(&mut self, cx: &mut Context<Self>) -> Option<String> {
        if self.redis {
            return None;
        }
        if let Some(armed) = self.armed.take() {
            cx.notify();
            let text = self.text(cx);
            return armed
                .items
                .get(armed.selected)
                .map(|s| s.text(&text).to_owned());
        }
        let state = self.state.read(cx);
        sql_to_run_in(&state.value(), state.selected_range(), self.dialect)
    }

    /// ⌘↵ (Workspace.tsx `run`): runs the armed statement if there is one,
    /// else the selection; otherwise arms the statement under the caret
    /// (offering its enclosing statements when inside a subquery). `direct`
    /// (the toolbar button) runs at once when there is nothing to choose.
    pub fn run_or_arm(&mut self, direct: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(armed) = self.armed.clone() {
            self.pick_statement(armed.selected, cx);
            return;
        }
        let (text, selection) = {
            let state = self.state.read(cx);
            (state.value(), state.selected_range())
        };
        let selected = text.get(selection.clone()).unwrap_or_default();
        if !selected.trim().is_empty() {
            cx.emit(RunStatement {
                sql: selected.to_owned(),
            });
            return;
        }
        if self.redis {
            // One command per line: nothing to choose between.
            if let Some(r) = self.statement_at(&text, selection.start) {
                cx.emit(RunStatement {
                    sql: text[r].to_owned(),
                });
            }
            return;
        }
        let items = statements_on_in(&text, selection.start, self.dialect);
        if items.is_empty() {
            return;
        }
        if direct && items.len() == 1 {
            cx.emit(RunStatement {
                sql: items[0].text(&text).to_owned(),
            });
            return;
        }
        self.completion = None;
        // From the toolbar button: keys must reach the editor.
        self.state.update(cx, |state, cx| state.focus(window, cx));
        self.armed = Some(Armed {
            items,
            selected: 0,
            at: selection.start,
        });
        self.refresh_marks(window, cx);
        cx.notify();
    }

    /// Runs the armed statement `i` (Enter, a click in the chooser).
    pub fn pick_statement(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(armed) = self.armed.take() else {
            return;
        };
        cx.notify();
        if let Some(span) = armed.items.get(i) {
            let text = self.text(cx);
            cx.emit(RunStatement {
                sql: span.text(&text).to_owned(),
            });
        }
    }

    /// Highlights another armed statement (hover in the chooser).
    pub fn hover_statement(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(armed) = &mut self.armed
            && i < armed.items.len()
            && armed.selected != i
        {
            armed.selected = i;
            self.refresh_marks(window, cx);
            cx.notify();
        }
    }

    /// Opens the list at the caret (`explicit`: Ctrl+Space).
    pub fn suggest(&mut self, explicit: bool, cx: &mut Context<Self>) {
        let cursor = self.state.read(cx).cursor();
        self.suggest_at(cursor, explicit, cx);
    }

    fn suggest_at(&mut self, pos: usize, explicit: bool, cx: &mut Context<Self>) {
        if self.redis {
            self.completion = None;
            return;
        }
        let text = self.text(cx);
        self.completion = complete_at_in(
            &text,
            pos,
            &self.schemas,
            self.default_schema(),
            explicit,
            self.dialect,
        )
        .map(|result| OpenCompletion {
            result,
            selected: 0,
            explicit,
        });
        self.list_scroll.scroll_to_item(0);
        cx.notify();
    }

    /// Accepts item `i`: Enter (`whole` false) replaces the word up to the
    /// caret, Tab (`whole`) the whole word.
    pub fn accept_completion(
        &mut self,
        i: usize,
        whole: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.completion.take() else {
            return;
        };
        let Some(item) = open.result.items.get(i) else {
            return;
        };
        let cursor = self.state.read(cx).cursor();
        let a = accept(&self.text(cx), &open.result, item, cursor, whole);
        self.accepting = Some(a.insert.clone());
        self.state.update(cx, |state, cx| {
            let text = state.value();
            let range = utf16_range(&text, a.range.clone());
            state.replace_text_in_range(Some(range), &a.insert, window, cx);
            state.set_selected_range(a.caret..a.caret, cx);
        });
        if a.reopen {
            self.suggest_at(a.caret, false, cx);
        }
        cx.notify();
    }

    /// Reformat SQL's settings: the prefs (defaults without an app), this
    /// console's dialect.
    fn format_options(&self, cx: &App) -> FormatOptions {
        let mut opts = FormatOptions {
            dialect: self.dialect,
            ..FormatOptions::default()
        };
        if let Some(state) = crate::app_state::AppState::try_global(cx) {
            let prefs = state.prefs.read(cx).get();
            opts.keyword_case = prefs.format_keyword_case;
            opts.indent = prefs.format_indent as usize;
        }
        opts
    }

    /// Reformat SQL (⌥⌘L, the toolbar, the ⌘K palette): the selection, else
    /// the whole console, as one edit that ⌘Z undoes. Afterwards the
    /// formatted selection stays selected; without one the caret stays with
    /// the token it was on. Not for Redis consoles. Returns whether the text
    /// changed.
    pub fn reformat(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.redis {
            return false;
        }
        let opts = self.format_options(cx);
        let (text, selection) = {
            let state = self.state.read(cx);
            (state.value(), state.selected_range())
        };
        let (range, formatted, select) = if selection.is_empty() {
            let (out, caret) = format_with_caret(&text, selection.start, &opts);
            (0..text.len(), out, caret..caret)
        } else {
            let out = format_sql(&text[selection.clone()], &opts);
            let end = selection.start + out.len();
            (selection.clone(), out, selection.start..end)
        };
        let old = &text[range.clone()];
        if old == formatted {
            return false;
        }
        // Replace only what changed: a smaller edit for the undo history and
        // the highlighter.
        let (part, insert) = changed_part(old, &formatted);
        let part = range.start + part.start..range.start + part.end;
        self.completion = None;
        self.armed = None;
        self.state.update(cx, |state, cx| {
            state.focus(window, cx);
            let utf16 = utf16_range(&text, part);
            state.replace_text_in_range(Some(utf16), insert, window, cx);
            state.set_selected_range(select, cx);
        });
        self.refresh_marks(window, cx);
        cx.notify();
        true
    }

    /// Hover in the list.
    pub fn hover_completion(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.completion
            && i < open.result.items.len()
            && open.selected != i
        {
            open.selected = i;
            cx.notify();
        }
    }

    /// Types `text` at the caret as if from the keyboard (so completion
    /// opens), with the editor focused. For scripted screenshots.
    pub fn type_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.focus(window, cx);
            state.replace_text_in_range(None, text, window, cx);
        });
    }

    /// Types `text` at the end of the buffer as if from the keyboard (so
    /// completion opens), with the editor focused. For scripted screenshots.
    pub fn type_at_end(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            state.focus(window, cx);
            let end = state.text().len();
            state.set_selected_range(end..end, cx);
            state.replace_text_in_range(None, text, window, cx);
        });
    }

    fn on_input_event(
        &mut self,
        _: &Entity<EditorState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Blur => {
                // Workspace.tsx onBlur: close the list and the chooser.
                self.completion = None;
                self.armed = None;
                self.on_selection(window, cx);
                cx.notify();
            }
            InputEvent::Focus => self.on_selection(window, cx),
            _ => {}
        }
    }

    /// Typing a name character, `.` or `"` (re)opens the list; erasing
    /// follows it while open; any other edit closes it. Edits disarm.
    fn on_edits(
        &mut self,
        _: &Entity<EditorState>,
        event: &InputEditsEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(SqlEditorEvent::Changed);
        self.set_hover_card(None, cx);
        if self.find_open() {
            self.refresh_find(false, cx);
        }
        self.warnings_edited(window, cx);
        if self.armed.take().is_some() {
            self.refresh_marks(window, cx);
        }
        if self.accepting.take().is_some() {
            return;
        }
        let (typed, erased) = match event.edits() {
            [(edit, text)] => {
                let inserted =
                    edit.new_end_byte > edit.start_byte && edit.old_end_byte == edit.start_byte;
                let deleted =
                    edit.new_end_byte == edit.start_byte && edit.old_end_byte > edit.start_byte;
                let typed = inserted && edit.new_end_byte <= text.len() && {
                    let s = text.slice(edit.start_byte..edit.new_end_byte).to_string();
                    !s.contains('\n') && s.chars().count() <= 2 && is_trigger(&s)
                };
                (typed, deleted && self.completion.is_some())
            }
            _ => (false, false),
        };
        if typed || erased {
            let explicit = self.completion.as_ref().is_some_and(|c| c.explicit);
            self.suggest(explicit, cx);
        } else if self.completion.take().is_some() {
            cx.notify();
        }
    }

    /// Caret moves: the armed statement goes when the caret leaves where it
    /// was armed, the list when the caret leaves the word; the outline and
    /// the status bar's caret follow.
    fn on_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (selection, focused, text) = {
            let state = self.state.read(cx);
            (
                state.selected_range(),
                state.focus_handle(cx).is_focused(window),
                state.value(),
            )
        };
        self.hover_card_selection(&selection, cx);
        if let Some(armed) = &self.armed
            && (!selection.is_empty() || selection.start != armed.at)
        {
            self.armed = None;
            cx.notify();
        }
        // The state notifies before it reports an edit: when the text
        // changed, the edit (`on_edits`) decides about the list.
        let edited = text != self.last_text;
        if edited {
            self.last_text = text.clone();
        }
        if let Some(open) = &self.completion
            && !edited
            && (!selection.is_empty()
                || selection.start < open.result.from
                || selection.start > open.result.to)
        {
            self.completion = None;
            cx.notify();
        }
        let caret = (focused && selection.is_empty()).then(|| caret_pos(&text, selection.start));
        if caret != self.caret {
            self.caret = caret;
            cx.emit(SqlEditorEvent::Caret(caret));
        }
        self.refresh_usages(window, cx);
        self.refresh_marks(window, cx);
    }

    // SqlHighlight.tsx: armed fill-status-ok/15 stroke-status-ok/70, else
    // fill-none stroke-status-ok/45.
    fn fill_color(p: &Palette) -> gpui::Hsla {
        p.status_ok.opacity(0.15)
    }

    fn stroke_color(p: &Palette, armed: bool) -> gpui::Hsla {
        p.status_ok.opacity(if armed { 0.7 } else { 0.45 })
    }

    /// Fills the armed statement, else outlines the one under the caret.
    fn refresh_marks(&mut self, window: &Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let selection = state.selected_range();
        let focused = state.focus_handle(cx).is_focused(window);
        self.outlined = if focused && selection.is_empty() {
            self.statement_at(&state.value(), selection.start)
        } else {
            None
        };
        let drawn = match &self.armed {
            Some(armed) => Some((armed.range(), true)),
            None => self.outlined.clone().map(|r| (r, false)),
        };
        if drawn == self.drawn {
            return;
        }
        // Painted in `render` (`outline`), not as editor decorations: those
        // are clipped at column 0 and can't take DataGrip's box shape.
        self.drawn = drawn;
        cx.notify();
    }

    // ── Keys (bound in `SqlEditor > Input`, `SqlCompletion > Input`,
    // `StatementChooser > Input`; see crate::keymap) ───────────────────────

    fn accept_completion_or_indent(
        &mut self,
        _: &AcceptCompletionOrIndent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = &self.completion {
            let selected = open.selected;
            self.accept_completion(selected, true, window, cx);
        } else {
            window.dispatch_action(Box::new(IndentInline), cx);
        }
    }

    fn trigger_completion(
        &mut self,
        _: &TriggerCompletion,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.suggest(true, cx);
    }

    fn run_or_arm_action(&mut self, _: &RunOrArm, window: &mut Window, cx: &mut Context<Self>) {
        self.run_or_arm(false, window, cx);
    }

    fn execute_action(
        &mut self,
        _: &ExecuteStatement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_or_arm(true, window, cx);
    }

    fn reformat_action(&mut self, _: &ReformatSql, window: &mut Window, cx: &mut Context<Self>) {
        self.reformat(window, cx);
    }

    fn move_selection(&mut self, step: Move, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(armed) = &mut self.armed {
            let n = armed.items.len();
            if n > 1 && matches!(step, Move::Up | Move::Down) {
                armed.selected = moved(armed.selected, n, step);
                self.refresh_marks(window, cx);
                cx.notify();
                return;
            }
        }
        if let Some(open) = &mut self.completion {
            open.selected = moved(open.selected, open.result.items.len(), step);
            self.list_scroll.scroll_to_item(open.selected);
            cx.notify();
            return;
        }
        // Not ours: the key moves the caret (the next binding).
        cx.propagate();
    }

    fn confirm(&mut self, _: &Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(armed) = &self.armed {
            let selected = armed.selected;
            self.pick_statement(selected, cx);
        } else if let Some(open) = &self.completion {
            let selected = open.selected;
            self.accept_completion(selected, false, window, cx);
        } else {
            cx.propagate();
        }
    }

    fn dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.armed.take().is_some() {
            self.refresh_marks(window, cx);
            cx.notify();
        } else if self.completion.take().is_some() {
            cx.notify();
        } else {
            cx.propagate();
        }
    }

    fn render_overlays(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let state = self.state.read(cx);
        let area = state.input_bounds();
        if let Some(armed) = self.armed.as_ref().filter(|a| a.items.len() > 1) {
            let anchor = state.range_to_bounds(&(armed.at..armed.at))?;
            let text = state.value();
            let this = cx.entity().downgrade();
            let hover = cx.entity().downgrade();
            return Some(crate::views::statement_chooser::statement_chooser(
                &text,
                &armed.items,
                armed.selected,
                anchor,
                area,
                Rc::new(move |i, _, cx| {
                    this.update(cx, |this, cx| this.pick_statement(i, cx)).ok();
                }),
                Rc::new(move |i, window, cx| {
                    hover
                        .update(cx, |this, cx| this.hover_statement(i, window, cx))
                        .ok();
                }),
                cx,
            ));
        }
        let open = self.completion.as_ref()?;
        let anchor = state.range_to_bounds(&(open.result.from..open.result.from))?;
        let this = cx.entity().downgrade();
        let hover = cx.entity().downgrade();
        Some(crate::views::completion_popup::completion_popup(
            &open.result.items,
            open.selected,
            anchor,
            area,
            &self.list_scroll,
            Rc::new(move |i, window, cx| {
                this.update(cx, |this, cx| this.accept_completion(i, false, window, cx))
                    .ok();
            }),
            Rc::new(move |i, _, cx| {
                hover
                    .update(cx, |this, cx| this.hover_completion(i, cx))
                    .ok();
            }),
            cx,
        ))
    }
}

/// The gutter (Workspace.tsx: `w-14 border-r border-editor-divider pr-5`,
/// the text `pl-3`): 56 px wide with its 1 px divider, the line numbers
/// right-aligned 20 px before the divider, the text 12 px after it.
pub const GUTTER_WIDTH: Pixels = px(56.);
/// Where the line numbers end (56 − 1 − 20).
pub const NUMBERS_RIGHT: Pixels = px(35.);
/// Space between the divider and column 0.
pub const TEXT_PAD_LEFT: Pixels = px(12.);

/// gpui-base starts the line-number column this far right of the editor's
/// left padding (its `LINE_NUMBER_RIGHT_MARGIN`, measured on screen).
const NUMBERS_INSET: Pixels = px(6.);

/// The editor's left padding that puts the right edge of three digits (the
/// editor reserves three for up to 999 lines) at [`NUMBERS_RIGHT`].
fn gutter_pad_left(window: &Window) -> Pixels {
    let text = window.text_system();
    let font = text.resolve_font(&gpui::font(theme::MONO_FONT));
    let digit = "0123456789"
        .chars()
        .map(|d| text.layout_width(font, theme::text::SM, d))
        .fold(px(0.), Pixels::max);
    (NUMBERS_RIGHT - NUMBERS_INSET - digit * 3.).max(px(0.))
}

/// The 1 px divider between the line numbers and the text, from the
/// editor's last layout (the text area starts [`TEXT_PAD_LEFT`] after it).
fn gutter_divider(state: Entity<EditorState>, color: gpui::Hsla) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, (), window: &mut Window, cx| {
            let state = state.read(cx);
            let Some(offset) = state.text_origin_offset() else {
                return;
            };
            let x = state.input_bounds().left() + offset - TEXT_PAD_LEFT - px(1.);
            window.paint_quad(gpui::fill(
                gpui::Bounds::new(
                    gpui::point(x, bounds.top()),
                    gpui::size(px(1.), bounds.size.height),
                ),
                color,
            ));
        },
    )
    .absolute()
    .inset_0()
}

impl Focusable for SqlEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state.read(cx).focus_handle(cx)
    }
}

impl Render for SqlEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let mut context = KEY_CONTEXT.to_owned();
        if self.completion.is_some() {
            context.push(' ');
            context.push_str(COMPLETION_CONTEXT);
        }
        if self.armed.is_some() {
            context.push(' ');
            context.push_str(CHOOSER_CONTEXT);
        }
        if self.find_open() {
            context.push(' ');
            context.push_str(find::FIND_OPEN_CONTEXT);
        }
        let overlays = self.render_overlays(cx);
        let find_bar = self.render_find_bar(cx);
        let frame = self.drawn.clone().map(|(range, armed)| {
            outline::outline(
                self.state.clone(),
                range,
                Self::stroke_color(&self.palette, armed),
                armed.then(|| Self::fill_color(&self.palette)),
            )
        });
        // The find bar is outside the `SqlEditor` context node, so the
        // editor's keys (Tab, ⌘↵, Esc…) don't apply in its fields; the
        // actions of both reach the handlers here.
        div()
            .id("sql-editor")
            .on_action(
                cx.listener(|this, _: &FindInConsole, window, cx| {
                    this.open_find(false, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ReplaceInConsole, window, cx| {
                this.open_find(true, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &FindNext, window, cx| this.find_step(false, window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &FindPrevious, window, cx| this.find_step(true, window, cx)),
            )
            .on_action(cx.listener(|this, _: &CloseFind, window, cx| this.close_find(window, cx)))
            .on_action(
                cx.listener(|this, _: &ReplaceMatch, window, cx| this.replace_current(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &ReplaceAllMatches, window, cx| this.replace_all(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SwitchFindField, window, cx| {
                this.switch_find_field(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleFindCase, _, cx| {
                this.toggle_find(find::FindToggle::Case, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleFindWholeWord, _, cx| {
                this.toggle_find(find::FindToggle::Word, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleFindRegex, _, cx| {
                this.toggle_find(find::FindToggle::Regex, cx)
            }))
            .size_full()
            .relative()
            .bg(p.editor)
            .child(self.render_editor(context, frame, overlays, window, cx))
            .children(find_bar)
    }
}

impl SqlEditor {
    fn render_editor(
        &self,
        context: String,
        frame: Option<impl IntoElement>,
        overlays: Option<gpui::AnyElement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        // Built a frame after the right-click, which has moved the caret
        // (outside the selection) by then. Actions go to the input, so the
        // menu shows the keys bound in `SqlEditor > Input`.
        let this = cx.entity().downgrade();
        let menu = move |menu: PopupMenu, _: &mut Window, cx: &mut Context<PopupMenu>| {
            let Some(this) = this.upgrade() else {
                return menu;
            };
            let editor = this.read(cx);
            let state = editor.state.read(cx);
            let selection = !state.selected_range().is_empty();
            let menu = menu.min_w(px(220.)).action_context(state.focus_handle(cx));
            context_menu_rows(!editor.redis, selection)
                .into_iter()
                .fold(menu, |menu, row| match row {
                    Some((label, enabled, action)) if action.as_any().is::<ExecuteStatement>() => {
                        menu.item(item_with_hint(label, EXECUTE_HINT, action, !enabled))
                    }
                    Some((label, enabled, action)) => {
                        menu.menu_with_disabled(label, action, !enabled)
                    }
                    None => menu.separator(),
                })
        };
        let hover_card = self.render_hover_card(cx);
        div()
            .id("sql-editor-pane")
            .key_context(context.as_str())
            // The hover card goes when the mouse leaves the editor.
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered {
                    this.set_hover_card(None, cx);
                }
            }))
            .on_action(cx.listener(Self::accept_completion_or_indent))
            .on_action(cx.listener(Self::trigger_completion))
            .on_action(cx.listener(Self::run_or_arm_action))
            .on_action(cx.listener(Self::execute_action))
            .on_action(cx.listener(Self::reformat_action))
            .on_action(cx.listener(|this, _: &GoToDeclaration, _, cx| {
                if !this.go_to_declaration(cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &RenameInStatement, _, cx| {
                if !this.rename_local(cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &SelectPrevious, window, cx| {
                this.move_selection(Move::Up, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectNext, window, cx| {
                this.move_selection(Move::Down, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectPageUp, window, cx| {
                this.move_selection(Move::PageUp, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SelectPageDown, window, cx| {
                this.move_selection(Move::PageDown, window, cx)
            }))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::dismiss))
            .absolute()
            .inset_0()
            .child(
                // Absolute, so its height is definite and scrolling to the caret is exact.
                div().absolute().inset_0().child(
                    Editor::new(&self.state)
                        .bordered(false)
                        .size_full()
                        .rounded(px(0.))
                        .font_family(theme::MONO_FONT)
                        .text_size(theme::text::SM)
                        .line_height(theme::text::SM_LINE)
                        // The input still moves the caret on a right-click;
                        // an empty native menu is never shown.
                        .context_menu(|menu: NativeMenu, _, _| menu)
                        // Workspace.tsx's gutter: the numbers end `pr-5` before
                        // the divider, the text starts `pl-3` after it.
                        .pl(gutter_pad_left(window))
                        .gutter_style(
                            GutterStyle::default()
                                .with_gap(GUTTER_WIDTH + TEXT_PAD_LEFT - NUMBERS_RIGHT)
                                .with_line_number_color(p.editor_gutter)
                                .with_active_line_number_color(p.editor_gutter_active),
                        ),
                ),
            )
            .child(gutter_divider(self.state.clone(), p.editor_divider))
            .children(frame)
            .children(overlays)
            .children(hover_card)
            .context_menu(menu)
    }
}

/// A menu item with a fixed key hint, drawn as the stock items' hints (as
/// the grid's "Revert row").
fn item_with_hint(
    label: &'static str,
    hint: &'static str,
    action: Box<dyn Action>,
    disabled: bool,
) -> PopupMenuItem {
    PopupMenuItem::element(move |_, _| {
        let key = gpui::Keystroke::parse(hint).expect("a valid keystroke");
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(label)
            .child(
                Kbd::new(key)
                    .p_0()
                    .flex_nowrap()
                    .border_0()
                    .bg(gpui::transparent_white()),
            )
    })
    .action(action)
    .disabled(disabled)
}

#[cfg(test)]
mod tests;
