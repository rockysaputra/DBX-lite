//! Left sidebar frame (`components/layout/AppSidebar.vue`).
//!
//! `.app-sidebar-panel`: width from `dbx-sidebar-width`, `--sidebar`
//! background. Classic: no border of its own, a 3 px resize handle on the
//! right edge (`border-right: 1px var(--border)`, `--ring` on hover), header
//! `h-9`. Separated: `rounded-md border border-border/80`, an invisible 7 px
//! handle at `right: -4px`, header `h-10`. Header `.app-sidebar-toolbar`:
//! `px-3 gap-px text-xs font-medium` on `--dbx-sidebar-header` with a
//! `--sidebar-border` bottom border. The
//! connection tree (`ConnectionTree.vue`) is a later phase: this frame lists
//! the saved connection names in sidebar-layout order, groups flattened, or
//! Vue's empty state (also shown while the list loads, as in Vue).

use crate::workspace::metrics::{ds, ds_px, ds_px_cx, rem_scale};
use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, px, svg, Context, Div, FontWeight, MouseButton, MouseDownEvent,
    SharedString, Stateful, Window, WindowControlArea,
};
use serde_json::Value;

use super::metrics::{
    RESIZE_HANDLE_WIDTH, SEPARATED_RESIZE_HANDLE_WIDTH, SEPARATED_SIDEBAR_HEADER_HEIGHT, SIDEBAR_HEADER_HEIGHT,
};
use super::resize::{clamp_panel_width, PanelDrag, MAIN_PANE_RESERVED};
use super::{is_classic, text_xs, with_tooltip, Workspace};
use crate::connections::sidebar_connection_order;
use crate::database_icon::connection_icon_type;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::settings::keys::SIDEBAR_WIDTH;
use crate::settings::SettingsStore;
use crate::theme::{with_opacity, DbxTheme};

/// `size="icon"` header buttons: `h-5 w-5` with a 12 px icon, the collapse
/// button `h-6 w-6` with 14 px. Disabled ones are later phases.
fn header_button(
    id: &'static str,
    box_size: f32,
    icon: IconName,
    icon_size: f32,
    tooltip: SharedString,
    theme: &DbxTheme,
    enabled: bool,
) -> Stateful<Div> {
    header_button_with_hover_text(id, box_size, icon, icon_size, tooltip, theme, enabled, theme.foreground)
}

/// [`header_button`] whose hover text colour differs (the destructive Delete button). GPUI allows
/// one `hover` per element, so the colour has to be chosen here, not by a second `.hover` call.
#[allow(clippy::too_many_arguments)]
fn header_button_with_hover_text(
    id: &'static str,
    box_size: f32,
    icon: IconName,
    icon_size: f32,
    tooltip: SharedString,
    theme: &DbxTheme,
    enabled: bool,
    hover_text: gpui_kit::Rgba,
) -> Stateful<Div> {
    let hover = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
    let button = h_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .size(ds(box_size))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(theme.radius_md)
        .text_color(theme.muted_foreground)
        .when(enabled, |button| button.hover(move |style| style.bg(hover).text_color(hover_text)))
        .when(!enabled, |button| button.opacity(0.5))
        .child(svg().path(icon.path()).size(ds(icon_size)).text_color(theme.muted_foreground));
    with_tooltip(button, enabled, tooltip)
}

/// A saved connection as the sidebar frame lists it.
#[derive(Clone, Debug)]
pub struct SidebarConnection {
    pub id: String,
    pub name: SharedString,
    /// `driver_profile || db_type`.
    pub db_type: String,
}

/// The saved connections (`ConnectionRepository::load_all`) in sidebar-layout
/// order, groups flattened (`sidebar_connection_order`).
pub fn sidebar_connections(configs: &[ConnectionConfig], layout: Option<&Value>) -> Vec<SidebarConnection> {
    let ids: Vec<String> = configs.iter().map(|config| config.id.clone()).collect();
    sidebar_connection_order(&ids, layout)
        .iter()
        .filter_map(|id| configs.iter().find(|config| &config.id == id))
        .map(|config| SidebarConnection {
            id: config.id.clone(),
            name: config.name.trim().to_string().into(),
            db_type: connection_icon_type(&super::welcome::db_type_name(config), config.driver_profile.as_deref())
                .to_string(),
        })
        .collect()
}

