//! The Triggers tab (Task 7): the trigger list with inline rename, timing and event editors, and the
//! statement editor of the selected trigger below it (`TSE:5056-5139`), plus the Add Trigger button
//! (`TSE:4400-4403`). The pane scrolls in the shell.

use gpui_kit::component::input::Textarea;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, relative, AnyElement, Context, Focusable as _, FontWeight, KeyDownEvent, SharedString, Window,
};

use super::relations::{
    can_edit_trigger_draft, can_edit_triggers, focus_ring, outline_badge, render_tab_notice, set_tab_stop, stop_press,
    sync_input, sync_textarea, trigger_editor_kind, FocusRing, RelationsState, SelectBox, SelectKind, TabNotice,
    TriggerEditorKind,
};
use super::surface::StructureEditor;
use super::tab_strip::{icon, tool_button, ToolKind};
use crate::i18n::t;
use crate::icons::IconName;
use crate::structure::draft::TriggerDraft;
use crate::structure::metadata::MetadataFacet;
use crate::theme::{with_opacity, DbxTheme};
use crate::widgets::form_grid::MONO_FAMILY;
use crate::workspace::metrics::ds;

/// `w-28` of the timing control and of the text event control, `w-24` of the event select.
const TIMING_WIDTH: f32 = 112.;
const EVENT_TEXT_WIDTH: f32 = 112.;
const EVENT_SELECT_WIDTH: f32 = 96.;

