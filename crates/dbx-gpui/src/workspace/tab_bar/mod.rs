//! Group tab strip, all placements (`EditorGroupTabBar.vue` + `appTabBar.css`), in both `appLayout`
//! modes: top / bottom (one row, two fixed rows, or wrapped rows) and the [`vertical`] bar. Grouping,
//! sorting and group headers are [`group_header`]; the organisation popover is [`organization`].
//!
//! Both: `--dbx-chrome` background (`globals.css` `.app-tab-bar`, unlayered,
//! beats `bg-muted` / `bg-background`); the tab-organization button
//! (`.tab-organization-button`: 28 px, 4 px margins, ListFilter 16 px; its
//! popover is [`organization`]); pills `px-2 gap-1 text-xs` with a 0.5 px border
//! `color-mix(foreground 14%, border)` (hover 28%, active 42%), inactive text
//! `foreground/70`, hover `color-mix(foreground 8%, transparent)`; a tail
//! window drag region.
//!
//! Classic: strip `h-9`, no bottom border; pills `h-full font-medium`; the
//! active regular pill gets `color-mix(foreground 18%, background)` and an
//! inset 2 px `foreground 72%` bottom indicator with only its bottom border
//! kept; the active settings pseudo-tab a 2 px `--ring` indicator.
//!
//! Separated: the bar has `border-b`; row `h-10 px-2 items-center`; pills
//! `h-7 rounded-md`, 4 px apart (`column-gap`), weight 400 unless active
//! (`font-medium`). Active regular: `tabColorStyle` (see [`pill`]); active
//! settings: the 42% border.
//!
//! The regular pills come from the tab store (P2.7, [`pill::render_pill`]); the
//! settings pseudo-tab follows them in the focused group (`TB:138`).

pub mod drag;
pub mod group_header;
pub mod menu;
pub mod organization;
pub mod overflow;
pub mod pill;
pub mod vertical;

use crate::workspace::metrics::{ds, ds_px_cx, rem_px};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, px, rgb, svg, AnyElement, App, BoxShadow, ClickEvent, Context,
    EntityId, FontWeight, Global, Hsla, MouseButton, MouseDownEvent, Pixels, Point, Rgba, WindowControlArea,
};
use serde_json::Value;

use super::editor_group::{EditorGroup, EditorGroupEvent};
use super::metrics::{SEPARATED_TAB_BAR_HEIGHT, SEPARATED_TAB_PILL_HEIGHT, TAB_BAR_HEIGHT};
use super::{is_classic, with_tooltip};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::settings::editor::EditorSettingsView;
use crate::settings::editor::TabPlacement;
use crate::sidebar::layout::SidebarLayout;
use crate::tabs::model::TabId;
use crate::tabs::organize::Section;
use crate::tabs::presentation::connection_group_path;
use crate::theme::{self, mix, with_opacity, DbxTheme};
use group_header::{render_header, BarKind, SectionModel, StripItem};
use organization::TabSettings;
use pill::{
    pill_model, render_pill, GroupPill, PillLayout, PillModel, COLLAPSED_PILL_SIZE, VERTICAL_GROUP_INSET,
    VERTICAL_PILL_HEIGHT,
};
use vertical::bar_collapsed;

/// Settings pseudo-tab icon: `text-sky-600 dark:text-sky-400`.
fn settings_icon_color(dark: bool) -> Rgba {
    if dark {
        rgb(0x00bcff)
    } else {
        rgb(0x0084d1)
    }
}

fn inset_bottom(color: Rgba, cx: &gpui_kit::App) -> BoxShadow {
    BoxShadow {
        color: Hsla::from(color),
        offset: point(px(0.), ds_px_cx(-2., cx)),
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: true,
    }
}

/// The pills of `group`'s tabs, in group order. `special_active`: a special page is in front, so
/// no regular tab is active (`isTabActive`).
pub(super) fn pill_models(group: &EditorGroup, special_active: bool, cx: &App) -> Vec<PillModel> {
    let classic = is_classic(cx);
    let compact = cx.try_global::<EditorSettingsView>().is_some_and(EditorSettingsView::compact_tab_title);
    let workspace = group.workspace().upgrade();
    let workspace = workspace.as_ref().map(|workspace| workspace.read(cx));
    let layout = workspace.map(|workspace| SidebarLayout::from_value(workspace.sidebar_layout_value()));
    let store = group.store().read(cx);
    let Some(state) = store.groups().iter().find(|state| state.id == group.group_id()) else { return Vec::new() };
    let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
    state
        .tab_ids
        .iter()
        .filter_map(|id| store.tab(id))
        .map(|tab| {
            // `getConfig(connectionId)`; a surface on an unsaved connection (the fixture) brings its own.
            let own = workspace
                .filter(|workspace| workspace.saved_connection(&tab.connection_id).is_none())
                .and_then(|workspace| workspace.content(&tab.id))
                .and_then(|content| content.query().and_then(|surface| surface.read(cx).connection(cx)));
            let connection =
                workspace.and_then(|workspace| workspace.saved_connection(&tab.connection_id)).or(own.as_ref());
            let path = layout
                .as_ref()
                .and_then(|layout| connection_group_path(layout, &tab.connection_id))
                .map(|path| path.join(" / "));
            let active = !special_active && state.active_tab_id.as_deref() == Some(tab.id.as_str());
            pill_model(tab, connection, path.as_deref(), active, classic, compact, store.is_dirty(&tab.id), &translate)
        })
        .collect()
}

