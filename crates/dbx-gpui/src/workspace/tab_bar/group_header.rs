//! Semantic tab groups in the strip (`EditorGroupTabBar.vue:460-758`, `:1508-1530`, `:1733-1789`):
//! the group header pill, its context menu, collapse state, the edit dialog and the strip model
//! that sorts, groups and filters a pane's tabs into sections.
//!
//! - Header (`.tab-group-header`): a marker, the pin (pinned section), a chevron, the database icon,
//!   the label and, while collapsed, a count badge. A click toggles the collapse. Horizontal: 11 px /
//!   650, text in the group colour, a `0.15rem 0.05rem` margin, content `h-7` (classic: full height)
//!   on the group's 12 % wash (hover / active 18 %, active adds a 35 % inset ring), a 2 px rule
//!   (`::after`, 82 %) along the bar edge. Vertical: 12 px / 650, `h-8`, `w-[calc(100%-1rem)]`.
//! - Menu (`getTabGroupMenuItems`, `TB:775-810`): Edit Tab Group, Reset Tab Group (only when the group is
//!   customised), Collapse All, Expand All, Close Tab Group (destructive).
//! - Edit dialog (`TB:1733-1789`): a name (80 characters) and the colour (auto, the palette, a custom
//!   `#rrggbb`); Reset appears when the group is customised. Customisations are global profile data
//!   (`tabGroupCustomizations`): every pane shows them. Close Tab Group stays pane-local.

use crate::workspace::metrics::{ds, ds_px, ds_px_cx};
use std::collections::HashMap;
use std::f32::consts::FRAC_PI_2;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, WindowExt as _};
use gpui_kit::{
    div, prelude::*, px, radians, rgb, svg, AnyElement, App, BoxShadow, Context, Entity, EventEmitter, FontWeight,
    Hsla, MouseButton, MouseDownEvent, Pixels, Point, Rgba, Subscription, Transformation, Window,
};
use serde_json::{Map, Value};

use super::super::editor_group::{EditorGroup, EditorGroupEvent};
use super::organization::{persist_tab_preferences, TabSettings};
use super::pill::PillModel;
use crate::connection_dialog::widgets::{text_button, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::sidebar::view::parse_connection_color;
use crate::tabs::model::{TabId, TabRecord};
use crate::tabs::organize::{
    build_strip_entries, customization_key, default_group_colour, group_colour, group_labels, sort_displayed_tabs,
    strip_sections, tab_group_id, tab_group_key, Section, StripEntry, TabGroupCustomization, GROUP_NAME_MAX,
    TAB_GROUP_PALETTE,
};
use crate::tabs::presentation::TabCtx;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::context_menu::{ContextMenuEvent, MenuItem};

/// What a group menu row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupMenuAction {
    Edit,
    Reset,
    CollapseAll,
    ExpandAll,
    Close,
}

/// What a row carries: the header's first tab and the action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupMenuRequest {
    pub tab: TabId,
    pub action: GroupMenuAction,
}

/// One row of the group menu; the separator has no action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupMenuEntry {
    pub label_key: &'static str,
    pub icon: Option<IconName>,
    pub action: Option<GroupMenuAction>,
    pub destructive: bool,
}

impl GroupMenuEntry {
    fn separator() -> Self {
        GroupMenuEntry { label_key: "", icon: None, action: None, destructive: false }
    }

    fn item(label_key: &'static str, icon: IconName, action: GroupMenuAction) -> Self {
        GroupMenuEntry { label_key, icon: Some(icon), action: Some(action), destructive: false }
    }
}

/// `getTabGroupMenuItems` (`TB:775-810`). Reset shows only for a customised group; the collapse rows
/// only while a group mode is on (`grouping`; a header exists only then).
pub fn group_menu_entries(customised: bool, grouping: bool) -> Vec<GroupMenuEntry> {
    let mut entries = vec![GroupMenuEntry::item("contextMenu.editTabGroup", IconName::Pencil, GroupMenuAction::Edit)];
    if customised {
        entries.push(GroupMenuEntry::item("contextMenu.resetTabGroup", IconName::RotateCcw, GroupMenuAction::Reset));
    }
    entries.push(GroupMenuEntry::separator());
    if grouping {
        entries.push(GroupMenuEntry::item(
            "contextMenu.collapseAll",
            IconName::ChevronsDownUp,
            GroupMenuAction::CollapseAll,
        ));
        entries.push(GroupMenuEntry::item(
            "contextMenu.expandAll",
            IconName::ChevronsUpDown,
            GroupMenuAction::ExpandAll,
        ));
    }
    entries.push(GroupMenuEntry::separator());
    entries.push(GroupMenuEntry {
        destructive: true,
        ..GroupMenuEntry::item("contextMenu.closeTabGroup", IconName::X, GroupMenuAction::Close)
    });
    entries
}

/// How the bar lays its pieces out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BarKind {
    pub vertical: bool,
    /// The vertical bar is collapsed to the icon rail.
    pub rail: bool,
    pub wrap: bool,
    pub classic: bool,
    pub bottom: bool,
}

