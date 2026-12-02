//! The Columns tab cell rules (pure, Task 3): which cell is editable, which fields are visible and
//! the draft updates the cells commit (`TableStructureEditor.vue` "TSE"), checked against the UI
//! parity fixture (`tests/fixtures/structure-ui-parity.json`, `scripts/gpui/structure-ui-parity.mjs`).

use std::borrow::Borrow;

use dbx_core::models::connection::DatabaseType;
use serde_json::Number;

use super::state::EditorContext;
use crate::query::rules::js_trim;
use crate::structure::data_types::{
    column_editor_controls, combine_data_type_for_database, combine_data_type_for_database_with_length_unit,
    combine_postgres_geometry_type, data_type_base_input_value, data_type_length_input_value,
    data_type_length_unit_value, get_default_length_for_type, is_dameng_identity_compatible_data_type,
    is_data_type_length_disabled, is_mysql_character_data_type, is_mysql_enum_data_type,
    is_sql_server_identity_compatible_data_type, mysql_enum_data_type, supports_table_structure_extended_properties,
    DataTypeDefaultOptions, LengthUnit,
};
use crate::structure::draft::{ColumnDraft, ColumnIdentity};

/// The Columns tab's fields, in `colLabels` order (`TSE:1063-1080`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColumnField {
    Actions,
    Name,
    Type,
    Length,
    Nullable,
    PrimaryKey,
    DefaultValue,
    Comment,
    CharacterSet,
    Collation,
    ExtendedProperties,
}

impl ColumnField {
    /// The `colLabels` key.
    pub fn key(self) -> &'static str {
        match self {
            ColumnField::Actions => "actions",
            ColumnField::Name => "name",
            ColumnField::Type => "type",
            ColumnField::Length => "length",
            ColumnField::Nullable => "nullable",
            ColumnField::PrimaryKey => "primaryKey",
            ColumnField::DefaultValue => "defaultValue",
            ColumnField::Comment => "comment",
            ColumnField::CharacterSet => "characterSet",
            ColumnField::Collation => "collation",
            ColumnField::ExtendedProperties => "extendedProperties",
        }
    }

    /// The header label's locale key (`structureEditor.*`).
    pub fn label_key(self) -> &'static str {
        match self {
            ColumnField::Actions => "structureEditor.actions",
            ColumnField::Name => "structureEditor.columnName",
            ColumnField::Type => "structureEditor.dataType",
            ColumnField::Length => "structureEditor.length",
            ColumnField::Nullable => "structureEditor.nullable",
            ColumnField::PrimaryKey => "structureEditor.primaryKey",
            ColumnField::DefaultValue => "structureEditor.defaultValue",
            ColumnField::Comment => "structureEditor.comment",
            ColumnField::CharacterSet => "structureEditor.characterSet",
            ColumnField::Collation => "structureEditor.collation",
            ColumnField::ExtendedProperties => "structureEditor.extendedProperties",
        }
    }
}

/// `extendedPropertiesColumnIndex` (`TSE:1031`).
pub const EXTENDED_PROPERTIES_WIDTH_INDEX: usize = 10;

/// `showCharacterSet` (`TSE:963`): the MySQL dialect (Doris included).
pub fn show_character_set(ctx: &EditorContext) -> bool {
    ctx.caps.dialect == "mysql"
}

/// `colLabels` (`TSE:1063-1080`): the visible fields and their width index.
pub fn visible_column_fields(ctx: &EditorContext) -> Vec<(ColumnField, usize)> {
    let controls = column_editor_controls(ctx.db());
    let mut fields = vec![(ColumnField::Actions, 11), (ColumnField::Name, 1), (ColumnField::Type, 2)];
    if controls.length {
        fields.push((ColumnField::Length, 3));
    }
    if controls.nullable {
        fields.push((ColumnField::Nullable, 4));
    }
    if controls.primary_key {
        fields.push((ColumnField::PrimaryKey, 5));
    }
    if controls.default_value {
        fields.push((ColumnField::DefaultValue, 6));
    }
    if controls.comment {
        fields.push((ColumnField::Comment, 7));
    }
    if show_character_set(ctx) {
        fields.push((ColumnField::CharacterSet, 8));
        fields.push((ColumnField::Collation, 9));
    }
    if ctx.show_extended_properties {
        fields.push((ColumnField::ExtendedProperties, EXTENDED_PROPERTIES_WIDTH_INDEX));
    }
    fields
}

