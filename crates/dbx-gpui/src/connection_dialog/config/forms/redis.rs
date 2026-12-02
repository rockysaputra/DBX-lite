//! Redis (CD:6769-6856): the Standalone / Sentinel / Cluster buttons (they set
//! `form.redis_connection_mode` only, the node lists are kept), Host + Port labelled by mode,
//! the sentinel rows (nodes, master, user, password, TLS) or the cluster nodes, User
//! (placeholder `default`), Password (placeholder `connection.databasePlaceholder`), the key
//! separator (`h-8 text-xs`) and the key templates (`font-mono text-xs`) with their hint.
//! Skip-verify TLS and the SCAN page size are on the TLS and Advanced tabs (Task 8).

use crate::workspace::metrics::ds;
use gpui_kit::component::input::Textarea;
use gpui_kit::component::v_flex;
use gpui_kit::{prelude::*, AnyElement, Context, SharedString};

use super::super::super::dialog::ConnectionDialog;
use super::super::super::widgets::{
    button_pair, checkbox_label, form_label, form_row, password_input, split_controls, text_input, CONTROL_RADIUS,
};
use super::super::Field;
use super::{muted_text, textarea, top_label, FormTextarea};
use crate::connections::form::RedisMode;
use crate::connections::form_rows::REDIS_HOST_ROW;
use crate::i18n::t;
use crate::theme::DbxTheme;

impl ConnectionDialog {
    /// The Redis rows; `None` for a row the generic arms draw.
    pub(crate) fn render_redis_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let label = |key: &str, cx: &mut Context<Self>| form_label(t(cx, key), false);
        let small = |key: &str, cx: &mut Context<Self>| form_label(t(cx, key), true);
        let input = |field: Field, this: &Self| text_input(this.inputs.input(field)).w_full();
        let password = |field: Field, this: &Self| password_input(this.inputs.input(field)).w_full();
        let element = match row {
            "connection.mode" => {
                let options: [(RedisMode, SharedString); 3] = [
                    (RedisMode::Standalone, t(cx, "connection.redisStandaloneMode")),
                    (RedisMode::Sentinel, t(cx, "connection.redisSentinelMode")),
                    (RedisMode::Cluster, t(cx, "connection.redisClusterMode")),
                ];
                let this = cx.entity().downgrade();
                let control = button_pair(
                    "connection-redis-mode",
                    &options,
                    &self.form.redis_mode(),
                    theme,
                    move |mode, _, cx| {
                        let mode = *mode;
                        let _ = this.update(cx, |this, cx| {
                            this.form.set_redis_mode(mode);
                            cx.notify();
                        });
                    },
                );
                form_row(row, wide, false, small(row, cx), control).into_any_element()
            }
            REDIS_HOST_ROW => {
                let key = match self.form.redis_mode() {
                    RedisMode::Sentinel => "connection.redisFirstSentinel",
                    RedisMode::Cluster => "connection.redisFirstClusterNode",
                    RedisMode::Standalone => "connection.host",
                };
                let controls = split_controls(input(Field::Host, self), input(Field::Port, self));
                form_row(row, wide, false, label(key, cx), controls).into_any_element()
            }
            "connection.redisSentinelNodes" | "connection.redisClusterNodes" => {
                let kind = if row == "connection.redisSentinelNodes" {
                    FormTextarea::RedisSentinelNodes
                } else {
                    FormTextarea::RedisClusterNodes
                };
                let area = textarea(self.inputs.forms.textarea(kind), 76.);
                form_row(row, wide, true, top_label(t(cx, row)), area).into_any_element()
            }
            "connection.redisSentinelMaster" => {
                form_row(row, wide, false, label(row, cx), input(Field::RedisSentinelMaster, self)).into_any_element()
            }
            "connection.redisSentinelUser" => {
                form_row(row, wide, false, label(row, cx), input(Field::RedisSentinelUser, self)).into_any_element()
            }
            "connection.redisSentinelPassword" => {
                form_row(row, wide, false, label(row, cx), password(Field::RedisSentinelPassword, self))
                    .into_any_element()
            }
            "connection.redisSentinelTls" => {
                // `<label class="col-span-3 inline-flex items-center gap-2">`, the box and a
                // `text-xs text-muted-foreground` hint.
                let checked = self.form.config.redis_sentinel_tls;
                let this = cx.entity().downgrade();
                let control = checkbox_label(
                    "connection-redis-sentinel-tls",
                    checked,
                    false,
                    false,
                    t(cx, "connection.redisSentinelTlsHint"),
                    theme,
                    move |_, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.form.config.redis_sentinel_tls = !checked;
                            cx.notify();
                        });
                    },
                );
                form_row(row, wide, false, small(row, cx), control).into_any_element()
            }
            "connection.user" => {
                form_row(row, wide, false, label(row, cx), input(Field::RedisUser, self)).into_any_element()
            }
            "connection.password" => {
                form_row(row, wide, false, label(row, cx), password(Field::RedisPassword, self)).into_any_element()
            }
            "connection.redisKeySeparator" => {
                let control = input(Field::RedisKeySeparator, self).text_size(ds(12.));
                form_row(row, wide, false, small(row, cx), control).into_any_element()
            }
            "connection.redisKeyTemplates" => {
                // `col-span-3 space-y-1`: the `font-mono text-xs` textarea, then the hint.
                let area = Textarea::new(self.inputs.forms.textarea(FormTextarea::RedisKeyTemplates))
                    .min_h(ds(76.))
                    .px(ds(12.))
                    .py(ds(8.))
                    .rounded(ds(CONTROL_RADIUS))
                    .text_size(ds(12.))
                    .font_family("Menlo")
                    .w_full();
                let control = v_flex()
                    .gap(ds(4.))
                    .child(area)
                    .child(muted_text(t(cx, "connection.redisKeyTemplatesHint"), theme));
                form_row(row, wide, true, top_label(t(cx, row)), control).into_any_element()
            }
            _ => return None,
        };
        Some(element)
    }
}
