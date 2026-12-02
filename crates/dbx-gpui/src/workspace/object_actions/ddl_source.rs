//! The DDL and object-source entries of the sidebar and the query editor (plan P3.5 Task 7): View
//! Source, Edit View, Change Open Mode, Export Structure and Copy Structure As.
//!
//! - **Open a source** (`openObjectSourceDialog`, `SidebarTreeRuntimeHost.vue` "RH" `:2496-2565`;
//!   `onOpenObjectSource`, `App.vue` "APP" `:2541-2600`): connect the target's connection, make it the
//!   active one, then by `routineSourceOpenMode` load the source and open the `Source - name` query tab
//!   (Task 6: `initialEditing` is ignored there, `RH:2509`) or open the object-source dialog (Task 5).
//!   A failed load toasts its message for 5000 ms (`RH:2552`). A connect failure is the tree's: it shows
//!   `connection.connectFailed` itself (`when_connected`).
//! - **Saved** (`CT:2195-2205`, `APP:2604-2609`): a sidebar save refreshes the row's tree node; an editor
//!   save invalidates the object's metadata and reloads the completion schema of the database.
//! - **Export Structure / Copy Structure As** (`SER:115-264`): `ddl::export_structure` has the rules
//!   and the preview dialog; this file loads and writes.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::v_flex;
use gpui_kit::{
    div, prelude::*, App, ClipboardItem, Context, Entity, FocusHandle, Global, IntoElement, KeyDownEvent, Render,
    Subscription, WeakFocusHandle, Window,
};

use crate::connection_dialog::overlay;
use crate::connections::rules::effective_database_type;
use crate::ddl::cache::MetadataMatch;
use crate::ddl::export_structure::{
    open_structure_preview, structure_copy_text, structure_export_targets, CoreStructureExportBackend,
    StructureCopyFormat, StructureDocLabels, StructureExportBackend, StructureExportTestBackend,
};
use crate::editor::context_menu::ObjectTarget;
use crate::i18n::{t, t_args};
use crate::object_source::dialog::{
    DialogDeps, ObjectSourceDialog, ObjectSourceDialogEvent, SavedHook, OBJECT_SOURCE_DIALOG_WIDTH,
};
use crate::object_source::routing::{source_target_for_editor, source_target_for_node, SourceOpenMode};
use crate::object_source::service::{
    effective_type, load_editable_source, source_is_editable, CoreObjectSourceBackend, ObjectSourceBackend,
    ObjectSourceTarget, SourceOrigin,
};
use crate::object_source::tab::{source_tab_title, SourceTabRequest, TabObjectSource};
use crate::objects::sidebar::ObjectAction;
use crate::query::executor::QueryTarget;
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::node::TreeNode;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;
use crate::workspace::settings_page::SettingsCategory;
use crate::workspace::title_bar::Toast;
use crate::workspace::Workspace;

/// `toast(e?.message || String(e), 5000)` (`RH:2552`, `APP:2589`).
const OPEN_FAILED_TOAST: Duration = Duration::from_millis(5000);
/// `toast(t("contextMenu.structureDocCopied"), 2000)` (`SER:220`).
const STRUCTURE_COPIED_TOAST: Duration = Duration::from_millis(2000);
/// `toast(t("grid.copyFailed", ..), 5000)` (`SER:228`).
const COPY_FAILED_TOAST: Duration = Duration::from_millis(5000);

/// Test seam: the workspace loads object sources through this backend instead of the core one.
#[derive(Clone)]
pub struct ObjectSourceTestBackend(pub Rc<dyn ObjectSourceBackend>);

impl Global for ObjectSourceTestBackend {}

/// Test seam: the object-source dialog opens with these dependencies (a fake backend and save ports).
#[derive(Clone)]
pub struct ObjectSourceTestDeps(pub DialogDeps);

impl Global for ObjectSourceTestDeps {}

// ------------------------------------------------------------------------------------------ host

