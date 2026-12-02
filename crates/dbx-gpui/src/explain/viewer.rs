//! The explain viewer: Canvas, Tree, Summary, Raw and Table tabs (`ExplainPlanViewer.vue`, plan
//! P4.1 Task 7). The pure rules (`EPV` script block) come first, then the [`ExplainViewer`] entity.
//!
//! The Canvas tab hosts [`ExplainDiagram`](super::diagram::ExplainDiagram) (plan P4.1 Task 8).
//!
//! Errors: Vue shows `explainError` / `explainTableError` as they were stored, which is the
//! `formatError` text for backend failures. Here the backend text is stored raw (`run.rs`), so the
//! viewer applies `translateBackendError` at display time ([`ExplainViewer::error_text`]).

use std::collections::HashSet;
use std::rc::Rc;

use dbx_core::db::QueryResult;
use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, prelude::*, relative, uniform_list, AnyElement, Context, FontWeight, ListHorizontalSizingBehavior, Rgba,
    SharedString, UniformListScrollHandle, WeakEntity, Window,
};
use serde_json::Value;

use super::diagram::ExplainDiagram;
use super::layout::extract_actual_rows;
use super::model::{ExplainDbType, ExplainPlanNode, ParsedExplainPlan};
use super::parse::{flat_rows, flatten_explain_plan_nodes};
use super::state::ExplainState;
use super::tree::{render_tree_node, DetailAnchors, TreeUi};
use crate::i18n::backend_errors::translate_backend_error;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::query::result_pane::icon;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// `activeView` (EPV:22).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ExplainView {
    #[default]
    Canvas,
    Tree,
    Summary,
    Raw,
    Table,
}

impl ExplainView {
    fn slug(self) -> &'static str {
        match self {
            Self::Canvas => "canvas",
            Self::Tree => "tree",
            Self::Summary => "summary",
            Self::Raw => "raw",
            Self::Table => "table",
        }
    }
}

/// The watch of EPV:24-35, run on every state change: a Table view without a table falls back to
/// Canvas, and once loading is over a MySQL table without a JSON plan becomes the view (regular
/// MySQL waits for the JSON EXPLAIN so it still defaults to the visual tree).
pub fn settle_view(
    current: ExplainView,
    has_table_view: bool,
    has_table_result: bool,
    has_plan: bool,
    loading: bool,
) -> ExplainView {
    let mut view = current;
    if !has_table_view && view == ExplainView::Table {
        view = ExplainView::Canvas;
    }
    if !loading && has_table_result && !has_plan {
        view = ExplainView::Table;
    }
    view
}

/// `rawContent` (EPV:47-53): "" for a null or empty raw, a string as is, JSON pretty-printed.
pub fn raw_content(plan: &ParsedExplainPlan) -> String {
    plan.raw_content()
}

/// `isRawString` (EPV:55).
pub fn raw_is_text(plan: &ParsedExplainPlan) -> bool {
    matches!(plan.raw, Value::String(_))
}

/// `rawFormatLabel` (EPV:56).
pub fn raw_format_label(plan: &ParsedExplainPlan) -> &'static str {
    if plan.db_type == ExplainDbType::Sqlserver {
        "XML"
    } else if raw_is_text(plan) {
        "TEXT"
    } else {
        "JSON"
    }
}

/// `measuredRowsLabel` (EPV:60-65): only a PostgreSQL or SQL Server plan with at least one node
/// that carries measured rows.
pub fn measured_rows_label(plan: &ParsedExplainPlan) -> Option<&'static str> {
    if !matches!(plan.db_type, ExplainDbType::Postgres | ExplainDbType::Sqlserver) {
        return None;
    }
    if !flatten_explain_plan_nodes(&plan.nodes).into_iter().any(|node| extract_actual_rows(node).is_some()) {
        return None;
    }
    Some(if plan.db_type == ExplainDbType::Sqlserver { "ACTUAL" } else { "ANALYZE" })
}

/// `tableCellText` (EPV:67-70) for a present value: `null` is "NULL", anything else `String(v)`.
pub fn table_cell_text(v: &Value) -> String {
    match v {
        Value::Null => "NULL".to_string(),
        other => super::js::js_string(other),
    }
}

