//! The inline cell editors (P2.6 Task 5): the single-line input, the temporal text input (R6),
//! the expanded multi-line editor and the dropdown of boolean and enum cells. They occupy the cell
//! rect at the grid's font size (13 px), as `DataGrid.vue`'s cell overlay does (`DG:12641-12700`).
//!
//! The editors are entities the grid creates in `begin_edit`; the delegate draws them inside the
//! edited cell. The keys of the text editors are taken at the wrapper in the capture phase (Enter /
//! Mod+Enter commit, Escape cancels, Tab commits like the blur it causes), so the grid's own
//! handlers never see them. Every callback reaches the grid through a weak handle outside any
//! entity update, so a commit can read the editor without a double borrow.

use crate::workspace::metrics::{ds, ds_px_cx};
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    anchored, canvas, deferred, div, point, px, svg, AnyElement, App, AppContext as _, Bounds, Context, Entity,
    FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, Render, SharedString, Styled, WeakEntity, Window,
};

use super::temporal::{
    step_temporal_input_value, temporal_now_text_current, temporal_popover_fields, TemporalConfig, TemporalPart,
    POPOVER_NULL_TEXT,
};
use crate::grid::DataGrid;
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};

/// `leading-[18px]` of the expanded textarea.
const EXPANDED_LINE_HEIGHT: f32 = 18.;
/// `py-1` + the 1 px border, top and bottom.
const EXPANDED_CHROME: f32 = 10.;
/// `horizontalInset` (`DG:9872`).
const EXPANDED_INSET: f32 = 7.;
/// `EnumCellEditor` list rows: `min-h-7`.
const CHOICE_ROW_HEIGHT: f32 = 28.;
/// `min-w-[120px]`.
const CHOICE_MIN_WIDTH: f32 = 120.;

/// The window rects of the open editor (the cell part and a popup), so a press inside them is
/// left to the editor (`@mousedown.stop` on the overlay, `DG:12640`).
#[derive(Clone, Default)]
pub struct EditorBounds {
    pub cell: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub popup: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Set in the prepaint of the edited cell's editor this frame; the grid's keeper reads and
    /// resets it right after the table's rows (B2, see [`render_kept_cell_editor`]).
    pub drawn: Rc<Cell<bool>>,
}

impl EditorBounds {
    /// A zero-size probe drawn with the editor inside its cell: it marks the editor as drawn
    /// during prepaint (a layout-only measuring pass of the row list does not count).
    pub fn drawn_probe(&self) -> impl IntoElement {
        let drawn = self.drawn.clone();
        canvas(move |_, _, _| drawn.set(true), |_, _, _, _| {}).absolute().size_0()
    }

    pub fn contains(&self, position: gpui_kit::Point<Pixels>) -> bool {
        [self.cell.get(), self.popup.get()].into_iter().flatten().any(|bounds| bounds.contains(&position))
    }

    pub fn clear(&self) {
        self.cell.set(None);
        self.popup.set(None);
    }
}

fn probe(cell: &Rc<Cell<Option<Bounds<Pixels>>>>) -> impl IntoElement {
    let cell = cell.clone();
    canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {}).absolute().size_full()
}

/// The picker of a temporal cell editor (`TemporalCellEditor.vue` popover): the column's editor
/// config and whether the popover is open (`open`).
#[derive(Clone)]
pub struct TemporalPicker {
    pub config: TemporalConfig,
    pub open: Rc<Cell<bool>>,
}

/// The editor of the cell being edited.
#[derive(Clone)]
pub enum CellEditor {
    /// The input; temporal cells use it too, with the `NULL` placeholder and the picker (R6).
    Text { input: Entity<InputState>, temporal: Option<TemporalPicker> },
    /// The expanded `textarea`.
    Expanded(Entity<TextareaState>),
    /// `EnumCellEditor` (boolean and enum cells).
    Choice(Entity<ChoiceEditor>),
}

