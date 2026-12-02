//! The SQL Library's local sync directory (P3.8 Task 4): the sync queue (Ruling R6) and the Choose and
//! Disable flows (`chooseSyncDirectory`, `disableSyncDirectory`, `SqlLibraryPanel.vue:254-285`).
//!
//! The store owns the cached directory (R7) and starts the syncs ([`super::store::SavedSqlStore::request_sync`]);
//! the writer is `dbx_app::saved_sql_sync` and runs on `services::runtime()`. Vue chains one sync per
//! mutation (`SSS:611-630`); GPUI runs at most one at a time and a request that arrives meanwhile marks
//! the queue dirty, so exactly one more sync runs afterwards with the latest snapshot.

use std::sync::Arc;
use std::time::Duration;

use dbx_app::saved_sql_sync::{sync_saved_sql_directory, SavedSqlSyncRequest};
use futures::channel::oneshot;
use futures::future::BoxFuture;
use gpui_kit::{App, Entity, PathPromptOptions};

use super::store::SavedSqlStore;
use crate::i18n::{t, t_args};
use crate::workspace::title_bar::Toast;

const SAVED_TOAST_MS: u64 = 2_500;
const FAILED_TOAST_MS: u64 = 5_000;

/// One sync at a time; a request while one runs marks the queue dirty (R6).
#[derive(Default)]
pub struct SyncQueue {
    running: bool,
    dirty: bool,
    waiters: Vec<oneshot::Sender<()>>,
    /// The text of the last sync that failed before the writer (the SQL load or the snapshot).
    load_error: Option<String>,
}

/// Where a failed sync stopped. Only this (never the error text) is logged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncStage {
    /// The bulk read of the unloaded SQL.
    Load,
    /// `sync_entries` over the library.
    Snapshot,
    /// The directory writer.
    Write,
}

impl SyncStage {
    pub fn as_str(self) -> &'static str {
        match self {
            SyncStage::Load => "load",
            SyncStage::Snapshot => "snapshot",
            SyncStage::Write => "write",
        }
    }
}

/// A failed sync: its stage and the text (for a toast, never for the log).
#[derive(Clone, Debug)]
pub struct SyncFailure {
    pub stage: SyncStage,
    pub message: String,
}

/// The bulk SQL load of a sync: `Storage::load_saved_sql_files_for_sync`, or a test's stand-in.
pub type SyncLoader =
    Arc<dyn Fn() -> BoxFuture<'static, Result<Vec<dbx_core::saved_sql::SavedSqlFile>, String>> + Send + Sync>;

impl SyncQueue {
    pub fn record_load_error(&mut self, message: String) {
        self.load_error = Some(message);
    }

    pub fn clear_load_error(&mut self) {
        self.load_error = None;
    }

    pub fn take_load_error(&mut self) -> Option<String> {
        self.load_error.take()
    }

    /// `true`: nothing runs, the caller starts a sync now. `false`: one runs and will run once more.
    pub fn request(&mut self) -> bool {
        if self.running {
            self.dirty = true;
            false
        } else {
            self.running = true;
            true
        }
    }

    /// A sync ended. `true`: the queue was dirty, run one more (the queue stays busy). `false`: idle,
    /// and everything waiting for the end is woken.
    pub fn finished(&mut self) -> bool {
        if self.dirty {
            self.dirty = false;
            return true;
        }
        self.running = false;
        for waiter in self.waiters.drain(..) {
            let _ = waiter.send(());
        }
        false
    }

    pub fn is_idle(&self) -> bool {
        !self.running
    }

    /// Resolves once the queue is idle; `None` when it already is.
    pub fn wait(&mut self) -> Option<oneshot::Receiver<()>> {
        if self.is_idle() {
            return None;
        }
        let (sender, receiver) = oneshot::channel();
        self.waiters.push(sender);
        Some(receiver)
    }
}

/// What a sync calls with the request: the real writer, or a test's gate.
pub type SyncRunner = Arc<dyn Fn(SavedSqlSyncRequest) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// `sync_saved_sql_directory`.
pub fn default_runner() -> SyncRunner {
    Arc::new(|request| Box::pin(sync_saved_sql_directory(request)))
}

