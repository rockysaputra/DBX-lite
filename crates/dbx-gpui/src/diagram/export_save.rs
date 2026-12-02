//! `exportDiagram(format)` (`SDD:1897-1955`, plan P4.5 Task 7): builds the content, asks for the destination with
//! the native save panel, writes it and toasts. The panel has no extension filter in GPUI (R10, a gap row). The
//! content is built and written on the runtime's blocking pool (`services::runtime()`), never on the UI thread.
//! Nothing here logs: a log line could only carry paths.
//!
//! SVG and PNG draw the canvas-visible tables and relationships and the visible layers; JSON, DBML and Mermaid use
//! the visible tables and relationships (search and scope filtered, hidden layers included).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::{AsyncApp, Context, Window};

use super::dialog::{DiagramDialog, DiagramExportFormat};
use super::export_png::svg_to_png;
use super::export_svg::{current_diagram_svg, ExportState};
use super::export_text::{
    build_diagram_dbml, build_diagram_json, build_diagram_mermaid, diagram_export_file_name, iso_utc_millis,
    JsonSnapshot,
};
use super::layout::Positions;
use super::model::{CustomRelationship, DiagramLayer, DiagramRelationship, DiagramTable};
use super::storage::{load_match_ids, DiagramScope, MatchKind};
use crate::i18n::{t, t_args};
use crate::services;
use crate::workspace::title_bar::Toast;

/// `toast(.., 5000)`: the failure toast.
const FAILED_TOAST_MS: u64 = 5_000;
/// `useToast` default duration.
const EXPORTED_TOAST_MS: u64 = 2_000;
/// `svgToPngBlob(svg, 2)`.
const PNG_SCALE: f64 = 2.;

/// An owned copy of everything `exportDiagram` reads, taken on the UI thread by `DiagramDialog::export_parts`.
pub(super) struct ExportParts {
    pub connection_name: String,
    pub database: String,
    pub schema_aware: bool,
    /// `effectiveSchemaKey`.
    pub schema_key: String,
    pub multi_schema: bool,
    /// `tables.value`: the heights of the layers' members.
    pub all_tables: Vec<DiagramTable>,
    /// `visibleTables` and `visibleRelationships`.
    pub tables: Vec<DiagramTable>,
    pub relationships: Vec<DiagramRelationship>,
    /// `canvasVisibleTables` and `canvasVisibleRelationships`.
    pub canvas_tables: Vec<DiagramTable>,
    pub canvas_relationships: Vec<DiagramRelationship>,
    pub positions: Positions,
    pub layers: Vec<DiagramLayer>,
    pub custom: Vec<CustomRelationship>,
    pub scope: Option<DiagramScope>,
}

/// `exportFormatLabel` keys (`SDD:1897`).
fn label_key(format: DiagramExportFormat) -> &'static str {
    match format {
        DiagramExportFormat::Svg => "diagram.exportSvg",
        DiagramExportFormat::Png => "diagram.exportPng",
        DiagramExportFormat::Json => "diagram.exportJson",
        DiagramExportFormat::Dbml => "diagram.exportDbml",
        DiagramExportFormat::Mermaid => "diagram.exportMermaid",
    }
}

/// The scope in the file name: `{database}-{schemaKey}` for schema-aware drivers with a key, else the database
/// (`SDD:1899`).
fn scope_name(parts: &ExportParts) -> String {
    if parts.schema_aware && !parts.schema_key.is_empty() {
        format!("{}-{}", parts.database, parts.schema_key)
    } else {
        parts.database.clone()
    }
}

/// The directory the save panel starts in.
fn panel_directory() -> PathBuf {
    dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."))
}

fn now_unix_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// Runs `work` on the runtime's blocking pool.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let handle = services::runtime()?.spawn_blocking(work);
    handle.await.map_err(|error| error.to_string())?
}

