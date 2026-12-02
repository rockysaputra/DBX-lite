//! `JsonEditor` (P5.1 Task 1): options, text, find, selection, the Save shortcut (R4) and the editor
//! surface in a sized window. Rendered text cannot be read back from a test window, so text and
//! selection go through the widget's own accessors and the structure through `debug_selector`s.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use dbx_gpui::editor::themes::{EditorLook, ResolvedEditorTheme};
use dbx_gpui::widgets::json_editor::{
    state_options, JsonEditor, JsonEditorEvent, JsonEditorOptions, Presentation, TextMode,
};
use dbx_gpui::workspace::shortcuts::SaveSql;
use gpui_kit::component::highlighter::SyntaxHighlighter;
use gpui_kit::component::Rope;
use gpui_kit::{px, size, AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};

/// Counts the bytes the current thread allocates (the GPUI test app runs on the test thread).
struct Counting;

thread_local! {
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
}

fn allocated() -> usize {
    ALLOCATED.with(Cell::get)
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATED.try_with(|total| total.set(total.get() + layout.size()));
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = ALLOCATED.try_with(|total| total.set(total.get() + new_size));
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const NESTED: &str = "{\n  \"a\": {\n    \"b\": {\n      \"c\": 1\n    }\n  },\n  \"d\": [\n    1,\n    2\n  ]\n}";

struct Shell {
    editor: Entity<JsonEditor>,
    cx: VisualTestContext,
    events: Rc<RefCell<Vec<JsonEditorEvent>>>,
}

fn shell(cx: &mut TestAppContext, options: JsonEditorOptions) -> Shell {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
    });
    let slot: Rc<RefCell<Option<Entity<JsonEditor>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        dbx_gpui::theme::apply(window, cx);
        let editor = cx.new(|cx| JsonEditor::new(options, window, cx));
        *out.borrow_mut() = Some(editor.clone());
        gpui_kit::component::Root::new(editor, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(600.), px(400.)));
    cx.run_until_parked();
    let events: Rc<RefCell<Vec<JsonEditorEvent>>> = Rc::default();
    {
        let events = events.clone();
        cx.update(|_, app| {
            app.subscribe(&editor, move |_, event: &JsonEditorEvent, _| events.borrow_mut().push(event.clone()))
                .detach()
        });
    }
    Shell { editor, cx, events }
}

impl Shell {
    fn text(&mut self) -> String {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| editor.read(cx).text(cx))
    }

    fn set_text(&mut self, text: &str) {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.set_text(text, window, cx)));
        self.cx.run_until_parked();
    }

    fn set_options(&mut self, options: JsonEditorOptions) {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.set_options(options, window, cx)));
        self.cx.run_until_parked();
    }

    fn select(&mut self, range: Range<usize>) -> bool {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.select_range(range, false, window, cx)))
    }

    fn selection(&mut self) -> Range<usize> {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| editor.read(cx).selected_range(cx))
    }

    fn caret(&mut self) -> usize {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| editor.read(cx).caret(cx))
    }

    fn focus(&mut self) {
        let editor = self.editor.clone();
        self.cx.update(|window, cx| {
            window.activate_window();
            window.focus(&editor.focus_handle(cx), cx)
        });
        self.cx.run_until_parked();
        // Review M13: the key tests below mean nothing unless focus landed.
        let focused = self.cx.update(|window, cx| editor.focus_handle(cx).is_focused(window));
        assert!(focused, "focus_takes_in_test_window: the editor is not focused");
    }

    fn selected_text(&mut self) -> String {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| editor.read(cx).input().read(cx).selected_text().to_string())
    }

    /// Lays the document out again (a fresh frame) so folds and wraps settle.
    fn relayout(&mut self) {
        self.cx.simulate_resize(size(px(601.), px(400.)));
        self.cx.run_until_parked();
        self.cx.simulate_resize(size(px(600.), px(400.)));
        self.cx.run_until_parked();
    }

    fn fold_candidates(&mut self, lines: usize) -> Vec<usize> {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| {
            let input = editor.read(cx).input().clone();
            (0..lines).filter(|line| input.read(cx).display_map().is_fold_candidate(*line)).collect()
        })
    }

    fn language(&mut self) -> String {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| editor.read(cx).input().read(cx).language_name().to_string())
    }

    fn events(&self) -> Vec<JsonEditorEvent> {
        self.events.borrow().clone()
    }
}

fn viewer() -> JsonEditorOptions {
    JsonEditorOptions {
        read_only: true,
        line_numbers: false,
        presentation: Presentation::Viewer,
        builtin_find: false,
        ..JsonEditorOptions::default()
    }
}

