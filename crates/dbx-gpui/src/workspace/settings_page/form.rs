//! Shared settings widgets, bound to the page's [`SettingsDraft`]: every control reads its value
//! with `draft.get(store, key)` and writes with `draft.set(store, key, …)`, so Apply, Close and
//! Reset Defaults cover it without extra wiring. The markup follows the `EditorSettingsDialog.vue`
//! section templates (classes cited per widget); sizes are design px until Task 3's `ds()` lands.
//!
//! Widgets (all on [`SettingsPage`], so they can register listeners):
//! - [`SettingsPage::form_section`]: the section column (`flex flex-col gap-5 py-2`);
//! - [`form_heading`]: section heading `text-sm font-medium` + muted `text-xs` description;
//! - [`form_row`]: the `settings-item` row (label, help tooltip or description, control on the right);
//! - [`SettingsPage::form_switch`] / [`SettingsPage::form_switch_row`]: a draft-bound switch;
//! - [`SettingsPage::form_select`]: a `SelectTrigger` whose menu [`SettingsPage::render_form_select_menu`] draws;
//! - [`SettingsPage::form_number`]: `Input type="number"` (`parseInt` or `v-model.number`, clamp on blur);
//! - [`SettingsPage::form_text`], [`SettingsPage::form_textarea`], [`SettingsPage::form_lines`];
//! - [`SettingsPage::form_cards`]: two- or three-column choice cards;
//! - [`SettingsPage::form_field`]: renders a [`FieldSpec`] with the widget its kind names.
//!
//! Inputs keep their own text (`InputState` / `TextareaState`) and are created on first render;
//! [`SettingsPage::sync_form_inputs`] puts the draft back into them after Reset Defaults, Apply or
//! an outside change.

use crate::workspace::metrics::{ds, ds_px_cx};
use std::collections::HashMap;

use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{Entity, Subscription};
use serde_json::{Map, Value};

use super::appearance::{help_icon, hint, select_trigger, switch};
use super::*;
use crate::settings::editor::{js_number_text, json_number};
use crate::settings::fields::{FieldKind, FieldSpec, SettingsStoreKind};
use crate::settings::normalize;

/// How a number input turns its text into the draft value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NumberParse {
    /// `parseInt(text)`; text without leading digits leaves the draft alone (the Navigation inputs).
    Int,
    /// `v-model.number`: a number when the text parses, else the text itself (the Data inputs).
    Number,
}

/// A number input's options.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NumberOptions {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub parse: NumberParse,
    /// On blur the value is rounded and clamped to `min..=max` (Vue's `@blur` normalizers, e.g.
    /// `normalizeDuckDbWorkerMaxProcesses`).
    pub clamp_on_blur: bool,
    /// The input width (`w-24` = 96 px by default).
    pub width: f32,
    /// The input height (`h-8` = 32 px by default; the Data page uses `h-7`).
    pub height: f32,
    /// The text size (`text-sm` = 14 px by default; `text-xs` = 12).
    pub text_size: f32,
    /// `:disabled`.
    pub disabled: bool,
    /// Each change goes through the key's draft normalizer and the input shows the result
    /// (`updateTableOpenPageSizeDraft`, `updateQueryResultMaxRowsInput`).
    pub normalize_draft: bool,
    /// With `normalize_draft`: a number above `max` (or not a number) is refused and the input
    /// goes back to the draft (`updateQueryResultMaxRowsInput`).
    pub reject_above_max: bool,
}

impl NumberOptions {
    pub fn new(min: f64, max: f64, step: f64) -> Self {
        NumberOptions {
            min,
            max,
            step,
            parse: NumberParse::Number,
            clamp_on_blur: false,
            width: 96.,
            height: 32.,
            text_size: 14.,
            disabled: false,
            normalize_draft: false,
            reject_above_max: false,
        }
    }
}

/// What a text input edits.
#[derive(Clone, Copy, Debug, PartialEq)]
enum InputKind {
    Number(NumberOptions),
    Text,
    TextArea,
    /// One entry per line, stored as the key's normalized array.
    Lines,
}

enum InputControl {
    Single(Entity<InputState>),
    Multi(Entity<TextareaState>),
}

struct FormInput {
    control: InputControl,
    store: SettingsStoreKind,
    key: &'static str,
    kind: InputKind,
    _subscription: Subscription,
}

