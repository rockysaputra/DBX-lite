//! Top toolbar, also the window drag region (`components/layout/AppToolbar.vue`).
//!
//! Layout: `h-10 flex items-center gap-1 px-2 border-b`, background
//! `--dbx-chrome` (see [`theme::toolbar_background`]), `padding-left` = the
//! macOS traffic-light inset. Left: [expand sidebar] New Connection, New Query,
//! Data Transfer, Driver Manager, "More" dropdown. Then a flexible drag region.
//! Right: update indicator, background tasks, SQL Library, SQL Files, History,
//! AI, theme, GitHub, then Settings. Actions whose feature lands later are
//! rendered disabled (`UNBUILT_ACTIONS`).

pub mod save_feedback;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, px, relative, svg, AnyElement, App, Bounds, BoxShadow, Context,
    Div, FontWeight, Global, Hsla, MouseButton, Pixels, Rgba, SharedString, Size, Stateful, Window, WindowControlArea,
};

use super::metrics::{
    ds, ds_px_cx, traffic_light_inset, traffic_light_top, TOOLBAR_BUTTON, TOOLBAR_HEIGHT, TOOLBAR_LABEL_SIZE,
    TRAFFIC_LIGHT_INSET_FALLBACK, TRAFFIC_LIGHT_X,
};
use super::settings_page::theme_mode_label_key;
use super::{with_tooltip, Workspace};
use crate::i18n::t;
use crate::icons::IconName;
use crate::panels::host::RightPanel;
use crate::platform;
use crate::settings::editor::{EditorSettingsView, ToolbarItems};
use crate::settings::ThemeMode;
use crate::theme::{self, with_opacity, DbxTheme};

/// `App.vue` `openGitHub`.
pub const GITHUB_URL: &str = "https://github.com/t8y2/dbx";
/// The GitHub mark `AppToolbar.vue` draws inline (not a Lucide icon).
pub const GITHUB_ICON: &str = "icons/brand/github.svg";

/// Every toolbar action, including the "More" menu entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolbarItem {
    NewConnection,
    NewQuery,
    DataTransfer,
    DriverManager,
    More,
    UpdateIndicator,
    BackgroundTasks,
    SqlLibrary,
    SqlFiles,
    History,
    Ai,
    Theme,
    GitHub,
    Settings,
    /// "More" menu: Execute SQL File.
    SqlFile,
    /// "More" menu: Compare Schemas.
    SchemaDiff,
    /// "More" menu: Compare Data.
    DataCompare,
}

/// Toolbar order in `AppToolbar.vue` (the expand-sidebar button is shown
/// only while the sidebar is collapsed and is not part of the order).
pub const TOOLBAR_ORDER: [ToolbarItem; 14] = [
    ToolbarItem::NewConnection,
    ToolbarItem::NewQuery,
    ToolbarItem::DataTransfer,
    ToolbarItem::DriverManager,
    ToolbarItem::More,
    ToolbarItem::UpdateIndicator,
    ToolbarItem::BackgroundTasks,
    ToolbarItem::SqlLibrary,
    ToolbarItem::SqlFiles,
    ToolbarItem::History,
    ToolbarItem::Ai,
    ToolbarItem::Theme,
    ToolbarItem::GitHub,
    ToolbarItem::Settings,
];

/// `moreItems` entries that are individually toggleable.
pub const MORE_MENU: [ToolbarItem; 3] = [ToolbarItem::SqlFile, ToolbarItem::SchemaDiff, ToolbarItem::DataCompare];

/// The right-side items that sit in the overflow-aware wrapper.
const RIGHT_ITEMS: [ToolbarItem; 8] = [
    ToolbarItem::UpdateIndicator,
    ToolbarItem::BackgroundTasks,
    ToolbarItem::SqlLibrary,
    ToolbarItem::SqlFiles,
    ToolbarItem::History,
    ToolbarItem::Ai,
    ToolbarItem::Theme,
    ToolbarItem::GitHub,
];

