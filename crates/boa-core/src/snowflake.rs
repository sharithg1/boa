//! Snowflake connections (`snowflake-connector-rs`, MIT): one signed-in
//! session per saved connection, the explorer read from `SHOW` commands,
//! console statements with paging and cancel, `GET_DDL`, and CSV export.
//!
//! **One session per connection.** Signing in is a round trip (and, with
//! browser SSO, a browser tab), so each connection signs in once and every
//! database shares that session. The session expires after about four hours
//! (the driver renews its token until then); a call that finds it expired
//! signs in again and retries once, so expiry looks like a short reconnect.
//!
//! **Explorer reads** (`SHOW … IN DATABASE / SCHEMA`, `GET_DDL`,
//! `CURRENT_VERSION()`) name everything fully and need no running warehouse,
//! so they never queue behind a statement and don't spend credits.
//!
//! **Statements** depend on the session's current database (`USE DATABASE`
//! before a statement whose database differs), so a connection runs one at a
//! time, in arrival order ([`crate::pg::wait_turn`]), across all of its
//! databases. A [`CancelHandle`] cancels one while it waits or runs
//! (Snowflake aborts it by its request id).
//!
//! **Paging** (Snowflake has no cursors): a run reads result partitions
//! until it has the page plus one row, then stops downloading. Later pages of
//! the same statement read the stored result with `RESULT_SCAN('<query
//! id>')` and LIMIT / OFFSET instead of running the statement again (falling
//! back to a re-run when the result is gone).
//!
//! **Read-only connections:** Snowflake has no read-only session setting,
//! so statements that may write ([`crate::sql::guard::snowflake_write`]) are
//! refused before anything is sent. A read-only role is the real safeguard.
//!
//! Phase 2, not here: Manual transaction mode, grid edits (`unsupported`);
//! explicit transactions are refused.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use snowflake_connector_rs::{
    AuthConfig, CellValue, Client, ClientConfig, ColumnType, ErrorKind, ExternalBrowserConfig,
    KeyPairConfig, PasswordConfig, QueryCanceller, QueryConfig, ResultCursor, Session,
    SessionConfig, VectorValue,
};

use crate::connections::{ConnConfig, SnowflakeAuth};
use crate::error::{CmdError, CmdResult, UNREACHABLE};
use crate::grid::csv::{CsvDelimiter, csv_line};
use crate::model::{
    Column, Constraint, ConstraintKind, ForeignRef, QueryResult, ResultColumn, Schema, Table,
    TableKind, Value,
};
use crate::pg::{
    CancelHandle, ConnectInfo, CsvOptions, ExportProgress, ExportResult, PingInfo, cancelled_error,
    temp_path, wait_turn,
};
use crate::sql::Dialect;
use crate::sql::guard::{snowflake_opens_tx, snowflake_write};
use crate::sql::split_statements_in;
use crate::tx::TxState;

const SF: Dialect = Dialect::Snowflake;

/// How long a key-pair sign-in may take.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);
/// Browser SSO (the driver waits 60 s for the browser's answer) and
/// passwords (with MFA, Snowflake waits for the Duo push to be approved).
const INTERACTIVE_LOGIN_TIMEOUT: Duration = Duration::from_secs(75);
/// How long `ping` waits.
const PING_TIMEOUT: Duration = Duration::from_secs(10);
/// The driver's own wait for a statement's answer. Statements may run long;
/// the console cancels them, not a client timeout.
const QUERY_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);
/// How many statements' query ids are kept for paging, per connection.
const RESULT_IDS: usize = 64;
/// VARCHAR's and BINARY's default (largest) lengths: shown without a length.
const MAX_TEXT: u32 = 16_777_216;
const MAX_BINARY: u32 = 8_388_608;

// ── Settings ─────────────────────────────────────────────────────────────

/// The account identifier the driver wants (`myorg-myaccount`,
/// `xy12345.us-east-1`), also from a pasted URL or host name
/// (`https://myorg-myaccount.snowflakecomputing.com/`).
pub fn normalize_account(input: &str) -> String {
    let mut a = input.trim();
    for scheme in ["https://", "http://"] {
        if a.len() >= scheme.len() && a[..scheme.len()].eq_ignore_ascii_case(scheme) {
            a = &a[scheme.len()..];
        }
    }
    let a = a.split(['/', '?', '#']).next().unwrap_or_default();
    let a = match a.to_ascii_lowercase().find(".snowflakecomputing.") {
        Some(i) => &a[..i],
        None => a,
    };
    a.trim_end_matches('.').to_owned()
}

/// How the app shows a Snowflake connection's address (the title bar,
/// "Copy connection string"): `snowflake://user@account/DATABASE`. Not a
/// URL Boa reads back (no paste for Snowflake yet).
pub fn connection_url(user: &str, account: &str, database: &str) -> String {
    let account = normalize_account(account);
    let user = user.trim();
    let at = if user.is_empty() {
        String::new()
    } else {
        format!("{user}@")
    };
    format!("snowflake://{at}{account}/{database}")
}