/// What a local select does with the chosen value (instead of writing a draft key).
pub type SelectPick = fn(&mut SettingsPage, &Value, &mut Context<SettingsPage>);

/// An open select: the field it edits and its options (value, label).
struct OpenSelect {
    /// Set for a local select ([`SettingsPage::form_local_select`]): the current value and its handler.
    local: Option<(Value, SelectPick)>,
    id: &'static str,
    store: SettingsStoreKind,
    key: &'static str,
    options: Vec<(Value, SharedString)>,
}

/// The widgets' state, owned by the page.
#[derive(Default)]
pub struct FormState {
    inputs: HashMap<&'static str, FormInput>,
    open_select: Option<OpenSelect>,
    anchors: HashMap<&'static str, Rc<Cell<Bounds<Pixels>>>>,
}

impl FormState {
    fn anchor(&mut self, id: &'static str) -> Rc<Cell<Bounds<Pixels>>> {
        self.anchors.entry(id).or_insert_with(|| Rc::new(Cell::new(Bounds::default()))).clone()
    }

    /// The field id of the open select.
    pub fn open_select(&self) -> Option<&'static str> {
        self.open_select.as_ref().map(|open| open.id)
    }
}

/// How a row explains its control.
pub enum RowHelp {
    /// `HelpTooltip` next to the label.
    Tooltip(SharedString),
    /// `p.text-xs.text-muted-foreground` under the label (`space-y-1`).
    Below(SharedString),
    None,
}

