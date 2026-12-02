//! Export Structure and Copy Structure As (plan P3.5 Task 7).
//!
//! - Export Structure opens a preview dialog with the portable DDL of every target joined with
//!   `joinExportedDdls`, a Cancel / Copy / Save footer (`SER:129-152`, `:246-264`, `SID:418-443`).
//! - Copy Structure As builds a TSV or Markdown column document of the targets (`SER:154-230`); the
//!   workspace loads the columns and writes the clipboard (`workspace/object_actions/ddl_source.rs`).
//!
//! The target rule (`SEX:41-55`, R15) is [`structure_export_targets`], which P3.8 reuses.

use std::rc::Rc;
use std::time::Duration;

use dbx_core::types::ColumnInfo;
use futures::future::LocalBoxFuture;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    Render, Task, WeakFocusHandle, Window,
};

use super::view_dialog::DdlViewState;
use crate::connection_dialog::modal_queue::{button_frame, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{icon, icon_button, ButtonVariant};
use crate::editor::behavior::EditorBehavior;
use crate::editor::SqlEditor;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::result_pane::spinner;
use crate::query::target::join_templates;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::structure::type_help::gaussdb_m_type_display_name;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::{ds, ds_px};
use crate::workspace::title_bar::Toast;

/// `sm:max-w-[760px]` (`SID:419`).
const DIALOG_WIDTH: f32 = 760.;
/// `min-h-64`.
const PREVIEW_MIN_HEIGHT: f32 = 256.;
/// `max-h-[56vh]`.
const PREVIEW_MAX_VIEWPORT_SHARE: f32 = 0.56;
/// `toast(t("contextMenu.exportStructureCopied"), 2000)` (`SER:250`) and `structureDocCopied` (`SER:220`).
const COPIED_TOAST: Duration = Duration::from_millis(2000);
/// `toast(t("grid.exported"))` (`SER:260`), like the grid export's.
const EXPORTED_TOAST: Duration = Duration::from_millis(2000);
/// `toast(t("grid.exportFailed", ..), 5000)` (`SER:262`).
const FAILED_TOAST: Duration = Duration::from_millis(5000);

// ------------------------------------------------------------------------------------- targets

/// `canStructureExport` (`SEX:33-35`): a table, view or materialized view with a connection and a
/// database.
fn can_structure_export(node: &TreeNode) -> bool {
    matches!(node.node_type, NodeType::Table | NodeType::View | NodeType::MaterializedView)
        && node.connection_id.as_deref().is_some_and(|id| !id.is_empty())
        && node.database.as_deref().is_some_and(|database| !database.is_empty())
}

/// `sidebarStructureExportTargets` (`SEX:41-55`, R15): the selected tables, views and materialized views
/// of any connection when the active row is among them and they are more than one, else the active row
/// alone; nothing when the active row cannot be exported. `selected` is the frozen selection in tree
/// order (`acceptedSelectionIds`); columns and every other kind in it are ignored.
pub fn structure_export_targets(active: &TreeNode, selected: &[TreeNode]) -> Vec<TreeNode> {
    if !can_structure_export(active) {
        return Vec::new();
    }
    let targets: Vec<TreeNode> = selected.iter().filter(|node| can_structure_export(node)).cloned().collect();
    if targets.len() > 1 && targets.iter().any(|node| node.id == active.id) {
        targets
    } else {
        vec![active.clone()]
    }
}

/// `structurePreviewTitle` (`SER:135`): the name of the one target, or the count. `t` translates a key
/// with its arguments.
pub fn export_structure_title(targets: &[TreeNode], t: &dyn Fn(&str, &[(&str, &str)]) -> String) -> String {
    match targets {
        [] => String::new(),
        [only] => t("contextMenu.exportStructurePreviewTitle", &[("name", only.label.as_str())]),
        many => {
            let count = many.len().to_string();
            t("contextMenu.exportStructurePreviewTitleMultiple", &[("count", count.as_str())])
        }
    }
}

/// `structurePreviewDefaultFileName` (`SER:136`).
pub fn export_structure_file_name(targets: &[TreeNode]) -> String {
    match targets {
        [only] => format!("{}.sql", only.label),
        _ => "structures.sql".to_string(),
    }
}

// ------------------------------------------------------------------------------ Copy Structure As

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StructureCopyFormat {
    Tsv,
    Markdown,
}

/// The `contextMenu.structureDoc*` texts of the document (`columnDocHeaders`, `columnDocCells`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructureDocLabels {
    pub table: String,
    pub column: String,
    pub data_type: String,
    pub primary_key: String,
    pub nullable: String,
    pub default: String,
    pub comment: String,
    pub yes: String,
    pub no: String,
}

