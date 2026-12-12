//! The query plan viewer: a console's Explain / Explain Analyze result,
//! shown in its result tab of the Database Output panel (the panel switches
//! between the rows and the plan, see `bottom_panel`).
//!
//! - A summary bar: which EXPLAIN, planning / execution time (or the total
//!   cost), whether it was rolled back, non-default planner settings; Tree /
//!   Text, Copy (the text plan) and Copy JSON (the server's JSON, for other
//!   plan visualisers).
//! - **Tree**: one row per plan node (`uniform_list`, so big plans stay
//!   cheap), indented with guides, foldable (chevron, ← →), coloured by its
//!   own share of the time (of the cost without ANALYZE): ≥ 50 % red, ≥ 20 %
//!   amber, ≥ 5 % a faint amber ([`Heat`]). Columns: own time and share, rows
//!   (actual against estimated, flagged when 10× off), loops, cost. The most
//!   expensive node starts selected; ↑ ↓ move, Enter folds.
//! - **Details** of the selected node on the right: the measurements and
//!   every other property the server gave (Filter, Hash Cond, Output, …).
//! - **Text**: the plan as psql prints it (`Plan::to_text`).
//!
//! The parsing and numbers are boa-core's (`boa_core::explain`).

use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use boa_core::explain::{Explained, Heat, Plan, PlanNode, fmt_count, fmt_ms, fmt_rows};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, EntityId, FocusHandle, Focusable, FontWeight, Hsla,
    ListHorizontalSizingBehavior, SharedString, UniformListScrollHandle, Window, div, px,
    uniform_list,
};
use gpui_component::Icon;
use gpui_component::scroll::Scrollbar;

use super::chrome::IconName;
use super::selectable::copy_text;
use crate::actions::{Confirm, PlanFold, PlanUnfold, SelectNext, SelectPrevious};
use crate::theme::{self, ActivePalette as _, Palette};

/// Key context of the tree (↑ ↓ Enter ← →).
pub const CONTEXT: &str = "PlanView";

/// Row height of the tree and the text.
const ROW_HEIGHT: f32 = 24.;
/// Indent per level.
const INDENT: f32 = 16.;
/// Width of the details pane.
const DETAILS_WIDTH: f32 = 320.;
/// A row estimate this many times off is flagged.
const MISESTIMATE: f64 = 10.;

/// Tree or psql text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Tree,
    Text,
}

/// The viewer (one per Database Output panel; fed the shown console's plan).
pub struct PlanView {
    explained: Option<Arc<Explained>>,
    /// (console, run) of the plan shown.
    shown: Option<(EntityId, u64)>,
    collapsed: HashSet<usize>,
    selected: usize,
    mode: Mode,
    /// Node ids in tree order, minus folded subtrees.
    visible: Vec<usize>,
    text_lines: Vec<SharedString>,
    tree_scroll: UniformListScrollHandle,
    text_scroll: UniformListScrollHandle,
    focus_handle: FocusHandle,
}

impl std::fmt::Debug for PlanView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlanView")
            .field("shown", &self.shown)
            .field("selected", &self.selected)
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

