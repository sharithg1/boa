//! ConnectionDialog.tsx: add / edit a PostgreSQL, Redis or Snowflake data
//! source (the type picker, General
//! fields, `postgresql://` URL paste, SSL mode, environment tag + colour,
//! save password, read-only, the SSH tunnel with agent or key-file auth and
//! a file picker), Test connection, Save (and connect), Delete with a
//! second-click confirmation, and [`confirm_delete`] for the explorer.
//!
//! The form logic is boa-core's (`state::conn_url`: `parse_url`, `named`,
//! `form_valid`, `clean_ssh`); this view holds the fields, mirrors them
//! into a `ConnConfig` and calls [`Connections`]. It is drawn inside
//! gpui-component's `Dialog` (needs the window's `Root`).
//!
//! Deviation: the source has no file picker for the key file; a "Browse…"
//! button next to the field opens one (`cx.prompt_for_paths`), as the plan asks.
//!
//! Snowflake (not in the source): an account instead of host and port, the
//! sign-in method (key pair, browser SSO, password), warehouse and role, the
//! private key file; no URL, SSL or SSH tunnel (it is HTTPS to the account).
//!
//! A new data source takes two steps (design 1a, "Pick type first"): step 1
//! picks the type from a searchable grid, or a pasted `postgresql://` /
//! `redis://` URL picks it and fills the form; step 2 is the form for that
//! type only, with Back. Editing opens on the form, with the type picker.

use std::cell::Cell;

use boa_core::connections::{
    ConnConfig, DbKind, Environment, SavedConnection, SnowflakeAuth, SnowflakeSettings, SshAuth,
    SshTunnel, SslMode,
};
use boa_core::grid::conn_tag::{self, ConnectionColor};
use boa_core::state::conn_url::{
    blank_config, form_valid, name_placeholder, named, parse_url, switch_kind,
};
use gpui::prelude::*;
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, PathPromptOptions, Pixels, SharedString,
    Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::dialog::Dialog;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Disableable as _, Icon, Sizable as _, WindowExt as _};

use super::chrome::{IconName, icon};
use super::conn_tag::{color_hsla, environment};
use crate::app_state::AppState;
use crate::models::connections::Connections;
use crate::models::prefs::Prefs;
use crate::theme::{self, ActivePalette as _, Palette};

/// The dialog's width (`sm:max-w-[520px]`).
pub const DIALOG_WIDTH: f32 = 520.;

/// Vertical space around the form: the dialog's margins and padding.
const DIALOG_CHROME_HEIGHT: f32 = 96.;

/// SSL modes in menu order (`SSL_MODES`).
pub const SSL_MODES: [(SslMode, &str); 4] = [
    (SslMode::Disable, "Disable"),
    (SslMode::Prefer, "Prefer"),
    (SslMode::Require, "Require"),
    (SslMode::VerifyFull, "Verify full"),
];

/// Redis's TLS choices (no "prefer": a Redis client can't fall back).
pub const REDIS_SSL_MODES: [(SslMode, &str); 3] = [
    (SslMode::Disable, "Disable"),
    (SslMode::Require, "Require"),
    (SslMode::VerifyFull, "Verify full"),
];

/// The URL field's placeholder (step 1).
pub const URL_PLACEHOLDER: &str = "postgresql://user:password@host:5432/database";

/// What the URL field on step 1 is for.
pub const URL_NOTE: &str = "Or paste a postgresql:// or redis:// URL to skip ahead";

/// Which step of a new data source the dialog shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Step 1: pick the type.
    Type,
    /// Step 2 (and editing): the form.
    Form,
}

/// What the type search matches besides the label.
fn kind_aliases(kind: DbKind) -> &'static [&'static str] {
    match kind {
        DbKind::Postgres => &["postgresql", "postgres", "pg", "psql"],
        DbKind::Redis => &["redis", "valkey"],
        DbKind::Snowflake => &["snowflake", "sf"],
    }
}

/// The types `query` matches (all of them when it is blank), in picker order.
pub fn matching_kinds(query: &str) -> Vec<DbKind> {
    let q = query.trim().to_lowercase();
    DbKind::ALL
        .into_iter()
        .filter(|&k| {
            q.is_empty()
                || k.label().to_lowercase().contains(&q)
                || kind_aliases(k).iter().any(|a| a.starts_with(&q))
        })
        .collect()
}

/// The read-only checkbox's tooltip per kind.
fn read_only_tooltip(kind: DbKind) -> &'static str {
    match kind {
        DbKind::Postgres => {
            "Sessions run with default_transaction_read_only = on: the server refuses writes"
        }
        DbKind::Redis => "Commands that write are refused before they are sent",
        DbKind::Snowflake => SNOWFLAKE_READ_ONLY_NOTE,
    }
}

/// What read-only means on Snowflake (no server-side read-only session).
pub const SNOWFLAKE_READ_ONLY_NOTE: &str = "Statements that may write are refused before they are sent. Snowflake has no read-only session: sign in with a role that can only read for a real safeguard.";

/// The Snowflake account field's placeholder.
pub const SNOWFLAKE_ACCOUNT_PLACEHOLDER: &str = "myorg-myaccount (or the account URL)";

/// SSH authentications in menu order (`SSH_AUTH`).
pub const SSH_AUTH: [(SshAuth, &str); 2] = [
    (SshAuth::Agent, "SSH agent"),
    (SshAuth::KeyFile, "Key file"),
];

/// Environments in menu order (`ENVIRONMENTS`).
pub const ENVIRONMENTS: [(Environment, &str); 4] = [
    (Environment::Development, "Development"),
    (Environment::Test, "Test"),
    (Environment::Staging, "Staging"),
    (Environment::Production, "Production"),
];

/// The description under the title.
pub const DESCRIPTION: &str =
    "Settings and the password are saved in a config file on this machine.";

/// The SSH section's note.
pub const SSH_NOTE: &str = "Runs the system ssh, so ~/.ssh/config, the agent and known_hosts apply (keys with a passphrase must be in the agent). Host and port above are as the SSH server sees them.";

/// What Test connection shows (`Test`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestState {
    Idle,
    Running,
    Ok(String),
    Err(String),
}

/// The text fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Field {
    Url,
    Name,
    Host,
    Port,
    User,
    Password,
    Database,
    SshHost,
    SshPort,
    SshUser,
    SshKey,
    /// Snowflake's account identifier.
    SfAccount,
    SfWarehouse,
    SfRole,
    /// Snowflake's private key file (key-pair sign-in).
    SfKey,
}

impl Field {
    pub const ALL: [Field; 15] = [
        Field::Url,
        Field::Name,
        Field::Host,
        Field::Port,
        Field::User,
        Field::Password,
        Field::Database,
        Field::SshHost,
        Field::SshPort,
        Field::SshUser,
        Field::SshKey,
        Field::SfAccount,
        Field::SfWarehouse,
        Field::SfRole,
        Field::SfKey,
    ];
}

