//! The Appearance section, `EditorSettingsDialog.vue:5844-6321`, top to bottom:
//! - top grid (3 columns): Language, Color Theme (hover preview; Reset and the custom colour pickers
//!   for the custom palette), UI Scale;
//! - font grid (2 columns): UI Font (hover preview), Data Grid Font ([`FontSelect`]);
//! - theme grid (2 columns, 1 below 34rem): Theme, Corner Style;
//! - separator, App Layout cards, separator;
//! - Tab Layout cards; Tab Placement / Tab Group / Tab Sort selects and their two description lines;
//! - Show Tray Icon, Quit on Close, Update Notifications rows;
//! - Icon Theme cards (1 column below 36rem); Background Image;
//! - separator, Toolbar: Exclusive Right Sidebar Panels and one switch per item.
//!
//! Which store each control writes, as in Vue:
//! - the palette, the corner style, the theme mode and the custom colours are `useTheme()` state
//!   and apply at once (`setThemePalette`, `setCornerStyle`, `setCustomUiColors`);
//! - everything else edits the settings draft and waits for Apply: UI scale (`editUiScale`), the two
//!   fonts, the tab options, Quit on Close (a desktop key), the toolbar switches.
//!
//! Still unbuilt, rendered disabled (50% opacity, no handlers, no tooltips) with the stored value:
//! Show Tray Icon, Update Notifications, Icon Theme and Background Image (P6 / P7, Ruling R5).

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use dbx_core::storage::DesktopIconTheme;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{img, relative, Entity, Image, ImageFormat};
use serde_json::{Map, Value};

use super::form::RowHelp;
use super::theme_customizer::BASIC_COLORS;
use super::*;
use crate::fonts::{DEFAULT_DATA_GRID_FONT_FAMILY, DEFAULT_UI_FONT_FAMILY};
use crate::settings::editor::{js_truthy, json_number, TabPlacement, ToolbarItems};
use crate::settings::fields::SettingsStoreKind;
use crate::settings::keys::{CORNER_STYLE, THEME_PALETTE};
use crate::widgets::font_select::{FontKind, FontSelect, FontSelectEvent};
use crate::workspace::metrics::{ds, ds_px};
use crate::workspace::text_xs;
use crate::workspace::ui_scale::percent_label;

pub use crate::fonts::{display_font_family, FONT_FAMILIES, SYSTEM_UI_FONT_FAMILY};

/// `@container (max-width: 34rem)`: the theme grid goes to one column.
const THEME_GRID_ONE_COLUMN_MAX: f32 = 544.;
/// `@container (max-width: 36rem)`: the icon theme grid goes to one column.
const ICON_GRID_ONE_COLUMN_MAX: f32 = 576.;

/// `uiScaleOptions` (`SD:677`).
pub const UI_SCALE_OPTIONS: [f64; 11] = [0.75, 0.9, 0.95, 1., 1.05, 1.1, 1.15, 1.2, 1.25, 1.5, 1.75];

/// `appCornerStyleOptions`: (value, label key, preview radius).
const CORNER_STYLES: [(&str, &str, f32); 3] = [
    ("none", "settings.cornerStyleNone", 0.),
    ("small", "settings.cornerStyleSmall", 4.),
    ("large", "settings.cornerStyleLarge", 10.),
];

/// `TOOLBAR_VISIBILITY_ITEMS` (`lib/settings/settingsSearch.ts`): key, then
/// an i18n key or a literal title.
pub const TOOLBAR_VISIBILITY_ITEMS: [(&str, Result<&str, &str>); 12] = [
    ("dataTransfer", Ok("transfer.dataTransfer")),
    ("driverManager", Ok("toolbar.driverManager")),
    ("sqlFile", Ok("sqlFile.title")),
    ("schemaDiff", Ok("diff.title")),
    ("dataCompare", Ok("dataCompare.title")),
    ("checkUpdates", Ok("updates.check")),
    ("sqlLibrary", Ok("sqlLibrary.title")),
    ("sqlFileTree", Ok("sqlFileTree.title")),
    ("history", Ok("history.title")),
    ("ai", Err("AI")),
    ("theme", Ok("toolbar.theme")),
    ("github", Err("GitHub")),
];

/// The element id of a toolbar item's switch (`toolbar-<key>`, as `settings-toolbar-<key>` here).
pub fn toolbar_switch_id(key: &str) -> &'static str {
    match key {
        "dataTransfer" => "settings-toolbar-dataTransfer",
        "driverManager" => "settings-toolbar-driverManager",
        "sqlFile" => "settings-toolbar-sqlFile",
        "schemaDiff" => "settings-toolbar-schemaDiff",
        "dataCompare" => "settings-toolbar-dataCompare",
        "checkUpdates" => "settings-toolbar-checkUpdates",
        "sqlLibrary" => "settings-toolbar-sqlLibrary",
        "sqlFileTree" => "settings-toolbar-sqlFileTree",
        "history" => "settings-toolbar-history",
        "ai" => "settings-toolbar-ai",
        "theme" => "settings-toolbar-theme",
        _ => "settings-toolbar-github",
    }
}

/// `public/icon-preview-{default,black}.png`.
static ICON_PREVIEW_DEFAULT: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../../../assets/images/icon-preview-default.png").to_vec(),
    ))
});
static ICON_PREVIEW_BLACK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        include_bytes!("../../../assets/images/icon-preview-black.png").to_vec(),
    ))
});

