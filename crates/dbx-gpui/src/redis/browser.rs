//! The Redis browser tab (`components/redis/RedisKeyBrowser.vue`, P5.2 Task 9): the key pane on the left, the
//! right pane's tab strip (Key detail, Command line, and Pub/Sub and Slow Log drawn disabled) and its body, the
//! splitter between them, the typed slots P5.3 (the value viewer) and P5.4 (the console) fill, the bus
//! listener, and pause and resume with the tab's visibility.
//!
//! Vue: splitpanes `RKB:3139-3141,3447-3453` (key pane 36 %, min 24; workspace 64 %, min 36; the first pane's
//! minimum is `min(256px, 64%)`; a 1 px divider that turns primary on hover), the tab strip `:3470-3512`,
//! `:2823-2875` (flush listener, pause), `:2956-3012` (activation), `:1566-1641` (the viewer's events).
//!
//! Layout contract (a zero-height pane here hides everything below it): the root is `size_full`, the left pane
//! and the right pane both take the row's full height (`h_full`), the right pane is a column whose header is
//! `flex_none` and whose body is `flex_1().min_h_0()`, and every body wraps its view in `size_full`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use dbx_app::redis::RedisValue;
use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::{h_flex, tooltip::Tooltip, v_flex};
use gpui_kit::{
    canvas, div, prelude::*, px, relative, AnyView, App, Bounds, Context, Entity, EventEmitter, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, Render, SharedString, Subscription,
    Window,
};
use serde_json::Value;

use super::backend::{CoreKeyBackend, RedisKeyBackend};
use super::bus::{redis_bus, RedisBusEvent};
use super::create_key::model::record_from_value;
use super::key_pane::{KeyPane, KeyPaneEvent};
use super::keylist::{KeyListSettings, KeyRecord, RawKey};
use crate::connection_dialog::password_prompt::PasswordPromptQueue;
use crate::connection_dialog::widgets::{button_frame, icon, ButtonVariant};
use crate::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::executor::Executor;
use crate::query::rules;
use crate::services::Services;
use crate::settings::editor::EditorSettingsView;
use crate::theme::DbxTheme;
use crate::widgets::splitter::{SplitAxis, Splitter};
use crate::workspace::metrics::ds;

/// `REDIS_SCAN_PAGE_SIZE_DEFAULT` (`redisKeyPattern.ts:37`).
const DEFAULT_PAGE_SIZE: usize = 1000;
/// The workspace pane's share of the width (`<Pane :size="64" :min-size="36">`), and its bounds: the key pane's
/// `:min-size="24"` leaves it at most 76 %.
const DEFAULT_SECOND: f32 = 0.64;
const MIN_SECOND: f32 = 0.36;
const MAX_SECOND: f32 = 0.76;
/// `min-width: min(256px, 64%)` of the first pane (`RKB:3849-3851`).
const FIRST_MIN_PX: f32 = 256.;
const FIRST_MIN_SHARE: f32 = 0.64;
/// The right pane's header (`h-9`).
const HEADER_HEIGHT: f32 = 36.;

/// The right pane's panels (`activeSidePanel`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidePanel {
    Detail,
    Command,
    PubSub,
    SlowLog,
}

impl SidePanel {
    const ALL: [SidePanel; 4] = [SidePanel::Detail, SidePanel::Command, SidePanel::PubSub, SidePanel::SlowLog];

    fn selector(self) -> &'static str {
        match self {
            SidePanel::Detail => "redis-side-tab-detail",
            SidePanel::Command => "redis-side-tab-command",
            SidePanel::PubSub => "redis-side-tab-pubsub",
            SidePanel::SlowLog => "redis-side-tab-slowlog",
        }
    }

    fn label_key(self) -> &'static str {
        match self {
            SidePanel::Detail => "redis.keyDetail",
            SidePanel::Command => "redis.commandLine",
            SidePanel::PubSub => "redis.pubsub",
            SidePanel::SlowLog => "redis.slowlog",
        }
    }

    fn icon(self) -> IconName {
        match self {
            SidePanel::Detail => IconName::KeyRound,
            SidePanel::Command => IconName::SquareTerminal,
            SidePanel::PubSub => IconName::Radio,
            SidePanel::SlowLog => IconName::Clock,
        }
    }
}

