//! The release feed: `latest.json` as `tauri-plugin-updater` 2.x reads it,
//! SemVer ordering, and picking this Mac's download.
//!
//! - [`ReleaseManifest`]: `latest.json` as a release workflow writes it
//!   (`{version, notes, pub_date, platforms: {"darwin-aarch64": {url,
//!   signature}, …}}`) and the plugin read it (also the single-platform
//!   "dynamic" shape, `name` for `version`, a leading `v`);
//! - [`Version`]: SemVer 2.0 parsing and ordering (the plugin offers an
//!   update when the manifest's version is greater than the running one);
//! - [`select_update`]: manifest + running version + arch → the update to
//!   download (`darwin-<arch>-app`, then `darwin-<arch>`), none, or an error.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use super::labels::parse_rfc3339_ms;

// ── Versions ──────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Ident {
    Num(u64),
    Alpha(String),
}

impl Ident {
    fn parse(s: &str, numeric_leading_zeros: bool) -> Result<Self, String> {
        if s.is_empty() || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
            return Err(format!("invalid identifier {s:?}"));
        }
        if s.bytes().all(|c| c.is_ascii_digit()) {
            if !numeric_leading_zeros && s.len() > 1 && s.starts_with('0') {
                return Err(format!("leading zero in {s:?}"));
            }
            if let Ok(n) = s.parse() {
                if numeric_leading_zeros && s.len() > 1 && s.starts_with('0') {
                    // Build metadata keeps "007" as written.
                    return Ok(Self::Alpha(s.to_owned()));
                }
                return Ok(Self::Num(n));
            }
        }
        Ok(Self::Alpha(s.to_owned()))
    }
}

impl Ord for Ident {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering::{Greater, Less};
        match (self, other) {
            (Self::Num(a), Self::Num(b)) => a.cmp(b),
            (Self::Num(_), Self::Alpha(_)) => Less,
            (Self::Alpha(_), Self::Num(_)) => Greater,
            (Self::Alpha(a), Self::Alpha(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for Ident {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Ident {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Num(n) => write!(f, "{n}"),
            Self::Alpha(s) => f.write_str(s),
        }
    }
}

/// A SemVer 2.0 version (`major.minor.patch[-pre][+build]`), ordered as
/// the `semver` crate the updater used orders them: by precedence (a
/// pre-release sorts before its release), then build metadata.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pre: Vec<Ident>,
    build: Vec<Ident>,
}

impl Version {
    /// Parses a version; leading `v`s are dropped, as the updater did.
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim_start_matches('v');
        let (rest, build) = match s.split_once('+') {
            Some((r, b)) => (r, Some(b)),
            None => (s, None),
        };
        let (core, pre) = match rest.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (rest, None),
        };
        let nums: Vec<&str> = core.split('.').collect();
        let [major, minor, patch] = nums.as_slice() else {
            return Err(format!("unexpected version {s:?}: want major.minor.patch"));
        };
        let num = |p: &str| -> Result<u64, String> {
            if p.is_empty()
                || !p.bytes().all(|c| c.is_ascii_digit())
                || (p.len() > 1 && p.starts_with('0'))
            {
                return Err(format!("invalid version number {p:?} in {s:?}"));
            }
            p.parse().map_err(|e| format!("{e} in {s:?}"))
        };
        let idents = |text: Option<&str>, zeros: bool| -> Result<Vec<Ident>, String> {
            text.map_or(Ok(Vec::new()), |t| {
                t.split('.').map(|i| Ident::parse(i, zeros)).collect()
            })
        };
        Ok(Self {
            major: num(major)?,
            minor: num(minor)?,
            patch: num(patch)?,
            pre: idents(pre, false)?,
            build: idents(build, true)?,
        })
    }

    /// Has a pre-release part (`0.7.0-rc.1`).
    pub fn is_prerelease(&self) -> bool {
        !self.pre.is_empty()
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering::{Equal, Greater, Less};
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Equal,
                (true, false) => Greater,
                (false, true) => Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
            .then_with(|| self.build.cmp(&other.build))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        let join = |ids: &[Ident]| {
            ids.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(".")
        };
        if !self.pre.is_empty() {
            write!(f, "-{}", join(&self.pre))?;
        }
        if !self.build.is_empty() {
            write!(f, "+{}", join(&self.build))?;
        }
        Ok(())
    }
}

impl std::str::FromStr for Version {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Self::parse(s)
    }
}

// ── latest.json ───────────────────────────────────────────────────────────

/// One platform's download in [`ReleaseManifest::platforms`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformAsset {
    /// The `.app.tar.gz` to download.
    pub url: String,
    /// Its minisign signature (the `.sig` file's text, base64).
    pub signature: String,
}

