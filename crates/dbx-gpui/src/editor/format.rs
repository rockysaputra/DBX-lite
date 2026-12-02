//! The editor's Format and Compress commands: `formatCurrentSql` (`QueryEditor.vue:3584-3637`) and
//! `compressCurrentSql` (`:3639-3661`), bound to the `formatSql` shortcut and the toolbar.
//!
//! The selection is formatted when it is not empty, else the whole document. The engine runs on
//! its own thread; the UI thread only awaits the reply. A result replaces the range only while
//! its [`FormatTicket`] is current and the range still holds the text the request read
//! (Ruling R4): any edit bumps the generation ([`SqlEditor::new`]'s change subscription).

use std::ops::Range;
use std::time::Duration;

use gpui_kit::{App, Context, Window};

use super::{EditorSettingsView, SqlEditor};
use crate::sql_format::editing::{self, EditFormat};
use crate::sql_format::FormatTicket;

/// `toast(t("toolbar.formatAutoDetectFailed"), 3000)`.
const AUTO_DETECT_TOAST_MS: u64 = 3_000;
/// `toast(t('toolbar.formatSqlFailed'))` (`App.vue:3696`, the default duration).
const FAILED_TOAST_MS: u64 = 2_000;

/// What a request works on.
struct EditTarget {
    range: Range<usize>,
    /// A selection was formatted (it is selected again over the result).
    selects: bool,
    source: String,
}

impl SqlEditor {
    /// `formatSql` (default `Mod+Shift+F`).
    pub(super) fn format_sql_action(
        &mut self,
        _: &crate::shortcuts::actions::FormatSql,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.format_sql(window, cx);
    }

    /// The range both commands work on: the selection when it is not empty, else the whole
    /// document (`QE:3591-3596`); `None` for blank text.
    fn edit_target(&self, cx: &App) -> Option<EditTarget> {
        let text = self.text(cx);
        let selection = self.selection(cx);
        let selects = !selection.is_empty();
        let range = if selects { selection } else { 0..text.len() };
        let source = text.get(range.clone())?.to_string();
        (!source.trim().is_empty()).then_some(EditTarget { range, selects, source })
    }

    /// Whether the command can run at all (`QE:3585-3586`): not read-only, a formattable database.
    pub fn can_format(&self) -> bool {
        !self.read_only && crate::sql_format::can_format(self.database_type)
    }

