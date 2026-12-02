//! The View DDL dialog (`components/objects/DdlViewDialog.vue`, `DVD`; plan P3.5 Task 2).
//!
//! `DialogContent sm:max-w-190`: the title `DDL - <name>` (the header drags, `DVD:59-110`), then the
//! loading line, the error with Retry, or the read-only editor (`min-h-80 max-h-[60vh]`), and the
//! footer: the "Refresh each time it opens" switch with its hint, Close, Refresh and Copy DDL.
//!
//! The DDL comes from the [`DdlCache`] (the persisted snapshot unless `refreshDdlOnOpen` is on,
//! `DVD:140-151`), goes through [`ddl_for_display`] and lands in a read-only [`SqlEditor`] that is
//! built when the state turns `Ready` and dropped when the dialog loads again or closes
//! (`DVD:250-265`).

use std::rc::Rc;
use std::time::Duration;

use dbx_core::models::connection::DatabaseType;
use dbx_core::types::ObjectSourceKind;
use gpui_kit::base::FocusTrapElement as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    canvas, div, prelude::*, ClipboardItem, Context, DispatchPhase, Entity, EventEmitter, FocusHandle, Focusable as _,
    FontWeight, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    Render, Task, WeakFocusHandle, Window,
};

use super::cache::{DdlBackend, DdlCache, ObjectDdlRequest};
use super::display::{ddl_for_display, DdlDisplaySettings};
use crate::connection_dialog::modal_queue::{button_frame, footer, ButtonKind};
use crate::connection_dialog::overlay;
use crate::connection_dialog::widgets::{help_icon, icon, icon_button, ButtonVariant};
use crate::editor::behavior::EditorBehavior;
use crate::editor::SqlEditor;
use crate::i18n::t;
use crate::icons::IconName;
use crate::query::result_pane::spinner;
use crate::settings::editor::EditorSettingsView;
use crate::sidebar::node::{NodeType, TreeNode};
use crate::structure::metadata::Sequencer;
use crate::structure_editor::ddl_hook::ViewDdlRequest;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::{ds, ds_px};
use crate::workspace::title_bar::Toast;

/// `sm:max-w-190`.
const DIALOG_WIDTH: f32 = 760.;
/// `min-h-80`.
const EDITOR_MIN_HEIGHT: f32 = 320.;
/// `max-h-[60vh]`.
const EDITOR_MAX_VIEWPORT_SHARE: f32 = 0.6;
/// `toast(t("contextMenu.ddlCopied"), 2000)` (`DVD:246`).
const COPIED_TOAST: Duration = Duration::from_millis(2000);

/// `tableDdlObjectTypeForSidebarNode` and the editor's `sqlObjectNavigationSourceKind`
/// (`CT:2027-2031`): a table has no object type.
pub fn view_ddl_object_type(object_type: &str) -> Option<ObjectSourceKind> {
    match object_type {
        "VIEW" => Some(ObjectSourceKind::View),
        "MATERIALIZED_VIEW" => Some(ObjectSourceKind::MaterializedView),
        _ => None,
    }
}

/// `loadDdl`'s request (`DVD:117-127`): the schema is the request's, else the database.
pub fn ddl_request_for_view(req: &ViewDdlRequest) -> ObjectDdlRequest {
    let schema = req.schema.clone().filter(|schema| !schema.is_empty()).unwrap_or_else(|| req.database.clone());
    ObjectDdlRequest {
        connection_id: req.connection_id.clone(),
        database: req.database.clone(),
        schema,
        table_name: req.name.clone(),
        object_type: view_ddl_object_type(&req.object_type),
        catalog: req.catalog.clone(),
    }
}

/// `sidebarNodeSupportsDdlView` (`sidebarTreeDdlShortcut.ts`): the nodes the View DDL row shows on.
pub fn sidebar_node_supports_ddl_view(node: &TreeNode) -> bool {
    matches!(node.node_type, NodeType::Table | NodeType::View | NodeType::MaterializedView)
}

