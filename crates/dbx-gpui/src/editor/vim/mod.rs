//! Vim mode: a port of `@replit/codemirror-vim` 6.3.0 (`vim({ status: true })`, QE:2502-2535).
//!
//! The engine ([`Vim`]) runs codemirror-vim's key handling on a [`Doc`] (text and selection) and a
//! [`VimHost`] (undo, clipboard, scrolling, saving). The editor ([`editor`]) feeds it every key
//! before any DBX binding while `vimModeEnabled` is on, applies what it changed as one undo step,
//! and draws the status line ([`status`]).
//!
//! Registers, the search query, the last `f`/`t` search, macros, ex history, options and `:map`
//! mappings are shared by every editor, as codemirror-vim's module state is. Marks, the jump list
//! and the mode belong to one editor.

pub mod dispatch;
pub mod doc;
pub mod editor;
pub mod ex;
pub mod motions;
pub mod operators;
pub mod search;
pub mod state;
pub mod status;
pub mod text_objects;

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

pub use dispatch::Cm;
pub use doc::{Doc, Pos};
pub use state::{VimGlobal, VimState};
pub use status::StatusLine;

use crate::editor::commands::{Edit, Selection};

/// The syntax around an offset (`getTokenTypeAt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenType {
    None,
    String,
    Comment,
}

/// Where `zz`, `zt`, `zb` put the cursor line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollTo {
    Top,
    Center,
    Bottom,
}

/// What the engine needs from the editor beyond the document.
pub trait VimHost {
    /// `CodeMirror.commands.undo`: replaces the document with the undone text. `false` when there
    /// is nothing to undo.
    fn undo(&mut self, doc: &mut Doc) -> bool;
    fn redo(&mut self, doc: &mut Doc) -> bool;
    /// `:w` (QE's `dbx-vim-save` → `saveSql`).
    fn save(&mut self) {}
    /// The `"+` register reads the system clipboard.
    fn read_clipboard(&mut self) -> Option<String> {
        None
    }
    fn write_clipboard(&mut self, _text: &str) {}
    /// The first and last line on screen (`getUserVisibleLines`).
    fn visible_lines(&self, doc: &Doc) -> (i64, i64) {
        (0, doc.last_line())
    }
    /// Lines in a page (`<C-f>`, `<C-b>`).
    fn page_lines(&self) -> i64 {
        30
    }
    /// Lines in half a page (`<C-d>`, `<C-u>` without a count).
    fn half_page_lines(&self) -> i64 {
        15
    }
    fn scroll_lines(&mut self, _delta: i64) {}
    fn scroll_to_line(&mut self, _line: i64, _to: ScrollTo) {}
    fn read_only(&self) -> bool {
        false
    }
    fn token_type_at(&self, _doc: &Doc, _offset: usize) -> TokenType {
        TokenType::None
    }
    /// `tabSize` (CodeMirror's default 4).
    fn tab_size(&self) -> i64 {
        4
    }
    /// `indentUnit` (CodeMirror's default two spaces).
    fn indent_unit(&self) -> String {
        "  ".into()
    }
}

thread_local! {
    static GLOBAL: Rc<RefCell<VimGlobal>> = Rc::new(RefCell::new(VimGlobal::default()));
}

/// The state shared by every editor on this thread.
pub fn global() -> Rc<RefCell<VimGlobal>> {
    GLOBAL.with(Rc::clone)
}

/// `Vim.resetVimGlobalState_()`.
pub fn reset_global() {
    global().borrow_mut().reset();
}

/// One editor's vim mode.
#[derive(Debug, Clone, Default)]
pub struct Vim {
    pub state: VimState,
}

/// The brief's single-call result (see [`Vim::key`]).
#[derive(Debug, Clone, PartialEq)]
pub enum VimOutcome {
    /// The key was taken: the edits (in the coordinates of the text given) and the new selection.
    Handled(Vec<Edit>, Option<Range<usize>>),
    /// The editor handles the key.
    PassThrough,
    /// `:` opened the command line (its text so far).
    Ex(String),
}