fn toast(message: gpui_kit::SharedString, ms: u64, cx: &mut App) {
    Toast::show(message, Duration::from_millis(ms), cx);
}

fn toast_failed(message: &str, cx: &mut App) {
    toast(t_args(cx, "sqlLibrary.syncDirectoryFailed", &[("message", message)]), FAILED_TOAST_MS, cx);
}

/// `chooseSyncDirectory` (`SLP:254-276`): the directory panel, the setting, the first sync (awaited), the
/// toast. A writer error is logged, not toasted, so "saved" shows anyway (Vue's `syncToLocalDirectory` swallows
/// it, `SSS:620-626`). A sync that cannot load the library's SQL is different: `syncEntries` throws before that
/// `try` (`SSS:617-618`), so Choose toasts `syncDirectoryFailed` (`SLP:270-274`). A cancelled panel does nothing.
pub fn choose_sync_directory(store: Entity<SavedSqlStore>, cx: &mut App) {
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(t(cx, "sqlLibrary.chooseSyncDirectory")),
    });
    cx.spawn(async move |cx| {
        let selected = match receiver.await {
            Ok(Ok(Some(paths))) if paths.len() == 1 => paths.into_iter().next().unwrap_or_default(),
            Ok(Ok(_)) | Err(_) => return,
            Ok(Err(error)) => {
                cx.update(|cx| toast_failed(&error.to_string(), cx));
                return;
            }
        };
        let saved = store.update(cx, |store, cx| store.set_sync_dir(Some(selected.to_string_lossy().into_owned()), cx));
        if let Err(message) = saved.await {
            cx.update(|cx| toast_failed(&message, cx));
            return;
        }
        if let Err(message) = store.update(cx, |store, cx| store.sync_now(cx)).await {
            cx.update(|cx| toast_failed(&message, cx));
            return;
        }
        cx.update(|cx| toast(t(cx, "sqlLibrary.syncDirectorySaved"), SAVED_TOAST_MS, cx));
    })
    .detach();
}

