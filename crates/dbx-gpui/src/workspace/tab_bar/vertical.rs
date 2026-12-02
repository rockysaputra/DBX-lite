//! The vertical tab bar, placement left or right (`EditorGroupTabBar.vue:1416-1446`, `:1737`,
//! `appTabBar.css:950-1233`, `AppTabBar.vue:43-60`, `SqlEditorWorkspace.vue:125-128`,
//! `App.vue:988-999`).
//!
//! - A `w-60` column (`--dbx-chrome`, `border-r` for left and `border-l` for right) whose width is
//!   `dbx-tab-bar-width` (240, 180..800, [`TAB_BAR_WIDTH`]); collapsed (`dbx-tab-bar-collapsed`) it is
//!   the icon rail, 3.5 rem wide, 4.5 rem while a collapsed group shows its count badge.
//! - Toolbar `h-9 border-b p-1 gap-0.5`: the search "Search open tabs..." (`h-7`, a 14 px Search at
//!   `left-2`), the organisation dropdown and the collapse toggle (`h-7 w-7`, a 16 px chevron pair).
//!   The collapsed rail keeps only the toggle, centred, and clears the search.
//! - The strip is a column (`py-1`) of fixed tabs then regular tabs, pills `h-8 w-full`.
//! - The resize handle sits on the inner edge (`startLeftTabBarResize` for left, `startRightTabBarResize`
//!   for right): classic 3 px with a 1 px border and `--ring` on hover and drag, separated 7 px and
//!   invisible, straddling the edge.
//!
//! The drag runs on the group (the pointer leaves the 3 px handle at once). It ends on release and
//! saves the width.

use crate::workspace::metrics::{ds, rem_scale};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::*, svg, AnyElement, App, Context, MouseButton, MouseDownEvent, Window};

use super::super::editor_group::EditorGroup;
use super::super::metrics::{RESIZE_HANDLE_WIDTH, SEPARATED_RESIZE_HANDLE_WIDTH};
use super::super::resize::{clamp_panel_width, PanelDrag, PanelEdge, MAIN_PANE_RESERVED};
use super::organization::TabSettings;
use crate::i18n::t;
use crate::icons::IconName;
use crate::settings::editor::TabPlacement;
use crate::settings::keys::{TAB_BAR_COLLAPSED, TAB_BAR_WIDTH};
use crate::settings::SettingsStore;
use crate::theme::{self, DbxTheme};

/// `--collapsed-tab-rail-width`: 3.5 rem.
pub const RAIL_WIDTH: f32 = 56.;
/// The rail while a collapsed group shows its count: 4.5 rem.
pub const RAIL_WIDTH_WITH_COUNT: f32 = 72.;
/// The toolbar's `h-9`.
pub const TOOLBAR_HEIGHT: f32 = 36.;
/// `verticalTabToolbarButtonClass`: `h-7 w-7`.
pub const TOOLBAR_BUTTON: f32 = 28.;

/// The rail's width.
pub fn rail_width(has_count: bool) -> f32 {
    if has_count {
        RAIL_WIDTH_WITH_COUNT
    } else {
        RAIL_WIDTH
    }
}

/// `tabBarCollapseIcon` (`TB:173-177`).
pub fn collapse_icon(placement: TabPlacement, collapsed: bool) -> IconName {
    let left = placement == TabPlacement::Left;
    match (collapsed, left) {
        (true, true) | (false, false) => IconName::ChevronsRight,
        (true, false) | (false, true) => IconName::ChevronsLeft,
    }
}

/// `tabBarCollapsed` (`dbx-tab-bar-collapsed`).
pub fn bar_collapsed(cx: &App) -> bool {
    cx.try_global::<SettingsStore>().is_some_and(|store| store.get(TAB_BAR_COLLAPSED))
}

/// The edge of the bar its resize handle sits on: the inner one.
pub fn handle_edge(placement: TabPlacement) -> PanelEdge {
    if placement == TabPlacement::Right {
        PanelEdge::Left
    } else {
        PanelEdge::Right
    }
}

