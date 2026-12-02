//! `lib/redis/redisCommandDocs.ts`: the completion-relevant subset of `COMMAND DOCS` and `COMMAND`, and
//! `listRedisCompletionCommandDocs`' fetch (`CS:7757-7790`). RESP2 maps reach us as alternating arrays and
//! RESP3 maps as `{ key, value }` entries; the helpers below port `mapEntries`, `recordFromMap`,
//! `optionalString`, `optionalNumber`, `enabledFlag` and `argumentFlags` one for one.
//!
//! `COMMAND DOCS` replies run to about 1 MB of JSON: [`fetch_command_docs_on_runtime`] fetches and parses
//! inside one runtime task, so only the parsed docs cross to the foreground (R16).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;

use futures::future::BoxFuture;
use serde_json::Value;

use crate::connection_dialog::footer::on_runtime;
use crate::diagram::model::locale_compare;
use crate::query::rules::{js_number, js_trim};

/// `RedisCommandDocumentation`.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandDoc {
    pub name: String,
    pub summary: Option<String>,
    pub since: Option<String>,
    pub group: Option<String>,
    pub arity: Option<i64>,
    pub key_specs: Vec<KeySpec>,
    pub arguments: Vec<CommandArgument>,
}

/// `RedisCommandArgument`: the recursive grammar `COMMAND DOCS` publishes.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandArgument {
    pub name: String,
    /// Upper-cased.
    pub token: Option<String>,
    pub ty: Option<String>,
    pub summary: Option<String>,
    pub since: Option<String>,
    pub optional: bool,
    pub multiple: bool,
    pub multiple_token: bool,
    pub enum_values: Vec<String>,
    pub arguments: Vec<CommandArgument>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BeginSearch {
    Index(i64),
    /// `keyword` is upper-cased.
    Keyword {
        keyword: String,
        start_from: i64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum FindKeys {
    Range { last_key: i64, key_step: i64, limit: i64 },
    KeyNum { key_num_index: i64, first_key: i64, key_step: i64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeySpec {
    pub begin_search: BeginSearch,
    pub find_keys: FindKeys,
}

// ------------------------------------------------------------------------------------ value helpers

/// `mapEntries` (RCD:37-62).
fn map_entries(value: &Value) -> Vec<(&str, &Value)> {
    match value {
        Value::Array(items) => {
            if !items.is_empty()
                && items.len() % 2 == 0
                && items.iter().enumerate().all(|(i, item)| i % 2 != 0 || item.is_string())
            {
                return items.chunks(2).filter_map(|pair| pair[0].as_str().map(|key| (key, &pair[1]))).collect();
            }
            let mut entries = Vec::new();
            for item in items {
                match item {
                    Value::Array(inner) if inner.len() >= 2 => {
                        if let Some(key) = inner[0].as_str() {
                            entries.push((key, &inner[1]));
                        }
                    }
                    Value::Object(object) => {
                        if let (Some(Value::String(key)), Some(value)) = (object.get("key"), object.get("value")) {
                            entries.push((key.as_str(), value));
                        }
                    }
                    _ => {}
                }
            }
            entries
        }
        Value::Object(object) => object.iter().map(|(key, value)| (key.as_str(), value)).collect(),
        _ => Vec::new(),
    }
}

/// `recordFromMap`: a later duplicate key wins.
struct Record<'a>(Vec<(&'a str, &'a Value)>);

impl<'a> Record<'a> {
    fn of(value: &'a Value) -> Self {
        Record(map_entries(value))
    }

    fn get(&self, key: &str) -> Option<&'a Value> {
        self.0.iter().rev().find(|(name, _)| *name == key).map(|(_, value)| *value)
    }
}

/// `optionalString`: a string with a non-blank trim, returned as is.
fn optional_string(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::String(text)) if !js_trim(text).is_empty() => Some(text.clone()),
        _ => None,
    }
}

/// `optionalNumber`: a finite number, or a string `Number()` reads as one.
fn optional_number(value: Option<&Value>) -> Option<f64> {
    let number = match value? {
        Value::Number(number) => number.as_f64(),
        text @ Value::String(_) => js_number(text),
        _ => None,
    };
    number.filter(|n| n.is_finite())
}

/// `enabledFlag`: `true`, `1` or `"1"`.
fn enabled_flag(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64() == Some(1.0),
        Some(Value::String(text)) => text == "1",
        _ => false,
    }
}

