//! The remembered cursor and scroll position of each saved SQL file: a port of
//! `lib/app/savedSqlEditorPosition.ts`. The list (newest first, at most 200) is stored as the
//! `saved_sql_editor_positions` app-state row (`Storage::{load,save}_saved_sql_editor_positions`).
//!
//! Offsets are byte offsets into the text (the editor's cursor unit here); Vue counts UTF-16 units.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_POSITIONS: usize = 200;
const ANCHOR_CONTEXT_CHARS: usize = 80;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    pub anchor: usize,
    pub head: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Viewport {
    pub scroll_top: f64,
    pub scroll_left: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Anchor {
    pub before: String,
    pub after: String,
    pub head: usize,
    pub doc_length: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditorPosition {
    pub saved_sql_id: String,
    pub selection: Selection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<Viewport>,
    pub anchor: Anchor,
    pub updated_at: i64,
}

/// What opening a file restores.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Restored {
    pub selection: Option<Selection>,
    pub viewport: Option<Viewport>,
}

fn clamp_to_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// `createSavedSqlEditorPosition` (`:150-165`).
pub fn create_position(
    saved_sql_id: &str,
    sql: &str,
    selection: Selection,
    viewport: Option<Viewport>,
    now_ms: i64,
) -> EditorPosition {
    let selection =
        Selection { anchor: clamp_to_boundary(sql, selection.anchor), head: clamp_to_boundary(sql, selection.head) };
    let head = selection.head;
    let before_start = clamp_to_boundary(sql, head.saturating_sub(ANCHOR_CONTEXT_CHARS));
    let after_end = clamp_to_boundary(sql, (head + ANCHOR_CONTEXT_CHARS).min(sql.len()));
    EditorPosition {
        saved_sql_id: saved_sql_id.to_string(),
        selection,
        viewport: viewport.map(|v| Viewport { scroll_top: v.scroll_top.max(0.), scroll_left: v.scroll_left.max(0.) }),
        anchor: Anchor {
            before: sql[before_start..head].to_string(),
            after: sql[head..after_end].to_string(),
            head,
            doc_length: sql.len(),
        },
        updated_at: now_ms,
    }
}

/// `findClosestOccurrence` (`:57-71`).
fn find_closest(text: &str, query: &str, target: usize) -> Option<usize> {
    if query.is_empty() {
        return None;
    }
    let mut best: Option<usize> = None;
    let mut best_distance = usize::MAX;
    let mut from = 0;
    while from <= text.len() {
        let Some(found) = text.get(from..).and_then(|rest| rest.find(query)) else { break };
        let index = from + found;
        let distance = index.abs_diff(target);
        if distance < best_distance {
            best = Some(index);
            best_distance = distance;
        }
        // The next start is the next character boundary after `index`.
        from = index + text[index..].chars().next().map_or(1, char::len_utf8);
    }
    best
}

/// `restoredHeadFromAnchor` (`:73-90`): where the caret was, found again by its surrounding text
/// when the file changed.
fn restored_head(position: &EditorPosition, sql: &str) -> usize {
    let target = clamp_to_boundary(sql, position.anchor.head);
    let (before, after) = (&position.anchor.before, &position.anchor.after);
    let combined = format!("{before}{after}");
    if !combined.is_empty() {
        if let Some(index) = find_closest(sql, &combined, target.saturating_sub(before.len())) {
            return clamp_to_boundary(sql, index + before.len());
        }
    }
    if let Some(index) = find_closest(sql, before, target.saturating_sub(before.len())) {
        return clamp_to_boundary(sql, index + before.len());
    }
    if let Some(index) = find_closest(sql, after, target) {
        return clamp_to_boundary(sql, index);
    }
    target
}

/// `restoreSavedSqlEditorPosition` (`:176-189`): the selection (moved with the text) and, when the
/// text is unchanged, the scroll offsets.
pub fn restore_position(positions: &[EditorPosition], saved_sql_id: &str, sql: &str) -> Restored {
    let Some(position) = positions.iter().find(|item| item.saved_sql_id == saved_sql_id) else {
        return Restored::default();
    };
    let head = restored_head(position, sql);
    let original = Selection {
        anchor: position.selection.anchor.min(position.anchor.doc_length),
        head: position.selection.head.min(position.anchor.doc_length),
    };
    let anchor_offset = original.anchor as i64 - original.head as i64;
    let can_reuse_viewport = sql.len() == position.anchor.doc_length && head == original.head;
    Restored {
        selection: Some(Selection {
            anchor: clamp_to_boundary(sql, (head as i64 + anchor_offset).max(0) as usize),
            head,
        }),
        viewport: if can_reuse_viewport { position.viewport } else { None },
    }
}

/// `saveSavedSqlEditorPosition` + `trimSavedPositions` (`:137-148`, `:191-193`): the newest first,
/// one per file, at most [`MAX_POSITIONS`].
pub fn remember(positions: &mut Vec<EditorPosition>, position: EditorPosition) {
    positions.retain(|item| item.saved_sql_id != position.saved_sql_id);
    positions.insert(0, position);
    trim(positions);
}

/// `forgetSavedSqlEditorPosition` (`:195-197`).
pub fn forget(positions: &mut Vec<EditorPosition>, saved_sql_id: &str) {
    positions.retain(|item| item.saved_sql_id != saved_sql_id);
}

fn trim(positions: &mut Vec<EditorPosition>) {
    positions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    positions.truncate(MAX_POSITIONS);
}

/// `normalizeSavedPositions` (`:104-120`): rows that do not fit the shape are dropped.
pub fn from_value(value: &Value) -> Vec<EditorPosition> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(|item| serde_json::from_value(item.clone()).ok()).collect())
        .unwrap_or_default()
}

