//! Opening the Data Transfer dialog (`useDialogSources.ts:126-145`, `AppDialogs.vue`'s
//! `DataTransferDialog`) from the toolbar, the sidebar rows and the Paste Table hand-off, and what a
//! finished transfer refreshes (`DTD:814-818`).
//!
//! Each open is a fresh dialog on the Root dialog layer: the prefill is cleared when the dialog closes
//! (`DS:143-145`), and a new dialog starts from its own prefill. The transfer itself runs as a tracker
//! task owned by `data_transfer::runner`, so the dialog closing does not end it.

use std::rc::Rc;

use dbx_app::transfer::TransferRequest;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{prelude::*, App, Context, Entity, Window};

use super::metrics::ds_px;
use super::Workspace;
use crate::data_transfer::backend::{AppTransferBackend, TransferBackend, TransferTestBackend};
use crate::data_transfer::dialog::{dialog_size, DataTransferDialog, DataTransferEvent, TransferPrefill};
use crate::services::Services;
use crate::sidebar::layout::SidebarLayout;

/// The dialog the last open created, for tests.
#[cfg(test)]
pub(crate) struct LastTransferDialog(pub gpui_kit::WeakEntity<DataTransferDialog>);

#[cfg(test)]
impl gpui_kit::Global for LastTransferDialog {}

impl Workspace {
    /// `:disabled="!hasConnections"` of the toolbar button and its overflow row (`TB:563`, `:427`; R8):
    /// any saved connection enables it, whatever its type.
    pub fn can_open_data_transfer(&self) -> bool {
        !self.saved_configs.is_empty()
    }

    /// `emit("open-transfer")` (`App.vue:3549`): `showTransferDialog = true` with an empty prefill.
    pub fn open_data_transfer_blank(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open_data_transfer() {
            return;
        }
        self.open_data_transfer(TransferPrefill::default(), window, cx);
    }

    /// `showTransferDialog = true` with the prefill props (`DS:126-141`).
    pub fn open_data_transfer(&mut self, prefill: TransferPrefill, window: &mut Window, cx: &mut Context<Self>) {
        let backend: Rc<dyn TransferBackend> = if let Some(test) = cx.try_global::<TransferTestBackend>() {
            test.0.clone()
        } else {
            let Some(services) = cx.try_global::<Services>().cloned() else { return };
            Rc::new(AppTransferBackend::new(services, self.executor_for(cx)))
        };
        self.open_data_transfer_with(prefill, backend, window, cx);
    }

    /// [`Self::open_data_transfer`] over any backend (tests pass a fake). The returned handle is for the
    /// caller to inspect; the workspace keeps none.
    pub(crate) fn open_data_transfer_with(
        &mut self,
        prefill: TransferPrefill,
        backend: Rc<dyn TransferBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<DataTransferDialog> {
        let layout = SidebarLayout::from_value(self.sidebar_layout.as_ref());
        let configs = self.saved_configs.clone();
        let refresh = self.transfer_target_refresh(cx);
        let dialog = cx.new(|cx| {
            let mut dialog = DataTransferDialog::new(configs, layout, prefill, backend, window, cx);
            dialog.set_on_target_refresh(refresh);
            dialog
        });
        #[cfg(test)]
        cx.set_global(LastTransferDialog(dialog.downgrade()));
        // `open = false` (Cancel, and the run starting): the layer closes and the prefill with it.
        cx.subscribe_in(&dialog, window, |_, _, event: &DataTransferEvent, window, cx| {
            if matches!(event, DataTransferEvent::Close) {
                window.close_dialog(cx);
            }
        })
        .detach();
        let content = dialog.clone();
        window.open_dialog(cx, move |modal, window, cx| {
            // R4: `min(1120, viewport - 32)` wide; the dialog draws its own height.
            let width = dialog_size(window, cx).0;
            modal
                .w(ds_px(width, window))
                .centered()
                .p_0()
                .close_button(false)
                // `@interact-outside.prevent`: only Escape and the buttons close it.
                .overlay_closable(false)
                .entrance(DialogEntrance::None)
                .child(content.clone())
        });
        dialog
    }

    /// `onDone` of `runTransfer` (`DTD:814-818`): `store.refreshObjectListTreeNode(targetConnectionId,
    /// targetDatabase, targetSchema, targetCatalog)`. The dialog only calls it for a transfer that is not
    /// data-only and ended Done.
    pub(crate) fn transfer_target_refresh(&self, _cx: &App) -> Rc<dyn Fn(&TransferRequest, &mut App)> {
        let tree = self.sidebar_tree.clone();
        Rc::new(move |request: &TransferRequest, cx: &mut App| {
            let schema = Some(request.target_schema.as_str()).filter(|schema| !schema.is_empty());
            let refresh = tree.update(cx, |tree, cx| {
                tree.refresh_object_list(
                    &request.target_connection_id,
                    &request.target_database,
                    schema,
                    request.target_catalog.as_deref(),
                    cx,
                )
            });
            // The stage and the connection id only: a driver's load error can quote the catalog query.
            let connection_id = request.target_connection_id.clone();
            cx.spawn(async move |_| {
                if refresh.await.is_err() {
                    eprintln!("DBX_GPUI transfer refresh-target-failed connection={connection_id}");
                }
            })
            .detach();
        })
    }
}
