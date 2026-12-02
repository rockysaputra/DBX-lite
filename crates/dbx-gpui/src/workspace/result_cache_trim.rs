//! The workspace side of the result runtime cache (P2.7 Task 7, P2.4 Ruling R3): which tab is in front,
//! the cross-tab trim and the start-up prune.
//!
//! Mirrors `stores/queryStore.ts`:
//! - `trimResultCache` (`QS:7428-7445`) through `scheduleResultCacheTrim` / `runRequestedResultCacheTrim`
//!   (`QS:7447-7480`): every tab but the active one that shows a result is a candidate; the least recently
//!   accessed are evicted until at most [`MAX_CACHED_RESULTS`] remain within [`MAX_CACHED_RESULT_BYTES`]
//!   (`selectInactiveResultEvictions`). A request while a trim runs queues one more pass. Vue schedules it
//!   after a result is assigned; it also runs here after a tab switch and a close, as the brief asks;
//! - the active-tab watcher (`QS:7484-7496`, `App.vue:1270`): the tab in front touches its result and reads
//!   an evicted one back; the tab in front is never evicted;
//! - `scheduleResultCacheMaintenance` (`QS:2236-2243`) once the open tabs are restored: the rows the restored
//!   tabs name are live, every other row is pruned by `pruneTabResultSnapshots` (512 MiB, 24 h orphan grace,
//!   30 days); restored data tabs drop their snapshot (`QS:2177-2182`).
//!
//! The size estimate walks every cell, so it runs on the runtime's blocking pool over shared `Arc`s; the
//! writes and the prune run on the runtime ([`ResultCacheService`]). Nothing here blocks a frame.

use gpui_kit::Context;

use super::editor_group::TabContent;
use super::Workspace;
use crate::services;
use crate::tabs::model::TabId;
use crate::tabs::persist::PersistedResults;
use crate::tabs::result_cache::{
    cache_key, estimate_sets_bytes, select_inactive_result_evictions, Residency, MAX_CACHED_RESULTS,
    MAX_CACHED_RESULT_BYTES,
};
use crate::tabs::result_cache_service::ResultCacheService;

/// The trim's bookkeeping (`resultCacheTrimRequested` / `resultCacheTrimRunning`) and the tab last seen in
/// front.
#[derive(Default)]
pub(super) struct ResultCacheTrim {
    requested: bool,
    running: bool,
    front: Option<TabId>,
}

impl Workspace {
    /// The active tab changed: the old one leaves the front, the new one comes to it (and reads an evicted
    /// result back), and a trim is scheduled.
    pub(super) fn sync_result_cache_front(&mut self, cx: &mut Context<Self>) {
        let active = self.active_tab_id(cx);
        if active == self.result_trim.front {
            return;
        }
        // A tab whose content is not built yet is picked up by the next change of the store.
        if active.as_ref().is_some_and(|id| !self.contents.contains_key(id)) {
            return;
        }
        let previous = std::mem::replace(&mut self.result_trim.front, active.clone());
        if let Some(surface) = previous.and_then(|id| self.contents.get(&id)).and_then(TabContent::query).cloned() {
            surface.update(cx, |surface, cx| surface.set_front(false, cx));
        }
        if let Some(surface) = active.and_then(|id| self.contents.get(&id)).and_then(TabContent::query).cloned() {
            surface.update(cx, |surface, cx| surface.set_front(true, cx));
        }
        self.schedule_result_cache_trim(cx);
    }

