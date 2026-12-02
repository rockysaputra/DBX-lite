//! The trigger and popover host around `DateTimePicker.vue` (`:341-361`, the parts that build the popover
//! around the content; the content is [`super::date_time_picker::DateTimePicker`], P2.8). Redis TTL editing
//! (P5.2 batch expiration and create key, P5.3 inline TTL) consumes it.
//!
//! - Trigger (`DTP:346-356`): `flex min-w-0 items-center gap-1.5 rounded-md border border-input bg-background
//!   text-left tabular-nums hover:bg-muted/50`, `h-6 px-1.5 text-xs` compact, else `h-8 px-2.5 text-sm`,
//!   `w-full` when `fullWidth`; a 14 px `CalendarClock` then the truncating text (`DTP:71`: the formatted value,
//!   or the placeholder in `text-muted-foreground`). A disabled trigger takes no press and sits at 50 %.
//! - Popover (`DTP:361`): `align="start"`, `side="bottom"`, width `19.5rem`; non-modal, so an outside press
//!   cancels the draft and still reaches its target (`DateTimePicker.dialog.spec.ts:117-143`).
//! - State (`DTP:128-167`): opening begins a draft (a fresh [`DateTimePicker`] model); Cancel, Escape and an
//!   outside press discard it (`requestClose("cancel")`); Apply stores the value (`applyDraft`). Escape is
//!   consumed (`handleEscape`), so a dialog around the field stays open.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::{
    canvas, div, prelude::*, svg, App, Bounds, Context, Entity, EventEmitter, FocusHandle, FontWeight, Global,
    KeyBinding, KeyDownEvent, MouseButton, Pixels, SharedString, Subscription, Window,
};

use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::date_time_picker::{
    current_local_date_time, format_local_date_time, DateTimePicker, DateTimePickerEvent, DateTimePickerModel,
    LocalDateTime, PICKER_WIDTH,
};
use crate::widgets::searchable_select::popover_layer_unframed;
use crate::workspace::metrics::ds;

gpui_kit::actions!(date_time_field, [CancelPicker]);

/// The key context of the open popover. Its `escape` binding is deeper than a host dialog's, so the
/// action runs first and stops there, as `@escape-key-down="handleEscape"` does (`DTP:163-167`).
const CONTEXT: &str = "DateTimeField";

fn bind_keys_once(cx: &mut App) {
    struct Bound;
    impl Global for Bound {}
    if cx.has_global::<Bound>() {
        return;
    }
    cx.bind_keys([KeyBinding::new("escape", CancelPicker, Some(CONTEXT))]);
    cx.set_global(Bound);
}

/// The picker props (`DTP:15-39`).
#[derive(Clone, Debug, PartialEq)]
pub struct DateTimeFieldOptions {
    /// `modelValue`.
    pub value: Option<LocalDateTime>,
    pub min: Option<LocalDateTime>,
    pub max: Option<LocalDateTime>,
    pub disabled: bool,
    /// `h-6 px-1.5 text-xs`, else `h-8 px-2.5 text-sm` (`DTP:350`).
    pub compact: bool,
    pub full_width: bool,
    pub placeholder: Option<SharedString>,
    /// `""` is the app locale (`DTP:61`).
    pub locale: String,
}

impl Default for DateTimeFieldOptions {
    fn default() -> Self {
        DateTimeFieldOptions {
            value: None,
            min: None,
            max: None,
            disabled: false,
            compact: false,
            full_width: false,
            placeholder: None,
            locale: String::new(),
        }
    }
}

/// `apply` / `cancel` / `update:open`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DateTimeFieldEvent {
    Applied(LocalDateTime),
    Cancelled,
    OpenChanged(bool),
}

pub struct DateTimeField {
    options: DateTimeFieldOptions,
    /// The picker (and with it the draft) exists only while the popover is open.
    open: Option<Entity<DateTimePicker>>,
    trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The card's last measured bounds (the popover layer's collision handling reads them).
    card_bounds: Rc<Cell<Bounds<Pixels>>>,
    trigger_focus: FocusHandle,
    /// Set when the press that closed the popover landed on the trigger, so its click does not reopen it.
    /// Cleared by the click, by a release off the trigger, and by `open`.
    swallow_click: bool,
    _picker_subscription: Option<Subscription>,
}

