//! P5.4 Task 2: `COMMAND DOCS` / `COMMAND` parsing and fetch, and the Redis completion caches.
//! Replays `fixtures/redis-console-parity.json` (scripts/gpui/redis-console-parity.mjs) and runs the
//! five Redis cases of `connectionStore.completion.spec.ts:178-330` against fakes (no sleeps: deferred
//! answers go through oneshot channels on a `LocalPool`).
//!
//! Vue: `lib/redis/redisCommandDocs.ts`, `stores/connectionStore.ts:3308-3342`, `:6947-6956`,
//! `:7060-7068`, `:7731-7790`.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use dbx_app::redis::{RedisCommandResult, RedisNodeEndpoint};
use dbx_core::history::HistoryEntry;
use dbx_gpui::redis::completion_cache::{
    docs_for, filter_completion_keys, is_binary_key_display, keys_for, CompletionCache, COMPLETION_CACHE_MAX,
    COMPLETION_KEYS_MAX, COMPLETION_KEYS_SCAN_ITERATIONS,
};
use dbx_gpui::redis::console_backend::RedisConsoleBackend;
use dbx_gpui::redis::docs::{
    fetch_command_docs, fetch_command_docs_on_runtime, merge_command_documentation, parse_command_catalog,
    parse_command_documentation, BeginSearch, CommandArgument, CommandDoc, CommandExec, FindKeys, KeySpec,
};
use futures::channel::oneshot;
use futures::executor::{block_on, LocalPool};
use futures::future::BoxFuture;
use futures::task::LocalSpawnExt;
use serde_json::{json, Map, Value};

const FIXTURE: &str = include_str!("fixtures/redis-console-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("redis-console-parity.json")
}

fn arr<'a>(v: &'a Value, key: &str) -> &'a Vec<Value> {
    v[key].as_array().unwrap_or_else(|| panic!("fixture section {key}"))
}

// ------------------------------------------------------------------------------------ JSON shape

fn key_spec_json(spec: &KeySpec) -> Value {
    let begin = match &spec.begin_search {
        BeginSearch::Index(index) => json!({ "type": "index", "index": index }),
        BeginSearch::Keyword { keyword, start_from } => {
            json!({ "type": "keyword", "keyword": keyword, "startFrom": start_from })
        }
    };
    let find = match &spec.find_keys {
        FindKeys::Range { last_key, key_step, limit } => {
            json!({ "type": "range", "lastKey": last_key, "keyStep": key_step, "limit": limit })
        }
        FindKeys::KeyNum { key_num_index, first_key, key_step } => {
            json!({ "type": "keynum", "keyNumIndex": key_num_index, "firstKey": first_key, "keyStep": key_step })
        }
    };
    json!({ "beginSearch": begin, "findKeys": find })
}

fn argument_json(argument: &CommandArgument) -> Value {
    let mut out = Map::new();
    out.insert("name".into(), json!(argument.name));
    for (key, value) in
        [("token", &argument.token), ("type", &argument.ty), ("summary", &argument.summary), ("since", &argument.since)]
    {
        if let Some(value) = value {
            out.insert(key.into(), json!(value));
        }
    }
    for (key, flag) in
        [("optional", argument.optional), ("multiple", argument.multiple), ("multipleToken", argument.multiple_token)]
    {
        if flag {
            out.insert(key.into(), json!(true));
        }
    }
    if !argument.enum_values.is_empty() {
        out.insert("enum".into(), json!(argument.enum_values));
    }
    if !argument.arguments.is_empty() {
        out.insert("arguments".into(), Value::Array(argument.arguments.iter().map(argument_json).collect()));
    }
    Value::Object(out)
}

/// The TS object as the generator's `plain()` records it: `undefined` fields absent.
fn doc_json(doc: &CommandDoc) -> Value {
    let mut out = Map::new();
    out.insert("name".into(), json!(doc.name));
    for (key, value) in [("summary", &doc.summary), ("since", &doc.since), ("group", &doc.group)] {
        if let Some(value) = value {
            out.insert(key.into(), json!(value));
        }
    }
    if let Some(arity) = doc.arity {
        out.insert("arity".into(), json!(arity));
    }
    out.insert("keySpecs".into(), Value::Array(doc.key_specs.iter().map(key_spec_json).collect()));
    if !doc.arguments.is_empty() {
        out.insert("arguments".into(), Value::Array(doc.arguments.iter().map(argument_json).collect()));
    }
    Value::Object(out)
}

