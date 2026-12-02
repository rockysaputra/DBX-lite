//! One editor group (`components/layout/EditorGroup.vue`): its tab strip
//! (`EditorGroupTabBar.vue`, placement top) above the active tab's content.
//! With no tabs it shows the welcome screen (`App.vue` fills the `#empty`
//! slot), falling back to Vue's "No open tabs" when no welcome is attached.
//!
//! P2.7: the group reads its tabs (`GroupState`) from the workspace's [`TabStore`] entity; the
//! content entities live on the [`Workspace`] (`HashMap<TabId, TabContent>`). What a pill asks for
//! (activate, close, pin, rename) goes to the workspace as an [`EditorGroupEvent`]. The inline
//! rename input is the group's own (`editingTabId`, `TB:131`).

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::*, AnyElement, Context, Entity, EventEmitter, Subscription, WeakEntity, Window};

use super::settings_page::{SettingsCategory, SettingsPage, SettingsPageEvent};
use super::tab_bar;
use super::tab_bar::menu::TabMenuRequest;
use super::tab_bar::organization::BarState;
use super::tab_bar::overflow::Overflow;
use super::text_sm;
use super::welcome::WelcomeScreen;
use super::Workspace;
use crate::document::browser::DocumentBrowser;
use crate::i18n::t;
use crate::query::QuerySurface;
use crate::redis::browser::RedisBrowser;
use crate::redis::dashboard_shell::RedisDashboardShell;
use crate::settings::editor::TabPlacement;
use crate::structure_editor::StructureEditor;
use crate::table_data::TableDataSurface;
use crate::tabs::model::{TabId, TabMode, TabStore};
use crate::theme::DbxTheme;
use crate::widgets::context_menu::{ContextMenu, ContextMenuEvent};

/// What a tab shows. The settings page is not a tab: Vue keeps it outside `queryStore.tabs`
/// (`settingsPageTabOpen`, `App.vue:1003-1054`), so the workspace tracks it on its own.
#[derive(Clone)]
pub enum TabContent {
    Query(Entity<QuerySurface>),
    /// A table-data tab (`mode === "data"`, P2.6).
    Data(Entity<TableDataSurface>),
    /// A table structure tab (`mode === "structure"`, P3.4).
    Structure(Entity<StructureEditor>),
    /// A Redis database browser (`mode === "redis"`, P5.2). Task 9 fills the body.
    RedisBrowser(Entity<RedisBrowser>),
    /// Redis Instance Info (`mode === "redis-dashboard"`, P5.2 shell, P5.4 body).
    RedisDashboard(Entity<RedisDashboardShell>),
    /// A MongoDB collection browser (`mode === "mongo"`, P5.5). Task 6 fills the body.
    Document(Entity<DocumentBrowser>),
}

impl TabContent {
    pub fn query(&self) -> Option<&Entity<QuerySurface>> {
        match self {
            TabContent::Query(surface) => Some(surface),
            _ => None,
        }
    }

    pub fn data(&self) -> Option<&Entity<TableDataSurface>> {
        match self {
            TabContent::Data(surface) => Some(surface),
            _ => None,
        }
    }

    pub fn structure(&self) -> Option<&Entity<StructureEditor>> {
        match self {
            TabContent::Structure(editor) => Some(editor),
            _ => None,
        }
    }

    pub fn document(&self) -> Option<&Entity<DocumentBrowser>> {
        match self {
            TabContent::Document(browser) => Some(browser),
            _ => None,
        }
    }

    fn element(&self) -> AnyElement {
        match self {
            TabContent::Query(surface) => surface.clone().into_any_element(),
            TabContent::Data(surface) => surface.clone().into_any_element(),
            TabContent::Structure(editor) => editor.clone().into_any_element(),
            TabContent::RedisBrowser(browser) => browser.clone().into_any_element(),
            TabContent::RedisDashboard(shell) => shell.clone().into_any_element(),
            TabContent::Document(browser) => browser.clone().into_any_element(),
        }
    }
}