impl CellEditor {
    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            CellEditor::Text { input, .. } => input.read(cx).focus_handle(cx),
            CellEditor::Expanded(input) => input.read(cx).focus_handle(cx),
            CellEditor::Choice(choice) => choice.read(cx).focus.clone(),
        }
    }

    /// `editValue`: the text the commit coerces.
    pub fn text(&self, cx: &App) -> String {
        match self {
            CellEditor::Text { input, .. } => input.read(cx).value().to_string(),
            CellEditor::Expanded(input) => input.read(cx).value().to_string(),
            CellEditor::Choice(choice) => choice.read(cx).value.clone(),
        }
    }

    pub fn focus(&self, select_all: bool, window: &mut Window, cx: &mut App) {
        match self {
            CellEditor::Text { input, .. } => input.update(cx, |state, cx| {
                state.focus(window, cx);
                if select_all {
                    state.select_all(window, cx);
                }
            }),
            CellEditor::Expanded(input) => input.update(cx, |state, cx| {
                state.focus(window, cx);
                if select_all {
                    state.select_all(window, cx);
                }
            }),
            CellEditor::Choice(choice) => {
                let handle = choice.read(cx).focus.clone();
                window.focus(&handle, cx);
            }
        }
    }

    pub fn debug_kind(&self) -> &'static str {
        match self {
            CellEditor::Text { temporal: Some(_), .. } => "temporal",
            CellEditor::Text { .. } => "text",
            CellEditor::Expanded(_) => "expanded",
            CellEditor::Choice(_) => "choice",
        }
    }
}

/// A new single-line editor holding `text` (`startEdit` sets `editValue`).
pub fn text_editor(text: &str, temporal: Option<TemporalConfig>, window: &mut Window, cx: &mut App) -> CellEditor {
    let text = text.to_owned();
    let input = cx.new(|cx| {
        let mut state = InputState::new(window, cx);
        if temporal.is_some() {
            // `placeholder="NULL"` (`TemporalCellEditor.vue:296`).
            state = state.placeholder("NULL");
        }
        state.set_value(text, window, cx);
        state
    });
    let temporal = temporal.map(|config| TemporalPicker { config, open: Rc::new(Cell::new(false)) });
    CellEditor::Text { input, temporal }
}

/// A new expanded editor holding `text`.
pub fn expanded_editor(text: &str, window: &mut Window, cx: &mut App) -> CellEditor {
    let text = text.to_owned();
    let input = cx.new(|cx| {
        let mut state = TextareaState::new(window, cx);
        state.set_value(text, window, cx);
        state
    });
    CellEditor::Expanded(input)
}

/// A new dropdown editor (`EnumCellEditor`).
pub fn choice_editor(
    values: Vec<String>,
    nullable: bool,
    initial_null: bool,
    value: String,
    grid: WeakEntity<DataGrid>,
    bounds: EditorBounds,
    cx: &mut App,
) -> CellEditor {
    let choice =
        cx.new(|cx| ChoiceEditor { values, nullable, initial_null, value, focus: cx.focus_handle(), grid, bounds });
    CellEditor::Choice(choice)
}

/// `EnumCellEditor.vue`: a trigger over the cell and the open list under it.
pub struct ChoiceEditor {
    pub values: Vec<String>,
    pub nullable: bool,
    pub initial_null: bool,
    /// `modelValue`.
    pub value: String,
    focus: FocusHandle,
    grid: WeakEntity<DataGrid>,
    bounds: EditorBounds,
}

/// What a choice commits: `Some(None)` = the NULL row, `Some(Some(v))` = a value row, `None` =
/// Enter (commit the current `editValue`).
pub type ChoicePick = Option<Option<String>>;

/// `displayValue` (`EnumCellEditor.vue:39-42`).
pub fn choice_display_value(value: &str, initial_null: bool, null_label: &str) -> String {
    if initial_null && value.is_empty() {
        return null_label.to_owned();
    }
    if value.is_empty() {
        "''".to_owned()
    } else {
        value.to_owned()
    }
}

