//! SQL formatter engine (P2.8 Ruling Q1).
//!
//! Tauri formats with DBX's wrapper `lib/sql/sqlFormatter.ts` ("SF") around the npm
//! `sql-formatter` 15.8.0. GPUI runs that same code: `scripts/gpui/sql-format-bundle.mjs`
//! bundles SF, `sqlFormatterConfig.ts` ("SFC") and `autoFormat.ts` into
//! `assets/sql-format/bundle.js`, which this module evaluates in QuickJS (`rquickjs`).
//! Output is identical by construction, and `tests/format_parity.rs` replays the Vue
//! output fixture byte for byte.
//!
//! Threading and memory: nothing runs until the first request. The first request spawns
//! the `sql-format` thread, which creates the QuickJS runtime and evaluates the bundle once.
//! The heap limit ([`MEMORY_LIMIT`]) leaves room for Vue's 1,000,000-character input cap; after a
//! request over [`LARGE_REQUEST_BYTES`] the runtime is dropped so its heap goes back to the OS.
//! Each request runs under an interrupt-handler deadline ([`JOB_DEADLINE`]) and stops as soon as
//! its caller drops the reply future, so one slow input cannot hold the queue. Requests reach it through a channel and answer through a
//! `futures` oneshot, so the UI thread never blocks: callers `.await` the returned future
//! inside `cx.spawn` and apply the result only while its [`FormatTicket`] is current
//! (Ruling R4).
//!
//! API (all return `impl Future<Output = Result<_, FormatError>> + Send + 'static`):
//! - [`SqlFormatEngine::format`] = `formatSqlText` (`SF:332`): throws on parse errors.
//! - [`SqlFormatEngine::format_for_editing`] = `formatSqlForEditing` (`SF:669`): a parse
//!   error returns the input unchanged; other errors (too large, XML) surface.
//! - [`SqlFormatEngine::format_for_display`] = `formatSqlForDisplay` (`SF:928`): never fails
//!   on SQL, returns the input on any formatter error.
//! - [`SqlFormatEngine::compress`] = `compressSqlText` (`SF:699`).
//! - [`SqlFormatEngine::auto_format`] = `detectAndFormatStructured` (`autoFormat.ts:39`).
//! - [`SqlFormatEngine::normalize_config`] / [`SqlFormatEngine::parse_config`] /
//!   [`SqlFormatEngine::serialize_config`] = `SFC:205` / `SFC:239` / `SFC:235`.
//!
//! The free functions ([`format`], [`compress`], ...) use the process-wide engine
//! ([`SqlFormatEngine::global`]).

pub mod config;
pub mod dialect;
pub mod editing;

use std::fmt;
use std::future::Future;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde_json::{json, Value};

pub use config::SqlFormatterSettings;
pub use dialect::{can_format, dialect_for, FormatDialect};

/// The committed bundle (`scripts/gpui/sql-format-bundle.mjs`).
pub const BUNDLE: &str = include_str!("../../assets/sql-format/bundle.js");

/// The global object the bundle assigns (`GLOBAL_NAME` in the generator).
const BUNDLE_GLOBAL: &str = "DbxSqlFormat";

/// QuickJS heap limit (Ruling Q1). A ceiling, not a reservation: the replayed bundle used
/// ~60 MB of V8 heap for 514 KB of SQL, QuickJS objects are larger, and Vue formats up to
/// 1,000,000 characters (`SF:334`).
const MEMORY_LIMIT: usize = 1024 * 1024 * 1024;
/// A request this large drops the runtime afterwards so the heap is returned.
const LARGE_REQUEST_BYTES: usize = 100 * 1024;
/// How long one request may run before the interrupt handler stops it. Vue formats
/// synchronously with no limit; this only bounds a runaway input.
pub const JOB_DEADLINE: Duration = Duration::from_secs(30);
/// The message of a request stopped by [`JOB_DEADLINE`].
pub const TIMED_OUT_MESSAGE: &str = "SQL formatting took too long and was stopped.";
/// QuickJS stack limit; the thread stack is larger so QuickJS's own check trips first.
const JS_STACK_LIMIT: usize = 4 * 1024 * 1024;
const THREAD_STACK: usize = 8 * 1024 * 1024;