/// The dialog's content view.
pub struct ConnectionDialog {
    focus_handle: FocusHandle,
    connections: Entity<Connections>,
    prefs: Option<Entity<Prefs>>,
    editing: Option<SavedConnection>,
    cfg: ConnConfig,
    password: String,
    password_touched: bool,
    save_password: bool,
    test: TestState,
    busy: bool,
    confirm_delete: bool,
    step: Step,
    /// Step 1's type search.
    search: Entity<InputState>,
    /// The URL field's length before its last change (a change of more
    /// than one character is a paste, which moves on to the form).
    url_len: usize,
    inputs: Vec<(Field, Entity<InputState>)>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for ConnectionDialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionDialog")
            .field("editing", &self.editing.as_ref().map(|c| &c.config.id))
            .field("cfg", &self.cfg)
            .field("test", &self.test)
            .finish_non_exhaustive()
    }
}

fn blank_ssh() -> SshTunnel {
    SshTunnel {
        enabled: false,
        host: String::new(),
        port: None,
        user: String::new(),
        auth: SshAuth::Agent,
        identity_file: None,
    }
}

fn new_id() -> String {
    // crypto.randomUUID() in the TS: a v4-shaped id from the clock and a counter.
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = N.fetch_add(1, Ordering::Relaxed);
    let mut h = nanos ^ (u128::from(std::process::id()) << 64) ^ (u128::from(n) << 96);
    // splitmix-ish scramble so ids don't look sequential.
    h = h.wrapping_mul(0x9e37_79b9_7f4a_7c15_f39c_c060_5ced_c835);
    let hex = format!("{h:032x}");
    format!(
        "{}-{}-4{}-{}{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        ["8", "9", "a", "b"][usize::from(hex.as_bytes()[16] % 4)],
        &hex[17..20],
        &hex[20..32]
    )
}

/// Digits only (the numeric inputs: `value.replace(/\D/g, '')`).
fn digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

/// A port as typed: 0 when empty or out of range (invalid).
fn port_of(s: &str) -> u16 {
    let d = digits(s);
    let d = d.trim_start_matches('0');
    if d.len() > 5 {
        return 0;
    }
    d.parse::<u32>()
        .ok()
        .and_then(|n| u16::try_from(n).ok())
        .unwrap_or(0)
}

