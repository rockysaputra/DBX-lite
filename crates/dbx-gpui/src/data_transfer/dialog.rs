//! `components/transfer/DataTransferDialog.vue` (`DTD`): the shell (DTD:1152-1166), the source and
//! target pickers with the swap (DTD:1170-1310), the object tree (DTD:1312-1328), the options
//! (DTD:1330-1388) and the footer (DTD:1391-1403).
//!
//! The Vue watcher chain (DTD:482-605) is direct calls here: every setter runs the loads it implies,
//! and `swap`, the open prefill and the saved-task load set values without chaining (the `skip*Watch`
//! flags). Every load runs on the runtime through [`TransferBackend`]. A result applies only while its
//! side still has the generation it started with and the same connection; the object list also checks
//! the source's connection, database option, catalog and schema (DTD:427-431). The saved-task tree
//! (left pane), the submission (Start, Save) and the run are wired by Task 7 through
//! [`DataTransferDialog::set_task_tree`], the [`DataTransferEvent`]s and [`DataTransferDialog::set_submitting`].

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use dbx_app::transfer::TransferRequest;
use dbx_core::db::CatalogInfo;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::transfer::{TransferContent, TransferObjectKind, TransferTableNameCase};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, percentage, prelude::*, svg, Animation, AnimationExt as _, AnyElement, AnyView, App, Context, Entity,
    EventEmitter, FontWeight, IntoElement, Render, SharedString, Stateful, Subscription, Task, Transformation, Window,
};

use super::backend::TransferBackend;
use super::library_store::{TransferTaskStore, TransferTasks};
use super::model::{
    config_snapshot, decode_transfer_database_option, is_transfer_database_selected, supports_transfer,
    transfer_database_type, transfer_object_kinds_for_database, RebuildUnavailable, TaskLoadTracker, TransferForm,
    TransferSide, TransferStrategy, TransferSubmission,
};
use super::object_tree::{Groups, ObjectSelectionTree, ObjectTreeEvent};
use super::side_loader::{LoadStage, SideLoad};
use super::task_tree::{TaskTreeEvent, TransferTaskTree};
use crate::connection_dialog::widgets::{button_frame, icon, icon_button, ButtonVariant};
use crate::database_icon::connection_icon_type;
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::safety::production_context;
use crate::query::toolbar::format_database_label;
use crate::sidebar::layout::SidebarLayout;
use crate::sidebar::tables::is_schema_aware;
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::connection_tree_select::{ConnectionTreeSelect, ConnectionTreeSelectEvent, PickerConnection};
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent, TriggerStyle};
use crate::workspace::metrics::{ds, rem_scale};

/// `width: min(1120px, calc(100vw - 2rem))` (DTD:58).
pub const DIALOG_MAX_WIDTH: f32 = 1120.;
/// `minWidth: min(780px, ..)` (DTD:60).
pub const DIALOG_MIN_WIDTH: f32 = 780.;
/// `minHeight: min(480px, ..)` (DTD:61).
pub const DIALOG_MIN_HEIGHT: f32 = 480.;
/// `calc(100vw - 2rem)`: the gap the dialog keeps to the window edge.
const VIEWPORT_MARGIN: f32 = 32.;
/// `w-60`: the saved-task pane (DTD:1160).
pub const TASK_PANE_WIDTH: f32 = 240.;

/// R4 / DTD:57-64: the fixed size of the dialog in design px for a viewport. The width is `min(1120,
/// viewport - 32)`, the height `min(80 % viewport, viewport - 32)`; both are raised to `min(780 or
/// 480, viewport - 32)`. The dialog has no drag-resize (parity-gaps row).
pub fn transfer_dialog_size(viewport_width: f32, viewport_height: f32) -> (f32, f32) {
    let max_width = (viewport_width - VIEWPORT_MARGIN).max(0.);
    let max_height = (viewport_height - VIEWPORT_MARGIN).max(0.);
    let width = DIALOG_MAX_WIDTH.min(max_width).max(DIALOG_MIN_WIDTH.min(max_width)).min(max_width);
    let height = (viewport_height * 0.8).min(max_height).max(DIALOG_MIN_HEIGHT.min(max_height)).min(max_height);
    (width, height)
}

/// The dialog size for the window's current viewport, in design px.
pub fn dialog_size(window: &Window, cx: &App) -> (f32, f32) {
    let scale = rem_scale(cx).max(f32::EPSILON);
    let viewport = window.viewport_size();
    transfer_dialog_size(f32::from(viewport.width) / scale, f32::from(viewport.height) / scale)
}

/// The prefill props (DTD:46-55, `DS:126-141`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TransferPrefill {
    pub connection_id: Option<String>,
    pub database: Option<String>,
    pub catalog: Option<String>,
    pub schema: Option<String>,
    pub tables: Vec<String>,
    pub target_connection_id: Option<String>,
    pub target_database: Option<String>,
    pub target_schema: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Source,
    Target,
}

/// What the dialog asks of its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataTransferEvent {
    /// `open = false` (Cancel).
    Close,
    /// Start Transfer clicked while `canStart` (Task 7: `requestStartTransfer`).
    StartRequested,
    /// Save config / Save as new task clicked while `canSaveConfig` (Task 7: `saveConfigTask`).
    SaveConfigRequested,
}

/// The widgets of one side.
struct SideWidgets {
    connection: Entity<ConnectionTreeSelect>,
    catalog: Entity<SearchableSelect>,
    database: Entity<SearchableSelect>,
    schema: Entity<SearchableSelect>,
}

