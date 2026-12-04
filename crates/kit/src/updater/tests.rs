//! Signature checks, the feed over HTTP, unpacking and the bundle swap,
//! with the throwaway key of [`super::test_support`].

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use super::test_support::*;
use super::*;

const CONFIG: UpdaterConfig = UpdaterConfig {
    name: "Test",
    user_agent: "Test/1.0 (updater)",
    env_prefix: "KIT_UPDATER_TEST_",
};

// ── Signatures ───────────────────────────────────────────────────────────

#[test]
fn accepts_a_good_signature_for_the_announced_version() {
    verify_signature(PAYLOAD, SIG_V, TEST_PUBKEY, "1.2.3", true).unwrap();
    // Spelled differently, same SemVer.
    verify_signature(PAYLOAD, SIG_V, TEST_PUBKEY, "v1.2.3", true).unwrap();
    // latest.json written by jq --rawfile keeps a trailing newline.
    verify_signature(PAYLOAD, &format!("{SIG_V}\n"), TEST_PUBKEY, "1.2.3", true).unwrap();
}

#[test]
fn rejects_tampered_data() {
    let mut data = PAYLOAD.to_vec();
    data[0] ^= 1;
    let err = verify_signature(&data, SIG_V, TEST_PUBKEY, "1.2.3", true).unwrap_err();
    assert!(matches!(err, Error::Signature(_)), "{err}");
    let mut longer = PAYLOAD.to_vec();
    longer.push(b'x');
    assert!(matches!(
        verify_signature(&longer, SIG_V, TEST_PUBKEY, "1.2.3", true),
        Err(Error::Signature(_))
    ));
}

#[test]
fn rejects_a_signature_from_another_key() {
    // Signed with the throwaway key, checked against another one.
    let err = verify_signature(PAYLOAD, SIG_V, OTHER_PUBKEY, "1.2.3", true).unwrap_err();
    assert!(matches!(err, Error::Signature(_)), "{err}");
}

#[test]
fn rejects_a_signature_for_another_version() {
    let err = verify_signature(PAYLOAD, SIG_V, TEST_PUBKEY, "1.2.4", true).unwrap_err();
    assert!(
        matches!(&err, Error::SignedVersion { signed, announced } if signed == "1.2.3" && announced == "1.2.4"),
        "{err}"
    );
    // Even when a version is not required, a present one must match.
    assert!(verify_signature(PAYLOAD, SIG_V, TEST_PUBKEY, "9.9.9", false).is_err());
}

#[test]
fn a_signature_without_a_version_passes_only_when_not_required() {
    assert!(matches!(
        verify_signature(PAYLOAD, SIG_NO_VERSION, TEST_PUBKEY, "1.2.3", true),
        Err(Error::MissingSignedVersion)
    ));
    verify_signature(PAYLOAD, SIG_NO_VERSION, TEST_PUBKEY, "1.2.3", false).unwrap();
}

#[test]
fn rejects_garbage_keys_and_signatures() {
    for (sig, key) in [
        ("not base64!", TEST_PUBKEY),
        ("", TEST_PUBKEY),
        (SIG_V, "not base64!"),
        (SIG_V, ""),
        // base64 of text that is no minisign file
        ("aGVsbG8=", TEST_PUBKEY),
        (SIG_V, "aGVsbG8="),
    ] {
        assert!(
            matches!(
                verify_signature(PAYLOAD, sig, key, "1.2.3", false),
                Err(Error::Signature(_))
            ),
            "{sig:?} / {key:?}"
        );
    }
}

#[test]
fn reads_the_signed_version() {
    assert_eq!(
        signed_version("timestamp:1794797536\tfile:App.app.tar.gz\tversion:0.2.1"),
        Some("0.2.1")
    );
    assert_eq!(signed_version("timestamp:1\tfile:x"), None);
    assert_eq!(signed_version(""), None);
}

// ── The feed over HTTP ───────────────────────────────────────────────────

