//! codemirror-vim's key handling: `findKey` / `handleKey`, `commandDispatcher` (`matchCommand`,
//! `processCommand`, `evalInput`), mappings (`doKeyToKey`), prompts, `exitInsertMode`, the
//! insert-mode change log (`onChange`, `onCursorActivity`) and `.` (`repeatLastEdit`).

use super::doc::{is_before, offset, pos_max, pos_min, Change, Doc, Pos, INF};
use super::motions;
use super::operators;
use super::search::{self, Query};
use super::state::*;
use super::VimHost;

/// The adapter's `curOp`: what one operation changed, signalled when it ends.
#[derive(Debug, Default)]
pub(crate) struct OpState {
    depth: u32,
    /// The inserted texts of every change, in order.
    changes: Vec<String>,
    /// `changeHandlers` captured at the first change: insert-mode recording was on.
    change_handlers: Option<bool>,
    cursor_activity: bool,
    pub is_vim_op: bool,
}

/// codemirror-vim's view of an editor: the document, the editor's vim state, the global state and
/// the host (undo, clipboard, scrolling, saving).
pub struct Cm<'a> {
    pub doc: &'a mut Doc,
    pub vim: &'a mut VimState,
    pub g: &'a mut VimGlobal,
    pub host: &'a mut dyn VimHost,
    pub(crate) op: OpState,
}

/// `findKey`'s result.
enum Found {
    /// `undefined`: the key goes on to the editor.
    Unhandled,
    /// A no-op that returns `true`.
    Handled,
    Run(Command),
}

/// `handleKeyInsertMode` / `handleKeyNonInsertMode`'s result.
enum KeyResult {
    Bool(bool),
    Cmd(Command),
}

fn is_char_key(key: &str) -> bool {
    key.chars().count() == 1
}

/// `lastChar(keys)`.
pub(crate) fn last_char(keys: &str) -> String {
    let selected = if keys.ends_with('>') {
        match keys.rfind('<') {
            Some(i) if !keys[i + 1..keys.len() - 1].contains('>') && keys.len() - i > 2 => keys[i..].to_string(),
            _ => keys.chars().last().map(String::from).unwrap_or_default(),
        }
    } else {
        keys.chars().last().map(String::from).unwrap_or_default()
    };
    if selected.chars().count() > 1 {
        return match selected.as_str() {
            "<CR>" | "<S-CR>" => "\n".into(),
            "<Space>" | "<S-Space>" => " ".into(),
            _ => String::new(),
        };
    }
    selected
}

#[derive(Debug, PartialEq, Eq)]
enum MatchKind {
    Full,
    Partial,
}

/// `commandMatch(pressed, mapped)`.
fn command_match(pressed: &str, mapped: &str) -> Option<MatchKind> {
    let suffix = if mapped.ends_with("<character>") {
        Some(11)
    } else if mapped.ends_with("<register>") {
        Some(10)
    } else {
        None
    };
    if let Some(suffix) = suffix {
        let prefix_len = mapped.len() - suffix;
        let pressed_chars: Vec<char> = pressed.chars().collect();
        let pressed_prefix: String = pressed_chars.iter().take(prefix_len).collect();
        let mapped_prefix = &mapped[..prefix_len];
        if pressed_prefix == mapped_prefix && pressed_chars.len() > prefix_len {
            Some(MatchKind::Full)
        } else if mapped_prefix.starts_with(&pressed_prefix) {
            Some(MatchKind::Partial)
        } else {
            None
        }
    } else if pressed == mapped {
        Some(MatchKind::Full)
    } else if mapped.starts_with(pressed) {
        Some(MatchKind::Partial)
    } else {
        None
    }
}

/// `matchCommand`'s result.
pub(crate) enum Matched {
    None,
    Partial { expect_literal_next: bool },
    Clear,
    Full(Command),
}

impl<'a> Cm<'a> {
    pub fn new(doc: &'a mut Doc, vim: &'a mut VimState, g: &'a mut VimGlobal, host: &'a mut dyn VimHost) -> Self {
        Cm { doc, vim, g, host, op: OpState::default() }
    }

    // ---------------------------------------------------------------- adapter

    pub fn get_line(&self, row: i64) -> String {
        self.doc.get_line(row).to_string()
    }

    pub fn line_chars(&self, row: i64) -> Vec<char> {
        self.doc.line_chars(row)
    }

    pub fn line_len(&self, row: i64) -> i64 {
        self.doc.line_len(row)
    }

    pub fn first_line(&self) -> i64 {
        0
    }

    pub fn last_line(&self) -> i64 {
        self.doc.last_line()
    }

    pub fn get_cursor(&self) -> Pos {
        self.doc.head()
    }

    fn note_change(&mut self, changes: &[Change]) {
        if changes.is_empty() {
            return;
        }
        self.vim.bookmarks.map(changes);
        if self.op.change_handlers.is_none() {
            self.op.change_handlers = Some(self.vim.change_handler);
        }
        // `{ text: text.toJSON() }` joined with `\n`, as `onChange` reads it.
        for c in changes {
            self.op.changes.push(c.text.replace("\r\n", "\n").replace('\r', "\n"));
        }
        if self.op.depth == 0 {
            self.end_operation();
        }
    }

    fn note_cursor_activity(&mut self) {
        self.op.cursor_activity = true;
        if self.op.depth == 0 {
            self.end_operation();
        }
    }

    pub fn replace_range(&mut self, text: &str, s: Pos, e: Pos) {
        let changes = self.doc.replace_range(text, s, e);
        self.note_change(&changes);
    }

    pub fn replace_selection(&mut self, text: &str) {
        let changes = self.doc.replace_selection(text);
        self.note_change(&changes);
        self.note_cursor_activity();
    }

    pub fn replace_selections(&mut self, texts: &[String]) {
        let changes = self.doc.replace_selections(texts);
        self.note_change(&changes);
    }

    pub fn set_cursor(&mut self, pos: Pos) {
        self.doc.set_cursor(pos);
        self.note_cursor_activity();
    }

    pub fn set_selections(&mut self, ranges: &[(Pos, Pos)], primary: usize) {
        self.doc.set_selections(ranges, primary);
        self.note_cursor_activity();
    }

    pub fn set_selection(&mut self, anchor: Pos, head: Pos) {
        self.set_selections(&[(anchor, head)], 0);
    }

    pub fn set_bookmark(&mut self, pos: Pos, insert_left: bool) -> BookmarkId {
        let at = self.doc.index_from_pos(pos);
        self.vim.bookmarks.set(at, if insert_left { 1 } else { -1 })
    }

    pub fn find_bookmark(&self, id: BookmarkId) -> Option<Pos> {
        self.vim.bookmarks.find(id).map(|o| self.doc.pos_from_index(o.min(self.doc.len())))
    }

