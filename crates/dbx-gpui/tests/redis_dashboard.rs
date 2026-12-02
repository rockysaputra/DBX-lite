//! P5.4 Task 6: the Redis Dashboard (Instance Info). The pure helpers replay
//! `fixtures/redis-console-parity.json` (section `dashboard`, scripts/gpui/redis-console-parity.mjs, which
//! compiles `parseInfoText`, `findValue` and the card computeds from `RedisDashboard.vue` itself); the entity
//! runs over a scripted fake backend (no sleeps: answers go through oneshot channels, the timer through the
//! test clock).
//!
//! Vue: `components/redis/RedisDashboard.vue`.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use dbx_app::redis::{RedisCommandResult, RedisNodeEndpoint};
use dbx_core::history::HistoryEntry;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::console_backend::RedisConsoleBackend;
use dbx_gpui::redis::dashboard::info::{
    filter_sections, find_value, parse_info_text, section_title_key, select_info_text, stat_cards, InfoEntry,
    InfoSection, NodeAddr, AUTO_REFRESH_OPTIONS, RESTORABLE_INTERVALS,
};
use dbx_gpui::redis::dashboard::model::{build_items, DashboardEvent, Item, RedisDashboard};
use dbx_gpui::redis::dashboard::state::DashboardUiState;
use dbx_gpui::redis::dashboard::view::empty_text_key;
use dbx_gpui::theme::DbxTheme;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use gpui_kit::{px, size, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/redis-console-parity.json");

fn fixture() -> Value {
    serde_json::from_str::<Value>(FIXTURE).expect("redis-console-parity.json")["dashboard"].clone()
}

fn cases(section: &str) -> Vec<Value> {
    fixture()[section].as_array().unwrap_or_else(|| panic!("dashboard.{section}")).clone()
}

fn sections_json(sections: &[InfoSection]) -> Value {
    Value::Array(
        sections
            .iter()
            .map(|section| {
                json!({
                    "name": section.name,
                    "entries": section.entries.iter().map(|e| json!({ "key": e.key, "value": e.value })).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

fn section(name: &str, entries: &[(&str, &str)]) -> InfoSection {
    InfoSection {
        name: name.into(),
        entries: entries.iter().map(|(key, value)| InfoEntry { key: (*key).into(), value: (*value).into() }).collect(),
    }
}

/// `commandstats` text of the generator's 5,000-line case.
fn cmdstats_text(lines: u64) -> String {
    let body: Vec<String> =
        (0..lines).map(|i| format!("cmdstat_cmd{i}:calls={i},usec={},usec_per_call=3.00", i * 3)).collect();
    format!("# Commandstats\r\n{}\r\n", body.join("\r\n"))
}

// ------------------------------------------------------------------------------------------- pure

#[test]
fn info_cases_replay_fixture() {
    let all = cases("info");
    assert!(all.len() >= 30);
    for case in all {
        let name = case["name"].as_str().unwrap();
        if let Some(big) = case.get("big") {
            let lines = big["lines"].as_u64().unwrap();
            assert_eq!(lines, fixture()["cmdstatsLines"].as_u64().unwrap());
            let sections = parse_info_text(&cmdstats_text(lines));
            let expected = &case["result"][0];
            assert_eq!(sections.len(), 1, "{name}");
            let entries = &sections[0].entries;
            assert_eq!(entries.len() as u64, expected["count"].as_u64().unwrap());
            let first = &expected["first"];
            let last = &expected["last"];
            assert_eq!(
                (entries[0].key.as_str(), entries[0].value.as_str()),
                (first["key"].as_str().unwrap(), first["value"].as_str().unwrap())
            );
            let end = entries.last().unwrap();
            assert_eq!(
                (end.key.as_str(), end.value.as_str()),
                (last["key"].as_str().unwrap(), last["value"].as_str().unwrap())
            );
            continue;
        }
        let text = case["text"].as_str().unwrap();
        assert_eq!(sections_json(&parse_info_text(text)), case["result"], "{name}: {text:?}");
    }
}

#[test]
fn cards_cases_replay_fixture() {
    let all = cases("cards");
    assert!(all.len() >= 40);
    for case in all {
        let text = case["text"].as_str().unwrap();
        let cards = stat_cards(&parse_info_text(text));
        let got = json!({
            "totalMemory": cards.total_memory, "usedMemory": cards.used_memory, "operations": cards.operations,
            "hitRatio": cards.hit_ratio, "keyCount": cards.key_count, "clients": cards.clients,
        });
        assert_eq!(got, case["result"], "{}: {text:?}", case["name"]);
    }
}

#[test]
fn filter_cases_replay_fixture() {
    let all = cases("filter");
    assert!(all.len() >= 20);
    for case in all {
        let sections = parse_info_text(case["text"].as_str().unwrap());
        let query = case["query"].as_str().unwrap();
        assert_eq!(sections_json(&filter_sections(&sections, query)), case["result"], "{}: {query:?}", case["name"]);
    }
}

#[test]
fn select_cases_replay_fixture() {
    let all = cases("select");
    assert!(all.len() >= 12);
    for case in all {
        let name = case["name"].as_str().unwrap();
        let selected = case["selected"].as_str();
        let (text, nodes) = select_info_text(
            &case["value"],
            case["cluster"].as_bool().unwrap(),
            case["haveNodes"].as_bool().unwrap(),
            selected,
        );
        assert_eq!(text, case["result"]["text"].as_str().unwrap(), "{name}");
        let got = nodes.map(|nodes| {
            Value::Array(nodes.iter().map(|node| json!({ "host": node.host, "port": node.port })).collect())
        });
        let expected = (!case["result"]["nodes"].is_null()).then(|| case["result"]["nodes"].clone());
        assert_eq!(got, expected, "{name}");
    }
}

#[test]
fn parse_trims_the_header_and_strips_cr_from_the_value_only() {
    let sections = parse_info_text("# Server \t\r\nkey :v\r\nother:x\r\r\n");
    assert_eq!(sections[0].name, "Server");
    assert_eq!(sections[0].entries[0], InfoEntry { key: "key ".into(), value: "v".into() });
    assert_eq!(sections[0].entries[1].value, "x\r");
    // A header without the space, a line before any header, a line without a colon.
    assert!(parse_info_text("#Server\na:b\n").is_empty());
    assert!(parse_info_text("a:b\n").is_empty());
    assert!(parse_info_text("# S\nno colon\n")[0].entries.is_empty());
}

#[test]
fn cards_fall_back_to_na() {
    let cards = stat_cards(&[]);
    for text in
        [&cards.total_memory, &cards.used_memory, &cards.operations, &cards.hit_ratio, &cards.key_count, &cards.clients]
    {
        assert_eq!(text, "N/A");
    }
    // `||` treats an empty string as missing, `=== undefined` does not.
    let sections = vec![
        section("Memory", &[("total_system_memory_human", ""), ("maxmemory_human", "2G"), ("used_memory_human", "")]),
        section("Stats", &[("total_commands_processed", "")]),
    ];
    let cards = stat_cards(&sections);
    assert_eq!((cards.total_memory.as_str(), cards.used_memory.as_str(), cards.operations.as_str()), ("2G", "N/A", ""));
}

#[test]
fn hit_ratio_uses_js_to_fixed_half_up() {
    let ratio = |hits: &str, misses: &str| {
        stat_cards(&[section("Stats", &[("keyspace_hits", hits), ("keyspace_misses", misses)])]).hit_ratio
    };
    assert_eq!(ratio("1", "7"), "12.50%");
    assert_eq!(ratio("1", "799"), "0.13%");
    assert_eq!(ratio("0", "0"), "N/A");
    assert_eq!(ratio("x", "1"), "N/A");
    assert_eq!(ratio("2", "1"), "66.67%");
}

#[test]
fn operations_and_clients_group_en_us_and_keep_raw_text_when_nan() {
    let cards = stat_cards(&[
        section("Stats", &[("total_commands_processed", "1234567")]),
        section("Clients", &[("connected_clients", "n/a")]),
    ]);
    assert_eq!((cards.operations.as_str(), cards.clients.as_str()), ("1,234,567", "n/a"));
    let big = stat_cards(&[section("Stats", &[("total_commands_processed", "18446744073709551616")])]);
    assert_eq!(big.operations, "18,446,744,073,709,552,000");
    let prefix = stat_cards(&[section("Stats", &[("total_commands_processed", " 12abc")])]);
    assert_eq!(prefix.operations, "12");
}

#[test]
fn key_count_sums_keys_equals() {
    let sections =
        vec![section("Keyspace", &[("db0", "keys=1,expires=0"), ("db1", "keys=22,expires=3"), ("db2", "expires=1")])];
    assert_eq!(stat_cards(&sections).key_count, "23");
    assert_eq!(stat_cards(&[section("Keyspace", &[])]).key_count, "0");
    assert_eq!(stat_cards(&[section("Server", &[])]).key_count, "N/A");
}

#[test]
fn filter_matches_keys_only_trimmed_and_case_insensitive() {
    let sections = vec![section("Server", &[("redis_version", "7"), ("mode", "redis")]), section("Empty", &[])];
    let hit = filter_sections(&sections, "  REDIS_V ");
    assert_eq!(hit.len(), 1);
    assert_eq!(hit[0].entries.len(), 1);
    // The value is not searched; with no query every section stays, empty ones too.
    assert!(filter_sections(&sections, "7").is_empty());
    assert_eq!(filter_sections(&sections, "  ").len(), 2);
}

#[test]
fn cluster_nodes_derive_from_pairs_with_default_port_6379() {
    let value = json!([["10.0.0.1:7000", "# Server\n"], ["10.0.0.2", "x"], ["h:0", "y"], ["h:77x", "z"]]);
    let (_, nodes) = select_info_text(&value, true, false, None);
    let nodes = nodes.unwrap();
    let ports: Vec<u16> = nodes.iter().map(|node| node.port).collect();
    assert_eq!(ports, [7000, 6379, 6379, 77]);
    assert_eq!(nodes[0], NodeAddr { host: "10.0.0.1".into(), port: 7000 });
    // With a list already, nothing is derived.
    assert!(select_info_text(&value, true, true, None).1.is_none());
}

#[test]
fn interval_restore_accepts_only_the_vue_list() {
    for case in cases("restore") {
        let value = case["value"].clone();
        let state = DashboardUiState::from_json(&json!({ "autoRefreshInterval": value }));
        assert_eq!(u64::from(state.auto_refresh_interval), case["result"].as_u64().unwrap(), "{value}");
    }
    let restored =
        |secs: u32| DashboardUiState::from_json(&json!({ "autoRefreshInterval": secs })).auto_refresh_interval;
    assert_eq!((restored(1), restored(15), restored(10), restored(60)), (0, 0, 10, 60));
    assert_eq!(fixture()["autoRefreshOptions"], json!(AUTO_REFRESH_OPTIONS));
    assert_eq!(RESTORABLE_INTERVALS, [0, 5, 10, 30, 60]);
}

#[test]
fn section_titles_cover_the_thirteen_vue_sections() {
    for name in [
        "Server",
        "Clients",
        "Memory",
        "Persistence",
        "Stats",
        "Replication",
        "CPU",
        "Modules",
        "Commandstats",
        "Errorstats",
        "Latencystats",
        "Cluster",
        "Keyspace",
    ] {
        let key = section_title_key(name).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(key, format!("redis.dashboard.sections.{}", name.to_lowercase()));
    }
    assert_eq!(section_title_key("Keysp"), None);
    assert_eq!(empty_text_key(""), "redis.dashboard.noDataAvailable");
    assert_eq!(empty_text_key(" "), "redis.dashboard.noMatchingIndicators");
}

#[test]
fn ui_state_json_roundtrip_and_sanitize() {
    let state = DashboardUiState {
        selected_node_address: Some("10.0.0.2:7001".into()),
        search_query: "mem".into(),
        collapsed_sections: Some(vec!["Server".into(), "Stats".into()]),
        auto_refresh_interval: 30,
    };
    let json = state.to_json();
    assert_eq!(
        json,
        json!({ "selectedNodeAddress": "10.0.0.2:7001", "searchQuery": "mem", "collapsedSections": ["Server", "Stats"], "autoRefreshInterval": 30 })
    );
    assert_eq!(DashboardUiState::from_json(&json), state);
    // An empty list is a saved list (`collapsedSections !== undefined`); a missing one is not.
    let empty = DashboardUiState::from_json(&json!({ "collapsedSections": [] }));
    assert_eq!(empty.collapsed_sections, Some(vec![]));
    assert_eq!(DashboardUiState::from_json(&json!({ "searchQuery": "x" })).collapsed_sections, None);
    // Wrong types are ignored, a non-object is the default.
    let odd =
        DashboardUiState::from_json(&json!({ "searchQuery": 3, "collapsedSections": "x", "autoRefreshInterval": "5" }));
    assert_eq!(odd, DashboardUiState::default());
    assert_eq!(DashboardUiState::from_json(&json!([1])), DashboardUiState::default());
}

#[test]
fn dashboard_state_debug_is_redacted() {
    let state = DashboardUiState {
        selected_node_address: Some("secret-host:7000".into()),
        search_query: "my-secret-query".into(),
        collapsed_sections: Some(vec!["Commandstats".into()]),
        auto_refresh_interval: 5,
    };
    let debug = format!("{state:?}");
    for secret in ["secret-host", "my-secret-query", "Commandstats"] {
        assert!(!debug.contains(secret), "{debug}");
    }
    assert!(debug.contains("search_len"));
}

#[test]
fn list_items_follow_loading_search_and_collapse() {
    let sections = vec![section("Server", &[("a", "1"), ("b", "2")]), section("Stats", &[("c", "3")])];
    let collapsed = vec!["Stats".to_string()];
    assert_eq!(
        build_items(&sections, &collapsed, false, false),
        [
            Item::Cards,
            Item::Search,
            Item::Header { section: 0 },
            Item::Row { section: 0, entry: 0 },
            Item::Row { section: 0, entry: 1 },
            Item::Header { section: 1 }
        ]
    );
    assert_eq!(build_items(&[], &[], true, true), [Item::Cards, Item::Search, Item::Loading]);
    assert_eq!(build_items(&[], &[], false, true), [Item::Cards, Item::Search, Item::Empty]);
    // Loading with data that the search filtered out shows neither text (`v-else-if="!loading"`).
    assert_eq!(build_items(&[], &[], true, false), [Item::Cards, Item::Search]);
}

#[test]
fn completion_and_info_debug_is_redacted() {
    let info = parse_info_text("# Server\r\nsecret:1\r\n");
    let cards = stat_cards(&parse_info_text("# Memory\r\ntotal_system_memory_human:secret-mem\r\n"));
    let node = NodeAddr { host: "secret-host".into(), port: 7000 };
    let rendered =
        [format!("{info:?}"), format!("{:?}", info[0].entries[0]), format!("{cards:?}"), format!("{node:?}")];
    for text in rendered {
        assert!(!text.contains("secret"), "{text}");
    }
}

// ------------------------------------------------------------------------------------ the entity

type Answer = Result<Value, String>;

/// Scripted `RedisConsoleBackend`: INFO answers queue up (a deferred one is a oneshot), and when the queue is
/// empty `default_info` answers at once. Calls are logged in order.
#[derive(Default)]
struct Fake {
    calls: RefCell<Vec<String>>,
    info_args: RefCell<Vec<(String, u32, String, bool)>>,
    queue: RefCell<VecDeque<oneshot::Receiver<Answer>>>,
    default_info: RefCell<Option<Answer>>,
    nodes: RefCell<Option<Result<Vec<RedisNodeEndpoint>, String>>>,
    ensure_error: RefCell<Option<String>>,
    info_count: Cell<usize>,
}

impl Fake {
    fn new(default_info: Option<Answer>) -> Rc<Self> {
        Rc::new(Fake { default_info: RefCell::new(default_info), ..Default::default() })
    }

    fn defer(&self) -> oneshot::Sender<Answer> {
        let (tx, rx) = oneshot::channel();
        self.queue.borrow_mut().push_back(rx);
        tx
    }

    fn infos(&self) -> usize {
        self.info_count.get()
    }

    fn log(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }
}

fn result(value: Value) -> RedisCommandResult {
    serde_json::from_value(json!({ "command": "INFO ALL", "safety": "allowed", "value": value })).expect("result")
}

impl RedisConsoleBackend for Fake {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        self.calls.borrow_mut().push("ensure".into());
        let error = self.ensure_error.borrow().clone();
        Box::pin(async move { error.map_or(Ok(()), Err) })
    }

    fn execute(
        &self,
        id: &str,
        db: u32,
        command: &str,
        skip: bool,
    ) -> BoxFuture<'static, Result<RedisCommandResult, String>> {
        self.calls.borrow_mut().push("info".into());
        self.info_args.borrow_mut().push((id.into(), db, command.into(), skip));
        self.info_count.set(self.info_count.get() + 1);
        let queued = self.queue.borrow_mut().pop_front();
        let default = self.default_info.borrow().clone();
        Box::pin(async move {
            let answer = match queued {
                Some(rx) => rx.await.unwrap_or_else(|_| Err("dropped".into())),
                None => default.unwrap_or_else(|| Err("unscripted INFO".into())),
            };
            answer.map(result)
        })
    }

    fn command_docs(
        &self,
        _: &str,
        _: u32,
    ) -> BoxFuture<'static, Result<Vec<dbx_gpui::redis::docs::CommandDoc>, String>> {
        Box::pin(async { Err("unused".into()) })
    }

    fn scan_completion_keys(&self, _: &str, _: u32) -> BoxFuture<'static, Result<Vec<String>, String>> {
        Box::pin(async { Err("unused".into()) })
    }

    fn cluster_master_nodes(&self, _: &str) -> BoxFuture<'static, Result<Vec<RedisNodeEndpoint>, String>> {
        self.calls.borrow_mut().push("nodes".into());
        let answer = self.nodes.borrow().clone().unwrap_or_else(|| Ok(Vec::new()));
        Box::pin(async move { answer })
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

const INFO: &str = "# Server\r\nredis_version:7.2.4\r\nuptime_in_seconds:100\r\n\r\n# Stats\r\ntotal_commands_processed:1500\r\nkeyspace_hits:3\r\nkeyspace_misses:1\r\n\r\n# Keyspace\r\ndb0:keys=3,expires=0\r\n";

fn info_value() -> Answer {
    Ok(json!(INFO))
}

fn pairs_value() -> Answer {
    Ok(json!([["a.host:7000", "# Server\r\nrole:node-a\r\n"], ["b.host:7001", "# Server\r\nrole:node-b\r\n"],]))
}

fn node(host: &str, port: u16) -> RedisNodeEndpoint {
    RedisNodeEndpoint { host: host.into(), port }
}

struct Harness {
    dashboard: Entity<RedisDashboard>,
    cx: VisualTestContext,
    events: Rc<RefCell<Vec<DashboardEvent>>>,
    _subscription: gpui_kit::Subscription,
}

fn harness(cx: &mut TestAppContext, fake: Rc<Fake>, cluster: bool, restored: DashboardUiState) -> Harness {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    let backend: Rc<dyn RedisConsoleBackend> = fake.clone();
    let window =
        cx.add_window(move |window, cx| RedisDashboard::new("conn".into(), cluster, restored, backend, window, cx));
    let dashboard = window.root(cx).expect("dashboard");
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let subscription = cx.update(|cx| {
        cx.subscribe(&dashboard, move |_, event: &DashboardEvent, _| sink.borrow_mut().push(event.clone()))
    });
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1280.), px(800.)));
    Harness { dashboard, cx, events, _subscription: subscription }
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..6 {
            self.cx.run_until_parked();
        }
    }

    fn act<R>(&mut self, call: impl FnOnce(&mut RedisDashboard, &mut gpui_kit::Context<RedisDashboard>) -> R) -> R {
        let dashboard = self.dashboard.clone();
        let out = self.cx.update(|_, cx| dashboard.update(cx, call));
        self.settle();
        out
    }

    fn show(&mut self) {
        self.act(|d, cx| d.on_activated(cx));
    }

    fn read<R>(&mut self, read: impl FnOnce(&RedisDashboard) -> R) -> R {
        let dashboard = self.dashboard.clone();
        self.cx.update(|_, cx| read(dashboard.read(cx)))
    }

    fn names(&mut self) -> Vec<String> {
        self.read(|d| d.sections().iter().map(|s| s.name.clone()).collect())
    }

    fn clock(&mut self, secs: u64) {
        self.cx.executor().advance_clock(Duration::from_secs(secs));
        self.settle();
    }

    fn events(&self) -> Vec<DashboardEvent> {
        self.events.borrow().clone()
    }
}

