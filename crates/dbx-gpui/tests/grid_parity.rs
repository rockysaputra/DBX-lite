//! Replays the Vue data-grid behaviour recorded by `scripts/gpui/grid-parity.mjs`
//! (type kinds, numeric alignment, cell text role, type colours, paint tokens, cell text,
//! column widths, row-number gutter, saved column layouts and the column layout state).

use dbx_core::db::QueryResult;
use dbx_core::models::connection::DatabaseType;
use dbx_gpui::grid::layout_store::{frozen_json, layout_json, parse_frozen, parse_layout};
use dbx_gpui::grid::widths::{
    auto_fit_width, column_width, max_row_number, preset, resize_width, row_number_width, sample_rows,
};
use dbx_gpui::grid::{
    all_null_columns, cell_text_for_column, cell_text_role, column_order_keys, is_numeric_column_type,
    resolve_type_kind, scope_key, CellTextRole, CellTextState, ColumnModel, CompactResult, Density, LayoutScope,
    StoredLayout, TypeKind, CELL_MAX_CHARS,
};
use dbx_gpui::theme::{DbxTheme, GridPaint};
use gpui_kit::Rgba;
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/grid-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

fn cases(key: &str) -> Vec<Value> {
    fixture()[key].as_array().unwrap_or_else(|| panic!("{key} is an array")).clone()
}

fn kind_named(name: &str) -> TypeKind {
    TypeKind::ALL.into_iter().find(|kind| kind.as_str() == name).unwrap_or_else(|| panic!("unknown kind {name}"))
}

fn db_type(case: &Value) -> Option<DatabaseType> {
    case.get("dbType").map(|db| serde_json::from_value(db.clone()).unwrap_or_else(|_| panic!("unknown dbType {db}")))
}

/// `#rrggbb`, `rgb(r, g, b)` or `rgba(r, g, b, a)`, as the Vue modules print them.
fn css_color(value: &str) -> Rgba {
    if let Some(hex) = value.strip_prefix('#') {
        let n = u32::from_str_radix(hex, 16).unwrap_or_else(|_| panic!("bad hex {value}"));
        assert_eq!(hex.len(), 6, "{value}");
        return gpui_kit::rgb(n);
    }
    let inner = value
        .strip_prefix("rgba(")
        .or_else(|| value.strip_prefix("rgb("))
        .and_then(|v| v.strip_suffix(')'))
        .unwrap_or_else(|| panic!("not a colour: {value}"));
    let parts: Vec<f32> = inner.split(',').map(|p| p.trim().parse().expect("number")).collect();
    let alpha = parts.get(3).copied().unwrap_or(1.0);
    Rgba { r: parts[0] / 255.0, g: parts[1] / 255.0, b: parts[2] / 255.0, a: alpha }
}

fn assert_color(actual: Rgba, expected: &str, what: &str) {
    let want = css_color(expected);
    let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
    assert!(
        close(actual.r, want.r) && close(actual.g, want.g) && close(actual.b, want.b) && close(actual.a, want.a),
        "{what}: GPUI {actual:?} != Vue {expected}"
    );
}

#[test]
fn type_kind_matches_vue() {
    let cases = cases("typeKind");
    assert!(cases.len() >= 120, "{} cases", cases.len());
    for case in cases {
        let ty = case["type"].as_str();
        let want = kind_named(case["kind"].as_str().expect("kind"));
        assert_eq!(resolve_type_kind(ty, db_type(&case)), want, "type {ty:?} db {:?}", case.get("dbType"));
    }
}

#[test]
fn numeric_check_matches_vue() {
    for case in cases("isNumeric") {
        let ty = case["type"].as_str();
        assert_eq!(is_numeric_column_type(ty), case["numeric"].as_bool().expect("numeric"), "type {ty:?}");
    }
}

#[test]
fn text_role_matches_vue() {
    let cases = cases("textRole");
    assert_eq!(cases.len(), 128);
    for case in cases {
        let flag = |key: &str| case[key].as_bool().unwrap_or_else(|| panic!("{key}"));
        let state = CellTextState {
            colorize: flag("colorize"),
            kind: kind_named(case["kind"].as_str().expect("kind")),
            is_null: flag("isNull"),
            is_control: flag("isControl"),
            is_selected: flag("isSelected"),
            is_search_match: flag("isSearchMatch"),
            is_current_search_match: flag("isCurrentSearchMatch"),
        };
        let want = match case["role"].as_str().expect("role") {
            "muted" => CellTextRole::Muted,
            "neutral" => CellTextRole::Neutral,
            "type" => CellTextRole::Type,
            other => panic!("unknown role {other}"),
        };
        assert_eq!(cell_text_role(&state), want, "{state:?}");
    }
}

#[test]
fn type_colors_match_vue() {
    let colors = &fixture()["typeColors"];
    let check = |fg: &[Rgba; 9], scheme: &str| {
        let table = colors[scheme].as_object().unwrap_or_else(|| panic!("{scheme}"));
        assert_eq!(table.len(), 9, "{scheme}");
        for kind in TypeKind::ALL.into_iter().filter(|kind| *kind != TypeKind::Unknown) {
            let want = table[kind.as_str()].as_str().expect("colour");
            assert_color(fg[kind as usize], want, &format!("{scheme} {}", kind.as_str()));
        }
    };
    let (light, dark) = (DbxTheme::light().grid, DbxTheme::dark().grid);
    check(&light.type_fg, "light");
    check(&dark.type_fg, "dark");
    // Light mode keeps the 700-level base palette in the column tooltip.
    check(&light.type_fg_tooltip, "light");
    check(&dark.type_fg_tooltip, "darkTooltip");
}