impl EditorGroup {
    /// The width drawn: the live width while dragging, else the stored one, fitted to the window.
    pub(super) fn bar_width(&self, window: &Window, cx: &App) -> f32 {
        let stored = self
            .bar()
            .live_width
            .or_else(|| cx.try_global::<SettingsStore>().map(|store| store.get(TAB_BAR_WIDTH)))
            .unwrap_or(240.);
        // Design px (R1): the window width over the UI scale.
        clamp_panel_width(stored, f32::from(window.viewport_size().width) / rem_scale(cx), MAIN_PANE_RESERVED)
    }

    fn start_bar_resize(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let width = self.bar_width(window, cx);
        let s = rem_scale(cx);
        let upper = clamp_panel_width(f32::MAX, f32::from(window.viewport_size().width) / s, MAIN_PANE_RESERVED);
        let bar = self.bar_mut();
        bar.drag = Some(PanelDrag { start_x: f32::from(event.position.x) / s, start_width: width, upper });
        bar.live_width = Some(width);
        cx.stop_propagation();
        cx.notify();
    }

    /// `onMouseMove` of `startPanelResize`.
    pub(in crate::workspace) fn drag_bar(&mut self, x: f32, cx: &mut Context<Self>) {
        let edge = handle_edge(TabSettings::read(cx).placement);
        if let Some(drag) = self.bar().drag {
            self.bar_mut().live_width = Some(drag.width_at_edge(x, edge));
            cx.notify();
        }
    }

    /// `onMouseUp`: the width is saved (`safeLocalStorageSet("dbx-tab-bar-width")`).
    pub(in crate::workspace) fn end_bar_drag(&mut self, cx: &mut Context<Self>) {
        if self.bar_mut().drag.take().is_none() {
            return;
        }
        if let Some(width) = self.bar_mut().live_width.take() {
            if cx.has_global::<SettingsStore>() {
                cx.update_global::<SettingsStore, _>(|store, _| store.set(TAB_BAR_WIDTH, width));
            }
        }
        cx.notify();
    }

