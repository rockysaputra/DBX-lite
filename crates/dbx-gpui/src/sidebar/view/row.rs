//! One tree row (`TreeItem.vue:1506-1690`), plus the pure rules that decide its fill.
//!
//! Row box (TI:1510): `flex items-center gap-2 min-h-7 py-1 px-2`, left padding
//! `depth * sidebarIndent + 8` (TI:937), right padding 12 px with a trailing comment (TI:987).
//! Left to right: expander (`-m-0.5 h-4 w-4`, so it takes 12 px of layout) or a 14 px spacer,
//! the 14 px icon, the label, then the right-hand items in TI order.

use crate::workspace::metrics::{ds, ds_px};
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::{h_flex, tooltip::Tooltip};
use gpui_kit::{
    canvas, div, percentage, prelude::*, relative, svg, Animation, AnimationExt as _, AnyElement, AnyView, ClickEvent,
    Context, FontWeight, MouseButton, MouseDownEvent, Render, Rgba, SharedString, TextRun, Transformation, Window,
};

use super::reference_drag::ReferenceDragChip;
use super::selection::{ConnectionCheckbox, SelectModifiers};
use super::tree::SidebarTree;
use super::{display_table_name, ViewSettings};
use crate::database_icon::{connection_icon_type, database_icon};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::sidebar::detail_tooltip::{detail_rows, DetailLabels, DetailRow};
use crate::sidebar::model::FlatRow;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::sidebar::pins::pin_key;
use crate::sidebar::tables::{self, IconColor, TreeIcon};
use crate::theme::{tree_row, with_opacity, DbxTheme};

/// Everything a row reads that does not change between rows of one frame.
pub(super) struct RowEnv {
    pub theme: DbxTheme,
    pub settings: ViewSettings,
    /// The tree holds keyboard focus (`.tree-item-active:focus`).
    pub focused: bool,
    pub row_height: f32,
    /// More than one row is selected (`usesSelectionSetHighlight`, TI:978).
    pub selection_set: bool,
}

/// The row height: Vue's fixed 28 px item (`SIDEBAR_TREE_ROW_HEIGHT`) at the default font size.
/// `min-h-7` grows with the content, so a larger sidebar font gets a taller row
/// (`py-1` plus the line box; the line box is 1.25 x the font size) and nothing is clipped.
pub fn row_height(font_size: f32) -> f32 {
    ((font_size * 1.25).ceil() + 8.).max(28.)
}

/// What decides a row's fill.
#[derive(Clone, Copy, Debug)]
pub struct RowPaintInput {
    pub dark: bool,
    pub foreground: Rgba,
    /// `--accent` and `--sidebar-accent`, the hover fills of object and connection rows.
    pub accent: Rgba,
    pub sidebar_accent: Rgba,
    pub warning_bg: Rgba,
    pub is_connection_row: bool,
    /// The connection colour as an opaque RGB (`hexToRgba` input), if the connection has one.
    pub tint: Option<[u8; 3]>,
    /// `connectionStore.activeConnectionId === node.connectionId` (TI:969).
    pub active_scope: bool,
    /// `selected || multiSelected`.
    pub selected: bool,
    pub focused: bool,
    pub selection_set: bool,
    /// The locate highlight (`.tree-item-highlight`).
    pub highlighted: bool,
}

/// A row's fills: the resting background, the hover background and the multi-selection ring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowPaint {
    pub background: Option<Rgba>,
    pub hover: Option<Rgba>,
    /// The inset 1 px ring of a focused multi-selection (`.tree-item-active--selection-set:focus`).
    pub ring: Option<Rgba>,
}

fn tint_rgba(rgb: [u8; 3], alpha: f32) -> Rgba {
    Rgba { r: rgb[0] as f32 / 255., g: rgb[1] as f32 / 255., b: rgb[2] as f32 / 255., a: alpha }
}

/// The CSS in TI:1762-1879.
/// - A connection colour paints a `::before` tint (0.08, or 0.14 for the active connection; hover
///   0.16 / 0.20; selected 0.18; selected and focused 0.22, but 0.18 in a multi-selection) and
///   forces the row's own hover and active backgrounds transparent.
/// - Otherwise: `hover:bg-accent` (`hover:bg-sidebar-accent` on connection rows), and
///   `.tree-item-active` fills with the grey (unfocused) or blue (focused) selection colours.
/// - A focused multi-selection keeps the neutral fill and draws a 1 px inset ring.
/// - The locate highlight wins over every fill.
pub fn row_paint(input: &RowPaintInput) -> RowPaint {
    let focused_single = input.focused && !input.selection_set;
    let (mut background, mut hover) = match input.tint {
        Some(rgb) => {
            let base = tint_rgba(rgb, if input.active_scope { 0.14 } else { 0.08 });
            let hover = tint_rgba(rgb, if input.active_scope { 0.20 } else { 0.16 });
            if input.selected {
                (Some(tint_rgba(rgb, if focused_single { 0.22 } else { 0.18 })), None)
            } else {
                (Some(base), Some(hover))
            }
        }
        None => {
            if input.selected {
                let fill = if focused_single {
                    tree_row::selected_focused(input.dark)
                } else {
                    tree_row::selected(input.dark)
                };
                (Some(fill), None)
            } else {
                let hover = if input.is_connection_row { input.sidebar_accent } else { input.accent };
                (None, Some(hover))
            }
        }
    };
    if input.highlighted {
        background = Some(input.warning_bg);
        hover = None;
    }
    let ring = (input.selected && input.focused && input.selection_set)
        .then(|| with_opacity(input.foreground, tree_row::selection_ring_alpha(input.dark)));
    RowPaint { background, hover, ring }
}