#[gpui_kit::test]
fn loads_info_all_on_db0_without_skipping_safety(cx: &mut TestAppContext) {
    let fake = Fake::new(Some(info_value()));
    let mut h = harness(cx, fake.clone(), false, DashboardUiState::default());
    // Idle until the tab is shown.
    h.settle();
    assert_eq!(fake.infos(), 0);
    h.show();
    assert_eq!(fake.info_args.borrow().as_slice(), [("conn".to_string(), 0, "INFO ALL".to_string(), false)]);
    assert_eq!(fake.log(), ["ensure", "info"]);
    assert_eq!(h.names(), ["Server", "Stats", "Keyspace"]);
    assert!(!h.read(|d| d.is_loading()));
    let cards = h.read(|d| d.cards().clone());
    assert_eq!(
        (cards.operations.as_str(), cards.hit_ratio.as_str(), cards.key_count.as_str()),
        ("1,500", "75.00%", "3")
    );
}

#[gpui_kit::test]
fn connect_failure_is_ignored_and_info_still_runs(cx: &mut TestAppContext) {
    let fake = Fake::new(Some(info_value()));
    *fake.ensure_error.borrow_mut() = Some("nope".into());
    let mut h = harness(cx, fake.clone(), false, DashboardUiState::default());
    h.show();
    assert_eq!(fake.log(), ["ensure", "info"]);
    assert!(h.read(|d| d.error().is_none()));
}

