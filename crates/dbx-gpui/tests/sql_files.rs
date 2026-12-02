//! The SQL Files panel, external file tabs, the toolbar's Open SQL and the file-changed dialog
//! (P2.7 Task 10) over a real workspace, temp data dirs and temp SQL folders. No network. Written,
//! not run (owner rule: tests run after P2.8).

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use dbx_app::sql_files::content_hash;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::storage::Storage;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::panels::host::RightPanel;
use dbx_gpui::panels::sql_files::model::{menu_for, ContextTarget, SqlFileAction};
use dbx_gpui::query::executor::QueryTarget;
use dbx_gpui::query::QuerySurface;
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::keys::{EXTERNAL_SQL_FILE_TARGETS, SQL_FILE_FILTER, SQL_FILE_FOLDERS};
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::sql_file_dialog::model::SqlFilePrefill;
use dbx_gpui::sql_file_dialog::view::SqlFileDialog;
use dbx_gpui::tabs::model::TabRecord;
use dbx_gpui::workspace::external_file_change::{CheckReason, ExternalChangeDecision, PromptContext, PromptKind};
use dbx_gpui::workspace::title_bar::Toast;
use dbx_gpui::workspace::Workspace;
use gpui_kit::{point, px, size, AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use rusqlite::Connection;
use serde_json::{json, Value};
use tempfile::TempDir;

struct Harness {
    workspace: Entity<Workspace>,
    cx: VisualTestContext,
    storage: Storage,
    dir: TempDir,
    root: PathBuf,
}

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

fn sqlite(id: &str, name: &str, file: &Path) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": name, "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
        "username": "", "password": "",
    }))
    .expect("sqlite config")
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A workspace with the SQLite connection `c1` saved and a SQL folder:
/// `sql/{alpha/a.sql, zeta/z.sql, b.SQL, notes.txt, .git/hidden.sql}`.
fn harness(cx: &mut TestAppContext) -> Harness {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let db = dir.path().join("c1.db");
    Connection::open(&db).unwrap().execute_batch("CREATE TABLE t (x INTEGER);").unwrap();
    block(services.connections().upsert(sqlite("c1", "Alpha", &db))).expect("save connection");
    let root = dir.path().join("sql");
    for (name, body) in [
        ("alpha/a.sql", "select 'a';"),
        ("zeta/z.sql", "select 'z';"),
        ("b.SQL", "select 'b';"),
        ("notes.txt", "notes"),
        (".git/hidden.sql", "select 'hidden';"),
    ] {
        let file = root.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    }
    let storage = services.storage.clone();
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let editor_settings = EditorSettingsView::load(&services.storage, rt);
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services);
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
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
    Harness { workspace, cx, storage, dir, root }
}

impl Harness {
    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| Toast::message(cx)).map(|message| message.to_string())
    }

    fn panel(&mut self) -> Entity<dbx_gpui::panels::sql_files::SqlFilesPanel> {
        self.cx.update(|_, cx| self.workspace.read(cx).sql_files_panel().clone())
    }

    /// The toolbar's SQL Files toggle, then a folder added as `pickFolder` does.
    fn open_panel_with_root(&mut self) {
        self.click("toolbar-sql-files");
        let (panel, root) = (self.panel(), path_str(&self.root));
        self.cx.update(|_, cx| panel.update(cx, |panel, cx| panel.add_folder(root, cx)));
        self.wait_scanned();
    }

    fn wait_scanned(&mut self) {
        let panel = self.panel();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| !panel.read(cx).is_loading()));
    }

    fn top_level_names(&mut self) -> Vec<String> {
        let panel = self.panel();
        self.cx.update(|_, cx| {
            panel
                .read(cx)
                .folders()
                .first()
                .map(|f| f.entries.iter().map(|e| e.name.clone()).collect())
                .unwrap_or_default()
        })
    }

    fn open_file(&mut self, path: &Path) {
        let (workspace, path) = (self.workspace.clone(), path.to_path_buf());
        self.cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_external_sql_file(path, window, cx)));
    }

    fn tabs(&mut self) -> Vec<TabRecord> {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).tabs().to_vec())
    }

    fn wait_tabs(&mut self, count: usize) {
        let workspace = self.workspace.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().len() == count));
    }

    fn active_surface(&mut self) -> Entity<QuerySurface> {
        self.cx.update(|_, cx| self.workspace.read(cx).active_query_surface(cx)).expect("a query tab in front")
    }

    fn tab_by_path(&mut self, path: &Path) -> TabRecord {
        let wanted = path_str(path);
        self.tabs().into_iter().find(|tab| tab.external_path() == Some(wanted.as_str())).expect("a tab for the file")
    }

    fn dirty(&mut self, id: &str) -> bool {
        self.cx.update(|_, cx| self.workspace.read(cx).tab_store().read(cx).is_dirty(id))
    }

    fn edit(&mut self, surface: &Entity<QuerySurface>, sql: &str) {
        let sql = sql.to_string();
        self.cx.update(|window, cx| surface.update(cx, |s, cx| s.set_sql(&sql, window, cx)));
        self.cx.run_until_parked();
    }

    fn text(&mut self, surface: &Entity<QuerySurface>) -> String {
        self.cx.update(|_, cx| surface.read(cx).sql(cx))
    }

    fn setting(&mut self, key: dbx_gpui::settings::keys::Key<Value>) -> Value {
        self.cx.update(|_, cx| cx.global::<SettingsStore>().get(key))
    }

    fn remember(&mut self, path: &Path, connection: &str, database: &str) {
        let value = json!([{
            "path": path_str(path).replace('\\', "/"), "connectionId": connection, "database": database, "updatedAt": 1
        }]);
        self.cx.update(|_, cx| cx.global_mut::<SettingsStore>().set(EXTERNAL_SQL_FILE_TARGETS, value));
    }

    fn check(&mut self, reason: CheckReason) {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| workspace.update(cx, |w, cx| w.check_external_change(reason, window, cx)));
    }

    fn wait_prompt(&mut self) {
        let workspace = self.workspace.clone();
        wait_until(&mut self.cx, |cx| cx.update(|_, cx| workspace.read(cx).external_prompt().is_some()));
    }

    fn prompt(&mut self) -> Option<(PromptKind, PromptContext, bool)> {
        self.cx.update(|_, cx| {
            self.workspace.read(cx).external_prompt().map(|prompt| (prompt.kind, prompt.context, prompt.dirty))
        })
    }

    fn save_active(&mut self) {
        let workspace = self.workspace.clone();
        self.cx.update(|window, cx| workspace.update(cx, |w, cx| w.save_active_sql(window, cx)));
        self.cx.run_until_parked();
    }

    /// Lets a later modification time differ from an earlier one.
    fn tick() {
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn open_query(h: &mut Harness, connection: &str, sql: &str) -> Entity<QuerySurface> {
    let target = QueryTarget { connection_id: connection.into(), database: "main".into(), schema: None, catalog: None };
    let (workspace, sql) = (h.workspace.clone(), sql.to_string());
    let surface =
        h.cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_query_tab(target, Some(sql), None, window, cx)));
    h.cx.run_until_parked();
    surface
}

