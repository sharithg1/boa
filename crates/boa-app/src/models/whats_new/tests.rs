//! When the "What's new" card shows, what dismissing records, and the card in
//! the main window (shown without taking the focus, dismissed by its
//! buttons, reopened by Help → What's New and the ⌘K palette).

use boa_core::state::whats_new::{Version, load_last_seen, save_last_seen};
use gpui::{AppContext as _, Entity, Focusable as _, Modifiers, TestAppContext, VisualTestContext};

use super::*;
use crate::app_state::AppState;
use crate::tests::{TempDir, init, open_main};

const CHANGELOG: &str = "\
# Changelog

## 0.12.0

### New

- Not released yet.

## 0.11.0

### New

- Eleven.

### Fixed

- A fix.

## 0.10.0

### New

- Ten.

## 0.9.0

### New

- Nine.
";

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

/// A launch of `current` on `dir`, as `app::run` does it.
fn launch(
    cx: &mut TestAppContext,
    dir: &TempDir,
    current: &str,
    used_before: bool,
) -> Entity<WhatsNew> {
    let model = cx.new(|_| WhatsNew::new(CHANGELOG, current, Some(dir.path())));
    model.update(cx, |w, cx| w.on_launch(used_before, cx));
    model
}

fn shown(cx: &mut TestAppContext, model: &Entity<WhatsNew>) -> Option<Vec<String>> {
    model.read_with(cx, |w, _| {
        w.showing()
            .map(|notes| notes.iter().map(|r| r.version.to_string()).collect())
    })
}

#[gpui::test]
fn a_fresh_install_records_the_version_and_shows_nothing(cx: &mut TestAppContext) {
    let dir = TempDir::new("whats-new-fresh");
    let model = launch(cx, &dir, "0.11.0", false);
    assert_eq!(shown(cx, &model), None);
    assert_eq!(load_last_seen(dir.path()), Some(v("0.11.0")));
}

#[gpui::test]
fn an_update_shows_every_release_since_the_last_seen_until_dismissed(cx: &mut TestAppContext) {
    let dir = TempDir::new("whats-new-update");
    save_last_seen(dir.path(), &v("0.9.0")).unwrap();

    let model = launch(cx, &dir, "0.11.0", true);
    assert_eq!(
        shown(cx, &model),
        Some(vec!["0.11.0".into(), "0.10.0".into()]),
        "the skipped 0.10.0 too, newest first, nothing past the running version"
    );
    assert_eq!(
        load_last_seen(dir.path()),
        Some(v("0.9.0")),
        "not seen until dismissed"
    );

    // Quit without dismissing: it shows again.
    let model = launch(cx, &dir, "0.11.0", true);
    assert_eq!(shown(cx, &model).map(|s| s.len()), Some(2));
    model.update(cx, |w, cx| w.dismiss(cx));
    assert_eq!(shown(cx, &model), None);
    assert_eq!(load_last_seen(dir.path()), Some(v("0.11.0")));

    // Dismissed: the next launch shows nothing.
    let model = launch(cx, &dir, "0.11.0", true);
    assert_eq!(shown(cx, &model), None);
}

#[gpui::test]
fn a_downgrade_shows_nothing_and_keeps_the_newer_version(cx: &mut TestAppContext) {
    let dir = TempDir::new("whats-new-downgrade");
    save_last_seen(dir.path(), &v("0.11.0")).unwrap();
    let model = launch(cx, &dir, "0.10.0", true);
    assert_eq!(shown(cx, &model), None);
    // Reopened and dismissed on the older version: still the newer one.
    model.update(cx, |w, cx| {
        w.open(cx);
        w.dismiss(cx);
    });
    assert_eq!(load_last_seen(dir.path()), Some(v("0.11.0")));
    // Back on 0.11.0: already seen.
    let model = launch(cx, &dir, "0.11.0", true);
    assert_eq!(shown(cx, &model), None);
}

#[gpui::test]
fn updating_from_a_version_without_whats_new_json_shows_the_running_one(cx: &mut TestAppContext) {
    // A config dir an earlier Boa used, from before whats-new.json existed.
    let dir = TempDir::new("whats-new-legacy");
    let model = launch(cx, &dir, "0.11.0", true);
    assert_eq!(shown(cx, &model), Some(vec!["0.11.0".into()]));
}

