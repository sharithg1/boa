//! Name navigation in a SQL console, from `boa_core::sql::resolve` (the
//! completion's scope, so the editor and the warnings agree):
//!
//! - **Go to Declaration** (⌘B, ⌘-click): an alias, CTE or output column
//!   jumps to (selects) its declaration; a table, view, column or schema
//!   emits [`SqlEditorEvent::Reveal`], which the workspace turns into
//!   revealing it in the Database Explorer and opening the table. ⌘-hover
//!   underlines what ⌘-click would follow (gpui-component's definition
//!   provider).
//! - **Hover**: a column shows its type (and constraints) and its table, a
//!   table its kind and size ([`describe`]); a warning shows its message.
//! - **Unresolved names**: tables and columns the loaded catalog doesn't
//!   have get a warning squiggle (a text decoration) and their message on
//!   hover, a moment after typing stops. Only where the
//!   catalog is loaded; never in Redis. (Not the editor's diagnostics: the
//!   highlight theme paints their underline transparent.)
//! - **Usages**: the other occurrences of the name under the caret, in its
//!   statement, are filled.
//! - **Rename** (⇧F6) of an alias / CTE / output column: a cursor on each
//!   occurrence (typing renames them all).

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use boa_core::sql::{
    Definition, ResolveOptions, Target, definition_at, describe, rename_ranges, unresolved,
    usages_at,
};
use gpui::{
    App, Context, Focusable as _, HighlightStyle, Task, UnderlineStyle, WeakEntity, Window, px,
};
use gpui_component::input::{
    DefinitionProvider, HoverProvider, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle, Rope, RopeExt as _, ShowDocumentHandler, TextDecoration,
    TextDecorationCollection,
};

use super::{SqlEditor, SqlEditorEvent};
use crate::theme::Palette;

/// How long after the last edit the warnings are recomputed.
pub const WARN_DELAY: Duration = Duration::from_millis(300);

/// The `target_uri` of a ⌘-click on a catalog object (handled by
/// [`show_document`]); local targets jump within the text.
const OBJECT_URI: &str = "boa:object";
const LOCAL_URI: &str = "boa:local";

/// The navigation state of an editor.
#[derive(Default)]
pub(super) struct Nav {
    usages: Option<RangeDecorationCollection>,
    /// What the usages were computed for (text, caret).
    usages_for: Option<(gpui::SharedString, usize)>,
    usage_ranges: Vec<Range<usize>>,
    /// The warnings shown (byte ranges, messages), also read by the hover
    /// provider; emptied by an edit until they are recomputed.
    problems: SharedProblems,
    squiggles: Option<TextDecorationCollection>,
    warn_task: Option<Task<()>>,
    /// The catalog object the last ⌘-hover resolved to (⌘-click opens it).
    hovered: Rc<RefCell<Option<Target>>>,
}

/// The warnings (byte range, message), shared with the hover provider.
type SharedProblems = Rc<RefCell<Vec<(Range<usize>, String)>>>;

/// The hover card: a warning's message, else what the name under the mouse
/// is (a column's type, a table's size).
struct Hover {
    editor: WeakEntity<SqlEditor>,
    problems: SharedProblems,
}

impl HoverProvider for Hover {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<lsp_types::Hover>>> {
        let warning = self
            .problems
            .borrow()
            .iter()
            .find(|(r, _)| r.start <= offset && offset < r.end)
            .map(|(r, message)| (r.clone(), message.clone()));
        // As in `Provider`: only the SqlEditor's own fields are read.
        let card = warning.or_else(|| {
            let editor = self.editor.upgrade()?;
            let editor = editor.read(cx);
            let def = editor.definition_in(&text.to_string(), offset)?;
            Some((def.origin, describe(&def.target, &editor.schemas)?))
        });
        Task::ready(Ok(card.map(|(range, value)| lsp_types::Hover {
            contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value,
            }),
            range: Some(lsp_range(text, range)),
        })))
    }
}

/// ⌘-hover / ⌘-click: what the name under the mouse refers to.
struct Provider {
    editor: WeakEntity<SqlEditor>,
    hovered: Rc<RefCell<Option<Target>>>,
}

