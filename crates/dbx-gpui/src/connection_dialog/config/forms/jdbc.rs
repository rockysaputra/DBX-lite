//! Generic JDBC and JDBCX (`isJdbcConnection`, CD:6181-6307; no Dremio or JDBC product profile
//! is Lite, so CD:6182-6210 never show):
//!
//! - JDBC URL (`form.connection_string`; JDBCX starts at `JDBCX_DEFAULT_URL`, `applyProfile`);
//! - JDBCX extensions: the high-privilege switch in `agent_java_options`
//!   (`lib/database/jdbcxBuiltinDriver.ts:37-49`), amber while on;
//! - User (placeholder `sa`), the generic Password and Save password rows;
//! - Driver JARs: the imported-driver select, then the manual classpath box (count badge and
//!   switch) and, when open, the paths textarea with its JAR picker (`browseJdbcDriverPaths`
//!   CD:5746-5763);
//! - Driver class, then the plugin hint with Driver Manager and docs buttons.
//!
//! The imported-driver select lists the JDBC plugin store's drivers and Maven / local bundles
//! (`jdbcDriverSelectItems` CD:1052-1093), and Driver Manager opens that store: both are a later
//! phase, so the select is drawn disabled and the button inert (docs/gpui/parity-gaps.md).
//! Typed driver paths still save (`submit.rs`, `parsedJdbcDriverPaths`).

use crate::workspace::metrics::ds;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{div, prelude::*, rgb, AnyElement, Context, FontWeight, IntoElement, Window};

use super::super::super::dialog::ConnectionDialog;
use super::super::super::widgets::{
    browse_button, form_label, form_row, icon, small_button, switch, text_input, CONTROL_RADIUS, INPUT_HEIGHT,
};
use super::super::Field;
use super::{muted_text, path_lines, textarea, top_label, FormTextarea, AMBER_500};
use crate::connections::form::JDBCX_DRIVER_PROFILE;
use crate::connections::js;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};

/// `JDBCX_HIGH_PRIVILEGE_EXTENSIONS_JAVA_OPTION` (`jdbcxBuiltinDriver.ts:6`).
pub const JDBCX_HIGH_PRIVILEGE_EXTENSIONS_JAVA_OPTION: &str = "-Ddbx.jdbcx.allowHighPrivilegeExtensions=true";
const JDBCX_HIGH_PRIVILEGE_EXTENSIONS_JAVA_OPTION_PREFIX: &str = "-Ddbx.jdbcx.allowHighPrivilegeExtensions=";
/// The docs button's URL without a JDBC product profile (CD:6299).
pub const JDBC_DOCS_URL: &str = "https://dbxio.com";

/// `jdbcxHighPrivilegeExtensionsEnabled` (`jdbcxBuiltinDriver.ts:37-43`): the last such option
/// decides.
pub fn jdbcx_high_privilege_extensions_enabled(options: &[String]) -> bool {
    options
        .iter()
        .rev()
        .map(|value| js::trim(value))
        .find(|value| value.starts_with(JDBCX_HIGH_PRIVILEGE_EXTENSIONS_JAVA_OPTION_PREFIX))
        .is_some_and(|option| option[option.find('=').map_or(0, |ix| ix + 1)..].to_lowercase() == "true")
}

/// `setJdbcxHighPrivilegeExtensionsEnabled` (`jdbcxBuiltinDriver.ts:45-49`).
pub fn set_jdbcx_high_privilege_extensions_enabled(options: &mut Vec<String>, enabled: bool) {
    options.retain(|option| !js::trim(option).starts_with(JDBCX_HIGH_PRIVILEGE_EXTENSIONS_JAVA_OPTION_PREFIX));
    if enabled {
        options.push(JDBCX_HIGH_PRIVILEGE_EXTENSIONS_JAVA_OPTION.to_string());
    }
}

/// `browseJdbcDriverPaths` merge (CD:5756-5762): the existing lines, then the new paths, each
/// once.
pub fn merge_jdbc_driver_paths(existing: &str, added: &[String]) -> String {
    let mut merged: Vec<String> = Vec::new();
    for path in path_lines(existing).map(str::to_string).chain(added.iter().cloned()) {
        if !merged.contains(&path) {
            merged.push(path);
        }
    }
    merged.join("\n")
}

