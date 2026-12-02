//! The Data tab's table-structure section: the `tableColumnTemplateFields` grid
//! (`EditorSettingsDialog.vue:7384-7490`, the row model at `SD:399-450`, `SD:694-701` and
//! `SD:1901-2023`).
//!
//! Rows are an edit buffer ([`GridRow`], `TableColumnTemplateGridRow`) over the draft key: every
//! edit writes `tableColumnTemplateRowsToSettings(rows)` into the draft (`SD:781`), and a draft
//! value that no longer matches the buffer (Reset Defaults, Discard) rebuilds the rows
//! (`SD:1280`, `1770`). The grid shows the rows that have no override yet or an override for the
//! selected database type.
//!
//! The Type cell is the per-dialect `SearchableSelect` over `getDataTypeOptions` (custom text allowed,
//! `SD:7459-7469`); choosing a type sets the dialect default length and the Length cell is disabled
//! for types without one (`isDataTypeLengthDisabled`, `SD:2003-2023`; P3.4 R12).

use crate::workspace::metrics::ds;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{Entity, Subscription};
use serde_json::Value;

use super::appearance::{hint, switch};
use super::navigation::item_chrome;
use super::*;
use crate::settings::fields::SettingsStoreKind;
use crate::settings::normalize::{
    merge_table_column_template_fields, parse_table_column_template_fields, serialize_table_column_template_field,
    TableColumnTemplateField, EMPTY_TABLE_COLUMN_TEMPLATE_DATA_TYPE, TABLE_COLUMN_TEMPLATE_DATABASE_TYPES,
};
use crate::sql::completion::parse_database_type;
use crate::structure::data_types as types;
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent, TriggerStyle};
use crate::workspace::text_xs;

/// `TableColumnTemplateOverrideRow`.
#[derive(Clone, Debug, PartialEq)]
pub struct Override {
    pub id: u64,
    pub database_type: String,
    pub data_type: String,
}

/// `TableColumnTemplateGridRow`.
#[derive(Clone, Debug, PartialEq)]
pub struct GridRow {
    pub id: u64,
    pub name: String,
    pub default_value: String,
    pub required: bool,
    pub comment: String,
    pub overrides: Vec<Override>,
}

/// The grid rows of a stored setting (`tableColumnTemplateRowsFromSettings`, `SD:426`); `next_id`
/// supplies the row and override ids (Vue's `uuid()`).
pub fn rows_from_settings(lines: &[String], next_id: &mut u64) -> Vec<GridRow> {
    let items: Vec<Value> = lines.iter().cloned().map(Value::from).collect();
    let mut fresh = || {
        *next_id += 1;
        *next_id
    };
    parse_table_column_template_fields(&items)
        .into_iter()
        .map(|field| GridRow {
            id: fresh(),
            name: field.name,
            default_value: field.default_value.unwrap_or_default(),
            required: !field.is_nullable.unwrap_or(false),
            comment: field.comment.unwrap_or_default(),
            overrides: field
                .data_types
                .into_iter()
                .map(|(database_type, data_type)| Override {
                    id: fresh(),
                    database_type,
                    data_type: if data_type == EMPTY_TABLE_COLUMN_TEMPLATE_DATA_TYPE {
                        String::new()
                    } else {
                        data_type
                    },
                })
                .collect(),
        })
        .collect()
}

/// `tableColumnTemplateRowsToSettings` (`lib/table/tableColumnTemplates.ts:49`): rows without a
/// name are dropped, the first override of a database type wins and an empty type is stored as
/// `<empty>`.
pub fn rows_to_settings(rows: &[GridRow]) -> Vec<String> {
    let mut fields = Vec::new();
    for row in rows {
        let name = crate::query::rules::js_trim(&row.name);
        if name.is_empty() {
            continue;
        }
        let mut data_types: Vec<(String, String)> = Vec::new();
        for item in &row.overrides {
            if data_types.iter().any(|(db, _)| *db == item.database_type) {
                continue;
            }
            let data_type = crate::query::rules::js_trim(&item.data_type);
            let data_type = if data_type.is_empty() { EMPTY_TABLE_COLUMN_TEMPLATE_DATA_TYPE } else { data_type };
            data_types.push((item.database_type.clone(), data_type.to_string()));
        }
        let non_empty = |text: &str| Some(crate::query::rules::js_trim(text).to_string()).filter(|t| !t.is_empty());
        fields.push(TableColumnTemplateField {
            name: name.to_string(),
            data_types,
            default_value: non_empty(&row.default_value),
            is_nullable: (!row.required).then_some(true),
            comment: non_empty(&row.comment),
        });
    }
    merge_table_column_template_fields(fields).iter().map(serialize_table_column_template_field).collect()
}

