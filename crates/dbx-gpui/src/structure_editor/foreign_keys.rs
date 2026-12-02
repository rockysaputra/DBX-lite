//! The Foreign Keys tab (Task 7): one card per foreign key (`TSE:4977-5028`) and the Add Foreign Key
//! button (`TSE:4396-4399`). The pane scrolls in the shell.

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::*, px, AnyElement, Context, FontWeight, SharedString, Window};

use super::relations::{
    can_edit_foreign_key_draft, can_edit_foreign_keys, focus_ring, foreign_key_summary, render_tab_notice, stop_press,
    FkField, FocusRing, RelationsState, SelectBox, SelectKind, TabNotice,
};
use super::surface::StructureEditor;
use super::tab_strip::{icon, tool_button, ToolKind};
use crate::i18n::t;
use crate::icons::IconName;
use crate::structure::metadata::MetadataFacet;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::form_grid::MONO_FAMILY;
use crate::workspace::metrics::ds;

/// The `minmax(.., fr)` tracks of the card's first grid row (`TSE:4990`): `(grow, min width)`.
const FIRST_ROW_TRACKS: [(f32, f32); 5] = [(1., 110.), (1., 110.), (1., 110.), (0.8, 90.), (0.8, 90.)];

impl StructureEditor {
    /// The pane content.
    pub(super) fn render_foreign_keys_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        self.prune_relation_widgets();
        let notice = if self.foreign_keys_loading() {
            Some(TabNotice::Loading)
        } else if let Some(error) = self.state.secondary_errors.get(&MetadataFacet::ForeignKeys) {
            Some(TabNotice::Error(error.clone()))
        } else if self.state.draft.foreign_keys.is_empty() {
            Some(TabNotice::Empty)
        } else {
            None
        };
        let body = match notice {
            Some(notice) => render_tab_notice(notice, &theme, cx),
            None => self.render_foreign_key_cards(&theme, window, cx),
        };
        div().child(body).children(self.render_select_menu(&theme, window, cx)).into_any_element()
    }

    /// `space-y-1.5` of the cards.
    fn render_foreign_key_cards(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = self.density_metrics();
        let loading = self.foreign_keys_loading();
        let foreign_keys = self.state.draft.foreign_keys.clone();
        let default_label = t(cx, "structureEditor.defaultAction");
        let select_box = SelectBox {
            width: None,
            height: m.control_height,
            font_size: m.font_size,
            pad_left: m.control_padding_x,
            pad_right: m.control_padding_x,
            radius: 6.,
            ring: FocusRing::Soft,
        };
        let cards: Vec<AnyElement> = foreign_keys
            .iter()
            .enumerate()
            .map(|(index, fk)| {
                let editable = can_edit_foreign_key_draft(fk, &self.ctx, loading);
                let inputs = self.foreign_key_widgets(&fk.id, window, cx);
                let texts = [&fk.name, &fk.column, &fk.ref_table, &fk.ref_column, &fk.ref_schema];
                let fields =
                    [FkField::Name, FkField::Column, FkField::RefTable, FkField::RefColumn, FkField::RefSchema];
                for (input, text) in inputs.iter().zip(texts) {
                    super::relations::sync_input(input, text, window, cx);
                }
                let id = fk.id.clone();
                let first_row = h_flex()
                    .gap(ds(6.))
                    .children(inputs.iter().zip(FIRST_ROW_TRACKS).zip(fields).map(|((input, (grow, min)), field)| {
                        div()
                            .debug_selector(move || format!("structure-fk-{index}-{field:?}"))
                            .flex_basis(px(0.))
                            .flex_grow(grow)
                            .min_w(ds(min))
                            .child(self.relation_control(input, !editable, false, cx))
                    }))
                    .child(self.render_foreign_key_actions(
                        index,
                        fk.original.is_some(),
                        fk.marked_for_drop,
                        &id,
                        theme,
                        window,
                        cx,
                    ));
                let action_select = |this: &mut Self,
                                     kind: SelectKind,
                                     value: &str,
                                     window: &mut Window,
                                     cx: &mut Context<Self>| {
                    let label: SharedString =
                        if value.is_empty() { default_label.clone() } else { SharedString::from(value.to_string()) };
                    div()
                        .flex_basis(px(0.))
                        .flex_grow(0.5)
                        .min_w(ds(110.))
                        .flex()
                        .child(this.plain_select(kind, &id, label, !editable, select_box, theme, window, cx))
                };
                let on_delete = action_select(self, SelectKind::FkOnDelete, &fk.on_delete, window, cx);
                let on_update = action_select(self, SelectKind::FkOnUpdate, &fk.on_update, window, cx);
                let second_row = h_flex().mt(ds(6.)).gap(ds(6.)).child(on_delete).child(on_update).child(
                    div()
                        .debug_selector(move || format!("structure-fk-{index}-summary"))
                        .flex_basis(px(0.))
                        .flex_grow(1.)
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FAMILY)
                        .text_color(theme.muted_foreground)
                        .child(SharedString::from(foreign_key_summary(fk))),
                );
                v_flex()
                    .id(("structure-fk-card", index))
                    .debug_selector(move || format!("structure-fk-card-{index}"))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .px(ds(m.cell_padding_x))
                    .py(ds(m.header_padding_y))
                    .text_size(ds(m.font_size))
                    .when(fk.marked_for_drop, |card| card.bg(with_opacity(theme.destructive, 0.05)).opacity(0.6))
                    .child(first_row)
                    .child(second_row)
                    .into_any_element()
            })
            .collect();
        v_flex().gap(ds(6.)).children(cards).into_any_element()
    }

    /// `flex items-center justify-end gap-1`: Drop or Restore for a saved key, Remove for a new one.
    /// Never disabled (`TSE:4997-5004`), so always a Tab stop.
    #[allow(clippy::too_many_arguments)]
    fn render_foreign_key_actions(
        &mut self,
        index: usize,
        saved: bool,
        dropped: bool,
        id: &str,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = self.density_metrics();
        let focus = self.control_focus(&RelationsState::button_key("fk-action", id), false, window, cx);
        let row = id.to_string();
        let (name, icon_name, label) = if saved {
            let label = if dropped { "structureEditor.restore" } else { "structureEditor.drop" };
            ("structure-fk-drop", IconName::Trash2, label)
        } else {
            ("structure-fk-remove", IconName::X, "structureEditor.remove")
        };
        let button = tool_button(
            "structure-fk-action",
            ToolKind::Ghost,
            false,
            m,
            theme,
            cx.listener(move |this, _, window, cx| {
                if saved {
                    this.toggle_drop_foreign_key(&row, window, cx);
                } else {
                    this.remove_new_foreign_key(&row, window, cx);
                }
            }),
        )
        .child(icon(icon_name, m.icon_size, theme.foreground))
        .child(t(cx, label));
        let button = focus_ring(button, &focus, FocusRing::Default, theme, cx);
        h_flex()
            .id(("structure-fk-actions", index))
            .debug_selector(move || format!("{name}-{index}"))
            .flex_shrink_0()
            .items_center()
            .justify_end()
            .gap(ds(4.))
            .font_weight(FontWeight::MEDIUM)
            .child(stop_press(button))
            .into_any_element()
    }

    /// The Add Foreign Key button of the tool group (`TSE:4396-4399`).
    pub(super) fn render_foreign_key_tools(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let m = self.density_metrics();
        let disabled = !can_edit_foreign_keys(&self.ctx) || self.foreign_keys_loading();
        let focus = self.control_focus("tool-add-foreign-key", false, window, cx);
        let button = tool_button(
            "structure-add-foreign-key",
            ToolKind::Primary,
            disabled,
            m,
            theme,
            cx.listener(|this, _, window, cx| this.add_foreign_key(window, cx)),
        )
        .child(icon(IconName::Plus, m.icon_size, theme.primary_foreground))
        .child(t(cx, "structureEditor.addForeignKey"));
        // A disabled button is no Tab stop.
        let button = if disabled { button } else { focus_ring(button, &focus, FocusRing::Default, theme, cx) };
        vec![button.into_any_element()]
    }
}
