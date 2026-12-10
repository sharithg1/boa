//! "What's new in Boa X.Y.Z" after an update: the release notes of
//! `CHANGELOG.md` (the app embeds it) and the rules for when to show them.
//!
//! **The changelog** ([`parse`]): one `## X.Y.Z` section per release
//! (`## [X.Y.Z]`, `## vX.Y.Z` and a trailing ` - <date>` are accepted), with
//! `### New` / `### Fixed` (or any other `###` title) bullet lists. A
//! heading that isn't a version, such as `## Unreleased`, is skipped with
//! its bullets; so is everything before the first `##`. A bullet is a line
//! starting with `- ` or `* `; indented lines after it continue it. Bullets
//! are shown as plain text: `[text](url)` keeps its text, backticks and
//! `**` / `__` are dropped. `scripts/check-changelog.sh` refuses a release
//! without a section (and a bullet) for its version, with the same rules.
//!
//! **When** ([`on_launch`]): the last version whose notes were seen is kept in
//! `<config dir>/whats-new.json` ([`FILE`], [`load_last_seen`],
//! [`save_last_seen`]).
//! - Nothing stored and the config dir was never used ([`used_before`]): a
//!   fresh install. Nothing shows; the version is recorded.
//! - Nothing stored but the config dir was used: an update from a version
//!   before this file existed. The running version's notes show.
//! - An older version stored: the notes of every release after it, up to the
//!   running one, newest first ([`notes_since`]).
//! - The same or a newer version stored (a downgrade): nothing shows, and
//!   the newer version stays recorded, so updating again shows nothing twice.

use std::path::Path;

pub use semver::Version;
use serde_json::Value;

use super::local_storage::{read_config_file, write_config_file};

/// The repo's `CHANGELOG.md`, embedded: the notes always match the build and
/// need no network.
pub const CHANGELOG: &str = include_str!("../../../../CHANGELOG.md");

/// The file in the config dir that holds the last version seen.
pub const FILE: &str = "whats-new.json";

/// Its field: `{"lastSeenVersion": "0.10.0"}`.
const LAST_SEEN_FIELD: &str = "lastSeenVersion";

/// Files whose presence means the config dir was used by an earlier Boa
/// (any version, the Tauri app included): saved connections, prefs, the
/// session.
pub const USED_MARKERS: [&str; 3] = [
    "connections.json",
    super::prefs::PREFS_FILE,
    super::session::FILE,
];

/// One release's notes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// What follows the version on its heading (`2026-12-08`), if anything.
    pub date: Option<String>,
    /// `### New`, `### Fixed`, … in file order. Bullets before the first
    /// `###` are in a section with an empty title.
    pub sections: Vec<Section>,
}

impl Release {
    /// Has at least one bullet.
    pub fn has_items(&self) -> bool {
        self.sections.iter().any(|s| !s.items.is_empty())
    }
}

/// A `###` list of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    /// The bullets, as plain text.
    pub items: Vec<String>,
}

/// Parses a version as the changelog and the stored file write it: `0.10.0`,
/// `v0.10.0`, `[0.10.0]`, `0.11.0-rc.1`.
pub fn parse_version(s: &str) -> Option<Version> {
    let s = s.trim().trim_start_matches('[').trim_end_matches(']');
    Version::parse(s.strip_prefix('v').unwrap_or(s)).ok()
}

/// The version and date of a `## …` heading's text; None when it doesn't
/// start with a version.
fn heading(text: &str) -> Option<(Version, Option<String>)> {
    let text = text.trim();
    let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    let version = parse_version(first)?;
    let date = rest
        .trim()
        .trim_start_matches(['-', '–', '—', '(', ':'])
        .trim_end_matches(')')
        .trim();
    Some((version, (!date.is_empty()).then(|| date.to_owned())))
}

