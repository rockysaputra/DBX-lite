//! The connection dialog's entry points and the saved-connection actions (Edit, Duplicate,
//! Delete), for the toolbar, the welcome screen and P2.3's sidebar row menu.
//!
//! Mirrors:
//! - `App.vue:3537, 3767` (`@new-connection="showConnectionDialog = true"`), `App.vue:2306-2311`
//!   (`openConnectionSettings`) and `App.vue:3863-3874` (the connect toasts);
//! - `components/layout/AppDialogs.vue:135-160` (one `ConnectionDialog`; `editConfig`) with
//!   `components/connection/connectionEditDraftSync.ts` (`connectionEditDraftSyncAction`);
//! - `composables/useSidebarConnectionMutationRuntime.ts:85-157` (Delete confirm, Duplicate,
//!   Edit) and `components/sidebar/SidebarTreeItemDialogs.vue:218-237` (the delete confirm);
//! - `stores/connectionStore.ts:3368-3417, 8288-8330` (removal, timeout-id pruning), through
//!   [`service::delete_connections`].

use crate::workspace::metrics::{ds, ds_px};
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{
    div, prelude::*, App, Context, Entity, FontWeight, IntoElement, Render, SharedString, WeakEntity, Window,
};

use super::title_bar::Toast;
use super::{load_saved_connections, Workspace};
use crate::connection_dialog::footer::merge_connection_settings;
use crate::connection_dialog::footer::on_runtime;
use crate::connection_dialog::widgets::{dialog_close_slot, icon_button, text_button, ButtonVariant};
use crate::connection_dialog::{ConnectionDialog, ConnectionDialogEvent, DialogMode};
use crate::connections::form::{profile_for_config, JDBCX_DRIVER_PROFILE};
use crate::connections::form_rows::ConfigTab;
use crate::connections::profiles;
use crate::connections::service;
use crate::connections::timeout_inheritance::{inheritance_for, persist_inheritance, save_connection_keys};
use crate::i18n::backend_errors::translate_backend_error;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::theme::{with_opacity, DbxTheme};

/// `SidebarTreeItemDialogs.vue:219`: `DialogContent class="sm:max-w-[400px]"`.
pub const DELETE_CONFIRM_WIDTH: f32 = 400.;
/// `App.vue:3864`: `connection.connecting`.
pub const CONNECTING_TOAST_MS: u64 = 30_000;
/// `connection.connectSuccess`, `connection.duplicated*`, `connection.deleted*`.
pub const SHORT_TOAST_MS: u64 = 2_000;
/// `connection.connectFailed`, `connection.saveFailed`.
pub const FAILURE_TOAST_MS: u64 = 5_000;

fn toast(message: SharedString, ms: u64, cx: &mut App) {
    Toast::show(message, Duration::from_millis(ms), cx);
}

/// Whether the Lite dialog can edit `config`: its profile (`profileForConfig`) is one the Lite
/// picker offers, or the JDBC button's (`jdbc`, JDBCX). Other saved types keep working in
/// storage, but Edit does nothing for them (parity-gaps "Edit of non-Lite saved types").
pub fn lite_can_edit(config: &ConnectionConfig) -> bool {
    if config.db_type.as_str() == "jdbc" {
        return matches!(config.driver_profile.as_deref().unwrap_or_default(), "" | "jdbc" | JDBCX_DRIVER_PROFILE);
    }
    let profile = profile_for_config(config);
    profiles::lite_picker_options().iter().any(|option| option.value == profile)
}

fn count_arg(count: usize) -> String {
    count.to_string()
}

impl Workspace {
    /// The open connection dialog, if any.
    pub fn connection_dialog(&self, cx: &App) -> Option<Entity<ConnectionDialog>> {
        self.connection_dialog.as_ref().and_then(WeakEntity::upgrade).filter(|dialog| !dialog.read(cx).is_closed())
    }

    /// The open delete confirm, if any.
    pub fn delete_confirm(&self) -> Option<Entity<DeleteConfirm>> {
        self.delete_confirm.as_ref().and_then(WeakEntity::upgrade)
    }

