//! Flush DB (`confirmFlushRedisDb`, `DM:988-1003`; the danger dialog of `RH:5049-5055`).
//!
//! The dialog is the shared [`DangerConfirm`] (destructive, no suppress switch, `closeOnConfirm: false`).
//! Confirm connects, runs `FLUSHDB`, tells the bus (`KeyStats {loaded: 0, total: 0}`, then `DbFlushed`) and
//! toasts; the dialog closes whether the flush worked or not. A read-only connection shows the backend's
//! text (`contextMenu.tableOperationFailed`).

use std::rc::Rc;

use futures::future::LocalBoxFuture;
use gpui_kit::{App, AsyncApp, Window};

use super::bus::{redis_bus, KeyStats, RedisBusEvent};
use crate::connection_dialog::footer::{on_runtime, toast};
use crate::i18n::{t, t_args};
use crate::query::executor::Executor;
use crate::services::Services;
use crate::widgets::danger_confirm::{open_danger_dialog, DangerConfirm, DangerConfirmEvent};

/// `toast(t("redis.flushDbSuccess", ..), 3000)`.
const SUCCESS_TOAST_MS: u64 = 3_000;
/// `toast(t("contextMenu.tableOperationFailed", ..), 5000)`.
const FAILURE_TOAST_MS: u64 = 5_000;

/// Connects and flushes one database: `(connection_id, db)`.
pub type FlushFn = Rc<dyn Fn(String, u32) -> LocalBoxFuture<'static, Result<(), String>>>;

/// `ensureConnected` then `api.redisFlushDb` (the read-only check is `dbx_app::redis::flush_db`'s).
pub fn services_flush(executor: Executor, services: Services) -> FlushFn {
    Rc::new(move |connection_id, db| {
        let executor = executor.clone();
        let state = services.state.clone();
        Box::pin(async move {
            executor.ensure_connected(&connection_id).await?;
            on_runtime(async move { dbx_app::redis::flush_db(&state, &connection_id, db).await }).await?
        })
    })
}

/// `updateRedisDbKeyStats(.., {loaded: 0, total: 0})` and the `dbx-redis-db-flushed` event, in that order.
pub fn publish_flushed(connection_id: &str, db: u32, cx: &mut App) {
    let bus = redis_bus(cx);
    bus.update(cx, |_, cx| {
        cx.emit(RedisBusEvent::KeyStats {
            connection_id: connection_id.to_string(),
            db,
            stats: KeyStats { loaded: Some(0), total: Some(0), total_delta: None },
        });
        cx.emit(RedisBusEvent::DbFlushed { connection_id: connection_id.to_string(), db });
    });
}

/// What Confirm does once the flush returned: the bus and the success toast, or the failure toast.
pub fn finish_flush(connection_id: &str, db: u32, result: Result<(), String>, cx: &mut App) {
    match result {
        Ok(()) => {
            publish_flushed(connection_id, db, cx);
            toast(t_args(cx, "redis.flushDbSuccess", &[("db", &db.to_string())]), SUCCESS_TOAST_MS, cx);
        }
        Err(message) => {
            toast(t_args(cx, "contextMenu.tableOperationFailed", &[("message", &message)]), FAILURE_TOAST_MS, cx)
        }
    }
}

/// The dialog's content (`RH:5049-5055`).
pub fn flush_spec(db: u32, cx: &App) -> DangerConfirm {
    let mut spec = DangerConfirm::new("");
    spec.title = Some(t(cx, "redis.flushDb"));
    spec.message = Some(t(cx, "redis.flushDbMessage"));
    spec.details = Some(t_args(cx, "redis.flushDbDetails", &[("db", &db.to_string())]).to_string());
    spec.confirm_label = Some(t(cx, "redis.flushDbConfirm"));
    spec.show_suppress = false;
    spec.close_on_confirm = false;
    spec.destructive = true;
    spec
}

/// Opens the confirm for `db` of `connection_id` (the active node's database, `DM:989`).
pub fn open_flush_confirm(connection_id: String, db: u32, flush: FlushFn, window: &mut Window, cx: &mut App) {
    let spec = flush_spec(db, cx);
    let mut ticket = open_danger_dialog(spec, window, cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            match ticket.next().await {
                Some(DangerConfirmEvent::Confirmed { .. }) => break,
                None | Some(DangerConfirmEvent::Cancelled) => return,
                Some(_) => {}
            }
        }
        ticket.update(cx, |dialog, cx| dialog.set_loading(true, cx));
        let result = flush(connection_id.clone(), db).await;
        cx.update(|cx| finish_flush(&connection_id, db, result, cx));
        ticket.close(cx);
    })
    .detach();
}