/// The cell at `index` of a table row; a row shorter than the columns gives `undefined`, which
/// Vue prints as "".
pub fn table_cell_at(row: &[Value], index: usize) -> String {
    row.get(index).map(table_cell_text).unwrap_or_default()
}

/// The Summary row of one node (EPV:158-173): "-" for an empty cell, details joined with "; ".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SummaryRow {
    pub depth: usize,
    pub title: String,
    pub relation: String,
    pub index: String,
    pub cost: String,
    pub rows: String,
    pub details: String,
}

/// Left padding of a Summary name cell in design px (EPV:161).
pub fn summary_indent(depth: usize) -> f32 {
    8. + depth as f32 * 18.
}

fn dash(text: Option<&str>) -> String {
    match text {
        Some(text) if !text.is_empty() => text.to_string(),
        _ => "-".to_string(),
    }
}

pub fn summary_rows(nodes: &[ExplainPlanNode]) -> Vec<SummaryRow> {
    flat_rows(nodes)
        .into_iter()
        .map(|(node, depth)| SummaryRow {
            depth,
            title: node.title.clone(),
            relation: dash(node.relation.as_deref()),
            index: dash(node.index.as_deref()),
            cost: dash(node.cost.as_deref()),
            rows: dash(node.rows.as_deref()),
            details: dash(Some(&node.details.join("; "))),
        })
        .collect()
}

/// Column widths of the Table tab in design px. HTML sizes the cells to their text; here the width
/// is estimated from the longest header or cell (an average glyph of 6.5 px at `text-xs`).
pub fn table_column_widths(result: &QueryResult) -> Vec<f32> {
    const SAMPLE_ROWS: usize = 500;
    result
        .columns
        .iter()
        .enumerate()
        .map(|(column, name)| {
            let longest = result
                .rows
                .iter()
                .take(SAMPLE_ROWS)
                .map(|row| table_cell_at(row, column).chars().count())
                .chain(std::iter::once(name.chars().count()))
                .max()
                .unwrap_or(0);
            (longest.max(1) as f32 * 6.5 + 16.).min(640.)
        })
        .collect()
}

/// `font-mono text-xs leading-relaxed` of the Raw tab: 12 px text, line-height 1.625.
const RAW_LINE_HEIGHT: f32 = 19.5;

/// The Raw tab's lines and the index of the longest (the list's width reference).
struct RawText {
    key: (u64, usize),
    lines: Rc<Vec<SharedString>>,
    longest: usize,
}

impl RawText {
    fn build(plan: &ParsedExplainPlan, key: (u64, usize)) -> Self {
        let content = raw_content(plan);
        let lines: Vec<SharedString> = content.split('\n').map(|line| SharedString::from(line.to_string())).collect();
        let longest = lines.iter().enumerate().max_by_key(|(_, line)| line.chars().count()).map_or(0, |(at, _)| at);
        Self { key, lines: Rc::new(lines), longest }
    }
}

/// The viewer (`ExplainPlanViewer.vue`). Hosted by the result pane (Task 6); fed through
/// [`set_state`](Self::set_state).
pub struct ExplainViewer {
    view: ExplainView,
    state: ExplainState,
    /// Collapsed tree nodes by flat index. Cleared whenever the tree is rebuilt (a new plan, a
    /// tab switch, loading), as Vue unmounts `ExplainPlanNodeTree` there.
    collapsed: HashSet<usize>,
    open_details: Option<usize>,
    anchors: DetailAnchors,
    raw: Option<RawText>,
    raw_scroll: UniformListScrollHandle,
    /// The Canvas tab's diagram (Task 8).
    diagram: gpui_kit::Entity<ExplainDiagram>,
    /// Whether the last frame drew the diagram, and the frame before it: Vue mounts the diagram
    /// only on the Canvas tab, so showing it again resets the selection and fits.
    canvas_mounted: bool,
    canvas_was_mounted: bool,
}

