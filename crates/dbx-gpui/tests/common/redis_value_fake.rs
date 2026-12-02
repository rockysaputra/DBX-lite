//! The scripted `RedisValueBackend` every P5.3 test uses: it records each call as `(method, args)` (the key raw
//! first), answers from per-method queues, and can hold an answer on a oneshot channel (`defer`) so a test decides
//! when, and in which order, a read lands. No sleeps. Pull it in with
//! `#[path = "common/redis_value_fake.rs"] mod redis_value_fake;`.
#![allow(dead_code)]

use std::any::Any;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use dbx_app::redis::{
    RedisBlob, RedisCollectionPage, RedisHashItem, RedisListItem, RedisSetItem, RedisStreamPage, RedisValue,
    RedisValueData, RedisZsetItem,
};
use dbx_core::db::redis_driver::RedisBlobEncoding;
use dbx_gpui::redis::keylist::RawKey;
use dbx_gpui::redis::value::backend::{Clock, Fut, KeyRef, LoadMore, RedisValueBackend};
use futures::channel::oneshot;

pub const CONN: &str = "conn";
pub const DB: u32 = 0;

pub fn b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text.as_bytes())
}

pub fn key(name: &str) -> KeyRef {
    KeyRef { connection_id: CONN.into(), db: DB, key_raw: Arc::from(b64(name).as_str()) }
}

pub fn raw(name: &str) -> RawKey {
    Arc::from(b64(name).as_str())
}

pub fn blob(text: &str) -> RedisBlob {
    RedisBlob { raw_base64: b64(text), encoding: RedisBlobEncoding::Utf8 }
}

pub fn binary_blob(bytes: &[u8]) -> RedisBlob {
    RedisBlob {
        raw_base64: base64::engine::general_purpose::STANDARD.encode(bytes),
        encoding: RedisBlobEncoding::Binary,
    }
}

fn value(name: &str, ttl: i64, redis_type: &str, data: RedisValueData) -> RedisValue {
    RedisValue { key_display: name.into(), key_raw: b64(name), ttl, redis_type: redis_type.into(), data }
}

pub fn string_value(name: &str, text: &str, ttl: i64) -> RedisValue {
    value(name, ttl, "string", RedisValueData::String { content: blob(text), total_bytes: None, truncated: false })
}

pub fn json_value(name: &str, text: &str, ttl: i64) -> RedisValue {
    value(name, ttl, "ReJSON-RL", RedisValueData::Json { value: text.into() })
}

pub fn none_value(name: &str) -> RedisValue {
    value(name, -2, "none", RedisValueData::Unknown)
}

pub fn unknown_value(name: &str) -> RedisValue {
    value(name, -1, "module", RedisValueData::Unknown)
}

pub fn list_value(name: &str, items: &[&str], total: u64, ttl: i64) -> RedisValue {
    let items = items
        .iter()
        .enumerate()
        .map(|(index, text)| RedisListItem { index: index as u64, value: blob(text) })
        .collect();
    value(name, ttl, "list", RedisValueData::List { items, total, scan_cursor: None })
}

pub fn set_value(name: &str, members: &[&str], ttl: i64) -> RedisValue {
    let items = members.iter().map(|text| RedisSetItem { member: blob(text) }).collect();
    value(name, ttl, "set", RedisValueData::Set { items, total: members.len() as u64, scan_cursor: None })
}

pub fn hash_value(name: &str, pairs: &[(&str, &str)], ttl: i64) -> RedisValue {
    let items = pairs
        .iter()
        .map(|(field, text)| RedisHashItem { field: blob(field), value: blob(text), field_ttl: None })
        .collect();
    value(name, ttl, "hash", RedisValueData::Hash { items, total: pairs.len() as u64, scan_cursor: None })
}

pub fn zset_value(name: &str, members: &[(&str, &str)], ttl: i64) -> RedisValue {
    let items =
        members.iter().map(|(text, score)| RedisZsetItem { score: (*score).into(), member: blob(text) }).collect();
    value(name, ttl, "zset", RedisValueData::Zset { items, total: members.len() as u64, scan_cursor: None })
}