/// The bytes the chosen format writes. CPU only: runs on the blocking pool.
fn build_content(
    parts: &ExportParts,
    format: DiagramExportFormat,
    exported_at: &str,
    match_confirms: &[String],
    match_ignores: &[String],
) -> Result<Vec<u8>, String> {
    let svg = || {
        let waypoints = BTreeMap::new();
        current_diagram_svg(&ExportState {
            all_tables: &parts.all_tables,
            canvas_tables: &parts.canvas_tables,
            canvas_relationships: &parts.canvas_relationships,
            positions: &parts.positions,
            layers: &parts.layers,
            multi_schema: parts.multi_schema,
            waypoints: &waypoints,
        })
    };
    match format {
        DiagramExportFormat::Svg => Ok(svg().into_bytes()),
        DiagramExportFormat::Png => svg_to_png(&svg(), PNG_SCALE).map(|png| png.bytes),
        DiagramExportFormat::Json => Ok(build_diagram_json(&JsonSnapshot {
            connection_name: &parts.connection_name,
            database: &parts.database,
            schema_key: &parts.schema_key,
            exported_at,
            tables: &parts.tables,
            relationships: &parts.relationships,
            positions: &parts.positions,
            layers: &parts.layers,
            custom: &parts.custom,
            match_confirms,
            match_ignores,
        })
        .into_bytes()),
        DiagramExportFormat::Dbml => Ok(build_diagram_dbml(&parts.tables, &parts.relationships).into_bytes()),
        DiagramExportFormat::Mermaid => Ok(build_diagram_mermaid(&parts.tables, &parts.relationships).into_bytes()),
    }
}

/// Builds, asks for the path and writes. `Ok(false)` is a cancelled panel (`if (!saved) return`).
async fn export_to_file(parts: ExportParts, format: DiagramExportFormat, cx: &mut AsyncApp) -> Result<bool, String> {
    let default_name = diagram_export_file_name(&parts.connection_name, &scope_name(&parts), false, format);
    // `matchConfirms` and `matchIgnores` are stored rows read only for the JSON export.
    let (confirms, ignores) = match (&parts.scope, format) {
        (Some(scope), DiagramExportFormat::Json) => {
            let scope = scope.clone();
            let (confirms, ignores) = cx.update(|cx| {
                (load_match_ids(MatchKind::Confirms, &scope, cx), load_match_ids(MatchKind::Ignores, &scope, cx))
            });
            (confirms.await, ignores.await)
        }
        _ => (Vec::new(), Vec::new()),
    };
    let exported_at = iso_utc_millis(now_unix_ms());
    let bytes = blocking(move || build_content(&parts, format, &exported_at, &confirms, &ignores)).await?;

    let receiver = cx.update(|cx| cx.prompt_for_new_path(&panel_directory(), Some(&default_name)));
    let path = match receiver.await {
        Ok(Ok(Some(path))) => path,
        Ok(Ok(None)) | Err(_) => return Ok(false),
        Ok(Err(error)) => return Err(error.to_string()),
    };
    blocking(move || std::fs::write(path, bytes).map_err(|error| error.to_string())).await?;
    Ok(true)
}

impl DiagramDialog {
    /// `exportDiagram(format)` (`SDD:1897`): a cancelled panel writes nothing and toasts nothing; success toasts
    /// `diagram.exportedFormat` with the format's label, any failure `diagram.exportFailed` for 5000 ms.
    pub(super) fn export_diagram(&mut self, format: DiagramExportFormat, _window: &mut Window, cx: &mut Context<Self>) {
        let parts = self.export_parts();
        let label = t(cx, label_key(format)).to_string();
        cx.spawn(async move |this, cx| {
            let outcome = export_to_file(parts, format, cx).await;
            let (message, ms) = match outcome {
                Ok(true) => {
                    (cx.update(|cx| t_args(cx, "diagram.exportedFormat", &[("format", &label)])), EXPORTED_TOAST_MS)
                }
                Ok(false) => return,
                Err(error) => (
                    cx.update(|cx| t_args(cx, "diagram.exportFailed", &[("format", &label), ("message", &error)])),
                    FAILED_TOAST_MS,
                ),
            };
            let message = message.to_string();
            let shown = this.update(cx, |dialog, cx| dialog.toast(message.clone(), ms, cx));
            if shown.is_err() {
                // The dialog entity is gone (the workspace was torn down): still tell the user.
                cx.update(|cx| Toast::show(message.into(), std::time::Duration::from_millis(ms), cx));
            }
        })
        .detach();
    }
}