#[test]
fn paint_tokens_match_vue() {
    let paint = &fixture()["paint"];
    let check = |grid: GridPaint, mode: &str| {
        let table = paint[mode].as_object().unwrap_or_else(|| panic!("{mode}"));
        let fields: [(&str, Rgba); 18] = [
            ("header", grid.header),
            ("header_hover", grid.header_hover),
            ("header_frozen", grid.header_frozen),
            ("striped_row", grid.striped_row),
            ("active_row", grid.active_row),
            ("cell_hover", grid.cell_hover),
            ("cell_selected", grid.cell_selected),
            ("cell_selected_single", grid.cell_selected_single),
            ("cell_selected_border", grid.cell_selected_border),
            ("row_number", grid.row_number),
            ("row_number_active", grid.row_number_active),
            ("row_number_selected", grid.row_number_selected),
            ("crosshair_row", grid.crosshair_row),
            ("crosshair_col", grid.crosshair_col),
            ("search", grid.search),
            ("current_search", grid.current_search),
            ("current_search_border", grid.current_search_border),
            ("frozen_separator", grid.frozen_separator),
        ];
        assert_eq!(table.len(), fields.len(), "{mode}: fixture and GridPaint fields differ");
        for (name, actual) in fields {
            let want = table.get(name).and_then(Value::as_str).unwrap_or_else(|| panic!("{mode}.{name} missing"));
            assert_color(actual, want, &format!("{mode}.{name}"));
        }
    };
    check(DbxTheme::light().grid, "light");
    check(DbxTheme::dark().grid, "dark");
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().expect("array").iter().map(|v| v.as_str().expect("string").to_string()).collect()
}

/// A JSON list where `null` stands for `undefined` (read as "").
fn optional_strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |list| list.iter().map(|v| v.as_str().unwrap_or_default().to_string()).collect())
}

fn density(name: &str) -> Density {
    Density::parse(name).unwrap_or_else(|| panic!("unknown density {name}"))
}

fn usize_of(value: &Value) -> usize {
    value.as_u64().expect("unsigned integer") as usize
}

#[test]
fn widths_match_vue() {
    let widths = &fixture()["widths"];
    let cases = widths["cases"].as_array().expect("cases");
    assert!(cases.len() >= 40, "{} cases", cases.len());
    for case in cases {
        let name = case["name"].as_str().expect("name");
        let p =
            preset(&density(case["density"].as_str().expect("density")), case["compact"].as_bool().expect("compact"));
        let values: Vec<Value> = case["values"]
            .as_array()
            .expect("values")
            .iter()
            .map(|json| serde_json::from_str(json.as_str().expect("json")).expect("cell JSON"))
            .collect();
        let measured = case.get("measured").and_then(Value::as_f64).map(|w| w as f32);
        let measure = move |_: &str| measured;
        let header = case["header"].as_str().expect("header");
        let icon = case["indexIcon"].as_bool().expect("indexIcon");
        let width = if case["autoFit"].as_bool().expect("autoFit") {
            auto_fit_width(header, values.iter(), &p, icon, &measure)
        } else {
            column_width(header, values.iter(), &p, icon, &measure)
        };
        assert_eq!(width as f64, case["width"].as_f64().expect("width"), "{name}");
    }

    for (name, vue) in widths["presets"].as_object().expect("presets") {
        for compact in [false, true] {
            let p = preset(&density(name), compact);
            let control = if compact { "headerControlWidthCompact" } else { "headerControlWidth" };
            assert_eq!(p.char_width as f64, vue["charWidth"].as_f64().unwrap(), "{name}");
            assert_eq!(p.header_control as f64, vue[control].as_f64().unwrap(), "{name} {control}");
            assert_eq!(p.cell_padding as f64, vue["cellPadding"].as_f64().unwrap(), "{name}");
            assert_eq!(p.value_text_limit, usize_of(&vue["valueTextLimit"]), "{name}");
            assert_eq!(p.max_width as f64, vue["maxWidth"].as_f64().unwrap(), "{name}");
            assert_eq!(p.sample_rows, usize_of(&vue["sampleRows"]), "{name}");
            assert_eq!(p.percentile as f64, vue["valueWidthPercentile"].as_f64().unwrap(), "{name}");
        }
    }

    for case in widths["samples"].as_array().expect("samples") {
        let got: Vec<usize> = sample_rows(usize_of(&case["rowCount"]), usize_of(&case["sample"])).collect();
        let want: Vec<usize> = case["indexes"].as_array().unwrap().iter().map(usize_of).collect();
        assert_eq!(got, want, "{case}");
    }

    for case in widths["resize"].as_array().expect("resize") {
        let got = resize_width(case["start"].as_f64().unwrap() as f32, case["dx"].as_f64().unwrap() as f32);
        assert_eq!(got as f64, case["width"].as_f64().unwrap(), "{case}");
    }
}

#[test]
fn row_number_width_matches_vue() {
    let cases = cases("rowNumberWidth");
    assert!(cases.len() >= 10);
    for case in cases {
        let measured = case.get("measured").and_then(Value::as_f64).map(|w| w as f32);
        let got = row_number_width(usize_of(&case["max"]), case["fontSize"].as_f64().unwrap() as f32, &|_| measured);
        assert_eq!(got as f64, case["width"].as_f64().unwrap(), "{case}");
    }
}

#[test]
fn max_row_number_matches_vue() {
    for case in cases("maxRowNumber") {
        let flag = |key: &str| case[key].as_bool().unwrap();
        let got = max_row_number(
            flag("infinite"),
            flag("allLoaded"),
            usize_of(&case["page"]),
            usize_of(&case["pageSize"]),
            usize_of(&case["rows"]),
        );
        assert_eq!(got, usize_of(&case["max"]), "{case}");
    }
}