/// What the strip asks of the workspace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorGroupEvent {
    /// A press on a pill (`emit("activate-tab")`).
    Activate(TabId),
    /// The close X, a middle press (`closeTab`), through the dirty prompt.
    Close(Vec<TabId>),
    /// The unpin button (`queryStore.togglePinnedTab`).
    TogglePinned(TabId),
    /// An inline rename was committed (`queryStore.renameTab`).
    Rename { id: TabId, title: String },
    /// A press on the settings pseudo-tab.
    ActivateSettings,
    /// The settings pseudo-tab's close X, its menu, or the page's own Close.
    CloseSettings,
    /// Tab menu Close Other / Left / Right (`closeTabsByIds(ids, finalActiveTabId)`): `active` is
    /// the tab to leave in front once the close went through.
    CloseKeeping { ids: Vec<TabId>, active: Option<TabId> },
    /// Tab menu Duplicate Tab (`queryStore.duplicateTab`).
    Duplicate(TabId),
    /// Tab menu Locate in sidebar (`emit("locate-tab")`).
    Locate(TabId),
    /// A double click on a data pill (`emit("toggle-zen-mode")` after `activateTab`, `TB:1180-1192`).
    ToggleZenMode(TabId),
    /// A press anywhere in the group (`@pointerdown.capture="$emit('focus-group', groupId)"`,
    /// `EditorGroup.vue`): `queryStore.focusGroup` (P2.7 Task 5).
    Focus(String),
}

/// The tab whose title is being edited, and its input.
struct TabRename {
    id: TabId,
    input: Entity<InputState>,
    _subscription: Subscription,
}

pub struct EditorGroup {
    group_id: String,
    store: Entity<TabStore>,
    workspace: WeakEntity<Workspace>,
    welcome: Option<Entity<WelcomeScreen>>,
    /// The settings page while its tab is open (`App.vue` mounts
    /// `EditorSettingsPage` with `v-if="settingsPageTabOpen"`), created on
    /// first render.
    settings_page: Option<(Entity<SettingsPage>, Subscription)>,
    /// The category `openSettings(initialTab)` asked for before the page existed.
    pending_settings_category: Option<SettingsCategory>,
    /// The section `openSettings(initialTab, initialSection)` asked for before the page existed.
    pending_settings_section: Option<&'static str>,
    rename: Option<TabRename>,
    /// The tab context menu (`CustomContextMenu` around each pill and each overflow row).
    tab_menu: Entity<ContextMenu<TabMenuRequest>>,
    /// The overflow popover and the strip's scroll state (`useTabScroll`).
    overflow: Overflow,
    /// The organisation popover, collapsed clusters, the vertical bar's search and resize (P2.7 T4).
    bar: BarState,
    _store_observer: Subscription,
    _menu_events: Option<Subscription>,
}

impl EventEmitter<EditorGroupEvent> for EditorGroup {}

impl EditorGroup {
    pub fn new(
        group_id: &str,
        store: Entity<TabStore>,
        workspace: WeakEntity<Workspace>,
        welcome: Option<Entity<WelcomeScreen>>,
        cx: &mut Context<Self>,
    ) -> Self {
        // Every store change repaints the strip (titles, dirty markers, spinners, order).
        let observer = cx.observe(&store, |_, _, cx| cx.notify());
        let tab_menu = cx.new(|_| ContextMenu::new());
        let group_menu = cx.new(|_| ContextMenu::new());
        EditorGroup {
            group_id: group_id.to_string(),
            store,
            workspace,
            welcome,
            settings_page: None,
            pending_settings_category: None,
            pending_settings_section: None,
            rename: None,
            tab_menu,
            overflow: Overflow::default(),
            bar: BarState::new(group_menu),
            _store_observer: observer,
            _menu_events: None,
        }
    }

