//! Tests of the editor toolbar (P2.4 Task 5). The fixture replay of `toolbarTier` is
//! `tests/query_parity.rs` (`toolbar_tier_matches_vue`).

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui_kit::{px, size, Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::{json, Value};

use super::*;
use crate::i18n::{I18n, Locale};
use crate::query::query_surface::tests::wait_until;
use crate::workspace::TOOLTIP_SELECTOR;

const CRATE: &str = env!("CARGO_MANIFEST_DIR");

// ---------------------------------------------------------------------------------------------
// Pure
// ---------------------------------------------------------------------------------------------

#[test]
fn tier_steps_up_one_at_a_time_and_back_down_by_recorded_widths() {
    let none = [None; 4];
    // Overflow: one tier up per measurement, never past the last.
    assert_eq!(toolbar_tier(0, 700., 900., 0., &none), 1);
    assert_eq!(toolbar_tier(3, 100., 900., 0., &none), 3);
    // Unmeasured keeps the tier.
    assert_eq!(toolbar_tier(2, f32::NAN, 900., 0., &none), 2);
    assert_eq!(toolbar_tier(2, 0., 900., 0., &none), 2);
    // A recorded width gives the fullest fitting tier back, with 48 px of slack.
    let widths = [Some(1300.), Some(1000.), Some(800.), None];
    assert_eq!(toolbar_tier(3, 1400., 1400., 700., &widths), 0);
    assert_eq!(toolbar_tier(3, 1100., 1100., 700., &widths), 1);
    assert_eq!(toolbar_tier(3, 847., 847., 700., &widths), 3);
    assert_eq!(toolbar_tier(3, 848., 848., 700., &widths), 2);
}

#[test]
fn shake_offset_follows_the_keyframes() {
    assert_eq!(shake_offset(0.), 0.);
    assert_eq!(shake_offset(0.12), -3.);
    assert_eq!(shake_offset(0.24), 3.);
    assert_eq!(shake_offset(0.36), -3.);
    assert_eq!(shake_offset(0.48), 3.);
    assert_eq!(shake_offset(0.60), -3.);
    assert_eq!(shake_offset(0.72), 3.);
    assert_eq!(shake_offset(1.), 0.);
    assert_eq!(SHAKE_DURATION, Duration::from_millis(420));
    assert!((0..=100).all(|step| shake_offset(step as f32 / 100.).abs() <= 3.));
}

#[test]
fn css_colours_parse_like_hex_to_rgba() {
    assert_eq!(parse_css_color("#336699"), Some([0x33, 0x66, 0x99]));
    assert_eq!(parse_css_color(" #369 "), Some([0x33, 0x66, 0x99]));
    assert_eq!(parse_css_color("rgb(1, 2, 3)"), Some([1, 2, 3]));
    assert_eq!(parse_css_color("rgba(1,2,3,0.5)"), Some([1, 2, 3]));
    assert_eq!(parse_css_color("red"), None);
    assert_eq!(parse_css_color("#12"), None);
    assert_eq!(parse_css_color(""), None);
}

#[test]
fn execute_shortcut_is_displayed_like_vue() {
    assert_eq!(shortcut_display("Mod+Enter", true), "\u{2318} \u{21b5}");
    assert_eq!(shortcut_display("Mod+Enter", false), "Ctrl + \u{21b5}");
    assert_eq!(shortcut_display("", true), "\u{2014}");
}

#[test]
fn database_labels_follow_format_database_label() {
    assert_eq!(format_database_label(Some("redis"), "3", "Default", "None"), "db3");
    assert_eq!(format_database_label(Some("postgres"), "", "Default", "None"), "Default");
    assert_eq!(format_database_label(Some("mysql"), "", "Default", "None"), "None");
    assert_eq!(format_database_label(Some("mysql"), "app", "Default", "None"), "app");
    assert_eq!(format_database_label(None, "", "Default", "None"), "None");
}

#[test]
fn default_database_follows_is_default_database() {
    let config = |value: Value| -> ConnectionConfig {
        let mut base = json!({ "id": "c", "name": "C", "db_type": "mysql", "host": "h", "port": 1, "username": "u", "password": "" });
        base.as_object_mut().unwrap().extend(value.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    };
    assert!(is_default_database(Some(&config(json!({ "database": "app" }))), "app"));
    assert!(!is_default_database(Some(&config(json!({ "database": "app" }))), "other"));
    assert!(!is_default_database(Some(&config(json!({}))), ""));
    assert!(is_default_database(Some(&config(json!({ "db_type": "cloudflare-d1" }))), "main"));
    assert!(is_default_database(Some(&config(json!({ "db_type": "sqlite", "host": "/tmp/a.db" }))), "main"));
    assert!(!is_default_database(None, "app"));
}

#[test]
fn dml_heuristic_matches_the_two_vue_regexes() {
    assert!(looks_like_dml("  update t set a = 1"));
    assert!(looks_like_dml("select 1; delete from t"));
    assert!(looks_like_dml("INSERT INTO t VALUES (1)"));
    assert!(!looks_like_dml("select * from updates"));
    assert!(!looks_like_dml(""));
}

#[test]
fn tailwind_names_resolve() {
    let names = [
        "emerald-200",
        "emerald-300",
        "emerald-500",
        "emerald-600",
        "emerald-700",
        "emerald-800",
        "red-200",
        "red-300",
        "red-500",
        "red-600",
        "red-700",
        "red-800",
        "sky-200",
        "sky-300",
        "sky-500",
        "sky-600",
        "sky-700",
        "violet-200",
        "violet-300",
        "violet-500",
        "violet-600",
        "violet-700",
        "amber-200",
        "amber-300",
        "amber-500",
        "amber-600",
        "amber-700",
        "amber-800",
        "blue-200",
        "blue-300",
        "blue-500",
        "blue-600",
        "blue-700",
        "cyan-200",
        "cyan-300",
        "cyan-500",
        "cyan-600",
        "cyan-700",
        "teal-200",
        "teal-300",
        "teal-500",
        "teal-600",
        "teal-700",
        "orange-100",
        "orange-200",
        "orange-300",
        "orange-500",
        "orange-600",
        "orange-700",
        "orange-900",
        "green-100",
        "green-200",
        "green-300",
        "green-500",
        "green-600",
        "green-700",
        "green-900",
    ];
    let missing: Vec<&str> = names.into_iter().filter(|name| crate::sidebar::tables::palette(name).is_none()).collect();
    assert!(missing.is_empty(), "palette lacks {missing:?}");
}

fn state() -> ToolbarState {
    ToolbarState { sql_empty: false, can_save: true, text_blank: false, ..ToolbarState::default() }
}

fn ids(controls: &[Control]) -> Vec<&'static str> {
    controls.iter().map(|control| control.selector()).collect()
}

#[test]
fn left_group_order_at_tier_zero_follows_vue() {
    let mut dml = state();
    dml.previewable_dml = true;
    assert_eq!(
        ids(&left_controls(Some("postgres"), 0, &dml)),
        [
            "toolbar-run",
            "toolbar-preview",
            "toolbar-explain",
            "toolbar-autotrace",
            "toolbar-format",
            "toolbar-compress",
            "toolbar-keyword-case",
            "toolbar-diagnostics",
            "toolbar-insert-hints",
            "toolbar-save",
            "toolbar-open-sql",
            "toolbar-import-archive",
            "toolbar-expaste",
            "toolbar-multi-db",
            "toolbar-tx",
        ]
    );
}

#[test]
fn controls_follow_the_database_type() {
    let s = state();
    // Vue shows the A toggle (`tier < 3`) and the paste button (`tier < 1`) for every type.
    let redis = left_controls(Some("redis"), 0, &s);
    assert!(redis.contains(&Control::RedisShield));
    assert!(!redis.contains(&Control::Explain));
    assert!(!redis.contains(&Control::Diagnostics));
    assert!(!redis.contains(&Control::Format));
    assert!(!redis.contains(&Control::InsertHints));
    assert!(redis.contains(&Control::Autotrace));
    // Only postgres, mysql, oracle and jdbc have the transaction group (`TRANSACTION_SUPPORTED_TYPES`).
    for (db_type, tx) in
        [("postgres", true), ("mysql", true), ("sqlite", false), ("sqlserver", false), ("redis", false)]
    {
        assert_eq!(left_controls(Some(db_type), 0, &s).contains(&Control::Tx), tx, "{db_type}");
    }
    for db_type in ["sqlite", "mysql", "sqlserver", "postgres"] {
        assert!(!left_controls(Some(db_type), 0, &s).contains(&Control::RedisShield), "{db_type}");
        assert!(left_controls(Some(db_type), 0, &s).contains(&Control::Explain), "{db_type}");
    }
    assert!(supports_explain_analyze(Some("postgres")) && supports_explain_analyze(Some("sqlserver")));
    assert!(!supports_explain_analyze(Some("mysql")));
    // The database select: hidden for the single-database types.
    assert!(hides_database_select(Some("oracle")));
    assert!(hides_database_select(Some("elasticsearch")));
    assert!(!hides_database_select(Some("sqlite")), "sqlite is not a single-database type in Vue");
    assert!(!hides_database_select(Some("mysql")) && !hides_database_select(None));
}

#[test]
fn tiers_move_controls_into_the_menu() {
    let mut dml = state();
    dml.previewable_dml = true;
    let one = left_controls(Some("postgres"), 1, &dml);
    assert!(one.contains(&Control::More) && one.contains(&Control::Format) && one.contains(&Control::Explain));
    for gone in [
        Control::Preview,
        Control::Compress,
        Control::KeywordCase,
        Control::Diagnostics,
        Control::InsertHints,
        Control::OpenSql,
        Control::ImportArchive,
        Control::ExPaste,
        Control::MultiDb,
    ] {
        assert!(!one.contains(&gone), "{gone:?} leaves the row at tier 1");
    }
    let two = left_controls(Some("postgres"), 2, &dml);
    assert!(!two.contains(&Control::Format) && two.contains(&Control::Autotrace));
    let three = left_controls(Some("postgres"), 3, &dml);
    assert!(
        !three.contains(&Control::Autotrace) && three.contains(&Control::Explain) && three.contains(&Control::Save)
    );
    assert!(three.contains(&Control::Run) && three.contains(&Control::More) && three.contains(&Control::Tx));
}

#[test]
fn more_menu_order_follows_vue() {
    let mut dml = state();
    dml.previewable_dml = true;
    let label = |key: &str| SharedString::from(key.to_string());
    let ctx = |tier: u8, state: &'static ToolbarState| MoreContext {
        db_type: Some("postgres"),
        tier,
        state,
        has_connection: true,
        database: "app",
        catalog: false,
        default_database: false,
        keyword_lower: false,
        diagnostics_enabled: false,
        hints_enabled: true,
        autotrace_on: false,
    };
    let dml: &'static ToolbarState = Box::leak(Box::new(dml));
    let entry_ids = |tier| more_entries(&ctx(tier, dml), &label).iter().map(|entry| entry.id).collect::<Vec<_>>();
    // `ET:577-632`.
    let base = [
        "compress",
        "keyword-case",
        "diagnostics",
        "open-sql",
        "import-archive",
        "expaste",
        "multi-db",
        "preview",
        "insert-hints",
    ];
    assert_eq!(entry_ids(1), base);
    assert_eq!(entry_ids(2), [&base[..], &["format", "clear-database", "default-database"]].concat());
    assert_eq!(entry_ids(3), [&base[..], &["format", "clear-database", "default-database", "autotrace"]].concat());
    // Same enabled state as the buttons: later plans disabled, Clear / Set default, Open SQL, Preview
    // Changes and the formatter entries work, and the diagnostics checkbox (P2.8 Task 7c).
    let entries = more_entries(&ctx(3, dml), &label);
    for entry in &entries {
        let works = matches!(
            entry.id,
            "clear-database"
                | "default-database"
                | "open-sql"
                | "expaste"
                | "compress"
                | "keyword-case"
                | "format"
                | "diagnostics"
                | "preview"
                | "insert-hints"
                | "autotrace"
        );
        assert_eq!(!entry.disabled, works, "{}", entry.id);
        assert_eq!(entry.action.is_some(), works, "{}", entry.id);
    }
    // Clear database needs a database; Set default needs one and no catalog; the keyword case label flips.
    let no_db = MoreContext { database: "", ..ctx(3, dml) };
    assert!(!more_entries(&no_db, &label)
        .iter()
        .any(|entry| entry.id == "clear-database" || entry.id == "default-database"));
    let catalog = MoreContext { catalog: true, ..ctx(3, dml) };
    assert!(!more_entries(&catalog, &label).iter().any(|entry| entry.id == "default-database"));
    let lower = MoreContext { keyword_lower: true, ..ctx(1, dml) };
    assert_eq!(more_entries(&lower, &label)[1].label.as_ref(), "toolbar.keywordCaseUpper");
    assert_eq!(more_entries(&ctx(1, dml), &label)[1].label.as_ref(), "toolbar.keywordCaseLower");
    // The default entry flips when the database already is the default.
    let is_default = MoreContext { default_database: true, ..ctx(2, dml) };
    let default = more_entries(&is_default, &label).into_iter().find(|entry| entry.id == "default-database").unwrap();
    assert_eq!(default.action, Some(MoreAction::ClearDefaultDatabase));
    assert_eq!(default.label.as_ref(), "editor.defaultDatabase");
    // Redis has no diagnostics or INSERT hints entry; a non-DML statement has no preview entry.
    let redis = MoreContext { db_type: Some("redis"), ..ctx(1, Box::leak(Box::new(state()))) };
    let redis_ids: Vec<_> = more_entries(&redis, &label).iter().map(|entry| entry.id).collect();
    assert!(
        !redis_ids.contains(&"diagnostics") && !redis_ids.contains(&"insert-hints") && !redis_ids.contains(&"preview")
    );
}