impl DefinitionProvider for Provider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Vec<lsp_types::LocationLink>>> {
        // The editor state is being updated (the mouse is over it): only
        // the SqlEditor's own fields are read here.
        let sql = text.to_string();
        let def = self
            .editor
            .upgrade()
            .and_then(|e| e.read(cx).definition_in(&sql, offset));
        let Some(def) = def else {
            return Task::ready(Ok(Vec::new()));
        };
        let origin = lsp_range(text, def.origin.clone());
        let (uri, target) = match &def.target {
            Target::Local { range, .. } => (LOCAL_URI, lsp_range(text, range.clone())),
            other => {
                *self.hovered.borrow_mut() = Some(other.clone());
                (OBJECT_URI, origin)
            }
        };
        let Ok(uri) = uri.parse() else {
            return Task::ready(Ok(Vec::new()));
        };
        Task::ready(Ok(vec![lsp_types::LocationLink {
            origin_selection_range: Some(origin),
            target_uri: uri,
            target_range: target,
            target_selection_range: target,
        }]))
    }
}

/// ⌘-click on a catalog object: reveal it (a local one falls through to the
/// editor's jump within the text).
fn show_document(
    editor: WeakEntity<SqlEditor>,
    hovered: Rc<RefCell<Option<Target>>>,
) -> ShowDocumentHandler {
    Rc::new(move |params, _, cx| {
        if params.uri.as_str() != OBJECT_URI {
            return false;
        }
        let Some(target) = hovered.borrow().clone() else {
            return true;
        };
        let editor = editor.clone();
        // After the editor state's update (the click) has finished.
        cx.defer(move |cx| {
            if let Some(editor) = editor.upgrade() {
                editor.update(cx, |_, cx| cx.emit(SqlEditorEvent::Reveal(target)));
            }
        });
        true
    })
}

fn lsp_range(text: &Rope, range: Range<usize>) -> lsp_types::Range {
    lsp_types::Range {
        start: text.offset_to_position(range.start),
        end: text.offset_to_position(range.end),
    }
}

fn usage_fill(p: &Palette) -> gpui::Hsla {
    p.ring.opacity(0.22)
}

impl SqlEditor {
    /// Sets the editor up for ⌘-hover / ⌘-click (once, when it is built).
    pub(super) fn install_nav(&mut self, cx: &mut Context<Self>) {
        let editor = cx.entity().downgrade();
        let hovered = self.nav.hovered.clone();
        let problems = self.nav.problems.clone();
        let (usages, squiggles) = self.state.update(cx, |state, cx| {
            let lsp = state.lsp_mut();
            lsp.definition_provider = Some(Rc::new(Provider {
                editor: editor.clone(),
                hovered: hovered.clone(),
            }));
            lsp.hover_provider = Some(Rc::new(Hover {
                editor: editor.clone(),
                problems,
            }));
            lsp.show_document = Some(show_document(editor, hovered));
            (
                state.create_range_decorations_collection(Vec::new(), cx),
                state.create_decorations_collection(Vec::new(), cx),
            )
        });
        self.nav.usages = Some(usages);
        self.nav.squiggles = Some(squiggles);
    }

    /// How names resolve. `warnings`: as the server will (a Snowflake
    /// session's schema isn't known here, so unqualified names aren't
    /// judged there); else as completion ranks them.
    pub(super) fn resolve_options(&self, warnings: bool) -> ResolveOptions {
        let dialect = self.dialect;
        if warnings && dialect.is_snowflake() {
            return ResolveOptions {
                default_schema: None,
                search_path: Vec::new(),
                dialect,
            };
        }
        ResolveOptions {
            default_schema: self.default_schema().map(str::to_owned),
            search_path: vec![dialect.fold("public")],
            dialect,
        }
    }

    /// What the name at byte `pos` of `sql` refers to (None in Redis).
    pub fn definition_in(&self, sql: &str, pos: usize) -> Option<Definition> {
        if self.redis {
            return None;
        }
        definition_at(sql, pos, &self.schemas, &self.resolve_options(false))
    }

    /// ⌘B: jumps to the declaration of the name under the caret (selecting
    /// it), or emits [`SqlEditorEvent::Reveal`] for a catalog object.
    /// Returns whether the caret was on something known.
    pub fn go_to_declaration(&mut self, cx: &mut Context<Self>) -> bool {
        let (text, caret) = {
            let state = self.state.read(cx);
            (state.value(), state.cursor())
        };
        let Some(def) = self.definition_in(&text, caret) else {
            return false;
        };
        match def.target {
            Target::Local { range, .. } => {
                self.state
                    .update(cx, |s, cx| s.set_selected_range(range, cx));
            }
            target => cx.emit(SqlEditorEvent::Reveal(target)),
        }
        true
    }

