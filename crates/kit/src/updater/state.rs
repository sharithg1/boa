//! The check → download → "Restart to update" state machine ([`Updater`]),
//! emitting [`UpdateEvent`]s. No I/O: the app runs the fetch, download and
//! install and reports each outcome.

use serde::{Deserialize, Serialize};

use super::AvailableUpdate;
#[cfg(doc)]
use super::select_update;

/// Where an update check stands (`UpdatePhase`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UpdatePhase {
    Checking,
    UpToDate,
    Downloading,
    /// Downloaded and verified: "Restart to update" installs it.
    Ready,
    Error,
}

/// What the updater reports at each step (the Tauri apps' update event
/// payload, camelCase), for the About window, the status bar and toasts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateEvent {
    pub phase: UpdatePhase,
    /// This app's version.
    pub current: String,
    /// The available version (downloading / ready).
    pub version: Option<String>,
    /// Started by the user (menu, About window), not the periodic check.
    pub manual: bool,
    /// The error (phase `error`).
    pub message: Option<String>,
}

/// What [`Updater::begin_check`] decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckStart {
    /// A check or download is running (the Tauri app queued behind it;
    /// show its events instead).
    Busy,
    /// Already downloaded: nothing to do; this (`Ready`) event is emitted.
    Ready(UpdateEvent),
    /// Fetch the manifest now; this (`Checking`) event is emitted.
    Check(UpdateEvent),
}

/// The update state (without the bytes): the downloaded version and the
/// last event, for windows opened after it. Checks never overlap.
///
/// Flow: [`begin_check`](Self::begin_check) → fetch + [`select_update`] →
/// [`checked`](Self::checked) → (if `Downloading`) download + verify →
/// [`downloaded`](Self::downloaded) → `Ready` → "Restart to update"
/// (after whatever the app asks first) installs what [`ready`](Self::ready) names.
#[derive(Debug, Clone)]
pub struct Updater {
    current: String,
    ready: Option<String>,
    busy: Option<bool>,
    last: Option<UpdateEvent>,
}

impl Updater {
    /// `current`: this app's version.
    pub fn new(current: impl Into<String>) -> Self {
        Self {
            current: current.into(),
            ready: None,
            busy: None,
            last: None,
        }
    }

    /// The last event, if any check ran.
    pub fn last(&self) -> Option<&UpdateEvent> {
        self.last.as_ref()
    }

    /// The downloaded version, waiting to be installed.
    pub fn ready(&self) -> Option<&str> {
        self.ready.as_deref()
    }

    fn emit(
        &mut self,
        phase: UpdatePhase,
        manual: bool,
        version: Option<String>,
        message: Option<String>,
    ) -> UpdateEvent {
        let e = UpdateEvent {
            phase,
            current: self.current.clone(),
            version,
            manual,
            message,
        };
        self.last = Some(e.clone());
        e
    }

    /// Starts a check (`manual`: from the menu / About window).
    pub fn begin_check(&mut self, manual: bool) -> CheckStart {
        if self.busy.is_some() {
            return CheckStart::Busy;
        }
        if let Some(v) = self.ready.clone() {
            return CheckStart::Ready(self.emit(UpdatePhase::Ready, manual, Some(v), None));
        }
        self.busy = Some(manual);
        CheckStart::Check(self.emit(UpdatePhase::Checking, manual, None, None))
    }

    /// The check's outcome: [`select_update`]'s result (an `Err` for fetch
    /// failures too). `Downloading` means: download it now and report with
    /// [`downloaded`](Self::downloaded).
    pub fn checked(&mut self, result: Result<Option<&AvailableUpdate>, String>) -> UpdateEvent {
        let manual = self.busy.unwrap_or(false);
        match result {
            Ok(Some(update)) => self.emit(
                UpdatePhase::Downloading,
                manual,
                Some(update.version.clone()),
                None,
            ),
            Ok(None) => {
                self.busy = None;
                self.emit(UpdatePhase::UpToDate, manual, None, None)
            }
            Err(message) => {
                self.busy = None;
                self.emit(UpdatePhase::Error, manual, None, Some(message))
            }
        }
    }