/// `~/x` → `$HOME/x`.
pub fn expand_home(path: &str) -> PathBuf {
    let path = path.trim();
    match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

// ── Values and types ─────────────────────────────────────────────────────

/// A result column's type as Snowflake names it, from the driver's tag
/// (`fixed`, `text`, `timestamp_ntz`, …): `NUMBER(38,0)`, `VARCHAR`,
/// `TIMESTAMP_NTZ(9)`, `VARIANT`. The grid reads value kinds from these.
pub fn type_name(
    tag: &str,
    precision: Option<u8>,
    scale: Option<u8>,
    length: Option<u32>,
) -> String {
    let upper = tag.to_ascii_uppercase();
    let sized = |name: &str, max: u32| match length {
        Some(n) if n < max => format!("{name}({n})"),
        _ => name.to_owned(),
    };
    match tag.to_ascii_lowercase().as_str() {
        "fixed" | "number" => match (precision, scale) {
            (Some(p), s) => format!("NUMBER({p},{})", s.unwrap_or(0)),
            _ => "NUMBER".into(),
        },
        "real" | "float" | "double" => "FLOAT".into(),
        "text" | "varchar" | "string" => sized("VARCHAR", MAX_TEXT),
        "binary" => sized("BINARY", MAX_BINARY),
        "time" | "timestamp_ntz" | "timestamp_ltz" | "timestamp_tz" => match scale {
            Some(s) => format!("{upper}({s})"),
            None => upper,
        },
        _ => upper,
    }
}

/// A driver column type as [`type_name`].
fn column_type(ty: &ColumnType) -> String {
    type_name(ty.as_str(), ty.precision(), ty.scale(), ty.length())
}

/// A column's type from `SHOW COLUMNS`' `data_type`, a JSON object such as
/// `{"type":"FIXED","precision":38,"scale":0,"nullable":true}`: the type
/// name and whether it is nullable. Anything else is shown as it is.
pub fn show_column_type(data_type: &str) -> (String, Option<bool>) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(data_type) else {
        return (data_type.to_owned(), None);
    };
    let Some(tag) = v.get("type").and_then(|t| t.as_str()) else {
        return (data_type.to_owned(), None);
    };
    let num = |k: &str| v.get(k).and_then(serde_json::Value::as_u64);
    let nullable = v.get("nullable").and_then(serde_json::Value::as_bool);
    let ty = if tag.eq_ignore_ascii_case("vector") {
        let elem = ["vectorElementType", "elementType"]
            .iter()
            .find_map(|k| v.get(*k).and_then(|t| t.as_str()));
        match (elem, num("dimension")) {
            (Some(e), Some(d)) => format!("VECTOR({}, {d})", e.to_ascii_uppercase()),
            _ => "VECTOR".into(),
        }
    } else {
        type_name(
            tag,
            num("precision").and_then(|n| u8::try_from(n).ok()),
            num("scale").and_then(|n| u8::try_from(n).ok()),
            num("length").and_then(|n| u32::try_from(n).ok()),
        )
    };
    (ty, nullable)
}

/// A float as Snowflake shows it: plain digits, exponents for very large
/// and very small values, `NaN`, `inf`, `-inf`.
fn float_text(f: f64) -> String {
    if f.is_nan() {
        "NaN".into()
    } else if f.is_infinite() {
        if f > 0.0 { "inf" } else { "-inf" }.into()
    } else if f != 0.0 && !(1e-6..1e16).contains(&f.abs()) {
        format!("{f:e}")
    } else {
        f.to_string()
    }
}

/// One cell as the grid's text (`None`: NULL). VARIANT / OBJECT / ARRAY and
/// VECTOR are compact JSON (the JSON viewer opens them), BINARY upper-case
/// hex (Snowflake's default output), timestamps with their offset (LTZ in
/// UTC), GEOGRAPHY / GEOMETRY as the server's text.
pub fn cell_text(v: &CellValue) -> Value {
    Some(match v {
        CellValue::Null => return None,
        CellValue::Boolean(b) => b.to_string(),
        CellValue::Integer(i) => i.to_string(),
        CellValue::Float(f) => float_text(*f),
        CellValue::Decimal(d) => d.raw().to_owned(),
        CellValue::String(s) => s.clone(),
        CellValue::Date(d) => d.format("%Y-%m-%d").to_string(),
        CellValue::Time(t) => t.format("%H:%M:%S%.f").to_string(),
        CellValue::TimestampNtz(t) => t.format("%Y-%m-%d %H:%M:%S%.f").to_string(),
        CellValue::TimestampLtz(t) => t.format("%Y-%m-%d %H:%M:%S%.f %:z").to_string(),
        CellValue::TimestampTz(t) => t.format("%Y-%m-%d %H:%M:%S%.f %:z").to_string(),
        CellValue::Json(j) => j.to_string(),
        CellValue::Binary(b) => b.as_bytes().iter().map(|x| format!("{x:02X}")).collect(),
        CellValue::Vector(VectorValue::Int(v)) => {
            let items: Vec<String> = v.as_slice().iter().map(i32::to_string).collect();
            format!("[{}]", items.join(","))
        }
        CellValue::Vector(VectorValue::Float(v)) => {
            let items: Vec<String> = v
                .as_slice()
                .iter()
                .map(|f| float_text(f64::from(*f)))
                .collect();
            format!("[{}]", items.join(","))
        }
        other => format!("{other:?}"),
    })
}

// ── SHOW results → the catalog ───────────────────────────────────────────

/// A `SHOW` command's result: its (lower-case) column names and rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShowRows {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
}

impl ShowRows {
    pub fn new(columns: &[&str], rows: Vec<Vec<Value>>) -> Self {
        Self {
            columns: columns.iter().map(|c| c.to_ascii_lowercase()).collect(),
            rows,
        }
    }

    /// Column `name` of `row` (None: NULL or no such column).
    pub fn get<'a>(&self, row: &'a [Value], name: &str) -> Option<&'a str> {
        let i = self.columns.iter().position(|c| c == name)?;
        row.get(i)?.as_deref()
    }

    /// Every row's column `name` (rows where it is NULL left out).
    fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.rows.iter().filter_map(move |r| self.get(r, name))
    }
}

