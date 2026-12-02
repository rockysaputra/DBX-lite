//! Form grid tests: the spike (Step 1), the pure model (Step 2), the view (Step 3) and the P3.3
//! end-review fixes (Reviewer B, I1-I6, M1-M10, fix-round item (e)).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    div, point, px, size, AnyElement, App, Background, Bounds, Context, Entity, FocusHandle, Focusable, Hsla,
    KeyBinding, Modifiers, MouseButton, Pixels, Point, Render, Subscription, TestAppContext, VisualTestContext, Window,
};
use serde_json::{json, Value};

use super::*;
use crate::icons::IconName;
use crate::theme::DbxTheme;
use crate::widgets::searchable_select::SearchableSelect;

gpui_kit::actions!(form_grid_test, [HostEscape]);

// ---- fixtures ------------------------------------------------------------------------------

/// `structureDensityMetrics.compact` (`TSE:548-565`).
const METRICS: FormGridMetrics = FormGridMetrics {
    font_size: 11.,
    cell_px: 6.,
    cell_py: 4.,
    header_py: 5.,
    control_height: 24.,
    control_px: 8.,
    icon_size: 14.,
    checkbox_size: 13.,
    line_height: 1.35,
};

const KEY: usize = 0;
const NAME: usize = 1;
const NULLABLE: usize = 2;
const TYPE: usize = 3;
const FALLBACK: [f32; 5] = [40., 120., 80., 120., 32.];
/// The grip column: `cell_px` on both sides of a `control_height` grip, so it is not clipped.
const GRIP_WIDTH: f32 = 40.;

#[derive(Clone, Debug, PartialEq)]
enum Call {
    Commit(usize, usize, CellValue),
    Move(usize, usize),
    Menu(usize),
}

#[derive(Clone)]
struct Row {
    key: String,
    name: String,
    name_disabled: bool,
    nullable: bool,
    nullable_disabled: bool,
    kind: String,
    dimmed: bool,
    current: bool,
}

impl Row {
    fn new(key: &str, name: &str) -> Self {
        Row {
            key: key.into(),
            name: name.into(),
            name_disabled: false,
            nullable: false,
            nullable_disabled: false,
            kind: "int".into(),
            dimmed: false,
            current: false,
        }
    }
}

/// A recording delegate: a Label, a Text, a Checkbox, a searchable Select and a grip column. With
/// `inputs`, the first column is a Custom cell holding one `InputState` per row.
struct Rec {
    columns: Vec<ColumnSpec>,
    rows: Vec<Row>,
    log: Rc<RefCell<Vec<Call>>>,
    allow_drop: bool,
    options: Rc<[String]>,
    labels: Rc<[(String, String)]>,
    inputs: Vec<Entity<InputState>>,
    configured: Rc<RefCell<Vec<(usize, usize)>>>,
    renders: Rc<Cell<usize>>,
    custom_header: bool,
}

impl Rec {
    fn new(count: usize) -> Self {
        let rows = (0..count)
            .map(|index| Row { nullable_disabled: index == 1, ..Row::new(&format!("r{index}"), &format!("a{index}")) })
            .collect();
        Rec {
            columns: vec![
                ColumnSpec::new("key", "", FALLBACK[0], 24., CellKind::Label).fixed(),
                ColumnSpec::new("name", "structureEditor.columnName", FALLBACK[1], 24., CellKind::Text { mono: false })
                    .slot(1),
                ColumnSpec::new("nullable", "structureEditor.nullable", FALLBACK[2], 24., CellKind::Checkbox).slot(2),
                ColumnSpec::new(
                    "type",
                    "structureEditor.dataType",
                    FALLBACK[3],
                    24.,
                    CellKind::Select { searchable: true, allow_custom: true, mono: false },
                )
                .slot(3),
                ColumnSpec::new("grip", "", GRIP_WIDTH, 24., CellKind::Custom).fixed(),
            ],
            rows,
            log: Rc::default(),
            allow_drop: true,
            options: ["__skip__", "int", "text", "varchar"].map(String::from).into(),
            labels: [("__skip__".to_string(), "Skip column".to_string())].into(),
            inputs: Vec::new(),
            configured: Rc::default(),
            renders: Rc::default(),
            custom_header: false,
        }
    }
}

impl FormGridDelegate for Rec {
    fn columns(&self) -> &[ColumnSpec] {
        &self.columns
    }

    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn row_key(&self, row: usize) -> String {
        self.rows[row].key.clone()
    }

    fn row_flags(&self, row: usize) -> RowFlags {
        let r = &self.rows[row];
        RowFlags {
            selectable: !r.dimmed,
            draggable: !r.dimmed,
            dimmed: r.dimmed,
            current: r.current,
            ..RowFlags::default()
        }
    }

    fn cell(&self, row: usize, col: usize) -> CellState {
        let r = &self.rows[row];
        match col {
            KEY => CellState { value: CellValue::Text(r.key.clone()), ..CellState::default() },
            NAME => CellState {
                value: CellValue::Text(r.name.clone()),
                disabled: r.name_disabled,
                placeholder: Some("name".into()),
                ..CellState::default()
            },
            NULLABLE => CellState {
                value: CellValue::Bool(r.nullable),
                disabled: r.nullable_disabled,
                caption: Some(if r.nullable { "Yes" } else { "No" }.into()),
                ..CellState::default()
            },
            TYPE => CellState {
                value: CellValue::Choice(r.kind.clone()),
                options: self.options.clone(),
                option_labels: self.labels.clone(),
                ..CellState::default()
            },
            _ => CellState::default(),
        }
    }

    fn commit(&mut self, row: usize, col: usize, value: CellValue, _: &mut Window, _: &mut Context<FormGrid<Self>>) {
        self.log.borrow_mut().push(Call::Commit(row, col, value.clone()));
        let r = &mut self.rows[row];
        match (col, value) {
            (NAME, CellValue::Text(text)) => r.name = text,
            (NULLABLE, CellValue::Bool(checked)) => r.nullable = checked,
            (TYPE, CellValue::Choice(choice)) => r.kind = choice,
            _ => {}
        }
    }

    fn render_custom(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<FormGrid<Self>>,
    ) -> AnyElement {
        if col == KEY && !self.inputs.is_empty() {
            return Input::new(&self.inputs[row]).into_any_element();
        }
        if row == 0 {
            self.renders.set(self.renders.get() + 1);
        }
        let enabled = !self.rows[row].dimmed;
        FormGrid::<Self>::grip(row, enabled, IconName::GripVertical, GripStyle::default(), &METRICS, cx)
    }

    fn custom_focus(&self, row: usize, col: usize, cx: &App) -> Vec<FocusHandle> {
        if col == KEY && !self.inputs.is_empty() {
            return vec![self.inputs[row].read(cx).focus_handle(cx)];
        }
        Vec::new()
    }

    fn render_header(&self, col: usize, _: &mut Window, _: &mut Context<FormGrid<Self>>) -> Option<AnyElement> {
        (self.custom_header && col == KEY)
            .then(|| div().debug_selector(|| "custom-header-0".into()).child("#").into_any_element())
    }

    fn configure_select(
        &self,
        row: usize,
        col: usize,
        select: &mut SearchableSelect,
        _: &mut Window,
        _: &mut Context<SearchableSelect>,
    ) {
        self.configured.borrow_mut().push((row, col));
        if col == TYPE {
            select.set_on_option_hover(Rc::new(|_, _| {}));
        }
    }

    fn can_drop(&self, _: usize, _: usize) -> bool {
        self.allow_drop
    }

    fn move_row(&mut self, source: usize, insertion: usize, _: &mut Window, _: &mut Context<FormGrid<Self>>) {
        self.log.borrow_mut().push(Call::Move(source, insertion));
        let order = moved_order(self.rows.len(), source, insertion);
        self.rows = order.into_iter().map(|index| self.rows[index].clone()).collect();
    }

    fn row_context_menu(&mut self, row: usize, _: Point<Pixels>, _: &mut Window, _: &mut Context<FormGrid<Self>>) {
        self.log.borrow_mut().push(Call::Menu(row));
    }
}

/// A parent view: the grid, then a Tab stop after it, and an Escape binding of its own (to see
/// what the grid lets through). `hidden` puts the grid under `display: none`.
struct Host {
    grid: Entity<FormGrid<Rec>>,
    after: FocusHandle,
    hidden: bool,
    escapes: usize,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("FormGridHost")
            .on_action(cx.listener(|this, _: &HostEscape, _, _| this.escapes += 1))
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1().min_h_0().when(self.hidden, |grid| grid.hidden()).child(self.grid.clone()))
            .child(div().id("form-grid-test-after").track_focus(&self.after).h(px(10.)).w_full())
    }
}

struct Mounted {
    grid: Entity<FormGrid<Rec>>,
    host: Option<Entity<Host>>,
    cx: VisualTestContext,
    log: Rc<RefCell<Vec<Call>>>,
    events: Rc<RefCell<Vec<FormGridEvent>>>,
}

fn leak(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
}

impl Mounted {
    fn bounds(&mut self, selector: String) -> Bounds<Pixels> {
        self.cx.debug_bounds(leak(selector.clone())).unwrap_or_else(|| panic!("{selector} not drawn"))
    }

    fn drawn(&mut self, selector: String) -> bool {
        self.cx.debug_bounds(leak(selector)).is_some()
    }

    fn cell(&mut self, row: usize, col: usize) -> Bounds<Pixels> {
        self.bounds(format!("form-grid-cell-{row}-{col}"))
    }

    fn click(&mut self, selector: String, modifiers: Modifiers) {
        let center = self.bounds(selector).center();
        self.cx.simulate_click(center, modifiers);
        self.cx.run_until_parked();
    }