/// `showExtendedProperties` of the context, recomputed from the database type (a test seam).
pub fn extended_properties_shown(db: Option<DatabaseType>) -> bool {
    supports_table_structure_extended_properties(db)
}

/// The disabled flags of one column's cells (`TSE:3276-3330`): true = disabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColumnGates {
    pub name: bool,
    pub type_: bool,
    pub length: bool,
    pub length_unit: bool,
    pub nullable: bool,
    pub default_value: bool,
    pub comment: bool,
    pub charset: bool,
    pub primary_key: bool,
    /// `!canDropColumn`: the drop button is disabled.
    pub drop: bool,
}

/// `isProtectedManticoreIdColumn` (`TSS:519`).
fn is_protected_manticore_id_column(db: Option<DatabaseType>, name: &str) -> bool {
    db == Some(DatabaseType::ManticoreSearch) && js_trim(name).to_lowercase() == "id"
}

/// `isManticoreColumnPropertyDisabled` (`TSE:3329`): `canEditManticoreColumnProperties` is a
/// Manticore-only rule on a column without an original (`TSS:523`).
pub fn is_manticore_column_property_disabled(column: &ColumnDraft, ctx: &EditorContext) -> bool {
    !(ctx.db() == Some(DatabaseType::ManticoreSearch) && column.original.is_none()) || column.marked_for_drop
}

/// `isColumnTypeDisabled` (`TSE:3280`).
pub fn is_type_disabled(column: &ColumnDraft, ctx: &EditorContext) -> bool {
    column.marked_for_drop || (column.original.is_some() && !ctx.caps.caps.alter_type)
}

/// `isColumnLengthDisabled` (`TSE:3284`).
pub fn is_length_disabled(column: &ColumnDraft, ctx: &EditorContext) -> bool {
    if is_type_disabled(column, ctx) {
        return true;
    }
    let base = js_trim(&data_type_base_input_value(ctx.db(), &column.data_type)).to_lowercase();
    is_data_type_length_disabled(ctx.db(), &base)
}

/// `isColumnLengthUnitDisabled` (`TSE:3296`).
pub fn is_length_unit_disabled(column: &ColumnDraft, ctx: &EditorContext) -> bool {
    is_length_disabled(column, ctx) || js_trim(&data_type_length_input_value(ctx.db(), &column.data_type)).is_empty()
}

/// `isPrimaryKeyDisabled` (`TSE:3318`).
pub fn is_primary_key_disabled(
    column: &ColumnDraft,
    all: &[ColumnDraft],
    ctx: &EditorContext,
    create_mode: bool,
) -> bool {
    if column.marked_for_drop {
        return true;
    }
    let caps = &ctx.caps.caps;
    if create_mode || caps.alter_primary_key {
        return false;
    }
    if !caps.add_primary_key {
        return true;
    }
    all.iter().any(|candidate| candidate.original.as_ref().is_some_and(|original| original.is_primary_key))
}

/// `canDropColumn` (`TSE:3325`). Vue does not read the create mode; the parameter stays for the
/// callers that have it at hand.
pub fn can_drop_column(column: &ColumnDraft, ctx: &EditorContext, _create_mode: bool) -> bool {
    column.original.as_ref().is_some_and(|original| {
        !column.is_primary_key
            && !is_protected_manticore_id_column(ctx.db(), &original.name)
            && ctx.caps.caps.drop_column
    })
}

/// Every `isColumn*Disabled`, `isPrimaryKeyDisabled` and `canDropColumn` of one column.
pub fn column_gates(column: &ColumnDraft, all: &[ColumnDraft], ctx: &EditorContext, create_mode: bool) -> ColumnGates {
    let caps = &ctx.caps.caps;
    let existing = column.original.is_some();
    ColumnGates {
        name: column.marked_for_drop || (existing && !caps.rename_column),
        type_: is_type_disabled(column, ctx),
        length: is_length_disabled(column, ctx),
        length_unit: is_length_unit_disabled(column, ctx),
        nullable: column.marked_for_drop || column.is_primary_key || (existing && !caps.alter_nullability),
        default_value: column.marked_for_drop || (existing && !caps.alter_default),
        comment: column.marked_for_drop || !caps.comment,
        charset: column.marked_for_drop || !show_character_set(ctx) || !is_mysql_character_data_type(&column.data_type),
        primary_key: is_primary_key_disabled(column, all, ctx, create_mode),
        drop: !can_drop_column(column, ctx, create_mode),
    }
}

/// `columnLengthUnitOptions` (`TSE:3292`).
pub fn length_unit_options(column: &ColumnDraft, ctx: &EditorContext) -> &'static [LengthUnit] {
    crate::structure::data_types::data_type_length_unit_options(ctx.db(), &column.data_type)
}

