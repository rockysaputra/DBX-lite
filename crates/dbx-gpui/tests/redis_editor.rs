//! P5.4 Task 3: Redis completion and syntax marks in the query editor (`SqlEditor` with a `RedisEditorSource`), over a fake
//! `RedisConsoleBackend` (`common/redis_completion_fake.rs`). Answers are immediate or held on a oneshot channel; the only
//! clock is the test executor's.
//!
//! Vue: `QueryEditor.vue:3303-3305`, `:3436-3460` (diagnostics), `:4475-4562` (accept), `:4590-4637` (`provideRedisCompletions`),
//! `RedisKeyBrowser.vue:1570-1571` (rename).

#[path = "common/redis_completion_fake.rs"]
mod fake;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dbx_core::models::connection::DatabaseType;
use dbx_gpui::app_paths::AppPaths;
use dbx_gpui::editor::redis_completion::RedisEditorSource;
use dbx_gpui::editor::{self, SqlEditor};
use dbx_gpui::i18n::{I18n, Locale};
use dbx_gpui::redis::browser::browser_slots;
use dbx_gpui::redis::bus::{redis_bus, RedisBusEvent};
use dbx_gpui::redis::completion_cache::completion_cache;
use dbx_gpui::redis::console_backend::RedisConsoleBackend;
use dbx_gpui::secrets::{MemorySecretStore, SecretStore};
use dbx_gpui::services;
use dbx_gpui::settings::editor::EditorSettingsView;
use dbx_gpui::theme::DbxTheme;
use fake::{getbit_docs, stream_docs, Fake, Reply};
use gpui_kit::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext};
use serde_json::json;

const CONN: &str = "conn";

fn open_with(
    cx: &mut TestAppContext,
    fake: Fake,
    db: Option<DatabaseType>,
    source: bool,
    settings: Option<bool>,
) -> (Entity<SqlEditor>, VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(DbxTheme::light());
        cx.set_global(I18n::new(Locale::En));
        if let Some(enabled) = settings {
            let mut view = EditorSettingsView::defaults();
            view.set_raw("sqlSemanticDiagnosticsMode", json!(if enabled { "enabled" } else { "disabled" }));
            view.set_raw("sqlSemanticDiagnosticsEnabled", json!(enabled));
            cx.set_global(view);
        }
        editor::init(cx);
    });
    let backend: Rc<dyn RedisConsoleBackend> = Rc::new(fake);
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let window = cx.add_window(move |window, cx| {
        let view = cx.new(|cx| {
            let mut editor = SqlEditor::new(window, cx);
            editor.set_database_type(db, cx);
            if source {
                editor.set_redis_source(
                    Some(RedisEditorSource { connection_id: CONN.into(), database: "0".into(), backend }),
                    cx,
                );
            }
            editor
        });
        *out.borrow_mut() = Some(view.clone());
        gpui_kit::component::Root::new(view, window, cx)
    });
    let editor = slot.borrow_mut().take().expect("editor view");
    let mut cx = VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(500.)));
    cx.update(|window, _| window.activate_window());
    (editor, cx)
}

fn open(cx: &mut TestAppContext, fake: Fake) -> (Entity<SqlEditor>, VisualTestContext) {
    open_with(cx, fake, Some(DatabaseType::Redis), true, None)
}

fn focus(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.focus(&editor.focus_handle(cx), cx));
    cx.run_until_parked();
}

/// Puts `text` in the editor with the caret at its end, without a typed edit.
fn load(editor: &Entity<SqlEditor>, text: &str, caret: usize, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.set_text(text, window, cx);
            editor.select(caret..caret, cx);
        });
        window.focus(&editor.focus_handle(cx), cx);
    });
    cx.run_until_parked();
}

fn type_text(cx: &mut VisualTestContext, text: &str) {
    cx.simulate_input(text);
    for _ in 0..6 {
        cx.run_until_parked();
    }
}

fn popup_labels(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> Option<Vec<String>> {
    cx.update(|_, cx| {
        editor
            .read(cx)
            .completion_popup()
            .map(|popup| popup.options.iter().map(|option| popup.items[option.item].label.clone()).collect())
    })
}

fn text(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| editor.read(cx).text(cx))
}