    fn click_cell(&mut self, row: usize, col: usize) {
        self.click(format!("form-grid-cell-{row}-{col}"), Modifiers::none());
    }

    fn read<R>(&mut self, f: impl FnOnce(&FormGrid<Rec>, &gpui_kit::App) -> R) -> R {
        let grid = self.grid.clone();
        self.cx.update(|_, cx| f(grid.read(cx), cx))
    }

    fn update<R>(&mut self, f: impl FnOnce(&mut FormGrid<Rec>, &mut Window, &mut Context<FormGrid<Rec>>) -> R) -> R {
        let grid = self.grid.clone();
        let out = self.cx.update(|window, cx| grid.update(cx, |grid, cx| f(grid, window, cx)));
        self.cx.run_until_parked();
        out
    }

    fn commits(&self) -> Vec<Call> {
        self.log.borrow().iter().filter(|call| matches!(call, Call::Commit(..))).cloned().collect()
    }

    fn select_open(&mut self) -> bool {
        self.read(|grid, cx| grid.shared_select().read(cx).is_open())
    }

    fn editor_text(&mut self) -> String {
        self.read(|grid, cx| grid.editor().read(cx).value().to_string())
    }

    fn set_editor_text(&mut self, text: &str) {
        let text = text.to_string();
        self.update(move |grid, window, cx| grid.editor().update(cx, |input, cx| input.set_value(text, window, cx)));
    }

    fn grid_has_focus(&mut self) -> bool {
        let grid = self.grid.clone();
        self.cx.update(|window, cx| grid.read(cx).focus_handle().contains_focused(window, cx))
    }

    fn texts_changed(&self) -> Vec<(String, usize, String)> {
        self.events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                FormGridEvent::TextChanged { row_key, col, text } => Some((row_key.clone(), *col, text.clone())),
                _ => None,
            })
            .collect()
    }
}

/// Mounts the grid built by `build` (inside the window, so it can create entities) in an
/// `viewport` window; `hosted: Some(hidden)` puts it in a [`Host`].
fn mount_build(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut Window, &mut App) -> Rec + 'static,
    persistence: Option<WidthPersistence>,
    viewport: (f32, f32),
    hosted: Option<bool>,
) -> Mounted {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.bind_keys([KeyBinding::new("escape", HostEscape, Some("FormGridHost"))]);
    });
    let grid_slot: Rc<RefCell<Option<Entity<FormGrid<Rec>>>>> = Rc::default();
    let host_slot: Rc<RefCell<Option<Entity<Host>>>> = Rc::default();
    let (grid_out, host_out) = (grid_slot.clone(), host_slot.clone());
    let window = cx.add_window(move |window, cx| {
        let delegate = build(window, cx);
        let grid = cx.new(|cx| FormGrid::new(delegate, METRICS, persistence, window, cx));
        *grid_out.borrow_mut() = Some(grid.clone());
        match hosted {
            Some(hidden) => {
                let host = cx.new(|cx| Host { grid, after: cx.focus_handle().tab_stop(true), hidden, escapes: 0 });
                *host_out.borrow_mut() = Some(host.clone());
                gpui_kit::component::Root::new(host, window, cx)
            }
            None => gpui_kit::component::Root::new(grid, window, cx),
        }
    });
    let grid = grid_slot.borrow_mut().take().expect("grid");
    let host = host_slot.borrow_mut().take();
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(size(px(viewport.0), px(viewport.1)));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let log = cx.update(|_, cx| grid.read(cx).delegate().log.clone());
    let events: Rc<RefCell<Vec<FormGridEvent>>> = Rc::default();
    let sink = events.clone();
    cx.update(|_, cx| {
        let subscription =
            cx.subscribe(&grid, move |_, event: &FormGridEvent, _| sink.borrow_mut().push(event.clone()));
        std::mem::forget(subscription);
    });
    Mounted { grid, host, cx, log, events }
}

fn mount_with(
    cx: &mut TestAppContext,
    delegate: Rec,
    persistence: Option<WidthPersistence>,
    viewport: (f32, f32),
) -> Mounted {
    mount_build(cx, move |_, _| delegate, persistence, viewport, None)
}

fn mount(cx: &mut TestAppContext, rows: usize) -> Mounted {
    mount_with(cx, Rec::new(rows), None, (800., 600.))
}

fn mount_hosted(cx: &mut TestAppContext, delegate: Rec, viewport: (f32, f32), hidden: bool) -> Mounted {
    mount_build(cx, move |_, _| delegate, None, viewport, Some(hidden))
}

/// `rows` rows whose first column is a Custom cell holding one input each.
fn mount_custom_inputs(cx: &mut TestAppContext, rows: usize) -> Mounted {
    mount_build(
        cx,
        move |window, cx| {
            let mut rec = Rec::new(rows);
            rec.columns[KEY].kind = CellKind::Custom;
            rec.inputs = (0..rows).map(|_| cx.new(|cx| InputState::new(window, cx))).collect();
            rec
        },
        None,
        (800., 600.),
        None,
    )
}

fn near(a: Pixels, b: f32) -> bool {
    (f32::from(a) - b).abs() < 1.
}

/// Real `SettingsStore` over a temp dir (no owner data); keep the dir alive for the test.
fn install_settings(cx: &mut TestAppContext) -> tempfile::TempDir {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let services = crate::services::open(crate::app_paths::AppPaths::at(dir.path().join("data"))).expect("services");
    let rt = crate::services::runtime().unwrap();
    let settings = crate::settings::SettingsStore::open(services.storage.clone(), rt).expect("settings");
    cx.update(|cx| {
        cx.set_global(services);
        cx.set_global(settings);
    });
    dir
}

fn raw(m: &mut Mounted, key: &'static str) -> Option<Value> {
    m.read(|_, cx| cx.global::<crate::settings::SettingsStore>().raw(key).cloned())
}

/// Drags column `col`'s resize handle by `dx` px in four moves, then releases.
fn drag_resize(m: &mut Mounted, col: usize, dx: f32) {
    let handle = m.bounds(format!("form-grid-resize-{col}")).center();
    m.cx.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
    m.cx.run_until_parked();
    for step in 1..=4 {
        m.cx.simulate_mouse_move(
            point(handle.x + px(dx * step as f32 / 4.), handle.y),
            MouseButton::Left,
            Modifiers::none(),
        );
        m.cx.run_until_parked();
    }
    m.cx.simulate_mouse_up(point(handle.x + px(dx), handle.y), MouseButton::Left, Modifiers::none());
    m.cx.run_until_parked();
}

// ---- Step 1: spike -------------------------------------------------------------------------

/// The single editor follows the focus: Tab commits the Text cell once and moves to the next
/// focusable cell (the Checkbox, then the Select, then the next row's Text; the Label and the
/// Custom grip are skipped).
#[gpui_kit::test]
fn spike_text_commit_and_tab(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.update(|grid, window, cx| grid.focus_cell(CellRef { row: 0, col: NAME }, window, cx));
    assert_eq!(m.read(|grid, _| grid.editing_cell()), Some(CellRef { row: 0, col: NAME }));
    m.cx.simulate_input("alpha");
    m.cx.simulate_keystrokes("tab");
    m.cx.run_until_parked();
    assert_eq!(m.commits(), vec![Call::Commit(0, NAME, CellValue::Text("alpha".into()))]);
    assert_eq!(m.read(|grid, _| grid.focused_cell()), Some(CellRef { row: 0, col: NULLABLE }));
    assert_eq!(m.read(|grid, _| grid.editing_cell()), None);
    m.cx.simulate_keystrokes("tab");
    assert_eq!(m.read(|grid, _| grid.focused_cell()), Some(CellRef { row: 0, col: TYPE }));
    m.cx.simulate_keystrokes("tab");
    m.cx.run_until_parked();
    assert_eq!(m.read(|grid, _| grid.editing_cell()), Some(CellRef { row: 1, col: NAME }));
    assert_eq!(m.editor_text(), "a1", "the shared editor now holds row 1's text");
    assert_eq!(m.commits().len(), 1, "the first cell committed once");
}

/// The shared searchable select opens under the clicked cell's control (`px-[cell-px]
/// py-[cell-py]`), 4 px below it, left edges aligned.
#[gpui_kit::test]
fn spike_select_popover_anchor(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.click_cell(1, TYPE);
    assert!(m.select_open());
    let cell = m.cell(1, TYPE);
    let card = m.bounds("searchable-select-backdrop-card".into());
    let control_left = f32::from(cell.left()) + METRICS.cell_px;
    let control_bottom = f32::from(cell.top()) + METRICS.cell_py + METRICS.control_height;
    assert!(near(card.left(), control_left), "card {card:?}, cell {cell:?}");
    assert!(near(card.top(), control_bottom + 4.), "card {card:?}, cell {cell:?}");
    // The card is at least as wide as the control (and 192 px).
    assert!(f32::from(card.size.width) >= 192. - 0.5);
}

// ---- Step 2: model -------------------------------------------------------------------------

fn rows(keys: &[(&str, bool)]) -> Vec<(String, bool)> {
    keys.iter().map(|(key, selectable)| (key.to_string(), *selectable)).collect()
}

fn keys(list: &[&str]) -> Vec<String> {
    list.iter().map(|key| key.to_string()).collect()
}

const SHIFT: ClickMods = ClickMods { shift: true, secondary: false };
const MOD: ClickMods = ClickMods { shift: false, secondary: true };
const PLAIN: ClickMods = ClickMods { shift: false, secondary: false };