/// What each Appearance control shows, read from the stores the Vue page reads
/// (`settingsStore.editorSettings`, `desktopSettings`, `useTheme`).
#[derive(Debug, Clone, PartialEq)]
pub struct AppearanceValues {
    /// `dbx-theme-palette`: label key and preview colour.
    pub palette: (&'static str, u32),
    /// `Math.round(editUiScale * 100)%`.
    pub ui_scale_label: String,
    /// `displayUiFontFamily(editUiFontFamily)`: an i18n key or a font name.
    pub ui_font: Result<&'static str, String>,
    /// `displayFontFamily(editTableFontFamily)`.
    pub table_font: String,
    /// `dbx-corner-style`.
    pub corner_style: String,
    /// "scroll" or "wrap".
    pub tab_layout: &'static str,
    pub tab_placement_key: &'static str,
    pub tab_group_key: &'static str,
    pub tab_sort_key: &'static str,
    pub show_tray_icon: bool,
    pub quit_on_close: bool,
    pub update_notifications: bool,
    pub icon_theme_black: bool,
    pub background_file: Option<String>,
    pub background_mode_key: &'static str,
    /// `Math.round((1 - opacity) * 100)`.
    pub background_transparency: i64,
    pub background_blur: i64,
    pub toolbar: ToolbarItems,
}

impl AppearanceValues {
    pub fn read(cx: &App, desktop: &DesktopSettings) -> Self {
        let defaults;
        let view = match cx.try_global::<EditorSettingsView>() {
            Some(view) => view,
            None => {
                defaults = EditorSettingsView::defaults();
                &defaults
            }
        };
        let text = |key: &str| view.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let palette = cx.try_global::<SettingsStore>().map_or_else(|| "pearl".to_string(), |s| s.get(THEME_PALETTE));
        let palette = theme::palette(&palette);
        let ui_font = match text("uiFontFamily").unwrap_or(DEFAULT_UI_FONT_FAMILY) {
            SYSTEM_UI_FONT_FAMILY => Ok("settings.uiFontSystemDefault"),
            DEFAULT_UI_FONT_FAMILY => Ok("settings.uiFontAppDefault"),
            other => Err(display_font_family(other)),
        };
        let background = view.get("backgroundImage").and_then(Value::as_object);
        let background_field = |key: &str| background.and_then(|b| b.get(key));
        let opacity = background_field("opacity").and_then(Value::as_f64).unwrap_or(0.8);
        AppearanceValues {
            palette: (palette.label_key, palette.preview_color),
            ui_scale_label: percent_label(view.ui_scale()),
            ui_font,
            table_font: display_font_family(text("tableFontFamily").unwrap_or(DEFAULT_DATA_GRID_FONT_FAMILY)),
            corner_style: cx.try_global::<SettingsStore>().map_or_else(|| "large".to_string(), |s| s.get(CORNER_STYLE)),
            tab_layout: if view.tab_layout() == "wrap" { "wrap" } else { "scroll" },
            tab_placement_key: match view.tab_placement() {
                TabPlacement::Top => "settings.tabPlacementTop",
                TabPlacement::Bottom => "settings.tabPlacementBottom",
                TabPlacement::Left => "settings.tabPlacementLeft",
                TabPlacement::Right => "settings.tabPlacementRight",
            },
            // `normalizeTabGroupMode` / `normalizeTabSortMode`.
            tab_group_key: match text("tabGroupMode") {
                Some("database-type") => "settings.tabGroupDatabaseType",
                Some("database") => "settings.tabGroupDatabase",
                Some("connection") => "settings.tabGroupConnection",
                _ => "settings.tabGroupNone",
            },
            tab_sort_key: match text("tabSortMode") {
                Some("created-asc") => "settings.tabSortCreated",
                Some("title-asc") => "settings.tabSortTitle",
                _ => "settings.tabSortManual",
            },
            show_tray_icon: desktop.show_tray_icon,
            quit_on_close: desktop.quit_on_close,
            update_notifications: view.get("updateNotificationsEnabled") != Some(&Value::Bool(false)),
            icon_theme_black: desktop.icon_theme == DesktopIconTheme::Black,
            background_file: background_field("fileName").and_then(Value::as_str).map(str::to_string),
            background_mode_key: match background_field("displayMode").and_then(Value::as_str) {
                Some("fit") => "settings.backgroundImageModeFit",
                Some("stretch") => "settings.backgroundImageModeStretch",
                Some("center") => "settings.backgroundImageModeCenter",
                Some("tile") => "settings.backgroundImageModeTile",
                _ => "settings.backgroundImageModeFill",
            },
            background_transparency: ((1. - opacity) * 100.).round() as i64,
            background_blur: background_field("blur").and_then(Value::as_f64).unwrap_or(0.).round() as i64,
            toolbar: view.toolbar_items(),
        }
    }
}

/// An unbuilt control: its Vue markup at 50% opacity, without handlers.
fn unbuilt(id: &'static str, element: Div) -> Div {
    element.debug_selector(move || id.into()).opacity(0.5)
}

/// `CircleHelp` of `HelpTooltip` (`text-muted-foreground`), 12 or 14 px.
pub(super) fn help_icon(size: f32, theme: &DbxTheme) -> impl IntoElement {
    svg().path(IconName::CircleQuestionMark.path()).size(ds(size)).flex_shrink_0().text_color(theme.muted_foreground)
}

/// `HelpTooltip trigger-class="[&_svg]:h-3 [&_svg]:w-3"`: a 12 px icon with `text` in a tooltip.
fn small_help(id: &'static str, text: SharedString, theme: &DbxTheme) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
        .child(help_icon(12., theme))
}

pub(super) fn chevron(theme: &DbxTheme) -> impl IntoElement {
    svg().path(IconName::ChevronDown.path()).size(ds(16.)).flex_shrink_0().text_color(theme.muted_foreground)
}

/// `SelectTrigger` (`h-8 gap-1.5 pl-2.5 pr-2 text-sm`, `.dbx-control-chrome`)
/// with its value and the ChevronDown.
pub(super) fn select_trigger(value: impl IntoElement, gap: f32, theme: &DbxTheme) -> Div {
    text_sm(h_flex())
        .h(ds(32.))
        .w_full()
        .min_w_0()
        .justify_between()
        .gap(ds(6.))
        .pl(ds(10.))
        .pr(ds(8.))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.input)
        .bg(control_chrome(theme).0)
        .child(h_flex().min_w_0().gap(ds(gap)).child(value))
        .child(chevron(theme))
}

/// `Switch` (`.dbx-switch`, default size): 32 x 18.4 px, 16 px thumb moved 14 px when on.
pub(super) fn switch(checked: bool, theme: &DbxTheme) -> Div {
    let (border, track) = match (checked, theme.dark) {
        (true, _) => (theme.primary, theme.primary),
        (false, false) => (with_opacity(theme.border, 0.8), theme.input),
        (false, true) => (with_opacity(theme.border, 0.9), with_opacity(theme.input, 0.8)),
    };
    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .w(ds(32.))
        .h(ds(18.4))
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(track)
        .child(
            div()
                .size(ds(16.))
                .ml(ds(if checked { 14. } else { 0. }))
                .rounded_full()
                .bg(if checked { theme.primary_foreground } else { theme.background })
                .shadow(vec![BoxShadow {
                    color: hsla(with_opacity(theme.foreground, 0.18)),
                    offset: point(shadow_px(0.), shadow_px(1.)),
                    blur_radius: shadow_px(2.),
                    spread_radius: shadow_px(0.),
                    inset: false,
                }]),
        )
}