/// `splitDataType` (`lib/table/tableStructureEditorState.ts:1129`): the base type and the text in
/// the parentheses; a trailing `signed` / `unsigned` / `zerofill` list stays with the base type.
pub fn split_data_type(raw: &str) -> (String, String) {
    let trimmed = crate::query::rules::js_trim(raw);
    let Some(open) = trimmed.find('(') else { return (trimmed.to_string(), String::new()) };
    // `lastIndexOf(")")` is -1 without one: `slice(open + 1, -1)` drops the last character.
    let close = trimmed.rfind(')');
    let prefix = crate::query::rules::js_trim(&trimmed[..open]);
    let params = match close {
        Some(close) if close > open => crate::query::rules::js_trim(&trimmed[open + 1..close]).to_string(),
        Some(_) => String::new(),
        None => {
            let inner = &trimmed[open + 1..];
            let mut chars = inner.chars();
            chars.next_back();
            crate::query::rules::js_trim(chars.as_str()).to_string()
        }
    };
    let suffix = close.map_or("", |close| &trimmed[close + 1..]);
    let suffix = suffix.split_whitespace().collect::<Vec<_>>().join(" ");
    let is_attribute_list = !suffix.is_empty()
        && suffix.split(' ').all(|word| matches!(word.to_lowercase().as_str(), "signed" | "unsigned" | "zerofill"));
    let base = if is_attribute_list { format!("{prefix} {suffix}").trim().to_string() } else { prefix.to_string() };
    (base, params)
}

/// `combineDataType`.
pub fn combine_data_type(base: &str, params: &str) -> String {
    let base = crate::query::rules::js_trim(base);
    let params = crate::query::rules::js_trim(params);
    if base.is_empty() {
        String::new()
    } else if params.is_empty() {
        base.to_string()
    } else {
        format!("{base}({params})")
    }
}

impl GridRow {
    /// `tableColumnTemplateDataTypeForSelectedDatabase`.
    pub fn data_type_for(&self, database_type: &str) -> String {
        self.overrides
            .iter()
            .find(|o| o.database_type == database_type)
            .map(|o| o.data_type.clone())
            .unwrap_or_default()
    }

    /// `tableColumnTemplateBaseTypeForSelectedDatabase`.
    pub fn base_type_for(&self, database_type: &str) -> String {
        split_data_type(&self.data_type_for(database_type)).0
    }

    /// `tableColumnTemplateLengthForSelectedDatabase` (`dataTypeLengthInputValue`, `SD:1984`).
    pub fn length_for(&self, database_type: &str) -> String {
        types::data_type_length_input_value(parse_database_type(database_type), &self.data_type_for(database_type))
    }

    /// `isTableColumnTemplateLengthDisabled` (`SD:2020`).
    pub fn length_disabled(&self, database_type: &str) -> bool {
        let base = self.base_type_for(database_type);
        base.is_empty() || types::is_data_type_length_disabled(parse_database_type(database_type), &base)
    }

    /// `setTableColumnTemplateDataTypeForSelectedDatabase`.
    pub fn set_data_type(&mut self, database_type: &str, value: &str, next_id: &mut u64) {
        let data_type = crate::query::rules::js_trim(value);
        if data_type.is_empty() {
            self.overrides.retain(|o| o.database_type != database_type);
            return;
        }
        match self.overrides.iter_mut().find(|o| o.database_type == database_type) {
            Some(existing) => existing.data_type = data_type.to_string(),
            None => {
                *next_id += 1;
                self.overrides.push(Override {
                    id: *next_id,
                    database_type: database_type.to_string(),
                    data_type: data_type.to_string(),
                });
            }
        }
    }

