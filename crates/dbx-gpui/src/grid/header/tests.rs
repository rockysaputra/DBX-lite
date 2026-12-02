//! Header tests (Task 5): layout px against `DataGridColumnHeader.vue` / `DataGrid.vue`, the
//! dropdowns, resize, freeze, reorder, copy and the tooltip rows.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::table::{ColumnFixed, TableDelegate as _};
use gpui_kit::{
    div, px, size, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton, Pixels, Render, TestAppContext,
    VisualTestContext, Window,
};
use serde_json::{json, Value};

use super::*;
use crate::grid::compact::CompactResult;
use crate::grid::data_grid::{GridSource, HeaderMeta};
use crate::grid::sort::SortMode;
use crate::grid::widths::COL_MIN_WIDTH;
use crate::grid::TypeKind;
use crate::settings::editor::{EditorSettingsView, Platform};

fn compact(value: Value) -> Arc<CompactResult> {
    let mut value = value;
    value["affected_rows"] = json!(0);
    value["execution_time_ms"] = json!(1);
    let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
    Arc::new(CompactResult::from(result))
}

/// `id integer`, `name text`, `note text`; ids 3, 1, 2.
fn three() -> Arc<CompactResult> {
    compact(json!({
        "columns": ["id", "name", "note"],
        "column_types": ["integer", "text", "text"],
        "rows": [[3, "c", "x"], [1, "a", "y"], [2, "b", null]],
    }))
}

struct Host(Entity<DataGrid>, Entity<crate::connection_dialog::overlay::OverlayHost>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone()).child(self.1.clone())
    }
}

struct Mounted {
    grid: Entity<DataGrid>,
    cx: VisualTestContext,
}

impl Mounted {
    fn bounds(&mut self, selector: &str) -> Bounds<Pixels> {
        self.try_bounds(selector).unwrap_or_else(|| panic!("no element {selector}"))
    }

    fn try_bounds(&mut self, selector: &str) -> Option<Bounds<Pixels>> {
        let owned = selector.to_string();
        self.cx.debug_bounds(Box::leak(owned.into_boxed_str()))
    }

    fn header(&mut self, display: usize) -> HeaderCell {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| {
            let theme = DbxTheme::get(cx);
            let table = grid.read(cx).table().clone();
            table.update(cx, |table, cx| table.delegate_mut().header_cell(display, &theme, cx))
        })
    }

    fn width(&mut self, actual: usize) -> f32 {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| grid.read(cx).columns().width(actual))
    }

    fn visible(&mut self) -> Vec<usize> {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| grid.read(cx).columns().visible().to_vec())
    }

    fn text(&mut self, row: usize, col: usize) -> String {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| grid.read(cx).table().read(cx).delegate().cell_text_at(row, col).to_string())
    }

    fn act(&mut self, action: GridMenuAction) {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.run_header_action(action, cx)));
        self.cx.run_until_parked();
    }

    fn right_click(&mut self, selector: &str) {
        let at = self.bounds(selector).center();
        self.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
        self.cx.run_until_parked();
        self.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
        self.cx.run_until_parked();
    }

    fn click(&mut self, selector: &str) {
        let at = self.bounds(selector).center();
        self.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        self.cx.run_until_parked();
        self.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
        self.cx.run_until_parked();
    }

    fn clipboard(&mut self) -> Option<String> {
        self.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
    }
}

fn mount(cx: &mut TestAppContext, source: GridSource, settings: Option<Value>) -> Mounted {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        if let Some(settings) = &settings {
            cx.set_global(EditorSettingsView::from_stored(Some(settings), Platform::current()));
        }
    });
    let slot: Rc<RefCell<Option<Entity<DataGrid>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        crate::theme::apply_dark(false, window, cx);
        let grid = cx.new(|cx| DataGrid::new(source, window, cx));
        *out.borrow_mut() = Some(grid.clone());
        let overlay = crate::connection_dialog::overlay::OverlayHost::install(window, cx);
        let host = cx.new(|_| Host(grid, overlay));
        gpui_kit::component::Root::new(host, window, cx)
    });
    let grid = slot.borrow_mut().take().expect("grid");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    // `in_window` (the copy dialog) runs through the active window.
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1000.), px(600.)));
    cx.run_until_parked();
    Mounted { grid, cx }
}

