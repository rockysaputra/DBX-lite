//! `components/editor/DangerConfirmDialog.vue`: the destructive confirmation shared by the SQL
//! editor (dangerous SQL, production writes, read-only unlock) and, later, Delete Row (P2.6).
//!
//! It is generic: a title, a message, optional details, the code to review, a confirm label,
//! the "do not ask again" switch and an optional options fieldset ([`RadioFieldset`]). It does
//! not know what it confirms; it emits [`DangerConfirmEvent`] and the owner acts.
//!
//! Layering: the dialog is drawn in the window's prompt layer (`connection_dialog::overlay`), the
//! layer above gpui-component's dialogs, and closed by its own view id, never through
//! `window.close_dialog`. [`open_danger_confirm`] opens one at once; [`enqueue_danger_confirm`]
//! goes through the shared modal queue (FIFO, one prompt at a time, like the password and SSH
//! prompts) and returns a [`DangerTicket`] to await the answer.
//!
//! Vue shows the dialog with `Dialog`'s defaults, so Esc, the X button, Cancel and a click on the
//! backdrop all close it without confirming.

use crate::workspace::metrics::ds;
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use futures::channel::mpsc;
use futures::StreamExt as _;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::highlighter::SyntaxHighlighter;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _, Rope};
use gpui_kit::{
    div, percentage, prelude::*, rgb, svg, Animation, AnimationExt as _, AnyWindowHandle, App, AsyncApp, ClipboardItem,
    Context, Entity, EventEmitter, FocusHandle, FontWeight, HighlightStyle, IntoElement, KeyDownEvent, Render, Rgba,
    SharedString, Stateful, StyledText, Subscription, Task, Transformation, WeakEntity, WeakFocusHandle, Window,
};

use crate::connection_dialog::modal_queue::{
    self, button, button_frame, footer, ActiveModal, ButtonKind, PendingPrompt,
};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::text_input;
use crate::editor::themes::{EditorLook, ResolvedEditorTheme};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::objects::batch::BatchProgress;
use crate::settings::editor::EditorSettingsView;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::progress_bar::{progress_bar, BarTone};

/// `DialogContent` `sm:max-w-[480px]`.
pub const DANGER_CONFIRM_WIDTH: f32 = 480.;
/// `DANGER_PREVIEW_MAX_CHARACTERS`.
pub const DANGER_PREVIEW_MAX_CHARACTERS: usize = 8192;
/// `DANGER_PREVIEW_MAX_LINES`.
pub const DANGER_PREVIEW_MAX_LINES: usize = 200;
/// `window.setTimeout(..., 1500)`: how long the Copy button shows its check mark.
pub const COPIED_FLASH: Duration = Duration::from_millis(1500);
/// Tailwind `emerald-600` (`text-emerald-600`).
const EMERALD_600: u32 = 0x009966;
/// `max-h-40`.
const MAX_BLOCK_HEIGHT: f32 = 160.;

// ---------------------------------------------------------------- the bounded preview

/// `createBoundedTextPreview` (`lib/common/boundedTextPreview.ts`). Counts are in UTF-16 units,
/// as JavaScript's `length` and `slice` do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedTextPreview {
    pub head: String,
    pub tail: String,
    pub truncated: bool,
    pub omitted_characters: usize,
    pub omitted_lines: usize,
    pub total_characters: usize,
    pub total_lines: usize,
}

fn count_lines(units: &[u16]) -> usize {
    1 + units.iter().filter(|unit| **unit == 10).count()
}

fn is_high(unit: u16) -> bool {
    (0xd800..=0xdbff).contains(&unit)
}

fn is_low(unit: u16) -> bool {
    (0xdc00..=0xdfff).contains(&unit)
}

fn clamp_code_point_end(units: &[u16], end: usize) -> usize {
    if end == 0 || end >= units.len() {
        return end;
    }
    if is_high(units[end - 1]) && is_low(units[end]) {
        end - 1
    } else {
        end
    }
}

fn clamp_code_point_start(units: &[u16], start: usize) -> usize {
    if start == 0 || start >= units.len() {
        return start;
    }
    if is_high(units[start - 1]) && is_low(units[start]) {
        start + 1
    } else {
        start
    }
}

fn head_boundary(units: &[u16], max_characters: usize, max_lines: usize) -> usize {
    let character_boundary = units.len().min(max_characters);
    let mut lines = 1;
    for (index, unit) in units.iter().enumerate().take(character_boundary) {
        if *unit != 10 {
            continue;
        }
        lines += 1;
        if lines > max_lines {
            return index;
        }
    }
    clamp_code_point_end(units, character_boundary)
}

fn tail_boundary(units: &[u16], max_characters: usize, max_lines: usize) -> usize {
    let character_boundary = units.len().saturating_sub(max_characters);
    let mut lines = 1;
    for index in (character_boundary..units.len()).rev() {
        if units[index] != 10 {
            continue;
        }
        lines += 1;
        if lines > max_lines {
            return index + 1;
        }
    }
    clamp_code_point_start(units, character_boundary)
}

/// `createBoundedTextPreview(text, { maxCharacters, maxLines })`.
pub fn create_bounded_text_preview(text: &str, max_characters: usize, max_lines: usize) -> BoundedTextPreview {
    let units: Vec<u16> = text.encode_utf16().collect();
    let max_characters = max_characters.max(2);
    let max_lines = max_lines.max(2);
    let total_lines = count_lines(&units);
    if units.len() <= max_characters && total_lines <= max_lines {
        return BoundedTextPreview {
            head: text.to_string(),
            tail: String::new(),
            truncated: false,
            omitted_characters: 0,
            omitted_lines: 0,
            total_characters: units.len(),
            total_lines,
        };
    }
    let head_end = head_boundary(&units, max_characters.div_ceil(2), max_lines.div_ceil(2));
    let tail_start = head_end.max(tail_boundary(&units, max_characters / 2, max_lines / 2));
    let head = &units[..head_end];
    let tail = &units[tail_start..];
    let visible_lines = count_lines(head) + if tail.is_empty() { 0 } else { count_lines(tail) };
    BoundedTextPreview {
        head: String::from_utf16_lossy(head),
        tail: String::from_utf16_lossy(tail),
        truncated: true,
        omitted_characters: tail_start - head_end,
        omitted_lines: total_lines.saturating_sub(visible_lines),
        total_characters: units.len(),
        total_lines,
    }
}

/// `Number.prototype.toLocaleString()` for a count, en-US style (`1,234`).
fn group_digits(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

// ---------------------------------------------------------------- the options fieldset

/// The `options` slot of the read-only unlock dialog (`AppDialogs.vue:211-225`): a bordered
/// fieldset with a legend and one radio per choice. Reusable for any single-choice question.
pub struct RadioFieldset {
    id: &'static str,
    legend: SharedString,
    choices: Vec<(SharedString, SharedString)>,
    selected: usize,
}

impl RadioFieldset {
    /// `choices` are `(value, label)`; the first is selected.
    pub fn new(id: &'static str, legend: impl Into<SharedString>, choices: Vec<(SharedString, SharedString)>) -> Self {
        Self { id, legend: legend.into(), choices, selected: 0 }
    }

    /// The selected choice's value.
    pub fn selected_value(&self) -> &str {
        self.choices.get(self.selected).map_or("", |(value, _)| value.as_ref())
    }

    /// Selects the choice with `value` (an unknown value changes nothing).
    pub fn select(&mut self, value: &str, cx: &mut Context<Self>) {
        if let Some(index) = self.choices.iter().position(|(v, _)| v.as_ref() == value) {
            self.selected = index;
            cx.notify();
        }
    }

    /// The element id of the radio row for `value`.
    pub fn row_id(&self, value: &str) -> String {
        format!("{}-{value}", self.id)
    }
}

impl Render for RadioFieldset {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let this = cx.entity().downgrade();
        // `<fieldset class="mb-3 space-y-2 rounded-md border bg-muted/20 px-3 py-2">`: the legend
        // (`text-xs font-medium`, 16 px tall) sits on the top border, pushing the content down.
        let rows = self.choices.iter().enumerate().map(|(index, (value, label))| {
            let checked = index == self.selected;
            let row_id = self.row_id(value);
            let debug_id = row_id.clone();
            let this = this.clone();
            // The native radio: 13 px with `margin: 3px 3px 3px 4px`, `accent-primary`.
            let ring = div()
                .ml(ds(4.))
                .mr(ds(3.))
                .size(ds(13.))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .bg(theme.background)
                .border_color(if checked { theme.primary } else { with_opacity(theme.muted_foreground, 0.8) })
                .when(checked, |ring| ring.child(div().size(ds(7.)).rounded_full().bg(theme.primary)));
            h_flex()
                .id(SharedString::from(row_id))
                .debug_selector(move || debug_id.clone())
                .gap_2()
                .items_center()
                .text_size(ds(14.))
                .line_height(ds(20.))
                .text_color(theme.foreground)
                .cursor_pointer()
                .child(ring)
                .child(label.clone())
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |fieldset, cx| {
                        fieldset.selected = index;
                        cx.notify();
                    });
                })
        });
        div()
            .relative()
            .mb_3()
            .pt(ds(8.))
            .child(
                v_flex()
                    .id(self.id)
                    .debug_selector({
                        let id = self.id;
                        move || id.to_string()
                    })
                    .w_full()
                    .gap_2()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.2))
                    .px_3()
                    .pt(ds(15.))
                    .pb_2()
                    .children(rows),
            )
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(ds(13.))
                    .h(ds(16.))
                    .px(ds(2.))
                    .bg(theme.popover)
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(self.legend.clone()),
            )
    }
}

// ---------------------------------------------------------------- the dialog

