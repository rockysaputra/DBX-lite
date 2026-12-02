//! Quit and Close Window with unsaved tabs (P2.7 Task 6): the app-close drafts rule.
//!
//! Mirrors `App.vue` (`requestAppClose`, `finishPendingAppClose`, `continuePendingAppCloseAfterSave`,
//! `:1635-1690`), `stores/queryStore.ts` (`requestAppCloseConfirmation` `:3722`, `shouldConfirmTabOnAppClose`
//! `:3205-3211`, `requiresAppCloseDraftPersist` `:3205`, `forceClosePendingTab` / `forceCloseAllPendingTabs`
//! `:3516-3548`, `discardTabChanges` `:3341`), `lib/app/appClosePersistence.ts`
//! (`finishAppCloseWithRequiredPersist`) and `stores/__tests__/queryStore.appCloseDrafts.spec.ts`.
//!
//! - `keep-drafts` (the default): dirty query tabs are not asked about; their text is persisted with the
//!   open tabs. A dirty structure tab is still asked.
//! - `prompt`: every dirty tab is asked, through the unsaved-changes dialog in its app-close context
//!   (`close_confirm.rs`). Discard reverts the text (the tab stays), Save writes it, Cancel stops the quit.
//! - When the drafts must be persisted (`confirmUnsavedSqlClose` on, `keep-drafts`, a dirty query tab) a
//!   failed write cancels the close and toasts `settings.appCloseDraftPersistFailed` for 8 s; otherwise
//!   the write is best effort.
//!
//! The first-time close-action prompt, the AI-runs prompt and the update guard of `App.vue` belong to
//! later phases (`parity-gaps.md`).

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{App, Context, Global, Window};

use super::app_menu::{complete_close, CloseAction};
use super::close_confirm::confirm_setting;
use super::shortcuts::CurrentWorkspace;
use super::title_bar::Toast;
use super::Workspace;
use crate::i18n::t_args;
use crate::settings::editor::EditorSettingsView;
use crate::tabs::model::{TabId, TabMode};

/// `toast(.., 8000)`.
const PERSIST_FAILED_TOAST: Duration = Duration::from_millis(8_000);

/// Replaces what happens once the quit is allowed (tests record it instead of quitting).
pub struct AppCloseHook(pub Rc<dyn Fn(CloseAction, &mut App)>);

impl Global for AppCloseHook {}

/// What Quit, Close Window and the window's close button do: the workspace decides (`requestAppClose`),
/// or, without one, the close completes at once.
pub fn request_close(action: CloseAction, cx: &mut App) {
    let current = cx.try_global::<CurrentWorkspace>().and_then(|current| Some((current.0.upgrade()?, current.1)));
    let Some((workspace, window)) = current else {
        finish(action, cx);
        return;
    };
    let result = window.update(cx, |_, window, cx| {
        workspace.update(cx, |workspace, cx| workspace.request_app_close(action, window, cx))
    });
    if result.is_err() {
        finish(action, cx);
    }
}

fn finish(action: CloseAction, cx: &mut App) {
    match cx.try_global::<AppCloseHook>().map(|hook| hook.0.clone()) {
        Some(hook) => hook(action, cx),
        None => complete_close(action, cx),
    }
}

/// `keepUnsavedTabsDraftsOnAppClose` (`appCloseUnsavedTabsMode === "keep-drafts"`, the default).
fn keep_drafts(cx: &App) -> bool {
    cx.try_global::<EditorSettingsView>().is_none_or(|view| view.app_close_unsaved_tabs_mode() == "keep-drafts")
}

impl Workspace {
    /// `shouldConfirmTabOnAppClose`.
    fn should_confirm_on_app_close(&self, id: &str, cx: &App) -> bool {
        if !self.should_confirm_close(id, cx) {
            return false;
        }
        !keep_drafts(cx) || self.tab_store.read(cx).tab(id).is_some_and(|tab| tab.mode != TabMode::Query)
    }

    /// `closeConfirmDirtyTabIds` in the app-close context.
    pub(super) fn app_close_dirty_ids(&self, cx: &App) -> Vec<TabId> {
        self.tab_store
            .read(cx)
            .tabs()
            .iter()
            .filter(|tab| self.should_confirm_on_app_close(&tab.id, cx))
            .map(|tab| tab.id.clone())
            .collect()
    }

