//! P5.1 Task 3: the date-time field (trigger and popover host around the P2.8 picker). Specs replayed:
//! `DateTimePicker.spec.ts:51-150`, `DateTimePicker.dialog.spec.ts:70-143`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::theme::DbxTheme;
use dbx_gpui::widgets::date_time_field::{DateTimeField, DateTimeFieldEvent, DateTimeFieldOptions};
use dbx_gpui::widgets::date_time_picker::{
    current_local_date_time, format_local_date_time, parse_local_date_time, LocalDateTime, Validation,
};
use dbx_gpui::workspace::metrics::rem_scale;
use gpui_kit::{
    div, prelude::*, px, Context, Entity, KeyBinding, KeyDownEvent, Modifiers, MouseButton, Render, TestAppContext,
    VisualTestContext, Window,
};

gpui_kit::actions!(date_time_field_test, [HostEscape]);

const PARENT_WIDTH: f32 = 400.;

struct Host {
    field: Entity<DateTimeField>,
    /// Escape keys that reached the host (a dialog's own Escape handler).
    escapes: Rc<Cell<usize>>,
    /// Presses on the sibling button (`data-dialog-outside`).
    outside_presses: Rc<Cell<usize>>,
    dialog_open: Rc<Cell<bool>>,
    /// The dialog closes on an Escape *action* bound in its key context (`ConnectionDialog`), not a raw listener.
    action_host: bool,
    /// Margin above the field.
    top: f32,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let escapes = self.escapes.clone();
        let dialog_open = self.dialog_open.clone();
        let outside = self.outside_presses.clone();
        let (action_host, top) = (self.action_host, self.top);
        let (action_escapes, action_dialog_open) = (escapes.clone(), dialog_open.clone());
        div()
            .size_full()
            .relative()
            // Either a raw key listener or an action bound in the host's own key context.
            .when(!action_host, |host| {
                host.on_key_down(move |event: &KeyDownEvent, _, _| {
                    if event.keystroke.key == "escape" {
                        escapes.set(escapes.get() + 1);
                        dialog_open.set(false);
                    }
                })
            })
            .when(action_host, |host| {
                host.key_context("DialogHost").on_action(move |_: &HostEscape, _, _| {
                    action_escapes.set(action_escapes.get() + 1);
                    action_dialog_open.set(false);
                })
            })
            .child(
                div().debug_selector(|| "parent".to_owned()).mt(px(top)).w(px(PARENT_WIDTH)).child(self.field.clone()),
            )
            // Beside the card (which hangs under the field at x 0..312), not under it.
            .child(
                div()
                    .id("outside")
                    .debug_selector(|| "outside".to_owned())
                    .absolute()
                    .left(px(600.))
                    .top(px(40.))
                    .w(px(80.))
                    .h(px(30.))
                    .on_mouse_down(MouseButton::Left, move |_, _, _| outside.set(outside.get() + 1)),
            )
    }
}

struct Harness {
    field: Entity<DateTimeField>,
    cx: VisualTestContext,
    events: Rc<RefCell<Vec<DateTimeFieldEvent>>>,
    escapes: Rc<Cell<usize>>,
    outside_presses: Rc<Cell<usize>>,
    dialog_open: Rc<Cell<bool>>,
}

