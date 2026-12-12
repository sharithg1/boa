//! The editor in a real (test) window: keys through GPUI's keymap into
//! gpui-component's editor and back out as Boa behaviour (arm-then-run,
//! the statement chooser, our completion popup).

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    Entity, KeyDownEvent, Keystroke, PlatformInput, Subscription, TestAppContext, VisualTestContext,
};
use gpui_component::Root;

use super::completion::tests::demo_schemas;
use super::*;

struct Fixture {
    editor: Entity<SqlEditor>,
    ran: Rc<RefCell<Vec<String>>>,
    _run: Subscription,
}

fn open(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::theme::init(cx);
        super::init(cx);
    });
    let slot: Rc<RefCell<Option<Entity<SqlEditor>>>> = Rc::default();
    let (_, vcx) = cx.add_window_view({
        let slot = slot.clone();
        move |window, cx| {
            let editor = cx.new(|cx| SqlEditor::new(window, cx));
            *slot.borrow_mut() = Some(editor.clone());
            Root::new(editor, window, cx)
        }
    });
    let editor = slot.borrow_mut().take().expect("editor built");
    let ran: Rc<RefCell<Vec<String>>> = Rc::default();
    let run = vcx.update(|_, cx| {
        let ran = ran.clone();
        cx.subscribe(&editor, move |_, event: &RunStatement, _| {
            ran.borrow_mut().push(event.sql.clone())
        })
    });
    settle(vcx);
    (
        Fixture {
            editor,
            ran,
            _run: run,
        },
        vcx,
    )
}

/// Lets async work finish and draws a frame (focus events, the overlays and
/// the input handler need one), as the app does between keys.
fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.run_until_parked();
}

/// Presses a key as the native window does: the key binding only. (GPUI's
/// `simulate_keystrokes` also types Enter's "\n" when an action propagates.)
fn press(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = Keystroke::parse(key).expect("keystroke");
    cx.update(move |window, cx| {
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke,
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
    });
    settle(cx);
}

impl Fixture {
    fn state(&self, cx: &mut VisualTestContext) -> Entity<EditorState> {
        cx.update(|_, cx| self.editor.read(cx).state().clone())
    }

    /// Sets the text and the selection (bytes), focused.
    fn set(&self, text: &str, selection: Range<usize>, cx: &mut VisualTestContext) {
        let editor = self.editor.clone();
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_text(text.to_owned(), window, cx);
                editor.state().update(cx, |state, cx| {
                    state.set_selected_range(selection, cx);
                    state.focus(window, cx);
                });
            });
        });
        settle(cx);
    }

    fn caret_to(&self, at: usize, cx: &mut VisualTestContext) {
        let state = self.state(cx);
        cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(at..at, cx)));
        settle(cx);
    }

    fn text(&self, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| self.editor.read(cx).text(cx).to_string())
    }

    fn cursor(&self, cx: &mut VisualTestContext) -> usize {
        let state = self.state(cx);
        cx.update(|_, cx| state.read(cx).cursor())
    }

    fn menu(&self, cx: &mut VisualTestContext) -> Option<Vec<String>> {
        cx.update(|_, cx| {
            self.editor
                .read(cx)
                .completion()
                .map(|c| c.result.items.iter().map(|i| i.label.clone()).collect())
        })
    }

    fn selected(&self, cx: &mut VisualTestContext) -> Option<usize> {
        cx.update(|_, cx| self.editor.read(cx).completion().map(|c| c.selected))
    }

    fn armed(&self, cx: &mut VisualTestContext) -> Option<Armed> {
        cx.update(|_, cx| self.editor.read(cx).armed().cloned())
    }

    fn ran(&self) -> Vec<String> {
        self.ran.borrow().clone()
    }

    fn with_demo_catalog(&self, cx: &mut VisualTestContext) {
        let editor = self.editor.clone();
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.set_schemas(demo_schemas(), cx)));
        settle(cx);
    }
}

const SCRIPT: &str = "select 1;\n\nselect name\nfrom customers\nwhere id = 7;\n\nselect 3;\n";
const STATEMENT: &str = "select name\nfrom customers\nwhere id = 7";

#[gpui::test]
fn cmd_enter_arms_then_runs_the_statement_under_the_caret(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let caret = SCRIPT.find("customers").unwrap() + 3;
    f.set(SCRIPT, caret..caret, cx);
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    // The first ⌘↵ arms (fills) the statement; nothing runs yet.
    assert!(f.ran().is_empty());
    let start = SCRIPT.find("select name").unwrap();
    let armed = f.armed(cx).expect("armed");
    assert_eq!(armed.range(), start..start + STATEMENT.len());
    assert_eq!(armed.items.len(), 1);
    // ⌘↵ again runs it.
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    assert_eq!(f.ran(), vec![STATEMENT.to_owned()]);
    assert_eq!(f.armed(cx), None);
    // ⌘↵ doesn't edit.
    assert_eq!(f.text(cx), SCRIPT);
}

#[gpui::test]
fn enter_runs_the_armed_statement_and_escape_or_a_caret_move_disarms(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let caret = SCRIPT.find("customers").unwrap();
    f.set(SCRIPT, caret..caret, cx);
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    assert!(f.armed(cx).is_some());
    press(cx, "escape");
    assert_eq!(f.armed(cx), None);
    assert_eq!(f.text(cx), SCRIPT);
    // Arm again, move the caret: disarmed.
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    assert!(f.armed(cx).is_some());
    press(cx, "right");
    assert_eq!(f.armed(cx), None);
    // Arm, Enter runs (and inserts no newline).
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    press(cx, "enter");
    assert_eq!(f.ran(), vec![STATEMENT.to_owned()]);
    assert_eq!(f.text(cx), SCRIPT);
    // Typing while armed disarms and edits.
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    cx.simulate_input("x");
    settle(cx);
    assert_eq!(f.armed(cx), None);
    assert_eq!(f.ran().len(), 1);
}

