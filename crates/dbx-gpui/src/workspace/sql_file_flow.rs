//! Execute SQL File's entry points (P3.8 Task 2): `AppDialogs.vue:279`'s always-mounted
//! `SqlFileExecutionDialog` and `useDialogSources.ts:186-207`'s prefill.
//!
//! - The toolbar's More → "Execute SQL File" (`TB:443-450`) opens it with the last prefill (R3).
//! - The sidebar's "Execute SQL File" (`STR:60-66`) and the SQL Files panel's "Execute SQL file"
//!   (`SFP:273-280`) set `sqlFileSource`: a new prefill.
//! - A `.sql` file too large for the editor opens it with a toast (`LSF:17-31`), from both open
//!   paths (`SFP:258-265`, `App.vue:2123-2126`).
//!
//! The dialog entity is created once and kept: a run keeps going after "Run in background" and a
//! reopen shows it (Review Focus 3). Closing clears the prefilled file only (`DS:205-207`).

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{prelude::*, AnyWindowHandle, App, Context, Entity, Subscription, Window};

use super::title_bar::Toast;
use super::Workspace;
use crate::i18n::t_args;
use crate::panels::sql_files::model::{format_sql_file_size, is_sql_file_path};
use crate::services::Services;
use crate::sidebar::layout::SidebarLayout;
use crate::sql_file_dialog::backend::{AppSqlFileBackend, SqlFileBackend, SqlFileTestBackend};
use crate::sql_file_dialog::model::SqlFilePrefill;
use crate::sql_file_dialog::view::{SqlFileDialog, SqlFileDialogEvent, SQL_FILE_DIALOG_WIDTH};
use crate::workspace::metrics::ds_px;

/// `toast(.., 6000)` of `sqlFile.largeFileExecutionOpened`.
const LARGE_FILE_TOAST_MS: u64 = 6_000;
/// `toast(.., 5000)`.
const FAILURE_TOAST_MS: u64 = 5_000;

/// The workspace's SQL-file state.
#[derive(Default)]
pub struct SqlFileFlow {
    dialog: Option<Entity<SqlFileDialog>>,
    /// `sqlFilePrefillConnectionId` / `Database` / `FilePath` (`DS:13-16`).
    last_prefill: SqlFilePrefill,
    _subscription: Option<Subscription>,
    /// The window the dialog was opened in, so a connection list change can reach it.
    window: Option<AnyWindowHandle>,
}

impl Workspace {
    /// The dialog, once opened.
    pub fn sql_file_dialog(&self) -> Option<&Entity<SqlFileDialog>> {
        self.sql_file.dialog.as_ref()
    }

    /// The prefill the next toolbar open uses (R3).
    pub fn last_sql_file_prefill(&self) -> &SqlFilePrefill {
        &self.sql_file.last_prefill
    }

    /// The test seam when set, else the app's backend (`None` without services).
    fn sql_file_backend(&self, cx: &App) -> Option<Rc<dyn SqlFileBackend>> {
        if let Some(test) = cx.try_global::<SqlFileTestBackend>() {
            return Some(test.0.clone());
        }
        let services = cx.try_global::<Services>()?.clone();
        Some(Rc::new(AppSqlFileBackend::new(self.executor_for(cx), services)))
    }