impl Vim {
    pub fn new() -> Self {
        Self::default()
    }

    fn with_cm<R>(&mut self, doc: &mut Doc, host: &mut dyn VimHost, f: impl FnOnce(&mut Cm) -> R) -> R {
        let g = global();
        let mut g = g.borrow_mut();
        let mut cm = Cm::new(doc, &mut self.state, &mut g, host);
        f(&mut cm)
    }

    /// A key in codemirror-vim notation (`"j"`, `"<Esc>"`, `"<C-v>"`). Returns whether vim took
    /// it; when it did not, the editor handles it (typing in insert mode, global shortcuts).
    pub fn handle_key(&mut self, key: &str, doc: &mut Doc, host: &mut dyn VimHost) -> bool {
        self.with_cm(doc, host, |cm| {
            if cm.vim.prompt.is_some() {
                cm.send_key_to_prompt(key);
                return true;
            }
            cm.plugin_handle_key(key)
        })
    }

    /// Text the editor changed by itself (typing in insert mode, paste, the toolbar): marks follow
    /// it and insert-mode typing is recorded for `.` (`onChange`, `onCursorActivity`).
    pub fn external_change(
        &mut self,
        doc: &mut Doc,
        changes: &[doc::Change],
        selection_set: bool,
        host: &mut dyn VimHost,
    ) {
        self.with_cm(doc, host, |cm| {
            cm.vim.bookmarks.map(changes);
            if cm.vim.change_handler {
                let texts: Vec<String> =
                    changes.iter().map(|c| c.text.replace("\r\n", "\n").replace('\r', "\n")).collect();
                cm.on_change(&texts);
            }
            if selection_set {
                cm.op.is_vim_op = false;
                cm.external_cursor_activity();
            }
        });
    }

    /// The selection moved without a text change (a click, an arrow key in insert mode).
    pub fn external_selection(&mut self, doc: &mut Doc, host: &mut dyn VimHost) {
        self.with_cm(doc, host, |cm| cm.external_cursor_activity());
    }

    /// `<C-[>` in insert mode (QE:2510): `Vim.exitInsertMode(cm, true)`.
    pub fn ctrl_bracket(&mut self, doc: &mut Doc, host: &mut dyn VimHost) -> bool {
        if !self.state.insert_mode {
            return false;
        }
        self.with_cm(doc, host, |cm| {
            cm.operation(|cm| {
                cm.op.is_vim_op = true;
                cm.exit_insert_mode(true);
            })
        });
        true
    }

    /// The insert-mode key timeout ran out (`insertModeEscKeysTimeout`): a pending mapping such as
    /// `jk` is dropped.
    pub fn insert_keys_timeout(&mut self, doc: &mut Doc, host: &mut dyn VimHost) {
        if self.state.insert_mode && !self.state.input_state.key_buffer.is_empty() {
            self.with_cm(doc, host, |cm| cm.clear_input_state());
        }
    }

    /// A paste in normal mode starts insert mode after the cursor (`getOnPasteFn`).
    pub fn before_paste(&mut self, doc: &mut Doc, host: &mut dyn VimHost) {
        if self.state.insert_mode {
            return;
        }
        self.with_cm(doc, host, |cm| {
            let cur = cm.doc.head();
            cm.set_cursor(doc::offset(cur, 0, 1));
            let mut args = state::ActionArgs::default();
            operators::action(cm, "enterInsertMode", &mut args);
        });
    }

    /// Closes the status message `generation` (its 15 s are up).
    pub fn expire_notification(&mut self, generation: u64) -> bool {
        if self.state.notification.as_ref().is_some_and(|n| n.generation == generation && !n.long) {
            self.state.notification = None;
            return true;
        }
        false
    }

    /// The status line as the panel shows it.
    pub fn status_line(&self) -> StatusLine {
        let g = global();
        let g = g.borrow();
        status::status_line(&self.state, &g)
    }

