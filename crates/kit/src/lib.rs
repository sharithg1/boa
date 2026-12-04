//! kit: the GPUI building blocks Boa and Civet share, so both apps look and
//! behave the same. Nothing here knows about Postgres or terminals.
//!
//! - [`theme`]: the shared dark palette, type scale, radii and fonts, mapped
//!   onto gpui-component's `Theme`.
//! - [`assets`]: the bundled Geist faces and a layered asset source.
//!
//! GPUI is pinned with `=` (see the workspace `Cargo.toml`): an app must use
//! exactly the gpui / gpui-component versions kit is built against.

pub mod assets;
pub mod theme;