    /// `setTableColumnTemplateBaseTypeForSelectedDatabase` (`SD:2003`): the dialect's default length
    /// for the chosen type.
    pub fn set_base_type(&mut self, database_type: &str, value: &str, next_id: &mut u64) {
        let base = crate::query::rules::js_trim(value);
        if base.is_empty() {
            self.set_data_type(database_type, "", next_id);
            return;
        }
        let db = parse_database_type(database_type);
        let length = types::get_default_length_for_type(db, base, types::DataTypeDefaultOptions::default());
        self.set_data_type(database_type, &types::combine_data_type_for_database(db, base, &length), next_id);
    }

    /// `setTableColumnTemplateLengthForSelectedDatabase` (`SD:2013`).
    pub fn set_length(&mut self, database_type: &str, value: &str, next_id: &mut u64) {
        if self.length_disabled(database_type) {
            return;
        }
        let base = self.base_type_for(database_type);
        let db = parse_database_type(database_type);
        self.set_data_type(database_type, &types::combine_data_type_for_database(db, &base, value), next_id);
    }
}

/// `visibleTableColumnTemplateRows` (`SD:696`): rows without overrides, or with one for `database_type`.
pub fn visible_rows<'a>(rows: &'a [GridRow], database_type: &str) -> Vec<&'a GridRow> {
    rows.iter()
        .filter(|row| row.overrides.is_empty() || row.overrides.iter().any(|o| o.database_type == database_type))
        .collect()
}

/// `addTableColumnTemplateRow` (`SD:1901`).
pub fn add_row(rows: &mut Vec<GridRow>, database_type: &str, next_id: &mut u64) {
    *next_id += 1;
    let id = *next_id;
    *next_id += 1;
    rows.push(GridRow {
        id,
        name: String::new(),
        default_value: String::new(),
        required: true,
        comment: String::new(),
        overrides: vec![Override { id: *next_id, database_type: database_type.to_string(), data_type: String::new() }],
    });
}

/// `removeTableColumnTemplateRow` (`SD:1911`): drops the selected database type's override and the
/// row once no override is left.
pub fn remove_row(rows: &mut Vec<GridRow>, id: u64, database_type: &str) {
    let Some(row) = rows.iter_mut().find(|row| row.id == id) else { return };
    if row.overrides.iter().any(|o| o.database_type == database_type) {
        row.overrides.retain(|o| o.database_type != database_type);
        if !row.overrides.is_empty() {
            return;
        }
    }
    rows.retain(|row| row.id != id);
}

/// `moveTableColumnTemplateRow` (`SD:1921`).
pub fn move_row(rows: &mut Vec<GridRow>, source: u64, target: u64, after: bool) {
    if source == target {
        return;
    }
    let (Some(from), Some(_)) = (rows.iter().position(|r| r.id == source), rows.iter().position(|r| r.id == target))
    else {
        return;
    };
    let moved = rows.remove(from);
    let target_index = rows.iter().position(|r| r.id == target);
    let at = match target_index {
        Some(index) if after => index + 1,
        Some(index) => index,
        None => rows.len(),
    };
    rows.insert(at, moved);
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Col {
    Name,
    Type,
    Length,
    Default,
    Comment,
}

/// A row being dragged by its grip (`draggedTableColumnTemplateRowId`).
#[derive(Clone)]
struct DraggedRow {
    id: u64,
    label: SharedString,
}

struct DragPreview(SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        div()
            .px_2()
            .py_1()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.primary)
            .bg(theme.background)
            .text_size(ds(12.))
            .child(self.0.clone())
    }
}

/// The grid's state: the row buffer, the selected database type and the row inputs.
pub struct TemplatesState {
    pub rows: Vec<GridRow>,
    /// `editTableColumnTemplateDatabaseType`.
    pub database_type: &'static str,
    next_id: u64,
    /// The stored value the rows were built from or last wrote.
    synced: Vec<String>,
    inputs: HashMap<(u64, Col), Entity<InputState>>,
    /// The Type cell of each row (`SearchableSelect`), and the (database type, value) it last got.
    selects: HashMap<u64, Entity<SearchableSelect>>,
    select_sync: HashMap<u64, (String, String)>,
    subscriptions: Vec<Subscription>,
}

