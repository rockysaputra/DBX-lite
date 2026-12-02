//! The two group dialogs (`SidebarTreeItemDialogs.vue:241-272`, `AppSidebar.vue:312-327`):
//!
//! - "Move to new group" / header "New Group" (360 px): a name input, Cancel and Create, Create
//!   disabled while the name is blank.
//! - "Delete group" (400 px): the confirm message, the "also delete connections" checkbox, Cancel
//!   and the destructive button. While the delete runs, Escape and clicks outside do not close
//!   it, the X is hidden and every control is disabled (`updateDeleteGroupDialogOpen`,
//!   `preventDeleteGroupDialogDismiss`).
//!
//! Both are drawn like the connection delete confirm (`DialogContent` `grid gap-4 p-4 text-sm`,
//! `DialogFooter` `bg-muted/50 border-t p-4`).

use crate::workspace::metrics::{ds, ds_px};
use std::time::Duration;

use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{
    div, percentage, prelude::*, svg, Animation, AnimationExt as _, Context, Entity, FontWeight, IntoElement, Render,
    SharedString, Subscription, Transformation, WeakEntity, Window,
};

use super::tree::SidebarTree;
use crate::connection_dialog::widgets::{
    button_frame, dialog_close_slot, icon_button, native_checkbox, text_button, text_input, ButtonVariant,
};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::sidebar::node::NodeType;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::title_bar::Toast;

/// `SidebarTreeItemDialogs.vue:242`: `sm:max-w-[360px]`.
pub const NEW_GROUP_DIALOG_WIDTH: f32 = 360.;
/// `SidebarTreeItemDialogs.vue:255`: `sm:max-w-[400px]`.
pub const DELETE_GROUP_DIALOG_WIDTH: f32 = 400.;
/// `connection.groupDeleted`, `connection.groupsDeleted`.
const DELETED_TOAST_MS: u64 = 2_000;
/// `connection.saveFailed`.
const FAILED_TOAST_MS: u64 = 5_000;

/// The dialog frame: `DialogContent` plus `DialogFooter`.
pub(super) fn frame(
    id: &'static str,
    theme: &DbxTheme,
    title_id: &'static str,
    title: SharedString,
    body: impl IntoElement,
    footer: impl IntoElement,
    close: Option<impl IntoElement>,
) -> impl IntoElement {
    v_flex()
        .debug_selector(move || id.to_string())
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
                        .debug_selector(move || title_id.to_string())
                        .text_size(ds(16.))
                        .line_height(ds(16.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .child(body),
        )
        .child(
            h_flex()
                .w_full()
                .justify_end()
                .gap(ds(8.))
                .p(ds(16.))
                .border_t_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.muted, 0.5))
                .child(footer),
        )
        .children(close.map(|close| div().absolute().top(ds(8.)).right(ds(8.)).child(close)))
}

// ---------------------------------------------------------------------- move to new group

/// "Move to new group" (the item menu) and the header's "New Group": a name for a new top-level
/// group that takes `ids`.
pub struct NewGroupDialog {
    tree: WeakEntity<SidebarTree>,
    ids: Vec<String>,
    input: Entity<InputState>,
    /// The header variant stays open on an empty Enter; the item variant closes
    /// (`confirmMoveToNewGroup` closes whatever `createGroupAndMoveConnection` returns).
    stays_open_when_blank: bool,
    _enter: Subscription,
}

impl NewGroupDialog {
    fn new(
        tree: WeakEntity<SidebarTree>,
        ids: Vec<String>,
        stays_open_when_blank: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx, "connectionGroup.groupNamePlaceholder");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let enter = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let created = this.confirm(window, cx);
                if created || !this.stays_open_when_blank {
                    window.close_dialog(cx);
                }
            }
        });
        NewGroupDialog { tree, ids, input, stays_open_when_blank, _enter: enter }
    }

    fn name(&self, cx: &gpui_kit::App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// The Create button is disabled while the name is blank.
    pub fn can_create(&self, cx: &gpui_kit::App) -> bool {
        !crate::connections::js::trim(&self.name(cx)).is_empty()
    }

    /// Types the name (test seam).
    pub fn set_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let name = name.to_string();
        self.input.update(cx, |input, cx| input.set_value(name, window, cx));
        cx.notify();
    }

    /// `confirmMoveToNewGroup`: creates the group and moves the connections into it.
    pub fn confirm(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let name = self.name(cx);
        let ids = self.ids.clone();
        let created = self.tree.update(cx, |tree, cx| tree.move_to_new_group(&name, ids, cx)).unwrap_or(false);
        if created {
            // The header variant (`confirmCreateSelectedGroup`) also leaves the multi-selection.
            if self.stays_open_when_blank {
                let _ = self.tree.update(cx, |tree, cx| tree.exit_multi_select(cx));
            }
        }
        created
    }
}