fn meta() -> HeaderMeta {
    HeaderMeta {
        comments: vec!["primary id".into(), String::new(), String::new()],
        index_kinds: vec![Some(IndexKind::Primary), None, Some(IndexKind::Unique)],
        nullable: vec![Some(false), Some(true), None],
        full_types: vec!["int4".into(), String::new(), String::new()],
    }
}

/// `DataGridColumnHeader.vue` `py-1.5` + `leading-4` + two `h-3` lines = 52, the type and the
/// comment line both coming from `HeaderMeta` (the 28 / 40 cases are `delegate.rs` tests).
#[gpui_kit::test]
fn header_heights_28_40_52(cx: &mut TestAppContext) {
    let mut source = GridSource::new(compact(json!({ "columns": ["a"], "column_types": [""], "rows": [[1]] })));
    source.header_meta = Some(HeaderMeta {
        comments: vec!["the a".into()],
        full_types: vec!["varchar(20)".into()],
        ..HeaderMeta::default()
    });
    let mut m = mount(cx, source, None);
    assert_eq!(m.bounds("grid-th-0").size.height, px(52.));
    assert_eq!(m.bounds("grid-th-type-0").size.height, px(12.));
    assert_eq!(m.bounds("grid-th-comment-0").size.height, px(12.));
    assert_eq!(m.header(0).type_text, "varchar(20)", "the metadata type wins (`resolveHeaderColumnType`)");
}

/// `px-2`: the name starts 8 px into the cell, 6 px below its top (`py-1.5`).
#[gpui_kit::test]
fn header_name_inset_8px(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridSource::new(three()), None);
    let (cell, name) = (m.bounds("grid-th-1"), m.bounds("grid-th-name-1"));
    assert_eq!(name.left() - cell.left(), px(8.));
    assert_eq!(name.top() - cell.top(), px(6.));
    assert_eq!(name.size.height, px(16.));
}

/// The sort button is 16 × 16, 4 px right of the name column (`gap-1`), then the chevron; the
/// actions end 8 px before the cell's right edge (`px-2`).
#[gpui_kit::test]
fn sort_button_16px_right_of_name(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridSource::new(three()), None);
    let (cell, trigger, sort, chevron) = (
        m.bounds("grid-th-1"),
        m.bounds("grid-th-trigger-1"),
        m.bounds("grid-th-sort-1"),
        m.bounds("grid-th-chevron-1"),
    );
    assert_eq!(sort.size, size(px(16.), px(16.)));
    assert_eq!(sort.left() - trigger.right(), px(4.));
    assert_eq!(chevron.left() - sort.right(), px(4.));
    assert_eq!(cell.right() - chevron.right(), px(8.) + px(1.), "8 px padding plus the 1 px border");
    // Idle: no sort, ArrowUpDown; sorted: the direction.
    assert_eq!(m.header(1).sort, None);
    let grid = m.grid.clone();
    m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.apply_sort(1, Some(SortDir::Desc), SortMode::Local, cx)));
    m.cx.run_until_parked();
    assert_eq!(m.header(1).sort, Some(SortDir::Desc));
    assert_eq!(m.header(0).sort, None);
}

/// `KeyRound h-3 w-3 text-orange-500` left of the name, 8 px into the cell, `gap-1` before the name.
#[gpui_kit::test]
fn index_icon_12px_left_of_name_with_orange_key(cx: &mut TestAppContext) {
    let mut source = GridSource::new(three());
    source.header_meta = Some(meta());
    let mut m = mount(cx, source, None);
    let (cell, icon, trigger) = (m.bounds("grid-th-0"), m.bounds("grid-th-index-0"), m.bounds("grid-th-trigger-0"));
    assert_eq!(icon.size, size(px(12.), px(12.)));
    assert_eq!(icon.left() - cell.left(), px(8.));
    assert_eq!(trigger.left() - icon.right(), px(4.));
    assert_eq!(m.header(0).index, Some(IndexKind::Primary));
    assert_eq!((index_icon(IndexKind::Primary), index_color(IndexKind::Primary)), (IconName::KeyRound, rgb(0xff6900)));
    assert_eq!((index_icon(IndexKind::Unique), index_color(IndexKind::Unique)), (IconName::Hash, rgb(0xfb2c36)));
    assert!(m.try_bounds("grid-th-index-1").is_none());
    // Off with `showIndexIndicatorsInHeader: false`.
    let mut source = GridSource::new(three());
    source.header_meta = Some(meta());
    let mut off = mount(cx, source, Some(json!({ "showIndexIndicatorsInHeader": false })));
    assert!(off.try_bounds("grid-th-index-0").is_none());
}

