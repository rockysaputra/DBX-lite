//! The Redis Create key dialog (P5.2 Task 8): the type help, the form and write plan, the list record of a written
//! key, and the create flow over a fake `RedisKeyBackend`. The pure cases run as plain tests; the dialog cases are
//! GPUI view tests whose fake answers immediately (no sleeps: `run_until_parked` does not wait for tokio).
//!
//! Vue: `RedisKeyBrowser.vue:2004-2300`, `RedisKeyBrowser.expiry.spec.ts:1253-1392`,
//! `lib/__tests__/redis/redisCreateKeyTypeHelp.spec.ts`.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use dbx_app::redis::{
    RedisBlob, RedisHashItem, RedisKeyInfo, RedisKeysExpiryResult, RedisListItem, RedisScanResult, RedisSetItem,
    RedisStreamEntry, RedisStreamField, RedisValue, RedisValueData, RedisZsetItem,
};
use dbx_core::db::redis_driver::RedisBlobEncoding;
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::backend::{KeyWrite, RedisKeyBackend, ScanKeys, ScanValues};
use dbx_gpui::redis::create_key::{
    help_key, help_on_open, record_from_value, should_activate_help_on_focus, value_preview, value_size, CreateKeyArgs,
    CreateKeyDialog, CreateKeyEvent, CreateKeyForm, CreateKeyType, TypeChange, CREATE_KEY_TYPES,
};
use dbx_gpui::redis::expiry::ExpiryMode;
use dbx_gpui::redis::keylist::{key_text_to_raw, KeyList, KeyListSettings};
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::date_time_picker::{calendar_date_time_to_unix_seconds, LocalDateTime};
use futures::channel::oneshot;
use futures::future::BoxFuture;
use gpui_kit::{px, size, AppContext as _, Context, Entity, Subscription, TestAppContext, VisualTestContext, Window};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/redis-parity.json");
const EN: &str = include_str!("../locales/en.json");
const ZH_CN: &str = include_str!("../locales/zh-CN.json");
const DB: u32 = 0;
const NOW_MS: i64 = 1_800_000_000_000;

fn b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}

fn blob(text: &str) -> RedisBlob {
    RedisBlob { raw_base64: b64(text), encoding: RedisBlobEncoding::Utf8 }
}

// ------------------------------------------------------------------------------------ the type help

