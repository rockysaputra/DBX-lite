//! The query editor's context menu (`QueryEditor.vue` `contextMenuItems`, `QE:1988-2165`).
//!
//! A right click resolves the menu's state at the click (`syncContextMenuStateAtEvent`,
//! `QE:1271-1318`): the selection, the executable SQL, the DML a Preview would read, the `*` an
//! "Expand SELECT *" would expand and the table or view under the pointer. The rows follow Vue's
//! order, enabled rules and shortcut labels (`settings.shortcuts`).
//!
//! Rows that act on the editor dispatch the registry's GPUI action to the focused input
//! ([`crate::shortcuts::action_for`]), so they run whatever handler the editing commands (Task 9)
//! register for the same shortcut. Rows the query tab owns (Execute, Preview changes, Export, the
//! object actions) are emitted as [`EditorContextRequest`].

use std::ops::Range;

use dbx_core::models::connection::DatabaseType;
use gpui_kit::{prelude::*, App, ClipboardItem, Context, Entity, Focusable, Pixels, Point, Subscription, Window};

use super::hover_sql::{extract_qualified_identifier_at, is_sql_keyword};
use super::SqlEditor;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::rules::js_trim;
use crate::settings::editor::EditorSettingsView;
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent, MenuItem};

/// `ExportFormat` of the editor's Export submenu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryExportFormat {
    Csv,
    Xlsx,
    Txt,
}

impl QueryExportFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            QueryExportFormat::Csv => "csv",
            QueryExportFormat::Xlsx => "xlsx",
            QueryExportFormat::Txt => "txt",
        }
    }

    fn label(self) -> &'static str {
        match self {
            QueryExportFormat::Csv => "CSV",
            QueryExportFormat::Xlsx => "XLSX",
            QueryExportFormat::Txt => "TXT",
        }
    }
}

/// `QueryContextObjectAction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectAction {
    ViewData,
    EditTableStructure,
    EditView,
    ViewSource,
    ViewDdl,
}

/// `queryContextObjectActions(type)`.
pub fn object_actions(kind: Option<&str>) -> &'static [ObjectAction] {
    match kind {
        Some("view" | "materialized_view") => {
            &[ObjectAction::ViewData, ObjectAction::EditView, ObjectAction::ViewSource, ObjectAction::ViewDdl]
        }
        _ => &[ObjectAction::ViewData, ObjectAction::EditTableStructure, ObjectAction::ViewDdl],
    }
}

/// `SqlObjectNavigationTarget` of the table or view under the pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectTarget {
    pub name: String,
    pub database: String,
    pub schema: Option<String>,
    /// `type` from the completion metadata (`None` when unknown).
    pub kind: Option<String>,
}

/// What the query tab does for the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorContextRequest {
    /// `executeFromContextMenu` → `requestExecute()` (the picker may open).
    Execute,
    /// `executeInNewResultTabFromContextMenu`.
    ExecuteInNewResult,
    /// `requestPreviewChanges(previewContextSql)`.
    PreviewChanges(String),
    /// `emit("exportQuery", { sql, format })`.
    Export { sql: String, format: QueryExportFormat },
    /// `emitContextObjectAction`.
    Object { action: ObjectAction, target: ObjectTarget },
}

impl gpui_kit::EventEmitter<EditorContextRequest> for SqlEditor {}

/// A row's action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorMenuAction {
    Request(EditorContextRequest),
    /// `expandSelectStar(target)` at this offset.
    ExpandSelectStar(usize),
    /// Dispatch the registry action of this shortcut id to the editor.
    Shortcut(&'static str),
    CompressSelection,
    Copy,
    Cut,
    Paste,
    /// Ruling R5: the code screenshot is not built (disabled).
    Screenshot,
    /// P6: Send to AI (disabled).
    SendToAi,
    /// `openDelimitedListDialog` (Task 9 hook: [`SqlEditor::open_delimited_list_from_menu`]).
    DelimitedList,
    /// `deleteEmptyLines` (Task 9 hook: [`SqlEditor::delete_empty_lines_from_menu`]).
    DeleteEmptyLines,
}

