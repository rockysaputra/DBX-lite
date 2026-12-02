//! Tests of the grid search bar (`Mod+F`) and the cell detail panel (P2.5 Task 9), plus the Task 7
//! copy-format test that needed the grid keys. Written, not run (the owner's rule); the checkpoint
//! run covers them.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{
    div, prelude::*, px, size, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton, Pixels, Render,
    TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

use super::cell_detail::{DetailTab, PanelLayout};
use super::delegate::over;
use super::search::{INPUT_HEIGHT, INPUT_WIDTH, SEARCH_DEBOUNCE};
use super::*;
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::theme::DbxTheme;

fn compact(value: Value) -> Arc<CompactResult> {
    let mut value = value;
    value["affected_rows"] = json!(0);
    value["execution_time_ms"] = json!(1);
    let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
    Arc::new(CompactResult::from(result))
}

/// `id` (integer), `name`, `note`: rows 0 and 3 hold "ali" in `name`, row 1 in `note`.
fn people() -> Arc<CompactResult> {
    compact(json!({
        "columns": ["id", "name", "note"],
        "column_types": ["integer", "text", "text"],
        "rows": [
            [1, "Alice", null],
            [2, "bob", "Alice's friend"],
            [3, "Carol", "none"],
            [4, "alicia", "x"],
            [5, "Dave", "y"],
            [6, "Eve", null],
        ],
    }))
}

/// A JSON string cell, a bytea cell and a long right-aligned integer column.
fn documents() -> Arc<CompactResult> {
    compact(json!({
        "columns": ["id", "doc", "blob"],
        "column_types": ["integer", "text", "bytea"],
        "rows": [[7, "{\"a\":[1,2]}", "0x48656c6c6f"], [8, "plain", "0x00ff"]],
    }))
}

struct Host(Entity<DataGrid>);

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

struct Mounted {
    grid: Entity<DataGrid>,
    cx: VisualTestContext,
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

    fn settle(&mut self) {
        for _ in 0..2 {
            self.cx.simulate_resize(size(px(1000.), px(600.)));
            self.cx.run_until_parked();
        }
    }

    fn grid<R>(&mut self, f: impl FnOnce(&mut DataGrid, &mut Window, &mut Context<DataGrid>) -> R) -> R {
        let grid = self.grid.clone();
        let out = self.cx.update(|window, cx| grid.update(cx, |grid, cx| f(grid, window, cx)));
        self.settle();
        out
    }

    fn read<R>(&mut self, f: impl FnOnce(&DataGrid, &gpui_kit::App) -> R) -> R {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| f(grid.read(cx), cx))
    }

    /// Types `text` in the box and lets the debounce run out.
    fn search(&mut self, text: &str) {
        self.grid(|grid, window, cx| grid.set_search_text(text, window, cx));
        self.cx.executor().advance_clock(SEARCH_DEBOUNCE * 2);
        self.settle();
    }

    fn delegate<R>(&mut self, f: impl FnOnce(&ResultGridDelegate, &DbxTheme) -> R) -> R {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| {
            let theme = DbxTheme::get(cx);
            f(grid.read(cx).table().read(cx).delegate(), &theme)
        })
    }

    fn click(&mut self, selector: &str, modifiers: Modifiers) {
        let at = self.bounds(selector).center();
        self.cx.simulate_mouse_down(at, MouseButton::Left, modifiers);
        self.cx.run_until_parked();
        self.cx.simulate_mouse_up(at, MouseButton::Left, modifiers);
        self.cx.run_until_parked();
    }
}

fn mount(cx: &mut TestAppContext, result: Arc<CompactResult>, stored: Value) -> Mounted {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(crate::i18n::I18n::new(crate::i18n::Locale::En));
        cx.set_global(EditorSettingsView::from_stored(Some(&stored), Platform::current()));
    });
    let slot: Rc<RefCell<Option<Entity<DataGrid>>>> = Rc::default();
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        crate::theme::apply_dark(false, window, cx);
        let grid = cx.new(|cx| DataGrid::new(GridSource::new(result), window, cx));
        *out.borrow_mut() = Some(grid.clone());
        let host = cx.new(|_| Host(grid));
        gpui_kit::component::Root::new(host, window, cx)
    });
    let grid = slot.borrow_mut().take().expect("grid");
    let cx = VisualTestContext::from_window(window.into(), cx);
    let mut m = Mounted { grid, cx };
    m.settle();
    m
}

