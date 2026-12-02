//! Foreign key, constraint and trigger rules (pure) and the actions and UI state of the Foreign Keys,
//! Constraints and Triggers tabs (Task 7, `TableStructureEditor.vue` "TSE").
//!
//! The pure half mirrors `TSE:3536-3612` (the gates, `generatedForeignKeyName`, `addForeignKey`,
//! `addTrigger`) and `TSE:5046-5047` (the constraint badges). The editor half holds the inputs the
//! cards draw (one set per row id, created when the row first draws), the trigger selection
//! (`TSE:403-434`) and the open plain select (reka `<Select>`).
//!
//! Keyboard (reka `Select`, `DropdownMenu`, shadcn `Button`): every enabled select trigger and row
//! button is a Tab stop in DOM order. A closed select opens on Enter, Space, ArrowDown or ArrowUp and
//! a typed character picks the next matching option without opening (`SelectTrigger` typeahead). An
//! open select keeps the focus on its trigger (the list is not a Tab stop): the arrows, Home and End
//! move the highlight without wrapping, typing jumps to the next match, Enter or Space chooses, Escape
//! closes, and Tab closes it as the focus moves on.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::input::{Input, InputEvent, InputState, TextareaState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    canvas, div, point, prelude::*, px, AnyElement, App, Bounds, BoxShadow, Context, Div, Entity, FocusHandle,
    Focusable as _, FontWeight, KeyDownEvent, MouseButton, Pixels, SharedString, Stateful, Subscription, Window,
};

use super::state::EditorContext;
use super::surface::StructureEditor;
use super::tab_strip::{icon, spinner};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::rules::js_trim;
use crate::structure::capabilities::TableInfoTab;
use crate::structure::data_types::{FOREIGN_KEY_ACTION_OPTIONS, TRIGGER_EVENT_OPTIONS};
use crate::structure::draft::{ConstraintInfo, ForeignKeyDraft, StructureDraftState, TriggerDraft};
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::form_grid::MONO_FAMILY;
use crate::widgets::searchable_select::{popover_layer_with, typeahead_match, TYPEAHEAD_RESET};
use crate::workspace::metrics::{ds, ds_px_cx, rem_scale};

// ---------------------------------------------------------------------------------------------
// Pure rules
// ---------------------------------------------------------------------------------------------

/// Which editors the trigger's timing and event take (`isOracleTriggerEditor`,
/// `isSqlServerTriggerEditor`, `TSE:3538-3539`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerEditorKind {
    /// Timing and event are text inputs.
    Oracle,
    /// Timing is a select (AFTER, INSTEAD OF), the event a text input.
    SqlServer,
    /// Timing and event are selects.
    Select,
}

/// `canEditForeignKeys` (`TSE:3536`): the dialect's `foreignKey` flag (SQLite and the PostgreSQL
/// family as Vue, owner ruling Q2).
pub fn can_edit_foreign_keys(ctx: &EditorContext) -> bool {
    ctx.caps.caps.foreign_key
}

/// `canEditForeignKeyDraft` (`TSE:3582`): `!foreignKeysLoading && canEditForeignKeys && !markedForDrop`.
/// `loading` is `foreignKeysLoading`, which the brief's signature leaves out.
pub fn can_edit_foreign_key_draft(f: &ForeignKeyDraft, ctx: &EditorContext, loading: bool) -> bool {
    !loading && can_edit_foreign_keys(ctx) && !f.marked_for_drop
}

/// `canEditTriggers` (`TSE:3537`): the Vue dialect is mysql, oracle or sqlserver.
pub fn can_edit_triggers(ctx: &EditorContext) -> bool {
    matches!(ctx.caps.dialect, "mysql" | "oracle" | "sqlserver")
}

/// `isOracleTriggerEditor` / `isSqlServerTriggerEditor` (`TSE:3538-3539`).
pub fn trigger_editor_kind(ctx: &EditorContext) -> TriggerEditorKind {
    match ctx.caps.dialect {
        "oracle" => TriggerEditorKind::Oracle,
        "sqlserver" => TriggerEditorKind::SqlServer,
        _ => TriggerEditorKind::Select,
    }
}

/// `canEditTriggerDraft` (`TSE:3610-3612`). `loading` is `triggersLoading`.
pub fn can_edit_trigger_draft(t: &TriggerDraft, ctx: &EditorContext, loading: bool) -> bool {
    !loading
        && can_edit_triggers(ctx)
        && !t.marked_for_drop
        && crate::structure::draft::can_edit_structured_trigger_draft(ctx.db(), t)
}

/// `structureIndexTableName` (`TSE:3361`): the new table's name in create mode, else the table's.
pub fn structure_index_table_name(draft: &StructureDraftState, ctx: &EditorContext) -> String {
    let name = if ctx.create_mode() { draft.new_table_name.as_str() } else { ctx.target.table_name.as_str() };
    js_trim(name).to_string()
}

/// `generatedForeignKeyName` (`TSE:3541-3555`): `fk_<table>_column`, runs of characters outside
/// `[a-zA-Z0-9_]` and repeated underscores collapsed, edge underscores trimmed, then `_2`, `_3`, ...
/// until no existing foreign key (trimmed, case-insensitive) has it.
pub fn generated_foreign_key_name(table: &str, existing: &[ForeignKeyDraft]) -> String {
    let table = if table.is_empty() { "table" } else { table };
    let raw = format!("fk_{table}_column");
    let mut base = String::new();
    for ch in raw.chars() {
        let ch = if ch.is_ascii_alphanumeric() || ch == '_' { ch } else { '_' };
        if ch == '_' && base.ends_with('_') {
            continue;
        }
        base.push(ch);
    }
    let base = base.trim_matches('_').to_string();
    let taken: std::collections::HashSet<String> =
        existing.iter().map(|item| js_trim(&item.name).to_lowercase()).filter(|name| !name.is_empty()).collect();
    if !taken.contains(&base.to_lowercase()) {
        return base;
    }
    for counter in 2..10_000 {
        let candidate = format!("{base}_{counter}");
        if !taken.contains(&candidate.to_lowercase()) {
            return candidate;
        }
    }
    base
}

/// The new foreign key of `addForeignKey` (`TSE:3557-3571`). `create_id` yields the uuid.
pub fn new_foreign_key_draft(
    table: &str,
    existing: &[ForeignKeyDraft],
    create_id: &mut dyn FnMut() -> String,
) -> ForeignKeyDraft {
    ForeignKeyDraft {
        id: format!("new:{}", create_id()),
        name: generated_foreign_key_name(table, existing),
        column: String::new(),
        ref_schema: String::new(),
        ref_table: String::new(),
        ref_column: String::new(),
        on_update: String::new(),
        on_delete: String::new(),
        original: None,
        marked_for_drop: false,
        rest: Default::default(),
    }
}

