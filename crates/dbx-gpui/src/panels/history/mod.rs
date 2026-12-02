//! The History panel (`components/editor/QueryHistory.vue`, `stores/historyStore.ts`).
//!
//! Mounted in the right panel host ([`crate::panels::host`]) at 288 px (`dbx-history-width`). It lists
//! the rows P2.4's executor writes (`Executor::save_history`), newest first, 100 per page with a
//! "Load more" cursor, over a fixed-height virtual list (72 px rows). Filters (kind chips, search,
//! time range, connection / database scope) each re-query 250 ms after the last change
//! ([`SEARCH_DEBOUNCE`]); an answer that is no longer the newest is dropped ([`model::HistoryStore`]).
//! Every storage call runs on `services::runtime()`.
//!
//! The panel is session state like Vue's component: opening it (the host's `Opened` event, or
//! [`HistoryPanel::activate`]) clears the filters and loads; closing it stops what is in flight.
//! While it is open a saved row refreshes it ([`notify_saved`], `historyStore.add`).
//!
//! What needs the workspace is an event ([`HistoryEvent`]): close, restore (a query tab's SQL or a
//! new tab) and rollback (the guards and the executor). The workspace answers a rollback with
//! [`HistoryPanel::rollback_finished`].

pub mod details;
pub mod filters;
pub mod model;
pub mod time;

use crate::workspace::metrics::{ds, ds_px};
use std::cell::Cell;
use std::future::Future;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::history::HistoryEntry;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{
    canvas, div, prelude::*, svg, uniform_list, Animation, AnimationExt as _, App, Bounds, ClipboardItem, Context,
    Entity, EventEmitter, FontWeight, Global, MouseButton, MouseDownEvent, Pixels, Point, SharedString, Subscription,
    Transformation, UniformListScrollHandle, WeakEntity, Window,
};

use self::details::{ConfirmDialog, ConfirmKind, DetailsDialog};
use self::model::{
    history_menu, row_view, search_request, HistoryAction, HistoryFilters, HistoryRowView, HistoryStore, ROW_HEIGHT,
    SEARCH_DEBOUNCE_MS,
};
use crate::connection_dialog::widgets::{icon_button, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::platform;
use crate::services::{self, Services};
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent};
use crate::workspace::title_bar::Toast;

/// `setTimeout(scheduleHistorySearch, 250)`.
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(SEARCH_DEBOUNCE_MS);

/// The local UTC offset at a Unix time, for the local-day boundaries and the displayed times.
pub fn local_offset(unix_secs: i64) -> i32 {
    platform::local_utc_offset_secs(unix_secs)
}

/// What the panel asks of the workspace.
#[derive(Clone, Debug)]
pub enum HistoryEvent {
    /// The close button (`closeRightSidebarPanel('history')`).
    Close,
    /// `restoreHistorySql` (`App.vue:744-760`).
    Restore(HistoryEntry),
    /// The user confirmed the rollback: run the guards and the script, answer with
    /// [`HistoryPanel::rollback_finished`].
    Rollback(HistoryEntry),
}

/// How a rollback ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RollbackOutcome {
    /// A guard said no: nothing ran, nothing is shown.
    Cancelled,
    /// The script ran and its row was saved.
    Done,
    /// The script failed; the text is already scrubbed of secrets.
    Failed(String),
}

/// A row was saved by `Executor::save_history`: the connection options learn it and an open panel
/// reloads. Carries ids and names only, never SQL or error text.
#[derive(Default)]
pub struct HistoryFeed {
    revision: u64,
    last: Option<SavedRow>,
}

#[derive(Clone, Debug)]
struct SavedRow {
    connection_id: String,
    connection_name: String,
    database: String,
}

impl Global for HistoryFeed {}

/// `historyStore.add` after `api.saveHistory`: call once the row is stored.
pub fn notify_saved(entry: &HistoryEntry, cx: &mut App) {
    notify_saved_for(&entry.connection_id, &entry.connection_name, &entry.database, cx);
}