fn docs_json(docs: &[CommandDoc]) -> Value {
    Value::Array(docs.iter().map(doc_json).collect())
}

/// Numbers compare by value (the fixture is parsed with arbitrary precision).
fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y)),
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, x)| b.get(k).is_some_and(|y| same(x, y)))
        }
        _ => left == right,
    }
}

fn get_doc(docs: &[CommandDoc], name: &str) -> CommandDoc {
    docs.iter().find(|doc| doc.name == name).cloned().unwrap_or_else(|| panic!("no doc {name}"))
}

// ------------------------------------------------------------------------------------ parsing

#[test]
fn docs_cases_replay_fixture() {
    let f = fixture();
    let docs = &f["docs"];
    for case in arr(docs, "parseDocs") {
        let got = docs_json(&parse_command_documentation(&case["input"]));
        assert!(same(&got, &case["result"]), "{}\n got {got}\nwant {}", case["name"], case["result"]);
    }
    for case in arr(docs, "parseCatalog") {
        let got = docs_json(&parse_command_catalog(&case["input"]));
        assert!(same(&got, &case["result"]), "{}\n got {got}\nwant {}", case["name"], case["result"]);
    }
    for case in arr(docs, "merge") {
        let merged = merge_command_documentation(
            &parse_command_documentation(&case["docs"]),
            &parse_command_catalog(&case["catalog"]),
        );
        let got = docs_json(&merged);
        assert!(same(&got, &case["result"]), "{}\n got {got}\nwant {}", case["name"], case["result"]);
    }
    assert!(arr(docs, "parseDocs").len() >= 12 && arr(docs, "merge").len() >= 3);
}

fn named<'a>(f: &'a Value, section: &str, name: &str) -> &'a Value {
    arr(&f["docs"], section).iter().find(|c| c["name"] == name).unwrap_or_else(|| panic!("no case {name}"))
}

#[test]
fn resp2_arrays_and_resp3_entries_parse_alike() {
    let f = fixture();
    let object = parse_command_documentation(&named(&f, "parseDocs", "resp3 map object")["input"]);
    let resp2 = parse_command_documentation(&named(&f, "parseDocs", "resp2 alternating")["input"]);
    let resp3 = parse_command_documentation(&named(&f, "parseDocs", "resp3 entries")["input"]);
    assert_eq!(object, resp2);
    assert_eq!(object, resp3);
    let set = get_doc(&object, "SET");
    assert_eq!(set.arity, Some(-3));
    assert_eq!(set.arguments.len(), 4);
    let condition = &set.arguments[2];
    assert!(condition.optional && condition.arguments[0].token.as_deref() == Some("NX"));
    assert!(set.arguments[3].optional && set.arguments[3].multiple_token);
}

#[test]
fn subcommands_flatten_as_parent_space_child() {
    let f = fixture();
    for name in ["subcommands object", "subcommands resp2", "subcommands resp3"] {
        let docs = parse_command_documentation(&named(&f, "parseDocs", name)["input"]);
        let names: Vec<&str> = docs.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["CONFIG", "CONFIG GET", "CONFIG SET"], "{name}");
    }
    let docs = parse_command_documentation(&json!({ "client|no-evict": { "summary": "x" }, "ft.config|get": {} }));
    assert_eq!(docs.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["CLIENT NO-EVICT", "FT.CONFIG GET"]);
}

#[test]
fn unusable_key_specs_are_skipped() {
    let f = fixture();
    let docs = parse_command_documentation(&named(&f, "parseDocs", "unusable key specs")["input"]);
    let specs = &get_doc(&docs, "ODD").key_specs;
    // Key step below 1, a missing key position, an unknown type, a negative limit and a blank keyword are
    // skipped; the keyword spec without `startfrom` starts at 1, string numbers are read.
    assert_eq!(specs.len(), 2);
    assert_eq!(specs[0].begin_search, BeginSearch::Keyword { keyword: "LIMIT".into(), start_from: 1 });
    assert_eq!(specs[1].begin_search, BeginSearch::Index(3));
    assert_eq!(specs[1].find_keys, FindKeys::Range { last_key: -1, key_step: 2, limit: 5 });
    assert!(parse_command_documentation(&json!({ "x": { "key_specs": "nope" } }))[0].key_specs.is_empty());
}