/// `hexToRgba` (lib/common/color.ts:1-26) without the alpha: `rgb()`, `rgba()`, `#rgb` and `#rrggbb`.
pub fn parse_connection_color(color: &str) -> Option<[u8; 3]> {
    let trimmed = crate::connections::js::trim(color);
    let lower = trimmed.to_ascii_lowercase();
    for (prefix, parts) in [("rgba(", 4), ("rgb(", 3)] {
        if let Some(inner) = lower.strip_prefix(prefix).and_then(|rest| rest.strip_suffix(')')) {
            let fields: Vec<&str> = inner.split(',').map(str::trim).collect();
            if fields.len() != parts {
                return None;
            }
            let channel = |field: &str| {
                (!field.is_empty() && field.bytes().all(|b| b.is_ascii_digit()))
                    .then(|| field.parse::<u32>().unwrap_or(255).min(255) as u8)
            };
            if parts == 4 && !fields[3].bytes().all(|b| b.is_ascii_digit() || b == b'.') {
                return None;
            }
            return Some([channel(fields[0])?, channel(fields[1])?, channel(fields[2])?]);
        }
    }
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    let full: String = match hex.len() {
        3 => hex.chars().flat_map(|c| [c, c]).collect(),
        6 => hex.to_string(),
        _ => return None,
    };
    if !full.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(&full, 16).ok()?;
    Some([(value >> 16) as u8, (value >> 8) as u8, value as u8])
}

/// `treeGroupNodeTypes` (lib/sidebar/treeNodeGroup.ts): folders whose label is an i18n key.
fn is_group_label(node_type: &NodeType) -> bool {
    matches!(
        node_type.as_str(),
        "group-columns"
            | "group-indexes"
            | "group-fkeys"
            | "group-triggers"
            | "group-events"
            | "group-constraints"
            | "group-table-partitions"
            | "group-table-subpartitions"
            | "group-tables"
            | "group-dolt-system-tables"
            | "group-views"
            | "group-materialized-views"
            | "group-procedures"
            | "group-functions"
            | "group-sequences"
            | "group-synonyms"
            | "group-jobs"
            | "group-packages"
            | "group-types"
            | "group-partitions"
            | "group-extensions"
            | "group-tablespaces"
            | "group-datafiles"
            | "type-attributes"
            | "type-methods"
    )
}

/// The folders whose row shows `objectCount` (TI:1601-1624): the group labels except Extensions,
/// Tablespaces and Datafiles, plus the type attribute and method folders.
fn shows_object_count(node_type: &NodeType) -> bool {
    is_group_label(node_type)
        && !matches!(node_type.as_str(), "group-extensions" | "group-tablespaces" | "group-datafiles")
}

/// `visibleLabel` (TI:450-456) with `displayLabel` (TI:421-440).
pub(super) fn visible_label(node: &TreeNode, settings: &ViewSettings, cx: &gpui_kit::App) -> String {
    let base = match node.node_type.as_str() {
        "table"
        | "view"
        | "materialized_view"
        | "mongo-collection"
        | "dynamodb-table"
        | "vector-collection"
        | "elasticsearch-index" => display_table_name(&node.label, &settings.hidden_table_prefixes),
        "load-more" => t(cx, &node.label).to_string(),
        "object-browser" => {
            t_args(cx, &node.label, &[("count", &node.object_count.unwrap_or(0).to_string())]).to_string()
        }
        "user-admin" | "linked-server-root" | "saved-sql-root" => t(cx, &node.label).to_string(),
        _ if node.label == "tree.defaultDatabase" => t(cx, &node.label).to_string(),
        _ if is_group_label(&node.node_type) => t(cx, &node.label).to_string(),
        _ => node.label.clone(),
    };
    if node.valid == Some(false) {
        format!("{base} · INVALID")
    } else {
        base
    }
}