fn mod_key(key: &str) -> String {
    format!("{}-{key}", if cfg!(target_os = "macos") { "cmd" } else { "ctrl" })
}

// ------------------------------------------------------------------------------------------ search

#[gpui_kit::test]
fn search_filter_mode_hides_non_matching_rows(cx: &mut TestAppContext) {
    let mut m = mount(cx, people(), json!({}));
    assert_eq!(m.read(|grid, _| grid.display_rows()), 6);
    m.search("ali");
    // "Alice" (row 0), "Alice's friend" (row 1) and "alicia" (row 3) match; bob's name does not,
    // but his note does, so the row stays (`data.some(...)`, `DG:4318`).
    assert_eq!(m.read(|grid, _| grid.display_rows()), 3);
    assert_eq!(m.read(|grid, _| grid.row_order().map(|order| order.to_vec())), Some(vec![0, 1, 3]));
    assert!(m.has("grid-rownum-2") && !m.has("grid-rownum-3"));
    assert_eq!(m.delegate(|d, _| d.cell_text_at(2, 1).to_string()), "alicia");
    // Clearing the text restores every row.
    m.search("");
    assert_eq!(m.read(|grid, _| grid.display_rows()), 6);
    assert_eq!(m.read(|grid, _| grid.row_order()), None);
}

#[gpui_kit::test]
fn search_highlight_mode_paints_matches(cx: &mut TestAppContext) {
    let mut m = mount(cx, people(), json!({ "dataGridSearchMode": "highlight" }));
    m.search("ali");
    assert_eq!(m.read(|grid, _| grid.display_rows()), 6, "highlight keeps every row");
    assert_eq!(m.read(|grid, _| grid.search_match_count()), 3);
    m.delegate(|d, theme| {
        // Row 0's name is the current match: search tint under the current-match tint (`CR:520-535`).
        let current = d.cell_paint(0, 1, theme);
        let base = d.row_layer(0, theme);
        assert_eq!(current.fill, over(theme.grid.current_search, over(theme.grid.search, base)));
        assert!(current.current_match);
        // Another match: the search tint only.
        let other = d.cell_paint(3, 1, theme);
        assert_eq!(other.fill, over(theme.grid.search, d.row_layer(3, theme)));
        assert!(!other.current_match);
        // A cell without a match is untouched.
        assert_eq!(d.cell_paint(2, 1, theme).fill, d.row_layer(2, theme));
        // NULL never matches.
        assert_eq!(d.cell_paint(0, 2, theme).fill, d.row_layer(0, theme));
    });
}

#[gpui_kit::test]
fn search_counter_and_prev_next(cx: &mut TestAppContext) {
    let mut m = mount(cx, people(), json!({ "dataGridSearchMode": "highlight" }));
    m.grid(|grid, window, cx| grid.open_search(window, cx));
    assert!(m.has("grid-search-bar"));
    assert!(!m.has("grid-search-count"), "no text, no counter");
    m.search("ali");
    assert!(m.has("grid-search-count"));
    assert_eq!((m.read(|g, _| g.search_match_count()), m.read(|g, _| g.search_current_index())), (3, Some(0)));
    m.grid(|grid, _, cx| grid.navigate_match(1, cx));
    assert_eq!(m.read(|g, _| g.search_current_index()), Some(1));
    m.grid(|grid, _, cx| grid.navigate_match(1, cx));
    m.grid(|grid, _, cx| grid.navigate_match(1, cx));
    assert_eq!(m.read(|g, _| g.search_current_index()), Some(0), "next wraps");
    m.grid(|grid, _, cx| grid.navigate_match(-1, cx));
    assert_eq!(m.read(|g, _| g.search_current_index()), Some(2), "previous wraps");
    // The buttons go through the same path.
    m.click("grid-search-next", Modifiers::none());
    assert_eq!(m.read(|g, _| g.search_current_index()), Some(0));
    // No match: the counter shows "0", the buttons are off and the index is gone.
    m.search("zzz");
    assert!(m.has("grid-search-count"));
    assert_eq!((m.read(|g, _| g.search_match_count()), m.read(|g, _| g.search_current_index())), (0, None));
    m.grid(|grid, _, cx| grid.navigate_match(1, cx));
    assert_eq!(m.read(|g, _| g.search_current_index()), None);
}

