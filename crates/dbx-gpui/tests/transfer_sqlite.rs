//! P3.9 Task 7: a SQLite to SQLite transfer through `AppTransferBackend` and the runner
//! (`data_transfer::runner::start_data_transfer_task`): the tracker task reaches Done and the target has
//! the rows. Temp data dirs and temp SQLite files only; never the owner's data or the Keychain.
//!
//! The runner is driven on a GPUI test context; the transfer itself runs on `services::runtime()`, so the
//! test waits with a bounded loop (`run_until_parked` does not wait for tokio).

use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dbx_app::transfer::TransferRequest;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use dbx_gpui::data_transfer::backend::{AppTransferBackend, TransferBackend};
use dbx_gpui::data_transfer::runner::start_data_transfer_task;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::query::executor::Executor;
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services::{self, Services};
use dbx_gpui::tasks::model::{TaskKind, TaskStatus, TransferBegin};
use futures::future::BoxFuture;
use gpui_kit::TestAppContext;
use rusqlite::Connection;
use serde_json::json;

struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

fn block<T>(future: impl std::future::Future<Output = T>) -> T {
    services::runtime().expect("runtime").block_on(future)
}

fn sqlite_config(id: &str, file: &std::path::Path) -> dbx_core::models::connection::ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": format!("Conn {id}"), "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("sqlite config")
}

fn request(id: &str) -> TransferRequest {
    serde_json::from_value(json!({
        "transferId": id,
        "sourceConnectionId": "src", "sourceDatabase": "main", "sourceSchema": "main", "sourceCatalog": null,
        "targetConnectionId": "dst", "targetDatabase": "main", "targetSchema": "main", "targetCatalog": null,
        "tables": ["users"], "createTable": true, "content": "structureAndData", "mode": "append",
        "batchSize": 500,
    }))
    .expect("request")
}

/// `users(id, name)` with 3 rows in `src.db`; `dst.db` empty. Both saved and connected.
fn setup(dir: &std::path::Path) -> Services {
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.join("data")), store).expect("services");
    let (src, dst) = (dir.join("src.db"), dir.join("dst.db"));
    Connection::open(&src)
        .unwrap()
        .execute_batch("CREATE TABLE users(id integer primary key, name text); INSERT INTO users VALUES (1,'Ada'),(2,'Bo'),(3,'Cy');")
        .unwrap();
    std::fs::File::create(&dst).expect("create the target file");
    for (id, file) in [("src", &src), ("dst", &dst)] {
        block(services.connections().upsert(sqlite_config(id, file))).expect("save connection");
    }
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    for id in ["src", "dst"] {
        block(executor.ensure_connected(id)).expect("connect");
    }
    services
}

#[gpui_kit::test]
fn sqlite_to_sqlite_runner_reaches_done_and_target_has_rows(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = setup(dir.path());
    let executor = Executor::from_services(&services, Arc::new(NoPrompt));
    let backend: Rc<dyn TransferBackend> = Rc::new(AppTransferBackend::new(services.clone(), executor));
    cx.update(|cx| {
        cx.set_global(I18n::new(Locale::En));
        dbx_gpui::tasks::install(cx);
    });

    let begin = cx.update(|cx| start_data_transfer_task(request("t1"), "main \u{2192} main".into(), backend, None, cx));
    assert_eq!(begin, TransferBegin::Start);

    let mut status = None;
    for _ in 0..1500 {
        cx.run_until_parked();
        status = cx.update(|cx| {
            let tracker = dbx_gpui::tasks::tracker(cx).expect("installed");
            let task = tracker.read(cx).model.task("t1").cloned();
            task.filter(|task| task.status.is_finished()).map(|task| (task.status, task.kind, task.error_message))
        });
        if status.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (status, kind, error) = status.expect("the transfer finished in time");
    assert_eq!((status, kind), (TaskStatus::Done, TaskKind::DataTransfer), "error: {error:?}");

    let count: i64 = Connection::open(dir.path().join("dst.db"))
        .unwrap()
        .query_row("SELECT count(*) FROM users", [], |row| row.get(0))
        .expect("the target has the table");
    assert_eq!(count, 3, "all three rows arrived");
    let names: Vec<String> = Connection::open(dir.path().join("dst.db"))
        .unwrap()
        .prepare("SELECT name FROM users ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(names, ["Ada", "Bo", "Cy"]);
}
