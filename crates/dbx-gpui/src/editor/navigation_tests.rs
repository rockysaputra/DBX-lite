//! Mod+click object navigation on a real editor window (`QE:6637-6830`): the hover state, what a
//! click emits and what it leaves to the multi-cursor gestures.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{Entity, Focusable, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext};

use gpui_kit::component::Rope;

use super::context_menu::{EditorContextRequest, ObjectAction};
use super::navigation::is_navigable_identifier_at;
use super::*;
use crate::sql::completion::{SchemaSnapshot, Table};
use crate::structure_editor::ddl_hook::{ViewDdlHook, ViewDdlRequest};
use crate::workspace::Workspace;

fn no_view_ddl(_: &mut Workspace, _: ViewDdlRequest, _: &mut Window, _: &mut Context<Workspace>) {}

#[cfg(target_os = "macos")]
fn modifier() -> Modifiers {
    Modifiers { platform: true, ..Default::default() }
}
#[cfg(not(target_os = "macos"))]
fn modifier() -> Modifiers {
    Modifiers { control: true, ..Default::default() }
}

const SQL: &str = "select total from orders o join v_sales s on 1 = 1";

struct Rig {
    editor: Entity<SqlEditor>,
    cx: VisualTestContext,
    requests: Rc<RefCell<Vec<EditorContextRequest>>>,
    _session: crate::core_session::CoreSession,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
    _subscription: gpui_kit::Subscription,
}