#[test]
fn click_selects_single_and_sets_anchor() {
    let all = rows(&[("a", true), ("b", true), ("c", true)]);
    let mut s = RowSelection::default();
    s.click(&all, "b", PLAIN);
    assert_eq!(s, RowSelection { selected: keys(&["b"]), active: Some("b".into()), anchor: Some("b".into()) });
    s.click(&all, "c", PLAIN);
    assert_eq!(s.selected, keys(&["c"]));
    assert_eq!(s.anchor.as_deref(), Some("c"));
}

/// `structureColumnSelectionRange` skips a dropped row inside the range (`TSS:1431-1434`).
#[test]
fn shift_click_selects_visible_range_keeping_anchor() {
    let all = rows(&[("a", true), ("b", false), ("c", true), ("d", true)]);
    let mut s = RowSelection::default();
    s.click(&all, "a", PLAIN);
    s.click(&all, "d", SHIFT);
    assert_eq!(s.selected, keys(&["a", "c", "d"]));
    assert_eq!(s.active.as_deref(), Some("d"));
    assert_eq!(s.anchor.as_deref(), Some("a"), "the anchor stays");
    // Upwards from the same anchor.
    s.click(&all, "c", SHIFT);
    assert_eq!(s.selected, keys(&["a", "c"]));
    // A stale anchor restarts the range at the clicked row.
    s.anchor = Some("gone".into());
    s.click(&all, "c", SHIFT);
    assert_eq!(s, RowSelection { selected: keys(&["c"]), active: Some("c".into()), anchor: Some("c".into()) });
}

#[test]
fn secondary_click_toggles_and_moves_anchor() {
    let all = rows(&[("a", true), ("b", true), ("c", true)]);
    let mut s = RowSelection::default();
    s.click(&all, "a", PLAIN);
    s.click(&all, "c", MOD);
    assert_eq!(s, RowSelection { selected: keys(&["a", "c"]), active: Some("c".into()), anchor: Some("c".into()) });
    // Toggling the active row off: `resolveColumnSelectionActiveId` falls back to the last selected row.
    s.click(&all, "c", MOD);
    assert_eq!(s, RowSelection { selected: keys(&["a"]), active: Some("a".into()), anchor: Some("c".into()) });
    s.click(&all, "a", MOD);
    assert_eq!(s, RowSelection { selected: vec![], active: None, anchor: Some("a".into()) });
}

#[test]
fn dimmed_row_is_not_selectable() {
    let all = rows(&[("a", true), ("b", false)]);
    let mut s = RowSelection::default();
    s.click(&all, "a", PLAIN);
    let before = s.clone();
    s.click(&all, "b", PLAIN);
    s.click(&all, "b", MOD);
    s.click(&all, "b", SHIFT);
    s.focus_in(&all, "b", false);
    assert_eq!(s, before);
    // A row marked for drop leaves the selection (`toggleDropColumn`).
    s.remove("a");
    assert_eq!(s, RowSelection::default());
}

fn fixture() -> Value {
    serde_json::from_str(include_str!("../../../tests/fixtures/structure-parity.json")).expect("fixture")
}

/// `isSyntheticContextMenuClick` over every input (button null/0/1/2 × ctrl × click 0/1/2), the
/// recorded `sfc` cases: only a ctrl + right press followed by a left click is synthetic.
#[test]
fn synthetic_context_menu_click_is_ignored() {
    let cases = fixture()["sfc"]["isSyntheticContextMenuClick"].as_array().cloned().expect("cases");
    assert_eq!(cases.len(), 24);
    for case in cases {
        let button = case["contextMenuButton"].as_u64().map(|n| n as u8);
        let ctrl = case["ctrl"].as_bool().unwrap();
        let click = case["clickButton"].as_u64().unwrap() as u8;
        assert_eq!(is_synthetic_context_menu_click(button, ctrl, click), case["result"].as_bool().unwrap(), "{case}");
    }
    for button in [None, Some(0u8), Some(1), Some(2)] {
        for ctrl in [false, true] {
            for click in [0u8, 1, 2] {
                let want = button == Some(2) && ctrl && click == 0;
                assert_eq!(is_synthetic_context_menu_click(button, ctrl, click), want, "{button:?} {ctrl} {click}");
            }
        }
    }
}

/// The recorded `helpers` cases of `structureColumnSelectionRange` and
/// `resolveColumnSelectionActiveId` (`TSS:8-15`, `:1423-1435`), which the selection model uses.
#[test]
fn selection_helpers_match_vue() {
    let helpers = fixture()["helpers"].as_array().cloned().expect("helpers");
    let mut seen = (0, 0);
    for case in helpers {
        let name = case["fn"].as_str().unwrap();
        if name != "structureColumnSelectionRange" && name != "resolveColumnSelectionActiveId" {
            continue;
        }
        let args = case["args"].as_array().unwrap();
        let rows: Vec<(String, bool)> = args[0]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| (row["id"].as_str().unwrap().to_string(), !row["markedForDrop"].as_bool().unwrap_or(false)))
            .collect();
        match name {
            "structureColumnSelectionRange" => {
                seen.0 += 1;
                let want: Vec<String> = serde_json::from_value(case["result"].clone()).unwrap();
                let got = selection_range(&rows, args[1].as_str().unwrap(), args[2].as_str().unwrap());
                assert_eq!(got, want, "{case}");
            }
            "resolveColumnSelectionActiveId" => {
                seen.1 += 1;
                let selected: Vec<String> = serde_json::from_value(args[1].clone()).unwrap();
                let want = case["result"].as_str().map(String::from);
                assert_eq!(resolve_active(&rows, &selected, args[2].as_str().unwrap()), want, "{case}");
            }
            _ => {}
        }
    }
    assert!(seen.0 >= 8 && seen.1 >= 6, "{seen:?}");
}

/// `columnPointerSelectionActive` (`TSE:2419-2424`): the focusin a press causes does not undo a
/// Ctrl/Shift multi-selection.
#[test]
fn focus_in_does_not_reset_pointer_multi_selection() {
    let all = rows(&[("a", true), ("b", true), ("c", true)]);
    let mut s = RowSelection::default();
    s.click(&all, "a", PLAIN);
    s.click(&all, "c", MOD);
    let multi = s.clone();
    s.focus_in(&all, "c", true);
    assert_eq!(s, multi);
    // Keyboard focus (no pointer) selects the row alone.
    s.focus_in(&all, "b", false);
    assert_eq!(s, RowSelection { selected: keys(&["b"]), active: Some("b".into()), anchor: Some("b".into()) });
    s.clear();
    assert_eq!(s, RowSelection::default());
    assert!(!s.contains("b"));
}

#[test]
fn insertion_index_from_point_matches_vue() {
    // Rows of 30 px from y 100.
    let rows = [(100., 30.), (130., 30.), (160., 30.)];
    assert_eq!(insertion_index_from_point(&rows, 50.), Some(0), "above the first row");
    assert_eq!(insertion_index_from_point(&rows, 110.), Some(0), "upper half of row 0");
    assert_eq!(insertion_index_from_point(&rows, 115.), Some(0), "the exact middle is the upper half");
    assert_eq!(insertion_index_from_point(&rows, 120.), Some(1), "lower half of row 0");
    assert_eq!(insertion_index_from_point(&rows, 140.), Some(1));
    assert_eq!(insertion_index_from_point(&rows, 189.), Some(3), "lower half of the last row");
    assert_eq!(insertion_index_from_point(&rows, 400.), Some(3), "below the last row");
    assert_eq!(insertion_index_from_point(&[], 10.), None);
    assert_eq!(insertion_index_in_row(4, 0., 20., 10.), 4);
    assert_eq!(insertion_index_in_row(4, 0., 20., 10.5), 5);
}

#[test]
fn moved_order_adjusts_for_removed_source() {
    assert_eq!(moved_order(4, 0, 3), vec![1, 2, 0, 3], "down: the insertion shifts by the removed row");
    assert_eq!(moved_order(4, 0, 4), vec![1, 2, 3, 0], "to the end");
    assert_eq!(moved_order(4, 3, 0), vec![3, 0, 1, 2], "up: no shift");
    assert_eq!(moved_order(4, 2, 1), vec![0, 2, 1, 3]);
    assert_eq!(moved_order(3, 5, 0), vec![0, 1, 2], "out of range keeps the order");
}

fn movable(n: usize) -> Vec<RowFlags> {
    vec![RowFlags { selectable: true, draggable: true, ..RowFlags::default() }; n]
}

#[test]
fn drop_at_source_or_next_is_rejected() {
    let flags = movable(4);
    assert!(!can_drop_generic(&flags, 1, 1), "before itself");
    assert!(!can_drop_generic(&flags, 1, 2), "after itself");
    assert!(can_drop_generic(&flags, 1, 0));
    assert!(can_drop_generic(&flags, 1, 3));
    assert!(can_drop_generic(&flags, 1, 4), "the end");
    assert!(!can_drop_generic(&flags, 1, 5), "past the end");
    assert!(!can_drop_generic(&flags, 4, 0), "no such row");
    let mut fixed = flags.clone();
    fixed[1].draggable = false;
    assert!(!can_drop_generic(&fixed, 1, 3), "not draggable");
}

#[test]
fn drop_across_dimmed_row_is_rejected() {
    let mut flags = movable(5);
    flags[2].dimmed = true;
    assert!(!can_drop_generic(&flags, 0, 4), "crosses the dropped row going down");
    assert!(!can_drop_generic(&flags, 4, 1), "crosses it going up");
    assert!(can_drop_generic(&flags, 0, 2), "stops above it");
    assert!(can_drop_generic(&flags, 4, 3), "stops below it");
    assert!(!can_drop_generic(&flags, 2, 0), "a dropped row cannot be dragged");
}

