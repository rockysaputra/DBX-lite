//! Drag reordering of connection and group rows, and of pinned rows (`composables/useDragSort.ts`,
//! `TreeItem.vue:1140-1218, 1378-1384, 1540-1541`).
//!
//! - A press on a connection or group row (`canReorderTreeNode`), or on the pin handle of a
//!   pinned row (`startPinnedOrderDrag`), arms a drag. It starts once the pointer has moved 5 px
//!   on either axis (`DRAG_THRESHOLD`, `:214-244`).
//! - On a group row the middle third is `inside`, otherwise the upper half is `before` and the
//!   lower half `after` (`updateTarget`, `:302-325`). A connection row has no `inside` zone.
//! - While the pointer is in a 40 px band at the top or bottom of the list, the list scrolls
//!   4 to 20 px per frame (`dragSortAutoScrollDelta`, `:65-87`).
//! - The drop calls `reorderSidebarEntries` (TI:1155-1166, a multi-selection moves together) or
//!   `reorderPinnedTreeNodes` (TI:1156-1159).
//!
//! The pointer is tracked on the list area (Vue listens on `document`), so a drag that leaves the
//! tree ends on release outside it without a drop.

use crate::workspace::metrics::{ds, ds_px_cx, rem_scale};
use std::time::Duration;

use gpui_kit::{div, point, prelude::*, px, BoxShadow, Context, Div, Pixels, Point};

use super::tree::SidebarTree;
use super::ViewSettings;
use crate::sidebar::layout::DropPosition;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::pins::pin_key;
use crate::theme::DbxTheme;

/// `DRAG_THRESHOLD`.
pub const DRAG_THRESHOLD: f32 = 5.;
/// `DRAG_SORT_AUTO_SCROLL_EDGE_SIZE`.
pub const AUTO_SCROLL_EDGE: f32 = 40.;
/// `DRAG_SORT_AUTO_SCROLL_HORIZONTAL_TOLERANCE`.
const AUTO_SCROLL_HORIZONTAL_TOLERANCE: f32 = 32.;
/// `DRAG_SORT_AUTO_SCROLL_MIN_SPEED` and `..._MAX_SPEED`, in px per frame.
pub const AUTO_SCROLL_MIN_SPEED: f32 = 4.;
pub const AUTO_SCROLL_MAX_SPEED: f32 = 20.;
/// One animation frame.
const FRAME: Duration = Duration::from_millis(16);

/// `Math.abs(dx) < DRAG_THRESHOLD && Math.abs(dy) < DRAG_THRESHOLD` is "not yet a drag".
pub fn exceeds_threshold(dx: f32, dy: f32) -> bool {
    dx.abs() >= DRAG_THRESHOLD || dy.abs() >= DRAG_THRESHOLD
}

/// `updateTarget`'s zones for a pointer `y` px below the row's top (`height` tall).
pub fn drop_position(y: f32, height: f32, is_group: bool) -> DropPosition {
    let third = height / 3.;
    if is_group && y > third && y < height - third {
        DropPosition::Inside
    } else if y < height / 2. {
        DropPosition::Before
    } else {
        DropPosition::After
    }
}

/// What `dragSortAutoScrollDelta` reads.
#[derive(Clone, Copy, Debug)]
pub struct AutoScrollInput {
    pub pointer_x: f32,
    pub pointer_y: f32,
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
    pub scroll_top: f32,
    pub client_height: f32,
    pub scroll_height: f32,
}

/// `dragSortAutoScrollDelta`: the signed scroll step for this frame (0 outside the bands or when
/// the list is already at that end).
pub fn auto_scroll_delta(input: AutoScrollInput) -> f32 {
    if input.pointer_x < input.left - AUTO_SCROLL_HORIZONTAL_TOLERANCE
        || input.pointer_x > input.right + AUTO_SCROLL_HORIZONTAL_TOLERANCE
    {
        return 0.;
    }
    let max_scroll_top = (input.scroll_height - input.client_height).max(0.);
    let (direction, edge_distance) = if input.pointer_y < input.top + AUTO_SCROLL_EDGE {
        (-1., (input.pointer_y - input.top).max(0.))
    } else if input.pointer_y > input.bottom - AUTO_SCROLL_EDGE {
        (1., (input.bottom - input.pointer_y).max(0.))
    } else {
        return 0.;
    };
    if (direction < 0. && input.scroll_top <= 0.) || (direction > 0. && input.scroll_top >= max_scroll_top) {
        return 0.;
    }
    let intensity = ((AUTO_SCROLL_EDGE - edge_distance) / AUTO_SCROLL_EDGE).clamp(0., 1.);
    let speed = (AUTO_SCROLL_MIN_SPEED + (AUTO_SCROLL_MAX_SPEED - AUTO_SCROLL_MIN_SPEED) * intensity).round();
    direction * speed
}

