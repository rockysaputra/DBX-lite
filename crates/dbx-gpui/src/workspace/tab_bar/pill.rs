//! One regular tab pill (`EditorGroupTabBar.vue:1546-1604`, `appTabBar.css:324-356`).
//!
//! Base `app-tab-pill flex items-center gap-1 px-2 text-xs whitespace-nowrap select-none`;
//! classic `h-full font-medium`, separated `h-7 rounded-md border` (active `font-medium`).
//! Contents, in order:
//! 1. `TabExecutionStatus` around the mode icon (`TabExecutionStatus.vue`): a 14 px spinning
//!    `Loader2`, blue while a query tab runs, amber while it cancels; otherwise the
//!    `TabModeIcon` (14 px) in its `tabIconClass` tone;
//! 2. the `*` marker (`.dirty-tab-marker`) and the title with `dirtyTabTitleStyle`, or the
//!    inline rename input (`TB:1574-1585`);
//! 3. the compact `ReadOnlySessionControl` (`TB:1590`) for a read-only connection;
//! 4. the unpin button for a pinned tab (`TB:1592-1600`);
//! 5. the 12 px close X (`TB:1601-1603`).
//!
//! The colour wash is `tabColorStyle` (`TB:875-886`, [`colour_wash`]); the tooltip is
//! `tabTooltipLines` in a two-column grid (`TB:1606-1611`).

use crate::workspace::metrics::{ds, ds_px_cx};
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{h_flex, tooltip::Tooltip};
use gpui_kit::{
    div, percentage, point, prelude::*, px, rgb, svg, Animation, AnimationExt as _, AnyElement, BoxShadow, ClickEvent,
    Context, ElementId, Entity, FontWeight, Hsla, MouseButton, Rgba, SharedString, Transformation,
};

use crate::i18n::{t, Translate};
use crate::icons::IconName;
use crate::tabs::model::{TabId, TabMode, TabRecord};
use crate::tabs::presentation::{
    colour_wash, database_icon_type, dirty_title_style, display_title, icon_tone, tab_icon, tooltip_lines, IconTone,
    TabCtx, TabIcon, Wash,
};
use crate::theme::{mix, with_opacity, DbxTheme};
use crate::workspace::editor_group::{EditorGroup, EditorGroupEvent};
use crate::workspace::metrics::SEPARATED_TAB_PILL_HEIGHT;

/// `text-xs`.
pub const PILL_TEXT: f32 = 12.;
/// `px-2`.
pub const PILL_PADDING_X: f32 = 8.;
/// `gap-1`.
pub const PILL_GAP: f32 = 4.;
/// `h-3.5 w-3.5`: the mode icon and the spinner.
pub const PILL_ICON: f32 = 14.;
/// `h-3 w-3`: the pin, close and lock glyphs.
pub const PILL_BUTTON_ICON: f32 = 12.;

/// `TabExecutionStatus`'s status: only a query tab that is executing shows one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecStatus {
    Running,
    Cancelling,
}

/// `status` of `TabExecutionStatus.vue:13-16`.
pub fn exec_status(tab: &TabRecord) -> Option<ExecStatus> {
    if tab.mode != TabMode::Query || !tab.activity.is_executing {
        return None;
    }
    Some(if tab.activity.is_cancelling { ExecStatus::Cancelling } else { ExecStatus::Running })
}

/// The spinner colour: `text-amber-600 dark:text-amber-400` while cancelling, else
/// `text-blue-600 dark:text-blue-400` (the same classes as [`IconTone::MissingFile`] and
/// [`IconTone::Default`]).
pub fn exec_status_rgb(status: ExecStatus, dark: bool) -> u32 {
    let tone = match status {
        ExecStatus::Running => IconTone::Default,
        ExecStatus::Cancelling => IconTone::MissingFile,
    };
    tone.rgb(dark).unwrap_or_default()
}