#[test]
fn help_cases_replay_fixture() {
    let f: Value = serde_json::from_str(FIXTURE).expect("fixture");
    let section = &f["createKeyHelp"];
    let name = |case: &Value| case["args"][0].as_str().expect("name").to_string();
    let key_of = |ty: Option<CreateKeyType>| ty.map(|ty| ty.value());
    let expected = |case: &Value| case["result"]["key"].as_str().map(str::to_string);
    let mut replayed = 0;
    for case in section["harvest"].as_array().unwrap().iter().chain(section["help"].as_array().unwrap()) {
        match case["fn"].as_str().unwrap() {
            "getRedisCreateKeyTypeHelp" => {
                assert_eq!(key_of(help_key(&name(case))).map(str::to_string), expected(case), "{case}");
            }
            "redisCreateKeyTypeHelpOptionOnOpen" => {
                assert_eq!(key_of(help_on_open(&name(case))), case["result"].as_str(), "{case}");
            }
            "shouldActivateRedisCreateKeyTypeHelpOnFocus" => {
                let state = &case["args"][0];
                let (arrow, nav) =
                    (state["openedByArrow"].as_bool().unwrap(), state["keyboardNavigating"].as_bool().unwrap());
                assert_eq!(should_activate_help_on_focus(arrow, nav), case["result"].as_bool().unwrap(), "{case}");
            }
            // The locale-copy case of the spec is `help_copy_exists_for_every_type_in_en_and_zh`.
            other => panic!("unexpected harvested call {other}"),
        }
        replayed += 1;
    }
    for case in section["onOpen"].as_array().unwrap() {
        assert_eq!(key_of(help_on_open(&name(case))), case["result"].as_str(), "{case}");
        replayed += 1;
    }
    for case in section["focus"].as_array().unwrap() {
        let state = &case["args"][0];
        let (arrow, nav) = (state["openedByArrow"].as_bool().unwrap(), state["keyboardNavigating"].as_bool().unwrap());
        assert_eq!(should_activate_help_on_focus(arrow, nav), case["result"].as_bool().unwrap(), "{case}");
        replayed += 1;
    }
    assert!(replayed >= 40, "replayed {replayed}");
    let types: Vec<&str> = section["types"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    assert_eq!(types, CREATE_KEY_TYPES.map(|ty| ty.value()));
}

#[test]
fn help_copy_exists_for_every_type_in_en_and_zh() {
    for (name, raw) in [("en", EN), ("zh-CN", ZH_CN)] {
        let locale: Value = serde_json::from_str(raw).expect(name);
        for ty in CREATE_KEY_TYPES {
            let text = locale[ty.help_message_key()].as_str();
            assert!(text.is_some_and(|text| !text.is_empty()), "{name}: {}", ty.value());
        }
    }
}

#[test]
fn labels_follow_the_select_order() {
    let labels: Vec<&str> = CREATE_KEY_TYPES.iter().map(|ty| ty.label()).collect();
    assert_eq!(labels, ["String", "Hash", "List", "Set", "Sorted Set", "Stream", "JSON"]);
}

// ------------------------------------------------------------------------------------ identity and the plan

#[test]
fn created_key_raw_is_base64_of_utf8() {
    assert_eq!(&*key_text_to_raw("user:1"), "dXNlcjox");
    let text = "ключ:é:日本";
    assert_eq!(&*key_text_to_raw(text), base64::engine::general_purpose::STANDARD.encode(text.as_bytes()));
    assert_eq!(&*key_text_to_raw(""), "");
}

/// A compact text of a write, so a plan compares as one list of strings.
fn describe(write: &KeyWrite) -> String {
    match write {
        KeyWrite::SetString { key_raw, value } => format!("set {key_raw} {value:?}"),
        KeyWrite::JsonSet { key_raw, value } => format!("json {key_raw} {value:?}"),
        KeyWrite::HashSet { key_raw, field, value } => format!("hset {key_raw} {field:?}={value:?}"),
        KeyWrite::ListPush { key_raw, value } => format!("rpush {key_raw} {value:?}"),
        KeyWrite::SetAdd { key_raw, member } => format!("sadd {key_raw} {member:?}"),
        KeyWrite::Zadd { key_raw, member, score } => format!("zadd {key_raw} {member:?} {score}"),
        KeyWrite::StreamAdd { key_raw, entry_id, fields } => {
            let fields: Vec<String> = fields.iter().map(|(f, v)| format!("{f:?}={v:?}")).collect();
            format!("xadd {key_raw} {entry_id} {}", fields.join(","))
        }
    }
}

fn plan(form: &CreateKeyForm) -> Vec<String> {
    form.plan_writes("K").iter().map(|(_, write)| describe(write)).collect()
}

fn form_of(ty: CreateKeyType, rows: &[(&str, &str, &str)]) -> CreateKeyForm {
    let mut form = CreateKeyForm::new("k");
    form.change_type(ty);
    while form.entries.len() < rows.len() {
        form.add_entry();
    }
    for (entry, (field, value, score)) in form.entries.iter_mut().zip(rows) {
        entry.field = field.to_string();
        entry.value = value.to_string();
        entry.score = score.to_string();
    }
    form
}

#[test]
fn plan_hash_skips_blank_fields() {
    let form = form_of(CreateKeyType::Hash, &[("a", "1", "0"), ("  ", "x", "0"), ("", "y", "0"), (" b ", "2", "0")]);
    // The field of a written entry is sent untrimmed.
    assert_eq!(plan(&form), [r#"hset K "a"="1""#, r#"hset K " b "="2""#]);
    let ids: Vec<Option<u32>> = form.plan_writes("K").iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [Some(form.entries[0].id), Some(form.entries[3].id)]);
}

#[test]
fn plan_list_skips_empty_values() {
    let form = form_of(CreateKeyType::List, &[("", "a", "0"), ("", "", "0"), ("", " ", "0")]);
    assert_eq!(plan(&form), [r#"rpush K "a""#, r#"rpush K " ""#]);
    let set = form_of(CreateKeyType::Set, &[("", "m", "0"), ("", "", "0")]);
    assert_eq!(plan(&set), [r#"sadd K "m""#]);
}

#[test]
fn plan_zset_blank_score_is_zero_and_nan_skipped() {
    let form = form_of(
        CreateKeyType::Zset,
        &[("", "a", ""), ("", "b", "1.5x"), ("", "c", "abc"), ("", "", "3"), ("", "d", " "), ("", "e", "-2e1")],
    );
    // "" -> 0, "1.5x" -> 1.5 (parseFloat reads a prefix), "abc" and " " are NaN and skipped, "-2e1" -> -20.
    assert_eq!(plan(&form), [r#"zadd K "a" 0"#, r#"zadd K "b" 1.5"#, r#"zadd K "e" -20"#]);
}

#[test]
fn plan_stream_is_one_xadd_with_default_star_id() {
    let mut form = form_of(CreateKeyType::Stream, &[(" f1 ", "v1", "0"), ("", "skipped", "0"), ("f2", "v2", "0")]);
    assert_eq!(plan(&form), [r#"xadd K * "f1"="v1","f2"="v2""#]);
    assert!(form.plan_writes("K").iter().all(|(id, _)| id.is_none()));
    form.entry_id = " 1700-1 ".into();
    assert_eq!(plan(&form), [r#"xadd K 1700-1 "f1"="v1","f2"="v2""#]);
    let blank = form_of(CreateKeyType::Stream, &[(" ", "v", "0")]);
    assert!(plan(&blank).is_empty());
}

#[test]
fn plan_raw_mode_single_write_per_type() {
    let mut form = CreateKeyForm::new("k");
    form.value = "val".into();
    assert_eq!(plan(&form), [r#"set K "val""#]);
    form.change_type(CreateKeyType::Json);
    form.value = "{}".into();
    assert_eq!(plan(&form), [r#"json K "{}""#]);

    for (ty, expected) in [
        (CreateKeyType::Hash, r#"hset K "fld"="val""#.to_string()),
        (CreateKeyType::List, r#"rpush K "val""#.to_string()),
        (CreateKeyType::Set, r#"sadd K "val""#.to_string()),
        (CreateKeyType::Zset, r#"zadd K "val" 2"#.to_string()),
    ] {
        let mut raw = CreateKeyForm::new("k");
        raw.change_type(ty);
        raw.raw_mode = true;
        raw.field = "fld".into();
        raw.value = "val".into();
        raw.score = "2".into();
        assert_eq!(plan(&raw), [expected], "{ty:?}");
    }

    // Raw mode sends without checks: a blank hash field, an empty list value, a blank zset score (= 0).
    let mut blank = CreateKeyForm::new("k");
    blank.change_type(CreateKeyType::Hash);
    blank.raw_mode = true;
    assert_eq!(plan(&blank), [r#"hset K ""="""#]);
    blank.change_type(CreateKeyType::Zset);
    blank.raw_mode = true;
    blank.score = String::new();
    assert_eq!(plan(&blank), [r#"zadd K "" 0"#]);
}

#[test]
fn type_change_resets_raw_and_entries() {
    let mut form = form_of(CreateKeyType::Hash, &[("a", "1", "0"), ("b", "2", "0")]);
    form.raw_mode = true;
    form.error = "old".into();
    let first_ids: Vec<u32> = form.entries.iter().map(|e| e.id).collect();
    assert_eq!(form.change_type(CreateKeyType::List), TypeChange::Changed);
    assert!(!form.raw_mode);
    assert!(form.error.is_empty());
    assert_eq!(form.entries.len(), 1);
    assert!(form.entries[0].value.is_empty() && form.entries[0].score == "0");
    assert!(!first_ids.contains(&form.entries[0].id));
    // JSON asks for the module check.
    let TypeChange::CheckJson { generation } = form.change_type(CreateKeyType::Json) else { panic!("json check") };
    assert!(form.checking_json && form.json_module.is_none() && form.submit_disabled());
    assert!(form.json_check_done(generation, true, "x"));
    assert!(!form.submit_disabled() && form.error.is_empty());
    // Ignored while creating, and while part of the key is written.
    form.creating = true;
    assert_eq!(form.change_type(CreateKeyType::Set), TypeChange::Ignored);
    form.creating = false;
    form.partially_written = true;
    assert_eq!(form.change_type(CreateKeyType::Set), TypeChange::Ignored);
    assert_eq!(form.ty, CreateKeyType::Json);
}

#[test]
fn stale_json_answer_is_dropped() {
    let mut form = CreateKeyForm::new("k");
    let TypeChange::CheckJson { generation: first } = form.change_type(CreateKeyType::Json) else { panic!() };
    form.change_type(CreateKeyType::String);
    let TypeChange::CheckJson { generation: second } = form.change_type(CreateKeyType::Json) else { panic!() };
    assert!(!form.json_check_done(first, false, "missing"));
    assert!(form.error.is_empty() && form.checking_json);
    assert!(form.json_check_done(second, false, "missing"));
    assert_eq!(form.error, "missing");
    assert!(form.submit_disabled());
}

#[test]
fn remove_entry_keeps_one() {
    let mut form = form_of(CreateKeyType::List, &[("", "a", "0"), ("", "b", "0")]);
    form.remove_entry(0);
    assert_eq!(form.entries.len(), 1);
    form.remove_entry(0);
    assert_eq!(form.entries.len(), 1);
    form.add_entry();
    let written = form.entries[0].id;
    form.remove_written(written);
    assert_eq!(form.entries.len(), 1);
    assert_ne!(form.entries[0].id, written);
}

#[test]
fn opens_with_empty_name() {
    let form = CreateKeyForm::default();
    assert_eq!(form.name, "");
    assert_eq!((form.ty, form.expiry), (CreateKeyType::String, ExpiryMode::None));
    assert_eq!((form.entries.len(), form.entry_id.as_str(), form.score.as_str()), (1, "*", "0"));
    assert!(form.error.is_empty() && !form.partially_written && !form.raw_mode && !form.submit_disabled());
}

// ------------------------------------------------------------------------------------ the list record

fn value_of(data: RedisValueData, redis_type: &str) -> RedisValue {
    RedisValue { key_display: "k".into(), key_raw: b64("k"), ttl: -1, redis_type: redis_type.into(), data }
}

fn string_value(text: &str) -> RedisValue {
    value_of(RedisValueData::String { content: blob(text), total_bytes: None, truncated: false }, "string")
}

#[test]
fn record_from_value_preview_is_160_chars_then_ellipsis() {
    let exact = "a".repeat(160);
    assert_eq!(value_preview(&string_value(&exact)), exact);
    let long = "b".repeat(161);
    assert_eq!(value_preview(&string_value(&long)), format!("{}…", "b".repeat(160)));
    // White space runs collapse before the cut, and the ends are trimmed.
    assert_eq!(value_preview(&string_value("  a\n\n b\t c  ")), "a b c");
    // The cut counts UTF-16 units: 80 astral characters are 160 units, one more is cut.
    let astral = "😀".repeat(81);
    assert_eq!(value_preview(&string_value(&astral)), format!("{}…", "😀".repeat(80)));
    // A binary blob previews as escaped bytes.
    let binary = RedisBlob {
        raw_base64: base64::engine::general_purpose::STANDARD.encode([0x61, 0x00, 0x5c]),
        encoding: RedisBlobEncoding::Binary,
    };
    let value = value_of(RedisValueData::String { content: binary, total_bytes: None, truncated: false }, "string");
    assert_eq!(value_preview(&value), r"a\x00\\");
    let record = record_from_value(&string_value("hello"));
    assert_eq!((&*record.preview, &*record.key_type, record.ttl), ("hello", "string", -1));
    assert_eq!((&*record.key_raw, &*record.display), (b64("k").as_str(), "k"));
}

#[test]
fn record_from_value_size_per_type() {
    // string: total_bytes, else the decoded length
    assert_eq!(value_size(&string_value("héllo")), 6);
    let big =
        value_of(RedisValueData::String { content: blob("ab"), total_bytes: Some(5_000), truncated: true }, "string");
    assert_eq!(value_size(&big), 5_000);
    // json: the UTF-8 length of the document text
    assert_eq!(value_size(&value_of(RedisValueData::Json { value: r#"{"é":1}"#.into() }, "ReJSON-RL")), 8);
    // list / set / hash / zset: total
    let list = RedisValueData::List {
        items: vec![RedisListItem { index: 0, value: blob("x") }],
        total: 42,
        scan_cursor: None,
    };
    assert_eq!(value_size(&value_of(list, "list")), 42);
    let set = RedisValueData::Set { items: vec![RedisSetItem { member: blob("m") }], total: 7, scan_cursor: None };
    assert_eq!(value_size(&value_of(set, "set")), 7);
    let hash = RedisValueData::Hash {
        items: vec![RedisHashItem { field: blob("f"), value: blob("v"), field_ttl: None }],
        total: 3,
        scan_cursor: None,
    };
    assert_eq!(value_size(&value_of(hash, "hash")), 3);
    let zset = RedisValueData::Zset {
        items: vec![RedisZsetItem { score: "1.5".into(), member: blob("m") }],
        total: 9,
        scan_cursor: None,
    };
    assert_eq!(value_size(&value_of(zset, "zset")), 9);
    // stream: total, else the entry count
    let entry = |id: &str| RedisStreamEntry {
        id: id.into(),
        fields: vec![RedisStreamField { field: "f".into(), value: "v".into() }],
    };
    let stream = |total| RedisValueData::Stream { entries: vec![entry("1-0"), entry("2-0")], total, next_cursor: None };
    assert_eq!(value_size(&value_of(stream(Some(100)), "stream")), 100);
    assert_eq!(value_size(&value_of(stream(None), "stream")), 2);
    assert_eq!(value_size(&value_of(RedisValueData::Unknown, "none")), 0);
}

#[test]
fn record_preview_per_type() {
    let hash = RedisValueData::Hash {
        items: vec![RedisHashItem { field: blob("name"), value: blob("ann"), field_ttl: None }],
        total: 1,
        scan_cursor: None,
    };
    assert_eq!(value_preview(&value_of(hash, "hash")), "name ann");
    let zset = RedisValueData::Zset {
        items: vec![RedisZsetItem { score: "1.5".into(), member: blob("m") }],
        total: 1,
        scan_cursor: None,
    };
    assert_eq!(value_preview(&value_of(zset, "zset")), "1.5 m");
    let stream = RedisValueData::Stream {
        entries: vec![RedisStreamEntry {
            id: "1-0".into(),
            fields: vec![
                RedisStreamField { field: "a".into(), value: "1".into() },
                RedisStreamField { field: "b".into(), value: "2".into() },
            ],
        }],
        total: None,
        next_cursor: None,
    };
    assert_eq!(value_preview(&value_of(stream, "stream")), "a 1 b 2");
    let empty = RedisValueData::List { items: vec![], total: 0, scan_cursor: None };
    assert_eq!(value_preview(&value_of(empty, "list")), "");
    assert_eq!(
        value_preview(&value_of(RedisValueData::Json { value: "{\n \"a\": 1\n}".into() }, "ReJSON-RL")),
        "{ \"a\": 1 }"
    );
}

// ------------------------------------------------------------------------------------ the fake backend

#[derive(Clone, Debug, PartialEq)]
enum Call {
    Write(String),
    SetTtl(String, i64),
    SetExpireAt(String, i64),
    GetValue(String),
    CheckJson,
}

enum Reply {
    Now(Result<(), String>),
    Later(oneshot::Receiver<Result<(), String>>),
}

#[derive(Clone)]
struct Fake {
    calls: Arc<Mutex<Vec<Call>>>,
    writes: Arc<Mutex<VecDeque<Reply>>>,
    ttl_error: Arc<Mutex<Option<String>>>,
    value: Arc<Mutex<VecDeque<Result<RedisValue, String>>>>,
    json: Arc<Mutex<Result<bool, String>>>,
    scan: Arc<Mutex<Vec<RedisKeyInfo>>>,
}

impl Fake {
    fn new() -> Self {
        Fake {
            calls: Arc::default(),
            writes: Arc::default(),
            ttl_error: Arc::default(),
            value: Arc::default(),
            json: Arc::new(Mutex::new(Ok(true))),
            scan: Arc::default(),
        }
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn push(&self, call: Call) {
        self.calls.lock().unwrap().push(call);
    }

    fn write_calls(&self) -> Vec<String> {
        self.calls().into_iter().filter_map(|c| if let Call::Write(w) = c { Some(w) } else { None }).collect()
    }
}

fn unused<T: Send + 'static>() -> BoxFuture<'static, Result<T, String>> {
    Box::pin(async { Err("not used by create key".to_string()) })
}

impl RedisKeyBackend for Fake {
    fn ensure_connected(&self, _: &str) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    fn scan_keys_batch(&self, _: ScanKeys) -> BoxFuture<'static, Result<RedisScanResult, String>> {
        let keys = self.scan.lock().unwrap().clone();
        let total_keys = keys.len() as u64;
        Box::pin(async move { Ok(RedisScanResult { cursor: 0, keys, total_keys }) })
    }
    fn scan_values(&self, _: ScanValues) -> BoxFuture<'static, Result<RedisScanResult, String>> {
        unused()
    }
    fn get_value(&self, _: &str, _: u32, key_raw: &str) -> BoxFuture<'static, Result<RedisValue, String>> {
        self.push(Call::GetValue(key_raw.to_string()));
        let reply = self.value.lock().unwrap().pop_front();
        let key_raw = key_raw.to_string();
        Box::pin(async move {
            reply.unwrap_or_else(|| {
                Ok(RedisValue {
                    key_display: "shown".into(),
                    key_raw,
                    ttl: -1,
                    redis_type: "string".into(),
                    data: RedisValueData::String { content: blob("stored"), total_bytes: None, truncated: false },
                })
            })
        })
    }
    fn delete_keys(&self, _: &str, _: u32, _: Vec<String>) -> BoxFuture<'static, Result<u64, String>> {
        unused()
    }
    fn set_keys_ttl(
        &self,
        _: &str,
        _: u32,
        _: Vec<String>,
        _: i64,
    ) -> BoxFuture<'static, Result<RedisKeysExpiryResult, String>> {
        unused()
    }
    fn set_keys_expire_at(
        &self,
        _: &str,
        _: u32,
        _: Vec<String>,
        _: i64,
    ) -> BoxFuture<'static, Result<RedisKeysExpiryResult, String>> {
        unused()
    }
    fn set_ttl(&self, _: &str, _: u32, key_raw: &str, ttl: i64) -> BoxFuture<'static, Result<(), String>> {
        self.push(Call::SetTtl(key_raw.to_string(), ttl));
        let error = self.ttl_error.lock().unwrap().take();
        Box::pin(async move { error.map_or(Ok(()), Err) })
    }
    fn set_expire_at(&self, _: &str, _: u32, key_raw: &str, expire_at: i64) -> BoxFuture<'static, Result<(), String>> {
        self.push(Call::SetExpireAt(key_raw.to_string(), expire_at));
        let error = self.ttl_error.lock().unwrap().take();
        Box::pin(async move { error.map_or(Ok(()), Err) })
    }
    fn check_json_module(&self, _: &str, _: u32) -> BoxFuture<'static, Result<bool, String>> {
        self.push(Call::CheckJson);
        let answer = self.json.lock().unwrap().clone();
        Box::pin(async move { answer })
    }
    fn write(&self, _: &str, _: u32, w: KeyWrite) -> BoxFuture<'static, Result<(), String>> {
        self.push(Call::Write(describe(&w)));
        let reply = self.writes.lock().unwrap().pop_front().unwrap_or(Reply::Now(Ok(())));
        Box::pin(async move {
            match reply {
                Reply::Now(result) => result,
                Reply::Later(rx) => rx.await.unwrap_or_else(|_| Err("answer dropped".into())),
            }
        })
    }
}

// ------------------------------------------------------------------------------------ the dialog harness

struct Harness {
    dialog: Entity<CreateKeyDialog>,
    list: Entity<KeyList>,
    cx: VisualTestContext,
    fake: Fake,
    events: Rc<RefCell<Vec<CreateKeyEvent>>>,
    _subscription: Subscription,
}

fn settings() -> KeyListSettings {
    KeyListSettings { page_size: 1000, separator: ":".into(), infinite_scroll: false, max_keys: 100_000 }
}

fn harness(cx: &mut TestAppContext, fake: Fake, initial: Option<&str>) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    let backend: Rc<dyn RedisKeyBackend> = Rc::new(fake.clone());
    let list = cx.update(|cx| cx.new(|cx| KeyList::new("conn".into(), DB, backend.clone(), settings(), cx)));
    let args = CreateKeyArgs {
        backend,
        connection_id: "conn".into(),
        db: DB,
        list: list.clone(),
        initial_name: initial.map(str::to_string),
        clock: Rc::new(|| NOW_MS),
    };
    let window = cx.add_window(move |window, cx| CreateKeyDialog::new(args, window, cx));
    let dialog = window.root(cx).expect("dialog");
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let subscription = cx
        .update(|cx| cx.subscribe(&dialog, move |_, event: &CreateKeyEvent, _| sink.borrow_mut().push(event.clone())));
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(700.), px(800.)));
    let mut h = Harness { dialog, list, cx, fake, events, _subscription: subscription };
    h.settle();
    h
}

impl Harness {
    fn settle(&mut self) {
        for _ in 0..6 {
            self.cx.run_until_parked();
        }
    }

    fn with(&mut self, f: impl FnOnce(&mut CreateKeyDialog, &mut Window, &mut Context<CreateKeyDialog>)) {
        let dialog = self.dialog.clone();
        self.cx.update(|window, cx| dialog.update(cx, |dialog, cx| f(dialog, window, cx)));
    }

    fn submit(&mut self) {
        self.with(|d, window, cx| d.submit(window, cx));
        self.settle();
    }

    fn read<R>(&self, f: impl FnOnce(&CreateKeyDialog) -> R) -> R {
        self.dialog.read_with(&self.cx, |dialog, _| f(dialog))
    }

    fn form(&self) -> CreateKeyForm {
        self.read(|d| d.form().clone())
    }

    fn closed(&self) -> bool {
        self.read(|d| d.is_closed())
    }

    fn toasts(&self) -> Vec<(String, u64)> {
        self.events
            .borrow()
            .iter()
            .filter_map(|e| if let CreateKeyEvent::Toast(text, ms) = e { Some((text.to_string(), *ms)) } else { None })
            .collect()
    }

    fn selected(&self) -> Vec<String> {
        self.events
            .borrow()
            .iter()
            .filter_map(|e| if let CreateKeyEvent::Selected(raw) = e { Some(raw.to_string()) } else { None })
            .collect()
    }

    fn in_list(&self, raw: &str) -> bool {
        self.list.read_with(&self.cx, |list, _| list.store().contains(raw))
    }

    fn set_type(&mut self, ty: CreateKeyType) {
        self.with(|d, window, cx| d.change_type(ty, window, cx));
        self.settle();
    }

    fn fill_string(&mut self, name: &str, value: &str) {
        let (name, value) = (name.to_string(), value.to_string());
        self.with(move |d, window, cx| {
            d.set_name(&name, window, cx);
            d.set_value_text(&value, window, cx);
        });
    }
}

const KEY: &str = "user:1";

fn key_raw() -> String {
    b64(KEY)
}

#[gpui_kit::test]
fn dialog_renders_with_a_non_zero_surface(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), None);
    for selector in ["create-key-surface", "create-key-body", "create-key-submit", "create-key-name"] {
        let bounds = h.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} was not laid out"));
        assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.), "{selector}: {bounds:?}");
    }
    // The dialog is `sm:max-w-md` and fits the window.
    let surface = h.cx.debug_bounds("create-key-surface").unwrap();
    assert!(surface.size.height <= px(800.));
    // The body is not squeezed to nothing between the header and the footer, and the footer is inside the surface.
    let body = h.cx.debug_bounds("create-key-body").unwrap();
    assert!(body.size.height > px(150.), "{body:?}");
    let submit = h.cx.debug_bounds("create-key-submit").unwrap();
    assert!(submit.bottom() <= surface.bottom() && submit.top() >= body.bottom(), "{submit:?} {body:?} {surface:?}");
    // Every entry of the structured types is laid out too (the entries area under the body's scroll).
    h.set_type(CreateKeyType::Hash);
    h.cx.run_until_parked();
    let remove = h.cx.debug_bounds("create-key-remove-0").expect("the entry's trash button is laid out");
    assert!(remove.size.height > px(0.) && remove.size.width > px(0.));
}

#[gpui_kit::test]
fn opens_with_an_empty_name_in_the_dialog(cx: &mut TestAppContext) {
    let h = harness(cx, Fake::new(), None);
    let form = h.form();
    assert_eq!(form.name, "");
    assert!(h.read(|d| !d.is_creating() && !d.is_submit_disabled()));
}

#[gpui_kit::test]
fn group_menu_prefill_selects_name(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), Some("app:cache:"));
    // The prefilled name is the one submitted, as typed.
    h.with(|d, window, cx| d.set_value_text("v", window, cx));
    h.submit();
    assert_eq!(h.fake.write_calls(), [format!("set {} {:?}", b64("app:cache:"), "v")]);
}

#[gpui_kit::test]
fn string_write_uses_set_string(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), None);
    h.fill_string(KEY, "hello");
    h.submit();
    let raw = key_raw();
    // The write, then the policy once (no expiry = PERSIST, `-1`), then the read-back.
    assert_eq!(
        h.fake.calls(),
        [Call::Write(format!("set {raw} \"hello\"")), Call::SetTtl(raw.clone(), -1), Call::GetValue(raw.clone())]
    );
    assert!(h.closed());
    assert!(h.in_list(&raw));
    assert_eq!(h.selected(), [raw]);
}

#[gpui_kit::test]
fn string_with_no_expiry_sends_persist(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), None);
    h.fill_string(KEY, "v");
    h.submit();
    let ttl: Vec<Call> =
        h.fake.calls().into_iter().filter(|c| matches!(c, Call::SetTtl(..) | Call::SetExpireAt(..))).collect();
    assert_eq!(ttl, [Call::SetTtl(key_raw(), -1)]);
}

#[gpui_kit::test]
fn relative_ttl_is_applied_once_after_the_write(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), None);
    h.fill_string(KEY, "v");
    h.with(|d, window, cx| {
        d.set_expiry(ExpiryMode::Ttl, cx);
        d.set_ttl_text("90", window, cx);
    });
    h.submit();
    let calls = h.fake.calls();
    assert_eq!(calls[1], Call::SetTtl(key_raw(), 90));
    assert_eq!(calls.iter().filter(|c| matches!(c, Call::SetTtl(..))).count(), 1);
}

#[gpui_kit::test]
fn absolute_expiry_sends_expireat(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), None);
    h.fill_string(KEY, "v");
    let at = LocalDateTime::new(2099, 1, 2, 3, 4, 5);
    h.with(move |d, _, cx| {
        d.set_expiry(ExpiryMode::At, cx);
        d.set_expire_at(Some(at), cx);
    });
    h.submit();
    let expected =
        calendar_date_time_to_unix_seconds(at, &|secs| dbx_gpui::platform::local_utc_offset_secs(secs)).unwrap();
    let calls = h.fake.calls();
    assert_eq!(calls[1], Call::SetExpireAt(key_raw(), expected));
    assert!(!calls.iter().any(|c| matches!(c, Call::SetTtl(..))));
}

#[gpui_kit::test]
fn expiry_failure_keeps_written_key_and_refreshes_it(cx: &mut TestAppContext) {
    let fake = Fake::new();
    *fake.ttl_error.lock().unwrap() = Some("TTL command failed".into());
    let mut h = harness(cx, fake, None);
    h.fill_string(KEY, "v");
    h.with(|d, window, cx| {
        d.set_expiry(ExpiryMode::Ttl, cx);
        d.set_ttl_text("90", window, cx);
    });
    h.submit();
    let raw = key_raw();
    // The failure after the write does not roll back: the key is read back and reflected, the dialog closes
    // and the message is toasted for 5 s (`:1309`).
    assert_eq!(
        h.fake.calls(),
        [Call::Write(format!("set {raw} \"v\"")), Call::SetTtl(raw.clone(), 90), Call::GetValue(raw.clone())]
    );
    assert!(h.closed());
    assert!(h.in_list(&raw));
    assert_eq!(h.toasts(), [("TTL command failed".to_string(), 5_000)]);
}

fn json_key_info() -> RedisKeyInfo {
    RedisKeyInfo {
        key_display: KEY.into(),
        key_raw: key_raw(),
        key_type: "ReJSON-RL".into(),
        ttl: -1,
        size: 0,
        value_preview: String::new(),
    }
}

fn missing_json() -> Result<RedisValue, String> {
    Err("RedisJSON key no longer exists".into())
}

fn json_ttl_failure(cx: &mut TestAppContext, second: Result<RedisValue, String>) -> Harness {
    let fake = Fake::new();
    *fake.ttl_error.lock().unwrap() = Some("TTL command failed".into());
    fake.value.lock().unwrap().extend([missing_json(), second]);
    *fake.scan.lock().unwrap() = vec![json_key_info()];
    let mut h = harness(cx, fake, None);
    let list = h.list.clone();
    h.cx.update(|_, cx| list.update(cx, |list, cx| list.load_keys(cx)));
    h.settle();
    assert!(h.in_list(&key_raw()), "the key is already listed");
    h.set_type(CreateKeyType::Json);
    h.with(|d, window, cx| {
        d.set_name(KEY, window, cx);
        d.set_value_text("{}", window, cx);
        d.set_expiry(ExpiryMode::Ttl, cx);
        d.set_ttl_text("90", window, cx);
    });
    h.submit();
    h
}

#[gpui_kit::test]
fn json_missing_key_removed_only_after_recovery_confirms(cx: &mut TestAppContext) {
    let h = json_ttl_failure(cx, missing_json());
    assert_eq!(h.fake.calls().iter().filter(|c| matches!(c, Call::GetValue(_))).count(), 2);
    assert!(!h.in_list(&key_raw()));
    assert_eq!(h.toasts(), [("TTL command failed".to_string(), 5_000)]);
}

#[gpui_kit::test]
fn json_kept_when_retry_cannot_confirm(cx: &mut TestAppContext) {
    let h = json_ttl_failure(cx, Err("network unavailable".into()));
    assert!(h.in_list(&key_raw()));
    assert_eq!(h.toasts(), [("TTL command failed".to_string(), 5_000)]);
}

#[gpui_kit::test]
fn json_checks_module_and_blocks_create_when_missing(cx: &mut TestAppContext) {
    let fake = Fake::new();
    *fake.json.lock().unwrap() = Ok(false);
    let mut h = harness(cx, fake, None);
    h.set_type(CreateKeyType::Json);
    assert!(h.fake.calls().contains(&Call::CheckJson));
    let form = h.form();
    assert_eq!(form.json_module, Some(false));
    assert_eq!(form.error, "ReJSON module is not loaded on this Redis server");
    assert!(h.read(|d| d.is_submit_disabled()));

    // A failing check counts as missing; a present module enables Create.
    *h.fake.json.lock().unwrap() = Err("boom".into());
    h.set_type(CreateKeyType::String);
    h.set_type(CreateKeyType::Json);
    assert_eq!(h.form().json_module, Some(false));
    *h.fake.json.lock().unwrap() = Ok(true);
    h.set_type(CreateKeyType::String);
    h.set_type(CreateKeyType::Json);
    let form = h.form();
    assert_eq!(form.json_module, Some(true));
    assert!(form.error.is_empty());
    assert!(h.read(|d| !d.is_submit_disabled()));
}

#[gpui_kit::test]
fn empty_name_toasts_and_writes_nothing(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), None);
    h.fill_string("   ", "v");
    h.submit();
    assert!(h.fake.calls().is_empty());
    assert_eq!(h.form().error, "Enter a key name");
    assert_eq!(h.toasts(), [("Enter a key name".to_string(), 3_000)]);
    assert!(!h.closed());
}