/// `SF:335`: the message Vue shows for input over `MAX_SQL_FORMAT_CHARS` (1,000,000).
pub const TOO_LARGE_MESSAGE: &str = "SQL is too large to format safely.";

/// Request glue. `run(json)` calls one bundle export, settles a returned promise into a
/// JSON reply, and `take()` hands the reply to Rust after the job queue is drained.
const GLUE: &str = r#"(function () {
  var reply = null;
  var settle = function (value) { reply = JSON.stringify({ ok: value === undefined ? null : value }); };
  var fail = function (error) {
    var e = error && typeof error === "object" ? error : { message: String(error) };
    var out = { name: e.name === undefined ? "Error" : String(e.name), message: e.message === undefined ? String(error) : String(e.message) };
    if (e.detectedType !== undefined) out.detectedType = String(e.detectedType);
    reply = JSON.stringify({ error: out });
  };
  globalThis.__dbxSqlFormatRun = function (requestJson) {
    reply = null;
    try {
      var request = JSON.parse(requestJson);
      var result = globalThis.DbxSqlFormat[request.op].apply(null, request.args);
      if (result && typeof result.then === "function") result.then(settle, fail);
      else settle(result);
    } catch (error) {
      fail(error);
    }
  };
  globalThis.__dbxSqlFormatTake = function () {
    var out = reply;
    reply = null;
    return out;
  };
})();"#;

/// Why a format request did not produce text.
#[derive(Clone, PartialEq, Eq)]
pub enum FormatError {
    /// `SF:334-336`: over 1,000,000 characters. Displays Vue's message.
    TooLarge,
    /// `UnsupportedStructuredInputError` (`SF:41`): XML-looking input. Carries `detectedType`.
    /// The editor shows the toast `toolbar.formatAutoDetectFailed`.
    UnsupportedStructured(String),
    /// Any other formatter error (`Parse error: ...`) or an engine failure; the message is
    /// what Vue would show (`emit("formatError", e.message)`).
    Engine(String),
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str(TOO_LARGE_MESSAGE),
            Self::UnsupportedStructured(kind) => write!(f, "Cannot format {kind} content as SQL."),
            Self::Engine(message) => f.write_str(message),
        }
    }
}

/// Parse errors quote the SQL, so `Debug` (logs) prints only the length.
impl fmt::Debug for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge => f.write_str("TooLarge"),
            Self::UnsupportedStructured(kind) => f.debug_tuple("UnsupportedStructured").field(kind).finish(),
            Self::Engine(message) => write!(f, "Engine(<{} chars>)", message.chars().count()),
        }
    }
}

impl std::error::Error for FormatError {}

/// `StructuredFormatResult` (`autoFormat.ts:16`).
#[derive(Clone, PartialEq, Eq)]
pub enum StructuredFormat {
    /// Not JSON/XML: hand the text to the SQL formatter.
    Sql,
    Json(String),
    Xml(String),
    /// Structured-looking but invalid (`detectedType`); keep the text unchanged.
    Unsupported(String),
}

impl fmt::Debug for StructuredFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sql => f.write_str("Sql"),
            Self::Json(text) => write!(f, "Json(<{} chars>)", text.chars().count()),
            Self::Xml(text) => write!(f, "Xml(<{} chars>)", text.chars().count()),
            Self::Unsupported(kind) => f.debug_tuple("Unsupported").field(kind).finish(),
        }
    }
}

/// A request on the engine thread: the JSON call and where the JSON reply goes.
struct Job {
    request: String,
    reply: oneshot::Sender<Result<Value, String>>,
}

/// The formatter engine. Cheap to create; the thread starts on the first request.
pub struct SqlFormatEngine {
    sender: Mutex<Option<mpsc::Sender<Job>>>,
    deadline: Duration,
}

impl Default for SqlFormatEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl SqlFormatEngine {
    pub const fn new() -> Self {
        Self::with_deadline(JOB_DEADLINE)
    }

    /// An engine whose requests stop after `deadline` (tests use a short one).
    pub const fn with_deadline(deadline: Duration) -> Self {
        Self { sender: Mutex::new(None), deadline }
    }