#[test]
fn catalog_reads_arity_and_legacy_key_positions() {
    let docs = parse_command_catalog(&json!([
        ["mget", -2, ["readonly"], 1, -1, 1, [], [], [], []],
        ["sinter", -2, [], 1, 3, 1, [], [], [], []],
        ["ping", -1, [], 0, 0, 0, [], [], [], []],
    ]));
    let mget = get_doc(&docs, "MGET");
    assert_eq!(mget.arity, Some(-2));
    // A negative last key is kept as is, a positive one becomes relative to the first key.
    assert_eq!(mget.key_specs[0].find_keys, FindKeys::Range { last_key: -1, key_step: 1, limit: 0 });
    assert_eq!(get_doc(&docs, "SINTER").key_specs[0].find_keys, FindKeys::Range { last_key: 2, key_step: 1, limit: 0 });
    assert_eq!(get_doc(&docs, "SINTER").key_specs[0].begin_search, BeginSearch::Index(1));
    assert!(get_doc(&docs, "PING").key_specs.is_empty());
    assert_eq!(get_doc(&docs, "PING").summary, None);
}

#[test]
fn merge_prefers_docs_and_keeps_catalog_key_specs() {
    let docs = parse_command_documentation(
        &json!({ "get": { "summary": "Returns a value.", "arguments": [{ "name": "key", "type": "key" }] } }),
    );
    let catalog = parse_command_catalog(&json!([
        ["get", 2, ["readonly"], 1, 1, 1, [], [], [], []],
        ["ping", -1, [], 0, 0, 0, [], [], [], []]
    ]));
    let merged = merge_command_documentation(&docs, &catalog);
    assert_eq!(merged.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["GET", "PING"]);
    let get = get_doc(&merged, "GET");
    assert_eq!(get.summary.as_deref(), Some("Returns a value."));
    assert_eq!(get.arity, Some(2));
    assert_eq!(get.key_specs.len(), 1);
    assert_eq!(get.arguments.len(), 1);
}

// ------------------------------------------------------------------------------------ fetch

#[derive(Default)]
struct ScriptedExec {
    docs: Mutex<Option<Result<Value, String>>>,
    catalog: Mutex<Option<Result<Value, String>>>,
    calls: Mutex<Vec<String>>,
    threads: Mutex<Vec<Option<String>>>,
}