pub struct DataTransferDialog {
    pub(super) configs: Vec<ConnectionConfig>,
    layout: SidebarLayout,
    pub(super) backend: Rc<dyn TransferBackend>,
    pub(super) form: TransferForm,
    /// One generation per side: a later change of the side's connection, catalog or database (or a swap)
    /// invalidates the loads an earlier one started.
    source_generation: u64,
    target_generation: u64,
    /// The source's object list load.
    pub(super) objects_generation: u64,
    source: SideWidgets,
    target: SideWidgets,
    strategy_select: Entity<SearchableSelect>,
    name_case_select: Entity<SearchableSelect>,
    batch_input: Entity<InputState>,
    object_tree: Entity<ObjectSelectionTree>,
    pub(super) task_load: TaskLoadTracker,
    /// The saved-task tree (the 240 px pane).
    task_tree: Option<AnyView>,
    /// The tree when the dialog built it over the installed task store.
    pub(super) tree: Option<Entity<TransferTaskTree>>,
    /// The saved-task library (`useTransferTaskStore`), when installed.
    pub(super) store: Option<Entity<TransferTaskStore>>,
    /// `— {task name}` of the title (DTD:1158).
    active_task_name: Option<SharedString>,
    /// `isSubmitting`.
    pub(super) submitting: bool,
    /// The one submission (`transferSubmission`, DTD:183): every form change, task switch and close
    /// cancels it (DTD:891-910).
    pub(super) submission: Rc<TransferSubmission>,
    /// `pendingTransferId`.
    pub(super) pending_transfer_id: Option<String>,
    /// `configSnapshot(currentConfig())` and `activeTaskId` as `sync` last saw them (DTD:893-894).
    watched: (String, Option<String>),
    /// The target's `read_only`, `is_production` and `production_databases` (DTD:902-909).
    target_safety: String,
    /// What a finished transfer refreshes in the sidebar (`store.refreshObjectListTreeNode`, DTD:815-817).
    pub(super) on_target_refresh: Option<Rc<dyn Fn(&TransferRequest, &mut App)>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DataTransferEvent> for DataTransferDialog {}

// ---------------------------------------------------------------------------------------------
// Construction, open prefill, reset
// ---------------------------------------------------------------------------------------------

impl DataTransferDialog {
    /// The open watcher (DTD:607-648) on a fresh form. `configs` are all saved connections; the
    /// pickers list those that support transfer.
    pub fn new(
        configs: Vec<ConnectionConfig>,
        layout: SidebarLayout,
        prefill: TransferPrefill,
        backend: Rc<dyn TransferBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let empty = t(cx, "common.noResults");
        let loading = t(cx, "common.loading");
        let mut subscriptions = Vec::new();

        let mut side_widgets = |side: Side, window: &mut Window, cx: &mut Context<Self>| {
            let name = if side == Side::Source { "source" } else { "target" };
            let connection = cx.new(|cx| {
                ConnectionTreeSelect::new(
                    t(cx, "transfer.selectConnection"),
                    t(cx, "transfer.searchConnection"),
                    empty.clone(),
                    window,
                    cx,
                )
            });
            let select = |id: String, placeholder: &str, search: &str, window: &mut Window, cx: &mut Context<Self>| {
                cx.new(|cx| {
                    let mut select = SearchableSelect::new(
                        id,
                        t(cx, placeholder),
                        t(cx, search),
                        empty.clone(),
                        loading.clone(),
                        window,
                        cx,
                    );
                    select.set_outline(true);
                    select.set_trigger_style(Some(field_trigger(0.)));
                    select
                })
            };
            let catalog = select(
                format!("transfer-{name}-catalog"),
                "transfer.selectCatalog",
                "transfer.searchCatalog",
                window,
                cx,
            );
            let database = select(
                format!("transfer-{name}-database"),
                "transfer.selectDatabase",
                "transfer.searchDatabase",
                window,
                cx,
            );
            let schema =
                select(format!("transfer-{name}-schema"), "transfer.selectSchema", "transfer.searchSchema", window, cx);
            subscriptions.push(cx.subscribe(&connection, move |this, _, event: &ConnectionTreeSelectEvent, cx| {
                if let ConnectionTreeSelectEvent::Selected(id) = event {
                    this.set_connection(side, id.clone(), cx);
                }
            }));
            subscriptions.push(cx.subscribe(&catalog, move |this, _, event: &SearchableSelectEvent, cx| {
                if let SearchableSelectEvent::Selected(value) = event {
                    this.set_catalog(side, value.clone(), cx);
                }
            }));
            subscriptions.push(cx.subscribe(&database, move |this, _, event: &SearchableSelectEvent, cx| {
                if let SearchableSelectEvent::Selected(value) = event {
                    this.set_database(side, value.clone(), cx);
                }
            }));
            subscriptions.push(cx.subscribe(&schema, move |this, _, event: &SearchableSelectEvent, cx| {
                if let SearchableSelectEvent::Selected(value) = event {
                    this.set_schema(side, value.clone(), cx);
                }
            }));
            SideWidgets { connection, catalog, database, schema }
        };
        let source = side_widgets(Side::Source, window, cx);
        let target = side_widgets(Side::Target, window, cx);

        // `Select` (reka): no search box, the list takes the keys and the typeahead.
        let plain_select = |id: &'static str, width: f32, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut select = SearchableSelect::new(
                    id,
                    SharedString::default(),
                    SharedString::default(),
                    empty.clone(),
                    loading.clone(),
                    window,
                    cx,
                );
                select.set_searchable(false);
                select.set_outline(true);
                select.set_show_check(true);
                select.set_trigger_style(Some(TriggerStyle {
                    height: 28.,
                    width,
                    padding_x: 10.,
                    text_size: 12.,
                    radius: 6.,
                    mono: false,
                }));
                select
            })
        };
        let strategy_select = plain_select("transfer-strategy", 360., window, cx);
        let name_case_select = plain_select("transfer-name-case", 160., window, cx);
        subscriptions.push(cx.subscribe(&strategy_select, |this, _, event: &SearchableSelectEvent, cx| {
            if let SearchableSelectEvent::Selected(value) = event {
                if let Some(strategy) = strategy_from_value(value) {
                    this.set_strategy(strategy, cx);
                }
            }
        }));
        subscriptions.push(cx.subscribe(&name_case_select, |this, _, event: &SearchableSelectEvent, cx| {
            if let SearchableSelectEvent::Selected(value) = event {
                this.set_name_case(name_case_from_value(value), cx);
            }
        }));

        let batch_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value("1000", window, cx);
            input
        });
        subscriptions.push(cx.subscribe(&batch_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                this.set_batch_text(&text, cx);
            }
        }));

        let object_tree = cx.new(|cx| ObjectSelectionTree::new(window, cx));
        subscriptions.push(cx.subscribe(&object_tree, |this, tree, event: &ObjectTreeEvent, cx| {
            let ObjectTreeEvent::Changed = event;
            this.form.selected = tree.read(cx).selection().to_vec();
            this.sync(cx);
            cx.notify();
        }));

        // The saved-task pane (DTD:1160): the tree over the installed store.
        let store = cx.try_global::<TransferTasks>().map(|tasks| tasks.0.clone());
        let tree = store.clone().map(|store| cx.new(|cx| TransferTaskTree::new(store, window, cx)));
        if let Some(tree) = &tree {
            subscriptions.push(cx.subscribe_in(tree, window, |this, _, event: &TaskTreeEvent, window, cx| {
                this.on_tree_event(event.clone(), window, cx)
            }));
        }
        if let Some(store) = &store {
            // The title follows a rename (`activeTaskName`).
            subscriptions.push(cx.observe(store, |this, _, cx| this.refresh_task_state(cx)));
        }

        let mut dialog = Self {
            configs,
            layout,
            backend,
            form: TransferForm::default(),
            source_generation: 0,
            target_generation: 0,
            objects_generation: 0,
            source,
            target,
            strategy_select,
            name_case_select,
            batch_input,
            object_tree,
            task_load: TaskLoadTracker::default(),
            task_tree: tree.clone().map(AnyView::from),
            tree,
            store,
            active_task_name: None,
            submitting: false,
            submission: Rc::new(TransferSubmission::default()),
            pending_transfer_id: None,
            watched: (String::new(), None),
            target_safety: String::new(),
            on_target_refresh: None,
            _subscriptions: subscriptions,
        };
        dialog.apply_connection_list(cx);
        dialog.open(prefill, window, cx);
        dialog
    }

    /// `watch(open)` true (DTD:607-648): `resetState`, then the prefill and the loads it starts.
    pub fn open(&mut self, prefill: TransferPrefill, window: &mut Window, cx: &mut Context<Self>) {
        // `void taskStore.initFromStorage()` (DTD:611).
        if let Some(store) = self.store.clone() {
            store.update(cx, |store, cx| store.init_from_storage(cx).detach());
        }
        self.reset_state(window, cx);
        self.form.source.pending_schema = prefill.schema.clone().unwrap_or_default();
        self.form.pending_tables = if prefill.tables.is_empty() { None } else { Some(prefill.tables.clone()) };
        self.form.target.pending_schema = prefill.target_schema.clone().unwrap_or_default();
        if let Some(id) = prefill.connection_id.clone().filter(|id| !id.is_empty()) {
            self.assign_connection(Side::Source, &id);
            self.start_side(Side::Source, prefill.catalog.clone(), prefill.database.clone(), cx);
        }
        if let Some(id) = prefill.target_connection_id.clone().filter(|id| !id.is_empty()) {
            self.assign_connection(Side::Target, &id);
            self.start_side(Side::Target, None, prefill.target_database.clone(), cx);
        }
        self.sync(cx);
        cx.notify();
    }

    /// `resetState` (DTD:650-682). A pending submission is cancelled by the owner (Task 7).
    pub fn reset_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.task_load.cancel();
        self.cancel_pending_transfer(cx);
        self.invalidate_all();
        self.form.reset();
        self.submitting = false;
        self.active_task_name = None;
        self.object_tree.update(cx, |tree, cx| {
            tree.set_groups(Vec::new(), cx);
            tree.set_selection(Vec::new(), cx);
            tree.set_loading(false, cx);
        });
        self.sync_batch_input(window, cx);
        self.object_tree.update(cx, |tree, cx| tree.set_search("", window, cx));
        self.sync(cx);
    }
}