/// What the dialog shows. Every text falls back to the `dangerDialog.*` default when `None` or
/// empty, as Vue's `title || t(...)` does.
pub struct DangerConfirm {
    /// `title`; default `dangerDialog.title`.
    pub title: Option<SharedString>,
    /// `message`; default `dangerDialog.message`.
    pub message: Option<SharedString>,
    /// `detailsText`: small muted text under the message (`whitespace-pre-line`, `max-h-40`).
    pub details: Option<String>,
    /// The code reviewed in the preview box.
    pub sql: String,
    /// `confirmLabel`; default `dangerDialog.confirm`.
    pub confirm_label: Option<SharedString>,
    /// `showSuppressToggle`: the "do not ask again" switch row.
    pub show_suppress: bool,
    /// `closeOnConfirm`. When false the dialog stays open after Confirm until the owner closes it
    /// ([`DangerTicket::close`] / [`DangerConfirmDialog::close`]).
    pub close_on_confirm: bool,
    /// The `options` slot. A concrete fieldset rather than Vue's slot, so the dialog can report
    /// the choice in [`DangerConfirmEvent::Confirmed::option`].
    pub options: Option<Entity<RadioFieldset>>,
    /// Destructive styling (red title, icon and confirm button, as Vue always draws it). False
    /// draws the title in the foreground colour and a primary confirm button.
    pub destructive: bool,
    /// `suppressToggleLabel`; default `dangerDialog.suppressFuturePrompts`.
    pub suppress_label: Option<SharedString>,
    /// The `options` array of the sidebar danger dialog (`ConnectionTree.vue:2822-2832`): checkboxes
    /// under the message. Each toggle is reported as [`DangerConfirmEvent::CheckToggled`].
    pub checks: Vec<DangerCheck>,
    /// Which overlay layer draws the dialog.
    pub layer: DangerLayer,
    /// `cancelable`: while loading, Cancel becomes "Cancel Query" ([`DangerConfirmEvent::CancelRunning`]).
    pub cancelable: bool,
    /// `textInput` of the sidebar danger dialog (`ConnectionTree.vue:2840-2843`): a labelled input under
    /// the options. Each edit is reported as [`DangerConfirmEvent::TextChanged`].
    pub text_input: Option<DangerTextInput>,
}

/// `SidebarDangerDialogRequest.textInput`: the MySQL AUTO_INCREMENT value.
#[derive(Clone, Debug, PartialEq)]
pub struct DangerTextInput {
    pub label: SharedString,
    /// The initial text.
    pub value: String,
    pub placeholder: SharedString,
    /// `inputmode="numeric"`: only a hint for touch keyboards in the browser; nothing is filtered (the
    /// SQL builder validates the value).
    pub numeric: bool,
}

/// One checkbox of the dialog (`SidebarDangerDialogOption`).
#[derive(Clone, Debug, PartialEq)]
pub struct DangerCheck {
    pub id: &'static str,
    pub label: SharedString,
    pub hint: SharedString,
    pub checked: bool,
    /// Shares a row with other compact checks (`min-w-32 flex-1`); the hint is a tooltip.
    pub compact: bool,
    /// Turns red while checked.
    pub danger: bool,
}

/// The overlay layer a dialog opens in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DangerLayer {
    /// The prompt layer (priority 150): the guard prompts and the editor's dialogs.
    #[default]
    Prompt,
    /// The dialog layer (priority 5): the object confirms. The guard prompts stack above it (R6).
    Dialog,
}

impl DangerConfirm {
    /// Dangerous SQL defaults: every text from `dangerDialog.*`, the suppress switch on, closing
    /// on confirm.
    pub fn new(sql: impl Into<String>) -> Self {
        Self {
            title: None,
            message: None,
            details: None,
            sql: sql.into(),
            confirm_label: None,
            show_suppress: false,
            close_on_confirm: true,
            options: None,
            destructive: true,
            suppress_label: None,
            checks: Vec::new(),
            layer: DangerLayer::Prompt,
            cancelable: false,
            text_input: None,
        }
    }
}

/// How the dialog ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DangerConfirmEvent {
    /// Confirm was pressed. `suppress` is the switch (false when it is not shown); `option` is
    /// the selected fieldset value.
    Confirmed { suppress: bool, option: Option<String> },
    /// Esc, X, Cancel or a click outside.
    Cancelled,
    /// A checkbox changed (`updateSidebarDangerDialogOption`); `checked` is the new state.
    CheckToggled { id: &'static str, checked: bool },
    /// "Cancel Query" while the confirmed operation runs (`cancel-running`).
    CancelRunning,
    /// The text input changed (`updateSidebarDangerDialogTextInput`); the new text.
    TextChanged(String),
}

/// The highlighted runs of one text, for the theme appearance they were computed with.
struct Highlighted {
    dark: bool,
    head: Vec<(Range<usize>, HighlightStyle)>,
    tail: Vec<(Range<usize>, HighlightStyle)>,
}

pub struct DangerConfirmDialog {
    spec: DangerConfirm,
    preview: BoundedTextPreview,
    highlighted: Option<Highlighted>,
    suppress: bool,
    wrap: bool,
    copied: bool,
    copy_flash: Option<Task<()>>,
    closed: bool,
    focus: FocusHandle,
    /// The queued dialog's ticket. Answers go straight into it: an emitted event is lost when
    /// closing the prompt released the last strong handle before the event was delivered.
    answers: Option<mpsc::UnboundedSender<DangerConfirmEvent>>,
    /// `loading`: the confirmed operation runs. Esc, X, Cancel, the backdrop and Confirm are ignored.
    loading: bool,
    /// `cancelRunningLoading`: Cancel Query was clicked and is being confirmed.
    cancel_running_loading: bool,
    /// `confirmDisabled`.
    confirm_disabled: bool,
    /// The focus the dialog layer took it from (the prompt layer restores its own).
    restore_focus: Option<WeakFocusHandle>,
    /// The input of `spec.text_input`, made when the dialog opens (it needs the window).
    text_state: Option<Entity<InputState>>,
    /// The input's last reported text.
    text_value: String,
    /// `progress` of the request: shown only while loading and with a total (`CT:2813`).
    progress: Option<BatchProgress>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DangerConfirmEvent> for DangerConfirmDialog {}

/// SQL highlight runs for `text` with the editor's highlighter and theme.
pub(crate) fn highlight_runs(
    text: &str,
    theme: &gpui_kit::component::highlighter::HighlightTheme,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut highlighter = SyntaxHighlighter::new("sql");
    let rope = Rope::from(text);
    highlighter.update(None, &rope, None);
    highlighter.styles(&(0..rope.len()), theme)
}

impl DangerConfirmDialog {
    fn new(spec: DangerConfirm, cx: &mut Context<Self>) -> Self {
        let preview = create_bounded_text_preview(&spec.sql, DANGER_PREVIEW_MAX_CHARACTERS, DANGER_PREVIEW_MAX_LINES);
        let text_value = spec.text_input.as_ref().map(|input| input.value.clone()).unwrap_or_default();
        Self {
            text_state: None,
            text_value,
            progress: None,
            _subscriptions: Vec::new(),
            spec,
            preview,
            highlighted: None,
            suppress: false,
            wrap: true,
            copied: false,
            copy_flash: None,
            closed: false,
            focus: cx.focus_handle(),
            answers: None,
            loading: false,
            cancel_running_loading: false,
            confirm_disabled: false,
            restore_focus: None,
        }
    }

    /// Tests: the dialog goes away without an answer, as when its window closes (the ticket's
    /// `next` then yields `None`).
    #[cfg(test)]
    pub(crate) fn drop_ticket_sender(&mut self) {
        self.answers = None;
    }

    /// Reports `event` to the ticket and to subscribers.
    fn report(&self, event: DangerConfirmEvent, cx: &mut Context<Self>) {
        self.send_answer(&event);
        cx.emit(event);
    }

