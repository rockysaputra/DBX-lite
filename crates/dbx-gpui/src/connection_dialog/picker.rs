//! The database type picker, step 1 of the connection dialog (template CD:5872-5988):
//! the toolbar (view toggle, search, JDBC entry), the category nav, the icon grid or list,
//! and the footer with the selection and Next.
//!
//! - View preference: `lib/connection/connectionPickerViewPreference.ts`, setting
//!   `dbx-connection-picker-view` (`"icon"` | `"list"`, default icon).
//! - Search and categories: `filteredDbCategories` / `visibleDbCategories` (CD:2918-2958),
//!   ported in `connections::profiles`.
//! - Selected tile: `.dbx-tile-selected` (`styles/globals.css:242-251`).
//! - Classes and tokens: r2 §1.2 and §4.

use crate::workspace::metrics::{ds, ds_px_cx, rem_scale};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, AnyElement, App, ClickEvent, Context, Div, Entity, FontWeight, IntoElement, Rgba, SharedString,
    Stateful, Window,
};

use super::dialog::ConnectionDialog;
use super::widgets::{button_frame, icon, icon_button, ring_shadow, text_button, ButtonVariant, TALL_CONTROL};
use crate::connections::profiles::{self, PickerCategory, PickerOption};
use crate::database_icon::database_icon;
use crate::i18n::t;
use crate::icons::IconName;
use crate::settings::keys::Key;
use crate::settings::SettingsStore;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::with_tooltip;

/// `CONNECTION_PICKER_VIEW_STORAGE_KEY` (registered in `settings/registry.rs`).
pub const PICKER_VIEW_KEY: Key<String> = Key::new("dbx-connection-picker-view");
/// `sm:w-40`: the category nav.
pub const CATEGORY_NAV_WIDTH: f32 = 160.;
/// `sm:w-64` / `h-9`: the search box.
pub const SEARCH_WIDTH: f32 = 256.;
/// Tile `min-h-24`, icon plate `h-10 w-10`, logo `h-6 w-6`.
pub const TILE_MIN_HEIGHT: f32 = 96.;
pub const TILE_PLATE: f32 = 40.;
pub const TILE_LOGO: f32 = 24.;

/// `DbPickerView`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PickerView {
    Icon,
    List,
}

impl PickerView {
    /// `loadConnectionPickerView`: `"list"` is List, anything else Icon.
    pub fn load(cx: &App) -> PickerView {
        match cx.try_global::<SettingsStore>().map(|store| store.get(PICKER_VIEW_KEY)) {
            Some(value) if value == "list" => PickerView::List,
            _ => PickerView::Icon,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            PickerView::Icon => "icon",
            PickerView::List => "list",
        }
    }
}

/// The picker's own state (CD:771-773): view, category and the search box.
pub struct Picker {
    pub view: PickerView,
    /// `selectedDbCategory`.
    pub category: PickerCategory,
    /// `dbSearchQuery`.
    pub search: Entity<InputState>,
}

/// A stable id fragment for a category (`DbCategoryKey`).
pub fn category_key(category: PickerCategory) -> &'static str {
    match category {
        PickerCategory::Sql => "sql",
        PickerCategory::Analytics => "analytics",
        PickerCategory::Lightweight => "lightweight",
        PickerCategory::Document => "document",
        PickerCategory::Timeseries => "timeseries",
        PickerCategory::Other(key) => key,
    }
}

/// `iconTypeMap[selectedType] || selectedProfile().icon || selectedType` (CD:2970).
pub(crate) fn selected_icon_type(value: &str) -> &str {
    let mapped = profiles::picker_icon_type(value);
    if mapped != value {
        return mapped;
    }
    profiles::profile(value).map(|profile| profile.icon).filter(|icon| !icon.is_empty()).unwrap_or(value)
}

/// Tailwind breakpoints on the viewport: `grid-cols-2 sm:grid-cols-4 lg:grid-cols-5`.
fn grid_columns(viewport_width: f32) -> u16 {
    if viewport_width >= 1024. {
        5
    } else if viewport_width >= 640. {
        4
    } else {
        2
    }
}