    /// The process-wide engine the app uses.
    pub fn global() -> &'static Self {
        static ENGINE: OnceLock<SqlFormatEngine> = OnceLock::new();
        ENGINE.get_or_init(Self::new)
    }

    /// Whether the `sql-format` thread has been started.
    pub fn is_started(&self) -> bool {
        self.sender.lock().map(|s| s.is_some()).unwrap_or(false)
    }

    /// `formatSqlText(sql, dialect, settings)` (`SF:332`). `settings` is the stored
    /// `editorSettings.sqlFormatter` value; the bundle normalises it (`SF:345`).
    pub fn format(
        &self,
        sql: String,
        dialect: FormatDialect,
        settings: Value,
    ) -> impl Future<Output = Result<String, FormatError>> + Send + 'static {
        self.call_text("formatSqlText", json!([sql, dialect.as_str(), settings]))
    }

    /// `formatSqlForEditing` (`SF:669`): parse errors return `sql` unchanged.
    pub fn format_for_editing(
        &self,
        sql: String,
        dialect: FormatDialect,
        settings: Value,
    ) -> impl Future<Output = Result<String, FormatError>> + Send + 'static {
        self.call_text("formatSqlForEditing", json!([sql, dialect.as_str(), settings]))
    }

    /// `formatSqlForDisplay` (`SF:928`): any formatter error returns `sql` unchanged.
    pub fn format_for_display(
        &self,
        sql: String,
        dialect: FormatDialect,
        settings: Value,
    ) -> impl Future<Output = Result<String, FormatError>> + Send + 'static {
        self.call_text("formatSqlForDisplay", json!([sql, dialect.as_str(), settings]))
    }

    /// `compressSqlText(sql, dialect)` (`SF:699`).
    pub fn compress(
        &self,
        sql: String,
        dialect: FormatDialect,
    ) -> impl Future<Output = Result<String, FormatError>> + Send + 'static {
        self.call_text("compressSqlText", json!([sql, dialect.as_str()]))
    }

    /// `detectAndFormatStructured(text, { indentSize, useTabs })` (`autoFormat.ts:39`).
    pub fn auto_format(
        &self,
        text: String,
        indent_size: usize,
        use_tabs: bool,
    ) -> impl Future<Output = Result<StructuredFormat, FormatError>> + Send + 'static {
        let reply =
            self.call("detectAndFormatStructured", json!([text, { "indentSize": indent_size, "useTabs": use_tabs }]));
        async move { parse_structured(reply.await?) }
    }

    /// `normalizeSqlFormatterSettings(value)` (`SFC:205`): stored value → full settings.
    pub fn normalize_config(
        &self,
        value: Value,
    ) -> impl Future<Output = Result<SqlFormatterSettings, FormatError>> + Send + 'static {
        let reply = self.call("normalizeSqlFormatterSettings", json!([value]));
        async move { settings_from(&reply.await?) }
    }

    /// `parseSqlFormatterConfig(text)` (`SFC:239`). The inner `Err` is Vue's message
    /// ("Invalid JSON.", "Unknown formatter option: x.", ...).
    pub fn parse_config(
        &self,
        text: String,
    ) -> impl Future<Output = Result<Result<SqlFormatterSettings, String>, FormatError>> + Send + 'static {
        let reply = self.call("parseSqlFormatterConfig", json!([text]));
        async move {
            let value = reply.await?;
            if value["ok"] == Value::Bool(true) {
                Ok(Ok(settings_from(&value["settings"])?))
            } else {
                let message = value["message"]
                    .as_str()
                    .ok_or_else(|| FormatError::Engine("parseSqlFormatterConfig returned no message".into()))?;
                Ok(Err(message.to_owned()))
            }
        }
    }

    /// `serializeSqlFormatterConfig(settings)` (`SFC:235`): the Export / JSON-mode text.
    pub fn serialize_config(
        &self,
        settings: Value,
    ) -> impl Future<Output = Result<String, FormatError>> + Send + 'static {
        self.call_text("serializeSqlFormatterConfig", json!([settings]))
    }

    fn call_text(&self, op: &str, args: Value) -> impl Future<Output = Result<String, FormatError>> + Send + 'static {
        let reply = self.call(op, args);
        async move {
            match reply.await? {
                Value::String(text) => Ok(text),
                _ => Err(FormatError::Engine("formatter returned a non-string result".into())),
            }
        }
    }

    /// Queues one bundle call; the future resolves with its `ok` value or its mapped error.
    fn call(&self, op: &str, args: Value) -> impl Future<Output = Result<Value, FormatError>> + Send + 'static {
        let (reply, receiver) = oneshot::channel();
        let job = Job { request: json!({ "op": op, "args": args }).to_string(), reply };
        let queued = self.send(job);
        async move {
            queued?;
            let reply = receiver.await.map_err(|_| FormatError::Engine("SQL formatter engine stopped.".into()))?;
            parse_reply(reply.map_err(FormatError::Engine)?)
        }
    }

    /// Sends to the running thread, starting (or restarting) it when needed.
    fn send(&self, job: Job) -> Result<(), FormatError> {
        let mut sender = self.sender.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let job = match sender.as_ref() {
            Some(tx) => match tx.send(job) {
                Ok(()) => return Ok(()),
                // The thread is gone (it panicked); start a new one below.
                Err(mpsc::SendError(job)) => job,
            },
            None => job,
        };
        let (tx, rx) = mpsc::channel::<Job>();
        let deadline = self.deadline;
        std::thread::Builder::new()
            .name("sql-format".into())
            .stack_size(THREAD_STACK)
            .spawn(move || engine_thread(rx, deadline))
            .map_err(|error| FormatError::Engine(format!("Failed to start the SQL formatter: {error}")))?;
        tx.send(job).map_err(|_| FormatError::Engine("SQL formatter engine stopped.".into()))?;
        *sender = Some(tx);
        Ok(())
    }
}

