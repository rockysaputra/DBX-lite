//! The zset rows of the collection frame (P5.3 Task 6): `# | Score | Member | actions` columns, the Score header
//! that toggles the server sort, a resizable Score column, the add bar ("score" and "member" inputs, Add), the
//! inline score and member edit of one row, view, edit, copy and remove actions, and the member save
//! (`RVV:430-440`, `:712-740`, `:1959-2047`, `:2108-2118`, `:2507-2521`, `:3163-3241`).
//!
//! Scores are strings from the server. They are compared as JS numbers (`zsetScoreValue`: `-inf`, `inf`, `+inf`,
//! else `Number(score)`), validated by `isValidZsetScore` and shown as the server sent them; the add row parses
//! with `parseFloat` (`codec::js::js_parse_float`, R11).
//!
//! Vue: the rows are client-sorted by the score and the Score header also reloads the first page from the server
//! (`toggleZsetSort`, in [`CollectionPane::toggle_zset_sort`]); a zset row has no row click (the eye button opens
//! the member) and is highlighted only while it is edited inline. A binary member is viewable and copyable, but
//! its edit and remove controls are disabled (`canEditRedisMemberDetail`, `canDeleteZsetItem`).

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::ops::Deref;
use std::rc::Rc;

use futures::future::LocalBoxFuture;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::{
    canvas, div, prelude::*, AnyElement, Bounds, ClickEvent, Context, CursorStyle, Entity, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, SharedString, Subscription, WeakEntity, Window,
};

use super::add_row::{run_add, AddRowBar, AddRowEvent, AddRowInput, AddRowSpec};
use super::copy_menu::member_copy_button;
use super::default_rows::{actions_cell, cell, delete_button, header_cell, view_button};
use super::frame::{row_action_button, CollectionPane, CollectionRowKind, MemberSaver, RowCtx, SaveDone};
use super::member_model::{MemberContext, MemberEdit};
use super::state::{Item, Sort, SortDir};
use crate::connection_dialog::widgets::{icon, icon_button, ButtonVariant};
use crate::diagram::model::locale_compare;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::rules::js_trim;
use crate::redis::value::backend::{KeyRef, RedisValueBackend};
use crate::redis::value::codec::js_parse_float;
use crate::redis::value::model::{blob_text, can_edit_member, MemberKind};
use crate::redis::value::viewer::{LoadOutcome, RedisValueViewer};
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::value_view::text::sanitize_display_text;
use crate::workspace::metrics::{ds, ds_px_cx};
use crate::workspace::with_tooltip;

/// `zsetScoreWidth` default (`RVV:192`).
pub const DEFAULT_SCORE_WIDTH: f32 = 220.;
const MIN_SCORE_WIDTH: f32 = 120.;
/// `clientWidth ?? 900` (`RVV:1960`).
const UNMEASURED_CONTAINER: f32 = 900.;
/// `grid-cols-[60px_...]`.
const INDEX_WIDTH: f32 = 60.;
const ACTIONS_WIDTH: f32 = 104.;
const TOAST_MS: u64 = 3_000;
const WARNING_TOAST_MS: u64 = 5_000;

// ---------------------------------------------------------------------------------------------------------
// Pure rules
// ---------------------------------------------------------------------------------------------------------