impl ChoiceEditor {
    pub fn render_rows(&self, theme: &DbxTheme, cx: &App) -> Vec<AnyElement> {
        let grid = self.grid.clone();
        let (accent, accent_fg, muted) = (theme.accent, theme.accent_foreground, theme.muted_foreground);
        let pick = move |pick: Option<String>| {
            let grid = grid.clone();
            move |_: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                let pick = pick.clone();
                let _ = grid.update(cx, |grid, cx| grid.commit_choice(Some(pick), window, cx));
            }
        };
        let row = |id: SharedString, selected: bool| {
            let selector = id.to_string();
            div()
                .debug_selector(move || selector.clone())
                .id(id)
                .flex()
                .w_full()
                .min_h(ds(CHOICE_ROW_HEIGHT))
                .items_center()
                .rounded(ds(2.))
                .px(ds(8.))
                .py(ds(4.))
                .text_xs()
                .cursor_pointer()
                .when(selected, |row| row.bg(accent).text_color(accent_fg))
                .hover(move |style| style.bg(accent).text_color(accent_fg))
        };
        let mut rows = Vec::new();
        if self.nullable {
            rows.push(
                row("grid-editor-choice-null".into(), self.initial_null)
                    .italic()
                    .text_color(muted)
                    .on_mouse_down(MouseButton::Left, pick(None))
                    .child(crate::i18n::t(cx, "grid.nullValue"))
                    .into_any_element(),
            );
        }
        for (index, value) in self.values.iter().enumerate() {
            let selected = self.value == *value && !(self.initial_null && value.is_empty());
            let mut item = row(SharedString::from(format!("grid-editor-choice-{index}")), selected)
                .on_mouse_down(MouseButton::Left, pick(Some(value.clone())));
            item = if value.is_empty() {
                item.child(div().font_family("Menlo").child("''"))
                    .child(div().ml(ds(8.)).text_color(muted).child(crate::i18n::t(cx, "grid.emptyStringValue")))
            } else {
                item.child(value.clone())
            };
            rows.push(item.into_any_element());
        }
        rows
    }
}

impl Render for ChoiceEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let display = choice_display_value(&self.value, self.initial_null, &crate::i18n::t(cx, "grid.nullValue"));
        let grid = self.grid.clone();
        let rows = self.render_rows(&theme, cx);
        div()
            .id("grid-editor-choice")
            .track_focus(&self.focus)
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .gap_1()
            .border_2()
            .border_color(theme.primary)
            .bg(theme.background)
            .px(ds(10.))
            .text_xs()
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                // `onKeydown` (`EnumCellEditor.vue:62-71`).
                let commit = match event.keystroke.key.as_str() {
                    "enter" => true,
                    "escape" => false,
                    _ => return,
                };
                cx.stop_propagation();
                let _ = grid.update(cx, |grid, cx| {
                    if commit {
                        grid.commit_choice(None, window, cx);
                    } else {
                        grid.cancel_edit_in(window, cx);
                    }
                });
            })
            .child(div().min_w_0().flex_1().overflow_hidden().whitespace_nowrap().text_ellipsis().child(display))
            .child(
                div().absolute().left(ds(-2.)).top(ds(super::super::GRID_ROW_HEIGHT - 3.)).child(deferred(
                    anchored().snap_to_window_with_margin(ds_px_cx(8., cx)).child(
                        div()
                            .debug_selector(|| "grid-editor-choice-list".into())
                            .id("grid-editor-choice-list")
                            .occlude()
                            .relative()
                            .child(probe(&self.bounds.popup))
                            .mt(ds(4.))
                            .min_w(ds(CHOICE_MIN_WIDTH))
                            .p(ds(4.))
                            .rounded(ds(6.))
                            .border_1()
                            .border_color(with_opacity(theme.foreground, 0.1))
                            .bg(theme.popover)
                            .text_color(theme.popover_foreground)
                            .shadow_md()
                            .flex()
                            .flex_col()
                            .gap(ds(2.))
                            .children(rows),
                    ),
                )),
            )
    }
}

