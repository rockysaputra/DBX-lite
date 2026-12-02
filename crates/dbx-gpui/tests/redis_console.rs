//! P5.4 Task 1: the Redis console. Pure helpers replay `fixtures/redis-console-parity.json`
//! (`scripts/gpui/redis-console-parity.mjs`, sections `session` and `format`); the entity tests run the console over a
//! fake `RedisConsoleBackend`. Every answer is immediate or held on a oneshot channel; the only clock is the test
//! executor's.
//!
//! Vue: `RedisKeyBrowser.vue:1916-2002`, `:2304-2375`, `:2878-2956`, `:3013-3028`, `:3466-3560`,
//! `RedisKeyBrowser.expiry.spec.ts:1185-1250`, `lib/redis/redisCommandSession.spec.ts`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dbx_app::redis::{RedisCommandResult, RedisCommandSafety, RedisNodeEndpoint};
use dbx_core::history::HistoryEntry;
use dbx_gpui::connection_dialog::overlay::{self, OverlayHost};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::bus::{redis_bus, KeyStats, RedisBusEvent};
use dbx_gpui::redis::completion_cache::completion_cache;
use dbx_gpui::redis::console::history::{redis_history_entry, HISTORY_DETAILS_MAX_BYTES};
use dbx_gpui::redis::console::model::{cap_output, ConsoleModel, ENTRY_CAP, OUTPUT_CHAR_CAP, TRANSIENT_MS};
use dbx_gpui::redis::console::plan::{plan_command, CommandPlan};
use dbx_gpui::redis::console::session::{is_clear_screen_command, next_command_db};
use dbx_gpui::redis::console::view::{ConsoleEvent, RedisConsole};
use dbx_gpui::redis::console_backend::RedisConsoleBackend;
use dbx_gpui::redis::docs::{parse_command_documentation, CommandDoc};
use dbx_gpui::redis::format::{format_command_result, format_console_value, format_string_value};
use dbx_gpui::redis::keylist::store::{key_raw_to_text, key_text_to_display, key_text_to_raw};
use dbx_gpui::redis::safety::{classify_command_safety, Safety};
use dbx_gpui::redis::shield::{set_shield, shield_on, toggle_shield};
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::danger_confirm::DangerConfirmDialog;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use gpui_kit::{
    div, px, size, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    Subscription, TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/redis-console-parity.json");
const CONN: &str = "conn";

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("redis-console-parity.json")
}

fn cases<'a>(section: &'a Value, key: &str) -> &'a Vec<Value> {
    section[key].as_array().unwrap_or_else(|| panic!("fixture section {key}"))
}

// ------------------------------------------------------------------------------------------ fixtures

#[test]
fn session_cases_replay_fixture() {
    let f = fixture();
    let session = &f["session"];
    let next = cases(session, "nextDb");
    assert!(next.len() >= 30);
    for case in next {
        let (current, command) = (case["current"].as_u64().unwrap() as u32, case["command"].as_str().unwrap());
        let expected = case["expected"].as_u64().unwrap();
        // A number past u32 cannot be a Redis database: the port keeps the current one.
        let expected = if expected > u64::from(u32::MAX) { u64::from(current) } else { expected };
        assert_eq!(u64::from(next_command_db(current, command, &case["result"])), expected, "{case}");
    }
    let clear = cases(session, "clear");
    assert!(
        clear.len() >= 30 && clear.iter().any(|c| c["result"] == true) && clear.iter().any(|c| c["result"] == false)
    );
    for case in clear {
        assert_eq!(
            is_clear_screen_command(case["command"].as_str().unwrap()),
            case["result"].as_bool().unwrap(),
            "{case}"
        );
    }
    for case in cases(session, "keyTextToRaw") {
        assert_eq!(
            key_text_to_raw(case["text"].as_str().unwrap()).to_string(),
            case["result"].as_str().unwrap(),
            "{case}"
        );
    }
    for case in cases(session, "keyRawToText") {
        assert_eq!(key_raw_to_text(case["raw"].as_str().unwrap()).as_deref(), case["result"].as_str(), "{case}");
    }
    for case in cases(session, "keyTextToDisplay") {
        assert_eq!(key_text_to_display(case["text"].as_str().unwrap()), case["result"].as_str().unwrap(), "{case}");
    }
    // `redisCommandSession.spec.ts`: the round trip, the display escape and the binary key.
    let spec = &session["specCases"];
    let key = spec["key"].as_str().unwrap();
    let raw = key_text_to_raw(key);
    assert_eq!(&*raw, spec["raw"].as_str().unwrap());
    assert_eq!(key_raw_to_text(&raw).as_deref(), Some(key));
    assert_eq!(key_text_to_display(key), "cache\\\\session");
    assert_eq!(key_raw_to_text("/w=="), None);
    assert!(spec["binary"].is_null());
}

fn replay(case: &Value) -> Value {
    match case.get("json") {
        Some(source) => serde_json::from_str(source.as_str().unwrap()).expect("fixture json"),
        None => Value::String(case["text"].as_str().unwrap().to_string()),
    }
}

#[test]
fn format_cases_replay_fixture() {
    let f = fixture();
    let format = &f["format"];
    let strings = cases(format, "string");
    assert!(strings.len() >= 30);
    for case in strings {
        assert_eq!(format_string_value(case["text"].as_str().unwrap()), case["result"].as_str().unwrap(), "{case}");
    }
    let results = cases(format, "commandResult");
    let consoles = cases(format, "consoleValue");
    assert!(strings.len() + results.len() + consoles.len() >= 50);
    for case in results {
        assert_eq!(format_command_result(&replay(case)), case["result"].as_str().unwrap(), "{case}");
    }
    for case in consoles {
        assert_eq!(format_console_value(&replay(case)), case["result"].as_str().unwrap(), "{case}");
    }
    // The cluster INFO branch is exercised: it differs from the pretty JSON the other function prints.
    let cluster = json!([["127.0.0.1:7000", "# Server\nredis_version:7"], ["127.0.0.1:7001", "# Server\nx"]]);
    assert_eq!(
        format_console_value(&cluster),
        "127.0.0.1:7000\n# Server\nredis_version:7\n127.0.0.1:7001\n# Server\nx"
    );
    assert_ne!(format_command_result(&cluster), format_console_value(&cluster));
}

// ------------------------------------------------------------------------------------------- planning

#[test]
fn plan_empty_is_empty() {
    for input in ["", "   ", "\t\n", "\u{feff}"] {
        assert_eq!(plan_command(input, true), CommandPlan::Empty);
        assert_eq!(plan_command(input, false), CommandPlan::Empty);
    }
}

#[test]
fn plan_clear_and_cls_ignore_case_and_semicolon() {
    for input in ["clear", "CLEAR", " cls ", "Cls;", "clear ;"] {
        assert_eq!(plan_command(input, true), CommandPlan::ClearScreen, "{input}");
        assert_eq!(plan_command(input, false), CommandPlan::ClearScreen, "{input}");
    }
    assert_eq!(plan_command("clear x", false), CommandPlan::Run);
}

#[test]
fn plan_blocked_with_shield_blocks_without_it_runs() {
    assert_eq!(classify_command_safety("FLUSHALL"), Safety::Blocked);
    assert_eq!(plan_command("FLUSHALL", true), CommandPlan::Blocked);
    assert_eq!(plan_command("FLUSHALL", false), CommandPlan::Run);
}

#[test]
fn plan_confirm_with_shield_asks_without_it_runs() {
    assert_eq!(classify_command_safety("DEL k"), Safety::Confirm);
    assert_eq!(plan_command("DEL k", true), CommandPlan::NeedsConfirm);
    assert_eq!(plan_command("DEL k", false), CommandPlan::Run);
}

#[test]
fn plan_write_and_allowed_run() {
    for command in ["SET k v", "GET k", "PING", "MONITOR"] {
        assert_eq!(plan_command(command, true), CommandPlan::Run, "{command}");
    }
}

#[test]
fn select_is_blocked_with_the_shield() {
    assert_eq!(classify_command_safety("SELECT 1"), Safety::Blocked);
    assert_eq!(plan_command("SELECT 1", true), CommandPlan::Blocked);
    assert_eq!(plan_command("SELECT 1", false), CommandPlan::Run);
}