fn at(y: i64, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> LocalDateTime {
    LocalDateTime::new(y, mo, d, h, mi, s)
}

/// Where the field sits and what hosts it.
#[derive(Clone, Copy)]
struct Setup {
    top: f32,
    window: (f32, f32),
    action_host: bool,
}

impl Default for Setup {
    fn default() -> Self {
        Setup { top: 0., window: (800., 600.), action_host: false }
    }
}

fn harness(cx: &mut TestAppContext, options: DateTimeFieldOptions) -> Harness {
    harness_with(cx, options, Setup::default())
}

fn harness_with(cx: &mut TestAppContext, options: DateTimeFieldOptions, setup: Setup) -> Harness {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.bind_keys([KeyBinding::new("escape", HostEscape, Some("DialogHost"))]);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
    });
    let escapes = Rc::new(Cell::new(0));
    let outside_presses = Rc::new(Cell::new(0));
    let dialog_open = Rc::new(Cell::new(true));
    let slot: Rc<RefCell<Option<Entity<DateTimeField>>>> = Rc::default();
    let out = slot.clone();
    let (e, o, d) = (escapes.clone(), outside_presses.clone(), dialog_open.clone());
    let window = cx.add_window(move |window, cx| {
        let field = cx.new(|cx| DateTimeField::new(options, cx));
        *out.borrow_mut() = Some(field.clone());
        let host = cx.new(|_| Host {
            field,
            escapes: e,
            outside_presses: o,
            dialog_open: d,
            action_host: setup.action_host,
            top: setup.top,
        });
        gpui_kit::component::Root::new(host, window, cx)
    });
    let field = slot.borrow_mut().take().expect("field");
    let events: Rc<RefCell<Vec<DateTimeFieldEvent>>> = Rc::default();
    let sink = events.clone();
    cx.update(|cx| {
        let subscription =
            cx.subscribe(&field, move |_, event: &DateTimeFieldEvent, _| sink.borrow_mut().push(event.clone()));
        std::mem::forget(subscription);
    });
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(gpui_kit::size(px(setup.window.0), px(setup.window.1)));
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    Harness { field, cx, events, escapes, outside_presses, dialog_open }
}

impl Harness {
    /// A few parks: the popover re-renders once after its card is measured.
    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.run_until_parked();
        }
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector).expect(selector);
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.cx.run_until_parked();
    }

    fn open(&mut self) {
        let field = self.field.clone();
        self.cx.update(|window, cx| field.update(cx, |field, cx| field.open(window, cx)));
        self.cx.run_until_parked();
    }

    fn is_open(&mut self) -> bool {
        let field = self.field.clone();
        self.cx.update(|_, cx| field.read(cx).is_open())
    }

    fn value(&mut self) -> Option<LocalDateTime> {
        let field = self.field.clone();
        self.cx.update(|_, cx| field.read(cx).value())
    }

    fn picker(&mut self) -> Entity<dbx_gpui::widgets::date_time_picker::DateTimePicker> {
        let field = self.field.clone();
        self.cx.update(|_, cx| field.read(cx).picker().cloned().expect("open picker"))
    }

    /// The draft's text.
    fn text(&mut self) -> String {
        let picker = self.picker();
        self.cx.update(|_, cx| picker.read(cx).model.text.clone())
    }

    fn type_text(&mut self, text: &str) {
        let picker = self.picker();
        self.cx.update(|_, cx| {
            picker.update(cx, |picker, cx| {
                picker.model.update_text_input(text);
                cx.notify();
            })
        });
    }

    fn apply(&mut self) {
        let picker = self.picker();
        self.cx.update(|_, cx| picker.update(cx, |picker, cx| picker.apply(cx)));
        self.cx.run_until_parked();
    }

    fn can_apply(&mut self) -> bool {
        let picker = self.picker();
        self.cx.update(|_, cx| picker.read(cx).model.can_apply())
    }

    fn events(&self) -> Vec<DateTimeFieldEvent> {
        self.events.borrow().clone()
    }
}

fn with_value() -> DateTimeFieldOptions {
    DateTimeFieldOptions { value: Some(at(2024, 2, 28, 8, 9, 10)), ..Default::default() }
}

#[gpui_kit::test]
fn trigger_shows_formatted_value_or_placeholder(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    let field = h.field.clone();
    assert_eq!(h.cx.update(|_, cx| field.read(cx).trigger_text(cx)).as_ref(), "2024-02-28 08:09:10");
    h.cx.update(|_, cx| field.update(cx, |field, cx| field.set_value(None, cx)));
    assert_eq!(h.cx.update(|_, cx| field.read(cx).trigger_text(cx)).as_ref(), "YYYY-MM-DD HH:mm:ss");
    h.cx.update(|_, cx| {
        field.update(cx, |field, cx| {
            field.set_options(DateTimeFieldOptions { placeholder: Some("Never".into()), ..Default::default() }, cx)
        })
    });
    assert_eq!(h.cx.update(|_, cx| field.read(cx).trigger_text(cx)).as_ref(), "Never");
}

