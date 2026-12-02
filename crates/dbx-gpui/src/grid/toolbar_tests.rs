//! Tests of the grid toolbar row (P2.5 Task 6): layout, compact mode, Refresh and `Mod+R`, the
//! auto-refresh timer, Go to column and the Columns popover.
//! Written, not run (the owner's rule); the checkpoint run covers them.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    div, prelude::*, px, size, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton, Pixels, Render,
    TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

use super::*;
use crate::app_paths::AppPaths;
use crate::services;
use crate::settings::SettingsStore;

fn compact(value: Value) -> Arc<CompactResult> {
    let mut value = value;
    value["affected_rows"] = json!(0);
    value["execution_time_ms"] = json!(1);
    let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
    Arc::new(CompactResult::from(result))
}

/// `columns` columns named `c0`, `c1`, ... and a few rows.
fn wide(columns: usize) -> Arc<CompactResult> {
    let names: Vec<String> = (0..columns).map(|i| format!("c{i}")).collect();
    let types: Vec<&str> = names.iter().map(|_| "text").collect();
    let rows: Vec<Value> =
        (0..5).map(|r| Value::Array(names.iter().map(|_| json!(format!("row {r}"))).collect())).collect();
    compact(json!({ "columns": names, "column_types": types, "rows": rows }))
}

struct Host(Option<Entity<DataGrid>>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(self.0.clone())
    }
}

struct Mounted {
    grid: Entity<DataGrid>,
    host: Entity<Host>,
    cx: VisualTestContext,
    reloads: Rc<RefCell<Vec<(usize, usize)>>>,
    width: f32,
    height: f32,
}

impl Mounted {
    fn bounds(&mut self, selector: &str) -> Bounds<Pixels> {
        let owned = selector.to_string();
        self.cx.debug_bounds(Box::leak(owned.into_boxed_str())).unwrap_or_else(|| panic!("no element {selector}"))
    }

    fn has(&mut self, selector: &str) -> bool {
        let owned = selector.to_string();
        self.cx.debug_bounds(Box::leak(owned.into_boxed_str())).is_some()
    }

    /// Draws a few frames: the toolbar width of one frame decides the compact flags of the next.
    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.simulate_resize(size(px(self.width), px(self.height)));
            self.cx.run_until_parked();
        }
    }

    fn click(&mut self, selector: &str) {
        let center = self.bounds(selector).center();
        self.cx.simulate_click(center, Modifiers::none());
        self.settle();
    }

    fn grid<R>(&mut self, f: impl FnOnce(&mut DataGrid, &mut Context<DataGrid>) -> R) -> R {
        let grid = self.grid.clone();
        let out = self.cx.update(|_, cx| grid.update(cx, f));
        self.settle();
        out
    }

    fn visible(&mut self) -> Vec<usize> {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| grid.read(cx).columns().visible().to_vec())
    }
}

fn slot(selector: &'static str, width: f32) -> AnyViewSlot {
    Rc::new(move |_compact, _, _| {
        div().debug_selector(move || selector.into()).w(px(width)).h(px(20.)).into_any_element()
    })
}

fn mount_with(cx: &mut TestAppContext, source: GridSource, width: f32, height: f32) -> Mounted {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(crate::i18n::I18n::new(crate::i18n::Locale::En));
    });
    let reloads: Rc<RefCell<Vec<(usize, usize)>>> = Rc::default();
    let slot_out: Rc<RefCell<Option<(Entity<DataGrid>, Entity<Host>)>>> = Rc::default();
    let out = slot_out.clone();
    let sink = reloads.clone();
    let window = cx.add_window(move |window, cx| {
        crate::theme::apply_dark(false, window, cx);
        let grid = cx.new(|cx| DataGrid::new(source, window, cx));
        grid.update(cx, |grid, cx| {
            grid.set_toolbar_slots(Some(slot("t-leading", 160.)), Some(slot("t-actions", 90.)), cx)
        });
        cx.subscribe(&grid, move |_, _, event: &DataGridEvent, _| {
            if let DataGridEvent::Reload { offset, limit } = event {
                sink.borrow_mut().push((*offset, *limit));
            }
        })
        .detach();
        let host = cx.new(|_| Host(Some(grid.clone())));
        *out.borrow_mut() = Some((grid, host.clone()));
        gpui_kit::component::Root::new(host, window, cx)
    });
    let (grid, host) = slot_out.borrow_mut().take().expect("grid");
    let cx = VisualTestContext::from_window(window.into(), cx);
    let mut mounted = Mounted { grid, host, cx, reloads, width, height };
    mounted.settle();
    mounted
}