/// `argumentFlags`: trimmed, lower-cased, `-` as `_`, blanks dropped.
fn argument_flags(value: Option<&Value>) -> HashSet<String> {
    let Some(Value::Array(items)) = value else { return HashSet::new() };
    items
        .iter()
        .filter_map(Value::as_str)
        .map(|flag| js_trim(flag).to_lowercase().replace('-', "_"))
        .filter(|flag| !flag.is_empty())
        .collect()
}

/// `normalizeCommandName`: `parent|child` becomes `PARENT CHILD`.
fn normalize_command_name(value: &str) -> String {
    js_trim(value).replace('|', " ").to_uppercase()
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn to_i64(value: f64) -> i64 {
    value as i64
}

// ------------------------------------------------------------------------------------ parsing

/// `commandArguments` (RCD:97-124).
fn command_arguments(value: Option<&Value>) -> Vec<CommandArgument> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    let mut arguments = Vec::new();
    for raw in items {
        let argument = Record::of(raw);
        let Some(name) = optional_string(argument.get("name")) else { continue };
        let flags = argument_flags(argument.get("flags"));
        let enum_values = match argument.get("enum") {
            Some(Value::Array(values)) => {
                values.iter().filter_map(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string).collect()
            }
            _ => Vec::new(),
        };
        arguments.push(CommandArgument {
            name,
            token: optional_string(argument.get("token")).map(|token| token.to_uppercase()),
            ty: optional_string(argument.get("type")),
            summary: optional_string(argument.get("summary")),
            since: optional_string(argument.get("since")),
            optional: enabled_flag(argument.get("optional")) || flags.contains("optional"),
            multiple: enabled_flag(argument.get("multiple")) || flags.contains("multiple"),
            multiple_token: enabled_flag(argument.get("multiple_token")) || flags.contains("multiple_token"),
            enum_values,
            arguments: command_arguments(argument.get("arguments")),
        });
    }
    arguments
}

/// `commandKeySpecs` (RCD:126-159): a spec Redis publishes in a shape this port cannot use is skipped.
fn command_key_specs(value: Option<&Value>) -> Vec<KeySpec> {
    let Some(Value::Array(items)) = value else { return Vec::new() };
    let mut specs = Vec::new();
    for raw in items {
        let spec = Record::of(raw);
        let begin_search = spec.get("begin_search").map(Record::of);
        let find_keys = spec.get("find_keys").map(Record::of);
        let begin_spec = begin_search.as_ref().and_then(|r| r.get("spec")).map(Record::of);
        let find_spec = find_keys.as_ref().and_then(|r| r.get("spec")).map(Record::of);
        let begin_type = optional_string(begin_search.as_ref().and_then(|r| r.get("type")));
        let find_type = optional_string(find_keys.as_ref().and_then(|r| r.get("type")));
        let (Some(begin_type), Some(find_type)) = (begin_type, find_type) else { continue };
        let field = |name: &str| find_spec.as_ref().and_then(|r| r.get(name));
        let Some(key_step) = optional_number(field("keystep")).filter(|step| *step != 0.0 && *step >= 1.0) else {
            continue;
        };

        let begin_field = |name: &str| begin_spec.as_ref().and_then(|r| r.get(name));
        let begin = match begin_type.as_str() {
            "index" => optional_number(begin_field("index"))
                .filter(|index| *index > 0.0)
                .map(|index| BeginSearch::Index(to_i64(index))),
            "keyword" => optional_string(begin_field("keyword")).map(|keyword| BeginSearch::Keyword {
                keyword: keyword.to_uppercase(),
                start_from: to_i64(optional_number(begin_field("startfrom")).unwrap_or(1.0)),
            }),
            _ => None,
        };
        let Some(begin) = begin else { continue };

        match find_type.as_str() {
            "range" => {
                let Some(last_key) = optional_number(field("lastkey")) else { continue };
                let limit = optional_number(field("limit")).unwrap_or(0.0);
                if limit < 0.0 {
                    continue;
                }
                specs.push(KeySpec {
                    begin_search: begin,
                    find_keys: FindKeys::Range {
                        last_key: to_i64(last_key),
                        key_step: to_i64(key_step),
                        limit: to_i64(limit),
                    },
                });
            }
            "keynum" => {
                let (Some(key_num_index), Some(first_key)) =
                    (optional_number(field("keynumidx")), optional_number(field("firstkey")))
                else {
                    continue;
                };
                specs.push(KeySpec {
                    begin_search: begin,
                    find_keys: FindKeys::KeyNum {
                        key_num_index: to_i64(key_num_index),
                        first_key: to_i64(first_key),
                        key_step: to_i64(key_step),
                    },
                });
            }
            _ => {}
        }
    }
    specs
}