/// An editor over `SQL` with a metadata source and two completion tables (a table and a view).
fn rig(cx: &mut TestAppContext, with_metadata: bool) -> Rig {
    cx.executor().allow_parking();
    let dirs = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let session =
        crate::core_session::CoreSession::open_sqlite(dirs.0.path(), &dirs.1.path().join("nav.sqlite")).unwrap();
    let (editor, mut cx) = crate::editor::semantic::tests::setup(cx, false, "postgres");
    let table = |name: &str, kind: &str| Table {
        name: name.into(),
        schema: Some("public".into()),
        kind: Some(kind.into()),
        ..Table::default()
    };
    cx.update(|window, cx| {
        editor.update(cx, |editor, cx| {
            editor.set_schema(SchemaCache(SchemaSnapshot {
                tables: vec![table("orders", "table"), table("v_sales", "view")],
                ..SchemaSnapshot::default()
            }));
            if with_metadata {
                editor.set_metadata_source(
                    insert_hints::MetadataSource {
                        state: session.state.clone(),
                        target: crate::query::executor::QueryTarget {
                            connection_id: session.connection_id.clone(),
                            database: "app".into(),
                            schema: Some("public".into()),
                            catalog: None,
                        },
                    },
                    cx,
                );
            }
            editor.set_text(SQL, window, cx);
            editor.select(0..0, cx);
        });
        window.focus(&editor.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    let requests = Rc::new(RefCell::new(Vec::new()));
    let log = requests.clone();
    let subscription = cx.update(|_, cx| {
        cx.subscribe(&editor, move |_, request: &EditorContextRequest, _| log.borrow_mut().push(request.clone()))
    });
    Rig { editor, cx, requests, _session: session, _dirs: dirs, _subscription: subscription }
}

impl Rig {
    /// The P3.5 View DDL hook is installed (the View DDL row is enabled).
    fn with_view_ddl(mut self) -> Self {
        self.cx.update(|_, cx| cx.set_global(ViewDdlHook(Some(no_view_ddl))));
        self
    }

    fn at(&mut self, needle: &str) -> Point<Pixels> {
        let offset = SQL.find(needle).unwrap() + 1;
        let editor = self.editor.clone();
        self.cx.update(|_, cx| {
            let input = editor.read(cx).input.read(cx);
            let bounds = input.range_to_bounds(&(offset..offset)).expect("laid out");
            gpui_kit::point(bounds.origin.x + gpui_kit::px(1.), bounds.origin.y + bounds.size.height / 2.)
        })
    }

    fn hover(&mut self) -> bool {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| editor.read(cx).navigation_hover())
    }

    fn click(&mut self, needle: &str, modifiers: Modifiers) {
        let at = self.at(needle);
        self.cx.simulate_mouse_down(at, MouseButton::Left, modifiers);
        self.cx.simulate_mouse_up(at, MouseButton::Left, modifiers);
        self.cx.run_until_parked();
    }

    fn pairs(&mut self) -> Vec<(usize, usize)> {
        let editor = self.editor.clone();
        self.cx.update(|_, cx| editor.read(cx).command_selection(cx).pairs())
    }

    fn requests(&self) -> Vec<EditorContextRequest> {
        self.requests.borrow().clone()
    }
}

fn object(request: &EditorContextRequest) -> (ObjectAction, String, Option<String>) {
    match request {
        EditorContextRequest::Object { action, target } => (*action, target.name.clone(), target.kind.clone()),
        other => panic!("not an object request: {other:?}"),
    }
}

#[gpui_kit::test]
fn the_hover_shows_with_the_modifier_on_an_identifier_and_clears_on_release(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    // No modifier: no hover.
    let at = r.at("orders");
    r.cx.simulate_mouse_move(at, None::<MouseButton>, Modifiers::none());
    assert!(!r.hover());
    // The modifier over an identifier.
    r.cx.simulate_mouse_move(at, None::<MouseButton>, modifier());
    assert!(r.hover(), "Mod over an identifier");
    // Over a bare keyword: none.
    let keyword = r.at("select");
    r.cx.simulate_mouse_move(keyword, None::<MouseButton>, modifier());
    assert!(!r.hover(), "a keyword is no target");
    // Back on the identifier, then the modifier is released.
    r.cx.simulate_mouse_move(at, None::<MouseButton>, modifier());
    assert!(r.hover());
    // The frame that follows registers the modifier listener.
    r.cx.run_until_parked();
    r.cx.simulate_event(gpui_kit::ModifiersChangedEvent {
        modifiers: Modifiers::none(),
        capslock: gpui_kit::Capslock::default(),
    });
    assert!(!r.hover(), "releasing the modifier clears it");
    // Alt with it is the rectangle gesture, not the navigation.
    r.cx.simulate_mouse_move(at, None::<MouseButton>, Modifiers { alt: true, ..modifier() });
    assert!(!r.hover());
}

#[gpui_kit::test]
fn there_is_no_hover_without_a_connection(cx: &mut TestAppContext) {
    let mut r = rig(cx, false);
    let at = r.at("orders");
    r.cx.simulate_mouse_move(at, None::<MouseButton>, modifier());
    assert!(!r.hover());
}

#[gpui_kit::test]
fn mod_click_opens_the_table_data_and_the_view_ddl(cx: &mut TestAppContext) {
    let mut r = rig(cx, true).with_view_ddl();
    r.click("orders", modifier());
    assert_eq!(object(&r.requests()[0]), (ObjectAction::ViewData, "orders".into(), Some("table".into())));
    // The click is the navigation's: the caret did not move and no cursor was added.
    assert_eq!(r.pairs(), vec![(0, 0)]);

    // A view opens its definition, never its query (`APP:2497-2502`).
    r.click("v_sales", modifier());
    assert_eq!(object(&r.requests()[1]), (ObjectAction::ViewDdl, "v_sales".into(), Some("view".into())));
    assert_eq!(r.requests().len(), 2);
}

#[gpui_kit::test]
fn click_table_navigation_target_ddl_opens_the_ddl(cx: &mut TestAppContext) {
    let mut r = rig(cx, true).with_view_ddl();
    r.cx.update(|_, cx| {
        cx.global_mut::<EditorSettingsView>().set_raw("clickTableNavigationTarget", serde_json::json!("ddl"));
    });
    r.click("orders", modifier());
    assert_eq!(object(&r.requests()[0]).0, ObjectAction::ViewDdl);
}

#[gpui_kit::test]
fn a_plain_click_emits_nothing(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    r.click("orders", Modifiers::none());
    assert!(r.requests().is_empty());
}

#[gpui_kit::test]
fn mod_click_on_a_column_is_taken_without_opening_or_adding_a_cursor(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    // Vue prevents the default before it resolves, then finds no table (`QE:6678`).
    r.click("total", modifier());
    assert!(r.requests().is_empty());
    assert_eq!(r.pairs(), vec![(0, 0)]);
}

#[gpui_kit::test]
fn mod_click_falls_through_to_add_cursor_off_an_identifier_or_without_a_connection(cx: &mut TestAppContext) {
    // A keyword: CodeMirror's add-cursor takes the click (`QE:6664`).
    let mut r = rig(cx, true);
    r.click("select", modifier());
    assert!(r.requests().is_empty());
    assert_eq!(r.pairs().len(), 2, "a cursor was added");

    // No connection: the same.
    let mut r = rig(cx, false);
    r.click("orders", modifier());
    assert!(r.requests().is_empty());
    assert_eq!(r.pairs().len(), 2, "a cursor was added");
}

#[gpui_kit::test]
fn alt_mod_click_is_not_the_navigation(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    r.click("orders", Modifiers { alt: true, ..modifier() });
    assert!(r.requests().is_empty());
}

#[gpui_kit::test]
fn the_hand_is_painted_while_the_modifier_is_held_and_not_after_its_release(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    let at = r.at("orders");
    r.cx.simulate_mouse_move(at, None::<MouseButton>, modifier());
    let editor = r.editor.clone();
    assert!(r.cx.update(|window, cx| editor.read(cx).navigation_cursor_shows(window)), "the pointing hand");
    let keyword = r.at("select");
    r.cx.simulate_mouse_move(keyword, None::<MouseButton>, modifier());
    assert!(!r.cx.update(|window, cx| editor.read(cx).navigation_cursor_shows(window)), "a keyword: no hand");
}

/// P2 polish review M6: Vue clears on a `window` keyup (`QE:5936`). The window delivers the release only
/// along the focused path, so an editor that is not focused must not keep painting the hand.
#[gpui_kit::test]
fn an_unfocused_editor_stops_painting_the_hand_when_the_modifier_is_released(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    r.cx.update(|window, cx| window.blur(cx));
    r.cx.run_until_parked();
    let at = r.at("orders");
    r.cx.simulate_mouse_move(at, None::<MouseButton>, modifier());
    let editor = r.editor.clone();
    assert!(r.hover(), "the hover follows the pointer without focus");
    assert!(r.cx.update(|window, cx| editor.read(cx).navigation_cursor_shows(window)));
    r.cx.simulate_event(gpui_kit::ModifiersChangedEvent {
        modifiers: Modifiers::none(),
        capslock: gpui_kit::Capslock::default(),
    });
    assert!(!r.cx.update(|window, cx| editor.read(cx).navigation_cursor_shows(window)), "the release ends the hand");
}

/// P2 polish review M7: an overlay over the text takes the pointer; nothing is navigated under it.
#[gpui_kit::test]
fn an_open_context_menu_stops_the_hover_and_the_click(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    let at = r.at("orders");
    let editor = r.editor.clone();
    r.cx.update(|window, cx| editor.update(cx, |editor, cx| editor.open_context_menu(at, window, cx)));
    r.cx.run_until_parked();
    assert!(r.cx.update(|_, cx| editor.read(cx).context_menu_open(cx)));
    r.cx.simulate_mouse_move(at, None::<MouseButton>, modifier());
    assert!(!r.hover(), "no hand over an open menu");
    r.click("orders", modifier());
    assert!(r.requests().iter().all(|request| !matches!(request, EditorContextRequest::Object { .. })));
}

/// P2 polish review M9: View DDL is disabled in the menu without the hook; the click follows it.
#[gpui_kit::test]
fn without_the_view_ddl_hook_a_view_opens_nothing_and_a_table_opens_its_data(cx: &mut TestAppContext) {
    let mut r = rig(cx, true);
    r.click("v_sales", modifier());
    assert!(r.requests().is_empty(), "a view's DDL cannot open");
    assert_eq!(r.pairs(), vec![(0, 0)], "the click was still the navigation's");
    r.cx.update(|_, cx| {
        cx.global_mut::<EditorSettingsView>().set_raw("clickTableNavigationTarget", serde_json::json!("ddl"));
    });
    r.click("orders", modifier());
    assert_eq!(object(&r.requests()[0]).0, ObjectAction::ViewData, "a table falls back to its data");
}

/// P2 polish review M8: the hover reads the pointer's line, with the verdict of the whole document.
#[test]
fn the_line_slice_verdict_matches_the_whole_document() {
    let doc = "select * from orders\n  where total > 1 -- note\nselect \"select\" from v_sales\n";
    let rope = Rope::from(doc);
    for offset in 0..=doc.len() {
        assert_eq!(
            super::navigation::is_navigable_in_rope(&rope, offset),
            is_navigable_identifier_at(doc, offset),
            "{offset}"
        );
    }
}