/// A header, ready to draw.
#[derive(Clone, Debug)]
pub struct HeaderModel {
    /// The cluster's first tab: the menu and the dialog act on its key.
    pub tab: TabId,
    pub key: String,
    /// `tabGroupId`.
    pub id: String,
    pub label: String,
    pub colour: Rgba,
    pub pinned: bool,
    pub collapsed: bool,
    /// `isTabGroupActive`.
    pub active: bool,
    pub count: usize,
    pub icon_type: String,
}

/// A pill's place in its group.
#[derive(Clone, Debug)]
pub struct GroupMeta {
    pub id: String,
    pub colour: Rgba,
    pub first: bool,
    pub last: bool,
    /// Hidden by a collapsed group (kept in the model so tests can count it).
    pub hidden: bool,
}

#[derive(Clone, Debug)]
pub struct TabItem {
    pub model: PillModel,
    pub group: Option<GroupMeta>,
}

#[derive(Clone, Debug)]
pub enum StripItem {
    Header(HeaderModel),
    Tab(TabItem),
}

#[derive(Clone, Debug)]
pub struct SectionModel {
    pub section: Section,
    pub items: Vec<StripItem>,
}

/// The strip as drawn: the sections in order, plus what the menu needs.
#[derive(Clone, Debug, Default)]
pub struct StripModel {
    pub sections: Vec<SectionModel>,
    /// `hasHorizontalFixedRows`.
    pub fixed_rows: bool,
    /// The group of the tab that just became active, if it was collapsed: expand it
    /// (`expandTabGroupForTab`).
    pub expand: Option<String>,
}

impl StripModel {
    pub fn tab_items(&self) -> impl Iterator<Item = &TabItem> {
        self.sections.iter().flat_map(|section| section.items.iter()).filter_map(|item| match item {
            StripItem::Tab(tab) => Some(tab),
            StripItem::Header(_) => None,
        })
    }

    pub fn headers(&self) -> impl Iterator<Item = &HeaderModel> {
        self.sections.iter().flat_map(|section| section.items.iter()).filter_map(|item| match item {
            StripItem::Header(header) => Some(header),
            StripItem::Tab(_) => None,
        })
    }
}

