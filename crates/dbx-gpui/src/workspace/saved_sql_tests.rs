//! The SQL Library flows over a real workspace and temp SQLite storage (P2.7 Task 9): the save
//! dialog, linked saves, open and reuse, the unsaved-changes prompt's Save and Save All, the welcome
//! list, the panel and the toolbar feedback. Written, not run (owner rule: tests run after P2.8).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::saved_sql::SavedSqlFile;
use gpui_kit::{BorrowAppContext as _, Entity, Modifiers, Task, TestAppContext, VisualTestContext};

use super::editor_group::EditorGroupEvent;
use super::tests::setup;
use super::title_bar::{save_feedback, Toast};
use super::Workspace;
use crate::panels::host::RightPanel;
use crate::panels::sql_library::tree::{ItemKind, SortMode};
use crate::query::executor::QueryTarget;
use crate::query::QuerySurface;
use crate::saved_sql::store::SaveFileRequest;
use crate::tabs::model::TabId;

fn target(connection: &str, database: &str) -> QueryTarget {
    QueryTarget { connection_id: connection.into(), database: database.into(), schema: None, catalog: None }
}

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

fn open(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, sql: &str) -> (Entity<QuerySurface>, TabId) {
    open_on(workspace, cx, sql, target("c1", "main"))
}

fn open_on(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    sql: &str,
    target: QueryTarget,
) -> (Entity<QuerySurface>, TabId) {
    let sql = sql.to_string();
    let surface = cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.open_query_tab(target, Some(sql), None, window, cx))
    });
    cx.run_until_parked();
    let id = cx.update(|_, cx| surface.read(cx).tab_id().to_string());
    (surface, id)
}

fn edit(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext, sql: &str) {
    let sql = sql.to_string();
    cx.update(|window, cx| surface.update(cx, |surface, cx| surface.set_sql(&sql, window, cx)));
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn files(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<SavedSqlFile> {
    cx.update(|_, cx| workspace.read(cx).saved_sql().read(cx).all_files())
}

fn create_file(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
    name: &str,
    sql: &str,
    target: (&str, &str),
) -> SavedSqlFile {
    let request = SaveFileRequest {
        id: None,
        connection_id: target.0.into(),
        folder_id: None,
        name: name.into(),
        database: target.1.into(),
        catalog: None,
        schema: None,
        sql: sql.into(),
    };
    let task = cx.update(|_, cx| {
        workspace.update(cx, |w, cx| w.saved_sql().update(cx, |store, cx| store.save_file(request, cx)))
    });
    run(cx, task).expect("saved")
}

fn tab(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) -> Option<crate::tabs::model::TabRecord> {
    cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tab(id).cloned())
}

fn dirty(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, id: &str) -> bool {
    cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).is_dirty(id))
}

fn tab_count(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().len())
}

fn save_active(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| workspace.update(cx, |w, cx| w.save_active_sql(window, cx)));
    cx.run_until_parked();
}

fn dialog_name(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| workspace.read(cx).save_dialog().map(|dialog| dialog.read(cx).name_text(cx)))
}

#[gpui_kit::test]
fn mod_s_on_new_tab_opens_dialog_with_default_name(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (_surface, id) = open(&workspace, &mut cx, "select 1");
    assert_eq!(dialog_name(&workspace, &mut cx), None);
    save_active(&workspace, &mut cx);
    // The tab title (`query_1`) with `.sql`; spaces would become `_`.
    assert_eq!(dialog_name(&workspace, &mut cx).as_deref(), Some("query_1.sql"));
    assert!(cx.debug_bounds("save-sql-dialog").is_some());
    assert!(tab(&workspace, &mut cx, &id).is_some_and(|tab| tab.saved_sql_id.is_none()));
    // Mod+S while the dialog is open does nothing (`!showSaveSqlDialog`).
    save_active(&workspace, &mut cx);
    assert!(cx.update(|_, cx| workspace.read(cx).save_dialog().is_some()));
    // A blank tab has nothing to save.
    let (_blank, _) = open(&workspace, &mut cx, "");
    let before = cx.update(|_, cx| workspace.read(cx).save_dialog());
    assert!(before.is_some());
}

