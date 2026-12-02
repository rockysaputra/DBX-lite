//! SQLite backup and restore from the connection menu (P3.2 Task 8).
//!
//! | step | Vue |
//! |---|---|
//! | visibility | `canBackupSqliteDatabase` `CM:186-190`; Restore only with an enabled SSH layer `CM:233` |
//! | backup | `backupSqliteDatabase` `CM:192-215`: save panel, in-progress toast (2000), `ensureConnected` unless `:memory:`, backend, success (3000) or failed (5000) |
//! | restore | `restoreSqliteDatabase` `CM:227-249`: open panel, in-progress toast (2000), `ensureConnected`, backend, success or failed |
//!
//! GPUI's panels have no file-type filters (`parity-gaps.md`). A cancelled panel does nothing.

use std::path::PathBuf;
use std::time::Duration;

use dbx_core::models::connection::{ConnectionConfig, TransportLayerConfig};
use gpui_kit::{App, Context, PathPromptOptions, Window};

use super::super::Workspace;
use crate::i18n::t_args;
use crate::objects::sidebar::default_sqlite_backup_file_name;
use crate::services::{self, Services};
use crate::sidebar::node::TreeNode;
use crate::workspace::title_bar::Toast;

const IN_PROGRESS_MS: u64 = 2_000;
const SUCCESS_MS: u64 = 3_000;
const FAILURE_MS: u64 = 5_000;

fn toast(key: &str, args: &[(&str, &str)], ms: u64, cx: &mut App) {
    Toast::show(t_args(cx, key, args), Duration::from_millis(ms), cx);
}

/// `sqliteBackupSourcePath` (`connectionFile.ts:57-61`): the trimmed host of a SQLite connection.
fn backup_source(config: &ConnectionConfig) -> Option<String> {
    if config.db_type.as_str() != "sqlite" {
        return None;
    }
    let host = config.host.trim();
    (!host.is_empty()).then(|| host.to_string())
}

/// `isMemorySqlitePath` (`connectionFile.ts:53-55`).
fn is_memory_path(path: &str) -> bool {
    path.trim().eq_ignore_ascii_case(":memory:")
}

/// Whether an enabled SSH layer sits on the connection (`CM:233-234`).
fn uses_ssh(config: &ConnectionConfig) -> bool {
    config.transport_layers.iter().any(|layer| layer.enabled() && matches!(layer, TransportLayerConfig::Ssh(_)))
}

/// Where the save panel opens: Downloads, else the home directory.
fn panel_directory() -> PathBuf {
    dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."))
}