/// The state Vue resolves at the right click.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextSnapshot {
    /// `selectedSql`.
    pub selected: String,
    /// `executableSql`: the trimmed selection, else the document.
    pub executable: String,
    /// `previewContextSql`.
    pub preview_sql: String,
    /// The `*` "Expand SELECT *" works on (`selectStarExpansionTarget`), as the click offset.
    pub star_offset: Option<usize>,
    pub object: Option<ObjectTarget>,
    pub read_only: bool,
    pub db: Option<DatabaseType>,
    /// `props.hideExecutionControls`.
    pub hide_execution_controls: bool,
    /// The P3.5 `ViewDdlHook` is installed: the View DDL row is enabled (R3).
    pub view_ddl_available: bool,
}

/// `looksLikeDmlStatement` (`dmlChangePreview.ts:35`).
pub fn looks_like_dml_statement(sql: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"(?i)^\s*(update|insert|delete)\b").expect("dml")).is_match(sql)
}

/// `canFormatSqlForDatabaseType`.
fn can_format(db: Option<DatabaseType>) -> bool {
    !matches!(db.map(DatabaseType::as_str), Some("redis" | "victoriametrics"))
}

/// `supportsQueryEditorBlockComments` (Task 9's port when present).
fn supports_block_comments(db: Option<DatabaseType>) -> bool {
    super::commands::comments::supports_block_comments(db.map(DatabaseType::as_str))
}

