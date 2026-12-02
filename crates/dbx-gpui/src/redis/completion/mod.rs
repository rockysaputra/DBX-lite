//! Redis command completion shared by the query editor and the console input (`lib/redis/redisCompletion.ts`,
//! `RCP:1-519`). Candidates and their metadata come only from the connected server's `COMMAND DOCS` (or the legacy
//! `COMMAND`) answer: with no docs there are no command items, and there is never a bundled fallback list.
//!
//! Pure: offsets are character offsets (R10: Vue's are UTF-16 units, equal for every BMP character), so a caller with
//! byte offsets converts with [`byte_to_char`] and [`char_to_byte`]. The index is `Send + Sync` (the per-command
//! grammar compiles lazily behind a `OnceLock`) so it can be built on a background thread.

pub mod grammar;
pub mod tokenizer;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use grammar::{argument_token_items, command_example, ArgumentGrammar};
use tokenizer::tokenize_redis_line;

use crate::query::rules::js_trim;
use crate::redis::docs::{BeginSearch, CommandArgument, CommandDoc, FindKeys, KeySpec};
use crate::redis::safety::is_js_space;

/// `REDIS_COMMAND_COMPLETION_MENU_LIMIT` (`RKB:293`): the console's menu length (the editor menu keeps its own).
pub const MENU_LIMIT: usize = 12;

/// `getRedisCompletionResultValidFor()`.
pub const RESULT_VALID_FOR: &str = r"[\w:*.-]*$";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemType {
    Keyword,
    Text,
}

impl ItemType {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemType::Keyword => "keyword",
            ItemType::Text => "text",
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct RedisCompletionItem {
    pub label: String,
    pub ty: ItemType,
    pub detail: Option<String>,
    pub info: Option<String>,
    pub summary: Option<String>,
    pub since: Option<String>,
    pub apply: Option<String>,
    pub append_space: bool,
    pub boost: i32,
}

/// Lengths and kinds only: a key item's label and apply text are key names.
impl std::fmt::Debug for RedisCompletionItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisCompletionItem")
            .field("label_len", &self.label.len())
            .field("ty", &self.ty)
            .field("has_apply", &self.apply.is_some())
            .field("boost", &self.boost)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextMode {
    Command,
    Subcommand,
    Argument,
}

impl ContextMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ContextMode::Command => "command",
            ContextMode::Subcommand => "subcommand",
            ContextMode::Argument => "argument",
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct CompletionContext {
    pub mode: ContextMode,
    pub prefix: String,
    /// Character offset where the completion starts.
    pub from: usize,
    /// The upper-cased first token already typed.
    pub main_command: Option<String>,
    /// The resolved command head, with its subcommand when there is one.
    pub command_name: Option<String>,
    /// Argument mode: the 0-based argument position after the command head.
    pub argument_index: Option<usize>,
    /// Argument mode: the completed arguments before the cursor.
    pub argument_values: Option<Vec<String>>,
}

/// Typed arguments may be keys or values: counts and offsets only.
impl std::fmt::Debug for CompletionContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompletionContext")
            .field("mode", &self.mode)
            .field("prefix_len", &self.prefix.len())
            .field("from", &self.from)
            .field("argument_index", &self.argument_index)
            .field("argument_count", &self.argument_values.as_ref().map(Vec::len))
            .finish_non_exhaustive()
    }
}

// ---- character and byte offsets ----

/// The character offset of byte offset `byte` (clamped to the text).
pub fn byte_to_char(text: &str, byte: usize) -> usize {
    let mut byte = byte.min(text.len());
    while !text.is_char_boundary(byte) {
        byte -= 1;
    }
    text[..byte].chars().count()
}

/// The byte offset of character offset `chars` (clamped to the text).
pub fn char_to_byte(text: &str, chars: usize) -> usize {
    text.char_indices().nth(chars).map_or(text.len(), |(byte, _)| byte)
}

// ---- the index ----

#[derive(Debug)]
pub struct CommandEntry {
    pub name: String,
    pub arity: i64,
    pub group: String,
    pub summary: Option<String>,
    pub since: Option<String>,
    key_specs: Vec<KeySpec>,
    arguments: Vec<CommandArgument>,
    grammar: OnceLock<ArgumentGrammar>,
}

