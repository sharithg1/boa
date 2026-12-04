//! Boa's side of the in-app updater (Phase 8). [`kit::updater`] does the
//! work (the feed, the signature check, the bundle swap, the state machine);
//! this module holds what is Boa's: the release feed ([`UPDATE_ENDPOINT`],
//! overridden by `BOA_UPDATE_ENDPOINT`), the key updates must be signed with
//! ([`embedded_pubkey`]), Boa's name in messages and the User-Agent
//! ([`BOA`]), the check schedule, the texts of the About window and the
//! status bar pill, and the update rehearsal hook ([`dev`]). The GPUI model
//! that drives it all and shows "Restart to update" is `models::updates`.

#[cfg(feature = "dev-hooks")]
pub mod dev;

#[cfg(test)]
mod tests;

use kit::updater::{UpdateEvent, UpdatePhase, UpdaterConfig, arch_label};
use serde::{Deserialize, Serialize};

/// Boa for [`kit::updater`]: "Boa can't replace …", `Boa/<version> (updater)`,
/// and every `BOA_*` variable is passed on to the relaunched app (so a dev
/// run's `BOA_CONFIG_DIR` survives the restart).
pub const BOA: UpdaterConfig = UpdaterConfig {
    name: "Boa",
    user_agent: concat!("Boa/", env!("CARGO_PKG_VERSION"), " (updater)"),
    env_prefix: "BOA_",
};

/// The feed: `latest.json` of the newest published, non-prerelease GitHub
/// release (`plugins.updater.endpoints` in tauri.conf.json).
pub const UPDATE_ENDPOINT: &str =
    "https://github.com/sharithg1/boa/releases/latest/download/latest.json";

/// Set to another `latest.json` URL to check there instead (local rehearsals,
/// staging feeds). The download is still verified against the embedded key.
pub const ENDPOINT_ENV: &str = "BOA_UPDATE_ENDPOINT";

/// First automatic check after launch.
pub const FIRST_CHECK_MS: u64 = 20_000;
/// Between automatic checks.
pub const CHECK_EVERY_MS: u64 = 6 * 60 * 60 * 1000;
/// Set (to anything) to turn the periodic checks off.
pub const NO_UPDATE_CHECK_ENV: &str = "BOA_NO_UPDATE_CHECK";

/// Periodic checks run in release builds unless [`NO_UPDATE_CHECK_ENV`] is set
/// (`spawn_periodic_checks`). Manual checks always run.
pub fn periodic_checks_enabled(debug_build: bool, no_update_check_env: bool) -> bool {
    !debug_build && !no_update_check_env
}

/// The running app's version (the workspace version).
pub fn current_version() -> &'static str {
    crate::app::VERSION
}

// ── The key ───────────────────────────────────────────────────────────────

/// The Tauri app's updater public key (`plugins.updater.pubkey` in
/// `crates/boa-desktop/tauri.conf.json`, minisign key id A427C18232B67439).
/// Installed apps accept only updates signed with its private key.
pub const PRODUCTION_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEE0MjdDMTgyMzJCNjc0MzkKUldRNWRMWXlnc0VucEUrSVdiM2ovMlUyVzdPVFZSWmxVSGQ0d0dkcjVwcVMvNWlYaU5LeWFtVGkK";

/// The key this build trusts: [`PRODUCTION_PUBKEY`], unless the build was made
/// with `BOA_UPDATER_PUBKEY=<base64 public key>` in the environment (local
/// update rehearsals with a throwaway key; `scripts/bundle.sh` says so loudly
/// and the release workflow refuses it).
pub fn embedded_pubkey() -> &'static str {
    match option_env!("BOA_UPDATER_PUBKEY") {
        Some(key) if !key.trim().is_empty() => key,
        _ => PRODUCTION_PUBKEY,
    }
}

/// This build trusts the production key.
pub fn pubkey_is_production() -> bool {
    embedded_pubkey() == PRODUCTION_PUBKEY
}

// ── Texts ─────────────────────────────────────────────────────────────────

/// The toast title when installing fails (status bar pill / About window).
pub const INSTALL_FAILED_TITLE: &str = "Could not install the update";

/// The status bar pill (shown only in phase `ready`).
pub fn update_pill_label(version: &str, installing: bool) -> String {
    if installing {
        "Restarting…".into()
    } else {
        format!("Restart to update to {version}")
    }
}

/// The pill's tooltip.
pub fn update_pill_title(version: &str) -> String {
    format!("Boa {version} is downloaded. Restart to install it; your tabs come back.")
}

/// The About window's status line under its buttons (`handed_over`: its
/// "Restart to Update" was pressed in the last 4 s).
pub fn about_status_line(status: Option<&UpdateEvent>, handed_over: bool) -> Option<String> {
    let s = status?;
    let v = s.version.as_deref().unwrap_or("");
    Some(match s.phase {
        UpdatePhase::Ready if handed_over => {
            "Restarting… Check the Boa window if it asks about open transactions.".into()
        }
        UpdatePhase::Checking => "Checking for updates…".into(),
        UpdatePhase::Downloading => format!("Downloading Boa {v}…"),
        UpdatePhase::Ready => format!("Boa {v} is ready to install."),
        UpdatePhase::UpToDate => "Boa is up to date.".into(),
        UpdatePhase::Error => format!(
            "Update check failed: {}",
            s.message.as_deref().unwrap_or("")
        ),
    })
}

// ── Version info ──────────────────────────────────────────────────────────

/// Version details for the About window and "Copy version info" (`AppInfo`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    /// `aarch64` / `x86_64`.
    pub arch: String,
    /// The commit built from; empty when unknown.
    pub commit: String,
    /// That commit's date, RFC 3339; empty when unknown.
    pub commit_date: String,
    /// e.g. `macOS 15.4.1`.
    pub os: String,
}

/// The About window's version line: "Version 0.3.0 (Apple Silicon)".
pub fn about_version_line(info: &AppInfo) -> String {
    format!("Version {} ({})", info.version, arch_label(&info.arch))
}

/// "Boa 0.2.0 (Apple Silicon)" plus commit and OS, for bug reports. (`versionInfoText`)
pub fn version_info_text(info: &AppInfo) -> String {
    let mut lines = vec![format!("Boa {} ({})", info.version, arch_label(&info.arch))];
    if !info.commit.is_empty() {
        lines.push(format!("Commit: {}", info.commit));
    }
    if !info.commit_date.is_empty() {
        lines.push(format!("Date: {}", info.commit_date));
    }
    lines.push(format!("OS: {}", info.os));
    lines.join("\n")
}