impl PlanView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            explained: None,
            shown: None,
            collapsed: HashSet::new(),
            selected: 0,
            mode: Mode::Tree,
            visible: Vec::new(),
            text_lines: Vec::new(),
            tree_scroll: UniformListScrollHandle::new(),
            text_scroll: UniformListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
        }
    }

    /// Shows `explained` (run `key` = (console, run)); a new plan starts
    /// unfolded with its most expensive node selected.
    pub fn set_plan(
        &mut self,
        key: (EntityId, u64),
        explained: Arc<Explained>,
        cx: &mut Context<Self>,
    ) {
        if self.shown == Some(key) {
            return;
        }
        self.shown = Some(key);
        self.collapsed.clear();
        self.selected = explained.plan.hottest();
        self.text_lines = explained
            .plan
            .to_text()
            .lines()
            .map(|l| SharedString::from(l.to_owned()))
            .collect();
        self.explained = Some(explained);
        self.refresh_visible();
        self.tree_scroll
            .scroll_to_item(self.row_of(self.selected), gpui::ScrollStrategy::Center);
        cx.notify();
    }

    /// (console, run) of the plan shown.
    pub fn shown(&self) -> Option<(EntityId, u64)> {
        self.shown
    }

    pub fn explained(&self) -> Option<&Arc<Explained>> {
        self.explained.as_ref()
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Node ids listed, in order.
    pub fn visible(&self) -> &[usize] {
        &self.visible
    }

    fn plan(&self) -> Option<&Plan> {
        self.explained.as_ref().map(|e| &e.plan)
    }

    fn refresh_visible(&mut self) {
        self.visible = self
            .plan()
            .map(|p| p.visible(&self.collapsed))
            .unwrap_or_default();
    }

    fn row_of(&self, id: usize) -> usize {
        self.visible.iter().position(|&v| v == id).unwrap_or(0)
    }

    pub fn set_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            cx.notify();
        }
    }

    pub fn select(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.plan().is_some_and(|p| id < p.nodes.len()) && self.selected != id {
            self.selected = id;
            self.tree_scroll
                .scroll_to_item(self.row_of(id), gpui::ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    /// Folds or unfolds node `id`'s children; the selection moves out of a
    /// folded subtree.
    pub fn toggle(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some(plan) = self.plan() else {
            return;
        };
        if plan.nodes.get(id).is_none_or(|n| n.children.is_empty()) {
            return;
        }
        if !self.collapsed.remove(&id) {
            self.collapsed.insert(id);
        }
        self.refresh_visible();
        if !self.visible.contains(&self.selected) {
            self.selected = id;
        }
        cx.notify();
    }

    /// ↑ / ↓ (`step` −1 / 1).
    pub fn move_selection(&mut self, step: isize, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        let row = self.row_of(self.selected) as isize + step;
        let row = row.clamp(0, self.visible.len() as isize - 1) as usize;
        let id = self.visible[row];
        self.select(id, cx);
    }

    fn fold(&mut self, cx: &mut Context<Self>) {
        let Some(node) = self.plan().and_then(|p| p.nodes.get(self.selected)) else {
            return;
        };
        let (id, parent) = (node.id, node.parent);
        if !node.children.is_empty() && !self.collapsed.contains(&id) {
            self.toggle(id, cx);
        } else if let Some(parent) = parent {
            self.select(parent, cx);
        }
    }

    fn unfold(&mut self, cx: &mut Context<Self>) {
        let Some(node) = self.plan().and_then(|p| p.nodes.get(self.selected)) else {
            return;
        };
        let (id, first) = (node.id, node.children.first().copied());
        if self.collapsed.contains(&id) {
            self.toggle(id, cx);
        } else if let Some(first) = first {
            self.select(first, cx);
        }
    }

    /// The text plan (psql's layout) to the clipboard.
    pub fn copy_text(&self, cx: &mut App) {
        if let Some(plan) = self.plan() {
            copy_text(plan.to_text(), "Plan copied", cx);
        }
    }

    /// The server's JSON plan to the clipboard.
    pub fn copy_json(&self, cx: &mut App) {
        if let Some(e) = &self.explained {
            copy_text(e.json.clone(), "JSON plan copied", cx);
        }
    }

    // ── Rendering ──────────────────────────────────────────────────────────

    fn heat_color(p: &Palette, heat: Heat) -> Option<Hsla> {
        match heat {
            Heat::Hottest => Some(p.destructive),
            Heat::Hot | Heat::Warm => Some(p.status_wait),
            Heat::Cool => None,
        }
    }

    fn row_bg(p: &Palette, heat: Heat) -> Option<Hsla> {
        match heat {
            Heat::Hottest => Some(p.destructive.opacity(0.16)),
            Heat::Hot => Some(p.status_wait.opacity(0.16)),
            Heat::Warm => Some(p.status_wait.opacity(0.07)),
            Heat::Cool => None,
        }
    }

    fn summary(&self, e: &Explained, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let plan = &e.plan;
        let mut facts: Vec<String> = Vec::new();
        if let Some(ms) = plan.planning_ms {
            facts.push(format!("Planning {}", fmt_ms(ms)));
        }
        if let Some(ms) = plan.execution_ms {
            facts.push(format!("Execution {}", fmt_ms(ms)));
        }
        if !plan.analyzed {
            facts.push(format!("Total cost {:.2}", plan.root().total_cost));
            facts.push(format!("Est. {} rows", fmt_count(plan.root().plan_rows)));
        }
        let n = plan.nodes.len();
        facts.push(format!("{n} node{}", if n == 1 { "" } else { "s" }));
        let settings = (!plan.settings.is_empty()).then(|| {
            let list: Vec<String> = plan
                .settings
                .iter()
                .map(|(k, v)| format!("{k} = {v}"))
                .collect();
            (
                format!(
                    "{} setting{}",
                    plan.settings.len(),
                    if plan.settings.len() == 1 { "" } else { "s" }
                ),
                list.join("\n"),
            )
        });
        let badge = |id: &'static str, label: String, color: Hsla| {
            div()
                .id(id)
                .flex_none()
                .px(px(6.))
                .rounded(theme::radius::SM)
                .bg(color.opacity(0.14))
                .text_color(color)
                .text_size(theme::text::XS)
                .child(label)
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(32.))
            .px(px(12.))
            .border_b_1()
            .border_color(p.border_subtle)
            .text_size(theme::text::XS)
            .text_color(p.quiet)
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .text_color(p.body)
                    .font_weight(FontWeight::MEDIUM)
                    .child(Icon::new(IconName::ListTree).size(px(14.)))
                    .child(e.mode.title()),
            )
            .child(div().truncate().min_w_0().child(facts.join(" · ")))
            .when(e.rolled_back, |d| {
                d.child(
                    badge("plan-rolled-back", "Rolled back".into(), p.status_ok).tooltip(
                        super::chrome::tooltip(
                            "Explain Analyze ran the statement in a transaction that was \
                             rolled back: its changes were undone",
                        ),
                    ),
                )
            })
            .when_some(settings, |d, (label, list)| {
                d.child(
                    badge("plan-settings", label, p.link).tooltip(super::chrome::tooltip(format!(
                        "Planner settings that differ from the defaults:\n{list}"
                    ))),
                )
            })
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_none()
                    .p(px(2.))
                    .rounded(theme::radius::MD)
                    .border_1()
                    .border_color(p.border)
                    .child(
                        Self::button("plan-mode-tree", "Tree", self.mode == Mode::Tree, p)
                            .h(px(20.))
                            .on_click(cx.listener(|this, _, _, cx| this.set_mode(Mode::Tree, cx))),
                    )
                    .child(
                        Self::button("plan-mode-text", "Text", self.mode == Mode::Text, p)
                            .h(px(20.))
                            .on_click(cx.listener(|this, _, _, cx| this.set_mode(Mode::Text, cx))),
                    ),
            )
            .child(
                Self::button(
                    "plan-copy",
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(Icon::new(IconName::Copy).size(px(14.)))
                        .child("Copy"),
                    false,
                    p,
                )
                .tooltip(super::chrome::tooltip("Copy the text plan"))
                .on_click(cx.listener(|this, _, _, cx| this.copy_text(cx))),
            )
            .child(
                Self::button("plan-copy-json", "Copy JSON", false, p)
                    .tooltip(super::chrome::tooltip(
                        "Copy the server's JSON plan (for other plan visualisers)",
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.copy_json(cx))),
            )
            .into_any_element()
    }

    fn button(
        id: &'static str,
        label: impl IntoElement,
        selected: bool,
        p: &Palette,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .h(px(24.))
            .px(px(8.))
            .rounded(theme::radius::SM)
            .text_size(theme::text::XS)
            .text_color(if selected { p.body } else { p.quiet })
            .when(selected, |d| d.bg(p.hover_strong))
            .hover(|s| s.bg(p.hover).text_color(p.soft))
            .cursor_pointer()
            .child(label)
    }

    /// The column titles over the tree.
    fn columns_header(analyzed: bool, p: &Palette) -> AnyElement {
        let col = |w: f32, label: &'static str| {
            div()
                .flex_none()
                .w(px(w))
                .text_right()
                .pr(px(8.))
                .child(label)
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .h(px(22.))
            .pl(px(12.))
            .pr(px(4.))
            .border_b_1()
            .border_color(p.border_subtle)
            .text_size(theme::text::XXS)
            .text_color(p.dim)
            .child(div().flex_1().child("Node"))
            .when(analyzed, |d| {
                d.child(col(132., "Own time"))
                    .child(col(150., "Rows (est.)"))
                    .child(col(56., "Loops"))
            })
            .when(!analyzed, |d| {
                d.child(col(132., "Own cost")).child(col(150., "Est. rows"))
            })
            .child(col(84., "Cost"))
            .into_any_element()
    }

    fn render_row(&self, row: usize, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(plan) = self.plan() else {
            return div().into_any_element();
        };
        let id = self.visible[row];
        let node = &plan.nodes[id];
        let heat = plan.heat(id);
        let share = plan.share(id);
        let selected = id == self.selected;
        let folded = self.collapsed.contains(&id);
        let mut line = div()
            .id(("plan-row", id))
            .relative()
            .w_full()
            .flex()
            .items_center()
            .h(px(ROW_HEIGHT))
            .pl(px(12. + node.depth as f32 * INDENT))
            .pr(px(4.))
            .cursor_pointer()
            .when_some(Self::row_bg(p, heat), |d, bg| d.bg(bg))
            .when(selected, |d| d.bg(p.selection))
            .when(!selected, |d| d.hover(|s| s.bg(p.hover)))
            .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                window.focus(&this.focus_handle, cx);
                if e.click_count() >= 2 {
                    this.toggle(id, cx);
                } else {
                    this.select(id, cx);
                }
            }));
        // Guides for the enclosing levels.
        for level in 0..node.depth {
            line = line.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(12. + level as f32 * INDENT + 6.))
                    .w(px(1.))
                    .bg(p.border_subtle),
            );
        }
        let chevron = if node.children.is_empty() {
            div().flex_none().w(px(16.)).into_any_element()
        } else {
            div()
                .id(("plan-fold", id))
                .flex_none()
                .w(px(16.))
                .text_color(p.dim)
                .hover(|s| s.text_color(p.body))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle(id, cx);
                }))
                .child(
                    Icon::new(if folded {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    })
                    .size(px(14.)),
                )
                .into_any_element()
        };
        let target = node.title[node.operation.len().min(node.title.len())..].to_owned();
        let title = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .overflow_hidden()
            .whitespace_nowrap()
            .children(node.subplan.clone().map(|s| {
                div()
                    .flex_none()
                    .px(px(4.))
                    .rounded(theme::radius::SM)
                    .bg(p.muted)
                    .text_size(theme::text::XXS)
                    .text_color(p.quiet)
                    .child(s)
            }))
            .child(
                div()
                    .flex_none()
                    .text_color(p.body)
                    .font_weight(FontWeight::MEDIUM)
                    .child(node.operation.clone()),
            )
            .child(div().truncate().text_color(p.quiet).child(target));
        let mono = |w: f32| {
            div()
                .flex_none()
                .w(px(w))
                .pr(px(8.))
                .flex()
                .justify_end()
                .items_center()
                .gap(px(6.))
                .font_family(theme::MONO_FONT)
                .text_size(theme::text::XS)
                .whitespace_nowrap()
        };
        let bar = |share: f64| {
            let color = Self::heat_color(p, Heat::of(share)).unwrap_or(p.quiet);
            div()
                .flex_none()
                .w(px(36.))
                .h(px(4.))
                .rounded(px(2.))
                .bg(p.border_subtle)
                .child(
                    div()
                        .h_full()
                        .rounded(px(2.))
                        .w(px((36. * share as f32).max(if share > 0. {
                            1.
                        } else {
                            0.
                        })))
                        .bg(color),
                )
        };
        let pct = format_share(share);
        let own = if plan.analyzed {
            mono(132.)
                .child(bar(share))
                .child(
                    div()
                        .text_color(p.body)
                        .child(node.self_ms.map(fmt_ms).unwrap_or_default()),
                )
                .child(div().w(px(32.)).text_right().text_color(p.dim).child(pct))
        } else {
            mono(132.)
                .child(bar(share))
                .child(
                    div()
                        .text_color(p.body)
                        .child(format!("{:.2}", node.self_cost)),
                )
                .child(div().w(px(32.)).text_right().text_color(p.dim).child(pct))
        };
        let rows = if plan.analyzed {
            match (node.actual, node.misestimate()) {
                (Some(a), Some((factor, under))) => {
                    let off = factor >= MISESTIMATE;
                    mono(150.)
                        .when(off, |d| {
                            d.child(
                                div()
                                    .id(("plan-misestimate", id))
                                    .text_color(p.status_wait)
                                    .tooltip(super::chrome::tooltip(misestimate_text(
                                        factor, under,
                                    )))
                                    .child(Icon::new(IconName::TriangleAlert).size(px(12.))),
                            )
                        })
                        .child(div().text_color(p.body).child(fmt_count(a.rows)))
                        .child(
                            div()
                                .text_color(p.dim)
                                .child(format!("({})", fmt_count(node.plan_rows))),
                        )
                }
                _ => mono(150.).text_color(p.dim).child("never executed"),
            }
        } else {
            mono(150.)
                .text_color(p.body)
                .child(fmt_count(node.plan_rows))
        };
        let loops = node
            .actual
            .map(|a| fmt_count(a.loops))
            .unwrap_or_else(|| "–".into());
        line.child(chevron)
            .child(title)
            .child(own)
            .child(rows)
            .when(plan.analyzed, |d| {
                d.child(mono(56.).text_color(p.quiet).child(loops))
            })
            .child(
                mono(84.)
                    .text_color(p.quiet)
                    .child(format!("{:.2}", node.total_cost)),
            )
            .into_any_element()
    }

    fn render_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = cx.palette().clone();
        range
            .filter(|&ix| ix < self.visible.len())
            .map(|ix| self.render_row(ix, &p, cx))
            .collect()
    }

    fn render_text_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = cx.palette().clone();
        range
            .filter_map(|ix| self.text_lines.get(ix).cloned())
            .map(|line| {
                div()
                    .h(px(20.))
                    .whitespace_nowrap()
                    .text_color(p.body)
                    .child(line)
                    .into_any_element()
            })
            .collect()
    }

    fn details(&self, plan: &Plan, node: &PlanNode, p: &Palette) -> AnyElement {
        let rows = detail_rows(plan, node);
        let section = |label: &'static str| {
            div()
                .pt(px(10.))
                .pb(px(4.))
                .text_size(theme::text::XXS)
                .font_weight(FontWeight::MEDIUM)
                .text_color(p.dim)
                .child(label)
        };
        let pair = |k: String, v: String| {
            div()
                .flex()
                .gap(px(8.))
                .py(px(2.))
                .child(div().flex_none().w(px(104.)).text_color(p.quiet).child(k))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(theme::MONO_FONT)
                        .text_color(p.body)
                        .child(v),
                )
        };
        div()
            .id("plan-details")
            .flex_none()
            .w(px(DETAILS_WIDTH))
            .h_full()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(p.border)
            .px(px(12.))
            .py(px(10.))
            .text_size(theme::text::XS)
            .child(
                div()
                    .text_size(theme::text::SM)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.body)
                    .child(node.title.clone()),
            )
            .children(
                node.subplan
                    .clone()
                    .or_else(|| node.parent_relationship.clone())
                    .map(|r| div().text_color(p.dim).child(r)),
            )
            .child(section("MEASURED"))
            .children(rows.measures.into_iter().map(|(k, v)| pair(k, v)))
            .when(!rows.properties.is_empty(), |d| {
                d.child(section("DETAILS"))
                    .children(rows.properties.into_iter().map(|(k, v)| pair(k, v)))
            })
            .into_any_element()
    }
}

