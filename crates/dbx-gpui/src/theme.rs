//! DBX design tokens, light (`:root`) and dark (`.dark`), copied verbatim from
//! `apps/desktop/src/styles/tokens.css` (rgb fallbacks; the oklch overrides in
//! globals.css are not ported). `tests/theme_tokens.rs` parses the CSS and
//! checks every token field.

use std::borrow::Cow;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{
    font, px, App, Font, FontFallbacks, FontFeatures, Global, Hsla, Pixels, Rgba, Window, WindowAppearance,
};

use crate::grid::TypeKind;

mod palette;
pub mod palettes;

pub use palette::{
    contrast_ratio, corner_radii, custom_ui_is_dark, custom_ui_tokens, is_hex_color, mix_hex, normalize_corner_style,
    normalize_custom_ui_colors, palette, parse_hex, parse_stored_custom_ui_colors, readable_text_on,
    relative_luminance, to_hex, CustomUiColors, CUSTOM_UI_COLOR_DEFS, CUSTOM_UI_KEYS,
};
pub use palettes::{Palette, APP_THEME_PALETTES};

fn rgb8(r: u8, g: u8, b: u8) -> Rgba {
    rgba8(r, g, b, 1.0)
}

fn rgba8(r: u8, g: u8, b: u8, a: f32) -> Rgba {
    Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a }
}

/// Shell colors and radii. Every field except `grid` is a `tokens.css` variable
/// (`chrome` = `--dbx-chrome`, `content` = `--dbx-content`, ...).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DbxTheme {
    pub dark: bool,
    pub background: Rgba,
    pub foreground: Rgba,
    pub card: Rgba,
    pub popover: Rgba,
    pub popover_foreground: Rgba,
    pub primary: Rgba,
    pub primary_foreground: Rgba,
    pub secondary: Rgba,
    pub secondary_foreground: Rgba,
    pub muted: Rgba,
    pub muted_foreground: Rgba,
    pub accent: Rgba,
    pub accent_foreground: Rgba,
    pub destructive: Rgba,
    pub border: Rgba,
    pub input: Rgba,
    pub ring: Rgba,
    pub sidebar: Rgba,
    pub sidebar_foreground: Rgba,
    pub sidebar_accent: Rgba,
    pub sidebar_accent_foreground: Rgba,
    pub sidebar_border: Rgba,
    pub success: Rgba,
    pub chrome: Rgba,
    pub chrome_muted: Rgba,
    pub content: Rgba,
    pub editor_toolbar: Rgba,
    pub gutter: Rgba,
    pub sidebar_header: Rgba,
    pub window_top_border: Rgba,
    /// `--warning-bg` (tokens.css:148,201): `--warning` at 14 % (light) / 16 % (dark); the sidebar's locate highlight.
    pub warning_bg: Rgba,
    pub radius_sm: Pixels,
    pub radius_md: Pixels,
    pub radius_lg: Pixels,
    /// The UI scale the radii were resolved at (`theme::apply_dark`); 1 for a bare palette.
    pub ui_scale: f32,
    pub grid: GridPaint,
}

/// Result-grid paint colors. Not CSS tokens: hard-coded in the Vue grid.
/// - Header fills: `components/grid/DataGridColumnHeader.vue` `<style scoped>` (:128-160).
/// - Body: `lib/dataGrid/dataGridPaintTheme.ts:261` `resolveDataGridPaintTheme` over the
///   `[data-grid-root]` vars (`DataGrid.vue:13600-13667`). Tauri's WebKit supports color-mix, so
///   the `@supports` block (`DataGrid.vue:13669-13701`) sets the striped, hover, selection,
///   crosshair and row-number-selected fills; those are its color-mix results with the
///   `tokens.css` theme tokens, computed in the space the CSS names (oklab or srgb).
/// - Type colours: `lib/dataGrid/dataGridTypeColorScheme.ts:33-55`; the column tooltip's dark
///   hues are `styles/globals.css:104-116`.
///
/// `tests/grid_parity.rs` checks every field against `scripts/gpui/grid-parity.mjs`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridPaint {
    pub header: Rgba,
    /// Light mode keeps `header`: the template's `hover:bg-gray-200` is a layered Tailwind
    /// utility, which the unlayered scoped header fill beats.
    pub header_hover: Rgba,
    pub header_frozen: Rgba,
    /// `rowMuted`.
    pub striped_row: Rgba,
    /// `cellActive`.
    pub active_row: Rgba,
    pub cell_hover: Rgba,
    /// Row selection and row-number coverage.
    pub cell_selected: Rgba,
    /// A cell inside a selected range (`CR:533-535`).
    pub cell_selected_single: Rgba,
    /// The row-number 3 px bar.
    pub cell_selected_border: Rgba,
    /// `rowNumberDefault`.
    pub row_number: Rgba,
    pub row_number_active: Rgba,
    pub row_number_selected: Rgba,
    pub crosshair_row: Rgba,
    pub crosshair_col: Rgba,
    pub search: Rgba,
    pub current_search: Rgba,
    pub current_search_border: Rgba,
    /// The 2 px frozen-column separator (`DataGridColumnHeader.vue:150`, `CR:707`).
    pub frozen_separator: Rgba,
    /// Cell and header type colours, indexed by `TypeKind` (`Unknown` excluded).
    pub type_fg: [Rgba; 9],
    /// Column-info tooltip type colours (`.dbx-column-info-tooltip`).
    pub type_fg_tooltip: [Rgba; 9],
    // ---- editing (P2.6, `dataGridPaintTheme.ts:271-330`, `DG:13600-13668`) ----
    /// `rowNew`: the body of a pending new row.
    pub row_new: Rgba,
    /// `rowDeleted`: a row staged for deletion (painted at `globalAlpha` 0.7, `CR:432`).
    pub row_deleted: Rgba,
    /// `cellDirty`.
    pub cell_dirty: Rgba,
    /// `cellSelectedDirty`: a dirty cell inside the selection.
    pub cell_selected_dirty: Rgba,
    /// `.data-grid--has-save-error` overrides of the two dirty fills (`DG:13625-13628`).
    pub cell_dirty_save_error: Rgba,
    pub cell_selected_dirty_save_error: Rgba,
    /// `rowNumberNew` / `rowNumberEdited` / `rowNumberDeleted`: the gutter fills.
    pub row_number_new: Rgba,
    pub row_number_edited: Rgba,
    pub row_number_deleted: Rgba,
    /// `rowNumberTextNew` / `rowNumberTextEdited` (`rowNumberTextDeleted` is `destructive`).
    pub row_number_text_new: Rgba,
    pub row_number_text_edited: Rgba,
}