#[test]
fn checks_the_feed_and_downloads_a_verified_update() {
    // Two servers: the downloads, and a feed whose manifests point at them.
    let files = serve(vec![
        ("/App.app.tar.gz", 200, PAYLOAD.to_vec()),
        (
            "/tampered.app.tar.gz",
            200,
            b"boa updater test payloaD\n".to_vec(),
        ),
    ]);
    let feed = serve(vec![
        (
            "/latest.json",
            200,
            manifest(&files.base, "1.2.3", "App.app.tar.gz", SIG_V),
        ),
        (
            "/tampered.json",
            200,
            manifest(&files.base, "1.2.3", "tampered.app.tar.gz", SIG_V),
        ),
        (
            "/lying.json",
            200,
            manifest(&files.base, "1.2.4", "App.app.tar.gz", SIG_V),
        ),
        ("/none.json", 204, Vec::new()),
        ("/html.json", 200, b"<html>rate limited</html>".to_vec()),
    ]);

    // latest.json → this Mac's download URL.
    let update = CONFIG
        .check(&format!("{}/latest.json", feed.base), "1.2.2", "aarch64")
        .unwrap()
        .unwrap();
    assert_eq!(update.version, "1.2.3");
    assert_eq!(update.url, format!("{}/App.app.tar.gz", files.base));
    assert_eq!(update.target, "darwin-aarch64");
    // Same version: nothing to do.
    assert!(
        CONFIG
            .check(&format!("{}/latest.json", feed.base), "1.2.3", "x86_64")
            .unwrap()
            .is_none()
    );
    // 204: nothing to do.
    assert!(
        CONFIG
            .check(&format!("{}/none.json", feed.base), "1.0.0", "aarch64")
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        CONFIG.check(&format!("{}/html.json", feed.base), "1.0.0", "aarch64"),
        Err(Error::Manifest(_))
    ));
    assert!(matches!(
        CONFIG.check(&format!("{}/missing.json", feed.base), "1.0.0", "aarch64"),
        Err(Error::Status { status: 404, .. })
    ));

    // Download + verify.
    let mut seen = Vec::new();
    let verified = CONFIG
        .download(&update, TEST_PUBKEY, |got, total| seen.push((got, total)))
        .unwrap();
    assert_eq!(verified.version(), "1.2.3");
    assert_eq!(verified.bytes(), PAYLOAD);
    assert_eq!(
        seen.last(),
        Some(&(PAYLOAD.len() as u64, Some(PAYLOAD.len() as u64)))
    );
    // Another key does not accept the throwaway signature.
    assert!(matches!(
        CONFIG.download(&update, OTHER_PUBKEY, |_, _| {}),
        Err(Error::Signature(_))
    ));

    // A tampered download is rejected.
    let tampered = CONFIG
        .check(&format!("{}/tampered.json", feed.base), "1.2.2", "aarch64")
        .unwrap()
        .unwrap();
    assert!(matches!(
        CONFIG.download(&tampered, TEST_PUBKEY, |_, _| {}),
        Err(Error::Signature(_))
    ));
    // A feed announcing another version than the one signed is rejected.
    let lying = CONFIG
        .check(&format!("{}/lying.json", feed.base), "1.2.2", "aarch64")
        .unwrap()
        .unwrap();
    assert!(matches!(
        CONFIG.download(&lying, TEST_PUBKEY, |_, _| {}),
        Err(Error::SignedVersion { .. })
    ));
}

#[test]
fn only_https_or_loopback_http() {
    for url in [
        "http://example.com/latest.json",
        "ftp://localhost/latest.json",
        "file:///tmp/latest.json",
    ] {
        assert!(
            matches!(
                CONFIG.check(url, "1.0.0", "aarch64"),
                Err(Error::InsecureUrl(_))
            ),
            "{url}"
        );
    }
    for url in [
        "http://localhost:1/x",
        "http://127.0.0.1:1/x",
        "http://[::1]:1/x",
        "https://example.com/x",
    ] {
        assert!(fetch::checked_url(url).is_ok(), "{url}");
    }
    // A manifest on https pointing at a plain-http download fails at check time.
    let feed = serve(vec![(
        "/latest.json",
        200,
        manifest("http://example.com", "9.0.0", "App.app.tar.gz", SIG_V),
    )]);
    assert!(matches!(
        CONFIG.check(&format!("{}/latest.json", feed.base), "1.0.0", "aarch64"),
        Err(Error::InsecureUrl(_))
    ));
}

