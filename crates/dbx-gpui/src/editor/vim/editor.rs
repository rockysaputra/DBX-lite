//! Vim mode in [`SqlEditor`]: the keystroke interceptor that hands every key to the engine before
//! any binding (codemirror-vim runs at `Prec.highest`, QE:2509), the host the engine edits
//! through, the bookkeeping of edits the editor made itself, and the status line.
//!
//! - Keys vim takes stop there; keys it leaves (typing in insert mode, `Mod+…` shortcuts, Escape in
//!   normal mode) go on to the popups, DBX's bindings and gpui-base, as in Tauri.
//! - What one key changed is applied as one replacement (one undo step) and the selection list is
//!   set through the multi-cursor hook ([`SqlEditor::set_command_selection`]).
//! - `u` / `<C-r>` replay gpui-base's own history.

use std::ops::Range;
use std::time::Duration;

use gpui_kit::component::input::{
    EditorState, InputEditsEvent, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle,
};
use gpui_kit::{App, Context, Entity, Focusable as _, Keystroke, Task, Window};

use super::doc::{Change, Doc};
use super::{ScrollTo, TokenType, Vim, VimHost};
use crate::editor::commands::{Sel, Selection};
use crate::editor::SqlEditor;

/// `showConfirm`'s `duration: 15000`.
const NOTIFICATION_MS: u64 = 15_000;

/// One editor's vim mode and what the editor keeps for it.
pub struct EditorVim {
    pub vim: Vim,
    /// The text after vim's last edit: input events up to it are vim's own.
    ignore_until: Option<String>,
    /// The selection the editor last reported or set, to tell a click or an arrow key apart.
    known_selection: Option<(Range<usize>, bool)>,
    notification_timer: Option<Task<()>>,
    insert_timer: Option<Task<()>>,
    cursor_decoration: Option<RangeDecorationCollection>,
    search_decoration: Option<RangeDecorationCollection>,
    /// `:w` ran: `saveSql` is dispatched once the key is done.
    save_requested: bool,
}

impl EditorVim {
    fn new() -> Self {
        EditorVim {
            vim: Vim::new(),
            ignore_until: None,
            known_selection: None,
            notification_timer: None,
            insert_timer: None,
            cursor_decoration: None,
            search_decoration: None,
            save_requested: false,
        }
    }
}

/// `vimKeyFromEvent` for a GPUI keystroke. `None` leaves the key to the editor: modifier keys,
/// and `Cmd` chords (codemirror-vim names them `<M-…>` and has no command for them).
pub fn vim_key(ks: &Keystroke) -> Option<String> {
    let m = ks.modifiers;
    if m.platform || m.function && ks.key.chars().count() == 1 {
        return None;
    }
    let special = match ks.key.as_str() {
        "shift" | "control" | "alt" | "platform" | "function" | "capslock" | "fn" => return None,
        "enter" => Some("CR"),
        "backspace" => Some("BS"),
        "delete" => Some("Del"),
        "escape" => Some("Esc"),
        "insert" => Some("Ins"),
        "left" => Some("Left"),
        "right" => Some("Right"),
        "up" => Some("Up"),
        "down" => Some("Down"),
        "space" => Some("Space"),
        "tab" => Some("Tab"),
        "home" => Some("Home"),
        "end" => Some("End"),
        "pageup" => Some("PageUp"),
        "pagedown" => Some("PageDown"),
        _ => None,
    };
    let key: String = match special {
        Some(s) => s.to_string(),
        None if ks.key.chars().count() > 1 => {
            // F-keys and other named keys: `F1` … as `e.key` names them.
            let mut c = ks.key.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
        None => {
            if !m.control && !m.alt {
                ks.key_char.clone().filter(|c| c.chars().count() == 1).unwrap_or_else(|| {
                    if m.shift {
                        ks.key.to_uppercase()
                    } else {
                        ks.key.clone()
                    }
                })
            } else if m.shift {
                ks.key.to_uppercase()
            } else {
                ks.key.clone()
            }
        }
    };
    let mut name = String::new();
    if m.control {
        name.push_str("C-");
    }
    if m.alt {
        name.push_str("A-");
    }
    // On macOS Option types characters: a lone `A-` on a character key is dropped.
    if cfg!(target_os = "macos") && name == "A-" && key.chars().count() == 1 {
        let typed = ks.key_char.clone().filter(|c| c.chars().count() == 1);
        match typed {
            Some(c) if c.is_ascii() => return Some(c),
            _ => return Some(format!("<A-{key}>")),
        }
    }
    if (!name.is_empty() || key.chars().count() > 1) && m.shift && !(key.chars().count() == 1 && name.is_empty()) {
        name.push_str("S-");
    }
    name.push_str(&key);
    if name.chars().count() > 1 {
        name = format!("<{name}>");
    }
    Some(name)
}

/// The engine's host on a live editor: edits go to gpui-base as one replacement, undo replays its
/// history.
struct GpuiHost<'a> {
    input: Entity<EditorState>,
    window: &'a mut Window,
    cx: &'a mut App,
    /// The text the input holds now.
    base: String,
    read_only: bool,
    indent_unit: String,
    save: bool,
}

