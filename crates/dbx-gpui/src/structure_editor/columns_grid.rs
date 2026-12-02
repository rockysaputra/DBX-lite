//! The Columns tab grid (Tasks 3 and 4) on P3.3's `FormGrid`.
//!
//! Task 3 fills the cells: [`ColumnsDelegate`] is the grid's delegate over a snapshot of the drafts
//! (`TSE:4407-4857`), the editor builds the snapshot, owns the inputs of the Custom cells, applies the
//! edits the grid and those inputs report ([`StructureEditor::apply_cell_edit`]) and draws the
//! popovers. The tool group (search, Add Column, Copy Fields, preset fields, `TSE:4335-4378`) belongs to
//! Tasks 4 and 5, which fill `render_columns_tools`.
//!
//! Re-entrancy: the delegate is called inside the grid's update and never touches another entity. Every
//! edit reaches the editor through a `FormGridEvent` or through the click of a button / the event of an
//! input the editor itself subscribes to; the editor then pushes a fresh snapshot with
//! [`StructureEditor::sync_columns_grid`].

use std::collections::HashMap;
use std::rc::Rc;

use dbx_core::models::connection::DatabaseType;
use futures::FutureExt as _;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::v_flex;
use gpui_kit::{
    div, point, prelude::*, px, AnyElement, App, Bounds, Context, Empty, Entity, FocusHandle, Focusable, Pixels, Point,
    SharedString, Subscription, WeakEntity, Window,
};

use super::column_cells::{
    manticore_properties, popover_frame, render_actions_cell, render_comment_cell, render_comment_popover,
    render_counter_popover, render_default_cell, render_enum_popover, render_extended_cell, render_length_cell,
    tab_stops, Anchor, Anchors, CellControl, CellEdit, OpenPopover, RowWidgets, WidgetMap,
};
use super::column_rules::{add_mysql_enum_value, remove_mysql_enum_value, update_mysql_enum_value};
use super::column_rules::{
    can_drag_column, can_drop_column_at, can_edit_sql_server_identity, can_show_column_drag_controls,
    column_actions_width, column_gates, column_ordinal_indicator_width, is_manticore_column_property_disabled,
    length_unit_options, mysql_auto_increment_input, parse_identity_number, set_identity_increment, set_identity_seed,
    set_primary_key, set_sql_server_identity, show_character_set, update_column_data_type, update_column_length,
    update_column_length_unit, update_postgres_geometry, uses_local_column_order, visible_column_fields, ColumnField,
    ColumnGates, TypeUpdateOptions,
};
use super::state::EditorContext;
use super::surface::{with_window, StructureEditor};
use crate::i18n::t;
use crate::objects::charset::{collation_options_for_charset, CharsetMetadata, CREATE_DATABASE_CHARSET_OPTIONS};
use crate::structure::capabilities::{can_add_table_structure_column, TableInfoTab};
use crate::structure::data_types::{
    data_type_base_input_value, data_type_length_input_value, data_type_length_unit_value, data_type_options,
    default_value_presets, is_mysql_enum_data_type, merge_data_type_options, supports_character_length_units,
    DefaultValuePreset, LengthUnit, POSTGRES_GEOMETRY_TYPES,
};
use crate::structure::draft::{has_local_table_column_order_change, ColumnDraft, ColumnIdentity};
use crate::structure::grid_layout::{
    structure_column_persistence, structure_density_metrics, StructureDensity, StructureDensityMetrics,
};
use crate::structure::metadata::{load_charset_metadata, Sequencer};
use crate::structure::mysql::can_edit_mysql_auto_increment_counter;
use crate::structure::persist::StructureViewport;
use crate::structure::runtime::data_type_options_cache;
use crate::structure::type_help::{data_type_tooltip_keys, gaussdb_m_type_display_name};
use crate::theme::DbxTheme;
use crate::widgets::form_grid::{
    CellKind, CellState, CellValue, ColumnSpec, FormGrid, FormGridDelegate, FormGridEvent, FormGridMetrics, RowFlags,
    RowSelection, SelectTexts,
};
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent, TriggerStyle};
use crate::workspace::metrics::{ds, rem_scale};

// ---------------------------------------------------------------------------------------------
// The snapshot the delegate draws
// ---------------------------------------------------------------------------------------------

/// One column: the draft, its cell gates and what the search and the counter say of it.
#[derive(Clone, Debug, PartialEq)]
pub struct RowSnapshot {
    pub draft: ColumnDraft,
    pub gates: ColumnGates,
    /// `canDragColumn(index)`.
    pub can_drag: bool,
    /// `columnFieldMatchesSearch(column.name)` / `(column.comment)` (`TSE:3053`).
    pub hit_name: bool,
    pub hit_comment: bool,
    /// `isMysqlAutoIncrementCounterColumn` (`TSE:1147`).
    pub counter_column: bool,
    /// `structure-column-search-current` besides the selection: the search highlight or the row whose
    /// context menu is open (`TSE:3025`, `:4434`).
    pub current: bool,
}

/// The auto-increment counter the extended cell shows (`TSE:4706-4738`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CounterInfo {
    pub value: String,
    pub loading: bool,
    pub error: String,
}

/// The translated strings the cells draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridTexts {
    pub yes: SharedString,
    pub no: SharedString,
    pub type_placeholder: SharedString,
    pub no_match: SharedString,
    pub charset_placeholder: SharedString,
    pub collation_placeholder: SharedString,
}

/// Everything about the grid that is not one row.
#[derive(Clone, Debug, PartialEq)]
pub struct GridInfo {
    pub db: Option<DatabaseType>,
    /// The UI dialect (`structureDialect`).
    pub dialect: &'static str,
    pub driver_profile: Option<String>,
    pub create_mode: bool,
    pub saving: bool,
    pub loading: bool,
    /// `canShowColumnDragControls` (`TSE:2670`).
    pub drag_controls: bool,
    /// `hasLocalColumnOrderChange` (`TSE:2685`).
    pub local_order_changed: bool,
    pub can_add_column: bool,
    pub ordinal_width: f32,
    pub actions_width: f32,
    pub fields: Vec<(ColumnField, usize)>,
    pub density: StructureDensity,
    pub supports_length_units: bool,
    pub type_options: Rc<[String]>,
    pub charsets: Rc<[String]>,
    pub charset_meta: Option<Rc<CharsetMetadata>>,
    pub presets: Vec<DefaultValuePreset>,
    pub counter: CounterInfo,
    pub texts: GridTexts,
}

/// The data type of a gaussdb-m column reads in MySQL names (`gaussdbMDataTypeDisplayName`,
/// `TSE:1589`).
fn gaussdb_m(info: &GridInfo) -> bool {
    info.db == Some(DatabaseType::Gaussdb)
        && info.driver_profile.as_deref().is_some_and(|p| p.eq_ignore_ascii_case("gaussdb-m"))
}

// ---------------------------------------------------------------------------------------------
// The delegate
// ---------------------------------------------------------------------------------------------

pub struct ColumnsDelegate {
    pub(super) columns: Vec<ColumnSpec>,
    pub(super) rows: Vec<RowSnapshot>,
    pub(super) info: GridInfo,
    pub(super) ctx: Rc<EditorContext>,
    pub(super) metrics: FormGridMetrics,
    pub(super) editor: WeakEntity<StructureEditor>,
    pub(super) widgets: WidgetMap,
    pub(super) anchors: Anchors,
}

impl ColumnsDelegate {
    fn field(&self, col: usize) -> Option<ColumnField> {
        self.info.fields.get(col).map(|(field, _)| *field)
    }
}

impl FormGridDelegate for ColumnsDelegate {
    fn columns(&self) -> &[ColumnSpec] {
        &self.columns
    }

    fn row_count(&self) -> usize {
        self.rows.len()
    }

    fn row_key(&self, row: usize) -> String {
        self.rows[row].draft.id.clone()
    }

    /// `columnRowClass` (`TSE:3017-3031`): a dropped row is dimmed and not selectable; the search
    /// highlights a matching row.
    fn row_flags(&self, row: usize) -> RowFlags {
        let snapshot = &self.rows[row];
        let dropped = snapshot.draft.marked_for_drop;
        RowFlags {
            selectable: !dropped,
            draggable: snapshot.can_drag,
            dimmed: dropped,
            search_match: snapshot.hit_name || snapshot.hit_comment,
            current: snapshot.current,
        }
    }

