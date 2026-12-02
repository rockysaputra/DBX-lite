//! The in-pane tab strip (Task 2, `TSE:4288-4300`): DDL first, then Columns, Indexes, Foreign Keys,
//! Constraints and Triggers, each gated by the metadata capabilities and the DDL hook (R2). It also
//! holds the shared chrome helpers (toolbar buttons, icons, the spinner) and the per-tab scroll
//! positions (`TSE:1337-1373`).

use std::collections::BTreeMap;
use std::time::Duration;

use gpui_kit::component::h_flex;
use gpui_kit::{
    div, percentage, point, prelude::*, px, svg, Animation, AnimationExt as _, AnyElement, App, ClickEvent, Context,
    Div, ElementId, FocusHandle, FontWeight, Rgba, ScrollHandle, SharedString, Stateful, Transformation, Window,
};

use super::state::EditorState;
use super::surface::StructureEditor;
use crate::i18n::t;
use crate::icons::IconName;
use crate::structure::capabilities::{TableInfoTab, TableMetadataCaps};
use crate::structure::grid_layout::StructureDensityMetrics;
use crate::structure::persist::StructureViewport;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::{ds, rem_scale};

/// The tabs of the strip, in order (`TSE:4290-4300`): DDL first (outside create mode, when the
/// capabilities have it and a DDL tab is installed, R2), then Columns, Indexes, Foreign Keys,
/// Constraints and Triggers, each when `TableMetadataCaps` has it.
pub fn visible_tabs(caps: &TableMetadataCaps, create_mode: bool, ddl_available: bool) -> Vec<TableInfoTab> {
    let mut tabs = Vec::new();
    if caps.ddl && !create_mode && ddl_available {
        tabs.push(TableInfoTab::Ddl);
    }
    for (tab, shown) in [
        (TableInfoTab::Columns, caps.columns),
        (TableInfoTab::Indexes, caps.indexes),
        (TableInfoTab::ForeignKeys, caps.foreign_keys),
        (TableInfoTab::Constraints, caps.constraints),
        (TableInfoTab::Triggers, caps.triggers),
    ] {
        if shown {
            tabs.push(tab);
        }
    }
    tabs
}

/// The trigger's label key; DDL is the literal "DDL" (`TSE:4292`).
pub fn tab_label_key(tab: TableInfoTab) -> Option<&'static str> {
    match tab {
        TableInfoTab::Ddl => None,
        TableInfoTab::Columns => Some("structureEditor.columns"),
        TableInfoTab::Indexes => Some("structureEditor.indexes"),
        TableInfoTab::ForeignKeys => Some("structureEditor.foreignKeys"),
        TableInfoTab::Constraints => Some("structureEditor.constraints"),
        TableInfoTab::Triggers => Some("structureEditor.triggers"),
    }
}

/// The element id suffix of a tab (`structure-tab-columns`, ...).
pub fn tab_slug(tab: TableInfoTab) -> &'static str {
    match tab {
        TableInfoTab::Ddl => "ddl",
        TableInfoTab::Columns => "columns",
        TableInfoTab::Indexes => "indexes",
        TableInfoTab::ForeignKeys => "foreign-keys",
        TableInfoTab::Constraints => "constraints",
        TableInfoTab::Triggers => "triggers",
    }
}

// ---------------------------------------------------------------------------------------------
// Shared chrome (Tasks 3-8 draw their buttons and icons with these)
// ---------------------------------------------------------------------------------------------

/// A lucide icon at `size` design px.
pub(super) fn icon(name: IconName, size: f32, color: Rgba) -> gpui_kit::Svg {
    svg().path(name.path()).size(ds(size)).flex_shrink_0().text_color(color)
}

/// The spinning `Loader2` (`animate-spin`).
pub(super) fn spinner(id: impl Into<ElementId>, size: f32, color: Rgba) -> impl IntoElement {
    div().flex_shrink_0().child(
        svg().path(IconName::LoaderCircle.path()).size(ds(size)).text_color(color).with_animation(
            id,
            Animation::new(Duration::from_secs(1)).repeat(),
            |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
        ),
    )
}