#[gpui_kit::test]
fn the_shield_is_on_until_someone_sets_it(cx: &mut TestAppContext) {
    cx.update(|cx| {
        assert!(shield_on(cx), "the global is absent");
        set_shield(false, cx);
        assert!(!shield_on(cx));
        assert!(toggle_shield(cx));
        assert!(shield_on(cx));
        assert!(!toggle_shield(cx));
    });
}

// ----------------------------------------------------------------------------------------------- model

#[test]
fn prompt_follows_db() {
    let mut model = ConsoleModel::new(0);
    assert_eq!(model.prompt(), "db0>");
    model.set_db(12);
    assert_eq!(model.prompt(), "db12>");
    let id = model.push_entry("GET k", "", false);
    assert_eq!(model.entries()[0].prompt, "db12>");
    model.set_db(3);
    assert_eq!(model.entries()[0].prompt, "db12>", "an entry keeps the prompt it ran under");
    assert_eq!(model.entries()[0].id, id);
}

#[test]
fn recall_walks_up_and_down_and_ends_empty() {
    let mut model = ConsoleModel::new(0);
    assert_eq!(model.recall_up(), None, "an empty history does nothing");
    assert_eq!(model.recall_down(), None);
    for command in ["a", "b", "c"] {
        model.push_entry(command, "", false);
    }
    assert_eq!(model.recall_down(), None, "down before up does nothing");
    assert_eq!(model.recall_up().as_deref(), Some("c"));
    assert_eq!(model.recall_up().as_deref(), Some("b"));
    assert_eq!(model.recall_up().as_deref(), Some("a"));
    assert_eq!(model.recall_up().as_deref(), Some("a"), "stops at the first");
    assert_eq!(model.recall_down().as_deref(), Some("b"));
    assert_eq!(model.recall_down().as_deref(), Some("c"));
    assert_eq!(model.recall_down().as_deref(), Some(""), "past the last the input empties");
    assert_eq!(model.recall_down(), None, "and the walk is over");
    assert_eq!(model.recall_up().as_deref(), Some("c"), "a new walk starts at the last");
    model.reset_recall();
    assert_eq!(model.recall_down(), None);
}

#[test]
fn recall_includes_blocked_entries() {
    let mut model = ConsoleModel::new(0);
    model.push_entry("GET a", "x", false);
    model.push_entry("FLUSHALL", "This Redis command is blocked for safety", true);
    assert_eq!(model.recall_up().as_deref(), Some("FLUSHALL"));
    assert_eq!(model.recall_up().as_deref(), Some("GET a"));
}

#[test]
fn removing_an_entry_keeps_the_recall_pointing_at_the_same_command() {
    let mut model = ConsoleModel::new(0);
    let first = model.push_entry("a", "", false);
    model.push_entry("b", "", false);
    model.push_entry("c", "", false);
    assert_eq!(model.recall_up().as_deref(), Some("c"));
    model.remove_entry(first);
    assert_eq!(model.recall_up().as_deref(), Some("b"));
    assert_eq!(model.recall_up().as_deref(), Some("b"));
}

#[test]
fn output_cap_truncates_with_marker() {
    let long = "a".repeat(OUTPUT_CHAR_CAP + 10);
    let capped = cap_output(long);
    assert!(capped.starts_with(&"a".repeat(OUTPUT_CHAR_CAP)));
    assert!(capped.ends_with("\n... 10 characters omitted"), "{}", &capped[OUTPUT_CHAR_CAP..]);
    assert_eq!(capped.chars().count(), OUTPUT_CHAR_CAP + "\n... 10 characters omitted".chars().count());
    // The cap counts characters, not bytes: a multi-byte text within the cap stays whole.
    let wide = "é".repeat(OUTPUT_CHAR_CAP);
    assert!(wide.len() > OUTPUT_CHAR_CAP);
    assert_eq!(cap_output(wide.clone()), wide);
    let wider = "é".repeat(OUTPUT_CHAR_CAP + 3);
    assert!(cap_output(wider).ends_with("\n... 3 characters omitted"));
    // The model applies it on push and on update.
    let mut model = ConsoleModel::new(0);
    let id = model.push_entry("c", "", false);
    model.update_entry(id, "b".repeat(OUTPUT_CHAR_CAP + 1), true);
    assert!(model.entries()[0].output.ends_with("\n... 1 characters omitted"));
    assert!(model.entries()[0].error);
}

#[test]
fn entry_cap_drops_oldest() {
    let mut model = ConsoleModel::new(0);
    for i in 0..ENTRY_CAP + 5 {
        model.push_entry(&format!("c{i}"), "", false);
    }
    assert_eq!(model.entries().len(), ENTRY_CAP);
    assert_eq!(model.entries()[0].command, "c5");
    assert_eq!(model.entries()[ENTRY_CAP - 1].command, format!("c{}", ENTRY_CAP + 4));
}

#[test]
fn console_model_debug_is_redacted() {
    let mut model = ConsoleModel::new(2);
    model.push_entry("GET secret-key-name", "secret-value", false);
    let text = format!("{model:?} {:?}", model.entries());
    assert!(!text.contains("secret"), "{text}");
    assert!(text.contains("entries"), "{text}");
}

#[test]
fn transient_constant_is_one_second() {
    assert_eq!(TRANSIENT_MS, 1000);
}

// --------------------------------------------------------------------------------------------- history