#[derive(Clone, PartialEq)]
pub enum RedisBrowserEvent {
    SelectionChanged(Option<RawKey>),
}

impl std::fmt::Debug for RedisBrowserEvent {
    /// The selected key's length only, never the key.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RedisBrowserEvent::SelectionChanged(Some(raw)) => {
                write!(f, "SelectionChanged(Some(<raw, {} bytes>))", raw.len())
            }
            RedisBrowserEvent::SelectionChanged(None) => write!(f, "SelectionChanged(None)"),
        }
    }
}

impl EventEmitter<RedisBrowserEvent> for RedisBrowser {}

/// R17. What a detail-pane builder gets (P5.3's viewer); `metadata` is the key's row.
pub struct DetailArgs {
    pub connection_id: String,
    pub db: u32,
    pub key_raw: RawKey,
    pub key_display: SharedString,
    pub metadata: Option<KeyRecord>,
}

/// The typed handle of the pane shown for the selected key. Dropped when the selection changes or clears.
pub trait DetailPane: 'static {
    fn view(&self) -> AnyView;
    fn pause(&self, cx: &mut App);
    fn resume(&self, cx: &mut App);
    fn focus_find(&self, window: &mut Window, cx: &mut App) -> bool;
    fn set_metadata(&self, metadata: Option<KeyRecord>, cx: &mut App);
}

pub type DetailFactory = Rc<dyn Fn(DetailArgs, &mut Window, &mut Context<RedisBrowser>) -> Option<Rc<dyn DetailPane>>>;

/// The console (P5.4), built once on the first open of the Command panel.
pub trait CommandPane: 'static {
    fn view(&self) -> AnyView;
    fn on_opened(&self, window: &mut Window, cx: &mut App);
    fn insert_command(&self, command: &str, window: &mut Window, cx: &mut App) -> bool;
    fn execute_command(&self, command: &str, window: &mut Window, cx: &mut App) -> bool;
    fn clear_history(&self, cx: &mut App);
}

/// Arguments: connection id, db.
pub type CommandFactory = Rc<dyn Fn(&str, u32, &mut Window, &mut Context<RedisBrowser>) -> Option<Rc<dyn CommandPane>>>;

/// Called with the connection id and db after a key was renamed (P5.4 drops its completion cache).
pub type KeyRenamedHook = Rc<dyn Fn(&str, u32, &mut App)>;

/// A `None` slot draws that panel's tab disabled.
#[derive(Clone, Default)]
pub struct BrowserSlots {
    pub detail: Option<DetailFactory>,
    pub command: Option<CommandFactory>,
    pub key_renamed: Option<KeyRenamedHook>,
}

/// The one place production slots are wired. This plan ships `BrowserSlots::default()`; P5.3 sets `detail`,
/// P5.4 sets `command` and `key_renamed`, one line each (re-read the file first).
pub fn browser_slots(services: &Services) -> BrowserSlots {
    let mut slots = BrowserSlots::default();
    slots.detail = Some(crate::redis::value::detail_pane::detail_factory(
        Rc::new(crate::redis::value::backend::CoreValueBackend::new(services)),
        Rc::new(crate::redis::value::backend::SystemClock),
    ));
    slots.command = Some(crate::redis::console::command_pane::core_command_factory(services.clone()));
    slots.key_renamed = Some(Rc::new(|connection_id, db, cx| {
        crate::redis::completion_cache::completion_cache(cx)
            .borrow_mut()
            .invalidate(connection_id, Some(&db.to_string()));
    }));
    slots
}