impl ScriptedExec {
    fn new(docs: Result<Value, String>, catalog: Result<Value, String>) -> Arc<Self> {
        let exec = ScriptedExec::default();
        *exec.docs.lock().unwrap() = Some(docs);
        *exec.catalog.lock().unwrap() = Some(catalog);
        Arc::new(exec)
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl CommandExec for ScriptedExec {
    fn exec(&self, connection_id: &str, db: u32, command: &str) -> BoxFuture<'static, Result<Value, String>> {
        assert_eq!((connection_id, db), ("redis-1", 0));
        self.calls.lock().unwrap().push(command.to_string());
        self.threads.lock().unwrap().push(std::thread::current().name().map(str::to_string));
        let slot = if command == "COMMAND DOCS" { &self.docs } else { &self.catalog };
        let reply = slot.lock().unwrap().clone().unwrap_or_else(|| Err("unscripted".into()));
        Box::pin(async move { reply })
    }
}

const CATALOG_GET: fn() -> Value = || json!([["get", 2, ["readonly"], 1, 1, 1, ["@read"], [], [], []]]);

/// `connectionStore.completion.spec.ts:14-52`.
#[test]
fn fetch_falls_back_to_catalog_when_docs_fail() {
    let exec = ScriptedExec::new(Err("unknown subcommand 'DOCS'".into()), Ok(CATALOG_GET()));
    let docs = block_on(fetch_command_docs(exec.as_ref(), "redis-1", 0)).unwrap();
    assert_eq!(exec.calls(), ["COMMAND DOCS", "COMMAND"]);
    assert_eq!(docs.len(), 1);
    let get = &docs[0];
    assert_eq!((get.name.as_str(), get.arity, get.summary.clone()), ("GET", Some(2), None));
    assert_eq!(
        get.key_specs,
        [KeySpec {
            begin_search: BeginSearch::Index(1),
            find_keys: FindKeys::Range { last_key: 0, key_step: 1, limit: 0 }
        }]
    );
}

/// `connectionStore.completion.spec.ts:54-86`.
#[test]
fn fetch_merges_catalog_key_positions() {
    let docs_reply =
        json!({ "get": { "summary": "Returns a value.", "arguments": [{ "name": "key", "type": "key" }] } });
    let exec = ScriptedExec::new(Ok(docs_reply), Ok(CATALOG_GET()));
    let docs = block_on(fetch_command_docs(exec.as_ref(), "redis-1", 0)).unwrap();
    assert_eq!(exec.calls(), ["COMMAND DOCS", "COMMAND"]);
    let get = get_doc(&docs, "GET");
    assert_eq!(get.arity, Some(2));
    assert_eq!(get.summary.as_deref(), Some("Returns a value."));
    assert_eq!(get.key_specs.len(), 1);
}

#[test]
fn fetch_keeps_docs_when_catalog_is_restricted() {
    let exec = ScriptedExec::new(Ok(json!({ "get": { "summary": "docs only" } })), Err("NOPERM".into()));
    let docs = block_on(fetch_command_docs(exec.as_ref(), "redis-1", 0)).unwrap();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].summary.as_deref(), Some("docs only"));
    assert!(docs[0].key_specs.is_empty());
}

#[test]
fn fetch_both_failing_returns_the_docs_error() {
    let exec = ScriptedExec::new(Err("docs unsupported".into()), Err("catalog denied".into()));
    assert_eq!(block_on(fetch_command_docs(exec.as_ref(), "redis-1", 0)).unwrap_err(), "docs unsupported");
}

#[test]
fn fetch_never_returns_a_bundled_list() {
    let exec = ScriptedExec::new(Err("a".into()), Err("b".into()));
    assert!(block_on(fetch_command_docs(exec.as_ref(), "redis-1", 0)).is_err());
    // An empty reply is an empty list, not a table of known commands.
    let exec = ScriptedExec::new(Ok(json!({})), Ok(json!([])));
    assert!(block_on(fetch_command_docs(exec.as_ref(), "redis-1", 0)).unwrap().is_empty());
}

#[test]
fn docs_fetch_and_parse_run_on_the_runtime() {
    let big: Map<String, Value> =
        (0..300).map(|i| (format!("cmd{i}"), json!({ "summary": "s", "arity": 2 }))).collect();
    let exec = ScriptedExec::new(Ok(Value::Object(big)), Ok(CATALOG_GET()));
    let docs = block_on(fetch_command_docs_on_runtime(exec.clone(), "redis-1".into(), 0)).unwrap();
    assert_eq!(docs.len(), 301);
    let threads = exec.threads.lock().unwrap().clone();
    assert_eq!(threads.len(), 2);
    for thread in threads {
        assert_eq!(
            thread.as_deref(),
            Some("dbx-core"),
            "the fetch and the parse run on the dbx-core runtime, not the caller"
        );
    }
}

/// Records the thread it is dropped on: the runtime task owns the exec until the whole task (both parses and the
/// merge included) is over.
struct DropProbe {
    inner: Arc<ScriptedExec>,
    dropped_on: Arc<Mutex<Option<String>>>,
}

impl CommandExec for DropProbe {
    fn exec(&self, connection_id: &str, db: u32, command: &str) -> BoxFuture<'static, Result<Value, String>> {
        self.inner.exec(connection_id, db, command)
    }
}

impl Drop for DropProbe {
    fn drop(&mut self) {
        *self.dropped_on.lock().unwrap() = Some(std::thread::current().name().unwrap_or("").to_string());
    }
}