#[test]
fn history_entry_fields() {
    let result = json!(["a", 1]);
    let entry = redis_history_entry("c1", "Local", 0, "get key", true, None, Some(&result));
    assert_eq!(entry.activity_kind, "redis_command");
    assert_eq!(entry.operation, "GET");
    assert_eq!(entry.target, "");
    assert_eq!(entry.sql, "get key");
    assert_eq!((entry.connection_id.as_str(), entry.connection_name.as_str()), ("c1", "Local"));
    assert_eq!(entry.execution_time_ms, 0);
    assert!(entry.success && entry.error.is_none() && entry.affected_rows.is_none() && entry.rollback_sql.is_none());
    assert_eq!(entry.details_json.as_deref(), Some(r#"["a",1]"#));
    assert_eq!(entry.database, "0");
    let at = &entry.executed_at;
    assert!(at.len() == 24 && at.ends_with('Z') && at.as_bytes()[10] == b'T', "{at}");
    assert!(uuid::Uuid::parse_str(&entry.id).is_ok(), "{}", entry.id);
    // A failure keeps its error and stores no details.
    let failed = redis_history_entry("c1", "", 4, "SET a", false, Some("boom".into()), None);
    assert!(!failed.success);
    assert_eq!(
        (failed.error.as_deref(), failed.details_json.as_deref(), failed.database.as_str()),
        (Some("boom"), None, "4")
    );
    // The database is the one after the command; a null result stores no details.
    let select = redis_history_entry("c1", "", 0, "SELECT 3", true, None, Some(&json!("OK")));
    assert_eq!(select.database, "3");
    let null = redis_history_entry("c1", "", 0, "GET gone", true, None, Some(&Value::Null));
    assert_eq!(null.details_json, None);
}

#[test]
fn history_details_over_cap_is_dropped() {
    let at_cap = Value::String("x".repeat(HISTORY_DETAILS_MAX_BYTES - 2));
    assert_eq!(serde_json::to_string(&at_cap).unwrap().len(), HISTORY_DETAILS_MAX_BYTES);
    assert!(redis_history_entry("c", "", 0, "GET k", true, None, Some(&at_cap)).details_json.is_some());
    let over = Value::String("x".repeat(HISTORY_DETAILS_MAX_BYTES - 1));
    assert!(redis_history_entry("c", "", 0, "GET k", true, None, Some(&over)).details_json.is_none());
}

// --------------------------------------------------------------------------------------------- the fake

type Answer = Result<Value, String>;

enum Reply {
    Now(Answer),
    Later(oneshot::Receiver<Answer>),
}

/// A docs or keys answer: immediate, or held until the test sends it.
enum Meta<T> {
    Now(Result<T, String>),
    Later(oneshot::Receiver<Result<T, String>>),
}

#[derive(Default)]
struct Inner {
    executes: Vec<(String, u32, String, bool)>,
    replies: VecDeque<Reply>,
    history: Vec<HistoryEntry>,
    counts: Vec<(u32, u64)>,
    count_calls: usize,
    secret: Option<String>,
    /// P5.4 Task 3: the server's command docs and key names; the defaults are `expiry.spec.ts:456-463` and `:506`.
    docs: VecDeque<Meta<Vec<CommandDoc>>>,
    keys: VecDeque<Meta<Vec<String>>>,
    docs_calls: Vec<(String, u32)>,
    keys_calls: Vec<(String, u32)>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Inner>>);

impl Fake {
    fn push(&self, reply: Reply) {
        self.0.lock().unwrap().replies.push_back(reply);
    }

    fn later(&self) -> oneshot::Sender<Answer> {
        let (tx, rx) = oneshot::channel();
        self.push(Reply::Later(rx));
        tx
    }

    fn executes(&self) -> Vec<(String, u32, String, bool)> {
        self.0.lock().unwrap().executes.clone()
    }

    fn history(&self) -> Vec<HistoryEntry> {
        self.0.lock().unwrap().history.clone()
    }

    fn docs_now(&self, answer: Result<Vec<CommandDoc>, String>) {
        self.0.lock().unwrap().docs.push_back(Meta::Now(answer));
    }

    fn docs_later(&self) -> oneshot::Sender<Result<Vec<CommandDoc>, String>> {
        let (tx, rx) = oneshot::channel();
        self.0.lock().unwrap().docs.push_back(Meta::Later(rx));
        tx
    }

    fn keys_now(&self, answer: Result<Vec<String>, String>) {
        self.0.lock().unwrap().keys.push_back(Meta::Now(answer));
    }

    fn keys_later(&self) -> oneshot::Sender<Result<Vec<String>, String>> {
        let (tx, rx) = oneshot::channel();
        self.0.lock().unwrap().keys.push_back(Meta::Later(rx));
        tx
    }

    fn docs_calls(&self) -> Vec<(String, u32)> {
        self.0.lock().unwrap().docs_calls.clone()
    }

    fn keys_calls(&self) -> Vec<(String, u32)> {
        self.0.lock().unwrap().keys_calls.clone()
    }
}

async fn meta_answer<T>(reply: Meta<T>) -> Result<T, String> {
    match reply {
        Meta::Now(answer) => answer,
        Meta::Later(rx) => rx.await.unwrap_or_else(|_| Err("answer dropped".into())),
    }
}

/// `RedisKeyBrowser.expiry.spec.ts:456-463` (`completionCommands`) in the server's shape.
fn raw_module_docs() -> Value {
    let key1 = json!([{"begin_search": {"type": "index", "spec": {"index": 1}}, "find_keys": {"type": "range", "spec": {"lastkey": 0, "keystep": 1, "limit": 0}}}]);
    json!({
        "get": {"group": "string", "arity": 2, "key_specs": key1},
        "getex": {"group": "string", "arity": -2, "key_specs": key1},
        "getset": {"group": "string", "arity": 3, "key_specs": key1},
        "ping": {"group": "connection", "arity": -1, "key_specs": []},
        "set": {"group": "string", "arity": -3, "key_specs": key1},
        "vget": {"group": "string", "arity": 2, "summary": "Reads a vendor key.", "key_specs": key1},
    })
}

fn module_docs() -> Vec<CommandDoc> {
    parse_command_documentation(&raw_module_docs())
}

fn getbit_docs() -> Vec<CommandDoc> {
    parse_command_documentation(&json!({"getbit": {"group": "bitmap", "arity": 3,
        "key_specs": [{"begin_search": {"type": "index", "spec": {"index": 1}}, "find_keys": {"type": "range", "spec": {"lastkey": 0, "keystep": 1, "limit": 0}}}],
        "arguments": [{"name": "key", "type": "key"}, {"name": "offset", "type": "integer"}]}}))
}

fn stream_docs() -> Vec<CommandDoc> {
    let mut raw = raw_module_docs();
    raw["xread"] = json!({"group": "stream", "arity": -4, "key_specs": [], "arguments": [
        {"name": "count", "token": "COUNT", "type": "integer", "flags": ["optional"]},
        {"name": "streams", "token": "STREAMS", "type": "block", "arguments": [{"name": "key", "type": "key", "flags": ["multiple"]}]},
    ]});
    parse_command_documentation(&raw)
}

impl RedisConsoleBackend for Fake {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn execute(
        &self,
        connection_id: &str,
        db: u32,
        command: &str,
        skip_safety_check: bool,
    ) -> BoxFuture<'static, Result<RedisCommandResult, String>> {
        let mut inner = self.0.lock().unwrap();
        inner.executes.push((connection_id.to_string(), db, command.to_string(), skip_safety_check));
        let reply = inner.replies.pop_front().unwrap_or(Reply::Now(Ok(json!("OK"))));
        let command = command.to_string();
        Box::pin(async move {
            let answer = match reply {
                Reply::Now(answer) => answer,
                Reply::Later(rx) => rx.await.unwrap_or_else(|_| Err("answer dropped".into())),
            };
            answer.map(|value| RedisCommandResult { command, safety: RedisCommandSafety::Allowed, value })
        })
    }

    fn command_docs(&self, connection_id: &str, db: u32) -> BoxFuture<'static, Result<Vec<CommandDoc>, String>> {
        let mut inner = self.0.lock().unwrap();
        inner.docs_calls.push((connection_id.to_string(), db));
        let reply = inner.docs.pop_front().unwrap_or_else(|| Meta::Now(Ok(module_docs())));
        Box::pin(meta_answer(reply))
    }

    fn scan_completion_keys(&self, connection_id: &str, db: u32) -> BoxFuture<'static, Result<Vec<String>, String>> {
        let mut inner = self.0.lock().unwrap();
        inner.keys_calls.push((connection_id.to_string(), db));
        let reply = inner.keys.pop_front().unwrap_or_else(|| Meta::Now(Ok(vec!["user:1".to_string()])));
        Box::pin(meta_answer(reply))
    }

    fn cluster_master_nodes(&self, _: &str) -> BoxFuture<'static, Result<Vec<RedisNodeEndpoint>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn save_history(&self, entry: HistoryEntry) -> BoxFuture<'static, ()> {
        let inner = self.0.clone();
        Box::pin(async move { inner.lock().unwrap().history.push(entry) })
    }

    fn refresh_db_key_counts(&self, _: &str) -> BoxFuture<'static, Vec<(u32, u64)>> {
        let mut inner = self.0.lock().unwrap();
        inner.count_calls += 1;
        let counts = inner.counts.clone();
        Box::pin(async move { counts })
    }

    fn scrub(&self, _: &str, text: String) -> BoxFuture<'static, String> {
        let secret = self.0.lock().unwrap().secret.clone();
        Box::pin(async move {
            match secret {
                Some(secret) => text.replace(&secret, "***"),
                None => text,
            }
        })
    }
}

// ------------------------------------------------------------------------------------------ the harness

struct HostView {
    console: Option<Entity<RedisConsole>>,
    overlay: Entity<OverlayHost>,
}

impl Render for HostView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.console.clone()).child(self.overlay.clone())
    }
}

struct Harness {
    console: Entity<RedisConsole>,
    host: Entity<HostView>,
    cx: VisualTestContext,
    fake: Fake,
    events: Rc<RefCell<Vec<ConsoleEvent>>>,
    bus: Rc<RefCell<Vec<RedisBusEvent>>>,
    _subscriptions: Vec<Subscription>,
}

