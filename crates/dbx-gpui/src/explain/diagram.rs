//! The Canvas tab: the plan diagram (`ExplainPlanDiagram.vue`, "EPD", plan P4.1 Task 8) on the
//! `widgets::canvas` surface. Cards are real elements built with `item(..)`, every length scaled
//! through [`CanvasScale::px`]; edges and their labels are painted in `paint_below`.
//!
//! Rendered text cannot be read back from a gpui test window, so what each card and the inspector
//! show is computed by [`ExplainDiagram::card_text`] and [`ExplainDiagram::inspector_text`] and the
//! drawing uses exactly those values.

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::{h_flex, v_flex, ActiveTheme as _};
use gpui_kit::{
    div, point, prelude::*, px, AnyElement, App, BoxShadow, Context, CursorStyle, Div, Entity, FontWeight,
    HighlightStyle, Pixels, Rems, Rgba, SharedString, StyledText, Subscription, Window,
};

use super::layout::{
    build_plan_canvas, cost_percent, edge_geometry, format_plan_rows, heat_level, hottest, row_mismatch, EdgeGeometry,
    HeatLevel, PlanCanvasLayout, PlanCategory, NODE_H, NODE_W,
};
use super::model::{detail_entries, DetailEntry, ExplainPlanNode, ParsedExplainPlan};
use super::parse::flatten_explain_plan_nodes;
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::result_pane::icon;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::canvas::{pan_zoom_surface, CanvasConfig, CanvasScale, PanZoomCanvas, SceneRect, TextAnchor};
use crate::workspace::metrics::ds;
use crate::workspace::with_tooltip;

/// `md:` breakpoint (Tailwind), in design px of the window width (`hidden ... md:flex`, EPD:279).
const MD_BREAKPOINT: f32 = 768.;
/// `w-72`.
const INSPECTOR_WIDTH: f32 = 288.;

// ---------------------------------------------------------------------------------------------
// Palette (EPD:16-70)
// ---------------------------------------------------------------------------------------------

/// `CATEGORY_COLORS` (EPD:16-28); `Other` follows `--muted-foreground`.
pub fn category_color(category: PlanCategory, theme: &DbxTheme) -> Rgba {
    let hex = match category {
        PlanCategory::Result => 0xa78bfa,
        PlanCategory::Sort => 0x38bdf8,
        PlanCategory::Join => 0xf472b6,
        PlanCategory::Tscan => 0xfb923c,
        PlanCategory::Iscan => 0x34d399,
        PlanCategory::Lookup => 0x2dd4bf,
        PlanCategory::Mat => 0x94a3b8,
        PlanCategory::Agg => 0xc084fc,
        PlanCategory::Xchg => 0xfacc15,
        PlanCategory::Mod => 0xf87171,
        PlanCategory::Other => return theme.muted_foreground,
    };
    gpui_kit::rgb(hex)
}

/// `CATEGORY_ICONS` (EPD:30-42).
pub fn category_icon(category: PlanCategory) -> IconName {
    match category {
        PlanCategory::Result => IconName::MonitorCheck,
        PlanCategory::Sort => IconName::ArrowDownWideNarrow,
        PlanCategory::Join => IconName::GitMerge,
        PlanCategory::Tscan => IconName::Table2,
        PlanCategory::Iscan => IconName::ListTree,
        PlanCategory::Lookup => IconName::KeyRound,
        PlanCategory::Mat => IconName::Layers,
        PlanCategory::Agg => IconName::Sigma,
        PlanCategory::Xchg => IconName::Split,
        PlanCategory::Mod => IconName::Pencil,
        PlanCategory::Other => IconName::CircleQuestionMark,
    }
}

/// `HEAT_COLORS` (EPD:58-63).
pub fn heat_color(level: HeatLevel, theme: &DbxTheme) -> Rgba {
    match level {
        HeatLevel::None => theme.muted_foreground,
        HeatLevel::Cool => gpui_kit::rgb(0x22c55e),
        HeatLevel::Warm => gpui_kit::rgb(0xf59e0b),
        HeatLevel::Hot => gpui_kit::rgb(0xef4444),
    }
}