impl ConnectionDialog {
    /// `dbSearchQuery.trim()`.
    pub(crate) fn search_query(&self, cx: &App) -> String {
        self.picker.search.read(cx).value().trim().to_string()
    }

    /// `isDbSearchActive`.
    pub(crate) fn search_active(&self, cx: &App) -> bool {
        !self.search_query(cx).is_empty()
    }

    /// `visibleDbCategories`: the search results grouped by category, else the selected
    /// category.
    pub(crate) fn visible_categories(&self, cx: &App) -> Vec<(PickerCategory, Vec<&'static PickerOption>)> {
        let query = self.search_query(cx);
        if query.is_empty() {
            return profiles::lite_categories().into_iter().filter(|(c, _)| *c == self.picker.category).collect();
        }
        profiles::picker_search(&query, &|category| t(cx, category.title_key()).to_string())
    }

    /// The category the nav marks selected: none while searching (`aria-current`).
    pub fn nav_selection(&self, cx: &App) -> Option<PickerCategory> {
        (!self.search_active(cx)).then_some(self.picker.category)
    }

    /// Whether Next is enabled: `hasDbPickerResults && selectedDbOptionIsVisible`.
    pub fn can_advance(&self, cx: &App) -> bool {
        let selected = self.form.picker_value.as_str();
        self.visible_categories(cx).iter().any(|(_, options)| options.iter().any(|option| option.value == selected))
    }

    /// The footer caption: `{connection.selectedDatabase}: {selectedProfile().label}`.
    pub fn selected_caption(&self, cx: &App) -> String {
        format!("{}: {}", t(cx, "connection.selectedDatabase"), self.form.selected_profile_label())
    }

    /// `selectDbPickerView`: shows `view` and persists it.
    pub(crate) fn set_picker_view(&mut self, view: PickerView, cx: &mut Context<Self>) {
        self.picker.view = view;
        if cx.has_global::<SettingsStore>() {
            cx.update_global::<SettingsStore, _>(|store, _| store.set(PICKER_VIEW_KEY, view.as_str().to_string()));
        }
        cx.notify();
    }

    /// `selectDbCategory` (CD:2952-2958): clears the search and keeps the selection when the
    /// category holds it, else selects the category's first option.
    pub(crate) fn select_category(&mut self, category: PickerCategory, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.category = category;
        self.picker.search.update(cx, |input, cx| input.set_value("", window, cx));
        let next = profiles::database_selection_for_category(category, &self.form.picker_value);
        if !next.is_empty() && next != self.form.picker_value {
            self.select_type(next, cx);
        }
        cx.notify();
    }