impl ConnectionDialog {
    /// The form for a new data source (`edit: None`) or for editing `edit`.
    pub fn new(
        edit: Option<String>,
        connections: Entity<Connections>,
        prefs: Option<Entity<Prefs>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let editing = edit.and_then(|id| connections.read(cx).get(&id).cloned());
        let cfg = editing
            .as_ref()
            .map_or_else(|| blank_config(new_id()), |c| c.config.clone());
        let save_password = editing.as_ref().is_none_or(|c| c.has_password);
        let ssh = cfg.ssh.clone().unwrap_or_else(blank_ssh);
        let sf = cfg.snowflake();
        let value = |field: Field| -> (String, String) {
            match field {
                Field::Url => (String::new(), URL_PLACEHOLDER.into()),
                Field::Name => (cfg.name.clone(), name_placeholder(&cfg)),
                Field::Host => (cfg.host.clone(), String::new()),
                Field::Port => (
                    if cfg.port == 0 {
                        String::new()
                    } else {
                        cfg.port.to_string()
                    },
                    String::new(),
                ),
                Field::User => (cfg.user.clone(), String::new()),
                Field::Password => (
                    String::new(),
                    Self::password_placeholder_for(editing.as_ref(), false).into(),
                ),
                Field::Database => (cfg.database.clone(), String::new()),
                Field::SshHost => (
                    ssh.host.clone(),
                    "bastion.example.com or a ~/.ssh/config alias".into(),
                ),
                Field::SshPort => (
                    ssh.port.map(|p| p.to_string()).unwrap_or_default(),
                    "22".into(),
                ),
                Field::SshUser => (ssh.user.clone(), "from ~/.ssh/config".into()),
                Field::SshKey => (
                    ssh.identity_file.clone().unwrap_or_default(),
                    "~/.ssh/id_ed25519".into(),
                ),
                Field::SfAccount => (sf.account.clone(), SNOWFLAKE_ACCOUNT_PLACEHOLDER.into()),
                Field::SfWarehouse => (
                    sf.warehouse.clone().unwrap_or_default(),
                    "the user's default".into(),
                ),
                Field::SfRole => (
                    sf.role.clone().unwrap_or_default(),
                    "the user's default".into(),
                ),
                Field::SfKey => (
                    sf.private_key_path.clone().unwrap_or_default(),
                    "~/.ssh/snowflake_key.p8".into(),
                ),
            }
        };
        let mut inputs = Vec::new();
        let mut subscriptions = Vec::new();
        for field in Field::ALL {
            let (text, placeholder) = value(field);
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(text)
                    .masked(field == Field::Password)
            });
            subscriptions.push(cx.subscribe_in(
                &input,
                window,
                move |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => this.on_change(field, window, cx),
                    InputEvent::PressEnter { .. } => this.submit(window, cx),
                    _ => {}
                },
            ));
            inputs.push((field, input));
        }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search sources"));
        subscriptions.push(cx.subscribe_in(
            &search,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.on_search(window, cx),
                InputEvent::PressEnter { .. } => this.continue_to_form(window, cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.observe(&connections, |_, _, cx| cx.notify()));
        let step = if editing.is_some() {
            Step::Form
        } else {
            Step::Type
        };
        Self {
            focus_handle: cx.focus_handle(),
            connections,
            prefs,
            editing,
            cfg,
            password: String::new(),
            password_touched: false,
            save_password,
            test: TestState::Idle,
            busy: false,
            confirm_delete: false,
            step,
            search,
            url_len: 0,
            inputs,
            _subscriptions: subscriptions,
        }
    }

    /// A field's input state.
    pub fn input(&self, field: Field) -> &Entity<InputState> {
        &self
            .inputs
            .iter()
            .find(|(f, _)| *f == field)
            .expect("every field has an input")
            .1
    }

    fn text(&self, field: Field, cx: &App) -> String {
        self.input(field).read(cx).value().to_string()
    }

    fn set_text(&self, field: Field, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.input(field).clone();
        if input.read(cx).value().as_ref() != text {
            let text = text.to_owned();
            input.update(cx, |i, cx| i.set_value(text, window, cx));
        }
    }

    /// The config as the fields say (before `named`).
    pub fn config(&self) -> &ConnConfig {
        &self.cfg
    }

    /// Editing an existing connection.
    pub fn editing(&self) -> Option<&SavedConnection> {
        self.editing.as_ref()
    }

    pub fn test_state(&self) -> &TestState {
        &self.test
    }

    pub fn save_password(&self) -> bool {
        self.save_password
    }

    pub fn confirming_delete(&self) -> bool {
        self.confirm_delete
    }

    fn password_placeholder_for(editing: Option<&SavedConnection>, touched: bool) -> &'static str {
        if editing.is_some_and(|c| c.has_password) && !touched {
            "<stored>"
        } else {
            ""
        }
    }

    /// The Password field's placeholder: `<stored>` until a new one is typed.
    pub fn password_placeholder(&self) -> &'static str {
        Self::password_placeholder_for(self.editing.as_ref(), self.password_touched)
    }

    /// The Name field's placeholder (`database@host`).
    pub fn name_placeholder(&self) -> String {
        name_placeholder(&self.cfg)
    }

    /// Test / Save are enabled (`valid`).
    pub fn valid(&self) -> bool {
        form_valid(&self.cfg)
    }

    /// The password to send: what was typed, or None for the stored one (`typedPassword`).
    pub fn typed_password(&self) -> Option<String> {
        let stored = self.editing.as_ref().is_some_and(|c| c.has_password);
        (self.password_touched || !stored).then(|| self.password.clone())
    }

    fn ssh(&self) -> SshTunnel {
        self.cfg.ssh.clone().unwrap_or_else(blank_ssh)
    }

    fn set_ssh(&mut self, f: impl FnOnce(&mut SshTunnel)) {
        let mut ssh = self.ssh();
        f(&mut ssh);
        self.cfg.ssh = Some(ssh);
        self.test = TestState::Idle;
    }

    fn set_snowflake(&mut self, f: impl FnOnce(&mut SnowflakeSettings)) {
        let mut sf = self.cfg.snowflake();
        f(&mut sf);
        self.cfg.snowflake = Some(sf);
        self.test = TestState::Idle;
    }

    /// A Snowflake setting as typed (None when blank).
    fn optional(text: String) -> Option<String> {
        (!text.trim().is_empty()).then_some(text)
    }

    /// `set(patch)`: a field changed, so a test result no longer applies.
    fn touched(&mut self, cx: &mut Context<Self>) {
        self.test = TestState::Idle;
        cx.notify();
    }

    fn refresh_name_placeholder(&self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = name_placeholder(&self.cfg);
        self.input(Field::Name)
            .clone()
            .update(cx, |i, cx| i.set_placeholder(placeholder, window, cx));
    }

    fn on_change(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(field, cx);
        match field {
            Field::Url => {
                let len = text.chars().count();
                let pasted = len.abs_diff(self.url_len) > 1;
                self.url_len = len;
                let Some(parsed) = parse_url(&text) else {
                    return;
                };
                let password = parsed.apply(&mut self.cfg);
                if pasted && self.step == Step::Type {
                    self.go_to_form(window, cx);
                }
                for (f, value) in [
                    (Field::Host, self.cfg.host.clone()),
                    (Field::Port, self.cfg.port.to_string()),
                    (Field::User, self.cfg.user.clone()),
                    (Field::Database, self.cfg.database.clone()),
                ] {
                    self.set_text(f, &value, window, cx);
                }
                if let Some(password) = password {
                    self.set_text(Field::Password, &password, window, cx);
                    self.password = password;
                    self.password_touched = true;
                }
                self.refresh_name_placeholder(window, cx);
            }
            Field::Name => self.cfg.name = text,
            Field::Host => {
                self.cfg.host = text;
                self.refresh_name_placeholder(window, cx);
            }
            Field::Port => {
                self.cfg.port = port_of(&text);
                let shown =
                    if self.cfg.port == 0 && digits(&text).trim_start_matches('0').is_empty() {
                        String::new()
                    } else {
                        digits(&text).trim_start_matches('0').to_owned()
                    };
                if shown != text {
                    self.set_text(Field::Port, &shown, window, cx);
                }
            }
            Field::User => self.cfg.user = text,
            Field::Password => {
                self.password = text;
                if !self.password_touched {
                    self.password_touched = true;
                    self.input(Field::Password)
                        .clone()
                        .update(cx, |i, cx| i.set_placeholder("", window, cx));
                }
            }
            Field::Database => {
                self.cfg.database = text;
                self.refresh_name_placeholder(window, cx);
            }
            Field::SshHost => self.set_ssh(|s| s.host = text),
            Field::SshPort => {
                let port = port_of(&text);
                self.set_ssh(|s| s.port = (port != 0).then_some(port));
                let shown = digits(&text).trim_start_matches('0').to_owned();
                if shown != text {
                    self.set_text(Field::SshPort, &shown, window, cx);
                }
            }
            Field::SshUser => self.set_ssh(|s| s.user = text),
            Field::SshKey => self.set_ssh(|s| s.identity_file = Some(text)),
            Field::SfAccount => {
                self.set_snowflake(|s| s.account = text);
                self.refresh_name_placeholder(window, cx);
            }
            Field::SfWarehouse => self.set_snowflake(|s| s.warehouse = Self::optional(text)),
            Field::SfRole => self.set_snowflake(|s| s.role = Self::optional(text)),
            Field::SfKey => self.set_snowflake(|s| s.private_key_path = Self::optional(text)),
        }
        self.touched(cx);
    }

    /// Types `text` into a field (as if pasted): sets it and applies the change.
    pub fn set_field_text(
        &mut self,
        field: Field,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_text(field, text, window, cx);
        self.on_change(field, window, cx);
    }

    /// The server type (the PostgreSQL / Redis / Snowflake picker): swaps the
    /// fields that still hold the other type's defaults (port, user, database, TLS).
    pub fn set_kind(&mut self, kind: DbKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.cfg.kind == kind {
            return;
        }
        switch_kind(&mut self.cfg, kind);
        for (f, value) in [
            (Field::Port, self.cfg.port.to_string()),
            (Field::User, self.cfg.user.clone()),
            (Field::Database, self.cfg.database.clone()),
        ] {
            self.set_text(f, &value, window, cx);
        }
        self.refresh_name_placeholder(window, cx);
        self.touched(cx);
    }

    /// The step shown.
    pub fn step(&self) -> Step {
        self.step
    }

    /// Step 1's search field.
    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    /// The types step 1 shows for the search typed.
    pub fn visible_kinds(&self, cx: &App) -> Vec<DbKind> {
        matching_kinds(&self.search.read(cx).value())
    }

    /// The search changed: keeps a shown type picked.
    fn on_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.visible_kinds(cx);
        if !shown.contains(&self.cfg.kind)
            && let Some(&first) = shown.first()
        {
            self.set_kind(first, window, cx);
        }
        cx.notify();
    }

    /// Continue (step 1): on to the form for the picked type, if the search
    /// shows it (else the first type shown; nothing when none is).
    pub fn continue_to_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.step != Step::Type {
            return;
        }
        let shown = self.visible_kinds(cx);
        if !shown.contains(&self.cfg.kind) {
            let Some(&first) = shown.first() else {
                return;
            };
            self.set_kind(first, window, cx);
        }
        self.go_to_form(window, cx);
    }

    /// Shows the form and focuses the name.
    fn go_to_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.step = Step::Form;
        let handle = self.input(Field::Name).read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Back (step 2 of a new data source): the type picker again, with what
    /// was typed kept.
    pub fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            return;
        }
        self.step = Step::Type;
        let handle = self.search.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Sets the SSL mode (the SSL select).
    pub fn set_ssl_mode(&mut self, mode: SslMode, cx: &mut Context<Self>) {
        self.cfg.ssl_mode = mode;
        self.touched(cx);
    }

    /// Sets the environment (None: "None").
    pub fn set_environment(&mut self, env: Option<Environment>, cx: &mut Context<Self>) {
        self.cfg.environment = env;
        self.touched(cx);
    }

    /// Sets the colour (None: auto, the environment's).
    pub fn set_color(&mut self, color: Option<ConnectionColor>, cx: &mut Context<Self>) {
        self.cfg.color = color.map(|c| c.name().to_owned());
        self.touched(cx);
    }

    pub fn set_read_only(&mut self, on: bool, cx: &mut Context<Self>) {
        self.cfg.read_only = on;
        self.touched(cx);
    }

    pub fn set_save_password(&mut self, on: bool, cx: &mut Context<Self>) {
        self.save_password = on;
        cx.notify();
    }

    /// The SSH tunnel checkbox.
    pub fn set_ssh_enabled(&mut self, on: bool, cx: &mut Context<Self>) {
        self.set_ssh(|s| s.enabled = on);
        cx.notify();
    }

    pub fn set_ssh_auth(&mut self, auth: SshAuth, cx: &mut Context<Self>) {
        self.set_ssh(|s| s.auth = auth);
        cx.notify();
    }

    /// Snowflake's sign-in method.
    pub fn set_snowflake_auth(&mut self, auth: SnowflakeAuth, cx: &mut Context<Self>) {
        self.set_snowflake(|s| s.auth = auth);
        cx.notify();
    }

    /// The SSH key file's "Browse…": a file picker; the chosen path goes in the field.
    pub fn browse_key_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.browse_into(Field::SshKey, window, cx);
    }

    /// A file picker whose choice goes in `field` (a key file).
    fn browse_into(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.set_path(field, &path, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Puts a key path in the SSH key field (`~/` for the home directory: ssh expands it).
    pub fn set_key_file(
        &mut self,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_path(Field::SshKey, path, window, cx);
    }

    /// Puts a path in a key file field, `~/` for the home directory.
    pub fn set_path(
        &mut self,
        field: Field,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut text = path.display().to_string();
        if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from)
            && let Ok(rest) = path.strip_prefix(&home)
        {
            text = format!("~/{}", rest.display());
        }
        self.set_text(field, &text, window, cx);
        self.on_change(field, window, cx);
    }

    /// Test connection (`runTest`).
    pub fn run_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.valid() || self.test == TestState::Running {
            return;
        }
        self.test = TestState::Running;
        cx.notify();
        let config = named(&self.cfg);
        let password = self.typed_password();
        let task = self
            .connections
            .update(cx, |c, cx| c.test(config, password, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.test = match result {
                    Ok(version) => TestState::Ok(version),
                    Err(e)
                        if e.code.as_deref() == Some("password_required")
                            && !e.message.contains("passphrase") =>
                    {
                        TestState::Err("The server asked for a password".into())
                    }
                    Err(e) => TestState::Err(e.message),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Save / Save and connect (`submit`).
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.step == Step::Type {
            self.continue_to_form(window, cx);
            return;
        }
        if !self.valid() || self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        let config = named(&self.cfg);
        let password = self.typed_password();
        let save = self.save_password;
        let created = self.editing.is_none();
        let id = config.id.clone();
        let task = self
            .connections
            .update(cx, |c, cx| c.save(config, password.clone(), save, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    window.close_dialog(cx);
                    if created {
                        // Expand the new connection in the explorer and connect it.
                        if let Some(prefs) = this.prefs.clone() {
                            prefs.update(cx, |p, cx| p.update(cx, |p| p.set_expanded(&id, true)));
                        }
                        let password = if save { None } else { password };
                        this.connections.update(cx, |c, cx| {
                            c.connect_with(&id, password, cx).detach();
                        });
                    }
                }
                Err(e) => {
                    this.test = TestState::Err(e.message);
                    this.busy = false;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Delete: the first click asks ("Click to delete"), the second deletes.
    pub fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.editing.as_ref().map(|c| c.config.id.clone()) else {
            return;
        };
        if !self.confirm_delete {
            self.confirm_delete = true;
            cx.notify();
            return;
        }
        let task = self.connections.update(cx, |c, cx| c.delete(&id, cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) => window.close_dialog(cx),
                Err(e) => {
                    this.test = TestState::Err(e.message);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn title(&self) -> String {
        match &self.editing {
            Some(c) => format!("Edit {}", c.config.name),
            None if self.step == Step::Type => "New data source".into(),
            None => format!("New {} data source", self.cfg.kind.label()),
        }
    }

    // ── Rendering ─────────────────────────────────────────────────────────

    fn field(label: &'static str, child: impl IntoElement, cx: &App) -> gpui::Div {
        let p = cx.palette();
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .min_w_0()
            .child(
                div()
                    .text_size(theme::text::XS)
                    .line_height(theme::text::XS_LINE)
                    .text_color(p.quiet)
                    .child(label),
            )
            .child(child)
    }

    /// input.tsx: `h-9 px-3 text-sm`, `border-input`, `dark:bg-input/30`.
    fn text_input(&self, field: Field, mono: bool, p: &Palette) -> Input {
        // `large`: h-11 (2.75 rem, 35.75 px here), 12 px padding, 13 px text.
        let input = Input::new(self.input(field))
            .w_full()
            .large()
            .bg(p.input.opacity(0.3));
        if mono {
            input
                .font_family(theme::MONO_FONT)
                .text_size(theme::text::XS)
        } else {
            input
        }
    }

    fn select<T: Copy + PartialEq + 'static>(
        id: &'static str,
        current: T,
        choices: Vec<(T, &'static str)>,
        on_pick: impl Fn(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let label = choices
            .iter()
            .find(|(v, _)| *v == current)
            .map_or("", |(_, l)| *l);
        let this = cx.entity().downgrade();
        let on_pick = std::rc::Rc::new(on_pick);
        let p = cx.palette();
        // select.tsx's SelectTrigger: `h-9 px-3 py-2 text-sm`, `border-input`,
        // `dark:bg-input/30`, a 16 px chevron in text-muted-foreground at 50 %.
        Button::new(id)
            .outline()
            .w_full()
            .h(FIELD_HEIGHT)
            .px(px(12.))
            .rounded(theme::radius::MD)
            .border_color(p.input)
            .bg(p.input.opacity(0.3))
            .text_color(p.body)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_between()
                    .text_size(theme::text::SM)
                    .font_weight(gpui::FontWeight::NORMAL)
                    .child(label)
                    .child(icon(IconName::ChevronDown, 16., p.quiet.opacity(0.5))),
            )
            .dropdown_menu(move |mut menu, _, _| {
                for &(value, text) in &choices {
                    let this = this.clone();
                    let on_pick = on_pick.clone();
                    menu = menu.item(PopupMenuItem::new(text).checked(value == current).on_click(
                        move |_, _, cx| {
                            this.update(cx, |this, cx| on_pick(this, value, cx)).ok();
                        },
                    ));
                }
                menu
            })
            .into_any_element()
    }

    /// The type picker when editing: PostgreSQL / Redis / Snowflake, with
    /// their logos.
    fn render_kinds(&self, cx: &mut Context<Self>) -> gpui::Div {
        let p = cx.palette().clone();
        let current = self.cfg.kind;
        div().flex().gap(px(8.)).children(DbKind::ALL.map(|kind| {
            let on = kind == current;
            div()
                .id(match kind {
                    DbKind::Postgres => "kind-postgres",
                    DbKind::Redis => "kind-redis",
                    DbKind::Snowflake => "kind-snowflake",
                })
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .h(px(34.))
                .rounded(theme::radius::MD)
                .border_1()
                .border_color(if on { p.ring } else { p.input })
                .when(on, |d| d.bg(p.muted))
                .when(!on, |d| d.cursor_pointer().hover(|s| s.bg(p.hover)))
                .text_size(theme::text::SM)
                .text_color(if on { p.body } else { p.soft })
                .on_click(cx.listener(move |this, _, window, cx| this.set_kind(kind, window, cx)))
                .child(super::chrome::db_logo(kind, 16.))
                .child(kind.label())
        }))
    }

    fn render_colors(&self, cx: &mut Context<Self>) -> gpui::Div {
        let p = cx.palette().clone();
        let picked = self
            .cfg
            .color
            .as_deref()
            .and_then(ConnectionColor::from_name);
        let fallback = environment(&self.cfg).map(conn_tag::Environment::color);
        // `size-5` swatches `gap-1.5` apart; the picked one has `ring-2
        // ring-foreground/60` around a 2 px `ring-offset-background` gap,
        // drawn outside the swatch without moving the others.
        let ring = |selected: bool| {
            div()
                .flex_none()
                .relative()
                .size(px(20.))
                .when(selected, |d| {
                    d.child(
                        div()
                            .absolute()
                            .top(px(-4.))
                            .left(px(-4.))
                            .size(px(28.))
                            .rounded_full()
                            .border_2()
                            .border_color(p.body.opacity(0.6))
                            .bg(p.background),
                    )
                })
        };
        let auto = ring(picked.is_none()).child(
            div()
                .id("color-auto")
                .absolute()
                .inset_0()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .border_1()
                .border_dashed()
                .border_color(fallback.map_or(p.dim, color_hsla))
                .text_size(px(9.))
                .text_color(p.dim)
                .tooltip(super::chrome::tooltip(match fallback {
                    Some(c) => format!("Auto ({})", c.name()),
                    None => "None".into(),
                }))
                .on_click(cx.listener(|this, _, _, cx| this.set_color(None, cx)))
                .child("A"),
        );
        let swatches = ConnectionColor::ALL.into_iter().map(|color| {
            ring(picked == Some(color)).child(
                div()
                    .id(SharedString::from(format!("color-{}", color.name())))
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .cursor_pointer()
                    .bg(color_hsla(color))
                    .tooltip(super::chrome::tooltip(color.name()))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_color(Some(color), cx))),
            )
        });
        Self::field(
            "Colour",
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .h(FIELD_HEIGHT)
                .child(auto)
                .children(swatches),
            cx,
        )
    }

    fn render_test_result(&self, cx: &App) -> Option<gpui::Div> {
        let p = cx.palette();
        match &self.test {
            TestState::Ok(version) => Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(theme::text::SM)
                    .text_color(p.status_ok)
                    .child(icon(IconName::CircleCheck, 16., p.status_ok))
                    .child(format!("Connected · {version}")),
            ),
            TestState::Err(message) => Some(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .text_size(theme::text::SM)
                    .text_color(p.status_err_text)
                    .child(div().mt(px(2.)).child(icon(
                        IconName::CircleAlert,
                        16.,
                        p.status_err_text,
                    )))
                    .child(div().min_w_0().flex_1().child(message.clone())),
            ),
            _ => None,
        }
    }
}

impl Focusable for ConnectionDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ConnectionDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        if self.step == Step::Type {
            return self.render_type_step(&p, cx).into_any_element();
        }
        let valid = self.valid();
        // `max-h-[calc(100vh-2rem)] overflow-y-auto`: the dialog keeps 16 px
        // margins plus its own padding; the form scrolls inside.
        let max_h = (window.viewport_size().height - px(DIALOG_CHROME_HEIGHT)).max(px(200.));
        let ssh = self.ssh();
        let row2 = |a: gpui::Div, b: gpui::Div| {
            div()
                .flex()
                .gap(px(12.))
                .child(a.flex_1().flex_basis(px(0.)))
                .child(b.flex_1().flex_basis(px(0.)))
        };
        let row_port = |a: gpui::Div, b: gpui::Div| {
            div()
                .flex()
                .gap(px(12.))
                .child(a.flex_1())
                .child(b.w(px(96.)).flex_none())
        };

        // DialogHeader (flex-col gap-2): the title, then the description
        // (text-sm text-muted-foreground).
        let header = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(self.render_title(&p))
            .child(
                div()
                    .text_size(theme::text::SM)
                    .line_height(theme::text::SM_LINE)
                    .text_color(p.quiet)
                    .child(DESCRIPTION),
            );

        let redis = self.cfg.kind == DbKind::Redis;
        let snowflake = self.cfg.kind == DbKind::Snowflake;
        let sf = self.cfg.snowflake();

        let ssl = Self::select(
            "ssl-mode",
            self.cfg.ssl_mode,
            if redis {
                REDIS_SSL_MODES.to_vec()
            } else {
                SSL_MODES.to_vec()
            },
            |this, mode, cx| this.set_ssl_mode(mode, cx),
            cx,
        );
        let mut env_choices: Vec<(Option<Environment>, &'static str)> = vec![(None, "None")];
        env_choices.extend(ENVIRONMENTS.iter().map(|&(e, l)| (Some(e), l)));
        let env = Self::select(
            "environment",
            self.cfg.environment,
            env_choices,
            |this, env, cx| this.set_environment(env, cx),
            cx,
        );

        let checks = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(20.))
            .gap_y(px(8.))
            .when(!(snowflake && sf.auth == SnowflakeAuth::Browser), |el| {
                el.child(kit::checkbox::sized(
                    check_box(
                        "save-password",
                        if snowflake && sf.auth == SnowflakeAuth::KeyPair {
                            "Save passphrase"
                        } else {
                            "Save password"
                        },
                        &p,
                    )
                    .checked(self.save_password)
                    .on_click(
                        cx.listener(|this, on: &bool, _, cx| this.set_save_password(*on, cx)),
                    ),
                ))
            })
            .child(
                div()
                    .id("read-only-wrap")
                    .tooltip(super::chrome::tooltip(read_only_tooltip(self.cfg.kind)))
                    .child(kit::checkbox::sized(
                        check_box("read-only", "Read-only", &p)
                            .checked(self.cfg.read_only)
                            .on_click(
                                cx.listener(|this, on: &bool, _, cx| this.set_read_only(*on, cx)),
                            ),
                    )),
            );

        let read_only_note = (snowflake && self.cfg.read_only).then(|| {
            div()
                .id("snowflake-read-only-note")
                .mt(px(-4.))
                .text_size(theme::text::XS)
                .text_color(p.quiet)
                .child(SNOWFLAKE_READ_ONLY_NOTE)
        });

        let production = conn_tag::is_production(environment(&self.cfg)).then(|| {
            div()
                .mt(px(-4.))
                .text_size(theme::text::XS)
                .text_color(p.quiet)
                .child("Destructive statements on production always ask for confirmation.")
        });

        let ssh_section = (!snowflake).then(|| self.render_ssh(&ssh, &p, cx));

        let footer = self.render_footer(valid, &p, cx);

        let server = if snowflake {
            self.render_snowflake(&sf, &p, cx)
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(row_port(
                    Self::field("Host", self.text_input(Field::Host, false, &p), cx),
                    Self::field("Port", self.text_input(Field::Port, false, &p), cx),
                ))
                .child(row2(
                    Self::field(
                        if redis {
                            "User (ACL, optional)"
                        } else {
                            "User"
                        },
                        self.text_input(Field::User, false, &p),
                        cx,
                    ),
                    Self::field("Password", self.text_input(Field::Password, false, &p), cx),
                ))
                .child(row2(
                    Self::field(
                        if redis { "Database index" } else { "Database" },
                        self.text_input(Field::Database, false, &p),
                        cx,
                    ),
                    Self::field(if redis { "TLS" } else { "SSL" }, ssl, cx),
                ))
        };

        div()
            .id("connection-dialog")
            .track_focus(&self.focus_handle)
            .max_h(max_h)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_color(p.body)
            .child(header)
            .when(self.editing.is_some(), |el| el.child(self.render_kinds(cx)))
            .child(Self::field(
                "Name",
                self.text_input(Field::Name, false, &p),
                cx,
            ))
            .child(server)
            .child(row2(
                Self::field("Environment", env, cx),
                self.render_colors(cx),
            ))
            .child(checks)
            .children(read_only_note)
            .children(production)
            .children(ssh_section)
            .children(self.render_test_result(cx))
            .child(footer)
            .into_any_element()
    }
}

impl ConnectionDialog {
    /// The title row: the title, "Step n of 2" (a new data source) and
    /// dialog.tsx's close button (a 16 px X at 70 %).
    fn render_title(&self, p: &Palette) -> gpui::Div {
        let close = div()
            .id("connection-dialog-close")
            .flex_none()
            .mr(px(-2.))
            .rounded(px(2.))
            .cursor_pointer()
            .opacity(0.7)
            .hover(|s| s.opacity(1.))
            .tooltip(super::chrome::tooltip("Close"))
            .on_click(|_, window, cx| window.close_dialog(cx))
            .child(icon(IconName::X, 16., p.body));
        let step = self.editing.is_none().then(|| {
            div()
                .text_size(theme::text::XS)
                .line_height(theme::text::BASE_LINE)
                .text_color(p.quiet)
                .child(match self.step {
                    Step::Type => "Step 1 of 2",
                    Step::Form => "Step 2 of 2",
                })
        });
        div()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .text_size(theme::text::BASE)
                    .line_height(theme::text::BASE_LINE)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p.body)
                    .child(self.title()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .children(step)
                    .child(close),
            )
    }

    /// Step 1 (design 1a): the type search, the types as tiles, a URL to
    /// paste instead, Cancel and Continue.
    fn render_type_step(&self, p: &Palette, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let shown = self.visible_kinds(cx);
        let current = self.cfg.kind;
        let tiles = DbKind::ALL.map(|kind| {
            let visible = shown.contains(&kind);
            let on = visible && kind == current;
            div()
                .id(match kind {
                    DbKind::Postgres => "kind-postgres",
                    DbKind::Redis => "kind-redis",
                    DbKind::Snowflake => "kind-snowflake",
                })
                .flex()
                .flex_1()
                .flex_basis(px(0.))
                .min_w_0()
                .items_center()
                .gap(px(10.))
                .p(px(10.))
                .rounded(theme::radius::LG)
                .border_1()
                .border_color(if on { p.ring } else { p.border_strong })
                .when(on, |d| d.bg(p.ring.opacity(0.12)))
                .when(!on, |d| d.cursor_pointer().hover(|s| s.bg(p.hover)))
                // Filtered out: keeps its place so the others don't move.
                .when(!visible, |d| d.invisible())
                .on_click(cx.listener(move |this, e: &gpui::ClickEvent, window, cx| {
                    this.set_kind(kind, window, cx);
                    if e.click_count() >= 2 {
                        this.continue_to_form(window, cx);
                    }
                }))
                .child(
                    div()
                        .flex_none()
                        .size(px(26.))
                        .rounded(theme::radius::MD)
                        .bg(p.muted)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(super::chrome::db_logo(kind, 16.)),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(theme::text::SM)
                        .text_color(if on { p.body } else { p.soft })
                        .child(kind.label()),
                )
        });
        let none = shown.is_empty().then(|| {
            div()
                .text_size(theme::text::SM)
                .text_color(p.quiet)
                .child("No source matches the search.")
        });
        let url = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pt(px(12.))
            .border_t_1()
            .border_color(p.border)
            .child(
                div()
                    .text_size(theme::text::XS)
                    .text_color(p.quiet)
                    .child(URL_NOTE),
            )
            .child(self.text_input(Field::Url, true, p));
        let footer = div()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .child(
                md_button(Button::new("cancel").ghost(), "Cancel")
                    .text_color(p.body)
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            )
            .child(
                md_button(Button::new("continue").primary(), "Continue")
                    .disabled(shown.is_empty())
                    .on_click(cx.listener(|this, _, window, cx| this.continue_to_form(window, cx))),
            );
        div()
            .id("connection-dialog")
            .track_focus(&self.focus_handle)
            .flex()
            .flex_col()
            .gap(px(16.))
            .text_color(p.body)
            .child(self.render_title(p))
            .child(
                Input::new(&self.search)
                    .w_full()
                    .large()
                    .bg(p.input.opacity(0.3)),
            )
            .child(div().flex().gap(px(8.)).children(tiles))
            .children(none)
            .child(url)
            .child(footer)
    }

    /// Snowflake's account, sign-in, database, warehouse and role.
    fn render_snowflake(
        &self,
        sf: &SnowflakeSettings,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let row2 = |a: gpui::Div, b: gpui::Div| {
            div()
                .flex()
                .gap(px(12.))
                .child(a.flex_1().flex_basis(px(0.)))
                .child(b.flex_1().flex_basis(px(0.)))
        };
        let auth = Self::select(
            "snowflake-auth",
            sf.auth,
            SnowflakeAuth::ALL.map(|a| (a, a.label())).to_vec(),
            |this, auth, cx| this.set_snowflake_auth(auth, cx),
            cx,
        );
        let password = match sf.auth {
            SnowflakeAuth::KeyPair => Some("Key passphrase (if encrypted)"),
            SnowflakeAuth::Password => Some("Password"),
            SnowflakeAuth::Browser => None,
        };
        let auth = Self::field("Authentication", auth, cx);
        // Authentication with its secret beside it (browser SSO has none).
        let sign_in = match password {
            Some(label) => row2(
                auth,
                Self::field(label, self.text_input(Field::Password, false, p), cx),
            ),
            None => auth,
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(Self::field(
                "Account",
                self.text_input(Field::SfAccount, false, p),
                cx,
            ))
            .child(row2(
                Self::field("User", self.text_input(Field::User, false, p), cx),
                Self::field("Database", self.text_input(Field::Database, false, p), cx),
            ))
            .child(row2(
                Self::field(
                    "Warehouse",
                    self.text_input(Field::SfWarehouse, false, p),
                    cx,
                ),
                Self::field("Role", self.text_input(Field::SfRole, false, p), cx),
            ))
            .child(sign_in)
            .when(sf.auth == SnowflakeAuth::KeyPair, |el| {
                el.child(Self::field(
                    "Private key file (PKCS#8 .p8)",
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(div().flex_1().min_w_0().child(self.text_input(
                            Field::SfKey,
                            true,
                            p,
                        )))
                        .child(
                            Button::new("browse-snowflake-key")
                                .outline()
                                .label("Browse…")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.browse_into(Field::SfKey, window, cx)
                                })),
                        ),
                    cx,
                ))
            })
            .when(sf.auth == SnowflakeAuth::Browser, |el| {
                el.child(
                    div()
                        .mt(px(-4.))
                        .text_size(theme::text::XS)
                        .text_color(p.quiet)
                        .child(
                            "Connecting opens your browser to sign in with your identity provider.",
                        ),
                )
            })
    }

    fn render_ssh(&self, ssh: &SshTunnel, p: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        let row2 = |a: gpui::Div, b: gpui::Div| {
            div()
                .flex()
                .gap(px(12.))
                .child(a.flex_1().flex_basis(px(0.)))
                .child(b.flex_1().flex_basis(px(0.)))
        };
        let row_port = |a: gpui::Div, b: gpui::Div| {
            div()
                .flex()
                .gap(px(12.))
                .child(a.flex_1())
                .child(b.w(px(96.)).flex_none())
        };
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .border_t_1()
            .border_color(p.border)
            .pt(px(12.))
            .child(
                div()
                    .id("ssh-wrap")
                    .w_full()
                    .tooltip(super::chrome::tooltip(
                        "Connect through an SSH server, with the system ssh",
                    ))
                    .child(kit::checkbox::sized(
                        check_box("ssh-enabled", "SSH tunnel", p)
                            .checked(ssh.enabled)
                            .on_click(
                                cx.listener(|this, on: &bool, _, cx| this.set_ssh_enabled(*on, cx)),
                            ),
                    )),
            )
            .when(ssh.enabled, |el| {
                let auth = Self::select(
                    "ssh-auth",
                    ssh.auth,
                    SSH_AUTH.to_vec(),
                    |this, auth, cx| this.set_ssh_auth(auth, cx),
                    cx,
                );
                el.child(row_port(
                    Self::field("SSH host", self.text_input(Field::SshHost, false, p), cx),
                    Self::field("SSH port", self.text_input(Field::SshPort, false, p), cx),
                ))
                .child(row2(
                    Self::field("SSH user", self.text_input(Field::SshUser, false, p), cx),
                    Self::field("Authentication", auth, cx),
                ))
                .when(ssh.auth == SshAuth::KeyFile, |el| {
                    el.child(Self::field(
                        "Private key file",
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(self.text_input(
                                Field::SshKey,
                                true,
                                p,
                            )))
                            .child(
                                Button::new("browse-key")
                                    .outline()
                                    .label("Browse…")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.browse_key_file(window, cx)
                                    })),
                            ),
                        cx,
                    ))
                })
                .child(
                    div()
                        .mt(px(-4.))
                        .text_size(theme::text::XS)
                        .text_color(p.quiet)
                        .child(SSH_NOTE),
                )
            })
    }

    fn render_footer(&self, valid: bool, p: &Palette, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(self.editing.is_none(), |el| {
                        el.child(
                            md_button(Button::new("back").ghost(), "Back")
                                .icon(Icon::new(IconName::ChevronLeft))
                                .text_color(p.body)
                                .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                        )
                    })
                    .child(
                        md_button(Button::new("test-connection").outline(), "Test connection")
                            .border_color(p.border)
                            .bg(gpui::transparent_black())
                            .loading(self.test == TestState::Running)
                            .disabled(!valid || self.test == TestState::Running)
                            .on_click(cx.listener(|this, _, window, cx| this.run_test(window, cx))),
                    )
                    .when(self.editing.is_some(), |el| {
                        let confirm = self.confirm_delete;
                        let button = md_button(
                            Button::new("delete-connection"),
                            if confirm { "Click to delete" } else { "Delete" },
                        )
                        .icon(Icon::new(IconName::Trash))
                        .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx)));
                        el.child(if confirm {
                            button.with_variant(ButtonVariant::Danger)
                        } else {
                            button.ghost().text_color(p.quiet)
                        })
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        md_button(Button::new("cancel").ghost(), "Cancel")
                            .text_color(p.body)
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        md_button(
                            Button::new("save").primary(),
                            if self.editing.is_some() {
                                "Save"
                            } else {
                                "Save and connect"
                            },
                        )
                        .disabled(!valid || self.busy)
                        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    ),
            )
    }
}

