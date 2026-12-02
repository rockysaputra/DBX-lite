//! INSERT value hints in the editor: `lib/editor/codemirrorInsertValueHints.ts` (P2.8 Task 7b).
//!
//! The parser is [`crate::sql::insert_hints`]. This module owns when it runs and what is drawn:
//!
//! - **When.** An edit or a scroll re-parses 80 ms later (`INSERT_HINT_REPARSE_DELAY_MS`); until then
//!   the hints already shown follow the edit (`decorations.map(changes)`). The `showInsertValueHints`
//!   switch (the toolbar's button, the Settings page) and the database type gate it
//!   (`supportsInsertValueHints`).
//! - **Which text.** Only the statements around the visible rows and the caret are parsed, from
//!   bounded slices (`parseClausesNearView`); a small script is parsed whole.
//! - **Columns.** An INSERT with a column list needs nothing. Without one the table's columns come
//!   from the completion snapshot or, for a table the snapshot does not hold, from dbx-core on the
//!   runtime (`requestInsertValueHintTableColumns`, QE:2657). The answer lands only while the
//!   metadata source it was asked for is still the editor's (Ruling R4) and the hints refresh.
//! - **Drawing.** gpui-base has no inline widgets, so each hint is a chip painted over the editor at
//!   the value's position, right-aligned to it (see parity-gaps: "INSERT hints are an overlay").
//!   The chip follows `.cm-insert-value-hint`: 0.85em, `0 0.3em` padding, 3 px radius, weight 500,
//!   grey text on a translucent grey fill.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::connection::AppState;
use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::RopeExt;
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, Anchor, AnyElement, App, Context, EntityInputHandler, FontWeight,
    Subscription, Task, Window,
};
use serde_json::Value;

use super::snippet_session::Edit;
use super::SqlEditor;
use crate::query::executor::QueryTarget;
use crate::settings::editor::EditorSettingsView;
use crate::sql::completion::behavior_dialect;
use crate::sql::insert_hints::{
    build_insert_value_hints, dedupe_hints, insert_hint_cache_key, parse_clauses_near, snapshot_table_columns,
    sqlserver_writable, supports_insert_value_hints, InsertValuesClause,
};
use crate::sql::tokens::resolve_dialect_id;
use crate::workspace::metrics::{ds, ds_px};

/// `INSERT_HINT_REPARSE_DELAY_MS`.
pub const REPARSE_DELAY_MS: u64 = 80;
/// A script up to this size is parsed whole; a larger one only around the visible rows.
const WHOLE_DOCUMENT_BYTES: usize = 64 * 1024;
/// Hints drawn at most per frame.
const MAX_DRAWN: usize = 400;

/// What the editor loads table metadata from: the connection's state and the tab's target
/// (set by the query tab with the completion load).
#[derive(Clone)]
pub struct MetadataSource {
    pub state: Arc<AppState>,
    pub target: QueryTarget,
}

/// What the editor keeps for the hints.
#[derive(Default)]
pub(super) struct HintsState {
    /// `reparseTimer`'s identity: bumped by every schedule, a stale timer does nothing.
    generation: u64,
    task: Option<Task<()>>,
    /// Byte offset and column of every hint now shown, one per offset, sorted.
    hints: Vec<(usize, String)>,
    /// The text `hints` were last mapped for (`None` while there are none).
    snapshot: Option<String>,
    /// Columns loaded for tables without a column list (`cachedInsertValueHintColumnsByTable`).
    loaded: HashMap<String, Vec<String>>,
    pending: HashSet<String>,
    loads: Vec<Task<()>>,
    /// Bumped when the metadata source changes: older answers are dropped (R4).
    epoch: u64,
    enabled: bool,
    checked_rows: Option<Range<usize>>,
    /// The length of the text at the last notification.
    last_len: Option<usize>,
}

/// The subscription that follows the `showInsertValueHints` switch.
pub(super) fn subscriptions(cx: &mut Context<SqlEditor>) -> Vec<Subscription> {
    vec![cx.observe_global::<EditorSettingsView>(|this, cx| this.insert_hints_settings_changed(cx))]
}

