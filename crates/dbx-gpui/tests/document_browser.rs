//! P5.5 Task 6: the documents-to-grid mapping, the browser shell, the footer flags and the Mongo cell codec.
//! The mapping tests are pure; the shell tests mount a real `DocumentBrowser` in a sized window with no
//! server (the load itself is Task 7: the tests feed pages through `apply_documents`).
//!
//! Vue: `DocumentBrowser.vue:519-607` (mapping), `:2348-2398` (header), `:2540-2583` (body),
//! `DocumentBrowserEmptyCollection.spec.ts:217-257` (empty pages).

use std::sync::Arc;
use std::time::Duration;

use dbx_core::models::connection::DatabaseType;
use dbx_gpui::document::browser::{BrowserSlots, DocumentBrowser, DocumentViewFactory, ViewMode};
use dbx_gpui::document::grid_rows::{
    commit_loaded_documents, document_grid_columns, document_grid_row, to_compact_result,
};
use dbx_gpui::document::sidebar::CollectionKind;
use dbx_gpui::document::tab::DocumentTarget;
use dbx_gpui::document::values::GRID_NULL;
use dbx_gpui::grid::edit::pending::RowRef;
use dbx_gpui::grid::export::collect_rows;
use dbx_gpui::grid::export::plan::ExportItem;
use dbx_gpui::grid::{cell_text_for_ref, CompactResult, DataGrid, FooterProps, GridContext, GridSource};
use dbx_gpui::query::executor::Executor;
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services;
use dbx_gpui::widgets::json_editor::source::parse_json_lossless;
use gpui_kit::{
    div, prelude::*, px, size, AnyView, AppContext as _, Context, Entity, IntoElement, Render, TestAppContext,
    VisualTestContext, Window,
};
use serde_json::{json, Value};

// ------------------------------------------------------------------------------------ the mapping

fn columns(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

#[test]
fn columns_start_with_id_then_first_seen_order() {
    let docs = vec![json!({ "a": 1, "_id": 1 }), json!({ "b": 2, "a": 3, "c": 4 }), json!({ "d": 5, "b": 6 })];
    assert_eq!(document_grid_columns(&docs), columns(&["_id", "a", "b", "c", "d"]));
}

#[test]
fn missing_field_is_blank_and_explicit_null_is_the_sentinel() {
    let doc = json!({ "_id": 1, "a": null });
    let row = document_grid_row(&doc, &columns(&["_id", "a", "b"]));
    assert_eq!(row, vec![json!(1), json!(GRID_NULL), json!("")]);
}

#[test]
fn object_and_array_cells_are_compact_json_text() {
    let doc = parse_json_lossless(r#"{ "_id": 1, "o": { "x": 1.50, "y": [1, "z"] }, "l": [ 1, 2 ] }"#).unwrap();
    let row = document_grid_row(&doc, &columns(&["_id", "o", "l"]));
    assert_eq!(row[1], json!(r#"{"x":1.50,"y":[1,"z"]}"#), "numbers keep their literals");
    assert_eq!(row[2], json!("[1,2]"));
}

#[test]
fn id_column_uses_document_id_for_grid() {
    let cols = columns(&["_id"]);
    assert_eq!(document_grid_row(&json!({ "_id": { "$oid": "64b0f0" } }), &cols), vec![json!("64b0f0")]);
    assert_eq!(document_grid_row(&json!({ "_id": "plain" }), &cols), vec![json!("plain")]);
    assert_eq!(document_grid_row(&json!({ "_id": 7 }), &cols), vec![json!(7)]);
    // An object id of another shape is its JSON text.
    assert_eq!(document_grid_row(&json!({ "_id": { "k": 1 } }), &cols), vec![json!(r#"{"k":1}"#)]);
}

#[test]
fn number_long_displays_as_number_long_text() {
    let doc = json!({ "_id": 1, "n": { "$numberLong": "5" } });
    let row = document_grid_row(&doc, &columns(&["_id", "n"]));
    assert_eq!(row[1], json!(r#"NumberLong("5")"#));
}

#[test]
fn big_number_literal_survives_cell_text() {
    let doc = parse_json_lossless(r#"{ "_id": 1, "n": 12345678901234567890123, "m": 9007199254740993 }"#).unwrap();
    let rows = commit_loaded_documents(&[doc], &[]);
    let result = to_compact_result(rows, 0);
    let text = |col: usize| cell_text_for_ref(result.rows.cell(0, col).unwrap(), None, 256).to_string();
    assert_eq!(text(1), "12345678901234567890123");
    assert_eq!(text(2), "9007199254740993");
}

#[test]
fn empty_page_keeps_established_columns() {
    let established = columns(&["_id", "a", "b"]);
    let rows = commit_loaded_documents(&[], &established);
    assert_eq!(rows.columns, established);
    assert!(rows.rows.is_empty());
}

/// `DocumentBrowserEmptyCollection.spec.ts:217`.
#[test]
fn never_loaded_empty_collection_reports_the_id_column() {
    let rows = commit_loaded_documents(&[], &[]);
    assert_eq!(rows.columns, columns(&["_id"]));
    assert_eq!(rows.column_types.len(), 1);
    assert!(rows.rows.is_empty());
}

/// `:229`: an empty collection reloaded twice stays at `_id`, and keeps it.
#[test]
fn second_empty_reload_keeps_the_columns() {
    let first = commit_loaded_documents(&[], &[]);
    let second = commit_loaded_documents(&[], &first.columns);
    assert_eq!(second.columns, columns(&["_id"]));
}

/// `:242`: a collection that returned documents and is now empty keeps its real columns.
#[test]
fn emptied_collection_keeps_real_columns() {
    let docs = vec![json!({ "_id": 1, "name": "a", "age": 3 })];
    let loaded = commit_loaded_documents(&docs, &[]);
    assert_eq!(loaded.columns, columns(&["_id", "name", "age"]));
    let emptied = commit_loaded_documents(&[], &loaded.columns);
    assert_eq!(emptied.columns, loaded.columns);
    assert!(emptied.rows.is_empty());
}

// ------------------------------------------------------------------------------- the browser shell

struct Host(Entity<DocumentBrowser>, Entity<dbx_gpui::connection_dialog::overlay::OverlayHost>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone()).child(self.1.clone())
    }
}

struct Mounted {
    browser: Entity<DocumentBrowser>,
    cx: VisualTestContext,
    _dir: tempfile::TempDir,
}

fn target() -> DocumentTarget {
    DocumentTarget {
        connection_id: "c1".into(),
        database: "app".into(),
        collection: "users".into(),
        kind: CollectionKind::Collection,
    }
}

fn mount_with(cx: &mut TestAppContext, slots: BrowserSlots) -> Mounted {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(dbx_gpui::i18n::I18n::new(dbx_gpui::i18n::Locale::En));
    });
    let dir = tempfile::tempdir().expect("temp dir");
    let secrets: Arc<std::sync::Mutex<dyn SecretStore>> = Arc::new(std::sync::Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(dbx_gpui::app_paths::AppPaths::at(dir.path().join("data")), secrets)
        .expect("services");
    let executor = Executor::new(services.state.clone(), services.storage.clone());
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<DocumentBrowser>>>> = Default::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        dbx_gpui::theme::apply_dark(false, window, cx);
        let browser = cx.new(|cx| DocumentBrowser::with_slots(target(), services, executor, slots, window, cx));
        *out.borrow_mut() = Some(browser.clone());
        let overlay = dbx_gpui::connection_dialog::overlay::OverlayHost::install(window, cx);
        gpui_kit::component::Root::new(cx.new(|_| Host(browser, overlay)), window, cx)
    });
    let browser = slot.borrow_mut().take().expect("browser");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1200.), px(700.)));
    cx.run_until_parked();
    Mounted { browser, cx, _dir: dir }
}

fn mount(cx: &mut TestAppContext) -> Mounted {
    mount_with(cx, BrowserSlots::default())
}

fn page(count: usize) -> Arc<Vec<Value>> {
    Arc::new((0..count).map(|i| json!({ "_id": i, "name": format!("user {i}"), "tags": ["a", "b"] })).collect())
}

impl Mounted {
    fn read<R>(&mut self, f: impl FnOnce(&DocumentBrowser, &gpui_kit::App) -> R) -> R {
        let browser = self.browser.clone();
        self.cx.update(|_, cx| f(browser.read(cx), cx))
    }

    fn update(&mut self, f: impl FnOnce(&mut DocumentBrowser, &mut Context<DocumentBrowser>)) {
        let browser = self.browser.clone();
        self.cx.update(|_, cx| browser.update(cx, f));
        self.cx.run_until_parked();
    }

    fn apply(&mut self, docs: Arc<Vec<Value>>) {
        self.update(|browser, cx| browser.apply_documents(docs, 3, cx).detach());
        self.wait(|m| m.read(|browser, _| browser.grid().is_some()));
    }

    fn wait(&mut self, mut done: impl FnMut(&mut Self) -> bool) {
        for _ in 0..500 {
            self.cx.run_until_parked();
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out");
    }

    fn has(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    fn grid(&mut self) -> Entity<DataGrid> {
        self.read(|browser, _| browser.grid().cloned()).expect("grid")
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
        self.cx.simulate_click(bounds.center(), gpui_kit::Modifiers::none());
        self.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn header_is_36_px_with_both_toggles_and_the_document_toggle_disabled_without_a_slot(cx: &mut TestAppContext) {
    let mut m = mount(cx);
    let header = m.cx.debug_bounds("document-browser-header").expect("header");
    assert_eq!(header.size.height, px(36.));
    assert!(m.has("document-browser-toggle-document") && m.has("document-browser-toggle-table"));
    assert!(!m.read(|browser, _| browser.document_toggle_enabled()));
    assert_eq!(m.read(|browser, _| browser.view_mode()), ViewMode::Table);
    // A click on the disabled toggle changes nothing.
    m.click("document-browser-toggle-document");
    assert_eq!(m.read(|browser, _| browser.view_mode()), ViewMode::Table);
}

/// Temporary (P5.6 T1 rewrites it): the document view is not built, so the table stays whatever slot exists.
#[gpui_kit::test]
fn view_mode_is_table_even_when_a_document_slot_exists_until_selected(cx: &mut TestAppContext) {
    let factory: DocumentViewFactory = std::rc::Rc::new(|_, _, cx| AnyView::from(cx.new(|_| Empty)));
    let mut m = mount_with(cx, BrowserSlots { document_view: Some(factory) });
    assert!(m.read(|browser, _| browser.document_toggle_enabled()));
    assert_eq!(m.read(|browser, _| browser.view_mode()), ViewMode::Table);
}

struct Empty;

impl Render for Empty {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[gpui_kit::test]
fn documents_label_follows_the_totals(cx: &mut TestAppContext) {
    let mut m = mount(cx);
    assert_eq!(m.read(|browser, cx| browser.documents_label_text(cx)), "0 documents");
    m.update(|browser, cx| browser.set_total(Some(1200), true, Some(1200), cx));
    assert_eq!(m.read(|browser, cx| browser.documents_label_text(cx)), "1200 documents");
    m.update(|browser, cx| browser.set_total(Some(1200), false, None, cx));
    assert_eq!(m.read(|browser, cx| browser.documents_label_text(cx)), "≈1200 documents");
    assert!(m.read(|browser, _| !browser.total_is_exact() && browser.pagination_total().is_none()));
}

#[gpui_kit::test]
fn grid_context_is_results_and_the_flag_is_set(cx: &mut TestAppContext) {
    let mut m = mount(cx);
    m.apply(page(3));
    let grid = m.grid();
    m.cx.update(|_, cx| {
        let grid = grid.read(cx);
        assert_eq!(grid.context(), GridContext::Results);
        assert!(grid.mongo_collection_grid());
        assert_eq!(grid.db_type(), Some(DatabaseType::MongoDb));
        assert!(grid.editable(), "the collection grid is editable (T8)");
        assert_eq!(grid.result().columns, columns(&["_id", "name", "tags"]));
        assert!(grid.sql().starts_with(r#"db.getCollection("users").find({}).skip(0).limit("#), "{}", grid.sql());
    });
}

#[gpui_kit::test]
fn no_where_or_order_by_inputs_are_shown(cx: &mut TestAppContext) {
    let mut m = mount(cx);
    m.apply(page(3));
    for selector in ["grid-where-pane", "grid-order-pane", "grid-query-controls"] {
        assert!(!m.has(selector), "{selector} must not show");
    }
}

#[gpui_kit::test]
fn wrench_is_drawn_disabled(cx: &mut TestAppContext) {
    let mut m = mount(cx);
    assert!(!m.has("document-browser-view-options"), "no columns yet, no wrench");
    m.apply(page(2));
    assert!(m.has("document-browser-view-options"));
    // Disabled: the click opens nothing.
    m.click("document-browser-view-options");
    assert!(m.has("document-browser-view-options"));
}

#[gpui_kit::test]
fn loading_view_shows_elapsed_and_cancel(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    let stop_gate = fake.gate_cancel();
    m.update(|browser, cx| browser.set_loading(true, Some("run-1".into()), cx));
    assert!(m.has("document-browser-loading") && m.has("document-browser-elapsed") && m.has("document-browser-cancel"));
    assert!(m.read(|browser, _| browser.is_executing()));
    m.click("document-browser-cancel");
    assert!(m.read(|browser, _| browser.is_cancelling()));
    stop_gate.notify_one();
    m.wait(|m| m.read(|browser, _| !browser.is_loading()));
    assert!(!m.has("document-browser-loading"));
}

#[gpui_kit::test]
fn error_is_a_banner_under_the_grid_that_stays(cx: &mut TestAppContext) {
    let mut m = mount(cx);
    m.apply(page(2));
    assert!(m.has("data-grid"));
    m.update(|browser, cx| browser.show_error("connection refused", cx));
    assert!(m.has("document-browser-error"), "the banner");
    assert!(m.has("data-grid"), "the table view keeps the grid (`DB:2551-2552`)");
    let (banner, grid) =
        (m.cx.debug_bounds("document-browser-error").unwrap(), m.cx.debug_bounds("data-grid").unwrap());
    assert!(banner.origin.y >= grid.origin.y + grid.size.height, "under the grid: {banner:?} {grid:?}");
    m.update(|browser, cx| browser.clear_error(cx));
    assert!(m.has("data-grid") && !m.has("document-browser-error"));
}

/// Build 4 self-review item 4: the browser fills its window, the grid has a viewport and rows are built.
#[gpui_kit::test]
fn browser_view_is_non_zero(cx: &mut TestAppContext) {
    let mut m = mount(cx);
    m.apply(page(25));
    let root = m.cx.debug_bounds("document-browser").expect("root");
    assert_eq!((root.size.width, root.size.height), (px(1200.), px(700.)), "the root fills its parent");
    let grid = m.cx.debug_bounds("data-grid").expect("grid");
    assert!(grid.size.width > px(0.) && grid.size.height > px(300.), "the grid has a viewport: {grid:?}");
    let rows = m.grid().read_with(&m.cx, |grid, _| grid.result().rows.len());
    assert_eq!(rows, 25);
    let first = m.grid().read_with(&m.cx, |grid, cx| grid.table().read(cx).delegate().cell_text_at(0, 1).to_string());
    assert_eq!(first, "user 0");
}

/// A page is installed after the foreground yields, and only while it is the newest.
#[gpui_kit::test]
fn mapping_runs_off_the_foreground(cx: &mut TestAppContext) {
    let mut m = mount(cx);
    let (old, new) = (page(4), page(2));
    let (a, b) = (old.clone(), new.clone());
    m.cx.update(|_, cx| {
        let browser = m.browser.clone();
        browser.update(cx, |browser, cx| {
            browser.apply_documents(a, 1, cx).detach();
            browser.apply_documents(b, 1, cx).detach();
            assert!(browser.documents().is_empty(), "nothing is mapped on the calling stack");
            assert_eq!(browser.documents_revision(), 0);
        });
    });
    m.wait(|m| m.read(|browser, _| browser.documents_revision() > 0));
    m.cx.run_until_parked();
    m.read(|browser, _| {
        assert!(Arc::ptr_eq(browser.documents(), &new), "the older page lost the race and was dropped");
        assert_eq!(browser.documents_revision(), 1);
    });
}

#[gpui_kit::test]
fn closed_browser_drops_a_page_in_flight(cx: &mut TestAppContext) {
    let mut m = mount(cx);
    m.update(|browser, cx| {
        browser.apply_documents(page(3), 1, cx).detach();
        browser.close(cx).detach();
    });
    m.cx.run_until_parked();
    m.read(|browser, _| assert!(browser.documents().is_empty() && browser.grid().is_none()));
}

#[gpui_kit::test]
fn an_empty_page_keeps_the_grid_columns(cx: &mut TestAppContext) {
    let mut m = mount(cx);
    m.apply(page(3));
    m.update(|browser, cx| browser.apply_documents(Arc::new(Vec::new()), 1, cx).detach());
    m.wait(|m| m.read(|browser, _| browser.documents().is_empty()));
    m.read(|browser, _| assert_eq!(browser.grid_columns(), columns(&["_id", "name", "tags"])));
    assert!(m.has("data-grid"));
}

/// The pending count comes from the grid's own edit path (`update_pending`).
#[gpui_kit::test]
fn pending_count_follows_the_grid(cx: &mut TestAppContext) {
    let mut m = mount(cx);
    m.apply(page(3));
    assert_eq!(m.read(|browser, cx| browser.pending_change_count(cx)), 0);
    let grid = m.grid();
    m.cx.update(|_, cx| {
        grid.update(cx, |grid, cx| {
            grid.update_pending(cx, |pending| {
                pending.set_cell(RowRef::Source(0), 1, json!("changed"), &json!("user 0"));
                pending.set_cell(RowRef::Source(1), 1, json!("changed"), &json!("user 1"));
            })
        })
    });
    m.cx.run_until_parked();
    assert_eq!(m.read(|browser, cx| browser.pending_change_count(cx)), 2);
}

// ------------------------------------------------------------------------------------------ footer

fn plain_grid(cx: &mut TestAppContext, source: GridSource) -> (Entity<DataGrid>, VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(dbx_gpui::i18n::I18n::new(dbx_gpui::i18n::Locale::En));
    });
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<DataGrid>>>> = Default::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        dbx_gpui::theme::apply_dark(false, window, cx);
        let grid = cx.new(|cx| DataGrid::new(source, window, cx));
        *out.borrow_mut() = Some(grid.clone());
        struct GridHost(Entity<DataGrid>);
        impl Render for GridHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.clone())
            }
        }
        gpui_kit::component::Root::new(cx.new(|_| GridHost(grid)), window, cx)
    });
    let grid = slot.borrow_mut().take().expect("grid");
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1200.), px(600.)));
    cx.run_until_parked();
    (grid, cx)
}