#[test]
fn layout_scope_key_matches_vue() {
    let cases = cases("layoutScopeKey");
    assert!(cases.len() >= 4);
    for case in cases {
        let s = &case["scope"];
        let text = |key: &str| s.get(key).and_then(Value::as_str).unwrap_or_default();
        let columns = strings(&s["columns"]);
        let sources = optional_strings(s.get("sourceColumns"));
        let scope = LayoutScope {
            connection_id: text("connectionId"),
            database: text("database"),
            schema: text("schema"),
            context: text("context"),
            table_schema: text("tableSchema"),
            table_name: text("tableName"),
            sql: text("sql"),
            columns: &columns,
            source_columns: &sources,
        };
        assert_eq!(scope_key(&scope), case["key"].as_str().unwrap(), "{s}");
    }
}

fn stored_layout(value: &Value) -> StoredLayout {
    StoredLayout { order_keys: strings(&value["orderKeys"]), hidden_keys: strings(&value["hiddenKeys"]) }
}

#[test]
fn layout_parse_matches_vue() {
    let parse = &fixture()["layoutParse"];
    for case in parse["layouts"].as_array().expect("layouts") {
        let raw = case["raw"].as_str().unwrap();
        let keys = strings(&case["columnKeys"]);
        // `JSON.parse` failing reads as no layout.
        let got = serde_json::from_str::<Value>(raw).ok().and_then(|value| parse_layout(&value, &keys));
        let want = (!case["layout"].is_null()).then(|| stored_layout(&case["layout"]));
        assert_eq!(got, want, "{raw}");
    }
    for case in parse["frozen"].as_array().expect("frozen") {
        let raw = case["raw"].as_str().unwrap();
        let got = serde_json::from_str::<Value>(raw).map_or(0, |value| parse_frozen(&value));
        // Vue keeps the stored number; `visibleColIdx < n` freezes ceil(n) columns, none for n <= 0.
        let vue = case["frozenCount"].as_f64().unwrap();
        let want = if vue > 0.0 { vue.ceil() as usize } else { 0 };
        assert_eq!(got, want, "{raw}");
    }
    let saved = layout_json(&StoredLayout {
        order_keys: vec!["b".into(), "a".into(), "b".into()],
        hidden_keys: vec!["a".into(), "a".into()],
    });
    assert_eq!(saved, parse["savedLayout"]);
}

fn result(columns: &[String], rows: &str) -> CompactResult {
    let rows: Value = serde_json::from_str(rows).expect("rows JSON");
    let result: QueryResult = serde_json::from_value(
        serde_json::json!({ "columns": columns, "rows": rows, "affected_rows": 0, "execution_time_ms": 0 }),
    )
    .expect("QueryResult");
    CompactResult::from(result)
}

#[test]
fn all_null_matches_vue() {
    for case in cases("allNull") {
        let columns = strings(&case["columns"]);
        let got = all_null_columns(&result(&columns, case["rows"].as_str().unwrap()));
        let want: Vec<bool> = case["allNull"].as_array().unwrap().iter().map(|v| v.as_bool().unwrap()).collect();
        assert_eq!(got, want, "{}", case["rows"]);
    }
}

#[test]
fn column_order_matches_vue() {
    let cases = cases("columnOrder");
    assert!(cases.len() >= 15);
    for case in cases {
        let name = case["name"].as_str().unwrap();
        let columns = strings(&case["columns"]);
        let sources = optional_strings(case.get("sourceColumns"));
        let keys = column_order_keys(&columns, &sources);
        assert_eq!(keys, strings(&case["keys"]), "{name}: keys");
        let all_null = all_null_columns(&result(&columns, case["rows"].as_str().unwrap()));

        // Mount: null visibility, then the stored layout and frozen count (`:381-396`).
        let mut model = ColumnModel::new(columns.len());
        model.apply_all_null(&all_null, case["hideNull"].as_bool().unwrap());
        let stored = case
            .get("stored")
            .and_then(|raw| parse_layout(&serde_json::from_str(raw.as_str().unwrap()).unwrap(), &keys))
            .unwrap_or_default();
        model.apply_layout(&keys, &stored);
        let mut saved_frozen = case
            .get("storedFrozen")
            .map_or(0, |raw| parse_frozen(&serde_json::from_str(raw.as_str().unwrap()).unwrap()));
        model.set_frozen(saved_frozen);

        for op in case["ops"].as_array().unwrap() {
            let before = model.frozen();
            let mut writes_frozen = false;
            match op["op"].as_str().unwrap() {
                "toggle" => {
                    let col = usize_of(&op["col"]);
                    model.set_hidden(col, !model.is_hidden(col));
                }
                "invert" => model.invert_hidden(),
                "showAll" => model.show_all(),
                "reset" => model.reset_order(),
                "move" => model.move_visible(usize_of(&op["from"]), usize_of(&op["to"])),
                "freeze" => {
                    model.freeze_to(usize_of(&op["display"]));
                    writes_frozen = true;
                }
                "unfreeze" => {
                    model.unfreeze();
                    writes_frozen = true;
                }
                "nullHidden" => model.apply_all_null(&all_null, op["hide"].as_bool().unwrap()),
                other => panic!("unknown op {other}"),
            }
            // `setFrozenColumnCount` saves on freeze / unfreeze and when the visible-count
            // watcher clamps the count; the grid saves through `layout_store::save_frozen`.
            if writes_frozen || model.frozen() != before {
                saved_frozen = parse_frozen(&frozen_json(model.frozen()));
            }
        }

        let visible: Vec<usize> = case["visible"].as_array().unwrap().iter().map(usize_of).collect();
        assert_eq!(model.visible(), visible.as_slice(), "{name}: visible");
        assert_eq!(model.frozen(), usize_of(&case["frozen"]), "{name}: frozen");
        assert_eq!(saved_frozen, usize_of(&case["savedFrozen"]), "{name}: saved frozen");
        let saved = parse_layout(&layout_json(&model.layout(&keys)), &keys).expect("layout");
        assert_eq!(saved, stored_layout(&case["saved"]), "{name}: saved layout");
    }
}