// ---------------------------------------------------------------------------------------------
// The submission's cancel triggers (DTD:891-910) and the saved-task pane
// ---------------------------------------------------------------------------------------------

impl DataTransferDialog {
    /// `cancelPendingTransfer` (DTD:1091-1101): the submission is invalidated (a later await opens no
    /// prompt and starts nothing), `pendingTransferId` is dropped and `isSubmitting` is false. A prompt
    /// already on screen is answered by its owner; R5 keeps the form from changing under it.
    pub fn cancel_pending_transfer(&mut self, cx: &mut Context<Self>) {
        self.submission.cancel();
        self.pending_transfer_id = None;
        if self.submitting {
            self.submitting = false;
            cx.notify();
        }
    }

    /// The watchers of DTD:893-894, synchronous: a changed form snapshot or active task cancels.
    fn watch_form(&mut self, cx: &mut Context<Self>) {
        let watched = (config_snapshot(&self.form.current_config()), self.form.active_task_id.clone());
        if watched != self.watched {
            self.watched = watched;
            self.cancel_pending_transfer(cx);
        }
        self.watch_target_safety(cx);
        self.refresh_task_state(cx);
    }

    /// The watcher of DTD:902-909: the target's `read_only`, `is_production` and `production_databases`.
    fn watch_target_safety(&mut self, cx: &mut Context<Self>) {
        let safety = self
            .config(&self.form.target.connection_id)
            .map(|config| format!("{}|{}|{:?}", config.read_only, config.is_production, config.production_databases))
            .unwrap_or_default();
        if safety != self.target_safety {
            self.target_safety = safety;
            self.cancel_pending_transfer(cx);
        }
    }

    /// `activeTaskName` (DTD:850) and the tree's `selectedTaskId`.
    pub(super) fn refresh_task_state(&mut self, cx: &mut Context<Self>) {
        let name = self.store.as_ref().and_then(|store| {
            let id = self.form.active_task_id.as_deref()?;
            store.read(cx).library().task(id).map(|task| task.name.clone())
        });
        let name = name.map(SharedString::from);
        if name != self.active_task_name {
            self.active_task_name = name;
            cx.notify();
        }
        if let Some(tree) = self.tree.clone() {
            let selected = self.form.active_task_id.clone();
            tree.update(cx, |tree, cx| tree.set_selected(selected, cx));
        }
    }

    /// What a finished transfer refreshes in the sidebar (`refreshObjectListTreeNode`). Not run for a
    /// data-only transfer (DTD:815).
    pub fn set_on_target_refresh(&mut self, refresh: Rc<dyn Fn(&TransferRequest, &mut App)>) {
        self.on_target_refresh = Some(refresh);
    }

    /// The saved-task tree's events (DTD:1017-1035).
    fn on_tree_event(&mut self, event: TaskTreeEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            TaskTreeEvent::Select(task) => {
                if self.form.active_task_id.as_deref() == Some(task.id.as_str()) && !self.form.is_dirty() {
                    return;
                }
                self.request_discardable_action(DiscardableAction::Open(Box::new(task)), window, cx);
            }
            TaskTreeEvent::NewBlank => self.request_discardable_action(DiscardableAction::Blank, window, cx),
            // `onSelectedTaskIdUpdate(null)`: the active task was deleted, so no stale config lingers.
            TaskTreeEvent::SelectedCleared => {
                if self.form.active_task_id.is_some() {
                    self.reset_state(window, cx);
                }
            }
        }
    }
}

impl Drop for DataTransferDialog {
    /// `onBeforeUnmount(cancelPendingTransfer)` (DTD:910): a released dialog starts nothing.
    fn drop(&mut self) {
        self.submission.cancel();
    }
}

/// What a discard confirm guards (`requestDiscardableAction`, DTD:1001-1008).
pub(super) enum DiscardableAction {
    Open(Box<super::library::TransferTask>),
    Blank,
}

// ---------------------------------------------------------------------------------------------
// Accessors for the owner (Task 7) and the tests
// ---------------------------------------------------------------------------------------------

impl DataTransferDialog {
    pub fn form(&self) -> &TransferForm {
        &self.form
    }

    /// The form for the saved-task load and the submission (Task 7). Call [`Self::sync_widgets`]
    /// after changing it, and [`Self::load_objects`] when the source context changed.
    pub fn form_mut(&mut self) -> &mut TransferForm {
        &mut self.form
    }

    pub fn task_load(&self) -> &TaskLoadTracker {
        &self.task_load
    }

    pub fn object_tree(&self) -> &Entity<ObjectSelectionTree> {
        &self.object_tree
    }

    /// The saved-task tree of the 240 px left pane (Task 7).
    pub fn set_task_tree(&mut self, view: Option<AnyView>, cx: &mut Context<Self>) {
        self.task_tree = view;
        cx.notify();
    }

    /// `activeTaskName` of the title (DTD:1158).
    pub fn set_active_task_name(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.active_task_name = name.map(SharedString::from);
        cx.notify();
    }

    /// `isSubmitting`: the footer disables Save and Start and Start shows the spinner.
    pub fn set_submitting(&mut self, submitting: bool, cx: &mut Context<Self>) {
        if self.submitting != submitting {
            self.submitting = submitting;
            cx.notify();
        }
    }

    pub fn is_submitting(&self) -> bool {
        self.submitting
    }

    /// The Start button's enabled state (`canStart && !isSubmitting`).
    pub fn start_enabled(&self) -> bool {
        self.form.can_start() && !self.submitting
    }

    /// The Save button's enabled state (`canSaveConfig && !isSubmitting`).
    pub fn save_enabled(&self) -> bool {
        self.form.can_save_config() && !self.submitting
    }

    /// `sourceCatalogs.length > 1` (DTD:1192).
    pub fn shows_catalog_select(&self, side: Side) -> bool {
        self.form_side(side).catalogs.len() > 1
    }

    /// `sourceSchemas.length` (DTD:1226).
    pub fn shows_schema_select(&self, side: Side) -> bool {
        !self.form_side(side).schemas.is_empty()
    }

    /// `:disabled="!sourceDatabases.length"` (DTD:1215).
    pub fn database_select_disabled(&self, side: Side) -> bool {
        self.form_side(side).databases.is_empty()
    }