/// `compactColumnHeaderActions` off: no chevron; the formatter and local-filter buttons show.
#[gpui_kit::test]
fn chevron_hidden_when_compact_actions_off(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridSource::new(three()), Some(json!({ "compactColumnHeaderActions": false })));
    assert!(m.try_bounds("grid-th-chevron-0").is_none());
    let (sort, formatter, filter) =
        (m.bounds("grid-th-sort-0"), m.bounds("grid-th-formatter-0"), m.bounds("grid-th-filter-0"));
    assert_eq!(formatter.size, size(px(16.), px(16.)));
    assert_eq!(formatter.left() - sort.right(), px(4.));
    assert_eq!(filter.left() - formatter.right(), px(4.));
    // The settings global outlives the first mount: set the default explicitly.
    let mut on = mount(cx, GridSource::new(three()), Some(json!({ "compactColumnHeaderActions": true })));
    assert!(on.try_bounds("grid-th-chevron-0").is_some());
    assert!(on.try_bounds("grid-th-formatter-0").is_none());
}

/// B3: with `compactColumnHeaderActions` off the Filter button is the popover trigger
/// (`DataGridColumnFilterPopover.vue:55-58`, `handleLocalFilterOpenChange` `DG:1371-1377`): a click
/// opens the local filter on its column, a second click closes it, and an active filter
/// highlights it (`props.active`). The compact chevron highlights too (`DG:12181`).
#[gpui_kit::test]
fn non_compact_filter_button_toggles_popover_and_highlights(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridSource::new(three()), Some(json!({ "compactColumnHeaderActions": false })));
    assert!(!m.header(1).filter_active);
    m.click("grid-th-filter-1");
    let grid = m.grid.clone();
    let open = |m: &mut Mounted| m.cx.update(|_, cx| grid.read(cx).column_filter().map(|popover| popover.column));
    assert_eq!(open(&mut m), Some(1));
    m.click("grid-th-filter-1");
    assert_eq!(open(&mut m), None);

    m.click("grid-th-filter-1");
    let g = m.grid.clone();
    m.cx.update(|_, cx| {
        g.update(cx, |grid, cx| {
            grid.toggle_all_local_filter_options(cx);
            grid.toggle_local_filter_value("str:a", cx);
            grid.apply_local_filter(cx);
        })
    });
    m.cx.run_until_parked();
    assert!(m.header(1).filter_active);
    assert!(!m.header(0).filter_active);

    let mut compact = mount(cx, GridSource::new(three()), None);
    let g = compact.grid.clone();
    compact.cx.update(|window, cx| {
        g.update(cx, |grid, cx| {
            grid.open_local_filter(1, false, Bounds::default(), window, cx);
            grid.toggle_all_local_filter_options(cx);
            grid.toggle_local_filter_value("str:a", cx);
            grid.apply_local_filter(cx);
        })
    });
    compact.cx.run_until_parked();
    assert!(compact.header(1).filter_active);
}

/// B5: `localFilterSummaries` is a cached `computed` (`CF:108-124`); repeated frames reuse the
/// summary and a filter change rebuilds it.
#[gpui_kit::test]
fn filter_summary_is_cached_until_the_filters_change(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridSource::new(three()), None);
    let g = m.grid.clone();
    let filter = |m: &mut Mounted, keys: &'static [&'static str]| {
        let g = g.clone();
        m.cx.update(|window, cx| {
            g.update(cx, |grid, cx| {
                grid.open_local_filter(1, false, Bounds::default(), window, cx);
                // The draft starts with every value (no filter) or the applied ones.
                if grid.column_filter().is_some_and(|popover| popover.values.len() == 3) {
                    grid.toggle_all_local_filter_options(cx);
                }
                for key in keys {
                    grid.toggle_local_filter_value(key, cx);
                }
                grid.apply_local_filter(cx);
            })
        });
        m.cx.run_until_parked();
    };
    filter(&mut m, &["str:a"]);
    let summaries = |m: &mut Mounted| {
        let g = g.clone();
        m.cx.update(|_, cx| {
            let grid = g.read(cx);
            (grid.local_filter_summaries(cx), grid.filter_summary_builds())
        })
    };
    let (first, builds) = summaries(&mut m);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].values, vec!["a".to_string()]);
    for _ in 0..3 {
        let (again, after) = summaries(&mut m);
        assert_eq!(again, first);
        assert_eq!(after, builds, "no rebuild while nothing changed");
    }
    filter(&mut m, &["str:b"]);
    let (next, after) = summaries(&mut m);
    assert_eq!(after, builds + 1);
    assert_eq!(next[0].values, vec!["a".to_string(), "b".to_string()]);
}