fn marks(editor: &Entity<SqlEditor>, cx: &mut VisualTestContext) -> Vec<(String, std::ops::Range<usize>)> {
    cx.update(|_, cx| {
        editor.read(cx).semantic_diagnostics().iter().map(|d| (d.message.clone(), d.range.clone())).collect()
    })
}

fn advance(cx: &mut VisualTestContext, ms: u64) {
    cx.executor().advance_clock(Duration::from_millis(ms));
    for _ in 0..6 {
        cx.run_until_parked();
    }
}

// ---------------------------------------------------------------------------------------- completion

#[gpui_kit::test]
fn redis_editor_completes_from_cached_docs(cx: &mut TestAppContext) {
    let fake = Fake::default();
    let (editor, mut cx) = open(cx, fake.clone());
    let cx = &mut cx;
    focus(&editor, cx);
    type_text(cx, "VGE");
    assert_eq!(popup_labels(&editor, cx), Some(vec!["VGET".to_string()]));
    assert_eq!(fake.docs_calls(), [(CONN.to_string(), 0)], "one docs load, for the tab's database");
    // The next keystroke refilters from the cache: no second load, and the popup stays.
    type_text(cx, "T");
    assert_eq!(popup_labels(&editor, cx), Some(vec!["VGET".to_string()]));
    assert_eq!(fake.docs_calls().len(), 1, "docs are cached per connection");
    // The row is the server's doc: its example is the insert, its summary the info.
    let (insert, info) = cx.update(|_, cx| {
        let popup = editor.read(cx).completion_popup().cloned().unwrap();
        let item = popup.item_at(0).unwrap().clone();
        (item.insert, item.info.unwrap())
    });
    assert_eq!(insert, "VGET arg1");
    assert!(info.starts_with("Reads a vendor key.\nCommand: VGET"), "{info}");
}

#[gpui_kit::test]
fn explicit_trigger_opens_anywhere(cx: &mut TestAppContext) {
    let fake = Fake::default();
    fake.push_keys(Reply::Now(Ok(vec!["a#b".to_string()])));
    let (editor, mut cx) = open(cx, fake.clone());
    let cx = &mut cx;
    // After `#` the provider's gate says no (R11), so typing there opens nothing; the shortcut asks anyway.
    load(&editor, "VGET a#", 7, cx);
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.open_completion(false, cx)));
    for _ in 0..6 {
        cx.run_until_parked();
    }
    assert!(popup_labels(&editor, cx).is_none() && fake.docs_calls().is_empty());
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.open_completion(true, cx)));
    for _ in 0..6 {
        cx.run_until_parked();
    }
    assert_eq!(popup_labels(&editor, cx), Some(vec!["a#b".to_string()]));
    assert_eq!(fake.docs_calls().len(), 1);
}

#[gpui_kit::test]
fn auto_open_uses_the_redis_gate(cx: &mut TestAppContext) {
    let fake = Fake::default();
    let (editor, mut cx) = open(cx, fake.clone());
    let cx = &mut cx;
    // A caret after `;`: not an auto-open position, so no docs are even asked for.
    load(&editor, "PI;", 3, cx);
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.open_completion(false, cx)));
    for _ in 0..4 {
        cx.run_until_parked();
    }
    assert!(popup_labels(&editor, cx).is_none());
    assert!(fake.docs_calls().is_empty(), "the gate decides before any request");
    // A space after a command is a gate position: GET's key is offered.
    load(&editor, "VGET ", 5, cx);
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.open_completion(false, cx)));
    for _ in 0..6 {
        cx.run_until_parked();
    }
    assert_eq!(popup_labels(&editor, cx), Some(vec!["user:1".to_string()]));
}