/// A bullet's text as shown: links keep their text, backticks and bold /
/// underline markers go, runs of spaces become one.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // `[text](url)` → `text`.
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let link = after.find("](").and_then(|close| {
            let url = &after[close + 2..];
            url.find(')').map(|end| (close, close + 2 + end + 1))
        });
        match link {
            Some((close, end)) => {
                out.push_str(&rest[..open]);
                out.push_str(&after[..close]);
                rest = &after[end..];
            }
            None => {
                out.push_str(&rest[..=open]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    let out = out.replace("**", "").replace("__", "").replace('`', "");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The releases of a changelog, in file order (newest first by convention).
pub fn parse(changelog: &str) -> Vec<Release> {
    let mut releases: Vec<Release> = Vec::new();
    // Inside a release's section (false before the first `##` and under a
    // heading that isn't a version).
    let mut in_release = false;
    // The last line was part of a bullet (an indented line continues it).
    let mut in_item = false;
    for line in changelog.lines() {
        if let Some(text) = line.strip_prefix("## ") {
            in_item = false;
            in_release = match heading(text) {
                Some((version, date)) => {
                    releases.push(Release {
                        version,
                        date,
                        sections: Vec::new(),
                    });
                    true
                }
                None => false,
            };
            continue;
        }
        if line.starts_with("# ") {
            in_release = false;
            in_item = false;
            continue;
        }
        if !in_release {
            continue;
        }
        let Some(release) = releases.last_mut() else {
            continue;
        };
        if let Some(title) = line.strip_prefix("### ") {
            release.sections.push(Section {
                title: title.trim().to_owned(),
                items: Vec::new(),
            });
            in_item = false;
            continue;
        }
        let bullet = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "));
        if let Some(text) = bullet {
            if release.sections.is_empty() {
                release.sections.push(Section {
                    title: String::new(),
                    items: Vec::new(),
                });
            }
            if let Some(section) = release.sections.last_mut() {
                section.items.push(plain(text));
                in_item = true;
            }
            continue;
        }
        let continued = line.starts_with([' ', '\t']) && !line.trim().is_empty();
        if continued && in_item {
            if let Some(item) = release.sections.last_mut().and_then(|s| s.items.last_mut()) {
                let more = plain(line);
                if !more.is_empty() {
                    item.push(' ');
                    item.push_str(&more);
                }
            }
            continue;
        }
        // A blank line or a paragraph ends the bullet.
        in_item = false;
    }
    releases
}

/// The release for `version`, if the changelog has one.
pub fn find<'a>(releases: &'a [Release], version: &Version) -> Option<&'a Release> {
    releases.iter().find(|r| &r.version == version)
}

/// The notes to show on `current`, newest first: every release after
/// `last_seen` up to `current`, or only `current`'s when the last one seen
/// is unknown. Releases without bullets are left out.
pub fn notes_since(
    releases: &[Release],
    last_seen: Option<&Version>,
    current: &Version,
) -> Vec<Release> {
    let mut notes: Vec<Release> = releases
        .iter()
        .filter(|r| r.has_items() && &r.version <= current)
        .filter(|r| match last_seen {
            Some(seen) => &r.version > seen,
            None => &r.version == current,
        })
        .cloned()
        .collect();
    notes.sort_by(|a, b| b.version.cmp(&a.version));
    notes.dedup_by(|a, b| a.version == b.version);
    notes
}

/// What a launch is, for the notes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// Nothing stored and the config dir is new: record, show nothing.
    FreshInstall,
    /// The version last seen is this one: nothing to do.
    Same,
    /// The version last seen is newer (a downgrade): show nothing, record
    /// nothing (the newer one stays).
    Downgrade,
    /// Updated: show the notes since `from` (None: an unknown older
    /// version, so only the running one's), then record.
    Upgrade { from: Option<Version> },
}

/// Classifies a launch of `current`, given the version last seen (from
/// [`load_last_seen`]) and whether the config dir was used before
/// ([`used_before`]).
pub fn on_launch(last_seen: Option<&Version>, current: &Version, used_before: bool) -> Launch {
    match last_seen {
        None if used_before => Launch::Upgrade { from: None },
        None => Launch::FreshInstall,
        Some(seen) if seen == current => Launch::Same,
        Some(seen) if seen > current => Launch::Downgrade,
        Some(seen) => Launch::Upgrade {
            from: Some(seen.clone()),
        },
    }
}

/// Whether an earlier Boa used `dir` (one of [`USED_MARKERS`] exists). Call
/// it before the app writes any of them.
pub fn used_before(dir: &Path) -> bool {
    USED_MARKERS.iter().any(|name| dir.join(name).exists())
}

/// Reads the version last seen from `whats-new.json` text. None when it is
/// missing, not a JSON object, or not a version.
pub fn last_seen_from_json(raw: &str) -> Option<Version> {
    let value: Value = serde_json::from_str(raw).ok()?;
    parse_version(value.get(LAST_SEEN_FIELD)?.as_str()?)
}