/// The row under a pointer in a list of fixed-height rows: its index and how far below the row's
/// top the pointer is.
pub fn locate_row(
    pointer_y: f32,
    list_top: f32,
    scroll_top: f32,
    row_height: f32,
    row_count: usize,
) -> Option<(usize, f32)> {
    let offset = pointer_y - list_top + scroll_top;
    if offset < 0. || row_height <= 0. {
        return None;
    }
    let index = (offset / row_height).floor() as usize;
    (index < row_count).then(|| (index, offset - index as f32 * row_height))
}

/// Which drag it is: a connection or group row (`reorderSidebarEntries`), or the pin handle of a
/// pinned row (`PINNED_TREE_NODE_DRAG_TYPE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragKind {
    Row,
    Pinned,
}

#[derive(Clone, Debug)]
struct PendingDrag {
    /// The row id for a [`DragKind::Row`] drag, the pin key for a [`DragKind::Pinned`] one.
    id: String,
    kind: DragKind,
    start: Point<Pixels>,
}

#[derive(Clone, Debug)]
struct ActiveDrag {
    id: String,
    kind: DragKind,
    /// The ghost's text (`.truncate` text of the grabbed row).
    label: String,
    pointer: Point<Pixels>,
    /// The row id (or pin key) and zone under the pointer.
    target: Option<(String, DropPosition)>,
}

/// `useDragSort`'s `state`.
#[derive(Default)]
pub(super) struct DragState {
    pending: Option<PendingDrag>,
    active: Option<ActiveDrag>,
    /// An auto-scroll loop is running.
    scrolling: bool,
}

/// How a row looks during a drag (`dragVisual`, TI:1177-1188).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragVisual {
    pub dragging: bool,
    pub before: bool,
    pub after: bool,
    pub inside: bool,
}

impl SidebarTree {
    /// A drag is in progress (`dragState.active`).
    pub fn is_dragging(&self) -> bool {
        self.drag.active.is_some()
    }

    /// The row (or pin key) and zone the drag would drop on.
    pub fn drop_target(&self) -> Option<(String, DropPosition)> {
        self.drag.active.as_ref().and_then(|drag| drag.target.clone())
    }

    /// `props.reorderDisabled`: the root list is filtered (partial). Task 7's search sets it.
    pub fn reorder_disabled(&self) -> bool {
        self.reorder_disabled
    }

    pub fn set_reorder_disabled(&mut self, disabled: bool) {
        self.reorder_disabled = disabled;
    }

    /// `props.moveToGroupOnly`: the connection list is name-sorted, so only moving into another
    /// group is a coherent drop.
    pub fn move_to_group_only(&self, cx: &gpui_kit::App) -> bool {
        ViewSettings::read(cx).connection_sort_mode != crate::sidebar::layout::ConnectionSortMode::Manual
    }

    /// `canReorderTreeNode`.
    pub fn can_reorder_node(&self, node: &TreeNode) -> bool {
        !self.reorder_disabled && matches!(node.node_type, NodeType::Connection | NodeType::ConnectionGroup)
    }

    /// `canDragPinnedOrder`: a pinned row that is not the default database (a default schema keeps its handle, TI:1146).
    pub fn can_drag_pinned_order(&self, node: &TreeNode) -> bool {
        self.is_pinned(node)
            && !self.is_default_database(node, node.connection_id.as_deref().and_then(|id| self.config(id)))
            && !self.reorder_disabled
    }

    /// `onRowMouseDown`: a press on a connection or group row arms a row drag.
    pub(super) fn row_mouse_down(&mut self, id: &str, position: Point<Pixels>) {
        let Some(node) = self.model.node(id) else { return };
        if !self.can_reorder_node(node) {
            return;
        }
        self.drag.pending = Some(PendingDrag { id: id.to_string(), kind: DragKind::Row, start: position });
    }