/// The new trigger of `addTrigger` (`TSE:3586-3599`): the timing and the statement skeleton follow
/// the dialect.
pub fn new_trigger_draft(ctx: &EditorContext, create_id: &mut dyn FnMut() -> String) -> TriggerDraft {
    let (timing, statement) = match trigger_editor_kind(ctx) {
        TriggerEditorKind::Oracle => ("BEFORE EACH ROW", "BEGIN\n  NULL;\nEND"),
        TriggerEditorKind::SqlServer => ("AFTER", "BEGIN\n  SET NOCOUNT ON;\nEND"),
        TriggerEditorKind::Select => ("BEFORE", "BEGIN\n  \nEND"),
    };
    TriggerDraft {
        id: format!("new:{}", create_id()),
        name: String::new(),
        timing: timing.to_string(),
        event: "INSERT".to_string(),
        statement: statement.to_string(),
        original: None,
        marked_for_drop: false,
        rest: Default::default(),
    }
}

/// The select value of a foreign key action: `fk.onDelete || '__default'` (`TSE:5008`).
pub fn fk_action_select_value(action: &str) -> &str {
    if action.is_empty() {
        "__default"
    } else {
        action
    }
}

/// The action an `update:model-value` writes: `'__default'` is the empty action (`TSE:5008`).
pub fn fk_action_from_select(value: &str) -> String {
    if value == "__default" {
        String::new()
    } else {
        value.to_string()
    }
}

/// The options of the ON DELETE / ON UPDATE selects (`foreignKeyActionOptions`, `TSE:1114`).
pub fn fk_action_options() -> &'static [&'static str] {
    &FOREIGN_KEY_ACTION_OPTIONS
}

/// `triggerEventOptions` (`TSE:1116`).
pub fn trigger_event_options() -> &'static [&'static str] {
    &TRIGGER_EVENT_OPTIONS
}

/// `triggerTimingOptions` (`TSE:1115`), by the connection's database type (not the Vue dialect).
pub fn timing_options(ctx: &EditorContext) -> Vec<&'static str> {
    crate::structure::data_types::trigger_timing_options(ctx.db()).to_vec()
}

/// The badges of a constraint card (`TSE:5046-5047`): Disabled when not enabled, else Not validated
/// when not valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConstraintBadge {
    Disabled,
    NotValidated,
}

pub fn constraint_badge(constraint: &ConstraintInfo) -> Option<ConstraintBadge> {
    if !constraint.enabled {
        Some(ConstraintBadge::Disabled)
    } else if !constraint.valid {
        Some(ConstraintBadge::NotValidated)
    } else {
        None
    }
}

/// `-> schema.table(col, col)` of a constraint card (`TSE:5050`); `None` without a referenced table.
pub fn constraint_reference(constraint: &ConstraintInfo) -> Option<String> {
    let table = constraint.ref_table.as_deref().filter(|table| !table.is_empty())?;
    let schema = constraint.ref_schema.as_deref().filter(|schema| !schema.is_empty());
    let columns = if constraint.ref_columns.is_empty() {
        String::new()
    } else {
        format!("({})", constraint.ref_columns.join(", "))
    };
    Some(format!("-> {}{table}{columns}", schema.map(|schema| format!("{schema}.")).unwrap_or_default()))
}

/// `{{ fk.column }} -> {{ schema. }}{{ table }}.{{ column }}` (`TSE:5024`).
pub fn foreign_key_summary(fk: &ForeignKeyDraft) -> String {
    let schema = if fk.ref_schema.is_empty() { String::new() } else { format!("{}.", fk.ref_schema) };
    format!("{} -> {schema}{}.{}", fk.column, fk.ref_table, fk.ref_column)
}

/// The `watch([triggers, selectedTriggerId], .., { immediate: true })` of `TSE:418-430`: no triggers
/// clear the selection, a selection that is gone falls to the first trigger.
pub fn normalized_trigger_selection(triggers: &[TriggerDraft], selected: Option<&str>) -> Option<String> {
    if triggers.is_empty() {
        return None;
    }
    match selected {
        Some(id) if triggers.iter().any(|trigger| trigger.id == id) => Some(id.to_string()),
        _ => Some(triggers[0].id.clone()),
    }
}

// ---------------------------------------------------------------------------------------------
// Keyboard rules of reka's lists (pure)
// ---------------------------------------------------------------------------------------------

/// The typeahead buffer of reka's `useTypeahead`: characters typed within [`TYPEAHEAD_RESET`] of
/// the last one join one search, a later one starts a new search. The match itself is
/// `searchable_select::typeahead_match` (reka `getNextMatch`), shared with `SearchableSelect`.
#[derive(Clone, Debug, Default)]
pub struct Typeahead {
    text: String,
    last: Option<Instant>,
}

impl Typeahead {
    /// Whether a search is still running at `now` (a Space then joins it, as in reka).
    pub fn is_active(&self, now: Instant) -> bool {
        !self.text.is_empty() && self.last.is_some_and(|last| now.duration_since(last) < TYPEAHEAD_RESET)
    }

    /// Adds `key` and returns the search so far.
    pub fn push(&mut self, key: &str, now: Instant) -> String {
        if !self.is_active(now) {
            self.text.clear();
        }
        self.text.push_str(key);
        self.last = Some(now);
        self.text.clone()
    }
}

/// ArrowDown, ArrowUp, Home and End in a reka list (`loop` off): Down and Up stop at the ends, and
/// from no highlight Down goes to the first row and Up to the last. Other keys keep `current`.
pub fn menu_step(current: Option<usize>, total: usize, key: &str) -> Option<usize> {
    if total == 0 {
        return None;
    }
    let last = total - 1;
    match key {
        "down" => Some(current.map_or(0, |at| (at + 1).min(last))),
        "up" => Some(current.map_or(last, |at| at.saturating_sub(1).min(last))),
        "home" => Some(0),
        "end" => Some(last),
        _ => current,
    }
}

/// The character a key press types into a typeahead search: one printable character with no
/// Control, Alt, Cmd or Fn. Space counts only while a search is running (`active`), as in reka.
pub fn typeahead_char(event: &KeyDownEvent, active: bool) -> Option<String> {
    let stroke = &event.keystroke;
    let m = &stroke.modifiers;
    if m.control || m.alt || m.platform || m.function {
        return None;
    }
    if stroke.key == "space" {
        return active.then(|| " ".to_string());
    }
    let typed = stroke.key_char.as_deref()?;
    let mut chars = typed.chars();
    match (chars.next(), chars.next()) {
        (Some(ch), None) if !ch.is_control() && !ch.is_whitespace() => Some(typed.to_string()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// UI state
// ---------------------------------------------------------------------------------------------

/// The text fields of a foreign key card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FkField {
    Name,
    Column,
    RefTable,
    RefColumn,
    RefSchema,
}

/// The editable fields of a trigger row and its detail pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerField {
    Name,
    Timing,
    Event,
    Statement,
}

/// The plain selects of the tabs (reka `<Select>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SelectKind {
    FkOnDelete,
    FkOnUpdate,
    TriggerTiming,
    TriggerEvent,
}

impl SelectKind {
    fn slug(self) -> &'static str {
        match self {
            SelectKind::FkOnDelete => "fk-delete",
            SelectKind::FkOnUpdate => "fk-update",
            SelectKind::TriggerTiming => "trigger-timing",
            SelectKind::TriggerEvent => "trigger-event",
        }
    }
}

/// The open plain select: its row, the trigger's bounds from the last paint, and the highlighted
/// option (reka focuses the selected item on open, else the first).
#[derive(Clone, Debug)]
pub(super) struct OpenSelect {
    pub kind: SelectKind,
    pub id: String,
    pub anchor: Bounds<Pixels>,
    pub highlight: Option<usize>,
}