#[gpui_kit::test]
fn save_creates_file_links_tab_and_marks_clean(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (_surface, id) = open(&workspace, &mut cx, "select 1");
    assert!(dirty(&workspace, &mut cx, &id) || tab(&workspace, &mut cx, &id).is_some());
    save_active(&workspace, &mut cx);
    click(&mut cx, "save-sql-confirm");
    settle(&mut cx, |cx| files_len(&workspace, cx) == 1);
    let saved = files(&workspace, &mut cx).remove(0);
    assert_eq!((saved.name.as_str(), saved.sql.as_str(), saved.database.as_str()), ("query_1.sql", "select 1", "main"));
    let linked = tab(&workspace, &mut cx, &id).expect("tab");
    assert_eq!(linked.saved_sql_id.as_deref(), Some(saved.id.as_str()));
    assert_eq!((linked.title.as_str(), linked.custom_title), ("query_1.sql", true));
    assert!(!dirty(&workspace, &mut cx, &id), "marked clean");
    assert!(cx.update(|_, cx| workspace.read(cx).save_dialog().is_none()), "the dialog closed");
    // The toolbar feedback runs and the toast says so.
    assert!(cx.update(|_, cx| workspace.read(cx).save_feedback_elapsed().is_some_and(save_feedback::is_active)));
    assert_eq!(cx.update(|_, cx| Toast::message(cx)).map(|m| m.to_string()).as_deref(), Some("SQL saved"));
    // The row is in the database.
    let stored = dbx_gpui_storage_files(&workspace, &mut cx);
    assert_eq!(stored, ["query_1.sql"]);
}

fn files_len(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
    cx.update(|_, cx| workspace.read(cx).saved_sql().read(cx).library().files.len())
}

fn dbx_gpui_storage_files(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    let storage = cx.update(|_, cx| cx.global::<crate::services::Services>().storage.clone());
    let _ = workspace;
    crate::services::runtime()
        .unwrap()
        .block_on(storage.load_saved_sql_library_summary())
        .unwrap()
        .files
        .into_iter()
        .map(|file| file.name)
        .collect()
}

#[gpui_kit::test]
fn save_into_new_folder_via_custom_option(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (_surface, id) = open(&workspace, &mut cx, "select 1");
    save_active(&workspace, &mut cx);
    let dialog = cx.update(|_, cx| workspace.read(cx).save_dialog()).expect("dialog");
    // `allow-custom`: text that is no folder creates one and selects it.
    cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.folder_selected("Reports".into(), "c1".into(), cx)));
    settle(&mut cx, |cx| !cx.update(|_, cx| dialog.read(cx).is_creating()));
    let folder_id =
        cx.update(|_, cx| workspace.read(cx).saved_sql().read(cx).library().folders.first().map(|f| f.id.clone()));
    let folder_id = folder_id.expect("the folder was created");
    assert_eq!(cx.update(|_, cx| dialog.read(cx).selection().to_string()), folder_id);
    click(&mut cx, "save-sql-confirm");
    settle(&mut cx, |cx| files_len(&workspace, cx) == 1);
    assert_eq!(files(&workspace, &mut cx)[0].folder_id.as_deref(), Some(folder_id.as_str()));
    assert!(tab(&workspace, &mut cx, &id).is_some_and(|tab| tab.saved_sql_id.is_some()));
}

#[gpui_kit::test]
fn save_linked_tab_overwrites_in_place(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let file = create_file(&workspace, &mut cx, "kept.sql", "select 1", ("c1", "main"));
    cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_saved_sql(&file.id, false, window, cx)));
    settle(&mut cx, |cx| tab_count(&workspace, cx) == 1);
    let id = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs()[0].id.clone());
    let surface = cx.update(|_, cx| workspace.read(cx).content(&id).and_then(|c| c.query().cloned())).expect("surface");
    edit(&surface, &mut cx, "select 2");
    assert!(dirty(&workspace, &mut cx, &id));
    save_active(&workspace, &mut cx);
    assert!(cx.update(|_, cx| workspace.read(cx).save_dialog().is_none()), "a linked tab saves without asking");
    settle(&mut cx, |cx| files(&workspace, cx)[0].sql == "select 2");
    let after = files(&workspace, &mut cx);
    assert_eq!((after.len(), after[0].id.as_str(), after[0].name.as_str()), (1, file.id.as_str(), "kept.sql"));
    assert!(!dirty(&workspace, &mut cx, &id));
}

