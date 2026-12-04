//! `BOA_DEV_INPUT=<file>` (feature `dev-hooks`): drive the main window from a
//! script, for end-to-end checks of the real app when the shell running the
//! agent has no Accessibility permission. Every line appended to the file is
//! one command (`key cmd-t`, `type …`, `click X Y [2] [cmd,shift]`,
//! `rclick X Y`, `move X Y`, `wait MS`, `front`, `shot PATH`); after each,
//! the number of commands done is written to `<file>.done`. The driver is
//! kit's ([`kit::dev::input`], which documents the commands); `front` is
//! ignored with `BOA_DEV_BACKGROUND`, and `shot` needs feature `screenshot`.
//!
//! Never compiled into release builds.

use gpui::App;
use gpui_component::Root;

/// The variable naming the command file.
pub const ENV: &str = "BOA_DEV_INPUT";

/// Starts polling the command file named by [`ENV`], if set.
pub fn start(window: gpui::WindowHandle<Root>, cx: &mut App) {
    if let Some(path) = std::env::var_os(ENV).filter(|v| !v.is_empty()) {
        kit::dev::input::start(path.into(), window.into(), crate::app::background(), cx);
    }
}