    /// `cm.operation(fn)`.
    pub fn operation<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        self.op.depth += 1;
        let r = f(self);
        self.op.depth -= 1;
        if self.op.depth == 0 {
            self.end_operation();
        }
        r
    }

    /// `onBeforeEndOperation`: the change and cursor-activity handlers.
    fn end_operation(&mut self) {
        let changes = std::mem::take(&mut self.op.changes);
        let handlers = self.op.change_handlers.take();
        let cursor_activity = std::mem::take(&mut self.op.cursor_activity);
        let is_vim_op = self.op.is_vim_op;
        if !changes.is_empty() && handlers == Some(true) {
            self.on_change(&changes);
        }
        if cursor_activity {
            self.on_cursor_activity(is_vim_op);
        }
        if self.op.depth == 0 {
            self.op.is_vim_op = false;
        }
    }

    /// `onChange`: insert-mode changes are recorded for `.`.
    pub(crate) fn on_change(&mut self, texts: &[String]) {
        if self.g.macro_state.is_playing {
            return;
        }
        let selection_count = self.doc.selection().ranges.len() as i64;
        for text in texts {
            let last = &mut self.g.macro_state.last_insert_mode_changes;
            last.expect_cursor_activity_for_change = true;
            if last.ignore_count > 1 {
                last.ignore_count -= 1;
                continue;
            }
            if selection_count > 1 {
                last.ignore_count = selection_count;
            }
            if last.maybe_reset {
                last.changes.clear();
                last.maybe_reset = false;
            }
            if text.is_empty() {
                continue;
            }
            if self.vim.overwrite && !text.contains('\n') {
                self.g.macro_state.last_insert_mode_changes.changes.push(InsertChange::Overwrite(text.clone()));
                continue;
            }
            let mut text = text.clone();
            if text.chars().count() > 1 {
                let insert_end = self.vim.insert_end.and_then(|id| self.find_bookmark(id));
                let cursor = self.doc.head();
                if let Some(end) = insert_end {
                    if end.line == cursor.line {
                        let off = end.ch - cursor.ch;
                        if off > 0 && off < text.chars().count() as i64 {
                            self.g
                                .macro_state
                                .last_insert_mode_changes
                                .changes
                                .push(InsertChange::Offset(text.clone(), off));
                            text.clear();
                        }
                    }
                }
            }
            if !text.is_empty() {
                self.g.macro_state.last_insert_mode_changes.changes.push(InsertChange::Text(text));
            }
        }
    }

    /// `onCursorActivity` now.
    pub(crate) fn op_cursor_activity_now(&mut self) {
        let is_vim_op = self.op.is_vim_op;
        self.on_cursor_activity(is_vim_op);
    }

    /// `onCursorActivity`.
    fn on_cursor_activity(&mut self, is_vim_op: bool) {
        if self.vim.insert_mode {
            if self.g.macro_state.is_playing {
                return;
            }
            let last = &mut self.g.macro_state.last_insert_mode_changes;
            if last.expect_cursor_activity_for_change {
                last.expect_cursor_activity_for_change = false;
            } else {
                last.maybe_reset = true;
                if let Some(id) = self.vim.insert_end.take() {
                    self.vim.bookmarks.clear(id);
                }
                let head = self.doc.head();
                self.vim.insert_end = Some(self.set_bookmark(head, true));
            }
        } else if !is_vim_op {
            self.handle_external_selection();
        }
    }

    /// `handleExternalSelection`: a selection made outside vim enters (or leaves) visual mode.
    pub(crate) fn handle_external_selection(&mut self) {
        let anchor = self.doc.anchor();
        let head = self.doc.head();
        let something = self.doc.something_selected();
        if self.vim.visual_mode && !something {
            self.exit_visual_mode(Some(false));
        } else if !self.vim.visual_mode && !self.vim.insert_mode && something {
            self.vim.visual_mode = true;
            self.vim.visual_line = false;
            self.signal_mode_change("visual", "");
        }
        if self.vim.visual_mode {
            let head_offset = if !is_before(head, anchor) { -1 } else { 0 };
            let anchor_offset = if is_before(head, anchor) { -1 } else { 0 };
            let head = offset(head, 0, head_offset);
            let anchor = offset(anchor, 0, anchor_offset);
            self.vim.sel_anchor = anchor;
            self.vim.sel_head = head;
            self.update_mark("<", pos_min(head, anchor));
            self.update_mark(">", pos_max(head, anchor));
        } else if !self.vim.insert_mode {
            self.vim.last_h_pos = self.doc.head().ch;
        }
    }

    /// `CodeMirror.commands.undo` / `redo` (`runHistoryCommand`): the cursor goes to where the
    /// change starts.
    pub fn history(&mut self, redo: bool) -> bool {
        let before = self.doc.text().to_string();
        let caret = self.doc.selection().main_range().head;
        let done = if redo { self.host.redo(self.doc) } else { self.host.undo(self.doc) };
        if !done {
            return false;
        }
        // The history keeps texts, not change sets, so a change inside a repeated run has several
        // alignments; the one at the caret is CodeMirror's (an edit leaves the caret where it was).
        let changes: Vec<Change> =
            changes_between(&before, self.doc.text()).into_iter().map(|c| slide_toward(&before, c, caret)).collect();
        if let Some(c) = changes.first().cloned() {
            self.note_change(&changes);
            self.doc.set_last_change_end(c.from + c.text.len());
            let at = self.doc.pos_from_index(c.from);
            self.doc.set_cursor(at);
            self.note_cursor_activity();
        }
        true
    }

    // ---------------------------------------------------------------- status

    /// `vim-mode-change`: the status line mode and the pending keys.
    pub fn signal_mode_change(&mut self, mode: &str, sub_mode: &str) {
        let mut label = mode.to_string();
        if !sub_mode.is_empty() {
            label.push_str(" block");
        }
        self.vim.mode_label = label;
        self.vim.status.clear();
    }

    /// `showConfirm(cm, template, long)`.
    pub fn show_confirm(&mut self, text: impl Into<String>, long: bool) {
        self.vim.notification_generation += 1;
        self.vim.prompt = None;
        self.vim.notification =
            Some(Notification { text: text.into(), long, generation: self.vim.notification_generation });
    }

    /// `clearInputState(cm)` (and its `vim-command-done`).
    pub fn clear_input_state(&mut self) {
        self.vim.input_state = InputState::default();
        self.vim.expect_literal_next = false;
        self.vim.status.clear();
        if self.vim.one_normal_pending {
            self.after_one_normal_command();
        }
    }

    // ---------------------------------------------------------------- marks

    /// `updateMark`.
    pub fn update_mark(&mut self, name: &str, pos: Pos) {
        if !(name == "<" || name == ">" || is_latin_char(name)) {
            return;
        }
        if let Some(old) = self.vim.marks.remove(name) {
            self.vim.bookmarks.clear(old);
        }
        let id = self.set_bookmark(pos, false);
        self.vim.marks.insert(name.to_string(), id);
    }

    /// `getMarkPos`.
    pub fn get_mark_pos(&mut self, name: &str) -> Option<Pos> {
        if name == "'" || name == "`" {
            return Some(self.jump_find(-1).unwrap_or(Pos::new(0, 0)));
        }
        if name == "." {
            return Some(self.doc.pos_from_index(self.doc.last_change_end()));
        }
        let id = *self.vim.marks.get(name)?;
        self.find_bookmark(id)
    }

    // ---------------------------------------------------------------- jump list

    /// `jumpList.add(cm, oldCur, newCur)`.
    pub fn jump_add(&mut self, old: Pos, new: Pos) {
        let size = self.vim.jump_list.size;
        let current = self.vim.jump_list.pointer.rem_euclid(size) as usize;
        let cur_mark = self.vim.jump_list.buffer[current];
        let use_next = |cm: &mut Self, cursor: Pos| {
            cm.vim.jump_list.pointer += 1;
            let next = cm.vim.jump_list.pointer.rem_euclid(size) as usize;
            if let Some(trash) = cm.vim.jump_list.buffer[next] {
                cm.vim.bookmarks.clear(trash);
            }
            let id = cm.set_bookmark(cursor, false);
            cm.vim.jump_list.buffer[next] = Some(id);
        };
        if self.vim.jump_list.pointer >= 0 {
            if let Some(mark) = cur_mark {
                if let Some(pos) = self.find_bookmark(mark) {
                    if pos != old {
                        use_next(self, old);
                    }
                }
            } else {
                use_next(self, old);
            }
        } else {
            use_next(self, old);
        }
        use_next(self, new);
        let jl = &mut self.vim.jump_list;
        jl.head = jl.pointer;
        jl.tail = (jl.pointer - size + 1).max(0);
    }

    /// `jumpList.move(cm, offset)`: the bookmark now pointed at.
    pub fn jump_move(&mut self, by: i64) -> Option<BookmarkId> {
        let size = self.vim.jump_list.size;
        {
            let jl = &mut self.vim.jump_list;
            jl.pointer += by;
            if jl.pointer > jl.head {
                jl.pointer = jl.head;
            } else if jl.pointer < jl.tail {
                jl.pointer = jl.tail;
            }
        }
        let mut mark = self.vim.jump_list.buffer[(size + self.vim.jump_list.pointer).rem_euclid(size) as usize];
        if let Some(m) = mark {
            if self.find_bookmark(m).is_none() {
                let inc = if by > 0 { 1 } else { -1 };
                let old = self.doc.head();
                loop {
                    self.vim.jump_list.pointer += inc;
                    mark = self.vim.jump_list.buffer[(size + self.vim.jump_list.pointer).rem_euclid(size) as usize];
                    if let Some(m) = mark {
                        if let Some(p) = self.find_bookmark(m) {
                            if p != old {
                                break;
                            }
                        }
                    }
                    let jl = &self.vim.jump_list;
                    if !(jl.pointer < jl.head && jl.pointer > jl.tail) {
                        break;
                    }
                }
            }
        }
        mark
    }

    /// `jumpList.find(cm, offset)`.
    pub fn jump_find(&mut self, by: i64) -> Option<Pos> {
        let old = self.vim.jump_list.pointer;
        let mark = self.jump_move(by);
        self.vim.jump_list.pointer = old;
        mark.and_then(|m| self.find_bookmark(m))
    }

    /// `recordJumpPosition`.
    pub fn record_jump_position(&mut self, old: Pos, new: Pos) {
        if old != new {
            self.jump_add(old, new);
        }
    }

    // ---------------------------------------------------------------- handleKey

    /// The status-bar plugin's `handleKey` (after `vimKeyFromEvent`): `vim.status`, then
    /// `multiSelectHandleKey`, then typing over text in replace mode.
    pub fn plugin_handle_key(&mut self, key: &str) -> bool {
        if key == "<Esc>" && !self.vim.insert_mode && !self.vim.visual_mode && self.vim.highlight.is_some() {
            self.vim.highlight = None;
        }
        self.vim.status.push_str(key);
        let mut result = self.multi_select_handle_key(key, "user");
        if !result && self.vim.insert_mode && self.vim.overwrite {
            if is_char_key(key) && key != "\n" {
                result = true;
                self.over_write_selection(key);
            } else if key == "<BS>" {
                result = true;
                let head = self.doc.head();
                let at = self.doc.index_from_pos(head);
                let prev = self.doc.text()[..at].chars().next_back().map_or(0, char::len_utf8);
                let pos = self.doc.pos_from_index(at - prev);
                self.set_cursor(pos);
            }
        }
        result
    }

    /// `overWriteSelection(text)`.
    fn over_write_selection(&mut self, text: &str) {
        let ranges: Vec<_> = self
            .doc
            .selection()
            .ranges
            .iter()
            .map(|r| {
                if r.is_empty() && r.head < self.doc.len() {
                    let next = self.doc.text()[r.head..].chars().next().expect("char");
                    if next != '\n' && next != '\r' {
                        return crate::editor::commands::Sel::new(r.head, r.head + next.len_utf8());
                    }
                }
                *r
            })
            .collect();
        let main = self.doc.selection().main;
        self.doc.set_selection_raw(crate::editor::commands::Selection::create(ranges, main));
        let changes = self.doc.replace_selection(text);
        // The browser's own input: not a vim operation, recorded by `onChange`.
        self.vim.bookmarks.map(&changes);
        let texts: Vec<String> = changes.iter().map(|c| c.text.clone()).collect();
        self.on_change(&texts);
        self.on_cursor_activity(false);
    }

    /// `multiSelectHandleKey`.
    pub fn multi_select_handle_key(&mut self, key: &str, origin: &str) -> bool {
        let visual_block = self.vim.visual_block || self.vim.was_in_visual_block;
        if let Some(n) = self.vim.notification.as_ref().filter(|n| n.long) {
            let _ = n;
            self.vim.notification = None;
            if key == "<CR>" {
                self.clear_input_state();
                return true;
            }
        }
        let was_multiselect = self.doc.selection().ranges.len() > 1;
        if self.vim.was_in_visual_block && !was_multiselect {
            self.vim.was_in_visual_block = false;
        } else if was_multiselect && self.vim.visual_block {
            self.vim.was_in_visual_block = true;
        }
        let handled;
        if key == "<Esc>"
            && !self.vim.insert_mode
            && !self.vim.visual_mode
            && was_multiselect
            && self.vim.status == "<Esc>"
        {
            self.clear_input_state();
            handled = false;
        } else if visual_block || !was_multiselect {
            handled = self.handle_key(key, origin);
        } else {
            handled = self.for_each_selection(key, origin);
        }
        if handled
            && !self.vim.visual_mode
            && !self.vim.insert_mode
            && self.vim.visual_mode != self.doc.something_selected()
        {
            self.handle_external_selection();
        }
        handled
    }

    /// `forEachSelection`: the key runs once per range with a copy of the vim state.
    fn for_each_selection(&mut self, key: &str, origin: &str) -> bool {
        let old = self.vim.clone();
        let mut change_queues = self.vim.input_state.change_queue.clone().map(|q| vec![Some(q)]).unwrap_or_default();
        let selection = self.doc.selection().clone();
        let mut ranges: Vec<crate::editor::commands::Sel> = selection.ranges.clone();
        let mut handled = false;
        let mut first_state: Option<VimState> = None;
        self.op.is_vim_op = true;
        for i in 0..ranges.len() {
            let range = ranges[i];
            self.doc.set_selection_raw(crate::editor::commands::Selection::create(vec![range], 0));
            self.vim.input_state.change_queue = change_queues.get(i).cloned().flatten();
            let head = self.doc.head();
            let anchor = self.doc.anchor();
            let head_offset = if !is_before(head, anchor) { -1 } else { 0 };
            let anchor_offset = if is_before(head, anchor) { -1 } else { 0 };
            self.vim.sel_head = offset(head, 0, head_offset);
            self.vim.sel_anchor = offset(anchor, 0, anchor_offset);
            let before = self.doc.clone();
            let log_before = before.text().len();
            let _ = log_before;
            handled = self.handle_key(key, origin);
            // Map the other ranges through what this one changed.
            let changes = changes_between(before.text(), self.doc.text());
            for (j, r) in ranges.iter_mut().enumerate() {
                if j == i {
                    continue;
                }
                if !changes.is_empty() {
                    *r = map_sel(*r, &changes);
                }
            }
            ranges[i] = self.doc.selection().main_range();
            if change_queues.len() <= i {
                change_queues.resize(i + 1, None);
            }
            change_queues[i] = self.vim.input_state.change_queue.clone();
            if first_state.is_none() {
                first_state = Some(self.vim.clone());
            }
            let bookmarks = self.vim.bookmarks.clone();
            *self.vim = old.clone();
            self.vim.bookmarks = bookmarks;
        }
        if let Some(mut first) = first_state {
            first.bookmarks = self.vim.bookmarks.clone();
            *self.vim = first;
        }
        self.vim.input_state.change_queue = None;
        let main = selection.main.min(ranges.len().saturating_sub(1));
        self.doc.set_selection_raw(crate::editor::commands::Selection::create(ranges, main));
        handled
    }

    /// `vimApi.handleKey`.
    pub fn handle_key(&mut self, key: &str, origin: &str) -> bool {
        match self.find_key(key, origin) {
            Found::Unhandled => false,
            Found::Handled => true,
            Found::Run(command) => {
                self.operation(|cm| {
                    cm.op.is_vim_op = true;
                    if command.kind == CmdKind::KeyToKey {
                        let to = command.to_keys.clone();
                        let noremap = if is_user_mapping(cm.g, &command) { command.noremap } else { true };
                        let name = format!("{}|{:?}", command.keys, command.context);
                        cm.do_key_to_key(&to, Some((&name, noremap)));
                    } else {
                        cm.process_command(command);
                    }
                });
                true
            }
        }
    }

    /// `findKey`.
    fn find_key(&mut self, key: &str, origin: &str) -> Found {
        let result = if self.vim.insert_mode {
            self.handle_key_insert_mode(key)
        } else {
            self.handle_key_non_insert_mode(key, origin)
        };
        match result {
            KeyResult::Bool(false) => {
                if !self.vim.insert_mode && (is_char_key(key) || (cfg!(target_os = "macos") && is_alt_char(key))) {
                    Found::Handled
                } else {
                    Found::Unhandled
                }
            }
            KeyResult::Bool(true) => Found::Handled,
            KeyResult::Cmd(c) => Found::Run(c),
        }
    }

    fn handle_esc(&mut self, key: &str) -> bool {
        if key != "<Esc>" {
            return false;
        }
        if self.vim.visual_mode {
            self.exit_visual_mode(None);
        } else if self.vim.insert_mode {
            self.exit_insert_mode(false);
        } else {
            return false;
        }
        self.clear_input_state();
        true
    }

    fn handle_key_insert_mode(&mut self, key: &str) -> KeyResult {
        if self.handle_esc(key) {
            return KeyResult::Bool(true);
        }
        self.vim.input_state.key_buffer.push(key.to_string());
        let keys = self.vim.input_state.key_buffer.concat();
        let keys_are_chars = is_char_key(key);
        let matched = self.match_command(&keys, Context::Insert);
        match matched {
            Matched::None | Matched::Clear => {
                self.clear_input_state();
                KeyResult::Bool(false)
            }
            Matched::Partial { expect_literal_next } => {
                if expect_literal_next {
                    self.vim.expect_literal_next = true;
                }
                if keys_are_chars {
                    let selections = self.doc.list_selections();
                    let mut queue = self.vim.input_state.change_queue.take().unwrap_or_default();
                    if queue.removed.len() != selections.len() {
                        queue = ChangeQueue::default();
                    }
                    queue.inserted.push_str(key);
                    for (i, (a, h)) in selections.iter().enumerate() {
                        let from = pos_min(*a, *h);
                        let to = pos_max(*a, *h);
                        let end = if self.vim.overwrite { offset(to, 0, 1) } else { to };
                        let text = self.doc.get_range(from, end);
                        if queue.removed.len() <= i {
                            queue.removed.resize(i + 1, String::new());
                        }
                        queue.removed[i].push_str(&text);
                    }
                    self.vim.input_state.change_queue = Some(queue);
                }
                KeyResult::Bool(!keys_are_chars)
            }
            Matched::Full(command) => {
                self.vim.input_state.key_buffer.clear();
                self.vim.expect_literal_next = false;
                if let Some(queue) = self.vim.input_state.change_queue.clone() {
                    let selections = self.doc.list_selections();
                    let inserted = queue.inserted.chars().count() as i64;
                    for (i, (_, here)) in selections.iter().enumerate() {
                        let removed = queue.removed.get(i).cloned().unwrap_or_default();
                        self.replace_range(&removed, offset(*here, 0, -inserted), *here);
                    }
                    self.g.macro_state.last_insert_mode_changes.changes.pop();
                }
                KeyResult::Cmd(command)
            }
        }
    }

    fn handle_key_non_insert_mode(&mut self, key: &str, origin: &str) -> KeyResult {
        // `handleMacroRecording`.
        if self.g.macro_state.is_recording {
            if key == "q" {
                self.g.macro_state.is_recording = false;
                self.vim.notification = None;
                self.clear_input_state();
                return KeyResult::Bool(true);
            }
            if origin != "mapping" && !self.g.macro_state.is_playing {
                let name = self.g.macro_state.latest_register.clone();
                self.g.registers.get_register(name.as_deref()).push_text(key, false);
            }
        }
        if self.handle_esc(key) {
            return KeyResult::Bool(true);
        }
        self.vim.input_state.key_buffer.push(key.to_string());
        let keys = self.vim.input_state.key_buffer.concat();
        let digits_end = keys.find(|c: char| !c.is_ascii_digit()).unwrap_or(keys.len());
        if digits_end == keys.len() && keys.starts_with(|c: char| ('1'..='9').contains(&c)) {
            return KeyResult::Bool(true);
        }
        let (count, rest) = keys.split_at(digits_end);
        let context = if self.vim.visual_mode { Context::Visual } else { Context::Normal };
        let mut main_key = if rest.is_empty() { count.to_string() } else { rest.to_string() };
        if let Some(shortcut) = self.vim.input_state.operator_shortcut.clone() {
            if shortcut.chars().last().map(String::from).as_deref() == Some(main_key.as_str()) {
                main_key = shortcut;
            }
        }
        match self.match_command(&main_key, context) {
            Matched::None => {
                self.clear_input_state();
                KeyResult::Bool(false)
            }
            Matched::Partial { expect_literal_next } => {
                if expect_literal_next {
                    self.vim.expect_literal_next = true;
                }
                KeyResult::Bool(true)
            }
            Matched::Clear => {
                self.clear_input_state();
                KeyResult::Bool(true)
            }
            Matched::Full(command) => {
                self.vim.expect_literal_next = false;
                self.vim.input_state.key_buffer.clear();
                if !count.is_empty() && count != "0" {
                    self.vim.input_state.push_repeat_digit(count);
                }
                KeyResult::Cmd(command)
            }
        }
    }

    /// `commandDispatcher.matchCommand`.
    pub(crate) fn match_command(&mut self, keys: &str, context: Context) -> Matched {
        let context = if self.vim.input_state.operator.is_some() { Context::OperatorPending } else { context };
        let start = if self.g.noremap { self.g.keymap.len() - self.g.default_keymap_len } else { 0 };
        let mut partial: Vec<&Command> = Vec::new();
        let mut full: Option<&Command> = None;
        for command in &self.g.keymap[start..] {
            if (context == Context::Insert && command.context != Some(Context::Insert))
                || command.context.is_some_and(|c| c != context)
                || (self.vim.input_state.operator.is_some() && command.kind == CmdKind::Action)
            {
                continue;
            }
            match command_match(keys, &command.keys) {
                Some(MatchKind::Partial) => partial.push(command),
                Some(MatchKind::Full) => {
                    if full.is_none() {
                        full = Some(command);
                    }
                }
                None => {}
            }
        }
        let Some(best) = full.cloned() else {
            if !partial.is_empty() {
                let expect = partial.len() == 1 && partial[0].keys.ends_with("<character>");
                return Matched::Partial { expect_literal_next: expect };
            }
            return Matched::None;
        };
        if best.keys.ends_with("<character>") || best.keys.ends_with("<register>") {
            let character = last_char(keys);
            if character.is_empty() || character.chars().count() > 1 {
                return Matched::Clear;
            }
            self.vim.input_state.selected_character = Some(character);
        }
        Matched::Full(best)
    }

    // ---------------------------------------------------------------- mappings

    /// `doKeyToKey(cm, keys, fromKey)`: `from` names the mapping (for the recursion check) and its
    /// `noremap` (`fromKey.noremap != false`).
    pub fn do_key_to_key(&mut self, keys: &str, from: Option<(&str, bool)>) {
        let noremap_before = self.g.noremap;
        let pushed = if let Some((name, noremap)) = from {
            if self.g.key_to_key_stack.iter().any(|k| k == name) {
                return;
            }
            self.g.key_to_key_stack.push(name.to_string());
            self.g.noremap = noremap;
            true
        } else {
            false
        };
        for key in split_keys(keys) {
            let was_insert = self.vim.insert_mode;
            if let Some(prompt) = self.vim.prompt.clone() {
                if !matches!(prompt.kind, PromptKind::ReplaceConfirm) {
                    self.send_key_to_prompt(&key);
                    continue;
                }
            }
            let result = self.handle_key(&key, "mapping");
            if !result && was_insert && self.vim.insert_mode {
                let mut text = key.clone();
                if key.starts_with('<') && key.len() > 1 {
                    let lower = key[1..key.len() - 1].to_lowercase();
                    let last = lower.rsplit('-').next().unwrap_or("").to_string();
                    match last.as_str() {
                        "lt" => text = "<".into(),
                        "space" => text = " ".into(),
                        "cr" => text = "\n".into(),
                        "bs" | "backspace" => {
                            self.send_cm_key("Backspace");
                            continue;
                        }
                        "del" | "delete" => {
                            self.send_cm_key("Delete");
                            continue;
                        }
                        "left" | "right" | "up" | "down" => {
                            self.send_cm_key(&last);
                            continue;
                        }
                        _ => {
                            // `key = key[0]` and the rest is read again.
                            self.replace_selection("<");
                            let rest = &key[1..];
                            self.do_key_to_key_insert_rest(rest);
                            continue;
                        }
                    }
                }
                self.replace_selection(&text);
            }
        }
        if pushed {
            self.g.key_to_key_stack.pop();
        }
        self.g.noremap = if self.g.key_to_key_stack.is_empty() { false } else { noremap_before };
    }

    fn do_key_to_key_insert_rest(&mut self, rest: &str) {
        for key in split_keys(rest) {
            let result = self.handle_key(&key, "mapping");
            if !result && self.vim.insert_mode {
                self.replace_selection(&key);
            }
        }
    }

    /// `sendCmKey`: Backspace, Delete and the arrows in insert mode.
    pub fn send_cm_key(&mut self, key: &str) {
        let head = self.doc.head();
        match key {
            "Backspace" => {
                if self.doc.something_selected() {
                    self.replace_selection("");
                } else {
                    let at = self.doc.index_from_pos(head);
                    if at > 0 {
                        let prev = self.doc.text()[..at].chars().next_back().map_or(1, char::len_utf8);
                        let from = self.doc.pos_from_index(at - prev);
                        self.replace_range("", from, head);
                    }
                }
            }
            "Delete" => {
                let at = self.doc.index_from_pos(head);
                if at < self.doc.len() {
                    let next = self.doc.text()[at..].chars().next().map_or(1, char::len_utf8);
                    let to = self.doc.pos_from_index(at + next);
                    self.replace_range("", head, to);
                }
            }
            "left" | "Left" => {
                let at = self.doc.index_from_pos(head);
                let prev = self.doc.text()[..at].chars().next_back().map_or(0, char::len_utf8);
                let pos = self.doc.pos_from_index(at - prev);
                self.set_cursor(pos);
            }
            "right" | "Right" => {
                let at = self.doc.index_from_pos(head);
                let next = self.doc.text()[at..].chars().next().map_or(0, char::len_utf8);
                let pos = self.doc.pos_from_index(at + next);
                self.set_cursor(pos);
            }
            "up" | "Up" => {
                if head.line > 0 {
                    self.set_cursor(Pos::new(head.line - 1, head.ch));
                }
            }
            "down" | "Down" => {
                if head.line < self.last_line() {
                    self.set_cursor(Pos::new(head.line + 1, head.ch));
                }
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------- prompts

    /// `showPrompt` for a mapping: keys go to the prompt as typed.
    pub fn open_prompt(&mut self, prompt: Prompt) {
        self.vim.notification = None;
        self.vim.prompt = Some(prompt);
    }

    /// `sendKeyToPrompt`, also the path every key takes while a prompt is open.
    pub fn send_key_to_prompt(&mut self, key: &str) {
        let Some(mut prompt) = self.vim.prompt.clone() else { return };
        if let PromptKind::ReplaceConfirm = prompt.kind {
            super::ex::replace_confirm_key(self, key);
            return;
        }
        let mut key = key.to_string();
        if key.starts_with('<') && key.len() > 1 {
            let lower = key[1..key.len() - 1].to_lowercase();
            let last = lower.rsplit('-').next().unwrap_or("").to_string();
            let ctrl = lower.starts_with("c-");
            match (ctrl, last.as_str()) {
                (_, "lt") => key = "<".into(),
                (_, "space") => key = " ".into(),
                (_, "cr") => key = "\n".into(),
                (false, "esc") | (true, "c") | (true, "[") => {
                    self.prompt_cancel(&prompt);
                    return;
                }
                (false, "bs") => {
                    if prompt.value.is_empty() {
                        self.prompt_cancel(&prompt);
                        return;
                    }
                    prompt.value.pop();
                    self.vim.prompt = Some(prompt.clone());
                    self.prompt_changed(&prompt);
                    return;
                }
                (true, "u") => {
                    prompt.value.clear();
                    self.vim.prompt = Some(prompt.clone());
                    self.prompt_changed(&prompt);
                    return;
                }
                (false, "up") | (false, "down") => {
                    let up = last == "up";
                    let value = match prompt.kind {
                        PromptKind::Search { .. } => self.g.search_history.next_match(&prompt.value, up),
                        _ => self.g.ex_history.next_match(&prompt.value, up),
                    };
                    prompt.value = value;
                    self.vim.prompt = Some(prompt.clone());
                    self.prompt_changed(&prompt);
                    return;
                }
                _ => return,
            }
        }
        if key == "\n" {
            self.vim.prompt = None;
            self.prompt_submit(prompt);
            return;
        }
        prompt.value.push_str(&key);
        self.vim.prompt = Some(prompt.clone());
        match prompt.kind {
            PromptKind::Search { .. } => self.g.search_history.reset(),
            _ => self.g.ex_history.reset(),
        }
        self.prompt_changed(&prompt);
    }

    /// The prompt's `onKeyUp` → `onChange` (search) or the `:s` highlight.
    fn prompt_changed(&mut self, prompt: &Prompt) {
        match &prompt.kind {
            PromptKind::Search { .. } => match self.update_search_query(&prompt.value.clone(), true, true) {
                Ok(Some(q)) => self.vim.highlight = Some(q),
                _ => self.vim.highlight = None,
            },
            PromptKind::Ex => {
                if let Some(q) = super::ex::substitute_preview_query(self, &prompt.value) {
                    self.vim.highlight = Some(q);
                } else {
                    self.vim.highlight = None;
                }
            }
            PromptKind::ReplaceConfirm => {}
        }
    }

    fn prompt_cancel(&mut self, prompt: &Prompt) {
        self.vim.prompt = None;
        match &prompt.kind {
            PromptKind::Search { original_query, .. } => {
                self.g.search_history.push_input(&prompt.value);
                self.g.search_history.reset();
                if let Some(q) = original_query.clone() {
                    let _ = self.update_search_query(&q, false, false);
                }
                self.vim.highlight = None;
            }
            PromptKind::Ex => {
                self.g.ex_history.push_input(&prompt.value);
                self.g.ex_history.reset();
                self.vim.highlight = None;
            }
            PromptKind::ReplaceConfirm => {}
        }
        self.clear_input_state();
    }

    fn prompt_submit(&mut self, prompt: Prompt) {
        match prompt.kind {
            PromptKind::Search { to_jumplist, .. } => {
                let query = prompt.value.clone();
                self.handle_search_query(&query, true, true, to_jumplist);
                if self.g.macro_state.is_recording {
                    let name = self.g.macro_state.latest_register.clone();
                    self.g.registers.get_register(name.as_deref()).search_queries.push(query);
                }
            }
            PromptKind::Ex => {
                let input = prompt.value.clone();
                self.g.ex_history.push_input(&input);
                self.g.ex_history.reset();
                self.operation(|cm| {
                    cm.op.is_vim_op = true;
                    super::ex::process_command(cm, &input);
                });
                self.clear_input_state();
                self.vim.highlight = None;
            }
            PromptKind::ReplaceConfirm => {}
        }
    }

    /// `updateSearchQuery(cm, rawQuery, ignoreCase, smartCase)`.
    pub fn update_search_query(
        &mut self,
        raw: &str,
        ignore_case: bool,
        smart_case: bool,
    ) -> Result<Option<Query>, String> {
        if raw.is_empty() {
            return Ok(None);
        }
        self.g.registers.get_register(Some("/")).set_text(raw, false, false);
        let Some(query) = search::parse_query(raw, ignore_case, smart_case)? else { return Ok(None) };
        self.vim.highlight = Some(query.clone());
        if self.g.query.as_ref() != Some(&query) {
            self.g.query = Some(query.clone());
        }
        Ok(Some(query))
    }

    /// `handleQuery` of `processSearch`.
    pub fn handle_search_query(&mut self, query: &str, ignore_case: bool, smart_case: bool, to_jumplist: bool) {
        self.g.search_history.push_input(query);
        self.g.search_history.reset();
        if let Err(_) = self.update_search_query(query, ignore_case, smart_case) {
            self.show_confirm(format!("Invalid regex: {query}"), false);
            self.clear_input_state();
            return;
        }
        let mut args = MotionArgs { forward: true, to_jumplist, ..Default::default() };
        args.forward = true;
        let command = Command::motion("", "findNext", args);
        self.operation(|cm| {
            cm.op.is_vim_op = true;
            cm.process_motion(&command);
        });
    }

    // ---------------------------------------------------------------- processCommand

    pub fn process_command(&mut self, command: Command) {
        self.vim.input_state.repeat_override = command.repeat_override;
        match command.kind {
            CmdKind::Motion => self.process_motion(&command),
            CmdKind::Operator => self.process_operator(&command),
            CmdKind::OperatorMotion => self.process_operator_motion(&command),
            CmdKind::Action => self.process_action(&command),
            CmdKind::Search => self.process_search(&command),
            CmdKind::Ex => self.process_ex(),
            CmdKind::KeyToKey | CmdKind::Idle => {}
        }
    }

    pub fn process_motion(&mut self, command: &Command) {
        self.vim.input_state.motion = command.motion;
        self.vim.input_state.motion_args = Some(command.motion_args.clone().unwrap_or_default());
        self.eval_input();
    }

    fn process_operator(&mut self, command: &Command) {
        if let Some(current) = self.vim.input_state.operator {
            if Some(current) == command.operator {
                self.vim.input_state.motion = Some("expandToLine");
                self.vim.input_state.motion_args = Some(MotionArgs { linewise: true, repeat: 1, ..Default::default() });
                self.eval_input();
                return;
            }
            self.clear_input_state();
        }
        self.vim.input_state.operator = command.operator;
        self.vim.input_state.operator_args = command.operator_args.clone();
        if command.keys.chars().count() > 1 {
            self.vim.input_state.operator_shortcut = Some(command.keys.clone());
        }
        if command.exit_visual_block {
            self.vim.visual_block = false;
            self.update_cm_selection();
        }
        if self.vim.visual_mode {
            self.eval_input();
        }
    }

    fn process_operator_motion(&mut self, command: &Command) {
        let visual = self.vim.visual_mode;
        if visual && command.operator_motion_visual_line {
            self.vim.visual_line = true;
        }
        self.process_operator(command);
        if !visual {
            self.process_motion(command);
        }
    }

    pub fn process_action(&mut self, command: &Command) {
        let repeat = self.vim.input_state.get_repeat();
        let explicit = repeat != 0;
        let mut args = command.action_args.clone().unwrap_or(ActionArgs { repeat: 1, ..Default::default() });
        if let Some(c) = self.vim.input_state.selected_character.clone() {
            args.selected_character = Some(c);
        }
        if command.operator.is_some() {
            self.process_operator(command);
        }
        if command.motion.is_some() {
            self.process_motion(command);
        }
        if command.motion.is_some() || command.operator.is_some() {
            self.eval_input();
        }
        args.repeat = if repeat != 0 { repeat } else { 1 };
        args.repeat_is_explicit = explicit;
        args.register_name = self.vim.input_state.register_name.clone();
        let input_state = self.vim.input_state.clone();
        self.clear_input_state();
        self.vim.last_motion = None;
        if command.is_edit {
            self.record_last_edit(input_state, Some(command.clone()));
        }
        operators::action(self, command.action.unwrap_or(""), &mut args);
    }

    fn process_search(&mut self, command: &Command) {
        let args = command.search_args.expect("search args");
        self.g.is_reversed = !args.forward;
        let original = self.g.query.as_ref().map(|q| q.source.clone());
        match args.query_src {
            QuerySrc::Prompt => {
                if self.g.macro_state.is_playing {
                    let query = if self.g.macro_state.replay_search_queries.is_empty() {
                        String::new()
                    } else {
                        self.g.macro_state.replay_search_queries.remove(0)
                    };
                    self.handle_search_query(&query, true, false, args.to_jumplist);
                } else {
                    let prefix = if args.forward { "/" } else { "?" };
                    let desc =
                        if self.g.options.pcre { "(JavaScript regexp: set pcre)" } else { "(Vim regexp: set nopcre)" };
                    self.open_prompt(Prompt {
                        kind: PromptKind::Search {
                            forward: args.forward,
                            original_query: original,
                            to_jumplist: args.to_jumplist,
                        },
                        prefix: prefix.into(),
                        value: String::new(),
                        desc: Some(desc.into()),
                    });
                }
            }
            QuerySrc::WordUnderCursor => {
                let mut word =
                    super::text_objects::expand_word_under_cursor(self, false, false, false, true, false, None);
                let mut is_keyword = true;
                if word.is_none() {
                    word = super::text_objects::expand_word_under_cursor(self, false, false, false, false, false, None);
                    is_keyword = false;
                }
                let Some((start, end)) = word else {
                    self.show_confirm("No word under cursor", false);
                    self.clear_input_state();
                    return;
                };
                let line = self.line_chars(start.line);
                let text: String = line[start.ch.max(0) as usize..(end.ch as usize).min(line.len())].iter().collect();
                let query = if is_keyword && args.whole_word_only {
                    format!("\\b{text}\\b")
                } else {
                    search::escape_regex(&text)
                };
                self.vim.jump_list.cached_cursor = Some(self.doc.head());
                self.set_cursor(start);
                self.handle_search_query(&query, true, false, args.to_jumplist);
            }
        }
    }

    fn process_ex(&mut self) {
        let value = if self.vim.visual_mode { "'<,'>".to_string() } else { String::new() };
        self.open_prompt(Prompt { kind: PromptKind::Ex, prefix: ":".into(), value, desc: None });
    }

    /// `recordLastEdit`.
    pub fn record_last_edit(&mut self, input_state: InputState, action: Option<Command>) {
        if self.g.macro_state.is_playing {
            return;
        }
        self.vim.last_edit_input_state = Some(input_state);
        self.vim.last_edit_action_command = action;
        let last = &mut self.g.macro_state.last_insert_mode_changes;
        last.changes.clear();
        last.expect_cursor_activity_for_change = false;
        last.visual_block = if self.vim.visual_block { self.vim.sel_head.line - self.vim.sel_anchor.line } else { 0 };
    }

    // ---------------------------------------------------------------- evalInput

    /// `clipCursorToContent`.
    pub fn clip_cursor_to_content(&self, cur: Pos) -> Pos {
        let include_line_break = self.vim.insert_mode || self.vim.visual_mode;
        let line = cur.line.clamp(self.first_line(), self.last_line());
        let max_ch = self.line_len(line) - 1 + i64::from(include_line_break);
        let ch = cur.ch.max(0).min(max_ch.max(0));
        Pos::new(line, ch)
    }

    pub fn eval_input(&mut self) {
        let mut input = std::mem::take(&mut self.vim.input_state);
        let motion = input.motion;
        let mut motion_args = input.motion_args.take().unwrap_or(MotionArgs { repeat: 1, ..Default::default() });
        let operator = input.operator;
        let mut operator_args = input.operator_args.take().unwrap_or_default();
        let register_name = input.register_name.clone();
        let orig_head =
            if self.vim.visual_mode { self.clip_cursor_to_content(self.vim.sel_head) } else { self.doc.head() };
        let orig_anchor =
            if self.vim.visual_mode { self.clip_cursor_to_content(self.vim.sel_anchor) } else { self.doc.anchor() };
        let old_head = orig_head;
        let old_anchor = orig_anchor;
        let mut new_head: Option<Pos> = None;
        let mut new_anchor: Option<Pos> = None;
        let mut repeat = match input.repeat_override {
            Some(r) => r,
            None => input.get_repeat(),
        };
        if repeat > 0 && motion_args.explicit_repeat {
            motion_args.repeat_is_explicit = true;
        } else if motion_args.no_repeat || (!motion_args.explicit_repeat && repeat == 0) {
            repeat = 1;
            motion_args.repeat_is_explicit = false;
        }
        if let Some(c) = input.selected_character.clone() {
            motion_args.selected_character = Some(c.clone());
            operator_args.selected_character = Some(c);
        }
        motion_args.repeat = repeat;
        // The input state as `recordLastEdit` stored it (mutated by everything below, as the
        // shared object is in codemirror-vim).
        let record = operator.is_some();
        let snapshot = |input: &InputState, motion_args: &MotionArgs, operator_args: &OperatorArgs| {
            let mut s = input.clone();
            s.motion_args = Some(motion_args.clone());
            s.operator_args = Some(operator_args.clone());
            s
        };
        if record && !self.g.macro_state.is_playing {
            // `recordLastEdit` clears the insert-mode changes now.
            let last = &mut self.g.macro_state.last_insert_mode_changes;
            last.changes.clear();
            last.expect_cursor_activity_for_change = false;
            last.visual_block =
                if self.vim.visual_block { self.vim.sel_head.line - self.vim.sel_anchor.line } else { 0 };
            self.vim.last_edit_action_command = None;
            // `vim.lastEditInputState = inputState`: the operator reads it (`cw` keeps the space).
            self.vim.last_edit_input_state = Some(snapshot(&input, &motion_args, &operator_args));
        }
        self.clear_input_state();
        let finish = |cm: &mut Self, input: &InputState, motion_args: &MotionArgs, operator_args: &OperatorArgs| {
            if record {
                if !cm.g.macro_state.is_playing {
                    cm.vim.last_edit_input_state = Some(snapshot(input, motion_args, operator_args));
                } else if cm.vim.repeating {
                    let repeat_override = cm.vim.last_edit_input_state.as_ref().and_then(|s| s.repeat_override);
                    let mut s = snapshot(input, motion_args, operator_args);
                    s.repeat_override = repeat_override.or(s.repeat_override);
                    cm.vim.last_edit_input_state = Some(s);
                }
            }
        };
        if let Some(motion) = motion {
            let result = motions::motion(self, motion, orig_head, &mut motion_args, &input);
            self.vim.last_motion = Some(motion);
            let Some(result) = result else {
                finish(self, &input, &motion_args, &operator_args);
                return;
            };
            if motion_args.to_jumplist {
                let target = match result {
                    motions::MotionResult::Pos(p) => p,
                    motions::MotionResult::Range(_, h) => h,
                };
                if let Some(cached) = self.vim.jump_list.cached_cursor.take() {
                    self.record_jump_position(cached, target);
                } else {
                    self.record_jump_position(orig_head, target);
                }
            }
            match result {
                motions::MotionResult::Range(a, h) => {
                    new_anchor = Some(a);
                    new_head = Some(h);
                }
                motions::MotionResult::Pos(h) => new_head = Some(h),
            }
            let mut head = new_head.unwrap_or(orig_head);
            if self.vim.visual_mode {
                if !(self.vim.visual_block && head.ch >= INF) {
                    head = self.clip_cursor_to_content(head);
                }
                let anchor = new_anchor.map(|a| self.clip_cursor_to_content(a)).unwrap_or(old_anchor);
                new_anchor = Some(anchor);
                new_head = Some(head);
                self.vim.sel_anchor = anchor;
                self.vim.sel_head = head;
                self.update_cm_selection();
                self.update_mark("<", if is_before(anchor, head) { anchor } else { head });
                self.update_mark(">", if is_before(anchor, head) { head } else { anchor });
            } else if operator.is_none() {
                let head = self.clip_cursor_to_content(head);
                new_head = Some(head);
                self.set_cursor(head);
            } else {
                new_head = Some(head);
            }
        }
        if let Some(op) = operator {
            if let Some(last_sel) = operator_args.last_sel {
                new_anchor = Some(old_anchor);
                let line_offset = (last_sel.head.line - last_sel.anchor.line).abs();
                let ch_offset = (last_sel.head.ch - last_sel.anchor.ch).abs();
                let head = if last_sel.visual_line {
                    Pos::new(old_anchor.line + line_offset, old_anchor.ch)
                } else if last_sel.visual_block {
                    Pos::new(old_anchor.line + line_offset, old_anchor.ch + ch_offset)
                } else if last_sel.head.line == last_sel.anchor.line {
                    Pos::new(old_anchor.line, old_anchor.ch + ch_offset)
                } else {
                    Pos::new(old_anchor.line + line_offset, old_anchor.ch)
                };
                new_head = Some(head);
                self.vim.visual_mode = true;
                self.vim.visual_line = last_sel.visual_line;
                self.vim.visual_block = last_sel.visual_block;
                self.vim.sel_anchor = old_anchor;
                self.vim.sel_head = head;
                self.update_cm_selection();
            } else if self.vim.visual_mode {
                operator_args.last_sel = Some(LastSel {
                    anchor: self.vim.sel_anchor,
                    head: self.vim.sel_head,
                    visual_block: self.vim.visual_block,
                    visual_line: self.vim.visual_line,
                });
            }
            let linewise;
            let ranges: Vec<(Pos, Pos)>;
            let primary;
            if self.vim.visual_mode {
                let cur_start = pos_min(self.vim.sel_head, self.vim.sel_anchor);
                let cur_end = pos_max(self.vim.sel_head, self.vim.sel_anchor);
                linewise = self.vim.visual_line || operator_args.linewise;
                let mode = if self.vim.visual_block {
                    SelMode::Block
                } else if linewise {
                    SelMode::Line
                } else {
                    SelMode::Char
                };
                let (mut r, p) = self.make_cm_selection(cur_start, cur_end, mode, false);
                if linewise {
                    if mode == SelMode::Block {
                        for range in r.iter_mut() {
                            range.1.ch = self.line_len(range.1.line);
                        }
                    } else if mode == SelMode::Line {
                        r[0].1 = Pos::new(r[0].1.line + 1, 0);
                    }
                }
                ranges = r;
                primary = p;
            } else {
                let mut cur_start = new_anchor.unwrap_or(old_anchor);
                let mut cur_end = new_head.unwrap_or(old_head);
                if is_before(cur_end, cur_start) {
                    std::mem::swap(&mut cur_start, &mut cur_end);
                }
                linewise = motion_args.linewise || operator_args.linewise;
                if linewise {
                    cur_start.ch = 0;
                    cur_end.ch = 0;
                    cur_end.line += 1;
                } else if motion_args.forward {
                    self.clip_to_line(cur_start, &mut cur_end);
                }
                let exclusive = !motion_args.inclusive || linewise;
                let (r, p) = self.make_cm_selection(cur_start, cur_end, SelMode::Char, exclusive);
                ranges = r;
                primary = p;
            }
            self.set_selections(&ranges, primary);
            let ranges = self.doc_ranges_like(&ranges);
            self.vim.last_motion = None;
            operator_args.repeat = repeat;
            operator_args.register_name = register_name;
            operator_args.linewise = linewise;
            let move_to = operators::operator(self, op, &mut operator_args, &ranges, old_anchor, new_head);
            if self.vim.visual_mode {
                self.exit_visual_mode(Some(move_to.is_some()));
            }
            if let Some(p) = move_to {
                self.set_cursor(p);
            }
        }
        finish(self, &input, &motion_args, &operator_args);
    }

    /// The ranges an operator receives (`cmSel.ranges`), as positions; ranges past the end of the
    /// document stay as they were made (`ranges[0].head` of a linewise operation is the next line).
    fn doc_ranges_like(&self, ranges: &[(Pos, Pos)]) -> Vec<(Pos, Pos)> {
        ranges.to_vec()
    }

    /// `clipToLine`.
    fn clip_to_line(&self, cur_start: Pos, cur_end: &mut Pos) {
        let selection = self.doc.get_range(cur_start, *cur_end);
        // `/\n\s*$/`
        let trimmed = selection.trim_end_matches(|c: char| c.is_whitespace() && c != '\n');
        let ends_with_newline_ws = {
            let t = selection.trim_end_matches(char::is_whitespace);
            selection[t.len()..].contains('\n')
        };
        let _ = trimmed;
        if ends_with_newline_ws {
            let mut lines: Vec<&str> = selection.split('\n').collect();
            lines.pop();
            let mut line = lines.pop();
            while !lines.is_empty() && line.is_some_and(|l| !l.is_empty() && l.trim().is_empty()) {
                cur_end.line -= 1;
                cur_end.ch = 0;
                line = lines.pop();
            }
            if line.is_some_and(|l| !l.is_empty()) {
                cur_end.line -= 1;
                cur_end.ch = self.line_len(cur_end.line);
            } else {
                cur_end.ch = 0;
            }
        }
    }

    /// `makeCmSelection(cm, sel, mode, exclusive)`.
    pub fn make_cm_selection(
        &self,
        anchor_in: Pos,
        head_in: Pos,
        mode: SelMode,
        exclusive: bool,
    ) -> (Vec<(Pos, Pos)>, usize) {
        let mut head = head_in;
        let mut anchor = anchor_in;
        match mode {
            SelMode::Char => {
                let head_offset = if !exclusive && !is_before(head_in, anchor_in) { 1 } else { 0 };
                let anchor_offset = if is_before(head_in, anchor_in) { 1 } else { 0 };
                head = offset(head_in, 0, head_offset);
                anchor = offset(anchor_in, 0, anchor_offset);
                (vec![(anchor, head)], 0)
            }
            SelMode::Line => {
                if !is_before(head_in, anchor_in) {
                    anchor.ch = 0;
                    let last = self.last_line();
                    if head.line > last {
                        head.line = last;
                    }
                    head.ch = self.line_len(head.line);
                } else {
                    head.ch = 0;
                    anchor.ch = self.line_len(anchor.line);
                }
                (vec![(anchor, head)], 0)
            }
            SelMode::Block => {
                let top = anchor.line.min(head.line);
                let mut from_ch = anchor.ch;
                let bottom = anchor.line.max(head.line);
                let mut to_ch = head.ch;
                if from_ch < to_ch {
                    to_ch += 1;
                } else {
                    from_ch += 1;
                }
                let height = bottom - top + 1;
                let primary = if head.line == top { 0 } else { (height - 1) as usize };
                let ranges = (0..height).map(|i| (Pos::new(top + i, from_ch), Pos::new(top + i, to_ch))).collect();
                (ranges, primary)
            }
        }
    }

    /// `updateCmSelection(cm)`.
    pub fn update_cm_selection(&mut self) {
        let mode = if self.vim.visual_line {
            SelMode::Line
        } else if self.vim.visual_block {
            SelMode::Block
        } else {
            SelMode::Char
        };
        let (ranges, primary) = self.make_cm_selection(self.vim.sel_anchor, self.vim.sel_head, mode, false);
        self.set_selections(&ranges, primary);
    }

    /// `updateLastSelection`.
    pub fn update_last_selection(&mut self) {
        let anchor = self.vim.sel_anchor;
        let mut head = self.vim.sel_head;
        if let Some(text) = self.vim.last_pasted_text.take() {
            let at = self.doc.index_from_pos(anchor) + text.len();
            head = self.doc.pos_from_index(at);
        }
        if let Some(old) = self.vim.last_selection.take() {
            self.vim.bookmarks.clear(old.anchor_mark);
            self.vim.bookmarks.clear(old.head_mark);
        }
        let anchor_mark = self.set_bookmark(anchor, false);
        let head_mark = self.set_bookmark(head, false);
        self.vim.last_selection = Some(LastSelection {
            anchor_mark,
            head_mark,
            anchor,
            head,
            visual_mode: self.vim.visual_mode,
            visual_line: self.vim.visual_line,
            visual_block: self.vim.visual_block,
        });
    }

    /// `exitVisualMode(cm, moveHead)`: `None` is `undefined` (move).
    pub fn exit_visual_mode(&mut self, move_head: Option<bool>) {
        if move_head != Some(false) {
            let head = self.clip_cursor_to_content(self.vim.sel_head);
            self.set_cursor(head);
        }
        self.update_last_selection();
        self.vim.visual_mode = false;
        self.vim.visual_line = false;
        self.vim.visual_block = false;
        if !self.vim.insert_mode {
            self.signal_mode_change("normal", "");
        }
    }

    // ---------------------------------------------------------------- insert mode

    /// `exitInsertMode(cm, keepCursor)`.
    pub fn exit_insert_mode(&mut self, keep_cursor: bool) {
        let is_playing = self.g.macro_state.is_playing;
        if !is_playing {
            self.vim.change_handler = false;
            if let Some(id) = self.vim.insert_end.take() {
                self.vim.bookmarks.clear(id);
            }
        }
        if !is_playing {
            if let Some(n) = self.vim.insert_mode_repeat.filter(|&n| n > 1) {
                self.repeat_last_edit(n - 1, true);
                if let Some(s) = self.vim.last_edit_input_state.as_mut() {
                    s.repeat_override = Some(n);
                }
            }
        }
        self.vim.insert_mode_repeat = None;
        self.vim.insert_mode = false;
        if !keep_cursor {
            let cur = self.doc.head();
            let target = Pos::new(cur.line, cur.ch - 1);
            let at = self.doc.index_from_pos(target);
            let _ = at;
            self.set_cursor(Pos::new(cur.line, (cur.ch - 1).max(0)));
        }
        self.vim.overwrite = false;
        let joined = self.g.macro_state.last_insert_mode_changes.joined();
        self.g.registers.get_register(Some(".")).set_text(&joined, false, false);
        self.signal_mode_change("normal", "");
        if self.g.macro_state.is_recording && !self.g.macro_state.is_playing {
            let changes = self.g.macro_state.last_insert_mode_changes.changes.clone();
            let name = self.g.macro_state.latest_register.clone();
            self.g.registers.get_register(name.as_deref()).insert_mode_changes.push(changes);
        }
    }

    /// The end of `<C-o>`'s one normal-mode command (`oneNormalCommand`'s `vim-command-done`
    /// handler).
    fn after_one_normal_command(&mut self) {
        if self.vim.visual_mode {
            return;
        }
        self.vim.one_normal_pending = false;
        if self.vim.insert_mode_return {
            self.vim.insert_mode_return = false;
            if !self.vim.insert_mode {
                let mut args = ActionArgs { repeat: 1, ..Default::default() };
                operators::action(self, "enterInsertMode", &mut args);
            }
        }
    }

    /// `repeatLastEdit(cm, vim, repeat, repeatForInsert)`.
    pub fn repeat_last_edit(&mut self, repeat: i64, repeat_for_insert: bool) {
        self.g.macro_state.is_playing = true;
        let last_action = self.vim.last_edit_action_command.clone();
        let cached = std::mem::take(&mut self.vim.input_state);
        let was_repeating = self.vim.repeating;
        self.vim.repeating = true;
        let repeat_command = |cm: &mut Self| {
            cm.vim.input_state = cm.vim.last_edit_input_state.clone().unwrap_or_default();
            if let Some(action) = last_action.clone() {
                cm.process_action(&action);
            } else {
                cm.eval_input();
            }
        };
        let repeat_insert = |cm: &mut Self, repeat: i64| {
            if !cm.g.macro_state.last_insert_mode_changes.changes.is_empty() {
                let repeat = if cm.vim.last_edit_action_command.is_none() { 1 } else { repeat };
                let changes = cm.g.macro_state.last_insert_mode_changes.changes.clone();
                cm.repeat_insert_mode_changes(&changes, repeat);
            }
        };
        if last_action.as_ref().is_some_and(|a| a.interlace_insert_repeat) {
            for _ in 0..repeat {
                repeat_command(self);
                repeat_insert(self, 1);
            }
        } else {
            if !repeat_for_insert {
                repeat_command(self);
            }
            repeat_insert(self, repeat);
        }
        self.vim.input_state = cached;
        self.vim.repeating = was_repeating;
        if self.vim.insert_mode && !repeat_for_insert {
            self.exit_insert_mode(false);
        }
        self.g.macro_state.is_playing = false;
    }

    /// `repeatInsertModeChanges(cm, changes, repeat)`.
    pub fn repeat_insert_mode_changes(&mut self, changes: &[InsertChange], repeat: i64) {
        let head = self.doc.head();
        let visual_block = self.g.macro_state.last_insert_mode_changes.visual_block;
        let mut repeat = repeat;
        if visual_block != 0 {
            operators::select_for_insert(self, head, visual_block + 1);
            repeat = self.doc.selection().ranges.len() as i64;
            self.set_cursor(head);
        }
        for i in 0..repeat {
            if visual_block != 0 {
                self.set_cursor(offset(head, i, 0));
            }
            for change in changes {
                match change {
                    InsertChange::Key(name) => self.send_cm_key(name),
                    InsertChange::Text(s) => self.replace_selection(s),
                    InsertChange::Overwrite(s) => {
                        let start = self.doc.head();
                        let end = offset(start, 0, s.chars().count() as i64);
                        self.replace_range(s, start, end);
                        self.set_cursor(end);
                    }
                    InsertChange::Offset(s, off) => {
                        let start = self.doc.head();
                        let end = offset(start, 0, s.chars().count() as i64 - off);
                        self.replace_range(s, start, start);
                        self.set_cursor(end);
                    }
                }
            }
        }
        if visual_block != 0 {
            self.set_cursor(offset(head, 0, 1));
        }
    }
}

/// How `makeCmSelection` shapes a visual selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelMode {
    Char,
    Line,
    Block,
}

/// `/<A-.>/`.
fn is_alt_char(key: &str) -> bool {
    key.starts_with("<A-") && key.ends_with('>') && key.chars().count() == 5
}

fn is_user_mapping(g: &VimGlobal, command: &Command) -> bool {
    let user = g.keymap.len() - g.default_keymap_len;
    g.keymap[..user].iter().any(|c| c == command)
}

/// The key names in a mapping (`/<(?:[CSMA]-)*\w+>|./gi`).
pub fn split_keys(keys: &str) -> Vec<String> {
    let chars: Vec<char> = keys.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '<' {
            let mut j = i + 1;
            while j + 1 < chars.len() && "CSMAcsma".contains(chars[j]) && chars[j + 1] == '-' {
                j += 2;
            }
            let word_start = j;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if j > word_start && j < chars.len() && chars[j] == '>' {
                out.push(chars[i..=j].iter().collect());
                i = j + 1;
                continue;
            }
            // `<C-[>` and friends: one punctuation key.
            if j == word_start && j + 1 < chars.len() && chars[j + 1] == '>' && word_start > i + 1 {
                out.push(chars[i..=j + 1].iter().collect());
                i = j + 2;
                continue;
            }
        }
        out.push(chars[i].to_string());
        i += 1;
    }
    out
}