#[gpui_kit::test]
fn compact_and_full_width_sizes(cx: &mut TestAppContext) {
    let mut h = harness(cx, DateTimeFieldOptions { compact: true, ..with_value() });
    let scale = h.cx.update(|_, cx| rem_scale(cx));
    let trigger = h.cx.debug_bounds("date-time-field").expect("trigger");
    assert!((f32::from(trigger.size.height) - 24. * scale).abs() < 0.5, "h-6");
    assert!(f32::from(trigger.size.width) > 0.);
    let field = h.field.clone();
    h.cx.update(|_, cx| field.update(cx, |field, cx| field.set_options(with_value(), cx)));
    h.cx.run_until_parked();
    let trigger = h.cx.debug_bounds("date-time-field").expect("trigger");
    assert!((f32::from(trigger.size.height) - 32. * scale).abs() < 0.5, "h-8");
    assert!(f32::from(trigger.size.width) < PARENT_WIDTH, "inline by default");
    h.cx.update(|_, cx| {
        field.update(cx, |field, cx| field.set_options(DateTimeFieldOptions { full_width: true, ..with_value() }, cx))
    });
    h.cx.run_until_parked();
    let parent = h.cx.debug_bounds("parent").expect("parent");
    let trigger = h.cx.debug_bounds("date-time-field").expect("trigger");
    assert!((f32::from(trigger.size.width) - f32::from(parent.size.width)).abs() < 0.5, "w-full");
}

#[gpui_kit::test]
fn disabled_field_never_opens(cx: &mut TestAppContext) {
    let mut h = harness(cx, DateTimeFieldOptions { disabled: true, ..with_value() });
    h.click("date-time-field");
    assert!(!h.is_open());
    h.open();
    assert!(!h.is_open());
    assert!(h.events().is_empty());
}

#[gpui_kit::test]
fn click_opens_picker_and_begins_draft(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.click("date-time-field");
    assert!(h.is_open());
    assert_eq!(h.events(), vec![DateTimeFieldEvent::OpenChanged(true)]);
    assert_eq!(h.text(), "2024-02-28 08:09:10");
    // Mounted in a sized window: the card is drawn under the trigger at the picker width.
    let scale = h.cx.update(|_, cx| rem_scale(cx));
    let trigger = h.cx.debug_bounds("date-time-field").expect("trigger");
    let card = h.cx.debug_bounds("date-time-field-popover-card").expect("card");
    assert!((f32::from(card.size.width) - 312. * scale).abs() < 0.5);
    // One card, as in Vue (`DTP:361`): the picker itself is the card, with no second frame around it.
    let picker = h.cx.debug_bounds("date-time-picker").expect("picker");
    assert_eq!(picker, card, "the picker fills the popover layer");
    assert!(f32::from(card.size.height) > 0.);
    assert!((f32::from(card.origin.x) - f32::from(trigger.origin.x)).abs() < 0.5, "align start {card:?} {trigger:?}");
    assert!(f32::from(card.origin.y) > f32::from(trigger.bottom()), "side bottom");
    // A second open is a no-op (`DTP:130`).
    h.open();
    assert_eq!(h.events().len(), 1);
}

#[gpui_kit::test]
fn empty_field_begins_the_draft_at_now(cx: &mut TestAppContext) {
    let mut h = harness(cx, DateTimeFieldOptions::default());
    h.open();
    let draft = parse_local_date_time(&h.text()).expect("a local date-time");
    let now = current_local_date_time();
    assert!((draft.year - now.year).abs() <= 1);
    assert!(h.can_apply(), "Apply stays enabled for \"now\"");
}

#[gpui_kit::test]
fn typed_and_calendar_changes_stay_in_draft_until_apply(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.open();
    h.type_text("2024-02-29 11:12:13");
    assert_eq!(h.value(), Some(at(2024, 2, 28, 8, 9, 10)), "the value is untouched by the draft");
    let picker = h.picker();
    h.cx.update(|_, cx| picker.update(cx, |picker, _| picker.model.select_date(at(2024, 2, 29, 0, 0, 0))));
    assert_eq!(h.value(), Some(at(2024, 2, 28, 8, 9, 10)));
    assert_eq!(h.events(), vec![DateTimeFieldEvent::OpenChanged(true)]);
    h.apply();
    assert_eq!(h.value(), Some(at(2024, 2, 29, 11, 12, 13)));
}

