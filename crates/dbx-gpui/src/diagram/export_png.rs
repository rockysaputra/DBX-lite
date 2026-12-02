//! PNG export of the ER diagram (plan P4.5 Task 7): rasterises the exported SVG with `resvg`. Mirrors `svgToPngBlob`
//! (`DF:163-217`): the natural size comes from the SVG's `width` and `height`, the canvas is filled with `#fafafa`,
//! the requested scale is clamped by [`resolve_png_export_scale`] (never below [`MIN_PNG_EXPORT_SCALE`]) and halved
//! while the pixmap cannot be allocated. Pure CPU, no GPUI types: the caller runs it off the UI thread.
//!
//! Vue's retry exists because a browser returns a null blob when the canvas is too big. `Pixmap::new` only
//! fails on a zero or overflowing size and aborts the process when the allocation itself fails, so the
//! buffer is reserved with `try_reserve_exact` here and handed to `Pixmap::from_vec`: a failed reservation
//! is the same "could not make the canvas" condition and halves the scale.

use std::sync::OnceLock;

use resvg::tiny_skia::{Color, IntSize, Pixmap, Transform};
use resvg::usvg;

use super::export_text::{resolve_png_export_scale, MIN_PNG_EXPORT_SCALE};

/// The rendered PNG and its pixel size.
pub struct PngOutput {
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// The font set the SVG's families resolve to. The SVG names `Arial, Helvetica, sans-serif` and
/// `Menlo, Consolas, monospace`; without a database holding the system fonts (and generic families that exist on
/// the machine) `resvg` draws no text at all. The generic families are only pointed at a name the machine
/// really has (macOS names; elsewhere fontdb's own defaults stay), and the system scan runs once.
fn font_database() -> &'static usvg::fontdb::Database {
    static DATABASE: OnceLock<usvg::fontdb::Database> = OnceLock::new();
    DATABASE.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        let has = |db: &usvg::fontdb::Database, name: &str| {
            db.faces().any(|face| face.families.iter().any(|(family, _)| family.eq_ignore_ascii_case(name)))
        };
        if has(&db, "Helvetica") {
            db.set_sans_serif_family("Helvetica");
        }
        if has(&db, "Menlo") {
            db.set_monospace_family("Menlo");
        }
        db
    })
}

/// A cleared `width x height` RGBA pixmap, or `None` when it is empty, overflows, exceeds `max_bytes` or the
/// allocator cannot give the memory (the test seam: `max_bytes` stands in for an allocator that says no).
fn try_pixmap(width: u32, height: u32, max_bytes: usize) -> Option<Pixmap> {
    let len = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
    if len == 0 || len > max_bytes {
        return None;
    }
    let mut data: Vec<u8> = Vec::new();
    data.try_reserve_exact(len).ok()?;
    data.resize(len, 0);
    Pixmap::from_vec(data, IntSize::from_wh(width, height)?)
}

/// `svgToPngBlob(svg, scale)`.
pub fn svg_to_png(svg: &str, scale: f64) -> Result<PngOutput, String> {
    svg_to_png_with_budget(svg, scale, usize::MAX)
}

/// [`svg_to_png`] where a pixmap larger than `max_bytes` counts as an allocation failure.
pub fn svg_to_png_with_budget(svg: &str, scale: f64, max_bytes: usize) -> Result<PngOutput, String> {
    let mut options = usvg::Options::default();
    *options.fontdb_mut() = font_database().clone();
    let tree = usvg::Tree::from_str(svg, &options).map_err(|_| "Failed to load SVG for PNG export".to_string())?;
    let natural_width = f64::from(tree.size().width());
    let natural_height = f64::from(tree.size().height());

    let mut attempt = resolve_png_export_scale(natural_width, natural_height, scale).max(MIN_PNG_EXPORT_SCALE);
    loop {
        let width = (natural_width * attempt).ceil().max(1.) as u32;
        let height = (natural_height * attempt).ceil().max(1.) as u32;
        if let Some(mut pixmap) = try_pixmap(width, height, max_bytes) {
            pixmap.fill(Color::from_rgba8(0xfa, 0xfa, 0xfa, 0xff));
            // `drawImage(img, 0, 0, width, height)`: each axis is stretched to the ceiled size.
            let transform = Transform::from_scale(
                (f64::from(width) / natural_width) as f32,
                (f64::from(height) / natural_height) as f32,
            );
            resvg::render(&tree, transform, &mut pixmap.as_mut());
            let bytes = pixmap.encode_png().map_err(|error| error.to_string())?;
            return Ok(PngOutput { bytes, width, height });
        }
        let next = attempt / 2.;
        if next < MIN_PNG_EXPORT_SCALE {
            return Err(format!("PNG encode failed for {width}x{height} canvas"));
        }
        attempt = next;
    }
}
