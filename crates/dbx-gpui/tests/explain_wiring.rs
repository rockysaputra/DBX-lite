//! Explain wired into the query tab (plan P4.1 Task 6): the toolbar Explain / Stop button and the
//! Autotrace toggle, the `explainSql` shortcut, the parameter dialog, the result pane's Explain Plan
//! button, `hasQueryOutput`, the saved `explain` view and the tab activity mirror (R14).
//!
//! The run is driven through a fake `ExplainBackend` injected with `set_explain_backend`; the query
//! surface sits over the SQLite fixture, typed as PostgreSQL / SQL Server through `set_connection`
//! (the fake answers every backend call, so nothing reaches a server). A gate on the fake's
//! `execute_query` keeps a run in flight. Vue: `SE:638-699`, `ET:401-453`, `QE:2232-2241`, `CA:575`,
//! `QO:6`, `QS:3472`, `:4474`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::db::QueryResult;
use dbx_core::models::connection::ConnectionConfig;
use dbx_core::query::ExecuteMultiResult;
use dbx_core::query_execution_sql::ExplainFormat;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::connection_dialog::overlay::OverlayHost;
use dbx_gpui::explain::run::{build_explain, ExplainBackend, ExplainCall, ExplainRefusal};
use dbx_gpui::explain::state::{explain_mode, ExplainMode, ExplainState};
use dbx_gpui::i18n::{t, I18n, Locale};
use dbx_gpui::query::executor::QueryTarget;
use dbx_gpui::query::fixture::{open_fixture_session, FixtureRoot};
use dbx_gpui::query::results::OutputView;
use dbx_gpui::query::rules;
use dbx_gpui::query::QuerySurface;
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::settings::SettingsStore;
use dbx_gpui::workspace::title_bar::Toast;
use dbx_gpui::workspace::Workspace;
use futures::channel::oneshot;
use futures::future::BoxFuture;
use gpui_kit::prelude::*;
use gpui_kit::{div, px, size, Context, Entity, Modifiers, TestAppContext, VisualTestContext, Window};
use serde_json::{json, Value};

const PG_PLAN: &str =
    r#"[{"Plan":{"Node Type":"Sort","Startup Cost":1.0,"Total Cost":10.5,"Plan Rows":5,"Plan Width":8}}]"#;

// ---------------------------------------------------------------------------------------------
// The fake backend
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Rec {
    Build { db: String, format: Option<ExplainFormat>, analyze: bool },
    Ensure(String),
    Query { sql: String, execution_id: Option<String>, session: String },
    Multi { sql: String },
    Close(String),
    Cancel(String),
}

struct Fake {
    log: RefCell<Vec<Rec>>,
    /// The next `execute_query` answer (the PostgreSQL plan when unset).
    answer: RefCell<Option<Result<QueryResult, String>>>,
    /// When set, the next `execute_query` waits for it.
    gate: RefCell<Option<oneshot::Receiver<Result<QueryResult, String>>>>,
    /// The `ensure_connected` answer (Ok when unset).
    ensure: RefCell<Result<(), String>>,
    /// The Oracle agent's answer (an empty plan when unset).
    agent: RefCell<Option<Result<String, String>>>,
}

impl Fake {
    fn new() -> Rc<Self> {
        Rc::new(Self {
            log: RefCell::new(Vec::new()),
            answer: RefCell::new(None),
            gate: RefCell::new(None),
            ensure: RefCell::new(Ok(())),
            agent: RefCell::new(None),
        })
    }

    /// Holds the next query until the returned sender fires.
    fn hold(&self) -> oneshot::Sender<Result<QueryResult, String>> {
        let (tx, rx) = oneshot::channel();
        *self.gate.borrow_mut() = Some(rx);
        tx
    }

    fn answer_with(&self, answer: Result<QueryResult, String>) {
        *self.answer.borrow_mut() = Some(answer);
    }

    fn log(&self) -> Vec<Rec> {
        self.log.borrow().clone()
    }

    fn builds(&self) -> Vec<(String, Option<ExplainFormat>, bool)> {
        self.log()
            .into_iter()
            .filter_map(|rec| match rec {
                Rec::Build { db, format, analyze } => Some((db, format, analyze)),
                _ => None,
            })
            .collect()
    }

    fn queries(&self) -> Vec<String> {
        self.log()
            .into_iter()
            .filter_map(|rec| if let Rec::Query { sql, .. } = rec { Some(sql) } else { None })
            .collect()
    }

    fn closes(&self) -> usize {
        self.log().iter().filter(|rec| matches!(rec, Rec::Close(_))).count()
    }

    fn cancels(&self) -> Vec<String> {
        self.log().into_iter().filter_map(|rec| if let Rec::Cancel(id) = rec { Some(id) } else { None }).collect()
    }
}

fn query_result(value: Value) -> QueryResult {
    let mut base = json!({"columns": [], "rows": [], "affected_rows": 0, "execution_time_ms": 1});
    for (key, item) in value.as_object().cloned().unwrap_or_default() {
        base[key] = item;
    }
    serde_json::from_value(base).expect("query result")
}

fn plan_result() -> QueryResult {
    query_result(json!({"columns": ["QUERY PLAN"], "rows": [[PG_PLAN]]}))
}

impl ExplainBackend for Fake {
    fn build(
        &self,
        db_type: &str,
        sql: &str,
        format: Option<ExplainFormat>,
        analyze: bool,
    ) -> Result<String, ExplainRefusal> {
        self.log.borrow_mut().push(Rec::Build { db: db_type.to_string(), format, analyze });
        build_explain(db_type, sql, format, analyze)
    }