/// The rows of `contextMenuItems` for `snapshot`, labels translated by `t`, shortcuts from
/// `shortcuts` (the normalized `settings.shortcuts`).
pub fn context_menu_items(
    snapshot: &ContextSnapshot,
    shortcuts: &serde_json::Map<String, serde_json::Value>,
    t: &dyn Fn(&str, &[(&str, &str)]) -> String,
) -> Vec<MenuItem<EditorMenuAction>> {
    let shortcut = |id: &str| shortcuts.get(id).and_then(serde_json::Value::as_str).map(str::to_string);
    let item = |label: String, icon: IconName, action: EditorMenuAction, disabled: bool, key: Option<String>| {
        let mut row = MenuItem::new(label);
        row.icon = Some(icon);
        row.action = Some(action);
        row.disabled = disabled;
        row.shortcut = key;
        row
    };
    let has_selection = !snapshot.selected.is_empty();
    let can_execute = !js_trim(&snapshot.executable).is_empty();
    let read_only = snapshot.read_only;
    let mut rows = Vec::new();
    if !snapshot.hide_execution_controls {
        let execute_label =
            if has_selection { "editor.contextMenu.executeSelection" } else { "editor.contextMenu.executeCurrent" };
        rows.push(item(
            t(execute_label, &[]),
            IconName::Play,
            EditorMenuAction::Request(EditorContextRequest::Execute),
            !can_execute,
            shortcut("executeSql"),
        ));
        rows.push(item(
            t("settings.shortcutExecuteSqlInNewResultTab", &[]),
            IconName::Play,
            EditorMenuAction::Request(EditorContextRequest::ExecuteInNewResult),
            !can_execute,
            shortcut("executeSqlInNewResultTab"),
        ));
        rows.push(item(
            t("editor.previewChanges", &[]),
            IconName::Eye,
            EditorMenuAction::Request(EditorContextRequest::PreviewChanges(snapshot.preview_sql.clone())),
            snapshot.preview_sql.is_empty(),
            None,
        ));
        let mut export = MenuItem::new(t("editor.contextMenu.export", &[]));
        export.icon = Some(IconName::Download);
        export.disabled = !can_execute;
        export.children = [QueryExportFormat::Csv, QueryExportFormat::Xlsx, QueryExportFormat::Txt]
            .into_iter()
            .map(|format| {
                let mut child =
                    MenuItem::new(t("editor.contextMenu.exportQueryResultTo", &[("format", format.label())]));
                child.action = Some(EditorMenuAction::Request(EditorContextRequest::Export {
                    sql: snapshot.executable.clone(),
                    format,
                }));
                child
            })
            .collect();
        rows.push(export);
    }
    for action in object_actions(snapshot.object.as_ref().and_then(|o| o.kind.as_deref())) {
        let (key, icon) = match action {
            ObjectAction::ViewData => ("contextMenu.viewData", IconName::Table2),
            ObjectAction::EditTableStructure => ("contextMenu.editStructure", IconName::PencilRuler),
            ObjectAction::EditView => ("contextMenu.editView", IconName::Pencil),
            ObjectAction::ViewSource => ("contextMenu.viewSource", IconName::CodeXml),
            ObjectAction::ViewDdl => ("contextMenu.viewDdl", IconName::FileCode),
        };
        let request = snapshot
            .object
            .clone()
            .map(|target| EditorMenuAction::Request(EditorContextRequest::Object { action: *action, target }));
        let mut row = MenuItem::new(t(key, &[]));
        row.icon = Some(icon);
        // Edit Structure is real (P3.4 Task 9). View DDL waits for the P3.5 hook (R3); Edit View and
        // View Source stay disabled until P3.5 (parity-gaps).
        let built = match action {
            ObjectAction::ViewData
            | ObjectAction::EditTableStructure
            | ObjectAction::EditView
            | ObjectAction::ViewSource => true,
            ObjectAction::ViewDdl => snapshot.view_ddl_available,
        };
        row.disabled = request.is_none() || !built;
        row.action = request;
        rows.push(row);
    }
    rows.push(item(
        t("editor.contextMenu.expandSelectStar", &[]),
        IconName::Table2,
        EditorMenuAction::ExpandSelectStar(snapshot.star_offset.unwrap_or_default()),
        snapshot.star_offset.is_none(),
        shortcut("expandSelectStar"),
    ));
    rows.push(MenuItem::separator());
    rows.push(item(
        t("editor.contextMenu.commentSelection", &[]),
        IconName::MessageSquareText,
        EditorMenuAction::Shortcut("toggleLineComment"),
        read_only || !has_selection,
        shortcut("toggleLineComment"),
    ));
    rows.push(item(
        t("editor.contextMenu.blockCommentSelection", &[]),
        IconName::MessageSquareText,
        EditorMenuAction::Shortcut("toggleBlockComment"),
        read_only || !has_selection || !supports_block_comments(snapshot.db),
        shortcut("toggleBlockComment"),
    ));
    rows.push(item(
        t("editor.contextMenu.formatSelectionSql", &[]),
        IconName::TextAlignStart,
        EditorMenuAction::Shortcut("formatSql"),
        read_only || !has_selection || !can_format(snapshot.db),
        shortcut("formatSql"),
    ));
    rows.push(item(
        t("editor.contextMenu.compressSelectionSql", &[]),
        IconName::Minimize2,
        EditorMenuAction::CompressSelection,
        read_only || !has_selection,
        None,
    ));
    rows.push(item(
        t("editor.contextMenu.copySelection", &[]),
        IconName::Copy,
        EditorMenuAction::Copy,
        !has_selection,
        Some("Mod+C".into()),
    ));
    rows.push(item(
        t("editor.contextMenu.screenshotSelection", &[]),
        IconName::Camera,
        EditorMenuAction::Screenshot,
        // Ruling R5: the code screenshot is a later phase; the row stays, disabled.
        true,
        None,
    ));
    rows.push(item(
        t("editor.contextMenu.cutSelection", &[]),
        IconName::Scissors,
        EditorMenuAction::Cut,
        !has_selection || read_only,
        Some("Mod+X".into()),
    ));
    rows.push(item(
        t("editor.contextMenu.pasteFromClipboard", &[]),
        IconName::ClipboardPaste,
        EditorMenuAction::Paste,
        read_only,
        Some("Mod+V".into()),
    ));
    rows.push(item(
        t("editor.contextMenu.sendToAi", &[]),
        IconName::Sparkles,
        EditorMenuAction::SendToAi,
        // P6 (the AI panel): disabled until then.
        true,
        shortcut("sendSelectionToAi"),
    ));
    rows.push(item(
        t("editor.contextMenu.uppercaseSelection", &[]),
        IconName::CaseUpper,
        EditorMenuAction::Shortcut("uppercaseSelection"),
        !has_selection,
        shortcut("uppercaseSelection"),
    ));
    rows.push(item(
        t("editor.contextMenu.lowercaseSelection", &[]),
        IconName::CaseLower,
        EditorMenuAction::Shortcut("lowercaseSelection"),
        !has_selection,
        shortcut("lowercaseSelection"),
    ));
    rows.push(item(
        t("editor.contextMenu.convertNamingStyle", &[]),
        IconName::CaseSensitive,
        EditorMenuAction::Shortcut("convertNamingStyle"),
        !has_selection,
        shortcut("convertNamingStyle"),
    ));
    rows.push(item(
        t("editor.contextMenu.delimitedList", &[]),
        IconName::List,
        EditorMenuAction::DelimitedList,
        read_only || !has_selection,
        None,
    ));
    rows.push(item(
        t("editor.contextMenu.addNextSelectionOccurrence", &[]),
        IconName::SquareDashedText,
        EditorMenuAction::Shortcut("addNextSelectionOccurrence"),
        false,
        shortcut("addNextSelectionOccurrence"),
    ));
    rows.push(item(
        t("editor.contextMenu.selectAllSelectionOccurrences", &[]),
        IconName::SquareDashedText,
        EditorMenuAction::Shortcut("selectAllSelectionOccurrences"),
        false,
        shortcut("selectAllSelectionOccurrences"),
    ));
    rows.push(MenuItem::separator());
    rows.push(item(
        t("editor.contextMenu.findReplace", &[]),
        IconName::Search,
        EditorMenuAction::Shortcut("find"),
        false,
        shortcut("find"),
    ));
    rows.push(item(
        t("editor.contextMenu.deleteEmptyLines", &[]),
        IconName::Trash2,
        EditorMenuAction::DeleteEmptyLines,
        read_only,
        None,
    ));
    rows.push(MenuItem::separator());
    rows.push(item(
        t("editor.contextMenu.selectAll", &[]),
        IconName::SquareDashedText,
        EditorMenuAction::Shortcut("selectAll"),
        false,
        shortcut("selectAll"),
    ));
    rows
}

