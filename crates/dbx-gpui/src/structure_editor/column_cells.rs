//! The Columns tab cells (Task 3) on the FormGrid. The compound cells (the actions, Length + unit,
//! Default + presets, Comment + popover and the extended properties) are Custom cells, as Vue draws
//! them in one `<td>` (`TSE:4445-4852`); the plain ones (name, type, nullable, primary key, character
//! set, collation) are the grid's own cell kinds.
//!
//! The inputs and selects a Custom cell draws are owned by the editor (`RowWidgets`, keyed by the
//! column id): the editor subscribes to them, so an edit never updates the grid from inside the grid's
//! own update. The popovers (comment, enum values, next auto-increment value) are one overlay of the
//! editor, anchored to the bounds their trigger reported while painting; the unit, preset and identity
//! lists are `SearchableSelect`s in reka `Select` mode (keyboard, typeahead).
//!
//! Every control a cell draws enabled is a Tab stop in Vue's DOM order ([`tab_stops`]): the inputs,
//! the select triggers, and the buttons and checkboxes through their focus handles (`RowWidgets::focus`,
//! Enter / Space activate a button, Space toggles a checkbox).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    canvas, div, prelude::*, AnyElement, App, Bounds, Context, CursorStyle, Div, Entity, FocusHandle, Focusable,
    FontWeight, KeyDownEvent, Pixels, SharedString, Stateful, Window,
};

use super::column_ops::{shortcut_tooltip, COPY_COLUMN_SHORTCUT_HINT, DROP_COLUMN_SHORTCUT_HINT};
use super::column_rules::ColumnField;
use super::column_rules::{
    can_edit_sql_server_identity, is_manticore_column_property_disabled, is_sql_server_identity_checked,
    length_unit_options,
};
use super::columns_grid::{ColumnsDelegate, GridInfo, RowSnapshot};
use super::state::EditorContext;
use super::surface::StructureEditor;
use super::tab_strip::icon;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::structure::data_types::{
    data_type_base_input_value, is_mysql_enum_data_type, is_postgres_geometry_data_type, postgres_geometry_srid_value,
    postgres_geometry_type_value, LengthUnit,
};
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::form_grid::{FormGrid, GripStyle, MONO_FAMILY};
use crate::widgets::searchable_select::{popover_layer_with, SearchableSelect};
use crate::workspace::metrics::ds;

/// A button or checkbox of a Custom cell that is a Tab stop (`<button>`, `<input type="checkbox">`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CellControl {
    Grip,
    Copy,
    /// Drop / Restore, or Remove on a new column.
    Drop,
    Enum,
    Presets,
    Comment,
    AutoIncrement,
    Counter,
    OnUpdate,
    IdentityCheck,
    ManticoreIndexed,
    ManticoreStored,
    ManticoreAttribute,
    ManticoreSecondaryIndex,
}

/// The entities of one column's Custom cells, created when the cell first needs them.
#[derive(Default)]
pub struct RowWidgets {
    pub length: Option<Entity<InputState>>,
    pub default_value: Option<Entity<InputState>>,
    pub comment: Option<Entity<InputState>>,
    pub comment_area: Option<Entity<TextareaState>>,
    pub seed: Option<Entity<InputState>>,
    pub increment: Option<Entity<InputState>>,
    pub srid: Option<Entity<InputState>>,
    pub geometry: Option<Entity<SearchableSelect>>,
    /// The BYTE / CHAR unit `Select` (`TSE:4566-4579`).
    pub unit: Option<Entity<SearchableSelect>>,
    /// The PostgreSQL identity `Select` (`TSE:4760-4783`).
    pub identity: Option<Entity<SearchableSelect>>,
    /// The default-value presets `DropdownMenu` (`TSE:4608-4617`), opened from its button.
    pub presets: Option<Entity<SearchableSelect>>,
    /// The enum popover's value inputs, one per value (created while the popover is open).
    pub enum_inputs: Vec<Entity<InputState>>,
    /// The focus handles of the cell's buttons and checkboxes.
    pub focus: HashMap<CellControl, FocusHandle>,
}

/// The widgets by column id, shared between the editor (owner) and the grid's delegate (drawing).
pub type WidgetMap = Rc<RefCell<HashMap<String, RowWidgets>>>;

/// Which trigger a popover hangs from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Anchor {
    Comment,
    Enum,
    Counter,
    /// The presets button: its `DropdownMenu` opens under it.
    Presets,
}

/// The bounds each trigger reported on its last paint, by (column id, trigger).
pub type Anchors = Rc<RefCell<HashMap<(String, Anchor), Bounds<Pixels>>>>;

/// The open popover: the trigger it hangs from, on one column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenPopover {
    pub row: String,
    pub anchor: Anchor,
}

