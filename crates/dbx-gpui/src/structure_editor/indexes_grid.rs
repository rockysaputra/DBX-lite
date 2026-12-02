//! The Indexes tab grid (Task 6) on P3.3's `FormGrid` (`TSE:4858-4975`), its tool group (search and
//! Add Index, `TSE:4379-4396`), the column pickers (`column_picker.rs`) and the layer-A concurrent
//! normalization hook the editor's loads and draft restore call (`TSE:2184`, `:1444`).
//!
//! Re-entrancy: [`IndexesDelegate`] draws a snapshot of the drafts and never touches another entity;
//! every edit reaches the editor through a `FormGridEvent`, a button's click or the picker's event,
//! and the editor pushes a fresh snapshot on its next draw ([`StructureEditor::sync_indexes_grid`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    canvas, div, point, prelude::*, px, AnyElement, App, Bounds, ClickEvent, Context, CursorStyle, Div, Empty, Entity,
    FocusHandle, FontWeight, KeyDownEvent, Pixels, SharedString, Stateful, Subscription, WeakEntity, Window,
};

use super::column_ops::{next_search_match, SEARCH_HIGHLIGHT};
use super::column_picker::{ColumnPicker, ColumnPickerEvent, PickerField, PickerMetrics};
use super::index_rules::{
    available_column_names, can_drop_index, can_edit_index_comment, can_edit_index_draft, can_edit_index_filter,
    concurrent_cell_title_key, index_field_matches_search, index_search_matches, index_type_cell,
    index_type_select_value, index_type_text_disabled, is_gaussdb_m, new_index_draft, toggle_included_column,
    toggle_index_column, IndexTypeCell,
};
use super::relations::{
    focus_ring, outline_badge, render_tab_notice, structure_index_table_name, FocusRing, TabNotice,
};
use super::surface::StructureEditor;
use super::tab::initial_target_search;
use super::tab_strip::{icon, tool_button, ToolKind};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::rules::js_trim;
use crate::structure::capabilities::{StructureCaps, TableInfoTab};
use crate::structure::concurrent::{concurrent_index_availability, ConcurrentAvailability};
use crate::structure::draft::{to_column_names, IndexDraft};
use crate::structure::grid_layout::{
    structure_density_metrics, structure_index_persistence, StructureDensity, StructureDensityMetrics,
};
use crate::structure::metadata::MetadataFacet;
use crate::structure::persist::StructureViewport;
use crate::structure::preview::CONCURRENT_UNAVAILABLE_KEY;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::form_grid::{
    CellKind, CellRef, CellState, CellValue, ColumnSpec, FormGrid, FormGridDelegate, FormGridEvent, FormGridMetrics,
    RowFlags, MONO_FAMILY,
};
use crate::workspace::metrics::{ds, rem_scale};

// ---------------------------------------------------------------------------------------------
// The columns (`indexColLabels`, `TSE:1081-1091`)
// ---------------------------------------------------------------------------------------------

pub const COL_NAME: usize = 0;
pub const COL_COLUMNS: usize = 1;
pub const COL_UNIQUE: usize = 2;
pub const COL_TYPE: usize = 3;
pub const COL_INCLUDED: usize = 4;
pub const COL_FILTER: usize = 5;
pub const COL_COMMENT: usize = 6;
pub const COL_CONCURRENT: usize = 7;
pub const COL_ACTIONS: usize = 8;

/// `indexColLabels` (`TSE:1081-1091`).
pub const INDEX_LABEL_KEYS: [&str; 9] = [
    "structureEditor.indexName",
    "structureEditor.indexColumns",
    "structureEditor.unique",
    "structureEditor.indexType",
    "structureEditor.includedColumns",
    "structureEditor.filter",
    "structureEditor.comment",
    "structureEditor.concurrent",
    "structureEditor.actions",
];

const KEYS: [&str; 9] =
    ["name", "columns", "unique", "indexType", "includedColumns", "filter", "comment", "concurrent", "actions"];

