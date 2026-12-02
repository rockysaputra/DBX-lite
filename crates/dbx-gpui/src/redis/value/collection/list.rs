//! The list rows of the collection frame (P5.3 Task 5): the `#`, Value and actions columns, the add bar ("value"
//! input, Push), view, copy and delete actions, and the member save (`RVV:2971-3018`, `:2100`, `:2471-2481`).
//!
//! Vue: `listPush` blank (trim) toasts `redis.valueRequired` for 3000 ms and writes nothing, otherwise
//! `list_push` then a foreground reload; the Delete button has no `:disabled`, so a binary item can be removed by
//! index; delete asks the danger confirm (`dangerDialog.redisListItemDetails {key, index}`) and calls
//! `list_remove(index)`; a member edit is `list_set(index, value)`.

use std::cell::RefCell;
use std::rc::Rc;

use futures::future::LocalBoxFuture;
use gpui_kit::component::h_flex;
use gpui_kit::{prelude::*, AnyElement, Context, Entity, WeakEntity, Window};

use super::add_row::{run_add, AddRowBar, AddRowEvent, AddRowInput, AddRowSpec};
use super::copy_menu::member_copy_button;
use super::default_rows::{actions_cell, cell, delete_button, header_cell, view_button};
use super::frame::{CollectionPane, CollectionRowKind, MemberSaver, RowCtx, SaveDone};
use super::member_model::{MemberContext, MemberEdit};
use super::state::Item;
use crate::i18n::t;
use crate::query::rules::js_trim;
use crate::redis::value::backend::{KeyRef, RedisValueBackend};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// `grid-cols-[60px_1fr_84px]`.
const INDEX_WIDTH: f32 = 60.;
const ACTIONS_WIDTH: f32 = 84.;
const TOAST_MS: u64 = 3_000;

pub struct ListRows {
    bar: RefCell<Option<Entity<AddRowBar>>>,
}

impl ListRows {
    pub fn new() -> Self {
        ListRows { bar: RefCell::new(None) }
    }

    /// The add bar (a test seam).
    pub fn add_bar(&self) -> Option<Entity<AddRowBar>> {
        self.bar.borrow().clone()
    }
}

impl Default for ListRows {
    fn default() -> Self {
        Self::new()
    }
}

/// `listPush` (`RVV:2471-2481`).
fn submit(pane: &mut CollectionPane, bar: &Entity<AddRowBar>, window: &mut Window, cx: &mut Context<CollectionPane>) {
    let value = bar.read(cx).values(cx).into_iter().next().unwrap_or_default();
    if js_trim(&value).is_empty() {
        let message = t(cx, "redis.valueRequired");
        pane.toast(message, TOAST_MS, cx);
        return;
    }
    let write = pane.backend().list_push(pane.key().clone(), value);
    run_add(pane, bar, write, window, cx);
}

impl CollectionRowKind for ListRows {
    fn attach(&self, _pane: &WeakEntity<CollectionPane>, window: &mut Window, cx: &mut Context<CollectionPane>) {
        let spec = AddRowSpec { inputs: vec![AddRowInput { placeholder: "value", width: 160. }], button: "Push" };
        let bar = cx.new(|cx| AddRowBar::new(spec, window, cx));
        cx.subscribe_in(&bar, window, |pane, bar, event: &AddRowEvent, window, cx| {
            let AddRowEvent::Submit = event;
            submit(pane, bar, window, cx);
        })
        .detach();
        *self.bar.borrow_mut() = Some(bar);
    }

    fn header(&self, theme: &DbxTheme, _cx: &mut Context<CollectionPane>) -> AnyElement {
        h_flex()
            .id("redis-collection-header")
            .debug_selector(|| "redis-collection-header".into())
            .w_full()
            .flex_none()
            .border_b_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.5))
            .child(header_cell("#", Some(INDEX_WIDTH), true, theme))
            .child(header_cell("Value", None, false, theme))
            .child(gpui_kit::div().flex_none().w(ds(ACTIONS_WIDTH)))
            .into_any_element()
    }

    fn row(&self, ctx: &RowCtx<'_>, _window: &mut Window, cx: &mut Context<CollectionPane>) -> AnyElement {
        let (index, label) = match ctx.item {
            Item::List(item) => (item.index, item.index.to_string()),
            _ => (0, String::new()),
        };
        let delete = delete_button(
            ctx,
            false,
            move |pane, window, cx| {
                pane.request_member_delete(
                    "dangerDialog.redisListItemDetails",
                    vec![("index", index.to_string())],
                    move |backend: &Rc<dyn RedisValueBackend>, key: &KeyRef| {
                        backend.list_remove(key.clone(), index as i64)
                    },
                    window,
                    cx,
                );
            },
            cx,
        );
        h_flex()
            .size_full()
            .items_center()
            .child(
                cell(Some(INDEX_WIDTH), true, ctx.theme)
                    .text_size(ds(12.))
                    .text_color(ctx.theme.muted_foreground)
                    .child(label),
            )
            .child(cell(None, false, ctx.theme).child(ctx.preview.primary.clone()))
            .child(
                actions_cell(ACTIONS_WIDTH)
                    .child(view_button(ctx, cx))
                    .child(member_copy_button(ctx, cx))
                    .child(delete),
            )
            .into_any_element()
    }

    fn add_row(&self, _window: &mut Window, _cx: &mut Context<CollectionPane>) -> Option<AnyElement> {
        self.bar.borrow().clone().map(|bar| bar.into_any_element())
    }

    fn saver(&self) -> Option<Rc<dyn MemberSaver>> {
        Some(Rc::new(ListSaver))
    }
}

/// `saveMemberEdit`'s list arm (`RVV:2098-2099`): `list_set(index, value)`, the context unchanged.
pub struct ListSaver;

impl MemberSaver for ListSaver {
    fn save(
        &self,
        backend: &Rc<dyn RedisValueBackend>,
        key: &KeyRef,
        edit: &MemberEdit,
    ) -> LocalBoxFuture<'static, Result<SaveDone, String>> {
        let MemberContext::List { index, .. } = &edit.context else {
            return Box::pin(async { Err(String::new()) });
        };
        let write = backend.list_set(key.clone(), *index as i64, edit.value.clone());
        let next = edit.context.clone();
        Box::pin(async move {
            write.await?;
            Ok(SaveDone { next, warning: None })
        })
    }
}