impl StructureDocLabels {
    pub fn from_i18n(cx: &gpui_kit::App) -> Self {
        let key = |name: &str| t(cx, &format!("contextMenu.structureDoc{name}")).to_string();
        Self {
            table: key("Table"),
            column: key("Column"),
            data_type: key("Type"),
            primary_key: key("PrimaryKey"),
            nullable: key("Nullable"),
            default: key("Default"),
            comment: key("Comment"),
            yes: key("Yes"),
            no: key("No"),
        }
    }

    /// `columnDocHeaders(includeTable)` (`SER:170-173`).
    fn headers(&self, include_table: bool) -> Vec<String> {
        let mut headers = vec![
            self.column.clone(),
            self.data_type.clone(),
            self.primary_key.clone(),
            self.nullable.clone(),
            self.default.clone(),
            self.comment.clone(),
        ];
        if include_table {
            headers.insert(0, self.table.clone());
        }
        headers
    }
}

/// `structureTargetName` (`SER:154-156`).
fn structure_target_name(target: &TreeNode) -> String {
    match target.schema.as_deref() {
        Some(schema) if !schema.is_empty() => format!("{schema}.{}", target.label),
        _ => target.label.clone(),
    }
}

/// `tsvCell` (`SER:162-164`): tabs and line breaks become one space, then trimmed.
fn tsv_cell(value: &str) -> String {
    let flat = value.replace('\t', " ").replace("\r\n", " ").replace('\n', " ");
    js_trim(&flat)
}

/// `markdownCell` (`SER:166-168`): `|` escaped, line breaks become `<br>`, then trimmed.
fn markdown_cell(value: &str) -> String {
    let escaped = value.replace('|', "\\|").replace("\r\n", "<br>").replace('\n', "<br>");
    js_trim(&escaped)
}

fn js_trim(value: &str) -> String {
    crate::connections::js::trim(value).to_string()
}

/// `columnDocCells` (`SER:175-182`): the GaussDB-M type goes through its display name.
fn column_doc_cells(
    target: &TreeNode,
    gaussdb_m: bool,
    column: &ColumnInfo,
    include_table: bool,
    labels: &StructureDocLabels,
) -> Vec<String> {
    let data_type = if gaussdb_m && !column.data_type.is_empty() {
        gaussdb_m_type_display_name(&column.data_type)
    } else {
        column.data_type.clone()
    };
    let yes_no = |flag: bool| if flag { labels.yes.clone() } else { labels.no.clone() };
    let mut cells = vec![
        column.name.clone(),
        data_type,
        yes_no(column.is_primary_key),
        yes_no(column.is_nullable),
        column.column_default.clone().unwrap_or_default(),
        column.comment.clone().unwrap_or_default(),
    ];
    if include_table {
        cells.insert(0, structure_target_name(target));
    }
    cells
}