    /// The menu's events need a window (a rename focuses its input), so they are subscribed on the
    /// first render.
    fn ensure_menu_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self._menu_events.is_none() {
            let menu = self.tab_menu.clone();
            self._menu_events = Some(cx.subscribe_in(
                &menu,
                window,
                |group, _, event: &ContextMenuEvent<TabMenuRequest>, window, cx| {
                    if let ContextMenuEvent::Activated(request) = event {
                        group.run_tab_menu(request.clone(), window, cx);
                    }
                },
            ));
        }
    }

    pub(super) fn tab_menu_entity(&self) -> &Entity<ContextMenu<TabMenuRequest>> {
        &self.tab_menu
    }

    pub(super) fn overflow(&self) -> &Overflow {
        &self.overflow
    }

    pub(super) fn overflow_mut(&mut self) -> &mut Overflow {
        &mut self.overflow
    }

    pub(super) fn bar(&self) -> &BarState {
        &self.bar
    }

    pub(super) fn bar_mut(&mut self) -> &mut BarState {
        &mut self.bar
    }

    pub fn group_id(&self) -> &str {
        &self.group_id
    }

    pub fn store(&self) -> &Entity<TabStore> {
        &self.store
    }

    pub fn workspace(&self) -> &WeakEntity<Workspace> {
        &self.workspace
    }

    /// This group's tab ids, in strip order.
    pub fn tab_ids(&self, cx: &gpui_kit::App) -> Vec<TabId> {
        let store = self.store.read(cx);
        store
            .groups()
            .iter()
            .find(|group| group.id == self.group_id)
            .map(|group| group.tab_ids.clone())
            .unwrap_or_default()
    }

    /// The group's active tab id (`group.activeTabId`).
    pub fn active_tab_id(&self, cx: &gpui_kit::App) -> Option<TabId> {
        let store = self.store.read(cx);
        store.groups().iter().find(|group| group.id == self.group_id).and_then(|group| group.active_tab_id.clone())
    }

    pub fn settings_page(&self) -> Option<&Entity<SettingsPage>> {
        self.settings_page.as_ref().map(|(page, _)| page)
    }

    /// `openSettings(initialTab, initialSection)` (`App.vue:1003`): the open page switches to
    /// `category`, a page not created yet starts on it; a `section` is scrolled into view once drawn
    /// (`EditorSettingsDialog.vue:3646-3652`).
    pub(super) fn select_settings_section(
        &mut self,
        category: SettingsCategory,
        section: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        match &self.settings_page {
            Some((page, _)) => page.update(cx, |page, cx| {
                page.select_category(category, cx);
                if let Some(section) = section {
                    page.reveal_section(section, cx);
                }
            }),
            None => {
                self.pending_settings_category = Some(category);
                self.pending_settings_section = section;
            }
        }
    }

    /// The settings tab closed: the page unmounts (`v-if`).
    pub(super) fn drop_settings_page(&mut self, cx: &mut Context<Self>) {
        if self.settings_page.take().is_some() {
            cx.notify();
        }
    }

    /// Whether the group has tabs, and the settings pill its bar shows: special pages append to
    /// the focused group's strip only (`showSpecialPageTabs`, `TB:138`); `Some(active)`.
    fn bar_flags(&self, cx: &gpui_kit::App) -> (bool, Option<bool>) {
        let (has_tabs, focused) = {
            let store = self.store.read(cx);
            let state = store.groups().iter().find(|group| group.id == self.group_id);
            (state.is_some_and(|group| !group.tab_ids.is_empty()), store.focused_group_id() == self.group_id)
        };
        let (settings_open, settings_active) =
            self.workspace.upgrade().map_or((false, false), |workspace| workspace.read(cx).settings_flags());
        (has_tabs, (settings_open && focused).then_some(settings_active))
    }

    /// The group's bar drawn by the editor workspace outside the pane: in the one column of the
    /// left / right placement (`SqlEditorWorkspace.vue:253`, `data-workspace-tab-navigation`) and in
    /// the settings page's navigation (`AppTabBar.vue` `data-special-page-navigation`). Both are
    /// Vue portals of the same bar, so its state (collapsed groups, search, scroll) stays here.
    pub(super) fn render_hoisted_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.ensure_menu_events(window, cx);
        self.track_overflow(window, cx);
        let (has_tabs, special) = self.bar_flags(cx);
        (has_tabs || special.is_some()).then(|| tab_bar::render(self, special, window, cx))
    }

    /// The settings page, created on first use (`v-if="settingsPageTabOpen"`).
    pub(super) fn settings_page_entity(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<SettingsPage> {
        if let Some((page, _)) = &self.settings_page {
            return page.clone();
        }
        let page = cx.new(|cx| SettingsPage::new(window, cx));
        if let Some(category) = self.pending_settings_category.take() {
            page.update(cx, |page, cx| page.select_category(category, cx));
        }
        if let Some(section) = self.pending_settings_section.take() {
            page.update(cx, |page, cx| page.reveal_section(section, cx));
        }
        let subscription = cx.subscribe(&page, |_, _, event: &SettingsPageEvent, cx| match event {
            SettingsPageEvent::Close => cx.emit(EditorGroupEvent::CloseSettings),
        });
        self.settings_page = Some((page.clone(), subscription));
        page
    }

    /// The rename input, while a tab is being renamed.
    pub fn rename_input(&self) -> Option<&Entity<InputState>> {
        self.rename.as_ref().map(|rename| &rename.input)
    }

    pub(super) fn renaming(&self) -> Option<(TabId, Entity<InputState>)> {
        self.rename.as_ref().map(|rename| (rename.id.clone(), rename.input.clone()))
    }

    /// `startRenameTab` (`TB:996-1013`): query tabs only (`canRenameTab`). The input holds the
    /// title, focused, with the name before the last `.` selected (all of it without one).
    pub fn start_rename(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(title) =
            self.store.read(cx).tab(id).filter(|tab| tab.mode == TabMode::Query).map(|tab| tab.title.clone())
        else {
            return false;
        };
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(&input, window, |group, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => group.commit_rename(window, cx),
            _ => {}
        });
        // `lastIndexOf(".")`, a dot at index 0 selects everything.
        let end = title.rfind('.').filter(|dot| *dot > 0).unwrap_or(title.len());
        input.update(cx, |input, cx| {
            input.set_value(title, window, cx);
            input.focus(window, cx);
            input.set_selected_range(0..end, cx);
        });
        // `nextTick`: select again once the input is drawn (a first focus may move the caret).
        let weak = input.downgrade();
        cx.spawn_in(window, async move |_, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(16)).await;
            let _ = weak.update(cx, |input, cx| input.set_selected_range(0..end, cx));
        })
        .detach();
        self.rename = Some(TabRename { id: id.to_string(), input, _subscription: subscription });
        cx.notify();
        true
    }

    /// `commitRenameTab` (`TB:1015-1024`): Enter or blur; a blank title changes nothing.
    pub fn commit_rename(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        // Enter hides the input, which then blurs: only the first call acts.
        let Some(rename) = self.rename.take() else { return };
        let title = rename.input.read(cx).value().to_string();
        if !crate::query::rules::js_trim(&title).is_empty() {
            cx.emit(EditorGroupEvent::Rename { id: rename.id, title });
        }
        cx.notify();
    }

    /// `cancelRenameTab`: Escape.
    pub fn cancel_rename(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.rename.take().is_some() {
            cx.notify();
        }
    }

    /// The tab being renamed was closed.
    pub(super) fn forget_rename(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.rename.as_ref().is_some_and(|rename| rename.id == id) {
            self.rename = None;
            cx.notify();
        }
    }
}