impl GpuiHost<'_> {
    /// Applies the document's text to the input (one replacement: one undo step).
    fn flush(&mut self, doc: &Doc) {
        if self.read_only || doc.text() == self.base {
            return;
        }
        let changes = super::dispatch::changes_between(&self.base, doc.text());
        if let Some(c) = changes.first() {
            let (from, to, text) = (c.from, c.to, c.text.clone());
            let window = &mut *self.window;
            self.input.update(self.cx, |input, cx| {
                input.set_selected_range(from..to, cx);
                input.replace(text, window, cx);
            });
        }
        self.base = doc.text().to_string();
    }

    fn history(&mut self, doc: &mut Doc, redo: bool) -> bool {
        self.flush(doc);
        let focus = self.input.read(self.cx).focus_handle(self.cx);
        if redo {
            focus.dispatch_action(&gpui_kit::component::input::Redo, self.window, self.cx);
        } else {
            focus.dispatch_action(&gpui_kit::component::input::Undo, self.window, self.cx);
        }
        let text = self.input.read(self.cx).text().to_string();
        let changed = text != self.base;
        doc.set_text(&text);
        self.base = text;
        changed
    }
}

impl VimHost for GpuiHost<'_> {
    fn undo(&mut self, doc: &mut Doc) -> bool {
        self.history(doc, false)
    }

    fn redo(&mut self, doc: &mut Doc) -> bool {
        self.history(doc, true)
    }

    fn save(&mut self) {
        self.save = true;
    }

    fn read_clipboard(&mut self) -> Option<String> {
        self.cx.read_from_clipboard().and_then(|item| item.text())
    }

    fn write_clipboard(&mut self, text: &str) {
        self.cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.to_string()));
    }

    fn visible_lines(&self, doc: &Doc) -> (i64, i64) {
        match self.input.read(self.cx).visible_row_range() {
            Some(rows) if !rows.is_empty() => {
                let last = doc.last_line();
                (rows.start.min(last as usize) as i64, (rows.end.saturating_sub(1) as i64).min(last))
            }
            _ => (0, doc.last_line()),
        }
    }

    fn page_lines(&self) -> i64 {
        self.input.read(self.cx).visible_row_range().map_or(30, |r| r.len().max(1) as i64)
    }

    fn half_page_lines(&self) -> i64 {
        (self.page_lines() / 2).max(1)
    }

    fn scroll_lines(&mut self, delta: i64) {
        let input = self.input.read(self.cx);
        let Some(line_height) = input.line_height() else { return };
        let offset = input.scroll_offset();
        let y = offset.y - line_height * delta as f32;
        let y = if y > gpui_kit::px(0.) { gpui_kit::px(0.) } else { y };
        self.input.update(self.cx, |input, cx| input.set_scroll_offset(gpui_kit::point(offset.x, y), cx));
    }

    fn scroll_to_line(&mut self, line: i64, to: ScrollTo) {
        let input = self.input.read(self.cx);
        let (Some(line_height), Some(rows)) = (input.line_height(), input.visible_row_range()) else { return };
        let visible = rows.len().max(1) as i64;
        let top = match to {
            ScrollTo::Top => line,
            ScrollTo::Center => line - visible / 2,
            ScrollTo::Bottom => line - visible + 1,
        }
        .max(0);
        let offset = input.scroll_offset();
        let y = -(line_height * top as f32);
        self.input.update(self.cx, |input, cx| input.set_scroll_offset(gpui_kit::point(offset.x, y), cx));
    }

    fn read_only(&self) -> bool {
        self.read_only
    }

    fn token_type_at(&self, doc: &Doc, offset: usize) -> TokenType {
        token_type_at(doc.text(), offset)
    }

    fn indent_unit(&self) -> String {
        self.indent_unit.clone()
    }
}