#[gpui_kit::test]
fn search_has_no_cap_like_vue(cx: &mut TestAppContext) {
    // `useDataGridSearch`' `matchState` keeps every match; the editor's 1000 cap does not apply.
    let rows: Vec<Value> = (0..1500).map(|i| json!([format!("hit {i}")])).collect();
    let result = compact(json!({ "columns": ["a"], "column_types": ["text"], "rows": rows }));
    let mut m = mount(cx, result, json!({ "dataGridSearchMode": "highlight" }));
    m.search("hit");
    assert_eq!(m.read(|g, _| g.search_match_count()), 1500);
}

#[gpui_kit::test]
fn search_bar_metrics(cx: &mut TestAppContext) {
    let mut m = mount(cx, people(), json!({}));
    m.grid(|grid, window, cx| grid.open_search(window, cx));
    let input = m.bounds("grid-search-input");
    assert_eq!((input.size.width, input.size.height), (px(INPUT_WIDTH), px(INPUT_HEIGHT)));
    // `absolute top-1 right-2` over the table column.
    let column = m.bounds("grid-table-column");
    let bar = m.bounds("grid-search-bar");
    assert_eq!(bar.right(), column.right() - px(8.));
    assert_eq!(bar.top(), column.top() + px(4.));
    // `px-2 py-1 gap-1`, a 14 px icon before the input.
    assert!(input.left() >= bar.left() + px(8. + 14. + 4.));
}

#[gpui_kit::test]
fn mod_f_opens_the_bar_and_escape_closes_it(cx: &mut TestAppContext) {
    let mut m = mount(cx, people(), json!({}));
    m.click("grid-td-1-1", Modifiers::none());
    assert!(!m.read(|g, _| g.search_open()));
    m.cx.simulate_keystrokes(&mod_key("f"));
    m.cx.run_until_parked();
    assert!(m.read(|g, _| g.search_open()), "Mod+F opens the bar");
    m.search("bob");
    assert_eq!(m.read(|g, _| g.display_rows()), 1);
    m.cx.simulate_keystrokes("escape");
    m.settle();
    assert!(!m.read(|g, _| g.search_open()), "Escape closes it");
    assert_eq!(m.read(|g, cx| g.search_text(cx)), "", "and forgets the text");
    assert_eq!(m.read(|g, _| g.display_rows()), 6, "and the filter");
}

#[gpui_kit::test]
fn filter_view_is_index_list(cx: &mut TestAppContext) {
    let mut m = mount(cx, people(), json!({}));
    let before = m.read(|g, _| g.result().clone());
    let count = Arc::strong_count(&before);
    m.search("ali");
    let order = m.read(|g, _| g.row_order()).expect("a filter order");
    // Four bytes a shown row, over the one shared result: nothing was copied or expanded.
    assert_eq!(std::mem::size_of_val(&*order), 4 * 3);
    assert!(m.read(|g, _| Arc::ptr_eq(g.result(), &before)));
    assert_eq!(Arc::strong_count(&before), count, "the grid holds the same single Arc");
}

#[gpui_kit::test]
fn filter_composes_with_the_sort(cx: &mut TestAppContext) {
    let mut m = mount(cx, people(), json!({}));
    m.grid(|grid, _, cx| grid.apply_sort(0, Some(SortDir::Desc), SortMode::Local, cx));
    assert_eq!(m.read(|g, _| g.row_order().map(|o| o.to_vec())), Some(vec![5, 4, 3, 2, 1, 0]));
    m.search("ali");
    assert_eq!(m.read(|g, _| g.row_order().map(|o| o.to_vec())), Some(vec![3, 1, 0]));
    // Sorting again keeps the filter.
    m.grid(|grid, _, cx| grid.apply_sort(0, Some(SortDir::Asc), SortMode::Local, cx));
    assert_eq!(m.read(|g, _| g.row_order().map(|o| o.to_vec())), Some(vec![0, 1, 3]));
    // Clearing the sort leaves the filter alone.
    m.grid(|grid, _, cx| grid.apply_sort(0, None, SortMode::Local, cx));
    assert_eq!(m.read(|g, _| g.row_order().map(|o| o.to_vec())), Some(vec![0, 1, 3]));
}

