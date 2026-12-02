//! The pure half of the editable form grid (`TableStructureEditor.vue`'s `structure-edit-grid`):
//! column and cell descriptions, the row selection model, drag-and-drop arithmetic, the Tab order,
//! column resizing, scrollbar geometry and width persistence. No `gpui_kit` type.
//!
//! The plain forms of P3.9 (import mapping), P4.6 (diagram inspector) and P5.8 (Mongo index fields)
//! do not use the grid view; they may reuse [`RowSelection`], [`moved_order`] and
//! [`can_drop_generic`] from here, which need no view (P3.3 end-review I7 ruling).

use std::rc::Rc;

use serde_json::{Map, Value};

/// What a column's cells are.
#[derive(Clone, Debug, PartialEq)]
pub enum CellKind {
    /// Read-only text (`<span>`): never focused, never edited.
    Label,
    /// A text box (`<Input>`), `font-mono` when `mono`. Edited by the grid's one shared editor.
    Text { mono: bool },
    /// `<input type="checkbox">`, optionally followed by its caption (`CellState::caption`).
    Checkbox,
    /// `<SearchableSelect>` when `searchable`, else reka `<Select>`. `allow_custom` lets the typed
    /// search text be chosen (`allowCustom`). `mono`: the trigger is `font-mono`
    /// (`structureMonoControlClass`, `TSE:4507`, `:4573`, `:4916`); the card's options are not.
    Select { searchable: bool, allow_custom: bool, mono: bool },
    /// Drawn by [`super::FormGridDelegate::render_custom`]. Its Tab stops are the focus handles
    /// [`super::FormGridDelegate::custom_focus`] returns, in order; none: not in the Tab order.
    Custom,
}

impl CellKind {
    /// The control is drawn in the monospace face (`font-mono`).
    pub fn is_mono(&self) -> bool {
        matches!(self, CellKind::Text { mono: true } | CellKind::Select { mono: true, .. })
    }
}

/// The density sizes in design px (`--structure-*`, `TSE:700-713`); `line_height` is a multiple of
/// `font_size`. Pure data: `structure::grid_layout` builds it without the view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FormGridMetrics {
    pub font_size: f32,
    pub cell_px: f32,
    pub cell_py: f32,
    pub header_py: f32,
    pub control_height: f32,
    pub control_px: f32,
    pub icon_size: f32,
    pub checkbox_size: f32,
    pub line_height: f32,
}

impl FormGridMetrics {
    /// One text line (`leading-[var(--structure-line-height)]`).
    pub fn line_px(&self) -> f32 {
        self.font_size * self.line_height
    }

    /// A header cell: `py-[header-py]` around a line, plus its `border-b`.
    pub fn header_height(&self) -> f32 {
        2. * self.header_py + self.line_px() + 1.
    }

    /// A row of controls: `py-[cell-py]` around a control, plus its `border-b`.
    pub fn row_height(&self) -> f32 {
        2. * self.cell_py + self.control_height + 1.
    }
}

/// One column (`colLabels` entry plus its width).
#[derive(Clone, Debug)]
pub struct ColumnSpec {
    pub key: &'static str,
    /// The header text, an i18n key (`""` draws an empty header).
    pub label_key: &'static str,
    /// The width in design px when nothing is stored.
    pub width: f32,
    /// A resize never goes below this (`minColumnWidth`, `minLengthColumnWidth`, ...).
    pub min_width: f32,
    /// The header draws a resize handle (never on the last column, `TSE:4427`).
    pub resizable: bool,
    pub kind: CellKind,
    /// `text-center` on the header and the cells (`TSE:4591`, the primary-key column).
    pub center: bool,
    /// The index of this column's width in the persisted width list (`columnWidthIndex`, `TSE:1059`).
    /// `None`: the width is not persisted and comes from `width` (the actions column).
    pub slot: Option<usize>,
}

impl ColumnSpec {
    /// A resizable, left-aligned column whose width is not persisted.
    pub fn new(key: &'static str, label_key: &'static str, width: f32, min_width: f32, kind: CellKind) -> Self {
        ColumnSpec { key, label_key, width, min_width, resizable: true, kind, center: false, slot: None }
    }

