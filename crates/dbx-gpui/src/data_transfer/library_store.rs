//! The saved transfer-task store entity: `stores/transferTaskStore.ts` (`TTS:144-200`) over `Storage`.
//!
//! Loading and saving go through [`LibraryStorage`]; the app's [`AppLibraryStorage`] runs them on
//! `services::runtime()`, never on the UI thread. The entity holds no lock across an await: a mutation
//! reads and writes the library inside short `update` calls and awaits the save outside them.
//!
//! - **One load in flight.** [`TransferTaskStore::init_from_storage`] joins a load already running.
//!   A failed load keeps the library empty and unloaded, so the next call retries (`TTS:144-163`).
//! - **Serial mutations.** [`TransferTaskStore::mutate`] queues behind every earlier mutation, ensures
//!   the load, applies the operation, persists the whole library and rolls back when the save fails
//!   (`TTS:165-200`). A failed mutation never blocks the next one.
//! - **Detached work.** A mutation and a load run to completion even when the returned task is dropped,
//!   so the queue can never wait on a cancelled link.
//!
//! The library carries connection ids and object names only. Nothing is logged here.

use std::rc::Rc;

use futures::channel::oneshot;
use futures::future::{LocalBoxFuture, Shared};
use futures::FutureExt as _;
use gpui_kit::{App, AppContext as _, AsyncApp, Context, Entity, Global, Task};
use serde_json::Value;

use super::library::{
    library_to_json, normalize_library, DropPosition, LibraryError, SaveTaskInput, Stamp, TransferTask,
    TransferTaskFolder, TransferTaskLibrary,
};
use crate::panels::history::time::iso_from_ms;
use crate::services::{self, Services};
use crate::sidebar::cache::now_ms;

/// The persistence the store needs (`api.loadTransferTaskLibrary` / `saveTransferTaskLibrary`).
pub trait LibraryStorage: 'static {
    fn load(&self) -> LocalBoxFuture<'static, Result<Option<Value>, String>>;
    fn save(&self, library: Value) -> LocalBoxFuture<'static, Result<(), String>>;
}

/// `storage.{load,save}_transfer_task_library` on the runtime (`T:app_settings.rs:252-262`).
pub struct AppLibraryStorage(pub Services);

/// `runtime.spawn(future)` awaited from the GPUI side; the work survives a dropped awaiting future.
fn on_runtime<T: Send + 'static>(
    future: impl std::future::Future<Output = Result<T, String>> + Send + 'static,
) -> LocalBoxFuture<'static, Result<T, String>> {
    let spawned = services::runtime().map(|runtime| runtime.spawn(future));
    async move {
        match spawned {
            Ok(handle) => handle.await.map_err(|error| format!("dbx-core task failed: {error}"))?,
            Err(error) => Err(error),
        }
    }
    .boxed_local()
}

impl LibraryStorage for AppLibraryStorage {
    fn load(&self) -> LocalBoxFuture<'static, Result<Option<Value>, String>> {
        let storage = self.0.storage.clone();
        on_runtime(async move { storage.load_transfer_task_library().await })
    }

    fn save(&self, library: Value) -> LocalBoxFuture<'static, Result<(), String>> {
        let storage = self.0.storage.clone();
        on_runtime(async move { storage.save_transfer_task_library(&library).await })
    }
}

/// One public mutation of the store (`TTS:172-424`).
pub enum LibraryOp {
    CreateFolder { name: String, parent: Option<String> },
    RenameFolder { id: String, name: String },
    DeleteFolder(String),
    SaveTask(SaveTaskInput),
    RenameTask { id: String, name: String },
    DuplicateTask(String),
    DeleteTask(String),
    MoveTask { task: String, folder: Option<String> },
    MoveFolder { folder: String, parent: Option<String> },
    ReorderFolders { dragged: String, target: String, pos: DropPosition },
    ReorderTasks { dragged: String, target: String, pos: DropPosition },
}