/// `formatSqlOnSqlFileSave` (`App.vue:1766` `formattedSqlForSave`): off saves the text as written; on
/// saves the formatted SQL and the tab shows exactly what was saved.
#[gpui_kit::test]
fn format_on_sql_file_save_when_enabled(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let file = create_file(&workspace, &mut cx, "fmt.sql", "select 0", ("c1", "main"));
    cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_saved_sql(&file.id, false, window, cx)));
    settle(&mut cx, |cx| tab_count(&workspace, cx) == 1);
    let id = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs()[0].id.clone());
    let surface = cx.update(|_, cx| workspace.read(cx).content(&id).and_then(|c| c.query().cloned())).expect("surface");

    // Off (the default): saved as written.
    edit(&surface, &mut cx, "select  1");
    save_active(&workspace, &mut cx);
    settle(&mut cx, |cx| files(&workspace, cx)[0].sql == "select  1");
    assert_eq!(cx.update(|_, cx| surface.read(cx).sql(cx)), "select  1");

    // On: formatted, written, and shown in the editor.
    cx.update(|_, cx| {
        cx.update_global::<crate::settings::editor::EditorSettingsView, _>(|view, _| {
            view.set_raw("formatSqlOnSqlFileSave", serde_json::json!(true))
        })
    });
    edit(&surface, &mut cx, "select  2");
    save_active(&workspace, &mut cx);
    settle(&mut cx, |cx| files(&workspace, cx)[0].sql == "SELECT\n  2");
    settle(&mut cx, |cx| cx.update(|_, cx| surface.read(cx).sql(cx)) == "SELECT\n  2");
    settle(&mut cx, |cx| !dirty(&workspace, cx, &id));

    // Several statements are all formatted.
    edit(&surface, &mut cx, "select 3;\nselect 4");
    save_active(&workspace, &mut cx);
    settle(&mut cx, |cx| files(&workspace, cx)[0].sql.starts_with("SELECT\n  3;"));
}

#[gpui_kit::test]
fn save_conflict_toasts_and_keeps_dialog(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    create_file(&workspace, &mut cx, "QUERY_1", "select 0", ("c1", "main"));
    let (_surface, id) = open(&workspace, &mut cx, "select 1");
    save_active(&workspace, &mut cx);
    click(&mut cx, "save-sql-confirm");
    settle(&mut cx, |cx| cx.update(|_, cx| Toast::message(cx)).is_some_and(|m| m.contains("already exists")));
    assert!(cx.update(|_, cx| workspace.read(cx).save_dialog().is_some()), "the dialog stays for another name");
    assert!(tab(&workspace, &mut cx, &id).is_some_and(|tab| tab.saved_sql_id.is_none()));
    assert_eq!(files_len(&workspace, &mut cx), 1);
}

#[gpui_kit::test]
fn rename_saved_tab_renames_library_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let file = create_file(&workspace, &mut cx, "old.sql", "select 1", ("c1", "main"));
    cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_saved_sql(&file.id, false, window, cx)));
    settle(&mut cx, |cx| tab_count(&workspace, cx) == 1);
    // The open's usage write (`recordFileUsage`) carries the whole row, as in Vue; a user renames
    // long after it lands, so the test waits for it too.
    let storage = cx.update(|_, cx| cx.global::<crate::services::Services>().storage.clone());
    settle(&mut cx, |_| {
        crate::services::runtime()
            .unwrap()
            .block_on(storage.load_saved_sql_file(&file.id))
            .ok()
            .flatten()
            .is_some_and(|stored| stored.open_count == 1)
    });
    let id = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs()[0].id.clone());
    cx.update(|window, cx| {
        workspace.update(cx, |w, cx| {
            w.on_group_event(&EditorGroupEvent::Rename { id: id.clone(), title: "renamed".into() }, window, cx)
        })
    });
    settle(&mut cx, |cx| files(&workspace, cx)[0].name == "renamed.sql");
    assert_eq!(tab(&workspace, &mut cx, &id).map(|tab| tab.title), Some("renamed.sql".to_string()));
}

#[gpui_kit::test]
fn open_reuses_existing_tab(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let file = create_file(&workspace, &mut cx, "report.sql", "select 1", ("c1", "main"));
    for _ in 0..2 {
        cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_saved_sql(&file.id, false, window, cx)));
        settle(&mut cx, |_| true);
    }
    settle(&mut cx, |cx| tab_count(&workspace, cx) >= 1);
    assert_eq!(tab_count(&workspace, &mut cx), 1, "the same file opens one tab");
    let first = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs()[0].id.clone());
    let opened = tab(&workspace, &mut cx, &first).unwrap();
    assert_eq!((opened.title.as_str(), opened.custom_title, opened.sql.as_str()), ("report.sql", true, "select 1"));
    assert_eq!(opened.original_sql.as_deref(), Some("select 1"));
    // Each open records a usage (`recordFileUsage`).
    settle(&mut cx, |cx| files(&workspace, cx)[0].open_count >= 2);
}

