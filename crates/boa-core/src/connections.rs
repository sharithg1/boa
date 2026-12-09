//! Saved connections: their settings and (for now) their passwords in
//! `<app config dir>/connections.json`. The file is written owner-only (0600)
//! on Unix, but passwords are stored in plain text.

use crate::error::CmdResult;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SslMode {
    Disable,
    /// TLS when the server offers it; certificates are not verified (libpq `prefer`).
    #[default]
    Prefer,
    /// TLS required; certificates are not verified (libpq `require`).
    Require,
    /// TLS required, certificate chain and host name verified.
    VerifyFull,
}

/// What kind of server a connection talks to.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "kebab-case")]
pub enum DbKind {
    #[default]
    Postgres,
    Redis,
    Snowflake,
}

impl DbKind {
    pub const ALL: [DbKind; 3] = [DbKind::Postgres, DbKind::Redis, DbKind::Snowflake];

    /// Product name (`PostgreSQL`, `Redis`, `Snowflake`).
    pub fn label(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::Redis => "Redis",
            Self::Snowflake => "Snowflake",
        }
    }

    /// The server's port. Snowflake is reached over HTTPS (443); its
    /// connections have no host or port to set.
    pub fn default_port(self) -> u16 {
        match self {
            Self::Postgres => 5432,
            Self::Redis => 6379,
            Self::Snowflake => 443,
        }
    }

    /// Connections of this kind are set up with a host, a port and
    /// optionally an SSH tunnel (not Snowflake: an account over HTTPS).
    pub fn has_host(self) -> bool {
        self != Self::Snowflake
    }

    pub fn is_postgres(&self) -> bool {
        *self == Self::Postgres
    }

    pub fn is_redis(&self) -> bool {
        *self == Self::Redis
    }

    pub fn is_snowflake(&self) -> bool {
        *self == Self::Snowflake
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnConfig {
    pub id: String,
    pub name: String,
    /// The server kind. Absent in older files (and never written for
    /// PostgreSQL, so files stay readable by older versions): PostgreSQL.
    #[serde(default, skip_serializing_if = "DbKind::is_postgres")]
    pub kind: DbKind,
    /// Host name, IP, or a Unix socket directory (starting with `/`).
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Database to connect to first (and to list the others from).
    pub database: String,
    #[serde(default)]
    pub ssl_mode: SslMode,
    /// Sessions run with `default_transaction_read_only = on`.
    #[serde(default)]
    pub read_only: bool,
    /// Environment tag; `production` always confirms destructive statements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<Environment>,
    /// Colour shown wherever the connection is used (a palette name such as
    /// `red`); unset: the environment's colour.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// SSH tunnel to reach the server through (kept when disabled, so the
    /// fields survive turning it off and on again).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshTunnel>,
    /// Snowflake connections: account, warehouse, role and sign-in method
    /// (`host`, `port`, `ssl_mode` and `ssh` don't apply to them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snowflake: Option<SnowflakeSettings>,
}

impl ConnConfig {
    /// The database the connection opens first, as the server's database list
    /// names it: `database`, or for Redis `db<index>` (`database` holds the
    /// index), or for Snowflake the name as stored (`analytics` → `ANALYTICS`).
    pub fn default_database(&self) -> String {
        match self.kind {
            DbKind::Postgres => self.database.clone(),
            DbKind::Redis => crate::redis::default_db(self),
            DbKind::Snowflake => crate::sql::Dialect::Snowflake.object_name(&self.database),
        }
    }

    /// The SSH tunnel to connect through, when enabled (never for Snowflake).
    pub fn tunnel(&self) -> Option<&SshTunnel> {
        if !self.kind.has_host() {
            return None;
        }
        self.ssh.as_ref().filter(|t| t.enabled)
    }

    /// The Snowflake settings (defaults when absent).
    pub fn snowflake(&self) -> SnowflakeSettings {
        self.snowflake.clone().unwrap_or_default()
    }
}

/// How a Snowflake connection signs in. The connection's stored password is
/// the password, or the private key's passphrase (key pair).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SnowflakeAuth {
    /// Key-pair (JWT) with a PKCS#8 private key file.
    #[default]
    KeyPair,
    /// SSO in the web browser (`externalbrowser`).
    Browser,
    /// User name and password (being phased out for people by Snowflake).
    Password,
}

impl SnowflakeAuth {
    pub const ALL: [SnowflakeAuth; 3] = [Self::KeyPair, Self::Browser, Self::Password];