    /// The saved connections, in saved order.
    pub fn saved_connections(&self) -> &[ConnectionConfig] {
        &self.saved_configs
    }

    /// Toolbar / welcome "New Connection" (`showConnectionDialog = true`) and the group menu's
    /// "New Connection" (`startCreatingConnectionInGroup`): the dialog on the picker. A Save
    /// places the connection at the end of `target_group` (`newConnectionGroupId`).
    pub fn new_connection(&mut self, target_group: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_connection_dialog(None, target_group, None, window, cx);
    }

    /// `editConnection` / `openConnectionSettings` (`App.vue:2306-2311`): the dialog on the
    /// config step of the saved connection, on `initial_tab` or the Connection tab. Nothing
    /// happens for an unknown id (`if (!getConfig(id)) return`) or a non-Lite saved type.
    pub fn edit_connection(
        &mut self,
        id: &str,
        initial_tab: Option<ConfigTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = self.saved_configs.iter().find(|config| config.id == id).cloned() else { return };
        if !lite_can_edit(&config) {
            return;
        }
        self.open_connection_dialog(Some(config), None, initial_tab, window, cx);
    }

    /// One dialog at a time (`AppDialogs.vue` mounts one `ConnectionDialog`), following
    /// `connectionEditDraftSyncAction`: a request for the dialog already open (new while new,
    /// or the same edit id) keeps it and its draft ("preserve"); any other request closes it
    /// and opens the requested one ("hydrate" / "reset").
    fn open_connection_dialog(
        &mut self,
        edit: Option<ConnectionConfig>,
        target_group: Option<String>,
        initial_tab: Option<ConfigTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Another dialog-layer view (an object confirm) is modal: no connection dialog replaces it.
        let foreign = crate::connection_dialog::overlay::host(window, cx)
            .and_then(|host| host.read(cx).dialog().cloned())
            .is_some_and(|view| view.downcast::<ConnectionDialog>().is_err());
        if foreign {
            return;
        }
        if let Some(open) = self.connection_dialog(cx) {
            let preserve = match (open.read(cx).mode(), &edit) {
                (DialogMode::New { .. }, None) => true,
                (DialogMode::Edit { id }, Some(config)) => *id == config.id,
                _ => false,
            };
            if preserve {
                return;
            }
            open.update(cx, |dialog, cx| dialog.close(window, cx));
        }
        let dialog = match edit {
            Some(config) => ConnectionDialog::open_edit(config, initial_tab, window, cx),
            None => ConnectionDialog::open_new(target_group, window, cx),
        };
        // Detached: the connect after Save & Connect reports after the dialog closed, and the
        // subscription ends with the dialog entity (dropped once that connect finishes).
        cx.subscribe(&dialog, Self::on_connection_dialog_event).detach();
        self.connection_dialog = Some(dialog.downgrade());
    }