    /// The download's outcome (downloaded and signature verified, or the error).
    pub fn downloaded(&mut self, version: &str, result: Result<(), String>) -> UpdateEvent {
        let manual = self.busy.take().unwrap_or(false);
        match result {
            Ok(()) => {
                self.ready = Some(version.to_owned());
                self.emit(UpdatePhase::Ready, manual, Some(version.to_owned()), None)
            }
            Err(message) => self.emit(UpdatePhase::Error, manual, None, Some(message)),
        }
    }
}

/// A check or download is running ("Check for Updates…" is disabled and
/// spins meanwhile).
pub fn is_busy(status: Option<&UpdateEvent>) -> bool {
    status.is_some_and(|s| matches!(s.phase, UpdatePhase::Checking | UpdatePhase::Downloading))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::updater::feed::tests::LATEST;
    use crate::updater::{ReleaseManifest, select_update};

    #[test]
    fn checks_downloads_and_then_offers_the_restart() {
        let mut u = Updater::new("0.6.1");
        assert_eq!(u.last(), None);
        let CheckStart::Check(e) = u.begin_check(false) else {
            panic!()
        };
        assert_eq!(
            (e.phase, e.manual, e.current.as_str()),
            (UpdatePhase::Checking, false, "0.6.1")
        );
        // Checks never overlap.
        assert_eq!(u.begin_check(true), CheckStart::Busy);
        let m = ReleaseManifest::from_json(LATEST).unwrap();
        let avail = select_update(&m, "0.6.1", "aarch64").unwrap().unwrap();
        let e = u.checked(Ok(Some(&avail)));
        assert_eq!(
            (e.phase, e.version.as_deref()),
            (UpdatePhase::Downloading, Some("0.7.0"))
        );
        assert_eq!(u.begin_check(true), CheckStart::Busy);
        let e = u.downloaded("0.7.0", Ok(()));
        assert_eq!(
            (e.phase, e.version.as_deref()),
            (UpdatePhase::Ready, Some("0.7.0"))
        );
        assert_eq!(u.ready(), Some("0.7.0"));
        assert_eq!(u.last(), Some(&e));
        // A later check does not download again.
        let CheckStart::Ready(e) = u.begin_check(true) else {
            panic!()
        };
        assert_eq!((e.phase, e.manual), (UpdatePhase::Ready, true));
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"phase":"ready","current":"0.6.1","version":"0.7.0","manual":true,"message":null}"#
        );
    }

    #[test]
    fn reports_up_to_date_and_errors() {
        let mut u = Updater::new("0.7.0");
        let _ = u.begin_check(true);
        let e = u.checked(Ok(None));
        assert_eq!((e.phase, e.manual), (UpdatePhase::UpToDate, true));
        let _ = u.begin_check(false);
        let e = u.checked(Err("error sending request".into()));
        assert_eq!(
            (e.phase, e.message.as_deref()),
            (UpdatePhase::Error, Some("error sending request"))
        );
        let _ = u.begin_check(false);
        let avail = AvailableUpdate {
            version: "0.8.0".into(),
            url: "u".into(),
            signature: "s".into(),
            target: "darwin-aarch64".into(),
            notes: None,
            pub_date: None,
        };
        let _ = u.checked(Ok(Some(&avail)));
        let e = u.downloaded("0.8.0", Err("signature mismatch".into()));
        assert_eq!(e.phase, UpdatePhase::Error);
        assert_eq!(u.ready(), None);
        assert!(matches!(u.begin_check(false), CheckStart::Check(_)));
    }

    #[test]
    fn busy_while_checking_or_downloading() {
        let ev = |phase| UpdateEvent {
            phase,
            current: "0.6.1".into(),
            version: Some("1.0.0".into()),
            manual: true,
            message: None,
        };
        assert!(is_busy(Some(&ev(UpdatePhase::Checking))));
        assert!(is_busy(Some(&ev(UpdatePhase::Downloading))));
        assert!(!is_busy(Some(&ev(UpdatePhase::Ready))));
        assert!(!is_busy(None));
    }
}
