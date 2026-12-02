//! The row kind dispatch and the cell helpers the per-kind rows share (P5.3 Tasks 4 to 6): the View and Delete row
//! actions, the action column, and the plain and header cells of `RVV:2971-3241`.

use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::{div, prelude::*, AnyElement, ClickEvent, Context, Div, FontWeight, SharedString};

use super::frame::{row_action_button, CollectionPane, CollectionRowKind, RowCtx};
use super::state::CollectionKind;
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;
use crate::workspace::with_tooltip;

/// The rows of `kind`.
pub fn row_kind_for(kind: CollectionKind) -> Rc<dyn CollectionRowKind> {
    match kind {
        CollectionKind::List => Rc::new(super::list::ListRows::new()),
        CollectionKind::Set => Rc::new(super::set::SetRows::new()),
        CollectionKind::Hash => Rc::new(super::hash::HashRows::new()),
        CollectionKind::Zset => Rc::new(super::zset::ZsetRows::new()),
    }
}

/// The View row action (`redis.viewMember`), shared by the per-kind rows. The click opens the member.
pub(super) fn view_button(ctx: &RowCtx<'_>, cx: &mut Context<CollectionPane>) -> AnyElement {
    let ix = ctx.ix;
    let view = row_action_button(
        SharedString::from(format!("redis-row-view-{}", ctx.position)),
        IconName::Eye,
        false,
        false,
        ctx.theme,
    )
    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
        cx.stop_propagation();
        this.view_item(ix, window, cx);
    }));
    with_tooltip(view, true, t(cx, "redis.viewMember")).into_any_element()
}

/// The destructive Delete row action; `disabled` for a binary hash field or set member.
pub(super) fn delete_button(
    ctx: &RowCtx<'_>,
    disabled: bool,
    on_click: impl Fn(&mut CollectionPane, &mut gpui_kit::Window, &mut Context<CollectionPane>) + 'static,
    cx: &mut Context<CollectionPane>,
) -> AnyElement {
    let delete = row_action_button(
        SharedString::from(format!("redis-row-delete-{}", ctx.position)),
        IconName::Trash2,
        true,
        disabled,
        ctx.theme,
    );
    if disabled {
        return delete.into_any_element();
    }
    delete
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            on_click(this, window, cx);
        }))
        .into_any_element()
}

/// The action column of a row.
pub(super) fn actions_cell(width: f32) -> Div {
    h_flex().flex_none().w(ds(width)).h_full().items_center().justify_center().gap(ds(4.))
}

/// `px-3 py-1.5 truncate`, optionally a fixed width and a right border.
pub(super) fn cell(width: Option<f32>, border_right: bool, theme: &DbxTheme) -> Div {
    let cell = div().h_full().px(ds(12.)).flex().items_center().overflow_hidden().whitespace_nowrap().text_ellipsis();
    let cell = match width {
        Some(width) => cell.w(ds(width)).flex_none(),
        None => cell.flex_1().min_w_0(),
    };
    if border_right {
        cell.border_r_1().border_color(theme.border)
    } else {
        cell
    }
}

pub(super) fn header_cell(label: &'static str, width: Option<f32>, border_right: bool, theme: &DbxTheme) -> Div {
    cell(width, border_right, theme)
        .py(ds(4.))
        .text_size(ds(12.))
        .line_height(ds(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.muted_foreground)
        .child(label)
}