    /// `formatCurrentSql`.
    pub fn format_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_format() {
            return;
        }
        // MongoDB shell and REST-request texts have formatters of their own in P5 (parity-gaps.md).
        if !editing::handles_text_of(self.database_type.map(|db| db.as_str())) {
            return;
        }
        let Some(EditTarget { range, selects, source }) = self.edit_target(cx) else { return };
        let ticket = self.format_requests.begin(source.clone());
        let dialect = crate::sql_format::dialect_for(self.database_type);
        let settings = editing::applied_settings(cx.try_global::<EditorSettingsView>());
        cx.spawn_in(window, async move |this, cx| {
            let result = editing::format_for_editor(source, dialect, settings).await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(EditFormat::Formatted(text)) => this.apply_edit(&ticket, range, selects, text, window, cx),
                Ok(EditFormat::Unsupported) => {
                    // Keep invalid structured text untouched (`QE:3616-3620`).
                    if this.edit_is_current(&ticket, &range, cx) {
                        this.toast("toolbar.formatAutoDetectFailed", AUTO_DETECT_TOAST_MS, cx);
                    }
                }
                // `emit("formatError")` → `toast(t('toolbar.formatSqlFailed'))`.
                Err(_) => this.toast("toolbar.formatSqlFailed", FAILED_TOAST_MS, cx),
            });
        })
        .detach();
    }

    /// `compressCurrentSql`.
    pub fn compress_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let Some(EditTarget { range, selects, source }) = self.edit_target(cx) else { return };
        let ticket = self.format_requests.begin(source.clone());
        let dialect = crate::sql_format::dialect_for(self.database_type);
        cx.spawn_in(window, async move |this, cx| {
            let result = crate::sql_format::compress(source, dialect).await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(text) => this.apply_edit(&ticket, range, selects, text, window, cx),
                Err(_) => this.toast("toolbar.formatSqlFailed", FAILED_TOAST_MS, cx),
            });
        })
        .detach();
    }

    /// Ruling R4 (`QE:3626-3628`): the request is current and the range still holds its text.
    fn edit_is_current(&self, ticket: &FormatTicket, range: &Range<usize>, cx: &App) -> bool {
        let text = self.text(cx);
        text.get(range.clone()).is_some_and(|now| self.format_requests.accepts(ticket, now))
    }

    /// Replaces `range` with `formatted` as one edit (`QE:3629-3633`): a selection is selected again
    /// over the result, else the caret goes to its end. An unchanged result does nothing.
    fn apply_edit(
        &mut self,
        ticket: &FormatTicket,
        range: Range<usize>,
        selects: bool,
        formatted: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.edit_is_current(ticket, &range, cx) {
            return;
        }
        if self.text(cx).get(range.clone()) == Some(formatted.as_str()) {
            return;
        }
        let from = range.start;
        let end = from + formatted.len();
        self.input.update(cx, |input, cx| {
            input.set_selected_range(range, cx);
            // The silent, atomic path: no auto-close, no completion start, its own undo step (C-3).
            input.replace(formatted.clone(), window, cx);
            input.set_selected_range(if selects { from..end } else { end..end }, cx);
        });
    }

    fn toast(&self, key: &str, ms: u64, cx: &mut Context<Self>) {
        crate::workspace::title_bar::Toast::show(crate::i18n::t(cx, key), Duration::from_millis(ms), cx);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use dbx_core::models::connection::DatabaseType;
    use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

    use super::*;

    fn setup(cx: &mut TestAppContext) -> (Entity<SqlEditor>, VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            super::super::init(cx);
        });
        let editor = Rc::new(RefCell::new(None));
        let slot = editor.clone();
        let window = cx.add_window(move |window, cx| {
            let view = cx.new(|cx| SqlEditor::new(window, cx));
            *slot.borrow_mut() = Some(view.clone());
            gpui_kit::component::Root::new(view, window, cx)
        });
        let editor = editor.borrow_mut().take().expect("editor view");
        (editor, VisualTestContext::from_window(window.into(), cx))
    }

    /// The engine answers from its own thread: poll until `done` holds.
    fn settle(cx: &mut VisualTestContext, done: impl Fn(&mut VisualTestContext) -> bool) {
        cx.executor().allow_parking();
        for _ in 0..500 {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the format result never arrived");
    }

    fn load(editor: &Entity<SqlEditor>, text: &str, selection: Option<Range<usize>>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_database_type(Some(DatabaseType::Postgres), cx);
                editor.set_text(text, window, cx);
                let range = selection.unwrap_or(text.len()..text.len());
                editor.select(range, cx);
            });
        });
    }

    fn text(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| editor.read(cx).text(cx))
    }

    #[gpui_kit::test]
    fn format_whole_document_without_selection(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        load(&editor, "select 1", None, &mut cx);
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.format_sql(window, cx)));
        settle(&mut cx, |cx| text(&editor, cx) != "select 1");
        assert_eq!(text(&editor, &mut cx), "SELECT\n  1");
        // The caret ends after the result.
        assert_eq!(cx.update(|_, cx| editor.read(cx).selection(cx)), 10..10);
    }

    #[gpui_kit::test]
    fn format_selection_reselects_result(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let doc = "select 2;\nselect 1";
        load(&editor, doc, Some(10..18), &mut cx);
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.format_sql(window, cx)));
        settle(&mut cx, |cx| text(&editor, cx) != doc);
        assert_eq!(text(&editor, &mut cx), "select 2;\nSELECT\n  1");
        // The formatted text is selected again (`selection: { anchor: from, head: from + length }`).
        assert_eq!(cx.update(|_, cx| editor.read(cx).selection(cx)), 10..20);
    }

    #[gpui_kit::test]
    fn compress_selection(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        let doc = "select  1;\nselect   2   from   t";
        load(&editor, doc, Some(11..doc.len()), &mut cx);
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.compress_sql(window, cx)));
        settle(&mut cx, |cx| text(&editor, cx) != doc);
        assert_eq!(text(&editor, &mut cx), "select  1;\nselect 2 from t");
        assert_eq!(cx.update(|_, cx| editor.read(cx).selection(cx)), 11..26);
    }

    #[gpui_kit::test]
    fn stale_format_result_is_dropped(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        load(&editor, "select 1", None, &mut cx);
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.format_sql(window, cx);
                // An edit before the reply (Ruling R4, `QE:3626`): the result must not land.
                editor.set_text("select 2", window, cx);
                editor.format_requests.invalidate();
            });
        });
        // Give the engine time to answer; the document keeps the edit.
        cx.executor().allow_parking();
        for _ in 0..30 {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(text(&editor, &mut cx), "select 2");
    }

    /// B7: a caret move before the reply drops it too (`currentView.state !== originalState`).
    #[gpui_kit::test]
    fn caret_move_drops_format_result(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        load(&editor, "select 1", None, &mut cx);
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.format_sql(window, cx)));
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.select(3..3, cx)));
        cx.executor().allow_parking();
        for _ in 0..30 {
            cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(text(&editor, &mut cx), "select 1");
        assert_eq!(cx.update(|_, cx| editor.read(cx).selection(cx)), 3..3, "the caret stays where it was moved");
    }

    #[gpui_kit::test]
    fn commands_ignore_blank_and_unformattable_targets(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx);
        load(&editor, "   \n", None, &mut cx);
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.format_sql(window, cx)));
        assert!(!editor_has_pending(&editor, &mut cx), "blank text starts no request");
        // Redis cannot format (`canFormatSqlForDatabaseType`).
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_database_type(Some(DatabaseType::Redis), cx);
                editor.set_text("select 1", window, cx);
                assert!(!editor.can_format());
            });
        });
    }

    fn editor_has_pending(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| editor.read(cx).edit_target(cx).is_some())
    }
}
