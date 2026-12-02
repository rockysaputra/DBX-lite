//! Forwards `dbx-app` events to the WebView as Tauri events, keeping the
//! frontend's event names and payloads.

use dbx_app::events::{AppEvent, EventSink};
use tauri::Emitter;

pub struct TauriEventSink(pub tauri::AppHandle);

impl EventSink for TauriEventSink {
    fn emit(&self, event: AppEvent) {
        let _ = self.0.emit(event.name(), event.payload_json());
    }
}
