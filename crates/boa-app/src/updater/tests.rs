//! Boa's updater settings and texts. The updater itself is tested in
//! kit (`kit::updater`); the model end to end in `models/updates/tests.rs`.

use std::path::Path;

use kit::updater::test_support::{PAYLOAD, SIG_V};
use kit::updater::{Error, resolve_endpoint, unpack, verify_signature};

use super::*;
use crate::tests::TempDir;

// ── The key and the feed ─────────────────────────────────────────────────

#[test]
fn the_production_key_is_the_tauri_apps() {
    use base64::Engine as _;
    let text = String::from_utf8(
        base64::engine::general_purpose::STANDARD
            .decode(PRODUCTION_PUBKEY)
            .unwrap(),
    )
    .unwrap();
    assert!(
        text.starts_with("untrusted comment: minisign public key: A427C18232B67439\n"),
        "{text}"
    );
    minisign_verify::PublicKey::decode(&text).unwrap();
    // Test builds are made without BOA_UPDATER_PUBKEY.
    assert!(pubkey_is_production());
    assert_eq!(embedded_pubkey(), PRODUCTION_PUBKEY);
}

#[test]
fn the_production_key_rejects_the_test_signature() {
    // Signed with kit's throwaway key, checked against the production key.
    let err = verify_signature(PAYLOAD, SIG_V, PRODUCTION_PUBKEY, "1.2.3", true).unwrap_err();
    assert!(matches!(err, Error::Signature(_)), "{err}");
}

/// A real Tauri update bundle and its .sig (e.g. the source repo's
/// `target/release/bundle/macos/`), checked against the production key.
/// Opt-in: `BOA_TEST_TAURI_BUNDLE_DIR=<dir> BOA_TEST_TAURI_BUNDLE_VERSION=<v>`.
#[test]
fn verifies_a_real_tauri_bundle_when_given_one() {
    let (Some(dir), Some(version)) = (
        std::env::var_os("BOA_TEST_TAURI_BUNDLE_DIR"),
        std::env::var("BOA_TEST_TAURI_BUNDLE_VERSION").ok(),
    ) else {
        return;
    };
    let dir = Path::new(&dir);
    let data = std::fs::read(dir.join("Boa.app.tar.gz")).unwrap();
    let sig = std::fs::read_to_string(dir.join("Boa.app.tar.gz.sig")).unwrap();
    verify_signature(&data, &sig, PRODUCTION_PUBKEY, &version, true).unwrap();
    let tmp = TempDir::new("tauri-bundle");
    unpack(&data, &tmp.path().join("Boa.app")).unwrap();
}

#[test]
fn the_release_feed_has_no_url_variables() {
    assert_eq!(
        resolve_endpoint(UPDATE_ENDPOINT, "0.6.1", "x86_64"),
        UPDATE_ENDPOINT
    );
}

// ── Texts ────────────────────────────────────────────────────────────────

fn info() -> AppInfo {
    AppInfo {
        name: "boa-desktop".into(),
        version: "0.3.0".into(),
        arch: "aarch64".into(),
        commit: "abc123".into(),
        commit_date: "2026-11-10T12:00:00Z".into(),
        os: "macOS 26.1".into(),
    }
}

#[test]
fn lists_version_commit_date_and_os() {
    assert_eq!(
        version_info_text(&info()),
        "Boa 0.3.0 (Apple Silicon)\nCommit: abc123\nDate: 2026-11-10T12:00:00Z\nOS: macOS 26.1"
    );
}

#[test]
fn leaves_out_an_unknown_commit_and_date() {
    let i = AppInfo {
        commit: String::new(),
        commit_date: String::new(),
        ..info()
    };
    assert_eq!(
        version_info_text(&i),
        "Boa 0.3.0 (Apple Silicon)\nOS: macOS 26.1"
    );
}

#[test]
fn about_window_and_pill_texts() {
    let ev = |phase, version: Option<&str>, message: Option<&str>| UpdateEvent {
        phase,
        current: "0.6.1".into(),
        version: version.map(Into::into),
        manual: true,
        message: message.map(Into::into),
    };
    let line = |e: &UpdateEvent, h| about_status_line(Some(e), h).unwrap();
    assert_eq!(about_status_line(None, false), None);
    assert_eq!(
        line(&ev(UpdatePhase::Checking, None, None), false),
        "Checking for updates…"
    );
    assert_eq!(
        line(&ev(UpdatePhase::Downloading, Some("9.9.9"), None), false),
        "Downloading Boa 9.9.9…"
    );
    assert_eq!(
        line(&ev(UpdatePhase::Ready, Some("9.9.9"), None), false),
        "Boa 9.9.9 is ready to install."
    );
    assert_eq!(
        line(&ev(UpdatePhase::Ready, Some("9.9.9"), None), true),
        "Restarting… Check the Boa window if it asks about open transactions."
    );
    assert_eq!(
        line(&ev(UpdatePhase::UpToDate, None, None), true),
        "Boa is up to date."
    );
    assert_eq!(
        line(&ev(UpdatePhase::Error, None, Some("offline")), false),
        "Update check failed: offline"
    );
    assert_eq!(
        update_pill_label("0.7.0", false),
        "Restart to update to 0.7.0"
    );
    assert_eq!(update_pill_label("0.7.0", true), "Restarting…");
    assert_eq!(
        update_pill_title("0.7.0"),
        "Boa 0.7.0 is downloaded. Restart to install it; your tabs come back."
    );
    assert_eq!(about_version_line(&info()), "Version 0.3.0 (Apple Silicon)");
    assert!(periodic_checks_enabled(false, false));
    assert!(!periodic_checks_enabled(true, false));
    assert!(!periodic_checks_enabled(false, true));
}