impl Render for NewGroupDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let can_create = self.can_create(cx);
        let cancel = dialog_close_slot(
            "sidebar-new-group-cancel-slot",
            text_button(
                "sidebar-new-group-cancel",
                t(cx, "dangerDialog.cancel"),
                ButtonVariant::Outline,
                false,
                &theme,
            ),
        );
        let create_label = t(cx, "connectionGroup.createGroup");
        let create = if can_create {
            dialog_close_slot(
                "sidebar-new-group-create-slot",
                text_button("sidebar-new-group-create", create_label, ButtonVariant::Default, false, &theme).on_click(
                    cx.listener(|this, _, window, cx| {
                        this.confirm(window, cx);
                    }),
                ),
            )
            .into_any_element()
        } else {
            // Disabled: a plain button, so a click does not close the dialog.
            text_button("sidebar-new-group-create", create_label, ButtonVariant::Default, true, &theme)
                .into_any_element()
        };
        let x = dialog_close_slot(
            "sidebar-new-group-x-slot",
            icon_button("sidebar-new-group-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme),
        );
        frame(
            "sidebar-new-group-dialog",
            &theme,
            "sidebar-new-group-title",
            t(cx, "connectionGroup.createGroup"),
            text_input(&self.input),
            h_flex().gap(ds(8.)).child(cancel).child(create),
            Some(x),
        )
    }
}

// ----------------------------------------------------------------------------- delete group

/// "Delete group": `connectionGroupDeleteConfirmMessage` and the checkbox.
pub struct DeleteGroupDialog {
    tree: WeakEntity<SidebarTree>,
    group_ids: Vec<String>,
    message: SharedString,
    confirm_label: SharedString,
    /// `deleteConnectionsWithGroup`.
    delete_connections: bool,
    /// `deletingConnectionGroups`.
    deleting: bool,
}

impl DeleteGroupDialog {
    pub fn message(&self) -> &SharedString {
        &self.message
    }

    pub fn confirm_label(&self) -> &SharedString {
        &self.confirm_label
    }

    pub fn delete_connections(&self) -> bool {
        self.delete_connections
    }

    pub fn is_deleting(&self) -> bool {
        self.deleting
    }

    /// Escape, a click outside and the X close the dialog only while nothing is being deleted.
    pub fn dismissable(&self) -> bool {
        !self.deleting
    }

    /// Ticks or clears the checkbox (disabled while deleting).
    pub fn set_delete_connections(&mut self, value: bool, cx: &mut Context<Self>) {
        if self.deleting {
            return;
        }
        self.delete_connections = value;
        cx.notify();
    }

