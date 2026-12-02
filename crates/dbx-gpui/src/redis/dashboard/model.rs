//! The Dashboard entity (`RedisDashboard.vue` script): state, the fetch flow, the auto-refresh timer and
//! the flat item list the view draws. Rendering is `view.rs`.
//!
//! Vue behaviours kept on purpose: a restored interval does not start the timer (`watch(autoRefreshInterval)`
//! is lazy), only a change made in the select does; the auto-refresh tick and a node change fetch INFO
//! only, the refresh button fetches the cluster nodes first.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_app::redis::RedisNodeEndpoint;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AppContext as _, ClipboardItem, Context, Entity, EventEmitter, ListAlignment, ListState, SharedString,
    Subscription, Task, Window,
};
use serde_json::Value;

use super::info::{
    filter_sections, parse_info_text, select_info_text, stat_cards, InfoSection, NodeAddr, StatCards,
    AUTO_REFRESH_OPTIONS,
};
use super::state::DashboardUiState;
use crate::i18n::t;
use crate::redis::console_backend::RedisConsoleBackend;
use crate::settings::editor::EditorSettingsView;
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent};
use crate::workspace::metrics::ds_px;

/// `toast(t("redis.copied"), 1500)` (`RD:339`).
pub const COPIED_TOAST_MS: u64 = 1_500;

/// Picks and parses the node's INFO text (`reply, cluster, have_nodes, selected address`). Runs on a background
/// task; a test replaces it to observe where it runs.
pub type InfoParser = Arc<dyn Fn(&Value, bool, bool, Option<&str>) -> ParsedInfo + Send + Sync>;

/// The parsed sections and the nodes the reply derived (`None` when the reply gave none).
pub type ParsedInfo = (Vec<InfoSection>, Option<Vec<NodeAddr>>);

fn default_info_parser(value: &Value, cluster: bool, have_nodes: bool, selected: Option<&str>) -> ParsedInfo {
    let (text, derived) = select_info_text(value, cluster, have_nodes, selected);
    (parse_info_text(&text), derived)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DashboardEvent {
    /// Search, collapse, interval or node changed (`trackUiState`): the host saves the tab.
    StateChanged,
    /// Message and duration in ms (`useToast().toast`).
    Toast(SharedString, u64),
}

/// One row of the list: the whole body is a single gpui `list()`, so a Commandstats section with
/// thousands of entries scrolls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Cards,
    Search,
    Loading,
    Empty,
    Header { section: usize },
    Row { section: usize, entry: usize },
}

