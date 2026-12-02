//! P5.4 Task 4: the pure half of the Redis guard step. The dialogs and the toast (the real overlay) are exercised
//! in `src/query/guards.rs`'s `tests`, which owns the modal-queue harness: `blocked_batch_toasts_literal_redis_5000ms_and_cancels`,
//! `blocked_wins_over_an_earlier_confirm`, `confirm_batch_asks_without_suppress_toggle_and_with_the_default_message`,
//! `confirm_then_runs_skipping_production`, `confirm_rechecks_read_only_after_the_dialog`,
//! `allowed_and_write_batches_continue_to_production`, `shield_off_skips_the_redis_step`,
//! `order_is_readonly_then_redis_then_production`, `non_redis_connections_are_unaffected`.

use dbx_core::models::connection::ConnectionConfig;
use dbx_gpui::query::guards::{guard_steps, redis_guard_applies, GuardStep};
use dbx_gpui::redis::safety::{batch_verdict, BatchVerdict};
use serde_json::json;

fn config(db_type: &str, read_only: bool, production: bool) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": "c1", "name": "Prod", "db_type": db_type, "host": "h", "port": 1, "username": "", "password": "",
        "read_only": read_only, "is_production": production,
    }))
    .expect("config")
}

#[test]
fn the_step_applies_to_redis_with_the_shield_on_only() {
    assert!(redis_guard_applies(Some(&config("redis", false, false)), true));
    assert!(!redis_guard_applies(Some(&config("redis", false, false)), false));
    for other in ["postgres", "mongodb", "sqlite"] {
        assert!(!redis_guard_applies(Some(&config(other, false, false)), true), "{other}");
    }
    assert!(!redis_guard_applies(None, true));
}

#[test]
fn guard_steps_is_untouched_by_the_redis_step() {
    // The SQL classifier still decides read-only and production on Redis text; the Redis step is separate.
    let steps = guard_steps("DEL a", Some(&config("redis", true, false)), "0", false, true);
    assert_eq!(steps.first(), Some(&GuardStep::ReadOnly));
    assert!(guard_steps("GET a", Some(&config("redis", false, false)), "0", false, true).is_empty());
}

#[test]
fn the_verdict_is_the_highest_level_of_the_batch() {
    assert_eq!(batch_verdict("GET a\nSET b 1"), BatchVerdict::Allowed);
    assert_eq!(batch_verdict("GET a\nDEL b"), BatchVerdict::Confirm);
    assert_eq!(batch_verdict("DEL b\nKEYS *"), BatchVerdict::Blocked);
}
