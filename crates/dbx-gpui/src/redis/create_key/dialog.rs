//! The Create key dialog (`RedisKeyBrowser.vue:3624-3790`, `createRedisKey` `:2158-2300`).
//!
//! `DialogContent sm:max-w-md`: the key name, the type select (a reka `Select` with a side help panel that follows
//! the hover, the arrow focus and the selected type on open), the raw field and score of a raw hash or zset, the
//! expiry select with its TTL input or date field, the Raw toggle, the entries or the value textarea, the error line
//! and Cancel / Create. The writes run in order on the backend (`CreateKeyForm::plan_writes`), then the expiry
//! policy, then the key is read back into the list.
//!
//! Toasts and the created key reach the pane as [`CreateKeyEvent`]s; the pane shows the toast and selects the key.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, relative, App, Context, Entity, EventEmitter, FocusHandle, FontWeight, IntoElement, KeyDownEvent,
    Render, SharedString, Styled, Subscription, WeakEntity, WeakFocusHandle, Window,
};

use super::help::{help_key, CreateKeyType, CREATE_KEY_TYPES};
use super::model::{is_missing_key_error, record_from_value, CreateKeyForm, TypeChange};
use crate::connection_dialog::modal_queue::{button, button_frame, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{form_label, icon, icon_button, switch, text_button, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::redis::backend::RedisKeyBackend;
use crate::redis::expiry::{apply_policy, invalid_message_key, validate_expiry, ExpiryMode};
use crate::redis::keylist::{key_text_to_raw, KeyList, RawKey};
use crate::theme::DbxTheme;
use crate::widgets::date_time_field::{DateTimeField, DateTimeFieldEvent, DateTimeFieldOptions};
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent, TriggerStyle};
use crate::workspace::metrics::ds;

/// `sm:max-w-md`.
pub const CREATE_KEY_DIALOG_WIDTH: f32 = 448.;
/// `toast(.., 3000)`: a validation message and the expired key.
const VALIDATION_TOAST_MS: u64 = 3_000;
/// `toast(message, 5000)`: a backend failure.
const FAILURE_TOAST_MS: u64 = 5_000;

/// What the dialog is built over.
#[derive(Clone)]
pub struct CreateKeyArgs {
    pub backend: Rc<dyn RedisKeyBackend>,
    pub connection_id: String,
    pub db: u32,
    pub list: Entity<KeyList>,
    /// The group menu's `path + separator`; `None` for the toolbar's Plus button.
    pub initial_name: Option<String>,
    /// Unix milliseconds (the expiry date is checked against it).
    pub clock: Rc<dyn Fn() -> i64>,
}

/// What the dialog tells the pane.
#[derive(Clone, PartialEq)]
pub enum CreateKeyEvent {
    /// `toast(message, ms)`.
    Toast(SharedString, u64),
    /// `selectedKeyRaw = keyInfo.key_raw` after the key entered the list.
    Selected(RawKey),
    /// The dialog left the dialog layer.
    Closed,
}

impl std::fmt::Debug for CreateKeyEvent {
    /// Lengths only: a toast text can carry a backend message, the raw is the key name.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CreateKeyEvent::Toast(text, ms) => write!(f, "Toast(<{} bytes>, {ms})", text.len()),
            CreateKeyEvent::Selected(raw) => write!(f, "Selected(<raw, {} bytes>)", raw.len()),
            CreateKeyEvent::Closed => write!(f, "Closed"),
        }
    }
}

/// The three text inputs of one entry row.
struct EntryInputs {
    field: Entity<InputState>,
    value: Entity<InputState>,
    score: Entity<InputState>,
}

