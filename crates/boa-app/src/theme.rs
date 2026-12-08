//! Boa's theme: kit's colour themes ([`kit::theme`]: the original
//! main.css `.dark` block as Default Dark, VS Code's stock themes and a few
//! popular ones, the type scale and fonts) plus Boa's own tokens, the SQL
//! editor's surface and highlighting, taken from the theme's editor and
//! syntax colours.
//!
//! [`Palette`] derefs to kit's palette, so `cx.palette().body` and
//! `cx.palette().sql_keyword` both work; read it with `cx.palette()`
//! ([`ActivePalette`]). The type scale, radii and fonts are kit's, re-exported
//! here (see [`kit::theme`] for the 13 px rem and porting Tailwind sizes).
//!
//! The theme is the `theme` pref: [`follow_prefs`] applies it at startup and
//! whenever it changes, [`set`] switches to one (the theme picker's preview).
//! Views read colours in `render`; whatever keeps a colour (the SQL editor's
//! highlighter) observes the [`Palette`] global.

use std::ops::Deref;
use std::sync::Arc;

use gpui::{App, Entity, Global, Hsla};
use gpui_component::Theme;
use kit::theme::hex;
pub use kit::theme::{GEIST, MONO_FONT, UI_FONT, radius, text};

use crate::models::prefs::{Prefs, PrefsChanged};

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
    /// The default theme: main.css `.dark` and Boa's SQL colours.
    pub fn dark() -> Self {
        Self::from_base(kit::theme::Palette::dark())
    }

    /// Boa's palette over a kit theme. The default theme keeps main.css's
    /// SQL colours (built from its status and text tokens); every other
    /// theme highlights SQL with its own token colours.
    pub fn from_base(base: kit::theme::Palette) -> Self {
        let e = base.editor;
        let (editor, editor_line, editor_gutter, editor_gutter_active, editor_divider) =
            (e.background, e.line, e.gutter, e.gutter_active, e.divider);
        if base.theme.id == kit::theme::DEFAULT_THEME {
            return Self {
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
            };
        }
        let s = base.syntax;
        Self {
            editor,
            editor_line,
            editor_gutter,
            editor_gutter_active,
            editor_divider,

            sql_keyword: s.keyword,
            // Built-in types (`int`, `text`) are language constants.
            sql_type: s.constant,
            sql_function: s.function,
            sql_string: s.string,
            sql_number: s.number,
            sql_comment: s.comment,
            sql_param: s.variable,
            sql_table: s.type_,
            sql_column: s.property,
            sql_operator: s.operator,
            base,
        }
    }

    /// The built-in theme `id` (the default one for an unknown id).
    pub fn named(id: &str) -> Self {
        Self::from_base(kit::theme::Palette::named_or_default(id))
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

/// Installs the default theme ([`kit::theme::init`]), then Boa's palette and
/// the SQL editor's colours. Call after `gpui_component::init`; the saved
/// theme follows with [`follow_prefs`].
pub fn init(cx: &mut App) {
    kit::theme::init(cx);
    install(Palette::dark(), cx);
}

/// Switches to the built-in theme `id` (the default one for an unknown id):
/// kit's theme, gpui-component's colours, Boa's palette; every window
/// redraws. Doesn't save it (see the `theme` pref).
pub fn set(id: &str, cx: &mut App) {
    if cx.try_global::<Palette>().is_some_and(|p| p.theme.id == id) {
        return;
    }
    let base = kit::theme::set(id, cx);
    install(Palette::from_base(base), cx);
}

/// The id of the theme on now.
pub fn current(cx: &App) -> &'static str {
    cx.try_global::<Palette>()
        .map_or(kit::theme::DEFAULT_THEME, |p| p.theme.id)
}

fn install(palette: Palette, cx: &mut App) {
    let p = palette.clone();
    Theme::update(cx, move |theme| apply_editor(&p, theme));
    cx.set_global(palette);
}

/// Applies the `theme` pref now and whenever it changes.
pub fn follow_prefs(prefs: &Entity<Prefs>, cx: &mut App) {
    let id = prefs.read(cx).get().theme.clone();
    set(&id, cx);
    cx.subscribe(prefs, |prefs, event: &PrefsChanged, cx| {
        let id = prefs.read(cx).get().theme.clone();
        if id != event.prev.theme {
            set(&id, cx);
        }
    })
    .detach();
}