/// Inputs and select triggers: `h-9`.
const FIELD_HEIGHT: Pixels = px(36.);

/// dialog.tsx's surface (`DIALOG_SURFACE_CLASSES`): centred in the window,
/// `bg-popover`, `rounded-xl`, `px-[18px] py-4` (gpui-component's sits a
/// tenth of the window down, on the window background, 16 px all round).
pub fn dialog_surface(dialog: Dialog, cx: &App) -> Dialog {
    let p = cx.palette();
    dialog
        .centered()
        .bg(p.popover)
        .rounded(theme::radius::XL)
        .px(px(18.))
        .py(px(16.))
}

/// button.tsx `size="md"`: 30 px, `rounded-[5px] px-3.5`, text-sm
/// font-medium (the dialog footers).
pub fn md_button(button: Button, label: &'static str) -> Button {
    button
        .with_size(px(30.))
        .h(px(30.))
        .px(px(14.))
        .rounded(px(5.))
        .child(
            div()
                .text_size(theme::text::SM)
                .line_height(theme::text::SM_LINE)
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(label),
        )
}

/// A labelled checkbox as the dialog's `Label` + `Checkbox`
/// ([`kit::checkbox::checkbox`]: a 16 px box, `gap-2`, text-sm
/// `text-soft`); wrap it with [`kit::checkbox::sized`].
fn check_box(id: &'static str, label: &'static str, p: &Palette) -> Checkbox {
    kit::checkbox::checkbox(id, false, label, p)
}