impl ExplainViewer {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let diagram = cx.new(|cx| ExplainDiagram::new(window, cx));
        Self {
            view: ExplainView::default(),
            state: ExplainState::default(),
            collapsed: HashSet::new(),
            open_details: None,
            anchors: DetailAnchors::default(),
            raw: None,
            raw_scroll: UniformListScrollHandle::new(),
            diagram,
            canvas_mounted: false,
            canvas_was_mounted: false,
        }
    }

    /// The Canvas tab's diagram.
    pub fn diagram(&self) -> &gpui_kit::Entity<ExplainDiagram> {
        &self.diagram
    }

    /// Applies a new state, then [`settle_view`].
    pub fn set_state(&mut self, state: &ExplainState, window: &mut Window, cx: &mut Context<Self>) {
        let rebuilt = state.plan_generation != self.state.plan_generation || state.explaining;
        self.state = state.clone();
        if let Some(plan) = self.state.plan.clone() {
            let generation = self.state.plan_generation;
            self.diagram.update(cx, |diagram, cx| diagram.set_plan(&plan, generation, window, cx));
        }
        if rebuilt {
            self.reset_tree_ui();
        }
        self.sync_raw();
        let settled = settle_view(
            self.view,
            self.has_table_view(),
            self.state.table_result.is_some(),
            self.state.plan.is_some(),
            self.state.explaining,
        );
        if settled != self.view {
            self.view = settled;
            self.reset_tree_ui();
        }
        cx.notify();
    }

    pub fn view(&self) -> ExplainView {
        self.view
    }

    /// The output view comes back to Explain. Vue mounts the viewer under
    /// `v-if="activeOutputView === 'explain'"` (`CA:1760-1770`), so a return starts over: the Canvas tab
    /// (a table-only result lands on the table), a fresh tree and a re-mounted diagram.
    pub fn mount(&mut self, cx: &mut Context<Self>) {
        self.view = settle_view(
            ExplainView::default(),
            self.has_table_view(),
            self.state.table_result.is_some(),
            self.state.plan.is_some(),
            self.state.explaining,
        );
        self.reset_tree_ui();
        self.canvas_mounted = false;
        self.canvas_was_mounted = false;
        cx.notify();
    }

    pub fn select_view(&mut self, view: ExplainView, cx: &mut Context<Self>) {
        if view != self.view {
            self.view = view;
            self.reset_tree_ui();
            cx.notify();
        }
    }

    /// `hasTableView` (EPV:21).
    pub fn has_table_view(&self) -> bool {
        self.state.table_result.is_some() || self.state.table_error.is_some()
    }

    /// The state the viewer shows.
    pub fn state(&self) -> &ExplainState {
        &self.state
    }

    /// The Raw tab's text, "" without a plan.
    pub fn raw_text(&self) -> String {
        self.state.plan.as_deref().map(raw_content).unwrap_or_default()
    }

    /// The node count of the header (`flattenExplainPlanNodes(plan.nodes).length`).
    pub fn node_count(&self) -> usize {
        self.state.plan.as_deref().map_or(0, |plan| flatten_explain_plan_nodes(&plan.nodes).len())
    }

    /// The header's type text (EPV:80-82): "POSTGRES · 6 nodes", "MYSQL" for a table-only view.
    pub fn header_label(&self, cx: &gpui_kit::App) -> Option<String> {
        let plan = self.state.plan.as_deref();
        if plan.is_none() && !self.has_table_view() {
            return None;
        }
        let kind = plan.map_or("MYSQL", |plan| plan.db_type.upper_label());
        Some(match plan {
            Some(_) => {
                format!("{kind} · {}", t_args(cx, "explain.nodeCount", &[("count", &self.node_count().to_string())]))
            }
            None => kind.to_string(),
        })
    }

    /// An error as shown: `translateBackendError` over the stored text (see the module docs).
    pub fn error_text(error: &str, cx: &gpui_kit::App) -> String {
        let translate = |key: &str, args: &[(&str, &str)]| t_args(cx, key, args).to_string();
        translate_backend_error(&translate, error)
    }

    fn reset_tree_ui(&mut self) {
        self.collapsed.clear();
        self.open_details = None;
    }

    fn sync_raw(&mut self) {
        let Some(plan) = self.state.plan.as_ref() else {
            self.raw = None;
            return;
        };
        let key = (self.state.plan_generation, Rc::as_ptr(plan) as usize);
        if self.raw.as_ref().is_none_or(|raw| raw.key != key) {
            self.raw = Some(RawText::build(plan, key));
        }
    }

    /// EPT:`toggleCollapsed`.
    pub fn toggle_collapsed(&mut self, flat_index: usize, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&flat_index) {
            self.collapsed.insert(flat_index);
        }
        cx.notify();
    }

    pub fn is_collapsed(&self, flat_index: usize) -> bool {
        self.collapsed.contains(&flat_index)
    }

    /// The Details button of a tree row: click toggles its popover.
    pub fn toggle_details(&mut self, flat_index: usize, cx: &mut Context<Self>) {
        self.open_details = if self.open_details == Some(flat_index) { None } else { Some(flat_index) };
        cx.notify();
    }

    pub fn close_details(&mut self, cx: &mut Context<Self>) {
        if self.open_details.take().is_some() {
            cx.notify();
        }
    }

    pub fn open_details(&self) -> Option<usize> {
        self.open_details
    }

    /// The Canvas tab: the diagram, re-mounted (selection reset, fit) when it was not shown in the
    /// previous frame.
    fn render_canvas_body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.canvas_mounted = true;
        if !self.canvas_was_mounted {
            self.diagram.update(cx, |diagram, cx| diagram.remount(window, cx));
        }
        div().debug_selector(|| "explain-canvas-body".into()).size_full().child(self.diagram.clone()).into_any_element()
    }
}