/// `49%`, `<1%`, or nothing for 0.
pub fn format_share(share: f64) -> String {
    if share <= 0. {
        String::new()
    } else if share < 0.01 {
        "<1%".into()
    } else {
        format!("{:.0}%", share * 100.)
    }
}

/// The tooltip of a flagged row estimate.
pub fn misestimate_text(factor: f64, under: bool) -> String {
    format!(
        "The planner expected {:.0}× {} rows than it got",
        factor,
        if under { "fewer" } else { "more" }
    )
}

/// What the details pane lists for a node.
#[derive(Debug, Default, PartialEq)]
pub struct DetailRows {
    pub measures: Vec<(String, String)>,
    pub properties: Vec<(String, String)>,
}

/// The details pane's rows: the measurements (time, rows, cost, buffers,
/// target), then the server's other properties.
pub fn detail_rows(plan: &Plan, node: &PlanNode) -> DetailRows {
    let mut m: Vec<(String, String)> = Vec::new();
    let share = format_share(plan.share(node.id));
    let share = if share.is_empty() {
        String::new()
    } else {
        format!(" ({share})")
    };
    if let Some(a) = node.actual {
        m.push((
            "Own time".into(),
            format!("{}{share}", fmt_ms(node.self_ms.unwrap_or(0.))),
        ));
        let loops = if a.loops == 1. {
            String::new()
        } else {
            format!(" × {} loops", fmt_count(a.loops))
        };
        m.push((
            "Time".into(),
            format!("{:.3} … {:.3} ms{loops}", a.startup_ms, a.total_ms),
        ));
        let off = match node.misestimate() {
            Some((f, under)) if f >= 1.5 => {
                format!(" ({f:.1}× too {})", if under { "few" } else { "many" })
            }
            _ => String::new(),
        };
        m.push((
            "Rows".into(),
            format!(
                "{} actual, {} estimated{off}",
                fmt_count(a.rows),
                fmt_count(node.plan_rows)
            ),
        ));
    } else {
        if node.never_executed {
            m.push(("Time".into(), "never executed".into()));
        }
        m.push(("Est. rows".into(), fmt_count(node.plan_rows)));
    }
    m.push((
        "Cost".into(),
        format!(
            "{:.2} … {:.2} (own {:.2}{})",
            node.startup_cost,
            node.total_cost,
            node.self_cost,
            if plan.analyzed { String::new() } else { share }
        ),
    ));
    m.push((
        "Width".into(),
        format!("{} bytes", fmt_rows(node.plan_width)),
    ));
    if let Some(b) = node.buffers.text() {
        m.push(("Buffers".into(), b));
    }
    if let Some(r) = &node.relation {
        m.push(("Relation".into(), r.clone()));
    }
    if let Some(ix) = &node.index {
        m.push(("Index".into(), ix.clone()));
    }
    if node.alias.is_some() && node.alias != node.relation {
        m.push(("Alias".into(), node.alias.clone().unwrap_or_default()));
    }
    DetailRows {
        measures: m,
        properties: node.details.clone(),
    }
}