/// [`notify_saved`] from the three fields the panel reads, for callers that moved the entry away.
pub fn notify_saved_for(connection_id: &str, connection_name: &str, database: &str, cx: &mut App) {
    let feed = cx.default_global::<HistoryFeed>();
    feed.revision += 1;
    feed.last = Some(SavedRow {
        connection_id: connection_id.to_string(),
        connection_name: connection_name.to_string(),
        database: database.to_string(),
    });
}

/// Runs `future` on the dbx-core runtime (no `spawn_blocking` on the foreground thread).
fn on_runtime<T: Send + 'static>(
    future: impl Future<Output = T> + Send + 'static,
) -> impl Future<Output = Result<T, String>> {
    let spawned = services::runtime().map(|runtime| runtime.spawn(future));
    async move {
        match spawned {
            Ok(task) => task.await.map_err(|error| format!("dbx-core task failed: {error}")),
            Err(error) => Err(error),
        }
    }
}

/// The time-range popover's state (`dateRangeOpen`, `dateRangeDraft`).
pub struct DatePopover {
    pub open: bool,
    pub draft: time::DateRange,
    /// A typed bound that is not a date: Apply stays disabled.
    pub unparsed: bool,
    pub start: Entity<InputState>,
    pub end: Entity<InputState>,
    pub trigger: Rc<Cell<Bounds<Pixels>>>,
}

/// The scope popover's state (`scopeFilterOpen`, `scopeSearchText`).
pub struct ScopePopover {
    pub open: bool,
    pub search: Entity<InputState>,
    pub trigger: Rc<Cell<Bounds<Pixels>>>,
}