#[gpui_kit::test]
fn first_load_collapses_every_section(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(Some(info_value())), false, DashboardUiState::default());
    h.show();
    for name in ["Server", "Stats", "Keyspace"] {
        assert!(h.read(|d| d.is_collapsed(name)), "{name}");
    }
    let items = h.read(|d| d.items().to_vec());
    assert_eq!(items.iter().filter(|item| matches!(item, Item::Row { .. })).count(), 0);
    assert_eq!(items.iter().filter(|item| matches!(item, Item::Header { .. })).count(), 3);
    assert!(h.events().contains(&DashboardEvent::StateChanged));
    // Expanding one adds its rows; a later fetch keeps the choice.
    h.act(|d, cx| d.toggle_section("Server", cx));
    assert_eq!(h.read(|d| d.items().iter().filter(|item| matches!(item, Item::Row { .. })).count()), 2);
    h.act(|d, cx| d.fetch_info(cx));
    assert!(!h.read(|d| d.is_collapsed("Server")));
    assert!(h.read(|d| d.is_collapsed("Stats")));
}

#[gpui_kit::test]
fn restored_collapsed_list_is_kept(cx: &mut TestAppContext) {
    let restored = DashboardUiState { collapsed_sections: Some(vec!["Server".into()]), ..Default::default() };
    let mut h = harness(cx, Fake::new(Some(info_value())), false, restored);
    h.show();
    assert!(h.read(|d| d.is_collapsed("Server")));
    assert!(!h.read(|d| d.is_collapsed("Stats")));
}