#[test]
fn cell_text_matches_vue() {
    let cases = cases("cellText");
    assert!(cases.len() >= 40, "{} cases", cases.len());
    for case in cases {
        let name = case["name"].as_str().expect("name");
        let value: Value = serde_json::from_str(case["json"].as_str().expect("json")).expect("cell JSON");
        let text = cell_text_for_column(&value, case["columnType"].as_str(), CELL_MAX_CHARS);
        assert_eq!(text.as_ref(), case["text"].as_str().expect("text"), "{name}");
    }
}

// ---------------------------------------------------------------- selection, navigation, summary, copy (Task 4)

mod selection_parity {
    use super::*;
    use dbx_core::data_grid_extractors::{extract_data_grid_selection, DataGridExtractRequest};
    use dbx_gpui::grid::copy::{build_request, can_copy, resolve_copy_preference};
    use dbx_gpui::grid::selection::{
        format_aggregate, format_average, navigate_cell, page_scroll_top, row_scroll_top, summarize, Bounds,
        ScrollAlign,
    };
    use dbx_gpui::grid::{CellBorder, CellPos, GridSelection, Mods, NavDirection};
    use dbx_gpui::i18n::Locale;

    fn result_of(columns: &[String], types: &[String], rows_json: &str) -> CompactResult {
        let rows: Value = serde_json::from_str(rows_json).expect("rows JSON");
        let result: QueryResult = serde_json::from_value(serde_json::json!({
            "columns": columns, "column_types": types, "rows": rows, "affected_rows": 0, "execution_time_ms": 1
        }))
        .expect("QueryResult");
        CompactResult::from(result)
    }

    fn strings(value: &Value) -> Vec<String> {
        value.as_array().expect("array").iter().map(|v| v.as_str().expect("string").to_owned()).collect()
    }

    fn usize_of(value: &Value) -> usize {
        value.as_u64().expect("index") as usize
    }

    fn pos(value: &Value) -> Option<CellPos> {
        (!value.is_null()).then(|| CellPos::new(usize_of(&value["rowIndex"]), usize_of(&value["colIndex"])))
    }

    fn step_mods(step: &Value) -> Mods {
        Mods { shift: step["shift"].as_bool().unwrap_or(false), cmd: step["cmd"].as_bool().unwrap_or(false) }
    }

    /// Replays one recorded gesture (`SELECTION_SCRIPTS` in grid-parity.mjs).
    fn apply(sel: &mut GridSelection, step: &Value, rows: usize, cols: usize) {
        let row = || usize_of(&step["row"]);
        match step["op"].as_str().expect("op") {
            "cell" => sel.click_cell(CellPos::new(row(), usize_of(&step["col"])), step_mods(step)),
            "drag" => sel.drag_to(CellPos::new(row(), usize_of(&step["col"]))),
            "rowDrag" => sel.drag_to(CellPos::new(row(), 0)),
            "up" => sel.end_drag(),
            "row" => sel.click_row(row(), step_mods(step)),
            "column" => sel.click_column(usize_of(&step["col"]), step_mods(step), rows),
            "all" => sel.select_all(rows, cols),
            other => panic!("unknown op {other}"),
        }
    }

    /// The fixture's border code: "single", or the `dataGridSelectionEdgeMask` bits.
    fn border_code(border: CellBorder) -> Value {
        match border {
            CellBorder::None => Value::from(0),
            CellBorder::Single => Value::from("single"),
            CellBorder::Frame { top, right, bottom, left } => {
                Value::from(u8::from(top) | u8::from(right) << 1 | u8::from(bottom) << 2 | u8::from(left) << 3)
            }
        }
    }

    #[test]
    fn selection_matches_vue() {
        let scripts = cases("selection");
        assert!(scripts.len() >= 10);
        for script in scripts {
            let name = script["name"].as_str().expect("name");
            let (rows, cols) = (usize_of(&script["rows"]), usize_of(&script["cols"]));
            let mut sel = GridSelection::new();
            for (ix, step) in script["steps"].as_array().expect("steps").iter().enumerate() {
                apply(&mut sel, step, rows, cols);
                let want = &step["state"];
                let at = format!("{name} step {ix} {}", step["op"]);
                assert_eq!(sel.anchor(), pos(&want["anchor"]), "{at}: anchor");
                assert_eq!(sel.focus(), pos(&want["focus"]), "{at}: focus");
                let as_vec = |v: &Value| v.as_array().expect("array").iter().map(usize_of).collect::<Vec<_>>();
                assert_eq!(
                    sel.selected_rows().iter().copied().collect::<Vec<_>>(),
                    as_vec(&want["rows"]),
                    "{at}: rows"
                );
                assert_eq!(
                    sel.selected_columns().iter().copied().collect::<Vec<_>>(),
                    as_vec(&want["columns"]),
                    "{at}: columns"
                );
                let cells: Vec<Value> = (0..rows)
                    .flat_map(|row| (0..cols).map(move |col| CellPos::new(row, col)))
                    .filter(|p| sel.contains(*p))
                    .map(|p| serde_json::json!([p.row, p.col, border_code(sel.frame_kind(p, rows))]))
                    .collect();
                assert_eq!(Value::Array(cells), want["cells"], "{at}: cells and borders");
                let covered: Vec<usize> = (0..rows).filter(|row| sel.row_covered(*row, rows)).collect();
                assert_eq!(covered, as_vec(&want["covered"]), "{at}: gutter coverage");
                assert_eq!(sel.cell_count(rows), usize_of(&want["count"]), "{at}: count");
                assert_eq!(sel.is_selecting_all(), want["selectingAll"].as_bool().unwrap(), "{at}: selectingAll");
                assert_eq!(sel.is_dragging(), want["dragging"].as_bool().unwrap(), "{at}: dragging");
                assert_eq!(
                    sel.last_clicked_row(),
                    want["lastClickedRow"].as_u64().map(|r| r as usize),
                    "{at}: lastClickedRow"
                );
            }
        }
    }

