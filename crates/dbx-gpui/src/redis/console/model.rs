//! The console transcript and its input history (`RedisKeyBrowser.vue:195-208`, `:1916-1937`, `:2924-2950`). Pure.
//!
//! Vue keeps every entry and every output in full. Here an output is capped at [`OUTPUT_CHAR_CAP`] characters (a
//! marker line says how many were left out) and the transcript at [`ENTRY_CAP`] entries (the oldest drop): R3, a gap
//! row. `Debug` prints counts only (commands and outputs can hold key names and values).

use std::fmt;

use gpui_kit::SharedString;

pub const OUTPUT_CHAR_CAP: usize = 1_048_576;
pub const ENTRY_CAP: usize = 500;
/// `setTimeout(..., 1000)` of `appendCommandOutput`.
pub const TRANSIENT_MS: u64 = 1000;

#[derive(Clone, PartialEq)]
pub struct ConsoleEntry {
    pub id: u64,
    pub prompt: String,
    pub command: String,
    /// A `SharedString`: a render clones the entry, and a capped output is up to 1 MB.
    pub output: SharedString,
    pub error: bool,
}

impl fmt::Debug for ConsoleEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsoleEntry")
            .field("id", &self.id)
            .field("command_bytes", &self.command.len())
            .field("output_bytes", &self.output.len())
            .field("error", &self.error)
            .finish()
    }
}

/// An output past [`OUTPUT_CHAR_CAP`] characters keeps its first [`OUTPUT_CHAR_CAP`] and gains a final marker line.
/// Applied once, by the model when an output is stored (a text within the cap in bytes costs one length check; a
/// reply past it costs one counting scan).
pub fn cap_output(output: String) -> String {
    // A character is at least one byte: a text within the cap in bytes cannot exceed it in characters.
    if output.len() <= OUTPUT_CHAR_CAP {
        return output;
    }
    let Some((cut, _)) = output.char_indices().nth(OUTPUT_CHAR_CAP) else { return output };
    let omitted = output[cut..].chars().count();
    let mut capped = output;
    capped.truncate(cut);
    capped.push_str(&format!("\n... {omitted} characters omitted"));
    capped
}

pub struct ConsoleModel {
    entries: Vec<ConsoleEntry>,
    next_id: u64,
    /// `commandHistoryIndex`: the entry the Up and Down keys show, `None` for `-1`.
    recall: Option<usize>,
    db: u32,
}

impl fmt::Debug for ConsoleModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConsoleModel").field("entries", &self.entries.len()).field("db", &self.db).finish()
    }
}

impl ConsoleModel {
    pub fn new(db: u32) -> Self {
        ConsoleModel { entries: Vec::new(), next_id: 0, recall: None, db }
    }

    pub fn db(&self) -> u32 {
        self.db
    }

    pub fn set_db(&mut self, db: u32) {
        self.db = db;
    }

    /// `commandPrompt` (`RKB:425`).
    pub fn prompt(&self) -> String {
        format!("db{}>", self.db)
    }

    /// `appendCommandHistory`: a new entry at the end; returns its id.
    pub fn push_entry(&mut self, command: &str, output: &str, error: bool) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        let output = cap_output(output.to_string()).into();
        self.entries.push(ConsoleEntry { id, prompt: self.prompt(), command: command.to_string(), output, error });
        if self.entries.len() > ENTRY_CAP {
            let dropped = self.entries.len() - ENTRY_CAP;
            self.entries.drain(..dropped);
            self.recall = self.recall.and_then(|index| index.checked_sub(dropped));
        }
        id
    }

    /// `appendCommandOutput`: shown like an entry; the view removes it after [`TRANSIENT_MS`].
    pub fn push_transient(&mut self, command: &str, output: &str, error: bool) -> u64 {
        self.push_entry(command, output, error)
    }

    /// `updateCommandHistory`: the output and the error flag of entry `id` (a cleared or dropped entry is skipped).
    pub fn update_entry(&mut self, id: u64, output: String, error: bool) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.output = cap_output(output).into();
            entry.error = error;
        }
    }

    /// [`Self::update_entry`] for an output the caller already capped with [`cap_output`] (off the foreground): no
    /// scan here. Capping twice would count the marker line as output.
    pub fn update_entry_capped(&mut self, id: u64, output: SharedString, error: bool) {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) {
            entry.output = output;
            entry.error = error;
        }
    }

    pub fn remove_entry(&mut self, id: u64) {
        let Some(at) = self.entries.iter().position(|entry| entry.id == id) else { return };
        self.entries.remove(at);
        self.recall = match self.recall {
            Some(index) if index > at => Some(index - 1),
            Some(index) if index == at => None,
            other => other,
        };
    }

    /// `commandHistory.value = []` and the recall reset.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.recall = None;
    }

    pub fn entries(&self) -> &[ConsoleEntry] {
        &self.entries
    }

    /// `ArrowUp` (`RKB:2924-2937`): the first press shows the last entry's command, each further press one earlier,
    /// stopping at the first. Over every entry, blocked and transient ones included. `None`: nothing to show.
    pub fn recall_up(&mut self) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let index = match self.recall.filter(|index| *index < self.entries.len()) {
            None => self.entries.len() - 1,
            Some(index) => index.saturating_sub(1),
        };
        self.recall = Some(index);
        Some(self.entries[index].command.clone())
    }

    /// `ArrowDown` (`RKB:2938-2950`): nothing while not recalling; else the next command, and past the last the
    /// recall ends with an empty input (`Some("")`).
    pub fn recall_down(&mut self) -> Option<String> {
        let index = self.recall.filter(|index| *index < self.entries.len())?;
        if index + 1 < self.entries.len() {
            self.recall = Some(index + 1);
            Some(self.entries[index + 1].command.clone())
        } else {
            self.recall = None;
            Some(String::new())
        }
    }

    /// `commandHistoryIndex = -1`.
    pub fn reset_recall(&mut self) {
        self.recall = None;
    }
}