/// A test seam: when this global is set, [`RedisBrowser::new`] (the production path of a new and a restored
/// tab) uses this backend instead of the core one, so the workspace's start/pause wiring can be driven with a
/// fake.
#[derive(Clone)]
pub struct RedisBackendOverride(pub Rc<dyn RedisKeyBackend>);

impl gpui_kit::Global for RedisBackendOverride {}

/// The password prompt of a window without the prompt queue: every request is cancelled.
struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> futures::future::BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

/// The list settings of a connection (`redisKeySeparator`, `redisScanPageSize`, `redisInfiniteScrollEnabled`,
/// `redisInfiniteScrollMaxKeys`, `RKB:337-340`). `None` is a connection not found: the defaults.
pub fn key_list_settings(config: Option<&ConnectionConfig>, cx: &App) -> KeyListSettings {
    let (separator, page_size) = match config {
        Some(config) => (
            config.redis_key_separator.clone(),
            config.redis_scan_page_size.map_or(DEFAULT_PAGE_SIZE, |size| size as usize),
        ),
        None => (":".to_string(), DEFAULT_PAGE_SIZE),
    };
    let view = cx.try_global::<EditorSettingsView>();
    let infinite_scroll = view.and_then(|view| view.get("infiniteScroll")) == Some(&Value::Bool(true));
    let enabled = view.and_then(|view| view.get("queryResultMaxRowsEnabled")) != Some(&Value::Bool(false));
    let value = view.and_then(|view| view.get("queryResultMaxRows")).cloned().unwrap_or(Value::Null);
    let max_keys = rules::effective_max_rows(enabled, &value).unwrap_or(rules::MAX_QUERY_RESULT_MAX_ROWS);
    KeyListSettings { page_size, separator, infinite_scroll, max_keys }
}

fn same_settings(a: &KeyListSettings, b: &KeyListSettings) -> bool {
    a.page_size == b.page_size
        && a.separator == b.separator
        && a.infinite_scroll == b.infinite_scroll
        && a.max_keys == b.max_keys
}

/// The first pane's minimum width for a container of `width` pixels.
fn first_pane_min(width: f32, scale: f32) -> f32 {
    (FIRST_MIN_PX * scale).min(width * FIRST_MIN_SHARE)
}

/// A `redis` tab's content: one connection and one database.
pub struct RedisBrowser {
    connection_id: String,
    db: u32,
    backend: Rc<dyn RedisKeyBackend>,
    slots: BrowserSlots,
    pane: Entity<KeyPane>,
    active_panel: SidePanel,
    detail: Option<(RawKey, Rc<dyn DetailPane>)>,
    command: Option<Rc<dyn CommandPane>>,
    /// The tab is in front (`redisBrowserIsActive`); the bus listener and the loads follow it.
    active: bool,
    /// `start` ran: the connection is being (or was) ensured.
    started: bool,
    /// The connection was ensured; before that a resume loads nothing.
    ready: bool,
    /// Bumped by every activation and deactivation: an `ensure_connected` answer resumes only its own.
    activation: u64,
    /// `autofocusSearchOnce` (`RKB:2592-2599`): the key search takes the focus when the browser first shows.
    focus_search_once: bool,
    splitter: Splitter,
    /// The workspace pane's share of the width.
    second: f32,
    /// The pointer's offset inside the divider at mouse down.
    grab: f32,
    container_width: Rc<Cell<f32>>,
    divider_bounds: Rc<Cell<Bounds<Pixels>>>,
    _subscriptions: Vec<Subscription>,
}