// ---------------------------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------------------------

/// The `ANALYZE` / `ACTUAL` badge colours: `bg-green-100 text-green-700`, dark
/// `bg-green-900/30 text-green-300`.
fn badge_colors(theme: &DbxTheme) -> (Rgba, Rgba) {
    if theme.dark {
        (with_opacity(gpui_kit::rgb(0x14532d), 0.3), gpui_kit::rgb(0x86efac))
    } else {
        (gpui_kit::rgb(0xdcfce7), gpui_kit::rgb(0x15803d))
    }
}

/// One segmented button of the header: a `Button size="sm"` at `h-6 px-2 text-xs gap-1`, variant
/// `secondary` when active else `ghost`.
fn segment(
    view: ExplainView,
    glyph: IconName,
    label: SharedString,
    active: bool,
    viewer: &WeakEntity<ExplainViewer>,
    theme: &DbxTheme,
) -> AnyElement {
    let weak = viewer.clone();
    let slug = view.slug();
    let (text, hover_bg) = if active {
        (theme.secondary_foreground, with_opacity(theme.secondary, 0.8))
    } else {
        (theme.foreground, if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted })
    };
    let mut button = h_flex()
        .id(format!("explain-view-{slug}"))
        .debug_selector(move || format!("explain-view-{slug}"))
        .h(ds(24.))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(ds(4.))
        .px(ds(8.))
        .rounded(theme.radius_md)
        .text_size(ds(12.))
        .line_height(ds(16.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .text_color(text)
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg).text_color(text))
        .on_click(move |_, _, cx| {
            weak.update(cx, |viewer, cx| viewer.select_view(view, cx)).ok();
        });
    if active {
        button = button.bg(theme.secondary);
    }
    button.child(icon(glyph, 14., text)).child(label).into_any_element()
}

/// `flex max-w-xl items-start gap-2 rounded border border-destructive/30 bg-destructive/5 px-3 py-2
/// text-sm text-destructive`.
fn error_box(id: &'static str, message: String, theme: &DbxTheme) -> AnyElement {
    h_flex()
        .debug_selector(move || id.to_string())
        .max_w(ds(576.))
        .items_start()
        .gap(ds(8.))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(with_opacity(theme.destructive, 0.3))
        .bg(with_opacity(theme.destructive, 0.05))
        .px(ds(12.))
        .py(ds(8.))
        .text_size(ds(14.))
        .line_height(ds(20.))
        .text_color(theme.destructive)
        .child(div().mt(ds(2.)).child(icon(IconName::CircleAlert, 16., theme.destructive)))
        .child(div().min_w_0().child(message))
        .into_any_element()
}

fn cell(text: impl Into<SharedString>, width: Option<f32>, theme: &DbxTheme) -> gpui_kit::Div {
    let cell = div().px(ds(8.)).py(ds(6.)).min_w_0().child(text.into());
    match width {
        Some(width) => cell.w(ds(width)).flex_shrink_0(),
        None => cell.flex_1(),
    }
    .text_color(theme.foreground)
}