/// JS `Number(text)` of a string: white space trimmed, `""` is 0, `Infinity` with an optional sign, the unsigned
/// `0x`, `0b` and `0o` literals, else a decimal literal (`1e3`, `.5`, `5.`); anything else is NaN.
pub fn js_number(text: &str) -> f64 {
    let s = js_trim(text);
    if s.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [("0x", 16u32), ("0X", 16), ("0b", 2), ("0B", 2), ("0o", 8), ("0O", 8)] {
        if let Some(digits) = s.strip_prefix(prefix) {
            if digits.is_empty() {
                return f64::NAN;
            }
            let mut value = 0f64;
            for ch in digits.chars() {
                let Some(digit) = ch.to_digit(radix) else { return f64::NAN };
                value = value * f64::from(radix) + f64::from(digit);
            }
            return value;
        }
    }
    let (negative, body) = match s.as_bytes()[0] {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    if body == "Infinity" {
        return if negative { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    if !is_decimal_literal(body) {
        return f64::NAN;
    }
    let value: f64 = body.parse().unwrap_or(f64::NAN);
    if negative {
        -value
    } else {
        value
    }
}

/// `StrUnsignedDecimalLiteral` without `Infinity`: `digits [. digits] [e [+-] digits]` or `. digits [...]`.
fn is_decimal_literal(body: &str) -> bool {
    let b = body.as_bytes();
    let digits = |from: usize| b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    let int_digits = digits(0);
    let mut end = int_digits;
    let mut mantissa = int_digits;
    if b.get(end) == Some(&b'.') {
        let frac = digits(end + 1);
        end += 1 + frac;
        mantissa += frac;
    }
    if mantissa == 0 {
        return false;
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let mut exp = end + 1;
        if matches!(b.get(exp), Some(b'+' | b'-')) {
            exp += 1;
        }
        let exp_digits = digits(exp);
        if exp_digits == 0 {
            return false;
        }
        end = exp + exp_digits;
    }
    end == b.len()
}

/// `zsetScoreValue` (`RVV:712-717`).
pub fn zset_score_value(score: &str) -> f64 {
    match score.to_lowercase().as_str() {
        "-inf" => f64::NEG_INFINITY,
        "inf" | "+inf" => f64::INFINITY,
        _ => js_number(score),
    }
}

/// `isValidZsetScore` (`RVV:719-722`).
pub fn is_valid_zset_score(score: &str) -> bool {
    matches!(score.to_lowercase().as_str(), "-inf" | "inf" | "+inf") || js_number(score).is_finite()
}

/// The score the add row sends (`parseFloat(newScore || "0")`, `RVV:2512`).
pub fn add_score(text: &str) -> f64 {
    js_parse_float(if text.is_empty() { "0" } else { text })
}

/// A stable merge sort of `0..len` by a Vue-style comparator (a positive result puts `b` first). It never panics
/// on an inconsistent comparator, which `slice::sort_by` may (a NaN difference falls back to a text compare, so
/// the scores do not always form a total order).
fn merge_sort(len: usize, cmp: impl Fn(usize, usize) -> f64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    let mut buffer = order.clone();
    let mut width = 1;
    while width < len {
        let mut start = 0;
        while start < len {
            let mid = (start + width).min(len);
            let end = (start + 2 * width).min(len);
            let (mut left, mut right, mut out) = (start, mid, start);
            while left < mid && right < end {
                if cmp(order[left], order[right]) > 0.0 {
                    buffer[out] = order[right];
                    right += 1;
                } else {
                    buffer[out] = order[left];
                    left += 1;
                }
                out += 1;
            }
            while left < mid {
                buffer[out] = order[left];
                left += 1;
                out += 1;
            }
            while right < end {
                buffer[out] = order[right];
                right += 1;
                out += 1;
            }
            start += 2 * width;
        }
        std::mem::swap(&mut order, &mut buffer);
        width *= 2;
    }
    order
}

/// `sortedZsetItems` over bare scores (`RVV:724-731`): the difference of the score values times the direction; a
/// NaN difference compares the score texts with `localeCompare` times the direction. Indices into `scores`.
pub fn sort_scores(scores: &[&str], dir: SortDir) -> Vec<usize> {
    let multiplier = if dir == SortDir::Asc { 1.0 } else { -1.0 };
    let values: Vec<f64> = scores.iter().map(|score| zset_score_value(score)).collect();
    merge_sort(scores.len(), |a, b| {
        let difference = values[a] - values[b];
        if difference.is_nan() {
            let ordering = match locale_compare(scores[a], scores[b]) {
                Ordering::Less => -1.0,
                Ordering::Equal => 0.0,
                Ordering::Greater => 1.0,
            };
            ordering * multiplier
        } else {
            difference * multiplier
        }
    })
}

/// `sortedZsetItems` over the loaded rows: indices into `items`.
pub fn sort_zset(items: &[Item], dir: SortDir) -> Vec<usize> {
    let scores: Vec<&str> = items
        .iter()
        .map(|item| match item {
            Item::Zset(item) => item.score.as_str(),
            _ => "",
        })
        .collect();
    sort_scores(&scores, dir)
}

/// `clampZsetScoreWidth` (`RVV:1959-1964`): at least 120, at most the container minus 300 (never below 120);
/// the container is 900 until measured.
pub fn clamp_zset_score_width(width: f32, container: Option<f32>) -> f32 {
    let container = container.filter(|width| *width > 0.).unwrap_or(UNMEASURED_CONTAINER);
    let max = MIN_SCORE_WIDTH.max(container - 300.);
    width.max(MIN_SCORE_WIDTH).min(max)
}

// ---------------------------------------------------------------------------------------------------------
// The kind
// ---------------------------------------------------------------------------------------------------------

/// The open inline edit: the row (its member's raw base64, `zsetInlineEditKey`) and its two inputs.
struct InlineEdit {
    key: String,
    score: Entity<InputState>,
    member: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

/// The state the header, the rows and the handlers share (closures are `'static`, the kind is `&self`).
pub struct ZsetState {
    dir: Cell<SortDir>,
    score_width: Cell<f32>,
    /// `(pointer x in window px, score width in design px)` while the resize handle is held.
    drag: Cell<Option<(f32, f32)>>,
    /// The header's bounds as last painted (`zsetTableRef.clientWidth`).
    container: Rc<Cell<Bounds<Pixels>>>,
    bar: RefCell<Option<Entity<AddRowBar>>>,
    edit: RefCell<Option<InlineEdit>>,
    /// `savingZsetMember`.
    saving: Cell<bool>,
}

impl ZsetState {
    /// The Score column's width in design px.
    pub fn score_width(&self) -> f32 {
        self.score_width.get()
    }

    /// `resizeZsetColumns` (`RVV:1975-1978`): `start width + delta`, clamped by the measured container.
    pub fn resize_by(&self, delta_design_px: f32, container_design_px: Option<f32>) -> f32 {
        let start = self.drag.get().map_or(self.score_width.get(), |(_, width)| width);
        let width = clamp_zset_score_width(start + delta_design_px, container_design_px);
        self.score_width.set(width);
        width
    }

    /// The direction the shown rows are sorted in.
    pub fn sort_dir(&self) -> SortDir {
        self.dir.get()
    }

    /// The add bar (a test seam).
    pub fn add_bar(&self) -> Option<Entity<AddRowBar>> {
        self.bar.borrow().clone()
    }

    /// The raw base64 of the member being edited inline (`editingZsetMemberKey`).
    pub fn editing_key(&self) -> Option<String> {
        self.edit.borrow().as_ref().map(|edit| edit.key.clone())
    }

    /// `savingZsetMember`.
    pub fn is_saving(&self) -> bool {
        self.saving.get()
    }

    /// The score and member inputs of the open inline edit (a test seam).
    pub fn inline_inputs(&self) -> Option<(Entity<InputState>, Entity<InputState>)> {
        self.edit.borrow().as_ref().map(|edit| (edit.score.clone(), edit.member.clone()))
    }

    fn is_editing(&self, item: &Item) -> bool {
        match (item, self.edit.borrow().as_ref()) {
            (Item::Zset(item), Some(edit)) => edit.key == item.member.raw_base64,
            _ => false,
        }
    }
}

pub struct ZsetRows(Rc<ZsetState>);

impl ZsetRows {
    pub fn new() -> Self {
        ZsetRows(Rc::new(ZsetState {
            dir: Cell::new(SortDir::Asc),
            score_width: Cell::new(DEFAULT_SCORE_WIDTH),
            drag: Cell::new(None),
            container: Rc::default(),
            bar: RefCell::new(None),
            edit: RefCell::new(None),
            saving: Cell::new(false),
        }))
    }
}

impl Default for ZsetRows {
    fn default() -> Self {
        Self::new()
    }
}

impl Deref for ZsetRows {
    type Target = ZsetState;
    fn deref(&self) -> &ZsetState {
        &self.0
    }
}

/// `zsetAdd` (`RVV:2507-2517`).
fn submit(pane: &mut CollectionPane, bar: &Entity<AddRowBar>, window: &mut Window, cx: &mut Context<CollectionPane>) {
    let values = bar.read(cx).values(cx);
    let score = values.first().cloned().unwrap_or_default();
    let member = values.get(1).cloned().unwrap_or_default();
    if js_trim(&member).is_empty() {
        let message = t(cx, "redis.memberRequired");
        pane.toast(message, TOAST_MS, cx);
        return;
    }
    let write = pane.backend().zadd(pane.key().clone(), member, add_score(&score));
    run_add(pane, bar, write, window, cx);
}

/// `startZsetInlineEdit` (`RVV:1996-2008`): one row at a time, only for a UTF-8 and editable member.
fn start_inline_edit(
    state: &Rc<ZsetState>,
    pane: &mut CollectionPane,
    ix: usize,
    window: &mut Window,
    cx: &mut Context<CollectionPane>,
) {
    let Some(Item::Zset(item)) = pane.state().items().get(ix) else { return };
    let Some(member) = blob_text(&item.member) else { return };
    if state.saving.get() || state.edit.borrow().is_some() || !can_edit_member(MemberKind::Zset, Some(&item.member)) {
        return;
    }
    let (key, score) = (item.member.raw_base64.clone(), item.score.clone());
    let score_input = cx.new(|cx| {
        let mut input = InputState::new(window, cx);
        input.set_value(score, window, cx);
        input
    });
    let member_input = cx.new(|cx| {
        let mut input = InputState::new(window, cx);
        input.set_value(member, window, cx);
        input
    });
    let mut subscriptions = Vec::new();
    for input in [&score_input, &member_input] {
        let state = state.clone();
        subscriptions.push(cx.subscribe_in(input, window, move |pane, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                save_inline_edit(&state, pane, window, cx);
            }
        }));
    }
    *state.edit.borrow_mut() =
        Some(InlineEdit { key, score: score_input, member: member_input, _subscriptions: subscriptions });
    pane.set_zset_inline_edit(true, cx);
}

/// `resetZsetInlineEdit` and the pane's draft flag.
fn close_inline_edit(state: &ZsetState, pane: &mut CollectionPane, cx: &mut Context<CollectionPane>) {
    *state.edit.borrow_mut() = None;
    pane.set_zset_inline_edit(false, cx);
}

/// `cancelZsetInlineEdit` (`RVV:2010-2013`): ignored while saving.
fn cancel_inline_edit(state: &ZsetState, pane: &mut CollectionPane, cx: &mut Context<CollectionPane>) {
    if state.saving.get() {
        return;
    }
    close_inline_edit(state, pane, cx);
}

/// `saveZsetInlineEdit` (`RVV:2015-2047`).
fn save_inline_edit(
    state: &Rc<ZsetState>,
    pane: &mut CollectionPane,
    window: &mut Window,
    cx: &mut Context<CollectionPane>,
) {
    let Some((key, score_input, member_input)) =
        state.edit.borrow().as_ref().map(|edit| (edit.key.clone(), edit.score.clone(), edit.member.clone()))
    else {
        return;
    };
    let found = pane.state().items().iter().find_map(|item| match item {
        Item::Zset(item) if item.member.raw_base64 == key => {
            blob_text(&item.member).map(|member| (member, item.score.clone()))
        }
        _ => None,
    });
    // `originalMember == null || savingZsetMember`: nothing happens (the row is gone or binary).
    let Some((original, expected)) = found else { return };
    if state.saving.get() {
        return;
    }
    let score_text = js_trim(score_input.read(cx).value().as_ref()).to_owned();
    let member_text = member_input.read(cx).value().to_string();
    if score_text.is_empty() || !is_valid_zset_score(&score_text) {
        let message = t(cx, "redis.createScoreInvalid");
        pane.toast(message, TOAST_MS, cx);
        return;
    }
    if js_trim(&member_text).is_empty() {
        let message = t(cx, "redis.memberRequired");
        pane.toast(message, TOAST_MS, cx);
        return;
    }
    state.saving.set(true);
    cx.notify();
    let write = pane.backend().zset_update(pane.key().clone(), original, expected, member_text, score_text);
    let viewer = pane.viewer().clone();
    let state = state.clone();
    cx.spawn_in(window, async move |this, cx| {
        let written = write.await;
        let proceed = this
            .update(cx, |pane, cx| match written {
                Ok(used_acl_compatibility) => {
                    if used_acl_compatibility {
                        let message = t(cx, "redis.zsetAclCompatibilityWarning");
                        pane.toast(message, WARNING_TOAST_MS, cx);
                    }
                    close_inline_edit(&state, pane, cx);
                    true
                }
                Err(message) => {
                    // The inline edit stays open with the typed text.
                    pane.toast(message, TOAST_MS, cx);
                    state.saving.set(false);
                    cx.notify();
                    false
                }
            })
            .unwrap_or(false);
        if !proceed {
            return;
        }
        let outcome = RedisValueViewer::reload_foreground(&viewer, cx).await;
        let _ = this.update(cx, |pane, cx| {
            if let LoadOutcome::Failed(message) = &outcome {
                let text = t_args(cx, "redis.updateAppliedRefreshFailed", &[("message", message.as_str())]);
                pane.toast(text, WARNING_TOAST_MS, cx);
            }
            state.saving.set(false);
            cx.notify();
        });
    })
    .detach();
}

/// An input of the inline edit: the add bar's bordered box around a kit input.
fn edit_input(
    id: &'static str,
    state: &Entity<InputState>,
    saving: bool,
    mono: bool,
    theme: &DbxTheme,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex_1()
        .min_w_0()
        .h(ds(24.))
        .flex()
        .items_center()
        .overflow_hidden()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.input)
        .bg(theme.background)
        .when(mono, |input| input.font_family("Menlo"))
        .child(
            Input::new(state)
                .appearance(false)
                .bordered(false)
                .disabled(saving)
                .h(ds(22.))
                .px(ds(8.))
                .text_size(if mono { ds(14.) } else { ds(12.) }),
        )
}

impl ZsetRows {
    /// The Score header: the sort button (label and arrow, one `.hover()`) and the resize handle on its right
    /// edge.
    fn score_header(&self, theme: &DbxTheme, cx: &mut Context<CollectionPane>) -> gpui_kit::Stateful<gpui_kit::Div> {
        let name = match self.dir.get() {
            SortDir::Asc => IconName::ArrowUp,
            SortDir::Desc => IconName::ArrowDown,
        };
        let state = self.0.clone();
        let handle = div()
            .id("redis-zset-resize")
            .debug_selector(|| "redis-zset-resize".into())
            .absolute()
            .top_0()
            .right_0()
            .h_full()
            .w(ds(6.))
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    state.drag.set(Some((f32::from(event.position.x), state.score_width.get())));
                    cx.notify();
                }),
            );
        cell(Some(self.score_width.get()), true, theme)
            .id("redis-zset-sort-score")
            .debug_selector(|| "redis-zset-sort-score".into())
            .relative()
            .gap(ds(4.))
            .py(ds(4.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .text_color(theme.muted_foreground)
            .cursor_pointer()
            .hover({
                let accent = with_opacity(theme.accent, 0.5);
                move |style| style.bg(accent)
            })
            .child("Score")
            .child(icon(name, 12., theme.muted_foreground))
            .child(handle)
            .on_click(cx.listener(|pane, _: &ClickEvent, window, cx| pane.toggle_zset_sort(window, cx)))
    }
}