/// The `Button` variants the structure toolbar uses (`components/ui/button/index.ts`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolKind {
    /// `variant="default"`.
    Primary,
    /// `variant="outline"` (Copy Fields, Task 5).
    #[allow(dead_code)]
    Outline,
    /// `variant="ghost"`.
    Ghost,
}

/// `structureToolbarButtonClass` (`TSE:717`) over a `size="sm"` Button: `h-[control-height] gap-1
/// px-[control-px] text-[font-size]`, `rounded-md border`. A disabled button is drawn at 50 % and has
/// no handler. `content` are the icon and label children, in order. An enabled button is a Tab stop
/// in drawing (DOM) order that Enter and Space press (a native `<button>`), with the
/// `focus-visible:border-ring` border; a disabled one is not a Tab stop.
pub(super) fn tool_button(
    id: &'static str,
    kind: ToolKind,
    disabled: bool,
    m: &StructureDensityMetrics,
    theme: &DbxTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (bg, fg, border) = match kind {
        ToolKind::Primary => (theme.primary, theme.primary_foreground, gpui_kit::rgba(0x00000000)),
        ToolKind::Outline if theme.dark => (with_opacity(theme.input, 0.3), theme.foreground, theme.input),
        ToolKind::Outline => (theme.background, theme.foreground, theme.border),
        ToolKind::Ghost => (gpui_kit::rgba(0x00000000), theme.foreground, gpui_kit::rgba(0x00000000)),
    };
    let hover = match kind {
        ToolKind::Primary => with_opacity(theme.primary, 0.8),
        ToolKind::Outline if theme.dark => with_opacity(theme.input, 0.5),
        ToolKind::Outline => theme.muted,
        ToolKind::Ghost if theme.dark => with_opacity(theme.muted, 0.5),
        ToolKind::Ghost => theme.muted,
    };
    let ring = theme.ring;
    h_flex()
        .id(id)
        .debug_selector(move || id.to_string())
        .h(ds(m.control_height))
        .gap(ds(4.))
        .px(ds(m.control_padding_x))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(ds(m.font_size))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .when(disabled, |button| button.opacity(0.5))
        .when(!disabled, |button| {
            button
                .tab_index(0)
                .focus_visible(move |style| style.border_color(ring))
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .on_click(on_click)
        })
}

/// An icon-only button (`structureIconButtonClass`, `TSE:718`): `control-height` square. The preview
/// bar's collapse button and the preset fields gear use it (Task 5).
#[allow(dead_code)]
pub(super) fn icon_button(
    id: &'static str,
    disabled: bool,
    m: &StructureDensityMetrics,
    theme: &DbxTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    tool_button(id, ToolKind::Ghost, disabled, m, theme, on_click).w(ds(m.control_height)).px(px(0.))
}

// ---------------------------------------------------------------------------------------------
// Scroll positions (`TSE:1337-1373`)
// ---------------------------------------------------------------------------------------------

/// The scroll handles of the tabs the shell scrolls itself (Foreign Keys, Constraints, Triggers; the
/// Columns and Indexes grids scroll inside `FormGrid`, the DDL editor inside P3.5's tab).
#[derive(Default)]
pub struct TabStripState {
    handles: BTreeMap<TableInfoTab, ScrollHandle>,
    /// Each trigger's focus (reka `TabsTrigger`: the active one is the list's Tab stop, the arrow keys
    /// move between them).
    triggers: BTreeMap<TableInfoTab, FocusHandle>,
}

impl TabStripState {
    pub fn handle(&mut self, tab: TableInfoTab) -> ScrollHandle {
        self.handles.entry(tab).or_default().clone()
    }
}