/// A change a cell commits to a column draft (`TSE:2836-2888`, `:4440-4850`), one place for the grid's
/// events and the Custom cells' inputs and buttons.
#[derive(Clone, Debug, PartialEq)]
pub enum CellEdit {
    Name(String),
    DataType(String),
    Nullable(bool),
    PrimaryKey(bool),
    CharacterSet(String),
    Collation(String),
    Length(String),
    LengthUnit(Option<LengthUnit>),
    DefaultValue(String),
    Comment(String),
    GeometryType(String),
    GeometrySrid(String),
    EnumValue(usize, String),
    EnumAdd,
    EnumRemove(usize),
    AutoIncrement(bool),
    OnUpdateCurrentTimestamp(bool),
    SqlServerIdentity(bool),
    IdentitySeed(String),
    IdentityIncrement(String),
    /// The PostgreSQL identity select: `None` is "no".
    IdentityGeneration(Option<String>),
    Manticore(&'static str, bool),
}

// ---------------------------------------------------------------------------------------------
// Small pieces
// ---------------------------------------------------------------------------------------------

/// A bounds probe: records the trigger's window bounds on every paint.
fn probe(anchors: &Anchors, row: &str, anchor: Anchor) -> impl IntoElement {
    let anchors = anchors.clone();
    let key = (row.to_string(), anchor);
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

/// A ghost icon button (`structureActionButtonClass` / `structureIconButtonClass`): square at the
/// control height, `rounded-md`, hover tint, 50 % when disabled.
fn cell_button(id: impl Into<SharedString>, disabled: bool, size: f32, theme: &DbxTheme) -> Stateful<Div> {
    let id: SharedString = id.into();
    let selector = id.to_string();
    let hover = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
    div()
        .id(id)
        .debug_selector(move || selector.clone())
        .relative()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(ds(size))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .text_color(theme.foreground)
        .map(|button| {
            if disabled {
                button.opacity(0.5).cursor(CursorStyle::OperationNotAllowed)
            } else {
                button.cursor_pointer().hover(move |style| style.bg(hover))
            }
        })
}

/// The checkbox box of the extended properties (`structureCheckboxClass`).
fn check_box(checked: bool, disabled: bool, size: f32, theme: &DbxTheme) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(ds(size))
        .rounded(ds(3.))
        .border_1()
        .border_color(if checked { theme.primary } else { theme.input })
        .when(checked, |box_| box_.bg(theme.primary).child(icon(IconName::Check, size - 3., theme.primary_foreground)))
        .when(disabled, |box_| box_.opacity(0.5))
}

/// The grid's control look around a Custom cell's input: transparent, `h-[control-height]`.
fn cell_input(input: &Entity<InputState>, d: &ColumnsDelegate, disabled: bool, mono: bool) -> Input {
    let m = d.metrics;
    Input::new(input)
        .appearance(false)
        .bordered(false)
        .focus_bordered(false)
        .h(ds(m.control_height))
        .px(ds(m.control_px))
        .text_size(ds(m.font_size))
        .disabled(disabled)
        .when(mono, |input| input.font_family(MONO_FAMILY))
}

/// A `Select` trigger drawn in a Custom cell (`structure-grid-control h-[control-height] rounded-[6px]
/// px-[control-px]`, the chevron on the right).
fn select_trigger(
    id: impl Into<SharedString>,
    label: SharedString,
    placeholder: bool,
    width: f32,
    mono: bool,
    disabled: bool,
    d: &ColumnsDelegate,
    theme: &DbxTheme,
) -> Stateful<Div> {
    let m = d.metrics;
    let id: SharedString = id.into();
    let selector = id.to_string();
    h_flex()
        .id(id)
        .debug_selector(move || selector.clone())
        .relative()
        .flex_none()
        .w(ds(width))
        .h(ds(m.control_height))
        .px(ds(m.control_px))
        .items_center()
        .justify_between()
        .gap(ds(4.))
        .rounded(ds(6.))
        .border_1()
        .border_color(theme.input)
        .text_size(ds(m.font_size))
        .when(mono, |trigger| trigger.font_family(MONO_FAMILY))
        .when(placeholder, |trigger| trigger.text_color(theme.muted_foreground))
        .map(|trigger| {
            if disabled {
                trigger.opacity(0.5).cursor(CursorStyle::OperationNotAllowed)
            } else {
                trigger.cursor_pointer()
            }
        })
        .child(div().min_w_0().truncate().child(label))
        .child(icon(IconName::ChevronDown, 16., with_opacity(theme.foreground, 0.6)))
}

/// What a button or checkbox does: runs `f` on the editor, outside any grid update.
type EditorAction = Rc<dyn Fn(&mut Window, &mut App)>;

fn on_editor<F>(d: &ColumnsDelegate, f: F) -> EditorAction
where
    F: Fn(&mut StructureEditor, &mut Window, &mut gpui_kit::Context<StructureEditor>) + 'static,
{
    let editor = d.editor.clone();
    Rc::new(move |window, cx| {
        let _ = editor.update(cx, |this, cx| f(this, window, cx));
    })
}

/// A press, or `keys` while focused (Enter / Space on a `<button>`, Space on a checkbox), runs
/// `action`. With a focus handle the control is a Tab stop with the `focus-visible` ring.
fn activatable(
    control: Stateful<Div>,
    focus: Option<FocusHandle>,
    keys: &'static [&'static str],
    action: EditorAction,
    theme: &DbxTheme,
) -> Stateful<Div> {
    let ring = with_opacity(theme.ring, 0.5);
    let click = action.clone();
    control.on_click(move |_, window, cx| click(window, cx)).when_some(focus, move |control, focus| {
        control.track_focus(&focus).focus(move |style| style.border_color(ring)).on_key_down(
            move |event: &KeyDownEvent, window, cx| {
                let m = &event.keystroke.modifiers;
                if keys.contains(&event.keystroke.key.as_str()) && !(m.control || m.platform || m.alt || m.shift) {
                    action(window, cx);
                    cx.stop_propagation();
                }
            },
        )
    })
}

