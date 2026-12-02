//! Row chrome: the tri-state checkbox, the chevron and the row shell (`RKB:3352-3366`).

use gpui_kit::{div, prelude::*, svg, Div, ElementId, IntoElement, Rgba, SharedString, Stateful};

use super::model::{CheckState, ROW_HEIGHT};
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// R8: 14 px (`h-3.5 w-3.5`), rounded 3, `primary` fill when `All`, a dash when `Partial`, 50 %
/// opacity when disabled (the native `disabled` input).
pub fn tri_checkbox(state: CheckState, disabled: bool, theme: &DbxTheme) -> Div {
    let filled = state != CheckState::None;
    let mark = match state {
        CheckState::All => Some(IconName::Check),
        CheckState::Partial => Some(IconName::Minus),
        CheckState::None => None,
    };
    div()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(ds(14.))
        .rounded(ds(3.))
        .border_1()
        .border_color(if filled { theme.primary } else { theme.input })
        .bg(if filled { theme.primary } else { theme.background })
        .when(disabled, |this| this.opacity(0.5))
        .when_some(mark, |this, icon| {
            this.child(svg().path(icon.path()).size(ds(10.)).flex_shrink_0().text_color(theme.primary_foreground))
        })
}

/// `w-3 h-3 shrink-0 text-muted-foreground`: `ChevronDown` expanded, `ChevronRight` collapsed.
pub fn chevron(expanded: bool, theme: &DbxTheme) -> impl IntoElement {
    let icon = if expanded { IconName::ChevronDown } else { IconName::ChevronRight };
    svg().path(icon.path()).size(ds(12.)).flex_shrink_0().text_color(theme.muted_foreground)
}

/// The fills `RKB:3352-3366` picks for a row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowFill {
    /// `bg-accent` (selected) or `bg-primary/10` (checked); `None` leaves the row clear.
    pub background: Option<Rgba>,
    /// `hover:bg-accent/40`, only on a row that is not selected.
    pub hover: Option<Rgba>,
    pub foreground: Option<Rgba>,
}

/// Selected rows are `accent`; otherwise a checked leaf, or a group with any checked row, is
/// `primary/10`, and hover is `accent/40`.
pub fn row_fill(selected: bool, check: CheckState, theme: &DbxTheme) -> RowFill {
    if selected {
        return RowFill { background: Some(theme.accent), hover: None, foreground: Some(theme.accent_foreground) };
    }
    RowFill {
        background: (check != CheckState::None).then(|| with_opacity(theme.primary, 0.1)),
        hover: Some(with_opacity(theme.accent, 0.4)),
        foreground: None,
    }
}

/// `flex items-center gap-2 border-b px-1.5 text-[13px] cursor-pointer select-none group`,
/// `height: 30px`. One `.hover()` per row.
pub fn row_shell(
    id: impl Into<ElementId>,
    group: impl Into<SharedString>,
    fill: RowFill,
    theme: &DbxTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .group(group)
        .flex()
        .flex_row()
        .items_center()
        .gap(ds(8.))
        .px(ds(6.))
        .w_full()
        .h(ds(ROW_HEIGHT))
        .flex_shrink_0()
        .border_b_1()
        .border_color(theme.border)
        .text_size(ds(13.))
        .cursor_pointer()
        .text_color(fill.foreground.unwrap_or(theme.foreground))
        .when_some(fill.background, |this, color| this.bg(color))
        .when_some(fill.hover, |this, color| this.hover(move |style| style.bg(color)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_partial_check_paints_primary_tint() {
        let theme = DbxTheme::light();
        let fill = row_fill(false, CheckState::Partial, &theme);
        assert_eq!(fill.background, Some(with_opacity(theme.primary, 0.1)));
        assert_eq!(row_fill(false, CheckState::None, &theme).background, None);
    }

    #[test]
    fn selected_row_has_accent_background() {
        let theme = DbxTheme::light();
        let fill = row_fill(true, CheckState::All, &theme);
        assert_eq!(fill.background, Some(theme.accent));
        assert_eq!(fill.hover, None);
    }
}
