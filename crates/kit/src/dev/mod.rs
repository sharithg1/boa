//! Development hooks (feature `dev`; never in release builds): driving a
//! window from a script ([`input`]) and, with feature `screenshot`,
//! rendering a window to a PNG offscreen ([`save_frame`]). For checks of the
//! real app by scripts and agents on someone's desktop, without bringing the
//! app to the front or needing Accessibility / Screen Recording permission.

pub mod input;

/// Draws a fresh frame of `window` and writes it to `path` as a PNG. Works
/// for a hidden or occluded window (which draws no frames by itself) and
/// needs no Screen Recording permission. Native parts (traffic lights,
/// menus) are not in the image. Call it through `App::update_window`, not
/// `WindowHandle::update`: that leases the root view, and drawing needs it.
#[cfg(feature = "screenshot")]
pub fn save_frame(
    window: &mut gpui::Window,
    cx: &mut gpui::App,
    path: &std::path::Path,
) -> anyhow::Result<()> {
    use anyhow::Context as _;

    window.refresh();
    window.draw(cx).clear(cx);
    let image = window.render_to_image().context("render_to_image")?;
    image
        .save(path)
        .with_context(|| format!("saving {}", path.display()))
}