/// The settings pseudo-tab (`specialPageTabClass` / `specialPageTabStyle`, `TB:145-159`).
fn settings_pill(active: bool, kind: BarKind, theme: &DbxTheme, cx: &mut Context<EditorGroup>) -> AnyElement {
    let (classic, vertical) = (kind.classic && !kind.vertical, kind.vertical);
    let foreground = theme.foreground;
    let pill_border = mix(foreground, theme.border, 0.14);
    let hover_border = mix(foreground, theme.border, 0.28);
    let active_border = mix(foreground, theme.border, 0.42);
    let hover_bg = with_opacity(foreground, 0.08);
    let close_hover = with_opacity(theme.muted_foreground, 0.2);
    let accent = theme.accent;
    let pill = h_flex()
        .id("tab-pill-settings")
        .debug_selector(|| "tab-pill-settings".into())
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .px_2()
        .text_size(ds(12.))
        .line_height(ds(16.))
        .when(classic, |pill| match kind.wrap {
            true => pill.h(ds(32.)).font_weight(FontWeight::MEDIUM),
            false => pill.h_full().font_weight(FontWeight::MEDIUM),
        })
        .when(!classic && !vertical, |pill| {
            pill.h(ds(SEPARATED_TAB_PILL_HEIGHT))
                .rounded(theme.radius_md)
                .border(ds(0.5))
                .when(active, |pill| pill.font_weight(FontWeight::MEDIUM))
        })
        // Vertical: `h-8 w-full rounded-md border`, the active one `border-ring` on `--accent`.
        .when(vertical, |pill| {
            pill.h(ds(VERTICAL_PILL_HEIGHT))
                .w_full()
                .rounded(theme.radius_md)
                .border(ds(0.5))
                .when(active, |pill| pill.font_weight(FontWeight::MEDIUM).bg(accent).border_color(theme.ring))
                .when(!active, |pill| pill.border_color(gpui_kit::rgba(0x00000000)))
        })
        .when(!active && !vertical, |pill| {
            pill.when(classic, |pill| pill.border(ds(0.5)))
                .border_color(pill_border)
                .text_color(with_opacity(foreground, 0.7))
                .hover(move |style| {
                    style.bg(hover_bg).border_color(hover_border).text_color(with_opacity(foreground, 0.9))
                })
        })
        .when(!active && vertical, |pill| {
            pill.text_color(with_opacity(foreground, 0.7))
                .hover(move |style| style.text_color(with_opacity(foreground, 0.9)))
        })
        // Classic single-row active pill: no top/side outline, only the `--ring` indicator.
        .when(active && classic, |pill| {
            pill.border_b(ds(0.5))
                .border_color(active_border)
                .text_color(foreground)
                .shadow(vec![inset_bottom(theme.ring, cx)])
        })
        .when(active && !classic && !vertical, |pill| pill.text_color(foreground).border_color(active_border))
        .when(active && vertical, |pill| pill.text_color(foreground))
        .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
            // macOS Ctrl+click opens the context menu instead (`App.vue`).
            if !(cfg!(target_os = "macos") && event.modifiers().control) {
                cx.emit(EditorGroupEvent::ActivateSettings);
            }
        }))
        .on_mouse_down(MouseButton::Middle, cx.listener(move |_, _, _, cx| cx.emit(EditorGroupEvent::CloseSettings)))
        // Special-page tab menu (`getSpecialPageTabMenuItems`).
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|_, event: &MouseDownEvent, _, cx| open_special_tab_menu(event.position, cx)),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, event: &MouseDownEvent, _, cx| {
                if cfg!(target_os = "macos") && event.modifiers.control {
                    cx.stop_propagation();
                    open_special_tab_menu(event.position, cx);
                }
            }),
        )
        .child(
            svg()
                .path(IconName::Settings.path())
                .size(ds(14.))
                .flex_shrink_0()
                .text_color(settings_icon_color(theme.dark)),
        );
    if kind.rail {
        return pill.size(ds(COLLAPSED_PILL_SIZE)).justify_center().mx_auto().my(ds(2.)).p_0().into_any_element();
    }
    let close = div()
        .id("tab-close-settings")
        .debug_selector(|| "tab-close-settings".into())
        .flex_shrink_0()
        .p(ds(2.))
        .rounded(theme.radius_sm)
        .hover(move |style| style.bg(close_hover))
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.stop_propagation();
            cx.emit(EditorGroupEvent::CloseSettings);
        }))
        .child(svg().path(IconName::X.path()).size(ds(12.)).text_color(with_opacity(foreground, 0.7)));
    pill.child(div().min_w_0().flex_1().truncate().child(t(cx, "settings.title")))
        .child(with_tooltip(close, true, t(cx, "common.close")))
        .into_any_element()
}

