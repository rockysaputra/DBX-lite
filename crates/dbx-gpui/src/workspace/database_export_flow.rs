//! Opening Export Database (`AppDialogs.vue:326-336`, `useDialogSources` `databaseExport*`).
//!
//! Each open is a fresh dialog on the Root dialog layer (Vue resets the form on every open,
//! DED:768-788). The workspace keeps no handle: closing the dialog ("Run in background") drops it,
//! and a run still going reports only to the tracker and the toasts (R4).

use std::rc::Rc;

use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{prelude::*, Context, Entity, Window};

use super::metrics::ds_px;
use super::Workspace;
use crate::connections::form_rows::ConfigTab;
use crate::database_export::backend::{AppDatabaseExportBackend, DatabaseExportBackend};
use crate::database_export::dialog::{DatabaseExportDialog, DatabaseExportDialogEvent, DATABASE_EXPORT_DIALOG_WIDTH};
use crate::database_export::model::DatabaseExportPrefill;
use crate::services::Services;
use crate::sidebar::layout::SidebarLayout;

impl Workspace {
    /// `dialogs.showDatabaseExportDialog = true` with the prefill props (DED:30-37).
    pub fn open_database_export(
        &mut self,
        prefill: DatabaseExportPrefill,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(services) = cx.try_global::<Services>().cloned() else { return };
        let backend: Rc<dyn DatabaseExportBackend> =
            Rc::new(AppDatabaseExportBackend::new(services, self.executor_for(cx)));
        self.open_database_export_with(prefill, backend, window, cx);
    }

    /// [`Self::open_database_export`] over any backend (tests pass a fake). The returned handle is
    /// for the caller to inspect; the workspace keeps none.
    pub(crate) fn open_database_export_with(
        &mut self,
        prefill: DatabaseExportPrefill,
        backend: Rc<dyn DatabaseExportBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<DatabaseExportDialog> {
        let layout = SidebarLayout::from_value(self.sidebar_layout.as_ref());
        let connections = self.saved_configs.clone();
        let dialog = cx.new(|cx| DatabaseExportDialog::new(connections, &layout, prefill, backend, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &DatabaseExportDialogEvent, window, cx| match event {
            DatabaseExportDialogEvent::Close => window.close_dialog(cx),
            // `emit('openConnectionSettings', $event, 'advanced')` (`AppDialogs.vue:335`). The
            // connection dialog layer paints below Root dialogs, so the export dialog closes first
            // (its run has ended: the button shows only on a finished run's warning).
            DatabaseExportDialogEvent::OpenConnectionSettings(connection_id) => {
                window.close_dialog(cx);
                this.edit_connection(connection_id, Some(ConfigTab::Advanced), window, cx);
            }
        })
        .detach();
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(DATABASE_EXPORT_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                // `@interact-outside.prevent` (DED:793); Esc still closes, as Reka's default.
                .overlay_closable(false)
                .entrance(DialogEntrance::None)
                .child(content.clone())
        });
        dialog
    }
}