/// Opens the connection dialog: `None` adds a data source (⌘O), `Some(id)`
/// edits that one. Called by the explorer (p3/explorer) and the ⌘O action.
pub fn open(edit: Option<String>, window: &mut Window, cx: &mut App) {
    open_view(edit, window, cx);
}

/// Opens the dialog for a new data source of `kind` (the explorer's "Add
/// PostgreSQL" / "Add Redis").
/// The type is picked already, so it opens on the form.
pub fn open_new(kind: DbKind, window: &mut Window, cx: &mut App) {
    open_new_view(kind, window, cx);
}

/// [`open_new`], returning the dialog's view (tests).
pub fn open_new_view(
    kind: DbKind,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<ConnectionDialog>> {
    let view = open_view(None, window, cx)?;
    view.update(cx, |v, cx| {
        v.set_kind(kind, window, cx);
        v.go_to_form(window, cx);
    });
    Some(view)
}

/// [`open`], returning the dialog's view (tests, dev hooks).
pub fn open_view(
    edit: Option<String>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<ConnectionDialog>> {
    let state = AppState::try_global(cx)?.clone();
    let view = cx.new(|cx| {
        ConnectionDialog::new(
            edit,
            state.connections.clone(),
            Some(state.prefs.clone()),
            window,
            cx,
        )
    });
    let first = Cell::new(true);
    let content = view.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        if first.replace(false) {
            // The type search on step 1, else the name.
            let v = content.read(cx);
            let handle = match v.step {
                Step::Type => v.search.read(cx).focus_handle(cx),
                Step::Form => v.input(Field::Name).read(cx).focus_handle(cx),
            };
            window.focus(&handle, cx);
        }
        dialog_surface(dialog, cx)
            .w(px(DIALOG_WIDTH))
            .close_button(false)
            // Enter in a field reaches the dialog's Confirm after the field's
            // PressEnter (Continue on step 1, Save on the form): keep it
            // open; `submit` closes it once saved.
            .on_ok(|_, _, _| false)
            .child(content.clone())
    });
    Some(view)
}

