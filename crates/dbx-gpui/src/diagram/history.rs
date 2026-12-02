//! history: P4.5 Task 6 (undo and redo). The two stacks of `graph-store.ts:55-80`, capped at 50.

use std::collections::BTreeMap;

use super::model::{DiagramLayer, DiagramPosition};

/// `maxHistorySize` (`graph-store.ts`).
pub const MAX_HISTORY: usize = 50;

/// What one undo step restores. P4.6 adds the draft tables, relationships and match rows.
#[derive(Clone, Debug, PartialEq)]
pub struct HistorySnapshot {
    pub positions: BTreeMap<String, DiagramPosition>,
    pub layers: Vec<DiagramLayer>,
}

#[derive(Clone, Debug, Default)]
pub struct DiagramHistory {
    undo: Vec<HistorySnapshot>,
    redo: Vec<HistorySnapshot>,
}

impl DiagramHistory {
    /// `pushHistory`: appends, drops the oldest past the cap, clears the redo stack.
    pub fn push(&mut self, snapshot: HistorySnapshot) {
        self.undo.push(snapshot);
        if self.undo.len() > MAX_HISTORY {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// `undo(current)`: `current` goes to the redo stack, the latest snapshot is returned.
    pub fn undo(&mut self, current: HistorySnapshot) -> Option<HistorySnapshot> {
        let previous = self.undo.pop()?;
        self.redo.push(current);
        Some(previous)
    }

    /// `redo(current)`: `current` goes back to the undo stack, the latest redo snapshot is returned.
    pub fn redo(&mut self, current: HistorySnapshot) -> Option<HistorySnapshot> {
        let next = self.redo.pop()?;
        self.undo.push(current);
        Some(next)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }
}
