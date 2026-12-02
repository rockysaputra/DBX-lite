//! The tab organisation popover (`tabOrganizationItems`, `EditorGroupTabBar.vue:760-773`, drawn by
//! `LightDropdown.vue`): the `ListFilter` trigger and its three radio sections, placement, grouping
//! and sorting.
//!
//! - The popover is `rounded-md p-1` with `w-max min-w-0`; a group label is `px-1.5 py-1 text-[11px]
//!   font-medium text-muted-foreground`, a separator `-mx-1 my-1 h-px bg-border`; an item
//!   `gap-1.5 rounded-md px-1.5 py-1 text-sm hover:bg-accent`: a 12 px check slot (visible only on the
//!   selected item), a 14 px muted icon and the label. The selected item is
//!   `bg-primary/10 text-primary` with a primary check. `close-on-select` is false: it stays open
//!   while you pick, and an outside press or Escape closes it.
//! - A pick writes through the editor settings and saves ([`persist_tab_preferences`]); a failure
//!   toasts `tabs.settingsSaveFailed` (`TB:352-358`).
//! - The trigger is `.tab-organization-button` in the horizontal bars (28 px, 4 px margins, 16 px icon,
//!   menu aligned to its left edge) and a `h-7 w-7` toolbar button in the vertical bar (aligned to the
//!   right edge).

use crate::workspace::metrics::{ds, ds_px};
use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::InputState;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, px, svg, AnyElement, App, Bounds, Context, Entity, FontWeight,
    MouseButton, Pixels, Subscription, Window,
};
use serde_json::Value;

use super::super::editor_group::EditorGroup;
use super::super::resize::PanelDrag;
use super::super::title_bar::Toast;
use super::group_header::GroupMenuRequest;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::services::{self, Services};
use crate::settings::editor::{EditorSettingsView, TabPlacement};
use crate::tabs::model::TabId;
use crate::tabs::organize::{customizations_from_settings, TabGroupCustomization, TabGroupMode, TabSortMode};
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::context_menu::ContextMenu;

/// `toast(t("tabs.settingsSaveFailed", …), 5000)`.
const SAVE_FAILED_TOAST: Duration = Duration::from_millis(5000);

/// The three sections of the popover.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OrgSection {
    Placement,
    Group,
    Sort,
}

impl OrgSection {
    fn id(self) -> &'static str {
        match self {
            Self::Placement => "placement",
            Self::Group => "group",
            Self::Sort => "sort",
        }
    }
}

/// One radio row (`LightDropdownItem`): the section it belongs to, its option value, its label key,
/// its icon, the section's label (on the first row only) and a separator above (every section but the
/// first).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrgItem {
    pub section: OrgSection,
    pub value: &'static str,
    pub label_key: &'static str,
    pub icon: IconName,
    pub group_label_key: Option<&'static str>,
    pub separator_before: bool,
}