/// `getTokenTypeAt` on SQL text: inside a quoted string or a comment.
pub fn token_type_at(text: &str, offset: usize) -> TokenType {
    let bytes = text.as_bytes();
    let end = offset.min(bytes.len());
    let mut i = 0;
    while i < end {
        match bytes[i] {
            b'\'' | b'"' | b'`' => {
                let q = bytes[i];
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] != q {
                    j += 1;
                }
                if end <= j {
                    return TokenType::String;
                }
                i = j + 1;
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                let line_end = text[i..].find('\n').map_or(bytes.len(), |n| i + n);
                if end <= line_end {
                    return TokenType::Comment;
                }
                i = line_end;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let close = text[i + 2..].find("*/").map_or(bytes.len(), |n| i + 2 + n + 2);
                if end < close {
                    return TokenType::Comment;
                }
                i = close;
            }
            _ => i += 1,
        }
    }
    TokenType::None
}

impl SqlEditor {
    /// Vim mode is on (`vimModeEnabled`).
    pub fn vim_enabled(&self) -> bool {
        self.vim.is_some()
    }

    /// The engine (tests and the status line).
    pub fn vim_engine(&self) -> Option<&Vim> {
        self.vim.as_ref().map(|v| &v.vim)
    }

    /// Turns vim mode on or off (`vimModeComp.reconfigure`): leaving it drops its state.
    pub fn set_vim_enabled(&mut self, on: bool, cx: &mut Context<Self>) {
        if on == self.vim.is_some() {
            return;
        }
        if on {
            self.vim = Some(Box::new(EditorVim::new()));
        } else if let Some(v) = self.vim.take() {
            for c in [v.cursor_decoration, v.search_decoration].into_iter().flatten() {
                c.dispose(cx);
            }
        }
        cx.notify();
    }