    fn ensure_connected(&self, connection_id: &str) -> BoxFuture<'static, Result<(), String>> {
        self.log.borrow_mut().push(Rec::Ensure(connection_id.to_string()));
        Box::pin(std::future::ready(self.ensure.borrow().clone()))
    }

    fn execute_query(&self, call: ExplainCall) -> BoxFuture<'static, Result<QueryResult, String>> {
        self.log.borrow_mut().push(Rec::Query {
            sql: call.sql.clone(),
            execution_id: call.execution_id.clone(),
            session: call.client_session.clone(),
        });
        if let Some(gate) = self.gate.borrow_mut().take() {
            return Box::pin(async move { gate.await.unwrap_or_else(|_| Err("gate dropped".to_string())) });
        }
        let answer = self.answer.borrow_mut().take().unwrap_or_else(|| Ok(plan_result()));
        Box::pin(std::future::ready(answer))
    }

    fn execute_multi(&self, call: ExplainCall) -> BoxFuture<'static, Result<Vec<ExecuteMultiResult>, String>> {
        self.log.borrow_mut().push(Rec::Multi { sql: call.sql });
        Box::pin(std::future::ready(Ok(Vec::new())))
    }

    fn agent_explain(&self, _target: &QueryTarget, _sql: &str) -> BoxFuture<'static, Result<String, String>> {
        let answer = self.agent.borrow().clone().unwrap_or_else(|| Ok(String::new()));
        Box::pin(std::future::ready(answer))
    }

    fn close_session(&self, _target: &QueryTarget, client_session: &str) -> BoxFuture<'static, ()> {
        self.log.borrow_mut().push(Rec::Close(client_session.to_string()));
        Box::pin(std::future::ready(()))
    }

    fn cancel(&self, execution_id: &str) -> BoxFuture<'static, Result<bool, String>> {
        self.log.borrow_mut().push(Rec::Cancel(execution_id.to_string()));
        Box::pin(std::future::ready(Ok(true)))
    }
}

// ---------------------------------------------------------------------------------------------
// The rig
// ---------------------------------------------------------------------------------------------

/// A surface over the fixture, next to the app's overlay layers so the parameter dialog opens.
struct Host {
    surface: Entity<QuerySurface>,
    overlay: Entity<OverlayHost>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.surface.clone()).child(self.overlay.clone())
    }
}

struct Rig {
    surface: Entity<QuerySurface>,
    cx: VisualTestContext,
    fake: Rc<Fake>,
    _root: FixtureRoot,
}

fn wait_until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    for _ in 0..2_000 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out");
}

fn connection(id: &str, db_type: &str) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": "Explain", "db_type": db_type, "host": "127.0.0.1", "port": 1, "username": "u",
        "password": "",
    }))
    .expect("connection")
}

fn init(cx: &mut TestAppContext) {
    cx.executor().allow_parking(); // dbx-core runs on its own tokio threads
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(I18n::new(Locale::En));
    });
}

/// A window with one query surface typed as `db_type` (`None` keeps the fixture's SQLite).
fn open(cx: &mut TestAppContext, db_type: Option<&str>, width: f32) -> Rig {
    let root = FixtureRoot::create().expect("fixture root");
    let session = open_fixture_session(&root).expect("fixture session");
    let fake = Fake::new();
    let backend = fake.clone();
    let db_type = db_type.map(str::to_string);
    let slot: Rc<RefCell<Option<Entity<QuerySurface>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let surface = cx.new(|cx| QuerySurface::for_fixture(&session, "", window, cx));
        surface.update(cx, |surface, cx| {
            if let Some(db_type) = &db_type {
                surface.set_connection(Some(connection(&session.connection_id, db_type)), cx);
            }
            surface.set_explain_backend(backend);
        });
        *out.borrow_mut() = Some(surface.clone());
        let overlay = OverlayHost::install(window, cx);
        let host = cx.new(|_| Host { surface, overlay });
        gpui_kit::component::Root::new(host, window, cx)
    });
    let surface = slot.borrow_mut().take().expect("query surface");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(width), px(900.)));
    Rig { surface, cx, fake, _root: root }
}

fn rig(cx: &mut TestAppContext, db_type: Option<&str>) -> Rig {
    init(cx);
    open(cx, db_type, 1600.)
}

impl Rig {
    fn set_text(&mut self, text: &str, cursor: usize) {
        let (surface, text) = (self.surface.clone(), text.to_string());
        self.cx.update(|window, cx| {
            // `set_sql` (not the editor's `set_text`, which emits no `TextChanged`) keeps the
            // toolbar's `sql_empty` in step, as typing does.
            surface.update(cx, |surface, cx| surface.set_sql(&text, window, cx));
            let editor = surface.read(cx).editor().clone();
            editor.update(cx, |editor, cx| editor.select(cursor..cursor, cx));
            window.focus(&gpui_kit::Focusable::focus_handle(&editor, cx), cx);
        });
        self.cx.run_until_parked();
    }

    fn text(&mut self) -> String {
        let surface = self.surface.clone();
        self.cx.update(|_, cx| surface.read(cx).sql(cx))
    }

    fn explain(&mut self) {
        let surface = self.surface.clone();
        self.cx.update(|window, cx| surface.update(cx, |surface, cx| surface.explain(window, cx)));
        self.cx.run_until_parked();
    }

