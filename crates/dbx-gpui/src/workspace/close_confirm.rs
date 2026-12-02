//! Closing tabs, with the unsaved-changes prompt.
//!
//! Mirrors `stores/queryStore.ts`: `closeTab` (`QS:3454-3509`), `shouldConfirmTabClose`
//! (`:3511-3514`), `showDirtyTabCloseConfirm` (`:3221-3231`), `closeConfirmDirtyTabIds`
//! (`:3209-3219`), the batch close (`beginBatchClose` / `continuePendingBatchClose`,
//! `:3390-3445`), `forceClosePendingTab`, `forceCloseAllPendingTabs` and `cancelClosePendingTab`
//! (`:3516-3567`); and the dialog of `components/layout/AppTabBar.vue:200-252`.
//!
//! Every close goes through [`Workspace::request_close_tabs`] (one tab or many). A tab that is
//! dirty while `confirmUnsavedSqlClose` is on (a dirty structure tab always) stops the batch: it
//! becomes active and the dialog asks. Discard closes it and the batch goes on; Discard All closes
//! the rest; Cancel stops. Save hands the tab to the SQL save flow (Task 9; disabled until then).
//!
//! Closing a tab runs P2.4's `QuerySurface::close_session` (rollback, cancel, client sessions) or
//! P2.6's `TableDataSurface::close`, drops the content entity and its subscriptions, then removes
//! the record (`TabStore::remove`). The result rows are dropped first and their cache rows deleted
//! (`QuerySurface::discard_results_for_close`, P2.7 Task 7); the freed pages go back to the OS off the
//! UI thread (`memory::release_after_free_in_background`).

use crate::workspace::metrics::{ds, ds_px, ds_px_cx};
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{
    anchored, deferred, div, prelude::*, rgb, App, Bounds, Context, Entity, EventEmitter, FontWeight, Pixels,
    SharedString, Subscription, WeakEntity, Window,
};

use super::editor_group::TabContent;
use super::Workspace;
use crate::connection_dialog::widgets::{button_frame, icon_button, text_button, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::settings::editor::EditorSettingsView;
use crate::tabs::model::{TabId, TabMode};
use crate::tabs::presentation::{display_title, TabCtx};
use crate::theme::{with_opacity, DbxTheme};

/// `DialogContent class="sm:max-w-md"`.
pub const CLOSE_CONFIRM_WIDTH: f32 = 448.;

/// A choice in the dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseConfirmEvent {
    Cancel,
    Discard,
    DiscardAll,
    Save,
    SaveAll,
}

impl CloseConfirmEvent {
    fn selector(self) -> &'static str {
        match self {
            CloseConfirmEvent::Cancel => "close-confirm-cancel",
            CloseConfirmEvent::Discard => "close-confirm-discard",
            CloseConfirmEvent::DiscardAll => "close-confirm-discard-all",
            CloseConfirmEvent::Save => "close-confirm-save",
            CloseConfirmEvent::SaveAll => "close-confirm-save-all",
        }
    }
}

/// The pending close (`pendingCloseTabId`, `pendingBatchCloseTabIds`) and the open dialog.
#[derive(Default)]
pub(super) struct CloseFlow {
    pub(super) pending: Option<TabId>,
    pub(super) batch: Option<Vec<TabId>>,
    pub(super) dialog: Option<WeakEntity<CloseConfirm>>,
    /// `pendingAppCloseAction` (`App.vue`): Quit or Close Window waits on the dialog (`app_close.rs`).
    pub(super) app_action: Option<super::app_menu::CloseAction>,
    /// `isConfirmingAppClose`: the dialog is in its app-close context.
    pub(super) confirming_app: bool,
    /// Bumped per dialog: only the current one's dismissal cancels.
    seq: u64,
    _release: Option<Subscription>,
}

