//! The schema multi-select of the diagram toolbar (`DiagramSchemaSelect.vue`, `DSS:1-146`; plan P4.5 Task 5).
//!
//! A `Popover` over an outline trigger: `h-8 min-w-36 max-w-56 gap-1.5 px-2.5 text-xs`, a 14 px icon (a
//! spinner while loading, `Database` when every schema is selected, `Layers` otherwise), the label, a
//! count badge for several schemas and a chevron. The card (`w-64 p-2 text-xs`) has the "all schemas"
//! toggle with "clear selection", a search box when there are more than 5 schemas, and the list
//! (`max-h-52`) with a per-row "Only" button that shows on hover. Every choice is reported as
//! [`SchemaSelectEvent::Changed`]; the owner reloads (`SDD:1336-1346`).

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::Focusable as _;
use gpui_kit::{
    canvas, div, prelude::*, App, Bounds, Context, Entity, EventEmitter, FontWeight, KeyDownEvent, Pixels,
    SharedString, Subscription, Window,
};

use crate::connection_dialog::widgets::icon;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::result_pane::spinner;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::searchable_select::{popover_layer, search_box};
use crate::workspace::metrics::ds;

/// `PopoverContent class="w-64"`.
const CARD_WIDTH: f32 = 256.;
/// More schemas than this show the search box (`DSS:98`).
const SEARCH_THRESHOLD: usize = 5;
/// `max-h-52`.
const LIST_MAX_HEIGHT: f32 = 208.;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SchemaSelectEvent {
    /// `update:selectedSchemas`.
    Changed(Vec<String>),
}

pub struct SchemaSelect {
    schemas: Vec<String>,
    selected: Vec<String>,
    loading: bool,
    open: bool,
    search: Entity<InputState>,
    search_text: String,
    trigger_bounds: Rc<Cell<Bounds<Pixels>>>,
    _subscription: Subscription,
}

impl EventEmitter<SchemaSelectEvent> for SchemaSelect {}

impl SchemaSelect {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx, "diagram.searchSchemas");
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                if text != this.search_text {
                    this.search_text = text;
                    cx.notify();
                }
            }
        });
        Self {
            schemas: Vec::new(),
            selected: Vec::new(),
            loading: false,
            open: false,
            search,
            search_text: String::new(),
            trigger_bounds: Rc::default(),
            _subscription: subscription,
        }
    }

    /// Whether the search box has the keyboard focus (the diagram's shortcuts stand aside, `SDD:1962`).
    pub(super) fn search_focused(&self, window: &Window, cx: &App) -> bool {
        self.search.read(cx).focus_handle(cx).is_focused(window)
    }

    pub fn schemas(&self) -> &[String] {
        &self.schemas
    }

    pub fn selected(&self) -> &[String] {
        &self.selected
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// `schemas` and `selectedSchemas` follow the dialog (no event).
    pub fn set_state(&mut self, schemas: Vec<String>, selected: Vec<String>, loading: bool, cx: &mut Context<Self>) {
        if self.schemas != schemas || self.selected != selected || self.loading != loading {
            self.schemas = schemas;
            self.selected = selected;
            self.loading = loading;
            if self.schemas.is_empty() || self.loading {
                self.open = false;
            }
            cx.notify();
        }
    }

    /// `isAllSelected` (`DSS:35`).
    pub fn is_all_selected(&self) -> bool {
        !self.schemas.is_empty() && self.schemas.iter().all(|schema| self.selected.contains(schema))
    }

    /// `triggerLabel` (`DSS:36-47`).
    pub fn trigger_label(&self, cx: &gpui_kit::App) -> SharedString {
        if self.loading {
            return t(cx, "common.loading");
        }
        if self.schemas.is_empty() {
            return t(cx, "diagram.selectSchema");
        }
        if self.is_all_selected() {
            return t(cx, "diagram.allSchemas");
        }
        match self.selected.as_slice() {
            [one] => one.clone().into(),
            [] => t(cx, "diagram.selectSchema"),
            many => t_args(cx, "diagram.selectedSchemasCount", &[("count", &many.len().to_string())]),
        }
    }

    /// `filteredSchemas` (`DSS:29-33`).
    pub fn filtered(&self) -> Vec<String> {
        let query = self.search_text.trim().to_lowercase();
        if query.is_empty() {
            return self.schemas.clone();
        }
        self.schemas.iter().filter(|schema| schema.to_lowercase().contains(&query)).cloned().collect()
    }

    pub fn toggle_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
        } else if !self.schemas.is_empty() && !self.loading {
            self.open = true;
            self.search_text.clear();
            self.search.update(cx, |input, cx| input.set_value("", window, cx));
            if self.schemas.len() > SEARCH_THRESHOLD {
                self.search.update(cx, |input, cx| input.focus(window, cx));
            }
        }
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            cx.notify();
        }
    }

    fn emit(&mut self, selected: Vec<String>, cx: &mut Context<Self>) {
        self.selected = selected.clone();
        cx.emit(SchemaSelectEvent::Changed(selected));
        cx.notify();
    }

    /// `toggleSchema` (`DSS:49-58`).
    pub fn toggle_schema(&mut self, name: &str, cx: &mut Context<Self>) {
        let next = if self.selected.iter().any(|schema| schema == name) {
            self.selected.iter().filter(|schema| *schema != name).cloned().collect()
        } else {
            let mut next = self.selected.clone();
            next.push(name.to_string());
            next
        };
        self.emit(next, cx);
    }

    /// `selectOnly` (`DSS:60-63`).
    pub fn select_only(&mut self, name: &str, cx: &mut Context<Self>) {
        self.emit(vec![name.to_string()], cx);
    }

    /// `toggleAll` (`DSS:65-71`).
    pub fn toggle_all(&mut self, cx: &mut Context<Self>) {
        let next = if self.is_all_selected() { Vec::new() } else { self.schemas.clone() };
        self.emit(next, cx);
    }

    /// `clearAll` (`DSS:73-75`).
    pub fn clear_all(&mut self, cx: &mut Context<Self>) {
        self.emit(Vec::new(), cx);
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            self.close(cx);
            cx.stop_propagation();
        }
    }
}

