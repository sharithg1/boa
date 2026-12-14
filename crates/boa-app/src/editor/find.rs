//! The console's find / replace bar (DataGrip's ⌘F / ⌘R), floating over
//! the editor's top-right corner. The matching is `boa_core::find`'s; this
//! draws the bar, keeps the matches in step with the text and paints them as
//! editor range decorations (every match filled, the current one framed).
//!
//! - ⌘F opens it with the selection as the query (or focuses it), ⌘R / ⌘⌥F
//!   with the replace field; typing searches as you type, from the caret.
//! - Enter / ⇧Enter and ⌘G / ⌘⇧G (also from the editor) go to the next /
//!   previous match, selecting it in the editor; Tab switches field.
//! - ⌥⌘C / ⌥⌘W / ⌥⌘X toggle match case, whole words and regex.
//! - In the replace field Enter replaces the current match and goes to the
//!   next; ⌘Enter (⌥⌘Enter in either field) replaces all, as one undo step.
//! - Esc (in the bar, or in the editor while it is open) closes it.
//!
//! gpui-component's own search panel is not used: it has neither whole
//! words nor regex, and its matcher can't be given other matches.

use std::ops::Range;

use boa_core::find::{FindOptions, Finder, count_label, match_from};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, EntityInputHandler as _, Focusable as _, FontWeight, Hsla,
    SharedString, Subscription, Window, div, px,
};
use gpui_component::input::{
    Input, InputEvent, InputState, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
};

use super::{SqlEditor, utf16_range};
use crate::theme::{self, ActivePalette as _, Palette};
use crate::views::chrome::{IconName, tooltip};
use crate::views::workspace::tool_button;

/// Key context of the bar (its fields' keys: `SqlFind > Input`).
pub const FIND_CONTEXT: &str = "SqlFind";
/// Key context around the replace field (`SqlReplace > Input`).
pub const REPLACE_CONTEXT: &str = "SqlReplace";
/// Added to the editor pane's context while the bar is open (Esc in the
/// editor closes it: `SqlFindOpen > Input`).
pub const FIND_OPEN_CONTEXT: &str = "SqlFindOpen";

/// The bar's width.
const BAR_WIDTH: f32 = 440.;

/// Which toggle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindToggle {
    Case,
    Word,
    Regex,
}

/// The find bar's state (built on the first ⌘F; kept while closed, so ⌘F
/// again resumes the last query).
pub struct Find {
    pub query: Entity<InputState>,
    pub replacement: Entity<InputState>,
    pub opts: FindOptions,
    /// The replace field shows.
    pub replacing: bool,
    pub open: bool,
    pub matches: Vec<Range<usize>>,
    /// The match the editor selected last (an index into `matches`).
    pub current: Option<usize>,
    /// The regex doesn't compile.
    pub error: Option<String>,
    /// How many Replace All replaced, and the text it left (shown until
    /// the text or the query changes).
    pub replaced: Option<(usize, SharedString)>,
    marks: RangeDecorationCollection,
    current_mark: RangeDecorationCollection,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for Find {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Find")
            .field("opts", &self.opts)
            .field("open", &self.open)
            .field("replacing", &self.replacing)
            .field("matches", &self.matches.len())
            .field("current", &self.current)
            .finish_non_exhaustive()
    }
}

impl Find {
    fn new(editor: &SqlEditor, window: &mut Window, cx: &mut Context<SqlEditor>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
        let replacement = cx.new(|cx| InputState::new(window, cx).placeholder("Replace"));
        let (marks, current_mark) = editor.state.update(cx, |state, cx| {
            (
                state.create_range_decorations_collection(Vec::new(), cx),
                state.create_range_decorations_collection(Vec::new(), cx),
            )
        });
        let subscriptions = vec![cx.subscribe_in(
            &query,
            window,
            |this: &mut SqlEditor, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refresh_find(true, cx);
                }
            },
        )];
        Self {
            query,
            replacement,
            opts: FindOptions::default(),
            replacing: false,
            open: false,
            matches: Vec::new(),
            current: None,
            error: None,
            replaced: None,
            marks,
            current_mark,
            _subscriptions: subscriptions,
        }
    }

    /// "3 of 12", "No results", the regex error, or "Replaced 4".
    pub fn label(&self, cx: &App) -> String {
        if let Some(e) = &self.error {
            return e.clone();
        }
        if let Some((n, _)) = &self.replaced {
            return format!("Replaced {n}");
        }
        if self.query.read(cx).value().is_empty() {
            return String::new();
        }
        count_label(self.matches.len(), self.current)
    }

    fn paint(&self, palette: &Palette, cx: &mut App) {
        let shown = if self.open { &self.matches[..] } else { &[] };
        self.marks.set(
            shown
                .iter()
                .map(|m| {
                    RangeDecoration::new(m.clone())
                        .with_style(RangeDecorationStyle::Fill)
                        .with_color(match_fill(palette))
                })
                .collect(),
            cx,
        );
        let current = self
            .current
            .filter(|_| self.open)
            .and_then(|i| shown.get(i))
            .map(|m| {
                RangeDecoration::new(m.clone())
                    .with_style(RangeDecorationStyle::Frame)
                    .with_color(palette.status_wait)
            });
        self.current_mark.set(current.into_iter().collect(), cx);
    }
}