/// The editor's own keys, taken at its wrapper in the capture phase.
fn editor_keys(
    grid: Option<WeakEntity<DataGrid>>,
    expanded: bool,
) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static {
    move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
        let keystroke = &event.keystroke;
        // `onCellEditKeydown` (`DG:8751-8761`): the save shortcut commits the edit, then saves.
        if super::save::is_save_shortcut(event, cx) {
            cx.stop_propagation();
            window.prevent_default();
            if let Some(grid) = &grid {
                let _ = grid.update(cx, |grid, cx| {
                    grid.commit_edit_in(window, cx);
                    grid.save_from_shortcut(cx);
                });
            }
            return;
        }
        let modded = keystroke.modifiers.platform || keystroke.modifiers.control;
        // `onEditKeydown` (`useDataGridEditor.ts:1108-1118`): Enter commits (in the textarea only
        // with Mod), Escape cancels. Tab leaves the input, whose blur commits (`@blur`).
        let action = match keystroke.key.as_str() {
            "enter" if !expanded || modded => Some(true),
            "tab" => Some(true),
            "escape" => Some(false),
            _ => None,
        };
        let Some(commit) = action else { return };
        cx.stop_propagation();
        window.prevent_default();
        if let Some(grid) = &grid {
            let _ = grid.update(cx, |grid, cx| {
                if commit {
                    grid.commit_edit_in(window, cx);
                } else {
                    grid.cancel_edit_in(window, cx);
                }
            });
        }
    }
}

/// The open editor while its cell is not drawn (its row or column scrolled out of view). Vue's
/// canvas grid keeps the editor overlay mounted at the cell's rect even off screen
/// (`canvasEditingCell`, `DG:6943-6957`, clipped by the overlay), so the edit stays open and
/// focused and a scroll never commits it; a press on a cell then commits first
/// (`commitHiddenCanvasEditBeforeCellInteraction`, `DG:6937-6941`). Here the same entity is drawn
/// clipped to nothing, which keeps its focus node in the frame (no blur, keys still reach it).
/// The dropdown keeps only its focus node (its list floats and would show at the keeper);
/// Enter / Escape behave as `EnumCellEditor`'s `onKeydown` (`commit_edit_in` is
/// `commit_choice(None)`).
pub fn render_kept_cell_editor(editor: &CellEditor, grid: Option<WeakEntity<DataGrid>>, cx: &App) -> AnyElement {
    let inner = match editor {
        CellEditor::Text { input, .. } => div()
            .size_full()
            .capture_key_down(editor_keys(grid, false))
            .child(Input::new(input).appearance(false).bordered(false).h_full())
            .into_any_element(),
        CellEditor::Expanded(input) => div()
            .size_full()
            .capture_key_down(editor_keys(grid, true))
            .child(Textarea::new(input).appearance(false).bordered(false).h_full())
            .into_any_element(),
        CellEditor::Choice(choice) => div()
            .id("grid-editor-choice-kept")
            .track_focus(&choice.read(cx).focus)
            .size_full()
            .capture_key_down(editor_keys(grid, false))
            .into_any_element(),
    };
    div()
        .debug_selector(|| "grid-editor-kept".into())
        .size_0()
        .overflow_hidden()
        .child(div().w(ds(200.)).h(ds(26.)).child(inner))
        .into_any_element()
}

/// The `CalendarClock` button (`triggerButtonClass`, `:57-61`, `cellLayout="grid"`): `h-5 w-5` at `right-0.5`.
/// A press toggles the popover; closing it commits the edit (`setOpen`, `:98-101`).
fn temporal_trigger(picker: &TemporalPicker, grid: Option<WeakEntity<DataGrid>>, theme: &DbxTheme) -> impl IntoElement {
    let open = picker.open.clone();
    let hover = theme.muted;
    let hover_fg = theme.foreground;
    div()
        .id("grid-editor-temporal-picker")
        .debug_selector(|| "grid-editor-temporal-picker".into())
        .absolute()
        .right(ds(2.))
        .top_0()
        .bottom_0()
        .flex()
        .items_center()
        .child(
            div()
                .size(ds(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(ds(4.))
                .cursor_pointer()
                .text_color(theme.muted_foreground)
                .hover(move |style| style.bg(hover).text_color(hover_fg))
                .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                    cx.stop_propagation();
                    let was_open = open.get();
                    open.set(!was_open);
                    if let Some(grid) = &grid {
                        let _ = grid.update(cx, |grid, cx| {
                            if was_open {
                                grid.commit_edit_in(window, cx);
                            } else {
                                cx.notify();
                            }
                        });
                    }
                })
                .child(svg().path(IconName::CalendarClock.path()).size(ds(14.)).flex_shrink_0()),
        )
}

