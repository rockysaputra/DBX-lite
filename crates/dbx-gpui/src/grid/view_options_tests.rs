//! Tests of the grid side of the View options popover (P2.5 Task 7): the `dataGridRef` API
//! (`toggleAllNullColumns`, `allNullColumnCount`, `canToggleAllNullColumns`,
//! `copyPreferenceMenuItems`) and how mounted grids follow the settings the popover writes.
//! Written, not run (the owner's rule); the checkpoint run covers them.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{prelude::*, px, size, Context, Entity, IntoElement, Render, TestAppContext, VisualTestContext, Window};
use serde_json::{json, Value};

use super::data_grid::{copy_preference_items, CopyPreferenceItem};
use super::delegate::CellAlign;
use super::*;
use crate::app_paths::AppPaths;
use crate::services;
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::theme::DbxTheme;

fn compact(value: Value) -> Arc<CompactResult> {
    let mut value = value;
    value["affected_rows"] = json!(0);
    value["execution_time_ms"] = json!(1);
    let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
    Arc::new(CompactResult::from(result))
}

/// Columns `id` (integer), `name` (text), `empty` (always NULL).
fn with_null_column() -> Arc<CompactResult> {
    let rows: Vec<Value> = (0..5).map(|i| json!([i, format!("name {i}"), null])).collect();
    compact(json!({ "columns": ["id", "name", "empty"], "column_types": ["integer", "text", "text"], "rows": rows }))
}

struct Host(Vec<Entity<DataGrid>>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let grids = self.0.clone();
        gpui_kit::div().size_full().children(grids.into_iter().map(|grid| gpui_kit::div().h(px(300.)).child(grid)))
    }
}

struct Mounted {
    grids: Vec<Entity<DataGrid>>,
    cx: VisualTestContext,
}

impl Mounted {
    fn settings(&mut self) -> GridSettings {
        let grid = self.grids[0].clone();
        self.cx.update(|_, cx| grid.read(cx).settings().clone())
    }

    fn set(&mut self, key: &'static str, value: Value) {
        self.cx.update(|_, cx| update_grid_setting(key, value, cx));
        self.cx.run_until_parked();
    }
}

fn mount(cx: &mut TestAppContext, results: Vec<Arc<CompactResult>>, stored: Value) -> Mounted {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(crate::i18n::I18n::new(crate::i18n::Locale::En));
        cx.set_global(EditorSettingsView::from_stored(Some(&stored), Platform::current()));
    });
    let slot: Rc<RefCell<Vec<Entity<DataGrid>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        crate::theme::apply_dark(false, window, cx);
        let grids: Vec<Entity<DataGrid>> =
            results.into_iter().map(|r| cx.new(|cx| DataGrid::new(GridSource::new(r), window, cx))).collect();
        *out.borrow_mut() = grids.clone();
        let host = cx.new(|_| Host(grids));
        gpui_kit::component::Root::new(host, window, cx)
    });
    let grids = slot.borrow().clone();
    let cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(1000.), px(700.)));
    cx.run_until_parked();
    Mounted { grids, cx }
}

#[gpui_kit::test]
fn hide_null_columns_counts_and_toggles(cx: &mut TestAppContext) {
    let mut m = mount(cx, vec![with_null_column()], json!({}));
    let grid = m.grids[0].clone();
    m.cx.update(|_, cx| {
        let grid = grid.read(cx);
        assert_eq!(grid.all_null_count(), 1);
        assert!(grid.can_toggle_all_null_columns());
        assert!(!grid.null_columns_hidden());
        assert_eq!(grid.columns().visible().len(), 3);
    });
    let toggled = grid.clone();
    m.cx.update(|_, cx| toggled.update(cx, |grid, cx| grid.toggle_all_null_columns(cx)));
    m.cx.run_until_parked();
    m.cx.update(|_, cx| {
        let grid = grid.read(cx);
        assert!(grid.null_columns_hidden(), "the toggle writes dataGridHideNullColumns");
        assert_eq!(grid.columns().visible().to_vec(), vec![0, 1], "the all-NULL column is hidden");
        assert!(cx.global::<EditorSettingsView>().get("dataGridHideNullColumns") == Some(&json!(true)));
    });
    // Show again.
    let toggled = grid.clone();
    m.cx.update(|_, cx| toggled.update(cx, |grid, cx| grid.toggle_all_null_columns(cx)));
    m.cx.run_until_parked();
    m.cx.update(|_, cx| assert_eq!(grid.read(cx).columns().visible().len(), 3));
}