/// `latest.json`, field for field as the release workflow writes it (and
/// in that key order: `version`, `notes`, `pub_date`, `platforms`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseManifest {
    #[serde(alias = "name")]
    pub version: String,
    /// Release notes (often the release page's URL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    /// RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pub_date: Option<String>,
    /// By updater target (`darwin-aarch64`, `darwin-x86_64`, `darwin-aarch64-app` …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platforms: Option<BTreeMap<String, PlatformAsset>>,
    /// The "dynamic" shape: one download, no `platforms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

impl ReleaseManifest {
    /// Parses the feed's JSON.
    pub fn from_json(json: &str) -> Result<Self, UpdateError> {
        serde_json::from_str(json).map_err(|e| UpdateError::Manifest(e.to_string()))
    }
}

/// A newer release to download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    /// Normalised (no leading `v`).
    pub version: String,
    pub url: String,
    pub signature: String,
    /// The updater target it was found under (empty for the dynamic shape).
    pub target: String,
    pub notes: Option<String>,
    pub pub_date: Option<String>,
}

/// Why a manifest could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    /// Not valid JSON, or missing `version` / `url` / `signature`.
    Manifest(String),
    /// A version that is not SemVer.
    Version(String),
    /// `pub_date` is not RFC 3339.
    PubDate(String),
    /// Newer, but no download for this Mac (the targets tried).
    TargetsNotFound(Vec<String>),
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Manifest(e) => write!(f, "invalid update manifest: {e}"),
            Self::Version(e) => write!(f, "invalid version: {e}"),
            Self::PubDate(e) => write!(f, "invalid value for `pub_date`: {e}"),
            Self::TargetsNotFound(t) => write!(
                f,
                "None of the fallback platforms `{t:?}` were found in the response `platforms` object"
            ),
        }
    }
}

impl std::error::Error for UpdateError {}

/// The `platforms` keys tried for this Mac, in order: `darwin-<arch>-app`,
/// `darwin-<arch>` (`arch`: `std::env::consts::ARCH`, `aarch64` / `x86_64`).
pub fn updater_targets(arch: &str) -> [String; 2] {
    [format!("darwin-{arch}-app"), format!("darwin-{arch}")]
}