fn rgba_of(colour: &str) -> Rgba {
    let [r, g, b] = parse_connection_color(colour)
        .or_else(|| parse_connection_color(TAB_GROUP_PALETTE[0]))
        .unwrap_or([37, 99, 235]);
    rgb((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
}

/// `tabMatchesSearch`: the display title or the raw title contains the query, case-insensitively.
fn matches_search(model: &PillModel, raw_title: &str, query: &str) -> bool {
    model.title.to_lowercase().contains(query) || raw_title.to_lowercase().contains(query)
}

impl EditorGroup {
    /// The saved connection of a tab (`getConfig`), or the surface's own for an unsaved one.
    fn connection_of(&self, tab: &TabRecord, cx: &App) -> Option<ConnectionConfig> {
        let workspace = self.workspace().upgrade()?;
        let workspace = workspace.read(cx);
        workspace.saved_connection(&tab.connection_id).cloned().or_else(|| {
            workspace
                .content(&tab.id)
                .and_then(|content| content.query().and_then(|surface| surface.read(cx).connection(cx)))
        })
    }

    /// Sorts, groups and filters this pane's tabs into the strip's sections (`sortDisplayedTabs`,
    /// `buildStripEntries`, `stripSections`). `models` are the pills in group order; `search` is the
    /// vertical toolbar's query; `expand_for` is the tab that just became active.
    pub(super) fn build_strip(
        &self,
        models: &[PillModel],
        settings: &TabSettings,
        has_special: bool,
        search: &str,
        expand_for: Option<&TabId>,
        cx: &App,
    ) -> StripModel {
        let store = self.store().read(cx);
        let mode = settings.group;
        let grouping = mode.is_on();
        let by_id: HashMap<&TabId, &PillModel> = models.iter().map(|model| (&model.id, model)).collect();
        let titles: HashMap<TabId, String> =
            models.iter().map(|model| (model.id.clone(), model.title.clone())).collect();
        let tabs: Vec<&TabRecord> = models.iter().filter_map(|model| store.tab(&model.id)).collect();
        let connections: HashMap<TabId, Option<ConnectionConfig>> = if grouping {
            tabs.iter().map(|tab| (tab.id.clone(), self.connection_of(tab, cx))).collect()
        } else {
            HashMap::new()
        };
        let connection = |id: &TabId| connections.get(id).and_then(Option::as_ref);
        let key_of = |id: &TabId| store.tab(id).and_then(|tab| tab_group_key(mode, tab, connection(id)));

        let has_pinned = tabs.iter().any(|tab| tab.pinned);
        let has_regular = tabs.iter().any(|tab| !tab.pinned);
        let sections = strip_sections(settings.placement, has_pinned, has_regular || has_special);
        let fixed_rows = crate::tabs::organize::has_horizontal_fixed_rows(
            settings.placement,
            has_pinned,
            has_regular || has_special,
        );

        // Labels and ids come from the whole pane (the identity displays read every tab).
        let label_keys: Vec<(String, TabCtx)> = tabs
            .iter()
            .filter_map(|tab| {
                key_of(&tab.id).map(|key| (key, TabCtx { tab, connection: connection(&tab.id), group_path: None }))
            })
            .collect();
        let labels = group_labels(mode, &label_keys, &settings.customizations);
        let active_group = models.iter().find(|model| model.active).and_then(|model| {
            let tab = store.tab(&model.id)?;
            Some(tab_group_id(tab.pinned, mode, &key_of(&model.id)?))
        });
        let expand = expand_for.and_then(|id| {
            let tab = store.tab(id).filter(|_| grouping)?;
            Some(tab_group_id(tab.pinned, mode, &key_of(id)?))
        });

        let query = crate::query::rules::js_trim(search).to_lowercase();
        let searching = !query.is_empty();
        let collapsed = &self.bar().collapsed;
        let is_collapsed = |id: &str| grouping && collapsed.contains(id) && expand.as_deref() != Some(id);

        let mut out = Vec::new();
        for section in sections {
            let pinned = section == Section::Fixed;
            let ids: Vec<TabId> = tabs.iter().filter(|tab| tab.pinned == pinned).map(|tab| tab.id.clone()).collect();
            let sorted = sort_displayed_tabs(&ids, &titles, store, settings.sort, mode, &key_of);
            let shown: Vec<TabId> = sorted
                .into_iter()
                .filter(|id| {
                    !searching
                        || by_id
                            .get(id)
                            .zip(store.tab(id))
                            .is_some_and(|(model, tab)| matches_search(model, &tab.title, &query))
                })
                .collect();
            let keys: Vec<String> =
                if grouping { shown.iter().map(|id| key_of(id).unwrap_or_default()).collect() } else { Vec::new() };
            let mut items = Vec::new();
            for entry in build_strip_entries(&shown, &keys, pinned) {
                match entry {
                    StripEntry::Header { tab, key, pinned, count } => {
                        let Some(record) = store.tab(&tab) else { continue };
                        let id = tab_group_id(pinned, mode, &key);
                        let custom = settings.customizations.get(&customization_key(mode, &key));
                        let colour = group_colour(mode, &key, connection(&tab), custom);
                        items.push(StripItem::Header(HeaderModel {
                            id: id.clone(),
                            label: labels.get(&key).cloned().unwrap_or_default(),
                            colour: rgba_of(&colour),
                            pinned,
                            collapsed: is_collapsed(&id),
                            active: active_group.as_deref() == Some(id.as_str()),
                            count,
                            icon_type: by_id.get(&record.id).map(|model| model.icon_type.clone()).unwrap_or_default(),
                            key,
                            tab,
                        }));
                    }
                    StripEntry::Tab { tab, group_first, group_last, grouping: in_group } => {
                        let Some(model) = by_id.get(&tab) else { continue };
                        let group = in_group.then(|| {
                            let record = store.tab(&tab);
                            let key = record.and_then(|_| key_of(&tab)).unwrap_or_default();
                            let id = tab_group_id(pinned, mode, &key);
                            let custom = settings.customizations.get(&customization_key(mode, &key));
                            GroupMeta {
                                colour: rgba_of(&group_colour(mode, &key, connection(&tab), custom)),
                                first: group_first,
                                last: group_last,
                                hidden: !searching && is_collapsed(&id),
                                id,
                            }
                        });
                        items.push(StripItem::Tab(TabItem { model: (*model).clone(), group }));
                    }
                }
            }
            out.push(SectionModel { section, items });
        }
        StripModel { sections: out, fixed_rows, expand }
    }

    /// This pane's tabs in display order, pinned then regular (`sortedPinnedTabs`,
    /// `sortedRegularTabs`, `TB:457-458`): sorted and grouped as the strip draws them, but never
    /// filtered by the search box. Close Left / Right and their disabled states walk it
    /// (`tabsToLeftInDisplayOrder` / `tabsToRightInDisplayOrder`, `TB:1043-1061`).
    pub(in crate::workspace) fn display_order(&self, cx: &App) -> Vec<TabId> {
        let models = super::pill_models(self, false, cx);
        let settings = TabSettings::read(cx);
        let strip = self.build_strip(&models, &settings, false, "", None, cx);
        strip
            .sections
            .iter()
            .flat_map(|section| section.items.iter())
            .filter_map(|item| match item {
                StripItem::Tab(tab) => Some(tab.model.id.clone()),
                StripItem::Header(_) => None,
            })
            .collect()
    }

    /// `closeTabGroup` / `tabsInSemanticGroup` (`TB:742-758`): the pane's tabs with the same key in
    /// the same pinned section go through the dirty prompt; the active tab stays unless it closes
    /// (then the first tab left).
    pub(in crate::workspace) fn close_semantic_group(&mut self, tab_id: &str, cx: &mut Context<Self>) {
        let settings = TabSettings::read(cx);
        if !settings.group.is_on() {
            return;
        }
        let (ids, active) = {
            let store = self.store().read(cx);
            let Some(tab) = store.tab(tab_id) else { return };
            let mode = settings.group;
            let key = tab_group_key(mode, tab, self.connection_of(tab, cx).as_ref());
            let order = self.tab_ids(cx);
            let ids: Vec<TabId> = order
                .iter()
                .filter_map(|id| store.tab(id))
                .filter(|item| {
                    item.pinned == tab.pinned && tab_group_key(mode, item, self.connection_of(item, cx).as_ref()) == key
                })
                .map(|item| item.id.clone())
                .collect();
            let active = match store.active_tab_id() {
                Some(active) if !ids.iter().any(|id| id == active) => Some(active.to_string()),
                _ => store.tabs().iter().find(|item| !ids.contains(&item.id)).map(|item| item.id.clone()),
            };
            (ids, active)
        };
        if !ids.is_empty() {
            cx.emit(EditorGroupEvent::CloseKeeping { ids, active });
        }
    }

    /// The group menu's events need a window (the dialog), so they are wired on the first render.
    pub(super) fn ensure_bar_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bar().group_menu_events.is_none() {
            let menu = self.bar().group_menu.clone();
            let subscription =
                cx.subscribe_in(&menu, window, |group, _, event: &ContextMenuEvent<GroupMenuRequest>, window, cx| {
                    if let ContextMenuEvent::Activated(request) = event {
                        group.run_group_menu(request.clone(), window, cx);
                    }
                });
            self.bar_mut().group_menu_events = Some(subscription);
        }
    }

    /// `onContextMenu` on a header.
    fn open_group_menu(&mut self, tab_id: &str, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let settings = TabSettings::read(cx);
        let customised = self.customization_of(tab_id, &settings, cx).is_some_and(|custom| custom.is_set());
        let items: Vec<MenuItem<GroupMenuRequest>> = group_menu_entries(customised, settings.group.is_on())
            .into_iter()
            .map(|entry| {
                let Some(action) = entry.action else { return MenuItem::separator() };
                let mut item = MenuItem::new(t(cx, entry.label_key));
                item.icon = entry.icon;
                item.destructive = entry.destructive;
                item.action = Some(GroupMenuRequest { tab: tab_id.to_string(), action });
                item
            })
            .collect();
        let menu = self.bar().group_menu.clone();
        menu.update(cx, |menu, cx| menu.open(position, items, window, cx));
    }

    fn customization_of(&self, tab_id: &str, settings: &TabSettings, cx: &App) -> Option<TabGroupCustomization> {
        let store = self.store().read(cx);
        let tab = store.tab(tab_id)?;
        let key = tab_group_key(settings.group, tab, self.connection_of(tab, cx).as_ref())?;
        settings.customizations.get(&customization_key(settings.group, &key)).cloned()
    }

    fn run_group_menu(&mut self, request: GroupMenuRequest, window: &mut Window, cx: &mut Context<Self>) {
        let GroupMenuRequest { tab, action } = request;
        match action {
            GroupMenuAction::Edit => self.open_group_editor(&tab, window, cx),
            GroupMenuAction::Reset => {
                let settings = TabSettings::read(cx);
                if let Some(key) = self.customization_key_of(&tab, &settings, cx) {
                    persist_customization(&key, "", "", |_, _| {}, cx);
                }
            }
            GroupMenuAction::CollapseAll => {
                let ids = self.pane_group_ids(cx);
                self.bar_mut().collapsed.extend(ids);
                cx.notify();
            }
            GroupMenuAction::ExpandAll => {
                self.bar_mut().collapsed.clear();
                cx.notify();
            }
            GroupMenuAction::Close => self.close_semantic_group(&tab, cx),
        }
    }

    fn customization_key_of(&self, tab_id: &str, settings: &TabSettings, cx: &App) -> Option<String> {
        let store = self.store().read(cx);
        let tab = store.tab(tab_id)?;
        let key = tab_group_key(settings.group, tab, self.connection_of(tab, cx).as_ref())?;
        Some(customization_key(settings.group, &key))
    }

    /// `tabGroupIdsInPane`.
    fn pane_group_ids(&self, cx: &App) -> Vec<String> {
        let settings = TabSettings::read(cx);
        if !settings.group.is_on() {
            return Vec::new();
        }
        let store = self.store().read(cx);
        let mut ids: Vec<String> = Vec::new();
        for id in self.tab_ids(cx) {
            let Some(tab) = store.tab(&id) else { continue };
            if let Some(key) = tab_group_key(settings.group, tab, self.connection_of(tab, cx).as_ref()) {
                let group_id = tab_group_id(tab.pinned, settings.group, &key);
                if !ids.contains(&group_id) {
                    ids.push(group_id);
                }
            }
        }
        ids
    }

    /// A press on a header (`toggleTabGroup`).
    fn toggle_group(&mut self, id: &str, cx: &mut Context<Self>) {
        let collapsed = &mut self.bar_mut().collapsed;
        if !collapsed.remove(id) {
            collapsed.insert(id.to_string());
        }
        cx.notify();
    }

    /// `openTabGroupEditor`.
    fn open_group_editor(&mut self, tab_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let settings = TabSettings::read(cx);
        let (key, default, fallback, custom) = {
            let store = self.store().read(cx);
            let Some(tab) = store.tab(tab_id) else { return };
            let connection = self.connection_of(tab, cx);
            let Some(group_key) = tab_group_key(settings.group, tab, connection.as_ref()) else { return };
            // The dialog's default label is the pane-wide de-duplicated one, with no customisation.
            let labels = {
                let pane_tabs: Vec<&TabRecord> = self.tab_ids(cx).iter().filter_map(|id| store.tab(id)).collect();
                let connections: Vec<Option<ConnectionConfig>> =
                    pane_tabs.iter().map(|tab| self.connection_of(tab, cx)).collect();
                let keys: Vec<(String, TabCtx)> = pane_tabs
                    .iter()
                    .zip(&connections)
                    .filter_map(|(tab, connection)| {
                        tab_group_key(settings.group, tab, connection.as_ref())
                            .map(|key| (key, TabCtx { tab, connection: connection.as_ref(), group_path: None }))
                    })
                    .collect();
                group_labels(settings.group, &keys, &HashMap::new())
            };
            let default = labels.get(&group_key).cloned().unwrap_or_default();
            let fallback = default_group_colour(settings.group, &group_key, connection.as_ref());
            let custom = settings.customizations.get(&customization_key(settings.group, &group_key)).cloned();
            (customization_key(settings.group, &group_key), default, fallback, custom)
        };
        let editor = cx.new(|cx| GroupEditor::new(key, default, fallback, custom, window, cx));
        window.open_dialog(cx, move |dialog, window, _| {
            dialog
                .w(ds_px(400., window))
                .centered()
                .p_0()
                .close_button(false)
                .entrance(DialogEntrance::None)
                .child(editor.clone())
        });
    }
}

/// `persistTabGroupCustomization` (`TB:708-721`): a name or a colour sets the entry, neither removes
/// it. `done` gets whether the save went through.
pub fn persist_customization(
    key: &str,
    name: &str,
    colour: &str,
    done: impl FnOnce(bool, &mut App) + 'static,
    cx: &mut App,
) {
    let mut customizations: Map<String, Value> = cx
        .try_global::<crate::settings::editor::EditorSettingsView>()
        .map(|view| view.tab_group_customizations())
        .unwrap_or_default();
    let name = crate::query::rules::js_trim(name);
    if !name.is_empty() || !colour.is_empty() {
        let mut entry = Map::new();
        if !name.is_empty() {
            entry.insert("name".into(), Value::String(name.chars().take(GROUP_NAME_MAX).collect()));
        }
        if !colour.is_empty() {
            entry.insert("color".into(), Value::String(colour.to_string()));
        }
        customizations.insert(key.to_string(), Value::Object(entry));
    } else {
        customizations.remove(key);
    }
    persist_tab_preferences(vec![("tabGroupCustomizations", Value::Object(customizations))], done, cx);
}

// ---------------------------------------------------------------------------------------------
// Header drawing
// ---------------------------------------------------------------------------------------------

/// `.tab-group-count`.
fn count_badge(m: &HeaderModel, rail: bool) -> AnyElement {
    let size = if rail { 18.4 } else { 16. };
    div()
        .debug_selector(|| "tab-group-count".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .min_w(ds(size))
        .h(ds(size))
        .px(ds(if rail { 3.2 } else { 4. }))
        .rounded_full()
        .bg(with_opacity(m.colour, 0.18))
        .text_size(ds(10.))
        .line_height(ds(10.))
        .when(rail, |badge| badge.ml_auto())
        .child(m.count.to_string())
        .into_any_element()
}

/// Draws one header.
pub(crate) fn render_header(
    m: &HeaderModel,
    kind: BarKind,
    theme: &DbxTheme,
    cx: &mut Context<EditorGroup>,
) -> AnyElement {
    let colour = m.colour;
    let (soft, strong) = (with_opacity(colour, 0.12), with_opacity(colour, 0.18));
    let text = if kind.vertical {
        if m.active {
            colour
        } else {
            theme.foreground
        }
    } else {
        colour
    };
    let selector = format!("tab-group-header-{}", m.tab);
    let (group_id, tab_id, menu_tab) = (m.id.clone(), m.tab.clone(), m.tab.clone());
    let badge_only = kind.rail && m.collapsed;

    let marker = div().w(ds(3.52)).h(ds(16.)).flex_shrink_0().rounded_full().bg(colour);
    let pin = (m.pinned && !kind.rail)
        .then(|| svg().path(IconName::Pin.path()).size(ds(11.2)).flex_shrink_0().text_color(text).opacity(0.7));
    let chevron = svg()
        .path(IconName::ChevronDown.path())
        .size(ds(14.))
        .flex_shrink_0()
        .text_color(text)
        .when(m.collapsed, |chevron| chevron.with_transformation(Transformation::rotate(radians(-FRAC_PI_2))));
    let icon = (!badge_only).then(|| crate::database_icon::database_icon(&m.icon_type, ds(14.), cx));
    let label = (!kind.rail)
        .then(|| div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(m.label.clone()));
    let count = m.collapsed.then(|| count_badge(m, kind.rail));

    let content_height = if kind.vertical { 32. } else { 28. };
    let content = h_flex()
        .debug_selector({
            let selector = format!("{selector}-content");
            move || selector.clone()
        })
        .min_w_0()
        .items_center()
        .gap(ds(4.))
        .bg(soft)
        .when(m.active, |content| content.bg(strong))
        .hover(move |style| style.bg(strong))
        .when(!kind.vertical, |content| {
            content
                .pl(ds(6.4))
                .pr(ds(8.))
                .when(kind.classic, |content| content.h_full())
                .when(!kind.classic, |content| content.h(ds(content_height)).rounded(theme.radius_md))
                .when(m.active, |content| {
                    content.shadow(vec![BoxShadow {
                        color: Hsla::from(with_opacity(colour, 0.35)),
                        offset: gpui_kit::point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: ds_px_cx(1., cx),
                        inset: true,
                    }])
                })
        })
        .when(kind.vertical, |content| {
            content.w_full().h(ds(content_height)).rounded(theme.radius_md).px(ds(8.8)).when(kind.rail, |content| {
                content.justify_center().when(m.collapsed, |content| content.justify_between())
            })
        })
        .child(marker)
        .children(pin)
        .child(chevron)
        .children(icon)
        .children(label)
        .children(count);

    let rule = (!kind.vertical).then(|| {
        let rule = div()
            .absolute()
            .left_0()
            .right(ds(if m.collapsed { 0. } else { -3.2 }))
            .h(ds(2.))
            .rounded_full()
            .bg(with_opacity(colour, 0.82));
        if kind.bottom {
            rule.top_0()
        } else {
            rule.bottom_0()
        }
    });

    let header = div()
        .id(gpui_kit::SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .relative()
        .flex_none()
        .min_w_0()
        .cursor_pointer()
        .text_size(ds(if kind.vertical { 12. } else { 11. }))
        .line_height(ds(if kind.vertical { 16. } else { 11. }))
        .font_weight(FontWeight(650.))
        .text_color(text)
        .when(!kind.vertical, |header| {
            header
                .ml(ds(2.4))
                .mr(ds(0.8))
                .when(kind.wrap && kind.classic, |header| header.h(ds(32.)))
                .when(!kind.wrap && kind.classic, |header| header.self_stretch())
                .when(!kind.classic, |header| header.h(ds(28.)).self_center())
        })
        .when(kind.vertical, |header| header.w_full())
        .on_click(cx.listener(move |group, event: &gpui_kit::ClickEvent, _, cx| {
            // macOS Ctrl+click opens the context menu instead.
            if cfg!(target_os = "macos") && event.modifiers().control {
                return;
            }
            group.toggle_group(&group_id, cx);
        }))
        .on_mouse_down(MouseButton::Right, {
            let tab = menu_tab.clone();
            cx.listener(move |group, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                group.open_group_menu(&tab, event.position, window, cx);
            })
        })
        .on_mouse_down(MouseButton::Left, {
            let tab = tab_id.clone();
            cx.listener(move |group, event: &MouseDownEvent, window, cx| {
                if cfg!(target_os = "macos") && event.modifiers.control {
                    cx.stop_propagation();
                    group.open_group_menu(&tab, event.position, window, cx);
                }
            })
        })
        .child(content)
        .children(rule);

    if kind.vertical {
        // `margin: 0.35rem 0.5rem 0.08rem` (collapsed rail: `0.35rem 0 0.1rem`).
        div()
            .w_full()
            .when(kind.rail, |wrap| wrap.pt(ds(5.6)).pb(ds(1.6)))
            .when(!kind.rail, |wrap| wrap.px(ds(8.)).pt(ds(5.6)).pb(ds(1.28)))
            .child(header)
            .into_any_element()
    } else {
        header.into_any_element()
    }
}

// ---------------------------------------------------------------------------------------------
// The edit dialog
// ---------------------------------------------------------------------------------------------

/// The "Edit group" dialog (`TB:1733-1789`).
pub struct GroupEditor {
    /// `"<mode>:<key>"`.
    key: String,
    default_label: String,
    /// `editingTabGroupColor`: `""` is automatic.
    colour: String,
    /// `editingTabGroupFallbackColor`.
    fallback: String,
    customised: bool,
    name_input: Entity<InputState>,
    custom_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

/// What the dialog decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupEditorEvent {
    Saved,
    Cancelled,
}

impl EventEmitter<GroupEditorEvent> for GroupEditor {}

/// `#rrggbb` (any case) as the colour input's value.
pub fn parse_hex_colour(text: &str) -> Option<String> {
    let text = crate::query::rules::js_trim(text);
    (text.len() == 7 && text.starts_with('#') && text[1..].bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| text.to_lowercase())
}

impl GroupEditor {
    fn new(
        key: String,
        default_label: String,
        fallback: String,
        custom: Option<TabGroupCustomization>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let customised = custom.as_ref().is_some_and(TabGroupCustomization::is_set);
        let name = custom.as_ref().and_then(|custom| custom.name.clone()).unwrap_or_default();
        let colour = custom.and_then(|custom| custom.color).unwrap_or_default();
        let placeholder = default_label.clone();
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        name_input.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.focus(window, cx);
        });
        let custom_input = cx.new(|cx| InputState::new(window, cx).placeholder("#rrggbb"));
        let name_events =
            cx.subscribe_in(&name_input, window, |editor, input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => editor.save(window, cx),
                // `maxlength="80"`.
                InputEvent::Change => {
                    let value = input.read(cx).value().to_string();
                    if value.chars().count() > GROUP_NAME_MAX {
                        let clipped: String = value.chars().take(GROUP_NAME_MAX).collect();
                        input.update(cx, |input, cx| input.set_value(clipped, window, cx));
                    }
                }
                _ => {}
            });
        let custom_events = cx.subscribe(&custom_input, |editor, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                if let Some(colour) = parse_hex_colour(input.read(cx).value().as_ref()) {
                    editor.colour = colour;
                    cx.notify();
                }
            }
        });
        GroupEditor {
            key,
            default_label,
            colour,
            fallback,
            customised,
            name_input,
            custom_input,
            _subscriptions: vec![name_events, custom_events],
        }
    }

    pub fn colour(&self) -> &str {
        &self.colour
    }

    pub fn name(&self, cx: &App) -> String {
        self.name_input.read(cx).value().to_string()
    }

    pub fn has_customization(&self) -> bool {
        self.customised
    }

    /// `saveTabGroupCustomization`: closes on success; a failed save toasts and keeps the dialog.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name_input.read(cx).value().to_string();
        let this = cx.weak_entity();
        let handle = window.window_handle();
        persist_customization(
            &self.key,
            &name,
            &self.colour,
            move |ok, cx| {
                if !ok {
                    return;
                }
                let _ = handle.update(cx, |_, window, cx| window.close_dialog(cx));
                let _ = this.update(cx, |_, cx| cx.emit(GroupEditorEvent::Saved));
            },
            cx,
        );
    }

    /// `resetTabGroupCustomization()` from the dialog.
    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        persist_customization(
            &self.key,
            "",
            "",
            move |ok, cx| {
                if ok {
                    let _ = handle.update(cx, |_, window, cx| window.close_dialog(cx));
                }
            },
            cx,
        );
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.close_dialog(cx);
        cx.emit(GroupEditorEvent::Cancelled);
    }

    fn swatch(
        &self,
        id: String,
        colour: Rgba,
        selected: bool,
        theme: &DbxTheme,
        rem: gpui_kit::Pixels,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let ring = with_opacity(theme.foreground, 0.18);
        let background = theme.background;
        div()
            .id(gpui_kit::SharedString::from(id.clone()))
            .debug_selector(move || id.clone())
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(ds(28.))
            .rounded_full()
            .border(ds(2.))
            .border_color(background)
            .bg(colour)
            .cursor_pointer()
            .shadow(vec![BoxShadow {
                color: Hsla::from(if selected { colour } else { ring }),
                offset: gpui_kit::point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: ds(if selected { 4. } else { 1. }).to_pixels(rem),
                inset: false,
            }])
    }
}