/// `legacyCommandKeySpecs` (RCD:161-169). `COMMAND` reports an absolute last-key position, while `COMMAND
/// DOCS` range specs are relative to the begin-search position: a positive last key becomes relative, a
/// negative one is kept.
fn legacy_key_specs(row: &[Value]) -> Vec<KeySpec> {
    let first_key = optional_number(row.get(3));
    let last_key = optional_number(row.get(4));
    let key_step = optional_number(row.get(5));
    let (Some(first_key), Some(last_key), Some(key_step)) = (first_key, last_key, key_step) else { return Vec::new() };
    if first_key < 1.0 || key_step < 1.0 {
        return Vec::new();
    }
    let last = if last_key < 0.0 { last_key } else { (last_key - first_key).max(0.0) };
    vec![KeySpec {
        begin_search: BeginSearch::Index(to_i64(first_key)),
        find_keys: FindKeys::Range { last_key: to_i64(last), key_step: to_i64(key_step), limit: 0 },
    }]
}

/// `isCommandInfo` (RCD:171-173).
fn is_command_info(value: &Value) -> Option<&Vec<Value>> {
    let Value::Array(row) = value else { return None };
    (row.first().is_some_and(Value::is_string)
        && optional_number(row.get(1)).is_some()
        && matches!(row.get(2), Some(Value::Array(_)))
        && optional_number(row.get(3)).is_some())
    .then_some(row)
}

/// A name-keyed map that keeps the first insertion's position and the last value (a JS `Map`).
#[derive(Default)]
struct DocMap {
    docs: Vec<CommandDoc>,
    index: HashMap<String, usize>,
}

impl DocMap {
    fn set(&mut self, doc: CommandDoc) {
        match self.index.get(&doc.name) {
            Some(at) => self.docs[*at] = doc,
            None => {
                self.index.insert(doc.name.clone(), self.docs.len());
                self.docs.push(doc);
            }
        }
    }

    fn into_sorted(mut self) -> Vec<CommandDoc> {
        self.docs.sort_by(|left, right| locale_compare(&left.name, &right.name));
        self.docs
    }
}

/// `parseRedisCommandDocumentation` (RCD:176-200): the completion-relevant subset of `COMMAND DOCS`,
/// sorted by name (subcommands as `PARENT CHILD`).
pub fn parse_command_documentation(value: &Value) -> Vec<CommandDoc> {
    fn collect(raw_docs: &Value, docs: &mut DocMap) {
        for (raw_name, raw_doc) in map_entries(raw_docs) {
            let name = normalize_command_name(raw_name);
            if name.is_empty() {
                continue;
            }
            let doc = Record::of(raw_doc);
            docs.set(CommandDoc {
                name,
                summary: optional_string(doc.get("summary")),
                since: optional_string(doc.get("since")),
                group: optional_string(doc.get("group")),
                arity: optional_number(doc.get("arity")).map(to_i64),
                key_specs: command_key_specs(doc.get("key_specs")),
                arguments: command_arguments(doc.get("arguments")),
            });
            // COMMAND DOCS returns only command families at the top level; their subcommands are nested.
            if let Some(subcommands) = doc.get("subcommands").filter(|value| truthy(value)) {
                collect(subcommands, docs);
            }
        }
    }
    let mut docs = DocMap::default();
    collect(value, &mut docs);
    docs.into_sorted()
}