    fn cell(&self, row: usize, col: usize) -> CellState {
        let snapshot = &self.rows[row];
        let draft = &snapshot.draft;
        let db = self.info.db;
        let texts = &self.info.texts;
        match self.field(col) {
            Some(ColumnField::Name) => CellState {
                value: CellValue::Text(draft.name.clone()),
                disabled: snapshot.gates.name,
                search_hit: snapshot.hit_name,
                ..CellState::default()
            },
            Some(ColumnField::Type) => {
                let base = data_type_base_input_value(db, &draft.data_type);
                let labels: Rc<[(String, String)]> = if gaussdb_m(&self.info) {
                    self.info
                        .type_options
                        .iter()
                        .cloned()
                        .chain(std::iter::once(base.clone()))
                        .map(|option| {
                            let label = gaussdb_m_type_display_name(&option);
                            (option, label)
                        })
                        .collect()
                } else {
                    Rc::from(Vec::new())
                };
                CellState {
                    value: CellValue::Choice(base),
                    disabled: snapshot.gates.type_,
                    placeholder: Some(texts.type_placeholder.to_string()),
                    options: self.info.type_options.clone(),
                    option_labels: labels,
                    ..CellState::default()
                }
            }
            Some(ColumnField::Nullable) => CellState {
                value: CellValue::Bool(draft.is_nullable),
                disabled: snapshot.gates.nullable,
                caption: Some(if draft.is_nullable { texts.yes.to_string() } else { texts.no.to_string() }),
                ..CellState::default()
            },
            Some(ColumnField::PrimaryKey) => CellState {
                value: CellValue::Bool(draft.is_primary_key),
                disabled: snapshot.gates.primary_key,
                ..CellState::default()
            },
            Some(ColumnField::CharacterSet) => CellState {
                value: CellValue::Choice(draft.character_set.clone().unwrap_or_default()),
                disabled: snapshot.gates.charset,
                placeholder: Some(texts.charset_placeholder.to_string()),
                options: self.info.charsets.clone(),
                ..CellState::default()
            },
            Some(ColumnField::Collation) => {
                let charset = draft.character_set.clone().unwrap_or_default();
                let options = collation_options_for_charset(self.info.charset_meta.as_deref(), &charset);
                CellState {
                    value: CellValue::Choice(draft.collation.clone().unwrap_or_default()),
                    disabled: snapshot.gates.charset,
                    placeholder: Some(texts.collation_placeholder.to_string()),
                    options: Rc::from(options),
                    ..CellState::default()
                }
            }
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
        match self.field(col) {
            Some(ColumnField::Actions) => render_actions_cell(self, row, cx),
            Some(ColumnField::Length) => render_length_cell(self, row, cx),
            Some(ColumnField::DefaultValue) => render_default_cell(self, row, cx),
            Some(ColumnField::Comment) => render_comment_cell(self, row, cx),
            Some(ColumnField::ExtendedProperties) => render_extended_cell(self, row, cx),
            _ => Empty.into_any_element(),
        }
    }

    /// The Tab stops a Custom cell draws: its enabled inputs, select triggers, buttons and checkboxes,
    /// in Vue's DOM order (a hidden or disabled one is not a stop, B2).
    fn custom_focus(&self, row: usize, col: usize, cx: &App) -> Vec<FocusHandle> {
        let Some(field) = self.field(col) else { return Vec::new() };
        let Some(snapshot) = self.rows.get(row) else { return Vec::new() };
        let widgets = self.widgets.borrow();
        let Some(row_widgets) = widgets.get(&snapshot.draft.id) else { return Vec::new() };
        tab_stops(field, snapshot, &self.info, &self.ctx, row_widgets, cx)
    }

    /// The actions header: the `#` box over the ordinals, then the label (`TSE:4420-4424`).
    fn render_header(&self, col: usize, window: &mut Window, cx: &mut Context<FormGrid<Self>>) -> Option<AnyElement> {
        if self.field(col) != Some(ColumnField::Actions) {
            return None;
        }
        let theme = DbxTheme::get(cx);
        let _ = window;
        Some(
            h_flex()
                .min_w_0()
                .items_center()
                .child(
                    div()
                        .flex_none()
                        .w(ds(self.info.ordinal_width))
                        .pr(ds(2.))
                        .border_r_1()
                        .border_color(theme.border)
                        .text_center()
                        .text_color(theme.muted_foreground)
                        .child("#"),
                )
                .child(div().min_w_0().flex_1().pl(ds(2.)).text_center().child(t(cx, ColumnField::Actions.label_key())))
                .into_any_element(),
        )
    }

    /// The type select's `:option-tooltip="dataTypeTooltip"` (`TSE:4506`): the help panel beside the
    /// card shows the active option's help (the locale paragraphs joined by a blank line), and goes
    /// with the select.
    fn configure_select(
        &self,
        row: usize,
        col: usize,
        select: &mut SearchableSelect,
        _: &mut Window,
        _: &mut Context<SearchableSelect>,
    ) {
        let _ = row;
        if self.field(col) != Some(ColumnField::Type) {
            return;
        }
        let (db, profile) = (self.info.db, self.info.driver_profile.clone());
        select.set_option_help(Some(Rc::new(move |option: &str, cx: &App| {
            let keys = data_type_tooltip_keys(db, profile.as_deref(), option)?;
            Some(SharedString::from(keys.iter().map(|key| t(cx, key).to_string()).collect::<Vec<_>>().join("\n\n")))
        })));
    }

    fn select_texts(&self, col: usize) -> SelectTexts {
        match self.field(col) {
            Some(ColumnField::Type) => SelectTexts {
                search_placeholder: Some(self.info.texts.type_placeholder.clone()),
                empty_text: Some(self.info.texts.no_match.clone()),
            },
            Some(ColumnField::CharacterSet) => SelectTexts {
                search_placeholder: Some(self.info.texts.charset_placeholder.clone()),
                empty_text: Some(self.info.texts.no_match.clone()),
            },
            Some(ColumnField::Collation) => SelectTexts {
                search_placeholder: Some(self.info.texts.collation_placeholder.clone()),
                empty_text: Some(self.info.texts.no_match.clone()),
            },
            _ => SelectTexts::default(),
        }
    }

    /// `canDropColumnAt` (`TSE:2656`).
    fn can_drop(&self, source: usize, insertion: usize) -> bool {
        // References only: this runs per insertion candidate on every drag move (B11).
        let columns: Vec<&ColumnDraft> = self.rows.iter().map(|row| &row.draft).collect();
        can_drop_column_at(&columns, self.info.drag_controls, self.info.loading, self.info.saving, source, insertion)
    }

    /// The owner moves the column when it hears `RowMoved` (`moveColumnTo`, Task 4).
    fn move_row(&mut self, _: usize, _: usize, _: &mut Window, _: &mut Context<FormGrid<Self>>) {}

    /// `@contextmenu` on a row (`TSE:4441`): the editor opens `columnContextMenuItems` at the pointer.
    fn row_context_menu(
        &mut self,
        row: usize,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<FormGrid<Self>>,
    ) {
        let Some(id) = self.rows.get(row).map(|snapshot| snapshot.draft.id.clone()) else { return };
        let editor = self.editor.clone();
        // Outside this update: the menu belongs to the editor.
        window.defer(cx, move |window, cx| {
            let _ = editor.update(cx, |this, cx| this.column_context_menu(&id, at, window, cx));
        });
    }
}

// ---------------------------------------------------------------------------------------------
// Editor-side state
// ---------------------------------------------------------------------------------------------

/// Which input of a column a subscription belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum InputField {
    Length,
    DefaultValue,
    Comment,
    Seed,
    Increment,
    Srid,
    Enum(usize),
}

/// The Columns grid entity and its UI state.
#[derive(Default)]
pub struct ColumnsGridState {
    pub(super) grid: Option<Entity<FormGrid<ColumnsDelegate>>>,
    grid_sub: Option<Subscription>,
    pub(super) widgets: WidgetMap,
    /// Each column's input subscriptions, dropped with the column.
    subs: HashMap<String, Vec<Subscription>>,
    pub(super) anchors: Anchors,
    pub(super) popover: Option<OpenPopover>,
    pub(super) counter_input: Option<Entity<InputState>>,
    counter_sub: Option<Subscription>,
    /// The last text the draft gave each input (`:model-value`): an input is written only when this
    /// derived text changes, as Vue patches a prop only when it changes (B1).
    synced: HashMap<(String, InputField), String>,
    synced_comment_area: HashMap<String, String>,
    synced_counter: Option<String>,
    /// The enum popover's "Add value" button: its first tabbable, focused on open.
    pub(super) enum_add_focus: Option<FocusHandle>,
    /// [`StructureEditor::close_cell_popover_by_press`].
    closed_by_trigger_press: Option<OpenPopover>,
    /// `dynamicDataTypeOptions` (`TSE:880`) and the loads that fill it and the charset metadata.
    dynamic_type_options: Vec<String>,
    type_seq: Rc<Sequencer>,
    types_requested: bool,
    pub(super) charset_meta: Option<Rc<CharsetMetadata>>,
    charset_loading: bool,
    requested: bool,
    /// A scroll position to apply once the grid exists.
    pending_viewport: Option<StructureViewport>,
    /// The signature of the specs the delegate holds (density, fields, widths).
    specs_key: Option<(StructureDensity, Vec<(ColumnField, usize)>, u32, bool)>,
}