#[derive(Clone, Debug, PartialEq)]
pub enum LibraryOutcome {
    /// Nothing to return (or Vue's early return: nothing was persisted).
    None,
    Folder(TransferTaskFolder),
    Task(TransferTask),
}

type Joined = Shared<oneshot::Receiver<()>>;

pub struct TransferTaskStore {
    library: TransferTaskLibrary,
    loaded: bool,
    /// Why the last load failed; reported to a mutation that finds the store unloaded.
    init_error: Option<LibraryError>,
    storage: Rc<dyn LibraryStorage>,
    /// The load in flight (`initPromise`).
    loading: Option<Joined>,
    /// The last queued mutation (`mutationQueue`).
    queue_tail: Option<Joined>,
}

/// The app-wide store, set by [`TransferTaskStore::install`].
pub struct TransferTasks(pub Entity<TransferTaskStore>);

impl Global for TransferTasks {}

/// One operation applied to `library`: the next library and its outcome, `None` for a no-op.
fn apply(
    library: &TransferTaskLibrary,
    op: LibraryOp,
    s: &Stamp,
) -> Result<Option<(TransferTaskLibrary, LibraryOutcome)>, LibraryError> {
    use LibraryOutcome as Out;
    Ok(match op {
        LibraryOp::CreateFolder { name, parent } => {
            let (next, folder) = library.create_folder(&name, parent.as_deref(), s)?;
            Some((next, Out::Folder(folder)))
        }
        LibraryOp::RenameFolder { id, name } => library.rename_folder(&id, &name, s)?.map(|next| (next, Out::None)),
        LibraryOp::DeleteFolder(id) => Some((library.delete_folder(&id), Out::None)),
        LibraryOp::SaveTask(input) => {
            let (next, task) = library.save_task(input, s)?;
            Some((next, Out::Task(task)))
        }
        LibraryOp::RenameTask { id, name } => library.rename_task(&id, &name, s)?.map(|next| (next, Out::None)),
        LibraryOp::DuplicateTask(id) => library.duplicate_task(&id, s).map(|(next, task)| (next, Out::Task(task))),
        LibraryOp::DeleteTask(id) => Some((library.delete_task(&id), Out::None)),
        LibraryOp::MoveTask { task, folder } => {
            library.move_task_to_folder(&task, folder.as_deref(), s).map(|next| (next, Out::None))
        }
        LibraryOp::MoveFolder { folder, parent } => {
            library.move_folder_to_folder(&folder, parent.as_deref(), s).map(|next| (next, Out::None))
        }
        LibraryOp::ReorderFolders { dragged, target, pos } => {
            library.reorder_folders(&dragged, &target, pos, s).map(|next| (next, Out::None))
        }
        LibraryOp::ReorderTasks { dragged, target, pos } => {
            library.reorder_tasks(&dragged, &target, pos, s).map(|next| (next, Out::None))
        }
    })
}

impl TransferTaskStore {
    pub fn new(storage: Rc<dyn LibraryStorage>) -> Self {
        Self {
            library: TransferTaskLibrary::default(),
            loaded: false,
            init_error: None,
            storage,
            loading: None,
            queue_tail: None,
        }
    }

    /// Creates the store over `storage` and registers it as the [`TransferTasks`] global.
    pub fn install(storage: Rc<dyn LibraryStorage>, cx: &mut App) {
        let store = cx.new(|_| Self::new(storage));
        cx.set_global(TransferTasks(store));
    }