impl GridPaint {
    /// The colour of `kind`; `Unknown` falls back to `foreground`. Cells pass the theme
    /// foreground (`dataGridTypeForeground`, `CR:579`); the header type line passes
    /// `muted_foreground` (`dataGridTypeVisualClass`: `unknown` is `text-muted-foreground`).
    pub fn type_color(&self, kind: TypeKind, foreground: Rgba) -> Rgba {
        type_color_in(&self.type_fg, kind, foreground)
    }

    /// [`type_color`](Self::type_color) for the column-info tooltip.
    pub fn tooltip_type_color(&self, kind: TypeKind, foreground: Rgba) -> Rgba {
        type_color_in(&self.type_fg_tooltip, kind, foreground)
    }

    /// `[data-grid-root]` (`:root`).
    fn light() -> Self {
        Self {
            header: rgb8(239, 239, 239),
            header_hover: rgb8(239, 239, 239),
            header_frozen: rgb8(220, 225, 232),
            // color-mix(in oklab, var(--muted) 99%, var(--foreground)).
            striped_row: rgb8(242, 242, 242),
            active_row: rgb8(244, 248, 255),
            // color-mix(in oklab, var(--accent) 50%, transparent).
            cell_hover: rgba8(245, 245, 245, 0.5),
            // color-mix(in oklab, rgb(59 130 246) 12% / 30%, var(--background)).
            cell_selected: rgb8(231, 241, 255),
            cell_selected_single: rgb8(196, 219, 255),
            // color-mix(in oklab, rgb(59 130 246) 75%, transparent).
            cell_selected_border: rgba8(59, 130, 246, 0.75),
            row_number: rgb8(255, 255, 255),
            row_number_active: rgb8(244, 248, 255),
            row_number_selected: rgb8(196, 219, 255),
            // color-mix(in srgb, var(--primary) 34% / 50%, var(--background)).
            crosshair_row: rgb8(176, 176, 176),
            crosshair_col: rgb8(139, 139, 139),
            search: rgb8(253, 245, 184),
            current_search: rgba8(253, 224, 71, 0.52),
            current_search_border: rgba8(234, 179, 8, 0.82),
            frozen_separator: rgb8(100, 116, 139),
            type_fg: TYPE_FG_LIGHT.map(gpui_kit::rgb),
            // Light mode keeps the base palette in the tooltip.
            type_fg_tooltip: TYPE_FG_LIGHT.map(gpui_kit::rgb),
            row_new: rgb8(243, 243, 243),
            row_deleted: rgb8(255, 244, 244),
            cell_dirty: rgb8(255, 248, 230),
            cell_selected_dirty: rgb8(235, 224, 184),
            cell_dirty_save_error: rgb8(250, 212, 216),
            cell_selected_dirty_save_error: rgb8(240, 192, 198),
            row_number_new: rgb8(219, 244, 233),
            row_number_edited: rgb8(253, 241, 219),
            row_number_deleted: rgb8(255, 244, 244),
            row_number_text_new: rgb8(0, 122, 85),
            row_number_text_edited: rgb8(187, 77, 0),
        }
    }

    /// `.dark [data-grid-root]`.
    fn dark() -> Self {
        Self {
            header: rgb8(32, 32, 34),
            header_hover: rgb8(46, 47, 51),
            header_frozen: rgb8(40, 42, 48),
            striped_row: rgb8(40, 40, 43),
            active_row: rgb8(25, 34, 46),
            cell_hover: rgb8(46, 47, 51),
            cell_selected: rgb8(20, 40, 60),
            cell_selected_single: rgb8(30, 64, 96),
            cell_selected_border: rgb8(96, 165, 250),
            row_number: rgb8(35, 37, 42),
            row_number_active: rgb8(25, 34, 46),
            row_number_selected: rgb8(30, 64, 96),
            // The dark @supports rule mixes the dark tokens (in srgb, 34% / 50% primary).
            crosshair_row: rgb8(83, 84, 87),
            crosshair_col: rgb8(114, 114, 118),
            search: rgb8(72, 57, 8),
            current_search: rgb8(116, 87, 0),
            current_search_border: rgb8(239, 177, 0),
            frozen_separator: rgb8(100, 116, 139),
            type_fg: TYPE_FG_DARK.map(gpui_kit::rgb),
            type_fg_tooltip: TYPE_FG_DARK_TOOLTIP.map(gpui_kit::rgb),
            row_new: rgb8(51, 51, 55),
            row_deleted: rgb8(55, 31, 32),
            cell_dirty: rgb8(94, 75, 26),
            cell_selected_dirty: rgb8(76, 66, 38),
            cell_dirty_save_error: rgb8(94, 56, 57),
            cell_selected_dirty_save_error: rgb8(114, 66, 67),
            row_number_new: rgb8(33, 45, 40),
            row_number_edited: rgb8(48, 41, 28),
            row_number_deleted: rgb8(55, 31, 32),
            row_number_text_new: rgb8(94, 233, 181),
            row_number_text_edited: rgb8(255, 210, 48),
        }
    }
}