#[gpui_kit::test]
fn hide_null_columns_is_disabled_without_null_columns(cx: &mut TestAppContext) {
    let result = compact(json!({ "columns": ["a", "b"], "column_types": ["integer", "text"], "rows": [[1, "x"]] }));
    let mut m = mount(cx, vec![result], json!({}));
    let grid = m.grids[0].clone();
    m.cx.update(|_, cx| {
        let grid = grid.read(cx);
        assert_eq!(grid.all_null_count(), 0);
        assert!(!grid.can_toggle_all_null_columns());
    });
    // A single all-NULL column cannot be hidden either (`displayableColumnCount > 1`).
    let only = compact(json!({ "columns": ["a"], "column_types": ["text"], "rows": [[null], [null]] }));
    let mut m = mount(cx, vec![only], json!({}));
    let grid = m.grids[0].clone();
    m.cx.update(|_, cx| {
        let grid = grid.read(cx);
        assert_eq!(grid.all_null_count(), 1);
        assert!(!grid.can_toggle_all_null_columns());
    });
}

#[gpui_kit::test]
fn density_change_rewidens_auto_columns_only(cx: &mut TestAppContext) {
    let mut m = mount(cx, vec![with_null_column()], json!({}));
    let grid = m.grids[0].clone();
    let standard = m.cx.update(|_, cx| grid.read(cx).columns().width(1));
    m.set("columnWidthDensity", json!("comfortable"));
    let comfortable = m.cx.update(|_, cx| grid.read(cx).columns().width(1));
    assert!(comfortable >= standard, "comfortable {comfortable} is not narrower than standard {standard}");
    m.set("columnWidthDensity", json!("compact"));
    let compact_width = m.cx.update(|_, cx| grid.read(cx).columns().width(1));
    assert!(compact_width <= comfortable, "compact {compact_width} vs comfortable {comfortable}");
}

#[gpui_kit::test]
fn font_size_stepper_clamps_8_16_and_applies_live(cx: &mut TestAppContext) {
    use crate::query::result_pane::stepped_font_size;
    assert_eq!(stepped_font_size(8., -1), 8);
    assert_eq!(stepped_font_size(16., 1), 16);
    assert_eq!(stepped_font_size(13., 1), 14);
    assert_eq!(stepped_font_size(13., -1), 12);
    let mut m = mount(cx, vec![with_null_column()], json!({}));
    let before = m.cx.debug_bounds("grid-td-text-0-1").expect("cell text").size.height;
    m.set("tableFontSize", json!(stepped_font_size(13., 1) + 2));
    assert_eq!(m.settings().font_size, 16.);
    m.cx.run_until_parked();
    let after = m.cx.debug_bounds("grid-td-text-0-1").expect("cell text").size.height;
    assert!(after > before, "16 px text {after:?} is taller than 13 px {before:?}");
}

#[gpui_kit::test]
fn colorize_toggle_repaints_all_grids(cx: &mut TestAppContext) {
    let mut m = mount(cx, vec![with_null_column(), with_null_column()], json!({}));
    let colors = |m: &mut Mounted| -> Vec<gpui_kit::Rgba> {
        let grids = m.grids.clone();
        m.cx.update(|_, cx| {
            let theme = DbxTheme::get(cx);
            grids
                .iter()
                .map(|grid| grid.read(cx).table().read(cx).delegate().cell_paint(0, 0, &theme).text_color)
                .collect()
        })
    };
    let foreground = m.cx.update(|_, cx| DbxTheme::get(cx).foreground);
    assert!(colors(&mut m).iter().all(|color| *color == foreground), "off by default");
    m.set("colorizeDataGridCellTypes", json!(true));
    assert!(colors(&mut m).iter().all(|color| *color != foreground), "every mounted grid is colorized");
}

#[gpui_kit::test]
fn numeric_align_left_moves_text(cx: &mut TestAppContext) {
    let mut m = mount(cx, vec![with_null_column()], json!({}));
    let grid = m.grids[0].clone();
    let align = |m: &mut Mounted| {
        let grid = grid.clone();
        m.cx.update(|_, cx| {
            let theme = DbxTheme::get(cx);
            grid.read(cx).table().read(cx).delegate().cell_paint(0, 0, &theme).align
        })
    };
    assert_eq!(align(&mut m), CellAlign::Right);
    let right = m.cx.debug_bounds("grid-td-text-0-0").expect("text").left();
    m.set("numericColumnRightAlign", json!(false));
    assert_eq!(align(&mut m), CellAlign::Left);
    m.cx.run_until_parked();
    let left = m.cx.debug_bounds("grid-td-text-0-0").expect("text").left();
    assert!(left < right, "left aligned text {left:?} starts before right aligned {right:?}");
}