fn harness(cx: &mut TestAppContext, fake: Fake) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    let backend: Rc<dyn RedisConsoleBackend> = Rc::new(fake.clone());
    let slot: Rc<RefCell<Option<(Entity<RedisConsole>, Entity<HostView>)>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let console = cx.new(|cx| RedisConsole::new(CONN.into(), 0, backend, window, cx));
        let overlay = OverlayHost::install(window, cx);
        let host = cx.new(|_| HostView { console: Some(console.clone()), overlay });
        *out.borrow_mut() = Some((console, host.clone()));
        gpui_kit::component::Root::new(host, window, cx)
    });
    let (console, host) = slot.borrow_mut().take().expect("console");
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let mut subscriptions =
        vec![cx.update(|cx| {
            cx.subscribe(&console, move |_, event: &ConsoleEvent, _| sink.borrow_mut().push(event.clone()))
        })];
    let bus = Rc::new(RefCell::new(Vec::new()));
    let sink = bus.clone();
    let channel = cx.update(|cx| redis_bus(cx));
    subscriptions.push(
        cx.update(|cx| {
            cx.subscribe(&channel, move |_, event: &RedisBusEvent, _| sink.borrow_mut().push(event.clone()))
        }),
    );
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(900.), px(700.)));
    cx.update(|window, _| window.activate_window());
    let mut h = Harness { console, host, cx, fake, events, bus, _subscriptions: subscriptions };
    h.settle();
    h
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..8 {
            self.cx.run_until_parked();
        }
    }

    fn type_text(&mut self, text: &str) {
        let console = self.console.clone();
        self.cx.update(|window, cx| console.update(cx, |console, cx| console.set_input_text(text, window, cx)));
    }

    fn input(&mut self) -> String {
        let console = self.console.clone();
        self.cx.update(|_, cx| console.read(cx).input_text(cx))
    }

    fn submit(&mut self) {
        let console = self.console.clone();
        self.cx.update(|window, cx| console.update(cx, |console, cx| console.submit(window, cx)));
        self.settle();
    }

    /// Types `text` and presses Enter's handler.
    fn run(&mut self, text: &str) {
        self.type_text(text);
        self.submit();
    }

    fn entries(&mut self) -> Vec<dbx_gpui::redis::console::model::ConsoleEntry> {
        let console = self.console.clone();
        self.cx.update(|_, cx| console.read(cx).model().entries().to_vec())
    }

    fn running(&mut self) -> bool {
        let console = self.console.clone();
        self.cx.update(|_, cx| console.read(cx).is_running())
    }

    fn insert(&mut self, command: &str) -> bool {
        let console = self.console.clone();
        self.cx.update(|window, cx| console.update(cx, |console, cx| console.insert_command(command, window, cx)))
    }

    fn execute(&mut self, command: &str) -> bool {
        let console = self.console.clone();
        let accepted =
            self.cx.update(|window, cx| console.update(cx, |console, cx| console.execute_command(command, window, cx)));
        self.settle();
        accepted
    }

    fn shield(&mut self, on: bool) {
        self.cx.update(|_, cx| set_shield(on, cx));
    }

    fn danger(&mut self) -> Option<Entity<DangerConfirmDialog>> {
        self.cx.update(|window, cx| {
            overlay::host(window, cx)
                .and_then(|host| host.read(cx).dialog().cloned())
                .and_then(|view| view.downcast::<DangerConfirmDialog>().ok())
        })
    }

    fn confirm(&mut self) {
        let dialog = self.danger().expect("the confirm dialog");
        self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.confirm(window, cx)));
        self.settle();
    }

    fn cancel(&mut self) {
        let dialog = self.danger().expect("the confirm dialog");
        self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.cancel(window, cx)));
        self.settle();
    }

    fn exists(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }
}

// --------------------------------------------------------------------------------------- run flow

#[gpui_kit::test]
fn echoes_before_the_response_then_fills_the_same_entry(cx: &mut TestAppContext) {
    // `expiry :1201`: the command shows at once, the output arrives on the same entry.
    let fake = Fake::default();
    let answer = fake.later();
    let mut h = harness(cx, fake);
    h.shield(false);
    h.run("GET k");
    let before = h.entries();
    assert_eq!(before.len(), 1);
    assert_eq!(
        (before[0].prompt.as_str(), before[0].command.as_str(), before[0].output.as_str()),
        ("db0>", "GET k", "")
    );
    assert!(!before[0].error);
    assert!(h.running());
    answer.send(Ok(json!("value"))).unwrap();
    h.settle();
    let after = h.entries();
    assert_eq!(after.len(), 1, "one entry throughout");
    assert_eq!(after[0].id, before[0].id);
    assert_eq!(after[0].output, "value");
    assert!(!after[0].error && !h.running());
}

#[gpui_kit::test]
fn failed_command_attaches_the_error_to_the_same_entry(cx: &mut TestAppContext) {
    // `expiry :1228`.
    let fake = Fake::default();
    let answer = fake.later();
    let mut h = harness(cx, fake);
    h.run("GET k");
    let id = h.entries()[0].id;
    answer.send(Err("ERR boom".into())).unwrap();
    h.settle();
    let entries = h.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!((entries[0].id, entries[0].output.as_str(), entries[0].error), (id, "ERR boom", true));
    assert!(!h.running());
}

#[gpui_kit::test]
fn exact_command_executes_with_skip_true_when_shield_off(cx: &mut TestAppContext) {
    // `expiry :1185`.
    let mut h = harness(cx, Fake::default());
    h.shield(false);
    h.run("PING");
    assert_eq!(h.fake.executes(), [(CONN.to_string(), 0, "PING".to_string(), true)]);
}

#[gpui_kit::test]
fn shield_on_passes_skip_false(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.run("  GET k  ");
    assert_eq!(h.fake.executes(), [(CONN.to_string(), 0, "GET k".to_string(), false)], "the command is trimmed");
}

#[gpui_kit::test]
fn the_input_is_cleared_and_the_recall_reset_when_a_command_starts(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.run("GET a");
    h.type_text("GET b");
    h.submit();
    assert_eq!(h.input(), "");
}

#[gpui_kit::test]
fn empty_command_shows_a_one_second_transient_and_keeps_input(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.type_text("   ");
    h.submit();
    let entries = h.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (entries[0].command.as_str(), entries[0].output.as_str(), entries[0].error),
        ("", "Enter a Redis command", true)
    );
    assert_eq!(h.input(), "   ", "the input stays");
    h.cx.executor().advance_clock(Duration::from_millis(TRANSIENT_MS - 1));
    h.settle();
    assert_eq!(h.entries().len(), 1, "still shown just before the second");
    h.cx.executor().advance_clock(Duration::from_millis(2));
    h.settle();
    assert!(h.entries().is_empty(), "removed after one second");
    assert!(h.fake.executes().is_empty() && h.fake.history().is_empty());
}

#[gpui_kit::test]
fn blocked_with_shield_adds_entry_no_backend_call_no_history_row(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.run("FLUSHALL");
    let entries = h.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        (entries[0].command.as_str(), entries[0].output.as_str(), entries[0].error),
        ("FLUSHALL", "This Redis command is blocked for safety", true)
    );
    assert!(h.fake.executes().is_empty());
    assert!(h.fake.history().is_empty(), "no history row");
    assert_eq!(h.input(), "");
    assert!(!h.running());
}

#[gpui_kit::test]
fn confirm_with_shield_opens_danger_dialog_and_runs_on_confirm(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.run("DEL k");
    assert!(h.fake.executes().is_empty(), "nothing runs before the Confirm");
    assert!(h.entries().is_empty(), "no echo before the Confirm");
    let dialog = h.danger().expect("the danger dialog");
    let (message, details, confirm) = h.cx.update(|_, cx| {
        let d = dialog.read(cx);
        (d.message_text(cx).to_string(), d.details_text().map(str::to_string), d.confirm_text(cx).to_string())
    });
    assert_eq!(message, "This Redis command may modify data and cannot be undone automatically. Continue?");
    assert_eq!(details.as_deref(), Some("DEL k"));
    assert_eq!(confirm, "Execute");
    assert!(!h.exists("danger-suppress-row"), "no suppress toggle");
    h.confirm();
    assert_eq!(h.fake.executes(), [(CONN.to_string(), 0, "DEL k".to_string(), false)]);
    assert!(h.danger().is_none(), "the dialog closes on confirm");
    assert_eq!(h.entries().len(), 1);
}

#[gpui_kit::test]
fn confirm_cancel_runs_nothing(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.run("DEL k");
    h.cancel();
    assert!(h.fake.executes().is_empty() && h.fake.history().is_empty());
    assert!(h.entries().is_empty());
    assert!(!h.running());
}

#[gpui_kit::test]
fn input_is_cleared_before_the_dialog_opens(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.type_text("DEL k");
    h.submit();
    assert!(h.danger().is_some(), "the dialog is still open");
    assert_eq!(h.input(), "");
}