pub struct CreateKeyDialog {
    backend: Rc<dyn RedisKeyBackend>,
    connection_id: String,
    db: u32,
    list: Entity<KeyList>,
    clock: Rc<dyn Fn() -> i64>,
    form: CreateKeyForm,
    name_input: Entity<InputState>,
    field_input: Entity<InputState>,
    score_input: Entity<InputState>,
    ttl_input: Entity<InputState>,
    entry_id_input: Entity<InputState>,
    value_area: Entity<TextareaState>,
    entry_inputs: HashMap<u32, EntryInputs>,
    type_select: Entity<SearchableSelect>,
    expiry_select: Entity<SearchableSelect>,
    expire_field: Entity<DateTimeField>,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<CreateKeyEvent> for CreateKeyDialog {}

impl CreateKeyDialog {
    /// `openCreateKeyDialog(initialKeyName)`: a fresh form.
    pub fn new(args: CreateKeyArgs, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let CreateKeyArgs { backend, connection_id, db, list, initial_name, clock } = args;
        let initial = initial_name.unwrap_or_default();
        let form = CreateKeyForm::new(&initial);
        let mut subscriptions = Vec::new();

        let text = |placeholder: SharedString, value: String, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
        };
        let name_input = text(t(cx, "redis.createKeyNamePlaceholder"), initial, window, cx);
        let field_input = text(t(cx, "redis.createFieldPlaceholder"), String::new(), window, cx);
        let score_input = text("0".into(), "0".into(), window, cx);
        let ttl_input = text(t(cx, "redis.createKeyTtlPlaceholder"), String::new(), window, cx);
        let entry_id_input = text("*".into(), "*".into(), window, cx);
        let value_placeholder = t(cx, "redis.createValuePlaceholder");
        let value_area = cx.new(|cx| TextareaState::new(window, cx).auto_grow(5, 12).placeholder(value_placeholder));