/// A `<button>`'s keys.
const BUTTON_KEYS: &[&str] = &["enter", "space"];
/// An `<input type="checkbox">`'s key.
const CHECKBOX_KEYS: &[&str] = &["space"];

fn row_id(row: &RowSnapshot) -> String {
    row.draft.id.clone()
}

/// The focus handle of `control` on column `id`, when the editor created it.
fn focus_of(d: &ColumnsDelegate, id: &str, control: CellControl) -> Option<FocusHandle> {
    d.widgets.borrow().get(id).and_then(|w| w.focus.get(&control).cloned())
}

/// The Manticore properties a column draws (`isManticoreTextColumn` / `isManticoreJsonColumn`).
pub(super) fn manticore_properties(
    db: Option<DatabaseType>,
    data_type: &str,
) -> &'static [(&'static str, CellControl)] {
    let base = data_type_base_input_value(db, data_type).trim().to_lowercase();
    if base == "text" || base == "string" {
        &[
            ("manticoreIndexed", CellControl::ManticoreIndexed),
            ("manticoreStored", CellControl::ManticoreStored),
            ("manticoreAttribute", CellControl::ManticoreAttribute),
        ]
    } else if base == "json" {
        &[("manticoreSecondaryIndex", CellControl::ManticoreSecondaryIndex)]
    } else {
        &[]
    }
}

/// The Tab stops a Custom cell draws, in DOM order: only what is drawn and enabled (a disabled
/// `<input>` or `<button>` is not tabbable, an absent one does not exist).
pub(super) fn tab_stops(
    field: ColumnField,
    snapshot: &RowSnapshot,
    info: &GridInfo,
    ctx: &EditorContext,
    widgets: &RowWidgets,
    cx: &App,
) -> Vec<FocusHandle> {
    let draft = &snapshot.draft;
    let gates = &snapshot.gates;
    let db = info.db;
    let control = |control: CellControl| widgets.focus.get(&control).cloned();
    let input = |input: &Option<Entity<InputState>>| input.as_ref().map(|input| input.read(cx).focus_handle(cx));
    let trigger = |select: &Option<Entity<SearchableSelect>>| {
        select.as_ref().map(|select| select.read(cx).trigger_focus_handle().clone())
    };
    let mut stops: Vec<Option<FocusHandle>> = Vec::new();
    match field {
        ColumnField::Actions => {
            if info.drag_controls && snapshot.can_drag {
                stops.push(control(CellControl::Grip));
            }
            if info.can_add_column && !draft.marked_for_drop {
                stops.push(control(CellControl::Copy));
            }
            // Drop / Restore when `canDropColumn`; Remove on a new column is always enabled.
            if draft.original.is_none() || !gates.drop {
                stops.push(control(CellControl::Drop));
            }
        }
        ColumnField::Length => {
            if is_mysql_enum_data_type(db, &draft.data_type) {
                if !gates.type_ {
                    stops.push(control(CellControl::Enum));
                }
            } else if is_postgres_geometry_data_type(db, &draft.data_type) {
                if !gates.type_ {
                    stops.push(trigger(&widgets.geometry));
                    stops.push(input(&widgets.srid));
                }
            } else {
                if !gates.length {
                    stops.push(input(&widgets.length));
                }
                if !length_unit_options(draft, ctx).is_empty() && !gates.length_unit {
                    stops.push(trigger(&widgets.unit));
                }
            }
        }
        ColumnField::DefaultValue => {
            if !gates.default_value {
                stops.push(input(&widgets.default_value));
                stops.push(control(CellControl::Presets));
            }
        }
        ColumnField::Comment => {
            if !gates.comment {
                stops.push(input(&widgets.comment));
                stops.push(control(CellControl::Comment));
            }
        }
        ColumnField::ExtendedProperties => {
            if db == Some(DatabaseType::ManticoreSearch) {
                if !is_manticore_column_property_disabled(draft, ctx) {
                    for (_, control_id) in manticore_properties(db, &draft.data_type) {
                        stops.push(control(*control_id));
                    }
                }
            } else if info.dialect == "mysql" {
                stops.push(control(CellControl::AutoIncrement));
                if snapshot.counter_column {
                    stops.push(control(CellControl::Counter));
                }
                stops.push(control(CellControl::OnUpdate));
            } else if info.dialect == "postgres" {
                stops.push(trigger(&widgets.identity));
                if draft.extra.identity.as_ref().is_some_and(|identity| identity.generation.is_some()) {
                    stops.push(input(&widgets.seed));
                    stops.push(input(&widgets.increment));
                }
            } else if info.dialect == "sqlserver" && can_edit_sql_server_identity(draft) {
                stops.push(control(CellControl::IdentityCheck));
                if is_sql_server_identity_checked(draft) {
                    stops.push(input(&widgets.seed));
                    stops.push(input(&widgets.increment));
                }
            }
        }
        _ => {}
    }
    stops.into_iter().flatten().collect()
}

// ---------------------------------------------------------------------------------------------
// Actions (`TSE:4445-4492`)
// ---------------------------------------------------------------------------------------------