#[gpui_kit::test]
fn open_folder_lists_tree_dirs_first(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    // The toolbar toggle (enabled now) shows the panel with its empty state and the Open Folder button.
    h.click("toolbar-sql-files");
    assert!(h.has("sql-files-panel") && h.has("sql-files-empty") && h.has("sql-files-empty-open"));
    // Open Folder asks the native directory panel; the chosen folder lists and is remembered.
    h.click("sql-files-empty-open");
    assert!(h.cx.did_prompt_for_paths());
    let root = h.root.clone();
    h.cx.simulate_path_prompt_response(move |options| {
        assert!(options.directories && !options.files && !options.multiple);
        Some(vec![root.clone()])
    });
    h.cx.run_until_parked();
    h.wait_scanned();
    // Directories first, then names case-insensitive; `.git` is pruned and `notes.txt` does not match `*.sql`.
    assert_eq!(h.top_level_names(), ["alpha", "zeta", "b.SQL"]);
    assert_eq!(h.setting(SQL_FILE_FOLDERS), json!([path_str(&h.root)]));
    // The folder header is drawn with its name and the empty state is gone.
    assert!(h.has("sql-files-header-0") && !h.has("sql-files-empty"));
    // The same folder is not added twice.
    let (panel, root) = (h.panel(), path_str(&h.root));
    h.cx.update(|_, cx| panel.update(cx, |panel, cx| panel.add_folder(root, cx)));
    assert_eq!(h.cx.update(|_, cx| panel.read(cx).folders().len()), 1);
    assert!(h.toast().is_some_and(|toast| toast.contains("already")), "{:?}", h.toast());
}

#[gpui_kit::test]
fn filter_dialog_applies_and_keeps_previous_on_invalid(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    h.open_panel_with_root();
    let panel = h.panel();
    h.click("sql-files-filter");
    let dialog = h.cx.update(|_, cx| panel.read(cx).dialog().cloned()).expect("the filter dialog");
    assert!(h.has("sql-files-dialog-hint") && h.has("sql-files-dialog-input"));
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).text(cx)), "*.sql");
    // A new filter rescans every folder and closes the dialog.
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_text("*.txt", window, cx)));
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.confirm(window, cx)));
    h.wait_scanned();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| panel.read(cx).dialog().is_none()));
    assert_eq!(h.top_level_names(), ["notes.txt"]);
    assert_eq!(h.cx.update(|_, cx| cx.global::<SettingsStore>().get(SQL_FILE_FILTER)), "*.txt");
    // An invalid expression keeps the previous filter, keeps the dialog open and toasts.
    h.click("sql-files-filter");
    let dialog = h.cx.update(|_, cx| panel.read(cx).dialog().cloned()).expect("dialog again");
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_text("([", window, cx)));
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.confirm(window, cx)));
    wait_until(&mut h.cx, |cx| {
        cx.update(|_, cx| Toast::message(cx)).is_some_and(|m| m.contains("Invalid file filter"))
    });
    h.wait_scanned();
    assert_eq!(h.cx.update(|_, cx| cx.global::<SettingsStore>().get(SQL_FILE_FILTER)), "*.txt");
    assert!(h.cx.update(|_, cx| panel.read(cx).dialog().is_some()));
    assert_eq!(h.top_level_names(), ["notes.txt"]);
}