/// `openSidebarDdl` (`CT:2033-2037`): a node with a connection and a database; the dialog's table name
/// is the node's label.
pub fn view_ddl_request_for_node(node: &TreeNode) -> Option<ViewDdlRequest> {
    let connection_id = node.connection_id.clone().filter(|id| !id.is_empty())?;
    let database = node.database.clone().filter(|database| !database.is_empty())?;
    let object_type = match node.node_type {
        NodeType::View => "VIEW",
        NodeType::MaterializedView => "MATERIALIZED_VIEW",
        _ => "TABLE",
    };
    Some(ViewDdlRequest {
        connection_id,
        database,
        schema: node.schema.clone(),
        catalog: node.catalog.clone(),
        name: node.label.clone(),
        object_type: object_type.to_string(),
    })
}

/// Test seam: when this global is set, the workspace's DDL surfaces read through this backend instead
/// of the core one (`CoreDdlBackend`).
#[derive(Clone)]
pub struct DdlTestBackend(pub Rc<dyn DdlBackend>);

impl gpui_kit::Global for DdlTestBackend {}

/// What the body shows.
#[derive(Clone, Debug, PartialEq)]
pub enum DdlViewState {
    /// `ddlLoading`.
    Loading,
    /// `ddlError`.
    Failed(String),
    /// `ddlContent`, formatted and quote-filtered.
    Ready(String),
}

pub enum DdlViewDialogEvent {
    Close,
}

/// A header drag in progress: where the pointer went down and the offset at that moment.
#[derive(Clone, Copy)]
struct DragStart {
    pointer: Point<Pixels>,
    offset: Point<Pixels>,
}

pub struct DdlViewDialog {
    request: ViewDdlRequest,
    db_type: Option<DatabaseType>,
    cache: DdlCache,
    backend: Rc<dyn DdlBackend>,
    state: DdlViewState,
    /// `ddlContent`: the last DDL that landed. Open and Retry clear it (`DVD:147`, `:273`); Refresh and
    /// the switch keep it while they load and when they fail, so Copy DDL still copies it (review A5).
    content: String,
    editor: Option<Entity<SqlEditor>>,
    load: Task<()>,
    seq: Sequencer,
    /// `dragOffset`: kept for one open cycle (`DVD:56-57`), so a new dialog starts at zero.
    drag_offset: Point<Pixels>,
    drag: Option<DragStart>,
    closed: bool,
    focus: FocusHandle,
    restore_focus: Option<WeakFocusHandle>,
}

impl EventEmitter<DdlViewDialogEvent> for DdlViewDialog {}

impl DdlViewDialog {
    /// Opens with `load(refreshDdlOnOpen)` (`DVD:140-151`).
    pub fn new(
        request: ViewDdlRequest,
        db_type: Option<DatabaseType>,
        cache: DdlCache,
        backend: Rc<dyn DdlBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut dialog = Self {
            request,
            db_type,
            cache,
            backend,
            state: DdlViewState::Loading,
            content: String::new(),
            editor: None,
            load: Task::ready(()),
            seq: Sequencer::default(),
            drag_offset: Point::default(),
            drag: None,
            closed: false,
            focus: cx.focus_handle(),
            restore_focus: None,
        };
        let force = cx.try_global::<EditorSettingsView>().is_some_and(EditorSettingsView::refresh_ddl_on_open);
        dialog.load(force, window, cx);
        dialog
    }

    pub fn state(&self) -> &DdlViewState {
        &self.state
    }

    /// `DDL - {{ props.tableName }}`.
    pub fn title(&self) -> String {
        format!("DDL - {}", self.request.name)
    }

    pub fn request(&self) -> &ViewDdlRequest {
        &self.request
    }

    /// The read-only editor, while the DDL is shown in one.
    pub fn editor(&self) -> Option<&Entity<SqlEditor>> {
        self.editor.as_ref()
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// The header drag offset.
    pub fn drag_offset(&self) -> Point<Pixels> {
        self.drag_offset
    }

    /// `:disabled="ddlLoading"` on Refresh.
    pub fn refresh_disabled(&self) -> bool {
        self.state == DdlViewState::Loading
    }

    /// `:disabled="!ddlContent"` on Copy DDL: the last DDL that landed, also while a Refresh loads or
    /// after it failed (`DVD:325`).
    pub fn copy_disabled(&self) -> bool {
        self.content.is_empty()
    }

    /// `loadDdl(force)` (`DVD:112-137`): the editor goes (it is built again when the text lands), the
    /// cache answers, the text is formatted off the UI thread. An older load never lands.
    pub fn load(&mut self, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.seq.begin();
        self.state = DdlViewState::Loading;
        self.editor = None;
        let request = ddl_request_for_view(&self.request);
        let (cache, backend, db_type) = (self.cache.clone(), self.backend.clone(), self.db_type);
        let settings = DdlDisplaySettings::read(cx);
        self.load = cx.spawn_in(window, async move |this, cx| {
            let outcome = match cache.load(&request, force, backend).await {
                Ok(load) => Ok(ddl_for_display(load.ddl, db_type, settings).await),
                Err(message) => Err(message),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if this.seq.is_current(id) && !this.closed {
                    this.finish(outcome, window, cx);
                }
            });
        });
        cx.notify();
    }