/// The elements of one section: group headers and pills (collapsed groups draw no pills), then the
/// settings pseudo-tab at the end of the regular section.
fn section_elements(
    section: &SectionModel,
    special: Option<bool>,
    kind: BarKind,
    rename: Option<&(TabId, gpui_kit::Entity<gpui_kit::component::input::InputState>)>,
    theme: &DbxTheme,
    cx: &mut Context<EditorGroup>,
) -> Vec<AnyElement> {
    let mut out = Vec::new();
    for item in &section.items {
        match item {
            StripItem::Header(header) => out.push(render_header(header, kind, theme, cx)),
            StripItem::Tab(tab) => {
                if tab.group.as_ref().is_some_and(|group| group.hidden) {
                    continue;
                }
                let layout = PillLayout {
                    vertical: kind.vertical,
                    collapsed: kind.rail,
                    classic_height: (kind.wrap && kind.classic).then_some(32.),
                    group: tab.group.as_ref().map(|group| GroupPill {
                        colour: group.colour,
                        first: group.first,
                        last: group.last,
                    }),
                    bottom: kind.bottom,
                };
                let input = rename.filter(|(id, _)| *id == tab.model.id).map(|(_, input)| input);
                let pill = render_pill(&tab.model, kind.classic, layout, input, theme, cx);
                out.push(if kind.vertical {
                    // `.vertical-tab-layout .tab-group-tab`: the cluster's left inset.
                    div()
                        .w_full()
                        .when(layout.group.is_some() && !kind.rail, |wrap| wrap.pl(ds(VERTICAL_GROUP_INSET)).pr(ds(4.)))
                        .when(kind.rail, |wrap| wrap.flex().justify_center())
                        .child(pill)
                        .into_any_element()
                } else {
                    pill
                });
            }
        }
    }
    if let (Some(active), Section::Regular) = (special, section.section) {
        out.push(settings_pill(active, kind, theme, cx));
    }
    out
}

/// A horizontal row of elements: scrolling (single row or fixed rows) or wrapping.
fn horizontal_row(
    id: &'static str,
    elements: Vec<AnyElement>,
    kind: BarKind,
    scroll: Option<&gpui_kit::ScrollHandle>,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let row = h_flex().id(id).debug_selector(move || id.to_string());
    match (kind.wrap, scroll) {
        // `.wrap-mode`: rows wrap and the bar grows. Classic `row-gap: 0.25rem`, separated `0.375rem`.
        (true, _) => row
            .w_full()
            .min_w_0()
            .flex_wrap()
            .items_start()
            .gap_y(ds(if kind.classic { 4. } else { 6. }))
            .when(!kind.classic, |row| row.py(ds(6.)).gap_x(px(0.)))
            .children(elements),
        (false, scroll) => row
            .size_full()
            .overflow_x_scroll()
            .when_some(scroll, |row, scroll| row.track_scroll(scroll))
            .when(kind.classic, |row| row.items_stretch())
            // Separated: `items-center gap-0 py-1.5`, `column-gap: 4px` between pills (ungrouped).
            .when(!kind.classic, |row| row.items_center().gap_1())
            .children(elements),
    }
}

/// The bar placement the settings ask for.
pub(super) fn placement(cx: &App) -> TabPlacement {
    TabSettings::read(cx).placement
}