fn type_color_in(colors: &[Rgba; 9], kind: TypeKind, foreground: Rgba) -> Rgba {
    match kind {
        TypeKind::Unknown => foreground,
        kind => colors[kind as usize],
    }
}

/// `DEFAULT_DATA_GRID_TYPE_COLORS_LIGHT`, in `TypeKind` order (integer ... spatial).
const TYPE_FG_LIGHT: [u32; 9] =
    [0x1d4ed8, 0x0e7490, 0x166534, 0xc2410c, 0x7e22ce, 0xbe185d, 0x92400e, 0xb91c1c, 0x047857];
/// `DEFAULT_DATA_GRID_TYPE_COLORS_DARK`.
const TYPE_FG_DARK: [u32; 9] =
    [0x93c5fd, 0x67e8f9, 0x86efac, 0xfdba74, 0xd8b4fe, 0xf9a8d4, 0xfcd34d, 0xfca5a5, 0x6ee7b7];
/// `.dark .dbx-column-info-tooltip` (globals.css:104-116).
const TYPE_FG_DARK_TOOLTIP: [u32; 9] =
    [0x60a5fa, 0x22d3ee, 0x4ade80, 0xfb923c, 0xc084fc, 0xf472b6, 0xfbbf24, 0xf87171, 0x34d399];

/// Lucide icon tints from `lib/sidebar/treeNodeIcon.ts` (Tailwind v4 500 shades,
/// sRGB approximations of the oklch values).
pub mod icon_tint {
    use gpui_kit::{rgb, Rgba};

    /// `text-yellow-500` (connection / database).
    pub fn database() -> Rgba {
        rgb(0xf0b100)
    }

    /// `text-green-500` (table).
    pub fn table() -> Rgba {
        rgb(0x00c950)
    }
}

/// Selected sidebar row fills (TreeItem.vue `.tree-item-active`, :1852-1879), as `rgb()` literals.
pub mod tree_row {
    use gpui_kit::Rgba;

    fn rgb8(r: u8, g: u8, b: u8) -> Rgba {
        Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }
    }

    /// `.tree-item-active`: light rgb(235 235 235), dark rgb(36 36 36).
    pub fn selected(dark: bool) -> Rgba {
        if dark {
            rgb8(36, 36, 36)
        } else {
            rgb8(235, 235, 235)
        }
    }

    /// `.tree-item-active:focus`: light rgb(211 227 245), dark rgb(33 60 89).
    pub fn selected_focused(dark: bool) -> Rgba {
        if dark {
            rgb8(33, 60, 89)
        } else {
            rgb8(211, 227, 245)
        }
    }

    /// `.tree-item-active--selection-set:focus` inset ring: `color-mix(foreground 14 %)` light / 18 % dark.
    pub fn selection_ring_alpha(dark: bool) -> f32 {
        if dark {
            0.18
        } else {
            0.14
        }
    }
}

const RADIUS_SM: f32 = 4.0;
const RADIUS_MD: f32 = 4.0;
const RADIUS_LG: f32 = 6.0;

impl DbxTheme {
    /// `:root` tokens.
    pub fn light() -> Self {
        Self {
            dark: false,
            background: rgb8(255, 255, 255),
            foreground: rgb8(10, 10, 10),
            card: rgb8(255, 255, 255),
            popover: rgb8(255, 255, 255),
            popover_foreground: rgb8(10, 10, 10),
            primary: rgb8(23, 23, 23),
            primary_foreground: rgb8(250, 250, 250),
            secondary: rgb8(245, 245, 245),
            secondary_foreground: rgb8(23, 23, 23),
            muted: rgb8(245, 245, 245),
            muted_foreground: rgb8(115, 115, 115),
            accent: rgb8(245, 245, 245),
            accent_foreground: rgb8(23, 23, 23),
            destructive: rgb8(231, 0, 11),
            border: rgb8(229, 229, 229),
            input: rgb8(229, 229, 229),
            ring: rgb8(161, 161, 161),
            sidebar: rgb8(250, 250, 250),
            sidebar_foreground: rgb8(10, 10, 10),
            sidebar_accent: rgb8(245, 245, 245),
            sidebar_accent_foreground: rgb8(23, 23, 23),
            sidebar_border: rgb8(229, 229, 229),
            success: rgb8(22, 163, 74),
            chrome: rgb8(245, 245, 245),
            chrome_muted: rgb8(240, 240, 240),
            content: rgb8(255, 255, 255),
            editor_toolbar: rgb8(250, 250, 250),
            gutter: rgb8(243, 243, 243),
            sidebar_header: rgb8(250, 250, 250),
            window_top_border: rgba8(0, 0, 0, 0.35),
            warning_bg: rgba8(217, 119, 6, 0.14),
            radius_sm: px(RADIUS_SM),
            radius_md: px(RADIUS_MD),
            radius_lg: px(RADIUS_LG),
            ui_scale: 1.,
            grid: GridPaint::light(),
        }
    }

    /// `.dark` tokens (radii cascade from `:root`).
    pub fn dark() -> Self {
        Self {
            dark: true,
            background: rgb8(19, 20, 22),
            foreground: rgb8(215, 215, 219),
            card: rgb8(27, 27, 30),
            popover: rgb8(30, 30, 32),
            popover_foreground: rgb8(221, 221, 226),
            primary: rgb8(208, 208, 214),
            primary_foreground: rgb8(19, 20, 22),
            secondary: rgb8(42, 42, 45),
            secondary_foreground: rgb8(215, 215, 219),
            muted: rgb8(42, 42, 45),
            muted_foreground: rgb8(151, 152, 157),
            accent: rgb8(46, 47, 51),
            accent_foreground: rgb8(221, 221, 226),
            destructive: rgb8(243, 98, 95),
            border: rgba8(110, 110, 114, 0.28),
            input: rgba8(110, 110, 114, 0.34),
            ring: rgb8(133, 134, 139),
            sidebar: rgb8(25, 25, 28),
            sidebar_foreground: rgb8(208, 208, 213),
            sidebar_accent: rgb8(44, 44, 48),
            sidebar_accent_foreground: rgb8(221, 221, 226),
            sidebar_border: rgba8(110, 110, 114, 0.28),
            success: rgb8(74, 222, 128),
            chrome: rgb8(27, 27, 30),
            chrome_muted: rgb8(32, 32, 36),
            content: rgb8(19, 20, 22),
            editor_toolbar: rgb8(25, 25, 28),
            gutter: rgb8(23, 23, 25),
            sidebar_header: rgb8(25, 25, 28),
            window_top_border: rgba8(255, 255, 255, 0.18),
            warning_bg: rgba8(251, 191, 36, 0.16),
            radius_sm: px(RADIUS_SM),
            radius_md: px(RADIUS_MD),
            radius_lg: px(RADIUS_LG),
            ui_scale: 1.,
            grid: GridPaint::dark(),
        }
    }