    pub fn label(self) -> &'static str {
        match self {
            Self::KeyPair => "Key pair",
            Self::Browser => "Browser SSO",
            Self::Password => "Password",
        }
    }
}

/// A Snowflake connection's own settings. Empty fields are not written.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SnowflakeSettings {
    /// Account identifier (`myorg-myaccount`, or a locator such as
    /// `xy12345.us-east-1`); a pasted URL is accepted too.
    #[serde(default)]
    pub account: String,
    /// Unset: the user's default warehouse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warehouse: Option<String>,
    /// Unset: the user's default role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default)]
    pub auth: SnowflakeAuth,
    /// PKCS#8 PEM private key for [`SnowflakeAuth::KeyPair`] (`~` expands).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_key_path: Option<String>,
}

/// An SSH tunnel (DataGrip's SSH/SSL tab), run with the system `ssh` (see
/// `crate::ssh`), so `~/.ssh/config` (host aliases, `ProxyJump`), the agent
/// and `known_hosts` apply. No SSH password or passphrase is stored.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub struct SshTunnel {
    #[serde(default)]
    pub enabled: bool,
    /// SSH server: a host name, IP or `~/.ssh/config` host alias.
    #[serde(default)]
    pub host: String,
    /// Unset: 22, or the `Port` from `~/.ssh/config`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// Empty: the `User` from `~/.ssh/config`, or the login name.
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub auth: SshAuth,
    /// Private key for `SshAuth::KeyFile` (ssh expands `~`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_file: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SshAuth {
    /// The SSH agent and the keys ssh finds itself (`~/.ssh/config`, `~/.ssh/id_*`).
    #[default]
    Agent,
    /// A private key file (`ssh -i`); one with a passphrase must be in the agent.
    KeyFile,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Environment {
    Development,
    Test,
    Staging,
    Production,
}

/// A connection as the explorer lists it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedConnection {
    #[serde(flatten)]
    pub config: ConnConfig,
    pub has_password: bool,
}

/// A connection as stored in the file.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Stored {
    #[serde(flatten)]
    config: ConnConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    password: Option<String>,
}

fn file(dir: &Path) -> PathBuf {
    dir.join("connections.json")
}

