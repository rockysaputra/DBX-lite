//! The editor side of the SQL semantic layer (P2.8 Task 7c):
//!
//! - **Semantic diagnostics** (`refreshSemanticDiagnostics`, QE:3433-3582): with
//!   `sqlSemanticDiagnosticsEnabled`, 500 ms after an edit (Vue's default delay) the statements in
//!   view are checked by [`crate::sql::semantic::diagnostics::compute`] on the background executor.
//!   A result lands only while its generation is current and the text is the one it was computed
//!   for (Ruling R4). They are drawn through gpui-component's diagnostics layer, in the editor
//!   theme's `editorDiagnosticColors` (`themes::ResolvedEditorTheme::input_style`). An execution
//!   error pointing into this text (`sqlErrorDecorationRange`, QE:3219) is drawn the same way.
//! - **Alias highlights** (`createSqlAliasHighlights`, `codemirrorSqlAliasHighlights.ts`): 100 ms
//!   after the caret settles in a focused editor with one empty selection, the alias under the
//!   caret, its declaration and its references are marked through a range decoration collection.

use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::input::{Diagnostic as InputDiagnostic, DiagnosticSeverity};
use gpui_kit::component::input::{EditorState, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle};
use gpui_kit::component::RopeExt;
use gpui_kit::{App, Context, Entity, Focusable, Hsla, Subscription, Task, Window};

use super::redis_completion::redis_outcome;
use super::SqlEditor;
use crate::settings::editor::EditorSettingsView;
use crate::sql::completion::{behavior_dialect, SchemaSnapshot};
use crate::sql::semantic::aliases::alias_highlight_ranges;
use crate::sql::semantic::diagnostics::{compute, DocumentDiagnostic, Outcome, Request, Severity};
use crate::sql::semantic::syntax::{sql_error_decoration_range, sql_error_sql_matches_editor};

/// `scheduleSemanticDiagnostics()`'s default delay.
pub const DIAGNOSTICS_DELAY_MS: u64 = 500;
/// A scroll re-checks the statements that came into view (QE:7413).
pub const VIEWPORT_DELAY_MS: u64 = 700;
/// `createSqlAliasHighlights`' timer.
pub const ALIAS_HIGHLIGHT_DELAY_MS: u64 = 100;

/// What one diagnostics refresh runs off the foreground.
enum Job {
    Sql(Request),
    /// A Redis editor: the text and the caret (bytes).
    Redis {
        text: String,
        cursor: usize,
    },
    /// The marks clear (no source, or blank text); the text is what the answer is checked against.
    Clear(String),
}

/// What the editor keeps for diagnostics and alias highlights.
#[derive(Default)]
pub(super) struct SemanticState {
    /// `semanticDiagnosticRunId`: bumped by every schedule and every edit.
    generation: u64,
    task: Option<Task<()>>,
    /// The semantic diagnostics now shown (document byte ranges).
    diagnostics: Vec<DocumentDiagnostic>,
    /// QE `props.executionError` / `props.executionErrorSql`.
    execution_error: Option<(String, String)>,
    /// The completion metadata the diagnostics read, shared with the background pass.
    schema: Option<Arc<SchemaSnapshot>>,
    /// The visible rows the last refresh covered.
    checked_rows: Option<Range<usize>>,
    /// Whether the last applied setting was "enabled".
    enabled: bool,
    focused: bool,
    caret: Option<(usize, usize, usize)>,
    alias_task: Option<Task<()>>,
    alias_decorations: Option<RangeDecorationCollection>,
    /// The alias ranges now marked (a test seam).
    alias_ranges: Vec<Range<usize>>,
}

impl SemanticState {
    /// The completion metadata changed: the next refresh reads the new snapshot.
    pub(super) fn schema_changed(&mut self) {
        self.schema = None;
    }
}

