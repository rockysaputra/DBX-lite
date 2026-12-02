//! The detail slot of the Redis browser (P5.3 Task 1, R2): a [`DetailPane`] over one [`RedisValueViewer`] per
//! selected key (Vue's `:key` remount, `RKB:3479-3491`), and the factory the browser's `slots.detail` holds. The
//! pane maps the viewer's events to the browser (`key_loaded`, `key_deleted`, `key_renamed`) and to the toast path.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{AnyView, App, AppContext as _, Context, Entity, Subscription, Window};

use super::backend::{Clock, KeyRef, RedisValueBackend};
use super::viewer::{RedisValueViewer, ValueViewerEvent, ValueViewerProps};
use crate::redis::browser::{DetailArgs, DetailFactory, DetailPane, RedisBrowser};
use crate::redis::keylist::KeyRecord;
use crate::workspace::title_bar::Toast;

/// The pane the browser holds for the selected key. Dropping it drops the viewer, its timers and its in-flight
/// reads.
pub struct ValueDetailPane {
    viewer: Entity<RedisValueViewer>,
    _subscription: Subscription,
}

impl ValueDetailPane {
    pub fn viewer(&self) -> &Entity<RedisValueViewer> {
        &self.viewer
    }
}

impl DetailPane for ValueDetailPane {
    fn view(&self) -> AnyView {
        self.viewer.clone().into()
    }

    fn pause(&self, cx: &mut App) {
        self.viewer.update(cx, |viewer, cx| viewer.pause(cx));
    }

    fn resume(&self, cx: &mut App) {
        self.viewer.update(cx, |viewer, cx| viewer.resume(cx));
    }

    fn focus_find(&self, window: &mut Window, cx: &mut App) -> bool {
        self.viewer.update(cx, |viewer, cx| viewer.focus_find(window, cx))
    }

    fn set_metadata(&self, metadata: Option<KeyRecord>, cx: &mut App) {
        self.viewer.update(cx, |viewer, cx| viewer.set_metadata(metadata, cx));
    }
}

/// The production and test wiring of `BrowserSlots::detail`: one viewer per `DetailArgs`.
pub fn detail_factory(backend: Rc<dyn RedisValueBackend>, clock: Rc<dyn Clock>) -> DetailFactory {
    Rc::new(move |args: DetailArgs, window: &mut Window, cx: &mut Context<RedisBrowser>| {
        let props = ValueViewerProps {
            key: KeyRef { connection_id: args.connection_id, db: args.db, key_raw: args.key_raw },
            key_display: args.key_display,
            metadata: args.metadata,
        };
        let (backend, clock) = (backend.clone(), clock.clone());
        let viewer = cx.new(|cx| RedisValueViewer::new(props, backend, clock, window, cx));
        let subscription =
            cx.subscribe(&viewer, |browser: &mut RedisBrowser, _, event: &ValueViewerEvent, cx| match event {
                ValueViewerEvent::Loaded(value) => browser.key_loaded(value, cx),
                ValueViewerEvent::Deleted(raw) => browser.key_deleted(raw, cx),
                ValueViewerEvent::Renamed { old, new, new_display } => {
                    browser.key_renamed(old, new.clone(), new_display.clone(), cx)
                }
                ValueViewerEvent::Toast(text, ms) => Toast::show(text.clone(), Duration::from_millis(*ms), cx),
            });
        Some(Rc::new(ValueDetailPane { viewer, _subscription: subscription }) as Rc<dyn DetailPane>)
    })
}