fn setting_on(cx: &App) -> bool {
    cx.try_global::<EditorSettingsView>()
        .and_then(|view| view.get("showInsertValueHints"))
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

impl SqlEditor {
    fn hints_db_name(&self) -> Option<&'static str> {
        self.database_type.map(DatabaseType::as_str)
    }

    /// `isEnabled`: `showInsertValueHints && supportsInsertValueHints(databaseType)`.
    fn insert_hints_enabled(&self, cx: &App) -> bool {
        setting_on(cx) && supports_insert_value_hints(self.hints_db_name())
    }

    /// The hints now shown, `(byte offset, column)`.
    pub fn insert_value_hints(&self) -> &[(usize, String)] {
        &self.insert_hints.hints
    }

    /// Where table metadata is loaded from (the query tab sets it with the completion load). Columns
    /// loaded for the previous source are dropped.
    pub fn set_metadata_source(&mut self, source: MetadataSource, cx: &mut Context<Self>) {
        self.metadata = Some(source);
        self.clear_namespace_loads();
        self.insert_hints.epoch += 1;
        self.insert_hints.loaded.clear();
        self.insert_hints.pending.clear();
        self.insert_hints.loads.clear();
        self.schedule_insert_hints(REPARSE_DELAY_MS, cx);
    }

    /// The text changed: the hints shown follow the edit and a re-parse is queued.
    pub(super) fn insert_hints_text_changed(&mut self, cx: &mut Context<Self>) {
        if !self.insert_hints.hints.is_empty() {
            let new = self.input.read(cx).text().to_string();
            if let Some(old) = self.insert_hints.snapshot.take() {
                if let Some(edit) = Edit::between(&old, &new) {
                    map_hints(&mut self.insert_hints.hints, edit);
                }
            }
            self.insert_hints.snapshot = Some(new);
        }
        self.schedule_insert_hints(REPARSE_DELAY_MS, cx);
    }

    /// The input notified: another set of rows came into view.
    pub(super) fn insert_hints_input_notified(&mut self, cx: &mut Context<Self>) {
        let (rows, len) = {
            let input = self.input.read(cx);
            (input.visible_row_range(), input.text().len())
        };
        // `set_text` and undo emit no `Change`: a new length is an edit all the same.
        if self.insert_hints.last_len != Some(len) {
            self.insert_hints.last_len = Some(len);
            self.insert_hints_text_changed(cx);
            return;
        }
        if rows.is_some() && rows != self.insert_hints.checked_rows {
            self.insert_hints.checked_rows = rows;
            if len > WHOLE_DOCUMENT_BYTES {
                self.schedule_insert_hints(REPARSE_DELAY_MS, cx);
            }
        }
    }

    fn insert_hints_settings_changed(&mut self, cx: &mut Context<Self>) {
        let enabled = self.insert_hints_enabled(cx);
        if enabled != self.insert_hints.enabled {
            self.insert_hints.enabled = enabled;
            self.schedule_insert_hints(0, cx);
        }
    }

    /// `requestInsertValueHintsRefresh` after `delay_ms`; a newer schedule replaces this one.
    pub fn schedule_insert_hints(&mut self, delay_ms: u64, cx: &mut Context<Self>) {
        self.insert_hints.generation += 1;
        let generation = self.insert_hints.generation;
        self.insert_hints.enabled = self.insert_hints_enabled(cx);
        if !self.insert_hints.enabled {
            self.insert_hints.task = None;
            if !self.insert_hints.hints.is_empty() {
                self.insert_hints.hints.clear();
                self.insert_hints.snapshot = None;
                cx.notify();
            }
            return;
        }
        self.insert_hints.task = Some(cx.spawn(async move |this, cx| {
            if delay_ms > 0 {
                cx.background_executor().timer(Duration::from_millis(delay_ms)).await;
            }
            let _ = this.update(cx, |this, cx| this.compute_insert_hints(generation, cx));
        }));
    }

    /// The statements to read: the whole script when small, else the visible rows and the caret.
    fn insert_hint_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        let input = self.input.read(cx);
        let text = input.text();
        if text.len() <= WHOLE_DOCUMENT_BYTES {
            return vec![0..text.len()];
        }
        let mut ranges = Vec::new();
        if let Some(rows) = input.visible_row_range() {
            if text.lines_len() > 0 {
                let last = text.lines_len() - 1;
                let span = rows.end.saturating_sub(rows.start);
                let start = text.line_start_offset(rows.start.min(last));
                let end = text.line_end_offset((rows.end + span).min(last));
                ranges.push(start..end);
            }
        }
        let cursor = input.cursor();
        ranges.push(cursor..cursor);
        ranges
    }

    /// `getInsertValueHintTableColumns` (QE:2649).
    fn hint_table_columns(&self, table: &str, schema: Option<&str>, database: Option<&str>) -> Option<Vec<String>> {
        if let Some(found) = self.insert_hints.loaded.get(&insert_hint_cache_key(table, schema, database)) {
            return Some(found.clone());
        }
        // SQL Server reads only its own cache: it filters the columns positional VALUES cannot hit.
        if self.hints_db_name() == Some("sqlserver") {
            return None;
        }
        snapshot_table_columns(&self.completion.borrow().schema.0, table, schema, database)
    }

    fn compute_insert_hints(&mut self, generation: u64, cx: &mut Context<Self>) {
        if generation != self.insert_hints.generation {
            return;
        }
        if !self.insert_hints_enabled(cx) {
            self.insert_hints.hints.clear();
            self.insert_hints.snapshot = None;
            cx.notify();
            return;
        }
        let text = self.input.read(cx).text().to_string();
        let ranges = self.insert_hint_ranges(cx);
        let db = self.hints_db_name();
        let dialect = resolve_dialect_id(db, Some(behavior_dialect(db)));
        let clauses = parse_clauses_near(&text, &ranges, dialect);

        let hints = {
            let this = &*self;
            build_insert_value_hints(&clauses, &|table, schema, database| {
                this.hint_table_columns(table, schema, database)
            })
        };
        let missing: Vec<&InsertValuesClause> = clauses
            .iter()
            .filter(|clause| {
                clause.columns.is_none()
                    && self
                        .hint_table_columns(&clause.table, clause.schema.as_deref(), clause.database.as_deref())
                        .is_none()
            })
            .collect();
        for clause in missing {
            self.request_hint_columns(&clause.table, clause.schema.as_deref(), clause.database.as_deref(), cx);
        }

        let pairs: Vec<(usize, String)> = hints.into_iter().map(|hint| (hint.from, hint.column)).collect();
        self.insert_hints.hints = dedupe_hints(&pairs);
        self.insert_hints.snapshot = (!self.insert_hints.hints.is_empty()).then_some(text);
        cx.notify();
    }

    /// `insertHintMetadataTarget` + `requestInsertValueHintTableColumns` (QE:2641, 2657): one load per
    /// table, off the foreground thread.
    fn request_hint_columns(
        &mut self,
        table: &str,
        schema: Option<&str>,
        database: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.metadata.clone() else { return };
        let key = insert_hint_cache_key(table, schema, database);
        if self.insert_hints.loaded.contains_key(&key) || !self.insert_hints.pending.insert(key.clone()) {
            return;
        }
        let db = self.hints_db_name();
        let sqlserver = db == Some("sqlserver");
        // `completionMetadataTarget`: a `db.table` name on a database-qualified engine names the database.
        let (load_database, load_schema) = match (database, schema) {
            (Some(database), schema) => (database.to_string(), schema.map(str::to_string)),
            (None, Some(schema))
                if db.is_some_and(|db| {
                    !crate::sidebar::tables::is_schema_aware(db) && !crate::sidebar::tables::is_single_database(db)
                }) =>
            {
                (schema.to_string(), None)
            }
            (None, schema) => {
                (source.target.database.clone(), schema.map(str::to_string).or(source.target.schema.clone()))
            }
        };
        let table = table.to_string();
        let epoch = self.insert_hints.epoch;
        let task = cx.spawn(async move |this, cx| {
            let result = load_columns(source, load_database, load_schema, table, sqlserver).await;
            let _ = this.update(cx, |this, cx| this.hint_columns_loaded(epoch, key, result, cx));
        });
        self.insert_hints.loads.push(task);
    }

    fn hint_columns_loaded(
        &mut self,
        epoch: u64,
        key: String,
        result: Result<Vec<String>, String>,
        cx: &mut Context<Self>,
    ) {
        // R4: an answer for a metadata source the editor has left is dropped.
        if epoch != self.insert_hints.epoch {
            return;
        }
        self.insert_hints.pending.remove(&key);
        if let Ok(columns) = result {
            self.insert_hints.loaded.insert(key, columns);
            self.schedule_insert_hints(0, cx);
        }
    }

    /// The chips of the hints in view, right-aligned to their values.
    pub(super) fn render_insert_hints(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.insert_hints.hints.is_empty() || !self.insert_hints_enabled(cx) {
            return Vec::new();
        }
        let size = self.look.font_size;
        let dark = crate::theme::DbxTheme::get(cx).dark;
        let (text_color, fill) = if dark {
            (gpui_kit::rgba(0xb4b4b4e6), gpui_kit::rgba(0xb4b4b429))
        } else {
            (gpui_kit::rgba(0x787878f2), gpui_kit::rgba(0x7878782e))
        };
        let family = self.look.resolved_font_family(cx);
        let chip_size = size * 0.85;
        let chip_height = ds_px(chip_size * 1.2, window);
        let hints: Vec<(usize, String)> = self.insert_hints.hints.clone();
        let visible = {
            let input = self.input.read(cx);
            let text = input.text();
            input.visible_row_range().filter(|_| text.lines_len() > 0).map(|rows| {
                let last = text.lines_len() - 1;
                let span = rows.end.saturating_sub(rows.start);
                text.line_start_offset(rows.start.min(last))..text.line_end_offset((rows.end + span).min(last))
            })
        };
        let anchors: Vec<(gpui_kit::Bounds<gpui_kit::Pixels>, String)> = self.input.update(cx, |input, cx| {
            let Some(bounds) = input.text_bounds() else { return Vec::new() };
            let text_len = input.text().len();
            let mut out = Vec::new();
            for (offset, column) in hints.iter().filter(|(offset, _)| {
                *offset <= text_len && visible.as_ref().is_none_or(|range| range.contains(offset))
            }) {
                if out.len() >= MAX_DRAWN {
                    break;
                }
                let utf16 = input.text().offset_to_offset_utf16(*offset);
                if let Some(at) = input.bounds_for_range(utf16..utf16, bounds, window, cx) {
                    if bounds.contains(&at.origin) {
                        out.push((at, column.clone()));
                    }
                }
            }
            out
        });
        anchors
            .into_iter()
            .map(|(at, column)| {
                let y = at.top() + (at.size.height - chip_height) / 2.;
                let chip = div()
                    .debug_selector(|| "insert-value-hint".into())
                    .flex()
                    .items_center()
                    .px(ds(chip_size * 0.3))
                    .h(chip_height)
                    .rounded(ds(3.))
                    .bg(fill)
                    .text_color(text_color)
                    .font_family(family.clone())
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(ds(chip_size))
                    .line_height(ds(chip_size * 1.2))
                    .whitespace_nowrap()
                    .child(column);
                deferred(anchored().position(point(at.left(), y)).anchor(Anchor::TopRight).child(chip))
                    .with_priority(0)
                    .into_any_element()
            })
            .collect()
    }
}