impl StructureEditor {
    /// The pane content.
    pub(super) fn render_triggers_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        self.prune_relation_widgets();
        self.normalize_trigger_selection();
        let notice = if self.triggers_loading() {
            Some(TabNotice::Loading)
        } else if let Some(error) = self.state.secondary_errors.get(&MetadataFacet::Triggers) {
            Some(TabNotice::Error(error.clone()))
        } else if self.state.draft.triggers.is_empty() {
            Some(TabNotice::Empty)
        } else {
            None
        };
        let body = match notice {
            Some(notice) => render_tab_notice(notice, &theme, cx),
            None => self.render_trigger_master_detail(&theme, window, cx),
        };
        v_flex()
            .size_full()
            .min_h_0()
            .child(body)
            .children(self.render_select_menu(&theme, window, cx))
            .into_any_element()
    }

    /// `flex h-full min-h-0 flex-col gap-1.5`: the list, then the statement of the selected trigger.
    fn render_trigger_master_detail(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = self.density_metrics();
        let triggers = self.state.draft.triggers.clone();
        let selected = self.relations.selected_trigger.clone();
        let rows: Vec<AnyElement> = triggers
            .iter()
            .enumerate()
            .map(|(index, trigger)| {
                let is_selected = selected.as_deref() == Some(trigger.id.as_str());
                self.render_trigger_row(index, trigger, is_selected, theme, window, cx)
            })
            .collect();
        let has_selection = selected.is_some();
        let list = v_flex()
            .id("structure-trigger-list")
            .debug_selector(|| "structure-trigger-list".into())
            .flex_shrink_0()
            .min_h(ds(96.))
            .max_h(relative(if has_selection { 0.45 } else { 1. }))
            .overflow_y_scroll()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .children(rows);
        let detail = selected
            .as_ref()
            .and_then(|id| triggers.iter().find(|trigger| &trigger.id == id))
            .map(|trigger| self.render_trigger_detail(trigger, theme, window, cx));
        v_flex()
            .size_full()
            .min_h_0()
            .gap(ds(6.))
            .text_size(ds(m.font_size))
            .child(list)
            .children(detail)
            .into_any_element()
    }

    /// One compact row of the list (`TSE:5070-5125`).
    fn render_trigger_row(
        &mut self,
        index: usize,
        trigger: &TriggerDraft,
        is_selected: bool,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = self.density_metrics();
        let loading = self.triggers_loading();
        let editable = can_edit_trigger_draft(trigger, &self.ctx, loading);
        let kind = trigger_editor_kind(&self.ctx);
        let (name_input, timing_input, event_input, _) = self.trigger_widgets(&trigger.id, window, cx);
        sync_input(&name_input, &trigger.name, window, cx);
        sync_input(&timing_input, &trigger.timing, window, cx);
        sync_input(&event_input, &trigger.event, window, cx);
        let renaming = self.relations.renaming_trigger.as_deref() == Some(trigger.id.as_str());
        let id = trigger.id.clone();
        let select_height = 32.;
        let timing_box = SelectBox {
            width: Some(TIMING_WIDTH),
            height: select_height,
            font_size: 14.,
            pad_left: 10.,
            pad_right: 8.,
            radius: 6.,
            ring: FocusRing::Default,
        };
        let title = t(cx, "structureEditor.triggerName");

        // The name: an input while renaming, else the label (`TSE:5077-5089`).
        let name: AnyElement = if renaming {
            let input = self.relation_control(&name_input, !editable, true, cx);
            div()
                .debug_selector(move || format!("structure-trigger-rename-{index}"))
                .flex_1()
                .min_w_0()
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.finish_rename_trigger(cx);
                        cx.stop_propagation();
                    }
                }))
                .child(input)
                .into_any_element()
        } else {
            // `:title="trigger.name || t('structureEditor.triggerName')"` (`TSE:5089`).
            let empty = trigger.name.is_empty();
            let text: SharedString = if empty { title.clone() } else { trigger.name.clone().into() };
            let tip = text.clone();
            div()
                .id(("structure-trigger-name", index))
                .debug_selector(move || format!("structure-trigger-name-{index}"))
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(MONO_FAMILY)
                .when(empty, |name| name.italic().text_color(theme.muted_foreground))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .child(text)
                .into_any_element()
        };

        // Pencil, or Check while renaming; both titled `structureEditor.triggerName` (`TSE:5090`,
        // `:5093`). Each is a Tab stop of its own while enabled (the pencil is disabled with the row).
        let rename_id = id.clone();
        let rename_tip = title.clone();
        let rename_button = if renaming {
            let focus = self.control_focus(&RelationsState::button_key("trigger-done", &id), false, window, cx);
            let button = tool_button(
                "structure-trigger-rename-done",
                ToolKind::Ghost,
                false,
                m,
                theme,
                cx.listener(|this, _, _, cx| this.finish_rename_trigger(cx)),
            )
            .child(icon(IconName::Check, m.icon_size, theme.foreground));
            focus_ring(button, &focus, FocusRing::Default, theme, cx)
        } else {
            let button = tool_button(
                "structure-trigger-rename",
                ToolKind::Ghost,
                !editable,
                m,
                theme,
                cx.listener(move |this, _, _, cx| this.start_rename_trigger(&rename_id, cx)),
            )
            .child(icon(IconName::Pencil, m.icon_size, theme.foreground));
            if editable {
                let focus = self.control_focus(&RelationsState::button_key("trigger-rename", &id), false, window, cx);
                focus_ring(button, &focus, FocusRing::Default, theme, cx)
            } else {
                button
            }
        }
        .tooltip(move |window, cx| Tooltip::new(rename_tip.clone()).build(window, cx));

        // Timing: text for Oracle, else a select (`TSE:5096-5104`). The text input stops the press as
        // `@click.stop` does, so clicking into it keeps the row's selection.
        let timing: AnyElement = if kind == TriggerEditorKind::Oracle {
            stop_press(self.relation_control(&timing_input, !editable, false, cx))
                .debug_selector(move || format!("structure-trigger-timing-{index}"))
                .w(ds(TIMING_WIDTH))
                .into_any_element()
        } else {
            let known = super::relations::timing_options(&self.ctx).contains(&trigger.timing.as_str());
            let label: SharedString = if known { trigger.timing.clone().into() } else { SharedString::default() };
            self.plain_select(SelectKind::TriggerTiming, &id, label, !editable, timing_box, theme, window, cx)
        };
        // Event: text for Oracle and SQL Server, else a select (`TSE:5105-5113`); the text input stops
        // the press too.
        let event: AnyElement = if kind != TriggerEditorKind::Select {
            stop_press(self.relation_control(&event_input, !editable, false, cx))
                .debug_selector(move || format!("structure-trigger-event-{index}"))
                .w(ds(EVENT_TEXT_WIDTH))
                .into_any_element()
        } else {
            let known = super::relations::trigger_event_options().contains(&trigger.event.as_str());
            let label: SharedString = if known { trigger.event.clone().into() } else { SharedString::default() };
            let event_box = SelectBox { width: Some(EVENT_SELECT_WIDTH), ..timing_box };
            self.plain_select(SelectKind::TriggerEvent, &id, label, !editable, event_box, theme, window, cx)
        };

        // The enabled badge of an existing trigger (`TSE:5114-5116`).
        let badge = trigger.original.as_ref().and_then(|original| original.enabled).map(|enabled| {
            let key = if enabled { "damengJobAdmin.enabled" } else { "damengJobAdmin.disabled" };
            outline_badge(t(cx, key), false, Some(m.font_size), theme)
        });

        // Drop or Restore, or Remove (`TSE:5117-5124`).
        let saved = trigger.original.is_some();
        let action_id = id.clone();
        let (action_name, action_icon, action_label) = if saved {
            let label = if trigger.marked_for_drop { "structureEditor.restore" } else { "structureEditor.drop" };
            ("structure-trigger-drop", IconName::Trash2, label)
        } else {
            ("structure-trigger-remove", IconName::X, "structureEditor.remove")
        };
        let action = tool_button(
            action_name,
            ToolKind::Ghost,
            false,
            m,
            theme,
            cx.listener(move |this, _, window, cx| {
                if saved {
                    this.toggle_drop_trigger(&action_id, window, cx);
                } else {
                    this.remove_new_trigger(&action_id, window, cx);
                }
            }),
        )
        .child(icon(action_icon, m.icon_size, theme.foreground))
        .child(t(cx, action_label));
        // Never disabled (`TSE:5117-5124`), so always a Tab stop.
        let action_focus = self.control_focus(&RelationsState::button_key("trigger-action", &id), false, window, cx);
        let action = focus_ring(action, &action_focus, FocusRing::Default, theme, cx);

        let hover = with_opacity(theme.accent, 0.4);
        let select_id = id.clone();
        h_flex()
            .id(("structure-trigger-row", index))
            .debug_selector(move || format!("structure-trigger-row-{index}"))
            .w_full()
            .items_center()
            .gap(ds(6.))
            .border_b_1()
            .border_color(theme.border)
            .px(ds(m.cell_padding_x))
            .py(ds(m.header_padding_y))
            .text_size(ds(m.font_size))
            .cursor_pointer()
            .when(is_selected, |row| row.bg(theme.accent).text_color(theme.accent_foreground))
            .when(!is_selected, |row| row.hover(move |style| style.bg(hover)))
            .when(trigger.marked_for_drop, |row| row.bg(with_opacity(theme.destructive, 0.05)).opacity(0.6))
            .on_click(cx.listener(move |this, _, _, cx| this.select_trigger(&select_id, cx)))
            .child(name)
            .child(stop_press(rename_button).debug_selector(move || {
                if renaming {
                    format!("structure-trigger-rename-done-{index}")
                } else {
                    format!("structure-trigger-rename-button-{index}")
                }
            }))
            .child(timing)
            .child(event)
            .children(badge)
            .child(
                div()
                    .debug_selector(move || format!("structure-trigger-action-{index}"))
                    .flex_shrink_0()
                    .font_weight(FontWeight::MEDIUM)
                    .child(stop_press(action)),
            )
            .into_any_element()
    }

    /// The statement pane of the selected trigger (`TSE:5128-5138`): its name and a multi-line editor.
    fn render_trigger_detail(
        &mut self,
        trigger: &TriggerDraft,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let m = self.density_metrics();
        let editable = can_edit_trigger_draft(trigger, &self.ctx, self.triggers_loading());
        let (_, _, _, statement) = self.trigger_widgets(&trigger.id, window, cx);
        sync_textarea(&statement, &trigger.statement, window, cx);
        // A disabled `<textarea>` is not tabbable.
        set_tab_stop(&statement.read(cx).focus_handle(cx), editable);
        let title: SharedString =
            if trigger.name.is_empty() { t(cx, "structureEditor.triggerName") } else { trigger.name.clone().into() };
        // `:title="selectedTrigger.name"` (`TSE:5129`): no tooltip for an unnamed trigger.
        let tip: Option<SharedString> = (!trigger.name.is_empty()).then(|| trigger.name.clone().into());
        v_flex()
            .id("structure-trigger-detail")
            .debug_selector(|| "structure-trigger-detail".into())
            .flex_1()
            .min_h_0()
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .px(ds(m.cell_padding_x))
            .py(ds(m.header_padding_y))
            .text_size(ds(m.font_size))
            .when(trigger.marked_for_drop, |pane| pane.bg(with_opacity(theme.destructive, 0.05)).opacity(0.6))
            .child(
                h_flex()
                    .id("structure-trigger-title-row")
                    .min_w_0()
                    .items_center()
                    .gap(ds(6.))
                    .font_family(MONO_FAMILY)
                    .font_weight(FontWeight::MEDIUM)
                    .when_some(tip, |row, tip| {
                        row.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    })
                    .child(div().debug_selector(|| "structure-trigger-title".into()).truncate().child(title)),
            )
            .child(
                div().mt(ds(6.)).flex_1().min_h_0().w_full().child(
                    Textarea::new(&statement)
                        .h(relative(1.))
                        .rounded(ds(6.))
                        .px(ds(m.control_padding_x))
                        .py(ds(m.cell_padding_y))
                        .text_size(ds(m.font_size))
                        .font_family(MONO_FAMILY)
                        .disabled(!editable),
                ),
            )
            .into_any_element()
    }

    /// The Add Trigger button of the tool group (`TSE:4400-4403`).
    pub(super) fn render_trigger_tools(
        &mut self,
        theme: &DbxTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let m = self.density_metrics();
        let disabled = !can_edit_triggers(&self.ctx) || self.triggers_loading();
        let focus = self.control_focus("tool-add-trigger", false, window, cx);
        let button = tool_button(
            "structure-add-trigger",
            ToolKind::Primary,
            disabled,
            m,
            theme,
            cx.listener(|this, _, window, cx| this.add_trigger(window, cx)),
        )
        .child(icon(IconName::Plus, m.icon_size, theme.primary_foreground))
        .child(t(cx, "structureEditor.addTrigger"));
        // A disabled button is no Tab stop.
        let button = if disabled { button } else { focus_ring(button, &focus, FocusRing::Default, theme, cx) };
        vec![button.into_any_element()]
    }
}
