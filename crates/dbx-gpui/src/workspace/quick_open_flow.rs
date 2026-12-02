//! Quick Open's workspace side (`App.vue:329`, `:3105-3109`, `:2798-2968`): the `quickOpen` key opens
//! the dialog over the sources of this moment, and a pick does what `handleQuickOpenSelect` does.
//!
//! | item | action |
//! |---|---|
//! | SQL file | `readExternalSqlFileSnapshot` + `openExternalSqlFile`: [`Workspace::open_external_sql_file`] |
//! | SQL Library file | `ensureFileContent`, `openSavedSql`, `recordFileUsage`: [`Workspace::open_saved_sql`] |
//! | the rest | the connection becomes the active one and connects (`ensureConnected`, a failure stops) |
//! | connection | its row loads and opens (`loadDatabases` and kin) unless it is open already |
//! | database, schema | the row is located (its parents load and open), then it loads and opens |
//! | table, view, materialized view | `openTableTarget`: a new data tab (`forceNew`) |
//! | procedure, function, sequence, package | `Source - name` in a query tab, whatever `routineSourceOpenMode` says |

use std::path::PathBuf;

use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{prelude::*, BoxShadow, Context, Entity, Hsla, Subscription, Window};

use super::Workspace;
use crate::diagram::dialog::OpenTableTarget;
use crate::i18n::t;
use crate::object_source::service::{ObjectSourceTarget, SourceOrigin};
use crate::panels::sql_files::{current_filter, saved_folders};
use crate::query::target::resolve_default_database;
use crate::quick_open::items;
use crate::quick_open::items::{ConnectionRef, ItemKind, LibraryFile, QuickOpenItem};
use crate::quick_open::model::{remote_search_supported, SearchTarget};
use crate::quick_open::view::{backend_for, OpenSources, QuickOpenDialog, QuickOpenEvent, DIALOG_WIDTH};
use crate::sidebar::search::LocateTarget;
use crate::theme::{mix, DbxTheme};
use crate::workspace::metrics::ds_px;
use dbx_core::db::ObjectSourceKind;

/// The workspace's Quick Open state.
#[derive(Default)]
pub struct QuickOpenFlow {
    dialog: Option<Entity<QuickOpenDialog>>,
    _subscription: Option<Subscription>,
    /// Alive while the dialog layer holds its builder: the layer closes by identity-less routes
    /// (another flow's `close_dialog`) that never call `on_close`.
    layer: std::rc::Weak<()>,
    /// The tree and the library are watched while the dialog is open (`allItems` is a computed).
    live: Vec<Subscription>,
    /// Waits for the located row of a database or schema, then opens it.
    expand: Option<Subscription>,
}

impl Workspace {
    /// The dialog, once opened.
    pub fn quick_open_dialog(&self) -> Option<&Entity<QuickOpenDialog>> {
        self.quick_open.dialog.as_ref()
    }