    /// `startPinnedOrderDrag`: a press on the pin handle arms a pinned-order drag.
    pub(super) fn pinned_mouse_down(&mut self, id: &str, position: Point<Pixels>) {
        let Some(node) = self.model.node(id) else { return };
        if !self.can_drag_pinned_order(node) {
            return;
        }
        let key = pin_key(node);
        self.drag.pending = Some(PendingDrag { id: key, kind: DragKind::Pinned, start: position });
    }

    /// `onMouseMove`: arms past the threshold, then follows the pointer.
    pub fn drag_moved(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(pending) = self.drag.pending.clone() {
            if self.drag.active.is_none() {
                // The threshold is design px (R1).
                let s = rem_scale(cx);
                let dx = f32::from(position.x - pending.start.x) / s;
                let dy = f32::from(position.y - pending.start.y) / s;

                if !exceeds_threshold(dx, dy) {
                    return;
                }
                let label = self.drag_label(&pending);
                self.drag.active =
                    Some(ActiveDrag { id: pending.id, kind: pending.kind, label, pointer: position, target: None });
                self.drag.pending = None;
            }
        }
        let Some(active) = self.drag.active.as_mut() else { return };
        active.pointer = position;
        self.update_drop_target(cx);
        self.schedule_auto_scroll(cx);
        cx.notify();
    }

    /// `onMouseUp`: drops on the target, if any, and resets.
    pub fn drag_released(&mut self, cx: &mut Context<Self>) {
        self.drag.pending = None;
        let Some(active) = self.drag.active.take() else { return };
        cx.notify();
        let Some((target, position)) = active.target else { return };
        match active.kind {
            DragKind::Row => self.drop(&active.id, &target, position, cx),
            DragKind::Pinned => self.reorder_pinned_nodes(&active.id, &target, position, cx),
        }
    }

    /// Ends a drag without dropping (`reset()` with no target).
    pub fn drag_cancelled(&mut self, cx: &mut Context<Self>) {
        self.drag.pending = None;
        if self.drag.active.take().is_some() {
            cx.notify();
        }
    }

    fn drag_label(&self, pending: &PendingDrag) -> String {
        let node = match pending.kind {
            DragKind::Row => self.model.node(&pending.id),
            DragKind::Pinned => self.find_by_pin_key(&pending.id),
        };
        node.map(|node| node.label.clone()).unwrap_or_default()
    }