#[gpui::test]
fn an_update_to_a_version_without_notes_records_it_quietly(cx: &mut TestAppContext) {
    let dir = TempDir::new("whats-new-no-notes");
    save_last_seen(dir.path(), &v("0.12.0")).unwrap();
    let model = launch(cx, &dir, "0.13.0", true);
    assert_eq!(shown(cx, &model), None);
    assert_eq!(load_last_seen(dir.path()), Some(v("0.13.0")));
}

#[gpui::test]
fn whats_new_reopens_the_running_versions_notes(cx: &mut TestAppContext) {
    let dir = TempDir::new("whats-new-open");
    let model = launch(cx, &dir, "0.11.0", false);
    model.update(cx, |w, cx| w.open(cx));
    assert_eq!(shown(cx, &model), Some(vec!["0.11.0".into()]));
    // A build ahead of the changelog shows the newest older release.
    let model = cx.new(|_| WhatsNew::new(CHANGELOG, "0.11.5", None));
    model.update(cx, |w, cx| w.open(cx));
    assert_eq!(shown(cx, &model), Some(vec!["0.11.0".into()]));
}

#[test]
fn debug_builds_check_only_when_asked() {
    assert!(launch_check_enabled(false, false), "release builds");
    assert!(
        !launch_check_enabled(true, false),
        "development runs stay quiet"
    );
    assert!(launch_check_enabled(true, true), "BOA_DEV_WHATS_NEW=1");
}

fn card_shows(vcx: &mut VisualTestContext) -> bool {
    vcx.debug_bounds("whats-new").is_some()
}

fn draw(vcx: &mut VisualTestContext) {
    vcx.run_until_parked();
    vcx.update(|window, _| window.refresh());
    vcx.run_until_parked();
}

fn click(vcx: &mut VisualTestContext, selector: &'static str) {
    let bounds = vcx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} shows"));
    vcx.simulate_click(bounds.center(), Modifiers::none());
    draw(vcx);
}

#[gpui::test]
fn the_card_shows_without_the_focus_and_its_buttons_dismiss_it(cx: &mut TestAppContext) {
    let dir = TempDir::new("whats-new-card");
    init(cx, dir.path());
    let (root, mut vcx) = open_main(cx);
    assert!(!card_shows(&mut vcx), "nothing at first");
    let current = vcx.update(|_, cx| AppState::global(cx).whats_new.read(cx).current().clone());

    // As after updating from 0.8.0.
    vcx.update(|_, cx| {
        let model = AppState::global(cx).whats_new.clone();
        model.update(cx, |w, cx| w.show_since(Some(&v("0.8.0")), cx));
    });
    draw(&mut vcx);
    assert!(card_shows(&mut vcx));
    let editor_focused = vcx.update(|window, cx| {
        let ws = root.read(cx).workspace().read(cx).focus_handle(cx);
        ws.contains_focused(window, cx)
    });
    assert!(editor_focused, "the editor keeps the focus");

    click(&mut vcx, "whats-new-ok");
    assert!(!card_shows(&mut vcx), "Got it hides it");
    assert_eq!(
        load_last_seen(dir.path()),
        Some(current.clone()),
        "and marks it seen"
    );

    // Help → What's New brings it back; × hides it.
    vcx.update(|_, cx| cx.dispatch_action(&crate::actions::WhatsNew));
    draw(&mut vcx);
    assert!(card_shows(&mut vcx));
    click(&mut vcx, "whats-new-close");
    assert!(!card_shows(&mut vcx));

    // The ⌘K palette's "What's New".
    vcx.simulate_keystrokes("cmd-k");
    draw(&mut vcx);
    vcx.simulate_input("what's new");
    draw(&mut vcx);
    let listed = vcx.update(|_, cx| root.read(cx).palette().unwrap().read(cx).listed(cx));
    assert_eq!(listed, ["What's New"]);
    vcx.simulate_keystrokes("enter");
    draw(&mut vcx);
    assert!(card_shows(&mut vcx));
}

#[gpui::test]
fn the_help_menu_has_whats_new(cx: &mut TestAppContext) {
    let _ = cx;
    let menus = crate::app::app_menus();
    let help = menus.iter().find(|m| m.name.as_ref() == "Help").unwrap();
    let names: Vec<String> = help
        .items
        .iter()
        .filter_map(|item| match item {
            gpui::MenuItem::Action { name, .. } => Some(name.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(names, ["What's New"]);
}
