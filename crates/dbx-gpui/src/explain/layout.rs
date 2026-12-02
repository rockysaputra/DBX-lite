//! The plan-canvas layout (`planCanvas.ts`, plan P4.1 Task 4) plus the diagram's pure helpers
//! (`ExplainPlanDiagram.vue:81-105`, `:131-140`). No GPUI types; JS number semantics are kept by
//! hand (ASCII `\d`/`\b`, JS whitespace, half-up `Math.round`, `toFixed` through `js::to_fixed`).

use std::sync::LazyLock;

use regex::Regex;

use crate::explain::js::to_fixed;
use crate::explain::model::ExplainPlanNode;
use crate::grid::edit::coercion::{js_number_string, js_trim};
use crate::widgets::canvas::ScenePoint;

/// `PlanCanvasCategory` (PC:3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PlanCategory {
    Result,
    Sort,
    Join,
    Tscan,
    Iscan,
    Lookup,
    Mat,
    Agg,
    Xchg,
    Mod,
    Other,
}

impl PlanCategory {
    /// `CATEGORY_LABEL_KEYS` (EPD:44-56).
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Result => "explain.catResult",
            Self::Sort => "explain.catSort",
            Self::Join => "explain.catJoin",
            Self::Tscan => "explain.catTscan",
            Self::Iscan => "explain.catIscan",
            Self::Lookup => "explain.catLookup",
            Self::Mat => "explain.catMat",
            Self::Agg => "explain.catAgg",
            Self::Xchg => "explain.catXchg",
            Self::Mod => "explain.catMod",
            Self::Other => "explain.catOther",
        }
    }

    /// The Vue category string (`"tscan"`, ...), used by the parity fixture.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Result => "result",
            Self::Sort => "sort",
            Self::Join => "join",
            Self::Tscan => "tscan",
            Self::Iscan => "iscan",
            Self::Lookup => "lookup",
            Self::Mat => "mat",
            Self::Agg => "agg",
            Self::Xchg => "xchg",
            Self::Mod => "mod",
            Self::Other => "other",
        }
    }
}

pub const NODE_W: f32 = 212.;
pub const NODE_H: f32 = 76.;
pub const GAP_X: f32 = 84.;
pub const GAP_Y: f32 = 26.;
pub const PAD: f32 = 36.;

/// JS `\s` (WhiteSpace + LineTerminator), as a regex class body.
const WS: &str = r"\t-\r \x{a0}\x{1680}\x{2000}-\x{200a}\x{2028}\x{2029}\x{202f}\x{205f}\x{3000}\x{feff}";

