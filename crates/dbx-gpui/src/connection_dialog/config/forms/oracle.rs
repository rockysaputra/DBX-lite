//! Oracle (CD:7598-7615, 7688-7735): TNS_ADMIN with its file button (`browseOracleTnsNamesFile`
//! CD:5626-5638, a chosen `tnsnames.ora` becomes its directory), the TNS path hint, the
//! Service Name / SID / TNS control and SYSDBA (on and locked for user SYS, CD:5170-5172).
//! Host, User, Password, Database (labelled by mode) and URL params are the generic rows; TNS
//! mode hides Host and the Tunnel / Proxy tab (`form_rows`, `can_use_transport_layers`).

use crate::workspace::metrics::ds;
use gpui_kit::component::h_flex;
use gpui_kit::{div, prelude::*, AnyElement, Context, IntoElement, SharedString};

use super::super::super::dialog::ConnectionDialog;
use super::super::super::widgets::{browse_button, checkbox_label, form_label, form_row, segmented, text_input};
use super::super::Field;
use super::muted_text;
use crate::connections::form::{is_oracle_sys_user, OracleMode};
use crate::connections::type_options::normalize_oracle_tns_admin_path;
use crate::i18n::t;
use crate::theme::DbxTheme;

impl ConnectionDialog {
    /// The Oracle rows; `None` for a row the generic arms draw.
    pub(crate) fn render_oracle_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let small = |text: SharedString| form_label(text, true);
        let element = match row {
            "text:TNS_ADMIN" => {
                let this = cx.entity().downgrade();
                let browse = browse_button(
                    "connection-oracle-tns-browse",
                    t(cx, "connection.oracleTnsAdminBrowse"),
                    false,
                    theme,
                    move |_, window, cx| {
                        let _ = this.update(cx, |this, cx| this.browse_oracle_tns_names(window, cx));
                    },
                );
                let control = h_flex()
                    .w_full()
                    .min_w_0()
                    .gap(ds(4.))
                    .child(
                        div().flex_1().min_w_0().child(text_input(self.inputs.input(Field::OracleTnsAdmin)).w_full()),
                    )
                    .child(browse);
                form_row(row, wide, false, small("TNS_ADMIN".into()), control).into_any_element()
            }
            "hint:connection.oracleTnsPathHint" => {
                let text = muted_text(t(cx, "connection.oracleTnsPathHint"), theme);
                form_row(row, wide, true, div(), text).into_any_element()
            }
            "connection.mode" => {
                let options = [
                    (OracleMode::ServiceName, t(cx, "connection.serviceNameOnly")),
                    (OracleMode::Sid, SharedString::from("SID")),
                    (OracleMode::Tns, SharedString::from("TNS")),
                ];
                let this = cx.entity().downgrade();
                let control = segmented(
                    "connection-oracle-mode",
                    &options,
                    &self.form.oracle_mode(),
                    theme,
                    move |mode, _, cx| {
                        let mode = *mode;
                        let _ = this.update(cx, |this, cx| {
                            this.form.set_oracle_mode(mode);
                            cx.notify();
                        });
                    },
                );
                form_row(row, wide, false, small(t(cx, row)), control).into_any_element()
            }
            "text:SYSDBA" => {
                let locked = is_oracle_sys_user(&self.form.config);
                let checked = self.form.config.sysdba;
                let this = cx.entity().downgrade();
                let control = checkbox_label(
                    "connection-oracle-sysdba",
                    checked,
                    locked,
                    false,
                    "as SYSDBA".into(),
                    theme,
                    move |_, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.form.config.sysdba = !checked;
                            cx.notify();
                        });
                    },
                );
                form_row(row, wide, false, small("SYSDBA".into()), control).into_any_element()
            }
            _ => return None,
        };
        Some(element)
    }

    /// `browseOracleTnsNamesFile` (CD:5626-5638).
    pub(crate) fn browse_oracle_tns_names(&mut self, window: &mut gpui_kit::Window, cx: &mut Context<Self>) {
        self.pick_files(false, window, cx, |this, paths, _| {
            if let Some(path) = paths.into_iter().next() {
                this.form.oracle_tns_admin = normalize_oracle_tns_admin_path(&path);
                this.reset_test_state();
            }
        });
    }
}