#[gpui_kit::test]
fn restored_empty_collapsed_list_keeps_everything_expanded(cx: &mut TestAppContext) {
    let restored = DashboardUiState { collapsed_sections: Some(vec![]), ..Default::default() };
    let mut h = harness(cx, Fake::new(Some(info_value())), false, restored);
    h.show();
    for name in ["Server", "Stats", "Keyspace"] {
        assert!(!h.read(|d| d.is_collapsed(name)), "{name}");
    }
    assert_eq!(h.read(|d| d.items().iter().filter(|item| matches!(item, Item::Row { .. })).count()), 6);
}

#[gpui_kit::test]
fn refresh_is_disabled_while_loading(cx: &mut TestAppContext) {
    let fake = Fake::new(None);
    let answer = fake.defer();
    let mut h = harness(cx, fake.clone(), false, DashboardUiState::default());
    h.show();
    assert!(h.read(|d| d.is_loading()));
    h.act(|d, cx| d.refresh(cx));
    assert_eq!(fake.infos(), 1, "the refresh button is disabled while loading");
    // The Loading row shows while there is no data.
    assert_eq!(h.read(|d| d.items().last().copied()), Some(Item::Loading));
    answer.send(info_value()).unwrap();
    h.settle();
    assert!(!h.read(|d| d.is_loading()));
    *fake.default_info.borrow_mut() = Some(info_value());
    h.act(|d, cx| d.refresh(cx));
    assert_eq!(fake.infos(), 2);
}