/// `whats-new.json` text recording `version`, keeping the other fields of
/// `previous` (the file's current text, if any).
pub fn last_seen_to_json(previous: Option<&str>, version: &Version) -> String {
    let mut map = previous
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();
    map.insert(
        LAST_SEEN_FIELD.to_owned(),
        Value::String(version.to_string()),
    );
    Value::Object(map).to_string()
}

/// The version last seen, from `<dir>/whats-new.json`.
pub fn load_last_seen(dir: &Path) -> Option<Version> {
    last_seen_from_json(&read_config_file(dir, FILE)?)
}

/// Records `version` as seen in `<dir>/whats-new.json`.
pub fn save_last_seen(dir: &Path, version: &Version) -> std::io::Result<()> {
    let previous = read_config_file(dir, FILE);
    write_config_file(dir, FILE, &last_seen_to_json(previous.as_deref(), version))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    const SAMPLE: &str = "\
# Changelog

Intro text, with a - dash and
- a bullet that belongs to no release.

## Unreleased

### New

- Not shown yet.

## [0.11.0] - 2026-12-20

### New

- A **bold** claim with `code` and a [link](https://example.com).
- A long bullet
  that wraps onto
  three lines.

### Fixed

* Starred bullet.

## v0.10.0 — 2026-12-08

- Before any section title.

### New

- Themes.

## 0.9.1

### Fixed

## 0.9.0 (2026-12-03)

### New

- Compact Output log.
";

    #[test]
    fn parses_versions_dates_sections_and_bullets() {
        let releases = parse(SAMPLE);
        let versions: Vec<String> = releases.iter().map(|r| r.version.to_string()).collect();
        assert_eq!(versions, ["0.11.0", "0.10.0", "0.9.1", "0.9.0"]);
        let r = &releases[0];
        assert_eq!(r.date.as_deref(), Some("2026-12-20"));
        assert_eq!(r.sections.len(), 2);
        assert_eq!(r.sections[0].title, "New");
        assert_eq!(
            r.sections[0].items,
            [
                "A bold claim with code and a link.",
                "A long bullet that wraps onto three lines."
            ]
        );
        assert_eq!(r.sections[1].title, "Fixed");
        assert_eq!(r.sections[1].items, ["Starred bullet."]);

        let r = &releases[1];
        assert_eq!(r.date.as_deref(), Some("2026-12-08"));
        assert_eq!(r.sections[0].title, "");
        assert_eq!(r.sections[0].items, ["Before any section title."]);
        assert_eq!(r.sections[1].items, ["Themes."]);

        assert_eq!(releases[2].date, None);
        assert!(!releases[2].has_items(), "a heading with no bullets");
        assert_eq!(releases[3].date.as_deref(), Some("2026-12-03"));
        assert_eq!(releases[3].sections[0].items, ["Compact Output log."]);
    }

    #[test]
    fn a_paragraph_or_blank_line_ends_a_bullet() {
        let releases = parse("## 1.0.0\n\n- One.\n\n  Not a continuation.\nText.\n  Nor this.\n");
        assert_eq!(releases[0].sections[0].items, ["One."]);
    }

    #[test]
    fn plain_text_of_markdown() {
        assert_eq!(
            plain("See [the docs](https://x.y/z) now"),
            "See the docs now"
        );
        assert_eq!(plain("[not a link] and [x](y"), "[not a link] and [x](y");
        assert_eq!(plain("__u__ **b** `c`   spaced"), "u b c spaced");
        assert_eq!(plain("⌘⌥T opens it…"), "⌘⌥T opens it…");
    }

    #[test]
    fn parses_versions_like_headings_and_files_write_them() {
        assert_eq!(parse_version("0.10.0"), Some(v("0.10.0")));
        assert_eq!(parse_version("v0.10.0"), Some(v("0.10.0")));
        assert_eq!(parse_version("[0.10.0]"), Some(v("0.10.0")));
        assert_eq!(parse_version("0.11.0-rc.1"), Some(v("0.11.0-rc.1")));
        assert_eq!(parse_version("Unreleased"), None);
        assert_eq!(parse_version("0.10"), None);
    }

    #[test]
    fn notes_since_lists_skipped_releases_newest_first() {
        let releases = parse(SAMPLE);
        let names = |notes: Vec<Release>| -> Vec<String> {
            notes.iter().map(|r| r.version.to_string()).collect()
        };
        // One step.
        assert_eq!(
            names(notes_since(&releases, Some(&v("0.10.0")), &v("0.11.0"))),
            ["0.11.0"]
        );
        // Skipped versions; 0.9.1 has no bullets.
        assert_eq!(
            names(notes_since(&releases, Some(&v("0.8.0")), &v("0.11.0"))),
            ["0.11.0", "0.10.0", "0.9.0"]
        );
        // Nothing past the running version.
        assert_eq!(
            names(notes_since(&releases, Some(&v("0.8.0")), &v("0.10.0"))),
            ["0.10.0", "0.9.0"]
        );
        // Unknown last seen: only the running version.
        assert_eq!(
            names(notes_since(&releases, None, &v("0.10.0"))),
            ["0.10.0"]
        );
        // The running version has no section: nothing.
        assert!(notes_since(&releases, None, &v("0.12.0")).is_empty());
        assert!(notes_since(&releases, Some(&v("0.11.0")), &v("0.11.0")).is_empty());
        // Order doesn't depend on the file's.
        let mut reversed = releases.clone();
        reversed.reverse();
        assert_eq!(
            names(notes_since(&reversed, Some(&v("0.8.0")), &v("0.11.0"))),
            ["0.11.0", "0.10.0", "0.9.0"]
        );
    }

    #[test]
    fn launch_rules() {
        let cur = v("0.11.0");
        assert_eq!(on_launch(None, &cur, false), Launch::FreshInstall);
        assert_eq!(on_launch(None, &cur, true), Launch::Upgrade { from: None });
        assert_eq!(on_launch(Some(&v("0.11.0")), &cur, true), Launch::Same);
        assert_eq!(on_launch(Some(&v("0.12.0")), &cur, true), Launch::Downgrade);
        assert_eq!(
            on_launch(Some(&v("0.11.0-rc.1")), &cur, false),
            Launch::Upgrade {
                from: Some(v("0.11.0-rc.1"))
            }
        );
        assert_eq!(
            on_launch(Some(&v("0.9.0")), &cur, true),
            Launch::Upgrade {
                from: Some(v("0.9.0"))
            }
        );
    }

    #[test]
    fn the_stored_version_is_read_leniently_and_keeps_other_fields() {
        assert_eq!(
            last_seen_from_json(r#"{"lastSeenVersion":"0.10.0"}"#),
            Some(v("0.10.0"))
        );
        assert_eq!(last_seen_from_json(r#"{"lastSeenVersion":10}"#), None);
        assert_eq!(last_seen_from_json(r#"{"lastSeenVersion":"soon"}"#), None);
        assert_eq!(last_seen_from_json("[1]"), None);
        assert_eq!(last_seen_from_json("not json"), None);

        let json = last_seen_to_json(
            Some(r#"{"later":true,"lastSeenVersion":"0.9.0"}"#),
            &v("0.10.0"),
        );
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["later"], Value::Bool(true));
        assert_eq!(value["lastSeenVersion"], "0.10.0");
        assert_eq!(
            last_seen_to_json(Some("garbage"), &v("1.0.0")),
            r#"{"lastSeenVersion":"1.0.0"}"#
        );
    }

    #[test]
    fn files_in_the_config_dir() {
        let dir = std::env::temp_dir().join(format!("boa-whats-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!used_before(&dir), "missing dir");
        assert_eq!(load_last_seen(&dir), None);
        save_last_seen(&dir, &v("0.10.0")).unwrap();
        assert_eq!(load_last_seen(&dir), Some(v("0.10.0")));
        assert!(
            !used_before(&dir),
            "whats-new.json alone isn't a sign of use"
        );
        std::fs::write(dir.join("prefs.json"), "{}").unwrap();
        assert!(used_before(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The repo's CHANGELOG.md parses, has bullets for the version being
    /// built (what the app shows after updating to it) and lists releases
    /// newest first.
    #[test]
    fn the_changelog_has_notes_for_this_version() {
        let releases = parse(CHANGELOG);
        let current = v(env!("CARGO_PKG_VERSION"));
        let release =
            find(&releases, &current).expect("CHANGELOG.md has a section for this version");
        assert!(
            release.has_items(),
            "CHANGELOG.md's {current} section has no bullets"
        );
        let versions: Vec<&Version> = releases.iter().map(|r| &r.version).collect();
        let mut sorted = versions.clone();
        sorted.sort_by(|a, b| b.cmp(a));
        sorted.dedup();
        assert_eq!(versions, sorted, "newest first, each version once");
    }
}