/// `columnWidthDensity === "compact"`: the actions stack (`flex-col !gap-0`).
#[gpui_kit::test]
fn compact_density_stacks_actions(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridSource::new(three()), Some(json!({ "columnWidthDensity": "compact" })));
    let (sort, chevron) = (m.bounds("grid-th-sort-0"), m.bounds("grid-th-chevron-0"));
    assert_eq!(sort.left(), chevron.left());
    assert_eq!(chevron.top(), sort.bottom());
}

/// The header type line is always coloured (`typeColorClass`); cells only with `colorizeDataGridCellTypes`.
#[gpui_kit::test]
fn type_line_coloured_even_when_cells_are_not(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridSource::new(three()), None);
    let header = m.header(0);
    let grid = m.grid.clone();
    let (cell_color, theme) = m.cx.update(|_, cx| {
        let theme = DbxTheme::get(cx);
        (grid.read(cx).table().read(cx).delegate().cell_paint(0, 0, &theme).text_color, theme)
    });
    assert_eq!(header.type_text, "int");
    assert_eq!(header.type_color, theme.grid.type_fg[TypeKind::Integer as usize]);
    assert_eq!(cell_color, theme.foreground);
    // An unknown type is muted.
    let mut untyped = mount(
        cx,
        GridSource::new(compact(json!({ "columns": ["x"], "column_types": ["geheim"], "rows": [[1]] }))),
        None,
    );
    let theme = untyped.cx.update(|_, cx| DbxTheme::get(cx));
    assert_eq!(untyped.header(0).type_color, theme.muted_foreground);
}

