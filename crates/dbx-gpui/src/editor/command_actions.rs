//! The editing commands on [`SqlEditor`]: the registry's actions (`Mod+/`, `Shift+Alt+A`, the
//! line commands, the case commands, ExPaste, the occurrence and extend-selection commands,
//! `find` and `replace`) and the public entry points the context menu calls.
//!
//! Every command is a pure function in [`super::commands`]; this file reads the selection, runs it
//! and applies the edits as one undo step. A command that does not apply (CodeMirror's `false`)
//! lets the key go on to the next binding.
//!
//! **Multi-cursor hook (Task 9b).** The editor reads and writes its selection through
//! [`SqlEditor::command_selection`] and [`SqlEditor::set_command_selection`]. gpui-base reports only
//! the active selection, so the occurrence commands keep the whole [`Selection`] they made in
//! `multi_selection` while it is still the editor's selection; 9b replaces both functions with the
//! real selection list.

use std::time::Duration;

use gpui_kit::{prelude::*, App, Context, Focusable as _, Window};

use super::commands::{
    self, case, comments, delimited_list, extend_selection, in_list_paste, lines, occurrences, CommandResult, Sel,
    Selection,
};
use super::delimited_list_dialog::{DelimitedListDialog, DelimitedListEvent, DIALOG_WIDTH};
use super::SqlEditor;
use crate::i18n::{t, t_args};
use crate::settings::editor::EditorSettingsView;
use crate::shortcuts::actions as act;
use crate::workspace::metrics::ds_px;
use crate::workspace::title_bar::Toast;

/// `toast(t("editor.delimitedList.selectFirst"), 3000)`.
const SELECT_FIRST_TOAST_MS: u64 = 3_000;
/// `toast(t("editor.exPasteNotList"), 5000)` and the other failures.
const EX_PASTE_FAILURE_TOAST_MS: u64 = 5_000;
/// `toast(t("editor.exPastePasted"), 2000)`.
const EX_PASTE_DONE_TOAST_MS: u64 = 2_000;

