//! VictoriaMetrics (CD:7270-7307): Host + Port, the SSL box (`forms/mod.rs`), User and
//! Password (the generic rows), the API path (placeholder `/prometheus`) and the metadata
//! lookback (`w-28`, placeholder `1h`), each with its `text-xs leading-5` hint. Both are
//! validated and stored in `external_config` at submit, which also forces `database` to
//! `metrics` (`buildVictoriaMetricsExternalConfig` CD:1492, applied CD:4006-4009).

use crate::workspace::metrics::ds;
use gpui_kit::component::v_flex;
use gpui_kit::{div, prelude::*, AnyElement, Context, SharedString};

use super::super::super::dialog::ConnectionDialog;
use super::super::super::widgets::{form_label, form_row, split_controls, text_input};
use super::super::Field;
use crate::i18n::t;
use crate::theme::DbxTheme;

impl ConnectionDialog {
    /// The VictoriaMetrics rows; `None` for a row the generic arms draw.
    pub(crate) fn render_victoriametrics_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let input = |field: Field, this: &Self| text_input(this.inputs.input(field)).w_full();
        // `col-span-3 space-y-1.5`: the input, then `<p class="text-xs leading-5
        // text-muted-foreground">`.
        let with_hint = |control: AnyElement, hint: SharedString| {
            v_flex()
                .gap(ds(6.))
                .child(control)
                .child(div().text_size(ds(12.)).line_height(ds(20.)).text_color(theme.muted_foreground).child(hint))
        };
        let element = match row {
            "connection.host" => {
                let controls = split_controls(input(Field::Host, self), input(Field::Port, self));
                form_row(row, wide, false, form_label(t(cx, row), false), controls).into_any_element()
            }
            "connection.victoriametricsApiPath" => {
                let control = with_hint(
                    input(Field::VmApiPath, self).into_any_element(),
                    t(cx, "connection.victoriametricsApiPathHint"),
                );
                form_row(row, wide, true, form_label(t(cx, row), true), control).into_any_element()
            }
            "connection.victoriametricsLookback" => {
                // `class="w-28"`.
                let lookback = input(Field::VmLookback, self);
                let control = with_hint(
                    div()
                        .debug_selector(|| "connection-vm-lookback".into())
                        .w(ds(112.))
                        .child(lookback)
                        .into_any_element(),
                    t(cx, "connection.victoriametricsLookbackHint"),
                );
                form_row(row, wide, true, form_label(t(cx, row), true), control).into_any_element()
            }
            _ => return None,
        };
        Some(element)
    }
}