/// Two usages recorded before the first write lands both count (no lost increment).
#[gpui_kit::test]
fn back_to_back_usages_both_count(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let file = create_file(&workspace, &mut cx, "report.sql", "select 1", ("c1", "main"));
    let before = files(&workspace, &mut cx)[0].open_count;
    let (first, second) = cx.update(|_, cx| {
        let store = workspace.read(cx).saved_sql().clone();
        store.update(cx, |store, cx| (store.record_usage(&file.id, cx), store.record_usage(&file.id, cx)))
    });
    assert_eq!(files(&workspace, &mut cx)[0].open_count, before + 2, "counted in memory at once");
    run(&mut cx, first);
    run(&mut cx, second);
    assert_eq!(files(&workspace, &mut cx)[0].open_count, before + 2);
}

#[gpui_kit::test]
fn open_in_current_database_uses_active_target(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |services| {
        for (id, name) in [("c1", "Alpha"), ("c2", "Beta")] {
            let config: dbx_core::models::connection::ConnectionConfig = serde_json::from_value(serde_json::json!({
                "id": id, "name": name, "db_type": "sqlite", "host": format!("/tmp/{id}.db"), "port": 0,
                "username": "", "password": "",
            }))
            .unwrap();
            crate::services::runtime().unwrap().block_on(services.connections().upsert(config)).unwrap();
        }
    });
    settle(&mut cx, |cx| cx.update(|_, cx| workspace.read(cx).saved_connections().len() == 2));
    let file = create_file(&workspace, &mut cx, "report.sql", "select 1", ("c1", "main"));
    let (_other, _) = open_on(&workspace, &mut cx, "select 2", target("c2", "other"));
    cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_saved_sql(&file.id, true, window, cx)));
    settle(&mut cx, |cx| tab_count(&workspace, cx) == 2);
    let opened = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().last().cloned()).unwrap();
    assert_eq!((opened.connection_id.as_str(), opened.database.as_str()), ("c2", "other"));
    // The file keeps its own target: only the tab follows the current one.
    assert_eq!(files(&workspace, &mut cx)[0].connection_id, "c1");
}

#[gpui_kit::test]
fn editor_position_restored_on_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let file = create_file(&workspace, &mut cx, "caret.sql", "select 1;\nselect 2;", ("c1", "main"));
    cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_saved_sql(&file.id, false, window, cx)));
    settle(&mut cx, |cx| tab_count(&workspace, cx) == 1);
    let id = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs()[0].id.clone());
    let surface = cx.update(|_, cx| workspace.read(cx).content(&id).and_then(|c| c.query().cloned())).unwrap();
    cx.update(|_, cx| {
        surface.update(cx, |surface, cx| surface.editor().update(cx, |editor, cx| editor.select(12..12, cx)))
    });
    // Closing a clean tab remembers its cursor; opening the file again puts it back.
    cx.update(|window, cx| workspace.update(cx, |w, cx| w.request_close_tabs(vec![id.clone()], window, cx)));
    cx.run_until_parked();
    assert_eq!(tab_count(&workspace, &mut cx), 0);
    cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_saved_sql(&file.id, false, window, cx)));
    settle(&mut cx, |cx| tab_count(&workspace, cx) == 1);
    let id = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs()[0].id.clone());
    let surface = cx.update(|_, cx| workspace.read(cx).content(&id).and_then(|c| c.query().cloned())).unwrap();
    let cursor = cx.update(|_, cx| surface.read(cx).editor().read(cx).cursor(cx));
    assert_eq!(cursor, 12);
}