/// Cells: 3 rows × 4 columns; column 0 is a Label, (1, 2) is disabled.
fn focusable(cell: CellRef) -> bool {
    cell.col != 0 && cell != CellRef { row: 1, col: 2 }
}

#[test]
fn tab_order_skips_disabled_and_label_cells() {
    let c = |row, col| CellRef { row, col };
    assert_eq!(next_focus(3, 4, &focusable, None, false), Some(c(0, 1)));
    assert_eq!(next_focus(3, 4, &focusable, Some(c(0, 3)), false), Some(c(1, 1)), "the label is skipped");
    assert_eq!(next_focus(3, 4, &focusable, Some(c(1, 1)), false), Some(c(1, 3)), "the disabled cell is skipped");
    // M1: past the last stop the focus leaves the grid (the DOM order leaves the `<table>`).
    assert_eq!(next_focus(3, 4, &focusable, Some(c(2, 3)), false), None, "no wrap");
    assert_eq!(next_focus(3, 4, &|_| false, None, false), None);
    assert_eq!(next_focus(0, 4, &focusable, None, false), None);
}

#[test]
fn shift_tab_stops_at_first_cell() {
    let c = |row, col| CellRef { row, col };
    assert_eq!(next_focus(3, 4, &focusable, Some(c(0, 1)), true), None, "no wrap backwards");
    assert_eq!(next_focus(3, 4, &focusable, Some(c(1, 3)), true), Some(c(1, 1)));
    assert_eq!(next_focus(3, 4, &focusable, Some(c(1, 1)), true), Some(c(0, 3)));
    assert_eq!(next_focus(3, 4, &focusable, None, true), Some(c(2, 3)));
}

#[test]
fn resize_never_below_min() {
    assert_eq!(resize_width(120., 40., 24.), 160.);
    assert_eq!(resize_width(120., -500., 24.), 24.);
    assert_eq!(resize_width(120., f32::NAN, 24.), 24.);
}

/// `updateStructureHorizontalScrollbar` / `applyStructureHorizontalScrollbarDrag` /
/// `startStructureHorizontalScrollbarDrag` arithmetic (`TSE:1253-1335`).
#[test]
fn scrollbar_geometry_matches_vue() {
    assert_eq!(scrollbar_thumb(800., 0., 0.), (0., 100.), "no overflow: a full thumb");
    let (left, width) = scrollbar_thumb(400., 400., 200.);
    assert!((width - 50.).abs() < 1e-4 && (left - 25.).abs() < 1e-4, "{left} {width}");
    assert_eq!(scrollbar_thumb(10., 990., 0.).1, 6., "the thumb is at least 6 %");
    assert_eq!(scrollbar_thumb(400., 400., 900.).0, 50., "scrolled past the end clamps");
    // A 200 px track, the thumb at 50..150: a press inside keeps its offset, outside holds the middle.
    assert_eq!(scrollbar_grab(200., 25., 50., 60.), 10.);
    assert_eq!(scrollbar_grab(200., 25., 50., 10.), 50.);
    // The thumb's left edge follows the pointer over a 100 px travel, mapped onto 400 px of scroll.
    assert_eq!(scrollbar_drag_scroll(200., 50., 60., 10., 400.), 200.);
    assert_eq!(scrollbar_drag_scroll(200., 50., 0., 10., 400.), 0., "clamped at the start");
    assert_eq!(scrollbar_drag_scroll(200., 50., 500., 10., 400.), 400., "clamped at the end");
}

#[test]
fn cell_kind_mono_covers_text_and_select() {
    assert!(CellKind::Text { mono: true }.is_mono());
    assert!(CellKind::Select { searchable: true, allow_custom: true, mono: true }.is_mono());
    assert!(!CellKind::Select { searchable: false, allow_custom: false, mono: false }.is_mono());
    assert!(!CellKind::Label.is_mono() && !CellKind::Checkbox.is_mono() && !CellKind::Custom.is_mono());
}

/// An in-test `normalize`: 5 finite numbers, each at least 24.
fn normalize5(value: &Value, _: &str) -> Option<Vec<f32>> {
    let list = value.as_array().filter(|list| list.len() == 5)?;
    list.iter().map(|item| item.as_f64().filter(|n| n.is_finite()).map(|n| (n as f32).max(24.))).collect()
}

fn persistence_for(density: &'static str, persisted: Option<&'static [usize]>) -> WidthPersistence {
    WidthPersistence {
        storage_key: "dbx-structure-editor-index-column-widths",
        density,
        persisted,
        normalize: normalize5,
        fallback: &FALLBACK,
    }
}

fn persistence(persisted: Option<&'static [usize]>) -> WidthPersistence {
    persistence_for("compact", persisted)
}