/// Everything one pill draws, computed from the store record (pure, so tests read it).
#[derive(Clone, Debug, PartialEq)]
pub struct PillModel {
    pub id: TabId,
    pub title: String,
    pub icon: TabIcon,
    pub tone: IconTone,
    /// `tabDatabaseIconType` for a `DbIcon`.
    pub icon_type: String,
    pub status: Option<ExecStatus>,
    pub dirty: bool,
    pub pinned: bool,
    /// `ReadOnlySessionControl`'s `persistentlyReadOnly`.
    pub read_only: bool,
    /// `isTabActive`: the group's active tab while no special page is active.
    pub active: bool,
    pub wash: Wash,
    pub tooltip: Vec<(String, String)>,
    /// `canRenameTab`: query tabs only.
    pub renamable: bool,
    pub is_data: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn pill_model(
    tab: &TabRecord,
    connection: Option<&ConnectionConfig>,
    group_path: Option<&str>,
    active: bool,
    classic: bool,
    compact: bool,
    dirty: bool,
    translate: Translate,
) -> PillModel {
    let ctx = TabCtx { tab, connection, group_path };
    PillModel {
        id: tab.id.clone(),
        title: display_title(&ctx, compact, translate),
        icon: tab_icon(&ctx),
        tone: icon_tone(&ctx),
        icon_type: database_icon_type(&ctx),
        status: exec_status(tab),
        dirty,
        pinned: tab.pinned,
        read_only: connection.is_some_and(|connection| connection.read_only),
        active,
        // `connectionColor(tab.connectionId)` (`tabPresentation.ts:35-38`).
        wash: colour_wash(connection.and_then(|connection| connection.color.as_deref()), active, classic),
        tooltip: tooltip_lines(&ctx, translate),
        renamable: tab.mode == TabMode::Query,
        is_data: tab.mode == TabMode::Data,
    }
}

/// The lucide glyph of a [`TabIcon`]; `None` for `DbIcon` (drawn by `DatabaseIcon`).
pub fn icon_name(icon: &TabIcon) -> Option<IconName> {
    Some(match icon {
        TabIcon::AlertTriangle => IconName::TriangleAlert,
        TabIcon::Eye => IconName::Eye,
        TabIcon::Database => IconName::Database,
        TabIcon::DbIcon(_) => return None,
        TabIcon::Table => IconName::Table,
        TabIcon::TableProperties => IconName::TableProperties,
        TabIcon::KeyRound => IconName::KeyRound,
        TabIcon::Gauge => IconName::Gauge,
        TabIcon::ShieldCheck => IconName::ShieldCheck,
        TabIcon::Network => IconName::Network,
        TabIcon::Clock => IconName::Clock,
        TabIcon::UsersRound => IconName::UsersRound,
        TabIcon::PencilRuler => IconName::PencilRuler,
        TabIcon::ScrollText => IconName::ScrollText,
        TabIcon::Braces => IconName::Braces,
        TabIcon::Zap => IconName::Zap,
        TabIcon::ListTree => IconName::ListTree,
        TabIcon::Link2 => IconName::Link2,
        TabIcon::Package => IconName::Package,
        TabIcon::FileCode => IconName::FileCode,
        TabIcon::CalendarClock => IconName::CalendarClock,
        TabIcon::Activity => IconName::Activity,
        // lucide `Code2` is the alias of `CodeXml`.
        TabIcon::Code2 => IconName::CodeXml,
    })
}

/// A [`Wash`] colour: `("foreground", a)` is `color-mix(in srgb, var(--foreground) a, var(--background))`,
/// a hex colour is that colour at alpha `a` (`hexToRgba`).
pub fn wash_color(color: &(String, f32), theme: &DbxTheme) -> Rgba {
    let (value, alpha) = color;
    if value == "foreground" {
        return mix(theme.foreground, theme.background, *alpha);
    }
    let hex = u32::from_str_radix(value.trim_start_matches('#'), 16).unwrap_or(0);
    with_opacity(rgb(hex), *alpha)
}

fn tone_color(tone: IconTone, theme: &DbxTheme) -> Option<Rgba> {
    match tone {
        IconTone::Primary => Some(theme.primary),
        IconTone::None => None,
        tone => tone.rgb(theme.dark).map(rgb),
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

fn selector(prefix: &str, id: &str) -> impl Fn() -> String + 'static {
    let selector = format!("{prefix}-{id}");
    move || selector.clone()
}

fn element_id(prefix: &str, id: &str) -> ElementId {
    ElementId::Name(SharedString::from(format!("{prefix}-{id}")))
}

/// The mode icon or, while the tab executes, the spinner (`TabExecutionStatus`).
pub(super) fn status_or_icon(m: &PillModel, theme: &DbxTheme, cx: &gpui_kit::App) -> AnyElement {
    if let Some(status) = m.status {
        let color = rgb(exec_status_rgb(status, theme.dark));
        return div()
            .debug_selector(selector("tab-status", &m.id))
            .size(ds(PILL_ICON))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(svg().path(IconName::LoaderCircle.path()).size(ds(PILL_ICON)).text_color(color).with_animation(
                element_id("tab-status-spin", &m.id),
                Animation::new(Duration::from_secs(1)).repeat(),
                |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
            ))
            .into_any_element();
    }
    let color = tone_color(m.tone, theme).unwrap_or(theme.foreground);
    let icon = match icon_name(&m.icon) {
        Some(name) => svg().path(name.path()).size(ds(PILL_ICON)).text_color(color).into_any_element(),
        None => crate::database_icon::database_icon(&m.icon_type, ds(PILL_ICON), cx),
    };
    div().debug_selector(selector("tab-icon", &m.id)).flex_shrink_0().child(icon).into_any_element()
}

/// `max-w-xs` of the shared tooltip surface (`TooltipContent.vue`, `w-fit max-w-xs`).
const TOOLTIP_MAX_WIDTH: f32 = 320.;
/// `px-3` of the tooltip surface.
const TOOLTIP_PADDING_X: f32 = 12.;
/// `gap-x-2` of the grid.
const TOOLTIP_GAP_X: f32 = 8.;

/// The width `text` takes on one line at the tooltip's `text-xs`.
fn tooltip_text_width(text: &str, weight: FontWeight, window: &mut gpui_kit::Window) -> gpui_kit::Pixels {
    let style = window.text_style();
    let mut font = style.font();
    font.weight = weight;
    let run = gpui_kit::TextRun {
        len: text.len(),
        font,
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let size = crate::workspace::metrics::ds_px(PILL_TEXT, window);
    window.text_system().shape_line(SharedString::from(text.to_string()), size, &[run], None).width
}

/// The `tabTooltipLines` grid: `grid grid-cols-[auto_minmax(0,1fr)] items-start gap-x-2 text-xs` on
/// the shared tooltip surface; labels `whitespace-nowrap font-medium opacity-70`, values
/// `min-w-0 break-all`.
///
/// GPUI lays a tooltip out at its min-content size, where a `min-w-0` value would shrink to one
/// letter per line. So each value is measured: one that fits in `max-w-xs` stays on one line (the
/// `w-fit` width), a longer one wraps inside the width that is left.
fn tooltip_view(
    lines: Vec<(String, String)>,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::App,
) -> gpui_kit::AnyView {
    let theme = DbxTheme::get(cx);
    Tooltip::element(move |window, _| {
        use crate::workspace::metrics::ds_px;
        let label_width = lines
            .iter()
            .map(|(label, _)| tooltip_text_width(label, FontWeight::MEDIUM, window))
            .fold(px(0.), |a, b| a.max(b));
        let value_max = ds_px(TOOLTIP_MAX_WIDTH - 2. * TOOLTIP_PADDING_X - TOOLTIP_GAP_X, window) - label_width;
        // A half-pixel of slack so a measured width never wraps its own text.
        let slack = ds_px(0.5, window);
        // Rows of measured cells rather than a CSS grid: GPUI sizes a tooltip at min-content, where
        // its grid tracks collapse to zero. The label column is as wide as the widest label (`auto`).
        let mut table = div().debug_selector(|| "tab-tooltip".into()).flex().flex_col();
        for (index, (label, value)) in lines.iter().enumerate() {
            let width = tooltip_text_width(value, FontWeight::NORMAL, window);
            let value_cell = div().debug_selector(move || format!("tab-tooltip-value-{index}")).child(value.clone());
            let value_cell = if width <= value_max {
                value_cell.whitespace_nowrap().w(width + slack)
            } else {
                // `break-all` inside the width `max-w-xs` leaves.
                value_cell.w(value_max)
            };
            table = table.child(
                h_flex()
                    .items_start()
                    .gap(ds_px(TOOLTIP_GAP_X, window))
                    .child(
                        div()
                            .w(label_width + slack)
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .font_weight(FontWeight::MEDIUM)
                            .opacity(0.7)
                            .child(label.clone()),
                    )
                    .child(value_cell.flex_shrink_0()),
            );
        }
        table
    })
    .px(ds(12.))
    .py(ds(6.))
    .text_size(ds(12.))
    .line_height(ds(16.))
    .bg(theme.foreground)
    .text_color(theme.background)
    .border_0()
    .build(window, cx)
}

/// `.tab-group-tab::before` / `::after`: the rail down the cluster and the branch into the pill.
fn group_rails(group: GroupPill, theme: &DbxTheme) -> AnyElement {
    let rail = mix(group.colour, theme.background, 0.3);
    let line = div().absolute().left(ds(-BRANCH_WIDTH)).w(ds(1.)).bg(rail).rounded_full();
    let line = match (group.first, group.last) {
        (true, true) => line.top(ds(16.)).h(px(0.)),
        (true, false) => line.top(ds(16.)).bottom_0(),
        (false, true) => line.top_0().h(ds(16.)),
        (false, false) => line.top_0().bottom_0(),
    };
    let branch = (!group.first)
        .then(|| div().absolute().left(ds(-BRANCH_WIDTH)).top(ds(15.5)).w(ds(BRANCH_WIDTH)).h(ds(1.)).bg(rail));
    div().absolute().size_full().child(line).children(branch).into_any_element()
}

/// One small pill button (`rounded p-0.5 hover:bg-muted-foreground/20 shrink-0`).
fn pill_button(
    id: ElementId,
    debug: impl Fn() -> String + 'static,
    theme: &DbxTheme,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let hover = with_opacity(theme.muted_foreground, 0.2);
    div()
        .id(id)
        .debug_selector(debug)
        .flex_shrink_0()
        .p(ds(2.))
        .rounded(theme.radius_sm)
        .hover(move |style| style.bg(hover))
        // `@pointerdown.stop`: a press on a button is not a press on the pill.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// A pill inside a semantic group (`tab-group-tab`): the group colour and the pill's place in its
/// cluster.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupPill {
    /// `--tab-group-color`.
    pub colour: Rgba,
    pub first: bool,
    pub last: bool,
}

/// Where a pill sits: the horizontal strip (the default), a wrapped row, or the vertical bar
/// (`appTabBar.css:977-1075`, `:1190-1233`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PillLayout {
    /// The vertical bar: `h-8 w-full rounded-md`.
    pub vertical: bool,
    /// The collapsed rail: a 40 px icon button with the compact dirty dot.
    pub collapsed: bool,
    /// Classic pills are `h-full`; inside a wrapped row they get a fixed height instead
    /// (`.classic-wrap .tab-group-entry { height: 2rem }`).
    pub classic_height: Option<f32>,
    pub group: Option<GroupPill>,
    /// Bottom placement: the group rule sits on the pill's top edge.
    pub bottom: bool,
}

/// `.vertical-tab-layout .tab-group-tab`: the pill's left inset inside its cluster.
pub const VERTICAL_GROUP_INSET: f32 = 28.8;
/// `--tab-group-branch-width`.
const BRANCH_WIDTH: f32 = 8.;
/// `.vertical-tab-layout .app-tab-pill` height.
pub const VERTICAL_PILL_HEIGHT: f32 = 32.;
/// `.vertical-tab-layout--collapsed .app-tab-pill` size.
pub const COLLAPSED_PILL_SIZE: f32 = 40.;

/// Draws one pill. `rename` is the inline input when this tab is being renamed.
pub(crate) fn render_pill(
    m: &PillModel,
    classic: bool,
    layout: PillLayout,
    rename: Option<&Entity<InputState>>,
    theme: &DbxTheme,
    cx: &mut Context<EditorGroup>,
) -> AnyElement {
    // Vertical pills follow the separated look (`rounded-md`, a border all round).
    let classic_row = classic && !layout.vertical;
    let id = m.id.clone();
    let foreground = theme.foreground;
    let pill_border = mix(foreground, theme.border, 0.14);
    let hover_border = mix(foreground, theme.border, 0.28);
    let active_border = mix(foreground, theme.border, 0.42);
    let background = m.wash.background.as_ref().map(|color| wash_color(color, theme));
    let hover_background =
        m.wash.hover.as_ref().map_or(with_opacity(foreground, 0.08), |color| wash_color(color, theme));
    let wash_border = if m.wash.ring_border {
        Some(theme.ring)
    } else {
        m.wash.border.as_ref().map(|color| wash_color(color, theme))
    };
    let active = m.active;

    let mut pill = h_flex()
        .id(element_id("tab-pill", &id))
        .debug_selector(selector("tab-pill", &id))
        .flex_shrink_0()
        .items_center()
        .gap(ds(PILL_GAP))
        .px(ds(PILL_PADDING_X))
        .text_size(ds(PILL_TEXT))
        .line_height(ds(16.))
        .whitespace_nowrap()
        .when(classic_row, |pill| match layout.classic_height {
            Some(height) => pill.h(ds(height)).font_weight(FontWeight::MEDIUM),
            None => pill.h_full().font_weight(FontWeight::MEDIUM),
        })
        .when(!classic_row && !layout.vertical, |pill| {
            pill.h(ds(SEPARATED_TAB_PILL_HEIGHT))
                .rounded(theme.radius_md)
                .border(ds(0.5))
                .when(active, |pill| pill.font_weight(FontWeight::MEDIUM))
        })
        .when(layout.vertical && !layout.collapsed, |pill| {
            pill.relative()
                .h(ds(VERTICAL_PILL_HEIGHT))
                .rounded(theme.radius_md)
                .border(ds(0.5))
                .when(active, |pill| pill.font_weight(FontWeight::MEDIUM))
                .w_full()
        })
        .when(layout.collapsed, |pill| {
            pill.relative()
                .size(ds(COLLAPSED_PILL_SIZE))
                .justify_center()
                .mx_auto()
                .my(ds(2.))
                .p_0()
                .rounded(theme.radius_md)
                .border(ds(0.5))
        })
        .when_some(background.filter(|_| !layout.vertical), |pill, background| pill.bg(background));
    if layout.vertical {
        // `appTabBar.css:992-1013`: a group colour tints its active pill, an ungrouped one gets a
        // neutral wash and the 3 px `--ring` bar.
        let (wash, border) = match layout.group {
            Some(group) if active => (Some(with_opacity(group.colour, 0.12)), with_opacity(group.colour, 0.18)),
            None if active => (Some(mix(foreground, theme.background, 0.16)), mix(foreground, theme.border, 0.32)),
            _ => (None, if layout.group.is_some() { gpui_kit::rgba(0x00000000) } else { pill_border }),
        };
        pill = pill
            .border_color(border)
            .when_some(wash, |pill, wash| pill.bg(wash))
            .text_color(if active { foreground } else { with_opacity(foreground, 0.7) })
            .when(!active, |pill| {
                pill.hover(move |style| {
                    style.bg(hover_background).border_color(hover_border).text_color(with_opacity(foreground, 0.9))
                })
            })
            .when(active && layout.group.is_none(), |pill| {
                pill.shadow(vec![BoxShadow {
                    color: Hsla::from(theme.ring),
                    offset: point(ds_px_cx(3., cx), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(0.),
                    inset: true,
                }])
            });
        if let Some(group) = layout.group {
            pill = pill.child(group_rails(group, theme));
        }
    }
    pill = if layout.vertical {
        pill
    } else if active {
        // Classic single row: only the bottom border keeps its colour (`appTabBar.css:667-671`).
        let pill = pill.text_color(foreground);
        if classic_row {
            pill.border_b(ds(0.5)).border_color(active_border)
        } else {
            pill.border_color(wash_border.unwrap_or(active_border))
        }
    } else {
        pill.when(classic_row, |pill| pill.border(ds(0.5)))
            .border_color(wash_border.unwrap_or(pill_border))
            .text_color(with_opacity(foreground, 0.7))
            .hover(move |style| {
                style
                    .bg(hover_background)
                    .border_color(wash_border.unwrap_or(hover_border))
                    .text_color(with_opacity(foreground, 0.9))
            })
    };
    // `.tab-group-tab::after` (`appTabBar.css:778-813`): the group's 2 px rule under the pill, in the
    // foreground while the pill is active.
    if let (Some(group), false) = (layout.group, layout.vertical) {
        let colour = if active { with_opacity(foreground, 0.72) } else { with_opacity(group.colour, 0.82) };
        let rule = div()
            .absolute()
            .h(ds(2.))
            .rounded_full()
            .bg(colour)
            .left(ds(if group.first { -3.2 } else { 0. }))
            .right(ds(if group.last { 0. } else { -3.2 }));
        let rule = if layout.bottom { rule.top(ds(-0.5)) } else { rule.bottom(ds(-0.5)) };
        pill = pill.relative().child(rule);
    }
    if m.wash.inset_indicator && !layout.vertical {
        pill = pill.shadow(vec![inset_bottom(with_opacity(foreground, 0.72), cx)]);
    }

    // Pointer: click activates (`handleTabClick`), double click renames a query tab or toggles zen
    // mode on a data tab (`handleTabDoubleClick`), middle press closes (`@mousedown.middle`).
    let click_id = id.clone();
    let renamable = m.renamable;
    let is_data = m.is_data;
    pill = pill
        .on_click(cx.listener(move |group, event: &ClickEvent, window, cx| {
            // The click that ends a drag does not activate (`suppressNextTabClick`, `TB:1195-1201`).
            if super::drag::take_click_suppression() {
                return;
            }
            // macOS Ctrl+click opens the context menu instead (`App.vue`).
            if cfg!(target_os = "macos") && event.modifiers().control {
                return;
            }
            if event.click_count() >= 2 {
                if renamable {
                    group.start_rename(&click_id, window, cx);
                }
                // A data tab activates, then toggles zen mode (`handleTabDoubleClick`, `TB:1180-1192`).
                if is_data {
                    cx.emit(EditorGroupEvent::ToggleZenMode(click_id.clone()));
                }
                return;
            }
            cx.emit(EditorGroupEvent::Activate(click_id.clone()));
        }))
        .on_mouse_down(MouseButton::Middle, {
            let id = id.clone();
            cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(EditorGroupEvent::Close(vec![id.clone()]));
            })
        })
        // `CustomContextMenu` `@contextmenu`: a right press, or Ctrl+press on macOS (`App.vue`).
        .on_mouse_down(MouseButton::Right, {
            let id = id.clone();
            cx.listener(move |group, event: &gpui_kit::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                group.open_tab_menu(&id, event.position, window, cx);
            })
        })
        .on_mouse_down(MouseButton::Left, {
            let id = id.clone();
            let title = m.title.clone();
            cx.listener(move |group, event: &gpui_kit::MouseDownEvent, window, cx| {
                if cfg!(target_os = "macos") && event.modifiers.control {
                    cx.stop_propagation();
                    group.open_tab_menu(&id, event.position, window, cx);
                    return;
                }
                // `handleTabPointerDown` (`TB:954-991`): arms a drag; the workspace follows the
                // pointer from the next frame on.
                super::drag::arm(&id, group.group_id(), title.clone().into(), event.position);
                window.refresh();
            })
        });
    // `tabDropStyle` (`TB:898-912`): the dragged pill dims, the hovered one shows where it lands.
    let drag = super::drag::pill_drag(&id);
    pill = pill
        .relative()
        .when(drag.dimmed, |pill| pill.opacity(super::drag::DRAGGED_OPACITY))
        .child(super::drag::pill_probe(id.clone(), cx.entity_id()))
        .children(drag.indicator.map(|position| super::drag::drop_indicator(position, theme)));
    let lines = m.tooltip.clone();
    pill = pill.tooltip(move |window, cx| tooltip_view(lines.clone(), window, cx));