#[gpui_kit::test]
fn menus_match_vue_per_node(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    h.open_panel_with_root();
    let panel = h.panel();
    let root = path_str(&h.root);
    let file =
        ContextTarget::File { folder: root.clone(), path: path_str(&h.root.join("b.SQL")), name: "b.SQL".into() };
    let targets = [
        ContextTarget::Panel,
        ContextTarget::FolderHeader { folder: root.clone() },
        ContextTarget::Dir { folder: root.clone(), path: path_str(&h.root.join("alpha")) },
        file.clone(),
    ];
    for target in targets {
        h.cx.update(|window, cx| {
            panel.update(cx, |panel, cx| panel.open_menu(target.clone(), point(px(900.), px(300.)), window, cx))
        });
        h.cx.run_until_parked();
        let menu = h.cx.update(|_, cx| panel.read(cx).menu().clone());
        assert!(h.cx.update(|_, cx| menu.read(cx).is_open()), "{target:?}");
        assert!(h.has("context-menu"), "{target:?}");
        h.cx.update(|_, cx| menu.update(cx, |menu, cx| menu.close(cx)));
    }
    // The file menu: Open, Execute SQL file (P3.8), Reveal, Copy path, Rename, Delete.
    let tr = |key: &str| key.to_string();
    let items = menu_for(&file, true, true, &tr);
    let rows: Vec<&str> = items.iter().filter(|i| !i.separator).map(|i| i.label.as_ref()).collect();
    assert_eq!(
        rows,
        [
            "sqlFileTree.openFile",
            "sqlFileTree.executeSqlFile",
            "sqlFileTree.revealInFileManager",
            "sqlFileTree.copyPath",
            "sqlFileTree.renameFile",
            "sqlFileTree.deleteFile"
        ]
    );
    assert!(!items[1].disabled && items.last().unwrap().destructive);
    // Copy path puts the path on the clipboard and toasts.
    h.cx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            panel.run_action(SqlFileAction::CopyPath(path_str(&h.root.join("b.SQL"))), window, cx)
        })
    });
    assert_eq!(
        h.cx.update(|_, cx| cx.read_from_clipboard()).and_then(|item| item.text()),
        Some(path_str(&h.root.join("b.SQL")))
    );
}

#[gpui_kit::test]
fn new_rename_delete_file(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    h.open_panel_with_root();
    let (panel, root) = (h.panel(), path_str(&h.root));
    // New SQL file: `.sql` is appended, the folder rescanned, the file opened in a tab.
    h.cx.update(|window, cx| panel.update(cx, |p, cx| p.open_create_dialog(root.clone(), root.clone(), window, cx)));
    let dialog = h.cx.update(|_, cx| panel.read(cx).dialog().cloned()).expect("create dialog");
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_text("draft", window, cx)));
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.confirm(window, cx)));
    let draft = h.root.join("draft.sql");
    wait_until(&mut h.cx, |_| draft.is_file());
    h.wait_tabs(1);
    assert_eq!(h.tab_by_path(&draft).title, "draft.sql");
    h.wait_scanned();
    assert!(h.top_level_names().contains(&"draft.sql".to_string()));
    // Rename: the dialog starts with the name without `.sql`; the tab and the remembered target follow.
    h.remember(&draft, "c1", "main");
    h.cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.open_rename_dialog(root.clone(), path_str(&draft), "draft.sql".into(), window, cx))
    });
    let dialog = h.cx.update(|_, cx| panel.read(cx).dialog().cloned()).expect("rename dialog");
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).text(cx)), "draft");
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_text("report", window, cx)));
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.confirm(window, cx)));
    let report = h.root.join("report.sql");
    wait_until(&mut h.cx, |_| report.is_file() && !draft.exists());
    wait_until(&mut h.cx, |cx| {
        cx.update(|_, cx| h.workspace.read(cx).tab_store().read(cx).tabs().iter().any(|t| t.title == "report.sql"))
    });
    assert_eq!(h.tab_by_path(&report).title, "report.sql");
    let targets = h.setting(EXTERNAL_SQL_FILE_TARGETS);
    assert_eq!(targets[0]["path"], json!(path_str(&report)));
    // Delete: confirm, then the file is gone, the tab knows it is missing and the target is forgotten.
    let items = menu_for(
        &ContextTarget::File { folder: root.clone(), path: path_str(&report), name: "report.sql".into() },
        true,
        true,
        &|key| key.to_string(),
    );
    h.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.open_menu(
                ContextTarget::File { folder: root.clone(), path: path_str(&report), name: "report.sql".into() },
                point(px(900.), px(300.)),
                window,
                cx,
            )
        })
    });
    let menu = h.cx.update(|_, cx| panel.read(cx).menu().clone());
    h.cx.update(|_, cx| menu.update(cx, |menu, cx| menu.click_item(items.len() - 1, None, cx)));
    h.cx.run_until_parked();
    assert!(report.is_file(), "nothing is deleted before the confirm");
    h.click("library-delete-confirm-button");
    wait_until(&mut h.cx, |_| !report.exists());
    wait_until(&mut h.cx, |cx| {
        cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .tab_store()
                .read(cx)
                .tabs()
                .iter()
                .any(|t| t.external.as_ref().is_some_and(|l| l.missing))
        })
    });
    assert_eq!(h.setting(EXTERNAL_SQL_FILE_TARGETS), json!([]));
}