#[gpui_kit::test]
fn apply_emits_applied_and_closes_and_sets_value(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.open();
    h.type_text("2025-01-02 03:04:05");
    h.apply();
    let applied = at(2025, 1, 2, 3, 4, 5);
    assert_eq!(
        h.events(),
        vec![
            DateTimeFieldEvent::OpenChanged(true),
            DateTimeFieldEvent::Applied(applied),
            DateTimeFieldEvent::OpenChanged(false)
        ]
    );
    assert!(!h.is_open());
    assert_eq!(h.value(), Some(applied));
    assert_eq!(h.cx.debug_bounds("date-time-field-popover-card"), None, "the popover is gone");
}

#[gpui_kit::test]
fn invalid_draft_cannot_apply(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.open();
    h.type_text("2026-02-31 00:00:00");
    assert!(!h.can_apply());
    h.apply();
    assert!(h.is_open());
    assert_eq!(h.events(), vec![DateTimeFieldEvent::OpenChanged(true)]);
    assert_eq!(h.value(), Some(at(2024, 2, 28, 8, 9, 10)));
}

#[gpui_kit::test]
fn out_of_range_draft_cannot_apply(cx: &mut TestAppContext) {
    let mut h = harness(cx, DateTimeFieldOptions { min: Some(at(2024, 3, 1, 0, 0, 0)), ..with_value() });
    h.open();
    assert!(!h.can_apply(), "the stored value is below min (`spec :104-114`)");
    let picker = h.picker();
    assert_eq!(h.cx.update(|_, cx| picker.read(cx).model.validation()), Some(Validation::OutOfRange));
    h.apply();
    assert!(h.is_open());
    h.type_text("2024-03-05 00:00:00");
    assert!(h.can_apply());
    h.type_text("2024-02-01 00:00:00");
    assert!(!h.can_apply(), "below min again");
}

#[gpui_kit::test]
fn draft_above_max_cannot_apply(cx: &mut TestAppContext) {
    let mut h = harness(cx, DateTimeFieldOptions { max: Some(at(2024, 2, 1, 0, 0, 0)), ..with_value() });
    h.open();
    assert!(!h.can_apply());
    h.type_text("2024-01-15 00:00:00");
    assert!(h.can_apply());
}

#[gpui_kit::test]
fn escape_cancels_and_is_consumed(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.open();
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(!h.is_open());
    assert_eq!(
        h.events(),
        vec![
            DateTimeFieldEvent::OpenChanged(true),
            DateTimeFieldEvent::Cancelled,
            DateTimeFieldEvent::OpenChanged(false)
        ]
    );
    assert_eq!(h.escapes.get(), 0, "the host's own key listener never sees the Escape");
}

#[gpui_kit::test]
fn cancel_button_discards_draft(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.open();
    h.type_text("2024-03-01 11:12:13");
    h.click("date-time-picker-cancel");
    assert!(!h.is_open());
    assert_eq!(h.value(), Some(at(2024, 2, 28, 8, 9, 10)));
    assert_eq!(
        h.events(),
        vec![
            DateTimeFieldEvent::OpenChanged(true),
            DateTimeFieldEvent::Cancelled,
            DateTimeFieldEvent::OpenChanged(false)
        ]
    );
}

#[gpui_kit::test]
fn outside_press_cancels_and_passes_through(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.open();
    h.type_text("2024-03-01 11:12:13");
    let outside = h.cx.debug_bounds("outside").expect("sibling button");
    let card = h.cx.debug_bounds("date-time-field-popover-card").expect("card");
    assert!(!card.intersects(&outside), "the target sits beside the card: {card:?} vs {outside:?}");
    h.cx.simulate_mouse_down(outside.center(), MouseButton::Left, Modifiers::none());
    h.cx.run_until_parked();
    assert!(!h.is_open());
    assert_eq!(h.outside_presses.get(), 1, "the press still reached the sibling (`dialog spec :130-133`)");
    assert_eq!(h.value(), Some(at(2024, 2, 28, 8, 9, 10)));
    assert!(h.events().contains(&DateTimeFieldEvent::Cancelled));
    assert!(h.dialog_open.get(), "the host dialog stays open");
}

