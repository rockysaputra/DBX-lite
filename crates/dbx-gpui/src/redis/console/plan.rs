//! What `executeCommand` does with the typed text (`RedisKeyBrowser.vue:2304-2357`). Pure.

use super::session::is_clear_screen_command;
use crate::query::rules::js_trim;
use crate::redis::safety::{classify_command_safety, Safety};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandPlan {
    /// A transient `redis.commandEmpty` error; the input stays.
    Empty,
    /// `clear` and `cls`: the transcript and the input empty.
    ClearScreen,
    /// With the shield on: an error entry, no backend call, no history row.
    Blocked,
    /// With the shield on: the danger dialog first.
    NeedsConfirm,
    Run,
}

/// `shield_on` is `blockDangerousRedisCommands`. With the shield off every command runs directly (the backend call
/// then skips its own safety check).
pub fn plan_command(input: &str, shield_on: bool) -> CommandPlan {
    let command = js_trim(input);
    if command.is_empty() {
        return CommandPlan::Empty;
    }
    if is_clear_screen_command(command) {
        return CommandPlan::ClearScreen;
    }
    match classify_command_safety(command) {
        Safety::Blocked if shield_on => CommandPlan::Blocked,
        Safety::Confirm if shield_on => CommandPlan::NeedsConfirm,
        _ => CommandPlan::Run,
    }
}