#[gpui_kit::test]
fn invalid_expiry_toasts_and_writes_nothing(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), None);
    h.fill_string(KEY, "v");
    h.with(|d, window, cx| {
        d.set_expiry(ExpiryMode::Ttl, cx);
        d.set_ttl_text("0", window, cx);
    });
    h.submit();
    assert!(h.fake.calls().is_empty());
    let message = "Enter a positive whole-number TTL in seconds";
    assert_eq!(h.form().error, message);
    assert_eq!(h.toasts(), [(message.to_string(), 3_000)]);

    // A date is required, and a past one is refused (the clock is fixed in 2027).
    h.with(|d, _, cx| d.set_expiry(ExpiryMode::At, cx));
    h.submit();
    assert_eq!(h.form().error, "Select a valid expiration time");
    h.with(|d, _, cx| d.set_expire_at(Some(LocalDateTime::new(2001, 1, 1, 0, 0, 0)), cx));
    h.submit();
    assert_eq!(h.form().error, "Expiration time must be in the future");
    assert!(h.fake.calls().is_empty());
    assert_eq!(h.toasts().len(), 3);
}

#[gpui_kit::test]
fn nothing_written_reports_field_or_value_required(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), None);
    h.set_type(CreateKeyType::Hash);
    h.with(|d, window, cx| d.set_name(KEY, window, cx));
    h.submit();
    assert_eq!(h.form().error, "Enter a field name");
    assert_eq!(h.toasts(), [("Enter a field name".to_string(), 3_000)]);
    h.set_type(CreateKeyType::List);
    h.submit();
    assert_eq!(h.form().error, "Enter a value");
    h.set_type(CreateKeyType::Stream);
    h.submit();
    assert_eq!(h.form().error, "Enter a field name");
    // Nothing reached the server, not even the expiry command, and the form is still open.
    assert!(h.fake.calls().is_empty());
    assert!(!h.closed() && !h.read(|d| d.is_creating()));
}