impl SqlEditor {
    fn command_db_name(&self) -> Option<&'static str> {
        self.database_type.map(dbx_core::models::connection::DatabaseType::as_str)
    }

    /// The selection the commands read: the editor's active selection (with its direction), or the
    /// whole selection a multi-range command made while that is still the active one.
    pub fn command_selection(&self, cx: &App) -> Selection {
        let input = self.input.read(cx);
        let range = input.selected_range();
        if let Some(multi) = self.multi_selection.as_ref().filter(|m| m.main_range().range() == range) {
            return multi.clone();
        }
        let main = if input.is_selection_reversed() {
            Sel::new(range.end, range.start)
        } else {
            Sel::new(range.start, range.end)
        };
        Selection::create(vec![main], 0)
    }

    /// Makes `selection` the editor's selection: the main range first, since gpui-base's active
    /// selection is the first one and `add_selection` keeps it.
    pub fn set_command_selection(&mut self, selection: &Selection, cx: &mut Context<Self>) {
        let main = selection.main_range();
        let mut order: Vec<Sel> = vec![main];
        order.extend(selection.ranges.iter().enumerate().filter(|(i, _)| *i != selection.main).map(|(_, r)| *r));
        self.input.update(cx, |input, cx| {
            let first = order[0];
            input.set_selected_range_with_direction(first.range(), first.is_inverted(), cx);
            for range in &order[1..] {
                input.add_selection(range.range(), cx);
            }
        });
        self.multi_selection = (selection.ranges.len() > 1).then(|| selection.clone());
        self.note_mirror_text(cx);
    }

    /// Applies a command's edits as one undo step (the span from the first to the last edit is
    /// replaced) and then its selection.
    pub fn apply_command(&mut self, result: CommandResult, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(first), Some(last)) = (result.edits.first(), result.edits.iter().map(|e| e.range.end).max()) {
            let doc = self.text(cx);
            let from = first.range.start;
            let new_doc = result.apply(&doc);
            let replacement = new_doc[from..new_doc.len() - (doc.len() - last)].to_string();
            self.input.update(cx, |input, cx| {
                input.set_selected_range(from..last, cx);
                input.replace(replacement, window, cx);
            });
        }
        self.set_command_selection(&result.selection, cx);
    }

    /// Runs an editing command: not in a read-only editor, and `None` is "not handled".
    pub(super) fn run_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        command: impl FnOnce(&str, &Selection, Option<&str>, &str) -> Option<CommandResult>,
    ) -> bool {
        if self.read_only || !self.input.read(cx).is_editable() {
            return false;
        }
        let doc = self.text(cx);
        let selection = self.command_selection(cx);
        let indent_unit = self.completion.borrow().indent_unit.clone();
        let Some(result) = command(&doc, &selection, self.command_db_name(), &indent_unit) else { return false };
        self.apply_command(result, window, cx);
        true
    }

    // ---------------------------------------------------------------- comments and lines

    /// `toggleLineComment` (`Mod+/`).
    pub fn toggle_line_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.run_edit(window, cx, |doc, sel, db, _| comments::toggle_line_comment(doc, sel, db))
    }

    /// `toggleBlockComment` (`Shift+Alt+A`); not bound for databases without SQL execution.
    pub fn toggle_block_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.run_edit(window, cx, |doc, sel, db, _| comments::toggle_block_comment(doc, sel, db))
    }

    /// `joinLines`.
    pub fn join_lines(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.run_edit(window, cx, |doc, sel, _, _| lines::join_lines(doc, sel))
    }

    /// `duplicateLine` (CodeMirror `copyLineDown`).
    pub fn duplicate_line(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.run_edit(window, cx, |doc, sel, _, _| Some(lines::copy_line(doc, sel, true)))
    }

    pub fn delete_line(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.run_edit(window, cx, |doc, sel, _, _| Some(lines::delete_line(doc, sel)))
    }

    pub fn move_line_up(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.run_edit(window, cx, |doc, sel, _, _| lines::move_line(doc, sel, false))
    }

    pub fn move_line_down(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.run_edit(window, cx, |doc, sel, _, _| lines::move_line(doc, sel, true))
    }

    pub fn copy_line_up(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.run_edit(window, cx, |doc, sel, _, _| Some(lines::copy_line(doc, sel, false)))
    }

    pub fn copy_line_down(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.run_edit(window, cx, |doc, sel, _, _| Some(lines::copy_line(doc, sel, true)))
    }

    /// `indentMore` with the editor's `indentUnit`.
    pub fn indent_more(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.run_edit(window, cx, |doc, sel, _, unit| Some(lines::indent_more(doc, sel, unit)))
    }

    pub fn indent_less(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.run_edit(window, cx, |doc, sel, _, unit| Some(lines::indent_less(doc, sel, unit)))
    }

    /// The context menu's "Delete empty lines": the blank lines of the selection (or the document).
    pub fn delete_empty_lines(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let handled = self.run_edit(window, cx, |doc, sel, _, _| lines::delete_empty_lines(doc, sel));
        window.focus(&self.input.focus_handle(cx), cx);
        handled
    }

    // ---------------------------------------------------------------- case

    /// `uppercaseSelection`.
    pub fn uppercase_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.convert_case(case::CaseMode::Upper, window, cx)
    }

    /// `lowercaseSelection`.
    pub fn lowercase_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.convert_case(case::CaseMode::Lower, window, cx)
    }

    fn convert_case(&mut self, mode: case::CaseMode, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // `sqlBehaviorDialect()`.
        let dialect = self.command_db_name().map(|db| crate::sql::completion::behavior_dialect(Some(db)));
        let handled = self.run_edit(window, cx, |doc, sel, _, _| case::convert_selection_case(doc, sel, mode, dialect));
        window.focus(&self.input.focus_handle(cx), cx);
        handled
    }

    /// `convertNamingStyle`.
    pub fn convert_naming_style(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let handled = self.run_edit(window, cx, |doc, sel, _, _| case::convert_selection_naming_style(doc, sel));
        window.focus(&self.input.focus_handle(cx), cx);
        handled
    }

    // ---------------------------------------------------------------- delimited list

    /// `openDelimitedListDialog`: the selected text becomes a delimited list (the context menu's
    /// "Delimited list"). Nothing selected shows `editor.delimitedList.selectFirst`.
    pub fn open_delimited_list_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::WindowExt as _;
        if self.read_only {
            return;
        }
        let selected = self.selected_text(cx);
        if selected.trim().is_empty() {
            Toast::show(t(cx, "editor.delimitedList.selectFirst"), Duration::from_millis(SELECT_FIRST_TOAST_MS), cx);
            return;
        }
        let dialog = cx.new(|cx| DelimitedListDialog::new(selected, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &DelimitedListEvent, window, cx| {
            match event {
                DelimitedListEvent::Confirm(result) => this.apply_delimited_list_result(result, window, cx),
                DelimitedListEvent::Cancel => {}
            }
            window.focus(&this.input.focus_handle(cx), cx);
        })
        .detach();
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            dialog.w(ds_px(DIALOG_WIDTH, window)).centered().p_0().close_button(false).child(content.clone())
        });
        dialog.update(cx, |dialog, cx| dialog.focus_first(window, cx));
    }

    /// `applyDelimitedListResult`: `replaceSelectedEditorText`.
    pub(super) fn apply_delimited_list_result(&mut self, result: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let selection = self.command_selection(cx);
        if let Some(applied) = delimited_list::replace_selected_text(&selection, result) {
            self.apply_command(applied, window, cx);
        }
    }

    // ---------------------------------------------------------------- ExPaste

    /// `pasteClipboardAsSqlInCondition` (`exPasteSqlInCondition`, toolbar item 14): the selected
    /// text, else the clipboard, becomes `IN ('a', 'b')` at the selection.
    pub fn paste_in_condition(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !comments::supports_in_list_paste(self.command_db_name()) || self.read_only {
            return false;
        }
        let doc = self.text(cx);
        let selection = self.command_selection(cx);
        let clipboard = cx.read_from_clipboard().and_then(|item| item.text());
        let source = in_list_paste::paste_source(&doc, &selection, clipboard.as_deref()).to_string();
        let keyword_case = cx
            .try_global::<EditorSettingsView>()
            .and_then(|view| {
                view.get("sqlFormatter")
                    .and_then(|f| f.get("keywordCase"))
                    .and_then(serde_json::Value::as_str)
                    .map(in_list_paste::KeywordCase::parse)
            })
            .unwrap_or(in_list_paste::KeywordCase::Upper);
        match in_list_paste::paste_in_condition(&doc, &selection, &source, keyword_case) {
            in_list_paste::PasteOutcome::Failed(reason) => {
                let (key, limit) = reason.toast();
                Toast::show(
                    t_args(cx, key, &[("limit", &limit.to_string())]),
                    Duration::from_millis(EX_PASTE_FAILURE_TOAST_MS),
                    cx,
                );
                window.focus(&self.input.focus_handle(cx), cx);
                false
            }
            in_list_paste::PasteOutcome::Pasted(result, count) => {
                self.apply_command(result, window, cx);
                window.focus(&self.input.focus_handle(cx), cx);
                Toast::show(
                    t_args(cx, "editor.exPastePasted", &[("count", &count.to_string())]),
                    Duration::from_millis(EX_PASTE_DONE_TOAST_MS),
                    cx,
                );
                true
            }
        }
    }

    // ---------------------------------------------------------------- selection commands

    /// `addNextSelectionOccurrence` (`Ctrl+G` on macOS): the word, then the next occurrence of the
    /// selected text, as one more range.
    pub fn add_next_selection_occurrence(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let doc = self.text(cx);
        let selection = self.command_selection(cx);
        let outcome = occurrences::add_next_selection_occurrence(&doc, &selection, self.command_db_name());
        if let Some(next) = &outcome.selection {
            self.set_command_selection(next, cx);
        }
        window.focus(&self.input.focus_handle(cx), cx);
        outcome.handled
    }

    /// `selectAllSelectionOccurrences` (`Ctrl+Mod+G` on macOS).
    pub fn select_all_selection_occurrences(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let doc = self.text(cx);
        let selection = self.command_selection(cx);
        let Some(next) = occurrences::select_all_selection_occurrences(&doc, &selection, self.command_db_name()) else {
            return false;
        };
        self.set_command_selection(&next, cx);
        window.focus(&self.input.focus_handle(cx), cx);
        true
    }

    /// `extendSelection` (`Alt+W`): every range grows to the next semantic range.
    pub fn extend_selection(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let doc = self.text(cx);
        let selection = self.command_selection(cx);
        let db = self.command_db_name();
        let options = extend_selection::ExtendOptions {
            database_type: db,
            dialect: db.map(|db| crate::sql::completion::behavior_dialect(Some(db))),
            text_language: extend_selection::is_text_language(db),
        };
        let Some(next) = extend_selection::extend_selection(&doc, &selection, options) else { return false };
        self.set_command_selection(&next, cx);
        true
    }

    /// `selectAllSqlFromContextMenu`.
    pub fn select_all_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.text(cx).len();
        self.select(0..len, cx);
        window.focus(&self.input.focus_handle(cx), cx);
    }

    /// `toggleFold` (`Mod+.`): gpui-base can open a fold that hides the caret but has no public way
    /// to fold from the keyboard (`parity-gaps.md`, "Editor"), so only that half exists.
    pub fn toggle_fold(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let position = self.input.read(cx).cursor_position();
        self.input.update(cx, |input, cx| input.unfold_at(position, cx))
    }

    // ---------------------------------------------------------------- paste

    /// CodeMirror's paste: `\r\n` and `\r` in the clipboard become the document's line break
    /// (`normalizeQueryEditorPasteText`, which is `\n` in every Vue document). Any other text goes
    /// to gpui-base's paste, so multi-cursor distribution stays its own.
    pub(super) fn capture_paste(
        &mut self,
        _: &gpui_kit::component::input::Paste,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A paste in vim normal mode starts insert mode after the cursor (`getOnPasteFn`).
        self.vim_before_paste(window, cx);
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()).filter(|t| t.contains('\r')) else {
            return;
        };
        if self.read_only || !self.input.read(cx).is_editable() {
            return;
        }
        let text = self.normalize_paste_text(&text, cx);
        self.input.update(cx, |input, cx| input.replace(text, window, cx));
        cx.stop_propagation();
    }

    /// `normalizeQueryEditorPasteText`: `\r\n` and `\r` become the document's line break.
    pub(super) fn normalize_paste_text(&self, text: &str, cx: &App) -> String {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let line_break = commands::line_break_for(&self.text(cx));
        if line_break == "\n" {
            normalized
        } else {
            normalized.replace('\n', line_break)
        }
    }
}

