//! `lib/redis/redisCommandSafety.ts` and `lib/redis/redisMonitor.ts`: the one port of
//! `classifyRedisCommandSafety` (R2). The sets are generated (`console_tables_generated.rs`); the console
//! gate, the query-tab guard and the read-only gate (`sql_looks_like_mutation`) all read this classifier.

use super::console_tables_generated::{ALLOWED_COMMANDS, BLOCKED_COMMANDS, CONFIRM_COMMANDS, WRITE_COMMANDS};
use crate::query::ranges::is_js_ws;
use crate::query::rules::js_trim;

/// `RedisCommandSafety`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Safety {
    Allowed,
    Write,
    Confirm,
    Blocked,
}

impl Safety {
    /// The TS strings.
    pub fn as_str(self) -> &'static str {
        match self {
            Safety::Allowed => "allowed",
            Safety::Write => "write",
            Safety::Confirm => "confirm",
            Safety::Blocked => "blocked",
        }
    }

    /// The inverse of [`Safety::as_str`].
    pub fn parse(text: &str) -> Option<Safety> {
        match text {
            "allowed" => Some(Safety::Allowed),
            "write" => Some(Safety::Write),
            "confirm" => Some(Safety::Confirm),
            "blocked" => Some(Safety::Blocked),
            _ => None,
        }
    }
}

/// JS `\s` (and `String.prototype.trim`) white space: U+FEFF counts, U+0085 does not.
pub(crate) fn is_js_space(ch: char) -> bool {
    (ch as u32) <= 0xFFFF && is_js_ws(ch as u32 as u16)
}

/// `firstRedisCommandToken` (RCS:252-275), upper-cased: the first token of the line, which may be quoted
/// (`"` or `'`) and may escape with a backslash.
pub fn first_command_token(command: &str) -> String {
    let trimmed = command.trim_start_matches(is_js_space);
    let Some(first) = trimmed.chars().next() else { return String::new() };
    let quote = (first == '"' || first == '\'').then_some(first);
    let mut token = String::new();
    let mut escaping = false;
    for ch in trimmed.chars().skip(usize::from(quote.is_some())) {
        if escaping {
            token.push(ch);
            escaping = false;
            continue;
        }
        if ch == '\\' {
            escaping = true;
            continue;
        }
        if quote == Some(ch) {
            break;
        }
        if quote.is_none() && is_js_space(ch) {
            break;
        }
        token.push(ch);
    }
    token.to_uppercase()
}

/// `isRedisMonitorCommand` (RMO:3): `/^MONITOR\s*;?$/i` on the trimmed text.
pub fn is_monitor_command(command: &str) -> bool {
    let trimmed = js_trim(command);
    let bytes = trimmed.as_bytes();
    if bytes.len() < 7 || !bytes[..7].eq_ignore_ascii_case(b"MONITOR") {
        return false;
    }
    let rest = trimmed[7..].trim_start_matches(is_js_space);
    rest.strip_prefix(';').unwrap_or(rest).is_empty()
}

/// `classifyRedisCommandSafety` (RCS:277-287): MONITOR is allowed, then the BLOCKED, CONFIRM, WRITE and
/// ALLOWED sets in that precedence; an unknown command is blocked (fail closed).
pub fn classify_command_safety(command: &str) -> Safety {
    if is_monitor_command(command) {
        return Safety::Allowed;
    }
    let token = first_command_token(command);
    let token = token.as_str();
    if BLOCKED_COMMANDS.contains(&token) {
        Safety::Blocked
    } else if CONFIRM_COMMANDS.contains(&token) {
        Safety::Confirm
    } else if WRITE_COMMANDS.contains(&token) {
        Safety::Write
    } else if ALLOWED_COMMANDS.contains(&token) {
        Safety::Allowed
    } else {
        Safety::Blocked
    }
}

/// The highest level of a query-tab batch (`useSqlExecution.ts:253-267`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchVerdict {
    Allowed,
    Confirm,
    Blocked,
}

/// The batch loop of `useSqlExecution.ts:253-267`: the trimmed non-empty lines; a blocked line wins at
/// once, a confirm line is remembered, write and allowed lines change nothing.
pub fn batch_verdict(sql: &str) -> BatchVerdict {
    let mut highest = BatchVerdict::Allowed;
    for line in sql.split('\n') {
        let command = js_trim(line);
        if command.is_empty() {
            continue;
        }
        match classify_command_safety(command) {
            Safety::Blocked => return BatchVerdict::Blocked,
            Safety::Confirm => highest = BatchVerdict::Confirm,
            Safety::Write | Safety::Allowed => {}
        }
    }
    highest
}