impl CollectionRowKind for ZsetRows {
    fn attach(&self, _pane: &WeakEntity<CollectionPane>, window: &mut Window, cx: &mut Context<CollectionPane>) {
        let spec = AddRowSpec {
            inputs: vec![
                AddRowInput { placeholder: "score", width: 80. },
                AddRowInput { placeholder: "member", width: 128. },
            ],
            button: "Add",
        };
        let bar = cx.new(|cx| AddRowBar::new(spec, window, cx));
        cx.subscribe_in(&bar, window, |pane, bar, event: &AddRowEvent, window, cx| {
            let AddRowEvent::Submit = event;
            submit(pane, bar, window, cx);
        })
        .detach();
        *self.bar.borrow_mut() = Some(bar);
    }

    fn header(&self, theme: &DbxTheme, cx: &mut Context<CollectionPane>) -> AnyElement {
        let state = self.0.clone();
        let container = state.container.clone();
        let dragging = state.drag.get().is_some();
        let (move_state, up_state) = (state.clone(), state.clone());
        let move_pane = cx.weak_entity();
        let up_pane = cx.weak_entity();
        let probe = canvas(
            move |bounds, _, _| container.set(bounds),
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                window.set_window_cursor_style(CursorStyle::ResizeColumn);
                let (state, pane) = (move_state.clone(), move_pane.clone());
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let Some((start_x, _)) = state.drag.get() else { return };
                    let scale = f32::from(ds_px_cx(1., cx)).max(0.01);
                    let delta = (f32::from(event.position.x) - start_x) / scale;
                    let container = f32::from(state.container.get().size.width) / scale;
                    state.resize_by(delta, Some(container));
                    let _ = pane.update(cx, |_, cx| cx.notify());
                });
                let (state, pane) = (up_state.clone(), up_pane.clone());
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && state.drag.get().is_some() {
                        state.drag.set(None);
                        let _ = pane.update(cx, |_, cx| cx.notify());
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        h_flex()
            .id("redis-collection-header")
            .debug_selector(|| "redis-collection-header".into())
            .relative()
            .w_full()
            .flex_none()
            .border_b_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.5))
            .child(header_cell("#", Some(INDEX_WIDTH), true, theme).justify_center())
            .child(self.score_header(theme, cx))
            .child(header_cell("Member", None, false, theme))
            .child(div().flex_none().w(ds(ACTIONS_WIDTH)))
            .child(probe)
            .into_any_element()
    }

    fn row(&self, ctx: &RowCtx<'_>, _window: &mut Window, cx: &mut Context<CollectionPane>) -> AnyElement {
        let theme = ctx.theme;
        let Item::Zset(item) = ctx.item else { return div().into_any_element() };
        // The text flag came with the page's previews: a render never decodes the member.
        let has_text = ctx.preview.text_ok;
        let editable = has_text && can_edit_member(MemberKind::Zset, Some(&item.member));
        let ix = ctx.ix;
        let state = self.0.clone();
        let index_cell = cell(Some(INDEX_WIDTH), true, theme)
            .justify_center()
            .text_size(ds(12.))
            .text_color(theme.muted_foreground)
            .child((ctx.position + 1).to_string());
        let row = h_flex().size_full().items_center().child(index_cell);

        if let Some((score_input, member_input)) = self.is_editing(ctx.item).then(|| self.inline_inputs()).flatten() {
            let saving = state.saving.get();
            let save_icon = if saving { IconName::LoaderCircle } else { IconName::Save };
            let save = icon_button("redis-zset-save", save_icon, 20., 12., ButtonVariant::Ghost, saving, theme)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            let save = if saving {
                save
            } else {
                let state = state.clone();
                save.on_click(cx.listener(move |pane, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    save_inline_edit(&state, pane, window, cx);
                }))
            };
            let cancel = icon_button("redis-zset-cancel", IconName::X, 20., 12., ButtonVariant::Ghost, saving, theme)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            let cancel = if saving {
                cancel
            } else {
                let state = state.clone();
                cancel.on_click(cx.listener(move |pane, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    cancel_inline_edit(&state, pane, cx);
                }))
            };
            let escape_state = state.clone();
            return row
                .capture_action(cx.listener(move |pane, _: &Escape, _, cx| {
                    cancel_inline_edit(&escape_state, pane, cx);
                    cx.stop_propagation();
                }))
                .child(
                    div()
                        .h_full()
                        .flex()
                        .items_center()
                        .flex_none()
                        .w(ds(state.score_width.get()))
                        .px(ds(12.))
                        .border_r_1()
                        .border_color(theme.border)
                        .child(edit_input("redis-zset-edit-score", &score_input, saving, false, theme)),
                )
                .child(div().h_full().flex().items_center().flex_1().min_w_0().px(ds(12.)).child(edit_input(
                    "redis-zset-edit-member",
                    &member_input,
                    saving,
                    true,
                    theme,
                )))
                .child(
                    actions_cell(ACTIONS_WIDTH)
                        .child(with_tooltip(save, true, t(cx, "grid.save")))
                        .child(with_tooltip(cancel, true, t(cx, "grid.discard"))),
                )
                .into_any_element();
        }

        // `:disabled="editingZsetMemberKey !== null || redisBlobText(member) == null || !canEdit..."`.
        let edit_disabled = self.edit.borrow().is_some() || !editable;
        let edit = row_action_button(
            SharedString::from(format!("redis-row-edit-{}", ctx.position)),
            IconName::Pencil,
            false,
            edit_disabled,
            theme,
        );
        let edit = if edit_disabled {
            edit
        } else {
            let state = state.clone();
            edit.on_click(cx.listener(move |pane, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                start_inline_edit(&state, pane, ix, window, cx);
            }))
        };
        let edit = with_tooltip(edit, true, t(cx, "redis.editMember"));
        // `requestZsetRemove(null | "")` does nothing; the button is disabled for a binary member.
        let remove = delete_button(
            ctx,
            !has_text,
            move |pane, window, cx| {
                let Some(Item::Zset(item)) = pane.state().items().get(ix) else { return };
                let Some(member) = blob_text(&item.member).filter(|member| !member.is_empty()) else { return };
                let shown = sanitize_display_text(&member);
                pane.request_member_delete(
                    "dangerDialog.redisSetMemberDetails",
                    vec![("member", shown)],
                    move |backend: &Rc<dyn RedisValueBackend>, key: &KeyRef| backend.zrem(key.clone(), member),
                    window,
                    cx,
                );
            },
            cx,
        );
        row.child(
            cell(Some(state.score_width.get()), true, theme)
                .text_size(ds(12.))
                .text_color(theme.muted_foreground)
                .child(item.score.clone()),
        )
        .child(cell(None, false, theme).child(ctx.preview.primary.clone()))
        .child(
            actions_cell(ACTIONS_WIDTH)
                .child(view_button(ctx, cx))
                .child(edit)
                .child(member_copy_button(ctx, cx))
                .child(remove),
        )
        .into_any_element()
    }

    fn add_row(&self, _window: &mut Window, _cx: &mut Context<CollectionPane>) -> Option<AnyElement> {
        self.bar.borrow().clone().map(|bar| bar.into_any_element())
    }

    /// `sortedZsetItems`.
    fn sorted(&self, items: &[Item]) -> Vec<usize> {
        sort_zset(items, self.dir.get())
    }

    fn set_sort_state(&self, sort: Sort) {
        self.dir.set(sort.zset_dir);
    }

    fn saver(&self) -> Option<Rc<dyn MemberSaver>> {
        Some(Rc::new(ZsetSaver))
    }

    /// `load()` resets the inline edit when its row is not among the loaded items (`RVV:1562-1564`): the page
    /// that replaced the rows no longer holds the edited member, so the pencils, Refresh and the sort come back.
    fn on_page_applied(&self, pane: &mut CollectionPane, cx: &mut Context<CollectionPane>) {
        let Some(key) = self.editing_key() else { return };
        let present = pane.state().items().iter().any(|item| match item {
            Item::Zset(item) => item.member.raw_base64 == key,
            _ => false,
        });
        if !present {
            close_inline_edit(&self.0, pane, cx);
        }
    }

    /// A zset row has no row click (`RVV:3191`): the eye button opens the member.
    fn row_clickable(&self) -> bool {
        false
    }

    /// Highlighted only while edited inline (`RVV:3191`).
    fn row_highlighted(&self, item: &Item, _selected: bool) -> bool {
        self.is_editing(item)
    }
}