/// Subscriptions the editor keeps for this module: focus (alias highlights only show in a focused
/// editor) and the applied settings (the diagnostics switch).
pub(super) fn subscriptions(
    input: &Entity<EditorState>,
    window: &mut Window,
    cx: &mut Context<SqlEditor>,
) -> Vec<Subscription> {
    let focus = input.focus_handle(cx);
    vec![
        cx.on_focus(&focus, window, |this, _, cx| {
            this.semantic.focused = true;
            this.schedule_alias_highlights(cx);
        }),
        cx.on_blur(&focus, window, |this, _, cx| {
            this.semantic.focused = false;
            this.clear_alias_highlights(cx);
        }),
        cx.observe_global::<EditorSettingsView>(|this, cx| this.semantic_settings_changed(cx)),
    ]
}

fn diagnostics_enabled(cx: &App) -> bool {
    cx.try_global::<EditorSettingsView>().is_some_and(EditorSettingsView::sql_semantic_diagnostics_enabled)
}

/// `queryEditorSelectionLanguage() === "sql"`.
fn is_sql_language(db: Option<&str>) -> bool {
    !matches!(db, Some("redis" | "mongodb" | "elasticsearch" | "easysearch" | "meilisearch" | "victoriametrics"))
}

impl SqlEditor {
    fn db_name(&self) -> Option<&'static str> {
        self.database_type.map(dbx_core::models::connection::DatabaseType::as_str)
    }

    /// `shouldSkipSqlSemanticDiagnostics` plus the "no connection" check of the refresh.
    fn semantic_diagnostics_skipped(&self, cx: &App) -> bool {
        // QE:3303-3305: the SQL semantic setting does not gate Redis, whose marks are command-syntax checks.
        self.read_only
            || self.database_type.is_none()
            || self.db_name() == Some("victoriametrics")
            || (self.db_name() != Some("redis") && !diagnostics_enabled(cx))
    }

    /// The semantic diagnostics now shown, as document byte ranges (`sqlSemanticDecorationRanges`).
    pub fn semantic_diagnostics(&self) -> &[DocumentDiagnostic] {
        &self.semantic.diagnostics
    }

    /// The alias ranges now highlighted.
    pub fn alias_highlight_ranges(&self) -> &[Range<usize>] {
        &self.semantic.alias_ranges
    }

    /// QE's `executionError` / `executionErrorSql` props: the last run's error and the SQL it ran.
    /// The character it points at is marked while that SQL still is the editor's text.
    pub fn set_execution_error(&mut self, error: Option<(String, String)>, cx: &mut Context<Self>) {
        if self.semantic.execution_error == error {
            return;
        }
        self.semantic.execution_error = error;
        self.apply_diagnostics(cx);
    }

    /// `invalidateSemanticDiagnosticsForDocumentChange` + `scheduleSemanticDiagnostics()` and the alias
    /// highlights' `docChanged`.
    pub(super) fn semantic_text_changed(&mut self, cx: &mut Context<Self>) {
        self.semantic.generation += 1;
        self.semantic.diagnostics.clear();
        self.schedule_semantic_diagnostics(DIAGNOSTICS_DELAY_MS, cx);
    }

    /// The input notified (caret, selection, scroll or text): alias highlights follow the caret, a
    /// scroll that shows other rows re-checks them.
    pub(super) fn semantic_input_notified(&mut self, cx: &mut Context<Self>) {
        let (caret, rows) = {
            let input = self.input.read(cx);
            let selection = input.selected_range();
            ((selection.start, selection.end, input.text().len()), input.visible_row_range())
        };
        if self.semantic.caret != Some(caret) {
            self.semantic.caret = Some(caret);
            self.clear_alias_highlights(cx);
            self.schedule_alias_highlights(cx);
        }
        if rows.is_some()
            && rows != self.semantic.checked_rows
            && self.semantic.task.is_none()
            && !self.semantic_diagnostics_skipped(cx)
        {
            self.semantic.checked_rows = rows;
            self.schedule_semantic_diagnostics(VIEWPORT_DELAY_MS, cx);
        }
    }

    /// The applied settings changed: the toolbar or the Settings page turned diagnostics on or off.
    fn semantic_settings_changed(&mut self, cx: &mut Context<Self>) {
        let enabled = diagnostics_enabled(cx);
        if enabled == self.semantic.enabled {
            return;
        }
        self.semantic.enabled = enabled;
        self.schedule_semantic_diagnostics(0, cx);
    }

    /// `scheduleSemanticDiagnostics(delay)`: a refresh after `delay` ms replaces any pending one.
    pub fn schedule_semantic_diagnostics(&mut self, delay_ms: u64, cx: &mut Context<Self>) {
        self.semantic.generation += 1;
        if self.semantic_diagnostics_skipped(cx) {
            // `clearScheduledSemanticDiagnostics` + `setSemanticDiagnostics([])`.
            self.semantic.task = None;
            if !self.semantic.diagnostics.is_empty() {
                self.semantic.diagnostics.clear();
                self.apply_diagnostics(cx);
            }
            return;
        }
        let generation = self.semantic.generation;
        self.semantic.task = Some(cx.spawn(async move |this, cx| {
            if delay_ms > 0 {
                cx.background_executor().timer(Duration::from_millis(delay_ms)).await;
            }
            let Ok(Some(job)) = this.update(cx, |this, cx| this.diagnostics_job(generation, cx)) else {
                return;
            };
            let (sql, outcome) = match job {
                Job::Sql(request) => {
                    let sql = request.sql.clone();
                    (sql, cx.background_executor().spawn(async move { compute(&request) }).await)
                }
                Job::Redis { text, cursor } => {
                    let sql = text.clone();
                    (sql, cx.background_executor().spawn(async move { redis_outcome(&text, cursor) }).await)
                }
                Job::Clear(text) => (text, Outcome::Set(Vec::new())),
            };
            let _ = this.update(cx, |this, cx| this.land_diagnostics(generation, &sql, outcome, cx));
        }));
    }

    /// What a refresh runs: the SQL semantic pass, or for a Redis editor the command-syntax pass
    /// (`refreshSemanticDiagnostics`, QE:3433-3453).
    fn diagnostics_job(&mut self, generation: u64, cx: &mut Context<Self>) -> Option<Job> {
        if self.db_name() != Some("redis") {
            return self.diagnostics_request(generation, cx).map(Job::Sql);
        }
        if generation != self.semantic.generation {
            return None;
        }
        let input = self.input.read(cx);
        let text = input.text().to_string();
        // No connection or database, or blank text: the marks clear.
        if !self.has_redis_source() || crate::query::rules::js_trim(&text).is_empty() {
            return Some(Job::Clear(text));
        }
        Some(Job::Redis { text, cursor: input.cursor() })
    }

    /// What a refresh reads now, or `None` when the refresh is stale or nothing should run.
    fn diagnostics_request(&mut self, generation: u64, cx: &mut Context<Self>) -> Option<Request> {
        if generation != self.semantic.generation {
            return None;
        }
        let db = self.db_name();
        let schema =
            self.semantic.schema.get_or_insert_with(|| Arc::new(self.completion.borrow().schema.0.clone())).clone();
        let input = self.input.read(cx);
        let text = input.text();
        let visible = match input.visible_row_range() {
            Some(rows) if text.lines_len() > 0 => {
                // Rows may be wrapped display rows: the range is widened by its own height.
                let last = text.lines_len() - 1;
                let span = rows.end.saturating_sub(rows.start);
                let start = text.line_start_offset(rows.start.min(last));
                let end = text.line_end_offset((rows.end + span).min(last));
                vec![start..end.max(start + 1).min(text.len().max(1))]
            }
            _ => vec![0..text.len().max(1)],
        };
        self.semantic.checked_rows = input.visible_row_range();
        Some(Request {
            sql: text.to_string(),
            cursor: input.cursor(),
            database_type: db.map(str::to_string),
            behavior_dialect: Some(behavior_dialect(db).to_string()),
            driver_profile: None,
            visible,
            completion_open: self.completion_popup.is_some(),
            enabled: diagnostics_enabled(cx),
            schema,
        })
    }

    /// A refresh finished: it lands only while current and computed for this text.
    fn land_diagnostics(&mut self, generation: u64, sql: &str, outcome: Outcome, cx: &mut Context<Self>) {
        if generation != self.semantic.generation || self.input.read(cx).text().to_string() != sql {
            return;
        }
        self.semantic.task = None;
        match outcome {
            Outcome::Set(diagnostics) => {
                if diagnostics != self.semantic.diagnostics {
                    self.semantic.diagnostics = diagnostics;
                    self.apply_diagnostics(cx);
                }
            }
            Outcome::Retry(delay) => self.schedule_semantic_diagnostics(delay, cx),
        }
    }

    /// Hands the execution error and the semantic diagnostics to the input's diagnostics layer.
    fn apply_diagnostics(&mut self, cx: &mut Context<Self>) {
        let error = self.semantic.execution_error.clone();
        let semantic = self.semantic.diagnostics.clone();
        self.input.update(cx, |input, cx| {
            let text = input.text().clone();
            let sql = text.to_string();
            let mut entries: Vec<(Range<usize>, String, Severity)> = Vec::new();
            if let Some((message, executed)) = &error {
                if sql_error_sql_matches_editor(&sql, executed) {
                    if let Some(range) = sql_error_decoration_range(&sql, message) {
                        entries.push((range, message.clone(), Severity::Error));
                    }
                }
            }
            entries.extend(
                semantic.into_iter().filter(|d| d.range.end <= sql.len()).map(|d| (d.range, d.message, d.severity)),
            );
            let Some(set) = input.diagnostics_mut() else { return };
            set.reset(&text);
            for (range, message, severity) in entries {
                let start = text.offset_to_position(range.start);
                let end = text.offset_to_position(range.end);
                set.push(InputDiagnostic::new(start..end, message).with_severity(match severity {
                    Severity::Error => DiagnosticSeverity::Error,
                    Severity::Warning => DiagnosticSeverity::Warning,
                }));
            }
            cx.notify();
        });
    }

    // -----------------------------------------------------------------------------------------
    // Alias highlights
    // -----------------------------------------------------------------------------------------

    fn clear_alias_highlights(&mut self, cx: &mut Context<Self>) {
        self.semantic.alias_task = None;
        if self.semantic.alias_ranges.is_empty() {
            return;
        }
        self.semantic.alias_ranges.clear();
        if let Some(collection) = &self.semantic.alias_decorations {
            collection.clear(cx);
        }
    }

    /// `schedule`: 100 ms after the caret settles, in a focused editor with one empty selection.
    fn schedule_alias_highlights(&mut self, cx: &mut Context<Self>) {
        self.semantic.alias_task = None;
        if !self.semantic.focused || !is_sql_language(self.db_name()) {
            return;
        }
        if !self.input.read(cx).selected_range().is_empty() {
            return;
        }
        self.semantic.alias_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(ALIAS_HIGHLIGHT_DELAY_MS)).await;
            let _ = this.update(cx, |this, cx| this.render_alias_highlights(cx));
        }));
    }

    /// `render`: the group under the caret, its declaration and every reference.
    fn render_alias_highlights(&mut self, cx: &mut Context<Self>) {
        self.semantic.alias_task = None;
        let (text, cursor, empty) = {
            let input = self.input.read(cx);
            (input.text().to_string(), input.cursor(), input.selected_range().is_empty())
        };
        if !self.semantic.focused || !empty {
            return;
        }
        let db = self.db_name();
        let ranges = alias_highlight_ranges(&text, cursor, db, Some(behavior_dialect(db)));
        if ranges == self.semantic.alias_ranges {
            return;
        }
        let dark = self
            .theme_cache
            .as_ref()
            .map_or_else(|| crate::theme::DbxTheme::get(cx).dark, |theme| theme.appearance.is_dark());
        // `.cm-sqlAliasHighlight`: a tinted fill and a 1 px inset outline.
        let (fill, outline): (Hsla, Hsla) = if dark {
            (gpui_kit::rgba(0x6ee7b72e).into(), gpui_kit::rgba(0x6ee7b752).into())
        } else {
            (gpui_kit::rgba(0x228b4a29).into(), gpui_kit::rgba(0x228b4a47).into())
        };
        let decorations: Vec<RangeDecoration> = ranges
            .iter()
            .flat_map(|range| {
                [
                    RangeDecoration::new(range.clone()).with_style(RangeDecorationStyle::Fill).with_color(fill),
                    RangeDecoration::new(range.clone()).with_style(RangeDecorationStyle::Frame).with_color(outline),
                ]
            })
            .collect();
        self.semantic.alias_ranges = ranges;
        match &self.semantic.alias_decorations {
            Some(collection) => collection.set(decorations, cx),
            None => {
                let collection =
                    self.input.update(cx, |input, cx| input.create_range_decorations_collection(decorations, cx));
                self.semantic.alias_decorations = Some(collection);
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::HashMap;

    use gpui_kit::{AppContext as _, TestAppContext, VisualTestContext};

    use super::*;
    use crate::editor::{init, SchemaCache};

    /// An editor in a `Root` window with diagnostics `enabled` (or not) and the given database.
    pub(in crate::editor) fn setup(
        cx: &mut TestAppContext,
        diagnostics: bool,
        db: &str,
    ) -> (Entity<SqlEditor>, VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            let mut view = EditorSettingsView::defaults();
            view.set_raw(
                "sqlSemanticDiagnosticsMode",
                serde_json::json!(if diagnostics { "enabled" } else { "disabled" }),
            );
            view.set_raw("sqlSemanticDiagnosticsEnabled", serde_json::json!(diagnostics));
            cx.set_global(view);
            init(cx);
        });
        let slot = std::rc::Rc::new(std::cell::RefCell::new(None));
        let out = slot.clone();
        let db = crate::sql::completion::parse_database_type(db);
        let window = cx.add_window(move |window, cx| {
            let view = cx.new(|cx| {
                let mut editor = SqlEditor::new(window, cx);
                editor.set_database_type(db, cx);
                editor.set_schema(SchemaCache::from_parts(
                    vec!["orders".into(), "customers".into()],
                    HashMap::from([("orders".to_string(), vec!["id".to_string(), "total".to_string()])]),
                ));
                editor
            });
            *out.borrow_mut() = Some(view.clone());
            gpui_kit::component::Root::new(view, window, cx)
        });
        let editor = slot.borrow_mut().take().expect("editor view");
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        // Focus events (the alias highlights, the signature popover) reach their listeners only
        // in the active window.
        cx.update(|window, _| window.activate_window());
        (editor, cx)
    }

    pub(in crate::editor) fn type_text(
        editor: &Entity<SqlEditor>,
        text: &str,
        caret: usize,
        cx: &mut VisualTestContext,
    ) {
        let text = text.to_string();
        cx.update(|window, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_text(&text, window, cx);
                editor.select(caret..caret, cx);
            });
            window.focus(&editor.focus_handle(cx), cx);
        });
        cx.run_until_parked();
    }

    fn settle(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_millis(DIAGNOSTICS_DELAY_MS + VIEWPORT_DELAY_MS));
        cx.run_until_parked();
    }

    fn shown(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| editor.read(cx).semantic_diagnostics().iter().map(|d| d.message.clone()).collect())
    }

    fn input_diagnostics(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| editor.read(cx).input.read(cx).diagnostics().map_or(0, |set| set.len()))
    }

    /// An edit schedules a refresh 500 ms later; it runs off the foreground thread and lands in the
    /// input's diagnostics layer.
    #[gpui_kit::test]
    fn diagnostics_land_after_an_edit(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, true, "postgres");
        let cx = &mut cx;
        type_text(&editor, "SELECT nope FROM orders;\n", 25, cx);
        // `set_text` emits no Change: the edit path is what the user's typing takes.
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.semantic_text_changed(cx)));
        settle(cx);
        assert_eq!(shown(&editor, cx), ["Unknown column nope"]);
        assert_eq!(input_diagnostics(&editor, cx), 1);
    }

    /// Ruling R4: a result for an older generation, or for text that changed, never lands.
    #[gpui_kit::test]
    fn stale_diagnostics_dropped(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, true, "postgres");
        let cx = &mut cx;
        type_text(&editor, "SELECT nope FROM orders", 0, cx);
        let one = || {
            Outcome::Set(vec![DocumentDiagnostic {
                range: 7..11,
                message: "Unknown column nope".into(),
                severity: Severity::Error,
            }])
        };
        cx.update(|_, cx| {
            editor.update(cx, |editor, cx| {
                let sql = editor.text(cx);
                // A newer edit bumped the generation.
                let old = editor.semantic.generation;
                editor.semantic_text_changed(cx);
                editor.semantic.task = None;
                editor.land_diagnostics(old, &sql, one(), cx);
                assert!(editor.semantic_diagnostics().is_empty(), "stale generation");
                // Current generation, other text.
                let current = editor.semantic.generation;
                editor.land_diagnostics(current, "SELECT 1", one(), cx);
                assert!(editor.semantic_diagnostics().is_empty(), "text changed");
                // Current and the same text: it lands.
                editor.land_diagnostics(current, &sql, one(), cx);
                assert_eq!(editor.semantic_diagnostics().len(), 1);
            })
        });
        assert_eq!(input_diagnostics(&editor, cx), 1);
    }

    /// With the setting off nothing runs and shown diagnostics are cleared.
    #[gpui_kit::test]
    fn disabled_diagnostics_clear(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "postgres");
        let cx = &mut cx;
        type_text(&editor, "SELECT nope FROM orders;\n", 25, cx);
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.semantic_text_changed(cx)));
        settle(cx);
        assert!(shown(&editor, cx).is_empty());
        // Turning it on from the toolbar runs a refresh.
        cx.update(|_, cx| crate::query::toolbar::toggle_semantic_diagnostics(cx));
        settle(cx);
        assert_eq!(shown(&editor, cx), ["Unknown column nope"]);
    }

    /// An execution error pointing into the editor's SQL is drawn while that SQL is the text.
    #[gpui_kit::test]
    fn execution_error_marks_its_character(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "postgres");
        let cx = &mut cx;
        type_text(&editor, "SELECT a,\n  b\nFORM t", 0, cx);
        cx.update(|_, cx| {
            editor.update(cx, |editor, cx| {
                editor.set_execution_error(
                    Some(("Syntax error at line 3, column 1".into(), "SELECT a,\n  b\nFORM t LIMIT 100".into())),
                    cx,
                )
            })
        });
        assert_eq!(input_diagnostics(&editor, cx), 1);
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.set_execution_error(None, cx)));
        assert_eq!(input_diagnostics(&editor, cx), 0);
    }

    /// `createSqlAliasHighlights`: 100 ms after the caret settles on an alias, the declaration and
    /// its references are marked; moving away clears them.
    #[gpui_kit::test]
    fn alias_highlights_follow_the_caret(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "postgres");
        let cx = &mut cx;
        let sql = "SELECT o.id, o.total FROM orders o";
        type_text(&editor, sql, 7, cx);
        cx.executor().advance_clock(Duration::from_millis(ALIAS_HIGHLIGHT_DELAY_MS + 10));
        cx.run_until_parked();
        let marked: Vec<String> = cx.update(|_, cx| {
            editor.read(cx).alias_highlight_ranges().iter().map(|r| sql[r.clone()].to_string()).collect()
        });
        assert_eq!(marked, ["o", "o.id", "o.total"]);
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.select(10..10, cx)));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(ALIAS_HIGHLIGHT_DELAY_MS + 10));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| editor.read(cx).alias_highlight_ranges().is_empty()));
    }
}