#[gpui_kit::test]
fn selection_copy_and_summary_read_the_filtered_view(cx: &mut TestAppContext) {
    let mut m = mount(cx, people(), json!({}));
    m.search("ali");
    // Display rows 0..=2 are result rows 0, 1, 3: the id column sums 1 + 2 + 4.
    m.click("grid-td-0-0", Modifiers::none());
    m.click("grid-td-2-0", Modifiers { shift: true, ..Default::default() });
    let summary = m.read(|g, cx| g.selection_summary(cx)).expect("summary");
    assert_eq!((summary.summary.cells, summary.sum.as_str()), (3, "7"));
    // One cell: display row 2 is result row 3.
    m.click("grid-td-2-1", Modifiers::none());
    m.cx.simulate_keystrokes(&mod_key("c"));
    m.cx.run_until_parked();
    let text = m.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(text.as_deref(), Some("alicia"));
    // Select all covers the filtered rows only.
    m.cx.simulate_keystrokes(&mod_key("a"));
    m.cx.run_until_parked();
    assert_eq!(m.read(|g, _| g.display_rows()), 3);
    assert!(m.read(|g, _| g.selection().is_selecting_all()));
}

#[gpui_kit::test]
fn copy_uses_selected_format(cx: &mut TestAppContext) {
    // Task 7 deferred this one: the copy-format setting picks the extractor of `Mod+C`.
    let mut m = mount(cx, people(), json!({ "dataGridCopyExtractor": "csv" }));
    m.click("grid-td-1-0", Modifiers::none());
    m.click("grid-td-2-1", Modifiers { shift: true, ..Default::default() });
    m.cx.simulate_keystrokes(&mod_key("c"));
    m.cx.run_until_parked();
    let text = m.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())).expect("clipboard");
    assert!(text.contains("2,bob") && text.contains("3,Carol"), "csv rows, got {text:?}");
    assert!(!text.contains('\t'), "not the tsv of `smart`: {text:?}");
    // The same selection under `tsv`.
    m.cx.update(|_, cx| crate::grid::update_grid_setting("dataGridCopyExtractor", json!("tsv"), cx));
    m.settle();
    m.cx.simulate_keystrokes(&mod_key("c"));
    m.cx.run_until_parked();
    let text = m.cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())).expect("clipboard");
    assert!(text.contains("2\tbob"), "tsv rows, got {text:?}");
}

// ------------------------------------------------------------------------------------ detail panel

#[gpui_kit::test]
fn detail_panel_shows_json_pretty_and_hex(cx: &mut TestAppContext) {
    let mut m = mount(cx, documents(), json!({}));
    assert!(!m.has("grid-cell-detail"));
    // The JSON string cell: pretty text, and the Formatted JSON button.
    m.grid(|grid, _, cx| grid.show_cell_details(0, 1, cx));
    assert!(m.read(|g, _| g.detail_open()) && m.has("grid-cell-detail") && m.has("grid-detail-value"));
    let detail = m.read(|g, _| g.cell_detail()).expect("detail");
    assert_eq!(detail.formatted_json.as_deref(), Some("{\n  \"a\": [\n    1,\n    2\n  ]\n}"));
    assert!(m.has("grid-detail-json") && !m.has("grid-detail-tab-hex"));
    // The panel opened the cell it shows: the cell is selected too (`DG:7678-7683`).
    assert_eq!(m.read(|g, _| g.selection().active()), Some(CellPos::new(0, 1)));
    // The bytea cell: a Hex Viewer tab with 16-byte rows.
    m.grid(|grid, _, cx| grid.show_cell_details(0, 2, cx));
    let detail = m.read(|g, _| g.cell_detail()).expect("detail");
    assert_eq!(detail.bytes.as_deref(), Some(&b"Hello"[..]));
    assert!(m.has("grid-detail-tab-hex"));
    m.grid(|grid, _, cx| grid.set_detail_tab(DetailTab::HexViewer, cx));
    assert!(m.has("grid-detail-hex-rows") && !m.has("grid-detail-value"));
    m.click("grid-detail-tab-details", Modifiers::none());
    assert!(m.has("grid-detail-value"));
    // Close.
    m.click("grid-detail-close", Modifiers::none());
    assert!(!m.has("grid-cell-detail") && !m.read(|g, _| g.detail_open()));
}