/// `HEAT_BADGE_CLASSES` (EPD:65-70) as (background, text): `bg-green-100 text-green-700`, dark
/// `bg-green-900/30 text-green-300`, and the amber and red equivalents; `none` is `bg-muted
/// text-muted-foreground`.
pub fn heat_badge(level: HeatLevel, theme: &DbxTheme) -> (Rgba, Rgba) {
    let pick = |light: (u32, u32), dark: (u32, u32)| {
        if theme.dark {
            (with_opacity(gpui_kit::rgb(dark.0), 0.3), gpui_kit::rgb(dark.1))
        } else {
            (gpui_kit::rgb(light.0), gpui_kit::rgb(light.1))
        }
    };
    match level {
        HeatLevel::None => (theme.muted, theme.muted_foreground),
        HeatLevel::Cool => pick((0xdcfce7, 0x15803d), (0x14532d, 0x86efac)),
        HeatLevel::Warm => pick((0xfef3c7, 0xb45309), (0x78350f, 0xfcd34d)),
        HeatLevel::Hot => pick((0xfee2e2, 0xb91c1c), (0x7f1d1d, 0xfca5a5)),
    }
}

/// `text-amber-600 dark:text-amber-400` (the mismatch flag).
fn amber(theme: &DbxTheme) -> Rgba {
    gpui_kit::rgb(if theme.dark { 0xfbbf24 } else { 0xd97706 })
}

// ---------------------------------------------------------------------------------------------
// What the cards and the inspector say
// ---------------------------------------------------------------------------------------------

/// The text of one card (EPD:233-265).
#[derive(Clone, Debug, PartialEq)]
pub struct CardText {
    pub title: String,
    /// `costPercent(costShare)`, when there is a share.
    pub badge: Option<String>,
    /// `relation` plus ` [index]` (the index is drawn in the iscan colour).
    pub relation: String,
    /// The part of `relation` that is the `[index]` suffix.
    pub index_range: Option<Range<usize>>,
    /// `Est. rows N`.
    pub est_rows: String,
    /// `rowMismatch`, e.g. `×2.0`.
    pub mismatch: Option<String>,
    pub heat: HeatLevel,
    pub category: PlanCategory,
}

impl CardText {
    /// Everything the card shows, space separated: Vue's `textContent` for substring checks.
    pub fn full(&self) -> String {
        let mut parts = vec![self.title.clone()];
        parts.extend(self.badge.clone());
        parts.push(self.relation.clone());
        parts.push(self.est_rows.clone());
        parts.extend(self.mismatch.clone());
        parts.join(" ")
    }
}

/// The text of the inspector for the selected node (EPD:279-325).
#[derive(Clone, Debug, PartialEq)]
pub struct InspectorText {
    pub title: String,
    pub category: String,
    /// `relation` and ` [index]`, empty when neither exists (the line is then not drawn).
    pub relation: String,
    /// `costPercent(share) || "—"`.
    pub cost_share: String,
    /// `node.cost || "—"`.
    pub cost: String,
    pub est_rows: String,
    pub actual_rows: String,
    pub mismatch: bool,
    pub details: Vec<DetailEntry>,
    pub heat: HeatLevel,
    pub category_kind: PlanCategory,
}

/// A node without its children: the diagram only needs its own fields.
fn lean(node: &ExplainPlanNode) -> ExplainPlanNode {
    ExplainPlanNode {
        id: node.id.clone(),
        title: node.title.clone(),
        node_type: node.node_type.clone(),
        relation: node.relation.clone(),
        index: node.index.clone(),
        cost: node.cost.clone(),
        rows: node.rows.clone(),
        width: node.width.clone(),
        details: node.details.clone(),
        children: Vec::new(),
    }
}