    /// `showSqlFileDialog = true`: `prefill` is a `sqlFileSource` (the sidebar, the SQL Files panel,
    /// a too-large file) and replaces the last one; `None` is the toolbar, which keeps it (R3). An
    /// open dialog is left as it is (`showSqlFileDialog` is already true, so nothing reloads).
    pub fn open_sql_file_dialog(
        &mut self,
        prefill: Option<SqlFilePrefill>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(prefill) = prefill {
            self.sql_file.last_prefill = prefill;
        }
        if self.sql_file.dialog.as_ref().is_some_and(|dialog| dialog.read(cx).is_open()) {
            return;
        }
        self.sql_file.window = Some(window.window_handle());
        let prefill = self.sql_file.last_prefill.clone();
        let connections = self.saved_configs.clone();
        let layout = SidebarLayout::from_value(self.sidebar_layout.as_ref());
        let dialog = match self.sql_file.dialog.clone() {
            Some(dialog) => {
                dialog.update(cx, |dialog, cx| {
                    dialog.set_layout(layout, window, cx);
                    dialog.reopen(prefill, connections, window, cx);
                });
                dialog
            }
            None => {
                let Some(backend) = self.sql_file_backend(cx) else { return };
                let dialog = cx.new(|cx| SqlFileDialog::new(connections, layout, prefill, backend, window, cx));
                self.sql_file._subscription =
                    Some(cx.subscribe_in(&dialog, window, |this, _, event: &SqlFileDialogEvent, window, cx| {
                        this.on_sql_file_dialog_event(event, window, cx)
                    }));
                self.sql_file.dialog = Some(dialog.clone());
                dialog
            }
        };
        let workspace = cx.weak_entity();
        window.open_dialog(cx, move |modal, window, _| {
            let workspace = workspace.clone();
            modal
                .w(ds_px(SQL_FILE_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                // `@interact-outside.prevent` (SFD:643): only Escape and the buttons close it.
                .overlay_closable(false)
                .entrance(DialogEntrance::None)
                .on_close(move |_, _, cx| {
                    let _ = workspace.update(cx, |this, cx| this.sql_file_dialog_closed(cx));
                })
                .child(dialog.clone())
        });
        cx.notify();
    }

    /// `watch(sqlConnections)` (`SFD:617-620`): the saved connections changed while the dialog is open
    /// (an import or a deep link, not the modal itself), so its list, the flags the guard reads and its
    /// selected connection follow. A closed dialog takes the list on its next open.
    pub(super) fn sync_sql_file_connections(&mut self, cx: &mut Context<Self>) {
        let (Some(dialog), Some(handle)) = (self.sql_file.dialog.clone(), self.sql_file.window) else { return };
        if !dialog.read(cx).is_open() {
            return;
        }
        let configs = self.saved_configs.clone();
        cx.defer(move |cx| {
            let _ = cx.update_window(handle, |_, window, cx| {
                dialog.update(cx, |dialog, cx| dialog.set_connections(configs, window, cx))
            });
        });
    }

    /// `watch(showSqlFileDialog)` false (`DS:205-207`): the prefilled file is forgotten; the dialog
    /// and any run stay.
    fn sql_file_dialog_closed(&mut self, cx: &mut Context<Self>) {
        self.sql_file.last_prefill.file_path = None;
        if let Some(dialog) = self.sql_file.dialog.clone() {
            dialog.update(cx, |dialog, cx| dialog.closed(cx));
        }
    }

    fn on_sql_file_dialog_event(&mut self, event: &SqlFileDialogEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            SqlFileDialogEvent::Close => {
                if self.sql_file.dialog.as_ref().is_some_and(|dialog| dialog.read(cx).is_open()) {
                    window.close_dialog(cx);
                    self.sql_file_dialog_closed(cx);
                }
            }
            // `refreshTargetAfterImport` (SFD:427-435): a failure toasts.
            SqlFileDialogEvent::RefreshTarget { connection_id, database } => {
                let refresh =
                    self.sidebar_tree.update(cx, |tree, cx| tree.refresh_database_node(connection_id, database, cx));
                cx.spawn(async move |_, cx| {
                    if let Err(error) = refresh.await {
                        let _ = cx.update(|cx| Toast::show(error.into(), Duration::from_millis(FAILURE_TOAST_MS), cx));
                    }
                })
                .detach();
            }
        }
    }

    /// The SQL Files panel's `executeFile` (SFP:273-280): the file with its remembered connection.
    pub fn execute_sql_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.resolve_external_target(path, cx);
        let prefill = SqlFilePrefill {
            connection_id: Some(target.connection_id),
            database: Some(target.database),
            file_path: Some(path.to_string()),
        };
        self.open_sql_file_dialog(Some(prefill), window, cx);
    }

    /// `openInStreamingExecutor` (LSF:17-25): a `.sql` file over the editor limit opens in Execute
    /// SQL File on its remembered target, with `sqlFile.largeFileExecutionOpened` for 6 s. Other
    /// paths do nothing (the caller toasts the open failure).
    pub fn open_in_streaming_executor(
        &mut self,
        path: &str,
        size_bytes: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !is_sql_file_path(path) {
            return;
        }
        self.execute_sql_file(path, window, cx);
        let message = t_args(cx, "sqlFile.largeFileExecutionOpened", &[("size", &format_sql_file_size(size_bytes))]);
        Toast::show(message, Duration::from_millis(LARGE_FILE_TOAST_MS), cx);
    }
}