#[gpui::test]
fn a_selection_runs_at_once(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let from = SCRIPT.find("name").unwrap();
    f.set(SCRIPT, from..from + "name\nfrom customers".len(), cx);
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    assert_eq!(f.ran(), vec!["name\nfrom customers".to_owned()]);
    assert_eq!(f.armed(cx), None);
}

#[gpui::test]
fn nothing_arms_on_a_blank_line_between_statements(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let blank = SCRIPT.find("\n\nselect 3").unwrap() + 1;
    f.set(SCRIPT, blank..blank, cx);
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    assert_eq!(f.armed(cx), None);
    assert!(f.ran().is_empty());
}

#[gpui::test]
fn the_toolbar_button_runs_directly_when_there_is_one_statement(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let caret = SCRIPT.find("customers").unwrap();
    f.set(SCRIPT, caret..caret, cx);
    let editor = f.editor.clone();
    cx.update(|window, cx| editor.update(cx, |e, cx| e.run_or_arm(true, window, cx)));
    settle(cx);
    assert_eq!(f.ran(), vec![STATEMENT.to_owned()]);
}

const NESTED: &str = "select *\nfrom (select id from customers where id > 10) c\nwhere c.id < 20;";

#[gpui::test]
fn the_statement_chooser_offers_the_subquery(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let caret = NESTED.find("id from").unwrap() + 1;
    f.set(NESTED, caret..caret, cx);
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    let armed = f.armed(cx).expect("armed");
    assert_eq!(armed.items.len(), 2, "{armed:?}");
    assert_eq!(armed.selected, 0);
    // ↓ highlights the subquery, ↑ goes back, ↓ again; arrows don't move the caret.
    press(cx, "down");
    assert_eq!(f.armed(cx).map(|a| a.selected), Some(1));
    press(cx, "up");
    assert_eq!(f.armed(cx).map(|a| a.selected), Some(0));
    press(cx, "down");
    assert_eq!(f.cursor(cx), caret);
    press(cx, "enter");
    assert_eq!(
        f.ran(),
        vec!["select id from customers where id > 10".to_owned()]
    );
    assert_eq!(f.armed(cx), None);
    // The whole statement: arm, Enter.
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    press(cx, "enter");
    assert_eq!(f.ran()[1], NESTED.trim_end_matches(';'));
}

/// Workspace.tsx: while the chooser is open only ↑ ↓ Enter Esc are its
/// own; any other key closes it and goes to the editor (PgDn moves the
/// caret). PgUp / PgDn don't page through the chooser.
#[gpui::test]
fn page_keys_close_the_statement_chooser_and_move_the_caret(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let caret = NESTED.find("id from").unwrap() + 1;
    f.set(NESTED, caret..caret, cx);
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    assert_eq!(f.armed(cx).map(|a| a.items.len()), Some(2));
    press(cx, "pagedown");
    assert_eq!(f.armed(cx), None);
    assert_ne!(f.cursor(cx), caret, "the caret moved");
    assert!(f.ran().is_empty());
}

#[gpui::test]
fn the_statement_under_the_caret_is_outlined(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let caret = SCRIPT.find("where").unwrap();
    f.set(SCRIPT, caret..caret, cx);
    let start = SCRIPT.find("select name").unwrap();
    let end = SCRIPT.find("7;").unwrap() + 1;
    let outlined = cx.update(|_, cx| f.editor.read(cx).outlined_statement());
    assert_eq!(outlined, Some(start..end));
    // Moving the caret onto a blank line clears it.
    let blank = SCRIPT.find("\n\nselect 3").unwrap() + 1;
    f.caret_to(blank, cx);
    let outlined = cx.update(|_, cx| f.editor.read(cx).outlined_statement());
    assert_eq!(outlined, None);
}

#[gpui::test]
fn the_outline_starts_left_of_column_0_clear_of_the_line_numbers(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let text = "select 1;\n\nselect a, b, c\n  from t\n  where b;";
    f.set(text, 0..0, cx);
    let start = text.find("select a").unwrap();
    f.caret_to(start, cx);
    let range = cx
        .update(|_, cx| f.editor.read(cx).outlined_statement())
        .unwrap();
    let state = f.state(cx);
    let (rows, text_left) = cx
        .update(|_, cx| outline::rows(state.read(cx), &range))
        .unwrap();
    assert_eq!(rows.len(), 3);
    // Column 0 is where the text area starts (what the editor clips to)…
    assert_eq!(rows[0].left, text_left);
    let caret = cx
        .update(|_, cx| state.read(cx).range_to_bounds(&(start..start)))
        .unwrap();
    assert_eq!(caret.left(), text_left);
    // …and the frame is drawn left of it, so the caret there is inside.
    let left = outline::outline_points(&rows)
        .iter()
        .map(|p| p.x)
        .fold(text_left, gpui::Pixels::min);
    assert!(left < text_left - px(1.), "{left:?} vs {text_left:?}");
    // lib/statements.ts `rangePath`: every line spans its own text.
    let first_end = cx
        .update(|_, cx| state.read(cx).range_to_bounds(&(start..start + 14)))
        .unwrap();
    assert_eq!(rows[0].right, first_end.right());
    let second_end = cx
        .update(|_, cx| state.read(cx).range_to_bounds(&(start + 15..start + 23)))
        .unwrap();
    assert_eq!(rows[1].right, second_end.right());
    assert!(rows[1].right < rows[0].right);
    assert_eq!(rows[1].left, text_left);
    let end = cx
        .update(|_, cx| state.read(cx).range_to_bounds(&(range.end..range.end)))
        .unwrap();
    assert_eq!(rows[2].right, end.left());

    // A last line wider than the rest juts out; a blank line inside the
    // statement is one cell wide.
    let text = "select a\n\n  from t\n  where b = 'a long condition';";
    f.set(text, 0..0, cx);
    let range = cx
        .update(|_, cx| f.editor.read(cx).outlined_statement())
        .unwrap();
    let (rows, _) = cx
        .update(|_, cx| outline::rows(state.read(cx), &range))
        .unwrap();
    assert_eq!(rows.len(), 4);
    let first_end = cx
        .update(|_, cx| state.read(cx).range_to_bounds(&(0..8)))
        .unwrap();
    assert_eq!(rows[0].right, first_end.right());
    let cell = (first_end.right() - first_end.left()) / 8.;
    assert_eq!(rows[1].right, rows[1].left + cell);
    assert!(rows[2].right < rows[0].right + cell);
    assert!(rows[3].right > rows[0].right);
}