    /// The connections the pickers list (DTD:68): those whose transfer type supports transfer.
    pub fn picker_connection_ids(&self) -> Vec<String> {
        self.transfer_configs().map(|config| config.id.clone()).collect()
    }

    pub(super) fn form_side(&self, side: Side) -> &TransferSide {
        match side {
            Side::Source => &self.form.source,
            Side::Target => &self.form.target,
        }
    }

    pub(super) fn form_side_mut(&mut self, side: Side) -> &mut TransferSide {
        match side {
            Side::Source => &mut self.form.source,
            Side::Target => &mut self.form.target,
        }
    }

    fn widgets(&self, side: Side) -> &SideWidgets {
        match side {
            Side::Source => &self.source,
            Side::Target => &self.target,
        }
    }

    pub(super) fn config(&self, id: &str) -> Option<&ConnectionConfig> {
        self.configs.iter().find(|config| config.id == id)
    }

    fn transfer_configs(&self) -> impl Iterator<Item = &ConnectionConfig> {
        self.configs.iter().filter(|config| supports_transfer(&transfer_database_type(config)))
    }

    /// `sqlConnections` into the pickers.
    fn apply_connection_list(&mut self, cx: &mut Context<Self>) {
        let connections: Vec<PickerConnection> = self
            .transfer_configs()
            .map(|config| PickerConnection {
                id: config.id.clone(),
                name: config.name.trim().to_string(),
                icon_type: connection_icon_type(config.db_type.as_str(), config.driver_profile.as_deref()).to_string(),
                production: production_context(Some(config), None).active,
            })
            .collect();
        let layout = self.layout.clone();
        for widgets in [&self.source, &self.target] {
            let connections = connections.clone();
            let layout = layout.clone();
            widgets.connection.update(cx, |select, cx| select.set_connections(connections, layout, cx));
        }
    }

    /// `store.connections` changing under an open dialog: the pickers list the new set.
    pub fn set_connections(&mut self, configs: Vec<ConnectionConfig>, layout: SidebarLayout, cx: &mut Context<Self>) {
        self.configs = configs;
        self.layout = layout;
        self.apply_connection_list(cx);
        // The target's read-only and production flags changed under a pending submission (DTD:902-909).
        self.watch_target_safety(cx);
        cx.notify();
    }
}

// ---------------------------------------------------------------------------------------------
// The load chain (DTD:261-605)
// ---------------------------------------------------------------------------------------------

impl DataTransferDialog {
    fn generation(&self, side: Side) -> u64 {
        match side {
            Side::Source => self.source_generation,
            Side::Target => self.target_generation,
        }
    }

    pub(super) fn bump(&mut self, side: Side) -> u64 {
        let slot = match side {
            Side::Source => &mut self.source_generation,
            Side::Target => &mut self.target_generation,
        };
        *slot += 1;
        *slot
    }

    /// A late result is dropped unless the side still has the generation it started with and the
    /// connection it was asked for.
    pub(super) fn is_current(&self, side: Side, generation: u64, connection_id: &str) -> bool {
        self.generation(side) == generation && self.form_side(side).connection_id == connection_id
    }

    fn invalidate_all(&mut self) {
        self.bump(Side::Source);
        self.bump(Side::Target);
        self.objects_generation += 1;
    }

    /// Puts a connection on a side with a clean slate (the connection watchers, DTD:482-504, 550-571).
    pub(super) fn assign_connection(&mut self, side: Side, id: &str) {
        let (db_type, transfer_type) = match self.config(id) {
            Some(config) => (Some(config.db_type.as_str().to_string()), Some(transfer_database_type(config))),
            None => (None, None),
        };
        let pending_schema = std::mem::take(&mut self.form_side_mut(side).pending_schema);
        let state = self.form_side_mut(side);
        *state = TransferSide { connection_id: id.to_string(), db_type, transfer_type, ..TransferSide::default() };
        // The open prefill sets `pendingSourceSchemaPrefill` before the connection; a user's pick clears it.
        state.pending_schema = pending_schema;
        if side == Side::Source {
            self.objects_generation += 1;
            self.form.object_groups.clear();
            self.form.selected.clear();
        }
    }

    /// `watch(sourceConnectionId)` / `watch(targetConnectionId)` for a user's pick.
    pub fn set_connection(&mut self, side: Side, id: String, cx: &mut Context<Self>) {
        if self.form_side(side).connection_id == id {
            return;
        }
        self.assign_connection(side, &id);
        // `pendingSourceSchemaPrefill = ""` (DTD:492, 560) and the table prefill (DTD:493).
        self.form_side_mut(side).pending_schema.clear();
        if side == Side::Source {
            self.form.pending_tables = None;
            self.push_groups(cx);
        }
        self.start_side(side, None, None, cx);
        self.sync(cx);
        cx.notify();
    }

    pub fn set_source_connection(&mut self, id: String, cx: &mut Context<Self>) {
        self.set_connection(Side::Source, id, cx);
    }

    pub fn set_target_connection(&mut self, id: String, cx: &mut Context<Self>) {
        self.set_connection(Side::Target, id, cx);
    }

    /// A new connection (`isCatalogCapable` branch of DTD:494-503): the shared loader from the catalogs on.
    /// `want_catalog` and `want_database` are the open prefill's.
    fn start_side(
        &mut self,
        side: Side,
        want_catalog: Option<String>,
        want_database: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let generation = self.bump(side);
        let id = self.form_side(side).connection_id.clone();
        if self.config(&id).is_none() {
            return;
        }
        let load = SideLoad { catalog: want_catalog, database: want_database, ..SideLoad::default() };
        self.spawn_side_load(side, generation, LoadStage::Catalogs, load, cx);
    }

    /// `watch(sourceCatalog)` / `watch(targetCatalog)` (DTD:506-518, 573-585).
    pub fn set_catalog(&mut self, side: Side, catalog: String, cx: &mut Context<Self>) {
        if self.form_side(side).catalog == catalog || self.form_side(side).connection_id.is_empty() {
            return;
        }
        let generation = self.bump(side);
        let state = self.form_side_mut(side);
        state.catalog = catalog.clone();
        state.database.clear();
        state.databases.clear();
        state.schemas.clear();
        state.schema.clear();
        if side == Side::Source {
            self.clear_objects(cx);
        }
        if !catalog.is_empty() {
            self.spawn_side_load(side, generation, LoadStage::Databases, SideLoad::default(), cx);
        }
        self.sync(cx);
        cx.notify();
    }

    /// `watch(sourceDatabase)` / `watch(targetDatabase)` (DTD:520-540, 587-605) for a user's pick:
    /// ignored when the option did not change.
    pub fn set_database(&mut self, side: Side, option: String, cx: &mut Context<Self>) {
        if self.form_side(side).database == option {
            return;
        }
        self.apply_database(side, option, cx);
    }

    /// The database option at once, then (when it names a database) the schema stage of the shared loader.
    fn apply_database(&mut self, side: Side, option: String, cx: &mut Context<Self>) {
        let generation = self.bump(side);
        self.apply_database_state(side, option.clone(), cx);
        if is_transfer_database_selected(&option) {
            self.spawn_side_load(side, generation, LoadStage::Schema, SideLoad::default(), cx);
        }
    }