impl ToolbarItem {
    /// Element id; the debug selector is `toolbar-<id>`.
    pub fn id(self) -> &'static str {
        match self {
            ToolbarItem::NewConnection => "new-connection",
            ToolbarItem::NewQuery => "new-query",
            ToolbarItem::DataTransfer => "data-transfer",
            ToolbarItem::DriverManager => "driver-manager",
            ToolbarItem::More => "more",
            ToolbarItem::UpdateIndicator => "check-updates",
            ToolbarItem::BackgroundTasks => "background-tasks",
            ToolbarItem::SqlLibrary => "sql-library",
            ToolbarItem::SqlFiles => "sql-files",
            ToolbarItem::History => "history",
            ToolbarItem::Ai => "ai",
            ToolbarItem::Theme => "theme",
            ToolbarItem::GitHub => "github",
            ToolbarItem::Settings => "settings",
            ToolbarItem::SqlFile => "sql-file",
            ToolbarItem::SchemaDiff => "schema-diff",
            ToolbarItem::DataCompare => "data-compare",
        }
    }

    /// The i18n key Vue labels the item with; `None` where Vue renders a
    /// literal ([`Self::literal_label`]).
    pub fn label_key(self) -> Option<&'static str> {
        Some(match self {
            ToolbarItem::NewConnection => "toolbar.newConnection",
            ToolbarItem::NewQuery => "toolbar.newQuery",
            ToolbarItem::DataTransfer => "transfer.dataTransfer",
            ToolbarItem::DriverManager => "toolbar.driverManager",
            ToolbarItem::More => "common.more",
            // `updateTooltip` without an update in progress.
            ToolbarItem::UpdateIndicator => "updates.check",
            ToolbarItem::BackgroundTasks => "exportProgress.tooltip",
            ToolbarItem::SqlLibrary => "sqlLibrary.title",
            ToolbarItem::SqlFiles => "sqlFileTree.title",
            ToolbarItem::History => "history.title",
            ToolbarItem::Theme => "toolbar.theme",
            ToolbarItem::Settings => "settings.title",
            ToolbarItem::SqlFile => "sqlFile.title",
            ToolbarItem::SchemaDiff => "diff.title",
            ToolbarItem::DataCompare => "dataCompare.title",
            ToolbarItem::Ai | ToolbarItem::GitHub => return None,
        })
    }

    /// `AppToolbar.vue` hard-codes "AI" and "GitHub" (not translated).
    pub fn literal_label(self) -> Option<&'static str> {
        match self {
            ToolbarItem::Ai => Some("AI"),
            ToolbarItem::GitHub => Some("GitHub"),
            _ => None,
        }
    }

    pub fn label(self, cx: &App) -> SharedString {
        match (self.label_key(), self.literal_label()) {
            (Some(key), _) => t(cx, key),
            (None, Some(text)) => text.into(),
            (None, None) => SharedString::default(),
        }
    }

    /// The Lucide icon Vue uses. `None` for GitHub (an inline SVG, see
    /// [`GITHUB_ICON`]) and for "More" (a text trigger with a chevron). The
    /// theme item's icon depends on the mode ([`theme_icon`]).
    pub fn icon(self) -> Option<IconName> {
        Some(match self {
            ToolbarItem::NewConnection => IconName::DatabaseZap,
            ToolbarItem::NewQuery => IconName::FilePlusCorner,
            ToolbarItem::DataTransfer => IconName::ArrowLeftRight,
            ToolbarItem::DriverManager => IconName::Package,
            ToolbarItem::UpdateIndicator => IconName::CloudDownload,
            ToolbarItem::BackgroundTasks => IconName::FileDown,
            ToolbarItem::SqlLibrary => IconName::BookMarked,
            ToolbarItem::SqlFiles => IconName::FolderTree,
            ToolbarItem::History => IconName::History,
            ToolbarItem::Ai => IconName::Bot,
            ToolbarItem::Theme => IconName::Sun,
            ToolbarItem::Settings => IconName::Settings,
            ToolbarItem::SqlFile => IconName::FileCode,
            ToolbarItem::SchemaDiff => IconName::GitCompareArrows,
            ToolbarItem::DataCompare => IconName::TableProperties,
            ToolbarItem::More | ToolbarItem::GitHub => return None,
        })
    }

    /// `EditorSettings.toolbarItems` visibility. "More" is shown when it has
    /// entries (`showMoreDropdown`).
    pub fn visible(self, items: &ToolbarItems) -> bool {
        match self {
            ToolbarItem::DataTransfer => items.data_transfer,
            ToolbarItem::DriverManager => items.driver_manager,
            ToolbarItem::More => !more_items(items).is_empty(),
            ToolbarItem::UpdateIndicator => items.check_updates,
            ToolbarItem::SqlLibrary => items.sql_library,
            ToolbarItem::SqlFiles => items.sql_file_tree,
            ToolbarItem::History => items.history,
            ToolbarItem::Ai => items.ai,
            ToolbarItem::Theme => items.theme,
            ToolbarItem::GitHub => items.github,
            ToolbarItem::SqlFile => items.sql_file,
            ToolbarItem::SchemaDiff => items.schema_diff,
            ToolbarItem::DataCompare => items.data_compare,
            ToolbarItem::NewConnection
            | ToolbarItem::NewQuery
            | ToolbarItem::BackgroundTasks
            | ToolbarItem::Settings => true,
        }
    }

    /// Whether the action works in this phase. Everything else is rendered
    /// disabled and listed in `UNBUILT_ACTIONS` / `docs/gpui/parity-gaps.md`.
    pub fn built(self) -> bool {
        matches!(
            self,
            ToolbarItem::NewConnection
                | ToolbarItem::NewQuery
                | ToolbarItem::More
                | ToolbarItem::Theme
                | ToolbarItem::GitHub
                | ToolbarItem::Settings
                | ToolbarItem::History
                | ToolbarItem::SqlLibrary
                | ToolbarItem::SqlFiles
                | ToolbarItem::BackgroundTasks
                // P3.8: More → Execute SQL File (enabled when a connection supports it).
                | ToolbarItem::SqlFile
                // P3.9: Data Transfer (enabled while any connection exists, R8).
                | ToolbarItem::DataTransfer
        )
    }

    /// The right panel this item toggles (`toggleRightSidebarPanel`, `AppToolbar.vue:626-700`).
    /// Tasks 9 and 10 add their item to [`Self::built`]; the toggle and the active state come with it.
    pub fn right_panel(self) -> Option<RightPanel> {
        match self {
            ToolbarItem::SqlLibrary => Some(RightPanel::SqlLibrary),
            ToolbarItem::SqlFiles => Some(RightPanel::SqlFile),
            ToolbarItem::History => Some(RightPanel::History),
            ToolbarItem::Ai => Some(RightPanel::Ai),
            _ => None,
        }
    }
}