/// The group's bar: the horizontal strip, or the vertical column.
pub(super) fn render(
    group: &mut EditorGroup,
    special: Option<bool>,
    window: &mut gpui_kit::Window,
    cx: &mut Context<EditorGroup>,
) -> AnyElement {
    group.ensure_bar_events(window, cx);
    let theme = DbxTheme::get(cx);
    let classic = is_classic(cx);
    let compact = cx.try_global::<EditorSettingsView>().is_some_and(EditorSettingsView::compact_tab_title);
    let tabs = TabSettings::read(cx);
    let vertical = tabs.vertical();
    let rail = vertical && bar_collapsed(cx);
    let kind =
        BarKind { vertical, rail, wrap: tabs.wrap_layout(), classic, bottom: tabs.placement == TabPlacement::Bottom };

    // The search box exists only in the vertical toolbar, and a collapse or a switch back to a
    // horizontal bar clears it (`TB:316-321`, `:1353-1355`).
    if vertical {
        group.ensure_search(window, cx);
    }
    if !vertical || rail {
        group.clear_search(window, cx);
    }
    let search = if vertical && !rail { group.search_query(cx) } else { String::new() };

    let models = pill_models(group, special == Some(true), cx);
    // `watch(activeTabId)`: a tab that just became active reveals its group.
    let active = group.active_tab_id(cx);
    let expand_for = (active != group.bar().last_active).then(|| active.clone()).flatten();
    let strip = group.build_strip(&models, &tabs, special.is_some(), &search, expand_for.as_ref(), cx);
    if active != group.bar().last_active {
        group.bar_mut().last_active = active;
        if let Some(id) = &strip.expand {
            group.bar_mut().collapsed.remove(id);
        }
    }
    let overflowing = group.overflow().overflowing() && !models.is_empty() && !kind.wrap && !vertical;
    let rename = group.renaming();
    let compact_title = compact;

    if vertical {
        let has_count = strip.headers().any(|header| header.collapsed);
        let mut body: Vec<AnyElement> = Vec::new();
        for section in &strip.sections {
            body.extend(section_elements(section, special, kind, rename.as_ref(), &theme, cx));
        }
        let extras =
            vec![group.tab_menu_entity().clone().into_any_element(), group.bar().group_menu.clone().into_any_element()]
                .into_iter()
                .chain(
                    special
                        .is_some()
                        .then(|| render_special_tab_menu(compact_title, &theme, cx))
                        .flatten()
                        .map(IntoElement::into_any_element),
                )
                .collect();
        return group.render_vertical_bar(&tabs, body, rail, has_count, extras, window, cx);
    }

    let fixed_rows = strip.fixed_rows;
    let mut rows: Vec<AnyElement> = Vec::new();
    let handle = group.overflow().scroll_handle().clone();
    let scroller = if fixed_rows && !kind.wrap {
        // `.horizontal-fixed-tabs`: the two sections stack in 36 px rows, each scrolling on its own.
        let mut stacked = Vec::new();
        for (index, section) in strip.sections.iter().enumerate() {
            let elements = section_elements(section, special, kind, rename.as_ref(), &theme, cx);
            let id = if section.section == Section::Fixed { "group-tab-row-fixed" } else { "group-tab-row-regular" };
            let row = horizontal_row(id, elements, kind, (index == 0).then_some(&handle))
                .h(ds(TAB_BAR_HEIGHT))
                .w_full()
                .flex_shrink_0();
            stacked.push(row.into_any_element());
        }
        rows.extend(stacked);
        v_flex().id("group-tab-strip").size_full().min_w_0().children(rows).into_any_element()
    } else if kind.wrap {
        for section in &strip.sections {
            let id = if section.section == Section::Fixed { "group-tab-row-fixed" } else { "group-tab-row-regular" };
            let elements = section_elements(section, special, kind, rename.as_ref(), &theme, cx);
            rows.push(horizontal_row(id, elements, kind, None).into_any_element());
        }
        v_flex()
            .id("group-tab-strip")
            .debug_selector(|| "group-tab-strip".into())
            .w_full()
            .min_w_0()
            .gap_y(ds(if classic { 4. } else { 6. }))
            .children(rows)
            .into_any_element()
    } else {
        let mut elements = Vec::new();
        for section in &strip.sections {
            elements.extend(section_elements(section, special, kind, rename.as_ref(), &theme, cx));
        }
        // `tabTailDragRegionClass`: `min-w-8 flex-1`, or a 1 px spacer next to the overflow control.
        let tail = div()
            .min_w(ds(if overflowing { 1. } else { 32. }))
            .when(overflowing, |tail| tail.flex_none())
            .when(!overflowing, |tail| tail.flex_1())
            .self_stretch()
            .window_control_area(WindowControlArea::Drag);
        horizontal_row("group-tab-strip", elements, kind, Some(&handle)).child(tail).into_any_element()
    };

    let strip_element = if kind.wrap {
        div().relative().min_w_0().flex_1().child(scroller).into_any_element()
    } else {
        let scrollbar = (!fixed_rows).then(|| group.render_scrollbar(&theme, cx)).flatten();
        // `.has-tab-overflow-control .app-tab-strip { padding-inline-end: 2.125rem }`.
        group
            .strip_frame(cx)
            .when(overflowing, |strip| strip.pr(ds(overflow::CONTROL_WIDTH)))
            .child(scroller)
            .children(scrollbar)
            .into_any_element()
    };
    let control = (!kind.wrap).then(|| group.render_overflow_control(&models, &theme, window, cx)).flatten();
    let organization = group.render_org_trigger(false, &theme, cx);
    let popover = group.render_org_popover(false, &theme, window, cx);

    // Height: classic `h-9`; separated `h-10` rows plus `border-b` / `border-t`; two fixed rows
    // `4.5rem`; wrapped rows grow the bar (`.tab-wrap-mode`).
    let row_height = if fixed_rows && !kind.wrap {
        Some(TAB_BAR_HEIGHT * 2. - if classic { 0. } else { 1. })
    } else if kind.wrap {
        None
    } else if classic {
        Some(TAB_BAR_HEIGHT)
    } else {
        Some(SEPARATED_TAB_BAR_HEIGHT)
    };
    h_flex()
        .id("group-tab-bar")
        .debug_selector(|| "group-tab-bar".into())
        .w_full()
        .flex_shrink_0()
        .when(!kind.wrap, |bar| bar.overflow_hidden())
        .bg(theme::toolbar_background(&theme))
        .when(classic && !kind.wrap, |bar| bar.h(ds(if fixed_rows { TAB_BAR_HEIGHT * 2. } else { TAB_BAR_HEIGHT })))
        .when(classic, |bar| bar.items_stretch())
        .when(!classic, |bar| {
            bar.border_color(theme.border)
                .when(!kind.bottom, |bar| bar.border_b_1())
                .when(kind.bottom, |bar| bar.border_t_1())
        })
        .child(
            h_flex()
                .debug_selector(|| "group-tab-row".into())
                .relative()
                .w_full()
                .min_w_0()
                .when(kind.wrap, |row| row.items_start())
                .when(!kind.wrap && classic, |row| row.items_stretch())
                .when(!kind.wrap && !classic, |row| row.items_center().px_2())
                .when_some(row_height, |row, height| row.h(ds(height)))
                .when(kind.wrap && !classic, |row| row.px_2())
                .child(organization)
                .child(strip_element)
                .children(control),
        )
        .children(popover)
        .child(group.tab_menu_entity().clone())
        .child(group.bar().group_menu.clone())
        .children(special.is_some().then(|| render_special_tab_menu(compact_title, &theme, cx)).flatten())
        .into_any_element()
}