/// Shadow geometry is paint-only `Pixels`: a 1-2 px shadow does not follow the zoom.
fn shadow_px(n: f32) -> Pixels {
    px(n)
}

/// `Separator` (`h-px w-full bg-border`).
pub(super) fn separator(theme: &DbxTheme) -> Div {
    div().flex_shrink_0().h(ds(1.)).w_full().bg(theme.border)
}

/// `text-xs text-muted-foreground`.
pub(super) fn hint(text: impl Into<SharedString>, theme: &DbxTheme) -> Div {
    text_xs(div()).text_color(theme.muted_foreground).child(text.into())
}

/// `settings-item`: `flex items-center justify-between gap-4 rounded-md border
/// bg-muted/20 px-3 py-2`, label and description, then the switch.
fn switch_row(title: SharedString, description: SharedString, checked: bool, theme: &DbxTheme) -> Div {
    h_flex()
        .justify_between()
        .gap_4()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(with_opacity(theme.muted, 0.2))
        .px_3()
        .py_2()
        .child(v_flex().min_w_0().gap_1().child(label(title)).child(hint(description, theme)))
        .child(switch(checked, theme))
}

/// `settings-choice-card h-auto border p-3` (an outline `Button`).
fn choice_card(id: &'static str, selected: bool, enabled: bool, theme: &DbxTheme) -> Stateful<Div> {
    let card = div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .p_3()
        .rounded(theme.radius_md)
        .border_1();
    choice_chrome(card, selected, enabled, theme)
}

/// Card text: `text-sm font-medium` title over a `text-xs` muted description
/// (`truncate` for App Layout, wrapping otherwise).
fn card_text(title: SharedString, description: SharedString, truncate: bool, theme: &DbxTheme) -> Div {
    v_flex()
        .w_full()
        .min_w_0()
        .child(text_sm(div()).font_weight(FontWeight::MEDIUM).child(title))
        .child(hint(description, theme).when(truncate, |hint| hint.truncate()))
}

/// `Button variant="outline" size="sm" class="h-8"`.
pub(super) fn outline_sm_button(text: SharedString, theme: &DbxTheme) -> Div {
    let (border, background, _) = outline_colors(theme);
    h_flex()
        .flex_shrink_0()
        .h(ds(32.))
        .px(ds(10.))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(border)
        .bg(background)
        .text_size(ds(12.8))
        .font_weight(FontWeight::MEDIUM)
        .child(text)
}

/// `<input type="range" class="w-full accent-primary">` (WebKit: thin track,
/// primary fill, round thumb).
pub(super) fn range(fraction: f32, theme: &DbxTheme) -> Div {
    let fraction = fraction.clamp(0., 1.);
    div()
        .relative()
        .w_full()
        .h(ds(16.))
        .flex()
        .items_center()
        .child(
            div()
                .w_full()
                .h(ds(4.))
                .rounded_full()
                .bg(theme.input)
                .child(div().h_full().w(relative(fraction)).rounded_full().bg(theme.primary)),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left(relative(fraction))
                .ml(ds(-16. * fraction))
                .size(ds(16.))
                .rounded_full()
                .bg(gpui_kit::rgb(0xffffff))
                .border_1()
                .border_color(with_opacity(theme.foreground, 0.2)),
        )
}

/// The Appearance tab's own state: the two font selects, the palette menu and the custom colour
/// picker. Created when the tab first renders.
pub struct AppearanceTab {
    ui_font: Entity<FontSelect>,
    table_font: Entity<FontSelect>,
    palette_menu_open: bool,
    palette_trigger: Rc<Cell<Bounds<Pixels>>>,
    /// The custom colour whose picker is open (a `CUSTOM_UI_KEYS` entry).
    picker: Option<&'static str>,
    picker_anchors: HashMap<&'static str, Rc<Cell<Bounds<Pixels>>>>,
    hex_input: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

#[cfg(test)]
impl AppearanceTab {
    /// The UI font select (tests drive it).
    pub fn ui_font(&self) -> &Entity<FontSelect> {
        &self.ui_font
    }

    pub fn table_font(&self) -> &Entity<FontSelect> {
        &self.table_font
    }

    pub fn palette_menu_open(&self) -> bool {
        self.palette_menu_open
    }

    pub fn picker(&self) -> Option<&'static str> {
        self.picker
    }
}

impl AppearanceTab {
    fn anchor(&mut self, key: &'static str) -> Rc<Cell<Bounds<Pixels>>> {
        self.picker_anchors.entry(key).or_default().clone()
    }
}

