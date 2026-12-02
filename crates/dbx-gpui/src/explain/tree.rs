//! The explain Tree tab (`ExplainPlanNodeTree.vue`, plan P4.1 Task 7). One row per node with a
//! collapse toggle, the type and cost badges, the actual-rows figure, a two-entry detail preview
//! and a click-triggered details popover. The pure helpers are tested inline; the rows are drawn by
//! [`render_tree_node`] for the [`ExplainViewer`](super::viewer::ExplainViewer).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, AnyElement, App, Bounds, FontWeight, MouseDownEvent, Pixels,
    WeakEntity, Window,
};

use super::layout::is_ws;
use super::model::{detail_entries, DetailEntry, ExplainPlanNode};
use super::viewer::ExplainViewer;
use crate::grid::edit::coercion::{js_number, js_number_string};
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::result_pane::{bounds_probe, icon};
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::{ds, ds_px};

/// The first token after an `Actual Rows:` (`actualRows`, EPT:43-52): `/Actual Rows:\s*(\S+)/`
/// over each detail in turn. Case-sensitive, and the raw token is kept (`"1,200"` stays as is).
pub fn tree_actual_rows(node: &ExplainPlanNode) -> Option<String> {
    const KEYWORD: &str = "Actual Rows:";
    node.details.iter().find_map(|detail| {
        detail.match_indices(KEYWORD).find_map(|(at, _)| {
            let rest = detail[at + KEYWORD.len()..].trim_start_matches(is_ws);
            let token: String = rest.chars().take_while(|c| !is_ws(*c)).collect();
            (!token.is_empty()).then_some(token)
        })
    })
}

/// `Math.round`: ties go up, NaN and the infinities stay as they are.
fn js_round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let floor = x.floor();
    if x - floor >= 0.5 {
        floor + 1.
    } else {
        floor
    }
}

/// The `(N%)` after `a:` (EPT:52, :70): shown when there is an actual figure that differs from the
/// estimate as a string. `N` is `Math.round(Number(actual) / Number(rows) * 100)` with JS `Number`,
/// so a missing estimate gives "NaN%" and an estimate of 0 gives "Infinity%".
pub fn tree_actual_suffix(node: &ExplainPlanNode) -> Option<String> {
    let actual = tree_actual_rows(node)?;
    if node.rows.as_deref() == Some(actual.as_str()) {
        return None;
    }
    let estimate = node.rows.as_deref().map_or(f64::NAN, js_number);
    let percent = js_round(js_number(&actual) / estimate * 100.);
    Some(format!("({}%)", js_number_string(percent)))
}

/// `detailPreviewEntries` (EPT:37): the entries that are not `Actual Rows`, first two.
pub fn detail_preview_entries(details: &[String]) -> Vec<DetailEntry> {
    detail_entries(details).into_iter().filter(|entry| entry.label.as_deref() != Some("Actual Rows")).take(2).collect()
}

/// How many nodes the subtree holds, itself included: the flat index of a node's next sibling.
pub fn subtree_len(node: &ExplainPlanNode) -> usize {
    1 + node.children.iter().map(subtree_len).sum::<usize>()
}

/// The pointer anchors of the "Details" triggers, by flat index. The viewer keeps one map; the
/// popover opens beside the trigger's bounds of the previous frame.
pub type DetailAnchors = RefCell<HashMap<usize, Rc<Cell<Bounds<Pixels>>>>>;

/// What [`render_tree_node`] reads from the viewer.
pub struct TreeUi<'a> {
    /// The collapsed nodes of this plan, by flat index.
    pub collapsed: &'a HashSet<usize>,
    /// The node whose details popover is open.
    pub open_details: Option<usize>,
    pub anchors: &'a DetailAnchors,
}