pub(crate) fn is_ws(c: char) -> bool {
    matches!(c, '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

/// `CATEGORY_RULES` (PC:16-29), tried in order against the trimmed, lower-cased node type.
static CATEGORY_RULES: LazyLock<Vec<(Regex, PlanCategory)>> = LazyLock::new(|| {
    // JS `\b` and `.` are ASCII / line-terminator aware; `\d` is `[0-9]`.
    let dot = r"[^\n\r\x{2028}\x{2029}]";
    let rules: Vec<(String, PlanCategory)> = vec![
        (r"^(?:eq_ref|const|system)$".into(), PlanCategory::Lookup),
        (r"^(?:ref|range|index|index_merge|ref_or_null|fulltext)$".into(), PlanCategory::Iscan),
        (r"^all$".into(), PlanCategory::Tscan),
        (format!(r"(?:key|rid|row|rowid|heap)[{WS}]+lookup|table access by {dot}*rowid"), PlanCategory::Lookup),
        (r"hash join|hash match|merge join|nested loops?|nest loop|hash2|cartesian".into(), PlanCategory::Join),
        (r"aggregate|group by|grouping_operation|hagr[0-9]*|sagr[0-9]*|\bagg\b".into(), PlanCategory::Agg),
        (r"sort|ordering_operation".into(), PlanCategory::Sort),
        (r"gather|parallelism|px send|px receive|px block|exchange|repartition|distribute".into(), PlanCategory::Xchg),
        (
            r"^(?:insert|update|delete|replace)\b|^merge$|modifytable|table (?:insert|update|delete|merge)|clustered index (?:insert|update|delete|merge)|load table|\bdml\b"
                .into(),
            PlanCategory::Mod,
        ),
        (r"materiali[sz]|spool|\bhash\b|\bcte\b|temp table transformation|worktable".into(), PlanCategory::Mat),
        (
            r"clustered index scan|seq scan|sequential scan|table scan|table access full|table access storage full|cscn[0-9]*".into(),
            PlanCategory::Tscan,
        ),
        (format!(r"index{dot}*(?:scan|seek)|bitmap heap scan|ssek[0-9]*|csek[0-9]*|bmsk[0-9]*"), PlanCategory::Iscan),
        (r"result|^select\b|select statement|limit|query_block|nset[0-9]*|prjt[0-9]*|union|\btop\b".into(), PlanCategory::Result),
    ];
    rules
        .into_iter()
        .map(|(pattern, category)| (Regex::new(&pattern.replace(r"\b", r"(?-u:\b)")).expect("category rule"), category))
        .collect()
});

/// `categorizePlanNode` (PC:31-41).
pub fn categorize_plan_node(node_type: &str) -> PlanCategory {
    let normalized = js_trim(node_type).to_lowercase();
    if normalized.is_empty() {
        return PlanCategory::Other;
    }
    CATEGORY_RULES
        .iter()
        .find(|(pattern, _)| pattern.is_match(&normalized))
        .map_or(PlanCategory::Other, |(_, category)| *category)
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `parsePlanNumber` (PC:44-60): `^([+-]?[\d,]*\.?\d+)\s*(?:([kmgt])\b)?` on the text after the last "..".
pub fn parse_plan_number(value: Option<&str>) -> Option<f64> {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[+-]?[0-9,]*\.?[0-9]+").expect("plan number"));
    let mut text = js_trim(value?);
    if text.is_empty() {
        return None;
    }
    if let Some(at) = text.rfind("..") {
        text = js_trim(&text[at + 2..]);
    }
    let matched = NUMBER.find(text)?;
    let base: f64 = matched.as_str().replace(',', "").parse().ok().filter(|n: &f64| n.is_finite())?;
    // `\s*(?:([kmgt])\b)?`, case-insensitive on ASCII only.
    let mut rest = text[matched.end()..].trim_start_matches(is_ws).chars();
    let scale = match (rest.next(), rest.next()) {
        (Some(c), after) if !after.is_some_and(is_word) => match c.to_ascii_lowercase() {
            'k' if c.is_ascii() => 1e3,
            'm' if c.is_ascii() => 1e6,
            'g' if c.is_ascii() => 1e9,
            't' if c.is_ascii() => 1e12,
            _ => 1.,
        },
        _ => 1.,
    };
    Some(base * scale)
}

/// The `(\S+)` after the first `keyword` occurrence (ASCII case-insensitive) that has one.
fn token_after(detail: &str, keyword: &Regex) -> Option<String> {
    keyword.find_iter(detail).find_map(|hit| {
        let rest = detail[hit.end()..].trim_start_matches(is_ws);
        let token: String = rest.chars().take_while(|c| !is_ws(*c)).collect();
        (!token.is_empty()).then_some(token)
    })
}

/// `extractActualRows` (PC:62-74): the per-execution detail wins; else the first parseable total.
pub fn extract_actual_rows(node: &ExplainPlanNode) -> Option<f64> {
    static PER_EXECUTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i-u)Actual Rows Per Execution:").expect("per execution"));
    static TOTAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i-u)Actual Rows:").expect("actual rows"));
    let mut total = None;
    for detail in &node.details {
        if let Some(token) = token_after(detail, &PER_EXECUTION) {
            return parse_plan_number(Some(&token));
        }
        if total.is_some() {
            continue;
        }
        if let Some(token) = token_after(detail, &TOTAL) {
            total = parse_plan_number(Some(&token));
        }
    }
    total
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanCanvasNode {
    /// Index in `flatten_explain_plan_nodes` order.
    pub flat_index: usize,
    pub category: PlanCategory,
    pub x: f32,
    pub y: f32,
    pub cost_share: Option<f64>,
    pub rows: Option<f64>,
    pub actual_rows: Option<f64>,
}

/// Indices into `PlanCanvasLayout::nodes`.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanCanvasEdge {
    pub from: usize,
    pub to: usize,
    pub rows: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanCanvasLayout {
    pub nodes: Vec<PlanCanvasNode>,
    pub edges: Vec<PlanCanvasEdge>,
    pub width: f32,
    pub height: f32,
}

struct Builder {
    layout: PlanCanvasLayout,
    /// `selfCosts` in Map insertion order (post-order), as (node index, self cost).
    self_costs: Vec<(usize, f64)>,
    leaf_offset: f32,
}

impl Builder {
    fn place(&mut self, node: &ExplainPlanNode, depth: usize, parent: Option<usize>) -> usize {
        let index = self.layout.nodes.len();
        let rows = parse_plan_number(node.rows.as_deref());
        self.layout.nodes.push(PlanCanvasNode {
            flat_index: index,
            category: categorize_plan_node(&node.node_type),
            x: PAD + depth as f32 * (NODE_W + GAP_X),
            y: 0.,
            cost_share: None,
            rows,
            actual_rows: extract_actual_rows(node),
        });
        if let Some(parent) = parent {
            self.layout.edges.push(PlanCanvasEdge { from: parent, to: index, rows });
        }

        let children: Vec<usize> =
            node.children.iter().map(|child| self.place(child, depth + 1, Some(index))).collect();
        let y = match (children.first(), children.last()) {
            (Some(first), Some(last)) => (self.layout.nodes[*first].y + self.layout.nodes[*last].y) / 2.,
            _ => {
                let y = PAD + self.leaf_offset;
                self.leaf_offset += NODE_H + GAP_Y;
                y
            }
        };
        self.layout.nodes[index].y = y;

        if let Some(cost) = parse_plan_number(node.cost.as_deref()) {
            // Costs are cumulative over the subtree in PG / SQL Server / Oracle (PC:127).
            let child_cost = node
                .children
                .iter()
                .fold(0., |total, child| total + parse_plan_number(child.cost.as_deref()).unwrap_or(0.));
            self.self_costs.push((index, (cost - child_cost).max(0.)));
        }
        index
    }
}

/// `buildPlanCanvas` (PC:99-144); `nodes` are in pre-order.
pub fn build_plan_canvas(roots: &[ExplainPlanNode]) -> PlanCanvasLayout {
    let mut builder = Builder { layout: PlanCanvasLayout::default(), self_costs: Vec::new(), leaf_offset: 0. };
    for root in roots {
        builder.place(root, 0, None);
    }
    let Builder { mut layout, self_costs, .. } = builder;

    let total: f64 = self_costs.iter().fold(0., |sum, (_, cost)| sum + cost);
    if total > 0. {
        for (index, cost) in &self_costs {
            layout.nodes[*index].cost_share = Some(cost / total);
        }
    }

    if layout.nodes.is_empty() {
        return layout;
    }
    layout.width = layout.nodes.iter().fold(0f32, |max, node| max.max(node.x + NODE_W)) + PAD;
    layout.height = layout.nodes.iter().fold(0f32, |max, node| max.max(node.y + NODE_H)) + PAD;
    layout
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeatLevel {
    None,
    Cool,
    Warm,
    Hot,
}

/// `heatLevel` (PC:146-150).
pub fn heat_level(share: Option<f64>) -> HeatLevel {
    match share {
        None => HeatLevel::None,
        Some(share) if share > 0.2 => HeatLevel::Hot,
        Some(share) if share >= 0.05 => HeatLevel::Warm,
        Some(_) => HeatLevel::Cool,
    }
}

/// `edgeStrokeWidth` (PC:152-155).
pub fn edge_stroke_width(rows: Option<f64>) -> f32 {
    match rows {
        Some(rows) if rows.is_finite() => (1.6 + (rows.max(0.) + 1.).log10() * 1.05).max(1.6).min(8.) as f32,
        _ => 1.6,
    }
}

/// `Number.prototype.toFixed` for any number: `to_fixed` covers `x >= 0`; a negative gets a "-"
/// (JS: `x < 0` prints "-" then `toFixed(-x)`), and `-0` prints like `0`.
fn fixed(x: f64, digits: usize) -> String {
    if x < 0. {
        format!("-{}", to_fixed(-x, digits))
    } else {
        to_fixed(x.abs(), digits)
    }
}

/// `Math.round`: ties go toward +infinity.
fn js_round(x: f64) -> f64 {
    let floor = x.floor();
    if x - floor >= 0.5 {
        floor + 1.
    } else {
        floor
    }
}

/// `formatPlanRows` (PC:157-164).
pub fn format_plan_rows(rows: Option<f64>) -> String {
    let Some(rows) = rows.filter(|rows| rows.is_finite()) else {
        return "—".into();
    };
    let trim = |value: String| value.strip_suffix(".0").map(str::to_string).unwrap_or(value);
    let magnitude = rows.abs();
    if magnitude >= 1e6 {
        format!("{}M", trim(fixed(rows / 1e6, 1)))
    } else if magnitude >= 1e3 {
        format!("{}K", trim(fixed(rows / 1e3, 1)))
    } else {
        js_number_string(js_round(rows))
    }
}

/// `costPercent` (EPD:131-133).
pub fn cost_percent(share: Option<f64>) -> String {
    share.map_or_else(String::new, |share| format!("{}%", fixed(share * 100., 1)))
}

/// `rowMismatch` (EPD:136-140): measured rows at least 2x off the estimate.
pub fn row_mismatch(node: &PlanCanvasNode) -> Option<String> {
    let actual = node.actual_rows?;
    let rows = node.rows.filter(|rows| *rows != 0. && !rows.is_nan())?;
    let ratio = actual / rows;
    (ratio >= 2. || ratio <= 0.5).then(|| format!("×{}", fixed(ratio, 1)))
}

/// `hottest` (EPD:81-87): the first node with the largest `costShare ?? -1`.
pub fn hottest(layout: &PlanCanvasLayout) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (index, node) in layout.nodes.iter().enumerate() {
        let share = node.cost_share.unwrap_or(-1.);
        if best.is_none_or(|(_, top)| share > top) {
            best = Some((index, share));
        }
    }
    best.map(|(index, _)| index)
}

/// EPD:91-103: `M start H elbow V end H to`; the label sits at (to.x - 8, endY - 8), anchored end.
#[derive(Clone, Debug, PartialEq)]
pub struct EdgeGeometry {
    /// Start, elbow at the start's y, elbow at the end's y, end.
    pub points: [ScenePoint; 4],
    pub label: String,
    pub label_at: ScenePoint,
    pub width: f32,
}

pub fn edge_geometry(layout: &PlanCanvasLayout, edge: &PlanCanvasEdge) -> EdgeGeometry {
    let from = &layout.nodes[edge.from];
    let to = &layout.nodes[edge.to];
    let start_x = from.x + NODE_W;
    let start_y = from.y + NODE_H / 2.;
    let end_y = to.y + NODE_H / 2.;
    let elbow_x = to.x - GAP_X / 2.;
    EdgeGeometry {
        points: [
            ScenePoint { x: start_x, y: start_y },
            ScenePoint { x: elbow_x, y: start_y },
            ScenePoint { x: elbow_x, y: end_y },
            ScenePoint { x: to.x, y: end_y },
        ],
        label: format_plan_rows(edge.rows),
        label_at: ScenePoint { x: to.x - 8., y: end_y - 8. },
        width: edge_stroke_width(edge.rows),
    }
}