impl EventEmitter<DateTimeFieldEvent> for DateTimeField {}

impl DateTimeField {
    pub fn new(options: DateTimeFieldOptions, cx: &mut Context<Self>) -> Self {
        bind_keys_once(cx);
        DateTimeField {
            options,
            open: None,
            trigger_bounds: Rc::default(),
            card_bounds: Rc::default(),
            trigger_focus: cx.focus_handle(),
            swallow_click: false,
            _picker_subscription: None,
        }
    }

    pub fn value(&self) -> Option<LocalDateTime> {
        self.options.value
    }

    /// `modelValue`. An open draft is separate (`DTP:77-82`: the watch resets the draft only while closed).
    pub fn set_value(&mut self, value: Option<LocalDateTime>, cx: &mut Context<Self>) {
        self.options.value = value;
        cx.notify();
    }

    /// New props. Disabling an open field cancels it (`DTP:93-98`); new `min` / `max` reach an open
    /// draft (Vue's props are reactive).
    pub fn set_options(&mut self, options: DateTimeFieldOptions, cx: &mut Context<Self>) {
        let disabled_now = options.disabled && !self.options.disabled;
        self.options = options;
        if disabled_now && self.open.is_some() {
            self.cancel(None, cx);
        }
        if let Some(picker) = &self.open {
            let (min, max) = (self.options.min, self.options.max);
            picker.update(cx, |picker, cx| {
                picker.model.min = min;
                picker.model.max = max;
                cx.notify();
            });
        }
        cx.notify();
    }

    /// `triggerText` (`DTP:71`): the formatted value, else the placeholder.
    pub fn trigger_text(&self, cx: &gpui_kit::App) -> SharedString {
        let placeholder =
            self.options.placeholder.clone().unwrap_or_else(|| crate::i18n::t(cx, "dateTimePicker.inputPlaceholder"));
        self.options.value.map_or(placeholder, |value| format_local_date_time(value).into())
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// The open picker (the draft), for hosts and tests.
    pub fn picker(&self) -> Option<&Entity<DateTimePicker>> {
        self.open.as_ref()
    }

    /// `onPopoverOpenChange(true)` (`DTP:129-135`): nothing when disabled or already open; else begins a draft.
    pub fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.options.disabled || self.open.is_some() {
            return;
        }
        let locale = if self.options.locale.is_empty() {
            cx.try_global::<crate::i18n::I18n>().map_or("en", |i18n| i18n.locale().code()).to_owned()
        } else {
            self.options.locale.clone()
        };
        let mut model = DateTimePickerModel::new(
            self.options.value,
            &locale,
            current_local_date_time(),
            crate::platform::local_utc_offset_secs,
        );
        // `beginDraft` (`DTP:221-233`) focuses within the bounds: set them, then begin the draft again.
        model.min = self.options.min;
        model.max = self.options.max;
        model.reset_draft();
        self.swallow_click = false;
        self.card_bounds.set(Bounds::default());
        let picker = cx.new(|cx| DateTimePicker::new(model, window, cx));
        self._picker_subscription =
            Some(cx.subscribe_in(&picker, window, |this, _, event: &DateTimePickerEvent, window, cx| match event {
                DateTimePickerEvent::Apply(value) => this.apply(*value, window, cx),
                DateTimePickerEvent::Cancel => this.cancel(Some(window), cx),
            }));
        picker.update(cx, |picker, cx| picker.focus_input(window, cx));
        self.open = Some(picker);
        cx.emit(DateTimeFieldEvent::OpenChanged(true));
        cx.notify();
    }

