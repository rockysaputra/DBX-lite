//! The copy controls of the collection rows (P5.3 Task 6): the plain `redis.copyMember` button of a list, set and
//! zset row, and the hash row's split button whose chevron opens the three-entry menu (`RVV:3125-3147`).
//!
//! Every copy goes through `member_copy_text` (`clipboard_safe_text` of the blob's raw text, `RVP:379`) and
//! [`CollectionPane::copy_text`], which toasts `redis.copied` for 2000 ms; a clipboard that reports a failure
//! toasts `grid.copyFailed {message}` for 5000 ms through [`CollectionPane::copy_failed`] (gpui's clipboard write
//! cannot fail, so the path stays a seam). The hash dropdown is anchored under its chevron with its right edge on
//! the chevron's (`DropdownMenuContent align="end"`).

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::h_flex;
use gpui_kit::{canvas, point, prelude::*, AnyElement, Bounds, ClickEvent, Context, MouseButton, Pixels, SharedString};

use super::frame::{row_action_button, CollectionPane, RowCtx, ROW_GROUP};
use super::state::Item;
use crate::connection_dialog::widgets::{icon_button, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::redis::value::model::{hash_row_copy_text, HashCopyTarget, Member};
use crate::workspace::metrics::ds;
use crate::workspace::with_tooltip;

/// The `redis.copyMember` button of a list, set or zset row: the main copy of the member, never the dialog.
pub fn member_copy_button(ctx: &RowCtx<'_>, cx: &mut Context<CollectionPane>) -> AnyElement {
    let ix = ctx.ix;
    let copy = row_action_button(
        SharedString::from(format!("redis-row-copy-{}", ctx.position)),
        IconName::Copy,
        false,
        false,
        ctx.theme,
    )
    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
        cx.stop_propagation();
        this.copy_member(ix, cx);
    }));
    with_tooltip(copy, true, t(cx, "redis.copyMember")).into_any_element()
}

/// The text of a hash row for `target` (`redisHashRowCopyText`); `None` when the row is gone.
pub fn hash_copy_text(pane: &CollectionPane, ix: usize, target: HashCopyTarget) -> Option<String> {
    let Some(Item::Hash(item)) = pane.state().items().get(ix) else { return None };
    Some(hash_row_copy_text(Member::Blob(&item.field), Member::Blob(&item.value), target))
}

/// `copyHashRow` (`RVV:1869-1871`).
pub fn copy_hash_row(pane: &mut CollectionPane, ix: usize, target: HashCopyTarget, cx: &mut Context<CollectionPane>) {
    let Some(text) = hash_copy_text(pane, ix, target) else { return };
    pane.copy_text(text, cx);
}

/// The menu entries of a hash row: `redis.copyField`, `grid.copyValue`, `redis.copyFieldValue`.
pub fn hash_copy_entries(pane: &CollectionPane, ix: usize, cx: &gpui_kit::App) -> Vec<(SharedString, String)> {
    [
        (t(cx, "redis.copyField"), HashCopyTarget::Field),
        (t(cx, "grid.copyValue"), HashCopyTarget::Value),
        (t(cx, "redis.copyFieldValue"), HashCopyTarget::FieldValue),
    ]
    .into_iter()
    .filter_map(|(label, target)| hash_copy_text(pane, ix, target).map(|text| (label, text)))
    .collect()
}

/// The split copy button of a hash row (`RVV:3135-3147`): the main button copies the value at once; the chevron
/// opens the menu under itself.
pub fn hash_copy_button(ctx: &RowCtx<'_>, cx: &mut Context<CollectionPane>) -> AnyElement {
    let (ix, theme) = (ctx.ix, ctx.theme);
    let main = icon_button(
        SharedString::from(format!("redis-row-copy-{}", ctx.position)),
        IconName::Copy,
        18.,
        12.,
        ButtonVariant::Ghost,
        false,
        theme,
    )
    .h(ds(20.))
    .w(ds(18.))
    .rounded_none()
    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
        cx.stop_propagation();
        copy_hash_row(this, ix, HashCopyTarget::Value, cx);
    }));
    let main = with_tooltip(main, true, t(cx, "grid.copyValue"));
    // Where this row's chevron was laid out, for the menu to anchor to.
    let anchor: Rc<Cell<Bounds<Pixels>>> = Rc::default();
    let probe = {
        let anchor = anchor.clone();
        canvas(move |bounds, _, _| anchor.set(bounds), |_, _, _, _| {}).absolute().size_full()
    };
    let chevron = icon_button(
        SharedString::from(format!("redis-row-copy-menu-{}", ctx.position)),
        IconName::ChevronDown,
        16.,
        10.,
        ButtonVariant::Ghost,
        false,
        theme,
    )
    .h(ds(20.))
    .w(ds(16.))
    .rounded_none()
    .relative()
    .border_l_1()
    .border_color(theme.border)
    .child(probe)
    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
        cx.stop_propagation();
        let entries = hash_copy_entries(this, ix, cx);
        let bounds = anchor.get();
        this.open_copy_menu(ix, point(bounds.right(), bounds.bottom()), entries, window, cx);
    }));
    let chevron = with_tooltip(chevron, true, t(cx, "redis.copyOptions"));
    // `has-[[data-state=open]]:opacity-100`: while this row's menu is open the button stays, whatever the pointer does.
    let shown = ctx.menu_open;
    h_flex()
        .flex_none()
        .h(ds(20.))
        .overflow_hidden()
        .rounded(ds(4.))
        .opacity(if shown { 1. } else { 0. })
        .group_hover(ROW_GROUP, |style| style.opacity(1.))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(main)
        .child(chevron)
        .into_any_element()
}