fn number(s: Option<&str>) -> i64 {
    s.and_then(|s| s.trim().parse::<f64>().ok())
        .map_or(0, |f| f as i64)
}

/// `(A, B)`, names quoted as Snowflake needs.
fn name_list(names: &[String]) -> String {
    let q: Vec<String> = names.iter().map(|n| SF.quote_ident(n)).collect();
    format!("({})", q.join(", "))
}

/// Columns of `rows` for table `table`, ordered by `key_sequence`.
fn key_columns(
    rows: &ShowRows,
    table_col: &str,
    table: &str,
    column_col: &str,
) -> Vec<(i64, String)> {
    let mut out: Vec<(i64, String)> = rows
        .rows
        .iter()
        .filter(|r| rows.get(r, table_col) == Some(table))
        .filter_map(|r| {
            let col = rows.get(r, column_col)?.to_owned();
            Some((number(rows.get(r, "key_sequence")), col))
        })
        .collect();
    out.sort_by_key(|(seq, _)| *seq);
    out
}

/// A schema's catalog from `SHOW TABLES / VIEWS / COLUMNS / PRIMARY KEYS /
/// IMPORTED KEYS IN SCHEMA`. Snowflake has no indexes; its keys are
/// informational (not enforced) but shown like Postgres's.
pub fn schema_from_show(
    name: &str,
    tables: &ShowRows,
    views: &ShowRows,
    columns: &ShowRows,
    primary_keys: &ShowRows,
    foreign_keys: &ShowRows,
) -> Schema {
    let mut out: Vec<Table> = Vec::new();
    for r in &tables.rows {
        let Some(t) = tables.get(r, "name") else {
            continue;
        };
        out.push(Table {
            name: t.to_owned(),
            kind: TableKind::Table,
            rows: number(tables.get(r, "rows")),
            size_bytes: number(tables.get(r, "bytes")),
            ..Table::default()
        });
    }
    for v in views.values("name") {
        out.push(Table {
            name: v.to_owned(),
            kind: TableKind::View,
            ..Table::default()
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));

    for r in &columns.rows {
        let (Some(t), Some(c)) = (columns.get(r, "table_name"), columns.get(r, "column_name"))
        else {
            continue;
        };
        let Some(table) = out.iter_mut().find(|x| x.name == t) else {
            continue;
        };
        let (ty, nullable) = columns
            .get(r, "data_type")
            .map_or((String::new(), None), show_column_type);
        let nullable = nullable.unwrap_or_else(|| {
            !columns
                .get(r, "null?")
                .is_some_and(|n| n.eq_ignore_ascii_case("false") || n == "NOT_NULL")
        });
        table.columns.push(Column {
            name: c.to_owned(),
            ty,
            nullable,
            pk: false,
            default: columns
                .get(r, "default")
                .filter(|d| !d.is_empty())
                .map(str::to_owned),
        });
    }

    for table in &mut out {
        if table.kind == TableKind::View {
            continue;
        }
        let pk = key_columns(primary_keys, "table_name", &table.name, "column_name");
        if !pk.is_empty() {
            let cols: Vec<String> = pk.into_iter().map(|(_, c)| c).collect();
            for c in &mut table.columns {
                c.pk = cols.contains(&c.name);
            }
            let cname = primary_keys
                .rows
                .iter()
                .find(|r| primary_keys.get(r, "table_name") == Some(table.name.as_str()))
                .and_then(|r| primary_keys.get(r, "constraint_name"))
                .unwrap_or("PRIMARY KEY")
                .to_owned();
            table.constraints.push(Constraint {
                name: cname,
                kind: ConstraintKind::PrimaryKey,
                definition: format!("PRIMARY KEY {}", name_list(&cols)),
                columns: cols,
                references: None,
            });
        }
        // Foreign keys, one constraint per fk_name, columns by key_sequence.
        let mut fk_names: Vec<&str> = Vec::new();
        for r in &foreign_keys.rows {
            if foreign_keys.get(r, "fk_table_name") == Some(table.name.as_str())
                && let Some(n) = foreign_keys.get(r, "fk_name")
                && !fk_names.contains(&n)
            {
                fk_names.push(n);
            }
        }
        for fk in fk_names {
            let mut parts: Vec<(i64, String, String)> = Vec::new();
            let (mut ref_schema, mut ref_table) = (String::new(), String::new());
            for r in &foreign_keys.rows {
                if foreign_keys.get(r, "fk_table_name") != Some(table.name.as_str())
                    || foreign_keys.get(r, "fk_name") != Some(fk)
                {
                    continue;
                }
                ref_schema = foreign_keys
                    .get(r, "pk_schema_name")
                    .unwrap_or(name)
                    .to_owned();
                ref_table = foreign_keys
                    .get(r, "pk_table_name")
                    .unwrap_or_default()
                    .to_owned();
                parts.push((
                    number(foreign_keys.get(r, "key_sequence")),
                    foreign_keys
                        .get(r, "fk_column_name")
                        .unwrap_or_default()
                        .to_owned(),
                    foreign_keys
                        .get(r, "pk_column_name")
                        .unwrap_or_default()
                        .to_owned(),
                ));
            }
            parts.sort_by_key(|p| p.0);
            let local: Vec<String> = parts.iter().map(|p| p.1.clone()).collect();
            let remote: Vec<String> = parts.iter().map(|p| p.2.clone()).collect();
            table.constraints.push(Constraint {
                name: fk.to_owned(),
                kind: ConstraintKind::ForeignKey,
                definition: format!(
                    "FOREIGN KEY {} REFERENCES {} {}",
                    name_list(&local),
                    SF.qualified(&ref_schema, &ref_table),
                    name_list(&remote)
                ),
                columns: local,
                references: Some(ForeignRef {
                    schema: ref_schema,
                    table: ref_table,
                    columns: remote,
                }),
            });
        }
    }
    Schema {
        name: name.to_owned(),
        tables: out,
        ..Schema::default()
    }
}

/// `SHOW SCHEMAS`' names as the explorer lists them: `PUBLIC` first, then by
/// name; `INFORMATION_SCHEMA` left out (as Postgres's `information_schema`).
pub fn schema_names(show: &ShowRows) -> Vec<String> {
    let mut names: Vec<String> = show
        .values("name")
        .filter(|n| *n != "INFORMATION_SCHEMA")
        .map(str::to_owned)
        .collect();
    names.sort_by(|a, b| (a != "PUBLIC", a).cmp(&(b != "PUBLIC", b)));
    names
}

// ── Statements ───────────────────────────────────────────────────────────

/// The first word of a statement, lower-cased, after blanks, comments
/// (`--`, `//`, `/* */`) and opening parentheses.
pub fn leading_keyword(sql: &str) -> String {
    let b = sql.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            c if c.is_ascii_whitespace() || c == b'(' => i += 1,
            b'-' if b.get(i + 1) == Some(&b'-') => {
                i = sql[i..].find('\n').map_or(b.len(), |e| i + e);
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                i = sql[i..].find('\n').map_or(b.len(), |e| i + e);
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = sql[i + 2..].find("*/").map_or(b.len(), |e| i + 2 + e + 2);
            }
            _ => break,
        }
    }
    let end = sql[i..]
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .map_or(sql.len(), |e| i + e);
    sql[i..end].to_ascii_lowercase()
}