/// The dialog layer's surface of the object-source dialog: `DialogContent` `sm:max-w-[900px]`, the
/// focus trap and the closing gestures. The dialog itself draws the title, the body and the footer and
/// emits `Close`.
pub struct ObjectSourceDialogHost {
    dialog: Entity<ObjectSourceDialog>,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    closed: bool,
    _close: Subscription,
}

impl ObjectSourceDialogHost {
    pub fn dialog(&self) -> &Entity<ObjectSourceDialog> {
        &self.dialog
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        // The layer's handle may be the last one; the event that follows must still arrive.
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.notify();
    }
}

impl Render for ObjectSourceDialogHost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let (escape, outside) = (cx.entity().downgrade(), cx.entity().downgrade());
        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("object-source-surface")
                .debug_selector(|| "object-source-surface".into())
                .relative()
                .w(ds(OBJECT_SOURCE_DIALOG_WIDTH))
                .max_w_full()
                .max_h_full()
                .overflow_hidden()
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius_lg)
                .shadow_lg()
                .child(
                    div()
                        .id("object-source-content")
                        .track_focus(&self.focus)
                        .w_full()
                        .on_key_down(move |event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                let _ = escape.update(cx, |host, cx| host.close(window, cx));
                                cx.stop_propagation();
                            }
                        })
                        .on_mouse_down_out(move |_, window, cx| {
                            // A guard prompt stacked above the dialog takes the clicks.
                            let covered =
                                overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                            if !covered {
                                let _ = outside.update(cx, |host, cx| host.close(window, cx));
                            }
                        })
                        .child(self.dialog.clone()),
                )
                .focus_trap("object-source-trap", &self.focus),
        )
    }
}

// ------------------------------------------------------------------------------------- workspace

