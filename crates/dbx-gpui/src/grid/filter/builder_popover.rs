//! The structured filter builder popover (`DataGridQueryControls.vue:162-227` around
//! `DataGridFilterBuilder.vue`, layout "popover"), opened by the topbar filter button
//! (`dataGridFilterEditorView = "quick"`).
//!
//! Content: the header with Clear Filter, the active in-grid value filters, one row per rule
//! (grip, column select with search, mode select, value inputs, apply-only, disable, remove, the
//! AND / OR toggle between rows), then Add rule, Reset rules and Apply.
//!
//! Not ported (parity-gaps.md): the `conditions` / `text` workbench views (R7, P2.8), the
//! IME composition guards, the drag auto-scroll and the grip's keyboard reordering.

use crate::workspace::metrics::{ds, ds_px, rem_scale};
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, Anchor, AnyElement, Context, CursorStyle, DispatchPhase,
    FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, SharedString, Window,
};
use serde_json::{json, Value};

use super::rules::MODE_OPTIONS;
use super::{RuleDrag, RuleInputs, SelectKind};
use crate::grid::data_grid::DataGrid;
use crate::grid::toolbar::{ghost_hover, popover_surface};
use crate::grid::toolbar_rules::matches_identifier_search;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::result_pane::{bounds_probe, icon};
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::searchable_select::{capture_list_keys, shadow_md, ListKey};

/// `COLUMN_CONTROL_MIN_WIDTH`, `COLUMN_CONTROL_MAX_WIDTH`, `COLUMN_CONTROL_CHROME_WIDTH`,
/// `COLUMN_CHARACTER_WIDTH` (`DataGridFilterBuilder.vue:19-22`).
const COLUMN_MIN_WIDTH: f32 = 88.;
const COLUMN_MAX_WIDTH: f32 = 178.;
const COLUMN_CHROME_WIDTH: f32 = 40.;
const COLUMN_CHARACTER_WIDTH: f32 = 6.5;
/// The mode select column and the value column (`grid-cols-[18px_..._92px_..._auto]`).
const MODE_WIDTH: f32 = 92.;
const VALUE_WIDTH: f32 = 178.;
const GRIP_WIDTH: f32 = 18.;
/// `gap-1.5`.
const GAP: f32 = 6.;
/// `VALUE_SHORTCUT_HINT_STORAGE_KEY` and its limits (`DataGridFilterBuilder.vue:15-17`).
pub const HINT_STORAGE_KEY: &str = "dbx-filter-builder-value-shortcut-hint-days";
pub const HINT_MAX_DAYS: usize = 3;
pub const HINT_MAX_PER_DAY: u64 = 2;
/// The select list's `max-h-72`.
const SELECT_MAX_HEIGHT: f32 = 288.;

/// `columnNameDisplayUnits`: a character above U+00FF counts twice.
pub fn column_name_units(name: &str) -> usize {
    name.chars().map(|ch| if u32::from(ch) > 0xff { 2 } else { 1 }).sum()
}

/// `--filter-builder-column-width` (`DataGridFilterBuilder.vue:84-91`).
pub fn column_control_width(columns: &[String]) -> f32 {
    let longest = columns.iter().map(|name| column_name_units(name)).max().unwrap_or(0) as f32;
    (longest * COLUMN_CHARACTER_WIDTH + COLUMN_CHROME_WIDTH).ceil().clamp(COLUMN_MIN_WIDTH, COLUMN_MAX_WIDTH)
}

/// `resolveDataGridFilterRuleDropPlacement` (`lib/dataGrid/dataGridFilterRuleDrag.ts`): the rule
/// the drop line sits before (or after the last one) and the index the dragged rule moves to.
/// `bounds` are `(id, top, bottom)`.
pub fn drop_placement(
    rule_ids: &[String],
    dragging: &str,
    bounds: &[(String, f32, f32)],
    y: f32,
) -> Option<(String, bool, usize)> {
    let remaining: Vec<&String> = rule_ids.iter().filter(|id| id.as_str() != dragging).collect();
    let bounded: Vec<(usize, &String, f32, f32)> = remaining
        .iter()
        .enumerate()
        .filter_map(|(index, id)| {
            bounds.iter().find(|(bound, _, _)| bound == *id).map(|(_, top, bottom)| (index, *id, *top, *bottom))
        })
        .collect();
    if bounded.is_empty() {
        return None;
    }
    if let Some((index, id, _, _)) = bounded.iter().find(|(_, _, top, bottom)| y < top + (bottom - top) / 2.) {
        return Some(((*id).clone(), true, *index));
    }
    let (_, id, _, _) = bounded.last()?;
    Some(((*id).clone(), false, remaining.len()))
}

/// The value shortcut hint's day counters (`valueShortcutHintShownDays`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HintDays(pub Vec<(String, u64)>);

impl HintDays {
    /// `readValueShortcutHintShownDays`: items without a string date and a positive count go.
    pub fn from_value(value: &Value) -> Self {
        let text;
        let parsed = match value {
            Value::String(raw) => {
                text = serde_json::from_str::<Value>(raw).unwrap_or(Value::Null);
                &text
            }
            other => other,
        };
        let Some(items) = parsed.as_array() else { return Self::default() };
        Self(
            items
                .iter()
                .filter_map(|item| {
                    let date = item.get("date")?.as_str()?.to_owned();
                    let count = item.get("count")?.as_f64().filter(|count| count.is_finite() && *count > 0.)?;
                    Some((date, count as u64))
                })
                .collect(),
        )
    }

    pub fn to_value(&self) -> Value {
        Value::Array(self.0.iter().map(|(date, count)| json!({ "date": date, "count": count })).collect())
    }