#[gpui_kit::test]
fn detail_panel_docks_bottom_then_right(cx: &mut TestAppContext) {
    let mut m = mount(cx, documents(), json!({}));
    m.grid(|grid, _, cx| grid.show_cell_details(0, 0, cx));
    assert_eq!(m.read(|g, cx| g.detail_layout(cx)), PanelLayout::Bottom);
    let content = m.bounds("grid-content");
    let panel = m.bounds("grid-cell-detail");
    // `cellDetailPanelLayout` "bottom": full width, 380 px high, under the table.
    assert_eq!((panel.size.width, panel.size.height), (content.size.width, px(380.)));
    assert_eq!(panel.bottom(), content.bottom());
    assert!(m.bounds("grid-table-column").bottom() <= panel.top());
    // The header is `h-9`.
    assert_eq!(m.bounds("grid-detail-header").size.height, px(36.));
    // The layout button docks it at the right: 380 px wide (`cellDetailDrawerWidth`), full height.
    m.click("grid-detail-layout", Modifiers::none());
    assert_eq!(m.read(|g, cx| g.detail_layout(cx)), PanelLayout::Right);
    let content = m.bounds("grid-content");
    let panel = m.bounds("grid-cell-detail");
    assert_eq!((panel.size.width, panel.size.height), (px(380.), content.size.height));
    assert_eq!(panel.right(), content.right());
    // The three dialogs are not built yet: their buttons are off.
    m.grid(|grid, _, cx| grid.close_cell_details(cx));
    assert!(!m.has("grid-cell-detail"));
}

#[gpui_kit::test]
fn detail_button_on_hover_reserves_width(cx: &mut TestAppContext) {
    // The integer column is right-aligned: its text gives up 22 + 6 px while the button shows
    // (`canvasDataGridActionReservedWidth`, `CR:202-205`).
    let mut m = mount(cx, documents(), json!({}));
    assert!(!m.has("grid-detail-button"), "no hover, no button");
    let cell = m.bounds("grid-td-0-0");
    let text = m.bounds("grid-td-text-0-0");
    assert_eq!(text.right(), cell.right() - px(12.));
    m.grid(|grid, _, cx| grid.set_detail_hover(0, 0, true, cx));
    let button = m.bounds("grid-detail-button");
    assert_eq!((button.size.width, button.size.height), (px(20.), px(20.)));
    assert_eq!(button.right(), cell.right() - px(8.));
    assert_eq!(m.bounds("grid-td-text-0-0").right(), cell.right() - px(12. + 28.));
    // A left-aligned cell keeps its text where it was.
    let name = m.bounds("grid-td-text-0-1");
    m.grid(|grid, _, cx| grid.set_detail_hover(0, 1, true, cx));
    assert_eq!(m.bounds("grid-td-text-0-1").left(), name.left());
    // Leaving the cell hides it (only the hovered cell's leave counts).
    m.grid(|grid, _, cx| grid.set_detail_hover(0, 0, false, cx));
    assert!(m.has("grid-detail-button"), "the other cell still shows its button");
    m.grid(|grid, _, cx| grid.set_detail_hover(0, 1, false, cx));
    assert!(!m.has("grid-detail-button"));
    // Pressing the button opens the panel without a cell press.
    m.grid(|grid, _, cx| grid.set_detail_hover(1, 1, true, cx));
    m.click("grid-detail-button", Modifiers::none());
    assert_eq!(m.read(|g, _| g.detail_target()), Some((1, 1)));
    assert_eq!(m.read(|g, _| g.selection().active()), Some(CellPos::new(1, 1)));
}

#[gpui_kit::test]
fn detail_button_follows_its_setting(cx: &mut TestAppContext) {
    let mut m = mount(cx, documents(), json!({ "dataGridCellDetailButtonVisible": false }));
    m.grid(|grid, _, cx| grid.set_detail_hover(0, 0, true, cx));
    assert!(!m.has("grid-detail-button"));
    let cell = m.bounds("grid-td-0-0");
    assert_eq!(m.bounds("grid-td-text-0-0").right(), cell.right() - px(12.), "and reserves nothing");
}

#[gpui_kit::test]
fn column_details_opens_the_panel(cx: &mut TestAppContext) {
    let mut m = mount(cx, documents(), json!({}));
    m.click("grid-td-1-0", Modifiers::none());
    m.grid(|grid, _, cx| grid.open_column_details(1, cx));
    assert_eq!(m.read(|g, _| g.detail_target()), Some((1, 1)), "the selected row, the menu's column");
    let items = m.read(|g, _| g.header_menu_entries(0));
    let column_details = items.iter().find(|item| item.key == "grid.openColumnDetailsDialog").expect("entry");
    assert!(column_details.enabled);
}
