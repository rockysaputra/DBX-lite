//! The wizard stepper of `TableImportDialog.vue` (TID:1151-1171, helpers 750-776): a bordered strip
//! of equal columns, each a numbered circle (a check once complete) over its label, joined by
//! hairline connectors at the circle's centre line.
//!
//! P3.9 draws it in the import wizard; the transfer dialog has no stepper.

use std::rc::Rc;

use gpui_kit::{div, prelude::*, svg, AnyElement, App, FontWeight, IntoElement, SharedString, Window};

use crate::icons::IconName;
use crate::theme::{with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// Where a step stands against the current one (`isWizardStepComplete` / `isWizardStepActive`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepState {
    /// Before the current step: a check in the circle.
    Done,
    /// The current step (`aria-current="step"`).
    Active,
    /// After the current step.
    Upcoming,
}

/// The states of `count` steps when the one at `current` is active.
pub fn step_states(current: usize, count: usize) -> Vec<StepState> {
    (0..count)
        .map(|index| match index.cmp(&current) {
            std::cmp::Ordering::Less => StepState::Done,
            std::cmp::Ordering::Equal => StepState::Active,
            std::cmp::Ordering::Greater => StepState::Upcoming,
        })
        .collect()
}

/// `wizardStepConnectorClass(index, leading)` (TID:762-764): the leading half (left of the circle) is
/// lit up to and including the current step, the trailing half only before it.
pub fn connector_lit(state: StepState, leading: bool) -> bool {
    if leading {
        state != StepState::Upcoming
    } else {
        state == StepState::Done
    }
}

/// `h-6 w-6`.
const CIRCLE: f32 = 24.;
/// `top-3.5`: the connectors sit on the circle's centre line, below the button's `py-1`.
const CONNECTOR_TOP: f32 = 14.;