    /// The panel's text (`.cm-vim-panel` `textContent`), as the fixture records it.
    pub fn status(&self) -> String {
        self.status_line().text()
    }

    /// `inputState.keyBuffer.join("")`.
    pub fn pending_keys(&self) -> String {
        self.state.input_state.key_buffer.concat()
    }

    /// The mode as the fixture names it.
    pub fn mode(&self) -> &'static str {
        let s = &self.state;
        if s.insert_mode {
            if s.overwrite {
                "replace"
            } else {
                "insert"
            }
        } else if s.visual_mode {
            if s.visual_block {
                "visual-block"
            } else if s.visual_line {
                "visual-line"
            } else {
                "visual"
            }
        } else {
            "normal"
        }
    }

    /// The brief's interface: one key on a text and a selection, with no undo history, clipboard
    /// or screen. Edits are reported as one replacement.
    pub fn key(&mut self, key: &str, text: &str, sel: Range<usize>) -> VimOutcome {
        let mut doc = Doc::new(text, Selection::single(sel.start, sel.end));
        let mut host = MemoryHost::default();
        let had_prompt = self.state.prompt.is_some();
        if !self.handle_key(key, &mut doc, &mut host) {
            return VimOutcome::PassThrough;
        }
        if let Some(p) = self.state.prompt.as_ref().filter(|p| p.prefix == ":") {
            if !had_prompt || key != "<CR>" {
                return VimOutcome::Ex(p.value.clone());
            }
        }
        let edits = dispatch::changes_between(text, doc.text())
            .into_iter()
            .map(|c| Edit::replace(c.from..c.to, c.text))
            .collect();
        let main = doc.selection().main_range();
        VimOutcome::Handled(edits, Some(main.from()..main.to()))
    }
}

impl Cm<'_> {
    /// `onCursorActivity` outside a vim operation.
    pub(crate) fn external_cursor_activity(&mut self) {
        self.op.is_vim_op = false;
        self.op_cursor_activity_now();
    }
}

/// An in-memory host: an undo history of whole-text snapshots (one entry per vim command or run of
/// typing), a clipboard and a count of `:w`.
#[derive(Debug, Clone, Default)]
pub struct MemoryHost {
    undo: Vec<String>,
    redo: Vec<String>,
    pub clipboard: Option<String>,
    pub saves: usize,
    pub read_only: bool,
    /// The last history entry is typing that more typing joins.
    typing: bool,
    /// An undo or redo ran since the last [`Self::record`]: its change is not a new step.
    replayed: bool,
}

impl MemoryHost {
    /// Records the text before a change: a new undo step, or the same one for consecutive typing.
    pub fn record(&mut self, before: &str, after: &str, typing: bool) {
        if std::mem::take(&mut self.replayed) {
            self.typing = false;
            return;
        }
        if before == after {
            self.typing = false;
            return;
        }
        if !(typing && self.typing) {
            self.undo.push(before.to_string());
        }
        self.redo.clear();
        self.typing = typing;
    }

    /// A selection change ends a run of typing.
    pub fn break_typing(&mut self) {
        self.typing = false;
    }
}

impl VimHost for MemoryHost {
    fn undo(&mut self, doc: &mut Doc) -> bool {
        let Some(text) = self.undo.pop() else { return false };
        self.redo.push(doc.text().to_string());
        self.typing = false;
        self.replayed = true;
        doc.set_text(&text);
        true
    }

    fn redo(&mut self, doc: &mut Doc) -> bool {
        let Some(text) = self.redo.pop() else { return false };
        self.undo.push(doc.text().to_string());
        self.typing = false;
        self.replayed = true;
        doc.set_text(&text);
        true
    }

    fn save(&mut self) {
        self.saves += 1;
    }

    fn read_clipboard(&mut self) -> Option<String> {
        self.clipboard.clone()
    }

    fn write_clipboard(&mut self, text: &str) {
        self.clipboard = Some(text.to_string());
    }

    fn read_only(&self) -> bool {
        self.read_only
    }
}

#[cfg(test)]
mod tests;