    /// The `ddlLoading` watch (`DVD:251-255`): a non-empty text gets its editor.
    fn finish(&mut self, outcome: Result<String, String>, window: &mut Window, cx: &mut Context<Self>) {
        match outcome {
            Ok(text) => {
                if !text.is_empty() {
                    self.build_editor(&text, window, cx);
                }
                self.content = text.clone();
                self.state = DdlViewState::Ready(text);
            }
            Err(message) => self.state = DdlViewState::Failed(message),
        }
        cx.notify();
    }

    /// `initDdlEditor` (`DVD:182-234`): a read-only SQL editor in the database's syntax with its find
    /// panel (Mod+F), focused.
    fn build_editor(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let behavior =
            cx.try_global::<EditorSettingsView>().map_or_else(EditorBehavior::defaults, EditorBehavior::from_settings);
        let db_type = self.db_type;
        let editor = cx.new(|cx| {
            let mut editor = SqlEditor::with_behavior(&behavior, window, cx);
            editor.set_database_type(db_type, cx);
            editor.set_read_only(true, cx);
            editor.set_hide_execution_controls(true, cx);
            editor
        });
        editor.update(cx, |editor, cx| editor.set_text(text, window, cx));
        window.focus(&editor.focus_handle(cx), cx);
        self.editor = Some(editor);
    }

    /// `retry` (`DVD:272-275`).
    pub fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.content.clear();
        self.load(true, window, cx);
    }

    /// `setRefreshDdlOnOpen` (`DVD:277-280`): the setting is saved; turning it on reloads from the
    /// database now.
    pub fn set_refresh_on_open(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        crate::grid::update_grid_setting("refreshDdlOnOpen", serde_json::json!(on), cx);
        if on {
            self.load(true, window, cx);
        }
        cx.notify();
    }

    /// `copyDdlContent` (`DVD:243-248`): nothing without a text.
    pub fn copy(&mut self, cx: &mut Context<Self>) {
        if self.content.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(self.content.clone()));
        Toast::show(t(cx, "contextMenu.ddlCopied"), COPIED_TOAST, cx);
    }

    /// Close, Escape, the X button, an outside press (`onClose`).
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.drag = None;
        self.editor = None;
        self.load = Task::ready(());
        overlay::close_dialog(cx.entity_id(), window, cx);
        overlay::restore_focus(&self.focus, self.restore_focus.take(), window, cx);
        // The layer's handle may be the last one, and the emit that follows in this update is lost if
        // the entity is released first (as in the other dialogs).
        let keep = cx.entity();
        cx.defer(move |cx| cx.defer(move |_| drop(keep)));
        cx.emit(DdlViewDialogEvent::Close);
        cx.notify();
    }

    fn start_drag(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        self.drag = Some(DragStart { pointer: event.position, offset: self.drag_offset });
        cx.notify();
    }

    fn drag_to(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some(start) = self.drag {
            self.drag_offset = start.offset + (position - start.pointer);
            cx.notify();
        }
    }

    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.notify();
        }
    }

    /// While a header drag runs: window-level move and up listeners (Vue's pointer capture).
    fn drag_listener(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        self.drag?;
        let this = cx.entity().downgrade();
        Some(
            canvas(
                |_, _, _| {},
                move |_, _, window, _| {
                    let on_move = this.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        let _ = on_move.update(cx, |dialog, cx| {
                            if event.pressed_button == Some(MouseButton::Left) {
                                dialog.drag_to(event.position, cx);
                            } else {
                                dialog.end_drag(cx);
                            }
                        });
                    });
                    let on_up = this.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                            let _ = on_up.update(cx, |dialog, cx| dialog.end_drag(cx));
                        }
                    });
                },
            )
            .absolute()
            .size_0(),
        )
    }

    /// The editor frame's height: the text's rows between `min-h-80` and `max-h-[60vh]`.
    fn editor_height(&self, text: &str, window: &Window, cx: &gpui_kit::App) -> Pixels {
        let font_size = self.editor.as_ref().map_or(13., |editor| editor.read(cx).look().font_size);
        let rows = text.lines().count().max(1) as f32;
        let wanted = ds_px(rows * font_size * 1.6 + 8., window);
        let min = ds_px(EDITOR_MIN_HEIGHT, window);
        let max = (window.viewport_size().height * EDITOR_MAX_VIEWPORT_SHARE).max(min);
        wanted.max(min).min(max)
    }
}