impl RedisBrowser {
    /// The production constructor (`Workspace::build_redis_browser`): the core backend and the slots of
    /// [`browser_slots`]. The browser starts when it first comes to the front (a restored hidden tab neither
    /// connects nor loads until it is shown, as a Vue `KeepAlive` tab is not mounted before).
    pub fn new(
        connection_id: String,
        db: u32,
        services: Services,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prompter: Arc<dyn PasswordPrompter> = match PasswordPromptQueue::global(cx) {
            Some(queue) => Arc::new(queue),
            None => Arc::new(NoPrompt),
        };
        let backend: Rc<dyn RedisKeyBackend> = match cx.try_global::<RedisBackendOverride>() {
            Some(over) => over.0.clone(),
            None => Rc::new(CoreKeyBackend::new(Executor::from_services(&services, prompter), &services)),
        };
        let slots = browser_slots(&services);
        let mut browser = Self::build(connection_id, db, backend, slots, window, cx);
        browser.active = false;
        browser
    }

    /// Tests, and P5.3 / P5.4 tests with fakes: the browser is in front and starts at once.
    pub fn with_slots(
        connection_id: String,
        db: u32,
        key_backend: Rc<dyn RedisKeyBackend>,
        slots: BrowserSlots,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut browser = Self::build(connection_id, db, key_backend, slots, window, cx);
        browser.start(cx);
        browser
    }