#[gpui::test]
fn the_text_starts_after_the_56_px_gutter(cx: &mut TestAppContext) {
    // Workspace.tsx: a `w-14` gutter (its divider included), then `pl-3`.
    // The editor is the window's root here, so its left edge is x = 0.
    let (f, cx) = open(cx);
    let state = f.state(cx);
    let text_left = cx.update(|_, cx| {
        let s = state.read(cx);
        s.input_bounds().left() + s.text_origin_offset().unwrap()
    });
    assert!(
        (text_left - (GUTTER_WIDTH + TEXT_PAD_LEFT)).abs() < px(0.5),
        "{text_left:?}"
    );
}

#[gpui::test]
fn the_caret_is_reported_one_based(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let caret = SCRIPT.find("customers").unwrap();
    f.set(SCRIPT, caret..caret, cx);
    let pos = cx.update(|_, cx| f.editor.read(cx).caret());
    assert_eq!(pos, Some(CaretPos { line: 4, col: 6 }));
    assert_eq!(pos.unwrap().to_string(), "4:6");
    assert_eq!(caret_pos("é\nab", 6), CaretPos { line: 2, col: 3 });
}

#[gpui::test]
fn typing_opens_completion_and_tab_replaces_the_whole_word(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.with_demo_catalog(cx);
    let text = "select * from cstomers";
    f.set(text, 15..15, cx);
    cx.simulate_input("u");
    settle(cx);
    let items = f.menu(cx).expect("completion popup open");
    assert_eq!(items.first().map(String::as_str), Some("customers"));
    cx.simulate_keystrokes("tab");
    settle(cx);
    assert_eq!(f.text(cx), "select * from customers");
    assert_eq!(f.cursor(cx), "select * from customers".len());
    assert_eq!(f.menu(cx), None);
}

#[gpui::test]
fn accepting_a_keyword_leaves_the_caret_after_a_space(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.with_demo_catalog(cx);
    f.set("sele", 4..4, cx);
    cx.simulate_input("c");
    settle(cx);
    assert!(f.menu(cx).is_some());
    press(cx, "enter");
    assert_eq!(f.text(cx), "select ");
    assert_eq!(f.cursor(cx), "select ".len());
    assert_eq!(f.menu(cx), None);
    cx.simulate_input("*");
    settle(cx);
    assert_eq!(f.text(cx), "select *");
}

#[gpui::test]
fn enter_inserts_before_the_rest_of_the_word(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.with_demo_catalog(cx);
    let text = "select * from cstomers";
    f.set(text, 15..15, cx);
    cx.simulate_input("u");
    settle(cx);
    assert!(f.menu(cx).is_some());
    press(cx, "enter");
    assert_eq!(f.text(cx), "select * from customersstomers");
    assert_eq!(f.menu(cx), None);
}

#[gpui::test]
fn arrows_and_pages_move_in_the_list_and_escape_closes(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.with_demo_catalog(cx);
    // Explicit with an empty prefix after select: many items.
    f.set("select ", 7..7, cx);
    cx.simulate_keystrokes("ctrl-space");
    settle(cx);
    let n = f.menu(cx).expect("items").len();
    assert!(n > 12, "{n} items");
    press(cx, "pagedown");
    assert_eq!(f.selected(cx), Some(9));
    press(cx, "down");
    assert_eq!(f.selected(cx), Some(10));
    press(cx, "pageup");
    assert_eq!(f.selected(cx), Some(1));
    press(cx, "up");
    press(cx, "up");
    assert_eq!(f.selected(cx), Some(n - 1), "↑ wraps");
    // The caret stays put while the list has the arrows.
    assert_eq!(f.cursor(cx), 7);
    press(cx, "escape");
    assert_eq!(f.menu(cx), None);
    assert_eq!(f.text(cx), "select ");
}

#[gpui::test]
fn ctrl_space_offers_foreign_key_joins_and_stays_open_while_erasing(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.with_demo_catalog(cx);
    let text = "select * from orders o join customers c on ";
    f.set(text, text.len()..text.len(), cx);
    cx.simulate_keystrokes("ctrl-space");
    settle(cx);
    let items = f.menu(cx).expect("completion popup open");
    assert_eq!(
        items.first().map(String::as_str),
        Some("c.id = o.customer_id")
    );
    // Sticky explicit mode: type a letter, erase it, the list stays.
    cx.simulate_input("c");
    settle(cx);
    assert!(f.menu(cx).is_some());
    press(cx, "backspace");
    assert_eq!(f.text(cx), text);
    let items = f.menu(cx).expect("still open after erasing");
    assert_eq!(
        items.first().map(String::as_str),
        Some("c.id = o.customer_id")
    );
    press(cx, "enter");
    assert_eq!(f.text(cx), format!("{text}c.id = o.customer_id"));
}

#[gpui::test]
fn without_ctrl_space_erasing_the_prefix_closes_the_list(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.with_demo_catalog(cx);
    f.set("select * from ", 14..14, cx);
    cx.simulate_input("c");
    settle(cx);
    assert!(f.menu(cx).is_some());
    press(cx, "backspace");
    assert_eq!(f.menu(cx), None);
}