#[test]
fn run_button_states() {
    let theme = DbxTheme::light();
    let mut s = state();
    assert!(control_enabled(Control::Run, &s));
    assert_eq!(run_look(&s, false), RunLook::Idle);
    let idle = run_colors(RunLook::Idle, &theme);
    assert_eq!(idle.fg, tailwind("emerald-700"));
    assert_eq!(idle.bg, Some(with_opacity(tailwind("emerald-500"), 0.1)));
    assert_eq!(idle.hover_bg, Some(with_opacity(tailwind("emerald-500"), 0.2)));
    assert_eq!(idle.hover_fg, Some(tailwind("emerald-800")));
    let dark = run_colors(RunLook::Idle, &DbxTheme::dark());
    assert_eq!(dark.fg, tailwind("emerald-300"));
    assert_eq!(dark.hover_fg, Some(tailwind("emerald-200")));

    // Executing: the destructive variant with the filled Square; Stop stays enabled.
    s.executing = true;
    s.sql_empty = true;
    assert_eq!(run_look(&s, false), RunLook::Executing);
    assert!(control_enabled(Control::Run, &s), "Stop works with an empty editor");
    let stop = run_colors(RunLook::Executing, &theme);
    assert_eq!(stop.fg, theme.destructive);
    assert_eq!(stop.bg, Some(with_opacity(theme.destructive, 0.1)));
    // Cancelling: the spinner, disabled.
    s.cancelling = true;
    assert_eq!(run_look(&s, false), RunLook::Cancelling);
    assert!(!control_enabled(Control::Run, &s));
    // Idle with no SQL, and a connection whose family cannot run (R7), are disabled.
    let empty = ToolbarState::default();
    assert!(!control_enabled(Control::Run, &empty));
    let unsupported = ToolbarState { run_supported: false, ..state() };
    assert!(!control_enabled(Control::Run, &unsupported));
}

