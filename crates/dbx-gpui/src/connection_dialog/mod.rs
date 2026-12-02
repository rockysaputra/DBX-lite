//! The connection dialog and the prompts a connect can raise (password, SSH host key / secret).

pub mod config;
pub mod database_info;
pub mod dialog;
pub mod footer;
pub(crate) mod modal_queue;
pub mod overlay;
pub mod password_prompt;
pub mod picker;
pub mod production_databases;
pub mod ssh_prompt;
pub mod visible_databases;
pub mod widgets;

#[cfg(test)]
mod tests;

pub use dialog::{ConnectionDialog, ConnectionDialogEvent, DialogMode, DialogStep, TestScope, TestState};
pub use overlay::OverlayHost;
pub use password_prompt::PasswordPromptQueue;

/// Installs the dialog's key bindings and the app-wide prompts (`AppDialogs.vue:386-387`): the
/// password prompt queue and both SSH gateways. Call once at startup, after `gpui_kit::init`.
pub fn init(cx: &mut gpui_kit::App) {
    dialog::init(cx);
    config::init(cx);
    password_prompt::init(cx);
    ssh_prompt::init(cx);
}
