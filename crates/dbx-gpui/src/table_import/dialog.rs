//! `components/import/TableImportDialog.vue` (TID): the import wizard dialog, up to its Options step.
//!
//! The entity owns the pure [`ImportWizard`] and [`ImportRun`] of `model.rs`; this file runs the loads
//! on the backend and applies each answer with the request id the model handed out, so an older answer
//! never replaces a newer selection (Review Focus 1). The loads are GPUI tasks over
//! `TableImportBackend` futures, which run on `services::runtime()` and never block the UI thread.
//!
//! Layout (TID:1099-1171): a `sm:max-w-[980px]` frame, the title, a scrolling body (the target line,
//! the batch chips, the stepper, the step) and the pinned footer. The Mapping, Review and Execution
//! steps and their footer buttons come with the later tasks of the plan.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_core::table_import::{TableImportJsonShape, TableImportSourceFormat, TableImportTextEncoding};
use futures::future::{Either, LocalBoxFuture};
use futures::FutureExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, AnyElement, App, AsyncApp, Context, Entity, EventEmitter, FontWeight, IntoElement,
    PathPromptOptions, Render, SharedString, Subscription, Task, WeakEntity, Window,
};

use super::backend::TableImportBackend;
use super::model::{
    detect_format, source_display_name, BatchTaskStatus, ColumnsError, EncodingReload, ImportRun, ImportWizard, Load,
    TableImportPrefill, TargetMode, WizardStep, ENCODING_OPTIONS, FORMAT_OPTIONS, PREVIEW_RELOAD_DEBOUNCE_MS,
    TARGET_COLUMNS_TIMEOUT_KEY, TARGET_COLUMNS_TIMEOUT_MS,
};
use super::steps::{lucide, md_button, xs, JSON_SHAPES};
use crate::connection_dialog::widgets::ButtonVariant;
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent, TriggerStyle};
use crate::widgets::wizard_steps::{step_states, wizard_steps};
use crate::workspace::metrics::{ds, ds_px};

/// `sm:max-w-[980px]`.
pub const TABLE_IMPORT_DIALOG_WIDTH: f32 = 980.;

/// What the dialog asks of the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TableImportEvent {
    /// Close, Cancel or Done (`open = false`).
    Close,
    /// A finished import: the workspace refreshes the target (`connectionStore.invalidateMetadataCache`).
    Imported { connection_id: String, database: String, schema: Option<String>, tables: Vec<String>, created: bool },
}

// ---------------------------------------------------------------------- select keys

pub(super) fn format_key(format: TableImportSourceFormat) -> &'static str {
    match format {
        TableImportSourceFormat::Csv => "csv",
        TableImportSourceFormat::Tsv => "tsv",
        TableImportSourceFormat::Delimited => "delimited",
        TableImportSourceFormat::Json => "json",
        TableImportSourceFormat::Excel => "excel",
        TableImportSourceFormat::Sql => "sql",
    }
}

fn parse_format(key: &str) -> Option<TableImportSourceFormat> {
    FORMAT_OPTIONS.iter().map(|(format, _, _)| *format).find(|format| format_key(*format) == key)
}

fn encoding_key(encoding: TableImportTextEncoding) -> &'static str {
    match encoding {
        TableImportTextEncoding::Auto => "auto",
        TableImportTextEncoding::Utf8 => "utf8",
        TableImportTextEncoding::Gbk => "gbk",
        TableImportTextEncoding::Utf16Le => "utf16Le",
        TableImportTextEncoding::Utf16Be => "utf16Be",
    }
}

fn parse_encoding(key: &str) -> Option<TableImportTextEncoding> {
    ENCODING_OPTIONS.iter().map(|(encoding, _)| *encoding).find(|encoding| encoding_key(*encoding) == key)
}

fn shape_key(shape: TableImportJsonShape) -> &'static str {
    match shape {
        TableImportJsonShape::Auto => "auto",
        TableImportJsonShape::Objects => "objects",
        TableImportJsonShape::Arrays => "arrays",
    }
}

fn parse_shape(key: &str) -> Option<TableImportJsonShape> {
    JSON_SHAPES.iter().map(|(shape, _)| *shape).find(|shape| shape_key(*shape) == key)
}

/// `encodingLabel` (TID:319-321): the option's label, `Auto` for an unknown value.
pub(super) fn encoding_label(cx: &App, encoding: TableImportTextEncoding) -> String {
    let key = ENCODING_OPTIONS
        .iter()
        .find(|(option, _)| *option == encoding)
        .map_or("tableImport.encodingAuto", |(_, key)| *key);
    t(cx, key).to_string()
}

/// How a batch preparation ended early.
enum BatchStop {
    /// A newer load replaced it: nothing is applied.
    Stale,
    Failed(String),
}

/// The connection's current saved config (`store.getConfig(prefillConnectionId)`, `TID:788`).
pub type ConfigLookup = Rc<dyn Fn(&gpui_kit::App) -> Option<ConnectionConfig>>;

