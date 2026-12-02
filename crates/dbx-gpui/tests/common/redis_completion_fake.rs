//! A `RedisConsoleBackend` whose command docs and key names are programmable (P5.4 Task 3, editor tests): each answer is
//! immediate, held on a oneshot channel or an error, and every call is counted. The default docs are the server's
//! documents of `RedisKeyBrowser.expiry.spec.ts:456-463` (`completionCommands`), the default keys `["user:1"]`
//! (`:506`). Used with `#[path = "common/redis_completion_fake.rs"] mod fake;`.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use dbx_app::redis::{RedisCommandResult, RedisCommandSafety, RedisNodeEndpoint};
use dbx_core::history::HistoryEntry;
use dbx_gpui::redis::console_backend::RedisConsoleBackend;
use dbx_gpui::redis::docs::{parse_command_documentation, CommandDoc};
use futures::channel::oneshot;
use futures::future::BoxFuture;
use serde_json::{json, Value};

pub type Answer<T> = Result<T, String>;

pub enum Reply<T> {
    Now(Answer<T>),
    Later(oneshot::Receiver<Answer<T>>),
}

/// `expiry.spec.ts:456-463`, in the server's shape.
pub fn raw_module_docs() -> Value {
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

pub fn module_docs() -> Vec<CommandDoc> {
    parse_command_documentation(&raw_module_docs())
}

/// The module docs and the XREAD document of `expiry.spec.ts:1095-1107`.
pub fn stream_docs() -> Vec<CommandDoc> {
    let mut raw = raw_module_docs();
    raw["xread"] = json!({"group": "stream", "arity": -4, "key_specs": [], "arguments": [
        {"name": "count", "token": "COUNT", "type": "integer", "flags": ["optional"]},
        {"name": "streams", "token": "STREAMS", "type": "block", "arguments": [{"name": "key", "type": "key", "flags": ["multiple"]}]},
    ]});
    parse_command_documentation(&raw)
}

/// The GETBIT document of `expiry.spec.ts:1136-1147`.
pub fn getbit_docs() -> Vec<CommandDoc> {
    parse_command_documentation(&json!({"getbit": {"group": "bitmap", "arity": 3,
        "key_specs": [{"begin_search": {"type": "index", "spec": {"index": 1}}, "find_keys": {"type": "range", "spec": {"lastkey": 0, "keystep": 1, "limit": 0}}}],
        "arguments": [{"name": "key", "type": "key"}, {"name": "offset", "type": "integer"}]}}))
}

#[derive(Default)]
struct Inner {
    docs: VecDeque<Reply<Vec<CommandDoc>>>,
    keys: VecDeque<Reply<Vec<String>>>,
    docs_calls: Vec<(String, u32)>,
    keys_calls: Vec<(String, u32)>,
    executes: Vec<(String, u32, String, bool)>,
}

#[derive(Clone, Default)]
pub struct Fake(Arc<Mutex<Inner>>);

impl Fake {
    pub fn push_docs(&self, reply: Reply<Vec<CommandDoc>>) {
        self.0.lock().unwrap().docs.push_back(reply);
    }

    pub fn docs_later(&self) -> oneshot::Sender<Answer<Vec<CommandDoc>>> {
        let (tx, rx) = oneshot::channel();
        self.push_docs(Reply::Later(rx));
        tx
    }

    pub fn push_keys(&self, reply: Reply<Vec<String>>) {
        self.0.lock().unwrap().keys.push_back(reply);
    }

    pub fn keys_later(&self) -> oneshot::Sender<Answer<Vec<String>>> {
        let (tx, rx) = oneshot::channel();
        self.push_keys(Reply::Later(rx));
        tx
    }

    pub fn docs_calls(&self) -> Vec<(String, u32)> {
        self.0.lock().unwrap().docs_calls.clone()
    }

    pub fn keys_calls(&self) -> Vec<(String, u32)> {
        self.0.lock().unwrap().keys_calls.clone()
    }

    pub fn executes(&self) -> Vec<(String, u32, String, bool)> {
        self.0.lock().unwrap().executes.clone()
    }
}

async fn answer<T>(reply: Reply<T>) -> Answer<T> {
    match reply {
        Reply::Now(answer) => answer,
        Reply::Later(rx) => rx.await.unwrap_or_else(|_| Err("answer dropped".into())),
    }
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
        self.0.lock().unwrap().executes.push((connection_id.to_string(), db, command.to_string(), skip_safety_check));
        let command = command.to_string();
        Box::pin(
            async move { Ok(RedisCommandResult { command, safety: RedisCommandSafety::Allowed, value: json!("OK") }) },
        )
    }

    fn command_docs(&self, connection_id: &str, db: u32) -> BoxFuture<'static, Result<Vec<CommandDoc>, String>> {
        let mut inner = self.0.lock().unwrap();
        inner.docs_calls.push((connection_id.to_string(), db));
        let reply = inner.docs.pop_front().unwrap_or_else(|| Reply::Now(Ok(module_docs())));
        Box::pin(answer(reply))
    }

    fn scan_completion_keys(&self, connection_id: &str, db: u32) -> BoxFuture<'static, Result<Vec<String>, String>> {
        let mut inner = self.0.lock().unwrap();
        inner.keys_calls.push((connection_id.to_string(), db));
        let reply = inner.keys.pop_front().unwrap_or_else(|| Reply::Now(Ok(vec!["user:1".to_string()])));
        Box::pin(answer(reply))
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
