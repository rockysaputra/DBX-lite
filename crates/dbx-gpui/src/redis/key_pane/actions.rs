//! Row and batch actions of the key pane (P5.2 Task 7): the batch buttons of the toolbar, the delete requests of
//! a key, a group and the selection (`RKB:1643-1680`, `deleteKeyRaws` `:1753-1797`), and the batch expiry
//! (`:1811-1914`, dialog in `redis::batch_expiry`).
//!
//! A delete confirms in the shared [`DangerConfirm`] (no suppress toggle, no production gate: R2), then sends the
//! raws in chunks of [`KEY_MUTATION_BATCH_SIZE`] one after the other. A failed chunk reloads the list instead of
//! claiming what an earlier chunk deleted. A batch expiry keeps only the failed keys checked.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::{h_flex, tooltip::Tooltip};
use gpui_kit::{prelude::*, AnyElement, App, AsyncApp, Context, Entity, Subscription, Window};

use super::KeyPane;
use crate::connection_dialog::widgets::{button_frame, icon, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::redis::backend::RedisKeyBackend;
use crate::redis::batch_expiry::{open_batch_expiry_dialog, BatchExpiryArgs, BatchExpiryDialog, BatchExpiryEvent};
use crate::redis::expiry::{apply_batch_policy, BatchExpirySummary, ExpiryPolicy};
use crate::redis::key_pane::KeyPaneEvent;
use crate::redis::keylist::{chunk_key_raws, RawKey, KEY_MUTATION_BATCH_SIZE};
use crate::theme::DbxTheme;
use crate::widgets::danger_confirm::{open_danger_dialog, DangerConfirm, DangerConfirmEvent};
use crate::widgets::virtual_list::RowId;
use crate::workspace::metrics::ds;

/// `toast(message, 5000)`: a backend failure and the partial result.
const FAILURE_TOAST_MS: u64 = 5_000;
/// `toast(t("redis.batchExpirySuccess"), 3000)`.
const SUCCESS_TOAST_MS: u64 = 3_000;

/// State the pane keeps for the actions: the delete in flight and the open batch expiry dialog.
#[derive(Default)]
pub struct ActionsState {
    /// `deletingKeys`.
    deleting: bool,
    batch_dialog: Option<Entity<BatchExpiryDialog>>,
    batch_subscription: Option<Subscription>,
}

impl ActionsState {
    pub fn new(_cx: &mut Context<KeyPane>) -> Self {
        ActionsState::default()
    }
}

/// What a confirmed delete needs, taken in one pane update so no borrow crosses an await.
struct DeleteJob {
    backend: Rc<dyn RedisKeyBackend>,
    connection_id: String,
    db: u32,
    keys: Vec<RawKey>,
}

impl KeyPane {
    // -------------------------------------------------------------------------------- toolbar buttons

    /// The toolbar buttons shown while something is checked: batch expiry and batch delete (`RKB:3171-3172`).
    pub(super) fn render_batch_buttons(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let busy = self.selection_busy(cx);
        let count = self.checked_count();
        let expiry_title = t(cx, "redis.batchExpiry");
        let expiry = button_frame("redis-batch-expiry", ButtonVariant::Ghost, busy, &theme)
            .debug_selector(|| "redis-batch-expiry".into())
            .h(ds(24.))
            .px(ds(6.))
            .gap(ds(4.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .child(icon(IconName::Clock, 12., theme.foreground))
            .child(expiry_title.clone())
            .when(!busy, |b| b.on_click(cx.listener(|this, _, window, cx| this.open_batch_expiry(window, cx))))
            .tooltip(move |window, cx| Tooltip::new(expiry_title.clone()).build(window, cx));
        let delete = button_frame("redis-batch-delete", ButtonVariant::Ghost, busy, &theme)
            .debug_selector(|| "redis-batch-delete".into())
            .h(ds(24.))
            .px(ds(6.))
            .gap(ds(4.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .text_color(theme.destructive)
            .child(icon(IconName::Trash2, 12., theme.destructive))
            .child(count.to_string())
            .when(!busy, |b| b.on_click(cx.listener(|this, _, window, cx| this.request_batch_delete(window, cx))));
        h_flex().items_center().gap(ds(4.)).flex_shrink_0().child(expiry).child(delete).into_any_element()
    }

    // ------------------------------------------------------------------------------- delete requests

    /// The hover delete button of a leaf (`requestKeyDelete`, `RKB:1668-1678`).
    pub fn request_key_delete(&mut self, raw: RawKey, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection_busy(cx) {
            return;
        }
        let Some(display) = self.list.read(cx).store().get(&raw).map(|rec| rec.display.to_string()) else { return };
        self.confirm_delete(display, vec![raw], false, window, cx);
    }

    /// The hover delete button and the context menu row of a group (`requestGroupDelete`, `:1655-1666`).
    pub fn request_group_delete(&mut self, group: RowId, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection_busy(cx) {
            return;
        }
        let separator = self.separator(cx);
        let (title, keys) = {
            let shared = self.shared.borrow();
            let Some(tree) = shared.display_tree() else { return };
            let Some(path) = tree.group_paths(&group) else { return };
            (path.join(&separator), tree.group_key_raws(&group))
        };
        self.confirm_delete(title, keys, false, window, cx);
    }

    /// The batch delete button (`requestBatchDelete`, `:1643-1653`).
    pub fn request_batch_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.checked_count() == 0 || self.selection_busy(cx) {
            return;
        }
        let loaded_search = self.list.read(cx).search().is_fuzzy_key_search();
        let title = t(cx, "redis.selectedKeys").to_string();
        let keys = self.checked_in_list_order(cx);
        self.confirm_delete(title, keys, loaded_search, window, cx);
    }

    /// The checked raws in list order (Vue's `Set` keeps insertion order; the selection here is a hash set, and a
    /// batch must chunk the same way every time).
    fn checked_in_list_order(&self, cx: &App) -> Vec<RawKey> {
        let list = self.list.read(cx);
        let mut keys = self.checked_keys();
        keys.sort_by_key(|key| list.store().index_of(key).unwrap_or(u32::MAX));
        keys
    }

    /// The Danger confirm of `pendingDanger` (`RKB:3580`): `closeOnConfirm: false`, the run closes it.
    fn confirm_delete(
        &mut self,
        title: String,
        keys: Vec<RawKey>,
        loaded_search: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if keys.is_empty() {
            return;
        }
        let details_key =
            if loaded_search { "redis.deleteLoadedSearchKeysDetails" } else { "redis.deleteGroupDetails" };
        let details = t_args(cx, details_key, &[("target", &title), ("count", &keys.len().to_string())]);
        let mut spec = DangerConfirm::new("");
        spec.message = Some(t(cx, "dangerDialog.deleteMessage"));
        spec.details = Some(details.to_string());
        spec.confirm_label = Some(t(cx, "dangerDialog.deleteConfirm"));
        spec.show_suppress = false;
        spec.close_on_confirm = false;
        spec.destructive = true;
        let mut ticket = open_danger_dialog(spec, window, cx);
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            // The first Confirm starts the run; later answers queue behind it and are dropped with the ticket.
            let confirmed = loop {
                match ticket.next().await {
                    Some(DangerConfirmEvent::Confirmed { .. }) => {
                        let job = this.update(cx, |pane, cx| pane.begin_delete(&keys, cx));
                        match job {
                            Ok(Some(job)) => break job,
                            // A delete is already running: this confirm does nothing.
                            Ok(None) => continue,
                            Err(_) => return,
                        }
                    }
                    None | Some(DangerConfirmEvent::Cancelled) => return,
                    Some(_) => {}
                }
            };
            ticket.update(cx, |dialog, cx| dialog.set_loading(true, cx));
            let DeleteJob { backend, connection_id, db, keys } = confirmed;
            let mut deleted = 0u64;
            let mut failure = None;
            for chunk in chunk_key_raws(&keys, KEY_MUTATION_BATCH_SIZE) {
                let raws = chunk.iter().map(|key| key.to_string()).collect();
                match backend.delete_keys(&connection_id, db, raws).await {
                    Ok(count) => deleted += count,
                    Err(message) => {
                        failure = Some(message);
                        break;
                    }
                }
            }
            let _ = this.update(cx, |pane, cx| pane.finish_delete(&keys, deleted, failure, cx));
            ticket.close(cx);
        })
        .detach();
    }

    /// `deleteKeyRaws` up to the first request: the unique raws, late SCAN pages ignored, Fetch All stopped. `None`
    /// when a delete is already running or nothing is left to delete.
    fn begin_delete(&mut self, keys: &[RawKey], cx: &mut Context<Self>) -> Option<DeleteJob> {
        let mut seen = HashSet::new();
        let unique: Vec<RawKey> = keys.iter().filter(|key| seen.insert((*key).clone())).cloned().collect();
        if unique.is_empty() || self.actions.deleting {
            return None;
        }
        self.actions.deleting = true;
        // Ignore a late SCAN page while an explicit mutation changes this result set; the stop flag of an
        // unfinished Fetch All is part of the invalidation.
        self.list.update(cx, |list, _| {
            list.invalidate(true);
        });
        self.set_mutating(true, cx);
        Some(DeleteJob {
            backend: self.backend.clone(),
            connection_id: self.connection_id.clone(),
            db: self.db,
            keys: unique,
        })
    }

    /// The end of `deleteKeyRaws`: the keys leave the list and the stats drop by what the server deleted, or a
    /// failure toasts and reloads (an earlier chunk's deletions are not claimed).
    fn finish_delete(&mut self, keys: &[RawKey], deleted: u64, failure: Option<String>, cx: &mut Context<Self>) {
        match failure {
            None => {
                self.list.update(cx, |list, cx| list.remove_deleted(keys, deleted, cx));
                self.clear_selection(cx);
                cx.emit(KeyPaneEvent::KeysDeleted(keys.to_vec()));
            }
            Some(message) => {
                self.toast(message, FAILURE_TOAST_MS, cx);
                self.list.update(cx, |list, cx| list.request_reload(cx));
            }
        }
        self.actions.deleting = false;
        self.set_mutating(false, cx);
    }

    // ----------------------------------------------------------------------------------- batch expiry

    /// The batch expiry button (`openBatchExpiryDialog`, `:1865-1872`): freezes the checked raws.
    pub fn open_batch_expiry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.checked_count() == 0 || self.selection_busy(cx) || self.actions.batch_dialog.is_some() {
            return;
        }
        let args = BatchExpiryArgs { keys: self.checked_in_list_order(cx), clock: self.clock.clone() };
        let Some(dialog) = open_batch_expiry_dialog(args, window, cx) else { return };
        let subscription =
            cx.subscribe_in(&dialog, window, |this, _, event: &BatchExpiryEvent, window, cx| match event {
                BatchExpiryEvent::Toast(text, ms) => this.toast(text.clone(), *ms, cx),
                BatchExpiryEvent::Apply { keys, policy } => {
                    this.run_batch_expiry(keys.clone(), policy.clone(), window, cx)
                }
                BatchExpiryEvent::Closed => {
                    this.actions.batch_dialog = None;
                    this.actions.batch_subscription = None;
                    window.focus(&this.focus, cx);
                }
            });
        self.actions.batch_dialog = Some(dialog);
        self.actions.batch_subscription = Some(subscription);
    }

    /// The open batch expiry dialog (a test seam).
    pub fn batch_expiry_dialog(&self) -> Option<Entity<BatchExpiryDialog>> {
        self.actions.batch_dialog.clone()
    }

    /// Whether a delete is running (`deletingKeys`).
    pub fn is_deleting(&self) -> bool {
        self.actions.deleting
    }

    /// `saveBatchExpiry` after the validation (`:1884-1914`).
    fn run_batch_expiry(
        &mut self,
        keys: Vec<RawKey>,
        policy: ExpiryPolicy,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_mutating(true, cx);
        let (backend, connection_id, db) = (self.backend.clone(), self.connection_id.clone(), self.db);
        cx.spawn_in(window, async move |this, cx| {
            let summary = apply_batch_policy(&*backend, &connection_id, db, &keys, &policy).await;
            let _ = this.update_in(cx, |pane, window, cx| pane.finish_batch_expiry(keys, &policy, summary, window, cx));
        })
        .detach();
    }

    /// What follows the batch: the metadata of the confirmed keys, the checks, the toasts; the dialog closes in
    /// every case.
    fn finish_batch_expiry(
        &mut self,
        keys: Vec<RawKey>,
        policy: &ExpiryPolicy,
        summary: BatchExpirySummary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let failed: HashSet<RawKey> = summary.failed.iter().cloned().collect();
        let confirmed: Vec<RawKey> = {
            let mut seen = HashSet::new();
            keys.iter().filter(|key| !failed.contains(*key) && seen.insert((*key).clone())).cloned().collect()
        };
        let ttl = batch_ttl(policy, (self.clock)());
        self.list.update(cx, |list, cx| list.apply_batch_ttl(&confirmed, ttl, cx));
        if failed.is_empty() {
            self.clear_selection(cx);
            let text = t_args(cx, "redis.batchExpirySuccess", &[("count", &summary.applied.to_string())]);
            self.toast(text, SUCCESS_TOAST_MS, cx);
        } else {
            // Keep only the keys that were not updated so they can be retried directly.
            self.retain_checked(&failed, cx);
            let text = t_args(
                cx,
                "redis.batchExpiryPartial",
                &[("success", &summary.applied.to_string()), ("failed", &failed.len().to_string())],
            );
            self.toast(text, FAILURE_TOAST_MS, cx);
        }
        // Surface the underlying cause as well; the count toast above keeps the partial result.
        if let Some(message) = summary.errors.first() {
            self.toast(message.clone(), FAILURE_TOAST_MS, cx);
        }
        self.set_mutating(false, cx);
        if let Some(dialog) = self.actions.batch_dialog.clone() {
            dialog.update(cx, |dialog, cx| dialog.finish(window, cx));
        }
    }
}

/// The TTL a confirmed batch left on its keys (`applyBatchExpiryMetadata`, `RKB:1840-1863`): `-1` for no expiry,
/// the TTL, or for an expiry time the seconds left (`Math.ceil` of now); `None` when that is not positive, which
/// means EXPIREAT deleted the keys.
pub(crate) fn batch_ttl(policy: &ExpiryPolicy, now_ms: i64) -> Option<i64> {
    match policy {
        ExpiryPolicy::None => Some(-1),
        ExpiryPolicy::Ttl(ttl) => Some(*ttl),
        ExpiryPolicy::At(at) => {
            let remaining = at - now_ms.div_euclid(1_000) - i64::from(now_ms.rem_euclid(1_000) != 0);
            (remaining > 0).then_some(remaining)
        }
    }
}