    /// `focusValueRule` (`DataGridFilterBuilder.vue:481-493`): whether the hint shows for a focus
    /// on `today`, and the counters afterwards. At most 2 times a day on 3 different days.
    pub fn after_focus(&self, today: &str) -> Option<HintDays> {
        let at = self.0.iter().position(|(date, _)| date == today);
        match at {
            Some(at) if self.0[at].1 >= HINT_MAX_PER_DAY => return None,
            None if self.0.len() >= HINT_MAX_DAYS => return None,
            _ => {}
        }
        let mut next = self.0.clone();
        match at {
            Some(at) => next[at].1 += 1,
            None => next.push((today.to_owned(), 1)),
        }
        Some(HintDays(next))
    }
}

/// `currentLocalDateKey` (`YYYY-MM-DD`), here in UTC (parity-gaps.md).
pub fn date_key(unix_seconds: u64) -> String {
    let days = (unix_seconds / 86_400) as i64;
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    format!("{year:04}-{month:02}-{day:02}")
}

fn today_key() -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs());
    date_key(now)
}

/// Which field of a rule a text input feeds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Value,
    End,
    List,
}

impl DataGrid {
    // ---- open / close ----

    pub fn filter_builder_open(&self) -> bool {
        self.filters.open
    }

    /// The filter button (`handleFilterButtonClick`): opens or closes the builder. Opening makes
    /// sure there is a rule and opens the column select of the first empty one
    /// (`openFirstEmptyRuleColumnSearch`).
    pub fn toggle_filter_builder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_use_where_search() {
            return;
        }
        // `effectiveFilterBuilderOpen`'s setter ignores the button while the editor is pinned open.
        if self.filter_editor_pinned_open(cx) {
            return;
        }
        if self.filters.open {
            self.close_filter_builder(cx);
            return;
        }
        self.close_local_filter(cx);
        self.ensure_filter_rule();
        self.filters.open = true;
        self.open_first_empty_rule_column(window, cx);
        cx.notify();
    }

    pub fn close_filter_builder(&mut self, cx: &mut Context<Self>) {
        if self.filters.open {
            self.filters.open = false;
            self.filters.select = None;
            self.filters.drag = None;
            self.in_window(cx, |grid, window, cx| window.focus(&grid.focus, cx));
            cx.notify();
        }
    }

    fn open_first_empty_rule_column(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = self.filters.builder.rules.iter().find(|rule| rule.column.is_empty() && !rule.disabled);
        if let Some(rule) = first.map(|rule| rule.id.clone()) {
            self.open_rule_select(&rule, SelectKind::Column, window, cx);
        }
    }

    /// `handleColumnSelectOpen` / the mode select: one list at a time.
    fn open_rule_select(&mut self, id: &str, kind: SelectKind, window: &mut Window, cx: &mut Context<Self>) {
        if self.filters.select.as_ref().is_some_and(|(open, which)| open == id && *which == kind) {
            self.filters.select = None;
            cx.notify();
            return;
        }
        self.filters.select = Some((id.to_owned(), kind));
        if kind == SelectKind::Column {
            let selected = self.filters.builder.rules.iter().find(|rule| rule.id == id).map(|rule| rule.column.clone());
            let columns = self.filtered_filter_columns(cx);
            self.filters.active_column =
                selected.and_then(|name| columns.iter().position(|column| *column == name)).unwrap_or(0);
            let search = self.filters.column_search.clone();
            search.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
        }
        cx.notify();
    }

    /// `filteredColumns`: the columns the search keeps.
    pub fn filtered_filter_columns(&self, cx: &gpui_kit::App) -> Vec<String> {
        let query = self.filters.column_search.read(cx).value().trim().to_owned();
        self.filters
            .column_names()
            .into_iter()
            .filter(|name| query.is_empty() || matches_identifier_search(name, &query))
            .collect()
    }

    /// `updateRuleColumn`: the column changes, the search clears, the value takes the focus.
    fn choose_rule_column(&mut self, id: &str, column: String, window: &mut Window, cx: &mut Context<Self>) {
        let needs_value =
            self.filters.builder.rules.iter().find(|rule| rule.id == id).is_some_and(|rule| rule.mode.needs_value());
        self.update_filter_rule(id, |rule| rule.column = column, cx);
        self.filters.select = None;
        let search = self.filters.column_search.clone();
        search.update(cx, |input, cx| input.set_value("", window, cx));
        if needs_value {
            self.focus_rule_value(id, window, cx);
        }
    }

    /// `selectActiveColumn` (`DataGridFilterBuilder.vue:383-391`): the highlighted column of the open
    /// column list is chosen; with `add_another` a new rule follows with its list open.
    pub(super) fn pick_active_column(&mut self, add_another: bool, cx: &mut Context<Self>) {
        let Some((id, SelectKind::Column)) = self.filters.select.clone() else { return };
        let columns = self.filtered_filter_columns(cx);
        let Some(column) = columns.get(self.filters.active_column).cloned() else { return };
        // Closed at once: Enter reaches both the search box and the list's key handler.
        self.filters.select = None;
        self.in_window(cx, move |grid, window, cx| {
            grid.choose_rule_column(&id, column, window, cx);
            if add_another {
                grid.add_rule_and_open_column(window, cx);
            }
        });
    }

    fn focus_rule_value(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rule) = self.filters.builder.rules.iter().find(|rule| rule.id == id) else { return };
        let uses_list = rule.mode.uses_list();
        let Some(inputs) = self.filters.inputs.iter().find(|inputs| inputs.id == id) else { return };
        if uses_list {
            let handle = gpui_kit::Focusable::focus_handle(inputs.list.read(cx), cx);
            window.focus(&handle, cx);
        } else {
            let handle = gpui_kit::Focusable::focus_handle(inputs.value.read(cx), cx);
            window.focus(&handle, cx);
        }
    }

    /// Shift+Enter in a value (`addRuleAndOpenColumnSelect`): a new rule with its column list open.
    fn add_rule_and_open_column(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let known: Vec<String> = self.filters.builder.rules.iter().map(|rule| rule.id.clone()).collect();
        self.add_filter_rule(cx);
        let added =
            self.filters.builder.rules.iter().find(|rule| !known.contains(&rule.id)).map(|rule| rule.id.clone());
        if let Some(id) = added {
            self.open_rule_select(&id, SelectKind::Column, window, cx);
        }
    }

    // ---- rule inputs ----

    /// One value / range end / IN list input per rule, in step with the rules. Called by the render.
    pub(in crate::grid) fn ensure_rule_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.filters.builder.rules.iter().map(|rule| rule.id.clone()).collect();
        self.filters.inputs.retain(|inputs| ids.contains(&inputs.id));
        for rule in self.filters.builder.rules.clone() {
            if self.filters.inputs.iter().any(|inputs| inputs.id == rule.id) {
                continue;
            }
            let value_placeholder = t(cx, "grid.filterBuilderValue");
            let start_placeholder = t(cx, "grid.filterBuilderRangeStart");
            let end_placeholder = t(cx, "grid.filterBuilderRangeEnd");
            let list_placeholder = t(cx, "grid.filterBuilderValues");
            let (raw, raw_end) = (rule.raw_value.clone(), rule.raw_end_value.clone());
            let uses_range = rule.mode.uses_range();
            let value = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(if uses_range { start_placeholder } else { value_placeholder })
                    .default_value(raw.clone())
            });
            let end = cx.new(|cx| InputState::new(window, cx).placeholder(end_placeholder).default_value(raw_end));
            let list = cx.new(|cx| {
                TextareaState::new(window, cx).auto_grow(2, 6).placeholder(list_placeholder).default_value(raw)
            });
            let id = rule.id.clone();
            let mut subscriptions = Vec::new();
            for (field, state) in [(Field::Value, value.clone()), (Field::End, end.clone())] {
                let id = id.clone();
                subscriptions.push(cx.subscribe(&state, move |this, state, event: &InputEvent, cx| {
                    this.rule_input_event(&id, field, event, state.read(cx).value().to_string(), cx);
                }));
            }
            {
                let id = id.clone();
                subscriptions.push(cx.subscribe(&list, move |this, state, event: &InputEvent, cx| {
                    this.rule_input_event(&id, Field::List, event, state.read(cx).value().to_string(), cx);
                }));
            }
            self.filters.inputs.push(RuleInputs {
                id,
                value,
                end,
                list,
                column_bounds: Rc::default(),
                mode_bounds: Rc::default(),
                row_bounds: Rc::default(),
                _subscriptions: subscriptions,
            });
        }
    }

    /// The text of an input moved: the rule follows (`updateRule`), Enter applies, Shift+Enter adds
    /// a rule, a focus may show the shortcut hint.
    fn rule_input_event(&mut self, id: &str, field: Field, event: &InputEvent, text: String, cx: &mut Context<Self>) {
        match event {
            InputEvent::Change => {
                let current = self.filters.builder.rules.iter().find(|rule| rule.id == id).map(|rule| match field {
                    Field::End => rule.raw_end_value.clone(),
                    Field::Value | Field::List => rule.raw_value.clone(),
                });
                if current.as_deref() != Some(text.as_str()) {
                    self.update_filter_rule(
                        id,
                        |rule| match field {
                            Field::End => rule.raw_end_value = text,
                            Field::Value | Field::List => rule.raw_value = text,
                        },
                        cx,
                    );
                }
            }
            InputEvent::PressEnter { shift, .. } if field != Field::List => {
                if *shift {
                    self.in_window(cx, |grid, window, cx| grid.add_rule_and_open_column(window, cx));
                } else {
                    self.apply_structured_filters(cx);
                }
            }
            InputEvent::Focus if field != Field::List => self.focus_value_rule(id, cx),
            InputEvent::Blur if field != Field::List => {
                if self.filters.hint_rule.as_deref() == Some(id) {
                    self.filters.hint_rule = None;
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    /// `focusValueRule` (`DataGridFilterBuilder.vue:481-493`): the Shift+Enter hint under the
    /// value of a rule after the first, two times a day on three days.
    fn focus_value_rule(&mut self, id: &str, cx: &mut Context<Self>) {
        self.filters.hint_rule = None;
        let Some(index) = self.filters.builder.rules.iter().position(|rule| rule.id == id) else { return };
        let rule = &self.filters.builder.rules[index];
        if index == 0 || !rule.mode.needs_value() || rule.mode.uses_list() {
            return;
        }
        let days = cx
            .try_global::<crate::settings::SettingsStore>()
            .and_then(|store| store.raw(HINT_STORAGE_KEY))
            .map(HintDays::from_value)
            .unwrap_or_default();
        let Some(next) = days.after_focus(&today_key()) else { return };
        self.filters.hint_rule = Some(id.to_owned());
        if cx.has_global::<crate::settings::SettingsStore>() {
            use gpui_kit::BorrowAppContext as _;
            let value = next.to_value();
            let _ = cx
                .update_global::<crate::settings::SettingsStore, _>(|store, _| store.set_raw(HINT_STORAGE_KEY, value));
        }
        cx.notify();
    }

    /// The inputs show what the rules hold (a mode change clears the values).
    pub(in crate::grid) fn sync_rule_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for rule in self.filters.builder.rules.clone() {
            let Some(inputs) = self.filters.inputs.iter().find(|inputs| inputs.id == rule.id) else { continue };
            for (state, want) in [(&inputs.value, &rule.raw_value), (&inputs.end, &rule.raw_end_value)] {
                if state.read(cx).value().as_ref() != want.as_str() {
                    let want = want.clone();
                    state.update(cx, |state, cx| state.set_value(want, window, cx));
                }
            }
            if inputs.list.read(cx).value().as_ref() != rule.raw_value.as_str() {
                let want = rule.raw_value.clone();
                inputs.list.update(cx, |state, cx| state.set_value(want, window, cx));
            }
        }
    }

    // ---- drag ----

    fn start_rule_drag(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.filters.builder.rules.len() < 2 {
            return;
        }
        self.filters.drag = Some(RuleDrag { id: id.to_owned(), drop: None });
        cx.notify();
    }

    pub(in crate::grid) fn rule_drag_move(&mut self, y: f32, cx: &mut Context<Self>) {
        let Some(drag) = self.filters.drag.as_ref() else { return };
        let ids: Vec<String> = self.filters.builder.rules.iter().map(|rule| rule.id.clone()).collect();
        let bounds: Vec<(String, f32, f32)> = self
            .filters
            .inputs
            .iter()
            .map(|inputs| {
                let bounds = inputs.row_bounds.get();
                (inputs.id.clone(), f32::from(bounds.top()), f32::from(bounds.bottom()))
            })
            .collect();
        let drop = drop_placement(&ids, &drag.id, &bounds, y);
        if let Some(drag) = self.filters.drag.as_mut() {
            drag.drop = drop;
        }
        cx.notify();
    }

    pub(in crate::grid) fn rule_drag_end(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.filters.drag.take() else { return };
        if let Some((_, _, target)) = drag.drop {
            self.move_filter_rule(&drag.id, target, cx);
        }
        cx.notify();
    }

    // ---- render ----

    /// The builder popover, anchored under the filter button.
    pub(in crate::grid) fn render_filter_builder(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // The "text" view hosts the rules in the workbench under the toolbar instead (`DG:11742`).
        if !self.filters.open
            || !self.can_use_where_search()
            || crate::grid::text_filter_workbench::opens_for_view(&self.filter_editor_view(cx))
        {
            return None;
        }
        self.ensure_rule_inputs(window, cx);
        self.sync_rule_inputs(window, cx);
        let anchor = self.filters.button_bounds.get();
        let button_bounds = self.filters.button_bounds.clone();
        let viewport = window.viewport_size();
        let (muted, border, primary) = (theme.muted_foreground, theme.border, theme.primary);
        let hover = ghost_hover(theme);
        let disabled_all = !self.can_use_where_search();
        let columns = self.filters.column_names();
        let no_columns = columns.is_empty();
        let column_width = column_control_width(&columns);

        let ghost_button = |id: &'static str, height: f32| {
            h_flex()
                .id(id)
                .debug_selector(move || id.into())
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .h(ds(height))
                .px_2()
                .rounded(theme.radius_md)
                .text_size(ds(12.))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
        };

        let header = h_flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_size(ds(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(t(cx, "grid.filter")),
            )
            .child(
                ghost_button("grid-filter-clear", 24.)
                    .gap(ds(4.))
                    .on_click(cx.listener(|this, _, _, cx| this.clear_all_filters(cx)))
                    .child(icon(IconName::Trash2, 14., theme.foreground))
                    .child(t(cx, "grid.clearFilter")),
            );

        let local = self.render_local_summary(theme, cx);

        let rule_count = self.filters.builder.rules.len();
        let rules: Vec<AnyElement> =
            (0..rule_count).map(|index| self.render_rule(index, column_width, theme, cx)).collect();
        let empty = (rule_count == 0).then(|| {
            div()
                .debug_selector(|| "grid-filter-empty".into())
                .rounded(theme.radius_md)
                .border_1()
                .border_dashed()
                .border_color(border)
                .px_3()
                .py_3()
                .text_center()
                .text_size(ds(12.))
                .text_color(muted)
                .child(t(cx, "grid.filterBuilderEmpty"))
        });

        let footer = h_flex()
            .justify_between()
            .gap_2()
            .child(
                ghost_button("grid-filter-add-rule", 28.)
                    .gap(ds(4.))
                    .when(no_columns || disabled_all, |button| button.opacity(0.5).cursor_default())
                    .when(!no_columns && !disabled_all, |button| {
                        button.on_click(cx.listener(|this, _, _, cx| this.add_filter_rule(cx)))
                    })
                    .child(icon(IconName::Plus, 14., theme.foreground))
                    .child(t(cx, "grid.filterBuilderAddRule")),
            )
            .child(
                h_flex()
                    .gap(ds(6.))
                    .child(
                        ghost_button("grid-filter-reset", 28.)
                            .on_click(cx.listener(|this, _, _, cx| this.reset_structured_filters(cx)))
                            .child(t(cx, "grid.resetFilterBuilder")),
                    )
                    .child(
                        ghost_button("grid-filter-apply", 28.)
                            .px_3()
                            .bg(primary)
                            .text_color(theme.primary_foreground)
                            .hover(move |style| style.bg(with_opacity(primary, 0.9)))
                            .on_click(cx.listener(|this, _, _, cx| this.apply_structured_filters(cx)))
                            .child(t(cx, "grid.applyFilter")),
                    ),
            );

        let dragging = self.filters.drag.is_some();
        let drag_listeners = dragging.then(|| {
            let grid = cx.weak_entity();
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let on_move = grid.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble {
                            let _ = on_move.update(cx, |this, cx| this.rule_drag_move(f32::from(event.position.y), cx));
                        }
                    });
                    let on_up = grid.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                            let _ = on_up.update(cx, |this, cx| this.rule_drag_end(cx));
                        }
                    });
                },
            )
            .absolute()
            .size_0()
        });

        let body = popover_surface(theme)
            .id("grid-filter-builder")
            .debug_selector(|| "grid-filter-builder".into())
            .w_auto()
            .max_w(viewport.width - ds_px(16., window))
            .max_h(viewport.height - anchor.bottom() - ds_px(16., window))
            .overflow_y_scroll()
            .p(ds(10.))
            .flex()
            .flex_col()
            .gap_2()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    if this.filters.select.take().is_none() {
                        this.close_filter_builder(cx);
                    }
                    cx.notify();
                }
                cx.stop_propagation();
            }))
            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                // A press on the filter button is the button's own (it toggles).
                if !button_bounds.get().contains(&event.position) && this.filters.select.is_none() {
                    this.close_filter_builder(cx);
                }
            }))
            .child(header)
            .children(local)
            .child(
                v_flex()
                    .id("grid-filter-rules")
                    .debug_selector(|| "grid-filter-rules".into())
                    .relative()
                    .gap(ds(GAP))
                    .children(rules)
                    .children(empty),
            )
            .child(footer);

        let select = self.render_rule_select(window, theme, cx);
        Some(
            deferred(
                anchored()
                    .position(point(anchor.left(), anchor.bottom() + ds_px(4., window)))
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(ds_px(8., window))
                    .child(div().child(body).children(drag_listeners)),
            )
            .with_priority(1)
            .into_any_element(),
        )
        .map(|popover| div().child(popover).children(select).into_any_element())
    }

    /// The block of the active in-grid value filters (`QC:183-202`).
    fn render_local_summary(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.has_local_column_filters() && self.filters.server.is_empty() {
            return None;
        }
        // `hasLocalColumnFilters` covers the in-grid ones; the database ones list with them.
        let summaries = self.local_filter_summaries(cx);
        let count = self.local_filter_count();
        let (primary, muted, foreground) = (theme.primary, theme.muted_foreground, theme.foreground);
        let hover = ghost_hover(theme);
        let rows: Vec<AnyElement> = summaries
            .into_iter()
            .map(|summary| {
                let column = summary.column;
                let values = summary.values.join(", ");
                h_flex()
                    .debug_selector(move || format!("grid-filter-summary-{column}"))
                    .items_center()
                    .gap(ds(6.))
                    .rounded(ds(4.))
                    .border_1()
                    .border_color(with_opacity(primary, 0.1))
                    .bg(with_opacity(theme.background, 0.7))
                    .px_2()
                    .py(ds(2.))
                    .text_size(ds(12.))
                    .child(
                        div()
                            .w(ds(100.))
                            .flex_shrink_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(foreground)
                            .child(summary.column_name.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("Menlo")
                            .text_color(muted)
                            .child(values)
                            .children((summary.hidden_value_count > 0).then(|| {
                                t_args(
                                    cx,
                                    "grid.localFilterMoreValues",
                                    &[("count", &summary.hidden_value_count.to_string())],
                                )
                            })),
                    )
                    .child(
                        div()
                            .id(("grid-filter-summary-clear", column))
                            .debug_selector(move || format!("grid-filter-summary-clear-{column}"))
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(ds(20.))
                            .rounded(ds(4.))
                            .cursor_pointer()
                            .text_color(muted)
                            .hover(move |style| style.bg(hover))
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.clear_local_filter(Some(column), true, cx)),
                            )
                            .child(icon(IconName::X, 14., muted)),
                    )
                    .into_any_element()
            })
            .collect();
        Some(
            v_flex()
                .debug_selector(|| "grid-filter-local".into())
                .gap(ds(6.))
                .rounded(theme.radius_md)
                .border_1()
                .border_color(with_opacity(primary, 0.2))
                .bg(with_opacity(primary, 0.05))
                .px_2()
                .py(ds(6.))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            h_flex()
                                .min_w_0()
                                .items_center()
                                .gap_2()
                                .text_size(ds(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(primary)
                                .child(icon(IconName::Funnel, 14., primary))
                                .child(div().truncate().child(t_args(
                                    cx,
                                    "grid.localFiltersActive",
                                    &[("count", &count.to_string())],
                                ))),
                        )
                        .child(
                            h_flex()
                                .id("grid-filter-local-clear")
                                .debug_selector(|| "grid-filter-local-clear".into())
                                .flex_shrink_0()
                                .items_center()
                                .gap(ds(4.))
                                .h(ds(24.))
                                .px_2()
                                .rounded(theme.radius_md)
                                .text_size(ds(12.))
                                .cursor_pointer()
                                .hover(move |style| style.bg(hover))
                                .on_click(cx.listener(|this, _, _, cx| this.clear_local_filter(None, true, cx)))
                                .child(icon(IconName::X, 14., foreground))
                                .child(t(cx, "grid.clearLocalFiltersShort")),
                        ),
                )
                .child(v_flex().gap(ds(2.)).children(rows))
                .into_any_element(),
        )
    }

    /// One rule row (`DataGridFilterBuilder.vue:508-726`, layout popover).
    pub(in crate::grid) fn render_rule(
        &mut self,
        index: usize,
        column_width: f32,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rule = self.filters.builder.rules[index].clone();
        let id = rule.id.clone();
        let (muted, border, foreground) = (theme.muted_foreground, theme.border, theme.foreground);
        let hover = ghost_hover(theme);
        let disabled = rule.disabled;
        let rule_count = self.filters.builder.rules.len();
        let Some(inputs) = self.filters.inputs.iter().find(|inputs| inputs.id == id) else {
            return div().into_any_element();
        };
        let (column_bounds, mode_bounds, row_bounds) =
            (inputs.column_bounds.clone(), inputs.mode_bounds.clone(), inputs.row_bounds.clone());
        let (value_input, end_input, list_input) = (inputs.value.clone(), inputs.end.clone(), inputs.list.clone());
        let expanded = rule.mode.uses_list() || rule.mode.uses_range();
        let dragging = self.filters.drag.as_ref().is_some_and(|drag| drag.id == id);
        let drop_line = self
            .filters
            .drag
            .as_ref()
            .and_then(|drag| drag.drop.as_ref())
            .filter(|(target, _, _)| *target == id)
            .map(|(_, before, _)| *before);
        let inner_width = column_width + MODE_WIDTH + VALUE_WIDTH + 2. * GAP;

        let select_trigger = |kind: SelectKind,
                              label: SharedString,
                              placeholder: bool,
                              bounds: Rc<Cell<gpui_kit::Bounds<gpui_kit::Pixels>>>| {
            let rule_id = id.clone();
            let selector = match kind {
                SelectKind::Column => "grid-filter-column",
                SelectKind::Mode => "grid-filter-mode",
            };
            h_flex()
                .id(SharedString::from(format!("{selector}-{index}")))
                .debug_selector(move || format!("{selector}-{index}"))
                .relative()
                .w(ds(match kind {
                    SelectKind::Column => column_width,
                    SelectKind::Mode => MODE_WIDTH,
                }))
                .flex_shrink_0()
                .h(ds(28.))
                .items_center()
                .justify_between()
                .gap_1()
                .px_2()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(border)
                .text_size(ds(12.))
                .when(placeholder, |trigger| trigger.text_color(muted))
                .when(disabled, |trigger| trigger.opacity(0.5))
                .when(!disabled, |trigger| {
                    trigger.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
                        this.open_rule_select(&rule_id, kind, window, cx);
                    }))
                })
                .child(bounds_probe(&bounds))
                .child(div().min_w_0().flex_1().truncate().child(label))
                .child(icon(IconName::ChevronDown, 14., muted))
        };
        let column_label: SharedString =
            if rule.column.is_empty() { t(cx, "grid.filterBuilderColumn") } else { rule.column.clone().into() };
        let mode_label = t(cx, rule.mode.label_key());

        let icon_button = |selector: &'static str, glyph: IconName, enabled: bool| {
            div()
                .id(SharedString::from(format!("{selector}-{index}")))
                .debug_selector(move || format!("{selector}-{index}"))
                .flex()
                .items_center()
                .justify_center()
                .size(ds(28.))
                .flex_shrink_0()
                .rounded(theme.radius_md)
                .text_color(foreground)
                .when(enabled, |button| button.cursor_pointer().hover(move |style| style.bg(hover)))
                .when(!enabled, |button| button.opacity(0.5))
                .child(icon(glyph, 14., foreground))
        };
        let apply_only_busy = self.filters.applying_only;
        let apply_only_id = id.clone();
        let toggle_id = id.clone();
        let remove_id = id.clone();
        let actions = h_flex()
            .flex_shrink_0()
            .gap(ds(2.))
            .items_center()
            .child(icon_button("grid-filter-apply-only", IconName::Focus, !apply_only_busy).when(
                !apply_only_busy,
                |button| {
                    button.on_click(
                        cx.listener(move |this, _, _, cx| this.apply_only_structured_filter(&apply_only_id, cx)),
                    )
                },
            ))
            .child(
                icon_button("grid-filter-toggle", if disabled { IconName::EyeOff } else { IconName::Eye }, true)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_filter_rule(&toggle_id, |rule| rule.disabled = !rule.disabled, cx)
                    })),
            )
            .child(icon_button("grid-filter-remove", IconName::X, rule_count > 1).when(rule_count > 1, |button| {
                button.on_click(cx.listener(move |this, _, _, cx| this.remove_filter_rule(&remove_id, cx)))
            }));

        let grip_id = id.clone();
        let grip_enabled = rule_count > 1 && !disabled_rules_all(&self.filters.builder.rules);
        let grip = div()
            .id(SharedString::from(format!("grid-filter-grip-{index}")))
            .debug_selector(move || format!("grid-filter-grip-{index}"))
            .flex()
            .items_center()
            .justify_center()
            .w(ds(GRIP_WIDTH))
            .h(ds(24.))
            .flex_shrink_0()
            .text_color(with_opacity(muted, 0.7))
            .map(|grip| {
                if grip_enabled {
                    grip.cursor(CursorStyle::OpenHand).hover(move |style| style.text_color(foreground)).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.start_rule_drag(&grip_id, cx);
                            cx.stop_propagation();
                        }),
                    )
                } else {
                    grip.opacity(0.3)
                }
            })
            .child(icon(IconName::GripVertical, 14., muted));

        let text_input = |state: &gpui_kit::Entity<InputState>, width: Option<f32>| {
            div()
                .when_some(width, |el, width| el.w(ds(width)).flex_shrink_0())
                .when(width.is_none(), |el| el.flex_1().min_w_0())
                .h(ds(28.))
                .text_size(ds(12.))
                .when(disabled, |el| el.opacity(0.5))
                .child(Input::new(state).disabled(disabled).h(ds(28.)))
        };
        let value_slot: AnyElement = if !rule.mode.needs_value() {
            h_flex()
                .debug_selector(move || format!("grid-filter-no-value-{index}"))
                .w(ds(VALUE_WIDTH))
                .flex_shrink_0()
                .h(ds(28.))
                .items_center()
                .px_2()
                .rounded(theme.radius_md)
                .border_1()
                .border_dashed()
                .border_color(border)
                .text_size(ds(12.))
                .text_color(muted)
                .child(t(cx, "grid.filterBuilderNoValue"))
                .into_any_element()
        } else if expanded {
            div().w(ds(VALUE_WIDTH)).flex_shrink_0().into_any_element()
        } else {
            div()
                .debug_selector(move || format!("grid-filter-value-{index}"))
                .child(text_input(&value_input, Some(VALUE_WIDTH)))
                .into_any_element()
        };

        let expanded_row = expanded.then(|| {
            let content: AnyElement = if rule.mode.uses_range() {
                h_flex()
                    .debug_selector(move || format!("grid-filter-range-{index}"))
                    .gap(ds(GAP))
                    .w(ds(inner_width))
                    .child(text_input(&value_input, None))
                    .child(text_input(&end_input, None))
                    .into_any_element()
            } else {
                let apply_id = id.clone();
                div()
                    .debug_selector(move || format!("grid-filter-list-{index}"))
                    .w(ds(inner_width))
                    .text_size(ds(12.))
                    .when(disabled, |el| el.opacity(0.5))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        // `@keydown.ctrl.enter` / `.meta.enter` apply (a plain Enter is a new line).
                        if event.keystroke.key == "enter"
                            && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform)
                        {
                            let _ = &apply_id;
                            this.apply_structured_filters(cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(Textarea::new(&list_input).disabled(disabled))
                    .into_any_element()
            };
            h_flex().gap(ds(GAP)).child(div().w(ds(GRIP_WIDTH)).flex_shrink_0()).child(content)
        });
        let hint = (self.filters.hint_rule.as_deref() == Some(id.as_str()) && !expanded).then(|| {
            h_flex()
                .gap(ds(GAP))
                .child(div().w(ds(GRIP_WIDTH + column_width + MODE_WIDTH + 2. * GAP)).flex_shrink_0())
                .child(
                    div()
                        .debug_selector(|| "grid-filter-hint".into())
                        .text_size(ds(11.))
                        .line_height(ds(11.))
                        .text_color(muted)
                        .child(t(cx, "grid.filterBuilderValueShortcutHint")),
                )
        });
        let conjunction = (index > 0).then(|| {
            let conj_id = id.clone();
            let label = rule.conjunction.as_str();
            h_flex().justify_center().child(
                div()
                    .id(SharedString::from(format!("grid-filter-conjunction-{index}")))
                    .debug_selector(move || format!("grid-filter-conjunction-{index}"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(ds(20.))
                    .px_2()
                    .rounded(theme.radius_md)
                    .text_size(ds(11.))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_filter_rule(&conj_id, |rule| rule.conjunction = rule.conjunction.toggled(), cx)
                    }))
                    .child(label),
            )
        });

        v_flex()
            .gap(ds(GAP))
            .children(conjunction)
            .child(
                v_flex()
                    .id(SharedString::from(format!("grid-filter-rule-{index}")))
                    .debug_selector(move || format!("grid-filter-rule-{index}"))
                    .relative()
                    .gap(ds(2.))
                    .child(bounds_probe(&row_bounds))
                    .when(dragging, |row| row.opacity(0.45))
                    .children(drop_line.map(|before| {
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .h(ds(2.))
                            .bg(theme.primary)
                            .when(before, |line| line.top(ds(-4.)))
                            .when(!before, |line| line.bottom(ds(-4.)))
                    }))
                    .child(
                        h_flex()
                            .gap(ds(GAP))
                            .items_center()
                            .child(grip)
                            .child(select_trigger(
                                SelectKind::Column,
                                column_label,
                                rule.column.is_empty(),
                                column_bounds,
                            ))
                            .child(select_trigger(SelectKind::Mode, mode_label, false, mode_bounds))
                            .child(value_slot)
                            .child(actions),
                    )
                    .children(expanded_row)
                    .children(hint),
            )
            .into_any_element()
    }

    /// The open select of a rule: the column list with its search box, or the mode list.
    pub(in crate::grid) fn render_rule_select(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (rule_id, kind) = self.filters.select.clone()?;
        let rule = self.filters.builder.rules.iter().find(|rule| rule.id == rule_id)?.clone();
        let inputs = self.filters.inputs.iter().find(|inputs| inputs.id == rule_id)?;
        let viewport = window.viewport_size();
        let (muted, border, accent) = (theme.muted_foreground, theme.border, theme.accent);
        let (bounds, selector) = match kind {
            SelectKind::Column => (inputs.column_bounds.get(), "grid-filter-column-list"),
            SelectKind::Mode => (inputs.mode_bounds.get(), "grid-filter-mode-list"),
        };
        let active = self.filters.active_column;
        let rows: Vec<AnyElement> = match kind {
            SelectKind::Column => {
                let columns = self.filtered_filter_columns(cx);
                let mut rows: Vec<AnyElement> = columns
                    .iter()
                    .enumerate()
                    .map(|(position, name)| {
                        let (rule_id, name_owned) = (rule_id.clone(), name.clone());
                        let selected = *name == rule.column;
                        h_flex()
                            .id(("grid-filter-column-option", position))
                            .debug_selector(move || format!("grid-filter-column-option-{position}"))
                            .w_full()
                            .items_center()
                            .justify_between()
                            .px_2()
                            .py(ds(6.))
                            .text_size(ds(12.))
                            .cursor_pointer()
                            .when(active == position, |row| row.bg(accent).text_color(theme.accent_foreground))
                            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                if this.filters.active_column != position {
                                    this.filters.active_column = position;
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_rule_column(&rule_id, name_owned.clone(), window, cx)
                            }))
                            .child(div().min_w_0().truncate().child(name.clone()))
                            .children(selected.then(|| icon(IconName::Check, 14., muted)))
                            .into_any_element()
                    })
                    .collect();
                if columns.is_empty() {
                    rows.push(
                        div()
                            .debug_selector(|| "grid-filter-no-columns".into())
                            .px_2()
                            .py_2()
                            .text_size(ds(12.))
                            .text_color(muted)
                            .child(t(cx, "grid.filterBuilderNoMatchingColumns"))
                            .into_any_element(),
                    );
                }
                rows
            }
            SelectKind::Mode => {
                let db = self.rule_mode_db();
                MODE_OPTIONS
                    .iter()
                    .enumerate()
                    .map(|(position, mode)| {
                        let (rule_id, mode) = (rule_id.clone(), *mode);
                        let selected = mode == rule.mode;
                        h_flex()
                            .id(("grid-filter-mode-option", position))
                            .debug_selector(move || format!("grid-filter-mode-option-{position}"))
                            .w_full()
                            .items_center()
                            .justify_between()
                            .px_2()
                            .py(ds(6.))
                            .text_size(ds(12.))
                            .when(mode.supported_for(db), |row| {
                                row.cursor_pointer().hover(move |style| style.bg(accent)).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.update_filter_rule(&rule_id, |rule| rule.mode = mode, cx);
                                        this.filters.select = None;
                                    },
                                ))
                            })
                            .child(div().min_w_0().truncate().child(t(cx, mode.label_key())))
                            .children(selected.then(|| icon(IconName::Check, 14., muted)))
                            .into_any_element()
                    })
                    .collect()
            }
        };
        let search = (kind == SelectKind::Column).then(|| {
            h_flex()
                .debug_selector(|| "grid-filter-column-search".into())
                .items_center()
                .gap(ds(6.))
                .px_2()
                .py(ds(6.))
                .border_b_1()
                .border_color(border)
                .bg(theme.popover)
                .child(icon(IconName::Search, 14., muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(ds(28.))
                        .text_size(ds(12.))
                        .child(Input::new(&self.filters.column_search).appearance(true).h(ds(28.))),
                )
        });
        // Design px (R1): the measured trigger width over the UI scale.
        let width = (f32::from(bounds.size.width) / rem_scale(cx)).max(120.);

        let card = capture_list_keys(
            popover_surface(theme).id(selector).debug_selector(move || selector.into()),
            cx,
            move |this: &mut DataGrid, key: ListKey, _, cx| {
                if this.filters.select.as_ref().is_none_or(|(_, kind)| *kind != SelectKind::Column) {
                    return false;
                }
                let total = this.filtered_filter_columns(cx).len();
                match key {
                    ListKey::Up | ListKey::Down if total > 0 => {
                        let step = if key == ListKey::Down { 1 } else { total - 1 };
                        this.filters.active_column = (this.filters.active_column + step) % total;
                        cx.notify();
                        true
                    }
                    _ => false,
                }
            },
        )
        .min_w(ds(width))
        .max_w(viewport.width - ds_px(16., window))
        .shadow(shadow_md(cx))
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            match event.keystroke.key.as_str() {
                "escape" => {
                    this.filters.select = None;
                    cx.notify();
                }
                // `selectActiveColumn`: Enter picks the highlighted column, Shift+Enter also adds a rule.
                "enter" => {
                    let _ = window;
                    this.pick_active_column(event.keystroke.modifiers.shift, cx);
                }
                _ => {}
            }
            cx.stop_propagation();
        }))
        .children(search)
        .child(v_flex().id("grid-filter-select-rows").max_h(ds(SELECT_MAX_HEIGHT)).overflow_y_scroll().children(rows));
        Some(
            deferred(
                anchored()
                    .position(point(bounds.left(), bounds.bottom() + ds_px(4., window)))
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(ds_px(8., window))
                    .child(
                        // A press outside the list closes it.
                        div()
                            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                if !bounds.contains(&event.position) {
                                    this.filters.select = None;
                                    cx.notify();
                                }
                            }))
                            .child(card),
                    ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn rule_mode_db(&self) -> Option<dbx_core::models::connection::DatabaseType> {
        self.filters.setup.as_ref().and_then(|setup| setup.db_type).or(self.meta.db_type)
    }
}

