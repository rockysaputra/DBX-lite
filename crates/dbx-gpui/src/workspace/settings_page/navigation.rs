//! The Navigation section, `EditorSettingsDialog.vue:6323-6739` (21 controls, the order of
//! `settings::fields::NAVIGATION_FIELDS`). Every control edits the page's draft through the
//! shared widgets in [`super::form`]; Apply writes it.
//!
//! The choice cards of `dataTabReuseMode` and `sidebarObjectDisplay` show their description in a
//! tooltip behind a `CircleHelp` icon (`SD:6365-6470`), the others under the title.

use crate::workspace::metrics::ds_px;
use gpui_kit::component::{h_flex, v_flex};
use serde_json::Value;

use super::appearance::hint;
use super::form::{form_block, form_row, help_tooltip, NumberOptions, NumberParse, RowHelp};
use super::*;
use crate::settings::fields::{field, FieldSpec, SettingsStoreKind};
use crate::settings::normalize::{copy_separator_label, COPY_SEPARATOR_OPTIONS};

/// Tailwind `sm` (640 px viewport).
pub(super) const SM_BREAKPOINT: f32 = 640.;
/// Tailwind `md` (768 px viewport).
pub(super) const MD_BREAKPOINT: f32 = 768.;

/// The spec of a field id (`settings::fields`).
pub(super) fn spec(id: &str) -> FieldSpec {
    *field(id).unwrap_or_else(|| panic!("unknown settings field {id}"))
}

/// `settings-item rounded-md border bg-muted/20 px-3 py-2` (the caller sets the flow).
pub(super) fn item_chrome(item: Div, theme: &DbxTheme) -> Div {
    item.rounded(theme.radius_md).border_1().border_color(theme.border).bg(with_opacity(theme.muted, 0.2)).px_3().py_2()
}

/// A `settings-item space-y-2` card: the label (with its help), then `control`, then `below`.
pub(super) fn item_block(
    id: &str,
    title: SharedString,
    help: Option<SharedString>,
    control: impl IntoElement,
    below: Option<SharedString>,
    theme: &DbxTheme,
) -> Div {
    let head = h_flex()
        .gap_2()
        .child(label(title))
        .children(help.map(|text| help_tooltip(SharedString::from(format!("{id}-help")), text, theme)));
    item_chrome(v_flex().gap_2(), theme).child(head).child(control).children(below.map(|text| hint(text, theme)))
}