impl CommandEntry {
    fn from_doc(name: String, doc: &CommandDoc) -> Self {
        CommandEntry {
            name,
            arity: doc.arity.unwrap_or(0),
            group: doc.group.clone().unwrap_or_else(|| "unknown".to_string()),
            summary: doc.summary.clone(),
            since: doc.since.clone(),
            key_specs: doc.key_specs.clone(),
            arguments: doc.arguments.clone(),
            grammar: OnceLock::new(),
        }
    }

    /// `{ ...entry, name, summary: undefined, since: undefined }`: a parent without a doc of its own.
    fn bare(&self, name: String) -> Self {
        CommandEntry {
            name,
            arity: self.arity,
            group: self.group.clone(),
            summary: None,
            since: None,
            key_specs: self.key_specs.clone(),
            arguments: self.arguments.clone(),
            grammar: OnceLock::new(),
        }
    }

    fn grammar(&self) -> &ArgumentGrammar {
        self.grammar.get_or_init(|| ArgumentGrammar::compile(&self.arguments))
    }
}

/// `createCompletionIndex` (`RCP:84-124`).
#[derive(Debug)]
pub struct CompletionIndex {
    commands: HashMap<String, Arc<CommandEntry>>,
    main_commands: Vec<Arc<CommandEntry>>,
    subcommands: HashMap<String, Vec<Arc<CommandEntry>>>,
}

impl CompletionIndex {
    pub fn new(docs: &[CommandDoc]) -> Self {
        // A JS `Map`: `set` on a known name keeps its place and takes the last value.
        let mut order: Vec<String> = Vec::new();
        let mut commands: HashMap<String, Arc<CommandEntry>> = HashMap::new();
        for doc in docs {
            let name = js_trim(&doc.name).to_uppercase();
            if name.is_empty() {
                continue;
            }
            if !commands.contains_key(&name) {
                order.push(name.clone());
            }
            commands.insert(name.clone(), Arc::new(CommandEntry::from_doc(name, doc)));
        }

        let mut main_order: Vec<String> = Vec::new();
        let mut mains: HashMap<String, Arc<CommandEntry>> = HashMap::new();
        let mut subcommands: HashMap<String, Vec<Arc<CommandEntry>>> = HashMap::new();
        for key in &order {
            let entry = &commands[key];
            let tokens: Vec<&str> = entry.name.split(' ').collect();
            let main = tokens[0].to_string();
            if !mains.contains_key(&main) {
                main_order.push(main.clone());
                let value = commands.get(&main).cloned().unwrap_or_else(|| Arc::new(entry.bare(main.clone())));
                mains.insert(main.clone(), value);
            }
            for token_index in 1..tokens.len() {
                let parent = tokens[..token_index].join(" ");
                let child_name = tokens[..=token_index].join(" ");
                let entries = subcommands.entry(parent).or_default();
                if !entries.iter().any(|candidate| candidate.name == child_name) {
                    let child =
                        commands.get(&child_name).cloned().unwrap_or_else(|| Arc::new(entry.bare(child_name.clone())));
                    entries.push(child);
                }
            }
        }
        let main_commands = main_order.iter().map(|name| mains[name].clone()).collect();
        CompletionIndex { commands, main_commands, subcommands }
    }

    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    fn command(&self, name: &str) -> Option<&Arc<CommandEntry>> {
        self.commands.get(name)
    }
}

// ---- entries into items ----

fn group_boost(group: &str) -> i32 {
    match group {
        "string" => 110,
        "generic" => 108,
        "connection" => 100,
        "server" => 96,
        _ => 90,
    }
}

/// The arity text of the menu (`RCP:72-82`; the diagnostics' own wording differs for 0).
pub fn describe_arity(arity: i64) -> String {
    let plural = |n: i64| if n == 1 { "" } else { "s" };
    if arity > 0 {
        let n = arity - 1;
        format!("exactly {n} argument{}", plural(n))
    } else if arity < 0 {
        let n = -arity - 1;
        format!("at least {n} argument{}", plural(n))
    } else {
        "variable arguments".to_string()
    }
}