/// One statement that only returns rows, so its other pages can be read
/// again (and it can be exported): SELECT / WITH, SHOW, DESCRIBE, EXPLAIN, LIST.
pub fn is_query(sql: &str) -> bool {
    split_statements_in(sql, SF).len() == 1
        && snowflake_write(sql).is_none()
        && matches!(
            leading_keyword(sql).as_str(),
            "select" | "with" | "show" | "describe" | "desc" | "explain" | "list" | "ls"
        )
}

/// Page `limit` after `offset` of a stored result (one more row: are there more?).
pub fn result_scan_sql(query_id: &str, limit: usize, offset: usize) -> String {
    format!(
        "select * from table(result_scan({})) limit {} offset {offset}",
        SF.string_literal(Some(query_id)),
        limit.saturating_add(1)
    )
}

/// Collects one page of a streamed result: skips `skip` rows, then keeps
/// `limit` and one more (to know whether more follow).
#[derive(Debug)]
pub struct Pager {
    skip: usize,
    limit: usize,
    seen: usize,
    rows: Vec<Vec<Value>>,
}

impl Pager {
    pub fn new(skip: usize, limit: usize) -> Self {
        Self {
            skip,
            limit,
            seen: 0,
            rows: Vec::new(),
        }
    }

    /// Still short of the page and the row after it.
    pub fn wants_more(&self) -> bool {
        self.rows.len() <= self.limit
    }

    /// A whole partition of `n` rows falls before the page: skipped without
    /// decoding it. False when part of it is needed.
    pub fn skip_partition(&mut self, n: usize) -> bool {
        if self.seen + n <= self.skip {
            self.seen += n;
            true
        } else {
            false
        }
    }

    /// The next row (decoded only when it is kept).
    pub fn push(&mut self, row: impl FnOnce() -> Vec<Value>) {
        if self.seen >= self.skip && self.wants_more() {
            self.rows.push(row());
        }
        self.seen += 1;
    }

    /// The page's rows, and whether more followed.
    pub fn finish(mut self) -> (Vec<Vec<Value>>, bool) {
        let more = self.rows.len() > self.limit;
        self.rows.truncate(self.limit);
        (self.rows, more)
    }
}

// ── Errors ───────────────────────────────────────────────────────────────

fn session_expired() -> CmdError {
    CmdError {
        tx: Some(TxState::Idle),
        ..CmdError::code(
            "connection_lost",
            "The Snowflake session expired. Run it again to sign in again.",
        )
    }
}

/// A driver error as the app's: cancelled → 57014; network or timeout →
/// `unreachable`; an expired session → `connection_lost`; a server error with
/// Snowflake's message and code (`002003`) and the query id as detail.
pub(crate) fn cmd_error(e: snowflake_connector_rs::Error) -> CmdError {
    match e.kind() {
        ErrorKind::Cancelled => cancelled_error(),
        ErrorKind::Network | ErrorKind::Timeout => CmdError::code(UNREACHABLE, e.to_string()),
        ErrorKind::SessionExpired => session_expired(),
        ErrorKind::Auth => CmdError::code("28000", format!("Snowflake refused the sign-in: {e}")),
        ErrorKind::Server => CmdError {
            message: e
                .snowflake_message()
                .map_or_else(|| e.to_string(), str::to_owned),
            code: e.snowflake_code().map(str::to_owned),
            detail: e.query_id().map(|q| format!("Query ID: {q}")),
            tx: Some(TxState::Idle),
            ..CmdError::default()
        },
        _ => CmdError::msg(e.to_string()),
    }
}

/// A statement's network failure: the connection counts as lost (the
/// reconnect loop pings it).
fn lost(e: CmdError) -> CmdError {
    if e.code.as_deref() == Some(UNREACHABLE) {
        return CmdError {
            tx: Some(TxState::Idle),
            detail: Some(e.message),
            ..CmdError::code("connection_lost", "The connection to Snowflake was lost")
        };
    }
    e
}