    /// `watch(sourceSchema)` (DTD:542-548): the source's schema decides its object list.
    pub(super) fn after_schema(&mut self, side: Side, cx: &mut Context<Self>) {
        if side == Side::Source {
            self.load_objects(cx);
        }
        self.sync(cx);
        cx.notify();
    }

    /// A schema picked in the select.
    pub fn set_schema(&mut self, side: Side, schema: String, cx: &mut Context<Self>) {
        if self.form_side(side).schema == schema {
            return;
        }
        self.form_side_mut(side).schema = schema;
        self.after_schema(side, cx);
    }

    /// `objectGroups = {}; selectedObjects = {}` of the watchers.
    pub(super) fn clear_objects(&mut self, cx: &mut Context<Self>) {
        self.objects_generation += 1;
        self.form.loading_objects = false;
        self.form.object_groups.clear();
        self.form.selected.clear();
        self.push_groups(cx);
        self.object_tree.update(cx, |tree, cx| tree.set_loading(false, cx));
    }

    /// The form's groups and selection into the tree.
    pub(super) fn push_groups(&mut self, cx: &mut Context<Self>) {
        let groups = self.form.object_groups.clone();
        let selected = self.form.selected.clone();
        self.object_tree.update(cx, |tree, cx| {
            tree.set_groups(groups, cx);
            tree.set_selection(selected, cx);
        });
    }

    /// `loadObjects` (DTD:419-469) over the source's current context.
    pub fn load_objects(&mut self, cx: &mut Context<Self>) {
        self.load_objects_task(cx).detach();
    }

    /// [`Self::load_objects`] as a task that ends when the list is applied (or found stale): the
    /// saved-task load awaits it before it takes the saved snapshot.
    pub(super) fn load_objects_task(&mut self, cx: &mut Context<Self>) -> Task<()> {
        self.objects_generation += 1;
        let generation = self.objects_generation;
        let (connection_id, option, database, schema_value, db_type, transfer_type) = {
            let state = &self.form.source;
            (
                state.connection_id.clone(),
                state.database.clone(),
                state.database_name(),
                state.schema.clone(),
                state.db_type.clone(),
                state.transfer_type.clone(),
            )
        };
        if connection_id.is_empty() || !is_transfer_database_selected(&option) {
            self.form.object_groups.clear();
            self.push_groups(cx);
            return Task::ready(());
        }
        let catalog = Some(self.form.source.catalog.clone()).filter(|catalog| !catalog.is_empty());
        let snapshot = (connection_id.clone(), option, catalog.clone(), schema_value.clone());
        self.form.loading_objects = true;
        self.object_tree.update(cx, |tree, cx| tree.set_loading(true, cx));
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let current = |this: &Self| this.objects_generation == generation && this.source_snapshot() == snapshot;
            let groups: Option<Groups> = if db_type.as_deref() == Some("mongodb") {
                backend
                    .mongo_collections(connection_id.clone(), database.clone())
                    .await
                    .ok()
                    .map(|collections| vec![(TransferObjectKind::Table, collections)])
            } else {
                let needs_schema = db_type.as_deref().is_some_and(is_schema_aware);
                let schema =
                    if needs_schema && !schema_value.is_empty() { schema_value.clone() } else { database.clone() };
                let mut groups: Groups = Vec::new();
                let mut stale = false;
                for kind in transfer_object_kinds_for_database(transfer_type.as_deref()) {
                    let names = if kind == TransferObjectKind::Table {
                        backend
                            .tables(connection_id.clone(), database.clone(), schema.clone(), catalog.clone())
                            .await
                            .map(|tables| {
                                tables
                                    .into_iter()
                                    .filter(|table| table.table_type == "TABLE" || table.table_type == "BASE TABLE")
                                    .map(|table| table.name)
                                    .collect::<Vec<_>>()
                            })
                    } else {
                        backend
                            .objects(connection_id.clone(), database.clone(), schema.clone(), kind, catalog.clone())
                            .await
                    };
                    // A per-kind failure is an empty group (DTD:456-458).
                    groups.push((kind, names.unwrap_or_default()));
                    if !this.update(cx, |this, _| current(this)).unwrap_or(false) {
                        stale = true;
                        break;
                    }
                }
                (!stale).then_some(groups)
            };
            let _ = this.update(cx, |this, cx| {
                if !current(this) {
                    return;
                }
                this.form.loading_objects = false;
                this.object_tree.update(cx, |tree, cx| tree.set_loading(false, cx));
                if let Some(groups) = groups {
                    this.apply_loaded_groups(groups, cx);
                } else {
                    this.form.object_groups.clear();
                    this.push_groups(cx);
                }
                this.sync(cx);
                cx.notify();
            });
        })
    }

    fn source_snapshot(&self) -> (String, String, Option<String>, String) {
        let state = &self.form.source;
        (
            state.connection_id.clone(),
            state.database.clone(),
            Some(state.catalog.clone()).filter(|catalog| !catalog.is_empty()),
            state.schema.clone(),
        )
    }

    /// `objectGroups = groups; applyPendingTableSelection(); applyPendingObjectSelection()`. A selection
    /// the new list no longer has (a schema change) is dropped, the prefill's and the saved task's are
    /// applied against the list.
    fn apply_loaded_groups(&mut self, groups: Groups, cx: &mut Context<Self>) {
        self.form.object_groups = groups;
        let available = self.form.object_groups.clone();
        self.form.selected = std::mem::take(&mut self.form.selected)
            .into_iter()
            .map(|(kind, names)| {
                let items: HashSet<&String> = available
                    .iter()
                    .find(|(group, _)| *group == kind)
                    .map(|(_, items)| items.iter().collect())
                    .unwrap_or_default();
                (kind, names.into_iter().filter(|name| items.contains(name)).collect::<Vec<_>>())
            })
            .filter(|(_, names)| !names.is_empty())
            .collect();
        self.form.apply_pending_tables();
        self.form.apply_pending_objects();
        self.push_groups(cx);
    }
}

// ---------------------------------------------------------------------------------------------
// Swap and the options
// ---------------------------------------------------------------------------------------------

impl DataTransferDialog {
    /// `swapSourceAndTarget` (DTD:688-764): the sides trade places whole, no watcher chain runs, the
    /// object tree is cleared and reloaded from the new source. A running task load is cancelled.
    pub fn swap(&mut self, cx: &mut Context<Self>) {
        if !self.form.swap() {
            return;
        }
        self.task_load.cancel();
        self.invalidate_all();
        self.form.loading_objects = false;
        self.push_groups(cx);
        self.object_tree.update(cx, |tree, cx| tree.set_loading(false, cx));
        self.load_objects(cx);
        self.sync(cx);
        cx.notify();
    }

