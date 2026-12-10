//! Read-only text the user can select with the mouse and copy (⌘C): server
//! errors and the Output log's statements and details.
//!
//! gpui-base's window-wide text selection: the Root draws its layer and copies
//! the selection on ⌘C. ⌘C goes to the focused element first (an editor or a
//! grid would copy their own selection), and with nothing focused it never
//! reaches the Root, so a press in selectable text moves the focus to its
//! container ([`focus_on_press`]).

use gpui::prelude::*;
use gpui::{App, ClipboardItem, ElementId, FocusHandle, Hsla, MouseButton, SharedString};
pub use gpui_base::SelectableText;
use kit::toasts::NewToast;

use super::query_history::COPIED_TOAST_FOR;
use crate::app_state::AppState;

/// `text` as a selectable run, in its parent's font and colour (wrapping as
/// plain text does). `id`: unique among its siblings and stable between frames.
pub fn selectable(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    selection: Hsla,
) -> SelectableText {
    SelectableText::new(id, text).selection_color(selection)
}

/// `el` (which holds selectable text) tracks `focus` and takes it on a press,
/// so ⌘C copies the selected text rather than the editor's or grid's own.
/// `focus`: a handle of the view's with no ⌘C binding, tracked by only this
/// element in a frame.
pub fn focus_on_press<E: InteractiveElement>(el: E, focus: &FocusHandle) -> E {
    let handle = focus.clone();
    el.track_focus(focus)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            window.focus(&handle, cx)
        })
}

/// Copies `text` and says so in a toast (`toast`: "Error copied").
pub fn copy_text(text: String, toast: &'static str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    if let Some(state) = AppState::try_global(cx).cloned() {
        state.toasts.update(cx, |t, cx| {
            t.push_for(NewToast::info(toast), Some(COPIED_TOAST_FOR), cx);
        });
    }
}

/// An error as text to paste: its lines, then the excerpt and caret.
pub fn error_text(
    message: &str,
    detail: Option<&str>,
    excerpt: Option<&(String, String)>,
) -> String {
    let mut lines = vec![message.trim_end().to_owned()];
    lines.extend(detail.map(|d| d.trim_end().to_owned()));
    if let Some((line, caret)) = excerpt {
        lines.push(line.clone());
        lines.push(caret.clone());
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use gpui::{
        AppContext as _, Context, Entity, Focusable as _, IntoElement, Modifiers, MouseButton,
        ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window, div,
        point, px, size,
    };
    use gpui_component::Root;
    use gpui_component::input::{Input, InputState};

    use super::error_text;
    use crate::grid::error::RunError;
    use crate::tests::{TempDir, init};
    use crate::views::run_progress::run_failed;

    /// An editor (40 px) over the failed-run strip, as in a console.
    struct Console {
        editor: Entity<InputState>,
        error: RunError,
        focus: gpui::FocusHandle,
    }

    impl Render for Console {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().h(px(40.)).child(Input::new(&self.editor)))
                .child(run_failed(&self.error, &self.focus, |_, _, _| {}, cx))
        }
    }

    fn clipboard(vcx: &mut VisualTestContext) -> Option<String> {
        vcx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()))
    }

    #[gpui::test]
    fn the_failed_run_strip_is_selectable_and_copyable(cx: &mut TestAppContext) {
        let dir = TempDir::new("selectable");
        init(cx, dir.path());
        let error = RunError {
            message: "SQL compilation error".into(),
            detail: Some("Detail: Query ID 01c8".into()),
            excerpt: None,
        };
        let handle = cx.open_window(size(px(600.), px(300.)), {
            let error = error.clone();
            move |window, cx| {
                let editor = cx.new(|cx| InputState::new(window, cx).default_value("select 1"));
                window.focus(&editor.read(cx).focus_handle(cx), cx);
                let view = cx.new(|cx| Console {
                    editor,
                    error,
                    focus: cx.focus_handle(),
                });
                Root::new(view, window, cx)
            }
        });
        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        vcx.run_until_parked();
        // The editor has the focus and its text selected: ⌘C would copy it.
        vcx.simulate_keystrokes("cmd-a");
        vcx.simulate_keystrokes("cmd-c");
        assert_eq!(clipboard(&mut vcx).as_deref(), Some("select 1"));

        // A drag over the message (the strip's first line, under the
        // editor) selects it; ⌘C copies it rather than the editor's text.
        // (right to left, past the start of the line)
        let (from, to) = (point(px(520.), px(56.)), point(px(2.), px(56.)));
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(to, Some(MouseButton::Left), Modifiers::none());
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        vcx.simulate_keystrokes("cmd-c");
        assert_eq!(
            clipboard(&mut vcx).as_deref(),
            Some("SQL compilation error")
        );

        // The copy button (left of dismiss) copies the whole error.
        vcx.simulate_click(point(px(556.), px(56.)), Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(
            clipboard(&mut vcx).as_deref(),
            Some("SQL compilation error\nDetail: Query ID 01c8")
        );
    }

    #[test]
    fn error_text_keeps_every_part_in_order() {
        assert_eq!(error_text("boom", None, None), "boom");
        let excerpt = ("LINE 1: select x".to_owned(), "               ^".to_owned());
        assert_eq!(
            error_text("[42703] no x", Some("Hint: try y\n"), Some(&excerpt)),
            "[42703] no x\nHint: try y\nLINE 1: select x\n               ^"
        );
    }
}