#[gpui_kit::test]
fn open_file_creates_tab_titled_basename_and_reuses_by_path(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let file = h.root.join("alpha/a.sql");
    h.open_file(&file);
    h.wait_tabs(1);
    let tab = h.tab_by_path(&file);
    // The title is the basename and custom; the text and the baseline are the file's; the file is clean.
    assert_eq!((tab.title.as_str(), tab.custom_title), ("a.sql", true));
    assert_eq!((tab.sql.as_str(), tab.original_sql.as_deref()), ("select 'a';", Some("select 'a';")));
    assert!(!h.dirty(&tab.id));
    let version = tab.external.as_ref().and_then(|link| link.version.clone()).expect("a version");
    assert_eq!(version.content_hash, content_hash(b"select 'a';"));
    assert_eq!(version.size_bytes, 11);
    // The same path (written differently) comes to the front instead of opening another tab.
    let other = h.root.join("b.SQL");
    h.open_file(&other);
    h.wait_tabs(2);
    let again = PathBuf::from(format!("{}//alpha/a.sql", path_str(&h.root)));
    h.open_file(&again);
    h.cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(100));
    h.cx.run_until_parked();
    assert_eq!(h.tabs().len(), 2);
    assert_eq!(
        h.cx.update(|_, cx| h.workspace.read(cx).tab_store().read(cx).active_tab_id().map(str::to_string)),
        Some(tab.id)
    );
    // Two files with one name get their parent folder in the title.
    let twin = h.root.join("zeta/a.sql");
    std::fs::write(&twin, "select 1;").unwrap();
    h.open_file(&twin);
    h.wait_tabs(3);
    let titles: Vec<String> = h.tabs().into_iter().map(|tab| tab.title).collect();
    assert!(titles.contains(&"alpha/a.sql".to_string()) && titles.contains(&"zeta/a.sql".to_string()), "{titles:?}");
}

#[gpui_kit::test]
fn remembered_target_applied(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let remembered = h.root.join("b.SQL");
    h.remember(&remembered, "c1", "main");
    h.open_file(&remembered);
    h.wait_tabs(1);
    let tab = h.tab_by_path(&remembered);
    assert_eq!((tab.connection_id.as_str(), tab.database.as_str()), ("c1", "main"));
    // A file with no remembered target opens unassociated; so does one whose connection is gone.
    let plain = h.root.join("alpha/a.sql");
    h.open_file(&plain);
    h.wait_tabs(2);
    assert_eq!(h.tab_by_path(&plain).connection_id, "");
    let stale = h.root.join("zeta/z.sql");
    h.remember(&stale, "gone", "main");
    h.open_file(&stale);
    h.wait_tabs(3);
    assert_eq!(h.tab_by_path(&stale).connection_id, "");
}

impl Harness {
    fn sql_file_dialog(&mut self) -> Option<Entity<SqlFileDialog>> {
        self.cx.update(|_, cx| self.workspace.read(cx).sql_file_dialog().cloned())
    }

    /// Waits for the dialog to show `path`'s preview.
    fn wait_dialog_preview(&mut self, path: &Path) {
        let (workspace, wanted) = (self.workspace.clone(), path_str(path));
        wait_until(&mut self.cx, |cx| {
            cx.update(|_, cx| {
                workspace.read(cx).sql_file_dialog().is_some_and(|dialog| {
                    dialog.read(cx).previews().iter().map(|preview| preview.file_path.as_str()).eq([wanted.as_str()])
                })
            })
        });
    }
}

const LARGE_FILE_TOAST: &str =
    "This 64.0 MB SQL file is too large for the editor. Execute SQL File has been opened for streaming.";