    /// The keystroke interceptor: vim sees every key of a focused editor first.
    pub(crate) fn vim_intercept(&mut self, ks: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.vim.is_none() || !self.input.focus_handle(cx).is_focused(window) {
            return false;
        }
        // Escape and the arrows of an open completion popup / intention menu stay theirs only when
        // vim leaves them, as in CodeMirror.
        let Some(key) = vim_key(ks) else { return false };
        // The intention menu listens on the document and ignores `defaultPrevented` (QE:486-506,
        // 2198), so its keys win over vim's `<Up>` / `<Down>` / `<CR>` / `<Esc>` (C-4).
        if self.intention_menu.is_some() && matches!(key.as_str(), "<Up>" | "<Down>" | "<CR>" | "<Esc>") {
            return false;
        }
        // `<C-c>` with a selection off macOS copies, then leaves visual mode (`waitForCopy`).
        if key == "<C-c>" && !cfg!(target_os = "macos") && !self.selection(cx).is_empty() {
            let weak = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                let _ = weak.update(cx, |this, cx| this.vim_key("<Esc>", window, cx));
            });
            return false;
        }
        if key == "<C-[>" {
            // QE's own `Ctrl-[` binding (QE:2510): `Vim.exitInsertMode(cm, true)` in insert mode.
            if self.vim.as_ref().is_some_and(|v| v.vim.state.insert_mode) {
                return self.vim_run(window, cx, |vim, doc, host| vim.ctrl_bracket(doc, host));
            }
            return self.vim_key("<Esc>", window, cx);
        }
        self.vim_key(&key, window, cx)
    }

    /// One key through the engine; returns whether vim took it.
    pub fn vim_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let key = key.to_string();
        self.vim_run(window, cx, move |vim, doc, host| vim.handle_key(&key, doc, host))
    }

    /// Runs `f` on the engine with the editor's text and selection, then applies the result.
    fn vim_run(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Vim, &mut Doc, &mut dyn VimHost) -> bool,
    ) -> bool {
        if self.vim.is_none() {
            return false;
        }
        // External changes not reported yet are now part of the document.
        self.vim.as_mut().expect("vim").ignore_until = None;
        let text = self.text(cx);
        let selection = self.command_selection(cx);
        let was_insert = self.vim.as_ref().is_some_and(|v| v.vim.state.insert_mode);
        let mut doc = Doc::new(text.clone(), selection.clone());
        let read_only = self.read_only || !self.input.read(cx).is_editable();
        let indent_unit = self.completion.borrow().indent_unit.clone();
        let input = self.input.clone();
        let (handled, base, save) = {
            let app: &mut App = cx;
            let mut host = GpuiHost { input, window, cx: app, base: text.clone(), read_only, indent_unit, save: false };
            let vim = &mut self.vim.as_mut().expect("vim").vim;
            let handled = f(vim, &mut doc, &mut host);
            host.flush(&doc);
            (handled, host.base, host.save)
        };
        let _ = base;
        if !handled {
            return false;
        }
        let changed = doc.text() != text;
        if changed && !read_only {
            self.vim.as_mut().expect("vim").ignore_until = Some(doc.text().to_string());
        }
        if read_only && changed {
            // Read-only editors take no edits (`dispatchChange` returns early).
            return true;
        }
        if doc.selection() != &selection || changed {
            self.set_command_selection(doc.selection(), cx);
        }
        let now_insert = self.vim.as_ref().is_some_and(|v| v.vim.state.insert_mode);
        if was_insert && !now_insert {
            self.close_completion(cx);
        }
        self.vim_after_command(save, window, cx);
        true
    }

    /// Status message timer, the insert-mode key timeout, the highlights and `:w`.
    fn vim_after_command(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self.input.read(cx).selected_range();
        let reversed = self.input.read(cx).is_selection_reversed();
        let Some(v) = self.vim.as_mut() else { return };
        v.known_selection = Some((selection, reversed));
        if let Some(n) = v.vim.state.notification.as_ref().filter(|n| !n.long) {
            let generation = n.generation;
            v.notification_timer = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(NOTIFICATION_MS)).await;
                let _ = this.update(cx, |this, cx| {
                    if this.vim.as_mut().is_some_and(|v| v.vim.expire_notification(generation)) {
                        cx.notify();
                    }
                });
            }));
        }
        if v.vim.state.insert_mode && !v.vim.state.input_state.key_buffer.is_empty() {
            let timeout = super::global().borrow().options.insert_mode_esc_keys_timeout.max(0) as u64;
            let weak = cx.entity().downgrade();
            v.insert_timer = Some(cx.spawn_in(window, async move |_, cx| {
                cx.background_executor().timer(Duration::from_millis(timeout)).await;
                let _ = weak.update_in(cx, |this, window, cx| {
                    this.vim_run(window, cx, |vim, doc, host| {
                        vim.insert_keys_timeout(doc, host);
                        true
                    });
                });
            }));
        }
        if save || v.save_requested {
            v.save_requested = false;
            if let Some(action) = crate::shortcuts::action_for("saveSql") {
                window.dispatch_action(action, cx);
            }
        }
        self.vim_refresh_decorations(cx);
        cx.notify();
    }

    /// The block cursor of normal and visual mode, and the search matches of `/`, `*`, `:s`.
    fn vim_refresh_decorations(&mut self, cx: &mut Context<Self>) {
        let Some(v) = self.vim.as_ref() else { return };
        let state = &v.vim.state;
        let block = !state.insert_mode;
        let highlight = state.highlight.clone();
        let text = self.text(cx);
        let head = self.input.read(cx).cursor();
        let chrome = self.theme_cache.as_ref().map(|t| t.chrome);
        let caret = chrome.map_or(gpui_kit::hsla(0., 0., 0.5, 1.), |c| c.caret);
        let search_color = chrome.map_or(gpui_kit::hsla(0.16, 1., 0.5, 0.33), |c| c.search_match);
        let mut cursor = Vec::new();
        if block && head < text.len() {
            let next = text[head..].chars().next().map_or(0, char::len_utf8);
            if next > 0 && !text[head..].starts_with(['\n', '\r']) {
                cursor.push(
                    RangeDecoration::new(head..head + next)
                        .with_style(RangeDecorationStyle::Fill)
                        .with_color(caret.opacity(0.45)),
                );
            }
        }
        let mut matches = Vec::new();
        if let Some(q) = highlight {
            for m in q.regex().find_iter(&text).take(1000) {
                if m.start() < m.end() {
                    matches.push(
                        RangeDecoration::new(m.start()..m.end())
                            .with_style(RangeDecorationStyle::Fill)
                            .with_color(search_color),
                    );
                }
            }
        }
        let input = self.input.clone();
        let v = self.vim.as_mut().expect("vim");
        for (slot, decorations) in [(&mut v.cursor_decoration, cursor), (&mut v.search_decoration, matches)] {
            match slot {
                Some(c) => c.set(decorations, cx),
                None => {
                    *slot =
                        Some(input.update(cx, |input, cx| input.create_range_decorations_collection(decorations, cx)));
                }
            }
        }
    }

    /// The input changed its text: vim's own edits are skipped, others move the marks and are
    /// recorded for `.` while inserting (`onChange`).
    pub(crate) fn vim_input_edits(&mut self, event: &InputEditsEvent, cx: &mut Context<Self>) {
        let Some(v) = self.vim.as_mut() else { return };
        if let Some(expected) = v.ignore_until.as_ref() {
            if event
                .edits()
                .last()
                .is_some_and(|(_, rope)| rope.len() == expected.len() && rope.to_string() == *expected)
            {
                v.ignore_until = None;
            }
            return;
        }
        let changes: Vec<Change> = event
            .edits()
            .iter()
            .map(|(edit, rope)| Change {
                from: edit.start_byte,
                to: edit.old_end_byte,
                text: rope.slice(edit.start_byte..edit.new_end_byte).to_string(),
            })
            .collect();
        let text = self.text(cx);
        let selection = self.command_selection(cx);
        let mut doc = Doc::new(text, selection);
        let mut host = super::MemoryHost::default();
        let v = self.vim.as_mut().expect("vim");
        for c in &changes {
            v.vim.external_change(&mut doc, std::slice::from_ref(c), false, &mut host);
        }
        v.vim.external_selection(&mut doc, &mut host);
        let range = self.input.read(cx).selected_range();
        let reversed = self.input.read(cx).is_selection_reversed();
        let v = self.vim.as_mut().expect("vim");
        v.known_selection = Some((range, reversed));
        self.vim_refresh_decorations(cx);
    }

    /// The input notified: a selection moved by a click or a key vim left (`onCursorActivity`).
    pub(crate) fn vim_input_notified(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(v) = self.vim.as_ref() else { return };
        let range = self.input.read(cx).selected_range();
        let reversed = self.input.read(cx).is_selection_reversed();
        if v.known_selection.as_ref() == Some(&(range.clone(), reversed)) {
            return;
        }
        let was_visual = v.vim.state.visual_mode;
        self.vim_run(window, cx, |vim, doc, host| {
            vim.external_selection(doc, host);
            true
        });
        if let Some(v) = self.vim.as_mut() {
            v.known_selection = Some((range, reversed));
            if was_visual != v.vim.state.visual_mode {
                cx.notify();
            }
        }
    }

    /// A paste in normal mode starts insert mode after the cursor (`getOnPasteFn`).
    pub(crate) fn vim_before_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.vim.as_ref().is_some_and(|v| !v.vim.state.insert_mode && v.vim.state.prompt.is_none()) {
            self.vim_run(window, cx, |vim, doc, host| {
                vim.before_paste(doc, host);
                true
            });
        }
    }

    /// The selection as vim draws it after a key, for tests.
    pub fn vim_selection(&self, cx: &App) -> Selection {
        self.command_selection(cx)
    }

    /// The status line under the editor (`statusPanel`), when vim mode is on.
    pub(crate) fn render_vim_status(&self, cx: &App) -> Option<gpui_kit::AnyElement> {
        let v = self.vim.as_ref()?;
        let chrome = self.theme_cache.as_ref().map(|t| t.chrome);
        Some(super::status::render(&v.vim.status_line(), &self.look, chrome, cx))
    }
}

/// A selection given as `(anchor, head)` pairs (tests).
pub fn selection_from_pairs(pairs: &[(usize, usize)], main: usize) -> Selection {
    Selection::create(pairs.iter().map(|&(a, h)| Sel::new(a, h)).collect(), main)
}