/// The focus handle of a select trigger or a row button (a Tab stop). A select trigger also closes
/// its open menu when the focus leaves it (Tab moves on).
pub(super) struct ControlFocus {
    pub handle: FocusHandle,
    _blur: Option<Subscription>,
}

/// The inputs of a foreign key card.
pub(super) struct FkWidgets {
    pub name: Entity<InputState>,
    pub column: Entity<InputState>,
    pub ref_table: Entity<InputState>,
    pub ref_column: Entity<InputState>,
    pub ref_schema: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

/// The inputs of a trigger row and its statement editor.
pub(super) struct TriggerWidgets {
    pub name: Entity<InputState>,
    pub timing: Entity<InputState>,
    pub event: Entity<InputState>,
    pub statement: Entity<TextareaState>,
    _subscriptions: Vec<Subscription>,
}

/// The Foreign Keys, Constraints and Triggers tabs' UI state.
#[derive(Default)]
pub struct RelationsState {
    pub(super) fks: HashMap<String, FkWidgets>,
    pub(super) triggers: HashMap<String, TriggerWidgets>,
    /// `selectedTriggerId` (`TSE:408`).
    pub(super) selected_trigger: Option<String>,
    /// `renamingTriggerId` (`TSE:412`).
    pub(super) renaming_trigger: Option<String>,
    pub(super) open_select: Option<OpenSelect>,
    /// The bounds of each select trigger from the last paint, by `kind:id`.
    pub(super) anchors: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    /// The Tab stops of the select triggers and row buttons, by `slug:row id`.
    pub(super) focus: HashMap<String, ControlFocus>,
    /// The typeahead search of the focused select.
    pub(super) typeahead: Typeahead,
}

impl RelationsState {
    /// The key a select trigger reports its bounds under.
    pub(super) fn anchor_key(kind: SelectKind, id: &str) -> String {
        format!("{}:{id}", kind.slug())
    }

    /// The key of a row button's focus handle (`fk-action`, `trigger-rename`, ...).
    pub(super) fn button_key(slug: &str, id: &str) -> String {
        format!("{slug}:{id}")
    }
}

/// The focus ring of a shadcn control (`:focus-visible`). `Button` and `SelectTrigger` draw
/// `border-ring ring-ring/50 ring-[3px]`; the foreign key selects override it to `border-ring/50
/// ring-1 ring-ring/25` (`TSE:5009`, `:5017`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FocusRing {
    Default,
    Soft,
}

/// Puts a handle in or out of the Tab order. `FocusHandle::tab_stop` writes the flag to the window's
/// focus map, which every clone (and so an input's own `track_focus`) reads.
pub(super) fn set_tab_stop(handle: &FocusHandle, tab_stop: bool) {
    let _ = handle.clone().tab_stop(tab_stop);
}

/// Makes `element` the Tab stop of `focus`, with the focus ring drawn on keyboard focus.
pub(super) fn focus_ring(
    element: Stateful<Div>,
    focus: &FocusHandle,
    ring: FocusRing,
    theme: &DbxTheme,
    cx: &App,
) -> Stateful<Div> {
    let (border, width, glow) = match ring {
        FocusRing::Default => (theme.ring, 3., with_opacity(theme.ring, 0.5)),
        FocusRing::Soft => (with_opacity(theme.ring, 0.5), 1., with_opacity(theme.ring, 0.25)),
    };
    let spread = ds_px_cx(width, cx);
    element.track_focus(focus).focus_visible(move |style| {
        style.border_color(border).shadow(vec![BoxShadow {
            color: glow.into(),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: spread,
            inset: false,
        }])
    })
}

fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// Sets an input's text when it differs (`InputState::set_value` is silent, so this cannot loop).
pub(super) fn sync_input(input: &Entity<InputState>, text: &str, window: &mut Window, cx: &mut gpui_kit::App) {
    if input.read(cx).value().as_ref() != text {
        input.update(cx, |input, cx| input.set_value(text.to_string(), window, cx));
    }
}

pub(super) fn sync_textarea(input: &Entity<TextareaState>, text: &str, window: &mut Window, cx: &mut gpui_kit::App) {
    if input.read(cx).value().as_ref() != text {
        input.update(cx, |input, cx| input.set_value(text.to_string(), window, cx));
    }
}

impl StructureEditor {
    // -----------------------------------------------------------------------------------------
    // Readers
    // -----------------------------------------------------------------------------------------

    /// `foreignKeysLoading` (`TSE:173`).
    pub fn foreign_keys_loading(&self) -> bool {
        self.state.secondary.foreign_keys
    }

    /// `triggersLoading` (`TSE:175`).
    pub fn triggers_loading(&self) -> bool {
        self.state.secondary.triggers
    }

    /// `selectedTriggerId` (`TSE:408`).
    pub fn selected_trigger_id(&self) -> Option<&str> {
        self.relations.selected_trigger.as_deref()
    }

    /// `renamingTriggerId` (`TSE:412`).
    pub fn renaming_trigger_id(&self) -> Option<&str> {
        self.relations.renaming_trigger.as_deref()
    }

    /// The open plain select, as `(kind, row id)`.
    pub fn open_select(&self) -> Option<(SelectKind, &str)> {
        self.relations.open_select.as_ref().map(|open| (open.kind, open.id.as_str()))
    }

    /// The highlighted row of the open plain select.
    pub fn open_select_highlight(&self) -> Option<usize> {
        self.relations.open_select.as_ref().and_then(|open| open.highlight)
    }

    /// A foreign key text input (`None` before the row first drew); tests type into it.
    pub fn foreign_key_input(&self, id: &str, field: FkField) -> Option<Entity<InputState>> {
        let widgets = self.relations.fks.get(id)?;
        Some(match field {
            FkField::Name => widgets.name.clone(),
            FkField::Column => widgets.column.clone(),
            FkField::RefTable => widgets.ref_table.clone(),
            FkField::RefColumn => widgets.ref_column.clone(),
            FkField::RefSchema => widgets.ref_schema.clone(),
        })
    }

    /// A trigger's name, timing or event input (`None` before the row first drew).
    pub fn trigger_input(&self, id: &str, field: TriggerField) -> Option<Entity<InputState>> {
        let widgets = self.relations.triggers.get(id)?;
        match field {
            TriggerField::Name => Some(widgets.name.clone()),
            TriggerField::Timing => Some(widgets.timing.clone()),
            TriggerField::Event => Some(widgets.event.clone()),
            TriggerField::Statement => None,
        }
    }

    /// A trigger's statement editor (`None` before its detail pane first drew).
    pub fn trigger_statement_input(&self, id: &str) -> Option<Entity<TextareaState>> {
        self.relations.triggers.get(id).map(|widgets| widgets.statement.clone())
    }

    /// `canEditForeignKeyDraft` for a draft of this editor.
    pub fn can_edit_foreign_key(&self, id: &str) -> bool {
        let loading = self.foreign_keys_loading();
        self.state
            .draft
            .foreign_keys
            .iter()
            .find(|fk| fk.id == id)
            .is_some_and(|fk| can_edit_foreign_key_draft(fk, &self.ctx, loading))
    }