    #[test]
    fn navigation_matches_vue() {
        let nav = &fixture()["navigation"];
        for case in nav["cells"].as_array().expect("cells") {
            let b = &case["bounds"];
            let bounds = Bounds {
                rows: usize_of(&b["rowCount"]),
                cols: usize_of(&b["visibleColumnCount"]),
                page_rows: usize_of(&b["pageRowCount"]),
            };
            let direction = NavDirection::from_name(case["direction"].as_str().unwrap()).expect("direction");
            let from = pos(&case["position"]).expect("position");
            assert_eq!(navigate_cell(from, direction, bounds), pos(&case["next"]), "{case}");
        }
        for case in nav["rowScrollTop"].as_array().expect("rowScrollTop") {
            let align = match case["alignment"].as_str().unwrap() {
                "start" => ScrollAlign::Start,
                "end" => ScrollAlign::End,
                _ => ScrollAlign::Nearest,
            };
            let current = case["currentScrollTop"].as_f64().unwrap() as f32;
            let top = row_scroll_top(usize_of(&case["rowIndex"]), 26., 260., current, align);
            assert_eq!(top as f64, case["top"].as_f64().unwrap(), "{case}");
        }
        for case in nav["pageScrollTop"].as_array().expect("pageScrollTop") {
            let top = page_scroll_top(
                usize_of(&case["previousRowIndex"]),
                usize_of(&case["rowIndex"]),
                26.,
                case["currentScrollTop"].as_f64().unwrap() as f32,
                case["maximumScrollTop"].as_f64().unwrap() as f32,
            );
            assert_eq!(top as f64, case["top"].as_f64().unwrap(), "{case}");
        }
    }

