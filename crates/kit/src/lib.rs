//! kit: the GPUI building blocks Boa and Civet share, so both apps look and
//! behave the same. Nothing here knows about Postgres or terminals.
//!
//! - [`theme`]: the shared dark palette, type scale, radii and fonts, mapped
//!   onto gpui-component's `Theme`.
//! - [`assets`]: the bundled Geist faces and a layered asset source.
//! - [`chrome`]: icons, the ghost icon button, menu rows, status dots,
//!   keycaps, window dragging from title rows.
//! - [`checkbox`]: gpui-component's `Checkbox` at its Tailwind size.
//! - [`toasts`]: the toasts model and its overlay view.
//! - [`panel_resize`]: side-panel resize handles and drag arithmetic.
//! - [`platform`]: macOS wake / network-change events and the
//!   `applicationShouldTerminate:` hook (the only `unsafe` in kit).
//! - [`dev`] (feature `dev`): drive a window from a command file; with
//!   `screenshot`, render one offscreen to a PNG.
//! - `updater` (feature `updater`): self-update from a tauri-plugin-updater
//!   style release feed: `latest.json`, minisign verification, the `.app`
//!   swap and relaunch, and the check → download → ready state machine.
//!
//! See README.md for how an app uses it. GPUI is pinned with `=` (see the
//! workspace `Cargo.toml`): an app must use exactly the gpui /
//! gpui-component versions kit is built against.

pub mod assets;
pub mod checkbox;
pub mod chrome;
#[cfg(feature = "dev")]
pub mod dev;
pub mod panel_resize;
pub mod platform;
pub mod theme;
pub mod toasts;
#[cfg(feature = "updater")]
pub mod updater;