    /// No resize handle.
    pub fn fixed(mut self) -> Self {
        self.resizable = false;
        self
    }

    /// `text-center`.
    pub fn centered(mut self) -> Self {
        self.center = true;
        self
    }

    /// The width is entry `slot` of the persisted list.
    pub fn slot(mut self, slot: usize) -> Self {
        self.slot = Some(slot);
        self
    }
}

/// A cell's value, and what a commit carries.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum CellValue {
    #[default]
    None,
    Text(String),
    Bool(bool),
    Choice(String),
}

impl CellValue {
    /// The text a text box or select shows (`""` for `None` and `Bool`).
    pub fn text(&self) -> &str {
        match self {
            CellValue::Text(text) | CellValue::Choice(text) => text,
            CellValue::None | CellValue::Bool(_) => "",
        }
    }

    pub fn checked(&self) -> bool {
        matches!(self, CellValue::Bool(true))
    }
}

/// What the delegate says about one cell.
#[derive(Clone, Debug, Default)]
pub struct CellState {
    pub value: CellValue,
    pub disabled: bool,
    pub placeholder: Option<String>,
    pub options: Rc<[String]>,
    /// (value, label) for options whose label differs from the value (P3.9 `__skip__`); empty = the value is the label.
    pub option_labels: Rc<[(String, String)]>,
    pub title: Option<String>,
    /// `columnSearchFieldClass`: the field matches the search (`!border-primary/60 !bg-primary/10`).
    pub search_hit: bool,
    /// The text after a checkbox (`<span>{{ yes / no }}</span>`, `TSE:4586-4589`). `None`: the box alone.
    pub caption: Option<String>,
}

impl CellState {
    /// The label of `value` among the options (`displayName`): its `option_labels` entry, else itself.
    pub fn label_of(&self, value: &str) -> String {
        option_label(&self.option_labels, value)
    }

    /// What a static Text, Label or Select cell shows: the value's label, or `None` for the
    /// placeholder (an empty value).
    pub fn display_label(&self) -> Option<String> {
        let text = self.value.text();
        if text.is_empty() && !self.options.iter().any(String::is_empty) {
            return None;
        }
        Some(self.label_of(text))
    }
}

/// `displayName` over an `option_labels` table.
pub fn option_label(labels: &[(String, String)], value: &str) -> String {
    labels.iter().find(|(option, _)| option == value).map_or_else(|| value.to_string(), |(_, label)| label.clone())
}

/// Per-row state from the delegate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowFlags {
    /// Clicks select the row (`columnIsSelectable`).
    pub selectable: bool,
    /// The row's grip starts a drag (`canDragColumn`).
    pub draggable: bool,
    /// `markedForDrop`: `bg-destructive/5 opacity-60`; a drag cannot cross it.
    pub dimmed: bool,
    /// `structure-column-search-match`: a 3 px primary bar on the first cell.
    pub search_match: bool,
    /// `structure-column-search-current` besides selection: the search highlight or an open
    /// context menu (`TSE:3025`, `TSE:4434`).
    pub current: bool,
}

/// The modifiers of a row click (`shiftKey`; `metaKey || ctrlKey`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClickMods {
    pub shift: bool,
    pub secondary: bool,
}

/// The Vue selection model (TSE:2346-2424): ordered set + active + anchor.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowSelection {
    /// The selected keys in the order they were added (Vue's `Set`).
    pub selected: Vec<String>,
    /// `selectedColumnId`: where inserts and copies anchor.
    pub active: Option<String>,
    /// `columnSelectionAnchorId`: the start of a Shift range.
    pub anchor: Option<String>,
}

fn is_selectable(rows: &[(String, bool)], key: &str) -> bool {
    rows.iter().any(|(row, selectable)| row == key && *selectable)
}

/// `structureColumnSelectionRange` (`TSS:1423-1435`): the selectable keys between the anchor and
/// the current row, both included.
pub fn selection_range(rows: &[(String, bool)], anchor: &str, current: &str) -> Vec<String> {
    let anchor_index = rows.iter().position(|(key, _)| key == anchor);
    let current_index = rows.iter().position(|(key, _)| key == current);
    let (Some(a), Some(c)) = (anchor_index, current_index) else {
        return if is_selectable(rows, current) { vec![current.to_string()] } else { Vec::new() };
    };
    rows[a.min(c)..=a.max(c)].iter().filter(|(_, selectable)| *selectable).map(|(key, _)| key.clone()).collect()
}