pub fn zset_page(members: &[(&str, &str)]) -> RedisCollectionPage {
    let items =
        members.iter().map(|(text, score)| RedisZsetItem { score: (*score).into(), member: blob(text) }).collect();
    RedisCollectionPage::Zset { items, scan_cursor: None }
}

/// One recorded call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    pub method: &'static str,
    /// The key raw first, then the other arguments as text.
    pub args: Vec<String>,
}

pub enum Reply<T> {
    Now(Result<T, String>),
    Later(oneshot::Receiver<Result<T, String>>),
}

#[derive(Default)]
struct State {
    calls: Vec<Call>,
    queues: HashMap<&'static str, VecDeque<Box<dyn Any + Send>>>,
}

#[derive(Clone, Default)]
pub struct FakeValueBackend {
    state: Arc<Mutex<State>>,
}

impl FakeValueBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues the next answer of `method`.
    pub fn push<T: Send + 'static>(&self, method: &'static str, reply: Reply<T>) {
        self.state.lock().unwrap().queues.entry(method).or_default().push_back(Box::new(reply));
    }

    pub fn push_ok<T: Send + 'static>(&self, method: &'static str, answer: T) {
        self.push(method, Reply::Now(Ok(answer)));
    }

    pub fn push_err<T: Send + 'static>(&self, method: &'static str, message: &str) {
        self.push::<T>(method, Reply::Now(Err(message.to_string())));
    }

    /// Queues an answer the test sends later.
    pub fn defer<T: Send + 'static>(&self, method: &'static str) -> oneshot::Sender<Result<T, String>> {
        let (tx, rx) = oneshot::channel();
        self.push(method, Reply::Later(rx));
        tx
    }

    pub fn push_value(&self, value: RedisValue) {
        self.push_ok("get_value", value);
    }

    pub fn defer_value(&self) -> oneshot::Sender<Result<RedisValue, String>> {
        self.defer("get_value")
    }

    pub fn calls(&self) -> Vec<Call> {
        self.state.lock().unwrap().calls.clone()
    }

    pub fn calls_of(&self, method: &str) -> Vec<Call> {
        self.calls().into_iter().filter(|call| call.method == method).collect()
    }

    pub fn count(&self, method: &str) -> usize {
        self.calls_of(method).len()
    }

    pub fn clear_calls(&self) {
        self.state.lock().unwrap().calls.clear();
    }

    fn answer<T: Send + 'static>(&self, method: &'static str, args: Vec<String>, fallback: Option<T>) -> Fut<T> {
        let mut state = self.state.lock().unwrap();
        state.calls.push(Call { method, args });
        let reply = state.queues.get_mut(method).and_then(VecDeque::pop_front);
        drop(state);
        let reply =
            reply.map(|boxed| *boxed.downcast::<Reply<T>>().unwrap_or_else(|_| panic!("{method}: wrong answer type")));
        Box::pin(async move {
            match reply {
                Some(Reply::Now(result)) => result,
                Some(Reply::Later(rx)) => rx.await.unwrap_or_else(|_| Err("answer dropped".into())),
                None => fallback.ok_or_else(|| format!("{method}: no scripted answer")),
            }
        })
    }

    fn write(&self, method: &'static str, k: &KeyRef, rest: Vec<String>) -> Fut<()> {
        let mut args = vec![k.key_raw.to_string()];
        args.extend(rest);
        self.answer(method, args, Some(()))
    }
}