impl Workspace {
    /// The ddl and source rows of the sidebar menus. `selection` is the rows selected when the action
    /// was asked (Export Structure and Copy Structure As use it, `SEX:41-55`).
    pub(super) fn run_ddl_source_action(
        &mut self,
        action: ObjectAction,
        node: TreeNode,
        selection: Vec<TreeNode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ObjectAction::ViewSource => self.open_sidebar_source(node, false, window, cx),
            ObjectAction::EditView => self.open_sidebar_source(node, true, window, cx),
            // `emit("open-settings", "navigation")` (`RH:6035`).
            ObjectAction::ChangeOpenMode => self.open_settings_at(SettingsCategory::Navigation, cx),
            ObjectAction::ExportStructure => self.export_structure_of(node, selection, window, cx),
            ObjectAction::CopyStructureTsv => {
                self.copy_structure_of(node, selection, StructureCopyFormat::Tsv, window, cx)
            }
            ObjectAction::CopyStructureMarkdown => {
                self.copy_structure_of(node, selection, StructureCopyFormat::Markdown, window, cx)
            }
            _ => {}
        }
    }

    /// `openObjectSourceDialog(initialEditing)` for a sidebar row (`RH:2496-2507`) and the row's
    /// activation (`open-source`, `RH:1086`, `:1478`): nothing for a node without a connection or a
    /// database, a type source the connection lacks, or a node that is no source object.
    pub(crate) fn open_sidebar_source(
        &mut self,
        node: TreeNode,
        initial_editing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connection_id) = node.connection_id.clone() else { return };
        let Some(config) = self.saved_config(&connection_id) else { return };
        let Some(target) = source_target_for_node(&node, Some(effective_database_type(&config))) else { return };
        self.open_object_source_with(
            target,
            initial_editing,
            SourceOrigin::Sidebar,
            node.label.clone(),
            Some(node.id.clone()),
            window,
            cx,
        );
    }

    /// The editor context menu's Edit View and View Source (`onOpenObjectSource`, `APP:2541-2600`): views
    /// and materialized views only. The target's database and schema fall back to the tab's.
    pub(in crate::workspace) fn open_editor_object_source(
        &mut self,
        target: &ObjectTarget,
        tab: &QueryTarget,
        initial_editing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut target = target.clone();
        if target.database.is_empty() {
            target.database = tab.database.clone();
        }
        if target.schema.as_deref().is_none_or(str::is_empty) {
            target.schema = tab.schema.clone();
        }
        let Some(source) = source_target_for_editor(&target, &tab.connection_id, tab.catalog.as_deref()) else {
            return;
        };
        let label = source.name.clone();
        self.open_object_source(source, initial_editing, SourceOrigin::Editor, label, window, cx);
    }

    /// `ensureConnected`, the active connection, then by `routineSourceOpenMode` (`RH:2509-2565`,
    /// `APP:2552-2600`). `label` names the tab (`Source - label`).
    pub(crate) fn open_object_source(
        &mut self,
        target: ObjectSourceTarget,
        initial_editing: bool,
        origin: SourceOrigin,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_object_source_with(target, initial_editing, origin, label, None, window, cx);
    }

    /// [`Self::open_object_source`] that also knows the sidebar row to refresh after a dialog save
    /// (`refreshSidebarActionTarget`, `CT:2195-2205`).
    #[allow(clippy::too_many_arguments)]
    fn open_object_source_with(
        &mut self,
        target: ObjectSourceTarget,
        initial_editing: bool,
        origin: SourceOrigin,
        label: String,
        refresh_node: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let connection_id = target.connection_id.clone();
        let mode = SourceOpenMode::from_settings(cx.try_global::<EditorSettingsView>());
        let waiting_for = connection_id.clone();
        self.when_connected(
            &waiting_for,
            move |this, connected, window, cx| {
                // The tree toasts a failed connect itself.
                if connected.is_err() {
                    return;
                }
                this.sidebar_tree.update(cx, |tree, cx| tree.set_active_connection(&connection_id, cx));
                match mode {
                    SourceOpenMode::QueryTab => this.open_source_in_tab(target, origin, label, window, cx),
                    SourceOpenMode::Dialog => {
                        this.open_source_dialog(target, initial_editing, origin, refresh_node, window, cx)
                    }
                }
            },
            window,
            cx,
        );
    }

    fn source_backend(&self, cx: &App) -> Rc<dyn ObjectSourceBackend> {
        match cx.try_global::<ObjectSourceTestBackend>() {
            Some(test) => test.0.clone(),
            None => Rc::new(CoreObjectSourceBackend::new(self.executor_for(cx))),
        }
    }

    /// Query-tab mode (`RH:2510-2552`, `APP:2554-2590`): load the editable source, then open the tab
    /// with `objectSource` where the source is editable.
    pub(crate) fn open_source_in_tab(
        &mut self,
        target: ObjectSourceTarget,
        origin: SourceOrigin,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = self.saved_config(&target.connection_id) else {
            Toast::show("Connection type is unavailable.".into(), OPEN_FAILED_TOAST, cx);
            return;
        };
        let db_type = effective_type(&config);
        let backend = self.source_backend(cx);
        // `loadEditableObjectSourceForEditor` gets no `relationName` here (`RH:2520-2528`,
        // `APP:2562-2570`); only the dialog passes it (`CT:2726`) (review B6).
        let target = ObjectSourceTarget { relation_name: None, ..target };
        cx.spawn_in(window, async move |this, cx| {
            let loaded = load_editable_source(&*backend, &target, db_type).await;
            let _ = this.update_in(cx, |this, window, cx| match loaded {
                Ok(source) => {
                    let schema = target.load_schema().to_string();
                    let editable = source_is_editable(source.raw.editable, &source.object_type, origin);
                    let request = SourceTabRequest {
                        target: QueryTarget {
                            connection_id: target.connection_id.clone(),
                            database: target.database.clone(),
                            schema: Some(schema.clone()),
                            catalog: target.catalog.clone(),
                        },
                        title: source_tab_title(&label),
                        sql: source.editable_source,
                        object_source: editable.then(|| TabObjectSource {
                            schema: Some(schema),
                            name: target.name.clone(),
                            object_type: source.object_type,
                            signature: target.signature.clone(),
                        }),
                        origin,
                    };
                    this.open_object_source_tab(request, window, cx);
                }
                Err(message) => Toast::show(message.into(), OPEN_FAILED_TOAST, cx),
            });
        })
        .detach();
    }

    /// Dialog mode (`emit("open-object-source")`, `CT:2195`, `APP:2592-2600`): the dialog opens in the
    /// dialog layer with `initialEditing`; its `Saved` runs [`Self::on_source_dialog_saved`].
    fn open_source_dialog(
        &mut self,
        target: ObjectSourceTarget,
        initial_editing: bool,
        origin: SourceOrigin,
        refresh_node: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = self.saved_config(&target.connection_id) else { return };
        let Some(layer) = overlay::host(window, cx) else { return };
        if layer.read(cx).dialog().is_some() {
            return;
        }
        let deps = match cx.try_global::<ObjectSourceTestDeps>() {
            Some(test) => test.0.clone(),
            None => DialogDeps::core(self.executor_for(cx)),
        };
        let saved_target = target.clone();
        let dialog = cx.new(|cx| ObjectSourceDialog::new(target, initial_editing, config, deps, window, cx));
        // A hook, not a subscription to `Saved`: a save that outlives a closed dialog still reaches
        // the workspace (review B1).
        let workspace = cx.entity().downgrade();
        let on_saved: SavedHook = Rc::new(move |cx: &mut App| {
            let _ = workspace.update(cx, |this, cx| {
                this.on_source_dialog_saved(&saved_target, origin, refresh_node.as_deref(), cx);
            });
        });
        dialog.update(cx, |dialog, _| dialog.set_on_saved(on_saved));
        let host = cx.new(|cx| {
            let close = cx.subscribe_in(&dialog, window, |host: &mut ObjectSourceDialogHost, _, event, window, cx| {
                if *event == ObjectSourceDialogEvent::Close {
                    host.close(window, cx);
                }
            });
            ObjectSourceDialogHost {
                dialog: dialog.clone(),
                focus: cx.focus_handle(),
                restore_focus: window.focused(cx).map(|focus| focus.downgrade()),
                closed: false,
                _close: close,
            }
        });
        overlay::show_dialog(host.clone().into(), window, cx);
        window.focus(&host.read(cx).focus.clone(), cx);
    }

    /// `refreshSidebarActionTarget` (`CT:2195-2205`) for a sidebar save: the row's node reloads (its
    /// metadata caches go first). `onQueryEditorObjectSourceSaved` (`APP:2604-2609`) for an editor save:
    /// the object's metadata is invalidated and the completion schema of the database reloads. Both
    /// invalidate the object's metadata and DDL (a row that left the tree is not refreshed).
    fn on_source_dialog_saved(
        &mut self,
        target: &ObjectSourceTarget,
        origin: SourceOrigin,
        refresh_node: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let invalidation = MetadataMatch {
            connection_id: Some(target.connection_id.clone()),
            database: Some(target.database.clone()),
            schema: target.schema.clone(),
            table_name: Some(target.name.clone()),
        };
        crate::ddl::invalidate_object_metadata(invalidation, cx).detach();
        match origin {
            SourceOrigin::Sidebar => {
                if let Some(id) = refresh_node {
                    self.sidebar_tree.update(cx, |tree, cx| {
                        if tree.live_node(id).is_some() {
                            tree.refresh_node(id, cx);
                        }
                    });
                }
            }
            SourceOrigin::Editor => {
                for surface in self.query_surfaces(cx) {
                    let same = {
                        let tab = surface.read(cx).target();
                        tab.connection_id == target.connection_id && tab.database == target.database
                    };
                    if same {
                        surface.update(cx, |surface, cx| surface.reload_schema(cx));
                    }
                }
            }
        }
    }

    // --------------------------------------------------------------- Export Structure, Copy As

    fn structure_backend(&self, cx: &App) -> Rc<dyn StructureExportBackend> {
        match cx.try_global::<StructureExportTestBackend>() {
            Some(test) => test.0.clone(),
            None => {
                let services = cx.global::<Services>().clone();
                Rc::new(CoreStructureExportBackend::new(services, self.executor_for(cx)))
            }
        }
    }

    /// `exportStructure` (`SER:129-152`) on the rows the sidebar has selected now (`SEX:41-55`).
    /// `pub(crate)`: the Object Browser (P3.6) calls it; the sidebar goes through `export_structure_of`
    /// with the selection its menu was opened with.
    #[allow(dead_code)]
    pub(crate) fn export_structure(&mut self, node: TreeNode, window: &mut Window, cx: &mut Context<Self>) {
        let selection = self.sidebar_tree.read(cx).selected_tree_nodes();
        self.export_structure_of(node, selection, window, cx);
    }

    /// Export Structure on the selection the menu was opened with.
    fn export_structure_of(
        &mut self,
        node: TreeNode,
        selection: Vec<TreeNode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets = structure_export_targets(&node, &selection);
        let backend = self.structure_backend(cx);
        open_structure_preview(targets, backend, window, cx);
    }

    /// `copyStructureAs` (`SER:214-230`) on the rows the sidebar has selected now (the Object Browser).
    #[allow(dead_code)]
    pub(super) fn copy_structure_as(
        &mut self,
        node: TreeNode,
        format: StructureCopyFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selection = self.sidebar_tree.read(cx).selected_tree_nodes();
        self.copy_structure_of(node, selection, format, window, cx);
    }

    /// Copy Structure As on the selection the menu was opened with: each target's columns load in turn
    /// (connecting its connection first), then the document goes to the clipboard and
    /// `contextMenu.structureDocCopied` shows for 2000 ms; a failed load toasts `grid.copyFailed` for
    /// 5000 ms. The clipboard write cannot fail, so Vue's fallback dialog is not built (R12).
    fn copy_structure_of(
        &mut self,
        node: TreeNode,
        selection: Vec<TreeNode>,
        format: StructureCopyFormat,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets = structure_export_targets(&node, &selection);
        if targets.is_empty() {
            return;
        }
        let backend = self.structure_backend(cx);
        let flagged: Vec<(TreeNode, bool)> = targets
            .into_iter()
            .map(|target| {
                let gaussdb_m =
                    target.connection_id.as_deref().and_then(|id| self.saved_config(id)).is_some_and(|config| {
                        effective_database_type(&config) == "gaussdb"
                            && config.driver_profile.as_deref().is_some_and(|p| p.eq_ignore_ascii_case("gaussdb-m"))
                    });
                (target, gaussdb_m)
            })
            .collect();
        let labels = StructureDocLabels::from_i18n(cx);
        cx.spawn(async move |_, cx| {
            let mut tables = Vec::new();
            let mut failure = None;
            for (target, gaussdb_m) in flagged {
                match backend.columns(&target).await {
                    Ok(columns) => tables.push((target, gaussdb_m, columns)),
                    Err(message) => {
                        failure = Some(message);
                        break;
                    }
                }
            }
            let _ = cx.update(|cx| match failure {
                Some(message) => {
                    Toast::show(t_args(cx, "grid.copyFailed", &[("message", &message)]), COPY_FAILED_TOAST, cx)
                }
                None => {
                    let text = structure_copy_text(format, &tables, &labels);
                    if !text.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        Toast::show(t(cx, "contextMenu.structureDocCopied"), STRUCTURE_COPIED_TOAST, cx);
                    }
                }
            });
        })
        .detach();
    }
}
