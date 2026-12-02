//! Inline rename of a group or a connection (`TreeItem.vue:1033-1064, 1086-1138, 1558-1567`).
//!
//! The label turns into an input (`min-w-0 flex-1 truncate bg-transparent border
//! border-primary/50 rounded px-1 outline-none`) holding the name, focused and selected. Enter or
//! blur commits, Escape cancels. An empty or unchanged name does nothing. A group saves through
//! the layout, a connection through the repository (`renameConnection`).

use crate::workspace::metrics::ds;
use std::time::Duration;

use gpui_kit::component::input::{Input, InputEvent, InputState, SelectAll};
use gpui_kit::{div, prelude::*, Action as _, Context, Entity, MouseButton, Subscription, Window};

use super::tree::{SidebarEvent, SidebarTree};
use crate::i18n::t_args;
use crate::sidebar::node::NodeType;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::title_bar::Toast;

/// `toast(t("connection.saveFailed", ...), 5000)`.
const SAVE_FAILED_TOAST_MS: u64 = 5_000;

/// A Queries file row (`saved-sql-file` with a `savedSqlId`).
fn is_saved_sql_file(node: &crate::sidebar::node::TreeNode) -> bool {
    node.node_type.as_str() == "saved-sql-file" && crate::saved_sql::rules::node_saved_sql_id(node).is_some()
}

/// The row being renamed.
#[derive(Clone, Debug)]
pub(super) struct Renaming {
    pub id: String,
}

/// The one input every rename uses, and the subscription that commits on Enter or blur.
pub(super) fn new_rename_input(
    window: &mut Window,
    cx: &mut Context<SidebarTree>,
) -> (Entity<InputState>, Subscription) {
    let input = cx.new(|cx| InputState::new(window, cx));
    let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
        InputEvent::PressEnter { .. } => this.finish_rename(true, window, cx),
        InputEvent::Blur => this.finish_rename(false, window, cx),
        _ => {}
    });
    (input, subscription)
}

impl SidebarTree {
    /// The row whose name is being edited.
    pub fn renaming_id(&self) -> Option<&str> {
        self.renaming.as_ref().map(|renaming| renaming.id.as_str())
    }

    /// The text in the rename input.
    pub fn rename_text(&self, cx: &gpui_kit::App) -> String {
        self.rename_input.read(cx).value().to_string()
    }

    /// Types into the rename input (test seam and paste target).
    pub fn set_rename_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        self.rename_input.update(cx, |input, cx| input.set_value(text, window, cx));
    }

    /// `startRenameGroup` / `startRenameConnection`: the input shows the current label, focused
    /// and selected. Other row types do not rename inline.
    pub fn start_rename(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(node) = self.model.node(id) else { return false };
        let renamable = match node.node_type {
            NodeType::ConnectionGroup => true,
            NodeType::Connection => node.connection_id.is_some(),
            _ => is_saved_sql_file(node),
        };
        if !renamable {
            return false;
        }
        // `startRenameSavedSql`: the name is edited without its `.sql`.
        let label = if is_saved_sql_file(node) {
            crate::saved_sql::rules::strip_sql_extension(&node.label)
        } else {
            node.label.clone()
        };
        self.renaming = Some(Renaming { id: id.to_string() });
        self.rename_input.update(cx, |input, cx| {
            input.set_value(label, window, cx);
            input.focus(window, cx);
        });
        // `focusSidebarRenameInput`: focus and select on the next frame, once the input is drawn.
        cx.spawn_in(window, async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(16)).await;
            let _ = cx.update(|window, cx| window.dispatch_action(SelectAll.boxed_clone(), cx));
        })
        .detach();
        cx.notify();
        true
    }

    /// Enter (`enter`) or blur: commits the name in the input.
    pub(super) fn finish_rename(&mut self, enter: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Enter hides the input, which then blurs: only the first call acts (issue #681).
        let Some(renaming) = self.renaming.take() else { return };
        let name = self.rename_input.read(cx).value().to_string();
        if enter {
            window.focus(&self.focus, cx);
        }
        cx.notify();
        self.commit_rename(&renaming.id, &name, cx);
    }

    /// Escape: the input goes away and nothing changes.
    pub fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.renaming.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    /// The data step of a rename (`finishRenameGroup`, `finishRenameConnection`): a blank or
    /// unchanged name is a no-op, a group renames in the layout, a connection saves through the
    /// repository.
    pub fn commit_rename(&mut self, id: &str, name: &str, cx: &mut Context<Self>) {
        let Some(node) = self.model.node(id) else { return };
        let trimmed = crate::connections::js::trim(name).to_string();
        if is_saved_sql_file(node) {
            // `finishRenameSavedSql`: `.sql` is added; an unchanged name does nothing.
            let Some(file_id) = crate::saved_sql::rules::node_saved_sql_id(node).map(str::to_string) else { return };
            let normalized = crate::saved_sql::rules::ensure_sql_extension(&trimmed);
            if trimmed.is_empty() || normalized == node.label {
                return;
            }
            cx.emit(SidebarEvent::RenameSavedSql { file_id, name: normalized });
            return;
        }
        if trimmed.is_empty() || trimmed == node.label {
            return;
        }
        match node.node_type {
            NodeType::ConnectionGroup => self.rename_group(id, &trimmed, cx),
            NodeType::Connection => {
                let Some(connection_id) = node.connection_id.clone() else { return };
                self.rename_connection(connection_id, trimmed, cx);
            }
            _ => {}
        }
    }

    fn rename_connection(&mut self, connection_id: String, name: String, cx: &mut Context<Self>) {
        // `renameConnection` skips a connection that already has this name.
        if self.config(&connection_id).is_none_or(|config| config.name == name) {
            return;
        }
        let save = self.backend.rename_connection(connection_id.clone(), name.clone());
        cx.spawn(async move |this, cx| {
            let result = save.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    if let Some(config) = this.configs.iter_mut().find(|config| config.id == connection_id) {
                        config.name = name;
                    }
                    this.rebuild_roots(cx);
                    cx.emit(SidebarEvent::ConnectionsChanged);
                }
                Err(message) => {
                    let text = t_args(cx, "connection.saveFailed", &[("message", &message)]);
                    Toast::show(text, Duration::from_millis(SAVE_FAILED_TOAST_MS), cx);
                }
            });
        })
        .detach();
    }

    /// The input drawn in place of the label.
    pub(super) fn render_rename_input(&self, theme: &DbxTheme, font_size: f32) -> impl IntoElement {
        div()
            .debug_selector(|| "sidebar-rename-input".into())
            .min_w_0()
            .flex_1()
            .h(ds((font_size * 1.25).ceil() + 2.))
            .px(ds(4.))
            .rounded(ds(4.))
            .border_1()
            .border_color(with_opacity(theme.primary, 0.5))
            .overflow_hidden()
            // `@click.stop`: a click in the input is not a click on the row.
            .id("sidebar-rename-field")
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(Input::new(&self.rename_input).appearance(false).bordered(false).h_full().text_size(ds(font_size)))
    }
}

impl SidebarTree {
    /// The rename input's focus handle (test seam).
    pub fn rename_input_focus(&self, cx: &gpui_kit::App) -> gpui_kit::FocusHandle {
        use gpui_kit::Focusable as _;
        self.rename_input.read(cx).focus_handle(cx)
    }
}

impl SidebarTree {
    /// Enter in the rename input (tests).
    pub fn finish_rename_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_rename(true, window, cx);
    }
}