/// Asks to delete a saved connection (with confirmation), then deletes it
/// (its password and query history too).
pub fn confirm_delete(id: String, window: &mut Window, cx: &mut App) {
    let Some(state) = AppState::try_global(cx).cloned() else {
        return;
    };
    let Some(name) = state
        .connections
        .read(cx)
        .get(&id)
        .map(|c| c.config.name.clone())
    else {
        return;
    };
    window.open_alert_dialog(cx, move |alert, _, _| {
        let connections = state.connections.clone();
        let toasts = state.toasts.clone();
        let id = id.clone();
        alert
            .title(format!("Delete {name}?"))
            .description("Its settings, saved password and query history are removed.")
            .show_cancel(true)
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                let task = connections.update(cx, |c, cx| c.delete(&id, cx));
                let toasts = toasts.clone();
                cx.spawn(async move |cx| {
                    if let Err(e) = task.await {
                        toasts.update(cx, |t, cx| {
                            t.report_error("Could not delete the connection", e.message, cx);
                        });
                    }
                })
                .detach();
                true
            })
    });
}

/// Dev hook (feature `dev-hooks`): `BOA_DEV_DIALOG=new|url|ssh|edit|prompt`
/// opens the dialog (or the password prompt) in a scripted state for
/// screenshots. `edit` / `prompt` use the first saved connection (with
/// `BOA_DEV_CONNECTION=1`: "Local dev").
#[cfg(feature = "dev-hooks")]
pub mod dev {
    use gpui::{App, Window};

