//! A reusable pan/zoom canvas: the model (`model`), the surface and its state (`view`) and the
//! scene-space painter (`paint`).

pub mod model;
pub mod paint;
pub mod view;

pub use model::{
    distance_to_polyline, hit_test, minimap_geometry, visible_items, CanvasTransform, CanvasViewport, MinimapGeometry,
    PanClamp, ScenePoint, SceneRect, ViewPoint, ZoomLimits,
};
pub use paint::{CanvasPaint, TextAnchor};
pub use view::{
    pan_zoom_surface, window_drag, CanvasConfig, CanvasEvent, CanvasScale, GridBackground, PanZoomCanvas,
    PanZoomSurface, WheelMode, PAN_BUTTON_MIDDLE, PAN_BUTTON_RIGHT,
};