impl Render for EditorGroup {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_menu_events(window, cx);
        self.track_overflow(window, cx);
        let theme = DbxTheme::get(cx);
        let (has_tabs, active_id, focused) = {
            let store = self.store.read(cx);
            let state = store.groups().iter().find(|group| group.id == self.group_id);
            (
                state.is_some_and(|group| !group.tab_ids.is_empty()),
                state.and_then(|group| group.active_tab_id.clone()),
                store.focused_group_id() == self.group_id,
            )
        };
        let workspace = self.workspace.upgrade();
        // Special pages append to the focused group's strip only (`showSpecialPageTabs`, `TB:138`).
        let (settings_open, settings_active) =
            workspace.as_ref().map_or((false, false), |workspace| workspace.read(cx).settings_flags());
        let settings = (settings_open && focused).then_some(settings_active);
        let tab_content = active_id
            .as_deref()
            .and_then(|id| workspace.as_ref().and_then(|workspace| workspace.read(cx).content(id).cloned()));
        let content = if settings == Some(true) {
            div().size_full().child(self.settings_page_entity(window, cx)).into_any_element()
        } else {
            match tab_content {
                Some(content) => div().size_full().child(content.element()).into_any_element(),
                None if has_tabs => div().size_full().into_any_element(),
                None => match &self.welcome {
                    Some(welcome) => welcome.clone().into_any_element(),
                    None => text_sm(div().size_full().flex().items_center().justify_center())
                        .text_color(theme.muted_foreground)
                        .child(t(cx, "tabs.emptyGroup"))
                        .into_any_element(),
                },
            }
        };
        // Placement (`EditorGroup.vue` `groupLayoutClass`): top above the content, bottom below it
        // (`flex-col-reverse`). Left and right bars are teleported out of the pane into one
        // full-height column beside the editor/result split (`SqlEditorWorkspace.vue:117-124`,
        // `:253`): the editor workspace draws them ([`Self::render_hoisted_bar`]).
        let placement = tab_bar::placement(cx);
        let hoisted = matches!(placement, TabPlacement::Left | TabPlacement::Right);
        let bar = (!hoisted && (has_tabs || settings.is_some())).then(|| tab_bar::render(self, settings, window, cx));
        let content = div().relative().flex_1().min_h_0().min_w_0().child(content);
        let dragging = self.bar().is_dragging();
        let root = match placement {
            TabPlacement::Left | TabPlacement::Right => h_flex().size_full().min_w_0().overflow_hidden().child(content),
            TabPlacement::Top => v_flex().size_full().min_w_0().overflow_hidden().children(bar).child(content),
            TabPlacement::Bottom => v_flex().size_full().min_w_0().overflow_hidden().child(content).children(bar),
        };
        // `data-group-id`: the pane is a drop target of the tab drag (bar and content alike), and a press
        // anywhere in it focuses the group (`@pointerdown.capture`, P2.7 Task 5).
        let group_id = self.group_id.clone();
        let root = root
            .relative()
            .child(tab_bar::drag::group_probe(self.group_id.clone(), cx.entity_id()))
            .capture_any_mouse_down(cx.listener(move |_, _, _, cx| cx.emit(EditorGroupEvent::Focus(group_id.clone()))));
        // The vertical bar's resize drag follows the pointer over the whole group and ends on release.
        root.id("editor-group")
            .when(dragging, |root| {
                root.on_mouse_move(cx.listener(|group, event: &gpui_kit::MouseMoveEvent, _, cx| {
                    if event.pressed_button == Some(gpui_kit::MouseButton::Left) {
                        group.drag_bar(f32::from(event.position.x) / crate::workspace::metrics::rem_scale(cx), cx);
                    } else {
                        group.end_bar_drag(cx);
                    }
                }))
            })
            .on_mouse_up(gpui_kit::MouseButton::Left, cx.listener(|group, _, _, cx| group.end_bar_drag(cx)))
            .on_mouse_up_out(gpui_kit::MouseButton::Left, cx.listener(|group, _, _, cx| group.end_bar_drag(cx)))
    }
}