pub(crate) fn matches_prefix(value: &str, prefix: &str) -> bool {
    value.to_lowercase().starts_with(&prefix.to_lowercase())
}

fn example_of(entry: &CommandEntry) -> String {
    command_example(&entry.name, entry.arity, &entry.arguments)
}

fn spec_info(entry: &CommandEntry, label: &str) -> String {
    let mut info: Vec<String> = Vec::new();
    if let Some(summary) = entry.summary.as_ref().filter(|s| !s.is_empty()) {
        info.push(summary.clone());
    }
    info.push(format!("Command: {label}"));
    info.push(format!("Group: {}", entry.group));
    info.push(format!("Arity: {}", describe_arity(entry.arity)));
    if let Some(since) = entry.since.as_ref().filter(|s| !s.is_empty()) {
        info.push(format!("Since: {since}"));
    }
    let example = example_of(entry);
    if example != entry.name {
        info.push(format!("Example: {example}"));
    }
    info.join("\n")
}

fn command_items(index: &CompletionIndex, prefix: &str) -> Vec<RedisCompletionItem> {
    let mut items: Vec<RedisCompletionItem> = index
        .main_commands
        .iter()
        .filter(|entry| matches_prefix(&entry.name, prefix))
        .map(|entry| RedisCompletionItem {
            label: entry.name.clone(),
            ty: ItemType::Keyword,
            detail: Some(entry.group.clone()),
            info: Some(spec_info(entry, &entry.name)),
            summary: entry.summary.clone(),
            since: entry.since.clone(),
            apply: Some(example_of(entry)),
            append_space: false,
            boost: group_boost(&entry.group),
        })
        .collect();
    // Vue sorts these two lists only; a stable sort, as `Array.prototype.sort`.
    items.sort_by(|a, b| b.boost.cmp(&a.boost));
    items
}

fn skip_chars(text: &str, count: usize) -> String {
    text.chars().skip(count).collect()
}

fn subcommand_items(index: &CompletionIndex, command_prefix: &str, prefix: &str) -> Vec<RedisCompletionItem> {
    let skip = command_prefix.chars().count() + 1;
    let mut items: Vec<RedisCompletionItem> = index
        .subcommands
        .get(command_prefix)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|entry| matches_prefix(&skip_chars(&entry.name, skip), prefix))
        .map(|entry| RedisCompletionItem {
            label: skip_chars(&entry.name, skip),
            ty: ItemType::Keyword,
            detail: Some(entry.group.clone()),
            info: Some(spec_info(entry, &entry.name)),
            summary: entry.summary.clone(),
            since: entry.since.clone(),
            apply: Some(skip_chars(&example_of(entry), skip)),
            append_space: false,
            boost: group_boost(&entry.group),
        })
        .collect();
    items.sort_by(|a, b| b.boost.cmp(&a.boost));
    items
}