    /// The swap clears the search box too (DTD:759).
    pub fn swap_with_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.swap(cx);
        self.object_tree.update(cx, |tree, cx| tree.set_search("", window, cx));
    }

    pub fn set_content(&mut self, content: TransferContent, cx: &mut Context<Self>) {
        self.form.content = content;
        self.sync(cx);
        cx.notify();
    }

    /// `targetTableStrategy` setter. A rebuild the target or the content cannot do is refused (the
    /// disabled `SelectItem`, DTD:1356).
    pub fn set_strategy(&mut self, strategy: TransferStrategy, cx: &mut Context<Self>) {
        if strategy == TransferStrategy::Rebuild && self.form.rebuild_unavailable().is_some() {
            self.sync(cx);
            return;
        }
        self.form.selected_strategy = strategy;
        self.sync(cx);
        cx.notify();
    }

    pub fn set_name_case(&mut self, name_case: TransferTableNameCase, cx: &mut Context<Self>) {
        self.form.name_case = name_case;
        self.sync(cx);
        cx.notify();
    }

    pub fn set_quote_target_column_names(&mut self, quote: bool, cx: &mut Context<Self>) {
        self.form.quote_target_column_names = quote;
        self.sync(cx);
        cx.notify();
    }

    /// `v-model.number` of the batch size: digits only, blank is 0 (the backend takes 0 as its default).
    pub(super) fn set_batch_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let batch: usize = text.trim().parse().unwrap_or(0);
        if self.form.batch_size != batch {
            self.form.batch_size = batch;
            self.sync(cx);
            cx.notify();
        }
    }

    /// The batch size box, set to the form's value (a saved task's).
    pub fn sync_batch_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.form.batch_size.to_string();
        self.batch_input.update(cx, |input, cx| input.set_value(text, window, cx));
    }
}

// ---------------------------------------------------------------------------------------------
// Widget state
// ---------------------------------------------------------------------------------------------

fn field_trigger(width: f32) -> TriggerStyle {
    // `h-8 w-full justify-between text-xs`.
    TriggerStyle { height: 32., width, padding_x: 10., text_size: 12., radius: 6., mono: false }
}

fn strategy_value(strategy: TransferStrategy) -> &'static str {
    match strategy {
        TransferStrategy::Append => "append",
        TransferStrategy::Overwrite => "overwrite",
        TransferStrategy::Upsert => "upsert",
        TransferStrategy::Rebuild => "rebuild",
    }
}

fn strategy_from_value(value: &str) -> Option<TransferStrategy> {
    Some(match value {
        "append" => TransferStrategy::Append,
        "overwrite" => TransferStrategy::Overwrite,
        "upsert" => TransferStrategy::Upsert,
        "rebuild" => TransferStrategy::Rebuild,
        _ => return None,
    })
}

fn name_case_value(name_case: &TransferTableNameCase) -> &'static str {
    match name_case {
        TransferTableNameCase::Preserve => "preserve",
        TransferTableNameCase::Lower => "lower",
        TransferTableNameCase::Upper => "upper",
    }
}

fn name_case_from_value(value: &str) -> TransferTableNameCase {
    match value {
        "lower" => TransferTableNameCase::Lower,
        "upper" => TransferTableNameCase::Upper,
        _ => TransferTableNameCase::Preserve,
    }
}

/// The strategy select's option label (DTD:1354-1357).
fn strategy_label_key(value: &str, structure_only: bool) -> &'static str {
    match (value, structure_only) {
        ("append", true) => "transfer.modeKeepExisting",
        ("append", false) => "transfer.modeAppend",
        ("overwrite", _) => "transfer.modeOverwrite",
        ("upsert", _) => "transfer.modeUpsert",
        ("rebuild", true) => "transfer.modeRebuildStructure",
        _ => "transfer.modeRebuild",
    }
}

impl DataTransferDialog {
    /// Pushes the form into the selects and the tree. Called after every state change; the owner calls
    /// it after editing [`Self::form_mut`].
    pub fn sync_widgets(&mut self, cx: &mut Context<Self>) {
        // The tree too: a saved task's selection written to the form shows without an object load.
        self.push_groups(cx);
        self.sync(cx);
        cx.notify();
    }

    pub(super) fn sync(&mut self, cx: &mut Context<Self>) {
        self.watch_form(cx);
        let default_label = t(cx, "editor.defaultDatabase").to_string();
        let none_label = t(cx, "editor.noDatabase").to_string();
        for side in [Side::Source, Side::Target] {
            let state = self.form_side(side).clone();
            let widgets = match side {
                Side::Source => &self.source,
                Side::Target => &self.target,
            };
            widgets.connection.update(cx, |select, cx| select.set_value(state.connection_id.clone(), cx));
            widgets.catalog.update(cx, |select, cx| {
                select
                    .set_options(state.catalogs.iter().map(|catalog: &CatalogInfo| catalog.name.clone()).collect(), cx);
                select.set_value(state.catalog.clone(), cx);
            });
            let db_type = state.db_type.clone();
            let (default_label, none_label) = (default_label.clone(), none_label.clone());
            widgets.database.update(cx, |select, cx| {
                select.set_options(state.databases.clone(), cx);
                select.set_value(state.database.clone(), cx);
                select.set_disabled(state.databases.is_empty(), cx);
                // `databaseOptionLabel` (DTD:152-158).
                select.set_display_name(
                    Rc::new(move |option: &str| {
                        let database = decode_transfer_database_option(db_type.as_deref(), option);
                        format_database_label(db_type.as_deref(), &database, &default_label, &none_label)
                    }),
                    cx,
                );
            });
            widgets.schema.update(cx, |select, cx| {
                select.set_options(state.schemas.clone(), cx);
                select.set_value(state.schema.clone(), cx);
            });
        }

        let structure_only = self.form.content == TransferContent::StructureOnly;
        let options: Vec<String> = if structure_only {
            vec!["append".into(), "rebuild".into()]
        } else {
            vec!["append".into(), "overwrite".into(), "upsert".into(), "rebuild".into()]
        };
        let strategy = strategy_value(self.form.effective_strategy()).to_string();
        let labels: Vec<(String, String)> = options
            .iter()
            .map(|value| (value.clone(), t(cx, strategy_label_key(value, structure_only)).to_string()))
            .collect();
        // `<SelectItem value="rebuild" :disabled="rebuildDisabled">` (DTD:1356).
        let rebuild_disabled = self.form.rebuild_unavailable().is_some();
        self.strategy_select.update(cx, |select, cx| {
            select.set_option_disabled(Rc::new(move |option: &str| rebuild_disabled && option == "rebuild"), cx);
            select.set_options(options, cx);
            select.set_value(strategy, cx);
            select.set_display_name(
                Rc::new(move |option: &str| {
                    labels.iter().find(|(value, _)| value == option).map(|(_, label)| label.clone()).unwrap_or_default()
                }),
                cx,
            );
        });
        let case_labels = [
            ("preserve", t(cx, "transfer.tableNameCasePreserve").to_string()),
            ("lower", t(cx, "transfer.tableNameCaseLower").to_string()),
            ("upper", t(cx, "transfer.tableNameCaseUpper").to_string()),
        ];
        let case = name_case_value(&self.form.name_case).to_string();
        self.name_case_select.update(cx, |select, cx| {
            select.set_options(vec!["preserve".into(), "lower".into(), "upper".into()], cx);
            select.set_value(case, cx);
            select.set_display_name(
                Rc::new(move |option: &str| {
                    case_labels
                        .iter()
                        .find(|(value, _)| *value == option)
                        .map(|(_, label)| label.clone())
                        .unwrap_or_default()
                }),
                cx,
            );
        });

        let disabled = self.form.disabled_groups();
        let hint = t(cx, self.form.disabled_hint_key());
        self.object_tree.update(cx, |tree, cx| tree.set_disabled(disabled, hint, cx));
    }
}

// ---------------------------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------------------------

/// `Label class="text-xs"`: `text-xs leading-none font-medium`.
fn label_xs(text: SharedString) -> gpui_kit::Div {
    div().text_size(ds(12.)).line_height(ds(12.)).font_weight(FontWeight::MEDIUM).child(text)
}