    /// Makes the input of `spec.text_input` (every open path calls it once the window is known).
    fn attach_text_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(spec) = self.spec.text_input.clone() else { return };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(spec.placeholder).default_value(spec.value));
        self._subscriptions.push(cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                this.text_changed(text, cx);
            }
        }));
        self._subscriptions.push(cx.observe(&input, |_, _, cx| cx.notify()));
        self.text_state = Some(input);
    }

    /// `updateSidebarDangerDialogTextInput`: records `text` and reports it once.
    fn text_changed(&mut self, text: String, cx: &mut Context<Self>) {
        if self.closed || text == self.text_value {
            return;
        }
        self.text_value = text.clone();
        cx.notify();
        self.report(DangerConfirmEvent::TextChanged(text), cx);
    }

    /// The text input's current text (`""` without one).
    pub fn text_value(&self) -> &str {
        &self.text_value
    }

    /// Types `text` into the text input (test seam; a paste target). Reported like a keystroke.
    pub fn set_text_value(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.text_state.clone() else { return };
        let value = text.to_string();
        input.update(cx, |input, cx| input.set_value(value, window, cx));
        // `set_value` may not report a change to a subscriber in the same turn; `text_changed`
        // reports a text once, whichever path comes first.
        self.text_changed(text.to_string(), cx);
    }

    /// The progress block (`CT:2813-2821`): `progress` is drawn while the dialog is loading and the
    /// total is positive (`batchDropProgress.total > 0 ? … : undefined`, `RH:4908`).
    pub fn set_progress(&mut self, progress: Option<BatchProgress>, cx: &mut Context<Self>) {
        self.progress = progress;
        cx.notify();
    }

    /// The progress block's two texts, `completed / total` and `percent%`, when it is shown.
    pub fn progress_texts(&self) -> Option<(String, String)> {
        let progress = self.progress.filter(|progress| self.loading && progress.total > 0)?;
        Some((format!("{} / {}", progress.completed, progress.total), format!("{}%", progress.percent())))
    }

    /// Replaces the code to review and recomputes the bounded preview and its highlight.
    pub fn set_sql(&mut self, sql: String, cx: &mut Context<Self>) {
        self.preview = create_bounded_text_preview(&sql, DANGER_PREVIEW_MAX_CHARACTERS, DANGER_PREVIEW_MAX_LINES);
        self.spec.sql = sql;
        self.highlighted = None;
        cx.notify();
    }

    pub fn set_details(&mut self, details: Option<String>, cx: &mut Context<Self>) {
        self.spec.details = details;
        cx.notify();
    }

    pub fn set_confirm_label(&mut self, label: Option<SharedString>, cx: &mut Context<Self>) {
        self.spec.confirm_label = label;
        cx.notify();
    }

    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        self.loading = loading;
        cx.notify();
    }

    pub fn set_cancel_running_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        self.cancel_running_loading = loading;
        cx.notify();
    }

    pub fn set_confirm_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.confirm_disabled = disabled;
        cx.notify();
    }

    pub fn checks(&self) -> &[DangerCheck] {
        &self.spec.checks
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn is_confirm_disabled(&self) -> bool {
        self.confirm_disabled
    }

    /// `updateSidebarDangerDialogOption`: flips the check and reports it. Disabled while loading.
    pub fn toggle_check(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if self.closed || self.loading {
            return;
        }
        let Some(check) = self.spec.checks.iter_mut().find(|check| check.id == id) else { return };
        check.checked = !check.checked;
        let event = DangerConfirmEvent::CheckToggled { id, checked: check.checked };
        cx.notify();
        self.report(event, cx);
    }

    /// The "Cancel Query" button: only while loading, cancelable and not already cancelling.
    pub fn cancel_running(&mut self, cx: &mut Context<Self>) {
        if self.closed || !(self.loading && self.spec.cancelable) || self.cancel_running_loading {
            return;
        }
        self.report(DangerConfirmEvent::CancelRunning, cx);
    }

    /// Sends `event` to the ticket of a queued dialog (before the dialog closes).
    fn send_answer(&self, event: &DangerConfirmEvent) {
        if let Some(answers) = &self.answers {
            let _ = answers.unbounded_send(event.clone());
        }
    }

    /// `title || t("dangerDialog.title")`.
    pub fn title_text(&self, cx: &App) -> SharedString {
        non_empty(self.spec.title.as_ref()).unwrap_or_else(|| t(cx, "dangerDialog.title"))
    }

    /// `message || t("dangerDialog.message")`.
    pub fn message_text(&self, cx: &App) -> SharedString {
        non_empty(self.spec.message.as_ref()).unwrap_or_else(|| t(cx, "dangerDialog.message"))
    }

    /// `confirmLabel || t("dangerDialog.confirm")`.
    pub fn confirm_text(&self, cx: &App) -> SharedString {
        non_empty(self.spec.confirm_label.as_ref()).unwrap_or_else(|| t(cx, "dangerDialog.confirm"))
    }

    /// `suppressToggleLabel || t("dangerDialog.suppressFuturePrompts")`.
    pub fn suppress_text(&self, cx: &App) -> SharedString {
        non_empty(self.spec.suppress_label.as_ref()).unwrap_or_else(|| t(cx, "dangerDialog.suppressFuturePrompts"))
    }

    /// `detailsText` (`None` when the dialog shows no details).
    pub fn details_text(&self) -> Option<&str> {
        self.spec.details.as_deref().filter(|details| !details.is_empty())
    }

    /// The bounded preview of the code (head, tail and what was omitted).
    pub fn preview(&self) -> &BoundedTextPreview {
        &self.preview
    }

    pub fn wrap_lines(&self) -> bool {
        self.wrap
    }

    pub fn suppress_future_prompts(&self) -> bool {
        self.suppress
    }

    /// Whether the Copy button currently shows its check mark.
    pub fn copied(&self) -> bool {
        self.copied
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// Takes the dialog out of the prompt layer (by its own view id) without emitting. The owner
    /// calls it for a `close_on_confirm = false` dialog once it has acted.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        match self.spec.layer {
            DangerLayer::Prompt => overlay::close_prompt(cx.entity_id(), window, cx),
            DangerLayer::Dialog => {
                overlay::close_dialog(cx.entity_id(), window, cx);
                overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
                // Like the prompt layer: the layer's handle may be the last one, and an emit queued in
                // this update would be lost if the entity were released first.
                let keep = cx.entity();
                cx.defer(move |cx| cx.defer(move |_| drop(keep)));
            }
        }
        cx.notify();
    }

    /// `open = false`: closes and reports the cancellation. Ignored while `loading` (`DD:76`).
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed || self.loading {
            return;
        }
        self.send_answer(&DangerConfirmEvent::Cancelled);
        self.close(window, cx);
        cx.emit(DangerConfirmEvent::Cancelled);
    }

    /// `onConfirm`: closes first when `close_on_confirm`, then reports.
    pub fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // `DD:123`: a disabled button still fires on some synthetic paths, so guard here too.
        if self.closed || self.loading || self.confirm_disabled {
            return;
        }
        let suppress = self.spec.show_suppress && self.suppress;
        let option = self.spec.options.as_ref().map(|options| options.read(cx).selected_value().to_string());
        let event = DangerConfirmEvent::Confirmed { suppress, option };
        self.send_answer(&event);
        if self.spec.close_on_confirm {
            self.close(window, cx);
        } else if self.spec.layer == DangerLayer::Dialog {
            // `sidebarDangerDialogConfirming = true` before the run (`CT:1930-1932`): a second click
            // queued in the same frame is ignored. The owner clears it when the run settles.
            self.loading = true;
            cx.notify();
        }
        cx.emit(event);
    }

    /// `copyFullCode`: the full code (not the preview), then a check mark for 1.5 s.
    pub fn copy_full_text(&mut self, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.spec.sql.clone()));
        self.copied = true;
        self.copy_flash = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COPIED_FLASH).await;
            let _ = this.update(cx, |this, cx| {
                this.copied = false;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn toggle_wrap(&mut self, cx: &mut Context<Self>) {
        self.wrap = !self.wrap;
        cx.notify();
    }

    pub fn toggle_suppress(&mut self, cx: &mut Context<Self>) {
        self.suppress = !self.suppress;
        cx.notify();
    }

    fn highlight(&mut self, dark: bool, cx: &App) -> &Highlighted {
        if self.highlighted.as_ref().is_none_or(|h| h.dark != dark) {
            let look =
                cx.try_global::<EditorSettingsView>().map_or_else(EditorLook::defaults, EditorLook::from_settings);
            let theme = ResolvedEditorTheme::current(&look, None, cx);
            self.highlighted = Some(Highlighted {
                dark,
                head: highlight_runs(&self.preview.head, &theme.highlight),
                tail: highlight_runs(&self.preview.tail, &theme.highlight),
            });
        }
        self.highlighted.as_ref().expect("computed above")
    }
}

fn non_empty(text: Option<&SharedString>) -> Option<SharedString> {
    text.filter(|text| !text.is_empty()).cloned()
}

/// `Button variant="ghost"` of a fixed square size with one icon.
fn ghost_icon_button(
    id: &'static str,
    side: f32,
    icon: IconName,
    icon_size: f32,
    color: Rgba,
    background: Option<Rgba>,
    tooltip: Option<SharedString>,
    theme: &DbxTheme,
) -> Stateful<gpui_kit::Div> {
    let hover = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .size(ds(side))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(theme.radius_md)
        .cursor_pointer()
        .text_color(color)
        .when_some(background, |button, background| button.bg(background))
        .hover(move |style| style.bg(hover))
        .when_some(tooltip, |button, text| {
            button.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
        })
        .child(svg().path(icon.path()).size(ds(icon_size)).text_color(color))
}

impl Render for DangerConfirmDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let dark = theme.dark;
        self.highlight(dark, cx);
        let highlighted = self.highlighted.as_ref().expect("highlighted above");
        let mono = cx.theme().mono_font_family.clone();
        let accent = if self.spec.destructive { theme.destructive } else { theme.popover_foreground };

        let title = self.title_text(cx);
        let message = self.message_text(cx);
        let confirm_label = self.confirm_text(cx);
        let this = cx.entity().downgrade();
        let call = move |action: fn(&mut DangerConfirmDialog, &mut Window, &mut Context<DangerConfirmDialog>)| {
            let this = this.clone();
            move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |dialog, cx| action(dialog, window, cx));
            }
        };
        let cancel = call(DangerConfirmDialog::cancel);
        let cancel_x = call(DangerConfirmDialog::cancel);
        let confirm = call(DangerConfirmDialog::confirm);
        let outside = call(DangerConfirmDialog::cancel);
        let entity = cx.entity().downgrade();
        let this_running = cx.entity().downgrade();
        let layer = self.spec.layer;
        let ids = ids(layer);
        let (loading, cancelable) = (self.loading, self.spec.cancelable);
        let confirm_disabled = loading || self.confirm_disabled;
        let cancel_running_loading = self.cancel_running_loading;

        let header = v_flex().px_4().gap_2().child(
            // `DialogTitle`: `flex items-center gap-2 text-base leading-none font-medium text-destructive`.
            div()
                .debug_selector(|| "danger-title".into())
                .flex()
                .items_center()
                .gap_2()
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(accent)
                .child(svg().path(IconName::TriangleAlert.path()).size(ds(20.)).text_color(accent))
                .child(title),
        );

        let mut body = v_flex().px_4().py_4().min_w_0().child(
            div()
                .debug_selector(|| "danger-message".into())
                .mb_3()
                .text_size(ds(14.))
                .line_height(ds(20.))
                .text_color(theme.muted_foreground)
                .child(message),
        );
        if let Some(details) = self.spec.details.as_ref().filter(|details| !details.is_empty()) {
            body = body.child(
                div()
                    .id("danger-details")
                    .debug_selector(|| "danger-details".into())
                    .mb_3()
                    .max_h(ds(MAX_BLOCK_HEIGHT))
                    .overflow_y_scroll()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.muted_foreground)
                    .child(details.clone()),
            );
        }
        // The `options` slot in Vue's order (`CT:2812-2843`): progress, checkboxes, text input.
        if let (Some((count, percent)), Some(progress)) = (self.progress_texts(), self.progress) {
            body = body.child(progress_block(count, percent, progress.percent(), &theme));
        }
        if !self.spec.checks.is_empty() {
            let this = cx.entity().downgrade();
            body = body.child(checks_row(&self.spec.checks, loading, &theme, move |id, cx| {
                let _ = this.update(cx, |dialog, cx| dialog.toggle_check(id, cx));
            }));
        }
        if let Some(options) = &self.spec.options {
            body = body.child(options.clone());
        }
        if let (Some(spec), Some(input)) = (&self.spec.text_input, &self.text_state) {
            // `<label class="mb-3 grid gap-1.5 rounded-md border bg-muted/20 px-3 py-2 text-sm">`.
            body = body.child(
                v_flex()
                    .debug_selector(|| "danger-text-input".into())
                    .mb_3()
                    .gap(ds(6.))
                    .px_3()
                    .py_2()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.2))
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .child(div().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(spec.label.clone()))
                    .child(text_input(input)),
            );
        }
        if !self.spec.sql.is_empty() {
            let wrap = self.wrap;
            let copied = self.copied;
            let code_block = |id: &'static str, text: &str, runs: &[(Range<usize>, HighlightStyle)]| {
                let styled = StyledText::new(text.to_string()).with_highlights(runs.to_vec());
                div().id(id).debug_selector(move || id.to_string()).when(wrap, |pre| pre.w_full()).child(styled)
            };
            let mut preview_box = div()
                .id("danger-code-preview")
                .debug_selector(|| "danger-code-preview".into())
                .max_h(ds(MAX_BLOCK_HEIGHT))
                .min_w_0()
                .px_3()
                .py_3()
                .rounded(ds(4.))
                .bg(theme.muted)
                .font_family(mono)
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(theme.foreground)
                .when(wrap, |box_| box_.overflow_y_scroll())
                .when(!wrap, |box_| box_.overflow_scroll().whitespace_nowrap())
                .child(code_block("danger-code-head", &self.preview.head, &highlighted.head));
            if self.preview.truncated {
                let message = t_args(
                    cx,
                    "dangerDialog.previewTruncated",
                    &[
                        ("lines", &group_digits(self.preview.omitted_lines)),
                        ("characters", &group_digits(self.preview.omitted_characters)),
                    ],
                );
                preview_box = preview_box.child(
                    // `my-2 rounded border border-border/70 bg-background/70 px-2 py-1.5 text-center
                    // text-[11px] leading-4 text-muted-foreground whitespace-normal`.
                    div()
                        .debug_selector(|| "danger-preview-truncated".into())
                        .my_2()
                        .px_2()
                        .py(ds(6.))
                        .rounded(ds(4.))
                        .border_1()
                        .border_color(with_opacity(theme.border, 0.7))
                        .bg(with_opacity(theme.background, 0.7))
                        .text_center()
                        .text_size(ds(11.))
                        .line_height(ds(16.))
                        .text_color(theme.muted_foreground)
                        .whitespace_normal()
                        .child(message),
                );
            }
            if !self.preview.tail.is_empty() {
                preview_box = preview_box.child(code_block("danger-code-tail", &self.preview.tail, &highlighted.tail));
            }
            let this_copy = cx.entity().downgrade();
            let this_wrap = cx.entity().downgrade();
            let copy = ghost_icon_button(
                "danger-copy",
                24.,
                if copied { IconName::Check } else { IconName::Copy },
                14.,
                if copied { rgb(EMERALD_600) } else { theme.muted_foreground },
                None,
                Some(t(cx, "dangerDialog.copyFullText")),
                &theme,
            )
            .on_click(move |_, _, cx| {
                let _ = this_copy.update(cx, |dialog, cx| dialog.copy_full_text(cx));
            });
            let wrap_button = ghost_icon_button(
                "danger-wrap",
                24.,
                IconName::TextWrap,
                14.,
                if wrap { theme.foreground } else { theme.muted_foreground },
                wrap.then_some(theme.accent),
                Some(t(cx, "dangerDialog.wrapLines")),
                &theme,
            )
            .on_click(move |_, _, cx| {
                let _ = this_wrap.update(cx, |dialog, cx| dialog.toggle_wrap(cx));
            });
            body = body.child(
                v_flex()
                    .debug_selector(|| "danger-code-container".into())
                    .min_w_0()
                    .child(
                        // `mb-1 flex items-center justify-end gap-0.5`.
                        h_flex().mb_1().justify_end().gap(ds(2.)).child(copy).child(wrap_button),
                    )
                    .child(preview_box),
            );
        }
        if self.spec.show_suppress {
            let label = self.suppress_text(cx);
            let this_switch = cx.entity().downgrade();
            let on = self.suppress;
            let (border, track) = match (on, theme.dark) {
                (true, _) => (theme.primary, theme.primary),
                (false, false) => (with_opacity(theme.border, 0.8), theme.input),
                (false, true) => (with_opacity(theme.border, 0.9), with_opacity(theme.input, 0.8)),
            };
            let thumb = if on {
                theme.primary_foreground
            } else if theme.dark {
                theme.foreground
            } else {
                theme.background
            };
            let switch = div()
                .id("danger-confirm-suppress")
                .debug_selector(|| "danger-confirm-suppress".into())
                .flex()
                .items_center()
                .flex_shrink_0()
                .w(ds(32.))
                .h(ds(18.4))
                .rounded_full()
                .border_1()
                .border_color(border)
                .bg(track)
                .cursor_pointer()
                .child(div().size(ds(16.)).ml(ds(if on { 14. } else { 0. })).rounded_full().bg(thumb))
                .on_click(move |_, _, cx| {
                    let _ = this_switch.update(cx, |dialog, cx| dialog.toggle_suppress(cx));
                });
            body = body.child(
                // `mt-3 flex items-center justify-between gap-4 rounded-md border bg-muted/20 px-3 py-2`.
                h_flex()
                    .debug_selector(|| "danger-suppress-row".into())
                    .mt_3()
                    .justify_between()
                    .gap_4()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.2))
                    .child(div().text_size(ds(14.)).line_height(ds(20.)).child(label))
                    .child(switch),
            );
        }

        let confirm_kind = if self.spec.destructive { ButtonKind::Destructive } else { ButtonKind::Primary };
        // `DD:176-184`: while loading and cancelable, Cancel becomes "Cancel Query" (disabled, with a
        // spinner, while the cancel is confirmed); otherwise it is disabled while loading. Confirm is
        // disabled while loading or `confirmDisabled` and shows a spinner while loading.
        let cancel_button = if loading && cancelable {
            button_frame(ids.cancel_running, ButtonKind::Outline, cancel_running_loading, &theme, move |_, _, cx| {
                let _ = this_running.update(cx, |dialog, cx| dialog.cancel_running(cx));
            })
            .gap(ds(6.))
            .children(cancel_running_loading.then(|| spinner("danger-cancel-running-spinner", theme.foreground)))
            .child(t(cx, "dangerDialog.cancelRunning"))
        } else {
            button(
                ids.cancel,
                t(cx, "dangerDialog.cancel"),
                ButtonKind::Outline,
                loading,
                &theme,
                move |_, window, cx| cancel(window, cx),
            )
        };
        let confirm_color = if self.spec.destructive { theme.destructive } else { theme.primary_foreground };
        let confirm_button =
            button_frame(ids.confirm, confirm_kind, confirm_disabled, &theme, move |_, window, cx| confirm(window, cx))
                .gap(ds(6.))
                .children(loading.then(|| spinner("danger-confirm-spinner", confirm_color)))
                .child(confirm_label);
        let footer_row = footer(&theme).child(cancel_button).child(confirm_button);

        // `DialogContent`: `relative grid gap-4 p-4 text-sm`; the footer spans the full width.
        let content = v_flex()
            .id(ids.root)
            .debug_selector(move || ids.root.into())
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .pt_4()
            .gap_4()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = entity.update(cx, |dialog, cx| dialog.cancel(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                // A guard prompt stacked above the dialog layer (R6) takes the clicks; they are not
                // outside clicks of the dialog under it.
                let covered = layer == DangerLayer::Dialog
                    && overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                if !covered {
                    outside(window, cx);
                }
            })
            .child(header)
            .child(body)
            .child(footer_row)
            .child(
                // The `DialogClose` ghost `icon-sm` button: `absolute top-2 right-2`.
                div().absolute().top_2().right_2().child(
                    ghost_icon_button(ids.close, 28., IconName::X, 16., theme.popover_foreground, None, None, &theme)
                        .on_click(move |_, window, cx| cancel_x(window, cx)),
                ),
            );
        match layer {
            DangerLayer::Prompt => content.into_any_element(),
            // The dialog layer draws only a backdrop; the surface (`DialogContent.vue`: `w-full
            // max-w-*` in a `p-4` grid that centres it) is ours.
            DangerLayer::Dialog => div()
                .size_full()
                .p(ds(overlay::VIEWPORT_MARGIN))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    v_flex()
                        .id("object-confirm-surface")
                        .debug_selector(|| "object-confirm-surface".into())
                        .w(ds(DANGER_CONFIRM_WIDTH))
                        .max_w_full()
                        .max_h_full()
                        .overflow_hidden()
                        .bg(theme.popover)
                        .text_color(theme.popover_foreground)
                        .border_1()
                        .border_color(theme.border)
                        .rounded(theme.radius_lg)
                        .shadow_lg()
                        .child(content)
                        // Modal like the connection dialog (`dialog.rs`) and the prompt layer: Tab
                        // never reaches the editor or the tree behind the backdrop.
                        .focus_trap("object-confirm-trap", &self.focus),
                )
                .into_any_element(),
        }
    }
}