/// `Switch size="sm"` (`.dbx-switch[data-size="sm"]`): 24 x 14 px, a 12 px thumb that moves 10 px.
fn small_switch(
    id: &'static str,
    checked: bool,
    theme: &DbxTheme,
    on_toggle: impl Fn(&mut Window, &mut gpui_kit::App) + 'static,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let (border, fill, thumb) = if checked {
        (theme.primary, theme.primary, theme.primary_foreground)
    } else if theme.dark {
        (with_opacity(theme.border, 0.9), with_opacity(theme.input, 0.8), theme.background)
    } else {
        (with_opacity(theme.border, 0.8), theme.input, theme.background)
    };
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex_shrink_0()
        .w(ds(24.))
        .h(ds(14.))
        .flex()
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(border)
        .bg(fill)
        .overflow_hidden()
        .cursor_pointer()
        .child(div().ml(ds(if checked { 10. } else { 0. })).size(ds(12.)).rounded_full().bg(thumb))
        .on_click(move |_, window, cx| on_toggle(window, cx))
}

impl Render for DdlViewDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let refresh_on_open =
            cx.try_global::<EditorSettingsView>().is_some_and(EditorSettingsView::refresh_ddl_on_open);
        let (refresh_disabled, copy_disabled) = (self.refresh_disabled(), self.copy_disabled());
        let entity = cx.entity().downgrade();
        let outside = cx.entity().downgrade();
        let (close, close_x, refresh, copy, retry, toggle, label_toggle) = (
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
            cx.entity().downgrade(),
        );

        // `DialogHeader class="cursor-move select-none"` with `DialogTitle`.
        let header = v_flex()
            .id("ddl-view-header")
            .debug_selector(|| "ddl-view-header".into())
            .px_4()
            .cursor_move()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, event, _, cx| this.start_drag(event, cx)))
            .child(
                div()
                    .debug_selector(|| "ddl-view-title".into())
                    .text_size(ds(16.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.title()),
            );

        let min_height = ds(EDITOR_MIN_HEIGHT);
        let body = match self.state.clone() {
            DdlViewState::Loading => h_flex()
                .debug_selector(|| "ddl-view-loading".into())
                .min_h(min_height)
                .items_center()
                .justify_center()
                .gap_2()
                .text_size(ds(14.))
                .line_height(ds(20.))
                .text_color(theme.muted_foreground)
                .child(spinner("ddl-view-spinner", 16., theme.muted_foreground))
                .child(t(cx, "contextMenu.viewDdlLoading"))
                .into_any_element(),
            DdlViewState::Failed(message) => v_flex()
                .debug_selector(|| "ddl-view-error".into())
                .min_h(min_height)
                .items_center()
                .justify_center()
                .gap(ds(12.))
                .text_size(ds(14.))
                .line_height(ds(20.))
                .child(div().text_color(theme.destructive).child(message))
                .child(
                    button_frame("ddl-view-retry", ButtonKind::Outline, false, &theme, move |_, window, cx| {
                        let _ = retry.update(cx, |dialog, cx| dialog.retry(window, cx));
                    })
                    .h(ds(28.))
                    .gap(ds(4.))
                    .child(icon(IconName::RefreshCw, 16., theme.foreground))
                    .child(t(cx, "common.retry")),
                )
                .into_any_element(),
            DdlViewState::Ready(text) => {
                let frame = div()
                    .debug_selector(|| "ddl-view-editor".into())
                    .relative()
                    .w_full()
                    .overflow_hidden()
                    .rounded(ds(4.))
                    .border_1()
                    .border_color(theme.border);
                match &self.editor {
                    Some(editor) => frame.h(self.editor_height(&text, window, cx)).child(editor.clone()),
                    None => frame.min_h(min_height),
                }
                .into_any_element()
            }
        };

        let hint = t(cx, "contextMenu.refreshDdlOnOpenHint");
        let switch_group = h_flex()
            .mr_auto()
            .items_center()
            .gap_2()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.muted_foreground)
            .child(small_switch("ddl-view-refresh-on-open", refresh_on_open, &theme, move |window, cx| {
                let _ = toggle.update(cx, |dialog, cx| dialog.set_refresh_on_open(!refresh_on_open, window, cx));
            }))
            .child(
                h_flex()
                    .items_center()
                    .gap(ds(4.))
                    .child(
                        div()
                            .id("ddl-view-refresh-on-open-label")
                            .cursor_pointer()
                            .child(t(cx, "contextMenu.refreshDdlOnOpen"))
                            .on_click(move |_, window, cx| {
                                let _ = label_toggle
                                    .update(cx, |dialog, cx| dialog.set_refresh_on_open(!refresh_on_open, window, cx));
                            }),
                    )
                    .child(help_icon("ddl-view-hint", hint, &theme)),
            );

        let footer_row = footer(&theme)
            .child(switch_group)
            .child(
                button_frame("ddl-view-close", ButtonKind::Outline, false, &theme, move |_, window, cx| {
                    let _ = close.update(cx, |dialog, cx| dialog.close(window, cx));
                })
                .child(t(cx, "common.close")),
            )
            .child(
                button_frame(
                    "ddl-view-refresh",
                    ButtonKind::Outline,
                    refresh_disabled,
                    &theme,
                    move |_, window, cx| {
                        let _ = refresh.update(cx, |dialog, cx| dialog.load(true, window, cx));
                    },
                )
                .gap(ds(6.))
                .child(icon(IconName::RefreshCw, 16., theme.foreground))
                .child(t(cx, "structureEditor.refresh")),
            )
            .child(
                button_frame("ddl-view-copy", ButtonKind::Outline, copy_disabled, &theme, move |_, _, cx| {
                    let _ = copy.update(cx, |dialog, cx| dialog.copy(cx));
                })
                .gap(ds(6.))
                .child(icon(IconName::Clipboard, 16., theme.foreground))
                .child(t(cx, "grid.copyDdl")),
            );

        let content = v_flex()
            .id("ddl-view-dialog")
            .debug_selector(|| "ddl-view-dialog".into())
            .track_focus(&self.focus)
            .relative()
            .w_full()
            .pt_4()
            .gap_4()
            .text_size(ds(14.))
            .line_height(ds(20.))
            .text_color(theme.popover_foreground)
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    let _ = entity.update(cx, |dialog, cx| dialog.close(window, cx));
                    cx.stop_propagation();
                }
            })
            .on_mouse_down_out(move |_, window, cx| {
                // A prompt stacked above the dialog takes the clicks.
                let covered = overlay::host(window, cx).is_some_and(|host| host.read(cx).prompt().is_some());
                if !covered {
                    let _ = outside.update(cx, |dialog, cx| dialog.close(window, cx));
                }
            })
            .child(header)
            // `grid gap-3` body.
            .child(v_flex().px_4().min_w_0().child(body))
            .child(footer_row)
            .child(
                // The `DialogClose` ghost `icon-sm` button: `absolute top-2 right-2`.
                div().absolute().top_2().right_2().child(
                    icon_button("ddl-view-close-x", IconName::X, 28., 16., ButtonVariant::Ghost, false, &theme)
                        .on_click(move |_, window, cx| {
                            let _ = close_x.update(cx, |dialog, cx| dialog.close(window, cx));
                        }),
                ),
            )
            .children(self.drag_listener(cx));

        div().size_full().p(ds(overlay::VIEWPORT_MARGIN)).flex().items_center().justify_center().child(
            v_flex()
                .id("ddl-view-surface")
                .debug_selector(|| "ddl-view-surface".into())
                .relative()
                .left(self.drag_offset.x)
                .top(self.drag_offset.y)
                .w(ds(DIALOG_WIDTH))
                .max_w_full()
                .max_h_full()
                .overflow_hidden()
                .bg(theme.popover)
                .text_color(theme.popover_foreground)
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius_lg)
                .shadow_lg()
                .child(content)
                .focus_trap("ddl-view-trap", &self.focus),
        )
    }
}