impl Workspace {
    /// The rendered sidebar width in design px (R1): the stored width fitted to the window, whose
    /// width is taken over the UI scale as Vue's zoomed `window.innerWidth` is.
    pub(super) fn sidebar_width(&self, window: &Window, cx: &gpui_kit::App) -> f32 {
        let stored = self
            .live_sidebar_width
            .or_else(|| cx.try_global::<SettingsStore>().map(|store| store.get(SIDEBAR_WIDTH)))
            .unwrap_or(260.);
        clamp_panel_width(stored, f32::from(window.viewport_size().width) / rem_scale(cx), MAIN_PANE_RESERVED)
    }

    fn start_sidebar_resize(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let width = self.sidebar_width(window, cx);
        let s = rem_scale(cx);
        let upper = clamp_panel_width(f32::MAX, f32::from(window.viewport_size().width) / s, MAIN_PANE_RESERVED);
        self.sidebar_drag = Some(PanelDrag { start_x: f32::from(event.position.x) / s, start_width: width, upper });
        self.live_sidebar_width = Some(width);
        cx.stop_propagation();
        cx.notify();
    }

    /// `onMouseMove` of `startPanelResize`; `x` in design px (window x over the UI scale).
    pub(super) fn drag_sidebar(&mut self, x: f32, cx: &mut Context<Self>) {
        if let Some(drag) = self.sidebar_drag {
            self.live_sidebar_width = Some(drag.width_at(x));
            cx.notify();
        }
    }

    /// `onMouseUp`: persist the width (`safeLocalStorageSet("dbx-sidebar-width")`).
    pub(super) fn end_sidebar_drag(&mut self, cx: &mut Context<Self>) {
        if self.sidebar_drag.take().is_none() {
            return;
        }
        if let Some(width) = self.live_sidebar_width.take() {
            if cx.has_global::<SettingsStore>() {
                cx.update_global::<SettingsStore, _>(|store, _| store.set(SIDEBAR_WIDTH, width));
            }
        }
        cx.notify();
    }

    pub(super) fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let width = self.sidebar_width(window, cx);
        let muted = theme.muted_foreground;
        let classic = is_classic(cx);