impl Workspace {
    /// `backupSqliteDatabase`.
    pub(super) fn run_sqlite_backup(&mut self, node: TreeNode, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        let Some(config) = self.saved_config(&connection_id) else { return };
        let Some(source) = backup_source(&config) else { return };
        let receiver = cx.prompt_for_new_path(&panel_directory(), Some(&default_sqlite_backup_file_name(&config)));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(destination))) = receiver.await else { return };
            let ready = this.update(cx, |this, cx| {
                toast("contextMenu.backupSqliteDatabaseInProgress", &[], IN_PROGRESS_MS, cx);
                this.executor_for(cx)
            });
            let Ok(executor) = ready else { return };
            let result = async {
                if !is_memory_path(&source) {
                    executor.ensure_connected(&connection_id).await?;
                }
                let state = cx.update(|cx| cx.global::<Services>().state.clone());
                let destination = destination.to_string_lossy().into_owned();
                let id = connection_id.clone();
                let task = services::runtime()?.spawn(async move {
                    dbx_app::sqlite_backup::backup_sqlite_database(&state, &id, destination).await
                });
                task.await.map_err(|error| error.to_string())?
            }
            .await;
            cx.update(|cx| match result {
                Ok(()) => toast("contextMenu.backupSqliteDatabaseSuccess", &[], SUCCESS_MS, cx),
                Err(message) => {
                    toast("contextMenu.backupSqliteDatabaseFailed", &[("message", &message)], FAILURE_MS, cx)
                }
            });
        })
        .detach();
    }

    /// `restoreSqliteDatabase`. Nothing happens without an enabled SSH layer (`CM:233-234`).
    pub(super) fn run_sqlite_restore(&mut self, node: TreeNode, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        let Some(config) = self.saved_config(&connection_id) else { return };
        if !uses_ssh(&config) {
            return;
        }
        let receiver =
            cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else { return };
            let Some(source) = paths.into_iter().next() else { return };
            let ready = this.update(cx, |this, cx| {
                toast("contextMenu.restoreSqliteDatabaseInProgress", &[], IN_PROGRESS_MS, cx);
                this.executor_for(cx)
            });
            let Ok(executor) = ready else { return };
            let result = async {
                executor.ensure_connected(&connection_id).await?;
                let state = cx.update(|cx| cx.global::<Services>().state.clone());
                let source = source.to_string_lossy().into_owned();
                let id = connection_id.clone();
                let task = services::runtime()?
                    .spawn(async move { dbx_app::sqlite_backup::restore_sqlite_database(&state, &id, &source).await });
                task.await.map_err(|error| error.to_string())?
            }
            .await;
            cx.update(|cx| match result {
                Ok(()) => toast("contextMenu.restoreSqliteDatabaseSuccess", &[], SUCCESS_MS, cx),
                Err(message) => {
                    toast("contextMenu.restoreSqliteDatabaseFailed", &[("message", &message)], FAILURE_MS, cx)
                }
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use dbx_core::models::connection::ConnectionConfig;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use serde_json::json;

    use crate::objects::sidebar::{ActionOrigin, ObjectAction};
    use crate::query::query_surface::tests::wait_until;
    use crate::services;
    use crate::sidebar::node::{NodeType, TreeNode};
    use crate::workspace::title_bar::Toast;
    use crate::workspace::Workspace;

    fn harness(cx: &mut TestAppContext, dir: &tempfile::TempDir) -> (Entity<Workspace>, VisualTestContext) {
        let file = dir.path().join("shop.db");
        rusqlite::Connection::open(&file)
            .unwrap()
            .execute_batch("CREATE TABLE t(id integer primary key); INSERT INTO t VALUES (1), (2);")
            .unwrap();
        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": "c1", "name": "Shop", "db_type": "sqlite", "host": file.to_string_lossy(), "port": 0,
            "username": "", "password": "",
        }))
        .unwrap();
        let (workspace, mut cx) = crate::workspace::tests::setup(cx, dir, |services| {
            services::runtime().unwrap().block_on(services.connections().upsert(config)).unwrap();
        });
        wait_until(&mut cx, |cx| cx.update(|_, cx| workspace.read(cx).saved_connections().len() == 1));
        cx.update(|window, _| window.activate_window());
        (workspace, cx)
    }

    fn act(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, action: ObjectAction) {
        let mut node = TreeNode::new("c1", "Shop", NodeType::Connection);
        node.connection_id = Some("c1".into());
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.on_object_action(action, node.clone(), vec![node], ActionOrigin::Sidebar, window, cx)
            })
        });
        cx.run_until_parked();
    }

    fn toast_text(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string()))
    }

    #[gpui_kit::test]
    fn backup_cancelled_panel_does_nothing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = harness(cx, &dir);
        act(&workspace, &mut cx, ObjectAction::BackupSqlite);
        assert!(cx.did_prompt_for_new_path(), "the save panel opens");
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        assert_eq!(toast_text(&mut cx), None, "no toast after a cancelled panel");
        assert!(!dir.path().join("shop.backup.db").exists());
    }

    #[gpui_kit::test]
    fn backup_copies_the_file_and_toasts_success(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = harness(cx, &dir);
        act(&workspace, &mut cx, ObjectAction::BackupSqlite);
        let destination = dir.path().join("shop.backup.db");
        let chosen = destination.clone();
        cx.simulate_new_path_selection(move |_| Some(chosen.clone()));
        let expected = cx.update(|_, cx| crate::i18n::t(cx, "contextMenu.backupSqliteDatabaseSuccess").to_string());
        wait_until(&mut cx, |cx| toast_text(cx).as_deref() == Some(expected.as_str()));
        let copy = rusqlite::Connection::open(&destination).unwrap();
        let count: i64 = copy.query_row("SELECT COUNT(*) FROM t", [], |row| row.get(0)).unwrap();
        assert_eq!(count, 2);
    }

    #[gpui_kit::test]
    fn restore_without_ssh_does_nothing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = harness(cx, &dir);
        act(&workspace, &mut cx, ObjectAction::RestoreSqlite);
        assert!(!cx.did_prompt_for_paths(), "Restore is offered only over SSH (`CM:233`)");
    }
}