/// The single change between two texts (common prefix and suffix).
pub fn changes_between(old: &str, new: &str) -> Vec<Change> {
    if old == new {
        return Vec::new();
    }
    let prefix = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
    let mut prefix = prefix;
    while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let max_suffix = old.len().min(new.len()) - prefix;
    let mut suffix = old.bytes().rev().zip(new.bytes().rev()).take(max_suffix).take_while(|(a, b)| a == b).count();
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    vec![Change { from: prefix, to: old.len() - suffix, text: new[prefix..new.len() - suffix].to_string() }]
}

/// [`changes_between`] aligns a pure insertion or deletion as far right as it can; slides it left,
/// one character at a time, while it starts after `caret` and the text allows it (the same edit).
fn slide_toward(old: &str, mut change: Change, caret: usize) -> Change {
    let insertion = change.from == change.to && !change.text.is_empty();
    let deletion = change.from < change.to && change.text.is_empty();
    while (insertion || deletion) && change.from > caret {
        let Some(prev) = old[..change.from].chars().next_back() else { break };
        let last = if insertion { change.text.chars().next_back() } else { old[..change.to].chars().next_back() };
        if last != Some(prev) {
            break;
        }
        let width = prev.len_utf8();
        if insertion {
            change.text = format!("{prev}{}", &change.text[..change.text.len() - width]);
            change.from -= width;
            change.to -= width;
        } else {
            change.from -= width;
            change.to -= width;
        }
    }
    change
}