    /// `confirmDeleteGroup`: deletes, then closes and toasts; a failure toasts and keeps the dialog.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.deleting || self.group_ids.is_empty() {
            return;
        }
        self.deleting = true;
        cx.notify();
        let count = self.group_ids.len();
        let ids = self.group_ids.clone();
        let with_connections = self.delete_connections;
        let Ok(task) = self.tree.update(cx, |tree, cx| tree.delete_groups(ids, with_connections, cx)) else {
            self.deleting = false;
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.deleting = false;
                match result {
                    Ok(_) => {
                        let message = if count > 1 {
                            t_args(cx, "connection.groupsDeleted", &[("count", &count.to_string())])
                        } else {
                            t(cx, "connection.groupDeleted")
                        };
                        Toast::show(message, Duration::from_millis(DELETED_TOAST_MS), cx);
                        window.close_dialog(cx);
                    }
                    Err(error) => {
                        let message = t_args(cx, "connection.saveFailed", &[("message", &error)]);
                        Toast::show(message, Duration::from_millis(FAILED_TOAST_MS), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for DeleteGroupDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let deleting = self.deleting;
        let cancel_label = t(cx, "dangerDialog.cancel");
        let cancel = if deleting {
            text_button("sidebar-delete-group-cancel", cancel_label, ButtonVariant::Outline, true, &theme)
                .into_any_element()
        } else {
            dialog_close_slot(
                "sidebar-delete-group-cancel-slot",
                text_button("sidebar-delete-group-cancel", cancel_label, ButtonVariant::Outline, false, &theme),
            )
            .into_any_element()
        };
        let spinner = deleting.then(|| {
            svg()
                .path(IconName::LoaderCircle.path())
                .size(ds(16.))
                .flex_shrink_0()
                .text_color(theme.destructive)
                .mr(ds(8.))
                .with_animation(
                    "sidebar-delete-group-spinner",
                    Animation::new(Duration::from_secs(1)).repeat(),
                    |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
                )
        });
        // Not a `DialogClose`: the dialog closes when the delete has finished.
        let confirm = button_frame("sidebar-delete-group-confirm", ButtonVariant::Destructive, deleting, &theme)
            .h(ds(32.))
            .px(ds(10.))
            .children(spinner)
            .child(self.confirm_label.clone())
            .when(!deleting, |button| button.on_click(cx.listener(|this, _, window, cx| this.confirm(window, cx))));

        let checked = self.delete_connections;
        // `flex items-start gap-2 rounded-md border border-border/70 px-3 py-2 text-sm`.
        let option = h_flex()
            .id("sidebar-delete-group-option")
            .debug_selector(|| "sidebar-delete-group-option".into())
            .items_start()
            .gap(ds(8.))
            .px(ds(12.))
            .py(ds(8.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(with_opacity(theme.border, 0.7))
            .when(deleting, |row| row.opacity(0.6).cursor_not_allowed())
            .when(!deleting, |row| {
                row.cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.set_delete_connections(!checked, cx)))
            })
            .child(native_checkbox(checked, deleting, &theme).size(ds(16.)).mt(ds(2.)))
            .child(div().min_w_0().child(t(cx, "connectionGroup.deleteConnectionsWithGroup")));

        let body = v_flex()
            .gap(ds(16.))
            .child(
                div()
                    .debug_selector(|| "sidebar-delete-group-message".into())
                    .min_w_0()
                    .text_color(theme.muted_foreground)
                    .child(self.message.clone()),
            )
            .child(option);
        let x = (!deleting).then(|| {
            dialog_close_slot(
                "sidebar-delete-group-x-slot",
                icon_button("sidebar-delete-group-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme),
            )
        });
        frame(
            "sidebar-delete-group-dialog",
            &theme,
            "sidebar-delete-group-title",
            t(cx, "connectionGroup.deleteGroupConfirmTitle"),
            body,
            h_flex().gap(ds(8.)).child(cancel).child(confirm),
            x,
        )
    }
}

// --------------------------------------------------------------------------------- opening

impl SidebarTree {
    /// `deleteConnectionGroup` (UC:390-396): the confirm for the given groups (the Delete key, the
    /// menu). Unknown ids and rows that are not groups are skipped; nothing opens without a group.
    pub fn request_delete_groups(
        &mut self,
        group_ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<DeleteGroupDialog>> {
        let targets: Vec<(String, String)> = group_ids
            .iter()
            .filter_map(|id| self.model.node(id))
            .filter(|node| node.node_type == NodeType::ConnectionGroup)
            .map(|node| (node.id.clone(), node.label.clone()))
            .collect();
        if targets.is_empty() {
            return None;
        }
        let count = targets.len().to_string();
        let (message, confirm_label) = if targets.len() > 1 {
            (
                t_args(cx, "connectionGroup.deleteSelectedGroupsConfirmMessage", &[("count", &count)]),
                t_args(cx, "connectionGroup.deleteSelectedGroups", &[("count", &count)]),
            )
        } else {
            (
                t_args(cx, "connectionGroup.deleteGroupConfirmMessage", &[("name", &targets[0].1)]),
                t(cx, "connectionGroup.deleteGroup"),
            )
        };
        let tree = cx.weak_entity();
        let dialog = cx.new(|_| DeleteGroupDialog {
            tree,
            group_ids: targets.into_iter().map(|(id, _)| id).collect(),
            message,
            confirm_label,
            delete_connections: false,
            deleting: false,
        });
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let dismissable = content.read(cx).dismissable();
            dialog
                .w(ds_px(DELETE_GROUP_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .overlay_closable(dismissable)
                .keyboard(dismissable)
                .child(content.clone())
        });
        Some(dialog)
    }

    /// "Move to new group" (`moveToNewGroup`) for the item menu, and the header's "New Group"
    /// (`openCreateSelectedGroupDialog`, `from_header`) for the selected connections.
    pub fn open_new_group_dialog(
        &mut self,
        ids: Vec<String>,
        from_header: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<NewGroupDialog> {
        let tree = cx.weak_entity();
        let dialog = cx.new(|cx| NewGroupDialog::new(tree, ids, from_header, window, cx));
        let content = dialog.clone();
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(NEW_GROUP_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(content.clone())
        });
        let input = dialog.read(cx).input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        dialog
    }
}