#[gpui::test]
fn functions_put_the_caret_inside_and_schemas_reopen_on_their_tables(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.with_demo_catalog(cx);
    f.set("select co", 9..9, cx);
    cx.simulate_input("u");
    settle(cx);
    let i = cx.update(|_, cx| {
        let open = f.editor.read(cx).completion().cloned().expect("functions");
        open.result
            .items
            .iter()
            .position(|c| c.insert.starts_with("count("))
            .expect("count")
    });
    let editor = f.editor.clone();
    cx.update(|window, cx| editor.update(cx, |e, cx| e.accept_completion(i, false, window, cx)));
    settle(cx);
    assert_eq!(f.text(cx), "select count()");
    assert_eq!(f.cursor(cx), "select count(".len(), "count(|)");

    f.set("select * from bi", 16..16, cx);
    cx.simulate_input("l");
    settle(cx);
    let items = f.menu(cx).expect("schemas");
    assert_eq!(items.first().map(String::as_str), Some("billing"));
    press(cx, "enter");
    assert_eq!(f.text(cx), "select * from billing.");
    let items = f.menu(cx).expect("re-opened on the schema's tables");
    assert_eq!(items, vec!["invoices".to_owned()]);
}

#[gpui::test]
fn tab_indents_without_a_menu_and_undo_redo_work(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.set("select 1", 0..0, cx);
    cx.simulate_keystrokes("tab");
    settle(cx);
    assert_eq!(f.text(cx), "    select 1");
    cx.simulate_input("x");
    settle(cx);
    assert_eq!(f.text(cx), "    xselect 1");
    cx.simulate_keystrokes("cmd-z");
    settle(cx);
    assert_eq!(f.text(cx), "    select 1");
    cx.simulate_keystrokes("cmd-shift-z");
    settle(cx);
    assert_eq!(f.text(cx), "    xselect 1");
}

#[gpui::test]
fn the_demo_script_runs_its_statements(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let state = f.state(cx);
    let focused = cx.update(|window, cx| state.read(cx).focus_handle(cx).is_focused(window));
    assert!(focused, "the editor takes the focus when it opens");
    // The editor starts on the first statement of the sample.
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    let ran = f.ran();
    assert_eq!(ran.len(), 1);
    assert!(ran[0].starts_with("select id, name"), "{ran:?}");
    assert!(SAMPLE_SQL.contains("select * from public.orders;"));
}

#[gpui::test]
fn ime_composition_commits_into_the_buffer(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.set("select ''", 8..8, cx);
    let state = f.state(cx);
    // Compose (marked text), then commit, as an input method does.
    cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.replace_and_mark_text_in_range(None, "ㅎ", None, window, cx);
        })
    });
    settle(cx);
    assert_eq!(f.text(cx), "select 'ㅎ'");
    cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.replace_and_mark_text_in_range(None, "하", None, window, cx);
            s.replace_text_in_range(None, "한", window, cx);
        })
    });
    settle(cx);
    assert_eq!(f.text(cx), "select '한'");
    // A string: no completion popup; ⌘↵ arms, ⌘↵ runs.
    assert_eq!(f.menu(cx), None);
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    cx.simulate_keystrokes("cmd-enter");
    settle(cx);
    assert_eq!(f.ran(), vec!["select '한'".to_owned()]);
}

#[gpui::test]
fn cmd_alt_l_reformats_the_console_as_one_undoable_edit(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let sql =
        "-- report\nselect id,name from customers where id=7 and name like 'a%';\nselect 2;\n";
    let caret = sql.find("customers").unwrap() + 3;
    f.set(sql, caret..caret, cx);
    // Typing first: undo must not take the typing with the reformat.
    cx.simulate_input(" ");
    settle(cx);
    let typed = f.text(cx);
    cx.simulate_keystrokes("cmd-alt-l");
    settle(cx);
    let formatted = "\
-- report
SELECT
    id,
    name
FROM cus tomers
WHERE id = 7
    AND name LIKE 'a%';
SELECT 2;
";
    assert_eq!(f.text(cx), formatted);
    // The caret stays with its token, after the space just typed.
    assert_eq!(
        &formatted[..f.cursor(cx)],
        &formatted[..formatted.find("tomers").unwrap()]
    );
    cx.simulate_keystrokes("cmd-z");
    settle(cx);
    assert_eq!(f.text(cx), typed, "one ⌘Z undoes the whole reformat");
    cx.simulate_keystrokes("cmd-shift-z");
    settle(cx);
    assert_eq!(f.text(cx), formatted);
    // Formatted already: nothing changes, nothing to undo.
    cx.simulate_keystrokes("cmd-alt-l");
    settle(cx);
    assert_eq!(f.text(cx), formatted);
    cx.simulate_keystrokes("cmd-z");
    settle(cx);
    assert_eq!(f.text(cx), typed);
}

#[gpui::test]
fn a_selection_is_reformatted_alone_and_stays_selected(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let sql = "select 1;\nselect a,b from t;\nselect   3;";
    let from = sql.find("select a").unwrap();
    let to = sql.find(";\nselect   3").unwrap();
    f.set(sql, from..to, cx);
    cx.simulate_keystrokes("cmd-alt-l");
    settle(cx);
    let want = "select 1;\nSELECT\n    a,\n    b\nFROM t;\nselect   3;";
    assert_eq!(f.text(cx), want);
    let state = f.state(cx);
    let selected = cx.update(|_, cx| state.read(cx).selected_range());
    assert_eq!(&want[selected], "SELECT\n    a,\n    b\nFROM t");
}

#[gpui::test]
fn reformat_follows_the_dialect_and_leaves_redis_alone(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    // Snowflake: `//` starts a comment, which ends its line.
    let editor = f.editor.clone();
    cx.update(|_, cx| editor.update(cx, |e, cx| e.set_dialect(Dialect::Snowflake, cx)));
    f.set("select v:Name::string // keep, me\nfrom t", 0..0, cx);
    cx.simulate_keystrokes("cmd-alt-l");
    settle(cx);
    assert_eq!(f.text(cx), "SELECT v:Name::string // keep, me\nFROM t");
    // Redis: commands, not SQL.
    cx.update(|_, cx| editor.update(cx, |e, cx| e.set_redis(true, cx)));
    f.set("get   key", 0..0, cx);
    cx.simulate_keystrokes("cmd-alt-l");
    settle(cx);
    assert_eq!(f.text(cx), "get   key");
    let changed = cx.update(|window, cx| editor.update(cx, |e, cx| e.reformat(window, cx)));
    assert!(!changed);
}