impl RedisValueBackend for FakeValueBackend {
    fn get_value(&self, k: KeyRef) -> Fut<RedisValue> {
        self.answer("get_value", vec![k.key_raw.to_string()], None)
    }
    fn load_more(&self, r: LoadMore) -> Fut<RedisCollectionPage> {
        let args = vec![
            r.key.key_raw.to_string(),
            r.key_type.clone(),
            r.cursor.to_string(),
            r.count.to_string(),
            r.filter.clone().unwrap_or_default(),
            r.sort_direction.clone().unwrap_or_default(),
        ];
        self.answer("load_more", args, None)
    }
    fn stream_entries(&self, k: KeyRef, cursor: Option<String>) -> Fut<RedisStreamPage> {
        self.answer("stream_entries", vec![k.key_raw.to_string(), cursor.unwrap_or_default()], None)
    }
    fn set_string(&self, k: KeyRef, value: String) -> Fut<()> {
        self.write("set_string", &k, vec![value])
    }
    fn json_set(&self, k: KeyRef, value: String) -> Fut<()> {
        self.write("json_set", &k, vec![value])
    }
    fn delete_key(&self, k: KeyRef) -> Fut<()> {
        self.write("delete_key", &k, vec![])
    }
    fn rename_key(&self, k: KeyRef, new_raw: RawKey) -> Fut<()> {
        self.write("rename_key", &k, vec![new_raw.to_string()])
    }
    fn set_ttl(&self, k: KeyRef, ttl: i64) -> Fut<()> {
        self.write("set_ttl", &k, vec![ttl.to_string()])
    }
    fn set_expire_at(&self, k: KeyRef, at: i64) -> Fut<()> {
        self.write("set_expire_at", &k, vec![at.to_string()])
    }
    fn hash_set(&self, k: KeyRef, field: String, value: String) -> Fut<()> {
        self.write("hash_set", &k, vec![field, value])
    }
    fn hash_del(&self, k: KeyRef, field: String) -> Fut<()> {
        self.write("hash_del", &k, vec![field])
    }
    fn hash_field_update(&self, k: KeyRef, old_field: String, new_field: String, value: String) -> Fut<()> {
        self.write("hash_field_update", &k, vec![old_field, new_field, value])
    }
    fn hash_field_set_ttl(&self, k: KeyRef, field: String, ttl: i64) -> Fut<()> {
        self.write("hash_field_set_ttl", &k, vec![field, ttl.to_string()])
    }
    fn hash_field_set_expire_at(&self, k: KeyRef, field: String, at: i64) -> Fut<()> {
        self.write("hash_field_set_expire_at", &k, vec![field, at.to_string()])
    }
    fn list_push(&self, k: KeyRef, value: String) -> Fut<()> {
        self.write("list_push", &k, vec![value])
    }
    fn list_set(&self, k: KeyRef, index: i64, value: String) -> Fut<()> {
        self.write("list_set", &k, vec![index.to_string(), value])
    }
    fn list_remove(&self, k: KeyRef, index: i64) -> Fut<()> {
        self.write("list_remove", &k, vec![index.to_string()])
    }
    fn set_add(&self, k: KeyRef, member: String) -> Fut<()> {
        self.write("set_add", &k, vec![member])
    }
    fn set_remove(&self, k: KeyRef, member: String) -> Fut<()> {
        self.write("set_remove", &k, vec![member])
    }
    fn zadd(&self, k: KeyRef, member: String, score: f64) -> Fut<()> {
        self.write("zadd", &k, vec![member, score.to_string()])
    }
    fn zrem(&self, k: KeyRef, member: String) -> Fut<()> {
        self.write("zrem", &k, vec![member])
    }
    fn zset_update(&self, k: KeyRef, original: String, expected: String, member: String, score: String) -> Fut<bool> {
        self.answer("zset_update", vec![k.key_raw.to_string(), original, expected, member, score], Some(false))
    }
}

/// A clock a test moves by hand: `advance` bumps it and runs the gpui test clock in step (see the tests' harness,
/// which calls `cx.executor().advance_clock` in one-second steps so every looping timer re-arms).
#[derive(Clone)]
pub struct FakeClock(pub Rc<Cell<i64>>);

impl FakeClock {
    pub fn new(start_ms: i64) -> Self {
        FakeClock(Rc::new(Cell::new(start_ms)))
    }
    pub fn set(&self, ms: i64) {
        self.0.set(ms);
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.0.get()
    }
}