    pub fn for_appearance(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::dark(),
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::light(),
        }
    }

    /// The radii (design px) at UI scale `scale`, as CSS zoom scales `--radius`.
    pub fn with_ui_scale(mut self, scale: f32) -> Self {
        self.radius_sm = self.radius_sm * scale;
        self.radius_md = self.radius_md * scale;
        self.radius_lg = self.radius_lg * scale;
        self.ui_scale = scale;
        self
    }

    /// A design size in px at this theme's UI scale (paint-only `Pixels`, such as shadow spreads,
    /// where no `cx` is at hand for `metrics::ds_px_cx`).
    pub fn design_px(&self, n: f32) -> Pixels {
        px(n * self.ui_scale)
    }

    /// The theme set by [`apply`]; light before the first `apply` (e.g. in tests).
    pub fn get(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_else(Self::light)
    }
}

impl Global for DbxTheme {}

/// UI font family: Geist when [`load_fonts`] registered it, else the system UI font.
#[derive(Clone)]
pub struct UiFont(pub gpui_kit::SharedString);

impl Global for UiFont {}

/// The bundled Geist family [`load_fonts`] registered: the UI font while `uiFontFamily` is the app
/// default, and the data grid's default font (`Geist Variable Tabular`) whatever the UI font is.
#[derive(Clone)]
pub struct BundledFont(pub gpui_kit::SharedString);

impl Global for BundledFont {}

const GEIST_WOFF2: [&[u8]; 2] = [
    include_bytes!("../assets/fonts/geist-latin-wght-normal.woff2"),
    include_bytes!("../assets/fonts/geist-latin-ext-wght-normal.woff2"),
];

/// Registers the bundled Geist variable font (latin and latin-ext, as `globals.css` loads both). Returns the family name to use.
pub fn load_fonts(cx: &mut App) -> Result<String, String> {
    cx.text_system()
        .add_fonts(GEIST_WOFF2.iter().map(|bytes| Cow::Borrowed(*bytes)).collect())
        .map_err(|error| error.to_string())?;
    let family = cx
        .text_system()
        .all_font_names()
        .into_iter()
        .find(|name| name.starts_with("Geist"))
        .ok_or_else(|| "Geist registered but no Geist family is listed".to_string())?;
    cx.set_global(BundledFont(family.clone().into()));
    cx.set_global(UiFont(family.clone().into()));
    Ok(family)
}

fn hsla(color: Rgba) -> Hsla {
    color.into()
}

/// Picks light/dark from the window appearance, publishes [`DbxTheme`] as a
/// global, and maps the DBX tokens onto gpui-component's theme so the editor
/// and the table use DBX colors, font and radii.
pub fn apply(window: &mut Window, cx: &mut App) {
    let dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
    apply_dark(dark, window, cx);
}

/// `useTheme.ts`: `light` and `dark` force the mode, `system` follows the OS.
pub fn effective_dark(mode: crate::settings::ThemeMode, appearance: WindowAppearance) -> bool {
    match mode {
        crate::settings::ThemeMode::Light => false,
        crate::settings::ThemeMode::Dark => true,
        crate::settings::ThemeMode::System => {
            matches!(appearance, WindowAppearance::Dark | WindowAppearance::VibrantDark)
        }
    }
}

/// `AppToolbar.vue` `nextThemeMode` over `themeCycle = ["light", "dark", "system"]`.
pub fn next_theme_mode(mode: crate::settings::ThemeMode) -> crate::settings::ThemeMode {
    use crate::settings::ThemeMode;
    match mode {
        ThemeMode::Light => ThemeMode::Dark,
        ThemeMode::Dark => ThemeMode::System,
        ThemeMode::System => ThemeMode::Light,
    }
}

/// `getTauriThemeForMode`: the native window theme `applyTheme` sets
/// (`getCurrentWindow().setTheme`). `None` follows the OS.
pub fn window_appearance_override(mode: crate::settings::ThemeMode) -> Option<WindowAppearance> {
    match mode {
        crate::settings::ThemeMode::Light => Some(WindowAppearance::Light),
        crate::settings::ThemeMode::Dark => Some(WindowAppearance::Dark),
        crate::settings::ThemeMode::System => None,
    }
}

/// The native override last passed to `App::set_window_appearance`, so the
/// appearance observer (which calls [`apply_current`]) never re-sets it.
struct AppliedWindowAppearance(Option<WindowAppearance>);

impl Global for AppliedWindowAppearance {}

/// The stored `dbx-theme` mode. Without a settings store (nothing saved) it is
/// `light`, as `normalizeAppThemeMode(null)`.
pub fn current_mode(cx: &App) -> crate::settings::ThemeMode {
    cx.try_global::<crate::settings::SettingsStore>()
        .map_or(crate::settings::ThemeMode::Light, |store| store.get(crate::settings::keys::THEME))
}