/// `SFP:258-265` and `App.vue:2123-2126` (`LSF:17-31`): a `.sql` file over `externalSqlEditorMaxMb`
/// (64 MB) opens in Execute SQL File with a toast, from the SQL Files panel and from Open SQL; no tab
/// opens and the tab's text stays.
#[gpui_kit::test]
fn too_large_sql_file_opens_executor_with_toast(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let big = h.root.join("big.sql");
    std::fs::File::create(&big).unwrap().set_len(64 * 1024 * 1024 + 1).unwrap();
    h.open_file(&big);
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| Toast::message(cx)).is_some());
    assert_eq!(h.toast().as_deref(), Some(LARGE_FILE_TOAST));
    h.wait_dialog_preview(&big);
    let dialog = h.sql_file_dialog().expect("the dialog opened");
    // Nothing is remembered for the file: no connection (`unassociatedExternalSqlFileTarget`).
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).connection_id().to_string()), "");
    assert!(h.tabs().is_empty());

    // The toolbar's Open SQL into a query tab.
    h.cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.request_close(cx)));
    h.cx.run_until_parked();
    let surface = open_query(&mut h, "c1", "select 1");
    let tab = h.cx.update(|_, cx| surface.read(cx).tab_id().to_string());
    let huge = h.root.join("huge.SQL");
    std::fs::File::create(&huge).unwrap().set_len(64 * 1024 * 1024 + 1).unwrap();
    // The first toast never expires under the test clock and both files are "64.0 MB": clear it, so
    // the second assertion can only pass if this open toasted again.
    h.cx.update(|_, cx| cx.set_global(Toast::default()));
    assert_eq!(h.toast(), None);
    let (workspace, path) = (h.workspace.clone(), huge.clone());
    h.cx.update(|window, cx| workspace.update(cx, |w, cx| w.load_into_tab(&tab, path, window, cx)));
    h.wait_dialog_preview(&huge);
    assert!(h.cx.update(|_, cx| dialog.read(cx).is_open()));
    assert_eq!(h.toast().as_deref(), Some(LARGE_FILE_TOAST));
    assert_eq!(h.text(&surface), "select 1", "the tab keeps its text");
}

/// Review A 9b: Escape closes the dialog layer and the dialog's own open flag with it, so a later
/// entry point opens it again (a stuck flag would make every entry point return early).
#[gpui_kit::test]
fn escape_then_reopen_opens_dialog(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let first = h.root.join("alpha/a.sql");
    let second = h.root.join("zeta/z.sql");
    let open = |h: &mut Harness, file: &Path| {
        let (workspace, path) = (h.workspace.clone(), path_str(file));
        let prefill =
            SqlFilePrefill { connection_id: Some("c1".into()), database: Some("main".into()), file_path: Some(path) };
        h.cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_sql_file_dialog(Some(prefill), window, cx)));
    };
    open(&mut h, &first);
    h.wait_dialog_preview(&first);
    let dialog = h.sql_file_dialog().expect("the dialog opened");
    assert!(h.cx.update(|_, cx| dialog.read(cx).is_open()));
    assert!(h.has("sql-file-preview"), "the dialog layer is drawn");

    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(!h.cx.update(|_, cx| dialog.read(cx).is_open()), "the open flag follows the layer");
    assert!(!h.has("sql-file-preview"), "no dialog layer is left");

    open(&mut h, &second);
    h.wait_dialog_preview(&second);
    assert!(h.cx.update(|_, cx| dialog.read(cx).is_open()));
    assert!(h.has("sql-file-preview"), "the dialog layer is drawn again");
}

/// Review A 7 (`watch(sqlConnections)`, SFD:617-620): a connection removed while the dialog is open
/// (an import or deep link, not the modal) moves the selection to a listed one.
#[gpui_kit::test]
fn open_dialog_follows_saved_connections(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let workspace = h.workspace.clone();
    let prefill = SqlFilePrefill { connection_id: Some("c1".into()), database: Some("main".into()), file_path: None };
    h.cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_sql_file_dialog(Some(prefill), window, cx)));
    h.cx.run_until_parked();
    let dialog = h.sql_file_dialog().expect("the dialog opened");
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).connection_id().to_string()), "c1");

    let services = h.cx.update(|_, cx| cx.global::<services::Services>().clone());
    let db = h.dir.path().join("c2.db");
    Connection::open(&db).unwrap().execute_batch("CREATE TABLE u (x INTEGER);").unwrap();
    block(services.connections().upsert(sqlite("c2", "Beta", &db))).expect("save c2");
    block(services.connections().remove(&["c1".to_string()])).expect("remove c1");
    h.cx.update(|_, cx| workspace.update(cx, |w, cx| w.reload_connections(cx)));
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| dialog.read(cx).connection_id() == "c2"));
}

/// `isSqlFilePath`: any other file over the limit still toasts the open failure.
#[gpui_kit::test]
fn too_large_non_sql_file_still_toasts_open_failed(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let big = h.root.join("big.txt");
    std::fs::File::create(&big).unwrap().set_len(64 * 1024 * 1024 + 1).unwrap();
    h.open_file(&big);
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| Toast::message(cx)).is_some());
    let toast = h.toast().unwrap();
    assert!(toast.starts_with("Failed to open file: "), "{toast}");
    assert!(toast.contains("64.0 MB") && toast.contains("exceeding the editor limit"), "{toast}");
    assert!(h.tabs().is_empty());
    assert!(h.sql_file_dialog().is_none(), "no streaming executor for a non-SQL file");
}

