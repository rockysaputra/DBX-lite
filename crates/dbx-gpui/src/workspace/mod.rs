//! Workspace shell: the window root (`App.vue:3504-3640`, classic layout).
//!
//! Toolbar on top ([`title_bar`]), then the panel row: the sidebar
//! ([`sidebar_panel`], when open) and the main pane (`flex-1 min-w-0`,
//! `--dbx-content`) holding the editor groups and the shared result pane
//! ([`editor_workspace`], each group an [`editor_group`]). No status
//! bar (ruling F2). The right panels ([`right_panels`], hosted by
//! `crate::panels::host`) follow the main pane: History is built (P2.7 Task 8);
//! SQL library, SQL files and AI mount later, and their toolbar toggles render
//! disabled until they do.
//!
//! Globals read: `Services`, `SettingsStore`, `EditorSettingsView`, `I18n`,
//! `DbxTheme` (each optional so partial test setups still render).

pub mod app_close;
pub mod app_menu;
pub mod close_confirm;
pub mod connection_actions;
pub mod data_tabs;
pub mod database_export_flow;
mod ddl_view;
pub mod diagram_flow;
pub mod document_tabs;
pub mod editor_group;
pub mod editor_workspace;
pub mod export_flow;
pub mod external_file_change;
pub mod external_sql;
mod format_on_save;
pub mod import_flow;
pub mod metrics;
pub mod object_actions;
pub mod object_source_tabs;
pub mod open_tabs;
pub mod query_tabs;
pub mod quick_open_flow;
pub mod redis_tabs;
pub mod resize;
pub mod result_cache_trim;
pub mod right_panels;
pub mod save_sql_dialog;
pub mod saved_sql;
pub mod settings_page;
pub mod shortcuts;
pub mod sidebar_export;
pub mod sidebar_panel;
pub mod sql_file_flow;
pub mod structure_tabs;
pub mod tab_actions;
pub mod tab_bar;
pub mod tab_host;
pub mod tab_switcher;
pub mod table_import_flow;
pub mod title_bar;
pub mod transfer_flow;
pub mod ui_scale;
pub mod welcome;
pub mod zen_mode;

#[cfg(test)]
mod export_tests;
#[cfg(test)]
mod import_tests;
#[cfg(test)]
mod saved_sql_tests;
#[cfg(test)]
pub(crate) mod tests;

use crate::workspace::metrics::{ds, rem_scale};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::{h_flex, tooltip::Tooltip, v_flex};
use gpui_kit::{
    div, prelude::*, App, Bounds, Context, Entity, MouseButton, Pixels, SharedString, Styled, Subscription, WeakEntity,
    Window,
};

use crate::connection_dialog::ConnectionDialog;
use crate::i18n::I18n;
use crate::panels::history::{HistoryEvent, HistoryPanel};
use crate::panels::host::{RightPanel, RightPanelEvent, RightPanelHost};
use crate::panels::sql_files::{SqlFilesEvent, SqlFilesPanel};
use crate::panels::sql_library::{SqlLibraryEvent, SqlLibraryPanel};
use crate::query::target::ContextSource;
use crate::query::QuerySurface;
use crate::saved_sql::{SavedSqlStore, SavedSqlStoreEvent};
use crate::services::Services;
use crate::settings::editor::{AppLayout, EditorSettingsView};
use crate::settings::keys::SIDEBAR_OPEN;
use crate::settings::SettingsStore;
use crate::sidebar::view::{SidebarEvent, SidebarTree};
use crate::tabs::model::{TabId, TabStore};
use crate::theme::{self, DbxTheme};
use editor_group::{EditorGroup, TabContent};
use editor_workspace::{EditorWorkspace, EditorWorkspaceEvent};
use metrics::PANEL_GUTTER;
use resize::PanelDrag;
use sidebar_panel::SidebarConnection;
use welcome::{WelcomeEvent, WelcomeScreen};

/// Action ids rendered in their Vue position but disabled in this phase
/// (ruling F3). Each is listed in `docs/gpui/parity-gaps.md` ("Workspace shell").
pub const UNBUILT_ACTIONS: &[&str] = &[
    "toolbar-driver-manager",
    "toolbar-more-schema-diff",
    "toolbar-more-data-compare",
    "toolbar-check-updates",
    "toolbar-ai",
];

/// App-level wiring: the native menu (whose key bindings go first) and the
/// global shortcuts (bound after them, so `Mod+W` closes a tab rather than the
/// window, as in Tauri where the page handles it before the menu). Call once,
/// after the `EditorSettingsView` and `I18n` globals are set.
pub fn init(cx: &mut App) {
    app_menu::init(cx);
    shortcuts::init(cx);
    ui_scale::init(cx);
    tab_bar::init(cx);
}

/// Tailwind `text-xs` (12 px / 16 px line).
pub(crate) fn text_xs<E: Styled>(element: E) -> E {
    element.text_size(ds(12.)).line_height(ds(16.))
}

/// Tailwind `text-sm` (14 px / 20 px line).
pub(crate) fn text_sm<E: Styled>(element: E) -> E {
    element.text_size(ds(14.)).line_height(ds(20.))
}

/// Debug selector on every shell tooltip's content (tests check presence).
pub const TOOLTIP_SELECTOR: &str = "shell-tooltip";