/// `decorations.map(update.changes)`: a hint before the edit stays, one after it shifts, one inside
/// the replaced text goes.
fn map_hints(hints: &mut Vec<(usize, String)>, edit: Edit) {
    let delta = edit.new_len as isize - (edit.old_end - edit.start) as isize;
    hints.retain_mut(|(pos, _)| {
        if *pos < edit.start || (*pos == edit.start && edit.start == edit.old_end) {
            true
        } else if *pos >= edit.old_end {
            *pos = (*pos as isize + delta) as usize;
            true
        } else {
            false
        }
    });
}

/// The column names of one table: `getColumns` (or SQL Server's column metadata without the
/// identity, computed, hidden and generated-always columns), on the dbx-core runtime.
async fn load_columns(
    source: MetadataSource,
    database: String,
    schema: Option<String>,
    table: String,
    sqlserver: bool,
) -> Result<Vec<String>, String> {
    let runtime = crate::services::runtime()?;
    runtime
        .spawn(async move {
            let config = source
                .state
                .configs
                .read()
                .await
                .get(&source.target.connection_id)
                .cloned()
                .ok_or("The connection is not open")?;
            let mut query_schema =
                crate::sidebar::children::object_tree_query_schema(&config, &database, schema.as_deref());
            if sqlserver {
                if query_schema.is_empty() {
                    query_schema = "dbo".into();
                }
                let columns = dbx_core::schema::get_sqlserver_column_metadata_core(
                    &source.state,
                    &source.target.connection_id,
                    &database,
                    &query_schema,
                    &table,
                )
                .await?;
                return Ok(columns
                    .iter()
                    .filter(|c| sqlserver_writable(c.is_identity, c.is_computed, c.is_hidden, c.generated_always_type))
                    .map(|c| c.column.name.clone())
                    .collect());
            }
            let columns = dbx_core::schema::get_columns_core(
                &source.state,
                &source.target.connection_id,
                &database,
                &query_schema,
                &table,
            )
            .await?;
            Ok(columns.into_iter().map(|c| c.name).collect())
        })
        .await
        .map_err(|error| format!("dbx-core task failed: {error}"))?
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::*;
    use crate::editor::semantic::tests::{setup, type_text};

    fn settle(cx: &mut gpui_kit::VisualTestContext) {
        cx.executor().advance_clock(Duration::from_millis(REPARSE_DELAY_MS + 20));
        cx.run_until_parked();
    }

    fn hints(editor: &gpui_kit::Entity<SqlEditor>, cx: &mut gpui_kit::VisualTestContext) -> Vec<(usize, String)> {
        cx.update(|_, cx| editor.read(cx).insert_value_hints().to_vec())
    }

    #[gpui_kit::test]
    fn explicit_columns_are_hinted_after_the_debounce(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "postgres");
        type_text(&editor, "INSERT INTO orders (id, total) VALUES (1, 2)", 0, &mut cx);
        settle(&mut cx);
        let shown = hints(&editor, &mut cx);
        assert_eq!(shown.iter().map(|(_, c)| c.as_str()).collect::<Vec<_>>(), ["id", "total"]);
    }

    #[gpui_kit::test]
    fn a_table_without_a_column_list_uses_the_schema(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "postgres");
        type_text(&editor, "INSERT INTO orders VALUES (1, 2)", 0, &mut cx);
        settle(&mut cx);
        assert_eq!(hints(&editor, &mut cx).len(), 2);
    }

    #[gpui_kit::test]
    fn the_setting_turns_hints_on_and_off(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "postgres");
        type_text(&editor, "INSERT INTO orders (id) VALUES (1)", 0, &mut cx);
        settle(&mut cx);
        assert_eq!(hints(&editor, &mut cx).len(), 1);
        cx.update(|_, cx| {
            cx.update_global::<EditorSettingsView, _>(|view, _| {
                view.set_raw("showInsertValueHints", Value::Bool(false))
            })
        });
        settle(&mut cx);
        assert!(hints(&editor, &mut cx).is_empty());
        cx.update(|_, cx| {
            cx.update_global::<EditorSettingsView, _>(|view, _| view.set_raw("showInsertValueHints", Value::Bool(true)))
        });
        settle(&mut cx);
        assert_eq!(hints(&editor, &mut cx).len(), 1);
    }

    #[gpui_kit::test]
    fn nosql_connections_show_no_hints(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "redis");
        type_text(&editor, "INSERT INTO orders (id) VALUES (1)", 0, &mut cx);
        settle(&mut cx);
        assert!(hints(&editor, &mut cx).is_empty());
    }

    #[test]
    fn hints_follow_an_edit_until_the_reparse() {
        let mut shown = vec![(10, "a".to_string()), (20, "b".to_string())];
        // Insert 3 bytes at 5: both shift.
        map_hints(&mut shown, Edit { start: 5, old_end: 5, new_len: 3 });
        assert_eq!(shown, vec![(13, "a".to_string()), (23, "b".to_string())]);
        // Remove 15..18: the first stays, the second shifts back.
        map_hints(&mut shown, Edit { start: 15, old_end: 18, new_len: 0 });
        assert_eq!(shown, vec![(13, "a".to_string()), (20, "b".to_string())]);
        // An edit swallowing a hint drops it.
        map_hints(&mut shown, Edit { start: 12, old_end: 14, new_len: 1 });
        assert_eq!(shown, vec![(19, "b".to_string())]);
    }
}