    /// `AppDialogs` → `App.vue:3863-3874`, plus the store refresh a Save does in Vue
    /// (`addConnection` / `updateConnection` update `connectionStore.connections`).
    fn on_connection_dialog_event(
        &mut self,
        dialog: Entity<ConnectionDialog>,
        event: &ConnectionDialogEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            ConnectionDialogEvent::Saved { config, created } => {
                // `updateConnection`'s `invalidateObjectDdlCache({ connectionId })` (`CS:3444`); Vue
                // only does it when the runtime config changed, GPUI always for an edit (P3.5 R5).
                if !*created {
                    // `invalidateCompletionCache(config.id)` (`CS:3443`): the Redis docs and key names go too.
                    crate::redis::completion_cache::completion_cache(cx).borrow_mut().invalidate(&config.id, None);
                    crate::ddl::invalidate_object_metadata(
                        crate::ddl::cache::MetadataMatch::connection(&config.id),
                        cx,
                    )
                    .detach();
                }
                self.reload_connections(cx)
            }
            ConnectionDialogEvent::ConnectStarted(name) => {
                toast(t_args(cx, "connection.connecting", &[("name", name)]), CONNECTING_TOAST_MS, cx)
            }
            // A "Remember password" answer saved `save_password` and the password during the
            // connect (`persistRememberedConnectionPassword` updates `connectionStore.connections`,
            // the list Edit reads): reload, so Edit does not hydrate a stale copy and then blank
            // the remembered password on Save.
            ConnectionDialogEvent::ConnectSucceeded(name) => {
                self.reload_connections(cx);
                toast(t_args(cx, "connection.connectSuccess", &[("name", name)]), SHORT_TOAST_MS, cx)
            }
            ConnectionDialogEvent::ConnectFailed(message) => {
                self.reload_connections(cx);
                let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
                let message = translate_backend_error(&translate, message);
                toast(t_args(cx, "connection.connectFailed", &[("message", &message)]), FAILURE_TOAST_MS, cx)
            }
            // `@open-tunnel-profile-settings` (`App.vue:3879-3882`): the dialog closes, Settings opens on
            // Tunnels.
            ConnectionDialogEvent::OpenTunnelProfileSettings => {
                self.open_settings_at(super::settings_page::SettingsCategory::Tunnels, cx)
            }
            ConnectionDialogEvent::Closed => {
                if self.connection_dialog.as_ref().is_some_and(|open| open.entity_id() == dialog.entity_id()) {
                    self.connection_dialog = None;
                }
            }
        }
    }

    /// Reloads the saved connections and the sidebar layout into the sidebar and the welcome
    /// screen. Only the latest of overlapping reloads is applied.
    pub fn reload_connections(&mut self, cx: &mut Context<Self>) {
        let Some(load) = load_saved_connections(cx) else { return };
        self.connections_generation += 1;
        let layout_epoch = self.sidebar_tree.read(cx).layout_epoch();
        let generation = self.connections_generation;
        cx.spawn(async move |this, cx| {
            let (configs, mut layout, pinned) = load.await;
            let _ = this.update(cx, |this, cx| {
                if this.connections_generation == generation {
                    // A layout edit made while the reload ran is newer than what it read.
                    let tree = this.sidebar_tree.read(cx);
                    if tree.layout_epoch() != layout_epoch {
                        layout = tree.layout().cloned();
                    }
                    this.set_saved_connections(configs, layout.as_ref(), pinned, cx);
                }
            });
        })
        .detach();
    }

    /// `duplicateConnection` (`useSidebarConnectionMutationRuntime.ts:140-152`): for each
    /// saved target in order, a copy `"{name} (Copy)"` under a new id at the end of the
    /// source's group (`ConnectionRepository::duplicate`, secrets included) that inherits the
    /// source's timeout inheritance (`addConnection` → `persistTimeoutInheritance`). Then toast
    /// `connection.duplicated` / `duplicatedSelected {count}` (2000 ms). As in Vue, a failing
    /// copy stops the loop without a toast (the rejection is only logged).
    pub fn duplicate_connections(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let targets: Vec<String> =
            ids.iter().filter(|id| self.saved_configs.iter().any(|config| &config.id == *id)).cloned().collect();
        if targets.is_empty() {
            return;
        }
        let (Some(services), Some(mut settings)) =
            (cx.try_global::<Services>().cloned(), cx.try_global::<EditorSettingsView>().cloned())
        else {
            return;
        };
        let base = settings.clone();
        let base_for_task = base.clone();
        let task = on_runtime(async move {
            let base = base_for_task;
            let mut duplicated = 0usize;
            let mut failure = None;
            for id in &targets {
                let copy = match services.connections().duplicate(id).await {
                    Ok(copy) => copy,
                    Err(error) => {
                        failure = Some(error);
                        break;
                    }
                };
                let inherit = inheritance_for(id, &settings);
                let saved = if persist_inheritance(&copy.id, inherit, &mut settings) {
                    save_connection_keys(&base, &settings, &services.storage).await
                } else {
                    Ok(())
                };
                if let Err(error) = saved {
                    failure = Some(error);
                    break;
                }
                duplicated += 1;
            }
            (duplicated, failure, settings)
        });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |this, cx| {
                let (duplicated, failure) = match outcome {
                    Ok((duplicated, failure, settings)) => {
                        merge_connection_settings(&base, &settings, cx);
                        (duplicated, failure)
                    }
                    Err(error) => (0, Some(error)),
                };
                // A copy saved before a failure is in the list too.
                this.reload_connections(cx);
                if let Some(error) = failure {
                    eprintln!("DBX_GPUI connection-duplicate-failed {error}");
                    return;
                }
                if duplicated == 0 {
                    return;
                }
                let message = if duplicated > 1 {
                    t_args(cx, "connection.duplicatedSelected", &[("count", &count_arg(duplicated))])
                } else {
                    t(cx, "connection.duplicated")
                };
                toast(message, SHORT_TOAST_MS, cx);
            });
        })
        .detach();
    }

    /// `deleteConnection` (`useSidebarConnectionMutationRuntime.ts:104-109`): snapshots the
    /// saved targets and opens the confirm (`SidebarTreeItemDialogs.vue:218-237`). Nothing
    /// happens when none of `ids` is saved.
    pub fn request_delete_connections(&mut self, ids: &[String], window: &mut Window, cx: &mut Context<Self>) {
        let targets: Vec<&ConnectionConfig> =
            ids.iter().filter_map(|id| self.saved_configs.iter().find(|config| &config.id == id)).collect();
        let Some(first) = targets.first() else { return };
        let count = count_arg(targets.len());
        // `connectionDeleteConfirmMessage` / `connectionDeleteMenuLabel`.
        let (message, confirm_label) = if targets.len() > 1 {
            (
                t_args(cx, "contextMenu.confirmDeleteSelectedMessage", &[("count", &count)]),
                t_args(cx, "contextMenu.deleteSelectedConnections", &[("count", &count)]),
            )
        } else {
            (
                t_args(cx, "contextMenu.confirmDeleteMessage", &[("name", &first.name)]),
                t(cx, "contextMenu.deleteConnection"),
            )
        };
        let ids: Vec<String> = targets.iter().map(|config| config.id.clone()).collect();
        let workspace = cx.weak_entity();
        let title = t(cx, "contextMenu.confirmDeleteTitle");
        let confirm = cx.new(|_| DeleteConfirm { title, message, confirm_label, ids, workspace });
        self.delete_confirm = Some(confirm.downgrade());
        // No entrance / exit transition (parity-gaps "Transitions"): a closed confirm leaves the
        // tree at once instead of sliding up.
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(DELETE_CONFIRM_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(confirm.clone())
        });
    }

    /// `confirmDelete` (`useSidebarConnectionMutationRuntime.ts:111-128`): removes the
    /// connections (their Keychain accounts and sidebar entries go too) and prunes their
    /// timeout-inheritance ids ([`service::delete_connections`]), then disconnects each one
    /// (failures only logged) and toasts `connection.deleted` / `deletedSelected {count}`
    /// (2000 ms). A failure toasts `connection.saveFailed {message}` (5000 ms).
    pub fn confirm_delete_connections(&mut self, ids: &[String], cx: &mut Context<Self>) {
        self.delete_confirm = None;
        if ids.is_empty() {
            return;
        }
        let (Some(services), Some(mut settings)) =
            (cx.try_global::<Services>().cloned(), cx.try_global::<EditorSettingsView>().cloned())
        else {
            return;
        };
        let ids = ids.to_vec();
        let removed_ids = ids.clone();
        let count = ids.len();
        let base = settings.clone();
        let task = on_runtime(async move {
            let removed = service::delete_connections(&services, &ids, &mut settings).await;
            if removed.is_ok() {
                // Removal already succeeded; a failed disconnect must not turn it into a
                // failed delete (Vue does not await these either).
                for id in ids {
                    let state = services.state.clone();
                    tokio::spawn(async move {
                        if let Err(error) = dbx_app::connect::disconnect(&state, &id, None).await {
                            eprintln!("DBX_GPUI connection-delete-disconnect-failed {id} {error}");
                        }
                    });
                }
            }
            (removed, settings)
        });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |this, cx| {
                let removed = match outcome {
                    Ok((removed, settings)) => {
                        // The settings copy holds what was stored, even after a failure; only
                        // the keys the delete changed go into the live global.
                        merge_connection_settings(&base, &settings, cx);
                        removed
                    }
                    Err(error) => Err(error),
                };
                if removed.is_ok() {
                    // `removeConnections`: `invalidateObjectDdlCache({ connectionId })` per id (`CS:3413`).
                    for id in &removed_ids {
                        // `invalidateCompletionCache(id)` (`CS:3412`).
                        crate::redis::completion_cache::completion_cache(cx).borrow_mut().invalidate(id, None);
                        crate::ddl::invalidate_object_metadata(crate::ddl::cache::MetadataMatch::connection(id), cx)
                            .detach();
                    }
                }
                this.reload_connections(cx);
                let message = match removed {
                    Ok(()) if count > 1 => t_args(cx, "connection.deletedSelected", &[("count", &count_arg(count))]),
                    Ok(()) => t(cx, "connection.deleted"),
                    Err(error) => {
                        return toast(
                            t_args(cx, "connection.saveFailed", &[("message", &error)]),
                            FAILURE_TOAST_MS,
                            cx,
                        );
                    }
                };
                toast(message, SHORT_TOAST_MS, cx);
            });
        })
        .detach();
    }
}