/// Maps the glue reply (`{ ok }` or `{ error: { name, message, detectedType? } }`).
fn parse_reply(reply: Value) -> Result<Value, FormatError> {
    let Value::Object(mut reply) = reply else {
        return Err(FormatError::Engine("formatter returned an invalid reply".into()));
    };
    if let Some(value) = reply.remove("ok") {
        return Ok(value);
    }
    let error = reply.remove("error").unwrap_or(Value::Null);
    let message = error["message"].as_str().unwrap_or_default();
    if error["name"] == "UnsupportedStructuredInputError" {
        return Err(FormatError::UnsupportedStructured(error["detectedType"].as_str().unwrap_or("xml").to_owned()));
    }
    if message == TOO_LARGE_MESSAGE {
        return Err(FormatError::TooLarge);
    }
    Err(FormatError::Engine(message.to_owned()))
}

fn parse_structured(value: Value) -> Result<StructuredFormat, FormatError> {
    let text = |key: &str| value[key].as_str().map(str::to_owned);
    match value["kind"].as_str() {
        Some("sql") => Some(StructuredFormat::Sql),
        Some("json") => text("formatted").map(StructuredFormat::Json),
        Some("xml") => text("formatted").map(StructuredFormat::Xml),
        Some("unsupported") => text("detectedType").map(StructuredFormat::Unsupported),
        _ => None,
    }
    .ok_or_else(|| FormatError::Engine("detectAndFormatStructured returned an invalid result".into()))
}

fn settings_from(value: &Value) -> Result<SqlFormatterSettings, FormatError> {
    SqlFormatterSettings::from_normalized(value)
        .map_err(|error| FormatError::Engine(format!("Invalid formatter settings: {error}")))
}

type ReplySender = oneshot::Sender<Result<Value, String>>;

/// What the interrupt handler checks while a request runs: its deadline and whether the caller
/// still waits for the reply.
#[derive(Default)]
struct JobWatch {
    deadline: Option<Instant>,
    reply: Option<Arc<ReplySender>>,
}

impl JobWatch {
    fn should_interrupt(&self) -> bool {
        self.deadline.is_some_and(|deadline| Instant::now() >= deadline)
            || self.reply.as_ref().is_some_and(|reply| reply.is_canceled())
    }
}

type SharedWatch = Arc<Mutex<JobWatch>>;

fn lock_watch(watch: &SharedWatch) -> std::sync::MutexGuard<'_, JobWatch> {
    watch.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The QuickJS runtime with the bundle loaded.
struct Engine {
    _runtime: Runtime,
    context: Context,
}