fn mount(cx: &mut TestAppContext, result: Arc<CompactResult>, width: f32) -> Mounted {
    mount_with(cx, GridSource::new(result), width, 500.)
}

#[gpui_kit::test]
fn toolbar_row_32px_plus_border(cx: &mut TestAppContext) {
    let mut m = mount(cx, wide(3), 1200.);
    let toolbar = m.bounds("grid-toolbar");
    // Tailwind `h-8` is border-box: 32 px including the 1 px `border-b`.
    assert_eq!(toolbar.size.height, px(32.));
    assert_eq!(toolbar.size.width, px(1200.));
    let leading = m.bounds("grid-toolbar-leading");
    assert_eq!(leading.left(), toolbar.left(), "the leading slot starts the row");
    assert!(m.has("t-leading"));
    // The grid body starts under the row.
    assert!(m.bounds("grid-rownum-0").top() >= toolbar.bottom());
}

#[gpui_kit::test]
fn toolbar_buttons_20px_icons_12px(cx: &mut TestAppContext) {
    let mut m = mount(cx, wide(3), 1200.);
    for id in ["grid-columns", "grid-refresh", "grid-auto", "grid-goto"] {
        assert_eq!(m.bounds(id).size.height, px(20.), "{id} is h-5");
    }
    // Labelled, so wider than the 20 px icon button.
    for id in ["grid-refresh", "grid-auto", "grid-goto"] {
        assert!(m.bounds(id).size.width > px(20.), "{id} shows its label");
    }
    // Right-aligned: Refresh, Auto, Go to column end the row, in that order.
    let (refresh, auto, goto) = (m.bounds("grid-refresh"), m.bounds("grid-auto"), m.bounds("grid-goto"));
    assert!(refresh.right() <= auto.left() && auto.right() <= goto.left());
    assert!(m.bounds("grid-toolbar").right() - goto.right() <= px(5.), "px-1 at the end");
}

#[gpui_kit::test]
fn compact_mode_hides_labels_below_breakpoint(cx: &mut TestAppContext) {
    // The grid's breakpoint is 1050 (`DATA_GRID_CONDITION_TOOLBAR_MIN_WIDTH`), one more action
    // per 40 px of deficit: Refresh, then Auto, then Go to column.
    let widths =
        |m: &mut Mounted| ["grid-refresh", "grid-auto", "grid-goto"].map(|id| m.bounds(id).size.width == px(20.));
    let mut m = mount(cx, wide(3), 1200.);
    assert_eq!(widths(&mut m), [false, false, false], "wide: all labelled");
    for (width, expected) in [
        (1030., [true, false, false]),
        (990., [true, true, false]),
        (940., [true, true, true]),
        (800., [true, true, true]),
    ] {
        m.width = width;
        m.settle();
        assert_eq!(widths(&mut m), expected, "toolbar {width}");
    }
    m.width = 1200.;
    m.settle();
    assert_eq!(widths(&mut m), [false, false, false], "back to wide");
}

#[gpui_kit::test]
fn refresh_button_reloads_the_page_on_screen(cx: &mut TestAppContext) {
    let source = GridSource { page_offset: 100, page_size: 100, all_rows_loaded: false, ..GridSource::new(wide(3)) };
    let mut m = mount_with(cx, source, 1200., 500.);
    m.click("grid-refresh");
    assert_eq!(*m.reloads.borrow(), [(100, 100)], "page 2 stays page 2");
}