/// One `h-7` stepper box (`:307-317`): the value and a column of up / down buttons (`1.35rem`).
#[allow(clippy::too_many_arguments)]
fn stepper_box(
    id: &'static str,
    value: String,
    part: Option<TemporalPart>,
    input: &Entity<InputState>,
    config: TemporalConfig,
    grid: Option<WeakEntity<DataGrid>>,
    theme: &DbxTheme,
) -> gpui_kit::AnyElement {
    let border = theme.input;
    let hover = theme.muted;
    let button = |direction: i64, icon: IconName| {
        let (input, grid) = (input.clone(), grid.clone());
        let mut button = div()
            .id(SharedString::from(format!("{id}-{}", if direction > 0 { "up" } else { "down" })))
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .hover(move |style| style.bg(hover))
            .child(svg().path(icon.path()).size(ds(12.)).flex_shrink_0());
        if direction < 0 {
            button = button.border_t_1().border_color(theme.border);
        }
        if let Some(part) = part {
            button = button.cursor_pointer().on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                let text = input.read(cx).value().to_string();
                let next = step_temporal_input_value(&text, config.kind, part, direction);
                set_editor_text(&input, next, &grid, window, cx);
            });
        }
        button
    };
    div()
        .id(id)
        .flex()
        .h(ds(28.))
        .min_w_0()
        .overflow_hidden()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(border)
        .bg(theme.background)
        .child(div().flex().flex_1().min_w_0().items_center().justify_center().px_1().text_size(ds(13.)).child(value))
        .when(part.is_some(), |boxed| {
            boxed.child(
                div()
                    .flex()
                    .flex_col()
                    .w(ds(21.6))
                    .border_l_1()
                    .border_color(theme.border)
                    .child(button(1, IconName::ChevronUp))
                    .child(button(-1, IconName::ChevronDown)),
            )
        })
        .into_any_element()
}

/// `setModelValue`: writes the text into the editor's input and redraws the grid (the popover is
/// drawn from the input's text).
fn set_editor_text(
    input: &Entity<InputState>,
    text: String,
    grid: &Option<WeakEntity<DataGrid>>,
    window: &mut Window,
    cx: &mut App,
) {
    input.update(cx, |state, cx| state.set_value(text, window, cx));
    if let Some(grid) = grid {
        let _ = grid.update(cx, |_, cx| cx.notify());
    }
}