#[test]
fn docs_parse_finishes_inside_the_runtime_task() {
    let big: Map<String, Value> =
        (0..300).map(|i| (format!("cmd{i}"), json!({ "summary": "s", "arity": 2 }))).collect();
    let dropped_on = Arc::new(Mutex::new(None));
    let probe = Arc::new(DropProbe {
        inner: ScriptedExec::new(Ok(Value::Object(big)), Ok(CATALOG_GET())),
        dropped_on: dropped_on.clone(),
    });
    let docs = block_on(fetch_command_docs_on_runtime(probe, "redis-1".into(), 0)).unwrap();
    assert_eq!(docs.len(), 301);
    assert_eq!(
        dropped_on.lock().unwrap().as_deref(),
        Some("dbx-core"),
        "the task that owns the exec, and so runs both parses and the merge, is on the runtime; the caller only receives the parsed docs"
    );
}

// ------------------------------------------------------------------------------------ the caches

fn doc(name: &str, summary: &str) -> CommandDoc {
    CommandDoc {
        name: name.into(),
        summary: Some(summary.into()),
        since: None,
        group: None,
        arity: None,
        key_specs: vec![],
        arguments: vec![],
    }
}

#[test]
fn keys_filter_binary_displays() {
    let f = fixture();
    for case in arr(&f["completion"], "binary") {
        let display = case["display"].as_str().unwrap();
        assert_eq!(is_binary_key_display(display), case["result"].as_bool().unwrap(), "{display:?}");
    }
    // `connectionStore.completion.spec.ts:128-151`.
    let kept = filter_completion_keys(vec!["plain".into(), "literal\\\\xAC".into(), "\\xac".into()]);
    assert_eq!(kept, ["plain", "literal\\\\xAC"]);
    let mut cache = CompletionCache::default();
    cache.put_keys("c", "0", vec!["plain".into(), "literal\\\\xAC".into(), "\\xac".into()]);
    assert_eq!(cache.keys("c", "0").unwrap().as_slice(), ["plain", "literal\\\\xAC"]);
}

#[test]
fn cache_constants_match_the_vue_source() {
    let f = fixture();
    let constants = &f["completion"]["constants"];
    assert_eq!(COMPLETION_CACHE_MAX as u64, constants["cacheMax"].as_u64().unwrap());
    assert_eq!(COMPLETION_KEYS_MAX as u64, constants["keysMax"].as_u64().unwrap());
    assert_eq!(COMPLETION_KEYS_SCAN_ITERATIONS as u64, constants["scanIterations"].as_u64().unwrap());
}

#[test]
fn keys_capped_at_1000() {
    let mut cache = CompletionCache::default();
    cache.put_keys("c", "0", (0..2500).map(|i| format!("k{i}")).collect());
    let keys = cache.keys("c", "0").unwrap();
    assert_eq!(keys.len(), 1000);
    assert_eq!(keys[0], "k0");
    assert_eq!(keys[999], "k999");
    // The filter runs before the cap: binary displays do not use up the budget.
    let mixed: Vec<String> =
        (0..1500).map(|i| if i % 2 == 0 { format!("\\x{:02x}{i}", i % 256) } else { format!("k{i}") }).collect();
    cache.put_keys("c", "1", mixed);
    assert_eq!(cache.keys("c", "1").unwrap().len(), 750);
}

#[test]
fn cache_evicts_oldest_beyond_50() {
    let mut cache = CompletionCache::default();
    for i in 0..51 {
        cache.put_keys("c", &i.to_string(), vec!["a".into()]);
    }
    assert!(cache.keys("c", "0").is_none(), "the oldest entry is evicted");
    assert!(cache.keys("c", "1").is_some() && cache.keys("c", "50").is_some());
    // Replacing a key keeps its place (a JS object keeps the first insertion's order).
    cache.put_keys("c", "1", vec!["b".into()]);
    cache.put_keys("c", "51", vec!["a".into()]);
    assert!(cache.keys("c", "1").is_none() && cache.keys("c", "2").is_some());
    for i in 0..51 {
        assert!(cache.put_docs(&format!("conn{i}"), 0, vec![doc("GET", "g")]));
    }
    assert!(cache.docs("conn0").is_none() && cache.docs("conn1").is_some() && cache.docs("conn50").is_some());
}

