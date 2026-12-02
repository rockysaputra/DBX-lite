//! `lib/redis/redisCommandSession.ts:1-14`: the console's current database and the clear-screen command. Pure.
//! (The key text/raw twins of that file are P5.2's `redis::keylist::store`.)

use serde_json::Value;

use crate::query::rules::js_trim;
use crate::redis::safety::is_js_space;

/// The text after `word` when `text` starts with it, ASCII case-insensitively (`/i` folds only ASCII here).
fn strip_word<'a>(text: &'a str, word: &str) -> Option<&'a str> {
    let head = text.get(..word.len())?;
    head.eq_ignore_ascii_case(word).then(|| &text[word.len()..])
}

/// `nextRedisCommandDb` (`RSE:1-10`): only a result equal to the string `"OK"` and a command matching
/// `/^SELECT\s+(\d+)\s*;?$/i` (after `trim()`) move the database. A number that does not fit a `u32` keeps the current
/// database (a Redis server has at most a few thousand).
pub fn next_command_db(current: u32, command: &str, result: &Value) -> u32 {
    if result.as_str() != Some("OK") {
        return current;
    }
    let Some(rest) = strip_word(js_trim(command), "SELECT") else { return current };
    let digits_at = rest.trim_start_matches(is_js_space);
    if digits_at.len() == rest.len() {
        return current;
    }
    let digits_end = digits_at.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits_at.len());
    if digits_end == 0 {
        return current;
    }
    let tail = digits_at[digits_end..].trim_start_matches(is_js_space);
    if !(tail.is_empty() || tail == ";") {
        return current;
    }
    digits_at[..digits_end].parse().unwrap_or(current)
}

/// `isRedisClearScreenCommand` (`RSE:12-14`): `/^(clear|cls)\s*;?$/i` on the trimmed text.
pub fn is_clear_screen_command(command: &str) -> bool {
    let trimmed = js_trim(command);
    let Some(rest) = strip_word(trimmed, "clear").or_else(|| strip_word(trimmed, "cls")) else { return false };
    let tail = rest.trim_start_matches(is_js_space);
    tail.is_empty() || tail == ";"
}