// ---------------------------------------------------------------------------------------------
// SQL Server identity (`TSE:2717-2773`)
// ---------------------------------------------------------------------------------------------

/// `isSqlServerIdentityChecked` (`TSE:2717`): `!!autoIncrement || !!identity`.
pub fn is_sql_server_identity_checked(c: &ColumnDraft) -> bool {
    c.extra.auto_increment == Some(true) || c.extra.identity.is_some()
}

/// `canEditSqlServerIdentity` (`TSE:2721`).
pub fn can_edit_sql_server_identity(c: &ColumnDraft) -> bool {
    c.original.is_none() && !c.marked_for_drop && is_sql_server_identity_compatible_data_type(&c.data_type)
}

/// `clearSqlServerIdentity` (`TSE:2725`): `autoIncrement = false`, `identity = undefined`.
fn clear_identity(c: &mut ColumnDraft) {
    c.extra.auto_increment = Some(false);
    c.extra.identity = None;
}

/// `syncSqlServerIdentityForDataType` (`TSE:2730`).
fn sync_sql_server_identity(c: &mut ColumnDraft, db: Option<DatabaseType>) {
    if db == Some(DatabaseType::SqlServer)
        && is_sql_server_identity_checked(c)
        && !is_sql_server_identity_compatible_data_type(&c.data_type)
    {
        clear_identity(c);
    }
}

/// `syncDamengIdentityForDataType` (`TSE:2798`).
fn sync_dameng_identity(c: &mut ColumnDraft, db: Option<DatabaseType>) {
    if db == Some(DatabaseType::Dameng)
        && is_sql_server_identity_checked(c)
        && !is_dameng_identity_compatible_data_type(&c.data_type)
    {
        clear_identity(c);
    }
}

/// `ensureSqlServerIdentity` (`TSE:2737`): the seed and increment default to 1.
fn ensure_identity(c: &mut ColumnDraft) {
    c.extra.auto_increment = Some(true);
    let (seed, increment) = match c.extra.identity.as_ref() {
        Some(identity) => (identity.seed.clone(), identity.increment.clone()),
        None => (None, None),
    };
    c.extra.identity = Some(ColumnIdentity {
        generation: None,
        seed: Some(seed.unwrap_or_else(|| Number::from(1))),
        increment: Some(increment.unwrap_or_else(|| Number::from(1))),
        rest: Default::default(),
    });
}

/// `setSqlServerIdentity` (`TSE:2745`): checking it also makes the column NOT NULL.
pub fn set_sql_server_identity(c: &mut ColumnDraft, on: bool) {
    if !can_edit_sql_server_identity(c) {
        return;
    }
    if on {
        ensure_identity(c);
        c.is_nullable = false;
    } else {
        clear_identity(c);
    }
}

/// `parseOptionalNumberInput` (`TSE:2755`), as the GPUI draft keeps it (the dispatch ruling): an
/// integer, else `None`. Vue also stores a fractional value, which the SQL builders cannot take.
pub fn parse_identity_number(raw: &str) -> Option<Number> {
    let trimmed = js_trim(raw);
    if trimmed.is_empty() {
        return None;
    }
    let value = crate::query::rules::js_number(&serde_json::Value::String(trimmed.to_string()))?;
    if !value.is_finite() || value.fract() != 0.0 || value.abs() > 9_007_199_254_740_991.0 {
        return None;
    }
    Some(Number::from(value as i64))
}

/// `updateSqlServerIdentitySeed` (`TSE:2763`).
pub fn set_identity_seed(c: &mut ColumnDraft, raw: &str) {
    if !can_edit_sql_server_identity(c) {
        return;
    }
    ensure_identity(c);
    if let Some(identity) = c.extra.identity.as_mut() {
        identity.seed = parse_identity_number(raw);
    }
}

/// `updateSqlServerIdentityIncrement` (`TSE:2769`).
pub fn set_identity_increment(c: &mut ColumnDraft, raw: &str) {
    if !can_edit_sql_server_identity(c) {
        return;
    }
    ensure_identity(c);
    if let Some(identity) = c.extra.identity.as_mut() {
        identity.increment = parse_identity_number(raw);
    }
}

// ---------------------------------------------------------------------------------------------
// The draft updates the cells commit (`TSE:2836-2888`)
// ---------------------------------------------------------------------------------------------