/// `resolveColumnSelectionActiveId` (`TSS:8-15`): the preferred key when selected, else the last
/// selected selectable row.
pub fn resolve_active(rows: &[(String, bool)], selected: &[String], preferred: &str) -> Option<String> {
    if selected.iter().any(|key| key == preferred) {
        return Some(preferred.to_string());
    }
    rows.iter().rev().find(|(key, selectable)| *selectable && selected.contains(key)).map(|(key, _)| key.clone())
}

impl RowSelection {
    /// `setColumnSelection`.
    fn set(&mut self, selected: Vec<String>, active: Option<String>, anchor: Option<String>) {
        self.selected = selected;
        self.active = active;
        self.anchor = anchor;
    }

    /// `onColumnRowClick` after the synthetic-click check (`TSE:2397-2417`). `rows` is every row as
    /// (key, selectable) in display order. Shift selects the range from the anchor, Mod toggles, a
    /// plain click selects the row alone. A row that is not selectable changes nothing.
    pub fn click(&mut self, rows: &[(String, bool)], key: &str, mods: ClickMods) {
        if !is_selectable(rows, key) {
            return;
        }
        if mods.shift {
            // `selectColumnRangeFromAnchor`: a stale or dropped anchor restarts at this row.
            let anchor = match &self.anchor {
                Some(anchor) if is_selectable(rows, anchor) => anchor.clone(),
                _ => key.to_string(),
            };
            let range = selection_range(rows, &anchor, key);
            self.set(range, Some(key.to_string()), Some(anchor));
        } else if mods.secondary {
            // `toggleColumnSelection`.
            let mut next = self.selected.clone();
            if let Some(at) = next.iter().position(|selected| selected == key) {
                next.remove(at);
            } else {
                next.push(key.to_string());
            }
            let active = resolve_active(rows, &next, key);
            self.set(next, active, Some(key.to_string()));
        } else {
            self.set(vec![key.to_string()], Some(key.to_string()), Some(key.to_string()));
        }
    }

    /// `onColumnRowActivate` (`TSE:2419-2424`): keyboard focus entering a row selects it alone, but
    /// not while a pointer selection is in flight (its click decides).
    pub fn focus_in(&mut self, rows: &[(String, bool)], key: &str, pointer_active: bool) {
        if pointer_active || !is_selectable(rows, key) {
            return;
        }
        self.set(vec![key.to_string()], Some(key.to_string()), Some(key.to_string()));
    }

    /// A row that left the selectable set (`toggleDropColumn`, `TSE:3190-3199`).
    pub fn remove(&mut self, key: &str) {
        self.selected.retain(|selected| selected != key);
        if self.active.as_deref() == Some(key) {
            self.active = None;
        }
        if self.anchor.as_deref() == Some(key) {
            self.anchor = None;
        }
    }

    /// `clearColumnSelection`.
    pub fn clear(&mut self) {
        self.set(Vec::new(), None, None);
    }

    pub fn contains(&self, key: &str) -> bool {
        self.selected.iter().any(|selected| selected == key)
    }
}

/// `isSyntheticContextMenuClick` (`TSS:17-19`): the left click a ctrl-right press leaves behind.
pub fn is_synthetic_context_menu_click(context_button: Option<u8>, ctrl: bool, click_button: u8) -> bool {
    context_button == Some(2) && ctrl && click_button == 0
}

/// `columnDragInsertionIndexFromPoint` (`TSE:2961-2975`) over the rows' (top, height): 0 above the
/// first row, `i` in the upper half of row `i`, `i + 1` in its lower half, the row count below the
/// last row; `None` without rows.
pub fn insertion_index_from_point(rows: &[(f32 /*top*/, f32 /*height*/)], y: f32) -> Option<usize> {
    let (first_top, _) = *rows.first()?;
    if y < first_top {
        return Some(0);
    }
    for (index, &(top, height)) in rows.iter().enumerate() {
        if y <= top + height {
            return Some(insertion_index_in_row(index, top, height, y));
        }
    }
    Some(rows.len())
}