#[gpui_kit::test]
fn overlapping_fetch_is_ignored(cx: &mut TestAppContext) {
    let fake = Fake::new(Some(info_value()));
    let answer = fake.defer();
    let mut h = harness(cx, fake.clone(), false, DashboardUiState::default());
    h.show();
    h.act(|d, cx| d.fetch_info(cx));
    h.act(|d, cx| d.fetch_info(cx));
    assert_eq!(fake.infos(), 1);
    answer.send(info_value()).unwrap();
    h.settle();
    assert_eq!(h.names().len(), 3);
}

#[gpui_kit::test]
fn node_change_during_fetch_refetches_after(cx: &mut TestAppContext) {
    let fake = Fake::new(None);
    *fake.nodes.borrow_mut() = Some(Ok(vec![node("a.host", 7000), node("b.host", 7001)]));
    let first = fake.defer();
    let mut h = harness(cx, fake.clone(), true, DashboardUiState::default());
    h.show();
    assert_eq!(fake.log(), ["ensure", "nodes", "info"]);
    // The user leaves node A while its INFO is still running (R13).
    h.act(|d, cx| d.select_node(1, cx));
    assert_eq!(fake.infos(), 1, "the change waits for the running fetch");
    let second = fake.defer();
    first.send(pairs_value()).unwrap();
    h.settle();
    assert_eq!(fake.infos(), 2, "then it fetches again");
    assert!(h.names().is_empty(), "the answer for node A is not shown under node B");
    assert!(h.read(|d| d.is_loading()));
    second.send(pairs_value()).unwrap();
    h.settle();
    assert_eq!(h.names(), ["Server"]);
    assert_eq!(h.read(|d| d.sections()[0].entries[0].value.clone()), "node-b");
    assert!(!h.read(|d| d.is_loading()));
}