        // `Enter` in the name, the raw field and score and the TTL input submits (`@keydown.enter`).
        for input in [&name_input, &field_input, &score_input, &ttl_input] {
            subscriptions.push(cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit(window, cx);
                }
            }));
        }

        // The type select: a reka `Select` whose side panel shows the type's help (`optionTooltip`).
        let type_select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                "create-key-type",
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
            select.set_options(CREATE_KEY_TYPES.iter().map(|ty| ty.value().to_string()).collect(), cx);
            select.set_display_name(
                Rc::new(|option| CreateKeyType::from_value(option).map_or(option.to_string(), |ty| ty.label().into())),
                cx,
            );
            select.set_option_help(Some(Rc::new(|option: &str, cx: &App| {
                help_key(option).map(|ty| t(cx, ty.help_message_key()))
            })));
            select.set_value(CreateKeyType::String.value(), cx);
            select
        });
        subscriptions.push(cx.subscribe_in(
            &type_select,
            window,
            |this, _, event: &SearchableSelectEvent, window, cx| {
                if let SearchableSelectEvent::Selected(value) = event {
                    if let Some(ty) = CreateKeyType::from_value(value) {
                        this.change_type(ty, window, cx);
                    }
                }
            },
        ));

        // The expiry select: No expiry / TTL / Expiration time.
        let expiry_labels =
            [("none", t(cx, "redis.expiryNone")), ("ttl", t(cx, "redis.expiryTtl")), ("at", t(cx, "redis.expiryAt"))];
        let expiry_select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                "create-key-expiry",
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
            select.set_options(expiry_labels.iter().map(|(value, _)| value.to_string()).collect(), cx);
            select.set_display_name(
                Rc::new(move |option| {
                    expiry_labels
                        .iter()
                        .find(|(value, _)| *value == option)
                        .map_or(option.to_string(), |(_, label)| label.to_string())
                }),
                cx,
            );
            select.set_value("none", cx);
            select
        });
        subscriptions.push(cx.subscribe_in(&expiry_select, window, |this, _, event: &SearchableSelectEvent, _, cx| {
            if let SearchableSelectEvent::Selected(value) = event {
                this.form.expiry = match value.as_str() {
                    "ttl" => ExpiryMode::Ttl,
                    "at" => ExpiryMode::At,
                    _ => ExpiryMode::None,
                };
                cx.notify();
            }
        }));

        let expire_field =
            cx.new(|cx| DateTimeField::new(DateTimeFieldOptions { full_width: true, ..Default::default() }, cx));
        subscriptions.push(cx.subscribe(&expire_field, |this, _, event: &DateTimeFieldEvent, cx| {
            if let DateTimeFieldEvent::Applied(value) = event {
                this.form.expire_at = Some(*value);
                cx.notify();
            }
        }));
        // Selects and inputs repaint the dialog when they change.
        subscriptions.push(cx.observe(&type_select, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&expiry_select, |_, _, cx| cx.notify()));

        let mut dialog = CreateKeyDialog {
            backend,
            connection_id,
            db,
            list,
            clock,
            form,
            name_input,
            field_input,
            score_input,
            ttl_input,
            entry_id_input,
            value_area,
            entry_inputs: HashMap::new(),
            type_select,
            expiry_select,
            expire_field,
            closed: false,
            focus: cx.focus_handle(),
            restore_focus: None,
            _subscriptions: subscriptions,
        };
        dialog.ensure_entry_inputs(window, cx);
        dialog
    }

    // ------------------------------------------------------------------------------------ reads

    pub fn form(&self) -> &CreateKeyForm {
        &self.form
    }

    pub fn is_creating(&self) -> bool {
        self.form.creating
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// The Create button's disabled state.
    pub fn is_submit_disabled(&self) -> bool {
        self.form.submit_disabled()
    }

    /// The type whose help the type select shows while open (`activeCreateKeyTypeHelp`).
    pub fn active_help_type(&self, cx: &App) -> Option<CreateKeyType> {
        self.type_select.read(cx).active_help_option().and_then(help_key)
    }

    // ------------------------------------------------------------------------------------ input seams

    fn set_input(state: &Entity<InputState>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_string();
        state.update(cx, |state, cx| state.set_value(text, window, cx));
    }

    pub fn set_name(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        Self::set_input(&self.name_input, text, window, cx);
        self.form.name = text.to_string();
        cx.notify();
    }

    pub fn set_value_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let owned = text.to_string();
        self.value_area.update(cx, |state, cx| state.set_value(owned, window, cx));
        self.form.value = text.to_string();
        cx.notify();
    }

    pub fn set_raw_field(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        Self::set_input(&self.field_input, text, window, cx);
        self.form.field = text.to_string();
        cx.notify();
    }

    pub fn set_raw_score(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        Self::set_input(&self.score_input, text, window, cx);
        self.form.score = text.to_string();
        cx.notify();
    }

    pub fn set_ttl_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        Self::set_input(&self.ttl_input, text, window, cx);
        self.form.ttl = text.to_string();
        cx.notify();
    }

    pub fn set_entry_id_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        Self::set_input(&self.entry_id_input, text, window, cx);
        self.form.entry_id = text.to_string();
        cx.notify();
    }

    /// Types the three inputs of the entry at `ix`.
    pub fn set_entry(
        &mut self,
        ix: usize,
        field: &str,
        value: &str,
        score: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.form.entries.get(ix).map(|entry| entry.id) else { return };
        let Some(inputs) = self.entry_inputs.get(&id) else { return };
        let (f, v, s) = (inputs.field.clone(), inputs.value.clone(), inputs.score.clone());
        Self::set_input(&f, field, window, cx);
        Self::set_input(&v, value, window, cx);
        Self::set_input(&s, score, window, cx);
        let entry = &mut self.form.entries[ix];
        entry.field = field.to_string();
        entry.value = value.to_string();
        entry.score = score.to_string();
        cx.notify();
    }

    pub fn set_expiry(&mut self, mode: ExpiryMode, cx: &mut Context<Self>) {
        self.form.expiry = mode;
        let value = match mode {
            ExpiryMode::None => "none",
            ExpiryMode::Ttl => "ttl",
            ExpiryMode::At => "at",
        };
        self.expiry_select.update(cx, |select, cx| select.set_value(value, cx));
        cx.notify();
    }

    pub fn set_expire_at(
        &mut self,
        value: Option<crate::widgets::date_time_picker::LocalDateTime>,
        cx: &mut Context<Self>,
    ) {
        self.form.expire_at = value;
        self.expire_field.update(cx, |field, cx| field.set_value(value, cx));
        cx.notify();
    }

    /// The Raw toggle: ignored while creating or partially written (`:disabled`) and for types without it.
    pub fn set_raw_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.form.creating || self.form.partially_written || !self.form.shows_raw_toggle() {
            return;
        }
        self.form.raw_mode = on;
        cx.notify();
    }

    pub fn add_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.creating {
            return;
        }
        self.sync_form(cx);
        self.form.add_entry();
        self.ensure_entry_inputs(window, cx);
        cx.notify();
    }

    pub fn remove_entry(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.creating || self.form.entries.len() <= 1 {
            return;
        }
        self.sync_form(cx);
        self.form.remove_entry(ix);
        self.ensure_entry_inputs(window, cx);
        cx.notify();
    }

    /// `onCreateKeyTypeChange`.
    pub fn change_type(&mut self, ty: CreateKeyType, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_form(cx);
        match self.form.change_type(ty) {
            TypeChange::Ignored => {
                let current = self.form.ty.value();
                self.type_select.update(cx, |select, cx| select.set_value(current, cx));
            }
            TypeChange::Changed => self.type_select.update(cx, |select, cx| select.set_value(ty.value(), cx)),
            TypeChange::CheckJson { generation } => {
                self.type_select.update(cx, |select, cx| select.set_value(ty.value(), cx));
                self.start_json_check(generation, window, cx);
            }
        }
        self.ensure_entry_inputs(window, cx);
        cx.notify();
    }

    /// `api.redisCheckJsonModule(..)`: a failure counts as "not available"; a late answer of an older choice
    /// is dropped.
    fn start_json_check(&mut self, generation: u64, window: &mut Window, cx: &mut Context<Self>) {
        let check = self.backend.check_json_module(&self.connection_id, self.db);
        cx.spawn_in(window, async move |this, cx| {
            let available = matches!(check.await, Ok(true));
            let _ = this.update_in(cx, |this, _, cx| {
                let message = t(cx, "redis.jsonModuleNotAvailable");
                if this.form.json_check_done(generation, available, &message) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------------------------ form <-> inputs

    /// Copies what the inputs hold into the form (the inputs are the live text).
    fn sync_form(&mut self, cx: &App) {
        let read = |state: &Entity<InputState>| state.read(cx).value().to_string();
        self.form.name = read(&self.name_input);
        self.form.field = read(&self.field_input);
        self.form.score = read(&self.score_input);
        self.form.ttl = read(&self.ttl_input);
        self.form.entry_id = read(&self.entry_id_input);
        self.form.value = self.value_area.read(cx).value().to_string();
        self.form.expire_at = self.expire_field.read(cx).value();
        for entry in &mut self.form.entries {
            if let Some(inputs) = self.entry_inputs.get(&entry.id) {
                entry.field = read(&inputs.field);
                entry.value = read(&inputs.value);
                entry.score = read(&inputs.score);
            }
        }
    }

    /// One set of inputs per entry row: new rows get theirs, removed rows lose theirs.
    fn ensure_entry_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids: Vec<u32> = self.form.entries.iter().map(|entry| entry.id).collect();
        self.entry_inputs.retain(|id, _| ids.contains(id));
        for entry in &self.form.entries {
            if self.entry_inputs.contains_key(&entry.id) {
                continue;
            }
            let (field_text, value_text, score_text) = (entry.field.clone(), entry.value.clone(), entry.score.clone());
            let field_placeholder = t(cx, "redis.createFieldPlaceholder");
            let value_placeholder = t(cx, "redis.createValuePlaceholder");
            let field =
                cx.new(|cx| InputState::new(window, cx).placeholder(field_placeholder).default_value(field_text));
            let value =
                cx.new(|cx| InputState::new(window, cx).placeholder(value_placeholder).default_value(value_text));
            let score = cx.new(|cx| InputState::new(window, cx).placeholder("0").default_value(score_text));
            for input in [&field, &value, &score] {
                self._subscriptions.push(cx.observe(input, |_, _, cx| cx.notify()));
            }
            self.entry_inputs.insert(entry.id, EntryInputs { field, value, score });
        }
    }

    // ------------------------------------------------------------------------------------ create

    fn emit_toast(&mut self, text: impl Into<SharedString>, ms: u64, cx: &mut Context<Self>) {
        cx.emit(CreateKeyEvent::Toast(text.into(), ms));
    }

    /// `createRedisKey` (`RKB:2158-2300`).
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.creating || self.closed {
            return;
        }
        self.sync_form(cx);
        let name = self.form.trimmed_name().to_string();
        if name.is_empty() {
            let message = t(cx, "redis.createKeyNameRequired");
            self.form.error = message.to_string();
            self.emit_toast(message, VALIDATION_TOAST_MS, cx);
            cx.notify();
            return;
        }
        let policy = match validate_expiry(self.form.expiry, &self.form.ttl, self.form.expire_at, (self.clock)()) {
            Ok(policy) => policy,
            Err(reason) => {
                let message = t(cx, invalid_message_key(reason));
                self.form.error = message.to_string();
                self.emit_toast(message, VALIDATION_TOAST_MS, cx);
                cx.notify();
                return;
            }
        };

        let key_raw = key_text_to_raw(&name).to_string();
        let plan = self.form.plan_writes(&key_raw);
        let structured = self.form.is_structured();
        let nothing_written = t(cx, self.form.nothing_written_key());
        let partial_suffix = t(cx, "redis.createKeyPartialWrite");
        self.form.creating = true;
        self.form.error.clear();
        cx.notify();

        let (backend, connection_id, db, list) =
            (self.backend.clone(), self.connection_id.clone(), self.db, self.list.clone());
        cx.spawn_in(window, async move |this, cx| {
            let mut wrote = false;
            let mut loop_error: Option<String> = None;
            for (entry_id, write) in plan {
                match backend.write(&connection_id, db, write).await {
                    Ok(()) => {
                        wrote = true;
                        if let (true, Some(id)) = (structured, entry_id) {
                            let _ = this.update_in(cx, |this, window, cx| {
                                this.form.mark_written(id);
                                this.ensure_entry_inputs(window, cx);
                                cx.notify();
                            });
                        }
                    }
                    Err(message) => {
                        loop_error = Some(message);
                        break;
                    }
                }
            }

            if let Some(message) = loop_error {
                // A structured failure keeps the form open; a failed single write has nothing to reflect.
                if structured && wrote {
                    reflect_written_key(&this, cx, &backend, &connection_id, db, &key_raw, &list).await;
                }
                let _ = this.update_in(cx, |this, _, cx| {
                    this.form.creating = false;
                    if structured && wrote {
                        this.form.error = format!("{message} {partial_suffix}");
                        this.emit_toast(message, FAILURE_TOAST_MS, cx);
                    } else {
                        this.form.error = message;
                    }
                    cx.notify();
                });
                return;
            }

            if !wrote {
                let _ = this.update_in(cx, |this, _, cx| {
                    this.form.creating = false;
                    this.form.error = nothing_written.to_string();
                    this.emit_toast(nothing_written, VALIDATION_TOAST_MS, cx);
                    cx.notify();
                });
                return;
            }

            // The policy and the read-back are outside the structured loop: a failure here closes the dialog.
            let outcome = match apply_policy(&*backend, &connection_id, db, &key_raw, &policy).await {
                Ok(()) => sync_written_key(&this, cx, &backend, &connection_id, db, &key_raw, &list).await,
                Err(message) => Err(message),
            };
            match outcome {
                Ok(present) => {
                    let expired = t_sync(&this, cx, "redis.keyExpiredBeforeDisplay");
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.form.creating = false;
                        if !present {
                            this.emit_toast(expired, VALIDATION_TOAST_MS, cx);
                        }
                        this.close(window, cx);
                    });
                }
                Err(message) => {
                    reflect_written_key(&this, cx, &backend, &connection_id, db, &key_raw, &list).await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.form.creating = false;
                        this.emit_toast(message, FAILURE_TOAST_MS, cx);
                        this.close(window, cx);
                    });
                }
            }
        })
        .detach();
    }

    // ------------------------------------------------------------------------------------ closing

    /// Cancel, Escape, the X button and an outside press (`onCreateKeyDialogOpenChange(false)`): ignored while
    /// creating, a write may already be on the server.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.form.creating {
            return;
        }
        self.close(window, cx);
    }

    /// Takes the dialog out of the dialog layer.
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        cx.emit(CreateKeyEvent::Closed);
        // The layer's handle may be the last one, and an emit queued in this update is lost if the entity is
        // released first (the same two deferrals as the alias dialog).
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.notify();
    }

    /// Whether a popup of the dialog (a select list or the date picker) is open and owns Escape and presses.
    fn popup_open(&self, cx: &App) -> bool {
        self.type_select.read(cx).is_open()
            || self.expiry_select.read(cx).is_open()
            || self.expire_field.read(cx).is_open()
    }
}