/// `SFP:273-280`: the file menu's Execute SQL file opens the dialog on the file and the connection
/// remembered for it.
#[gpui_kit::test]
fn sql_files_panel_execute_prefills_file_and_remembered_target(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    h.open_panel_with_root();
    let file = h.root.join("alpha/a.sql");
    h.remember(&file, "c1", "main");
    let panel = h.panel();
    let path = path_str(&file);
    h.cx.update(|window, cx| {
        panel.update(cx, |panel, cx| panel.run_action(SqlFileAction::ExecuteFile(path), window, cx))
    });
    h.wait_dialog_preview(&file);
    let dialog = h.sql_file_dialog().expect("the dialog opened");
    assert_eq!(h.cx.update(|_, cx| dialog.read(cx).connection_id().to_string()), "c1");
    let prefill = h.cx.update(|_, cx| h.workspace.read(cx).last_sql_file_prefill().clone());
    assert_eq!(
        prefill,
        SqlFilePrefill {
            connection_id: Some("c1".into()),
            database: Some("main".into()),
            file_path: Some(path_str(&file))
        }
    );
    assert!(h.tabs().is_empty(), "no tab opens");
}

#[gpui_kit::test]
fn toolbar_open_sql_links_active_tab(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let surface = open_query(&mut h, "c1", "select 1");
    let id = h.cx.update(|_, cx| surface.read(cx).tab_id().to_string());
    assert!(h.has("toolbar-open-sql"));
    h.click("toolbar-open-sql");
    assert!(h.cx.did_prompt_for_paths());
    let file = h.root.join("b.SQL");
    let chosen = file.clone();
    h.cx.simulate_path_prompt_response(move |options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec![chosen.clone()])
    });
    wait_until(&mut h.cx, |cx| {
        cx.update(|_, cx| {
            let workspace = &h.workspace;
            workspace.read(cx).tab_store().read(cx).tab(&id).is_some_and(|tab| tab.external_path().is_some())
        })
    });
    // The same tab now holds the file: its text, a clean state, the basename, no library link.
    assert_eq!(h.tabs().len(), 1);
    let tab = h.tab_by_path(&file);
    assert_eq!(tab.id, id);
    assert_eq!((tab.title.as_str(), tab.sql.as_str()), ("b.SQL", "select 'b';"));
    assert!(tab.saved_sql_id.is_none() && !h.dirty(&id));
    assert_eq!(h.text(&surface), "select 'b';");
    // Nothing was remembered for the file, so the tab is unassociated (`applyExternalSqlFileTarget`).
    assert_eq!(tab.connection_id, "");
}

#[gpui_kit::test]
fn save_writes_checked_and_updates_version(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let file = h.root.join("b.SQL");
    h.remember(&file, "c1", "main");
    h.open_file(&file);
    h.wait_tabs(1);
    let surface = h.active_surface();
    h.edit(&surface, "select 'edited';");
    let id = h.tabs()[0].id.clone();
    assert!(h.dirty(&id));
    h.save_active();
    wait_until(&mut h.cx, |cx| !cx.update(|_, cx| h.workspace.read(cx).tab_store().read(cx).is_dirty(&id)));
    // The file holds the editor's text and the tab's version is that file's.
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "select 'edited';");
    let tab = h.tab_by_path(&file);
    assert_eq!(tab.original_sql.as_deref(), Some("select 'edited';"));
    let version = tab.external.unwrap().version.expect("version");
    assert_eq!(version.content_hash, content_hash(b"select 'edited';"));
    assert_eq!(h.toast().as_deref(), Some("SQL saved"));
    // The tab's connection stays remembered for the file.
    assert_eq!(h.setting(EXTERNAL_SQL_FILE_TARGETS)[0]["connectionId"], json!("c1"));
    // A second save of unchanged text still goes through the check and writes.
    h.edit(&surface, "select 2;");
    h.save_active();
    wait_until(&mut h.cx, |_| std::fs::read_to_string(&file).unwrap() == "select 2;");
}

