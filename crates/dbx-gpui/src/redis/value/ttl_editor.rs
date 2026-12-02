//! The inline TTL editor of the value header (P5.3 Task 1): the mode select (`redis.expiryNone/Ttl/At`), the TTL
//! input or a compact date field, and the save icon. The viewer owns the flow (validate, apply, reload); this view
//! holds the draft and tells the viewer what the user asked for.
//!
//! Vue: `RedisValueViewer.vue:2277-2380` (the state and the handlers), `:2778-2800` (the markup).

use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    div, prelude::*, Context, Entity, EventEmitter, IntoElement, Render, SharedString, Styled, Subscription, Window,
};

use crate::connection_dialog::widgets::{icon_button, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::redis::expiry::{mode_for_ttl, validate_expiry, ExpiryInvalid, ExpiryMode, ExpiryPolicy};
use crate::theme::DbxTheme;
use crate::widgets::date_time_field::{DateTimeField, DateTimeFieldEvent, DateTimeFieldOptions};
use crate::widgets::date_time_picker::{unix_seconds_to_calendar_date_time, LocalDateTime};
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent, TriggerStyle};
use crate::workspace::metrics::ds;

/// What the editor asks of the viewer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TtlEditorEvent {
    /// The save icon or Enter in the input (`saveTtl`).
    Save,
    /// Escape in the input (`cancelEditTtl`).
    Cancel,
    /// The mode select changed (`watch(ttlExpiryMode)`): the viewer pre-fills the date from the live TTL.
    ModeChanged { from: ExpiryMode, to: ExpiryMode },
}

pub struct TtlEditor {
    mode: ExpiryMode,
    ttl_text: String,
    expire_at: Option<LocalDateTime>,
    saving: bool,
    select: Entity<SearchableSelect>,
    input: Entity<InputState>,
    field: Entity<DateTimeField>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<TtlEditorEvent> for TtlEditor {}

fn mode_id(mode: ExpiryMode) -> &'static str {
    match mode {
        ExpiryMode::None => "none",
        ExpiryMode::Ttl => "ttl",
        ExpiryMode::At => "at",
    }
}

fn select_style() -> TriggerStyle {
    // `h-6 ... pl-2 pr-1.5 text-[11px]`, `max-w-[min(100%,14rem)]`.
    TriggerStyle { height: 24., width: 120., padding_x: 8., text_size: 11., radius: 6., mono: false }
}

impl TtlEditor {
    /// `startEditTtl`: the mode follows the editable TTL (`redisExpiryModeForTtl`), the input holds it when it is
    /// positive, the date is empty.
    pub fn new(editable_ttl: i64, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mode = mode_for_ttl(editable_ttl);
        let ttl_text = if editable_ttl > 0 { editable_ttl.to_string() } else { String::new() };
        let mut subscriptions = Vec::new();

        let placeholder = t(cx, "redis.createKeyTtlPlaceholder");
        let initial = ttl_text.clone();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(initial));
        subscriptions.push(cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| match event {
            InputEvent::PressEnter { .. } => {
                this.ttl_text = input.read(cx).value().to_string();
                cx.emit(TtlEditorEvent::Save);
            }
            InputEvent::Change => {
                this.ttl_text = input.read(cx).value().to_string();
                cx.notify();
            }
            _ => {}
        }));

        let labels =
            [("none", t(cx, "redis.expiryNone")), ("ttl", t(cx, "redis.expiryTtl")), ("at", t(cx, "redis.expiryAt"))];
        let select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                "redis-ttl-mode",
                SharedString::default(),
                SharedString::default(),
                SharedString::default(),
                SharedString::default(),
                window,
                cx,
            );
            select.set_searchable(false);
            select.set_outline(true);
            select.set_show_check(true);
            select.set_trigger_style(Some(select_style()));
            select.set_options(labels.iter().map(|(value, _)| value.to_string()).collect(), cx);
            select.set_display_name(
                Rc::new(move |option| {
                    labels
                        .iter()
                        .find(|(value, _)| *value == option)
                        .map_or(option.to_string(), |(_, label)| label.to_string())
                }),
                cx,
            );
            select.set_value(mode_id(mode), cx);
            select
        });
        subscriptions.push(cx.subscribe_in(&select, window, |this, _, event: &SearchableSelectEvent, window, cx| {
            if let SearchableSelectEvent::Selected(value) = event {
                let to = match value.as_str() {
                    "ttl" => ExpiryMode::Ttl,
                    "at" => ExpiryMode::At,
                    _ => ExpiryMode::None,
                };
                this.change_mode(to, window, cx);
            }
        }));
        subscriptions.push(cx.observe(&select, |_, _, cx| cx.notify()));

        let field = cx.new(|cx| DateTimeField::new(DateTimeFieldOptions { compact: true, ..Default::default() }, cx));
        subscriptions.push(cx.subscribe(&field, |this, _, event: &DateTimeFieldEvent, cx| {
            if let DateTimeFieldEvent::Applied(value) = event {
                this.expire_at = Some(*value);
                cx.notify();
            }
        }));
        subscriptions.push(cx.observe(&field, |_, _, cx| cx.notify()));

        TtlEditor {
            mode,
            ttl_text,
            expire_at: None,
            saving: false,
            select,
            input,
            field,
            _subscriptions: subscriptions,
        }
    }

    pub fn mode(&self) -> ExpiryMode {
        self.mode
    }

    pub fn ttl_text(&self) -> &str {
        &self.ttl_text
    }

    pub fn expire_at(&self) -> Option<LocalDateTime> {
        self.expire_at
    }

    pub fn is_saving(&self) -> bool {
        self.saving
    }

    /// The mode switch (`watch(ttlExpiryMode)`): focus follows it (`focusTtlExpiryControl`) and the viewer is told.
    pub fn change_mode(&mut self, to: ExpiryMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || to == self.mode {
            return;
        }
        let from = self.mode;
        self.mode = to;
        let id = mode_id(to);
        self.select.update(cx, |select, cx| select.set_value(id, cx));
        if to == ExpiryMode::Ttl {
            self.input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.emit(TtlEditorEvent::ModeChanged { from, to });
        cx.notify();
    }

    /// The `now + ttl` pre-fill of the date when the mode changes to `At` (`RVV:2340-2347`).
    pub fn set_expire_at(&mut self, value: Option<LocalDateTime>, cx: &mut Context<Self>) {
        self.expire_at = value;
        self.field.update(cx, |field, cx| field.set_value(value, cx));
        cx.notify();
    }

    pub fn set_ttl_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.ttl_text = text.to_string();
        let text = text.to_string();
        self.input.update(cx, |input, cx| input.set_value(text, window, cx));
        cx.notify();
    }

    pub fn set_saving(&mut self, saving: bool, cx: &mut Context<Self>) {
        self.saving = saving;
        cx.notify();
    }

    /// `validateRedisExpiry(mode, ttlInput, ttlExpireAt)`.
    pub fn validate(&self, now_ms: i64) -> Result<ExpiryPolicy, ExpiryInvalid> {
        validate_expiry(self.mode, &self.ttl_text, self.expire_at, now_ms)
    }

    /// Takes the focus (the TTL input in TTL mode), as `startEditTtl` does.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == ExpiryMode::Ttl {
            self.input.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    /// Whether the mode list or the date popover is open (they own Escape).
    pub fn popup_open(&self, cx: &gpui_kit::App) -> bool {
        self.select.read(cx).is_open() || self.field.read(cx).is_open()
    }
}