#[gpui_kit::test]
fn cluster_fetches_master_nodes_then_info(cx: &mut TestAppContext) {
    let fake = Fake::new(Some(pairs_value()));
    *fake.nodes.borrow_mut() = Some(Ok(vec![node("a.host", 7000), node("b.host", 7001)]));
    let mut h = harness(cx, fake.clone(), true, DashboardUiState::default());
    h.show();
    assert_eq!(fake.log(), ["ensure", "nodes", "info"]);
    assert_eq!(h.read(|d| d.nodes().iter().map(NodeAddr::address).collect::<Vec<_>>()), ["a.host:7000", "b.host:7001"]);
    assert!(h.read(|d| d.show_node_selector()));
    // The refresh button fetches the nodes again; a node change and a tick fetch INFO only.
    h.act(|d, cx| d.refresh(cx));
    assert_eq!(fake.log(), ["ensure", "nodes", "info", "nodes", "info"]);
    h.act(|d, cx| d.select_node(1, cx));
    assert_eq!(fake.log().last().map(String::as_str), Some("info"));
    assert_eq!(fake.log().iter().filter(|call| *call == "nodes").count(), 2);
}

#[gpui_kit::test]
fn cluster_node_failure_falls_back_to_the_info_pairs(cx: &mut TestAppContext) {
    let fake =
        Fake::new(Some(Ok(json!([["a.host:7000", "# Server\r\nrole:a\r\n"], ["b.host", "# Server\r\nrole:b\r\n"]]))));
    *fake.nodes.borrow_mut() = Some(Err("CLUSTER NODES failed".into()));
    let mut h = harness(cx, fake, true, DashboardUiState::default());
    h.show();
    assert_eq!(h.read(|d| d.nodes().iter().map(NodeAddr::address).collect::<Vec<_>>()), ["a.host:7000", "b.host:6379"]);
    assert_eq!(h.names(), ["Server"]);
    assert!(h.read(|d| d.error().is_none()));
}

#[gpui_kit::test]
fn restored_node_address_selects_its_index(cx: &mut TestAppContext) {
    let fake = Fake::new(Some(pairs_value()));
    *fake.nodes.borrow_mut() = Some(Ok(vec![node("a.host", 7000), node("b.host", 7001)]));
    let restored = DashboardUiState { selected_node_address: Some("b.host:7001".into()), ..Default::default() };
    let mut h = harness(cx, fake, true, restored);
    h.show();
    assert_eq!(h.read(|d| d.selected_node()), 1);
    assert_eq!(h.read(|d| d.sections()[0].entries[0].value.clone()), "node-b");
    assert_eq!(h.read(|d| d.ui_state().selected_node_address), Some("b.host:7001".to_string()));
}

#[gpui_kit::test]
fn restored_node_address_applies_to_pairs_derived_from_info(cx: &mut TestAppContext) {
    let fake = Fake::new(Some(pairs_value()));
    *fake.nodes.borrow_mut() = Some(Err("down".into()));
    let restored = DashboardUiState { selected_node_address: Some("b.host:7001".into()), ..Default::default() };
    let mut h = harness(cx, fake, true, restored);
    h.show();
    assert_eq!(h.read(|d| d.selected_node()), 1);
    assert_eq!(h.read(|d| d.sections()[0].entries[0].value.clone()), "node-b");
}

#[gpui_kit::test]
fn error_banner_clears_the_sections(cx: &mut TestAppContext) {
    let fake = Fake::new(Some(info_value()));
    let mut h = harness(cx, fake.clone(), false, DashboardUiState::default());
    h.show();
    assert_eq!(h.names().len(), 3);
    *fake.default_info.borrow_mut() = Some(Err("connection reset".into()));
    h.act(|d, cx| d.refresh(cx));
    assert_eq!(h.read(|d| d.error().map(str::to_string)), Some("connection reset".into()));
    assert!(h.names().is_empty());
    assert!(!h.read(|d| d.is_loading()));
    // The next good fetch clears the banner.
    *fake.default_info.borrow_mut() = Some(info_value());
    h.act(|d, cx| d.refresh(cx));
    assert!(h.read(|d| d.error().is_none()));
}

#[gpui_kit::test]
fn search_filters_and_the_empty_texts_differ(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(Some(info_value())), false, DashboardUiState::default());
    h.show();
    h.act(|d, cx| d.set_search("keyspace_".into(), cx));
    assert_eq!(h.read(|d| d.filtered().iter().map(|s| s.name.clone()).collect::<Vec<_>>()), ["Stats"]);
    h.act(|d, cx| d.set_search("zzz".into(), cx));
    assert_eq!(h.read(|d| d.items().last().copied()), Some(Item::Empty));
    assert_eq!(empty_text_key(&h.read(|d| d.search().to_string())), "redis.dashboard.noMatchingIndicators");
    // No data and no search: the other text.
    let mut empty = harness(cx, Fake::new(Some(Ok(json!("")))), false, DashboardUiState::default());
    empty.show();
    assert_eq!(empty.read(|d| d.items().last().copied()), Some(Item::Empty));
    assert_eq!(empty_text_key(&empty.read(|d| d.search().to_string())), "redis.dashboard.noDataAvailable");
}