impl Render for SchemaSelect {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let disabled = self.schemas.is_empty() || self.loading;
        let all = self.is_all_selected();
        let bounds_cell = self.trigger_bounds.clone();
        let hover_bg = theme.muted;
        let lead: gpui_kit::AnyElement = if self.loading {
            spinner("diagram-schema-spinner", 14., theme.muted_foreground).into_any_element()
        } else if all {
            icon(IconName::Database, 14., theme.primary).into_any_element()
        } else if self.selected.len() > 1 {
            icon(IconName::Layers, 14., theme.primary).into_any_element()
        } else {
            icon(IconName::Layers, 14., theme.muted_foreground).into_any_element()
        };
        let badge = if all {
            Some(self.schemas.len())
        } else if self.selected.len() > 1 {
            Some(self.selected.len())
        } else {
            None
        };
        let trigger = h_flex()
            .id("diagram-schema-select")
            .debug_selector(|| "diagram-schema-select".into())
            .relative()
            .h(ds(32.))
            .min_w(ds(144.))
            .max_w(ds(224.))
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(ds(6.))
            .px(ds(10.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.input)
            .when(theme.dark, |trigger| trigger.bg(with_opacity(theme.input, 0.3)))
            .when(!theme.dark, |trigger| trigger.bg(theme.background))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .font_weight(FontWeight::NORMAL)
            .when(disabled, |trigger| trigger.opacity(0.5))
            .when(!disabled, |trigger| {
                trigger
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover_bg))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_open(window, cx)))
            })
            .child(
                canvas(move |bounds, _, _| bounds_cell.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap(ds(6.))
                    .overflow_hidden()
                    .child(div().flex_shrink_0().child(lead))
                    .child(div().min_w_0().truncate().child(self.trigger_label(cx))),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(ds(4.))
                    .children(badge.map(|count| {
                        div()
                            .h(ds(16.))
                            .px(ds(4.))
                            .flex()
                            .items_center()
                            .rounded_full()
                            .bg(theme.secondary)
                            .text_color(theme.secondary_foreground)
                            .text_size(ds(10.))
                            .line_height(ds(12.))
                            .child(count.to_string())
                    }))
                    .child(div().opacity(0.5).child(icon(IconName::ChevronDown, 14., theme.foreground))),
            );

        let popup = self.open.then(|| self.render_popup(window, &theme, cx));
        div().flex_shrink_0().child(trigger).children(popup)
    }
}