/// `buildStructureCopyText` (`SER:189-212`): TSV (a Table column when there are several targets) or one
/// Markdown table per target under `### schema.name`; the whole text ends with a newline. `tables` is
/// each target, whether its connection is GaussDB-M, and its columns. Empty without targets.
pub fn structure_copy_text(
    format: StructureCopyFormat,
    tables: &[(TreeNode, bool, Vec<ColumnInfo>)],
    labels: &StructureDocLabels,
) -> String {
    if tables.is_empty() {
        return String::new();
    }
    let include_table = tables.len() > 1;
    match format {
        StructureCopyFormat::Tsv => {
            let mut lines =
                vec![labels.headers(include_table).iter().map(|cell| tsv_cell(cell)).collect::<Vec<_>>().join("\t")];
            for (target, gaussdb_m, columns) in tables {
                for column in columns {
                    let cells = column_doc_cells(target, *gaussdb_m, column, include_table, labels);
                    lines.push(cells.iter().map(|cell| tsv_cell(cell)).collect::<Vec<_>>().join("\t"));
                }
            }
            format!("{}\n", lines.join("\n"))
        }
        StructureCopyFormat::Markdown => {
            let headers = labels.headers(false);
            let blocks: Vec<String> = tables
                .iter()
                .map(|(target, gaussdb_m, columns)| {
                    let mut lines = vec![
                        format!("### {}", markdown_cell(&structure_target_name(target))),
                        String::new(),
                        format!(
                            "| {} |",
                            headers.iter().map(|cell| markdown_cell(cell)).collect::<Vec<_>>().join(" | ")
                        ),
                        format!("| {} |", headers.iter().map(|_| "---").collect::<Vec<_>>().join(" | ")),
                    ];
                    for column in columns {
                        let cells = column_doc_cells(target, *gaussdb_m, column, false, labels);
                        lines.push(format!(
                            "| {} |",
                            cells.iter().map(|cell| markdown_cell(cell)).collect::<Vec<_>>().join(" | ")
                        ));
                    }
                    lines.join("\n")
                })
                .collect();
            format!("{}\n", blocks.join("\n\n"))
        }
    }
}

// --------------------------------------------------------------------------------------- backend

/// What Export Structure and Copy Structure As read: the portable DDL of one target
/// (`getTableDdl(.., portable = true)`, `get_table_export_ddl_core`) and its columns
/// (`getColumns`, `get_columns_core`). Each call connects its target's connection first
/// (`ensureConnected`, `SER:141`, `:185`).
pub trait StructureExportBackend: 'static {
    fn export_ddl(&self, target: &TreeNode) -> LocalBoxFuture<'static, Result<String, String>>;
    fn columns(&self, target: &TreeNode) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>>;
}

/// `view` / `materialized_view` nodes name their object type; a table has none (`SER:115-119`).
fn node_object_type(node: &TreeNode) -> Option<dbx_core::types::ObjectSourceKind> {
    match node.node_type {
        NodeType::View => Some(dbx_core::types::ObjectSourceKind::View),
        NodeType::MaterializedView => Some(dbx_core::types::ObjectSourceKind::MaterializedView),
        _ => None,
    }
}

/// The app's [`StructureExportBackend`]: ensure-connected, the Doris external-catalog branch, then the
/// core call on `services::runtime()`. Errors are scrubbed of the connection's secrets.
pub struct CoreStructureExportBackend {
    services: crate::services::Services,
    executor: crate::query::executor::Executor,
}

impl CoreStructureExportBackend {
    pub fn new(services: crate::services::Services, executor: crate::query::executor::Executor) -> Self {
        Self { services, executor }
    }
}

