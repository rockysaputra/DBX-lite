//! A scripted [`TransferBackend`] for the runner, submission and saved-task tests: the previews and the
//! start answer are set by the test, and the progress senders are kept so the test pushes events and
//! decides when the channel closes.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use dbx_app::transfer::{TransferOwnershipPreview, TransferProgress, TransferRequest, TransferStatus};
use dbx_core::db::{CatalogInfo, TableInfo};
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::transfer::{
    TransferContent, TransferMode, TransferObjectKind, TransferOwnershipPolicy, TransferTableNameCase,
};
use futures::channel::{mpsc, oneshot};
use futures::future::LocalBoxFuture;
use futures::FutureExt as _;
use serde_json::{json, Value};

use super::backend::TransferBackend;
use super::library::{TransferTask, TransferTaskConfig};
use super::library_store::{LibraryOp, LibraryOutcome, LibraryStorage, TransferTaskStore};
use super::model::TransferSide;

pub type PreviewAnswer = Result<TransferOwnershipPreview, String>;

/// One queued answer of `preview_ownership`.
pub enum Preview {
    Ready(PreviewAnswer),
    /// The preview waits for the test.
    Held(oneshot::Receiver<PreviewAnswer>),
}

#[derive(Default)]
pub struct ScriptedBackend {
    /// Every `preview_ownership` request, in order.
    pub previews: RefCell<Vec<TransferRequest>>,
    /// The answers of `preview_ownership`; an empty queue answers "nothing missing, no rebuild plan".
    pub preview_answers: RefCell<VecDeque<Preview>>,
    /// Every `start` request, in order.
    pub starts: RefCell<Vec<TransferRequest>>,
    /// The answer of `start`; `Ok` when unset.
    pub start_answer: RefCell<Option<Result<(), String>>>,
    /// The progress senders `start` was given: events pushed here reach the runner, and dropping them
    /// closes the channel.
    pub senders: RefCell<Vec<mpsc::UnboundedSender<TransferProgress>>>,
    /// Events `start` sends before it answers.
    pub immediate_events: RefCell<Vec<TransferProgress>>,
    /// `ensure_connected` calls (the dialog's loaders), by connection id.
    pub connects: RefCell<Vec<String>>,
    /// The raw namespace names of a connection (`namespace_options`).
    pub databases: RefCell<HashMap<String, Vec<String>>>,
    /// `namespace_options` of this connection waits for the test's answer.
    pub database_gates: RefCell<HashMap<String, oneshot::Receiver<Result<Vec<String>, String>>>>,
    /// `schemas(connection, database)`.
    pub schemas: RefCell<HashMap<(String, String), Vec<String>>>,
    /// `tables(connection, database, schema)`: the table names.
    pub tables: RefCell<HashMap<(String, String, String), Vec<String>>>,
}

impl ScriptedBackend {
    pub fn set_databases(&self, id: &str, names: &[&str]) {
        self.databases.borrow_mut().insert(id.into(), names.iter().map(|name| name.to_string()).collect());
    }

    pub fn set_schemas(&self, id: &str, database: &str, names: &[&str]) {
        self.schemas
            .borrow_mut()
            .insert((id.into(), database.into()), names.iter().map(|name| name.to_string()).collect());
    }

    pub fn set_tables(&self, id: &str, database: &str, schema: &str, names: &[&str]) {
        self.tables
            .borrow_mut()
            .insert((id.into(), database.into(), schema.into()), names.iter().map(|name| name.to_string()).collect());
    }

    /// The next `namespace_options` of `id` waits for the returned sender.
    pub fn hold_databases(&self, id: &str) -> oneshot::Sender<Result<Vec<String>, String>> {
        let (sender, receiver) = oneshot::channel();
        self.database_gates.borrow_mut().insert(id.into(), receiver);
        sender
    }

    pub fn preview_count(&self) -> usize {
        self.previews.borrow().len()
    }

    pub fn start_count(&self) -> usize {
        self.starts.borrow().len()
    }

    pub fn answer_preview(&self, answer: PreviewAnswer) {
        self.preview_answers.borrow_mut().push_back(Preview::Ready(answer));
    }

    pub fn hold_preview(&self) -> oneshot::Sender<PreviewAnswer> {
        let (sender, receiver) = oneshot::channel();
        self.preview_answers.borrow_mut().push_back(Preview::Held(receiver));
        sender
    }

    /// Sends `event` to the run of the latest `start`.
    pub fn push(&self, event: TransferProgress) {
        if let Some(sender) = self.senders.borrow().last() {
            let _ = sender.unbounded_send(event);
        }
    }