#[test]
fn run_button_red_on_production_connection() {
    let theme = DbxTheme::light();
    assert_eq!(run_look(&state(), true), RunLook::Production);
    let red = run_colors(RunLook::Production, &theme);
    assert_eq!(red.fg, tailwind("red-700"));
    assert_eq!(red.bg, Some(with_opacity(tailwind("red-500"), 0.1)));
    assert_eq!(red.hover_bg, Some(with_opacity(tailwind("red-500"), 0.2)));
    assert_eq!(red.hover_fg, Some(tailwind("red-800")));
    let dark = run_colors(RunLook::Production, &DbxTheme::dark());
    assert_eq!((dark.fg, dark.hover_fg), (tailwind("red-300"), Some(tailwind("red-200"))));
    // Executing wins over production.
    let executing = ToolbarState { executing: true, ..state() };
    assert_eq!(run_look(&executing, true), RunLook::Executing);
}

#[test]
fn connection_colour_tints_toolbar() {
    let (background, line) = connection_tint(Some("#336699")).expect("tint");
    assert_eq!((background.a, line.a), (0.1, 0.18));
    assert_eq!(
        (background.r, background.g, background.b),
        (0x33 as f32 / 255., 0x66 as f32 / 255., 0x99 as f32 / 255.)
    );
    assert_eq!((line.r, line.g, line.b), (background.r, background.g, background.b));
    assert!(connection_tint(None).is_none() && connection_tint(Some("nope")).is_none());
}

#[test]
fn later_controls_are_listed_in_parity_gaps() {
    let gaps = std::fs::read_to_string(format!("{CRATE}/../../docs/gpui/parity-gaps.md")).unwrap();
    let mut missing = Vec::new();
    for control in Control::ALL {
        let Some(phase) = control.phase() else { continue };
        // One row per control: its element id and the plan that builds it.
        let row = gaps.lines().find(|line| line.contains(&format!("`{}`", control.selector())));
        match row {
            Some(row) if row.contains(phase) => {}
            _ => missing.push(control.selector()),
        }
        assert!(!control_enabled(control, &state()), "{control:?} waits for {phase}");
    }
    assert!(missing.is_empty(), "parity-gaps.md lacks a row naming the plan for {missing:?}");
}

// ---------------------------------------------------------------------------------------------
// Rendered
// ---------------------------------------------------------------------------------------------

struct Fake {
    databases: Vec<String>,
    schemas: Vec<String>,
    calls: Mutex<Vec<String>>,
    /// The `connect` flag of every schema load, in order.
    schema_connects: Mutex<Vec<bool>>,
    /// What a schema load answers instead of `schemas` (an error text).
    schema_error: Mutex<Option<String>>,
}

impl Fake {
    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn schema_calls(&self) -> usize {
        self.calls().iter().filter(|call| call.starts_with("schemas:")).count()
    }

    fn schema_connects(&self) -> Vec<bool> {
        self.schema_connects.lock().unwrap().clone()
    }

    fn fail_schemas(&self, error: Option<&str>) {
        *self.schema_error.lock().unwrap() = error.map(str::to_string);
    }
}

impl ToolbarBackend for Fake {
    fn database_options(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<Vec<String>, String>> {
        self.calls.lock().unwrap().push(format!("databases:{}", config.id));
        let result = Ok(self.databases.clone());
        Box::pin(async move { result })
    }

    fn schema_options(
        &self,
        config: ConnectionConfig,
        database: String,
        connect: bool,
    ) -> BoxFuture<'static, Result<Vec<String>, String>> {
        self.calls.lock().unwrap().push(format!("schemas:{}:{database}", config.id));
        self.schema_connects.lock().unwrap().push(connect);
        let result = match self.schema_error.lock().unwrap().clone() {
            Some(error) => Err(error),
            None => Ok(self.schemas.clone()),
        };
        Box::pin(async move { result })
    }
}

struct Rig {
    toolbar: Entity<EditorToolbar>,
    cx: VisualTestContext,
    fake: Arc<Fake>,
    events: Rc<RefCell<Vec<ToolbarEvent>>>,
}

fn config(db_type: &str, patch: Value) -> ConnectionConfig {
    let mut base = json!({ "id": "c1", "name": "Conn", "db_type": db_type, "host": "h", "port": 1, "username": "u", "password": "" });
    base.as_object_mut().unwrap().extend(patch.as_object().unwrap().clone());
    serde_json::from_value(base).expect("config")
}