/// The element ids of one layer's controls. The dialog layer's differ, so a guard prompt stacked
/// above it (R6) keeps the ids the prompt tests use.
struct Ids {
    root: &'static str,
    cancel: &'static str,
    cancel_running: &'static str,
    confirm: &'static str,
    close: &'static str,
}

fn ids(layer: DangerLayer) -> Ids {
    match layer {
        DangerLayer::Prompt => Ids {
            root: "danger-confirm",
            cancel: "danger-confirm-cancel",
            cancel_running: "danger-confirm-cancel-running",
            confirm: "danger-confirm-confirm",
            close: "danger-confirm-close",
        },
        DangerLayer::Dialog => Ids {
            root: "object-confirm",
            cancel: "object-confirm-cancel",
            cancel_running: "object-confirm-cancel-running",
            confirm: "object-confirm-confirm",
            close: "object-confirm-close",
        },
    }
}

/// The spinning `Loader2 h-3.5 w-3.5`.
fn spinner(id: &'static str, color: Rgba) -> impl IntoElement {
    svg().path(IconName::LoaderCircle.path()).size(ds(14.)).flex_shrink_0().text_color(color).with_animation(
        id,
        Animation::new(Duration::from_secs(1)).repeat(),
        |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
    )
}

/// `ConnectionTree.vue:2813-2821`: `mb-3 rounded-md border bg-muted/20 px-3 py-2.5`, the
/// `completed / total` and `percent%` row (`mb-1.5 flex justify-between text-xs tabular-nums
/// text-muted-foreground`) over the primary bar.
fn progress_block(count: String, percent_text: String, percent: u8, theme: &DbxTheme) -> impl IntoElement {
    v_flex()
        .debug_selector(|| "danger-progress".into())
        .mb_3()
        .px_3()
        .py(ds(10.))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(with_opacity(theme.muted, 0.2))
        .child(
            h_flex()
                .mb(ds(6.))
                .justify_between()
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(theme.muted_foreground)
                .child(div().debug_selector(|| "danger-progress-count".into()).child(count))
                .child(div().debug_selector(|| "danger-progress-percent".into()).child(percent_text)),
        )
        .child(progress_bar("danger-progress-bar", Some(percent), BarTone::Primary, theme))
}

