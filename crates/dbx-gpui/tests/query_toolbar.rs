//! The editor toolbar inside a real workspace (P2.4 Task 5): Set / Clear default database saves the
//! connection without touching its secrets. Temp services, in-memory secret store; no network.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::executor::QueryTarget;
use dbx_gpui::secrets::connection_account;
use dbx_gpui::services::{self, Services};
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::workspace::Workspace;
use gpui_kit::{px, size, AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::json;

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn wait_until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    for _ in 0..800 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out");
}

fn secret_rows(services: &Services) -> i64 {
    let db = rusqlite::Connection::open_with_flags(&services.paths.db_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("open storage");
    db.query_row("SELECT COUNT(*) FROM connection_secrets", [], |row| row.get(0)).expect("count")
}

#[gpui_kit::test]
fn clear_database_and_set_default_keep_secrets(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let config: ConnectionConfig = serde_json::from_value(json!({
        "id": "c1", "name": "Pg", "db_type": "postgres", "host": "127.0.0.1", "port": 1, "username": "u",
        "password": "s3cret", "save_password": true, "database": "first",
    }))
    .expect("config");
    block(services.connections().upsert(config)).expect("save connection");
    let account = connection_account("c1", dbx_core::connection_secrets::MAIN_PASSWORD_KEY);
    let password_before = services.secrets().lock().unwrap().load(&account).expect("load secret");
    assert_eq!(password_before.as_deref(), Some("s3cret"));
    let rows_before = secret_rows(&services);

    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let editor_settings = EditorSettingsView::load(&services.storage, rt);
    let kept = services.clone();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services);
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
    });
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        *out.borrow_mut() = Some(workspace.clone());
        gpui_kit::component::Root::new(workspace, window, cx)
    });
    let workspace: Entity<Workspace> = slot.borrow_mut().take().expect("workspace");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1400.), px(800.)));
    wait_until(&mut cx, |cx| cx.update(|_, cx| workspace.read(cx).connections_loaded()));

    // A query tab on database `second` (not the default).
    let target = QueryTarget { connection_id: "c1".into(), database: "second".into(), schema: None, catalog: None };
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_query_tab(target, None, None, window, cx);
        })
    });
    cx.run_until_parked();

    let default_database = |services: &Services| -> Option<String> {
        block(services.connections().get("c1")).expect("get").and_then(|config| config.database)
    };
    assert_eq!(default_database(&kept).as_deref(), Some("first"));

    // Set default: the saved database becomes `second`, the password stays.
    let button = cx.debug_bounds("toolbar-default-database").expect("Set default database button");
    cx.simulate_click(button.center(), Modifiers::none());
    wait_until(&mut cx, |_| default_database(&kept).as_deref() == Some("second"));
    assert_eq!(kept.secrets().lock().unwrap().load(&account).expect("load").as_deref(), Some("s3cret"));
    assert_eq!(secret_rows(&kept), rows_before, "no secret row appeared");
    assert_eq!(rows_before, 0, "secrets live in the store, not in the table");

    // The button now clears it (it reads "Default"): the database goes away, the password stays.
    cx.run_until_parked();
    let button = cx.debug_bounds("toolbar-default-database").expect("Default button");
    cx.simulate_click(button.center(), Modifiers::none());
    wait_until(&mut cx, |_| default_database(&kept).is_none());
    assert_eq!(kept.secrets().lock().unwrap().load(&account).expect("load").as_deref(), Some("s3cret"));
    assert_eq!(secret_rows(&kept), 0);
}