/// `node.nodeType || node.title`.
fn node_title(node: &ExplainPlanNode) -> String {
    if node.node_type.is_empty() {
        node.title.clone()
    } else {
        node.node_type.clone()
    }
}

/// `relation` followed by ` [index]` as the card shows it: `{{ relation || " " }}` then the index
/// span after the collapsed whitespace. Returns the text and the byte range of `[index]`.
fn relation_line(node: &ExplainPlanNode) -> (String, Option<Range<usize>>) {
    let relation = node.relation.as_deref().unwrap_or("");
    match node.index.as_deref().filter(|index| !index.is_empty()) {
        Some(index) if relation.is_empty() => {
            let text = format!("[{index}]");
            let range = 0..text.len();
            (text, Some(range))
        }
        Some(index) => {
            let text = format!("{relation} [{index}]");
            let range = relation.len() + 1..text.len();
            (text, Some(range))
        }
        None => (relation.to_string(), None),
    }
}

// ---------------------------------------------------------------------------------------------
// The entity
// ---------------------------------------------------------------------------------------------

/// The plan diagram: toolbar, canvas, legend and inspector (`ExplainPlanDiagram.vue`).
pub struct ExplainDiagram {
    canvas: Entity<PanZoomCanvas>,
    layout: Rc<PlanCanvasLayout>,
    edges: Rc<Vec<EdgeGeometry>>,
    /// `flattenExplainPlanNodes(nodes)` without the children, indexed by `PlanCanvasNode::flat_index`.
    nodes: Rc<Vec<ExplainPlanNode>>,
    plan: Option<Rc<ParsedExplainPlan>>,
    /// The clicked card (an index into `layout.nodes`), `selectedIndex` (EPD:79).
    selected: Option<usize>,
    generation: Option<u64>,
    /// Whether the last frame was wide enough for the inspector (`md:flex`).
    inspector_shown: bool,
    _canvas_sub: Subscription,
}