/// The unsaved-changes dialog (`AppTabBar.vue:200-252`), in the overlay layer.
pub struct CloseConfirm {
    /// The tab the dialog is about (`pendingCloseTabId`).
    pub pending: TabId,
    /// `closeConfirmDirtyTabIds`, with their titles.
    pub dirty: Vec<TabId>,
    titles: Vec<SharedString>,
    message: SharedString,
    seq: u64,
    /// A button was pressed: the dialog's dismissal is not a Cancel.
    decided: bool,
    /// The hover list (`closeConfirmListOpen`) and where its trigger is.
    list_open: bool,
    trigger: Bounds<Pixels>,
    workspace: WeakEntity<Workspace>,
}

impl EventEmitter<CloseConfirmEvent> for CloseConfirm {}

impl CloseConfirm {
    pub fn message(&self) -> &SharedString {
        &self.message
    }

    fn choose(&mut self, choice: CloseConfirmEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.decided = true;
        cx.emit(choice);
        // The dialog closes first, so a next dirty tab of the batch opens its own dialog on top.
        window.close_dialog(cx);
        let _ = self.workspace.update(cx, |workspace, cx| workspace.on_close_choice(choice, window, cx));
    }
}

/// `confirmUnsavedSqlClose` (default on).
pub(super) fn confirm_setting(cx: &App) -> bool {
    cx.try_global::<EditorSettingsView>().is_none_or(EditorSettingsView::confirm_unsaved_sql_close)
}

impl Workspace {
    /// The open close confirm, if any.
    pub fn close_confirm(&self) -> Option<Entity<CloseConfirm>> {
        self.close_flow.dialog.as_ref().and_then(WeakEntity::upgrade)
    }

    /// A close is waiting on the dialog (`pendingCloseTabId` or a batch is set).
    pub(super) fn close_in_progress(&self) -> bool {
        self.close_flow.pending.is_some() || self.close_flow.batch.is_some()
    }

    /// `shouldConfirmTabClose` (`QS:3511-3514`).
    pub(super) fn should_confirm_close(&self, id: &str, cx: &App) -> bool {
        let store = self.tab_store.read(cx);
        let Some(tab) = store.tab(id) else { return false };
        let dirty = store.is_dirty(id);
        if tab.mode == TabMode::Structure {
            return dirty;
        }
        confirm_setting(cx) && dirty
    }

    /// Closes `ids` (`closeTab` for one, `closeTabsByIds` for several), asking first for each tab
    /// with unsaved changes. A request while a batch waits joins it (`beginBatchClose`).
    pub fn request_close_tabs(&mut self, ids: Vec<TabId>, window: &mut Window, cx: &mut Context<Self>) {
        let mut unique: Vec<TabId> = Vec::new();
        for id in ids {
            if !unique.contains(&id) && self.tab_store.read(cx).tab(&id).is_some() {
                unique.push(id);
            }
        }
        if unique.is_empty() {
            return;
        }
        match &mut self.close_flow.batch {
            Some(batch) => {
                for id in unique {
                    if !batch.contains(&id) {
                        batch.push(id);
                    }
                }
            }
            None => self.close_flow.batch = Some(unique),
        }
        self.continue_batch_close(window, cx);
    }