#[gpui_kit::test]
fn mod_r_refreshes_when_grid_focused(cx: &mut TestAppContext) {
    let source = GridSource { page_offset: 200, page_size: 100, all_rows_loaded: false, ..GridSource::new(wide(3)) };
    let mut m = mount_with(cx, source, 1200., 500.);
    let grid = m.grid.clone();
    m.cx.update(|window, cx| {
        let focus = gpui_kit::Focusable::focus_handle(grid.read(cx), cx);
        window.focus(&focus, cx);
    });
    m.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-r" } else { "ctrl-r" });
    assert_eq!(*m.reloads.borrow(), [(200, 100)]);
}

fn advance(m: &mut Mounted, seconds: u64) {
    m.cx.executor().advance_clock(Duration::from_secs(seconds));
    m.cx.run_until_parked();
}

#[gpui_kit::test]
fn auto_refresh_ticks_and_label_shows_seconds(cx: &mut TestAppContext) {
    let mut m = mount(cx, wide(3), 1200.);
    let label = |m: &mut Mounted| {
        let grid = m.grid.clone();
        m.cx.update(|_, cx| grid.read(cx).auto_refresh_label(cx).to_string())
    };
    assert_eq!(label(&mut m), "Auto");
    m.grid(|grid, cx| {
        grid.set_auto_refresh_interval(5, cx);
        grid.toggle_auto_refresh(cx);
    });
    assert_eq!(label(&mut m), "5s", "running: bg-primary/10 text-primary with the seconds");
    assert!(m.reloads.borrow().is_empty());
    advance(&mut m, 5);
    assert_eq!(m.reloads.borrow().len(), 1);
    advance(&mut m, 5);
    assert_eq!(m.reloads.borrow().len(), 2);
    // Another interval restarts the timer.
    m.grid(|grid, cx| grid.set_auto_refresh_interval(30, cx));
    advance(&mut m, 5);
    assert_eq!(m.reloads.borrow().len(), 2, "the 5 s timer is gone");
    advance(&mut m, 25);
    assert_eq!(m.reloads.borrow().len(), 3);
    // Stopped.
    m.grid(|grid, cx| grid.toggle_auto_refresh(cx));
    assert_eq!(label(&mut m), "Auto");
    advance(&mut m, 60);
    assert_eq!(m.reloads.borrow().len(), 3);
}

#[gpui_kit::test]
fn auto_refresh_menu_lists_the_intervals_with_a_check(cx: &mut TestAppContext) {
    let mut m = mount(cx, wide(3), 1200.);
    m.click("grid-auto");
    assert!(m.has("grid-auto-menu"));
    assert_eq!(m.bounds("grid-auto-menu").size.width, px(160.), "w-40");
    for seconds in [5, 10, 30, 60, 300] {
        assert!(m.has(&format!("grid-auto-interval-{seconds}")), "{seconds}");
    }
    m.click("grid-auto-interval-30");
    assert!(!m.has("grid-auto-menu"), "choosing closes the menu");
    let grid = m.grid.clone();
    m.cx.update(|_, cx| {
        assert_eq!(grid.read(cx).auto_refresh_interval(), 30);
        assert!(!grid.read(cx).auto_refresh_enabled(), "choosing an interval does not start it");
    });
    m.click("grid-auto");
    m.click("grid-auto-toggle");
    let grid = m.grid.clone();
    m.cx.update(|_, cx| assert!(grid.read(cx).auto_refresh_enabled()));
}

#[gpui_kit::test]
fn auto_refresh_skips_while_executing(cx: &mut TestAppContext) {
    let mut m = mount(cx, wide(3), 1200.);
    m.grid(|grid, cx| {
        grid.set_auto_refresh_interval(5, cx);
        grid.toggle_auto_refresh(cx);
        grid.set_loading(true, cx);
    });
    advance(&mut m, 5);
    assert!(m.reloads.borrow().is_empty(), "the tick is skipped while loading");
    m.grid(|grid, cx| grid.set_loading(false, cx));
    advance(&mut m, 5);
    assert_eq!(m.reloads.borrow().len(), 1);
}