        // `LightDropdown` trigger (AS:209-227): `inline-flex h-7 min-w-0 items-center gap-1
        // rounded-md px-1 hover:bg-muted hover:text-foreground`, ArrowDownUp 14 px, label, 12 px
        // chevron at 50%. Its menu is drawn below ([`Self::render_import_menu`]).
        let trigger_hover = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
        let trigger_text = theme.foreground;
        let trigger_bounds = self.import_trigger_bounds.clone();
        let import_export = with_tooltip(
            h_flex()
                .id("sidebar-import-export")
                .debug_selector(|| "sidebar-import-export".into())
                .relative()
                .h_7()
                .min_w_0()
                .items_center()
                .gap_1()
                .px_1()
                .rounded(theme.radius_md)
                .cursor_pointer()
                .hover(move |style| style.bg(trigger_hover).text_color(trigger_text))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.import_menu_open = !this.import_menu_open;
                    cx.notify();
                }))
                .child(svg().path(IconName::ArrowDownUp.path()).size(ds(14.)).flex_shrink_0().text_color(muted))
                .child(div().truncate().child(t(cx, "sidebar.importExport")))
                .child(svg().path(IconName::ChevronDown.path()).size(ds(12.)).text_color(with_opacity(muted, 0.5)))
                .child(
                    canvas(move |bounds, _, _| trigger_bounds.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                ),
            true,
            t(cx, "sidebar.importExport"),
        );

        let actions = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(ds(2.))
            .child(
                header_button(
                    "sidebar-collapse-all",
                    20.,
                    IconName::ChevronsDownUp,
                    12.,
                    t(cx, "sidebar.collapseAll"),
                    &theme,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_tree.update(cx, |tree, cx| tree.collapse_all(cx));
                })),
            )
            // `createNewGroup` (CT:1525): a group named "New Group", selected, with its name in rename.
            .child(
                header_button(
                    "sidebar-new-group",
                    20.,
                    IconName::FolderPlus,
                    12.,
                    t(cx, "connectionGroup.createGroup"),
                    &theme,
                    true,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.sidebar_tree.update(cx, |tree, cx| {
                        tree.create_group(None, window, cx);
                    });
                })),
            )
            .child(
                header_button(
                    "sidebar-refresh",
                    20.,
                    IconName::RefreshCw,
                    12.,
                    t(cx, "contextMenu.refreshChildren"),
                    &theme,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_tree.update(cx, |tree, cx| tree.refresh_all(cx));
                })),
            )
            .child(
                header_button(
                    "sidebar-collapse",
                    24.,
                    IconName::ChevronsLeft,
                    14.,
                    t(cx, "sidebar.collapse"),
                    &theme,
                    true,
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_sidebar_open(false, cx))),
            );

        // `showConnectionMultiSelectToolbar` (AS:66, 203-269): the header swaps the import / export
        // menu and the tree buttons for the title with the count and the five bulk controls.
        let (multi, selected_ids, all_selected) = {
            let tree = self.sidebar_tree.read(cx);
            (tree.shows_multi_select_header(), tree.selected_connection_ids(), tree.all_connections_selected())
        };
        let count = selected_ids.len();
        let (left, actions): (gpui_kit::AnyElement, gpui_kit::AnyElement) = if multi {
            let destructive = theme.destructive;
            let count_text = count.to_string();
            let left = h_flex()
                .debug_selector(|| "sidebar-multi-select-title".into())
                .min_w_0()
                .self_stretch()
                .items_center()
                .child(div().truncate().child(t(cx, "sidebar.connections")))
                .child(
                    div()
                        .debug_selector(|| "sidebar-multi-select-count".into())
                        .ml(ds(6.))
                        .flex_shrink_0()
                        .text_size(ds(11.))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(with_opacity(muted, 0.8))
                        .child(t_args(cx, "connectionGroup.selectedConnections", &[("count", &count_text)])),
                )
                .into_any_element();
            let (select_icon, select_label) = if all_selected {
                (IconName::Check, t(cx, "connectionGroup.deselectAllConnections"))
            } else if count > 0 {
                (IconName::Minus, t(cx, "connectionGroup.selectAllConnections"))
            } else {
                (IconName::Square, t(cx, "connectionGroup.selectAllConnections"))
            };
            let delete_ids = selected_ids.clone();
            let new_group_ids = selected_ids.clone();
            let buttons = h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(ds(2.))
                // `openCreateSelectedGroupDialog` (AS:150): a dialog for the group's name.
                .child(
                    header_button(
                        "sidebar-multi-new-group",
                        20.,
                        IconName::FolderPlus,
                        12.,
                        t(cx, "connectionGroup.createGroup"),
                        &theme,
                        true,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let ids = new_group_ids.clone();
                        this.sidebar_tree.update(cx, |tree, cx| {
                            tree.open_new_group_dialog(ids, true, window, cx);
                        });
                    })),
                )
                // `LightDropdown` of the destination groups (AS:235-252); the menu is drawn below.
                .child(
                    header_button(
                        "sidebar-multi-move-to-group",
                        20.,
                        IconName::FolderInput,
                        14.,
                        t(cx, "connectionGroup.moveToGroup"),
                        &theme,
                        true,
                    )
                    .child({
                        let anchor = self.sidebar_tree.read(cx).move_menu_anchor();
                        canvas(move |bounds, _, _| anchor.set(bounds), |_, _, _, _| {}).absolute().size_full()
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_tree.update(cx, |tree, cx| tree.toggle_move_menu(cx));
                    })),
                )
                .child(
                    header_button_with_hover_text(
                        "sidebar-multi-delete",
                        20.,
                        IconName::Trash2,
                        12.,
                        t_args(cx, "contextMenu.deleteSelectedConnections", &[("count", &count_text)]),
                        &theme,
                        true,
                        destructive,
                    )
                    .text_color(destructive)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.request_delete_connections(&delete_ids, window, cx);
                    })),
                )
                .child(
                    header_button("sidebar-multi-select-all", 20., select_icon, 12., select_label, &theme, true)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.sidebar_tree.update(cx, |tree, cx| tree.toggle_all_connections(cx));
                        })),
                )
                .child(
                    header_button(
                        "sidebar-multi-exit",
                        20.,
                        IconName::X,
                        12.,
                        t(cx, "connectionGroup.exitMultiSelect"),
                        &theme,
                        true,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_tree.update(cx, |tree, cx| tree.exit_multi_select(cx));
                    })),
                )
                .into_any_element();
            (left, buttons)
        } else {
            (import_export.into_any_element(), actions.into_any_element())
        };

        let header = text_xs(h_flex().debug_selector(|| "app-sidebar-header".into()))
            // `classicLayout ? 'h-9' : 'h-10'`.
            .h(ds(if classic { SIDEBAR_HEADER_HEIGHT } else { SEPARATED_SIDEBAR_HEADER_HEIGHT }))
            .flex_shrink_0()
            .items_center()
            .gap(ds(1.))
            .px_3()
            .font_weight(FontWeight::MEDIUM)
            .text_color(muted)
            .bg(theme.sidebar_header)
            .border_b_1()
            .border_color(theme.sidebar_border)
            .child(left)
            .child(div().flex_1().self_stretch().window_control_area(WindowControlArea::Drag))
            .child(actions);

        // The header's "Move to Group" menu (`LightDropdown`, `content-class="w-44"`, `align="end"`):
        // the groups in tree order, indented by depth, then "Ungrouped" after a separator.
        let viewport = window.viewport_size();
        let move_menu = (multi && self.sidebar_tree.read(cx).move_menu_open()).then(|| {
            let (destinations, anchor) = {
                let tree = self.sidebar_tree.read(cx);
                (tree.group_destinations(), tree.move_menu_anchor().get())
            };
            let item = |id: String,
                        label: SharedString,
                        depth: usize,
                        folder: bool,
                        target: Option<String>,
                        cx: &mut Context<Self>| {
                let hover = if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted };
                super::text_sm(h_flex())
                    .id(SharedString::from(id.clone()))
                    .debug_selector(move || id.clone())
                    .w_full()
                    .gap(ds(6.))
                    .pr(ds(6.))
                    .pl(ds(6. + depth as f32 * 12.))
                    .py_1()
                    .rounded(theme.radius_md)
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let target = target.clone();
                        this.sidebar_tree.update(cx, |tree, cx| tree.move_selected_to_group(target, cx));
                    }))
                    .when(folder, |row| {
                        row.child(
                            svg().path(IconName::FolderOpen.path()).size(ds(12.)).flex_shrink_0().text_color(muted),
                        )
                    })
                    .child(div().truncate().child(label))
            };
            let mut rows: Vec<gpui_kit::AnyElement> = destinations
                .iter()
                .map(|group| {
                    item(
                        format!("sidebar-move-to-{}", group.id),
                        group.name.clone().into(),
                        group.depth,
                        true,
                        Some(group.id.clone()),
                        cx,
                    )
                    .into_any_element()
                })
                .collect();
            if !destinations.is_empty() {
                rows.push(div().my_1().h(ds(1.)).bg(theme.border).into_any_element());
            }
            rows.push(
                item("sidebar-move-to-ungrouped".into(), t(cx, "connectionGroup.ungrouped"), 0, false, None, cx)
                    .into_any_element(),
            );
            let width = 176.;
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("sidebar-move-menu-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.sidebar_tree.update(cx, |tree, cx| tree.close_move_menu(cx))
                            }),
                        )
                        .child(
                            super::title_bar::menu_surface(&theme)
                                .id("sidebar-move-menu")
                                .absolute()
                                .w(ds(width))
                                .left(anchor.origin.x + anchor.size.width - ds_px_cx(width, cx))
                                .top(anchor.origin.y + anchor.size.height + ds_px(4., window))
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .children(rows),
                        ),
                ),
            )
            .with_priority(1)
        });

        let import_menu = (!multi && self.import_menu_open).then(|| self.render_import_menu(window, &theme, cx));

        let tree = self.sidebar_tree.clone();

        let ring = theme.ring;
        let dragging = self.sidebar_drag.is_some();
        let handle = div()
            .id("app-sidebar-resize-handle")
            .debug_selector(|| "app-sidebar-resize-handle".into())
            .absolute()
            .top_0()
            .bottom_0()
            .cursor_col_resize()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::start_sidebar_resize))
            // Classic: 3 px at `right: 0`, `border-right: 1px var(--border)`, `--ring` on hover/drag.
            .when(classic, |handle| {
                handle
                    .right_0()
                    .w(ds(RESIZE_HANDLE_WIDTH))
                    .border_r_1()
                    .border_color(theme.border)
                    .hover(move |style| style.bg(ring))
                    .when(dragging, |handle| handle.bg(ring))
            })
            // Separated: 7 px at `right: -4px`, transparent (straddles the gutter).
            .when(!classic, |handle| handle.right(ds(-4.)).w(ds(SEPARATED_RESIZE_HANDLE_WIDTH)));

        div()
            .id("app-sidebar")
            .debug_selector(|| "app-sidebar".into())
            .relative()
            .w(ds(width))
            .h_full()
            .flex_shrink_0()
            // `.app-sidebar-panel` (unlayered) sets `--sidebar` in both layouts.
            .bg(theme.sidebar)
            // Separated: `rounded-md border border-border/80`.
            .when(!classic, |panel| {
                panel.rounded(theme.radius_md).border_1().border_color(with_opacity(theme.border, 0.8))
            })
            .text_color(theme.sidebar_foreground)
            .child(
                v_flex()
                    .size_full()
                    .overflow_hidden()
                    .child(header)
                    .child(div().id("sidebar-tree").flex_1().min_h_0().child(tree)),
            )
            .child(handle)
            .children(move_menu)
            .children(import_menu)
    }

    /// The Import / Export `LightDropdown` menu (AS:209-227, `content-class="w-48"`,
    /// `align="start"`, `LightDropdown.vue:187-201`): the four import entries (`Download` icon,
    /// `h-3.5 w-3.5`), a separator, and Export (`Upload`, `separatorBefore`), which opens the export
    /// flow (`workspace/export_flow.rs`). Items are `gap-1.5 rounded-md px-1.5
    /// py-1 text-sm hover:bg-accent hover:text-accent-foreground`.
    fn render_import_menu(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        use crate::connections::transfer::ImportSource;
        let viewport = window.viewport_size();
        let anchor = self.import_trigger_bounds.get();
        let muted = theme.muted_foreground;
        let accent = theme.accent;
        let accent_foreground = theme.accent_foreground;
        let item = |id: &'static str, icon: IconName, label: SharedString, enabled: bool| {
            super::text_sm(h_flex())
                .id(id)
                .debug_selector(move || id.to_string())
                .w_full()
                .items_center()
                .gap(ds(6.))
                .px(ds(6.))
                .py_1()
                .rounded(theme.radius_md)
                .when(enabled, |row| {
                    row.cursor_pointer().hover(move |style| style.bg(accent).text_color(accent_foreground))
                })
                .when(!enabled, |row| row.opacity(0.5))
                .child(svg().path(icon.path()).size(ds(14.)).flex_shrink_0().text_color(muted))
                .child(div().truncate().child(label))
        };
        let sources = [
            ("sidebar-import-dbx", ImportSource::Dbx),
            ("sidebar-import-navicat", ImportSource::Navicat),
            ("sidebar-import-dbeaver", ImportSource::Dbeaver),
            ("sidebar-import-datagrip", ImportSource::Datagrip),
        ];
        let rows: Vec<gpui_kit::AnyElement> = sources
            .into_iter()
            .map(|(id, source)| {
                item(id, IconName::Download, t(cx, source.menu_key()), true)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.import_menu_open = false;
                        this.import_connections(source, window, cx);
                    }))
                    .into_any_element()
            })
            .chain([
                div().mx(ds(-4.)).my_1().h(ds(1.)).bg(theme.border).into_any_element(),
                item("sidebar-export", IconName::Upload, t(cx, "sidebar.export"), true)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.import_menu_open = false;
                        this.export_connections(window, cx);
                    }))
                    .into_any_element(),
            ])
            .collect();
        // A window-sized backdrop closes the menu on any outside press, as LightDropdown's outside
        // click; the menu opens 4 px below the trigger, aligned to its left edge.
        deferred(
            anchored().position(point(px(0.), px(0.))).child(
                div()
                    .id("sidebar-import-backdrop")
                    .w(viewport.width)
                    .h(viewport.height)
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.import_menu_open = false;
                            cx.notify();
                        }),
                    )
                    .child(
                        super::title_bar::menu_surface(theme)
                            .id("sidebar-import-menu")
                            .debug_selector(|| "sidebar-import-menu".into())
                            .absolute()
                            .w(ds(192.))
                            .left(anchor.origin.x)
                            .top(anchor.origin.y + anchor.size.height + ds_px(4., window))
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .children(rows),
                    ),
            ),
        )
        .with_priority(1)
    }
}
