//! The add-row bar of the collection toolbar (P5.3 Task 4 builds the widget, Tasks 5 and 6 fill it): a few small
//! text inputs and a ghost button with a plus icon (`RVV:2982-2985`, `:3029-3032`, `:3080-3083`, `:3173-3176`).
//! The bar owns the input texts; the kind that installed it decides what a submit writes.
//!
//! Vue: `<Input class="h-6 w-40 text-xs" placeholder="value" @keydown.enter="listPush"/>` then
//! `<Button variant="ghost" size="sm" class="h-6 text-xs"><Plus class="w-3 h-3 mr-1"/>Push</Button>`. Enter in the
//! last input submits, as the template binds it.

use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    div, prelude::*, Context, Entity, EventEmitter, IntoElement, Render, SharedString, Styled, Subscription, Window,
};

use crate::connection_dialog::widgets::{button_frame, icon, ButtonVariant};
use crate::icons::IconName;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;

/// One input of the bar: the placeholder and the width in design px (`w-40` is 160).
#[derive(Clone, Copy, Debug)]
pub struct AddRowInput {
    pub placeholder: &'static str,
    pub width: f32,
}

/// The bar's shape: its inputs left to right and the button's label (`Push`, `Add`, `Set`).
#[derive(Clone, Debug)]
pub struct AddRowSpec {
    pub inputs: Vec<AddRowInput>,
    pub button: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddRowEvent {
    /// Enter in the last input, or the button (not while busy).
    Submit,
}

pub struct AddRowBar {
    spec: AddRowSpec,
    inputs: Vec<Entity<InputState>>,
    busy: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<AddRowEvent> for AddRowBar {}

impl AddRowBar {
    pub fn new(spec: AddRowSpec, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let last = spec.inputs.len().saturating_sub(1);
        let mut inputs = Vec::with_capacity(spec.inputs.len());
        let mut subscriptions = Vec::new();
        for (ix, input) in spec.inputs.iter().enumerate() {
            let placeholder = input.placeholder;
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            subscriptions.push(cx.subscribe_in(&state, window, move |this, _, event: &InputEvent, window, cx| {
                if let (InputEvent::PressEnter { .. }, true) = (event, ix == last) {
                    this.submit(window, cx);
                }
            }));
            inputs.push(state);
        }
        AddRowBar { spec, inputs, busy: false, _subscriptions: subscriptions }
    }

    pub fn spec(&self) -> &AddRowSpec {
        &self.spec
    }

    /// The texts of the inputs, left to right.
    pub fn values(&self, cx: &gpui_kit::App) -> Vec<String> {
        self.inputs.iter().map(|input| input.read(cx).value().to_string()).collect()
    }

    pub fn set_value(&mut self, index: usize, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.inputs.get(index) {
            let text = text.to_owned();
            input.update(cx, |input, cx| input.set_value(text, window, cx));
        }
    }

    /// Empties every input (a successful write clears the bar).
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in &self.inputs {
            input.update(cx, |input, cx| input.set_value(String::new(), window, cx));
        }
    }

    pub fn is_busy(&self) -> bool {
        self.busy
    }

    /// While a write is in flight the button is disabled and Enter does nothing.
    pub fn set_busy(&mut self, busy: bool, cx: &mut Context<Self>) {
        self.busy = busy;
        cx.notify();
    }

    pub fn submit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.busy {
            cx.emit(AddRowEvent::Submit);
        }
    }
}

/// The tail every add-row submit shares (`hashSet`, `listPush`, `setAdd`, `RVV:2457-2505`): the bar is busy while
/// `write` runs; an error keeps the typed text (the pane toasts it), a success clears the bar, then the pane
/// reloads in the foreground.
pub fn run_add(
    pane: &mut super::frame::CollectionPane,
    bar: &Entity<AddRowBar>,
    write: crate::redis::value::backend::Fut<()>,
    window: &mut Window,
    cx: &mut Context<super::frame::CollectionPane>,
) {
    bar.update(cx, |bar, cx| bar.set_busy(true, cx));
    let bar = bar.clone();
    pane.run_write(write, window, cx, move |_, window, cx, ok| {
        bar.update(cx, |bar, cx| {
            bar.set_busy(false, cx);
            if ok {
                bar.clear(window, cx);
            }
        });
    });
}

impl Render for AddRowBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let inputs: Vec<_> = self
            .spec
            .inputs
            .iter()
            .zip(&self.inputs)
            .enumerate()
            .map(|(ix, (spec, state))| {
                let id: SharedString = format!("redis-add-row-input-{ix}").into();
                let selector = id.clone();
                div()
                    .id(id)
                    .debug_selector(move || selector.to_string())
                    .flex_none()
                    .w(ds(spec.width))
                    .h(ds(24.))
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .rounded(theme.radius_md)
                    .border_1()
                    .border_color(theme.input)
                    .bg(theme.background)
                    .child(Input::new(state).appearance(false).bordered(false).h(ds(22.)).px(ds(8.)).text_size(ds(12.)))
            })
            .collect();
        let busy = self.busy;
        let button = button_frame("redis-add-row-button", ButtonVariant::Ghost, busy, &theme)
            .h(ds(24.))
            .px(ds(10.))
            .gap(ds(4.))
            .text_size(ds(12.))
            .child(icon(IconName::Plus, 12., theme.foreground))
            .child(self.spec.button);
        let button =
            if busy { button } else { button.on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))) };
        h_flex()
            .id("redis-add-row")
            .debug_selector(|| "redis-add-row".into())
            .flex_none()
            .items_center()
            .gap(ds(8.))
            .children(inputs)
            .child(button)
    }
}