/// `tabOrganizationItems` (`TB:760-764`).
pub fn organization_items() -> Vec<OrgItem> {
    let rows: [(OrgSection, &[(&'static str, &'static str, IconName)], &'static str); 3] = [
        (
            OrgSection::Placement,
            &[
                ("top", "settings.tabPlacementTop", IconName::PanelTop),
                ("bottom", "settings.tabPlacementBottom", IconName::PanelBottom),
                ("left", "settings.tabPlacementLeft", IconName::PanelLeft),
                ("right", "settings.tabPlacementRight", IconName::PanelRight),
            ],
            "settings.tabPlacement",
        ),
        (
            OrgSection::Group,
            &[
                ("none", "settings.tabGroupNone", IconName::Ungroup),
                ("database-type", "settings.tabGroupDatabaseType", IconName::Database),
                ("database", "settings.tabGroupDatabase", IconName::Database),
                ("connection", "settings.tabGroupConnection", IconName::Server),
            ],
            "settings.tabGroup",
        ),
        (
            OrgSection::Sort,
            &[
                ("manual", "settings.tabSortManual", IconName::ListOrdered),
                ("created-asc", "settings.tabSortCreated", IconName::Clock3),
                ("title-asc", "settings.tabSortTitle", IconName::ArrowDownAZ),
            ],
            "settings.tabSort",
        ),
    ];
    let mut items = Vec::new();
    for (section, options, label_key) in rows {
        for (index, (value, key, icon)) in options.iter().enumerate() {
            items.push(OrgItem {
                section,
                value,
                label_key: key,
                icon: *icon,
                group_label_key: (index == 0).then_some(label_key),
                separator_before: index == 0 && section != OrgSection::Placement,
            });
        }
    }
    items
}

/// `selectedTabOrganizationItems`: the three selected `(section, value)` pairs.
pub fn selected_items(
    placement: TabPlacement,
    group: TabGroupMode,
    sort: TabSortMode,
) -> [(OrgSection, &'static str); 3] {
    [
        (OrgSection::Placement, placement.as_str()),
        (OrgSection::Group, group.as_str()),
        (OrgSection::Sort, sort.as_str()),
    ]
}

/// `selectTabOrganizationItem`: the setting a pick writes, `(key, value)`.
pub fn preference_for(section: OrgSection, value: &str) -> Option<(&'static str, Value)> {
    let valid = organization_items().iter().any(|item| item.section == section && item.value == value);
    valid.then(|| {
        let key = match section {
            OrgSection::Placement => "tabPlacement",
            OrgSection::Group => "tabGroupMode",
            OrgSection::Sort => "tabSortMode",
        };
        (key, Value::String(value.to_string()))
    })
}

/// The tab organisation settings as the bar reads them.
#[derive(Clone, Debug)]
pub struct TabSettings {
    pub placement: TabPlacement,
    pub wrap: bool,
    pub group: TabGroupMode,
    pub sort: TabSortMode,
    pub customizations: std::collections::HashMap<String, TabGroupCustomization>,
}

impl TabSettings {
    pub fn read(cx: &App) -> TabSettings {
        match cx.try_global::<EditorSettingsView>() {
            Some(view) => TabSettings {
                placement: view.tab_placement(),
                wrap: view.tab_layout() == "wrap",
                group: TabGroupMode::parse(&view.tab_group_mode()),
                sort: TabSortMode::parse(&view.tab_sort_mode()),
                customizations: customizations_from_settings(&view.tab_group_customizations()),
            },
            None => TabSettings {
                placement: TabPlacement::Top,
                wrap: false,
                group: TabGroupMode::None,
                sort: TabSortMode::Manual,
                customizations: Default::default(),
            },
        }
    }

    pub fn vertical(&self) -> bool {
        crate::tabs::organize::is_vertical(self.placement)
    }

    /// `isWrapLayout` (`TB:161`): horizontal bars only.
    pub fn wrap_layout(&self) -> bool {
        !self.vertical() && self.wrap
    }
}

/// `persistTabPreferences` (`TB:352-358`) and `updateEditorSettingsAndPersist`: applies the patch to
/// the global editor settings (the bar follows at once), then saves on the runtime. A failure toasts
/// `tabs.settingsSaveFailed`. `done` receives whether the save went through.
pub fn persist_tab_preferences(
    patch: Vec<(&'static str, Value)>,
    done: impl FnOnce(bool, &mut App) + 'static,
    cx: &mut App,
) {
    if !cx.has_global::<EditorSettingsView>() {
        done(false, cx);
        return;
    }
    cx.update_global::<EditorSettingsView, _>(|view, _| {
        for (key, value) in patch {
            view.set_raw(key, value);
        }
    });
    cx.refresh_windows();
    let view = cx.global::<EditorSettingsView>().clone();
    let storage = cx.try_global::<Services>().map(|services| services.storage.clone());
    let (Some(storage), Ok(rt)) = (storage, services::runtime()) else {
        done(true, cx);
        return;
    };
    let save = rt.spawn(async move { view.save_async(&storage).await });
    cx.spawn(async move |cx| {
        let result = match save.await {
            Ok(result) => result,
            Err(error) => Err(error.to_string()),
        };
        cx.update(|cx| {
            if let Err(message) = &result {
                Toast::show(t_args(cx, "tabs.settingsSaveFailed", &[("message", message)]), SAVE_FAILED_TOAST, cx);
            }
            done(result.is_ok(), cx);
        });
    })
    .detach();
}

/// The bar's own state on a group: the organisation popover, collapsed clusters, the vertical
/// search box, the group menu and a resize drag.
pub struct BarState {
    pub(super) org_open: bool,
    pub(super) org_button: Rc<Cell<Bounds<Pixels>>>,
    /// `collapsedTabGroups`: group ids (`tabGroupId`).
    pub(super) collapsed: HashSet<String>,
    /// `tabSearchQuery`'s input, in the vertical toolbar.
    pub(super) search: Option<(Entity<InputState>, Subscription)>,
    /// The active tab last seen, for `expandTabGroupForTab`.
    pub(super) last_active: Option<TabId>,
    /// A drag of the vertical bar's resize handle, and the width while it runs.
    pub(super) drag: Option<PanelDrag>,
    pub(super) live_width: Option<f32>,
    pub(super) group_menu: Entity<ContextMenu<GroupMenuRequest>>,
    pub(super) group_menu_events: Option<Subscription>,
}

impl BarState {
    pub fn new(group_menu: Entity<ContextMenu<GroupMenuRequest>>) -> Self {
        BarState {
            org_open: false,
            org_button: Rc::default(),
            collapsed: HashSet::new(),
            search: None,
            last_active: None,
            drag: None,
            live_width: None,
            group_menu,
            group_menu_events: None,
        }
    }

    pub fn is_org_open(&self) -> bool {
        self.org_open
    }

    pub fn collapsed_groups(&self) -> &HashSet<String> {
        &self.collapsed
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }
}

impl EditorGroup {
    pub(super) fn set_org_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.bar().org_open != open {
            self.bar_mut().org_open = open;
            cx.notify();
        }
    }

    /// A radio row was picked: the popover stays open (`closeOnSelect` false).
    fn pick_organization(&mut self, section: OrgSection, value: &'static str, cx: &mut Context<Self>) {
        let Some(preference) = preference_for(section, value) else { return };
        let this = cx.entity().downgrade();
        persist_tab_preferences(
            vec![preference],
            move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.notify());
            },
            cx,
        );
        cx.notify();
    }

    /// The trigger. `vertical`: the toolbar button (`h-7 w-7`, menu aligned to its right edge), else
    /// `.tab-organization-button`. Its popover renders as a sibling.
    pub(super) fn render_org_trigger(
        &mut self,
        vertical: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let bounds = self.bar().org_button.clone();
        let label = t(cx, "settings.tabOrganization");
        let muted = theme.muted_foreground;
        let (hover_bg, hover_border, hover_fg) = (theme.muted, theme.border, theme.foreground);
        let button = div()
            .id("tabs-organization")
            .debug_selector(|| "tabs-organization".into())
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .size(ds(28.))
            .rounded(ds(6.))
            .border_1()
            .border_color(gpui_kit::rgba(0x00000000))
            .text_color(muted)
            .cursor_pointer()
            .hover(move |style| style.border_color(hover_border).bg(hover_bg).text_color(hover_fg))
            .when(!vertical, |button| button.self_start().m_1())
            .on_click(cx.listener(|group, _, _, cx| {
                let open = !group.bar().org_open;
                group.set_org_open(open, cx);
            }))
            .child(svg().path(IconName::ListFilter.path()).size(ds(16.)))
            .child(canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full());
        crate::workspace::with_tooltip(button, true, label).into_any_element()
    }

    /// The open popover, in a deferred layer over the whole window (an outside press closes it).
    pub(super) fn render_org_popover(
        &mut self,
        vertical: bool,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.bar().org_open {
            return None;
        }
        let settings = TabSettings::read(cx);
        let selected = selected_items(settings.placement, settings.group, settings.sort);
        let viewport = window.viewport_size();
        let anchor = self.bar().org_button.get();
        let (accent, accent_foreground) = (theme.accent, theme.accent_foreground);
        let (primary, muted) = (theme.primary, theme.muted_foreground);

        let mut rows: Vec<AnyElement> = Vec::new();
        for item in organization_items() {
            if item.separator_before {
                rows.push(div().mx(ds(-4.)).my_1().h(ds(1.)).bg(theme.border).into_any_element());
            }
            if let Some(key) = item.group_label_key {
                rows.push(
                    div()
                        .px(ds(6.))
                        .py_1()
                        .text_size(ds(11.))
                        .line_height(ds(16.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted)
                        .child(t(cx, key))
                        .into_any_element(),
                );
            }
            let is_selected = selected.contains(&(item.section, item.value));
            let (section, value) = (item.section, item.value);
            let id = format!("tab-org-{}-{}", section.id(), value);
            let debug = id.clone();
            rows.push(
                h_flex()
                    .id(gpui_kit::SharedString::from(id))
                    .debug_selector(move || debug.clone())
                    .w_full()
                    .items_center()
                    .gap(ds(6.))
                    .px(ds(6.))
                    .py_1()
                    .rounded(theme.radius_md)
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .cursor_pointer()
                    .when(is_selected, |row| row.bg(with_opacity(primary, 0.1)).text_color(primary))
                    .hover(
                        move |style| {
                            if is_selected {
                                style
                            } else {
                                style.bg(accent).text_color(accent_foreground)
                            }
                        },
                    )
                    .on_click(cx.listener(move |group, _, _, cx| group.pick_organization(section, value, cx)))
                    .child(
                        svg()
                            .path(IconName::Check.path())
                            .size(ds(12.))
                            .flex_shrink_0()
                            .text_color(primary)
                            .when(!is_selected, |check| check.opacity(0.)),
                    )
                    .child(svg().path(item.icon.path()).size(ds(14.)).flex_shrink_0().text_color(muted))
                    .child(div().truncate().child(t(cx, item.label_key)))
                    .into_any_element(),
            );
        }

        let mut panel = v_flex()
            .id("tab-org-popover")
            .debug_selector(|| "tab-org-popover".into())
            .absolute()
            .top(anchor.origin.y + anchor.size.height + ds_px(4., window))
            .min_w(ds(128.))
            .max_h((viewport.height - ds_px(16., window)).min(ds_px(420., window)))
            .overflow_y_scroll()
            .p_1()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(with_opacity(theme.foreground, 0.12))
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .children(rows);
        // `align="end"` (the vertical toolbar) lines the right edges up; `start` the left edges.
        panel = if vertical {
            panel.right(viewport.width - (anchor.origin.x + anchor.size.width))
        } else {
            panel.left(anchor.origin.x.max(ds_px(8., window)))
        };
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("tab-org-backdrop")
                        .debug_selector(|| "tab-org-backdrop".into())
                        .w(viewport.width)
                        .h(viewport.height)
                        .capture_key_down(cx.listener(|group, event: &gpui_kit::KeyDownEvent, _, cx| {
                            if event.keystroke.key == "escape" {
                                cx.stop_propagation();
                                group.set_org_open(false, cx);
                            }
                        }))
                        .on_mouse_down(MouseButton::Left, cx.listener(|group, _, _, cx| group.set_org_open(false, cx)))
                        .child(panel),
                ),
            )
            .with_priority(2)
            .into_any_element(),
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
    fn items_follow_tab_organization_items() {
        let items = organization_items();
        let values: Vec<(OrgSection, &str)> = items.iter().map(|item| (item.section, item.value)).collect();
        assert_eq!(
            values,
            [
                (OrgSection::Placement, "top"),
                (OrgSection::Placement, "bottom"),
                (OrgSection::Placement, "left"),
                (OrgSection::Placement, "right"),
                (OrgSection::Group, "none"),
                (OrgSection::Group, "database-type"),
                (OrgSection::Group, "database"),
                (OrgSection::Group, "connection"),
                (OrgSection::Sort, "manual"),
                (OrgSection::Sort, "created-asc"),
                (OrgSection::Sort, "title-asc"),
            ]
        );
        // The section label is on the first row of a section; a separator opens the second and third.
        let labels: Vec<_> = items.iter().filter_map(|item| item.group_label_key).collect();
        assert_eq!(labels, ["settings.tabPlacement", "settings.tabGroup", "settings.tabSort"]);
        let separators: Vec<_> = items.iter().filter(|item| item.separator_before).map(|item| item.value).collect();
        assert_eq!(separators, ["none", "manual"]);
        assert_eq!(items[0].icon, IconName::PanelTop);
        assert_eq!(items[4].icon, IconName::Ungroup);
        assert_eq!(items[7].icon, IconName::Server);
        assert_eq!(items[10].icon, IconName::ArrowDownAZ);
        assert_eq!(
            selected_items(TabPlacement::Left, TabGroupMode::Database, TabSortMode::TitleAsc),
            [(OrgSection::Placement, "left"), (OrgSection::Group, "database"), (OrgSection::Sort, "title-asc")]
        );
        assert_eq!(preference_for(OrgSection::Group, "connection").unwrap().0, "tabGroupMode");
        assert!(preference_for(OrgSection::Placement, "middle").is_none());
    }

    fn stored(cx: &mut gpui_kit::VisualTestContext, key: &str) -> Option<Value> {
        let storage = cx.update(|_, cx| cx.global::<Services>().storage.clone());
        let stored = services::runtime().unwrap().block_on(storage.load_editor_settings()).unwrap();
        stored.and_then(|value| value.get(key).cloned())
    }

    fn open_popover(cx: &mut gpui_kit::VisualTestContext) {
        // The group's tab bar shows once a tab is open.
        let button = cx.debug_bounds("tabs-organization").expect("organisation button");
        cx.simulate_click(button.center(), Modifiers::none());
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn organization_popover_three_sections_and_persists(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_query_tab(target(), None, None, window, cx))
        });
        cx.run_until_parked();
        open_popover(&mut cx);
        for item in organization_items() {
            let id = format!("tab-org-{}-{}", item.section.id(), item.value);
            assert!(cx.debug_bounds(leak(id.clone())).is_some(), "{id} is listed");
        }
        // A pick applies at once, saves, and keeps the popover open.
        let group = cx.debug_bounds("tab-org-group-connection").unwrap();
        cx.simulate_click(group.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-org-popover").is_some(), "stays open after a pick");
        assert_eq!(cx.update(|_, cx| cx.global::<EditorSettingsView>().tab_group_mode()), "connection");
        let sort = cx.debug_bounds("tab-org-sort-title-asc").unwrap();
        cx.simulate_click(sort.center(), Modifiers::none());
        cx.run_until_parked();
        // The save runs on the runtime; wait for it.
        for _ in 0..50 {
            if stored(&mut cx, "tabSortMode").is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(stored(&mut cx, "tabGroupMode"), Some(Value::String("connection".into())));
        assert_eq!(stored(&mut cx, "tabSortMode"), Some(Value::String("title-asc".into())));
        let placement = cx.debug_bounds("tab-org-placement-left").unwrap();
        cx.simulate_click(placement.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| cx.global::<EditorSettingsView>().tab_placement()), TabPlacement::Left);
        // An outside press closes it.
        cx.simulate_click(gpui_kit::point(px(2.), px(500.)), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-org-popover").is_none());
    }

    #[gpui_kit::test]
    fn settings_save_failure_toasts(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_query_tab(target(), None, None, window, cx))
        });
        cx.run_until_parked();
        // A view whose load failed refuses to save (`EditorSettingsView::save_async`).
        cx.update(|_, cx| {
            cx.update_global::<EditorSettingsView, _>(|view, _| view.set_load_error_for_test("disk unreadable"));
        });
        open_popover(&mut cx);
        let item = cx.debug_bounds("tab-org-sort-created-asc").unwrap();
        cx.simulate_click(item.center(), Modifiers::none());
        for _ in 0..50 {
            cx.run_until_parked();
            if cx.update(|_, cx| Toast::message(cx)).is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let message = cx.update(|_, cx| Toast::message(cx)).expect("a toast");
        assert!(message.starts_with("Could not save tab settings:"), "{message}");
    }
}
