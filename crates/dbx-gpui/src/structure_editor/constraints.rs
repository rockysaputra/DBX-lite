//! The Constraints tab (Task 7): one read-only card per constraint (`TSE:5030-5054`). The tab has no
//! tool-group button. Foreign keys move to their own tab when it is shown (`TSE:403-407`).

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::*, AnyElement, Context, FontWeight, SharedString, Window};

use super::relations::{
    constraint_badge, constraint_reference, outline_badge, render_tab_notice, ConstraintBadge, TabNotice,
};
use super::surface::StructureEditor;
use crate::i18n::t;
use crate::structure::draft::constraints_for_constraints_tab;
use crate::structure::metadata::MetadataFacet;
use crate::theme::DbxTheme;
use crate::widgets::form_grid::MONO_FAMILY;
use crate::workspace::metrics::ds;

impl StructureEditor {
    /// The constraints the tab lists (`constraintsForTab`, `TSE:403-407`).
    pub fn constraints_for_tab(&self) -> Vec<crate::structure::draft::ConstraintInfo> {
        constraints_for_constraints_tab(&self.state.draft.constraints, self.ctx.meta_caps.foreign_keys)
    }

    /// The pane content.
    pub(super) fn render_constraints_tab(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let constraints = self.constraints_for_tab();
        if self.state.secondary.constraints {
            return render_tab_notice(TabNotice::Loading, &theme, cx);
        }
        if let Some(error) = self.state.secondary_errors.get(&MetadataFacet::Constraints) {
            return render_tab_notice(TabNotice::Error(error.clone()), &theme, cx);
        }
        if constraints.is_empty() {
            return render_tab_notice(TabNotice::Empty, &theme, cx);
        }
        let m = self.density_metrics();
        let muted = theme.muted_foreground;
        let cards: Vec<AnyElement> = constraints
            .iter()
            .enumerate()
            .map(|(index, constraint)| {
                let badge = constraint_badge(constraint).map(|badge| {
                    let key = match badge {
                        ConstraintBadge::Disabled => "structureEditor.constraintDisabled",
                        ConstraintBadge::NotValidated => "structureEditor.constraintNotValidated",
                    };
                    outline_badge(t(cx, key), true, None, &theme)
                });
                let mono_line = |text: String| {
                    div()
                        .mt(ds(4.))
                        .min_w_0()
                        .truncate()
                        .font_family(MONO_FAMILY)
                        .text_color(muted)
                        .child(SharedString::from(text))
                };
                v_flex()
                    .id(("structure-constraint-card", index))
                    .debug_selector(move || format!("structure-constraint-card-{index}"))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .px(ds(m.cell_padding_x))
                    .py(ds(m.header_padding_y))
                    .text_size(ds(m.font_size))
                    .when(!constraint.enabled, |card| card.opacity(0.6))
                    .child(
                        h_flex()
                            .flex_wrap()
                            .items_center()
                            .gap(ds(6.))
                            .child(
                                div()
                                    .font_family(MONO_FAMILY)
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(SharedString::from(constraint.name.clone())),
                            )
                            .child(outline_badge(
                                SharedString::from(constraint.constraint_type.clone()),
                                false,
                                None,
                                &theme,
                            ))
                            .children(badge),
                    )
                    .when(!constraint.columns.is_empty(), |card| card.child(mono_line(constraint.columns.join(", "))))
                    .children(constraint_reference(constraint).map(&mono_line))
                    .when(!constraint.definition.is_empty(), |card| {
                        card.child(
                            div()
                                .mt(ds(4.))
                                .font_family(MONO_FAMILY)
                                .text_color(muted)
                                .child(SharedString::from(constraint.definition.clone())),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        v_flex().gap(ds(6.)).children(cards).into_any_element()
    }
}