/// The nine index columns over the density's widths (`indexColWidths`, `TSE:4864-4874`). Every width is
/// entry `i` of the persisted list (only 0, 1 and 6 are stored, `structure_index_persistence`); the
/// last column has no resize handle (`v-if="i < indexColLabels.length - 1"`). The type column is a
/// monospace select over the dialect's types, else a monospace text box; the concurrent column is a
/// checkbox only with the `indexConcurrent` capability, else the muted "—".
pub fn index_column_specs(
    caps: &StructureCaps,
    driver_profile: Option<&str>,
    m: &StructureDensityMetrics,
) -> Vec<ColumnSpec> {
    let kind = |col: usize| match col {
        COL_NAME | COL_COMMENT => CellKind::Text { mono: false },
        COL_FILTER => CellKind::Text { mono: true },
        COL_UNIQUE => CellKind::Checkbox,
        COL_TYPE => match index_type_cell(caps, driver_profile) {
            IndexTypeCell::Select(_) => CellKind::Select { searchable: false, allow_custom: false, mono: true },
            IndexTypeCell::Text => CellKind::Text { mono: true },
        },
        COL_CONCURRENT if caps.caps.index_concurrent => CellKind::Checkbox,
        COL_CONCURRENT => CellKind::Label,
        _ => CellKind::Custom,
    };
    (0..INDEX_LABEL_KEYS.len())
        .map(|col| {
            let spec =
                ColumnSpec::new(KEYS[col], INDEX_LABEL_KEYS[col], m.indexes[col], m.min_index_column_width, kind(col))
                    .slot(col);
            if col == COL_ACTIONS {
                spec.fixed()
            } else {
                spec
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// The snapshot the delegate draws
// ---------------------------------------------------------------------------------------------

/// One index: the draft, its gates and what the search says of it.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexRow {
    pub draft: IndexDraft,
    /// `canEditIndexDraft` / `canEditIndexFilter` / `canEditIndexComment` / `canDropIndex`.
    pub can_edit: bool,
    pub can_edit_filter: bool,
    pub can_edit_comment: bool,
    pub can_drop: bool,
    /// The type text box's `:disabled` (`TSE:4923`).
    pub type_text_disabled: bool,
    /// `concurrentIndexAvailability` and its translated `concurrentIndexCellTitle`.
    pub concurrent: ConcurrentAvailability,
    pub concurrent_title: SharedString,
    /// `indexFieldMatchesSearch` on the name, filter and comment inputs (`TSE:4887`, `:4945`, `:4948`).
    pub hit_name: bool,
    pub hit_filter: bool,
    pub hit_comment: bool,
    /// `structure-column-search-match` / `-current` (`indexRowClass`, `TSE:3114-3121`).
    pub search_match: bool,
    pub current: bool,
}

/// The translated strings the cells draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct IndexTexts {
    pub yes: SharedString,
    pub no: SharedString,
    pub primary: SharedString,
    pub drop: SharedString,
    pub restore: SharedString,
    pub remove: SharedString,
    pub columns_placeholder: SharedString,
    pub included_placeholder: SharedString,
}

/// Everything about the grid that is not one row.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexGridInfo {
    pub type_cell: IndexTypeCell,
    /// `structureCapabilities.indexInclude` / `.indexConcurrent`.
    pub include: bool,
    pub concurrent: bool,
    pub density: StructureDensity,
    pub texts: IndexTexts,
}

/// The trigger bounds of the column pickers, by (index id, picker), from their last paint.
pub type PickerAnchors = Rc<RefCell<HashMap<(String, PickerField), Bounds<Pixels>>>>;

/// The Tab stops of one index row's Custom cells: the two picker triggers and the Drop / Restore /
/// Remove button (`DropdownMenuTrigger` and `Button` are Tab stops in Vue).
#[derive(Clone)]
pub struct IndexRowFocus {
    pub columns: FocusHandle,
    pub included: FocusHandle,
    pub action: FocusHandle,
}

/// The row Tab stops by index id, shared by the editor (which creates them) and the delegate.
pub type IndexFocus = Rc<RefCell<HashMap<String, IndexRowFocus>>>;

// ---------------------------------------------------------------------------------------------
// The delegate
// ---------------------------------------------------------------------------------------------

pub struct IndexesDelegate {
    pub(super) columns: Vec<ColumnSpec>,
    pub(super) rows: Vec<IndexRow>,
    pub(super) info: IndexGridInfo,
    pub(super) metrics: FormGridMetrics,
    pub(super) editor: WeakEntity<StructureEditor>,
    pub(super) anchors: PickerAnchors,
    pub(super) focus: IndexFocus,
}

impl IndexesDelegate {
    pub fn rows(&self) -> &[IndexRow] {
        &self.rows
    }

    /// The Tab stop of a picker trigger or the actions button that `row` draws, `None` when the cell
    /// draws no enabled control there (the muted text of a read-only picker, the Primary badge, a
    /// disabled Drop).
    fn row_focus(&self, row: usize, col: usize) -> Option<FocusHandle> {
        let snapshot = self.rows.get(row)?;
        let focus = self.focus.borrow();
        let handles = focus.get(&snapshot.draft.id)?;
        let draft = &snapshot.draft;
        match col {
            COL_COLUMNS if snapshot.can_edit => Some(handles.columns.clone()),
            COL_INCLUDED if snapshot.can_edit && self.info.include => Some(handles.included.clone()),
            COL_ACTIONS if !draft.is_primary && (draft.original.is_none() || snapshot.can_drop) => {
                Some(handles.action.clone())
            }
            _ => None,
        }
    }
}

impl FormGridDelegate for IndexesDelegate {
    fn columns(&self) -> &[ColumnSpec] {
        &self.columns
    }

    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn row_key(&self, row: usize) -> String {
        self.rows[row].draft.id.clone()
    }

    /// `indexRowClass` (`TSE:3114-3121`): rows are never selected or dragged; a dropped one is dimmed.
    fn row_flags(&self, row: usize) -> RowFlags {
        let snapshot = &self.rows[row];
        RowFlags {
            selectable: false,
            draggable: false,
            dimmed: snapshot.draft.marked_for_drop,
            search_match: snapshot.search_match,
            current: snapshot.current,
        }
    }

    fn cell(&self, row: usize, col: usize) -> CellState {
        let snapshot = &self.rows[row];
        let draft = &snapshot.draft;
        let texts = &self.info.texts;
        let yes_no = |on: bool| Some(if on { texts.yes.to_string() } else { texts.no.to_string() });
        match col {
            COL_NAME => CellState {
                value: CellValue::Text(draft.name.clone()),
                disabled: !snapshot.can_edit,
                search_hit: snapshot.hit_name,
                ..CellState::default()
            },
            COL_UNIQUE => CellState {
                value: CellValue::Bool(draft.is_unique),
                disabled: !snapshot.can_edit,
                caption: yes_no(draft.is_unique),
                ..CellState::default()
            },
            COL_TYPE => match &self.info.type_cell {
                IndexTypeCell::Select(options) => CellState {
                    value: CellValue::Choice(index_type_select_value(&draft.index_type)),
                    disabled: !snapshot.can_edit,
                    options: Rc::from(options.clone()),
                    ..CellState::default()
                },
                IndexTypeCell::Text => CellState {
                    value: CellValue::Text(draft.index_type.clone()),
                    disabled: snapshot.type_text_disabled,
                    placeholder: Some("BTREE".to_string()),
                    ..CellState::default()
                },
            },
            COL_FILTER => CellState {
                value: CellValue::Text(draft.filter.clone()),
                disabled: !snapshot.can_edit_filter,
                // `:placeholder="index.original?.filter || ''"`.
                placeholder: draft.original.as_ref().and_then(|meta| meta.filter.clone()).filter(|f| !f.is_empty()),
                search_hit: snapshot.hit_filter,
                ..CellState::default()
            },
            COL_COMMENT => CellState {
                value: CellValue::Text(draft.comment.clone()),
                disabled: !snapshot.can_edit_comment,
                search_hit: snapshot.hit_comment,
                ..CellState::default()
            },
            COL_CONCURRENT if self.info.concurrent => {
                let on = draft.concurrently == Some(true);
                CellState {
                    value: CellValue::Bool(on),
                    disabled: !snapshot.concurrent.enabled,
                    caption: yes_no(on),
                    title: Some(snapshot.concurrent_title.to_string()),
                    ..CellState::default()
                }
            }
            // `<span class="text-muted-foreground">—</span>` (`TSE:4955`).
            COL_CONCURRENT => CellState { placeholder: Some("—".to_string()), ..CellState::default() },
            _ => CellState::default(),
        }
    }

    /// The owner applies the edit when it hears `CellCommitted`.
    fn commit(&mut self, _: usize, _: usize, _: CellValue, _: &mut Window, _: &mut Context<FormGrid<Self>>) {}

    fn render_custom(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<FormGrid<Self>>,
    ) -> AnyElement {
        match col {
            COL_COLUMNS => render_picker_cell(self, row, PickerField::Columns, cx),
            COL_INCLUDED => render_picker_cell(self, row, PickerField::Included, cx),
            COL_ACTIONS => render_actions_cell(self, row, cx),
            _ => Empty.into_any_element(),
        }
    }

    /// The picker triggers and the actions button are the Custom cells' Tab stops; the grid moves
    /// Tab and Shift+Tab through them in DOM order.
    fn custom_focus(&self, row: usize, col: usize, _: &App) -> Vec<FocusHandle> {
        self.row_focus(row, col).into_iter().collect()
    }
}

// ---------------------------------------------------------------------------------------------
// The Custom cells
// ---------------------------------------------------------------------------------------------

/// A bounds probe: records the trigger's window bounds on every paint.
fn probe(anchors: &PickerAnchors, id: &str, field: PickerField) -> impl IntoElement {
    let anchors = anchors.clone();
    let key = (id.to_string(), field);
    canvas(
        move |bounds, _, _| {
            anchors.borrow_mut().insert(key.clone(), bounds);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The Columns and Included cells (`TSE:4889-4908`, `:4926-4942`): while editable (Included also
/// needs `indexInclude`), an outline `structureMonoControlClass` dropdown trigger (`w-full
/// justify-between`, the names or the placeholder, a 50 % chevron) that opens the picker; else the
/// names as muted text (monospace for Columns).
fn render_picker_cell(
    d: &IndexesDelegate,
    row: usize,
    field: PickerField,
    cx: &mut Context<FormGrid<IndexesDelegate>>,
) -> AnyElement {
    let theme = DbxTheme::get(cx).clone();
    let m = d.metrics;
    let snapshot = &d.rows[row];
    let draft = &snapshot.draft;
    let (names, placeholder, editable, mono_text) = match field {
        PickerField::Columns => {
            (to_column_names(&draft.columns), d.info.texts.columns_placeholder.clone(), snapshot.can_edit, true)
        }
        PickerField::Included => (
            draft.included_columns.join(", "),
            d.info.texts.included_placeholder.clone(),
            snapshot.can_edit && d.info.include,
            false,
        ),
    };
    if !editable {
        return div()
            .min_w_0()
            .truncate()
            .text_size(ds(m.font_size))
            .text_color(theme.muted_foreground)
            .when(mono_text, |text| text.font_family(MONO_FAMILY))
            .child(SharedString::from(names))
            .into_any_element();
    }
    let label: SharedString = if names.is_empty() { placeholder } else { names.into() };
    let id = draft.id.clone();
    let key_id = id.clone();
    let selector = format!("index-{}-picker-{row}", field.slug());
    let editor = d.editor.clone();
    let key_editor = d.editor.clone();
    let col = match field {
        PickerField::Columns => COL_COLUMNS,
        PickerField::Included => COL_INCLUDED,
    };
    let focus = d.row_focus(row, col);
    let trigger = h_flex()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .relative()
        .w_full()
        .min_w_0()
        .h(ds(m.control_height))
        .px(ds(m.control_px))
        .items_center()
        .justify_between()
        .font_family(MONO_FAMILY)
        .text_size(ds(m.font_size))
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .cursor_pointer()
        .child(div().min_w_0().truncate().child(label))
        .child(div().ml(ds(4.)).flex_none().child(icon(
            IconName::ChevronDown,
            m.icon_size,
            with_opacity(theme.foreground, 0.5),
        )))
        .child(probe(&d.anchors, &id, field))
        // `DropdownMenuTrigger`: a click, or Enter / Space on the focused trigger (a keyboard click),
        // toggles the menu; ArrowDown opens it. A keyboard open highlights the first item.
        .on_click(move |event: &ClickEvent, window, cx| {
            let keyboard = matches!(event, ClickEvent::Keyboard(_));
            let _ = editor.update(cx, |this, cx| this.toggle_index_picker(&id, field, keyboard, window, cx));
        })
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "down" && !event.keystroke.modifiers.modified() {
                let _ = key_editor.update(cx, |this, cx| this.toggle_index_picker(&key_id, field, true, window, cx));
                cx.stop_propagation();
            }
        });
    match focus {
        Some(focus) => focus_ring(trigger, &focus, FocusRing::Default, &theme, cx).into_any_element(),
        None => trigger.into_any_element(),
    }
}

/// A ghost `size="sm"` button with `structureToolbarButtonClass` (`TSE:4961-4968`).
fn row_button(id: String, disabled: bool, m: &StructureDensityMetrics, theme: &DbxTheme) -> Stateful<Div> {
    let hover = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
    let selector = id.clone();
    h_flex()
        .id(SharedString::from(id))
        .debug_selector(move || selector.clone())
        .h(ds(m.control_height))
        .gap(ds(4.))
        .px(ds(m.control_padding_x))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(theme.radius_md)
        .text_color(theme.foreground)
        .text_size(ds(m.font_size))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .map(|button| {
            if disabled {
                button.opacity(0.5).cursor(CursorStyle::OperationNotAllowed)
            } else {
                button.cursor_pointer().hover(move |style| style.bg(hover))
            }
        })
}

/// The actions cell (`TSE:4958-4969`): the Primary badge, Drop / Restore on an existing index
/// (disabled unless `canDropIndex`), Remove on a new one.
fn render_actions_cell(d: &IndexesDelegate, row: usize, cx: &mut Context<FormGrid<IndexesDelegate>>) -> AnyElement {
    let theme = DbxTheme::get(cx).clone();
    let m = structure_density_metrics(d.info.density);
    let snapshot = &d.rows[row];
    let draft = &snapshot.draft;
    let texts = &d.info.texts;
    if draft.is_primary {
        return div()
            .debug_selector(move || format!("index-primary-badge-{row}"))
            .child(outline_badge(texts.primary.clone(), false, None, &theme))
            .into_any_element();
    }
    let id = draft.id.clone();
    let editor = d.editor.clone();
    // The button's Tab stop (none while Drop is disabled); Enter or Space clicks it.
    let focus = d.row_focus(row, COL_ACTIONS);
    let with_focus = |button: Stateful<Div>| match &focus {
        Some(focus) => focus_ring(button, focus, FocusRing::Default, &theme, cx),
        None => button,
    };
    if draft.original.is_some() {
        let disabled = !snapshot.can_drop;
        let label = if draft.marked_for_drop { texts.restore.clone() } else { texts.drop.clone() };
        let button = row_button(format!("index-drop-{row}"), disabled, m, &theme)
            .child(icon(IconName::Trash2, m.icon_size, theme.foreground))
            .child(label)
            .when(!disabled, |button| {
                button.on_click(move |_: &ClickEvent, window, cx| {
                    let _ = editor.update(cx, |this, cx| this.toggle_drop_index(&id, window, cx));
                })
            });
        return with_focus(button).into_any_element();
    }
    let button = row_button(format!("index-remove-{row}"), false, m, &theme)
        .child(icon(IconName::X, m.icon_size, theme.foreground))
        .child(texts.remove.clone())
        .on_click(move |_: &ClickEvent, window, cx| {
            let _ = editor.update(cx, |this, cx| this.remove_new_index(&id, window, cx));
        });
    with_focus(button).into_any_element()
}

// ---------------------------------------------------------------------------------------------
// Editor-side state
// ---------------------------------------------------------------------------------------------

/// An edit of one index's plain cell (`v-model` of each control, `TSE:4887-4953`).
#[derive(Clone, Debug, PartialEq)]
pub enum IndexEdit {
    /// `onIndexNameInput`: the name, and `nameEdited` (`TSE:3390-3393`).
    Name(String),
    Unique(bool),
    Type(String),
    Filter(String),
    Comment(String),
    Concurrent(bool),
}

/// The Indexes grid entity and its UI state (the picker, the search box and its highlight).
#[derive(Default)]
pub struct IndexesGridState {
    pub(super) grid: Option<Entity<FormGrid<IndexesDelegate>>>,
    grid_sub: Option<Subscription>,
    pub(super) anchors: PickerAnchors,
    /// The rows' Tab stops ([`IndexRowFocus`]), one set per index id.
    pub(super) focus: IndexFocus,
    pub(super) picker: Option<Entity<ColumnPicker>>,
    picker_sub: Option<Subscription>,
    /// The index and the picker the open menu belongs to.
    pub(super) picker_target: Option<(String, PickerField)>,
    /// The index search box (`indexSearchInputRef`, `TSE:4381`).
    pub(super) search: Option<Entity<InputState>>,
    search_sub: Option<Subscription>,
    /// `highlightedIndexId` (`TSE:3166`) and the generation of its 1800 ms timer.
    pub(super) highlighted: Option<String>,
    highlight_generation: u64,
    /// `appliedInitialTargetScrollKey` for the index target (`TSE:4022`).
    target_scroll_key: Option<String>,
    /// A scroll position to apply once the grid exists.
    pending_viewport: Option<StructureViewport>,
    /// The density the delegate's specs were built for.
    specs_density: Option<StructureDensity>,
}

/// `uuid()`.
fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl StructureEditor {
    // ------------------------------------------------------------------ test seams and readers

    /// The Indexes grid, once the tab has drawn.
    pub fn indexes_grid(&self) -> Option<Entity<FormGrid<IndexesDelegate>>> {
        self.indexes.grid.clone()
    }

    /// The column picker and the (index id, picker) its menu is open for.
    pub fn index_picker(&self) -> Option<Entity<ColumnPicker>> {
        self.indexes.picker.clone()
    }

    pub fn index_picker_target(&self, cx: &App) -> Option<(String, PickerField)> {
        let open = self.indexes.picker.as_ref().is_some_and(|picker| picker.read(cx).is_open());
        self.indexes.picker_target.clone().filter(|_| open)
    }

    /// The index search box.
    pub fn index_search_input(&self) -> Option<Entity<InputState>> {
        self.indexes.search.clone()
    }

    /// `highlightedIndexId`.
    pub fn highlighted_index(&self) -> Option<&str> {
        self.indexes.highlighted.as_deref()
    }

    // ------------------------------------------------------------------ layer A

    /// Layer A: `normalizeConcurrentIndexDraftsForCurrentAvailability` (`TSE:3478-3492`), run after a
    /// load's partition probe (`TSE:2184`) and a draft restore (`TSE:1444`). On an invalidation the
    /// preview empties, the warning and the error become the blocks-save message, and a preview still
    /// in flight is dropped so it cannot bring back the SQL.
    pub(super) fn normalize_concurrent_indexes(&mut self, cx: &mut Context<Self>) {
        if !self.state.normalize_concurrent(&self.ctx) {
            return;
        }
        self.preview_seq.bump();
        self.state.error_message = t(cx, CONCURRENT_UNAVAILABLE_KEY).to_string();
        self.sync_draft_to_parent(cx);
        cx.notify();
    }

    // ------------------------------------------------------------------ rendering

    /// The Indexes pane (`TSE:4859-4971`): the loading block, the facet's error, or the grid.
    pub(super) fn render_indexes_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx).clone();
        self.ensure_index_picker(window, cx);
        self.sync_index_picker(window, cx);
        let pane = v_flex()
            .id("structure-pane-indexes")
            .debug_selector(|| "structure-pane-indexes".into())
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0();
        if self.state.secondary.indexes {
            return pane
                .child(div().debug_selector(|| "structure-indexes-loading".into()).child(render_tab_notice(
                    TabNotice::Loading,
                    &theme,
                    cx,
                )))
                .into_any_element();
        }
        if let Some(error) = self.state.secondary_errors.get(&MetadataFacet::Indexes).cloned() {
            return pane
                .child(div().debug_selector(|| "structure-indexes-error".into()).child(render_tab_notice(
                    TabNotice::Error(error),
                    &theme,
                    cx,
                )))
                .into_any_element();
        }
        self.sync_indexes_grid(window, cx);
        let grid = self.indexes.grid.clone();
        let picker = self.indexes.picker.clone();
        pane
            // A wheel scroll is recorded once it is handled (`onStructureContentScroll`, `TSE:1368`).
            .on_scroll(cx.listener(|_, _, window, cx| {
                cx.defer_in(window, |this, _, cx| {
                    this.capture_tab_scroll(TableInfoTab::Indexes, cx);
                    this.sync_draft_to_parent(cx);
                });
            }))
            .children(grid)
            .children(picker)
            .into_any_element()
    }

    /// The Indexes buttons of the tool group (`TSE:4379-4396`): the search box with its match count,
    /// then Add Index.
    pub(super) fn render_indexes_tools(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let m = self.density_metrics();
        let input = self.ensure_index_search_input(window, cx);
        let query = self.state.index_search.clone();
        if input.read(cx).value().as_ref() != query {
            input.update(cx, |input, cx| input.set_value(query.clone(), window, cx));
        }
        self.scroll_to_initial_index_target(window, cx);
        // `indexSearchMatchCount`; the button shows while there is any text (`v-if="indexSearchText"`).
        let count = index_search_matches(&self.state.draft.indexes, &query).len();
        let next_title = t(cx, "structureEditor.nextIndexMatch");
        let (hover, hover_text) = (theme.muted, theme.foreground);
        // The `<button type="button">` and Add Index are Tab stops (Add Index only while enabled).
        let next_focus = self.control_focus("tool-index-search-next", false, window, cx);
        let add_focus = self.control_focus("tool-add-index", false, window, cx);
        let count_button = (!query.is_empty()).then(|| {
            let button = div()
                .id("structure-index-search-next")
                .debug_selector(|| "structure-index-search-next".into())
                .flex_none()
                .px(ds(4.))
                .rounded(theme.radius_sm)
                .text_size(ds(m.font_size))
                .text_color(theme.muted_foreground)
                .cursor_pointer()
                .hover(move |style| style.bg(hover).text_color(hover_text))
                .tooltip(move |window, cx| Tooltip::new(next_title.clone()).build(window, cx))
                .on_click(cx.listener(|this, _, window, cx| this.scroll_to_index_search_match(1, window, cx)))
                .child(SharedString::from(count.to_string()));
            focus_ring(button, &next_focus, FocusRing::Default, theme, cx)
        });
        let search = div()
            .id("structure-index-search")
            .debug_selector(|| "structure-index-search".into())
            .flex_none()
            .w(ds(160.))
            .child(
                Input::new(&input)
                    .h(ds(m.control_height))
                    .rounded(ds(6.))
                    .text_size(ds(m.font_size))
                    .prefix(icon(IconName::Search, m.icon_size, theme.muted_foreground))
                    .when_some(count_button, |input, button| input.suffix(button)),
            );
        // `:disabled="!structureCapabilities.createIndex || indexesLoading"` (`TSE:4392`).
        let disabled = !self.ctx.caps.caps.create_index || self.state.secondary.indexes;
        let add = tool_button(
            "structure-add-index",
            ToolKind::Primary,
            disabled,
            m,
            theme,
            cx.listener(|this, _, window, cx| this.add_index(window, cx)),
        )
        .child(icon(IconName::Plus, m.icon_size, theme.primary_foreground))
        .child(t(cx, "structureEditor.addIndex"));
        let add = if disabled { add } else { focus_ring(add, &add_focus, FocusRing::Default, theme, cx) };
        vec![search.into_any_element(), add.into_any_element()]
    }

    // ------------------------------------------------------------------ scroll and density hooks

    /// The grid's scroll offset in design px (`FormGrid::scroll_offset`).
    pub(super) fn indexes_viewport(&self, cx: &App) -> Option<StructureViewport> {
        let grid = self.indexes.grid.as_ref()?;
        let offset = grid.read(cx).scroll_offset();
        let scale = rem_scale(cx);
        let design = |value: f32| f64::from((value / scale).round().max(0.));
        Some(StructureViewport { scroll_top: design(-f32::from(offset.y)), scroll_left: design(-f32::from(offset.x)) })
    }

    /// `restoreStructureScrollPosition` for the grid (`FormGrid::set_scroll_offset`).
    pub(super) fn set_indexes_viewport(&mut self, viewport: StructureViewport, cx: &mut Context<Self>) {
        let Some(grid) = self.indexes.grid.clone() else {
            self.indexes.pending_viewport = Some(viewport);
            return;
        };
        let scale = rem_scale(cx);
        let (left, top) = (viewport.scroll_left.max(0.) as f32 * scale, viewport.scroll_top.max(0.) as f32 * scale);
        grid.update(cx, |grid, cx| grid.set_scroll_offset(point(px(-left), px(-top)), cx));
    }

    /// The density changed: the grid takes the new metrics, columns and the widths stored for it
    /// (`applyStructureDensityWidths`, `TSE:730-733`).
    pub(super) fn indexes_density_changed(&mut self, cx: &mut Context<Self>) {
        let Some(grid) = self.indexes.grid.clone() else { return };
        let density = self.density();
        let m = structure_density_metrics(density);
        let metrics = FormGridMetrics::from(m);
        let specs = index_column_specs(&self.ctx.caps, self.ctx.target.driver_profile.as_deref(), m);
        let (info, _) = self.indexes_info(cx);
        self.indexes.specs_density = Some(density);
        grid.update(cx, |grid, cx| {
            let delegate = grid.delegate_mut();
            delegate.columns = specs;
            delegate.metrics = metrics;
            delegate.info = info;
            grid.set_metrics(metrics, Some(structure_index_persistence(density)), cx);
        });
    }

    // ------------------------------------------------------------------ the snapshot

    /// The non-row state and the rows (`TSE:3433-3535`, `:3104-3121`).
    fn indexes_info(&self, cx: &App) -> (IndexGridInfo, Vec<IndexRow>) {
        let caps = &self.ctx.caps.caps;
        let loading = self.state.secondary.indexes;
        let inputs = self.state.concurrent_inputs();
        let query = self.state.index_search.clone();
        let highlighted = self.indexes.highlighted.as_deref();
        let rows = self
            .state
            .draft
            .indexes
            .iter()
            .map(|draft| {
                let concurrent = concurrent_index_availability(draft, caps, &inputs);
                IndexRow {
                    can_edit: can_edit_index_draft(draft, caps, loading),
                    can_edit_filter: can_edit_index_filter(draft, caps, loading),
                    can_edit_comment: can_edit_index_comment(draft, caps, loading),
                    can_drop: can_drop_index(draft, caps, loading),
                    type_text_disabled: index_type_text_disabled(draft, caps, loading),
                    concurrent,
                    concurrent_title: t(cx, concurrent_cell_title_key(concurrent)),
                    hit_name: index_field_matches_search(&draft.name, &query),
                    hit_filter: index_field_matches_search(&draft.filter, &query),
                    hit_comment: index_field_matches_search(&draft.comment, &query),
                    search_match: super::index_rules::index_matches_search(draft, &query),
                    current: highlighted == Some(draft.id.as_str()),
                    draft: draft.clone(),
                }
            })
            .collect();
        let info = IndexGridInfo {
            type_cell: index_type_cell(&self.ctx.caps, self.ctx.target.driver_profile.as_deref()),
            include: caps.index_include,
            concurrent: caps.index_concurrent,
            density: self.density(),
            texts: IndexTexts {
                yes: t(cx, "structureEditor.yes"),
                no: t(cx, "structureEditor.no"),
                primary: t(cx, "structureEditor.primary"),
                drop: t(cx, "structureEditor.drop"),
                restore: t(cx, "structureEditor.restore"),
                remove: t(cx, "structureEditor.remove"),
                columns_placeholder: t(cx, "structureEditor.indexColumnsPlaceholder"),
                included_placeholder: t(cx, "structureEditor.includedColumnsPlaceholder"),
            },
        };
        (info, rows)
    }

    /// Builds the grid on first use and pushes the current snapshot into it when it changed.
    pub(super) fn sync_indexes_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_index_row_focus(cx);
        let (info, rows) = self.indexes_info(cx);
        let density = self.density();
        let m = structure_density_metrics(density);
        let metrics = FormGridMetrics::from(m);
        let grid = match self.indexes.grid.clone() {
            Some(grid) => grid,
            None => {
                let delegate = IndexesDelegate {
                    columns: index_column_specs(&self.ctx.caps, self.ctx.target.driver_profile.as_deref(), m),
                    rows,
                    info,
                    metrics,
                    editor: cx.weak_entity(),
                    anchors: self.indexes.anchors.clone(),
                    focus: self.indexes.focus.clone(),
                };
                let persistence = structure_index_persistence(density);
                let grid = cx.new(|cx| FormGrid::new(delegate, metrics, Some(persistence), window, cx));
                self.indexes.grid_sub =
                    Some(cx.subscribe_in(&grid, window, |this: &mut Self, _, event: &FormGridEvent, window, cx| {
                        this.on_indexes_grid_event(event, window, cx)
                    }));
                self.indexes.specs_density = Some(density);
                self.indexes.grid = Some(grid);
                if let Some(viewport) = self.indexes.pending_viewport.take() {
                    self.set_indexes_viewport(viewport, cx);
                }
                return;
            }
        };
        let (rows_same, info_same) = {
            let delegate = grid.read(cx).delegate();
            (delegate.rows == rows, delegate.info == info)
        };
        let specs_same = self.indexes.specs_density == Some(density);
        if rows_same && info_same && specs_same {
            return;
        }
        let specs =
            (!specs_same).then(|| index_column_specs(&self.ctx.caps, self.ctx.target.driver_profile.as_deref(), m));
        self.indexes.specs_density = Some(density);
        grid.update(cx, |grid, cx| {
            let delegate = grid.delegate_mut();
            if let Some(specs) = specs {
                delegate.columns = specs;
            }
            delegate.rows = rows;
            delegate.info = info;
            delegate.metrics = metrics;
            grid.refresh(cx);
        });
    }

    /// One set of row Tab stops per index draft: new rows get theirs, rows that left drop theirs.
    fn sync_index_row_focus(&mut self, cx: &mut Context<Self>) {
        let mut focus = self.indexes.focus.borrow_mut();
        let ids: std::collections::HashSet<&str> =
            self.state.draft.indexes.iter().map(|index| index.id.as_str()).collect();
        focus.retain(|id, _| ids.contains(id.as_str()));
        for id in ids {
            if !focus.contains_key(id) {
                let handle = |cx: &mut Context<Self>| cx.focus_handle().tab_stop(true);
                let row = IndexRowFocus { columns: handle(cx), included: handle(cx), action: handle(cx) };
                focus.insert(id.to_string(), row);
            }
        }
    }

    /// The row Tab stops of index `id` (tests focus them).
    pub fn index_row_focus(&self, id: &str) -> Option<IndexRowFocus> {
        self.indexes.focus.borrow().get(id).cloned()
    }

    // ------------------------------------------------------------------ edits

    /// The grid's events: the plain cells' edits (`v-model` updates on every keystroke).
    fn on_indexes_grid_event(&mut self, event: &FormGridEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (row_key, edit) = match event {
            FormGridEvent::CellCommitted { row_key, col, value } => {
                let edit = match (*col, value) {
                    (COL_NAME, CellValue::Text(text)) => IndexEdit::Name(text.clone()),
                    (COL_UNIQUE, CellValue::Bool(on)) => IndexEdit::Unique(*on),
                    (COL_TYPE, CellValue::Choice(text) | CellValue::Text(text)) => IndexEdit::Type(text.clone()),
                    (COL_FILTER, CellValue::Text(text)) => IndexEdit::Filter(text.clone()),
                    (COL_COMMENT, CellValue::Text(text)) => IndexEdit::Comment(text.clone()),
                    (COL_CONCURRENT, CellValue::Bool(on)) => IndexEdit::Concurrent(*on),
                    _ => return,
                };
                (row_key, edit)
            }
            FormGridEvent::TextChanged { row_key, col, text } => {
                let edit = match *col {
                    COL_NAME => IndexEdit::Name(text.clone()),
                    COL_TYPE => IndexEdit::Type(text.clone()),
                    COL_FILTER => IndexEdit::Filter(text.clone()),
                    COL_COMMENT => IndexEdit::Comment(text.clone()),
                    _ => return,
                };
                (row_key, edit)
            }
            // A drag of the grid's own scrollbar: recorded as the wheel is (`onStructureContentScroll`,
            // `TSE:1354`).
            FormGridEvent::Scrolled => {
                self.capture_tab_scroll(TableInfoTab::Indexes, cx);
                self.sync_draft_to_parent(cx);
                return;
            }
            _ => return,
        };
        self.set_index_field(row_key, edit, window, cx);
    }

    /// One plain cell's edit on index `id`; nothing changes when it leaves the draft as it was. The
    /// gates are checked again (a disabled control never edits).
    pub fn set_index_field(&mut self, id: &str, edit: IndexEdit, window: &mut Window, cx: &mut Context<Self>) {
        let caps = self.ctx.caps.caps;
        let loading = self.state.secondary.indexes;
        let inputs = self.state.concurrent_inputs();
        let Some(index) = self.state.draft.indexes.iter_mut().find(|index| index.id == id) else { return };
        let before = index.clone();
        let editable = can_edit_index_draft(index, &caps, loading);
        match edit {
            IndexEdit::Name(text) if editable && text != index.name => {
                index.name = text;
                index.name_edited = Some(true);
            }
            IndexEdit::Unique(on) if editable => index.is_unique = on,
            IndexEdit::Type(text) if editable => index.index_type = text,
            IndexEdit::Filter(text) if can_edit_index_filter(index, &caps, loading) => index.filter = text,
            IndexEdit::Comment(text) if can_edit_index_comment(index, &caps, loading) => index.comment = text,
            IndexEdit::Concurrent(on) if concurrent_index_availability(index, &caps, &inputs).enabled => {
                index.concurrently = Some(on);
            }
            _ => {}
        }
        if *index != before {
            self.draft_changed(window, cx);
        }
    }

    /// `addIndex` (`TSE:3333-3360`): with `createIndex` and the indexes loaded, the Indexes tab shows and
    /// an empty new index is appended; its name input then takes the focus, scrolled into view. Add
    /// Index and Mod+N on the Indexes tab (Task 4's `add_item_for_active_tab`) call it.
    pub fn add_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ctx.caps.caps.create_index || self.state.secondary.indexes {
            return;
        }
        if self.state.active_tab != TableInfoTab::Indexes {
            self.set_active_tab(TableInfoTab::Indexes, window, cx);
        }
        let draft = new_index_draft(&mut new_uuid);
        let id = draft.id.clone();
        self.update_draft(|state| state.indexes.push(draft), window, cx);
        // `nextTick`: the last new row's name input (`[data-index-name-input]`).
        if self.state.active_tab == TableInfoTab::Indexes {
            self.sync_indexes_grid(window, cx);
            if let (Some(grid), Some(row)) =
                (self.indexes.grid.clone(), self.state.draft.indexes.iter().position(|index| index.id == id))
            {
                grid.update(cx, |grid, cx| grid.focus_cell(CellRef { row, col: COL_NAME }, window, cx));
            }
        }
    }

    /// `removeNewIndex` (`TSE:3424`).
    pub fn remove_new_index(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.draft.indexes.iter().any(|index| index.id == id && index.original.is_none()) {
            self.update_draft(|state| state.indexes.retain(|index| index.id != id), window, cx);
        }
    }

    /// `toggleDropIndex` (`TSE:3428-3431`): only when `canDropIndex`.
    pub fn toggle_drop_index(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let caps = self.ctx.caps.caps;
        let loading = self.state.secondary.indexes;
        let Some(at) = self.state.draft.indexes.iter().position(|index| index.id == id) else { return };
        if !can_drop_index(&self.state.draft.indexes[at], &caps, loading) {
            return;
        }
        self.update_draft(|state| state.indexes[at].marked_for_drop = !state.indexes[at].marked_for_drop, window, cx);
    }

    // ------------------------------------------------------------------ the column pickers

    fn ensure_index_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.indexes.picker.is_some() {
            return;
        }
        let picker = cx.new(|cx| ColumnPicker::new(window, cx));
        self.indexes.picker_sub =
            Some(cx.subscribe_in(&picker, window, |this: &mut Self, _, event: &ColumnPickerEvent, window, cx| {
                match event {
                    ColumnPickerEvent::Toggled(column) => this.toggle_index_picker_column(column, window, cx),
                }
            }));
        self.indexes.picker = Some(picker);
    }

    /// What a picker of index `id` lists and has checked, while it may be open (`v-if`).
    fn picker_items(&self, id: &str, field: PickerField) -> Option<(Vec<String>, Vec<String>)> {
        let caps = &self.ctx.caps.caps;
        let index = self.state.draft.indexes.iter().find(|index| index.id == id)?;
        let editable = can_edit_index_draft(index, caps, self.state.secondary.indexes);
        let selected = match field {
            PickerField::Columns if editable => index.columns.clone(),
            PickerField::Included if editable && caps.index_include => index.included_columns.clone(),
            _ => return None,
        };
        Some((available_column_names(&self.state.draft.columns), selected))
    }

    /// The trigger's click (`DropdownMenuTrigger`): opens the picker under it, or closes it when it is
    /// already open for this trigger.
    pub fn open_index_picker(&mut self, id: &str, field: PickerField, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_index_picker(id, field, false, window, cx);
    }

    /// [`Self::open_index_picker`] from the pointer or the keyboard. The menu hands the focus back to
    /// its trigger when Escape or a press outside closes it; a keyboard open highlights the first item
    /// (reka focuses it).
    pub fn toggle_index_picker(
        &mut self,
        id: &str,
        field: PickerField,
        keyboard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_index_picker(window, cx);
        let Some(picker) = self.indexes.picker.clone() else { return };
        let target = (id.to_string(), field);
        if picker.read(cx).is_open() && self.indexes.picker_target.as_ref() == Some(&target) {
            picker.update(cx, |picker, cx| picker.close(false, window, cx));
            return;
        }
        let Some(anchor) = self.indexes.anchors.borrow().get(&target).copied() else { return };
        let Some((options, selected)) = self.picker_items(id, field) else { return };
        let m = self.density_metrics();
        let metrics = PickerMetrics {
            font_size: m.font_size,
            control_height: m.control_height,
            control_px: m.control_padding_x,
            cell_px: m.cell_padding_x,
        };
        let trigger = self.indexes.focus.borrow().get(id).map(|row| match field {
            PickerField::Columns => row.columns.clone(),
            PickerField::Included => row.included.clone(),
        });
        self.indexes.picker_target = Some(target);
        picker.update(cx, |picker, cx| {
            picker.set_return_focus(trigger);
            picker.open(anchor, options, selected, metrics, window, cx);
            if keyboard {
                picker.highlight_first(cx);
            }
        });
    }

    /// A picker item's click: `toggleIndexColumn` (the auto name follows) or `toggleIncludedColumn`.
    fn toggle_index_picker_column(&mut self, column: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, field)) = self.indexes.picker_target.clone() else { return };
        if self.picker_items(&id, field).is_none() {
            return;
        }
        let table = structure_index_table_name(&self.state.draft, &self.ctx);
        let gaussdb_m = is_gaussdb_m(self.ctx.target.driver_profile.as_deref());
        let caps = self.ctx.caps.caps;
        self.update_draft(
            |state| match field {
                PickerField::Columns => toggle_index_column(&mut state.indexes, &id, column, &table, gaussdb_m),
                PickerField::Included => {
                    if let Some(index) = state.indexes.iter_mut().find(|index| index.id == id) {
                        toggle_included_column(index, column, &caps);
                    }
                }
            },
            window,
            cx,
        );
        self.sync_index_picker(window, cx);
    }

    /// Keeps an open picker in step with its index: the new selection after an edit; closed when the
    /// index is gone or no longer editable.
    fn sync_index_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.indexes.picker.clone() else { return };
        if !picker.read(cx).is_open() {
            return;
        }
        let items = self.indexes.picker_target.clone().and_then(|(id, field)| self.picker_items(&id, field));
        picker.update(cx, |picker, cx| match items {
            Some((options, selected)) => picker.set_items(options, selected, cx),
            None => picker.close(false, window, cx),
        });
    }

    // ------------------------------------------------------------------ the index search

    /// The search box, created on first use: typing filters (`v-model`), Enter / Shift+Enter step
    /// through the matches (`onIndexSearchKeydown`, `TSE:3175-3179`).
    fn ensure_index_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(input) = &self.indexes.search {
            return input.clone();
        }
        let placeholder = t(cx, "structureEditor.searchIndexes");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let text = self.state.index_search.clone();
        input.update(cx, |input, cx| input.set_value(text, window, cx));
        let sub =
            cx.subscribe_in(&input, window, |this: &mut Self, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.state.index_search = input.read(cx).value().to_string();
                    cx.notify();
                }
                InputEvent::PressEnter { shift, .. } => {
                    this.scroll_to_index_search_match(if *shift { -1 } else { 1 }, window, cx)
                }
                _ => {}
            });
        self.indexes.search = Some(input.clone());
        self.indexes.search_sub = Some(sub);
        input
    }

    /// `focusIndexSearch` (`TSE:3131-3138`): the Indexes tab, then the box focused with its text
    /// selected. Mod+F on the Indexes tab (`focusSearch`, `TSE:3145`).
    pub(super) fn focus_index_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.active_tab != TableInfoTab::Indexes {
            self.set_active_tab(TableInfoTab::Indexes, window, cx);
        }
        let input = self.ensure_index_search_input(window, cx);
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    }

    /// `scrollToIndexSearchMatch(direction)` (`TSE:3156-3173`): a blank query focuses the box; else the
    /// next match is highlighted for 1800 ms and scrolled into view.
    pub fn scroll_to_index_search_match(&mut self, step: i32, window: &mut Window, cx: &mut Context<Self>) {
        if js_trim(&self.state.index_search).is_empty() {
            self.focus_index_search(window, cx);
            return;
        }
        let matches = index_search_matches(&self.state.draft.indexes, &self.state.index_search);
        let Some(next) = next_search_match(&matches, self.indexes.highlighted.as_deref(), step) else { return };
        let row = self.state.draft.indexes.iter().position(|index| index.id == next);
        self.indexes.highlighted = Some(next);
        if let (Some(grid), Some(row)) = (self.indexes.grid.clone(), row) {
            grid.update(cx, |grid, cx| grid.scroll_to_row(row, cx));
        }
        self.indexes.highlight_generation += 1;
        let generation = self.indexes.highlight_generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_HIGHLIGHT).await;
            let _ = this.update(cx, |this, cx| {
                if this.indexes.highlight_generation == generation {
                    this.indexes.highlighted = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// `applyInitialStructureTarget`'s scroll (`TSE:4022-4032`): once per target key, when an index
    /// matches, the first match is highlighted after the draw.
    fn scroll_to_initial_index_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((TableInfoTab::Indexes, _, key)) = initial_target_search(&self.initial) else { return };
        if self.state.applied_target_key != key || self.indexes.target_scroll_key.as_deref() == Some(key.as_str()) {
            return;
        }
        if index_search_matches(&self.state.draft.indexes, &self.state.index_search).is_empty() {
            return;
        }
        self.indexes.target_scroll_key = Some(key);
        cx.defer_in(window, |this, window, cx| this.scroll_to_index_search_match(1, window, cx));
    }
}