/// `cycleThemeMode` toast duration.
pub const THEME_TOAST_DURATION: Duration = Duration::from_millis(1600);

/// `composables/useToast.ts`: one app-wide message, replaced by the next
/// `toast()` call. `App.vue` renders it; until a shared overlay exists the
/// toolbar (the only caller so far) draws it ([`render_toast`]).
#[derive(Default)]
pub struct Toast {
    message: Option<SharedString>,
    generation: u64,
}

impl Global for Toast {}

impl Toast {
    /// The visible message, if any.
    pub fn message(cx: &App) -> Option<SharedString> {
        cx.try_global::<Toast>().and_then(|toast| toast.message.clone())
    }

    /// `useToast().toast(message, duration)` for callers without the title bar (the SSH
    /// host-key notices): like [`TitleBar::show_toast`], redrawing every window.
    pub fn show(message: SharedString, duration: Duration, cx: &mut App) {
        let toast = cx.default_global::<Toast>();
        toast.generation += 1;
        toast.message = Some(message);
        let generation = toast.generation;
        cx.refresh_windows();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(duration).await;
            cx.update(|cx| {
                let toast = cx.default_global::<Toast>();
                if toast.generation == generation {
                    toast.message = None;
                    cx.refresh_windows();
                }
            });
        })
        .detach();
    }
}

/// `App.vue` toast: `fixed bottom-6 inset-x-0 mx-auto w-max max-w-[90vw]
/// sm:max-w-3xl px-4 py-2 rounded-lg bg-foreground text-background text-sm
/// shadow-lg whitespace-pre-wrap`, above everything.
fn render_toast(message: SharedString, viewport: Size<Pixels>, rem: Pixels, theme: &DbxTheme) -> impl IntoElement {
    let max_width = (viewport.width * 0.9).min(ds(768.).to_pixels(rem));
    let shadow = |y: f32, blur: f32, spread: f32| BoxShadow {
        color: hsla(gpui_kit::rgba(0x0000001a)),
        offset: point(Pixels::ZERO, px(y * rem_ratio(rem))),
        blur_radius: px(blur * rem_ratio(rem)),
        spread_radius: px(spread * rem_ratio(rem)),
        inset: false,
    };
    deferred(
        anchored().position(point(Pixels::ZERO, Pixels::ZERO)).child(
            v_flex().w(viewport.width).h(viewport.height).justify_end().items_center().pb(ds(24.)).child(
                div()
                    .debug_selector(|| "app-toast".into())
                    .max_w(max_width)
                    .px_4()
                    .py_2()
                    .rounded(theme.radius_lg)
                    .bg(theme.foreground)
                    .text_color(theme.background)
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .shadow(vec![shadow(10., 15., -3.), shadow(4., 6., -4.)])
                    .child(message),
            ),
        ),
    )
    // Above the connection dialog, `Root` dialogs and the prompt layer (`App.vue:3948`, z-99999).
    .with_priority(crate::connection_dialog::overlay::TOAST_PRIORITY)
}

/// The window rem over its 16 px base: shadow geometry follows the zoom like CSS `box-shadow` does.
fn rem_ratio(rem: Pixels) -> f32 {
    f32::from(rem) / theme::BASE_REM
}

/// `moreItems`: hidden left-side items first, then the enabled "More" entries.
/// (Overflowed right-side items are appended in Vue; overflow is not ported.)
pub fn more_items(items: &ToolbarItems) -> Vec<ToolbarItem> {
    let mut more = Vec::new();
    if !items.data_transfer {
        more.push(ToolbarItem::DataTransfer);
    }
    if !items.driver_manager {
        more.push(ToolbarItem::DriverManager);
    }
    more.extend(MORE_MENU.into_iter().filter(|item| item.visible(items)));
    more
}

/// `themeTriggerIcon`: SunMoon for "system", else Moon in dark, Sun in light.
pub fn theme_icon(mode: ThemeMode, dark: bool) -> IconName {
    match mode {
        ThemeMode::System => IconName::SunMoon,
        _ if dark => IconName::Moon,
        _ => IconName::Sun,
    }
}

fn hsla(color: Rgba) -> Hsla {
    color.into()
}

/// Ghost button (`components/ui/button` `ghost`): transparent, `rounded-md`,
/// `hover:bg-muted` (`dark:hover:bg-muted/50`), `disabled:opacity-50`.
pub(crate) fn ghost(id: &'static str, theme: &DbxTheme, enabled: bool) -> Stateful<Div> {
    let hover = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
    ghost_with_hover(id, theme, enabled, hover, theme.foreground)
}