/// Adds Vue's tooltip to an enabled control. Disabled Vue buttons have
/// `pointer-events: none` and never show one, so disabled controls get none.
pub(crate) fn with_tooltip<E: StatefulInteractiveElement>(element: E, enabled: bool, text: SharedString) -> E {
    if !enabled {
        return element;
    }
    element.tooltip(move |window, cx| {
        let text = text.clone();
        let theme = DbxTheme::get(cx);
        // `components/ui/tooltip/TooltipContent.vue` (and `LightTooltip.vue`'s default
        // surface): `rounded-md px-3 py-1.5 text-xs bg-foreground text-background`, no border.
        // gpui-component's default is `px-2 py-0.5 text-sm` on the popover surface.
        Tooltip::element(move |_, _| div().debug_selector(|| TOOLTIP_SELECTOR.into()).child(text.clone()))
            .px(ds(12.))
            .py(ds(6.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .bg(theme.foreground)
            .text_color(theme.background)
            .border_0()
            .build(window, cx)
    })
}

/// A sidebar request whose target belongs to a later phase: logged when `DBX_GPUI_DEBUG` is set,
/// otherwise dropped (parity-gaps.md lists each one).
fn debug_unwired(event: &SidebarEvent) {
    if std::env::var_os("DBX_GPUI_DEBUG").is_some() {
        eprintln!("DBX_GPUI sidebar event without a target yet: {event:?}");
    }
}

/// `EditorSettings.appLayout` (`isClassicLayout`); classic without settings.
pub(crate) fn is_classic(cx: &App) -> bool {
    cx.try_global::<EditorSettingsView>().is_none_or(|view| view.app_layout() == AppLayout::Classic)
}

pub struct Workspace {
    /// The focused group's view (`activeEditorGroup()`), kept in step with the store (P2.7 Task 5).
    editor_group: Entity<EditorGroup>,
    /// Every editor group and the shared result pane (`SqlEditorWorkspace.vue`, P2.7 Task 5).
    editor_workspace: Entity<EditorWorkspace>,
    welcome: Entity<WelcomeScreen>,
    /// The connection tree (`ConnectionTree.vue`), drawn in the sidebar panel.
    sidebar_tree: Entity<SidebarTree>,
    query_surface: Option<Entity<QuerySurface>>,
    connections: Vec<SidebarConnection>,
    /// The saved connections in saved order (`connectionStore.connections`; secrets included,
    /// never logged): Edit, Duplicate and Delete look their targets up here.
    saved_configs: Vec<ConnectionConfig>,
    /// The sidebar layout JSON (`connectionStore.sidebarLayout`): the toolbar connection picker lists it.
    sidebar_layout: Option<serde_json::Value>,
    /// The saved connections have loaded (the sidebar and welcome show them).
    connections_loaded: bool,
    /// Bumped by every load ([`Self::reload_connections`]); only the latest one is applied.
    connections_generation: u64,
    /// The active connection last seen in the tree (`watch(activeConnectionId)` records recents).
    last_active_connection: Option<String>,
    /// The open connection dialog (`AppDialogs.vue` renders one `ConnectionDialog`).
    connection_dialog: Option<WeakEntity<ConnectionDialog>>,
    /// The open delete confirm (`showDeleteConfirm`).
    delete_confirm: Option<WeakEntity<connection_actions::DeleteConfirm>>,
    /// The connection import in progress (the file picker, its dialogs and the pending preview).
    import_flow: import_flow::ImportFlow,
    /// The connection export in progress (its dialogs, the pending selection, the session passphrase).
    export_flow: export_flow::ExportFlow,
    /// The sidebar header's Import / Export `LightDropdown` is open, and where its trigger is.
    import_menu_open: bool,
    import_trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    sidebar_drag: Option<PanelDrag>,
    /// Width while a drag is in progress (persisted on mouse up).
    live_sidebar_width: Option<f32>,
    more_menu_open: bool,
    more_trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    traffic_lights: title_bar::TrafficLights,
    /// The background-task button and its panel (`ExportProgressPopover`).
    tasks_popover: Option<Entity<crate::tasks::TasksPopover>>,
    /// The connection dialog and prompt layers drawn over the workspace.
    overlay: Entity<crate::connection_dialog::OverlayHost>,
    /// Steps waiting for a connection to open (`await ensureConnected`), see [`query_tabs`].
    pending_connects: Vec<query_tabs::PendingConnect>,
    /// `newQueryContextSource` (`App.vue:372`).
    new_query_context_source: ContextSource,
    /// The query tab last seen in front and the tree row last seen selected (the watchers of `:1263`, `:1277`).
    last_active_surface: Option<gpui_kit::EntityId>,
    last_selected_node: Option<String>,
    /// Every open tab, its group and the active tab (`queryStore`, P2.7).
    tab_store: Entity<TabStore>,
    /// The right panels (`App.vue:3781-3842`): AI, History, SQL Library, SQL Files ([`right_panels`]).
    right_panels: Entity<RightPanelHost>,
    history_panel: Entity<HistoryPanel>,
    /// The SQL Library (P2.7 Task 9): the store, the panel, the save dialog and the save state.
    saved_sql: Entity<SavedSqlStore>,
    sql_library_panel: Entity<SqlLibraryPanel>,
    /// The SQL Files panel and the change detection of external file tabs (P2.7 Task 10).
    sql_files_panel: Entity<SqlFilesPanel>,
    external_flow: external_file_change::ExternalFlow,
    save_dialog: Option<WeakEntity<save_sql_dialog::SaveSqlDialog>>,
    save_dialog_release: Option<Subscription>,
    save_flow: saved_sql::SaveFlow,
    /// The remembered cursor of each saved file (`dbx-saved-sql-editor-positions`).
    saved_positions: Vec<crate::saved_sql::positions::EditorPosition>,
    /// The store's `tree_generation` the sidebar's Queries rows were built for.
    sidebar_library_generation: u64,
    /// The content of each open tab, keyed like the store.
    contents: HashMap<TabId, TabContent>,
    /// Each tab's observers and event subscriptions, dropped with the tab.
    tab_subscriptions: HashMap<TabId, Vec<Subscription>>,
    /// The settings special page (`settingsPageTabOpen`, `settingsPageActive`, `settingsReturnSurface`).
    settings: tab_host::SettingsSurface,
    /// A close waiting on the unsaved-changes dialog.
    close_flow: close_confirm::CloseFlow,
    /// Visited tabs, for `TabHistoryBack` / `TabHistoryForward` (P2.7 Task 3).
    tab_nav: tab_switcher::TabNav,
    /// The Ctrl+Tab overlay.
    tab_switcher: Entity<tab_switcher::TabSwitcher>,
    /// The open-tabs saver and the state of the start-up restore (P2.7 Task 6).
    open_tabs: open_tabs::OpenTabsState,
    /// The result runtime cache's trim and the tab in front (P2.7 Task 7).
    result_trim: result_cache_trim::ResultCacheTrim,
    /// The structure tabs' workspace state (P3.4, `structure_tabs.rs`).
    structure: structure_tabs::StructureTabs,
    /// The Redis tabs' workspace state (P5.2 Task 3, `redis_tabs.rs`).
    redis_tabs: redis_tabs::RedisTabs,
    /// The `mongo` tabs' workspace state (P5.5 Task 3, `document_tabs.rs`).
    document_tabs: document_tabs::DocumentTabs,
    /// Execute SQL File (P3.8, `sql_file_flow.rs`): the dialog, kept while the app runs so a run
    /// outlives a closed dialog, the last prefill (R3) and the dialog's event subscription.
    sql_file: sql_file_flow::SqlFileFlow,
    /// The ER diagram dialog and the Field Lineage hand-off (P4.5 Task 5, `diagram_flow.rs`).
    diagram: diagram_flow::DiagramFlow,
    /// Zen mode (`isZenMode`, not stored; `zen_mode.rs`).
    zen: zen_mode::ZenMode,
    /// Quick Open (`quick_open_flow.rs`).
    quick_open: quick_open_flow::QuickOpenFlow,
    _subscriptions: Vec<Subscription>,
}

/// The saved connections (hydrated, so the secret store is read here: one
/// Keychain read per launch) and the sidebar layout, loaded through
/// `Services::connections()` off the UI thread. It runs on the dbx-core
/// runtime's blocking pool, so a pending Keychain prompt parks a pool thread,
/// not one of the two runtime workers. `None` without `Services` (partial
/// test setups).
fn load_saved_connections(cx: &App) -> Option<impl std::future::Future<Output = SavedConnections> + use<>> {
    let services = cx.try_global::<Services>()?.clone();
    let repository = services.connections().clone();
    let storage = services.storage.clone();
    let task = crate::services::runtime().map(|runtime| {
        let handle = runtime.handle().clone();
        runtime.spawn_blocking(move || {
            handle.block_on(async move {
                let configs = repository.load_all().await?;
                let layout = repository.load_layout().await?;
                // `pinned_tree_node_ids` (Storage), the only place pins are read from.
                let pinned = storage.load_pinned_tree_node_ids().await?;
                Ok::<_, String>((configs, layout, pinned))
            })
        })
    });
    Some(async move {
        let loaded = match task {
            Ok(task) => task.await.unwrap_or_else(|error| Err(format!("dbx-core task failed: {error}"))),
            Err(error) => Err(error),
        };
        loaded.unwrap_or_else(|error| {
            eprintln!("DBX_GPUI connections-error {error}");
            (Vec::new(), None, Vec::new())
        })
    })
}

type SavedConnections = (Vec<ConnectionConfig>, Option<serde_json::Value>, Vec<String>);

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        theme::apply_current(window, cx);
        shortcuts::register(cx.weak_entity(), window.window_handle(), cx);
        // `applyUiScale(settingsStore.editorSettings.uiScale)` at start (`App.vue:3407`).
        ui_scale::apply_stored(window, cx);
        app_menu::route_close_button(window, cx);
        // The list starts empty (Vue's empty state, as while `initFromDisk`
        // runs) and fills when the load finishes; the first frame never waits.
        let welcome = cx.new(|cx| WelcomeScreen::new(&[], &HashSet::new(), &welcome::stored_recent_ids(cx)));
        let tab_store = cx.new(|_| TabStore::new());
        let editor_workspace = {
            let (store, workspace, welcome) = (tab_store.clone(), cx.weak_entity(), welcome.clone());
            cx.new(|cx| EditorWorkspace::new(store, workspace, Some(welcome), cx))
        };
        let editor_group = editor_workspace.read(cx).focused_group(cx).expect("the store always has a group");
        let sidebar_tree = cx.new(|cx| SidebarTree::new(window, cx));
        let right_panels = cx.new(RightPanelHost::new);
        let history_panel = cx.new(|cx| HistoryPanel::new(window, cx));
        right_panels.update(cx, |host, cx| host.register(RightPanel::History, history_panel.clone(), cx));
        let saved_sql = cx.new(|_| SavedSqlStore::default());
        let sql_library_panel = {
            let store = saved_sql.clone();
            cx.new(|cx| SqlLibraryPanel::new(store, window, cx))
        };
        right_panels.update(cx, |host, cx| host.register(RightPanel::SqlLibrary, sql_library_panel.clone(), cx));
        let sql_files_panel = cx.new(|cx| SqlFilesPanel::new(window, cx));
        right_panels.update(cx, |host, cx| host.register(RightPanel::SqlFile, sql_files_panel.clone(), cx));
        // A panel that was open at the last quit mounts (and loads its folders) at startup.
        if right_panels.read(cx).is_open(RightPanel::SqlFile) {
            sql_files_panel.update(cx, |panel, cx| panel.activate(cx));
        }
        let tab_nav = tab_switcher::TabNav::new(&tab_store, cx);
        let zen = zen_mode::ZenMode::new(&tab_store, cx);
        let tab_switcher = cx.new(|cx| tab_switcher::TabSwitcher::new(window, cx));
        tab_switcher::register(&tab_switcher, cx);
        // A commit reaches the workspace as an event, after the switcher's update (review B1).
        let switcher_activation =
            cx.subscribe(&tab_switcher, |this, _, event: &tab_switcher::TabSwitcherEvent, cx| match event {
                tab_switcher::TabSwitcherEvent::Activate(id) => this.focus_tab(id, cx),
            });
        let overlay = crate::connection_dialog::OverlayHost::install(window, cx);
        let load = load_saved_connections(cx);
        let connections_loaded = load.is_none();
        if let Some(load) = load {
            cx.spawn_in(window, async move |this, cx| {
                let (configs, layout, pinned) = load.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    // A reload started meanwhile supersedes this first load.
                    if this.connections_generation == 0 {
                        this.set_saved_connections(configs, layout.as_ref(), pinned, cx);
                    }
                    // `initOpenTabs` runs once the connections are known (`QS:2246`).
                    this.begin_open_tabs_restore(window, cx);
                });
            })
            .detach();
        }

        let mut subscriptions = vec![
            cx.subscribe_in(&welcome, window, |this, _, event: &WelcomeEvent, window, cx| match event {
                WelcomeEvent::NewConnection => this.new_connection(None, window, cx),
                WelcomeEvent::NewQuery => this.new_query(window, cx),
                WelcomeEvent::ImportConnections => {
                    this.import_connections(crate::connections::transfer::ImportSource::Dbx, window, cx)
                }
                WelcomeEvent::OpenConnection(id) => this.open_connection_query(id, window, cx),
                // `@show-history="openRightSidebarPanel('history')"` (`App.vue:3769`).
                WelcomeEvent::ShowHistory => this.open_right_panel(RightPanel::History, cx),
                // `openSavedSqlFromWelcome` (`App.vue:2442`).
                WelcomeEvent::OpenSavedSql(id) => this.open_saved_sql_from_welcome(id, window, cx),
            }),
            // The right panels: the toolbar's active states follow the host; History mounts on open.
            cx.observe(&right_panels, |_, _, cx| cx.notify()),
            cx.subscribe_in(&right_panels, window, |this, _, event: &RightPanelEvent, window, cx| {
                this.on_right_panel_event(event, window, cx)
            }),
            cx.subscribe_in(&history_panel, window, |this, _, event: &HistoryEvent, window, cx| {
                this.on_history_event(event, window, cx)
            }),
            // The SQL Library: the store's events (renames, deletes, changes) and the panel's.
            cx.subscribe_in(&saved_sql, window, |this, _, event: &SavedSqlStoreEvent, window, cx| {
                this.on_saved_sql_event(event, window, cx)
            }),
            cx.subscribe_in(&sql_library_panel, window, |this, _, event: &SqlLibraryEvent, window, cx| {
                this.on_library_panel_action(event, window, cx)
            }),
            cx.observe(&tab_store, |this, _, cx| this.refresh_library_panel_context(cx)),
            cx.observe(&tab_store, |this, _, cx| this.sync_history_context(cx)),
            // SQL Files and external file tabs (Task 10): the panel's events, and the file check when the
            // active tab changes or the window regains focus (`useExternalSqlFileChanges`).
            cx.subscribe_in(&sql_files_panel, window, |this, _, event: &SqlFilesEvent, window, cx| {
                this.on_sql_files_event(event, window, cx)
            }),
            cx.observe_in(&tab_store, window, |this, _, window, cx| this.on_active_tab_for_external(window, cx)),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.check_external_change(external_file_change::CheckReason::WindowActivated, window, cx);
                }
            }),
            // The group views follow the store; `editor_group` is the focused one.
            cx.observe(&tab_store, |this, _, cx| this.sync_focused_group(cx)),
            // Every change of the tabs arms the 300 ms save; a restored data tab loads when it is first
            // in front (P2.7 Task 6, `open_tabs.rs`).
            cx.observe(&tab_store, |this, _, cx| this.schedule_open_tabs_save(cx)),
            cx.observe_in(&tab_store, window, |this, _, window, cx| this.open_pending_restored_data(window, cx)),
            // A structure editor starts (mounts and loads) when its tab is first in front (R6, P3.4).
            cx.observe_in(&tab_store, window, |this, _, window, cx| this.start_active_structure_editor(window, cx)),
            // A Redis tab's `onActivated` / `onDeactivated` (P5.2 Task 3).
            cx.observe(&tab_store, |this, _, cx| this.sync_redis_front(cx)),
            // A `mongo` tab's `onActivated` / `onDeactivated` and its first start (P5.5 Task 3).
            cx.observe_in(&tab_store, window, |this, _, window, cx| this.sync_document_front(window, cx)),
            // The result runtime cache (P2.7 Task 7): the tab in front reads its evicted result back and is
            // never evicted; a switch or a close schedules the cross-tab trim (`result_cache_trim.rs`).
            cx.observe(&tab_store, |this, _, cx| this.sync_result_cache_front(cx)),
            cx.observe(&editor_workspace, |this, _, cx| {
                this.track_new_query_source(cx);
                cx.notify();
            }),
            // What a strip asks for: activate, close (with the dirty prompt), pin, rename, settings,
            // focus (every group, forwarded by the editor workspace).
            cx.subscribe_in(&editor_workspace, window, |this, _, event: &EditorWorkspaceEvent, window, cx| {
                let EditorWorkspaceEvent::Group(event) = event;
                this.on_group_event(event, window, cx)
            }),
            // The welcome screen's Connected count follows connect and disconnect, and the
            // quick-start list follows the active connection (`watch(activeConnectionId, rememberRecentConnection)`).
            cx.observe_in(&sidebar_tree, window, |this, tree, window, cx| {
                this.track_new_query_source(cx);
                let connected = tree.read(cx).connected_ids().len();
                this.welcome.update(cx, |screen, cx| {
                    if screen.set_connected(connected) {
                        cx.notify();
                    }
                });
                let active = tree.read(cx).active_connection().map(str::to_string);
                if active != this.last_active_connection {
                    this.last_active_connection = active.clone();
                    if let Some(id) = active {
                        this.remember_recent_connection(&id, cx);
                    }
                }
                // A query waiting for its connection continues once the connect resolved.
                this.settle_pending_connects(window, cx);
            }),
            cx.subscribe_in(&sidebar_tree, window, |this, _, event: &SidebarEvent, window, cx| match event {
                SidebarEvent::ConnectionsChanged => this.reload_connections(cx),
                SidebarEvent::EditConnection { connection_id } => this.edit_connection(connection_id, None, window, cx),
                SidebarEvent::DuplicateConnections { connection_ids } => this.duplicate_connections(connection_ids, cx),
                SidebarEvent::NewConnection { group_id } => this.new_connection(group_id.clone(), window, cx),
                SidebarEvent::DeleteConnections { connection_ids } => {
                    this.request_delete_connections(connection_ids, window, cx)
                }
                SidebarEvent::NewQuery { .. } | SidebarEvent::GenerateSql { .. } => {
                    this.on_sidebar_query_event(event, window, cx)
                }
                // P2.6: a table's data (`data_tabs.rs`).
                SidebarEvent::OpenData { node, new_tab, .. } => this.on_open_data(node.clone(), *new_tab, window, cx),
                // Wired by the phases that own them: P2.7 (saved SQL), P3 (source, object and
                // database browser, extension details) and P2.3 Task 8 (groups, rename).
                // P3.5 Task 7: a source row's activation opens its source (`open-source`, `RH:1086`).
                SidebarEvent::OpenSource { node } => this.open_sidebar_source(node.clone(), false, window, cx),
                SidebarEvent::OpenDatabaseBrowser { .. }
                | SidebarEvent::OpenObjectBrowser { .. }
                | SidebarEvent::OpenExtensionDetails { .. } => debug_unwired(event),
                // The Queries node (P2.7 Task 9): open, paste, rename and delete a saved SQL file.
                SidebarEvent::OpenSavedSql { node } => {
                    if let Some(id) = crate::saved_sql::rules::node_saved_sql_id(node) {
                        let id = id.to_string();
                        this.open_saved_sql(&id, false, window, cx);
                    }
                }
                SidebarEvent::PasteSavedSql { file_ids, target } => {
                    this.paste_saved_sql_files(file_ids.clone(), target.clone(), cx)
                }
                SidebarEvent::RenameSavedSql { file_id, name } => {
                    this.rename_saved_sql(file_id.clone(), name.clone(), cx)
                }
                SidebarEvent::DeleteSavedSql { file_id, name } => {
                    this.confirm_delete_saved_sql(file_id.clone(), name.clone(), window, cx)
                }
                // P2.3 Task 8: the Delete key on groups opens the confirm, F2 starts the inline
                // rename, and a saved layout refreshes the order the frame lists.
                SidebarEvent::DeleteGroups { group_ids } => {
                    let group_ids = group_ids.clone();
                    this.sidebar_tree.update(cx, |tree, cx| {
                        tree.request_delete_groups(group_ids, window, cx);
                    });
                }
                SidebarEvent::RenameRequested { node_id } => {
                    let node_id = node_id.clone();
                    this.sidebar_tree.update(cx, |tree, cx| {
                        tree.start_rename(&node_id, window, cx);
                    });
                }
                SidebarEvent::LayoutChanged { layout } => {
                    this.connections = sidebar_panel::sidebar_connections(&this.saved_configs, Some(layout));
                    this.sidebar_layout = Some(layout.clone());
                    this.refresh_query_connections(cx);
                    cx.notify();
                }
                // P3.2 (R1): the table, object, database and schema actions (`object_actions`).
                SidebarEvent::ObjectAction { action, node, selection } => this.on_object_action(
                    *action,
                    node.clone(),
                    selection.clone(),
                    crate::objects::sidebar::ActionOrigin::Sidebar,
                    window,
                    cx,
                ),
                // P3.8: "Execute SQL File" (`connectionStore.sqlFileSource`, `DS:186-198`).
                SidebarEvent::RunSqlFile { connection_id, database } => {
                    let prefill = crate::sql_file_dialog::model::SqlFilePrefill {
                        connection_id: Some(connection_id.clone()),
                        database: Some(database.clone()),
                        file_path: None,
                    };
                    this.open_sql_file_dialog(Some(prefill), window, cx);
                }
                // P3.8 Task 7: Export Database / Export All Databases (`STR:108-125`), then Export Data
                // with the targets frozen at the click (`STE:518-580`).
                SidebarEvent::ExportDatabase { prefill } => this.open_database_export(prefill.clone(), window, cx),
                // P3.9 Task 4: Import Data (`STR:130-139`).
                SidebarEvent::OpenTableImport(prefill) => this.open_table_import(prefill.clone(), window, cx),
                // P3.9 Task 8: Data Transfer rows and the Paste Table hand-off (`DS:126-145`).
                SidebarEvent::OpenDataTransfer(prefill) => this.open_data_transfer(prefill.clone(), window, cx),
                SidebarEvent::ExportTableData { format, targets } => {
                    this.export_table_data(*format, targets.clone(), window, cx)
                }
                // P4.5 Task 5: View Diagram and Field Lineage (`diagramSource`, `fieldLineageSource`).
                SidebarEvent::OpenDiagram { prefill } => this.open_diagram_dialog(prefill.clone(), window, cx),
                SidebarEvent::OpenFieldLineage { prefill } => {
                    this.open_field_lineage_dialog(prefill.clone(), window, cx)
                }
                // P5.5 Task 2 emits this; Task 3 opens the `mongo` tab (`openMongoTreeData`, RH:1515-1553).
                SidebarEvent::OpenDocument { node } => {
                    this.open_document_browser(node.clone(), window, cx);
                }
                // P5.2 Task 3: a `redis-db` row opens its tab; Set Database Alias, Flush DB, Instance Info.
                SidebarEvent::OpenRedisDb { node } => {
                    if let (Some(connection_id), Some(database)) =
                        (node.connection_id.clone(), node.database.as_deref())
                    {
                        if let Ok(db) = database.trim().parse::<u32>() {
                            this.open_redis_db(connection_id, db, window, cx).detach();
                        }
                    }
                }
                SidebarEvent::RedisMenu { action, node } => this.on_redis_menu(*action, node, window, cx),
                // P3.8 (RH:1584-1595): Export SQL on a Queries file.
                SidebarEvent::ExportSavedSql { file_id } => {
                    crate::saved_sql::library_io::export_saved_sql_file(this.saved_sql().clone(), file_id.clone(), cx)
                }
            }),
            cx.observe_window_appearance(window, |_, window, cx| {
                theme::apply_current(window, cx);
                cx.notify();
            }),
        ];
        if cx.has_global::<SettingsStore>() {
            subscriptions.push(cx.observe_global_in::<SettingsStore>(window, |_, window, cx| {
                theme::apply_current(window, cx);
                cx.notify();
            }));
        }
        if cx.has_global::<EditorSettingsView>() {
            subscriptions.push(cx.observe_global::<EditorSettingsView>(|this, cx| {
                this.repaint_groups(cx);
                // `infiniteScroll` and `queryResultMaxRows` are read reactively by an open Redis browser (`RKB:339-340`).
                this.sync_redis_configs(cx);
                cx.notify();
            }));
        }
        subscriptions.push(switcher_activation);
        if cx.has_global::<I18n>() {
            subscriptions.push(cx.observe_global::<I18n>(|this, cx| {
                this.repaint_groups(cx);
                cx.notify();
            }));
        }

        // `initFromStorage` of the SQL Library and `initSavedSqlEditorPositions`: both load off the UI thread.
        {
            let load = saved_sql.update(cx, |store, cx| store.load(cx));
            cx.spawn_in(window, async move |this, cx| {
                if let Err(error) = load.await {
                    eprintln!("DBX_GPUI saved-sql-load-error {error}");
                }
                let _ = this.update_in(cx, |this, window, cx| {
                    this.load_saved_positions(cx);
                    this.refresh_library_views(cx);
                    // Restored saved-SQL tabs wait for the library (`hydrateSavedSqlTabs`).
                    this.library_loaded_for_restore(window, cx);
                });
            })
            .detach();
        }

        // R4 (P3.4): the structure editor's fixed keys, ahead of every key binding.
        subscriptions.push(Self::intercept_structure_shortcuts(window, cx));

        Workspace {
            editor_group,
            editor_workspace,
            welcome,
            sidebar_tree,
            query_surface: None,
            connections: Vec::new(),
            saved_configs: Vec::new(),
            sidebar_layout: None,
            connections_loaded,
            connections_generation: 0,
            last_active_connection: None,
            connection_dialog: None,
            delete_confirm: None,
            import_flow: import_flow::ImportFlow::default(),
            export_flow: export_flow::ExportFlow::default(),
            import_menu_open: false,
            import_trigger_bounds: Rc::new(Cell::new(Bounds::default())),
            sidebar_drag: None,
            live_sidebar_width: None,
            more_menu_open: false,
            more_trigger_bounds: Rc::new(Cell::new(Bounds::default())),
            traffic_lights: title_bar::TrafficLights::default(),
            tasks_popover: {
                // `useExportTracker()` is a module singleton: the app installs it once.
                crate::tasks::install(cx);
                crate::tasks::tracker(cx).map(|tracker| cx.new(|cx| crate::tasks::TasksPopover::new(tracker, cx)))
            },
            overlay,
            pending_connects: Vec::new(),
            new_query_context_source: ContextSource::default(),
            last_active_surface: None,
            last_selected_node: None,
            tab_store,
            right_panels,
            history_panel,
            saved_sql,
            sql_library_panel,
            sql_files_panel,
            external_flow: external_file_change::ExternalFlow::default(),
            save_dialog: None,
            save_dialog_release: None,
            save_flow: saved_sql::SaveFlow::default(),
            saved_positions: Vec::new(),
            sidebar_library_generation: 0,
            contents: HashMap::new(),
            tab_subscriptions: HashMap::new(),
            settings: tab_host::SettingsSurface::default(),
            close_flow: close_confirm::CloseFlow::default(),
            tab_nav,
            tab_switcher,
            open_tabs: open_tabs::OpenTabsState::new(cx),
            result_trim: result_cache_trim::ResultCacheTrim::default(),
            structure: structure_tabs::StructureTabs::default(),
            redis_tabs: redis_tabs::RedisTabs::default(),
            document_tabs: document_tabs::DocumentTabs::default(),
            sql_file: sql_file_flow::SqlFileFlow::default(),
            diagram: diagram_flow::DiagramFlow::default(),
            zen,
            quick_open: quick_open_flow::QuickOpenFlow::default(),
            _subscriptions: subscriptions,
        }
    }

    /// A workspace with `surface` open as its query tab (`DBX_GPUI_FIXTURE=1`
    /// or a memory scenario).
    pub fn with_query_surface(surface: Entity<QuerySurface>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut workspace = Self::new(window, cx);
        workspace.adopt_query_surface(surface.clone(), None, window, cx);
        workspace.query_surface = Some(surface);
        workspace
    }

    /// Shows the loaded saved connections: the sidebar in layout order, the
    /// welcome screen's stats and quick start in saved order.
    fn set_saved_connections(
        &mut self,
        configs: Vec<ConnectionConfig>,
        layout: Option<&serde_json::Value>,
        pinned: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.connections = sidebar_panel::sidebar_connections(&configs, layout);
        self.connections_loaded = true;
        let connected = self.sidebar_tree.read(cx).connected_ids().clone();
        self.welcome.update(cx, |screen, cx| {
            *screen = WelcomeScreen::new(&configs, &connected, &welcome::stored_recent_ids(cx));
            cx.notify();
        });
        // Pins come from `Storage::load_pinned_tree_node_ids`.
        self.sidebar_tree.update(cx, |tree, cx| tree.set_connections(configs.clone(), layout.cloned(), pinned, cx));
        self.saved_configs = configs;
        self.sync_redis_configs(cx);
        self.sidebar_layout = layout.cloned();
        self.refresh_query_connections(cx);
        // The welcome screen was rebuilt: its SQL history and the connection names follow.
        self.refresh_library_views(cx);
        // An open Execute SQL File dialog follows the list (`watch(sqlConnections)`, SFD:617-620).
        self.sync_sql_file_connections(cx);
        // The ER diagram's connection list follows too (`sqlConnections` in `SDD:392`).
        self.sync_diagram_connections(cx);
        cx.notify();
    }

    /// `rememberRecentConnection` (`App.vue:1103-1109`): the id goes first in
    /// `dbx-recent-connection-ids-v1` and the quick-start list is ranked again.
    fn remember_recent_connection(&mut self, connection_id: &str, cx: &mut Context<Self>) {
        let history = welcome::stored_recent_ids(cx);
        let next = welcome::record_recent_connection(&history, connection_id);
        if next == history {
            return;
        }
        if cx.has_global::<SettingsStore>() {
            // The value is the JSON text, as `safeLocalStorageSet` stores it.
            let text = serde_json::Value::String(serde_json::to_string(&next).unwrap_or_default());
            let saved = cx
                .update_global::<SettingsStore, _>(|store, _| store.set_raw(welcome::RECENT_CONNECTION_IDS_KEY, text));
            if let Err(error) = saved {
                eprintln!("DBX_GPUI recent-connections-error {error}");
            }
        }
        let configs = self.saved_configs.clone();
        self.welcome.update(cx, |screen, cx| {
            screen.set_recent(&configs, &next);
            cx.notify();
        });
    }

    /// The saved connections have loaded.
    pub fn connections_loaded(&self) -> bool {
        self.connections_loaded
    }

    /// The sidebar's connections, in sidebar-layout order.
    pub fn sidebar_connections(&self) -> &[SidebarConnection] {
        &self.connections
    }

    /// `dbx-sidebar-open` (default open).
    pub fn sidebar_open(&self, cx: &App) -> bool {
        cx.try_global::<SettingsStore>().is_none_or(|store| store.get(SIDEBAR_OPEN))
    }

    /// `App.vue` `setSidebarOpen`: persists `dbx-sidebar-open`.
    pub fn set_sidebar_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if cx.has_global::<SettingsStore>() {
            cx.update_global::<SettingsStore, _>(|store, _| store.set(SIDEBAR_OPEN, open));
        }
        cx.notify();
    }

    /// The focused editor group (`activeEditorGroup()`): the sidebar's open paths land in it and the
    /// shortcuts act on its active tab.
    pub fn editor_group(&self) -> &Entity<EditorGroup> {
        &self.editor_group
    }

    /// Every editor group and the shared result pane (P2.7 Task 5).
    pub fn editor_workspace(&self) -> &Entity<EditorWorkspace> {
        &self.editor_workspace
    }

    /// `editor_group` follows the store's focused group once the group views are in step with it.
    fn sync_focused_group(&mut self, cx: &mut Context<Self>) {
        let focused = self.editor_workspace.update(cx, |workspace, cx| {
            workspace.sync_groups(cx);
            workspace.focused_group(cx)
        });
        if let Some(group) = focused {
            if group != self.editor_group {
                self.editor_group = group;
                cx.notify();
            }
        }
    }

    /// Repaints every group's strip and content.
    pub(super) fn repaint_groups(&self, cx: &mut Context<Self>) {
        self.editor_workspace.update(cx, |workspace, cx| workspace.notify_groups(cx));
    }

    /// Runs `f` on every group (rename state, settings page).
    pub(super) fn update_groups(
        &self,
        cx: &mut Context<Self>,
        f: impl FnMut(&mut EditorGroup, &mut Context<EditorGroup>),
    ) {
        self.editor_workspace.update(cx, |workspace, cx| workspace.update_groups(cx, f));
    }

    pub fn query_surface(&self) -> Option<&Entity<QuerySurface>> {
        self.query_surface.as_ref()
    }

    pub fn welcome(&self) -> &Entity<WelcomeScreen> {
        &self.welcome
    }

    pub fn sidebar_tree(&self) -> &Entity<SidebarTree> {
        &self.sidebar_tree
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let classic = is_classic(cx);
        let toolbar = self.render_toolbar(window, cx);
        // Zen mode hides the sidebar and the right panels without touching `dbx-sidebar-open`
        // (`App.vue:3558`, `:3783-3834`).
        let sidebar = self.sidebar_visible(cx).then(|| self.render_sidebar(window, cx));
        let has_right_panels = !self.zen_mode() && !self.right_panels.read(cx).visible_panels().is_empty();
        v_flex()
            .id("workspace")
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font(theme::ui_font(cx))
            .on_mouse_move(cx.listener(|this, event: &gpui_kit::MouseMoveEvent, _, cx| {
                if this.sidebar_drag.is_some() {
                    if event.pressed_button == Some(MouseButton::Left) {
                        this.drag_sidebar(f32::from(event.position.x) / rem_scale(cx), cx);
                    } else {
                        this.end_sidebar_drag(cx);
                    }
                }
                // A right panel's resize drag (`usePanelResize.ts`): the pointer may leave the handle.
                if this.right_panels.read(cx).is_dragging() {
                    let pressed = event.pressed_button == Some(MouseButton::Left);
                    this.right_panels.update(cx, |host, cx| {
                        if pressed {
                            host.drag_to(f32::from(event.position.x) / rem_scale(cx), cx);
                        } else {
                            host.end_drag(cx);
                        }
                    });
                }
            }))
            // The switcher's release listeners (`App.vue` window `keyup`) sit on the window root:
            // `tab_switcher::register_release_listeners`.
            // R4 (P3.4): the structure editor's fixed keys go through a keystroke interceptor
            // (`intercept_structure_shortcuts`, installed in `new`), ahead of every key binding.
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_drags(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, cx| this.end_drags(cx)))
            .child(toolbar)
            .child(
                h_flex()
                    .debug_selector(|| "panel-row".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    // Separated: `app-panel-gutter flex-1 flex min-h-0 gap-1 p-1` on `--dbx-gutter`.
                    .when(!classic, |row| row.gap(ds(PANEL_GUTTER)).p(ds(PANEL_GUTTER)).bg(theme.gutter))
                    .children(sidebar)
                    .child(
                        div()
                            .debug_selector(|| "main-pane".into())
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_hidden()
                            // Classic: `.app-layout-classic > .flex-1` → `--dbx-content`.
                            .when(classic, |pane| pane.bg(theme.content))
                            // Separated: `rounded-md border border-border/80 bg-background`.
                            .when(!classic, |pane| {
                                pane.rounded(theme.radius_md)
                                    .border_1()
                                    .border_color(theme::with_opacity(theme.border, 0.8))
                                    .bg(theme.background)
                            })
                            .child(self.editor_workspace.clone()),
                    )
                    // After the main pane, in the order ai, history, sqlLibrary, sqlFile (`App.vue:3781-3842`).
                    .children(has_right_panels.then(|| self.right_panels.clone())),
            )
            .child(self.overlay.clone())
            .child(self.tab_switcher.clone())
    }
}