    /// `showQuickOpen = true`. An open dialog is left as it is.
    pub fn open_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_open.dialog.as_ref().is_some_and(|dialog| dialog.read(cx).is_open()) {
            if self.quick_open.layer.upgrade().is_some() {
                return;
            }
            // The layer went away without `on_close`: the flag is stale.
            self.quick_open_closed(cx);
        }
        let Some(backend) = backend_for(cx) else { return };
        // A wait for a located row that never came must not open a row the user selects later.
        self.quick_open.expand = None;
        let sources = self.quick_open_sources(cx);
        let dialog = match self.quick_open.dialog.clone() {
            Some(dialog) => dialog,
            None => {
                let dialog = cx.new(|cx| QuickOpenDialog::new(backend, window, cx));
                self.quick_open._subscription =
                    Some(cx.subscribe_in(&dialog, window, |this, _, event: &QuickOpenEvent, window, cx| {
                        let QuickOpenEvent::Select(item) = event;
                        this.quick_open_picked(item.clone(), window, cx);
                    }));
                self.quick_open.dialog = Some(dialog.clone());
                dialog
            }
        };
        dialog.update(cx, |dialog, cx| dialog.open(sources, window, cx));
        self.quick_open_watch_sources(cx);
        let workspace = cx.weak_entity();
        let layer = std::rc::Rc::new(());
        self.quick_open.layer = std::rc::Rc::downgrade(&layer);
        window.open_dialog(cx, move |modal, window, cx| {
            let workspace = workspace.clone();
            let _layer = &layer;
            // `max-w-2xl` inside shadcn's `max-w-[calc(100%-2rem)]`: the card shrinks with a narrow window.
            let width = ds_px(DIALOG_WIDTH, window).min(window.viewport_size().width - ds_px(32., window));
            let theme = DbxTheme::get(cx);
            // `QuickOpenDialog.vue:199-202`: the border is `color-mix(--border 80%, --ring)` and the
            // shadow `0 24px 70px rgb(0 0 0 / .32)`.
            let border = Hsla::from(mix(theme.border, theme.ring, 0.8));
            let shadow = BoxShadow {
                color: gpui_kit::rgba(0x000000_52).into(),
                offset: gpui_kit::point(gpui_kit::px(0.), ds_px(24., window)),
                blur_radius: ds_px(70., window),
                spread_radius: gpui_kit::px(0.),
                inset: false,
            };
            modal
                .w(width)
                .border_color(border)
                .shadow(vec![shadow])
                .centered()
                .p_0()
                .close_button(false)
                .overlay_closable(true)
                .entrance(DialogEntrance::None)
                .on_close(move |_, _, cx| {
                    let _ = workspace.update(cx, |this, cx| this.quick_open_closed(cx));
                })
                .child(dialog.clone())
        });
        cx.notify();
    }

    /// The layer closed (Escape, a press outside, or a pick): the dialog drops its pending loads.
    fn quick_open_closed(&mut self, cx: &mut Context<Self>) {
        self.quick_open.live.clear();
        if let Some(dialog) = self.quick_open.dialog.clone() {
            dialog.update(cx, |dialog, cx| dialog.closed(cx));
        }
    }

    /// `allItems` and `sqlLibraryAllItems` are computeds over the stores: a node that loads, or a file
    /// that is saved, while the dialog is open shows at once.
    fn quick_open_watch_sources(&mut self, cx: &mut Context<Self>) {
        let tree = self.sidebar_tree.clone();
        let saved = self.saved_sql.clone();
        let refresh = |this: &mut Workspace, cx: &mut Context<Workspace>| {
            let Some(dialog) = this.quick_open.dialog.clone() else { return };
            let (tree, library) = this.quick_open_tree_and_library(cx);
            dialog.update(cx, |dialog, cx| dialog.set_sources(tree, library, cx));
        };
        self.quick_open.live = vec![
            cx.observe(&tree, move |this, _, cx| refresh(this, cx)),
            cx.observe(&saved, move |this, _, cx| refresh(this, cx)),
        ];
    }

    /// The saved connections, the loaded tree, the library, the folders and the connections the
    /// remote search may ask, as of now.
    fn quick_open_connections(&self) -> Vec<ConnectionRef> {
        self.saved_configs
            .iter()
            .map(|config| ConnectionRef { id: config.id.clone(), name: config.name.clone() })
            .collect()
    }

    fn quick_open_tree_and_library(&self, cx: &mut Context<Self>) -> (Vec<QuickOpenItem>, Vec<QuickOpenItem>) {
        let connections = self.quick_open_connections();
        let tree_items = items::tree_items(&connections, self.sidebar_tree.read(cx).roots());
        let unassociated = t(cx, "sqlLibrary.unassociated").to_string();
        let deleted = t(cx, "sqlLibrary.deletedConnection").to_string();
        let files: Vec<LibraryFile> = self
            .saved_sql
            .read(cx)
            .all_files()
            .into_iter()
            .map(|file| LibraryFile {
                id: file.id,
                name: file.name,
                connection_id: file.connection_id,
                opened_at: file.opened_at,
                updated_at: file.updated_at,
            })
            .collect();
        let library = items::library_items(&files, &connections, &unassociated, &deleted);
        (tree_items, library)
    }

    fn quick_open_sources(&self, cx: &mut Context<Self>) -> OpenSources {
        let connections = self.quick_open_connections();
        let (tree, library) = self.quick_open_tree_and_library(cx);
        OpenSources {
            tree,
            library,
            folders: saved_folders(cx),
            filter: current_filter(cx),
            targets: self.quick_open_search_targets(cx),
            connections,
        }
    }

    /// `remoteSearchContexts` (`useQuickOpen.ts:623-651`): every saved connection that has a table
    /// list, the active one first, then the open ones, then the rest (the search connects them on
    /// demand), each with the databases of its loaded tree, its own database, the visible and
    /// attached ones and the default database.
    fn quick_open_search_targets(&self, cx: &gpui_kit::App) -> Vec<SearchTarget> {
        let tree = self.sidebar_tree.read(cx);
        let active = tree.active_connection().map(str::to_string);
        let mut ordered: Vec<_> =
            self.saved_configs.iter().filter(|config| remote_search_supported(config.db_type.as_str())).collect();
        ordered.sort_by_key(|config| {
            if active.as_deref() == Some(config.id.as_str()) {
                0
            } else if tree.connected_ids().contains(&config.id) {
                1
            } else {
                2
            }
        });
        let mut targets = Vec::new();
        for config in ordered {
            let mut databases: Vec<String> = Vec::new();
            let add = |database: &str, databases: &mut Vec<String>| {
                let database = database.trim();
                if !database.is_empty() && !databases.iter().any(|known| known == database) {
                    databases.push(database.to_string());
                }
            };
            collect_databases(tree.roots(), &config.id, &mut |database| add(database, &mut databases));
            if let Some(database) = config.database.as_deref() {
                add(database, &mut databases);
            }
            for database in config.visible_databases.iter().flatten() {
                add(database, &mut databases);
            }
            for attached in &config.attached_databases {
                add(&attached.name, &mut databases);
            }
            let default = resolve_default_database(config, &databases);
            add(&default, &mut databases);
            if !databases.is_empty() {
                targets.push(SearchTarget { connection_id: config.id.clone(), databases });
            }
        }
        targets
    }

    /// `handleQuickOpenSelect`.
    pub fn quick_open_picked(&mut self, item: QuickOpenItem, window: &mut Window, cx: &mut Context<Self>) {
        // `dialogOpen.value = false` after `emit("select")`.
        window.close_dialog(cx);
        self.quick_open_closed(cx);
        match item.kind {
            ItemKind::SqlFile => {
                if let Some(path) = item.file_path.clone() {
                    self.open_external_sql_file(PathBuf::from(path), window, cx);
                }
            }
            ItemKind::SqlLibraryFile => {
                if let Some(id) = item.sql_file_id.clone() {
                    self.open_saved_sql(&id, false, window, cx);
                }
            }
            _ => {
                let connection_id = item.connection_id.clone();
                self.sidebar_tree.update(cx, |tree, cx| tree.set_active_connection(&connection_id, cx));
                self.when_connected(
                    &connection_id,
                    move |this, connected, window, cx| {
                        // A connect that failed is toasted by the tree; nothing more happens.
                        if connected.is_ok() {
                            this.quick_open_navigate(item, window, cx);
                        }
                    },
                    window,
                    cx,
                );
            }
        }
    }

    fn quick_open_navigate(&mut self, item: QuickOpenItem, window: &mut Window, cx: &mut Context<Self>) {
        match item.kind {
            ItemKind::Connection => {
                if let Some(id) = item.node_id.clone() {
                    self.quick_open_expand(&id, cx);
                }
            }
            ItemKind::Database | ItemKind::Schema => {
                let target = LocateTarget {
                    connection_id: item.connection_id.clone(),
                    database: item.database.clone(),
                    schema: if item.kind == ItemKind::Schema { item.schema.clone() } else { None },
                    table: None,
                    saved_sql_id: None,
                };
                // The parents load and open; the row itself opens once it is the located one.
                if let Some(id) = item.node_id.clone() {
                    self.quick_open_expand_when_located(id, cx);
                }
                self.sidebar_tree.update(cx, |tree, cx| tree.locate(target, cx));
                // A run that ended on the spot without reaching the row leaves nothing to wait for (a
                // row that is selected is opened by the observer when this update flushes).
                if let Some(id) = item.node_id.as_deref() {
                    let tree = self.sidebar_tree.read(cx);
                    if tree.state().selected.as_deref() != Some(id) && locate_settled(tree) {
                        self.quick_open.expand = None;
                    }
                }
            }
            ItemKind::Table | ItemKind::View | ItemKind::MaterializedView => {
                let table_type = match item.kind {
                    ItemKind::View => "VIEW",
                    ItemKind::MaterializedView => "MATERIALIZED_VIEW",
                    _ => "TABLE",
                };
                let Some(table_name) = item.object_name.clone().or_else(|| item.table_name.clone()) else { return };
                self.open_table_target(
                    OpenTableTarget {
                        connection_id: item.connection_id.clone(),
                        database: item.database.clone().unwrap_or_default(),
                        schema: item.schema.clone(),
                        catalog: None,
                        table_name,
                        table_type: table_type.into(),
                        column_name: None,
                    },
                    window,
                    cx,
                );
            }
            ItemKind::Procedure
            | ItemKind::Function
            | ItemKind::Sequence
            | ItemKind::Package
            | ItemKind::PackageBody => {
                let Some(target) = routine_source_target(&item) else { return };
                let label = target.name.clone();
                self.open_source_in_tab(target, SourceOrigin::Editor, label, window, cx);
            }
            ItemKind::SqlFile | ItemKind::SqlLibraryFile => {}
        }
    }

    /// `if (node && !node.isExpanded) load...`: opens the row unless it is open.
    fn quick_open_expand(&mut self, node_id: &str, cx: &mut Context<Self>) {
        let expanded = self.sidebar_tree.read(cx).state().expanded.contains(node_id);
        if !expanded {
            self.sidebar_tree.update(cx, |tree, cx| tree.toggle(node_id, cx));
        }
    }

    /// Opens `node_id` once a locate run has reached it (it is then the selected row). A newer pick
    /// replaces a wait that never came.
    fn quick_open_expand_when_located(&mut self, node_id: String, cx: &mut Context<Self>) {
        // A row that is the selected one already needs no wait.
        if self.sidebar_tree.read(cx).state().selected.as_deref() == Some(node_id.as_str()) {
            self.quick_open.expand = None;
            self.quick_open_expand(&node_id, cx);
            return;
        }
        let tree = self.sidebar_tree.clone();
        self.quick_open.expand = Some(cx.observe(&tree, move |this, tree, cx| {
            if tree.read(cx).state().selected.as_deref() != Some(node_id.as_str()) {
                // The locate run is over when nothing connects or loads any more: the row never
                // came, and the wait must not open it when the user selects it days later.
                if locate_settled(tree.read(cx)) {
                    this.quick_open.expand = None;
                }
                return;
            }
            this.quick_open.expand = None;
            this.quick_open_expand(&node_id, cx);
        }));
    }
}