/// What the updater's `check()` decided from a fetched manifest: the update
/// to download when its version is greater than `current`, `None` when not
/// (a release that is not newer is fine even without this Mac's platform),
/// or why the manifest is unusable. As in the plugin, a bad `pub_date` or a
/// dynamic manifest without `url` / `signature` fails even when not newer.
pub fn select_update(
    manifest: &ReleaseManifest,
    current: &str,
    arch: &str,
) -> Result<Option<AvailableUpdate>, UpdateError> {
    let version = Version::parse(&manifest.version).map_err(UpdateError::Version)?;
    if let Some(date) = &manifest.pub_date
        && parse_rfc3339_ms(date).is_none()
    {
        return Err(UpdateError::PubDate(date.clone()));
    }
    if manifest.platforms.is_none() {
        if manifest.url.is_none() {
            return Err(UpdateError::Manifest(
                "the `url` field was not set on the updater response".into(),
            ));
        }
        if manifest.signature.is_none() {
            return Err(UpdateError::Manifest(
                "the `signature` field was not set on the updater response".into(),
            ));
        }
    }
    let current = Version::parse(current).map_err(UpdateError::Version)?;
    if version <= current {
        return Ok(None);
    }
    let (target, asset) = match &manifest.platforms {
        Some(platforms) => {
            let targets = updater_targets(arch);
            let found = targets
                .iter()
                .find_map(|t| platforms.get(t).map(|a| (t.clone(), a.clone())));
            found.ok_or_else(|| UpdateError::TargetsNotFound(targets.to_vec()))?
        }
        None => (
            String::new(),
            PlatformAsset {
                url: manifest.url.clone().unwrap_or_default(),
                signature: manifest.signature.clone().unwrap_or_default(),
            },
        ),
    };
    Ok(Some(AvailableUpdate {
        version: version.to_string(),
        url: asset.url,
        signature: asset.signature,
        target,
        notes: manifest.notes.clone(),
        pub_date: manifest.pub_date.clone(),
    }))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn orders_versions_as_semver() {
        let v = |s: &str| Version::parse(s).unwrap();
        assert!(v("0.6.2") > v("0.6.1"));
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("1.0.0-rc.1"));
        assert!(v("1.0.0-rc.2") > v("1.0.0-rc.1"));
        assert!(v("1.0.0-rc.10") > v("1.0.0-rc.9"));
        assert!(v("1.0.0-alpha.beta") > v("1.0.0-alpha.1"));
        assert!(v("1.0.0-alpha.1") > v("1.0.0-alpha"));
        assert_eq!(v("v0.6.1"), v("0.6.1"));
        assert_eq!(v("0.6.1+b.007").to_string(), "0.6.1+b.007");
        assert!(v("0.6.1+2") > v("0.6.1"));
        assert!(v("1.0.0-rc.1").is_prerelease());
        for bad in [
            "", "1", "1.2", "1.2.3.4", "01.2.3", "1.2.3-", "1.2.3-01", "1.2.x", " 1.2.3", "1.2.3+",
        ] {
            assert!(Version::parse(bad).is_err(), "{bad:?}");
        }
    }

    /// latest.json exactly as the release workflow's jq writes it.
    pub(crate) const LATEST: &str = r#"{
  "version": "0.7.0",
  "notes": "https://github.com/example/app/releases/tag/v0.7.0",
  "pub_date": "2026-11-20T10:00:00Z",
  "platforms": {
    "darwin-aarch64": {
      "url": "https://github.com/example/app/releases/download/v0.7.0/App_0.7.0_macos-aarch64.app.tar.gz",
      "signature": "c2lnLWFhcmNoNjQ=\n"
    },
    "darwin-x86_64": {
      "url": "https://github.com/example/app/releases/download/v0.7.0/App_0.7.0_macos-x86_64.app.tar.gz",
      "signature": "c2lnLXg4Ng==\n"
    }
  }
}"#;

    #[test]
    fn reads_latest_json_and_picks_this_macs_download() {
        let m = ReleaseManifest::from_json(LATEST).unwrap();
        let u = select_update(&m, "0.6.1", "aarch64").unwrap().unwrap();
        assert_eq!(u.version, "0.7.0");
        assert_eq!(u.target, "darwin-aarch64");
        assert!(u.url.ends_with("App_0.7.0_macos-aarch64.app.tar.gz"));
        assert_eq!(u.signature, "c2lnLWFhcmNoNjQ=\n");
        assert_eq!(u.pub_date.as_deref(), Some("2026-11-20T10:00:00Z"));
        let u = select_update(&m, "0.6.1", "x86_64").unwrap().unwrap();
        assert_eq!(u.target, "darwin-x86_64");
        // Same or older: no update.
        assert_eq!(select_update(&m, "0.7.0", "aarch64").unwrap(), None);
        assert_eq!(select_update(&m, "0.8.0-rc.1", "aarch64").unwrap(), None);
        // Newer, but nothing for this Mac.
        assert_eq!(
            select_update(&m, "0.6.1", "riscv64").unwrap_err(),
            UpdateError::TargetsNotFound(vec![
                "darwin-riscv64-app".into(),
                "darwin-riscv64".into()
            ])
        );
        // Written back with the same keys, in the same order.
        let back = serde_json::to_string_pretty(&m).unwrap();
        assert_eq!(back, LATEST);
    }

    #[test]
    fn prefers_the_app_bundle_target_and_reads_the_other_shapes() {
        let m = ReleaseManifest::from_json(
            r#"{"name":"v1.0.0","platforms":{"darwin-aarch64":{"url":"a","signature":"s1"},"darwin-aarch64-app":{"url":"b","signature":"s2"}}}"#,
        )
        .unwrap();
        let u = select_update(&m, "0.9.0", "aarch64").unwrap().unwrap();
        assert_eq!(
            (u.version.as_str(), u.url.as_str(), u.target.as_str()),
            ("1.0.0", "b", "darwin-aarch64-app")
        );
        // The dynamic shape: one download.
        let m =
            ReleaseManifest::from_json(r#"{"version":"1.0.0","url":"u","signature":"s"}"#).unwrap();
        assert_eq!(
            select_update(&m, "0.9.0", "aarch64").unwrap().unwrap().url,
            "u"
        );
        let m = ReleaseManifest::from_json(r#"{"version":"1.0.0","url":"u"}"#).unwrap();
        assert!(matches!(
            select_update(&m, "2.0.0", "aarch64"),
            Err(UpdateError::Manifest(_))
        ));
        // Bad versions and dates fail even when not newer.
        let m = ReleaseManifest::from_json(r#"{"version":"1.0","platforms":{}}"#).unwrap();
        assert!(matches!(
            select_update(&m, "0.1.0", "aarch64"),
            Err(UpdateError::Version(_))
        ));
        let m = ReleaseManifest::from_json(
            r#"{"version":"1.0.0","pub_date":"yesterday","platforms":{}}"#,
        )
        .unwrap();
        assert!(matches!(
            select_update(&m, "2.0.0", "aarch64"),
            Err(UpdateError::PubDate(_))
        ));
        assert!(ReleaseManifest::from_json("{}").is_err());
        assert!(ReleaseManifest::from_json("<html>").is_err());
    }
}