fn disabled_rules_all(rules: &[super::rules::FilterRule]) -> bool {
    !rules.is_empty() && rules.iter().all(|rule| rule.disabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_width_follows_the_longest_name() {
        assert_eq!(column_control_width(&[]), 88.);
        assert_eq!(column_control_width(&["id".to_owned()]), 88.);
        // 10 ASCII characters: 10 * 6.5 + 40 = 105.
        assert_eq!(column_control_width(&["abcdefghij".to_owned()]), 105.);
        // Wide characters count twice; the width stops at 178.
        assert_eq!(column_name_units("日本"), 4);
        assert_eq!(column_control_width(&["x".repeat(60)]), 178.);
    }

    #[test]
    fn drop_line_follows_the_pointer() {
        let ids: Vec<String> = ["a", "b", "c"].map(str::to_owned).to_vec();
        let bounds: Vec<(String, f32, f32)> =
            vec![("a".into(), 0., 20.), ("b".into(), 30., 50.), ("c".into(), 60., 80.)];
        // Dragging b: above a's midpoint drops before a at 0; below c's midpoint drops after c.
        assert_eq!(drop_placement(&ids, "b", &bounds, 5.), Some(("a".into(), true, 0)));
        assert_eq!(drop_placement(&ids, "b", &bounds, 75.), Some(("c".into(), false, 2)));
        assert_eq!(drop_placement(&ids, "b", &bounds, 65.), Some(("c".into(), true, 1)));
        assert_eq!(drop_placement(&["a".to_owned()], "a", &bounds, 5.), None);
    }

    #[test]
    fn hint_shows_twice_a_day_on_three_days() {
        let days = HintDays::default();
        let day1 = days.after_focus("2026-11-11").expect("first");
        let day1 = day1.after_focus("2026-11-11").expect("second");
        assert_eq!(day1.after_focus("2026-11-11"), None, "two a day");
        let more = day1.after_focus("2026-11-12").unwrap().after_focus("2026-11-13").unwrap();
        assert_eq!(more.0.len(), 3);
        assert_eq!(more.after_focus("2026-11-14"), None, "three days");
        assert!(more.after_focus("2026-11-13").is_some(), "a known day still has room");
    }

    #[test]
    fn hint_days_read_like_vue() {
        let parsed = HintDays::from_value(
            &json!([{"date": "d", "count": 1}, {"date": 1, "count": 1}, {"date": "e", "count": 0}]),
        );
        assert_eq!(parsed.0, [("d".to_owned(), 1)]);
        assert_eq!(HintDays::from_value(&json!("not json")), HintDays::default());
        assert_eq!(date_key(0), "1970-01-01");
        assert_eq!(date_key(1_794_355_200), "2026-11-11");
    }
}