/// `w-1.5` at the right edge; a drag never goes below 60 (`resizeDataGridColumnWidth`); a
/// double click auto-fits (`autoFitColumn`); both mark the column user-sized.
#[gpui_kit::test]
fn resize_handle_6px_min_60_double_click_autofits(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridSource::new(three()), None);
    let (cell, handle) = (m.bounds("grid-th-1"), m.bounds("grid-th-resize-1"));
    assert_eq!(handle.size.width, px(6.));
    assert_eq!(handle.right(), cell.right() - px(1.), "inside the 1 px border");
    let start = handle.center();
    let before = m.width(1);
    m.cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    m.cx.run_until_parked();
    m.cx.simulate_mouse_move(start + gpui_kit::point(px(40.), px(0.)), MouseButton::Left, Modifiers::default());
    m.cx.run_until_parked();
    assert_eq!(m.width(1), before + 40.);
    m.cx.simulate_mouse_move(start - gpui_kit::point(px(500.), px(0.)), MouseButton::Left, Modifiers::default());
    m.cx.run_until_parked();
    m.cx.simulate_mouse_up(start - gpui_kit::point(px(500.), px(0.)), MouseButton::Left, Modifiers::default());
    m.cx.run_until_parked();
    assert_eq!(m.width(1), COL_MIN_WIDTH);
    let grid = m.grid.clone();
    assert!(m.cx.update(|_, cx| grid.read(cx).columns().is_user_sized(1)));
    // Double click: the width the values need again.
    let handle = m.bounds("grid-th-resize-1").center();
    m.cx.simulate_event(gpui_kit::MouseDownEvent {
        position: handle,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    m.cx.simulate_mouse_up(handle, MouseButton::Left, Modifiers::default());
    m.cx.run_until_parked();
    assert!(m.width(1) >= COL_MIN_WIDTH);
    assert!(m.cx.update(|_, cx| grid.read(cx).columns().is_user_sized(1)));
}

/// Freeze to This Column pins display columns 0..=1 (`Column::fixed_left`), draws the 2 px
/// separator, and saves the count for the layout scope.
#[gpui_kit::test]
fn freeze_to_column_pins_and_persists(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let services = crate::services::open(crate::app_paths::AppPaths::at(dir.path().join("data"))).expect("services");
    let rt = crate::services::runtime().unwrap();
    let settings = crate::settings::SettingsStore::open(services.storage.clone(), rt).expect("settings");
    cx.update(|cx| {
        cx.set_global(services);
        cx.set_global(settings);
    });
    let mut source = GridSource::new(three());
    source.layout_scope = Some("t5-freeze".into());
    let mut m = mount(cx, source, None);
    m.right_click("grid-th-1");
    m.act(GridMenuAction::FreezeToColumn);
    let grid = m.grid.clone();
    let (frozen, fixed) = m.cx.update(|_, cx| {
        let grid = grid.read(cx);
        let delegate = grid.table().read(cx).delegate();
        let fixed: Vec<bool> = (0..4).map(|ix| delegate.column(ix, cx).fixed == Some(ColumnFixed::Left)).collect();
        (grid.columns().frozen(), fixed)
    });
    assert_eq!(frozen, 2);
    assert_eq!(fixed, [true, true, true, false], "gutter + two frozen columns");
    assert!(m.try_bounds("grid-frozen-separator-0").is_some());
    assert_eq!(m.header(1).frozen_separator, true);
    assert!(m.header(0).frozen && !m.header(0).frozen_separator && !m.header(2).frozen);
    let saved = m.cx.update(|_, cx| crate::grid::layout_store::load_frozen("t5-freeze", cx));
    assert_eq!(m.cx.foreground_executor().block_test(saved), 2);
    // Unfreeze restores and saves 0.
    m.act(GridMenuAction::Unfreeze);
    assert_eq!(m.cx.update(|_, cx| grid.read(cx).columns().frozen()), 0);
}

/// A header drag moves the column in the model (`moveVisibleColumnIndex`) and the table.
#[gpui_kit::test]
fn drag_reorder_updates_model_and_layout(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridSource::new(three()), None);
    let from = m.bounds("grid-th-trigger-0").center();
    let target = m.bounds("grid-th-2");
    let to = gpui_kit::point(target.right() - px(4.), target.center().y);
    m.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    m.cx.run_until_parked();
    for step in 1..=10 {
        let x = from.x + (to.x - from.x) * (step as f32 / 10.);
        m.cx.simulate_mouse_move(gpui_kit::point(x, from.y), MouseButton::Left, Modifiers::default());
        m.cx.run_until_parked();
    }
    m.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    m.cx.run_until_parked();
    assert_eq!(m.visible(), [1, 2, 0]);
    assert_eq!(m.text(0, 2), "3", "the cells follow the model");
    // The same move, applied directly, persists the order keys.
    let grid = m.grid.clone();
    m.cx.update(|_, cx| grid.update(cx, |grid, cx| grid.move_display_column(2, 0, cx)));
    m.cx.run_until_parked();
    assert_eq!(m.visible(), [0, 1, 2]);
    assert!(!m.cx.update(|_, cx| grid.read(cx).columns().has_custom_order()));
}

/// Copy Column Name / Copy Column Names (`copyHeaderColumn`, `openCopyAllColumnNamesDialog`).
#[gpui_kit::test]
fn copy_column_names_writes_clipboard(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridSource::new(three()), None);
    m.right_click("grid-th-1");
    let grid = m.grid.clone();
    // The right-click selected the column (`onHeaderContext`).
    assert_eq!(
        m.cx.update(|_, cx| grid.read(cx).selection().selected_columns().iter().copied().collect::<Vec<_>>()),
        [1]
    );
    m.act(GridMenuAction::CopyColumnName);
    assert_eq!(m.clipboard().as_deref(), Some("name"));
    // `openCopyAllColumnNamesDialog` (`DG:9752`): Copy Column Names opens the dialog; its Copy
    // button writes the clipboard (tab separated by default).
    m.act(GridMenuAction::CopyColumnNames);
    assert!(m.try_bounds("copy-column-names-dialog").is_some(), "the dialog opens");
    assert_eq!(m.clipboard().as_deref(), Some("name"), "nothing is copied before the dialog confirms");
    m.click("copy-column-names-copy");
    assert_eq!(m.clipboard().as_deref(), Some("id\tname\tnote"));
    let toast = m.cx.update(|_, cx| crate::workspace::title_bar::Toast::message(cx));
    assert!(toast.is_some(), "grid.copied");
    // The menu rows (`DG:11298-11470`): no sort rows on a header.
    let keys: Vec<&str> = m.cx.update(|_, cx| grid.read(cx).header_menu_entries(1)).iter().map(|e| e.key).collect();
    assert_eq!(&keys[..3], ["grid.copyColumnName", "grid.copyColumnNames", "grid.openColumnDetailsDialog"]);
    assert!(!keys.contains(&"grid.sortCurrentPageAscending"));
}