#[test]
fn changed_part_keeps_the_common_start_and_end() {
    assert_eq!(changed_part("select a", "SELECT a"), (0..6, "SELECT"));
    assert_eq!(changed_part("a,b", "a,\n    b"), (2..2, "\n    "));
    assert_eq!(changed_part("same", "same"), (4..4, ""));
    // Never inside a character.
    assert_eq!(changed_part("é", "è"), (0..2, "è"));
    assert_eq!(changed_part("aa", "aaa"), (2..2, "a"));
}

#[test]
fn the_right_click_menu_is_grouped_as_datagrips() {
    let shown = |sql, selection| {
        context_menu_rows(sql, selection)
            .into_iter()
            .map(|row| match row {
                Some((label, enabled, action)) => {
                    format!(
                        "{label}{} {}",
                        if enabled { "" } else { " (off)" },
                        action.name()
                    )
                }
                None => "--".to_owned(),
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        shown(true, false),
        [
            "Cut (off) input::Cut",
            "Copy (off) input::Copy",
            "Paste input::Paste",
            "--",
            "Execute boa::ExecuteStatement",
            "--",
            "Reformat SQL boa::ReformatSql",
            "--",
            "Select All input::SelectAll",
        ]
    );
    let with_selection = shown(true, true);
    assert_eq!(with_selection[..2], ["Cut input::Cut", "Copy input::Copy"]);
    // A Redis console has no SQL to reformat.
    let redis = shown(false, false);
    assert!(!redis.iter().any(|row| row.starts_with("Reformat")));
    assert_eq!(redis.len(), 7);
}

/// A popup menu has the focus.
fn menu_open(cx: &mut VisualTestContext) -> bool {
    cx.update(|window, _| {
        window
            .context_stack()
            .iter()
            .any(|c| c.contains("PopupMenu"))
    })
}

/// Right-clicks the text at byte `at`, then picks the menu's `n`-th enabled
/// item with ↓ and Enter, as a user would (↓ skips disabled items).
fn right_click_and_pick(f: &Fixture, at: usize, n: usize, cx: &mut VisualTestContext) {
    let state = f.state(cx);
    let bounds = cx
        .update(|_, cx| state.read(cx).range_to_bounds(&(at..at)))
        .expect("the position is laid out");
    let point = bounds.center();
    cx.simulate_mouse_down(point, gpui::MouseButton::Right, gpui::Modifiers::none());
    cx.simulate_mouse_up(point, gpui::MouseButton::Right, gpui::Modifiers::none());
    settle(cx);
    assert!(menu_open(cx), "a right-click opens the drawn menu");
    for _ in 0..n {
        cx.simulate_keystrokes("down");
    }
    press(cx, "enter");
    assert!(!menu_open(cx), "the menu closes");
}

#[gpui::test]
fn the_right_click_menu_reformats_and_executes(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let sql = "select a,b from t";
    f.set(sql, 0..0, cx);
    // Enabled with no selection: Paste, Execute, Reformat SQL, Select All.
    right_click_and_pick(&f, 3, 3, cx);
    assert_eq!(f.text(cx), "SELECT\n    a,\n    b\nFROM t");
    right_click_and_pick(&f, 3, 2, cx);
    assert_eq!(
        f.ran(),
        ["SELECT\n    a,\n    b\nFROM t"],
        "Execute runs the statement"
    );
}

#[gpui::test]
fn a_right_click_inside_the_selection_reformats_just_the_selection(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let sql = "select 1;\nselect a,b from t;";
    let from = sql.find("select a").unwrap();
    f.set(sql, from..sql.len() - 1, cx);
    // Enabled with a selection: Cut, Copy, Paste, Execute, Reformat SQL, …
    right_click_and_pick(&f, from + 2, 5, cx);
    assert_eq!(f.text(cx), "select 1;\nSELECT\n    a,\n    b\nFROM t;");
}

#[gpui::test]
fn the_right_click_menu_shows_each_items_key(cx: &mut TestAppContext) {
    // The keys the menu shows: the binding of highest precedence in the
    // input's dispatch path (gpui-component's `Kbd::binding_for_action_in`).
    let (f, cx) = open(cx);
    f.set("select 1", 0..0, cx);
    let state = f.state(cx);
    let keys = cx.update(|window, cx| {
        let focus = state.read(cx).focus_handle(cx);
        context_menu_rows(true, true)
            .into_iter()
            .flatten()
            .map(|(label, _, action)| {
                if action.as_any().is::<crate::actions::ExecuteStatement>() {
                    // No key of its own: it shows ⌘↵, RunOrArm's key here.
                    assert!(
                        window
                            .highest_precedence_binding_for_action_in(action.as_ref(), &focus)
                            .is_none()
                    );
                    let hint = Keystroke::parse(EXECUTE_HINT).unwrap();
                    let bound = window
                        .bindings_for_action_in(&crate::actions::RunOrArm, &focus)
                        .iter()
                        .any(|b| b.keystrokes()[0].inner() == &hint);
                    assert!(bound, "⌘↵ runs the statement too");
                    return (label, Some(hint));
                }
                let key = window
                    .highest_precedence_binding_for_action_in(action.as_ref(), &focus)
                    .map(|b| b.keystrokes()[0].inner().clone());
                (label, key)
            })
            .collect::<Vec<_>>()
    });
    let want = [
        ("Cut", "cmd-x"),
        ("Copy", "cmd-c"),
        ("Paste", "cmd-v"),
        ("Execute", "cmd-enter"),
        ("Reformat SQL", "cmd-alt-l"),
        ("Select All", "cmd-a"),
    ]
    .map(|(label, key)| (label, Some(Keystroke::parse(key).unwrap())));
    assert_eq!(keys, want);
}

#[gpui::test]
fn reformat_sql_dispatched_to_the_focused_editor_reformats_it(cx: &mut TestAppContext) {
    // The right-click menu dispatches its action to the focused input, as here.
    let (f, cx) = open(cx);
    f.set("select a,b from t", 0..0, cx);
    cx.dispatch_action(crate::actions::ReformatSql);
    settle(cx);
    assert_eq!(f.text(cx), "SELECT\n    a,\n    b\nFROM t");
}

// ── Find / replace ───────────────────────────────────────────────────────────

impl Fixture {
    fn find<R>(&self, cx: &mut VisualTestContext, f: impl FnOnce(&find::Find) -> R) -> R {
        cx.update(|_, cx| f(self.editor.read(cx).find().expect("find bar built")))
    }

    fn find_open(&self, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| self.editor.read(cx).find_open())
    }

    fn selection(&self, cx: &mut VisualTestContext) -> Range<usize> {
        let state = self.state(cx);
        cx.update(|_, cx| state.read(cx).selected_range())
    }

    fn editor_focused(&self, cx: &mut VisualTestContext) -> bool {
        let state = self.state(cx);
        cx.update(|window, cx| state.read(cx).focus_handle(cx).is_focused(window))
    }

    fn query_focused(&self, cx: &mut VisualTestContext) -> bool {
        let query = self.find(cx, |f| f.query.clone());
        cx.update(|window, cx| query.read(cx).focus_handle(cx).is_focused(window))
    }

    fn label(&self, cx: &mut VisualTestContext) -> String {
        let editor = self.editor.clone();
        cx.update(|_, cx| editor.read(cx).find().expect("find").label(cx))
    }
}

const FIND_SQL: &str = "select id, name from users;\nselect ID from orders where user_id = 1;\n";

/// All byte offsets of `needle` in `hay`.
fn all(hay: &str, needle: &str) -> Vec<Range<usize>> {
    hay.match_indices(needle)
        .map(|(i, m)| i..i + m.len())
        .collect()
}

#[gpui::test]
fn cmd_f_searches_as_you_type_and_cmd_g_walks_the_matches(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.set(FIND_SQL, 0..0, cx);
    press(cx, "cmd-f");
    assert!(f.find_open(cx));
    assert!(f.query_focused(cx), "⌘F focuses the query");
    cx.simulate_input("id");
    settle(cx);
    // Case-insensitive by default: id, ID, the id in user_id.
    let ids = all(&FIND_SQL.to_lowercase(), "id");
    assert_eq!(f.find(cx, |f| f.matches.clone()), ids);
    assert_eq!(f.label(cx), "1 of 3");
    // Searching as you type selects the first match from the caret.
    assert_eq!(f.selection(cx), ids[0]);
    // Enter / ⌘G: next; ⇧Enter / ⌘⇧G: previous, wrapping. The query keeps the focus.
    press(cx, "enter");
    assert_eq!(f.selection(cx), ids[1]);
    press(cx, "cmd-g");
    assert_eq!(f.selection(cx), ids[2]);
    assert_eq!(f.label(cx), "3 of 3");
    press(cx, "cmd-g");
    assert_eq!(f.selection(cx), ids[0], "wraps");
    press(cx, "shift-enter");
    assert_eq!(f.selection(cx), ids[2]);
    assert!(f.query_focused(cx));
    // The text never changed (Enter typed no newline into the editor).
    assert_eq!(f.text(cx), FIND_SQL);
    // Esc closes the bar; the editor has the focus and the match selected.
    press(cx, "escape");
    assert!(!f.find_open(cx));
    assert!(f.editor_focused(cx));
    assert_eq!(f.selection(cx), ids[2]);
    // ⌘G in the editor goes on with the last query (and shows the bar).
    press(cx, "cmd-g");
    assert_eq!(f.selection(cx), ids[0]);
    assert!(f.find_open(cx));
    assert!(f.editor_focused(cx), "the focus stays in the editor");
    // Esc in the editor closes it too.
    press(cx, "escape");
    assert!(!f.find_open(cx));
}

#[gpui::test]
fn the_selection_seeds_the_query_and_toggles_narrow_the_matches(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let at = FIND_SQL.find("ID").unwrap();
    f.set(FIND_SQL, at..at + 2, cx);
    press(cx, "cmd-f");
    assert_eq!(
        f.find(cx, |f| f.query.clone())
            .read_with(cx, |q, _| q.value()),
        "ID"
    );
    assert_eq!(f.find(cx, |f| f.matches.len()), 3);
    // ⌥⌘C: match case.
    press(cx, "cmd-alt-c");
    assert!(f.find(cx, |f| f.opts.case_sensitive));
    assert_eq!(f.find(cx, |f| f.matches.clone()), vec![at..at + 2]);
    press(cx, "cmd-alt-c");
    // ⌥⌘W: whole words (not user_id).
    press(cx, "cmd-alt-w");
    assert_eq!(f.find(cx, |f| f.matches.len()), 2);
    press(cx, "cmd-alt-w");
    // ⌥⌘X: regex; a bad one shows its error and no matches.
    press(cx, "cmd-alt-x");
    assert!(f.find(cx, |f| f.opts.regex));
    let query = f.find(cx, |f| f.query.clone());
    cx.update(|window, cx| query.update(cx, |q, cx| q.set_value("user_(", window, cx)));
    cx.update(|_, cx| f.editor.update(cx, |e, cx| e.refresh_find(true, cx)));
    settle(cx);
    assert!(f.find(cx, |f| f.error.is_some()));
    assert!(f.find(cx, |f| f.matches.is_empty()));
    cx.update(|window, cx| query.update(cx, |q, cx| q.set_value(r"\bi[a-z]\b", window, cx)));
    cx.update(|_, cx| f.editor.update(cx, |e, cx| e.refresh_find(true, cx)));
    settle(cx);
    assert_eq!(f.find(cx, |f| f.error.clone()), None);
    assert_eq!(f.find(cx, |f| f.matches.len()), 2, "id and ID");
}

#[gpui::test]
fn replace_one_then_all_in_one_undo_step(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.set(FIND_SQL, 0..0, cx);
    // ⌘R opens the bar with the replace field.
    press(cx, "cmd-r");
    assert!(f.find(cx, |f| f.replacing));
    cx.simulate_input("select");
    settle(cx);
    assert_eq!(f.find(cx, |f| f.matches.len()), 2);
    // Tab: the replace field.
    press(cx, "tab");
    assert!(!f.query_focused(cx));
    cx.simulate_input("SELECT");
    settle(cx);
    // Enter replaces the current match and selects the next.
    press(cx, "enter");
    let once = FIND_SQL.replacen("select", "SELECT", 1);
    assert_eq!(f.text(cx), once);
    let second = once.rfind("select").unwrap();
    assert_eq!(f.selection(cx), second..second + 6);
    // Case-insensitive: the replacement matches too.
    assert_eq!(f.label(cx), "2 of 2");
    // Undo the single replacement first: back to the original.
    let state = f.state(cx);
    cx.update(|window, cx| {
        state.update(cx, |s, cx| s.focus(window, cx));
    });
    settle(cx);
    cx.simulate_keystrokes("cmd-z");
    settle(cx);
    assert_eq!(f.text(cx), FIND_SQL);
    // ⌘R again (the bar is open): ⌘Enter in the replace field replaces all.
    press(cx, "cmd-r");
    press(cx, "tab");
    press(cx, "cmd-enter");
    assert_eq!(f.text(cx), FIND_SQL.replace("select", "SELECT"));
    assert_eq!(f.label(cx), "Replaced 2");
    // One ⌘Z undoes all of them.
    cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    settle(cx);
    cx.simulate_keystrokes("cmd-z");
    settle(cx);
    assert_eq!(f.text(cx), FIND_SQL);
}

#[gpui::test]
fn regex_replace_expands_groups_and_edits_update_the_matches(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.set(FIND_SQL, 0..0, cx);
    press(cx, "cmd-r");
    press(cx, "cmd-alt-x");
    cx.simulate_input(r"from (\w+)");
    settle(cx);
    press(cx, "tab");
    cx.simulate_input("from public.$1");
    settle(cx);
    press(cx, "cmd-alt-enter");
    assert_eq!(
        f.text(cx),
        FIND_SQL
            .replace("from users", "from public.users")
            .replace("from orders", "from public.orders")
    );
    // Typing in the editor keeps the counts current.
    press(cx, "escape");
    press(cx, "cmd-f");
    let query = f.find(cx, |f| f.query.clone());
    cx.update(|window, cx| query.update(cx, |q, cx| q.set_value("public", window, cx)));
    cx.update(|_, cx| f.editor.update(cx, |e, cx| e.refresh_find(true, cx)));
    settle(cx);
    assert_eq!(f.find(cx, |f| f.matches.len()), 2);
    let state = f.state(cx);
    cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    f.caret_to(0, cx);
    cx.simulate_input("-- public\n");
    settle(cx);
    assert_eq!(f.find(cx, |f| f.matches.len()), 3);
}

#[gpui::test]
fn find_works_in_a_redis_console(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    cx.update(|_, cx| f.editor.update(cx, |e, cx| e.set_redis(true, cx)));
    f.set("GET user:1\nSET user:2 x\n", 0..0, cx);
    press(cx, "cmd-f");
    cx.simulate_input("user");
    settle(cx);
    assert_eq!(f.label(cx), "1 of 2");
}

// ── Navigation ───────────────────────────────────────────────────────────────

const NAV_SQL: &str = "select o.total, c.name from orders o join customers c on c.id = o.customer_id where o.totl > 0;\nselect * from nowhere;\n";

/// The editor's hover request for byte `at`, made as the editor makes it:
/// while its state is being updated.
fn rest_at(
    f: &Fixture,
    at: usize,
    cx: &mut VisualTestContext,
) -> gpui::Task<anyhow::Result<Option<lsp_types::Hover>>> {
    let state = f.state(cx);
    cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            let provider = s.lsp_mut().hover_provider.clone().unwrap();
            let rope = s.text().clone();
            provider.hover(&rope, at, window, cx)
        })
    })
}