#[test]
fn save_merges_into_other_densities() {
    let p = persistence(None);
    let row = json!({ "standard": [1, 2, 3, 4, 5] });
    let payload = save_widths_payload(&row, &p, &[40., 150., 80., 120., 32.], &FALLBACK).unwrap();
    assert_eq!(payload, json!({ "standard": [1, 2, 3, 4, 5], "compact": [40, 150, 80, 120, 32] }));
    // The JSON text Vue wrote to `localStorage` reads the same; anything else starts from `{}`.
    let text = Value::String(r#"{"comfortable":[9,9,9,9,9]}"#.into());
    let payload = save_widths_payload(&text, &p, &[40., 150., 80., 120., 32.5], &FALLBACK).unwrap();
    assert_eq!(payload, json!({ "comfortable": [9, 9, 9, 9, 9], "compact": [40, 150, 80, 120, 32.5] }));
    assert_eq!(
        save_widths_payload(&json!(7), &p, &FALLBACK, &FALLBACK),
        Some(json!({ "compact": [40, 120, 80, 120, 32] }))
    );
    // `normalize` rejects the widths: nothing to write.
    assert_eq!(save_widths_payload(&row, &p, &[1., 2.], &FALLBACK), None);
}

/// `PERSISTED_STRUCTURE_INDEX_COLUMN_WIDTHS`: only the listed entries are read and written.
#[test]
fn persisted_subset_keeps_fallback_for_other_columns() {
    let p = persistence(Some(&[0, 1]));
    let row = json!({ "compact": [50, 160, 90, 130, 40] });
    assert_eq!(load_widths(&row, &p, &FALLBACK), vec![50., 160., 80., 120., 32.]);
    let payload = save_widths_payload(&Value::Null, &p, &[55., 165., 99., 99., 99.], &FALLBACK).unwrap();
    assert_eq!(payload, json!({ "compact": [55, 165, 80, 120, 32] }));
}

#[test]
fn widths_load_ignores_bad_payload() {
    let p = persistence(None);
    for row in [
        Value::Null,
        json!("not json"),
        json!([1, 2, 3]),
        json!({ "compact": [1, 2] }),
        json!({ "compact": [1, "x", 3, 4, 5] }),
        json!({ "standard": [50, 50, 50, 50, 50] }),
    ] {
        assert_eq!(load_widths(&row, &p, &FALLBACK), FALLBACK.to_vec(), "{row}");
    }
    // A good payload is normalized (clamped to the min).
    assert_eq!(
        load_widths(&json!({ "compact": [1, 200, 80, 120, 32] }), &p, &FALLBACK),
        vec![24., 200., 80., 120., 32.]
    );
}

#[test]
fn cell_labels_follow_option_labels() {
    let state = CellState {
        value: CellValue::Choice("__skip__".into()),
        option_labels: [("__skip__".to_string(), "Skip column".to_string())].into(),
        ..CellState::default()
    };
    assert_eq!(state.display_label().as_deref(), Some("Skip column"));
    assert_eq!(state.label_of("id"), "id");
    assert_eq!(CellState::default().display_label(), None, "an empty value shows the placeholder");
}

// ---- Step 3: view --------------------------------------------------------------------------

#[gpui_kit::test]
fn typing_in_text_cell_commits_on_enter(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.click_cell(0, NAME);
    assert_eq!(m.read(|grid, _| grid.editing_cell()), Some(CellRef { row: 0, col: NAME }));
    assert_eq!(m.editor_text(), "a0");
    m.set_editor_text("");
    m.cx.simulate_input("beta");
    m.cx.simulate_keystrokes("enter");
    m.cx.run_until_parked();
    assert_eq!(m.commits(), vec![Call::Commit(0, NAME, CellValue::Text("beta".into()))]);
    assert_eq!(m.read(|grid, _| grid.editing_cell()), Some(CellRef { row: 0, col: NAME }), "Enter keeps the editor");
    // Leaving the cell without another change commits nothing more.
    m.click_cell(2, KEY);
    assert_eq!(m.commits().len(), 1);
}

/// Fix-round item (e): every keystroke is a `TextChanged` event (`v-model`), nothing commits until
/// Enter, Tab or blur, and Escape neither reverts the text nor stops at the grid.
#[gpui_kit::test]
fn typing_emits_text_changed_and_escape_propagates(cx: &mut TestAppContext) {
    let mut m = mount_hosted(cx, Rec::new(3), (800., 600.), false);
    m.update(|grid, window, cx| grid.focus_cell(CellRef { row: 0, col: NAME }, window, cx));
    m.cx.simulate_input("zzz");
    m.cx.run_until_parked();
    let want: Vec<(String, usize, String)> =
        ["z", "zz", "zzz"].iter().map(|text| ("r0".to_string(), NAME, text.to_string())).collect();
    assert_eq!(m.texts_changed(), want, "one event per keystroke");
    assert!(m.commits().is_empty(), "typing alone commits nothing");
    m.cx.simulate_keystrokes("escape");
    m.cx.run_until_parked();
    assert_eq!(m.read(|grid, _| grid.editing_cell()), Some(CellRef { row: 0, col: NAME }), "the edit stays open");
    assert_eq!(m.editor_text(), "zzz", "no revert");
    assert!(m.commits().is_empty());
    let host = m.host.clone().expect("host");
    assert_eq!(m.cx.update(|_, cx| host.read(cx).escapes), 1, "Escape propagates past the grid");
    // Tab commits the typed text once.
    m.cx.simulate_keystrokes("tab");
    m.cx.run_until_parked();
    assert_eq!(m.commits(), vec![Call::Commit(0, NAME, CellValue::Text("zzz".into()))]);
}

#[gpui_kit::test]
fn tab_moves_editor_to_next_editable_cell(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.update(|grid, window, cx| grid.focus_cell(CellRef { row: 1, col: NAME }, window, cx));
    m.cx.simulate_input("renamed");
    // (1, NULLABLE) is disabled: Tab goes from the name to the type.
    m.cx.simulate_keystrokes("tab");
    m.cx.run_until_parked();
    assert_eq!(m.read(|grid, _| grid.focused_cell()), Some(CellRef { row: 1, col: TYPE }));
    m.cx.simulate_keystrokes("tab");
    m.cx.run_until_parked();
    assert_eq!(m.read(|grid, _| grid.editing_cell()), Some(CellRef { row: 2, col: NAME }));
    m.cx.simulate_keystrokes("shift-tab");
    m.cx.simulate_keystrokes("shift-tab");
    m.cx.run_until_parked();
    assert_eq!(m.read(|grid, _| grid.editing_cell()), Some(CellRef { row: 1, col: NAME }));
    assert_eq!(m.editor_text(), "renamed");
    assert_eq!(m.commits(), vec![Call::Commit(1, NAME, CellValue::Text("renamed".into()))], "committed once");
    // Keyboard focus selects the row it enters.
    assert_eq!(m.read(|grid, _| grid.selection().selected.clone()), keys(&["r1"]));
}

#[gpui_kit::test]
fn checkbox_click_commits_toggle(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.click_cell(0, NULLABLE);
    assert_eq!(m.commits(), vec![Call::Commit(0, NULLABLE, CellValue::Bool(true))]);
    assert_eq!(m.read(|grid, _| grid.focused_cell()), Some(CellRef { row: 0, col: NULLABLE }));
    // Space toggles the focused checkbox back.
    m.cx.simulate_keystrokes("space");
    m.cx.run_until_parked();
    assert_eq!(m.commits().last(), Some(&Call::Commit(0, NULLABLE, CellValue::Bool(false))));
    // Owners hear each commit, by row key.
    assert!(m.events.borrow().contains(&FormGridEvent::CellCommitted {
        row_key: "r0".into(),
        col: NULLABLE,
        value: CellValue::Bool(false)
    }));
}

#[gpui_kit::test]
fn disabled_cell_ignores_click(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.click_cell(1, NULLABLE);
    assert!(m.commits().is_empty());
    assert_ne!(m.read(|grid, _| grid.focused_cell()), Some(CellRef { row: 1, col: NULLABLE }));
    // The press still selects the row (`tr @click`).
    assert_eq!(m.read(|grid, _| grid.selection().selected.clone()), keys(&["r1"]));
}

#[gpui_kit::test]
fn select_cell_opens_shared_popover_and_commits_choice(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.click_cell(0, TYPE);
    assert!(m.select_open());
    assert_eq!(m.read(|grid, cx| grid.shared_select().read(cx).value().to_string()), "int");
    m.click("form-grid-select-option-2".into(), Modifiers::none());
    assert!(!m.select_open());
    assert_eq!(m.commits(), vec![Call::Commit(0, TYPE, CellValue::Choice("text".into()))]);
    // The same select serves another row.
    m.click_cell(2, TYPE);
    assert!(m.select_open());
    m.click("form-grid-select-option-3".into(), Modifiers::none());
    assert_eq!(m.commits().last(), Some(&Call::Commit(2, TYPE, CellValue::Choice("varchar".into()))));
}

#[gpui_kit::test]
fn select_allows_custom_text_when_enabled(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.click_cell(0, TYPE);
    m.cx.simulate_input("geometry");
    m.cx.run_until_parked();
    m.cx.simulate_keystrokes("enter");
    m.cx.run_until_parked();
    assert_eq!(m.commits(), vec![Call::Commit(0, TYPE, CellValue::Choice("geometry".into()))]);
    // Without `allow_custom` the typed text is not offered.
    m.update(|grid, _, _| {
        grid.delegate_mut().columns[TYPE].kind = CellKind::Select { searchable: true, allow_custom: false, mono: false }
    });
    m.click_cell(1, TYPE);
    m.cx.simulate_input("geometry");
    m.cx.run_until_parked();
    assert_eq!(m.read(|grid, cx| grid.shared_select().read(cx).custom_value(cx)), None);
}

/// A non-searchable Select (reka `<Select>`): the grid's own list under the cell, labels shown,
/// arrows and Enter on the grid choose.
#[gpui_kit::test]
fn plain_select_opens_list_and_commits_choice(cx: &mut TestAppContext) {
    let mut rec = Rec::new(3);
    rec.columns[TYPE].kind = CellKind::Select { searchable: false, allow_custom: false, mono: false };
    let mut m = mount_with(cx, rec, None, (800., 600.));
    m.click_cell(0, TYPE);
    assert!(!m.select_open(), "the searchable card stays closed");
    let card = m.bounds("form-grid-plain-select-card".into());
    let cell = m.cell(0, TYPE);
    assert!(near(card.left(), f32::from(cell.left()) + METRICS.cell_px), "{card:?}");
    m.click("form-grid-plain-option-2".into(), Modifiers::none());
    assert_eq!(m.commits(), vec![Call::Commit(0, TYPE, CellValue::Choice("text".into()))]);
    assert!(m.cx.debug_bounds("form-grid-plain-select-card").is_none(), "closed");
    // Keyboard: Enter opens on the selected option ("text"), Down moves, Enter chooses.
    m.cx.simulate_keystrokes("enter");
    m.cx.run_until_parked();
    m.cx.simulate_keystrokes("down");
    m.cx.simulate_keystrokes("enter");
    m.cx.run_until_parked();
    assert_eq!(m.commits().last(), Some(&Call::Commit(0, TYPE, CellValue::Choice("varchar".into()))));
}

/// P3.9's `__skip__`: the cell and the card show the label, the commit carries the value.
#[gpui_kit::test]
fn select_shows_option_label_and_commits_value(cx: &mut TestAppContext) {
    let mut rec = Rec::new(3);
    rec.rows[2].kind = "__skip__".into();
    let mut m = mount_with(cx, rec, None, (800., 600.));
    assert_eq!(m.read(|grid, _| grid.delegate().cell(2, TYPE).display_label()), Some("Skip column".into()));
    m.click_cell(2, TYPE);
    assert_eq!(m.read(|grid, cx| grid.shared_select().read(cx).selected_label()), "Skip column");
    m.cx.simulate_keystrokes("escape");
    m.cx.run_until_parked();
    assert!(!m.select_open());
    m.click_cell(0, TYPE);
    m.click("form-grid-select-option-0".into(), Modifiers::none());
    assert_eq!(m.commits(), vec![Call::Commit(0, TYPE, CellValue::Choice("__skip__".into()))]);
}

#[gpui_kit::test]
fn scroll_offset_round_trips(cx: &mut TestAppContext) {
    let mut m = mount_with(cx, Rec::new(60), None, (800., 300.));
    assert_eq!(m.read(|grid, _| grid.scroll_offset()), Point::default());
    m.update(|grid, _, cx| grid.set_scroll_offset(point(px(0.), px(-120.)), cx));
    assert_eq!(m.read(|grid, _| grid.scroll_offset()), point(px(0.), px(-120.)));
    // The rows moved up by the offset.
    let first = m.bounds("form-grid-row-r0".into());
    let header = m.bounds("form-grid-header".into());
    assert!(near(first.top(), f32::from(header.top()) + METRICS.header_height() - 120.), "{first:?}");
}

/// `onColResize` (`TSE:827-846`): the width follows the pointer and is saved once, on release.
#[gpui_kit::test]
fn header_drag_resizes_and_saves_on_mouse_up_only(cx: &mut TestAppContext) {
    let _dir = install_settings(cx);
    let p = persistence(None);
    let key = p.storage_key;
    let mut m = mount_with(cx, Rec::new(3), Some(p), (800., 600.));
    assert_eq!(raw(&mut m, key), None);
    assert_eq!(m.read(|grid, _| grid.widths().to_vec()), vec![40., 120., 80., 120., GRIP_WIDTH]);
    let handle = m.bounds(format!("form-grid-resize-{NAME}")).center();
    m.cx.simulate_mouse_down(handle, MouseButton::Left, Modifiers::none());
    m.cx.run_until_parked();
    for step in 1..=4 {
        m.cx.simulate_mouse_move(
            point(handle.x + px(10. * step as f32), handle.y),
            MouseButton::Left,
            Modifiers::none(),
        );
        m.cx.run_until_parked();
    }
    assert_eq!(m.read(|grid, _| grid.widths()[NAME]), 160.);
    assert_eq!(raw(&mut m, key), None, "nothing is written while dragging");
    assert!(m.events.borrow().is_empty());
    m.cx.simulate_mouse_up(point(handle.x + px(40.), handle.y), MouseButton::Left, Modifiers::none());
    m.cx.run_until_parked();
    assert_eq!(raw(&mut m, key), Some(json!({ "compact": [40, 160, 80, 120, 32] })));
    let widths = vec![40., 160., 80., 120., GRIP_WIDTH];
    assert_eq!(*m.events.borrow(), vec![FormGridEvent::WidthsChanged(widths)]);
    assert!(near(m.cell(0, NAME).size.width, 160.), "the cells follow");
}

fn drag_grip(m: &mut Mounted, source: usize, target_row: usize) {
    let grip = m.bounds(format!("form-grid-grip-{source}")).center();
    let target = m.bounds(format!("form-grid-row-r{target_row}"));
    let to = point(grip.x, target.top() + target.size.height * 0.75);
    m.cx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::none());
    m.cx.run_until_parked();
    for step in 1..=5 {
        let y = grip.y + (to.y - grip.y) * (step as f32 / 5.);
        m.cx.simulate_mouse_move(point(grip.x, y), MouseButton::Left, Modifiers::none());
        m.cx.run_until_parked();
    }
    m.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    m.cx.run_until_parked();
}