    /// `canEditTriggerDraft` for a draft of this editor.
    pub fn can_edit_trigger(&self, id: &str) -> bool {
        let loading = self.triggers_loading();
        self.state
            .draft
            .triggers
            .iter()
            .find(|trigger| trigger.id == id)
            .is_some_and(|trigger| can_edit_trigger_draft(trigger, &self.ctx, loading))
    }

    // -----------------------------------------------------------------------------------------
    // Foreign keys (`TSE:3557-3584`)
    // -----------------------------------------------------------------------------------------

    /// `addForeignKey` (`TSE:3557`).
    pub fn add_foreign_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !can_edit_foreign_keys(&self.ctx) || self.foreign_keys_loading() {
            return;
        }
        self.set_active_tab(TableInfoTab::ForeignKeys, window, cx);
        let table = structure_index_table_name(&self.state.draft, &self.ctx);
        let draft = new_foreign_key_draft(&table, &self.state.draft.foreign_keys, &mut new_uuid);
        self.update_draft(|state| state.foreign_keys.push(draft), window, cx);
    }

    /// `removeNewForeignKey` (`TSE:3573`).
    pub fn remove_new_foreign_key(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.update_draft(|state| state.foreign_keys.retain(|fk| fk.id != id), window, cx);
    }

    /// `toggleDropForeignKey` (`TSE:3577`).
    pub fn toggle_drop_foreign_key(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.foreign_keys_loading() {
            return;
        }
        let droppable = self.state.draft.foreign_keys.iter().any(|fk| fk.id == id && fk.original.is_some());
        if !droppable {
            return;
        }
        self.update_draft(
            |state| {
                if let Some(fk) = state.foreign_keys.iter_mut().find(|fk| fk.id == id) {
                    fk.marked_for_drop = !fk.marked_for_drop;
                }
            },
            window,
            cx,
        );
    }

    /// A foreign key text input changed (`v-model`, `TSE:4991-4995`).
    pub(super) fn set_foreign_key_field(
        &mut self,
        id: &str,
        field: FkField,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.state.draft.foreign_keys.iter().find(|fk| fk.id == id).map(|fk| match field {
            FkField::Name => fk.name.clone(),
            FkField::Column => fk.column.clone(),
            FkField::RefTable => fk.ref_table.clone(),
            FkField::RefColumn => fk.ref_column.clone(),
            FkField::RefSchema => fk.ref_schema.clone(),
        });
        if current.is_none_or(|current| current == text) {
            return;
        }
        self.update_draft(
            |state| {
                if let Some(fk) = state.foreign_keys.iter_mut().find(|fk| fk.id == id) {
                    match field {
                        FkField::Name => fk.name = text,
                        FkField::Column => fk.column = text,
                        FkField::RefTable => fk.ref_table = text,
                        FkField::RefColumn => fk.ref_column = text,
                        FkField::RefSchema => fk.ref_schema = text,
                    }
                }
            },
            window,
            cx,
        );
    }

    /// The ON DELETE / ON UPDATE select chose `value` (`TSE:5008`, `:5016`): `__default` is empty.
    pub fn set_foreign_key_action(
        &mut self,
        id: &str,
        on_delete: bool,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_edit_foreign_key(id) {
            return;
        }
        let action = fk_action_from_select(value);
        self.update_draft(
            |state| {
                if let Some(fk) = state.foreign_keys.iter_mut().find(|fk| fk.id == id) {
                    if on_delete {
                        fk.on_delete = action;
                    } else {
                        fk.on_update = action;
                    }
                }
            },
            window,
            cx,
        );
    }

    // -----------------------------------------------------------------------------------------
    // Triggers (`TSE:3586-3612`, `:403-434`)
    // -----------------------------------------------------------------------------------------

    /// `addTrigger` (`TSE:3586`): the new trigger is selected.
    pub fn add_trigger(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !can_edit_triggers(&self.ctx) || self.triggers_loading() {
            return;
        }
        self.set_active_tab(TableInfoTab::Triggers, window, cx);
        let draft = new_trigger_draft(&self.ctx, &mut new_uuid);
        self.relations.selected_trigger = Some(draft.id.clone());
        self.update_draft(|state| state.triggers.push(draft), window, cx);
    }

    /// `removeNewTrigger` (`TSE:3601`).
    pub fn remove_new_trigger(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.update_draft(|state| state.triggers.retain(|trigger| trigger.id != id), window, cx);
    }

    /// `toggleDropTrigger` (`TSE:3605`).
    pub fn toggle_drop_trigger(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.triggers_loading() {
            return;
        }
        let droppable = self.state.draft.triggers.iter().any(|trigger| trigger.id == id && trigger.original.is_some());
        if !droppable {
            return;
        }
        self.update_draft(
            |state| {
                if let Some(trigger) = state.triggers.iter_mut().find(|trigger| trigger.id == id) {
                    trigger.marked_for_drop = !trigger.marked_for_drop;
                }
            },
            window,
            cx,
        );
    }

    /// `selectTrigger` (`TSE:432`).
    pub fn select_trigger(&mut self, id: &str, cx: &mut Context<Self>) {
        self.relations.selected_trigger = Some(id.to_string());
        cx.notify();
    }

    /// `startRenameTrigger` (`TSE:414`): selects the trigger and flips its name into an input.
    pub fn start_rename_trigger(&mut self, id: &str, cx: &mut Context<Self>) {
        self.relations.selected_trigger = Some(id.to_string());
        self.relations.renaming_trigger = Some(id.to_string());
        cx.notify();
    }

    /// `renamingTriggerId = null` (Enter, Escape, blur and the Check button, `TSE:5084-5090`).
    pub fn finish_rename_trigger(&mut self, cx: &mut Context<Self>) {
        if self.relations.renaming_trigger.take().is_some() {
            cx.notify();
        }
    }

    /// The watcher of `TSE:418-430`, applied whenever the Triggers tab draws.
    pub(super) fn normalize_trigger_selection(&mut self) {
        self.relations.selected_trigger =
            normalized_trigger_selection(&self.state.draft.triggers, self.relations.selected_trigger.as_deref());
    }

    /// A trigger text input changed (`v-model`, `TSE:5079`, `:5096`, `:5105`, `:5133`).
    pub(super) fn set_trigger_field(
        &mut self,
        id: &str,
        field: TriggerField,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self.state.draft.triggers.iter().find(|trigger| trigger.id == id).map(|trigger| match field {
            TriggerField::Name => trigger.name.clone(),
            TriggerField::Timing => trigger.timing.clone(),
            TriggerField::Event => trigger.event.clone(),
            TriggerField::Statement => trigger.statement.clone(),
        });
        if current.is_none_or(|current| current == text) {
            return;
        }
        self.update_draft(
            |state| {
                if let Some(trigger) = state.triggers.iter_mut().find(|trigger| trigger.id == id) {
                    match field {
                        TriggerField::Name => trigger.name = text,
                        TriggerField::Timing => trigger.timing = text,
                        TriggerField::Event => trigger.event = text,
                        TriggerField::Statement => trigger.statement = text,
                    }
                }
            },
            window,
            cx,
        );
    }

    /// The timing or event select chose `value` (`v-model="trigger.timing"`, `TSE:5097`, `:5106`).
    pub fn set_trigger_choice(
        &mut self,
        id: &str,
        field: TriggerField,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_edit_trigger(id) {
            return;
        }
        self.set_trigger_field(id, field, value.to_string(), window, cx);
    }

    // -----------------------------------------------------------------------------------------
    // The plain select
    // -----------------------------------------------------------------------------------------

    /// Opens (or closes, on a second press) the select of a row; the menu hangs under the trigger's
    /// bounds of the last paint, with the selected option highlighted (else the first).
    pub(super) fn toggle_select(&mut self, kind: SelectKind, id: &str, cx: &mut Context<Self>) {
        let same = self.relations.open_select.as_ref().is_some_and(|open| open.kind == kind && open.id == id);
        if same {
            self.relations.open_select = None;
        } else {
            let key = RelationsState::anchor_key(kind, id);
            let anchor = self.relations.anchors.borrow().get(&key).copied();
            let (rows, selected) = self.select_rows(kind, id, cx);
            let highlight = rows.iter().position(|(value, _)| *value == selected).or((!rows.is_empty()).then_some(0));
            self.relations.open_select =
                anchor.map(|anchor| OpenSelect { kind, id: id.to_string(), anchor, highlight });
        }
        cx.notify();
    }

    pub(super) fn close_select(&mut self, cx: &mut Context<Self>) {
        if self.relations.open_select.take().is_some() {
            cx.notify();
        }
    }

    /// An option of the open select was chosen.
    pub(super) fn choose_select(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.relations.open_select.take() else { return };
        self.apply_select_value(open.kind, &open.id, value, window, cx);
        cx.notify();
    }

    /// `update:model-value` of a row's select.
    fn apply_select_value(
        &mut self,
        kind: SelectKind,
        id: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match kind {
            SelectKind::FkOnDelete => self.set_foreign_key_action(id, true, value, window, cx),
            SelectKind::FkOnUpdate => self.set_foreign_key_action(id, false, value, window, cx),
            SelectKind::TriggerTiming => self.set_trigger_choice(id, TriggerField::Timing, value, window, cx),
            SelectKind::TriggerEvent => self.set_trigger_choice(id, TriggerField::Event, value, window, cx),
        }
    }

    /// A key on a focused select trigger (reka `SelectTrigger` and `SelectContent`); see the module
    /// docs. Keys it does not use propagate.
    pub(super) fn select_trigger_key(
        &mut self,
        kind: SelectKind,
        id: &str,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.as_str();
        let modified = event.keystroke.modifiers.modified();
        let now = Instant::now();
        let typing = self.relations.typeahead.is_active(now);
        let (rows, selected) = self.select_rows(kind, id, cx);
        let labels: Vec<String> = rows.iter().map(|(_, label)| label.clone()).collect();
        let open = self.relations.open_select.as_ref().filter(|open| open.kind == kind && open.id == id).cloned();
        let Some(open) = open else {
            let opens = matches!(key, "enter" | "down" | "up") || (key == "space" && !typing);
            if opens && !modified {
                self.toggle_select(kind, id, cx);
                cx.stop_propagation();
            } else if let Some(ch) = typeahead_char(event, typing) {
                // `SelectTrigger` typeahead: the value changes while the menu stays closed.
                let search = self.relations.typeahead.push(&ch, now);
                let current = rows.iter().position(|(value, _)| *value == selected);
                if let Some(at) = typeahead_match(&labels, &search, current) {
                    let value = rows[at].0.clone();
                    self.apply_select_value(kind, id, &value, window, cx);
                }
                cx.stop_propagation();
            }
            return;
        };
        match key {
            "escape" => self.close_select(cx),
            "enter" if !modified => {
                if let Some((value, _)) = open.highlight.and_then(|at| rows.get(at)).cloned() {
                    self.choose_select(&value, window, cx);
                }
            }
            "space" if !modified && !typing => {
                if let Some((value, _)) = open.highlight.and_then(|at| rows.get(at)).cloned() {
                    self.choose_select(&value, window, cx);
                }
            }
            "down" | "up" | "home" | "end" if !modified => {
                if let Some(open) = self.relations.open_select.as_mut() {
                    open.highlight = menu_step(open.highlight, rows.len(), key);
                }
                cx.notify();
            }
            _ => {
                let Some(ch) = typeahead_char(event, typing) else { return };
                let search = self.relations.typeahead.push(&ch, now);
                if let Some(at) = typeahead_match(&labels, &search, open.highlight) {
                    if let Some(open) = self.relations.open_select.as_mut() {
                        open.highlight = Some(at);
                    }
                    cx.notify();
                }
            }
        }
        cx.stop_propagation();
    }

    /// The Tab stop of a select trigger or a row button under `key`, created on first use. A select
    /// trigger's handle closes its open menu when the focus leaves it.
    pub(super) fn control_focus(
        &mut self,
        key: &str,
        select: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        if let Some(control) = self.relations.focus.get(key) {
            return control.handle.clone();
        }
        let handle = cx.focus_handle().tab_stop(true);
        let blur = select.then(|| {
            let owner = key.to_string();
            cx.on_blur(&handle, window, move |this: &mut StructureEditor, _, cx| {
                let open = this.relations.open_select.as_ref();
                if open.is_some_and(|open| RelationsState::anchor_key(open.kind, &open.id) == owner) {
                    this.close_select(cx);
                }
            })
        });
        self.relations.focus.insert(key.to_string(), ControlFocus { handle: handle.clone(), _blur: blur });
        handle
    }

    /// The focus handle of a select trigger or row button, once it has drawn (tests focus it).
    pub fn relation_control_focus(&self, key: &str) -> Option<FocusHandle> {
        self.relations.focus.get(key).map(|control| control.handle.clone())
    }

    /// The `(value, label)` rows of a select and the selected value.
    pub(super) fn select_rows(
        &self,
        kind: SelectKind,
        id: &str,
        cx: &gpui_kit::App,
    ) -> (Vec<(String, String)>, String) {
        match kind {
            SelectKind::FkOnDelete | SelectKind::FkOnUpdate => {
                let fk = self.state.draft.foreign_keys.iter().find(|fk| fk.id == id);
                let current = fk
                    .map(
                        |fk| if kind == SelectKind::FkOnDelete { fk.on_delete.as_str() } else { fk.on_update.as_str() },
                    )
                    .unwrap_or_default();
                let rows = fk_action_options()
                    .iter()
                    .map(|action| {
                        let label = if action.is_empty() {
                            t(cx, "structureEditor.defaultAction").to_string()
                        } else {
                            action.to_string()
                        };
                        (fk_action_select_value(action).to_string(), label)
                    })
                    .collect();
                (rows, fk_action_select_value(current).to_string())
            }
            SelectKind::TriggerTiming | SelectKind::TriggerEvent => {
                let trigger = self.state.draft.triggers.iter().find(|trigger| trigger.id == id);
                let (options, current) = if kind == SelectKind::TriggerTiming {
                    (timing_options(&self.ctx), trigger.map(|trigger| trigger.timing.clone()))
                } else {
                    (trigger_event_options().to_vec(), trigger.map(|trigger| trigger.event.clone()))
                };
                let rows = options.iter().map(|option| (option.to_string(), option.to_string())).collect();
                (rows, current.unwrap_or_default())
            }
        }
    }

    // -----------------------------------------------------------------------------------------
    // Widgets
    // -----------------------------------------------------------------------------------------

    /// The inputs of a foreign key card, created on first use.
    pub(super) fn foreign_key_widgets(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> [Entity<InputState>; 5] {
        if !self.relations.fks.contains_key(id) {
            let placeholders = [
                "structureEditor.foreignKeyName",
                "structureEditor.columnName",
                "structureEditor.referencedTable",
                "structureEditor.referencedColumn",
                "structureEditor.referencedSchema",
            ]
            .map(|key| t(cx, key));
            let [name, column, ref_table, ref_column, ref_schema] =
                placeholders.map(|placeholder| cx.new(|cx| InputState::new(window, cx).placeholder(placeholder)));
            let fields = [
                (&name, FkField::Name),
                (&column, FkField::Column),
                (&ref_table, FkField::RefTable),
                (&ref_column, FkField::RefColumn),
                (&ref_schema, FkField::RefSchema),
            ];
            let subscriptions = fields
                .into_iter()
                .map(|(input, field)| {
                    let row = id.to_string();
                    cx.subscribe_in(
                        input,
                        window,
                        move |this: &mut StructureEditor, input, event: &InputEvent, window, cx| {
                            if matches!(event, InputEvent::Change) {
                                let text = input.read(cx).value().to_string();
                                this.set_foreign_key_field(&row, field, text, window, cx);
                            }
                        },
                    )
                })
                .collect();
            self.relations.fks.insert(
                id.to_string(),
                FkWidgets { name, column, ref_table, ref_column, ref_schema, _subscriptions: subscriptions },
            );
        }
        let widgets = &self.relations.fks[id];
        [
            widgets.name.clone(),
            widgets.column.clone(),
            widgets.ref_table.clone(),
            widgets.ref_column.clone(),
            widgets.ref_schema.clone(),
        ]
    }

    /// The inputs of a trigger row, created on first use.
    pub(super) fn trigger_widgets(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Entity<InputState>, Entity<InputState>, Entity<TextareaState>) {
        if !self.relations.triggers.contains_key(id) {
            let name_placeholder = t(cx, "structureEditor.triggerName");
            let statement_placeholder = t(cx, "structureEditor.triggerStatement");
            let name = cx.new(|cx| InputState::new(window, cx).placeholder(name_placeholder));
            let timing = cx.new(|cx| InputState::new(window, cx));
            let event = cx.new(|cx| InputState::new(window, cx));
            let statement = cx.new(|cx| TextareaState::new(window, cx).placeholder(statement_placeholder));
            let mut subscriptions = Vec::new();
            for (input, field) in
                [(&name, TriggerField::Name), (&timing, TriggerField::Timing), (&event, TriggerField::Event)]
            {
                let row = id.to_string();
                subscriptions.push(cx.subscribe_in(
                    input,
                    window,
                    move |this: &mut StructureEditor, input, event: &InputEvent, window, cx| match event {
                        InputEvent::Change => {
                            let text = input.read(cx).value().to_string();
                            this.set_trigger_field(&row, field, text, window, cx);
                        }
                        // `@keydown.enter.prevent` and `@blur` (`TSE:5084-5086`).
                        InputEvent::PressEnter { .. } | InputEvent::Blur if field == TriggerField::Name => {
                            this.finish_rename_trigger(cx);
                        }
                        _ => {}
                    },
                ));
            }
            let row = id.to_string();
            subscriptions.push(cx.subscribe_in(
                &statement,
                window,
                move |this: &mut StructureEditor, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        this.set_trigger_field(&row, TriggerField::Statement, text, window, cx);
                    }
                },
            ));
            self.relations.triggers.insert(
                id.to_string(),
                TriggerWidgets { name, timing, event, statement, _subscriptions: subscriptions },
            );
        }
        let widgets = &self.relations.triggers[id];
        (widgets.name.clone(), widgets.timing.clone(), widgets.event.clone(), widgets.statement.clone())
    }

    /// Drops the widgets of rows that left the lists (a removed or reloaded draft).
    pub(super) fn prune_relation_widgets(&mut self) {
        let fks: std::collections::HashSet<&str> =
            self.state.draft.foreign_keys.iter().map(|fk| fk.id.as_str()).collect();
        self.relations.fks.retain(|id, _| fks.contains(id.as_str()));
        let triggers: std::collections::HashSet<&str> =
            self.state.draft.triggers.iter().map(|trigger| trigger.id.as_str()).collect();
        self.relations.triggers.retain(|id, _| triggers.contains(id.as_str()));
        // Row controls are `slug:row id` (the slug has no colon, a row id may: `new:<uuid>`); the
        // tool-group buttons have no row and stay.
        self.relations.focus.retain(|key, _| match key.split_once(':') {
            Some((_, id)) => fks.contains(id) || triggers.contains(id),
            None => true,
        });
    }
}