#[gpui_kit::test]
fn save_after_external_edit_opens_dialog(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let file = h.root.join("b.SQL");
    h.open_file(&file);
    h.wait_tabs(1);
    let surface = h.active_surface();
    let id = h.tabs()[0].id.clone();
    h.edit(&surface, "select 'mine';");
    // Another program rewrites the file between open and save.
    Harness::tick();
    std::fs::write(&file, "select 'theirs';").unwrap();
    h.save_active();
    h.wait_prompt();
    assert_eq!(h.prompt(), Some((PromptKind::Modified, PromptContext::Save, true)));
    // The save footer: Cancel save, Load external version, Overwrite file; the unsaved warning shows.
    for selector in ["external-file-cancel", "external-file-load", "external-file-overwrite", "external-file-warning"] {
        assert!(h.has(selector), "{selector}");
    }
    assert!(!h.has("external-file-keep"));
    // Cancel save: nothing is written.
    h.click("external-file-cancel");
    h.cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "select 'theirs';");
    assert!(h.prompt().is_none() && h.dirty(&id));
    // Overwrite file: the editor's text replaces theirs.
    h.save_active();
    h.wait_prompt();
    h.click("external-file-overwrite");
    wait_until(&mut h.cx, |cx| !cx.update(|_, cx| h.workspace.read(cx).tab_store().read(cx).is_dirty(&id)));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "select 'mine';");
    // Load external version: the editor takes the file's text and nothing is written.
    h.edit(&surface, "select 'again';");
    Harness::tick();
    std::fs::write(&file, "select 'third';").unwrap();
    h.save_active();
    h.wait_prompt();
    h.click("external-file-load");
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| surface.read(cx).sql(cx)) == "select 'third';");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "select 'third';");
    assert!(!h.dirty(&id));
}

#[gpui_kit::test]
fn clean_tab_reloads_silently(cx: &mut TestAppContext) {
    // Vue (`useExternalSqlFileChanges.ts:102-136`): a file whose content equals the tab's baseline
    // only moves the stored version, silently; a file with other content asks, clean tab or not.
    let mut h = harness(cx);
    let file = h.root.join("b.SQL");
    h.open_file(&file);
    h.wait_tabs(1);
    let id = h.tabs()[0].id.clone();
    let before = h.tab_by_path(&file).external.unwrap().version.unwrap();
    // Same text, new modification time: no prompt, the version follows.
    Harness::tick();
    std::fs::write(&file, "select 'b';").unwrap();
    h.check(CheckReason::WindowActivated);
    let workspace = h.workspace.clone();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| workspace.read(cx).external_checks_started()) > 0);
    h.cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(100));
    h.cx.run_until_parked();
    assert!(h.prompt().is_none());
    let after = h.tab_by_path(&file).external.unwrap().version.unwrap();
    assert_eq!(after.content_hash, before.content_hash);
    assert_ne!(after.modified_ns, before.modified_ns);
    // Other text on a clean tab: the dialog asks (Keep editor content / Load latest) without the unsaved warning.
    Harness::tick();
    std::fs::write(&file, "select 'changed';").unwrap();
    h.check(CheckReason::WindowActivated);
    h.wait_prompt();
    assert_eq!(h.prompt(), Some((PromptKind::Modified, PromptContext::Reload, false)));
    assert!(h.has("external-file-keep") && h.has("external-file-load") && !h.has("external-file-warning"));
    // Load latest: the text and the baseline are the file's; the tab is clean.
    h.click("external-file-load");
    let surface = h.active_surface();
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| surface.read(cx).sql(cx)) == "select 'changed';");
    assert!(!h.dirty(&id));
    assert_eq!(h.tab_by_path(&file).original_sql.as_deref(), Some("select 'changed';"));
    // Keep editor content: that version is not asked about again.
    h.edit(&surface, "select 'mine';");
    Harness::tick();
    std::fs::write(&file, "select 'other';").unwrap();
    h.check(CheckReason::WindowActivated);
    h.wait_prompt();
    assert_eq!(h.prompt(), Some((PromptKind::Modified, PromptContext::Reload, true)));
    assert!(h.has("external-file-warning"));
    h.click("external-file-keep");
    h.cx.run_until_parked();
    h.check(CheckReason::WindowActivated);
    std::thread::sleep(Duration::from_millis(100));
    h.cx.run_until_parked();
    assert!(h.prompt().is_none());
    assert_eq!(h.text(&surface), "select 'mine';");
}

#[gpui_kit::test]
fn deleted_file_rechecked_after_180ms_then_dialog(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let file = h.root.join("b.SQL");
    h.open_file(&file);
    h.wait_tabs(1);
    let id = h.tabs()[0].id.clone();
    // A file that comes back within 180 ms (an editor's atomic save) is not a deletion.
    std::fs::remove_file(&file).unwrap();
    let back = file.clone();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        std::fs::write(back, "select 'b';").unwrap();
    });
    h.check(CheckReason::TabActivated);
    std::thread::sleep(Duration::from_millis(400));
    h.cx.run_until_parked();
    writer.join().unwrap();
    assert!(h.prompt().is_none());
    // A file that stays away asks after the re-check.
    std::fs::remove_file(&file).unwrap();
    let started = Instant::now();
    h.check(CheckReason::WindowActivated);
    h.wait_prompt();
    assert!(started.elapsed() >= Duration::from_millis(180), "{:?}", started.elapsed());
    assert_eq!(h.prompt().map(|p| p.0), Some(PromptKind::Deleted));
    for selector in ["external-file-close", "external-file-keep", "external-file-save-as", "external-file-recreate"] {
        assert!(h.has(selector), "{selector}");
    }
    // Recreate writes the editor's text back (the file is expected to be missing).
    h.click("external-file-recreate");
    wait_until(&mut h.cx, |_| file.is_file());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "select 'b';");
    wait_until(&mut h.cx, |cx| {
        cx.update(|_, cx| {
            h.workspace
                .read(cx)
                .tab_store()
                .read(cx)
                .tab(&id)
                .and_then(|t| t.external.as_ref())
                .is_some_and(|l| !l.missing)
        })
    });
    // Keep editing: the missing file is acknowledged and not asked about again.
    std::fs::remove_file(&file).unwrap();
    h.check(CheckReason::WindowActivated);
    h.wait_prompt();
    h.click("external-file-keep");
    h.cx.run_until_parked();
    h.check(CheckReason::WindowActivated);
    std::thread::sleep(Duration::from_millis(300));
    h.cx.run_until_parked();
    assert!(h.prompt().is_none());
}