#[gpui_kit::test]
fn grip_drag_moves_row_when_delegate_allows(cx: &mut TestAppContext) {
    let mut m = mount(cx, 4);
    // The lower half of row 2 is insertion 3.
    drag_grip(&mut m, 0, 2);
    let moves: Vec<Call> = m.log.borrow().iter().filter(|call| matches!(call, Call::Move(..))).cloned().collect();
    assert_eq!(moves, vec![Call::Move(0, 3)]);
    assert!(m.events.borrow().contains(&FormGridEvent::RowMoved { from: 0, to: 3 }));
    let order: Vec<String> = m.read(|grid, _| grid.delegate().rows.iter().map(|row| row.key.clone()).collect());
    assert_eq!(order, keys(&["r1", "r2", "r0", "r3"]));
}

#[gpui_kit::test]
fn grip_drag_rejected_calls_nothing(cx: &mut TestAppContext) {
    let mut rec = Rec::new(4);
    rec.allow_drop = false;
    let mut m = mount_with(cx, rec, None, (800., 600.));
    drag_grip(&mut m, 0, 2);
    assert!(!m.log.borrow().iter().any(|call| matches!(call, Call::Move(..))));
    assert!(!m.events.borrow().iter().any(|event| matches!(event, FormGridEvent::RowMoved { .. })));
}

/// A dimmed row in between blocks the generic rule, even when the delegate allows the drop.
#[gpui_kit::test]
fn grip_drag_across_dimmed_row_calls_nothing(cx: &mut TestAppContext) {
    let mut rec = Rec::new(4);
    rec.rows[1].dimmed = true;
    let mut m = mount_with(cx, rec, None, (800., 600.));
    drag_grip(&mut m, 0, 2);
    assert!(!m.log.borrow().iter().any(|call| matches!(call, Call::Move(..))));
    assert!(!m.events.borrow().iter().any(|event| matches!(event, FormGridEvent::RowMoved { .. })));
}

#[gpui_kit::test]
fn ctrl_click_and_shift_click_select_rows(cx: &mut TestAppContext) {
    let mut m = mount(cx, 4);
    m.click(format!("form-grid-cell-0-{KEY}"), Modifiers::none());
    m.click(format!("form-grid-cell-2-{KEY}"), Modifiers::control());
    assert_eq!(
        m.read(|grid, _| grid.selection().clone()),
        RowSelection { selected: keys(&["r0", "r2"]), active: Some("r2".into()), anchor: Some("r2".into()) }
    );
    m.click(format!("form-grid-cell-3-{KEY}"), Modifiers::shift());
    assert_eq!(
        m.read(|grid, _| grid.selection().clone()),
        RowSelection { selected: keys(&["r2", "r3"]), active: Some("r3".into()), anchor: Some("r2".into()) }
    );
    // Cmd is the other Mod key (`metaKey`).
    m.click(format!("form-grid-cell-0-{KEY}"), Modifiers::command());
    assert_eq!(m.read(|grid, _| grid.selection().selected.clone()), keys(&["r2", "r3", "r0"]));
    assert!(m.events.borrow().iter().filter(|event| **event == FormGridEvent::SelectionChanged).count() >= 4);
}

#[gpui_kit::test]
fn right_click_routes_context_menu(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    let center = m.cell(1, KEY).center();
    m.cx.simulate_mouse_down(center, MouseButton::Right, Modifiers::none());
    m.cx.simulate_mouse_up(center, MouseButton::Right, Modifiers::none());
    m.cx.run_until_parked();
    assert_eq!(*m.log.borrow(), vec![Call::Menu(1)]);
    assert!(m.read(|grid, _| grid.selection().selected.is_empty()), "a right click selects nothing");
}

#[gpui_kit::test]
fn scroll_to_row_brings_row_into_view(cx: &mut TestAppContext) {
    let mut m = mount_with(cx, Rec::new(60), None, (800., 300.));
    let viewport = m.bounds("form-grid-scroll".into());
    let before = m.bounds("form-grid-row-r50".into());
    assert!(before.top() > viewport.bottom(), "row 50 starts below the view");
    m.update(|grid, _, cx| grid.scroll_to_row(50, cx));
    m.cx.run_until_parked();
    let row = m.bounds("form-grid-row-r50".into());
    assert!(row.bottom() <= viewport.bottom() + px(0.5), "{row:?} in {viewport:?}");
    assert!(row.top() >= viewport.top() + px(METRICS.header_height() - 0.5), "below the sticky header");
    // And back up: the row lands just under the header.
    m.update(|grid, _, cx| grid.scroll_to_row(0, cx));
    m.cx.run_until_parked();
    let first = m.bounds("form-grid-row-r0".into());
    assert!(near(first.top(), f32::from(viewport.top()) + METRICS.header_height()), "{first:?}");
}

// ---- end-review fixes ----------------------------------------------------------------------

/// I1: the open edit is held by row key. A row inserted above moves it down with its row, and Tab
/// commits to that row.
#[gpui_kit::test]
fn edit_follows_row_key_after_insert_above(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.update(|grid, window, cx| grid.focus_cell(CellRef { row: 1, col: NAME }, window, cx));
    m.cx.simulate_input("x");
    m.cx.run_until_parked();
    m.update(|grid, _, cx| {
        grid.delegate_mut().rows.insert(0, Row::new("new", "fresh"));
        grid.refresh(cx);
    });
    assert_eq!(m.read(|grid, _| grid.editing_cell()), Some(CellRef { row: 2, col: NAME }));
    assert_eq!(m.read(|grid, _| grid.focused_cell()), Some(CellRef { row: 2, col: NAME }));
    m.cx.simulate_keystrokes("tab");
    m.cx.run_until_parked();
    assert_eq!(m.commits(), vec![Call::Commit(2, NAME, CellValue::Text("x".into()))]);
    let (key, name, fresh) = m.read(|grid, _| {
        let rows = &grid.delegate().rows;
        (rows[2].key.clone(), rows[2].name.clone(), rows[0].name.clone())
    });
    assert_eq!((key.as_str(), name.as_str()), ("r1", "x"), "the edit landed on its own row");
    assert_eq!(fresh, "fresh", "the inserted row is untouched");
    assert!(m.events.borrow().contains(&FormGridEvent::CellCommitted {
        row_key: "r1".into(),
        col: NAME,
        value: CellValue::Text("x".into())
    }));
}

/// I1: a removed row takes its open edit (and the cell focus) with it; nothing is committed to
/// the row that took its index.
#[gpui_kit::test]
fn edit_dropped_when_row_removed(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.update(|grid, window, cx| grid.focus_cell(CellRef { row: 1, col: NAME }, window, cx));
    m.cx.simulate_input("x");
    m.cx.run_until_parked();
    m.update(|grid, _, cx| {
        grid.delegate_mut().rows.remove(1);
        grid.refresh(cx);
    });
    assert_eq!(m.read(|grid, _| grid.editing_cell()), None);
    assert_eq!(m.read(|grid, _| grid.focused_cell()), None);
    m.cx.simulate_keystrokes("tab");
    m.cx.run_until_parked();
    assert!(m.commits().is_empty());
    assert_eq!(m.read(|grid, _| grid.delegate().rows[1].name.clone()), "a2", "row r2 kept its name");
}

/// P3.4 B3: an open edit whose cell turns disabled (Vue's `<Input :disabled>`, the row marked for
/// drop) is dropped without a commit; the hidden editor gives the focus back to the grid and
/// further typing changes nothing.
#[gpui_kit::test]
fn edit_dropped_when_cell_turns_disabled(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.cx.update(|window, _| window.activate_window());
    m.update(|grid, window, cx| grid.focus_cell(CellRef { row: 1, col: NAME }, window, cx));
    m.cx.simulate_input("x");
    m.cx.run_until_parked();
    let typed = m.texts_changed().len();
    assert!(typed > 0, "the keystroke reached the owner");
    m.update(|grid, _, cx| {
        grid.delegate_mut().rows[1].name_disabled = true;
        grid.refresh(cx);
    });
    assert_eq!(m.read(|grid, _| grid.editing_cell()), None, "the edit is gone");
    let grid = m.grid.clone();
    let editor_focused = m.cx.update(|window, cx| grid.read(cx).editor().read(cx).focus_handle(cx).is_focused(window));
    assert!(!editor_focused, "the hidden editor lost the focus");
    m.cx.simulate_input("y");
    m.cx.run_until_parked();
    assert_eq!(m.texts_changed().len(), typed, "no text reaches a disabled cell");
    assert!(m.commits().is_empty(), "nothing was committed");
    assert_eq!(m.read(|grid, _| grid.delegate().rows[1].name.clone()), "a1");
}