// ---------------------------------------------------------------------------------------------
// Shared drawing: the notices, the outline badge, the plain select
// ---------------------------------------------------------------------------------------------

/// What a tab shows instead of its cards (`TSE:4978-4987`, `:5031-5040`, `:5057-5066`).
pub(super) enum TabNotice {
    Loading,
    Error(String),
    Empty,
}

/// The loading, error and empty blocks the three tabs share.
pub(super) fn render_tab_notice(notice: TabNotice, theme: &DbxTheme, cx: &gpui_kit::App) -> AnyElement {
    match notice {
        // `flex items-center justify-center gap-2 py-10 text-muted-foreground`.
        TabNotice::Loading => h_flex()
            .debug_selector(|| "structure-relations-loading".into())
            .items_center()
            .justify_center()
            .gap(ds(8.))
            .py(ds(40.))
            .text_color(theme.muted_foreground)
            .child(spinner("structure-relations-spinner", 16., theme.muted_foreground))
            .child(t(cx, "common.loading"))
            .into_any_element(),
        // `rounded-md border border-destructive/30 bg-destructive/10 px-3 py-2 text-sm text-destructive`.
        TabNotice::Error(message) => div()
            .debug_selector(|| "structure-relations-error".into())
            .rounded(theme.radius_md)
            .border_1()
            .border_color(with_opacity(theme.destructive, 0.3))
            .bg(with_opacity(theme.destructive, 0.1))
            .px(ds(12.))
            .py(ds(8.))
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.destructive)
            .child(SharedString::from(message))
            .into_any_element(),
        // `py-10 text-center text-muted-foreground`.
        TabNotice::Empty => div()
            .debug_selector(|| "structure-relations-empty".into())
            .py(ds(40.))
            .flex()
            .justify_center()
            .text_color(theme.muted_foreground)
            .child(t(cx, "structureEditor.emptyReadonly"))
            .into_any_element(),
    }
}