    #[test]
    fn summary_matches_vue() {
        let summary = &fixture()["summary"];
        for case in summary["cases"].as_array().expect("cases") {
            let name = case["name"].as_str().unwrap();
            let rows_json = case["json"].as_str().unwrap();
            let rows: Value = serde_json::from_str(rows_json).unwrap();
            let cols = rows[0].as_array().unwrap().len();
            let names: Vec<String> = (0..cols).map(|i| format!("c{i}")).collect();
            let result = result_of(&names, &[], rows_json);
            let row_count = result.rows.len();
            let mut sel = GridSelection::new();
            sel.select_all(row_count, cols);
            let got = summarize(&result, &sel, row_count, cols, &|p| (p.row, p.col));
            let want = &case["summary"];
            assert_eq!(got.cells, usize_of(&want["cellCount"]), "{name}");
            assert_eq!(got.rows, usize_of(&want["rowCount"]), "{name}");
            assert_eq!(got.numeric, usize_of(&want["numericCount"]), "{name}");
            assert_eq!(got.sum, want["sum"].as_f64().unwrap(), "{name}");
            assert_eq!(got.average, want["average"].as_f64(), "{name}");
            assert_eq!(format_aggregate(got.sum, Locale::En), case["sum"].as_str().unwrap(), "{name}");
            assert_eq!(format_average(got.average, Locale::En), case["average"].as_str().unwrap(), "{name}");
        }
        for case in summary["format"].as_array().expect("format") {
            let value = match &case["value"] {
                Value::String(s) if s == "-0" => -0.0,
                other => other.as_f64().unwrap(),
            };
            for (code, text) in case["aggregate"].as_object().unwrap() {
                let locale = Locale::from_code(code).unwrap_or_else(|| panic!("locale {code}"));
                assert_eq!(format_aggregate(value, locale), text.as_str().unwrap(), "{value} in {code}");
            }
        }
        for case in summary["average"].as_array().expect("average") {
            let value = case["value"].as_f64().or_else(|| (case["value"] == "NaN").then_some(f64::NAN));
            assert_eq!(format_average(value, Locale::En), case["text"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn copy_preference_matches_vue() {
        for case in cases("copyPreference") {
            let got = resolve_copy_preference(case["preference"].as_str().unwrap(), usize_of(&case["cells"]));
            assert_eq!(got, case["extractor"].as_str().unwrap(), "{case}");
        }
    }

    /// For every recorded selection and extractor: GPUI sends a request exactly when Vue does,
    /// the request equals Vue's, and dbx-core gives both the same text.
    #[test]
    fn copy_matches_dbx_core() {
        let copy = &fixture()["copy"];
        let (columns, types) = (strings(&copy["columns"]), strings(&copy["columnTypes"]));
        let result = result_of(&columns, &types, copy["rows"].as_str().unwrap());
        let db_type: Option<DatabaseType> = serde_json::from_value(copy["dbType"].clone()).ok();
        let options = &copy["options"];
        let rows = result.rows.len();
        let mut sent = 0;
        for case in copy["cases"].as_array().expect("cases") {
            let name = case["name"].as_str().unwrap();
            let visible: Vec<usize> = case["visible"].as_array().unwrap().iter().map(usize_of).collect();
            let mut model = ColumnModel::new(columns.len());
            for col in 0..columns.len() {
                if !visible.contains(&col) {
                    model.set_hidden(col, true);
                }
            }
            assert_eq!(model.visible(), visible.as_slice(), "{name}");
            let mut sel = GridSelection::new();
            for step in case["script"].as_array().unwrap() {
                apply(&mut sel, step, rows, visible.len());
            }
            for entry in case["extractors"].as_array().unwrap() {
                let extractor = entry["extractor"].as_str().unwrap();
                let at = format!("{name} / {extractor}");
                let ours = can_copy(&result, &sel, &model, extractor, options, db_type)
                    .then(|| build_request(&result, &sel, &model, extractor, options, None, db_type))
                    .flatten();
                match (&entry["request"], ours) {
                    (Value::Null, None) => {}
                    (Value::Null, Some(_)) => panic!("{at}: Vue sends no request, GPUI does"),
                    (_, None) => panic!("{at}: Vue sends a request, GPUI does not"),
                    (want, Some(got)) => {
                        sent += 1;
                        assert_eq!(&serde_json::to_value(&got).unwrap(), want, "{at}: request");
                        let vue: DataGridExtractRequest = serde_json::from_value(want.clone()).expect("Vue request");
                        let ours = extract_data_grid_selection(got).map(|r| r.text).map_err(|e| e.message);
                        let theirs = extract_data_grid_selection(vue).map(|r| r.text).map_err(|e| e.message);
                        assert_eq!(ours, theirs, "{at}: text");
                    }
                }
            }
            // `Mod+C` with the default `smart` preference.
            let smart = &case["smart"]["request"];
            if !smart.is_null() {
                let raw = build_request(&result, &sel, &model, "raw", options, None, db_type).expect("raw request");
                let extractor = resolve_copy_preference("smart", raw.rows.len() * raw.selected_column_indexes.len());
                assert_eq!(extractor, smart["extractor"].as_str().unwrap(), "{name}: smart");
            }
        }
        assert!(sent >= 60, "{sent} requests compared");
    }

    #[test]
    fn copy_big_integer_matches_tauri_json() {
        let copy = &fixture()["copy"];
        let case = copy["cases"].as_array().unwrap().iter().find(|c| c["name"] == "2x3 range").expect("case");
        let json = case["extractors"].as_array().unwrap().iter().find(|e| e["extractor"] == "json").expect("json");
        let vue: DataGridExtractRequest = serde_json::from_value(json["request"].clone()).unwrap();
        let text = extract_data_grid_selection(vue).unwrap().text;
        assert!(text.contains("\"9007199254740993\""), "{text}");
    }
}

/// The toolbar row rules (P2.5 Task 6): `dataGridToolbar.ts` and `dataGridColumnLookup.ts`.
mod toolbar_parity {
    use dbx_gpui::grid::toolbar_rules::{
        collapse_count_with, compact_breakpoint, filter_column_lookup, interval_options, toolbar_compact_with,
        ColumnLookupItem, COMPACT_MIN_WIDTH,
    };
    use serde_json::Value;

    use super::cases;

    fn f32_of(value: &Value) -> f32 {
        value.as_f64().expect("number") as f32
    }

    fn minimum(case: &Value) -> f32 {
        case.get("minimumWidth").map_or(COMPACT_MIN_WIDTH, f32_of)
    }

    #[test]
    fn toolbar_compact_matches_vue() {
        let cases = cases("toolbarCompact");
        assert!(cases.len() >= 200, "{} cases", cases.len());
        for case in cases {
            let (w, v) = (f32_of(&case["toolbarWidth"]), f32_of(&case["viewportWidth"]));
            assert_eq!(toolbar_compact_with(w, v, minimum(&case)), case["compact"].as_bool().unwrap(), "{case}");
            assert!((compact_breakpoint(v, minimum(&case)) - f32_of(&case["breakpoint"])).abs() < 1e-3, "{case}");
        }
    }

    #[test]
    fn collapse_count_matches_vue() {
        let cases = cases("collapseCount");
        assert!(cases.len() >= 200, "{} cases", cases.len());
        for case in cases {
            let (w, v) = (f32_of(&case["toolbarWidth"]), f32_of(&case["viewportWidth"]));
            assert_eq!(collapse_count_with(w, v, minimum(&case)), case["count"].as_u64().unwrap() as usize, "{case}");
        }
    }

    #[test]
    fn interval_options_match_vue() {
        let cases = cases("intervalOptions");
        assert!(cases.len() >= 20, "{} cases", cases.len());
        for case in cases {
            let numbers =
                |value: &Value| -> Vec<i64> { value.as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect() };
            // Vue accepts any positive integer; the GPUI interval is a `u32` of seconds.
            let options: Vec<u32> = numbers(&case["options"]).into_iter().map(|v| v as u32).collect();
            let current = case["current"].as_i64().unwrap();
            let got = interval_options(&options, current.max(0) as u32);
            let want: Vec<u32> = numbers(&case["result"]).into_iter().map(|v| v as u32).collect();
            assert_eq!(got, want, "{case}");
        }
    }

    #[test]
    fn column_filter_matches_vue() {
        let cases = cases("columnFilter");
        assert!(cases.len() >= 60, "{} cases", cases.len());
        for case in cases {
            let items: Vec<ColumnLookupItem> = case["items"]
                .as_array()
                .unwrap()
                .iter()
                .enumerate()
                .map(|(position, item)| ColumnLookupItem {
                    index: item["index"].as_u64().unwrap() as usize,
                    name: item["name"].as_str().unwrap().to_owned(),
                    source_name: item["sourceName"].as_str().map(str::to_owned),
                    comment: item["comment"].as_str().map(str::to_owned),
                    visible: true,
                    display_position: position,
                })
                .collect();
            let want: Vec<usize> =
                case["result"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();
            let got: Vec<usize> =
                filter_column_lookup(&items, case["query"].as_str().unwrap()).iter().map(|i| i.index).collect();
            assert_eq!(got, want, "query {:?}: {case}", case["query"]);
        }
    }
}

/// Task 5: the header menus (`dataGridContextMenu.ts`), the local sort (`dataGridSort.ts`) and
/// the header type text (`DataGrid.vue` `headerColumnType`).
mod header_parity {
    use std::cmp::Ordering;

    use dbx_gpui::grid::menus::{compact_column_menu, describe, header_context_menu, sort_menu, HeaderMenuContext};
    use dbx_gpui::grid::sort::{next_sort_state, sorted_row_indexes, SortDir, SortMode, SortState};
    use dbx_gpui::grid::{header_type_text, CompactResult};
    use serde_json::{json, Value};

    use super::cases;

    fn rows(case: &Value) -> Vec<String> {
        case["rows"].as_array().expect("rows").iter().map(|row| row.as_str().expect("row").to_owned()).collect()
    }

    fn mode(value: &Value) -> SortMode {
        if value.as_str() == Some("local") {
            SortMode::Local
        } else {
            SortMode::Database
        }
    }

    fn dir(value: &Value) -> Option<SortDir> {
        match value.as_str() {
            Some("asc") => Some(SortDir::Asc),
            Some("desc") => Some(SortDir::Desc),
            _ => None,
        }
    }

    #[test]
    fn sort_menu_matches_vue() {
        let all = cases("sortMenu");
        assert!(all.len() >= 10);
        for case in all {
            let state = &case["state"];
            let column = state["columnIndex"].as_u64().map(|col| col as usize);
            let sort =
                SortState { column, direction: column.and(dir(&state["direction"])), mode: mode(&state["mode"]) };
            let got = describe(&sort_menu(
                &sort,
                case["col"].as_u64().unwrap() as usize,
                case["databaseSortEnabled"].as_bool().unwrap(),
            ));
            assert_eq!(got, rows(&case), "{case}");
        }
    }

    #[test]
    fn compact_menu_matches_vue() {
        for case in cases("compactMenu") {
            let flag = |key: &str| case[key].as_bool().unwrap();
            let got = describe(&compact_column_menu(
                flag("formatterAvailable"),
                flag("formatterActive"),
                flag("serverFilterAvailable"),
            ));
            assert_eq!(got, rows(&case), "{case}");
        }
    }

    #[test]
    fn header_menu_matches_vue() {
        let all = cases("headerMenu");
        assert!(all.len() >= 200);
        for case in all {
            let flag = |key: &str| case[key].as_bool().unwrap();
            let ctx = HeaderMenuContext {
                header_column: flag("headerColumn"),
                context_column: flag("contextColumn"),
                can_copy_alter_sql: flag("canCopyAlterSql"),
                can_filter: flag("canFilter"),
                has_sort: flag("hasSort"),
                sort_mode: mode(&case["sortMode"]),
                database_sort_enabled: flag("databaseSortEnabled"),
                frozen_count: case["frozenColumnCount"].as_u64().unwrap() as usize,
                context_visible_col: case["contextVisibleColIdx"].as_u64().map(|col| col as usize),
                has_column_selection: flag("hasColumnSelection"),
                selected_column_names: 0,
            };
            assert_eq!(describe(&header_context_menu(&ctx)), rows(&case), "{case}");
        }
    }

    fn one_column(json_values: &str, column_type: &str) -> CompactResult {
        let values: Vec<Value> = serde_json::from_str(json_values).expect("values");
        let rows: Vec<Value> = values.into_iter().map(|value| json!([value])).collect();
        let value = json!({ "columns": ["v"], "column_types": [column_type], "rows": rows, "affected_rows": 0, "execution_time_ms": 1 });
        let result: dbx_core::db::QueryResult = serde_json::from_value(value).expect("result");
        CompactResult::from(result)
    }

    #[test]
    fn local_sort_matches_vue() {
        let fixture = super::fixture();
        let sort = &fixture["localSort"];
        for case in sort["cases"].as_array().expect("cases") {
            let column_type = case["columnType"].as_str().unwrap();
            let result = one_column(case["json"].as_str().unwrap(), column_type);
            let direction = dir(&case["direction"]).expect("direction");
            let got = sorted_row_indexes(&result, 0, direction, Some(column_type).filter(|ty| !ty.is_empty()));
            let want: Vec<u32> =
                case["indexes"].as_array().unwrap().iter().map(|i| i.as_u64().unwrap() as u32).collect();
            assert_eq!(got, want, "{} {}", case["name"], case["direction"]);
        }
        let mut state = SortState::default();
        for step in sort["next"].as_array().expect("next") {
            state = next_sort_state(&state, step["column"].as_u64().unwrap() as usize);
            let want = &step["result"];
            if want.is_null() {
                assert_eq!((state.column, state.direction), (None, None), "{step}");
            } else {
                assert_eq!(state.column, want["column"].as_u64().map(|col| col as usize), "{step}");
                assert_eq!(state.direction, dir(&want["direction"]), "{step}");
            }
        }
        assert_eq!(dbx_gpui::grid::sort::collate("a01", "a1"), Ordering::Equal);
    }

    #[test]
    fn header_type_text_matches_vue() {
        for case in cases("headerType") {
            let meta = case["meta"].as_str().map(str::trim).filter(|ty| !ty.is_empty());
            let got = header_type_text(meta.or(case["result"].as_str()));
            assert_eq!(got, case["text"].as_str().unwrap(), "{case}");
        }
    }
}

/// Task 8: the footer rules (`dataGridPagination.ts`, `paginationPageSize.ts`, DataGrid.vue's
/// `canJumpLastPage`, `exportMenuItems` and the total-suffix `v-if` chain).
mod footer_parity {
    use dbx_gpui::grid::pagination::{
        can_go_next, can_jump_last, export_menu_items, normalize_page_size, page_size_options, total_suffix,
        ExportMenuContext, PageState, TotalState, TotalSuffix,
    };
    use serde_json::Value;

    use super::cases;

    fn opt_u64(value: &Value) -> Option<u64> {
        value.as_u64()
    }

    fn page_state(case: &Value) -> PageState {
        PageState {
            has_more: case["hasMore"].as_bool().unwrap(),
            row_count: case["rowCount"].as_u64().unwrap() as usize,
            page_size: case["pageSize"].as_u64().unwrap() as usize,
            page_offset: case["pageOffset"].as_u64().map(|v| v as usize),
            current_page: case["currentPage"].as_u64().unwrap() as usize,
            total: opt_u64(&case["totalRowCount"]),
            all_rows_loaded: case["allRowsLoaded"].as_bool().unwrap(),
            can_count: case.get("canCount").and_then(Value::as_bool).unwrap_or(false),
        }
    }

    fn suffix_json(suffix: TotalSuffix) -> Value {
        match suffix {
            TotalSuffix::WithAction { count, loading } => {
                serde_json::json!({ "key": suffix.key(), "count": count, "loading": loading })
            }
            TotalSuffix::Exact(count) | TotalSuffix::AtLeast(count) | TotalSuffix::Estimated(count) => {
                serde_json::json!({ "key": suffix.key(), "count": count })
            }
            TotalSuffix::Counting | TotalSuffix::CountAction => serde_json::json!({ "key": suffix.key() }),
        }
    }

    #[test]
    fn total_label_matches_vue() {
        let cases = cases("totalLabel");
        assert!(cases.len() >= 500, "{} cases", cases.len());
        for case in cases {
            let state = TotalState {
                manual_total: opt_u64(&case["manual"]),
                manual_loading: case["manualLoading"].as_bool().unwrap(),
                prop_total: opt_u64(&case["prop"]),
                prop_is_exact: case["propExact"].as_bool().unwrap(),
                estimated: case["estimated"].as_bool().unwrap(),
                prop_loading: case["propLoading"].as_bool().unwrap(),
                affected_rows: case["affected"].as_u64().unwrap(),
                row_count: case["rowCount"].as_u64().unwrap() as usize,
                can_count: case["canCount"].as_bool().unwrap(),
            };
            let got: Vec<Value> = total_suffix(&state).into_iter().map(suffix_json).collect();
            assert_eq!(Value::Array(got), case["suffixes"], "{case}");
        }
    }

    #[test]
    fn rerun_action_matches_vue() {
        for case in cases("rerunAction") {
            // `displayed` < 0 cannot come from a count; Vue's guard is replayed through a total
            // that the Rust state cannot hold, so only the non-negative cases are compared.
            let Some(displayed) = case["displayed"].as_i64() else {
                let state = TotalState {
                    can_count: case["canCount"].as_bool().unwrap(),
                    prop_is_exact: case["exact"].as_bool().unwrap(),
                    ..Default::default()
                };
                assert_eq!(state.show_rerun(), case["show"].as_bool().unwrap(), "{case}");
                continue;
            };
            if displayed < 0 {
                assert!(!case["show"].as_bool().unwrap(), "{case}");
                continue;
            }
            let state = TotalState {
                prop_total: Some(displayed as u64),
                prop_is_exact: case["exact"].as_bool().unwrap(),
                can_count: case["canCount"].as_bool().unwrap(),
                ..Default::default()
            };
            assert_eq!(state.show_rerun(), case["show"].as_bool().unwrap(), "{case}");
        }
    }

    #[test]
    fn can_go_next_matches_vue() {
        let cases = cases("canGoNext");
        assert!(cases.len() >= 500, "{} cases", cases.len());
        for case in cases {
            assert_eq!(can_go_next(&page_state(&case)), case["next"].as_bool().unwrap(), "{case}");
        }
    }

    #[test]
    fn can_jump_last_matches_vue() {
        for case in cases("canJumpLast") {
            assert_eq!(can_jump_last(&page_state(&case)), case["last"].as_bool().unwrap(), "{case}");
        }
    }

    #[test]
    fn page_size_options_match_vue() {
        for case in cases("pageSizeOptions") {
            let want: Vec<usize> =
                case["options"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();
            assert_eq!(page_size_options(case["current"].as_u64().unwrap() as usize), want, "{case}");
        }
    }

    #[test]
    fn normalize_page_size_matches_vue() {
        for case in cases("normalizePageSize") {
            let fallback = case["fallback"].as_u64().unwrap() as usize;
            assert_eq!(
                normalize_page_size(&case["value"], fallback) as u64,
                case["result"].as_u64().unwrap(),
                "{case}"
            );
        }
    }

    #[test]
    fn export_items_match_vue() {
        for case in cases("exportItems") {
            let ctx = ExportMenuContext {
                full_result_export: case["fullResultExport"].as_bool().unwrap(),
                results_with_sql: case["sql"].as_str().is_some_and(|sql| !sql.trim().is_empty()),
                all_results: case["allResults"].as_u64().unwrap() > 1,
                multi_row: case["multiRow"].as_bool().unwrap(),
            };
            let got: Vec<Value> = export_menu_items(&ctx)
                .into_iter()
                .map(|entry| serde_json::json!({ "key": entry.key, "separatorBefore": entry.separator_before }))
                .collect();
            assert_eq!(Value::Array(got), case["items"], "{case}");
        }
    }
}