impl SettingsPage {
    /// Creates the tab state on first use: the font selects start at the draft's values.
    pub(super) fn ensure_appearance_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.appearance_tab.is_some() {
            return;
        }
        let ui_stored = self.draft.text("uiFontFamily");
        let table_stored = self.draft.text("tableFontFamily");
        let ui_font = cx.new(|cx| FontSelect::new("settings-ui-font", FontKind::Ui, &ui_stored, window, cx));
        let table_font =
            cx.new(|cx| FontSelect::new("settings-data-grid-font", FontKind::Table, &table_stored, window, cx));
        let hex_input = cx.new(|cx| InputState::new(window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&ui_font, window, |this, _, event: &FontSelectEvent, window, cx| match event {
                // `onUiFontFamilyChange`: the draft takes it and the preview follows it.
                FontSelectEvent::Changed(value) => {
                    this.draft_mut(cx).set_editor("uiFontFamily", Value::from(value.as_str()));
                    theme::preview_ui_font(Some(value), window, cx);
                }
                // `previewUiFontOption`.
                FontSelectEvent::Hover(Some(value)) => theme::preview_ui_font(Some(value), window, cx),
                // `restoreUiFontFamilyPreview`: back to the draft's value.
                FontSelectEvent::Hover(None) | FontSelectEvent::Closed => {
                    let draft = this.draft.text("uiFontFamily");
                    theme::preview_ui_font(Some(&draft), window, cx);
                }
            }),
            cx.subscribe_in(&table_font, window, |this, _, event: &FontSelectEvent, _, cx| {
                // `onTableFontFamilyChange`.
                if let FontSelectEvent::Changed(value) = event {
                    this.draft_mut(cx).set_editor("tableFontFamily", Value::from(value.as_str()));
                }
            }),
            cx.subscribe_in(&hex_input, window, |this, input, event: &InputEvent, window, cx| {
                if let InputEvent::Change = event {
                    let text = input.read(cx).value().to_string();
                    if let (Some(key), true) =
                        (this.appearance_tab.as_ref().and_then(|tab| tab.picker), theme::is_hex_color(&text))
                    {
                        this.update_custom_ui_color(key, &text, window, cx);
                    }
                }
            }),
        ];
        self.appearance_tab = Some(AppearanceTab {
            ui_font,
            table_font,
            palette_menu_open: false,
            palette_trigger: Rc::new(Cell::new(Bounds::default())),
            picker: None,
            picker_anchors: HashMap::new(),
            hex_input,
            _subscriptions: subscriptions,
        });
    }

    /// Puts the draft's fonts back into the selects (Reset Defaults, Apply, Discard).
    pub(super) fn sync_appearance_fonts(&mut self, cx: &mut Context<Self>) {
        let (ui, table) = (self.draft.text("uiFontFamily"), self.draft.text("tableFontFamily"));
        if let Some(tab) = self.appearance_tab.as_ref() {
            tab.ui_font.update(cx, |select, cx| select.set_value(&ui, cx));
            tab.table_font.update(cx, |select, cx| select.set_value(&table, cx));
        }
    }

    /// `onThemePaletteSelect`.
    pub fn choose_palette(&mut self, palette: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.appearance_tab.as_mut() {
            tab.palette_menu_open = false;
        }
        theme::set_palette(palette, window, cx);
        cx.notify();
    }

    /// `previewThemePalette` / `clearThemePalettePreview`.
    pub fn preview_palette(&mut self, palette: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        theme::preview_palette(palette, window, cx);
        cx.notify();
    }

    /// `onThemePaletteOpenChange`: closing the menu clears the preview.
    fn toggle_palette_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.appearance_tab.as_mut() else { return };
        tab.palette_menu_open = !tab.palette_menu_open;
        let open = tab.palette_menu_open;
        if open {
            window.focus(&self.focus_handle, cx);
        } else {
            theme::preview_palette(None, window, cx);
        }
        cx.notify();
    }

    fn close_palette_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.appearance_tab.as_mut() {
            tab.palette_menu_open = false;
        }
        theme::preview_palette(None, window, cx);
        cx.notify();
    }

    /// `updateCustomUiColor`: `setCustomUiColors({ ...activeCustomUiColors, [key]: value })`.
    pub fn update_custom_ui_color(&mut self, key: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let dark = DbxTheme::get(cx).dark;
        let colors = theme::active_custom_ui_colors(dark, cx).with(key, value);
        theme::set_custom_ui_colors(&colors, dark, window, cx);
        cx.notify();
    }

    /// `resetCustomUiColors`.
    pub fn reset_custom_ui_colors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dark = DbxTheme::get(cx).dark;
        theme::reset_custom_ui_colors(dark, window, cx);
        cx.notify();
    }

    fn toggle_picker(&mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let dark = DbxTheme::get(cx).dark;
        let current = theme::active_custom_ui_colors(dark, cx).get(key).to_string();
        let Some(tab) = self.appearance_tab.as_mut() else { return };
        tab.picker = if tab.picker == Some(key) { None } else { Some(key) };
        if tab.picker.is_some() {
            tab.hex_input.update(cx, |input, cx| input.set_value(current, window, cx));
        }
        cx.notify();
    }

    fn close_picker(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.appearance_tab.as_mut() {
            if tab.picker.take().is_some() {
                cx.notify();
            }
        }
    }

    /// `setCornerStyle`.
    pub fn choose_corner_style(&mut self, style: &str, window: &mut Window, cx: &mut Context<Self>) {
        theme::set_corner_style(style, window, cx);
        cx.notify();
    }

    /// The toolbar item switch value (`editToolbarItems[key]`, `exclusiveRightSidebarPanels !== false`).
    fn toolbar_item(&self, key: &str) -> bool {
        match self.draft.value("toolbarItems").get(key) {
            Some(value) => js_truthy(value),
            None => true,
        }
    }

    /// A toolbar switch flips its flag in the draft's `toolbarItems` object.
    pub fn toggle_toolbar_item(&mut self, key: &'static str, cx: &mut Context<Self>) {
        let mut items: Map<String, Value> = match self.draft.value("toolbarItems") {
            Value::Object(items) => items,
            _ => Map::new(),
        };
        let next = !self.toolbar_item(key);
        items.insert(key.to_string(), Value::Bool(next));
        self.draft_mut(cx).set_editor("toolbarItems", Value::Object(items));
    }

    pub(super) fn render_appearance(
        &mut self,
        viewport: Size<Pixels>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let values = AppearanceValues::read(cx, self.draft.base_desktop());
        let width = self.section_width.get();
        // The measured width is window px; the breakpoints are design px at the current rem (R1).
        let scale = crate::workspace::metrics::rem_scale(cx);
        let narrow = move |max: f32| width > Pixels::ZERO && width <= px(max * scale);
        let buckets =
            move |w: Pixels| (w <= px(THEME_GRID_ONE_COLUMN_MAX * scale), w <= px(ICON_GRID_ONE_COLUMN_MAX * scale));
        let width_cell = self.section_width.clone();
        let measure = canvas(
            move |bounds, window, _| {
                let before = width_cell.get();
                width_cell.set(bounds.size.width);
                if before <= Pixels::ZERO || buckets(before) != buckets(bounds.size.width) {
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let top_grid = self.render_top_grid(viewport, theme, cx);
        let font_grid = self.render_font_grid(theme, cx);
        let theme_grid = self.render_theme_grid(narrow(THEME_GRID_ONE_COLUMN_MAX), theme, cx);
        let layout = self.render_app_layout(theme, cx);
        let tab_layout = self.render_tab_layout(theme, cx);
        let tab_organization = self.render_tab_organization(theme, cx);
        let quit_on_close = form::form_row(
            "settings-quit-on-close-row",
            t(cx, "settings.quitOnClose"),
            RowHelp::Below(t(cx, "settings.quitOnCloseDescription")),
            self.form_switch("settings-quit-on-close", SettingsStoreKind::Desktop, "quit_on_close", true, theme, cx),
            theme,
        );
        let toolbar = self.render_toolbar_items(theme, cx);

        v_flex()
            .debug_selector(|| "settings-appearance".into())
            .relative()
            .gap_4()
            .py_2()
            .child(measure)
            .child(top_grid)
            .child(font_grid)
            .child(theme_grid)
            .child(separator(theme))
            .child(layout)
            .child(separator(theme))
            .child(tab_layout)
            .child(tab_organization)
            .child(unbuilt(
                "settings-show-tray-icon",
                switch_row(
                    t(cx, "settings.showTrayIcon"),
                    t(cx, "settings.showTrayIconDescription"),
                    values.show_tray_icon,
                    theme,
                ),
            ))
            .child(quit_on_close)
            .child(unbuilt(
                "settings-update-notifications",
                switch_row(
                    t(cx, "settings.updateNotificationsEnabled"),
                    t(cx, "settings.updateNotificationsEnabledDescription"),
                    values.update_notifications,
                    theme,
                ),
            ))
            .child(render_icon_theme(&values, narrow(ICON_GRID_ONE_COLUMN_MAX), theme, cx))
            .child(render_background_image(&values, theme, cx))
            .child(separator(theme))
            .child(toolbar)
    }

    /// `.settings-appearance-top-grid`: three equal columns, `column-gap: 0.75rem`,
    /// `row-gap: 1rem`: Language, Color Theme, UI Scale, then (custom palette) the editing label
    /// and the five colour pickers.
    fn render_top_grid(&mut self, viewport: Size<Pixels>, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let label_row = |content: Div| h_flex().h(ds(36.)).items_end().child(content);
        let effective = theme::effective_palette(cx);
        let option = theme::palette(&effective);
        let palette_trigger = self.appearance_tab.as_ref().map(|tab| tab.palette_trigger.clone()).unwrap_or_default();
        let trigger_bounds = palette_trigger.clone();
        let open = self.appearance_tab.as_ref().is_some_and(|tab| tab.palette_menu_open);
        let trigger = select_trigger(
            h_flex()
                .min_w_0()
                .gap_1()
                .child(palette_dot(option.preview_color, theme))
                .child(div().min_w_0().truncate().child(t(cx, option.label_key))),
            4.,
            theme,
        )
        .id("settings-color-theme")
        .debug_selector(|| "settings-color-theme".into())
        .relative()
        .when(open, |trigger| trigger.border_color(theme.ring))
        .on_click(cx.listener(|this, _, window, cx| this.toggle_palette_menu(window, cx)))
        .child(
            canvas(move |bounds, _, _| trigger_bounds.set(bounds), |_, _, _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        );
        let custom = effective == "custom";
        let color_theme = v_flex()
            .flex_1()
            .min_w_0()
            .child(label_row(label(t(cx, "settings.colorTheme")).line_height(ds(17.5))))
            .child(h_flex().mt_2().gap_2().child(div().min_w_0().flex_1().child(trigger)).when(custom, |row| {
                row.child(
                    outline_sm_button(t(cx, "settings.customUiReset"), theme)
                        .id("settings-custom-ui-reset")
                        .debug_selector(|| "settings-custom-ui-reset".into())
                        .on_click(cx.listener(|this, _, window, cx| this.reset_custom_ui_colors(window, cx))),
                )
            }));
        let scale_options: Vec<(Value, SharedString)> =
            UI_SCALE_OPTIONS.iter().map(|scale| (json_number(*scale), percent_label(*scale as f32).into())).collect();
        let scale_select =
            self.form_select("settings-ui-scale", SettingsStoreKind::Editor, "uiScale", scale_options, None, theme, cx);
        let ui_scale = v_flex()
            .flex_1()
            .min_w_0()
            .child(label_row(
                h_flex()
                    .min_w_0()
                    .gap_1()
                    .child(label(t(cx, "settings.uiScale")).line_height(ds(17.5)))
                    .child(small_help("settings-ui-scale-help", t(cx, "settings.uiScaleDescription"), theme)),
            ))
            .child(div().mt_2().child(scale_select));
        let mut cells: Vec<AnyElement> = vec![
            self.render_language_field(viewport, theme, cx).flex_1().min_w_0().into_any_element(),
            color_theme.into_any_element(),
            ui_scale.into_any_element(),
        ];
        if custom {
            cells.extend(self.render_custom_colors(theme, cx));
        }
        let mut grid = v_flex().gap_4();
        let mut cells = cells.into_iter().peekable();
        while cells.peek().is_some() {
            let mut row = h_flex().items_start().gap(ds(12.));
            let mut taken = 0;
            for cell in cells.by_ref().take(3) {
                row = row.child(cell);
                taken += 1;
            }
            // An incomplete last row keeps three columns.
            for _ in taken..3 {
                row = row.child(div().flex_1().min_w_0());
            }
            grid = grid.child(row);
        }
        div().child(grid)
    }

    /// The custom palette's editing label and colour pickers (`APP_CUSTOM_UI_COLOR_DEFS`).
    fn render_custom_colors(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let dark = theme.dark;
        let colors = theme::active_custom_ui_colors(dark, cx);
        let mut cells: Vec<AnyElement> = vec![h_flex()
            .flex_1()
            .min_w_0()
            .h(ds(36.))
            .child(
                text_xs(div())
                    .min_w_0()
                    .truncate()
                    .text_color(theme.muted_foreground)
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(cx, if dark { "settings.customUiEditingDark" } else { "settings.customUiEditingLight" })),
            )
            .into_any_element()];
        for (key, _, label_key) in theme::CUSTOM_UI_COLOR_DEFS {
            let value = colors.get(key).to_string();
            let anchor = self.appearance_tab.as_mut().map(|tab| tab.anchor(key)).unwrap_or_default();
            let swatch_id: &'static str = custom_swatch_id(key);
            let swatch = div()
                .id(swatch_id)
                .debug_selector(move || swatch_id.into())
                .flex_shrink_0()
                .w(ds(40.))
                .h(ds(24.))
                .rounded(ds(4.))
                .border_1()
                .border_color(theme.border)
                .p(ds(2.))
                .on_click(cx.listener(move |this, _, window, cx| this.toggle_picker(key, window, cx)))
                .child(div().size_full().rounded(ds(2.)).bg(theme::parse_hex(&value)))
                .child(
                    canvas(move |bounds, _, _| anchor.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
                .relative();
            cells.push(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .h(ds(36.))
                    .justify_between()
                    .gap_2()
                    .child(
                        text_xs(div())
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, label_key)),
                    )
                    .child(swatch)
                    .into_any_element(),
            );
        }
        cells
    }

    /// The colour picker card of the open custom colour: the basic palette and the hex field.
    pub(super) fn render_custom_picker(
        &self,
        viewport: Size<Pixels>,
        window: &Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let tab = self.appearance_tab.as_ref()?;
        let key = tab.picker?;
        let anchor = tab.picker_anchors.get(key)?.get();
        let dark = theme.dark;
        let value = theme::active_custom_ui_colors(dark, cx).get(key).to_string();
        let rows = BASIC_COLORS.iter().map(|row| {
            h_flex().gap_1().children(row.iter().map(|color| {
                let color: &'static str = color;
                div()
                    .id(SharedString::from(format!("settings-custom-ui-basic-{color}")))
                    .size(ds(20.))
                    .rounded(ds(2.))
                    .border_1()
                    .border_color(with_opacity(theme.border, 0.5))
                    .bg(theme::parse_hex(color))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.update_custom_ui_color(key, color, window, cx);
                        if let Some(tab) = this.appearance_tab.as_ref() {
                            tab.hex_input.update(cx, |input, cx| input.set_value(color, window, cx));
                        }
                    }))
            }))
        });
        let card_width = ds_px(176., window);
        let left = (anchor.right() - card_width).max(Pixels::ZERO);
        Some(
            deferred(
                anchored().position(point(Pixels::ZERO, Pixels::ZERO)).child(
                    div()
                        .id("settings-custom-ui-picker-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_picker(cx)))
                        .child(
                            v_flex()
                                .id("settings-custom-ui-picker")
                                .debug_selector(|| "settings-custom-ui-picker".into())
                                .absolute()
                                .left(left)
                                .top(anchor.bottom() + ds_px(4., window))
                                .p_2()
                                .rounded(theme.radius_lg)
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.popover)
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(v_flex().gap_1().children(rows))
                                .child(
                                    h_flex()
                                        .mt_2()
                                        .pt_2()
                                        .gap_2()
                                        .border_t_1()
                                        .border_color(theme.border)
                                        .child(div().size(ds(24.)).rounded(ds(2.)).bg(theme::parse_hex(&value)))
                                        .child(
                                            div()
                                                .w(ds(80.))
                                                .child(Input::new(&tab.hex_input).h(ds(22.)).text_size(ds(12.)).px_2()),
                                        ),
                                ),
                        ),
                ),
            )
            .with_priority(2),
        )
    }

    /// The Color Theme select's `SelectContent`: one row per palette with its colour dot; the
    /// pointer over a row previews it, leaving the menu clears the preview.
    pub(super) fn render_palette_menu(
        &self,
        viewport: Size<Pixels>,
        window: &Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let tab = self.appearance_tab.as_ref().filter(|tab| tab.palette_menu_open)?;
        let anchor = tab.palette_trigger.get();
        let saved = theme::saved_palette(cx);
        let (surface, border, shadow) = menu_chrome(theme);
        let (item_hover_bg, item_hover_fg) = if theme.dark {
            (gpui_kit::rgba(0xffffff1f), gpui_kit::rgb(0xf5f5f5))
        } else {
            (gpui_kit::rgba(0x17171714), gpui_kit::rgb(0x171717))
        };
        let foreground = theme.popover_foreground;
        let rows = theme::APP_THEME_PALETTES.iter().enumerate().map(|(index, option)| {
            let value = option.value;
            let selector = format!("settings-color-theme-option-{value}");
            text_sm(h_flex())
                .id(("settings-color-theme-option", index))
                .debug_selector(move || selector.clone())
                .relative()
                .w_full()
                .gap_2()
                .py(ds(6.))
                .pl_2()
                .pr(ds(32.))
                .rounded(theme.radius_md)
                .text_color(foreground)
                .hover(move |style| style.bg(item_hover_bg).text_color(item_hover_fg))
                .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                    // `@pointerenter="previewThemePalette(option.value)"`.
                    if *hovered {
                        this.preview_palette(Some(value), window, cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.choose_palette(value, window, cx)))
                .child(palette_dot(option.preview_color, theme))
                .child(t(cx, option.label_key))
                .when(value == saved, |row| {
                    row.child(
                        svg()
                            .path(IconName::Check.path())
                            .absolute()
                            .right(ds(8.))
                            .size(ds(16.))
                            .text_color(foreground),
                    )
                })
        });
        Some(
            deferred(
                anchored().position(point(Pixels::ZERO, Pixels::ZERO)).child(
                    div()
                        .id("settings-color-theme-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.close_palette_menu(window, cx)),
                        )
                        .child(
                            v_flex()
                                .id("settings-color-theme-menu")
                                .debug_selector(|| "settings-color-theme-menu".into())
                                .track_focus(&self.focus_handle)
                                .absolute()
                                .left(anchor.origin.x)
                                .top(anchor.bottom() + ds_px(4., window))
                                .min_w(anchor.size.width)
                                .max_h(ds_px(384., window))
                                .overflow_y_scroll()
                                .p_1()
                                .rounded(theme.radius_md)
                                .border_1()
                                .border_color(border)
                                .bg(surface)
                                .shadow(vec![BoxShadow {
                                    color: hsla(shadow),
                                    offset: point(Pixels::ZERO, shadow_px(12.)),
                                    blur_radius: shadow_px(32.),
                                    spread_radius: Pixels::ZERO,
                                    inset: false,
                                }])
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_hover(cx.listener(|_, hovered: &bool, window, cx| {
                                    // `@pointerleave="clearThemePalettePreview"`.
                                    if !*hovered {
                                        theme::preview_palette(None, window, cx);
                                        cx.notify();
                                    }
                                }))
                                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                    if event.keystroke.key == "escape" {
                                        this.close_palette_menu(window, cx);
                                    }
                                }))
                                .children(rows),
                        ),
                ),
            )
            .with_priority(1),
        )
    }

    /// UI Font and Data Grid Font (`grid gap-3 md:grid-cols-2`).
    fn render_font_grid(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let selects = self.appearance_tab.as_ref().map(|tab| (tab.ui_font.clone(), tab.table_font.clone()));
        let field = |title: &str, help_id: &'static str, help: &str, select: Option<Entity<FontSelect>>| {
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .child(h_flex().min_w_0().gap_1().child(label(t(cx, title)).line_height(ds(17.5))).child(small_help(
                    help_id,
                    t(cx, help),
                    theme,
                )))
                .children(select)
        };
        let (ui, table) = match selects {
            Some((ui, table)) => (Some(ui), Some(table)),
            None => (None, None),
        };
        h_flex()
            .items_start()
            .gap_3()
            .child(field("settings.uiFontFamily", "settings-ui-font-help", "settings.uiFontFamilyDescription", ui))
            .child(field(
                "settings.dataGridFontFamily",
                "settings-data-grid-font-help",
                "settings.dataGridFontFamilyDescription",
                table,
            ))
    }

    /// `.settings-appearance-theme-grid`: Theme, then Corner Style.
    fn render_theme_grid(&self, one_column: bool, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let current = theme::corner_style(cx);
        let corners = CORNER_STYLES.iter().map(|(value, key, radius)| {
            let value: &'static str = *value;
            choice_button(
                format!("settings-corner-style-{value}").into(),
                value == theme::normalize_corner_style(&current),
                true,
                theme,
            )
            .rounded(ds(*radius))
            .on_click(cx.listener(move |this, _, window, cx| this.choose_corner_style(value, window, cx)))
            .child(t(cx, key))
        });
        let corner_style = v_flex()
            .flex_1()
            .min_w_0()
            .gap(ds(10.))
            .debug_selector(|| "settings-corner-style".into())
            .child(label(t(cx, "settings.cornerStyle")))
            .child(h_flex().flex_wrap().gap_2().children(corners));
        let grid = div().flex().gap(ds(12.));
        if one_column { grid.flex_col() } else { grid.flex_row().items_start() }
            .child(self.render_theme_group(theme, cx).flex_1().min_w_0())
            .child(corner_style)
    }

    /// App Layout cards: `setAppLayout` changes the draft (built).
    fn render_app_layout(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let choice = self.app_layout_choice(cx);
        let cards = [
            (
                AppLayout::Separated,
                "settings-app-layout-separated",
                "settings.appLayoutSeparated",
                "settings.appLayoutSeparatedDescription",
            ),
            (
                AppLayout::Classic,
                "settings-app-layout-classic",
                "settings.appLayoutClassic",
                "settings.appLayoutClassicDescription",
            ),
        ]
        .map(|(layout, id, title, description)| {
            choice_card(id, choice == layout, true, theme)
                .on_click(cx.listener(move |this, _, _, cx| this.choose_app_layout(layout, cx)))
                .child(card_text(t(cx, title), t(cx, description), true, theme))
        });
        v_flex()
            .gap(ds(10.))
            .child(label(t(cx, "settings.appLayout")))
            .child(div().flex().flex_row().gap(ds(10.)).children(cards))
    }

    /// Tab Layout cards (Scroll / Wrap): `setTabLayout` edits the draft.
    fn render_tab_layout(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let current = self.draft.text("tabLayout");
        let cards = [
            ("scroll", "settings-tab-layout-scroll", "settings.tabLayoutScroll", "settings.tabLayoutScrollDescription"),
            ("wrap", "settings-tab-layout-wrap", "settings.tabLayoutWrap", "settings.tabLayoutWrapDescription"),
        ]
        .map(|(value, id, title, description)| {
            choice_card(id, current == value, true, theme)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.draft_mut(cx).set_editor("tabLayout", Value::from(value));
                }))
                .child(card_text(t(cx, title), t(cx, description), false, theme))
        });
        v_flex()
            .debug_selector(|| "settings-tab-layout".into())
            .gap(ds(10.))
            .child(label(t(cx, "settings.tabLayout")))
            .child(div().flex().flex_row().gap(ds(10.)).children(cards))
    }

    /// Tab Placement / Tab Group / Tab Sort (`grid gap-4 md:grid-cols-3`), then the two
    /// description lines.
    fn render_tab_organization(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        type Options = [(&'static str, &'static str); 4];
        let placement: Options = [
            ("top", "settings.tabPlacementTop"),
            ("bottom", "settings.tabPlacementBottom"),
            ("left", "settings.tabPlacementLeft"),
            ("right", "settings.tabPlacementRight"),
        ];
        let group: Options = [
            ("none", "settings.tabGroupNone"),
            ("database-type", "settings.tabGroupDatabaseType"),
            ("database", "settings.tabGroupDatabase"),
            ("connection", "settings.tabGroupConnection"),
        ];
        let sort: [(&str, &str); 3] = [
            ("manual", "settings.tabSortManual"),
            ("created-asc", "settings.tabSortCreated"),
            ("title-asc", "settings.tabSortTitle"),
        ];
        let mut field = |id: &'static str, title: &str, key: &'static str, options: &[(&'static str, &'static str)]| {
            let options = options.iter().map(|(value, label_key)| (Value::from(*value), t(cx, label_key))).collect();
            let select = self.form_select(id, SettingsStoreKind::Editor, key, options, None, theme, cx);
            v_flex().flex_1().min_w_0().gap_2().child(label(t(cx, title))).child(select)
        };
        let placement = field("settings-tab-placement", "settings.tabPlacement", "tabPlacement", &placement);
        let group = field("settings-tab-group", "settings.tabGroup", "tabGroupMode", &group);
        let sort = field("settings-tab-sort", "settings.tabSort", "tabSortMode", &sort);
        v_flex().gap(ds(10.)).child(h_flex().items_start().gap_4().child(placement).child(group).child(sort)).child(
            v_flex()
                .gap_1()
                .child(hint(t(cx, "settings.tabPlacementDescription"), theme))
                .child(hint(t(cx, "settings.tabOrganizationDescription"), theme)),
        )
    }

    /// Toolbar: title with help, Exclusive Right Sidebar Panels, then one switch per
    /// `TOOLBAR_VISIBILITY_ITEMS` entry (`grid grid-cols-3 gap-2 mt-2`).
    fn render_toolbar_items(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let toggle = |id: &'static str, key: &'static str, cx: &mut Context<Self>| {
            let checked = self.toolbar_item(key);
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex_shrink_0()
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_toolbar_item(key, cx)))
                .child(switch(checked, theme))
        };
        let exclusive = h_flex()
            .justify_between()
            .gap_4()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(with_opacity(theme.border, 0.6))
            .p_3()
            .child(
                v_flex()
                    .min_w_0()
                    .gap_1()
                    .child(label(t(cx, "settings.exclusiveRightSidebarPanels")))
                    .child(hint(t(cx, "settings.exclusiveRightSidebarPanelsDescription"), theme)),
            )
            .child(toggle("settings-exclusive-right-sidebar-panels", "exclusiveRightSidebarPanels", cx));
        let items: Vec<Div> = TOOLBAR_VISIBILITY_ITEMS
            .iter()
            .map(|(key, title)| {
                let title: SharedString = match title {
                    Ok(i18n_key) => t(cx, i18n_key),
                    Err(literal) => (*literal).into(),
                };
                let key: &'static str = *key;
                h_flex().flex_1().min_w_0().gap_2().child(toggle(toolbar_switch_id(key), key, cx)).child(label(title))
            })
            .collect();
        let mut rows = Vec::new();
        let mut items = items.into_iter().peekable();
        while items.peek().is_some() {
            let row: Vec<Div> = items.by_ref().take(3).collect();
            rows.push(h_flex().gap_2().children(row));
        }
        v_flex()
            .gap_2()
            .child(h_flex().gap_2().child(label(t(cx, "settings.toolbarTitle"))).child(super::form::help_tooltip(
                "settings-toolbar-help".into(),
                t(cx, "settings.toolbarHiddenHint"),
                theme,
            )))
            .child(exclusive)
            // `mt-2` on top of `space-y-2`.
            .child(v_flex().mt_2().gap_2().children(rows))
    }
}