/// The ordinal with the key icon, the drag grip and the copy and drop buttons.
pub(super) fn render_actions_cell(
    d: &ColumnsDelegate,
    row: usize,
    cx: &mut Context<FormGrid<ColumnsDelegate>>,
) -> AnyElement {
    let theme = DbxTheme::get(cx).clone();
    let m = d.metrics;
    let snapshot = &d.rows[row];
    let draft = &snapshot.draft;
    let id = row_id(snapshot);
    let info = &d.info;
    let dropped = draft.marked_for_drop;
    let existing = draft.original.is_some();

    // `columnOrdinalIndicatorWidth`: shared by every row, `border-r pr-0.5`.
    let ordinal = h_flex()
        .flex_none()
        .w(ds(info.ordinal_width))
        .items_center()
        .justify_center()
        .gap(ds(4.))
        .pr(ds(2.))
        .border_r_1()
        .border_color(theme.border)
        .text_color(theme.muted_foreground)
        .child(div().child(SharedString::from((row + 1).to_string())))
        .when(draft.is_primary_key, |ordinal| {
            ordinal.child(icon(IconName::KeyRound, m.icon_size, tailwind("amber-500")))
        });

    // The grip is a `<Button>` too: a Tab stop while it can drag (the drag itself is the pointer's).
    let grip = info.drag_controls.then(|| {
        let title = t(cx, "structureEditor.dragColumn");
        let grip = FormGrid::<ColumnsDelegate>::grip(
            row,
            snapshot.can_drag,
            IconName::ListChevronsUpDown,
            GripStyle { active: info.local_order_changed, title },
            &m,
            cx,
        );
        let focus = focus_of(d, &id, CellControl::Grip).filter(|_| snapshot.can_drag);
        // No box of its own (the actions width is exact): the focus tints the grip.
        div()
            .id(SharedString::from(format!("column-grip-focus-{row}")))
            .flex_none()
            .rounded(theme.radius_md)
            .when_some(focus, |wrap, focus| {
                let ring = with_opacity(theme.ring, 0.25);
                wrap.track_focus(&focus).focus(move |style| style.bg(ring))
            })
            .child(grip)
    });

    // The copy button: `:disabled="!canAddColumn || column.markedForDrop"`.
    let copy_disabled = !info.can_add_column || dropped;
    let copy_id = id.clone();
    let copy = cell_button(format!("column-copy-{row}"), copy_disabled, m.control_height, &theme)
        .child(icon(IconName::Copy, m.icon_size, theme.foreground))
        .when(!copy_disabled, |button| {
            activatable(
                button.tooltip(shortcut_tooltip(COPY_COLUMN_SHORTCUT_HINT.into())),
                focus_of(d, &id, CellControl::Copy),
                BUTTON_KEYS,
                on_editor(d, move |this, window, cx| this.copy_column(&copy_id, window, cx)),
                &theme,
            )
        });

    // Drop / restore for an existing column, remove for a new one. The hint is `⌘/Ctrl+Del`, or
    // Restore on a dropped row (`TSE:4486-4488`); a disabled button shows none.
    let drop_id = id.clone();
    let drop_focus = focus_of(d, &id, CellControl::Drop);
    let drop_hint: SharedString =
        if dropped { t(cx, "structureEditor.restore") } else { DROP_COLUMN_SHORTCUT_HINT.into() };
    let last = if existing {
        let disabled = snapshot.gates.drop;
        cell_button(format!("column-drop-{row}"), disabled, m.control_height, &theme)
            .child(icon(if dropped { IconName::RefreshCw } else { IconName::Trash2 }, m.icon_size, theme.foreground))
            .when(!disabled, |button| {
                activatable(
                    button.tooltip(shortcut_tooltip(drop_hint.clone())),
                    drop_focus.clone(),
                    BUTTON_KEYS,
                    on_editor(d, move |this, window, cx| this.toggle_drop_column(&drop_id, window, cx)),
                    &theme,
                )
            })
    } else {
        activatable(
            cell_button(format!("column-remove-{row}"), false, m.control_height, &theme)
                .child(icon(IconName::X, m.icon_size, theme.foreground))
                .tooltip(shortcut_tooltip(drop_hint)),
            drop_focus,
            BUTTON_KEYS,
            on_editor(d, move |this, window, cx| this.remove_new_column(&drop_id, window, cx)),
            &theme,
        )
    };

    h_flex()
        .min_w_0()
        .items_center()
        .child(ordinal)
        .child(h_flex().min_w_0().items_center().gap(ds(2.)).pl(ds(2.)).children(grip).child(copy).child(last))
        .into_any_element()
}

// ---------------------------------------------------------------------------------------------
// Length (`TSE:4513-4584`)
// ---------------------------------------------------------------------------------------------