/// `ConnectionTree.vue:2822-2832`: the checkboxes, `mb-3 flex flex-wrap gap-2`. A compact one is
/// `min-w-32 flex-1` with its hint as a tooltip; the others are `w-full` with the hint under the label.
fn checks_row(
    checks: &[DangerCheck],
    disabled: bool,
    theme: &DbxTheme,
    on_toggle: impl Fn(&'static str, &mut App) + Clone + 'static,
) -> impl IntoElement {
    let rows = checks.iter().map(|check| {
        let id = check.id;
        let on_toggle = on_toggle.clone();
        let tinted = check.danger && check.checked;
        // `accent-destructive` / `accent-primary`: the native box takes the accent when checked.
        let accent = if check.danger { theme.destructive } else { theme.primary };
        let hint = check.hint.clone();
        let selector = format!("danger-check-{id}");
        let box_ = div()
            .mt(ds(2.))
            .size(ds(14.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(ds(3.))
            .border_1()
            .map(|box_| {
                if check.checked {
                    box_.bg(accent)
                        .border_color(accent)
                        .child(svg().path(IconName::Check.path()).size(ds(10.)).text_color(theme.primary_foreground))
                } else {
                    box_.bg(theme.background).border_color(theme.border)
                }
            });
        let text = v_flex()
            .gap(ds(2.))
            .child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if tinted { theme.destructive } else { theme.foreground })
                    .child(check.label.clone()),
            )
            .when(!check.compact, |text| {
                text.child(
                    div()
                        .text_size(ds(12.))
                        .line_height(ds(20.))
                        .text_color(theme.muted_foreground)
                        .child(check.hint.clone()),
                )
            });
        h_flex()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .items_start()
            .gap_2()
            .px_3()
            .py_2()
            .rounded(theme.radius_md)
            .border_1()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .border_color(if tinted { with_opacity(theme.destructive, 0.5) } else { theme.border })
            .bg(if tinted { with_opacity(theme.destructive, 0.1) } else { with_opacity(theme.muted, 0.2) })
            .map(|row| if check.compact { row.min_w(ds(128.)).flex_1() } else { row.w_full() })
            .when(check.compact, |row| row.tooltip(move |window, cx| Tooltip::new(hint.clone()).build(window, cx)))
            .map(|row| {
                if disabled {
                    row.opacity(0.5)
                } else {
                    row.cursor_pointer().on_click(move |_, _, cx| on_toggle(id, cx))
                }
            })
            .child(box_)
            .child(text)
    });
    h_flex().mb_3().flex_wrap().gap_2().children(rows)
}

// ---------------------------------------------------------------- opening

/// Opens the dialog in the prompt layer of `window` now and focuses it. When the window has no
/// layer or another prompt is on screen, the dialog is not shown and reports
/// [`DangerConfirmEvent::Cancelled`] on the next turn (fail closed). Use [`enqueue_danger_confirm`]
/// to wait for the layer instead.
pub fn open_danger_confirm(spec: DangerConfirm, window: &mut Window, cx: &mut App) -> Entity<DangerConfirmDialog> {
    let dialog = cx.new(|cx| {
        let mut dialog = DangerConfirmDialog::new(spec, cx);
        dialog.attach_text_input(window, cx);
        dialog
    });
    if overlay::show_prompt(dialog.clone().into(), ds(DANGER_CONFIRM_WIDTH), window, cx) {
        let focus = dialog.read(cx).focus.clone();
        focus.focus(window, cx);
    } else {
        let weak = dialog.downgrade();
        cx.defer(move |cx| {
            let _ = weak.update(cx, |dialog, cx| {
                dialog.closed = true;
                cx.emit(DangerConfirmEvent::Cancelled);
            });
        });
    }
    dialog
}

type DialogSlot = Rc<RefCell<Option<(AnyWindowHandle, WeakEntity<DangerConfirmDialog>)>>>;

/// The pending side of [`enqueue_danger_confirm`].
struct QueuedDanger {
    spec: DangerConfirm,
    events: mpsc::UnboundedSender<DangerConfirmEvent>,
    slot: DialogSlot,
}

impl PendingPrompt for QueuedDanger {
    fn is_abandoned(&self) -> bool {
        self.events.is_closed()
    }

    fn open(self: Box<Self>, window: &mut Window, cx: &mut App) -> Option<ActiveModal> {
        let QueuedDanger { spec, events, slot } = *self;
        let answers = events.clone();
        let dialog = cx.new(|cx| {
            let mut dialog = DangerConfirmDialog::new(spec, cx);
            dialog.attach_text_input(window, cx);
            // Not a subscription: `close` drops the layer's handle, and an entity released before
            // its `Emit` effect is applied loses its listeners, so the confirmation would vanish.
            dialog.answers = Some(answers);
            dialog
        });
        if !overlay::show_prompt(dialog.clone().into(), ds(DANGER_CONFIRM_WIDTH), window, cx) {
            return None;
        }
        let focus = dialog.read(cx).focus.clone();
        focus.focus(window, cx);
        *slot.borrow_mut() = Some((window.window_handle(), dialog.downgrade()));
        let id = dialog.entity_id();
        cx.observe_release(&dialog, move |_, cx| cx.defer(move |cx| modal_queue::finished(id, cx))).detach();
        Some(ActiveModal { view: dialog.downgrade().into(), abandoned: Box::new(move |_| events.is_closed()) })
    }
}

/// The answer to a queued dialog.
pub struct DangerTicket {
    events: mpsc::UnboundedReceiver<DangerConfirmEvent>,
    slot: DialogSlot,
}

impl DangerTicket {
    /// The next event. `None` when the dialog could not be shown or went away without an answer;
    /// treat it as a cancellation (fail closed). A `close_on_confirm = false` dialog may confirm
    /// again after the owner decided to keep it open.
    pub async fn next(&mut self) -> Option<DangerConfirmEvent> {
        self.events.next().await
    }

    /// Closes the dialog after a confirmation the owner has handled (`close_on_confirm = false`).
    pub fn close(&self, cx: &mut AsyncApp) {
        self.handle().close(cx);
    }

    /// Runs `f` on the dialog (loading, preview, label ...). Nothing happens when the dialog is
    /// gone or was never shown.
    pub fn update(
        &self,
        cx: &mut AsyncApp,
        f: impl FnOnce(&mut DangerConfirmDialog, &mut Context<DangerConfirmDialog>),
    ) {
        self.handle().update(cx, f);
    }

    /// A handle that can update or close the dialog while the ticket is borrowed for `next`.
    pub fn handle(&self) -> DangerHandle {
        DangerHandle { slot: self.slot.clone() }
    }
}

/// The dialog side of a [`DangerTicket`].
#[derive(Clone)]
pub struct DangerHandle {
    slot: DialogSlot,
}

impl DangerHandle {
    pub fn update(
        &self,
        cx: &mut AsyncApp,
        f: impl FnOnce(&mut DangerConfirmDialog, &mut Context<DangerConfirmDialog>),
    ) {
        let Some((window, dialog)) = self.slot.borrow().clone() else { return };
        cx.update(|cx| {
            let _ = window.update(cx, |_, _, cx| {
                let _ = dialog.update(cx, f);
            });
        });
    }

    pub fn close(&self, cx: &mut AsyncApp) {
        let Some((window, dialog)) = self.slot.borrow().clone() else { return };
        cx.update(|cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = dialog.update(cx, |dialog, cx| dialog.close(window, cx));
            });
        });
    }
}