/// `Button size="sm"`: `h-7 gap-1 px-2.5 text-[0.8rem]`.
fn sm_button(
    id: &'static str,
    variant: ButtonVariant,
    leading: Option<AnyElement>,
    label: SharedString,
    disabled: bool,
    theme: &DbxTheme,
) -> Stateful<gpui_kit::Div> {
    button_frame(id, variant, disabled, theme)
        .h(ds(28.))
        .px(ds(10.))
        .gap(ds(4.))
        .text_size(ds(12.8))
        .line_height(ds(16.))
        .children(leading)
        .child(label)
}

/// A native radio: `h-3.5 w-3.5`.
fn radio(checked: bool, theme: &DbxTheme) -> gpui_kit::Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(ds(14.))
        .rounded_full()
        .border_1()
        .border_color(if checked { theme.primary } else { theme.input })
        .bg(if checked { theme.primary } else { theme.background })
        .when(checked, |circle| circle.child(div().size(ds(6.)).rounded_full().bg(theme.primary_foreground)))
}

/// `Switch size="sm"`: 24 x 14 px with a 12 px thumb.
fn switch_sm(checked: bool, theme: &DbxTheme) -> gpui_kit::Div {
    let (border, track) = match (checked, theme.dark) {
        (true, _) => (theme.primary, theme.primary),
        (false, false) => (with_opacity(theme.border, 0.8), theme.input),
        (false, true) => (with_opacity(theme.border, 0.9), with_opacity(theme.input, 0.8)),
    };
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .w(ds(24.))
        .h(ds(14.))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(track)
        .child(div().size(ds(12.)).ml(ds(if checked { 10. } else { 0. })).rounded_full().bg(if checked {
            theme.primary_foreground
        } else if theme.dark {
            theme.foreground
        } else {
            theme.background
        }))
}

fn muted_xs(text: SharedString, theme: &DbxTheme) -> gpui_kit::Div {
    div().text_size(ds(12.)).line_height(ds(16.)).text_color(theme.muted_foreground).child(text)
}

impl DataTransferDialog {
    fn render_side(&self, side: Side, cx: &mut Context<Self>) -> AnyElement {
        let widgets = self.widgets(side);
        let (title_key, color, conn_key, catalog_key, database_key, schema_key, prefix) = match side {
            Side::Source => (
                "transfer.source",
                tailwind("blue-500"),
                "transfer.sourceConnection",
                "transfer.sourceCatalog",
                "transfer.sourceDatabase",
                "transfer.sourceSchema",
                "transfer-source",
            ),
            Side::Target => (
                "transfer.target",
                tailwind("green-500"),
                "transfer.targetConnection",
                "transfer.targetCatalog",
                "transfer.targetDatabase",
                "transfer.targetSchema",
                "transfer-target",
            ),
        };
        let field = |selector: String, key: &str, control: AnyElement, cx: &App| {
            v_flex()
                .debug_selector(move || selector.clone())
                .gap(ds(6.))
                .child(label_xs(t(cx, key)))
                .child(div().w_full().min_w_0().child(control))
        };
        let mut column = v_flex()
            .flex_1()
            .min_w_0()
            .gap(ds(12.))
            .child(
                div()
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color)
                    .child(t(cx, title_key)),
            )
            .child(field(
                format!("{prefix}-connection-field"),
                conn_key,
                widgets.connection.clone().into_any_element(),
                cx,
            ));
        if self.shows_catalog_select(side) {
            column = column.child(field(
                format!("{prefix}-catalog-field"),
                catalog_key,
                widgets.catalog.clone().into_any_element(),
                cx,
            ));
        }
        column = column.child(field(
            format!("{prefix}-database-field"),
            database_key,
            widgets.database.clone().into_any_element(),
            cx,
        ));
        if self.shows_schema_select(side) {
            column = column.child(field(
                format!("{prefix}-schema-field"),
                schema_key,
                widgets.schema.clone().into_any_element(),
                cx,
            ));
        }
        column.into_any_element()
    }

    fn render_objects(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let tables = self.form.object_groups.iter().find(|(kind, _)| *kind == TransferObjectKind::Table);
        let count = tables
            .filter(|(_, items)| !items.is_empty())
            .map(|(_, items)| format!("({}/{})", self.form.selected_tables().len(), items.len()));
        let header = h_flex().items_center().justify_between().child(
            div()
                .flex()
                .gap(ds(4.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child(t(cx, "transfer.objects").to_uppercase())
                .children(count.map(|count| div().text_color(with_opacity(theme.muted_foreground, 0.6)).child(count))),
        );
        let source = &self.form.source;
        let select_first =
            (!self.form.loading_objects && source.connection_id.is_empty()) || source.database.is_empty();
        v_flex()
            .debug_selector(|| "transfer-objects".into())
            .min_h_0()
            .gap(ds(8.))
            .child(header)
            .when(select_first, |section| {
                section.child(
                    div()
                        .debug_selector(|| "transfer-select-source-first".into())
                        .py(ds(16.))
                        .flex()
                        .justify_center()
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .text_color(theme.muted_foreground)
                        .child(t(cx, "transfer.selectSourceFirst")),
                )
            })
            .child(self.object_tree.clone())
            .when(self.form.show_cross_family_view_hint(), |section| {
                // `mt-1.5 rounded-md border border-amber-300/40 bg-amber-50 px-2 py-1.5 text-xs text-amber-700`.
                section.child(
                    div()
                        .debug_selector(|| "transfer-cross-family-hint".into())
                        .mt(ds(6.))
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(with_opacity(tailwind("amber-300"), 0.4))
                        .bg(tailwind("amber-50"))
                        .px(ds(8.))
                        .py(ds(6.))
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .text_color(tailwind("amber-700"))
                        .child(t(cx, "transfer.crossFamilyViewHint")),
                )
            })
            .into_any_element()
    }

    fn content_radio(
        &self,
        id: &'static str,
        content: TransferContent,
        label_key: &str,
        hint_key: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let checked = self.form.content == content;
        h_flex()
            .id(id)
            .debug_selector(move || id.to_string())
            .items_center()
            .gap(ds(8.))
            .cursor_pointer()
            .text_size(ds(12.))
            .line_height(ds(16.))
            .child(radio(checked, &theme))
            .child(t(cx, label_key))
            .children(hint_key.map(|key| div().text_color(with_opacity(theme.muted_foreground, 0.7)).child(t(cx, key))))
            .on_click(cx.listener(move |this, _, _, cx| this.set_content(content, cx)))
            .into_any_element()
    }

    fn render_options(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let rebuild_hint = self.form.rebuild_unavailable().map(|reason| match reason {
            RebuildUnavailable::DataOnly => t(cx, "transfer.rebuildDataOnlyDisabled"),
            RebuildUnavailable::Unsupported => t(cx, "transfer.rebuildUnsupportedDisabled"),
        });
        let row = |selector: &'static str, key: &str, control: AnyElement, cx: &App| {
            h_flex()
                .debug_selector(move || selector.to_string())
                .items_center()
                .gap(ds(12.))
                .child(div().flex_shrink_0().child(label_xs(t(cx, key))))
                .child(control)
        };
        let mut options = v_flex()
            .debug_selector(|| "transfer-options".into())
            .gap(ds(10.))
            .child(
                v_flex().gap(ds(4.)).child(label_xs(t(cx, "transfer.content"))).child(
                    v_flex()
                        .gap(ds(4.))
                        .child(self.content_radio(
                            "transfer-content-structure-and-data",
                            TransferContent::StructureAndData,
                            "transfer.contentStructureAndData",
                            None,
                            cx,
                        ))
                        .child(self.content_radio(
                            "transfer-content-structure-only",
                            TransferContent::StructureOnly,
                            "transfer.contentStructureOnly",
                            Some("transfer.contentStructureOnlyHint"),
                            cx,
                        ))
                        .child(self.content_radio(
                            "transfer-content-data-only",
                            TransferContent::DataOnly,
                            "transfer.contentDataOnly",
                            Some("transfer.contentDataOnlyHint"),
                            cx,
                        )),
                ),
            )
            .child(row(
                "transfer-strategy-row",
                "transfer.targetTableHandling",
                self.strategy_select.clone().into_any_element(),
                cx,
            ))
            .children(
                rebuild_hint
                    .map(|hint| div().debug_selector(|| "transfer-rebuild-hint".into()).child(muted_xs(hint, &theme))),
            )
            .child(row(
                "transfer-name-case-row",
                "transfer.targetTableNameCase",
                self.name_case_select.clone().into_any_element(),
                cx,
            ));
        if self.form.show_target_column_quote_option() {
            let checked = self.form.quote_target_column_names;
            let toggle = h_flex()
                .id("transfer-quote-target-column-names")
                .debug_selector(|| "transfer-quote-target-column-names".into())
                .cursor_pointer()
                .child(switch_sm(checked, &theme))
                .on_click(cx.listener(move |this, _, _, cx| this.set_quote_target_column_names(!checked, cx)))
                .into_any_element();
            options = options.child(row("transfer-quote-row", "transfer.quoteTargetColumnNames", toggle, cx));
        }
        // `Input class="h-7 text-xs w-24"` (DTD:1385).
        let batch = div()
            .debug_selector(|| "transfer-batch-size".into())
            .w(ds(96.))
            .child(Styled::h(Input::new(&self.batch_input), ds(28.)).text_size(ds(12.)).rounded(theme.radius_md))
            .into_any_element();
        options.child(row("transfer-batch-row", "transfer.batchSize", batch, cx)).into_any_element()
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let start_enabled = self.start_enabled();
        let save_enabled = self.save_enabled();
        let save_label =
            t(cx, if self.form.active_task_id.is_some() { "transfer.saveConfig" } else { "transfer.saveAsNewTask" });
        let leading: AnyElement = if self.submitting {
            spinner(theme.primary_foreground).into_any_element()
        } else {
            icon(IconName::ArrowRightLeft, 14., theme.primary_foreground).into_any_element()
        };
        h_flex()
            .w_full()
            .justify_end()
            .gap(ds(8.))
            .p(ds(16.))
            .border_t_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.5))
            .child(
                sm_button("transfer-cancel", ButtonVariant::Outline, None, t(cx, "transfer.cancel"), false, &theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        // `watch(open)` closing cancels a pending submission (DTD:895-901).
                        this.cancel_pending_transfer(cx);
                        cx.emit(DataTransferEvent::Close);
                    })),
            )
            .child(sm_button("transfer-save", ButtonVariant::Outline, None, save_label, !save_enabled, &theme).when(
                save_enabled,
                |button| {
                    button.on_click(cx.listener(|this, _, window, cx| {
                        cx.emit(DataTransferEvent::SaveConfigRequested);
                        this.save_config(window, cx);
                    }))
                },
            ))
            .child(
                sm_button(
                    "transfer-start",
                    ButtonVariant::Default,
                    Some(leading),
                    t(cx, "transfer.start"),
                    !start_enabled,
                    &theme,
                )
                .when(start_enabled, |button| {
                    button.on_click(cx.listener(|this, _, window, cx| {
                        cx.emit(DataTransferEvent::StartRequested);
                        this.request_start(window, cx);
                    }))
                }),
            )
            .into_any_element()
    }
}