/// Rests the mouse at byte `at` (the editor's hover provider, then
/// [`nav::HOVER_DELAY`]) and returns the card's text.
fn hover_at(f: &Fixture, at: usize, cx: &mut VisualTestContext) -> Option<String> {
    let task = rest_at(f, at, cx);
    cx.executor().advance_clock(nav::HOVER_DELAY);
    settle(cx);
    // Never gpui-component's own (small) popover.
    assert_eq!(futures::executor::block_on(task).unwrap(), None);
    cx.update(|_, cx| f.editor.read(cx).hover_card().map(str::to_owned))
}

/// Records the editor's [`SqlEditorEvent::Reveal`]s.
fn reveals(f: &Fixture, cx: &mut VisualTestContext) -> (Rc<RefCell<Vec<Target>>>, Subscription) {
    let seen: Rc<RefCell<Vec<Target>>> = Rc::default();
    let sub = cx.update(|_, cx| {
        let seen = seen.clone();
        cx.subscribe(&f.editor, move |_, event: &SqlEditorEvent, _| {
            if let SqlEditorEvent::Reveal(t) = event {
                seen.borrow_mut().push(t.clone());
            }
        })
    });
    (seen, sub)
}

#[gpui::test]
fn cmd_b_jumps_to_an_alias_and_reveals_tables_and_columns(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.with_demo_catalog(cx);
    let (seen, _sub) = reveals(&f, cx);
    // On the `o` of `o.total`: its declaration (`orders o`) is selected.
    f.set(NAV_SQL, 7..7, cx);
    press(cx, "cmd-b");
    let decl = NAV_SQL.find("orders o").unwrap() + "orders ".len();
    assert_eq!(f.selection(cx), decl..decl + 1);
    assert!(seen.borrow().is_empty());
    // On `orders`: revealed (no edit, no move).
    let at = NAV_SQL.find("orders").unwrap() + 2;
    f.caret_to(at, cx);
    press(cx, "cmd-b");
    assert_eq!(
        seen.borrow().last(),
        Some(&Target::Table {
            schema: "public".into(),
            table: "orders".into(),
            kind: boa_core::model::TableKind::Table,
        })
    );
    // On a column: the column (the workspace opens its table).
    let at = NAV_SQL.find("total").unwrap() + 1;
    f.caret_to(at, cx);
    press(cx, "cmd-b");
    assert!(matches!(
        seen.borrow().last(),
        Some(Target::Column { column, table, .. }) if column == "total" && table == "orders"
    ));
    assert_eq!(f.text(cx), NAV_SQL);
    // On a keyword nothing happens (and ⌘B inserts nothing).
    f.caret_to(2, cx);
    press(cx, "cmd-b");
    assert_eq!(seen.borrow().len(), 2);
    assert_eq!(f.text(cx), NAV_SQL);
}