#[gpui_kit::test]
fn escape_inside_dialog_host_keeps_dialog_open(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.open();
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(!h.is_open(), "the picker closed");
    assert!(h.dialog_open.get(), "the dialog's Escape handler did not run");
    assert_eq!(h.escapes.get(), 0);
    // With the picker closed, Escape reaches the dialog again.
    h.cx.simulate_keystrokes("escape");
    assert_eq!(h.escapes.get(), 1);
    assert!(!h.dialog_open.get());
}

#[gpui_kit::test]
fn press_on_the_trigger_while_open_closes_without_reopening(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.click("date-time-field");
    assert!(h.is_open());
    h.click("date-time-field");
    assert!(!h.is_open());
}

#[gpui_kit::test]
fn second_open_starts_a_fresh_draft(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.open();
    h.type_text("2030-05-06 07:08:09");
    let field = h.field.clone();
    h.cx.update(|window, cx| field.update(cx, |field, cx| field.close(window, cx)));
    h.cx.run_until_parked();
    assert!(!h.is_open());
    h.open();
    assert_eq!(h.text(), "2024-02-28 08:09:10");
}

#[gpui_kit::test]
fn grid_key_move_model_steps(cx: &mut TestAppContext) {
    // `dialog spec :84-115`: ArrowRight from the 28th selects the 29th, ArrowDown a week on.
    let mut h = harness(cx, with_value());
    h.open();
    let picker = h.picker();
    let step = |h: &mut Harness, key: &str| {
        h.cx.update(|_, cx| {
            picker.update(cx, |picker, _| {
                let from = picker.model.draft.expect("draft");
                picker.model.key_move(from, key)
            })
        })
    };
    assert_eq!(step(&mut h, "right"), Some(at(2024, 2, 29, 8, 9, 10)));
    assert_eq!(step(&mut h, "down"), Some(at(2024, 3, 7, 8, 9, 10)));
    assert_eq!(h.text(), format_local_date_time(at(2024, 3, 7, 8, 9, 10)));
}

#[gpui_kit::test]
fn set_value_while_open_is_ignored_until_close(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.open();
    let field = h.field.clone();
    h.cx.update(|_, cx| field.update(cx, |field, cx| field.set_value(Some(at(2031, 1, 1, 0, 0, 0)), cx)));
    assert_eq!(h.text(), "2024-02-28 08:09:10", "the draft wins");
    h.cx.update(|window, cx| field.update(cx, |field, cx| field.close(window, cx)));
    h.open();
    assert_eq!(h.text(), "2031-01-01 00:00:00");
}

#[gpui_kit::test]
fn disabling_an_open_field_cancels_it(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.open();
    let field = h.field.clone();
    h.cx.update(|_, cx| {
        field.update(cx, |field, cx| field.set_options(DateTimeFieldOptions { disabled: true, ..with_value() }, cx))
    });
    assert!(!h.is_open());
    assert!(h.events().contains(&DateTimeFieldEvent::Cancelled));
}

#[gpui_kit::test]
fn escape_beats_an_action_bound_dialog_escape(cx: &mut TestAppContext) {
    // A dialog that binds Escape as an action (`ConnectionDialog`) runs before any raw key listener; the
    // field's own key context is deeper, so its `escape` action wins and the dialog stays (`DTP:163-167`).
    let mut h = harness_with(cx, with_value(), Setup { action_host: true, ..Setup::default() });
    h.open();
    h.cx.simulate_keystrokes("escape");
    h.cx.run_until_parked();
    assert!(!h.is_open(), "the picker closed");
    assert_eq!(h.escapes.get(), 0, "the dialog's Escape action never ran");
    assert!(h.dialog_open.get());
    assert!(h.events().contains(&DateTimeFieldEvent::Cancelled));
    // With the picker closed, Escape reaches the dialog's action again.
    h.cx.simulate_keystrokes("escape");
    assert_eq!(h.escapes.get(), 1);
    assert!(!h.dialog_open.get());
}