impl Focusable for PlanView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PlanView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let Some(e) = self.explained.clone() else {
            return div().size_full().into_any_element();
        };
        let summary = self.summary(&e, &p, cx);
        let body = match self.mode {
            Mode::Tree => {
                let plan = &e.plan;
                let node = &plan.nodes[self.selected.min(plan.nodes.len() - 1)];
                let list = uniform_list(
                    "plan-rows",
                    self.visible.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| this.render_rows(range, cx)),
                )
                .track_scroll(&self.tree_scroll)
                .size_full();
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(Self::columns_header(plan.analyzed, &p))
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .relative()
                                    .text_size(theme::text::SM)
                                    .child(list)
                                    .child(
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .child(Scrollbar::new(&self.tree_scroll)),
                                    ),
                            ),
                    )
                    .child(self.details(plan, node, &p))
                    .into_any_element()
            }
            Mode::Text => {
                let widest = (0..self.text_lines.len()).max_by_key(|&i| self.text_lines[i].len());
                let list = uniform_list(
                    "plan-text",
                    self.text_lines.len(),
                    cx.processor(|this, range: Range<usize>, _, cx| {
                        this.render_text_rows(range, cx)
                    }),
                )
                .track_scroll(&self.text_scroll)
                .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
                .with_width_from_item(widest)
                .size_full();
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .px(px(12.))
                    .py(px(8.))
                    .font_family(theme::MONO_FONT)
                    .text_size(theme::text::XS)
                    .line_height(px(20.))
                    .child(list)
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .child(Scrollbar::new(&self.text_scroll)),
                    )
                    .into_any_element()
            }
        };
        div()
            .id("plan-view")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &SelectPrevious, _, cx| this.move_selection(-1, cx)))
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_selection(1, cx)))
            .on_action(cx.listener(|this, _: &Confirm, _, cx| {
                let id = this.selected;
                this.toggle(id, cx);
            }))
            .on_action(cx.listener(|this, _: &PlanFold, _, cx| this.fold(cx)))
            .on_action(cx.listener(|this, _: &PlanUnfold, _, cx| this.unfold(cx)))
            .size_full()
            .flex()
            .flex_col()
            .font_family(theme::UI_FONT)
            .child(summary)
            .child(body)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests;