/// `columnDragInsertionIndex` (`TSE:3181-3186`): the half of row `index` the pointer is in.
pub fn insertion_index_in_row(index: usize, top: f32, height: f32, y: f32) -> usize {
    if y > top + height / 2. {
        index + 1
    } else {
        index
    }
}

/// TSE:2656-2659: the generic part (no-op positions, bounds, dimmed rows crossed); the delegate adds its own rule.
pub fn can_drop_generic(flags: &[RowFlags], source: usize, insertion: usize) -> bool {
    // `canDragColumn`: an existing, draggable row not marked for drop.
    let Some(row) = flags.get(source) else { return false };
    if !row.draggable || row.dimmed {
        return false;
    }
    if insertion > flags.len() || insertion == source || insertion == source + 1 {
        return false;
    }
    let crossed = if insertion < source { &flags[insertion..source] } else { &flags[source + 1..insertion] };
    !crossed.iter().any(|row| row.dimmed)
}

/// `moveColumnTo` (`TSE:2890-2898`): the old row indexes in their new order after moving `source`
/// to `insertion` (an index into the list before the move). Out-of-range input keeps the order.
pub fn moved_order(len: usize, source: usize, insertion: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    if source >= len || insertion > len {
        return order;
    }
    let row = order.remove(source);
    let adjusted = if insertion > source { insertion - 1 } else { insertion };
    order.insert(adjusted, row);
    order
}

/// A cell position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CellRef {
    pub row: usize,
    pub col: usize,
}

/// DOM tab order: row-major over focusable cells (Text, Checkbox, Select, and Custom cells with
/// tab stops; not disabled). `None` past either end: the focus leaves the grid, as the DOM order
/// leaves the `<table>` after its last control. `from: None` starts before the first cell (after
/// the last one when `backward`).
pub fn next_focus(
    rows: usize,
    cols: usize,
    focusable: &dyn Fn(CellRef) -> bool,
    from: Option<CellRef>,
    backward: bool,
) -> Option<CellRef> {
    let total = rows * cols;
    if total == 0 {
        return None;
    }
    let linear = |cell: CellRef| (cell.row * cols + cell.col.min(cols - 1)).min(total - 1);
    let at = |index: usize| CellRef { row: index / cols, col: index % cols };
    let candidates: Box<dyn Iterator<Item = usize>> = match (from, backward) {
        (Some(cell), false) => Box::new(linear(cell) + 1..total),
        (Some(cell), true) => Box::new((0..linear(cell)).rev()),
        (None, false) => Box::new(0..total),
        (None, true) => Box::new((0..total).rev()),
    };
    candidates.map(at).find(|cell| focusable(*cell))
}

/// `updateStructureHorizontalScrollbar` (`TSE:1253-1265`): the thumb's left edge and width, in
/// percent of the track. `client` is the visible length, `max_scroll` how far the content scrolls
/// and `scroll` how far it is scrolled (both positive).
pub fn scrollbar_thumb(client: f32, max_scroll: f32, scroll: f32) -> (f32, f32) {
    let content = client + max_scroll.max(0.);
    let width = if content > 0. { (client / content * 100.).clamp(6., 100.) } else { 100. };
    let left = if max_scroll > 0. { scroll.clamp(0., max_scroll) / max_scroll * (100. - width).max(0.) } else { 0. };
    (left, width)
}

/// `startStructureHorizontalScrollbarDrag` (`TSE:1317-1324`): where the pointer holds the thumb. A
/// press inside the thumb keeps its offset, one outside it holds the thumb's middle. `pointer` is
/// relative to the track's start.
pub fn scrollbar_grab(track: f32, left_pct: f32, width_pct: f32, pointer: f32) -> f32 {
    let thumb_left = track * left_pct / 100.;
    let thumb_width = track * width_pct / 100.;
    if pointer >= thumb_left && pointer <= thumb_left + thumb_width {
        pointer - thumb_left
    } else {
        thumb_width / 2.
    }
}