/// The stepper. `steps` are `(label, state, clickable)`; a click on a clickable step calls
/// `on_click(index)`. `id` prefixes the debug selectors (`{id}-step-{index}`).
pub fn wizard_steps(
    id: &'static str,
    steps: &[(SharedString, StepState, bool)],
    theme: &DbxTheme,
    on_click: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let on_click = Rc::new(on_click);
    let count = steps.len();
    let lit = with_opacity(theme.primary, 0.6);
    let items = steps.iter().enumerate().map(|(index, (label, state, clickable))| {
        let (state, clickable) = (*state, *clickable);
        let connector = |lit_now: bool| if lit_now { lit } else { theme.border };
        let leading = (index > 0).then(|| {
            div()
                .absolute()
                .left_0()
                .right(gpui_kit::relative(0.5))
                .top(ds(CONNECTOR_TOP))
                .h(ds(1.))
                .bg(connector(connector_lit(state, true)))
        });
        let trailing = (index + 1 < count).then(|| {
            div()
                .absolute()
                .left(gpui_kit::relative(0.5))
                .right_0()
                .top(ds(CONNECTOR_TOP))
                .h(ds(1.))
                .bg(connector(connector_lit(state, false)))
        });
        let text_color = match state {
            StepState::Active | StepState::Done => theme.foreground,
            StepState::Upcoming => theme.muted_foreground,
        };
        let (circle_bg, circle_border, circle_fg) = match state {
            StepState::Active => (theme.primary, theme.primary, theme.primary_foreground),
            StepState::Done => (theme.background, with_opacity(theme.primary, 0.7), theme.primary),
            StepState::Upcoming => (theme.background, theme.border, theme.muted_foreground),
        };
        let circle = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(ds(CIRCLE))
            .rounded_full()
            .border_1()
            .border_color(circle_border)
            .bg(circle_bg)
            .text_color(circle_fg)
            .text_size(ds(11.))
            .line_height(ds(16.))
            .font_weight(FontWeight::SEMIBOLD)
            .map(|circle| {
                if state == StepState::Done {
                    circle.child(svg().path(IconName::Check.path()).size(ds(14.)).text_color(circle_fg))
                } else {
                    circle.child((index + 1).to_string())
                }
            });
        let selector = format!("{id}-step-{index}");
        let handler = on_click.clone();
        let hover = theme.muted;
        let button = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .gap(ds(4.))
            .min_w_0()
            .rounded(theme.radius_md)
            .px(ds(8.))
            .py(ds(4.))
            .text_size(ds(12.))
            .line_height(ds(16.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(text_color)
            .child(circle)
            .child(div().max_w_full().truncate().child(label.clone()))
            .map(|button| {
                if clickable {
                    let mut button = button.cursor_pointer();
                    if state == StepState::Done {
                        button = button.hover(move |style| style.bg(with_opacity(hover, 0.4)));
                    }
                    button.on_click(move |_, window, cx| handler(index, window, cx))
                } else {
                    button
                }
            });
        div().relative().flex().justify_center().min_w_0().children(leading).children(trailing).child(button)
    });
    div()
        .debug_selector(move || format!("{id}-nav"))
        .w_full()
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(with_opacity(theme.muted, 0.2))
        .px(ds(12.))
        .py(ds(8.))
        .child(div().grid().grid_cols(count as u16).children(items))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use gpui_kit::{Context, Render, TestAppContext, VisualTestContext};

    use super::*;

    #[test]
    fn states_follow_the_current_step() {
        use StepState::*;
        assert_eq!(step_states(0, 5), vec![Active, Upcoming, Upcoming, Upcoming, Upcoming]);
        assert_eq!(step_states(2, 5), vec![Done, Done, Active, Upcoming, Upcoming]);
        assert_eq!(step_states(4, 5), vec![Done, Done, Done, Done, Active]);
    }

    #[test]
    fn connectors_light_up_to_the_current_step() {
        // TID:762: leading `index <= current`, trailing `index < current`.
        assert!(connector_lit(StepState::Done, true) && connector_lit(StepState::Done, false));
        assert!(connector_lit(StepState::Active, true), "the current step's leading half joins the path");
        assert!(!connector_lit(StepState::Active, false), "its trailing half does not");
        assert!(!connector_lit(StepState::Upcoming, true) && !connector_lit(StepState::Upcoming, false));
    }

    struct Host {
        clicks: Rc<RefCell<Vec<usize>>>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut gpui_kit::Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = DbxTheme::get(cx);
            let clicks = self.clicks.clone();
            let steps = [
                ("One".into(), StepState::Done, true),
                ("Two".into(), StepState::Active, true),
                ("Three".into(), StepState::Upcoming, false),
            ];
            div()
                .size_full()
                .child(wizard_steps("steps", &steps, &theme, move |index, _, _| clicks.borrow_mut().push(index)))
        }
    }

    fn host(cx: &mut TestAppContext) -> (VisualTestContext, Rc<RefCell<Vec<usize>>>) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(DbxTheme::light());
        });
        let clicks: Rc<RefCell<Vec<usize>>> = Rc::default();
        let sink = clicks.clone();
        let window = cx.add_window(move |window, cx| {
            gpui_kit::component::Root::new(cx.new(|_| Host { clicks: sink }), window, cx)
        });
        let vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.simulate_resize(gpui_kit::size(gpui_kit::px(800.), gpui_kit::px(400.)));
        vcx.run_until_parked();
        (vcx, clicks)
    }

    #[gpui_kit::test]
    fn only_clickable_steps_call_back(cx: &mut TestAppContext) {
        let (mut vcx, clicks) = host(cx);
        for name in ["steps-step-0", "steps-step-1", "steps-step-2"] {
            let bounds = vcx.debug_bounds(name).unwrap_or_else(|| panic!("{name} is not rendered"));
            vcx.simulate_click(bounds.center(), gpui_kit::Modifiers::none());
            vcx.run_until_parked();
        }
        assert_eq!(*clicks.borrow(), vec![0, 1], "the upcoming step is not clickable");
    }
}