#[gpui_kit::test]
fn copy_format_dropdown_lists_18_and_saves(cx: &mut TestAppContext) {
    let mut m = mount(cx, vec![with_null_column()], json!({}));
    let grid = m.grids[0].clone();
    let items: Vec<CopyPreferenceItem> = m.cx.update(|_, cx| grid.read(cx).copy_preference_items(cx));
    let values: Vec<&str> = items.iter().map(|item| item.value).collect();
    assert_eq!(
        values,
        [
            "smart",
            "tsv",
            "tsv-with-headers",
            "csv",
            "csv-with-headers",
            "pipe-separated",
            "dsv",
            "json",
            "json-lines",
            "one-row",
            "sql-in-list",
            "sql-inserts",
            "sql-updates",
            "where-clause",
            "markdown",
            "html",
            "xml",
            "pretty",
        ]
    );
    let separators: Vec<&str> = items.iter().filter(|item| item.separator_before).map(|item| item.value).collect();
    assert_eq!(separators, ["json", "sql-in-list", "markdown"]);
    // A query result has no primary keys: sql-updates is disabled (`DG:7492`).
    let disabled: Vec<&str> = items.iter().filter(|item| item.disabled).map(|item| item.value).collect();
    assert_eq!(disabled, ["sql-updates"]);
    assert_eq!(items[0].label.as_ref(), "Smart Copy");
    assert_eq!(items[3].label.as_ref(), "CSV");
    assert_eq!(items[4].label.as_ref(), "CSV with Headers");
    assert_eq!(items[11].label.as_ref(), "SQL Inserts (with Primary Keys)");

    m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.set_default_copy_preference("csv", cx)));
    m.cx.run_until_parked();
    assert_eq!(m.settings().copy_preference, "csv");
    // A disabled item and an unknown id are ignored.
    m.cx.update(|_, cx| {
        grid.update(cx, |grid, cx| {
            grid.set_default_copy_preference("sql-updates", cx);
            grid.set_default_copy_preference("nope", cx);
        })
    });
    assert_eq!(m.settings().copy_preference, "csv");
}

#[gpui_kit::test]
fn copy_items_follow_the_database_type(cx: &mut TestAppContext) {
    use dbx_core::models::connection::DatabaseType;
    cx.update(|cx| cx.set_global(crate::i18n::I18n::new(crate::i18n::Locale::En)));
    let settings = GridSettings::from_view(&EditorSettingsView::defaults());
    let disabled = |db: Option<DatabaseType>, has_pk: bool| -> Vec<&'static str> {
        cx.update(|cx| {
            copy_preference_items(&settings, db, has_pk, cx)
                .into_iter()
                .filter(|item| item.disabled)
                .map(|item| item.value)
                .collect()
        })
    };
    assert_eq!(disabled(None, true), Vec::<&str>::new());
    assert_eq!(disabled(Some(DatabaseType::MongoDb), true), ["where-clause"]);
}

#[gpui_kit::test]
fn settings_round_trip_after_restart(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let storage = services.storage.clone();
    let rt = services::runtime().unwrap();
    cx.update(|cx| {
        cx.set_global(services);
        cx.set_global(EditorSettingsView::load(&storage, rt));
        update_grid_setting("dataGridCopyExtractor", json!("csv"), cx);
        update_grid_setting("dataGridHideNullColumns", json!(true), cx);
        update_grid_setting("resultRunDisplayMode", json!("list"), cx);
        update_grid_setting("dataGridSearchMode", json!("highlight"), cx);
        update_grid_setting("dataGridBooleanDisplayMode", json!("checkbox"), cx);
        update_grid_setting("numericColumnRightAlign", json!(false), cx);
        update_grid_setting("colorizeDataGridCellTypes", json!(true), cx);
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let reloaded = GridSettings::from_view(&EditorSettingsView::load(&storage, rt));
        if reloaded.copy_preference == "csv"
            && reloaded.hide_null_columns
            && reloaded.result_run_display_mode == "list"
            && reloaded.search_mode == SearchMode::Highlight
            && reloaded.boolean_checkbox
            && !reloaded.numeric_right_align
            && reloaded.colorize_types
        {
            break;
        }
        // The save order counter is process-wide (`SAVE_SEQUENCE`): a save of another test's storage
        // that finished with a higher number drops this one as stale. In the app there is one
        // storage; here the last write is repeated until it lands.
        if Instant::now() > deadline - Duration::from_secs(5) {
            cx.update(|cx| update_grid_setting("colorizeDataGridCellTypes", json!(true), cx));
        }
        assert!(Instant::now() < deadline, "the view options were not saved");
        std::thread::sleep(Duration::from_millis(20));
    }
}