pub fn to_value(positions: &[EditorPosition]) -> Value {
    serde_json::to_value(positions).unwrap_or(Value::Array(Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_follows_the_text_when_it_moves() {
        let sql = "select 1;\nselect 2;\nselect 3;";
        let position = create_position(
            "f",
            sql,
            Selection { anchor: 20, head: 25 },
            Some(Viewport { scroll_top: 5., scroll_left: 0. }),
            1,
        );
        let edited = format!("-- header\n{sql}");
        let restored = restore_position(&[position.clone()], "f", &edited);
        assert_eq!(restored.selection.map(|s| s.head), Some(25 + "-- header\n".len()));
        assert_eq!(restored.viewport, None, "the text changed, so the scroll offsets are not reused");
        let same = restore_position(&[position], "f", sql);
        assert_eq!(same.selection, Some(Selection { anchor: 20, head: 25 }));
        assert_eq!(same.viewport, Some(Viewport { scroll_top: 5., scroll_left: 0. }));
    }

    #[test]
    fn list_keeps_newest_first_one_per_file_and_200_at_most() {
        let mut list = Vec::new();
        for n in 0..210 {
            remember(&mut list, create_position(&format!("f{n}"), "x", Selection::default(), None, n));
        }
        assert_eq!(list.len(), MAX_POSITIONS);
        assert_eq!(list[0].saved_sql_id, "f209");
        remember(&mut list, create_position("f100", "x", Selection::default(), None, 1000));
        assert_eq!((list.len(), list[0].saved_sql_id.as_str()), (MAX_POSITIONS, "f100"));
        forget(&mut list, "f100");
        assert!(list.iter().all(|item| item.saved_sql_id != "f100"));
    }

    #[test]
    fn malformed_rows_are_dropped() {
        let value = serde_json::json!([{"savedSqlId": "a"}, 3, create_position("b", "abc", Selection { anchor: 1, head: 1 }, None, 1)]);
        assert_eq!(from_value(&value).len(), 1);
    }
}