#[gpui_kit::test]
fn keys_are_loaded_once_per_db_and_only_at_a_key_argument(cx: &mut TestAppContext) {
    let fake = Fake::default();
    let (editor, mut cx) = open(cx, fake.clone());
    let cx = &mut cx;
    focus(&editor, cx);
    type_text(cx, "VGET ");
    assert_eq!(popup_labels(&editor, cx), Some(vec!["user:1".to_string()]));
    assert_eq!(fake.keys_calls(), [(CONN.to_string(), 0)]);
    // Refilter and a later request come from the cache.
    type_text(cx, "u");
    assert_eq!(fake.keys_calls().len(), 1, "keys are cached per connection:db");
    // A position that is not a key (PING has no key spec; SET's second argument is a value) asks for none.
    load(&editor, "PING ", 5, cx);
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.open_completion(true, cx)));
    for _ in 0..6 {
        cx.run_until_parked();
    }
    load(&editor, "SET k ", 6, cx);
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.open_completion(true, cx)));
    for _ in 0..6 {
        cx.run_until_parked();
    }
    assert_eq!(fake.keys_calls().len(), 1, "keys only at a documented key argument");
}

#[gpui_kit::test]
fn docs_failure_gives_no_popup(cx: &mut TestAppContext) {
    // `expiry.spec.ts:1042`: no metadata, no guessed list; the error is not cached, so the next request asks again.
    let fake = Fake::default();
    fake.push_docs(Reply::Now(Err("unknown subcommand 'DOCS'".into())));
    let (editor, mut cx) = open(cx, fake.clone());
    let cx = &mut cx;
    focus(&editor, cx);
    type_text(cx, "G");
    assert!(popup_labels(&editor, cx).is_none());
    assert_eq!(fake.docs_calls().len(), 1);
    type_text(cx, "E");
    assert_eq!(fake.docs_calls().len(), 2, "an error is not a cache entry");
    let labels = popup_labels(&editor, cx).expect("the retry opened the popup");
    assert!(labels.contains(&"GET".to_string()) && labels.contains(&"GETSET".to_string()), "{labels:?}");
}

#[gpui_kit::test]
fn accept_appends_space_when_item_says_so(cx: &mut TestAppContext) {
    // `QE:4548-4562`: a space follows only an item with `appendSpace` (an argument keyword); a command and a key do not,
    // whatever `insertSpaceAfterCompletion` says (Vue's `shouldInsertSqlCompletionSpace()` is false for Redis).
    let fake = Fake::default();
    fake.push_docs(Reply::Now(Ok(stream_docs())));
    let (editor, mut cx) = open(cx, fake.clone());
    let cx = &mut cx;
    focus(&editor, cx);
    type_text(cx, "XREAD C");
    assert_eq!(popup_labels(&editor, cx), Some(vec!["COUNT".to_string()]));
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(text(&editor, cx), "XREAD COUNT ");
    // A command: the documented example, no trailing space.
    load(&editor, "", 0, cx);
    type_text(cx, "SE");
    assert_eq!(popup_labels(&editor, cx), Some(vec!["SET".to_string()]));
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(text(&editor, cx), "SET arg1 arg2");
    // A key: replaced in place, quoted when it needs it, no space.
    load(&editor, "", 0, cx);
    type_text(cx, "VGET u");
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(text(&editor, cx), "VGET user:1");
}

#[gpui_kit::test]
fn getbit_example_is_inserted(cx: &mut TestAppContext) {
    // `expiry.spec.ts:1135`: GETB gives `GETBIT key offset`.
    let fake = Fake::default();
    fake.push_docs(Reply::Now(Ok(getbit_docs())));
    let (editor, mut cx) = open(cx, fake);
    let cx = &mut cx;
    focus(&editor, cx);
    type_text(cx, "GETB");
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    assert_eq!(text(&editor, cx), "GETBIT key offset");
}