/// R6: opens the dialog in the overlay dialog layer at once (not queued); the guard prompts
/// (read-only unlock, production confirm) stack above it in the prompt layer. `spec.layer` is set
/// to [`DangerLayer::Dialog`]. When the window has no layer, or a dialog is already open in it, the
/// dialog is not shown and the ticket answers [`DangerConfirmEvent::Cancelled`] (fail closed).
pub fn open_danger_dialog(mut spec: DangerConfirm, window: &mut Window, cx: &mut App) -> DangerTicket {
    spec.layer = DangerLayer::Dialog;
    let (events, receiver) = mpsc::unbounded();
    let slot: DialogSlot = Rc::new(RefCell::new(None));
    let ticket = DangerTicket { events: receiver, slot: slot.clone() };
    let dialog = cx.new(|cx| {
        let mut dialog = DangerConfirmDialog::new(spec, cx);
        dialog.attach_text_input(window, cx);
        dialog.answers = Some(events.clone());
        dialog
    });
    let free = overlay::host(window, cx).is_some_and(|host| host.read(cx).dialog().is_none());
    if free {
        let restore = window.focused(cx).map(|focus| focus.downgrade());
        dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
        overlay::show_dialog(dialog.clone().into(), window, cx);
        let focus = dialog.read(cx).focus.clone();
        focus.focus(window, cx);
        *slot.borrow_mut() = Some((window.window_handle(), dialog.downgrade()));
    } else {
        dialog.update(cx, |dialog, _| dialog.closed = true);
        let _ = events.unbounded_send(DangerConfirmEvent::Cancelled);
    }
    ticket
}