impl Render for GroupEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let rem = window.rem_size();
        let preview = if self.colour.is_empty() { &self.fallback } else { &self.colour };
        let preview = rgba_of(preview);
        let auto = self.colour.is_empty();
        let custom_selected = !auto && !TAB_GROUP_PALETTE.contains(&self.colour.as_str());
        let swatches: Vec<AnyElement> = TAB_GROUP_PALETTE
            .iter()
            .map(|palette| {
                let value = (*palette).to_string();
                self.swatch(format!("group-colour-{palette}"), rgba_of(palette), self.colour == *palette, &theme, rem)
                    .on_click(cx.listener(move |editor, _, _, cx| {
                        editor.colour = value.clone();
                        cx.notify();
                    }))
                    .into_any_element()
            })
            .collect();
        let auto_swatch = self
            .swatch("group-colour-auto".into(), theme.muted, auto, &theme, rem)
            .on_click(cx.listener(|editor, _, _, cx| {
                editor.colour = String::new();
                cx.notify();
            }))
            .child(svg().path(IconName::RotateCcw.path()).size(ds(14.)).text_color(theme.muted_foreground));
        let custom_colour = if auto || !custom_selected { rgba_of(&self.fallback) } else { rgba_of(&self.colour) };
        let custom_swatch = self.swatch("group-colour-custom".into(), custom_colour, custom_selected, &theme, rem);

        let footer_reset = self.customised.then(|| {
            text_button("group-editor-reset", t(cx, "tabs.resetGroup"), ButtonVariant::Ghost, false, &theme)
                .on_click(cx.listener(|editor, _, window, cx| editor.reset(window, cx)))
        });
        v_flex()
            .debug_selector(|| "group-editor".into())
            .w_full()
            .p(ds(24.))
            .gap(ds(16.))
            .text_size(ds(14.))
            .line_height(ds(20.))
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap(ds(8.))
                    .text_size(ds(18.))
                    .line_height(ds(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(
                        div()
                            .debug_selector(|| "group-editor-colour-bar".into())
                            .w(ds(4.))
                            .h(ds(16.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(preview),
                    )
                    .child(div().min_w_0().truncate().child(t_args(
                        cx,
                        "tabs.editGroupTitle",
                        &[("name", &self.default_label)],
                    ))),
            )
            .child(
                v_flex()
                    .gap(ds(16.))
                    .child(
                        v_flex()
                            .gap(ds(6.))
                            .child(div().font_weight(FontWeight::MEDIUM).child(t(cx, "tabs.groupName")))
                            .child(
                                div()
                                    .debug_selector(|| "group-editor-name".into())
                                    .child(Input::new(&self.name_input).h(ds(36.))),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap(ds(8.))
                            .child(div().font_weight(FontWeight::MEDIUM).child(t(cx, "tabs.groupColor")))
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(ds(8.))
                                    .child(auto_swatch)
                                    .children(swatches)
                                    .child(custom_swatch)
                                    .child(
                                        div()
                                            .debug_selector(|| "group-editor-custom".into())
                                            .w(ds(96.))
                                            .child(Input::new(&self.custom_input).h(ds(28.)).text_size(ds(12.))),
                                    ),
                            ),
                    ),
            )
            .child(
                h_flex().w_full().items_center().justify_between().children(footer_reset).child(
                    h_flex()
                        .ml_auto()
                        .gap(ds(8.))
                        .child(
                            text_button(
                                "group-editor-cancel",
                                t(cx, "common.cancel"),
                                ButtonVariant::Outline,
                                false,
                                &theme,
                            )
                            .on_click(cx.listener(|editor, _, window, cx| editor.cancel(window, cx))),
                        )
                        .child(
                            text_button(
                                "group-editor-save",
                                t(cx, "common.save"),
                                ButtonVariant::Default,
                                false,
                                &theme,
                            )
                            .on_click(cx.listener(|editor, _, window, cx| editor.save(window, cx))),
                        ),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    /// `open_query_tab` on the fixture connection (`new_query` needs a saved connection).
    fn target() -> crate::query::executor::QueryTarget {
        crate::query::executor::QueryTarget {
            connection_id: "c1".into(),
            database: "main".into(),
            schema: None,
            catalog: None,
        }
    }

    /// `debug_bounds` takes a `'static` selector.
    fn leak(selector: String) -> &'static str {
        Box::leak(selector.into_boxed_str())
    }

    use gpui_kit::{Modifiers, TestAppContext};

    use super::*;
    use crate::workspace::tests::setup;

    #[test]
    fn group_menu_items_and_reset_only_when_customised() {
        let keys = |entries: &[GroupMenuEntry]| entries.iter().map(|entry| entry.label_key).collect::<Vec<_>>();
        let plain = group_menu_entries(false, true);
        assert_eq!(
            keys(&plain),
            [
                "contextMenu.editTabGroup",
                "",
                "contextMenu.collapseAll",
                "contextMenu.expandAll",
                "",
                "contextMenu.closeTabGroup"
            ]
        );
        let customised = group_menu_entries(true, true);
        assert_eq!(keys(&customised)[..3], ["contextMenu.editTabGroup", "contextMenu.resetTabGroup", ""]);
        assert_eq!(customised.len(), plain.len() + 1);
        // Only Close is destructive; icons follow `TB:775-810`.
        let destructive: Vec<_> =
            customised.iter().filter(|entry| entry.destructive).map(|entry| entry.label_key).collect();
        assert_eq!(destructive, ["contextMenu.closeTabGroup"]);
        assert_eq!(customised[0].icon, Some(IconName::Pencil));
        assert_eq!(customised[1].icon, Some(IconName::RotateCcw));
        assert_eq!(plain[2].icon, Some(IconName::ChevronsDownUp));
        assert_eq!(plain[3].icon, Some(IconName::ChevronsUpDown));
        assert_eq!(plain[5].icon, Some(IconName::X));
        // Grouping off hides the collapse rows.
        assert!(!keys(&group_menu_entries(false, false)).contains(&"contextMenu.collapseAll"));
    }

    #[test]
    fn edit_group_dialog_name_limit_80_and_palette() {
        assert_eq!(TAB_GROUP_PALETTE.len(), 8);
        assert_eq!(GROUP_NAME_MAX, 80);
        assert_eq!(parse_hex_colour(" #AbCdEf "), Some("#abcdef".into()));
        assert_eq!(parse_hex_colour("#abc"), None);
        assert_eq!(parse_hex_colour("abcdef1"), None);
        assert_eq!(parse_hex_colour("#gggggg"), None);
    }

    fn open_grouped(
        cx: &mut TestAppContext,
        dir: &tempfile::TempDir,
    ) -> (Entity<crate::workspace::Workspace>, gpui_kit::VisualTestContext) {
        let (workspace, mut cx) = setup(cx, dir, |_| {});
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_query_tab(target(), None, None, window, cx);
                workspace.open_query_tab(target(), None, None, window, cx);
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            cx.update_global::<crate::settings::editor::EditorSettingsView, _>(|view, _| {
                view.set_raw("tabGroupMode", Value::String("connection".into()))
            })
        });
        cx.run_until_parked();
        (workspace, cx)
    }

    #[gpui_kit::test]
    fn group_header_collapse_and_count(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = open_grouped(cx, &dir);
        let tabs = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().len());
        assert_eq!(tabs, 2);
        let first = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs()[0].id.clone());
        let second = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs()[1].id.clone());
        // One connection: one header, before its two pills.
        let header = cx.debug_bounds(leak(format!("tab-group-header-{first}"))).expect("one header for one connection");
        assert!(cx.debug_bounds("tab-group-count").is_none(), "no badge while expanded");
        assert!(cx.debug_bounds(leak(format!("tab-pill-{first}"))).is_some());
        cx.simulate_click(header.center(), Modifiers::none());
        cx.run_until_parked();
        // Collapsed: the pills hide and the badge counts them.
        assert!(cx.debug_bounds("tab-group-count").is_some(), "badge while collapsed");
        assert!(cx.debug_bounds(leak(format!("tab-pill-{second}"))).is_none(), "collapsed pills are not drawn");
        let group = cx.update(|_, cx| workspace.read(cx).editor_group.clone());
        assert_eq!(cx.update(|_, cx| group.read(cx).bar().collapsed_groups().len()), 1);
        let header = cx.debug_bounds(leak(format!("tab-group-header-{first}"))).unwrap();
        cx.simulate_click(header.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-group-count").is_none());
    }
}