/// `fn on_<action>(&mut self, &Action, window, cx)`: runs the entry point; a command that does not
/// apply lets the key go on.
macro_rules! command_actions {
    ($($handler:ident => $action:ident, $method:ident;)*) => {
        impl SqlEditor {
            $(
                pub(super) fn $handler(&mut self, _: &act::$action, window: &mut Window, cx: &mut Context<Self>) {
                    if !self.$method(window, cx) {
                        cx.propagate();
                    }
                }
            )*
        }
    };
}

command_actions! {
    on_toggle_line_comment => ToggleLineComment, toggle_line_comment;
    on_toggle_block_comment => ToggleBlockComment, toggle_block_comment;
    on_join_lines => JoinLines, join_lines;
    on_duplicate_line => DuplicateLine, duplicate_line;
    on_delete_line => DeleteLine, delete_line;
    on_move_line_up => MoveLineUp, move_line_up;
    on_move_line_down => MoveLineDown, move_line_down;
    on_copy_line_up => CopyLineUp, copy_line_up;
    on_copy_line_down => CopyLineDown, copy_line_down;
    on_uppercase_selection => UppercaseSelection, uppercase_selection;
    on_lowercase_selection => LowercaseSelection, lowercase_selection;
    on_convert_naming_style => ConvertNamingStyle, convert_naming_style;
    on_ex_paste => ExPasteSqlInCondition, paste_in_condition;
    on_extend_selection => ExtendSelection, extend_selection;
    on_add_next_occurrence => AddNextSelectionOccurrence, add_next_selection_occurrence;
    on_select_all_occurrences => SelectAllSelectionOccurrences, select_all_selection_occurrences;
    on_toggle_fold => ToggleFold, toggle_fold;
}

impl SqlEditor {
    /// `Mod+F` (`find`) and the context menu's Find/Replace.
    pub(super) fn on_find(
        &mut self,
        _: &gpui_kit::component::input::Search,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_find(window, cx);
    }

    /// `Mod+R` / `Mod+H` (`replace`): the replace row; a read-only editor lets the key go on.
    pub(super) fn on_replace(
        &mut self,
        _: &gpui_kit::component::input::Replace,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.open_replace(window, cx) {
            cx.propagate();
        }
    }
}
