//! In-app updates from a `tauri-plugin-updater` 2.x style release feed
//! (`latest.json` + minisign-signed `.app.tar.gz` bundles), so an app that
//! used to be a Tauri app keeps updating from the same feed. Feature
//! `updater`.
//!
//! The pure half: the feed ([`ReleaseManifest`], [`Version`],
//! [`select_update`]), the check → download → ready state machine
//! ([`Updater`], [`UpdateEvent`]) and a few labels ([`release_date_label`],
//! [`arch_label`]). The I/O half is on [`UpdaterConfig`], which names the app
//! (messages, the User-Agent, the environment passed to the relaunched app);
//! the feed URL, the trusted public key and the running version are the
//! app's and are passed to each call.
//!
//! Everything on [`UpdaterConfig`] is **blocking** (network and file work):
//! call it from `cx.background_spawn` or a thread, never on the main thread.
//!
//! The flow is the one `tauri-plugin-updater` 2.x implements:
//!
//! 1. [`UpdaterConfig::check`]: GET the endpoint (a URL template, see
//!    [`resolve_endpoint`]) and pick the update for this Mac
//!    ([`select_update`]).
//! 2. [`UpdaterConfig::download`]: GET the `.app.tar.gz` and verify it
//!    ([`verify_signature`]) against the app's public key (the Tauri app's
//!    `plugins.updater.pubkey`). Only a verified download becomes a
//!    [`VerifiedUpdate`].
//! 3. [`UpdaterConfig::install`]: unpack it next to the running bundle
//!    ([`UpdaterConfig::current_bundle`]) and swap the two directories
//!    (`renamex_np(RENAME_SWAP)`, or two renames where the file system can't
//!    swap).
//! 4. [`UpdaterConfig::schedule_relaunch`] then quit: the new bundle starts
//!    once this process has exited (`open -n`), so whatever the app writes on
//!    quit is flushed before the new instance reads it.
//!
//! Deviations from the plugin: plain `http` is accepted only for loopback
//! hosts (local rehearsals); the signed version (`version:` in the trusted
//! comment, written by `tauri signer sign --app-version` and `tauri build`)
//! is required ([`REQUIRE_SIGNED_VERSION`]); and there is no "administrator
//! privileges" fallback: a bundle the user can't write is reported
//! ([`Error::PermissionDenied`]) instead.

mod feed;
mod fetch;
mod install;
mod labels;
mod state;
mod verify;

#[cfg(any(test, feature = "updater-test-support"))]
pub mod test_support;

#[cfg(test)]
mod tests;

use std::fmt;
use std::path::PathBuf;

pub use feed::{
    AvailableUpdate, PlatformAsset, ReleaseManifest, UpdateError, Version, select_update,
    updater_targets,
};
pub use fetch::{current_arch, resolve_endpoint};
pub use install::{bundle_of_executable, unpack};
pub use labels::{arch_label, parse_rfc3339_ms, release_date_label};
pub use state::{CheckStart, UpdateEvent, UpdatePhase, Updater, is_busy};
pub use verify::{REQUIRE_SIGNED_VERSION, VerifiedUpdate, signed_version, verify_signature};

/// The app being updated, as the I/O half needs it. The feed URL, the
/// public key and the running version are passed to each call instead (an
/// app may switch feeds at run time; tests use a throwaway key).
///
/// ```
/// const UPDATER: kit::updater::UpdaterConfig = kit::updater::UpdaterConfig {
///     name: "MyApp",
///     user_agent: concat!("MyApp/", env!("CARGO_PKG_VERSION"), " (updater)"),
///     env_prefix: "MYAPP_",
/// };
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdaterConfig {
    /// The app's name in messages ("MyApp can't replace …"). Lowercased, it
    /// also names the staging folder (`myapp-update-…`) and the relaunch
    /// helper (`myapp-relaunch`).
    pub name: &'static str,
    /// The User-Agent of the feed and download requests.
    pub user_agent: &'static str,
    /// Environment variables whose names start with this are passed on to
    /// the relaunched app (`open --env`).
    pub env_prefix: &'static str,
}

/// Why a check, download or install failed. `Display` is the message the
/// About window / toast shows.
#[derive(Debug)]
pub enum Error {
    /// The request failed (DNS, TLS, connection, timeout…).
    Http(String),
    /// The server answered with an error status.
    Status {
        url: String,
        status: u16,
    },
    /// An `http://` URL to a host other than this Mac.
    InsecureUrl(String),
    /// `latest.json` is unreadable, or has no download for this Mac.
    Manifest(UpdateError),
    /// The public key or signature can't be decoded, or the signature does
    /// not match the download.
    Signature(String),
    /// The signature is for another version than the one announced.
    SignedVersion {
        signed: String,
        announced: String,
    },
    /// The signature carries no version and one is required.
    MissingSignedVersion,
    /// The running executable is not inside an `.app` bundle (e.g. `cargo
    /// run`). `app`: [`UpdaterConfig::name`].
    NotInBundle {
        app: &'static str,
        exe: PathBuf,
    },
    /// The download is not an `.app` archive the updater can install.
    Archive(String),
    /// The bundle's folder can't be written by this user. `app`:
    /// [`UpdaterConfig::name`].
    PermissionDenied {
        app: &'static str,
        bundle: PathBuf,
    },
    Io(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Http(e) => write!(f, "{e}"),
            Error::Status { url, status } => write!(f, "{url} answered HTTP {status}"),
            Error::InsecureUrl(url) => write!(f, "refusing to update over plain HTTP: {url}"),
            Error::Manifest(e) => write!(f, "{e}"),
            Error::Signature(e) => write!(f, "the update's signature is not valid: {e}"),
            Error::SignedVersion { signed, announced } => write!(
                f,
                "the update is signed for version {signed}, but {announced} was announced"
            ),
            Error::MissingSignedVersion => {
                f.write_str("the update's signature does not name its version")
            }
            Error::NotInBundle { app, exe } => write!(
                f,
                "{app} is not running from an app bundle ({}), so it can't update itself",
                exe.display()
            ),
            Error::Archive(e) => write!(f, "the update archive is not valid: {e}"),
            Error::PermissionDenied { app, bundle } => write!(
                f,
                "{app} can't replace {} (permission denied). Download the new version and \
                 install it by hand",
                bundle.display()
            ),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<UpdateError> for Error {
    fn from(e: UpdateError) -> Self {
        Error::Manifest(e)
    }
}