/// `queryTableCandidateAtSqlPosition` + `resolveQueryContextObjectTarget` over the completion
/// tables (`lookupLocalCompletionTables`).
pub fn object_target_at(
    sql: &str,
    position: usize,
    db: Option<DatabaseType>,
    database: &str,
    schema: Option<&str>,
    tables: &[crate::sql::completion::Table],
) -> Option<ObjectTarget> {
    let mut found = extract_qualified_identifier_at(sql, position);
    if found.is_none() && position > 0 {
        let mut previous = position - 1;
        while !sql.is_char_boundary(previous) {
            previous -= 1;
        }
        found = extract_qualified_identifier_at(sql, previous);
    }
    let (parts, _, _) = found?;
    let last = parts.last()?;
    if !last.quoted && is_sql_keyword(&last.value) {
        return None;
    }
    Some(resolve_object_parts(&parts, db, database, schema, tables)?.0)
}

/// The target the identifier `parts` name, and whether a completion table matched it (the Mod+click
/// navigation acts only on a match; the context menu keeps the unmatched fallback).
pub(super) fn resolve_object_parts(
    parts: &[super::hover_sql::IdentifierPart],
    db: Option<DatabaseType>,
    database: &str,
    schema: Option<&str>,
    tables: &[crate::sql::completion::Table],
) -> Option<(ObjectTarget, bool)> {
    let name = db.map(DatabaseType::as_str);
    let dialect = crate::sql::tokens::semantic_dialect_for(name, None);
    let parts: Vec<String> = parts.iter().map(|p| dialect.normalize_identifier(&p.value, p.quoted)).collect();
    let table = parts.last()?.clone();
    let mut database = database.to_string();
    let mut schema = schema.map(str::to_string);
    if parts.len() >= 3 {
        database = parts[parts.len() - 3].clone();
        schema = Some(parts[parts.len() - 2].clone());
    } else if parts.len() == 2 {
        let db_name = name.unwrap_or_default();
        if name.is_some()
            && !crate::sidebar::tables::is_schema_aware(db_name)
            && !crate::sidebar::tables::is_single_database(db_name)
        {
            database = parts[0].clone();
            schema = None;
        } else {
            schema = Some(parts[0].clone());
        }
    }
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let matches: Vec<&crate::sql::completion::Table> = tables.iter().filter(|t| same(&t.name, &table)).collect();
    let matched = match &schema {
        Some(schema) => matches
            .iter()
            .find(|t| t.schema.as_deref().is_some_and(|s| same(s, schema)))
            .or_else(|| matches.iter().find(|t| t.schema.is_none()))
            .copied(),
        None => matches.first().copied(),
    };
    let found = matched.is_some();
    Some((
        ObjectTarget {
            name: matched.map_or(table, |t| t.name.clone()),
            database,
            schema: matched.and_then(|t| t.schema.clone()).or(schema),
            kind: matched.and_then(|t| t.kind.clone()),
        },
        found,
    ))
}