    /// `requiresAppCloseDraftPersist`: the close must not go ahead unless the drafts reached the disk.
    pub fn requires_app_close_draft_persist(&self, cx: &App) -> bool {
        let store = self.tab_store.read(cx);
        confirm_setting(cx)
            && keep_drafts(cx)
            && store.tabs().iter().any(|tab| tab.mode == TabMode::Query && store.is_dirty(&tab.id))
    }

    /// `requestAppCloseConfirmation`: the first tab that needs a prompt opens the dialog.
    fn request_app_close_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(first) = self.app_close_dirty_ids(cx).first().cloned() else { return false };
        self.close_flow.confirming_app = true;
        self.show_close_confirm(first, window, cx);
        true
    }

    /// `requestAppClose` (`App.vue:1678-1689`).
    pub fn request_app_close(&mut self, action: CloseAction, window: &mut Window, cx: &mut Context<Self>) {
        // A quit already waits on a dialog or a write.
        if self.close_in_progress() || self.close_flow.app_action.is_some() {
            return;
        }
        if self.tab_store.read(cx).has_dirty_tabs() {
            self.close_flow.app_action = Some(action);
            if self.request_app_close_confirmation(window, cx) {
                return;
            }
        }
        self.finish_app_close(action, window, cx);
    }

    /// `continuePendingAppCloseAfterSave` (`App.vue:1670-1676`): after a Save or a Discard, ask about the
    /// next tab or finish.
    pub(super) fn continue_app_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(action) = self.close_flow.app_action else { return };
        self.close_flow.confirming_app = false;
        if self.tab_store.read(cx).has_dirty_tabs() && self.request_app_close_confirmation(window, cx) {
            return;
        }
        self.finish_app_close(action, window, cx);
    }

    /// The dialog's Discard / Discard All in the app-close context: the text goes back to its baseline.
    pub(super) fn discard_for_app_close(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        let pending = self.close_flow.pending.take();
        let ids: Vec<TabId> = if all { self.app_close_dirty_ids(cx) } else { pending.into_iter().collect() };
        for id in ids {
            self.discard_tab_changes(&id, window, cx);
        }
        self.continue_app_close(window, cx);
    }

    /// `discardTabChanges` (`QS:3341-3358`): a query tab's text returns to `originalSql` (empty for a
    /// saved file without one, and then also the baseline of a scratch tab); a structure tab's draft goes.
    pub(super) fn discard_tab_changes(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((mode, original, saved)) = self
            .tab_store
            .read(cx)
            .tab(id)
            .map(|tab| (tab.mode.clone(), tab.original_sql.clone(), tab.saved_sql_id.is_some()))
        else {
            return false;
        };
        // A structure tab drops its draft (`QS:3343-3346`).
        if mode == TabMode::Structure {
            return self.discard_structure_draft(id, cx);
        }
        if mode != TabMode::Query {
            return false;
        }
        let text = original.clone().unwrap_or_default();
        // The record takes the text now: the surface's event only lands after this update, and the
        // caller asks `has_dirty_tabs` right away (a stale record would reopen the dialog).
        self.tab_store.update(cx, |store, cx| {
            if let Some(tab) = store.tab_mut(id) {
                if original.is_none() && !saved {
                    tab.original_sql = Some(String::new());
                }
                tab.sql = text.clone();
                cx.notify();
            }
        });
        if let Some(surface) = self.contents.get(id).and_then(|content| content.query().cloned()) {
            surface.update(cx, |surface, cx| surface.set_sql(&text, window, cx));
        }
        true
    }

    /// `finishPendingAppClose` (`App.vue:1635-1668`): the open tabs are written, then the close completes.
    /// A required write that fails cancels it.
    pub(super) fn finish_app_close(&mut self, action: CloseAction, _window: &mut Window, cx: &mut Context<Self>) {
        self.close_flow.app_action = None;
        self.close_flow.confirming_app = false;
        // The payload is built on the task's first turn, after the effects of what ran before it (a
        // discarded text reaches the record through the surface's event) have been applied.
        cx.spawn(async move |this, cx| {
            let Ok((required, flushed)) =
                this.update(cx, |this, cx| (this.requires_app_close_draft_persist(cx), this.flush_open_tabs(cx)))
            else {
                return;
            };
            let result = flushed.await;
            if let (true, Err(message)) = (required, &result) {
                let message = message.clone();
                let _ = this.update(cx, |_, cx| {
                    Toast::show(
                        t_args(cx, "settings.appCloseDraftPersistFailed", &[("message", &message)]),
                        PERSIST_FAILED_TOAST,
                        cx,
                    )
                });
                return;
            }
            cx.update(|cx| finish(action, cx));
        })
        .detach();
    }
}