impl StructureExportBackend for CoreStructureExportBackend {
    fn export_ddl(&self, target: &TreeNode) -> LocalBoxFuture<'static, Result<String, String>> {
        let (services, executor, node) = (self.services.clone(), self.executor.clone(), target.clone());
        Box::pin(async move {
            let connection_id = node.connection_id.clone().unwrap_or_default();
            let database = node.database.clone().unwrap_or_default();
            let schema = node.schema.clone().filter(|schema| !schema.is_empty()).unwrap_or_else(|| database.clone());
            executor.ensure_connected(&connection_id).await?;
            let runtime = crate::services::runtime()?;
            let state = services.state.clone();
            let (catalog, object_type, label) = (node.catalog.clone(), node_object_type(&node), node.label.clone());
            let call = (connection_id.clone(), database, schema);
            let outcome = runtime
                .spawn(async move {
                    use dbx_core::schema as core;
                    let (connection_id, database, schema) = call;
                    if let Some(catalog) =
                        core::resolve_external_doris_catalog(&state, &connection_id, catalog.as_deref()).await
                    {
                        return crate::services::boxed_future(|| {
                            core::get_doris_catalog_table_ddl_core(&state, &connection_id, &catalog, &database, &label)
                        })
                        .await;
                    }
                    crate::services::boxed_future(|| {
                        core::get_table_export_ddl_core(&state, &connection_id, &database, &schema, &label, object_type)
                    })
                    .await
                })
                .await
                .map_err(|error| format!("dbx-core task failed: {error}"))?;
            match outcome {
                Ok(ddl) => Ok(ddl),
                Err(text) => Err(executor.scrub_error(&connection_id, text).await),
            }
        })
    }

    fn columns(&self, target: &TreeNode) -> LocalBoxFuture<'static, Result<Vec<ColumnInfo>, String>> {
        let (services, executor, node) = (self.services.clone(), self.executor.clone(), target.clone());
        Box::pin(async move {
            let connection_id = node.connection_id.clone().unwrap_or_default();
            let database = node.database.clone().unwrap_or_default();
            let schema = node.schema.clone().filter(|schema| !schema.is_empty()).unwrap_or_else(|| database.clone());
            executor.ensure_connected(&connection_id).await?;
            let runtime = crate::services::runtime()?;
            let state = services.state.clone();
            let (catalog, label) = (node.catalog.clone(), node.label.clone());
            let call = (connection_id.clone(), database, schema);
            let outcome = runtime
                .spawn(async move {
                    use dbx_core::schema as core;
                    let (connection_id, database, schema) = call;
                    if let Some(catalog) =
                        core::resolve_external_doris_catalog(&state, &connection_id, catalog.as_deref()).await
                    {
                        return crate::services::boxed_future(|| {
                            core::get_doris_catalog_columns_core(&state, &connection_id, &catalog, &database, &label)
                        })
                        .await;
                    }
                    crate::services::boxed_future(|| {
                        core::get_columns_core(&state, &connection_id, &database, &schema, &label)
                    })
                    .await
                })
                .await
                .map_err(|error| format!("dbx-core task failed: {error}"))?;
            match outcome {
                Ok(columns) => Ok(columns),
                Err(text) => Err(executor.scrub_error(&connection_id, text).await),
            }
        })
    }
}

/// Test seam: when this global is set, the workspace's Export Structure and Copy Structure As read
/// through this backend instead of the core one.
#[derive(Clone)]
pub struct StructureExportTestBackend(pub Rc<dyn StructureExportBackend>);

impl gpui_kit::Global for StructureExportTestBackend {}

// ---------------------------------------------------------------------------------------- dialog

pub enum StructurePreviewEvent {
    Close,
}

/// The Export Structure preview (`SidebarTreeItemDialogs.vue:418-443`): the title, the loading line,
/// the error or the highlighted SQL (a read-only editor), and Cancel, Copy Structure, Save SQL.
pub struct StructurePreviewDialog {
    title: String,
    file_name: String,
    state: DdlViewState,
    editor: Option<Entity<SqlEditor>>,
    load: Task<()>,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
}

impl EventEmitter<StructurePreviewEvent> for StructurePreviewDialog {}

impl StructurePreviewDialog {
    /// `exportStructure` (`SER:129-152`): the dialog opens loading; each target's portable DDL is read in
    /// turn (connecting its connection first), trimmed and joined. The first failure shows its message.
    pub fn new(
        targets: Vec<TreeNode>,
        backend: Rc<dyn StructureExportBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        let title = export_structure_title(&targets, &translate);
        let file_name = export_structure_file_name(&targets);
        let load = cx.spawn_in(window, async move |this, cx| {
            let mut parts = Vec::new();
            let mut outcome = Ok(());
            for target in &targets {
                match backend.export_ddl(target).await {
                    Ok(ddl) => parts.push(js_trim(&ddl)),
                    Err(message) => {
                        outcome = Err(message);
                        break;
                    }
                }
            }
            let result = outcome.map(|()| join_templates(&parts));
            let _ = this.update_in(cx, |this, window, cx| this.finish(result, window, cx));
        });
        Self {
            title,
            file_name,
            state: DdlViewState::Loading,
            editor: None,
            load,
            closed: false,
            focus: cx.focus_handle(),
            restore_focus: None,
        }
    }