impl ConnectionDialog {
    /// `jdbcManualClasspathCount` (CD:1096).
    pub fn jdbc_manual_classpath_count(&self) -> usize {
        path_lines(&self.form.jdbc_driver_paths_input).count()
    }

    /// `jdbcManualClasspathOpen`.
    pub fn jdbc_manual_classpath_open(&self) -> bool {
        self.inputs.forms.jdbc_manual_classpath_open
    }

    /// The `jdbcxHighPrivilegeExtensionsAllowed` setter (CD:2980-2986).
    pub(crate) fn set_jdbcx_high_privilege_extensions(&mut self, enabled: bool, cx: &mut Context<Self>) {
        set_jdbcx_high_privilege_extensions_enabled(&mut self.form.config.agent_java_options, enabled);
        self.reset_test_state();
        cx.notify();
    }

    /// The JDBC rows; `None` for a row the generic arms draw.
    pub(crate) fn render_jdbc_row(
        &mut self,
        row: &'static str,
        wide: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let label = |key: &str, cx: &mut Context<Self>| form_label(t(cx, key), false);
        let input = |field: Field, this: &Self| text_input(this.inputs.input(field)).w_full();
        let element = match row {
            "connection.jdbcUrl" => {
                form_row(row, wide, false, label(row, cx), input(Field::JdbcUrl, self)).into_any_element()
            }
            "connection.jdbcxExtensions"
                if self.form.config.driver_profile.as_deref() == Some(JDBCX_DRIVER_PROFILE) =>
            {
                let control = self.render_jdbcx_extensions(theme, cx);
                form_row(row, wide, true, top_label(t(cx, row)), control).into_any_element()
            }
            "connection.user" => {
                form_row(row, wide, false, label(row, cx), input(Field::JdbcUser, self)).into_any_element()
            }
            "connection.jdbcDriverPaths" => {
                let control = self.render_jdbc_driver_paths(theme, cx);
                form_row(row, wide, true, top_label(t(cx, row)), control).into_any_element()
            }
            "connection.jdbcDriverClass" => {
                form_row(row, wide, false, label(row, cx), input(Field::JdbcDriverClass, self)).into_any_element()
            }
            "hint:connection.jdbcPluginHint" => {
                let manager = small_button(
                    "connection-jdbc-driver-manager",
                    Some(IconName::FolderOpen),
                    t(cx, "toolbar.driverManager"),
                    true,
                    theme,
                );
                let docs = small_button(
                    "connection-jdbc-docs",
                    Some(IconName::ExternalLink),
                    t(cx, "connection.jdbcDocs"),
                    false,
                    theme,
                )
                .on_click(|_, _, cx| cx.open_url(JDBC_DOCS_URL));
                let control = v_flex()
                    .w_full()
                    .min_w_0()
                    .gap(ds(8.))
                    .child(muted_text(t(cx, "connection.jdbcPluginHint"), theme))
                    .child(h_flex().flex_wrap().gap(ds(8.)).child(manager).child(docs));
                form_row(row, wide, true, div(), control).into_any_element()
            }
            _ => return None,
        };
        Some(element)
    }

    /// CD:6216-6224: `flex items-start justify-between gap-4 rounded-md border px-3 py-2`,
    /// `border-amber-500/60 bg-amber-500/10` while allowed, else `bg-muted/20`.
    fn render_jdbcx_extensions(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let allowed = jdbcx_high_privilege_extensions_enabled(&self.form.config.agent_java_options);
        let this = cx.entity().downgrade();
        let toggle = switch("connection-jdbcx-high-privilege", allowed, theme, cx, move |_, cx| {
            let _ = this.update(cx, |this, cx| this.set_jdbcx_high_privilege_extensions(!allowed, cx));
        })
        .mt(ds(2.));
        h_flex()
            .debug_selector(|| "connection-jdbcx-extensions".into())
            .w_full()
            .items_start()
            .justify_between()
            .gap(ds(16.))
            .rounded(theme.radius_md)
            .border_1()
            .px(ds(12.))
            .py(ds(8.))
            .map(|box_| {
                if allowed {
                    box_.border_color(with_opacity(rgb(AMBER_500), 0.6)).bg(with_opacity(rgb(AMBER_500), 0.1))
                } else {
                    box_.border_color(theme.border).bg(with_opacity(theme.muted, 0.2))
                }
            })
            .child(
                v_flex()
                    .min_w_0()
                    .gap(ds(4.))
                    .child(
                        div()
                            .text_size(ds(14.))
                            .line_height(ds(20.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, "connection.jdbcxHighPrivilegeExtensions")),
                    )
                    .child(muted_text(t(cx, "connection.jdbcxHighPrivilegeExtensionsWarning"), theme)),
            )
            .child(toggle)
    }