/// An entry of the special-page tab menu (`getSpecialPageTabMenuItems`,
/// `EditorGroupTabBar.vue:195-209`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecialTabMenuItem {
    ToggleCompactTitles,
    Separator,
    CloseTab,
    CloseOtherTabs,
    CloseAllTabs,
}

impl SpecialTabMenuItem {
    fn id(self) -> &'static str {
        match self {
            SpecialTabMenuItem::ToggleCompactTitles => "toggle-compact",
            SpecialTabMenuItem::Separator => "separator",
            SpecialTabMenuItem::CloseTab => "close-tab",
            SpecialTabMenuItem::CloseOtherTabs => "close-other-tabs",
            SpecialTabMenuItem::CloseAllTabs => "close-all-tabs",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecialTabMenuEntry {
    pub item: SpecialTabMenuItem,
    /// Vue i18n key ("" for the separator).
    pub label_key: &'static str,
    pub icon: Option<IconName>,
    pub disabled: bool,
    /// `variant: "destructive"`.
    pub destructive: bool,
}

/// `getSpecialPageTabMenuItems(surface)`. `other_special_open`: the other
/// special page (the driver store for the settings tab) is open, which is
/// what "Close Other Tabs" closes. "Close All Tabs" closes this page only.
pub fn special_tab_menu(compact: bool, other_special_open: bool) -> Vec<SpecialTabMenuEntry> {
    let entry =
        |item, label_key, icon| SpecialTabMenuEntry { item, label_key, icon, disabled: false, destructive: false };
    let toggle = if compact {
        entry(SpecialTabMenuItem::ToggleCompactTitles, "contextMenu.fullTabTitle", Some(IconName::Maximize2))
    } else {
        entry(SpecialTabMenuItem::ToggleCompactTitles, "contextMenu.compactTabTitle", Some(IconName::Minimize2))
    };
    vec![
        toggle,
        entry(SpecialTabMenuItem::Separator, "", None),
        entry(SpecialTabMenuItem::CloseTab, "contextMenu.closeTab", Some(IconName::X)),
        SpecialTabMenuEntry {
            disabled: !other_special_open,
            ..entry(SpecialTabMenuItem::CloseOtherTabs, "contextMenu.closeOtherTabs", Some(IconName::X))
        },
        SpecialTabMenuEntry {
            destructive: true,
            ..entry(SpecialTabMenuItem::CloseAllTabs, "contextMenu.closeAllTabs", Some(IconName::X))
        },
    ]
}

/// The open context menu: the group that owns it and the pointer position.
/// One context menu is open app-wide (`registerGlobalContextMenu`).
struct OpenTabMenu(Option<(EntityId, Point<Pixels>)>);

impl Global for OpenTabMenu {}

fn open_special_tab_menu(position: Point<Pixels>, cx: &mut Context<EditorGroup>) {
    cx.set_global(OpenTabMenu(Some((cx.entity_id(), position))));
    cx.notify();
}

fn close_special_tab_menu(cx: &mut Context<EditorGroup>) {
    cx.set_global(OpenTabMenu(None));
    cx.notify();
}

/// `CustomContextMenu` closes on any non-modifier keydown (capture phase,
/// before the key's own action), so e.g. `Mod+W` never leaves it open.
pub(super) fn init(cx: &mut App) {
    cx.intercept_keystrokes(|event, window, cx| {
        let open = cx.try_global::<OpenTabMenu>().is_some_and(|menu| menu.0.is_some());
        if open && !event.keystroke.is_modifier_key() {
            cx.set_global(OpenTabMenu(None));
            window.refresh();
        }
    })
    .detach();
}

/// `settingsStore.updateEditorSettingsAndPersist({ compactTabTitle })`: updates the global and saves
/// the editor settings; a failure toasts `tabs.settingsSaveFailed`.
fn set_compact_tab_title(compact: bool, cx: &mut App) {
    organization::persist_tab_preferences(vec![("compactTabTitle", Value::Bool(compact))], |_, _| {}, cx);
}

/// `CustomContextMenu.vue`: `bg-popover text-popover-foreground min-w-40
/// rounded-md p-1 ring-1 ring-foreground/10 shadow-lg` at the pointer, kept
/// 8 px inside the window; items `gap-2 rounded-md px-2 py-1 text-[13px]
/// leading-4` with a 16 px icon slot, hover `bg-accent`, destructive
/// `text-destructive` (hover `bg-destructive/10`), disabled at 50% opacity;
/// separators `-mx-1 my-1 px-1` around an `h-px bg-border/70` line. A left
/// press outside closes it (and still reaches its target, as Vue's capture
/// listener does not stop it).
fn render_special_tab_menu(compact: bool, theme: &DbxTheme, cx: &mut Context<EditorGroup>) -> Option<impl IntoElement> {
    let position = match cx.try_global::<OpenTabMenu>() {
        Some(OpenTabMenu(Some((owner, position)))) if *owner == cx.entity_id() => *position,
        _ => return None,
    };
    // The driver store page is not built, so it is never open.
    let entries = special_tab_menu(compact, false);
    let foreground = theme.foreground;
    let accent = theme.accent;
    let accent_foreground = theme.accent_foreground;
    let destructive = theme.destructive;
    let rows =
        entries.into_iter().map(|entry| {
            let item = entry.item;
            if item == SpecialTabMenuItem::Separator {
                return div()
                    .mx(ds(-4.))
                    .my_1()
                    .px_1()
                    .child(div().h(ds(1.)).w_full().bg(with_opacity(theme.border, 0.7)))
                    .into_any_element();
            }
            let icon = entry.icon.map(|icon| svg().path(icon.path()).size(ds(16.)));
            h_flex()
                .id(item.id())
                .debug_selector(move || format!("special-tab-menu-{}", item.id()))
                .w_full()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(theme.radius_md)
                .text_size(ds(13.))
                .line_height(ds(16.))
                .when(entry.destructive, |row| row.text_color(destructive))
                .when(entry.disabled, |row| row.opacity(0.5))
                .when(!entry.disabled && entry.destructive, |row| {
                    row.hover(move |style| style.bg(with_opacity(destructive, 0.1)).text_color(destructive))
                })
                .when(!entry.disabled && !entry.destructive, |row| {
                    row.hover(move |style| style.bg(accent).text_color(accent_foreground))
                })
                .when(!entry.disabled, |row| {
                    row.on_click(cx.listener(move |_, _, _, cx| {
                        close_special_tab_menu(cx);
                        match item {
                            SpecialTabMenuItem::ToggleCompactTitles => set_compact_tab_title(!compact, cx),
                            SpecialTabMenuItem::CloseTab | SpecialTabMenuItem::CloseAllTabs => {
                                cx.emit(EditorGroupEvent::CloseSettings)
                            }
                            SpecialTabMenuItem::CloseOtherTabs | SpecialTabMenuItem::Separator => {}
                        }
                    }))
                })
                .child(div().size(ds(16.)).flex_shrink_0().flex().items_center().justify_center().children(
                    icon.map(|icon| icon.text_color(if entry.destructive { destructive } else { foreground })),
                ))
                .child(div().flex_1().whitespace_nowrap().child(t(cx, entry.label_key)))
                .into_any_element()
        });
    let rem = rem_px(cx);
    let shadow = |y: f32, blur: f32, spread: f32, color: Hsla| BoxShadow {
        color,
        offset: point(px(0.), ds(y).to_pixels(rem)),
        blur_radius: ds(blur).to_pixels(rem),
        spread_radius: ds(spread).to_pixels(rem),
        inset: false,
    };
    let menu = v_flex()
        .id("special-tab-menu")
        .debug_selector(|| "special-tab-menu".into())
        .occlude()
        .min_w(ds(160.))
        .p_1()
        .rounded(theme.radius_md)
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .shadow(vec![
            // `ring-1 ring-foreground/10`
            shadow(0., 0., 1., Hsla::from(with_opacity(foreground, 0.1))),
            // `shadow-lg`
            shadow(10., 15., -3., Hsla::from(gpui_kit::rgba(0x0000001a))),
            shadow(4., 6., -4., Hsla::from(gpui_kit::rgba(0x0000001a))),
        ])
        .on_mouse_down_out(cx.listener(|_, event: &MouseDownEvent, _, cx| {
            if event.button == MouseButton::Left {
                close_special_tab_menu(cx);
            }
        }))
        .children(rows);
    Some(
        deferred(anchored().position(position).snap_to_window_with_margin(ds_px_cx(8., cx)).child(menu))
            .with_priority(1),
    )
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Modifiers, TestAppContext};
    use serde_json::Value;

    use super::*;
    use crate::i18n::{I18n, Locale};
    use crate::services::{self, Services};
    use crate::workspace::tests::setup;

    const CRATE: &str = env!("CARGO_MANIFEST_DIR");

    /// The "special-page tab menu (Settings / Driver Store):" clause of the
    /// `EditorGroupTabBar.vue` entry in `docs/gpui/inventory/shell.md`.
    fn inventory_special_tab_menu() -> Vec<String> {
        let text = std::fs::read_to_string(format!("{CRATE}/../../docs/gpui/inventory/shell.md")).unwrap();
        let entry = text.split("### components/layout/EditorGroupTabBar.vue").nth(1).expect("EditorGroupTabBar entry");
        let line = entry.lines().find(|line| line.starts_with("- Context menu:")).expect("Context menu line");
        let clause =
            line.split("special-page tab menu (Settings / Driver Store):").nth(1).expect("special-page clause");
        clause.trim().trim_end_matches('.').split(", ").map(str::to_string).collect()
    }

    fn english(key: &str) -> String {
        I18n::new(Locale::En).lookup(key).unwrap_or_else(|| panic!("{key} missing from en.json")).to_string()
    }

    fn labels(entries: &[SpecialTabMenuEntry]) -> Vec<String> {
        entries.iter().filter(|e| e.item != SpecialTabMenuItem::Separator).map(|e| english(e.label_key)).collect()
    }

    #[test]
    fn special_tab_menu_matches_inventory() {
        let shortened = labels(&special_tab_menu(false, false));
        let full = labels(&special_tab_menu(true, false));
        // The first entry is "Show Full Tab Titles" while titles are shortened, else "Shorten Tab Titles".
        let mut actual = vec![format!("{} / {}", full[0], shortened[0])];
        actual.extend(shortened[1..].iter().cloned());
        assert_eq!(full[1..], shortened[1..]);
        assert_eq!(actual, inventory_special_tab_menu());
    }

    /// `EditorGroupTabBar.vue:195-209`: a separator after the title toggle
    /// (Minimize2 / Maximize2 icon), X icons, "Close Other Tabs" disabled unless
    /// the other special page (driver store) is open, "Close All Tabs" destructive.
    #[test]
    fn special_tab_menu_layout_matches_vue() {
        use SpecialTabMenuItem::*;
        let menu = special_tab_menu(false, false);
        let items: Vec<_> = menu.iter().map(|e| e.item).collect();
        assert_eq!(items, [ToggleCompactTitles, Separator, CloseTab, CloseOtherTabs, CloseAllTabs]);
        let keys: Vec<_> = menu.iter().map(|e| e.label_key).collect();
        assert_eq!(
            keys,
            [
                "contextMenu.compactTabTitle",
                "",
                "contextMenu.closeTab",
                "contextMenu.closeOtherTabs",
                "contextMenu.closeAllTabs"
            ]
        );
        let icons: Vec<_> = menu.iter().map(|e| e.icon).collect();
        let x = Some(IconName::X);
        assert_eq!(icons, [Some(IconName::Minimize2), None, x, x, x]);
        assert_eq!(special_tab_menu(true, false)[0].icon, Some(IconName::Maximize2));
        assert_eq!(special_tab_menu(true, false)[0].label_key, "contextMenu.fullTabTitle");
        let disabled: Vec<_> = menu.iter().map(|e| e.disabled).collect();
        assert_eq!(disabled, [false, false, false, true, false]);
        assert!(!special_tab_menu(false, true)[3].disabled);
        let destructive: Vec<_> = menu.iter().map(|e| e.destructive).collect();
        assert_eq!(destructive, [false, false, false, false, true]);
    }

    fn stored_compact(cx: &mut gpui_kit::VisualTestContext) -> Option<Value> {
        let storage = cx.update(|_, cx| cx.global::<Services>().storage.clone());
        let stored = services::runtime().unwrap().block_on(storage.load_editor_settings()).unwrap();
        stored.and_then(|value| value.get("compactTabTitle").cloned())
    }

    #[gpui_kit::test]
    fn settings_tab_menu_toggles_titles_and_closes(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.open_settings(cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("special-tab-menu").is_none());

        let pill = cx.debug_bounds("tab-pill-settings").expect("settings pill");
        cx.simulate_mouse_down(pill.center(), MouseButton::Right, Modifiers::none());
        cx.simulate_mouse_up(pill.center(), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        let menu = cx.debug_bounds("special-tab-menu").expect("menu opens on right click");
        // Opened at the pointer (`clientX` / `clientY`).
        // (Layout rounds to whole pixels.)
        assert!((menu.origin.x - pill.center().x).abs() <= px(1.) && (menu.origin.y - pill.center().y).abs() <= px(1.));

        let toggle = cx.debug_bounds("special-tab-menu-toggle-compact").expect("toggle entry");
        cx.simulate_click(toggle.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("special-tab-menu").is_none(), "an action closes the menu");
        assert!(cx.update(|_, cx| cx.global::<EditorSettingsView>().compact_tab_title()));
        // The save runs on the runtime; wait for it.
        for _ in 0..50 {
            if stored_compact(&mut cx).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(stored_compact(&mut cx), Some(Value::Bool(true)));

        // Disabled "Close Other Tabs" does nothing and keeps the menu open.
        cx.simulate_mouse_down(pill.center(), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        let other = cx.debug_bounds("special-tab-menu-close-other-tabs").expect("close other entry");
        cx.simulate_click(other.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("special-tab-menu").is_some());

        // An outside press closes it without acting.
        cx.simulate_click(gpui_kit::point(gpui_kit::px(640.), gpui_kit::px(500.)), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("special-tab-menu").is_none());
        assert!(cx.update(|_, cx| workspace.read(cx).settings_open()));

        // Any key closes it.
        cx.update(|_, cx| crate::workspace::init(cx));
        cx.simulate_mouse_down(pill.center(), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds("special-tab-menu").is_some());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("special-tab-menu").is_none());

        cx.simulate_mouse_down(pill.center(), MouseButton::Right, Modifiers::none());
        cx.run_until_parked();
        let close = cx.debug_bounds("special-tab-menu-close-tab").expect("close entry");
        cx.simulate_click(close.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(!cx.update(|_, cx| workspace.read(cx).settings_open()));
    }

    fn target() -> crate::query::executor::QueryTarget {
        crate::query::executor::QueryTarget {
            connection_id: "c1".into(),
            database: "main".into(),
            schema: None,
            catalog: None,
        }
    }

    fn open_tabs(
        workspace: &gpui_kit::Entity<crate::workspace::Workspace>,
        cx: &mut gpui_kit::VisualTestContext,
        count: usize,
    ) -> Vec<String> {
        for _ in 0..count {
            cx.update(|window, cx| {
                workspace.update(cx, |workspace, cx| workspace.open_query_tab(target(), None, None, window, cx))
            });
        }
        cx.run_until_parked();
        cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().iter().map(|tab| tab.id.clone()).collect())
    }

    fn set(cx: &mut gpui_kit::VisualTestContext, key: &'static str, value: &str) {
        let value = value.to_string();
        cx.update(|_, cx| cx.update_global::<EditorSettingsView, _>(|view, _| view.set_raw(key, value.into())));
        cx.run_until_parked();
        cx.run_until_parked();
    }

    /// `.tab-wrap-mode` (`appTabBar.css:47-58`): the bar's height is auto, so many tabs grow it, and
    /// the overflow control (`showOverflowControl`: `!isWrapLayout`) is gone.
    #[gpui_kit::test]
    fn wrap_layout_grows_and_hides_overflow(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        open_tabs(&workspace, &mut cx, 40);
        // Scroll layout: one 36 px row and an overflow control once the strip scrolls.
        let bar = cx.debug_bounds("group-tab-bar").unwrap();
        assert!((f32::from(bar.size.height) - 36.).abs() <= 1.);
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-overflow-button").is_some(), "40 tabs overflow the strip");

        set(&mut cx, "tabLayout", "wrap");
        let bar = cx.debug_bounds("group-tab-bar").unwrap();
        assert!(f32::from(bar.size.height) > 36. * 1.5, "wrapped rows grow the bar");
        assert!(cx.debug_bounds("tab-overflow-button").is_none(), "no overflow popover in wrap");

        // Vertical placements ignore the wrap layout (`isWrapLayout` is horizontal only).
        set(&mut cx, "tabPlacement", "left");
        let bar = cx.debug_bounds("group-tab-bar").unwrap();
        assert!((f32::from(bar.size.width) - 240.).abs() <= 1.);
    }

    /// Bottom: the bar after the content (`flex-col-reverse`), `border-t` in the separated layout;
    /// with pinned and regular tabs, the fixed row comes first (top puts the regular row first).
    #[gpui_kit::test]
    fn bottom_placement_border_and_order(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let ids = open_tabs(&workspace, &mut cx, 2);
        set(&mut cx, "appLayout", "separated");
        cx.update(|_, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.tab_store().update(cx, |store, cx| {
                    store.toggle_pinned(&ids[0]);
                    cx.notify();
                })
            })
        });
        cx.run_until_parked();
        let rows = |cx: &mut gpui_kit::VisualTestContext| {
            (
                cx.debug_bounds("group-tab-row-fixed").expect("fixed row").origin.y,
                cx.debug_bounds("group-tab-row-regular").expect("regular row").origin.y,
            )
        };
        let (fixed, regular) = rows(&mut cx);
        assert!(regular < fixed, "top: the regular row above the fixed row");
        let bar = cx.debug_bounds("group-tab-bar").unwrap();
        // Two 36 px rows (`4.5rem`) plus the separated bar's `border-b`.
        assert!((f32::from(bar.size.height) - 72.).abs() <= 1.5, "fixed rows are 4.5rem high");

        set(&mut cx, "tabPlacement", "bottom");
        let (fixed, regular) = rows(&mut cx);
        assert!(fixed < regular, "bottom: the fixed row first");
        let bar = cx.debug_bounds("group-tab-bar").unwrap();
        let main = cx.debug_bounds("main-pane").unwrap();
        assert!(
            f32::from(bar.origin.y) > f32::from(main.origin.y) + f32::from(main.size.height) / 2.,
            "the bar sits below the content"
        );
    }