    use super::{Field, open_view};
    use crate::app_state::AppState;

    pub const ENV: &str = "BOA_DEV_DIALOG";

    pub fn apply(window: &mut Window, cx: &mut App) {
        let Some(what) = std::env::var(ENV).ok().filter(|v| !v.is_empty()) else {
            return;
        };
        let Some(state) = AppState::try_global(cx).cloned() else {
            return;
        };
        match what.as_str() {
            "edit" | "prompt" => {
                // Once the saved list is in.
                let load = state.connections.update(cx, |c, cx| c.load(cx));
                let handle = window.window_handle();
                cx.spawn(async move |cx| {
                    load.await;
                    handle
                        .update(cx, |_, window, cx| {
                            let Some(id) = state
                                .connections
                                .read(cx)
                                .saved
                                .last()
                                .map(|c| c.config.id.clone())
                            else {
                                return;
                            };
                            if what == "edit" {
                                open_view(Some(id), window, cx);
                            } else {
                                state.connections.update(cx, |c, cx| {
                                    c.ask_password(
                                        &id,
                                        Some(format!(
                                            "password authentication failed for user \"{}\"",
                                            "boa"
                                        )),
                                        cx,
                                    )
                                });
                            }
                        })
                        .ok();
                })
                .detach();
            }
            other => {
                let Some(view) = open_view(None, window, cx) else {
                    return;
                };
                view.update(cx, |v, cx| match other {
                    "url" => v.set_field_text(
                        Field::Url,
                        "postgresql://analyst:s3cret@db.internal.example.com:6432/warehouse?sslmode=require",
                        window,
                        cx,
                    ),
                    "ssh" => {
                        v.set_field_text(Field::Name, "Production (via bastion)", window, cx);
                        v.set_field_text(Field::Host, "10.0.12.7", window, cx);
                        v.set_ssh_enabled(true, cx);
                        v.set_ssh_auth(boa_core::connections::SshAuth::KeyFile, cx);
                        v.set_field_text(Field::SshHost, "bastion.example.com", window, cx);
                        v.set_field_text(Field::SshUser, "deploy", window, cx);
                        v.set_field_text(Field::SshKey, "~/.ssh/id_ed25519", window, cx);
                        v.set_environment(Some(boa_core::connections::Environment::Production), cx);
                    }
                    _ => {}
                });
            }
        }
    }
}

#[cfg(test)]
mod tests;