impl ColumnsGridState {
    pub fn grid(&self) -> Option<&Entity<FormGrid<ColumnsDelegate>>> {
        self.grid.as_ref()
    }

    pub fn dynamic_type_options(&self) -> &[String] {
        &self.dynamic_type_options
    }
}

/// Whether the control that reports `edit` is disabled on `column` (`TSE:3276-3330`). The controls Vue
/// never disables (the enum value inputs, the MySQL AUTO_INCREMENT and ON UPDATE boxes, the PG
/// identity select and its inputs) are never gated.
fn edit_disabled(edit: &CellEdit, column: &ColumnDraft, all: &[ColumnDraft], ctx: &EditorContext) -> bool {
    let gates = column_gates(column, all, ctx, ctx.create_mode());
    match edit {
        CellEdit::Name(_) => gates.name,
        CellEdit::DataType(_) | CellEdit::GeometryType(_) | CellEdit::GeometrySrid(_) => gates.type_,
        CellEdit::Nullable(_) => gates.nullable,
        CellEdit::PrimaryKey(_) => gates.primary_key,
        CellEdit::CharacterSet(_) | CellEdit::Collation(_) => gates.charset,
        CellEdit::Length(_) => gates.length,
        CellEdit::LengthUnit(_) => gates.length_unit,
        CellEdit::DefaultValue(_) => gates.default_value,
        CellEdit::Comment(_) => gates.comment,
        CellEdit::SqlServerIdentity(_) => !can_edit_sql_server_identity(column),
        CellEdit::IdentitySeed(_) | CellEdit::IdentityIncrement(_) => {
            ctx.caps.dialect == "sqlserver" && !can_edit_sql_server_identity(column)
        }
        CellEdit::Manticore(..) => is_manticore_column_property_disabled(column, ctx),
        CellEdit::EnumValue(..)
        | CellEdit::EnumAdd
        | CellEdit::EnumRemove(_)
        | CellEdit::AutoIncrement(_)
        | CellEdit::OnUpdateCurrentTimestamp(_)
        | CellEdit::IdentityGeneration(_) => false,
    }
}

/// `colLabels` over the density's widths (`TSE:1050-1057`) as grid columns.
fn column_specs(info: &GridInfo, m: &StructureDensityMetrics) -> Vec<ColumnSpec> {
    info.fields
        .iter()
        .map(|(field, width_index)| {
            let label = field.label_key();
            let width = m.columns[*width_index];
            let min = if *field == ColumnField::Length && info.supports_length_units {
                m.min_length_column_width
            } else {
                m.min_column_width
            };
            let select = CellKind::Select { searchable: true, allow_custom: true, mono: true };
            match field {
                ColumnField::Actions => {
                    ColumnSpec::new("actions", label, info.actions_width, info.actions_width, CellKind::Custom).fixed()
                }
                ColumnField::Name => {
                    ColumnSpec::new("name", label, width, min, CellKind::Text { mono: false }).slot(*width_index)
                }
                ColumnField::Type => ColumnSpec::new("type", label, width, min, select).slot(*width_index),
                ColumnField::Length => {
                    ColumnSpec::new("length", label, width, min, CellKind::Custom).slot(*width_index)
                }
                ColumnField::Nullable => {
                    ColumnSpec::new("nullable", label, width, min, CellKind::Checkbox).slot(*width_index)
                }
                ColumnField::PrimaryKey => {
                    ColumnSpec::new("primaryKey", label, width, min, CellKind::Checkbox).centered().slot(*width_index)
                }
                ColumnField::DefaultValue => {
                    ColumnSpec::new("defaultValue", label, width, min, CellKind::Custom).slot(*width_index)
                }
                ColumnField::Comment => {
                    ColumnSpec::new("comment", label, width, min, CellKind::Custom).slot(*width_index)
                }
                ColumnField::CharacterSet => {
                    ColumnSpec::new("characterSet", label, width, min, select).slot(*width_index)
                }
                ColumnField::Collation => ColumnSpec::new("collation", label, width, min, select).slot(*width_index),
                ColumnField::ExtendedProperties => {
                    ColumnSpec::new("extendedProperties", label, width, min, CellKind::Custom).slot(*width_index)
                }
            }
        })
        .collect()
}

impl StructureEditor {
    // ------------------------------------------------------------------ test seams

    /// The Columns grid, once the tab has drawn.
    pub fn columns_grid(&self) -> Option<Entity<FormGrid<ColumnsDelegate>>> {
        self.columns.grid.clone()
    }

    /// The open cell popover: the column id and the trigger's name.
    pub fn open_cell_popover_name(&self) -> Option<(String, &'static str)> {
        self.columns.popover.as_ref().map(|open| {
            let name = match open.anchor {
                Anchor::Comment => "comment",
                Anchor::Enum => "enum",
                Anchor::Counter => "counter",
                Anchor::Presets => "presets",
            };
            (open.row.clone(), name)
        })
    }

    /// A column's Custom cell input (`length`, `default`, `comment`, `seed`, `increment`, `srid`).
    pub fn cell_input(&self, id: &str, which: &str) -> Option<Entity<InputState>> {
        let widgets = self.columns.widgets.borrow();
        let row = widgets.get(id)?;
        match which {
            "length" => row.length.clone(),
            "default" => row.default_value.clone(),
            "comment" => row.comment.clone(),
            "seed" => row.seed.clone(),
            "increment" => row.increment.clone(),
            "srid" => row.srid.clone(),
            _ => None,
        }
    }

    /// The comment popover's textarea.
    pub fn comment_textarea(&self, id: &str) -> Option<Entity<TextareaState>> {
        self.columns.widgets.borrow().get(id)?.comment_area.clone()
    }

    #[doc(hidden)]
    pub fn close_cell_popover_for_test(&mut self, cx: &mut Context<Self>) {
        self.close_cell_popover(cx);
    }

    /// A cell's edit, as the grid or an input reports it (the view tests' entry).
    #[doc(hidden)]
    pub fn apply_cell_edit_for_test(&mut self, id: &str, edit: CellEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_cell_edit(id, edit, window, cx);
    }

    /// A column's Custom cell select (`geometry`, `unit`, `identity`, `presets`).
    pub fn cell_select(&self, id: &str, which: &str) -> Option<Entity<SearchableSelect>> {
        let widgets = self.columns.widgets.borrow();
        let row = widgets.get(id)?;
        match which {
            "geometry" => row.geometry.clone(),
            "unit" => row.unit.clone(),
            "identity" => row.identity.clone(),
            "presets" => row.presets.clone(),
            _ => None,
        }
    }

    /// The focus handle of a Custom cell's button or checkbox.
    pub fn cell_focus(&self, id: &str, control: CellControl) -> Option<FocusHandle> {
        self.columns.widgets.borrow().get(id)?.focus.get(&control).cloned()
    }

    /// `dynamicDataTypeOptions`: the server's type list as last loaded.
    pub fn dynamic_type_options(&self) -> Vec<String> {
        self.columns.dynamic_type_options.clone()
    }

    // ------------------------------------------------------------------ rendering