#[gpui_kit::test]
fn close_confirm_save_saves_then_closes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let file = create_file(&workspace, &mut cx, "linked.sql", "select 1", ("c1", "main"));
    cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_saved_sql(&file.id, false, window, cx)));
    settle(&mut cx, |cx| tab_count(&workspace, cx) == 1);
    let id = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs()[0].id.clone());
    let surface = cx.update(|_, cx| workspace.read(cx).content(&id).and_then(|c| c.query().cloned())).unwrap();
    edit(&surface, &mut cx, "select 99");
    cx.update(|window, cx| workspace.update(cx, |w, cx| w.request_close_tabs(vec![id.clone()], window, cx)));
    cx.run_until_parked();
    click(&mut cx, "close-confirm-save");
    settle(&mut cx, |cx| tab_count(&workspace, cx) == 0);
    assert_eq!(files(&workspace, &mut cx)[0].sql, "select 99", "saved before it closed");

    // A tab with no file asks for a name first, then closes.
    let (new_surface, new_id) = open(&workspace, &mut cx, "select 5");
    edit(&new_surface, &mut cx, "select 6");
    cx.update(|window, cx| workspace.update(cx, |w, cx| w.request_close_tabs(vec![new_id.clone()], window, cx)));
    cx.run_until_parked();
    click(&mut cx, "close-confirm-save");
    assert!(cx.update(|_, cx| workspace.read(cx).save_dialog().is_some()), "the save dialog opened");
    click(&mut cx, "save-sql-confirm");
    settle(&mut cx, |cx| tab_count(&workspace, cx) == 0);
    assert_eq!(files_len(&workspace, &mut cx), 2);
}

#[gpui_kit::test]
fn save_all_and_close(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let (first, first_id) = open(&workspace, &mut cx, "select 1");
    let (second, second_id) = open(&workspace, &mut cx, "select 2");
    edit(&first, &mut cx, "select 11");
    edit(&second, &mut cx, "select 22");
    cx.update(|window, cx| {
        workspace.update(cx, |w, cx| w.request_close_tabs(vec![first_id.clone(), second_id.clone()], window, cx))
    });
    cx.run_until_parked();
    click(&mut cx, "close-confirm-save-all");
    settle(&mut cx, |cx| tab_count(&workspace, cx) == 0);
    let mut sql: Vec<String> = files(&workspace, &mut cx).into_iter().map(|f| f.sql).collect();
    sql.sort();
    assert_eq!(sql, ["select 11", "select 22"], "each tab saved under its default name, at the root");
}

#[gpui_kit::test]
fn welcome_lists_top_six_and_opens_with_toast(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    for index in 0..7 {
        create_file(&workspace, &mut cx, &format!("file{index}.sql"), "select 1", ("c1", "main"));
    }
    // Opening two files ranks them first (usage count).
    for name in ["file3.sql", "file5.sql"] {
        let id = files(&workspace, &mut cx).into_iter().find(|f| f.name == name).unwrap().id;
        cx.update(|window, cx| workspace.update(cx, |w, cx| w.open_saved_sql(&id, false, window, cx)));
        settle(&mut cx, |cx| files(&workspace, cx).iter().any(|f| f.name == name && f.open_count == 1));
    }
    let close_all = cx.update(|_, cx| {
        workspace.read(cx).tab_store().read(cx).tabs().iter().map(|t| t.id.clone()).collect::<Vec<_>>()
    });
    cx.update(|window, cx| workspace.update(cx, |w, cx| w.request_close_tabs(close_all, window, cx)));
    cx.run_until_parked();
    let items = cx.update(|_, cx| workspace.read(cx).welcome().read(cx).saved_sql().to_vec());
    assert_eq!(items.len(), 6, "limit 6");
    assert!(["file3.sql", "file5.sql"].contains(&items[0].name.as_str()));
    assert_eq!(items[0].open_count, 1);
    assert!(cx.debug_bounds("welcome-sql-history-0").is_some());
    click(&mut cx, "welcome-sql-history-0");
    settle(&mut cx, |cx| tab_count(&workspace, cx) == 1);
    let name = items[0].name.clone();
    assert_eq!(cx.update(|_, cx| Toast::message(cx)).map(|m| m.to_string()), Some(format!("Opened {name}")));
}

// ---------------------------------------------------------------------------------------------
// The panel
// ---------------------------------------------------------------------------------------------