fn rig(cx: &mut TestAppContext, config: ConnectionConfig, database: &str, width: f32) -> Rig {
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(I18n::new(Locale::En));
    });
    let fake = Arc::new(Fake {
        databases: vec!["app".into(), "other".into()],
        schemas: vec!["public".into(), "audit".into()],
        calls: Mutex::new(Vec::new()),
        schema_connects: Mutex::new(Vec::new()),
        schema_error: Mutex::new(None),
    });
    let backend: Arc<dyn ToolbarBackend> = fake.clone();
    let target =
        QueryTarget { connection_id: config.id.clone(), database: database.into(), schema: None, catalog: None };
    let slot: Rc<RefCell<Option<Entity<EditorToolbar>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let toolbar = cx.new(|cx| {
            let mut toolbar = EditorToolbar::new(backend, target, window, cx);
            toolbar.set_connection_list(std::slice::from_ref(&config), None, cx);
            toolbar.set_connection(Some(config), cx);
            toolbar.set_state(state(), cx);
            toolbar
        });
        *out.borrow_mut() = Some(toolbar.clone());
        gpui_kit::component::Root::new(toolbar, window, cx)
    });
    let toolbar = slot.borrow_mut().take().expect("toolbar");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    let events: Rc<RefCell<Vec<ToolbarEvent>>> = Rc::default();
    let sink = events.clone();
    cx.update(|_, cx| {
        let subscription = cx.subscribe(&toolbar, move |_, event: &ToolbarEvent, _| {
            sink.borrow_mut().push(event.clone());
        });
        std::mem::forget(subscription);
    });
    cx.simulate_resize(size(px(width), px(600.)));
    let mut rig = Rig { toolbar, cx, fake, events };
    rig.settle();
    rig
}

impl Rig {
    /// The tier measurement runs after each paint and repaints on a change: pump until it rests.
    fn settle(&mut self) {
        for _ in 0..12 {
            self.cx.run_until_parked();
        }
    }

    fn set_state(&mut self, state: ToolbarState) {
        self.cx.update(|_, cx| self.toolbar.update(cx, |toolbar, cx| toolbar.set_state(state, cx)));
        self.settle();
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
        self.settle();
    }

    fn tier(&mut self) -> u8 {
        self.cx.update(|_, cx| self.toolbar.read(cx).tier())
    }

    fn events(&self) -> Vec<ToolbarEvent> {
        self.events.borrow().clone()
    }

    /// Hovers `selector` long enough for a tooltip.
    fn tooltip_after_hover(&mut self, selector: &'static str) -> bool {
        self.cx.simulate_mouse_move(gpui_kit::point(px(700.), px(400.)), None, Modifiers::none());
        self.cx.run_until_parked();
        let target = self.bounds(selector);
        self.cx.simulate_mouse_move(target.center(), None, Modifiers::none());
        self.cx.executor().advance_clock(Duration::from_secs(2));
        self.cx.run_until_parked();
        self.has(TOOLTIP_SELECTOR)
    }
}

#[gpui_kit::test]
fn toolbar_order_and_sizes_postgres(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    assert_eq!(r.tier(), 0, "everything fits at 1,400 px");
    let root = r.bounds("editor-toolbar");
    assert_eq!(f32::from(root.size.height), 36., "h-9");
    let controls = r.cx.update(|_, cx| r.toolbar.read(cx).controls());
    assert_eq!(controls.first(), Some(&Control::Run));
    let mut previous: Option<gpui_kit::Bounds<gpui_kit::Pixels>> = None;
    for control in controls {
        let bounds = r.bounds(control.selector());
        let want_width = if control == Control::Tx { 32. } else { 24. };
        assert_eq!(
            (f32::from(bounds.size.width), f32::from(bounds.size.height)),
            (want_width, 24.),
            "{control:?} size"
        );
        if let Some(previous) = previous {
            assert!(bounds.origin.x >= previous.right(), "{control:?} follows the previous control");
            if control != Control::Tx {
                assert_eq!(f32::from(bounds.origin.x - previous.right()), 2., "{control:?}: the left group is gap-0.5");
            }
        } else {
            assert_eq!(f32::from(bounds.origin.x - root.origin.x), 12., "px-3");
        }
        assert!((f32::from(bounds.center().y) - f32::from(root.center().y)).abs() <= 1., "{control:?} is centred");
        previous = Some(bounds);
    }
    // The right side: connection, database (with its helpers) and schema, in that order.
    let (connection, database, clear, default, schema) = (
        r.bounds("toolbar-connection").origin.x,
        r.bounds("toolbar-database").origin.x,
        r.bounds("toolbar-clear-database"),
        r.bounds("toolbar-default-database"),
        r.bounds("toolbar-schema").origin.x,
    );
    assert!(
        connection < database
            && database < clear.origin.x
            && clear.origin.x < default.origin.x
            && default.origin.x < schema
    );
    assert_eq!((f32::from(clear.size.width), f32::from(clear.size.height)), (24., 24.));
    assert_eq!(f32::from(default.size.height), 24., "h-6");
}

#[gpui_kit::test]
fn toolbar_controls_per_type(cx: &mut TestAppContext) {
    // MySQL: no schema select (not schema-aware).
    let mut r = rig(cx, config("mysql", json!({})), "app", 1400.);
    assert!(r.has("toolbar-database") && !r.has("toolbar-schema") && r.has("toolbar-tx"));
    drop(r);
    // Redis: the shield, no Explain, no Format.
    let mut r = rig(cx, config("redis", json!({})), "0", 1400.);
    assert!(r.has("toolbar-redis-shield") && !r.has("toolbar-explain") && !r.has("toolbar-format"));
    assert!(!r.has("toolbar-tx"));
    drop(r);
    // SQLite: a database select (not a single-database type in Vue) and no Tx group.
    let mut r = rig(cx, config("sqlite", json!({})), "main", 1400.);
    assert!(r.has("toolbar-database") && !r.has("toolbar-tx"));
    drop(r);
    // Oracle: a single-database type has no database select.
    let mut r = rig(cx, config("oracle", json!({})), "", 1400.);
    assert!(!r.has("toolbar-database") && r.has("toolbar-tx"));
}

#[gpui_kit::test]
fn run_button_renders_each_state(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    assert!(r.has("toolbar-run-play") && !r.has("toolbar-run-stop") && !r.has("toolbar-run-spinner"));
    r.set_state(ToolbarState { executing: true, ..state() });
    assert!(r.has("toolbar-run-stop") && !r.has("toolbar-run-play"));
    r.set_state(ToolbarState { executing: true, cancelling: true, ..state() });
    assert!(r.has("toolbar-run-spinner") && !r.has("toolbar-run-stop"));
    // A click on the enabled Run emits Run, and on Stop emits Cancel.
    r.set_state(state());
    r.click("toolbar-run");
    r.set_state(ToolbarState { executing: true, ..state() });
    r.click("toolbar-run");
    assert_eq!(r.events(), vec![ToolbarEvent::Run, ToolbarEvent::Cancel]);
    // Disabled: no event.
    r.set_state(ToolbarState::default());
    r.click("toolbar-run");
    assert_eq!(r.events().len(), 2);
}

#[gpui_kit::test]
fn run_tooltip_names_the_shortcut_or_stop(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    let tip = r.cx.update(|_, cx| r.toolbar.read(cx).run_tooltip(cx));
    assert!(tip.starts_with("Execute selection/query (") && tip.ends_with(')'), "{tip}");
    r.set_state(ToolbarState { executing: true, ..state() });
    let stop = r.cx.update(|_, cx| r.toolbar.read(cx).run_tooltip(cx));
    assert_eq!(stop.as_ref(), I18n::new(Locale::En).lookup("toolbar.stopQuery").unwrap());
    assert!(r.tooltip_after_hover("toolbar-run"), "enabled Run shows its tooltip");
}