#[gpui_kit::test]
fn partial_write_locks_name_and_type_and_removes_entry(cx: &mut TestAppContext) {
    let fake = Fake::new();
    fake.writes.lock().unwrap().extend([Reply::Now(Ok(())), Reply::Now(Err("OOM command not allowed".into()))]);
    let mut h = harness(cx, fake, None);
    h.set_type(CreateKeyType::Hash);
    h.with(|d, window, cx| {
        d.set_name(KEY, window, cx);
        d.add_entry(window, cx);
        d.set_entry(0, "a", "1", "0", window, cx);
        d.set_entry(1, "b", "2", "0", window, cx);
    });
    h.submit();
    let form = h.form();
    // The first entry was written and left the form; the failing one stays; the name and type are locked.
    assert!(form.partially_written && !form.creating);
    assert_eq!(form.entries.len(), 1);
    assert_eq!(form.entries[0].field, "b");
    let suffix = "Some entries were written. Fix the error and create again to write the remaining entries.";
    assert_eq!(form.error, format!("OOM command not allowed {suffix}"));
    assert_eq!(h.toasts(), [("OOM command not allowed".to_string(), 5_000)]);
    assert!(!h.closed());
    // The written part was reflected into the list.
    assert!(h.in_list(&key_raw()));
    h.set_type(CreateKeyType::List);
    assert_eq!(h.form().ty, CreateKeyType::Hash);
    // The second try writes the remaining entry only, then the policy and the read-back.
    let writes = h.fake.write_calls();
    assert_eq!(writes.len(), 2);
    h.submit();
    assert_eq!(h.fake.write_calls().len(), 3);
    assert!(h.closed());
}