/// `PopoverContent` of `TemporalCellEditor.vue` (`:305-395`): `w-auto gap-1.5 rounded-md p-1.5` under
/// the editor, the date row (three `4.5rem` boxes), the time row (`3.5rem` boxes joined by `:`, and a
/// `5rem` fraction box when the column has fraction digits) and the `NULL` / `Now` row.
fn temporal_popover(
    picker: &TemporalPicker,
    input: &Entity<InputState>,
    grid: Option<WeakEntity<DataGrid>>,
    bounds: &EditorBounds,
    theme: &DbxTheme,
    cx: &App,
) -> impl IntoElement {
    let config = picker.config;
    let text = input.read(cx).value().to_string();
    let fields = temporal_popover_fields(&text, config);
    let date_row = fields.date.map(|[year, month, day]| {
        div()
            .flex()
            .gap(ds(6.))
            .child(div().w(ds(72.)).child(stepper_box(
                "grid-editor-temporal-year",
                year,
                Some(TemporalPart::Year),
                input,
                config,
                grid.clone(),
                theme,
            )))
            .child(div().w(ds(72.)).child(stepper_box(
                "grid-editor-temporal-month",
                month,
                Some(TemporalPart::Month),
                input,
                config,
                grid.clone(),
                theme,
            )))
            .child(div().w(ds(72.)).child(stepper_box(
                "grid-editor-temporal-day",
                day,
                Some(TemporalPart::Day),
                input,
                config,
                grid.clone(),
                theme,
            )))
    });
    let muted = theme.muted_foreground;
    let separator = move |glyph: &'static str| {
        div().w(ds(8.)).flex().justify_center().text_size(ds(12.)).text_color(muted).child(glyph)
    };
    let time_row = fields.time.map(|[hour, minute, second]| {
        let cell = |id: &'static str, value: String, part: TemporalPart| {
            div().w(ds(56.)).child(stepper_box(id, value, Some(part), input, config, grid.clone(), theme))
        };
        div()
            .flex()
            .items_center()
            .gap(ds(6.))
            .child(cell("grid-editor-temporal-hour", hour, TemporalPart::Hour))
            .child(separator(":"))
            .child(cell("grid-editor-temporal-minute", minute, TemporalPart::Minute))
            .child(separator(":"))
            .child(cell("grid-editor-temporal-second", second, TemporalPart::Second))
            .children(fields.fraction.map(|digits| {
                let shown = if digits.is_empty() { "0".to_owned() } else { digits };
                div().flex().items_center().gap(ds(6.)).child(separator(".")).child(div().w(ds(80.)).child(
                    stepper_box("grid-editor-temporal-fraction", shown, None, input, config, grid.clone(), theme),
                ))
            }))
    });
    let footer_button = |id: &'static str,
                         label: SharedString,
                         icon: Option<IconName>,
                         on_press: Box<dyn Fn(&mut Window, &mut App)>| {
        let hover = theme.muted;
        div()
            .id(id)
            .flex()
            .h(ds(24.))
            .items_center()
            .gap_1()
            .px(ds(6.))
            .rounded(ds(6.))
            .text_size(ds(11.))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, window: &mut Window, cx: &mut App| {
                cx.stop_propagation();
                on_press(window, cx);
            })
            .children(icon.map(|icon| svg().path(icon.path()).size(ds(12.)).flex_shrink_0()))
            .child(label)
    };
    let null_button = footer_button("grid-editor-temporal-null", "NULL".into(), Some(IconName::CircleSlash), {
        let (input, grid) = (input.clone(), grid.clone());
        Box::new(move |window, cx| set_editor_text(&input, POPOVER_NULL_TEXT.to_owned(), &grid, window, cx))
    });
    let now_button = footer_button("grid-editor-temporal-now", "Now".into(), None, {
        let (input, grid) = (input.clone(), grid.clone());
        Box::new(move |window, cx| set_editor_text(&input, temporal_now_text_current(config), &grid, window, cx))
    });
    div().absolute().left(ds(-2.)).top(ds(super::super::GRID_ROW_HEIGHT - 3.)).child(deferred(
        anchored().snap_to_window_with_margin(ds_px_cx(8., cx)).child(
            div()
                .debug_selector(|| "grid-editor-temporal-popover".into())
                .id("grid-editor-temporal-popover")
                .occlude()
                .relative()
                .child(probe(&bounds.popup))
                .mt(ds(4.))
                .p(ds(6.))
                .rounded(theme.radius_md)
                .border_1()
                .border_color(with_opacity(theme.foreground, 0.1))
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .shadow_md()
                .flex()
                .flex_col()
                .gap(ds(6.))
                .children(date_row)
                .children(time_row)
                .child(div().flex().items_center().justify_between().gap_1().child(null_button).child(now_button)),
        ),
    ))
}