    /// Closes the progress channel of every run (the run "ended").
    pub fn close(&self) {
        self.senders.borrow_mut().clear();
    }
}

pub fn no_owners() -> TransferOwnershipPreview {
    TransferOwnershipPreview { missing_owners: Vec::new(), target_owner: String::new(), rebuild: None }
}

pub fn progress(id: &str, status: TransferStatus, terminal: bool) -> TransferProgress {
    TransferProgress {
        transfer_id: id.to_string(),
        table: String::new(),
        table_index: 0,
        total_tables: 1,
        rows_transferred: 0,
        total_rows: None,
        status,
        error: None,
        terminal,
    }
}

/// A request to `warehouse.public` from `src`, one table per name, append, structure and data.
pub fn request(id: &str, tables: &[&str]) -> TransferRequest {
    TransferRequest {
        transfer_id: id.to_string(),
        source_connection_id: "src".into(),
        source_database: "shop".into(),
        source_schema: "public".into(),
        source_catalog: None,
        target_connection_id: "dst".into(),
        target_database: "warehouse".into(),
        target_schema: "public".into(),
        target_catalog: None,
        tables: tables.iter().map(|table| table.to_string()).collect(),
        create_table: true,
        content: TransferContent::StructureAndData,
        objects: Vec::new(),
        mode: TransferMode::Append,
        target_table_name_case: TransferTableNameCase::Preserve,
        quote_target_column_names: true,
        ownership_policy: TransferOwnershipPolicy::Preserve,
        batch_size: 1000,
        drop_target_before_create: false,
        drop_target_confirmed: false,
    }
}

pub fn conn(id: &str, db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": id, "db_type": db_type, "host": "db.example.com", "port": 1,
        "username": "u", "password": "",
    }))
    .expect("config")
}

pub fn conn_with(id: &str, db_type: &str, extra: serde_json::Value) -> ConnectionConfig {
    let mut value = json!({
        "id": id, "name": id, "db_type": db_type, "host": "db.example.com", "port": 1,
        "username": "u", "password": "",
    });
    if let (Some(base), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
        for (key, entry) in extra {
            base.insert(key.clone(), entry.clone());
        }
    }
    serde_json::from_value(value).expect("config")
}

/// A form side that is fully chosen (connection, database and schema).
pub fn side(id: &str, db_type: &str, database: &str, schema: &str) -> TransferSide {
    TransferSide {
        connection_id: id.into(),
        db_type: Some(db_type.into()),
        transfer_type: Some(db_type.into()),
        database: super::model::encode_transfer_database_option(Some(db_type), database),
        databases: vec![super::model::encode_transfer_database_option(Some(db_type), database)],
        schema: schema.into(),
        ..TransferSide::default()
    }
}

impl TransferBackend for ScriptedBackend {
    fn ensure_connected(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<(), String>> {
        self.connects.borrow_mut().push(config.id);
        futures::future::ready(Ok(())).boxed_local()
    }

    fn catalogs(&self, _: String) -> LocalBoxFuture<'static, Result<Vec<CatalogInfo>, String>> {
        futures::future::ready(Ok(Vec::new())).boxed_local()
    }

    fn namespace_options(&self, config: ConnectionConfig) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        if let Some(gate) = self.database_gates.borrow_mut().remove(&config.id) {
            return gate.map(|answer| answer.unwrap_or_else(|_| Err("dropped".into()))).boxed_local();
        }
        let names = self.databases.borrow().get(&config.id).cloned().unwrap_or_default();
        futures::future::ready(Ok(names)).boxed_local()
    }

    fn catalog_namespace_options(
        &self,
        _: ConnectionConfig,
        _: String,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        futures::future::ready(Ok(Vec::new())).boxed_local()
    }

    fn schemas(&self, id: String, database: String) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        let names = self.schemas.borrow().get(&(id, database)).cloned().unwrap_or_default();
        futures::future::ready(Ok(names)).boxed_local()
    }

    fn tables(
        &self,
        id: String,
        database: String,
        schema: String,
        _: Option<String>,
    ) -> LocalBoxFuture<'static, Result<Vec<TableInfo>, String>> {
        let tables = self
            .tables
            .borrow()
            .get(&(id, database, schema))
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|name| TableInfo {
                name,
                table_type: "TABLE".into(),
                comment: None,
                parent_schema: None,
                parent_name: None,
            })
            .collect();
        futures::future::ready(Ok(tables)).boxed_local()
    }

    fn objects(
        &self,
        _: String,
        _: String,
        _: String,
        _: TransferObjectKind,
        _: Option<String>,
    ) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        futures::future::ready(Ok(Vec::new())).boxed_local()
    }

    fn mongo_collections(&self, _: String, _: String) -> LocalBoxFuture<'static, Result<Vec<String>, String>> {
        futures::future::ready(Ok(Vec::new())).boxed_local()
    }

    fn preview_ownership(&self, request: TransferRequest) -> LocalBoxFuture<'static, PreviewAnswer> {
        self.previews.borrow_mut().push(request);
        match self.preview_answers.borrow_mut().pop_front() {
            Some(Preview::Ready(answer)) => futures::future::ready(answer).boxed_local(),
            Some(Preview::Held(receiver)) => {
                receiver.map(|answer| answer.unwrap_or_else(|_| Err("dropped".into()))).boxed_local()
            }
            None => futures::future::ready(Ok(no_owners())).boxed_local(),
        }
    }

    fn start(
        &self,
        request: TransferRequest,
        progress: mpsc::UnboundedSender<TransferProgress>,
    ) -> LocalBoxFuture<'static, Result<(), String>> {
        self.starts.borrow_mut().push(request);
        let answer = self.start_answer.borrow().clone().unwrap_or(Ok(()));
        if answer.is_ok() {
            for event in self.immediate_events.borrow().iter() {
                let _ = progress.unbounded_send(event.clone());
            }
            self.senders.borrow_mut().push(progress);
        }
        futures::future::ready(answer).boxed_local()
    }
}