/// The editor facts `updateColumnDataType` reads.
#[derive(Clone, Copy, Debug, Default)]
pub struct TypeUpdateOptions {
    /// `usesMysql8SafeDefaults` (`TSE:875`): a native `mysql` driver profile.
    pub mysql8_safe: bool,
    /// `showCharacterSet` (`TSE:963`).
    pub show_character_set: bool,
}

impl TypeUpdateOptions {
    pub fn of(ctx: &EditorContext) -> Self {
        Self {
            mysql8_safe: ctx.db() == Some(DatabaseType::Mysql)
                && ctx.target.connection_db_type == Some(DatabaseType::Mysql)
                && ctx.target.driver_profile.as_deref() == Some("mysql"),
            show_character_set: show_character_set(ctx),
        }
    }
}

/// `updateColumnDataType` (`TSE:2836`).
pub fn update_column_data_type(c: &mut ColumnDraft, db: Option<DatabaseType>, base: &str, opts: TypeUpdateOptions) {
    if is_mysql_enum_data_type(db, base) {
        if c.enum_values.as_ref().is_none_or(|values| values.is_empty()) {
            c.enum_values = Some(vec![String::new()]);
        }
        c.data_type = mysql_enum_data_type(c.enum_values.as_deref().unwrap_or_default());
    } else {
        let length = get_default_length_for_type(db, base, DataTypeDefaultOptions { mysql8_safe: opts.mysql8_safe });
        c.data_type = combine_data_type_for_database(db, base, &length);
    }
    sync_sql_server_identity(c, db);
    sync_dameng_identity(c, db);
    // Clear charset/collation when switching to a non-character MySQL type.
    if opts.show_character_set && !is_mysql_character_data_type(&c.data_type) {
        c.character_set = Some(String::new());
        c.collation = Some(String::new());
    }
}

/// `updateColumnDataTypeLength` (`TSE:2870`).
pub fn update_column_length(c: &mut ColumnDraft, db: Option<DatabaseType>, length: &str) {
    let base = data_type_base_input_value(db, &c.data_type);
    let unit = data_type_length_unit_value(db, &c.data_type);
    c.data_type = combine_data_type_for_database_with_length_unit(db, &base, length, unit);
    sync_sql_server_identity(c, db);
    sync_dameng_identity(c, db);
}

/// `updateColumnDataTypeLengthUnit` (`TSE:2882`); `None` is the "default" choice.
pub fn update_column_length_unit(c: &mut ColumnDraft, db: Option<DatabaseType>, unit: Option<LengthUnit>) {
    let base = data_type_base_input_value(db, &c.data_type);
    let length = data_type_length_input_value(db, &c.data_type);
    c.data_type = combine_data_type_for_database_with_length_unit(db, &base, &length, unit);
    sync_sql_server_identity(c, db);
    sync_dameng_identity(c, db);
}

/// The PK checkbox's `@change` (`TSE:4597`): a primary key is NOT NULL.
pub fn set_primary_key(c: &mut ColumnDraft, on: bool) {
    c.is_primary_key = on;
    if on {
        c.is_nullable = false;
    }
}

/// `updateMysqlEnumValue` / `addMysqlEnumValue` / `removeMysqlEnumValue` (`TSE:2852-2868`) as one
/// replacement of the value list: the data type is the enum literal of the values.
pub fn set_mysql_enum_values(c: &mut ColumnDraft, values: Vec<String>) {
    c.data_type = mysql_enum_data_type(&values);
    c.enum_values = Some(values);
}

/// `updateMysqlEnumValue` (`TSE:2852`): out-of-range indexes are ignored.
pub fn update_mysql_enum_value(c: &mut ColumnDraft, index: usize, value: &str) {
    let Some(values) = c.enum_values.as_mut() else { return };
    let Some(slot) = values.get_mut(index) else { return };
    *slot = value.to_string();
    let values = values.clone();
    set_mysql_enum_values(c, values);
}

/// `addMysqlEnumValue` (`TSE:2858`).
pub fn add_mysql_enum_value(c: &mut ColumnDraft) {
    let mut values = c.enum_values.take().unwrap_or_default();
    values.push(String::new());
    set_mysql_enum_values(c, values);
}

/// `removeMysqlEnumValue` (`TSE:2864`): the last value stays.
pub fn remove_mysql_enum_value(c: &mut ColumnDraft, index: usize) {
    let Some(values) = c.enum_values.as_mut() else { return };
    if values.len() <= 1 {
        return;
    }
    // `splice(index, 1)` past the end removes nothing.
    if index < values.len() {
        values.remove(index);
    }
    let values = values.clone();
    set_mysql_enum_values(c, values);
}