/// `sidebarTreeNodeComment` (lib/sidebar/sidebarTreeItemLayout.ts:111-118) gated by the info mode
/// (TI:849-852).
pub fn trailing_comment(node: &TreeNode, settings: &ViewSettings) -> Option<String> {
    if !settings.info_mode.shows_comments() {
        return None;
    }
    if !matches!(
        node.node_type.as_str(),
        "connection"
            | "schema"
            | "table"
            | "view"
            | "materialized_view"
            | "column"
            | "mongo-collection"
            | "dynamodb-table"
            | "vector-collection"
            | "elasticsearch-index"
    ) {
        return None;
    }
    if node.node_type == NodeType::Connection && !settings.show_connection_notes {
        return None;
    }
    if node.node_type == NodeType::Column {
        if let Some(meta) =
            node.meta.as_ref().and_then(|meta| meta.as_object()).filter(|meta| meta.contains_key("comment"))
        {
            return meta
                .get("comment")
                .and_then(|comment| comment.as_str())
                .filter(|c| !c.is_empty())
                .map(str::to_string);
        }
    }
    node.comment.clone().filter(|comment| !comment.is_empty())
}

/// `canTreeNodeShowExpander` with TI:814-826.
pub fn can_show_expander(node: &TreeNode) -> bool {
    let explicit_container = (node.node_type == NodeType::Package && node.children.is_some())
        || node.extra.get("xuguTypeMembersExpandable").and_then(|v| v.as_bool()) == Some(true);
    can_show_expander_with(node, explicit_container)
}

/// `canTreeNodeShowExpander({ type, childCount, explicitContainer })`.
pub fn can_show_expander_with(node: &TreeNode, explicit_container: bool) -> bool {
    let child_count = node.children.as_ref().map_or(0, Vec::len);
    if tables::is_leaf_type(&node.node_type) && !(node.node_type == NodeType::Package && explicit_container) {
        return false;
    }
    // R10 (temporary, P5.5 T2): a `mongo-collection` row is a leaf while `mongo_collection_nodes` leaves
    // `children: None`; P5.8 T2 sets `Some(vec![])` and this clause stops matching.
    if node.node_type.as_str() == "mongo-collection" && node.children.is_none() {
        return false;
    }
    if node.node_type == NodeType::Type {
        return node.extra.get("hasMembers").and_then(|v| v.as_bool()) == Some(true)
            || explicit_container
            || child_count > 0;
    }
    !(child_count == 0
        && matches!(node.node_type.as_str(), "saved-sql-root" | "saved-sql-folder")
        && !explicit_container)
}

fn rgb8(r: u8, g: u8, b: u8) -> Rgba {
    Rgba { r: r as f32 / 255., g: g as f32 / 255., b: b as f32 / 255., a: 1. }
}

fn icon_color(color: IconColor, theme: &DbxTheme) -> Rgba {
    match color {
        IconColor::Rgb([r, g, b]) => rgb8(r, g, b),
        IconColor::MutedForeground => theme.muted_foreground,
        IconColor::Primary => theme.primary,
    }
}

fn palette(name: &str) -> Rgba {
    let [r, g, b] = tables::palette(name).unwrap_or([128, 128, 128]);
    rgb8(r, g, b)
}

/// The spinning `Loader2`.
fn spinner(id: SharedString, size: f32, color: Rgba) -> impl IntoElement {
    div().flex_shrink_0().child(
        svg().path(IconName::LoaderCircle.path()).size(ds(size)).text_color(color).with_animation(
            id,
            Animation::new(Duration::from_secs(1)).repeat(),
            |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
        ),
    )
}

fn glyph(icon: IconName, size: f32, color: Rgba) -> gpui_kit::Svg {
    svg().path(icon.path()).size(ds(size)).flex_shrink_0().text_color(color)
}

/// A tooltip that draws nothing: the label fits, so Vue's `LightTooltip` is disabled (TI:628-632).
struct NoTooltip;

impl Render for NoTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl SidebarTree {
    fn selection_flags(&self, id: &str) -> (bool, bool) {
        let selected = self.state.selected.as_deref() == Some(id);
        let multi = self.state.selection.iter().any(|selected_id| selected_id == id);
        (selected, multi)
    }

    pub(super) fn is_pinned(&self, node: &TreeNode) -> bool {
        node.pinned == Some(true) || self.pinned_set.contains(&node.id) || self.pinned_set.contains(&pin_key(node))
    }

    /// `isSidebarDatabaseOpened` (sidebarDatabaseOpenState.ts:7-10) without the open-tab keys.
    fn database_open(&self, node: &TreeNode) -> bool {
        matches!(node.node_type.as_str(), "database" | "mongo-db" | "vector-database")
            && node.connection_id.is_some()
            && node.database.is_some()
            && self.state.loaded.contains(&node.id)
    }

    /// `isNodeDefaultDatabase` (TI:830-836, `connectionStore.isDefaultDatabase`).
    pub(super) fn is_default_database(&self, node: &TreeNode, config: Option<&ConnectionConfig>) -> bool {
        let (Some(config), Some(database)) = (config, node.database.as_deref()) else { return false };
        if !matches!(node.node_type.as_str(), "database" | "redis-db" | "mongo-db") {
            return false;
        }
        if config.db_type.as_str() == "cloudflare-d1" {
            return database == "main";
        }
        config.database.as_deref() == Some(database) && !database.is_empty()
    }