/// I2: a Custom cell's input is a Tab stop. Tab from it moves to the next cell of its own row, and
/// Shift+Tab comes back to it.
#[gpui_kit::test]
fn tab_from_custom_input_moves_to_next_cell_in_its_row(cx: &mut TestAppContext) {
    let mut m = mount_custom_inputs(cx, 3);
    // An earlier focus elsewhere must not be where Tab starts from.
    m.update(|grid, window, cx| grid.focus_cell(CellRef { row: 0, col: NAME }, window, cx));
    let input = m.read(|grid, cx| grid.delegate().inputs[2].read(cx).focus_handle(cx));
    m.update(|_, window, cx| window.focus(&input, cx));
    assert_eq!(m.read(|grid, _| grid.focused_cell()), Some(CellRef { row: 2, col: KEY }));
    m.cx.simulate_keystrokes("tab");
    m.cx.run_until_parked();
    assert_eq!(m.read(|grid, _| grid.focused_cell()), Some(CellRef { row: 2, col: NAME }));
    assert_eq!(m.read(|grid, _| grid.editing_cell()), Some(CellRef { row: 2, col: NAME }));
    m.cx.simulate_keystrokes("shift-tab");
    m.cx.run_until_parked();
    assert_eq!(m.read(|grid, _| grid.focused_cell()), Some(CellRef { row: 2, col: KEY }));
    let back = m.cx.update(|window, _| input.is_focused(window));
    assert!(back, "the Custom cell's input has the focus again");
}

/// I2: focus entering a Custom cell's input selects its row (`@focusin`, `TSE:2419`).
#[gpui_kit::test]
fn custom_input_focus_selects_row(cx: &mut TestAppContext) {
    let mut m = mount_custom_inputs(cx, 3);
    let input = m.read(|grid, cx| grid.delegate().inputs[1].read(cx).focus_handle(cx));
    m.update(|_, window, cx| window.focus(&input, cx));
    assert_eq!(m.read(|grid, _| grid.focused_cell()), Some(CellRef { row: 1, col: KEY }));
    assert_eq!(m.read(|grid, _| grid.selection().selected.clone()), keys(&["r1"]));
    assert!(m.events.borrow().contains(&FormGridEvent::SelectionChanged));
}

/// I3: a press that no cell takes (a label) leaves no cell focused, so Space does not toggle the
/// checkbox pressed before.
#[gpui_kit::test]
fn press_on_label_cell_clears_cell_focus(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.click_cell(0, NULLABLE);
    assert_eq!(m.commits(), vec![Call::Commit(0, NULLABLE, CellValue::Bool(true))]);
    m.click_cell(2, KEY);
    assert_eq!(m.read(|grid, _| grid.focused_cell()), None);
    m.cx.simulate_keystrokes("space");
    m.cx.run_until_parked();
    assert_eq!(m.commits().len(), 1, "Space reached no checkbox");
    assert_eq!(m.read(|grid, _| grid.selection().selected.clone()), keys(&["r2"]), "the press selected row 2");
}

/// The owner of I4's test: it hears the grid only through events.
struct Owner {
    grid: Entity<FormGrid<Rec>>,
    seen: Vec<FormGridEvent>,
    _subscription: Subscription,
}

/// I4: an owner that calls `focus_cell` inside its own update while an edit is open gets the commit
/// as an event after its update, with no re-entry.
#[gpui_kit::test]
fn owner_focus_cell_during_open_edit_does_not_reenter(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    let grid = m.grid.clone();
    let owner = m.cx.update(|_, cx| {
        cx.new(|cx| {
            let subscription =
                cx.subscribe(&grid, |owner: &mut Owner, _, event: &FormGridEvent, _| owner.seen.push(event.clone()));
            Owner { grid, seen: Vec::new(), _subscription: subscription }
        })
    });
    m.update(|grid, window, cx| grid.focus_cell(CellRef { row: 0, col: NAME }, window, cx));
    m.cx.simulate_input("x");
    m.cx.run_until_parked();
    let committed = |seen: &[FormGridEvent]| {
        seen.iter().filter(|event| matches!(event, FormGridEvent::CellCommitted { .. })).cloned().collect::<Vec<_>>()
    };
    let during = m.cx.update(|window, cx| {
        owner.update(cx, |owner, cx| {
            let grid = owner.grid.clone();
            grid.update(cx, |grid, cx| grid.focus_cell(CellRef { row: 1, col: NAME }, window, cx));
            committed(&owner.seen).len()
        })
    });
    assert_eq!(during, 0, "the event is not delivered inside the owner's update");
    m.cx.run_until_parked();
    let after = m.cx.update(|_, cx| committed(&owner.read(cx).seen));
    assert_eq!(
        after,
        vec![FormGridEvent::CellCommitted { row_key: "r0".into(), col: NAME, value: CellValue::Text("x".into()) }]
    );
    assert_eq!(m.read(|grid, _| grid.editing_cell()), Some(CellRef { row: 1, col: NAME }));
}

/// I5: the horizontal bar under a grid wider than its panel; dragging its thumb scrolls the cells
/// in proportion (`applyStructureHorizontalScrollbarDrag`).
#[gpui_kit::test]
fn horizontal_scrollbar_drag_scrolls_cells(cx: &mut TestAppContext) {
    let mut rec = Rec::new(60);
    // 40 + 920 + 80 + 120 + 40 = 1200 px of columns.
    rec.columns[NAME].width = 920.;
    let content = 1200.;
    let mut m = mount_with(cx, rec, None, (800., 300.));
    assert!(m.drawn("form-grid-vscrollbar".into()), "60 rows overflow 300 px");
    let track = m.bounds("form-grid-hscrollbar".into());
    let thumb = m.bounds("form-grid-hscrollbar-thumb".into());
    let viewport = m.bounds("form-grid-scroll".into());
    assert!(near(track.top(), f32::from(viewport.bottom())), "the bar sits under the rows");
    assert!(near(track.size.height, HORIZONTAL_SCROLLBAR_HEIGHT));
    let client = f32::from(viewport.size.width);
    let track_width = f32::from(track.size.width);
    let thumb_width = track_width * (client / content * 100.).clamp(6., 100.) / 100.;
    assert!(near(thumb.size.width, thumb_width), "{thumb:?}");
    let cell_left = f32::from(m.cell(0, NAME).left());
    let start = thumb.center();
    m.cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    m.cx.run_until_parked();
    for step in 1..=4 {
        m.cx.simulate_mouse_move(point(start.x + px(25. * step as f32), start.y), MouseButton::Left, Modifiers::none());
        m.cx.run_until_parked();
    }
    m.cx.simulate_mouse_up(point(start.x + px(100.), start.y), MouseButton::Left, Modifiers::none());
    m.cx.run_until_parked();
    let expected = 100. / (track_width - thumb_width) * (content - client);
    let scrolled = -f32::from(m.read(|grid, _| grid.scroll_offset()).x);
    assert!((scrolled - expected).abs() < 2., "scrolled {scrolled}, expected {expected}");
    assert!(near(m.cell(0, NAME).left(), cell_left - scrolled), "the cells moved with the scroll");
    // P3.4 item (c): the owner hears the drag's scroll, as the scroller's `scroll` event.
    assert!(m.events.borrow().contains(&FormGridEvent::Scrolled), "the drag reported its scroll");
    // Released: a later move does nothing.
    m.cx.simulate_mouse_move(point(start.x + px(200.), start.y), None, Modifiers::none());
    m.cx.run_until_parked();
    assert_eq!(-f32::from(m.read(|grid, _| grid.scroll_offset()).x), scrolled);
}

/// I5: no overflow, no scrollbars (`v-if="hasStructureHorizontalOverflow"`).
#[gpui_kit::test]
fn scrollbar_hidden_without_overflow(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    assert!(!m.drawn("form-grid-hscrollbar".into()));
    assert!(!m.drawn("form-grid-vscrollbar".into()));
}

/// I6 (a): a Select column can be `font-mono` like Vue's Type trigger; its painted control is drawn.
#[gpui_kit::test]
fn select_cell_can_be_mono(cx: &mut TestAppContext) {
    let mut rec = Rec::new(2);
    rec.columns[TYPE].kind = CellKind::Select { searchable: true, allow_custom: true, mono: true };
    let mut m = mount_with(cx, rec, None, (800., 600.));
    assert!(m.read(|grid, _| grid.delegate().columns()[TYPE].kind.is_mono()));
    assert!(m.drawn(format!("form-grid-control-0-{TYPE}")));
    // The card still opens and commits as before.
    m.click_cell(0, TYPE);
    assert!(m.select_open());
}

/// I6 (b): `configure_select` runs on each open for the cell's column, after a reset, so a hover
/// callback set for the Type column does not leak into another column.
#[gpui_kit::test]
fn configure_select_runs_per_column_on_open(cx: &mut TestAppContext) {
    let mut rec = Rec::new(3);
    rec.columns[NAME].kind = CellKind::Select { searchable: true, allow_custom: false, mono: false };
    let configured = rec.configured.clone();
    let mut m = mount_with(cx, rec, None, (800., 600.));
    let hover = |m: &mut Mounted| m.read(|grid, cx| grid.shared_select().read(cx).has_option_hover());
    m.click_cell(0, NAME);
    assert!(m.select_open());
    assert!(!hover(&mut m));
    m.cx.simulate_keystrokes("escape");
    m.cx.run_until_parked();
    m.click_cell(1, TYPE);
    assert!(hover(&mut m), "the Type column set its hover callback");
    m.cx.simulate_keystrokes("escape");
    m.cx.run_until_parked();
    m.click_cell(2, NAME);
    assert!(!hover(&mut m), "reset before the next column configures");
    assert_eq!(*configured.borrow(), vec![(0, NAME), (1, TYPE), (2, NAME)]);
}