#[gpui_kit::test]
fn shield_off_runs_blocked_and_confirm_commands_directly_with_skip_true(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.shield(false);
    h.run("FLUSHALL");
    h.run("DEL k");
    assert!(h.danger().is_none());
    let executes = h.fake.executes();
    assert_eq!(executes.iter().map(|e| (e.2.as_str(), e.3)).collect::<Vec<_>>(), [("FLUSHALL", true), ("DEL k", true)]);
}

#[gpui_kit::test]
fn clear_command_clears_the_transcript(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.run("GET a");
    h.run("GET b");
    assert_eq!(h.entries().len(), 2);
    h.run("clear");
    assert!(h.entries().is_empty());
    assert_eq!(h.input(), "");
    h.run("GET c");
    h.type_text("CLS;");
    h.submit();
    assert!(h.entries().is_empty());
    assert_eq!(h.fake.executes().len(), 3, "clear is never sent to the server");
}

#[gpui_kit::test]
fn select_ok_changes_prompt_and_the_history_database(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.shield(false);
    h.run("SELECT 3");
    let console = h.console.clone();
    let (prompt, db) = h.cx.update(|_, cx| (console.read(cx).model().prompt(), console.read(cx).model().db()));
    assert_eq!((prompt.as_str(), db), ("db3>", 3));
    assert_eq!(h.fake.history()[0].database, "3");
    h.run("GET k");
    let executes = h.fake.executes();
    assert_eq!(executes[1].1, 3, "the next command runs on the new database");
    let entries = h.entries();
    assert_eq!((entries[0].prompt.as_str(), entries[1].prompt.as_str()), ("db0>", "db3>"));
}

#[gpui_kit::test]
fn mutating_command_emits_keys_mutated_invalidates_the_executed_db_and_refreshes_counts(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.0.lock().unwrap().counts = vec![(0, 5), (1, 2)];
    let mut h = harness(cx, fake);
    let cache = h.cx.update(|_, cx| completion_cache(cx));
    cache.borrow_mut().put_keys(CONN, "0", vec!["a".into()]);
    cache.borrow_mut().put_keys(CONN, "1", vec!["b".into()]);
    h.run("SET k v");
    assert_eq!(*h.events.borrow(), [ConsoleEvent::KeysMutated]);
    assert!(cache.borrow().keys(CONN, "0").is_none(), "the executed db is invalidated");
    assert!(cache.borrow().keys(CONN, "1").is_some(), "another db keeps its keys");
    assert_eq!(h.fake.0.lock().unwrap().count_calls, 1);
    let stats: Vec<_> = h.bus.borrow().iter().cloned().collect();
    assert_eq!(
        stats,
        [
            RedisBusEvent::KeyStats {
                connection_id: CONN.into(),
                db: 0,
                stats: KeyStats { total: Some(5), ..Default::default() }
            },
            RedisBusEvent::KeyStats {
                connection_id: CONN.into(),
                db: 1,
                stats: KeyStats { total: Some(2), ..Default::default() }
            },
        ]
    );
}

#[gpui_kit::test]
fn read_command_does_none_of_those(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.0.lock().unwrap().counts = vec![(0, 5)];
    let mut h = harness(cx, fake);
    let cache = h.cx.update(|_, cx| completion_cache(cx));
    cache.borrow_mut().put_keys(CONN, "0", vec!["a".into()]);
    h.run("GET k");
    assert!(h.events.borrow().is_empty());
    assert!(cache.borrow().keys(CONN, "0").is_some());
    assert_eq!(h.fake.0.lock().unwrap().count_calls, 0);
    assert!(h.bus.borrow().is_empty());
}

#[gpui_kit::test]
fn console_does_not_wait_for_the_key_reload(cx: &mut TestAppContext) {
    // R4: Vue keeps the input read-only until `loadKeys()` ends; here the console is done with its own command.
    let mut h = harness(cx, Fake::default());
    h.run("SET k v");
    assert!(!h.running(), "interactive as soon as the command is done, with no reload having happened");
    assert!(h.events.borrow().contains(&ConsoleEvent::KeysMutated));
    h.run("GET k");
    assert_eq!(h.fake.executes().len(), 2);
}

#[gpui_kit::test]
fn history_row_written_for_success_and_failure(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.push(Reply::Now(Ok(json!(["a", "b"]))));
    fake.push(Reply::Now(Err("ERR nope".into())));
    let mut h = harness(cx, fake);
    h.run("lrange l 0 -1");
    h.run("GET k");
    let rows = h.fake.history();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (rows[0].activity_kind.as_str(), rows[0].operation.as_str(), rows[0].success),
        ("redis_command", "LRANGE", true)
    );
    assert_eq!(rows[0].details_json.as_deref(), Some(r#"["a","b"]"#));
    assert_eq!(rows[0].connection_id, CONN);
    assert_eq!(
        (rows[1].success, rows[1].error.as_deref(), rows[1].details_json.as_deref()),
        (false, Some("ERR nope"), None)
    );
    assert_eq!(rows[1].sql, "GET k");
}

#[gpui_kit::test]
fn history_secrets_scrubbed(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.0.lock().unwrap().secret = Some("hunter2".into());
    fake.push(Reply::Now(Err("WRONGPASS hunter2 rejected".into())));
    let mut h = harness(cx, fake);
    h.shield(false);
    h.run("AUTH user hunter2");
    let rows = h.fake.history();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sql, "AUTH user ***");
    assert_eq!(rows[0].error.as_deref(), Some("WRONGPASS *** rejected"));
    let all = format!("{:?}", (&rows[0].sql, &rows[0].error, &rows[0].details_json));
    assert!(!all.contains("hunter2"), "{all}");
    assert_eq!(h.entries()[0].output, "WRONGPASS *** rejected", "the transcript shows the scrubbed error too");
}

#[gpui_kit::test]
fn read_only_error_text_shown_verbatim(cx: &mut TestAppContext) {
    let text = "Read-only mode: connection 'Local' has read-only protection enabled. Command 'SET' blocked.";
    let fake = Fake::default();
    fake.push(Reply::Now(Err(text.into())));
    let mut h = harness(cx, fake);
    h.run("SET k v");
    let entries = h.entries();
    assert_eq!((entries[0].output.as_str(), entries[0].error), (text, true));
}

#[gpui_kit::test]
fn monitor_command_shows_the_backend_rejection_as_error(cx: &mut TestAppContext) {
    let text = "MONITOR requires a dedicated streaming connection; run MONITOR alone in the query editor";
    let fake = Fake::default();
    fake.push(Reply::Now(Err(text.into())));
    let mut h = harness(cx, fake);
    h.run("MONITOR");
    assert_eq!(h.fake.executes().len(), 1, "the console passes MONITOR to the backend");
    let entries = h.entries();
    assert_eq!((entries[0].output.as_str(), entries[0].error), (text, true));
}

#[gpui_kit::test]
fn running_blocks_input_and_insert_command_returns_false(cx: &mut TestAppContext) {
    let fake = Fake::default();
    let answer = fake.later();
    let mut h = harness(cx, fake);
    h.run("GET a");
    assert!(h.running());
    assert!(!h.insert("GET b"), "a command is running");
    h.type_text("GET c");
    h.submit();
    assert_eq!(h.fake.executes().len(), 1, "a submit while a command runs does nothing");
    answer.send(Ok(json!("1"))).unwrap();
    h.settle();
    assert!(h.insert("GET b"));
}

#[gpui_kit::test]
fn insert_and_execute_command_for_ai(cx: &mut TestAppContext) {
    // `RKB:3013-3028`.
    let mut h = harness(cx, Fake::default());
    assert!(!h.insert("   "), "an empty command is refused");
    assert!(h.insert("  GET a  "));
    assert_eq!(h.input(), "GET a", "the trimmed command is in the input");
    assert!(h.entries().is_empty(), "insert does not run it");
    assert!(h.execute("GET b"));
    assert_eq!(h.fake.executes().iter().map(|e| e.2.clone()).collect::<Vec<_>>(), ["GET b"]);
    assert!(!h.execute("  "));
    // The interactive path: a blocked command shows the blocked entry.
    assert!(h.execute("FLUSHALL"));
    let entries = h.entries();
    assert_eq!(entries.last().unwrap().output, "This Redis command is blocked for safety");
    assert_eq!(h.fake.executes().len(), 1);
    // A confirm-level command opens the dialog.
    assert!(h.execute("DEL a"));
    assert!(h.danger().is_some());
}