/// `disableSyncDirectory` (`SLP:278-285`).
pub fn disable_sync_directory(store: Entity<SavedSqlStore>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let cleared = store.update(cx, |store, cx| store.set_sync_dir(None, cx));
        match cleared.await {
            Ok(()) => cx.update(|cx| toast(t(cx, "sqlLibrary.syncDirectoryDisabled"), SAVED_TOAST_MS, cx)),
            Err(message) => cx.update(|cx| toast_failed(&message, cx)),
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_runs_one_sync_and_coalesces_requests() {
        let mut queue = SyncQueue::default();
        assert!(queue.is_idle());
        assert!(queue.request(), "an idle queue starts a sync");
        assert!(!queue.is_idle());
        assert!(!queue.request() && !queue.request() && !queue.request(), "requests while running only mark dirty");
        assert!(queue.finished(), "exactly one more sync runs");
        assert!(!queue.is_idle());
        assert!(!queue.finished(), "the extra sync was the last");
        assert!(queue.is_idle());
        assert!(queue.request(), "a later request starts again");
    }

    #[test]
    fn waiters_wake_only_when_the_queue_goes_idle() {
        let mut queue = SyncQueue::default();
        assert!(queue.wait().is_none(), "idle: nothing to wait for");
        queue.request();
        queue.request();
        let mut waiter = queue.wait().expect("busy queue");
        assert!(queue.finished());
        assert!(waiter.try_recv().expect("not cancelled").is_none(), "still busy with the extra sync");
        assert!(!queue.finished());
        assert_eq!(waiter.try_recv().expect("not cancelled"), Some(()));
    }

    // ------------------------------------------------------------------ the store's sync (R6, R7)

    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Mutex;

    use dbx_app::saved_sql_sync::SavedSqlSyncEntry;
    use gpui_kit::{Task, TestAppContext, VisualTestContext};

    use crate::panels::sql_library::tree::{menu_for, ContextTarget, Library, MenuInputs, Selection};
    use crate::saved_sql::rules::SavedSqlTarget;
    use crate::saved_sql::store::{DropSide, SaveFileRequest};
    use crate::services::{self, Services};
    use crate::workspace::tests::setup;

    /// A sync writer that records each request, can be held at a gate and can fail.
    #[derive(Clone)]
    struct Probe {
        calls: Arc<Mutex<Vec<Vec<SavedSqlSyncEntry>>>>,
        gate: Arc<tokio::sync::Semaphore>,
        fail: Arc<AtomicBool>,
        running: Arc<AtomicUsize>,
        max_running: Arc<AtomicUsize>,
    }

    impl Probe {
        fn with_permits(permits: usize) -> Self {
            Self {
                calls: Arc::default(),
                gate: Arc::new(tokio::sync::Semaphore::new(permits)),
                fail: Arc::default(),
                running: Arc::default(),
                max_running: Arc::default(),
            }
        }

        /// Every sync passes at once.
        fn open() -> Self {
            Self::with_permits(100_000)
        }

        /// Every sync waits until the test adds a permit.
        fn gated() -> Self {
            Self::with_permits(0)
        }

        fn runner(&self) -> SyncRunner {
            let probe = self.clone();
            Arc::new(move |request| {
                let probe = probe.clone();
                Box::pin(async move {
                    let now = probe.running.fetch_add(1, Ordering::SeqCst) + 1;
                    probe.max_running.fetch_max(now, Ordering::SeqCst);
                    probe.calls.lock().unwrap().push(request.entries);
                    probe.gate.acquire().await.expect("gate").forget();
                    probe.running.fetch_sub(1, Ordering::SeqCst);
                    if probe.fail.load(Ordering::SeqCst) {
                        Err("sync failed".to_string())
                    } else {
                        Ok(())
                    }
                })
            })
        }

        fn calls(&self) -> Vec<Vec<SavedSqlSyncEntry>> {
            self.calls.lock().unwrap().clone()
        }

        fn names(&self, call: usize) -> Vec<String> {
            self.calls()[call].iter().map(|entry| entry.file_name.clone()).collect()
        }
    }

    /// Bounded: 800 turns of 10 ms, then a panic.
    fn settle(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
        for _ in 0..800 {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out");
    }

    fn run<T: 'static>(cx: &mut VisualTestContext, task: Task<T>) -> T {
        let slot = Rc::new(RefCell::new(None));
        let out = slot.clone();
        cx.update(|_, cx| {
            cx.spawn(async move |_| {
                *out.borrow_mut() = Some(task.await);
            })
            .detach()
        });
        settle(cx, |_| slot.borrow().is_some());
        let result = slot.borrow_mut().take().expect("task result");
        result
    }

    struct Rig {
        store: Entity<SavedSqlStore>,
        cx: VisualTestContext,
        probe: Probe,
        dir: tempfile::TempDir,
    }

    /// A workspace over temp storage with its store loaded and the probe installed as the sync writer.
    fn rig(cx: &mut TestAppContext, probe: Probe) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let store = cx.update(|_, cx| workspace.read(cx).saved_sql().clone());
        settle(&mut cx, |cx| cx.update(|_, cx| store.read(cx).is_loaded()));
        let runner = probe.runner();
        cx.update(|_, cx| store.update(cx, |store, _| store.set_sync_runner(runner)));
        Rig { store, cx, probe, dir }
    }

    impl Rig {
        fn enable(&mut self) -> String {
            // A user picks an existing directory.
            std::fs::create_dir_all(self.dir.path().join("sync")).unwrap();
            let path = self.dir.path().join("sync").to_string_lossy().into_owned();
            let store = self.store.clone();
            let chosen = path.clone();
            let task = self.cx.update(|_, cx| store.update(cx, |store, cx| store.set_sync_dir(Some(chosen), cx)));
            run(&mut self.cx, task).expect("the directory is saved");
            path
        }

        fn wait_idle(&mut self) {
            let store = self.store.clone();
            settle(&mut self.cx, |cx| cx.update(|_, cx| store.read(cx).is_sync_idle()));
        }

        /// Runs one mutation, waits for the queue to go idle and checks it asked for exactly one sync.
        fn step<T: 'static>(
            &mut self,
            label: &str,
            mutate: impl FnOnce(&mut SavedSqlStore, &mut gpui_kit::Context<SavedSqlStore>) -> Task<T>,
        ) -> T {
            let before = self.probe.calls().len();
            let store = self.store.clone();
            let task = self.cx.update(|_, cx| store.update(cx, mutate));
            let result = run(&mut self.cx, task);
            self.wait_idle();
            assert_eq!(self.probe.calls().len(), before + 1, "{label} asks for exactly one sync");
            result
        }

        fn save(&mut self, name: &str, sql: &str) -> String {
            let request = SaveFileRequest {
                id: None,
                connection_id: "c1".into(),
                folder_id: None,
                name: name.into(),
                database: "main".into(),
                catalog: None,
                schema: None,
                sql: sql.into(),
            };
            let store = self.store.clone();
            let task = self.cx.update(|_, cx| store.update(cx, |store, cx| store.save_file(request, cx)));
            run(&mut self.cx, task).expect("saved").id
        }

        fn desktop_sync_dir(&mut self) -> Option<String> {
            let storage = self.cx.update(|_, cx| cx.global::<Services>().storage.clone());
            services::runtime().unwrap().block_on(storage.load_desktop_settings()).unwrap().saved_sql_sync_dir
        }

        fn toast(&mut self) -> Option<String> {
            self.cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string()))
        }

        fn wait_toast(&mut self, key: &str) {
            let expected = self.cx.update(|_, cx| t(cx, key).to_string());
            settle(&mut self.cx, |cx| {
                cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string())).as_deref()
                    == Some(expected.as_str())
            });
        }
    }

    #[gpui_kit::test]
    fn no_sync_without_directory(cx: &mut TestAppContext) {
        let mut rig = rig(cx, Probe::open());
        rig.save("a", "select 1");
        rig.cx.run_until_parked();
        let store = rig.store.clone();
        let done = rig.cx.update(|_, cx| store.update(cx, |store, cx| store.sync_now(cx)));
        run(&mut rig.cx, done).expect("nothing to fail without a directory");
        assert!(rig.probe.calls().is_empty(), "no directory, no writer call");
        let idle = rig.cx.update(|_, cx| store.read(cx).is_sync_idle());
        assert!(idle);
    }

    #[gpui_kit::test]
    fn syncs_are_serialized_and_last_state_wins(cx: &mut TestAppContext) {
        let mut rig = rig(cx, Probe::gated());
        rig.enable();
        let a = rig.save("a", "select 1");
        let probe = rig.probe.clone();
        settle(&mut rig.cx, |_| probe.calls().len() == 1);
        // Three mutations while the first sync is held at its gate.
        rig.save("b", "select 2");
        rig.save("c", "select 3");
        let store = rig.store.clone();
        let renaming = rig.cx.update(|_, cx| store.update(cx, |store, cx| store.rename_file(&a, "a2", cx)));
        run(&mut rig.cx, renaming).expect("renamed");
        rig.cx.run_until_parked();
        assert_eq!(rig.probe.calls().len(), 1, "no second sync starts while one runs");
        let idle = rig.cx.update(|_, cx| store.read(cx).is_sync_idle());
        assert!(!idle);
        rig.probe.gate.add_permits(1_000);
        rig.wait_idle();
        assert_eq!(rig.probe.calls().len(), 2, "the three changes coalesce into exactly one more sync");
        assert_eq!(rig.probe.max_running.load(Ordering::SeqCst), 1, "syncs never overlap");
        assert_eq!(rig.probe.names(0), ["a"]);
        assert_eq!(rig.probe.names(1), ["a2.sql", "b", "c"], "the last sync has all three changes");
    }

    #[gpui_kit::test]
    fn every_persisting_mutation_requests_sync(cx: &mut TestAppContext) {
        let mut rig = rig(cx, Probe::open());
        rig.enable();
        let folder = rig.step("create folder", |s, cx| s.create_folder("c1", None, "F", cx)).expect("folder").id;
        let other = rig.step("create second folder", |s, cx| s.create_folder("c1", None, "G", cx)).expect("folder").id;
        rig.step("rename folder", |s, cx| s.rename_folder(&folder, "F2", cx)).expect("renamed");
        let request = |name: &str| SaveFileRequest {
            id: None,
            connection_id: "c1".into(),
            folder_id: None,
            name: name.into(),
            database: "main".into(),
            catalog: None,
            schema: None,
            sql: "select 1".into(),
        };
        let x = rig.step("save file", |s, cx| s.save_file(request("x"), cx)).expect("saved").id;
        let y = rig.step("save second file", |s, cx| s.save_file(request("y"), cx)).expect("saved").id;
        rig.step("rename file", |s, cx| s.rename_file(&x, "x2", cx)).expect("renamed");
        rig.step("move files", |s, cx| s.move_files(&[x.clone()], Some(&folder), cx)).expect("moved");
        rig.step("move folder", |s, cx| s.move_folder(&other, Some(&folder), cx)).expect("moved");
        rig.step("reorder files", |s, cx| s.reorder_files(&y, &x, DropSide::Before, cx)).expect("reordered");
        let second = rig.step("create third folder", |s, cx| s.create_folder("c1", None, "H", cx)).expect("folder").id;
        rig.step("reorder folders", |s, cx| s.reorder_folders(&second, &folder, DropSide::Before, cx))
            .expect("reordered");
        let target =
            SavedSqlTarget { connection_id: "c1".into(), database: "other".into(), schema: None, catalog: None };
        rig.step("copy to database", |s, cx| s.copy_files_to_database(&[x.clone()], &target, cx)).expect("copied");
        let moved =
            SavedSqlTarget { connection_id: "c1".into(), database: "third".into(), schema: None, catalog: None };
        rig.step("update execution target", |s, cx| s.update_file_execution_target(&x, &moved, cx)).expect("updated");
        rig.step("delete files", |s, cx| s.delete_files(&[y.clone()], cx)).expect("deleted");
        rig.step("delete folder", |s, cx| s.delete_folder(&folder, cx)).expect("deleted");
    }

    #[gpui_kit::test]
    fn sync_failure_does_not_fail_mutation(cx: &mut TestAppContext) {
        let mut rig = rig(cx, Probe::open());
        rig.probe.fail.store(true, Ordering::SeqCst);
        rig.enable();
        let id = rig.save("a", "select 1");
        rig.wait_idle();
        assert_eq!(rig.probe.calls().len(), 1, "the failing sync ran");
        let store = rig.store.clone();
        assert!(rig.cx.update(|_, cx| store.read(cx).file(&id).is_some()), "the mutation stands");
        assert_eq!(rig.toast(), None, "a failed sync is logged, never toasted");
        // The queue is usable again.
        rig.save("b", "select 2");
        rig.wait_idle();
        assert_eq!(rig.probe.calls().len(), 2);
    }

    #[gpui_kit::test]
    fn usage_and_content_loads_do_not_sync(cx: &mut TestAppContext) {
        let mut rig = rig(cx, Probe::open());
        rig.enable();
        let id = rig.save("a", "select 1");
        rig.wait_idle();
        assert_eq!(rig.probe.calls().len(), 1);
        // A reload leaves the row without its SQL; loading it and counting a use are not mutations.
        let store = rig.store.clone();
        let reload = rig.cx.update(|_, cx| store.update(cx, |store, cx| store.load(cx)));
        run(&mut rig.cx, reload).expect("loaded");
        assert!(rig.cx.update(|_, cx| !store.read(cx).file(&id).unwrap().sql_loaded));
        let content = rig.cx.update(|_, cx| store.update(cx, |store, cx| store.ensure_content(&id, cx)));
        run(&mut rig.cx, content).expect("content");
        let usage = rig.cx.update(|_, cx| store.update(cx, |store, cx| store.record_usage(&id, cx)));
        run(&mut rig.cx, usage);
        rig.cx.run_until_parked();
        rig.wait_idle();
        assert_eq!(rig.probe.calls().len(), 1, "no sync after a content load or a usage count");
    }

    #[gpui_kit::test]
    fn unloaded_sql_is_loaded_before_sync(cx: &mut TestAppContext) {
        let mut rig = rig(cx, Probe::open());
        rig.enable();
        let id = rig.save("a", "select 1");
        rig.wait_idle();
        let store = rig.store.clone();
        let reload = rig.cx.update(|_, cx| store.update(cx, |store, cx| store.load(cx)));
        run(&mut rig.cx, reload).expect("loaded");
        assert!(rig.cx.update(|_, cx| !store.read(cx).file(&id).unwrap().sql_loaded));
        // A mutation that never needs the SQL still syncs every file's text.
        rig.step("create folder", |s, cx| s.create_folder("c1", None, "F", cx)).expect("folder");
        let calls = rig.probe.calls();
        let entry = calls.last().and_then(|entries| entries.first()).expect("an entry");
        assert_eq!((entry.file_name.as_str(), entry.sql.as_str()), ("a", "select 1"));
        assert!(rig.cx.update(|_, cx| store.read(cx).file(&id).unwrap().sql_loaded), "the library took the text");
    }

    #[gpui_kit::test]
    fn sync_writes_the_directory_with_the_real_writer(cx: &mut TestAppContext) {
        let mut rig = rig(cx, Probe::open());
        let path = rig.enable();
        let store = rig.store.clone();
        rig.cx.update(|_, cx| store.update(cx, |store, _| store.set_sync_runner(default_runner())));
        rig.save("a", "select 42");
        rig.wait_idle();
        fn find(dir: &Path, name: &str) -> Option<std::path::PathBuf> {
            for entry in std::fs::read_dir(dir).ok()?.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    if let Some(found) = find(&path, name) {
                        return Some(found);
                    }
                } else if path.file_name().is_some_and(|file| file == name) {
                    return Some(path);
                }
            }
            None
        }
        let written = find(Path::new(&path), "a.sql").expect("the sync wrote a.sql");
        assert_eq!(std::fs::read_to_string(written).unwrap(), "select 42");
    }

    #[gpui_kit::test]
    fn store_load_reads_sync_dir(cx: &mut TestAppContext) {
        let mut rig = rig(cx, Probe::open());
        assert_eq!(rig.cx.update(|_, cx| rig.store.read(cx).sync_dir().map(str::to_string)), None);
        let storage = rig.cx.update(|_, cx| cx.global::<Services>().storage.clone());
        let runtime = services::runtime().unwrap();
        let mut settings = runtime.block_on(storage.load_desktop_settings()).unwrap();
        settings.saved_sql_sync_dir = Some("  /tmp/dbx-sync  ".into());
        runtime.block_on(storage.save_desktop_settings(&settings)).unwrap();
        let store = rig.store.clone();
        let load = rig.cx.update(|_, cx| store.update(cx, |store, cx| store.load(cx)));
        run(&mut rig.cx, load).expect("loaded");
        assert_eq!(
            rig.cx.update(|_, cx| store.read(cx).sync_dir().map(str::to_string)).as_deref(),
            Some("/tmp/dbx-sync")
        );
    }

    fn choose_with(cx: &mut TestAppContext, fail: bool) {
        let mut rig = rig(cx, Probe::open());
        rig.probe.fail.store(fail, Ordering::SeqCst);
        let chosen = rig.dir.path().join("picked");
        std::fs::create_dir_all(&chosen).unwrap();
        let store = rig.store.clone();
        rig.cx.update(|_, cx| choose_sync_directory(store.clone(), cx));
        assert!(rig.cx.did_prompt_for_paths(), "the directory panel opens");
        let answer = chosen.clone();
        rig.cx.simulate_path_prompt_response(move |options| {
            assert!(options.directories && !options.files && !options.multiple);
            Some(vec![answer])
        });
        rig.wait_toast("sqlLibrary.syncDirectorySaved");
        let expected = chosen.to_string_lossy().into_owned();
        assert_eq!(rig.cx.update(|_, cx| store.read(cx).sync_dir().map(str::to_string)), Some(expected.clone()));
        assert_eq!(rig.desktop_sync_dir(), Some(expected), "the desktop record holds the directory");
        assert_eq!(rig.probe.calls().len(), 1, "the first sync ran before the toast");
    }

    #[gpui_kit::test]
    fn choose_sync_dir_saves_setting_syncs_and_toasts_saved(cx: &mut TestAppContext) {
        choose_with(cx, false);
    }

    /// Vue swallows the writer's error (`SSS:624-626`), so Choose still reports "saved".
    #[gpui_kit::test]
    fn choose_sync_dir_toasts_saved_even_when_the_sync_fails(cx: &mut TestAppContext) {
        choose_with(cx, true);
    }

    /// Review A 6: `syncEntries` throws before Vue's `try` (`SSS:617-618`), so a first sync that cannot
    /// load the library's SQL toasts `syncDirectoryFailed` and never calls the writer.
    #[gpui_kit::test]
    fn choose_sync_dir_toasts_failed_when_sql_load_fails(cx: &mut TestAppContext) {
        let mut rig = rig(cx, Probe::open());
        let id = rig.save("a", "select 1");
        let store = rig.store.clone();
        // A reload leaves the row without its SQL, so the first sync must load it.
        let reload = rig.cx.update(|_, cx| store.update(cx, |store, cx| store.load(cx)));
        run(&mut rig.cx, reload).expect("loaded");
        assert!(rig.cx.update(|_, cx| !store.read(cx).file(&id).unwrap().sql_loaded));
        let loader: SyncLoader = Arc::new(|| Box::pin(async { Err("storage broke".to_string()) }));
        rig.cx.update(|_, cx| store.update(cx, |store, _| store.set_sync_loader(loader)));

        let chosen = rig.dir.path().join("picked");
        std::fs::create_dir_all(&chosen).unwrap();
        rig.cx.update(|_, cx| choose_sync_directory(store.clone(), cx));
        let answer = chosen.clone();
        rig.cx.simulate_path_prompt_response(move |_| Some(vec![answer]));
        let expected = rig
            .cx
            .update(|_, cx| t_args(cx, "sqlLibrary.syncDirectoryFailed", &[("message", "storage broke")]).to_string());
        settle(&mut rig.cx, |cx| {
            cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string())).as_deref()
                == Some(expected.as_str())
        });
        assert!(rig.probe.calls().is_empty(), "the writer never ran");
    }

    /// Review A 6 (ledger b): the log names the stage and counts the entries; no file or folder name.
    #[test]
    fn sync_stage_labels_are_fixed_words() {
        let labels = [SyncStage::Load, SyncStage::Snapshot, SyncStage::Write].map(SyncStage::as_str);
        assert_eq!(labels, ["load", "snapshot", "write"]);
        let mut queue = SyncQueue::default();
        queue.record_load_error("Saved SQL file 'x' could not be loaded".into());
        assert_eq!(queue.take_load_error().as_deref(), Some("Saved SQL file 'x' could not be loaded"));
        assert_eq!(queue.take_load_error(), None, "taken once");
    }

    #[gpui_kit::test]
    fn disable_sync_dir_clears_setting_and_hides_row(cx: &mut TestAppContext) {
        let mut rig = rig(cx, Probe::open());
        rig.enable();
        let store = rig.store.clone();
        rig.cx.update(|_, cx| disable_sync_directory(store.clone(), cx));
        rig.wait_toast("sqlLibrary.syncDirectoryDisabled");
        assert_eq!(rig.cx.update(|_, cx| store.read(cx).sync_dir().map(str::to_string)), None);
        assert_eq!(rig.desktop_sync_dir(), None, "the desktop record is cleared");
        let translate = |key: &str, _: &[(&str, &str)]| key.to_string();
        let selection = Selection::default();
        let sync_dir_set = rig.cx.update(|_, cx| store.read(cx).sync_dir().is_some());
        let items = menu_for(
            &ContextTarget::Panel,
            &MenuInputs {
                library: Library { folders: &[], files: &[] },
                selection: &selection,
                has_current_target: false,
                sync_dir_set,
                translate: &translate,
            },
        );
        assert!(items.iter().all(|item| item.label.as_ref() != "sqlLibrary.disableSyncDirectory"));
        // The directory is no longer synced.
        rig.save("a", "select 1");
        rig.cx.run_until_parked();
        assert!(rig.probe.calls().is_empty());
    }
}