    pill = pill.child(status_or_icon(m, theme, cx));
    if layout.collapsed {
        // `.compact-dirty-tab-marker`: a 5.6 px destructive dot at the top right.
        let dot = m.dirty.then(|| {
            div()
                .debug_selector(selector("tab-dirty", &id))
                .absolute()
                .top(ds(4.8))
                .right(ds(4.8))
                .size(ds(5.6))
                .rounded_full()
                .bg(theme.destructive)
                .border(ds(1.))
                .border_color(theme.background)
        });
        return pill.children(dot).into_any_element();
    }
    pill = match rename {
        // `h-5 min-w-0 flex-1 rounded border border-ring bg-background px-1.5 text-xs font-normal`.
        Some(input) => pill.child(
            div()
                .id("tab-rename-field")
                .debug_selector(|| "tab-rename-input".into())
                .min_w_0()
                .flex_1()
                .h(ds(20.))
                .px(ds(6.))
                .rounded(ds(4.))
                .border_1()
                .border_color(theme.ring)
                .bg(theme.background)
                .font_weight(FontWeight::NORMAL)
                .text_color(foreground)
                .overflow_hidden()
                .on_click(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .capture_key_down(cx.listener(|group, event: &gpui_kit::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        group.cancel_rename(window, cx);
                    }
                }))
                .child(Input::new(input).appearance(false).bordered(false).h_full().text_size(ds(PILL_TEXT))),
        ),
        None => {
            let style = dirty_title_style(m.dirty);
            let marker = m.dirty.then(|| {
                // `.dirty-tab-marker`: 8 x 12, 13 px bold, line 12 px, opacity 0.9, 2 px down.
                div()
                    .debug_selector(selector("tab-dirty", &id))
                    .w(ds(8.))
                    .h(ds(12.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(ds(13.))
                    .line_height(ds(12.))
                    .font_weight(FontWeight::BOLD)
                    .opacity(0.9)
                    .mt(ds(2.))
                    .child("*")
            });
            pill.child(
                h_flex()
                    .min_w_0()
                    .flex_1()
                    .items_center()
                    .gap(ds(2.))
                    .overflow_hidden()
                    .text_color(foreground)
                    .children(marker)
                    .child(
                        div()
                            .debug_selector(selector("tab-title", &id))
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .when_some(style, |title, style| {
                                title
                                    .when(style.italic, |title| title.italic())
                                    .font_weight(FontWeight(style.font_weight as f32))
                            })
                            .child(m.title.clone()),
                    ),
            )
        }
    };
    if m.read_only {
        // `ReadOnlySessionControl compact`: `h-4 px-0.5 gap-0.5 rounded text-muted-foreground`, a 12 px
        // Lock. The unlock flow is a later phase, so the press does nothing (parity-gaps).
        pill = pill.child(
            h_flex()
                .id(element_id("tab-read-only", &id))
                .debug_selector(selector("tab-read-only", &id))
                .h(ds(16.))
                .px(ds(2.))
                .gap(ds(2.))
                .flex_shrink_0()
                .items_center()
                .rounded(ds(4.))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(svg().path(IconName::Lock.path()).size(ds(PILL_BUTTON_ICON)).text_color(theme.muted_foreground)),
        );
    }
    if m.pinned {
        let unpin_id = id.clone();
        pill = pill.child(
            pill_button(element_id("tab-unpin", &id), selector("tab-unpin", &id), theme)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.stop_propagation();
                    cx.emit(EditorGroupEvent::TogglePinned(unpin_id.clone()));
                }))
                .child(svg().path(IconName::Pin.path()).size(ds(PILL_BUTTON_ICON)).text_color(theme.primary)),
        );
    }
    let close_id = id.clone();
    let close_label = t(cx, "contextMenu.closeTab");
    let close = pill_button(element_id("tab-close", &id), selector("tab-close", &id), theme)
        .on_click(cx.listener(move |_, _, _, cx| {
            cx.stop_propagation();
            cx.emit(EditorGroupEvent::Close(vec![close_id.clone()]));
        }))
        .child(svg().path(IconName::X.path()).size(ds(PILL_BUTTON_ICON)).text_color(with_opacity(foreground, 0.7)));
    pill.child(crate::workspace::with_tooltip(close, true, close_label)).into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui_kit::{px, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};

    use super::*;
    use crate::query::executor::QueryTarget;
    use crate::tabs::model::TabRecord;
    use crate::workspace::tests::setup;
    use crate::workspace::Workspace;

    fn english(key: &str, _: &[(&str, &str)]) -> String {
        key.to_string()
    }

    fn record(mode: TabMode) -> TabRecord {
        let mut tab = TabRecord::blank("t1".into(), 1, "c1", "app", mode);
        tab.title = "query_1".into();
        tab
    }

    fn target() -> QueryTarget {
        QueryTarget { connection_id: "c1".into(), database: "main".into(), schema: None, catalog: None }
    }

    fn open_query(
        workspace: &Entity<Workspace>,
        cx: &mut gpui_kit::VisualTestContext,
        sql: &str,
    ) -> Entity<crate::query::QuerySurface> {
        let sql = sql.to_string();
        let surface = cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_query_tab(target(), Some(sql), None, window, cx))
        });
        cx.run_until_parked();
        surface
    }

    fn tab_id(surface: &Entity<crate::query::QuerySurface>, cx: &mut gpui_kit::VisualTestContext) -> String {
        cx.update(|_, cx| surface.read(cx).tab_id().to_string())
    }

    fn sel(prefix: &str, id: &str) -> &'static str {
        Box::leak(format!("{prefix}-{id}").into_boxed_str())
    }

    /// `px-2 gap-1 text-xs`; separated pills are `h-7` (28 px).
    #[gpui_kit::test]
    fn pill_metrics_classic_and_separated(cx: &mut TestAppContext) {
        assert_eq!((PILL_TEXT, PILL_PADDING_X, PILL_GAP, PILL_ICON), (12., 8., 4., 14.));
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |services| {
            crate::workspace::tests::put_editor_settings(services, serde_json::json!({ "appLayout": "separated" }))
        });
        let surface = open_query(&workspace, &mut cx, "");
        let id = tab_id(&surface, &mut cx);
        let pill = cx.debug_bounds(sel("tab-pill", &id)).expect("pill");
        assert_eq!(pill.size.height, px(SEPARATED_TAB_PILL_HEIGHT));
        // (Layout rounds to whole pixels.)
        let icon = cx.debug_bounds(sel("tab-icon", &id)).expect("icon");
        let inset = icon.origin.x - pill.origin.x;
        assert!((inset - px(PILL_PADDING_X + 0.5)).abs() <= px(1.), "8 px padding inside the 0.5 px border: {inset:?}");
        assert_eq!(icon.size.width, px(PILL_ICON));
        let title = cx.debug_bounds(sel("tab-title", &id)).expect("title");
        let gap = title.origin.x - (icon.origin.x + icon.size.width);
        assert!((gap - px(PILL_GAP)).abs() <= px(1.), "gap-1: {gap:?}");
        assert_eq!(title.size.height, px(16.), "text-xs line height");
        // Classic: `h-full` in the 36 px strip.
        cx.update(|_, cx| {
            cx.update_global::<crate::settings::editor::EditorSettingsView, _>(|view, _| {
                view.set_raw("appLayout", serde_json::Value::String("classic".into()))
            })
        });
        cx.run_until_parked();
        let pill = cx.debug_bounds(sel("tab-pill", &id)).expect("pill");
        assert_eq!(pill.size.height, px(crate::workspace::metrics::TAB_BAR_HEIGHT));
    }

    #[gpui_kit::test]
    fn pill_order_status_dirty_title_badge_pin_close(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let surface = open_query(&workspace, &mut cx, "");
        let id = tab_id(&surface, &mut cx);
        // Dirty and pinned.
        cx.update(|window, cx| surface.update(cx, |surface, cx| surface.set_sql("select 1", window, cx)));
        cx.update(|_, cx| {
            let store = workspace.read(cx).tab_store().clone();
            store.update(cx, |store, cx| {
                store.toggle_pinned(&id);
                cx.notify();
            })
        });
        cx.run_until_parked();
        let x = |cx: &mut gpui_kit::VisualTestContext, prefix: &str| {
            cx.debug_bounds(sel(prefix, &id)).unwrap_or_else(|| panic!("{prefix}")).origin.x
        };
        let order = [
            x(&mut cx, "tab-icon"),
            x(&mut cx, "tab-dirty"),
            x(&mut cx, "tab-title"),
            x(&mut cx, "tab-unpin"),
            x(&mut cx, "tab-close"),
        ];
        assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "{order:?}");
        // The pin is unpinned by its button.
        let unpin = cx.debug_bounds(sel("tab-unpin", &id)).unwrap();
        cx.simulate_click(unpin.center(), Modifiers::none());
        cx.run_until_parked();
        assert!(cx.debug_bounds(sel("tab-unpin", &id)).is_none());
    }

    #[test]
    fn execution_spinner_follows_surface_state() {
        let mut tab = record(TabMode::Query);
        assert_eq!(exec_status(&tab), None, "idle shows the plain icon");
        tab.activity.is_executing = true;
        assert_eq!(exec_status(&tab), Some(ExecStatus::Running));
        assert_eq!(exec_status_rgb(ExecStatus::Running, false), 0x155dfc, "blue-600");
        tab.activity.is_cancelling = true;
        assert_eq!(exec_status(&tab), Some(ExecStatus::Cancelling));
        assert_eq!(exec_status_rgb(ExecStatus::Cancelling, false), 0xe17100, "amber-600");
        assert_eq!(exec_status_rgb(ExecStatus::Cancelling, true), 0xffb900, "amber-400");
        // `props.tab.mode !== "query"`: a loading data tab shows no spinner.
        let mut data = record(TabMode::Data);
        data.activity.is_executing = true;
        assert_eq!(exec_status(&data), None);
    }

    #[gpui_kit::test]
    fn execution_spinner_renders_while_executing(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let surface = open_query(&workspace, &mut cx, "");
        let id = tab_id(&surface, &mut cx);
        assert!(cx.debug_bounds(sel("tab-status", &id)).is_none());
        cx.update(|_, cx| {
            let store = workspace.read(cx).tab_store().clone();
            store.update(cx, |store, cx| {
                store.tab_mut(&id).unwrap().activity.is_executing = true;
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds(sel("tab-status", &id)).is_some());
        assert!(cx.debug_bounds(sel("tab-icon", &id)).is_none());
    }

    #[gpui_kit::test]
    fn dirty_marker_and_italic_title_after_edit(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let surface = open_query(&workspace, &mut cx, "select 1");
        let id = tab_id(&surface, &mut cx);
        assert!(cx.debug_bounds(sel("tab-dirty", &id)).is_none(), "the initial SQL is the original");
        cx.update(|window, cx| surface.update(cx, |surface, cx| surface.set_sql("select 2", window, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds(sel("tab-dirty", &id)).is_some());
        assert!(cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).is_dirty(&id)));
        let style = dirty_title_style(true).unwrap();
        assert!(style.italic && style.font_weight == 700);
        // Saving marks it clean again.
        cx.update(|_, cx| surface.update(cx, |surface, cx| surface.mark_clean(cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds(sel("tab-dirty", &id)).is_none());
    }

    #[test]
    fn colour_wash_active_inactive_hover() {
        let mut connection: ConnectionConfig = serde_json::from_value(serde_json::json!({
            "id": "c1", "name": "Prod", "db_type": "sqlite", "host": "", "port": 0, "username": "", "password": "",
            "color": "#ef4444",
        }))
        .unwrap();
        let tab = record(TabMode::Query);
        let inactive = pill_model(&tab, Some(&connection), None, false, true, false, false, &english);
        assert_eq!(inactive.wash.background, Some(("#ef4444".into(), 0.07)));
        assert_eq!(inactive.wash.hover, Some(("#ef4444".into(), 0.14)));
        let active = pill_model(&tab, Some(&connection), None, true, true, false, false, &english);
        assert_eq!(active.wash.background, Some(("#ef4444".into(), 0.24)));
        assert!(active.wash.inset_indicator);
        let separated = pill_model(&tab, Some(&connection), None, true, false, false, false, &english);
        assert_eq!(separated.wash.border, Some(("#ef4444".into(), 0.72)));
        connection.color = None;
        let plain = pill_model(&tab, Some(&connection), None, true, false, false, false, &english);
        assert_eq!(plain.wash.background, Some(("foreground".into(), 0.18)));
        assert!(plain.wash.ring_border);
        assert!(pill_model(&tab, Some(&connection), None, false, false, false, false, &english).wash.is_empty());
        let theme = DbxTheme::light();
        assert_eq!(wash_color(&("#ef4444".into(), 0.5), &theme), with_opacity(rgb(0xef4444), 0.5));
    }

    #[gpui_kit::test]
    fn tooltip_lines_on_hover(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let surface = open_query(&workspace, &mut cx, "");
        let id = tab_id(&surface, &mut cx);
        cx.simulate_mouse_move(gpui_kit::point(px(640.), px(500.)), None, Modifiers::none());
        cx.run_until_parked();
        let pill = cx.debug_bounds(sel("tab-title", &id)).unwrap();
        cx.simulate_mouse_move(pill.center(), None, Modifiers::none());
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tab-tooltip").is_some());
        // A short value ("main", the database line) keeps one line at its text width (`w-fit`),
        // not one letter per line.
        let value = cx.debug_bounds("tab-tooltip-value-1").expect("database value cell");
        assert!(f32::from(value.size.width) > 16., "value width {:?}", value.size.width);
        assert!(f32::from(value.size.height) < 24., "one line, got {:?}", value.size.height);
        let model = pill_model(&record(TabMode::Query), None, None, false, true, false, false, &english);
        let labels: Vec<_> = model.tooltip.iter().map(|(label, _)| label.as_str()).collect();
        assert_eq!(labels, ["tabs.tooltipConnection", "tabs.tooltipDatabase"]);
    }

    #[gpui_kit::test]
    fn middle_click_closes(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let surface = open_query(&workspace, &mut cx, "");
        let id = tab_id(&surface, &mut cx);
        let pill = cx.debug_bounds(sel("tab-pill", &id)).unwrap();
        cx.simulate_mouse_down(pill.center(), MouseButton::Middle, Modifiers::none());
        cx.simulate_mouse_up(pill.center(), MouseButton::Middle, Modifiers::none());
        cx.run_until_parked();
        assert!(cx.update(|_, cx| workspace.read(cx).tab_store().read(cx).tabs().is_empty()));
    }

    fn double_click(cx: &mut gpui_kit::VisualTestContext, at: gpui_kit::Point<gpui_kit::Pixels>) {
        for click_count in [1, 2] {
            cx.simulate_event(MouseDownEvent {
                position: at,
                button: MouseButton::Left,
                modifiers: Modifiers::none(),
                click_count,
                first_mouse: false,
            });
            cx.simulate_event(MouseUpEvent {
                position: at,
                button: MouseButton::Left,
                modifiers: Modifiers::none(),
                click_count,
            });
        }
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn double_click_renames_query_tab_only(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let surface = open_query(&workspace, &mut cx, "");
        let id = tab_id(&surface, &mut cx);
        let pill = cx.debug_bounds(sel("tab-title", &id)).unwrap();
        double_click(&mut cx, pill.center());
        assert!(cx.debug_bounds("tab-rename-input").is_some());
        let group = cx.update(|_, cx| workspace.read(cx).editor_group().clone());
        cx.update(|window, cx| group.update(cx, |group, cx| group.cancel_rename(window, cx)));
        cx.run_until_parked();
        // A data tab never renames (`canRenameTab`).
        let model = pill_model(&record(TabMode::Data), None, None, false, true, false, false, &english);
        assert!(!model.renamable && model.is_data);
        cx.update(|window, cx| group.update(cx, |group, cx| assert!(!group.start_rename("missing", window, cx))));
    }

    #[gpui_kit::test]
    fn rename_enter_commits_escape_cancels_selection_excludes_extension(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let surface = open_query(&workspace, &mut cx, "");
        let id = tab_id(&surface, &mut cx);
        let store = cx.update(|_, cx| workspace.read(cx).tab_store().clone());
        cx.update(|_, cx| store.update(cx, |store, _| store.tab_mut(&id).unwrap().title = "report.sql".into()));
        let group = cx.update(|_, cx| workspace.read(cx).editor_group().clone());
        cx.update(|window, cx| group.update(cx, |group, cx| assert!(group.start_rename(&id, window, cx))));
        cx.run_until_parked();
        let input = cx.update(|_, cx| group.read(cx).rename_input().cloned()).expect("input");
        assert_eq!(cx.update(|_, cx| input.read(cx).selected_range()), 0..6, "`report` without `.sql`");
        // Escape cancels.
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.update(|_, cx| group.read(cx).rename_input().is_none()));
        assert_eq!(cx.update(|_, cx| store.read(cx).tab(&id).unwrap().title.clone()), "report.sql");
        // Enter commits.
        cx.update(|window, cx| group.update(cx, |group, cx| group.start_rename(&id, window, cx)));
        cx.run_until_parked();
        let input = cx.update(|_, cx| group.read(cx).rename_input().cloned()).unwrap();
        cx.update(|window, cx| input.update(cx, |input, cx| input.set_value("daily", window, cx)));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let tab = store.read(cx).tab(&id).unwrap().clone();
            assert_eq!(tab.title, "daily");
            assert!(tab.custom_title);
            assert_eq!(surface.read(cx).custom_title(), Some("daily"));
        });
    }
}