/// The unix seconds `ceil(now / 1000) + ttl` as a local date (`unixSecondsToCalendarDateTime`).
pub fn expire_at_for(now_ms: i64, ttl: i64) -> Option<LocalDateTime> {
    let seconds = (now_ms as f64 / 1000.).ceil() + ttl as f64;
    unix_seconds_to_calendar_date_time(seconds, &|secs| crate::platform::local_utc_offset_secs(secs)).ok()
}

impl Render for TtlEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let saving = self.saving;
        let entity = cx.entity().downgrade();
        let escape = cx.entity().downgrade();
        self.select.update(cx, |select, cx| select.set_disabled(saving, cx));
        let mut row = h_flex()
            .id("redis-ttl-editor")
            .debug_selector(|| "redis-ttl-editor".into())
            .min_w_0()
            .max_w_full()
            .flex_wrap()
            .items_center()
            .gap(ds(4.))
            .child(div().debug_selector(|| "redis-ttl-mode".into()).flex_none().child(self.select.clone()));
        match self.mode {
            ExpiryMode::Ttl => {
                let input = Input::new(&self.input).disabled(saving);
                let input = Styled::h(input, ds(24.)).w(ds(112.)).rounded(ds(4.)).px(ds(8.)).text_size(ds(12.));
                row = row.child(div().debug_selector(|| "redis-ttl-input".into()).flex_none().child(input));
            }
            ExpiryMode::At => {
                self.field.update(cx, |field, cx| {
                    field.set_options(
                        DateTimeFieldOptions {
                            compact: true,
                            disabled: saving,
                            value: field.value(),
                            ..Default::default()
                        },
                        cx,
                    )
                });
                row = row.child(div().debug_selector(|| "redis-ttl-date".into()).flex_none().child(self.field.clone()));
            }
            ExpiryMode::None => {}
        }
        row.on_key_down(move |event: &gpui_kit::KeyDownEvent, _, cx| {
            // `@keydown.escape="cancelEditTtl"`: a list or date popover keeps its own Escape.
            if event.keystroke.key == "escape" {
                let _ = escape.update(cx, |editor, cx| {
                    if !editor.popup_open(cx) {
                        cx.emit(TtlEditorEvent::Cancel);
                    }
                });
            }
        })
        .child(
            icon_button("redis-ttl-save", IconName::Save, 24., 12., ButtonVariant::Ghost, saving, &theme).on_click(
                move |_, _, cx| {
                    let _ = entity.update(cx, |_, cx| cx.emit(TtlEditorEvent::Save));
                },
            ),
        )
    }
}
