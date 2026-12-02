//! What a mutating Redis batch of a query tab leaves behind (`QS:5879-5881`, `:5927-5929`): the cached
//! key-name completion of the databases it wrote to is dropped, and the sidebar's `dbN (count)` rows are
//! refreshed from INFO keyspace (fire and forget, never blocking the result).

use std::rc::Rc;

use futures::future::BoxFuture;
use gpui_kit::{App, AsyncApp, Global};

use crate::redis::bus::{redis_bus, KeyStats, RedisBusEvent};
use crate::redis::completion_cache::completion_cache;
use crate::services::Services;

/// Where the counts come from; replaceable in tests (the default is `redis::sidebar::refresh_db_key_counts`).
type CountsFn = Rc<dyn Fn(&str, &App) -> Option<BoxFuture<'static, Vec<(u32, u64)>>>>;

pub struct CountsSource(pub CountsFn);

impl Global for CountsSource {}

fn counts_for(connection_id: &str, cx: &App) -> Option<BoxFuture<'static, Vec<(u32, u64)>>> {
    if let Some(source) = cx.try_global::<CountsSource>() {
        return (source.0)(connection_id, cx);
    }
    let services = cx.try_global::<Services>()?.clone();
    let id = connection_id.to_string();
    Some(Box::pin(async move { crate::redis::sidebar::refresh_db_key_counts(&services, &id).await }))
}

/// `connStore.invalidateCompletionCache(connectionId, String(db))` for each database, then
/// `refreshRedisDbKeyCounts(connectionId)`.
pub fn after_mutating_batch(connection_id: &str, dbs: &[u32], cx: &mut App) {
    let cache = completion_cache(cx);
    let mut seen = Vec::new();
    for db in dbs {
        if !seen.contains(db) {
            seen.push(*db);
            cache.borrow_mut().invalidate(connection_id, Some(&db.to_string()));
        }
    }
    let Some(counts) = counts_for(connection_id, cx) else { return };
    let connection_id = connection_id.to_string();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let pairs = counts.await;
        cx.update(|cx| {
            let bus = redis_bus(cx);
            for (db, total) in pairs {
                let event = RedisBusEvent::KeyStats {
                    connection_id: connection_id.clone(),
                    db,
                    stats: KeyStats { total: Some(total), ..KeyStats::default() },
                };
                bus.update(cx, |_, cx| cx.emit(event));
            }
        });
    })
    .detach();
}
