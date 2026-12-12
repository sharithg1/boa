//! The plan viewer on plans captured from `boa_dev` (boa-core's fixtures):
//! what it selects and lists, keys through the real keymap, the details
//! pane's rows. Running Explain from a console is in `views::workspace`'s
//! live tests.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use boa_core::explain::{ExplainMode, Explained, Plan};
use boa_core::tx::TxState;
use gpui::{Entity, EntityId, TestAppContext, VisualTestContext};
use gpui_component::Root;

use super::*;

const ANALYZE_JOIN: &str =
    include_str!("../../../../boa-core/src/explain/fixtures/analyze_join.json");
const PLAIN_JOIN: &str = include_str!("../../../../boa-core/src/explain/fixtures/plain_join.json");
const ANALYZE_SUBPLAN: &str =
    include_str!("../../../../boa-core/src/explain/fixtures/analyze_subplan.json");

fn explained(json: &str, mode: ExplainMode) -> Arc<Explained> {
    Arc::new(Explained {
        mode,
        sql: "select …".into(),
        json: json.to_owned(),
        plan: Plan::parse(json).unwrap(),
        ms: 7,
        tx: TxState::Idle,
        rolled_back: mode == ExplainMode::Analyze,
    })
}

fn open(cx: &mut TestAppContext) -> (Entity<PlanView>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::theme::init(cx);
        crate::keymap::init(cx);
    });
    let slot: Rc<RefCell<Option<Entity<PlanView>>>> = Rc::default();
    let (_, vcx) = cx.add_window_view({
        let slot = slot.clone();
        move |window, cx| {
            let view = cx.new(PlanView::new);
            *slot.borrow_mut() = Some(view.clone());
            Root::new(view, window, cx)
        }
    });
    let view = slot.borrow_mut().take().unwrap();
    (view, vcx)
}

fn draw(vcx: &mut VisualTestContext) {
    vcx.run_until_parked();
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.run_until_parked();
}

fn key(n: u64) -> (EntityId, u64) {
    (EntityId::from(1u64), n)
}

#[gpui::test]
fn selects_the_most_expensive_node_and_moves_with_the_keys(cx: &mut TestAppContext) {
    let (view, vcx) = open(cx);
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.set_plan(key(1), explained(ANALYZE_JOIN, ExplainMode::Analyze), cx)
        })
    });
    draw(vcx);
    // The orders scan: about half the time.
    assert_eq!(vcx.update(|_, cx| view.read(cx).selected()), 4);
    assert_eq!(
        vcx.update(|_, cx| view.read(cx).visible().to_vec()),
        [0, 1, 2, 3, 4, 5, 6]
    );
    vcx.update(|window, cx| {
        let focus = view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    draw(vcx);
    vcx.simulate_keystrokes("down");
    assert_eq!(vcx.update(|_, cx| view.read(cx).selected()), 5);
    vcx.simulate_keystrokes("up up");
    assert_eq!(vcx.update(|_, cx| view.read(cx).selected()), 3);
    // ← folds the hash join, ← again goes to its parent, → unfolds… the
    // parent's child, → again moves into it.
    vcx.simulate_keystrokes("left");
    assert_eq!(
        vcx.update(|_, cx| view.read(cx).visible().to_vec()),
        [0, 1, 2, 3]
    );
    vcx.simulate_keystrokes("right");
    assert_eq!(vcx.update(|_, cx| view.read(cx).visible().len()), 7);
    vcx.simulate_keystrokes("right");
    assert_eq!(vcx.update(|_, cx| view.read(cx).selected()), 4);
    vcx.simulate_keystrokes("left");
    assert_eq!(
        vcx.update(|_, cx| view.read(cx).selected()),
        3,
        "a leaf: to its parent"
    );
    // Enter folds too; the selection stays on the folded node.
    vcx.simulate_keystrokes("enter");
    assert_eq!(
        vcx.update(|_, cx| view.read(cx).visible().to_vec()),
        [0, 1, 2, 3]
    );
    vcx.simulate_keystrokes("down");
    assert_eq!(vcx.update(|_, cx| view.read(cx).selected()), 3, "last row");
    draw(vcx);
}

#[gpui::test]
fn a_new_plan_resets_folds_and_selection_but_the_same_one_keeps_them(cx: &mut TestAppContext) {
    let (view, vcx) = open(cx);
    let plan = explained(ANALYZE_JOIN, ExplainMode::Analyze);
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.set_plan(key(1), plan.clone(), cx);
            v.toggle(3, cx);
            v.select(1, cx);
            v.set_mode(Mode::Text, cx);
        })
    });
    draw(vcx);
    vcx.update(|_, cx| view.update(cx, |v, cx| v.set_plan(key(1), plan.clone(), cx)));
    assert_eq!(vcx.update(|_, cx| view.read(cx).selected()), 1);
    assert_eq!(vcx.update(|_, cx| view.read(cx).visible().len()), 4);
    vcx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.set_plan(key(2), explained(PLAIN_JOIN, ExplainMode::Plan), cx)
        })
    });
    assert_eq!(vcx.update(|_, cx| view.read(cx).visible().len()), 7);
    // Without ANALYZE: by cost, the orders scan again.
    assert_eq!(vcx.update(|_, cx| view.read(cx).selected()), 4);
    // The mode is the user's.
    assert_eq!(vcx.update(|_, cx| view.read(cx).mode()), Mode::Text);
    draw(vcx);
    vcx.update(|_, cx| view.update(cx, |v, cx| v.set_mode(Mode::Tree, cx)));
    draw(vcx);
}