    pub fn library(&self) -> &TransferTaskLibrary {
        &self.library
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    /// `initFromStorage` (TTS:144-163): loads once; a call during a load joins it. A load that fails
    /// (backend error or an unreadable library) leaves the store empty and unloaded for a later retry.
    pub fn init_from_storage(&mut self, cx: &mut Context<Self>) -> Task<()> {
        if self.loaded {
            return Task::ready(());
        }
        if let Some(joined) = self.loading.clone() {
            return cx.spawn(async move |_, _| {
                let _ = joined.await;
            });
        }
        let (done, receiver) = oneshot::channel();
        let joined = receiver.shared();
        self.loading = Some(joined.clone());
        let load = self.storage.load();
        cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = None;
                let parsed = result
                    .map_err(LibraryError::Persist)
                    .and_then(|raw| normalize_library(raw.as_ref(), &iso_from_ms(now_ms())));
                match parsed {
                    Ok(library) => {
                        this.library = library;
                        this.loaded = true;
                        this.init_error = None;
                    }
                    Err(error) => this.init_error = Some(error),
                }
                cx.notify();
            });
            let _ = done.send(());
        })
        .detach();
        cx.spawn(async move |_, _| {
            let _ = joined.await;
        })
    }

    /// `queueMutation` + the operation (TTS:165-200): runs after every earlier mutation, ensures the
    /// load, applies `op`, persists the whole library and restores the previous one when the save fails.
    pub fn mutate(&mut self, op: LibraryOp, cx: &mut Context<Self>) -> Task<Result<LibraryOutcome, LibraryError>> {
        let previous = self.queue_tail.take();
        let (finished, receiver) = oneshot::channel();
        self.queue_tail = Some(receiver.shared());
        let (result_tx, result_rx) = oneshot::channel();
        cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            let outcome = Self::run(&this, cx, op).await;
            let _ = result_tx.send(outcome);
            let _ = finished.send(());
        })
        .detach();
        cx.spawn(async move |_, _| {
            result_rx.await.unwrap_or_else(|_| Err(LibraryError::Persist("the transfer task store was dropped".into())))
        })
    }

    async fn run(
        this: &gpui_kit::WeakEntity<Self>,
        cx: &mut AsyncApp,
        op: LibraryOp,
    ) -> Result<LibraryOutcome, LibraryError> {
        let gone = |_| LibraryError::Persist("the transfer task store was dropped".into());
        let init = this.update(cx, |this, cx| this.init_from_storage(cx)).map_err(gone)?;
        init.await;
        let applied = this
            .update(cx, |this, cx| {
                if !this.loaded {
                    return Err(this
                        .init_error
                        .clone()
                        .unwrap_or_else(|| LibraryError::Persist("Failed to load transfer task library".into())));
                }
                let now = iso_from_ms(now_ms());
                let new_id = || uuid::Uuid::new_v4().to_string();
                let stamp = Stamp { now: &now, new_id: &new_id };
                let Some((next, outcome)) = apply(&this.library, op, &stamp)? else {
                    return Ok(None);
                };
                let previous = std::mem::replace(&mut this.library, next);
                let save = this.storage.save(library_to_json(&this.library));
                cx.notify();
                Ok(Some((previous, save, outcome)))
            })
            .map_err(gone)??;
        let Some((previous, save, outcome)) = applied else {
            return Ok(LibraryOutcome::None);
        };
        match save.await {
            Ok(()) => Ok(outcome),
            Err(error) => {
                let _ = this.update(cx, |this, cx| {
                    this.library = previous;
                    cx.notify();
                });
                Err(LibraryError::Persist(error))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use gpui_kit::TestAppContext;
    use serde_json::json;

    use super::*;

    type LoadAnswer = Result<Option<Value>, String>;

    #[derive(Default)]
    struct FakeState {
        stored: Option<Value>,
        load_gates: VecDeque<oneshot::Receiver<LoadAnswer>>,
        load_calls: usize,
        saves: Vec<Value>,
        save_gates: VecDeque<oneshot::Receiver<Result<(), String>>>,
    }

    struct Fake(Rc<RefCell<FakeState>>);

    impl LibraryStorage for Fake {
        fn load(&self) -> LocalBoxFuture<'static, LoadAnswer> {
            let mut state = self.0.borrow_mut();
            state.load_calls += 1;
            let gate = state.load_gates.pop_front();
            let stored = state.stored.clone();
            async move {
                match gate {
                    Some(gate) => gate.await.unwrap_or_else(|_| Err("load gate dropped".into())),
                    None => Ok(stored),
                }
            }
            .boxed_local()
        }

        fn save(&self, library: Value) -> LocalBoxFuture<'static, Result<(), String>> {
            let mut state = self.0.borrow_mut();
            state.saves.push(library);
            let gate = state.save_gates.pop_front();
            async move {
                match gate {
                    Some(gate) => gate.await.unwrap_or_else(|_| Err("save gate dropped".into())),
                    None => Ok(()),
                }
            }
            .boxed_local()
        }
    }

    fn setup(cx: &mut TestAppContext) -> (Entity<TransferTaskStore>, Rc<RefCell<FakeState>>) {
        let state = Rc::new(RefCell::new(FakeState::default()));
        let store = cx.new(|_| TransferTaskStore::new(Rc::new(Fake(state.clone()))));
        (store, state)
    }

    fn create(
        cx: &mut TestAppContext,
        store: &Entity<TransferTaskStore>,
        name: &str,
    ) -> Task<Result<LibraryOutcome, LibraryError>> {
        let op = LibraryOp::CreateFolder { name: name.into(), parent: None };
        store.update(cx, |store, cx| store.mutate(op, cx))
    }

    fn folder_names(cx: &mut TestAppContext, store: &Entity<TransferTaskStore>) -> Vec<String> {
        store.read_with(cx, |store, _| store.library().folders.iter().map(|f| f.name.clone()).collect())
    }

    fn payload_names(value: &Value) -> Vec<String> {
        value["folders"]
            .as_array()
            .expect("folders")
            .iter()
            .map(|f| f["name"].as_str().expect("name").to_string())
            .collect()
    }

    fn ready_gate<T>(value: T) -> oneshot::Receiver<T> {
        let (tx, rx) = oneshot::channel();
        assert!(tx.send(value).is_ok());
        rx
    }

    #[gpui_kit::test]
    fn waits_for_delayed_init_before_mutating(cx: &mut TestAppContext) {
        let (store, state) = setup(cx);
        let (load_tx, load_rx) = oneshot::channel();
        state.borrow_mut().load_gates.push_back(load_rx);
        let init = store.update(cx, |store, cx| store.init_from_storage(cx));
        let creation = create(cx, &store, "reporting");
        cx.run_until_parked();
        assert!(state.borrow().saves.is_empty(), "nothing is saved before the load lands");
        assert_eq!(state.borrow().load_calls, 1, "the mutation joined the load in flight");

        let existing = json!({ "version": 1, "folders": [{ "id": "folder-1", "name": "ETL", "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z" }], "tasks": [] });
        assert!(load_tx.send(Ok(Some(existing))).is_ok());
        cx.foreground_executor().block_test(init);
        let created = cx.foreground_executor().block_test(creation).expect("created");
        assert!(matches!(created, LibraryOutcome::Folder(ref folder) if folder.name == "reporting"));
        assert_eq!(folder_names(cx, &store), ["ETL", "reporting"]);
        assert_eq!(state.borrow().saves[0]["version"], 1);
        assert!(store.read_with(cx, |store, _| store.is_loaded()));
    }

    #[gpui_kit::test]
    fn serializes_saves_so_later_mutations_cannot_finish_first(cx: &mut TestAppContext) {
        let (store, state) = setup(cx);
        let (first_tx, first_rx) = oneshot::channel();
        state.borrow_mut().save_gates.push_back(first_rx);
        let first = create(cx, &store, "first");
        cx.run_until_parked();
        assert_eq!(state.borrow().saves.len(), 1);
        let second = create(cx, &store, "second");
        cx.run_until_parked();
        assert_eq!(state.borrow().saves.len(), 1, "the second save waits for the first");

        assert!(first_tx.send(Ok(())).is_ok());
        cx.run_until_parked();
        assert!(cx.foreground_executor().block_test(first).is_ok());
        assert!(cx.foreground_executor().block_test(second).is_ok());
        let saves = state.borrow();
        assert_eq!(saves.saves.len(), 2);
        assert_eq!(payload_names(&saves.saves[1]), ["first", "second"]);
    }

    #[gpui_kit::test]
    fn later_mutation_survives_a_failed_first_save(cx: &mut TestAppContext) {
        let (store, state) = setup(cx);
        state.borrow_mut().save_gates.push_back(ready_gate(Err("disk full".to_string())));
        let first = create(cx, &store, "first");
        let second = create(cx, &store, "second");
        let first = cx.foreground_executor().block_test(first);
        assert_eq!(first, Err(LibraryError::Persist("disk full".into())));
        let second = cx.foreground_executor().block_test(second).expect("second saved");
        assert!(matches!(second, LibraryOutcome::Folder(ref folder) if folder.name == "second"));
        assert_eq!(folder_names(cx, &store), ["second"]);
        assert_eq!(payload_names(&state.borrow().saves[1]), ["second"]);
    }

    #[gpui_kit::test]
    fn rolls_back_when_persist_fails(cx: &mut TestAppContext) {
        let (store, state) = setup(cx);
        let etl = create(cx, &store, "ETL");
        assert!(cx.foreground_executor().block_test(etl).is_ok());
        state.borrow_mut().save_gates.push_back(ready_gate(Err("disk full".to_string())));
        let failed = create(cx, &store, "fail");
        assert_eq!(cx.foreground_executor().block_test(failed), Err(LibraryError::Persist("disk full".into())));
        assert_eq!(folder_names(cx, &store), ["ETL"]);
    }

    #[gpui_kit::test]
    fn init_failure_rejects_mutation_and_retries_next_time(cx: &mut TestAppContext) {
        let (store, state) = setup(cx);
        state.borrow_mut().load_gates.push_back(ready_gate(Err("backend down".to_string())));
        let rejected = create(cx, &store, "new folder");
        assert_eq!(cx.foreground_executor().block_test(rejected), Err(LibraryError::Persist("backend down".into())));
        assert!(state.borrow().saves.is_empty(), "an unloaded library is never overwritten");
        assert!(!store.read_with(cx, |store, _| store.is_loaded()));

        // The next mutation loads again and succeeds.
        let retried = create(cx, &store, "new folder");
        assert!(cx.foreground_executor().block_test(retried).is_ok());
        assert_eq!(state.borrow().load_calls, 2);
        assert_eq!(folder_names(cx, &store), ["new folder"]);
    }

    #[gpui_kit::test]
    fn an_unreadable_library_is_never_overwritten(cx: &mut TestAppContext) {
        let (store, state) = setup(cx);
        state.borrow_mut().stored = Some(json!({ "version": 2, "folders": [], "tasks": [] }));
        let rejected = create(cx, &store, "new folder");
        assert_eq!(
            cx.foreground_executor().block_test(rejected),
            Err(LibraryError::Invalid("Unsupported transfer task library version: 2".into()))
        );
        assert!(state.borrow().saves.is_empty());
        assert!(!store.read_with(cx, |store, _| store.is_loaded()));
    }

    #[gpui_kit::test]
    fn a_no_op_mutation_persists_nothing(cx: &mut TestAppContext) {
        let (store, state) = setup(cx);
        let op = LibraryOp::RenameTask { id: "missing".into(), name: "x".into() };
        let task = store.update(cx, |store, cx| store.mutate(op, cx));
        assert_eq!(cx.foreground_executor().block_test(task), Ok(LibraryOutcome::None));
        assert!(state.borrow().saves.is_empty());
    }
}