#[gpui_kit::test]
fn stream_failure_before_any_write_keeps_the_form_without_a_suffix(cx: &mut TestAppContext) {
    let fake = Fake::new();
    fake.writes.lock().unwrap().push_back(Reply::Now(Err("ERR The ID specified in XADD is equal or smaller".into())));
    let mut h = harness(cx, fake, None);
    h.set_type(CreateKeyType::Stream);
    h.with(|d, window, cx| {
        d.set_name(KEY, window, cx);
        d.set_entry(0, "f", "v", "0", window, cx);
    });
    h.submit();
    let form = h.form();
    assert_eq!(form.error, "ERR The ID specified in XADD is equal or smaller");
    assert!(!form.partially_written && !h.closed());
    assert!(h.toasts().is_empty());
    assert_eq!(h.fake.calls().len(), 1);
}

#[gpui_kit::test]
fn key_expired_before_display_closes_with_toast(cx: &mut TestAppContext) {
    let fake = Fake::new();
    fake.value.lock().unwrap().push_back(Ok(RedisValue {
        key_display: KEY.into(),
        key_raw: key_raw(),
        ttl: -2,
        redis_type: "none".into(),
        data: RedisValueData::Unknown,
    }));
    let mut h = harness(cx, fake, None);
    h.fill_string(KEY, "v");
    h.submit();
    assert!(h.closed());
    assert!(!h.in_list(&key_raw()));
    assert_eq!(h.toasts(), [("The key expired before it could be displayed.".to_string(), 3_000)]);
    assert!(h.selected().is_empty());
}