fn load(dir: &Path) -> CmdResult<Vec<Stored>> {
    match std::fs::read(file(dir)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn store(dir: &Path, list: &[Stored]) -> CmdResult<()> {
    std::fs::create_dir_all(dir)?;
    // Write then rename, so a crash never leaves a half-written file.
    let tmp = dir.join("connections.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(list)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(tmp, file(dir))?;
    Ok(())
}

pub fn list(dir: &Path) -> CmdResult<Vec<SavedConnection>> {
    Ok(load(dir)?
        .into_iter()
        .map(|s| SavedConnection {
            has_password: s.password.is_some(),
            config: s.config,
        })
        .collect())
}

/// Adds or replaces (by id) a connection. `password`: `Some` stores it (when
/// `save_password`), `None` keeps the stored one; `save_password: false`
/// forgets it.
pub fn upsert(
    dir: &Path,
    config: ConnConfig,
    password: Option<String>,
    save_password: bool,
) -> CmdResult<()> {
    let mut list = load(dir)?;
    let idx = match list.iter().position(|s| s.config.id == config.id) {
        Some(i) => i,
        None => {
            list.push(Stored {
                config: config.clone(),
                password: None,
            });
            list.len() - 1
        }
    };
    let slot = &mut list[idx];
    slot.config = config;
    if !save_password {
        slot.password = None;
    } else if password.is_some() {
        slot.password = password;
    }
    store(dir, &list)
}

pub fn remove(dir: &Path, id: &str) -> CmdResult<()> {
    let mut list = load(dir)?;
    list.retain(|s| s.config.id != id);
    store(dir, &list)
}

/// A connection's settings and stored password.
pub fn get(dir: &Path, id: &str) -> CmdResult<Option<(ConnConfig, Option<String>)>> {
    Ok(load(dir)?
        .into_iter()
        .find(|s| s.config.id == id)
        .map(|s| (s.config, s.password)))
}

pub fn password(dir: &Path, id: &str) -> CmdResult<Option<String>> {
    Ok(get(dir, id)?.and_then(|(_, p)| p))
}

#[cfg(test)]
mod tests {
    use super::{ConnConfig, Environment, SshAuth, SshTunnel, SslMode, Stored, get, list, upsert};

    #[test]
    fn old_files_load_and_new_fields_round_trip() {
        // A file written before read-only / environment / colour existed.
        let old: Vec<Stored> = serde_json::from_str(
            r#"[{"id":"a","name":"A","host":"h","port":5432,"user":"u","database":"d","password":"p"}]"#,
        )
        .unwrap();
        let c = &old[0].config;
        assert!(!c.read_only);
        assert_eq!(c.environment, None);
        assert_eq!(c.color, None);
        assert_eq!(c.ssl_mode, SslMode::Prefer);

        let dir = std::env::temp_dir().join(format!("boa-conn-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = c.clone();
        config.read_only = true;
        config.environment = Some(Environment::Production);
        config.color = Some("red".into());
        upsert(&dir, config, Some("p".into()), true).unwrap();
        let (back, pw) = get(&dir, "a").unwrap().unwrap();
        assert!(back.read_only);
        assert_eq!(back.environment, Some(Environment::Production));
        assert_eq!(back.color.as_deref(), Some("red"));
        assert_eq!(pw.as_deref(), Some("p"));
        let json = String::from_utf8(std::fs::read(dir.join("connections.json")).unwrap()).unwrap();
        assert!(
            json.contains("\"readOnly\": true") && json.contains("\"environment\": \"production\"")
        );
        assert!(list(&dir).unwrap()[0].has_password);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ssh_tunnel_settings() {
        // Files without `ssh` load with no tunnel, and are written back without one.
        let old: Stored = serde_json::from_str(
            r#"{"id":"a","name":"A","host":"h","port":5432,"user":"u","database":"d"}"#,
        )
        .unwrap();
        assert_eq!(old.config.ssh, None);
        assert!(old.config.tunnel().is_none());
        assert!(!serde_json::to_string(&old).unwrap().contains("ssh"));

        // Only `enabled` and `host` given: the rest defaults.
        let c: ConnConfig = serde_json::from_str(
            r#"{"id":"a","name":"A","host":"h","port":5432,"user":"u","database":"d",
                "ssh":{"enabled":true,"host":"bastion"}}"#,
        )
        .unwrap();
        let t = c.tunnel().unwrap();
        assert_eq!(
            t,
            &SshTunnel {
                enabled: true,
                host: "bastion".into(),
                ..SshTunnel::default()
            }
        );
        assert_eq!(t.auth, SshAuth::Agent);

        // Every field round-trips; a disabled tunnel is kept but not used.
        let mut c = c.clone();
        c.ssh = Some(SshTunnel {
            enabled: false,
            host: "bastion.example.com".into(),
            port: Some(2222),
            user: "deploy".into(),
            auth: SshAuth::KeyFile,
            identity_file: Some("~/.ssh/id_ed25519".into()),
        });
        let json = serde_json::to_string(&c).unwrap();
        assert!(json.contains(r#""auth":"key-file""#) && json.contains(r#""identityFile":"#));
        let back: ConnConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.ssh, c.ssh);
        assert!(back.tunnel().is_none());
    }

    #[test]
    fn snowflake_settings_are_written_only_for_snowflake() {
        use super::{DbKind, SnowflakeAuth, SnowflakeSettings};
        let pg: Stored = serde_json::from_str(
            r#"{"id":"a","name":"A","host":"h","port":5432,"user":"u","database":"d"}"#,
        )
        .unwrap();
        let json = serde_json::to_string(&pg.config).unwrap();
        assert!(
            !json.contains("snowflake") && !json.contains("kind"),
            "{json}"
        );

        let mut sf: ConnConfig = pg.config.clone();
        sf.kind = DbKind::Snowflake;
        sf.snowflake = Some(SnowflakeSettings {
            account: "myorg-acct".into(),
            warehouse: Some("WH".into()),
            role: None,
            auth: SnowflakeAuth::KeyPair,
            private_key_path: Some("~/k.p8".into()),
        });
        let json = serde_json::to_string(&sf).unwrap();
        assert!(json.contains(r#""kind":"snowflake""#), "{json}");
        assert!(
            json.contains(r#""snowflake":{"account":"myorg-acct","warehouse":"WH","auth":"key-pair","privateKeyPath":"~/k.p8"}"#),
            "{json}"
        );
        let back: ConnConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.kind, DbKind::Snowflake);
        assert_eq!(back.snowflake, sf.snowflake);
    }
}