fn result(rows: Value, columns: Value) -> Arc<CompactResult> {
    let value =
        json!({ "columns": columns, "column_types": [], "rows": rows, "affected_rows": 0, "execution_time_ms": 1 });
    let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
    Arc::new(CompactResult::from(result))
}

fn paged(rows: usize) -> GridSource {
    let rows: Vec<Value> = (0..rows).map(|i| json!([i, i * 2])).collect();
    GridSource {
        page_offset: 0,
        page_size: 10,
        all_rows_loaded: false,
        sql: "q".into(),
        ..GridSource::new(result(Value::Array(rows), json!(["a", "b"])))
    }
}

/// R11: the new fields are inverted, so every existing grid stays exact and at-least off.
#[gpui_kit::test]
fn default_footer_props_stay_exact_and_at_least_off(cx: &mut TestAppContext) {
    let props = FooterProps::default();
    assert!(!props.total_inexact && !props.total_estimated);
    let (grid, mut cx) = plain_grid(cx, paged(10));
    let text = cx.update(|_, app| {
        grid.update(app, |grid, cx| {
            grid.set_footer_props(FooterProps { total_rows: Some(500), has_page: true, ..FooterProps::default() }, cx)
        });
        grid.read(app).footer_rows_text(app)
    });
    assert!(!text.contains('~') && !text.contains("at least"), "{text}");
}

#[gpui_kit::test]
fn inexact_estimated_total_shows_the_approximate_suffix(cx: &mut TestAppContext) {
    let (grid, mut cx) = plain_grid(cx, paged(10));
    let text = cx.update(|_, app| {
        grid.update(app, |grid, cx| {
            grid.set_footer_props(
                FooterProps {
                    total_rows: Some(500),
                    has_page: true,
                    total_inexact: true,
                    total_estimated: true,
                    ..FooterProps::default()
                },
                cx,
            )
        });
        grid.read(app).footer_rows_text(app)
    });
    assert!(text.contains("(~500)"), "{text}");
}

// ------------------------------------------------------------------------------------------ codec

fn sentinel_result() -> Arc<CompactResult> {
    result(json!([[1, GRID_NULL, "x", format!("{GRID_NULL}x")]]), json!(["_id", "a", "b", "c"]))
}

fn mongo_source(flag: bool) -> GridSource {
    GridSource {
        db_type: Some(if flag { DatabaseType::MongoDb } else { DatabaseType::Postgres }),
        mongo_collection_grid: flag,
        ..GridSource::new(sentinel_result())
    }
}

#[gpui_kit::test]
fn mongo_grid_draws_null_sentinel_as_null(cx: &mut TestAppContext) {
    let (grid, mut cx) = plain_grid(cx, mongo_source(true));
    let (null, plain, escaped_text, detail_value) = cx.update(|_, app| {
        let grid = grid.read(app);
        let delegate = |col| grid.table().read(app).delegate().cell_text_at(0, col).to_string();
        (
            delegate(1),
            delegate(2),
            grid.display_text(&json!(format!("{}string:NULL", dbx_gpui::document::values::GRID_PREFIX)), None)
                .to_string(),
            grid.editor_text(&json!(GRID_NULL), 1, None),
        )
    });
    assert_eq!(null, "NULL");
    assert_eq!(plain, "x");
    assert_eq!(escaped_text, "\"NULL\"", "an escaped string draws as quoted text");
    assert_eq!(detail_value, "NULL", "the editor opens on NULL");
}

#[gpui_kit::test]
fn mongo_grid_set_null_stores_the_sentinel(cx: &mut TestAppContext) {
    let (grid, mut cx) = plain_grid(cx, mongo_source(true));
    cx.update(|_, app| {
        let grid = grid.read(app);
        // `nullValue()` is what Set NULL, a cleared pick and a generated null write into the overlay.
        assert_eq!(grid.null_value(), json!(GRID_NULL));
        // Typed text is normalised (`mongoDocumentGridInputValue`): reserved text is escaped.
        assert_eq!(grid.editor_input("plain"), "plain");
        assert!(grid.editor_input(dbx_gpui::document::values::GRID_PREFIX).starts_with(GRID_PREFIX_ESCAPE));
        assert_eq!(grid.editor_input(GRID_NULL), GRID_NULL);
    });
}

const GRID_PREFIX_ESCAPE: &str = "\u{0}dbx:mongo-document-grid:string:";

#[gpui_kit::test]
fn mongo_grid_copy_and_export_use_external_values(cx: &mut TestAppContext) {
    let (grid, mut cx) = plain_grid(cx, mongo_source(true));
    let rows = cx.update(|_, app| {
        let item = ExportItem::from_menu_key("grid.exportCurrentPageCsv").expect("item");
        let run = grid.read(app).export_run(item, app).expect("run");
        assert!(run.mongo);
        collect_rows(&run, false, false)
    });
    assert_eq!(rows, vec![vec![json!(1), Value::Null, json!("x"), json!(format!("{GRID_NULL}x"))]]);
    // The copy request (`copy.rs` tests) restores the same null.
}

#[gpui_kit::test]
fn sql_grids_are_unchanged_by_the_flag(cx: &mut TestAppContext) {
    let (grid, mut cx) = plain_grid(cx, mongo_source(false));
    cx.update(|_, app| {
        let grid = grid.read(app);
        assert!(!grid.mongo_collection_grid());
        assert_eq!(
            grid.table().read(app).delegate().cell_text_at(0, 1).to_string().replace('\0', "\\0"),
            "\\0dbx:mongo-document-grid:null"
        );
        assert_eq!(grid.null_value(), Value::Null);
        assert_eq!(grid.editor_input(GRID_NULL), GRID_NULL);
        let item = ExportItem::from_menu_key("grid.exportCurrentPageCsv").expect("item");
        let run = grid.export_run(item, app).expect("run");
        assert!(!run.mongo);
        assert_eq!(collect_rows(&run, false, false)[0][1], json!(GRID_NULL));
    });
}

// ------------------------------------------------------------------------------------ the fixture

/// `tests/fixtures/mongo-parity.json` section `gridRows`: the mapping against the Vue functions, recorded by
/// `scripts/gpui/mongo-parity.mjs`.
#[test]
fn grid_rows_cases_replay_fixture() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/mongo-parity.json")).expect("fixture");
    let cases = fixture["gridRows"].as_array().expect("gridRows section");
    assert!(cases.len() >= 10, "{} cases", cases.len());
    for case in cases {
        let name = case["name"].as_str().unwrap_or_default();
        let documents: Vec<Value> = case["documents"]
            .as_array()
            .unwrap()
            .iter()
            .map(|text| parse_json_lossless(text.as_str().unwrap()).unwrap_or_else(|error| panic!("{name}: {error:?}")))
            .collect();
        let previous: Vec<String> =
            case["previousColumns"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect();
        let mapped = commit_loaded_documents(&documents, &previous);
        let expected_columns: Vec<String> =
            case["columns"].as_array().unwrap().iter().map(|c| c.as_str().unwrap().to_string()).collect();
        assert_eq!(mapped.columns, expected_columns, "{name}: columns");
        if let Some(types) = case["columnTypes"].as_array() {
            let types: Vec<String> = types.iter().map(|t| t.as_str().unwrap().to_string()).collect();
            assert_eq!(mapped.column_types, types, "{name}: column types");
        }
        let expected_rows = case["rows"].as_array().unwrap();
        assert_eq!(mapped.rows.len(), expected_rows.len(), "{name}: row count");
        for (index, (row, expected)) in mapped.rows.iter().zip(expected_rows).enumerate() {
            assert_eq!(&Value::Array(row.clone()), expected, "{name}: row {index}");
        }
    }
}

// ------------------------------------------------------------------- paging, counts and cancel (T7)

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Mutex;

use dbx_app::documents::{DocumentQueryResult, FindRequest};
use dbx_gpui::document::browser::LoadIntent;
use dbx_gpui::document::load::{load_page, DocumentBackend};
use dbx_gpui::grid::SortDir;
use futures::future::BoxFuture;
use tokio::sync::Notify;

#[derive(Clone, Copy, PartialEq)]
enum Extended {
    Same,
    Short,
    Absent,
}

struct FakeState {
    finds: Vec<FindRequest>,
    counts: Vec<(Option<String>, String)>,
    cancels: Vec<String>,
    find_gates: VecDeque<Arc<Notify>>,
    count_gates: VecDeque<Arc<Notify>>,
    /// A cancel waits on its gate (the "Stopping" state lasts until it opens).
    cancel_gates: VecDeque<Arc<Notify>>,
    /// What `find` observed about where it ran: `(on a tokio runtime, thread id)`.
    find_threads: Vec<(bool, std::thread::ThreadId)>,
    /// The documents the collection holds (a page is cut from them).
    available: u64,
    /// What the backend reports as `total`.
    total: u64,
    total_exact: bool,
    find_error: Option<String>,
    count_result: Result<u64, String>,
    extended: Extended,
    finished_finds: usize,
    finished_counts: usize,
    /// Documents served in place of the generated `{_id, name}` ones.
    custom_docs: Option<Vec<Value>>,
}

struct Fake(Mutex<FakeState>);

impl Fake {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(FakeState {
            finds: Vec::new(),
            counts: Vec::new(),
            cancels: Vec::new(),
            find_gates: VecDeque::new(),
            count_gates: VecDeque::new(),
            cancel_gates: VecDeque::new(),
            find_threads: Vec::new(),
            available: 1000,
            total: 1000,
            total_exact: false,
            find_error: None,
            count_result: Ok(42),
            extended: Extended::Same,
            finished_finds: 0,
            finished_counts: 0,
            custom_docs: None,
        })))
    }

    fn state<R>(&self, f: impl FnOnce(&mut FakeState) -> R) -> R {
        f(&mut self.0.lock().unwrap())
    }

    fn gate_find(&self) -> Arc<Notify> {
        let gate = Arc::new(Notify::new());
        self.state(|s| s.find_gates.push_back(gate.clone()));
        gate
    }

    fn gate_cancel(&self) -> Arc<Notify> {
        let gate = Arc::new(Notify::new());
        self.state(|s| s.cancel_gates.push_back(gate.clone()));
        gate
    }

    fn gate_count(&self) -> Arc<Notify> {
        let gate = Arc::new(Notify::new());
        self.state(|s| s.count_gates.push_back(gate.clone()));
        gate
    }
}