/// `useTheme.ts` `applyTheme`: sets the native window theme for the stored
/// `dbx-theme` mode (`SettingsStore` `THEME`), then the DBX tokens for the
/// effective appearance.
pub fn apply_current(window: &mut Window, cx: &mut App) {
    let mode = current_mode(cx);
    let wanted = window_appearance_override(mode);
    if cx.try_global::<AppliedWindowAppearance>().map(|applied| applied.0) != Some(wanted) {
        cx.set_window_appearance(wanted);
        cx.set_global(AppliedWindowAppearance(wanted));
    }
    apply_dark(effective_dark(mode, window.appearance()), window, cx);
}

/// `useTheme.ts` `setThemeMode`: persists `dbx-theme` and applies it.
pub fn set_theme_mode(mode: crate::settings::ThemeMode, window: &mut Window, cx: &mut App) {
    use gpui_kit::BorrowAppContext as _;
    if cx.has_global::<crate::settings::SettingsStore>() {
        cx.update_global::<crate::settings::SettingsStore, _>(|store, _| store.set(crate::settings::keys::THEME, mode));
    }
    apply_current(window, cx);
    cx.refresh_windows();
}

/// `previewedThemePalette` (`useTheme.ts`): a palette shown while the palette select's pointer
/// is over an option; it is never stored.
#[derive(Default)]
struct PalettePreview(Option<String>);

impl Global for PalettePreview {}

/// The saved `dbx-theme-palette`, or "pearl" without a settings store.
pub fn saved_palette(cx: &App) -> String {
    cx.try_global::<crate::settings::SettingsStore>()
        .map_or_else(|| "pearl".to_string(), |store| store.get(crate::settings::keys::THEME_PALETTE))
}

/// `themePalette`: the previewed palette, else the saved one.
pub fn effective_palette(cx: &App) -> String {
    cx.try_global::<PalettePreview>().and_then(|preview| preview.0.clone()).unwrap_or_else(|| saved_palette(cx))
}

/// The palette being previewed, if any.
pub fn palette_preview(cx: &App) -> Option<String> {
    cx.try_global::<PalettePreview>().and_then(|preview| preview.0.clone())
}

/// `dbx-corner-style`, "large" without a settings store (`normalizeAppCornerStyle`).
pub fn corner_style(cx: &App) -> String {
    cx.try_global::<crate::settings::SettingsStore>()
        .map_or_else(|| "large".to_string(), |store| store.get(crate::settings::keys::CORNER_STYLE))
}

/// `previewThemePalette` / `clearThemePalettePreview`: shows `palette` without storing it. A
/// preview of the effective palette changes nothing.
pub fn preview_palette(palette: Option<&str>, window: &mut Window, cx: &mut App) {
    if cx.try_global::<PalettePreview>().and_then(|p| p.0.as_deref()) == palette {
        return;
    }
    if palette.is_some_and(|palette| palette == effective_palette(cx)) {
        return;
    }
    cx.default_global::<PalettePreview>().0 = palette.map(str::to_string);
    apply_current(window, cx);
    cx.refresh_windows();
}

/// `setThemePalette`: stores the palette, drops the preview and applies it.
pub fn set_palette(palette: &str, window: &mut Window, cx: &mut App) {
    use gpui_kit::BorrowAppContext as _;
    cx.default_global::<PalettePreview>().0 = None;
    if cx.has_global::<crate::settings::SettingsStore>() {
        cx.update_global::<crate::settings::SettingsStore, _>(|store, _| {
            store.set(crate::settings::keys::THEME_PALETTE, palette.to_string())
        });
    }
    apply_current(window, cx);
    cx.refresh_windows();
}

/// `setCornerStyle`: stores the normalized style and applies it.
pub fn set_corner_style(style: &str, window: &mut Window, cx: &mut App) {
    use gpui_kit::BorrowAppContext as _;
    if cx.has_global::<crate::settings::SettingsStore>() {
        cx.update_global::<crate::settings::SettingsStore, _>(|store, _| {
            store.set(crate::settings::keys::CORNER_STYLE, normalize_corner_style(style).to_string())
        });
    }
    apply_current(window, cx);
    cx.refresh_windows();
}

/// The stored key of the custom colours for light or dark mode.
fn custom_ui_key(dark: bool) -> &'static str {
    if dark {
        "dbx-theme-custom-ui-dark"
    } else {
        "dbx-theme-custom-ui"
    }
}

/// `activeCustomUiColors`: the stored colours of the mode, else their defaults.
pub fn active_custom_ui_colors(dark: bool, cx: &App) -> CustomUiColors {
    let stored = cx.try_global::<crate::settings::SettingsStore>().and_then(|store| store.raw(custom_ui_key(dark)));
    parse_stored_custom_ui_colors(stored).unwrap_or_else(|| CustomUiColors::defaults(dark))
}

/// `setCustomUiColors`: normalizes and stores the colours of the mode, then applies them.
pub fn set_custom_ui_colors(colors: &CustomUiColors, dark: bool, window: &mut Window, cx: &mut App) {
    use gpui_kit::BorrowAppContext as _;
    let next = normalize_custom_ui_colors(&colors.to_json());
    if cx.has_global::<crate::settings::SettingsStore>() {
        cx.update_global::<crate::settings::SettingsStore, _>(|store, _| {
            if let Err(error) = store.set_raw(custom_ui_key(dark), next.to_json()) {
                eprintln!("DBX_GPUI custom-ui-colors-error {error}");
            }
        });
    }
    apply_current(window, cx);
    cx.refresh_windows();
}

/// `resetCustomUiColors`: the defaults of the mode.
pub fn reset_custom_ui_colors(dark: bool, window: &mut Window, cx: &mut App) {
    set_custom_ui_colors(&CustomUiColors::defaults(dark), dark, window, cx);
}

/// `uiFontFamilyPreview` (`composables/useUiFontFamilyPreview.ts`): a UI font shown while an
/// option of the UI font select is hovered; never stored.
#[derive(Default)]
struct UiFontPreview(Option<String>);