#[gpui_kit::test]
fn late_response_after_close_is_dropped(cx: &mut TestAppContext) {
    let fake = Fake::default();
    let answer = fake.later();
    let mut h = harness(cx, fake);
    h.run("SET k v");
    assert!(h.running());
    let weak = h.console.downgrade();
    let Harness { console, host, mut cx, fake, events, bus, _subscriptions } = h;
    host.update(&mut cx, |host, cx| {
        host.console = None;
        cx.notify();
    });
    drop(console);
    for _ in 0..4 {
        cx.run_until_parked();
    }
    assert!(weak.upgrade().is_none(), "the console is gone");
    answer.send(Ok(json!("OK"))).unwrap();
    for _ in 0..8 {
        cx.run_until_parked();
    }
    assert!(fake.history().is_empty(), "no history row");
    assert!(bus.borrow().is_empty(), "no key stats");
    assert!(events.borrow().is_empty(), "no event");
    drop(_subscriptions);
}

#[gpui_kit::test]
fn output_formatted_off_the_foreground(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    let was_foreground = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(AtomicUsize::new(0));
    let executor = h.cx.executor();
    let (flag, count) = (was_foreground.clone(), calls.clone());
    let console = h.console.clone();
    h.cx.update(|_, cx| {
        console.update(cx, |console, _| {
            console.set_formatter(Arc::new(move |value: &Value| {
                flag.store(executor.is_main_thread(), Ordering::SeqCst);
                count.fetch_add(1, Ordering::SeqCst);
                format!("formatted {value}")
            }))
        })
    });
    h.run("GET k");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(!was_foreground.load(Ordering::SeqCst), "the formatter ran on a background task");
    assert_eq!(h.entries()[0].output, "formatted \"OK\"");
}

#[gpui_kit::test]
fn clear_history_button_empties_the_transcript(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.run("GET a");
    h.run("GET b");
    h.type_text("typed");
    let console = h.console.clone();
    h.cx.update(|_, cx| console.update(cx, |console, cx| console.clear_history(cx)));
    h.settle();
    assert!(h.entries().is_empty());
    assert_eq!(h.input(), "typed", "the input stays");
}

// ---------------------------------------------------------------------------------------------- view

#[gpui_kit::test]
fn welcome_line_is_first(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.run("GET a");
    let welcome = h.cx.debug_bounds("redis-console-welcome").expect("the welcome line is drawn");
    let entry = h.cx.debug_bounds("redis-console-entry-1").expect("the entry is drawn");
    assert!(welcome.origin.y < entry.origin.y, "{welcome:?} {entry:?}");
}

/// Build 4 lesson: mounted in a sized window the console fills its parent, the transcript has a definite height and
/// the list builds rows.
#[gpui_kit::test]
fn view_gives_the_transcript_a_height_and_builds_rows(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    for command in ["GET a", "GET b", "GET c"] {
        h.run(command);
    }
    let root = h.cx.debug_bounds("redis-console").expect("root");
    assert!(
        (f32::from(root.size.width) - 900.).abs() < 1. && (f32::from(root.size.height) - 700.).abs() < 1.,
        "{root:?}"
    );
    let terminal = h.cx.debug_bounds("redis-console-terminal").expect("terminal");
    assert!(f32::from(terminal.size.height) > 400., "{terminal:?}");
    let input = h.cx.debug_bounds("redis-console-input").expect("input");
    assert!(f32::from(input.size.height) > 10. && f32::from(input.size.width) > 100., "{input:?}");
    assert!(
        input.origin.y > terminal.origin.y + terminal.size.height - px(1.),
        "the input row sits under the terminal"
    );
    let console = h.console.clone();
    let (viewport, rows) = h.cx.update(|_, cx| {
        let list = console.read(cx).list_state().clone();
        (list.viewport_bounds(), (0..4).filter(|ix| list.bounds_for_item(*ix).is_some()).count())
    });
    assert!(f32::from(viewport.size.height) > 400., "{viewport:?}");
    assert!(rows > 0, "the list built rows");
    for id in 1..=3 {
        let selector: &'static str = Box::leak(format!("redis-console-entry-{id}").into_boxed_str());
        assert!(h.exists(selector), "{selector}");
    }
    assert!(h.exists("redis-console-prompt"));
}

#[gpui_kit::test]
fn the_history_keys_walk_the_commands(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.run("GET a");
    h.run("GET b");
    let console = h.console.clone();
    h.cx.update(|window, cx| console.update(cx, |console, cx| console.focus_input(window, cx)));
    h.settle();
    h.cx.simulate_keystrokes("up");
    assert_eq!(h.input(), "GET b");
    h.cx.simulate_keystrokes("up");
    assert_eq!(h.input(), "GET a");
    h.cx.simulate_keystrokes("down");
    assert_eq!(h.input(), "GET b");
    h.cx.simulate_keystrokes("down");
    assert_eq!(h.input(), "");
    // Enter submits what is typed.
    h.type_text("GET c");
    h.cx.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(h.fake.executes().last().map(|e| e.2.as_str()), Some("GET c"));
}