impl TemplatesState {
    pub fn new(lines: &[String]) -> Self {
        let mut next_id = 0;
        let rows = rows_from_settings(lines, &mut next_id);
        TemplatesState {
            rows,
            database_type: TABLE_COLUMN_TEMPLATE_DATABASE_TYPES[0],
            next_id,
            synced: rows_to_settings_of(lines),
            inputs: HashMap::new(),
            selects: HashMap::new(),
            select_sync: HashMap::new(),
            subscriptions: Vec::new(),
        }
    }
}

/// The normalized form of stored lines (what `rows_to_settings` of their rows gives).
fn rows_to_settings_of(lines: &[String]) -> Vec<String> {
    let mut id = 0;
    rows_to_settings(&rows_from_settings(lines, &mut id))
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

impl SettingsPage {
    fn templates(&self) -> Option<&TemplatesState> {
        self.data_tab.as_ref().map(|tab| &tab.templates)
    }

    /// Writes the buffer into the draft (`normalizedEditTableColumnTemplateFields`).
    fn commit_templates(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.data_tab.as_mut().map(|tab| &mut tab.templates) else { return };
        let lines = rows_to_settings(&state.rows);
        state.synced = lines.clone();
        let value = Value::Array(lines.into_iter().map(Value::from).collect());
        self.draft_mut(cx).set(SettingsStoreKind::Editor, "tableColumnTemplateFields", value);
    }

    /// Rebuilds the rows when the draft no longer holds what they wrote (Reset Defaults, Discard).
    pub(super) fn refresh_templates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let stored = strings(&self.draft.value("tableColumnTemplateFields"));
        let Some(state) = self.data_tab.as_mut().map(|tab| &mut tab.templates) else { return };
        if stored != state.synced {
            let mut next = state.next_id;
            state.rows = rows_from_settings(&stored, &mut next);
            state.next_id = next;
            state.synced = rows_to_settings(&state.rows);
        }
        self.sync_template_inputs(window, cx);
    }

    /// Puts the row values into the inputs whose text differs.
    fn sync_template_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.templates() else { return };
        let database = state.database_type;
        let mut updates = Vec::new();
        for ((id, col), input) in &state.inputs {
            let Some(row) = state.rows.iter().find(|r| r.id == *id) else { continue };
            let want = match col {
                Col::Name => row.name.clone(),
                Col::Type => row.base_type_for(database),
                Col::Length => row.length_for(database),
                Col::Default => row.default_value.clone(),
                Col::Comment => row.comment.clone(),
            };
            if input.read(cx).value().as_ref() != want {
                updates.push((input.clone(), want));
            }
        }
        for (input, text) in updates {
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }

    fn template_input(
        &mut self,
        row_id: u64,
        col: Col,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(input) = self.templates().and_then(|s| s.inputs.get(&(row_id, col))) {
            return input.clone();
        }
        let text = {
            let state = self.templates().expect("the Data tab is created before its grid renders");
            let row = state.rows.iter().find(|r| r.id == row_id);
            let text = row.map_or(String::new(), |row| match col {
                Col::Name => row.name.clone(),
                Col::Type => row.base_type_for(state.database_type),
                Col::Length => row.length_for(state.database_type),
                Col::Default => row.default_value.clone(),
                Col::Comment => row.comment.clone(),
            });
            text
        };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
        let subscription = cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                this.template_text_changed(row_id, col, text, window, cx);
            }
        });
        if let Some(state) = self.data_tab.as_mut().map(|tab| &mut tab.templates) {
            state.inputs.insert((row_id, col), input.clone());
            state.subscriptions.push(subscription);
        }
        input
    }

    /// The Type cell of a row (`SD:7459-7469`): the per-dialect `SearchableSelect` over
    /// `getDataTypeOptions`, custom text allowed. Its options and value follow the selected database
    /// type and the row; they are touched only when they changed (a notify during a draw would redraw
    /// forever).
    fn template_type_select(
        &mut self,
        row_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<SearchableSelect> {
        let (database, value, existing) = {
            let state = self.templates().expect("the Data tab is created before its grid renders");
            let value = state.rows.iter().find(|r| r.id == row_id).map(|row| row.base_type_for(state.database_type));
            (state.database_type, value.unwrap_or_default(), state.selects.get(&row_id).cloned())
        };
        let select = match existing {
            Some(select) => select,
            None => {
                let texts = [
                    t(cx, "settings.tableColumnTemplateNoPresetType"),
                    t(cx, "structureEditor.typePlaceholder"),
                    t(cx, "structureEditor.noMatchingType"),
                    t(cx, "common.loading"),
                ];
                let [placeholder, search, empty, loading] = texts;
                let select = cx.new(|cx| {
                    SearchableSelect::new(
                        format!("settings-table-column-template-type-{row_id}"),
                        placeholder,
                        search,
                        empty,
                        loading,
                        window,
                        cx,
                    )
                });
                select.update(cx, |select, _| {
                    select.set_outline(true);
                    select.set_allow_custom(Rc::new(|value| value.to_string()), Rc::new(|value| value.to_string()));
                    // `h-7 w-full px-2 font-mono text-xs`: a zero width is the full cell.
                    select.set_trigger_style(Some(TriggerStyle {
                        height: 28.,
                        width: 0.,
                        padding_x: 8.,
                        text_size: 12.,
                        radius: 6.,
                        mono: true,
                    }));
                });
                let subscription =
                    cx.subscribe_in(&select, window, move |this, _, event: &SearchableSelectEvent, window, cx| {
                        if let SearchableSelectEvent::Selected(value) = event {
                            this.template_text_changed(row_id, Col::Type, value.clone(), window, cx);
                        }
                    });
                if let Some(state) = self.data_tab.as_mut().map(|tab| &mut tab.templates) {
                    state.selects.insert(row_id, select.clone());
                    state.subscriptions.push(subscription);
                }
                select
            }
        };
        let want = (database.to_string(), value.clone());
        let synced = self.templates().and_then(|state| state.select_sync.get(&row_id)).cloned();
        if synced.as_ref() != Some(&want) {
            let options: Vec<String> = types::data_type_options(parse_database_type(database))
                .iter()
                .map(|option| option.to_string())
                .collect();
            select.update(cx, |select, cx| {
                select.set_options(options, cx);
                select.set_value(value, cx);
            });
            if let Some(state) = self.data_tab.as_mut().map(|tab| &mut tab.templates) {
                state.select_sync.insert(row_id, want);
            }
        }
        select
    }

    pub(super) fn template_text_changed(
        &mut self,
        row_id: u64,
        col: Col,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.data_tab.as_mut().map(|tab| &mut tab.templates) else { return };
        let database = state.database_type;
        let mut next_id = state.next_id;
        let Some(row) = state.rows.iter_mut().find(|r| r.id == row_id) else { return };
        match col {
            Col::Name => row.name = text,
            Col::Type => row.set_base_type(database, &text, &mut next_id),
            Col::Length => row.set_length(database, &text, &mut next_id),
            Col::Default => row.default_value = text,
            Col::Comment => row.comment = text,
        }
        state.next_id = next_id;
        self.commit_templates(cx);
        // The length of a row whose type was emptied goes with its override.
        self.sync_template_inputs(window, cx);
    }

    fn toggle_template_required(&mut self, row_id: u64, cx: &mut Context<Self>) {
        if let Some(row) = self.data_tab.as_mut().and_then(|tab| tab.templates.rows.iter_mut().find(|r| r.id == row_id))
        {
            row.required = !row.required;
        }
        self.commit_templates(cx);
    }

    /// `addTableColumnTemplateRow`.
    pub fn add_template_row(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.data_tab.as_mut().map(|tab| &mut tab.templates) else { return };
        let mut next_id = state.next_id;
        add_row(&mut state.rows, state.database_type, &mut next_id);
        state.next_id = next_id;
        self.commit_templates(cx);
    }

    /// `removeTableColumnTemplateRow`.
    pub fn remove_template_row(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.data_tab.as_mut().map(|tab| &mut tab.templates) else { return };
        remove_row(&mut state.rows, id, state.database_type);
        self.commit_templates(cx);
        self.sync_template_inputs(window, cx);
    }

    fn drop_template_row(&mut self, source: u64, target: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.data_tab.as_mut().map(|tab| &mut tab.templates) else { return };
        // The dragged row lands after the target when it came from above (the pointer passed the middle).
        let from = state.rows.iter().position(|r| r.id == source);
        let to = state.rows.iter().position(|r| r.id == target);
        let after = matches!((from, to), (Some(from), Some(to)) if from < to);
        move_row(&mut state.rows, source, target, after);
        self.commit_templates(cx);
        self.sync_template_inputs(window, cx);
    }

    /// The Data tab's table-structure card (`SD:7384`).
    pub(super) fn render_column_templates(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let database = self.templates().map_or(TABLE_COLUMN_TEMPLATE_DATABASE_TYPES[0], |s| s.database_type);
        let options =
            TABLE_COLUMN_TEMPLATE_DATABASE_TYPES.iter().map(|db| (Value::from(*db), SharedString::from(*db))).collect();
        let select = self.form_local_select(
            "settings-table-column-template-database-type",
            Value::from(database),
            options,
            Some(176.),
            |page: &mut SettingsPage, value: &Value, cx: &mut Context<SettingsPage>| {
                let Some(db) =
                    value.as_str().and_then(|v| TABLE_COLUMN_TEMPLATE_DATABASE_TYPES.iter().find(|d| **d == v))
                else {
                    return;
                };
                if let Some(tab) = page.data_tab.as_mut() {
                    tab.templates.database_type = db;
                }
                cx.notify();
            },
            theme,
            cx,
        );
        let (border, background, hover) = outline_colors(theme);
        let add = text_xs(h_flex())
            .id("settings-table-column-template-add")
            .debug_selector(|| "settings-table-column-template-add".into())
            .h(ds(28.))
            .px(ds(10.))
            .gap_1()
            .justify_center()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(border)
            .bg(background)
            .hover(move |s| s.bg(hover))
            .text_size(ds(12.8))
            .font_weight(FontWeight::MEDIUM)
            .child(t(cx, "settings.tableColumnTemplateAdd"))
            .on_click(cx.listener(|this, _, _, cx| this.add_template_row(cx)));
        let header = h_flex()
            .items_start()
            .justify_between()
            .gap(ds(12.))
            .child(
                // The text wraps beside the group (a CSS flex item shrinks to its words, a GPUI one needs `min_w_0`).
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(label(t(cx, "settings.tableColumnTemplateFields")))
                    .child(hint(t(cx, "settings.tableColumnTemplateFieldsDescription"), theme)),
            )
            .child(h_flex().flex_shrink_0().gap_2().child(select).child(add));

        // The table: `w-full min-w-[900px] text-xs`, header `bg-muted/50 text-muted-foreground`.
        let head_cell = |text: SharedString, width: Option<f32>| {
            text_xs(div())
                .px_2()
                .py(ds(6.))
                .border_b_1()
                .border_color(theme.border)
                .font_weight(FontWeight::MEDIUM)
                .when_some(width, |d, w| d.w(ds(w)).flex_shrink_0())
                .when(width.is_none(), |d| d.flex_1().min_w_0())
                .child(text)
        };
        let head = h_flex()
            .bg(with_opacity(theme.muted, 0.5))
            .text_color(theme.muted_foreground)
            .child(head_cell("".into(), Some(32.)))
            .child(head_cell(t(cx, "settings.tableColumnTemplateColumn"), None))
            .child(head_cell(t(cx, "settings.tableColumnTemplateType"), None))
            .child(head_cell(t(cx, "settings.tableColumnTemplateLength"), Some(144.)))
            .child(head_cell(t(cx, "settings.tableColumnTemplateDefault"), None))
            .child(head_cell(t(cx, "settings.tableColumnTemplateRequired"), Some(64.)))
            .child(head_cell(t(cx, "settings.tableColumnTemplateComment"), None))
            .child(head_cell("".into(), Some(40.)));

        let visible: Vec<(u64, String, bool, bool)> = self
            .templates()
            .map(|state| {
                visible_rows(&state.rows, database)
                    .into_iter()
                    .map(|row| (row.id, row.name.clone(), row.required, row.length_disabled(database)))
                    .collect()
            })
            .unwrap_or_default();
        let mut body = v_flex();
        for (row_id, name, required, length_disabled) in visible {
            let cell = |width: Option<f32>, child: AnyElement| {
                div()
                    .px_2()
                    .py(ds(6.))
                    .border_b_1()
                    .border_color(theme.border)
                    .flex()
                    .items_center()
                    .when_some(width, |d, w| d.w(ds(w)).flex_shrink_0())
                    .when(width.is_none(), |d| d.flex_1().min_w_0())
                    .child(child)
            };
            let input = |this: &mut Self, col: Col, disabled: bool, window: &mut Window, cx: &mut Context<Self>| {
                let state = this.template_input(row_id, col, window, cx);
                div()
                    .w_full()
                    .child(Input::new(&state).h(ds(28.)).text_size(ds(12.)).disabled(disabled))
                    .into_any_element()
            };
            let grip = h_flex()
                .id(("settings-table-column-template-grip", row_id as usize))
                .debug_selector(move || format!("settings-table-column-template-grip-{row_id}"))
                .w(ds(24.))
                .h(ds(28.))
                .justify_center()
                .rounded(theme.radius_sm)
                .text_color(theme.muted_foreground)
                .cursor_grab()
                .hover({
                    let muted = theme.muted;
                    let foreground = theme.foreground;
                    move |s| s.bg(muted).text_color(foreground)
                })
                .on_drag(DraggedRow { id: row_id, label: name.clone().into() }, |dragged, _, _, cx| {
                    cx.new(|_| DragPreview(dragged.label.clone()))
                })
                .child(svg().path(IconName::GripVertical.path()).size(ds(14.)).text_color(theme.muted_foreground));
            let remove = h_flex()
                .id(("settings-table-column-template-remove", row_id as usize))
                .debug_selector(move || format!("settings-table-column-template-remove-{row_id}"))
                .size(ds(28.))
                .ml_auto()
                .justify_center()
                .rounded(theme.radius_md)
                .hover({
                    let muted = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
                    move |s| s.bg(muted)
                })
                .child(svg().path(IconName::X.path()).size(ds(14.)).text_color(theme.foreground))
                .on_click(cx.listener(move |this, _, window, cx| this.remove_template_row(row_id, window, cx)));
            let required_switch = div()
                .id(("settings-table-column-template-required", row_id as usize))
                .debug_selector(move || format!("settings-table-column-template-required-{row_id}"))
                .child(switch(required, theme))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_template_required(row_id, cx)));
            let name_cell = input(self, Col::Name, false, window, cx);
            let type_cell = {
                let select = self.template_type_select(row_id, window, cx);
                div().w_full().child(select).into_any_element()
            };
            let length_cell = input(self, Col::Length, length_disabled, window, cx);
            let default_cell = input(self, Col::Default, false, window, cx);
            let comment_cell = input(self, Col::Comment, false, window, cx);
            body = body.child(
                h_flex()
                    .id(("settings-table-column-template-row", row_id as usize))
                    .debug_selector(move || format!("settings-table-column-template-row-{row_id}"))
                    .on_drop(cx.listener(move |this, dragged: &DraggedRow, window, cx| {
                        this.drop_template_row(dragged.id, row_id, window, cx);
                    }))
                    .child(cell(Some(32.), grip.into_any_element()))
                    .child(cell(None, name_cell))
                    .child(cell(None, type_cell))
                    .child(cell(Some(144.), length_cell))
                    .child(cell(None, default_cell))
                    .child(cell(Some(64.), required_switch.into_any_element()))
                    .child(cell(None, comment_cell))
                    .child(cell(Some(40.), remove.into_any_element())),
            );
        }
        let table = div()
            .id("settings-table-column-template-grid")
            .debug_selector(|| "settings-table-column-template-grid".into())
            .overflow_x_scroll()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(v_flex().min_w(ds(900.)).child(head).child(body));
        item_chrome(v_flex().gap_2(), theme).child(header).child(table)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(lines: &[&str]) -> (Vec<GridRow>, u64) {
        let mut id = 0;
        let lines: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        (rows_from_settings(&lines, &mut id), id)
    }

    #[test]
    fn rows_round_trip_through_settings() {
        let line = "created_at | mysql:datetime | postgres:timestamptz | default:CURRENT_TIMESTAMP | comment:Created";
        let (grid, _) = rows(&[line]);
        assert_eq!(grid.len(), 1);
        assert_eq!(grid[0].overrides.len(), 2);
        assert!(grid[0].required);
        assert_eq!(rows_to_settings(&grid), vec![line.to_string()]);
        let (grid, _) = rows(&["deleted_at | required:false"]);
        assert!(!grid[0].required);
        assert_eq!(rows_to_settings(&grid), vec!["deleted_at | required:false".to_string()]);
        let (grid, _) = rows(&["note | mysql:<empty>"]);
        assert_eq!(grid[0].overrides[0].data_type, "");
        assert_eq!(rows_to_settings(&grid), vec!["note | mysql:<empty>".to_string()]);
    }

    #[test]
    fn data_type_helpers_follow_vue() {
        assert_eq!(split_data_type("varchar(255)"), ("varchar".into(), "255".into()));
        assert_eq!(split_data_type("int(11) unsigned"), ("int unsigned".into(), "11".into()));
        assert_eq!(split_data_type(" text "), ("text".into(), String::new()));
        assert_eq!(combine_data_type("varchar", "255"), "varchar(255)");
        assert_eq!(combine_data_type("text", ""), "text");
        assert_eq!(combine_data_type("", "5"), "");
    }

    #[test]
    fn grid_rows_add_remove_and_move() {
        let mut next = 0;
        let mut grid = Vec::new();
        add_row(&mut grid, "mysql", &mut next);
        add_row(&mut grid, "postgres", &mut next);
        assert_eq!(grid.len(), 2);
        // Rows are visible for their own database type.
        assert_eq!(visible_rows(&grid, "mysql").len(), 1);
        assert_eq!(visible_rows(&grid, "postgres").len(), 1);
        assert_eq!(visible_rows(&grid, "sqlite").len(), 0);
        // A row without a name is not stored.
        assert!(rows_to_settings(&grid).is_empty());
        grid[0].name = "id".into();
        grid[0].set_base_type("mysql", "datetime", &mut next);
        grid[1].name = "uid".into();
        assert_eq!(rows_to_settings(&grid), vec!["id | mysql:datetime", "uid | postgres:<empty>"]);
        // Removing the only override of the selected type drops the row.
        let (first, second) = (grid[0].id, grid[1].id);
        move_row(&mut grid, second, first, false);
        assert_eq!(grid[0].id, second);
        remove_row(&mut grid, first, "mysql");
        assert_eq!(grid.len(), 1);
        // Another type's override keeps the row.
        grid[0].set_data_type("mysql", "int", &mut next);
        remove_row(&mut grid, second, "mysql");
        assert_eq!(grid.len(), 1);
        assert_eq!(grid[0].overrides.len(), 1);
    }

    #[test]
    fn length_follows_the_base_type() {
        let mut next = 0;
        let mut grid = Vec::new();
        add_row(&mut grid, "mysql", &mut next);
        assert!(grid[0].length_disabled("mysql"));
        grid[0].set_length("mysql", "10", &mut next);
        assert_eq!(grid[0].data_type_for("mysql"), "");
        // Choosing a type sets the dialect's default length (`SD:2010`), editable afterwards.
        grid[0].set_base_type("mysql", "varchar", &mut next);
        assert_eq!(grid[0].data_type_for("mysql"), "varchar(255)");
        grid[0].set_length("mysql", "64", &mut next);
        assert_eq!(grid[0].data_type_for("mysql"), "varchar(64)");
        grid[0].set_base_type("mysql", "char", &mut next);
        assert_eq!(grid[0].data_type_for("mysql"), "char(1)");
        // A type without a length (`isDataTypeLengthDisabled`) disables the cell and ignores typing.
        grid[0].set_base_type("mysql", "enum", &mut next);
        assert!(grid[0].length_disabled("mysql"));
        grid[0].set_length("mysql", "5", &mut next);
        assert_eq!(grid[0].data_type_for("mysql"), "enum");
        assert_eq!(grid[0].length_for("mysql"), "");
        grid[0].set_base_type("mysql", "", &mut next);
        assert!(grid[0].overrides.is_empty());
    }
}