/// `updatePostgresGeometryColumn` (`TSE:2877`).
pub fn update_postgres_geometry(c: &mut ColumnDraft, db: Option<DatabaseType>, geometry: &str, srid: &str) {
    let base = data_type_base_input_value(db, &c.data_type);
    c.data_type = combine_postgres_geometry_type(&base, geometry, srid);
}

/// `onMysqlAutoIncrementInput` (`TSE:1156`): unsigned decimal digits only; anything else is
/// ignored and the text kept. `Some(text)` is the accepted value.
pub fn mysql_auto_increment_input(raw: &str) -> Option<String> {
    raw.chars().all(|c| c.is_ascii_digit()).then(|| raw.to_string())
}

// ---------------------------------------------------------------------------------------------
// Row layout and drag rules (`TSE:1032-1049`, `:2648-2670`)
// ---------------------------------------------------------------------------------------------

use crate::structure::capabilities::supports_local_table_column_reorder;
use crate::structure::grid_layout::StructureDensityMetrics;

/// `usesLocalTableColumnOrder` (`TSE:2669`).
pub fn uses_local_column_order(ctx: &EditorContext) -> bool {
    !ctx.create_mode() && supports_local_table_column_reorder(ctx.db(), ctx.target.connection_db_type)
}

/// `canShowColumnDragControls` (`TSE:2670`).
pub fn can_show_column_drag_controls(ctx: &EditorContext) -> bool {
    ctx.create_mode() || ctx.caps.caps.reorder_column || uses_local_column_order(ctx)
}

/// `columnActionButtonCount` (`TSE:1035`).
pub fn column_action_button_count(drag_controls: bool) -> usize {
    if drag_controls {
        3
    } else {
        2
    }
}

/// `columnOrdinalIndicatorWidth` (`TSE:1036-1044`): a full em per digit of the row count, the key
/// icon, its gap and the trailing chrome, but never narrower than the first column.
pub fn column_ordinal_indicator_width(m: &StructureDensityMetrics, rows: usize) -> f32 {
    const GAP: f32 = 4.;
    const TRAILING_CHROME: f32 = 3.;
    let digits = rows.max(1).to_string().len() as f32;
    m.columns[0].max(m.font_size * digits + m.icon_size + GAP + TRAILING_CHROME)
}

/// `columnActionsWidth` (`TSE:1045-1049`).
pub fn column_actions_width(m: &StructureDensityMetrics, rows: usize, drag_controls: bool) -> f32 {
    const ACTION_BUTTON_GAP: f32 = 2.;
    let count = column_action_button_count(drag_controls) as f32;
    column_ordinal_indicator_width(m, rows)
        + m.action_button_width * count
        + ACTION_BUTTON_GAP * count
        + m.cell_padding_x * 2.
}

/// `canDragColumn` (`TSE:2648`). Generic over the slice's items (drafts or references to them), so
/// the grid delegate reads its snapshot without cloning a draft.
pub fn can_drag_column<C: Borrow<ColumnDraft>>(
    columns: &[C],
    index: usize,
    drag_controls: bool,
    loading: bool,
    saving: bool,
) -> bool {
    !(loading || saving) && columns.get(index).is_some_and(|column| !column.borrow().marked_for_drop) && drag_controls
}

/// `canDropColumnAt` (`TSE:2656`): `insertion` is a slot between rows (`0..=len`).
pub fn can_drop_column_at<C: Borrow<ColumnDraft>>(
    columns: &[C],
    drag_controls: bool,
    loading: bool,
    saving: bool,
    source: usize,
    insertion: usize,
) -> bool {
    if !can_drag_column(columns, source, drag_controls, loading, saving) {
        return false;
    }
    if insertion > columns.len() || insertion == source || insertion == source + 1 {
        return false;
    }
    let crossed = if insertion < source { &columns[insertion..source] } else { &columns[source + 1..insertion] };
    if crossed.iter().any(|column| column.borrow().marked_for_drop) {
        return false;
    }
    if drag_controls {
        return true;
    }
    columns[source].borrow().original.is_none() && crossed.iter().all(|column| column.borrow().original.is_none())
}

/// The counter input's `:disabled` (`TSE:4733`): while it loads, after a failed load, before the
/// server reported a value (NULL or no answer keeps it disabled) and while saving.
pub fn counter_input_disabled(loading: bool, error: &str, original_missing: bool, saving: bool) -> bool {
    loading || !error.is_empty() || original_missing || saving
}