/// The select triggers: `h-8 text-xs`.
fn select_style() -> TriggerStyle {
    TriggerStyle { height: 32., width: 0., padding_x: 10., text_size: 12., radius: 6., mono: false }
}

/// A translation read from inside the spawn.
fn t_sync(this: &WeakEntity<CreateKeyDialog>, cx: &mut gpui_kit::AsyncWindowContext, key: &str) -> SharedString {
    this.update_in(cx, |_, _, cx| t(cx, key)).unwrap_or_default()
}

/// `syncWrittenKey`: reads the key back; a `none` type means it is gone and leaves the list, anything else
/// enters it (first, or in place) and is selected. `Ok(false)` is "gone".
async fn sync_written_key(
    this: &WeakEntity<CreateKeyDialog>,
    cx: &mut gpui_kit::AsyncWindowContext,
    backend: &Rc<dyn RedisKeyBackend>,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    list: &Entity<KeyList>,
) -> Result<bool, String> {
    let value = backend.get_value(connection_id, db, key_raw).await?;
    if value.redis_type == "none" {
        let raw = key_raw.to_string();
        let list = list.clone();
        let _ = this.update_in(cx, |_, _, cx| list.update(cx, |list, cx| list.remove_key(&raw, cx)));
        return Ok(false);
    }
    let record = record_from_value(&value);
    let raw = record.key_raw.clone();
    let list = list.clone();
    let _ = this.update_in(cx, |_, _, cx| {
        list.update(cx, |list, cx| list.upsert_created(record, cx));
        cx.emit(CreateKeyEvent::Selected(raw));
    });
    Ok(true)
}