impl DocumentBackend for Fake {
    fn find(&self, req: FindRequest) -> BoxFuture<'static, Result<DocumentQueryResult, String>> {
        let (gate, outcome) = self.state(|s| {
            s.finds.push(req.clone());
            s.find_threads.push((tokio::runtime::Handle::try_current().is_ok(), std::thread::current().id()));
            let count = (req.limit.max(0) as u64).min(s.available.saturating_sub(req.skip)) as usize;
            let docs: Vec<Value> = match &s.custom_docs {
                Some(custom) => custom.iter().skip(req.skip as usize).take(count).cloned().collect(),
                None => (0..count)
                    .map(|i| json!({ "_id": req.skip + i as u64, "name": format!("user {}", req.skip + i as u64) }))
                    .collect(),
            };
            let extended = match s.extended {
                Extended::Same => Some(docs.clone()),
                Extended::Short => Some(docs.iter().take(count.saturating_sub(1)).cloned().collect()),
                Extended::Absent => None,
            };
            let (total, exact) = if req.filter.is_some() { (7, true) } else { (s.total, s.total_exact) };
            let outcome = match &s.find_error {
                Some(error) => Err(error.clone()),
                None => Ok(DocumentQueryResult {
                    documents: docs,
                    raw_documents: None,
                    extended_documents: extended,
                    total,
                    total_is_exact: exact,
                    next_cursor: None,
                }),
            };
            (s.find_gates.pop_front(), outcome)
        });
        let this = self as *const Fake as usize;
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            // SAFETY: the fake outlives every future of a test (the test holds the `Arc` until it ends).
            unsafe { &*(this as *const Fake) }.state(|s| s.finished_finds += 1);
            outcome
        })
    }

    fn count(
        &self,
        _connection_id: String,
        _database: String,
        _collection: String,
        filter: Option<String>,
        execution_id: String,
    ) -> BoxFuture<'static, Result<u64, String>> {
        let (gate, outcome) = self.state(|s| {
            s.counts.push((filter, execution_id));
            (s.count_gates.pop_front(), s.count_result.clone())
        });
        let this = self as *const Fake as usize;
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            unsafe { &*(this as *const Fake) }.state(|s| s.finished_counts += 1);
            outcome
        })
    }

    fn cancel(&self, execution_id: String) -> BoxFuture<'static, bool> {
        let gate = self.state(|s| {
            s.cancels.push(execution_id);
            s.cancel_gates.pop_front()
        });
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.notified().await;
            }
            true
        })
    }
}

fn mount_fake(cx: &mut TestAppContext) -> (Mounted, Arc<Fake>) {
    let mut m = mount(cx);
    let fake = Fake::new();
    let backend: Arc<dyn DocumentBackend> = fake.clone();
    m.update(|browser, _| browser.set_backend(backend));
    (m, fake)
}

impl Mounted {
    fn settle(&mut self) {
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(15));
            self.cx.run_until_parked();
        }
    }

    fn loaded(&mut self, revision: u64) {
        self.wait(|m| m.read(|browser, _| browser.documents_revision() >= revision && !browser.is_loading()));
    }

    fn start(&mut self) {
        self.update(|browser, cx| browser.start(cx).detach());
    }

    fn count(&mut self) -> Rc<RefCell<Option<Result<Option<u64>, String>>>> {
        let slot = Rc::new(RefCell::new(None));
        let (browser, out) = (self.browser.clone(), slot.clone());
        self.cx.update(|_, cx| {
            let task = browser.update(cx, |browser, cx| browser.count_total_rows(cx));
            cx.spawn(async move |_| *out.borrow_mut() = Some(task.await)).detach();
        });
        self.cx.run_until_parked();
        slot
    }
}

fn find_waits(fake: &Arc<Fake>, m: &mut Mounted, n: usize) {
    let fake = fake.clone();
    m.wait(move |_| fake.state(|s| s.finds.len() >= n));
}

#[gpui_kit::test]
fn first_load_requests_page_zero_with_the_setting_page_size(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    let size = m.read(|browser, _| browser.page_size());
    fake.state(|s| {
        assert_eq!(s.finds.len(), 1);
        let req = &s.finds[0];
        assert_eq!((req.skip, req.limit), (0, size as i64));
        assert_eq!(
            (req.connection_id.as_str(), req.database.as_str(), req.collection.as_str()),
            ("c1", "app", "users")
        );
        assert!(req.execution_id.as_deref().is_some_and(|id| !id.is_empty()));
    });
    assert_eq!(size, 200);
    m.read(|browser, _| assert!(browser.is_started() && !browser.is_loading() && browser.error().is_none()));
}

#[gpui_kit::test]
fn paginate_uses_skip_page_times_size(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    m.update(|browser, cx| browser.paginate(400, 200, cx).detach());
    m.loaded(2);
    fake.state(|s| assert_eq!((s.finds[1].skip, s.finds[1].limit), (400, 200)));
    assert_eq!(m.read(|browser, _| browser.page()), 2);
}