impl SettingsPage {
    /// Choice cards whose descriptions sit in a tooltip: `(value, title key, description key)`;
    /// `columns` per row.
    #[allow(clippy::too_many_arguments)]
    fn tooltip_cards(
        &self,
        id: &'static str,
        store: SettingsStoreKind,
        key: &'static str,
        options: &[(&'static str, &'static str, &'static str)],
        columns: usize,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let current = self.draft.get(store, key);
        let cards: Vec<_> = options
            .iter()
            .map(|(value, title_key, description_key)| {
                let value = *value;
                let selected = current.as_str() == Some(value);
                let selector = SharedString::from(format!("{id}-{value}"));
                let card = div()
                    .id(selector.clone())
                    .debug_selector(move || selector.to_string())
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .p_3()
                    .rounded(theme.radius_md)
                    .border_1()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.draft_mut(cx).set(store, key, Value::from(value));
                    }))
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_2()
                            .child(text_sm(div()).min_w_0().font_weight(FontWeight::MEDIUM).child(t(cx, title_key)))
                            .child(help_tooltip(
                                SharedString::from(format!("{id}-{value}-help")),
                                t(cx, description_key),
                                theme,
                            )),
                    );
                choice_chrome(card, selected, true, theme)
            })
            .collect();
        let mut grid = v_flex().id(id).debug_selector(move || id.into()).gap_2();
        let mut cards = cards.into_iter().peekable();
        let columns = columns.max(1);
        while cards.peek().is_some() {
            grid = grid.child(h_flex().items_stretch().gap_2().children(cards.by_ref().take(columns)));
        }
        div().child(grid)
    }

    /// A switch row with a `HelpTooltip` (`flex items-center gap-2` label).
    fn tooltip_switch_row(&self, id: &str, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let spec = spec(id);
        let help = RowHelp::Tooltip(t(cx, spec.help_key.unwrap_or_default()));
        self.form_switch_row(&spec, help, theme, cx)
    }

    /// A switch row with the description under the label (`space-y-1`).
    fn described_switch_row(&self, id: &str, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let spec = spec(id);
        let help = RowHelp::Below(t(cx, spec.help_key.unwrap_or_default()));
        self.form_switch_row(&spec, help, theme, cx)
    }

    /// `Switch` over `clickTableNavigationTarget`: on is `ddl`, off `data` (`SD:6505`).
    fn click_table_navigation_row(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let spec = spec("settings-click-table-navigation-target");
        let on = self.draft.get(spec.store, spec.key).as_str() == Some("ddl");
        let control = div()
            .id(spec.id)
            .debug_selector(|| "settings-click-table-navigation-target".into())
            .flex_shrink_0()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.draft_mut(cx).set(
                    SettingsStoreKind::Editor,
                    "clickTableNavigationTarget",
                    Value::from(if on { "data" } else { "ddl" }),
                );
            }))
            .child(super::appearance::switch(on, theme));
        form_row(
            spec.id,
            t(cx, spec.label_key),
            RowHelp::Below(t(cx, spec.help_key.unwrap_or_default())),
            control,
            theme,
        )
    }

    /// An integer row (`Input type="number" class="w-24 text-right"`, `parseInt` handler).
    fn int_row(
        &mut self,
        id: &str,
        min: f64,
        max: f64,
        step: f64,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Div {
        let spec = spec(id);
        let options = NumberOptions { parse: NumberParse::Int, ..NumberOptions::new(min, max, step) };
        let control = self.form_number(spec.id, spec.store, spec.key, options, window, cx);
        form_row(
            spec.id,
            t(cx, spec.label_key),
            RowHelp::Below(t(cx, spec.help_key.unwrap_or_default())),
            control,
            theme,
        )
    }

    /// The Navigation tab.
    pub(super) fn render_navigation(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let width = window.viewport_size().width;
        let sm = width >= ds_px(SM_BREAKPOINT, window);
        let md = width >= ds_px(MD_BREAKPOINT, window);
        let editor = SettingsStoreKind::Editor;

        let activation = spec("settings-sidebar-activation");
        let activation = form_block(
            activation.id,
            t(cx, activation.label_key),
            RowHelp::None,
            self.form_cards(
                activation.id,
                editor,
                activation.key,
                &[
                    ("single", "settings.sidebarActivationSingle", Some("settings.sidebarActivationSingleDescription")),
                    ("double", "settings.sidebarActivationDouble", Some("settings.sidebarActivationDoubleDescription")),
                ],
                2,
                theme,
                cx,
            ),
            theme,
        );
        let browse = self.tooltip_switch_row("settings-sidebar-browse-objects-on-database-activation", theme, cx);

        let reuse = spec("settings-data-tab-reuse-mode");
        let reuse = form_block(
            reuse.id,
            t(cx, reuse.label_key),
            RowHelp::Tooltip(t(cx, reuse.help_key.unwrap_or_default())),
            self.tooltip_cards(
                reuse.id,
                editor,
                reuse.key,
                &[
                    ("always-new", "settings.dataTabReuseAlwaysNew", "settings.dataTabReuseAlwaysNewDescription"),
                    ("same-table", "settings.dataTabReuseSameTable", "settings.dataTabReuseSameTableDescription"),
                    ("active-tab", "settings.dataTabReuseActiveTab", "settings.dataTabReuseActiveTabDescription"),
                ],
                if sm { 3 } else { 1 },
                theme,
                cx,
            ),
            theme,
        );
        let next_to_active = self.tooltip_switch_row("settings-open-data-tabs-next-to-active", theme, cx);

        let display = spec("settings-sidebar-object-display");
        let display = form_block(
            display.id,
            t(cx, display.label_key),
            RowHelp::None,
            self.tooltip_cards(
                display.id,
                editor,
                display.key,
                &[
                    (
                        "grouped",
                        "settings.sidebarObjectDisplayGrouped",
                        "settings.sidebarObjectDisplayGroupedDescription",
                    ),
                    ("simple", "settings.sidebarObjectDisplaySimple", "settings.sidebarObjectDisplaySimpleDescription"),
                ],
                2,
                theme,
                cx,
            ),
            theme,
        );

        let routine = spec("settings-routine-source-open-mode");
        let routine = form_block(
            routine.id,
            t(cx, routine.label_key),
            RowHelp::Tooltip(t(cx, routine.help_key.unwrap_or_default())),
            self.form_cards(
                routine.id,
                editor,
                routine.key,
                &[
                    (
                        "query-tab",
                        "settings.routineSourceOpenModeQueryTab",
                        Some("settings.routineSourceOpenModeQueryTabDescription"),
                    ),
                    (
                        "dialog",
                        "settings.routineSourceOpenModeDialog",
                        Some("settings.routineSourceOpenModeDialogDescription"),
                    ),
                ],
                2,
                theme,
                cx,
            ),
            theme,
        );

        // `grid gap-3 md:grid-cols-2`.
        let click_table = self.click_table_navigation_row(theme, cx);
        let prefill = self.described_switch_row("settings-prefill-new-query-with-select", theme, cx);
        let pair = if md {
            h_flex().items_stretch().gap_3().child(click_table.flex_1().min_w_0()).child(prefill.flex_1().min_w_0())
        } else {
            v_flex().gap_3().child(click_table).child(prefill)
        };

        let table_search = self.tooltip_switch_row("settings-sidebar-table-search-enabled", theme, cx);
        let auto_select = self.tooltip_switch_row("settings-auto-select-active-sidebar-node", theme, cx);

        let restore = spec("settings-open-tabs-restore-mode");
        let restore_select = self.form_select(
            restore.id,
            editor,
            restore.key,
            vec![
                (Value::from("all"), t(cx, "settings.openTabsRestoreModeAll")),
                (Value::from("pinned"), t(cx, "settings.openTabsRestoreModePinned")),
                (Value::from("none"), t(cx, "settings.openTabsRestoreModeNone")),
            ],
            None,
            theme,
            cx,
        );
        let restore = item_block(
            restore.id,
            t(cx, restore.label_key),
            Some(t(cx, restore.help_key.unwrap_or_default())),
            restore_select,
            None,
            theme,
        );

        let disconnect = spec("settings-disconnect-tab-handling-mode");
        let disconnect_select = self.form_select(
            disconnect.id,
            editor,
            disconnect.key,
            vec![
                (Value::from("close-tabs"), t(cx, "settings.disconnectTabHandlingModeCloseTabs")),
                (
                    Value::from("keep-tabs-clear-results"),
                    t(cx, "settings.disconnectTabHandlingModeKeepTabsClearResults"),
                ),
                (Value::from("keep-tabs-keep-results"), t(cx, "settings.disconnectTabHandlingModeKeepTabsKeepResults")),
            ],
            None,
            theme,
            cx,
        );
        // `disconnectTabHandlingModeDescriptionKey`.
        let disconnect_description = match self.draft.get(disconnect.store, disconnect.key).as_str() {
            Some("keep-tabs-clear-results") => "settings.disconnectTabHandlingModeKeepTabsClearResultsDescription",
            Some("keep-tabs-keep-results") => "settings.disconnectTabHandlingModeKeepTabsKeepResultsDescription",
            _ => "settings.disconnectTabHandlingModeCloseTabsDescription",
        };
        let disconnect = item_block(
            disconnect.id,
            t(cx, disconnect.label_key),
            Some(t(cx, disconnect.help_key.unwrap_or_default())),
            disconnect_select,
            Some(t(cx, disconnect_description)),
            theme,
        );

        let info = spec("settings-sidebar-object-info-mode");
        let info_select = self.form_select(
            info.id,
            editor,
            info.key,
            vec![
                (Value::from("comment-inline"), t(cx, "settings.sidebarObjectInfoModeCommentInline")),
                (Value::from("comment-aligned"), t(cx, "settings.sidebarObjectInfoModeCommentAligned")),
                (Value::from("comment-right"), t(cx, "settings.sidebarObjectInfoModeCommentRight")),
                (Value::from("size"), t(cx, "settings.sidebarObjectInfoModeSize")),
                (Value::from("hidden"), t(cx, "settings.sidebarObjectInfoModeHidden")),
            ],
            None,
            theme,
            cx,
        );
        let info = item_block(
            info.id,
            t(cx, info.label_key),
            Some(t(cx, info.help_key.unwrap_or_default())),
            info_select,
            None,
            theme,
        );

        let horizontal = self.tooltip_switch_row("settings-sidebar-allow-horizontal-scroll", theme, cx);
        let tooltips = self.tooltip_switch_row("settings-sidebar-show-tooltips", theme, cx);
        let indent = self.int_row("settings-sidebar-indent", 4., 32., 2., window, theme, cx);
        let font_size = self.int_row("settings-sidebar-font-size", 9., 24., 1., window, theme, cx);

        let prefixes = spec("settings-sidebar-hidden-table-prefixes");
        let prefixes_input = self.form_lines(
            prefixes.id,
            editor,
            prefixes.key,
            Some(t(cx, "settings.sidebarHiddenTablePrefixesPlaceholder")),
            window,
            cx,
        );
        let prefixes = form_block(
            prefixes.id,
            t(cx, prefixes.label_key),
            RowHelp::Below(t(cx, prefixes.help_key.unwrap_or_default())),
            prefixes_input,
            theme,
        );

        let separator = spec("settings-sidebar-copy-table-name-separator");
        let separator_select = self.form_select(
            separator.id,
            editor,
            separator.key,
            COPY_SEPARATOR_OPTIONS
                .iter()
                .map(|option| (Value::from(*option), SharedString::from(copy_separator_label(option))))
                .collect(),
            Some(176.),
            theme,
            cx,
        );
        let separator = form_row(
            separator.id,
            t(cx, separator.label_key),
            RowHelp::Below(t(cx, separator.help_key.unwrap_or_default())),
            separator_select,
            theme,
        );
        let include_schema = self.described_switch_row("settings-sidebar-copy-table-name-include-schema", theme, cx);
        let page_size = self.int_row("settings-sidebar-table-page-size", 100., 10000., 100., window, theme, cx);

        Self::form_section("settings-navigation")
            .child(activation)
            .child(browse)
            .child(reuse)
            .child(next_to_active)
            .child(display)
            .child(routine)
            .child(pair)
            .child(table_search)
            .child(auto_select)
            .child(restore)
            .child(disconnect)
            .child(info)
            .child(horizontal)
            .child(tooltips)
            .child(indent)
            .child(font_size)
            .child(prefixes)
            .child(separator)
            .child(include_schema)
            .child(page_size)
    }
}