fn match_fill(p: &Palette) -> Hsla {
    p.status_wait.opacity(0.3)
}

impl SqlEditor {
    /// The find bar, once opened.
    pub fn find(&self) -> Option<&Find> {
        self.find.as_ref()
    }

    /// Whether the find bar shows.
    pub fn find_open(&self) -> bool {
        self.find.as_ref().is_some_and(|f| f.open)
    }

    /// ⌘F (`replace` false) / ⌘R: shows the bar with the selection (one
    /// line) as the query, and focuses the query, all of it selected.
    pub fn open_find(&mut self, replace: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            self.find = Some(Find::new(self, window, cx));
        }
        let selected = {
            let state = self.state.read(cx);
            let text = state.value();
            text.get(state.selected_range())
                .filter(|s| !s.is_empty() && !s.contains('\n'))
                .map(str::to_owned)
        };
        self.completion = None;
        self.armed = None;
        let Some(find) = &mut self.find else { return };
        find.open = true;
        find.replacing = replace;
        let query = find.query.clone();
        query.update(cx, |q, cx| {
            if let Some(s) = &selected {
                q.set_value(s.clone(), window, cx);
            }
            q.focus(window, cx);
            q.select_all(window, cx);
        });
        // `set_value` doesn't emit a change.
        self.refresh_find(selected.is_some(), cx);
        cx.notify();
    }

    /// Esc: hides the bar and its marks; the editor gets the focus back
    /// (the current match stays selected).
    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        if !find.open {
            return;
        }
        find.open = false;
        find.paint(&self.palette, cx);
        self.state.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Searches again (the query, the options or the text changed).
    /// `select`: the query changed, so the editor selects the first match
    /// from the caret (searching as you type); otherwise the current match
    /// stays where it was.
    pub(super) fn refresh_find(&mut self, select: bool, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let text = self.state.read(cx).value();
        let query = find.query.read(cx).value();
        let previous = find.current.and_then(|i| find.matches.get(i)).cloned();
        if select || find.replaced.as_ref().is_some_and(|(_, t)| *t != text) {
            find.replaced = None;
        }
        match Finder::new(&query, find.opts) {
            Ok(finder) => {
                find.error = None;
                find.matches = finder.map(|f| f.matches(&text)).unwrap_or_default();
            }
            Err(e) => {
                find.error = Some(e);
                find.matches.clear();
            }
        }
        let selection = self.state.read(cx).selected_range();
        let from = match &previous {
            // Keep the current match (it moved with an edit at most).
            Some(m) if !select => m.start,
            _ => selection.start,
        };
        find.current = match_from(&find.matches, from, false);
        let target = find.current.and_then(|i| find.matches.get(i)).cloned();
        find.paint(&self.palette, cx);
        if select && let Some(m) = target {
            self.state
                .update(cx, |s, cx| s.set_selected_range(m.clone(), cx));
        }
        cx.notify();
    }

    /// ⌘G / Enter (`back` false), ⌘⇧G / ⇧Enter: selects the next match
    /// after the selection (wrapping). From the editor with the bar closed,
    /// the last query's (showing the bar again), or opens the bar.
    pub fn find_step(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let has_query = self
            .find
            .as_ref()
            .is_some_and(|f| !f.query.read(cx).value().is_empty());
        if !has_query {
            self.open_find(false, window, cx);
            return;
        }
        if let Some(find) = &mut self.find
            && !find.open
        {
            find.open = true;
            self.refresh_find(false, cx);
        }
        let selection = self.state.read(cx).selected_range();
        let Some(find) = &mut self.find else { return };
        let from = if back { selection.start } else { selection.end };
        let Some(i) = match_from(&find.matches, from, back) else {
            cx.notify();
            return;
        };
        find.current = Some(i);
        find.replaced = None;
        let m = find.matches[i].clone();
        find.paint(&self.palette, cx);
        self.state.update(cx, |s, cx| s.set_selected_range(m, cx));
        cx.notify();
    }

    /// Enter in the replace field: replaces the current match (when the
    /// editor still has it selected) and selects the next one; otherwise
    /// goes to the next match first.
    pub fn replace_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        let selection = self.state.read(cx).selected_range();
        let current = find
            .current
            .and_then(|i| find.matches.get(i))
            .filter(|m| **m == selection)
            .cloned();
        let Some(m) = current else {
            self.find_step(false, window, cx);
            return;
        };
        let text = self.state.read(cx).value();
        let Ok(Some(finder)) = Finder::new(&find.query.read(cx).value(), find.opts) else {
            return;
        };
        let with = finder.replacement(&text, m.clone(), &find.replacement.read(cx).value());
        let after = m.start + with.len();
        self.state.update(cx, |s, cx| {
            let range = utf16_range(&text, m.clone());
            s.replace_text_in_range(Some(range), &with, window, cx);
            s.set_selected_range(after..after, cx);
        });
        self.refresh_find(false, cx);
        // The next match after the replacement (not inside it).
        let Some(find) = &mut self.find else { return };
        find.current = match_from(&find.matches, after, false);
        let next = find.current.and_then(|i| find.matches.get(i)).cloned();
        find.paint(&self.palette, cx);
        if let Some(next) = next {
            self.state
                .update(cx, |s, cx| s.set_selected_range(next, cx));
        }
        cx.notify();
    }

    /// ⌘Enter in the replace field: replaces every match as one edit (one
    /// undo step).
    pub fn replace_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        let text = self.state.read(cx).value();
        let Ok(Some(finder)) = Finder::new(&find.query.read(cx).value(), find.opts) else {
            return;
        };
        let with = find.replacement.read(cx).value();
        // Every match, not just the ones highlighted (capped).
        let matches = finder.all_matches(&text);
        let count = matches.len();
        let Some((range, new)) = finder.replace_all(&text, &matches, &with) else {
            return;
        };
        let caret = range.start + new.len();
        self.state.update(cx, |s, cx| {
            let utf16 = utf16_range(&text, range.clone());
            s.replace_text_in_range(Some(utf16), &new, window, cx);
            s.set_selected_range(caret..caret, cx);
        });
        let after = self.state.read(cx).value();
        if let Some(find) = &mut self.find {
            find.replaced = Some((count, after));
        }
        self.refresh_find(false, cx);
        cx.notify();
    }

    /// ⌥⌘C / ⌥⌘W / ⌥⌘X, or a click on a toggle.
    pub fn toggle_find(&mut self, which: FindToggle, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let o = &mut find.opts;
        match which {
            FindToggle::Case => o.case_sensitive = !o.case_sensitive,
            FindToggle::Word => o.whole_word = !o.whole_word,
            FindToggle::Regex => o.regex = !o.regex,
        }
        self.refresh_find(true, cx);
    }

    /// The replace field shows or hides (the chevron).
    fn toggle_replacing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        find.replacing = !find.replacing;
        let field = if find.replacing {
            find.replacement.clone()
        } else {
            find.query.clone()
        };
        field.update(cx, |f, cx| f.focus(window, cx));
        cx.notify();
    }

    /// Tab / ⇧Tab in the bar: the other field.
    pub fn switch_find_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &self.find else { return };
        if !find.replacing {
            return;
        }
        let in_query = find.query.read(cx).focus_handle(cx).is_focused(window);
        let field = if in_query {
            find.replacement.clone()
        } else {
            find.query.clone()
        };
        field.update(cx, |f, cx| {
            f.focus(window, cx);
            f.select_all(window, cx);
        });
    }

    /// Repaints the marks in a new colour theme.
    pub(super) fn repaint_find(&self, cx: &mut App) {
        if let Some(find) = &self.find {
            find.paint(&self.palette, cx);
        }
    }

    pub(super) fn render_find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let find = self.find.as_ref().filter(|f| f.open)?;
        let p = cx.palette().clone();
        let has_matches = !find.matches.is_empty();
        let label = find.label(cx);
        let field = |input: &Entity<InputState>, id: &'static str| {
            div()
                .id(id)
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .h(px(24.))
                .px(px(8.))
                .rounded(theme::radius::MD)
                .border_1()
                .border_color(p.input)
                .bg(p.field)
                .child(
                    Input::new(input)
                        .appearance(false)
                        .px_0()
                        .py_0()
                        .h(px(22.))
                        .font_family(theme::MONO_FONT)
                        .text_size(theme::text::XS)
                        .text_color(p.body),
                )
        };
        let toggle = |id: &'static str, text: &'static str, hint: &'static str, on: bool| {
            let which = match id {
                "find-case" => FindToggle::Case,
                "find-word" => FindToggle::Word,
                _ => FindToggle::Regex,
            };
            div()
                .id(id)
                .flex_none()
                .h(px(18.))
                .min_w(px(20.))
                .px(px(3.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme::radius::SM)
                .font_family(theme::MONO_FONT)
                .text_size(theme::text::XXS)
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .tooltip(tooltip(hint))
                .text_color(if on { p.body } else { p.quiet })
                .when(on, |d| d.bg(p.selection).border_1().border_color(p.ring))
                .when(!on, |d| d.hover(|s| s.bg(p.hover_strong)))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_find(which, cx)))
                .child(text)
        };
        let text_button = |id: &'static str, text: &'static str, hint: &'static str| {
            div()
                .id(id)
                .flex_none()
                .h(px(24.))
                .px(px(8.))
                .flex()
                .items_center()
                .rounded(theme::radius::MD)
                .border_1()
                .border_color(p.border)
                .text_size(theme::text::XS)
                .text_color(p.body)
                .tooltip(tooltip(hint))
                .when(has_matches, |d| {
                    d.cursor_pointer().hover(|s| s.bg(p.hover_strong))
                })
                .when(!has_matches, |d| d.opacity(0.4))
                .child(text)
        };
        let error = find.error.is_some();
        let opts = find.opts;
        let query_row = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                tool_button(
                    "find-replace-toggle",
                    if find.replacing {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    },
                    "Toggle Replace (⌘R)",
                    true,
                    None,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_replacing(window, cx))),
            )
            .child(
                field(&find.query, "find-query")
                    .when(error, |d| d.border_color(p.destructive))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .gap(px(2.))
                            .child(toggle(
                                "find-case",
                                "Aa",
                                "Match Case (⌥⌘C)",
                                opts.case_sensitive,
                            ))
                            .child(toggle(
                                "find-word",
                                "W",
                                "Whole Words (⌥⌘W)",
                                opts.whole_word,
                            ))
                            .child(toggle("find-regex", ".*", "Regex (⌥⌘X)", opts.regex)),
                    ),
            )
            .child(
                div()
                    .id("find-count")
                    .flex_none()
                    .w(px(78.))
                    .truncate()
                    .text_size(theme::text::XS)
                    .text_color(if error {
                        p.status_err_text
                    } else if has_matches || find.replaced.is_some() {
                        p.soft
                    } else {
                        p.faint
                    })
                    .when_some(find.error.clone(), |d, e| d.tooltip(tooltip(e)))
                    .child(SharedString::from(label)),
            )
            .child(
                tool_button(
                    "find-prev",
                    IconName::ArrowUp,
                    "Previous Match (⇧⌘G)",
                    has_matches,
                    None,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.find_step(true, window, cx))),
            )
            .child(
                tool_button(
                    "find-next",
                    IconName::ArrowDown,
                    "Next Match (⌘G)",
                    has_matches,
                    None,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.find_step(false, window, cx))),
            )
            .child(
                tool_button("find-close", IconName::Close, "Close (Esc)", true, None, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
            );
        let replace_row = find.replacing.then(|| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                // Under the query field (past the chevron).
                .pl(px(30.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .key_context(REPLACE_CONTEXT)
                        .child(field(&find.replacement, "find-replacement")),
                )
                .child(
                    text_button("find-replace-one", "Replace", "Replace (Enter)").on_click(
                        cx.listener(|this, _, window, cx| this.replace_current(window, cx)),
                    ),
                )
                .child(
                    text_button("find-replace-all", "All", "Replace All (⌘Enter)")
                        .on_click(cx.listener(|this, _, window, cx| this.replace_all(window, cx))),
                )
                // Lines the buttons up with the arrows above.
                .child(div().flex_none().w(px(26.)))
        });
        Some(
            div()
                .id("sql-find")
                .key_context(FIND_CONTEXT)
                .debug_selector(|| "sql-find".to_owned())
                .absolute()
                .top(px(6.))
                .right(px(18.))
                .w(px(BAR_WIDTH))
                .occlude()
                .flex()
                .flex_col()
                .gap(px(4.))
                .p(px(5.))
                .rounded(theme::radius::LG)
                .border_1()
                .border_color(p.border)
                .bg(p.popover)
                .shadow_md()
                .child(query_row)
                .children(replace_row)
                .into_any_element(),
        )
    }
}
