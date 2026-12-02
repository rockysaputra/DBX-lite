//! Opening the ER diagram and the Field Lineage dialogs (`useDialogSources.ts:213-222` `diagramSource`,
//! `fieldLineageSource`; `AppDialogs.vue`) and handing a table to a data tab (`useNavigationTargets.ts:354-366`,
//! R8). Plan P4.5 Task 5.
//!
//! The diagram dialog entity is created once and kept (the `SqlFileFlow` pattern): a reopen resets it on the
//! new prefill. Closing it cancels its load. Both dialogs end a table hand-off the same way: close, then open
//! the table as a new data tab (`openDiagramTarget`, `openLineageTarget`: `forceNew`).

use std::rc::Rc;

use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{prelude::*, AnyWindowHandle, App, Context, Entity, Global, Subscription, Window};

use super::Workspace;
use crate::diagram::dialog::{dialog_size, DiagramDialog, DiagramDialogEvent, DiagramPrefill, OpenTableTarget};
use crate::diagram::lineage_dialog::{
    open_lineage_dialog, LineageDialog, LineageDialogEvent, LineageOpenTarget, LineagePrefill,
};
use crate::diagram::lineage_loader::{CoreLineageBackend, LineageBackend};
use crate::diagram::scope::{CoreDiagramBackend, DiagramBackend};
use crate::services::Services;
use crate::sidebar::layout::SidebarLayout;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::table_data::open_policy::OpenMode;

/// The test seam of the diagram backend: a fake instead of the core one.
pub struct DiagramTestBackend(pub Rc<dyn DiagramBackend>);

impl Global for DiagramTestBackend {}

/// The test seam of the lineage backend.
pub struct LineageTestBackend(pub Rc<dyn LineageBackend>);

impl Global for LineageTestBackend {}

/// The workspace's diagram state.
#[derive(Default)]
pub struct DiagramFlow {
    dialog: Option<Entity<DiagramDialog>>,
    _subscription: Option<Subscription>,
    /// The window the dialog was opened in, so a connection list change can reach it.
    window: Option<AnyWindowHandle>,
}

impl From<LineageOpenTarget> for OpenTableTarget {
    fn from(target: LineageOpenTarget) -> Self {
        OpenTableTarget {
            connection_id: target.connection_id,
            database: target.database,
            schema: target.schema,
            catalog: target.catalog,
            table_name: target.table_name,
            table_type: target.table_type,
            column_name: target.column_name,
        }
    }
}

/// The tree node a table target opens as (`openTableTarget`): a table, a view or a materialized view by the
/// target's table type.
fn table_target_node(target: &OpenTableTarget) -> TreeNode {
    let normalized = target.table_type.trim().to_uppercase().replace(' ', "_");
    let node_type = match normalized.as_str() {
        "VIEW" => NodeType::View,
        "MATERIALIZED_VIEW" => NodeType::MaterializedView,
        _ => NodeType::Table,
    };
    let mut node = TreeNode::new(
        format!("{}:{}:{}", target.connection_id, target.database, target.table_name),
        target.table_name.clone(),
        node_type,
    );
    node.connection_id = Some(target.connection_id.clone());
    node.database = Some(target.database.clone());
    node.schema = target.schema.clone();
    node.catalog = target.catalog.clone();
    node.table_type = Some(target.table_type.clone());
    node
}

impl Workspace {
    /// The diagram dialog, once opened.
    pub fn diagram_dialog(&self) -> Option<&Entity<DiagramDialog>> {
        self.diagram.dialog.as_ref()
    }

    fn diagram_backend(&self, cx: &App) -> Option<Rc<dyn DiagramBackend>> {
        if let Some(test) = cx.try_global::<DiagramTestBackend>() {
            return Some(test.0.clone());
        }
        let services = cx.try_global::<Services>()?.clone();
        Some(Rc::new(CoreDiagramBackend::new(services, self.executor_for(cx))))
    }

    fn lineage_backend(&self, cx: &App) -> Option<Rc<dyn LineageBackend>> {
        if let Some(test) = cx.try_global::<LineageTestBackend>() {
            return Some(test.0.clone());
        }
        let services = cx.try_global::<Services>()?.clone();
        Some(Rc::new(CoreLineageBackend::new(services, self.executor_for(cx))))
    }

