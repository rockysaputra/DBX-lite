//! SQL Server (CD:7453-7467): the driver mode Auto / Legacy (`setSqlServerDriverMode`
//! CD:1999-2021) with the legacy compatibility hint. The Port input marks the port explicit
//! (`markSqlServerPortExplicit` CD:716, `ConnectionForm::set_port`); Host, Port and the rest
//! are the generic rows.
//!
//! Legacy in Vue first installs the legacy compatibility component when it is missing
//! (`installSqlServerLegacyCompatibilityComponentIfNeeded`, Driver Manager state, a later
//! phase): here Legacy switches at once (docs/gpui/parity-gaps.md).

use crate::workspace::metrics::ds;
use gpui_kit::component::h_flex;
use gpui_kit::{prelude::*, AnyElement, Context};

use super::super::super::dialog::ConnectionDialog;
use super::super::super::widgets::{button_pair, form_label, form_row, help_icon};
use crate::connections::type_options::sql_server_uses_legacy_compatibility;
use crate::i18n::t;
use crate::theme::DbxTheme;

impl ConnectionDialog {
    /// The SQL Server rows; `None` for a row the generic arms draw.
    pub(crate) fn render_sqlserver_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if row != "connection.driverMode" {
            return None;
        }
        let legacy = sql_server_uses_legacy_compatibility(&self.form.config);
        let options = [(false, t(cx, "connection.mongoDriverAuto")), (true, t(cx, "connection.mongoDriverLegacy"))];
        let this = cx.entity().downgrade();
        let buttons =
            button_pair("connection-sqlserver-driver-mode", &options, &legacy, theme, move |legacy, _, cx| {
                let legacy = *legacy;
                let _ = this.update(cx, |this, cx| {
                    this.form.set_sqlserver_driver_mode(legacy);
                    this.reset_test_state();
                    cx.notify();
                });
            });
        // `max-w-[320px] whitespace-pre-line`: the hint keeps its line break.
        let help = help_icon(
            "connection-sqlserver-legacy-help",
            t(cx, "connection.sqlServerLegacyCompatibilityModeHint"),
            theme,
        );
        let control = h_flex().gap(ds(8.)).child(buttons).child(help);
        Some(form_row(row, wide, false, form_label(t(cx, row), true), control).into_any_element())
    }
}