#[gpui_kit::test]
fn later_controls_render_disabled(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    r.set_state(ToolbarState { previewable_dml: true, ..state() });
    for control in Control::ALL {
        let Some(_) = control.phase() else { continue };
        if !r.has(control.selector()) {
            // Tier-gated controls are covered by the order tests.
            continue;
        }
        let bounds = r.bounds(control.selector());
        assert_eq!(f32::from(bounds.size.width), 24., "{control:?}");
        assert!(!control_enabled(control, &state()));
        // Vue's disabled buttons have `pointer-events: none`: no tooltip, no event.
        assert!(!r.tooltip_after_hover(control.selector()), "{control:?} is disabled and shows no tooltip");
        r.click(control.selector());
    }
    assert!(r.events().is_empty(), "disabled controls emit nothing: {:?}", r.events());
}

#[gpui_kit::test]
fn tier_collapses_into_more_menu(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({ "color": "#336699" })), "app", 700.);
    let tier = r.tier();
    assert!(tier >= 1, "tier is {tier} at 700 px");
    assert!(r.has("toolbar-more"), "the More button replaces the secondary actions");
    assert!(!r.has("toolbar-compress") && !r.has("toolbar-open-sql"));
    assert!(r.has("toolbar-run") && r.has("toolbar-explain") && r.has("toolbar-save"));
    r.click("toolbar-more");
    assert!(r.has("editor-toolbar-more-menu"));
    let want = r.cx.update(|_, cx| r.toolbar.read(cx).more_entry_ids(cx));
    assert_eq!(want.first(), Some(&"compress"));
    for id in &want {
        let selector: &'static str = Box::leak(format!("toolbar-more-item-{id}").into_boxed_str());
        assert!(r.has(selector), "{selector}");
    }
    let menu = r.bounds("editor-toolbar-more-menu");
    assert!(f32::from(menu.size.width) >= 224., "min-w-56");
    // A click outside closes it; widening gives the tier back.
    r.cx.simulate_click(gpui_kit::point(px(5.), px(300.)), Modifiers::none());
    r.settle();
    assert!(!r.has("editor-toolbar-more-menu"));
    r.cx.simulate_resize(size(px(1500.), px(600.)));
    r.settle();
    assert_eq!(r.tier(), 0, "a wide window restores the full row");
}

#[gpui_kit::test]
fn more_menu_runs_clear_and_default_database(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 480.);
    assert!(r.tier() >= 2, "tier {}", r.tier());
    r.click("toolbar-more");
    r.click("toolbar-more-item-clear-database");
    assert_eq!(r.events(), vec![ToolbarEvent::ChangeDatabase(String::new())]);
    assert!(!r.has("editor-toolbar-more-menu"), "choosing an item closes the menu");
    r.click("toolbar-more");
    r.click("toolbar-more-item-default-database");
    assert_eq!(r.events().last(), Some(&ToolbarEvent::SetDefaultDatabase));
    // A disabled item does nothing and keeps the menu open.
    r.click("toolbar-more");
    r.click("toolbar-more-item-multi-db");
    assert!(r.has("editor-toolbar-more-menu"));
    assert_eq!(r.events().len(), 2);
}

#[gpui_kit::test]
fn connection_colour_renders_bar_and_tint(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({ "color": "#336699" })), "app", 1400.);
    assert!(r.has("toolbar-connection-color"), "h-4 w-1 rounded-full bar");
    let bar = r.bounds("toolbar-connection-color");
    assert_eq!((f32::from(bar.size.width), f32::from(bar.size.height)), (4., 16.));
    let line = r.bounds("toolbar-tint-line");
    assert_eq!(f32::from(line.size.height), 1.);
    assert_eq!(f32::from(line.origin.y), f32::from(r.bounds("editor-toolbar").origin.y));
    let tint = r.cx.update(|_, cx| r.toolbar.read(cx).tint()).expect("tint");
    assert_eq!((tint.0.a, tint.1.a), (0.1, 0.18));
    drop(r);
    let mut plain = rig(cx, config("postgres", json!({})), "app", 1400.);
    assert!(!plain.has("toolbar-connection-color") && !plain.has("toolbar-tint-line"));
}

#[gpui_kit::test]
fn database_select_loads_on_open_and_changes_target(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    assert!(!r.fake.calls().iter().any(|call| call.starts_with("databases:")), "nothing loads before the select opens");
    r.click("toolbar-database");
    let fake = r.fake.clone();
    wait_until(&mut r.cx, |_| fake.calls().iter().any(|call| call == "databases:c1"));
    r.settle();
    assert!(r.has("toolbar-database-option-1"), "both databases are listed once loaded");
    r.click("toolbar-database-option-1");
    assert_eq!(r.events(), vec![ToolbarEvent::ChangeDatabase("other".into())]);
    // The owner moves the target; the select follows and the prompt (if any) ends.
    r.cx.update(|_, cx| {
        r.toolbar.update(cx, |toolbar, cx| {
            toolbar.set_target(
                QueryTarget { connection_id: "c1".into(), database: "other".into(), schema: None, catalog: None },
                cx,
            )
        })
    });
    r.settle();
    let value = r.cx.update(|_, cx| r.toolbar.read(cx).database_select().read(cx).value().to_string());
    assert_eq!(value, "other");
}

#[gpui_kit::test]
fn database_helpers_emit_events(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    r.click("toolbar-clear-database");
    r.click("toolbar-default-database");
    assert_eq!(r.events(), vec![ToolbarEvent::ChangeDatabase(String::new()), ToolbarEvent::SetDefaultDatabase]);
    drop(r);
    // The saved default database reads "Default" and clears it.
    let mut r = rig(cx, config("postgres", json!({ "database": "app" })), "app", 1400.);
    r.click("toolbar-default-database");
    assert_eq!(r.events(), vec![ToolbarEvent::ClearDefaultDatabase]);
    drop(r);
    // No database: no helpers.
    let mut r = rig(cx, config("postgres", json!({})), "", 1400.);
    assert!(!r.has("toolbar-clear-database") && !r.has("toolbar-default-database"));
}

#[gpui_kit::test]
fn schema_select_postgres(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    let fake = r.fake.clone();
    wait_until(&mut r.cx, |_| fake.calls().iter().any(|call| call == "schemas:c1:app"));
    r.settle();
    assert!(r.has("toolbar-schema"));
    r.click("toolbar-schema");
    let fake = r.fake.clone();
    wait_until(&mut r.cx, |_| fake.calls().iter().filter(|call| call.starts_with("schemas:")).count() >= 2);
    r.settle();
    assert!(r.has("toolbar-schema-option-1"));
    r.click("toolbar-schema-option-1");
    assert_eq!(r.events(), vec![ToolbarEvent::ChangeSchema(Some("audit".into()))]);
    // The background load never connects (the tab's opening does); the opened select may.
    let connects = r.fake.schema_connects();
    assert_eq!(connects.first(), Some(&false), "{connects:?}");
    assert_eq!(connects.last(), Some(&true), "{connects:?}");
    assert!(!connects[..connects.len() - 1].contains(&true), "{connects:?}");
    drop(r);
    // A tree-schema type with no database yet has no schema select until its options list `""`.
    let r = rig(cx, config("postgres", json!({})), "", 1400.);
    assert!(!r.fake.calls().iter().any(|call| call.starts_with("schemas:")));
    drop(r);
    // MySQL is not schema-aware.
    let r = rig(cx, config("mysql", json!({})), "app", 1400.);
    assert!(!r.fake.calls().iter().any(|call| call.starts_with("schemas:")));
}