/// The enum popover button, the PostgreSQL geometry type and SRID, or the length input with its
/// BYTE / CHAR unit select.
pub(super) fn render_length_cell(
    d: &ColumnsDelegate,
    row: usize,
    cx: &mut Context<FormGrid<ColumnsDelegate>>,
) -> AnyElement {
    let theme = DbxTheme::get(cx).clone();
    let m = d.metrics;
    let snapshot = &d.rows[row];
    let draft = &snapshot.draft;
    let id = row_id(snapshot);
    let db = d.info.db;
    let widgets = d.widgets.borrow();
    let widgets = widgets.get(&id);

    if is_mysql_enum_data_type(db, &draft.data_type) {
        let count = draft.enum_values.as_ref().map_or(0, Vec::len).to_string();
        let label = t_args(cx, "structureEditor.enumValueCount", &[("count", count.as_str())]);
        let disabled = snapshot.gates.type_;
        let open_id = id.clone();
        let focus = widgets.and_then(|w| w.focus.get(&CellControl::Enum).cloned());
        return div()
            .relative()
            .w_full()
            .child(
                select_trigger(format!("column-enum-{row}"), label, false, 0., true, disabled, d, &theme)
                    .w_full()
                    .when(!disabled, |trigger| {
                        activatable(
                            trigger,
                            focus,
                            BUTTON_KEYS,
                            on_editor(d, move |this, window, cx| {
                                this.open_cell_popover(&open_id, Anchor::Enum, window, cx)
                            }),
                            &theme,
                        )
                    }),
            )
            .child(probe(&d.anchors, &id, Anchor::Enum))
            .into_any_element();
    }

    if is_postgres_geometry_data_type(db, &draft.data_type) {
        let disabled = snapshot.gates.type_;
        let geometry_type = postgres_geometry_type_value(&draft.data_type);
        let srid = postgres_geometry_srid_value(&draft.data_type);
        let hint = (geometry_type.is_empty() && !srid.is_empty()).then(|| {
            div()
                .text_size(ds(m.font_size))
                .text_color(theme.muted_foreground)
                .child(t(cx, "structureEditor.geometryEmptyTypeHint"))
        });
        let select = widgets.and_then(|w| w.geometry.clone());
        let srid_input = widgets.and_then(|w| w.srid.clone());
        return v_flex()
            .min_w_0()
            .gap(ds(2.))
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap(ds(4.))
                    .child(
                        div().flex_1().min_w_0().children(
                            select.map(|select| div().when(disabled, |wrap| wrap.opacity(0.5)).child(select)),
                        ),
                    )
                    .children(srid_input.map(|input| {
                        div().flex_none().w(ds(80.)).child(cell_input(&input, d, disabled, true).w_full())
                    })),
            )
            .children(hint)
            .into_any_element();
    }

    // Length input plus the unit `Select` (the editor keeps its value and disabled state in step).
    let length_disabled = snapshot.gates.length;
    let input = widgets.and_then(|w| w.length.clone());
    let unit_options = length_unit_options(draft, &d.ctx);
    let unit_select = widgets
        .and_then(|w| w.unit.clone())
        .filter(|_| !unit_options.is_empty())
        .map(|select| div().flex_none().child(select));
    h_flex()
        .min_w_0()
        .items_center()
        .gap(ds(4.))
        .child(
            div().flex_1().min_w_0().children(input.map(|input| cell_input(&input, d, length_disabled, true).w_full())),
        )
        .children(unit_select)
        .into_any_element()
}

// ---------------------------------------------------------------------------------------------
// Default (`TSE:4604-4620`)
// ---------------------------------------------------------------------------------------------

/// The default input and the presets dropdown trigger.
pub(super) fn render_default_cell(
    d: &ColumnsDelegate,
    row: usize,
    cx: &mut Context<FormGrid<ColumnsDelegate>>,
) -> AnyElement {
    let theme = DbxTheme::get(cx).clone();
    let m = d.metrics;
    let snapshot = &d.rows[row];
    let id = row_id(snapshot);
    let disabled = snapshot.gates.default_value;
    let (input, presets) = {
        let widgets = d.widgets.borrow();
        let row_widgets = widgets.get(&id);
        (row_widgets.and_then(|w| w.default_value.clone()), row_widgets.and_then(|w| w.presets.clone()))
    };
    let open_id = id.clone();
    let title = t(cx, "structureEditor.defaultValuePresets");
    h_flex()
        .min_w_0()
        .items_center()
        .gap(ds(4.))
        .child(div().flex_1().min_w_0().children(input.map(|input| cell_input(&input, d, disabled, true).w_full())))
        .child(
            cell_button(format!("column-presets-{row}"), disabled, m.control_height, &theme)
                .child(icon(IconName::ChevronDown, m.icon_size, theme.foreground))
                .child(probe(&d.anchors, &id, Anchor::Presets))
                // The `DropdownMenuContent` (the select draws no trigger of its own, so no box here).
                .children(presets)
                .when(!disabled, |button| {
                    activatable(
                        button.tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx)),
                        focus_of(d, &id, CellControl::Presets),
                        BUTTON_KEYS,
                        on_editor(d, move |this, window, cx| this.toggle_presets(&open_id, window, cx)),
                        &theme,
                    )
                }),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------------------------
// Comment (`TSE:4621-4648`)
// ---------------------------------------------------------------------------------------------