impl Engine {
    fn start(watch: SharedWatch) -> Result<Self, String> {
        let runtime = Runtime::new().map_err(|error| format!("Failed to start the SQL formatter: {error}"))?;
        runtime.set_memory_limit(MEMORY_LIMIT);
        runtime.set_max_stack_size(JS_STACK_LIMIT);
        runtime.set_interrupt_handler(Some(Box::new(move || lock_watch(&watch).should_interrupt())));
        let context = Context::full(&runtime).map_err(|error| format!("Failed to start the SQL formatter: {error}"))?;
        context.with(|ctx| {
            ctx.eval::<(), _>(BUNDLE)
                .catch(&ctx)
                .map_err(|error| format!("Failed to load the SQL formatter: {error}"))?;
            ctx.eval::<(), _>(GLUE)
                .catch(&ctx)
                .map_err(|error| format!("Failed to load the SQL formatter: {error}"))?;
            ctx.globals()
                .get::<_, rquickjs::Object>(BUNDLE_GLOBAL)
                .catch(&ctx)
                .map(|_| ())
                .map_err(|error| format!("Failed to load the SQL formatter: {error}"))
        })?;
        Ok(Self { _runtime: runtime, context })
    }

    /// Runs one request to completion: call, drain the promise jobs, take the reply.
    fn run(&self, request: &str) -> Result<Value, String> {
        let reply = self.context.with(|ctx| {
            let run: Function =
                ctx.globals().get("__dbxSqlFormatRun").catch(&ctx).map_err(|error| error.to_string())?;
            run.call::<_, ()>((request,)).catch(&ctx).map_err(|error| error.to_string())?;
            while ctx.execute_pending_job() {}
            let take: Function =
                ctx.globals().get("__dbxSqlFormatTake").catch(&ctx).map_err(|error| error.to_string())?;
            take.call::<_, Option<String>>(()).catch(&ctx).map_err(|error| error.to_string())
        })?;
        let reply = reply.ok_or_else(|| "The SQL formatter did not settle the request.".to_owned())?;
        serde_json::from_str(&reply).map_err(|error| format!("Invalid formatter reply: {error}"))
    }
}

/// Engine-level failures that leave the QuickJS heap suspect: rebuild before the next job.
/// quickjs-ng reports a deep recursion as `RangeError: Maximum call stack size exceeded`
/// (`quickjs.c` `js_throw_stack_overflow`) and an exhausted heap as `out of memory`.
fn needs_restart(reply: &Result<Value, String>) -> bool {
    match reply {
        Err(_) => true,
        Ok(value) => {
            let error = &value["error"];
            error["name"] == "InternalError"
                || error["message"].as_str().is_some_and(|m| {
                    m.contains("out of memory")
                        || m.contains("stack overflow")
                        || m.contains("Maximum call stack size exceeded")
                })
        }
    }
}

fn engine_thread(jobs: mpsc::Receiver<Job>, deadline: Duration) {
    let watch: SharedWatch = Arc::default();
    let mut engine: Option<Engine> = None;
    while let Ok(job) = jobs.recv() {
        if job.reply.is_canceled() {
            continue;
        }
        if engine.is_none() {
            match Engine::start(watch.clone()) {
                Ok(started) => engine = Some(started),
                Err(message) => {
                    let _ = job.reply.send(Err(message));
                    continue;
                }
            }
        }
        let job_deadline = Instant::now() + deadline;
        let reply = Arc::new(job.reply);
        *lock_watch(&watch) = JobWatch { deadline: Some(job_deadline), reply: Some(reply.clone()) };
        let mut result = engine.as_ref().expect("engine started").run(&job.request);
        *lock_watch(&watch) = JobWatch::default();
        if result.is_err() && Instant::now() >= job_deadline {
            result = Err(TIMED_OUT_MESSAGE.to_owned());
        }
        if needs_restart(&result) || job.request.len() > LARGE_REQUEST_BYTES {
            engine = None;
        }
        if let Ok(reply) = Arc::try_unwrap(reply) {
            let _ = reply.send(result);
        }
    }
}

// ------------------------------------------------------------ global-engine shortcuts

/// [`SqlFormatEngine::format`] on the global engine.
pub fn format(
    sql: String,
    dialect: FormatDialect,
    settings: Value,
) -> impl Future<Output = Result<String, FormatError>> + Send + 'static {
    SqlFormatEngine::global().format(sql, dialect, settings)
}