    pub fn state(&self) -> &DdlViewState {
        &self.state
    }

    /// `structurePreviewTitle || t("contextMenu.exportStructure")`.
    pub fn title(&self, cx: &gpui_kit::App) -> String {
        if self.title.is_empty() {
            t(cx, "contextMenu.exportStructure").to_string()
        } else {
            self.title.clone()
        }
    }

    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// `:disabled="isLoadingStructurePreview || !structurePreviewSql"` on Copy and Save.
    pub fn actions_disabled(&self) -> bool {
        !matches!(&self.state, DdlViewState::Ready(sql) if !sql.is_empty())
    }

    fn finish(&mut self, outcome: Result<String, String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        match outcome {
            Ok(sql) => {
                if !sql.is_empty() {
                    self.build_editor(&sql, window, cx);
                }
                self.state = DdlViewState::Ready(sql);
            }
            Err(message) => self.state = DdlViewState::Failed(message),
        }
        cx.notify();
    }

    /// The `<pre>` of the highlighted SQL: a read-only editor.
    fn build_editor(&mut self, sql: &str, window: &mut Window, cx: &mut Context<Self>) {
        let behavior =
            cx.try_global::<EditorSettingsView>().map_or_else(EditorBehavior::defaults, EditorBehavior::from_settings);
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::with_behavior(&behavior, window, cx);
            editor.set_read_only(true, cx);
            editor.set_hide_execution_controls(true, cx);
            editor
        });
        editor.update(cx, |editor, cx| editor.set_text(sql, window, cx));
        self.editor = Some(editor);
    }

    /// `copyStructurePreview` (`SER:246-254`): nothing without a text.
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        let DdlViewState::Ready(sql) = &self.state else { return };
        if sql.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(sql.clone()));
        Toast::show(t(cx, "contextMenu.exportStructureCopied"), COPIED_TOAST, cx);
    }

    /// `saveStructurePreview` (`SER:256-264`): the save panel opens with the default file name; a
    /// cancelled panel writes nothing; a written file toasts `grid.exported`, a failure
    /// `grid.exportFailed` (5000 ms).
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let DdlViewState::Ready(sql) = &self.state else { return };
        if sql.is_empty() {
            return;
        }
        let sql = sql.clone();
        let directory = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| std::path::PathBuf::from("."));
        let receiver = cx.prompt_for_new_path(&directory, Some(&self.file_name));
        cx.spawn_in(window, async move |_, cx| {
            let Ok(Ok(Some(path))) = receiver.await else { return };
            let written = match crate::services::runtime() {
                Ok(runtime) => runtime
                    .spawn_blocking(move || std::fs::write(&path, sql).map_err(|error| error.to_string()))
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result),
                Err(message) => Err(message),
            };
            cx.update(|_, cx| match written {
                Ok(()) => Toast::show(t(cx, "grid.exported"), EXPORTED_TOAST, cx),
                Err(message) => {
                    Toast::show(t_args(cx, "grid.exportFailed", &[("message", &message)]), FAILED_TOAST, cx)
                }
            })
            .ok();
        })
        .detach();
    }

    /// Cancel, Escape, the X button, an outside press.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.editor = None;
        self.load = Task::ready(());
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.emit(StructurePreviewEvent::Close);
        cx.notify();
    }

    fn preview_height(&self, text: &str, window: &Window, cx: &gpui_kit::App) -> gpui_kit::Pixels {
        let font_size = self.editor.as_ref().map_or(13., |editor| editor.read(cx).look().font_size);
        let rows = text.lines().count().max(1) as f32;
        let wanted = ds_px(rows * font_size * 1.6 + 24., window);
        let min = ds_px(PREVIEW_MIN_HEIGHT, window);
        let max = (window.viewport_size().height * PREVIEW_MAX_VIEWPORT_SHARE).max(min);
        wanted.max(min).min(max)
    }
}