#[gpui_kit::test]
fn late_page_after_filter_change_is_dropped(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    let gate = fake.gate_find();
    m.start();
    find_waits(&fake, &mut m, 1);
    m.update(|browser, cx| browser.apply_query_inputs(r#"{"a":1}"#.into(), String::new(), cx).detach());
    m.loaded(1);
    assert_eq!(m.read(|browser, _| browser.total()), Some(7));
    gate.notify_one();
    let waiting = fake.clone();
    m.wait(move |_| waiting.state(|s| s.finished_finds >= 2));
    m.settle();
    m.read(|browser, _| {
        assert_eq!(browser.total(), Some(7), "the unfiltered answer did not land");
        assert_eq!(browser.documents_revision(), 1);
        assert!(!browser.is_loading());
    });
}

#[gpui_kit::test]
fn new_load_cancels_the_previous_execution(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    let _gate = fake.gate_find();
    m.start();
    find_waits(&fake, &mut m, 1);
    let first = fake.state(|s| s.finds[0].execution_id.clone().unwrap());
    m.update(|browser, cx| browser.refresh(cx).detach());
    let waiting = fake.clone();
    m.wait(move |_| waiting.state(|s| !s.cancels.is_empty() && s.finds.len() >= 2));
    fake.state(|s| {
        assert_eq!(s.cancels, vec![first.clone()]);
        assert_ne!(s.finds[1].execution_id.as_deref(), Some(first.as_str()), "a new id per load");
    });
}

#[gpui_kit::test]
fn cancel_load_ends_loading_and_drops_the_answer(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    let gate = fake.gate_find();
    m.start();
    find_waits(&fake, &mut m, 1);
    assert!(m.read(|browser, _| browser.is_loading()));
    let id = fake.state(|s| s.finds[0].execution_id.clone().unwrap());
    m.update(|browser, cx| browser.cancel_load(cx));
    let waiting = fake.clone();
    m.wait(move |_| waiting.state(|s| !s.cancels.is_empty()));
    assert_eq!(fake.state(|s| s.cancels.clone()), vec![id]);
    // Loading ends when the cancel has returned (`DB:1680-1688`), `cancelling` with it.
    m.wait(|m| m.read(|browser, _| !browser.is_loading()));
    assert!(!m.read(|browser, _| browser.is_cancelling()), "no stale Stopping on an idle browser");
    gate.notify_one();
    let waiting = fake.clone();
    m.wait(move |_| waiting.state(|s| s.finished_finds >= 1));
    m.settle();
    m.read(|browser, _| {
        assert!(browser.documents().is_empty() && browser.error().is_none() && browser.total().is_none());
    });
}

#[gpui_kit::test]
fn cancel_load_label_is_stopping(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    let _gate = fake.gate_find();
    let stop_gate = fake.gate_cancel();
    m.start();
    find_waits(&fake, &mut m, 1);
    assert!(m.has("document-browser-loading"));
    m.update(|browser, cx| browser.cancel_load(cx));
    // `common.stopping` is the label while `cancelling` holds, and the loading view stays until the cancel
    // returns; a second Stop is ignored.
    assert!(m.read(|browser, _| browser.is_cancelling() && browser.is_loading()));
    assert!(m.has("document-browser-loading"), "the stopping view is drawn");
    m.update(|browser, cx| browser.cancel_load(cx));
    m.settle();
    assert_eq!(fake.state(|s| s.cancels.len()), 1);
    assert!(m.read(|browser, _| browser.is_loading()), "still stopping");
    stop_gate.notify_one();
    m.wait(|m| m.read(|browser, _| !browser.is_loading()));
    assert!(!m.has("document-browser-loading") && !m.read(|browser, _| browser.is_cancelling()));
    // The next load starts clean.
    m.update(|browser, cx| browser.refresh(cx).detach());
    assert!(!m.read(|browser, _| browser.is_cancelling()));
}

#[gpui_kit::test]
fn filter_parse_error_sends_no_request_and_shows_the_text(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.update(|browser, cx| browser.apply_query_inputs("{ not json".into(), String::new(), cx).detach());
    m.settle();
    assert!(fake.state(|s| s.finds.is_empty()), "no request");
    m.read(|browser, _| {
        assert!(!browser.is_loading(), "no loading");
        assert!(browser.error().is_some_and(|text| !text.is_empty()));
    });
    assert!(m.has("document-browser-error"));
}

#[gpui_kit::test]
fn short_page_turns_an_estimated_total_exact(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    fake.state(|s| s.available = 3);
    m.start();
    m.loaded(1);
    m.read(|browser, _| {
        assert_eq!(browser.total(), Some(3));
        assert!(browser.total_is_exact());
        assert_eq!(browser.pagination_total(), Some(3));
    });
}

#[gpui_kit::test]
fn estimated_total_has_no_pagination_bound_and_next_follows_the_page_size(cx: &mut TestAppContext) {
    let (mut m, _fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    m.read(|browser, _| {
        assert_eq!(browser.total(), Some(1000));
        assert!(!browser.total_is_exact());
        assert_eq!(browser.pagination_total(), None);
        assert!(browser.can_go_next_page(), "a full page may have a next one");
    });
    // The last, short page ends it.
    let mut m2 = m;
    m2.update(|browser, cx| browser.paginate(200 * 5, 200, cx).detach());
    m2.loaded(2);
    m2.read(|browser, _| assert_eq!(browser.page(), 5));
}

#[gpui_kit::test]
fn exact_total_bounds_the_pages_and_clamps_a_far_page(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    fake.state(|s| {
        s.available = 450;
        s.total = 450;
        s.total_exact = true;
    });
    m.start();
    m.loaded(1);
    m.read(|browser, _| {
        assert_eq!(browser.pagination_total(), Some(450));
        assert_eq!(browser.page_count(), Some(3));
    });
    m.update(|browser, cx| browser.paginate(200 * 9, 200, cx).detach());
    m.loaded(2);
    assert_eq!(fake.state(|s| s.finds[1].skip), 400, "page 9 clamps to the last page");
    m.read(|browser, _| assert!(!browser.can_go_next_page()));
}

#[gpui_kit::test]
fn page_size_change_resets_to_page_zero(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    m.update(|browser, cx| browser.paginate(200, 200, cx).detach());
    m.loaded(2);
    m.update(|browser, cx| browser.paginate(200, 100, cx).detach());
    m.loaded(3);
    fake.state(|s| assert_eq!((s.finds[2].skip, s.finds[2].limit), (0, 100)));
    m.read(|browser, _| assert_eq!((browser.page(), browser.page_size()), (0, 100)));
}

fn filter_local_column(m: &mut Mounted) {
    let grid = m.grid();
    m.cx.update(|window, cx| {
        grid.update(cx, |grid, cx| {
            grid.open_local_filter(1, false, gpui_kit::Bounds::default(), window, cx);
            grid.toggle_all_local_filter_options(cx);
            grid.toggle_local_filter_value("str:user 0", cx);
            grid.apply_local_filter(cx);
        })
    });
    m.cx.run_until_parked();
    let grid = m.grid();
    assert!(m.cx.update(|_, cx| grid.read(cx).has_local_column_filters()), "the value filter is on");
}

fn has_local_filters(m: &mut Mounted) -> bool {
    let grid = m.grid();
    m.cx.update(|_, cx| grid.read(cx).has_local_column_filters())
}

#[gpui_kit::test]
fn page_size_change_clears_local_column_filters(cx: &mut TestAppContext) {
    let (mut m, _fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    m.wait(|m| m.read(|browser, _| browser.grid().is_some()));
    filter_local_column(&mut m);
    m.update(|browser, cx| browser.paginate(0, 100, cx).detach());
    m.loaded(2);
    assert!(!has_local_filters(&mut m));
}

#[gpui_kit::test]
fn applying_new_conditions_clears_local_filters(cx: &mut TestAppContext) {
    let (mut m, _fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    m.wait(|m| m.read(|browser, _| browser.grid().is_some()));
    filter_local_column(&mut m);
    // The same text keeps them (`:387` only resets on a change).
    m.update(|browser, cx| browser.apply_query_inputs(String::new(), String::new(), cx).detach());
    m.loaded(2);
    assert!(has_local_filters(&mut m));
    m.update(|browser, cx| browser.apply_query_inputs(r#"{"a":1}"#.into(), String::new(), cx).detach());
    m.loaded(3);
    assert!(!has_local_filters(&mut m));
}

#[gpui_kit::test]
fn documents_revision_moves_with_each_applied_page(cx: &mut TestAppContext) {
    let (mut m, _fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    let first = m.read(|browser, _| browser.documents().clone());
    m.update(|browser, cx| browser.refresh(cx).detach());
    m.loaded(2);
    m.read(|browser, _| {
        assert_eq!(browser.documents_revision(), 2);
        assert!(!Arc::ptr_eq(browser.documents(), &first), "a new page is a new Arc");
    });
}

#[gpui_kit::test]
fn sort_by_column_sets_the_sort_json_and_reloads_page_zero(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    m.update(|browser, cx| browser.paginate(200, 200, cx).detach());
    m.loaded(2);
    m.update(|browser, cx| browser.sort_by_column("name", Some(SortDir::Asc), cx).detach());
    m.loaded(3);
    assert_eq!(m.read(|browser, _| browser.sort_input().to_owned()), r#"{"name":1}"#);
    fake.state(|s| {
        assert_eq!(s.finds[2].skip, 0);
        assert_eq!(s.finds[2].sort.as_deref(), Some(r#"{"name":1}"#));
    });
    assert_eq!(m.read(|browser, _| browser.page()), 0);
}

#[gpui_kit::test]
fn sort_clear_empties_the_sort_text(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    m.update(|browser, cx| browser.sort_by_column("name", Some(SortDir::Desc), cx).detach());
    m.loaded(2);
    assert_eq!(m.read(|browser, _| browser.sort_input().to_owned()), r#"{"name":-1}"#);
    m.update(|browser, cx| browser.sort_by_column("name", None, cx).detach());
    m.loaded(3);
    assert_eq!(m.read(|browser, _| browser.sort_input().to_owned()), "");
    assert_eq!(fake.state(|s| s.finds[2].sort.clone()), None);
}

#[gpui_kit::test]
fn refresh_keeps_the_page_and_the_inputs(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.update(|browser, cx| browser.set_inputs(r#"{"a":1}"#.into(), r#"{"b":-1}"#.into(), cx));
    m.update(|browser, cx| browser.load(1, LoadIntent::Page, cx).detach());
    m.loaded(1);
    m.update(|browser, cx| browser.refresh(cx).detach());
    m.loaded(2);
    fake.state(|s| {
        assert_eq!(s.finds[1].skip, 200);
        assert_eq!(s.finds[1].filter, s.finds[0].filter);
        assert_eq!(s.finds[1].sort.as_deref(), Some(r#"{"b":-1}"#));
    });
    m.read(|browser, _| assert_eq!((browser.page(), browser.filter_input()), (1, r#"{"a":1}"#)));
}

#[gpui_kit::test]
fn count_runs_with_an_execution_id_and_makes_the_total_exact(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    assert!(!m.read(|browser, _| browser.total_is_exact()));
    let slot = m.count();
    m.wait(|_| slot.borrow().is_some());
    assert_eq!(slot.borrow().clone(), Some(Ok(Some(42))));
    fake.state(|s| {
        assert_eq!(s.counts.len(), 1);
        assert!(!s.counts[0].1.is_empty());
        assert_ne!(Some(&s.counts[0].1), s.finds[0].execution_id.as_ref(), "its own execution id");
    });
    m.read(|browser, _| {
        assert_eq!(browser.total(), Some(42));
        assert!(browser.total_is_exact());
        assert_eq!(browser.pagination_total(), Some(42));
    });
}

#[gpui_kit::test]
fn count_started_before_a_reload_is_dropped(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    let gate = fake.gate_count();
    let slot = m.count();
    let waiting = fake.clone();
    m.wait(move |_| waiting.state(|s| !s.counts.is_empty()));
    m.update(|browser, cx| browser.refresh(cx).detach());
    m.loaded(2);
    gate.notify_one();
    m.wait(|_| slot.borrow().is_some());
    assert_eq!(slot.borrow().clone(), Some(Ok(None)));
    m.read(|browser, _| assert_eq!(browser.total(), Some(1000)));
}

#[gpui_kit::test]
fn count_for_another_filter_is_dropped(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    let gate = fake.gate_count();
    let slot = m.count();
    let waiting = fake.clone();
    m.wait(move |_| waiting.state(|s| !s.counts.is_empty()));
    // Applying another filter loads again: the count of the old query is dropped.
    m.update(|browser, cx| browser.apply_query_inputs(r#"{"other":1}"#.into(), String::new(), cx).detach());
    gate.notify_one();
    m.wait(|_| slot.borrow().is_some());
    assert_eq!(slot.borrow().clone(), Some(Ok(None)));
    m.loaded(2);
    m.read(|browser, _| assert_eq!(browser.total(), Some(7), "the filtered load's total, not the count's"));
}

#[gpui_kit::test]
fn count_cancelled_on_close(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    let gate = fake.gate_count();
    let slot = m.count();
    let waiting = fake.clone();
    m.wait(move |_| waiting.state(|s| !s.counts.is_empty()));
    let count_id = fake.state(|s| s.counts[0].1.clone());
    m.update(|browser, cx| browser.close(cx).detach());
    let waiting = fake.clone();
    m.wait(move |_| waiting.state(|s| s.cancels.contains(&count_id)));
    gate.notify_one();
    m.wait(|_| slot.borrow().is_some());
    assert_eq!(slot.borrow().clone(), Some(Ok(None)));
}

#[gpui_kit::test]
fn count_cancelled_by_a_new_load(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    let _gate = fake.gate_count();
    let _slot = m.count();
    let waiting = fake.clone();
    m.wait(move |_| waiting.state(|s| !s.counts.is_empty()));
    let count_id = fake.state(|s| s.counts[0].1.clone());
    m.update(|browser, cx| browser.apply_query_inputs(r#"{"x":1}"#.into(), String::new(), cx).detach());
    let waiting = fake.clone();
    m.wait(move |_| waiting.state(|s| s.cancels.contains(&count_id)));
}

#[gpui_kit::test]
fn count_without_a_loaded_page_is_none(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    let slot = m.count();
    m.wait(|_| slot.borrow().is_some());
    assert_eq!(slot.borrow().clone(), Some(Ok(None)));
    assert!(fake.state(|s| s.counts.is_empty()));
}

#[gpui_kit::test]
fn count_failure_is_reported_to_the_grid_provider(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    fake.state(|s| s.count_result = Err("count failed".into()));
    let slot = m.count();
    m.wait(|_| slot.borrow().is_some());
    assert_eq!(slot.borrow().clone(), Some(Err("count failed".to_string())));
    m.read(|browser, _| assert_eq!(browser.total(), Some(1000), "the estimate stays"));
}

#[gpui_kit::test]
fn closed_browser_ignores_answers(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    let gate = fake.gate_find();
    m.start();
    find_waits(&fake, &mut m, 1);
    m.update(|browser, cx| browser.close(cx).detach());
    gate.notify_one();
    let waiting = fake.clone();
    m.wait(move |_| waiting.state(|s| s.finished_finds >= 1));
    m.settle();
    m.read(|browser, _| {
        assert!(browser.documents().is_empty() && browser.total().is_none() && browser.error().is_none());
        assert_eq!(browser.documents_revision(), 0);
    });
}

#[test]
fn copy_documents_only_when_the_lengths_match() {
    let runtime = services::runtime().expect("runtime");
    let page = |extended: Extended| {
        let fake = Fake::new();
        fake.state(|s| s.extended = extended);
        let req = FindRequest {
            connection_id: "c1".into(),
            database: "app".into(),
            collection: "users".into(),
            skip: 0,
            limit: 5,
            filter: None,
            projection: None,
            sort: None,
            collation: None,
            cursor: None,
            cursor_pagination: false,
            execution_id: None,
        };
        let backend: Arc<dyn DocumentBackend> = fake;
        runtime.block_on(load_page(backend, req, Vec::new())).expect("page")
    };
    assert_eq!(page(Extended::Same).copy_documents.map(|docs| docs.len()), Some(5));
    assert!(page(Extended::Short).copy_documents.is_none());
    let absent = page(Extended::Absent);
    assert!(absent.copy_documents.is_none());
    assert_eq!(absent.documents.len(), 5);
    assert_eq!(absent.rows.rows.len(), 5, "the rows are mapped inside load_page");
}

#[gpui_kit::test]
fn elapsed_tick_runs_through_stopping_and_stops_when_the_load_ends(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    let _gate = fake.gate_find();
    let stop_gate = fake.gate_cancel();
    m.start();
    find_waits(&fake, &mut m, 1);
    assert!(m.read(|browser, _| browser.is_ticking()));
    m.update(|browser, cx| browser.cancel_load(cx));
    assert!(m.read(|browser, _| browser.is_ticking()), "the elapsed time runs while stopping");
    stop_gate.notify_one();
    m.wait(|m| m.read(|browser, _| !browser.is_loading()));
    assert!(!m.read(|browser, _| browser.is_ticking()));
}

struct CaptureLog;

static CAPTURED: Mutex<Vec<String>> = Mutex::new(Vec::new());

impl log::Log for CaptureLog {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        CAPTURED.lock().unwrap().push(format!("{}", record.args()));
    }

    fn flush(&self) {}
}

#[gpui_kit::test]
fn logs_carry_ids_and_counts_only(cx: &mut TestAppContext) {
    static LOGGER: CaptureLog = CaptureLog;
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Debug);
    let (mut m, fake) = mount_fake(cx);
    m.update(|browser, cx| {
        browser.set_inputs(r#"{"secret_field":"s3cr3t-value"}"#.into(), r#"{"secret_sort":1}"#.into(), cx)
    });
    m.start();
    m.loaded(1);
    let slot = m.count();
    m.wait(|_| slot.borrow().is_some());
    fake.state(|s| s.find_error = Some("boom".into()));
    m.update(|browser, cx| browser.refresh(cx).detach());
    m.wait(|m| m.read(|browser, _| browser.error().is_some()));
    let lines = CAPTURED.lock().unwrap().clone();
    let ours: Vec<_> = lines.iter().filter(|line| line.starts_with("[mongo]")).collect();
    assert!(ours
        .iter()
        .any(|line| line.contains("load:start") && line.contains("connection=c1") && line.contains("execution=")));
    assert!(ours.iter().any(|line| line.contains("load:done") && line.contains("rows=")));
    assert!(ours.iter().any(|line| line.contains("count:done") && line.contains("count=")));
    for line in &lines {
        for secret in ["secret_field", "s3cr3t-value", "secret_sort", "users", "app", "boom"] {
            if line.starts_with("[mongo]") {
                assert!(!line.contains(secret), "{secret} leaked: {line}");
            }
        }
    }
}

#[gpui_kit::test]
fn activation_with_the_same_signature_keeps_the_rows(cx: &mut TestAppContext) {
    let (mut m, _fake) = mount_fake(cx);
    assert!(m.read(|browser, _| browser.activation_needs_load()), "never loaded");
    m.start();
    m.loaded(1);
    assert!(!m.read(|browser, _| browser.activation_needs_load()));
    m.update(|browser, cx| browser.set_inputs(r#"{"a":1}"#.into(), String::new(), cx));
    assert!(m.read(|browser, _| browser.activation_needs_load()), "typed conditions change the signature");
}

#[gpui_kit::test]
fn activation_after_a_failed_load_reloads(cx: &mut TestAppContext) {
    let (mut m, fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    fake.state(|s| s.find_error = Some("down".into()));
    m.update(|browser, cx| browser.refresh(cx).detach());
    m.wait(|m| m.read(|browser, _| browser.error().is_some()));
    assert!(m.read(|browser, _| browser.activation_needs_load()));
}

#[gpui_kit::test]
fn activation_after_a_payload_drop_reloads(cx: &mut TestAppContext) {
    let (mut m, _fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    assert!(!m.read(|browser, _| browser.activation_needs_load()));
    m.update(|browser, cx| assert!(browser.drop_payload(cx)));
    assert!(m.read(|browser, _| browser.activation_needs_load()));
    assert!(m.read(|browser, _| browser.documents().is_empty()));
}

/// A dropped payload releases the documents, the result and the grid's rows together, and no later source refresh
/// puts a handler over the empty page while rows are still shown.
#[gpui_kit::test]
fn dropped_payload_never_builds_a_handler_over_empty_documents(cx: &mut TestAppContext) {
    let (mut m, _fake) = mount_fake(cx);
    m.start();
    m.loaded(1);
    let grid = m.grid();
    let rows = |m: &mut Mounted| m.cx.update(|_, cx| grid.read(cx).result().rows.len());
    assert!(rows(&mut m) > 0);
    m.update(|browser, cx| assert!(browser.drop_payload(cx)));
    m.cx.run_until_parked();
    assert_eq!(rows(&mut m), 0, "the grid lets go of its rows with the documents");
    assert!(m.read(|browser, _| browser.documents().is_empty() && browser.copy_documents().is_none()));
    // A paging change while dropped does not rebuild the source over the empty page.
    m.update(|browser, cx| browser.set_paging(0, 25, cx));
    m.cx.run_until_parked();
    assert_eq!(rows(&mut m), 0);
}

// ------------------------------------------------------------------- grid save and Export all (T8)

mod grid_save_and_export {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::atomic::{AtomicBool, Ordering};

    use dbx_core::models::connection::ConnectionConfig;
    use dbx_gpui::document::export::{documents_to_export_result, ExportInputs, MongoFullExport, SharedExportInputs};
    use dbx_gpui::document::save::{plan_write_ops, preview_statements, DocumentWriter, MongoSaveHandler, WriteOp};
    use dbx_gpui::grid::edit::custom_save::{
        run_custom_pipeline, CustomSaveHandler, CustomSaveInput, CustomSavePorts, CustomStep, DocumentGridChanges,
        NewRowMeta,
    };
    use dbx_gpui::grid::edit::save::{ChangeCounts, SaveOutcome};
    use dbx_gpui::grid::export::plan::ExportPath;
    use dbx_gpui::grid::export::{
        fetch_full_result, full_result_run, write_full_result, write_local, ExportCancel, ExportOptions, ExportRun,
        ExportSettings, ExportSetup, FullResult, FullResultEvents, FullResultProgress, FullResultSource,
    };
    use dbx_gpui::query::safety::ProductionAssessment;
    use dbx_gpui::settings::editor::EditorSettingsView;
    use futures::channel::mpsc;
    use futures::future::LocalBoxFuture;
    use futures::FutureExt as _;

    use super::*;

    const OID: &str = "64b0f0f0f0f0f0f0f0f0f0f0";

    /// The fetch and the write halves back to back (the grid asks for the path between them).
    async fn run_full_result(
        run: ExportRun,
        options: ExportOptions,
        file_path: String,
        source: Arc<dyn FullResultSource>,
        export_id: String,
        table_name: String,
        tx: futures::channel::mpsc::UnboundedSender<dbx_app::export::TableExportProgress>,
    ) {
        let events = FullResultEvents::new(export_id, table_name, tx);
        if let Some((run, written)) = fetch_full_result(run, source, events.clone()).await {
            write_full_result(run, written, options, file_path, events).await;
        }
    }

    // ------------------------------------------------------------------------------ the pure plan

    fn changes(columns: &[&str], rows: Value) -> DocumentGridChanges {
        DocumentGridChanges {
            dirty_rows: BTreeMap::new(),
            new_rows: Vec::new(),
            new_row_meta: Vec::new(),
            deleted_rows: BTreeSet::new(),
            columns: columns.iter().map(|column| column.to_string()).collect(),
            rows: result(rows, json!(columns)),
        }
    }

    fn dirty(changes: &mut DocumentGridChanges, row: u32, cells: &[(u16, Value)]) {
        changes.dirty_rows.insert(row, cells.iter().cloned().collect());
    }

    fn plan(changes: &DocumentGridChanges, documents: &[Value], copies: Option<&[Value]>) -> Vec<WriteOp> {
        plan_write_ops(changes, documents, copies).expect("a plan")
    }

    #[test]
    fn update_sends_set_and_unset_with_the_serialized_id() {
        let docs = vec![json!({ "_id": { "$oid": OID }, "name": "a", "age": 1 })];
        let mut c = changes(&["_id", "name", "age"], json!([[OID, "a", 1]]));
        dirty(&mut c, 0, &[(1, json!("b")), (2, Value::Null)]);
        assert_eq!(
            plan(&c, &docs, None),
            vec![WriteOp::Update {
                id: format!(r#"{{"$oid":"{OID}"}}"#),
                doc_json: r#"{"$set":{"name":"b"},"$unset":{"age":""}}"#.into(),
            }]
        );
    }

    #[test]
    fn update_with_only_an_id_change_is_skipped() {
        let docs = vec![json!({ "_id": 1, "name": "a" })];
        let mut c = changes(&["_id", "name"], json!([[1, "a"]]));
        dirty(&mut c, 0, &[(0, json!(9))]);
        assert!(plan(&c, &docs, None).is_empty());
    }

    #[test]
    fn string_id_uses_sentinel_prefix() {
        let docs = vec![json!({ "_id": "abc", "name": "a" })];
        let mut c = changes(&["_id", "name"], json!([["abc", "a"]]));
        dirty(&mut c, 0, &[(1, json!("b"))]);
        c.deleted_rows.insert(0);
        let ops = plan(&c, &docs, None);
        let want = r#"__dbx_mongo_string_id__"abc""#;
        assert!(matches!(&ops[0], WriteOp::Update { id, .. } if id == want), "{ops:?}");
        assert!(matches!(&ops[1], WriteOp::Delete { id } if id == want), "{ops:?}");
    }

    #[test]
    fn oid_id_is_sent_as_extended_json() {
        let docs = vec![json!({ "_id": { "$oid": OID }, "n": 1 }), json!({ "_id": { "$numberLong": "7" }, "n": 1 })];
        let mut c = changes(&["_id", "n"], json!([[OID, 1], ["7", 1]]));
        dirty(&mut c, 0, &[(1, json!("2"))]);
        dirty(&mut c, 1, &[(1, json!("3"))]);
        let ops = plan(&c, &docs, None);
        assert!(matches!(&ops[0], WriteOp::Update { id, .. } if id == &format!(r#"{{"$oid":"{OID}"}}"#)), "{ops:?}");
        assert!(matches!(&ops[1], WriteOp::Update { id, .. } if id == r#"{"$numberLong":"7"}"#), "{ops:?}");
    }

    #[test]
    fn delete_uses_the_document_id_not_the_cell_text() {
        // The cell shows the id as text; the document knows it is an ObjectId.
        let docs = vec![json!({ "_id": { "$oid": OID } })];
        let mut c = changes(&["_id"], json!([[OID], ["loose"]]));
        c.deleted_rows.insert(0);
        c.deleted_rows.insert(1);
        let ops = plan(&c, &docs, None);
        assert_eq!(ops[0], WriteOp::Delete { id: format!(r#"{{"$oid":"{OID}"}}"#) });
        // A row with no document falls back to the cell (a string id).
        assert_eq!(ops[1], WriteOp::Delete { id: r#"__dbx_mongo_string_id__"loose""#.into() });
    }

    #[test]
    fn insert_skips_id_and_null_cells() {
        let mut c = changes(&["_id", "name", "age", "note"], json!([]));
        c.new_rows.push(vec![json!("abc"), json!("n"), Value::Null, json!("x")]);
        c.new_row_meta.push(NewRowMeta::default());
        assert_eq!(
            plan(&c, &[], None),
            vec![WriteOp::Insert { doc_json: r#"{"name":"n","note":"x"}"#.into(), preserve_bson_types: false }]
        );
    }

    fn clone_fixture() -> (Vec<Value>, DocumentGridChanges) {
        let copies = vec![json!({
            "_id": { "$oid": OID },
            "name": "a",
            "d": { "$date": "2024-01-01T00:00:00Z" },
            "big": { "$numberLong": "5" },
            "nested": { "x": 1 },
        })];
        let mut c = changes(&["_id", "name", "d", "big", "nested", "gone"], json!([]));
        c.new_rows.push(vec![
            json!(OID),
            json!("edited"),
            json!("2024-01-01T00:00:00.000Z"),
            json!(r#"NumberLong("5")"#),
            json!(r#"{"x":1}"#),
            json!(""),
        ]);
        c.new_row_meta.push(NewRowMeta { source_index: Some(0), edited_columns: BTreeSet::from([1]) });
        (copies, c)
    }

    #[test]
    fn insert_from_a_cloned_row_preserves_bson_types() {
        let (copies, c) = clone_fixture();
        let ops = plan(&c, &[], Some(&copies));
        assert_eq!(
            ops,
            vec![WriteOp::Insert {
                doc_json: r#"{"name":"edited","d":{"$date":"2024-01-01T00:00:00Z"},"big":{"$numberLong":"5"},"nested":{"x":1}}"#
                    .into(),
                preserve_bson_types: true,
            }]
        );
    }

    #[test]
    fn insert_clone_keeps_untouched_fields_from_the_original() {
        let (copies, mut c) = clone_fixture();
        // The grid texts of untouched cells are display strings; only the edited column is read from the row.
        c.new_rows[0][3] = json!("garbled display text");
        let ops = plan(&c, &[], Some(&copies));
        let WriteOp::Insert { doc_json, .. } = &ops[0] else { panic!("{ops:?}") };
        let doc: Value = serde_json::from_str(doc_json).unwrap();
        assert_eq!(doc["big"], json!({ "$numberLong": "5" }));
        assert_eq!(doc["nested"], json!({ "x": 1 }), "an object stays an object, not its text");
        assert!(doc.get("gone").is_none(), "a field the original lacks is not invented");
        assert!(doc.get("_id").is_none(), "primary keys are excluded");
        // Without the copy the same row is a plain insert (no type preservation).
        let plain = plan(&c, &[], None);
        assert!(matches!(&plain[0], WriteOp::Insert { preserve_bson_types: false, .. }));
        // An original that is not an object falls back to the plain insert, still flagged as preserved.
        let scalar = vec![json!(5)];
        assert!(matches!(&plan(&c, &[], Some(&scalar))[0], WriteOp::Insert { preserve_bson_types: true, .. }));
    }

    #[test]
    fn order_is_updates_then_deletes_then_inserts() {
        let docs = vec![json!({ "_id": 1, "n": 1 }), json!({ "_id": 2, "n": 1 })];
        let mut c = changes(&["_id", "n"], json!([[1, 1], [2, 1]]));
        c.new_rows.push(vec![json!(""), json!("5")]);
        c.new_row_meta.push(NewRowMeta::default());
        c.deleted_rows.insert(1);
        dirty(&mut c, 0, &[(1, json!("2"))]);
        let kinds: Vec<&str> = plan(&c, &docs, None)
            .iter()
            .map(|op| match op {
                WriteOp::Update { .. } => "update",
                WriteOp::Delete { .. } => "delete",
                WriteOp::Insert { .. } => "insert",
            })
            .collect();
        assert_eq!(kinds, ["update", "delete", "insert"]);
    }

    #[test]
    fn row_without_an_id_is_skipped() {
        let docs = vec![json!({ "_id": 1, "n": 1 })];
        let mut c = changes(&["_id", "n"], json!([[1, 1], [null, 1]]));
        dirty(&mut c, 1, &[(1, json!("2"))]);
        dirty(&mut c, 7, &[(1, json!("2"))]);
        c.deleted_rows.insert(1);
        c.deleted_rows.insert(9);
        assert!(plan(&c, &docs, None).is_empty());
        // A grid with no `_id` column cannot save at all (`DB:1127`).
        let c = changes(&["n"], json!([[1]]));
        assert_eq!(plan_write_ops(&c, &docs, None).unwrap_err(), "No _id column");
    }

    #[test]
    fn big_integer_cell_edit_becomes_number_long() {
        let docs = vec![json!({ "_id": 1, "n": 1 })];
        let mut c = changes(&["_id", "n"], json!([[1, 1]]));
        dirty(&mut c, 0, &[(1, json!("9007199254740993"))]);
        let ops = plan(&c, &docs, None);
        assert_eq!(
            ops,
            vec![WriteOp::Update {
                id: "1".into(),
                doc_json: r#"{"$set":{"n":{"$numberLong":"9007199254740993"}}}"#.into()
            }]
        );
    }

    #[test]
    fn number_beyond_int64_stays_a_string() {
        let docs = vec![json!({ "_id": 1, "n": 1 })];
        let mut c = changes(&["_id", "n"], json!([[1, 1]]));
        dirty(&mut c, 0, &[(1, json!("12345678901234567890123"))]);
        let ops = plan(&c, &docs, None);
        assert_eq!(
            ops,
            vec![WriteOp::Update { id: "1".into(), doc_json: r#"{"$set":{"n":"12345678901234567890123"}}"#.into() }]
        );
    }

    #[test]
    fn preview_text_for_update_delete_and_insert() {
        let docs = vec![json!({ "_id": 1, "name": "a", "age": 1 }), json!({ "_id": 2, "name": "b", "age": 2 })];
        let mut c = changes(&["_id", "name", "age"], json!([[1, "a", 1], [2, "b", 2]]));
        dirty(&mut c, 0, &[(1, json!("x")), (2, Value::Null)]);
        c.deleted_rows.insert(1);
        c.new_rows.push(vec![json!(""), json!("n"), json!("5")]);
        c.new_row_meta.push(NewRowMeta::default());
        assert_eq!(
            preview_statements("users", &c, &docs, None),
            [
                r#"db.users.updateOne({_id: 1}, {"$set":{"name":"x"},"$unset":{"age":""}})"#,
                "db.users.deleteOne({_id: 2})",
                r#"db.users.insertOne({"name":"n","age":5})"#,
            ]
        );
        // Vue previews an update even when it would send nothing; rows without an id are skipped.
        let mut empty = changes(&["_id", "name"], json!([[1, "a"], [null, "b"]]));
        dirty(&mut empty, 0, &[(0, json!(1))]);
        dirty(&mut empty, 1, &[(1, json!("z"))]);
        assert_eq!(preview_statements("users", &empty, &docs, None), ["db.users.updateOne({_id: 1}, {})"]);
    }

    #[test]
    fn preview_uses_shell_literals_for_dates_and_object_ids() {
        let (copies, mut c) = clone_fixture();
        let docs = vec![json!({ "_id": { "$oid": OID } })];
        c.rows = result(json!([[OID, "a", null, null, null, null]]), json!(c.columns));
        c.deleted_rows.insert(0);
        assert_eq!(
            preview_statements("users", &c, &docs, Some(&copies)),
            [
                format!(r#"db.users.deleteOne({{_id: ObjectId("{OID}")}})"#),
                r#"db.users.insertOne({"name":"edited","d":ISODate("2024-01-01T00:00:00Z"),"big":NumberLong("5"),"nested":{"x":1}})"#
                    .to_string(),
            ]
        );
    }

    #[test]
    fn write_op_debug_prints_variant_and_lengths_only() {
        let text = format!(
            "{:?} {:?} {:?}",
            WriteOp::Update { id: "SECRET-ID".into(), doc_json: r#"{"secret":1}"#.into() },
            WriteOp::Delete { id: "SECRET-ID".into() },
            WriteOp::Insert { doc_json: r#"{"secret":1}"#.into(), preserve_bson_types: true },
        );
        assert!(!text.contains("SECRET") && !text.contains("secret"), "{text}");
        assert!(
            text.contains("Update") && text.contains("Delete") && text.contains("Insert") && text.contains("id_len"),
            "{text}"
        );
    }

    // ------------------------------------------------------------------------------ the handler

    struct FakeWriter {
        ops: Mutex<Vec<WriteOp>>,
        log: Arc<Mutex<Vec<String>>>,
        /// The write at this index (0-based) fails with `error`.
        fail_at: Option<usize>,
        error: String,
    }

    impl FakeWriter {
        fn new() -> Arc<Self> {
            Self::failing(None, "")
        }

        fn failing(fail_at: Option<usize>, error: &str) -> Arc<Self> {
            Arc::new(Self { ops: Mutex::default(), log: Arc::default(), fail_at, error: error.into() })
        }

        fn ops(&self) -> Vec<WriteOp> {
            self.ops.lock().unwrap().clone()
        }
    }

    impl DocumentWriter for FakeWriter {
        fn write(&self, op: WriteOp) -> BoxFuture<'static, Result<(), String>> {
            let index = {
                let mut ops = self.ops.lock().unwrap();
                ops.push(op);
                ops.len() - 1
            };
            self.log.lock().unwrap().push("write".into());
            let failed = (self.fail_at == Some(index)).then(|| self.error.clone());
            Box::pin(async move { failed.map_or(Ok(()), Err) })
        }
    }

    fn three_writes() -> (Vec<Value>, DocumentGridChanges) {
        let docs = vec![json!({ "_id": 1, "n": 1 }), json!({ "_id": 2, "n": 1 })];
        let mut c = changes(&["_id", "n"], json!([[1, 1], [2, 1]]));
        dirty(&mut c, 0, &[(1, json!("2"))]);
        c.deleted_rows.insert(1);
        c.new_rows.push(vec![json!(""), json!("5")]);
        c.new_row_meta.push(NewRowMeta::default());
        (docs, c)
    }

    fn handler(writer: &Arc<FakeWriter>, docs: Vec<Value>) -> Rc<MongoSaveHandler> {
        let writer: Arc<dyn DocumentWriter> = writer.clone();
        MongoSaveHandler::new("users".into(), writer, Arc::new(docs), None)
    }

    #[test]
    fn write_failure_stops_and_reports_the_message() {
        let writer = FakeWriter::failing(Some(1), "E11000 duplicate key");
        let (docs, c) = three_writes();
        let result = futures::executor::block_on(handler(&writer, docs).save(c));
        assert_eq!(result, Err("E11000 duplicate key".to_string()));
        // The update went through and stays; the failed delete was the last attempt; the insert never ran.
        let ops = writer.ops();
        assert_eq!(ops.len(), 2, "{ops:?}");
        assert!(matches!(ops[0], WriteOp::Update { .. }) && matches!(ops[1], WriteOp::Delete { .. }));
    }

    #[test]
    fn read_only_backend_error_surfaces_the_text() {
        let text = "Connection is read-only. Disable read-only mode to insert documents.";
        let writer = FakeWriter::failing(Some(0), text);
        let (docs, c) = three_writes();
        let result = futures::executor::block_on(handler(&writer, docs).save(c));
        assert_eq!(result, Err(text.to_string()), "the backend gate's text is shown as it is");
        assert_eq!(writer.ops().len(), 1);
    }

    #[test]
    fn handler_flags_and_label() {
        let writer = FakeWriter::new();
        let handler = handler(&writer, Vec::new());
        assert!(handler.supports_insert() && handler.can_delete());
        assert!(handler.readonly_columns().is_empty());
        assert_eq!(handler.target_label(), "users");
    }

    struct Ports {
        log: Arc<Mutex<Vec<String>>>,
        unlock: bool,
        handler: Rc<MongoSaveHandler>,
        changes: DocumentGridChanges,
    }

    impl Ports {
        fn push(&self, step: &str) {
            self.log.lock().unwrap().push(step.into());
        }
    }

    impl CustomSavePorts for Ports {
        fn unlock_read_only(&mut self, _: &ConnectionConfig, _: String) -> LocalBoxFuture<'static, bool> {
            self.push("unlock");
            futures::future::ready(self.unlock).boxed_local()
        }

        fn confirm_production(&mut self, _: String, _: ProductionAssessment) -> LocalBoxFuture<'static, bool> {
            self.push("production");
            futures::future::ready(true).boxed_local()
        }

        fn save(&mut self) -> LocalBoxFuture<'static, Result<(), String>> {
            self.push("save");
            self.handler.save(self.changes.clone())
        }

        fn applied(&mut self) {
            self.push("applied");
        }

        fn scrub(&mut self, text: String) -> LocalBoxFuture<'static, String> {
            futures::future::ready(text).boxed_local()
        }

        fn insert_not_supported_text(&mut self) -> String {
            String::new()
        }
    }

    fn config(read_only: bool, production: bool) -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": "c1", "name": "Conn", "db_type": "mongodb", "host": "127.0.0.1", "port": 27017,
            "username": "u", "password": "", "read_only": read_only, "is_production": production,
        }))
        .expect("config")
    }

    fn pipeline_input() -> CustomSaveInput {
        CustomSaveInput {
            config: Some(config(true, true)),
            database: "app".into(),
            db_type: Some(DatabaseType::MongoDb),
            counts: ChangeCounts { inserted: 1, updated: 1, deleted: 1 },
            has_new_rows: true,
            supports_insert: true,
        }
    }

    /// T5's ports with this handler as the write: the unlock, then the production confirm, then the writes.
    #[test]
    fn save_through_the_grid_asks_unlock_then_production_then_writes() {
        let writer = FakeWriter::new();
        let (docs, changes) = three_writes();
        let mut ports = Ports {
            log: writer.log.clone(),
            unlock: true,
            handler: handler(&writer, docs.clone()),
            changes: changes.clone(),
        };
        let report = futures::executor::block_on(run_custom_pipeline(pipeline_input(), &mut ports));
        assert_eq!(report.outcome, SaveOutcome::Saved { affected: None });
        assert_eq!(
            report.steps,
            [
                CustomStep::ReadOnlyUnlock,
                CustomStep::Production,
                CustomStep::InsertCheck,
                CustomStep::Save,
                CustomStep::Applied
            ]
        );
        assert_eq!(
            *writer.log.lock().unwrap(),
            ["unlock", "production", "save", "write", "write", "write", "applied"],
            "no write before both dialogs are answered"
        );
        // A declined unlock writes nothing.
        let writer = FakeWriter::new();
        let mut ports = Ports { log: writer.log.clone(), unlock: false, handler: handler(&writer, docs), changes };
        let report = futures::executor::block_on(run_custom_pipeline(pipeline_input(), &mut ports));
        assert_eq!(report.outcome, SaveOutcome::Cancelled);
        assert!(writer.ops().is_empty());
    }

    // ------------------------------------------------------------------- the browser's editable grid

    fn mount_editable(cx: &mut TestAppContext, available: u64) -> (Mounted, Arc<Fake>, Arc<FakeWriter>) {
        let (mut m, fake) = mount_fake(cx);
        fake.state(|s| {
            s.available = available;
            s.total = available;
            s.total_exact = true;
        });
        let writer = FakeWriter::new();
        let seam: Arc<dyn DocumentWriter> = writer.clone();
        m.update(|browser, _| browser.set_writer(seam));
        m.start();
        m.loaded(1);
        (m, fake, writer)
    }

    impl Mounted {
        fn edit_cell(&mut self, row: u32, col: usize, value: &str, original: &str) {
            let grid = self.grid();
            let (value, original) = (json!(value), json!(original));
            self.cx.update(|_, cx| {
                grid.update(cx, |grid, cx| {
                    grid.update_pending(cx, |pending| pending.set_cell(RowRef::Source(row), col, value, &original))
                })
            });
            self.cx.run_until_parked();
        }

        fn commit(&mut self) -> Rc<RefCell<Option<SaveOutcome>>> {
            let out = Rc::new(RefCell::new(None));
            let (sink, grid) = (out.clone(), self.grid());
            self.cx.update(|_, cx| {
                let task = grid.update(cx, |grid, cx| grid.commit_changes(cx));
                cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
            });
            out
        }
    }

    #[gpui_kit::test]
    fn the_collection_grid_is_editable_with_a_custom_target(cx: &mut TestAppContext) {
        let (mut m, _fake, _writer) = mount_editable(cx, 3);
        let grid = m.grid();
        m.cx.update(|_, cx| {
            let grid = grid.read(cx);
            assert!(grid.editable());
            assert!(!grid.edit_state().keyless_badge());
            // The debug text of the target carries counts and flags, never the collection or database names.
            let target = grid.edit_state().target().expect("a target");
            let text = format!("{target:?}");
            assert!(!text.contains("users") && !text.contains("app") && !text.contains("c1"), "{text}");
        });
    }

    #[gpui_kit::test]
    fn saved_page_reloads_once(cx: &mut TestAppContext) {
        let (mut m, fake, writer) = mount_editable(cx, 3);
        m.edit_cell(0, 1, "renamed", "user 0");
        let out = m.commit();
        m.wait(|_| out.borrow().is_some());
        assert_eq!(out.borrow().clone(), Some(SaveOutcome::Saved { affected: None }));
        assert_eq!(
            writer.ops(),
            vec![WriteOp::Update { id: "0".into(), doc_json: r#"{"$set":{"name":"renamed"}}"#.into() }]
        );
        // One reload, from the grid's `finish_save` (R3): the handler never reloads.
        m.wait(|_| fake.state(|s| s.finds.len() >= 2));
        m.settle();
        assert_eq!(fake.state(|s| s.finds.len()), 2, "the first load and exactly one reload");
        fake.state(|s| assert_eq!(s.finds[1].skip, s.finds[0].skip, "the same page"));
        m.read(|browser, _| assert_eq!(browser.documents().len(), 3));
    }

    #[gpui_kit::test]
    fn documents_snapshot_matches_the_rows_on_screen(cx: &mut TestAppContext) {
        let (mut m, _fake, writer) = mount_editable(cx, 300);
        let size = m.read(|browser, _| browser.page_size());
        m.update(|browser, cx| browser.paginate(size, size, cx).detach());
        m.loaded(2);
        assert_eq!(m.read(|browser, _| browser.page()), 1);
        // Row 0 of the second page is document 200: the handler resolves the index against that page.
        m.edit_cell(0, 1, "second page", "user 200");
        let out = m.commit();
        m.wait(|_| out.borrow().is_some());
        assert_eq!(
            writer.ops(),
            vec![WriteOp::Update { id: size.to_string(), doc_json: r#"{"$set":{"name":"second page"}}"#.into() }]
        );
    }

    #[gpui_kit::test]
    fn failed_write_keeps_the_changes_and_shows_the_message(cx: &mut TestAppContext) {
        let (mut m, fake, _) = mount_editable(cx, 3);
        let writer = FakeWriter::failing(Some(0), "Connection is read-only.");
        let seam: Arc<dyn DocumentWriter> = writer.clone();
        m.update(|browser, _| browser.set_writer(seam));
        // The handler is built per page: reload so the new writer is the one on screen.
        m.update(|browser, cx| browser.refresh(cx).detach());
        m.loaded(2);
        m.edit_cell(0, 1, "x", "user 0");
        let out = m.commit();
        m.wait(|_| out.borrow().is_some());
        assert_eq!(out.borrow().clone(), Some(SaveOutcome::Interrupted(Some("Connection is read-only.".into()))));
        let grid = m.grid();
        m.cx.update(|_, cx| {
            assert_eq!(grid.read(cx).save_error(), Some("Connection is read-only."));
            assert_eq!(grid.read(cx).pending().count(), 1, "the changes stay");
        });
        m.settle();
        assert_eq!(fake.state(|s| s.finds.len()), 2, "no reload after a failed save");
    }

    /// T6's open point: Set NULL on the editable collection grid stores the grid's null marker, and the save sends an
    /// explicit BSON null (`$set` to null), not an `$unset`.
    #[gpui_kit::test]
    fn set_null_on_the_editable_grid_saves_an_explicit_null(cx: &mut TestAppContext) {
        let (mut m, _fake, writer) = mount_editable(cx, 3);
        m.click("grid-td-0-1");
        let grid = m.grid();
        m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.set_selection_null(cx)));
        m.cx.run_until_parked();
        m.cx.update(|_, cx| {
            let grid = grid.read(cx);
            assert_eq!(grid.pending().value(RowRef::Source(0), 1).cloned(), Some(json!(GRID_NULL)));
            assert_eq!(grid.table().read(cx).delegate().cell_text_at(0, 1).to_string(), "NULL");
        });
        let out = m.commit();
        m.wait(|_| out.borrow().is_some());
        assert_eq!(
            writer.ops(),
            vec![WriteOp::Update { id: "0".into(), doc_json: r#"{"$set":{"name":null}}"#.into() }]
        );
    }

    #[gpui_kit::test]
    fn preview_shows_the_shell_statements(cx: &mut TestAppContext) {
        let (mut m, _fake, _writer) = mount_editable(cx, 3);
        m.edit_cell(1, 1, "q", "user 1");
        let grid = m.grid();
        m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.open_sql_preview(cx)));
        m.wait(|m| {
            let grid = m.grid();
            m.cx.update(|_, cx| grid.read(cx).preview_open())
        });
        let text = m.cx.update(|_, cx| grid.read(cx).preview_sql().to_owned());
        assert_eq!(text, r#"db.users.updateOne({_id: 1}, {"$set":{"name":"q"}})"#);
    }

    #[gpui_kit::test]
    fn the_browser_exposes_the_writer_for_the_document_view(cx: &mut TestAppContext) {
        let (mut m, _fake, writer) = mount_editable(cx, 1);
        let shared = m.read(|browser, _| browser.writer());
        futures::executor::block_on(shared.write(WriteOp::Delete { id: "9".into() })).unwrap();
        assert_eq!(writer.ops(), vec![WriteOp::Delete { id: "9".into() }]);
    }

    // ------------------------------------------------------- typed cells through the real editor (F6, F7)

    fn mount_docs(cx: &mut TestAppContext, docs: Vec<Value>) -> (Mounted, Arc<Fake>, Arc<FakeWriter>) {
        let (mut m, fake) = mount_fake(cx);
        fake.state(|s| {
            s.available = docs.len() as u64;
            s.total = docs.len() as u64;
            s.total_exact = true;
            s.custom_docs = Some(docs);
        });
        let writer = FakeWriter::new();
        let seam: Arc<dyn DocumentWriter> = writer.clone();
        m.update(|browser, _| browser.set_writer(seam));
        m.start();
        m.loaded(1);
        (m, fake, writer)
    }

    impl Mounted {
        /// Opens the cell's editor with Enter, types `text` over the selected cell text and commits with Enter.
        fn type_into(&mut self, selector: &'static str, text: &str) {
            self.click(selector);
            self.cx.simulate_keystrokes("enter");
            self.cx.run_until_parked();
            self.cx.simulate_input(text);
            self.cx.simulate_keystrokes("enter");
            self.cx.run_until_parked();
        }
    }

    fn numeric_docs() -> Vec<Value> {
        vec![json!({ "_id": 1, "n": 5 }), json!({ "_id": 2, "big": { "$numberLong": "9007199254740993" } })]
    }

    /// An int64 typed into a cell keeps its exact digits (`parseMongoInputValue`), for a plain-number field and for
    /// an original `NumberLong` one: 2^53 + 3 does not survive a round trip through a double.
    #[gpui_kit::test]
    fn int64_cell_typed_in_the_editor_saves_as_number_long(cx: &mut TestAppContext) {
        let (mut m, _fake, writer) = mount_docs(cx, numeric_docs());
        m.type_into("grid-td-0-1", "9007199254740995");
        m.type_into("grid-td-1-2", "9007199254740995");
        let out = m.commit();
        m.wait(|_| out.borrow().is_some());
        assert_eq!(out.borrow().clone(), Some(SaveOutcome::Saved { affected: None }));
        let long = r#"{"$numberLong":"9007199254740995"}"#;
        assert_eq!(
            writer.ops(),
            vec![
                WriteOp::Update { id: "1".into(), doc_json: format!(r#"{{"$set":{{"n":{long}}}}}"#) },
                WriteOp::Update { id: "2".into(), doc_json: format!(r#"{{"$set":{{"big":{long}}}}}"#) },
            ]
        );
    }

    /// `1e400` is `Infinity` in Vue and `JSON.stringify` writes `null` into `$set` (`dataGridCellCoercion.ts:46-55`):
    /// the field stays, set to null; it is never `$unset`.
    #[gpui_kit::test]
    fn non_finite_number_in_a_mongo_cell_saves_null_not_unset(cx: &mut TestAppContext) {
        let (mut m, _fake, writer) = mount_docs(cx, numeric_docs());
        m.type_into("grid-td-0-1", "1e400");
        let out = m.commit();
        m.wait(|_| out.borrow().is_some());
        assert_eq!(writer.ops(), vec![WriteOp::Update { id: "1".into(), doc_json: r#"{"$set":{"n":null}}"#.into() }]);
    }

    /// The grid commit, the real read-only unlock dialog, the real production review, then the writer: nothing is
    /// written before both are confirmed.
    #[gpui_kit::test]
    fn grid_commit_on_read_only_production_mongo_asks_both_dialogs_then_writes(cx: &mut TestAppContext) {
        let (mut m, _fake, writer) = mount_editable(cx, 3);
        let services = m.read(|browser, _| browser.services().clone());
        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": "c1", "name": "Conn", "db_type": "mongodb", "host": "127.0.0.1", "port": 27017,
            "username": "u", "password": "", "read_only": true, "is_production": true,
        }))
        .expect("config");
        services::runtime()
            .expect("runtime")
            .block_on(async { services.state.configs.write().await.insert("c1".into(), config) });
        m.cx.update(|window, cx| {
            window.activate_window();
            dbx_gpui::query::guards::ReadOnlyUnlocks::install(cx);
            cx.set_global(EditorSettingsView::defaults());
        });
        m.edit_cell(0, 1, "renamed", "user 0");
        let out = m.commit();
        m.wait(|m| m.cx.debug_bounds("danger-confirm-confirm").is_some());
        assert!(writer.ops().is_empty(), "nothing is written before the unlock");
        m.click("danger-confirm-confirm");
        m.wait(|m| m.cx.debug_bounds("danger-confirm-confirm").is_some());
        assert!(writer.ops().is_empty(), "nothing is written before the production review");
        m.click("danger-confirm-confirm");
        m.wait(|_| out.borrow().is_some());
        assert_eq!(out.borrow().clone(), Some(SaveOutcome::Saved { affected: None }));
        assert_eq!(
            writer.ops(),
            vec![WriteOp::Update { id: "0".into(), doc_json: r#"{"$set":{"name":"renamed"}}"#.into() }]
        );
    }

    // ------------------------------------------------------------------------------ Export all

    fn export_settings(batch: usize, limit: Option<usize>) -> ExportSettings {
        let mut settings = ExportSettings::from_view(&EditorSettingsView::defaults());
        settings.batch_size = batch;
        settings.row_limit = limit;
        settings
    }

    fn source(fake: &Arc<Fake>, inputs: &SharedExportInputs) -> MongoFullExport {
        let backend: Arc<dyn DocumentBackend> = fake.clone();
        MongoFullExport::new(backend, "c1".into(), "app".into(), "users".into(), inputs.clone())
    }

    struct Fetched {
        result: Result<Option<FullResult>, String>,
        progress: Vec<(u64, Option<u64>)>,
    }

    fn fetch(source: &MongoFullExport, settings: ExportSettings, cancel: ExportCancel) -> Fetched {
        let seen: Arc<Mutex<Vec<(u64, Option<u64>)>>> = Arc::default();
        let sink = seen.clone();
        let progress: FullResultProgress = Arc::new(move |rows, total| sink.lock().unwrap().push((rows, total)));
        let result = futures::executor::block_on(source.fetch(settings, progress, cancel));
        let progress = seen.lock().unwrap().clone();
        Fetched { result, progress }
    }

    fn fresh_cancel() -> ExportCancel {
        Arc::new(AtomicBool::new(false))
    }

    fn rows_of(fetched: &Fetched) -> usize {
        fetched.result.as_ref().ok().and_then(Option::as_ref).expect("a result").result.rows.len()
    }

    fn pages(fake: &Arc<Fake>) -> Vec<(u64, i64)> {
        fake.state(|s| s.finds.iter().map(|req| (req.skip, req.limit)).collect())
    }

    #[test]
    fn export_fetches_pages_until_a_short_page() {
        let fake = Fake::new();
        fake.state(|s| (s.available, s.total, s.total_exact) = (5, 1000, false));
        let fetched = fetch(&source(&fake, &Default::default()), export_settings(2, None), fresh_cancel());
        assert_eq!(rows_of(&fetched), 5);
        assert_eq!(pages(&fake), [(0, 2), (2, 2), (4, 2)], "skip is the rows so far; the third page is short");
    }

    #[test]
    fn export_stops_at_the_exact_total() {
        let fake = Fake::new();
        fake.state(|s| (s.available, s.total, s.total_exact) = (100, 4, true));
        let fetched = fetch(&source(&fake, &Default::default()), export_settings(2, None), fresh_cancel());
        assert_eq!(rows_of(&fetched), 4);
        assert_eq!(pages(&fake), [(0, 2), (2, 2)], "no third request once the exact total is reached");
    }

    #[test]
    fn export_row_limit_setting_caps_the_rows() {
        let fake = Fake::new();
        fake.state(|s| (s.available, s.total, s.total_exact) = (100, 100, false));
        let fetched = fetch(&source(&fake, &Default::default()), export_settings(2, Some(5)), fresh_cancel());
        assert_eq!(rows_of(&fetched), 5);
        assert_eq!(pages(&fake), [(0, 2), (2, 2), (4, 1)], "the last request asks for what is left under the limit");
    }

    #[test]
    fn export_progress_reports_rows_and_the_exact_total() {
        let fake = Fake::new();
        fake.state(|s| (s.available, s.total, s.total_exact) = (100, 4, true));
        let fetched = fetch(&source(&fake, &Default::default()), export_settings(2, None), fresh_cancel());
        assert_eq!(fetched.progress, [(2, Some(4)), (4, Some(4))]);
        // An estimated total is never reported as exact.
        let fake = Fake::new();
        fake.state(|s| (s.available, s.total, s.total_exact) = (3, 1000, false));
        let fetched = fetch(&source(&fake, &Default::default()), export_settings(2, None), fresh_cancel());
        assert_eq!(fetched.progress, [(2, None), (3, None)]);
        // The row limit caps the reported total.
        let fake = Fake::new();
        fake.state(|s| (s.available, s.total, s.total_exact) = (100, 100, true));
        let fetched = fetch(&source(&fake, &Default::default()), export_settings(2, Some(3)), fresh_cancel());
        assert_eq!(fetched.progress.last(), Some(&(3, Some(3))));
    }

    #[test]
    fn export_cancel_stops_between_pages() {
        let fake = Fake::new();
        fake.state(|s| (s.available, s.total, s.total_exact) = (100, 100, false));
        let cancel = fresh_cancel();
        let flag = cancel.clone();
        let progress: FullResultProgress = Arc::new(move |_, _| flag.store(true, Ordering::SeqCst));
        let answer = futures::executor::block_on(source(&fake, &Default::default()).fetch(
            export_settings(2, None),
            progress,
            cancel,
        ));
        assert!(matches!(answer, Ok(None)), "a cancelled fetch has no result");
        assert_eq!(pages(&fake), [(0, 2)], "the page in flight finished; no further request");
    }

    #[test]
    fn export_result_columns_follow_first_seen_order_with_a_value_column_for_scalars() {
        let docs = vec![json!({ "b": 1, "a": 2 }), json!(7), json!({ "c": null, "a": 3 })];
        let result = documents_to_export_result(&docs, 5);
        assert_eq!(result.columns, ["b", "a", "value", "c"]);
        let row = |i: usize| -> Vec<Value> { (0..4).map(|c| result.rows.value(i, c).unwrap()).collect() };
        assert_eq!(row(0), [json!(1), json!(2), Value::Null, Value::Null]);
        assert_eq!(row(1), [Value::Null, Value::Null, json!(7), Value::Null]);
        assert_eq!(row(2), [Value::Null, json!(3), Value::Null, Value::Null]);
        assert_eq!(result.execution_time_ms, 5);
        assert!(!result.truncated);
        // An extended id reads as its text, other objects as JSON text (`mongoDocumentIdForGrid`).
        let docs = vec![json!({ "_id": { "$oid": OID }, "o": { "x": 1 } })];
        let result = documents_to_export_result(&docs, 0);
        assert_eq!(result.rows.value(0, 0), Some(json!(OID)));
        assert_eq!(result.rows.value(0, 1), Some(json!(r#"{"x":1}"#)));
    }

    #[test]
    fn export_cells_are_source_values_not_grid_encoded() {
        // A real string in the reserved grid namespace: a grid-decoded export would turn it into NULL.
        let reserved = GRID_NULL.to_string();
        let docs = vec![json!({ "_id": 1, "s": reserved, "n": null })];
        let result = Arc::new(documents_to_export_result(&docs, 0));
        assert_eq!(result.rows.value(0, 1), Some(json!(GRID_NULL)));
        assert_eq!(result.rows.value(0, 2), Some(Value::Null), "an explicit null is a plain null, not the marker");
        let run = full_result_run(&base_run("grid.exportCsv"), FullResult { result, documents: None });
        assert!(!run.mongo, "the cells are source values: no grid decoding");
        assert_eq!(collect_rows(&run, false, false), vec![vec![json!(1), json!(GRID_NULL), Value::Null]]);
    }

    fn base_run(key: &str) -> ExportRun {
        ExportRun {
            item: ExportItem::from_menu_key(key).expect("item"),
            context: GridContext::Results,
            path: ExportPath::FullResult,
            setup: None,
            result: Arc::new(documents_to_export_result(&[], 0)),
            columns: Vec::new(),
            rows: None,
            sql: String::new(),
            where_input: None,
            order_by: None,
            comments: Vec::new(),
            settings: export_settings(2000, None),
            mongo: true,
        }
    }

    struct Failing(&'static str);

    impl FullResultSource for Failing {
        fn fetch(
            &self,
            _: ExportSettings,
            _: FullResultProgress,
            _: ExportCancel,
        ) -> BoxFuture<'static, Result<Option<FullResult>, String>> {
            let message = self.0.to_string();
            Box::pin(async move { Err(message) })
        }
    }

    #[test]
    fn export_failure_writes_nothing_and_toasts() {
        // The toast and the tracker row are asserted in `grid::export::tracker_tests`
        // (`full_result_failure_writes_nothing_and_toasts`); here the events of the run itself.
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("out.csv");
        let (tx, mut rx) = mpsc::unbounded();
        futures::executor::block_on(run_full_result(
            base_run("grid.exportCsv"),
            ExportOptions::default(),
            file.to_string_lossy().into_owned(),
            Arc::new(Failing("connection lost")),
            "e1".into(),
            "users".into(),
            tx,
        ));
        let mut last = None;
        while let Ok(event) = rx.try_recv() {
            last = Some(event);
        }
        let last = last.expect("a terminal event");
        assert!(matches!(last.status, dbx_app::export::ExportStatus::Error));
        assert_eq!(last.error_message.as_deref(), Some("connection lost"));
        assert!(!file.exists(), "a failed fetch writes nothing");
    }

    #[gpui_kit::test]
    fn export_uses_the_current_filter_and_sort_at_export_time(cx: &mut TestAppContext) {
        let (mut m, fake, _writer) = mount_editable(cx, 3);
        m.update(|browser, cx| browser.set_inputs(r#"{"a":1}"#.into(), r#"{"b":-1}"#.into(), cx));
        let item = ExportItem::from_menu_key("grid.exportCsv").expect("item");
        let grid = m.grid();
        let run = m.cx.update(|_, cx| grid.read(cx).export_run(item, cx)).expect("a run");
        assert_eq!(run.path, ExportPath::FullResult, "Export all of the collection fetches every document");
        let full = run.setup.as_ref().and_then(|setup| setup.full_result.clone()).expect("a source");
        fake.state(|s| s.finds.clear());
        let first =
            futures::executor::block_on(full.fetch(export_settings(2000, None), Arc::new(|_, _| {}), fresh_cancel()));
        assert!(first.is_ok());
        let seen = fake.state(|s| (s.finds[0].filter.clone(), s.finds[0].sort.clone()));
        assert_eq!(seen, (Some(r#"{"a":1}"#.to_string()), Some(r#"{"b":-1}"#.to_string())));
        // Typing something else before the next export: the same source reads the new text when it starts.
        m.update(|browser, cx| browser.set_inputs(String::new(), String::new(), cx));
        fake.state(|s| s.finds.clear());
        let second =
            futures::executor::block_on(full.fetch(export_settings(2000, None), Arc::new(|_, _| {}), fresh_cancel()));
        assert!(second.is_ok());
        assert_eq!(fake.state(|s| (s.finds[0].filter.clone(), s.finds[0].sort.clone())), (None, None));
        // A filter that does not parse fails before any request.
        m.update(|browser, cx| browser.set_inputs("{".into(), String::new(), cx));
        fake.state(|s| s.finds.clear());
        let third =
            futures::executor::block_on(full.fetch(export_settings(2000, None), Arc::new(|_, _| {}), fresh_cancel()));
        assert!(third.is_err());
        assert!(fake.state(|s| s.finds.is_empty()));
    }

    #[test]
    fn json_export_keeps_extended_json_from_the_copy_documents() {
        let plain = vec![
            json!({ "_id": { "$oid": OID }, "n": { "$numberLong": "5" }, "d": { "$date": "2024-01-01T00:00:00Z" } }),
        ];
        let result = Arc::new(documents_to_export_result(&plain, 0));
        assert_eq!(result.columns, ["_id", "n", "d"]);
        let extended = Arc::new(plain.clone());
        let read = |key: &str, documents: Option<Arc<Vec<Value>>>| {
            let full = FullResult { result: result.clone(), documents };
            let run = full_result_run(&base_run(key), full);
            collect_rows(&run, false, false)
        };
        // CSV and friends read the source cells: ids and numbers as text.
        assert_eq!(read("grid.exportCsv", Some(extended.clone()))[0][1], json!("5"));
        // JSON reads the extended copies by column name.
        let json_rows = read("grid.exportJson", Some(extended.clone()));
        assert_eq!(json_rows[0][1], json!({ "$numberLong": "5" }));
        assert_eq!(json_rows[0][0], json!({ "$oid": OID }));
        // Without copies (a short extended list) the source cells stay.
        assert_eq!(read("grid.exportJson", None)[0][1], json!("5"));
        // And the file keeps the wrappers.
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("out.json").to_string_lossy().into_owned();
        let full = FullResult { result: result.clone(), documents: Some(extended) };
        let run = full_result_run(&base_run("grid.exportJson"), full);
        services::runtime()
            .expect("runtime")
            .block_on(write_local(run, ExportOptions::default(), file.clone()))
            .unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("$numberLong") && text.contains("$oid") && text.contains("$date"), "{text}");
    }

    /// Records the thread each page was fetched on.
    struct Threads(Mutex<Vec<String>>);

    impl DocumentBackend for Threads {
        fn find(&self, req: FindRequest) -> BoxFuture<'static, Result<DocumentQueryResult, String>> {
            let name = std::thread::current().name().unwrap_or("").to_string();
            let _ = req;
            self.0.lock().unwrap().push(name);
            Box::pin(async move {
                Ok(DocumentQueryResult {
                    documents: vec![json!({ "_id": 1 })],
                    raw_documents: None,
                    extended_documents: None,
                    total: 1,
                    total_is_exact: true,
                    next_cursor: None,
                })
            })
        }

        fn count(
            &self,
            _: String,
            _: String,
            _: String,
            _: Option<String>,
            _: String,
        ) -> BoxFuture<'static, Result<u64, String>> {
            Box::pin(async { Ok(0) })
        }

        fn cancel(&self, _: String) -> BoxFuture<'static, bool> {
            Box::pin(async { true })
        }
    }

    /// The loop runs where the grid spawns it: on `services::runtime()`, never on the calling thread.
    #[test]
    fn export_streams_pages_without_holding_the_ui() {
        let threads = Arc::new(Threads(Mutex::default()));
        let backend: Arc<dyn DocumentBackend> = threads.clone();
        let export =
            Arc::new(MongoFullExport::new(backend, "c1".into(), "app".into(), "users".into(), Default::default()));
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("out.csv");
        let (tx, mut rx) = mpsc::unbounded();
        let (run, path) = (base_run("grid.exportCsv"), file.to_string_lossy().into_owned());
        let handle = services::runtime().expect("runtime").spawn(run_full_result(
            run,
            ExportOptions::default(),
            path,
            export,
            "e1".into(),
            "users".into(),
            tx,
        ));
        services::runtime().expect("runtime").block_on(handle).unwrap();
        let names = threads.0.lock().unwrap().clone();
        assert!(!names.is_empty() && names.iter().all(|name| name == "dbx-core"), "{names:?}");
        let mut statuses = Vec::new();
        while let Ok(event) = rx.try_recv() {
            statuses.push(format!("{:?}", event.status));
        }
        assert_eq!(statuses.last().map(String::as_str), Some("Done"), "{statuses:?}");
        assert!(std::fs::read_to_string(&file).unwrap().contains('1'));
    }

    #[gpui_kit::test]
    fn existing_grids_have_no_full_result_source(cx: &mut TestAppContext) {
        assert!(ExportSetup::default().full_result.is_none());
        let (grid, mut cx) = plain_grid(cx, paged(3));
        cx.update(|_, app| {
            for key in ["grid.exportCsv", "grid.exportJson", "grid.exportCurrentPageCsv"] {
                let item = ExportItem::from_menu_key(key).expect("item");
                let run = grid.read(app).export_run(item, app).expect("run");
                assert_ne!(run.path, ExportPath::FullResult, "{key}");
                assert!(run.setup.as_ref().is_none_or(|setup| setup.full_result.is_none()));
            }
        });
    }

    #[gpui_kit::test]
    fn the_browser_grid_exports_the_whole_collection_only_for_scope_all(cx: &mut TestAppContext) {
        let (mut m, _fake, _writer) = mount_editable(cx, 3);
        let grid = m.grid();
        m.cx.update(|_, cx| {
            let path = |key: &str| {
                let item = ExportItem::from_menu_key(key).expect("item");
                grid.read(cx).export_run(item, cx).map(|run| run.path)
            };
            assert_eq!(path("grid.exportCsv"), Some(ExportPath::FullResult));
            assert_eq!(path("grid.exportXlsx"), Some(ExportPath::FullResult));
            assert_eq!(path("grid.exportJson"), Some(ExportPath::FullResult));
            assert_eq!(path("grid.exportCurrentPageCsv"), Some(ExportPath::LocalRows));
        });
    }

    #[test]
    fn export_inputs_debug_prints_lengths_only() {
        let inputs = ExportInputs { filter: "SECRET".into(), sort: "SORT".into(), columns: vec!["col".into()] };
        let text = format!("{inputs:?}");
        assert!(!text.contains("SECRET") && !text.contains("SORT") && !text.contains("col\""), "{text}");
    }
}

// ------------------------------------------------------------------ review B fixes (browser, load path)

mod review_b {
    use super::*;
    use dbx_gpui::document::browser::DocumentBrowserEvent;
    use dbx_gpui::document::state_rules::LoadSignature;
    use dbx_gpui::document::totals::CountRequestKey;

    /// I1 (`DB:1520-1521, :1536`): a filter that does not parse still cancels the run in flight and bumps the
    /// generation, so the late answer cannot land under the new text.
    #[gpui_kit::test]
    fn filter_parse_error_while_a_load_runs_drops_its_answer(cx: &mut TestAppContext) {
        let (mut m, fake) = mount_fake(cx);
        let gate = fake.gate_find();
        m.start();
        find_waits(&fake, &mut m, 1);
        let first = fake.state(|s| s.finds[0].execution_id.clone().unwrap());
        m.update(|browser, cx| browser.apply_query_inputs("{ not json".into(), String::new(), cx).detach());
        gate.notify_one();
        let waiting = fake.clone();
        m.wait(move |_| waiting.state(|s| s.finished_finds >= 1));
        m.settle();
        m.read(|browser, _| {
            assert!(browser.error().is_some(), "the parse error stays");
            assert_eq!(browser.documents_revision(), 0, "the old page did not land");
            assert!(!browser.is_loading());
            assert!(browser.activation_needs_load());
        });
        assert!(fake.state(|s| s.cancels.contains(&first)), "the run in flight was cancelled");
        assert_eq!(fake.state(|s| s.finds.len()), 1, "and nothing else was sent");
    }

    /// I3 (a failed first load): the error and Retry show with no grid, and Retry loads page 0 again
    /// (`onMounted`, `DB:2269-2290`).
    #[gpui_kit::test]
    fn failed_first_load_offers_retry_and_retry_loads(cx: &mut TestAppContext) {
        let (mut m, fake) = mount_fake(cx);
        fake.state(|s| s.find_error = Some("connection refused".into()));
        m.start();
        m.wait(|m| m.read(|browser, _| browser.error().is_some() && !browser.is_loading()));
        assert!(m.has("document-browser-error") && m.has("document-browser-retry"));
        assert!(!m.has("data-grid"));
        fake.state(|s| s.find_error = None);
        m.click("document-browser-retry");
        m.loaded(1);
        assert!(m.has("data-grid") && !m.has("document-browser-error"));
        assert_eq!(fake.state(|s| s.finds.len()), 2);
    }

    /// I3 (a stopped first load): the body offers Refresh and it loads.
    #[gpui_kit::test]
    fn stopped_first_load_offers_refresh_and_it_loads(cx: &mut TestAppContext) {
        let (mut m, fake) = mount_fake(cx);
        let _gate = fake.gate_find();
        m.start();
        find_waits(&fake, &mut m, 1);
        m.update(|browser, cx| browser.cancel_load(cx));
        m.wait(|m| m.read(|browser, _| !browser.is_loading()));
        assert!(m.has("document-browser-retry") && !m.has("document-browser-error"));
        m.click("document-browser-retry");
        m.loaded(1);
        assert!(m.has("data-grid"));
    }

    /// I3 (a failed connect): the browser never started, so Retry asks the workspace to connect again.
    #[gpui_kit::test]
    fn retry_before_the_browser_started_asks_the_workspace(cx: &mut TestAppContext) {
        let (mut m, fake) = mount_fake(cx);
        m.update(|browser, cx| browser.show_error("The connection did not open", cx));
        assert!(m.has("document-browser-retry"));
        let seen = Rc::new(RefCell::new(0usize));
        let out = seen.clone();
        let browser = m.browser.clone();
        let _subscription = m.cx.update(|_, cx| {
            cx.subscribe(&browser, move |_, event: &DocumentBrowserEvent, _| {
                if matches!(event, DocumentBrowserEvent::RetryRequested) {
                    *out.borrow_mut() += 1;
                }
            })
        });
        m.click("document-browser-retry");
        assert_eq!(*seen.borrow(), 1);
        assert!(fake.state(|s| s.finds.is_empty()), "the browser sends nothing before the workspace connects it");
    }

    /// I4: a failed refresh keeps the grid and shows the banner; a good refresh clears it.
    #[gpui_kit::test]
    fn load_error_keeps_the_grid_and_shows_a_banner(cx: &mut TestAppContext) {
        let (mut m, fake) = mount_fake(cx);
        m.start();
        m.loaded(1);
        assert!(m.has("data-grid"));
        fake.state(|s| s.find_error = Some("connection refused".into()));
        m.update(|browser, cx| browser.refresh(cx).detach());
        m.wait(|m| m.read(|browser, _| browser.error().is_some() && !browser.is_loading()));
        assert!(m.has("data-grid"), "the grid stays");
        assert!(m.has("document-browser-error"), "the banner");
        assert!(!m.has("document-browser-retry"), "the grid's own Refresh is the control");
        fake.state(|s| s.find_error = None);
        m.update(|browser, cx| browser.refresh(cx).detach());
        m.loaded(2);
        assert!(m.has("data-grid") && !m.has("document-browser-error"));
    }

    /// I5: the footer's exact count belongs to the query it counted. A filter whose total is exact bounds the
    /// pager by that total; a sort (an estimated total) drops the old count altogether.
    #[gpui_kit::test]
    fn exact_count_then_filter_bounds_the_pager_by_the_new_total(cx: &mut TestAppContext) {
        let (mut m, fake) = mount_fake(cx);
        fake.state(|s| s.count_result = Ok(5000));
        m.start();
        m.loaded(1);
        let slot = m.count();
        m.wait(|_| slot.borrow().is_some());
        assert_eq!(slot.borrow().clone(), Some(Ok(Some(5000))));
        let grid = m.grid();
        let pager = |m: &mut Mounted| m.cx.update(|_, cx| grid.read(cx).pagination_total(cx));
        assert_eq!(pager(&mut m), Some(5000));
        m.update(|browser, cx| browser.apply_query_inputs(r#"{"a":1}"#.into(), String::new(), cx).detach());
        m.loaded(2);
        assert_eq!(pager(&mut m), Some(7), "the filtered total, not the 5,000 counted before");
        assert_eq!(m.cx.update(|_, cx| grid.read(cx).manual_total()), None, "the old exact count is gone");
        // A new sort with an estimated total: nothing bounds the pager, and no stale count does either.
        let slot = m.count();
        m.update(|browser, cx| browser.apply_query_inputs(String::new(), String::new(), cx).detach());
        m.loaded(3);
        let _ = slot;
        m.update(|browser, cx| browser.sort_by_column("name", Some(SortDir::Asc), cx).detach());
        m.loaded(4);
        assert_eq!(pager(&mut m), None);
        assert_eq!(m.cx.update(|_, cx| grid.read(cx).manual_total()), None);
    }

    #[test]
    fn default_footer_props_have_no_pagination_total() {
        assert_eq!(FooterProps::default().pagination_total, None);
    }

    /// I6: the document types print ids and counts only.
    #[test]
    fn document_types_debug_prints_ids_and_lengths_only() {
        let target = DocumentTarget {
            connection_id: "c1".into(),
            database: "secret_db".into(),
            collection: "secret_coll".into(),
            kind: CollectionKind::Collection,
        };
        let signature = LoadSignature {
            connection_id: "c1".into(),
            database: "secret_db".into(),
            collection: "secret_coll".into(),
            filter: Some(r#"{"ssn":"s3cr3t"}"#.into()),
            sort: Some(r#"{"s3cr3t":1}"#.into()),
            page: 2,
            page_size: 50,
        };
        let key = CountRequestKey {
            connection_id: "c1".into(),
            database: "secret_db".into(),
            collection: "secret_coll".into(),
            filter: Some(r#"{"ssn":"s3cr3t"}"#.into()),
            generation: 4,
        };
        let rows = commit_loaded_documents(&[json!({ "_id": 1, "secret_field": "s3cr3t" })], &[]);
        for text in [format!("{target:?}"), format!("{signature:?}"), format!("{key:?}"), format!("{rows:?}")] {
            for secret in ["secret_db", "secret_coll", "s3cr3t", "secret_field"] {
                assert!(!text.contains(secret), "{secret} leaked: {text}");
            }
            assert!(!text.is_empty());
        }
        assert!(format!("{target:?}").contains("c1") && format!("{key:?}").contains('4'));
    }

    /// M2: the Stop button reads "Stopping" until the cancel returns, and a Refresh clicked meanwhile keeps its
    /// own loading when the old cancel returns.
    #[gpui_kit::test]
    fn a_new_load_during_stopping_keeps_its_loading(cx: &mut TestAppContext) {
        let (mut m, fake) = mount_fake(cx);
        let _first = fake.gate_find();
        let stop_gate = fake.gate_cancel();
        m.start();
        find_waits(&fake, &mut m, 1);
        m.update(|browser, cx| browser.cancel_load(cx));
        let second = fake.gate_find();
        m.update(|browser, cx| browser.refresh(cx).detach());
        find_waits(&fake, &mut m, 2);
        stop_gate.notify_one();
        m.settle();
        assert!(m.read(|browser, _| browser.is_loading()), "the second load is still running");
        second.notify_one();
        m.loaded(1);
    }

    /// M3: the find and its mapping run in the runtime task `load_page` is spawned as, not on the caller.
    #[test]
    fn load_page_maps_on_the_runtime() {
        let fake = Fake::new();
        let backend: Arc<dyn DocumentBackend> = fake.clone();
        let req = FindRequest {
            connection_id: "c1".into(),
            database: "app".into(),
            collection: "users".into(),
            skip: 0,
            limit: 5,
            filter: None,
            projection: None,
            sort: None,
            collation: None,
            cursor: None,
            cursor_pagination: false,
            execution_id: None,
        };
        let runtime = services::runtime().expect("runtime");
        let page = runtime.block_on(runtime.spawn(load_page(backend, req, Vec::new()))).expect("joined").expect("page");
        assert_eq!(page.rows.rows.len(), 5, "mapped inside the task");
        let (on_runtime, thread) = fake.state(|s| s.find_threads[0]);
        assert!(on_runtime, "a tokio runtime was current inside the find");
        assert_ne!(thread, std::thread::current().id(), "and it was not the calling thread");
    }

    /// M4: typing a filter that is not applied does not stop the count of the page on screen.
    #[gpui_kit::test]
    fn count_runs_for_the_loaded_query_while_new_text_is_typed(cx: &mut TestAppContext) {
        let (mut m, fake) = mount_fake(cx);
        m.start();
        m.loaded(1);
        m.update(|browser, cx| browser.set_inputs(r#"{"typed":1}"#.into(), String::new(), cx));
        let slot = m.count();
        m.wait(|_| slot.borrow().is_some());
        assert_eq!(slot.borrow().clone(), Some(Ok(Some(42))));
        assert_eq!(fake.state(|s| s.counts[0].0.clone()), None, "the count asked about the loaded query");
        // A count in flight survives further typing.
        let gate = fake.gate_count();
        let slot = m.count();
        let waiting = fake.clone();
        m.wait(move |_| waiting.state(|s| s.counts.len() >= 2));
        m.update(|browser, cx| browser.set_inputs(r#"{"typed":2}"#.into(), String::new(), cx));
        gate.notify_one();
        m.wait(|_| slot.borrow().is_some());
        assert_eq!(slot.borrow().clone(), Some(Ok(Some(42))));
    }

    /// M6: a load whose task is dropped still reaches the backend, so its execution id exists and Stop works.
    #[gpui_kit::test]
    fn dropping_the_load_task_still_sends_the_find_and_stop_works(cx: &mut TestAppContext) {
        let (mut m, fake) = mount_fake(cx);
        let _gate = fake.gate_find();
        m.update(|browser, cx| drop(browser.load(0, LoadIntent::Open, cx)));
        find_waits(&fake, &mut m, 1);
        let id = fake.state(|s| s.finds[0].execution_id.clone().unwrap());
        m.update(|browser, cx| browser.cancel_load(cx));
        let waiting = fake.clone();
        m.wait(move |_| waiting.state(|s| !s.cancels.is_empty()));
        assert_eq!(fake.state(|s| s.cancels.clone()), vec![id]);
    }

    /// M7: the toggles and the wrench have titles (`DB:2353-2357`, `:2402`).
    #[gpui_kit::test]
    fn header_toggles_and_the_wrench_have_titles(cx: &mut TestAppContext) {
        let (mut m, _fake) = mount_fake(cx);
        m.apply(page(2));
        m.cx.update(|window, _| window.activate_window());
        for selector in
            ["document-browser-toggle-document", "document-browser-toggle-table", "document-browser-view-options"]
        {
            m.cx.simulate_mouse_move(gpui_kit::point(px(640.), px(690.)), None, gpui_kit::Modifiers::none());
            m.settle();
            let target = m.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
            m.cx.simulate_mouse_move(target, None, gpui_kit::Modifiers::none());
            m.cx.executor().advance_clock(Duration::from_secs(2));
            m.settle();
            assert!(m.has(dbx_gpui::workspace::TOOLTIP_SELECTOR), "{selector} has a title");
        }
    }
}