/// The element drawn over the edited cell. `width` is the column width; `bounds` records where
/// the editor is.
pub fn render_cell_editor(
    editor: &CellEditor,
    width: f32,
    font: gpui_kit::Font,
    size: f32,
    bounds: &EditorBounds,
    grid: Option<WeakEntity<DataGrid>>,
    theme: &DbxTheme,
    cx: &App,
) -> AnyElement {
    let picker_grid = grid.clone();
    let keys = move |expanded: bool| editor_keys(grid.clone(), expanded);
    match editor {
        CellEditor::Text { input, temporal } => {
            let mut wrapper = div()
                .id("grid-editor")
                .debug_selector(|| "grid-editor".into())
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .border_2()
                .border_color(theme.primary)
                .bg(theme.background)
                .capture_key_down(keys(false))
                .child(probe(&bounds.cell))
                .child(
                    Input::new(input)
                        .appearance(false)
                        .bordered(false)
                        .font(font)
                        .text_size(ds(size))
                        // `px-2.5`; the temporal input keeps `pr-7` for its picker button.
                        .pl(ds(10.))
                        .pr(ds(if temporal.is_some() { 28. } else { 10. }))
                        .py_0()
                        .h_full(),
                );
            if let Some(picker) = temporal {
                wrapper = wrapper.child(temporal_trigger(picker, picker_grid.clone(), theme));
                if picker.open.get() {
                    wrapper = wrapper.child(temporal_popover(picker, input, picker_grid, bounds, theme, cx));
                }
            }
            wrapper.into_any_element()
        }
        CellEditor::Expanded(input) => {
            // `resizeCellEditTextareaElement` (`DG:9850-9895`): 7 px inside the cell on both sides,
            // the natural height of the text between 64 (or the text, up to 120) and 9.5 lines.
            let lines = input.read(cx).value().split('\n').count().max(1) as f32;
            let natural = (lines * EXPANDED_LINE_HEIGHT + EXPANDED_CHROME).ceil();
            let max = (EXPANDED_LINE_HEIGHT * 9.5 + EXPANDED_CHROME).ceil();
            let min = 64f32.max(natural.min(120.));
            let height = max.min(min.max(natural));
            let box_width = (width - EXPANDED_INSET * 2.).max(0.);
            let border = crate::grid::delegate::over(with_opacity(theme.primary, 0.62), theme.border);
            let fill = crate::grid::delegate::over(with_opacity(theme.primary, 0.04), theme.background);
            div()
                .debug_selector(|| "grid-editor".into())
                .absolute()
                .top_0()
                .left_0()
                .child(deferred(
                    anchored()
                        .offset(point(ds_px_cx(EXPANDED_INSET, cx), px(0.)))
                        .snap_to_window_with_margin(ds_px_cx(7., cx))
                        .child(
                            div()
                                .id("grid-editor-expanded")
                                .occlude()
                                .debug_selector(|| "grid-editor-expanded".into())
                                .relative()
                                .w(ds(box_width))
                                .h(ds(height))
                                .rounded(ds(6.))
                                .border_1()
                                .border_color(border)
                                .bg(fill)
                                .shadow_lg()
                                .capture_key_down(keys(true))
                                .child(probe(&bounds.popup))
                                .child(
                                    Textarea::new(input)
                                        .appearance(false)
                                        .bordered(false)
                                        .h(ds(height - 2.))
                                        .font(font)
                                        .text_size(ds(size))
                                        .line_height(ds(EXPANDED_LINE_HEIGHT))
                                        .px(ds(10.))
                                        .py(ds(4.)),
                                ),
                        ),
                ))
                .into_any_element()
        }
        CellEditor::Choice(choice) => div()
            .debug_selector(|| "grid-editor".into())
            .absolute()
            .inset_0()
            .child(probe(&bounds.cell))
            .child(choice.clone())
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choice_display_follows_enum_cell_editor() {
        assert_eq!(choice_display_value("", true, "NULL"), "NULL");
        assert_eq!(choice_display_value("", false, "NULL"), "''");
        assert_eq!(choice_display_value("m", true, "NULL"), "m");
    }

    #[test]
    fn editor_bounds_cover_cell_and_popup() {
        let bounds = EditorBounds::default();
        let at = |x: f32, y: f32| point(px(x), px(y));
        assert!(!bounds.contains(at(5., 5.)));
        bounds.cell.set(Some(Bounds::new(at(0., 0.), gpui_kit::size(px(10.), px(10.)))));
        bounds.popup.set(Some(Bounds::new(at(100., 100.), gpui_kit::size(px(10.), px(10.)))));
        assert!(bounds.contains(at(5., 5.)) && bounds.contains(at(105., 105.)));
        assert!(!bounds.contains(at(50., 50.)));
        bounds.clear();
        assert!(!bounds.contains(at(5., 5.)));
    }
}