#[gpui::test]
fn copies_the_text_and_the_json(cx: &mut TestAppContext) {
    let (view, vcx) = open(cx);
    let plan = explained(ANALYZE_JOIN, ExplainMode::Analyze);
    vcx.update(|_, cx| view.update(cx, |v, cx| v.set_plan(key(1), plan.clone(), cx)));
    vcx.update(|_, cx| view.update(cx, |v, cx| v.copy_text(cx)));
    let text = vcx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(text.as_deref(), Some(plan.plan.to_text().as_str()));
    assert!(text.unwrap().starts_with("Limit  (cost=3285.99..3286.00"));
    vcx.update(|_, cx| view.update(cx, |v, cx| v.copy_json(cx)));
    let json = vcx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(json.as_deref(), Some(ANALYZE_JOIN));
}

#[test]
fn shares_and_misestimates_read_well() {
    assert_eq!(format_share(0.), "");
    assert_eq!(format_share(0.004), "<1%");
    assert_eq!(format_share(0.494), "49%");
    assert_eq!(format_share(1.), "100%");
    assert_eq!(
        misestimate_text(33.3, false),
        "The planner expected 33× more rows than it got"
    );
    assert_eq!(
        misestimate_text(12., true),
        "The planner expected 12× fewer rows than it got"
    );
}

#[test]
fn details_list_the_measurements_then_the_server_properties() {
    let e = explained(ANALYZE_JOIN, ExplainMode::Analyze);
    let scan = &e.plan.nodes[4];
    let rows = detail_rows(&e.plan, scan);
    let get = |k: &str| {
        rows.measures
            .iter()
            .find(|(key, _)| key == k)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(get("Own time"), Some("3.38 ms (49%)"));
    assert_eq!(get("Time"), Some("0.006 … 3.378 ms"));
    assert_eq!(get("Rows"), Some("25,000 actual, 24,920 estimated"));
    assert_eq!(get("Cost"), Some("0.00 … 2874.00 (own 2874.00)"));
    assert_eq!(get("Width"), Some("10 bytes"));
    assert_eq!(get("Buffers"), Some("shared hit=1624"));
    assert_eq!(get("Relation"), Some("public.orders"));
    assert_eq!(get("Alias"), Some("o"));
    assert!(
        rows.properties
            .contains(&("Filter".into(), "(o.status = 'shipped'::text)".into()))
    );

    // Loops and a planner off by more than 1.5×.
    let e = explained(ANALYZE_SUBPLAN, ExplainMode::Analyze);
    let sub = e.plan.nodes.iter().find(|n| n.subplan.is_some()).unwrap();
    let rows = detail_rows(&e.plan, sub);
    let time = &rows.measures.iter().find(|(k, _)| k == "Time").unwrap().1;
    assert!(time.ends_with(" × 19 loops"), "{time}");

    // Without ANALYZE: estimates, and the share of the cost.
    let e = explained(PLAIN_JOIN, ExplainMode::Plan);
    let rows = detail_rows(&e.plan, &e.plan.nodes[4]);
    assert_eq!(rows.measures[0], ("Est. rows".into(), "24,920".into()));
    let cost = &rows.measures[1].1;
    assert!(cost.starts_with("0.00 … 2874.00 (own 2874.00 ("), "{cost}");
}

#[test]
fn the_palette_offers_both_explains() {
    use crate::views::command_palette::{ActionKind, match_actions};
    let labels = |q: &str| -> Vec<&str> { match_actions(q).iter().map(|a| a.label).collect() };
    assert_eq!(labels("explain"), ["Explain Plan", "Explain Analyze"]);
    assert_eq!(labels("explain an"), ["Explain Analyze"]);
    assert_eq!(labels("query plan"), ["Explain Plan", "Explain Analyze"]);
    assert_eq!(
        match_actions("analyze")[0].kind,
        ActionKind::Explain(ExplainMode::Analyze)
    );
}

#[test]
fn only_postgres_consoles_explain() {
    use crate::views::workspace::explains;
    use boa_core::connections::DbKind;
    assert!(explains(DbKind::Postgres));
    assert!(!explains(DbKind::Redis));
    assert!(!explains(DbKind::Snowflake));
}
