//! The list view: a `uniform_list` over a host [`RowSource`], with the row chrome of
//! `RKB:3352-3425`. Only the rows gpui asks for are read and built.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::{
    div, point, prelude::*, px, uniform_list, AnyElement, App, ClickEvent, Context, EventEmitter, Modifiers,
    MouseButton, MouseDownEvent, Pixels, Point, Render, ScrollStrategy, SharedString, UniformListScrollHandle, Window,
};

use super::chrome::{chevron, row_fill, row_shell, tri_checkbox, RowFill};
use super::model::{
    anchor_row, clamp_scroll, content_height, indent_px, CheckState, RowId, RowKind, RowMeta, RowSource, ScrollInfo,
    ROW_HEIGHT,
};
use crate::theme::DbxTheme;
use crate::workspace::metrics::{ds, rem_scale};

/// The `group` name of row `ix`'s shell: hosts reveal hover-only children with
/// `group_hover(row_group(ix), ..)` (`group-hover:opacity-100`, `RKB:3407`, `:3414`). The row owns the
/// only `.hover()`, so a host never adds a second one.
pub fn row_group(ix: usize) -> SharedString {
    SharedString::from(format!("virtual-list-row-{ix}"))
}

/// What a host's row builder gets.
pub struct RowCtx<'a> {
    pub ix: usize,
    pub meta: &'a RowMeta,
    pub selected: bool,
    pub check: CheckState,
    pub disabled: bool,
    /// The row shell's `group` name (equal to [`row_group`]`(ix)`), for `group_hover` on the host's
    /// own children.
    pub group: SharedString,
}

/// Built by the host per visible row. `body` sits inside the indent box (`RKB:3362`
/// `min-w-0 flex flex-1 items-center gap-1 overflow-hidden`); `trailing` is right-aligned
/// (`RKB:3397` `flex shrink-0 gap-1`). A leaf's `body` starts with its own 16 px icon: the widget lays the
/// hover checkbox over that slot (`RKB:3382-3395`); a group's checkbox and chevron are drawn by
/// the widget before `body`.
pub struct RowContent {
    pub body: AnyElement,
    pub trailing: Option<AnyElement>,
}

pub type RowBuilder = Rc<dyn Fn(&RowCtx, &mut Window, &mut App) -> RowContent>;
/// Leaf: the host's `CheckSet`; group: the host's tri-state.
pub type CheckResolver = Rc<dyn Fn(&RowMeta) -> CheckState>;

#[derive(Clone, Debug)]
pub enum VirtualListEvent {
    /// `RKB` `onRowClick`.
    RowClicked {
        ix: usize,
        id: RowId,
        modifiers: Modifiers,
    },
    /// For hosts that expand a group themselves. The widget never emits it: Vue's chevron has no handler
    /// (`RKB:3374`), so a click on it is a `RowClicked` (`RKB:1526-1540`: plain toggles the group,
    /// Shift/Ctrl/Cmd toggles the check).
    ExpandToggled {
        ix: usize,
        id: RowId,
    },
    /// The host decides range or single (shift).
    CheckToggled {
        ix: usize,
        id: RowId,
        modifiers: Modifiers,
    },
    ContextMenu {
        ix: usize,
        id: RowId,
        position: Point<Pixels>,
    },
    Scrolled(ScrollInfo),
}

impl EventEmitter<VirtualListEvent> for VirtualList {}

/// A scroll smaller than half a row is not reported.
const SCROLL_EPSILON: f32 = ROW_HEIGHT / 2.0;
/// `RKB:3382` the leaf's `h-4 w-4` checkbox slot.
const SLOT: f32 = 16.0;

pub struct VirtualList {
    source: Rc<dyn RowSource>,
    builder: RowBuilder,
    resolver: CheckResolver,
    scroll: UniformListScrollHandle,
    selected: Option<RowId>,
    disabled: bool,
    last_info: Option<ScrollInfo>,
    /// The UI scale of the last render: the handle's offsets are screen px, the widget works in design px.
    rem: Cell<f32>,
}

