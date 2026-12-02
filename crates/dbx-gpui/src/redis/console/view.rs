//! The Redis command console (P5.4 Task 1, `RedisKeyBrowser.vue:3497-3560` and the run loop at `:1916-2002`,
//! `:2304-2375`, `:2878-2956`, `:3013-3028`).
//!
//! A terminal over a gpui `list()` (R3: styled rows, no free text selection; a right click on a row copies its
//! command or its output) and a one-line input. Every backend call goes through [`RedisConsoleBackend`] (whose
//! production side hops onto `services::runtime()`); the answer is applied with `cx.spawn` after a generation check
//! (`run_gen`), a big reply is formatted on `cx.background_spawn`, and a dropped console writes nothing.
//!
//! Layout contract (Build 4): the root is `size_full`, the transcript column `flex_1().min_h_0()` with the list
//! `size_full()` in it (a definite height), the input row `flex_none`.
//!
//! Task 3 (completion) extends this file at three places: the `on_input_key` chain (its keys come first, in the
//! order of `RKB:2886-2956`), `on_press_enter` and the struct fields. Logs and `Debug` carry ids and counts only.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::input::{IndentInline, Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, list, percentage, prelude::*, svg, Animation, AnimationExt as _, AnyElement, App, AsyncApp, ClipboardItem,
    Context, Entity, EventEmitter, KeyDownEvent, ListAlignment, ListState, MouseButton, MouseDownEvent, Pixels, Point,
    Render, ScrollHandle, SharedString, Subscription, Transformation, WeakEntity, Window,
};
use serde_json::Value;

use super::completion_menu::{insertion_for, render_menu, selected_matches_input, MenuState};
use super::history::redis_history_entry;
use super::model::{cap_output, ConsoleEntry, ConsoleModel, TRANSIENT_MS};
use super::palette;
use super::plan::{plan_command, CommandPlan};
use super::session::next_command_db;
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::rules::js_trim;
use crate::redis::bus::{redis_bus, KeyStats, RedisBusEvent};
use crate::redis::command_table::is_mutating_command;
use crate::redis::completion::{
    build_items_from_context, byte_to_char, completion_context, takes_key_argument, CompletionIndex, ContextMode,
    MENU_LIMIT,
};
use crate::redis::completion_cache::{completion_cache, docs_for, index_for_docs, keys_for};
use crate::redis::console_backend::RedisConsoleBackend;
use crate::redis::format::format_console_value;
use crate::redis::shield::shield_on;
use crate::settings::editor::EditorSettingsView;
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent, MenuItem};
use crate::widgets::danger_confirm::{open_danger_dialog, DangerConfirm, DangerConfirmEvent};
use crate::workspace::metrics::{ds, ds_px};

/// The toast of a copied row (`redis.copied`), in ms.
const COPIED_TOAST_MS: u64 = 2_000;

/// What the console tells its owner (the browser).
#[derive(Clone, Debug, PartialEq)]
pub enum ConsoleEvent {
    /// A command that may change the key set finished: the key list reloads (`await loadKeys()`, `RKB:1954`).
    KeysMutated,
    Toast(SharedString, u64),
}

impl EventEmitter<ConsoleEvent> for RedisConsole {}

type Formatter = Arc<dyn Fn(&Value) -> String + Send + Sync>;

pub struct RedisConsole {
    model: ConsoleModel,
    input: Entity<InputState>,
    backend: Rc<dyn RedisConsoleBackend>,
    connection_id: String,
    running: bool,
    run_gen: u64,
    list_state: ListState,
    /// The model changed since the list last synced; `changed_from` is the first changed list item and
    /// `reset_list` says an item left or the order changed, so the whole list resets.
    dirty: bool,
    changed_from: usize,
    reset_list: bool,
    formatter: Formatter,
    copy_menu: Entity<ContextMenu<String>>,
    /// `(CSS font stack, resolved family)` of the editor font setting.
    font: Option<(String, SharedString)>,
    /// The completion menu (`commandCompletion*`, `RKB:200-207`), the index it reads and the counters that drop a stale
    /// answer: `completion_epoch` (`commandCompletionRequestId`) and `docs_epoch` (`commandDocumentationRequestId`).
    menu: MenuState,
    menu_scroll: ScrollHandle,
    index: Arc<CompletionIndex>,
    /// `commandDocumentationConnectionId === connectionId`: the docs were asked for once (an error counts: no retry).
    docs_loaded: bool,
    completion_epoch: u64,
    docs_epoch: u64,
    _subscriptions: Vec<Subscription>,
}

