//! The pan/zoom canvas model: scene and view geometry, zoom limits, scroll clamping, hit tests and
//! the minimap mapping. Pure: no GPUI types, so every rule is unit-testable.
//!
//! Units. A scene point is in scene units (design px at zoom 1). A view point is in design px of the
//! surface at the current zoom: `view = scene * zoom - scroll`, `(0, 0)` the surface's top-left.
//! Window pixels never reach this file; `view.rs` converts them (by `rem / 16`) in one place.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScenePoint {
    pub x: f32,
    pub y: f32,
}

/// View-local design px (0,0 = the surface's top-left).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ViewPoint {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SceneRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl SceneRect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    /// Half-open: the left and top edges are inside, the right and bottom edges are not.
    pub fn contains(&self, p: ScenePoint) -> bool {
        p.x >= self.x && p.x < self.right() && p.y >= self.y && p.y < self.bottom()
    }

    /// Rects that only touch along an edge do not intersect.
    pub fn intersects(&self, other: &SceneRect) -> bool {
        self.x < other.right() && other.x < self.right() && self.y < other.bottom() && other.y < self.bottom()
    }

    pub fn union(&self, other: &SceneRect) -> SceneRect {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        let (right, bottom) = (self.right().max(other.right()), self.bottom().max(other.bottom()));
        SceneRect { x, y, w: right - x, h: bottom - y }
    }

    pub fn inflate(&self, by: f32) -> SceneRect {
        SceneRect { x: self.x - by, y: self.y - by, w: self.w + 2. * by, h: self.h + 2. * by }
    }

    pub fn center(&self) -> ScenePoint {
        ScenePoint { x: self.x + self.w / 2., y: self.y + self.h / 2. }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomLimits {
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub fit_max: f32,
    /// Fraction of the viewport kept free on each side by `fit` (vue-flow `fitView` padding); 0 for none.
    pub fit_padding: f32,
    /// Decimals `clamp` rounds to (`Some(2)` is EPD:147 `toFixed(2)`); `None` keeps the fraction (d3-zoom).
    pub round_decimals: Option<u8>,
}

impl ZoomLimits {
    pub const EXPLAIN: ZoomLimits =
        ZoomLimits { min: 0.5, max: 1.6, step: 0.15, fit_max: 1.3, fit_padding: 0., round_decimals: Some(2) }; // EPD:72-74

    /// EPD:147: round to `round_decimals` (JS `toFixed(2)` for explain), then clamp to `[min, max]`.
    /// NaN gives `min`.
    pub fn clamp(&self, zoom: f32) -> f32 {
        if zoom.is_nan() {
            return self.min;
        }
        let rounded = match self.round_decimals {
            Some(decimals) => {
                let scale = 10f64.powi(i32::from(decimals));
                ((f64::from(zoom) * scale).round() / scale) as f32
            }
            None => zoom,
        };
        rounded.clamp(self.min, self.max)
    }
}

/// `Content` = an overflow-auto scroll box (`0 ..= content x zoom - viewport`; top-left when smaller;
/// the content rect sits at 0,0); `Free` = vue-flow translate (P4.5): scroll unbounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanClamp {
    Content,
    Free,
}

/// `view = scene x zoom - scroll` (scroll in view px, as `scrollLeft` / `scrollTop`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CanvasTransform {
    pub zoom: f32,
    pub scroll: ViewPoint,
}

impl CanvasTransform {
    pub fn to_view(&self, p: ScenePoint) -> ViewPoint {
        ViewPoint { x: p.x * self.zoom - self.scroll.x, y: p.y * self.zoom - self.scroll.y }
    }

    pub fn to_scene(&self, v: ViewPoint) -> ScenePoint {
        ScenePoint { x: (v.x + self.scroll.x) / self.zoom, y: (v.y + self.scroll.y) / self.zoom }
    }

    pub fn rect_to_view(&self, r: SceneRect) -> SceneRect {
        let origin = self.to_view(ScenePoint { x: r.x, y: r.y });
        SceneRect { x: origin.x, y: origin.y, w: r.w * self.zoom, h: r.h * self.zoom }
    }