    /// The loaded row whose pin key is `key`.
    fn find_by_pin_key(&self, key: &str) -> Option<&TreeNode> {
        fn walk<'a>(nodes: &'a [TreeNode], key: &str) -> Option<&'a TreeNode> {
            for node in nodes {
                if pin_key(node) == key {
                    return Some(node);
                }
                if let Some(found) = walk(node.children.as_deref().unwrap_or_default(), key) {
                    return Some(found);
                }
            }
            None
        }
        walk(self.model.roots(), key)
    }

    /// The pin keys a pinned row may be dropped next to (`collectPinnedTreeNodeReorderTargets`):
    /// its pinned siblings that are not fixed-priority rows.
    fn pinned_reorder_targets(&self, dragged_key: &str) -> Vec<String> {
        let Some(dragged) = self.find_by_pin_key(dragged_key) else { return Vec::new() };
        if !self.is_pinned(dragged) || self.is_fixed_priority(dragged) {
            return Vec::new();
        }
        let siblings: &[TreeNode] = match self.model.parent_id(&dragged.id).and_then(|parent| self.model.node(parent)) {
            Some(parent) => parent.children.as_deref().unwrap_or_default(),
            None => self.model.roots(),
        };
        siblings
            .iter()
            .filter(|sibling| self.is_pinned(sibling) && !self.is_fixed_priority(sibling))
            .map(pin_key)
            .filter(|key| key != dragged_key)
            .collect()
    }

    /// `updateTarget` for the row under the pointer.
    fn update_drop_target(&mut self, cx: &Context<Self>) {
        let Some(active) = self.drag.active.as_ref() else { return };
        let (kind, dragged, pointer) = (active.kind, active.id.clone(), active.pointer);
        let settings = ViewSettings::read(cx);
        let row_h = super::row::row_height(settings.font_size);
        let bounds = self.list_bounds.get();
        // Rows are `row_h` design px; window coordinates are divided by the UI scale (R1).
        let s = rem_scale(cx);
        let scroll_top = self.scroll_top();
        let located = locate_row(
            f32::from(pointer.y) / s,
            f32::from(bounds.origin.y) / s,
            scroll_top / s,
            row_h,
            self.rows.len(),
        );
        let inside_x = pointer.x >= bounds.origin.x && pointer.x <= bounds.origin.x + bounds.size.width;
        let target = located.filter(|_| inside_x).and_then(|(index, y)| {
            let node = self.model.node(&self.rows[index].id)?;
            match kind {
                DragKind::Row => {
                    if !matches!(node.node_type, NodeType::Connection | NodeType::ConnectionGroup) || node.id == dragged
                    {
                        return None;
                    }
                    let position = drop_position(y, row_h, node.node_type == NodeType::ConnectionGroup);
                    // A name-sorted list hides the manual order: only moving into a group is coherent.
                    if self.move_to_group_only(cx) && position != DropPosition::Inside {
                        return None;
                    }
                    Some((node.id.clone(), position))
                }
                DragKind::Pinned => {
                    let key = pin_key(node);
                    if !self.pinned_reorder_targets(&dragged).contains(&key) {
                        return None;
                    }
                    Some((key, drop_position(y, row_h, false)))
                }
            }
        });
        if let Some(active) = self.drag.active.as_mut() {
            active.target = target;
        }
    }

    /// The list's scroll offset from the top.
    pub(super) fn scroll_top(&self) -> f32 {
        -f32::from(self.scroll.0.borrow().base_handle.offset().y)
    }

    /// The scroll step the pointer's position asks for now.
    fn current_auto_scroll(&self, cx: &gpui_kit::App) -> f32 {
        let Some(active) = self.drag.active.as_ref() else { return 0. };
        let row_h = super::row::row_height(ViewSettings::read(cx).font_size);
        let bounds = self.list_bounds.get();
        // In design px (R1): window coordinates over the UI scale; the step comes back in design px.
        let s = rem_scale(cx);
        auto_scroll_delta(AutoScrollInput {
            pointer_x: f32::from(active.pointer.x) / s,
            pointer_y: f32::from(active.pointer.y) / s,
            left: f32::from(bounds.origin.x) / s,
            right: f32::from(bounds.origin.x + bounds.size.width) / s,
            top: f32::from(bounds.origin.y) / s,
            bottom: f32::from(bounds.origin.y + bounds.size.height) / s,
            scroll_top: self.scroll_top() / s,
            client_height: f32::from(bounds.size.height) / s,
            scroll_height: self.rows.len() as f32 * row_h,
        })
    }

    /// `scheduleAutoScroll`: one loop per drag, a step each frame while the pointer stays in a band.
    fn schedule_auto_scroll(&mut self, cx: &mut Context<Self>) {
        if self.drag.scrolling || self.drag.active.is_none() || self.current_auto_scroll(cx) == 0. {
            return;
        }
        self.drag.scrolling = true;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(FRAME).await;
            match this.update(cx, |this, cx| this.auto_scroll_step(cx)) {
                Ok(true) => {}
                _ => break,
            }
        })
        .detach();
    }

    /// `autoScrollStep`: scrolls by the delta and refreshes the target under the (still) pointer.
    /// False when the loop should end.
    fn auto_scroll_step(&mut self, cx: &mut Context<Self>) -> bool {
        let delta = if self.drag.active.is_some() { self.current_auto_scroll(cx) } else { 0. };
        if delta == 0. {
            self.drag.scrolling = false;
            return false;
        }
        let row_h = super::row::row_height(ViewSettings::read(cx).font_size);
        let bounds = self.list_bounds.get();
        // `delta` and the rows are design px; the scroll offset is window px (R1).
        let s = rem_scale(cx);
        let max = (self.rows.len() as f32 * row_h - f32::from(bounds.size.height) / s).max(0.);
        let next = (self.scroll_top() / s + delta).clamp(0., max);
        {
            let state = self.scroll.0.borrow();
            let offset = state.base_handle.offset();
            state.base_handle.set_offset(point(offset.x, px(-next * s)));
        }

        self.update_drop_target(cx);
        cx.notify();
        true
    }

    /// How the row `node` looks now (`dragVisual`).
    pub(super) fn drag_visual(&self, node: &TreeNode) -> DragVisual {
        let Some(active) = self.drag.active.as_ref() else { return DragVisual::default() };
        let key = match active.kind {
            DragKind::Row => node.id.clone(),
            DragKind::Pinned => pin_key(node),
        };
        let on_target = active.target.as_ref().filter(|(target, _)| *target == key);
        DragVisual {
            dragging: active.id == key,
            before: on_target.is_some_and(|(_, position)| *position == DropPosition::Before),
            after: on_target.is_some_and(|(_, position)| *position == DropPosition::After),
            // `showInside` is never true for a pinned-order drag.
            inside: active.kind == DragKind::Row
                && on_target.is_some_and(|(_, position)| *position == DropPosition::Inside),
        }
    }

    /// `createGhost`: a 24 px chip with the dragged label that follows the pointer
    /// (`left x + 8`, `top y - 12`).
    pub(super) fn render_drag_ghost(&self, theme: &DbxTheme, cx: &gpui_kit::App) -> Option<Div> {
        let active = self.drag.active.as_ref()?;
        let bounds = self.list_bounds.get();
        Some(
            div()
                .debug_selector(|| "sidebar-drag-ghost".into())
                .absolute()
                .left(active.pointer.x - bounds.origin.x + ds_px_cx(8., cx))
                .top(active.pointer.y - bounds.origin.y - ds_px_cx(12., cx))
                .max_w(ds(200.))
                .h(ds(24.))
                .px(ds(8.))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(ds(12.))
                .line_height(ds(24.))
                .rounded(ds(4.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .text_color(theme.foreground)
                .opacity(0.9)
                .shadow(vec![BoxShadow {
                    color: gpui_kit::rgba(0x0000001f).into(),
                    offset: point(px(0.), ds_px_cx(2., cx)),
                    blur_radius: ds_px_cx(8., cx),
                    spread_radius: px(0.),
                    inset: false,
                }])
                .child(active.label.clone()),
        )
    }

    /// Which drag is in progress.
    pub fn drag_kind(&self) -> Option<DragKind> {
        self.drag.active.as_ref().map(|drag| drag.kind)
    }

    /// Whether a drag is armed but not started (test seam).
    pub fn drag_pending(&self) -> bool {
        self.drag.pending.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_is_five_pixels_on_either_axis() {
        assert!(!exceeds_threshold(4.9, -4.9));
        assert!(exceeds_threshold(5., 0.));
        assert!(exceeds_threshold(0., -5.));
    }

    #[test]
    fn zones_on_group_and_connection_rows() {
        // A 28 px row: the middle third is 9.33..18.67.
        assert_eq!(drop_position(2.8, 28., true), DropPosition::Before);
        assert_eq!(drop_position(14., 28., true), DropPosition::Inside);
        assert_eq!(drop_position(25.2, 28., true), DropPosition::After);
        assert_eq!(drop_position(11.2, 28., false), DropPosition::Before);
        assert_eq!(drop_position(16.8, 28., false), DropPosition::After);
    }

    fn input(pointer_y: f32, scroll_top: f32) -> AutoScrollInput {
        AutoScrollInput {
            pointer_x: 100.,
            pointer_y,
            left: 0.,
            right: 260.,
            top: 100.,
            bottom: 500.,
            scroll_top,
            client_height: 400.,
            scroll_height: 1000.,
        }
    }

    #[test]
    fn auto_scroll_band_speeds_and_ends() {
        // Outside both 40 px bands.
        assert_eq!(auto_scroll_delta(input(300., 100.)), 0.);
        // At the very edge: the maximum, towards the edge.
        assert_eq!(auto_scroll_delta(input(100., 100.)), -20.);
        assert_eq!(auto_scroll_delta(input(500., 100.)), 20.);
        // At the inner border of the band: the minimum.
        assert_eq!(auto_scroll_delta(input(139.9, 100.)), -4.);
        // Halfway in: 4 + 16 * 0.5.
        assert_eq!(auto_scroll_delta(input(120., 100.)), -12.);
        // Already at the top or the bottom.
        assert_eq!(auto_scroll_delta(input(100., 0.)), 0.);
        assert_eq!(auto_scroll_delta(input(500., 600.)), 0.);
        // Too far to the side of the list.
        let mut far = input(100., 100.);
        far.pointer_x = 300.;
        assert_eq!(auto_scroll_delta(far), 0.);
    }

    #[test]
    fn rows_are_located_by_offset_and_scroll() {
        assert_eq!(locate_row(110., 100., 0., 28., 10), Some((0, 10.)));
        assert_eq!(locate_row(110., 100., 56., 28., 10), Some((2, 10.)));
        assert_eq!(locate_row(90., 100., 0., 28., 10), None);
        assert_eq!(locate_row(100. + 280., 100., 0., 28., 10), None);
    }
}