#[test]
fn fills_the_endpoint_variables() {
    assert_eq!(
        resolve_endpoint(
            "https://h/{{target}}/{{arch}}/{{current_version}}/{{bundle_type}}",
            "0.6.1",
            "aarch64"
        ),
        "https://h/darwin/aarch64/0.6.1/app"
    );
    assert_eq!(
        resolve_endpoint("https://h/%7B%7Barch%7D%7D", "0.6.1", "x86_64"),
        "https://h/x86_64"
    );
    let plain = "https://example.com/releases/latest/download/latest.json";
    assert_eq!(resolve_endpoint(plain, "0.6.1", "x86_64"), plain);
}

// ── Unpacking and installing ─────────────────────────────────────────────

/// A `.app.tar.gz` laid out as the Tauri bundler writes it: one `App.app/`
/// folder, an executable, Info.plist and a resource.
fn app_tar_gz(marker: &str) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    let mut add = |path: &str, mode: u32, data: &[u8]| {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(mode);
        h.set_cksum();
        builder.append_data(&mut h, path, data).unwrap();
    };
    add(
        "App.app/Contents/Info.plist",
        0o644,
        format!("<plist><string>{marker}</string></plist>").as_bytes(),
    );
    add(
        "App.app/Contents/MacOS/app",
        0o755,
        format!("#!/bin/sh\necho {marker}\n").as_bytes(),
    );
    add("App.app/Contents/Resources/icon.icns", 0o644, b"icns");
    builder.into_inner().unwrap().finish().unwrap()
}

fn fake_app(dir: &Path, marker: &str) -> std::path::PathBuf {
    let app = dir.join("App.app");
    std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
    std::fs::write(app.join("Contents/Info.plist"), marker).unwrap();
    std::fs::write(app.join("Contents/MacOS/app"), marker).unwrap();
    std::fs::write(app.join("Contents/old-only"), "x").unwrap();
    app
}

#[test]
fn finds_the_bundle_of_an_executable() {
    assert_eq!(
        bundle_of_executable(Path::new("/Applications/App.app/Contents/MacOS/app")),
        Some("/Applications/App.app".into())
    );
    assert_eq!(
        bundle_of_executable(Path::new("/x/target/release/app")),
        None
    );
    assert_eq!(
        bundle_of_executable(Path::new("/x/App/Contents/MacOS/app")),
        None
    );
}

#[test]
fn installs_by_swapping_the_bundle() {
    let tmp = tempfile::tempdir().unwrap();
    let apps = tmp.path().join("Applications");
    std::fs::create_dir(&apps).unwrap();
    let app = fake_app(&apps, "old");
    let update = VerifiedUpdate::unverified_for_tests("1.2.3", app_tar_gz("new"));
    CONFIG.install(&update, &app).unwrap();

    let plist = std::fs::read_to_string(app.join("Contents/Info.plist")).unwrap();
    assert_eq!(plist, "<plist><string>new</string></plist>");
    let exe = app.join("Contents/MacOS/app");
    assert!(std::fs::read_to_string(&exe).unwrap().contains("echo new"));
    assert_eq!(exe.metadata().unwrap().permissions().mode() & 0o777, 0o755);
    assert!(app.join("Contents/Resources/icon.icns").is_file());
    // Nothing of the old bundle is left, in it or next to it.
    assert!(!app.join("Contents/old-only").exists());
    let siblings: Vec<_> = std::fs::read_dir(&apps)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(siblings, vec![std::ffi::OsString::from("App.app")]);
    // Readable by everyone, like any app bundle.
    assert_eq!(app.metadata().unwrap().permissions().mode() & 0o777, 0o755);
}

#[test]
fn a_bad_archive_leaves_the_bundle_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let app = fake_app(tmp.path(), "old");
    for bytes in [
        b"not a tarball".to_vec(),
        app_tar_gz("new")[..60].to_vec(),
        Vec::new(),
    ] {
        let update = VerifiedUpdate::unverified_for_tests("1.2.3", bytes);
        assert!(CONFIG.install(&update, &app).is_err());
        assert_eq!(
            std::fs::read_to_string(app.join("Contents/Info.plist")).unwrap(),
            "old"
        );
        assert!(app.join("Contents/old-only").exists());
    }
    let missing = tmp.path().join("Nope.app");
    let update = VerifiedUpdate::unverified_for_tests("1.2.3", app_tar_gz("new"));
    assert!(CONFIG.install(&update, &missing).is_err());
    assert!(!missing.exists());
}