    /// A design length at the current zoom.
    pub fn len(&self, design: f32) -> f32 {
        design * self.zoom
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CanvasViewport {
    transform: CanvasTransform,
    viewport: (f32, f32),
    content: SceneRect,
    limits: ZoomLimits,
    clamp: PanClamp,
}

impl CanvasViewport {
    /// Zoom 1, scroll 0 (EPD:78).
    pub fn new(limits: ZoomLimits, clamp: PanClamp) -> Self {
        Self {
            transform: CanvasTransform { zoom: 1., scroll: ViewPoint::default() },
            viewport: (0., 0.),
            content: SceneRect::default(),
            limits,
            clamp,
        }
    }

    pub fn transform(&self) -> CanvasTransform {
        self.transform
    }

    pub fn zoom(&self) -> f32 {
        self.transform.zoom
    }

    /// `Math.round(zoom * 100)` (EPD:214).
    pub fn zoom_percent(&self) -> i32 {
        (self.transform.zoom * 100.).round() as i32
    }

    pub fn viewport_size(&self) -> (f32, f32) {
        self.viewport
    }

    pub fn content_rect(&self) -> SceneRect {
        self.content
    }

    pub fn limits(&self) -> &ZoomLimits {
        &self.limits
    }

    /// Re-clamps the scroll; true when the size changed.
    pub fn set_viewport_size(&mut self, w: f32, h: f32) -> bool {
        if self.viewport == (w, h) {
            return false;
        }
        self.viewport = (w, h);
        self.reclamp();
        true
    }

    /// Re-clamps the scroll. `Content` needs the rect at (0, 0).
    pub fn set_content_rect(&mut self, rect: SceneRect) {
        debug_assert!(
            self.clamp != PanClamp::Content || (rect.x == 0. && rect.y == 0.),
            "a Content canvas keeps its content rect at (0, 0)"
        );
        self.content = rect;
        self.reclamp();
    }

    /// `None`: scroll kept (CSS scale, origin top-left, EPD:227); `Some(p)`: the scene point under `p` stays under it.
    /// True when the zoom or the scroll changed.
    pub fn set_zoom(&mut self, zoom: f32, anchor: Option<ViewPoint>) -> bool {
        let before = self.transform;
        let zoom = self.limits.clamp(zoom);
        if let Some(p) = anchor {
            let scene = self.transform.to_scene(p);
            self.transform.zoom = zoom;
            self.transform.scroll = ViewPoint { x: scene.x * zoom - p.x, y: scene.y * zoom - p.y };
        } else {
            self.transform.zoom = zoom;
        }
        self.reclamp();
        self.transform != before
    }

    /// EPD:150-152.
    pub fn zoom_in(&mut self) -> bool {
        self.set_zoom(self.transform.zoom + self.limits.step, None)
    }

    /// EPD:154-156.
    pub fn zoom_out(&mut self) -> bool {
        self.set_zoom(self.transform.zoom - self.limits.step, None)
    }

    /// EPD:158-163: `min(vw / cw, vh / ch, fit_max)` through `clamp`; `fit_padding` shrinks the viewport first.
    /// `Free` also centres the content rect. False and unchanged when any size is 0.
    pub fn fit(&mut self) -> bool {
        let (vw, vh) = self.viewport;
        let (cw, ch) = (self.content.w, self.content.h);
        if !(vw > 0. && vh > 0. && cw > 0. && ch > 0.) {
            return false;
        }
        let keep = 1. - 2. * self.limits.fit_padding;
        let zoom = (vw * keep / cw).min(vh * keep / ch).min(self.limits.fit_max);
        let before = self.transform;
        self.transform.zoom = self.limits.clamp(zoom);
        if self.clamp == PanClamp::Free {
            self.center_on(self.content.center());
        }
        self.reclamp();
        self.transform != before
    }

    /// Scroll −= d, clamped.
    pub fn pan_by(&mut self, dx: f32, dy: f32) -> bool {
        let before = self.transform.scroll;
        self.transform.scroll = ViewPoint { x: before.x - dx, y: before.y - dy };
        self.reclamp();
        self.transform.scroll != before
    }

    pub fn scroll_to(&mut self, x: f32, y: f32) {
        self.transform.scroll = ViewPoint { x, y };
        self.reclamp();
    }

    /// `Content`: `max(0, content x zoom - viewport)` per axis; `Free`: infinite.
    pub fn max_scroll(&self) -> ViewPoint {
        match self.clamp {
            PanClamp::Free => ViewPoint { x: f32::INFINITY, y: f32::INFINITY },
            PanClamp::Content => ViewPoint {
                x: (self.content.w * self.transform.zoom - self.viewport.0).max(0.),
                y: (self.content.h * self.transform.zoom - self.viewport.1).max(0.),
            },
        }
    }

    /// Minimap hook: the scene rect the viewport shows.
    pub fn visible_scene_rect(&self) -> SceneRect {
        let t = self.transform;
        SceneRect {
            x: t.scroll.x / t.zoom,
            y: t.scroll.y / t.zoom,
            w: self.viewport.0 / t.zoom,
            h: self.viewport.1 / t.zoom,
        }
    }

    /// Minimap hook: centres the viewport on `p` (then clamps).
    pub fn center_on(&mut self, p: ScenePoint) {
        let z = self.transform.zoom;
        self.transform.scroll = ViewPoint { x: p.x * z - self.viewport.0 / 2., y: p.y * z - self.viewport.1 / 2. };
        self.reclamp();
    }

    fn reclamp(&mut self) {
        if self.clamp == PanClamp::Content {
            let max = self.max_scroll();
            let s = self.transform.scroll;
            self.transform.scroll = ViewPoint { x: s.x.clamp(0., max.x), y: s.y.clamp(0., max.y) };
        }
    }
}

/// The topmost (last) rect containing `p`.
pub fn hit_test<K: Copy>(items: &[(K, SceneRect)], p: ScenePoint) -> Option<K> {
    items.iter().rev().find(|(_, rect)| rect.contains(p)).map(|(key, _)| *key)
}

/// Keys whose rect intersects `visible.inflate(margin)`, in order (the cull list).
pub fn visible_items<K: Copy>(items: &[(K, SceneRect)], visible: SceneRect, margin: f32) -> Vec<K> {
    let area = visible.inflate(margin);
    items.iter().filter(|(_, rect)| rect.intersects(&area)).map(|(key, _)| *key).collect()
}

/// Shortest scene distance from `p` to the polyline (0 or 1 point: distance to that point; none: infinity).
pub fn distance_to_polyline(points: &[ScenePoint], p: ScenePoint) -> f32 {
    let dist = |a: ScenePoint, b: ScenePoint| ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt();
    match points {
        [] => f32::INFINITY,
        [only] => dist(*only, p),
        _ => points
            .windows(2)
            .map(|seg| {
                let (a, b) = (seg[0], seg[1]);
                let (dx, dy) = (b.x - a.x, b.y - a.y);
                let len2 = dx * dx + dy * dy;
                let t = if len2 == 0. { 0. } else { (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0., 1.) };
                dist(ScenePoint { x: a.x + t * dx, y: a.y + t * dy }, p)
            })
            .fold(f32::INFINITY, f32::min),
    }
}

/// Minimap hook: `content ∪ visible` fitted and centred in `size`. `origin` is the scene point at the
/// minimap's top-left, `scale` is minimap px per scene unit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MinimapGeometry {
    pub scale: f32,
    pub origin: ScenePoint,
    /// The visible scene rect in minimap px.
    pub viewport: SceneRect,
}

impl MinimapGeometry {
    pub fn to_scene(&self, p: ViewPoint) -> ScenePoint {
        ScenePoint { x: self.origin.x + p.x / self.scale, y: self.origin.y + p.y / self.scale }
    }

