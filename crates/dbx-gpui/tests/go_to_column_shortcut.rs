//! The `goToColumn` key at app level (`App.vue:3080-3087` -> `ContentArea.openGoToColumn`): a data
//! tab opens its Go to column popover whatever has the focus, the grid or a sibling input such as
//! the WHERE input. Temp services and a SQLite file.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use dbx_gpui::table_data::open_policy::OpenMode;
use dbx_gpui::workspace::Workspace;
use gpui_kit::{px, size, AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};
use rusqlite::Connection;
use serde_json::json;

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn sqlite(id: &str, file: &Path) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": "Conn", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("sqlite config")
}

fn wait_until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    for _ in 0..2_000 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out");
}

fn harness(cx: &mut TestAppContext, dir: &tempfile::TempDir) -> (Entity<Workspace>, VisualTestContext) {
    cx.executor().allow_parking();
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let file = dir.path().join("c1.db");
    Connection::open(&file)
        .unwrap()
        .execute_batch("CREATE TABLE users(id integer primary key, name text); INSERT INTO users VALUES (1, 'a');")
        .unwrap();
    block(services.connections().upsert(sqlite("c1", &file))).expect("save connection");
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let mut editor_settings = EditorSettingsView::load(&services.storage, rt);
    editor_settings.set_raw("shortcuts", json!({ "goToColumn": "Mod+Alt+G" }));
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services);
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
        dbx_gpui::query::guards::ReadOnlyUnlocks::install(cx);
        dbx_gpui::workspace::shortcuts::init(cx);
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        *out.borrow_mut() = Some(workspace.clone());
        gpui_kit::component::Root::new(workspace, window, cx)
    });
    let workspace = slot.borrow_mut().take().expect("workspace");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    wait_until(&mut cx, |cx| cx.update(|_, cx| workspace.read(cx).connections_loaded()));
    let mut node = TreeNode::new("c1:main:__tables:users", "users", NodeType::Table);
    node.connection_id = Some("c1".into());
    node.database = Some("main".into());
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.open_table_data(node, OpenMode::NewTab, window, cx))
    });
    wait_until(&mut cx, |cx| {
        cx.update(|window, cx| {
            let Some(surface) = workspace.read(cx).active_data_surface(cx) else { return false };
            surface.update(cx, |s, cx| s.ensure_grid(window, cx));
            let s = surface.read(cx);
            s.grid().is_some_and(|grid| !grid.read(cx).result().columns.is_empty()) && !s.is_loading()
        })
    });
    cx.update(|window, _| window.activate_window());
    (workspace, cx)
}

fn grid_of(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<dbx_gpui::grid::DataGrid> {
    cx.update(|_, cx| {
        workspace.read(cx).active_data_surface(cx).and_then(|s| s.read(cx).grid().cloned()).expect("the grid")
    })
}

#[gpui_kit::test]
fn the_key_opens_go_to_column_from_the_grid_and_from_a_sibling_input(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = harness(cx, &dir);
    let grid = grid_of(&workspace, &mut cx);
    assert!(cx.debug_bounds("grid-goto-popover").is_none());

    // The grid has the focus.
    cx.update(|window, cx| {
        let focus = grid.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-alt-g");
    cx.run_until_parked();
    assert!(cx.debug_bounds("grid-goto-popover").is_some(), "the grid's own focus");

    // The popover closes; the focus moves to the WHERE input, a sibling of the grid.
    cx.update(|window, cx| grid.update(cx, |grid, cx| grid.go_to_column_key("escape", window, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("grid-goto-popover").is_none());
    cx.update(|window, cx| {
        let input = grid.read(cx).where_input_state().clone();
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("cmd-alt-g");
    cx.run_until_parked();
    assert!(cx.debug_bounds("grid-goto-popover").is_some(), "the WHERE input has the focus");
}