impl gpui_kit::Render for ExplainViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let weak = cx.entity().downgrade();
        let plan = self.state.plan.clone();
        let has_table_view = self.has_table_view();
        let loading = self.state.explaining;
        self.canvas_was_mounted = std::mem::take(&mut self.canvas_mounted);

        let header = self.render_header(plan.as_deref(), has_table_view, &weak, &theme, cx);
        let body = if loading && !(self.view == ExplainView::Table && has_table_view) {
            centered_text("explain-loading", t(cx, "explain.running"), &theme)
        } else if self.view == ExplainView::Table && has_table_view {
            self.render_table_body(&theme, cx)
        } else if let Some(error) = self.state.error.clone() {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                .child(error_box("explain-error", Self::error_text(&error, cx), &theme))
                .into_any_element()
        } else if let Some(plan) = plan {
            match self.view {
                ExplainView::Canvas => {
                    div().flex_1().min_h_0().child(self.render_canvas_body(window, cx)).into_any_element()
                }
                ExplainView::Tree => self.render_tree_body(&plan, &weak, &theme, window, cx),
                ExplainView::Summary => self.render_summary_body(&plan, &theme, cx),
                ExplainView::Raw => self.render_raw_body(&theme, cx),
                // Without a table the watch has already moved the view to Canvas.
                ExplainView::Table => self.render_canvas_body(window, cx),
            }
        } else {
            centered_text("explain-empty", t(cx, "explain.empty"), &theme)
        };

        v_flex()
            .debug_selector(|| "explain-viewer".into())
            .size_full()
            .min_h_0()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(header)
            .child(body)
    }
}

/// `flex-1 min-h-0 flex items-center justify-center text-sm text-muted-foreground`.
fn centered_text(id: &'static str, text: SharedString, theme: &DbxTheme) -> AnyElement {
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .debug_selector(move || id.to_string())
                .text_size(ds(14.))
                .line_height(ds(20.))
                .text_color(theme.muted_foreground)
                .child(text),
        )
        .into_any_element()
}