/// `reflectWrittenKey`: sync once; a "key no longer exists" error (a RedisJSON race between TYPE and JSON.GET)
/// is retried once, and the key leaves the list only if the retry confirms it. Any other error leaves the list
/// alone.
async fn reflect_written_key(
    this: &WeakEntity<CreateKeyDialog>,
    cx: &mut gpui_kit::AsyncWindowContext,
    backend: &Rc<dyn RedisKeyBackend>,
    connection_id: &str,
    db: u32,
    key_raw: &str,
    list: &Entity<KeyList>,
) {
    let Err(first) = sync_written_key(this, cx, backend, connection_id, db, key_raw, list).await else { return };
    if !is_missing_key_error(&first) {
        return;
    }
    if let Err(retry) = sync_written_key(this, cx, backend, connection_id, db, key_raw, list).await {
        if is_missing_key_error(&retry) {
            let raw = key_raw.to_string();
            let list = list.clone();
            let _ = this.update_in(cx, |_, _, cx| list.update(cx, |list, cx| list.remove_key(&raw, cx)));
        }
    }
}

/// `form_label` over a control: `grid gap-1.5 text-xs font-medium`.
fn labeled(label: SharedString, control: impl IntoElement) -> impl IntoElement {
    v_flex().gap(ds(6.)).child(form_label(label, true)).child(control)
}