/// [`SqlFormatEngine::format_for_editing`] on the global engine.
pub fn format_for_editing(
    sql: String,
    dialect: FormatDialect,
    settings: Value,
) -> impl Future<Output = Result<String, FormatError>> + Send + 'static {
    SqlFormatEngine::global().format_for_editing(sql, dialect, settings)
}

/// [`SqlFormatEngine::format_for_display`] on the global engine.
pub fn format_for_display(
    sql: String,
    dialect: FormatDialect,
    settings: Value,
) -> impl Future<Output = Result<String, FormatError>> + Send + 'static {
    SqlFormatEngine::global().format_for_display(sql, dialect, settings)
}

/// [`SqlFormatEngine::compress`] on the global engine.
pub fn compress(
    sql: String,
    dialect: FormatDialect,
) -> impl Future<Output = Result<String, FormatError>> + Send + 'static {
    SqlFormatEngine::global().compress(sql, dialect)
}

/// [`SqlFormatEngine::auto_format`] on the global engine.
pub fn auto_format(
    text: String,
    indent_size: usize,
    use_tabs: bool,
) -> impl Future<Output = Result<StructuredFormat, FormatError>> + Send + 'static {
    SqlFormatEngine::global().auto_format(text, indent_size, use_tabs)
}

// ------------------------------------------------------------ stale results (Ruling R4)

/// One format / compress request: its generation and the text it read.
#[derive(Clone, PartialEq, Eq)]
pub struct FormatTicket {
    generation: u64,
    source: String,
}

impl fmt::Debug for FormatTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FormatTicket")
            .field("generation", &self.generation)
            .field("source_len", &self.source.len())
            .finish()
    }
}

/// Drops out-of-date results (Ruling R4; Vue `QE:3626-3628` compares the editor state and
/// the formatted slice before dispatching). The editor calls [`FormatRequests::invalidate`]
/// on every edit or selection change, and applies a result only when
/// [`FormatRequests::accepts`] holds for the text now in the range.
#[derive(Debug, Default)]
pub struct FormatRequests {
    generation: u64,
}

impl FormatRequests {
    /// Starts a request for `source`; any earlier ticket stops being current.
    pub fn begin(&mut self, source: impl Into<String>) -> FormatTicket {
        self.generation += 1;
        FormatTicket { generation: self.generation, source: source.into() }
    }

    /// The editor changed: every outstanding ticket is out of date.
    pub fn invalidate(&mut self) {
        self.generation += 1;
    }