/// The delete confirm (`SidebarTreeItemDialogs.vue:218-237`) inside a `Root` dialog 400 px
/// wide, drawn as `DialogContent` (`grid gap-4 p-4 text-sm`, the `icon-sm` ghost X at `top-2
/// right-2`): the title (`text-base leading-none font-medium`), the message (`text-sm
/// text-muted-foreground`), and the footer (`bg-muted/50 border-t p-4`, `sm:justify-end
/// gap-2`) with Cancel (outline, `dangerDialog.cancel`) and the destructive menu label.
pub struct DeleteConfirm {
    title: SharedString,
    message: SharedString,
    confirm_label: SharedString,
    ids: Vec<String>,
    workspace: WeakEntity<Workspace>,
}

impl DeleteConfirm {
    pub fn title(&self) -> &SharedString {
        &self.title
    }

    pub fn message(&self) -> &SharedString {
        &self.message
    }

    pub fn confirm_label(&self) -> &SharedString {
        &self.confirm_label
    }

    pub fn ids(&self) -> &[String] {
        &self.ids
    }
}

impl Render for DeleteConfirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let cancel = dialog_close_slot(
            "connection-delete-cancel-slot",
            text_button(
                "connection-delete-cancel",
                t(cx, "dangerDialog.cancel"),
                ButtonVariant::Outline,
                false,
                &theme,
            ),
        );
        let ids = self.ids.clone();
        let workspace = self.workspace.clone();
        // `showDeleteConfirm = false; confirmDelete()`: the button's handler runs, then
        // `DialogClose` closes the dialog.
        let confirm = dialog_close_slot(
            "connection-delete-confirm-slot",
            text_button(
                "connection-delete-confirm",
                self.confirm_label.clone(),
                ButtonVariant::Destructive,
                false,
                &theme,
            )
            .on_click(move |_, _, cx| {
                let _ = workspace.update(cx, |workspace, cx| workspace.confirm_delete_connections(&ids, cx));
            }),
        );
        let close_x = dialog_close_slot(
            "connection-delete-x-slot",
            icon_button("connection-delete-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme),
        );
        v_flex()
            .debug_selector(|| "connection-delete-dialog".into())
            .relative()
            .w_full()
            .min_w_0()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .child(
                v_flex()
                    .p(ds(16.))
                    .gap(ds(16.))
                    .child(
                        div()
                            .debug_selector(|| "connection-delete-title".into())
                            .text_size(ds(16.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(self.title.clone()),
                    )
                    .child(
                        div()
                            .debug_selector(|| "connection-delete-message".into())
                            .min_w_0()
                            .text_color(theme.muted_foreground)
                            .child(self.message.clone()),
                    ),
            )
            .child(
                h_flex()
                    .debug_selector(|| "connection-delete-footer".into())
                    .w_full()
                    .justify_end()
                    .gap(ds(8.))
                    .p(ds(16.))
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.5))
                    .child(cancel)
                    .child(confirm),
            )
            .child(div().absolute().top(ds(8.)).right(ds(8.)).child(close_x))
    }
}