    /// `scheduleResultCacheTrim`: one trim at a time; a request while it runs queues another pass.
    pub(super) fn schedule_result_cache_trim(&mut self, cx: &mut Context<Self>) {
        if ResultCacheService::for_app(cx).is_none() {
            return;
        }
        self.result_trim.requested = true;
        if self.result_trim.running {
            return;
        }
        self.result_trim.running = true;
        cx.spawn(async move |this, cx| loop {
            let job = this.update(cx, |this, cx| {
                if !std::mem::take(&mut this.result_trim.requested) {
                    this.result_trim.running = false;
                    return None;
                }
                Some(this.result_trim_selection(cx))
            });
            let Ok(Some(selection)) = job else { break };
            let ids = selection.await;
            let evictions = this.update(cx, |this, cx| this.evict_results(&ids, cx)).unwrap_or_default();
            for eviction in evictions {
                eviction.await;
            }
        })
        .detach();
    }

    /// `trimResultCache`'s selection: the candidates in tab order with their rows (shared) and access time;
    /// the estimate and `selectInactiveResultEvictions` run on the runtime's blocking pool.
    fn result_trim_selection(&self, cx: &gpui_kit::App) -> impl std::future::Future<Output = Vec<TabId>> + use<> {
        let active = self.active_tab_id(cx);
        let candidates: Vec<(TabId, Vec<std::sync::Arc<crate::grid::CompactResult>>, i64)> = self
            .tab_store
            .read(cx)
            .tabs()
            .iter()
            .filter(|tab| Some(&tab.id) != active.as_ref())
            .filter_map(|tab| {
                let surface = self.contents.get(&tab.id)?.query()?;
                let (results, accessed_at) = surface.read(cx).result_residency(cx)?;
                Some((tab.id.clone(), results, accessed_at))
            })
            .collect();
        let task = services::runtime().map(|runtime| {
            runtime.spawn_blocking(move || {
                let entries: Vec<Residency> = candidates
                    .iter()
                    .map(|(id, results, accessed_at)| Residency {
                        id: id.clone(),
                        estimated_bytes: estimate_sets_bytes(results),
                        accessed_at: *accessed_at,
                    })
                    .collect();
                select_inactive_result_evictions(&entries, MAX_CACHED_RESULT_BYTES, MAX_CACHED_RESULTS)
            })
        });
        async move {
            match task {
                Ok(task) => task.await.unwrap_or_default(),
                Err(_) => Vec::new(),
            }
        }
    }

    /// `evictCachedResult` for each selected tab still open; each checks again that it may evict.
    fn evict_results(&mut self, ids: &[TabId], cx: &mut Context<Self>) -> Vec<gpui_kit::Task<bool>> {
        ids.iter()
            .filter_map(|id| self.contents.get(id).and_then(TabContent::query).cloned())
            .map(|surface| surface.update(cx, |surface, cx| surface.evict_cached_result(cx)))
            .collect()
    }

    /// `scheduleResultCacheMaintenance` after the restore (see the module docs).
    pub(super) fn schedule_result_cache_maintenance(&mut self, cx: &mut Context<Self>) {
        let Some(cache) = ResultCacheService::for_app(cx) else { return };
        let mut live = Vec::new();
        let ids: Vec<TabId> = self.tab_store.read(cx).tabs().iter().map(|tab| tab.id.clone()).collect();
        for id in ids {
            match self.contents.get(&id) {
                Some(TabContent::Query(surface)) => live.extend(surface.read(cx).result_cache_keys(cx)),
                // `applyRestoredOpenTabs` drops a data tab's snapshot: it reloads (`QS:2177-2182`).
                Some(TabContent::Data(_)) => drop(cache.delete(cache_key(&id))),
                Some(
                    TabContent::Structure(_)
                    | TabContent::RedisBrowser(_)
                    | TabContent::RedisDashboard(_)
                    | TabContent::Document(_),
                )
                | None => {}
            }
        }
        // Parked kinds keep whatever rows their saved fields name.
        for parked in &self.open_tabs.parked {
            live.extend(PersistedResults::from_extra(&parked.extra).cache_keys());
        }
        let prune = cache.prune(live);
        cx.spawn(async move |_, _| {
            if let Err(error) = prune.await {
                eprintln!("DBX_GPUI result-cache-prune-error {error}");
            }
        })
        .detach();
    }
}