/// No connect and no load is in flight: a locate run has nothing left to wait for.
fn locate_settled(tree: &crate::sidebar::view::SidebarTree) -> bool {
    let state = tree.state();
    state.loading.is_empty() && state.connecting.is_empty()
}

/// `handleQuickOpenSelect` for a routine, sequence or package (`App.vue:2929-2958`): the source loads
/// with `schema || database` and opens in a query tab titled `Source - name`.
pub fn routine_source_target(item: &QuickOpenItem) -> Option<ObjectSourceTarget> {
    let object_type = match item.kind {
        ItemKind::Procedure => ObjectSourceKind::Procedure,
        ItemKind::Function => ObjectSourceKind::Function,
        ItemKind::Sequence => ObjectSourceKind::Sequence,
        ItemKind::Package => ObjectSourceKind::Package,
        ItemKind::PackageBody => ObjectSourceKind::PackageBody,
        _ => return None,
    };
    let name = item.object_name.clone().or_else(|| item.table_name.clone())?;
    let database = item.database.clone().unwrap_or_default();
    Some(ObjectSourceTarget {
        connection_id: item.connection_id.clone(),
        database: database.clone(),
        catalog: None,
        schema: item.schema.clone().filter(|schema| !schema.is_empty()).or(Some(database)),
        name,
        object_type,
        signature: None,
        relation_name: None,
    })
}