/// Leaving the page drops the palette and UI font previews (`settingsVisible` watcher,
/// `clearThemePalettePreview`, `clearUiFontFamilyPreview`).
pub(super) fn clear_previews(cx: &mut App) {
    let windows = cx.windows();
    cx.defer(move |cx| {
        for window in windows {
            let _ = window.update(cx, |_, window, cx| {
                theme::preview_palette(None, window, cx);
                theme::preview_ui_font(None, window, cx);
            });
        }
    });
}

/// The element id of a custom colour's swatch.
fn custom_swatch_id(key: &str) -> &'static str {
    match key {
        "background" => "settings-custom-ui-background",
        "foreground" => "settings-custom-ui-foreground",
        "primary" => "settings-custom-ui-primary",
        "border" => "settings-custom-ui-border",
        _ => "settings-custom-ui-sidebar",
    }
}

/// `h-3 w-3 shrink-0 rounded-full border border-border` with the palette's preview colour.
fn palette_dot(color: u32, theme: &DbxTheme) -> Div {
    div().size(ds(12.)).flex_shrink_0().rounded_full().border_1().border_color(theme.border).bg(gpui_kit::rgb(color))
}

/// Icon Theme cards (`settings-appearance-choice-grid settings-icon-theme-grid`).
fn render_icon_theme(values: &AppearanceValues, one_column: bool, theme: &DbxTheme, cx: &App) -> Div {
    let black_description = if cfg!(target_os = "macos") {
        t(cx, "settings.iconThemeBlackDescriptionMac")
    } else {
        t(cx, "settings.iconThemeBlackDescription")
    };
    let cards = [
        (
            "settings-icon-theme-default",
            false,
            ICON_PREVIEW_DEFAULT.clone(),
            t(cx, "settings.iconThemeDefault"),
            t(cx, "settings.iconThemeDefaultDescription"),
        ),
        (
            "settings-icon-theme-black",
            true,
            ICON_PREVIEW_BLACK.clone(),
            t(cx, "settings.iconThemeBlack"),
            black_description,
        ),
    ]
    .map(|(id, black, image, title, description)| {
        choice_card(id, values.icon_theme_black == black, false, theme).child(
            h_flex().w_full().min_w_0().gap_3().child(img(image).size(ds(48.)).flex_shrink_0()).child(card_text(
                title,
                description,
                false,
                theme,
            )),
        )
    });
    let grid = div().flex().gap(ds(10.));
    unbuilt(
        "settings-icon-theme",
        v_flex()
            .gap(ds(10.))
            .child(label(t(cx, "settings.iconTheme")))
            .child(if one_column { grid.flex_col() } else { grid.flex_row() }.children(cards)),
    )
}