impl VirtualList {
    pub fn new(
        source: Rc<dyn RowSource>,
        builder: RowBuilder,
        resolver: CheckResolver,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            source,
            builder,
            resolver,
            scroll: UniformListScrollHandle::new(),
            selected: None,
            disabled: false,
            last_info: None,
            rem: Cell::new(rem_scale(cx)),
        }
    }

    /// The host swapped its data. With `keep_anchor`, the row that was first in view stays first (by
    /// id, via `index_of`); else the scroll clamps.
    pub fn set_source(&mut self, source: Rc<dyn RowSource>, keep_anchor: bool, cx: &mut Context<Self>) {
        let anchor_id = if keep_anchor { self.source.row(self.anchor_index()).map(|row| row.id) } else { None };
        self.source = source;
        match anchor_id.and_then(|id| self.source.index_of(&id)) {
            Some(ix) => self.scroll.scroll_to_item_strict(ix, ScrollStrategy::Top),
            None => self.clamp_to_source(),
        }
        cx.notify();
    }

    pub fn set_selected(&mut self, id: Option<RowId>, cx: &mut Context<Self>) {
        if self.selected != id {
            self.selected = id;
            cx.notify();
        }
    }

    pub fn set_disabled(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if self.disabled != disabled {
            self.disabled = disabled;
            cx.notify();
        }
    }

    /// Re-runs the builders (a check or a ttl changed); the scroll does not change.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    /// The row becomes the first visible (`positionRow`, align start).
    pub fn scroll_to_index(&mut self, ix: usize, cx: &mut Context<Self>) {
        let len = self.source.len();
        if len > 0 {
            self.scroll.scroll_to_item_strict(ix.min(len - 1), ScrollStrategy::Top);
        }
        cx.notify();
    }

    pub fn anchor_index(&self) -> usize {
        anchor_row(self.live_info().top, 0.0)
    }

    pub fn scroll_info(&self) -> ScrollInfo {
        self.live_info()
    }

    /// The handle's offset and last measured viewport, in design px.
    fn live_info(&self) -> ScrollInfo {
        let rem = self.rem.get();
        let state = self.scroll.0.borrow();
        ScrollInfo {
            top: (-f32::from(state.base_handle.offset().y)).max(0.0) / rem,
            viewport_h: state.last_item_size.map_or(0.0, |size| f32::from(size.item.height)) / rem,
            content_h: content_height(self.source.len()),
        }
    }

    fn clamp_to_source(&self) {
        let info = self.live_info();
        let clamped = clamp_scroll(info.top, info.viewport_h, self.source.len());
        if (clamped - info.top).abs() > f32::EPSILON {
            let handle = self.scroll.0.borrow().base_handle.clone();
            let offset = handle.offset();
            handle.set_offset(point(offset.x, px(-clamped * self.rem.get())));
        }
    }

    /// Emits `Scrolled` when the top or the viewport moved by at least half a row.
    fn check_scroll(&mut self, cx: &mut Context<Self>) {
        let info = self.live_info();
        let moved = self.last_info.is_none_or(|last| {
            (last.top - info.top).abs() >= SCROLL_EPSILON
                || (last.viewport_h - info.viewport_h).abs() >= SCROLL_EPSILON
                || last.content_h != info.content_h
        });
        if moved {
            self.last_info = Some(info);
            cx.emit(VirtualListEvent::Scrolled(info));
        }
    }

    fn render_rows(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = DbxTheme::get(cx);
        let source = self.source.clone();
        let builder = self.builder.clone();
        let mut rows = Vec::with_capacity(range.len());
        for ix in range {
            // The rows are zipped to the range by position: a hole keeps its slot as a blank row.
            let Some(meta) = source.row(ix) else {
                let blank = RowFill { background: None, hover: None, foreground: None };
                rows.push(row_shell(("virtual-list-row", ix), row_group(ix), blank, &theme).into_any_element());
                continue;
            };
            let check = (self.resolver)(&meta);
            let selected = self.selected.as_ref() == Some(&meta.id);
            let ctx = RowCtx { ix, meta: &meta, selected, check, disabled: self.disabled, group: row_group(ix) };
            let content = builder(&ctx, window, cx);
            rows.push(self.row_element(ix, &meta, selected, check, content, &theme, cx));
        }
        rows
    }

    #[allow(clippy::too_many_arguments)]
    fn row_element(
        &self,
        ix: usize,
        meta: &RowMeta,
        selected: bool,
        check: CheckState,
        content: RowContent,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group = row_group(ix);
        let indent = indent_px(meta.depth);
        let disabled = self.disabled;
        let id = meta.id.clone();

        let check_id = id.clone();
        // `@click.stop`: the inner element ends both the press and the click.
        let check_box = div()
            .id(("virtual-list-check", ix))
            .debug_selector(move || format!("virtual-list-check-{ix}"))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            // The group's `<input>` is `h-3.5 w-3.5` itself (`RKB:3366`); the leaf's sits in the 16 px slot.
            .size(ds(if matches!(meta.kind, RowKind::Group { .. }) { 14. } else { SLOT }))
            .when(!disabled, |this| this.cursor_pointer())
            .when(disabled, |this| this.cursor_not_allowed())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if !disabled {
                    cx.emit(VirtualListEvent::CheckToggled { ix, id: check_id.clone(), modifiers: event.modifiers() });
                }
            }))
            .child(tri_checkbox(check, disabled, theme));

        let mut body = div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(ds(4.))
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .pl(ds(indent));
        match meta.kind {
            RowKind::Group { expanded } => {
                // No handler of its own (`RKB:3374`): the click reaches the row.
                let expand = div()
                    .id(("virtual-list-chevron", ix))
                    .debug_selector(move || format!("virtual-list-chevron-{ix}"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .size(ds(12.))
                    .child(chevron(expanded, theme));
                body = body.child(check_box).child(expand).child(content.body);
            }
            RowKind::Leaf => {
                // `RKB:3382-3395`: the checkbox shows on hover or while checked, over the key icon.
                let shown = check != CheckState::None;
                let slot = div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(ds(indent))
                    .flex()
                    .items_center()
                    .opacity(if shown { 1.0 } else { 0.0 })
                    .group_hover(group.clone(), |style| style.opacity(1.0))
                    .child(check_box);
                body = body.child(content.body).child(slot);
            }
        }

        let fill = row_fill(selected, check, theme);
        let click_id = id.clone();
        let menu_id = id;
        row_shell(("virtual-list-row", ix), group, fill, theme)
            .debug_selector(move || format!("virtual-list-row-{ix}"))
            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                if event.standard_click() {
                    cx.emit(VirtualListEvent::RowClicked { ix, id: click_id.clone(), modifiers: event.modifiers() });
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(VirtualListEvent::ContextMenu { ix, id: menu_id.clone(), position: event.position });
                }),
            )
            .child(body)
            .children(
                content
                    .trailing
                    .map(|trailing| div().flex().flex_shrink_0().items_center().gap(ds(4.)).child(trailing)),
            )
            .into_any_element()
    }
}

impl Render for VirtualList {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.rem.set(rem_scale(cx));
        // The viewport is only known after layout: report from a deferred read.
        cx.defer_in(window, |this, _, cx| this.check_scroll(cx));
        let len = self.source.len();
        div().id("virtual-list").debug_selector(|| "virtual-list".into()).relative().size_full().min_h_0().when(
            len > 0,
            |this| {
                this.child(
                    uniform_list(
                        "virtual-list-rows",
                        len,
                        cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)),
                    )
                    .track_scroll(&self.scroll)
                    .size_full(),
                )
            },
        )
    }
}