#[gpui_kit::test]
fn check_runs_on_tab_switch_and_window_focus_only(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    let (a, b) = (h.root.join("b.SQL"), h.root.join("alpha/a.sql"));
    h.open_file(&a);
    h.wait_tabs(1);
    h.open_file(&b);
    h.wait_tabs(2);
    let query = open_query(&mut h, "c1", "select 1");
    let query_id = h.cx.update(|_, cx| query.read(cx).tab_id().to_string());
    let count = |h: &mut Harness| h.cx.update(|_, cx| h.workspace.read(cx).external_checks_started());
    // Idle: no frame, timer or tick starts a check.
    let idle = count(&mut h);
    for _ in 0..20 {
        h.cx.executor().advance_clock(Duration::from_millis(500));
        h.cx.run_until_parked();
    }
    assert_eq!(count(&mut h), idle, "nothing polls");
    // A tab switch onto an external tab checks it; onto a query tab it does not.
    let ids: Vec<String> = h.tabs().iter().map(|t| t.id.clone()).collect();
    let (workspace, first) = (h.workspace.clone(), ids[0].clone());
    h.cx.update(|window, cx| workspace.update(cx, |w, cx| w.activate_tab(&first, window, cx)));
    h.cx.run_until_parked();
    assert_eq!(count(&mut h), idle + 1);
    let workspace = h.workspace.clone();
    h.cx.update(|window, cx| workspace.update(cx, |w, cx| w.activate_tab(&query_id, window, cx)));
    h.cx.run_until_parked();
    assert_eq!(count(&mut h), idle + 1);
    // The window regaining focus checks the tab in front (an external one only).
    h.check(CheckReason::WindowActivated);
    assert_eq!(count(&mut h), idle + 1, "a query tab has no file to check");
    let workspace = h.workspace.clone();
    let second = ids[1].clone();
    h.cx.update(|window, cx| workspace.update(cx, |w, cx| w.activate_tab(&second, window, cx)));
    h.cx.run_until_parked();
    h.check(CheckReason::WindowActivated);
    assert!(count(&mut h) >= idle + 2);
}

#[gpui_kit::test]
fn folders_and_filter_persist(cx: &mut TestAppContext) {
    let mut h = harness(cx);
    h.open_panel_with_root();
    let panel = h.panel();
    h.click("sql-files-filter");
    let dialog = h.cx.update(|_, cx| panel.read(cx).dialog().cloned()).expect("dialog");
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_text(" *.sql;*.ddl ", window, cx)));
    h.cx.update(|window, cx| dialog.update(cx, |d, cx| d.confirm(window, cx)));
    wait_until(&mut h.cx, |cx| cx.update(|_, cx| panel.read(cx).dialog().is_none()));
    // The stored rows are what a fresh store reads after the data dir is reopened.
    h.cx.update(|_, cx| cx.global_mut::<SettingsStore>().flush()).expect("flush");
    let reopened = SettingsStore::open(h.storage.clone(), services::runtime().unwrap()).expect("reopen");
    assert_eq!(reopened.get(SQL_FILE_FOLDERS), json!([path_str(&h.root)]));
    assert_eq!(reopened.get(SQL_FILE_FILTER), "*.sql;*.ddl");
    // Closing the panel unmounts it (like Vue's `v-if`); reopening loads the saved folder again.
    h.click("toolbar-sql-files");
    assert!(h.cx.update(|_, cx| panel.read(cx).folders().is_empty()));
    assert!(!h.cx.update(|_, cx| h.workspace.read(cx).right_panels().read(cx).is_open(RightPanel::SqlFile)));
    h.click("toolbar-sql-files");
    h.wait_scanned();
    assert_eq!(h.cx.update(|_, cx| panel.read(cx).folders().len()), 1);
    // Removing the folder forgets it.
    let root = path_str(&h.root);
    h.cx.update(|_, cx| panel.update(cx, |panel, cx| panel.remove_folder(&root, cx)));
    assert_eq!(h.setting(SQL_FILE_FOLDERS), json!([]));
    let _ = (&h.dir, ExternalChangeDecision::Keep);
}