/// `applyStructureHorizontalScrollbarDrag` (`TSE:1283-1291`): the scroll position for a pointer at
/// `pointer` (relative to the track's start) that holds the thumb at `grab`.
pub fn scrollbar_drag_scroll(track: f32, width_pct: f32, pointer: f32, grab: f32, max_scroll: f32) -> f32 {
    let thumb_width = track * width_pct / 100.;
    let max_left = (track - thumb_width).max(1.);
    let left = (pointer - grab).clamp(0., max_left);
    left / max_left * max_scroll.max(0.)
}

/// TSE:836-840: the dragged width, never below `min`.
pub fn resize_width(start: f32, dx: f32, min: f32) -> f32 {
    let width = start + dx;
    if width.is_finite() {
        width.max(min)
    } else {
        min
    }
}

/// Width persistence (TSE:631-680): one JSON row keyed by density; `persisted` limits which columns are stored.
#[derive(Clone, Debug)]
pub struct WidthPersistence {
    /// The `SettingsStore` row (`dbx-structure-editor-column-widths`).
    pub storage_key: &'static str,
    /// The key inside the row (`compact`, `standard`, `comfortable`).
    pub density: &'static str,
    /// `PERSISTED_STRUCTURE_INDEX_COLUMN_WIDTHS`: only these entries are read and written; the
    /// others keep `fallback`. `None` = every entry.
    pub persisted: Option<&'static [usize]>,
    /// `normalizeStructure*ColumnWidths(value, density)`: `None` rejects the stored value.
    pub normalize: fn(&Value, &str) -> Option<Vec<f32>>,
    /// The density's default list (`structureDensityMetrics[density].columns`), one entry per slot.
    pub fallback: &'static [f32],
}

/// The row as an object: a parsed row, or the JSON text Vue's `localStorage` held (`JSON.parse`).
fn row_object(row: &Value) -> Option<Map<String, Value>> {
    match row {
        Value::Object(map) => Some(map.clone()),
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => Some(map),
            _ => None,
        },
        _ => None,
    }
}

fn keep_persisted(p: &WidthPersistence, stored: &[f32], fallback: &[f32]) -> Vec<f32> {
    match p.persisted {
        None => stored.to_vec(),
        Some(slots) => fallback
            .iter()
            .enumerate()
            .map(
                |(index, width)| {
                    if slots.contains(&index) {
                        stored.get(index).copied().unwrap_or(*width)
                    } else {
                        *width
                    }
                },
            )
            .collect(),
    }
}

/// `loadStructureColumnWidths` / `loadStructureIndexColumnWidths` (`TSE:642-653`): the row's entry
/// for the density, normalized, with the non-persisted entries taken from `fallback`; `fallback`
/// when the row, the entry or its shape is unusable.
pub fn load_widths(row: &Value, p: &WidthPersistence, fallback: &[f32]) -> Vec<f32> {
    let stored = row_object(row).and_then(|map| map.get(p.density).cloned()).unwrap_or(Value::Null);
    match (p.normalize)(&stored, p.density) {
        Some(stored) => keep_persisted(p, &stored, fallback),
        None => fallback.to_vec(),
    }
}

/// `saveStructureColumnWidths` / `saveStructureIndexColumnWidths` (`TSE:655-680`): the row to
/// write, the other densities kept. `None` when `widths` does not normalize (nothing is written).
pub fn save_widths_payload(row: &Value, p: &WidthPersistence, widths: &[f32], fallback: &[f32]) -> Option<Value> {
    let value = Value::Array(widths.iter().map(|width| width_json(*width)).collect());
    let normalized = (p.normalize)(&value, p.density)?;
    let stored = keep_persisted(p, &normalized, fallback);
    let mut payload = row_object(row).unwrap_or_default();
    payload.insert(p.density.to_string(), Value::Array(stored.iter().map(|width| width_json(*width)).collect()));
    Some(Value::Object(payload))
}

/// A width as `JSON.stringify` writes it: whole numbers without a fraction (`24`, not `24.0`).
pub fn width_json(width: f32) -> Value {
    if width.is_finite() && width.fract() == 0. && width.abs() < 1e15 {
        Value::from(width as i64)
    } else {
        Value::from(f64::from(width))
    }
}