/// One node and, unless it is collapsed, its children (`ExplainPlanNodeTree.vue` template).
/// `flat_index` is the node's pre-order index in the plan (`flatten_explain_plan_nodes`).
pub fn render_tree_node(
    node: &ExplainPlanNode,
    flat_index: usize,
    ui: &TreeUi,
    viewer: &WeakEntity<ExplainViewer>,
    theme: &DbxTheme,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let collapsed = ui.collapsed.contains(&flat_index);
    let has_children = !node.children.is_empty();
    let foreground = theme.foreground;
    let soft = with_opacity(theme.foreground, 0.8);

    let toggle = if has_children {
        let weak = viewer.clone();
        h_flex()
            .id(("explain-tree-toggle", flat_index))
            .debug_selector(move || format!("explain-tree-toggle-{flat_index}"))
            .size(ds(20.))
            .flex_shrink_0()
            .ml(ds(-4.))
            .items_center()
            .justify_center()
            .rounded(theme.radius_md)
            .cursor_pointer()
            .hover({
                let hover = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
                move |style| style.bg(hover)
            })
            .on_click(move |_, _, cx| {
                weak.update(cx, |viewer, cx| viewer.toggle_collapsed(flat_index, cx)).ok();
            })
            .child(icon(if collapsed { IconName::ChevronRight } else { IconName::ChevronDown }, 12., soft))
            .into_any_element()
    } else {
        div().size(ds(20.)).flex_shrink_0().into_any_element()
    };

    let actual = tree_actual_rows(node);
    let preview = detail_preview_entries(&node.details);
    let entries = detail_entries(&node.details);

    let mut row = h_flex()
        .debug_selector(move || format!("explain-tree-row-{flat_index}"))
        .min_w_0()
        .items_center()
        .gap(ds(4.))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .px(ds(8.))
        .py(ds(4.))
        .text_size(ds(12.))
        .line_height(ds(16.))
        .text_color(foreground)
        .child(toggle)
        .child(
            div()
                .flex_shrink_0()
                .rounded(ds(4.))
                .bg(theme.muted)
                .px(ds(4.))
                .py(ds(2.))
                .font_weight(FontWeight::MEDIUM)
                .child(node.node_type.clone()),
        );
    if let Some(relation) = node.relation.as_deref().filter(|text| !text.is_empty()) {
        row = row
            .child(div().flex_shrink_0().max_w(ds(120.)).truncate().text_color(foreground).child(relation.to_string()));
    }
    if let Some(index) = node.index.as_deref().filter(|text| !text.is_empty()) {
        row = row
            .child(div().flex_shrink_0().font_weight(FontWeight::MEDIUM).text_color(soft).child(format!("[{index}]")));
    }
    for (prefix, value) in [("c", &node.cost), ("e", &node.rows)] {
        if let Some(value) = value.as_deref().filter(|text| !text.is_empty()) {
            row = row.child(div().flex_shrink_0().text_color(soft).child(format!("{prefix}:{value}")));
        }
    }
    if let Some(actual) = actual {
        let suffix = tree_actual_suffix(node).unwrap_or_default();
        row = row.child(
            div()
                .debug_selector(move || format!("explain-tree-actual-{flat_index}"))
                .flex_shrink_0()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(foreground)
                .child(format!("a:{actual}{suffix}")),
        );
    }
    if !preview.is_empty() {
        row = row.child(h_flex().ml(ds(4.)).min_w_0().flex_1().items_center().gap(ds(8.)).text_color(soft).children(
            preview.into_iter().enumerate().map(|(position, entry)| {
                let mut item = h_flex()
                    .debug_selector(move || format!("explain-tree-preview-{flat_index}-{position}"))
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap();
                if let Some(label) = entry.label {
                    item = item.child(
                        div()
                            .flex_shrink_0()
                            .mr(ds(4.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(foreground)
                            .child(format!("{label}:")),
                    );
                }
                item.child(div().min_w_0().truncate().child(entry.value))
            }),
        ));
    }

    let mut popover = None;
    if !entries.is_empty() {
        let anchor = ui.anchors.borrow_mut().entry(flat_index).or_default().clone();
        let weak = viewer.clone();
        let open = ui.open_details == Some(flat_index);
        let details_label = t(cx, "explain.details");
        let trigger = h_flex()
            .id(("explain-tree-details", flat_index))
            .debug_selector(move || format!("explain-tree-details-{flat_index}"))
            .relative()
            .ml_auto()
            .h(ds(20.))
            .flex_shrink_0()
            .items_center()
            .gap(ds(4.))
            .px(ds(6.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(if theme.dark { with_opacity(theme.input, 0.3) } else { theme.background })
            .text_size(ds(11.))
            .line_height(ds(16.))
            .text_color(soft)
            .cursor_pointer()
            .hover({
                let hover = theme.muted;
                move |style| style.bg(hover).text_color(foreground)
            })
            .on_click(move |_, _, cx| {
                weak.update(cx, |viewer, cx| viewer.toggle_details(flat_index, cx)).ok();
            })
            .child(bounds_probe(&anchor))
            .child(icon(IconName::Info, 12., soft))
            .child(details_label);
        row = row.child(trigger);
        if open {
            popover = Some(details_popover(&entries, flat_index, &anchor, viewer, theme, window));
        }
    }

    let mut block = v_flex().child(row).children(popover);
    if has_children && !collapsed {
        let mut next = flat_index + 1;
        let mut children = v_flex()
            .debug_selector(move || format!("explain-tree-children-{flat_index}"))
            .ml(ds(12.))
            .mt(ds(1.))
            .gap(ds(1.))
            .border_l_1()
            .border_color(theme.border)
            .pl(ds(8.));
        for child in &node.children {
            children = children.child(render_tree_node(child, next, ui, viewer, theme, window, cx));
            next += subtree_len(child);
        }
        block = block.child(children);
    }
    block.into_any_element()
}

/// `PopoverContent align="end"`: `w-[min(32rem,calc(100vw-2rem))]`, a scrolling `p-3` body of
/// label / value pairs (`max-h-[min(24rem,calc(100vh-8rem))]`). Selecting text is a parity gap.
fn details_popover(
    entries: &[DetailEntry],
    flat_index: usize,
    anchor: &Rc<Cell<Bounds<Pixels>>>,
    viewer: &WeakEntity<ExplainViewer>,
    theme: &DbxTheme,
    window: &Window,
) -> AnyElement {
    let origin = anchor.get();
    let viewport = window.viewport_size();
    let trigger = anchor.clone();
    let weak = viewer.clone();
    let last = entries.len().saturating_sub(1);
    let rows = entries.iter().enumerate().map(|(position, entry)| {
        let mut row = v_flex().gap(ds(4.)).py(ds(8.)).border_color(theme.border);
        if position == 0 {
            row = row.pt_0();
        }
        if position == last {
            row = row.pb_0();
        } else {
            row = row.border_b_1();
        }
        if let Some(label) = &entry.label {
            row = row.child(
                div()
                    .text_size(ds(11.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.popover_foreground)
                    .child(label.clone()),
            );
        }
        row.child(div().text_size(ds(12.)).line_height(ds(20.)).child(entry.value.clone()))
    });
    let body = v_flex()
        .id(("explain-tree-popover", flat_index))
        .debug_selector(|| "explain-tree-popover".into())
        .occlude()
        .w((viewport.width - ds_px(32., window)).min(ds_px(512., window)))
        .max_h((viewport.height - ds_px(128., window)).min(ds_px(384., window)))
        .overflow_y_scroll()
        .p(ds(12.))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .shadow_md()
        .on_mouse_down_out(move |event: &MouseDownEvent, _, cx| {
            if !trigger.get().contains(&event.position) {
                weak.update(cx, |viewer, cx| viewer.close_details(cx)).ok();
            }
        })
        .children(rows);
    deferred(
        anchored()
            .position(point(origin.right(), origin.bottom() + ds_px(4., window)))
            .anchor(gpui_kit::Anchor::TopRight)
            .snap_to_window_with_margin(ds_px(16., window))
            .child(body),
    )
    .with_priority(2)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(rows: Option<&str>, details: &[&str]) -> ExplainPlanNode {
        ExplainPlanNode {
            id: "0".into(),
            title: "Seq Scan".into(),
            node_type: "Seq Scan".into(),
            rows: rows.map(str::to_string),
            details: details.iter().map(|d| d.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn tree_actual_suffix_follows_js_number() {
        // EPT:52, :70: differing figures give the rounded percentage.
        assert_eq!(tree_actual_suffix(&node(Some("100"), &["Actual Rows: 250"])).as_deref(), Some("(250%)"));
        assert_eq!(tree_actual_suffix(&node(Some("3"), &["Actual Rows: 1"])).as_deref(), Some("(33%)"));
        assert_eq!(tree_actual_suffix(&node(Some("8"), &["Actual Rows: 1"])).as_deref(), Some("(13%)"));
        // Same string: no suffix; a different spelling of the same number still differs.
        assert_eq!(tree_actual_suffix(&node(Some("5"), &["Actual Rows: 5"])), None);
        assert_eq!(tree_actual_suffix(&node(Some("5.0"), &["Actual Rows: 5"])).as_deref(), Some("(100%)"));
        // Number(undefined) is NaN, Number("0") is 0, Number("") is 0.
        assert_eq!(tree_actual_suffix(&node(None, &["Actual Rows: 5"])).as_deref(), Some("(NaN%)"));
        assert_eq!(tree_actual_suffix(&node(Some("0"), &["Actual Rows: 5"])).as_deref(), Some("(Infinity%)"));
        assert_eq!(tree_actual_suffix(&node(Some("0"), &["Actual Rows: 0"])), None);
        assert_eq!(tree_actual_suffix(&node(Some(""), &["Actual Rows: 0"])).as_deref(), Some("(NaN%)"));
        // A non-numeric figure is NaN too, and "1,200" is not a number.
        assert_eq!(tree_actual_suffix(&node(Some("10"), &["Actual Rows: 1,200"])).as_deref(), Some("(NaN%)"));
        // No actual figure, no suffix.
        assert_eq!(tree_actual_suffix(&node(Some("10"), &["Filter: x"])), None);
    }

    #[test]
    fn actual_rows_is_case_sensitive_and_raw() {
        assert_eq!(tree_actual_rows(&node(None, &["Actual Rows:   42 loops"])).as_deref(), Some("42"));
        assert_eq!(tree_actual_rows(&node(None, &["actual rows: 42"])), None);
        assert_eq!(tree_actual_rows(&node(None, &["Actual Rows:", "Actual Rows: 7"])).as_deref(), Some("7"));
        // The regex is unanchored: the first "Actual Rows:" with a token after it wins.
        assert_eq!(tree_actual_rows(&node(None, &["Actual Rows: Actual Rows: 9"])).as_deref(), Some("Actual"));
        assert_eq!(tree_actual_rows(&node(None, &["Actual Rows:"])), None);
        assert_eq!(tree_actual_rows(&node(None, &["x Actual Rows: 1,200"])).as_deref(), Some("1,200"));
    }

    #[test]
    fn preview_drops_actual_rows_and_keeps_two() {
        let details: Vec<String> =
            ["Actual Rows: 10", "Filter: a", "Output: b", "Join: c"].iter().map(|d| d.to_string()).collect();
        let preview = detail_preview_entries(&details);
        assert_eq!(preview.len(), 2);
        assert_eq!(preview[0].label.as_deref(), Some("Filter"));
        assert_eq!(preview[1].label.as_deref(), Some("Output"));
        // An unlabelled entry stays and counts.
        let plain: Vec<String> = ["just text", "Actual Rows: 1", "A: b"].iter().map(|d| d.to_string()).collect();
        assert_eq!(detail_preview_entries(&plain).len(), 2);
    }

    #[test]
    fn subtree_len_counts_the_subtree() {
        let leaf = node(None, &[]);
        let mut mid = node(None, &[]);
        mid.children = vec![leaf.clone(), leaf.clone()];
        let mut root = node(None, &[]);
        root.children = vec![mid, leaf];
        assert_eq!(subtree_len(&root), 5);
    }
}