impl ExplainDiagram {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        let canvas = cx.new(|cx| PanZoomCanvas::new(CanvasConfig::EXPLAIN, cx));
        // The % label and the culling follow the viewport.
        let sub = cx.observe(&canvas, |_, _, cx| cx.notify());
        Self {
            canvas,
            layout: Rc::new(PlanCanvasLayout::default()),
            edges: Rc::new(Vec::new()),
            nodes: Rc::new(Vec::new()),
            plan: None,
            selected: None,
            generation: None,
            inspector_shown: true,
            _canvas_sub: sub,
        }
    }

    /// EPD:190-197: a new plan (a new generation) resets the selection and requests a fit. The same
    /// plan and generation again changes nothing.
    pub fn set_plan(
        &mut self,
        plan: &Rc<ParsedExplainPlan>,
        generation: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = self.plan.as_ref().is_some_and(|current| Rc::ptr_eq(current, plan));
        if same && self.generation == Some(generation) {
            return;
        }
        self.generation = Some(generation);
        self.plan = Some(plan.clone());
        let layout = build_plan_canvas(&plan.nodes);
        self.edges = Rc::new(layout.edges.iter().map(|edge| edge_geometry(&layout, edge)).collect());
        self.nodes = Rc::new(flatten_explain_plan_nodes(&plan.nodes).into_iter().map(lean).collect());
        let content = SceneRect { x: 0., y: 0., w: layout.width, h: layout.height };
        let hit_rects = layout.nodes.iter().map(|node| card_rect(node.x, node.y)).collect();
        self.layout = Rc::new(layout);
        self.selected = None;
        self.canvas.update(cx, |canvas, cx| {
            canvas.set_content(content, hit_rects, cx);
            canvas.request_fit(window, cx);
        });
        cx.notify();
    }

    /// The host shows the Canvas tab again: Vue re-mounts the component, which resets the selection
    /// and fits (EPD:190-197 with `immediate`).
    pub fn remount(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = None;
        // A new scroll box starts at the top-left (the viewport is not re-created here).
        self.canvas.update(cx, |canvas, cx| {
            canvas.scroll_to(0., 0., cx);
            canvas.request_fit(window, cx);
        });
        cx.notify();
    }

    /// `selected` (EPD:88): the clicked node, else the hottest. An index into the layout's nodes.
    pub fn selected_index(&self) -> Option<usize> {
        self.selected.filter(|index| *index < self.layout.nodes.len()).or_else(|| hottest(&self.layout))
    }

    /// `select(index)` (EPD:142-144).
    pub fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.selected != Some(index) {
            self.selected = Some(index);
            cx.notify();
        }
    }

    pub fn canvas(&self) -> &Entity<PanZoomCanvas> {
        &self.canvas
    }

    pub fn layout(&self) -> &PlanCanvasLayout {
        &self.layout
    }

    /// One geometry per parent-child link (EPD:90-105).
    pub fn edges(&self) -> &[EdgeGeometry] {
        &self.edges
    }

    /// Whether the last frame was at least `md` (768 design px) wide, so the inspector was drawn.
    pub fn inspector_visible(&self) -> bool {
        self.inspector_shown
    }

    /// The node behind a layout index.
    fn plan_node(&self, index: usize) -> Option<&ExplainPlanNode> {
        let flat = self.layout.nodes.get(index)?.flat_index;
        self.nodes.get(flat)
    }

    /// The text of card `index` (EPD:233-265).
    pub fn card_text(&self, index: usize, cx: &App) -> Option<CardText> {
        let item = self.layout.nodes.get(index)?;
        let node = self.plan_node(index)?;
        let (relation, index_range) = relation_line(node);
        Some(CardText {
            title: node_title(node),
            badge: item.cost_share.map(|share| cost_percent(Some(share))),
            relation,
            index_range,
            est_rows: format!("{} {}", t(cx, "explain.estRows"), format_plan_rows(item.rows)),
            mismatch: row_mismatch(item),
            heat: heat_level(item.cost_share),
            category: item.category,
        })
    }

    /// The text of the inspector (EPD:279-325); `None` when the plan has no nodes.
    pub fn inspector_text(&self, cx: &App) -> Option<InspectorText> {
        let index = self.selected_index()?;
        let item = self.layout.nodes.get(index)?;
        let node = self.plan_node(index)?;
        let mut relation = node.relation.clone().unwrap_or_default();
        if let Some(index) = node.index.as_deref().filter(|index| !index.is_empty()) {
            relation.push_str(&format!(" [{index}]"));
        }
        let share = cost_percent(item.cost_share);
        Some(InspectorText {
            title: node_title(node),
            category: t(cx, item.category.label_key()).to_string(),
            relation: relation.trim_start().to_string(),
            cost_share: if share.is_empty() { "—".into() } else { share },
            cost: node.cost.clone().filter(|cost| !cost.is_empty()).unwrap_or_else(|| "—".into()),
            est_rows: format_plan_rows(item.rows),
            actual_rows: format_plan_rows(item.actual_rows),
            mismatch: row_mismatch(item).is_some(),
            details: detail_entries(&node.details),
            heat: heat_level(item.cost_share),
            category_kind: item.category,
        })
    }

    /// `Math.round(zoom * 100)%` (EPD:214).
    pub fn zoom_label(&self, cx: &App) -> String {
        format!("{}%", self.canvas.read(cx).viewport().zoom_percent())
    }

    /// The legend's spans in order (EPD:270-276).
    pub fn legend_texts(cx: &App) -> Vec<String> {
        vec![
            t(cx, "explain.legendHeat").to_string(),
            "< 5%".into(),
            "5–20%".into(),
            "> 20%".into(),
            t(cx, "explain.legendEdge").to_string(),
        ]
    }
}

/// The scene rect of a card at (`x`, `y`).
fn card_rect(x: f32, y: f32) -> SceneRect {
    SceneRect { x, y, w: NODE_W, h: NODE_H }
}