#[gpui::test]
fn unknown_names_get_warnings_once_the_catalog_is_loaded(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.set(NAV_SQL, 0..0, cx);
    // No catalog yet: no warnings.
    assert!(cx.update(|_, cx| f.editor.read(cx).problems().is_empty()));
    f.with_demo_catalog(cx);
    let problems = cx.update(|_, cx| f.editor.read(cx).problems().to_vec());
    let texts: Vec<&str> = problems.iter().map(|(r, _)| &NAV_SQL[r.clone()]).collect();
    assert_eq!(texts, ["totl", "nowhere"]);
    assert_eq!(problems[1].1, "Unknown table “nowhere”");
    // Painted as wavy underlines in the warning colour.
    let warning = cx.update(|_, cx| cx.palette().status_wait);
    let squiggles = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window
            .painted_underlines()
            .into_iter()
            .filter(|u| u.color == warning)
            .count()
    });
    assert_eq!(squiggles, 2);
    // Hovering one shows its message (the editor's hover provider).
    let at = NAV_SQL.find("nowhere").unwrap() + 2;
    assert_eq!(
        hover_at(&f, at, cx).as_deref(),
        Some("Unknown table “nowhere”")
    );
    // A fix clears its warning a moment after typing stops.
    let at = NAV_SQL.find("totl").unwrap() + 3;
    f.caret_to(at, cx);
    cx.simulate_input("a");
    settle(cx);
    cx.executor().advance_clock(nav::WARN_DELAY * 2);
    settle(cx);
    let problems = cx.update(|_, cx| f.editor.read(cx).problems().to_vec());
    assert_eq!(problems.len(), 1);
    // A Redis console never warns.
    cx.update(|_, cx| f.editor.update(cx, |e, cx| e.set_redis(true, cx)));
    settle(cx);
    assert!(cx.update(|_, cx| f.editor.read(cx).problems().is_empty()));
}

