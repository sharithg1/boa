//! Fixtures for testing an app's updater against a local feed (feature
//! `updater-test-support`; kit's own tests use them too).
//!
//! The key and signatures below are a THROWAWAY minisign key generated with
//! `tauri signer generate` for these tests (password "throwaway"); it signs
//! nothing else. [`PAYLOAD`] was signed with `tauri signer sign`, once with
//! `--app-version 1.2.3` ([`SIG_V`]) and once without ([`SIG_NO_VERSION`]).

use std::io::{BufRead as _, BufReader, Write as _};
use std::net::TcpListener;

/// The throwaway public key.
pub const TEST_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEM2MEE5NkFGMTUwNDVDODkKUldTSlhBUVZyNVlLeGczMGI1MThQSSthK1lHS0tBNzQyVGxSQkx3djZEZUJ0aVE3OXp4cEt2MnQK";
/// What the signatures below cover (signed bytes: don't edit).
pub const PAYLOAD: &[u8] = b"boa updater test payload\n";
/// [`PAYLOAD`] signed for version 1.2.3.
pub const SIG_V: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTSlhBUVZyNVlLeG5RZGdSTE5sbEQxbnMySDFNL3dWaFBrWER0TlpHbktNeXIxYzVGdi9LazV5TjlqNGpOS0pLOWdRQ1NrRjFGMnF5YmJyaUFNMzVVU0NJN2JoNDNabkFrPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk1Njc2NDgwCWZpbGU6cGF5bG9hZC5iaW4JdmVyc2lvbjoxLjIuMwpVZWtRQkQ0TXg4OFc0ZzRoaUdiNG15cmFnTHJMUXFlTytZZzB5SC9iRnpjN0tuSEZuVDRaQjlaU3VpbDhSUi9PZ2NhK1FjbFFaQ3Zxb09mbWR0YXdBdz09Cg==";
/// [`PAYLOAD`] signed without a version.
pub const SIG_NO_VERSION: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTSlhBUVZyNVlLeGdvN29keVVnZ3FnaDEyT1hCRlJTVi9OeE5tL2RIdUE1SlVpaWpWMmt5ZzFDaDdBZUw3eCtaSnZSV05QU1UyWU9vTEZoeUFFR016a05qaVM1WUZmYlFZPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk1Njc2NDczCWZpbGU6cGF5bG9hZC5iaW4KQWZqVWl0Zy9jN2E3VzdXV2pXVk1Kb3NEeWd5bUFaaC9SUVdEOUdFZVZvcTI0VnVHMElYR1M2eEU1ek1Mc2d5R01uUnpJRk9VWHVZWTVOTUk5a1JOQkE9PQo=";
/// Another minisign public key (RFC 8032's first Ed25519 test key, key id
/// 0123456789ABCDEF): signatures by the throwaway key must not pass with it.
pub const OTHER_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDAxMjM0NTY3ODlBQkNERUYKUldUdnphdUpaMFVqQWRkYW1BR0NzUXEzMVV2KzA4bGtCem9PNFhMejJxWWpKYThDR21qM0IxRWEK";

/// A local HTTP server ([`serve`]).
#[derive(Debug)]
pub struct Server {
    /// `http://127.0.0.1:<port>`.
    pub base: String,
}

/// Serves `routes` (path → (status, body)) on 127.0.0.1 for the rest of
/// the test process; other paths answer 404.
pub fn serve(routes: Vec<(&'static str, u16, Vec<u8>)>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            if reader.read_line(&mut request).is_err() {
                continue;
            }
            // Skip the headers.
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            let path = request.split_whitespace().nth(1).unwrap_or("").to_owned();
            let (status, body) = routes
                .iter()
                .find(|(p, _, _)| *p == path)
                .map(|(_, s, b)| (*s, b.clone()))
                .unwrap_or((404, b"not found".to_vec()));
            let head = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        }
    });
    Server { base }
}

/// A two-platform `latest.json` announcing `version`, with `{base}/{file}`
/// and `sig` as the download for both Macs.
pub fn manifest(base: &str, version: &str, file: &str, sig: &str) -> Vec<u8> {
    serde_json::json!({
        "version": version,
        "notes": "https://example.com/releases/tag/v1.2.3",
        "pub_date": "2026-11-20T10:00:00Z",
        "platforms": {
            "darwin-aarch64": { "url": format!("{base}/{file}"), "signature": sig },
            "darwin-x86_64": { "url": format!("{base}/{file}"), "signature": sig },
        }
    })
    .to_string()
    .into_bytes()
}