// ---------------------------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------------------------

/// A 1-width border on every side, scaled with the zoom.
fn border_all(element: &mut impl Styled, width: Rems) {
    let widths = &mut element.style().border_widths;
    widths.top = Some(width.into());
    widths.right = Some(width.into());
    widths.bottom = Some(width.into());
    widths.left = Some(width.into());
}

/// `shadow-md`: `0 4px 6px -1px` and `0 2px 4px -2px`, both `rgb(0 0 0 / 0.1)`.
fn shadow_md(scale: CanvasScale, rem: Pixels) -> Vec<BoxShadow> {
    let px_of = |n: f32| scale.px(n).to_pixels(rem);
    let color: gpui_kit::Hsla = gpui_kit::rgba(0x0000001a).into();
    vec![
        BoxShadow {
            color,
            offset: point(px(0.), px_of(4.)),
            blur_radius: px_of(6.),
            spread_radius: px_of(-1.),
            inset: false,
        },
        BoxShadow {
            color,
            offset: point(px(0.), px_of(2.)),
            blur_radius: px_of(4.),
            spread_radius: px_of(-2.),
            inset: false,
        },
    ]
}

/// `ring-2 ring-ring/30`.
fn ring_shadow(scale: CanvasScale, rem: Pixels, theme: &DbxTheme) -> BoxShadow {
    BoxShadow {
        color: with_opacity(theme.ring, 0.3).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: scale.px(2.).to_pixels(rem),
        inset: false,
    }
}

/// What a card needs besides its text.
struct CardStyle<'a> {
    index: usize,
    selected: bool,
    theme: &'a DbxTheme,
    mono: SharedString,
    rem: Pixels,
}