/// `parseRedisCommandCatalog` (RCD:207-243): command names, arity and key positions of the legacy
/// `COMMAND` reply (Redis before 7.0, and the subcommand rows of modern replies in slot 9; a cluster
/// node map is read through its values).
pub fn parse_command_catalog(value: &Value) -> Vec<CommandDoc> {
    fn collect(raw: &Value, docs: &mut DocMap) {
        if let Some(row) = is_command_info(raw) {
            let name = normalize_command_name(row[0].as_str().unwrap_or_default());
            if !name.is_empty() {
                docs.set(CommandDoc {
                    name,
                    summary: None,
                    since: None,
                    group: None,
                    arity: optional_number(row.get(1)).map(to_i64),
                    key_specs: legacy_key_specs(row),
                    arguments: Vec::new(),
                });
            }
            if let Some(subcommands) = row.get(9) {
                collect(subcommands, docs);
            }
            return;
        }
        match raw {
            Value::Array(entries) => entries.iter().for_each(|entry| collect(entry, docs)),
            Value::Object(object) => match object.get("value") {
                Some(inner) => collect(inner, docs),
                None => object.values().for_each(|entry| collect(entry, docs)),
            },
            _ => {}
        }
    }
    let mut docs = DocMap::default();
    collect(value, &mut docs);
    docs.into_sorted()
}

/// `mergeRedisCommandDocumentation` (RCD:245-257): the docs win; the catalog fills a missing arity, key
/// specs and arguments, and adds the commands the docs lack. Sorted by name.
pub fn merge_command_documentation(documentation: &[CommandDoc], catalog: &[CommandDoc]) -> Vec<CommandDoc> {
    let mut merged = DocMap::default();
    for command in catalog {
        merged.set(command.clone());
    }
    for command in documentation {
        let from_catalog = merged.index.get(&command.name).map(|at| merged.docs[*at].clone());
        let (cat_arity, cat_specs, cat_arguments) = match from_catalog {
            Some(cat) => (cat.arity, cat.key_specs, cat.arguments),
            None => (None, Vec::new(), Vec::new()),
        };
        merged.set(CommandDoc {
            name: command.name.clone(),
            summary: command.summary.clone(),
            since: command.since.clone(),
            group: command.group.clone(),
            arity: command.arity.or(cat_arity),
            key_specs: if command.key_specs.is_empty() { cat_specs } else { command.key_specs.clone() },
            arguments: if command.arguments.is_empty() { cat_arguments } else { command.arguments.clone() },
        });
    }
    merged.into_sorted()
}

// ------------------------------------------------------------------------------------ fetch

/// One Redis command's reply value (`redisExecuteCommand(...).value`).
pub trait CommandExec: Send + Sync {
    fn exec(&self, connection_id: &str, db: u32, command: &str) -> BoxFuture<'static, Result<Value, String>>;
}

/// `listRedisCompletionCommandDocs`' fetch (CS:7757-7790). `COMMAND DOCS`, then `COMMAND` merged in (a
/// `COMMAND` failure keeps the docs). A `DOCS` failure (Redis before 7.0) falls back to `COMMAND` alone;
/// both failing returns the `DOCS` error. There is no bundled list.
pub async fn fetch_command_docs(
    exec: &dyn CommandExec,
    connection_id: &str,
    db: u32,
) -> Result<Vec<CommandDoc>, String> {
    match exec.exec(connection_id, db, "COMMAND DOCS").await {
        Ok(reply) => {
            let docs = parse_command_documentation(&reply);
            match exec.exec(connection_id, db, "COMMAND").await {
                Ok(catalog) => Ok(merge_command_documentation(&docs, &parse_command_catalog(&catalog))),
                // Documentation still provides useful grammar when COMMAND is restricted.
                Err(_) => Ok(docs),
            }
        }
        Err(docs_error) => match exec.exec(connection_id, db, "COMMAND").await {
            Ok(reply) => Ok(parse_command_catalog(&reply)),
            Err(_) => Err(docs_error),
        },
    }
}

/// [`fetch_command_docs`] inside one runtime task: the exec calls and both parses run there, only the
/// parsed docs come back (R16).
pub fn fetch_command_docs_on_runtime(
    exec: Arc<dyn CommandExec>,
    connection_id: String,
    db: u32,
) -> impl Future<Output = Result<Vec<CommandDoc>, String>> {
    let task = on_runtime(async move { fetch_command_docs(exec.as_ref(), &connection_id, db).await });
    async move { task.await? }
}