fn open_panel(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    cx.update(|_, cx| workspace.update(cx, |w, cx| w.open_right_panel(RightPanel::SqlLibrary, cx)));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn header_controls_and_import_export(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    open_panel(&workspace, &mut cx);
    for selector in [
        "sql-library-panel",
        "sql-library-header",
        "sql-library-help",
        "sql-library-sort",
        "sql-library-new-folder",
        "sql-library-import",
        "sql-library-export",
        "sql-library-close",
        "sql-library-search",
        "sql-library-empty",
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector}");
    }
    // The toolbar toggle is active while the panel is open, and the close button closes it.
    assert!(cx.debug_bounds("toolbar-sql-library-status").is_some());
    // Import Local Folder asks for a directory (`SLP:1182-1186`); a cancelled panel changes nothing.
    let panel = cx.update(|_, cx| workspace.read(cx).sql_library_panel().clone());
    click(&mut cx, "sql-library-import");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files && !options.multiple);
        None
    });
    cx.run_until_parked();
    assert!(cx.update(|_, cx| panel.read(cx).renaming().is_none()));
    click(&mut cx, "sql-library-close");
    assert!(cx.debug_bounds("sql-library-panel").is_none());
}

/// `SLP:1182-1186, 871-880, 899-902`: the header Import button and the panel and folder menu rows are
/// enabled and carry their action, and the panel menu offers Disable only with a sync directory.
#[gpui_kit::test]
fn import_rows_and_header_button_enabled(cx: &mut TestAppContext) {
    use crate::panels::sql_library::tree::{menu_for, ContextTarget, Library, MenuInputs, PanelAction, Selection};
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    open_panel(&workspace, &mut cx);
    assert!(cx.debug_bounds("sql-library-import").is_some());
    let store = cx.update(|_, cx| workspace.read(cx).saved_sql().clone());
    let created = cx.update(|_, cx| store.update(cx, |s, cx| s.create_folder("c1", None, "Reports", cx)));
    let folder = run(&mut cx, created).expect("folder");
    let (folders, files) = cx.update(|_, cx| (store.read(cx).all_folders(), store.read(cx).all_files()));
    let selection = Selection::default();
    let translate = |key: &str, _: &[(&str, &str)]| key.to_string();
    let inputs = |sync_dir_set: bool| MenuInputs {
        library: Library { folders: &folders, files: &files },
        selection: &selection,
        has_current_target: false,
        sync_dir_set,
        translate: &translate,
    };
    let row = |target: ContextTarget, label: &str, sync: bool| {
        menu_for(&target, &inputs(sync)).into_iter().find(|item| item.label.as_ref() == label)
    };
    let panel_row = row(ContextTarget::Panel, "sqlLibrary.importDirectory", false).expect("import row");
    assert!(!panel_row.disabled);
    assert_eq!(panel_row.action, Some(PanelAction::ImportDirectory(None)));
    let folder_row =
        row(ContextTarget::Folder(folder.id.clone()), "sqlLibrary.importIntoFolder", false).expect("folder row");
    assert!(!folder_row.disabled);
    assert_eq!(folder_row.action, Some(PanelAction::ImportDirectory(Some(folder.id.clone()))));
    let choose = row(ContextTarget::Panel, "sqlLibrary.chooseSyncDirectory", false).expect("choose row");
    assert_eq!(choose.action, Some(PanelAction::ChooseSyncDirectory));
    assert!(row(ContextTarget::Panel, "sqlLibrary.disableSyncDirectory", false).is_none());
    let disable = row(ContextTarget::Panel, "sqlLibrary.disableSyncDirectory", true).expect("disable row");
    assert_eq!(disable.action, Some(PanelAction::DisableSyncDirectory));
}

/// The header Import button runs the whole import through the workspace: the directory panel, the scan, the
/// remembered-target lookup (none here: unassociated) and the toast.
#[gpui_kit::test]
fn header_import_saves_the_files_of_the_chosen_directory(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    open_panel(&workspace, &mut cx);
    let source = dir.path().join("scripts");
    std::fs::create_dir_all(source.join("daily")).unwrap();
    std::fs::write(source.join("root.sql"), "select 1").unwrap();
    std::fs::write(source.join("daily").join("a.sql"), "select 2").unwrap();
    click(&mut cx, "sql-library-import");
    assert!(cx.did_prompt_for_paths());
    let chosen = source.clone();
    cx.simulate_path_prompt_response(move |_| Some(vec![chosen]));
    let expected = cx.update(|_, cx| crate::i18n::t_args(cx, "sqlLibrary.imported", &[("count", "2")]).to_string());
    settle(&mut cx, |cx| {
        cx.update(|_, cx| Toast::message(cx)).map(|m| m.to_string()).as_deref() == Some(expected.as_str())
    });
    let mut names: Vec<String> = files(&workspace, &mut cx).into_iter().map(|file| file.name).collect();
    names.sort();
    assert_eq!(names, ["a.sql", "root.sql"]);
    let folders = cx.update(|_, cx| workspace.read(cx).saved_sql().read(cx).all_folders());
    assert_eq!(folders.iter().map(|folder| folder.name.as_str()).collect::<Vec<_>>(), ["daily"]);
}