/// `useSchemaOptions.ts:52-54`: a failed load is cached as an empty list, so moving the target back
/// and forth does not load (and reconnect) again; a load that found the connection not open yet is
/// not cached, and runs again once the connection opens.
#[gpui_kit::test]
fn schema_loads_cache_failures_but_wait_for_the_connection(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    let fake = r.fake.clone();
    wait_until(&mut r.cx, |_| fake.schema_calls() >= 1);
    r.settle();
    fn move_to(r: &mut Rig, database: &str) {
        let next = QueryTarget { connection_id: "c1".into(), database: database.into(), schema: None, catalog: None };
        r.cx.update(|_, cx| r.toolbar.update(cx, |toolbar, cx| toolbar.set_target(next, cx)));
        r.settle();
    }

    // A failure: cached.
    r.fake.fail_schemas(Some("permission denied"));
    move_to(&mut r, "other");
    let after_failure = r.fake.schema_calls();
    move_to(&mut r, "app");
    move_to(&mut r, "other");
    assert_eq!(r.fake.schema_calls(), after_failure, "a failed key is not loaded again");

    // Not connected yet: not cached, so the next trigger loads again.
    r.fake.fail_schemas(Some(SCHEMA_LOAD_NOT_CONNECTED));
    move_to(&mut r, "third");
    let waiting = r.fake.schema_calls();
    move_to(&mut r, "app");
    move_to(&mut r, "third");
    assert_eq!(r.fake.schema_calls(), waiting + 1, "a load that waited for the connection is retried");
    // The connection opened: the waiting load runs and its options are kept.
    r.fake.fail_schemas(None);
    r.cx.update(|_, cx| r.toolbar.update(cx, |toolbar, cx| toolbar.connection_opened(cx)));
    r.settle();
    assert_eq!(r.fake.schema_calls(), waiting + 2);
    r.cx.update(|_, cx| r.toolbar.update(cx, |toolbar, cx| toolbar.connection_opened(cx)));
    r.settle();
    assert_eq!(r.fake.schema_calls(), waiting + 2, "loaded options are cached");
    assert!(r.fake.schema_connects().iter().all(|connect| !connect), "no background load connects");
}

/// Reka's `DropdownMenu` closes on Escape and gives the focus back.
#[gpui_kit::test]
fn more_menu_closes_on_escape(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 700.);
    assert!(r.tier() >= 1);
    r.click("toolbar-more");
    assert!(r.cx.update(|_, cx| r.toolbar.read(cx).is_more_open()));
    r.cx.simulate_keystrokes("escape");
    r.settle();
    assert!(!r.cx.update(|_, cx| r.toolbar.read(cx).is_more_open()));
    assert!(!r.has("editor-toolbar-more-menu"));
}

#[gpui_kit::test]
fn connection_select_emits_the_choice(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    r.click("toolbar-connection");
    r.click("toolbar-connection-option-c1");
    assert_eq!(r.events(), vec![ToolbarEvent::ChangeConnection("c1".into())]);
}

#[gpui_kit::test]
fn database_required_prompt_shakes(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "", 1400.);
    assert!(!r.cx.update(|_, cx| r.toolbar.read(cx).database_required_prompt()));
    r.cx.update(|_, cx| r.toolbar.update(cx, |toolbar, cx| toolbar.signal_database_required(cx)));
    r.settle();
    assert!(r.cx.update(|_, cx| r.toolbar.read(cx).database_required_prompt()));
    assert!(r.has("toolbar-database-group"));
    // A second signal restarts the animation.
    let first = r.cx.update(|_, cx| r.toolbar.read(cx).required_prompt);
    r.cx.update(|_, cx| r.toolbar.update(cx, |toolbar, cx| toolbar.signal_database_required(cx)));
    assert_ne!(first, r.cx.update(|_, cx| r.toolbar.read(cx).required_prompt));
    // Choosing a database ends it.
    r.cx.update(|_, cx| {
        r.toolbar.update(cx, |toolbar, cx| {
            toolbar.set_target(
                QueryTarget { connection_id: "c1".into(), database: "app".into(), schema: None, catalog: None },
                cx,
            )
        })
    });
    assert!(!r.cx.update(|_, cx| r.toolbar.read(cx).database_required_prompt()));
}

#[gpui_kit::test]
fn tx_toggle_commit_rollback_visibility(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("mysql", json!({})), "app", 1400.);
    let tx = r.bounds("toolbar-tx");
    assert_eq!((f32::from(tx.size.width), f32::from(tx.size.height)), (32., 24.), "h-6 w-8");
    assert!(r.has("toolbar-tx-group") && !r.has("toolbar-commit") && !r.has("toolbar-rollback"));
    assert!(r.has("toolbar-tx-badge"));
    r.click("toolbar-tx");
    assert_eq!(r.events(), vec![ToolbarEvent::ToggleAutoCommit]);
    // An open transaction session shows Commit and Rollback.
    r.set_state(ToolbarState { txn_session: true, auto_commit: false, ..state() });
    assert!(r.has("toolbar-commit") && r.has("toolbar-rollback"));
    assert_eq!(f32::from(r.bounds("toolbar-commit").size.width), 24.);
    r.click("toolbar-commit");
    r.click("toolbar-rollback");
    assert_eq!(&r.events()[1..], [ToolbarEvent::Commit, ToolbarEvent::Rollback]);
    // Executing disables the whole group.
    r.set_state(ToolbarState { txn_session: true, auto_commit: false, executing: true, ..state() });
    r.click("toolbar-commit");
    r.click("toolbar-tx");
    assert_eq!(r.events().len(), 3);
    assert!(!control_enabled(Control::Tx, &ToolbarState { executing: true, ..state() }));
    // The mode badge: manual with a session even when autoCommit is on.
    assert!(ToolbarState { txn_session: true, ..state() }.manual_transaction());
    assert!(ToolbarState { auto_commit: false, ..state() }.manual_transaction());
    assert!(!state().manual_transaction());
}

