//! The History panel's filter block (`QueryHistory.vue:458-596`): the kind chips, the search box with
//! the time-range and scope popovers, and the active-filter chips.
//!
//! Every change goes through [`HistoryPanel::schedule_search`] (250 ms debounce). The time-range
//! popover keeps a draft that Apply commits; the scope popover edits the filters live, as in Vue.
//! Vue's date fields open the browser's native date picker; here they are text fields that take
//! `yyyy/mm/dd` (see `docs/gpui/parity-gaps.md`, "Right panels").

use crate::workspace::metrics::{ds, ds_px};
use dbx_core::history::{HistoryConnectionFilter, HistoryDatabaseFilter};
use gpui_kit::component::input::Input;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, px, Anchor, AnyElement, Context, Entity, FontWeight, MouseDownEvent,
    SharedString, Stateful, Window,
};

use super::model::{current_connection_option, visible_connection_options, visible_database_options, KindChip, CHIPS};
use super::{local_offset, probe, time, HistoryPanel};
use crate::connection_dialog::widgets::{button_frame, icon, ButtonVariant};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};

/// `PopoverContent` surface: `rounded-md border bg-popover p-3 text-popover-foreground shadow-md`.
fn popover_surface(id: &'static str, theme: &DbxTheme) -> Stateful<gpui_kit::Div> {
    v_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .occlude()
        .p(ds(12.))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .shadow_md()
}

/// The small icon buttons beside the search box: `ml-1 flex h-5 w-5 shrink-0 rounded border`.
fn filter_trigger(id: &'static str, glyph: IconName, active: bool, theme: &DbxTheme) -> Stateful<gpui_kit::Div> {
    let (border, background, color, hover_bg, hover_fg) = if active {
        (
            with_opacity(theme.primary, 0.4),
            with_opacity(theme.primary, 0.1),
            theme.primary,
            with_opacity(theme.primary, 0.15),
            theme.primary,
        )
    } else {
        (
            with_opacity(theme.border, 0.7),
            gpui_kit::rgba(0x00000000),
            theme.muted_foreground,
            theme.accent,
            theme.foreground,
        )
    };
    h_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .relative()
        .ml(ds(4.))
        .size(ds(20.))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(ds(4.))
        .border_1()
        .border_color(border)
        .bg(background)
        .text_color(color)
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
        .child(icon(glyph, 12., color))
}