/// `Badge variant="outline"`: `h-5 gap-1 rounded-4xl border border-border px-2 py-0.5 text-xs
/// font-medium`, `shrink-0`. `size` overrides the 12 px text (`text-[length:var(--structure-font-size)]`).
pub(super) fn outline_badge(text: SharedString, muted: bool, size: Option<f32>, theme: &DbxTheme) -> Div {
    h_flex()
        .h(ds(20.))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .rounded_full()
        .border_1()
        .border_color(theme.border)
        .px(ds(8.))
        .text_size(ds(size.unwrap_or(12.)))
        .line_height(ds(size.map_or(16., |size| size + 4.)))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .text_color(if muted { theme.muted_foreground } else { theme.foreground })
        .child(text)
}

/// Swallows the mouse press so a click on a control does not reach the row behind it
/// (`@click.stop`, `TSE:5083`, `:5090`).
pub(super) fn stop_press(child: impl IntoElement) -> Div {
    div().flex_shrink_0().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(child)
}

/// The trigger box of a plain select (reka `SelectTrigger`: `rounded-md border border-input
/// bg-transparent gap-1.5 text-sm`, a 16 px chevron), sized by the caller.
#[derive(Clone, Copy)]
pub(super) struct SelectBox {
    /// Design px; `None` is `w-fit`.
    pub width: Option<f32>,
    pub height: f32,
    pub font_size: f32,
    pub pad_left: f32,
    pub pad_right: f32,
    pub radius: f32,
    /// The trigger's `focus-visible` ring.
    pub ring: FocusRing,
}