/// One card (EPD:233-265): `212 x 76`, `rounded-lg border bg-card py-1.5 pr-2.5 pl-3`, a 3 px heat
/// bar, the icon tile, the title and cost badge, the relation line and the rows line.
fn card(
    scale: CanvasScale,
    text: &CardText,
    style: CardStyle<'_>,
    diagram: gpui_kit::WeakEntity<ExplainDiagram>,
) -> AnyElement {
    let theme = style.theme;
    let index = style.index;
    let category = category_color(text.category, theme);
    let heat = heat_color(text.heat, theme);
    let (badge_bg, badge_fg) = heat_badge(text.heat, theme);
    let radius = scale.px(8.);

    let mut shadow = Vec::new();
    if style.selected {
        shadow.push(ring_shadow(scale, style.rem, theme));
    }
    let hover_shadow = {
        let mut all = shadow_md(scale, style.rem);
        if style.selected {
            all.push(ring_shadow(scale, style.rem, theme));
        }
        all
    };

    let mut bar = div().absolute().top_0().bottom_0().left_0().w(scale.px(3.)).bg(heat);
    bar.style().corner_radii.top_left = Some(radius.into());
    bar.style().corner_radii.bottom_left = Some(radius.into());

    let tile = div()
        .size(scale.px(20.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(scale.px(4.))
        .bg(with_opacity(category, 0.18))
        .child(icon(category_icon(text.category), 12. * scale.zoom, category));

    let header = h_flex()
        .min_w_0()
        .items_center()
        .gap(scale.px(6.))
        .child(tile)
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(scale.px(12.))
                .line_height(scale.px(16.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(text.title.clone()),
        )
        .children(text.badge.clone().map(|badge| {
            div()
                .flex_shrink_0()
                .rounded(scale.px(4.))
                .px(scale.px(4.))
                .bg(badge_bg)
                .text_color(badge_fg)
                .font_family(style.mono.clone())
                .text_size(scale.px(10.))
                .line_height(scale.px(15.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(badge)
        }));

    let relation_runs: Vec<(Range<usize>, HighlightStyle)> = text
        .index_range
        .clone()
        .map(|range| {
            let color: gpui_kit::Hsla = category_color(PlanCategory::Iscan, theme).into();
            (range, HighlightStyle { color: Some(color), ..Default::default() })
        })
        .into_iter()
        .collect();
    let relation = div()
        .mt(scale.px(4.))
        .w_full()
        .min_w_0()
        .h(scale.px(15.))
        .truncate()
        .font_family(style.mono.clone())
        .text_size(scale.px(10.))
        .line_height(scale.px(15.))
        .text_color(theme.muted_foreground)
        .child(StyledText::new(SharedString::from(text.relation.clone())).with_highlights(relation_runs));

    let rows = h_flex()
        .mt(scale.px(4.))
        .items_center()
        .gap(scale.px(6.))
        .font_family(style.mono.clone())
        .text_size(scale.px(10.))
        .line_height(scale.px(15.))
        .text_color(theme.muted_foreground)
        .child(div().min_w_0().truncate().child(text.est_rows.clone()))
        .children(text.mismatch.clone().map(|flag| {
            div().ml_auto().flex_shrink_0().font_weight(FontWeight::SEMIBOLD).text_color(amber(theme)).child(flag)
        }));

    let mut element = v_flex()
        .id(("plan-card", index))
        .debug_selector(move || format!("plan-card-{index}"))
        .size_full()
        .relative()
        .overflow_hidden()
        .rounded(radius)
        .border_color(if style.selected { theme.ring } else { theme.border })
        .bg(theme.card)
        .text_color(theme.foreground)
        .pt(scale.px(6.))
        .pb(scale.px(6.))
        .pr(scale.px(10.))
        .pl(scale.px(12.))
        .cursor(CursorStyle::Arrow)
        .shadow(shadow)
        .hover(move |style| style.shadow(hover_shadow.clone()))
        .on_click(move |_, _, cx| {
            diagram.update(cx, |diagram, cx| diagram.select(index, cx)).ok();
        });
    border_all(&mut element, scale.px(1.));
    element.child(bar).child(header).child(relation).child(rows).into_any_element()
}

/// A toolbar icon button: `Button variant="ghost" size="xs" class="h-6 px-1.5"`, icon 14 px.
fn tool_button(
    id: &'static str,
    glyph: IconName,
    tooltip: SharedString,
    theme: &DbxTheme,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let hover = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
    let button = h_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .h(ds(24.))
        .px(ds(6.))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(theme.radius_md)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(icon(glyph, 14., theme.foreground));
    with_tooltip(button, true, tooltip).into_any_element()
}

impl ExplainDiagram {
    /// `flex h-8 shrink-0 items-center gap-1 border-b px-2` (EPD:203-215).
    fn render_toolbar(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> AnyElement {
        let canvas = self.canvas.clone();
        let zoom_out = {
            let canvas = canvas.clone();
            tool_button("plan-zoom-out", IconName::ZoomOut, t(cx, "explain.zoomOut"), theme, move |_, cx| {
                canvas.update(cx, |canvas, cx| canvas.zoom_out(cx))
            })
        };
        let fit = {
            let canvas = canvas.clone();
            tool_button("plan-zoom-fit", IconName::Maximize2, t(cx, "explain.zoomFit"), theme, move |_, cx| {
                canvas.update(cx, |canvas, cx| canvas.fit(cx))
            })
        };
        let zoom_in = tool_button("plan-zoom-in", IconName::ZoomIn, t(cx, "explain.zoomIn"), theme, move |_, cx| {
            canvas.update(cx, |canvas, cx| canvas.zoom_in(cx))
        });
        h_flex()
            .debug_selector(|| "plan-toolbar".into())
            .h(ds(32.))
            .flex_shrink_0()
            .items_center()
            .gap(ds(4.))
            .px(ds(8.))
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_1())
            .child(zoom_out)
            .child(fit)
            .child(zoom_in)
            .child(
                div()
                    .debug_selector(|| "plan-zoom-label".into())
                    .ml(ds(4.))
                    .w(ds(40.))
                    .text_right()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(ds(11.))
                    .line_height(ds(16.5))
                    .text_color(theme.muted_foreground)
                    .child(self.zoom_label(cx)),
            )
            .into_any_element()
    }

    /// `flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1 border-t px-3 py-1 text-[11px]`
    /// (EPD:270-276).
    fn render_legend(&self, theme: &DbxTheme, cx: &App) -> AnyElement {
        let texts = Self::legend_texts(cx);
        let swatch = |level: HeatLevel, label: String| {
            h_flex()
                .items_center()
                .gap(ds(4.))
                .child(div().size(ds(8.)).rounded(ds(2.)).bg(heat_color(level, theme)))
                .child(label)
        };
        h_flex()
            .debug_selector(|| "plan-legend".into())
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap_x(ds(12.))
            .gap_y(ds(4.))
            .border_t_1()
            .border_color(theme.border)
            .px(ds(12.))
            .py(ds(4.))
            .text_size(ds(11.))
            .line_height(ds(16.5))
            .text_color(theme.muted_foreground)
            .child(texts[0].clone())
            .child(swatch(HeatLevel::Cool, texts[1].clone()))
            .child(swatch(HeatLevel::Warm, texts[2].clone()))
            .child(swatch(HeatLevel::Hot, texts[3].clone()))
            .child(div().ml(ds(8.)).child(texts[4].clone()))
            .into_any_element()
    }

    /// `hidden w-72 shrink-0 flex-col overflow-auto border-l md:flex` (EPD:279-325).
    fn render_inspector(&self, theme: &DbxTheme, cx: &App) -> AnyElement {
        let aside = v_flex()
            .debug_selector(|| "plan-inspector".into())
            .w(ds(INSPECTOR_WIDTH))
            .h_full()
            .min_h_0()
            .flex_shrink_0()
            .border_l_1()
            .border_color(theme.border)
            // `overflow-auto` (EPD:279): a pane shorter than the header and grid scrolls them.
            .id("plan-inspector-scroll")
            .overflow_y_scroll();
        let Some(text) = self.inspector_text(cx) else {
            return aside
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p(ds(12.))
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .text_color(theme.muted_foreground)
                        .child(t(cx, "explain.inspectorEmpty")),
                )
                .into_any_element();
        };
        let category = category_color(text.category_kind, theme);
        let label = |key: &str| {
            div()
                .text_size(ds(10.))
                .line_height(ds(15.))
                .text_color(theme.muted_foreground)
                .child(t(cx, key).to_uppercase())
        };
        let mono = cx.theme().mono_font_family.clone();
        let value = |text: String| {
            div().min_w_0().truncate().font_family(mono.clone()).font_weight(FontWeight::SEMIBOLD).child(text)
        };
        let cell = |content: Div| div().flex_1().min_w_0().p(ds(8.)).child(content);

        let header = v_flex()
            .border_b_1()
            .border_color(theme.border)
            .p(ds(12.))
            .child(
                h_flex()
                    .items_center()
                    .gap(ds(8.))
                    .child(
                        div()
                            .size(ds(24.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme.radius_md)
                            .bg(with_opacity(category, 0.18))
                            .child(icon(category_icon(text.category_kind), 14., category)),
                    )
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(ds(14.))
                                    .line_height(ds(20.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(text.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(ds(11.))
                                    .line_height(ds(16.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(category)
                                    .child(text.category.clone()),
                            ),
                    ),
            )
            .when(!text.relation.is_empty(), |header| {
                header.child(
                    div()
                        .mt(ds(8.))
                        .truncate()
                        .font_family(mono.clone())
                        .text_size(ds(11.))
                        .line_height(ds(16.5))
                        .text_color(theme.muted_foreground)
                        .child(text.relation.clone()),
                )
            });

        let mut actual = value(text.actual_rows.clone());
        if text.mismatch {
            actual = actual.text_color(amber(theme));
        }
        let grid = v_flex()
            .text_size(ds(12.))
            .line_height(ds(16.))
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .child(
                        cell(
                            v_flex()
                                .child(label("explain.costShare"))
                                .child(value(text.cost_share.clone()).text_color(heat_color(text.heat, theme))),
                        )
                        .border_r_1()
                        .border_b_1()
                        .border_color(theme.border),
                    )
                    .child(
                        cell(v_flex().child(label("explain.cost")).child(value(text.cost.clone())))
                            .border_b_1()
                            .border_color(theme.border),
                    ),
            )
            .child(
                h_flex()
                    .child(
                        cell(v_flex().child(label("explain.estRows")).child(value(text.est_rows.clone())))
                            .border_r_1()
                            .border_color(theme.border),
                    )
                    .child(cell(v_flex().child(label("explain.actualRows")).child(actual))),
            );

        let count = text.details.len();
        let details = (count > 0).then(|| {
            let entries = text.details.iter().enumerate().map(|(at, detail)| {
                let last = at + 1 == count;
                v_flex()
                    .gap(ds(4.))
                    .when(at > 0, |entry| entry.pt(ds(8.)))
                    .when(!last, |entry| entry.pb(ds(8.)).border_b_1().border_color(theme.border))
                    .children(detail.label.clone().map(|label| {
                        div().text_size(ds(11.)).line_height(ds(16.5)).font_weight(FontWeight::MEDIUM).child(label)
                    }))
                    .child(
                        div()
                            .font_family(mono.clone())
                            .text_size(ds(11.))
                            .line_height(ds(20.))
                            .text_color(theme.muted_foreground)
                            .child(detail.value.clone()),
                    )
            });
            v_flex()
                .id("plan-inspector-details")
                .debug_selector(|| "plan-inspector-details".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(ds(12.))
                .child(label("explain.details").mb(ds(8.)))
                .children(entries)
        });

        aside.child(header).child(grid).children(details).into_any_element()
    }
}

impl gpui_kit::Render for ExplainDiagram {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let rem = window.rem_size();
        let width = f32::from(window.viewport_size().width) * 16. / f32::from(rem);
        self.inspector_shown = width >= MD_BREAKPOINT;
        let weak = cx.entity().downgrade();
        let selected = self.selected_index();
        let mono = cx.theme().mono_font_family.clone();

        let edges = self.edges.clone();
        let edge_color = with_opacity(theme.muted_foreground, 0.7);
        let label_color = theme.muted_foreground;
        let label_font = gpui_kit::font(mono.clone());
        let mut surface = pan_zoom_surface("plan-surface", &self.canvas, cx).paint_below(move |paint, window, cx| {
            // Paths first, then every label (EPD:228-231).
            for edge in edges.iter() {
                paint.stroke(&edge.points, edge.width, edge_color, window);
            }
            for edge in edges.iter() {
                let label = SharedString::from(edge.label.clone());
                paint.text(edge.label_at, &label, 10., label_font.clone(), label_color, TextAnchor::End, window, cx);
            }
        });
        for (index, item) in self.layout.nodes.iter().enumerate() {
            let Some(text) = self.card_text(index, cx) else { continue };
            let style = CardStyle { index, selected: selected == Some(index), theme: &theme, mono: mono.clone(), rem };
            let weak = weak.clone();
            surface = surface.item(card_rect(item.x, item.y), |scale| card(scale, &text, style, weak));
        }

        let toolbar = self.render_toolbar(&theme, cx);
        let legend = self.render_legend(&theme, cx);
        let inspector = self.inspector_shown.then(|| self.render_inspector(&theme, cx));

        h_flex()
            .debug_selector(|| "plan-diagram".into())
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(
                // `h_flex` centres its children, so the column needs the full height itself.
                v_flex()
                    .h_full()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(toolbar)
                    .child(div().debug_selector(|| "plan-viewport".into()).flex_1().min_h_0().child(surface))
                    .child(legend),
            )
            .children(inspector)
    }
}
