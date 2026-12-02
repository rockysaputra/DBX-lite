//! The Database information row and popover (`ConnectionDialog.vue` CD:7849-7885) and the
//! state behind them (CD:3361-3425, `applySavedDatabaseInfo` CD:2040-2053).
//!
//! `visibleDatabaseInfo` is the tested info while the form still matches the tested config
//! (`connectionConfigFingerprint`), else the saved info while it matches the saved config, else
//! the configured info (`configuredDatabaseProductName` + the database), which is never empty,
//! so the row always shows. Only the first two count as "Tested".

use crate::workspace::metrics::ds;
use dbx_core::models::connection::{ConnectionConfig, DatabaseConnectionInfo};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::*, AnyElement, App, Context, FontWeight, IntoElement, SharedString};

use super::config::{bounds_probe, ConfigPopover};
use super::dialog::{ConnectionDialog, TestState};
use super::widgets::{form_label, form_row, icon, icon_button, ButtonVariant};
use crate::connections::rules::{
    configured_database_product_name, connection_config_fingerprint, database_info_copy_text, database_info_rows,
    normalize_database_connection_info,
};
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};

/// `testedConfigFingerprint` / `testedConfigId` / `testedGeneratedName` (CD:285-287) and the
/// tested `databaseInfo`.
#[derive(Clone, Debug, Default)]
pub(crate) struct TestedInfo {
    pub fingerprint: String,
    pub id: String,
    pub generated_name: String,
    pub info: Option<DatabaseConnectionInfo>,
}

/// `savedDatabaseInfo` / `savedDatabaseInfoFingerprint` / `savedConnectionConfigFingerprint`
/// (CD:288-290).
#[derive(Clone, Debug, Default)]
pub(crate) struct SavedInfo {
    pub info: Option<DatabaseConnectionInfo>,
    pub info_fingerprint: String,
    pub config_fingerprint: String,
}

/// `databaseInfoLabelKeys` (CD:3361-3373).
fn field_label_key(field: &str) -> String {
    format!("connection.databaseInfo.{field}")
}

impl ConnectionDialog {
    /// `applySavedDatabaseInfo` (CD:2040-2053), on opening a saved connection.
    pub(crate) fn apply_saved_database_info(&mut self, config: &ConnectionConfig) {
        self.saved_info = SavedInfo::default();
        let Ok(current) = self.submit_config(&config.id, &config.name) else { return };
        let fingerprint = connection_config_fingerprint(&current.config, &self.form.config.name);
        let info = config.database_info.as_ref().and_then(|info| {
            let value = serde_json::to_value(info).ok()?;
            normalize_database_connection_info(Some(&value), None, None)
        });
        self.saved_info = SavedInfo {
            info_fingerprint: if info.is_some() { fingerprint.clone() } else { String::new() },
            info,
            config_fingerprint: fingerprint,
        };
    }

    /// `visibleTestDatabaseInfo` (CD:3380-3389).
    pub(crate) fn visible_test_database_info(&self) -> Option<DatabaseConnectionInfo> {
        if !matches!(self.current_test_state(), TestState::Done { ok: true, .. }) {
            return None;
        }
        let tested = self.tested.as_ref()?;
        let info = tested.info.clone()?;
        if tested.fingerprint.is_empty() || tested.id.is_empty() {
            return None;
        }
        let current = self.submit_config(&tested.id, &tested.generated_name).ok()?;
        (connection_config_fingerprint(&current.config, &self.form.config.name) == tested.fingerprint).then_some(info)
    }

    /// `visibleSavedDatabaseInfo` (CD:3390-3398).
    pub(crate) fn visible_saved_database_info(&self) -> Option<DatabaseConnectionInfo> {
        let info = self.saved_info.info.clone()?;
        let id = self.editing_id()?;
        if self.saved_info.info_fingerprint.is_empty() {
            return None;
        }
        let current = self.submit_config(id, &self.form.config.name).ok()?;
        (connection_config_fingerprint(&current.config, &self.form.config.name) == self.saved_info.info_fingerprint)
            .then_some(info)
    }

    /// `configuredDatabaseInfo` (CD:3399-3405).
    fn configured_database_info(&self) -> Option<DatabaseConnectionInfo> {
        let product = configured_database_product_name(&self.form.config);
        normalize_database_connection_info(None, Some(&product), self.form.config.database.as_deref())
    }

    /// `visibleDatabaseInfo` and `databaseInfoVerified` (CD:3406-3407).
    pub fn visible_database_info(&self) -> (Option<DatabaseConnectionInfo>, bool) {
        if let Some(info) = self.visible_test_database_info().or_else(|| self.visible_saved_database_info()) {
            return (Some(info), true);
        }
        (self.configured_database_info(), false)
    }

    /// `databaseInfoDisplayRows` (CD:3410-3418): label and display value of each filled field.
    pub fn database_info_display_rows(&self, cx: &App) -> Vec<(&'static str, SharedString, String)> {
        let Some(info) = self.visible_database_info().0 else { return Vec::new() };
        database_info_rows(&info)
            .into_iter()
            .map(|(key, value)| {
                let display = if key.ends_with("IdentifierCase") {
                    t(cx, &format!("connection.databaseInfo.identifierCase.{value}")).to_string()
                } else {
                    value
                };
                (key, t(cx, &field_label_key(key)), display)
            })
            .collect()
    }