/// The tab the roving focus of the strip moves to (reka `RovingFocusGroup`, horizontal, `loop`):
/// Left / Right step with wrap, Home / End jump to the ends; `None` for other keys.
pub fn roving_tab(tabs: &[TableInfoTab], current: TableInfoTab, key: &str) -> Option<TableInfoTab> {
    let at = tabs.iter().position(|tab| *tab == current)? as isize;
    let len = tabs.len() as isize;
    let next = match key {
        "right" => (at + 1).rem_euclid(len),
        "left" => (at - 1).rem_euclid(len),
        "home" => 0,
        "end" => len - 1,
        _ => return None,
    };
    tabs.get(next as usize).copied()
}

impl StructureEditor {
    /// The scroll handle of a shell-scrolled tab body.
    pub fn tab_scroll_handle(&mut self, tab: TableInfoTab) -> ScrollHandle {
        self.tab_strip.handle(tab)
    }

    /// The viewport a tab shows now, in design px (`scrollTop` / `scrollLeft`, `TSE:1358-1361`).
    fn tab_viewport(&mut self, tab: TableInfoTab, cx: &App) -> Option<StructureViewport> {
        match tab {
            TableInfoTab::Columns => self.columns_viewport(cx),
            TableInfoTab::Indexes => self.indexes_viewport(cx),
            TableInfoTab::Ddl => None,
            TableInfoTab::ForeignKeys | TableInfoTab::Constraints | TableInfoTab::Triggers => {
                let offset = self.tab_strip.handle(tab).offset();
                let scale = rem_scale(cx);
                let design = |value: f32| f64::from((value / scale).round().max(0.));
                Some(StructureViewport {
                    scroll_top: design(-f32::from(offset.y)),
                    scroll_left: design(-f32::from(offset.x)),
                })
            }
        }
    }

    /// `onStructureContentScroll`: the tab's viewport goes into the draft's scroll positions.
    pub(super) fn capture_tab_scroll(&mut self, tab: TableInfoTab, cx: &App) {
        if let Some(viewport) = self.tab_viewport(tab, cx) {
            self.state.scroll.insert(tab, viewport);
        }
    }

    /// `restoreStructureScrollPosition` (`TSE:1337-1352`).
    pub(super) fn restore_tab_scroll(&mut self, tab: TableInfoTab, cx: &mut Context<Self>) {
        let Some(viewport) = self.state.scroll.get(&tab).copied() else { return };
        match tab {
            TableInfoTab::Columns => self.set_columns_viewport(viewport, cx),
            TableInfoTab::Indexes => self.set_indexes_viewport(viewport, cx),
            // The DDL tab restores its own editor's viewport when it builds it (P3.5).
            TableInfoTab::Ddl => {}
            TableInfoTab::ForeignKeys | TableInfoTab::Constraints | TableInfoTab::Triggers => {
                let scale = rem_scale(cx);
                let (left, top) =
                    (viewport.scroll_left.max(0.) as f32 * scale, viewport.scroll_top.max(0.) as f32 * scale);
                self.tab_strip.handle(tab).set_offset(point(px(-left), px(-top)));
            }
        }
    }

    /// `onStructureContentScroll("ddl")` (`TSE:246`, `:1354-1373`): the DDL tab (P3.5) reports its
    /// editor's viewport (rounded, design px); a new one goes into the draft's scroll positions and the
    /// draft syncs.
    pub fn record_ddl_scroll(&mut self, viewport: StructureViewport, cx: &mut Context<Self>) {
        let viewport = StructureViewport {
            scroll_top: viewport.scroll_top.max(0.).round(),
            scroll_left: viewport.scroll_left.max(0.).round(),
        };
        if self.state.scroll.get(&TableInfoTab::Ddl) == Some(&viewport) {
            return;
        }
        self.state.scroll.insert(TableInfoTab::Ddl, viewport);
        self.sync_draft_to_parent(cx);
    }

    // ---------------------------------------------------------------------------------------
    // Rendering
    // ---------------------------------------------------------------------------------------