    /// ⇧F6: a cursor on every occurrence of the alias / CTE / output column
    /// under the caret, each selecting the name. False when it isn't one.
    pub fn rename_local(&mut self, cx: &mut Context<Self>) -> bool {
        if self.redis {
            return false;
        }
        let (text, caret) = {
            let state = self.state.read(cx);
            (state.value(), state.cursor())
        };
        let Some(ranges) = rename_ranges(&text, caret, &self.schemas, &self.resolve_options(false))
        else {
            return false;
        };
        let Some(primary) = ranges
            .iter()
            .position(|r| r.start <= caret && caret <= r.end)
        else {
            return false;
        };
        self.state.update(cx, |s, cx| {
            let others: Vec<_> = ranges
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != primary)
                .map(|(_, r)| r.clone())
                .collect();
            // The caret's occurrence last: the view stays on it.
            match others.first() {
                Some(first) => {
                    s.set_selected_range(first.clone(), cx);
                    for r in &others[1..] {
                        s.add_selection(r.clone(), cx);
                    }
                    s.add_selection(ranges[primary].clone(), cx);
                }
                None => s.set_selected_range(ranges[primary].clone(), cx),
            }
        });
        true
    }

    /// The warnings shown: (byte range, message).
    pub fn problems(&self) -> Vec<(Range<usize>, String)> {
        self.nav.problems.borrow().clone()
    }

    /// The text changed: the warnings' ranges are stale until recomputed
    /// (the squiggles move with the text meanwhile).
    pub(super) fn warnings_edited(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.nav.problems.borrow_mut().clear();
        self.schedule_warnings(window, cx);
    }

    /// The highlighted usages of the name under the caret.
    pub fn usages(&self) -> &[Range<usize>] {
        &self.nav.usage_ranges
    }

    /// Recomputes the warnings [`WARN_DELAY`] after the last call.
    pub(super) fn schedule_warnings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.nav.warn_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(WARN_DELAY).await;
            this.update(cx, |this, cx| this.refresh_warnings(cx)).ok();
        }));
    }

    /// Recomputes the warnings now (the catalog or the dialect changed).
    pub fn refresh_warnings(&mut self, cx: &mut Context<Self>) {
        self.nav.warn_task = None;
        let text = self.state.read(cx).value();
        let problems: Vec<(Range<usize>, String)> = if self.redis {
            Vec::new()
        } else {
            unresolved(&text, &self.schemas, &self.resolve_options(true))
                .into_iter()
                .map(|p| (p.range, p.message))
                .collect()
        };
        *self.nav.problems.borrow_mut() = problems;
        self.paint_squiggles(cx);
    }

    fn paint_squiggles(&self, cx: &mut App) {
        let Some(squiggles) = &self.nav.squiggles else {
            return;
        };
        let style = HighlightStyle {
            underline: Some(UnderlineStyle {
                color: Some(self.palette.status_wait),
                thickness: px(1.),
                wavy: true,
            }),
            ..HighlightStyle::default()
        };
        squiggles.set(
            self.nav
                .problems
                .borrow()
                .iter()
                .map(|(range, _)| TextDecoration::new(range.clone(), style))
                .collect(),
            cx,
        );
    }

    /// The caret moved or the text changed: fills the other occurrences of
    /// the name under the caret (two or more), while focused.
    pub(super) fn refresh_usages(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (text, selection, focused) = {
            let state = self.state.read(cx);
            (
                state.value(),
                state.selected_range(),
                state.focus_handle(cx).is_focused(window),
            )
        };
        let key = (focused && selection.is_empty() && !self.redis)
            .then(|| (text.clone(), selection.start));
        if key == self.nav.usages_for {
            return;
        }
        let ranges = match &key {
            Some((text, caret)) => {
                usages_at(text, *caret, &self.schemas, &self.resolve_options(false))
            }
            None => Vec::new(),
        };
        self.nav.usages_for = key;
        let ranges = if ranges.len() >= 2 {
            ranges
        } else {
            Vec::new()
        };
        if ranges == self.nav.usage_ranges {
            return;
        }
        self.paint_usages(&ranges, cx);
        self.nav.usage_ranges = ranges;
    }

    fn paint_usages(&self, ranges: &[Range<usize>], cx: &mut App) {
        if let Some(usages) = &self.nav.usages {
            let color = usage_fill(&self.palette);
            usages.set(
                ranges
                    .iter()
                    .map(|r| {
                        RangeDecoration::new(r.clone())
                            .with_style(RangeDecorationStyle::Fill)
                            .with_color(color)
                    })
                    .collect(),
                cx,
            );
        }
    }

    /// A new colour theme: repaints the usages and the squiggles.
    pub(super) fn repaint_nav(&self, cx: &mut App) {
        self.paint_usages(&self.nav.usage_ranges, cx);
        if !self.nav.problems.borrow().is_empty() {
            self.paint_squiggles(cx);
        }
    }
}