    fn state(&mut self) -> ExplainState {
        let surface = self.surface.clone();
        self.cx.update(|_, cx| surface.read(cx).result_model().read(cx).explain().clone())
    }

    fn view(&mut self) -> OutputView {
        let surface = self.surface.clone();
        self.cx.update(|_, cx| surface.read(cx).output_view(cx))
    }

    fn pane_open(&mut self) -> bool {
        let surface = self.surface.clone();
        self.cx.update(|_, cx| surface.read(cx).result_model().read(cx).pane_open())
    }

    fn has_output(&mut self) -> bool {
        let surface = self.surface.clone();
        self.cx.update(|_, cx| surface.read(cx).result_model().read(cx).has_query_output())
    }

    fn tab_flags(&mut self) -> (bool, bool) {
        let surface = self.surface.clone();
        self.cx.update(|_, cx| {
            let surface = surface.read(cx);
            (surface.run_state().explaining, surface.is_explaining(cx))
        })
    }

    fn toast(&mut self) -> Option<String> {
        self.cx.update(|_, cx| Toast::message(cx).map(|message| message.to_string()))
    }

    fn text_of(&mut self, key: &str) -> String {
        let key = key.to_string();
        self.cx.update(|_, cx| t(cx, &key).to_string())
    }

    fn bounds(&mut self, selector: &'static str) -> gpui_kit::Bounds<gpui_kit::Pixels> {
        self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"))
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.bounds(selector);
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    /// Waits for the run to apply its answer.
    fn wait_done(&mut self) {
        let surface = self.surface.clone();
        wait_until(&mut self.cx, |cx| {
            cx.update(|_, cx| {
                let state = surface.read(cx).result_model().read(cx).explain();
                !state.explaining && (state.plan.is_some() || state.error.is_some())
            })
        });
    }

    fn set_target(&mut self, database: &str) {
        let surface = self.surface.clone();
        let mut target = self.cx.update(|_, cx| surface.read(cx).target().clone());
        target.database = database.to_string();
        self.cx.update(|_, cx| surface.update(cx, |surface, cx| surface.set_target(target, cx)));
        self.cx.run_until_parked();
    }

    fn advance(&mut self, ms: u64) {
        self.cx.executor().advance_clock(Duration::from_millis(ms));
        self.cx.run_until_parked();
    }
}

// ---------------------------------------------------------------------------------------------
// Toolbar
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn toolbar_explain_runs_and_shows_view(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    r.set_text("select 1", 3);
    assert!(!r.has_output() && r.view() == OutputView::Result);
    r.click("toolbar-explain");
    r.wait_done();

    assert_eq!(r.view(), OutputView::Explain, "SE:667-669");
    assert!(r.pane_open(), "explaining opens the pane (CA:786-788)");
    assert_eq!(r.fake.builds(), vec![("postgres".to_string(), None, false)]);
    assert_eq!(r.fake.queries(), vec!["EXPLAIN (FORMAT JSON) select 1".to_string()]);
    let state = r.state();
    assert!(state.plan.as_ref().is_some_and(|plan| !plan.nodes.is_empty()) && state.error.is_none());
    assert_eq!(state.last_explained_sql.as_deref(), Some("select 1"));
    // The result pane hosts the viewer, and its Explain Plan button is the active one.
    assert!(r.has("result-explain") && r.has("explain-viewer") && r.has("view-explain"));
    assert_eq!(r.tab_flags(), (false, false));
}

#[gpui_kit::test]
fn explain_button_becomes_stop_and_cancels(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    let release = r.fake.hold();
    r.set_text("select 1", 3);
    r.click("toolbar-explain");
    r.cx.run_until_parked();

    assert!(r.state().explaining);
    assert!(r.has("toolbar-explain-stop") && !r.has("toolbar-explain-glyph"), "Stop while explaining");
    let id = r.state().execution_id.expect("execution id");

    // Stop: invalidated locally first (QS:7371-7373), then the backend cancel.
    r.click("toolbar-explain");
    assert!(!r.state().explaining, "cancelled at once");
    assert_eq!(r.fake.cancels(), vec![id]);
    assert!(r.has("toolbar-explain-glyph") && !r.has("toolbar-explain-stop"));

    // The cancelled query still answers: nothing is written, and the run closes its session.
    let _ = release.send(Ok(plan_result()));
    wait_until(&mut r.cx, |_| r.fake.closes() == 1);
    let state = r.state();
    assert!(state.plan.is_none() && state.error.is_none() && !state.explaining, "a late answer is dropped");
    // A cancel after completion does nothing.
    let surface = r.surface.clone();
    r.cx.update(|_, cx| surface.update(cx, |surface, cx| surface.cancel_explain(cx)));
    r.cx.run_until_parked();
    assert_eq!(r.fake.cancels().len(), 1);
}

#[gpui_kit::test]
fn explain_disabled_while_executing_and_without_sql(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    // No SQL: the button is disabled, nothing is asked and nothing is toasted.
    r.click("toolbar-explain");
    assert!(r.fake.log().is_empty() && !r.state().explaining && r.toast().is_none());

    // Executing: Explain and Autotrace are both disabled (ET:427, :444).
    r.set_text("select 1", 3);
    let surface = r.surface.clone();
    r.cx.update(|_, cx| surface.update(cx, |surface, cx| surface.update_run_state(|state| state.executing = true, cx)));
    r.cx.run_until_parked();
    r.click("toolbar-explain");
    r.click("toolbar-autotrace");
    assert!(r.fake.log().is_empty());
    assert_eq!(r.cx.update(|_, cx| explain_mode(cx)), ExplainMode::Explain);
}

#[gpui_kit::test]
fn run_format_compress_disabled_while_explaining(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    let release = r.fake.hold();
    let text = "select   1\nfrom   t";
    r.set_text(text, 3);
    r.click("toolbar-explain");
    r.cx.run_until_parked();
    assert!(r.state().explaining);

    // ET:401, :456, :464: none of the three reacts.
    for selector in ["toolbar-run", "toolbar-format", "toolbar-compress"] {
        r.click(selector);
    }
    assert_eq!(r.text(), text, "Format and Compress did not touch the text");
    let surface = r.surface.clone();
    r.cx.update(|_, cx| {
        assert!(
            surface.read(cx).results(cx).displayed().is_none() && !surface.read(cx).is_executing(cx),
            "Run did not run"
        );
    });
    let _ = release.send(Ok(plan_result()));
    r.wait_done();
}

#[gpui_kit::test]
fn mod_e_shortcut_explains_in_editor(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    r.set_text("select 1", 3);
    // `simulate_keystrokes` sends no key-up; the action fires on the key down.
    r.cx.simulate_keystrokes("cmd-e");
    r.wait_done();
    assert_eq!(r.fake.builds().len(), 1);
    assert_eq!(r.view(), OutputView::Explain);

    // `canExplain` (CA:1344): a blank editor does nothing, silently.
    r.set_text("", 0);
    let before = r.fake.log().len();
    r.cx.simulate_keystrokes("cmd-e");
    r.cx.run_until_parked();
    assert_eq!(r.fake.log().len(), before);
}

#[gpui_kit::test]
fn mod_e_is_ignored_while_explaining(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    let release = r.fake.hold();
    r.set_text("select 1", 3);
    r.cx.simulate_keystrokes("cmd-e");
    r.cx.run_until_parked();
    assert!(r.state().explaining);
    r.cx.simulate_keystrokes("cmd-e");
    r.cx.run_until_parked();
    assert_eq!(r.fake.builds().len(), 1, "canExplain is false while explaining");
    let _ = release.send(Ok(plan_result()));
    r.wait_done();
}

#[gpui_kit::test]
fn autotrace_toggle_is_app_wide(cx: &mut TestAppContext) {
    init(cx);
    // Two windows; tier 3 (a narrow row) moves the Autotrace toggle into the More menu.
    let mut a = open(cx, Some("postgres"), 300.);
    let mut b = open(cx, Some("postgres"), 300.);
    for rig in [&mut a, &mut b] {
        for _ in 0..20 {
            rig.cx.run_until_parked();
            let surface = rig.surface.clone();
            if rig.cx.update(|_, cx| surface.read(cx).toolbar().read(cx).tier()) == 3 {
                break;
            }
        }
        let surface = rig.surface.clone();
        assert_eq!(rig.cx.update(|_, cx| surface.read(cx).toolbar().read(cx).tier()), 3);
    }
    let checked = |rig: &mut Rig| {
        let surface = rig.surface.clone();
        rig.cx.update(|_, cx| surface.read(cx).toolbar().read(cx).more_entry_checked("autotrace", cx))
    };
    assert_eq!((checked(&mut a), checked(&mut b)), (Some(false), Some(false)));

    // `@select.prevent` (ET:629): the item toggles and the menu stays open.
    a.click("toolbar-more");
    a.click("toolbar-more-item-autotrace");
    assert!(a.has("editor-toolbar-more-menu"));
    assert_eq!(a.cx.update(|_, cx| explain_mode(cx)), ExplainMode::Autotrace);
    assert_eq!((checked(&mut a), checked(&mut b)), (Some(true), Some(true)), "one app-wide flag (R6)");

    // And back from the other window.
    b.click("toolbar-more");
    b.click("toolbar-more-item-autotrace");
    assert_eq!(b.cx.update(|_, cx| explain_mode(cx)), ExplainMode::Explain);
    assert_eq!((checked(&mut a), checked(&mut b)), (Some(false), Some(false)));
}

#[gpui_kit::test]
fn autotrace_mode_reaches_the_run(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    r.set_text("select 1", 3);
    r.click("toolbar-autotrace");
    assert_eq!(r.cx.update(|_, cx| explain_mode(cx)), ExplainMode::Autotrace);
    r.click("toolbar-explain");
    r.wait_done();
    // PostgreSQL ANALYZE (QS:7248-7290).
    assert_eq!(r.fake.builds(), vec![("postgres".to_string(), Some(ExplainFormat::Json), true)]);
    // Leave the app-wide flag as found.
    r.click("toolbar-autotrace");
    assert_eq!(r.cx.update(|_, cx| explain_mode(cx)), ExplainMode::Explain);
}

// ---------------------------------------------------------------------------------------------
// SQL resolution, the parameter dialog, refusals and errors
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn explain_uses_parameter_dialog(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    r.set_text("select * from t where id = :id", 3);
    r.explain();
    wait_until(&mut r.cx, |cx| cx.debug_bounds("sql-parameters-execute").is_some());
    assert!(r.fake.log().is_empty(), "nothing is sent while the dialog is open");
    assert!(!r.state().explaining);

    // Cancel sends nothing.
    r.click("sql-parameters-cancel");
    r.cx.run_until_parked();
    assert!(r.fake.log().is_empty() && !r.state().explaining && !r.has("sql-parameters-dialog"));

    // Execute substitutes the values: the placeholder never reaches the backend.
    r.explain();
    wait_until(&mut r.cx, |cx| cx.debug_bounds("sql-parameters-execute").is_some());
    r.click("sql-parameters-execute");
    r.wait_done();
    let queries = r.fake.queries();
    assert_eq!(queries.len(), 1);
    assert!(queries[0].starts_with("EXPLAIN (FORMAT JSON) select * from t where id = ") && !queries[0].contains(":id"));
    assert_eq!(r.view(), OutputView::Explain);
}

#[gpui_kit::test]
fn explain_does_not_signal_database_required(cx: &mut TestAppContext) {
    // None of the four Lite plan types can lack a database (PostgreSQL and SQL Server are tree-schema
    // types, MySQL runs at connection level, Oracle is single-database), so the tab is a ClickHouse
    // one: Run on it without a database shakes the select, and the refusal that follows is
    // `build_explain_sql`'s `unsupported`, after the run started.
    let mut r = rig(cx, Some("clickhouse"));
    r.set_target("");
    let required = rules::requires_database_selection(Some(""), &connection("c", "clickhouse"));
    assert!(required, "precondition: Run needs a database on this tab");
    r.set_text("select 1", 3);
    r.explain();
    wait_until(&mut r.cx, |_| !r.fake.log().is_empty());
    let surface = r.surface.clone();
    assert!(!r.cx.update(|_, cx| surface.read(cx).toolbar().read(cx).database_required_prompt()), "R4");
    assert!(!r.fake.builds().is_empty(), "explain ran anyway (SE:683-699 has no database gate)");
}

#[gpui_kit::test]
fn empty_sql_toasts_empty_sql(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    let empty = r.text_of("explain.emptySql");
    let run_text = r.text_of("editor.noExecutableStatementAtCursor");
    assert_ne!(empty, run_text);

    // A blank editor.
    r.explain();
    assert_eq!(r.toast().as_deref(), Some(empty.as_str()));
    // `explain.emptySql` takes the `useToast` default, 2000 ms (SE:690).
    r.advance(1_900);
    assert_eq!(r.toast().as_deref(), Some(empty.as_str()));
    r.advance(200);
    assert_eq!(r.toast(), None);

    // `NoStatementAtCursor`: the cursor sits on a blank line between two statements. Run toasts its
    // own text there; Vue's blank `executableSql` makes explain toast `emptySql` (SE:689-691).
    r.set_text("select 1;\n\n\nselect 2;", 11);
    r.explain();
    assert_eq!(r.toast().as_deref(), Some(empty.as_str()));
    assert!(r.fake.log().is_empty(), "no backend call");
    assert!(!r.state().explaining && !r.has_output());
}

#[gpui_kit::test]
fn refusal_toasts_reason_and_viewer_shows_reason(cx: &mut TestAppContext) {
    // SQLite has no plan: `build_explain_sql` refuses `unsupported` (toast `explain.unsupported`).
    let mut r = rig(cx, None);
    r.set_text("select 1", 3);
    r.explain();
    r.wait_done();
    let state = r.state();
    assert_eq!(state.error.as_deref(), Some("unsupported"), "the raw reason is the error text");
    assert!(!state.explaining && state.plan.is_none());
    let unsupported = r.text_of("explain.unsupported");
    wait_until(&mut r.cx, |cx| cx.update(|_, cx| Toast::message(cx)).is_some());
    assert_eq!(r.toast().as_deref(), Some(unsupported.as_str()));
    assert_eq!(r.view(), OutputView::Explain);
    assert!(r.has("explain-error"), "the viewer shows the reason");
    // The toast (5000 ms) is gone before the next case reads it.
    r.advance(5_100);
    assert_eq!(r.toast(), None);

    // `unsafe`: a write cannot be explained.
    let mut r = open(cx, Some("postgres"), 1600.);
    r.set_text("drop table t", 3);
    r.explain();
    r.wait_done();
    assert_eq!(r.state().error.as_deref(), Some("unsafe"));
    let unsafe_text = r.text_of("explain.unsafe");
    wait_until(&mut r.cx, |cx| cx.update(|_, cx| Toast::message(cx)).is_some());
    assert_eq!(r.toast().as_deref(), Some(unsafe_text.as_str()));
    assert!(r.has("explain-error"));
}

/// A connect failure is the tab's error, toasted as such (SE:677-680): Vue has no path that turns it
/// into "No SQL to explain".
#[gpui_kit::test]
fn connect_failure_toasts_the_error(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    *r.fake.ensure.borrow_mut() = Err("Connection refused".to_string());
    r.set_text("select 1", 3);
    r.explain();
    r.wait_done();
    assert_eq!(r.state().error.as_deref(), Some("Connection refused"));
    assert!(r.fake.queries().is_empty(), "nothing ran");
    wait_until(&mut r.cx, |cx| cx.update(|_, cx| Toast::message(cx)).is_some());
    let empty = r.text_of("explain.emptySql");
    assert_ne!(r.toast().as_deref(), Some(empty.as_str()));
    assert_eq!(r.toast().as_deref(), Some("Connection refused"));
}

/// MySQL and Oracle store `formatError(e)` (QS:7026, :7109, :7147), so their toast is the translated
/// text the viewer shows; PostgreSQL and SQL Server toast the raw text (`error_toasts_after_run`).
#[gpui_kit::test]
fn oracle_error_toast_matches_viewer_text(cx: &mut TestAppContext) {
    const KNOWN: &str = "The previous DuckDB query is still stopping. Please try again shortly.";
    let mut r = rig(cx, Some("oracle"));
    // The backend text is English, so the translation only differs in another locale.
    r.cx.update(|_, cx| cx.set_global(I18n::new(Locale::Es)));
    *r.fake.agent.borrow_mut() = Some(Err(KNOWN.to_string()));
    r.set_text("select 1 from dual", 3);
    r.explain();
    r.wait_done();
    let shown = r.cx.update(|_, cx| dbx_gpui::explain::viewer::ExplainViewer::error_text(KNOWN, cx));
    assert_ne!(shown, KNOWN, "the backend error has a translation");
    wait_until(&mut r.cx, |cx| cx.update(|_, cx| Toast::message(cx)).is_some());
    assert_eq!(r.toast().as_deref(), Some(shown.as_str()));
}

/// `v-if="activeOutputView === 'explain'"` (CA:1760-1770): leaving the Explain view and coming back
/// mounts the viewer again, on the Canvas tab.
#[gpui_kit::test]
fn leaving_explain_view_resets_viewer(cx: &mut TestAppContext) {
    use dbx_gpui::explain::viewer::ExplainView;
    let mut r = rig(cx, Some("postgres"));
    r.set_text("select 1", 3);
    r.explain();
    r.wait_done();
    let surface = r.surface.clone();
    let viewer = r.cx.update(|_, cx| surface.read(cx).result_pane().read(cx).explain_viewer().clone());
    r.cx.update(|_, cx| viewer.update(cx, |viewer, cx| viewer.select_view(ExplainView::Raw, cx)));
    assert_eq!(r.cx.update(|_, cx| viewer.read(cx).view()), ExplainView::Raw);

    r.cx.update(|_, cx| surface.update(cx, |surface, cx| surface.set_output_view(OutputView::Result, cx)));
    r.cx.run_until_parked();
    r.cx.update(|_, cx| surface.update(cx, |surface, cx| surface.set_output_view(OutputView::Explain, cx)));
    r.cx.run_until_parked();
    assert_eq!(r.view(), OutputView::Explain);
    assert_eq!(r.cx.update(|_, cx| viewer.read(cx).view()), ExplainView::Canvas, "a return shows the Canvas tab");
}

#[gpui_kit::test]
fn error_toasts_after_run(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    r.fake.answer_with(Err("relation \"t\" does not exist".to_string()));
    r.set_text("select * from t", 3);
    r.explain();
    r.wait_done();
    let state = r.state();
    assert_eq!(state.error.as_deref(), Some("relation \"t\" does not exist"));
    assert!(state.plan.is_none() && !state.explaining);
    wait_until(&mut r.cx, |cx| cx.update(|_, cx| Toast::message(cx)).is_some());
    // The final `explainError` is toasted (SE:677-680) for 5000 ms.
    assert_eq!(r.toast().as_deref(), Some("relation \"t\" does not exist"));
    r.advance(4_900);
    assert!(r.toast().is_some());
    r.advance(200);
    assert_eq!(r.toast(), None);
}

// ---------------------------------------------------------------------------------------------
// Target change, close, restore
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn target_change_clears_explain(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    // A finished plan goes with the target (QS:4474).
    r.set_text("select 1", 3);
    r.explain();
    r.wait_done();
    assert!(r.state().plan.is_some());
    r.set_target("other");
    let state = r.state();
    assert!(state.plan.is_none() && state.last_explained_sql.is_none() && !r.has_output());

    // A run in flight is invalidated too, without asking the backend to cancel.
    let release = r.fake.hold();
    r.explain();
    r.cx.run_until_parked();
    assert!(r.state().explaining);
    r.set_target("another");
    assert!(!r.state().explaining);
    assert!(r.fake.cancels().is_empty(), "clearExplain never cancels");
    let _ = release.send(Ok(plan_result()));
    wait_until(&mut r.cx, |_| r.fake.closes() == 2);
    assert!(r.state().plan.is_none(), "the late answer is dropped");
}

#[gpui_kit::test]
fn tab_close_cancels_explain(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    let release = r.fake.hold();
    r.set_text("select 1", 3);
    r.explain();
    r.cx.run_until_parked();
    let id = r.state().execution_id.expect("execution id");

    // QS:3472: closing the tab cancels the explain.
    let surface = r.surface.clone();
    r.cx.update(|_, cx| surface.update(cx, |surface, cx| surface.close_session(cx)).detach());
    r.cx.run_until_parked();
    assert_eq!(r.fake.cancels(), vec![id]);
    assert!(!r.state().explaining);
    let _ = release.send(Ok(plan_result()));
    wait_until(&mut r.cx, |_| r.fake.closes() == 1);
}

#[gpui_kit::test]
fn ui_state_round_trips_explain(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    r.set_text("select 1", 3);
    r.explain();
    r.wait_done();
    let surface = r.surface.clone();
    let ui = r.cx.update(|_, cx| surface.read(cx).ui_state(cx));
    assert_eq!(ui["activeOutputView"], "explain");

    // A restored tab (`explainPlan` is never saved, R5): the view is `explain`, the viewer empty.
    let mut fresh = open(cx, Some("postgres"), 1600.);
    let target = fresh.surface.clone();
    fresh.cx.update(|_, cx| target.update(cx, |surface, cx| surface.restore_ui_state(&ui, cx)));
    fresh.cx.run_until_parked();
    assert_eq!(fresh.view(), OutputView::Explain);
    assert!(fresh.state().plan.is_none() && !fresh.state().explaining);
    // `hasQueryOutput` is false without a plan, error or run (QO:6), so the pane is not shown at all
    // (CA:1391): EPV:152-154's `explain.empty` is only reachable inside a drawn viewer.
    assert!(!fresh.has("explain-viewer") && !fresh.has_output(), "no output: no pane");
    // `profile` stays ignored.
    fresh.cx.update(|_, cx| {
        target.update(cx, |surface, cx| {
            surface.restore_ui_state(&json!({ "activeOutputView": "profile", "resultPaneOpen": true }), cx)
        })
    });
    assert_eq!(fresh.view(), OutputView::Explain);
}

// ---------------------------------------------------------------------------------------------
// The result pane
// ---------------------------------------------------------------------------------------------

#[gpui_kit::test]
fn result_pane_explain_button_enabled_only_with_output(cx: &mut TestAppContext) {
    // SQLite: the run is real, and its explain ends in the `unsupported` error, which is output too.
    let mut r = rig(cx, None);
    // A result without explain output: the button is shown, disabled, and does nothing (CA:575).
    r.set_text("select 1", 3);
    let surface = r.surface.clone();
    let done = Rc::new(std::cell::Cell::new(false));
    let flag = done.clone();
    r.cx.update(|_, cx| {
        let task = surface.update(cx, |surface, cx| {
            surface.run_sql("select * from users".into(), dbx_gpui::query::RunOptions::default(), cx)
        });
        cx.spawn(async move |_| {
            task.await;
            flag.set(true);
        })
        .detach();
    });
    wait_until(&mut r.cx, |_| done.get());
    assert!(r.has("view-explain"));
    r.click("view-explain");
    assert_ne!(r.view(), OutputView::Explain);

    // With explain output it selects the view, and is `secondary` while active (QRTA:35-42).
    r.explain();
    r.wait_done();
    assert_eq!(r.view(), OutputView::Explain);
    let surface = r.surface.clone();
    r.cx.update(|_, cx| surface.update(cx, |surface, cx| surface.set_output_view(OutputView::Result, cx)));
    r.cx.run_until_parked();
    r.click("view-explain");
    assert_eq!(r.view(), OutputView::Explain);
}

#[gpui_kit::test]
fn has_query_output_counts_explain(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    assert!(!r.has_output());
    let release = r.fake.hold();
    r.set_text("select 1", 3);
    r.explain();
    r.cx.run_until_parked();
    assert!(r.has_output(), "isExplaining counts (QO:6)");

    // Cancelled before any plan: no output again.
    let surface = r.surface.clone();
    r.cx.update(|_, cx| surface.update(cx, |surface, cx| surface.cancel_explain(cx)));
    r.cx.run_until_parked();
    assert!(!r.has_output());
    let _ = release.send(Ok(plan_result()));
    wait_until(&mut r.cx, |_| r.fake.closes() == 1);

    // A plan counts, and with the pane hidden the show pill appears.
    r.explain();
    r.wait_done();
    assert!(r.has_output());
    let surface = r.surface.clone();
    r.cx.update(|_, cx| surface.read(cx).result_model().clone().update(cx, |model, cx| model.set_pane_open(false, cx)));
    r.cx.run_until_parked();
    assert!(!r.pane_open());
    assert!(r.has("result-show-pane"), "explain output with the pane hidden shows the pill");
}

// ---------------------------------------------------------------------------------------------
// R14: one flag, three readers
// ---------------------------------------------------------------------------------------------

struct Shell {
    workspace: Entity<Workspace>,
    cx: VisualTestContext,
    fake: Rc<Fake>,
    surface: Entity<QuerySurface>,
    _dir: tempfile::TempDir,
}

fn workspace_with_postgres_tab(cx: &mut TestAppContext) -> Shell {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().expect("temp dir");
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let config = connection("c1", "postgres");
    services::runtime().expect("runtime").block_on(services.connections().upsert(config)).expect("save connection");
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    let editor_settings = EditorSettingsView::load(&services.storage, rt);
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        dbx_gpui::editor::init(cx);
        cx.set_global(services);
        cx.set_global(settings);
        cx.set_global(editor_settings);
        cx.set_global(I18n::new(Locale::En));
    });
    let slot: Rc<RefCell<Option<Entity<Workspace>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(window, cx));
        *out.borrow_mut() = Some(workspace.clone());
        gpui_kit::component::Root::new(workspace, window, cx)
    });
    let workspace = slot.borrow_mut().take().expect("workspace");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1400.), px(800.)));
    wait_until(&mut cx, |cx| cx.update(|_, cx| workspace.read(cx).connections_loaded()));
    let target = QueryTarget { connection_id: "c1".into(), database: "first".into(), schema: None, catalog: None };
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_query_tab(target, None, None, window, cx);
        })
    });
    cx.run_until_parked();
    let surface = cx.update(|_, cx| workspace.read(cx).query_surfaces(cx)).pop().expect("the query tab");
    let fake = Fake::new();
    let backend = fake.clone();
    cx.update(|_, cx| {
        surface.update(cx, |surface, cx| {
            // The workspace sets the saved connection on open; say so again so the type is certain.
            surface.set_connection(Some(connection("c1", "postgres")), cx);
            surface.set_explain_backend(backend);
        })
    });
    Shell { workspace, cx, fake, surface, _dir: dir }
}