    /// CD:6246-6283.
    fn render_jdbc_driver_paths(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        // The imported-driver select (gap: no plugin store yet), drawn as a disabled
        // `SelectTrigger` with its placeholder.
        let select = h_flex()
            .debug_selector(|| "connection-jdbc-driver-select".into())
            .w_full()
            .h(ds(INPUT_HEIGHT))
            .px(ds(12.))
            .gap(ds(8.))
            .justify_between()
            .rounded(ds(CONTROL_RADIUS))
            .border_1()
            .border_color(theme.input)
            .opacity(0.5)
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.muted_foreground)
            .child(div().truncate().child(t(cx, "connection.jdbcDriverSelectPlaceholder")))
            .child(icon(IconName::ChevronDown, 16., theme.muted_foreground).opacity(0.5));
        let open = self.inputs.forms.jdbc_manual_classpath_open;
        let count = self.jdbc_manual_classpath_count().to_string();
        let badge = div()
            .debug_selector(|| "connection-jdbc-classpath-count".into())
            .h(ds(20.))
            .px(ds(8.))
            .flex()
            .flex_shrink_0()
            .items_center()
            .rounded_full()
            .border_1()
            .border_color(theme.border)
            .text_color(theme.foreground)
            .text_size(ds(10.))
            .line_height(ds(14.))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .child(t_args(cx, "connection.jdbcManualClasspathCount", &[("count", &count)]));
        let this = cx.entity().downgrade();
        let toggle = switch("connection-jdbc-manual-classpath", open, theme, cx, move |_, cx| {
            let _ = this.update(cx, |this, cx| {
                this.inputs.forms.jdbc_manual_classpath_open = !open;
                cx.notify();
            });
        });
        let manual = h_flex()
            .debug_selector(|| "connection-jdbc-manual-classpath-box".into())
            .w_full()
            .justify_between()
            .gap(ds(12.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.2))
            .px(ds(12.))
            .py(ds(8.))
            .child(
                h_flex()
                    .min_w_0()
                    .gap(ds(8.))
                    .child(
                        div()
                            .truncate()
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, "connection.jdbcManualClasspath")),
                    )
                    .child(badge),
            )
            .child(toggle);
        let paths = open.then(|| {
            let this = cx.entity().downgrade();
            let browse = browse_button(
                "connection-jdbc-driver-browse",
                t(cx, "connection.jdbcDriverBrowse"),
                false,
                theme,
                move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.browse_jdbc_driver_paths(window, cx));
                },
            );
            h_flex()
                .items_start()
                .gap(ds(4.))
                .child(
                    div()
                        .debug_selector(|| "connection-jdbc-driver-paths-input".into())
                        .flex_1()
                        .min_w_0()
                        .child(textarea(self.inputs.forms.textarea(FormTextarea::JdbcDriverPaths), 48.)),
                )
                .child(browse)
        });
        v_flex().w_full().min_w_0().gap(ds(8.)).child(select).child(manual).children(paths)
    }

    /// `browseJdbcDriverPaths` (CD:5746-5763).
    pub(crate) fn browse_jdbc_driver_paths(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_files(true, window, cx, |this, paths, _| {
            this.form.jdbc_driver_paths_input = merge_jdbc_driver_paths(&this.form.jdbc_driver_paths_input, &paths);
        });
    }
}