/// The open menu and what it was opened for.
pub(super) struct ContextMenuState {
    pub(super) menu: Entity<ContextMenu<EditorMenuAction>>,
    snapshot: Option<ContextSnapshot>,
}

impl ContextMenuState {
    pub(super) fn new(cx: &mut Context<SqlEditor>) -> Self {
        ContextMenuState { menu: cx.new(|_| ContextMenu::new()), snapshot: None }
    }
}

impl SqlEditor {
    /// Installs the right-click handler on the input and the menu's subscription.
    pub(super) fn install_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Subscription {
        let editor = cx.weak_entity();
        self.input.update(cx, |input, _| {
            input.on_context_menu(std::rc::Rc::new(move |_, _, position, window, cx| {
                let _ = editor.update(cx, |editor, cx| editor.open_context_menu(position, window, cx));
            }));
        });
        cx.subscribe_in(
            &self.context_menu.menu.clone(),
            window,
            |this, _, event: &ContextMenuEvent<EditorMenuAction>, window, cx| match event {
                ContextMenuEvent::Activated(action) => this.run_menu_action(action.clone(), window, cx),
                ContextMenuEvent::Closed => {
                    this.context_menu.snapshot = None;
                    cx.notify();
                }
            },
        )
    }

    /// Whether the context menu is open (QE `contextMenuOpen`).
    pub fn context_menu_open(&self, cx: &App) -> bool {
        self.context_menu.menu.read(cx).is_open()
    }

    /// The snapshot the open menu was built from.
    pub fn context_menu_snapshot(&self) -> Option<&ContextSnapshot> {
        self.context_menu.snapshot.as_ref()
    }

    /// `resolvePreviewDmlCandidate(position)`: the selection when it looks like DML, else the
    /// executable statement at `position` when it does.
    pub fn preview_dml_candidate(&self, position: Option<usize>, cx: &App) -> String {
        let input = self.input.read(cx);
        let selection = input.selected_range();
        let text = input.text().to_string();
        if !selection.is_empty() {
            let selected = text.get(selection).unwrap_or_default();
            return if looks_like_dml_statement(selected) { selected.to_string() } else { String::new() };
        }
        let cursor = position.unwrap_or(input.cursor());
        let index = match self.statement_ranges() {
            Some(index) => index,
            None => std::sync::Arc::new(super::statement_ui::statement_range_index(&text, self.database_type)),
        };
        index
            .at_cursor(&text, cursor)
            .filter(|range| looks_like_dml_statement(&range.sql))
            .map(|range| range.sql.clone())
            .unwrap_or_default()
    }

    /// The menu's state at `offset` (`syncContextMenuStateAtEvent`).
    pub fn context_snapshot_at(&self, offset: usize, cx: &App) -> ContextSnapshot {
        let input = self.input.read(cx);
        let text = input.text().to_string();
        let selection = input.selected_range();
        let selected = text.get(selection.clone()).unwrap_or_default().to_string();
        let trimmed = js_trim(&selected);
        let executable = if trimmed.is_empty() { text.clone() } else { trimmed.to_string() };
        let star_offset =
            self.star_expansion_target_at_click(offset, cx).filter(|_| !self.read_only && self.metadata.is_some());
        let object = {
            let shared = self.completion.borrow();
            let (database, schema) = self
                .metadata
                .as_ref()
                .map(|m| (m.target.database.clone(), m.target.schema.clone()))
                .unwrap_or_default();
            object_target_at(&text, offset, self.database_type, &database, schema.as_deref(), &shared.schema.0.tables)
        };
        ContextSnapshot {
            selected,
            executable,
            preview_sql: self.preview_dml_candidate(Some(offset), cx),
            star_offset,
            object,
            read_only: self.read_only,
            db: self.database_type,
            hide_execution_controls: self.statement_ui.hide_execution_controls,
            view_ddl_available: crate::structure_editor::ddl_hook::view_ddl_available(cx),
        }
    }

    /// `selectStarExpansionTargetForView(view, position)`: a `*` at or just before the click.
    fn star_expansion_target_at_click(&self, offset: usize, cx: &App) -> Option<usize> {
        let text = self.text(cx);
        let star_at = |i: usize| text.get(i..i + 1) == Some("*");
        let cursor = if star_at(offset) {
            offset + 1
        } else if offset > 0 && star_at(offset - 1) {
            offset
        } else {
            return None;
        };
        self.star_expansion_target(cursor, cx).map(|_| cursor)
    }