impl Shell {
    /// (`TabRunState.explaining`, `ExplainState.explaining`, `TabActivity.is_explaining`).
    fn flags(&mut self) -> (bool, bool, bool) {
        self.cx.run_until_parked();
        let (workspace, surface) = (self.workspace.clone(), self.surface.clone());
        self.cx.update(|_, cx| {
            let tab = surface.read(cx).tab_id().to_string();
            let activity = workspace.read(cx).tab_store().read(cx).tab(&tab).map(|tab| tab.activity.is_explaining);
            let model = surface.read(cx).result_model().read(cx).explain().explaining;
            (surface.read(cx).run_state().explaining, model, activity.unwrap_or(false))
        })
    }

    fn explain(&mut self) {
        let surface = self.surface.clone();
        self.cx.update(|window, cx| surface.update(cx, |surface, cx| surface.explain(window, cx)));
        self.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn tab_activity_mirrors_is_explaining(cx: &mut TestAppContext) {
    let mut s = workspace_with_postgres_tab(cx);
    let surface = s.surface.clone();
    s.cx.update(|window, cx| {
        surface.update(cx, |surface, cx| surface.set_sql("select 1", window, cx));
        let editor = surface.read(cx).editor().clone();
        editor.update(cx, |editor, cx| editor.select(3..3, cx));
    });
    assert_eq!(s.flags(), (false, false, false));

    // begin, then cancel.
    let release = s.fake.hold();
    s.explain();
    assert_eq!(s.flags(), (true, true, true), "begin");
    s.cx.update(|_, cx| surface.update(cx, |surface, cx| surface.cancel_explain(cx)));
    assert_eq!(s.flags(), (false, false, false), "cancel");
    let _ = release.send(Ok(plan_result()));
    wait_until(&mut s.cx, |_| s.fake.closes() == 1);

    // begin, then finish.
    s.explain();
    wait_until(&mut s.cx, |cx| cx.update(|_, cx| !surface.read(cx).is_explaining(cx)) && s.fake.closes() == 2);
    assert_eq!(s.flags(), (false, false, false), "finish");

    // begin, then a target change.
    let release = s.fake.hold();
    s.explain();
    assert_eq!(s.flags(), (true, true, true), "begin again");
    let mut target = s.cx.update(|_, cx| surface.read(cx).target().clone());
    target.database = "second".into();
    s.cx.update(|_, cx| surface.update(cx, |surface, cx| surface.set_target(target, cx)));
    assert_eq!(s.flags(), (false, false, false), "target change");
    let _ = release.send(Ok(plan_result()));
    wait_until(&mut s.cx, |_| s.fake.closes() == 3);
}

/// Polish D2. Vue gates Run, Explain and Mod+E on `!executableSql.trim()` (`ET:401,427`,
/// `CA:1344`) where `executableSql` is the trimmed selection, else the whole document
/// (`sqlExecutionTarget.ts:52-61`, `current` mode included). Comment-only text is not blank.
#[gpui_kit::test]
fn comment_only_text_leaves_run_and_explain_enabled(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    r.set_text("-- note\n/* more */", 3);
    let surface = r.surface.clone();
    assert!(!r.cx.update(|_, cx| surface.read(cx).toolbar().read(cx).state().sql_empty), "Run and Explain enabled");

    // Mod+E is not gated either: it reaches `explain()`, which finds no statement and toasts.
    r.cx.simulate_keystrokes("cmd-e");
    r.cx.run_until_parked();
    assert_eq!(r.toast().as_deref(), Some(r.text_of("explain.emptySql").as_str()));
    assert!(r.fake.builds().is_empty());

    r.set_text(" \n\t ", 1);
    assert!(r.cx.update(|_, cx| surface.read(cx).toolbar().read(cx).state().sql_empty), "whitespace only is blank");
}

/// Characterization of the D2 ruling (it passes on the base tree too, it guards nothing new): a cursor on the blank
/// line between two statements leaves the gates open, as in Vue (the
/// document is non-blank); `explain()` then resolves the cursor statement and toasts `emptySql`.
#[gpui_kit::test]
fn characterization_blank_line_between_statements_leaves_gates_open(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    let text = "select 1;\n\nselect 2;";
    r.set_text(text, 10);
    let surface = r.surface.clone();
    assert!(!r.cx.update(|_, cx| surface.read(cx).toolbar().read(cx).state().sql_empty));
    r.cx.simulate_keystrokes("cmd-e");
    r.cx.run_until_parked();
    assert_eq!(r.toast().as_deref(), Some(r.text_of("explain.emptySql").as_str()));
    assert!(r.fake.builds().is_empty(), "nothing is built for a blank line");
}

/// Review M12. Run on comment-only text: Vue's `requestExecuteFromView` finds no execution candidate and, in
/// `current` mode, toasts `editor.noExecutableStatementAtCursor` (`QueryEditor.vue:1000-1002`); nothing runs.
/// The toolbar gate (`!executableSql.trim()`) lets the click through, so the toast is what the user sees.
#[gpui_kit::test]
fn comment_only_run_follows_vue(cx: &mut TestAppContext) {
    let mut r = rig(cx, Some("postgres"));
    r.set_text("-- note", 3);
    let surface = r.surface.clone();
    r.cx.update(|window, cx| surface.update(cx, |surface, cx| surface.run_with_picker(window, cx)));
    r.cx.run_until_parked();
    assert_eq!(r.toast().as_deref(), Some(r.text_of("editor.noExecutableStatementAtCursor").as_str()));
    assert!(r.fake.builds().is_empty(), "nothing runs");
}