/// `redisArgumentApply`: a key with whitespace, a quote or a trailing `;` is quoted with the escapes the tokenizer
/// reads back (a backslash itself is not escaped, as Vue).
pub fn redis_argument_apply(value: &str) -> String {
    if !value.is_empty() && !value.chars().any(|ch| is_js_space(ch) || ch == '"' || ch == '\'') && !value.ends_with(';')
    {
        return value.to_string();
    }
    let escaped = value.replace('\n', "\\n").replace('\r', "\\r").replace('\t', "\\t").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn key_items(prefix: &str, keys: &[String]) -> Vec<RedisCompletionItem> {
    let item = |key: &String, boost: i32| RedisCompletionItem {
        label: key.clone(),
        ty: ItemType::Text,
        detail: Some("key".to_string()),
        info: None,
        summary: None,
        since: None,
        apply: Some(redis_argument_apply(key)),
        append_space: false,
        boost,
    };
    if prefix.is_empty() {
        // No partial key typed yet: a bounded sample so the menu is not empty.
        return keys.iter().take(100).map(|key| item(key, 60)).collect();
    }
    let lower = prefix.to_lowercase();
    keys.iter()
        .filter(|key| key.to_lowercase().contains(&lower))
        .take(100)
        .map(|key| item(key, if key.to_lowercase().starts_with(&lower) { 70 } else { 55 }))
        .collect()
}

// ---- context ----

/// `getRedisCompletionContext` (`RCP:199-246`): `cursor` is a character offset into `text`.
pub fn completion_context(text: &str, cursor: usize, index: &CompletionIndex) -> CompletionContext {
    let chars: Vec<char> = text.chars().collect();
    let safe_cursor = cursor.min(chars.len());
    // `lastIndexOf("\n", safeCursor - 1) + 1`: a negative start searches from 0.
    let search_to = safe_cursor.saturating_sub(1);
    let line_start = chars.iter().take(search_to + 1).rposition(|&ch| ch == '\n').map_or(0, |at| at + 1);
    let before: String =
        if line_start <= safe_cursor { chars[line_start..safe_cursor].iter().collect() } else { String::new() };

    let tokenized = tokenize_redis_line(&before);
    let ends_with_space = before.chars().next_back().is_some_and(is_js_space);
    let current = if ends_with_space { None } else { tokenized.argv.last() };
    let current_word = current.map(|token| token.value.clone()).unwrap_or_default();
    let from = current.map_or(safe_cursor, |token| line_start + token.start_column - 1);
    let tokens: Vec<&String> = tokenized.argv.iter().map(|token| &token.value).collect();
    let typed: Vec<&String> = if ends_with_space { tokens } else { tokens[..tokens.len().saturating_sub(1)].to_vec() };

    if typed.is_empty() {
        return CompletionContext {
            mode: ContextMode::Command,
            prefix: current_word,
            from,
            main_command: None,
            command_name: None,
            argument_index: None,
            argument_values: None,
        };
    }

    let normalized: Vec<String> = typed.iter().map(|token| token.to_uppercase()).collect();
    let main = normalized[0].clone();
    let command_prefix = normalized.join(" ");

    // Docs can nest subcommands more than one level: every documented prefix opens a next-token context.
    if index.subcommands.contains_key(&command_prefix) {
        return CompletionContext {
            mode: ContextMode::Subcommand,
            prefix: current_word,
            from,
            main_command: Some(main),
            command_name: Some(command_prefix),
            argument_index: None,
            argument_values: None,
        };
    }

    let mut command_name: Option<String> = None;
    for count in (1..=normalized.len()).rev() {
        let candidate = normalized[..count].join(" ");
        if index.commands.contains_key(&candidate) {
            command_name = Some(candidate);
            break;
        }
    }
    let head_tokens = command_name.as_ref().map_or(normalized.len(), |name| name.split(' ').count());
    CompletionContext {
        mode: ContextMode::Argument,
        prefix: current_word,
        from,
        main_command: Some(main),
        command_name,
        argument_index: Some(typed.len().saturating_sub(head_tokens)),
        argument_values: Some(typed[head_tokens.min(typed.len())..].iter().map(|value| (*value).clone()).collect()),
    }
}

// ---- items ----

/// `buildRedisCompletionItemsFromContext`.
pub fn build_items_from_context(
    ctx: &CompletionContext,
    index: &CompletionIndex,
    keys: &[String],
) -> Vec<RedisCompletionItem> {
    match ctx.mode {
        ContextMode::Command => return command_items(index, &ctx.prefix),
        ContextMode::Subcommand => {
            if let Some(name) = &ctx.command_name {
                return subcommand_items(index, name, &ctx.prefix);
            }
        }
        ContextMode::Argument => {
            let values = ctx.argument_values.as_deref().unwrap_or_default();
            if takes_key_argument(ctx.command_name.as_deref(), index, ctx.argument_index.unwrap_or(0), values) {
                return key_items(&ctx.prefix, keys);
            }
            if let Some(entry) = ctx.command_name.as_deref().and_then(|name| index.command(name)) {
                return argument_token_items(entry.grammar(), entry.summary.as_deref(), values, &ctx.prefix);
            }
        }
    }
    Vec::new()
}

/// `buildRedisCompletionItems`: `cursor` is a character offset.
pub fn build_items(text: &str, cursor: usize, index: &CompletionIndex, keys: &[String]) -> Vec<RedisCompletionItem> {
    build_items_from_context(&completion_context(text, cursor, index), index, keys)
}

// ---- key arguments ----

/// `keySpecStart` (`RCP:453-465`).
fn key_spec_start(spec: &KeySpec, argument_index: i64, before: &[String]) -> Option<i64> {
    let len = before.len() as i64;
    match &spec.begin_search {
        BeginSearch::Index(index) => Some(index - 1),
        BeginSearch::Keyword { keyword, start_from } => {
            let search_start = if *start_from >= 0 {
                (start_from - 1).max(0)
            } else {
                (len.max(argument_index + 1) + start_from).max(0)
            };
            if *start_from < 0 {
                let mut index = search_start.min(len - 1);
                while index >= 0 {
                    if before.get(index as usize).is_some_and(|argument| argument.to_uppercase() == *keyword) {
                        return Some(index + 1);
                    }
                    index -= 1;
                }
                return None;
            }
            before
                .iter()
                .enumerate()
                .position(|(index, argument)| index as i64 >= search_start && argument.to_uppercase() == *keyword)
                .map(|found| found as i64 + 1)
        }
    }
}

/// `keySpecMatchesArgument` (`RCP:467-493`).
fn key_spec_matches(spec: &KeySpec, argument_index: i64, before: &[String]) -> bool {
    let Some(start) = key_spec_start(spec, argument_index, before) else { return false };
    if argument_index < start {
        return false;
    }
    let len = before.len() as i64;
    match &spec.find_keys {
        FindKeys::Range { last_key, key_step, limit } => {
            // Redis counts a negative last key from the final argv position. The active argument is included, so a
            // finished tail argument (BLPOP's timeout) is never offered as a key.
            let argument_count = len.max(argument_index + 1);
            let mut last = if *last_key < 0 { argument_count + last_key } else { start + last_key };
            if argument_index == start && len == start {
                last = start;
            }
            if *last_key == -1 && *limit > 1 {
                let completed_after_start = (len - start).max(0);
                // With no key entered the first key is unambiguous; once arguments exist `limit` separates the key
                // list from its equally sized tail.
                last = if completed_after_start == 0 {
                    start
                } else {
                    start + ((completed_after_start + limit - 1) / limit - 1) * key_step
                };
            }
            argument_index <= last && (*key_step != 0) && (argument_index - start) % key_step == 0
        }
        FindKeys::KeyNum { key_num_index, first_key, key_step } => {
            let position = start + key_num_index;
            let Some(count_argument) = usize::try_from(position).ok().and_then(|at| before.get(at)) else {
                return false;
            };
            if count_argument.is_empty() || !count_argument.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            let key_count = count_argument.parse::<i64>().unwrap_or(i64::MAX / 4);
            let first = start + first_key;
            let last = first.saturating_add((key_count - 1).max(0).saturating_mul(*key_step));
            argument_index >= first
                && argument_index <= last
                && *key_step != 0
                && (argument_index - first) % key_step == 0
        }
    }
}

/// `takesKeyArgument`: true when the server's key specs identify the active argument as a key.
pub fn takes_key_argument(
    command_name: Option<&str>,
    index: &CompletionIndex,
    argument_index: usize,
    args_before: &[String],
) -> bool {
    let Some(name) = command_name else { return false };
    let Some(command) = index.command(&name.to_uppercase()) else { return false };
    command.key_specs.iter().any(|spec| key_spec_matches(spec, argument_index as i64, args_before))
}

/// `shouldAutoOpenRedisCompletion`: `cursor` is a character offset.
pub fn should_auto_open(text: &str, cursor: usize) -> bool {
    let Some(previous) = cursor.checked_sub(1).and_then(|at| text.chars().nth(at)) else { return false };
    if previous == '\n' || previous == '\r' {
        return false;
    }
    // Command names and key names: letters, digits, `_`, `:`, `*`, `.`, `-`.
    if previous.is_ascii_alphanumeric() || matches!(previous, '_' | ':' | '*' | '.' | '-') {
        return true;
    }
    // A space after a command opens subcommands and keys.
    is_js_space(previous)
}