    /// `continuePendingBatchClose`: the first tab that needs a confirm stops the batch; without one,
    /// every remaining tab closes.
    pub(super) fn continue_batch_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(batch) = self.close_flow.batch.take() else { return };
        let remaining: Vec<TabId> = batch.into_iter().filter(|id| self.tab_store.read(cx).tab(id).is_some()).collect();
        if remaining.is_empty() {
            return;
        }
        if let Some(dirty) = remaining.iter().find(|id| self.should_confirm_close(id, cx)).cloned() {
            self.close_flow.batch = Some(remaining);
            self.show_close_confirm(dirty, window, cx);
            return;
        }
        for id in remaining {
            self.force_close_tab(&id, cx);
        }
    }

    /// `closeConfirmDirtyTabIds`.
    pub(super) fn close_confirm_dirty_ids(&self, cx: &App) -> Vec<TabId> {
        if self.close_flow.confirming_app {
            return self.app_close_dirty_ids(cx);
        }
        match &self.close_flow.batch {
            Some(batch) => batch.iter().filter(|id| self.should_confirm_close(id, cx)).cloned().collect(),
            None => self.close_flow.pending.iter().filter(|id| self.tab_store.read(cx).is_dirty(id)).cloned().collect(),
        }
    }

    /// `showDirtyTabCloseConfirm`: the tab becomes active, then the dialog opens (or, when one is
    /// already open, shows the new state).
    pub(super) fn show_close_confirm(&mut self, id: TabId, window: &mut Window, cx: &mut Context<Self>) {
        self.close_flow.pending = Some(id.clone());
        self.focus_tab(&id, cx);
        let dirty = self.close_confirm_dirty_ids(cx);
        let titles: Vec<SharedString> = {
            let store = self.tab_store.read(cx);
            let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
            dirty
                .iter()
                .filter_map(|dirty| store.tab(dirty))
                .map(|tab| {
                    let connection = self.saved_connection(&tab.connection_id);
                    let ctx = TabCtx { tab, connection, group_path: None };
                    display_title(&ctx, false, &translate).into()
                })
                .collect()
        };
        // `closeConfirmMessage` (`AppTabBar.vue:72-83`): the focused tab's title, or the first one.
        let current = dirty.iter().position(|dirty| *dirty == id).or((!dirty.is_empty()).then_some(0));
        let title = current.and_then(|index| titles.get(index)).map(|title| title.to_string()).unwrap_or_default();
        let count = dirty.len().to_string();
        // `closeConfirmMessage`: the app-close context has its own texts (`AppTabBar.vue:72-83`).
        let app = self.close_flow.confirming_app;
        let key = match (dirty.len() > 1, app) {
            (true, true) => "editor.unsavedChangesAppCloseMultipleMessage",
            (true, false) => "editor.unsavedChangesBatchCloseMultipleMessage",
            (false, true) => "editor.unsavedChangesAppCloseMessage",
            (false, false) => "editor.unsavedChangesMessage",
        };
        let message = t_args(cx, key, &[("count", &count), ("title", &title)]);

        if let Some(open) = self.close_confirm() {
            open.update(cx, |confirm, cx| {
                confirm.pending = id;
                confirm.dirty = dirty;
                confirm.titles = titles;
                confirm.message = message;
                cx.notify();
            });
            return;
        }
        self.close_flow.seq += 1;
        let seq = self.close_flow.seq;
        let workspace = cx.weak_entity();
        let confirm = cx.new(|_| CloseConfirm {
            pending: id,
            dirty,
            titles,
            message,
            seq,
            decided: false,
            list_open: false,
            trigger: Bounds::default(),
            workspace,
        });
        // An Escape or an outside press dismisses the dialog: `@update:open` → `cancelClosePendingTab`.
        self.close_flow._release = Some(cx.observe_release(&confirm, |this, confirm: &mut CloseConfirm, cx| {
            if !confirm.decided && this.close_flow.seq == confirm.seq {
                this.cancel_close(cx);
            }
        }));
        self.close_flow.dialog = Some(confirm.downgrade());
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(CLOSE_CONFIRM_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(confirm.clone())
        });
    }

    /// `cancelClosePendingTab`.
    pub(super) fn cancel_close(&mut self, cx: &mut Context<Self>) {
        self.close_flow.pending = None;
        self.close_flow.batch = None;
        self.close_flow.dialog = None;
        // `cancelPendingAppClose`: the quit is off.
        self.close_flow.app_action = None;
        self.close_flow.confirming_app = false;
        cx.notify();
    }

    /// A button of the dialog.
    fn on_close_choice(&mut self, choice: CloseConfirmEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.close_flow.dialog = None;
        // The app-close context discards the text, never the tab (`forceClosePendingTab`, `:3516-3527`).
        if self.close_flow.confirming_app
            && matches!(choice, CloseConfirmEvent::Discard | CloseConfirmEvent::DiscardAll)
        {
            self.discard_for_app_close(choice == CloseConfirmEvent::DiscardAll, window, cx);
            return;
        }
        match choice {
            CloseConfirmEvent::Cancel => self.cancel_close(cx),
            // `forceClosePendingTab`: the tab closes and the batch goes on (`resumePendingBatchCloseAfter`).
            CloseConfirmEvent::Discard => {
                let Some(id) = self.close_flow.pending.take() else { return };
                if let Some(batch) = &mut self.close_flow.batch {
                    batch.retain(|pending| *pending != id);
                }
                self.force_close_tab(&id, cx);
                self.continue_batch_close(window, cx);
            }
            // `forceCloseAllPendingTabs`: the batch (or the pending tab) closes without asking again.
            CloseConfirmEvent::DiscardAll => {
                let pending = self.close_flow.pending.take();
                let ids = self.close_flow.batch.take().unwrap_or_else(|| pending.into_iter().collect());
                for id in ids {
                    self.force_close_tab(&id, cx);
                }
            }
            // `handleSaveTab`: the pending tab saves, then closes (`saved_sql.rs`).
            CloseConfirmEvent::Save => {
                let Some(id) = self.close_flow.pending.take() else { return };
                self.save_pending_tab(id, window, cx);
            }
            // `handleSaveAllPendingTabClose`.
            CloseConfirmEvent::SaveAll => self.save_all_pending(window, cx),
        }
    }

    /// `closeTab(id, { force: true })`: the session closes (rollback, cancel, client sessions), the
    /// content and its subscriptions are dropped, and the record leaves the store.
    pub(super) fn force_close_tab(&mut self, id: &str, cx: &mut Context<Self>) {
        // `persistSavedSqlEditorPosition` (`QS:3463`): a saved tab remembers its cursor.
        self.persist_saved_sql_position(id, cx);
        match self.contents.remove(id) {
            Some(TabContent::Query(surface)) => {
                // `clearResultRunSnapshots` + `deleteTabResultSnapshot` + `releaseTabResultObjectPayloads`
                // (`QS:3476-3480`): the cache rows go, the rows are freed now and the pages are given back
                // to the OS off the UI thread (P2.7 Task 7).
                surface.update(cx, |surface, cx| surface.discard_results_for_close(cx));
                surface.update(cx, |surface, cx| surface.close_session(cx)).detach();
                if self.query_surface.as_ref() == Some(&surface) {
                    self.query_surface = None;
                }
            }
            Some(TabContent::Data(surface)) => surface.update(cx, |surface, cx| surface.close(cx)).detach(),
            // The editor holds no session: dropping it drops its loads (their answers find no entity).
            // A collection browser cancels its runs; pending grid edits never ask (as a data tab:
            // `isTabDirty` is false for every mode but query and structure, `QS:3192-3202`).
            Some(TabContent::Document(browser)) => {
                self.document_tabs.forget(id);
                browser.update(cx, |browser, cx| browser.close(cx)).detach();
            }
            // A Redis tab holds no session and is never dirty: dropping it drops its loads.
            Some(TabContent::Structure(_) | TabContent::RedisBrowser(_) | TabContent::RedisDashboard(_)) | None => {}
        }
        self.tab_subscriptions.remove(id);
        self.update_groups(cx, |group, cx| group.forget_rename(id, cx));
        self.tab_store.update(cx, |store, cx| {
            store.remove(id);
            cx.notify();
        });
        self.repaint_tabs(cx);
        self.schedule_result_cache_trim(cx);
    }
}