#[gpui::test]
fn usages_of_the_name_under_the_caret_are_highlighted(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.with_demo_catalog(cx);
    f.set(NAV_SQL, 7..7, cx);
    let usages = cx.update(|_, cx| f.editor.read(cx).usages().to_vec());
    let texts: Vec<&str> = usages.iter().map(|r| &NAV_SQL[r.clone()]).collect();
    assert_eq!(texts, ["o", "o", "o", "o"]);
    // A keyword: none.
    f.caret_to(2, cx);
    assert!(cx.update(|_, cx| f.editor.read(cx).usages().is_empty()));
}

#[gpui::test]
fn shift_f6_puts_a_cursor_on_each_occurrence_of_an_alias(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    let sql = "select o.id from orders o where o.total > 1";
    f.set(sql, 7..7, cx);
    press(cx, "shift-f6");
    // Typing renames every occurrence at once.
    cx.simulate_input("ord");
    settle(cx);
    assert_eq!(
        f.text(cx),
        "select ord.id from orders ord where ord.total > 1"
    );
    // On a table, ⇧F6 does nothing.
    f.set(sql, 18..18, cx);
    press(cx, "shift-f6");
    assert_eq!(f.selection(cx), 18..18);
}

#[gpui::test]
fn hovering_a_column_shows_its_type(cx: &mut TestAppContext) {
    let (f, cx) = open(cx);
    f.set(NAV_SQL, 0..0, cx);
    f.with_demo_catalog(cx);
    let at = |name: &str| NAV_SQL.find(name).unwrap() + 1;
    assert_eq!(
        hover_at(&f, at("total"), cx).as_deref(),
        Some("`total` **numeric(12,2)**\n\ncolumn of table `public.orders`")
    );
    assert_eq!(
        hover_at(&f, at("customers c"), cx).as_deref(),
        Some("table `public.customers`\n\n5 columns · ~0 rows")
    );
    // Not before the delay; gone once the mouse rests elsewhere, or on typing.
    cx.update(|_, cx| f.editor.update(cx, |e, cx| e.set_hover_card(None, cx)));
    rest_at(&f, at("total"), cx).detach();
    cx.executor().advance_clock(nav::HOVER_DELAY / 2);
    settle(cx);
    assert!(cx.update(|_, cx| f.editor.read(cx).hover_card().is_none()));
    cx.executor().advance_clock(nav::HOVER_DELAY);
    settle(cx);
    assert!(cx.update(|_, cx| f.editor.read(cx).hover_card().is_some()));
    // Resting elsewhere hides it at once (the new card comes after the delay).
    let join = rest_at(&f, at("join"), cx);
    settle(cx);
    assert!(cx.update(|_, cx| f.editor.read(cx).hover_card().is_none()));
    // (The editor drops a pending hover when the mouse moves on.)
    drop(join);
    // A caret move hides it, as does typing.
    assert!(hover_at(&f, at("total"), cx).is_some());
    f.caret_to(3, cx);
    assert!(cx.update(|_, cx| f.editor.read(cx).hover_card().is_none()));
    assert!(hover_at(&f, at("total"), cx).is_some());
    cx.simulate_input(" ");
    settle(cx);
    assert!(cx.update(|_, cx| f.editor.read(cx).hover_card().is_none()));
    f.set(NAV_SQL, 0..0, cx);
    // An alias, a keyword: no card.
    assert_eq!(hover_at(&f, at("o.total") - 1, cx), None);
    assert_eq!(hover_at(&f, at("join"), cx), None);
    // Redis: none.
    cx.update(|_, cx| f.editor.update(cx, |e, cx| e.set_redis(true, cx)));
    assert_eq!(hover_at(&f, at("total"), cx), None);
}