/// The comment input and the button that opens the larger editor.
pub(super) fn render_comment_cell(
    d: &ColumnsDelegate,
    row: usize,
    cx: &mut Context<FormGrid<ColumnsDelegate>>,
) -> AnyElement {
    let theme = DbxTheme::get(cx).clone();
    let m = d.metrics;
    let snapshot = &d.rows[row];
    let id = row_id(snapshot);
    let disabled = snapshot.gates.comment;
    let input = d.widgets.borrow().get(&id).and_then(|w| w.comment.clone());
    let open_id = id.clone();
    let title = t(cx, "structureEditor.editComment");
    h_flex()
        .min_w_0()
        .items_center()
        .gap(ds(4.))
        .child(div().flex_1().min_w_0().children(input.map(|input| cell_input(&input, d, disabled, false).w_full())))
        .child(
            cell_button(format!("column-comment-{row}"), disabled, m.control_height, &theme)
                .child(icon(IconName::Maximize2, m.icon_size, theme.foreground))
                .child(probe(&d.anchors, &id, Anchor::Comment))
                .when(!disabled, |button| {
                    activatable(
                        button.tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx)),
                        focus_of(d, &id, CellControl::Comment),
                        BUTTON_KEYS,
                        on_editor(d, move |this, window, cx| {
                            this.open_cell_popover(&open_id, Anchor::Comment, window, cx)
                        }),
                        &theme,
                    )
                }),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------------------------
// Extended properties (`TSE:4675-4852`)
// ---------------------------------------------------------------------------------------------

/// A property label: `<label class="flex items-center gap-1.5">` with its checkbox, a Tab stop that
/// Space toggles while enabled.
#[allow(clippy::too_many_arguments)]
fn property_label(
    id: String,
    checked: bool,
    disabled: bool,
    label: SharedString,
    title: SharedString,
    focus: Option<FocusHandle>,
    d: &ColumnsDelegate,
    theme: &DbxTheme,
    on_toggle: impl Fn(&mut StructureEditor, bool, &mut Window, &mut Context<StructureEditor>) + 'static,
) -> Stateful<Div> {
    let m = d.metrics;
    let tooltip = title.clone();
    let ring = with_opacity(theme.ring, 0.2);
    h_flex()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id.clone())
        .min_w_0()
        .items_center()
        .gap(ds(6.))
        .when(!disabled, |row| row.cursor_pointer())
        .child(check_box(checked, disabled, m.checkbox_size, theme))
        .child(div().min_w_0().truncate().child(label))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .when(!disabled, |row| {
            // The label has no border box of its own: the focus tints it.
            activatable(
                row.rounded(ds(3.)),
                focus,
                CHECKBOX_KEYS,
                on_editor(d, move |this, window, cx| on_toggle(this, !checked, window, cx)),
                theme,
            )
            .focus(move |style| style.bg(ring))
        })
}

/// The dialect's extended properties: MySQL AUTO_INCREMENT and ON UPDATE, PostgreSQL identity, SQL
/// Server identity and Manticore's column properties. Other dialects draw nothing.
pub(super) fn render_extended_cell(
    d: &ColumnsDelegate,
    row: usize,
    cx: &mut Context<FormGrid<ColumnsDelegate>>,
) -> AnyElement {
    let theme = DbxTheme::get(cx).clone();
    let m = d.metrics;
    let snapshot = &d.rows[row];
    let draft = &snapshot.draft;
    let id = row_id(snapshot);
    let db = d.info.db;
    let dialect = d.info.dialect;
    let mut cell = h_flex().min_w_0().items_center().gap(ds(8.));

    if db == Some(DatabaseType::ManticoreSearch) {
        let disabled = is_manticore_column_property_disabled(draft, &d.ctx);
        for (property, control) in manticore_properties(db, &draft.data_type).iter().copied() {
            let (name, checked) = match property {
                "manticoreIndexed" => ("indexed", draft.extra.manticore_indexed == Some(true)),
                "manticoreStored" => ("stored", draft.extra.manticore_stored == Some(true)),
                "manticoreAttribute" => ("attribute", draft.extra.manticore_attribute == Some(true)),
                _ => ("secondary_index", draft.extra.manticore_secondary_index == Some(true)),
            };
            let toggle_id = id.clone();
            cell = cell.child(property_label(
                format!("column-{property}-{row}"),
                checked,
                disabled,
                name.into(),
                name.into(),
                focus_of(d, &id, control),
                d,
                &theme,
                move |this, on, window, cx| {
                    this.apply_cell_edit(&toggle_id, CellEdit::Manticore(property, on), window, cx)
                },
            ));
        }
    } else if dialect == "mysql" {
        let label = t(cx, "structureEditor.autoIncrement");
        let toggle_id = id.clone();
        cell = cell.child(property_label(
            format!("column-auto-increment-{row}"),
            draft.extra.auto_increment == Some(true),
            false,
            label.clone(),
            label,
            focus_of(d, &id, CellControl::AutoIncrement),
            d,
            &theme,
            move |this, on, window, cx| this.apply_cell_edit(&toggle_id, CellEdit::AutoIncrement(on), window, cx),
        ));
        if snapshot.counter_column {
            let counter = &d.info.counter;
            let shown = if counter.value.is_empty() { "—".to_string() } else { counter.value.clone() };
            let title = t_args(cx, "structureEditor.editMysqlAutoIncrementValue", &[("value", shown.as_str())]);
            let open_id = id.clone();
            let trigger_icon = if counter.loading {
                IconName::LoaderCircle
            } else if !counter.error.is_empty() {
                IconName::TriangleAlert
            } else {
                IconName::Pencil
            };
            let color =
                if !counter.error.is_empty() && !counter.loading { theme.destructive } else { theme.muted_foreground };
            cell = cell.child(activatable(
                cell_button(format!("column-counter-{row}"), false, m.control_height, &theme)
                    .child(icon(
                        trigger_icon,
                        m.icon_size,
                        if counter.loading || !counter.error.is_empty() { color } else { theme.foreground },
                    ))
                    .child(probe(&d.anchors, &id, Anchor::Counter))
                    .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx)),
                focus_of(d, &id, CellControl::Counter),
                BUTTON_KEYS,
                on_editor(d, move |this, window, cx| this.open_cell_popover(&open_id, Anchor::Counter, window, cx)),
                &theme,
            ));
        }
        let label = t(cx, "structureEditor.onUpdateCurrentTimestamp");
        let toggle_id = id.clone();
        cell = cell.child(property_label(
            format!("column-on-update-{row}"),
            draft.extra.on_update_current_timestamp == Some(true),
            false,
            label.clone(),
            label,
            focus_of(d, &id, CellControl::OnUpdate),
            d,
            &theme,
            move |this, on, window, cx| {
                this.apply_cell_edit(&toggle_id, CellEdit::OnUpdateCurrentTimestamp(on), window, cx)
            },
        ));
    } else if dialect == "postgres" {
        let generation = draft.extra.identity.as_ref().and_then(|identity| identity.generation.clone());
        // The identity `Select` (`w-28`), kept in step with the draft by the editor.
        let select = d.widgets.borrow().get(&id).and_then(|w| w.identity.clone());
        cell = cell.children(select.map(|select| div().flex_none().child(select)));
        if generation.is_some() {
            let widgets = d.widgets.borrow();
            let widgets = widgets.get(&id);
            for input in
                [widgets.and_then(|w| w.seed.clone()), widgets.and_then(|w| w.increment.clone())].into_iter().flatten()
            {
                cell = cell.child(div().flex_none().w(ds(56.)).child(cell_input(&input, d, false, false).w_full()));
            }
        }
    } else if dialect == "sqlserver" {
        let checked = is_sql_server_identity_checked(draft);
        let editable = can_edit_sql_server_identity(draft);
        let title = if editable || checked {
            t(cx, "structureEditor.identity")
        } else {
            t(cx, "structureEditor.sqlServerIdentityTypeHint")
        };
        let toggle_id = id.clone();
        cell = cell.child(property_label(
            format!("column-identity-check-{row}"),
            checked,
            !editable,
            t(cx, "structureEditor.autoIncrement"),
            title,
            focus_of(d, &id, CellControl::IdentityCheck),
            d,
            &theme,
            move |this, on, window, cx| this.apply_cell_edit(&toggle_id, CellEdit::SqlServerIdentity(on), window, cx),
        ));
        if checked {
            let widgets = d.widgets.borrow();
            let widgets = widgets.get(&id);
            for input in
                [widgets.and_then(|w| w.seed.clone()), widgets.and_then(|w| w.increment.clone())].into_iter().flatten()
            {
                cell = cell.child(div().flex_none().w(ds(56.)).child(cell_input(&input, d, !editable, false).w_full()));
            }
        }
    }
    cell.into_any_element()
}