    /// `databaseInfoCompactLabel` (CD:3419-3425).
    pub fn database_info_compact_label(&self, cx: &App) -> String {
        self.database_info_display_rows(cx)
            .into_iter()
            .filter(|(key, _, _)| matches!(*key, "productName" | "productVersion" | "currentDatabase"))
            .take(3)
            .map(|(_, _, value)| value)
            .collect::<Vec<_>>()
            .join(" · ")
    }

    /// `databaseInfoStatusLabel` (CD:3408).
    pub fn database_info_status(&self, cx: &App) -> SharedString {
        let key = if self.visible_database_info().1 {
            "connection.databaseInfo.sourceTested"
        } else {
            "connection.databaseInfo.sourceConfigured"
        };
        t(cx, key)
    }

    /// `copyDatabaseInfo` (CD:4957-4966).
    fn copy_database_info(&mut self, cx: &mut Context<Self>) {
        let Some(info) = self.visible_database_info().0 else { return };
        let label = |field: &str| t(cx, &field_label_key(field)).to_string();
        let case = |value: &str| t(cx, &format!("connection.databaseInfo.identifierCase.{value}")).to_string();
        let text = database_info_copy_text(&info, &label, &case);
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        super::footer::toast(t(cx, "grid.copied"), 2000, cx);
    }

    /// CD:7849-7863: the row and its trigger (`col-span-3 flex h-9 min-w-0 items-center gap-2
    /// rounded-md border bg-muted/20 px-2.5 text-left text-xs hover:bg-muted/40`).
    pub(crate) fn render_database_info_row(
        &mut self,
        wide: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let compact = self.database_info_compact_label(cx);
        let hover = with_opacity(theme.muted, 0.4);
        let anchor = self.popover_anchors.database_info.clone();
        let trigger = h_flex()
            .id("connection-database-info")
            .debug_selector(|| "connection-database-info".into())
            .relative()
            .w_full()
            .h(ds(36.))
            .min_w_0()
            .gap(ds(8.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .px(ds(10.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(icon(IconName::Database, 14., theme.muted_foreground))
            .child(
                div()
                    .debug_selector(|| "connection-database-info-status".into())
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(theme.background)
                    .px(ds(6.))
                    .py(ds(2.))
                    .text_size(ds(11.))
                    .line_height(ds(16.))
                    .text_color(theme.muted_foreground)
                    .child(self.database_info_status(cx)),
            )
            .child(div().min_w_0().flex_1().truncate().text_color(theme.muted_foreground).child(compact.clone()))
            .child(bounds_probe(&anchor))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_popover(ConfigPopover::DatabaseInfo, window, cx)));
        let trigger = crate::workspace::with_tooltip(trigger, !compact.is_empty(), compact.into());
        form_row(
            "connection.databaseInfo.title",
            wide,
            false,
            form_label(t(cx, "connection.databaseInfo.title"), false),
            trigger,
        )
    }

    /// CD:7864-7883: `w-[360px] gap-3 p-3`, the header with the Copy button, then the `dl`
    /// (`grid-cols-[minmax(7.5rem,auto)_minmax(0,1fr)] gap-x-4 gap-y-2 text-xs`).
    pub(crate) fn render_database_info_popover(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let verified = self.visible_database_info().1;
        let description = t(
            cx,
            if verified {
                "connection.databaseInfo.testedDescription"
            } else {
                "connection.databaseInfo.configuredDescription"
            },
        );
        let copy =
            icon_button("connection-database-info-copy", IconName::Copy, 28., 14., ButtonVariant::Ghost, false, theme)
                .on_click(cx.listener(|this, _, _, cx| this.copy_database_info(cx)));
        let copy = crate::workspace::with_tooltip(copy, true, t(cx, "connection.databaseInfo.copy"));
        let rows = self.database_info_display_rows(cx);
        let labels = rows.iter().map(|(key, label, _)| {
            let key = *key;
            div()
                .debug_selector(move || format!("connection-database-info-label-{key}"))
                .text_color(theme.muted_foreground)
                .child(label.clone())
        });
        let values = rows.iter().map(|(key, _, value)| {
            let key = *key;
            div()
                .debug_selector(move || format!("connection-database-info-value-{key}"))
                .w_full()
                .text_right()
                .font_weight(FontWeight::MEDIUM)
                .child(value.clone())
        });
        v_flex()
            .debug_selector(|| "connection-database-info-popover".into())
            .w(ds(360.))
            .p(ds(12.))
            .child(
                h_flex()
                    .items_start()
                    .justify_between()
                    .gap(ds(12.))
                    .min_w_0()
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .gap(ds(8.))
                                    .child(icon(IconName::Database, 16., theme.muted_foreground))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(ds(14.))
                                            .line_height(ds(20.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(t(cx, "connection.databaseInfo.title")),
                                    ),
                            )
                            .child(
                                div()
                                    .mt(ds(4.))
                                    .text_size(ds(12.))
                                    .line_height(ds(16.))
                                    .text_color(theme.muted_foreground)
                                    .child(description),
                            ),
                    )
                    .child(copy),
            )
            .child(
                // The `dl` grid as two columns: the label column is at least 7.5rem and as wide
                // as its longest label, the value column takes the rest.
                h_flex()
                    .debug_selector(|| "connection-database-info-rows".into())
                    .items_start()
                    .mt(ds(12.))
                    .gap(ds(16.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .child(v_flex().flex_shrink_0().min_w(ds(120.)).gap(ds(8.)).children(labels))
                    .child(v_flex().flex_1().min_w_0().gap(ds(8.)).children(values)),
            )
            .into_any_element()
    }
}