#[gpui_kit::test]
fn right_click_copies_key_or_value_and_toasts_1500ms(cx: &mut TestAppContext) {
    let restored = DashboardUiState { collapsed_sections: Some(vec![]), ..Default::default() };
    let mut h = harness(cx, Fake::new(Some(info_value())), false, restored);
    h.show();
    // Item 0 cards, 1 search, 2 the Server header, 3 its first row.
    let key = h.cx.debug_bounds("redis-dashboard-key-3").expect("key cell");
    h.cx.simulate_mouse_down(key.center(), MouseButton::Right, Modifiers::none());
    h.settle();
    let copied = h.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("redis_version"));
    let toast = h.events().into_iter().find_map(|event| match event {
        DashboardEvent::Toast(message, millis) => Some((message.to_string(), millis)),
        _ => None,
    });
    assert_eq!(toast, Some(("Copied".to_string(), 1500)));
    let value = h.cx.debug_bounds("redis-dashboard-value-3").expect("value cell");
    h.cx.simulate_mouse_down(value.center(), MouseButton::Right, Modifiers::none());
    h.settle();
    assert_eq!(h.cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("7.2.4"));
}

#[gpui_kit::test]
fn auto_refresh_ticks_and_off_stops_it(cx: &mut TestAppContext) {
    let fake = Fake::new(Some(info_value()));
    let mut h = harness(cx, fake.clone(), false, DashboardUiState::default());
    h.show();
    assert_eq!(fake.infos(), 1);
    assert!(!h.read(|d| d.has_timer()), "a restored or default interval starts nothing");
    h.act(|d, cx| d.set_interval(1, cx));
    assert!(h.read(|d| d.has_timer()));
    h.clock(1);
    assert_eq!(fake.infos(), 2);
    h.clock(1);
    assert_eq!(fake.infos(), 3);
    h.act(|d, cx| d.set_interval(0, cx));
    assert!(!h.read(|d| d.has_timer()));
    h.clock(5);
    assert_eq!(fake.infos(), 3);
}

#[gpui_kit::test]
fn a_tick_never_overlaps_a_running_fetch(cx: &mut TestAppContext) {
    let fake = Fake::new(Some(info_value()));
    let mut h = harness(cx, fake.clone(), false, DashboardUiState::default());
    h.show();
    let slow = fake.defer();
    h.act(|d, cx| d.set_interval(1, cx));
    h.clock(1);
    assert_eq!(fake.infos(), 2);
    h.clock(3);
    assert_eq!(fake.infos(), 2, "the timer waits for the fetch in flight");
    slow.send(info_value()).unwrap();
    h.settle();
    h.clock(1);
    assert_eq!(fake.infos(), 3);
}

#[gpui_kit::test]
fn timer_pauses_when_hidden_and_refetches_on_show_when_due(cx: &mut TestAppContext) {
    let fake = Fake::new(Some(info_value()));
    let mut h = harness(cx, fake.clone(), false, DashboardUiState::default());
    h.show();
    h.act(|d, cx| d.set_interval(5, cx));
    h.act(|d, cx| d.on_deactivated(cx));
    h.clock(20);
    assert_eq!(fake.infos(), 1, "no fetch while hidden");
    h.show();
    assert_eq!(fake.infos(), 2, "an interval elapsed while hidden: fetch at once");
    // Hidden for less than an interval: nothing to catch up.
    h.act(|d, cx| d.on_deactivated(cx));
    h.clock(1);
    h.show();
    assert_eq!(fake.infos(), 2);
}

#[gpui_kit::test]
fn state_changes_emit_state_changed(cx: &mut TestAppContext) {
    let fake = Fake::new(Some(pairs_value()));
    *fake.nodes.borrow_mut() = Some(Ok(vec![node("a.host", 7000), node("b.host", 7001)]));
    let mut h = harness(cx, fake, true, DashboardUiState { collapsed_sections: Some(vec![]), ..Default::default() });
    h.show();
    let count = |h: &Harness| h.events().iter().filter(|event| **event == DashboardEvent::StateChanged).count();
    let before = count(&h);
    h.act(|d, cx| d.set_search("x".into(), cx));
    h.act(|d, cx| d.toggle_section("Server", cx));
    h.act(|d, cx| d.set_interval(5, cx));
    h.act(|d, cx| d.select_node(1, cx));
    assert_eq!(count(&h) - before, 4);
    // The same search again is no change.
    h.act(|d, cx| d.set_search("x".into(), cx));
    assert_eq!(count(&h) - before, 4);
    let state = h.read(|d| d.ui_state());
    assert_eq!(
        (state.search_query.as_str(), state.auto_refresh_interval, state.selected_node_address.as_deref()),
        ("x", 5, Some("b.host:7001"))
    );
}

#[gpui_kit::test]
fn stale_result_after_close_dropped(cx: &mut TestAppContext) {
    let fake = Fake::new(None);
    let answer = fake.defer();
    let mut h = harness(cx, fake, false, DashboardUiState::default());
    h.show();
    let seen = h.events().len();
    // The tab closes: the window goes and the last strong handle is dropped.
    h.cx.update(|window, _| window.remove_window());
    h.settle();
    let Harness { dashboard, mut cx, events, .. } = h;
    drop(dashboard);
    cx.run_until_parked();
    answer.send(info_value()).unwrap();
    cx.run_until_parked();
    assert_eq!(events.borrow().len(), seen, "a closed tab gets no event, no toast, no state");
}