// ---------------------------------------------------------------------------------------------
// The popovers (one overlay of the editor)
// ---------------------------------------------------------------------------------------------

/// The shared popover frame over `popover_layer_with` (reka's non-modal popover: an outside press
/// closes it and still reaches its target; Escape closes it and gives the focus back to its
/// trigger, `onCloseAutoFocus`).
pub(super) fn popover_frame(
    id: &'static str,
    anchor: Bounds<Pixels>,
    width: Option<f32>,
    min_width: f32,
    theme: &DbxTheme,
    window: &mut Window,
    cx: &mut Context<StructureEditor>,
    content: AnyElement,
) -> AnyElement {
    popover_layer_with(
        id,
        anchor,
        window.viewport_size(),
        width,
        min_width,
        true,
        theme,
        cx,
        |this: &mut StructureEditor, window, cx| this.close_cell_popover_by_press(window, cx),
        |this: &mut StructureEditor, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                this.dismiss_cell_popover(window, cx);
                cx.stop_propagation();
            }
        },
        |_, _, _, _| false,
        content,
    )
    .into_any_element()
}

/// `TSE:4521-4537`: the enum values, each an input with a remove button.
pub(super) fn render_enum_popover(
    this: &StructureEditor,
    row_id: &str,
    theme: &DbxTheme,
    cx: &mut Context<StructureEditor>,
) -> AnyElement {
    let font = this.density_metrics().font_size;
    let widgets = this.columns.widgets.borrow();
    let inputs = widgets.get(row_id).map(|w| w.enum_inputs.clone()).unwrap_or_default();
    let count = this
        .state
        .draft
        .columns
        .iter()
        .find(|c| c.id == row_id)
        .and_then(|c| c.enum_values.as_ref())
        .map_or(0, Vec::len);
    let add_id = row_id.to_string();
    let hover = theme.muted;
    let ring = with_opacity(theme.ring, 0.5);
    // The popover's first tabbable (`PopoverContent` focuses it on open).
    let add_focus = this.columns.enum_add_focus.clone();
    let editor = cx.weak_entity();
    let add: EditorAction = Rc::new(move |window, cx| {
        let add_id = add_id.clone();
        let _ = editor.update(cx, |this, cx| this.apply_cell_edit(&add_id, CellEdit::EnumAdd, window, cx));
    });
    let header = h_flex()
        .items_center()
        .justify_between()
        .gap(ds(8.))
        .mb(ds(8.))
        .child(div().text_size(ds(14.)).font_weight(FontWeight::MEDIUM).child(t(cx, "structureEditor.enumValues")))
        .child(
            activatable(
                h_flex()
                    .id("column-enum-add")
                    .debug_selector(|| "column-enum-add".into())
                    .h(ds(28.))
                    .px(ds(8.))
                    .items_center()
                    .gap(ds(4.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .text_size(ds(14.))
                    .child(icon(IconName::Plus, 14., theme.foreground))
                    .child(t(cx, "structureEditor.addEnumValue")),
                add_focus,
                BUTTON_KEYS,
                add,
                theme,
            )
            .focus(move |style| style.border_color(ring)),
        );
    let remove_title = t(cx, "structureEditor.removeEnumValue");
    let rows = inputs.iter().enumerate().map(|(index, input)| {
        let remove_id = row_id.to_string();
        let disabled = count <= 1;
        let title = remove_title.clone();
        h_flex()
            .items_center()
            .gap(ds(6.))
            .child(div().flex_1().min_w_0().child(
                Input::new(input).h(ds(32.)).px(ds(8.)).rounded(ds(6.)).text_size(ds(font)).font_family(MONO_FAMILY),
            ))
            .child(
                cell_button(format!("column-enum-remove-{index}"), disabled, 32., theme)
                    .child(icon(IconName::Trash2, 14., theme.foreground))
                    .tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
                    .when(!disabled, |button| {
                        button.on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_cell_edit(&remove_id, CellEdit::EnumRemove(index), window, cx)
                        }))
                    }),
            )
    });
    v_flex()
        .p(ds(6.))
        .child(header)
        .child(
            v_flex().id("column-enum-list").max_h(ds(256.)).overflow_y_scroll().gap(ds(6.)).pr(ds(4.)).children(rows),
        )
        .into_any_element()
}