impl Global for UiFontPreview {}

/// The stack [`apply_ui_font`] applied last.
struct AppliedUiFontStack(String);

impl Global for AppliedUiFontStack {}

/// The UI font stack in effect: the preview, else the stored `uiFontFamily`
/// (`App.vue:1226`: `preview || stored || DEFAULT_UI_FONT_FAMILY`).
pub fn effective_ui_font_stack(cx: &App) -> String {
    let stored = cx
        .try_global::<crate::settings::editor::EditorSettingsView>()
        .map(|view| view.font_family_or_default("uiFontFamily"))
        .unwrap_or_default();
    cx.try_global::<UiFontPreview>()
        .and_then(|preview| preview.0.clone())
        .filter(|stack| !stack.trim().is_empty())
        .or(Some(stored).filter(|stack| !stack.trim().is_empty()))
        .unwrap_or_else(|| crate::fonts::DEFAULT_UI_FONT_FAMILY.to_string())
}

/// `applyUiFontFamily` (`App.vue:1198`): the first installed family of the stack becomes the UI
/// font (`--font-sans`); the app default stack is the bundled Geist, and a stack with nothing
/// installed falls back to it as well.
pub fn apply_ui_font(window: &mut Window, cx: &mut App) {
    let stack = effective_ui_font_stack(cx);
    // Settings change often (every editor toggle); only a new stack re-applies the theme.
    if cx.try_global::<AppliedUiFontStack>().is_some_and(|applied| applied.0 == stack) {
        return;
    }
    cx.set_global(AppliedUiFontStack(stack.clone()));
    let chosen = (stack != crate::fonts::DEFAULT_UI_FONT_FAMILY)
        .then(|| crate::fonts::resolve_stack(&stack, cx))
        .flatten()
        .map(gpui_kit::SharedString::from)
        .or_else(|| cx.try_global::<BundledFont>().map(|font| font.0.clone()));
    if let Some(family) = chosen {
        if cx.try_global::<UiFont>().map(|font| &font.0) != Some(&family) {
            cx.set_global(UiFont(family));
        }
    }
    apply_current(window, cx);
    cx.refresh_windows();
}

/// `previewUiFontFamily` / `clearUiFontFamilyPreview`.
pub fn preview_ui_font(stack: Option<&str>, window: &mut Window, cx: &mut App) {
    let next = stack.map(str::to_string).filter(|stack| !stack.trim().is_empty());
    if cx.try_global::<UiFontPreview>().and_then(|preview| preview.0.as_ref()) == next.as_ref() {
        return;
    }
    cx.default_global::<UiFontPreview>().0 = next;
    apply_ui_font(window, cx);
}

/// The UI font preview in effect.
pub fn ui_font_preview(cx: &App) -> Option<String> {
    cx.try_global::<UiFontPreview>().and_then(|preview| preview.0.clone())
}

/// `globals.css` `.app-toolbar, .app-tab-bar { background: var(--dbx-chrome) }`.
/// That rule is unlayered, so it wins over the Tailwind utilities on the same
/// elements (`AppToolbar.vue` `bg-muted/30`, `EditorGroupTabBar.vue` classic
/// `bg-muted`), which live in `@layer utilities`.
pub fn toolbar_background(theme: &DbxTheme) -> Rgba {
    theme.chrome
}

/// `color-mix(in srgb, a <weight>, b)`, premultiplied like CSS.
pub fn mix(a: Rgba, b: Rgba, weight: f32) -> Rgba {
    let (wa, wb) = (weight, 1.0 - weight);
    let alpha = a.a * wa + b.a * wb;
    if alpha <= 0.0 {
        return Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 };
    }
    let channel = |x: f32, y: f32| (x * a.a * wa + y * b.a * wb) / alpha;
    Rgba { r: channel(a.r, b.r), g: channel(a.g, b.g), b: channel(a.b, b.b), a: alpha }
}

/// Tailwind `<color>/<n>`: `color` at `opacity` times its own alpha.
pub fn with_opacity(color: Rgba, opacity: f32) -> Rgba {
    Rgba { a: color.a * opacity, ..color }
}

/// [`apply`] with an explicit mode.
pub fn apply_dark(dark: bool, window: &mut Window, cx: &mut App) {
    let palette = effective_palette(cx);
    let custom = (palette == "custom").then(|| active_custom_ui_colors(dark, cx));
    let scale = ui_scale(cx);
    // The radii are design px (Ruling R1): they follow the UI scale like every other size.
    let dbx = DbxTheme::resolve(dark, &palette, custom.as_ref(), &corner_style(cx)).with_ui_scale(scale);
    Theme::change(if dbx.dark { ThemeMode::Dark } else { ThemeMode::Light }, Some(window), cx);
    let font = cx.try_global::<UiFont>().map(|font| font.0.clone());
    cx.set_global(dbx);
    // `Theme::update` (not `global_mut`) keeps the colors, the renderable
    // tokens and the gpui-base projection (scrollbars, editor) in step.
    // Mode is switched by `change` above, so this edit only overlays tokens.
    Theme::update(cx, |theme| overlay_tokens(theme, &dbx, font, scale));
}

/// The UI scale applied to the window (Ruling R1): the window rem is `16 * scale`. Set by
/// `workspace::ui_scale::apply_ui_scale`; 1 until then.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiScale(pub f32);

impl Global for UiScale {}

/// The window rem at scale 1.
pub const BASE_REM: f32 = 16.;
/// `DEFAULT_EDITOR_SETTINGS.fontSize` at scale 1.
const BASE_MONO_FONT_SIZE: f32 = 13.;

/// The applied [`UiScale`].
pub fn ui_scale(cx: &App) -> f32 {
    cx.try_global::<UiScale>().map_or(1., |scale| scale.0)
}