#[gpui_kit::test]
fn large_commandstats_section_renders_through_the_list(cx: &mut TestAppContext) {
    let text = cmdstats_text(5_000);
    let restored = DashboardUiState { collapsed_sections: Some(vec![]), ..Default::default() };
    let mut h = harness(cx, Fake::new(Some(Ok(json!(text)))), false, restored);
    h.show();
    let items = h.read(|d| d.items().len());
    assert_eq!(items, 2 + 1 + 5_000);
    // Non-zero view: the scroll area has a definite height and the list builds rows, not all 5,000.
    let scroll = h.cx.debug_bounds("redis-dashboard-scroll").expect("scroll area");
    assert!(scroll.size.height > px(100.), "{scroll:?}");
    let viewport = h.read(|d| d.list_state().viewport_bounds());
    assert!(viewport.size.height > px(100.), "{viewport:?}");
    assert!(h.cx.debug_bounds("redis-dashboard-cards").is_some(), "the cards are drawn");
    assert!(h.cx.debug_bounds("redis-dashboard-key-3").is_some(), "the first entry row is drawn");
    assert!(h.cx.debug_bounds("redis-dashboard-key-4999").is_none(), "a row far below the viewport is not built");
    // Scrolling reaches the end.
    h.read(|d| d.list_state().scroll_to_end());
    h.act(|_, cx| cx.notify());
    h.settle();
    assert!(h.cx.debug_bounds("redis-dashboard-key-5002").is_some(), "the last row is built at the end");
    assert!(h.cx.debug_bounds("redis-dashboard-key-3").is_none());
}

#[gpui_kit::test]
fn refresh_keeps_the_scroll_position(cx: &mut TestAppContext) {
    let text = cmdstats_text(500);
    let restored = DashboardUiState { collapsed_sections: Some(vec![]), ..Default::default() };
    let fake = Fake::new(Some(Ok(json!(text))));
    let mut h = harness(cx, fake, false, restored);
    h.show();
    h.read(|d| d.list_state().scroll_to_end());
    h.act(|_, cx| cx.notify());
    h.settle();
    let top = h.read(|d| d.list_state().logical_scroll_top().item_ix);
    assert!(top > 100);
    h.act(|d, cx| d.refresh(cx));
    assert!(h.read(|d| d.list_state().logical_scroll_top().item_ix) > 100, "an auto-refresh must not snap to the top");
}

#[test]
fn find_value_returns_the_first_match() {
    let sections = vec![section("Memory", &[("a", "1"), ("a", "2")]), section("Memory", &[("a", "3"), ("b", "4")])];
    assert_eq!(find_value(&sections, "Memory", "a"), Some("1"));
    assert_eq!(find_value(&sections, "Memory", "b"), Some("4"));
    assert_eq!(find_value(&sections, "Stats", "a"), None);
}

#[gpui_kit::test]
fn parse_runs_off_the_foreground(cx: &mut TestAppContext) {
    // The test dispatcher runs background tasks on the test thread, but `is_main_thread` still tells a foreground
    // task from a background one: the parser seam records which it ran on.
    let mut h = harness(cx, Fake::new(Some(info_value())), false, DashboardUiState::default());
    let executor = h.cx.executor();
    let was_foreground = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(AtomicUsize::new(0));
    let (flag, count) = (was_foreground.clone(), calls.clone());
    h.act(|d, _| {
        d.set_info_parser(Arc::new(move |_, _, _, _| {
            flag.store(executor.is_main_thread(), Ordering::SeqCst);
            count.fetch_add(1, Ordering::SeqCst);
            (vec![section("FromHook", &[("k", "v")])], None)
        }))
    });
    h.show();
    assert_eq!(calls.load(Ordering::SeqCst), 1, "one fetch, one parse");
    assert!(!was_foreground.load(Ordering::SeqCst), "the parser ran on a background task");
    assert_eq!(h.names(), ["FromHook"], "the sections come from the hook");
}

#[gpui_kit::test]
fn dashboard_values_use_the_editor_font_setting(cx: &mut TestAppContext) {
    use dbx_gpui::settings::editor::{EditorSettingsView, Platform};
    let mut h = harness(cx, Fake::new(Some(info_value())), false, DashboardUiState::default());
    let theme_mono = h.cx.update(|_, cx| gpui_kit::component::ActiveTheme::theme(cx).mono_font_family.clone());
    let unset = h.cx.update(|_, cx| h.dashboard.read(cx).value_font(cx));
    assert_eq!(unset, theme_mono, "no setting: the theme's mono family");
    let stack = "Menlo, monospace";
    h.cx.update(|_, cx| {
        cx.set_global(EditorSettingsView::from_stored(Some(&json!({ "fontFamily": stack })), Platform::Other));
    });
    let resolved = h.cx.update(|_, cx| h.dashboard.read(cx).value_font(cx));
    let expected = h.cx.update(|_, cx| dbx_gpui::fonts::resolve_stack(stack, cx));
    assert_eq!(resolved.as_ref(), expected.as_deref().unwrap_or(theme_mono.as_ref()), "the setting's stack decides");
    let again = h.cx.update(|_, cx| h.dashboard.read(cx).value_font(cx));
    assert_eq!(again, resolved, "cached per stack");
}