#[test]
fn defaults_match_the_vue_props() {
    // RJE:23-34: saveDisabled false, readOnly false, wordWrap false, lineNumbers true, editor, find on.
    let o = JsonEditorOptions::default();
    assert_eq!(o.mode, TextMode::Json);
    assert!(!o.read_only && !o.save_disabled && !o.word_wrap);
    assert!(o.line_numbers && o.builtin_find);
    assert_eq!(o.presentation, Presentation::Editor);
}

#[gpui_kit::test]
fn viewer_options_state_and_mounted_fold_gutter(cx: &mut TestAppContext) {
    // UCE:216: the fold gutter is on whatever the line numbers do (`RJE:15-16`: previews keep folding).
    // The gutter's line numbers are read from `state_options` (gpui-base has no getter); the mounted
    // editor shows its fold candidates and a laid-out box.
    let state = state_options(&viewer());
    assert!(!state.line_number && state.folding && !state.searchable && state.read_only);

    let mut shell = shell(cx, viewer());
    shell.set_text(NESTED);
    shell.relayout();
    let folds = shell.fold_candidates(11);
    assert!(folds.contains(&0) && folds.contains(&1), "fold candidates {folds:?}");
    // Build 4 lesson: the mounted widget has a non-zero box, with a laid-out editor inside it.
    let root = shell.cx.debug_bounds("json-editor").expect("the root is laid out");
    assert!(root.size.width > px(0.) && root.size.height > px(0.), "{root:?}");
    let surface = shell.cx.debug_bounds("json-editor-surface").expect("the surface is laid out");
    assert!(surface.size.width > px(0.) && surface.size.height > px(0.), "{surface:?}");
    let editor = shell.editor.clone();
    let line_height = shell.cx.update(|_, cx| editor.read(cx).input().read(cx).line_height());
    assert!(line_height.is_some_and(|h| h > px(0.)), "{line_height:?}");
}

#[gpui_kit::test]
fn editor_root_fills_a_sized_window(cx: &mut TestAppContext) {
    let mut shell = shell(cx, JsonEditorOptions::default());
    let root = shell.cx.debug_bounds("json-editor").expect("root");
    assert_eq!((root.size.width, root.size.height), (px(600.), px(400.)));
}

#[gpui_kit::test]
fn set_text_same_value_keeps_caret(cx: &mut TestAppContext) {
    let mut shell = shell(cx, JsonEditorOptions::default());
    shell.set_text("{\"a\": 1}");
    assert!(shell.select(4..4));
    assert_eq!(shell.caret(), 4);
    shell.set_text("{\"a\": 1}");
    assert_eq!(shell.caret(), 4, "the same text is a no-op (RJE:78-83)");
}

#[gpui_kit::test]
fn set_text_different_value_replaces(cx: &mut TestAppContext) {
    let mut shell = shell(cx, JsonEditorOptions::default());
    shell.set_text("{\"a\": 1}");
    assert!(shell.select(4..4));
    shell.set_text("[1, 2]");
    assert_eq!(shell.text(), "[1, 2]");
    assert_eq!(shell.caret(), 0, "gpui-base resets the selection to the start (a multi-line value)");
}

#[gpui_kit::test]
fn read_only_rejects_edits_keeps_find(cx: &mut TestAppContext) {
    let mut shell = shell(cx, JsonEditorOptions::default());
    shell.set_text("[1,2,3]");
    shell.focus();
    // Positive control: the same focus and key edit while the editor is editable.
    shell.cx.simulate_input("x");
    assert_eq!(shell.text(), "x[1,2,3]", "the key reaches an editable editor");
    shell.set_text("[1,2,3]");
    let changed_by_control = shell.events().len();
    assert_eq!(changed_by_control, 1, "{:?}", shell.events());
    shell.set_options(JsonEditorOptions { read_only: true, ..JsonEditorOptions::default() });
    shell.cx.simulate_input("x");
    assert_eq!(shell.text(), "[1,2,3]", "a typed key changes nothing once read-only");
    shell.set_text("[4,5]");
    assert_eq!(shell.text(), "[4,5]", "set_text still works");
    assert!(shell.select(1..2));
    assert_eq!(shell.selection(), 1..2);
    assert_eq!(shell.selected_text(), "4", "the selection reads out (what Copy puts on the clipboard)");
    let editor = shell.editor.clone();
    shell.cx.update(|_, cx| {
        let input = editor.read(cx).input().clone();
        input.update(cx, |input, cx| input.set_search_query("5", true, cx));
        assert_eq!(input.read(cx).search_session().matcher.len(), 1, "the find query still works");
    });
    assert_eq!(
        shell.events().len(),
        changed_by_control,
        "no Changed from set_text or a rejected key: {:?}",
        shell.events()
    );
}

