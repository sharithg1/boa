//! Marks development builds so they can't be mistaken for the installed Boa
//! (same window, same title, same connections): a badge in the status bar
//! ("DEV BUILD · <branch>", the branch the app was built from) and a strip of
//! colour along the window's top edge, which shows in Mission Control's
//! thumbnails.
//!
//! Debug builds show it, release builds don't. `BOA_DEV_LABEL` overrides:
//! empty hides it (screenshots meant to look like a release), any other text
//! shows that text instead, in any build (e.g. a local `--release` run).

use std::sync::OnceLock;

use gpui::{Div, Hsla, SharedString, div, prelude::*, px};

use crate::theme;

/// The override (see the module docs).
pub const LABEL_ENV: &str = "BOA_DEV_LABEL";

/// Fuchsia: unlike every connection colour and environment badge, and the
/// same in every theme.
const COLOR: u32 = 0xc026d3;

/// The strip's height along the window's top edge.
const STRIP_HEIGHT: f32 = 2.;

/// The label, or None for a build that isn't marked. Read once.
pub fn label() -> Option<SharedString> {
    static LABEL: OnceLock<Option<SharedString>> = OnceLock::new();
    LABEL
        .get_or_init(|| {
            resolve(
                cfg!(debug_assertions),
                std::env::var(LABEL_ENV).ok(),
                env!("BOA_BUILD_BRANCH"),
            )
        })
        .clone()
}

/// The label for a build (`debug`), the `BOA_DEV_LABEL` value and the
/// branch it was built from (empty when unknown or detached).
fn resolve(debug: bool, env: Option<String>, branch: &str) -> Option<SharedString> {
    match env {
        Some(text) => {
            let text = text.trim();
            (!text.is_empty()).then(|| SharedString::from(text.to_owned()))
        }
        None if debug && branch.is_empty() => Some("DEV BUILD".into()),
        None if debug => Some(format!("DEV BUILD · {branch}").into()),
        None => None,
    }
}

/// The label as a badge, for the status bar (after the Database Output
/// toggle). Truncates very long branch names.
pub fn badge(label: SharedString) -> Div {
    div()
        .flex_none()
        .max_w(px(320.))
        .rounded(px(3.))
        .px(px(5.))
        .py(px(1.))
        .bg(color())
        .font_family(theme::MONO_FONT)
        .text_size(px(9.5))
        .line_height(px(12.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(gpui::white())
        .truncate()
        .child(label)
}

/// The strip along the window's top edge (absolute: put it last in the
/// root so it paints over everything; it takes no mouse events).
pub fn strip() -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(STRIP_HEIGHT))
        .bg(color())
}

fn color() -> Hsla {
    kit::theme::hex(COLOR)
}

#[cfg(test)]
mod tests {
    use super::resolve;

    #[test]
    fn debug_builds_name_their_branch() {
        assert_eq!(
            resolve(true, None, "fix-grid").as_deref(),
            Some("DEV BUILD · fix-grid")
        );
        assert_eq!(resolve(true, None, "").as_deref(), Some("DEV BUILD"));
    }

    #[test]
    fn release_builds_are_unmarked() {
        assert_eq!(resolve(false, None, "main"), None);
    }

    #[test]
    fn the_env_var_overrides() {
        assert_eq!(resolve(true, Some(String::new()), "main"), None);
        assert_eq!(resolve(true, Some("  ".into()), "main"), None);
        assert_eq!(
            resolve(false, Some(" local release ".into()), "main").as_deref(),
            Some("local release")
        );
    }
}
