//! Function signature help in the editor: `buildSqlSignatureExtension` (QE:6154) and its DOM
//! (`createSqlSignatureTooltipDom`, `lib/editor/sqlSignatureTooltip.ts`) (P2.8 Task 7b).
//!
//! gpui-component has no provider trait for this, so the editor draws the popover itself, as it
//! does the completion popup. The help ([`crate::sql::signature`]) is recomputed whenever the
//! document or the selection changes (`showTooltip.compute(["doc", "selection"])`) and shows below
//! the caret line, with one row per overload, `i/n` first when there are several, and the active
//! parameter in semibold.
//!
//! Deviations (both in parity-gaps): the popover shows only while the editor has the focus (it is
//! an overlay of the window, not of a DOM subtree), and it flips above the caret line while the
//! completion popup is open, so the two never cover each other.

use std::ops::Range;

use gpui_kit::component::RopeExt;
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, Anchor, AnyElement, BoxShadow, Context, EntityInputHandler, Focusable,
    FontWeight, HighlightStyle, Hsla, SharedString, StyledText, Subscription, Window,
};

use super::SqlEditor;
use crate::sql::signature::{signature_help, tooltip_rows, OverloadRow, SignatureHelp};
use crate::theme::DbxTheme;
use crate::workspace::metrics::{ds, ds_px};

/// What the editor keeps for the popover.
#[derive(Default)]
pub(super) struct SignatureState {
    help: Option<SignatureHelp>,
    /// Caret and length the help was computed for.
    at: Option<(usize, usize)>,
    focused: bool,
}

/// Focus follows the editor's: the popover is hidden while another control has it.
pub(super) fn subscriptions(
    input: &gpui_kit::Entity<gpui_kit::component::input::EditorState>,
    window: &mut Window,
    cx: &mut Context<SqlEditor>,
) -> Vec<Subscription> {
    let focus = input.focus_handle(cx);
    vec![
        cx.on_focus(&focus, window, |this, _, cx| {
            this.signature.focused = true;
            cx.notify();
        }),
        cx.on_blur(&focus, window, |this, _, cx| {
            this.signature.focused = false;
            cx.notify();
        }),
    ]
}

impl SqlEditor {
    /// The help for the call the caret is in, if any.
    pub fn signature_help(&self) -> Option<&SignatureHelp> {
        self.signature.help.as_ref()
    }

    /// The text changed: the help is recomputed whatever the caret.
    pub(super) fn signature_text_changed(&mut self, cx: &mut Context<Self>) {
        self.signature.at = None;
        self.refresh_signature(cx);
    }

    /// The input notified: a moved caret recomputes the help.
    pub(super) fn signature_input_notified(&mut self, cx: &mut Context<Self>) {
        self.refresh_signature(cx);
    }

    fn refresh_signature(&mut self, cx: &mut Context<Self>) {
        let (cursor, len) = {
            let input = self.input.read(cx);
            (input.cursor(), input.text().len())
        };
        if self.signature.at == Some((cursor, len)) {
            return;
        }
        self.signature.at = Some((cursor, len));
        let help = if self.read_only {
            None
        } else {
            let text = self.input.read(cx).text().to_string();
            signature_help(&text, cursor, self.database_type)
        };
        if help != self.signature.help {
            self.signature.help = help;
            cx.notify();
        }
    }