/// [`ghost`] with caller-set hover colours (gpui allows one `.hover` per element).
pub(crate) fn ghost_with_hover(
    id: &'static str,
    theme: &DbxTheme,
    enabled: bool,
    hover: Rgba,
    foreground: Rgba,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .debug_selector(move || format!("toolbar-{id}"))
        .flex_shrink_0()
        .h(ds(TOOLBAR_BUTTON))
        .items_center()
        .justify_center()
        .rounded(theme.radius_md)
        .text_color(theme.foreground)
        .when(enabled, |button| button.hover(move |style| style.bg(hover).text_color(foreground)))
        .when(!enabled, |button| button.opacity(0.5))
}

/// `toolbarTextLabelClass` (`inline-flex translate-y-px items-center
/// leading-none`) at `text-xs`, [`TOOLBAR_LABEL_SIZE`].
/// Debug selector `toolbar-<id>-label`.
fn toolbar_label(id: &'static str, text: SharedString) -> Div {
    div()
        .debug_selector(move || format!("toolbar-{id}-label"))
        .relative()
        .top(ds(1.))
        .text_size(ds(TOOLBAR_LABEL_SIZE))
        .line_height(relative(1.))
        .child(text)
}

/// `toolbarTextButtonClass`: `h-8 px-2 gap-1 leading-none`, 14 px icon, and
/// the label ([`toolbar_label`]). `measure` goes inside the label.
fn text_button(
    item: ToolbarItem,
    theme: &DbxTheme,
    enabled: bool,
    measure: Option<AnyElement>,
    cx: &App,
) -> Stateful<Div> {
    let mut button = ghost(item.id(), theme, enabled).px_2().gap_1().font_weight(FontWeight::MEDIUM);
    if let Some(icon) = item.icon() {
        button = button.child(svg().path(icon.path()).size(ds(14.)).flex_shrink_0().text_color(theme.foreground));
    }
    button.child(toolbar_label(item.id(), item.label(cx)).children(measure))
}

/// Centres the traffic lights on `center_y` (window y) and returns the zoom
/// button's right edge, or `None` when AppKit is not reachable.
fn place_traffic_lights(center_y: f32, window: &mut Window) -> Option<f32> {
    let button_height = platform::traffic_light_button_height(window)?;
    // gpui-pre 0.3.11 places the buttons `y` below the window top (see
    // `platform/macos.rs`), as Tauri's `target_y`.
    let top = traffic_light_top(center_y, button_height);
    #[cfg(target_os = "macos")]
    window.set_traffic_light_position(point(px(TRAFFIC_LIGHT_X), px(top)));
    #[cfg(not(target_os = "macos"))]
    let _ = top;
    platform::zoom_button_max_x(window)
}

/// Inputs of one traffic-light sync: label centre y, viewport size, fullscreen and the UI scale in
/// hundredths (the inset is divided by it, so a new scale syncs again).
type SyncKey = (Pixels, Size<Pixels>, bool, u32);

/// macOS traffic-light sync (`AppToolbar.vue` `syncTrafficLightsToToolbar`
/// and `measuredTrafficLightInset`).
#[derive(Default)]
pub(super) struct TrafficLights {
    /// `measuredTrafficLightInset`; `None` until the first measurement.
    inset: Option<f32>,
    /// Window bounds of the "New Connection" label (`newConnectionLabelEl`),
    /// written at prepaint.
    label: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The inputs of the last completed sync ([`Self::finish_sync`]); until
    /// one completes, every render retries. A change (label moved, window resized,
    /// fullscreen entered or left) syncs again, since GPUI re-places the
    /// buttons on resize and fullscreen exit.
    synced: Option<SyncKey>,
}

impl TrafficLights {
    /// The toolbar is the window's first row, so the label's window y is
    /// Vue's `targetRect.top - toolbarRect.top` plus half its height.
    fn sync_key(&self, window: &Window, ui_scale: f32) -> Option<SyncKey> {
        let label = self.label.get()?;
        Some((label.center().y, window.viewport_size(), window.is_fullscreen(), (ui_scale * 100.).round() as u32))
    }

    /// Ends one sync attempt for `key` and returns the inset to apply. A
    /// fullscreen key needs no measurement. Otherwise the attempt counts only
    /// with a zoom-button edge: without one (window not attached yet, AppKit
    /// recreated the buttons) `synced` stays as it was, so the next render
    /// tries again.
    fn finish_sync(&mut self, key: SyncKey, zoom_button_max_x: Option<f32>) -> Option<f32> {
        if key.2 {
            self.synced = Some(key);
            return None;
        }
        let max_x = zoom_button_max_x?;
        self.synced = Some(key);
        // `measuredTrafficLightInset`: `Math.ceil((zoom maxX + 8) / uiScale)`. The button edge is a
        // screen measurement; the toolbar padding is a design size, which the rem scales back.
        Some(traffic_light_inset(max_x, key.3 as f32 / 100.))
    }
}

/// `toolbar-action-button h-8 w-8`, 16 px icon, tooltip with the label.
fn icon_button(
    id: &'static str,
    icon: &'static str,
    tooltip: SharedString,
    theme: &DbxTheme,
    enabled: bool,
    active: bool,
) -> Stateful<Div> {
    let icon_color = if active { theme.primary } else { theme.foreground };
    icon_button_with(
        id,
        svg().path(icon).size(ds(16.)).text_color(icon_color).into_any_element(),
        tooltip,
        theme,
        enabled,
        active,
    )
}

