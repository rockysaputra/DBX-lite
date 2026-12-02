//! The set rows of the collection frame (P5.3 Task 5): one Member column, the add bar ("member" input, Add), view,
//! copy and delete actions, and the member save (`RVV:3019-3069`, `:2100-2105`, `:2482-2490`).
//!
//! Vue: `setAdd` blank (trim) toasts `redis.memberRequired` for 3000 ms and writes nothing; the write then reloads
//! in the foreground. Delete asks the danger confirm (`dangerDialog.redisSetMemberDetails {key, member}`) and is
//! disabled for a binary member (`canDeleteSetItem`). A member edit is `set_remove(old)` then `set_add(new)`, in
//! that order, and the dialog context becomes the new member.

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
use crate::redis::value::model::blob_text;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::value_view::text::sanitize_display_text;
use crate::workspace::metrics::ds;

const ACTIONS_WIDTH: f32 = 84.;
const TOAST_MS: u64 = 3_000;

pub struct SetRows {
    bar: RefCell<Option<Entity<AddRowBar>>>,
}

impl SetRows {
    pub fn new() -> Self {
        SetRows { bar: RefCell::new(None) }
    }

    /// The add bar (a test seam).
    pub fn add_bar(&self) -> Option<Entity<AddRowBar>> {
        self.bar.borrow().clone()
    }
}

impl Default for SetRows {
    fn default() -> Self {
        Self::new()
    }
}

/// `setAdd` (`RVV:2482-2490`).
fn submit(pane: &mut CollectionPane, bar: &Entity<AddRowBar>, window: &mut Window, cx: &mut Context<CollectionPane>) {
    let member = bar.read(cx).values(cx).into_iter().next().unwrap_or_default();
    if js_trim(&member).is_empty() {
        let message = t(cx, "redis.memberRequired");
        pane.toast(message, TOAST_MS, cx);
        return;
    }
    let write = pane.backend().set_add(pane.key().clone(), member);
    run_add(pane, bar, write, window, cx);
}

impl CollectionRowKind for SetRows {
    fn attach(&self, _pane: &WeakEntity<CollectionPane>, window: &mut Window, cx: &mut Context<CollectionPane>) {
        let spec = AddRowSpec { inputs: vec![AddRowInput { placeholder: "member", width: 160. }], button: "Add" };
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
            .child(header_cell("Member", None, false, theme))
            .child(gpui_kit::div().flex_none().w(ds(ACTIONS_WIDTH)))
            .into_any_element()
    }

    fn row(&self, ctx: &RowCtx<'_>, _window: &mut Window, cx: &mut Context<CollectionPane>) -> AnyElement {
        // `canDeleteSetItem`; the text flag came with the page's previews (no decode per frame).
        let binary_member = !ctx.preview.text_ok;
        let ix = ctx.ix;
        let delete = delete_button(
            ctx,
            binary_member,
            move |pane, window, cx| {
                let Some(Item::Set(item)) = pane.state().items().get(ix) else { return };
                // `requestSetRemove(null | "")` does nothing (`RVV:2264`).
                let Some(member) = blob_text(&item.member).filter(|member| !member.is_empty()) else { return };
                let shown = sanitize_display_text(&member);
                pane.request_member_delete(
                    "dangerDialog.redisSetMemberDetails",
                    vec![("member", shown)],
                    move |backend: &Rc<dyn RedisValueBackend>, key: &KeyRef| backend.set_remove(key.clone(), member),
                    window,
                    cx,
                );
            },
            cx,
        );
        h_flex()
            .size_full()
            .items_center()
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
        Some(Rc::new(SetSaver))
    }
}

/// `saveMemberEdit`'s set arm (`RVV:2100-2105`): remove the old member, then add the new one.
pub struct SetSaver;

impl MemberSaver for SetSaver {
    fn save(
        &self,
        backend: &Rc<dyn RedisValueBackend>,
        key: &KeyRef,
        edit: &MemberEdit,
    ) -> LocalBoxFuture<'static, Result<SaveDone, String>> {
        // `if (!context.member) return` (`RVV:2111`): nothing to write for no member or an empty one.
        let MemberContext::Set { member: Some(old), .. } = &edit.context else {
            return Box::pin(async { Err(String::new()) });
        };
        if old.is_empty() {
            return Box::pin(async { Err(String::new()) });
        }
        // The remove starts now; the add is only built once the remove resolved (two calls, in order).
        let remove = backend.set_remove(key.clone(), old.clone());
        let (backend, key, value) = (backend.clone(), key.clone(), edit.value.clone());
        Box::pin(async move {
            remove.await?;
            backend.set_add(key, value.clone()).await?;
            Ok(SaveDone { next: MemberContext::Set { member: Some(value), can_edit: true }, warning: None })
        })
    }
}
