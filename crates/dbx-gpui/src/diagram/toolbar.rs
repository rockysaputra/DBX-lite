//! The diagram toolbar (`DiagramToolbar.vue`, `DT:92-226`; plan P4.5 Task 5), left to right: the connection
//! select, the database select, the schema multi-select (schema-aware connections only), the search box with
//! its clear button, the two mode buttons, New table, Sync to database, Model Relationships, Layers, Auto
//! Layout, Copy SQL, the Related / All Tables scope button, the count badges, Export, Refresh, Zoom out, Zoom
//! in and Fullscreen.
//!
//! The P4.6 buttons (Engineering ER, New table, Sync to database, Model Relationships, Auto Layout) are drawn
//! disabled (R4): the drawing is Vue's, nothing is wired.

use gpui_kit::component::h_flex;
use gpui_kit::{canvas, div, prelude::*, AnyElement, Context, FontWeight, SharedString, Stateful, Window};

use super::dialog::DiagramDialog;
use crate::connection_dialog::widgets::{button_frame, icon, text_input, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::result_pane::spinner;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// `SelectTrigger class="h-8 w-48"` (the connection select).
const CONNECTION_WIDTH: f32 = 192.;

/// `Button variant="outline" size="sm" class="h-8 px-2 text-xs"`; `active` is `bg-primary/10 border-primary
/// text-primary`.
fn outline_button(id: &'static str, active: bool, disabled: bool, theme: &DbxTheme) -> Stateful<gpui_kit::Div> {
    let button = button_frame(id, ButtonVariant::Outline, disabled, theme)
        .h(ds(32.))
        .px(ds(8.))
        .gap(ds(4.))
        .text_size(ds(12.))
        .line_height(ds(16.));
    if active {
        button.bg(with_opacity(theme.primary, 0.1)).border_color(theme.primary).text_color(theme.primary)
    } else {
        button
    }
}

/// `Button variant="ghost" size="icon" class="h-8 w-8"`.
fn icon_button(id: &'static str, name: IconName, disabled: bool, theme: &DbxTheme) -> Stateful<gpui_kit::Div> {
    button_frame(id, ButtonVariant::Ghost, disabled, theme).size(ds(32.)).child(icon(name, 16., theme.foreground))
}

/// `Badge variant="secondary|outline" class="h-6 shrink-0"`.
fn badge(id: &'static str, text: SharedString, outline: bool, theme: &DbxTheme) -> impl IntoElement {
    div()
        .debug_selector(move || id.to_string())
        .flex_shrink_0()
        .h(ds(24.))
        .px(ds(8.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(if outline { theme.border } else { gpui_kit::rgba(0x00000000) })
        .bg(if outline { gpui_kit::rgba(0x00000000) } else { theme.secondary })
        .text_color(if outline { theme.foreground } else { theme.secondary_foreground })
        .text_size(ds(12.))
        .line_height(ds(16.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .child(text)
}

impl DiagramDialog {
    /// Whether the toolbar button `id` (its debug selector) is enabled: the one place the rules live (`DT:92-226`).
    /// The P4.6 buttons (R4) are never enabled; ids this toolbar does not disable answer `true`.
    pub fn toolbar_enabled(&self, id: &str) -> bool {
        match id {
            "diagram-create-table"
            | "diagram-sync"
            | "diagram-model-relationships"
            | "diagram-auto-layout"
            | "diagram-mode-engineering" => false,
            "diagram-layers" => self.diagram_ready(),
            "diagram-copy-sql" => !self.join_sql().trim().is_empty(),
            "diagram-export" => !(self.is_loading() || self.tables_count() == 0),
            "diagram-refresh" => self.diagram_ready() && !self.is_loading(),
            "diagram-zoom-in" | "diagram-zoom-out" => self.tables_count() > 0,
            _ => true,
        }
    }

    pub(super) fn render_toolbar(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let loading = self.is_loading();
        let tables_count = self.tables_count();
        let relationships_count = self.relationships_count();
        let custom_count = self.custom_relationship_count();
        let join_blank = !self.toolbar_enabled("diagram-copy-sql");
        let weak = cx.entity().downgrade();

        // The search box (`DT:124-130`): `relative min-w-40 flex-1`, `Search` at `left-2`, `h-8 pl-7 pr-9 text-xs`.
        let has_search = !self.search_text().is_empty();
        let search = div()
            .relative()
            .min_w(ds(160.))
            .flex_1()
            .child(div().absolute().left(ds(8.)).top_0().bottom_0().flex().items_center().child(icon(
                IconName::Search,
                14.,
                theme.muted_foreground,
            )))
            .child(div().debug_selector(|| "diagram-search".into()).w_full().child(
                gpui_kit::Styled::h(text_input(&self.search_input), ds(32.)).pl(ds(28.)).pr(ds(36.)).text_size(ds(12.)),
            ))
            .children(has_search.then(|| {
                let weak = weak.clone();
                div()
                    .id("diagram-search-clear")
                    .debug_selector(|| "diagram-search-clear".into())
                    .absolute()
                    .right(ds(8.))
                    .top(ds(8.))
                    .size(ds(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .cursor_pointer()
                    .bg(with_opacity(theme.muted_foreground, 0.2))
                    .hover(|style| style.bg(with_opacity(theme.muted_foreground, 0.4)))
                    .child(icon(IconName::X, 12., theme.muted_foreground))
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |dialog, cx| dialog.set_search("", cx));
                    })
            }));

        // The mode buttons (`DT:132-141`): Table View is the only mode (R4).
        let modes = h_flex()
            .flex_shrink_0()
            .h(ds(32.))
            .items_center()
            .overflow_hidden()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                button_frame("diagram-mode-table", ButtonVariant::Ghost, false, &theme)
                    .h(ds(32.))
                    .px(ds(8.))
                    .rounded_none()
                    .border_0()
                    .bg(theme.accent)
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .child(div().mr(ds(4.)).child(icon(IconName::Table2, 14., theme.foreground)))
                    .child(t(cx, "diagram.tableMode")),
            )
            .child(
                button_frame(
                    "diagram-mode-engineering",
                    ButtonVariant::Ghost,
                    !self.toolbar_enabled("diagram-mode-engineering"),
                    &theme,
                )
                .h(ds(32.))
                .px(ds(8.))
                .rounded_none()
                .border_0()
                .border_l_1()
                .border_color(theme.border)
                .text_size(ds(12.))
                .line_height(ds(16.))
                .child(div().mr(ds(4.)).child(icon(IconName::Network, 14., theme.foreground)))
                .child(t(cx, "diagram.engineeringMode")),
            );

        let disabled_button = |id: &'static str, name: IconName, key: &str| {
            outline_button(id, false, !self.toolbar_enabled(id), &theme)
                .child(icon(name, 14., theme.foreground))
                .child(t(cx, key))
        };

        let layers_button = {
            let weak = weak.clone();
            outline_button("diagram-layers", self.show_layers_panel(), !self.toolbar_enabled("diagram-layers"), &theme)
                .child(icon(
                    IconName::LayoutGrid,
                    14.,
                    if self.show_layers_panel() { theme.primary } else { theme.foreground },
                ))
                .child(t(cx, "diagram.layers"))
                .when(self.toolbar_enabled("diagram-layers"), |button| {
                    button.on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |dialog, cx| dialog.toggle_layers_panel(cx));
                    })
                })
        };

        let copy_button = {
            let weak = weak.clone();
            outline_button("diagram-copy-sql", false, join_blank, &theme)
                .child(icon(IconName::Copy, 14., theme.foreground))
                .child(t(cx, "diagram.copyJoinSql"))
                .when(!join_blank, |button| {
                    button.on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |dialog, cx| dialog.copy_join_sql(cx));
                    })
                })
        };

        let scope_button = (self.has_focus_table() && tables_count > 0).then(|| {
            let weak = weak.clone();
            let key = if self.show_all_tables() { "diagram.relatedTables" } else { "diagram.allTables" };
            outline_button("diagram-scope", false, false, &theme).child(t(cx, key)).on_click(move |_, _, cx| {
                let _ = weak.update(cx, |dialog, cx| dialog.toggle_show_all_tables(cx));
            })
        });

        let export_disabled = !self.toolbar_enabled("diagram-export");
        let export_bounds = self.export_trigger_bounds.clone();
        let export_button = {
            let weak = weak.clone();
            icon_button("diagram-export", IconName::Download, export_disabled, &theme)
                .relative()
                .child(
                    canvas(move |bounds, _, _| export_bounds.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
                .when(!export_disabled, |button| {
                    button.on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |dialog, cx| dialog.toggle_export_menu(cx));
                    })
                })
        };

        let refresh_disabled = !self.toolbar_enabled("diagram-refresh");
        let refresh_button = {
            let weak = weak.clone();
            let face: AnyElement = if loading {
                spinner("diagram-refresh-spinner", 16., theme.foreground).into_any_element()
            } else {
                icon(IconName::RefreshCw, 16., theme.foreground).into_any_element()
            };
            button_frame("diagram-refresh", ButtonVariant::Ghost, refresh_disabled, &theme)
                .size(ds(32.))
                .child(face)
                .when(!refresh_disabled, |button| {
                    button.on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |dialog, cx| dialog.request_refresh(cx));
                    })
                })
        };

        let zoom_disabled = !self.toolbar_enabled("diagram-zoom-in");
        let zoom_out = {
            let canvas = self.canvas().clone();
            icon_button("diagram-zoom-out", IconName::ZoomOut, zoom_disabled, &theme).when(!zoom_disabled, |button| {
                button.on_click(move |_, _, cx| canvas.update(cx, |canvas, cx| canvas.zoom_out(cx)))
            })
        };
        let zoom_in = {
            let canvas = self.canvas().clone();
            icon_button("diagram-zoom-in", IconName::ZoomIn, zoom_disabled, &theme).when(!zoom_disabled, |button| {
                button.on_click(move |_, _, cx| canvas.update(cx, |canvas, cx| canvas.zoom_in(cx)))
            })
        };
        let fullscreen = {
            let weak = weak.clone();
            let name = if self.is_fullscreen() { IconName::Minimize2 } else { IconName::Maximize2 };
            icon_button("diagram-fullscreen", name, false, &theme).on_click(move |_, window, cx| {
                let _ = weak.update(cx, |dialog, cx| dialog.toggle_fullscreen(window, cx));
            })
        };

        let mut row = h_flex()
            .id("diagram-toolbar")
            .debug_selector(|| "diagram-toolbar".into())
            .flex_shrink_0()
            .items_center()
            .gap(ds(8.))
            .px(ds(12.))
            .py(ds(8.))
            .border_b_1()
            .border_color(theme.border)
            .overflow_x_scroll()
            .child(div().flex_shrink_0().w(ds(CONNECTION_WIDTH)).child(self.connection_select.clone()))
            .child(
                div()
                    .debug_selector(|| "diagram-database-field".into())
                    .flex_shrink_0()
                    .child(self.database_select.clone()),
            );
        if self.is_schema_aware_selected() {
            row = row.child(self.schema_select.clone());
        }
        row.child(search)
            .child(modes)
            .child(disabled_button("diagram-create-table", IconName::Plus, "diagram.createTable"))
            .child(disabled_button("diagram-sync", IconName::Upload, "diagram.syncToDatabase"))
            .child(disabled_button("diagram-model-relationships", IconName::Link2, "diagram.modelRelationships"))
            .child(layers_button)
            .child(disabled_button("diagram-auto-layout", IconName::LayoutGrid, "diagram.autoLayout"))
            .child(copy_button)
            .children(scope_button)
            .child(badge(
                "diagram-tables-count",
                t_args(cx, "diagram.tablesCount", &[("count", &tables_count.to_string())]),
                false,
                &theme,
            ))
            .child(badge(
                "diagram-relationships-count",
                t_args(cx, "diagram.relationshipsCount", &[("count", &relationships_count.to_string())]),
                false,
                &theme,
            ))
            .children((custom_count > 0).then(|| {
                badge(
                    "diagram-custom-count",
                    t_args(cx, "diagram.customRelationshipsCount", &[("count", &custom_count.to_string())]),
                    true,
                    &theme,
                )
            }))
            .child(export_button)
            .child(refresh_button)
            .child(zoom_out)
            .child(zoom_in)
            .child(fullscreen)
            .into_any_element()
    }
}