/// `parseInt(text)`: optional leading white space and sign, then digits; `None` without digits.
pub fn js_parse_int(text: &str) -> Option<f64> {
    let t = crate::query::rules::js_trim(text);
    let (sign, rest) = match t.as_bytes().first() {
        Some(b'-') => (-1., &t[1..]),
        Some(b'+') => (1., &t[1..]),
        _ => (1., t),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<f64>().ok().map(|n| sign * n)
}

/// The text a number input shows for a draft value.
fn number_text(value: &Value) -> String {
    match value {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The draft value for a lines textarea's text: the key's normalizer over the text (hidden prefixes
/// sort longest first, Redis templates keep their order), else the trimmed non-empty lines.
fn lines_value(key: &str, text: &str) -> Value {
    let mut stored = Map::new();
    stored.insert(key.to_string(), Value::from(text));
    normalize::value(&stored, key).unwrap_or_else(|| {
        Value::Array(
            text.lines().map(|l| crate::query::rules::js_trim(l)).filter(|l| !l.is_empty()).map(Value::from).collect(),
        )
    })
}

/// The text an input shows for its draft value.
fn input_text(kind: InputKind, value: &Value) -> String {
    match kind {
        InputKind::Number(_) => number_text(value),
        InputKind::Lines => match value {
            Value::Array(items) => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"),
            Value::String(s) => s.clone(),
            _ => String::new(),
        },
        InputKind::Text | InputKind::TextArea => match value {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        },
    }
}

/// The draft value an input's text means, `None` when the text changes nothing (`parseInt` NaN).
fn input_value(kind: InputKind, key: &str, text: &str) -> Option<Value> {
    match kind {
        InputKind::Number(options) => match options.parse {
            NumberParse::Int => js_parse_int(text).map(json_number),
            NumberParse::Number => Some(
                text.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .map_or_else(|| Value::from(text), json_number),
            ),
        },
        InputKind::Text | InputKind::TextArea => Some(Value::from(text)),
        InputKind::Lines => Some(lines_value(key, text)),
    }
}

/// `HelpTooltip`: the `CircleHelp` icon (14 px) with `text` in a tooltip.
pub fn help_tooltip(id: SharedString, text: SharedString, theme: &DbxTheme) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
        .child(help_icon(14., theme))
}

/// A section heading: `text-sm font-medium`, then the muted `text-xs` description.
pub fn form_heading(title: SharedString, description: Option<SharedString>, theme: &DbxTheme) -> Div {
    v_flex()
        .gap_1()
        .child(text_sm(div()).font_weight(FontWeight::MEDIUM).child(title))
        .children(description.map(|text| hint(text, theme)))
}

/// `settings-item flex items-center justify-between gap-4 rounded-md border bg-muted/20 px-3 py-2`:
/// the label (with its help), then `control`.
pub fn form_row(id: &str, title: SharedString, help: RowHelp, control: impl IntoElement, theme: &DbxTheme) -> Div {
    let label_block = match help {
        RowHelp::Tooltip(text) => h_flex()
            .min_w_0()
            .gap_2()
            .child(label(title))
            .child(help_tooltip(SharedString::from(format!("{id}-help")), text, theme))
            .into_any_element(),
        RowHelp::Below(text) => {
            v_flex().min_w_0().gap_1().child(label(title)).child(hint(text, theme)).into_any_element()
        }
        RowHelp::None => label(title).into_any_element(),
    };
    h_flex()
        .justify_between()
        .gap_4()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(with_opacity(theme.muted, 0.2))
        .px_3()
        .py_2()
        .child(label_block)
        .child(div().flex_shrink_0().child(control))
}

/// A labelled block (`space-y-2`): the label with its help, then `control` full width.
pub fn form_block(id: &str, title: SharedString, help: RowHelp, control: impl IntoElement, theme: &DbxTheme) -> Div {
    let (head, below) = match help {
        RowHelp::Tooltip(text) => (
            h_flex()
                .gap_2()
                .child(label(title))
                .child(help_tooltip(SharedString::from(format!("{id}-help")), text, theme))
                .into_any_element(),
            None,
        ),
        RowHelp::Below(text) => (label(title).into_any_element(), Some(hint(text, theme))),
        RowHelp::None => (label(title).into_any_element(), None),
    };
    v_flex().gap_2().child(head).child(control).children(below)
}

impl SettingsPage {
    /// The section column of a tab: `flex flex-col gap-5 py-2`.
    pub fn form_section(id: &'static str) -> Stateful<Div> {
        v_flex().id(id).debug_selector(move || id.into()).gap_5().py_2()
    }

    /// A switch bound to a boolean draft key (JS truthiness reads it, a click writes the opposite).
    pub fn form_switch(
        &self,
        id: &'static str,
        store: SettingsStoreKind,
        key: &'static str,
        enabled: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let checked = crate::settings::editor::js_truthy(&self.draft.get(store, key));
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_shrink_0()
            .when(!enabled, |d| d.opacity(0.5))
            .when(enabled, |d| {
                d.on_click(cx.listener(move |this, _, _, cx| {
                    this.draft_mut(cx).set(store, key, Value::Bool(!checked));
                }))
            })
            .child(switch(checked, theme))
    }

    /// A `settings-item` row with a draft-bound switch.
    pub fn form_switch_row(&self, spec: &FieldSpec, help: RowHelp, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let control = self.form_switch(spec.id, spec.store, spec.key, true, theme, cx);
        form_row(spec.id, t(cx, spec.label_key), help, control, theme)
    }

    /// A `SelectTrigger` (`h-8`, `width` or full width) showing the label of the draft value;
    /// a click opens [`Self::render_form_select_menu`] with `options`.
    #[allow(clippy::too_many_arguments)]
    pub fn form_select(
        &mut self,
        id: &'static str,
        store: SettingsStoreKind,
        key: &'static str,
        options: Vec<(Value, SharedString)>,
        width: Option<f32>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let value = self.draft.get(store, key);
        self.form_select_with(id, store, key, value, options, width, None, theme, cx)
    }

    /// A `Select` over a value the page keeps outside the draft (the column-template database
    /// type): `on_pick` receives the chosen value.
    #[allow(clippy::too_many_arguments)]
    pub fn form_local_select(
        &mut self,
        id: &'static str,
        current: Value,
        options: Vec<(Value, SharedString)>,
        width: Option<f32>,
        on_pick: SelectPick,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.form_select_with(
            id,
            SettingsStoreKind::Editor,
            "",
            current.clone(),
            options,
            width,
            Some((current, on_pick)),
            theme,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn form_select_with(
        &mut self,
        id: &'static str,
        store: SettingsStoreKind,
        key: &'static str,
        value: Value,
        options: Vec<(Value, SharedString)>,
        width: Option<f32>,
        local: Option<(Value, SelectPick)>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let label: SharedString = options
            .iter()
            .find(|(v, _)| crate::settings::draft::json_same(v, &value))
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| input_text(InputKind::Text, &value).into());
        let anchor = self.form.anchor(id);
        div()
            .id(id)
            .debug_selector(move || id.into())
            .relative()
            .flex_shrink_0()
            .when_some(width, |d, w| d.w(ds(w)))
            .when(width.is_none(), |d| d.w_full())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.form.open_select = match this.form.open_select.take() {
                    Some(open) if open.id == id => None,
                    _ => Some(OpenSelect { id, store, key, options: options.clone(), local: local.clone() }),
                };
                cx.notify();
            }))
            .child(select_trigger(div().min_w_0().truncate().child(label), 6., theme))
            .child(
                canvas(move |bounds, _, _| anchor.set(bounds), |_, _, _, _| {}).absolute().top_0().left_0().size_full(),
            )
    }

    /// The open form select's `SelectContent`, 4 px below its trigger; options get the debug
    /// selector `<field id>-option-<value>`.
    pub(super) fn render_form_select_menu(
        &self,
        viewport: Size<Pixels>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let open = self.form.open_select.as_ref()?;
        let anchor = self.form.anchors.get(open.id)?.get();
        let current = match &open.local {
            Some((value, _)) => value.clone(),
            None => self.draft.get(open.store, open.key),
        };
        let on_pick = open.local.as_ref().map(|(_, pick)| *pick);
        let (surface, border, shadow) = menu_chrome(theme);
        let (item_hover_bg, item_hover_fg) = if theme.dark {
            (gpui_kit::rgba(0xffffff1f), gpui_kit::rgb(0xf5f5f5))
        } else {
            (gpui_kit::rgba(0x17171714), gpui_kit::rgb(0x171717))
        };
        let foreground = theme.popover_foreground;
        let (store, key, field_id) = (open.store, open.key, open.id);
        let rows = open.options.iter().enumerate().map(|(index, (value, text))| {
            let selected = crate::settings::draft::json_same(value, &current);
            let chosen = value.clone();
            let selector = format!("{field_id}-option-{}", input_text(InputKind::Text, value));
            text_sm(h_flex())
                .id(("settings-form-option", index))
                .debug_selector(move || selector.clone())
                .relative()
                .w_full()
                .py(ds(6.))
                .pl_2()
                .pr(ds(32.))
                .rounded(theme.radius_md)
                .text_color(foreground)
                .hover(move |s| s.bg(item_hover_bg).text_color(item_hover_fg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.form.open_select = None;
                    match on_pick {
                        Some(pick) => pick(this, &chosen, cx),
                        None => this.draft_mut(cx).set(store, key, chosen.clone()),
                    }
                    cx.notify();
                }))
                .child(div().min_w_0().truncate().child(text.clone()))
                .when(selected, |row| {
                    row.child(
                        svg()
                            .path(IconName::Check.path())
                            .absolute()
                            .right(ds(8.))
                            .size(ds(16.))
                            .text_color(foreground),
                    )
                })
        });
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("settings-form-select-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.form.open_select = None;
                                cx.notify();
                            }),
                        )
                        .child(
                            v_flex()
                                .id("settings-form-select-menu")
                                .debug_selector(|| "settings-form-select-menu".into())
                                .absolute()
                                .left(anchor.origin.x)
                                .top(anchor.bottom() + ds_px_cx(4., cx))
                                .min_w(anchor.size.width.max(ds_px_cx(128., cx)))
                                .max_h(ds(384.))
                                .overflow_y_scroll()
                                .p_1()
                                .rounded(theme.radius_md)
                                .border_1()
                                .border_color(border)
                                .bg(surface)
                                .shadow(vec![BoxShadow {
                                    color: hsla(shadow),
                                    offset: point(px(0.), ds_px_cx(12., cx)),
                                    blur_radius: ds_px_cx(32., cx),
                                    spread_radius: px(0.),
                                    inset: false,
                                }])
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                    if event.keystroke.key == "escape" {
                                        this.form.open_select = None;
                                        cx.notify();
                                    }
                                }))
                                .children(rows),
                        ),
                ),
            )
            .with_priority(1),
        )
    }

    /// Creates the input for `id` on first use, subscribed to write the draft.
    fn ensure_form_input(
        &mut self,
        id: &'static str,
        store: SettingsStoreKind,
        key: &'static str,
        kind: InputKind,
        placeholder: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.form.inputs.contains_key(id) {
            return;
        }
        let text = input_text(kind, &self.draft.get(store, key));
        let (control, subscription) = match kind {
            InputKind::TextArea | InputKind::Lines => {
                let state = cx.new(|cx| {
                    let state = TextareaState::new(window, cx).auto_grow(4, 12).default_value(text);
                    match placeholder {
                        Some(p) => state.placeholder(p),
                        None => state,
                    }
                });
                let subscription =
                    cx.subscribe_in(&state, window, move |this, state, event: &InputEvent, window, cx| {
                        let text = state.read(cx).value().to_string();
                        this.on_form_input_event(id, event, text, window, cx);
                    });
                (InputControl::Multi(state), subscription)
            }
            InputKind::Number(_) | InputKind::Text => {
                let state = cx.new(|cx| {
                    let state = InputState::new(window, cx).default_value(text);
                    match placeholder {
                        Some(p) => state.placeholder(p),
                        None => state,
                    }
                });
                let subscription =
                    cx.subscribe_in(&state, window, move |this, state, event: &InputEvent, window, cx| {
                        let text = state.read(cx).value().to_string();
                        this.on_form_input_event(id, event, text, window, cx);
                    });
                (InputControl::Single(state), subscription)
            }
        };
        self.form.inputs.insert(id, FormInput { control, store, key, kind, _subscription: subscription });
    }

    fn on_form_input_event(
        &mut self,
        id: &'static str,
        event: &InputEvent,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.form.inputs.get(id) else { return };
        let (store, key, kind) = (input.store, input.key, input.kind);
        match event {
            InputEvent::Change => {
                if let (InputKind::Number(options), true) =
                    (kind, matches!(kind, InputKind::Number(o) if o.normalize_draft))
                {
                    let parsed = js_number_text(&text).filter(|v| v.is_finite());
                    let refused = options.reject_above_max && parsed.is_none_or(|v| v > options.max);
                    if !refused {
                        let normalized =
                            crate::settings::draft::normalized_draft_value(key, &Value::from(text.as_str()));
                        self.draft_mut(cx).set(store, key, normalized);
                    }
                    self.sync_form_inputs(window, cx);
                } else if let Some(value) = input_value(kind, key, &text) {
                    self.draft_mut(cx).set(store, key, value);
                }
            }
            InputEvent::Blur => {
                if let InputKind::Number(options) = kind {
                    if options.clamp_on_blur {
                        let current = self.draft.get(store, key);
                        let clamped = match current.as_f64().or_else(|| js_number_text(&number_text(&current))) {
                            Some(v) if v.is_finite() => {
                                json_number(crate::settings::editor::js_round(v).clamp(options.min, options.max))
                            }
                            _ => json_number(options.min.max(0.)),
                        };
                        self.draft_mut(cx).set(store, key, clamped);
                        self.sync_form_inputs(window, cx);
                    }
                }
            }
            _ => {}
        }
    }

    /// Puts the draft into every created input whose text no longer means the draft value (after
    /// Reset Defaults, Apply, or the applied settings changing elsewhere).
    pub fn sync_form_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let updates: Vec<(&'static str, String)> = self
            .form
            .inputs
            .iter()
            .filter_map(|(id, input)| {
                let value = self.draft.get(input.store, input.key);
                let current = match &input.control {
                    InputControl::Single(state) => state.read(cx).value().to_string(),
                    InputControl::Multi(state) => state.read(cx).value().to_string(),
                };
                let means = input_value(input.kind, input.key, &current);
                let same = means.is_some_and(|m| crate::settings::draft::json_same(&m, &value));
                (!same).then(|| (*id, input_text(input.kind, &value)))
            })
            .collect();
        for (id, text) in updates {
            match &self.form.inputs[id].control {
                InputControl::Single(state) => state.update(cx, |s, cx| s.set_value(text, window, cx)),
                InputControl::Multi(state) => state.update(cx, |s, cx| s.set_value(text, window, cx)),
            }
        }
    }

    /// `Input type="number" class="w-24 text-right"` bound to a draft key.
    #[allow(clippy::too_many_arguments)]
    pub fn form_number(
        &mut self,
        id: &'static str,
        store: SettingsStoreKind,
        key: &'static str,
        options: NumberOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.ensure_form_input(id, store, key, InputKind::Number(options), None, window, cx);
        let InputControl::Single(state) = &self.form.inputs[id].control else {
            unreachable!("number inputs are single-line")
        };
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex_shrink_0()
            .w(ds(options.width))
            .child(Input::new(state).h(ds(options.height)).text_size(ds(options.text_size)).disabled(options.disabled))
    }

    /// `Input` (`h-8`, full width) bound to a string key.
    pub fn form_text(
        &mut self,
        id: &'static str,
        store: SettingsStoreKind,
        key: &'static str,
        placeholder: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.ensure_form_input(id, store, key, InputKind::Text, placeholder, window, cx);
        let InputControl::Single(state) = &self.form.inputs[id].control else {
            unreachable!("text inputs are single-line")
        };
        div().id(id).debug_selector(move || id.into()).w_full().child(Input::new(state).h(ds(32.)).text_size(ds(14.)))
    }

    /// The settings `textarea` (`min-h-24 w-full rounded-md border border-input bg-background px-3
    /// py-2 text-sm`) bound to a string key.
    pub fn form_textarea(
        &mut self,
        id: &'static str,
        store: SettingsStoreKind,
        key: &'static str,
        placeholder: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.ensure_form_input(id, store, key, InputKind::TextArea, placeholder, window, cx);
        self.render_textarea(id)
    }

    /// The settings `textarea` edited one entry per line; the draft holds the key's normalized array.
    pub fn form_lines(
        &mut self,
        id: &'static str,
        store: SettingsStoreKind,
        key: &'static str,
        placeholder: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.ensure_form_input(id, store, key, InputKind::Lines, placeholder, window, cx);
        self.render_textarea(id)
    }

    fn render_textarea(&self, id: &'static str) -> Stateful<Div> {
        let InputControl::Multi(state) = &self.form.inputs[id].control else {
            unreachable!("textareas are multi-line")
        };
        div()
            .id(id)
            .debug_selector(move || id.into())
            .w_full()
            .min_h(ds(96.))
            .child(Textarea::new(state).text_size(ds(14.)))
    }

    /// Choice cards (`grid gap-2`, `columns` per row; `h-auto justify-start border p-3`, selected
    /// `dbx-choice-selected`). Each option is (value, title key, description key); a card's debug
    /// selector is `<id>-<value>`.
    #[allow(clippy::too_many_arguments)]
    pub fn form_cards(
        &self,
        id: &'static str,
        store: SettingsStoreKind,
        key: &'static str,
        options: &[(&'static str, &'static str, Option<&'static str>)],
        columns: usize,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let current = self.draft.get(store, key);
        let cards: Vec<_> = options
            .iter()
            .map(|(value, title_key, description_key)| {
                let value = *value;
                let selected = current.as_str() == Some(value);
                let selector = SharedString::from(format!("{id}-{value}"));
                let card = div()
                    .id(selector.clone())
                    .debug_selector(move || selector.to_string())
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .p_3()
                    .rounded(theme.radius_md)
                    .border_1()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.draft_mut(cx).set(store, key, Value::from(value));
                    }))
                    .child(
                        v_flex()
                            .w_full()
                            .min_w_0()
                            .child(text_sm(div()).font_weight(FontWeight::MEDIUM).child(t(cx, title_key)))
                            .children(description_key.map(|k| hint(t(cx, k), theme))),
                    );
                choice_chrome(card, selected, true, theme)
            })
            .collect();
        let mut grid = v_flex().id(id).debug_selector(move || id.into()).gap_2();
        let mut cards = cards.into_iter().peekable();
        let columns = columns.max(1);
        while cards.peek().is_some() {
            grid = grid.child(h_flex().items_stretch().gap_2().children(cards.by_ref().take(columns)));
        }
        div().child(grid)
    }

    /// A [`FieldSpec`] with the widget its kind names (selects show their raw values; pages that
    /// need translated option labels or a different layout call the widgets directly).
    pub fn form_field(
        &mut self,
        spec: &FieldSpec,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let help = spec.help_key.map_or(RowHelp::None, |key| RowHelp::Below(t(cx, key)));
        let title = t(cx, spec.label_key);
        match spec.kind {
            FieldKind::Switch => self.form_switch_row(spec, help, theme, cx).into_any_element(),
            FieldKind::Select(values) => {
                let options = values.iter().map(|v| (Value::from(*v), SharedString::from(*v))).collect();
                let control = self.form_select(spec.id, spec.store, spec.key, options, Some(176.), theme, cx);
                form_row(spec.id, title, help, control, theme).into_any_element()
            }
            FieldKind::Number { min, max, step } => {
                let control =
                    self.form_number(spec.id, spec.store, spec.key, NumberOptions::new(min, max, step), window, cx);
                form_row(spec.id, title, help, control, theme).into_any_element()
            }
            FieldKind::Text => {
                let control = self.form_text(spec.id, spec.store, spec.key, None, window, cx);
                form_block(spec.id, title, help, control, theme).into_any_element()
            }
            FieldKind::TextArea => {
                let control = self.form_textarea(spec.id, spec.store, spec.key, None, window, cx);
                form_block(spec.id, title, help, control, theme).into_any_element()
            }
            FieldKind::Lines => {
                let control = self.form_lines(spec.id, spec.store, spec.key, None, window, cx);
                form_block(spec.id, title, help, control, theme).into_any_element()
            }
            FieldKind::Cards(values) => {
                // Raw values as titles: the tab pages pass their translated card texts instead.
                let options: Vec<_> = values.iter().map(|v| (*v, *v, None)).collect();
                let control = self.form_cards(spec.id, spec.store, spec.key, &options, values.len(), theme, cx);
                form_block(spec.id, title, help, control, theme).into_any_element()
            }
            FieldKind::Custom => form_block(spec.id, title, help, div(), theme).into_any_element(),
        }
    }

    /// The DuckDB restart button (`Button variant="outline" size="sm" class="h-7 gap-1.5 px-2
    /// text-xs"`, `SD:7165-7175`): shown while `duckDbWorkerSettingsRequireRestart`, disabled while
    /// an Apply runs or a blocker holds; it applies and relaunches. The Data page places it.
    pub fn form_restart_dbx_button(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.duckdb_restart_required(cx) {
            return None;
        }
        let enabled = !self.apply_in_flight && !self.draft.blocks_apply(self.active);
        let (border, background, hover) = outline_colors(theme);
        Some(
            h_flex()
                .id("settings-restart-dbx")
                .debug_selector(|| "settings-restart-dbx".into())
                .h(ds(28.))
                .gap(ds(6.))
                .px_2()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(border)
                .bg(background)
                .text_size(ds(12.))
                .font_weight(FontWeight::MEDIUM)
                .when(!enabled, |b| b.opacity(0.5))
                .when(enabled, |b| {
                    b.hover(move |s| s.bg(hover))
                        .on_click(cx.listener(|this, _, _, cx| this.restart_dbx_for_duckdb(cx)))
                })
                .child(t(cx, "settings.restartDbx")),
        )
    }
}