impl SchemaSelect {
    fn render_popup(&mut self, window: &mut Window, theme: &DbxTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let anchor = self.trigger_bounds.get();
        let viewport = window.viewport_size();
        let all = self.is_all_selected();
        let filtered = self.filtered();
        let (muted, primary) = (theme.muted_foreground, theme.primary);

        // Quick actions (`DSS:84-92`).
        let toggle_all = h_flex()
            .id("diagram-schema-all")
            .debug_selector(|| "diagram-schema-all".into())
            .items_center()
            .gap(ds(6.))
            .cursor_pointer()
            .text_size(ds(12.))
            .line_height(ds(16.))
            .font_weight(FontWeight::MEDIUM)
            .child(if all { icon(IconName::SquareCheckBig, 14., primary) } else { icon(IconName::Square, 14., muted) })
            .child(t(cx, "diagram.allSchemas"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_all(cx)));
        let actions = h_flex()
            .items_center()
            .justify_between()
            .gap(ds(8.))
            .pb(ds(8.))
            .mb(ds(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(toggle_all)
            .children((!self.selected.is_empty()).then(|| {
                div()
                    .id("diagram-schema-clear")
                    .debug_selector(|| "diagram-schema-clear".into())
                    .cursor_pointer()
                    .text_size(ds(11.))
                    .line_height(ds(16.))
                    .text_color(muted)
                    .hover(|style| style.text_color(theme.foreground))
                    .child(t(cx, "diagram.deselectAllSchemas"))
                    .on_click(cx.listener(|this, _, _, cx| this.clear_all(cx)))
            }));

        let search = (self.schemas.len() > SEARCH_THRESHOLD).then(|| {
            div()
                .mb(ds(8.))
                .child(div().debug_selector(|| "diagram-schema-search".into()).child(search_box(&self.search, theme)))
        });

        let mut list = v_flex().id("diagram-schema-list").max_h(ds(LIST_MAX_HEIGHT)).overflow_y_scroll().gap(ds(2.));
        for (index, name) in filtered.iter().enumerate() {
            let selected = self.selected.contains(name);
            let (toggle_name, only_name) = (name.clone(), name.clone());
            let accent = theme.accent;
            list = list.child(
                h_flex()
                    .id(SharedString::from(format!("diagram-schema-row-{index}")))
                    .debug_selector(move || format!("diagram-schema-row-{index}"))
                    .group("diagram-schema-row")
                    .items_center()
                    .justify_between()
                    .px(ds(8.))
                    .py(ds(6.))
                    .rounded(ds(4.))
                    .cursor_pointer()
                    .hover(move |style| style.bg(accent))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_schema(&toggle_name, cx)))
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_center()
                            .gap(ds(8.))
                            .child(if selected {
                                icon(IconName::SquareCheckBig, 14., primary)
                            } else {
                                icon(IconName::Square, 14., muted)
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family("Menlo")
                                    .text_size(ds(11.))
                                    .line_height(ds(16.))
                                    .child(name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("diagram-schema-only-{index}")))
                            .debug_selector(move || format!("diagram-schema-only-{index}"))
                            .flex_shrink_0()
                            .px(ds(4.))
                            .py(ds(2.))
                            .rounded(ds(4.))
                            .text_size(ds(10.))
                            .line_height(ds(14.))
                            .text_color(with_opacity(primary, 0.8))
                            .opacity(0.)
                            .group_hover("diagram-schema-row", |style| style.opacity(1.))
                            .hover(move |style| style.bg(with_opacity(primary, 0.1)).text_color(primary))
                            .child(t(cx, "diagram.onlyThisSchema"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_only(&only_name, cx);
                                cx.stop_propagation();
                            })),
                    ),
            );
        }
        if filtered.is_empty() {
            list = list.child(
                div()
                    .py(ds(12.))
                    .flex()
                    .justify_center()
                    .text_size(ds(11.))
                    .line_height(ds(16.))
                    .text_color(muted)
                    .child(t(cx, "common.noMatches")),
            );
        }

        let content = v_flex().p(ds(2.)).text_size(ds(12.)).child(actions).children(search).child(list);
        popover_layer(
            "diagram-schema-popover",
            anchor,
            viewport,
            Some(CARD_WIDTH),
            CARD_WIDTH,
            theme,
            cx,
            |this: &mut Self, _, cx| this.close(cx),
            |this: &mut Self, event, _, cx| this.key_down(event, cx),
            |_, _, _, _| false,
            content,
        )
    }
}