/// The spinning `Loader2 w-3.5 h-3.5 mr-1.5` of the Start button.
fn spinner(color: gpui_kit::Rgba) -> impl IntoElement {
    svg().path(IconName::LoaderCircle.path()).size(ds(14.)).mr(ds(6.)).flex_shrink_0().text_color(color).with_animation(
        "transfer-spinner",
        Animation::new(Duration::from_secs(1)).repeat(),
        |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
    )
}

impl Render for DataTransferDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let (_, height) = dialog_size(window, cx);
        // `DialogTitle class="flex items-center gap-2"` with `ArrowRightLeft w-4 h-4`.
        let title = h_flex()
            .debug_selector(|| "transfer-title".into())
            .items_center()
            .gap(ds(8.))
            .text_size(ds(16.))
            .line_height(ds(16.))
            .font_weight(FontWeight::MEDIUM)
            .child(icon(IconName::ArrowRightLeft, 16., theme.foreground))
            .child(t(cx, "transfer.title"))
            .children(self.active_task_name.clone().map(|name| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(ds(12.))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(theme.muted_foreground)
                    .child(format!("\u{2014} {name}"))
            }));

        // `relative w-60 shrink-0 self-stretch border-r border-border`.
        let task_pane = div()
            .debug_selector(|| "transfer-task-pane".into())
            .relative()
            .w(ds(TASK_PANE_WIDTH))
            .flex_shrink_0()
            .h_full()
            .border_r_1()
            .border_color(theme.border)
            .children(self.task_tree.clone());

        let swap =
            icon_button("transfer-swap", IconName::ArrowLeftRight, 28., 14., ButtonVariant::Ghost, false, &theme)
                .on_click(cx.listener(|this, _, window, cx| this.swap_with_window(window, cx)));
        // `grid grid-cols-[1fr_auto_1fr] gap-4 items-start`.
        let pickers = h_flex()
            .debug_selector(|| "transfer-pickers".into())
            .items_start()
            .gap(ds(16.))
            .child(self.render_side(Side::Source, cx))
            .child(div().flex_shrink_0().pt(ds(32.)).child(swap))
            .child(self.render_side(Side::Target, cx));

        // `min-h-0 flex-1 overflow-y-auto pl-4 pr-1`, `flex flex-col gap-5 py-3`.
        let scroll =
            div().id("transfer-scroll").flex_1().min_w_0().min_h_0().overflow_y_scroll().pl(ds(16.)).pr(ds(4.)).child(
                v_flex()
                    .gap(ds(20.))
                    .py(ds(12.))
                    .child(pickers)
                    .child(self.render_objects(cx))
                    .child(self.render_options(cx)),
            );

        v_flex()
            .id("transfer-dialog")
            .debug_selector(|| "transfer-dialog".into())
            .relative()
            .w_full()
            .h(ds(height))
            .overflow_hidden()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .child(div().flex_shrink_0().px(ds(16.)).pt(ds(16.)).pb(ds(16.)).child(title))
            .child(
                // `flex min-h-0 flex-1 -ml-4` inside the 16 px content padding: the task pane starts at the edge.
                h_flex().flex_1().min_h_0().pr(ds(16.)).child(task_pane).child(scroll),
            )
            .child(self.render_footer(cx))
    }
}

#[cfg(test)]
#[path = "dialog_tests.rs"]
mod tests;