fn save_probe(cx: &mut TestAppContext, options: JsonEditorOptions) -> (Vec<JsonEditorEvent>, u32) {
    let global = Rc::new(Cell::new(0u32));
    {
        let global = global.clone();
        cx.update(|cx| {
            cx.on_action(move |_: &SaveSql, _| global.set(global.get() + 1));
        });
    }
    let mut shell = shell(cx, options);
    shell.focus();
    shell.cx.dispatch_action(SaveSql);
    shell.cx.run_until_parked();
    (shell.events(), global.get())
}

#[gpui_kit::test]
fn save_consumed_when_disabled(cx: &mut TestAppContext) {
    let (events, global) = save_probe(cx, JsonEditorOptions { save_disabled: true, ..JsonEditorOptions::default() });
    assert!(events.is_empty(), "no Save while disabled: {events:?}");
    assert_eq!(global, 0, "the workspace's handler never sees the key (RJE:55-59, R4)");
}

#[gpui_kit::test]
fn save_emits_when_enabled(cx: &mut TestAppContext) {
    let (events, global) = save_probe(cx, JsonEditorOptions::default());
    assert_eq!(events, vec![JsonEditorEvent::Save]);
    assert_eq!(global, 0, "Save is consumed here too");
}

#[gpui_kit::test]
fn changed_emitted_on_edit_not_on_set_text(cx: &mut TestAppContext) {
    let mut shell = shell(cx, JsonEditorOptions::default());
    shell.set_text("[1]");
    assert!(shell.events().is_empty(), "set_text emits no Changed");
    shell.focus();
    shell.cx.simulate_input("x");
    shell.cx.run_until_parked();
    assert_eq!(shell.text(), "x[1]");
    assert!(shell.events().contains(&JsonEditorEvent::Changed), "{:?}", shell.events());
}

#[gpui_kit::test]
fn open_search_false_without_builtin_find(cx: &mut TestAppContext) {
    let mut shell = shell(cx, JsonEditorOptions { builtin_find: false, ..JsonEditorOptions::default() });
    shell.set_text(NESTED);
    let editor = shell.editor.clone();
    let opened = shell.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.open_search(window, cx)));
    assert!(!opened);
    assert!(!shell.cx.update(|_, cx| editor.read(cx).input().read(cx).search_session().open));

    shell.set_options(JsonEditorOptions { builtin_find: true, ..JsonEditorOptions::default() });
    let opened = shell.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.open_search(window, cx)));
    assert!(opened);
    assert!(shell.cx.update(|_, cx| editor.read(cx).input().read(cx).search_session().open));
}

#[gpui_kit::test]
fn select_range_rejects_reversed_and_out_of_range(cx: &mut TestAppContext) {
    let mut shell = shell(cx, JsonEditorOptions::default());
    shell.set_text("h\u{e9}llo"); // 6 bytes; the e-acute is bytes 1..3
    assert!(shell.select(1..3));
    assert_eq!(shell.selection(), 1..3);
    assert!(shell.select(0..0), "an empty range is a caret");
    assert!(!shell.select(Range { start: 3, end: 1 }), "reversed");
    assert!(!shell.select(0..100), "out of range");
    assert!(!shell.select(2..4), "inside the two-byte character");
    assert_eq!(shell.selection(), 0..0, "a rejected range changes nothing");
    assert!(shell.select(6..6), "the end of the text is valid");
}

#[gpui_kit::test]
fn json_mode_highlights_string_and_number(cx: &mut TestAppContext) {
    let mut shell = shell(cx, JsonEditorOptions::default());
    assert_eq!(shell.language(), "json");
    // The mounted editor's own highlighter parsed the text: its tree supplies the fold candidates.
    shell.set_text(NESTED);
    shell.relayout();
    assert!(shell.fold_candidates(11).contains(&0), "the mounted json highlighter has a tree");
    // The editor's highlighter is gpui-component's, created from the language name; check the same
    // grammar colours a string and a number under the resolved editor theme.
    let theme = shell.cx.update(|_, cx| ResolvedEditorTheme::current(&EditorLook::defaults(), None, cx));
    let text = r#"{"k": "v", "n": 12}"#;
    let rope = Rope::from(text);
    let mut highlighter = SyntaxHighlighter::new("json");
    highlighter.update(None, &rope, None);
    let styles = highlighter.styles(&(0..rope.len()), theme.highlight.as_ref());
    let colour_at = |needle: &str| {
        let at = text.find(needle).unwrap();
        styles.iter().find(|(range, _)| range.start <= at && at < range.end).and_then(|(_, style)| style.color)
    };
    let (string, number) = (colour_at("\"v\""), colour_at("12"));
    assert!(string.is_some() && number.is_some() && string != number, "{string:?} {number:?}");
}