fn read_only_error(what: &str) -> CmdError {
    CmdError {
        tx: Some(TxState::Idle),
        hint: Some(
            "Turn read-only off in the data source settings to write. For a real \
             safeguard, sign in with a role that can only read."
                .into(),
        ),
        ..CmdError::code(
            "read_only",
            format!("The connection is read-only: {what} may write, so nothing was run"),
        )
    }
}

fn unsupported(what: &str) -> CmdError {
    CmdError::code(
        "unsupported",
        format!("{what} is not available for Snowflake connections yet"),
    )
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

// ── Signing in ───────────────────────────────────────────────────────────

/// The driver's client for `config`; `password` is the password or the
/// private key's passphrase.
fn client(config: &ConnConfig, password: Option<&str>) -> CmdResult<Client> {
    let settings = config.snowflake();
    let account = normalize_account(&settings.account);
    if account.is_empty() {
        return Err(CmdError::msg("Set the Snowflake account identifier"));
    }
    let user = config.user.trim();
    if user.is_empty() {
        return Err(CmdError::msg("Set the user name"));
    }
    let password = password.filter(|p| !p.is_empty());
    let auth = match settings.auth {
        SnowflakeAuth::KeyPair => {
            let path = settings
                .private_key_path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .ok_or_else(|| CmdError::msg("Choose the private key file (.p8)"))?;
            let pem = std::fs::read_to_string(expand_home(path))
                .map_err(|e| CmdError::msg(format!("Can't read the private key {path}: {e}")))?;
            if pem.contains("BEGIN RSA PRIVATE KEY") {
                return Err(CmdError {
                    hint: Some(
                        "Convert it: openssl pkcs8 -topk8 -inform PEM -in key.pem -out key.p8"
                            .into(),
                    ),
                    ..CmdError::msg("The private key is PKCS#1; Snowflake needs a PKCS#8 key")
                });
            }
            let key = if pem.contains("BEGIN ENCRYPTED PRIVATE KEY") {
                let Some(pass) = password else {
                    return Err(CmdError::code(
                        "password_required",
                        "The private key is encrypted: enter its passphrase",
                    ));
                };
                KeyPairConfig::from_encrypted_pem(pem, pass.as_bytes().to_vec())
            } else {
                KeyPairConfig::from_pem(pem)
            };
            AuthConfig::key_pair(key)
        }
        SnowflakeAuth::Browser => AuthConfig::external_browser(ExternalBrowserConfig::default()),
        SnowflakeAuth::Password => {
            let Some(pass) = password else {
                return Err(CmdError::code(
                    "password_required",
                    "Snowflake asked for a password",
                ));
            };
            AuthConfig::password(PasswordConfig::new(pass))
        }
    };
    let mut session = SessionConfig::new();
    let set = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    if let Some(w) = set(&settings.warehouse) {
        session = session.with_warehouse(w);
    }
    if let Some(r) = set(&settings.role) {
        session = session.with_role(r);
    }
    Client::new(
        ClientConfig::new(user, account, auth)
            .with_session(session)
            .with_query(QueryConfig::new().with_query_response_timeout(QUERY_TIMEOUT)),
    )
    .map_err(cmd_error)
}

async fn sign_in(client: &Client, auth: SnowflakeAuth) -> CmdResult<Session> {
    let browser = auth == SnowflakeAuth::Browser;
    let limit = if auth == SnowflakeAuth::KeyPair {
        LOGIN_TIMEOUT
    } else {
        INTERACTIVE_LOGIN_TIMEOUT
    };
    match tokio::time::timeout(limit, client.create_session()).await {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => {
            let mut err = cmd_error(e);
            if auth == SnowflakeAuth::Password && err.code.as_deref() == Some("28000") {
                // A wrong password, as Postgres reports it (asks for it again).
                err.code = Some("28P01".into());
            }
            Err(err)
        }
        Err(_) if browser => Err(CmdError::code(
            "28000",
            "The browser sign-in did not finish in time (Snowflake waits 60 seconds)",
        )),
        Err(_) if auth == SnowflakeAuth::Password => Err(CmdError {
            hint: Some("With MFA, approve the Duo push on your phone".into()),
            ..CmdError::code(UNREACHABLE, "Snowflake did not finish the sign-in")
        }),
        Err(_) => Err(CmdError::code(
            UNREACHABLE,
            "Snowflake did not answer the sign-in",
        )),
    }
}

// ── Connections ──────────────────────────────────────────────────────────

/// An open connection.
struct Conn {
    config: ConnConfig,
    client: Client,
    /// The signed-in session; None until signed in, and after it expired.
    session: tokio::sync::Mutex<Option<Arc<Session>>>,
    /// Statements run one at a time, in arrival order.
    ops: Arc<tokio::sync::Mutex<()>>,
    /// The database the session uses, as far as known.
    current_db: Mutex<Option<String>>,
    /// The statement running now (for `cancel_query`).
    running: Mutex<Option<QueryCanceller>>,
    /// Query ids of pageable results by (database, statement), for later pages.
    results: Mutex<HashMap<(String, String), String>>,
}

impl Conn {
    fn new(config: ConnConfig, client: Client) -> Self {
        Self {
            config,
            client,
            session: tokio::sync::Mutex::new(None),
            ops: Arc::default(),
            current_db: Mutex::new(None),
            running: Mutex::new(None),
            results: Mutex::default(),
        }
    }

    fn auth(&self) -> SnowflakeAuth {
        self.config.snowflake().auth
    }

    /// The session, signing in first when there is none.
    async fn session(&self) -> CmdResult<Arc<Session>> {
        let mut slot = self.session.lock().await;
        if let Some(s) = slot.as_ref() {
            return Ok(s.clone());
        }
        let s = Arc::new(sign_in(&self.client, self.auth()).await?);
        *lock(&self.current_db) = None;
        *slot = Some(s.clone());
        Ok(s)
    }

    /// Forgets `old` (it expired): the next call signs in again.
    async fn forget(&self, old: &Arc<Session>) {
        let mut slot = self.session.lock().await;
        if slot.as_ref().is_some_and(|s| Arc::ptr_eq(s, old)) {
            *slot = None;
            *lock(&self.current_db) = None;
        }
    }

    /// Runs one statement. With `cancel` (a statement or export, not an
    /// explorer read) it can be cancelled, also with `cancel_query`. An
    /// expired session is replaced and the statement sent again (it did
    /// not run: Snowflake refused its token).
    async fn execute(&self, sql: &str, cancel: Option<&CancelHandle>) -> CmdResult<ResultCursor> {
        let mut retried = false;
        loop {
            let session = self.session().await?;
            let handle = session.query_handle(sql.to_owned()).map_err(cmd_error)?;
            if let Some(c) = cancel {
                let q = handle.canceller();
                *lock(&self.running) = Some(q.clone());
                c.set_snowflake(Some(q));
                if c.is_cancelled() {
                    c.set_snowflake(None);
                    *lock(&self.running) = None;
                    return Err(cancelled_error());
                }
            }
            let r = handle.execute().await;
            if let Some(c) = cancel {
                c.set_snowflake(None);
                *lock(&self.running) = None;
            }
            match r {
                Ok(cursor) => return Ok(cursor),
                Err(e) if e.is_session_expired() && !retried => {
                    tracing::info!(
                        "Snowflake session of {} expired; signing in again",
                        self.config.id
                    );
                    self.forget(&session).await;
                    retried = true;
                }
                Err(e) => {
                    if e.is_session_expired() {
                        self.forget(&session).await;
                    }
                    return Err(cmd_error(e));
                }
            }
        }
    }

    /// Every row of a (small) result, such as a SHOW command's.
    async fn rows(&self, sql: &str) -> CmdResult<ShowRows> {
        let mut cursor = self.execute(sql, None).await?;
        let columns = cursor
            .schema()
            .columns()
            .iter()
            .map(|c| c.name().to_ascii_lowercase())
            .collect();
        let mut rows = Vec::new();
        while let Some(t) = cursor.next_table().await.map_err(cmd_error)? {
            for r in t.dynamic_rows().map_err(cmd_error)? {
                rows.push(
                    r.map_err(cmd_error)?
                        .values()
                        .iter()
                        .map(cell_text)
                        .collect(),
                );
            }
        }
        Ok(ShowRows { columns, rows })
    }

    /// The first cell of `sql`'s result.
    async fn scalar(&self, sql: &str) -> CmdResult<Option<String>> {
        let r = self.rows(sql).await?;
        Ok(r.rows
            .into_iter()
            .next()
            .and_then(|r| r.into_iter().next().flatten()))
    }

    /// `Snowflake 9.38.1` (needs no warehouse).
    async fn version(&self) -> CmdResult<String> {
        let v = self.scalar("select current_version()").await?;
        Ok(format!("Snowflake {}", v.unwrap_or_default()))
    }

    async fn databases(&self) -> CmdResult<Vec<String>> {
        let show = self.rows("show databases").await?;
        Ok(show.values("name").map(str::to_owned).collect())
    }

    /// `USE DATABASE` unless the session already uses `db` (or none is asked for).
    async fn use_db(&self, db: &str, cancel: &CancelHandle) -> CmdResult<()> {
        if db.is_empty() || lock(&self.current_db).as_deref() == Some(db) {
            return Ok(());
        }
        self.execute(
            &format!("use database {}", SF.quote_ident(db)),
            Some(cancel),
        )
        .await?;
        *lock(&self.current_db) = Some(db.to_owned());
        Ok(())
    }

    /// After a console `USE`: which database the session uses now.
    async fn reread_current_db(&self) {
        let db = self
            .scalar("select current_database()")
            .await
            .ok()
            .flatten();
        *lock(&self.current_db) = db;
    }

    fn result_id(&self, key: &(String, String)) -> Option<String> {
        lock(&self.results).get(key).cloned()
    }

    fn remember_result(&self, key: (String, String), query_id: String) {
        let mut results = lock(&self.results);
        if results.len() >= RESULT_IDS && !results.contains_key(&key) {
            results.clear();
        }
        results.insert(key, query_id);
    }

    /// Runs `sql` and reads `limit` rows after the first `skip` (plus one, to
    /// know whether there are more), then stops downloading. Returns the page
    /// and the query id.
    async fn page(
        &self,
        sql: &str,
        skip: usize,
        limit: usize,
        cancel: &CancelHandle,
    ) -> CmdResult<(QueryResult, String)> {
        let mut cursor = self.execute(sql, Some(cancel)).await?;
        let query_id = cursor.query_id().to_owned();
        let columns: Vec<ResultColumn> = cursor
            .schema()
            .columns()
            .iter()
            .map(|c| ResultColumn::new(c.name(), column_type(c.ty())))
            .collect();
        let mut pager = Pager::new(skip, limit);
        while pager.wants_more() {
            if cancel.is_cancelled() {
                return Err(cancelled_error());
            }
            let Some(t) = cursor.next_table().await.map_err(cmd_error)? else {
                break;
            };
            if pager.skip_partition(t.row_count()) {
                continue;
            }
            for r in t.dynamic_rows().map_err(cmd_error)? {
                let r = r.map_err(cmd_error)?;
                pager.push(|| r.values().iter().map(cell_text).collect());
                if !pager.wants_more() {
                    break;
                }
            }
        }
        let (rows, truncated) = pager.finish();
        Ok((
            QueryResult {
                columns,
                affected: Some(rows.len() as u64),
                truncated,
                rows,
                pageable: false,
                ms: 0,
                tx: TxState::Idle,
            },
            query_id,
        ))
    }
}

/// The open Snowflake connections.
#[derive(Default)]
pub struct Snowflake {
    open: Mutex<HashMap<String, Arc<Conn>>>,
}

impl std::fmt::Debug for Snowflake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snowflake")
            .field("open", &lock(&self.open).keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Snowflake {
    fn get(&self, id: &str) -> CmdResult<Arc<Conn>> {
        lock(&self.open)
            .get(id)
            .cloned()
            .ok_or_else(|| CmdError::code("not_connected", "Not connected"))
    }

    /// The connection is open.
    pub fn is_open(&self, id: &str) -> bool {
        lock(&self.open).contains_key(id)
    }

    /// Signs in and lists the databases.
    pub async fn connect(
        &self,
        config: ConnConfig,
        password: Option<String>,
    ) -> CmdResult<ConnectInfo> {
        self.disconnect(&config.id).await;
        let client = client(&config, password.as_deref())?;
        let conn = Arc::new(Conn::new(config, client));
        let server_version = conn.version().await?;
        let databases = conn.databases().await?;
        lock(&self.open).insert(conn.config.id.clone(), conn);
        Ok(ConnectInfo {
            server_version,
            databases,
        })
    }

    /// Signs in with unsaved settings and returns the version (`Snowflake 9.38.1`).
    pub async fn test(config: &ConnConfig, password: Option<&str>) -> CmdResult<String> {
        let client = client(config, password)?;
        Conn::new(config.clone(), client).version().await
    }

    /// Checks the connection with a statement that needs no warehouse,
    /// signing in again when the session expired. There are no transactions to lose.
    pub async fn ping(&self, id: &str) -> CmdResult<PingInfo> {
        let conn = self.get(id)?;
        match tokio::time::timeout(PING_TIMEOUT, conn.version()).await {
            Ok(Ok(_)) => Ok(PingInfo {
                lost_tx: Vec::new(),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(CmdError::code(UNREACHABLE, "Snowflake did not answer")),
        }
    }

    pub async fn disconnect(&self, id: &str) {
        lock(&self.open).remove(id);
    }

    /// `SHOW DATABASES` again (the explorer's Refresh).
    pub async fn list_databases(&self, id: &str) -> CmdResult<Vec<String>> {
        self.get(id)?.databases().await
    }

    /// The database's schemas (`PUBLIC` first).
    pub async fn list_schemas(&self, id: &str, database: &str) -> CmdResult<Vec<String>> {
        let conn = self.get(id)?;
        let show = conn
            .rows(&format!(
                "show schemas in database {}",
                SF.quote_ident(database)
            ))
            .await?;
        Ok(schema_names(&show))
    }

    /// Tables, views, columns and keys of the given schemas (those that exist).
    pub async fn introspect(
        &self,
        id: &str,
        database: &str,
        only: &[String],
    ) -> CmdResult<Vec<Schema>> {
        let conn = self.get(id)?;
        let existing = self.list_schemas(id, database).await?;
        let mut out = Vec::new();
        for name in existing.iter().filter(|s| only.contains(s)) {
            let at = format!("{}.{}", SF.quote_ident(database), SF.quote_ident(name));
            let (tables, views, columns, pks, fks) = futures_util::future::try_join5(
                conn.rows(&format!("show tables in schema {at}")),
                conn.rows(&format!("show views in schema {at}")),
                conn.rows(&format!("show columns in schema {at}")),
                conn.rows(&format!("show primary keys in schema {at}")),
                conn.rows(&format!("show imported keys in schema {at}")),
            )
            .await?;
            out.push(schema_from_show(
                name, &tables, &views, &columns, &pks, &fks,
            ));
        }
        Ok(out)
    }

    /// `GET_DDL` of a table, else of a view.
    pub async fn table_ddl(
        &self,
        id: &str,
        database: &str,
        schema: &str,
        table: &str,
    ) -> CmdResult<String> {
        let conn = self.get(id)?;
        let name = format!(
            "{}.{}.{}",
            SF.quote_ident(database),
            SF.quote_ident(schema),
            SF.quote_ident(table)
        );
        let ddl = |kind: &str| {
            format!(
                "select get_ddl('{kind}', {})",
                SF.string_literal(Some(&name))
            )
        };
        let ddl = match conn.scalar(&ddl("TABLE")).await {
            Ok(d) => d,
            // Not a table (Snowflake: "… is not a table"): a view.
            Err(e) if e.code.is_some() && e.code.as_deref() != Some(UNREACHABLE) => {
                conn.scalar(&ddl("VIEW")).await?
            }
            Err(e) => return Err(e),
        };
        Ok(ddl.unwrap_or_default())
    }

    /// Runs the console's statement(s) on `database` and returns the last
    /// one's rows: `limit` after `offset` (pageable statements only).
    pub async fn query(
        &self,
        id: &str,
        database: &str,
        sql: &str,
        limit: usize,
        offset: usize,
        cancel: &CancelHandle,
    ) -> CmdResult<QueryResult> {
        let started = Instant::now();
        let conn = self.get(id)?;
        let text = sql.trim().trim_end_matches(';').trim_end();
        if text.is_empty() {
            return Err(CmdError::msg("Empty statement"));
        }
        if snowflake_opens_tx(text) {
            return Err(CmdError {
                hint: Some("Each statement commits on its own.".into()),
                ..unsupported("Transactions")
            });
        }
        if conn.config.read_only
            && let Some(what) = snowflake_write(text)
        {
            return Err(read_only_error(&what));
        }
        let statements: Vec<&str> = split_statements_in(text, SF)
            .iter()
            .map(|s| &text[s.from..s.to])
            .collect();
        let Some((last, before)) = statements.split_last() else {
            return Err(CmdError::msg("Empty statement"));
        };
        let pageable = before.is_empty() && is_query(last);
        if offset > 0 && !pageable {
            return Err(CmdError::msg("This statement can't be paged"));
        }
        let uses = statements.iter().any(|s| leading_keyword(s) == "use");
        let _turn = wait_turn(&conn.ops, cancel).await?;
        let run = async {
            conn.use_db(database, cancel).await?;
            let key = (database.to_owned(), text.to_owned());
            if offset > 0
                && let Some(qid) = conn.result_id(&key)
            {
                match conn
                    .page(&result_scan_sql(&qid, limit, offset), 0, limit, cancel)
                    .await
                {
                    Ok((page, _)) => return Ok(page),
                    Err(e) if e.code.as_deref() == Some("57014") => return Err(e),
                    // The stored result is gone (kept 24 hours): run it again.
                    Err(e) => {
                        tracing::info!("RESULT_SCAN failed ({e}); running the statement again")
                    }
                }
            }
            for s in before {
                conn.execute(s, Some(cancel)).await?;
            }
            let (page, query_id) = conn.page(last, offset, limit, cancel).await?;
            if pageable {
                conn.remember_result(key, query_id);
            }
            Ok::<_, CmdError>(page)
        };
        let r = run.await;
        if uses {
            conn.reread_current_db().await;
        }
        let mut r = r.map_err(lost)?;
        r.pageable = pageable;
        r.ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(r)
    }

    /// Cancels the statement running on the connection (Snowflake runs one
    /// at a time per connection, whatever the database).
    pub async fn cancel(&self, id: &str, _database: &str) -> CmdResult<()> {
        let Ok(conn) = self.get(id) else {
            return Ok(());
        };
        let running = lock(&conn.running).clone();
        if let Some(q) = running {
            q.cancel().await.map_err(cmd_error)?;
        }
        Ok(())
    }

    /// Streams every row of a query to `dest` as CSV (through a temporary
    /// file renamed over it). `progress` is called every 250 ms or so.
    #[allow(clippy::too_many_arguments)]
    pub async fn export_csv(
        &self,
        id: &str,
        database: &str,
        sql: &str,
        dest: &Path,
        opts: CsvOptions,
        mut progress: impl FnMut(ExportProgress) + Send,
        cancel: &CancelHandle,
    ) -> CmdResult<ExportResult> {
        let conn = self.get(id)?;
        let text = sql.trim().trim_end_matches(';').trim_end();
        if text.is_empty() {
            return Err(CmdError::msg("Empty statement"));
        }
        if !is_query(text) {
            return Err(CmdError::msg(
                "Only queries can be exported; this statement modifies data",
            ));
        }
        let delimiter = match opts.delimiter {
            ',' => CsvDelimiter::Comma,
            ';' => CsvDelimiter::Semicolon,
            '\t' => CsvDelimiter::Tab,
            _ => return Err(CmdError::msg("Unsupported delimiter")),
        };
        let _turn = wait_turn(&conn.ops, cancel).await?;
        let started = Instant::now();
        let tmp = temp_path(dest)?;
        let written = async {
            conn.use_db(database, cancel).await?;
            let mut cursor = conn.execute(text, Some(cancel)).await?;
            let file = std::fs::File::create(&tmp)?;
            let mut out = std::io::BufWriter::with_capacity(256 * 1024, file);
            let (mut rows, mut bytes) = (0u64, 0u64);
            if opts.header {
                let names: Vec<Value> = cursor
                    .schema()
                    .columns()
                    .iter()
                    .map(|c| Some(c.name().to_owned()))
                    .collect();
                let line = csv_line(&names, delimiter);
                out.write_all(line.as_bytes())?;
                bytes += line.len() as u64;
            }
            let mut last = Instant::now();
            while let Some(t) = cursor.next_table().await.map_err(cmd_error)? {
                if cancel.is_cancelled() {
                    return Err(cancelled_error());
                }
                for r in t.dynamic_rows().map_err(cmd_error)? {
                    let values: Vec<Value> = r
                        .map_err(cmd_error)?
                        .values()
                        .iter()
                        .map(cell_text)
                        .collect();
                    let line = csv_line(&values, delimiter);
                    out.write_all(line.as_bytes())?;
                    rows += 1;
                    bytes += line.len() as u64;
                    if last.elapsed() >= Duration::from_millis(250) {
                        last = Instant::now();
                        progress(ExportProgress { rows, bytes });
                    }
                }
            }
            out.flush()?;
            out.get_ref().sync_all()?;
            drop(out);
            std::fs::rename(&tmp, dest)?;
            Ok::<_, CmdError>((rows, bytes))
        }
        .await;
        match written {
            Ok((rows, bytes)) => Ok(ExportResult {
                rows,
                bytes,
                ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            }),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(lost(e))
            }
        }
    }
}

#[cfg(test)]
mod tests;