#[test]
fn docs_invalidate_only_at_connection_level_keys_at_db_level() {
    let mut cache = CompletionCache::default();
    cache.put_docs("c", 0, vec![doc("GET", "g")]);
    cache.put_keys("c", "0", vec!["a".into()]);
    cache.put_keys("c", "1", vec!["b".into()]);
    cache.put_keys("c", "10", vec!["c".into()]);
    cache.put_keys("other", "0", vec!["z".into()]);

    cache.invalidate("c", Some("1"));
    assert!(cache.keys("c", "1").is_none());
    assert!(cache.keys("c", "0").is_some() && cache.keys("c", "10").is_some(), "db 1 does not reach db 10");
    assert!(cache.docs("c").is_some(), "the docs stay at db level");
    assert_eq!(cache.docs_generation("c"), 0);

    cache.invalidate("c", None);
    assert!(cache.keys("c", "0").is_none() && cache.keys("c", "10").is_none());
    assert!(cache.docs("c").is_none());
    assert_eq!(cache.docs_generation("c"), 1);
    assert!(cache.keys("other", "0").is_some(), "another connection is untouched");
    assert_eq!(cache.docs_generation("other"), 0);
}

#[test]
fn stale_generation_put_is_dropped() {
    let mut cache = CompletionCache::default();
    let seen = cache.docs_generation("c");
    cache.invalidate("c", None);
    assert!(!cache.put_docs("c", seen, vec![doc("GET", "stale")]));
    assert!(cache.docs("c").is_none());
    assert!(cache.put_docs("c", cache.docs_generation("c"), vec![doc("GET", "fresh")]));
    assert_eq!(cache.docs("c").unwrap()[0].summary.as_deref(), Some("fresh"));
}

#[test]
fn cache_debug_is_redacted() {
    let mut cache = CompletionCache::default();
    cache.put_keys("c", "0", vec!["secret:key:name".into()]);
    let debug = format!("{cache:?}");
    assert!(!debug.contains("secret"));
    assert!(debug.contains("keys: 1"));
}

// ------------------------------------------------------------------------------------ async flows

type Answer<T> = oneshot::Receiver<Result<T, String>>;

#[derive(Default)]
struct FakeBackend {
    ensure_calls: Cell<usize>,
    docs_calls: Cell<usize>,
    keys_calls: Cell<usize>,
    docs_answers: RefCell<VecDeque<Answer<Vec<CommandDoc>>>>,
    keys_answers: RefCell<VecDeque<Answer<Vec<String>>>>,
    ensure_error: RefCell<Option<String>>,
}

impl FakeBackend {
    fn docs_answer(&self) -> oneshot::Sender<Result<Vec<CommandDoc>, String>> {
        let (tx, rx) = oneshot::channel();
        self.docs_answers.borrow_mut().push_back(rx);
        tx
    }

    fn keys_answer(&self) -> oneshot::Sender<Result<Vec<String>, String>> {
        let (tx, rx) = oneshot::channel();
        self.keys_answers.borrow_mut().push_back(rx);
        tx
    }
}

impl RedisConsoleBackend for FakeBackend {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        self.ensure_calls.set(self.ensure_calls.get() + 1);
        let error = self.ensure_error.borrow().clone();
        Box::pin(async move { error.map_or(Ok(()), Err) })
    }

    fn execute(&self, _: &str, _: u32, _: &str, _: bool) -> BoxFuture<'static, Result<RedisCommandResult, String>> {
        Box::pin(async { Err("unused".to_string()) })
    }

    fn command_docs(&self, _: &str, _: u32) -> BoxFuture<'static, Result<Vec<CommandDoc>, String>> {
        self.docs_calls.set(self.docs_calls.get() + 1);
        let answer = self.docs_answers.borrow_mut().pop_front().expect("an unscripted COMMAND DOCS call");
        Box::pin(async move { answer.await.unwrap_or_else(|_| Err("dropped".into())) })
    }

    fn scan_completion_keys(&self, _: &str, _: u32) -> BoxFuture<'static, Result<Vec<String>, String>> {
        self.keys_calls.set(self.keys_calls.get() + 1);
        let answer = self.keys_answers.borrow_mut().pop_front().expect("an unscripted SCAN call");
        Box::pin(async move { answer.await.unwrap_or_else(|_| Err("dropped".into())) })
    }

    fn cluster_master_nodes(&self, _: &str) -> BoxFuture<'static, Result<Vec<RedisNodeEndpoint>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn save_history(&self, _: HistoryEntry) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn refresh_db_key_counts(&self, _: &str) -> BoxFuture<'static, Vec<(u32, u64)>> {
        Box::pin(async { Vec::new() })
    }

    fn scrub(&self, _: &str, text: String) -> BoxFuture<'static, String> {
        Box::pin(async move { text })
    }
}