impl RedisConsole {
    /// `db` is the browser's database: the first prompt and the first command's database.
    pub fn new(
        connection_id: String,
        db: u32,
        backend: Rc<dyn RedisConsoleBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let copy_menu = cx.new(|_| ContextMenu::<String>::new());
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                match event {
                    InputEvent::PressEnter { .. } => this.on_press_enter(window, cx),
                    // `@input="onCommandInput"`: typing (not a programmatic `set_value`) refreshes the menu.
                    InputEvent::Change => this.refresh_completions(false, cx),
                    _ => {}
                }
            }),
            cx.subscribe(&copy_menu, |_, _, event: &ContextMenuEvent<String>, cx| {
                if let ContextMenuEvent::Activated(text) = event {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                    cx.emit(ConsoleEvent::Toast(t(cx, "redis.copied"), COPIED_TOAST_MS));
                }
            }),
        ];
        RedisConsole {
            model: ConsoleModel::new(db),
            input,
            backend,
            connection_id,
            running: false,
            run_gen: 0,
            // Item 0 is the welcome line; entry `i` is item `i + 1`.
            list_state: ListState::new(1, ListAlignment::Top, ds_px(600., window)),
            dirty: false,
            changed_from: usize::MAX,
            reset_list: false,
            formatter: Arc::new(format_console_value),
            copy_menu,
            font: None,
            menu: MenuState::default(),
            menu_scroll: ScrollHandle::new(),
            index: Arc::new(CompletionIndex::new(&[])),
            docs_loaded: false,
            completion_epoch: 0,
            docs_epoch: 0,
            _subscriptions: subscriptions,
        }
    }

    pub fn model(&self) -> &ConsoleModel {
        &self.model
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    pub fn list_state(&self) -> &ListState {
        &self.list_state
    }

    /// The completion menu (a test seam and the view's state).
    pub fn menu(&self) -> &MenuState {
        &self.menu
    }

    pub fn copy_menu(&self) -> &Entity<ContextMenu<String>> {
        &self.copy_menu
    }

    pub fn input_text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// A test seam (and the paste target of the AI hooks): types `text` into the input.
    pub fn set_input_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_value(text.to_string(), window, cx));
    }

    /// Replaces the function that turns a result into text, which runs on a background thread. A test seam.
    pub fn set_formatter(&mut self, formatter: Arc<dyn Fn(&Value) -> String + Send + Sync>) {
        self.formatter = formatter;
    }

    pub fn focus_input(&self, window: &mut Window, cx: &mut App) {
        let input = self.input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    // ------------------------------------------------------------------------------------ transcript

    fn changed(&mut self, from_entry: usize, reset: bool) {
        self.dirty = true;
        self.changed_from = self.changed_from.min(from_entry + 1);
        self.reset_list |= reset;
    }

    fn push_entry(&mut self, command: &str, output: &str, error: bool) -> u64 {
        let dropping = self.model.entries().len() >= super::model::ENTRY_CAP;
        let at = self.model.entries().len();
        let id = self.model.push_entry(command, output, error);
        self.changed(at, dropping);
        id
    }

    /// `output` is already capped ([`cap_output`], run on the background executor).
    fn update_entry(&mut self, id: u64, output: String, error: bool) {
        if let Some(at) = self.model.entries().iter().position(|entry| entry.id == id) {
            self.model.update_entry_capped(id, output.into(), error);
            self.changed(at, false);
        }
    }

    fn remove_entry(&mut self, id: u64) {
        self.model.remove_entry(id);
        self.changed(0, true);
    }

    fn clear_transcript(&mut self) {
        self.model.clear();
        self.changed(0, true);
    }

    /// The history button (`clearInMemoryHistory`, `RKB:2878`): the transcript empties; the input stays.
    pub fn clear_history(&mut self, cx: &mut Context<Self>) {
        self.clear_transcript();
        cx.notify();
    }

    /// Brings the list in line with the transcript: an appended entry splices in, a changed one remeasures, any
    /// removal resets, and every change scrolls to the end (`scrollCommandTerminalToEnd`, `RKB:1799`).
    fn sync_list(&mut self) {
        if !self.dirty {
            return;
        }
        let count = self.model.entries().len() + 1;
        let old = self.list_state.item_count();
        if self.reset_list || count < old {
            self.list_state.reset(count);
        } else {
            if count > old {
                self.list_state.splice(old..old, count - old);
            }
            self.list_state.remeasure_items(self.changed_from.min(count)..count);
        }
        self.list_state.scroll_to_end();
        self.dirty = false;
        self.changed_from = usize::MAX;
        self.reset_list = false;
    }

    // ----------------------------------------------------------------------------------------- input

    fn clear_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_input_text("", window, cx);
        self.model.reset_recall();
    }

    /// The key chain of the input (`onCommandInputKeydown`, `RKB:2886-2956`). Task 3 puts its keys in front: Mod+Space,
    /// Tab, Esc, then Up and Down on an open menu.
    fn on_input_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = &event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        // Mod+Space forces the menu open, Escape and the arrows drive it (`RKB:2889-2911`); Tab is an action of the input
        // (`IndentInline`), taken in the capture phase below.
        if (modifiers.control || modifiers.platform) && key == "space" {
            self.refresh_completions(true, cx);
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.menu.is_open() {
            self.dismiss_completions(cx);
            cx.stop_propagation();
            return;
        }
        if (key == "up" || key == "down") && self.menu.move_selection(if key == "up" { -1 } else { 1 }) {
            self.menu_scroll.scroll_to_item(self.menu.selected);
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let plain = !modifiers.modified();
        match key {
            "up" if plain => {
                if let Some(text) = self.model.recall_up() {
                    self.set_input_text(&text, window, cx);
                    self.dismiss_completions(cx);
                }
                cx.stop_propagation();
            }
            "down" if plain => {
                if let Some(text) = self.model.recall_down() {
                    self.set_input_text(&text, window, cx);
                    self.dismiss_completions(cx);
                }
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// Enter in the input (`RKB:2912-2920`): never run a partial command before the docs can resolve it; accept the
    /// selected completion unless the input already is it; else execute.
    fn on_press_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.docs_loading {
            return;
        }
        if let Some(insertion) = self.selected_insertion(cx) {
            if !selected_matches_input(&insertion) && self.accept_completion(self.menu.selected, window, cx) {
                return;
            }
        }
        self.submit(window, cx);
    }

    // ------------------------------------------------------------------------------------- completion

    /// `requestCommandDocumentation` (`RKB:2612-2635`): the docs of the connection, once. The menu shows its spinner
    /// meanwhile and Enter waits; an error leaves no docs and no guessed commands (and no retry); a success refreshes
    /// the menu when the input holds text. The index is built off the foreground.
    pub fn request_docs(&mut self, cx: &mut Context<Self>) {
        if self.menu.docs_loading || self.docs_loaded {
            return;
        }
        self.docs_epoch += 1;
        let epoch = self.docs_epoch;
        self.menu.docs_loading = true;
        let backend = self.backend.clone();
        let connection_id = self.connection_id.clone();
        let db = self.model.db();
        let cache = completion_cache(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let docs = Box::pin(docs_for(cache.clone(), &*backend, &connection_id, db)).await;
            let index = match docs {
                Ok(docs) => Some(index_for_docs(&cache, &connection_id, docs, cx).await),
                Err(_) => None,
            };
            let _ = this.update(cx, |this, cx| {
                if this.docs_epoch != epoch {
                    return;
                }
                this.menu.docs_loading = false;
                this.docs_loaded = true;
                let loaded = index.is_some();
                if let Some(index) = index {
                    this.index = index;
                }
                if loaded && !this.input_text(cx).is_empty() {
                    this.refresh_completions(false, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `dismissCommandCompletions`: an answer still on its way is dropped.
    pub fn dismiss_completions(&mut self, cx: &mut Context<Self>) {
        self.completion_epoch += 1;
        self.menu.dismiss();
        cx.notify();
    }

    /// `refreshCommandCompletions` (`RKB:2644-2674`): the menu for the text before the caret. Key names are only asked
    /// for at a documented key argument, from the cache or one load; a failed load is no keys.
    pub fn refresh_completions(&mut self, force: bool, cx: &mut Context<Self>) {
        let (text, start) = {
            let input = self.input.read(cx);
            (input.value().to_string(), input.selected_range().start)
        };
        if !force && text.is_empty() {
            self.dismiss_completions(cx);
            return;
        }
        self.request_docs(cx);
        let index = self.index.clone();
        let context = completion_context(&text, byte_to_char(&text, start), &index);
        self.completion_epoch += 1;
        let epoch = self.completion_epoch;
        self.menu.items.clear();
        self.menu.selected = 0;
        let needs_keys = context.mode == ContextMode::Argument
            && takes_key_argument(
                context.command_name.as_deref(),
                &index,
                context.argument_index.unwrap_or(0),
                context.argument_values.as_deref().unwrap_or_default(),
            );
        self.menu.loading = needs_keys;
        if !needs_keys {
            self.menu.items = build_items_from_context(&context, &index, &[]).into_iter().take(MENU_LIMIT).collect();
            cx.notify();
            return;
        }
        let backend = self.backend.clone();
        let connection_id = self.connection_id.clone();
        let db = self.model.db();
        let cache = completion_cache(cx);
        // The warm path (as the editor's): cached keys fill the menu now, so a keystroke never flashes the spinner.
        let cached = cache.borrow().keys(&connection_id, &db.to_string());
        if let Some(keys) = cached {
            self.menu.items = build_items_from_context(&context, &index, &keys).into_iter().take(MENU_LIMIT).collect();
            self.menu.loading = false;
            cx.notify();
            return;
        }
        cx.spawn(async move |this, cx| {
            let keys = Box::pin(keys_for(cache, &*backend, &connection_id, db)).await.map(|keys| keys.to_vec());
            let keys = keys.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if this.completion_epoch != epoch {
                    return;
                }
                this.menu.items =
                    build_items_from_context(&context, &index, &keys).into_iter().take(MENU_LIMIT).collect();
                this.menu.loading = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// `selectCommandCompletion` for a pointer move.
    pub(super) fn select_completion(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.menu.items.len() && self.menu.selected != index {
            self.menu.selected = index;
            cx.notify();
        }
    }

    /// The accept of the selected row against the input as it is now (`commandCompletionInsertion`).
    fn selected_insertion(&self, cx: &App) -> Option<super::completion_menu::Insertion> {
        let item = self.menu.selected_item()?;
        let input = self.input.read(cx);
        let range = input.selected_range();
        Some(insertion_for(&input.value(), range.start, range.end, item, &self.index))
    }

    /// `acceptCommandCompletion` (`RKB:2730-2746`): the text and the caret change, the menu closes, and an accepted
    /// keyword that wants a space asks for the next menu. False when there is no such row.
    pub(super) fn accept_completion(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(item) = self.menu.items.get(row).cloned() else { return false };
        let insertion = {
            let input = self.input.read(cx);
            let range = input.selected_range();
            insertion_for(&input.value(), range.start, range.end, &item, &self.index)
        };
        let (text, caret) = (insertion.result(), insertion.caret());
        self.input.update(cx, |input, cx| {
            input.set_value(text, window, cx);
            input.set_selected_range(caret..caret, cx);
        });
        self.dismiss_completions(cx);
        self.focus_input(window, cx);
        if insertion.append_space {
            self.refresh_completions(true, cx);
        }
        true
    }

    // ------------------------------------------------------------------------------------ execution

    /// `executeCommand` (`RKB:2304-2357`). A submit while a command runs does nothing (Vue only makes the input
    /// read-only).
    pub fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let text = self.input_text(cx);
        let command = js_trim(&text).to_string();
        self.dismiss_completions(cx);
        match plan_command(&text, shield_on(cx)) {
            CommandPlan::Empty => {
                let prompt_entry = self.push_entry("", &t(cx, "redis.commandEmpty"), true);
                self.remove_after_a_second(prompt_entry, cx);
            }
            CommandPlan::ClearScreen => {
                self.clear_transcript();
                self.clear_input(window, cx);
            }
            CommandPlan::Blocked => {
                self.push_entry(&command, &t(cx, "redis.commandBlocked"), true);
                self.clear_input(window, cx);
            }
            CommandPlan::NeedsConfirm => {
                self.clear_input(window, cx);
                self.confirm_then_run(command, window, cx);
            }
            CommandPlan::Run => {
                self.clear_input(window, cx);
                self.run_command(command, cx);
            }
        }
        cx.notify();
    }

    /// `appendCommandOutput`'s `setTimeout(..., 1000)`.
    fn remove_after_a_second(&mut self, id: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(TRANSIENT_MS)).await;
            let _ = this.update(cx, |this, cx| {
                this.remove_entry(id);
                cx.notify();
            });
        })
        .detach();
    }

    /// The danger dialog of a confirm-level command (`pendingDanger`, `RKB:2347-2350`, `applyDangerAction`): Confirmed
    /// runs the command, anything else runs nothing (a window without the overlay answers Cancelled: fail closed).
    fn confirm_then_run(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        let mut spec = DangerConfirm::new("");
        spec.message = Some(t(cx, "dangerDialog.redisCommandMessage"));
        spec.details = Some(command.clone());
        spec.confirm_label = Some(t(cx, "dangerDialog.confirm"));
        spec.close_on_confirm = true;
        spec.show_suppress = false;
        spec.destructive = true;
        let mut ticket = open_danger_dialog(spec, window, cx);
        cx.spawn(async move |this, cx| {
            loop {
                match ticket.next().await {
                    Some(DangerConfirmEvent::Confirmed { .. }) => break,
                    None | Some(DangerConfirmEvent::Cancelled) => return,
                    Some(_) => {}
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.run_command(command, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// `runRedisCommand` (`RKB:1939-1973`). The echo entry goes in at once; the answer fills the same entry.
    fn run_command(&mut self, command: String, cx: &mut Context<Self>) {
        self.running = true;
        self.run_gen += 1;
        let generation = self.run_gen;
        let executed_db = self.model.db();
        let entry = self.push_entry(&command, "", false);
        let backend = self.backend.clone();
        let connection_id = self.connection_id.clone();
        let formatter = self.formatter.clone();
        let reply = backend.execute(&connection_id, executed_db, &command, !shield_on(cx));
        cx.spawn(async move |this, cx| match reply.await {
            Ok(result) => {
                // Format and cap off the foreground: a 5 MB reply costs the UI thread only the final apply.
                let (text, value) = cx
                    .background_spawn(async move {
                        let value = result.value;
                        (cap_output(formatter(&value)), value)
                    })
                    .await;
                // No generation check on the entry, the history row or the mutation effects: the server ran this
                // command whatever started after it, and entries are addressed by id. Only `running` is the latest
                // run's (a confirmed command can start while another runs).
                let _ = this.update(cx, |this, cx| {
                    this.update_entry(entry, text, false);
                    // The db this command ran on is `executed_db`; the prompt moves after it.
                    this.model.set_db(next_command_db(executed_db, &command, &value));
                    if this.run_gen == generation {
                        this.running = false;
                    }
                    if is_mutating_command(&command) {
                        completion_cache(cx).borrow_mut().invalidate(&connection_id, Some(&executed_db.to_string()));
                        cx.emit(ConsoleEvent::KeysMutated);
                        this.refresh_key_counts(cx);
                    }
                    this.persist_history(command, executed_db, Ok(value), cx);
                    cx.notify();
                });
            }
            Err(error) => {
                let message = backend.scrub(&connection_id, error).await;
                let _ = this.update(cx, |this, cx| {
                    this.update_entry(entry, cap_output(message.clone()), true);
                    if this.run_gen == generation {
                        this.running = false;
                    }
                    this.persist_history(command, executed_db, Err(message), cx);
                    cx.notify();
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// `refreshRedisDbKeyCounts` (`CS:4891`): fire and forget; one `KeyStats` per `(db, keys)` pair.
    fn refresh_key_counts(&self, cx: &mut Context<Self>) {
        let counts = self.backend.refresh_db_key_counts(&self.connection_id);
        let connection_id = self.connection_id.clone();
        cx.spawn(async move |_, cx: &mut AsyncApp| {
            let pairs = counts.await;
            cx.update(|cx| {
                let bus = redis_bus(cx);
                for (db, total) in pairs {
                    let event = RedisBusEvent::KeyStats {
                        connection_id: connection_id.clone(),
                        db,
                        stats: KeyStats { total: Some(total), ..KeyStats::default() },
                    };
                    bus.update(cx, |_, cx| cx.emit(event));
                }
            });
        })
        .detach();
    }

    /// `persistRedisHistory` (`RKB:1975-1995`): the command and the error pass through `backend.scrub` (the
    /// connection's secrets), the result through `save_history`'s own scrub. The row builds off the foreground.
    fn persist_history(&self, command: String, db: u32, outcome: Result<Value, String>, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        let connection_id = self.connection_id.clone();
        cx.spawn(async move |_, cx: &mut AsyncApp| {
            let command = backend.scrub(&connection_id, command).await;
            let entry = cx
                .background_spawn(async move {
                    match outcome {
                        Ok(value) => redis_history_entry(&connection_id, "", db, &command, true, None, Some(&value)),
                        Err(error) => redis_history_entry(&connection_id, "", db, &command, false, Some(error), None),
                    }
                })
                .await;
            backend.save_history(entry).await;
        })
        .detach();
    }

    /// `insertCommand` (`RKB:3013-3021`): the trimmed command goes into the input and the input takes focus. False for
    /// an empty command or while one runs.
    pub fn insert_command(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let command = js_trim(command);
        if command.is_empty() || self.running {
            return false;
        }
        self.set_input_text(command, window, cx);
        self.focus_input(window, cx);
        true
    }

    /// `executeAiCommand` (`RKB:3023-3028`): the interactive path, so the shield, the confirm and the blocked entry
    /// behave as for a typed command.
    pub fn execute_command(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.insert_command(command, window, cx) {
            return false;
        }
        self.submit(window, cx);
        true
    }

    // ------------------------------------------------------------------------------------------ view

    /// The editor font setting as a family GPUI can draw (`dbx-editor-font-family`), cached per CSS stack.
    fn font_family(&mut self, cx: &App) -> SharedString {
        let stack = cx.try_global::<EditorSettingsView>().map(EditorSettingsView::font_family).unwrap_or_default();
        if let Some((cached, family)) = &self.font {
            if *cached == stack {
                return family.clone();
            }
        }
        let family: SharedString = (!stack.is_empty())
            .then(|| crate::fonts::resolve_stack(&stack, cx))
            .flatten()
            .map_or_else(|| cx.theme().mono_font_family.clone(), Into::into);
        self.font = Some((stack, family.clone()));
        family
    }

    fn open_copy_menu(&mut self, text: String, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        let mut item = MenuItem::new(t(cx, "common.copy"));
        item.action = Some(text);
        self.copy_menu.update(cx, |menu, cx| menu.open(position, vec![item], window, cx));
    }
}

/// The `list()` row of one entry (`RKB:3504-3510`): the prompt, the command, then the output block.
fn entry_row(entry: ConsoleEntry, console: WeakEntity<RedisConsole>) -> AnyElement {
    let id = entry.id;
    let (command, output) = (entry.command.clone(), entry.output.clone());
    let copy_command = {
        let console = console.clone();
        move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
            let (text, position) = (command.clone(), event.position);
            let _ = console.update(cx, |console, cx| console.open_copy_menu(text, position, window, cx));
        }
    };
    let copy_output = {
        let console = console.clone();
        let text = output.clone();
        move |event: &MouseDownEvent, window: &mut Window, cx: &mut App| {
            let (text, position) = (text.to_string(), event.position);
            let _ = console.update(cx, |console, cx| console.open_copy_menu(text, position, window, cx));
        }
    };
    let color = if entry.error { palette::error() } else { palette::output() };
    v_flex()
        .w_full()
        .px(ds(16.))
        .pb(ds(8.))
        .debug_selector(move || format!("redis-console-entry-{id}"))
        .child(
            h_flex()
                .w_full()
                .items_start()
                .gap(ds(8.))
                .on_mouse_down(MouseButton::Right, copy_command)
                .child(div().flex_none().text_color(palette::prompt()).child(entry.prompt))
                .child(div().flex_1().min_w_0().text_color(palette::text()).child(entry.command)),
        )
        .children((!entry.output.is_empty()).then(|| {
            div()
                .w_full()
                .text_color(color)
                .on_mouse_down(MouseButton::Right, copy_output)
                .debug_selector(move || format!("redis-console-output-{id}"))
                .child(entry.output)
        }))
        .into_any_element()
}

impl Render for RedisConsole {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_list();
        let family = self.font_family(cx);
        let console = cx.entity();
        let welcome = t(cx, "redis.commandWelcome");
        let rows = list(self.list_state.clone(), move |ix, _, app| {
            if ix == 0 {
                return div()
                    .w_full()
                    .px(ds(16.))
                    .pt(ds(16.))
                    .pb(ds(16.))
                    .text_color(palette::text())
                    .debug_selector(|| "redis-console-welcome".into())
                    .child(welcome.clone())
                    .into_any_element();
            }
            match console.read(app).model.entries().get(ix - 1).cloned() {
                Some(entry) => entry_row(entry, console.downgrade()),
                None => div().into_any_element(),
            }
        })
        .size_full();
        let running = self.running;
        let spinner = running.then(|| {
            svg()
                .path(IconName::LoaderCircle.path())
                .size(ds(14.))
                .flex_none()
                .text_color(palette::muted())
                .with_animation(
                    "redis-console-spinner",
                    Animation::new(Duration::from_secs(1)).repeat(),
                    |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
                )
        });
        v_flex()
            .id("redis-console")
            .debug_selector(|| "redis-console".into())
            .relative()
            .size_full()
            .min_h_0()
            .bg(palette::background())
            .font_family(family)
            .text_size(ds(13.))
            .line_height(ds(20.))
            .text_color(palette::text())
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.focus_input(window, cx)))
            .child(
                div()
                    .id("redis-console-terminal")
                    .debug_selector(|| "redis-console-terminal".into())
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pb(ds(12.))
                    .child(rows),
            )
            .child(
                h_flex()
                    .id("redis-console-form")
                    .flex_none()
                    .w_full()
                    .items_center()
                    .gap(ds(8.))
                    .px(ds(16.))
                    .py(ds(8.))
                    .border_t_1()
                    .border_color(palette::divider())
                    .bg(palette::background())
                    .child(
                        div()
                            .flex_none()
                            .text_color(palette::prompt())
                            .debug_selector(|| "redis-console-prompt".into())
                            .child(self.model.prompt()),
                    )
                    .child(
                        div()
                            .id("redis-console-input")
                            .debug_selector(|| "redis-console-input".into())
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .text_color(palette::text())
                            .when(running, |input| input.opacity(0.5))
                            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                this.on_input_key(event, window, cx)
                            }))
                            // `@click.stop="onCommandInputClick"`: a click refreshes the menu for the caret.
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_completions(false, cx)))
                            // Tab (not Shift+Tab) accepts the selected completion; the input binds it to `IndentInline` and the
                            // root to focus movement, both of which run after this capture. Without a menu row it goes on.
                            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                                if this.accept_completion(this.menu.selected, window, cx) {
                                    cx.stop_propagation();
                                }
                            }))
                            .children(render_menu(&self.menu, &self.menu_scroll, cx))
                            .child(
                                Input::new(&self.input)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .readonly(running)
                                    .h(ds(20.))
                                    .text_size(ds(13.)),
                            ),
                    )
                    .children(spinner),
            )
            .child(self.copy_menu.clone())
    }
}