pub struct HistoryPanel {
    pub(super) store: HistoryStore,
    pub(super) filters: HistoryFilters,
    pub(super) search_input: Entity<InputState>,
    pub(super) date: DatePopover,
    pub(super) scope: ScopePopover,
    /// Bumped by every filter change; only the newest timer searches.
    debounce: u64,
    /// `selectedEntry`: the details dialog's row.
    pub(super) selected: Option<HistoryEntry>,
    menu: Entity<ContextMenu<HistoryAction>>,
    /// The row the menu was opened for, kept until the next one.
    menu_entry: Option<HistoryEntry>,
    menu_open: bool,
    /// `isRollingBack`.
    pub(super) rolling_back: bool,
    /// The native rollback confirm is up (Vue's `window.confirm` blocks, so it cannot open twice).
    confirming_rollback: bool,
    scroll: UniformListScrollHandle,
    /// The active tab's connection and database (`currentConnectionId`, `currentDatabase`).
    current: (Option<String>, Option<String>),
    _dialog_release: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<HistoryEvent> for HistoryPanel {}

impl HistoryPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_placeholder = t(cx, "history.search");
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(search_placeholder));
        let date_start = cx.new(|cx| InputState::new(window, cx).placeholder("yyyy/mm/dd"));
        let date_end = cx.new(|cx| InputState::new(window, cx).placeholder("yyyy/mm/dd"));
        let scope_placeholder = t(cx, "history.scope.search");
        let scope_search = cx.new(|cx| InputState::new(window, cx).placeholder(scope_placeholder));
        let menu = cx.new(|_| ContextMenu::<HistoryAction>::new());
        let mut subscriptions =
            vec![
                cx.subscribe_in(&search_input, window, |this, input, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        if this.filters.text != text {
                            this.filters.text = text;
                            this.schedule_search(cx);
                        }
                    }
                }),
                cx.subscribe_in(&date_start, window, |this, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.date_inputs_changed(cx);
                    }
                }),
                cx.subscribe_in(&date_end, window, |this, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.date_inputs_changed(cx);
                    }
                }),
                cx.subscribe_in(&scope_search, window, |_, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                }),
                cx.subscribe_in(&menu, window, |this, _, event: &ContextMenuEvent<HistoryAction>, window, cx| {
                    match event {
                        ContextMenuEvent::Activated(action) => this.menu_activated(*action, window, cx),
                        ContextMenuEvent::Closed => {
                            this.menu_open = false;
                            cx.notify();
                        }
                    }
                }),
            ];
        // `historyStore.add`: a row saved while the panel is open refreshes it.
        subscriptions.push(cx.observe_global::<HistoryFeed>(|this, cx| this.on_saved(cx)));
        HistoryPanel {
            store: HistoryStore::default(),
            filters: HistoryFilters::default(),
            search_input,
            date: DatePopover {
                open: false,
                draft: time::DateRange::default(),
                unparsed: false,
                start: date_start,
                end: date_end,
                trigger: Rc::new(Cell::new(Bounds::default())),
            },
            scope: ScopePopover { open: false, search: scope_search, trigger: Rc::new(Cell::new(Bounds::default())) },
            debounce: 0,
            selected: None,
            menu,
            menu_entry: None,
            menu_open: false,
            rolling_back: false,
            confirming_rollback: false,
            scroll: UniformListScrollHandle::new(),
            current: (None, None),
            _dialog_release: None,
            _subscriptions: subscriptions,
        }
    }

    // ------------------------------------------------------------------ state for the workspace and tests

    pub fn store(&self) -> &HistoryStore {
        &self.store
    }

    pub fn filters(&self) -> &HistoryFilters {
        &self.filters
    }

    pub fn selected(&self) -> Option<&HistoryEntry> {
        self.selected.as_ref()
    }

    pub fn is_rolling_back(&self) -> bool {
        self.rolling_back
    }

    /// The search box (tests type into it).
    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search_input
    }

    /// The two date fields of the time-range popover, start then end.
    pub fn date_inputs(&self) -> (&Entity<InputState>, &Entity<InputState>) {
        (&self.date.start, &self.date.end)
    }

    pub fn is_date_popover_open(&self) -> bool {
        self.date.open
    }

    pub fn is_scope_popover_open(&self) -> bool {
        self.scope.open
    }

    /// The draft of the time-range popover.
    pub fn date_draft(&self) -> &time::DateRange {
        &self.date.draft
    }

    /// The active tab's connection and database (`props.currentConnectionId`, `currentDatabase`).
    pub fn set_context(&mut self, connection_id: Option<String>, database: Option<String>, cx: &mut Context<Self>) {
        if self.current != (connection_id.clone(), database.clone()) {
            self.current = (connection_id, database);
            cx.notify();
        }
    }

    /// `onMounted`: the filters start clean, the connection options and the first page load.
    pub fn activate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.store.set_panel_active(true);
        self.reset_filters(window, cx);
        self.load_connection_options(cx);
        self.run_search(false, cx);
        cx.notify();
    }

    /// `onBeforeUnmount`: in-flight loads become stale, the pending debounce is dropped.
    pub fn deactivate(&mut self, cx: &mut Context<Self>) {
        self.store.set_panel_active(false);
        self.debounce += 1;
        self.date.open = false;
        self.scope.open = false;
        self.menu.update(cx, |menu, cx| menu.close(cx));
        self.selected = None;
        cx.notify();
    }

    fn reset_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filters = HistoryFilters::default();
        self.date.open = false;
        self.date.draft = time::DateRange::default();
        self.scope.open = false;
        self.search_input.update(cx, |input, cx| input.set_value("", window, cx));
        self.scope.search.update(cx, |input, cx| input.set_value("", window, cx));
    }

    // ------------------------------------------------------------------ loading

    /// `runHistorySearch` / `loadMore`. Errors are shown by the panel, not toasted.
    pub fn run_search(&mut self, append: bool, cx: &mut Context<Self>) {
        let request = if append {
            match self.store.load_more_request() {
                Some(request) => request,
                None => return,
            }
        } else {
            search_request(&self.filters, None, &local_offset)
        };
        let Some(ticket) = self.store.begin_search(request, append) else {
            return;
        };
        let Some(storage) = cx.try_global::<Services>().map(|services| services.storage.clone()) else {
            self.store.finish_search(&ticket, Err("services are not available".to_string()));
            return;
        };
        let request = ticket.request.clone();
        let load = on_runtime(async move { storage.search_history_entries(request).await });
        cx.spawn(async move |this, cx| {
            let result = load.await.and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                this.store.finish_search(&ticket, result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// `loadConnectionOptions`.
    pub fn load_connection_options(&mut self, cx: &mut Context<Self>) {
        let Some(storage) = cx.try_global::<Services>().map(|services| services.storage.clone()) else {
            return;
        };
        let serial = self.store.begin_options();
        let load = on_runtime(async move { storage.load_history_connection_options().await });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(options)) = load.await {
                let _ = this.update(cx, |this, cx| {
                    if this.store.finish_options(serial, options) {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// `scheduleHistorySearch`: every filter change goes through one 250 ms timer.
    pub fn schedule_search(&mut self, cx: &mut Context<Self>) {
        self.debounce += 1;
        let generation = self.debounce;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.debounce == generation && this.store.is_panel_active() {
                    this.run_search(false, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// `historyStore.add` tail: the options learn the connection; the newest request runs again.
    fn on_saved(&mut self, cx: &mut Context<Self>) {
        let Some(row) = cx.try_global::<HistoryFeed>().and_then(|feed| feed.last.clone()) else {
            return;
        };
        let entry = HistoryEntry {
            id: String::new(),
            connection_id: row.connection_id,
            connection_name: row.connection_name,
            database: row.database,
            sql: String::new(),
            executed_at: String::new(),
            execution_time_ms: 0,
            success: true,
            error: None,
            activity_kind: "query".to_string(),
            operation: String::new(),
            target: String::new(),
            affected_rows: None,
            rollback_sql: None,
            details_json: None,
        };
        if let Some(request) = self.store.after_add(&entry) {
            if let Some(ticket) = self.store.begin_search(request, false) {
                if let Some(storage) = cx.try_global::<Services>().map(|services| services.storage.clone()) {
                    let request = ticket.request.clone();
                    let load = on_runtime(async move { storage.search_history_entries(request).await });
                    cx.spawn(async move |this, cx| {
                        let result = load.await.and_then(|result| result);
                        let _ = this.update(cx, |this, cx| {
                            this.store.finish_search(&ticket, result);
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }
        }
        cx.notify();
    }

    // ------------------------------------------------------------------ actions

    /// `copyText`: the clipboard and the "Copied" toast.
    pub fn copy_text(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        Toast::show(t(cx, "grid.copied"), Duration::from_millis(2000), cx);
    }

    /// Click on a row, or View Details: the dialog opens (`selectedEntry = entry`).
    pub fn view_details(&mut self, entry: HistoryEntry, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(entry.clone());
        let panel = cx.weak_entity();
        let dialog = cx.new(|cx| DetailsDialog::new(entry, panel, cx));
        self._dialog_release = Some(cx.observe_release(&dialog, |this, _, cx| {
            this.selected = None;
            cx.notify();
        }));
        window.open_dialog(cx, move |shell, window, _| {
            shell
                .w(ds_px(details::DETAILS_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(dialog.clone())
        });
        cx.notify();
    }

    /// `restore`: the SQL goes to the editor and the dialog closes.
    pub fn restore(&mut self, entry: HistoryEntry, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(HistoryEvent::Restore(entry));
        self.close_details(window, cx);
    }

    fn close_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.take().is_some() {
            window.close_dialog(cx);
        }
        cx.notify();
    }

    /// `rollback` (`QH:359-397`): nothing runs without the native confirm ([`platform::confirm`],
    /// non-blocking); the answer is handled in a spawned task.
    pub fn request_rollback(&mut self, entry: HistoryEntry, window: &mut Window, cx: &mut Context<Self>) {
        if !model::can_rollback(&entry) || self.rolling_back || self.confirming_rollback {
            return;
        }
        let message = t(cx, "history.rollbackConfirm").to_string();
        self.confirming_rollback = true;
        let answer = platform::confirm(&message, window, cx);
        cx.spawn_in(window, async move |panel, cx| {
            let confirmed = answer.await;
            let _ = panel.update(cx, |this, cx| {
                this.confirming_rollback = false;
                if confirmed {
                    this.rolling_back = true;
                    cx.emit(HistoryEvent::Rollback(entry));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The workspace's answer to [`HistoryEvent::Rollback`].
    pub fn rollback_finished(&mut self, outcome: RollbackOutcome, window: &mut Window, cx: &mut Context<Self>) {
        self.rolling_back = false;
        match outcome {
            RollbackOutcome::Cancelled => {}
            RollbackOutcome::Done => {
                Toast::show(t(cx, "history.rollbackSuccess"), Duration::from_millis(2000), cx);
                self.close_details(window, cx);
            }
            RollbackOutcome::Failed(message) => {
                let text = t_args(cx, "history.rollbackFailed", &[("message", &message)]);
                Toast::show(text, Duration::from_millis(5000), cx);
            }
        }
        cx.notify();
    }

    /// The Delete menu row (`confirmDeleteEntry`).
    pub fn confirm_delete(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_confirm(ConfirmKind::Delete(id), window, cx);
    }

    /// The trash button (`confirmClearHistory`): only with something to clear.
    pub fn confirm_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.can_clear() {
            self.open_confirm(ConfirmKind::Clear, window, cx);
        }
    }

    fn open_confirm(&mut self, kind: ConfirmKind, window: &mut Window, cx: &mut Context<Self>) {
        let panel = cx.weak_entity();
        let dialog = cx.new(|_| ConfirmDialog::new(kind, panel));
        window.open_dialog(cx, move |shell, window, _| {
            shell
                .w(ds_px(details::CONFIRM_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(dialog.clone())
        });
    }

    /// `executeDelete` -> `store.remove`: the search is invalidated while the delete runs; the row
    /// leaves the list afterwards and the options reload.
    pub fn execute_delete(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(storage) = cx.try_global::<Services>().map(|services| services.storage.clone()) else {
            return;
        };
        self.store.begin_destructive();
        let row = id.clone();
        let delete = on_runtime(async move { storage.delete_history_entry(&row).await });
        cx.spawn(async move |this, cx| {
            let result = delete.await.and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                this.store.end_destructive();
                match result {
                    Ok(()) => {
                        this.store.remove_local(&id);
                        this.load_connection_options(cx);
                    }
                    Err(error) => eprintln!("DBX_GPUI history-delete-failed: {error}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// `executeClear` -> `store.clear`.
    pub fn execute_clear(&mut self, cx: &mut Context<Self>) {
        let Some(storage) = cx.try_global::<Services>().map(|services| services.storage.clone()) else {
            return;
        };
        self.store.begin_destructive();
        let clear = on_runtime(async move { storage.clear_history().await });
        cx.spawn(async move |this, cx| {
            let result = clear.await.and_then(|result| result);
            let _ = this.update(cx, |this, cx| {
                this.store.end_destructive();
                match result {
                    Ok(()) => this.store.clear_local(),
                    Err(error) => eprintln!("DBX_GPUI history-clear-failed: {error}"),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ------------------------------------------------------------------ the context menu

    fn open_menu(&mut self, ix: usize, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.store.entries.get(ix).cloned() else {
            return;
        };
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        let items = history_menu(&entry, &translate);
        self.menu_entry = Some(entry);
        self.menu_open = true;
        let menu = self.menu.clone();
        menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
        cx.notify();
    }

    fn menu_activated(&mut self, action: HistoryAction, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.menu_entry.clone() else {
            return;
        };
        match action {
            HistoryAction::ViewDetails => self.view_details(entry, window, cx),
            HistoryAction::Restore => self.restore(entry, window, cx),
            // `analyzeAi` belongs to the AI phase (R6): the row renders disabled.
            HistoryAction::AnalyzeWithAi => {}
            HistoryAction::CopySql => self.copy_text(entry.sql, cx),
            HistoryAction::Rollback => self.request_rollback(entry, window, cx),
            HistoryAction::Delete => self.confirm_delete(entry.id, window, cx),
        }
    }

    /// The context menu entity (tests drive it).
    pub fn context_menu(&self) -> Entity<ContextMenu<HistoryAction>> {
        self.menu.clone()
    }

    // ------------------------------------------------------------------ rendering

    fn render_rows(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui_kit::AnyElement> {
        let theme = DbxTheme::get(cx);
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        let views: Vec<(usize, String, HistoryRowView)> = range
            .filter_map(|ix| {
                self.store
                    .entries
                    .get(ix)
                    .map(|entry| (ix, entry.id.clone(), row_view(entry, &translate, &local_offset)))
            })
            .collect();
        views
            .into_iter()
            .map(|(ix, id, view)| {
                let highlighted = self.selected.as_ref().is_some_and(|entry| entry.id == id)
                    || (self.menu_open && self.menu_entry.as_ref().is_some_and(|entry| entry.id == id));
                self.render_row(ix, &id, &view, highlighted, &theme, cx)
            })
            .collect()
    }

    /// One row: `h-[72px] cursor-pointer select-none border-b border-border/50 px-3 py-2 text-xs`.
    fn render_row(
        &self,
        ix: usize,
        id: &str,
        view: &HistoryRowView,
        highlighted: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let muted = theme.muted_foreground;
        let hover = with_opacity(theme.accent, 0.4);
        let selector = format!("history-row-{ix}");
        let row_id = id.to_string();
        let status_color = if view.failed { tailwind("red-500") } else { tailwind("green-500") };
        v_flex()
            .id(("history-row", ix))
            .debug_selector(move || selector.clone())
            .h(ds(ROW_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .overflow_hidden()
            .cursor_pointer()
            .border_b_1()
            .border_color(with_opacity(theme.border, 0.5))
            .px(ds(12.))
            .py(ds(8.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .when(highlighted, |row| row.bg(theme.accent).text_color(theme.accent_foreground))
            .when(!highlighted, |row| row.hover(move |style| style.bg(hover)))
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(entry) = this.store.entries.iter().find(|entry| entry.id == row_id).cloned() {
                    this.view_details(entry, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_menu(ix, event.position, window, cx)
                }),
            )
            // Line 1: kind badge `h-5 w-9 rounded border px-1 text-[10px]`, title, time.
            .child(
                h_flex()
                    .mb(ds(2.))
                    .items_center()
                    .gap(ds(4.))
                    .child(
                        div()
                            .debug_selector(move || format!("history-kind-{ix}"))
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .h(ds(20.))
                            .w(ds(36.))
                            .px(ds(4.))
                            .rounded(theme.radius_sm)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(ds(10.))
                            .line_height(ds(10.))
                            .text_color(muted)
                            .child(view.kind_short.clone()),
                    )
                    .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(view.title.clone()))
                    .child(div().ml_auto().flex_shrink_0().text_color(muted).child(view.time.clone())),
            )
            // Line 2: mono SQL.
            .child(div().truncate().font_family("Menlo").text_color(muted).child(view.sql_line.clone()))
            // Line 3: Database icon, `connection / database`, and the elapsed time or "Failed".
            .child(
                h_flex()
                    .mt(ds(2.))
                    .items_center()
                    .gap(ds(8.))
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_center()
                            .gap(ds(4.))
                            .text_color(muted)
                            .child(
                                svg().path(IconName::Database.path()).size(ds(12.)).flex_shrink_0().text_color(muted),
                            )
                            .child(div().min_w_0().truncate().child(view.meta.clone())),
                    )
                    .child(div().ml_auto().flex_shrink_0().text_color(status_color).child(view.elapsed.clone())),
            )
            .into_any_element()
    }
}

/// The spinning `LoaderCircle` (`animate-spin`).
fn spinner(id: &'static str, size: f32, color: gpui_kit::Rgba) -> impl IntoElement {
    svg().path(IconName::LoaderCircle.path()).size(ds(size)).flex_shrink_0().text_color(color).with_animation(
        id,
        Animation::new(Duration::from_secs(1)).repeat(),
        |svg, delta| svg.with_transformation(Transformation::rotate(gpui_kit::percentage(delta))),
    )
}

impl Render for HistoryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let muted = theme.muted_foreground;

        // Header: `h-9 flex items-center gap-1 px-2 border-b shrink-0 bg-muted/20`.
        let trash = self.store.can_clear().then(|| {
            icon_button("history-clear", IconName::Trash2, 20., 12., ButtonVariant::Ghost, false, &theme)
                .on_click(cx.listener(|this, _, window, cx| this.confirm_clear(window, cx)))
        });
        let header = h_flex()
            .debug_selector(|| "history-header".into())
            .h(ds(36.))
            .flex_shrink_0()
            .items_center()
            .gap(ds(4.))
            .px(ds(8.))
            .border_b_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .child(
                div()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(cx, "history.title")),
            )
            .children((self.store.total > 0).then(|| {
                div()
                    .debug_selector(|| "history-total".into())
                    .text_size(ds(10.))
                    .line_height(ds(15.))
                    .text_color(muted)
                    .child(self.store.total.to_string())
            }))
            .child(div().flex_1())
            .children(trash)
            .child(
                icon_button("history-close", IconName::X, 20., 12., ButtonVariant::Ghost, false, &theme)
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(HistoryEvent::Close))),
            );

        let filter_block = self.render_filters(&theme, window, cx);

        // List area: `flex min-h-0 flex-1 flex-col`.
        let has_entries = !self.store.entries.is_empty();
        let list = has_entries.then(|| {
            div().relative().flex_1().min_h_0().child(
                uniform_list(
                    "history-list",
                    self.store.entries.len(),
                    cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)),
                )
                .track_scroll(&self.scroll)
                .size_full(),
            )
        });
        let status_text = |selector: &'static str, text: SharedString, color: gpui_kit::Rgba| {
            div()
                .debug_selector(move || selector.into())
                .px(ds(12.))
                .py(ds(32.))
                .text_center()
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(color)
                .child(text)
        };
        let status = if self.store.loading && !has_entries {
            Some(
                h_flex()
                    .debug_selector(|| "history-loading".into())
                    .items_center()
                    .justify_center()
                    .gap(ds(8.))
                    .px(ds(12.))
                    .py(ds(32.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(muted)
                    .child(spinner("history-spinner", 14., muted))
                    .child(t(cx, "common.loading"))
                    .into_any_element(),
            )
        } else if !self.store.error.is_empty() && !has_entries {
            Some(status_text("history-error", self.store.error.clone().into(), theme.destructive).into_any_element())
        } else if !has_entries {
            let key = if self.filters.is_filtered() { "history.emptyFiltered" } else { "history.empty" };
            Some(status_text("history-empty", t(cx, key), muted).into_any_element())
        } else {
            None
        };
        let load_more = self.store.next_cursor.is_some().then(|| {
            let loading = self.store.loading_more;
            let hover_bg = theme.accent;
            let hover_fg = theme.foreground;
            h_flex()
                .id("history-load-more")
                .debug_selector(|| "history-load-more".into())
                .h(ds(32.))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .gap(ds(4.))
                .border_t_1()
                .border_color(theme.border)
                .text_size(ds(12.))
                .line_height(ds(16.))
                .text_color(muted)
                .when(!loading, |button| {
                    button
                        .cursor_pointer()
                        .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
                        .on_click(cx.listener(|this, _, _, cx| this.run_search(true, cx)))
                })
                .when(loading, |button| button.opacity(0.6))
                .children(loading.then(|| spinner("history-more-spinner", 14., muted)))
                .child(if loading { t(cx, "common.loading") } else { t(cx, "history.loadMore") })
        });

        v_flex()
            .id("history-panel")
            .debug_selector(|| "history-panel".into())
            .size_full()
            .overflow_hidden()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(header)
            .child(filter_block)
            .child(v_flex().flex_1().min_h_0().children(list).children(status).children(load_more))
            .child(self.menu.clone())
    }
}

/// A probe that stores its element's window bounds (popover anchors).
pub(super) fn probe(cell: &Rc<Cell<Bounds<Pixels>>>) -> impl IntoElement {
    let cell = cell.clone();
    canvas(move |bounds, _, _| cell.set(bounds), |_, _, _, _| {}).absolute().size_full()
}

/// A weak handle for the dialogs.
pub(super) type PanelHandle = WeakEntity<HistoryPanel>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_debounce_is_250ms() {
        assert_eq!(SEARCH_DEBOUNCE, Duration::from_millis(250));
        assert_eq!(model::ROW_HEIGHT, 72.);
        assert_eq!(model::PAGE_LIMIT, 100);
    }
}