// ---------------------------------------------------------------------------------------------------------
// The save
// ---------------------------------------------------------------------------------------------------------

/// `saveMemberEdit`'s zset arm (`RVV:2115-2125`): `zset_update(member, score, new member, score)`: the loaded
/// score goes to both the expected and the new score. The dialog context becomes `{ member: new, score }`.
pub struct ZsetSaver;

impl MemberSaver for ZsetSaver {
    fn save(
        &self,
        backend: &Rc<dyn RedisValueBackend>,
        key: &KeyRef,
        edit: &MemberEdit,
    ) -> LocalBoxFuture<'static, Result<SaveDone, String>> {
        // `if (!context.member) return`: an empty member is as good as none.
        let MemberContext::Zset { member: Some(old), score, .. } = &edit.context else {
            return Box::pin(async { Err(String::new()) });
        };
        if old.is_empty() {
            return Box::pin(async { Err(String::new()) });
        }
        let write = backend.zset_update(key.clone(), old.clone(), score.clone(), edit.value.clone(), score.clone());
        let next = MemberContext::Zset { member: Some(edit.value.clone()), score: score.clone(), can_edit: true };
        Box::pin(async move {
            let used_acl_compatibility = write.await?;
            let warning = used_acl_compatibility.then_some(("redis.zsetAclCompatibilityWarning", WARNING_TOAST_MS));
            Ok(SaveDone { next, warning })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_number_follows_the_string_to_number_grammar() {
        let cases: [(&str, f64); 14] = [
            ("1", 1.0),
            (" 5 ", 5.0),
            ("", 0.0),
            ("  ", 0.0),
            ("1e3", 1000.0),
            (".5", 0.5),
            ("5.", 5.0),
            ("0x10", 16.0),
            ("0b11", 3.0),
            ("0o7", 7.0),
            ("-1.5", -1.5),
            ("+2", 2.0),
            ("Infinity", f64::INFINITY),
            ("-Infinity", f64::NEG_INFINITY),
        ];
        for (input, expected) in cases {
            assert_eq!(js_number(input), expected, "{input:?}");
        }
        for input in ["abc", "1,5", "1_0", "1e", "--1", "+-1", "-0x10", "0x", ".", "+", "infinity", "NaN", "1 2"] {
            assert!(js_number(input).is_nan(), "{input:?}");
        }
        assert!(js_number("-0").is_sign_negative());
    }

    #[test]
    fn clamp_follows_vue() {
        assert_eq!(clamp_zset_score_width(50., Some(1000.)), 120.);
        assert_eq!(clamp_zset_score_width(900., Some(1000.)), 700.);
        assert_eq!(clamp_zset_score_width(300., Some(1000.)), 300.);
        assert_eq!(clamp_zset_score_width(500., Some(200.)), 120.);
        assert_eq!(clamp_zset_score_width(2000., None), 600.);
    }

    #[test]
    fn merge_sort_is_stable_and_total() {
        assert_eq!(sort_scores(&["2", "2", "1", "2"], SortDir::Asc), vec![2, 0, 1, 3]);
        assert_eq!(sort_scores(&["2", "2", "1", "2"], SortDir::Desc), vec![0, 1, 3, 2]);
        // An inconsistent comparator (NaN text fallback mixed with numbers) must not panic.
        let scores: Vec<String> = (0..200).map(|i| if i % 3 == 0 { format!("x{i}") } else { i.to_string() }).collect();
        let scores: Vec<&str> = scores.iter().map(String::as_str).collect();
        assert_eq!(sort_scores(&scores, SortDir::Asc).len(), 200);
    }
}