    /// The Columns pane (`TSE:4407-4857`).
    pub(super) fn render_columns_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_columns_metadata(window, cx);
        self.prefetch_local_column_order(window, cx);
        self.sync_column_widgets(window, cx);
        self.sync_columns_grid(window, cx);
        // A tab switch or an op changed the selection (Task 4).
        self.push_column_selection(cx);
        let theme = DbxTheme::get(cx);
        let grid = self.columns.grid.clone();
        let popover = self.render_cell_popover(&theme, window, cx);
        let menu = self.column_ops.menu.clone();
        v_flex()
            .id("structure-pane-columns")
            .debug_selector(|| "structure-pane-columns".into())
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            // A wheel scroll is recorded once it is handled (`onStructureContentScroll`, `TSE:1368`).
            .on_scroll(cx.listener(|_, _, window, cx| {
                cx.defer_in(window, |this, _, cx| {
                    this.capture_tab_scroll(TableInfoTab::Columns, cx);
                    this.sync_draft_to_parent(cx);
                });
            }))
            .children(grid)
            .children(popover)
            .children(menu)
            .into_any_element()
    }

    /// The Columns buttons of the tool group (`TSE:4335-4378`): Tasks 4 and 5.
    pub(super) fn render_columns_tools(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // The search box and Add Column first (Task 4, `TSE:4335-4362`); Copy Fields, the preset
        // fields and the gear follow (`TSE:4363-4378`, Task 5's `render_copy_and_preset_tools`).
        let mut tools = self.render_column_search_tools(theme, window, cx);
        tools.extend(self.render_copy_and_preset_tools(theme, cx));
        tools
    }

    /// The grid's scroll offset in design px (`FormGrid::scroll_offset`).
    pub(super) fn columns_viewport(&self, cx: &App) -> Option<StructureViewport> {
        let grid = self.columns.grid.as_ref()?;
        let offset = grid.read(cx).scroll_offset();
        let scale = rem_scale(cx);
        let design = |value: f32| f64::from((value / scale).round().max(0.));
        Some(StructureViewport { scroll_top: design(-f32::from(offset.y)), scroll_left: design(-f32::from(offset.x)) })
    }

    /// `restoreStructureScrollPosition` for the grid (`FormGrid::set_scroll_offset`).
    pub(super) fn set_columns_viewport(&mut self, viewport: StructureViewport, cx: &mut Context<Self>) {
        let Some(grid) = self.columns.grid.clone() else {
            self.columns.pending_viewport = Some(viewport);
            return;
        };
        let scale = rem_scale(cx);
        let (left, top) = (viewport.scroll_left.max(0.) as f32 * scale, viewport.scroll_top.max(0.) as f32 * scale);
        grid.update(cx, |grid, cx| grid.set_scroll_offset(point(px(-left), px(-top)), cx));
    }

    /// The density changed: the grid takes the new metrics, columns and the widths stored for it.
    pub(super) fn columns_density_changed(&mut self, cx: &mut Context<Self>) {
        let Some(grid) = self.columns.grid.clone() else { return };
        let density = self.density();
        let metrics = FormGridMetrics::from(structure_density_metrics(density));
        self.columns.specs_key = None;
        let (info, _) = self.columns_info(cx);
        let specs = column_specs(&info, structure_density_metrics(density));
        grid.update(cx, |grid, cx| {
            grid.delegate_mut().columns = specs;
            grid.delegate_mut().metrics = metrics;
            grid.delegate_mut().info = info;
            grid.set_metrics(metrics, Some(structure_column_persistence(density)), cx);
        });
    }

    // ------------------------------------------------------------------ the snapshot

    /// The non-row state and the rows, from the editor state (`TSE:1035-1080`, `:3276-3330`).
    fn columns_info(&self, cx: &App) -> (GridInfo, Vec<RowSnapshot>) {
        let ctx = &self.ctx;
        let db = ctx.db();
        let create_mode = ctx.create_mode();
        let columns = &self.state.draft.columns;
        let m = self.density_metrics();
        let drag_controls = can_show_column_drag_controls(ctx);
        let dynamic = &self.columns.dynamic_type_options;
        let type_options: Vec<String> = merge_data_type_options(dynamic, data_type_options(db));
        let meta = self.columns.charset_meta.clone();
        let charsets: Vec<String> = match &meta {
            Some(meta) => meta.charsets.clone(),
            None => CREATE_DATABASE_CHARSET_OPTIONS.iter().map(|charset| charset.to_string()).collect(),
        };
        let can_edit_counter = can_edit_mysql_auto_increment_counter(&ctx.config, create_mode, columns);
        let counter_state = self.counter_state();
        let query = self.state.column_search.trim().to_lowercase();
        let hit = |value: &str| !query.is_empty() && value.to_lowercase().contains(&query);
        let highlighted = self.column_ops.highlighted.as_deref();
        let menu_row = self.column_ops.menu_row.as_deref();
        let rows: Vec<RowSnapshot> = columns
            .iter()
            .enumerate()
            .map(|(index, draft)| RowSnapshot {
                gates: column_gates(draft, columns, ctx, create_mode),
                can_drag: can_drag_column(columns, index, drag_controls, self.state.loading, self.state.saving),
                hit_name: hit(&draft.name),
                hit_comment: hit(&draft.comment),
                counter_column: can_edit_counter && !draft.marked_for_drop && draft.extra.auto_increment == Some(true),
                current: highlighted == Some(draft.id.as_str())
                    || (menu_row == Some(draft.id.as_str()) && !draft.marked_for_drop),
                draft: draft.clone(),
            })
            .collect();
        let info = GridInfo {
            db,
            dialect: ctx.caps.dialect,
            driver_profile: ctx.target.driver_profile.clone(),
            create_mode,
            saving: self.state.saving,
            loading: self.state.loading,
            drag_controls,
            local_order_changed: uses_local_column_order(ctx) && has_local_table_column_order_change(columns),
            can_add_column: can_add_table_structure_column(db, create_mode),
            ordinal_width: column_ordinal_indicator_width(m, columns.len()),
            actions_width: column_actions_width(m, columns.len(), drag_controls),
            fields: visible_column_fields(ctx),
            density: self.density(),
            supports_length_units: supports_character_length_units(db),
            type_options: Rc::from(type_options),
            charsets: Rc::from(charsets),
            charset_meta: meta,
            presets: default_value_presets(ctx.caps.dialect),
            counter: CounterInfo {
                value: self.state.draft.mysql_auto_increment_value.clone().unwrap_or_default(),
                loading: counter_state.loading,
                error: counter_state.error.clone(),
            },
            texts: GridTexts {
                yes: t(cx, "structureEditor.yes"),
                no: t(cx, "structureEditor.no"),
                type_placeholder: t(cx, "structureEditor.typePlaceholder"),
                no_match: t(cx, "structureEditor.noMatchingType"),
                charset_placeholder: t(cx, "structureEditor.charsetPlaceholder"),
                collation_placeholder: t(cx, "structureEditor.collationPlaceholder"),
            },
        };
        (info, rows)
    }

    /// Builds the grid on first use and pushes the current snapshot into it when it changed.
    pub(super) fn sync_columns_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (info, rows) = self.columns_info(cx);
        let density = self.density();
        let m = structure_density_metrics(density);
        let metrics = FormGridMetrics::from(m);
        let specs_key = (density, info.fields.clone(), info.actions_width.to_bits(), info.supports_length_units);
        let editor = cx.weak_entity();
        let grid = match self.columns.grid.clone() {
            Some(grid) => grid,
            None => {
                let delegate = ColumnsDelegate {
                    columns: column_specs(&info, m),
                    rows: rows.clone(),
                    info: info.clone(),
                    ctx: Rc::new(self.ctx.clone()),
                    metrics,
                    editor,
                    widgets: self.columns.widgets.clone(),
                    anchors: self.columns.anchors.clone(),
                };
                let persistence = structure_column_persistence(density);
                let grid = cx.new(|cx| FormGrid::new(delegate, metrics, Some(persistence), window, cx));
                self.columns.grid_sub =
                    Some(cx.subscribe_in(&grid, window, |this: &mut Self, _, event: &FormGridEvent, window, cx| {
                        this.on_columns_grid_event(event, window, cx)
                    }));
                self.columns.specs_key = Some(specs_key.clone());
                self.columns.grid = Some(grid.clone());
                if let Some(viewport) = self.columns.pending_viewport.take() {
                    self.set_columns_viewport(viewport, cx);
                }
                return;
            }
        };
        let (rows_same, info_same) = {
            let delegate = grid.read(cx).delegate();
            (delegate.rows == rows, delegate.info == info)
        };
        let specs_same = self.columns.specs_key.as_ref() == Some(&specs_key);
        if rows_same && info_same && specs_same {
            return;
        }
        self.columns.specs_key = Some(specs_key);
        grid.update(cx, |grid, cx| {
            let delegate = grid.delegate_mut();
            if !specs_same {
                delegate.columns = column_specs(&info, m);
            }
            delegate.rows = rows;
            delegate.info = info;
            delegate.metrics = metrics;
            grid.refresh(cx);
        });
    }

    // ------------------------------------------------------------------ grid events

    /// The grid's events: the plain cells' edits, the row selection and the row drop.
    fn on_columns_grid_event(&mut self, event: &FormGridEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FormGridEvent::SelectionChanged => {
                let Some(grid) = self.columns.grid.clone() else { return };
                let RowSelection { selected, active, anchor } = grid.read(cx).selection().clone();
                self.state.column_selection.ids = selected;
                self.state.column_selection.active = active;
                self.state.column_selection.anchor = anchor;
                cx.notify();
            }
            FormGridEvent::CellCommitted { row_key, col, value } => {
                let Some(field) = self.columns_field(*col) else { return };
                let edit = match (field, value) {
                    (ColumnField::Name, CellValue::Text(text)) => CellEdit::Name(text.clone()),
                    (ColumnField::Type, CellValue::Choice(choice)) => CellEdit::DataType(choice.clone()),
                    (ColumnField::Nullable, CellValue::Bool(checked)) => CellEdit::Nullable(*checked),
                    (ColumnField::PrimaryKey, CellValue::Bool(checked)) => CellEdit::PrimaryKey(*checked),
                    (ColumnField::CharacterSet, CellValue::Choice(choice)) => CellEdit::CharacterSet(choice.clone()),
                    (ColumnField::Collation, CellValue::Choice(choice)) => CellEdit::Collation(choice.clone()),
                    _ => return,
                };
                self.apply_cell_edit(row_key, edit, window, cx);
            }
            // `v-model` updates the draft on every keystroke.
            FormGridEvent::TextChanged { row_key, col, text } => {
                if self.columns_field(*col) == Some(ColumnField::Name) {
                    self.apply_cell_edit(row_key, CellEdit::Name(text.clone()), window, cx);
                }
            }
            FormGridEvent::RowMoved { from, to } => self.move_column_to(*from, *to, window, cx),
            FormGridEvent::WidthsChanged(_) => {}
            // A drag of the grid's own scrollbar: recorded as the wheel is (`onStructureContentScroll`).
            FormGridEvent::Scrolled => {
                self.capture_tab_scroll(TableInfoTab::Columns, cx);
                self.sync_draft_to_parent(cx);
            }
        }
    }

    fn columns_field(&self, col: usize) -> Option<ColumnField> {
        visible_column_fields(&self.ctx).get(col).map(|(field, _)| *field)
    }

    // ------------------------------------------------------------------ edits

    /// A cell's edit on column `id`, with the side effects Vue's handlers have (`TSE:2836-2888`,
    /// `:4440-4850`). Nothing changes when the edit leaves the draft as it was.
    pub(super) fn apply_cell_edit(&mut self, id: &str, edit: CellEdit, window: &mut Window, cx: &mut Context<Self>) {
        let db = self.ctx.db();
        let opts = TypeUpdateOptions::of(&self.ctx);
        let dialect = self.ctx.caps.dialect;
        let meta = self.columns.charset_meta.clone();
        let counter_missing =
            self.state.draft.original_mysql_auto_increment_value.is_none() && !self.counter_state().loading;
        let Some(index) = self.state.draft.columns.iter().position(|column| column.id == id) else { return };
        // A disabled control never edits (B3: an edit that arrives after its row was dropped).
        let columns = &self.state.draft.columns;
        if edit_disabled(&edit, &columns[index], columns, &self.ctx) {
            return;
        }
        let column = &mut self.state.draft.columns[index];
        let before = column.clone();
        let mut load_counter = false;
        match edit {
            CellEdit::Name(text) => column.name = text,
            CellEdit::DataType(base) => update_column_data_type(column, db, &base, opts),
            CellEdit::Nullable(on) => column.is_nullable = on,
            CellEdit::PrimaryKey(on) => set_primary_key(column, on),
            CellEdit::CharacterSet(charset) => {
                // `onCharsetChange` (`TSE:1014`): a collation the new charset lacks is cleared.
                let keep = column.collation.as_deref().is_none_or(|collation| {
                    collation.is_empty()
                        || collation_options_for_charset(meta.as_deref(), &charset).iter().any(|c| c == collation)
                });
                column.character_set = Some(charset);
                if !keep {
                    column.collation = Some(String::new());
                }
            }
            CellEdit::Collation(collation) => column.collation = Some(collation),
            CellEdit::Length(text) => update_column_length(column, db, &text),
            CellEdit::LengthUnit(unit) => update_column_length_unit(column, db, unit),
            CellEdit::DefaultValue(text) => column.default_value = text,
            CellEdit::Comment(text) => column.comment = text,
            CellEdit::GeometryType(geometry) => {
                let srid = crate::structure::data_types::postgres_geometry_srid_value(&column.data_type);
                update_postgres_geometry(column, db, &geometry, &srid);
            }
            CellEdit::GeometrySrid(srid) => {
                let geometry = crate::structure::data_types::postgres_geometry_type_value(&column.data_type);
                update_postgres_geometry(column, db, &geometry, &srid);
            }
            CellEdit::EnumValue(index, value) => update_mysql_enum_value(column, index, &value),
            CellEdit::EnumAdd => add_mysql_enum_value(column),
            CellEdit::EnumRemove(index) => remove_mysql_enum_value(column, index),
            CellEdit::AutoIncrement(on) => {
                column.extra.auto_increment = Some(on);
                // `setMysqlAutoIncrement` (`TSE:1150`): checking it loads the counter when unknown.
                load_counter = on && counter_missing;
            }
            CellEdit::OnUpdateCurrentTimestamp(on) => column.extra.on_update_current_timestamp = Some(on),
            CellEdit::SqlServerIdentity(on) => set_sql_server_identity(column, on),
            CellEdit::IdentitySeed(text) => {
                if dialect == "sqlserver" {
                    set_identity_seed(column, &text);
                } else if let Some(identity) = column.extra.identity.as_mut() {
                    identity.seed = parse_identity_number(&text);
                }
            }
            CellEdit::IdentityIncrement(text) => {
                if dialect == "sqlserver" {
                    set_identity_increment(column, &text);
                } else if let Some(identity) = column.extra.identity.as_mut() {
                    identity.increment = parse_identity_number(&text);
                }
            }
            // `{ ...column.extra.identity, generation }` keeps the seed and increment (`TSE:4778`).
            CellEdit::IdentityGeneration(Some(generation)) => {
                let mut identity = column.extra.identity.take().unwrap_or_else(ColumnIdentity::default);
                identity.generation = Some(generation);
                column.extra.identity = Some(identity);
            }
            CellEdit::IdentityGeneration(None) => column.extra.identity = None,
            CellEdit::Manticore(property, on) => match property {
                "manticoreIndexed" => column.extra.manticore_indexed = Some(on),
                "manticoreStored" => column.extra.manticore_stored = Some(on),
                "manticoreAttribute" => column.extra.manticore_attribute = Some(on),
                _ => column.extra.manticore_secondary_index = Some(on),
            },
        }
        if *column == before {
            return;
        }
        self.draft_changed(window, cx);
        if load_counter {
            self.load_auto_increment(true, window, cx).detach();
        }
    }

    // ------------------------------------------------------------------ the Custom cells' inputs

    /// Creates, subscribes and brings in line the inputs the Custom cells draw (`v-model` of each
    /// `<Input>`): one set per column, kept while the column exists.
    fn sync_column_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.state.draft.columns.iter().map(|column| column.id.clone()).collect();
        // Columns that are gone drop their widgets and subscriptions.
        self.columns.widgets.borrow_mut().retain(|id, _| ids.contains(id));
        self.columns.subs.retain(|id, _| ids.contains(id));
        self.columns.synced.retain(|(id, _), _| ids.contains(id));
        self.columns.synced_comment_area.retain(|id, _| ids.contains(id));
        let controls = crate::structure::data_types::column_editor_controls(self.ctx.db());
        let dialect = self.ctx.caps.dialect;
        let db = self.ctx.db();
        for index in 0..ids.len() {
            let draft = self.state.draft.columns[index].clone();
            let id = draft.id.clone();
            let wants_geometry = crate::structure::data_types::is_postgres_geometry_data_type(db, &draft.data_type);
            let wants_identity = match dialect {
                "postgres" => draft.extra.identity.as_ref().is_some_and(|identity| identity.generation.is_some()),
                "sqlserver" => super::column_rules::is_sql_server_identity_checked(&draft),
                _ => false,
            };
            self.ensure_cell_focus(&id, &draft, cx);
            if controls.length {
                let text = data_type_length_input_value(db, &draft.data_type);
                self.ensure_input(&id, InputField::Length, &text, "", window, cx);
                let units = length_unit_options(&draft, &self.ctx);
                if !units.is_empty() && !is_mysql_enum_data_type(db, &draft.data_type) && !wants_geometry {
                    self.ensure_unit_select(&id, &draft, window, cx);
                }
            }
            if controls.default_value {
                self.ensure_input(&id, InputField::DefaultValue, &draft.default_value, "", window, cx);
            }
            if controls.comment {
                self.ensure_input(&id, InputField::Comment, &draft.comment, "", window, cx);
            }
            if dialect == "postgres" && self.ctx.show_extended_properties {
                self.ensure_identity_select(&id, &draft, window, cx);
            }
            if wants_geometry {
                let srid = crate::structure::data_types::postgres_geometry_srid_value(&draft.data_type);
                let placeholder = t(cx, "structureEditor.sridPlaceholder").to_string();
                self.ensure_input(&id, InputField::Srid, &srid, &placeholder, window, cx);
                self.ensure_geometry_select(&id, &draft, window, cx);
            }
            if wants_identity {
                let identity = draft.extra.identity.as_ref();
                let default = if dialect == "sqlserver" { "1" } else { "" };
                let seed = identity.and_then(|i| i.seed.as_ref()).map_or(default.to_string(), |n| n.to_string());
                let increment =
                    identity.and_then(|i| i.increment.as_ref()).map_or(default.to_string(), |n| n.to_string());
                let (seed_placeholder, increment_placeholder) = (
                    t(cx, "structureEditor.identitySeed").to_string(),
                    t(cx, "structureEditor.identityIncrement").to_string(),
                );
                self.ensure_input(&id, InputField::Seed, &seed, &seed_placeholder, window, cx);
                self.ensure_input(&id, InputField::Increment, &increment, &increment_placeholder, window, cx);
            }
        }
        self.sync_popover_widgets(window, cx);
    }

    /// The input of `field` on column `id`, created with a subscription on first use. Afterwards its
    /// text is written only when the text derived from the draft changed since it was last written,
    /// and then only when the input does not already show it: Vue's `:model-value` patches the DOM
    /// when the prop changes, so a keystroke that maps to the same draft value (a lone `-`, a cleared
    /// seed whose default is `1`) stays in the input (B1). `set_value` is silent, so this cannot loop.
    fn ensure_input(
        &mut self,
        id: &str,
        field: InputField,
        text: &str,
        placeholder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let existing = {
            let widgets = self.columns.widgets.borrow();
            widgets.get(id).and_then(|row| Self::slot(row, field).cloned())
        };
        let input = match existing {
            Some(input) => input,
            None => {
                let placeholder = placeholder.to_string();
                let input = cx.new(|cx| {
                    let state = InputState::new(window, cx);
                    if placeholder.is_empty() {
                        state
                    } else {
                        state.placeholder(placeholder)
                    }
                });
                let row_id = id.to_string();
                let sub =
                    cx.subscribe_in(&input, window, move |this: &mut Self, input, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::Change) {
                            let text = input.read(cx).value().to_string();
                            this.on_cell_input(&row_id, field, text, window, cx);
                        }
                    });
                self.columns.subs.entry(id.to_string()).or_default().push(sub);
                self.columns.widgets.borrow_mut().entry(id.to_string()).or_default().set_slot(field, input.clone());
                // The first text is the draft's own.
                input.update(cx, |state, cx| state.set_value(text.to_string(), window, cx));
                self.columns.synced.insert((id.to_string(), field), text.to_string());
                return input;
            }
        };
        let key = (id.to_string(), field);
        if self.columns.synced.get(&key).map(String::as_str) != Some(text) {
            self.columns.synced.insert(key, text.to_string());
            if input.read(cx).value().as_ref() != text {
                input.update(cx, |state, cx| state.set_value(text.to_string(), window, cx));
            }
        }
        input
    }

    /// The focus handles of the buttons and checkboxes column `id` draws (its Tab stops).
    fn ensure_cell_focus(&mut self, id: &str, draft: &ColumnDraft, cx: &mut Context<Self>) {
        let mut wanted = vec![
            CellControl::Grip,
            CellControl::Copy,
            CellControl::Drop,
            CellControl::Enum,
            CellControl::Presets,
            CellControl::Comment,
        ];
        let db = self.ctx.db();
        if db == Some(DatabaseType::ManticoreSearch) {
            wanted.extend(manticore_properties(db, &draft.data_type).iter().map(|(_, control)| *control));
        } else {
            match self.ctx.caps.dialect {
                "mysql" => wanted.extend([CellControl::AutoIncrement, CellControl::Counter, CellControl::OnUpdate]),
                "sqlserver" => wanted.push(CellControl::IdentityCheck),
                _ => {}
            }
        }
        let mut widgets = self.columns.widgets.borrow_mut();
        let row = widgets.entry(id.to_string()).or_default();
        for control in wanted {
            row.focus.entry(control).or_insert_with(|| cx.focus_handle());
        }
    }

    /// A reka `Select` of a Custom cell (no search box, keyboard and typeahead), created once with its
    /// subscription; the owner keeps its value, options and disabled state in step.
    fn new_choice_select(
        &mut self,
        id: &str,
        name: &str,
        labels: Rc<dyn Fn(&str) -> String>,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_choose: impl Fn(&mut Self, &str, String, &mut Window, &mut Context<Self>) + 'static,
    ) -> Entity<SearchableSelect> {
        let [empty, loading] = [t(cx, "common.noResults"), t(cx, "common.loading")];
        let placeholder = t(cx, "structureEditor.unitPlaceholder");
        let select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                format!("column-{name}-{id}"),
                placeholder,
                SharedString::default(),
                empty,
                loading,
                window,
                cx,
            );
            // reka's `Select` / `DropdownMenu` are modal: an outside press only closes the list.
            select.set_searchable(false);
            select.set_display_name(labels, cx);
            select
        });
        let row_id = id.to_string();
        let sub =
            cx.subscribe_in(&select, window, move |this: &mut Self, _, event: &SearchableSelectEvent, window, cx| {
                if let SearchableSelectEvent::Selected(value) = event {
                    on_choose(this, &row_id, value.clone(), window, cx);
                }
            });
        self.columns.subs.entry(id.to_string()).or_default().push(sub);
        select
    }

    /// The BYTE / CHAR unit `Select` (`TSE:4566-4579`): `w-16`, mono, `__default` is "Default".
    fn ensure_unit_select(&mut self, id: &str, draft: &ColumnDraft, window: &mut Window, cx: &mut Context<Self>) {
        let db = self.ctx.db();
        let value = data_type_length_unit_value(db, &draft.data_type)
            .map_or("__default".to_string(), |unit| unit.as_str().to_string());
        let mut options = vec!["__default".to_string()];
        options.extend(length_unit_options(draft, &self.ctx).iter().map(|unit| unit.as_str().to_string()));
        let disabled = super::column_rules::is_length_unit_disabled(draft, &self.ctx);
        let existing = self.columns.widgets.borrow().get(id).and_then(|row| row.unit.clone());
        let select = match existing {
            Some(select) => select,
            None => {
                let default_label = t(cx, "structureEditor.defaultAction").to_string();
                let labels: Rc<dyn Fn(&str) -> String> =
                    Rc::new(
                        move |option| {
                            if option == "__default" {
                                default_label.clone()
                            } else {
                                option.to_string()
                            }
                        },
                    );
                let select = self.new_choice_select(id, "unit", labels, window, cx, |this, row, value, window, cx| {
                    let unit = match value.as_str() {
                        "BYTE" => Some(LengthUnit::Byte),
                        "CHAR" => Some(LengthUnit::Char),
                        _ => None,
                    };
                    this.apply_cell_edit(row, CellEdit::LengthUnit(unit), window, cx);
                });
                self.columns.widgets.borrow_mut().entry(id.to_string()).or_default().unit = Some(select.clone());
                select
            }
        };
        let style = self.select_trigger_style(64., true);
        select.update(cx, |select, cx| {
            select.set_outline(true);
            select.set_trigger_style(Some(style));
            let focus = select.trigger_focus_handle().clone();
            select.set_return_focus(Some(focus));
            select.set_options(options, cx);
            select.set_value(value, cx);
            select.set_disabled(disabled, cx);
        });
    }

    /// The PostgreSQL identity `Select` (`TSE:4760-4783`): `w-28`, "no" / BY DEFAULT / ALWAYS.
    fn ensure_identity_select(&mut self, id: &str, draft: &ColumnDraft, window: &mut Window, cx: &mut Context<Self>) {
        let value = draft.extra.identity.as_ref().and_then(|identity| identity.generation.clone());
        let value = value.unwrap_or_else(|| "none".to_string());
        let existing = self.columns.widgets.borrow().get(id).and_then(|row| row.identity.clone());
        let select = match existing {
            Some(select) => select,
            None => {
                let no = t(cx, "structureEditor.no").to_string();
                let labels: Rc<dyn Fn(&str) -> String> =
                    Rc::new(move |option| if option == "none" { no.clone() } else { option.to_string() });
                let select =
                    self.new_choice_select(id, "identity", labels, window, cx, |this, row, value, window, cx| {
                        let generation = (value != "none").then_some(value);
                        this.apply_cell_edit(row, CellEdit::IdentityGeneration(generation), window, cx);
                    });
                self.columns.widgets.borrow_mut().entry(id.to_string()).or_default().identity = Some(select.clone());
                select
            }
        };
        let style = self.select_trigger_style(112., false);
        select.update(cx, |select, cx| {
            select.set_outline(true);
            select.set_trigger_style(Some(style));
            let focus = select.trigger_focus_handle().clone();
            select.set_return_focus(Some(focus));
            select.set_options(["none", "BY DEFAULT", "ALWAYS"].map(String::from).to_vec(), cx);
            select.set_value(value, cx);
        });
    }

    /// The default-value presets `DropdownMenu` (`TSE:4608-4617`): opened from its button, the items
    /// in `<code>`, no check; choosing one writes the default value. Created once, on first use.
    fn ensure_presets_select(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let existing = self.columns.widgets.borrow().get(id).and_then(|row| row.presets.clone());
        if existing.is_some() {
            return;
        }
        let presets = default_value_presets(self.ctx.caps.dialect);
        let labels_of: HashMap<String, String> =
            presets.iter().map(|preset| (preset.value.to_string(), preset.label.to_string())).collect();
        let labels: Rc<dyn Fn(&str) -> String> =
            Rc::new(move |option| labels_of.get(option).cloned().unwrap_or_else(|| option.to_string()));
        let select = self.new_choice_select(id, "presets", labels, window, cx, |this, row, value, window, cx| {
            this.apply_cell_edit(row, CellEdit::DefaultValue(value), window, cx);
        });
        let button = self.cell_focus(id, CellControl::Presets);
        select.update(cx, |select, cx| {
            // Drawn from the button's bounds, as an owner-drawn trigger.
            select.set_anchor(Some(Bounds::default()));
            select.set_show_check(false);
            select.set_face(Rc::new(|_| Some(SharedString::from(crate::widgets::form_grid::MONO_FAMILY))));
            select.set_return_focus(button);
            select.set_options(presets.iter().map(|preset| preset.value.to_string()).collect(), cx);
        });
        self.columns.widgets.borrow_mut().entry(id.to_string()).or_default().presets = Some(select);
    }

    /// The presets button: opens (or closes) its menu under the button. The menu is created on its
    /// first opening (a select per row would cost an input per row).
    pub(super) fn toggle_presets(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_presets_select(id, window, cx);
        let Some(select) = self.cell_select(id, "presets") else { return };
        if select.read(cx).is_open() {
            select.update(cx, |select, cx| select.close(cx));
            return;
        }
        self.close_cell_popover(cx);
        let anchor = self.columns.anchors.borrow().get(&(id.to_string(), Anchor::Presets)).copied();
        select.update(cx, |select, cx| {
            select.set_anchor(Some(anchor.unwrap_or_default()));
            select.open(window, cx);
        });
    }

    /// `structure-grid-control h-[control-height] w-<width> rounded-[6px] px-[control-px]`.
    fn select_trigger_style(&self, width: f32, mono: bool) -> TriggerStyle {
        let m = self.density_metrics();
        TriggerStyle {
            height: m.control_height,
            width,
            padding_x: m.control_padding_x,
            text_size: m.font_size,
            radius: 6.,
            mono,
        }
    }

    fn slot(row: &RowWidgets, field: InputField) -> Option<&Entity<InputState>> {
        match field {
            InputField::Length => row.length.as_ref(),
            InputField::DefaultValue => row.default_value.as_ref(),
            InputField::Comment => row.comment.as_ref(),
            InputField::Seed => row.seed.as_ref(),
            InputField::Increment => row.increment.as_ref(),
            InputField::Srid => row.srid.as_ref(),
            InputField::Enum(index) => row.enum_inputs.get(index),
        }
    }

    /// An input's new text, as the edit it stands for.
    fn on_cell_input(
        &mut self,
        id: &str,
        field: InputField,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let edit = match field {
            InputField::Length => CellEdit::Length(text),
            InputField::DefaultValue => CellEdit::DefaultValue(text),
            InputField::Comment => CellEdit::Comment(text),
            InputField::Seed => CellEdit::IdentitySeed(text),
            InputField::Increment => CellEdit::IdentityIncrement(text),
            InputField::Srid => CellEdit::GeometrySrid(text),
            InputField::Enum(index) => CellEdit::EnumValue(index, text),
        };
        self.apply_cell_edit(id, edit, window, cx);
    }

    /// The PostgreSQL geometry type select (`TSE:4541-4552`).
    fn ensure_geometry_select(&mut self, id: &str, draft: &ColumnDraft, window: &mut Window, cx: &mut Context<Self>) {
        let value = crate::structure::data_types::postgres_geometry_type_value(&draft.data_type);
        let disabled = super::column_rules::is_type_disabled(draft, &self.ctx);
        let existing = self.columns.widgets.borrow().get(id).and_then(|row| row.geometry.clone());
        let select = match existing {
            Some(select) => select,
            None => {
                let [placeholder, search, empty] = [
                    t(cx, "structureEditor.geometryTypePlaceholder"),
                    t(cx, "structureEditor.geometryTypePlaceholder"),
                    t(cx, "structureEditor.noMatchingType"),
                ];
                let loading = t(cx, "common.loading");
                let select = cx.new(|cx| {
                    SearchableSelect::new(
                        format!("column-geometry-{id}"),
                        placeholder,
                        search,
                        empty,
                        loading,
                        window,
                        cx,
                    )
                });
                let m = self.density_metrics();
                select.update(cx, |select, cx| {
                    select.set_options(POSTGRES_GEOMETRY_TYPES.iter().map(|option| option.to_string()).collect(), cx);
                    select.set_outline(true);
                    select.set_clear_selected_option(true);
                    select.set_allow_custom(
                        Rc::new(|value| value.trim().to_string()),
                        Rc::new(|value| value.to_string()),
                    );
                    select.set_trigger_style(Some(TriggerStyle {
                        height: m.control_height,
                        width: 0.,
                        padding_x: m.control_padding_x,
                        text_size: m.font_size,
                        radius: 6.,
                        mono: true,
                    }));
                });
                let row_id = id.to_string();
                let sub = cx.subscribe_in(
                    &select,
                    window,
                    move |this: &mut Self, _, event: &SearchableSelectEvent, window, cx| {
                        if let SearchableSelectEvent::Selected(value) = event {
                            this.apply_cell_edit(&row_id, CellEdit::GeometryType(value.clone()), window, cx);
                        }
                    },
                );
                self.columns.subs.entry(id.to_string()).or_default().push(sub);
                self.columns.widgets.borrow_mut().entry(id.to_string()).or_default().geometry = Some(select.clone());
                select
            }
        };
        select.update(cx, |select, cx| {
            if select.value() != value {
                select.set_value(value, cx);
            }
            select.set_disabled(disabled, cx);
        });
    }

    // ------------------------------------------------------------------ popovers

    /// Opens the popover of `anchor` on column `id` (its trigger reported its bounds while painting),
    /// or closes it when it is the open one. reka's `PopoverContent` focuses its first tabbable on
    /// open (B8): the comment's textarea, the enum popover's "Add value" button, the counter input.
    pub(super) fn open_cell_popover(&mut self, id: &str, anchor: Anchor, window: &mut Window, cx: &mut Context<Self>) {
        let open = OpenPopover { row: id.to_string(), anchor };
        // The press on the open popover's own trigger already closed it (capture phase): its click
        // must not open it again.
        if self.columns.closed_by_trigger_press.take().as_ref() == Some(&open) {
            return;
        }
        if self.columns.popover.as_ref() == Some(&open) {
            self.dismiss_cell_popover(window, cx);
            return;
        }
        self.columns.popover = Some(open);
        // The content's widgets now, so the focus has a target before the first draw.
        self.sync_popover_widgets(window, cx);
        if let Some(target) = self.popover_first_tabbable(id, anchor, cx) {
            window.focus(&target, cx);
        }
        cx.notify();
    }

    /// The first tabbable of the open popover's content, when enabled.
    fn popover_first_tabbable(&self, id: &str, anchor: Anchor, cx: &App) -> Option<FocusHandle> {
        let draft = self.state.draft.columns.iter().find(|column| column.id == id)?;
        match anchor {
            Anchor::Comment => {
                let disabled = draft.marked_for_drop || !self.ctx.caps.caps.comment;
                let area = self.columns.widgets.borrow().get(id)?.comment_area.clone()?;
                (!disabled).then(|| area.read(cx).focus_handle(cx))
            }
            Anchor::Enum => self.columns.enum_add_focus.clone(),
            Anchor::Counter => {
                let counter = self.counter_state();
                let disabled = super::column_rules::counter_input_disabled(
                    counter.loading,
                    &counter.error,
                    self.state.draft.original_mysql_auto_increment_value.is_none(),
                    self.state.saving,
                );
                let input = self.columns.counter_input.clone()?;
                (!disabled).then(|| input.read(cx).focus_handle(cx))
            }
            Anchor::Presets => None,
        }
    }

    /// Closes the open popover (an outside press: the focus stays where the press put it).
    pub(super) fn close_cell_popover(&mut self, cx: &mut Context<Self>) {
        if self.columns.popover.take().is_some() {
            cx.notify();
        }
    }

    /// An outside press closed the popover; a press on its own trigger is remembered so the click
    /// that follows does not reopen it (reka's trigger toggles).
    pub(super) fn close_cell_popover_by_press(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.columns.popover.clone() else { return };
        let on_trigger = self
            .columns
            .anchors
            .borrow()
            .get(&(open.row.clone(), open.anchor))
            .is_some_and(|bounds| bounds.contains(&window.mouse_position()));
        self.columns.closed_by_trigger_press = on_trigger.then_some(open);
        self.close_cell_popover(cx);
    }

    /// Escape or a second press on the trigger: the popover closes and its trigger takes the focus
    /// back (`onCloseAutoFocus`).
    pub(super) fn dismiss_cell_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.columns.popover.take() else { return };
        let control = match open.anchor {
            Anchor::Comment => CellControl::Comment,
            Anchor::Enum => CellControl::Enum,
            Anchor::Counter => CellControl::Counter,
            Anchor::Presets => CellControl::Presets,
        };
        if let Some(trigger) = self.cell_focus(&open.row, control) {
            window.focus(&trigger, cx);
        }
        cx.notify();
    }

    /// The inputs only an open popover needs: the comment's textarea, the enum values, the counter.
    fn sync_popover_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.columns.popover.clone() else { return };
        let Some(draft) = self.state.draft.columns.iter().find(|column| column.id == open.row).cloned() else {
            self.columns.popover = None;
            return;
        };
        match open.anchor {
            Anchor::Comment => {
                let existing = self.columns.widgets.borrow().get(&open.row).and_then(|row| row.comment_area.clone());
                let area = match existing {
                    Some(area) => area,
                    None => {
                        let placeholder = t(cx, "structureEditor.commentPlaceholder");
                        let area =
                            cx.new(|cx| TextareaState::new(window, cx).auto_grow(6, 12).placeholder(placeholder));
                        let row_id = open.row.clone();
                        let sub = cx.subscribe_in(
                            &area,
                            window,
                            move |this: &mut Self, area, event: &InputEvent, window, cx| {
                                if matches!(event, InputEvent::Change) {
                                    let text = area.read(cx).value().to_string();
                                    this.apply_cell_edit(&row_id, CellEdit::Comment(text), window, cx);
                                }
                            },
                        );
                        self.columns.subs.entry(open.row.clone()).or_default().push(sub);
                        self.columns.widgets.borrow_mut().entry(open.row.clone()).or_default().comment_area =
                            Some(area.clone());
                        area.update(cx, |state, cx| state.set_value(draft.comment.clone(), window, cx));
                        self.columns.synced_comment_area.insert(open.row.clone(), draft.comment.clone());
                        area
                    }
                };
                // `v-model`: written when the draft's comment changed (the row's input), as `ensure_input`.
                if self.columns.synced_comment_area.get(&open.row) != Some(&draft.comment) {
                    self.columns.synced_comment_area.insert(open.row.clone(), draft.comment.clone());
                    if area.read(cx).value().as_ref() != draft.comment {
                        area.update(cx, |state, cx| state.set_value(draft.comment.clone(), window, cx));
                    }
                }
            }
            Anchor::Enum => {
                if self.columns.enum_add_focus.is_none() {
                    self.columns.enum_add_focus = Some(cx.focus_handle());
                }
                let values = draft.enum_values.clone().unwrap_or_default();
                let placeholder = t(cx, "structureEditor.enumValuePlaceholder").to_string();
                for (index, value) in values.iter().enumerate() {
                    self.ensure_input(&open.row, InputField::Enum(index), value, &placeholder, window, cx);
                }
                // Inputs past the end go (their subscriptions stay with the column; an event of a
                // dropped input never fires).
                if let Some(row) = self.columns.widgets.borrow_mut().get_mut(&open.row) {
                    row.enum_inputs.truncate(values.len());
                }
            }
            Anchor::Counter => self.ensure_counter_input(window, cx),
            Anchor::Presets => {}
        }
    }

    /// The counter input's `:placeholder="mysqlAutoIncrementLoading ? t('common.loading') : '—'"`
    /// (`TSE:4728`).
    fn counter_placeholder(&self, cx: &App) -> SharedString {
        if self.counter_state().loading {
            t(cx, "common.loading")
        } else {
            "—".into()
        }
    }

    /// The counter popover's input (`TSE:4723-4735`), kept in step with the draft's counter value
    /// and the load state (B9).
    fn ensure_counter_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.state.draft.mysql_auto_increment_value.clone().unwrap_or_default();
        let placeholder = self.counter_placeholder(cx);
        let input = match self.columns.counter_input.clone() {
            Some(input) => input,
            None => {
                let first = placeholder.clone();
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(first));
                self.columns.counter_sub =
                    Some(cx.subscribe_in(&input, window, |this: &mut Self, input, event: &InputEvent, window, cx| {
                        if !matches!(event, InputEvent::Change) {
                            return;
                        }
                        let text = input.read(cx).value().to_string();
                        match mysql_auto_increment_input(&text) {
                            Some(accepted) => {
                                if this.state.draft.mysql_auto_increment_value.as_deref() != Some(accepted.as_str()) {
                                    this.state.draft.mysql_auto_increment_value = Some(accepted);
                                    this.draft_changed(window, cx);
                                }
                            }
                            // `input.value = mysqlAutoIncrementValue ?? ""` (`TSE:1162`): the text is not rewritten
                            // by the model, the input goes back to it.
                            None => {
                                let current = this.state.draft.mysql_auto_increment_value.clone().unwrap_or_default();
                                input.update(cx, |state, cx| state.set_value(current, window, cx));
                            }
                        }
                    }));
                self.columns.counter_input = Some(input.clone());
                input
            }
        };
        if self.columns.synced_counter.as_ref() != Some(&value) {
            self.columns.synced_counter = Some(value.clone());
            if input.read(cx).value().as_ref() != value {
                input.update(cx, |state, cx| state.set_value(value, window, cx));
            }
        }
        if input.read(cx).presentation().placeholder() != &placeholder {
            input.update(cx, |state, cx| state.set_placeholder(placeholder, window, cx));
        }
    }

    /// The counter input's placeholder (a test seam).
    pub fn counter_input_placeholder(&self, cx: &App) -> Option<SharedString> {
        let input = self.columns.counter_input.as_ref()?;
        Some(input.read(cx).presentation().placeholder().clone())
    }

    /// The open popover over the pane (`PopoverContent`), anchored under its trigger.
    fn render_cell_popover(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.columns.popover.clone()?;
        let anchor = *self.columns.anchors.borrow().get(&(open.row.clone(), open.anchor))?;
        self.state.draft.columns.iter().find(|column| column.id == open.row)?;
        match open.anchor {
            Anchor::Comment => {
                let content = render_comment_popover(self, &open.row, theme, cx);
                Some(popover_frame("column-comment-popover", anchor, Some(420.), 420., theme, window, cx, content))
            }
            Anchor::Enum => {
                let content = render_enum_popover(self, &open.row, theme, cx);
                Some(popover_frame("column-enum-popover", anchor, Some(320.), 320., theme, window, cx, content))
            }
            Anchor::Counter => {
                let content = render_counter_popover(self, theme, cx);
                Some(popover_frame("column-counter-popover", anchor, Some(320.), 320., theme, window, cx, content))
            }
            // The presets list is its own select (`toggle_presets`).
            Anchor::Presets => None,
        }
    }

    /// `loadDynamicDataTypeOptions` (`TSE:1599-1630`), run on mount (`TSE:3895`) and on every
    /// activation (`TSE:3925`): the cache holds only a non-empty answer, so an empty or failed load
    /// is asked again at the next activation (B7). A superseded answer is dropped.
    pub fn load_dynamic_type_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.columns.types_requested = true;
        let target = self.ctx.target.clone();
        if target.connection_id.is_empty() || target.database.is_empty() {
            self.columns.dynamic_type_options.clear();
            return;
        }
        let id = self.columns.type_seq.begin();
        let seq = self.columns.type_seq.clone();
        let backend = self.backend.clone();
        let cache = data_type_options_cache(cx);
        let (connection_id, database) = (target.connection_id.clone(), target.database.clone());
        let fetch =
            async move { cache.load(&*backend, &connection_id, &database, &|| seq.is_current(id)).await }.boxed_local();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let options = fetch.await;
            with_window(&this, handle, cx, |this, _, cx| {
                if !this.columns.type_seq.is_current(id) {
                    return;
                }
                if this.columns.dynamic_type_options != options {
                    this.columns.dynamic_type_options = options;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// `onActivated` (`TSE:3921-3925`) of a started editor brought to the front again: the type list
    /// is asked again (an empty or failed answer was not cached).
    pub fn on_reactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.started {
            self.load_dynamic_type_options(window, cx);
        }
    }

    /// The MySQL charset metadata once the editor is shown (`loadCharsetMetadata`, `TSE:984`), and the
    /// type list when the mount did not ask for it yet.
    fn ensure_columns_metadata(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.started {
            return;
        }
        if !self.columns.types_requested {
            self.load_dynamic_type_options(window, cx);
        }
        if self.columns.requested {
            return;
        }
        self.columns.requested = true;
        let target = self.ctx.target.clone();
        if show_character_set(&self.ctx) && !self.columns.charset_loading && !target.connection_id.is_empty() {
            self.columns.charset_loading = true;
            let backend = self.backend.clone();
            let fetch = async move { load_charset_metadata(&*backend, &target).await }.boxed_local();
            let handle = window.window_handle();
            cx.spawn(async move |this, cx| {
                let meta = fetch.await;
                with_window(&this, handle, cx, |this, _, cx| {
                    this.columns.charset_loading = false;
                    this.columns.charset_meta = Some(Rc::new(meta));
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

impl RowWidgets {
    fn set_slot(&mut self, field: InputField, input: Entity<InputState>) {
        match field {
            InputField::Length => self.length = Some(input),
            InputField::DefaultValue => self.default_value = Some(input),
            InputField::Comment => self.comment = Some(input),
            InputField::Seed => self.seed = Some(input),
            InputField::Increment => self.increment = Some(input),
            InputField::Srid => self.srid = Some(input),
            InputField::Enum(index) => {
                if index >= self.enum_inputs.len() {
                    self.enum_inputs.push(input);
                } else {
                    self.enum_inputs[index] = input;
                }
            }
        }
    }
}