fn map_sel(r: crate::editor::commands::Sel, changes: &[Change]) -> crate::editor::commands::Sel {
    use super::doc::map_pos;
    use crate::editor::commands::Sel;
    if r.is_empty() {
        return Sel::cursor(map_pos(changes, r.head, -1, false).unwrap_or(0));
    }
    let from = map_pos(changes, r.from(), 1, false).unwrap_or(0);
    let to = map_pos(changes, r.to(), -1, false).unwrap_or(0);
    if r.is_inverted() {
        Sel::new(to.max(from), from.min(to))
    } else {
        Sel::new(from.min(to), to.max(from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_split_like_the_mapping_regex() {
        assert_eq!(split_keys("j^"), vec!["j", "^"]);
        assert_eq!(split_keys("<C-b>x"), vec!["<C-b>", "x"]);
        assert_eq!(split_keys("<Esc>"), vec!["<Esc>"]);
        assert_eq!(split_keys("VdO"), vec!["V", "d", "O"]);
        assert_eq!(split_keys("<C-[>"), vec!["<C-[>"]);
    }

    #[test]
    fn command_match_with_character_suffix() {
        assert_eq!(command_match("f", "f<character>"), Some(MatchKind::Partial));
        assert_eq!(command_match("fz", "f<character>"), Some(MatchKind::Full));
        assert_eq!(command_match("g", "gg"), Some(MatchKind::Partial));
        assert_eq!(command_match("x", "gg"), None);
        assert_eq!(command_match("<C-r>", "<C-r><register>"), Some(MatchKind::Partial));
    }

    #[test]
    fn last_char_reads_named_keys() {
        assert_eq!(last_char("fz"), "z");
        assert_eq!(last_char("r<CR>"), "\n");
        assert_eq!(last_char("r<Space>"), " ");
        assert_eq!(last_char("r<Esc>"), "");
    }

    #[test]
    fn single_change_between_texts() {
        assert_eq!(changes_between("abcd", "abXd"), vec![Change { from: 2, to: 3, text: "X".into() }]);
        assert_eq!(changes_between("aa", "aaa"), vec![Change { from: 2, to: 2, text: "a".into() }]);
    }
}