type Slot<T> = Rc<RefCell<Option<Result<Arc<Vec<T>>, String>>>>;

fn spawn_docs(pool: &LocalPool, cache: &Rc<RefCell<CompletionCache>>, backend: &Rc<FakeBackend>) -> Slot<CommandDoc> {
    let slot: Slot<CommandDoc> = Rc::default();
    let (cache, backend, out) = (cache.clone(), backend.clone(), slot.clone());
    pool.spawner()
        .spawn_local(async move {
            let result = docs_for(cache, &*backend, "redis-1", 0).await;
            *out.borrow_mut() = Some(result);
        })
        .unwrap();
    slot
}

fn spawn_keys(pool: &LocalPool, cache: &Rc<RefCell<CompletionCache>>, backend: &Rc<FakeBackend>) -> Slot<String> {
    let slot: Slot<String> = Rc::default();
    let (cache, backend, out) = (cache.clone(), backend.clone(), slot.clone());
    pool.spawner()
        .spawn_local(async move {
            let result = keys_for(cache, &*backend, "redis-1", 0).await;
            *out.borrow_mut() = Some(result);
        })
        .unwrap();
    slot
}

fn summary(slot: &Slot<CommandDoc>) -> String {
    slot.borrow().as_ref().expect("finished").as_ref().expect("ok")[0].summary.clone().unwrap()
}

/// `connectionStore.completion.spec.ts:88-126`.
#[test]
fn invalidated_request_cannot_overwrite_fresh_cache() {
    let mut pool = LocalPool::new();
    let cache = Rc::new(RefCell::new(CompletionCache::default()));
    let backend = Rc::new(FakeBackend::default());
    let stale_answer = backend.docs_answer();
    let fresh_answer = backend.docs_answer();

    let stale = spawn_docs(&pool, &cache, &backend);
    pool.run_until_stalled();
    assert_eq!(backend.docs_calls.get(), 1);

    cache.borrow_mut().invalidate("redis-1", None);
    let fresh = spawn_docs(&pool, &cache, &backend);
    pool.run_until_stalled();
    assert_eq!(
        backend.docs_calls.get(),
        2,
        "the invalidation dropped the in-flight load: the new request fetches itself"
    );

    fresh_answer.send(Ok(vec![doc("GET", "fresh")])).unwrap();
    pool.run_until_stalled();
    assert_eq!(summary(&fresh), "fresh");

    stale_answer.send(Ok(vec![doc("GET", "stale")])).unwrap();
    pool.run_until_stalled();
    assert_eq!(summary(&stale), "stale", "the stale request still answers its own caller");

    let cached = cache.borrow().docs("redis-1").expect("cached");
    assert_eq!(cached[0].summary.as_deref(), Some("fresh"), "and does not overwrite the fresh cache");
}