    fn build(
        connection_id: String,
        db: u32,
        backend: Rc<dyn RedisKeyBackend>,
        slots: BrowserSlots,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = key_list_settings(None, cx);
        let pane = {
            let (connection_id, backend) = (connection_id.clone(), backend.clone());
            cx.new(|cx| KeyPane::new(connection_id, db, backend, settings, window, cx))
        };
        let mut subscriptions = vec![cx.subscribe_in(&pane, window, Self::on_pane_event)];
        let bus = redis_bus(cx);
        subscriptions.push(cx.subscribe(&bus, Self::on_bus_event));
        Self {
            connection_id,
            db,
            backend,
            slots,
            pane,
            active_panel: SidePanel::Detail,
            detail: None,
            command: None,
            active: true,
            started: false,
            ready: false,
            activation: 0,
            focus_search_once: false,
            splitter: Splitter::new(SplitAxis::Columns, MIN_SECOND, MAX_SECOND, cx),
            second: DEFAULT_SECOND,
            grab: 0.,
            container_width: Rc::new(Cell::new(0.)),
            divider_bounds: Rc::new(Cell::new(Bounds::default())),
            _subscriptions: subscriptions,
        }
    }

    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }

    pub fn db(&self) -> u32 {
        self.db
    }

    pub fn key_pane(&self) -> &Entity<KeyPane> {
        &self.pane
    }

    /// The selected key's row.
    pub fn selected_key(&self, cx: &App) -> Option<KeyRecord> {
        let raw = self.pane.read(cx).selected()?;
        self.pane.read(cx).key_list().read(cx).store().get(&raw).cloned()
    }

    pub fn active_panel(&self) -> SidePanel {
        self.active_panel
    }

    /// Whether a panel's tab is enabled: Detail always, Command when `slots.command` is set, Pub/Sub and Slow Log
    /// never (owner cut, drawn disabled).
    pub fn panel_enabled(&self, panel: SidePanel) -> bool {
        match panel {
            SidePanel::Detail => true,
            SidePanel::Command => self.slots.command.is_some(),
            SidePanel::PubSub | SidePanel::SlowLog => false,
        }
    }

    /// The workspace pane's share of the width (the splitter's second pane).
    pub fn workspace_fraction(&self) -> f32 {
        self.second
    }

    pub fn has_detail_pane(&self) -> bool {
        self.detail.is_some()
    }

    pub fn detail_key(&self) -> Option<RawKey> {
        self.detail.as_ref().map(|(raw, _)| raw.clone())
    }

    pub fn has_command_pane(&self) -> bool {
        self.command.is_some()
    }

    /// `openCommandPanel` and the tab clicks. Command builds its pane on the first open and tells it
    /// (`on_opened`) every time; a panel without a slot is ignored.
    pub fn set_active_panel(&mut self, panel: SidePanel, window: &mut Window, cx: &mut Context<Self>) {
        if !self.panel_enabled(panel) {
            return;
        }
        if panel == SidePanel::Command {
            if self.command.is_none() {
                let Some(factory) = self.slots.command.clone() else { return };
                let (connection_id, db) = (self.connection_id.clone(), self.db);
                self.command = factory(&connection_id, db, window, cx);
            }
            let Some(command) = self.command.clone() else { return };
            self.active_panel = panel;
            command.on_opened(window, cx);
        } else {
            self.active_panel = panel;
        }
        cx.notify();
    }

    /// The connection's settings changed (a saved edit, the first build): templates and list settings follow.
    pub fn apply_config(&mut self, config: &ConnectionConfig, cx: &mut Context<Self>) {
        let settings = key_list_settings(Some(config), cx);
        let templates = config.redis_key_templates.clone();
        self.pane.update(cx, |pane, cx| {
            if !same_settings(pane.key_list().read(cx).settings(), &settings) {
                pane.set_settings(settings, cx);
            }
            pane.set_connection_templates(templates, cx);
        });
    }

    // ----------------------------------------------------------------------------------- lifecycle

    /// `onMounted` (`RKB:2956-2965`): ensure the connection once, then load the first page. A failure is
    /// logged with ids only and the load still goes on (it reports its own error). Idempotent.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.started {
            return;
        }
        self.started = true;
        let connected = self.backend.ensure_connected(&self.connection_id);
        cx.spawn(async move |this, cx| {
            let result = connected.await;
            let _ = this.update(cx, |browser, cx| {
                if result.is_err() {
                    eprintln!(
                        "redis: ensure_connected failed for connection {} db {}",
                        browser.connection_id, browser.db
                    );
                }
                browser.ready = true;
                if browser.active {
                    browser.pane.update(cx, |pane, cx| pane.resume(cx));
                }
            });
        })
        .detach();
    }

    /// The tab came to the front (`onActivated`, `RKB:2956-2993`): the first time it starts; later the
    /// connection is ensured again (`RKB:2966-2975`), then the pane and the detail pane resume (the list reloads
    /// when its keys were discarded). A tab hidden again before the answer arrives resumes nothing.
    pub fn on_activated(&mut self, cx: &mut Context<Self>) {
        self.active = true;
        self.activation += 1;
        if !self.started {
            self.focus_search_once = true;
            self.start(cx);
            return;
        }
        if self.ready {
            let generation = self.activation;
            let connected = self.backend.ensure_connected(&self.connection_id);
            cx.spawn(async move |this, cx| {
                let result = connected.await;
                let _ = this.update(cx, |browser, cx| {
                    if !browser.active || browser.activation != generation {
                        return;
                    }
                    if result.is_err() {
                        eprintln!(
                            "redis: ensure_connected failed for connection {} db {}",
                            browser.connection_id, browser.db
                        );
                    }
                    browser.pane.update(cx, |pane, cx| pane.resume(cx));
                    if let Some((_, detail)) = &browser.detail {
                        detail.resume(cx);
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// The tab left the front (`onDeactivated`, `RKB:2841-2875`): the pane pauses and stops listening to the
    /// bus; the detail pane pauses. The loaded keys and the search text stay (`tabState`).
    pub fn on_deactivated(&mut self, cx: &mut Context<Self>) {
        self.active = false;
        self.activation += 1;
        self.pane.update(cx, |pane, cx| pane.pause(cx));
        if let Some((_, detail)) = &self.detail {
            detail.pause(cx);
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    fn on_bus_event(&mut self, _bus: Entity<super::bus::RedisBus>, event: &RedisBusEvent, cx: &mut Context<Self>) {
        // The listener exists only while active (`RKB:2829-2839`).
        let RedisBusEvent::DbFlushed { connection_id, db } = event else { return };
        if !self.active || connection_id != &self.connection_id || *db != self.db {
            return;
        }
        self.pane.update(cx, |pane, cx| pane.on_db_flushed(cx));
    }

    // ------------------------------------------------------------------------------- the key pane

    fn on_pane_event(
        &mut self,
        _pane: &Entity<KeyPane>,
        event: &KeyPaneEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            KeyPaneEvent::KeySelected(Some(raw)) => {
                self.select(raw.clone(), window, cx);
                cx.emit(RedisBrowserEvent::SelectionChanged(Some(raw.clone())));
            }
            KeyPaneEvent::KeyActivated(_) => {
                // `onRowClick` (`RKB:1532`, `:1542`): a click on a key brings the Key detail panel back.
                if self.active_panel != SidePanel::Detail {
                    self.active_panel = SidePanel::Detail;
                    cx.notify();
                }
            }
            KeyPaneEvent::KeySelected(None) => {
                self.detail = None;
                cx.emit(RedisBrowserEvent::SelectionChanged(None));
                cx.notify();
            }
            KeyPaneEvent::KeysDeleted(raws) => {
                if self.detail.as_ref().is_some_and(|(raw, _)| raws.contains(raw)) {
                    self.detail = None;
                    cx.notify();
                }
            }
            // The pane showed the toast itself; showing it here too would draw it twice.
            KeyPaneEvent::Toast(..) => {}
        }
    }

    /// `<RedisValueViewer :key="selectedKey.key_raw">`: the same raw keeps its pane, another raw replaces it.
    fn select(&mut self, raw: RawKey, window: &mut Window, cx: &mut Context<Self>) {
        if self.detail.as_ref().is_some_and(|(current, _)| *current == raw) {
            return;
        }
        self.detail = None;
        let metadata = self.pane.read(cx).key_list().read(cx).store().get(&raw).cloned();
        if let Some(factory) = self.slots.detail.clone() {
            let key_display: SharedString = match &metadata {
                Some(record) => SharedString::from(record.display.to_string()),
                None => SharedString::from(raw.to_string()),
            };
            let args = DetailArgs {
                connection_id: self.connection_id.clone(),
                db: self.db,
                key_raw: raw.clone(),
                key_display,
                metadata,
            };
            self.detail = factory(args, window, cx).map(|pane| (raw, pane));
        }
        cx.notify();
    }

    /// The viewer's `@loaded` (`onKeyLoaded`, `RKB:1619-1641`): a key that no longer exists leaves the list;
    /// else its row takes the fresh type, TTL, size and preview, and the pane is told the row.
    pub fn key_loaded(&mut self, value: &RedisValue, cx: &mut Context<Self>) {
        let record = record_from_value(value);
        let list = self.pane.read(cx).key_list().clone();
        let known = list.update(cx, |list, cx| list.apply_key_metadata(record.clone(), cx));
        if value.redis_type == "none" {
            return;
        }
        if known {
            if let Some((raw, pane)) = &self.detail {
                if *raw == record.key_raw {
                    pane.set_metadata(Some(record), cx);
                }
            }
        }
    }

    /// The viewer's `@deleted` (`onKeyDeleted`).
    pub fn key_deleted(&mut self, raw: &str, cx: &mut Context<Self>) {
        let list = self.pane.read(cx).key_list().clone();
        list.update(cx, |list, cx| list.remove_key(raw, cx));
    }

    /// The viewer's `@renamed` (`onKeyRenamed`, `RKB:1570-1606`): the row changes identity, the new raw is
    /// selected when the old one was, and the slot's hook runs (P5.4 drops its completion cache).
    pub fn key_renamed(&mut self, old: &str, new: RawKey, display: Arc<str>, cx: &mut Context<Self>) {
        let was_selected = self.pane.read(cx).selected().is_some_and(|raw| raw.as_ref() == old);
        let list = self.pane.read(cx).key_list().clone();
        list.update(cx, |list, cx| list.rename_key(old, new.clone(), display, cx));
        if was_selected {
            self.pane.update(cx, |pane, cx| pane.select_key(Some(new), cx));
        }
        if let Some(hook) = self.slots.key_renamed.clone() {
            hook(&self.connection_id, self.db, cx);
        }
    }

    /// `RKB:2748-2751` and the focus-search shortcut (`CA:955`): the detail pane's find when Detail is active
    /// and it takes it; else the key search.
    pub fn focus_search(&self, window: &mut Window, cx: &mut App) -> bool {
        if self.active_panel == SidePanel::Detail {
            if let Some((_, detail)) = &self.detail {
                if detail.focus_find(window, cx) {
                    return true;
                }
            }
        }
        let pane = self.pane.clone();
        pane.update(cx, |pane, cx| pane.focus_search(window, cx))
    }

    /// P6 AI hooks (`CA:1255-1262`): open the Command panel and forward; false when there is no console.
    pub fn insert_command(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.set_active_panel(SidePanel::Command, window, cx);
        match self.command.clone() {
            Some(pane) => pane.insert_command(command, window, cx),
            None => false,
        }
    }

    pub fn execute_command(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.set_active_panel(SidePanel::Command, window, cx);
        match self.command.clone() {
            Some(pane) => pane.execute_command(command, window, cx),
            None => false,
        }
    }

    // ------------------------------------------------------------------------------------ splitter

    fn divider_down(&mut self, position: Point<Pixels>) {
        self.grab = f32::from(position.x) - f32::from(self.divider_bounds.get().origin.x);
        self.splitter.begin_drag(position, self.second);
    }

    fn divider_moved(
        &mut self,
        position: Point<Pixels>,
        pressed: Option<MouseButton>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.splitter.is_dragging() {
            return;
        }
        if pressed != Some(MouseButton::Left) {
            self.divider_up(window, cx);
            return;
        }
        if let Some(fraction) = self.splitter.fraction_at(position, self.grab) {
            self.second = fraction;
            cx.notify();
        }
    }

    /// The fraction is not persisted (Vue's `Splitpanes` does not either).
    fn divider_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_dragging = self.splitter.is_dragging();
        self.splitter.end_drag();
        if was_dragging {
            let target = self.pane.read(cx).pane_focus_handle().clone();
            self.splitter.return_focus(&target, window, cx);
        }
        cx.notify();
    }

    fn divider_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if let Some(fraction) = self.splitter.key_fraction(&event.keystroke.key, self.second) {
            self.second = fraction;
            cx.stop_propagation();
            cx.notify();
        }
    }

    // ------------------------------------------------------------------------------------- render

    fn render_tab(&self, panel: SidePanel, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let enabled = self.panel_enabled(panel);
        let active = self.active_panel == panel;
        let selector = panel.selector();
        let fg = theme.foreground;
        let color = if active { theme.foreground } else { theme.muted_foreground };
        let trigger = div()
            .id(selector)
            .debug_selector(move || selector.to_string())
            .flex()
            .flex_none()
            .items_center()
            .gap(ds(6.))
            .h(ds(24.))
            .px(ds(8.))
            .rounded(ds(6.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .whitespace_nowrap()
            .text_color(color)
            .when(active, |this| this.bg(theme.background).shadow_sm())
            .when(!enabled, |this| this.opacity(0.5))
            .when(enabled && !active, |this| this.cursor_pointer().hover(move |style| style.text_color(fg)))
            .child(icon(panel.icon(), 14., color))
            .child(t(cx, panel.label_key()));
        trigger.when(enabled, |this| {
            this.on_click(cx.listener(move |this, _, window, cx| this.set_active_panel(panel, window, cx)))
        })
    }

    fn render_header(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let strip = h_flex()
            .id("redis-side-tabs")
            .debug_selector(|| "redis-side-tabs".into())
            .flex_none()
            .items_center()
            .gap(ds(4.))
            .h(ds(28.))
            .p(ds(2.))
            .rounded(ds(8.))
            .bg(theme.muted)
            .children(SidePanel::ALL.map(|panel| self.render_tab(panel, theme, cx)));
        let clear = (self.active_panel == SidePanel::Command).then(|| {
            button_frame("redis-clear-history", ButtonVariant::Ghost, false, theme)
                .size(ds(24.))
                .child(icon(IconName::History, 14., theme.foreground))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(command) = this.command.clone() {
                        command.clear_history(cx);
                    }
                }))
                .tooltip(|window, cx| Tooltip::new(t(cx, "redis.clearHistory")).build(window, cx))
        });
        h_flex()
            .id("redis-side-header")
            .debug_selector(|| "redis-side-header".into())
            .flex_none()
            .w_full()
            .h(ds(HEADER_HEIGHT))
            .px(ds(12.))
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(strip)
            .children(clear)
    }

    fn render_body(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let body =
            v_flex().id("redis-side-body").debug_selector(|| "redis-side-body".into()).flex_1().min_h_0().w_full();
        match self.active_panel {
            SidePanel::Command if self.command.is_some() => {
                let view = self.command.as_ref().map(|pane| pane.view());
                body.child(div().id("redis-command-body").size_full().children(view))
            }
            SidePanel::Detail | SidePanel::Command | SidePanel::PubSub | SidePanel::SlowLog => match &self.detail {
                Some((_, pane)) => body.child(div().id("redis-detail-body").size_full().child(pane.view())),
                None => body.child(
                    div()
                        .id("redis-detail-empty")
                        .debug_selector(|| "redis-detail-empty".into())
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .text_color(theme.muted_foreground)
                        .child(t(cx, "redis.selectKeyForDetail")),
                ),
            },
        }
    }
}

impl Render for RedisBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_search_once) {
            cx.defer_in(window, |this, window, cx| {
                let pane = this.pane.clone();
                pane.update(cx, |pane, cx| pane.focus_search(window, cx));
            });
        }
        let theme = DbxTheme::get(cx);
        let scale = f32::from(crate::workspace::metrics::ds_px(1., window));
        let second = self.second;
        let first_min = first_pane_min(self.container_width.get(), scale);

        let width = self.container_width.clone();
        let measure = canvas(move |bounds, _, _| width.set(f32::from(bounds.size.width)), |_, _, _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full();
        let weak = cx.weak_entity();
        let (moved, up) = (weak.clone(), weak.clone());
        let probe = self.splitter.probe(
            move |event: &MouseMoveEvent, window, cx| {
                let (position, pressed) = (event.position, event.pressed_button);
                let _ = moved.update(cx, |this, cx| this.divider_moved(position, pressed, window, cx));
            },
            move |_, window, cx| {
                let _ = up.update(cx, |this, cx| this.divider_up(window, cx));
            },
        );

        let divider_bounds = self.divider_bounds.clone();
        let primary = theme.primary;
        let divider = div()
            .id("redis-splitter")
            .debug_selector(|| "redis-splitter".into())
            .track_focus(self.splitter.focus_handle())
            .flex_none()
            .h_full()
            .w(ds(1.))
            .bg(theme.border)
            .cursor_col_resize()
            .hover(move |style| style.bg(primary))
            .when(self.splitter.is_dragging(), |this| this.bg(primary))
            .child(canvas(move |bounds, _, _| divider_bounds.set(bounds), |_, _, _, _| {}).absolute().size_full())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.divider_down(event.position);
                    // Repaint: the probe registers the window's move and up listeners while a drag runs.
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.divider_key(event, cx)));

        let left = div()
            .id("redis-key-pane-slot")
            .debug_selector(|| "redis-key-pane-slot".into())
            .flex_none()
            .h_full()
            .w(relative(1. - second))
            .min_w(px(first_min))
            .overflow_hidden()
            .child(self.pane.clone());
        let right = v_flex()
            .id("redis-right-pane")
            .debug_selector(|| "redis-right-pane".into())
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(theme.background)
            .child(self.render_header(&theme, cx))
            .child(self.render_body(&theme, cx));

        h_flex()
            .id("redis-browser")
            .debug_selector(|| "redis-browser".into())
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(measure)
            .child(probe)
            .child(left)
            .child(divider)
            .child(right)
    }
}