/// `variant="secondary" class="border-border"`: `bg-secondary text-secondary-foreground
/// hover:bg-secondary/80` with a border.
fn secondary_button(id: &'static str, label: SharedString, theme: &DbxTheme) -> gpui_kit::Stateful<gpui_kit::Div> {
    let hover = with_opacity(theme.secondary, 0.8);
    // `Default` carries no hover of its own, so this one is the only `hover`.
    button_frame(id, ButtonVariant::Default, false, theme)
        .h(ds(32.))
        .px(ds(10.))
        .bg(theme.secondary)
        .text_color(theme.secondary_foreground)
        .border_color(theme.border)
        .hover(move |style| style.bg(hover))
        .child(label)
}

impl Render for CloseConfirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let bulk = self.dirty.len() > 1;
        let count = self.dirty.len().to_string();
        let button = |this: gpui_kit::Stateful<gpui_kit::Div>, choice: CloseConfirmEvent, cx: &mut Context<Self>| {
            this.on_click(cx.listener(move |confirm, _, window, cx| confirm.choose(choice, window, cx)))
        };
        let cancel = button(
            text_button(
                CloseConfirmEvent::Cancel.selector(),
                t(cx, "common.cancel"),
                ButtonVariant::Outline,
                false,
                &theme,
            ),
            CloseConfirmEvent::Cancel,
            cx,
        );
        let discard = button(
            secondary_button(CloseConfirmEvent::Discard.selector(), t(cx, "editor.discardChanges"), &theme),
            CloseConfirmEvent::Discard,
            cx,
        );
        // Save hands the tab to the SQL save flow (`handleSaveTab`, `saved_sql.rs`).
        let save = button(
            text_button(
                CloseConfirmEvent::Save.selector(),
                t(cx, "savedSql.save"),
                ButtonVariant::Default,
                false,
                &theme,
            ),
            CloseConfirmEvent::Save,
            cx,
        );
        let discard_all = bulk.then(|| {
            button(
                secondary_button(CloseConfirmEvent::DiscardAll.selector(), t(cx, "editor.discardAllChanges"), &theme),
                CloseConfirmEvent::DiscardAll,
                cx,
            )
        });
        let save_all = bulk.then(|| {
            button(
                text_button(
                    CloseConfirmEvent::SaveAll.selector(),
                    t(cx, "editor.saveAllChanges"),
                    ButtonVariant::Default,
                    false,
                    &theme,
                ),
                CloseConfirmEvent::SaveAll,
                cx,
            )
        });
        let close_x = button(
            icon_button("close-confirm-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme),
            CloseConfirmEvent::Cancel,
            cx,
        );

        // `unsavedChangesViewList {count}`: a hover popover listing the dirty tabs (`w-72`, `max-h-48`).
        let list_trigger = bulk.then(|| {
            div()
                .id("close-confirm-list-trigger")
                .debug_selector(|| "close-confirm-list-trigger".into())
                .text_size(ds(14.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .on_hover(cx.listener(|confirm, hovered: &bool, _, cx| {
                    confirm.list_open = *hovered;
                    cx.notify();
                }))
                .child(t_args(cx, "editor.unsavedChangesViewList", &[("count", &count)]))
                .child({
                    let bounds = cx.entity().downgrade();
                    gpui_kit::canvas(
                        move |b, _, cx| {
                            let _ = bounds.update(cx, |confirm, _| confirm.trigger = b);
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full()
                })
        });
        let list = (bulk && self.list_open).then(|| {
            let rows = self.dirty.iter().zip(&self.titles).map(|(id, title)| {
                let current = *id == self.pending;
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap(ds(8.))
                    .rounded(ds(6.))
                    .px(ds(8.))
                    .py(ds(6.))
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .when(current, |row| row.bg(theme.muted).text_color(theme.foreground))
                    .when(!current, |row| row.text_color(theme.muted_foreground))
                    .child(div().size(ds(6.)).flex_shrink_0().rounded_full().bg(if current {
                        theme.foreground
                    } else {
                        with_opacity(theme.muted_foreground, 0.5)
                    }))
                    .child(div().min_w_0().truncate().child(title.clone()))
            });
            let origin = self.trigger.bottom_left();
            deferred(
                anchored().position(origin).snap_to_window_with_margin(ds_px_cx(8., cx)).child(
                    v_flex()
                        .id("close-confirm-list")
                        .debug_selector(|| "close-confirm-list".into())
                        .occlude()
                        .w(ds(288.))
                        .p(ds(8.))
                        .gap(ds(4.))
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .text_color(theme.popover_foreground)
                        .on_hover(cx.listener(|confirm, hovered: &bool, _, cx| {
                            confirm.list_open = *hovered;
                            cx.notify();
                        }))
                        .child(
                            div()
                                .px(ds(8.))
                                .pb(ds(4.))
                                .text_size(ds(12.))
                                .line_height(ds(16.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .child(t_args(cx, "editor.unsavedChangesListTitle", &[("count", &count)])),
                        )
                        .child(
                            v_flex().id("close-confirm-list-rows").max_h(ds(192.)).overflow_y_scroll().children(rows),
                        ),
                ),
            )
            .with_priority(2)
        });

        v_flex()
            .debug_selector(|| "close-confirm".into())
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
                        h_flex()
                            .debug_selector(|| "close-confirm-title".into())
                            .items_center()
                            .gap(ds(8.))
                            .text_size(ds(16.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            // `AlertTriangle class="h-5 w-5 text-amber-500"`.
                            .child(
                                gpui_kit::svg()
                                    .path(IconName::TriangleAlert.path())
                                    .size(ds(20.))
                                    .text_color(rgb(0xfe9a00)),
                            )
                            .child(t(cx, "editor.unsavedChangesTitle")),
                    )
                    .child(
                        v_flex()
                            .id("close-confirm-body")
                            .min_w_0()
                            .max_h(ds(480.))
                            .overflow_y_scroll()
                            .gap(ds(8.))
                            .child(
                                div()
                                    .debug_selector(|| "close-confirm-message".into())
                                    .min_w_0()
                                    .text_color(theme.muted_foreground)
                                    .child(self.message.clone()),
                            )
                            .children(list_trigger),
                    ),
            )
            .child(
                h_flex()
                    .debug_selector(|| "close-confirm-footer".into())
                    .w_full()
                    .flex_wrap()
                    .justify_end()
                    .gap(ds(8.))
                    .p(ds(16.))
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.5))
                    .child(cancel)
                    .children(discard_all)
                    .children(save_all)
                    .child(discard)
                    .child(save),
            )
            .child(div().absolute().top(ds(8.)).right(ds(8.)).child(close_x))
            .children(list)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Modifiers, TestAppContext, VisualTestContext};

    use super::*;
    use crate::query::executor::QueryTarget;
    use crate::query::QuerySurface;
    use crate::workspace::tests::setup;

    fn target() -> QueryTarget {
        QueryTarget { connection_id: "c1".into(), database: "main".into(), schema: None, catalog: None }
    }

    fn open(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, sql: &str) -> Entity<QuerySurface> {
        let sql = sql.to_string();
        let surface = cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_query_tab(target(), Some(sql), None, window, cx))
        });
        cx.run_until_parked();
        surface
    }

    fn edit(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext, sql: &str) {
        let sql = sql.to_string();
        cx.update(|window, cx| surface.update(cx, |surface, cx| surface.set_sql(&sql, window, cx)));
        cx.run_until_parked();
    }

    fn id(surface: &Entity<QuerySurface>, cx: &mut VisualTestContext) -> TabId {
        cx.update(|_, cx| surface.read(cx).tab_id().to_string())
    }

    fn close(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, ids: Vec<TabId>) {
        cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.request_close_tabs(ids, window, cx)));
        cx.run_until_parked();
    }

    fn tab_count(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> usize {
        cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().len())
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector}"));
        cx.simulate_click(bounds.center(), Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn dirty_close_asks_and_cancel_keeps_tab(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let first = open(&workspace, &mut cx, "");
        let second = open(&workspace, &mut cx, "");
        edit(&first, &mut cx, "select 1");
        let first_id = id(&first, &mut cx);
        close(&workspace, &mut cx, vec![first_id.clone()]);
        assert!(cx.debug_bounds("close-confirm").is_some());
        // The dialog activates the tab it asks about.
        assert_eq!(cx.update(|_, cx| workspace.read(cx).active_tab_id(cx)), Some(first_id.clone()));
        assert!(cx.debug_bounds("close-confirm-discard-all").is_none(), "one dirty tab: no bulk actions");
        click(&mut cx, "close-confirm-cancel");
        assert!(cx.debug_bounds("close-confirm").is_none());
        assert_eq!(tab_count(&workspace, &mut cx), 2);
        drop(second);
    }

    #[gpui_kit::test]
    fn discard_closes_and_rolls_back_txn(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let surface = open(&workspace, &mut cx, "");
        edit(&surface, &mut cx, "update t set a = 1");
        // SQLite has no manual transactions (`supportsTransaction`); a session id stands in for one.
        cx.update(|_, cx| {
            surface.update(cx, |surface, cx| {
                surface.update_run_state(|state| state.txn_session = Some("no-such-session".into()), cx)
            })
        });
        let tab = id(&surface, &mut cx);
        close(&workspace, &mut cx, vec![tab]);
        click(&mut cx, "close-confirm-discard");
        assert_eq!(tab_count(&workspace, &mut cx), 0);
        // `close_session` took the transaction (rollback, then the session closes).
        crate::query::query_surface::tests::wait_until(&mut cx, |cx| {
            cx.update(|_, cx| surface.read(cx).run_state().txn_session.is_none())
        });
    }

    #[gpui_kit::test]
    fn batch_close_lists_dirty_tabs_once(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let a = open(&workspace, &mut cx, "");
        let b = open(&workspace, &mut cx, "");
        let c = open(&workspace, &mut cx, "");
        edit(&a, &mut cx, "select 1");
        edit(&b, &mut cx, "select 2");
        let ids = vec![id(&a, &mut cx), id(&b, &mut cx), id(&c, &mut cx), id(&a, &mut cx)];
        close(&workspace, &mut cx, ids);
        let confirm = cx.update(|_, cx| workspace.read(cx).close_confirm()).expect("dialog");
        cx.update(|_, cx| assert_eq!(confirm.read(cx).dirty.len(), 2, "each dirty tab once"));
        assert!(cx.debug_bounds("close-confirm-discard-all").is_some());
        assert!(cx.debug_bounds("close-confirm-list-trigger").is_some());
        // The clean tab is not closed while the batch waits.
        assert_eq!(tab_count(&workspace, &mut cx), 3);
        click(&mut cx, "close-confirm-discard-all");
        assert_eq!(tab_count(&workspace, &mut cx), 0);
        assert!(cx.debug_bounds("close-confirm").is_none());
    }

    #[gpui_kit::test]
    fn clean_close_does_not_ask(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let surface = open(&workspace, &mut cx, "select 1");
        let tab = id(&surface, &mut cx);
        close(&workspace, &mut cx, vec![tab]);
        assert!(cx.debug_bounds("close-confirm").is_none());
        assert_eq!(tab_count(&workspace, &mut cx), 0);
        // With `confirmUnsavedSqlClose` off a dirty tab closes too.
        cx.update(|_, cx| {
            cx.update_global::<EditorSettingsView, _>(|view, _| {
                view.set_raw("confirmUnsavedSqlClose", serde_json::Value::Bool(false))
            })
        });
        let dirty = open(&workspace, &mut cx, "");
        edit(&dirty, &mut cx, "select 2");
        let tab = id(&dirty, &mut cx);
        close(&workspace, &mut cx, vec![tab]);
        assert!(cx.debug_bounds("close-confirm").is_none());
        assert_eq!(tab_count(&workspace, &mut cx), 0);
    }

    #[gpui_kit::test]
    fn closing_tab_frees_surface(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let surface = open(&workspace, &mut cx, "select 1");
        let weak = surface.downgrade();
        let tab = id(&surface, &mut cx);
        drop(surface);
        close(&workspace, &mut cx, vec![tab]);
        // The session close finishes in the background, then nothing holds the surface.
        crate::query::query_surface::tests::wait_until(&mut cx, |_| weak.upgrade().is_none());
        assert!(weak.upgrade().is_none(), "the QuerySurface is dropped with its tab");
    }
}
