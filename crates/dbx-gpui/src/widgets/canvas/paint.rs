//! `CanvasPaint`: scene-space drawing for the `paint_below` / `paint_above` layers of a
//! [`PanZoomSurface`](super::PanZoomSurface). Scene units are design px at zoom 1; every length and
//! point is multiplied by the zoom and by `rem / 16` (the UI scale), so strokes and text scale like
//! an SVG under `transform: scale(zoom)`.

use gpui_kit::{
    fill, point, px, quad, size, transparent_black, App, BorderStyle, Bounds, Font, PathBuilder, PathStyle, Pixels,
    Point, Rgba, SharedString, StrokeOptions, TextAlign, TextRun, Window,
};
use lyon::path::{LineCap, LineJoin};

use super::model::{CanvasTransform, ScenePoint, SceneRect};

pub struct CanvasPaint {
    /// The surface bounds in window pixels.
    pub bounds: Bounds<Pixels>,
    pub transform: CanvasTransform,
    /// The window rem in px (16 at UI scale 1).
    pub rem: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAnchor {
    Start,
    End,
}

impl CanvasPaint {
    /// A scene point in window pixels.
    pub fn point(&self, p: ScenePoint) -> Point<Pixels> {
        let view = self.transform.to_view(p);
        let scale = self.rem / 16.;
        self.bounds.origin + point(px(view.x * scale), px(view.y * scale))
    }

    /// A design length in window pixels: `design * zoom * rem / 16`.
    pub fn len(&self, design: f32) -> Pixels {
        px(self.transform.len(design) * self.rem / 16.)
    }

    fn window_rect(&self, rect: SceneRect) -> Bounds<Pixels> {
        Bounds::new(self.point(ScenePoint { x: rect.x, y: rect.y }), size(self.len(rect.w), self.len(rect.h)))
    }

    /// Round caps and joins (EPD:229).
    fn stroke_builder(&self, width: f32) -> PathBuilder {
        let options = StrokeOptions::default()
            .with_line_width(f32::from(self.len(width)))
            .with_line_cap(LineCap::Round)
            .with_line_join(LineJoin::Round);
        PathBuilder::stroke(px(0.)).with_style(PathStyle::Stroke(options))
    }

    fn polyline(&self, mut builder: PathBuilder, points: &[ScenePoint], color: Rgba, window: &mut Window) {
        let Some((first, rest)) = points.split_first() else { return };
        if rest.is_empty() {
            return;
        }
        builder.move_to(self.point(*first));
        for p in rest {
            builder.line_to(self.point(*p));
        }
        if let Ok(path) = builder.build() {
            window.paint_path(path, color);
        }
    }

    /// Polyline; the width scales with the zoom (SVG stroke under `scale()`); round caps and joins.
    pub fn stroke(&self, points: &[ScenePoint], width: f32, color: Rgba, window: &mut Window) {
        self.polyline(self.stroke_builder(width), points, color, window);
    }

    /// [`stroke`](Self::stroke), dashed: `dash` is on / off lengths in design px (scaled like the width).
    pub fn stroke_dashed(&self, points: &[ScenePoint], width: f32, dash: &[f32], color: Rgba, window: &mut Window) {
        let lengths: Vec<Pixels> = dash.iter().map(|d| self.len(*d)).collect();
        self.polyline(self.stroke_builder(width).dash_array(&lengths), points, color, window);
    }

    pub fn fill_rect(&self, rect: SceneRect, radius: f32, color: Rgba, window: &mut Window) {
        window.paint_quad(fill(self.window_rect(rect), color).corner_radii(self.len(radius)));
    }

    /// A rounded outline drawn inside `rect` (layer boxes, selection).
    pub fn stroke_rect(&self, rect: SceneRect, radius: f32, width: f32, color: Rgba, window: &mut Window) {
        window.paint_quad(quad(
            self.window_rect(rect),
            self.len(radius),
            transparent_black(),
            self.len(width),
            color,
            BorderStyle::Solid,
        ));
    }

    /// The shaped width of `text` at `size`, in scene units (what `text` would advance by).
    pub fn text_width(&self, text: &SharedString, size: f32, font: Font, window: &mut Window) -> f32 {
        if text.is_empty() {
            return 0.;
        }
        let run = TextRun {
            len: text.len(),
            font,
            color: Rgba { r: 0., g: 0., b: 0., a: 1. }.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window.text_system().shape_line(text.clone(), self.len(size), std::slice::from_ref(&run), None);
        let per_scene_unit = self.transform.len(1.) * self.rem / 16.;
        if per_scene_unit > 0. {
            f32::from(shaped.width) / per_scene_unit
        } else {
            0.
        }
    }

    /// Text at scale: `shape_line` at `size x zoom x rem / 16` (gpui caches the layouts itself). `at.y` is
    /// the baseline (SVG `<text y>`); `anchor` says whether `at.x` is the start or the end of the text.
    pub fn text(
        &self,
        at: ScenePoint,
        text: &SharedString,
        size: f32,
        font: Font,
        color: Rgba,
        anchor: TextAnchor,
        window: &mut Window,
        cx: &mut App,
    ) {
        if text.is_empty() {
            return;
        }
        let run = TextRun {
            len: text.len(),
            font,
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped = window.text_system().shape_line(text.clone(), self.len(size), std::slice::from_ref(&run), None);
        let mut origin = self.point(at);
        if anchor == TextAnchor::End {
            origin.x -= shaped.width;
        }
        // A line box of exactly ascent + descent puts the baseline `ascent` below the origin.
        origin.y -= shaped.ascent;
        let line_height = shaped.ascent + shaped.descent;
        let _ = shaped.paint(origin, line_height, TextAlign::Left, None, window, cx);
    }
}