pub struct TableImportDialog {
    pub(super) wizard: ImportWizard,
    pub(super) run: ImportRun,
    pub(super) backend: Rc<dyn TableImportBackend>,
    pub(super) config: Option<ConnectionConfig>,
    /// Re-reads the config at Start, so a read-only switch after the dialog opened is honoured.
    pub(super) config_lookup: Option<ConfigLookup>,
    /// `selectedConnection?.name` for the target line.
    pub(super) connection_name: String,
    /// The 250 ms preview reload (`previewReloadTimer`); a new one replaces it.
    preview_timer: Option<Task<()>>,
    /// The mapping step's preview table keeps its sticky header against this handle.
    pub(super) preview_scroll: gpui_kit::ScrollHandle,
    /// Start was pressed and the unlock prompt (or the run's setup) is still open.
    pub(super) starting: bool,
    /// Bumped by every run; an answer of an older one is dropped.
    pub(super) run_epoch: u64,
    /// `startImportElapsedClock`: the 100 ms ticker (dropped when the run ends) and what it counts.
    pub(super) clock: Option<Task<()>>,
    pub(super) clock_ticks: u64,
    pub(super) run_started: Option<std::time::Instant>,
    /// The mapping step's row controls.
    pub(super) mapping: super::mapping::MappingRows,
    pub(super) batch_size_input: Entity<InputState>,
    pub(super) import_mode_select: Entity<SearchableSelect>,
    pub(super) table_name_input: Entity<InputState>,
    pub(super) delimiter_input: Entity<InputState>,
    pub(super) preview_limit_input: Entity<InputState>,
    pub(super) title_row_input: Entity<InputState>,
    pub(super) data_start_row_input: Entity<InputState>,
    pub(super) last_data_row_input: Entity<InputState>,
    pub(super) format_select: Entity<SearchableSelect>,
    pub(super) encoding_select: Entity<SearchableSelect>,
    pub(super) json_shape_select: Entity<SearchableSelect>,
    pub(super) sheet_select: Entity<SearchableSelect>,
    pub(super) table_select: Entity<SearchableSelect>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<TableImportEvent> for TableImportDialog {}

/// A `Select` trigger of the options step: `h-8 text-xs`, the non-searchable reka list.
fn option_select(
    id: &'static str,
    placeholder: SharedString,
    mono: bool,
    searchable: bool,
    window: &mut Window,
    cx: &mut Context<TableImportDialog>,
) -> Entity<SearchableSelect> {
    let search_placeholder =
        if searchable { t(cx, "tableImport.searchExistingTables") } else { SharedString::default() };
    let empty = t(cx, "tableImport.noTables");
    let loading = t(cx, "tableImport.loadingTables");
    cx.new(|cx| {
        let mut select = SearchableSelect::new(id, placeholder, search_placeholder, empty, loading, window, cx);
        select.set_searchable(searchable);
        select.set_outline(true);
        select.set_trigger_style(Some(TriggerStyle {
            height: 32.,
            width: 0.,
            padding_x: 10.,
            text_size: 12.,
            radius: 6.,
            mono,
        }));
        select
    })
}

fn labelled(
    select: &Entity<SearchableSelect>,
    options: Vec<(String, SharedString)>,
    cx: &mut Context<TableImportDialog>,
) {
    let labels: Vec<(String, String)> = options.iter().map(|(key, label)| (key.clone(), label.to_string())).collect();
    let keys: Vec<String> = options.into_iter().map(|(key, _)| key).collect();
    select.update(cx, |select, cx| {
        select.set_options(keys, cx);
        select.set_display_name(
            Rc::new(move |key| {
                labels.iter().find(|(k, _)| k == key).map_or_else(|| key.to_string(), |(_, label)| label.clone())
            }),
            cx,
        );
    });
}

impl TableImportDialog {
    /// A dialog opened with `prefill` (Vue's `watch(open, .., { immediate: true })`, TID:1047-1059):
    /// the state resets, the existing target's columns and the type options load.
    pub fn new(
        prefill: TableImportPrefill,
        config: Option<ConnectionConfig>,
        backend: Rc<dyn TableImportBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let wizard = ImportWizard::new(prefill, config.as_ref());
        let mut subscriptions = Vec::new();

        let table_name_input = cx.new(|cx| InputState::new(window, cx));
        subscriptions.push(cx.subscribe(&table_name_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                this.set_new_table_name(&text, cx);
            }
        }));
        let delimiter = wizard.delimiter.clone();
        let delimiter_input = cx.new(|cx| InputState::new(window, cx).default_value(delimiter));
        subscriptions.push(cx.subscribe(&delimiter_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                this.set_delimiter(&text, cx);
            }
        }));
        let mut number_input = |value: usize, apply: fn(&mut Self, usize, &mut Context<Self>)| {
            let input = cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()));
            subscriptions.push(cx.subscribe(&input, move |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    if let Ok(number) = input.read(cx).value().trim().parse::<usize>() {
                        apply(this, number, cx);
                    }
                }
            }));
            input
        };
        let preview_limit_input = number_input(wizard.preview_limit, Self::set_preview_limit);
        let title_row_input = number_input(wizard.title_row, Self::set_title_row);
        let data_start_row_input = number_input(wizard.data_start_row, Self::set_data_start_row);
        let last_data_row_input = number_input(wizard.last_data_row, Self::set_last_data_row);

        let format_select =
            option_select("table-import-format-select", SharedString::default(), false, false, window, cx);
        let format_options =
            FORMAT_OPTIONS.iter().map(|(format, label, _)| (format_key(*format).to_string(), t(cx, label))).collect();
        labelled(&format_select, format_options, cx);
        let encoding_select =
            option_select("table-import-encoding-select", SharedString::default(), false, false, window, cx);
        let encoding_options = ENCODING_OPTIONS
            .iter()
            .map(|(encoding, label)| (encoding_key(*encoding).to_string(), t(cx, label)))
            .collect();
        labelled(&encoding_select, encoding_options, cx);
        let json_shape_select =
            option_select("table-import-json-shape-select", SharedString::default(), false, false, window, cx);
        let shape_options =
            JSON_SHAPES.iter().map(|(shape, label)| (shape_key(*shape).to_string(), t(cx, label))).collect();
        labelled(&json_shape_select, shape_options, cx);
        let sheet_placeholder = t(cx, "tableImport.firstSheet");
        let sheet_select = option_select("table-import-sheet-select", sheet_placeholder, false, false, window, cx);
        let table_placeholder = t(cx, "tableImport.noExistingTarget");
        let table_select = option_select("table-import-table-select", table_placeholder, true, true, window, cx);

        subscriptions.push(cx.subscribe(&format_select, |this, _, event: &SearchableSelectEvent, cx| {
            if let SearchableSelectEvent::Selected(key) = event {
                if let Some(format) = parse_format(key) {
                    this.set_source_format(format, cx);
                }
            }
        }));
        subscriptions.push(cx.subscribe(&encoding_select, |this, _, event: &SearchableSelectEvent, cx| {
            if let SearchableSelectEvent::Selected(key) = event {
                if let Some(encoding) = parse_encoding(key) {
                    this.set_text_encoding(encoding, cx);
                }
            }
        }));
        subscriptions.push(cx.subscribe(&json_shape_select, |this, _, event: &SearchableSelectEvent, cx| {
            if let SearchableSelectEvent::Selected(key) = event {
                if let Some(shape) = parse_shape(key) {
                    this.set_json_shape(shape, cx);
                }
            }
        }));
        subscriptions.push(cx.subscribe(&sheet_select, |this, _, event: &SearchableSelectEvent, cx| {
            if let SearchableSelectEvent::Selected(sheet) = event {
                this.set_selected_sheet(sheet, cx);
            }
        }));
        subscriptions.push(cx.subscribe(&table_select, |this, _, event: &SearchableSelectEvent, cx| {
            if let SearchableSelectEvent::Selected(table) = event {
                this.select_existing_table(table, cx);
            }
        }));

        let batch_size = wizard.batch_size.to_string();
        let batch_size_input = cx.new(|cx| InputState::new(window, cx).default_value(batch_size));
        subscriptions.push(cx.subscribe(&batch_size_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                this.wizard.set_batch_size_text(&text);
                cx.notify();
            }
        }));
        let import_mode_select =
            option_select("table-import-mode-select", SharedString::default(), false, false, window, cx);
        let mode_options = vec![
            ("append".to_string(), t(cx, "tableImport.append")),
            ("truncate".to_string(), t(cx, "tableImport.truncate")),
        ];
        labelled(&import_mode_select, mode_options, cx);
        subscriptions.push(cx.subscribe(&import_mode_select, |this, _, event: &SearchableSelectEvent, cx| {
            if let SearchableSelectEvent::Selected(key) = event {
                this.wizard.set_import_mode(key == "truncate");
                cx.notify();
            }
        }));

        let connection_name = config.as_ref().map(|config| config.name.clone()).unwrap_or_default();
        let mut dialog = Self {
            starting: false,
            run_epoch: 0,
            clock: None,
            clock_ticks: 0,
            run_started: None,
            mapping: Default::default(),
            batch_size_input,
            import_mode_select,
            wizard,
            run: ImportRun::default(),
            backend,
            config,
            config_lookup: None,
            connection_name,
            preview_timer: None,
            preview_scroll: gpui_kit::ScrollHandle::new(),
            table_name_input,
            delimiter_input,
            preview_limit_input,
            title_row_input,
            data_start_row_input,
            last_data_row_input,
            format_select,
            encoding_select,
            json_shape_select,
            sheet_select,
            table_select,
            _subscriptions: subscriptions,
        };
        dialog.load_target_columns(cx);
        dialog.load_data_types(cx);
        dialog
    }

    pub fn wizard(&self) -> &ImportWizard {
        &self.wizard
    }

    pub fn run(&self) -> &ImportRun {
        &self.run
    }

    /// `selectedSourceName` (TID:210-214).
    pub(super) fn selected_source_name(&self) -> String {
        self.wizard.selected_source.as_deref().map(source_display_name).unwrap_or_default()
    }

    /// The Next button's state (TID:1612): `!canGoNext || loadingPreview` disables it.
    pub fn next_enabled(&self) -> bool {
        self.wizard.can_go_next() && !self.wizard.loading_preview
    }

    /// Close, Cancel and the X. Vue disables Cancel while running and the plan's R3 makes Esc, X and
    /// the backdrop ignore a run too.
    pub fn request_close(&mut self, cx: &mut Context<Self>) {
        if !self.can_close() {
            return;
        }
        cx.emit(TableImportEvent::Close);
    }

    // ------------------------------------------------------------------ the connection

    /// The workspace's lookup of the connection's saved config, read again at Start.
    pub fn set_config_lookup(&mut self, lookup: ConfigLookup) {
        self.config_lookup = Some(lookup);
    }

    /// The config the unlock gate reads (`TID:788`): the lookup's current one, else the one from open.
    pub(crate) fn current_config(&self, cx: &gpui_kit::App) -> Option<ConnectionConfig> {
        match &self.config_lookup {
            Some(lookup) => lookup(cx),
            None => self.config.clone(),
        }
    }

    /// `store.ensureConnected(connectionId)`; without a config there is nothing to connect.
    fn connect(&self) -> LocalBoxFuture<'static, Result<(), String>> {
        match self.config.clone() {
            Some(config) => self.backend.ensure_connected(config),
            None => futures::future::ready(Ok(())).boxed_local(),
        }
    }

    // ------------------------------------------------------------------ the loads

    /// `loadExistingTables` (TID:498-518), started by entering the options step (TID:1063-1066).
    fn load_existing_tables(&mut self, cx: &mut Context<Self>) {
        if !self.wizard.should_load_existing_tables() {
            return;
        }
        let id = self.wizard.begin(Load::ExistingTables);
        let connect = self.connect();
        let backend = self.backend.clone();
        let prefill = self.wizard.prefill.clone();
        let schema = self.wizard.target_schema.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = async {
                connect.await?;
                backend.list_tables(prefill.connection_id, prefill.database, schema).await
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                this.wizard.finish_existing_tables(id, result);
                cx.notify();
            });
        })
        .detach();
    }

    /// `loadTargetColumns` (TID:519-555): the existing target's columns, with a 15 s timeout.
    pub fn load_target_columns(&mut self, cx: &mut Context<Self>) {
        let Some((id, table)) = self.wizard.begin_target_columns() else {
            cx.notify();
            return;
        };
        let connect = self.connect();
        let backend = self.backend.clone();
        let prefill = self.wizard.prefill.clone();
        let schema = self.wizard.target_schema.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = columns_with_timeout(connect, backend, prefill, schema, table.clone(), cx).await;
            let _ = this.update(cx, |this, cx| {
                this.wizard.finish_target_columns(id, &table, result);
                cx.notify();
            });
        })
        .detach();
    }

    /// The Retry button of the error banner (TID:1573-1579, `loadTargetColumns()`); the banner shows it
    /// only for an existing target that is neither loading nor ready.
    pub fn retry_target_columns(&mut self, cx: &mut Context<Self>) {
        self.load_target_columns(cx);
    }

    /// `dataTypeOptions` (TID:157): the server's types, the static list of the target's engine
    /// (`structure::data_types`), then the values in use, deduplicated case-insensitively.
    pub fn data_type_options(&self) -> Vec<String> {
        self.wizard.data_type_options()
    }

    /// `loadDataTypeOptions` (TID:473-497): only a create target lists the server's types.
    fn load_data_types(&mut self, cx: &mut Context<Self>) {
        let id = self.wizard.begin(Load::DataTypes);
        if !self.wizard.should_load_data_types() {
            cx.notify();
            return;
        }
        let connect = self.connect();
        let backend = self.backend.clone();
        let prefill = self.wizard.prefill.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = async {
                connect.await?;
                backend.data_types(prefill.connection_id, prefill.database).await
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                this.wizard.finish_data_types(id, result);
                cx.notify();
            });
        })
        .detach();
    }

    /// Starts `loadPreview` (TID:564-587) over the selected source; `None` without one. The task ends
    /// when the answer is applied (or dropped as stale).
    fn start_preview(&mut self, cx: &mut Context<Self>) -> Option<Task<()>> {
        let path = self.wizard.selected_source.clone()?;
        let id = self.wizard.begin(Load::Preview);
        let sheet = self.wizard.selected_sheet.clone();
        let request = self.wizard.preview_request(&path, self.wizard.source_format, &sheet);
        let future = self.backend.preview(request);
        cx.notify();
        Some(cx.spawn(async move |this, cx| {
            let result = future.await;
            let _ = this.update(cx, |this, cx| {
                this.wizard.finish_preview(id, result);
                cx.notify();
            });
        }))
    }

    /// The Load / Reload Preview button and the debounce (TID:564).
    pub fn load_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(task) = self.start_preview(cx) {
            task.detach();
        }
    }

    /// `schedulePreviewReload` (TID:993-1000): 250 ms after the last change of a parse option.
    fn schedule_preview_reload(&mut self, cx: &mut Context<Self>) {
        if self.wizard.should_schedule_preview_reload() {
            self.restart_preview_timer(cx);
        } else if self.wizard.should_schedule_batch_reload() {
            self.restart_batch_timer(cx);
        }
    }

    /// Safer than Vue (parity-gaps "Batch parse options"): a batch's previews and mappings follow every
    /// parse option, not the encoding alone, so the run parses what the previews showed.
    fn restart_batch_timer(&mut self, cx: &mut Context<Self>) {
        self.preview_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(PREVIEW_RELOAD_DEBOUNCE_MS)).await;
            let _ = this.update(cx, |this, cx| this.reload_batch_previews(false, cx));
        }));
    }

    fn restart_preview_timer(&mut self, cx: &mut Context<Self>) {
        self.preview_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(PREVIEW_RELOAD_DEBOUNCE_MS)).await;
            let _ = this.update(cx, |this, cx| this.load_preview(cx));
        }));
    }

    /// `reloadBatchPreviewsForEncoding` (TID:1015-1048): every text source's preview again.
    fn reload_batch_previews_for_encoding(&mut self, cx: &mut Context<Self>) {
        self.reload_batch_previews(true, cx);
    }

    /// Every source's preview again; `text_only` skips the sources an encoding does not touch.
    fn reload_batch_previews(&mut self, text_only: bool, cx: &mut Context<Self>) {
        if !self.wizard.is_batch() || self.wizard.running {
            return;
        }
        let id = self.wizard.begin(Load::BatchEncoding);
        let backend = self.backend.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = reload_batch(&this, cx, backend, id, text_only).await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => this.wizard.finish_batch_encoding(id, Ok(())),
                    Err(BatchStop::Failed(message)) => this.wizard.finish_batch_encoding(id, Err(message)),
                    Err(BatchStop::Stale) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `prepareBatchSources` (TID:630-683): one preview per source, one task per Excel sheet.
    fn prepare_batch_sources(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        let formats: Vec<TableImportSourceFormat> = paths.iter().map(|path| detect_format(path)).collect();
        self.wizard.begin_batch_prepare(&formats);
        // A newer preparation (or any preview load) makes this one stale.
        let id = self.wizard.begin(Load::Preview);
        let backend = self.backend.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = prepare_batch(&this, cx, backend, id, &paths, &formats).await;
            let _ = this.update(cx, |this, cx| {
                if this.wizard.is_current(Load::Preview, id) {
                    match result {
                        Ok(()) => this.wizard.finish_batch(Ok(())),
                        Err(BatchStop::Failed(message)) => this.wizard.finish_batch(Err(message)),
                        Err(BatchStop::Stale) => return,
                    }
                    this.after_step_change(cx);
                }
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------ the source

    /// `selectFile` (TID:685-705): the open panel; many files only in create mode. GPUI's panel takes no
    /// extension filter (the parity-gaps row).
    pub fn browse(&mut self, cx: &mut Context<Self>) {
        if self.wizard.running || self.wizard.loading_preview {
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: self.wizard.target_mode == TargetMode::Create,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let paths: Vec<String> = paths.iter().map(|path| path.to_string_lossy().into_owned()).collect();
            let _ = this.update(cx, |this, cx| this.select_paths(paths, cx));
        })
        .detach();
    }

    fn select_paths(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        if paths.is_empty() || self.wizard.running {
            return;
        }
        if self.wizard.target_mode == TargetMode::Create {
            self.prepare_batch_sources(paths, cx);
        } else {
            self.wizard.assign_source(&paths[0]);
            self.run.progress = None;
            self.after_step_change(cx);
        }
    }

    /// The panel's result (tests call it): a batch in create mode, else `assignSelectedSource`.
    pub fn select_files(&mut self, paths: Vec<String>, _window: &mut Window, cx: &mut Context<Self>) {
        self.select_paths(paths, cx);
    }

    // ------------------------------------------------------------------ options

    /// The `sourceFormat` watcher (TID:1060).
    pub fn set_source_format(&mut self, format: TableImportSourceFormat, cx: &mut Context<Self>) {
        if self.wizard.source_format != format {
            self.wizard.source_format = format;
            self.schedule_preview_reload(cx);
            cx.notify();
        }
    }

    /// The `textEncoding` watcher (TID:1061, 1002-1013).
    pub fn set_text_encoding(&mut self, encoding: TableImportTextEncoding, cx: &mut Context<Self>) {
        if self.wizard.text_encoding == encoding {
            return;
        }
        self.wizard.text_encoding = encoding;
        match self.wizard.on_encoding_changed() {
            EncodingReload::None => {}
            EncodingReload::Single => self.restart_preview_timer(cx),
            EncodingReload::Batch => self.reload_batch_previews_for_encoding(cx),
        }
        cx.notify();
    }

    pub fn set_delimiter(&mut self, delimiter: &str, cx: &mut Context<Self>) {
        if self.wizard.delimiter != delimiter {
            self.wizard.delimiter = delimiter.to_string();
            self.schedule_preview_reload(cx);
            cx.notify();
        }
    }

    pub fn set_title_row(&mut self, value: usize, cx: &mut Context<Self>) {
        if self.wizard.title_row != value {
            self.wizard.title_row = value;
            self.schedule_preview_reload(cx);
            cx.notify();
        }
    }

    pub fn set_data_start_row(&mut self, value: usize, cx: &mut Context<Self>) {
        if self.wizard.data_start_row != value {
            self.wizard.data_start_row = value;
            self.schedule_preview_reload(cx);
            cx.notify();
        }
    }

    pub fn set_last_data_row(&mut self, value: usize, cx: &mut Context<Self>) {
        if self.wizard.last_data_row != value {
            self.wizard.last_data_row = value;
            self.schedule_preview_reload(cx);
            cx.notify();
        }
    }

    pub fn set_preview_limit(&mut self, value: usize, cx: &mut Context<Self>) {
        if self.wizard.preview_limit != value {
            self.wizard.preview_limit = value;
            self.schedule_preview_reload(cx);
            cx.notify();
        }
    }

    pub fn set_trim_values(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.wizard.trim_values != value {
            self.wizard.trim_values = value;
            self.schedule_preview_reload(cx);
            cx.notify();
        }
    }

    pub fn set_empty_string_as_null(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.wizard.empty_string_as_null != value {
            self.wizard.empty_string_as_null = value;
            self.schedule_preview_reload(cx);
            cx.notify();
        }
    }

    pub fn set_json_shape(&mut self, shape: TableImportJsonShape, cx: &mut Context<Self>) {
        if self.wizard.json_shape != shape {
            self.wizard.json_shape = shape;
            self.schedule_preview_reload(cx);
            cx.notify();
        }
    }

    /// A sheet the user picked; the first sheet Vue selects after a preview reloads nothing.
    pub fn set_selected_sheet(&mut self, sheet: &str, cx: &mut Context<Self>) {
        if self.wizard.selected_sheet != sheet {
            self.wizard.selected_sheet = sheet.to_string();
            self.schedule_preview_reload(cx);
            cx.notify();
        }
    }

    pub fn set_new_table_name(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.wizard.new_table_name != name {
            self.wizard.set_new_table_name(name);
            cx.notify();
        }
    }

    /// The `targetMode` watcher (TID:1068-1083).
    pub fn set_target_mode(&mut self, mode: TargetMode, cx: &mut Context<Self>) {
        for load in self.wizard.set_target_mode(mode) {
            match load {
                Load::TargetColumns => self.load_target_columns(cx),
                Load::DataTypes => self.load_data_types(cx),
                _ => {}
            }
        }
        cx.notify();
    }

    /// The `selectedExistingTable` watcher (TID:1084-1086).
    pub fn select_existing_table(&mut self, table: &str, cx: &mut Context<Self>) {
        if self.wizard.select_existing_table(table) {
            self.load_target_columns(cx);
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ steps

    /// What entering a step triggers (TID:1063-1066): the existing tables load on Options.
    fn after_step_change(&mut self, cx: &mut Context<Self>) {
        if self.wizard.step == WizardStep::Options {
            self.load_existing_tables(cx);
        }
        cx.notify();
    }

    /// `goNext` (TID:778-784): the options step loads the preview first and stays when it fails.
    pub fn go_next(&mut self, cx: &mut Context<Self>) {
        if self.wizard.go_next_needs_preview() {
            let Some(task) = self.start_preview(cx) else { return };
            cx.spawn(async move |this, cx| {
                task.await;
                let _ = this.update(cx, |this, cx| {
                    if this.wizard.preview.is_some() && this.wizard.step == WizardStep::Options {
                        this.wizard.go_next();
                        this.after_step_change(cx);
                    }
                });
            })
            .detach();
            return;
        }
        self.wizard.go_next();
        self.after_step_change(cx);
    }

    /// `goBack` (TID:737-739): the Back button only shows when `canGoBack`.
    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.wizard.can_go_back() {
            self.wizard.go_back();
            self.after_step_change(cx);
        }
    }

    /// A stepper click (TID:1166): ignored unless the step can be opened.
    pub fn open_step(&mut self, step: WizardStep, cx: &mut Context<Self>) {
        self.wizard.open_step(step);
        self.after_step_change(cx);
    }

    /// A batch chip (TID:1139-1142): the active task keeps its edits, then the chip's task shows.
    pub fn activate_batch_task(&mut self, index: usize, cx: &mut Context<Self>) {
        self.wizard.save_active_batch_task();
        self.wizard.activate_batch_task(index);
        cx.notify();
    }

    /// Whether each step can be opened, in step order (the stepper's `canOpenStep`).
    pub fn openable_steps(&self) -> [bool; 5] {
        WizardStep::ALL.map(|step| self.wizard.can_open_step(step))
    }
}

// ---------------------------------------------------------------------- async helpers

/// The columns of the target table under the 15 s timeout (TID:535-538); the connect is outside it.
async fn columns_with_timeout(
    connect: LocalBoxFuture<'static, Result<(), String>>,
    backend: Rc<dyn TableImportBackend>,
    prefill: TableImportPrefill,
    schema: String,
    table: String,
    cx: &mut AsyncApp,
) -> Result<Vec<dbx_core::db::ColumnInfo>, (ColumnsError, String)> {
    connect.await.map_err(|message| (ColumnsError::Failed, message))?;
    let columns = backend.columns(prefill.connection_id, prefill.database, schema, table);
    let timer = cx.background_executor().timer(Duration::from_millis(TARGET_COLUMNS_TIMEOUT_MS)).boxed_local();
    match futures::future::select(columns, timer).await {
        Either::Left((result, _)) => result.map_err(|message| (ColumnsError::Failed, message)),
        Either::Right(_) => Err((ColumnsError::Timeout, String::new())),
    }
}

/// The loop of `prepareBatchSources`: each answer is applied only while `id` is the latest preview load.
async fn prepare_batch(
    this: &WeakEntity<TableImportDialog>,
    cx: &mut AsyncApp,
    backend: Rc<dyn TableImportBackend>,
    id: u64,
    paths: &[String],
    formats: &[TableImportSourceFormat],
) -> Result<(), BatchStop> {
    let mut used = HashSet::new();
    for (path, &format) in paths.iter().zip(formats) {
        let request = this
            .update(cx, |this, _| {
                this.wizard
                    .is_current(Load::Preview, id)
                    .then(|| this.wizard.source_preview_request(path, None, format, ""))
            })
            .map_err(|_| BatchStop::Stale)?
            .ok_or(BatchStop::Stale)?;
        let initial = backend.preview(request).await.map_err(BatchStop::Failed)?;
        for (sheet, effective) in ImportWizard::batch_task_sheets(format, &initial) {
            let preview = if effective.is_empty() {
                initial.clone()
            } else {
                let request = this
                    .update(cx, |this, _| {
                        this.wizard
                            .is_current(Load::Preview, id)
                            .then(|| this.wizard.source_preview_request(path, Some(&initial), format, &effective))
                    })
                    .map_err(|_| BatchStop::Stale)?
                    .ok_or(BatchStop::Stale)?;
                backend.preview(request).await.map_err(BatchStop::Failed)?
            };
            let applied = this
                .update(cx, |this, _| {
                    let current = this.wizard.is_current(Load::Preview, id);
                    if current {
                        this.wizard.push_batch_task(path, format, &sheet, &effective, preview, &mut used);
                    }
                    current
                })
                .map_err(|_| BatchStop::Stale)?;
            if !applied {
                return Err(BatchStop::Stale);
            }
        }
    }
    Ok(())
}

/// The loop of `reloadBatchPreviewsForEncoding`: each text source's preview again with the new encoding.
async fn reload_batch(
    this: &WeakEntity<TableImportDialog>,
    cx: &mut AsyncApp,
    backend: Rc<dyn TableImportBackend>,
    id: u64,
    text_only: bool,
) -> Result<(), BatchStop> {
    let count = this.update(cx, |this, _| this.wizard.batch_tasks.len()).map_err(|_| BatchStop::Stale)?;
    for index in 0..count {
        let request = this
            .update(cx, |this, _| {
                let task = this.wizard.batch_tasks.get(index)?;
                // SQL scripts are text sources too (TID:1026).
                if text_only && !(task.format.is_delimited() || task.format == TableImportSourceFormat::Sql) {
                    return None;
                }
                this.wizard.is_current(Load::BatchEncoding, id).then(|| {
                    this.wizard.source_preview_request(&task.source, Some(&task.preview), task.format, &task.sheet_name)
                })
            })
            .map_err(|_| BatchStop::Stale)?;
        let Some(request) = request else { continue };
        let preview = backend.preview(request).await.map_err(BatchStop::Failed)?;
        let applied = this
            .update(cx, |this, _| this.wizard.apply_batch_encoding_preview(id, index, preview))
            .map_err(|_| BatchStop::Stale)?;
        if !applied {
            return Err(BatchStop::Stale);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------- rendering

impl TableImportDialog {
    /// The model's text and values go into the controls (they need the window and the entities).
    fn sync_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.wizard.new_table_name.clone();
        self.table_name_input.update(cx, |input, cx| {
            if input.value().as_ref() != name.as_str() {
                input.set_value(name, window, cx);
            }
        });
        let delimiter = self.wizard.delimiter.clone();
        self.delimiter_input.update(cx, |input, cx| {
            if input.value().as_ref() != delimiter.as_str() {
                input.set_value(delimiter, window, cx);
            }
        });
        let wizard = &self.wizard;
        let (format, encoding, shape) =
            (format_key(wizard.source_format), encoding_key(wizard.text_encoding), shape_key(wizard.json_shape));
        self.format_select.update(cx, |select, cx| select.set_value(format, cx));
        self.encoding_select.update(cx, |select, cx| select.set_value(encoding, cx));
        self.json_shape_select.update(cx, |select, cx| select.set_value(shape, cx));
        let mode = if wizard.is_truncate() { "truncate" } else { "append" };
        self.import_mode_select.update(cx, |select, cx| select.set_value(mode, cx));
        let sheets = wizard.preview.as_ref().map(|preview| preview.sheets.clone()).unwrap_or_default();
        let (sheet, no_sheets) = (wizard.selected_sheet.clone(), sheets.is_empty());
        self.sheet_select.update(cx, |select, cx| {
            select.set_options(sheets, cx);
            select.set_value(sheet, cx);
            select.set_disabled(no_sheets, cx);
        });
        let (tables, table) = (wizard.existing_table_names.clone(), wizard.selected_existing_table.clone());
        let (loading, empty) = (wizard.loading_existing_tables, wizard.existing_table_names.is_empty());
        self.table_select.update(cx, |select, cx| {
            select.set_options(tables, cx);
            select.set_value(table, cx);
            select.set_loading(loading, cx);
            select.set_disabled(loading || empty, cx);
        });
    }

    /// The target line and the Select / Change File button (TID:1107-1121).
    fn render_target_row(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let label = self.wizard.target_label(&self.connection_name);
        let disabled = self.wizard.running || self.wizard.loading_preview;
        let loading = self.wizard.loading_preview;
        let has_source = self.wizard.selected_source.is_some();
        h_flex()
            .items_center()
            .gap(ds(8.))
            .child(
                h_flex()
                    .debug_selector(|| "table-import-target".into())
                    .flex_1()
                    .min_w_0()
                    .h(ds(40.))
                    .items_center()
                    .gap(ds(8.))
                    .px(ds(12.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.2))
                    .child(
                        xs(div()).flex_shrink_0().text_color(theme.muted_foreground).child(t(cx, "tableImport.target")),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(ds(14.))
                            .line_height(ds(20.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(if label.is_empty() { t(cx, "editor.noDatabase") } else { label.into() }),
                    ),
            )
            .child(
                md_button("table-import-select-file", ButtonVariant::Outline, disabled, &theme)
                    .h(ds(40.))
                    .px(ds(12.))
                    .child(if loading {
                        crate::query::result_pane::spinner("table-import-select-spinner", 14., theme.foreground)
                            .into_any_element()
                    } else {
                        lucide(IconName::Upload, 14., theme.foreground).into_any_element()
                    })
                    .child(div().ml(ds(6.)).child(if has_source {
                        t(cx, "tableImport.changeFile")
                    } else {
                        t(cx, "tableImport.selectFile")
                    }))
                    .when(!disabled, |button| button.on_click(cx.listener(|this, _, _, cx| this.browse(cx)))),
            )
            .into_any_element()
    }

    /// The batch chips (TID:1123-1149).
    fn render_batch(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.wizard.is_batch() {
            return None;
        }
        let theme = DbxTheme::get(cx);
        let running = self.wizard.running;
        let active = self.wizard.active_task_index;
        let chips = self.wizard.batch_tasks.iter().enumerate().map(|(index, task)| {
            let selected = index == active;
            let icon: AnyElement = match task.status {
                BatchTaskStatus::Done => lucide(IconName::CircleCheck, 14., tailwind("emerald-500")).into_any_element(),
                BatchTaskStatus::Running => crate::query::result_pane::spinner(
                    format!("table-import-chip-spinner-{index}"),
                    14.,
                    theme.foreground,
                )
                .into_any_element(),
                BatchTaskStatus::Error => lucide(IconName::TriangleAlert, 14., theme.destructive).into_any_element(),
                _ if task.format == TableImportSourceFormat::Excel => {
                    lucide(IconName::FileSpreadsheet, 14., theme.foreground).into_any_element()
                }
                _ => lucide(IconName::FileText, 14., theme.foreground).into_any_element(),
            };
            let id = format!("table-import-chip-{index}");
            let hover = with_opacity(theme.muted, 0.6);
            xs(div())
                .id(SharedString::from(id.clone()))
                .debug_selector(move || id.clone())
                .flex()
                .items_center()
                .gap(ds(6.))
                .max_w(ds(260.))
                .px(ds(8.))
                .py(ds(4.))
                .rounded(theme.radius_md)
                .border_1()
                .map(|chip| {
                    if selected {
                        chip.border_color(theme.primary).bg(with_opacity(theme.primary, 0.1)).text_color(theme.primary)
                    } else {
                        chip.border_color(theme.border).hover(move |style| style.bg(hover))
                    }
                })
                .map(|chip| {
                    if running {
                        chip.opacity(0.5)
                    } else {
                        chip.cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| this.activate_batch_task(index, cx)))
                    }
                })
                .child(icon)
                .child(div().truncate().child(SharedString::from(task.table_name.clone())))
        });
        let count = format!("{} {}", self.wizard.batch_tasks.len(), t(cx, "tableImport.file"));
        Some(
            v_flex()
                .debug_selector(|| "table-import-batch".into())
                .rounded(theme.radius_md)
                .border_1()
                .border_color(theme.border)
                .child(
                    xs(h_flex())
                        .justify_between()
                        .px(ds(12.))
                        .py(ds(8.))
                        .border_b_1()
                        .border_color(theme.border)
                        .font_weight(FontWeight::MEDIUM)
                        .child(count)
                        .child(div().text_color(theme.muted_foreground).child(self.selected_source_name())),
                )
                .child(
                    div()
                        .id("table-import-batch-chips")
                        .flex()
                        .flex_wrap()
                        .gap(ds(6.))
                        .max_h(ds(128.))
                        .overflow_y_scroll()
                        .p(ds(8.))
                        .children(chips),
                )
                .into_any_element(),
        )
    }

    /// The stepper (TID:1151-1171).
    fn render_stepper(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let states = step_states(self.wizard.step.index(), WizardStep::ALL.len());
        let steps: Vec<_> = WizardStep::ALL
            .iter()
            .zip(states)
            .map(|(step, state)| (t(cx, step.label_key()), state, self.wizard.can_open_step(*step)))
            .collect();
        let this = cx.entity().downgrade();
        wizard_steps("table-import-steps", &steps, &theme, move |index, _, cx| {
            let _ = this.update(cx, |this, cx| this.open_step(WizardStep::ALL[index], cx));
        })
    }

    /// The loading line and the error banner under the step (TID:1585-1596).
    fn render_status(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = DbxTheme::get(cx);
        let mut out = Vec::new();
        if self.wizard.loading_target {
            out.push(
                xs(h_flex())
                    .items_center()
                    .gap(ds(8.))
                    .text_color(theme.muted_foreground)
                    .child(crate::query::result_pane::spinner(
                        "table-import-loading-target",
                        14.,
                        theme.muted_foreground,
                    ))
                    .child(t(cx, "common.loading"))
                    .into_any_element(),
            );
        }
        let message: SharedString = if self.wizard.columns_timeout {
            t(cx, TARGET_COLUMNS_TIMEOUT_KEY)
        } else {
            self.wizard.error_message.clone().into()
        };
        if !message.is_empty() && self.wizard.step != WizardStep::Execution {
            let retry = self.wizard.target_mode == TargetMode::Existing
                && !self.wizard.loading_target
                && !self.wizard.existing_target_metadata_ready();
            out.push(
                xs(h_flex())
                    .debug_selector(|| "table-import-error".into())
                    .items_center()
                    .gap(ds(8.))
                    .px(ds(12.))
                    .py(ds(8.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(with_opacity(theme.destructive, 0.3))
                    .bg(with_opacity(theme.destructive, 0.1))
                    .text_color(theme.destructive)
                    .child(div().flex_1().child(message))
                    .when(retry, |banner| {
                        banner.child(
                            super::steps::sm_button("table-import-retry", ButtonVariant::Outline, false, &theme)
                                .h(ds(24.))
                                .px(ds(8.))
                                .text_size(ds(12.))
                                .text_color(theme.foreground)
                                .child(t(cx, "tableImport.retry"))
                                .on_click(cx.listener(|this, _, _, cx| this.retry_target_columns(cx))),
                        )
                    })
                    .into_any_element(),
            );
        }
        out
    }

    /// The footer (TID:1601-1627) for the steps this task draws: Close / Cancel, Back and Next.
    fn render_footer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let running = self.run.running || self.wizard.running;
        let terminal = self.run.is_terminal();
        let step = self.wizard.step;
        let can_back = self.wizard.can_go_back();
        let next_visible = matches!(step, WizardStep::Source | WizardStep::Options | WizardStep::Mapping);
        let next_disabled = !self.next_enabled();
        h_flex()
            .debug_selector(|| "table-import-footer".into())
            .flex_shrink_0()
            .w_full()
            .flex_wrap()
            .justify_end()
            .gap(ds(8.))
            .p(ds(16.))
            .border_t_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.5))
            .rounded_b(theme.radius_lg)
            .child(
                md_button("table-import-close", ButtonVariant::Outline, running, &theme)
                    .child(lucide(IconName::X, 14., theme.foreground))
                    .child(div().ml(ds(6.)).child(if terminal {
                        t(cx, "common.close")
                    } else {
                        t(cx, "dangerDialog.cancel")
                    }))
                    .when(!running, |button| button.on_click(cx.listener(|this, _, _, cx| this.request_close(cx)))),
            )
            .when(can_back, |footer| {
                footer.child(
                    md_button("table-import-back", ButtonVariant::Outline, false, &theme)
                        .child(lucide(IconName::ArrowLeft, 14., theme.foreground))
                        .child(div().ml(ds(6.)).child(t(cx, "tableImport.back")))
                        .on_click(cx.listener(|this, _, _, cx| this.go_back(cx))),
                )
            })
            .when(next_visible, |footer| {
                footer.child(
                    md_button("table-import-next", ButtonVariant::Default, next_disabled, &theme)
                        .child(lucide(IconName::ArrowRight, 14., theme.primary_foreground))
                        .child(div().ml(ds(6.)).child(t(cx, "tableImport.next")))
                        .when(!next_disabled, |button| button.on_click(cx.listener(|this, _, _, cx| this.go_next(cx)))),
                )
            })
            // TID:1616-1619: Start on the review step.
            .when(step == WizardStep::Review, |footer| {
                let disabled = !self.wizard.can_import() || self.starting;
                footer.child(
                    md_button("table-import-start", ButtonVariant::Default, disabled, &theme)
                        .child(lucide(IconName::Upload, 14., theme.primary_foreground))
                        .child(div().ml(ds(6.)).child(t(cx, "tableImport.start")))
                        .when(!disabled, |button| {
                            button.on_click(cx.listener(|this, _, window, cx| this.start(window, cx)))
                        }),
                )
            })
            // TID:1620-1624: Cancel import while running, with a spinner once asked.
            .when(step == WizardStep::Execution && running, |footer| {
                let cancelling = self.run.cancelling;
                footer.child(
                    md_button("table-import-cancel-run", ButtonVariant::Destructive, cancelling, &theme)
                        .child(if cancelling {
                            crate::query::result_pane::spinner("table-import-cancel-spinner", 14., theme.destructive)
                                .into_any_element()
                        } else {
                            lucide(IconName::Square, 14., theme.destructive).into_any_element()
                        })
                        .child(div().ml(ds(6.)).child(t(cx, "sqlFile.cancel")))
                        .when(!cancelling, |button| button.on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))),
                )
            })
            // TID:1625-1627: Done after a finished import.
            .when(
                step == WizardStep::Execution
                    && !running
                    && self.run.progress.as_ref().and_then(|p| p.status)
                        == Some(dbx_app::table_import::TableImportStatus::Done),
                |footer| {
                    footer.child(
                        md_button("table-import-done", ButtonVariant::Default, false, &theme)
                            .child(lucide(IconName::Check, 14., theme.primary_foreground))
                            .child(div().ml(ds(6.)).child(t(cx, "common.done")))
                            .on_click(cx.listener(|this, _, _, cx| this.request_close(cx))),
                    )
                },
            )
            .into_any_element()
    }
}

impl Render for TableImportDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_controls(window, cx);
        let theme = DbxTheme::get(cx);
        // `max-h-[calc(var(--dbx-viewport-height)-6rem)]`.
        let max_height = window.viewport_size().height - ds_px(96., window);
        let target = self.render_target_row(cx);
        let batch = self.render_batch(cx);
        let stepper = self.render_stepper(cx);
        let step: AnyElement = match self.wizard.step {
            WizardStep::Source => self.render_source_step(cx),
            WizardStep::Options => self.render_options_step(cx),
            WizardStep::Mapping => self.render_mapping_step(window, cx),
            WizardStep::Review => self.render_review_step(cx),
            WizardStep::Execution => self.render_execution_step(cx),
        };
        let status = self.render_status(cx);
        let footer = self.render_footer(cx);
        v_flex()
            .debug_selector(|| "table-import-dialog".into())
            .relative()
            .w_full()
            .min_w_0()
            .max_h(max_height)
            .text_size(ds(14.))
            .line_height(ds(20.))
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .px(ds(16.))
                    .pt(ds(16.))
                    .gap(ds(16.))
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(ds(8.))
                            .pr(ds(32.))
                            .text_size(ds(16.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(lucide(IconName::FileUp, 16., theme.foreground))
                            .child(t(cx, "tableImport.title")),
                    )
                    .child(
                        v_flex()
                            .id("table-import-body")
                            .debug_selector(|| "table-import-body".into())
                            .flex_1()
                            .min_h_0()
                            .min_w_0()
                            .overflow_y_scroll()
                            .py(ds(8.))
                            .pr(ds(4.))
                            .gap(ds(16.))
                            .child(target)
                            .children(batch)
                            .child(stepper)
                            .child(step)
                            .children(status),
                    ),
            )
            .child(div().mt(ds(16.)).child(footer))
            .child(
                div().absolute().top(ds(16.)).right(ds(16.)).child(
                    div()
                        .id("table-import-x")
                        .debug_selector(|| "table-import-x".into())
                        .p(ds(2.))
                        .rounded(theme.radius_md)
                        .cursor_pointer()
                        .hover(move |style| style.bg(theme.secondary))
                        .child(lucide(IconName::X, 16., theme.foreground))
                        .on_click(cx.listener(|this, _, _, cx| this.request_close(cx))),
                ),
            )
    }
}

#[cfg(test)]
#[path = "dialog_tests.rs"]
pub(crate) mod tests;