/// `Input h-8 text-xs`.
fn small_input(state: &Entity<InputState>, disabled: bool) -> Input {
    let input = Styled::h(Input::new(state), ds(32.));
    input.rounded(ds(4.)).px(ds(10.)).text_size(ds(12.)).disabled(disabled)
}

impl Render for CreateKeyDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let creating = self.form.creating;
        let name_locked = creating || self.form.partially_written;
        let ty = self.form.ty;
        let (key_entity, outside, cancel_entity, cancel_x, submit_entity) = (
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
        );

        let header = v_flex().px_4().child(
            div()
                .debug_selector(|| "create-key-title".into())
                .text_size(ds(16.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .child(t(cx, "redis.createKey")),
        );

        // The type select is disabled while creating or partially written.
        let type_locked = name_locked;
        self.type_select.update(cx, |select, cx| select.set_disabled(type_locked, cx));
        self.expiry_select.update(cx, |select, cx| select.set_disabled(creating, cx));

        let mut body = v_flex().gap(ds(12.)).min_w_0();
        body = body.child(labeled(
            t(cx, "redis.createKeyName"),
            div().debug_selector(|| "create-key-name".into()).child(small_input(&self.name_input, name_locked)),
        ));
        body = body.child(labeled(
            t(cx, "redis.createKeyType"),
            div().debug_selector(|| "create-key-type-row".into()).w_full().child(self.type_select.clone()),
        ));
        if ty == CreateKeyType::Hash && self.form.raw_mode {
            body = body.child(labeled(t(cx, "redis.createField"), small_input(&self.field_input, creating)));
        }
        if ty == CreateKeyType::Zset && self.form.raw_mode {
            body = body.child(labeled(t(cx, "redis.createScore"), small_input(&self.score_input, creating)));
        }

        // Expiry: the select, then the TTL input or the date field.
        let mut expiry = v_flex()
            .gap(ds(6.))
            .child(form_label(t(cx, "redis.expiry"), true))
            .child(div().debug_selector(|| "create-key-expiry-row".into()).w_full().child(self.expiry_select.clone()));
        match self.form.expiry {
            ExpiryMode::Ttl => {
                expiry = expiry.child(labeled(t(cx, "redis.createKeyTtl"), small_input(&self.ttl_input, creating)));
            }
            ExpiryMode::At => {
                self.expire_field.update(cx, |field, cx| {
                    field.set_options(
                        DateTimeFieldOptions {
                            full_width: true,
                            disabled: creating,
                            value: field.value(),
                            ..Default::default()
                        },
                        cx,
                    )
                });
                expiry = expiry.child(labeled(t(cx, "redis.expiryAt"), self.expire_field.clone()));
            }
            ExpiryMode::None => {}
        }
        body = body.child(expiry);

        if self.form.shows_raw_toggle() {
            let toggle_entity = cx.entity().downgrade();
            let locked = creating || self.form.partially_written;
            let checked = self.form.raw_mode;
            let toggle = switch("create-key-raw-mode", checked, &theme, cx, move |_, cx| {
                let _ = toggle_entity.update(cx, |dialog, cx| dialog.set_raw_mode(!checked, cx));
            });
            body = body.child(
                h_flex()
                    .justify_end()
                    .items_center()
                    .gap(ds(6.))
                    .child(
                        div()
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "redis.createKeyRawMode")),
                    )
                    .child(div().when(locked, |d| d.opacity(0.5)).child(toggle)),
            );
        }

        if self.form.shows_entries() {
            if ty == CreateKeyType::Stream {
                body =
                    body.child(labeled(t(cx, "redis.createKeyEntryId"), small_input(&self.entry_id_input, creating)));
            }
            let add_entity = cx.entity().downgrade();
            let add = text_button(
                "create-key-add-entry",
                t(cx, "redis.createKeyAddEntry"),
                ButtonVariant::Outline,
                creating,
                &theme,
            )
            .h(ds(24.))
            .px(ds(8.))
            .gap(ds(4.))
            .text_size(ds(12.))
            .child(icon(IconName::Plus, 12., theme.foreground))
            .on_click(move |_, window, cx| {
                let _ = add_entity.update(cx, |dialog, cx| dialog.add_entry(window, cx));
            });
            let mut entries = v_flex().gap(ds(8.)).child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, "redis.createKeyEntries")),
                    )
                    .child(add),
            );
            let only_one = self.form.entries.len() <= 1;
            for (ix, entry) in self.form.entries.iter().enumerate() {
                let Some(inputs) = self.entry_inputs.get(&entry.id) else { continue };
                let mut row = h_flex().items_start().gap(ds(8.)).min_w_0();
                row = match ty {
                    CreateKeyType::Hash | CreateKeyType::Stream => row
                        .child(div().w(relative(0.4)).min_w_0().child(small_input(&inputs.field, creating)))
                        .child(div().flex_1().min_w_0().child(small_input(&inputs.value, creating))),
                    CreateKeyType::Zset => row
                        .child(div().w(ds(80.)).flex_none().child(small_input(&inputs.score, creating)))
                        .child(div().flex_1().min_w_0().child(small_input(&inputs.value, creating))),
                    _ => row.child(div().flex_1().min_w_0().child(small_input(&inputs.value, creating))),
                };
                let remove_entity = cx.entity().downgrade();
                let disabled = creating || only_one;
                let trash = icon_button(
                    format!("create-key-remove-{ix}"),
                    IconName::Trash2,
                    32.,
                    14.,
                    ButtonVariant::Ghost,
                    disabled,
                    &theme,
                )
                .on_click(move |_, window, cx| {
                    let _ = remove_entity.update(cx, |dialog, cx| dialog.remove_entry(ix, window, cx));
                });
                entries = entries.child(row.child(trash));
            }
            body = body.child(entries);
        }

        if self.form.shows_value_area() {
            let label = if matches!(ty, CreateKeyType::Set | CreateKeyType::Zset) {
                "redis.createMember"
            } else {
                "redis.createValue"
            };
            body = body.child(labeled(
                t(cx, label),
                div()
                    .debug_selector(|| "create-key-value".into())
                    .w_full()
                    .min_h(ds(112.))
                    .child(Textarea::new(&self.value_area).text_size(ds(12.)).disabled(creating)),
            ));
        }

        if !self.form.error.is_empty() {
            body = body.child(
                div()
                    .debug_selector(|| "create-key-error".into())
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.destructive)
                    .child(self.form.error.clone()),
            );
        }

        let submit_disabled = self.form.submit_disabled();
        let spinner = if creating { IconName::LoaderCircle } else { IconName::Plus };
        let footer_row = footer(&theme)
            .child(button(
                "create-key-cancel",
                t(cx, "dangerDialog.cancel"),
                ButtonKind::Ghost,
                creating,
                &theme,
                move |_, window, cx| {
                    let _ = cancel_entity.update(cx, |dialog, cx| dialog.cancel(window, cx));
                },
            ))
            .child(
                button_frame(
                    "create-key-submit",
                    ButtonKind::Primary,
                    submit_disabled,
                    &theme,
                    move |_, window, cx| {
                        let _ = submit_entity.update(cx, |dialog, cx| {
                            if !dialog.form.submit_disabled() {
                                dialog.submit(window, cx);
                            }
                        });
                    },
                )
                .gap(ds(6.))
                .child(icon(spinner, 16., theme.primary_foreground))
                .child(t(cx, "redis.createKeySubmit")),
            );

        // The body scrolls inside the dialog's height; the header and footer stay.
        let content = v_flex()
            .id("create-key-dialog")
            .debug_selector(|| "create-key-dialog".into())
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .flex_1()
            .min_h_0()
            .pt_4()
            .gap_4()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = key_entity.update(cx, |dialog, cx| {
                        if !dialog.popup_open(cx) {
                            dialog.cancel(window, cx);
                        }
                    });
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                let covered = overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                if !covered {
                    let _ = outside.update(cx, |dialog, cx| {
                        if !dialog.popup_open(cx) {
                            dialog.cancel(window, cx);
                        }
                    });
                }
            })
            .child(header)
            .child(
                div()
                    .id("create-key-body")
                    .debug_selector(|| "create-key-body".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px_4()
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(footer_row)
            .when(!creating, |content| {
                content.child(
                    div().absolute().top_2().right_2().child(
                        icon_button("create-key-close", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                            .on_click(move |_, window, cx| {
                                let _ = cancel_x.update(cx, |dialog, cx| dialog.cancel(window, cx));
                            }),
                    ),
                )
            });

        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("create-key-surface")
                .debug_selector(|| "create-key-surface".into())
                .w(ds(CREATE_KEY_DIALOG_WIDTH))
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
                .focus_trap("create-key-trap", &self.focus),
        )
    }
}

/// Opens the dialog in the overlay dialog layer of `window` and focuses the name. `None` when the window has no
/// layer or a dialog is already open in it.
pub fn open_create_key_dialog(
    args: CreateKeyArgs,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<CreateKeyDialog>> {
    use gpui_kit::AppContext as _;
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| CreateKeyDialog::new(args, window, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    overlay::show_dialog(dialog.clone().into(), window, cx);
    let input = dialog.read(cx).name_input.clone();
    input.update(cx, |input, cx| input.focus(window, cx));
    Some(dialog)
}