/// `TSE:4630-4645`: the comment's own larger editor.
pub(super) fn render_comment_popover(
    this: &StructureEditor,
    row_id: &str,
    theme: &DbxTheme,
    cx: &mut Context<StructureEditor>,
) -> AnyElement {
    let draft = this.state.draft.columns.iter().find(|c| c.id == row_id);
    let name = draft.map(|c| c.name.clone()).unwrap_or_default();
    let disabled = draft.is_some_and(|c| c.marked_for_drop) || !this.ctx.caps.caps.comment;
    let area = this.columns.widgets.borrow().get(row_id).and_then(|w| w.comment_area.clone());
    let m = this.density_metrics();
    let label = if name.is_empty() { t(cx, "structureEditor.columnName") } else { name.into() };
    v_flex()
        .p(ds(4.))
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap(ds(8.))
                .mb(ds(8.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(ds(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(t(cx, "structureEditor.editComment")),
                )
                .child(
                    div()
                        .max_w(ds(176.))
                        .truncate()
                        .font_family(MONO_FAMILY)
                        .text_size(ds(m.font_size))
                        .text_color(theme.muted_foreground)
                        .child(label),
                ),
        )
        .children(area.map(|area| {
            div().w_full().min_h(ds(144.)).child(
                Textarea::new(&area)
                    .disabled(disabled)
                    .px(ds(m.control_padding_x))
                    .py(ds(m.cell_padding_y))
                    .text_size(ds(m.font_size)),
            )
        }))
        .into_any_element()
}

/// `TSE:4721-4738`: the next auto-increment value.
pub(super) fn render_counter_popover(
    this: &StructureEditor,
    theme: &DbxTheme,
    cx: &mut Context<StructureEditor>,
) -> AnyElement {
    let counter = this.counter_state();
    let input = this.columns.counter_input.clone();
    let disabled = super::column_rules::counter_input_disabled(
        counter.loading,
        &counter.error,
        this.state.draft.original_mysql_auto_increment_value.is_none(),
        this.state.saving,
    );
    let error = counter.error.clone();
    let m = this.density_metrics();
    v_flex()
        .p(ds(6.))
        .gap(ds(8.))
        .child(
            div()
                .text_size(ds(12.))
                .font_weight(FontWeight::MEDIUM)
                .child(t(cx, "structureEditor.mysqlAutoIncrementNextValue")),
        )
        .children(input.map(|input| {
            // `:title="mysqlAutoIncrementLoadError || undefined"` (`TSE:4731`).
            let title = (!error.is_empty()).then(|| SharedString::from(error.clone()));
            div()
                .id("column-counter-input")
                .w_full()
                .when_some(title, |wrap, title| {
                    wrap.tooltip(move |window, cx| Tooltip::new(title.clone()).build(window, cx))
                })
                .child(
                    Input::new(&input)
                        .h(ds(36.))
                        .px(ds(12.))
                        .rounded(ds(6.))
                        .text_size(ds(m.font_size.max(14.)))
                        .font_family(MONO_FAMILY)
                        .disabled(disabled),
                )
        }))
        .when(!error.is_empty(), |body| {
            body.child(div().text_size(ds(12.)).text_color(theme.destructive).child(SharedString::from(error.clone())))
        })
        .child(
            div()
                .text_size(ds(12.))
                .line_height(ds(20.))
                .text_color(theme.muted_foreground)
                .child(t(cx, "contextMenu.mysqlAutoIncrementNonemptyHint")),
        )
        .into_any_element()
}