    /// `showDiagramDialog = true` with the prefill props (`DS:213-222`). An open dialog is left as it is (the
    /// open watcher does not fire again).
    pub fn open_diagram_dialog(&mut self, prefill: DiagramPrefill, window: &mut Window, cx: &mut Context<Self>) {
        if self.diagram.dialog.as_ref().is_some_and(|dialog| dialog.read(cx).is_open()) {
            return;
        }
        self.diagram.window = Some(window.window_handle());
        let connections = self.saved_configs.clone();
        let layout = SidebarLayout::from_value(self.sidebar_layout.as_ref());
        let dialog = match self.diagram.dialog.clone() {
            Some(dialog) => {
                dialog.update(cx, |dialog, cx| {
                    dialog.set_layout(layout, window, cx);
                    dialog.reopen(prefill, connections, window, cx);
                });
                dialog
            }
            None => {
                let Some(backend) = self.diagram_backend(cx) else { return };
                let dialog = cx.new(|cx| {
                    let mut dialog = DiagramDialog::new(prefill, connections, backend, window, cx);
                    dialog.set_layout(layout, window, cx);
                    dialog
                });
                self.diagram._subscription =
                    Some(cx.subscribe_in(&dialog, window, |this, _, event: &DiagramDialogEvent, window, cx| {
                        if let DiagramDialogEvent::OpenTable(target) = event {
                            this.open_table_target(target.clone(), window, cx);
                        }
                    }));
                self.diagram.dialog = Some(dialog.clone());
                dialog
            }
        };
        let workspace = cx.weak_entity();
        let dialog_for_focus = dialog.clone();
        window.open_dialog(cx, move |modal, window, cx| {
            let workspace = workspace.clone();
            let (width, _) = dialog_size(window, dialog.read(cx).is_fullscreen());
            modal
                .w(width)
                .centered()
                .p_0()
                .close_button(false)
                // Vue sets no `interact-outside` guard, so reka's default closes the dialog on an outside press.
                .overlay_closable(true)
                .entrance(DialogEntrance::None)
                .on_close(move |_, _, cx| {
                    let _ = workspace.update(cx, |this, cx| this.diagram_dialog_closed(cx));
                })
                .child(dialog.clone())
        });
        // Space arms the pan key once the canvas has the focus (the layer takes it on open).
        let focus = dialog_for_focus;
        cx.defer_in(window, move |_, window, cx| focus.update(cx, |dialog, cx| dialog.focus_canvas(window, cx)));
        cx.notify();
    }

    /// The layer closed on its own (Escape): the dialog cancels its load.
    fn diagram_dialog_closed(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = self.diagram.dialog.clone() {
            dialog.update(cx, |dialog, cx| dialog.closed(cx));
        }
    }

    /// `watch(sqlConnections)`: the saved connections changed while the dialog is open.
    pub(super) fn sync_diagram_connections(&mut self, cx: &mut Context<Self>) {
        let (Some(dialog), Some(handle)) = (self.diagram.dialog.clone(), self.diagram.window) else { return };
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

    /// `fieldLineageSource` (`useDialogSources.ts`): the Field Lineage dialog on the column. A dialog already
    /// open in the window is left (the overlay layer holds one).
    pub fn open_field_lineage_dialog(&mut self, prefill: LineagePrefill, window: &mut Window, cx: &mut Context<Self>) {
        let Some(backend) = self.lineage_backend(cx) else { return };
        let config = self.saved_config(&prefill.connection_id);
        let Some(dialog) = open_lineage_dialog(prefill, config, backend, window, cx) else { return };
        cx.subscribe_in(
            &dialog,
            window,
            |this, dialog: &Entity<LineageDialog>, event: &LineageDialogEvent, window, cx| {
                if let LineageDialogEvent::OpenTable(target) = event {
                    // `openLineageTarget`: the dialog closes, then the table opens.
                    dialog.update(cx, |dialog, cx| dialog.close(window, cx));
                    this.open_table_target(target.clone().into(), window, cx);
                }
            },
        )
        .detach();
    }

    /// `openTableTarget` with `forceNew` (`useNavigationTargets.ts:354-366`, R8): closes the diagram dialog,
    /// then opens the table as a new data tab.
    pub fn open_table_target(&mut self, target: OpenTableTarget, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.diagram.dialog.clone() {
            dialog.update(cx, |dialog, cx| dialog.close(window, cx));
        }
        let node = table_target_node(&target);
        self.open_table_data(node, OpenMode::NewTab, window, cx);
    }
}
