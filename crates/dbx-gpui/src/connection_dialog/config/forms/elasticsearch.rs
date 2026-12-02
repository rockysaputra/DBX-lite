//! Elasticsearch, the rows of the generic branch only it has (CD:7429-7554): the Direct /
//! Kibana proxy control (`switchElasticsearchConnectionMode` CD:429-435, which swaps the port
//! 9200 ↔ 5601 until the user typed one, `ConnectionForm::set_elasticsearch_mode`), the Kibana
//! base path (Kibana only), the connectivity check path and the index grouping pattern with its
//! help icon. Each of the three inputs resets the test state (`@input="resetTestState"`). Host
//! (labelled "Kibana host" in Kibana mode), User, Password, Database and URL params are the
//! generic rows; `lib/connection/elasticsearchKibanaProxy.ts` builds the saved
//! `external_config` at submit (`type_options::build_elasticsearch_external_config`).

use crate::workspace::metrics::ds;
use gpui_kit::component::h_flex;
use gpui_kit::{prelude::*, AnyElement, Context, SharedString};

use super::super::super::dialog::ConnectionDialog;
use super::super::super::widgets::{form_label, form_row, help_icon, segmented, text_input};
use super::super::Field;
use crate::connections::form::ElasticsearchMode;
use crate::i18n::t;
use crate::theme::DbxTheme;

impl ConnectionDialog {
    /// The Elasticsearch rows; `None` for a row the generic arms draw.
    pub(crate) fn render_elasticsearch_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let small = |key: &str, cx: &mut Context<Self>| form_label(t(cx, key), true);
        let input = |field: Field, this: &Self| text_input(this.inputs.input(field)).w_full();
        let element = match row {
            "connection.mode" => {
                let options: [(ElasticsearchMode, SharedString); 2] = [
                    (ElasticsearchMode::Direct, t(cx, "connection.elasticsearchDirectMode")),
                    (ElasticsearchMode::Kibana, t(cx, "connection.elasticsearchKibanaProxyMode")),
                ];
                let this = cx.entity().downgrade();
                let control =
                    segmented("connection-es-mode", &options, &self.form.es_mode, theme, move |mode, _, cx| {
                        let mode = *mode;
                        let _ = this.update(cx, |this, cx| {
                            this.form.set_elasticsearch_mode(mode);
                            cx.notify();
                        });
                    });
                form_row(row, wide, false, small(row, cx), control).into_any_element()
            }
            "connection.elasticsearchKibanaBasePath" => {
                form_row(row, wide, false, small(row, cx), input(Field::EsKibanaBasePath, self)).into_any_element()
            }
            "connection.elasticsearchConnectivityCheckPath" => {
                form_row(row, wide, false, small(row, cx), input(Field::EsConnectivityCheckPath, self))
                    .into_any_element()
            }
            "connection.elasticsearchIndexGroupingPattern" => {
                // `<div class="flex items-center gap-1">`: the small label and the help icon
                // (`max-w-[280px]` tooltip). The label may shrink and wrap inside its grid column.
                let label = h_flex().gap(ds(4.)).min_w_0().child(small(row, cx).min_w_0()).child(help_icon(
                    "connection-es-index-grouping-help",
                    t(cx, "connection.elasticsearchIndexGroupingPatternHint"),
                    theme,
                ));
                form_row(row, wide, false, label, input(Field::EsIndexGroupingPattern, self)).into_any_element()
            }
            _ => return None,
        };
        Some(element)
    }
}