    pub fn rect_to_minimap(&self, r: SceneRect) -> SceneRect {
        SceneRect {
            x: (r.x - self.origin.x) * self.scale,
            y: (r.y - self.origin.y) * self.scale,
            w: r.w * self.scale,
            h: r.h * self.scale,
        }
    }
}

pub fn minimap_geometry(content: SceneRect, visible: SceneRect, size: (f32, f32)) -> MinimapGeometry {
    let bounds = content.union(&visible);
    let fitted = (size.0 / bounds.w).min(size.1 / bounds.h);
    let scale = if fitted.is_finite() && fitted > 0. { fitted } else { 1. };
    let center = bounds.center();
    let origin = ScenePoint { x: center.x - size.0 / 2. / scale, y: center.y - size.1 / 2. / scale };
    let mut geometry = MinimapGeometry { scale, origin, viewport: SceneRect::default() };
    geometry.viewport = geometry.rect_to_minimap(visible);
    geometry
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> SceneRect {
        SceneRect { x, y, w, h }
    }

    fn sp(x: f32, y: f32) -> ScenePoint {
        ScenePoint { x, y }
    }

    fn vp(x: f32, y: f32) -> ViewPoint {
        ViewPoint { x, y }
    }

    fn content(clamp: PanClamp, viewport: (f32, f32), size: (f32, f32)) -> CanvasViewport {
        let mut v = CanvasViewport::new(ZoomLimits::EXPLAIN, clamp);
        v.set_viewport_size(viewport.0, viewport.1);
        v.set_content_rect(rect(0., 0., size.0, size.1));
        v
    }

    /// The Vue diagram spec, lines 222-237.
    #[test]
    fn zoom_steps_clamp_like_vue() {
        let mut v = CanvasViewport::new(ZoomLimits::EXPLAIN, PanClamp::Content);
        for _ in 0..10 {
            v.zoom_out();
        }
        assert_eq!((v.zoom(), v.zoom_percent()), (0.5, 50));
        for _ in 0..20 {
            v.zoom_in();
        }
        assert_eq!((v.zoom(), v.zoom_percent()), (1.6, 160));
        assert_eq!(ZoomLimits::EXPLAIN.clamp(0.7451), 0.75);
        assert_eq!(ZoomLimits::EXPLAIN.clamp(9.0), 1.6);
        assert_eq!(ZoomLimits::EXPLAIN.clamp(0.0), 0.5);
        assert_eq!(ZoomLimits::EXPLAIN.clamp(f32::NAN), 0.5);
    }

    #[test]
    fn clamp_without_rounding_keeps_fraction() {
        let limits = ZoomLimits { round_decimals: None, ..ZoomLimits::EXPLAIN };
        assert_eq!(limits.clamp(0.7451), 0.7451);
        assert_eq!(limits.clamp(9.0), 1.6);
        assert_eq!(limits.clamp(f32::NAN), 0.5);
        assert_eq!(ZoomLimits { round_decimals: Some(0), ..limits }.clamp(1.2), 1.0);
    }

    #[test]
    fn fit_uses_smaller_ratio_capped() {
        let mut v = content(PanClamp::Content, (1000., 400.), (500., 800.));
        assert!(v.fit());
        assert_eq!(v.zoom(), 0.5);
        let mut v = content(PanClamp::Content, (1000., 400.), (100., 100.));
        assert!(v.fit());
        assert_eq!(v.zoom(), 1.3);
        let mut v = content(PanClamp::Content, (0., 400.), (100., 100.));
        let before = v.clone();
        assert!(!v.fit());
        assert_eq!(v, before);
        // vue-flow style padding shrinks the viewport on both sides first.
        let limits =
            ZoomLimits { min: 0.1, max: 2., step: 0.1, fit_max: 2., fit_padding: 0.1, round_decimals: Some(2) };
        let mut v = CanvasViewport::new(limits, PanClamp::Free);
        v.set_viewport_size(1000., 500.);
        v.set_content_rect(rect(-100., -50., 800., 200.));
        assert!(v.fit());
        assert_eq!(v.zoom(), 1.0); // min(800 / 800, 400 / 200)
        let visible = v.visible_scene_rect();
        assert!((visible.center().x - 300.).abs() < 0.01 && (visible.center().y - 50.).abs() < 0.01);
    }

    #[test]
    fn content_clamp_behaves_like_scroll() {
        let mut v = content(PanClamp::Content, (400., 300.), (1000., 500.));
        assert_eq!(v.max_scroll(), vp(600., 200.));
        // Panning right past the start and left past the end both clamp.
        assert!(!v.pan_by(50., 50.));
        assert!(v.pan_by(-5000., -5000.));
        assert_eq!(v.transform().scroll, vp(600., 200.));
        // Zoom-out re-clamps (1000 x 0.5 - 400 = 100).
        v.set_zoom(0.5, None);
        assert_eq!(v.transform().scroll, vp(100., 0.));
        // Content smaller than the viewport sits at 0.
        v.set_content_rect(rect(0., 0., 100., 100.));
        assert_eq!(v.max_scroll(), vp(0., 0.));
        assert_eq!(v.transform().scroll, vp(0., 0.));
        assert!(!v.pan_by(-30., -30.));
        assert_eq!(v.transform().scroll, vp(0., 0.));
    }

    #[test]
    fn free_clamp_allows_negative_scroll() {
        let mut v = content_free();
        assert!(v.pan_by(120., 80.));
        assert_eq!(v.transform().scroll, vp(-120., -80.));
        assert!(v.max_scroll().x.is_infinite());
    }

    fn content_free() -> CanvasViewport {
        let mut v = CanvasViewport::new(ZoomLimits::EXPLAIN, PanClamp::Free);
        v.set_viewport_size(400., 300.);
        v.set_content_rect(rect(0., 0., 100., 100.));
        v
    }

    #[test]
    fn zoom_without_anchor_keeps_scroll() {
        let mut v = content(PanClamp::Content, (400., 300.), (2000., 2000.));
        v.scroll_to(300., 200.);
        assert!(v.set_zoom(1.5, None));
        assert_eq!(v.transform().scroll, vp(300., 200.));
    }

    #[test]
    fn zoom_anchor_keeps_point_under_pointer() {
        let mut v = content(PanClamp::Content, (400., 300.), (2000., 2000.));
        v.scroll_to(300., 200.);
        let pointer = vp(120., 90.);
        let before = v.transform().to_scene(pointer);
        assert!(v.set_zoom(1.5, Some(pointer)));
        let after = v.transform().to_scene(pointer);
        assert!((before.x - after.x).abs() < 0.01 && (before.y - after.y).abs() < 0.01, "{before:?} vs {after:?}");
    }

    #[test]
    fn transform_round_trip() {
        let t = CanvasTransform { zoom: 1.37, scroll: vp(40., -12.) };
        let p = sp(210., 95.);
        let back = t.to_scene(t.to_view(p));
        assert!((back.x - p.x).abs() < 1e-3 && (back.y - p.y).abs() < 1e-3);
        let r = t.rect_to_view(rect(10., 20., 100., 50.));
        assert!((r.w - 137.).abs() < 1e-3 && (r.h - 68.5).abs() < 1e-3);
        assert!((t.len(10.) - 13.7).abs() < 1e-4);
    }

    #[test]
    fn hit_test_topmost_wins() {
        let items = [(1, rect(0., 0., 100., 100.)), (2, rect(50., 50., 100., 100.))];
        assert_eq!(hit_test(&items, sp(60., 60.)), Some(2));
        assert_eq!(hit_test(&items, sp(10., 10.)), Some(1));
    }

    #[test]
    fn hit_test_misses_gap() {
        let items = [(1, rect(0., 0., 100., 100.)), (2, rect(200., 0., 100., 100.))];
        assert_eq!(hit_test(&items, sp(150., 50.)), None);
        assert_eq!(hit_test(&items, sp(100., 50.)), None, "the right edge is outside");
    }

    #[test]
    fn visible_items_culls_offscreen() {
        let items = [(1, rect(0., 0., 100., 100.)), (2, rect(1000., 0., 100., 100.)), (3, rect(410., 0., 50., 50.))];
        let visible = rect(0., 0., 400., 300.);
        assert_eq!(visible_items(&items, visible, 0.), vec![1]);
        assert_eq!(visible_items(&items, visible, 64.), vec![1, 3]);
    }

    #[test]
    fn polyline_distance() {
        let line = [sp(0., 0.), sp(10., 0.), sp(10., 10.)];
        assert_eq!(distance_to_polyline(&line, sp(5., 3.)), 3.);
        assert_eq!(distance_to_polyline(&line, sp(13., 5.)), 3.);
        assert_eq!(distance_to_polyline(&line[..1], sp(3., 4.)), 5.);
    }

    #[test]
    fn minimap_geometry_round_trip() {
        let mut v = content(PanClamp::Content, (400., 300.), (2000., 1000.));
        v.scroll_to(500., 200.);
        let visible = v.visible_scene_rect();
        let g = minimap_geometry(v.content_rect(), visible, (200., 100.));
        let centre = vp(g.viewport.x + g.viewport.w / 2., g.viewport.y + g.viewport.h / 2.);
        let scene = g.to_scene(centre);
        let want = visible.center();
        assert!((scene.x - want.x).abs() < 0.01 && (scene.y - want.y).abs() < 0.01);
        // The whole content fits the minimap.
        let all = g.rect_to_minimap(v.content_rect());
        assert!(all.x >= -0.01 && all.right() <= 200.01 && all.y >= -0.01 && all.bottom() <= 100.01);
    }
}
