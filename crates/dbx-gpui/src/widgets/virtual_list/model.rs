//! The pure side of the virtualised tree list: window math and the row source.
//!
//! Mirrors the plain `RecycleScroller` of `RedisKeyBrowser.vue:3349` (`:item-size="30"`,
//! `:buffer="600"`) and the on-demand `Proxy` row source of `RedisGroupedKeyList.vue:100-115`.
//! Nothing here allocates: 200,000 rows cost the same as 20.

use std::ops::Range;
use std::sync::Arc;

/// `RKB:3349` `:item-size="30"`, in design px.
pub const ROW_HEIGHT: f32 = 30.0;
/// `RKB:3349` `:buffer="600"`, in design px. For hosts that prefetch; the list itself builds only
/// the rows in view.
pub const BUFFER_PX: f32 = 600.0;
/// `RKB:3362` `paddingLeft: 4 + depth * 10`.
pub const INDENT_BASE: f32 = 4.0;
pub const INDENT_STEP: f32 = 10.0;

pub type RowId = Arc<str>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Leaf,
    Group { expanded: bool },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowMeta {
    pub id: RowId,
    pub depth: u16,
    pub kind: RowKind,
}

/// Read on demand. The widget never stores more than the rows in view.
pub trait RowSource {
    fn len(&self) -> usize;
    /// `Some` for every `ix < len()`. A `None` there is painted as a blank 30 px row, so the rows
    /// after it keep their place.
    fn row(&self, ix: usize) -> Option<RowMeta>;
    /// Position of a row by id (`RedisGroupedKeyList` `positions.get`); `None` when gone. Must not
    /// scan all rows.
    fn index_of(&self, id: &RowId) -> Option<usize>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckState {
    None,
    Partial,
    All,
}

/// The rows the viewport needs: `floor(top / ROW_HEIGHT) .. ceil((top + viewport) / ROW_HEIGHT)`,
/// clamped to `len`. O(1), no allocation.
pub fn visible_range(scroll_top: f32, viewport_h: f32, len: usize) -> Range<usize> {
    let top = scroll_top.max(0.0);
    let start = ((top / ROW_HEIGHT).floor() as usize).min(len);
    let end = (((top + viewport_h.max(0.0)) / ROW_HEIGHT).ceil() as usize).min(len);
    start..end.max(start)
}

/// [`visible_range`] widened by `BUFFER_PX / ROW_HEIGHT` = 20 rows each side.
pub fn buffered_range(scroll_top: f32, viewport_h: f32, len: usize) -> Range<usize> {
    let visible = visible_range(scroll_top, viewport_h, len);
    let rows = (BUFFER_PX / ROW_HEIGHT) as usize;
    visible.start.saturating_sub(rows)..visible.end.saturating_add(rows).min(len)
}

/// `len * ROW_HEIGHT` (200,000 rows = 6,000,000).
pub fn content_height(len: usize) -> f32 {
    len as f32 * ROW_HEIGHT
}

pub fn clamp_scroll(top: f32, viewport_h: f32, len: usize) -> f32 {
    let max = (content_height(len) - viewport_h.max(0.0)).max(0.0);
    top.clamp(0.0, max)
}

/// First row not hidden by `obscured_px` (`RedisGroupedKeyList.vue:91` `firstUnobscuredRowIndex`:
/// `findItemIndex(scroll start + sticky height)`; 0 obscured here, R1 builds no sticky layer).
pub fn anchor_row(scroll_top: f32, obscured_px: f32) -> usize {
    ((scroll_top.max(0.0) + obscured_px.max(0.0)) / ROW_HEIGHT).floor() as usize
}

/// `RKB:3362` `4 + depth * 10`.
pub fn indent_px(depth: u16) -> f32 {
    INDENT_BASE + f32::from(depth) * INDENT_STEP
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollInfo {
    pub top: f32,
    pub viewport_h: f32,
    pub content_h: f32,
}

impl ScrollInfo {
    /// `redisKeyInfiniteScroll.ts:12-15`: a viewport, and `top + viewport >= content - threshold`.
    pub fn near_end(&self, threshold_px: f32) -> bool {
        self.viewport_h > 0.0 && self.top + self.viewport_h >= self.content_h - threshold_px.max(0.0)
    }

    pub fn first_row(&self) -> usize {
        anchor_row(self.top, 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_range_math() {
        assert_eq!(visible_range(0.0, 300.0, 10), 0..10);
        assert_eq!(visible_range(29.0, 300.0, 10), 0..10);
        assert_eq!(visible_range(30.0, 300.0, 10), 1..10);
        assert_eq!(visible_range(31.0, 300.0, 10), 1..10);
        assert_eq!(visible_range(0.0, 90.0, 10), 0..3);
        assert_eq!(visible_range(31.0, 90.0, 10), 1..5);
        assert_eq!(visible_range(5_000.0, 300.0, 10), 10..10);
        assert_eq!(visible_range(0.0, 300.0, 0), 0..0);
    }

    #[test]
    fn buffered_range_is_visible_plus_20() {
        assert_eq!(buffered_range(3_000.0, 300.0, 200_000), 80..130);
        assert_eq!(buffered_range(0.0, 300.0, 200_000), 0..30);
        assert_eq!(buffered_range(0.0, 300.0, 10), 0..10);
    }

    #[test]
    fn content_height_200k_is_6_000_000() {
        assert_eq!(content_height(200_000), 6_000_000.0);
        assert_eq!(content_height(0), 0.0);
    }

    #[test]
    fn clamp_scroll_bounds() {
        assert_eq!(clamp_scroll(-5.0, 300.0, 100), 0.0);
        assert_eq!(clamp_scroll(10_000.0, 300.0, 100), 2_700.0);
        assert_eq!(clamp_scroll(100.0, 300.0, 100), 100.0);
        assert_eq!(clamp_scroll(100.0, 300.0, 5), 0.0);
    }

    #[test]
    fn anchor_row_floor() {
        assert_eq!(anchor_row(0.0, 0.0), 0);
        assert_eq!(anchor_row(59.0, 0.0), 1);
        assert_eq!(anchor_row(60.0, 0.0), 2);
        assert_eq!(anchor_row(30.0, 30.0), 2);
    }

    #[test]
    fn indent_matches_vue() {
        assert_eq!(indent_px(0), 4.0);
        assert_eq!(indent_px(3), 34.0);
    }

    #[test]
    fn near_end_threshold() {
        let info = ScrollInfo { top: 5_000.0, viewport_h: 300.0, content_h: 6_000_000.0 };
        assert!(!info.near_end(100.0));
        let end = ScrollInfo { top: 5_999_650.0, viewport_h: 300.0, content_h: 6_000_000.0 };
        assert!(end.near_end(100.0));
        assert!(!ScrollInfo { top: 0.0, viewport_h: 0.0, content_h: 0.0 }.near_end(100.0));
        assert_eq!(end.first_row(), 199_988);
    }
}