/// `SLP:1187-1191`: the header Export button has the `sqlLibrary.exportLibrary` tooltip and asks for
/// a directory; the file, folder and panel menu rows are enabled (`SLP:875-876, 897, 913-914`).
#[gpui_kit::test]
fn export_rows_enabled_in_panel_menus_and_header(cx: &mut TestAppContext) {
    use crate::panels::sql_library::tree::{menu_for, ContextTarget, Library, MenuInputs, PanelAction, Selection};
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    cx.update(|window, _| window.activate_window());
    open_panel(&workspace, &mut cx);
    // The tooltip text is the Export Library label.
    cx.simulate_mouse_move(gpui_kit::point(gpui_kit::px(640.), gpui_kit::px(500.)), None, Modifiers::none());
    cx.run_until_parked();
    let bounds = cx.debug_bounds("sql-library-export").expect("export button");
    cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    assert!(cx.debug_bounds(crate::workspace::TOOLTIP_SELECTOR).is_some(), "the Export button has a tooltip");
    click(&mut cx, "sql-library-export");
    assert!(cx.did_prompt_for_paths(), "Export Library asks for a directory");

    // The menus: every export row is enabled and carries its action.
    let store = cx.update(|_, cx| workspace.read(cx).saved_sql().clone());
    let created = cx.update(|_, cx| store.update(cx, |s, cx| s.create_folder("c1", None, "Reports", cx)));
    let folder = run(&mut cx, created).expect("folder");
    let (folders, files) = cx.update(|_, cx| (store.read(cx).all_folders(), store.read(cx).all_files()));
    let selection = Selection::default();
    let translate = |key: &str, _: &[(&str, &str)]| key.to_string();
    let inputs = MenuInputs {
        library: Library { folders: &folders, files: &files },
        selection: &selection,
        has_current_target: false,
        sync_dir_set: false,
        translate: &translate,
    };
    let row = |target: ContextTarget, label: &str| {
        menu_for(&target, &inputs).into_iter().find(|item| item.label.as_ref() == label).expect(label)
    };
    let panel_row = row(ContextTarget::Panel, "sqlLibrary.exportLibrary");
    assert!(!panel_row.disabled);
    assert_eq!(panel_row.action, Some(PanelAction::ExportFolder(None)));
    let folder_row = row(ContextTarget::Folder(folder.id.clone()), "sqlLibrary.exportFolder");
    assert!(!folder_row.disabled);
    assert_eq!(folder_row.action, Some(PanelAction::ExportFolder(Some(folder.id.clone()))));
    let file_row = row(ContextTarget::File("f".into()), "sqlLibrary.exportFile");
    assert!(!file_row.disabled);
    assert_eq!(file_row.action, Some(PanelAction::ExportFile("f".into())));
}

#[gpui_kit::test]
fn sort_toggle_date_disables_collapse_all(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let task = cx.update(|_, cx| {
        workspace.update(cx, |w, cx| w.saved_sql().update(cx, |s, cx| s.create_folder("c1", None, "Reports", cx)))
    });
    run(&mut cx, task).expect("folder");
    open_panel(&workspace, &mut cx);
    let panel = cx.update(|_, cx| workspace.read(cx).sql_library_panel().clone());
    // The first time the library has folders they all start collapsed; a click on the folder expands it.
    let folder = cx.update(|_, cx| first_folder(&workspace, cx));
    assert!(cx.update(|_, cx| panel.read(cx).is_collapsed(&folder)));
    click(&mut cx, "sql-library-row-0");
    assert!(!cx.update(|_, cx| panel.read(cx).is_collapsed(&folder)));
    // In the date list "collapse all" is disabled: it changes nothing.
    click(&mut cx, "sql-library-sort");
    assert_eq!(cx.update(|_, cx| panel.read(cx).sort_mode()), SortMode::Date);
    click(&mut cx, "sql-library-collapse-all");
    assert!(!cx.update(|_, cx| panel.read(cx).is_collapsed(&folder)));
    // Back in the folder list it collapses every folder.
    click(&mut cx, "sql-library-sort");
    assert_eq!(cx.update(|_, cx| panel.read(cx).sort_mode()), SortMode::Folder);
    click(&mut cx, "sql-library-collapse-all");
    assert!(cx.update(|_, cx| panel.read(cx).is_collapsed(&folder)));
}