    /// Close Tab Group (`closeTabGroup`, `TB:742-758`): the pane's tabs of the group go through the
    /// unsaved-changes prompt, and the rest stay.
    #[gpui_kit::test]
    fn close_tab_group_closes_its_tabs_via_dirty_prompt(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let ids = open_tabs(&workspace, &mut cx, 2);
        set(&mut cx, "tabGroupMode", "connection");
        // Edit one tab so it needs the prompt.
        let surface = cx
            .update(|_, cx| workspace.read(cx).content(&ids[0]).and_then(|content| content.query().cloned()))
            .unwrap();
        cx.update(|window, cx| surface.update(cx, |surface, cx| surface.set_sql("select 1", window, cx)));
        cx.run_until_parked();

        let group = cx.update(|_, cx| workspace.read(cx).editor_group.clone());
        let first = ids[0].clone();
        cx.update(|_, cx| group.update(cx, |group, cx| group.close_semantic_group(&first, cx)));
        cx.run_until_parked();
        let confirm = cx.update(|_, cx| workspace.read(cx).close_confirm());
        assert!(confirm.is_some(), "the dirty tab asks before closing");
        assert_eq!(cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().len()), 2, "nothing closed yet");
        let discard = cx.debug_bounds("close-confirm-discard").expect("discard button");
        cx.simulate_click(discard.center(), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().len()),
            0,
            "the whole group closed"
        );
    }
}