/// The SQL editor (gpui-component's Editor reads these from the highlight
/// theme on every render): main.css `--editor*`.
fn apply_editor(p: &Palette, theme: &mut Theme) {
    let mut highlight = (*theme.highlight_theme).clone();
    highlight.style.editor_background = Some(p.editor);
    // kit's `editor`, under Boa's `editor` (its background).
    highlight.style.editor_foreground = Some(p.base.editor.foreground);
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

    #[test]
    fn boa_cores_default_theme_is_kits() {
        assert_eq!(
            boa_core::state::prefs::DEFAULT_THEME,
            kit::theme::DEFAULT_THEME
        );
        assert!(kit::theme::find(boa_core::state::prefs::DEFAULT_THEME).is_some());
    }

    /// The default theme looks exactly as before themes existed.
    #[test]
    fn the_default_theme_keeps_main_css_sql_colours() {
        let p = Palette::named(kit::theme::DEFAULT_THEME);
        assert_eq!(p, Palette::dark());
        assert_eq!(p.editor_gutter, hex(0x4b5059));
        assert_eq!(p.editor_gutter_active, hex(0xa1a3ab));
        assert_eq!(p.editor_divider, hex(0x313438));
        assert_eq!(p.sql_type, p.status_err_text);
        assert_eq!(p.sql_function, p.link);
        assert_eq!(p.sql_string, hex(0xb5bd68));
        assert_eq!(p.sql_number, p.status_ok);
        assert_eq!(p.sql_comment, p.dim);
        assert_eq!(p.sql_param, hex(0x7bafe9));
        assert_eq!(p.sql_table, hex(0xa78bfa));
        assert_eq!(p.sql_column, hex(0xc4b5fd));
        assert_eq!(p.sql_operator, p.quiet);
        // An unknown id is the default theme.
        assert_eq!(Palette::named("no-such-theme"), p);
    }

    #[test]
    fn other_themes_take_their_editor_and_token_colours() {
        let p = Palette::named("light-modern");
        let k = kit::theme::Palette::named("light-modern").unwrap();
        assert!(!p.is_dark());
        assert_eq!(p.background, k.background);
        assert_eq!(p.editor, k.editor.background);
        assert_eq!(p.editor_line, k.editor.line);
        assert_eq!(p.editor_gutter, k.editor.gutter);
        assert_eq!(p.editor_divider, k.editor.divider);
        assert_eq!(p.sql_keyword, k.syntax.keyword);
        assert_eq!(p.sql_string, k.syntax.string);
        assert_eq!(p.sql_function, k.syntax.function);
        assert_eq!(p.sql_comment, k.syntax.comment);
        assert_eq!(p.sql_table, k.syntax.type_);
        assert_eq!(p.sql_column, k.syntax.property);
        assert_ne!(p.sql_keyword, Palette::dark().sql_keyword);
    }

    #[gpui::test]
    fn set_switches_boas_palette_kits_and_gpui_components(cx: &mut gpui::TestAppContext) {
        use gpui_component::ActiveTheme as _;
        cx.update(|cx| {
            gpui_component::init(cx);
            init(cx);
            assert_eq!(current(cx), kit::theme::DEFAULT_THEME);
            set("dracula", cx);
            assert_eq!(current(cx), "dracula");
            let p = ActivePalette::palette(cx).clone();
            assert_eq!(p, Palette::named("dracula"));
            assert_eq!(kit::theme::ActivePalette::palette(cx).theme.id, "dracula");
            assert_eq!(cx.theme().background, p.background);
            assert_eq!(
                cx.theme().highlight_theme.style.editor_background,
                Some(p.editor)
            );
            set("github-light", cx);
            assert!(!cx.theme().is_dark());
            assert_eq!(
                cx.theme().highlight_theme.style.editor_foreground,
                Some(hex(0x1f2328))
            );
        });
    }

    #[gpui::test]
    fn the_theme_pref_applies_at_startup_and_on_change(cx: &mut gpui::TestAppContext) {
        use boa_core::state::prefs as core;
        use gpui::AppContext as _;
        let prefs = cx.update(|cx| {
            gpui_component::init(cx);
            init(cx);
            let saved = core::Prefs {
                theme: "nord".into(),
                ..core::Prefs::default()
            };
            let prefs = cx.new(|_| Prefs::in_memory(saved));
            follow_prefs(&prefs, cx);
            prefs
        });
        cx.update(|cx| assert_eq!(current(cx), "nord"));
        prefs.update(cx, |p, cx| p.update(cx, |p| p.theme = "light-plus".into()));
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(current(cx), "light-plus"));
        // Another pref changing leaves a previewed theme alone.
        cx.update(|cx| set("monokai", cx));
        prefs.update(cx, |p, cx| p.update(cx, |p| p.row_limit = 100));
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(current(cx), "monokai"));
    }
}