#[gpui_kit::test]
fn plain_mode_has_no_folds(cx: &mut TestAppContext) {
    let mut shell = shell(cx, JsonEditorOptions { mode: TextMode::Plain, ..JsonEditorOptions::default() });
    assert_eq!(shell.language(), "text");
    shell.set_text(NESTED);
    shell.relayout();
    assert!(shell.fold_candidates(11).is_empty());

    shell.set_options(JsonEditorOptions::default());
    shell.relayout();
    assert!(!shell.fold_candidates(11).is_empty(), "json mode folds the same text");
}

#[gpui_kit::test]
fn json_to_plain_clears_folds(cx: &mut TestAppContext) {
    // Review A1: a Redis string switched from the JSON view to UTF-8 keeps no JSON fold chevrons.
    let mut shell = shell(cx, JsonEditorOptions::default());
    shell.set_text(NESTED);
    shell.relayout();
    assert!(!shell.fold_candidates(11).is_empty(), "json mode folds the text");
    shell.set_options(JsonEditorOptions { mode: TextMode::Plain, ..JsonEditorOptions::default() });
    shell.relayout();
    assert!(shell.fold_candidates(11).is_empty(), "plain mode keeps no fold candidates");
    let editor = shell.editor.clone();
    let rows = shell.cx.update(|_, cx| editor.read(cx).input().read(cx).display_map().display_row_count());
    assert_eq!(rows, 11, "no hidden lines");
}

#[gpui_kit::test]
fn select_range_on_large_text_does_not_copy(cx: &mut TestAppContext) {
    // Review M7: the bounds check reads the rope, not a copy of a 4 MiB document.
    let mut shell = shell(cx, JsonEditorOptions { mode: TextMode::Plain, ..JsonEditorOptions::default() });
    shell.set_text(&"abcdefgh\n".repeat(4 * 1024 * 1024 / 9));
    let before = allocated();
    assert!(!shell.select(0..100_000_000), "out of range");
    assert!(!shell.select(9..5), "reversed");
    let used = allocated() - before;
    assert!(used < 64 * 1024, "the bounds check allocated {used} bytes");
    // gpui-base's own selection move is not ours to bound; the call still lands.
    assert!(shell.select(5..9));
    // `set_text` with the same text compares in place too.
    let same = "abcdefgh\n".repeat(4 * 1024 * 1024 / 9);
    let before = allocated();
    shell.set_text(&same);
    let used = allocated() - before;
    assert!(used < 64 * 1024, "set_text of the same text allocated {used} bytes");
}

#[gpui_kit::test]
fn word_wrap_option_applies(cx: &mut TestAppContext) {
    assert!(state_options(&JsonEditorOptions { word_wrap: true, ..JsonEditorOptions::default() }).soft_wrap);
    assert!(!state_options(&JsonEditorOptions::default()).soft_wrap);

    let mut shell = shell(cx, JsonEditorOptions { mode: TextMode::Plain, ..JsonEditorOptions::default() });
    shell.set_text(&"word ".repeat(300));
    shell.relayout();
    let rows = |shell: &mut Shell| {
        let editor = shell.editor.clone();
        shell.cx.update(|_, cx| editor.read(cx).input().read(cx).display_map().display_row_count())
    };
    assert_eq!(rows(&mut shell), 1, "no wrap: one long row");
    shell.set_options(JsonEditorOptions { mode: TextMode::Plain, word_wrap: true, ..JsonEditorOptions::default() });
    shell.relayout();
    assert!(rows(&mut shell) > 1, "wrapped into several rows");
}

#[gpui_kit::test]
fn set_options_switches_mode_without_losing_text(cx: &mut TestAppContext) {
    let mut shell = shell(cx, JsonEditorOptions::default());
    shell.set_text("{\"a\": [1, 2]}");
    assert!(shell.select(2..3));
    shell.set_options(JsonEditorOptions { mode: TextMode::Plain, line_numbers: false, ..JsonEditorOptions::default() });
    assert_eq!(shell.language(), "text");
    assert_eq!(shell.text(), "{\"a\": [1, 2]}");
    assert_eq!(shell.selection(), 2..3, "the selection survives");
    let editor = shell.editor.clone();
    assert_eq!(shell.cx.update(|_, cx| editor.read(cx).options().mode), TextMode::Plain);
    shell.set_options(JsonEditorOptions::default());
    assert_eq!(shell.language(), "json");
    assert_eq!(shell.text(), "{\"a\": [1, 2]}");
}