#[gpui_kit::test]
fn auto_refresh_stops_on_drop(cx: &mut TestAppContext) {
    let mut m = mount(cx, wide(3), 1200.);
    m.grid(|grid, cx| {
        grid.set_auto_refresh_interval(5, cx);
        grid.toggle_auto_refresh(cx);
    });
    advance(&mut m, 5);
    assert_eq!(m.reloads.borrow().len(), 1);
    // The host lets the grid go; this test's own handle goes too.
    let Mounted { grid, host, mut cx, reloads, .. } = m;
    let weak = grid.downgrade();
    drop(grid);
    cx.update(|_, cx| {
        host.update(cx, |host, cx| {
            host.0 = None;
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert!(weak.upgrade().is_none(), "the grid is dropped");
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    assert_eq!(reloads.borrow().len(), 1, "no tick after the drop");
}

fn search(m: &mut Mounted, text: &'static str) {
    let grid = m.grid.clone();
    m.cx.update(|window, cx| {
        let input = grid.read(cx).toolbar.goto_search.clone();
        input.update(cx, |input, cx| input.set_value(text, window, cx));
    });
    m.settle();
}

#[gpui_kit::test]
fn go_to_column_filters_and_scrolls(cx: &mut TestAppContext) {
    let header_meta = HeaderMeta {
        comments: (0..40).map(|i| if i == 3 { "primary key".to_owned() } else { String::new() }).collect(),
        ..HeaderMeta::default()
    };
    let source = GridSource { header_meta: Some(header_meta), ..GridSource::new(wide(40)) };
    let mut m = mount_with(cx, source, 600., 500.);
    m.click("grid-goto");
    assert!(m.has("grid-goto-popover"));
    assert_eq!(m.bounds("grid-goto-popover").size.width, px(224.), "w-56");
    // All 40 columns, in order.
    let matches = |m: &mut Mounted| {
        let grid = m.grid.clone();
        m.cx.update(|_, cx| grid.read(cx).go_to_column_matches(cx).iter().map(|c| c.index).collect::<Vec<_>>())
    };
    assert_eq!(matches(&mut m).len(), 40);
    // The comment is searched too.
    search(&mut m, "primary");
    assert_eq!(matches(&mut m), [3]);
    search(&mut m, "c25");
    assert_eq!(matches(&mut m), [25]);
    search(&mut m, "no such column");
    assert!(matches(&mut m).is_empty());
    assert!(m.has("grid-goto-popover"));

    // Arrows wrap and Enter picks the highlighted one.
    search(&mut m, "c3");
    let hits = matches(&mut m);
    assert!(hits.len() > 1, "c3, c30..c39 and more: {hits:?}");
    let grid = m.grid.clone();
    m.cx.update(|_, cx| assert_eq!(grid.read(cx).go_to_column_selected(), 0));
    let window_key = |m: &mut Mounted, key: &'static str| {
        let grid = m.grid.clone();
        m.cx.update(|window, cx| grid.update(cx, |grid, cx| grid.go_to_column_key(key, window, cx)))
    };
    assert!(window_key(&mut m, "up"));
    m.cx.update(|_, cx| assert_eq!(grid.read(cx).go_to_column_selected(), hits.len() - 1, "ArrowUp wraps to the last"));
    assert!(window_key(&mut m, "down"));
    // The first match (c3) sits inside the viewport, so Vue's centring clamps to 0: go back to the
    // last match (c39) to see the body scroll.
    assert!(window_key(&mut m, "up"));
    assert!(window_key(&mut m, "enter"));
    m.settle();
    assert!(!m.has("grid-goto-popover"), "picking closes the popover");
    let left = m.cx.update(|_, cx| f32::from(grid.read(cx).table().read(cx).horizontal_scroll_handle.offset().x));
    assert!(left < 0., "the body scrolled to the first match: {left}");

    // A hidden column is shown first (`scrollToColumnIndex`).
    m.grid(|grid, cx| grid.toggle_column_visibility(25, cx));
    assert!(!m.visible().contains(&25));
    m.grid(|grid, cx| grid.scroll_to_column(25, cx));
    assert!(m.visible().contains(&25));
    let left = m.cx.update(|_, cx| f32::from(grid.read(cx).table().read(cx).horizontal_scroll_handle.offset().x));
    assert!(left < 0.);
}

#[gpui_kit::test]
fn columns_popover_hide_invert_reset_show_all(cx: &mut TestAppContext) {
    let mut m = mount(cx, wide(5), 1200.);
    m.click("grid-columns");
    assert!(m.has("grid-columns-popover"));
    assert_eq!(m.bounds("grid-columns-popover").size.width, px(288.), "w-72");
    for position in 0..5 {
        // gpui snaps fractional layout positions to device pixels, so a row may measure 27.5.
        let height = m.bounds(&format!("grid-columns-row-{position}")).size.height;
        assert!((height - px(28.)).abs() <= px(0.5), "row {position}: {height:?}");
    }
    // Hide c1 and c3.
    m.click("grid-columns-toggle-1");
    m.click("grid-columns-toggle-3");
    assert_eq!(m.visible(), [0, 2, 4]);
    // Invert: the hidden become visible and the visible hidden.
    m.click("grid-columns-invert");
    assert_eq!(m.visible(), [1, 3]);
    // Show all.
    m.click("grid-columns-show-all");
    assert_eq!(m.visible(), [0, 1, 2, 3, 4]);
    // A custom order, then Reset.
    m.grid(|grid, cx| grid.move_displayable_column(0, 2, cx));
    assert_eq!(m.visible(), [1, 2, 0, 3, 4]);
    m.click("grid-columns-reset");
    assert_eq!(m.visible(), [0, 1, 2, 3, 4]);
    // The last visible column cannot be hidden.
    for column in 0..4 {
        m.grid(|grid, cx| grid.toggle_column_visibility(column, cx));
    }
    m.grid(|grid, cx| grid.toggle_column_visibility(4, cx));
    assert_eq!(m.visible(), [4]);
}

#[gpui_kit::test]
fn columns_popover_drag_reorders(cx: &mut TestAppContext) {
    let mut m = mount(cx, wide(5), 1200.);
    m.click("grid-columns");
    let grip = m.bounds("grid-columns-grip-0").center();
    let row2 = m.bounds("grid-columns-row-2");
    let target = gpui_kit::point(grip.x, row2.bottom() - px(4.));
    m.cx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
    m.cx.simulate_mouse_move(target, MouseButton::Left, Modifiers::none());
    m.settle();
    assert!(m.has("grid-columns-popover"));
    m.cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    m.settle();
    assert_eq!(m.visible(), [1, 2, 0, 3, 4], "c0 dropped after c2");
}

#[gpui_kit::test]
fn columns_layout_persists_per_scope(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let services = services::open(AppPaths::at(dir.path().join("data"))).expect("services");
    let rt = services::runtime().unwrap();
    let settings = SettingsStore::open(services.storage.clone(), rt).expect("settings");
    cx.update(|cx| {
        cx.set_global(services);
        cx.set_global(settings);
    });
    let scope = |sql: &str, columns: &[String]| {
        scope_key(&LayoutScope {
            connection_id: "c1",
            database: "db",
            schema: "",
            context: "results",
            table_schema: "",
            table_name: "",
            sql,
            columns,
            source_columns: &[],
        })
    };
    let result = wide(4);
    let columns = result.columns.clone();
    let source = |sql: &str| GridSource { layout_scope: Some(scope(sql, &columns)), ..GridSource::new(result.clone()) };

    let mut first = mount_with(cx, source("select * from a"), 1200., 500.);
    first.grid(|grid, cx| {
        grid.toggle_column_visibility(1, cx);
        grid.move_displayable_column(0, 3, cx);
    });
    assert_eq!(first.visible(), [2, 3, 0]);

    // The same statement again (a re-mount) restores it; another statement does not.
    let mut again = mount_with(cx, source("select  *\nfrom a"), 1200., 500.);
    again.settle();
    assert_eq!(again.visible(), [2, 3, 0], "whitespace-insensitive scope: the layout comes back");
    let mut other = mount_with(cx, source("select * from b"), 1200., 500.);
    other.settle();
    assert_eq!(other.visible(), [0, 1, 2, 3], "a different SQL has its own layout");
}

/// B4: a set without columns draws neither the topbar nor the table (`DG:11531`).
#[gpui_kit::test]
fn no_toolbar_without_columns(cx: &mut TestAppContext) {
    let mut m = mount(cx, compact(json!({"columns": [], "column_types": [], "rows": []})), 1200.);
    assert!(!m.has("grid-toolbar"));
}

/// P3.4 Task 9, `DG:8797-8802`: `Mod+Shift+D` asks for the structure editor only in a table-data grid
/// of a dialect that can edit structure, and only with the grid itself focused; a query result's grid
/// and a dialect without structure editing ignore it.
#[gpui_kit::test]
fn edit_table_structure_shortcut_is_table_data_only(cx: &mut TestAppContext) {
    use dbx_core::models::connection::DatabaseType;

    let asked = |cx: &mut TestAppContext, context: GridContext, db: DatabaseType| -> usize {
        let source = GridSource { context, db_type: Some(db), ..GridSource::new(wide(3)) };
        let mut m = mount_with(cx, source, 1200., 500.);
        let count: Rc<RefCell<usize>> = Rc::default();
        let sink = count.clone();
        m.cx.update(|_, cx| {
            cx.subscribe(&m.grid, move |_, event: &DataGridEvent, _| {
                if matches!(event, DataGridEvent::EditTableStructure) {
                    *sink.borrow_mut() += 1;
                }
            })
            .detach()
        });
        let grid = m.grid.clone();
        m.cx.update(|window, cx| {
            let focus = grid.read(cx).focus.clone();
            window.focus(&focus, cx);
        });
        m.cx.simulate_keystrokes("secondary-shift-d");
        m.settle();
        let asked = *count.borrow();
        asked
    };
    assert_eq!(asked(cx, GridContext::TableData, DatabaseType::Sqlite), 1, "a table-data grid");
    assert_eq!(asked(cx, GridContext::Results, DatabaseType::Sqlite), 0, "query results are not a table");
    assert_eq!(asked(cx, GridContext::TableData, DatabaseType::InfluxDb), 0, "no structure editing");
}

// ---------------------------------------------------------------- B2: Go to column parity

fn lookup(m: &mut Mounted) -> Vec<usize> {
    let grid = m.grid.clone();
    m.cx.update(|_, cx| grid.read(cx).go_to_column_matches(cx).iter().map(|c| c.index).collect())
}

fn highlighted(m: &mut Mounted) -> Option<usize> {
    let grid = m.grid.clone();
    m.cx.update(|_, cx| grid.read(cx).table().read(cx).delegate().marks.highlighted_column)
}

/// `identifierMatchScore`'s pinyin branch: an ASCII query matches a Han name by its initials
/// (`lib/sql/identifierSearch.ts:20-31`).
#[gpui_kit::test]
fn go_to_column_matches_han_by_pinyin_initials(cx: &mut TestAppContext) {
    let result = compact(json!({
        "columns": ["总租金", "name", "租户"],
        "column_types": ["text", "text", "text"],
        "rows": [["a", "b", "c"]],
    }));
    let mut m = mount_with(cx, GridSource::new(result), 600., 500.);
    m.click("grid-goto");
    search(&mut m, "zzj");
    assert_eq!(lookup(&mut m), [0], "总租金 = zzj");
    search(&mut m, "zj");
    assert_eq!(lookup(&mut m), [0], "an ordered subsequence of the initials");
    search(&mut m, "zh");
    assert_eq!(lookup(&mut m), [2], "租户 = zh");
    search(&mut m, "q");
    assert!(lookup(&mut m).is_empty());
}

/// `buildDataGridColumnLookupItems` carries `sourceColumns[index]` and the search matches it
/// (`dataGridColumnLookup.ts:44-58`).
#[gpui_kit::test]
fn go_to_column_matches_the_source_column_name(cx: &mut TestAppContext) {
    use crate::grid::edit::state::EditTarget;
    use crate::table_data::TableMeta;
    let result = compact(json!({
        "columns": ["label", "n"],
        "column_types": ["text", "int4"],
        "rows": [["a", 1]],
    }));
    let meta = Arc::new(TableMeta {
        catalog: None,
        database: "d".into(),
        schema: None,
        table_name: "t".into(),
        table_type: "TABLE".into(),
        columns: Vec::new(),
        indexes: Vec::new(),
        primary_keys: Vec::new(),
    });
    let target = EditTarget::new(
        meta,
        None,
        None,
        None,
        "c1".into(),
        &result.columns,
        Some(vec![Some("customer_name".into()), None]),
        true,
        true,
    );
    let source = GridSource { edit: Some(target), ..GridSource::new(result) };
    let mut m = mount_with(cx, source, 600., 500.);
    m.click("grid-goto");
    search(&mut m, "customer");
    assert_eq!(lookup(&mut m), [0], "label is found by its source column");
    let items = m.cx.update(|_, cx| m.grid.read(cx).column_lookup_items());
    assert_eq!(items[0].source_name.as_deref(), Some("customer_name"));
    assert_eq!(items[1].source_name, None);
}

/// `highlightedColumnIndex` is set by the jump and cleared 1.4 s later (`DG:2166-2170`); a second
/// jump restarts the timer.
#[gpui_kit::test]
fn go_to_column_highlights_the_header_for_1400ms(cx: &mut TestAppContext) {
    let mut m = mount_with(cx, GridSource::new(wide(40)), 600., 500.);
    assert_eq!(highlighted(&mut m), None);
    m.grid(|grid, cx| grid.scroll_to_column(25, cx));
    assert_eq!(highlighted(&mut m), Some(25));
    // The header paints as selected while it lasts.
    let selected = |m: &mut Mounted, display: usize| {
        let grid = m.grid.clone();
        m.cx.update(|_, cx| {
            let theme = crate::theme::DbxTheme::get(cx);
            let table = grid.read(cx).table().clone();
            table.update(cx, |table, cx| table.delegate_mut().header_cell(display, &theme, cx).selected)
        })
    };
    assert!(selected(&mut m, 25));
    assert!(!selected(&mut m, 24));
    m.cx.executor().advance_clock(Duration::from_millis(1000));
    m.settle();
    m.grid(|grid, cx| grid.scroll_to_column(30, cx));
    assert_eq!(highlighted(&mut m), Some(30), "a new jump moves the highlight");
    m.cx.executor().advance_clock(Duration::from_millis(1000));
    m.settle();
    assert_eq!(highlighted(&mut m), Some(30), "the first jump's timer must not clear the second");
    m.cx.executor().advance_clock(Duration::from_millis(500));
    m.settle();
    assert_eq!(highlighted(&mut m), None, "1.4 s after the last jump");
    assert!(!selected(&mut m, 30));
}

/// Go to column with frozen columns: GPUI draws them outside the scrolling content, so the offset
/// counts only the non-frozen columns before the target (the first fix round, I2).
#[gpui_kit::test]
fn go_to_column_with_frozen_columns_centres_in_the_scrolling_region(cx: &mut TestAppContext) {
    let mut m = mount_with(cx, GridSource::new(wide(40)), 600., 500.);
    m.grid(|grid, cx| grid.edit_columns(cx, |columns| columns.set_frozen(2)));
    let target = 30;
    m.grid(|grid, cx| grid.scroll_to_column(target, cx));
    let grid = m.grid.clone();
    let (left, expected) = m.cx.update(|_, cx| {
        let scale = crate::workspace::metrics::rem_scale(cx);
        let grid = grid.read(cx);
        let handle = grid.table().read(cx).horizontal_scroll_handle.clone();
        let columns = grid.columns();
        let visible = columns.visible();
        let position = visible.iter().position(|col| *col == target).expect("visible");
        let before: f32 = visible[2..position].iter().map(|col| columns.width(*col)).sum();
        let viewport = f32::from(handle.bounds().size.width) / scale;
        let expected = before - viewport / 2. + columns.width(target) / 2.;
        (-f32::from(handle.offset().x) / scale, expected)
    });
    assert!(expected > 0., "the target is off-screen to start with");
    assert!((left - expected).abs() < 1., "scrolled {left}, the centring offset is {expected}");
    // A frozen column is always in view: no scroll.
    m.grid(|grid, cx| grid.scroll_to_column(0, cx));
    let after = m.cx.update(|_, cx| f32::from(grid.read(cx).table().read(cx).horizontal_scroll_handle.offset().x));
    assert!((-after / m.cx.update(|_, cx| crate::workspace::metrics::rem_scale(cx)) - left).abs() < 1.);
}

/// The header row is the `--background` shell and each header cell paints its own `grid.header`
/// fill (`DataGrid.vue:13703-13707`): read the painted quads, not the token (the first fix round,
/// M9). A cell that lost its fill would show the shell colour; a shell that lost its colour would
/// show the header fill right of the last column.
#[gpui_kit::test]
fn header_cells_paint_their_fill_and_the_shell_keeps_the_background(cx: &mut TestAppContext) {
    let mut m = mount_with(cx, GridSource::new(wide(2)), 900., 400.);
    let (fill, shell, scale) = m.cx.update(|window, cx| {
        let theme = crate::theme::DbxTheme::get(cx);
        (gpui_kit::Hsla::from(theme.grid.header), gpui_kit::Hsla::from(theme.background), window.scale_factor())
    });
    assert_ne!(fill, shell, "the two colours differ, or the test says nothing");
    let quads = m.cx.update(|window, _| window.painted_quads());
    let top_color_at = |at: gpui_kit::Point<Pixels>| {
        quads
            .iter()
            .filter(|quad| {
                let b = &quad.bounds;
                let (x, y) = (f32::from(at.x) * scale, f32::from(at.y) * scale);
                x >= b.origin.x.0
                    && x < b.origin.x.0 + b.size.width.0
                    && y >= b.origin.y.0
                    && y < b.origin.y.0 + b.size.height.0
            })
            .filter_map(|quad| quad.background.as_solid().map(|color| (quad.order, color)))
            .filter(|(_, color)| color.a > 0.)
            .max_by_key(|(order, _)| *order)
            .map(|(_, color)| color)
    };
    let close = |a: gpui_kit::Hsla, b: gpui_kit::Hsla| {
        (a.h - b.h).abs() < 0.01 && (a.s - b.s).abs() < 0.01 && (a.l - b.l).abs() < 0.01 && (a.a - b.a).abs() < 0.01
    };
    let cell = m.bounds("grid-th-0");
    let inside = gpui_kit::point(cell.left() + px(40.), cell.center().y);
    let painted = top_color_at(inside).expect("something paints the header cell");
    assert!(close(painted, fill), "the header cell paints grid.header: {painted:?} vs {fill:?}");
    // Right of the last column, in the header row: the shell.
    let last = m.bounds("grid-th-1");
    let beyond = gpui_kit::point(last.right() + px(120.), last.center().y);
    let painted = top_color_at(beyond).expect("something paints the shell");
    assert!(close(painted, shell), "the empty header row is the shell: {painted:?} vs {shell:?}");
}
