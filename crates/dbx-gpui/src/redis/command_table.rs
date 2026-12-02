//! `lib/redis/redisCommandTable.ts`: arity, group and safety per command (and `MAIN SUB` subcommand), the
//! argv head tokenizer and `isRedisMutatingCommand`. The table is generated (`console_tables_generated.rs`).

use super::console_tables_generated::{COMMAND_TABLE, NON_MUTATING_BLOCKED};
use super::safety::{is_js_space, Safety};

/// `RedisCommandSpec`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandSpec {
    /// Token count including the command name; negative means at least `-arity`.
    pub arity: i32,
    pub group: &'static str,
    pub safety: Safety,
}

fn lookup(name: &str) -> Option<CommandSpec> {
    let index = COMMAND_TABLE.binary_search_by(|(entry, ..)| (*entry).cmp(name)).ok()?;
    let (_, arity, group, safety) = COMMAND_TABLE[index];
    Some(CommandSpec { arity, group, safety: Safety::parse(safety)? })
}

/// `resolveRedisCommandSpec` (RCT:444-453): `MAIN SUB` first, then `MAIN`.
pub fn resolve_command_spec(argv_upper: &[String]) -> Option<CommandSpec> {
    let main = argv_upper.first()?;
    if let Some(sub) = argv_upper.get(1) {
        if let Some(spec) = lookup(&format!("{main} {sub}")) {
            return Some(spec);
        }
    }
    lookup(main)
}

/// `firstRedisArgvUpper` (RCT:463-498): the first two tokens of the line, single or double quoted or bare,
/// with backslash escapes; a quoting error is tolerated (the token still resolves).
pub fn first_argv_upper(line: &str) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let n = chars.len();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < n && tokens.len() < 2 {
        while i < n && is_js_space(chars[i]) {
            i += 1;
        }
        if i >= n {
            break;
        }
        let quote = (chars[i] == '"' || chars[i] == '\'').then_some(chars[i]);
        let mut token = String::new();
        let mut escaping = false;
        if quote.is_some() {
            i += 1;
        }
        while i < n {
            let ch = chars[i];
            if escaping {
                token.push(ch);
                escaping = false;
                i += 1;
                continue;
            }
            if ch == '\\' {
                escaping = true;
                i += 1;
                continue;
            }
            if quote == Some(ch) {
                i += 1;
                break;
            }
            if quote.is_none() && is_js_space(ch) {
                break;
            }
            token.push(ch);
            i += 1;
        }
        tokens.push(token.to_uppercase());
    }
    tokens
}

/// `isRedisMutatingCommand` (RCT:522-531): true when the command may change the key set of its db, so the
/// cached key-name completion is stale. Write and confirm commands mutate; a blocked command mutates
/// unless its first token is in `NON_MUTATING_BLOCKED`; an unknown command does not.
pub fn is_mutating_command(command: &str) -> bool {
    let argv = first_argv_upper(command);
    let Some(spec) = resolve_command_spec(&argv) else { return false };
    match spec.safety {
        Safety::Write | Safety::Confirm => true,
        Safety::Blocked => !NON_MUTATING_BLOCKED.contains(&argv[0].as_str()),
        Safety::Allowed => false,
    }
}
