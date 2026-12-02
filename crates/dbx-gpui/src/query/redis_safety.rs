//! `classifyRedisCommandSafety(command) === "allowed"` for the read-only gate (`sqlLooksLikeMutation`):
//! a thin wrapper over the one classifier, `redis::safety::classify_command_safety` (R2). Blocked,
//! confirm, write and unknown commands are all mutations, so `GETSET` (also WRITE) and `GETDEL` (also
//! CONFIRM) are no longer read-only, which the old ALLOWED-only list got wrong.

use crate::redis::safety::{classify_command_safety, Safety};

pub fn redis_command_is_allowed(command: &str) -> bool {
    classify_command_safety(command) == Safety::Allowed
}
