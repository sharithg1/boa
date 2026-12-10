//! [`WhatsNew`]: "What's new in Boa X.Y.Z" after an update, from the
//! embedded `CHANGELOG.md` ([`boa_core::state::whats_new`] parses it and
//! holds the rules). The card that shows it is `views::whats_new`.
//!
//! - **At launch** ([`WhatsNew::on_launch`], from `app::run` once the main
//!   window is open): after an update the card shows the notes of every
//!   release since the version last seen (`whats-new.json`), newest first. A
//!   fresh install records the version and shows nothing; so do the same
//!   version and a downgrade (which records nothing). Release builds only
//!   ([`launch_check_enabled`]): a debug build checks only when asked
//!   (`BOA_DEV_WHATS_NEW`, see [`dev`]).
//! - **Dismissing** the card ([`WhatsNew::dismiss`]: × or "Got it") records
//!   the running version as seen. Until then it shows at every launch.
//! - **Help → What's New** and the ⌘K palette's "What's New"
//!   ([`WhatsNew::open`]) show the running version's notes again.

use std::path::{Path, PathBuf};

use boa_core::state::whats_new::{self as core, Launch, Release, Version};
use gpui::Context;

/// The release notes, the version last seen and the card's content.
#[derive(Debug)]
pub struct WhatsNew {
    releases: Vec<Release>,
    current: Version,
    /// Where whats-new.json lives; None keeps it in memory only.
    dir: Option<PathBuf>,
    last_seen: Option<Version>,
    /// The releases the card shows, newest first; None: hidden.
    showing: Option<Vec<Release>>,
}

/// Whether to check for new notes at launch: always in release builds; in
/// debug builds only when `forced` (`BOA_DEV_WHATS_NEW=1`), so development
/// runs don't pop it up.
pub fn launch_check_enabled(debug_build: bool, forced: bool) -> bool {
    !debug_build || forced
}

/// Whether the dev hook asks for the launch check in a debug build.
pub fn launch_check_forced() -> bool {
    #[cfg(feature = "dev-hooks")]
    {
        dev::launch_forced()
    }
    #[cfg(not(feature = "dev-hooks"))]
    {
        false
    }
}

impl WhatsNew {
    /// The embedded changelog and the running version, with the version last
    /// seen from `<dir>/whats-new.json`; dismissing writes it there.
    pub fn load(dir: &Path) -> Self {
        Self::new(
            core::CHANGELOG,
            crate::updater::current_version(),
            Some(dir),
        )
    }

    /// `changelog` and `current` (tests use their own), on `dir` (None: in
    /// memory).
    pub fn new(changelog: &str, current: &str, dir: Option<&Path>) -> Self {
        Self {
            releases: core::parse(changelog),
            current: core::parse_version(current).unwrap_or_else(|| Version::new(0, 0, 0)),
            dir: dir.map(Path::to_owned),
            last_seen: dir.and_then(core::load_last_seen),
            showing: None,
        }
    }

    /// The running version.
    pub fn current(&self) -> &Version {
        &self.current
    }

    /// The version whose notes were last seen (recorded).
    pub fn last_seen(&self) -> Option<&Version> {
        self.last_seen.as_ref()
    }

    /// What the card shows, newest first, while it shows.
    pub fn showing(&self) -> Option<&[Release]> {
        self.showing.as_deref()
    }

    /// The launch check (see the module docs). `used_before`: the config dir
    /// was used by an earlier Boa ([`core::used_before`], read before the app
    /// wrote anything).
    pub fn on_launch(&mut self, used_before: bool, cx: &mut Context<Self>) {
        match core::on_launch(self.last_seen.as_ref(), &self.current, used_before) {
            Launch::FreshInstall => self.record(),
            Launch::Same | Launch::Downgrade => {}
            Launch::Upgrade { from } => self.show_since(from.as_ref(), cx),
        }
    }

    /// Shows the notes after `from` up to the running version (None: the
    /// running version's). With none to show, records the version at once.
    pub fn show_since(&mut self, from: Option<&Version>, cx: &mut Context<Self>) {
        let notes = core::notes_since(&self.releases, from, &self.current);
        if notes.is_empty() {
            self.record();
            return;
        }
        self.showing = Some(notes);
        cx.notify();
    }

    /// Help → What's New: the running version's notes, or the newest older
    /// release's when this build has none (a development build ahead of the
    /// changelog).
    pub fn open(&mut self, cx: &mut Context<Self>) {
        let release = self
            .releases
            .iter()
            .filter(|r| r.has_items() && r.version <= self.current)
            .max_by(|a, b| a.version.cmp(&b.version))
            .cloned();
        if let Some(release) = release {
            self.showing = Some(vec![release]);
            cx.notify();
        }
    }

    /// The card's × or "Got it": hides it and records the running version.
    pub fn dismiss(&mut self, cx: &mut Context<Self>) {
        if self.showing.take().is_some() {
            cx.notify();
        }
        self.record();
    }

    /// Records the running version as seen, unless a newer one is (a
    /// downgrade keeps the newer one).
    fn record(&mut self) {
        if self
            .last_seen
            .as_ref()
            .is_some_and(|seen| *seen >= self.current)
        {
            return;
        }
        self.last_seen = Some(self.current.clone());
        if let Some(dir) = &self.dir
            && let Err(err) = core::save_last_seen(dir, &self.current)
        {
            tracing::warn!(error = %err, "writing {}", core::FILE);
        }
    }
}

#[cfg(test)]
mod tests;

/// `BOA_DEV_WHATS_NEW` (feature `dev-hooks`): show the card in a
/// development run, for screenshots and checks.
///
/// - `1`: run the launch check as a release build would (whats-new.json and
///   the config dir decide).
/// - `<version>` (e.g. `0.8.0`): show the notes since that version, as after
///   updating from it (whats-new.json is ignored until dismissed).
/// - `open`: show the running version's notes, like Help → What's New.
#[cfg(feature = "dev-hooks")]
pub mod dev {
    use gpui::App;

    use crate::app_state::AppState;

    pub const ENV: &str = "BOA_DEV_WHATS_NEW";

    fn value() -> Option<String> {
        std::env::var(ENV)
            .ok()
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    }

    /// `BOA_DEV_WHATS_NEW=1`.
    pub fn launch_forced() -> bool {
        value().as_deref() == Some("1")
    }

    /// Applies `<version>` and `open` (call once the main window is open).
    pub fn apply(cx: &mut App) {
        let Some(value) = value() else { return };
        let Some(state) = AppState::try_global(cx).cloned() else {
            return;
        };
        if value == "open" {
            state.whats_new.update(cx, |w, cx| w.open(cx));
        } else if let Some(from) = boa_core::state::whats_new::parse_version(&value) {
            state
                .whats_new
                .update(cx, |w, cx| w.show_since(Some(&from), cx));
        } else if value != "1" {
            tracing::warn!("{ENV}={value:?}: want 1, open or a version");
        }
    }
}