impl StructureEditor {
    /// A plain select's trigger. It reports its bounds while painting, and a press opens the menu
    /// ([`Self::render_select_menu`]) under it (reka opens a `Select` on pointer-down). An enabled
    /// trigger is a Tab stop and takes the keys of [`Self::select_trigger_key`]; a disabled one is not.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn plain_select(
        &mut self,
        kind: SelectKind,
        row_id: &str,
        label: SharedString,
        disabled: bool,
        shape: SelectBox,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = RelationsState::anchor_key(kind, row_id);
        let focus = (!disabled).then(|| self.control_focus(&key, true, window, cx));
        let anchors = self.relations.anchors.clone();
        let paint_key = key.clone();
        let row = row_id.to_string();
        let key_row = row.clone();
        let selector = format!("structure-select-{key}");
        let hover = with_opacity(theme.muted, 0.5);
        let trigger = h_flex()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .relative()
            .h(ds(shape.height))
            .when_some(shape.width, |trigger, width| trigger.w(ds(width)).flex_shrink_0())
            .items_center()
            .justify_between()
            .gap(ds(6.))
            .pl(ds(shape.pad_left))
            .pr(ds(shape.pad_right))
            .rounded(ds(shape.radius))
            .border_1()
            .border_color(theme.input)
            .when(theme.dark, |trigger| trigger.bg(with_opacity(theme.input, 0.3)))
            .text_size(ds(shape.font_size))
            .whitespace_nowrap()
            .text_color(theme.foreground)
            .when(disabled, |trigger| trigger.opacity(0.5))
            .when_some(focus, |trigger, focus| focus_ring(trigger, &focus, shape.ring, theme, cx))
            .when(!disabled, |trigger| {
                trigger
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| this.toggle_select(kind, &row, cx)),
                    )
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        this.select_trigger_key(kind, &key_row, event, window, cx)
                    }))
            })
            .child(div().min_w_0().truncate().child(label))
            .child(icon(IconName::ChevronDown, 16., theme.muted_foreground))
            .child(
                canvas(
                    move |bounds, _, _| {
                        anchors.borrow_mut().insert(paint_key.clone(), bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        stop_press(trigger).into_any_element()
    }

    /// The open select's menu (reka `SelectContent`): the rows under the trigger, the chosen one
    /// checked. `None` while no select is open.
    pub(super) fn render_select_menu(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = self.relations.open_select.clone()?;
        let (rows, selected) = self.select_rows(open.kind, &open.id, cx);
        let min_width = f32::from(open.anchor.size.width) / rem_scale(cx);
        let hover = theme.accent;
        let (highlight, highlight_fg) = (theme.accent, theme.accent_foreground);
        let list = v_flex().id("structure-select-list").debug_selector(|| "structure-select-list".into()).children(
            rows.into_iter().enumerate().map(|(index, (value, label))| {
                let checked = value == selected;
                let chosen = value.clone();
                h_flex()
                    .id(("structure-select-option", index))
                    .debug_selector(move || format!("structure-select-option-{index}"))
                    .items_center()
                    .justify_between()
                    .gap(ds(8.))
                    .pl(ds(8.))
                    .pr(ds(8.))
                    .py(ds(6.))
                    .rounded(ds(2.))
                    .text_size(ds(14.))
                    .cursor_pointer()
                    // `focus:bg-accent focus:text-accent-foreground`: the keyboard's item.
                    .when(open.highlight == Some(index), |row| row.bg(highlight).text_color(highlight_fg))
                    .hover(move |style| style.bg(hover))
                    .child(div().min_w_0().truncate().child(SharedString::from(label)))
                    .when(checked, |row| row.child(icon(IconName::Check, 16., theme.foreground)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            this.choose_select(&chosen, window, cx);
                            cx.stop_propagation();
                        }),
                    )
            }),
        );
        Some(
            popover_layer_with(
                "structure-relations-select",
                open.anchor,
                window.viewport_size(),
                None,
                min_width,
                true,
                theme,
                cx,
                // A press on the open select's own trigger is left to the trigger, which closes it;
                // closing here first would let the same press open it again.
                |this: &mut StructureEditor, window, cx| {
                    let position = window.mouse_position();
                    if this.relations.open_select.as_ref().is_some_and(|open| open.anchor.contains(&position)) {
                        return;
                    }
                    this.close_select(cx)
                },
                // The focus stays on the trigger, which takes the keys (`select_trigger_key`).
                |_: &mut StructureEditor, _: &KeyDownEvent, _, _| {},
                |_, _, _, _| false,
                list,
            )
            .into_any_element(),
        )
    }

    /// The `Input` of a card: `structureControlClass` (`TSE:715`).
    /// A disabled input leaves the Tab order (a disabled `<input>` is not tabbable): its handle's
    /// `tab_stop` flag is shared by every clone, so the input's own `track_focus` reads it.
    pub(super) fn relation_control(&self, input: &Entity<InputState>, disabled: bool, mono: bool, cx: &App) -> Input {
        set_tab_stop(&input.read(cx).focus_handle(cx), !disabled);
        let m = self.density_metrics();
        Input::new(input)
            .h(ds(m.control_height))
            .px(ds(m.control_padding_x))
            .rounded(ds(6.))
            .text_size(ds(m.font_size))
            .when(mono, |input| input.font_family(MONO_FAMILY))
            .disabled(disabled)
    }
}

#[cfg(test)]
mod tests {
    use dbx_core::models::connection::ConnectionConfig;
    use serde_json::json;

    use super::*;
    use crate::structure::metadata::StructureTarget;
    use std::time::Duration;

    fn ctx(db_type: &str, table: &str) -> EditorContext {
        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": "c1", "name": "Main", "db_type": db_type, "host": "localhost", "port": 1,
            "username": "", "password": "",
        }))
        .expect("config");
        let target = StructureTarget::from_config(&config, "app", None, Some("public"), table);
        EditorContext::new(target, config, false)
    }

    fn fk(name: &str) -> ForeignKeyDraft {
        let mut draft = new_foreign_key_draft("t", &[], &mut || "i".to_string());
        draft.name = name.to_string();
        draft
    }

    #[test]
    fn fk_action_select_maps_default_to_empty() {
        assert_eq!(fk_action_select_value(""), "__default");
        assert_eq!(fk_action_select_value("CASCADE"), "CASCADE");
        assert_eq!(fk_action_from_select("__default"), "");
        assert_eq!(fk_action_from_select("SET NULL"), "SET NULL");
        assert_eq!(fk_action_options(), ["", "CASCADE", "SET NULL", "RESTRICT", "NO ACTION"]);
    }

    #[test]
    fn new_fk_name_is_generated() {
        assert_eq!(generated_foreign_key_name("users", &[]), "fk_users_column");
        assert_eq!(generated_foreign_key_name("", &[]), "fk_table_column");
        // Runs of other characters and underscores collapse; edge underscores go.
        assert_eq!(generated_foreign_key_name("my table--x", &[]), "fk_my_table_x_column");
        assert_eq!(generated_foreign_key_name("__a__", &[]), "fk_a_column");
        // Taken names (trimmed, case-insensitive) count up from 2.
        let taken = [fk(" FK_users_column "), fk("fk_users_column_2")];
        assert_eq!(generated_foreign_key_name("users", &taken), "fk_users_column_3");
        let draft = new_foreign_key_draft("users", &taken, &mut || "abc".to_string());
        assert_eq!(draft.id, "new:abc");
        assert_eq!(draft.name, "fk_users_column_3");
        assert!(draft.original.is_none() && !draft.marked_for_drop);
        assert_eq!((draft.column.as_str(), draft.on_delete.as_str(), draft.on_update.as_str()), ("", "", ""));
    }

    #[test]
    fn trigger_defaults_follow_the_dialect() {
        let mut id = || "x".to_string();
        let oracle = new_trigger_draft(&ctx("oracle", "T"), &mut id);
        assert_eq!((oracle.timing.as_str(), oracle.statement.as_str()), ("BEFORE EACH ROW", "BEGIN\n  NULL;\nEND"));
        let sqlserver = new_trigger_draft(&ctx("sqlserver", "T"), &mut id);
        assert_eq!(
            (sqlserver.timing.as_str(), sqlserver.statement.as_str()),
            ("AFTER", "BEGIN\n  SET NOCOUNT ON;\nEND")
        );
        let mysql = new_trigger_draft(&ctx("mysql", "T"), &mut id);
        assert_eq!(
            (mysql.timing.as_str(), mysql.event.as_str(), mysql.statement.as_str()),
            ("BEFORE", "INSERT", "BEGIN\n  \nEND")
        );
        assert_eq!(mysql.id, "new:x");
    }

    #[test]
    fn trigger_selection_watch_matches_vue() {
        let mut id = 0;
        let mut next = || {
            id += 1;
            id.to_string()
        };
        let context = ctx("mysql", "T");
        let a = new_trigger_draft(&context, &mut next);
        let b = new_trigger_draft(&context, &mut next);
        assert_eq!(normalized_trigger_selection(&[], Some("new:1")), None);
        assert_eq!(normalized_trigger_selection(&[a.clone(), b.clone()], None).as_deref(), Some("new:1"));
        assert_eq!(normalized_trigger_selection(&[a.clone(), b.clone()], Some("new:2")).as_deref(), Some("new:2"));
        assert_eq!(normalized_trigger_selection(&[a, b], Some("gone")).as_deref(), Some("new:1"));
    }

    #[test]
    fn constraint_badges_follow_enabled_then_valid() {
        let make = |enabled: bool, valid: bool| -> ConstraintInfo {
            serde_json::from_value(json!({
                "name": "c", "constraint_type": "CHECK", "definition": "", "enabled": enabled, "valid": valid,
            }))
            .expect("constraint")
        };
        assert_eq!(constraint_badge(&make(false, false)), Some(ConstraintBadge::Disabled));
        assert_eq!(constraint_badge(&make(false, true)), Some(ConstraintBadge::Disabled));
        assert_eq!(constraint_badge(&make(true, false)), Some(ConstraintBadge::NotValidated));
        assert_eq!(constraint_badge(&make(true, true)), None);
    }

    #[test]
    fn constraint_reference_and_summary_text() {
        let constraint: ConstraintInfo = serde_json::from_value(json!({
            "name": "fk", "constraint_type": "FOREIGN KEY", "definition": "", "ref_schema": "app",
            "ref_table": "orders", "ref_columns": ["id", "tenant"],
        }))
        .expect("constraint");
        assert_eq!(constraint_reference(&constraint).as_deref(), Some("-> app.orders(id, tenant)"));
        let bare: ConstraintInfo = serde_json::from_value(json!({
            "name": "fk", "constraint_type": "FOREIGN KEY", "definition": "", "ref_table": "orders",
        }))
        .expect("constraint");
        assert_eq!(constraint_reference(&bare).as_deref(), Some("-> orders"));
        let none: ConstraintInfo =
            serde_json::from_value(json!({ "name": "c", "constraint_type": "CHECK", "definition": "x > 0" }))
                .expect("c");
        assert_eq!(constraint_reference(&none), None);
        let mut key = fk("a");
        (key.column, key.ref_table, key.ref_column) = ("uid".into(), "users".into(), "id".into());
        assert_eq!(foreign_key_summary(&key), "uid -> users.id");
        key.ref_schema = "app".into();
        assert_eq!(foreign_key_summary(&key), "uid -> app.users.id");
    }

    /// Characters within 1000 ms join one search; a later one starts over.
    #[test]
    fn typeahead_buffer_resets_after_a_second() {
        let start = Instant::now();
        let mut buffer = Typeahead::default();
        assert!(!buffer.is_active(start));
        assert_eq!(buffer.push("r", start), "r");
        assert!(buffer.is_active(start + Duration::from_millis(999)));
        assert_eq!(buffer.push("e", start + Duration::from_millis(500)), "re");
        assert_eq!(buffer.push("s", start + Duration::from_millis(1600)), "s", "1100 ms after the last key");
    }

    /// reka lists do not loop: Down and Up stop at the ends; from no item Down is the first and Up the
    /// last; Home and End jump.
    #[test]
    fn menu_step_stops_at_the_ends() {
        assert_eq!(menu_step(None, 5, "down"), Some(0));
        assert_eq!(menu_step(None, 5, "up"), Some(4));
        assert_eq!(menu_step(Some(3), 5, "down"), Some(4));
        assert_eq!(menu_step(Some(4), 5, "down"), Some(4));
        assert_eq!(menu_step(Some(0), 5, "up"), Some(0));
        assert_eq!(menu_step(Some(2), 5, "home"), Some(0));
        assert_eq!(menu_step(Some(2), 5, "end"), Some(4));
        assert_eq!(menu_step(Some(2), 5, "left"), Some(2));
        assert_eq!(menu_step(Some(2), 0, "down"), None);
    }

    #[test]
    fn timing_options_per_dialect() {
        assert_eq!(timing_options(&ctx("sqlserver", "T")), ["AFTER", "INSTEAD OF"]);
        for db in ["mysql", "oracle", "postgres", "sqlite"] {
            assert_eq!(timing_options(&ctx(db, "T")), ["BEFORE", "AFTER"], "{db}");
        }
        assert_eq!(trigger_editor_kind(&ctx("oracle", "T")), TriggerEditorKind::Oracle);
        assert_eq!(trigger_editor_kind(&ctx("sqlserver", "T")), TriggerEditorKind::SqlServer);
        assert_eq!(trigger_editor_kind(&ctx("mysql", "T")), TriggerEditorKind::Select);
    }
}