pub struct RedisDashboard {
    connection_id: String,
    cluster_mode: bool,
    backend: Rc<dyn RedisConsoleBackend>,
    sections: Vec<InfoSection>,
    nodes: Vec<NodeAddr>,
    selected_node: usize,
    restored_node: Option<String>,
    search: String,
    collapsed: Vec<String>,
    collapsed_initialized: bool,
    interval: u32,
    loading: bool,
    fetching: bool,
    refetch_pending: bool,
    fetch_gen: u64,
    info_parser: InfoParser,
    /// `(CSS font stack, resolved family)` of the editor font setting (`dbx-editor-font-family`).
    font: RefCell<Option<(String, SharedString)>>,
    error: Option<String>,
    started: bool,
    visible: bool,
    /// An interval elapsed while the tab was hidden.
    due: bool,
    timer: Option<Task<()>>,
    cards: StatCards,
    filtered: Vec<InfoSection>,
    items: Vec<Item>,
    list_state: ListState,
    search_input: Entity<InputState>,
    node_select: Entity<SearchableSelect>,
    interval_select: Entity<SearchableSelect>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<DashboardEvent> for RedisDashboard {}

impl RedisDashboard {
    /// Built idle: nothing connects until the tab first comes to the front ([`Self::on_activated`]), as a
    /// restored Vue tab is not mounted before it is shown.
    pub fn new(
        connection_id: String,
        cluster_mode: bool,
        restored: DashboardUiState,
        backend: Rc<dyn RedisConsoleBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx, "redis.dashboard.searchIndicators");
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        if !restored.search_query.is_empty() {
            let text = restored.search_query.clone();
            search_input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
        let node_select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                "redis-dashboard-node",
                SharedString::default(),
                SharedString::default(),
                t(cx, "common.noResults"),
                t(cx, "common.loading"),
                window,
                cx,
            );
            select.set_searchable(false);
            select.set_outline(true);
            select.set_trigger_style(Some(crate::widgets::searchable_select::TriggerStyle {
                height: 28.,
                width: 140.,
                padding_x: 10.,
                text_size: 12.,
                radius: 6.,
                mono: false,
            }));
            select
        });
        let off = t(cx, "redis.dashboard.off");
        let interval_select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                "redis-dashboard-interval",
                SharedString::default(),
                SharedString::default(),
                t(cx, "common.noResults"),
                t(cx, "common.loading"),
                window,
                cx,
            );
            select.set_searchable(false);
            select.set_outline(true);
            select.set_trigger_icon(Some(crate::icons::IconName::Clock));
            select.set_trigger_style(Some(crate::widgets::searchable_select::TriggerStyle {
                height: 28.,
                width: 80.,
                padding_x: 10.,
                text_size: 12.,
                radius: 6.,
                mono: false,
            }));
            select.set_options(AUTO_REFRESH_OPTIONS.iter().map(u32::to_string).collect(), cx);
            select.set_display_name(
                Rc::new(move |option| match option {
                    "0" => off.to_string(),
                    seconds => format!("{seconds}s"),
                }),
                cx,
            );
            select.set_value(restored.auto_refresh_interval.to_string(), cx);
            select
        });
        let subscriptions = vec![
            cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.set_search(text, cx);
                }
            }),
            cx.subscribe(&node_select, |this, _, event: &SearchableSelectEvent, cx| {
                if let SearchableSelectEvent::Selected(address) = event {
                    if let Some(index) = this.nodes.iter().position(|node| node.address() == *address) {
                        this.select_node(index, cx);
                    }
                }
            }),
            cx.subscribe(&interval_select, |this, _, event: &SearchableSelectEvent, cx| {
                if let SearchableSelectEvent::Selected(seconds) = event {
                    if let Ok(seconds) = seconds.parse() {
                        this.set_interval(seconds, cx);
                    }
                }
            }),
        ];
        let mut dashboard = RedisDashboard {
            connection_id,
            cluster_mode,
            backend,
            sections: Vec::new(),
            nodes: Vec::new(),
            selected_node: 0,
            restored_node: restored.selected_node_address,
            search: restored.search_query,
            collapsed_initialized: restored.collapsed_sections.is_some(),
            collapsed: restored.collapsed_sections.unwrap_or_default(),
            interval: restored.auto_refresh_interval,
            loading: true,
            fetching: false,
            refetch_pending: false,
            fetch_gen: 0,
            info_parser: Arc::new(default_info_parser),
            font: RefCell::new(None),
            error: None,
            started: false,
            visible: false,
            due: false,
            timer: None,
            cards: stat_cards(&[]),
            filtered: Vec::new(),
            items: Vec::new(),
            list_state: ListState::new(0, ListAlignment::Top, ds_px(600., window)),
            search_input,
            node_select,
            interval_select,
            _subscriptions: subscriptions,
        };
        dashboard.recompute();
        dashboard
    }

    // ------------------------------------------------------------------------------------ read-outs

    pub fn sections(&self) -> &[InfoSection] {
        &self.sections
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn cards(&self) -> &StatCards {
        &self.cards
    }

    pub fn filtered(&self) -> &[InfoSection] {
        &self.filtered
    }

    pub fn nodes(&self) -> &[NodeAddr] {
        &self.nodes
    }

    pub fn selected_node(&self) -> usize {
        self.selected_node
    }

    pub fn search(&self) -> &str {
        &self.search
    }

    pub fn interval(&self) -> u32 {
        self.interval
    }

    pub fn is_collapsed(&self, name: &str) -> bool {
        self.collapsed.iter().any(|collapsed| collapsed == name)
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn list_state(&self) -> &ListState {
        &self.list_state
    }

    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search_input
    }

    pub fn node_select(&self) -> &Entity<SearchableSelect> {
        &self.node_select
    }

    pub fn interval_select(&self) -> &Entity<SearchableSelect> {
        &self.interval_select
    }

    pub fn show_node_selector(&self) -> bool {
        self.cluster_mode && !self.nodes.is_empty()
    }

    pub fn is_started(&self) -> bool {
        self.started
    }

    /// Replaces the function that picks and parses the INFO text, which runs on a background task. A test seam.
    pub fn set_info_parser(&mut self, parser: InfoParser) {
        self.info_parser = parser;
    }

    /// The family of the card and value text: the editor font setting as the console resolves it, cached per CSS
    /// stack (`RD` uses `dbx-editor-font-family`).
    pub fn value_font(&self, cx: &gpui_kit::App) -> SharedString {
        let stack = cx.try_global::<EditorSettingsView>().map(EditorSettingsView::font_family).unwrap_or_default();
        if let Some((cached, family)) = &*self.font.borrow() {
            if *cached == stack {
                return family.clone();
            }
        }
        let family: SharedString = (!stack.is_empty())
            .then(|| crate::fonts::resolve_stack(&stack, cx))
            .flatten()
            .map_or_else(|| cx.theme().mono_font_family.clone(), Into::into);
        *self.font.borrow_mut() = Some((stack, family.clone()));
        family
    }

    pub fn has_timer(&self) -> bool {
        self.timer.is_some()
    }

    /// `trackUiState`'s snapshot.
    pub fn ui_state(&self) -> DashboardUiState {
        DashboardUiState {
            selected_node_address: self.nodes.get(self.selected_node).map(NodeAddr::address),
            search_query: self.search.clone(),
            collapsed_sections: Some(self.collapsed.clone()),
            auto_refresh_interval: self.interval,
        }
    }

    // ------------------------------------------------------------------------------------- lifecycle

    /// The tab came to the front: the first time it mounts (`onMounted`), later it fetches at once when an
    /// interval elapsed while it was hidden (R13).
    pub fn on_activated(&mut self, cx: &mut Context<Self>) {
        self.visible = true;
        if !self.started {
            self.started = true;
            self.load(true, cx);
            return;
        }
        if std::mem::take(&mut self.due) {
            self.fetch_info(cx);
        }
    }

    /// The tab is hidden: a tick that fires meanwhile only marks the Dashboard as due (R13).
    pub fn on_deactivated(&mut self, _cx: &mut Context<Self>) {
        self.visible = false;
    }

    /// The saved connection's mode changed (`isClusterMode` is computed from the config).
    pub fn set_cluster_mode(&mut self, cluster_mode: bool, cx: &mut Context<Self>) {
        if self.cluster_mode != cluster_mode {
            self.cluster_mode = cluster_mode;
            cx.notify();
        }
    }

    /// `handleRefresh`: the cluster nodes first when clustered, then INFO. The button is disabled while
    /// loading, so a call then does nothing.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.load(false, cx);
    }

    /// The node select (`@update:model-value="fetchInfo"`): INFO only. During a fetch the change waits for it
    /// (R13), and the answer for the node left is dropped.
    pub fn select_node(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.nodes.len() || index == self.selected_node {
            return;
        }
        self.selected_node = index;
        self.sync_node_select(cx);
        cx.emit(DashboardEvent::StateChanged);
        if self.fetching {
            self.refetch_pending = true;
            self.fetch_gen += 1;
        } else {
            self.fetch_info(cx);
        }
        cx.notify();
    }

    /// The interval select (`watch(autoRefreshInterval, startAutoRefresh)`): the timer is replaced, and
    /// stopped for Off.
    pub fn set_interval(&mut self, secs: u32, cx: &mut Context<Self>) {
        self.interval = secs;
        self.interval_select.update(cx, |select, cx| select.set_value(secs.to_string(), cx));
        self.timer = None;
        self.due = false;
        if secs > 0 {
            self.timer = Some(cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(Duration::from_secs(u64::from(secs))).await;
                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                    break;
                }
            }));
        }
        cx.emit(DashboardEvent::StateChanged);
        cx.notify();
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        if self.visible {
            self.fetch_info(cx);
        } else {
            self.due = true;
        }
    }

    pub fn set_search(&mut self, text: String, cx: &mut Context<Self>) {
        if self.search == text {
            return;
        }
        self.search = text;
        self.recompute();
        cx.emit(DashboardEvent::StateChanged);
        cx.notify();
    }

    pub fn toggle_section(&mut self, name: &str, cx: &mut Context<Self>) {
        match self.collapsed.iter().position(|collapsed| collapsed == name) {
            Some(at) => {
                self.collapsed.remove(at);
            }
            None => self.collapsed.push(name.to_string()),
        }
        self.recompute();
        cx.emit(DashboardEvent::StateChanged);
        cx.notify();
    }

    /// `copyToClipboard`: right click on a key or a value cell.
    pub fn copy_text(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        cx.emit(DashboardEvent::Toast(t(cx, "redis.copied"), COPIED_TOAST_MS));
    }

    // ----------------------------------------------------------------------------------------- fetch

    /// `onMounted` (`connect` true) and `handleRefresh`: connect, the cluster nodes when clustered, INFO.
    fn load(&mut self, connect: bool, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        let (id, cluster) = (self.connection_id.clone(), self.cluster_mode);
        cx.spawn(async move |this, cx| {
            if connect {
                if backend.ensure_connected(&id).await.is_err() {
                    eprintln!("DBX_GPUI redis-dashboard-connect-failed connection={id}");
                }
            }
            if cluster {
                let nodes = backend.cluster_master_nodes(&id).await;
                if this.update(cx, |this, cx| this.apply_nodes(nodes, cx)).is_err() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| this.fetch_info(cx));
        })
        .detach();
    }

    /// `fetchClusterNodes`: a failure leaves the list to the INFO pairs.
    fn apply_nodes(&mut self, nodes: Result<Vec<RedisNodeEndpoint>, String>, cx: &mut Context<Self>) {
        match nodes {
            Ok(nodes) => {
                self.nodes = nodes.into_iter().map(|node| NodeAddr { host: node.host, port: node.port }).collect();
                self.restore_selected_node();
                self.sync_node_select(cx);
            }
            Err(_) => eprintln!("DBX_GPUI redis-dashboard-cluster-nodes-failed connection={}", self.connection_id),
        }
        cx.notify();
    }

    /// `restoreSelectedNode`: once, by address.
    fn restore_selected_node(&mut self) {
        let Some(address) = self.restored_node.take() else { return };
        if let Some(index) = self.nodes.iter().position(|node| node.address() == address) {
            self.selected_node = index;
        }
    }

    fn sync_node_select(&mut self, cx: &mut Context<Self>) {
        let options: Vec<String> = self.nodes.iter().map(NodeAddr::address).collect();
        let value = options.get(self.selected_node).cloned().unwrap_or_default();
        self.node_select.update(cx, |select, cx| {
            select.set_options(options, cx);
            select.set_value(value, cx);
        });
    }

    /// `fetchInfo` (`RD:130-179`).
    pub fn fetch_info(&mut self, cx: &mut Context<Self>) {
        if self.fetching {
            return;
        }
        self.fetching = true;
        self.loading = true;
        self.error = None;
        self.recompute();
        self.fetch_gen += 1;
        let generation = self.fetch_gen;
        let have_nodes = !self.nodes.is_empty();
        let selected = if have_nodes {
            self.nodes.get(self.selected_node).map(NodeAddr::address)
        } else {
            self.restored_node.clone()
        };
        let cluster = self.cluster_mode;
        let parser = self.info_parser.clone();
        let call = self.backend.execute(&self.connection_id, 0, "INFO ALL", false);
        cx.spawn(async move |this, cx| {
            let result = call.await;
            // The INFO text is picked and parsed off the foreground: a Commandstats section can have
            // thousands of lines.
            let parsed = match result {
                Ok(result) => Ok(cx
                    .background_spawn(async move { parser(&result.value, cluster, have_nodes, selected.as_deref()) })
                    .await),
                Err(message) => Err(message),
            };
            let _ = this.update(cx, |this, cx| this.finish_fetch(generation, parsed, cx));
        })
        .detach();
        cx.notify();
    }

    fn finish_fetch(
        &mut self,
        generation: u64,
        parsed: Result<(Vec<InfoSection>, Option<Vec<NodeAddr>>), String>,
        cx: &mut Context<Self>,
    ) {
        let current = generation == self.fetch_gen;
        if current {
            match parsed {
                Ok((sections, derived)) => {
                    if let Some(nodes) = derived {
                        self.nodes = nodes;
                        self.restore_selected_node();
                        self.sync_node_select(cx);
                    }
                    self.sections = sections;
                    // Every section starts collapsed on the first load only.
                    if !self.collapsed_initialized {
                        self.collapsed = self.sections.iter().map(|section| section.name.clone()).collect();
                        self.collapsed_initialized = true;
                        cx.emit(DashboardEvent::StateChanged);
                    }
                }
                Err(message) => {
                    self.error = Some(message);
                    self.sections.clear();
                }
            }
        }
        self.fetching = false;
        if std::mem::take(&mut self.refetch_pending) {
            self.fetch_info(cx);
        } else {
            self.loading = false;
            self.recompute();
        }
        cx.notify();
    }

    // ------------------------------------------------------------------------------------ list items

    /// The cards, the filtered sections and the flat list, rebuilt after a change; the list keeps its
    /// scroll position when only a middle part of it changed.
    fn recompute(&mut self) {
        self.cards = stat_cards(&self.sections);
        self.filtered = filter_sections(&self.sections, &self.search);
        let items = build_items(&self.filtered, &self.collapsed, self.loading, self.sections.is_empty());
        self.apply_items(items);
    }

    fn apply_items(&mut self, items: Vec<Item>) {
        let old = std::mem::replace(&mut self.items, items);
        let new = &self.items;
        if self.list_state.item_count() != old.len() {
            self.list_state.reset(new.len());
            return;
        }
        let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let suffix = old[prefix..].iter().rev().zip(new[prefix..].iter().rev()).take_while(|(a, b)| a == b).count();
        let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
        if old_end != new_end || prefix != old_end {
            self.list_state.splice(prefix..old_end, new_end - prefix);
        }
        // The rows keep their place but their text changed (a refresh): measure them again.
        if !new.is_empty() {
            self.list_state.remeasure_items(0..new.len());
        }
    }
}

/// The list: cards, search, then the loading text, the sections (a header and, when expanded, one row per
/// entry) or the empty text (`RD:371-528`).
pub fn build_items(filtered: &[InfoSection], collapsed: &[String], loading: bool, no_sections: bool) -> Vec<Item> {
    let mut items = vec![Item::Cards, Item::Search];
    if loading && no_sections {
        items.push(Item::Loading);
    } else if !filtered.is_empty() {
        for (section, info) in filtered.iter().enumerate() {
            items.push(Item::Header { section });
            if !collapsed.contains(&info.name) {
                items.extend((0..info.entries.len()).map(|entry| Item::Row { section, entry }));
            }
        }
    } else if !loading {
        items.push(Item::Empty);
    }
    items
}