#[gpui_kit::test]
fn txn_auto_rolled_back_banner_dismisses(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("mysql", json!({})), "app", 1400.);
    assert!(!r.has("toolbar-txn-banner"));
    r.set_state(ToolbarState { txn_auto_rolled_back: true, ..state() });
    assert!(r.has("toolbar-txn-banner"));
    let banner = r.bounds("toolbar-txn-banner");
    let toolbar = r.bounds("editor-toolbar");
    assert!(banner.origin.y >= toolbar.bottom(), "the banner sits under the row");
    assert_eq!(f32::from(r.bounds("toolbar-txn-banner-dismiss").size.width), 20., "h-5 w-5");
    r.click("toolbar-txn-banner-dismiss");
    assert_eq!(r.events(), vec![ToolbarEvent::DismissTxnRolledBack]);
}

/// R1: at UI scale 1.25 the window rem is 20 px and every design size follows it, as Vue's
/// webview zoom does: the editor toolbar `h-9` is 45 px (36 × 1.25) and an editor row
/// (1.6 × 13 px) is 26 px (20.8 × 1.25; GPUI rounds a line height to whole pixels).
#[gpui_kit::test]
fn scale_125_scales_toolbar_and_editor(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    r.cx.update(|window, cx| crate::workspace::ui_scale::apply_ui_scale(1.25, window, cx));
    r.settle();
    assert_eq!(r.cx.update(|window, _| window.rem_size()), px(20.));
    assert_eq!(r.bounds("editor-toolbar").size.height, px(45.));

    let mut cx = r.cx.clone();
    cx.update(|_, cx| crate::editor::init(cx));
    let slot: Rc<RefCell<Option<Entity<crate::editor::SqlEditor>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let editor = cx.new(|cx| crate::editor::SqlEditor::new(window, cx));
        *out.borrow_mut() = Some(editor.clone());
        gpui_kit::component::Root::new(editor, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor");
    let mut ecx = VisualTestContext::from_window(window.into(), &mut cx);
    ecx.update(|window, cx| {
        crate::workspace::ui_scale::apply_ui_scale(1.25, window, cx);
        editor.update(cx, |editor, cx| editor.set_text("select 1", window, cx));
    });
    ecx.simulate_resize(size(px(800.), px(600.)));
    ecx.run_until_parked();
    assert_eq!(ecx.update(|window, _| window.rem_size()), px(20.));
    let row = ecx.update(|_, cx| editor.read(cx).row_height(cx)).expect("laid out");
    assert_eq!(row, px(26.), "editor row {row:?}");
}

#[test]
fn toolbar_format_enabled_per_vue_rules() {
    // `:disabled="activeTab.isExecuting || activeTab.isExplaining || !activeTab.sql.trim()"` (`ET:456`, `:464`).
    let ready = state();
    assert!(control_enabled(Control::Format, &ready) && control_enabled(Control::Compress, &ready));
    let blank = ToolbarState { text_blank: true, ..state() };
    assert!(!control_enabled(Control::Format, &blank) && !control_enabled(Control::Compress, &blank));
    let running = ToolbarState { executing: true, ..state() };
    assert!(!control_enabled(Control::Format, &running) && !control_enabled(Control::Compress, &running));
    // The keyword case toggle has no disabled condition.
    assert!(control_enabled(Control::KeywordCase, &blank) && control_enabled(Control::KeywordCase, &running));
    // Format hides for databases that cannot format (Redis) and from tier 2; Compress and the toggle from tier 1.
    assert!(!left_controls(Some("redis"), 0, &ready).contains(&Control::Format));
    assert!(left_controls(Some("postgres"), 1, &ready).contains(&Control::Format));
    assert!(!left_controls(Some("postgres"), 2, &ready).contains(&Control::Format));
    assert!(!left_controls(Some("postgres"), 1, &ready).contains(&Control::Compress));
    assert!(!left_controls(Some("postgres"), 1, &ready).contains(&Control::KeywordCase));
    // None of the three waits for a later plan any more.
    for control in [Control::Format, Control::Compress, Control::KeywordCase] {
        assert_eq!(control.phase(), None, "{control:?}");
    }
}

#[test]
fn keyword_case_flips_upper_and_lower() {
    // `toggleSqlKeywordCase` (`App.vue:1517-1525`): `lower` → `upper`, anything else → `lower`.
    let lower = toggled_formatter(Some(&json!({ "keywordCase": "lower", "tabWidth": 4 })));
    assert_eq!(lower["keywordCase"], "upper");
    assert_eq!(lower["tabWidth"], 4, "the other options are kept");
    assert_eq!(toggled_formatter(Some(&json!({ "keywordCase": "upper" })))["keywordCase"], "lower");
    assert_eq!(toggled_formatter(Some(&json!({ "keywordCase": "preserve" })))["keywordCase"], "lower");
    assert_eq!(toggled_formatter(None)["keywordCase"], "lower", "the default is upper");
}

#[gpui_kit::test]
fn keyword_case_toggle_saves_immediately(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_global(crate::settings::editor::EditorSettingsView::defaults()));
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    let keyword = |r: &mut Rig| {
        r.cx.update(|_, cx| {
            cx.global::<crate::settings::editor::EditorSettingsView>().get("sqlFormatter").unwrap()["keywordCase"]
                .as_str()
                .map(str::to_string)
        })
    };
    assert_eq!(keyword(&mut r).as_deref(), Some("upper"));
    r.click("toolbar-keyword-case");
    // The applied setting changes at once, with no Apply (Ruling R3), and the glyph follows.
    assert_eq!(keyword(&mut r).as_deref(), Some("lower"));
    assert!(r.events().is_empty(), "the toggle is handled by the toolbar itself");
    r.click("toolbar-keyword-case");
    assert_eq!(keyword(&mut r).as_deref(), Some("upper"));
}

#[gpui_kit::test]
fn format_and_compress_buttons_emit(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    r.click("toolbar-format");
    r.click("toolbar-compress");
    assert_eq!(r.events(), vec![ToolbarEvent::Format, ToolbarEvent::Compress]);
    // Blank text disables both: no event.
    r.set_state(ToolbarState { text_blank: true, ..state() });
    r.click("toolbar-format");
    r.click("toolbar-compress");
    assert_eq!(r.events().len(), 2);
}

/// ExPaste (`showPasteSqlButton`, toolbar item 14) is a live control: the click emits
/// `pasteSqlInCondition`, and the More menu entry (`supportsSqlInListPaste` databases) does too.
#[gpui_kit::test]
fn expaste_toolbar_pastes_in_list(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    assert!(control_enabled(Control::ExPaste, &state()));
    r.click("toolbar-expaste");
    assert_eq!(r.events(), vec![ToolbarEvent::ExPaste]);
    assert!(supports_ex_paste(Some("postgres")) && supports_ex_paste(None) && !supports_ex_paste(Some("neo4j")));
    assert!(!supports_ex_paste(Some("redis")) && !supports_ex_paste(Some("mongodb")));
}
/// `toggleSqlSemanticDiagnostics` (`ET:237-241`): the button flips `sqlSemanticDiagnosticsMode`
/// between `enabled` and `disabled` at once (no Apply), `sqlSemanticDiagnosticsEnabled` follows, and
/// the tooltip names the state (P2.8 Task 7c).
#[gpui_kit::test]
fn diagnostics_toggle_from_toolbar(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_global(crate::settings::editor::EditorSettingsView::defaults()));
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    let read = |r: &mut Rig| {
        r.cx.update(|_, cx| {
            let view = cx.global::<crate::settings::editor::EditorSettingsView>();
            (view.sql_semantic_diagnostics_mode(), view.get("sqlSemanticDiagnosticsEnabled").and_then(|v| v.as_bool()))
        })
    };
    // Default `auto` is off.
    assert_eq!(read(&mut r).1, Some(false));
    assert!(control_enabled(Control::Diagnostics, &state()) && Control::Diagnostics.phase().is_none());
    r.click("toolbar-diagnostics");
    assert_eq!(read(&mut r), ("enabled", Some(true)));
    assert!(r.events().is_empty(), "the toggle is handled by the toolbar itself");
    r.click("toolbar-diagnostics");
    assert_eq!(read(&mut r), ("disabled", Some(false)));
}

