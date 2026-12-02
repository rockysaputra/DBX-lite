//! The create key dialog of the key pane (`RedisKeyBrowser.vue` `openCreateKeyDialog`, P5.2 Task 8). The dialog
//! lives in `redis::create_key`; this file opens it over the pane's backend and list and forwards what it says.

use gpui_kit::{Context, Entity, Subscription, Window};

use super::KeyPane;
use crate::redis::create_key::{open_create_key_dialog, CreateKeyArgs, CreateKeyDialog, CreateKeyEvent};

/// What the pane keeps of the open dialog.
#[derive(Default)]
pub struct CreateState {
    dialog: Option<Entity<CreateKeyDialog>>,
    subscription: Option<Subscription>,
}

impl CreateState {
    pub fn new(_cx: &mut Context<KeyPane>) -> Self {
        CreateState::default()
    }

    /// Whether a create dialog is open.
    pub fn is_open(&self) -> bool {
        self.dialog.is_some()
    }
}

impl KeyPane {
    /// (Public as a test seam.) The toolbar Plus button (`initial_name` `None`) and the group menu's Create key (`path + separator`).
    pub fn open_create_key(&mut self, initial_name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.create.dialog.is_some() {
            return;
        }
        let args = CreateKeyArgs {
            backend: self.backend.clone(),
            connection_id: self.connection_id.clone(),
            db: self.db,
            list: self.list.clone(),
            initial_name,
            clock: self.clock.clone(),
        };
        let Some(dialog) = open_create_key_dialog(args, window, cx) else { return };
        let subscription =
            cx.subscribe_in(&dialog, window, |this, _, event: &CreateKeyEvent, window, cx| match event {
                CreateKeyEvent::Toast(text, ms) => this.toast(text.clone(), *ms, cx),
                CreateKeyEvent::Selected(raw) => this.select_key(Some(raw.clone()), cx),
                CreateKeyEvent::Closed => {
                    // Deferred, so an event the dialog emits after `Closed` still reaches the pane.
                    cx.defer_in(window, |this, window, cx| {
                        this.create.dialog = None;
                        this.create.subscription = None;
                        window.focus(&this.focus, cx);
                    });
                }
            });
        self.create.dialog = Some(dialog);
        self.create.subscription = Some(subscription);
    }

    /// The open create dialog (a test seam).
    pub fn create_dialog(&self) -> Option<Entity<CreateKeyDialog>> {
        self.create.dialog.clone()
    }
}