    /// Single click selects, double click selects and advances (CD:5944-5946).
    fn click_option(&mut self, value: &'static str, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.click_count() >= 2 {
            self.go_to_config(value, window, cx);
        } else {
            self.select_type(value, cx);
        }
    }

    /// The picker body and its footer.
    pub(crate) fn render_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> (AnyElement, AnyElement) {
        let theme = DbxTheme::get(cx);
        let body = v_flex().flex_1().min_h_0().gap(ds(16.)).child(self.render_toolbar(&theme, cx)).child(
            // `connection-db-picker-body min-h-0 flex flex-1 overflow-hidden sm:flex-row sm:gap-4`.
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_h_0()
                .gap(ds(16.))
                .overflow_hidden()
                .child(self.render_category_nav(&theme, window, cx))
                .child(self.render_results(&theme, window, cx)),
        );
        (body.into_any_element(), self.render_footer(&theme, cx))
    }

    /// `connection-db-picker-toolbar flex gap-3 p-0.5 sm:flex-row sm:items-center
    /// sm:justify-between`.
    fn render_toolbar(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let toggle = |view: PickerView, name: IconName, label_key: &str, cx: &mut Context<Self>| {
            let active = self.picker.view == view;
            let id = format!("picker-view-{}", view.as_str());
            let button = if active {
                // `bg-primary text-primary-foreground hover:bg-primary/90`.
                let hover = with_opacity(theme.primary, 0.9);
                button_frame(id, ButtonVariant::Default, false, theme)
                    .size(ds(28.))
                    .hover(move |style| style.bg(hover))
                    .child(icon(name, 14., theme.primary_foreground))
            } else {
                icon_button(id, name, 28., 14., ButtonVariant::Ghost, false, theme)
            };
            let button = button.on_click(cx.listener(move |this, _, _, cx| this.set_picker_view(view, cx)));
            with_tooltip(button, true, t(cx, label_key))
        };
        let toggles = h_flex()
            .debug_selector(|| "picker-view-toggle".into())
            .flex_shrink_0()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.4))
            .p(ds(2.))
            .child(toggle(PickerView::Icon, IconName::Grid3x3, "connection.iconView", cx))
            .child(toggle(PickerView::List, IconName::List, "connection.listView", cx));
        // `relative w-full sm:w-64`, Input `h-9 pl-8`, Search icon `left-2.5 h-4 w-4`.
        let search = div().debug_selector(|| "picker-search".into()).w(ds(SEARCH_WIDTH)).flex_shrink_0().child(
            Styled::h(
                Input::new(&self.picker.search).prefix(icon(IconName::Search, 16., theme.muted_foreground)),
                ds(TALL_CONTROL),
            )
            .w_full()
            .pl(ds(10.))
            .gap(ds(6.))
            .rounded(theme.radius_md),
        );
        // `Button variant="outline" class="h-9 shrink-0 gap-2"` with `DatabaseIcon db-type="jdbc" h-4 w-4`.
        let jdbc = button_frame("picker-jdbc", ButtonVariant::Outline, false, theme)
            .h(ds(TALL_CONTROL))
            .px(ds(10.))
            .gap(ds(8.))
            .child(database_icon("jdbc", ds(16.), cx))
            .child(t(cx, "connection.jdbcConnection"))
            .on_click(cx.listener(|this, _, window, cx| this.go_to_config("jdbc", window, cx)));
        h_flex()
            .debug_selector(|| "picker-toolbar".into())
            .p(ds(2.))
            .gap(ds(12.))
            .justify_between()
            .child(h_flex().gap(ds(8.)).child(toggles).child(search))
            .child(jdbc)
    }

    /// `<nav data-connection-category-nav>`: `sm:w-40 sm:flex-col sm:border-r sm:py-0.5 sm:pr-3.5
    /// px-0.5 gap-1`; buttons `rounded-[4px] px-3 py-2 text-left text-sm`.
    fn render_category_nav(&self, theme: &DbxTheme, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.nav_selection(cx);
        let buttons = profiles::lite_categories().into_iter().map(|(category, _)| {
            let key = category_key(category);
            let current = selected == Some(category);
            let muted_hover = with_opacity(theme.muted, 0.7);
            div()
                .id(SharedString::from(format!("picker-category-{key}")))
                .debug_selector(move || format!("picker-category-{key}"))
                .w_full()
                .flex_shrink_0()
                .rounded(ds(4.))
                .px(ds(12.))
                .py(ds(8.))
                .whitespace_nowrap()
                .cursor_pointer()
                .map(|button| {
                    if current {
                        button
                            .bg(with_opacity(theme.primary, 0.1))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.primary)
                    } else {
                        button.text_color(theme.muted_foreground).hover(move |style| style.bg(muted_hover))
                    }
                })
                .on_click(cx.listener(move |this, _, window, cx| this.select_category(category, window, cx)))
                .child(t(cx, category.title_key()))
        });
        v_flex()
            .id("picker-category-nav")
            .debug_selector(|| "picker-category-nav".into())
            .w(ds(CATEGORY_NAV_WIDTH))
            .flex_shrink_0()
            .gap(ds(4.))
            .overflow_y_scroll()
            .py(ds(2.))
            .pl(ds(2.))
            .pr(ds(14.))
            .border_r_1()
            .border_color(theme.border)
            .children(buttons)
    }

    /// `connection-db-picker-results min-w-0 flex-1 space-y-5 overflow-y-auto p-0.5 pr-2`.
    fn render_results(&self, theme: &DbxTheme, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let searching = self.search_active(cx);
        let categories = self.visible_categories(cx);
        let columns = grid_columns(f32::from(window.viewport_size().width) / rem_scale(cx));
        let selected = self.form.picker_value.clone();
        let has_results = categories.iter().any(|(_, options)| !options.is_empty());
        let sections: Vec<AnyElement> = categories
            .into_iter()
            .map(|(category, options)| {
                let key = category_key(category);
                let title = t(cx, category.title_key());
                let items: Vec<AnyElement> = options
                    .into_iter()
                    .map(|option| {
                        let is_selected = option.value == selected;
                        match self.picker.view {
                            PickerView::Icon => self.render_tile(option, is_selected, theme, cx),
                            PickerView::List => self.render_list_row(option, is_selected, searching, &title, theme, cx),
                        }
                    })
                    .collect();
                let options = match self.picker.view {
                    PickerView::Icon => div().grid().grid_cols(columns).gap(ds(8.)).children(items),
                    PickerView::List => div().grid().grid_cols(1).gap(ds(8.)).children(items),
                };
                v_flex()
                    .debug_selector(move || format!("picker-section-{key}"))
                    .gap(ds(8.))
                    .when(searching, |section| {
                        section.child(
                            div()
                                .debug_selector(move || format!("picker-section-heading-{key}"))
                                .font_weight(FontWeight::MEDIUM)
                                .child(title.clone()),
                        )
                    })
                    .child(options)
                    .into_any_element()
            })
            .collect();
        v_flex()
            .id("picker-results")
            .debug_selector(|| "picker-results".into())
            .flex_1()
            .min_w_0()
            .overflow_y_scroll()
            .p(ds(2.))
            .pr(ds(8.))
            .gap(ds(20.))
            .when(searching, |results| {
                results.child(
                    div()
                        .debug_selector(|| "picker-search-results".into())
                        .font_weight(FontWeight::MEDIUM)
                        .child(t(cx, "connection.searchResults")),
                )
            })
            .children(sections)
            .when(!has_results, |results| {
                // `rounded-xl border border-dashed py-12 text-center text-sm text-muted-foreground`.
                results.child(
                    div()
                        .debug_selector(|| "picker-empty".into())
                        .flex_shrink_0()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_dashed()
                        .border_color(theme.border)
                        .py(ds(48.))
                        .text_center()
                        .text_color(theme.muted_foreground)
                        .child(t(cx, "connection.noDatabaseMatches")),
                )
            })
    }

    /// Icon view tile (CD:5934-5956).
    fn render_tile(
        &self,
        option: &'static PickerOption,
        selected: bool,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = option.value;
        let primary = theme.primary;
        let plate_hover = theme.background;
        let group = SharedString::from(format!("picker-tile-{value}"));
        let tile = div()
            .id(SharedString::from(format!("picker-option-{value}")))
            .debug_selector(move || format!("picker-option-{value}"))
            .group(group.clone())
            .min_h(ds(TILE_MIN_HEIGHT))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(ds(8.))
            .rounded(ds(4.))
            .border_1()
            .p(ds(12.))
            .text_center()
            .text_color(theme.foreground)
            .cursor_pointer()
            .map(|tile| tile_state(tile, selected, primary, theme, cx))
            .on_click(cx.listener(move |this, event, window, cx| this.click_option(value, event, window, cx)))
            .child(
                // `flex h-10 w-10 items-center justify-center rounded-xl bg-muted/60
                // group-hover:bg-background`.
                div()
                    .size(ds(TILE_PLATE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius_lg)
                    .bg(with_opacity(theme.muted, 0.6))
                    .group_hover(group, move |style| style.bg(plate_hover))
                    .child(database_icon(profiles::picker_icon_type(value), ds(TILE_LOGO), cx)),
            )
            .child(
                // `flex min-h-8 max-w-full items-center justify-center`, label `line-clamp-2
                // text-sm leading-4 font-medium`.
                div().min_h(ds(32.)).max_w_full().flex().items_center().justify_center().child(
                    div()
                        .line_clamp(2)
                        .text_size(ds(14.))
                        .line_height(ds(16.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(option.label),
                ),
            );
        with_tooltip(tile, true, option.label.into()).into_any_element()
    }

    /// List view row (CD:5960-5973).
    fn render_list_row(
        &self,
        option: &'static PickerOption,
        selected: bool,
        searching: bool,
        category_title: &SharedString,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = option.value;
        let primary = theme.primary;
        div()
            .id(SharedString::from(format!("picker-option-{value}")))
            .debug_selector(move || format!("picker-option-{value}"))
            .flex()
            .items_center()
            .gap(ds(12.))
            .rounded(ds(4.))
            .border_1()
            .px(ds(12.))
            .py(ds(8.))
            .text_color(theme.foreground)
            .cursor_pointer()
            .map(|row| {
                if selected {
                    tile_state(row, true, primary, theme, cx)
                } else {
                    // `bg-background hover:border-primary/40 hover:bg-muted/40` (no shadow).
                    let hover_border = with_opacity(primary, 0.4);
                    let hover_bg = with_opacity(theme.muted, 0.4);
                    row.border_color(theme.border)
                        .bg(theme.background)
                        .hover(move |style| style.border_color(hover_border).bg(hover_bg))
                }
            })
            .on_click(cx.listener(move |this, event, window, cx| this.click_option(value, event, window, cx)))
            .child(database_icon(profiles::picker_icon_type(value), ds(20.), cx))
            .child(div().min_w_0().flex_1().truncate().font_weight(FontWeight::MEDIUM).child(option.label))
            .when(searching, |row| {
                row.child(
                    div()
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .text_color(theme.muted_foreground)
                        .child(category_title.clone()),
                )
            })
            .into_any_element()
    }

    /// `DialogFooter class="flex shrink-0 items-center gap-2"` (CD:5979-5988).
    fn render_footer(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let can_advance = self.can_advance(cx);
        let next = text_button("picker-next", t(cx, "connection.next"), ButtonVariant::Default, !can_advance, theme)
            .child(icon(IconName::ChevronRight, 16., theme.primary_foreground))
            .when(can_advance, |button| {
                button.on_click(cx.listener(|this, _, window, cx| {
                    let value = this.form.picker_value.clone();
                    this.go_to_config(&value, window, cx);
                }))
            });
        h_flex()
            .debug_selector(|| "connection-dialog-footer".into())
            .w_full()
            .flex_shrink_0()
            .gap(ds(8.))
            .p(ds(16.))
            .border_t_1()
            .border_color(theme.border)
            .bg(with_opacity(theme.muted, 0.5))
            // `rounded-b-xl` inside the frame's `overflow-hidden`: keep off the rounded corners.
            .rounded_b(theme.radius_lg - ds_px_cx(1., cx))
            .child(
                // `mr-auto flex min-w-0 items-center gap-2 text-sm text-muted-foreground`.
                h_flex()
                    .debug_selector(|| "picker-selected".into())
                    .flex_1()
                    .min_w_0()
                    .gap(ds(8.))
                    .text_color(theme.muted_foreground)
                    .child(database_icon(selected_icon_type(&self.form.picker_value), ds(16.), cx))
                    .child(div().min_w_0().truncate().child(self.selected_caption(cx))),
            )
            .child(next)
            .into_any_element()
    }
}

/// Tile border and fill: `.dbx-tile-selected` (primary border, 10 % fill, 14 % on hover, a
/// 1 px ring at 28 % in place of `shadow-sm`), else `border-border bg-background/70
/// hover:border-primary/40 hover:bg-muted/40 hover:shadow-sm`.
fn tile_state(tile: Stateful<Div>, selected: bool, primary: Rgba, theme: &DbxTheme, cx: &App) -> Stateful<Div> {
    if selected {
        let hover = with_opacity(primary, 0.14);
        tile.border_color(primary)
            .bg(with_opacity(primary, 0.1))
            .shadow(ring_shadow(with_opacity(primary, 0.28), cx))
            .hover(move |style| style.bg(hover))
    } else {
        let hover_border = with_opacity(primary, 0.4);
        let hover_bg = with_opacity(theme.muted, 0.4);
        tile.border_color(theme.border)
            .bg(with_opacity(theme.background, 0.7))
            .hover(move |style| style.border_color(hover_border).bg(hover_bg).shadow_sm())
    }
}