/// `toggleInsertValueHints` (`ET:245-247`): the button flips `showInsertValueHints` at once (no
/// Apply) and the tooltip names the state (P2.8 Task 7b).
#[gpui_kit::test]
fn insert_hints_toggle_from_toolbar(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_global(crate::settings::editor::EditorSettingsView::defaults()));
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    let read = |r: &mut Rig| {
        r.cx.update(|_, cx| {
            cx.global::<crate::settings::editor::EditorSettingsView>()
                .get("showInsertValueHints")
                .and_then(|v| v.as_bool())
        })
    };
    // Vue's default is on.
    assert_eq!(read(&mut r), Some(true));
    assert!(control_enabled(Control::InsertHints, &state()) && Control::InsertHints.phase().is_none());
    r.click("toolbar-insert-hints");
    assert_eq!(read(&mut r), Some(false));
    assert!(r.events().is_empty(), "the toggle is handled by the toolbar itself");
    r.click("toolbar-insert-hints");
    assert_eq!(read(&mut r), Some(true));
}

// ---------------------------------------------------------------------------------------------
// Explain and Autotrace (P4.1 Task 6)
// ---------------------------------------------------------------------------------------------

/// `ET:401`, `:427`, `:444`, `:456`, `:464`, `:644`, `:629`.
#[test]
fn explain_and_autotrace_controls_enabled_like_vue() {
    let theme = DbxTheme::light();
    let idle = state();
    assert!(control_enabled(Control::Explain, &idle) && control_enabled(Control::Autotrace, &idle));
    // Explain needs SQL; Autotrace does not.
    let blank = ToolbarState { sql_empty: true, ..state() };
    assert!(!control_enabled(Control::Explain, &blank) && control_enabled(Control::Autotrace, &blank));
    // While explaining, Explain is Stop: enabled even with nothing to explain.
    let explaining = ToolbarState { explaining: true, sql_empty: true, ..state() };
    assert!(control_enabled(Control::Explain, &explaining) && control_enabled(Control::Autotrace, &explaining));
    // Executing disables both.
    let running = ToolbarState { executing: true, ..state() };
    assert!(!control_enabled(Control::Explain, &running) && !control_enabled(Control::Autotrace, &running));
    // Run, Format, Compress and the Tx toggle wait for the explain to end.
    let explaining = ToolbarState { explaining: true, ..state() };
    for control in [Control::Run, Control::Format, Control::Compress, Control::Tx] {
        assert!(!control_enabled(control, &explaining), "{control:?}");
        assert!(control_enabled(control, &state()), "{control:?}");
    }
    assert!(!format_enabled(&explaining));

    // The destructive look while explaining, the violet ghost otherwise.
    let flags = |explaining, autotrace_on| LookFlags {
        run: RunLook::Idle,
        autotrace_on,
        explaining,
        keyword_lower: false,
        diagnostics_on: false,
        hints_on: false,
        redis_block: false,
        manual: false,
    };
    assert_eq!(control_look(Control::Explain, &theme, &flags(true, false)).fg, theme.destructive);
    assert_eq!(control_look(Control::Explain, &theme, &flags(false, false)).fg, tailwind("violet-600"));
    // Autotrace: green on, muted when off.
    assert_eq!(control_look(Control::Autotrace, &theme, &flags(false, true)).fg, tailwind("green-600"));
    assert_ne!(control_look(Control::Autotrace, &theme, &flags(false, false)).fg, tailwind("green-600"));

    // The More item (tier 3, a database with a toggle) is a checkbox that toggles the mode.
    let label = |key: &str| SharedString::from(key.to_string());
    let ctx = |autotrace_on| MoreContext {
        db_type: Some("postgres"),
        tier: 3,
        state: Box::leak(Box::new(state())),
        has_connection: true,
        database: "app",
        catalog: false,
        default_database: false,
        keyword_lower: false,
        diagnostics_enabled: false,
        hints_enabled: true,
        autotrace_on,
    };
    for on in [false, true] {
        let entries = more_entries(&ctx(on), &label);
        let item = entries.iter().find(|entry| entry.id == "autotrace").expect("the Autotrace item");
        assert_eq!((item.checked, item.disabled, item.action), (Some(on), false, Some(MoreAction::ToggleExplainMode)));
        assert_eq!(item.label.as_ref(), "toolbar.explainAnalyze");
    }
    // A database with no ANALYZE has no item.
    let mysql = MoreContext { db_type: Some("mysql"), ..ctx(false) };
    assert!(!more_entries(&mysql, &label).iter().any(|entry| entry.id == "autotrace"));
}

/// Both controls work now: no later plan builds them (and `parity-gaps.md` needs no row for them).
#[test]
fn explain_controls_have_no_phase() {
    assert_eq!(Control::Explain.phase(), None);
    assert_eq!(Control::Autotrace.phase(), None);
    assert_eq!(Control::Explain.selector(), "toolbar-explain");
    assert_eq!(Control::Autotrace.selector(), "toolbar-autotrace");
}

/// An idle Explain click emits `Explain`, the same button while explaining emits `Cancel`, and a
/// disabled one emits nothing; Autotrace emits `ToggleExplainMode` unless executing.
#[gpui_kit::test]
fn explain_button_emits_explain_stop_and_toggle(cx: &mut TestAppContext) {
    let mut r = rig(cx, config("postgres", json!({})), "app", 1400.);
    r.set_state(state());
    r.click("toolbar-explain");
    r.click("toolbar-autotrace");
    assert_eq!(r.events(), vec![ToolbarEvent::Explain, ToolbarEvent::ToggleExplainMode]);
    // Explaining: the filled Square, and a click stops.
    r.set_state(ToolbarState { explaining: true, ..state() });
    assert!(r.has("toolbar-explain-stop") && !r.has("toolbar-explain-glyph"));
    r.click("toolbar-explain");
    assert_eq!(r.events().last(), Some(&ToolbarEvent::Cancel));
    // Executing: both are disabled.
    r.set_state(ToolbarState { executing: true, ..state() });
    let before = r.events().len();
    r.click("toolbar-explain");
    r.click("toolbar-autotrace");
    assert_eq!(r.events().len(), before);
}