/// I6 (c): the delegate can draw a header cell's content (the actions column's "#" box).
#[gpui_kit::test]
fn custom_header_renders(cx: &mut TestAppContext) {
    let mut rec = Rec::new(2);
    rec.custom_header = true;
    let mut m = mount_with(cx, rec, None, (800., 600.));
    let header = m.bounds("form-grid-header".into());
    let custom = m.bounds("custom-header-0".into());
    assert!(header.contains(&custom.center()), "{custom:?} in {header:?}");
}

/// M1: Tab past the last stop leaves the grid (to the next Tab stop of the window).
#[gpui_kit::test]
fn tab_past_last_cell_leaves_grid(cx: &mut TestAppContext) {
    let mut m = mount_hosted(cx, Rec::new(3), (800., 600.), false);
    m.update(|grid, window, cx| grid.focus_cell(CellRef { row: 2, col: TYPE }, window, cx));
    assert!(m.grid_has_focus());
    m.cx.simulate_keystrokes("tab");
    m.cx.run_until_parked();
    assert!(!m.grid_has_focus(), "the focus left the grid");
    assert_eq!(m.read(|grid, _| grid.focused_cell()), None);
}

/// M2: the focused cell's control stays transparent on a current row (`td:focus-within` beats the
/// current row's solid controls), while an unfocused control on that row is solid.
#[gpui_kit::test]
fn focused_cell_control_is_transparent_on_current_row(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.click_cell(0, TYPE);
    m.cx.simulate_keystrokes("escape");
    m.cx.run_until_parked();
    assert_eq!(m.read(|grid, _| grid.focused_cell()), Some(CellRef { row: 0, col: TYPE }));
    assert_eq!(m.read(|grid, _| grid.selection().selected.clone()), keys(&["r0"]));
    let solid = Background::from(Hsla::from(m.cx.update(|_, cx| DbxTheme::get(cx).background)));
    let scale = m.cx.update(|window, _| window.scale_factor());
    let quads = m.cx.update(|window, _| window.painted_quads());
    let painted_solid = |m: &mut Mounted, selector: String| {
        let target = m.bounds(selector).scale(scale);
        quads.iter().any(|quad| quad.bounds == target && quad.background == solid)
    };
    assert!(!painted_solid(&mut m, format!("form-grid-control-0-{TYPE}")), "the focused control is transparent");
    assert!(painted_solid(&mut m, format!("form-grid-control-0-{NAME}")), "the other control on the row is solid");
}

/// M3: the wheel over the sticky header scrolls the rows.
#[gpui_kit::test]
fn wheel_over_header_scrolls_rows(cx: &mut TestAppContext) {
    let mut m = mount_with(cx, Rec::new(60), None, (800., 300.));
    let header = m.bounds("form-grid-header".into());
    m.cx.simulate_event(gpui_kit::ScrollEvent {
        position: header.center(),
        delta: gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-60.))),
        modifiers: Modifiers::none(),
        touch_phase: gpui_kit::TouchPhase::Moved,
        ..Default::default()
    });
    m.cx.run_until_parked();
    assert!(m.read(|grid, _| grid.scroll_offset()).y < px(0.));
}

/// M4: with a select open, one press on another cell closes the card and reaches the cell; a press
/// on the open cell itself only closes it.
#[gpui_kit::test]
fn press_on_other_cell_while_select_open_focuses_it(cx: &mut TestAppContext) {
    let mut m = mount(cx, 3);
    m.click_cell(0, TYPE);
    assert!(m.select_open());
    m.click_cell(1, NAME);
    assert!(!m.select_open());
    assert_eq!(m.read(|grid, _| grid.editing_cell()), Some(CellRef { row: 1, col: NAME }));
    m.click_cell(2, TYPE);
    assert!(m.select_open());
    m.click_cell(2, TYPE);
    assert!(!m.select_open(), "a press on the open trigger closes it");
}

/// M5: the press that opens the editor puts the caret under the pointer, not at the end.
#[gpui_kit::test]
fn click_places_caret_at_pointer(cx: &mut TestAppContext) {
    let mut rec = Rec::new(3);
    rec.rows[0].name = "a0abc".into();
    let mut m = mount_with(cx, rec, None, (800., 600.));
    let cell = m.cell(0, NAME);
    // Just inside the text's start: past the cell padding, the control padding and its border.
    let at = point(cell.left() + px(METRICS.cell_px + METRICS.control_px + 2.), cell.center().y);
    m.cx.simulate_click(at, Modifiers::none());
    m.cx.run_until_parked();
    assert_eq!(m.read(|grid, _| grid.editing_cell()), Some(CellRef { row: 0, col: NAME }));
    m.cx.simulate_input("X");
    m.cx.run_until_parked();
    let text = m.editor_text();
    assert_ne!(text, "a0abcX", "the caret was not left at the end");
    assert!(text.starts_with('X') || text.starts_with("aX"), "{text}");
}

/// M6: a scroll to a row in a hidden grid (no painted height) does not redraw every frame; it
/// lands once the grid shows.
#[gpui_kit::test]
fn scroll_to_row_in_hidden_grid_does_not_spin(cx: &mut TestAppContext) {
    let rec = Rec::new(60);
    let renders = rec.renders.clone();
    let mut m = mount_hosted(cx, rec, (800., 300.), true);
    let before = renders.get();
    m.update(|grid, _, cx| grid.scroll_to_row(50, cx));
    let spent = renders.get() - before;
    assert!(spent <= 2 + usize::from(SCROLL_RETRY_FRAMES), "{spent} renders while hidden");
    let host = m.host.clone().expect("host");
    m.cx.update(|_, cx| {
        host.update(cx, |host, cx| {
            host.hidden = false;
            cx.notify();
        })
    });
    m.update(|_, _, cx| cx.notify());
    assert!(m.read(|grid, _| grid.scroll_offset()).y < px(0.), "the pending scroll landed");
}

/// M7: the delegate's `current` flag highlights a dimmed row (Vue's search highlight is not
/// filtered by `markedForDrop`); the selection still skips it.
#[gpui_kit::test]
fn search_current_flag_highlights_dimmed_row(cx: &mut TestAppContext) {
    let mut rec = Rec::new(3);
    rec.rows[1].dimmed = true;
    rec.rows[1].current = true;
    let mut m = mount_with(cx, rec, None, (800., 600.));
    assert!(m.drawn("form-grid-row-current-r1".into()));
    assert!(!m.drawn("form-grid-row-current-r0".into()));
    m.click_cell(1, KEY);
    assert!(m.read(|grid, _| grid.selection().selected.is_empty()), "a dimmed row is not selectable");
}

/// M10: the index grid persists slots 0 and 1 only; resizing slot 2 writes nothing but still
/// reports the widths (`TSE:857-865`).
#[gpui_kit::test]
fn index_grid_resize_of_unpersisted_slot_writes_nothing(cx: &mut TestAppContext) {
    let _dir = install_settings(cx);
    let p = persistence(Some(&[0, 1]));
    let key = p.storage_key;
    let mut m = mount_with(cx, Rec::new(3), Some(p), (800., 600.));
    drag_resize(&mut m, NULLABLE, 30.);
    assert_eq!(m.read(|grid, _| grid.widths()[NULLABLE]), 110.);
    assert_eq!(raw(&mut m, key), None, "slot 2 is not persisted");
    assert_eq!(*m.events.borrow(), vec![FormGridEvent::WidthsChanged(vec![40., 120., 110., 120., GRIP_WIDTH])]);
}

/// M10: a density switch reads the new density's stored widths (`applyStructureDensityWidths`).
#[gpui_kit::test]
fn set_metrics_reloads_widths_for_new_density(cx: &mut TestAppContext) {
    let _dir = install_settings(cx);
    let p = persistence(None);
    let key = p.storage_key;
    cx.update(|cx| {
        cx.update_global::<crate::settings::SettingsStore, _>(|store, _| {
            store.set_raw(key, json!({ "compact": [40, 150, 80, 120, 32], "standard": [44, 200, 90, 130, 36] }))
        })
        .expect("seed widths");
    });
    let mut m = mount_with(cx, Rec::new(3), Some(p), (800., 600.));
    assert_eq!(m.read(|grid, _| grid.widths().to_vec()), vec![40., 150., 80., 120., GRIP_WIDTH]);
    m.update(|grid, _, cx| grid.set_metrics(METRICS, Some(persistence_for("standard", None)), cx));
    // The slotted columns take the standard list; the unslotted ones keep their spec width.
    assert_eq!(m.read(|grid, _| grid.widths().to_vec()), vec![40., 200., 90., 130., GRIP_WIDTH]);
}

/// M10: a column without a slot resizes for the session only: nothing is written, and a density
/// switch puts it back.
#[gpui_kit::test]
fn unslotted_column_resize_is_session_only(cx: &mut TestAppContext) {
    let _dir = install_settings(cx);
    let mut rec = Rec::new(3);
    rec.columns[KEY].resizable = true;
    let p = persistence(None);
    let key = p.storage_key;
    let mut m = mount_with(cx, rec, Some(p), (800., 600.));
    drag_resize(&mut m, KEY, 20.);
    assert_eq!(m.read(|grid, _| grid.widths()[KEY]), 60.);
    assert_eq!(raw(&mut m, key), None);
    assert_eq!(*m.events.borrow(), vec![FormGridEvent::WidthsChanged(vec![60., 120., 80., 120., GRIP_WIDTH])]);
    m.update(|grid, _, cx| grid.set_metrics(METRICS, Some(persistence(None)), cx));
    assert_eq!(m.read(|grid, _| grid.widths()[KEY]), 40.);
}