#[gpui_kit::test]
fn single_value_failure_after_write_closes_and_toasts(cx: &mut TestAppContext) {
    let fake = Fake::new();
    fake.value.lock().unwrap().push_back(Err("connection reset".into()));
    let mut h = harness(cx, fake, None);
    h.fill_string(KEY, "v");
    h.submit();
    // The read-back after the write failed: the key is reflected once (a second read answers), the dialog closes
    // and the message is toasted.
    assert!(h.closed());
    assert!(h.in_list(&key_raw()));
    assert_eq!(h.toasts(), [("connection reset".to_string(), 5_000)]);
}

#[gpui_kit::test]
fn single_write_failure_keeps_the_form_with_the_error(cx: &mut TestAppContext) {
    let fake = Fake::new();
    fake.writes
        .lock()
        .unwrap()
        .push_back(Reply::Now(Err("READONLY You can't write against a read only replica.".into())));
    let mut h = harness(cx, fake, None);
    h.fill_string(KEY, "v");
    h.submit();
    assert!(!h.closed());
    assert_eq!(h.form().error, "READONLY You can't write against a read only replica.");
    assert_eq!(h.fake.calls().len(), 1);
    assert!(h.toasts().is_empty());
}

#[gpui_kit::test]
fn dialog_ignores_close_while_creating(cx: &mut TestAppContext) {
    let fake = Fake::new();
    let (tx, rx) = oneshot::channel();
    fake.writes.lock().unwrap().push_back(Reply::Later(rx));
    let mut h = harness(cx, fake, None);
    h.fill_string(KEY, "v");
    h.submit();
    assert!(h.read(|d| d.is_creating()));
    h.with(|d, window, cx| d.cancel(window, cx));
    h.settle();
    assert!(!h.closed(), "Cancel, Esc and the close button are ignored while a create runs");
    // A second submit while creating does nothing.
    h.submit();
    assert_eq!(h.fake.write_calls().len(), 1);
    // The type cannot change either.
    h.set_type(CreateKeyType::Hash);
    assert_eq!(h.form().ty, CreateKeyType::String);
    tx.send(Ok(())).unwrap();
    h.settle();
    assert!(h.closed());
    assert!(!h.read(|d| d.is_creating()));
}