    /// Opens the menu at `position`, resolved at the click (`posAtCoords`, QE:1272): a click inside
    /// a selection keeps the caret elsewhere, but the object, `*` and Preview targets are the
    /// clicked text's. A position outside the text falls back to the caret.
    pub fn open_context_menu(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_hover(cx);
        let offset = self
            .offset_at_point(position, window, cx)
            .map(|(offset, _)| offset)
            .unwrap_or_else(|| self.input.read(cx).cursor());
        let snapshot = self.context_snapshot_at(offset, cx);
        let shortcuts =
            cx.try_global::<EditorSettingsView>().map(EditorSettingsView::shortcuts_map).unwrap_or_else(|| {
                crate::settings::editor::normalize_shortcuts(None, crate::settings::editor::Platform::current())
            });
        let translate = |key: &str, args: &[(&str, &str)]| -> String {
            if args.is_empty() {
                t(cx, key).to_string()
            } else {
                t_args(cx, key, args).to_string()
            }
        };
        let items = context_menu_items(&snapshot, &shortcuts, &translate);
        self.context_menu.snapshot = Some(snapshot);
        self.context_menu.menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
        cx.notify();
    }

    fn focus_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.input.focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn run_menu_action(&mut self, action: EditorMenuAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            EditorMenuAction::Request(request) => {
                if matches!(request, EditorContextRequest::Execute | EditorContextRequest::ExecuteInNewResult) {
                    self.focus_input(window, cx);
                }
                cx.emit(request);
            }
            EditorMenuAction::ExpandSelectStar(offset) => {
                self.expand_select_star_at(offset, window, cx);
            }
            EditorMenuAction::Shortcut(id) => {
                self.focus_input(window, cx);
                // Task 9a's entry points (`command_actions.rs`, `search_panel.rs`); anything else goes
                // through the registry action of the same shortcut id.
                match id {
                    "toggleLineComment" => drop(self.toggle_line_comment(window, cx)),
                    "toggleBlockComment" => drop(self.toggle_block_comment(window, cx)),
                    "uppercaseSelection" => drop(self.uppercase_selection(window, cx)),
                    "lowercaseSelection" => drop(self.lowercase_selection(window, cx)),
                    "convertNamingStyle" => drop(self.convert_naming_style(window, cx)),
                    "addNextSelectionOccurrence" => drop(self.add_next_selection_occurrence(window, cx)),
                    "selectAllSelectionOccurrences" => drop(self.select_all_selection_occurrences(window, cx)),
                    "find" => drop(self.open_find(window, cx)),
                    "selectAll" => drop(self.select_all_text(window, cx)),
                    _ => {
                        if let Some(action) = crate::shortcuts::action_for(id) {
                            window.dispatch_action(action, cx);
                        }
                    }
                }
            }
            EditorMenuAction::CompressSelection => {
                self.compress_sql(window, cx);
                self.focus_input(window, cx);
            }
            EditorMenuAction::Copy => {
                let selected = self.selected_text(cx);
                if !selected.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(selected));
                    crate::workspace::title_bar::Toast::show(
                        t(cx, "grid.copied"),
                        std::time::Duration::from_millis(2_000),
                        cx,
                    );
                    self.focus_input(window, cx);
                }
            }
            EditorMenuAction::Cut => {
                let selection = self.selection(cx);
                if selection.is_empty() || self.read_only {
                    return;
                }
                let selected = self.selected_text(cx);
                cx.write_to_clipboard(ClipboardItem::new_string(selected));
                self.menu_replace_range(selection, "", window, cx);
                crate::workspace::title_bar::Toast::show(
                    t(cx, "grid.cut"),
                    std::time::Duration::from_millis(2_000),
                    cx,
                );
                self.focus_input(window, cx);
            }
            EditorMenuAction::Paste => {
                if self.read_only {
                    return;
                }
                let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else { return };
                if text.is_empty() {
                    return;
                }
                // One paste routine with the shortcut (QE:1642-1661 `input.paste`): vim's paste
                // hook, then the clipboard's line breaks as the document's.
                self.vim_before_paste(window, cx);
                let text = self.normalize_paste_text(&text, cx);
                let selection = self.selection(cx);
                self.menu_replace_range(selection, &text, window, cx);
                self.focus_input(window, cx);
            }
            EditorMenuAction::DelimitedList => self.open_delimited_list_from_menu(window, cx),
            EditorMenuAction::DeleteEmptyLines => self.delete_empty_lines_from_menu(window, cx),
            EditorMenuAction::Screenshot | EditorMenuAction::SendToAi => {}
        }
    }

    /// Replaces `range` with `text` as one undoable edit, the caret after the insertion. The silent
    /// path: CodeMirror's `input.paste` / `delete.cut` do no bracket pairing and start no completion.
    fn menu_replace_range(&mut self, range: Range<usize>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.input.update(cx, |input, cx| {
            input.set_selected_range(range, cx);
            input.replace(text, window, cx);
        });
    }

    /// `openDelimitedListDialog` (`QE:2127-2131`) through Task 9a's entry point.
    pub fn open_delimited_list_from_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_delimited_list_dialog(window, cx);
    }

    /// `deleteEmptyLines` (`QE:2151-2156`) through Task 9a's entry point, then the editor focus.
    pub fn delete_empty_lines_from_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.delete_empty_lines(window, cx);
        self.focus_input(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// C-2: the menu's Paste is a paste, not typing: no bracket pairing, and the clipboard's
    /// `\r\n` becomes the document's line break.
    #[gpui_kit::test]
    fn menu_paste_is_not_typing(cx: &mut gpui_kit::TestAppContext) {
        let (editor, mut cx) = crate::editor::semantic::tests::setup(cx, false, "postgres");
        crate::editor::semantic::tests::type_text(&editor, "select ", 7, &mut cx);
        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("(".into()));
            editor.update(cx, |editor, cx| editor.run_menu_action(EditorMenuAction::Paste, window, cx));
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "select (");
        cx.update(|window, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string("1,\r\n2".into()));
            editor.update(cx, |editor, cx| editor.run_menu_action(EditorMenuAction::Paste, window, cx));
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| editor.read(cx).text(cx)), "select (1,\n2");
    }

    /// The menu resolves its targets at the click (`posAtCoords`, QE:1272), not at the caret.
    #[gpui_kit::test]
    fn context_menu_reads_the_click_point(cx: &mut gpui_kit::TestAppContext) {
        let (editor, mut cx) = crate::editor::semantic::tests::setup(cx, false, "postgres");
        crate::editor::semantic::tests::type_text(&editor, "SELECT * FROM orders", 0, &mut cx);
        let point = cx.update(|_, cx| {
            let input = editor.read(cx).input.read(cx);
            let bounds = input.range_to_bounds(&(16..16)).expect("laid out");
            gpui_kit::point(bounds.origin.x + gpui_kit::px(1.), bounds.origin.y + bounds.size.height / 2.)
        });
        cx.update(|window, cx| editor.update(cx, |editor, cx| editor.open_context_menu(point, window, cx)));
        cx.run_until_parked();
        let object = cx.update(|_, cx| {
            editor.read(cx).context_menu_snapshot().and_then(|s| s.object.as_ref().map(|o| o.name.clone()))
        });
        assert_eq!(object.as_deref(), Some("orders"), "the table under the click, with the caret at 0");
    }

    fn english(key: &str, args: &[(&str, &str)]) -> String {
        let mut out = key.to_string();
        for (name, value) in args {
            out.push_str(&format!("[{name}={value}]"));
        }
        out
    }

    fn labels(snapshot: &ContextSnapshot) -> Vec<String> {
        context_menu_items(snapshot, &serde_json::Map::new(), &english)
            .into_iter()
            .map(|item| if item.separator { "---".to_string() } else { item.label.to_string() })
            .collect()
    }

    #[test]
    fn rows_follow_vue_order() {
        let snapshot = ContextSnapshot { executable: "select 1".into(), ..Default::default() };
        assert_eq!(
            labels(&snapshot),
            [
                "editor.contextMenu.executeCurrent",
                "settings.shortcutExecuteSqlInNewResultTab",
                "editor.previewChanges",
                "editor.contextMenu.export",
                "contextMenu.viewData",
                "contextMenu.editStructure",
                "contextMenu.viewDdl",
                "editor.contextMenu.expandSelectStar",
                "---",
                "editor.contextMenu.commentSelection",
                "editor.contextMenu.blockCommentSelection",
                "editor.contextMenu.formatSelectionSql",
                "editor.contextMenu.compressSelectionSql",
                "editor.contextMenu.copySelection",
                "editor.contextMenu.screenshotSelection",
                "editor.contextMenu.cutSelection",
                "editor.contextMenu.pasteFromClipboard",
                "editor.contextMenu.sendToAi",
                "editor.contextMenu.uppercaseSelection",
                "editor.contextMenu.lowercaseSelection",
                "editor.contextMenu.convertNamingStyle",
                "editor.contextMenu.delimitedList",
                "editor.contextMenu.addNextSelectionOccurrence",
                "editor.contextMenu.selectAllSelectionOccurrences",
                "---",
                "editor.contextMenu.findReplace",
                "editor.contextMenu.deleteEmptyLines",
                "---",
                "editor.contextMenu.selectAll",
            ]
        );
    }

    #[test]
    fn view_targets_offer_view_actions() {
        let snapshot = ContextSnapshot {
            object: Some(ObjectTarget {
                name: "v".into(),
                database: "d".into(),
                schema: None,
                kind: Some("view".into()),
            }),
            hide_execution_controls: true,
            ..Default::default()
        };
        let rows = labels(&snapshot);
        assert_eq!(
            rows[..4],
            ["contextMenu.viewData", "contextMenu.editView", "contextMenu.viewSource", "contextMenu.viewDdl"]
        );
    }

    /// P3.4 Task 9: Edit Structure is enabled on a table; View DDL needs the hook (R3); a view's Edit
    /// View and View Source are enabled (P3.5 Task 7).
    #[test]
    fn structure_and_ddl_rows_follow_the_hook() {
        let target =
            |kind: &str| ObjectTarget { name: "t".into(), database: "d".into(), schema: None, kind: Some(kind.into()) };
        let disabled = |snapshot: &ContextSnapshot, label: &str| {
            context_menu_items(snapshot, &serde_json::Map::new(), &english)
                .iter()
                .find(|item| item.label.as_ref() == label)
                .map(|item| item.disabled)
        };
        let table = ContextSnapshot { object: Some(target("table")), ..Default::default() };
        assert_eq!(disabled(&table, "contextMenu.editStructure"), Some(false));
        assert_eq!(disabled(&table, "contextMenu.viewDdl"), Some(true), "no hook");
        let hooked = ContextSnapshot { view_ddl_available: true, ..table.clone() };
        assert_eq!(disabled(&hooked, "contextMenu.viewDdl"), Some(false));
        let view = ContextSnapshot { object: Some(target("view")), view_ddl_available: true, ..Default::default() };
        assert_eq!(disabled(&view, "contextMenu.editView"), Some(false));
        assert_eq!(disabled(&view, "contextMenu.viewSource"), Some(false));
        assert_eq!(disabled(&view, "contextMenu.viewDdl"), Some(false));
        assert_eq!(disabled(&view, "contextMenu.editStructure"), None, "a view has no Edit Structure row");
    }

    #[test]
    fn selection_rules() {
        let empty = ContextSnapshot::default();
        let items = context_menu_items(&empty, &serde_json::Map::new(), &english);
        let disabled = |label: &str| items.iter().find(|i| i.label.as_ref() == label).map(|i| i.disabled);
        assert_eq!(disabled("editor.contextMenu.executeCurrent"), Some(true), "nothing to execute");
        assert_eq!(disabled("editor.contextMenu.copySelection"), Some(true));
        assert_eq!(disabled("editor.contextMenu.pasteFromClipboard"), Some(false));
        assert_eq!(disabled("editor.contextMenu.screenshotSelection"), Some(true), "Ruling R5");
        assert_eq!(disabled("editor.contextMenu.selectAll"), Some(false));
    }

    #[test]
    fn dml_detection() {
        assert!(looks_like_dml_statement("  UPDATE t SET a = 1"));
        assert!(!looks_like_dml_statement("select * from t"));
    }

    #[test]
    fn object_target_reads_qualified_names() {
        let target = object_target_at("select * from sales.orders", 20, None, "db", None, &[]).expect("target");
        assert_eq!((target.name.as_str(), target.schema.as_deref()), ("orders", Some("sales")));
        assert!(object_target_at("select * from t", 2, None, "db", None, &[]).is_none(), "a keyword");
    }
}