#[test]
fn concurrent_requests_share_one_fetch() {
    let mut pool = LocalPool::new();
    let cache = Rc::new(RefCell::new(CompletionCache::default()));
    let backend = Rc::new(FakeBackend::default());
    let docs_answer = backend.docs_answer();
    let keys_answer = backend.keys_answer();

    let docs =
        [spawn_docs(&pool, &cache, &backend), spawn_docs(&pool, &cache, &backend), spawn_docs(&pool, &cache, &backend)];
    let keys = [spawn_keys(&pool, &cache, &backend), spawn_keys(&pool, &cache, &backend)];
    pool.run_until_stalled();
    assert_eq!((backend.docs_calls.get(), backend.keys_calls.get()), (1, 1));
    assert_eq!(backend.ensure_calls.get(), 2, "one connect check per shared load");
    assert!(docs.iter().all(|slot| slot.borrow().is_none()));

    docs_answer.send(Ok(vec![doc("GET", "g")])).unwrap();
    keys_answer.send(Ok(vec!["a".into(), "\\xac".into(), "b".into()])).unwrap();
    pool.run_until_stalled();
    for slot in &docs {
        assert_eq!(summary(slot), "g");
    }
    for slot in &keys {
        assert_eq!(slot.borrow().as_ref().unwrap().as_ref().unwrap().as_slice(), ["a", "b"]);
    }
    // A later call reads the cache.
    let again = spawn_docs(&pool, &cache, &backend);
    pool.run_until_stalled();
    assert_eq!(summary(&again), "g");
    assert_eq!(backend.docs_calls.get(), 1);
}

#[test]
fn errors_are_not_cached() {
    let mut pool = LocalPool::new();
    let cache = Rc::new(RefCell::new(CompletionCache::default()));
    let backend = Rc::new(FakeBackend::default());

    let first_answer = backend.docs_answer();
    let (leader, waiter) = (spawn_docs(&pool, &cache, &backend), spawn_docs(&pool, &cache, &backend));
    pool.run_until_stalled();
    first_answer.send(Err("boom".into())).unwrap();
    pool.run_until_stalled();
    for slot in [&leader, &waiter] {
        assert_eq!(slot.borrow().as_ref().unwrap().as_ref().unwrap_err(), "boom");
    }
    assert!(cache.borrow().docs("redis-1").is_none());

    let second_answer = backend.docs_answer();
    let retry = spawn_docs(&pool, &cache, &backend);
    pool.run_until_stalled();
    assert_eq!(backend.docs_calls.get(), 2, "the failure left no flight and no cache entry behind");
    second_answer.send(Ok(vec![doc("GET", "ok")])).unwrap();
    pool.run_until_stalled();
    assert_eq!(summary(&retry), "ok");

    // A failed connect is an error too, and skips the load.
    let cache = Rc::new(RefCell::new(CompletionCache::default()));
    let backend = Rc::new(FakeBackend::default());
    *backend.ensure_error.borrow_mut() = Some("no route".into());
    let keys = spawn_keys(&pool, &cache, &backend);
    pool.run_until_stalled();
    assert_eq!(keys.borrow().as_ref().unwrap().as_ref().unwrap_err(), "no route");
    assert_eq!(backend.keys_calls.get(), 0);
}

#[test]
fn a_dropped_leader_hands_the_load_to_a_waiter() {
    let mut pool = LocalPool::new();
    let cache = Rc::new(RefCell::new(CompletionCache::default()));
    let backend = Rc::new(FakeBackend::default());
    let first_answer = backend.docs_answer();
    let second_answer = backend.docs_answer();

    let (abort_handle, registration) = futures::future::AbortHandle::new_pair();
    let leader_slot: Slot<CommandDoc> = Rc::default();
    {
        let (cache, backend, out) = (cache.clone(), backend.clone(), leader_slot.clone());
        let work = futures::future::Abortable::new(
            async move {
                let result = docs_for(cache, &*backend, "redis-1", 0).await;
                *out.borrow_mut() = Some(result);
            },
            registration,
        );
        pool.spawner()
            .spawn_local(async move {
                let _ = work.await;
            })
            .unwrap();
    }
    pool.run_until_stalled();
    let waiter = spawn_docs(&pool, &cache, &backend);
    pool.run_until_stalled();
    assert_eq!(backend.docs_calls.get(), 1);

    abort_handle.abort();
    pool.run_until_stalled();
    assert_eq!(backend.docs_calls.get(), 2, "the waiter took over the load");
    drop(first_answer);
    second_answer.send(Ok(vec![doc("GET", "taken over")])).unwrap();
    pool.run_until_stalled();
    assert_eq!(summary(&waiter), "taken over");
    assert!(leader_slot.borrow().is_none());
}