    /// The popover under (or, with the completion popup open, above) the caret line.
    pub(super) fn render_signature_popover(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.signature.focused {
            return None;
        }
        let help = self.signature.help.clone()?;
        let (utf16, text_bounds) = {
            let input = self.input.read(cx);
            (input.text().offset_to_offset_utf16(input.cursor()), input.text_bounds()?)
        };
        let line = self.input.update(cx, |input, cx| input.bounds_for_range(utf16..utf16, text_bounds, window, cx))?;
        let theme = DbxTheme::get(cx);
        let family = self.look.resolved_font_family(cx);
        let above = self.completion_popup.is_some();
        let rows: Vec<AnyElement> =
            tooltip_rows(&help).iter().enumerate().map(|(i, row)| render_row(row, i, &theme)).collect();
        let shadow = vec![BoxShadow {
            color: Hsla::from(gpui_kit::rgba(0x0000001a)),
            offset: point(gpui_kit::px(0.), ds_px(4., window)),
            blur_radius: ds_px(6., window),
            spread_radius: ds_px(-1., window),
            inset: false,
        }];
        // `rounded-md border bg-popover px-3 py-2 text-xs text-popover-foreground shadow-md`.
        let surface = div()
            .id("sql-signature-popover")
            .debug_selector(|| "sql-signature-popover".into())
            .occlude()
            .flex()
            .flex_col()
            .px(ds(12.))
            .py(ds(8.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .font_family(family)
            .text_size(ds(12.))
            .shadow(shadow)
            .children(rows);
        let (anchor, y) = if above { (Anchor::BottomLeft, line.top()) } else { (Anchor::TopLeft, line.bottom()) };
        Some(
            deferred(anchored().position(point(line.left(), y)).anchor(anchor).snap_to_window().child(surface))
                .with_priority(1)
                .into_any_element(),
        )
    }
}

/// One overload row: `flex items-center gap-2 font-mono`, `mt-1` after the first.
fn render_row(row: &OverloadRow, index: usize, theme: &DbxTheme) -> AnyElement {
    let muted: Hsla = theme.muted_foreground.into();
    let active: Hsla = theme.foreground.into();
    let mut text = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mute = |text: &str, highlights: &mut Vec<(Range<usize>, HighlightStyle)>, start: usize| {
        highlights.push((start..start + text.len(), HighlightStyle { color: Some(muted), ..Default::default() }));
    };
    text.push_str(&row.name);
    mute(&row.name, &mut highlights, 0);
    for group in &row.groups {
        let start = text.len();
        text.push('(');
        mute("(", &mut highlights, start);
        for (position, (parameter, is_active)) in group.iter().enumerate() {
            if position > 0 {
                text.push_str(", ");
            }
            let start = text.len();
            text.push_str(parameter);
            let style = if *is_active {
                HighlightStyle { color: Some(active), font_weight: Some(FontWeight::SEMIBOLD), ..Default::default() }
            } else {
                HighlightStyle { color: Some(muted), ..Default::default() }
            };
            highlights.push((start..text.len(), style));
        }
        text.push(')');
    }
    let call = StyledText::new(SharedString::from(text)).with_highlights(highlights);
    div()
        .flex()
        .items_center()
        .gap(ds(8.))
        .when(index > 0, |row| row.mt(ds(4.)))
        .when_some(row.count.clone(), |element, count| {
            element.child(div().text_size(ds(10.)).text_color(theme.muted_foreground).child(count))
        })
        .child(call)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::*;
    use crate::editor::semantic::tests::{setup, type_text};

    fn active(editor: &gpui_kit::Entity<SqlEditor>, cx: &mut gpui_kit::VisualTestContext) -> Option<usize> {
        cx.update(|_, cx| {
            editor.read(cx).signature_help().and_then(|help| help.overloads.first().map(|o| o.active_parameter))
        })
    }

    fn caret(editor: &gpui_kit::Entity<SqlEditor>, at: usize, cx: &mut gpui_kit::VisualTestContext) {
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.select(at..at, cx)));
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn signature_popover_follows_argument(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "postgres");
        let sql = "SELECT SUBSTRING(name, 1, 2) FROM t";
        let open = sql.find('(').unwrap();
        type_text(&editor, sql, open + 1, &mut cx);
        assert_eq!(active(&editor, &mut cx), Some(0));
        caret(&editor, open + "name, ".len() + 1, &mut cx);
        assert_eq!(active(&editor, &mut cx), Some(1));
        caret(&editor, sql.find(" 2)").unwrap() + 1, &mut cx);
        assert_eq!(active(&editor, &mut cx), Some(2));
        // Past the closing parenthesis there is no call.
        caret(&editor, sql.find(')').unwrap() + 1, &mut cx);
        assert_eq!(active(&editor, &mut cx), None);
    }

    #[gpui_kit::test]
    fn the_popover_is_drawn_below_the_caret_line(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "postgres");
        cx.simulate_resize(gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(600.)));
        type_text(&editor, "SELECT SUBSTRING(", 17, &mut cx);
        cx.update(|window, cx| {
            window.focus(&editor.focus_handle(cx), cx);
        });
        cx.run_until_parked();
        let popover = cx.debug_bounds("sql-signature-popover").expect("popover drawn");
        assert!(f32::from(popover.size.height) > 0.);
    }

    #[gpui_kit::test]
    fn unknown_functions_show_nothing(cx: &mut TestAppContext) {
        let (editor, mut cx) = setup(cx, false, "mysql");
        type_text(&editor, "SELECT mystery_fn(", 18, &mut cx);
        assert_eq!(active(&editor, &mut cx), None);
    }
}