fn overlay_tokens(theme: &mut Theme, dbx: &DbxTheme, font: Option<gpui_kit::SharedString>, scale: f32) {
    if let Some(font) = font {
        theme.font_family = font;
    }
    // gpui-component's Root sets the window rem to `font_size` every frame.
    // Tauri's rem is the browser default 16 px (`index.html` sets no root or
    // body font size), so Tailwind-mirrored `text_xs`/`p_4`/`h_8` match Vue.
    // The UI scale multiplies it (Ruling R1: `rem = 16 * uiScale`).
    theme.font_size = px(BASE_REM * scale);
    // Editor text: `settingsStore.ts` `DEFAULT_EDITOR_SETTINGS.fontSize` 13.
    // gpui-component's `Editor` sizes its text from this. The grid sets its
    // 13 px (`--dbx-table-font-size`) explicitly (`grid::delegate`).
    theme.mono_font_size = px(BASE_MONO_FONT_SIZE * scale);
    theme.radius = dbx.radius_md;
    theme.radius_lg = dbx.radius_lg;
    theme.shadow = false;
    // The bundled highlight theme brings its own editor surface; use DBX's.
    let mut highlight = (*theme.highlight_theme).clone();
    highlight.style.editor_background = Some(hsla(dbx.content));
    highlight.style.editor_foreground = Some(hsla(dbx.foreground));
    highlight.style.editor_line_number = Some(hsla(dbx.muted_foreground));
    theme.highlight_theme = std::sync::Arc::new(highlight);

    let c = &mut theme.colors;
    c.background = hsla(dbx.content);
    c.foreground = hsla(dbx.foreground);
    c.border = hsla(dbx.border);
    c.input = hsla(dbx.input);
    c.ring = hsla(dbx.ring);
    c.caret = hsla(dbx.foreground);
    c.muted = hsla(dbx.muted);
    c.muted_foreground = hsla(dbx.muted_foreground);
    c.accent = hsla(dbx.accent);
    c.accent_foreground = hsla(dbx.accent_foreground);
    c.primary = hsla(dbx.primary);
    c.primary_foreground = hsla(dbx.primary_foreground);
    c.secondary = hsla(dbx.secondary);
    c.secondary_foreground = hsla(dbx.secondary_foreground);
    c.popover = hsla(dbx.popover);
    c.popover_foreground = hsla(dbx.popover_foreground);
    c.danger = hsla(dbx.destructive);
    c.success = hsla(dbx.success);
    c.sidebar = hsla(dbx.sidebar);
    c.sidebar_foreground = hsla(dbx.sidebar_foreground);
    c.sidebar_accent = hsla(dbx.sidebar_accent);
    c.sidebar_accent_foreground = hsla(dbx.sidebar_accent_foreground);
    c.sidebar_border = hsla(dbx.sidebar_border);
    c.list = hsla(dbx.popover);
    c.list_hover = hsla(dbx.accent);
    c.list_active = hsla(dbx.accent);
    c.table = hsla(dbx.content);
    // `.data-grid-header-shell` is `--background` (`DataGrid.vue:13703-13707`): the header row is the
    // shell, so the space right of the last column keeps the result background. Each header cell
    // paints its own `grid.header` fill (`grid/delegate.rs` `render_th`).
    c.table_head = hsla(dbx.background);
    c.table_head_foreground = hsla(dbx.foreground);
    c.table_even = hsla(dbx.grid.striped_row);
    c.table_row_border = hsla(dbx.border);
    c.table_hover = hsla(dbx.accent);
    c.title_bar = hsla(dbx.chrome);
    c.title_bar_border = hsla(dbx.border);
    c.window_border = hsla(dbx.window_top_border);
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Empty, TestAppContext};

    use super::*;

    #[test]
    fn theme_mode_and_color_helpers() {
        use crate::settings::ThemeMode as Mode;
        assert!(!effective_dark(Mode::Light, WindowAppearance::Dark));
        assert!(effective_dark(Mode::Dark, WindowAppearance::Light));
        assert!(effective_dark(Mode::System, WindowAppearance::VibrantDark));
        assert!(!effective_dark(Mode::System, WindowAppearance::Light));
        // color-mix(in srgb, black 18%, white) and a transparent operand.
        let black = rgb8(0, 0, 0);
        let white = rgb8(255, 255, 255);
        let mixed = mix(black, white, 0.18);
        assert!((mixed.r - 0.82).abs() < 1e-6 && mixed.a == 1.0);
        let transparent = Rgba { a: 0.0, ..black };
        assert_eq!(mix(white, transparent, 0.08), Rgba { a: 0.08, ..white });
        assert_eq!(with_opacity(rgba8(10, 10, 10, 0.5), 0.5).a, 0.25);
        assert_eq!(toolbar_background(&DbxTheme::dark()), DbxTheme::dark().chrome);
    }

    /// Canvas cells: `dataGridTypeForeground` falls back to `theme.foreground` (`CR:579`).
    /// Header type line: `dataGridTypeVisualClass("unknown")` is `text-muted-foreground` (DGH).
    #[test]
    fn type_color_unknown_is_foreground_in_cells_muted_in_header() {
        for theme in [DbxTheme::light(), DbxTheme::dark()] {
            let grid = theme.grid;
            assert_eq!(grid.type_color(TypeKind::Unknown, theme.foreground), theme.foreground);
            assert_eq!(grid.type_color(TypeKind::Unknown, theme.muted_foreground), theme.muted_foreground);
            assert_eq!(grid.tooltip_type_color(TypeKind::Unknown, theme.foreground), theme.foreground);
            assert_eq!(grid.type_color(TypeKind::Integer, theme.foreground), grid.type_fg[0]);
            assert_eq!(grid.type_color(TypeKind::Spatial, theme.muted_foreground), grid.type_fg[8]);
        }
        assert_eq!(DbxTheme::light().grid.type_fg[0], gpui_kit::rgb(0x1d4ed8));
        assert_eq!(DbxTheme::dark().grid.tooltip_type_color(TypeKind::Integer, rgb8(0, 0, 0)), gpui_kit::rgb(0x60a5fa));
    }

    /// `AppToolbar.vue` `themeCycle = ["light", "dark", "system"]`.
    #[test]
    fn theme_cycle_order() {
        use crate::settings::ThemeMode as Mode;
        assert_eq!(next_theme_mode(Mode::Light), Mode::Dark);
        assert_eq!(next_theme_mode(Mode::Dark), Mode::System);
        assert_eq!(next_theme_mode(Mode::System), Mode::Light);
    }

    /// `resolveAppThemeAppearance` and `getTauriThemeForMode`.
    #[test]
    fn system_mode_follows_appearance() {
        use crate::settings::ThemeMode as Mode;
        assert!(effective_dark(Mode::System, WindowAppearance::Dark));
        assert!(!effective_dark(Mode::System, WindowAppearance::Light));
        assert_eq!(window_appearance_override(Mode::Light), Some(WindowAppearance::Light));
        assert_eq!(window_appearance_override(Mode::Dark), Some(WindowAppearance::Dark));
        assert_eq!(window_appearance_override(Mode::System), None);
    }

    /// `normalizeAppThemeMode(null)` is "light": nothing stored means light.
    #[gpui_kit::test]
    fn theme_mode_without_a_store_is_light(cx: &mut TestAppContext) {
        assert_eq!(cx.update(|cx| current_mode(cx)), crate::settings::ThemeMode::Light);
    }

    #[gpui_kit::test]
    fn apply_maps_tokens_onto_component_theme(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let window = cx.add_window(|_, _| Empty);
        window
            .update(cx, |_, window, cx| {
                apply(window, cx);
                let dbx = DbxTheme::get(cx);
                // The default corner style is "large" (6/6/10), not the 4/4/6 of `for_appearance`.
                let dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
                assert_eq!(dbx, DbxTheme::resolve(dark, &effective_palette(cx), None, "large"));
                let theme = Theme::global(cx);
                assert_eq!(theme.is_dark(), dbx.dark);
                assert_eq!(theme.background, hsla(dbx.content));
                assert_eq!(theme.table_head, hsla(dbx.background), "the header shell is --background");
                assert_ne!(dbx.grid.header, dbx.background, "the header cells keep their own fill");
                assert_eq!(theme.highlight_theme.style.editor_background, Some(hsla(dbx.content)));
                assert_eq!(theme.radius, dbx.radius_md);
                // Root sets the window rem from `font_size`: the browser's 16 px.
                // Editor/grid text is 13 px (`--dbx-table-font-size`, editor `fontSize`).
                assert_eq!((theme.font_size, theme.mono_font_size), (px(16.), px(13.)));
            })
            .unwrap();
    }
}