    /// `toggleTabBarCollapsed`: a collapse clears the search (`TB:316-321`).
    fn toggle_bar_collapsed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = !bar_collapsed(cx);
        if cx.has_global::<SettingsStore>() {
            cx.update_global::<SettingsStore, _>(|store, _| store.set(TAB_BAR_COLLAPSED, next));
        }
        if next {
            self.clear_search(window, cx);
        }
        cx.notify();
    }

    /// The search box, created on first use.
    pub(super) fn ensure_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bar().search.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "tabs.searchOpenTabs")));
        let subscription = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.bar_mut().search = Some((input, subscription));
    }

    /// `tabSearchQuery`.
    pub fn search_query(&self, cx: &App) -> String {
        self.bar().search.as_ref().map(|(input, _)| input.read(cx).value().to_string()).unwrap_or_default()
    }

    pub fn search_input(&self) -> Option<&gpui_kit::Entity<InputState>> {
        self.bar().search.as_ref().map(|(input, _)| input)
    }

    pub(super) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.search_input().cloned() {
            if !input.read(cx).value().is_empty() {
                input.update(cx, |input, cx| input.set_value("", window, cx));
            }
        }
    }

    /// The toolbar, the strip column and the resize handle. `body` holds the section elements in
    /// order; `rail` is the collapsed icon rail; `has_count` widens it for the count badge.
    pub(super) fn render_vertical_bar(
        &mut self,
        settings: &TabSettings,
        body: Vec<AnyElement>,
        rail: bool,
        has_count: bool,
        extras: Vec<AnyElement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let classic = super::super::is_classic(cx);
        let width = if rail { rail_width(has_count) } else { self.bar_width(window, cx) };
        let placement = settings.placement;
        let collapse_label = t(cx, if rail { "tabs.expandTabBar" } else { "tabs.collapseTabBar" });
        let (hover_bg, hover_border, hover_fg) = (theme.muted, theme.border, theme.foreground);
        let collapse = div()
            .id("tab-bar-collapse")
            .debug_selector(|| "tab-bar-collapse".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(ds(TOOLBAR_BUTTON))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(gpui_kit::rgba(0x00000000))
            .text_color(theme.muted_foreground)
            .cursor_pointer()
            .hover(move |style| style.border_color(hover_border).bg(hover_bg).text_color(hover_fg))
            .on_click(cx.listener(|group, _, window, cx| group.toggle_bar_collapsed(window, cx)))
            .child(svg().path(collapse_icon(placement, rail).path()).size(ds(16.)));
        let collapse = super::super::with_tooltip(collapse, true, collapse_label);

        let search = (!rail).then(|| {
            let input = self.search_input().cloned();
            div()
                .relative()
                .min_w_0()
                .flex_1()
                .children(input.map(|input| {
                    div()
                        .debug_selector(|| "tab-bar-search".into())
                        .child(Input::new(&input).h(ds(TOOLBAR_BUTTON)).pl(ds(28.)).text_size(ds(14.)))
                }))
                .child(
                    svg()
                        .path(IconName::Search.path())
                        .size(ds(14.))
                        .absolute()
                        .left(ds(8.))
                        .top(ds(7.))
                        .text_color(theme.muted_foreground),
                )
        });
        let organization = (!rail).then(|| self.render_org_trigger(true, &theme, cx));
        let popover = (!rail).then(|| self.render_org_popover(true, &theme, window, cx)).flatten();
        let toolbar = h_flex()
            .debug_selector(|| "tab-bar-toolbar".into())
            .h(ds(TOOLBAR_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .gap(ds(2.))
            .p_1()
            .border_b_1()
            .border_color(theme.border)
            .when(rail, |toolbar| toolbar.justify_center())
            .children(search)
            .children(organization)
            .child(collapse);

        let strip = v_flex()
            .id("group-tab-strip")
            .debug_selector(|| "group-tab-strip".into())
            .min_h_0()
            .flex_1()
            .items_stretch()
            .overflow_y_scroll()
            .py_1()
            .children(body);

        let ring = theme.ring;
        let dragging = self.bar().drag.is_some();
        let on_left_edge = placement == TabPlacement::Right;
        let handle = (!rail).then(|| {
            div()
                .id("tab-bar-resize-handle")
                .debug_selector(|| "tab-bar-resize-handle".into())
                .absolute()
                .top_0()
                .bottom_0()
                .cursor_col_resize()
                .on_mouse_down(MouseButton::Left, cx.listener(Self::start_bar_resize))
                .when(classic, |handle| {
                    let handle = handle.w(ds(RESIZE_HANDLE_WIDTH)).hover(move |style| style.bg(ring));
                    let handle =
                        if on_left_edge { handle.left_0().border_l_1() } else { handle.right_0().border_r_1() };
                    handle.border_color(theme.border).when(dragging, |handle| handle.bg(ring))
                })
                .when(!classic, |handle| {
                    let handle = handle.w(ds(SEPARATED_RESIZE_HANDLE_WIDTH));
                    if on_left_edge {
                        handle.left(ds(-4.))
                    } else {
                        handle.right(ds(-4.))
                    }
                })
        });

        v_flex()
            .id("group-tab-bar")
            .debug_selector(|| "group-tab-bar".into())
            .relative()
            .h_full()
            .w(ds(width))
            .flex_shrink_0()
            .overflow_hidden()
            .bg(theme::toolbar_background(&theme))
            .border_color(theme.border)
            .when(on_left_edge, |bar| bar.border_l_1())
            .when(!on_left_edge, |bar| bar.border_r_1())
            .child(toolbar)
            .child(strip)
            .children(handle)
            .children(popover)
            .children(extras)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::px;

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

    use gpui_kit::{point, Modifiers, MouseButton, TestAppContext};

    use super::*;
    use crate::settings::editor::EditorSettingsView;
    use crate::workspace::tests::setup;

    #[test]
    fn rail_and_icons_follow_vue() {
        assert_eq!(rail_width(false), 56.);
        assert_eq!(rail_width(true), 72.);
        // `tabBarCollapseIcon`: left expanded points left, collapsed right; right is the reverse.
        assert_eq!(collapse_icon(TabPlacement::Left, false), IconName::ChevronsLeft);
        assert_eq!(collapse_icon(TabPlacement::Left, true), IconName::ChevronsRight);
        assert_eq!(collapse_icon(TabPlacement::Right, false), IconName::ChevronsRight);
        assert_eq!(collapse_icon(TabPlacement::Right, true), IconName::ChevronsLeft);
        assert_eq!(handle_edge(TabPlacement::Left), PanelEdge::Right);
        assert_eq!(handle_edge(TabPlacement::Right), PanelEdge::Left);
    }

    fn place(cx: &mut gpui_kit::VisualTestContext, placement: &str) {
        let placement = placement.to_string();
        cx.update(|_, cx| {
            cx.update_global::<EditorSettingsView, _>(|view, _| view.set_raw("tabPlacement", placement.into()))
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn vertical_left_right_width_search_collapse_resize_persist(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_query_tab(target(), None, None, window, cx))
        });
        cx.run_until_parked();

        // Left: a 240 px column before the content, the toolbar `h-9`, a search box.
        place(&mut cx, "left");
        let bar = cx.debug_bounds("group-tab-bar").expect("vertical bar");
        let main = cx.debug_bounds("main-pane").expect("main pane");
        assert!((f32::from(bar.size.width) - 240.).abs() <= 1., "w-60");
        assert!((f32::from(bar.origin.x) - f32::from(main.origin.x)).abs() <= 2., "left of the content");
        let toolbar = cx.debug_bounds("tab-bar-toolbar").unwrap();
        assert!((f32::from(toolbar.size.height) - 36.).abs() <= 1.);
        assert!(cx.debug_bounds("tab-bar-search").is_some());
        assert!(cx.debug_bounds("tabs-organization").is_some());
        let pill_id = cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs()[0].id.clone());
        let pill = cx.debug_bounds(leak(format!("tab-pill-{pill_id}"))).unwrap();
        assert!((f32::from(pill.size.height) - 32.).abs() <= 1., "h-8 pills");

        // Right: the column sits after the content.
        place(&mut cx, "right");
        let bar = cx.debug_bounds("group-tab-bar").unwrap();
        assert!(f32::from(bar.origin.x) > f32::from(main.origin.x) + f32::from(main.size.width) / 2.);

        // The search filters the strip by title.
        let search = cx.update(|_, cx| workspace.read(cx).editor_group.read(cx).search_input().cloned()).unwrap();
        cx.update(|window, cx| search.update(cx, |input, cx| input.set_value("no such tab", window, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds(leak(format!("tab-pill-{pill_id}"))).is_none(), "filtered out");
        cx.update(|window, cx| search.update(cx, |input, cx| input.set_value("", window, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds(leak(format!("tab-pill-{pill_id}"))).is_some());

        // Resize: dragging the handle of the right bar to the left widens it (180..800), and a
        // release saves the width.
        let handle = cx.debug_bounds("tab-bar-resize-handle").expect("resize handle");
        cx.simulate_mouse_down(handle.center(), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(
            point(handle.center().x - px(60.), handle.center().y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.simulate_mouse_up(
            point(handle.center().x - px(60.), handle.center().y),
            MouseButton::Left,
            Modifiers::none(),
        );
        cx.run_until_parked();
        let saved = cx.update(|_, cx| cx.global::<SettingsStore>().get(TAB_BAR_WIDTH));
        assert!((saved - 300.).abs() <= 2., "240 + 60, got {saved}");

        // Collapse: the rail is 56 px, the search is gone, and the choice is stored.
        let toggle = cx.debug_bounds("tab-bar-collapse").unwrap();
        cx.simulate_click(toggle.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| cx.global::<SettingsStore>().get(TAB_BAR_COLLAPSED)));
        let bar = cx.debug_bounds("group-tab-bar").unwrap();
        assert!((f32::from(bar.size.width) - 56.).abs() <= 1.);
        assert!(cx.debug_bounds("tab-bar-search").is_none());
        let pill = cx.debug_bounds(leak(format!("tab-pill-{pill_id}"))).unwrap();
        assert!((f32::from(pill.size.width) - 40.).abs() <= 1., "40 px icon pills");
        assert!(cx.debug_bounds(leak(format!("tab-title-{pill_id}"))).is_none(), "icon only");
    }
}