    /// `isNodeDefaultSchema` (TI:837-839).
    pub(super) fn is_default_schema(&self, node: &TreeNode, config: Option<&ConnectionConfig>) -> bool {
        let (Some(config), Some(schema)) = (config, node.schema.as_deref()) else { return false };
        node.node_type == NodeType::Schema && !schema.is_empty() && config.default_schema.as_deref() == Some(schema)
    }

    /// `showProductionBadge` (TI:223-227) for the non-Nacos types: a production connection, or a
    /// database the connection marks as production.
    fn shows_production_badge(&self, node: &TreeNode, config: Option<&ConnectionConfig>) -> bool {
        let Some(config) = config else { return false };
        if !matches!(node.node_type.as_str(), "connection" | "database" | "redis-db" | "mongo-db") {
            return false;
        }
        if config.is_production {
            return true;
        }
        let normalise = |value: &str| {
            let trimmed = crate::connections::js::trim(value);
            let trimmed = trimmed.strip_prefix(['`', '"', '[']).unwrap_or(trimmed);
            trimmed.strip_suffix(['`', '"', ']']).unwrap_or(trimmed).to_lowercase()
        };
        let database = normalise(node.database.as_deref().unwrap_or_default());
        !database.is_empty() && config.production_databases.iter().any(|marked| normalise(marked) == database)
    }