#[gpui_kit::test]
fn cancel_closes_an_idle_dialog(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), None);
    h.with(|d, window, cx| d.cancel(window, cx));
    h.settle();
    assert!(h.closed());
    assert!(h.events.borrow().contains(&CreateKeyEvent::Closed));
    assert!(h.fake.calls().is_empty());
}

#[gpui_kit::test]
fn structured_list_writes_every_entry_in_order(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), None);
    h.set_type(CreateKeyType::List);
    h.with(|d, window, cx| {
        d.set_name(KEY, window, cx);
        d.add_entry(window, cx);
        d.add_entry(window, cx);
        d.set_entry(0, "", "one", "0", window, cx);
        d.set_entry(1, "", "", "0", window, cx);
        d.set_entry(2, "", "three", "0", window, cx);
    });
    h.submit();
    let raw = key_raw();
    assert_eq!(h.fake.write_calls(), [format!("rpush {raw} \"one\""), format!("rpush {raw} \"three\"")]);
    assert!(h.closed());
}

// -------------------------------------------------------------------------------------- fix round

/// M8: the submit path keeps a non-ASCII, whitespace-padded name byte-exact (`js_trim`, then the UTF-8 bytes).
#[gpui_kit::test]
fn submit_writes_and_selects_utf8_raw(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), None);
    h.fill_string("  用户:1 ", "v");
    h.submit();
    let raw = b64("用户:1");
    assert_eq!(h.fake.write_calls(), [format!("set {raw} \"v\"")]);
    assert_eq!(h.selected(), [raw.clone()]);
    assert!(h.in_list(&raw));
}

/// I4: `Debug` of the form, its entries and the dialog's events carries counts and lengths, never text.
#[gpui_kit::test]
fn debug_output_redacts_keys(cx: &mut TestAppContext) {
    let mut h = harness(cx, Fake::new(), None);
    h.set_type(CreateKeyType::Hash);
    h.with(|d, window, cx| {
        d.set_name("secret:name", window, cx);
        d.set_value_text("pw", window, cx);
    });
    let form = format!("{:?}", h.form());
    assert!(!form.contains("secret") && !form.contains("pw\""), "{form}");
    let entry = format!("{:?}", h.form().entries.first().cloned());
    assert!(!entry.contains("secret"), "{entry}");
    let raw = b64("secret:name");
    let events = format!(
        "{:?} {:?}",
        CreateKeyEvent::Selected(raw.clone().into()),
        CreateKeyEvent::Toast("secret:name failed".into(), 5_000)
    );
    assert!(!events.contains("secret") && !events.contains(&raw), "{events}");
}