/// An active-filter chip: `rounded border border-primary/30 bg-primary/10 px-1.5 py-0.5 text-[11px]
/// font-medium text-primary hover:bg-primary/15`.
fn active_chip(
    id: &'static str,
    glyph: IconName,
    label: Vec<SharedString>,
    theme: &DbxTheme,
) -> Stateful<gpui_kit::Div> {
    let hover = with_opacity(theme.primary, 0.15);
    h_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .min_w_0()
        .items_center()
        .gap(ds(4.))
        .px(ds(6.))
        .py(ds(2.))
        .rounded(ds(4.))
        .border_1()
        .border_color(with_opacity(theme.primary, 0.3))
        .bg(with_opacity(theme.primary, 0.1))
        .text_size(ds(11.))
        .line_height(ds(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.primary)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .child(icon(glyph, 12., theme.primary))
        .children(label.into_iter().map(|text| div().min_w_0().truncate().child(text)))
}

/// The `h-5 w-5` X beside an active chip.
fn chip_clear(id: &'static str, theme: &DbxTheme) -> Stateful<gpui_kit::Div> {
    let (hover_bg, hover_fg) = (theme.muted, theme.foreground);
    h_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .size(ds(20.))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(ds(4.))
        .text_color(theme.muted_foreground)
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
        .child(icon(IconName::X, 12., theme.muted_foreground))
}

impl HistoryPanel {
    // ------------------------------------------------------------------ chips and range

    /// `activeFilter = filter`.
    pub fn set_chip(&mut self, chip: KindChip, cx: &mut Context<Self>) {
        if self.filters.chip != chip {
            self.filters.chip = chip;
            self.schedule_search(cx);
        }
    }

    /// The typed bounds became the draft (`dateRangeDraft`).
    pub(super) fn date_inputs_changed(&mut self, cx: &mut Context<Self>) {
        let start = time::normalize_typed_date(self.date.start.read(cx).value().as_ref());
        let end = time::normalize_typed_date(self.date.end.read(cx).value().as_ref());
        self.date.unparsed = start.is_none() || end.is_none();
        self.date.draft = time::DateRange { start_date: start.unwrap_or_default(), end_date: end.unwrap_or_default() };
        cx.notify();
    }

    /// `setDateRangeOpen`: opening starts a draft from the applied range.
    pub fn set_date_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if open {
            self.scope.open = false;
            self.set_date_draft(self.filters.range.clone(), window, cx);
        }
        self.date.open = open;
        cx.notify();
    }

    fn set_date_draft(&mut self, range: time::DateRange, window: &mut Window, cx: &mut Context<Self>) {
        let (start, end) = (time::date_field_label(&range.start_date), time::date_field_label(&range.end_date));
        let (start, end) = (
            if range.start_date.is_empty() { String::new() } else { start },
            if range.end_date.is_empty() { String::new() } else { end },
        );
        self.date.draft = range;
        self.date.unparsed = false;
        self.date.start.update(cx, |input, cx| input.set_value(start, window, cx));
        self.date.end.update(cx, |input, cx| input.set_value(end, window, cx));
    }

    /// `dateRangeDraftValid` (also false while a typed bound is not a date).
    pub fn date_draft_valid(&self) -> bool {
        !self.date.unparsed && time::is_valid(&self.date.draft, &local_offset)
    }

    /// `applyDateRangeFilter`.
    pub fn apply_date_range(&mut self, cx: &mut Context<Self>) {
        if !self.date_draft_valid() {
            return;
        }
        self.filters.range = self.date.draft.clone();
        self.date.open = false;
        self.schedule_search(cx);
    }

    /// `clearDateRangeFilter`: range and draft empty; the popover stays as it is.
    pub fn clear_date_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filters.range = time::DateRange::default();
        self.set_date_draft(time::DateRange::default(), window, cx);
        self.schedule_search(cx);
    }

    /// `cancelDateRangeFilter`.
    pub fn cancel_date_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let applied = self.filters.range.clone();
        self.set_date_draft(applied, window, cx);
        self.date.open = false;
        cx.notify();
    }

    // ------------------------------------------------------------------ scope

    pub fn set_scope_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if open {
            self.date.open = false;
        }
        self.scope.open = open;
        cx.notify();
    }

    pub fn toggle_scope_connection(&mut self, connection: &HistoryConnectionFilter, cx: &mut Context<Self>) {
        self.filters.toggle_connection(connection);
        self.schedule_search(cx);
    }

    pub fn toggle_scope_database(&mut self, database: &HistoryDatabaseFilter, cx: &mut Context<Self>) {
        self.filters.toggle_database(database);
        self.schedule_search(cx);
    }

    /// `resetScopeFilter`.
    pub fn reset_scope(&mut self, cx: &mut Context<Self>) {
        self.filters.reset_scope();
        self.schedule_search(cx);
    }

    /// `selectCurrentScope`: the popover closes.
    pub fn select_current_scope(&mut self, cx: &mut Context<Self>) {
        let (connection, database) = self.current.clone();
        if self.filters.select_current_scope(&self.store.connection_options, connection.as_deref(), database.as_deref())
        {
            self.scope.open = false;
            self.schedule_search(cx);
        }
    }

    // ------------------------------------------------------------------ rendering

    pub(super) fn render_filters(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let muted = theme.muted_foreground;

        // Chips: `flex gap-1 px-2 pt-2`; `h-6 shrink-0 rounded border px-2 text-xs`.
        // `.history-filter-scroll`: the row scrolls sideways when the chips do not fit (`--scrollable`).
        let chips = h_flex()
            .id("history-chips")
            .debug_selector(|| "history-chips".into())
            .gap(ds(4.))
            .px(ds(8.))
            .pt(ds(8.))
            .overflow_x_scroll()
            .children(CHIPS.into_iter().map(|chip| {
                let active = self.filters.chip == chip;
                let selector = format!("history-chip-{}", chip.key());
                let label = t(cx, &format!("history.filters.{}", chip.key()));
                h_flex()
                    .id(("history-chip", chip as usize))
                    .debug_selector(move || selector.clone())
                    .h(ds(24.))
                    .flex_shrink_0()
                    .items_center()
                    .px(ds(8.))
                    .rounded(ds(4.))
                    .border_1()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .cursor_pointer()
                    .when(active, |chip| {
                        chip.border_color(theme.primary).bg(theme.primary).text_color(theme.primary_foreground)
                    })
                    .when(!active, |chip| chip.border_color(theme.border).bg(theme.background))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_chip(chip, cx)))
                    .child(label)
            }));

        // Search row: `relative flex items-center px-2 py-1`.
        let search = v_flex().flex_1().min_w_0().child(
            h_flex()
                .debug_selector(|| "history-search".into())
                .h(ds(20.))
                .items_center()
                .rounded(ds(4.))
                .border_1()
                .border_color(theme.border)
                .child(
                    div().min_w_0().flex_1().child(
                        Input::new(&self.search_input)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .h(ds(18.))
                            .pl(ds(20.))
                            .pr(ds(4.))
                            .text_size(ds(12.)),
                    ),
                ),
        );
        let date_trigger =
            filter_trigger("history-date-trigger", IconName::CalendarClock, self.filters.has_date(), theme)
                .on_click(cx.listener(|this, _, window, cx| {
                    let open = !this.date.open;
                    this.set_date_open(open, window, cx);
                }))
                .child(probe(&self.date.trigger));
        let scope_trigger =
            filter_trigger("history-scope-trigger", IconName::ListFilter, self.filters.has_scope(), theme)
                .on_click(cx.listener(|this, _, _, cx| {
                    let open = !this.scope.open;
                    this.set_scope_open(open, cx);
                }))
                .child(probe(&self.scope.trigger));
        let search_row = h_flex()
            .relative()
            .items_center()
            .px(ds(8.))
            .py(ds(4.))
            .child(div().absolute().left(ds(12.)).top(ds(8.)).child(icon(IconName::Search, 12., muted)))
            .child(search)
            .child(date_trigger)
            .child(scope_trigger);

        // Active-filter chips: `flex flex-wrap items-center gap-1 px-2 pb-2`.
        let active_row = (self.filters.has_date() || self.filters.has_scope()).then(|| {
            let mut row = h_flex()
                .debug_selector(|| "history-active-filters".into())
                .flex_wrap()
                .items_center()
                .gap(ds(4.))
                .px(ds(8.))
                .pb(ds(8.));
            if self.filters.has_date() {
                let start = if self.filters.range.start_date.is_empty() {
                    t(cx, "history.dateRange.unboundedStart").to_string()
                } else {
                    self.filters.range.start_date.clone()
                };
                let end = if self.filters.range.end_date.is_empty() {
                    t(cx, "history.dateRange.unboundedEnd").to_string()
                } else {
                    self.filters.range.end_date.clone()
                };
                row = row
                    .child(
                        active_chip(
                            "history-date-chip",
                            IconName::CalendarClock,
                            vec![t(cx, "history.dateRange.label"), format!("{start} -> {end}").into()],
                            theme,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.set_date_open(true, window, cx))),
                    )
                    .child(
                        chip_clear("history-date-chip-clear", theme)
                            .on_click(cx.listener(|this, _, window, cx| this.clear_date_range(window, cx))),
                    );
            }
            if self.filters.has_scope() {
                let mut parts: Vec<String> = Vec::new();
                let whole = self.filters.whole_connection_count();
                if whole > 0 {
                    parts.push(
                        t_args(cx, "history.scope.connectionCount", &[("count", &whole.to_string())]).to_string(),
                    );
                }
                if !self.filters.databases.is_empty() {
                    let count = self.filters.databases.len().to_string();
                    parts.push(t_args(cx, "history.scope.databaseCount", &[("count", &count)]).to_string());
                }
                row = row
                    .child(
                        active_chip("history-scope-chip", IconName::ListFilter, vec![parts.join(" / ").into()], theme)
                            .on_click(cx.listener(|this, _, _, cx| this.set_scope_open(true, cx))),
                    )
                    .child(
                        chip_clear("history-scope-chip-clear", theme)
                            .on_click(cx.listener(|this, _, _, cx| this.reset_scope(cx))),
                    );
            }
            row
        });

        let date_popover = self.date.open.then(|| self.render_date_popover(theme, window, cx));
        let scope_popover = self.scope.open.then(|| self.render_scope_popover(theme, window, cx));

        v_flex()
            .debug_selector(|| "history-filters".into())
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme.border)
            .child(chips)
            .child(search_row)
            .children(active_row)
            .children(date_popover)
            .children(scope_popover)
    }

    /// The time-range popover: `w-auto gap-3 p-3`, anchored to the trigger's right edge.
    fn render_date_popover(&mut self, theme: &DbxTheme, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let muted = theme.muted_foreground;
        let trigger = self.date.trigger.clone();
        let origin = self.date.trigger.get();
        let draft_valid = self.date_draft_valid();
        let range_invalid = !time::is_valid(&self.date.draft, &local_offset);
        let field = |id: &'static str, label: SharedString, input: &Entity<gpui_kit::component::input::InputState>| {
            v_flex().gap(ds(4.)).min_w_0().text_size(ds(11.)).line_height(ds(16.)).text_color(muted).child(label).child(
                h_flex()
                    .debug_selector(move || id.to_string())
                    .h(ds(32.))
                    .w(ds(112.))
                    .min_w_0()
                    .items_center()
                    .gap(ds(6.))
                    .px(ds(8.))
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.input)
                    .bg(theme.background)
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.foreground)
                    .child(
                        div().min_w_0().flex_1().child(
                            Input::new(input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .h(ds(28.))
                                .px(px(0.))
                                .text_size(ds(12.)),
                        ),
                    )
                    .child(icon(IconName::CalendarClock, 12., muted)),
            )
        };
        let small_button =
            |id: &'static str, variant: ButtonVariant, disabled: bool, label: SharedString, px_pad: f32| {
                button_frame(id, variant, disabled, theme)
                    .h(ds(32.))
                    .px(ds(px_pad))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .child(label)
            };
        let body = popover_surface("history-date-popover", theme)
            .gap(ds(12.))
            .w(ds(280.))
            .max_w((window.viewport_size().width - ds_px(24., window)).max(ds_px(180., window)))
            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                if !trigger.get().contains(&event.position) {
                    this.set_date_open(false, window, cx);
                }
            }))
            .child(
                div()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(t(cx, "history.dateRange.title")),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .items_end()
                    .gap(ds(8.))
                    .child(field("history-date-start", t(cx, "history.dateRange.start"), &self.date.start))
                    .child(div().pb(ds(8.)).text_size(ds(12.)).line_height(ds(16.)).text_color(muted).child("->"))
                    .child(field("history-date-end", t(cx, "history.dateRange.end"), &self.date.end)),
            )
            .children(range_invalid.then(|| {
                div()
                    .debug_selector(|| "history-date-invalid".into())
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(with_opacity(theme.destructive, 0.3))
                    .bg(with_opacity(theme.destructive, 0.1))
                    .px(ds(8.))
                    .py(ds(6.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.destructive)
                    .child(t(cx, "history.dateRange.invalid"))
            }))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(ds(8.))
                    .pt(ds(4.))
                    .child(
                        small_button(
                            "history-date-clear",
                            ButtonVariant::Ghost,
                            false,
                            t(cx, "history.dateRange.clear"),
                            8.,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.clear_date_range(window, cx))),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(ds(8.))
                            .child(
                                small_button(
                                    "history-date-cancel",
                                    ButtonVariant::Outline,
                                    false,
                                    t(cx, "dangerDialog.cancel"),
                                    8.,
                                )
                                .on_click(cx.listener(|this, _, window, cx| this.cancel_date_range(window, cx))),
                            )
                            .child(
                                small_button(
                                    "history-date-apply",
                                    ButtonVariant::Default,
                                    !draft_valid,
                                    t(cx, "history.dateRange.apply"),
                                    12.,
                                )
                                .when(draft_valid, |button| {
                                    button.on_click(cx.listener(|this, _, _, cx| this.apply_date_range(cx)))
                                }),
                            ),
                    ),
            );
        deferred(
            anchored()
                .position(point(origin.right(), origin.bottom() + ds_px(4., window)))
                .anchor(Anchor::TopRight)
                .snap_to_window_with_margin(ds_px(8., window))
                .child(body),
        )
        .with_priority(2)
        .into_any_element()
    }

    /// The scope popover: `w-72 p-3`.
    fn render_scope_popover(&mut self, theme: &DbxTheme, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let muted = theme.muted_foreground;
        let trigger = self.scope.trigger.clone();
        let origin = self.scope.trigger.get();
        let search = self.scope.search.read(cx).value().to_string();
        let has_scope = self.filters.has_scope();
        let connections: Vec<_> = visible_connection_options(&self.store.connection_options, &search)
            .into_iter()
            .map(|option| {
                (
                    option.clone(),
                    HistoryConnectionFilter {
                        connection_id: option.connection_id.clone(),
                        connection_name: option.connection_name.clone(),
                    },
                )
            })
            .collect();
        let databases = visible_database_options(&self.store.connection_options, &self.filters.connections, &search);
        let current = current_connection_option(&self.store.connection_options, self.current.0.as_deref()).is_some();
        let unknown = t(cx, "history.scope.unknownConnection");
        let no_options = t(cx, "history.scope.noOptions");

        let checkbox = |on: bool, glyph: Option<IconName>| {
            h_flex()
                .size(ds(16.))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(ds(4.))
                .border_1()
                .when(on, |box_| box_.border_color(theme.primary).bg(theme.primary))
                .when(!on, |box_| box_.border_color(theme.border))
                .children(glyph.map(|glyph| icon(glyph, 12., theme.primary_foreground)))
        };
        let row_hover = theme.accent;
        let row = |id: (&'static str, usize), last: bool| {
            h_flex()
                .id(id)
                .w_full()
                .items_center()
                .gap(ds(8.))
                .px(ds(8.))
                .py(ds(6.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .cursor_pointer()
                .when(!last, |row| row.border_b_1().border_color(theme.border))
                .hover(move |style| style.bg(row_hover))
        };
        let connection_count = connections.len();
        let connection_rows: Vec<AnyElement> = connections
            .into_iter()
            .enumerate()
            .map(|(index, (option, filter))| {
                let selected = self.filters.is_connection_selected(&filter);
                let narrowed = self.filters.is_connection_narrowed(&filter);
                let glyph = if narrowed {
                    Some(IconName::Minus)
                } else if selected {
                    Some(IconName::Check)
                } else {
                    None
                };
                let name = if option.connection_name.is_empty() {
                    unknown.clone()
                } else {
                    option.connection_name.clone().into()
                };
                let selector = format!("history-scope-connection-{index}");
                row(("history-scope-connection", index), index + 1 == connection_count)
                    .debug_selector(move || selector.clone())
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_scope_connection(&filter, cx)))
                    .child(checkbox(selected, glyph))
                    .child(div().min_w_0().flex_1().truncate().child(name))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(ds(10.))
                            .line_height(ds(15.))
                            .text_color(muted)
                            .child(option.databases.len().to_string()),
                    )
                    .into_any_element()
            })
            .collect();
        let database_count = databases.len();
        let database_rows: Vec<AnyElement> = databases
            .into_iter()
            .enumerate()
            .map(|(index, database)| {
                let selected = self.filters.is_database_selected(&database);
                let selector = format!("history-scope-database-{index}");
                let name = database.database.clone();
                let owner = database.connection_name.clone();
                row(("history-scope-database", index), index + 1 == database_count)
                    .debug_selector(move || selector.clone())
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_scope_database(&database, cx)))
                    .child(checkbox(selected, selected.then_some(IconName::Check)))
                    .child(div().min_w_0().flex_1().truncate().child(name))
                    .child(
                        div()
                            .max_w(ds(96.))
                            .flex_shrink_0()
                            .truncate()
                            .text_size(ds(10.))
                            .line_height(ds(15.))
                            .text_color(muted)
                            .child(owner),
                    )
                    .into_any_element()
            })
            .collect();
        let list = |id: &'static str, rows: Vec<AnyElement>| {
            let empty = rows.is_empty();
            v_flex()
                .id(id)
                .debug_selector(move || id.to_string())
                .max_h(ds(128.))
                .overflow_y_scroll()
                .rounded(ds(4.))
                .border_1()
                .border_color(theme.border)
                .children(rows)
                .children(empty.then(|| {
                    div()
                        .px(ds(8.))
                        .py(ds(12.))
                        .text_center()
                        .text_size(ds(11.))
                        .line_height(ds(16.))
                        .text_color(muted)
                        .child(no_options.clone())
                }))
        };
        let section_label = |text: SharedString| {
            div()
                .mb(ds(4.))
                .text_size(ds(11.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(muted)
                .child(text)
        };
        let small = |id: &'static str, variant: ButtonVariant, disabled: bool, label: SharedString| {
            button_frame(id, variant, disabled, theme)
                .h(ds(28.))
                .px(ds(8.))
                .text_size(ds(11.))
                .line_height(ds(16.))
                .child(label)
        };

        let body = popover_surface("history-scope-popover", theme)
            .w(ds(288.))
            .max_w((window.viewport_size().width - ds_px(24., window)).max(ds_px(180., window)))
            .on_mouse_down_out(cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if !trigger.get().contains(&event.position) {
                    this.set_scope_open(false, cx);
                }
            }))
            .child(
                h_flex()
                    .mb(ds(8.))
                    .items_center()
                    .justify_between()
                    .gap(ds(8.))
                    .child(
                        div()
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(t(cx, "history.scope.title")),
                    )
                    .child(
                        button_frame("history-scope-reset", ButtonVariant::Ghost, !has_scope, theme)
                            .h(ds(24.))
                            .px(ds(8.))
                            .text_size(ds(11.))
                            .line_height(ds(16.))
                            .child(t(cx, "history.scope.reset"))
                            .when(has_scope, |button| {
                                button.on_click(cx.listener(|this, _, _, cx| this.reset_scope(cx)))
                            }),
                    ),
            )
            .child(
                h_flex()
                    .relative()
                    .mb(ds(8.))
                    .h(ds(28.))
                    .w_full()
                    .items_center()
                    .rounded(ds(4.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .child(div().absolute().left(ds(8.)).top(ds(8.)).child(icon(IconName::Search, 12., muted)))
                    .child(
                        div().min_w_0().flex_1().child(
                            Input::new(&self.scope.search)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .h(ds(26.))
                                .pl(ds(28.))
                                .pr(ds(8.))
                                .text_size(ds(12.)),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .mb(ds(8.))
                    .gap(ds(4.))
                    .child(
                        div().flex_1().child(
                            small(
                                "history-scope-all",
                                ButtonVariant::Outline,
                                false,
                                t(cx, "history.scope.allConnections"),
                            )
                            .w_full()
                            .on_click(cx.listener(|this, _, _, cx| this.reset_scope(cx))),
                        ),
                    )
                    .children(current.then(|| {
                        div().flex_1().child(
                            small(
                                "history-scope-current",
                                ButtonVariant::Outline,
                                false,
                                t(cx, "history.scope.current"),
                            )
                            .w_full()
                            .on_click(cx.listener(|this, _, _, cx| this.select_current_scope(cx))),
                        )
                    })),
            )
            .child(section_label(t(cx, "history.scope.connections")))
            .child(list("history-scope-connections", connection_rows))
            .child(div().mt(ds(12.)).child(section_label(t(cx, "history.scope.databases"))))
            .child(list("history-scope-databases", database_rows));
        deferred(
            anchored()
                .position(point(origin.right(), origin.bottom() + ds_px(4., window)))
                .anchor(Anchor::TopRight)
                .snap_to_window_with_margin(ds_px(8., window))
                .child(body),
        )
        .with_priority(2)
        .into_any_element()
    }
}