/// Queues the dialog behind any prompt already on screen (FIFO, one at a time) and returns the
/// ticket to await. Dropping the ticket withdraws the request (and closes the dialog if shown).
pub fn enqueue_danger_confirm(spec: DangerConfirm, cx: &mut App) -> DangerTicket {
    let (events, receiver) = mpsc::unbounded();
    let slot: DialogSlot = Rc::new(RefCell::new(None));
    modal_queue::enqueue(Box::new(QueuedDanger { spec, events, slot: slot.clone() }), cx);
    DangerTicket { events: receiver, slot }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{px, TestAppContext, VisualTestContext};

    use super::*;
    use crate::connection_dialog::modal_queue::test_support::{click, surface, window};
    use crate::connection_dialog::modal_queue::{active_view, has_active};

    fn open(
        cx: &mut VisualTestContext,
        spec: DangerConfirm,
    ) -> (Entity<DangerConfirmDialog>, Rc<RefCell<Vec<DangerConfirmEvent>>>) {
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        let dialog = cx.update(|window, cx| open_danger_confirm(spec, window, cx));
        cx.update(|_, cx| {
            cx.subscribe(&dialog, move |_, event: &DangerConfirmEvent, _| sink.borrow_mut().push(event.clone()))
                .detach();
        });
        cx.run_until_parked();
        (dialog, events)
    }

    fn sql_spec(sql: &str) -> DangerConfirm {
        let mut spec = DangerConfirm::new(sql);
        spec.show_suppress = true;
        spec
    }

    #[gpui_kit::test]
    fn dialog_metrics_and_texts(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, _) = open(&mut cx, sql_spec("delete from t"));

        // `sm:max-w-[480px]`.
        assert_eq!(surface(&mut cx).size.width, px(DANGER_CONFIRM_WIDTH));
        // The i18n defaults (English UI).
        cx.update(|_, cx| {
            let dialog = dialog.read(cx);
            assert_eq!(dialog.title_text(cx).as_ref(), "Dangerous Operation");
            assert_eq!(
                dialog.message_text(cx).as_ref(),
                "This SQL statement may modify or delete data irreversibly. Are you sure you want to execute it?"
            );
            assert_eq!(dialog.confirm_text(cx).as_ref(), "Execute");
            assert_eq!(dialog.suppress_text(cx).as_ref(), "Do not ask again for dangerous SQL");
            assert_eq!(t(cx, "dangerDialog.cancel").as_ref(), "Cancel");
            assert_eq!(t(cx, "dangerDialog.copyFullText").as_ref(), "Copy full text");
            assert_eq!(t(cx, "dangerDialog.wrapLines").as_ref(), "Toggle word wrap");
        });
        // Title row 20 px icon + text; the code box, Copy and Wrap (24 x 24) and the suppress row.
        for id in [
            "danger-title",
            "danger-message",
            "danger-code-preview",
            "danger-suppress-row",
            "danger-confirm-cancel",
            "danger-confirm-confirm",
            "danger-confirm-close",
        ] {
            assert!(cx.debug_bounds(id).is_some(), "{id} is not rendered");
        }
        for id in ["danger-copy", "danger-wrap"] {
            let bounds = cx.debug_bounds(id).expect(id);
            assert_eq!((bounds.size.width, bounds.size.height), (px(24.), px(24.)), "{id}");
        }
        assert_eq!(cx.debug_bounds("danger-confirm-close").unwrap().size.width, px(28.));
        // The code box: `max-h-40`, `px-3 py-3`, the SQL on one line of 16 px.
        let code = cx.debug_bounds("danger-code-preview").unwrap();
        assert!(code.size.height <= px(160.));
        assert_eq!(code.size.height, px(16. + 24.));
        // Cancel left of Confirm, both `h-8`.
        let cancel = cx.debug_bounds("danger-confirm-cancel").unwrap();
        let confirm = cx.debug_bounds("danger-confirm-confirm").unwrap();
        assert!(cancel.right() < confirm.left());
        assert_eq!((cancel.size.height, confirm.size.height), (px(32.), px(32.)));

        // Copy copies the full SQL and shows a check; Wrap toggles.
        click(&mut cx, "danger-copy");
        assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("delete from t"));
        assert!(dialog.read_with(&cx, |dialog, _| dialog.copied()));
        cx.executor().advance_clock(COPIED_FLASH + Duration::from_millis(1));
        cx.run_until_parked();
        assert!(!dialog.read_with(&cx, |dialog, _| dialog.copied()));
        assert!(dialog.read_with(&cx, |dialog, _| dialog.wrap_lines()));
        click(&mut cx, "danger-wrap");
        assert!(!dialog.read_with(&cx, |dialog, _| dialog.wrap_lines()));
        click(&mut cx, "danger-wrap");
        assert!(dialog.read_with(&cx, |dialog, _| dialog.wrap_lines()));
    }

    #[gpui_kit::test]
    fn custom_texts_replace_the_defaults_and_empty_ones_do_not(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let mut spec = DangerConfirm::new("drop table t");
        spec.title = Some("Confirm production write".into());
        spec.message = Some("".into());
        spec.confirm_label = Some("Execute in production".into());
        spec.details = Some("Connection: c\nDatabase: d".into());
        let (dialog, _) = open(&mut cx, spec);
        cx.update(|_, cx| {
            let dialog = dialog.read(cx);
            assert_eq!(dialog.title_text(cx).as_ref(), "Confirm production write");
            assert_eq!(dialog.confirm_text(cx).as_ref(), "Execute in production");
            // `message || t("dangerDialog.message")`: an empty message falls back.
            assert_eq!(dialog.message_text(cx).as_ref(), t(cx, "dangerDialog.message").as_ref());
        });
        assert!(cx.debug_bounds("danger-details").is_some());
        // No suppress row unless asked.
        assert!(cx.debug_bounds("danger-suppress-row").is_none());
    }

    #[gpui_kit::test]
    fn confirm_reports_the_switch_and_closes(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, events) = open(&mut cx, sql_spec("delete from t"));
        click(&mut cx, "danger-confirm-suppress");
        assert!(dialog.read_with(&cx, |dialog, _| dialog.suppress_future_prompts()));
        click(&mut cx, "danger-confirm-confirm");
        assert_eq!(*events.borrow(), [DangerConfirmEvent::Confirmed { suppress: true, option: None }]);
        assert!(cx.debug_bounds("danger-confirm").is_none(), "closed on confirm");
    }

    #[gpui_kit::test]
    fn close_on_confirm_false_keeps_the_dialog_until_closed(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let mut spec = DangerConfirm::new("delete from t");
        spec.close_on_confirm = false;
        let (dialog, events) = open(&mut cx, spec);
        click(&mut cx, "danger-confirm-confirm");
        assert_eq!(*events.borrow(), [DangerConfirmEvent::Confirmed { suppress: false, option: None }]);
        assert!(cx.debug_bounds("danger-confirm").is_some(), "stays open");
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.close(window, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("danger-confirm").is_none());
    }

    #[gpui_kit::test]
    fn escape_cancels(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (_dialog, events) = open(&mut cx, sql_spec("delete from t"));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(*events.borrow(), [DangerConfirmEvent::Cancelled]);
        assert!(cx.debug_bounds("danger-confirm").is_none());
    }

    #[gpui_kit::test]
    fn cancel_x_and_backdrop_cancel_without_confirming(cx: &mut TestAppContext) {
        for how in ["danger-confirm-cancel", "danger-confirm-close"] {
            let mut cx = window(cx);
            let (_dialog, events) = open(&mut cx, sql_spec("delete from t"));
            click(&mut cx, how);
            assert_eq!(*events.borrow(), [DangerConfirmEvent::Cancelled], "{how}");
        }
        let mut cx = window(cx);
        let (_dialog, events) = open(&mut cx, sql_spec("delete from t"));
        cx.simulate_click(gpui_kit::point(px(20.), px(780.)), gpui_kit::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(*events.borrow(), [DangerConfirmEvent::Cancelled], "backdrop");
    }

    #[gpui_kit::test]
    fn options_choice_is_reported_and_defaults_to_the_first(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let fieldset = cx.update(|_, cx| {
            cx.new(|_| {
                RadioFieldset::new(
                    "danger-options",
                    "Allow writes for",
                    vec![("60".into(), "1 minute".into()), ("300".into(), "5 minutes".into())],
                )
            })
        });
        let mut spec = DangerConfirm::new("update t set a = 1");
        spec.options = Some(fieldset.clone());
        let (_dialog, events) = open(&mut cx, spec);
        click(&mut cx, "danger-options-300");
        assert_eq!(fieldset.read_with(&cx, |fieldset, _| fieldset.selected_value().to_string()), "300");
        click(&mut cx, "danger-confirm-confirm");
        assert_eq!(*events.borrow(), [DangerConfirmEvent::Confirmed { suppress: false, option: Some("300".into()) }]);
    }

    fn check(id: &'static str, compact: bool, danger: bool) -> DangerCheck {
        DangerCheck {
            id,
            label: format!("label {id}").into(),
            hint: format!("hint {id}").into(),
            checked: false,
            compact,
            danger,
        }
    }

    fn activate(cx: &mut VisualTestContext) {
        cx.update(|window, _| window.activate_window());
    }

    /// Runs `f` on the dialog and lets it render.
    fn on_dialog(
        cx: &mut VisualTestContext,
        dialog: &Entity<DangerConfirmDialog>,
        f: impl FnOnce(&mut DangerConfirmDialog, &mut Context<DangerConfirmDialog>),
    ) {
        cx.update(|_, cx| dialog.update(cx, f));
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn set_sql_recomputes_preview(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, _) = open(&mut cx, sql_spec("select 1"));
        assert_eq!(dialog.read_with(&cx, |dialog, _| dialog.preview().head.clone()), "select 1");

        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_sql("drop table t cascade".into(), cx));
        let preview = dialog.read_with(&cx, |dialog, _| dialog.preview().clone());
        assert_eq!((preview.head.as_str(), preview.truncated), ("drop table t cascade", false));
        assert!(cx.debug_bounds("danger-code-preview").is_some());

        // A long text is bounded again, and a short one after it is whole.
        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_sql("a".repeat(20_000), cx));
        assert!(dialog.read_with(&cx, |dialog, _| dialog.preview().truncated));
        assert!(cx.debug_bounds("danger-preview-truncated").is_some());
        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_sql("select 2".into(), cx));
        assert!(!dialog.read_with(&cx, |dialog, _| dialog.preview().truncated));
        assert!(cx.debug_bounds("danger-preview-truncated").is_none());

        // Details and the confirm label follow too.
        on_dialog(&mut cx, &dialog, |dialog, cx| {
            dialog.set_details(Some("details".into()), cx);
            dialog.set_confirm_label(Some("Go".into()), cx);
        });
        cx.update(|_, cx| {
            let dialog = dialog.read(cx);
            assert_eq!(dialog.details_text(), Some("details"));
            assert_eq!(dialog.confirm_text(cx).as_ref(), "Go");
        });
    }

    #[gpui_kit::test]
    fn check_toggle_emits_event_and_redraws(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        activate(&mut cx);
        let mut spec = DangerConfirm::new("drop table t");
        spec.checks = vec![check("cascade", false, false), check("analyze", true, false), check("full", true, true)];
        let (dialog, events) = open(&mut cx, spec);

        // `mb-3 flex flex-wrap gap-2`: the full-width check has a row of its own, the compact ones share one.
        let cascade = cx.debug_bounds("danger-check-cascade").expect("cascade");
        let analyze = cx.debug_bounds("danger-check-analyze").expect("analyze");
        let full = cx.debug_bounds("danger-check-full").expect("full");
        assert!(cascade.bottom() <= analyze.top());
        assert_eq!(analyze.top(), full.top());
        assert!(cascade.size.width > analyze.size.width);
        assert!(analyze.size.width >= px(128.) && full.size.width >= px(128.));

        click(&mut cx, "danger-check-cascade");
        assert_eq!(*events.borrow(), [DangerConfirmEvent::CheckToggled { id: "cascade", checked: true }]);
        assert!(dialog.read_with(&cx, |dialog, _| dialog.checks()[0].checked));
        click(&mut cx, "danger-check-full");
        click(&mut cx, "danger-check-cascade");
        assert_eq!(
            events.borrow()[1..],
            [
                DangerConfirmEvent::CheckToggled { id: "full", checked: true },
                DangerConfirmEvent::CheckToggled { id: "cascade", checked: false },
            ]
        );
        let checked = dialog.read_with(&cx, |dialog, _| dialog.checks().iter().map(|c| c.checked).collect::<Vec<_>>());
        assert_eq!(checked, [false, false, true]);

        // `:disabled="sidebarDangerDialogConfirming"`: no toggle while loading.
        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_loading(true, cx));
        click(&mut cx, "danger-check-analyze");
        assert_eq!(events.borrow().len(), 3);
        assert!(!dialog.read_with(&cx, |dialog, _| dialog.checks()[1].checked));
    }

    #[gpui_kit::test]
    fn loading_blocks_esc_cancel_and_confirm(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        activate(&mut cx);
        let (dialog, events) = open(&mut cx, sql_spec("delete from t"));
        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_loading(true, cx));

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        click(&mut cx, "danger-confirm-cancel");
        click(&mut cx, "danger-confirm-close");
        cx.simulate_click(gpui_kit::point(px(20.), px(780.)), gpui_kit::Modifiers::none());
        cx.run_until_parked();
        click(&mut cx, "danger-confirm-confirm");
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.confirm(window, cx)));
        cx.run_until_parked();
        assert!(events.borrow().is_empty(), "{:?}", events.borrow());
        assert!(cx.debug_bounds("danger-confirm").is_some(), "still open");

        // Not loading any more: Esc closes again.
        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_loading(false, cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(*events.borrow(), [DangerConfirmEvent::Cancelled]);
    }

    #[gpui_kit::test]
    fn cancel_running_shown_only_when_loading_and_cancelable(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        activate(&mut cx);
        let mut spec = sql_spec("drop table t");
        spec.cancelable = true;
        let (dialog, events) = open(&mut cx, spec);
        assert!(cx.debug_bounds("danger-confirm-cancel").is_some());
        assert!(cx.debug_bounds("danger-confirm-cancel-running").is_none());

        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_loading(true, cx));
        assert!(cx.debug_bounds("danger-confirm-cancel").is_none());
        click(&mut cx, "danger-confirm-cancel-running");
        assert_eq!(*events.borrow(), [DangerConfirmEvent::CancelRunning]);

        // `cancelRunningLoading`: the button is disabled while the cancel is confirmed.
        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_cancel_running_loading(true, cx));
        click(&mut cx, "danger-confirm-cancel-running");
        assert_eq!(events.borrow().len(), 1);
        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_cancel_running_loading(false, cx));
        click(&mut cx, "danger-confirm-cancel-running");
        assert_eq!(events.borrow().len(), 2);
    }

    #[gpui_kit::test]
    fn cancel_running_hidden_when_not_cancelable(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, _) = open(&mut cx, sql_spec("drop table t"));
        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_loading(true, cx));
        assert!(cx.debug_bounds("danger-confirm-cancel").is_some());
        assert!(cx.debug_bounds("danger-confirm-cancel-running").is_none());
    }

    #[gpui_kit::test]
    fn confirm_disabled_blocks_confirm(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, events) = open(&mut cx, sql_spec("drop table t"));
        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_confirm_disabled(true, cx));
        click(&mut cx, "danger-confirm-confirm");
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.confirm(window, cx)));
        cx.run_until_parked();
        assert!(events.borrow().is_empty());
        assert!(cx.debug_bounds("danger-confirm").is_some());

        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_confirm_disabled(false, cx));
        click(&mut cx, "danger-confirm-confirm");
        assert_eq!(*events.borrow(), [DangerConfirmEvent::Confirmed { suppress: false, option: None }]);
    }

    #[gpui_kit::test]
    fn dialog_layer_confirm_stays_under_prompt(cx: &mut TestAppContext) {
        use futures::FutureExt as _;
        let mut cx = window(cx);
        activate(&mut cx);
        let mut ticket = cx.update(|window, cx| open_danger_dialog(sql_spec("drop table t"), window, cx));
        cx.run_until_parked();
        // `sm:max-w-[480px]`, in the dialog layer (no prompt surface).
        assert_eq!(cx.debug_bounds("object-confirm-surface").expect("dialog surface").size.width, px(480.));
        assert!(cx.debug_bounds("prompt-surface").is_none());

        // A production prompt opened while the confirm shows: both are drawn, the prompt holds the focus.
        let mut prompt = cx.update(|_, cx| enqueue_danger_confirm(sql_spec("delete from t"), cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("object-confirm").is_some());
        assert!(cx.debug_bounds("prompt-surface").is_some());
        let active = cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx)).expect("the prompt");
        assert!(cx.update(|window, cx| active.read(cx).focus.is_focused(window)));

        // A click inside the prompt is not an outside click of the dialog under it.
        click(&mut cx, "danger-confirm-cancel");
        assert_eq!(prompt.next().now_or_never(), Some(Some(DangerConfirmEvent::Cancelled)));
        assert!(cx.debug_bounds("object-confirm").is_some());
        assert_eq!(ticket.next().now_or_never(), None, "the dialog was not cancelled");

        // The prompt gave the focus back: Esc now closes the dialog.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(ticket.next().now_or_never(), Some(Some(DangerConfirmEvent::Cancelled)));
        assert!(cx.debug_bounds("object-confirm").is_none());
    }

    /// A window whose content has a tab stop behind the overlay layers (the editor or the tree).
    struct Behind {
        input: FocusHandle,
        overlay: Entity<overlay::OverlayHost>,
    }

    impl Render for Behind {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .tab_group()
                .size_full()
                .child(div().id("behind-input").track_focus(&self.input).tab_index(0).w_full().h_8())
                .child(self.overlay.clone())
        }
    }

    /// Review B I2 (ruling b): Tab never leaves the object confirm, nor a prompt stacked above it.
    #[gpui_kit::test]
    fn dialog_layer_confirm_traps_tab(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(crate::i18n::I18n::new(crate::i18n::Locale::En));
        });
        let input = cx.update(|cx| cx.focus_handle().tab_stop(true));
        let behind_input = input.clone();
        let window = cx.add_window(move |window, cx| {
            let behind =
                cx.new(|cx| Behind { input: behind_input, overlay: overlay::OverlayHost::install(window, cx) });
            gpui_kit::component::Root::new(behind, window, cx)
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.simulate_resize(gpui_kit::size(px(1280.), px(800.)));
        activate(&mut cx);
        cx.run_until_parked();

        let _ticket = cx.update(|window, cx| open_danger_dialog(sql_spec("drop table t"), window, cx));
        cx.run_until_parked();
        let dialog = cx
            .update(|window, cx| {
                overlay::host(window, cx)?.read(cx).dialog().cloned()?.downcast::<DangerConfirmDialog>().ok()
            })
            .expect("the object confirm");
        let dialog_focus = dialog.read_with(&cx, |dialog, _| dialog.focus.clone());
        assert!(cx.update(|window, cx| dialog_focus.contains_focused(window, cx)));
        for _ in 0..4 {
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
            assert!(cx.update(|window, cx| dialog_focus.contains_focused(window, cx)), "Tab left the confirm");
            assert!(!cx.update(|window, _| input.is_focused(window)));
        }

        // A production prompt stacked above it: Tab stays inside the prompt surface.
        let _prompt = cx.update(|_, cx| enqueue_danger_confirm(sql_spec("delete from t"), cx));
        cx.run_until_parked();
        let prompt_focus =
            cx.update(|window, cx| overlay::host(window, cx)?.read(cx).prompt_focus()).expect("the prompt is shown");
        assert!(cx.update(|window, cx| prompt_focus.contains_focused(window, cx)));
        for _ in 0..4 {
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
            assert!(cx.update(|window, cx| prompt_focus.contains_focused(window, cx)), "Tab left the prompt");
            assert!(!cx.update(|window, _| input.is_focused(window)));
        }
    }

    #[test]
    fn long_sql_preview_truncates() {
        // Short text is returned whole.
        let short = create_bounded_text_preview("select 1", 8192, 200);
        assert!(!short.truncated);
        assert_eq!((short.head.as_str(), short.tail.as_str()), ("select 1", ""));

        // 20,000 characters on one line: half from each end, the rest omitted.
        let long = "a".repeat(20_000);
        let preview = create_bounded_text_preview(&long, DANGER_PREVIEW_MAX_CHARACTERS, DANGER_PREVIEW_MAX_LINES);
        assert!(preview.truncated);
        assert_eq!(preview.head.len(), 4096);
        assert_eq!(preview.tail.len(), 4096);
        assert_eq!(preview.omitted_characters, 20_000 - 8192);
        assert_eq!(preview.total_characters, 20_000);

        // 1,000 short lines: 100 from each end by the line limit.
        let lines = (0..1000).map(|i| format!("l{i}")).collect::<Vec<_>>().join("\n");
        let preview = create_bounded_text_preview(&lines, DANGER_PREVIEW_MAX_CHARACTERS, DANGER_PREVIEW_MAX_LINES);
        assert!(preview.truncated);
        assert_eq!(preview.total_lines, 1000);
        assert_eq!(preview.head.matches('\n').count() + 1, 100);
        assert!(preview.head.starts_with("l0\n"));
        assert!(preview.tail.ends_with("l999"));
        assert_eq!(preview.omitted_lines, 1000 - 100 - 100);

        // A surrogate pair is never cut in half.
        let emoji = "😀".repeat(5000);
        let preview = create_bounded_text_preview(&emoji, 8192, 200);
        assert!(preview.truncated);
        assert!(preview.head.chars().all(|c| c == '😀') && preview.tail.chars().all(|c| c == '😀'));

        assert_eq!(group_digits(0), "0");
        assert_eq!(group_digits(999), "999");
        assert_eq!(group_digits(1234), "1,234");
        assert_eq!(group_digits(1_234_567), "1,234,567");
    }

    #[gpui_kit::test]
    fn long_sql_shows_the_truncation_notice_and_copies_everything(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        // Words, so the box wraps at spaces and fills its 160 px.
        let sql = format!("select {}", "xx ".repeat(10_000));
        let (dialog, _) = open(&mut cx, sql_spec(&sql));
        assert!(cx.debug_bounds("danger-preview-truncated").is_some());
        assert!(cx.debug_bounds("danger-code-tail").is_some());
        // `max-h-40`.
        assert_eq!(cx.debug_bounds("danger-code-preview").unwrap().size.height, px(160.));
        let notice = cx.update(|_, cx| {
            let preview = dialog.read(cx).preview().clone();
            t_args(
                cx,
                "dangerDialog.previewTruncated",
                &[
                    ("lines", &group_digits(preview.omitted_lines)),
                    ("characters", &group_digits(preview.omitted_characters)),
                ],
            )
        });
        let omitted = cx.update(|_, cx| dialog.read(cx).preview().omitted_characters);
        assert!(notice.contains(&group_digits(omitted)), "{notice}");
        assert!(notice.contains("Preview truncated"), "{notice}");
        click(&mut cx, "danger-copy");
        assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some(sql.as_str()));
    }

    #[gpui_kit::test]
    fn queued_dialog_answers_through_the_ticket(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let mut ticket = cx.update(|_, cx| enqueue_danger_confirm(sql_spec("delete from t"), cx));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| active_view::<DangerConfirmDialog>(cx)).is_some());
        click(&mut cx, "danger-confirm-confirm");
        use futures::FutureExt as _;
        assert_eq!(
            ticket.next().now_or_never(),
            Some(Some(DangerConfirmEvent::Confirmed { suppress: false, option: None }))
        );
        assert!(!cx.update(|_, cx| has_active(cx)), "the queue moved on");
    }

    fn auto_increment_input() -> DangerTextInput {
        DangerTextInput { label: "AUTO_INCREMENT".into(), value: "1".into(), placeholder: "1".into(), numeric: true }
    }

    /// `CT:2840-2843`: the labelled input starts from the request's value and reports each edit.
    #[gpui_kit::test]
    fn text_input_emits_text_changed(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        activate(&mut cx);
        let mut spec = DangerConfirm::new("ALTER TABLE `t` AUTO_INCREMENT = 1;");
        spec.text_input = Some(auto_increment_input());
        let (dialog, events) = open(&mut cx, spec);
        assert!(cx.debug_bounds("danger-text-input").is_some(), "the input row is drawn");
        assert_eq!(dialog.read_with(&cx, |dialog, _| dialog.text_value().to_string()), "1");

        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.set_text_value("42", window, cx)));
        cx.run_until_parked();
        assert_eq!(*events.borrow(), [DangerConfirmEvent::TextChanged("42".into())], "reported once");
        assert_eq!(dialog.read_with(&cx, |dialog, _| dialog.text_value().to_string()), "42");

        // The same text again is not a change.
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.set_text_value("42", window, cx)));
        cx.run_until_parked();
        assert_eq!(events.borrow().len(), 1);
    }

    /// A dialog without a text input draws none.
    #[gpui_kit::test]
    fn no_text_input_without_a_request(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, _) = open(&mut cx, sql_spec("drop table t"));
        assert!(cx.debug_bounds("danger-text-input").is_none());
        assert_eq!(dialog.read_with(&cx, |dialog, _| dialog.text_value().to_string()), "");
    }

    /// `CT:2813-2821`: the block shows only while confirming and with a total; `2 / 4` and `50%`.
    #[gpui_kit::test]
    fn progress_shows_only_while_loading(cx: &mut TestAppContext) {
        let mut cx = window(cx);
        let (dialog, _) = open(&mut cx, sql_spec("drop table a;\ndrop table b"));
        let progress = BatchProgress { completed: 2, total: 4, success: true };
        on_dialog(&mut cx, &dialog, move |dialog, cx| dialog.set_progress(Some(progress), cx));
        assert_eq!(dialog.read_with(&cx, |dialog, _| dialog.progress_texts()), None, "not loading");
        assert!(cx.debug_bounds("danger-progress").is_none());

        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_loading(true, cx));
        assert_eq!(
            dialog.read_with(&cx, |dialog, _| dialog.progress_texts()),
            Some(("2 / 4".to_string(), "50%".to_string()))
        );
        assert!(cx.debug_bounds("danger-progress").is_some());
        assert!(cx.debug_bounds("danger-progress-bar-fill").is_some(), "a determinate fill");
        // The fill is half the track.
        let track = cx.debug_bounds("danger-progress-bar").unwrap();
        let fill = cx.debug_bounds("danger-progress-bar-fill").unwrap();
        let half = f32::from(track.size.width) / 2.;
        assert!((f32::from(fill.size.width) - half).abs() < 1., "{fill:?} of {track:?}");

        // `total > 0 ? progress : undefined` (`RH:4908`).
        let empty = BatchProgress { completed: 0, total: 0, success: true };
        on_dialog(&mut cx, &dialog, move |dialog, cx| dialog.set_progress(Some(empty), cx));
        assert!(cx.debug_bounds("danger-progress").is_none());
        on_dialog(&mut cx, &dialog, |dialog, cx| dialog.set_progress(None, cx));
        assert_eq!(dialog.read_with(&cx, |dialog, _| dialog.progress_texts()), None);
    }
}