/// Background Image: description, Choose + file name, Display Mode select,
/// Transparency and Blur sliders.
fn render_background_image(values: &AppearanceValues, theme: &DbxTheme, cx: &App) -> Div {
    let slider = |title: &str, value: String, fraction: f32| {
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(hint(t(cx, title), theme).line_height(ds(12.)).font_weight(FontWeight::MEDIUM))
                    .child(hint(value, theme)),
            )
            .child(range(fraction, theme))
    };
    let file = match &values.background_file {
        Some(name) => hint(name.clone(), theme).min_w_0().truncate(),
        None => hint(t(cx, "settings.backgroundImageNone"), theme),
    };
    unbuilt(
        "settings-background-image",
        v_flex()
            .gap(ds(10.))
            .child(label(t(cx, "settings.backgroundImage")))
            .child(hint(t(cx, "settings.backgroundImageDescription"), theme))
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(outline_sm_button(t(cx, "settings.backgroundImageChoose"), theme))
                    .child(file),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(label(t(cx, "settings.backgroundImageDisplayMode")))
                    .child(select_trigger(div().child(t(cx, values.background_mode_key)), 6., theme).w(ds(192.))),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(slider(
                        "settings.backgroundImageTransparency",
                        format!("{}%", values.background_transparency),
                        values.background_transparency as f32 / 95.,
                    ))
                    .child(slider(
                        "settings.backgroundImageBlur",
                        format!("{}px", values.background_blur),
                        values.background_blur as f32 / 20.,
                    )),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `uiScaleOptions` (`SD:677`) against the fixture, shown as `Math.round(scale * 100)%`.
    #[test]
    fn ui_scale_select_lists_vue_options() {
        let fixture: Value = serde_json::from_str(
            &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/settings-parity.json"))
                .unwrap(),
        )
        .unwrap();
        let expected: Vec<f64> =
            fixture["uiScaleOptions"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        assert_eq!(UI_SCALE_OPTIONS.to_vec(), expected);
        assert_eq!(UI_SCALE_OPTIONS.len(), 11);
        let labels: Vec<String> = UI_SCALE_OPTIONS.iter().map(|s| percent_label(*s as f32)).collect();
        assert_eq!(labels[0], "75%");
        assert_eq!(labels[3], "100%");
        assert_eq!(labels[10], "175%");
    }

    #[test]
    fn toolbar_items_cover_the_twelve_switches() {
        assert_eq!(TOOLBAR_VISIBILITY_ITEMS.len(), 12);
        for (key, _) in TOOLBAR_VISIBILITY_ITEMS {
            assert_eq!(toolbar_switch_id(key), format!("settings-toolbar-{key}"));
        }
    }
}