/// An in-memory saved-task library.
#[derive(Clone, Default)]
pub struct MemoryStorage(pub Rc<RefCell<Option<Value>>>);

impl LibraryStorage for MemoryStorage {
    fn load(&self) -> LocalBoxFuture<'static, Result<Option<Value>, String>> {
        futures::future::ready(Ok(self.0.borrow().clone())).boxed_local()
    }

    fn save(&self, library: Value) -> LocalBoxFuture<'static, Result<(), String>> {
        *self.0.borrow_mut() = Some(library);
        futures::future::ready(Ok(())).boxed_local()
    }
}

/// A saved config from `src.shop.public` to `dst.warehouse.public` selecting `tables`.
pub fn task_config(tables: &[&str]) -> TransferTaskConfig {
    TransferTaskConfig {
        source_connection_id: "src".into(),
        source_catalog: None,
        source_database: "shop".into(),
        source_schema: Some("public".into()),
        target_connection_id: "dst".into(),
        target_catalog: None,
        target_database: "warehouse".into(),
        target_schema: Some("public".into()),
        objects: super::library::TaskObjects(if tables.is_empty() {
            Vec::new()
        } else {
            vec![(TransferObjectKind::Table, tables.iter().map(|table| table.to_string()).collect())]
        }),
        content: TransferContent::StructureAndData,
        mode: TransferMode::Append,
        target_table_name_case: TransferTableNameCase::Preserve,
        quote_target_column_names: true,
        batch_size: 1000,
        drop_target_before_create: false,
        drop_target_confirmed: false,
        raw: Default::default(),
    }
}

/// Installs the store over a fresh [`MemoryStorage`] and returns it.
pub fn install_store(cx: &mut gpui_kit::App) -> gpui_kit::Entity<TransferTaskStore> {
    TransferTaskStore::install(Rc::new(MemoryStorage::default()), cx);
    cx.global::<super::library_store::TransferTasks>().0.clone()
}

/// Runs one mutation to its end on the test's foreground executor.
pub fn mutate(
    cx: &mut gpui_kit::VisualTestContext,
    store: &gpui_kit::Entity<TransferTaskStore>,
    op: LibraryOp,
) -> LibraryOutcome {
    let task = cx.update(|_, cx| store.update(cx, |store, cx| store.mutate(op, cx)));
    let outcome = std::rc::Rc::new(RefCell::new(None));
    let sink = outcome.clone();
    cx.update(|_, cx| cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach());
    cx.run_until_parked();
    let result = outcome.borrow_mut().take().expect("the mutation finished");
    result.expect("the mutation succeeded")
}

/// Saves a task named `name` in `folder` and returns it.
pub fn seed_task(
    cx: &mut gpui_kit::VisualTestContext,
    store: &gpui_kit::Entity<TransferTaskStore>,
    name: &str,
    folder: Option<&str>,
    config: TransferTaskConfig,
) -> TransferTask {
    let input = super::library::SaveTaskInput {
        id: None,
        folder_id: Some(folder.map(str::to_string)),
        name: name.into(),
        config,
    };
    match mutate(cx, store, LibraryOp::SaveTask(input)) {
        LibraryOutcome::Task(task) => task,
        other => panic!("expected a task, got {other:?}"),
    }
}