    /// One row, or a sticky copy of it (`sticky`: the overlay header, with its own ids).
    pub(super) fn render_row(&self, row: &FlatRow, sticky: bool, env: &RowEnv, cx: &mut Context<Self>) -> AnyElement {
        // While a filter is on the list shows the filtered copy of the row.
        let Some(node) = self.display_node(&row.id) else { return div().into_any_element() };
        let theme = env.theme;
        let settings = &env.settings;
        let id = node.id.clone();
        let rid = format!("{}-{id}", if sticky { "sidebar-sticky" } else { "sidebar-row" });
        let is_connection = node.node_type == NodeType::Connection;
        let config = node.connection_id.as_deref().and_then(|connection_id| self.config(connection_id));
        let expanded = self.row_expanded(&id);
        let loading = self.state.loading.contains(&id) || node.is_loading == Some(true);
        let (selected, multi_selected) = self.selection_flags(&id);
        let connecting = is_connection
            && node.connection_id.as_deref().is_some_and(|connection_id| self.state.connecting.contains(connection_id));
        let connected = is_connection
            && node.connection_id.as_deref().is_some_and(|connection_id| self.state.connected.contains(connection_id));
        let error = is_connection
            && node.connection_id.as_deref().is_some_and(|connection_id| self.state.errors.contains_key(connection_id));
        let database_open = self.database_open(node);
        let comment = trailing_comment(node, settings);
        let label_text = visible_label(node, settings, cx);
        let tint = config.and_then(|config| config.color.as_deref()).and_then(parse_connection_color);
        let active_scope = node.connection_id.is_some() && node.connection_id == self.active_connection;

        let mut paint = row_paint(&RowPaintInput {
            dark: theme.dark,
            foreground: theme.foreground,
            accent: theme.accent,
            sidebar_accent: theme.sidebar_accent,
            warning_bg: theme.warning_bg,
            is_connection_row: is_connection,
            tint,
            active_scope,
            selected: selected || multi_selected,
            focused: env.focused,
            selection_set: env.selection_set,
            highlighted: self.highlighted.as_deref() == Some(id.as_str()),
        });
        // The locate flash fades out (`.tree-item-highlight { transition: background-color .28s }`).
        if let Some(alpha) = self.highlight_fade(&id) {
            paint.background = Some(with_opacity(theme.warning_bg, alpha));
            paint.hover = None;
        }

        // Expander (TI:1542-1549): the button is 16 px with `-m-0.5` (12 px of layout); a leaf
        // keeps a 14 px spacer.
        let expander: AnyElement = if can_show_expander(node) {
            let toggle_id = id.clone();
            let inner: AnyElement = if loading {
                div()
                    .debug_selector({
                        let selector = format!("{rid}-spinner");
                        move || selector
                    })
                    .child(spinner(SharedString::from(format!("{rid}-spin")), 14., theme.muted_foreground))
                    .into_any_element()
            } else {
                let (icon, name) = if expanded {
                    (IconName::ChevronDown, "chevron-down")
                } else {
                    (IconName::ChevronRight, "chevron-right")
                };
                div()
                    .debug_selector({
                        let selector = format!("{rid}-{name}");
                        move || selector
                    })
                    .child(glyph(icon, 14., theme.muted_foreground))
                    .into_any_element()
            };
            let hover_bg = theme.muted;
            let hover_fg = theme.foreground;
            div()
                .id(SharedString::from(format!("{rid}-expander")))
                .debug_selector({
                    let selector = format!("{rid}-expander");
                    move || selector
                })
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .size(ds(16.))
                .mx(ds(-2.))
                .my(ds(-2.))
                .rounded(ds(2.))
                .text_color(theme.muted_foreground)
                .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                // TI:1413-1423: the chevron selects the row, focuses it and toggles, with no row action.
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus, cx);
                    this.select(&toggle_id, SelectModifiers::default(), cx);
                    this.toggle(&toggle_id, cx);
                }))
                .child(inner)
                .into_any_element()
        } else {
            div()
                .debug_selector({
                    let selector = format!("{rid}-spacer");
                    move || selector
                })
                .size(ds(14.))
                .flex_shrink_0()
                .into_any_element()
        };

        // Icon (TI:1550-1555): `DatabaseIcon` for a connection, the spinner for a loading
        // "load more", else the table icon; a database that is not open yet is dimmed.
        let db_type = config.map(|config| crate::connections::rules::effective_database_type(config).to_string());
        let icon: AnyElement = if is_connection {
            let (type_name, profile) = match config {
                Some(config) => (config.db_type.as_str().to_string(), config.driver_profile.clone()),
                None => (String::new(), None),
            };
            database_icon(connection_icon_type(&type_name, profile.as_deref()), ds(14.), cx)
        } else if node.node_type == NodeType::LoadMore && loading {
            spinner(SharedString::from(format!("{rid}-load-more")), 14., theme.primary).into_any_element()
        } else {
            let primary_key =
                node.meta.as_ref().and_then(|meta| meta.get("is_primary_key")).and_then(|v| v.as_bool()) == Some(true);
            match tables::icon_info(node, expanded, primary_key, db_type.as_deref()) {
                TreeIcon::Database => glyph(IconName::Database, 14., theme.muted_foreground).into_any_element(),
                TreeIcon::Lucide(info) => {
                    let color = icon_color(info.color, &theme);
                    let dimmed = node.node_type == NodeType::Database && !database_open;
                    glyph(info.icon, 14., if dimmed { with_opacity(theme.muted_foreground, 0.65) } else { color })
                        .into_any_element()
                }
            }
        };
        let icon_box = div()
            .debug_selector({
                let selector = format!("{rid}-icon");
                move || selector
            })
            .relative()
            .flex()
            .size(ds(14.))
            .flex_shrink_0()
            .child(icon)
            .when(node.valid == Some(false), |icon_box| {
                // `CircleX h-2.5 w-2.5 -right-1 -bottom-1 rounded-full bg-background text-destructive`.
                icon_box.child(
                    div()
                        .debug_selector({
                            let selector = format!("{rid}-invalid");
                            move || selector
                        })
                        .absolute()
                        .right(ds(-4.))
                        .bottom(ds(-4.))
                        .size(ds(10.))
                        .rounded_full()
                        .bg(theme.background)
                        .child(glyph(IconName::CircleX, 10., theme.destructive)),
                )
            });

        // Label (TI:1568-1581). Weights: wght 480 for connections and groups, 430 for objects,
        // 600 for the login-user schema (TI:1747-1760).
        let is_login_user = node.node_type == NodeType::Schema
            && config.is_some_and(|config| {
                crate::connections::rules::connection_uses_connection_root_schema_mode(config)
                    && !crate::connections::js::trim(&config.username).is_empty()
                    && crate::connections::js::trim(node.schema.as_deref().unwrap_or(&node.label)).to_lowercase()
                        == crate::connections::js::trim(&config.username).to_lowercase()
            });
        let weight = if is_login_user {
            600.
        } else if is_connection || node.node_type == NodeType::ConnectionGroup {
            480.
        } else {
            430.
        };
        let overflowing = Rc::new(Cell::new(false));
        let measured_text: SharedString = label_text.replace('\n', " ").into();
        let font_size = settings.font_size;
        let overflow_map = self.overflow.clone();
        let overflow_id = id.clone();
        let flag = overflowing.clone();
        let label = div()
            .id(SharedString::from(format!("{rid}-label")))
            .debug_selector({
                let selector = format!("{rid}-label");
                move || selector
            })
            .relative()
            .min_w_0()
            .truncate()
            .font_weight(FontWeight(weight))
            .when(is_connection && comment.is_none(), |label| label.flex_1())
            .child(label_text.clone())
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        // The label overflows when its text is wider than the box it got (TI:140-141).
                        let style = window.text_style();
                        let run = TextRun {
                            len: measured_text.len(),
                            font: style.font(),
                            color: style.color,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let shaped = window.text_system().shape_line(
                            measured_text.clone(),
                            ds_px(font_size, window),
                            &[run],
                            None,
                        );
                        let over = shaped.width > bounds.size.width + ds_px(0.5, window);
                        flag.set(over);
                        overflow_map.borrow_mut().insert(overflow_id.clone(), over);
                    },
                )
                .absolute()
                .size_full(),
            );

        // The inline rename input replaces the label (TI:1558-1567).
        let label: AnyElement = if !sticky && self.renaming_id() == Some(id.as_str()) {
            self.render_rename_input(&theme, font_size).into_any_element()
        } else {
            label.into_any_element()
        };
        let drag = self.drag_visual(node);

        // Right-hand items (TI:1586-1635, 1646-1673). A pinned row drags its pin by the handle
        // (`canDragPinnedOrder`, TI:1586-1597); the default database or schema keeps a plain pin.
        let pinned = self.is_pinned(node);
        let pin_handle = pinned && !sticky && self.can_drag_pinned_order(node);
        let pin = pinned.then(|| {
            let pin_id = id.clone();
            let hover_bg = with_opacity(theme.primary, 0.1);
            h_flex()
                .id(SharedString::from(format!("{rid}-pin")))
                .debug_selector({
                    let selector = format!("{rid}-pin");
                    move || selector
                })
                .flex_shrink_0()
                .when(pin_handle, |handle| {
                    handle
                        .size(ds(16.))
                        .items_center()
                        .justify_center()
                        .rounded(ds(2.))
                        .cursor_grab()
                        .hover(move |style| style.bg(hover_bg))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.pinned_mouse_down(&pin_id, event.position);
                            }),
                        )
                        .on_click(|_, _, cx| cx.stop_propagation())
                })
                .child(glyph(IconName::Pin, 12., theme.primary))
        });
        let production = self.shows_production_badge(node, config).then(|| {
            let red = palette("red-500");
            h_flex()
                .debug_selector({
                    let selector = format!("{rid}-production");
                    move || selector
                })
                .h(ds(20.))
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .px_1()
                .rounded(ds(4.))
                .border_1()
                .border_color(with_opacity(red, 0.4))
                .bg(with_opacity(red, 0.1))
                .text_size(ds(10.))
                .line_height(ds(10.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if theme.dark { palette("red-300") } else { palette("red-700") })
                .child(glyph(
                    IconName::ShieldAlert,
                    12.,
                    if theme.dark { palette("red-300") } else { palette("red-700") },
                ))
                .child("PROD")
        });
        let count = shows_object_count(&node.node_type).then_some(node.object_count).flatten().map(|count| {
            div()
                .debug_selector({
                    let selector = format!("{rid}-count");
                    move || selector
                })
                .flex_shrink_0()
                .text_size(ds(10.))
                .text_color(theme.muted_foreground)
                .child(count.to_string())
        });
        let badge = |key: &'static str, name: &'static str| {
            // `Badge variant="secondary" class="h-4 px-1.5 text-[10px]"`.
            div()
                .debug_selector({
                    let selector = format!("{rid}-{name}");
                    move || selector
                })
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .h(ds(16.))
                .px(ds(6.))
                .rounded_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(ds(10.))
                .line_height(ds(10.))
                .font_weight(FontWeight::MEDIUM)
                .bg(theme.secondary)
                .text_color(theme.secondary_foreground)
                .child(t(cx, key))
        };
        let default_database =
            self.is_default_database(node, config).then(|| badge("editor.defaultDatabase", "default-db"));
        let default_schema =
            self.is_default_schema(node, config).then(|| badge("editor.defaultSchema", "default-schema"));

        let connected_dot = connected.then(|| {
            div()
                .debug_selector({
                    let selector = format!("{rid}-dot");
                    move || selector
                })
                .size(ds(6.))
                .flex_shrink_0()
                .rounded_full()
                .bg(palette("green-500"))
        });
        let open_dot = database_open.then(|| {
            div()
                .debug_selector({
                    let selector = format!("{rid}-open-dot");
                    move || selector
                })
                .size(ds(6.))
                .flex_shrink_0()
                .rounded_full()
                .bg(palette("green-500"))
        });
        let read_only = (is_connection && config.is_some_and(|config| config.read_only)).then(|| {
            h_flex()
                .debug_selector({
                    let selector = format!("{rid}-read-only");
                    move || selector
                })
                .h(ds(16.))
                .px_1()
                .flex_shrink_0()
                .items_center()
                .gap(ds(2.))
                .rounded(ds(4.))
                .text_color(theme.muted_foreground)
                .child(glyph(IconName::Lock, 12., theme.muted_foreground))
                .child(div().text_size(ds(10.)).line_height(ds(10.)).child(t(cx, "connection.readOnlyBadge")))
        });
        let error_indicator = error.then(|| {
            let amber = palette("amber-500");
            h_flex()
                .id(SharedString::from(format!("{rid}-error")))
                .debug_selector({
                    let selector = format!("{rid}-error");
                    move || selector
                })
                .size(ds(16.))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(ds(4.))
                .text_color(amber)
                .hover(move |style| style.bg(with_opacity(amber, 0.1)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(glyph(IconName::TriangleAlert, 14., amber))
        });
        let cancel = connecting.then(|| {
            let connection_id = node.connection_id.clone().unwrap_or_default();
            h_flex()
                .id(SharedString::from(format!("{rid}-cancel")))
                .debug_selector({
                    let selector = format!("{rid}-cancel");
                    move || selector
                })
                .ml_auto()
                .size(ds(16.))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(ds(4.))
                .text_color(theme.muted_foreground)
                .hover(move |style| style.bg(with_opacity(theme.secondary, 0.45)).text_color(theme.foreground))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.cancel_connecting(&connection_id, cx);
                }))
                .child(glyph(IconName::X, 12., theme.muted_foreground))
        });

        let comment_el = comment.as_ref().map(|text| {
            // `.sidebar-object-comment`: 0.85em, line-height 1.25, opacity 0.6; `ml-4 min-w-0 flex-1 truncate`.
            div()
                .debug_selector({
                    let selector = format!("{rid}-comment");
                    move || selector
                })
                .ml(ds(16.))
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(ds(font_size * 0.85))
                .line_height(relative(1.25))
                .text_color(theme.muted_foreground)
                .opacity(0.6)
                .child(text.clone())
        });

        // The hover checkbox of a connection row and the tri-state box of a group row
        // (TI:1662-1689): `h-4 w-4 text-muted-foreground/55 opacity-0`, shown on row hover or while
        // a multi-selection is on.
        let group_name = SharedString::from(format!("{rid}-group"));
        let is_group = node.node_type == NodeType::ConnectionGroup;
        let checkbox = (is_connection || is_group).then(|| {
            let (state, pinned) = if is_connection {
                let state = self.connection_checkbox(&id);
                (state, state == ConnectionCheckbox::All || self.connection_multi_select_active())
            } else {
                (self.group_checkbox(&id), self.group_checkbox_pinned(&id))
            };
            let (icon, color) = match state {
                ConnectionCheckbox::All => (IconName::Check, Some(theme.primary)),
                ConnectionCheckbox::Partial => (IconName::Minus, Some(theme.primary)),
                ConnectionCheckbox::None => (IconName::Square, None),
            };
            let target = node.connection_id.clone().unwrap_or_else(|| id.clone());
            let group_id = id.clone();
            let hover_bg = with_opacity(theme.secondary, 0.45);
            let hover_fg = theme.foreground;
            let hover_group = group_name.clone();
            h_flex()
                .id(SharedString::from(format!("{rid}-checkbox")))
                .debug_selector({
                    let selector = format!("{rid}-checkbox");
                    move || selector
                })
                .when(is_group || !connecting, |checkbox| checkbox.ml_auto())
                .size(ds(16.))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(ds(4.))
                .text_color(with_opacity(theme.muted_foreground, 0.55))
                .opacity(if pinned { 1. } else { 0. })
                .group_hover(hover_group, |style| style.opacity(1.))
                .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus, cx);
                    if is_group {
                        this.toggle_group_checkbox(&group_id, cx);
                    } else {
                        this.toggle_connection_checkbox(&target, cx);
                    }
                }))
                .child(
                    svg()
                        .path(icon.path())
                        .size(ds(12.))
                        .flex_shrink_0()
                        .when_some(color, |svg, color| svg.text_color(color)),
                )
        });

        // TI:538-626 `detailTooltip`, TI:1079 `hasDetailTooltip`.
        let detail: Vec<DetailRow> = if settings.show_tooltips
            && (is_connection
                || node.comment.is_some()
                || node.meta.as_ref().is_some_and(|meta| meta.get("comment").is_some()))
        {
            let labels = DetailLabels {
                name: t(cx, "connection.name").to_string(),
                file_path: t(cx, "connection.filePath").to_string(),
                host: t(cx, "connection.host").to_string(),
                database: t(cx, "connection.database").to_string(),
                user: t(cx, "connection.user").to_string(),
                kind: t(cx, "connection.type").to_string(),
                product_version: t(cx, "connection.databaseInfo.productVersion").to_string(),
                note: t(cx, "connection.note").to_string(),
                comment: t(cx, "structureEditor.comment").to_string(),
            };
            detail_rows(node, config, &label_text, &labels)
        } else {
            Vec::new()
        };
        let reference_payload = self.reference_drag_payload(node, cx);

        let click_id = id.clone();
        let down_id = id.clone();
        let menu_id = id.clone();
        let row_el = div()
            .id(SharedString::from(rid.clone()))
            .debug_selector({
                let selector = rid.clone();
                move || selector
            })
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .min_w_0()
            .h(ds(env.row_height))
            .pl(ds(row.depth as f32 * settings.indent + 8.))
            .pr(ds(if comment.is_some() { 12. } else { 8. }))
            .cursor_default()
            .when_some(paint.background, |row_el, color| row_el.bg(color))
            .when_some(paint.hover, |row_el, color| row_el.hover(move |style| style.bg(color)))
            .group(group_name)
            .when(drag.dragging, |row_el| row_el.opacity(0.5))
            .when(drag.inside, |row_el| row_el.bg(with_opacity(theme.primary, 0.05)))
            // TI:1532 `@mousedown`: a connection or group row arms a drag.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, _| this.row_mouse_down(&down_id, event.position)),
            )
            // TI:1464-1469 `@contextmenu`: select the row (unless it is already selected) and open its menu.
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_context_menu(&menu_id, event.position, window, cx);
                }),
            )
            // TI:1529-1530 `@click` / `@dblclick`: the click policy decides what a click does;
            // the row stops the click so the blank-area handler does not clear the selection.
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                this.on_row_click(&click_id, event, window, cx);
            }))
            .when(settings.show_tooltips, |row_el| {
                let text = SharedString::from(label_text.clone());
                let theme = theme;
                let detail = detail.clone();
                row_el.tooltip(move |window, cx| {
                    // TI:538-626: a row with a detail card always shows it (`isTooltipDisabled`);
                    // any other row shows its label only while it overflows.
                    if !detail.is_empty() {
                        let rows = detail.clone();
                        return Tooltip::element(move |_, _| detail_card(&rows, &theme))
                            .p(ds(8.))
                            .rounded(theme.radius_md)
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.popover)
                            .text_color(theme.popover_foreground)
                            .shadow_lg()
                            .build(window, cx);
                    }
                    if !overflowing.get() {
                        return AnyView::from(cx.new(|_| NoTooltip));
                    }
                    let text = text.clone();
                    // `LightTooltip` default surface (workspace `with_tooltip`).
                    Tooltip::element(move |_, _| div().child(text.clone()))
                        .px(ds(12.))
                        .py(ds(6.))
                        .text_size(ds(12.))
                        .line_height(ds(16.))
                        .bg(theme.foreground)
                        .text_color(theme.background)
                        .border_0()
                        .build(window, cx)
                })
            })
            // TI:1222-1228: table, view, database and column rows drag into the SQL editor.
            .when_some(reference_payload, |row_el, payload| {
                row_el.on_drag(payload, |payload, _, _, cx| {
                    let payload = payload.clone();
                    cx.new(|cx| ReferenceDragChip::new(&payload, cx))
                })
            })
            .child(expander)
            .child(icon_box);

        let row_el = match comment_el {
            Some(comment_el) => row_el.child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .child(
                        h_flex()
                            .max_w_full()
                            .min_w_0()
                            .flex_shrink_0()
                            .items_center()
                            .gap_2()
                            .child(label)
                            .children(pin)
                            .children(production)
                            .children(count)
                            .children(default_database)
                            .children(default_schema),
                    )
                    .child(comment_el),
            ),
            None => row_el
                .child(label)
                .children(pin)
                .children(production)
                .children(count)
                .children(default_database)
                .children(default_schema),
        };
        row_el
            .children(connected_dot)
            .children(open_dot)
            .children(read_only)
            .children(error_indicator)
            .children(cancel)
            .children(checkbox)
            // TI:1540-1541: the drop line runs from the row's left padding to `right-2`.
            .when(drag.before || drag.after, |row_el| {
                let line = div()
                    .debug_selector({
                        let selector = format!("{rid}-drop-line");
                        move || selector
                    })
                    .absolute()
                    .left(ds(row.depth as f32 * settings.indent + 8.))
                    .right(ds(8.))
                    .h(ds(2.))
                    .rounded_full()
                    .bg(theme.primary);
                row_el.child(if drag.before { line.top_0() } else { line.bottom_0() })
            })
            // `ring-1 ring-primary/50`.
            .when(drag.inside, |row_el| {
                row_el.child(
                    div()
                        .debug_selector({
                            let selector = format!("{rid}-drop-inside");
                            move || selector
                        })
                        .absolute()
                        .inset_0()
                        .border_1()
                        .border_color(with_opacity(theme.primary, 0.5)),
                )
            })
            .when_some(paint.ring, |row_el, ring| {
                row_el.child(div().absolute().inset_0().border_1().border_color(ring))
            })
            .into_any_element()
    }
}