#[gpui_kit::test]
fn open_focus_respects_min(cx: &mut TestAppContext) {
    // `beginDraft` (`DTP:221-233`) focuses within the bounds: a value below `min` (in the visible month) focuses `min`.
    let min = at(2024, 2, 29, 0, 0, 0);
    let mut h = harness(cx, DateTimeFieldOptions { min: Some(min), ..with_value() });
    h.open();
    let picker = h.picker();
    let focus = h.cx.update(|_, cx| picker.read(cx).model.focus);
    assert_eq!(focus, Some(min));
}

#[gpui_kit::test]
fn press_on_trigger_then_release_outside_does_not_eat_next_click(cx: &mut TestAppContext) {
    let mut h = harness(cx, with_value());
    h.click("date-time-field");
    assert!(h.is_open());
    let trigger = h.cx.debug_bounds("date-time-field").expect("trigger").center();
    let outside = h.cx.debug_bounds("outside").expect("outside").center();
    // The press closes the popover (the swallow flag is set), the release lands elsewhere: no click.
    h.cx.simulate_mouse_down(trigger, MouseButton::Left, Modifiers::none());
    h.cx.run_until_parked();
    assert!(!h.is_open());
    h.cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
    h.cx.run_until_parked();
    h.click("date-time-field");
    assert!(h.is_open(), "the next genuine click opens it");
}

#[gpui_kit::test]
fn card_flips_above_when_below_is_short(cx: &mut TestAppContext) {
    // `:collision-padding="8"`: reka flips to the top when the card does not fit below (`DTP:361`).
    let mut h = harness_with(cx, with_value(), Setup { top: 520., window: (800., 700.), ..Setup::default() });
    h.click("date-time-field");
    h.settle();
    let scale = h.cx.update(|_, cx| rem_scale(cx));
    let trigger = h.cx.debug_bounds("date-time-field").expect("trigger");
    let card = h.cx.debug_bounds("date-time-field-popover-card").expect("card");
    assert!(f32::from(card.bottom()) <= f32::from(trigger.origin.y), "above the trigger: {card:?} vs {trigger:?}");
    assert!(f32::from(card.origin.y) >= 8. * scale - 0.5, "{card:?}");
    let apply = h.cx.debug_bounds("date-time-picker-apply").expect("apply");
    assert!(f32::from(apply.bottom()) <= 700. - 8. * scale + 0.5, "Apply is inside the window: {apply:?}");
    assert!(f32::from(apply.origin.y) >= 0., "{apply:?}");
}

#[gpui_kit::test]
fn card_stays_inside_a_short_window(cx: &mut TestAppContext) {
    // 480 px: room for 288 above the trigger and 136 below; the card is taller than both, so it takes
    // the larger side and is capped there (`max-h-[var(--reka-popover-content-available-height)]`).
    let mut h = harness_with(cx, with_value(), Setup { top: 300., window: (800., 480.), ..Setup::default() });
    h.click("date-time-field");
    h.settle();
    let scale = h.cx.update(|_, cx| rem_scale(cx));
    let trigger = h.cx.debug_bounds("date-time-field").expect("trigger");
    let card = h.cx.debug_bounds("date-time-field-popover-card").expect("card");
    assert!(f32::from(card.bottom()) <= f32::from(trigger.origin.y), "flipped above: {card:?}");
    assert!(f32::from(card.origin.y) >= 8. * scale - 0.5, "{card:?}");
    assert!(f32::from(card.size.height) <= (300. - 4. - 8.) * scale + 0.5, "capped: {card:?}");
    // Cancel still works from the keyboard on a capped card.
    h.cx.simulate_keystrokes("escape");
    assert!(!h.is_open());
}

#[gpui_kit::test]
fn card_is_capped_below_when_below_is_larger(cx: &mut TestAppContext) {
    let mut h = harness_with(cx, with_value(), Setup { top: 100., window: (800., 480.), ..Setup::default() });
    h.click("date-time-field");
    h.settle();
    let scale = h.cx.update(|_, cx| rem_scale(cx));
    let trigger = h.cx.debug_bounds("date-time-field").expect("trigger");
    let card = h.cx.debug_bounds("date-time-field-popover-card").expect("card");
    assert!(f32::from(card.origin.y) > f32::from(trigger.bottom()), "stays below: {card:?}");
    assert!(f32::from(card.bottom()) <= 480. - 8. * scale + 0.5, "{card:?}");
}