/// Fallback chain after Geist, mirroring `--font-sans` (tokens.css) and `--dbx-data-grid-font-family`
/// (globals.css): CJK faces, "Segoe UI", `system-ui` and `sans-serif`. CoreText skips family names that
/// are not installed, and takes fallbacks by family name, so `system-ui` maps to `.AppleSystemUIFont`
/// and `sans-serif` to `Helvetica` (WebKit's macOS generic sans-serif).
const UI_FALLBACKS: [&str; 6] =
    ["PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Segoe UI", ".AppleSystemUIFont", "Helvetica"];
/// `--dbx-data-grid-font-family` stops at the CJK faces and `sans-serif`.
const GRID_FALLBACKS: [&str; 4] = ["PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Helvetica"];

fn geist(cx: &App, fallbacks: &[&str], bundled: bool) -> Font {
    let family = bundled
        .then(|| cx.try_global::<BundledFont>().map(|font| font.0.clone()))
        .flatten()
        .or_else(|| cx.try_global::<UiFont>().map(|font| font.0.clone()))
        .unwrap_or_else(|| ".SystemUIFont".into());
    let mut font = font(family);
    font.fallbacks = Some(FontFallbacks::from_fonts(fallbacks.iter().map(|name| name.to_string()).collect()));
    font
}

/// `--font-sans`: Geist, then the CJK faces, "Segoe UI", system-ui, sans-serif.
pub fn ui_font(cx: &App) -> Font {
    geist(cx, &UI_FALLBACKS, false)
}

/// `globals.css` "Geist Variable Tabular": Geist with `tnum` on, plus the CJK faces and sans-serif.
pub fn grid_font(cx: &App) -> Font {
    let mut font = geist(cx, &GRID_FALLBACKS, true);
    font.features = FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)]));
    font
}

#[cfg(test)]
mod font_tests {
    use gpui_kit::TestAppContext;

    use super::*;

    #[gpui_kit::test]
    fn ui_font_has_cjk_fallbacks(cx: &mut TestAppContext) {
        let font = cx.update(|cx| ui_font(cx));
        assert_eq!(
            font.fallbacks.unwrap().fallback_list(),
            ["PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Segoe UI", ".AppleSystemUIFont", "Helvetica"]
        );
        assert!(font.features.tag_value_list().is_empty());
    }

    #[gpui_kit::test]
    fn grid_font_is_tabular(cx: &mut TestAppContext) {
        let font = cx.update(|cx| grid_font(cx));
        assert_eq!(font.features.tag_value_list(), [("tnum".to_string(), 1)]);
        assert_eq!(
            font.fallbacks.unwrap().fallback_list(),
            ["PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Helvetica"]
        );
    }
}

/// A Tailwind v4 palette colour by name (`emerald-700`), from the generated sidebar-parity table
/// (`scripts/gpui/sidebar-parity.mjs` `PALETTE_COLORS`). An unknown name is mid grey, so a typo
/// shows up on screen; `tests::tailwind_names_resolve` checks every name the toolbar uses.
pub fn tailwind(name: &str) -> Rgba {
    let [r, g, b] = crate::sidebar::tables::palette(name).unwrap_or([128, 128, 128]);
    Rgba { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a: 1.0 }
}
