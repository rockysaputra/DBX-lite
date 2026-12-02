//! Cloud Spanner: the host hint (CD:7590-7594) and `SpannerConnectionFields.vue:46-82`: the
//! Resource IDs / Resource path control, Project / Instance / Database IDs or the resource
//! path (all in `form.database`, `lib/connection/spannerResourcePath.ts`), and the credentials
//! hint. Host + Port and URL params are the generic rows; Spanner has no User, Password or
//! Database row.

use gpui_kit::{prelude::*, AnyElement, Context, SharedString};

use super::super::super::dialog::ConnectionDialog;
use super::super::super::widgets::{form_label, form_row, hint_row, segmented, text_input};
use super::super::Field;
use crate::connections::form::SpannerMode;
use crate::i18n::t;
use crate::theme::DbxTheme;

impl ConnectionDialog {
    /// The Spanner rows; `None` for a row the generic arms draw.
    pub(crate) fn render_spanner_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let label = |key: &str, cx: &mut Context<Self>| form_label(t(cx, key), false);
        let input = |field: Field, this: &Self| text_input(this.inputs.input(field)).w_full();
        let element = match row {
            "hint:connection.spannerHostHint" | "hint:connection.spannerCredentialsHint" => {
                let key = row.trim_start_matches("hint:");
                hint_row(row, wide, t(cx, key), theme).into_any_element()
            }
            "connection.mode" => {
                let options: [(SpannerMode, SharedString); 2] = [
                    (SpannerMode::Structured, t(cx, "connection.spannerStructuredMode")),
                    (SpannerMode::ResourcePath, t(cx, "connection.spannerResourcePathMode")),
                ];
                let this = cx.entity().downgrade();
                let control = segmented(
                    "connection-spanner-mode",
                    &options,
                    &self.form.spanner_mode,
                    theme,
                    move |mode, _, cx| {
                        let mode = *mode;
                        let _ = this.update(cx, |this, cx| {
                            this.form.set_spanner_mode(mode);
                            cx.notify();
                        });
                    },
                );
                form_row(row, wide, false, form_label(t(cx, row), true), control).into_any_element()
            }
            "connection.spannerProject" => {
                form_row(row, wide, false, label(row, cx), input(Field::SpannerProject, self)).into_any_element()
            }
            "connection.spannerInstance" => {
                form_row(row, wide, false, label(row, cx), input(Field::SpannerInstance, self)).into_any_element()
            }
            "connection.spannerDatabase" => {
                form_row(row, wide, false, label(row, cx), input(Field::SpannerDatabase, self)).into_any_element()
            }
            "connection.spannerResourcePathMode" => {
                form_row(row, wide, false, label(row, cx), input(Field::SpannerResourcePath, self)).into_any_element()
            }
            _ => return None,
        };
        Some(element)
    }
}