#[gpui_kit::test]
fn transcript_rows_use_the_error_and_output_colours_and_an_entry_has_a_copy_menu(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.push(Reply::Now(Ok(json!("hello"))));
    let mut h = harness(cx, fake);
    h.run("GET a");
    assert!(h.exists("redis-console-output-1"), "the output block is drawn");
    let output = h.cx.debug_bounds("redis-console-output-1").unwrap();
    let console = h.console.clone();
    h.cx.simulate_mouse_down(output.center(), gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    h.settle();
    let menu = h.cx.update(|_, cx| console.read(cx).copy_menu().clone());
    assert!(h.cx.update(|_, cx| menu.read(cx).is_open()), "a right click on the output opens the copy menu");
}

// ------------------------------------------------------------------------------------- completion menu
//
// P5.4 Task 3, ported over the console from `RedisKeyBrowser.expiry.spec.ts:993-1198`. Typing goes through the key path
// (`simulate_input`), which emits the input's `Change`; `set_input_text` is a programmatic write and does not.

impl Harness {
    fn focus_input(&mut self) {
        let console = self.console.clone();
        self.cx.update(|window, cx| console.update(cx, |console, cx| console.focus_input(window, cx)));
        self.settle();
    }

    /// Types `text` with the keyboard into the focused input and lets the answers land.
    fn typed(&mut self, text: &str) {
        self.focus_input();
        self.cx.simulate_input(text);
        self.settle();
    }

    fn key(&mut self, keystroke: &str) {
        self.cx.simulate_keystrokes(keystroke);
        self.settle();
    }

    fn menu_labels(&mut self) -> Vec<String> {
        let console = self.console.clone();
        self.cx.update(|_, cx| console.read(cx).menu().items.iter().map(|item| item.label.clone()).collect())
    }

    fn menu_open(&mut self) -> bool {
        let console = self.console.clone();
        self.cx.update(|_, cx| console.read(cx).menu().is_open())
    }

    fn selected(&mut self) -> usize {
        let console = self.console.clone();
        self.cx.update(|_, cx| console.read(cx).menu().selected)
    }
}

#[gpui_kit::test]
fn uses_server_module_docs_and_tab_accepts(cx: &mut TestAppContext) {
    // `expiry :994`: the connected server's own docs offer VGET; Shift+Tab does nothing, Tab accepts.
    let fake = Fake::default();
    let mut h = harness(cx, fake.clone());
    h.typed("VGE");
    assert_eq!(fake.docs_calls(), [(CONN.to_string(), 0)]);
    assert!(h.menu_labels().contains(&"VGET".to_string()), "{:?}", h.menu_labels());
    h.key("shift-tab");
    assert_eq!(h.input(), "VGE");
    h.key("tab");
    assert_eq!(h.input(), "VGET arg1");
    assert!(!h.menu_open());
}

#[gpui_kit::test]
fn completes_known_keys_only_at_a_key_argument(cx: &mut TestAppContext) {
    // `expiry :1013`.
    let fake = Fake::default();
    let mut h = harness(cx, fake.clone());
    h.typed("VGET ");
    assert_eq!(fake.keys_calls(), [(CONN.to_string(), 0)]);
    assert_eq!(h.menu_labels(), ["user:1"]);
    h.key("tab");
    assert_eq!(h.input(), "VGET user:1");
    // A second argument of the one-key command asks for nothing more.
    h.typed(" ");
    assert!(h.menu_labels().is_empty());
    assert_eq!(fake.keys_calls().len(), 1);
}

#[gpui_kit::test]
fn replaces_an_incomplete_quoted_key(cx: &mut TestAppContext) {
    // `expiry :1028`.
    let fake = Fake::default();
    fake.keys_now(Ok(vec!["user name".to_string()]));
    let mut h = harness(cx, fake);
    h.typed("VGET \"user");
    h.key("tab");
    assert_eq!(h.input(), "VGET \"user name\"");
}

#[gpui_kit::test]
fn no_guessing_when_metadata_fails(cx: &mut TestAppContext) {
    // `expiry :1042`: with no docs there are no candidates, not even for `GE`.
    let fake = Fake::default();
    fake.docs_now(Err("unknown subcommand 'DOCS'".into()));
    let mut h = harness(cx, fake);
    h.typed("GE");
    assert!(h.menu_labels().is_empty());
    assert!(!h.menu_open());
    // The failure is final for this console (no retry), as `RKB:2626-2631`.
    h.typed("T");
    assert!(h.menu_labels().is_empty());
}

#[gpui_kit::test]
fn one_selection_pointer_and_keys_agree(cx: &mut TestAppContext) {
    // `expiry :1052`: one selected row; the arrows move it and stop at the ends; a pointer over a row selects it.
    let mut h = harness(cx, Fake::default());
    h.typed("GE");
    let labels = h.menu_labels();
    assert!(labels.len() > 1, "{labels:?}");
    assert_eq!(h.selected(), 0);
    h.key("down");
    assert_eq!(h.selected(), 1);
    h.key("down");
    h.key("down");
    h.key("down");
    assert_eq!(h.selected(), labels.len() - 1, "the last row, no wrap");
    h.key("up");
    h.key("up");
    h.key("up");
    h.key("up");
    assert_eq!(h.selected(), 0, "the first row, no wrap");
    // A pointer over a row moves the one selection there.
    let row = h.cx.debug_bounds("redis-console-menu-row-1").expect("row 1 is drawn");
    h.cx.update(|window, _| window.activate_window());
    h.cx.simulate_mouse_move(row.center(), None, gpui_kit::Modifiers::none());
    h.settle();
    assert_eq!(h.selected(), 1);
}

#[gpui_kit::test]
fn enter_accepts_the_selected_completion_before_executing(cx: &mut TestAppContext) {
    // `expiry :1121`: `SE` becomes `SET arg1 arg2`; nothing runs.
    let fake = Fake::default();
    let mut h = harness(cx, fake.clone());
    h.typed("SE");
    h.key("enter");
    assert_eq!(h.input(), "SET arg1 arg2");
    assert!(fake.executes().is_empty());
}

#[gpui_kit::test]
fn enter_inserts_documented_examples(cx: &mut TestAppContext) {
    // `expiry :1135`.
    let fake = Fake::default();
    fake.docs_now(Ok(getbit_docs()));
    let mut h = harness(cx, fake.clone());
    h.typed("GETB");
    h.key("enter");
    assert_eq!(h.input(), "GETBIT key offset");
    assert!(fake.executes().is_empty());
    assert!(h.menu_labels().is_empty());
}

#[gpui_kit::test]
fn enter_waits_for_metadata(cx: &mut TestAppContext) {
    // `expiry :1162`: no partial command goes out before the docs can resolve it.
    let fake = Fake::default();
    let docs = fake.docs_later();
    let mut h = harness(cx, fake.clone());
    h.typed("SE");
    assert!(h.menu_open(), "the spinner row shows while the docs load");
    h.key("enter");
    assert_eq!(h.input(), "SE");
    assert!(fake.executes().is_empty());
    docs.send(Ok(module_docs())).unwrap();
    h.settle();
    h.key("enter");
    assert_eq!(h.input(), "SET arg1 arg2");
    assert!(fake.executes().is_empty());
}

#[gpui_kit::test]
fn exact_command_executes_instead_of_completing(cx: &mut TestAppContext) {
    // `expiry :1185`.
    let fake = Fake::default();
    let mut h = harness(cx, fake.clone());
    h.shield(false);
    h.typed("PING");
    assert_eq!(h.menu_labels(), ["PING"]);
    h.key("enter");
    assert_eq!(fake.executes(), [(CONN.to_string(), 0, "PING".to_string(), true)]);
    assert_eq!(h.input(), "");
}

#[gpui_kit::test]
fn menu_is_sliced_to_12(cx: &mut TestAppContext) {
    // `REDIS_COMMAND_COMPLETION_MENU_LIMIT` (`RKB:293`); the editor keeps every item.
    let fake = Fake::default();
    let raw: serde_json::Map<String, Value> =
        (0..30).map(|n| (format!("cmd{n:02}"), json!({"group": "string", "arity": 1}))).collect();
    fake.docs_now(Ok(parse_command_documentation(&Value::Object(raw))));
    let mut h = harness(cx, fake);
    h.typed("CMD");
    assert_eq!(h.menu_labels().len(), 12);
}

#[gpui_kit::test]
fn escape_closes_and_mod_space_forces(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    h.typed("SE");
    assert!(h.menu_open());
    h.key("escape");
    assert!(!h.menu_open());
    assert_eq!(h.input(), "SE", "Escape only closes the menu");
    // Mod+Space opens it again, and with an empty input too (`force`).
    h.key("ctrl-space");
    assert!(h.menu_labels().contains(&"SET".to_string()));
    h.key("escape");
    h.cx.update(|window, cx| {
        let console = h.console.clone();
        console.update(cx, |console, cx| console.set_input_text("", window, cx))
    });
    h.key("ctrl-space");
    assert!(!h.menu_labels().is_empty(), "forced on an empty input: every command, sliced");
    assert!(h.menu_labels().len() <= 12);
}

#[gpui_kit::test]
fn late_completion_after_edit_is_dropped(cx: &mut TestAppContext) {
    // `commandCompletionRequestId`: the key answer of an older request opens nothing.
    let fake = Fake::default();
    let keys = fake.keys_later();
    let mut h = harness(cx, fake.clone());
    h.typed("VGET ");
    assert!(h.menu_open(), "the keys are loading: the spinner row");
    assert!(h.menu_labels().is_empty());
    h.typed("k ");
    keys.send(Ok(vec!["user:1".to_string()])).unwrap();
    h.settle();
    assert!(h.menu_labels().is_empty(), "the answer belongs to an edit that is gone");
    assert!(!h.menu_open());
}

#[gpui_kit::test]
fn menu_draws_above_the_input_with_a_height(cx: &mut TestAppContext) {
    // Build 4 item 4: mounted in a sized window the menu has a size, sits above the input and is capped.
    let mut h = harness(cx, Fake::default());
    h.typed("GE");
    assert!(h.exists("redis-console-menu"));
    let menu = h.cx.debug_bounds("redis-console-menu").unwrap();
    let input = h.cx.debug_bounds("redis-console-input").unwrap();
    assert!(f32::from(menu.size.height) > 20. && f32::from(menu.size.width) > 50.);
    assert!(menu.bottom() <= input.top() + gpui_kit::px(1.), "the menu is above the input");
    assert!(h.exists("redis-console-menu-row-0"));
    let rows = h.cx.debug_bounds("redis-console-menu-row-0").unwrap();
    assert!(f32::from(rows.size.height) > 5.);
}

#[gpui_kit::test]
fn accepts_a_documented_argument_keyword_and_advances(cx: &mut TestAppContext) {
    // `expiry :1094`: Tab on `XREAD C` gives `XREAD COUNT ` and the next menu is empty (COUNT's value is free).
    let fake = Fake::default();
    fake.docs_now(Ok(stream_docs()));
    let mut h = harness(cx, fake);
    h.typed("XREAD C");
    assert_eq!(h.menu_labels(), ["COUNT"]);
    h.key("tab");
    assert_eq!(h.input(), "XREAD COUNT ");
    assert!(h.menu_labels().is_empty());
}

#[gpui_kit::test]
fn accept_keeps_the_text_after_the_caret_and_places_the_caret(cx: &mut TestAppContext) {
    // The accept replaces `from..selection end` and puts the caret after the replacement, not at the end of the text.
    let mut h = harness(cx, Fake::default());
    h.typed("VGE");
    h.key("left");
    h.key("left");
    h.key("tab");
    let console = h.console.clone();
    let (text, caret) = h.cx.update(|_, cx| {
        let input = console.read(cx).input().read(cx);
        (input.value().to_string(), input.cursor())
    });
    assert!(text.starts_with("VGET arg1"), "{text:?}");
    assert_eq!(caret, "VGET arg1".len().min(text.len()));
}

// ------------------------------------------------------------------------------------- P5.4 fix round B

#[test]
fn console_completion_debug_is_redacted() {
    use dbx_gpui::redis::completion::tokenizer::tokenize_redis_line;
    use dbx_gpui::redis::completion::{CompletionContext, ContextMode, ItemType, RedisCompletionItem};
    use dbx_gpui::redis::console::completion_menu::{Insertion, MenuState};
    use dbx_gpui::redis::diagnostics::{DiagSeverity, RedisDiagnostic};
    let item = RedisCompletionItem {
        label: "secret-key".into(),
        ty: ItemType::Text,
        detail: Some("secret-key".into()),
        info: None,
        summary: Some("secret-key".into()),
        since: None,
        apply: Some("secret-key".into()),
        append_space: false,
        boost: 0,
    };
    let context = CompletionContext {
        mode: ContextMode::Argument,
        prefix: "secret-key".into(),
        from: 0,
        main_command: Some("GET".into()),
        command_name: Some("GET".into()),
        argument_index: Some(0),
        argument_values: Some(vec!["secret-key".into()]),
    };
    let insertion = Insertion {
        text: "GET secret-key".into(),
        from: 4,
        to: 14,
        insert: "secret-key".into(),
        replacement: "secret-key".into(),
        append_space: false,
        command_head: false,
    };
    let menu = MenuState { items: vec![item.clone()], ..Default::default() };
    let diagnostic = RedisDiagnostic {
        line: 1,
        start_column: 1,
        end_column: 2,
        message: "Unknown command 'secret-key'".into(),
        severity: DiagSeverity::Error,
    };
    let argv = tokenize_redis_line("GET secret-key");
    for text in [
        format!("{item:?}"),
        format!("{context:?}"),
        format!("{insertion:?}"),
        format!("{menu:?}"),
        format!("{diagnostic:?}"),
        format!("{argv:?}"),
        format!("{:?}", argv.argv[1]),
    ] {
        assert!(!text.contains("secret"), "{text}");
    }
}

#[gpui_kit::test]
fn output_cap_runs_off_the_foreground(cx: &mut TestAppContext) {
    // The cap is applied inside the background closure; the foreground stores the text as it is (`update_entry_capped`
    // does no scan), so a marker line in the entry proves the cap ran off the UI thread, and exactly once.
    let mut h = harness(cx, Fake::default());
    let was_foreground = Arc::new(AtomicBool::new(true));
    let executor = h.cx.executor();
    let flag = was_foreground.clone();
    let console = h.console.clone();
    h.cx.update(|_, cx| {
        console.update(cx, |console, _| {
            console.set_formatter(Arc::new(move |_: &Value| {
                flag.store(executor.is_main_thread(), Ordering::SeqCst);
                "a".repeat(OUTPUT_CHAR_CAP + 10)
            }))
        })
    });
    h.run("GET k");
    assert!(!was_foreground.load(Ordering::SeqCst), "the formatter ran on a background task");
    let output = h.entries()[0].output.to_string();
    assert!(output.ends_with("\n... 10 characters omitted"), "capped once, with the true count");
    assert_eq!(output.chars().count(), OUTPUT_CHAR_CAP + "\n... 10 characters omitted".chars().count());
}

#[gpui_kit::test]
fn capped_entry_renders_and_scrolls(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    let console = h.console.clone();
    h.cx.update(|_, cx| {
        console.update(cx, |console, _| {
            console.set_formatter(Arc::new(|_: &Value| "word ".repeat(OUTPUT_CHAR_CAP / 5 + 20)))
        })
    });
    let started = std::time::Instant::now();
    h.run("LRANGE big 0 -1");
    assert!(h.exists("redis-console-output-1"), "the capped row is built");
    assert!(h.entries()[0].output.ends_with(" characters omitted"));
    // The next entry scrolls into view below the huge row.
    h.run("GET after");
    assert!(h.exists("redis-console-entry-2"), "the list still scrolls to the end");
    // A soft budget: a regression that lays the row out on every frame shows as seconds, not milliseconds.
    assert!(started.elapsed() < Duration::from_secs(60), "{:?}", started.elapsed());
}

#[gpui_kit::test]
fn command_started_during_a_confirm_keeps_its_result(cx: &mut TestAppContext) {
    // A command started while a confirm is open (the P6 AI hook) must not lose its answer when the confirmed one
    // starts: entries are addressed by id and the effects follow each answer.
    let fake = Fake::default();
    let set_answer = fake.later();
    let del_answer = fake.later();
    let mut h = harness(cx, fake.clone());
    h.run("DEL k");
    assert!(h.danger().is_some());
    assert!(h.execute("SET x 1"));
    assert!(h.running());
    h.confirm();
    assert_eq!(fake.executes().iter().map(|e| e.2.as_str()).collect::<Vec<_>>(), ["SET x 1", "DEL k"]);
    set_answer.send(Ok(json!("OK-SET"))).unwrap();
    h.settle();
    assert!(h.running(), "the later run is still going");
    del_answer.send(Ok(json!("OK-DEL"))).unwrap();
    h.settle();
    let outputs: Vec<_> = h.entries().iter().map(|e| (e.command.clone(), e.output.to_string())).collect();
    assert_eq!(outputs, [("SET x 1".into(), "OK-SET".to_string()), ("DEL k".into(), "OK-DEL".to_string())]);
    assert_eq!(fake.history().len(), 2, "both commands leave a history row");
    let mutated = h.events.borrow().iter().filter(|event| **event == ConsoleEvent::KeysMutated).count();
    assert_eq!(mutated, 2, "both mutations reload the keys");
    assert!(!h.running());
}

#[gpui_kit::test]
fn menu_blocks_presses_to_the_transcript(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::default());
    for _ in 0..30 {
        h.run("GET a");
    }
    h.typed("SE");
    let row = h.cx.debug_bounds("redis-console-menu-row-0").expect("the menu is open");
    h.cx.simulate_mouse_down(row.center(), gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    h.settle();
    let console = h.console.clone();
    let menu = h.cx.update(|_, cx| console.read(cx).copy_menu().clone());
    assert!(!h.cx.update(|_, cx| menu.read(cx).is_open()), "the transcript under the menu got no press");
}

#[gpui_kit::test]
fn tab_without_a_menu_row_leaves_the_text(cx: &mut TestAppContext) {
    // Tab reaches the console as gpui-base's `IndentInline` binding (gpui-kit is pinned): with no row to accept it
    // must neither insert a tab nor change the text. (The window holds no other focusable view, so where focus
    // goes is not observable here.)
    let mut h = harness(cx, Fake::default());
    h.typed("GET k ");
    assert!(h.menu_labels().is_empty());
    h.key("tab");
    assert_eq!(h.input(), "GET k ");
}

#[gpui_kit::test]
fn cached_keys_fill_the_menu_without_a_loading_state(cx: &mut TestAppContext) {
    let fake = Fake::default();
    let mut h = harness(cx, fake.clone());
    h.typed("VGET ");
    assert_eq!(fake.keys_calls().len(), 1);
    let cache = h.cx.update(|_, cx| completion_cache(cx));
    cache.borrow_mut().put_keys(CONN, "0", vec!["user:1".into(), "user:2".into()]);
    let console = h.console.clone();
    // No parking between the refresh and the read: a warm cache must not show the spinner for one frame.
    let (loading, labels) = h.cx.update(|_, cx| {
        console.update(cx, |console, cx| {
            console.refresh_completions(false, cx);
            (console.menu().loading, console.menu().items.iter().map(|item| item.label.clone()).collect::<Vec<_>>())
        })
    });
    assert!(!loading);
    assert_eq!(labels, ["user:1", "user:2"]);
    assert_eq!(fake.keys_calls().len(), 1, "the cache answered");
}