/// The databases of `connection_id`'s rows (`collectConnectionDatabases`).
fn collect_databases(nodes: &[crate::sidebar::node::TreeNode], connection_id: &str, add: &mut dyn FnMut(&str)) {
    for node in nodes {
        if node.connection_id.as_deref() == Some(connection_id) && node.node_type.as_str() == "database" {
            if let Some(database) = node.database.as_deref() {
                add(database);
            }
        }
        if let Some(children) = node.children.as_deref() {
            collect_databases(children, connection_id, add);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;
    use std::time::Duration;

    use dbx_app::sql_files::SqlFileEntry;
    use dbx_core::models::connection::ConnectionConfig;
    use futures::channel::oneshot;
    use futures::future::LocalBoxFuture;
    use futures::FutureExt as _;
    use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
    use serde_json::json;

    use super::*;
    use crate::quick_open::backend::{QuickOpenBackend, QuickOpenTestBackend};
    use crate::quick_open::items::{tree_items, RemoteTable};
    use crate::saved_sql::store::SaveFileRequest;
    use crate::services::{self, Services};
    use crate::shortcuts::actions::QuickOpen;
    use crate::tabs::model::TabMode;
    use crate::workspace::editor_group::TabContent;
    use crate::workspace::tests::setup;

    /// A scripted backend. A gate holds an answer back until the test lets it go.
    #[derive(Default)]
    struct Fake {
        files: RefCell<HashMap<String, Vec<SqlFileEntry>>>,
        file_gates: RefCell<HashMap<String, oneshot::Receiver<Vec<SqlFileEntry>>>>,
        tables: RefCell<HashMap<(String, String), Vec<RemoteTable>>>,
        table_gates: RefCell<HashMap<(String, String, String), oneshot::Receiver<Vec<RemoteTable>>>>,
        calls: RefCell<Vec<String>>,
    }

    impl QuickOpenBackend for Rc<Fake> {
        fn list_sql_files(
            &self,
            folder: String,
            _filter: String,
        ) -> LocalBoxFuture<'static, Result<Vec<SqlFileEntry>, String>> {
            self.calls.borrow_mut().push(format!("files:{folder}"));
            let gate = self.file_gates.borrow_mut().remove(&folder);
            let ready = self.files.borrow().get(&folder).cloned();
            async move {
                match (gate, ready) {
                    (Some(gate), _) => gate.await.map_err(|_| "gate dropped".to_string()),
                    (None, Some(entries)) => Ok(entries),
                    (None, None) => Err("no such folder".into()),
                }
            }
            .boxed_local()
        }

        fn search_tables(
            &self,
            connection_id: String,
            database: String,
            query: String,
            _limit: usize,
        ) -> LocalBoxFuture<'static, Result<Vec<RemoteTable>, String>> {
            self.calls.borrow_mut().push(format!("tables:{connection_id}:{database}:{query}"));
            let gate = self.table_gates.borrow_mut().remove(&(connection_id.clone(), database.clone(), query));
            let ready = self.tables.borrow().get(&(connection_id, database)).cloned();
            async move {
                match (gate, ready) {
                    (Some(gate), _) => gate.await.map_err(|_| "gate dropped".to_string()),
                    (None, Some(tables)) => Ok(tables),
                    (None, None) => Err("unavailable".into()),
                }
            }
            .boxed_local()
        }
    }

    fn file(name: &str, path: &str) -> SqlFileEntry {
        SqlFileEntry { name: name.into(), path: path.into(), is_dir: false, children: Vec::new() }
    }

    fn table(name: &str) -> RemoteTable {
        RemoteTable { name: name.into(), schema: None, table_type: "table".into() }
    }

    fn conn(id: &str, name: &str) -> ConnectionRef {
        ConnectionRef { id: id.into(), name: name.into() }
    }

    fn config(id: &str, name: &str, db_type: &str) -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": id, "name": name, "db_type": db_type, "host": "127.0.0.1", "port": 5432,
            "username": "u", "password": "", "database": "main",
        }))
        .expect("config")
    }

    /// A workspace with `fake` as the backend and the dialog open over `sources`.
    fn open_with(
        cx: &mut TestAppContext,
        dir: &tempfile::TempDir,
        fake: &Rc<Fake>,
        sources: impl FnOnce(&Entity<Workspace>, &mut VisualTestContext) -> OpenSources,
        seed: impl FnOnce(&Services),
    ) -> (Entity<Workspace>, Entity<QuickOpenDialog>, VisualTestContext) {
        let (workspace, mut cx) = setup(cx, dir, seed);
        cx.update(|_, cx| {
            crate::workspace::init(cx);
            cx.set_global(QuickOpenTestBackend(Rc::new(fake.clone())));
            cx.set_reduce_motion(true);
        });
        cx.dispatch_action(QuickOpen);
        cx.run_until_parked();
        let dialog = cx.update(|_, cx| workspace.read(cx).quick_open_dialog().cloned()).expect("the dialog");
        assert!(cx.update(|_, cx| dialog.read(cx).is_open()), "the quickOpen key opens the dialog");
        let sources = sources(&workspace, &mut cx);
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.open(sources, window, cx)));
        cx.run_until_parked();
        (workspace, dialog, cx)
    }

    fn labels(dialog: &Entity<QuickOpenDialog>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| dialog.read(cx).rows().iter().map(|row| row.item.label.clone()).collect())
    }

    fn type_query(dialog: &Entity<QuickOpenDialog>, cx: &mut VisualTestContext, text: &str) {
        let text = text.to_string();
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.set_query(&text, window, cx)));
        cx.run_until_parked();
    }

    fn click_row(cx: &mut VisualTestContext, ix: usize) {
        let at = cx.debug_bounds(Box::leak(format!("quick-open-row-{ix}").into_boxed_str())).expect("row").center();
        cx.simulate_click(at, Modifiers::none());
    }

    fn plain(tree: Vec<QuickOpenItem>) -> OpenSources {
        OpenSources { tree, ..Default::default() }
    }

    fn three() -> Vec<QuickOpenItem> {
        tree_items(&[conn("a", "Alpha"), conn("b", "Beta"), conn("g", "Gamma")], &[])
    }

    /// Build 4 lesson 4: the card has a size, the list a definite height, the rows are laid out.
    #[gpui_kit::test]
    fn the_card_the_rows_and_the_footer_have_a_size(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (_workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| plain(three()), |_| {});
        let card = cx.debug_bounds("quick-open").expect("the card");
        assert!(card.size.width > gpui_kit::px(300.) && card.size.height > gpui_kit::px(100.), "{card:?}");
        assert!(card.size.width <= gpui_kit::px(700.), "max-w-2xl: {:?}", card.size.width);
        for ix in 0..3 {
            let row = cx.debug_bounds(Box::leak(format!("quick-open-row-{ix}").into_boxed_str())).expect("row");
            assert!(row.size.width > gpui_kit::px(100.) && row.size.height > gpui_kit::px(10.), "row {ix}: {row:?}");
        }
        let count = cx.debug_bounds("quick-open-count").expect("the footer");
        assert!(count.size.width > gpui_kit::px(10.));
        assert!(cx.debug_bounds("quick-open-empty").is_none());
        assert_eq!(labels(&dialog, &mut cx), ["Alpha", "Beta", "Gamma"]);
    }

    /// `QOD:140-145`: no list, an empty state with the text of the query being empty or not.
    #[gpui_kit::test]
    fn no_rows_show_the_empty_state(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (_workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| plain(Vec::new()), |_| {});
        let empty = cx.debug_bounds("quick-open-empty").expect("empty placeholder");
        assert!(empty.size.height > gpui_kit::px(20.));
        type_query(&dialog, &mut cx, "zzz");
        assert!(cx.debug_bounds("quick-open-empty").is_some());
        assert!(cx.debug_bounds("quick-open-row-0").is_none());
        assert!(labels(&dialog, &mut cx).is_empty());
    }

    /// Typing ranks (Beta is the exact prefix), resets the selection and the footer counts.
    #[gpui_kit::test]
    fn typing_ranks_and_resets_the_selection(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (_workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| plain(three()), |_| {});
        cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.select_next(cx)));
        assert_eq!(cx.update(|_, cx| dialog.read(cx).selected()), 1);
        type_query(&dialog, &mut cx, "ga");
        assert_eq!(labels(&dialog, &mut cx), ["Gamma"]);
        assert_eq!(cx.update(|_, cx| dialog.read(cx).selected()), 0, "typing selects the first row");
        // The same query again changes nothing.
        type_query(&dialog, &mut cx, "ga");
        assert_eq!(labels(&dialog, &mut cx), ["Gamma"]);
    }

    /// `handleKeyDown`: the arrows move the selection (and stop at the ends), Enter takes the row.
    #[gpui_kit::test]
    fn arrow_keys_and_enter_pick_the_selected_row(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| plain(three()), |_| {});
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.simulate_keystrokes("down down down");
        assert_eq!(cx.update(|_, cx| dialog.read(cx).selected()), 2, "stops on the last row");
        cx.simulate_keystrokes("up");
        assert_eq!(cx.update(|_, cx| dialog.read(cx).selected()), 1);
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        // The pick closed the dialog and made Beta the active connection.
        assert!(!cx.update(|_, cx| dialog.read(cx).is_open()));
        let active =
            cx.update(|_, cx| workspace.read(cx).sidebar_tree().read(cx).active_connection().map(str::to_string));
        assert_eq!(active.as_deref(), Some("b"));
    }

    /// A press on a row picks it; hovering a row selects it.
    #[gpui_kit::test]
    fn hover_selects_and_a_click_picks(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| plain(three()), |_| {});
        cx.update(|window, _| window.activate_window());
        let row = cx.debug_bounds("quick-open-row-2").expect("row").center();
        cx.simulate_mouse_move(row, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| dialog.read(cx).selected()), 2);
        cx.simulate_click(row, Modifiers::none());
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| dialog.read(cx).is_open()));
        let active =
            cx.update(|_, cx| workspace.read(cx).sidebar_tree().read(cx).active_connection().map(str::to_string));
        assert_eq!(active.as_deref(), Some("g"));
    }

    /// Escape closes the dialog and the pending loads are dropped.
    #[gpui_kit::test]
    fn escape_closes_the_dialog(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (_workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| plain(three()), |_| {});
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| dialog.read(cx).is_open()));
        assert!(cx.debug_bounds("quick-open").is_none());
    }

    /// `openTableTarget`: a table opens as a new data tab on its connection.
    #[gpui_kit::test]
    fn a_table_pick_opens_a_new_data_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let mut node = crate::sidebar::node::TreeNode::new("t", "users", crate::sidebar::node::NodeType::Table);
        node.connection_id = Some("c1".into());
        node.database = Some("main".into());
        let items = tree_items(&[conn("c1", "Main")], &[node]);
        let (workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| plain(items), |_| {});
        cx.update(|_, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.sidebar_tree().update(cx, |tree, _| tree.mark_connected_for_test("c1"))
            })
        });
        type_query(&dialog, &mut cx, "users");
        assert_eq!(labels(&dialog, &mut cx), ["users"]);
        click_row(&mut cx, 0);
        cx.run_until_parked();
        let active = cx.update(|_, cx| workspace.read(cx).active_content(cx));
        assert!(matches!(active, Some(TabContent::Data(_))), "a data tab is in front");
        let mode = cx.update(|_, cx| {
            let store = workspace.read(cx).tab_store().read(cx);
            store.tab(store.active_tab_id().unwrap()).map(|tab| tab.mode.clone())
        });
        assert_eq!(mode, Some(TabMode::Data));
        assert_eq!(cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().len()), 1);
    }

    /// `handleQuickOpenSelect` for a routine: `schema || database`, the kind, the `Source - name` label.
    #[test]
    fn routines_open_with_schema_or_database() {
        let item = |kind: ItemKind, schema: Option<&str>| {
            let mut item = tree_items(&[conn("c", "C")], &[])[0].clone();
            item.kind = kind;
            item.connection_id = "c".into();
            item.database = Some("db".into());
            item.schema = schema.map(str::to_string);
            item.object_name = Some("proc_a".into());
            item
        };
        let target = routine_source_target(&item(ItemKind::Procedure, Some("public"))).unwrap();
        assert_eq!(target.schema.as_deref(), Some("public"));
        assert_eq!(target.object_type, ObjectSourceKind::Procedure);
        assert_eq!(target.name, "proc_a");
        // No schema falls back to the database, an empty one too.
        assert_eq!(routine_source_target(&item(ItemKind::Function, None)).unwrap().schema.as_deref(), Some("db"));
        assert_eq!(routine_source_target(&item(ItemKind::Package, Some(""))).unwrap().schema.as_deref(), Some("db"));
        assert_eq!(
            routine_source_target(&item(ItemKind::PackageBody, None)).unwrap().object_type,
            ObjectSourceKind::PackageBody
        );
        assert_eq!(
            routine_source_target(&item(ItemKind::Sequence, None)).unwrap().object_type,
            ObjectSourceKind::Sequence
        );
        assert!(routine_source_target(&item(ItemKind::Table, None)).is_none());
    }

    /// A connection pick makes it the active one and opens its row (`loadDatabases` and kin).
    #[gpui_kit::test]
    fn a_connection_pick_opens_its_row(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (workspace, dialog, mut cx) = open_with(
            cx,
            &dir,
            &fake,
            |_, _| OpenSources::default(),
            |services| {
                let rt = services::runtime().unwrap();
                rt.block_on(services.connections().save_all(&[config("pg", "Postgres", "postgres")])).unwrap();
            },
        );
        cx.update(|_, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.sidebar_tree().update(cx, |tree, _| tree.mark_connected_for_test("pg"))
            })
        });
        // The real sources: reopen, so the dialog indexes the saved connection and its sidebar row.
        cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| dialog.closed(cx));
            window.close_dialog(cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(QuickOpen);
        cx.run_until_parked();
        type_query(&dialog, &mut cx, "postgres");
        let row = cx.update(|_, cx| dialog.read(cx).rows()[0].clone());
        assert_eq!(row.item.kind, ItemKind::Connection);
        let node_id = row.item.node_id.clone().expect("the sidebar row of the connection");
        click_row(&mut cx, 0);
        let (active, working) = cx.update(|_, cx| {
            let tree = workspace.read(cx).sidebar_tree().read(cx);
            let state = tree.state();
            (
                tree.active_connection().map(str::to_string),
                state.loading.contains(&node_id) || state.expanded.contains(&node_id),
            )
        });
        assert_eq!(active.as_deref(), Some("pg"));
        assert!(working, "the connection's row is loading or open");
        assert!(!cx.update(|_, cx| dialog.read(cx).is_open()));
    }

    /// The default `Mod+P` binding opens it through the keymap, also from a query editor.
    #[gpui_kit::test]
    fn mod_p_opens_quick_open_from_the_editor(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| {
            crate::workspace::init(cx);
            cx.set_global(QuickOpenTestBackend(Rc::new(Rc::new(Fake::default()))));
            cx.set_reduce_motion(true);
        });
        cx.update(|window, _| window.activate_window());
        let target = crate::query::executor::QueryTarget {
            connection_id: "c1".into(),
            database: "main".into(),
            schema: None,
            catalog: None,
        };
        let surface = cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_query_tab(target, None, None, window, cx))
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            let focus = surface.read(cx).editor_focus_handle(cx);
            window.focus(&focus, cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("cmd-p");
        cx.run_until_parked();
        let dialog = cx.update(|_, cx| workspace.read(cx).quick_open_dialog().cloned()).expect("the dialog");
        assert!(cx.update(|_, cx| dialog.read(cx).is_open()), "Mod+P from the editor");
        assert!(cx.debug_bounds("quick-open").is_some());
    }

    /// The library is a source: `openSavedSql` runs for a pick, and the file opens in a tab.
    #[gpui_kit::test]
    fn a_library_file_pick_opens_it(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| OpenSources::default(), |_| {});
        let request = SaveFileRequest {
            id: None,
            connection_id: "c1".into(),
            folder_id: None,
            name: "monthly report".into(),
            database: "main".into(),
            catalog: None,
            schema: None,
            sql: "select 1".into(),
        };
        let task = cx.update(|_, cx| {
            workspace.update(cx, |w, cx| w.saved_sql().update(cx, |store, cx| store.save_file(request, cx)))
        });
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        cx.update(|_, cx| {
            cx.spawn(async move |_| *out.borrow_mut() = Some(task.await)).detach();
        });
        crate::query::query_surface::tests::wait_until(&mut cx, |_| slot.borrow().is_some());
        // The dialog takes the library as of the moment it opens: open it again.
        cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| dialog.closed(cx));
            window.close_dialog(cx);
        });
        cx.run_until_parked();
        cx.dispatch_action(QuickOpen);
        cx.run_until_parked();
        type_query(&dialog, &mut cx, "monthly");
        let rows = cx.update(|_, cx| dialog.read(cx).rows().to_vec());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].item.kind, ItemKind::SqlLibraryFile);
        // `c1` is not a saved connection: `sqlLibrary.deletedConnection`.
        assert_eq!(rows[0].item.description.as_deref(), Some("Connection deleted"));
        click_row(&mut cx, 0);
        crate::query::query_surface::tests::wait_until(&mut cx, |cx| {
            cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().len() == 1)
        });
    }

    /// `loadExternalSqlFiles`: every folder is scanned off the UI thread; the files list under their
    /// folder, a failing folder is skipped; a pick opens the file in a tab.
    #[gpui_kit::test]
    fn sql_files_are_listed_and_a_pick_opens_the_file(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("report.sql");
        std::fs::write(&path, "select 42").unwrap();
        let fake = Rc::new(Fake::default());
        fake.files.borrow_mut().insert(
            "/work/queries".into(),
            vec![file("alpha.sql", "/work/queries/alpha.sql"), file("report.sql", &path.to_string_lossy())],
        );
        let sources = OpenSources {
            tree: three(),
            folders: vec!["/missing".into(), "/work/queries".into()],
            filter: "*.sql".into(),
            ..Default::default()
        };
        let (workspace, dialog, mut cx) = open_with(cx, &dir, &fake, move |_, _| sources, |_| {});
        // Empty query: the tree, then the SQL files (the first 20).
        assert_eq!(labels(&dialog, &mut cx), ["Alpha", "Beta", "Gamma", "alpha.sql", "report.sql"]);
        assert_eq!(*fake.calls.borrow(), ["files:/missing", "files:/work/queries"]);
        type_query(&dialog, &mut cx, "report");
        let row = cx.update(|_, cx| dialog.read(cx).rows()[0].clone());
        assert_eq!(row.item.kind, ItemKind::SqlFile);
        assert!(
            row.item.description.as_deref().is_some_and(|d| d.starts_with("queries / ")),
            "{:?}",
            row.item.description
        );
        assert_eq!(row.indices, [0, 1, 2, 3, 4, 5], "the label highlight");
        click_row(&mut cx, 0);
        crate::query::query_surface::tests::wait_until(&mut cx, |cx| {
            cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().len() == 1)
        });
    }

    /// `sqlFilesLoadGeneration`: a scan that answers after a newer open is dropped.
    #[gpui_kit::test]
    fn a_stale_scan_is_dropped(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (old_tx, old_rx) = oneshot::channel();
        fake.file_gates.borrow_mut().insert("/old".into(), old_rx);
        fake.files.borrow_mut().insert("/new".into(), vec![file("new.sql", "/new/new.sql")]);
        let sources = OpenSources { folders: vec!["/old".into()], filter: "*.sql".into(), ..Default::default() };
        let (_workspace, dialog, mut cx) = open_with(cx, &dir, &fake, move |_, _| sources, |_| {});
        assert!(labels(&dialog, &mut cx).is_empty(), "the scan is still running");
        // The dialog opens again over another folder (`sqlFileFoldersVersion` changed).
        let again = OpenSources { folders: vec!["/new".into()], filter: "*.sql".into(), ..Default::default() };
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.open(again, window, cx)));
        cx.run_until_parked();
        assert_eq!(labels(&dialog, &mut cx), ["new.sql"]);
        let _ = old_tx.send(vec![file("old.sql", "/old/old.sql")]);
        cx.run_until_parked();
        assert_eq!(labels(&dialog, &mut cx), ["new.sql"], "the older scan's answer is not shown");
    }

    fn search_sources() -> OpenSources {
        OpenSources {
            tree: tree_items(&[conn("c1", "Main"), conn("c2", "Other")], &[]),
            connections: vec![conn("c1", "Main"), conn("c2", "Other")],
            targets: vec![
                SearchTarget { connection_id: "c1".into(), databases: vec!["db1".into()] },
                SearchTarget { connection_id: "c2".into(), databases: vec!["db2".into()] },
            ],
            ..Default::default()
        }
    }

    fn debounce(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
    }

    /// `useQuickOpen.spec.ts:943-1033`: a query of two characters asks every context after the
    /// debounce, the answers merge in context order, a failing context is skipped, a one-character
    /// query asks nothing.
    #[gpui_kit::test]
    fn remote_search_waits_merges_and_skips_failures(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        fake.tables.borrow_mut().insert(("c1".into(), "db1".into()), vec![table("users"), table("user_log")]);
        // c2 / db2 is not scripted: it fails.
        let (_workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| search_sources(), |_| {});
        type_query(&dialog, &mut cx, "u");
        debounce(&mut cx);
        assert!(fake.calls.borrow().is_empty(), "one character asks nothing");
        type_query(&dialog, &mut cx, "us");
        assert!(fake.calls.borrow().is_empty(), "the 180 ms debounce has not elapsed");
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert!(fake.calls.borrow().is_empty());
        debounce(&mut cx);
        let mut calls = fake.calls.borrow().clone();
        calls.sort();
        assert_eq!(calls, ["tables:c1:db1:us", "tables:c2:db2:us"]);
        assert_eq!(labels(&dialog, &mut cx), ["users", "user_log"], "the failing context left the other alone");
        let rows = cx.update(|_, cx| dialog.read(cx).rows().to_vec());
        assert_eq!(rows[0].item.description.as_deref(), Some("Main / db1"));
        // Another keystroke clears the previous remote rows at once and asks again.
        type_query(&dialog, &mut cx, "usr");
        assert!(labels(&dialog, &mut cx).is_empty(), "the previous remote rows are gone until the next answer");
    }

    /// `remoteSearchGeneration`: an answer for an older query is dropped.
    #[gpui_kit::test]
    fn a_stale_remote_answer_is_dropped(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (old_tx, old_rx) = oneshot::channel();
        fake.table_gates.borrow_mut().insert(("c1".into(), "db1".into(), "us".into()), old_rx);
        fake.tables.borrow_mut().insert(("c1".into(), "db1".into()), vec![table("customers")]);
        let (_workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| search_sources(), |_| {});
        type_query(&dialog, &mut cx, "us");
        debounce(&mut cx);
        assert!(fake.calls.borrow().iter().any(|call| call == "tables:c1:db1:us"));
        // The user types on before the first answer lands.
        type_query(&dialog, &mut cx, "cus");
        debounce(&mut cx);
        assert_eq!(labels(&dialog, &mut cx), ["customers"]);
        let _ = old_tx.send(vec![table("users_stale")]);
        cx.run_until_parked();
        assert_eq!(labels(&dialog, &mut cx), ["customers"], "the stale answer is not shown");
    }

    /// A remote duplicate of a table already in the tree does not list twice.
    #[gpui_kit::test]
    fn remote_results_do_not_duplicate_tree_tables(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        fake.tables.borrow_mut().insert(("c1".into(), "db1".into()), vec![table("users"), table("user_notes")]);
        let mut node = crate::sidebar::node::TreeNode::new("t", "users", crate::sidebar::node::NodeType::Table);
        node.connection_id = Some("c1".into());
        node.database = Some("db1".into());
        let mut sources = search_sources();
        sources.tree = tree_items(&[conn("c1", "Main"), conn("c2", "Other")], &[node]);
        let (_workspace, dialog, mut cx) = open_with(cx, &dir, &fake, move |_, _| sources, |_| {});
        type_query(&dialog, &mut cx, "user");
        debounce(&mut cx);
        assert_eq!(labels(&dialog, &mut cx), ["users", "user_notes"]);
    }

    /// Closing drops the pending debounce: nothing is asked afterwards.
    #[gpui_kit::test]
    fn closing_cancels_the_pending_search(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (_workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| search_sources(), |_| {});
        type_query(&dialog, &mut cx, "us");
        cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.closed(cx)));
        debounce(&mut cx);
        assert!(fake.calls.borrow().is_empty());
    }

    /// The real sources: the saved connections, active first, then the open ones, then the closed ones
    /// (the search connects those on demand), each with its databases.
    #[gpui_kit::test]
    fn the_search_targets_are_every_searchable_connection_active_first(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (workspace, _dialog, mut cx) = open_with(
            cx,
            &dir,
            &fake,
            |_, _| OpenSources::default(),
            |services| {
                let rt = services::runtime().unwrap();
                let configs = [
                    config("pg", "Postgres", "postgres"),
                    config("my", "MySQL", "mysql"),
                    config("rd", "Cache", "redis"),
                    config("off", "Offline", "postgres"),
                ];
                rt.block_on(services.connections().save_all(&configs)).unwrap();
            },
        );
        cx.update(|_, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.sidebar_tree().update(cx, |tree, cx| {
                    for id in ["pg", "my", "rd"] {
                        tree.mark_connected_for_test(id);
                    }
                    tree.set_active_connection("my", cx);
                })
            })
        });
        let targets = cx.update(|_, cx| workspace.read(cx).quick_open_search_targets(cx));
        let ids: Vec<_> = targets.iter().map(|target| target.connection_id.as_str()).collect();
        assert_eq!(ids, ["my", "pg", "off"], "the active one, the open one, then the closed one; Redis is out");
        assert!(targets[0].databases.contains(&"main".to_string()), "{targets:?}");
        // The sources carry the saved connections for the item names.
        let sources = cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.quick_open_sources(cx)));
        let names: Vec<_> = sources.connections.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Postgres", "MySQL", "Cache", "Offline"]);
        assert_eq!(sources.tree.len(), 4, "a connection item each");
    }

    fn many(count: usize) -> Vec<QuickOpenItem> {
        let connections: Vec<_> = (0..count).map(|i| conn(&format!("c{i:02}"), &format!("conn{i:02}"))).collect();
        tree_items(&connections, &[])
    }

    fn wheel_list(cx: &mut VisualTestContext, dy: f32) {
        let list = cx.debug_bounds("quick-open-list").expect("the list box");
        cx.simulate_event(gpui_kit::ScrollWheelEvent {
            position: list.center(),
            delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(dy))),
            modifiers: Modifiers::none(),
            touch_phase: gpui_kit::TouchPhase::Moved,
            ..Default::default()
        });
        cx.run_until_parked();
    }

    /// I1: a row without a description is 40 design px (the 24 px badge sets it) and the box reserves
    /// the same, so three rows are all inside the box.
    #[gpui_kit::test]
    fn three_rows_fit_the_list_box(cx: &mut TestAppContext) {
        use crate::quick_open::view::ROW_HEIGHT;
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (_workspace, _dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| plain(many(3)), |_| {});
        let one = cx.update(|window, _| crate::workspace::metrics::ds_px(ROW_HEIGHT, window));
        let list = cx.debug_bounds("quick-open-list").expect("the list box");
        let row = |cx: &mut VisualTestContext, ix: usize| {
            cx.debug_bounds(Box::leak(format!("quick-open-row-{ix}").into_boxed_str())).expect("row")
        };
        assert_eq!(row(&mut cx, 0).size.height, one, "40 design px");
        let last = row(&mut cx, 2);
        assert!(
            last.bottom() <= list.bottom() + gpui_kit::px(0.5),
            "the last row is inside the box: {last:?} {list:?}"
        );
    }

    /// I1: ten rows add up to more than the 400 cap, so the box scrolls, and the wheel reaches the last
    /// row.
    #[gpui_kit::test]
    fn ten_rows_scroll_to_the_last(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (_workspace, _dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| plain(many(10)), |_| {});
        let list = cx.debug_bounds("quick-open-list").expect("the list box");
        wheel_list(&mut cx, -2000.);
        let last = cx.debug_bounds("quick-open-row-9").expect("the last row is reachable");
        assert!(last.bottom() <= list.bottom() + gpui_kit::px(0.5), "{last:?} {list:?}");
        assert!(last.top() >= list.top(), "{last:?} {list:?}");
    }

    /// I1: a row with a description (a table) is 52 design px and fits as well.
    #[gpui_kit::test]
    fn a_row_with_a_description_fits_the_list_box(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let mut node = crate::sidebar::node::TreeNode::new("t", "users", crate::sidebar::node::NodeType::Table);
        node.connection_id = Some("a".into());
        node.database = Some("db".into());
        let tree = tree_items(&[conn("a", "Alpha")], &[node]);
        let (_workspace, _dialog, mut cx) = open_with(cx, &dir, &fake, move |_, _| plain(tree), |_| {});
        let list = cx.debug_bounds("quick-open-list").expect("the list box");
        let row = cx.debug_bounds("quick-open-row-1").expect("the table row");
        assert!(
            row.size.height > cx.debug_bounds("quick-open-row-0").unwrap().size.height,
            "a description adds a line"
        );
        assert!(row.bottom() <= list.bottom() + gpui_kit::px(0.5), "{row:?} {list:?}");
    }

    /// M3: a remote answer re-ranks in place; the list keeps its scroll position. M2: the arrows count
    /// the rows on screen.
    #[gpui_kit::test]
    fn a_remote_answer_keeps_the_scroll_and_the_arrows_use_the_rows(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        fake.tables.borrow_mut().insert(("c00".into(), "db".into()), vec![table("conn_extra")]);
        let (_workspace, dialog, mut cx) = open_with(
            cx,
            &dir,
            &fake,
            |_, _| OpenSources {
                tree: many(30),
                connections: vec![conn("c00", "conn00")],
                targets: vec![SearchTarget { connection_id: "c00".into(), databases: vec!["db".into()] }],
                ..Default::default()
            },
            |_| {},
        );
        type_query(&dialog, &mut cx, "conn");
        assert_eq!(labels(&dialog, &mut cx).len(), 30);
        wheel_list(&mut cx, -300.);
        let top = cx.update(|_, cx| dialog.read(cx).scroll_top_item());
        assert!(top > 0, "the list scrolled");
        debounce(&mut cx);
        assert_eq!(labels(&dialog, &mut cx).len(), 31, "the remote table joined the rows");
        assert_eq!(cx.update(|_, cx| dialog.read(cx).scroll_top_item()), top, "the scroll position stays");

        // The selection stops on the last row of the list on screen, remote rows included.
        for _ in 0..40 {
            cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.select_next(cx)));
        }
        assert_eq!(cx.update(|_, cx| dialog.read(cx).selected()), 30);
    }

    /// M4: a library file saved while the dialog is open is searchable at once.
    #[gpui_kit::test]
    fn a_file_saved_while_open_shows_without_reopening(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| OpenSources::default(), |_| {});
        type_query(&dialog, &mut cx, "weekly");
        assert!(labels(&dialog, &mut cx).is_empty());
        let request = SaveFileRequest {
            id: None,
            connection_id: "c1".into(),
            folder_id: None,
            name: "weekly report".into(),
            database: "main".into(),
            catalog: None,
            schema: None,
            sql: "select 1".into(),
        };
        let task = cx.update(|_, cx| {
            workspace.update(cx, |w, cx| w.saved_sql().update(cx, |store, cx| store.save_file(request, cx)))
        });
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        cx.update(|_, cx| {
            cx.spawn(async move |_| *out.borrow_mut() = Some(task.await)).detach();
        });
        crate::query::query_surface::tests::wait_until(&mut cx, |_| slot.borrow().is_some());
        cx.run_until_parked();
        assert_eq!(labels(&dialog, &mut cx), ["weekly report"], "no reopen needed");
    }

    /// M5: another flow closes the newest dialog layer (no `on_close`): the next Mod+P opens Quick Open
    /// again.
    #[gpui_kit::test]
    fn a_layer_closed_by_another_flow_does_not_block_the_next_open(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (_workspace, dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| plain(three()), |_| {});
        assert!(cx.debug_bounds("quick-open").is_some());
        cx.update(|window, cx| window.close_dialog(cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("quick-open").is_none(), "the layer is gone");
        cx.dispatch_action(QuickOpen);
        cx.run_until_parked();
        assert!(cx.update(|_, cx| dialog.read(cx).is_open()));
        assert!(cx.debug_bounds("quick-open").is_some(), "Mod+P opened it again");
    }

    /// M6: a pick whose row never appears does not leave a wait behind.
    #[gpui_kit::test]
    fn a_located_row_that_never_comes_leaves_no_wait(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (workspace, _dialog, mut cx) = open_with(
            cx,
            &dir,
            &fake,
            |_, _| OpenSources::default(),
            |services| {
                let rt = services::runtime().unwrap();
                rt.block_on(services.connections().save_all(&[config("pg", "Postgres", "postgres")])).unwrap();
            },
        );
        cx.update(|_, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.sidebar_tree().update(cx, |tree, _| tree.mark_connected_for_test("pg"))
            })
        });
        let mut database =
            crate::sidebar::node::TreeNode::new("pg:ghost", "ghost", crate::sidebar::node::NodeType::Database);
        database.database = Some("ghost".into());
        database.connection_id = Some("pg".into());
        let ghost = tree_items(&[conn("pg", "Postgres")], &[database])
            .into_iter()
            .find(|item| item.kind == ItemKind::Database)
            .expect("the database item");
        cx.update(|window, cx| workspace.update(cx, |w, cx| w.quick_open_picked(ghost, window, cx)));
        // The locate run loads the connection's databases (a refused local connect here); the wait
        // goes when that run has nothing in flight and the row did not come.
        crate::query::query_surface::tests::wait_until(&mut cx, |cx| {
            cx.update(|_, cx| workspace.read(cx).quick_open.expand.is_none())
        });
    }

    /// M12: in a window narrower than the card the card shrinks to `100% - 2rem`.
    #[gpui_kit::test]
    fn the_card_fits_a_narrow_window(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let fake = Rc::new(Fake::default());
        let (_workspace, _dialog, mut cx) = open_with(cx, &dir, &fake, |_, _| plain(three()), |_| {});
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(600.), gpui_kit::px(700.)));
        cx.run_until_parked();
        let card = cx.debug_bounds("quick-open").expect("the card");
        assert!(card.left() >= gpui_kit::px(0.) && card.right() <= gpui_kit::px(600.), "{card:?} in a 600 px window");
    }
}
