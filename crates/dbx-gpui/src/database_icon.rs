//! `components/icons/DatabaseIcon.vue`: the database logo for a type, from the
//! `assetIcons` map generated into `database_icons_generated.rs`, else the Lucide
//! Database icon in `text-blue-400`.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::{
    div, img, prelude::*, rgb, size, svg, AnyElement, App, AssetSource, DevicePixels, Global, ImageCacheError,
    ImageSource, Pixels, Rems, RenderImage, SvgRenderer, SvgSize, SMOOTH_SVG_SCALE_FACTOR,
};

use crate::assets::Assets;
use crate::database_icons_generated::DATABASE_ICON_ALIASES;
use crate::icons::IconName;
use crate::theme::DbxTheme;

/// `.database-logo { transform: scale(1.35) }`.
const LOGO_SCALE: f32 = 1.35;
/// `.database-logo-impala { transform: scale(1.55) }`.
const IMPALA_SCALE: f32 = 1.55;
/// `filter: brightness(0) invert(82%)` turns every opaque pixel into 82 % white.
const LIGHT_LOGO: u32 = 0xd1d1d1;
/// Tailwind v4 `text-blue-400` (sRGB approximation of oklch(70.7% 0.165 254.624)).
const FALLBACK_BLUE: u32 = 0x51a2ff;
const UXDB_DARK: &str = "icons/database/uxdb-dark.svg";

/// What `DatabaseIcon.vue` renders for a type.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DatabaseIconSource {
    /// `<img class="database-logo">`: `invert_in_dark` is the `database-logo-light`
    /// filter (Easysearch in dark mode), `scale` the CSS transform.
    Asset { path: &'static str, invert_in_dark: bool, scale: f32 },
    /// `<Database class="text-blue-400" />`.
    Fallback,
}

/// `normalizedType`: lowercase, runs of whitespace and `-` become `_`.
fn normalize(icon_type: &str) -> String {
    let mut out = String::with_capacity(icon_type.len());
    let mut in_run = false;
    for ch in icon_type.chars().flat_map(char::to_lowercase) {
        if ch.is_whitespace() || ch == '-' {
            if !in_run {
                out.push('_');
            }
            in_run = true;
        } else {
            out.push(ch);
            in_run = false;
        }
    }
    out
}

/// `assetSrc` plus the logo classes of `DatabaseIcon.vue` for `icon_type`.
pub fn database_icon_source(icon_type: &str, dark: bool) -> DatabaseIconSource {
    let normalized = normalize(icon_type);
    let Some(&(_, path)) = DATABASE_ICON_ALIASES.iter().find(|(key, _)| *key == normalized) else {
        return DatabaseIconSource::Fallback;
    };
    DatabaseIconSource::Asset {
        path: if normalized == "uxdb" && dark { UXDB_DARK } else { path },
        invert_in_dark: normalized == "easysearch" && dark,
        scale: if normalized == "impala" { IMPALA_SCALE } else { LOGO_SCALE },
    }
}

/// `connectionIconType` (`lib/connection/connectionPresentation.ts:13-16`):
/// `driver_profile || db_type || "postgres"`.
pub fn connection_icon_type<'a>(db_type: &'a str, driver_profile: Option<&'a str>) -> &'a str {
    [driver_profile.unwrap_or(""), db_type].into_iter().find(|value| !value.is_empty()).unwrap_or("postgres")
}

/// `<DatabaseIcon :db-type>` sized `size` (the `h-* w-*` class at the call site).
pub fn database_icon(icon_type: &str, size: Rems, cx: &App) -> AnyElement {
    match database_icon_source(icon_type, DbxTheme::get(cx).dark) {
        DatabaseIconSource::Asset { path, invert_in_dark, scale } => {
            // `transform: scale()` does not change layout: the box stays `size` and the
            // scaled logo overflows it evenly on every side.
            let logo = size * scale;
            let logo = if invert_in_dark && path.ends_with(".svg") {
                // `brightness(0) invert(82%)` paints every opaque pixel one grey, which is
                // exactly an SVG mask in that colour.
                svg().path(path).size(logo).flex_shrink_0().text_color(rgb(LIGHT_LOGO)).into_any_element()
            } else if path.ends_with(".svg") {
                img(svg_logo_source(path, logo)).size(logo).flex_shrink_0().into_any_element()
            } else {
                img(path).size(logo).flex_shrink_0().into_any_element()
            };
            div().size(size).flex_shrink_0().flex().items_center().justify_center().child(logo).into_any_element()
        }
        DatabaseIconSource::Fallback => svg()
            .path(IconName::Database.path())
            .size(size)
            .flex_shrink_0()
            .text_color(rgb(FALLBACK_BLUE))
            .into_any_element(),
    }
}