/// Opens the dialog in the overlay dialog layer of `window`. `None` when the window has no layer or a
/// dialog is already open in it (nothing shows).
pub fn open_ddl_view_dialog(
    request: ViewDdlRequest,
    db_type: Option<DatabaseType>,
    cache: DdlCache,
    backend: Rc<dyn DdlBackend>,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> Option<Entity<DdlViewDialog>> {
    let host = overlay::host(window, cx)?;
    if host.read(cx).dialog().is_some() {
        return None;
    }
    let dialog = cx.new(|cx| DdlViewDialog::new(request, db_type, cache, backend, window, cx));
    let restore = window.focused(cx).map(|focus| focus.downgrade());
    dialog.update(cx, |dialog, _| dialog.restore_focus = restore);
    overlay::show_dialog(dialog.clone().into(), window, cx);
    window.focus(&dialog.read(cx).focus.clone(), cx);
    Some(dialog)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(node_type: NodeType) -> TreeNode {
        let mut node = TreeNode::new("c1:db:users", "users", node_type);
        node.connection_id = Some("c1".into());
        node.database = Some("db".into());
        node
    }

    /// `tableDdlObjectTypeForSidebarNode` (`CT:2027-2031`).
    #[test]
    fn view_ddl_object_type_maps_vue_kinds() {
        assert_eq!(view_ddl_object_type("TABLE"), None);
        assert_eq!(view_ddl_object_type("VIEW"), Some(ObjectSourceKind::View));
        assert_eq!(view_ddl_object_type("MATERIALIZED_VIEW"), Some(ObjectSourceKind::MaterializedView));
        assert_eq!(view_ddl_object_type(""), None);
        let request = view_ddl_request_for_node(&node(NodeType::MaterializedView)).unwrap();
        assert_eq!(request.object_type, "MATERIALIZED_VIEW");
        assert_eq!(view_ddl_request_for_node(&node(NodeType::Table)).unwrap().object_type, "TABLE");
        assert_eq!(view_ddl_request_for_node(&node(NodeType::View)).unwrap().object_type, "VIEW");
    }

    /// `props.schema || props.database` (`DVD:117`).
    #[test]
    fn ddl_request_falls_back_to_database_schema() {
        let mut request = view_ddl_request_for_node(&node(NodeType::Table)).unwrap();
        assert_eq!(ddl_request_for_view(&request).schema, "db");
        request.schema = Some(String::new());
        assert_eq!(ddl_request_for_view(&request).schema, "db");
        request.schema = Some("public".into());
        let ddl = ddl_request_for_view(&request);
        assert_eq!((ddl.schema.as_str(), ddl.table_name.as_str(), ddl.object_type), ("public", "users", None));
    }

    /// `openSidebarDdl` needs a connection and a database (`CT:2033-2035`).
    #[test]
    fn node_request_needs_connection_and_database() {
        let mut no_database = node(NodeType::Table);
        no_database.database = None;
        assert_eq!(view_ddl_request_for_node(&no_database), None);
        let mut no_connection = node(NodeType::Table);
        no_connection.connection_id = None;
        assert_eq!(view_ddl_request_for_node(&no_connection), None);
    }

    /// `sidebarTreeDdlShortcut.spec.ts`: the table, view and materialized view rows only.
    #[test]
    fn sidebar_ddl_shortcut_targets_match_vue() {
        for yes in [NodeType::Table, NodeType::View, NodeType::MaterializedView] {
            assert!(sidebar_node_supports_ddl_view(&node(yes.clone())), "{yes:?}");
        }
        for no in [
            NodeType::Connection,
            NodeType::Database,
            NodeType::Schema,
            NodeType::Column,
            NodeType::Index,
            NodeType::Procedure,
            NodeType::GroupTables,
        ] {
            assert!(!sidebar_node_supports_ddl_view(&node(no.clone())), "{no:?}");
        }
    }
}