    /// The strip: the tabs on the left, the tool group on the right (`TSE:4289-4414`).
    pub(super) fn render_tab_strip(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = self.density_metrics();
        let active = self.state.active_tab;
        let ddl_dirty = self.state.ddl.is_dirty();
        let tabs = visible_tabs(&self.ctx.meta_caps, self.ctx.create_mode(), self.ctx.ddl_available);
        let focus: Vec<FocusHandle> = tabs
            .iter()
            .map(|tab| self.tab_strip.triggers.entry(*tab).or_insert_with(|| cx.focus_handle()).clone())
            .collect();
        let ring = theme.ring;
        let roving = tabs.clone();
        let triggers: Vec<AnyElement> = tabs
            .into_iter()
            .zip(focus)
            .map(|(tab, focus)| {
                let selected = tab == active;
                let id = format!("structure-tab-{}", tab_slug(tab));
                let hover = theme.foreground;
                let label: SharedString = match tab_label_key(tab) {
                    Some(key) => t(cx, key),
                    None => "DDL".into(),
                };
                div()
                    .id(SharedString::from(id.clone()))
                    .debug_selector(move || id.clone())
                    // Only the selected trigger is in the Tab order (`tabindex="0"`, the others
                    // `-1`); Enter and Space select a focused one.
                    .track_focus(&focus.tab_stop(selected))
                    .focus_visible(move |style| style.border_color(ring))
                    .flex_grow(1.)
                    .h(ds(25.))
                    .px(ds(6.))
                    .py(ds(2.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius_md)
                    .border_1()
                    .text_size(ds(14.))
                    .line_height(ds(20.))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .map(|trigger| match (selected, theme.dark) {
                        (true, false) => {
                            trigger.border_color(gpui_kit::rgba(0x00000000)).bg(theme.background).shadow_sm()
                        }
                        (true, true) => trigger.border_color(theme.input).bg(with_opacity(theme.input, 0.3)),
                        (false, _) => trigger.border_color(gpui_kit::rgba(0x00000000)),
                    })
                    .map(|trigger| match (selected, theme.dark) {
                        (true, _) => trigger.text_color(theme.foreground),
                        (false, true) => trigger.text_color(theme.muted_foreground).hover(move |s| s.text_color(hover)),
                        (false, false) => {
                            trigger.text_color(with_opacity(theme.foreground, 0.6)).hover(move |s| s.text_color(hover))
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.set_active_tab(tab, window, cx)))
                    .child(label)
                    // `ddlDirty`: `ml-1 h-1.5 w-1.5 rounded-full bg-primary`.
                    .when(tab == TableInfoTab::Ddl && ddl_dirty, |trigger| {
                        trigger.child(
                            div()
                                .id("structure-ddl-dirty")
                                .debug_selector(|| "structure-ddl-dirty".into())
                                .ml(ds(4.))
                                .size(ds(6.))
                                .rounded_full()
                                .bg(theme.primary)
                                .tooltip({
                                    let text = t(cx, "structureEditor.ddlEditNotice");
                                    move |window, cx| {
                                        gpui_kit::component::tooltip::Tooltip::new(text.clone()).build(window, cx)
                                    }
                                }),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        let tools = self.render_tab_tools(active, theme, window, cx);
        h_flex()
            .id("structure-tab-strip")
            .debug_selector(|| "structure-tab-strip".into())
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(ds(8.))
            .border_b_1()
            .border_color(theme.border)
            .px(ds(8.))
            .py(ds(m.header_padding_y))
            .child(
                h_flex()
                    .debug_selector(|| "structure-tab-list".into())
                    // The arrow keys move the focus between the triggers and select the one they
                    // land on (reka `activationMode="automatic"`).
                    .on_key_down(cx.listener(move |this, event: &gpui_kit::KeyDownEvent, window, cx| {
                        let keystroke = &event.keystroke;
                        if keystroke.modifiers.modified() {
                            return;
                        }
                        let Some(next) = roving_tab(&roving, this.state.active_tab, keystroke.key.as_str()) else {
                            return;
                        };
                        cx.stop_propagation();
                        this.set_active_tab(next, window, cx);
                        if let Some(focus) = this.tab_strip.triggers.get(&next) {
                            focus.focus(window, cx);
                        }
                    }))
                    .h(ds(32.))
                    .p(ds(3.))
                    .rounded(theme.radius_md)
                    .bg(theme.muted)
                    .text_color(theme.muted_foreground)
                    .children(triggers),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(ds(6.))
                    .child(self.render_density_control(theme, cx))
                    .children(tools),
            )
            .into_any_element()
    }

    /// The per-tab part of the tool group (search, add and copy buttons), one slot per tab.
    fn render_tab_tools(
        &mut self,
        tab: TableInfoTab,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        match tab {
            TableInfoTab::Columns => self.render_columns_tools(theme, window, cx),
            TableInfoTab::Indexes => self.render_indexes_tools(theme, window, cx),
            TableInfoTab::ForeignKeys => self.render_foreign_key_tools(theme, window, cx),
            TableInfoTab::Triggers => self.render_trigger_tools(theme, window, cx),
            TableInfoTab::Constraints | TableInfoTab::Ddl => Vec::new(),
        }
    }

    /// `tab_body(tab)`: the active tab's content, one function per tab in its own file. The Foreign
    /// Keys, Constraints and Triggers panes scroll in the shell (`m-0 min-h-0 flex-1 overflow-auto
    /// p-[var(--structure-cell-px)]`, `TSE:4977`, `:5030`, `:5056`); the grids scroll themselves.
    pub(super) fn render_tab_body(
        &mut self,
        tab: TableInfoTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = self.density_metrics();
        match tab {
            TableInfoTab::Columns => self.render_columns_tab(window, cx),
            TableInfoTab::Indexes => self.render_indexes_tab(window, cx),
            TableInfoTab::ForeignKeys => {
                let body = self.render_foreign_keys_tab(window, cx);
                self.scroll_pane(tab, m, body, cx)
            }
            TableInfoTab::Constraints => {
                let body = self.render_constraints_tab(window, cx);
                self.scroll_pane(tab, m, body, cx)
            }
            TableInfoTab::Triggers => {
                let body = self.render_triggers_tab(window, cx);
                self.scroll_pane(tab, m, body, cx)
            }
            TableInfoTab::Ddl => {
                // `relative m-0 min-h-0 flex-1 overflow-auto p-[cell-px]` (`TSE:5142`); the DDL editor is P3.5's.
                let body = self.ddl_tab.as_mut().map(|ddl| ddl.render(window, cx));
                div()
                    .id("structure-pane-ddl")
                    .debug_selector(|| "structure-pane-ddl".into())
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .p(ds(m.cell_padding_x))
                    .children(body)
                    .into_any_element()
            }
        }
    }

    /// A shell-scrolled pane. A scroll wheel over it syncs the draft once the wheel is handled
    /// (`syncDraftToParent` after the scroll frame, `TSE:1368-1372`).
    fn scroll_pane(
        &mut self,
        tab: TableInfoTab,
        m: &StructureDensityMetrics,
        body: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let handle = self.tab_strip.handle(tab);
        let id = format!("structure-pane-{}", tab_slug(tab));
        div()
            .id(SharedString::from(id.clone()))
            .debug_selector(move || id.clone())
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .track_scroll(&handle)
            .p(ds(m.cell_padding_x))
            .on_scroll(cx.listener(move |_, _, window, cx| {
                cx.defer_in(window, move |this, _, cx| {
                    this.capture_tab_scroll(tab, cx);
                    this.sync_draft_to_parent(cx);
                });
            }))
            .child(body)
            .into_any_element()
    }
}

/// Whether the Refresh button is disabled (`:disabled="loading || saving || ddlLoading"`, `TSE:4202`);
/// `ddl_loading` is the DDL tab's [`super::ddl_hook::StructureDdlTab::is_loading`].
pub fn refresh_disabled(state: &EditorState, ddl_loading: bool) -> bool {
    state.loading || state.saving || ddl_loading
}

#[cfg(test)]
mod tests {
    use dbx_core::models::connection::DatabaseType;

    use super::*;
    use crate::structure::capabilities::table_metadata_capabilities;

    fn tabs(db: DatabaseType, create_mode: bool, ddl_available: bool) -> Vec<TableInfoTab> {
        visible_tabs(&table_metadata_capabilities(Some(db)), create_mode, ddl_available)
    }

    #[test]
    fn visible_tabs_follow_metadata_caps() {
        use TableInfoTab::*;
        // TSE:4291-4299: DDL first, then the five, each by its capability.
        assert_eq!(tabs(DatabaseType::Mysql, false, true), [Ddl, Columns, Indexes, ForeignKeys, Triggers]);
        assert_eq!(
            tabs(DatabaseType::Postgres, false, true),
            [Ddl, Columns, Indexes, ForeignKeys, Constraints, Triggers]
        );
        // ClickHouse has no Foreign Keys and no Triggers (TMC:49-56).
        assert_eq!(tabs(DatabaseType::ClickHouse, false, true), [Ddl, Columns, Indexes]);
        // MySQL has no Constraints, Postgres has them.
        assert!(!tabs(DatabaseType::Mysql, false, true).contains(&Constraints));
        assert!(tabs(DatabaseType::Postgres, false, true).contains(&Constraints));
        // Create mode hides DDL (`!isCreateMode`).
        assert_eq!(tabs(DatabaseType::Mysql, true, true), [Columns, Indexes, ForeignKeys, Triggers]);
        // A missing DDL hook hides DDL until P3.5 installs it (R2).
        assert_eq!(tabs(DatabaseType::Mysql, false, false), [Columns, Indexes, ForeignKeys, Triggers]);
        // A search store has no indexes, keys, triggers or DDL (TMC:57-122): Columns only.
        assert_eq!(tabs(DatabaseType::Elasticsearch, false, true), [Columns]);
    }

    /// reka `RovingFocusGroup` (horizontal, `loop`): Left / Right wrap, Home / End jump.
    #[test]
    fn roving_tab_wraps_and_jumps() {
        use TableInfoTab::*;
        let tabs = [Columns, Indexes, ForeignKeys, Triggers];
        assert_eq!(roving_tab(&tabs, Columns, "right"), Some(Indexes));
        assert_eq!(roving_tab(&tabs, Triggers, "right"), Some(Columns), "wraps forward");
        assert_eq!(roving_tab(&tabs, Columns, "left"), Some(Triggers), "wraps back");
        assert_eq!(roving_tab(&tabs, Indexes, "home"), Some(Columns));
        assert_eq!(roving_tab(&tabs, Indexes, "end"), Some(Triggers));
        assert_eq!(roving_tab(&tabs, Indexes, "down"), None);
        assert_eq!(roving_tab(&tabs, Ddl, "right"), None, "a tab not in the strip");
    }

    #[test]
    fn tab_labels_are_the_vue_keys() {
        assert_eq!(tab_label_key(TableInfoTab::Ddl), None);
        assert_eq!(tab_label_key(TableInfoTab::ForeignKeys), Some("structureEditor.foreignKeys"));
        assert_eq!(tab_slug(TableInfoTab::ForeignKeys), "foreign-keys");
    }

    #[test]
    fn refresh_is_disabled_while_loading_or_saving() {
        let mut state = EditorState::new(false);
        assert!(!refresh_disabled(&state, false));
        state.loading = true;
        assert!(refresh_disabled(&state, false));
        state.loading = false;
        state.saving = true;
        assert!(refresh_disabled(&state, false));
        state.saving = false;
        assert!(refresh_disabled(&state, true), "`ddlLoading` (`TSE:4202`)");
    }
}