#[test]
fn a_bundle_in_a_read_only_folder_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let apps = tmp.path().join("Applications");
    std::fs::create_dir(&apps).unwrap();
    let app = fake_app(&apps, "old");
    std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o555)).unwrap();
    let update = VerifiedUpdate::unverified_for_tests("1.2.3", app_tar_gz("new"));
    let result = CONFIG.install(&update, &app);
    std::fs::set_permissions(&apps, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        matches!(&result, Err(Error::PermissionDenied { app: "Test", bundle }) if bundle == &app),
        "{result:?}"
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .starts_with("Test can't replace "),
    );
    assert_eq!(
        std::fs::read_to_string(app.join("Contents/Info.plist")).unwrap(),
        "old"
    );
}

/// A raw tar entry: path, type, link target, contents.
type RawEntry<'a> = (&'a str, tar::EntryType, &'a str, &'a [u8]);

/// Raw tar entries (the tar crate's Builder refuses unsafe paths).
fn raw_tar_gz(entries: &[RawEntry<'_>]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (path, kind, link, data) in entries {
        let mut h = tar::Header::new_gnu();
        let name = &mut h.as_gnu_mut().unwrap().name;
        name[..path.len()].copy_from_slice(path.as_bytes());
        h.set_entry_type(*kind);
        h.set_mode(0o755);
        h.set_size(data.len() as u64);
        if !link.is_empty() {
            let l = &mut h.as_gnu_mut().unwrap().linkname;
            l[..link.len()].copy_from_slice(link.as_bytes());
        }
        h.set_cksum();
        builder.append(&h, *data).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

#[test]
fn unpack_refuses_what_is_not_a_plain_bundle() {
    use tar::EntryType::{Regular, Symlink};
    let base: Vec<RawEntry<'_>> = vec![
        ("App.app/Contents/Info.plist", Regular, "", b"p"),
        ("App.app/Contents/MacOS/app", Regular, "", b"x"),
    ];
    let ok = raw_tar_gz(&base);
    let tmp = tempfile::tempdir().unwrap();
    unpack(&ok, &tmp.path().join("ok.app")).unwrap();

    let cases: Vec<(&str, Vec<RawEntry<'_>>)> = vec![
        (
            "parent dir",
            vec![("App.app/../../evil", Regular, "", b"x")],
        ),
        ("absolute", vec![("/etc/evil", Regular, "", b"x")]),
        (
            "link out",
            vec![("App.app/Contents/Frameworks", Symlink, "../../../..", b"")],
        ),
        (
            "absolute link",
            vec![("App.app/Contents/x", Symlink, "/etc", b"")],
        ),
        (
            "two roots",
            vec![("Other.app/Contents/x", Regular, "", b"x")],
        ),
        (
            "device",
            vec![("App.app/Contents/dev", tar::EntryType::Char, "", b"")],
        ),
    ];
    for (i, (what, extra)) in cases.into_iter().enumerate() {
        let mut entries = base.clone();
        entries.extend(extra);
        let dest = tmp.path().join(format!("bad{i}.app"));
        assert!(
            matches!(unpack(&raw_tar_gz(&entries), &dest), Err(Error::Archive(_))),
            "{what}"
        );
    }
    // A link that stays inside the bundle is fine (frameworks have them).
    let mut entries = base.clone();
    entries.push((
        "App.app/Contents/Resources/link",
        Symlink,
        "../Info.plist",
        b"",
    ));
    unpack(&raw_tar_gz(&entries), &tmp.path().join("links.app")).unwrap();
    // No Info.plist: not a bundle.
    let only_exe = raw_tar_gz(&base[1..]);
    assert!(matches!(
        unpack(&only_exe, &tmp.path().join("noplist.app")),
        Err(Error::Archive(_))
    ));
    assert!(!tmp.path().join("etc").exists());
    assert!(!tmp.path().join("evil").exists());
}
