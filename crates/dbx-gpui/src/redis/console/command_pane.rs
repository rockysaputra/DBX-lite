//! The console as the browser's Command panel (`CommandPane`, P5.2 Task 9) and the factory the browser's
//! `slots.command` holds. The factory builds the console on the panel's first open and wires its events to the
//! browser: `KeysMutated` reloads the key list, `Toast` shows a toast.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::future::BoxFuture;
use gpui_kit::{AnyView, App, AppContext as _, Context, Entity, Subscription, Window};

use super::view::{ConsoleEvent, RedisConsole};
use crate::connection_dialog::password_prompt::PasswordPromptQueue;
use crate::connections::connect_flow::{PasswordAnswer, PasswordPrompter};
use crate::redis::browser::{CommandFactory, CommandPane, RedisBrowser};
use crate::redis::console_backend::{CoreConsoleBackend, RedisConsoleBackend};
use crate::services::Services;
use crate::workspace::title_bar::Toast;

/// The panel the browser holds: one console for the life of the tab.
pub struct ConsoleCommandPane {
    console: Entity<RedisConsole>,
    _subscription: Subscription,
}

impl ConsoleCommandPane {
    pub fn console(&self) -> &Entity<RedisConsole> {
        &self.console
    }
}

impl CommandPane for ConsoleCommandPane {
    fn view(&self) -> AnyView {
        self.console.clone().into()
    }

    /// `openCommandPanel` (`RKB:1997-2002`): the input takes focus and the command docs are requested.
    fn on_opened(&self, window: &mut Window, cx: &mut App) {
        self.console.update(cx, |console, cx| {
            console.focus_input(window, cx);
            console.request_docs(cx);
        });
    }

    fn insert_command(&self, command: &str, window: &mut Window, cx: &mut App) -> bool {
        self.console.update(cx, |console, cx| console.insert_command(command, window, cx))
    }

    fn execute_command(&self, command: &str, window: &mut Window, cx: &mut App) -> bool {
        self.console.update(cx, |console, cx| console.execute_command(command, window, cx))
    }

    fn clear_history(&self, cx: &mut App) {
        self.console.update(cx, |console, cx| console.clear_history(cx));
    }
}

/// The factory over a backend made when the panel first opens. `make_backend` runs inside the factory closure, which
/// has a `cx` (the production backend needs the window's prompt queue).
pub fn command_factory_with(make_backend: impl Fn(&App) -> Rc<dyn RedisConsoleBackend> + 'static) -> CommandFactory {
    Rc::new(move |connection_id: &str, db: u32, window: &mut Window, cx: &mut Context<RedisBrowser>| {
        let backend = make_backend(cx);
        let connection_id = connection_id.to_string();
        let console = cx.new(|cx| RedisConsole::new(connection_id, db, backend, window, cx));
        let subscription =
            cx.subscribe(&console, |browser: &mut RedisBrowser, _, event: &ConsoleEvent, cx| match event {
                ConsoleEvent::KeysMutated => {
                    let list = browser.key_pane().read(cx).key_list().clone();
                    list.update(cx, |list, cx| list.load_keys(cx));
                }
                ConsoleEvent::Toast(text, ms) => Toast::show(text.clone(), Duration::from_millis(*ms), cx),
            });
        Some(Rc::new(ConsoleCommandPane { console, _subscription: subscription }) as Rc<dyn CommandPane>)
    })
}

/// The factory over one ready backend (tests and fakes).
pub fn command_factory(backend: Rc<dyn RedisConsoleBackend>) -> CommandFactory {
    command_factory_with(move |_| backend.clone())
}

/// The password prompt of a window without the prompt queue: every request is cancelled (the same fallback as
/// `RedisBrowser::new`).
struct NoPrompt;

impl PasswordPrompter for NoPrompt {
    fn request(&self, _: String, _: String) -> BoxFuture<'static, Option<PasswordAnswer>> {
        Box::pin(async { None })
    }
}

/// The production wiring of `browser_slots(..).command`: a `CoreConsoleBackend` whose prompter is the window's
/// `PasswordPromptQueue`, else `NoPrompt` (resolved when the panel first opens, as `RedisBrowser::new` does).
pub fn core_command_factory(services: Services) -> CommandFactory {
    command_factory_with(move |cx| core_backend(&services, cx))
}

/// The production backend (`CoreConsoleBackend`) with the window's prompt queue, else `NoPrompt`. The query editor's
/// Redis completion uses it too.
pub fn core_backend(services: &Services, cx: &App) -> Rc<dyn RedisConsoleBackend> {
    let prompter: Arc<dyn PasswordPrompter> = match PasswordPromptQueue::global(cx) {
        Some(queue) => Arc::new(queue),
        None => Arc::new(NoPrompt),
    };
    Rc::new(CoreConsoleBackend::new(services, prompter))
}