    /// `requestClose("cancel")`: the draft is discarded.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel(Some(window), cx);
    }

    /// `applyDraft` (`DTP:155-161`): `update:modelValue`, `apply`, then `update:open(false)`.
    fn apply(&mut self, value: LocalDateTime, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_none() {
            return;
        }
        self.options.value = Some(value);
        self.finish(Some(window), cx);
        cx.emit(DateTimeFieldEvent::Applied(value));
        cx.emit(DateTimeFieldEvent::OpenChanged(false));
    }

    /// `requestClose("cancel")` (`DTP:141-153`); `window` returns the focus to the trigger (Reka's close
    /// autofocus), `None` for an outside press that goes to its own target.
    fn cancel(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if self.open.is_none() {
            return;
        }
        self.finish(window, cx);
        cx.emit(DateTimeFieldEvent::Cancelled);
        cx.emit(DateTimeFieldEvent::OpenChanged(false));
    }

    fn finish(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.open = None;
        self._picker_subscription = None;
        if let Some(window) = window {
            window.focus(&self.trigger_focus, cx);
        }
        cx.notify();
    }

    /// The close of an outside press (`popover_layer_with`, `pass_through`).
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.trigger_bounds.get().contains(&window.mouse_position()) {
            self.swallow_click = true;
        }
        self.cancel(None, cx);
    }

    fn trigger_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.swallow_click) {
            return;
        }
        self.open(window, cx);
    }

    fn trigger_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(event.keystroke.key.as_str(), "enter" | "space") {
            cx.stop_propagation();
            self.open(window, cx);
        }
    }
}

impl gpui_kit::Render for DateTimeField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let options = &self.options;
        let disabled = options.disabled;
        let text = self.trigger_text(cx);
        let bounds_cell = self.trigger_bounds.clone();
        let hover_bg = with_opacity(theme.muted, 0.5);

        let trigger = h_flex()
            .id("date-time-field-trigger")
            .debug_selector(|| "date-time-field".to_owned())
            .relative()
            .min_w_0()
            .max_w_full()
            .items_center()
            .gap(ds(6.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.input)
            .bg(theme.background)
            .font_weight(FontWeight::NORMAL)
            .when(options.compact, |trigger| trigger.h(ds(24.)).px(ds(6.)).text_size(ds(12.)).line_height(ds(16.)))
            .when(!options.compact, |trigger| trigger.h(ds(32.)).px(ds(10.)).text_size(ds(14.)).line_height(ds(20.)))
            .when(options.full_width, |trigger| trigger.w_full())
            .when(disabled, |trigger| trigger.opacity(0.5))
            .when(!disabled, |trigger| {
                let ring = with_opacity(theme.ring, 0.5);
                trigger
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover_bg))
                    .track_focus(&self.trigger_focus)
                    .focus(move |style| style.border_color(ring))
                    .on_key_down(
                        cx.listener(|this, event: &KeyDownEvent, window, cx| this.trigger_key(event, window, cx)),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.trigger_click(window, cx)))
                    // A press that closed the popover but was released elsewhere makes no click.
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| {
                            this.swallow_click = false;
                        }),
                    )
            })
            .child(
                svg()
                    .path(IconName::CalendarClock.path())
                    .size(ds(14.))
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(if options.value.is_some() { theme.foreground } else { theme.muted_foreground })
                    .child(text),
            );

        let popup = self.open.clone().map(|picker| {
            // `@escape-key-down="handleEscape"` (`DTP:361`): consumed in the capture phase, so a host
            // dialog's own Escape handler never sees it.
            // Its own key context with an `escape` action, so it wins over a dialog that binds Escape as an
            // action (`ConnectionDialog`); the capture listener covers hosts that close on a raw key
            // listener.
            let content = div()
                .id("date-time-field-content")
                .key_context(CONTEXT)
                .flex_shrink_0()
                .on_action(cx.listener(|this, _: &CancelPicker, window, cx| this.close(window, cx)))
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.close(window, cx);
                    }
                }))
                .child(picker);
            popover_layer_unframed(
                "date-time-field-popover",
                self.trigger_bounds.get(),
                window.viewport_size(),
                PICKER_WIDTH,
                self.card_bounds.clone(),
                &theme,
                cx,
                |this, window, cx| this.dismiss(window, cx),
                |_, _, _, _| {},
                |_, _, _, _| false,
                content,
            )
        });

        div()
            .id("date-time-field")
            .debug_selector(|| "date-time-field-root".to_owned())
            .flex()
            .min_w_0()
            .max_w_full()
            .when(options.full_width, |root| root.w_full())
            .relative()
            // The anchor is the trigger's border box. The root has no border, so a canvas filling it
            // measures that box (one inside the trigger would start 1 px in, under its border).
            .child(
                canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(trigger)
            .children(popup)
    }
}