/// The tooltip rows (`DGH:89-119`) without and with `HeaderMeta`.
#[gpui_kit::test]
fn tooltip_rows_match_vue(cx: &mut TestAppContext) {
    let mut plain = mount(cx, GridSource::new(three()), None);
    let tip = plain.header(0).tooltip.expect("tooltip");
    assert_eq!(tip.row_keys(), ["grid.columnName", "grid.columnType"]);
    assert_eq!(tip.column_type.map(|(text, _)| text.to_string()), Some("int".into()));
    let mut source = GridSource::new(three());
    source.header_meta = Some(meta());
    let mut with = mount(cx, source, None);
    let tip = with.header(0).tooltip.expect("tooltip");
    assert_eq!(
        tip.row_keys(),
        [
            "grid.columnName",
            "grid.columnType",
            "grid.columnComment",
            "structureEditor.nullable",
            "grid.tableInfoIndexes"
        ]
    );
    assert_eq!(
        tip.column_type.map(|(text, _)| text.to_string()),
        Some("int4".into()),
        "tooltipColumnType: the metadata type"
    );
    assert_eq!(tip.nullable, Some(false));
    let tip = with.header(1).tooltip.expect("tooltip");
    assert_eq!(tip.row_keys(), ["grid.columnName", "grid.columnType", "structureEditor.nullable"]);
}

/// The sort dropdown: the button opens it 4 px below, aligned to the button's right; a local
/// sort reorders the display through the permutation and selection/copy follow it.
#[gpui_kit::test]
fn sort_dropdown_sorts_the_current_page(cx: &mut TestAppContext) {
    let mut m = mount(cx, GridSource::new(three()), None);
    // A right-hand column has room for the panel: it opens 4 px below, right-aligned to the button.
    m.click("grid-th-sort-2");
    let (button, panel) = (m.bounds("grid-th-sort-2"), m.bounds("grid-header-dropdown"));
    assert_eq!(panel.top() - button.bottom(), px(4.));
    assert_eq!(panel.right(), button.right());
    m.click("grid-th-sort-2");
    assert!(m.try_bounds("grid-header-dropdown").is_none(), "the trigger toggles it closed");
    // Column 0 sits at the window's left: the panel is wider than the room left of the button's
    // right edge, so it is pushed in to the window margin (Radix collision handling in Vue).
    m.click("grid-th-sort-0");
    let (button, panel) = (m.bounds("grid-th-sort-0"), m.bounds("grid-header-dropdown"));
    assert_eq!(panel.top() - button.bottom(), px(4.));
    assert!(panel.size.width > button.right(), "{panel:?} {button:?}");
    assert_eq!(panel.left(), px(8.));
    let grid = m.grid.clone();
    let entries = m.cx.update(|_, cx| grid.read(cx).header_dropdown_entries());
    // Database sort rows are enabled since P2.6 Task 3 (they were R5-disabled before).
    assert_eq!(entries.iter().map(|e| e.enabled).collect::<Vec<_>>(), [true, true, true, true, false]);
    m.click("grid-header-dropdown-item-2");
    assert!(m.try_bounds("grid-header-dropdown").is_none());
    assert_eq!((m.text(0, 0), m.text(1, 0), m.text(2, 0)), ("1".into(), "2".into(), "3".into()));
    assert_eq!(m.cx.update(|_, cx| grid.read(cx).row_order().map(|o| o.to_vec())), Some(vec![1, 2, 0]));
    // Copy reads through the permutation.
    m.click("grid-td-0-1");
    m.cx.simulate_keystrokes("cmd-c");
    m.cx.run_until_parked();
    assert_eq!(m.clipboard().as_deref(), Some("a"));
    // Clear Sort restores the result order.
    m.click("grid-th-sort-0");
    m.click("grid-header-dropdown-item-4");
    assert_eq!(m.cx.update(|_, cx| grid.read(cx).row_order()), None);
    assert_eq!(m.text(0, 0), "3");
}
