//! Boa's theme: kit's shared dark theme ([`kit::theme`], main.css's `.dark`
//! block, its type scale and fonts) plus Boa's own tokens, the SQL editor's
//! surface and highlighting.
//!
//! [`Palette`] derefs to kit's palette, so `cx.palette().body` and
//! `cx.palette().sql_keyword` both work; read it with `cx.palette()`
//! ([`ActivePalette`]). The type scale, radii and fonts are kit's, re-exported
//! here (see [`kit::theme`] for the 13 px rem and porting Tailwind sizes).

use std::ops::Deref;
use std::sync::Arc;

use gpui::{App, Global, Hsla};
use gpui_component::Theme;
use kit::theme::hex;
pub use kit::theme::{GEIST, MONO_FONT, UI_FONT, radius, text};

/// kit's palette plus the SQL editor's tokens (main.css `--editor*` and the
/// token kinds of lib/sql.ts).
#[derive(Debug, Clone, PartialEq)]
pub struct Palette {
    base: kit::theme::Palette,

    // SQL editor surface
    /// `--editor` #1e1f22.
    pub editor: Hsla,
    /// `--editor-line` #26282e: the caret-line band.
    pub editor_line: Hsla,
    /// `--editor-gutter` #4b5059: line numbers.
    pub editor_gutter: Hsla,
    /// `--editor-gutter-active` #a1a3ab: the caret line's number.
    pub editor_gutter_active: Hsla,
    /// `--editor-divider` #313438.
    pub editor_divider: Hsla,

    // SQL highlighting (token kinds of lib/sql.ts)
    pub sql_keyword: Hsla,
    pub sql_type: Hsla,
    pub sql_function: Hsla,
    pub sql_string: Hsla,
    pub sql_number: Hsla,
    pub sql_comment: Hsla,
    pub sql_param: Hsla,
    pub sql_table: Hsla,
    pub sql_column: Hsla,
    pub sql_operator: Hsla,
}

impl Deref for Palette {
    type Target = kit::theme::Palette;

    fn deref(&self) -> &Self::Target {
        &self.base
    }
}

impl Global for Palette {}

impl Palette {
    /// The `.dark` theme of main.css (Boa's only theme).
    pub fn dark() -> Self {
        let base = kit::theme::Palette::dark();
        Self {
            editor: hex(0x1e1f22),
            editor_line: hex(0x26282e),
            editor_gutter: hex(0x4b5059),
            editor_gutter_active: hex(0xa1a3ab),
            editor_divider: hex(0x313438),

            sql_keyword: base.status_wait,
            sql_type: base.status_err_text,
            sql_function: base.link,
            sql_string: hex(0xb5bd68),
            sql_number: base.status_ok,
            sql_comment: base.dim,
            sql_param: hex(0x7bafe9),
            sql_table: hex(0xa78bfa),
            sql_column: hex(0xc4b5fd),
            sql_operator: base.quiet,
            base,
        }
    }
}

/// Access to Boa's palette from any context that derefs to [`App`].
pub trait ActivePalette {
    fn palette(&self) -> &Palette;
}

impl ActivePalette for App {
    fn palette(&self) -> &Palette {
        self.global::<Palette>()
    }
}

/// Installs kit's theme ([`kit::theme::init`]), then Boa's palette and the
/// SQL editor's colours. Call after `gpui_component::init`.
pub fn init(cx: &mut App) {
    kit::theme::init(cx);
    let palette = Palette::dark();
    let p = palette.clone();
    Theme::update(cx, move |theme| apply_editor(&p, theme));
    cx.set_global(palette);
}

/// The SQL editor (gpui-component's Editor reads these from the highlight
/// theme on every render): main.css `--editor*`.
fn apply_editor(p: &Palette, theme: &mut Theme) {
    let mut highlight = (*theme.highlight_theme).clone();
    highlight.style.editor_background = Some(p.editor);
    highlight.style.editor_foreground = Some(p.body);
    highlight.style.editor_active_line = Some(p.editor_line);
    highlight.style.editor_line_number = Some(p.editor_gutter);
    highlight.style.editor_active_line_number = Some(p.editor_gutter_active);
    theme.highlight_theme = Arc::new(highlight);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editor_tokens_match_main_css() {
        let p = Palette::dark();
        assert_eq!(p.editor, hex(0x1e1f22));
        assert_eq!(p.editor_line, hex(0x26282e));
        assert_eq!(p.sql_keyword, p.status_wait);
        // Derefs to kit's palette.
        assert_eq!(p.background, hex(0x151616));
    }
}