impl Render for StructurePreviewDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let disabled = self.actions_disabled();
        let entity = cx.entity().downgrade();
        let outside = cx.entity().downgrade();
        let (cancel, close_x, copy, save) =
            (cx.entity().downgrade(), cx.entity().downgrade(), cx.entity().downgrade(), cx.entity().downgrade());
        let min_height = ds(PREVIEW_MIN_HEIGHT);

        let header = v_flex().px_4().child(
            div()
                .debug_selector(|| "structure-preview-title".into())
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(self.title(cx)),
        );

        let body = match self.state.clone() {
            DdlViewState::Loading => h_flex()
                .debug_selector(|| "structure-preview-loading".into())
                .items_center()
                .gap_2()
                .text_size(ds(14.))
                .line_height(ds(20.))
                .text_color(theme.muted_foreground)
                .child(spinner("structure-preview-spinner", 16., theme.muted_foreground))
                .child(t(cx, "contextMenu.exportStructureLoading"))
                .into_any_element(),
            DdlViewState::Failed(message) => div()
                .debug_selector(|| "structure-preview-error".into())
                .text_size(ds(14.))
                .line_height(ds(20.))
                .text_color(theme.destructive)
                .child(message)
                .into_any_element(),
            DdlViewState::Ready(sql) => {
                let frame = div()
                    .debug_selector(|| "structure-preview-sql".into())
                    .relative()
                    .w_full()
                    .overflow_hidden()
                    .rounded(ds(4.))
                    .bg(theme.muted);
                match &self.editor {
                    Some(editor) => frame.h(self.preview_height(&sql, window, cx)).child(editor.clone()),
                    None => frame.min_h(min_height),
                }
                .into_any_element()
            }
        };

        let footer_row = footer(&theme)
            .child(
                button_frame("structure-preview-cancel", ButtonKind::Outline, false, &theme, move |_, window, cx| {
                    let _ = cancel.update(cx, |dialog, cx| dialog.close(window, cx));
                })
                .child(t(cx, "dangerDialog.cancel")),
            )
            .child(
                button_frame("structure-preview-copy", ButtonKind::Outline, disabled, &theme, move |_, _, cx| {
                    let _ = copy.update(cx, |dialog, cx| dialog.copy(cx));
                })
                .gap(ds(6.))
                .child(icon(IconName::Clipboard, 16., theme.foreground))
                .child(t(cx, "contextMenu.copyStructure")),
            )
            .child(
                button_frame("structure-preview-save", ButtonKind::Primary, disabled, &theme, move |_, window, cx| {
                    let _ = save.update(cx, |dialog, cx| dialog.save(window, cx));
                })
                .gap(ds(6.))
                .child(icon(IconName::Upload, 16., theme.primary_foreground))
                .child(t(cx, "contextMenu.saveStructure")),
            );

        let content = v_flex()
            .id("structure-preview-dialog")
            .debug_selector(|| "structure-preview-dialog".into())
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .pt_4()
            .gap_4()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = entity.update(cx, |dialog, cx| dialog.close(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                let covered = overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                if !covered {
                    let _ = outside.update(cx, |dialog, cx| dialog.close(window, cx));
                }
            })
            .child(header)
            // `grid gap-3` body.
            .child(v_flex().px_4().min_w_0().child(body))
            .child(footer_row)
            .child(
                div().absolute().top_2().right_2().child(
                    icon_button("structure-preview-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                        .on_click(move |_, window, cx| {
                            let _ = close_x.update(cx, |dialog, cx| dialog.close(window, cx));
                        }),
                ),
            );

        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("structure-preview-surface")
                .debug_selector(|| "structure-preview-surface".into())
                .relative()
                .w(ds(DIALOG_WIDTH))
                .max_w_full()
                .max_h_full()
                .overflow_hidden()
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .border_1()
                .border_color(with_opacity(theme.border, 1.))
                .rounded(theme.radius_lg)
                .shadow_lg()
                .child(content)
                .focus_trap("structure-preview-trap", &self.focus),
        )
    }
}