#[gpui_kit::test]
fn late_completion_after_edit_is_dropped(cx: &mut TestAppContext) {
    // The key answer lands after the user moved on: it opens nothing (`completionEpoch`).
    let fake = Fake::default();
    let keys = fake.keys_later();
    let (editor, mut cx) = open(cx, fake.clone());
    let cx = &mut cx;
    focus(&editor, cx);
    type_text(cx, "VGET ");
    assert!(popup_labels(&editor, cx).is_none(), "the keys have not arrived");
    // The user edits to a position that needs no keys; the answer then arrives.
    type_text(cx, "k ");
    // The load of the dead edit is still the shared one (nothing is cancelled), so it receives the answer; its epoch is gone.
    keys.send(Ok(vec!["user:1".to_string()])).unwrap();
    for _ in 0..6 {
        cx.run_until_parked();
    }
    assert!(popup_labels(&editor, cx).is_none(), "a stale answer opens nothing");
}

#[gpui_kit::test]
fn typing_while_the_docs_load_asks_the_server_once(cx: &mut TestAppContext) {
    // A cold `COMMAND DOCS` is about 1 MB: every keystroke while it is on its way joins the one load (nothing is
    // cancelled, so no key starts another fetch), and the last request is the one that opens the popup.
    let fake = Fake::default();
    let docs = fake.docs_later();
    let (editor, mut cx) = open(cx, fake.clone());
    let cx = &mut cx;
    focus(&editor, cx);
    type_text(cx, "G");
    type_text(cx, "E");
    type_text(cx, "T");
    assert_eq!(fake.docs_calls().len(), 1, "three keystrokes, one fetch");
    assert!(popup_labels(&editor, cx).is_none(), "the docs have not arrived");
    docs.send(Ok(fake::module_docs())).unwrap();
    for _ in 0..8 {
        cx.run_until_parked();
    }
    assert_eq!(fake.docs_calls().len(), 1);
    let labels = popup_labels(&editor, cx).expect("the answer opens the popup for `GET`");
    assert!(labels.contains(&"GET".to_string()), "{labels:?}");
}

#[gpui_kit::test]
fn no_source_means_no_popup(cx: &mut TestAppContext) {
    let (editor, mut cx) = open_with(cx, Fake::default(), Some(DatabaseType::Redis), false, None);
    let cx = &mut cx;
    focus(&editor, cx);
    type_text(cx, "GE");
    assert!(popup_labels(&editor, cx).is_none());
}

// ----------------------------------------------------------------------------------------- diagnostics

#[gpui_kit::test]
fn redis_diagnostics_run_with_the_setting_off(cx: &mut TestAppContext) {
    // `QE:3303-3305`: the SQL semantic switch does not gate Redis; a mark per command-syntax error, in document bytes.
    let (editor, mut cx) = open_with(cx, Fake::default(), Some(DatabaseType::Redis), true, Some(false));
    let cx = &mut cx;
    focus(&editor, cx);
    type_text(cx, "NOPE x\nGET k\nDEL a");
    advance(cx, 600);
    assert_eq!(
        marks(&editor, cx),
        [
            ("Unknown command 'NOPE'".to_string(), 0..5),
            ("Dangerous command 'DEL' \u{2014} confirmation recommended".to_string(), 13..17),
        ]
    );
    // They are in the input's diagnostics layer too.
    let layer = cx.update(|_, cx| editor.read(cx).semantic_diagnostics().len());
    assert_eq!(layer, 2);
}

#[gpui_kit::test]
fn diagnostics_retry_at_900ms_while_typing_the_command_name(cx: &mut TestAppContext) {
    let (editor, mut cx) = open_with(cx, Fake::default(), Some(DatabaseType::Redis), true, Some(false));
    let cx = &mut cx;
    load(&editor, "NOPE x", 2, cx);
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.schedule_semantic_diagnostics(0, cx)));
    for _ in 0..4 {
        cx.run_until_parked();
    }
    assert!(marks(&editor, cx).is_empty(), "the caret is inside the command name: wait");
    // The pass came back with a retry in 900 ms (it is pending now). The caret leaves the command name, which does not
    // start a pass of its own: only the retry will run.
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.select(6..6, cx)));
    cx.run_until_parked();
    advance(cx, 899);
    assert!(marks(&editor, cx).is_empty(), "899 ms: not yet");
    advance(cx, 2);
    assert_eq!(marks(&editor, cx).len(), 1, "900 ms: the retry ran with the caret outside the command name");
}