impl ExplainViewer {
    /// `h-9 shrink-0 border-b px-3 flex items-center gap-2 text-xs` (EPV:75-111).
    fn render_header(
        &self,
        plan: Option<&ParsedExplainPlan>,
        has_table_view: bool,
        weak: &WeakEntity<ExplainViewer>,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = theme.muted_foreground;
        let pill = h_flex()
            .debug_selector(|| "explain-title".into())
            .flex_shrink_0()
            .items_center()
            .gap(ds(4.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.muted)
            .px(ds(8.))
            .py(ds(2.))
            .font_weight(FontWeight::MEDIUM)
            .whitespace_nowrap()
            .child(icon(IconName::GitBranch, 14., theme.foreground))
            .child(t(cx, "explain.title"));
        let mut header = h_flex()
            .id("explain-header")
            .debug_selector(|| "explain-header".into())
            .h(ds(36.))
            .flex_shrink_0()
            .items_center()
            .gap(ds(8.))
            .px(ds(12.))
            .border_b_1()
            .border_color(theme.border)
            .text_size(ds(12.))
            .line_height(ds(16.))
            .overflow_x_scroll()
            .child(pill);
        if let Some(label) = self.header_label(cx) {
            header = header.child(
                div()
                    .debug_selector(|| "explain-type".into())
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_color(muted)
                    .child(label),
            );
        }
        if let Some(label) = plan.and_then(measured_rows_label) {
            let (background, text) = badge_colors(theme);
            header = header.child(
                div()
                    .debug_selector(|| "explain-measured".into())
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .ml(ds(4.))
                    .rounded(ds(4.))
                    .bg(background)
                    .px(ds(6.))
                    .py(ds(2.))
                    .text_size(ds(10.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(text)
                    .child(label),
            );
        }
        header = header.child(div().flex_1().min_w(ds(8.)));
        if plan.is_some() || has_table_view {
            let view = self.view;
            let mut group = h_flex()
                .flex_shrink_0()
                .rounded(theme.radius_md)
                .border_1()
                .border_color(theme.border)
                .bg(with_opacity(theme.muted, 0.4))
                .p(ds(2.));
            if let Some(plan) = plan {
                let raw_glyph = if raw_is_text(plan) { IconName::FileText } else { IconName::Braces };
                for (target, glyph, label) in [
                    (ExplainView::Canvas, IconName::Workflow, t(cx, "explain.canvas")),
                    (ExplainView::Tree, IconName::GitBranch, t(cx, "explain.tree")),
                    (ExplainView::Summary, IconName::Table2, t(cx, "explain.summary")),
                    (ExplainView::Raw, raw_glyph, SharedString::from(raw_format_label(plan))),
                ] {
                    group = group.child(segment(target, glyph, label, view == target, weak, theme));
                }
            }
            if has_table_view {
                group = group.child(segment(
                    ExplainView::Table,
                    IconName::Table2,
                    t(cx, "explain.standardTable"),
                    view == ExplainView::Table,
                    weak,
                    theme,
                ));
            }
            header = header.child(group);
        }
        header.into_any_element()
    }

    /// The Table tab (EPV:117-143): the error box, else a plain table of the result.
    fn render_table_body(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let scroll = div().id("explain-table-scroll").flex_1().min_h_0().overflow_scroll();
        if let Some(error) = self.state.table_error.clone() {
            return scroll
                .child(div().size_full().flex().items_center().justify_center().p(ds(12.)).child(error_box(
                    "explain-table-error",
                    Self::error_text(&error, cx),
                    theme,
                )))
                .into_any_element();
        }
        let Some(result) = self.state.table_result.clone() else {
            return scroll.into_any_element();
        };
        let widths = table_column_widths(&result);
        let total: f32 = widths.iter().sum();
        let header =
            h_flex()
                .debug_selector(|| "explain-table-header".into())
                .bg(with_opacity(theme.muted, 0.7))
                .text_color(theme.muted_foreground)
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .children(
                    result.columns.iter().zip(&widths).map(|(name, width)| {
                        cell(name.clone(), Some(*width), theme).text_color(theme.muted_foreground)
                    }),
                );
        let rows = result.rows.iter().enumerate().map(|(at, row)| {
            h_flex()
                .debug_selector(move || format!("explain-table-row-{at}"))
                .border_t_1()
                .border_color(theme.border)
                .whitespace_nowrap()
                .children((0..result.columns.len()).map(|column| {
                    cell(table_cell_at(row, column), Some(widths[column]), theme).text_color(theme.muted_foreground)
                }))
        });
        scroll
            .child(
                div().p(ds(12.)).child(
                    v_flex()
                        .min_w_full()
                        .w(ds(total))
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(theme.border)
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .child(header)
                        .children(rows),
                ),
            )
            .into_any_element()
    }

    /// The Tree tab: `mx-auto max-w-5xl space-y-px p-2`.
    fn render_tree_body(
        &mut self,
        plan: &ParsedExplainPlan,
        weak: &WeakEntity<ExplainViewer>,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ui = TreeUi { collapsed: &self.collapsed, open_details: self.open_details, anchors: &self.anchors };
        let mut next = 0;
        let mut nodes = v_flex().mx_auto().max_w(ds(1024.)).w_full().gap(ds(1.)).p(ds(8.));
        for node in &plan.nodes {
            nodes = nodes.child(render_tree_node(node, next, &ui, weak, theme, window, cx));
            next += super::tree::subtree_len(node);
        }
        div().id("explain-tree-scroll").flex_1().min_h_0().overflow_scroll().child(nodes).into_any_element()
    }

    /// The Summary tab: `p-3` around a bordered `min-w-[760px]` table (EPV:156-185).
    fn render_summary_body(
        &mut self,
        plan: &ParsedExplainPlan,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Fixed widths stand in for HTML's auto layout (a parity gap); the details column takes the
        // rest of the 760 px minimum.
        let columns: [(&str, f32); 5] = [
            ("explain.node", 220.),
            ("explain.relation", 120.),
            ("explain.index", 110.),
            ("explain.cost", 90.),
            ("explain.rows", 80.),
        ];
        let header = h_flex()
            .debug_selector(|| "explain-summary-header".into())
            .bg(with_opacity(theme.muted, 0.7))
            .font_weight(FontWeight::MEDIUM)
            .children(
                columns
                    .iter()
                    .map(|(key, width)| cell(t(cx, key), Some(*width), theme).text_color(theme.muted_foreground)),
            )
            .child(cell(t(cx, "explain.details"), None, theme).min_w(ds(140.)).text_color(theme.muted_foreground));
        let rows = summary_rows(&plan.nodes).into_iter().enumerate().map(|(at, row)| {
            let name = cell(String::new(), Some(columns[0].1), theme)
                .pl(ds(summary_indent(row.depth)))
                .font_weight(FontWeight::MEDIUM)
                .child(div().debug_selector(move || format!("explain-summary-name-{at}")).child(row.title));
            let muted = theme.muted_foreground;
            h_flex()
                .debug_selector(move || format!("explain-summary-row-{at}"))
                .border_t_1()
                .border_color(theme.border)
                .child(name)
                .child(cell(row.relation, Some(columns[1].1), theme).text_color(muted))
                .child(cell(row.index, Some(columns[2].1), theme).text_color(muted))
                .child(cell(row.cost, Some(columns[3].1), theme))
                .child(cell(row.rows, Some(columns[4].1), theme))
                .child(cell(row.details, None, theme).min_w(ds(140.)).text_color(muted))
        });
        div()
            .id("explain-summary-scroll")
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .child(
                div().p(ds(12.)).child(
                    v_flex()
                        .min_w(ds(760.))
                        .w_full()
                        .rounded(theme.radius_md)
                        .border_1()
                        .border_color(theme.border)
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .child(header)
                        .children(rows),
                ),
            )
            .into_any_element()
    }

    /// The Raw tab: a bordered, scrolling block of monospace lines.
    fn render_raw_body(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some(raw) = self.raw.as_ref() else {
            return div().flex_1().min_h_0().into_any_element();
        };
        let lines = raw.lines.clone();
        let count = lines.len();
        let longest = raw.longest;
        let mono = cx.theme().mono_font_family.clone();
        let content_height = count as f32 * RAW_LINE_HEIGHT + 24. + 2.;
        let list = uniform_list(
            "explain-raw-lines",
            count,
            cx.processor(move |_, range: std::ops::Range<usize>, _, _| {
                range
                    .map(|at| {
                        div().h(ds(RAW_LINE_HEIGHT)).whitespace_nowrap().child(lines[at].clone()).into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.raw_scroll)
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(Some(longest))
        .size_full();
        div()
            .flex_1()
            .min_h_0()
            .p(ds(12.))
            .child(
                div()
                    .debug_selector(|| "explain-raw".into())
                    .h(ds(content_height))
                    .max_h(relative(1.))
                    .w_full()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.border)
                    .bg(with_opacity(theme.muted, 0.3))
                    .p(ds(12.))
                    .font_family(mono)
                    .text_size(ds(12.))
                    .line_height(ds(RAW_LINE_HEIGHT))
                    .child(list),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn plan(db_type: ExplainDbType, raw: Value, details: &[&str]) -> ParsedExplainPlan {
        let node = ExplainPlanNode {
            id: "0".into(),
            title: "Scan".into(),
            node_type: "Scan".into(),
            details: details.iter().map(|d| d.to_string()).collect(),
            ..Default::default()
        };
        ParsedExplainPlan { db_type, raw, nodes: vec![node] }
    }

    #[test]
    fn settle_view_defaults_mysql_table_when_no_plan() {
        use ExplainView::*;
        // EPV:32: loading over, a table result and no plan.
        assert_eq!(settle_view(Canvas, true, true, false, false), Table);
        assert_eq!(settle_view(Tree, true, true, false, false), Table);
        // Still loading: regular MySQL waits for the JSON EXPLAIN.
        assert_eq!(settle_view(Canvas, true, true, false, true), Canvas);
        // A plan keeps the user's tab.
        assert_eq!(settle_view(Tree, true, true, true, false), Tree);
        // A table error alone does not force the Table tab.
        assert_eq!(settle_view(Canvas, true, false, false, false), Canvas);
    }

    #[test]
    fn table_view_falls_back_to_canvas() {
        use ExplainView::*;
        // EPV:30.
        assert_eq!(settle_view(Table, false, false, true, false), Canvas);
        assert_eq!(settle_view(Table, false, false, false, true), Canvas);
        assert_eq!(settle_view(Table, true, true, true, false), Table);
        assert_eq!(settle_view(Raw, false, false, true, false), Raw);
    }

    #[test]
    fn raw_label_xml_text_json() {
        let json_plan = plan(ExplainDbType::Postgres, json!([{"Plan": {}}]), &[]);
        assert_eq!(raw_format_label(&json_plan), "JSON");
        assert!(!raw_is_text(&json_plan));
        let text_plan = plan(ExplainDbType::Oracle, json!("PLAN TABLE OUTPUT"), &[]);
        assert_eq!(raw_format_label(&text_plan), "TEXT");
        assert!(raw_is_text(&text_plan));
        // SQL Server is XML whatever the raw is (EPV:56).
        let xml_plan = plan(ExplainDbType::Sqlserver, json!("<ShowPlanXML/>"), &[]);
        assert_eq!(raw_format_label(&xml_plan), "XML");
        // A MySQL plan whose cell was not JSON keeps the string and is TEXT.
        assert_eq!(raw_format_label(&plan(ExplainDbType::Mysql, json!("not json"), &[])), "TEXT");
        // The Raw text: "" for null or empty, a string as is, JSON pretty-printed.
        assert_eq!(raw_content(&plan(ExplainDbType::Mysql, Value::Null, &[])), "");
        assert_eq!(raw_content(&plan(ExplainDbType::Oracle, json!(""), &[])), "");
        assert_eq!(raw_content(&text_plan), "PLAN TABLE OUTPUT");
        assert_eq!(raw_content(&plan(ExplainDbType::Postgres, json!({"a": 1}), &[])), "{\n  \"a\": 1\n}");
    }

    #[test]
    fn measured_label_analyze_actual() {
        let actual = ["Actual Rows: 3"];
        assert_eq!(measured_rows_label(&plan(ExplainDbType::Postgres, Value::Null, &actual)), Some("ANALYZE"));
        assert_eq!(measured_rows_label(&plan(ExplainDbType::Sqlserver, Value::Null, &actual)), Some("ACTUAL"));
        // No measured rows: nothing, even on PostgreSQL.
        assert_eq!(measured_rows_label(&plan(ExplainDbType::Postgres, Value::Null, &["Filter: x"])), None);
        // Only PostgreSQL and SQL Server qualify.
        assert_eq!(measured_rows_label(&plan(ExplainDbType::Mysql, Value::Null, &actual)), None);
        assert_eq!(measured_rows_label(&plan(ExplainDbType::Oracle, Value::Null, &actual)), None);
        // A per-execution figure counts.
        assert_eq!(
            measured_rows_label(&plan(ExplainDbType::Sqlserver, Value::Null, &["Actual Rows Per Execution: 2"])),
            Some("ACTUAL")
        );
    }

    #[test]
    fn table_cell_cases_replay_fixture() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/explain-parity.json")).expect("fixture");
        let cases = fixture["canvas"]["tableCellText"].as_array().expect("tableCellText");
        assert!(cases.len() >= 12, "{} cases", cases.len());
        for case in cases {
            let expected = case["text"].as_str().expect("text");
            let value = &case["value"];
            let got = if case["isUndefined"].as_bool().expect("isUndefined") {
                // A missing cell: the row is shorter than the column index.
                table_cell_at(&[], 0)
            } else {
                table_cell_text(value)
            };
            assert_eq!(got, expected, "value {value}");
        }
    }

    #[test]
    fn summary_cells_use_dash_and_join() {
        let mut node = ExplainPlanNode { title: "A".into(), ..Default::default() };
        node.relation = Some(String::new());
        node.cost = Some("1..2".into());
        node.details = vec!["x".into(), "y: z".into()];
        let mut child = ExplainPlanNode { title: "B".into(), ..Default::default() };
        child.index = Some("idx".into());
        node.children.push(child);
        let rows = summary_rows(&[node]);
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[0].depth, rows[1].depth), (0, 1));
        assert_eq!(rows[0].relation, "-");
        assert_eq!(rows[0].index, "-");
        assert_eq!(rows[0].cost, "1..2");
        assert_eq!(rows[0].rows, "-");
        assert_eq!(rows[0].details, "x; y: z");
        assert_eq!(rows[1].details, "-");
        assert_eq!(rows[1].index, "idx");
        assert_eq!(summary_indent(0), 8.);
        assert_eq!(summary_indent(3), 62.);
    }
}