/// Opens the preview in the overlay dialog layer of `window`. `None` without targets, without a layer,
/// or while another dialog is open in it (nothing shows).
pub fn open_structure_preview(
    targets: Vec<TreeNode>,
    backend: Rc<dyn StructureExportBackend>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> Option<Entity<StructurePreviewDialog>> {
    if targets.is_empty() {
        return None;
    }
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| StructurePreviewDialog::new(targets, backend, window, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    overlay::show_dialog(dialog.clone().into(), window, cx);
    window.focus(&dialog.read(cx).focus.clone(), cx);
    Some(dialog)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, label: &str, node_type: NodeType) -> TreeNode {
        let mut node = TreeNode::new(id, label, node_type);
        node.connection_id = Some("c1".into());
        node.database = Some("app".into());
        node.schema = Some("public".into());
        node
    }

    fn table(label: &str) -> TreeNode {
        node(&format!("c1:app:public:{label}"), label, NodeType::Table)
    }

    fn ids(nodes: &[TreeNode]) -> Vec<&str> {
        nodes.iter().map(|node| node.label.as_str()).collect()
    }

    /// `sidebarExportRuntime.spec.ts:21`: the frozen selection, the row outside a multi-selection, columns.
    #[test]
    fn structure_export_targets_match_vue() {
        let (a, b, c) = (table("a"), table("b"), table("c"));
        let view = node("c1:app:public:v", "v", NodeType::View);
        let column = node("c1:app:public:a:id", "id", NodeType::Column);
        // The row is among several selected rows: all of them, tables and views alike.
        let all = structure_export_targets(&a, &[a.clone(), b.clone(), view.clone(), column.clone()]);
        assert_eq!(ids(&all), ["a", "b", "v"], "columns are ignored");
        // The row outside the multi-selection: the row only.
        assert_eq!(ids(&structure_export_targets(&c, &[a.clone(), b.clone()])), ["c"]);
        // One selected row: the active row.
        assert_eq!(ids(&structure_export_targets(&a, &[a.clone()])), ["a"]);
        assert_eq!(ids(&structure_export_targets(&a, &[])), ["a"]);
        // A selection of columns around a table row: the row only.
        assert_eq!(ids(&structure_export_targets(&a, &[a.clone(), column.clone()])), ["a"]);
        // The active row cannot be exported.
        assert!(structure_export_targets(&column, &[a.clone(), b.clone()]).is_empty());
        let mut bare = table("x");
        bare.database = None;
        assert!(structure_export_targets(&bare, &[bare.clone(), a.clone()]).is_empty());
        // Any connection counts (R15).
        let mut other = table("o");
        other.connection_id = Some("c2".into());
        assert_eq!(ids(&structure_export_targets(&a, &[a.clone(), other])), ["a", "o"]);
    }

    #[test]
    fn export_title_and_file_name() {
        let translate = |key: &str, args: &[(&str, &str)]| {
            let args: Vec<String> = args.iter().map(|(name, value)| format!("{name}={value}")).collect();
            format!("{key}[{}]", args.join(","))
        };
        let one = [table("users")];
        assert_eq!(export_structure_title(&one, &translate), "contextMenu.exportStructurePreviewTitle[name=users]");
        assert_eq!(export_structure_file_name(&one), "users.sql");
        let two = [table("users"), table("orders")];
        assert_eq!(
            export_structure_title(&two, &translate),
            "contextMenu.exportStructurePreviewTitleMultiple[count=2]"
        );
        assert_eq!(export_structure_file_name(&two), "structures.sql");
    }

    fn labels() -> StructureDocLabels {
        StructureDocLabels {
            table: "Table".into(),
            column: "Column".into(),
            data_type: "Type".into(),
            primary_key: "Primary Key".into(),
            nullable: "Nullable".into(),
            default: "Default".into(),
            comment: "Comment".into(),
            yes: "Yes".into(),
            no: "No".into(),
        }
    }

    fn column(
        name: &str,
        data_type: &str,
        pk: bool,
        nullable: bool,
        default: Option<&str>,
        comment: Option<&str>,
    ) -> ColumnInfo {
        serde_json::from_value(serde_json::json!({
            "name": name, "data_type": data_type, "is_nullable": nullable, "column_default": default,
            "is_primary_key": pk, "extra": null, "comment": comment,
            "numeric_precision": null, "numeric_scale": null, "character_maximum_length": null,
        }))
        .expect("column")
    }

    #[test]
    fn tsv_copy_matches_vue() {
        let users = table("users");
        let columns = vec![
            column("id", "int", true, false, None, None),
            column("note", "text", false, true, Some("a\tb"), Some("line1\r\nline2\nline3  ")),
        ];
        let text = structure_copy_text(StructureCopyFormat::Tsv, &[(users.clone(), false, columns.clone())], &labels());
        let expected = "Column\tType\tPrimary Key\tNullable\tDefault\tComment\n\
                        id\tint\tYes\tNo\t\t\n\
                        note\ttext\tNo\tYes\ta b\tline1 line2 line3\n";
        assert_eq!(text, expected);
        // Two tables add the Table column, `schema.name`.
        let orders = table("orders");
        let two = structure_copy_text(
            StructureCopyFormat::Tsv,
            &[(users, false, columns), (orders, false, vec![column("id", "int", true, false, None, None)])],
            &labels(),
        );
        let lines: Vec<&str> = two.lines().collect();
        assert_eq!(lines[0], "Table\tColumn\tType\tPrimary Key\tNullable\tDefault\tComment");
        assert_eq!(lines[1], "public.users\tid\tint\tYes\tNo\t\t");
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[3], "public.orders\tid\tint\tYes\tNo\t\t");
        assert!(two.ends_with('\n') && !two.ends_with("\n\n"));
    }

    #[test]
    fn markdown_copy_matches_vue() {
        let users = table("users");
        let orders = table("orders");
        let text = structure_copy_text(
            StructureCopyFormat::Markdown,
            &[
                (users, false, vec![column("a|b", "int", true, false, None, Some("x\ny"))]),
                (orders, false, vec![column("id", "int", false, true, Some("0"), None)]),
            ],
            &labels(),
        );
        let expected = "### public.users\n\
                        \n\
                        | Column | Type | Primary Key | Nullable | Default | Comment |\n\
                        | --- | --- | --- | --- | --- | --- |\n\
                        | a\\|b | int | Yes | No |  | x<br>y |\n\
                        \n\
                        ### public.orders\n\
                        \n\
                        | Column | Type | Primary Key | Nullable | Default | Comment |\n\
                        | --- | --- | --- | --- | --- | --- |\n\
                        | id | int | No | Yes | 0 |  |\n";
        assert_eq!(text, expected);
        // A schema-less target is named by its label alone.
        let mut bare = table("t");
        bare.schema = None;
        let single = structure_copy_text(StructureCopyFormat::Markdown, &[(bare, false, vec![])], &labels());
        assert!(single.starts_with("### t\n"), "{single}");
    }

    #[test]
    fn gaussdb_m_types_displayed() {
        let users = table("users");
        let columns = vec![column("id", "int4", true, false, None, None)];
        let plain =
            structure_copy_text(StructureCopyFormat::Tsv, &[(users.clone(), false, columns.clone())], &labels());
        let shown = structure_copy_text(StructureCopyFormat::Tsv, &[(users, true, columns)], &labels());
        let expected_type = gaussdb_m_type_display_name("int4");
        assert!(plain.contains("\tint4\t"));
        assert!(shown.contains(&format!("\t{expected_type}\t")) && !shown.contains("int4"), "{shown}");
    }

    #[test]
    fn no_targets_copies_nothing() {
        assert_eq!(structure_copy_text(StructureCopyFormat::Tsv, &[], &labels()), "");
        assert_eq!(structure_copy_text(StructureCopyFormat::Markdown, &[], &labels()), "");
    }
}