#[gpui_kit::test]
fn diagnostics_blank_text_clears(cx: &mut TestAppContext) {
    let (editor, mut cx) = open_with(cx, Fake::default(), Some(DatabaseType::Redis), true, Some(false));
    let cx = &mut cx;
    focus(&editor, cx);
    type_text(cx, "NOPE x");
    advance(cx, 600);
    assert_eq!(marks(&editor, cx).len(), 1);
    load(&editor, "  \n ", 4, cx);
    cx.update(|_, cx| editor.update(cx, |editor, cx| editor.schedule_semantic_diagnostics(0, cx)));
    for _ in 0..4 {
        cx.run_until_parked();
    }
    assert!(marks(&editor, cx).is_empty());
}

#[gpui_kit::test]
fn diagnostics_other_families_unchanged(cx: &mut TestAppContext) {
    // A SQL editor with the setting off still shows nothing, and a Redis text in it is not parsed as Redis.
    let (editor, mut cx) = open_with(cx, Fake::default(), Some(DatabaseType::Postgres), false, Some(false));
    let cx = &mut cx;
    focus(&editor, cx);
    type_text(cx, "NOPE x");
    advance(cx, 1_700);
    assert!(marks(&editor, cx).is_empty());
}

#[gpui_kit::test]
fn redis_editor_without_a_source_shows_no_marks(cx: &mut TestAppContext) {
    // `QE:3436`: no connection or database, no marks.
    let (editor, mut cx) = open_with(cx, Fake::default(), Some(DatabaseType::Redis), false, Some(false));
    let cx = &mut cx;
    focus(&editor, cx);
    type_text(cx, "NOPE x");
    advance(cx, 1_700);
    assert!(marks(&editor, cx).is_empty());
}

// ---------------------------------------------------------------------------------- cache invalidation

#[gpui_kit::test]
fn key_renamed_invalidates_the_cache(cx: &mut TestAppContext) {
    // `RKB:1570-1571`: a rename drops the key names of the browser's `connection:db`; the docs stay.
    let dir = tempfile::tempdir().expect("temp dir");
    let store: Arc<Mutex<dyn SecretStore>> = Arc::new(Mutex::new(MemorySecretStore::default()));
    let services = services::open_with_secrets(AppPaths::at(dir.path().join("data")), store).expect("services");
    let slots = browser_slots(&services);
    let hook = slots.key_renamed.expect("the key_renamed slot is wired");
    cx.update(|cx| {
        let cache = completion_cache(cx);
        cache.borrow_mut().put_keys(CONN, "3", vec!["a".into()]);
        cache.borrow_mut().put_keys(CONN, "4", vec!["b".into()]);
        cache.borrow_mut().put_keys("other", "3", vec!["c".into()]);
        hook(CONN, 3, cx);
        let cache = cache.borrow();
        assert!(cache.keys(CONN, "3").is_none(), "the renamed key's db is dropped");
        assert!(cache.keys(CONN, "4").is_some() && cache.keys("other", "3").is_some(), "nothing else is");
    });
}

#[gpui_kit::test]
fn flush_invalidates_the_db_keys(cx: &mut TestAppContext) {
    // `DbFlushed`: the flushed database has no keys, so its cached names go (Vue's flush leaves them; gap row).
    cx.update(|cx| {
        let cache = completion_cache(cx);
        cache.borrow_mut().put_keys(CONN, "3", vec!["a".into()]);
        cache.borrow_mut().put_keys(CONN, "4", vec!["b".into()]);
        let bus = redis_bus(cx);
        bus.update(cx, |_, cx| cx.emit(RedisBusEvent::DbFlushed { connection_id: CONN.into(), db: 3 }));
    });
    // The event reaches its subscribers when the update ends.
    cx.run_until_parked();
    cx.update(|cx| {
        let cache = completion_cache(cx);
        let cache = cache.borrow();
        assert!(cache.keys(CONN, "3").is_none());
        assert!(cache.keys(CONN, "4").is_some(), "another db keeps its names");
    });
}