    /// Whether a result for `ticket` may replace `current_source` (the range's text now).
    pub fn accepts(&self, ticket: &FormatTicket, current_source: &str) -> bool {
        ticket.generation == self.generation && ticket.source == current_source
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::executor::block_on;
    use sha2::{Digest, Sha256};

    fn defaults() -> Value {
        SqlFormatterSettings::default().to_value()
    }

    #[test]
    fn engine_starts_lazily() {
        let engine = SqlFormatEngine::new();
        assert!(!engine.is_started(), "no thread before the first request");
        let pending = engine.compress("select  1".into(), FormatDialect::Generic);
        assert!(engine.is_started(), "the first request starts the thread");
        assert_eq!(block_on(pending).unwrap(), "select 1");
    }

    #[test]
    fn engine_survives_a_thrown_error() {
        let engine = SqlFormatEngine::new();
        // sqlFormatter.spec.ts "keeps incomplete editor SQL unchanged ...": formatSqlText throws.
        let error =
            block_on(engine.format("select *\nfrom dbname.\n;".into(), FormatDialect::Mysql, defaults())).unwrap_err();
        let FormatError::Engine(message) = &error else { panic!("expected a parse error, got {error:?}") };
        assert!(message.starts_with("Parse error at token:"), "{error}");
        // A call the bundle does not export throws a TypeError inside the engine.
        assert!(matches!(block_on(engine.call("noSuchExport", json!([]))), Err(FormatError::Engine(_))));
        assert_eq!(
            block_on(engine.format("select 1".into(), FormatDialect::Mysql, defaults())).unwrap(),
            "SELECT\n  1"
        );
        // formatSqlForEditing keeps the text on the same parse error.
        assert_eq!(
            block_on(engine.format_for_editing("select *\nfrom dbname.\n;".into(), FormatDialect::Mysql, defaults()))
                .unwrap(),
            "select *\nfrom dbname.\n;"
        );
    }

    #[test]
    fn too_large_sql_reports_vue_error() {
        let engine = SqlFormatEngine::new();
        let oversized = "x".repeat(1_000_001);
        let error = block_on(engine.format(oversized.clone(), FormatDialect::Postgres, defaults())).unwrap_err();
        assert_eq!(error, FormatError::TooLarge);
        assert_eq!(error.to_string(), "SQL is too large to format safely.");
        // SF:669: only parse errors are swallowed while editing.
        assert_eq!(
            block_on(engine.format_for_editing(oversized.clone(), FormatDialect::Mysql, defaults())).unwrap_err(),
            FormatError::TooLarge
        );
        // SF:928: display formatting returns the original text.
        assert_eq!(
            block_on(engine.format_for_display(oversized.clone(), FormatDialect::Postgres, defaults())).unwrap(),
            oversized
        );
    }

    #[test]
    fn xml_input_is_unsupported() {
        let engine = SqlFormatEngine::new();
        let xml = r#"<root><item id="1">value</item></root>"#;
        for dialect in [FormatDialect::Generic, FormatDialect::Postgres] {
            let error = block_on(engine.format(xml.into(), dialect, defaults())).unwrap_err();
            assert_eq!(error, FormatError::UnsupportedStructured("xml".into()));
        }
        assert_eq!(
            block_on(engine.auto_format("<root><item></root>".into(), 2, false)).unwrap(),
            StructuredFormat::Unsupported("xml".into())
        );
        assert_eq!(block_on(engine.auto_format("SELECT * FROM t".into(), 2, false)).unwrap(), StructuredFormat::Sql);
        assert_eq!(block_on(engine.format_for_display(xml.into(), FormatDialect::Generic, defaults())).unwrap(), xml);
    }

    #[test]
    fn stale_format_result_is_dropped() {
        let engine = SqlFormatEngine::new();
        let mut requests = FormatRequests::default();

        // An edit lands while the engine is working: the result is dropped.
        let ticket = requests.begin("select 1");
        let pending = engine.format("select 1".into(), FormatDialect::Generic, defaults());
        requests.invalidate();
        let formatted = block_on(pending).unwrap();
        assert_eq!(formatted, "SELECT\n  1");
        assert!(!requests.accepts(&ticket, "select 1"));

        // A newer request supersedes an older one.
        let older = requests.begin("select 1");
        let newer = requests.begin("select 2");
        assert!(!requests.accepts(&older, "select 1"));
        assert!(requests.accepts(&newer, "select 2"));

        // The text in the range changed without an invalidate: still dropped (QE:3626).
        assert!(!requests.accepts(&newer, "select 3"));
    }

    #[test]
    fn config_round_trips_through_the_engine() {
        let engine = SqlFormatEngine::new();
        let settings = block_on(engine.normalize_config(json!({ "keywordCase": "lower", "tabWidth": 3 }))).unwrap();
        assert_eq!(settings.keyword_case, config::SqlCase::Lower);
        assert_eq!(settings.tab_width, 2, "invalid values fall back to the default");
        let text = block_on(engine.serialize_config(settings.to_value())).unwrap();
        assert_eq!(block_on(engine.parse_config(text)).unwrap(), Ok(settings));
        assert_eq!(block_on(engine.parse_config("{".into())).unwrap(), Err("Invalid JSON.".to_owned()));
    }

    /// A DBX-shaped statement repeated to `chars` characters.
    fn large_script(chars: usize) -> String {
        let statement = "SELECT o.id, o.created_at, c.name AS customer_name, SUM(i.quantity * i.price) AS total \
FROM orders o JOIN customers c ON c.id = o.customer_id LEFT JOIN order_items i ON i.order_id = o.id \
WHERE o.status IN ('paid', 'shipped') GROUP BY o.id, o.created_at, c.name ORDER BY o.created_at DESC;\n";
        statement.repeat(chars / statement.len())
    }

    /// B1: Vue formats up to 1,000,000 characters (`SF:334`); the heap limit must allow it.
    /// Slow under QuickJS, so it runs at Build 2 with `--ignored`.
    #[test]
    #[ignore]
    fn format_handles_large_script() {
        let engine = SqlFormatEngine::with_deadline(Duration::from_secs(600));
        let sql = large_script(950_000);
        assert!(sql.len() > 900_000);
        let formatted = block_on(engine.format(sql, FormatDialect::Postgres, defaults()));
        assert!(formatted.is_ok(), "{formatted:?}");
        // The runtime was dropped after the large request; the next one starts a fresh one.
        assert_eq!(
            block_on(engine.format("select 1".into(), FormatDialect::Generic, defaults())).unwrap(),
            "SELECT\n  1"
        );
    }

    /// B2: a request past its deadline is interrupted, reported, and the engine keeps serving.
    #[test]
    fn slow_request_is_interrupted_and_engine_recovers() {
        let engine = SqlFormatEngine::with_deadline(Duration::from_millis(50));
        let error = block_on(engine.format(large_script(400_000), FormatDialect::Postgres, defaults())).unwrap_err();
        assert_eq!(error, FormatError::Engine(TIMED_OUT_MESSAGE.into()));
        assert_eq!(block_on(engine.compress("select  1".into(), FormatDialect::Generic)).unwrap(), "select 1");
    }

    /// B2: a dropped reply future stops the running request, so the next one is not held.
    #[test]
    fn dropped_request_does_not_block_the_queue() {
        let engine = SqlFormatEngine::with_deadline(Duration::from_secs(600));
        // Warm up so the next request is the slow one.
        block_on(engine.compress("select 1".into(), FormatDialect::Generic)).unwrap();
        let slow = engine.format(large_script(900_000), FormatDialect::Postgres, defaults());
        drop(slow);
        let started = Instant::now();
        assert_eq!(block_on(engine.compress("select  2".into(), FormatDialect::Generic)).unwrap(), "select 2");
        assert!(started.elapsed() < Duration::from_secs(20), "the dropped request kept the queue busy");
    }

    /// B6: quickjs-ng's stack-overflow message rebuilds the engine.
    #[test]
    fn stack_overflow_message_restarts_engine() {
        let reply = Ok(json!({ "error": { "name": "RangeError", "message": "Maximum call stack size exceeded" } }));
        assert!(needs_restart(&reply));
        assert!(!needs_restart(&Ok(json!({ "error": { "name": "Error", "message": "Parse error at token: x" } }))));
    }

    #[test]
    fn format_error_debug_hides_sql() {
        let error = FormatError::Engine("Parse error: Unexpected \"secret_table\"".into());
        assert!(!format!("{error:?}").contains("secret_table"));
        assert!(error.to_string().contains("secret_table"));
    }

    /// The embedded bundle is the committed file, and its header hash matches its body.
    #[test]
    fn embedded_bundle_header_hash_matches() {
        let committed =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/sql-format/bundle.js")).unwrap();
        assert_eq!(BUNDLE, committed, "the binary embeds the committed bundle");
        let marker = "// bundleSha256: ";
        let start = BUNDLE.find(marker).expect("bundle header has bundleSha256") + marker.len();
        let line_end = start + BUNDLE[start..].find('\n').expect("header line ends");
        let expected = &BUNDLE[start..line_end];
        let actual = format!("{:x}", Sha256::digest(BUNDLE[line_end + 1..].as_bytes()));
        assert_eq!(actual, expected, "bundle body was edited by hand; regenerate it");
    }

    /// The header's source hashes match the Vue files on disk (a Rust-side drift check).
    #[test]
    fn embedded_bundle_sources_match_vue() {
        let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut checked = 0;
        for line in BUNDLE.lines().take_while(|line| line.starts_with("// ")) {
            let Some(rest) = line.strip_prefix("// source: ") else { continue };
            let (path, hash) = rest.split_once(" sha256=").expect("source line has a hash");
            let source = std::fs::read(repo.join(path)).unwrap_or_else(|_| panic!("missing {path}"));
            assert_eq!(
                format!("{:x}", Sha256::digest(&source)),
                hash,
                "{path} changed; run node scripts/gpui/sql-format-bundle.mjs"
            );
            checked += 1;
        }
        assert!(checked >= 3, "header lists the SF, SFC and autoFormat sources");
    }
}