/// The SQL Library icon: the book outline with the bookmark (or check) stroked on top
/// (`AppToolbar.vue:652-655`). `feedback` is the time since the last save, while it still runs.
fn sql_library_glyph(theme: &DbxTheme, panel_open: bool, feedback: Option<Duration>) -> AnyElement {
    let feedback_active = feedback.is_some_and(save_feedback::is_active);
    let color = if panel_open || feedback_active { theme.primary } else { theme.foreground };
    let phase = feedback
        .map_or(save_feedback::Phase::Bookmark, |elapsed| save_feedback::phase_at(elapsed, platform::reduce_motion()));
    let points = save_feedback::points(phase);
    div()
        .debug_selector(|| "toolbar-sql-library-icon".into())
        .relative()
        .size(ds(16.))
        .child(svg().path("icons/brand/sql-library-book.svg").size(ds(16.)).text_color(color))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    // The viewBox is 24 units on a 16 px icon; `stroke-width="2"` scales with it.
                    let scale = f32::from(bounds.size.width) / 24.;
                    let at =
                        |(x, y): (f32, f32)| point(bounds.origin.x + px(x * scale), bounds.origin.y + px(y * scale));
                    let mut path = gpui_kit::PathBuilder::stroke(px(scale * 2.));
                    path.move_to(at(points[0]));
                    let mut previous = points[0];
                    for corner in &points[1..] {
                        // The check shape repeats its end points: a zero-length segment draws nothing.
                        if (corner.0 - previous.0).abs() + (corner.1 - previous.1).abs() > 1e-3 {
                            path.line_to(at(*corner));
                            previous = *corner;
                        }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .into_any_element()
}

/// [`icon_button`] with its own glyph (the SQL Library's morphing icon).
fn icon_button_with(
    id: &'static str,
    glyph: AnyElement,
    tooltip: SharedString,
    theme: &DbxTheme,
    enabled: bool,
    active: bool,
) -> Stateful<Div> {
    let button = ghost(id, theme, enabled)
        .relative()
        .w(ds(TOOLBAR_BUTTON))
        .when(active, |button| button.bg(theme.accent))
        .child(glyph)
        // `.toolbar-panel-status`: 3 px primary dot, 3 px above the bottom.
        .when(active, |button| {
            button.child(
                div()
                    .debug_selector(move || format!("toolbar-{id}-status"))
                    .absolute()
                    .bottom(ds(3.))
                    .left(ds((TOOLBAR_BUTTON - 3.) / 2.))
                    .size(ds(3.))
                    .rounded_full()
                    .bg(theme.primary),
            )
        });
    with_tooltip(button, enabled, tooltip)
}

/// `LightDropdown` menu surface (`cn-menu-translucent` overrides).
pub(super) fn menu_surface(theme: &DbxTheme) -> Div {
    let (background, border, shadow) = if theme.dark {
        (gpui_kit::rgb(0x171717), gpui_kit::rgba(0xffffff1f), gpui_kit::rgba(0x00000073))
    } else {
        (gpui_kit::rgb(0xffffff), gpui_kit::rgba(0x0000001a), gpui_kit::rgba(0x0000001f))
    };
    v_flex()
        .min_w(ds(128.))
        .p_1()
        .rounded(theme.radius_md)
        .bg(background)
        .border_1()
        .border_color(border)
        .text_color(theme.popover_foreground)
        .shadow(vec![BoxShadow {
            color: hsla(shadow),
            offset: gpui_kit::point(Pixels::ZERO, shadow_px(12.)),
            blur_radius: shadow_px(32.),
            spread_radius: Pixels::ZERO,
            inset: false,
        }])
}

/// Shadow geometry is paint-only `Pixels` (`menu_surface` has no window): a 12 / 32 px blur that
/// does not follow the zoom.
fn shadow_px(n: f32) -> Pixels {
    px(n)
}

impl Workspace {
    pub(super) fn toolbar_items(cx: &App) -> ToolbarItems {
        cx.try_global::<EditorSettingsView>()
            .map_or_else(|| EditorSettingsView::defaults().toolbar_items(), EditorSettingsView::toolbar_items)
    }

    pub(super) fn render_toolbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let items = Self::toolbar_items(cx);
        let mode = theme::current_mode(cx);
        let sidebar_open = self.sidebar_open(cx);
        let settings_active = self.settings_tab_active(cx);
        // `shouldReserveMacTrafficLightInset`: macOS desktop, not fullscreen.
        let inset = if cfg!(target_os = "macos") && !window.is_fullscreen() {
            self.traffic_lights.inset.unwrap_or(TRAFFIC_LIGHT_INSET_FALLBACK)
        } else {
            8.
        };
        if cfg!(target_os = "macos") {
            let key = self.traffic_lights.sync_key(window, theme::ui_scale(cx));
            if key.is_some() && key != self.traffic_lights.synced {
                cx.defer_in(window, |this, window, cx| this.sync_traffic_lights(window, cx));
            }
        }

        let mut left = Vec::new();
        // `:show-sidebar-expand="!sidebarOpen && !isZenMode"` (`App.vue:3516`).
        if !sidebar_open && !self.zen_mode() {
            left.push(
                icon_button(
                    "expand-sidebar",
                    IconName::ChevronsRight.path(),
                    t(cx, "sidebar.expand"),
                    &theme,
                    true,
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_sidebar_open(true, cx)))
                .into_any_element(),
            );
        }
        let measure = self.measure_new_connection_label(cx);
        // `@new-connection="showConnectionDialog = true"` (`App.vue:3537`).
        left.push(
            text_button(ToolbarItem::NewConnection, &theme, true, Some(measure), cx)
                .on_click(cx.listener(|this, _, window, cx| this.new_connection(None, window, cx)))
                .into_any_element(),
        );
        // `@click="emit('new-query')" :disabled="!hasConnections"` (`AppToolbar.vue:557`).
        let can_new_query = self.can_new_query();
        left.push(
            text_button(ToolbarItem::NewQuery, &theme, can_new_query, None, cx)
                .when(can_new_query, |button| {
                    button.on_click(cx.listener(|this, _, window, cx| this.new_query(window, cx)))
                })
                .into_any_element(),
        );
        // `toolbarCollapsed` (`checkToolbarWidth`: toolbar `clientWidth` <
        // half of `visualViewport.width`) never holds: the toolbar spans the
        // whole viewport, and `uiScale` page zoom scales both sides alike. So
        // Data Transfer and Driver Manager always render here.
        for item in [ToolbarItem::DataTransfer, ToolbarItem::DriverManager] {
            if !item.visible(&items) {
                continue;
            }
            if item == ToolbarItem::DataTransfer {
                // `@click="emit('open-transfer')" :disabled="!hasConnections"` (`AppToolbar.vue:562-566`, R8).
                let enabled = self.can_open_data_transfer();
                left.push(
                    text_button(item, &theme, enabled, None, cx)
                        .when(enabled, |button| {
                            button
                                .on_click(cx.listener(|this, _, window, cx| this.open_data_transfer_blank(window, cx)))
                        })
                        .into_any_element(),
                );
            } else {
                left.push(text_button(item, &theme, false, None, cx).into_any_element());
            }
        }
        let dropdown = more_items(&items);
        if !dropdown.is_empty() {
            left.push(self.render_more(dropdown, window.viewport_size(), &theme, cx).into_any_element());
        }

        let mut right = Vec::new();
        for item in RIGHT_ITEMS {
            if !item.visible(&items) {
                continue;
            }
            let button = match item {
                // `<ExportProgressPopover />` (`AppToolbar.vue:622-624`): the button renders only while the
                // tracker has tasks, and draws its own panel.
                ToolbarItem::BackgroundTasks => {
                    if let Some(popover) = &self.tasks_popover {
                        right.push(popover.clone().into_any_element());
                    }
                    continue;
                }
                ToolbarItem::Theme => {
                    let icon = theme_icon(mode, theme.dark);
                    icon_button(item.id(), icon.path(), item.label(cx), &theme, true, false)
                        .on_click(cx.listener(|this, _, window, cx| this.cycle_theme_mode(window, cx)))
                }
                ToolbarItem::GitHub => icon_button(item.id(), GITHUB_ICON, item.label(cx), &theme, true, false)
                    .on_click(|_, _, cx| cx.open_url(GITHUB_URL)),
                _ => {
                    let icon = item.icon().expect("right-side items have icons");
                    // A panel toggle: enabled once its panel is mounted, active (`bg-accent`, primary
                    // icon, the 3 px status dot) while the panel is open.
                    let panel = item.right_panel().filter(|_| item.built());
                    let active = panel.is_some_and(|panel| self.right_panels.read(cx).is_open(panel));
                    let button = if item == ToolbarItem::SqlLibrary {
                        // The book with the morphing bookmark (`AppToolbar.vue:626-661`, Ruling R7).
                        let feedback = self.save_feedback_elapsed();
                        if feedback.is_some_and(save_feedback::is_running) {
                            window.request_animation_frame();
                        }
                        let glyph = sql_library_glyph(&theme, active, feedback);
                        icon_button_with(item.id(), glyph, item.label(cx), &theme, item.built(), active)
                    } else {
                        icon_button(item.id(), icon.path(), item.label(cx), &theme, item.built(), active)
                    };
                    match panel {
                        Some(panel) => {
                            button.on_click(cx.listener(move |this, _, _, cx| this.toggle_right_panel(panel, cx)))
                        }
                        None => button,
                    }
                }
            };
            right.push(button.into_any_element());
        }
        let settings = icon_button(
            ToolbarItem::Settings.id(),
            IconName::Settings.path(),
            t(cx, "settings.title"),
            &theme,
            true,
            settings_active,
        )
        .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx)));

        h_flex()
            .id("app-toolbar")
            .debug_selector(|| "app-toolbar".into())
            .h(ds(TOOLBAR_HEIGHT))
            .flex_shrink_0()
            .w_full()
            .items_center()
            .gap_1()
            .pl(ds(inset))
            .pr_2()
            .overflow_hidden()
            .bg(theme::toolbar_background(&theme))
            .border_b_1()
            .border_color(theme.border)
            .window_control_area(WindowControlArea::Drag)
            .children(left)
            .child(div().flex_1().h_full().window_control_area(WindowControlArea::Drag))
            .child(h_flex().min_w_0().items_center().gap_1().overflow_hidden().children(right))
            .child(settings)
            .children(
                Toast::message(cx)
                    .map(|message| render_toast(message, window.viewport_size(), window.rem_size(), &theme)),
            )
    }

    /// Records the "New Connection" label's window bounds at prepaint and,
    /// when they change, syncs the traffic lights (Vue's `ResizeObserver` →
    /// `scheduleTrafficLightSync`).
    fn measure_new_connection_label(&self, cx: &mut Context<Self>) -> AnyElement {
        let cell = self.traffic_lights.label.clone();
        let workspace = cx.weak_entity();
        canvas(
            move |bounds, window, cx| {
                if cell.replace(Some(bounds)) != Some(bounds) {
                    window.defer(cx, move |window, cx| {
                        workspace.update(cx, |this, cx| this.sync_traffic_lights(window, cx)).ok();
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .into_any_element()
    }

    /// `syncTrafficLightsToToolbar` + `set_macos_traffic_light_position`
    /// (`window_controls.rs:23-76`): centres the buttons on the "New
    /// Connection" label at x [`TRAFFIC_LIGHT_X`], then reserves the zoom
    /// button's measured right edge + 8 as the toolbar inset. Not in
    /// fullscreen (`shouldReserveMacTrafficLightInset`).
    fn sync_traffic_lights(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.traffic_lights.sync_key(window, theme::ui_scale(cx)) else {
            return;
        };
        if self.traffic_lights.synced == Some(key) {
            return;
        }
        let (center_y, _, fullscreen, _) = key;
        let measured = if fullscreen { None } else { place_traffic_lights(f32::from(center_y), window) };
        if let Some(inset) = self.traffic_lights.finish_sync(key, measured) {
            self.set_traffic_light_inset(inset, cx);
        }
    }

    /// Sets `measuredTrafficLightInset` (the toolbar's macOS left padding).
    pub fn set_traffic_light_inset(&mut self, inset: f32, cx: &mut Context<Self>) {
        if self.traffic_lights.inset != Some(inset) {
            self.traffic_lights.inset = Some(inset);
            cx.notify();
        }
    }

    /// Window y of the "New Connection" label centre, the traffic lights'
    /// target; `None` before the first layout.
    pub fn traffic_light_target_y(&self) -> Option<f32> {
        self.traffic_lights.label.get().map(|bounds| f32::from(bounds.center().y))
    }

    /// `useToast().toast(message, duration)`: shows `message`, replacing any
    /// current one, and hides it after `duration` unless replaced meanwhile.
    pub fn show_toast(&mut self, message: SharedString, duration: Duration, cx: &mut Context<Self>) {
        let toast = cx.default_global::<Toast>();
        toast.generation += 1;
        toast.message = Some(message);
        let generation = toast.generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(duration).await;
            let _ = this.update(cx, |_, cx| {
                let toast = cx.default_global::<Toast>();
                if toast.generation == generation {
                    toast.message = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// `AppToolbar.vue` `cycleThemeMode`: Light → Dark → Follow System, then
    /// `toast(\`${t("toolbar.theme")}: ${themeModeLabel(next)}\`, 1600)`.
    pub fn cycle_theme_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = theme::next_theme_mode(theme::current_mode(cx));
        theme::set_theme_mode(next, window, cx);
        let message = format!("{}: {}", t(cx, "toolbar.theme"), t(cx, theme_mode_label_key(next)));
        self.show_toast(message.into(), THEME_TOAST_DURATION, cx);
    }

    /// The "More" `LightDropdown`: trigger `h-8 rounded-[6px] px-2
    /// font-medium leading-none` with the label (`[&>span:first-child]:translate-y-px`,
    /// [`toolbar_label`] size) and a 12 px chevron at 50% opacity.
    fn render_more(
        &mut self,
        entries: Vec<ToolbarItem>,
        viewport: Size<Pixels>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let open = self.more_menu_open;
        let hover = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
        let trigger = h_flex()
            .id(ToolbarItem::More.id())
            .debug_selector(|| "toolbar-more".into())
            .h(ds(TOOLBAR_BUTTON))
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .px_2()
            .rounded(theme.radius_lg)
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.foreground)
            .hover(move |style| style.bg(hover))
            .on_click(cx.listener(|this, _, _, cx| {
                this.more_menu_open = !this.more_menu_open;
                cx.notify();
            }))
            .child(toolbar_label(ToolbarItem::More.id(), t(cx, "common.more")))
            .child(
                svg().path(IconName::ChevronDown.path()).size(ds(12.)).text_color(with_opacity(theme.foreground, 0.5)),
            );

        let bounds_cell = self.more_trigger_bounds.clone();
        let trigger = trigger.child(
            canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        );
        let menu_gap = ds_px_cx(4., cx);
        // `disabled: !props.hasSqlFileConnections` (TB:449, `App.vue:1082` `raw.sqlFile`).
        let sql_file_enabled = crate::sql_file_dialog::model::has_sql_file_connections(&self.saved_configs);
        let transfer_enabled = self.can_open_data_transfer();
        let menu = open.then(|| {
            let anchor = self.more_trigger_bounds.get();
            let (accent, accent_foreground) = (theme.accent, theme.accent_foreground);
            let rows = entries.into_iter().map(|item| {
                let icon = item.icon().map(|icon| {
                    svg().path(icon.path()).size(ds(12.)).flex_shrink_0().text_color(theme.muted_foreground)
                });
                // Execute SQL File is built (P3.8); Schema Diff and Data Compare open dialogs that are
                // not built yet.
                // Data Transfer's overflow row follows `hasConnections` (`AppToolbar.vue:421-427`).
                let enabled = match item {
                    ToolbarItem::SqlFile => sql_file_enabled,
                    ToolbarItem::DataTransfer => transfer_enabled,
                    _ => false,
                };
                // `LightDropdown.vue:191` item `gap-1.5 rounded-md px-1.5 py-1 text-sm
                // hover:bg-accent hover:text-accent-foreground disabled:opacity-50`
                // (Tailwind `text-sm`: 14 px on a 20 px line).
                super::text_sm(h_flex())
                    .id(item.id())
                    .debug_selector(move || format!("toolbar-more-{}", item.id()))
                    .w_full()
                    .gap(ds(6.))
                    .px(ds(6.))
                    .py_1()
                    .rounded(theme.radius_md)
                    .when(!enabled, |row| row.opacity(0.5))
                    .when(enabled, |row| {
                        row.cursor_pointer()
                            .hover(move |style| style.bg(accent).text_color(accent_foreground))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // `selectItem`: the menu closes, then `open-sql-file` (`App.vue:3550`) or
                                // `open-transfer` (`App.vue:3549`).
                                this.more_menu_open = false;
                                if item == ToolbarItem::DataTransfer {
                                    this.open_data_transfer_blank(window, cx);
                                } else {
                                    this.open_sql_file_dialog(None, window, cx);
                                }
                            }))
                    })
                    .children(icon)
                    .child(div().truncate().child(item.label(cx)))
            });
            // A window-sized backdrop closes the menu on any outside press,
            // including one on the trigger (as LightDropdown's outside click).
            // The menu opens 4 px below the trigger, aligned to its left edge.
            deferred(
                anchored().position(point(Pixels::ZERO, Pixels::ZERO)).child(
                    div()
                        .id("toolbar-more-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.more_menu_open = false;
                                cx.notify();
                            }),
                        )
                        .child(
                            menu_surface(theme)
                                .id("toolbar-more-menu")
                                .absolute()
                                .left(anchor.origin.x)
                                .top(anchor.origin.y + anchor.size.height + menu_gap)
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .children(rows),
                        ),
                ),
            )
            .with_priority(1)
        });
        div().relative().flex_shrink_0().child(trigger).children(menu)
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{px, size};

    use super::{SyncKey, TrafficLights};

    fn key(fullscreen: bool) -> SyncKey {
        scaled_key(fullscreen, 100)
    }

    fn scaled_key(fullscreen: bool, scale_hundredths: u32) -> SyncKey {
        (px(20.5), size(px(1280.), px(800.)), fullscreen, scale_hundredths)
    }

    /// `measuredTrafficLightInset` divides by `uiScale`: the zoom button's screen edge is the same,
    /// the toolbar padding (a design size the rem scales) shrinks.
    #[test]
    fn traffic_light_inset_divides_by_scale() {
        let mut lights = TrafficLights::default();
        assert_eq!(lights.finish_sync(scaled_key(false, 100), Some(70.)), Some(78.));
        // (70 + 8) / 1.25 = 62.4, rounded up.
        assert_eq!(lights.finish_sync(scaled_key(false, 125), Some(70.)), Some(63.));
        assert_eq!(lights.synced, Some(scaled_key(false, 125)));
        // (70 + 8) / 0.75 = 104.
        assert_eq!(lights.finish_sync(scaled_key(false, 75), Some(70.)), Some(104.));
        // A new scale is a new key, so the toolbar syncs again after a zoom.
        assert_ne!(scaled_key(false, 100), scaled_key(false, 125));
    }

    #[test]
    fn traffic_light_sync_without_measurement_stays_pending() {
        let mut lights = TrafficLights::default();
        // AppKit unreachable (window not attached yet, buttons recreated).
        assert_eq!(lights.finish_sync(key(false), None), None);
        assert_eq!(lights.synced, None, "a failed measurement must be retried");
        // The retry measures the zoom button at maxX 70: inset 78, done.
        assert_eq!(lights.finish_sync(key(false), Some(70.)), Some(78.));
        assert_eq!(lights.synced, Some(key(false)));
    }

    #[test]
    fn traffic_light_sync_in_fullscreen_needs_no_measurement() {
        let mut lights = TrafficLights::default();
        assert_eq!(lights.finish_sync(key(true), None), None);
        assert_eq!(lights.synced, Some(key(true)));
    }
}