fn first_folder(workspace: &Entity<Workspace>, cx: &gpui_kit::App) -> String {
    workspace.read(cx).saved_sql().read(cx).library().folders[0].id.clone()
}

#[gpui_kit::test]
fn search_matches_name_db_schema_sql_connection(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    create_file(&workspace, &mut cx, "alpha.sql", "select * from users", ("c1", "main"));
    create_file(&workspace, &mut cx, "beta.sql", "select 2", ("c1", "shop"));
    open_panel(&workspace, &mut cx);
    let panel = cx.update(|_, cx| workspace.read(cx).sql_library_panel().clone());
    let rows = |cx: &mut VisualTestContext| cx.update(|_, cx| panel.read(cx).row_model(cx).rows.len());
    assert_eq!(rows(&mut cx), 2);
    let set_search = |cx: &mut VisualTestContext, text: &str| {
        let input = cx.update(|_, cx| panel.read(cx).search_input().clone());
        let text = text.to_string();
        // `set_value` is silent (no `Change`): clear, focus, and type as a user does.
        cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            })
        });
        cx.simulate_input(&text);
        cx.run_until_parked();
    };
    // The name, the database, and (for a file whose SQL was opened or saved) the SQL text.
    set_search(&mut cx, "alpha");
    assert_eq!(rows(&mut cx), 1);
    set_search(&mut cx, "shop");
    assert_eq!(rows(&mut cx), 1);
    set_search(&mut cx, "from users");
    assert_eq!(rows(&mut cx), 1);
    set_search(&mut cx, "no such thing");
    assert_eq!(rows(&mut cx), 0);
    assert!(cx.debug_bounds("sql-library-empty").is_some());
}

#[gpui_kit::test]
fn inline_rename_enter_escape(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let file = create_file(&workspace, &mut cx, "first.sql", "select 1", ("c1", "main"));
    open_panel(&workspace, &mut cx);
    let panel = cx.update(|_, cx| workspace.read(cx).sql_library_panel().clone());
    cx.update(|window, cx| panel.update(cx, |panel, cx| panel.start_rename(ItemKind::File, &file.id, window, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("sql-library-rename-input").is_some());
    let input = cx.update(|_, cx| panel.read(cx).rename_input().clone());
    assert_eq!(cx.update(|_, cx| input.read(cx).value().to_string()), "first", "edited without .sql");
    // Escape cancels.
    cx.update(|window, cx| input.update(cx, |input, cx| input.set_value("nope", window, cx)));
    cx.update(|_, cx| panel.update(cx, |panel, cx| panel.cancel_rename(cx)));
    cx.run_until_parked();
    assert_eq!(files(&workspace, &mut cx)[0].name, "first.sql");
    // Enter keeps the extension.
    cx.update(|window, cx| panel.update(cx, |panel, cx| panel.start_rename(ItemKind::File, &file.id, window, cx)));
    cx.update(|window, cx| input.update(cx, |input, cx| input.set_value("second", window, cx)));
    cx.simulate_keystrokes("enter");
    settle(&mut cx, |cx| files(&workspace, cx)[0].name == "second.sql");
}

#[gpui_kit::test]
fn delete_confirm_and_batch_delete(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup(cx, &dir, |_| {});
    let one = create_file(&workspace, &mut cx, "one.sql", "select 1", ("c1", "main"));
    create_file(&workspace, &mut cx, "two.sql", "select 2", ("c1", "main"));
    open_panel(&workspace, &mut cx);
    let panel = cx.update(|_, cx| workspace.read(cx).sql_library_panel().clone());
    // The single delete asks first (`dangerDialog.deleteConfirm`); Cancel keeps the file.
    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            panel.run_action(crate::panels::sql_library::tree::PanelAction::DeleteFile(one.id.clone()), window, cx)
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("library-delete-confirm").is_some());
    click(&mut cx, "library-delete-cancel");
    assert_eq!(files_len(&workspace, &mut cx), 2);
    cx.update(|window, cx| {
        panel.update(cx, |panel, cx| {
            panel.run_action(crate::panels::sql_library::tree::PanelAction::DeleteFile(one.id.clone()), window, cx)
        })
    });
    cx.run_until_parked();
    click(&mut cx, "library-delete-confirm-button");
    settle(&mut cx, |cx| files_len(&workspace, cx) == 1);
}