/// The detail card (TI:1691-1718): `w-max min-w-40 max-w-[28rem]`, rows `grid-cols-[max-content_1fr]
/// gap-2 text-xs leading-5` with a muted label and a monospace value.
fn detail_card(rows: &[DetailRow], theme: &DbxTheme) -> gpui_kit::Div {
    use gpui_kit::component::v_flex;
    v_flex().debug_selector(|| "sidebar-detail-card".into()).min_w(ds(160.)).max_w(ds(448.)).gap(ds(4.)).children(
        rows.iter().map(|row| {
            let value: gpui_kit::AnyElement = if !row.values.is_empty() {
                v_flex()
                    .gap(ds(2.))
                    .font_family("Menlo")
                    .children(row.values.iter().map(|value| div().child(value.clone())))
                    .into_any_element()
            } else if row.multiline {
                div().max_h(ds(80.)).overflow_hidden().child(row.value.clone()).into_any_element()
            } else {
                div().truncate().font_family("Menlo").child(row.value.clone()).into_any_element()
            };
            h_flex()
                .items_start()
                .gap(ds(8.))
                .text_size(ds(12.))
                .line_height(ds(20.))
                .child(div().flex_shrink_0().text_color(theme.muted_foreground).child(row.label.clone()))
                .child(div().min_w_0().text_color(with_opacity(theme.foreground, 0.9)).child(value))
        }),
    )
}