/// Test hooks: type into a created input and read its text.
#[cfg(test)]
impl SettingsPage {
    /// Puts `text` in the input `id` and runs its change handler, as typing would.
    pub(super) fn type_into_form_input(
        &mut self,
        id: &'static str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.form.inputs.get(id) else { return };
        match &input.control {
            InputControl::Single(state) => state.update(cx, |s, cx| s.set_value(text.to_string(), window, cx)),
            InputControl::Multi(state) => state.update(cx, |s, cx| s.set_value(text.to_string(), window, cx)),
        }
        self.on_form_input_event(id, &InputEvent::Change, text.to_string(), window, cx);
    }

    /// The text of the input `id`.
    pub(super) fn form_input_text(&self, id: &str, cx: &App) -> Option<String> {
        Some(match &self.form.inputs.get(id)?.control {
            InputControl::Single(state) => state.read(cx).value().to_string(),
            InputControl::Multi(state) => state.read(cx).value().to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn number_parsing_follows_the_vue_handlers() {
        assert_eq!(js_parse_int(" 12px"), Some(12.));
        assert_eq!(js_parse_int("-3.7"), Some(-3.));
        assert_eq!(js_parse_int("abc"), None);
        let int = InputKind::Number(NumberOptions { parse: NumberParse::Int, ..NumberOptions::new(4., 32., 2.) });
        assert_eq!(input_value(int, "sidebarIndent", "abc"), None);
        assert_eq!(input_value(int, "sidebarIndent", "20"), Some(json!(20)));
        let number = InputKind::Number(NumberOptions::new(1., 16., 1.));
        assert_eq!(input_value(number, "x", "2.5"), Some(json!(2.5)));
        assert_eq!(input_value(number, "x", "2.5a"), Some(json!("2.5a")));
    }

    #[test]
    fn lines_use_the_key_normalizer() {
        assert_eq!(lines_value("sidebarHiddenTablePrefixes", "t_\ntmp_\n\nt_"), json!(["tmp_", "t_"]));
        assert_eq!(lines_value("redisKeyTemplates", "b:*\na:*"), json!(["b:*", "a:*"]));
        assert_eq!(input_text(InputKind::Lines, &json!(["tmp_", "t_"])), "tmp_\nt_");
    }
}