/// Colour SVG logos rasterised per (asset path, square side in device pixels). `img(path)`
/// would rasterise once at the file's intrinsic size x 2 (`width="200"` -> 400 px) and the GPU
/// samples that down to ~20 px without mipmaps, so thin strokes alias or fade (FB10). The browser
/// rasterises `<img class="database-logo">` at its drawn size; this does the same. A key per size
/// means a window scale or UI scale change rasterises afresh. `None` records a logo that failed
/// to load, so it is not retried every frame.
#[derive(Default)]
struct LogoRasters(HashMap<(&'static str, u32), Option<Arc<RenderImage>>>);

impl Global for LogoRasters {}

/// Device-pixel side a logo drawn `logical` px wide is rasterised at: the window scale times
/// gpui's `SMOOTH_SVG_SCALE_FACTOR`, as `Window::paint_svg` sizes `svg()` masks.
fn logo_raster_side(logical: Pixels, scale_factor: f32) -> u32 {
    (f32::from(logical) * scale_factor * SMOOTH_SVG_SCALE_FACTOR).ceil().max(1.) as u32
}

/// Rasterises `bytes` to fit a `side` x `side` box (`object-fit: contain`), keeping the aspect ratio.
fn rasterize_svg_logo(renderer: &SvgRenderer, bytes: &[u8], side: u32) -> Option<Arc<RenderImage>> {
    let parsed = renderer.parse_svg(bytes).ok()?;
    let square = DevicePixels(side as i32);
    let image = renderer.render_parsed(&parsed, SvgSize::Size(size(square, square))).ok()?;
    // `SvgSize::Size` fits the width; a portrait logo would overflow, so fit its height instead.
    let rendered = image.size(0);
    if rendered.height.0 <= square.0 {
        return Some(image);
    }
    let width = (side as f32 * rendered.width.0 as f32 / rendered.height.0 as f32).floor().max(1.) as i32;
    renderer.render_parsed(&parsed, SvgSize::Size(size(DevicePixels(width), square))).ok()
}

fn logo_raster(path: &'static str, side: u32, cx: &mut App) -> Option<Arc<RenderImage>> {
    if let Some(cached) = cx.try_global::<LogoRasters>().and_then(|rasters| rasters.0.get(&(path, side))) {
        return cached.clone();
    }
    let image = Assets.load(path).ok().flatten().and_then(|bytes| rasterize_svg_logo(&cx.svg_renderer(), &bytes, side));
    cx.default_global::<LogoRasters>().0.insert((path, side), image.clone());
    image
}

/// `img()` source for a colour SVG logo drawn `logo` wide: resolved at layout time, where the
/// window's rem size (UI scale) and scale factor are known.
fn svg_logo_source(path: &'static str, logo: Rems) -> ImageSource {
    ImageSource::Custom(Arc::new(move |window, cx| {
        let side = logo_raster_side(logo.to_pixels(window.rem_size()), window.scale_factor());
        Some(
            logo_raster(path, side, cx).ok_or_else(|| ImageCacheError::Asset(format!("{path}: not rasterised").into())),
        )
    }))
}

#[cfg(test)]
mod tests {
    use gpui_kit::{ImageAssetLoader, Resource, TestAppContext};

    use super::*;
    use crate::assets::Assets;
    use crate::connections::profiles::picker_icon_type;
    use crate::database_icons_generated::DATABASE_ICON_FILES;
    use gpui_kit::AssetSource;

    fn asset(path: &'static str) -> DatabaseIconSource {
        DatabaseIconSource::Asset { path, invert_in_dark: false, scale: LOGO_SCALE }
    }

    #[test]
    fn database_icon_maps_profiles() {
        // Picker tiles pass `iconTypeMap[value] || value`.
        assert_eq!(database_icon_source(picker_icon_type("custom_mysql"), false), asset("icons/database/mysql.svg"));
        assert_eq!(database_icon_source(picker_icon_type("cache"), false), asset("icons/database/iris.svg"));
        assert_eq!(
            database_icon_source(picker_icon_type("victoriametrics"), true),
            asset("icons/database/victoriametrics.png")
        );
        assert_eq!(database_icon_source("jdbc", false), DatabaseIconSource::Fallback);
        // Saved connections pass `driver_profile || db_type`; DatabaseIcon has no
        // `custom_mysql` key, so Vue shows the fallback there too.
        assert_eq!(database_icon_source("custom_mysql", false), DatabaseIconSource::Fallback);
        assert_eq!(database_icon_source("", false), DatabaseIconSource::Fallback);
        // normalizedType: lowercase, `[\s-]+` -> `_`.
        assert_eq!(database_icon_source("Cloudflare-D1", false), asset("icons/database/cloudflare-d1.svg"));
        assert_eq!(database_icon_source("oracle -  10g", false), asset("icons/database/oracle.svg"));
        // Vue looks up the normalised type, so its hyphenated keys ("sqlite-worker") never match.
        assert_eq!(database_icon_source("sqlite-worker", false), DatabaseIconSource::Fallback);
        // Dark-mode rules.
        assert_eq!(database_icon_source("uxdb", false), asset("icons/database/uxdb.svg"));
        assert_eq!(database_icon_source("uxdb", true), asset("icons/database/uxdb-dark.svg"));
        assert_eq!(database_icon_source("easysearch", false), asset("icons/database/easysearch.svg"));
        assert_eq!(
            database_icon_source("easysearch", true),
            DatabaseIconSource::Asset {
                path: "icons/database/easysearch.svg",
                invert_in_dark: true,
                scale: LOGO_SCALE
            }
        );
        assert_eq!(
            database_icon_source("impala", false),
            DatabaseIconSource::Asset { path: "icons/database/impala.svg", invert_in_dark: false, scale: IMPALA_SCALE }
        );
    }

    #[test]
    fn connection_icon_type_prefers_driver_profile() {
        assert_eq!(connection_icon_type("mysql", Some("mariadb")), "mariadb");
        assert_eq!(connection_icon_type("mysql", Some("")), "mysql");
        assert_eq!(connection_icon_type("mysql", None), "mysql");
        assert_eq!(connection_icon_type("", None), "postgres");
    }

    #[test]
    fn every_database_icon_asset_loads() {
        let files: Vec<&str> = DATABASE_ICON_FILES.iter().map(|(path, _)| *path).collect();
        for (key, path) in DATABASE_ICON_ALIASES.iter().map(|(k, p)| (*k, *p)).chain([("uxdb (dark)", UXDB_DARK)]) {
            assert!(files.contains(&path), "{key} -> {path} is not embedded");
            assert!(Assets.load(path).unwrap().is_some_and(|bytes| !bytes.is_empty()), "{path}");
        }
        // Every embedded logo is referenced (the generator copies only what DatabaseIcon uses).
        for path in &files {
            assert!(*path == UXDB_DARK || DATABASE_ICON_ALIASES.iter().any(|(_, p)| p == path), "{path} unused");
        }
    }

    #[test]
    fn logo_raster_side_follows_size_and_scale() {
        // ds(16) x LOGO_SCALE at rem 16: 21.6 px.
        assert_eq!(logo_raster_side(gpui_kit::px(21.6), 1.), 44);
        assert_eq!(logo_raster_side(gpui_kit::px(21.6), 2.), 87);
        assert_eq!(logo_raster_side(gpui_kit::px(27.), 2.), 108);
        assert_eq!(logo_raster_side(gpui_kit::px(0.), 2.), 1);
    }

    /// FB10: the logo is rasterised at the requested side, not its intrinsic `width="200"` x 2.
    #[test]
    fn svg_logo_rasterises_at_the_requested_side() {
        let renderer = SvgRenderer::new(Arc::new(Assets));
        let load = |path: &str| Assets.load(path).unwrap().unwrap();
        let px = |image: &RenderImage| (image.size(0).width.0, image.size(0).height.0);
        let mysql = load("icons/database/mysql.svg");
        assert_eq!(px(&rasterize_svg_logo(&renderer, &mysql, 44).unwrap()), (44, 44));
        assert_eq!(px(&rasterize_svg_logo(&renderer, &mysql, 87).unwrap()), (87, 87));
        let sqlserver = load("icons/database/sqlserver.svg");
        assert_eq!(px(&rasterize_svg_logo(&renderer, &sqlserver, 87).unwrap()), (87, 87));
        // Landscape (1075 x 1024 viewBox): width fits, height is shorter.
        let (w, h) = px(&rasterize_svg_logo(&renderer, &load("icons/database/informix.svg"), 87).unwrap());
        assert_eq!(w, 87);
        assert!(h < 87, "{h}");
        // Portrait: height fits, width is half.
        let tall = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="20" viewBox="0 0 10 20"><rect width="10" height="20"/></svg>"#;
        assert_eq!(px(&rasterize_svg_logo(&renderer, tall, 40).unwrap()), (20, 40));
        assert!(rasterize_svg_logo(&renderer, b"not svg", 40).is_none());
    }

    /// The drawn logo is rasterised at its device-pixel size and again when the UI scale changes.
    #[gpui_kit::test]
    fn database_icon_rasterises_per_drawn_size(cx: &mut TestAppContext) {
        let cx = cx.add_empty_window();
        let draw = |cx: &mut gpui_kit::VisualTestContext| {
            cx.draw(
                gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)),
                gpui_kit::size(gpui_kit::px(200.), gpui_kit::px(200.)),
                |_, cx| database_icon("mysql", gpui_kit::rems(1.), cx),
            );
        };
        let sides = |cx: &mut gpui_kit::VisualTestContext| {
            let mut sides: Vec<u32> = cx.update(|_, cx| {
                cx.global::<LogoRasters>()
                    .0
                    .keys()
                    .filter(|(path, _)| *path == "icons/database/mysql.svg")
                    .map(|(_, side)| *side)
                    .collect()
            });
            sides.sort();
            sides
        };
        draw(cx);
        let scale = cx.update(|window, _| window.scale_factor());
        let at_16 = logo_raster_side(gpui_kit::px(16. * LOGO_SCALE), scale);
        assert_eq!(sides(cx), vec![at_16]);
        let image =
            cx.update(|_, cx| cx.global::<LogoRasters>().0[&("icons/database/mysql.svg", at_16)].clone().unwrap());
        assert_eq!(image.size(0).width.0 as u32, at_16);

        cx.update(|window, _| window.set_rem_size(gpui_kit::px(20.)));
        draw(cx);
        let at_20 = logo_raster_side(gpui_kit::px(20. * LOGO_SCALE), scale);
        assert_eq!(sides(cx), vec![at_16, at_20]);
    }

    /// GPUI's `img()` decodes every embedded logo (SVG via resvg, PNG and WebP via
    /// the `image` crate's png/webp features that gpui-pre 0.3.11 enables).
    #[gpui_kit::test]
    fn database_icon_files_decode(cx: &mut TestAppContext) {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
        for (path, bytes) in DATABASE_ICON_FILES {
            let file = root.join(path);
            assert_eq!(std::fs::read(&file).unwrap(), *bytes, "{path} embedded bytes differ from the asset file");
            let resource = Resource::Path(file.into());
            cx.update(|cx| cx.fetch_asset::<ImageAssetLoader>(&resource));
            cx.run_until_parked();
            let image = cx
                .update(|cx| cx.fetch_asset::<ImageAssetLoader>(&resource))
                .unwrap_or_else(|| panic!("{path} still loading"))
                .unwrap_or_else(|err| panic!("{path}: {err}"));
            let size = image.size(0);
            assert!(size.width.0 > 0 && size.height.0 > 0, "{path} decoded to an empty image");
        }
    }
}
