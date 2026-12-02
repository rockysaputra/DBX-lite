//! Connection import in the workspace (P2.8 Task 10c): the Import menu, the welcome entry, the
//! native Open panel, the passphrase and select dialogs, the toasts and the layout confirm.
//!
//! Synthetic data only: the files come from `tests/fixtures/connection-transfer-parity.json`
//! (fake hosts, `test-pass-N` passwords), written to a temp dir; the services use a
//! `MemorySecretStore`; the DataGrip Keychain lookup is replaced by a fake. Nothing reads a real
//! file or the macOS Keychain.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::{px, Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::{json, Value};

use super::import_flow::{
    PassphraseDialog, SelectDialog, LAYOUT_CONFIRM_WIDTH, PASSPHRASE_DIALOG_WIDTH, SELECT_DIALOG_WIDTH,
};
use super::tests::setup;
use super::title_bar::Toast;
use super::Workspace;
use crate::connections::transfer::ImportSource;
use crate::query::query_surface::tests::wait_until;
use crate::services::{self, Services};

const FIXTURE: &str = include_str!("../../tests/fixtures/connection-transfer-parity.json");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).expect("fixture is JSON")
}

/// The `content` of the first `importDispatch` case of this kind.
fn dispatch_content(kind: &str) -> String {
    let fixture = fixture();
    let case = fixture["importDispatch"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["kind"] == json!(kind))
        .expect("a dispatch case of this kind");
    case["content"].as_str().unwrap().to_string()
}

fn setup_dialogs(cx: &mut TestAppContext, dir: &tempfile::TempDir) -> (Entity<Workspace>, VisualTestContext) {
    let (workspace, mut cx) = setup(cx, dir, |_| {});
    // Closed Root dialogs leave the tree at once (the test clock does not advance).
    cx.update(|_, cx| cx.set_reduce_motion(true));
    (workspace, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

/// Every toast message shown from now on, in order.
fn record_toasts(cx: &mut VisualTestContext) -> Rc<RefCell<Vec<String>>> {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    cx.update(|_, cx| {
        cx.observe_global::<Toast>(move |cx| {
            if let Some(message) = Toast::message(cx) {
                let message = message.to_string();
                if sink.borrow().last() != Some(&message) {
                    sink.borrow_mut().push(message);
                }
            }
        })
        .detach()
    });
    seen
}

fn passphrase_dialog(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<PassphraseDialog>> {
    cx.update(|_, cx| workspace.read(cx).import_dialogs().0)
}

fn select_dialog(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Entity<SelectDialog>> {
    cx.update(|_, cx| workspace.read(cx).import_dialogs().1)
}

fn in_progress(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| workspace.read(cx).import_in_progress())
}

fn sidebar_names(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|_, cx| workspace.read(cx).sidebar_connections().iter().map(|c| c.name.to_string()).collect())
}

fn start_import(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, source: ImportSource) {
    cx.update(|window, cx| workspace.update(cx, |workspace, cx| workspace.import_connections(source, window, cx)));
    cx.run_until_parked();
}

/// Answers the open native panel with `paths` (`None` = cancelled).
fn answer_panel(cx: &mut VisualTestContext, paths: Option<Vec<PathBuf>>) {
    cx.simulate_path_prompt_response(move |_| paths);
    cx.run_until_parked();
}

fn write(dir: &tempfile::TempDir, name: &str, content: &str) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, content).unwrap();
    path
}

fn stored_secret(cx: &mut VisualTestContext, account: &str) -> Option<String> {
    cx.update(|_, cx| cx.global::<Services>().secrets().lock().unwrap().load(account).unwrap())
}

fn saved_ids(cx: &mut VisualTestContext) -> Vec<String> {
    let services = cx.update(|_, cx| cx.global::<Services>().clone());
    services::runtime().unwrap().block_on(services.connections().saved_ids()).unwrap()
}

/// `dbx_import_selects_connections_then_applies_layout`: the welcome screen's "Import Connections"
/// opens the Open panel; the DBX file's connections are listed all selected; the user narrows the
/// selection, imports it, and the import-layout confirm applies the file's groups.
#[gpui_kit::test]
fn dbx_import_selects_connections_then_applies_layout(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup_dialogs(cx, &dir);
    let toasts = record_toasts(&mut cx);
    let file = write(&dir, "dbx-connections.json", &dispatch_content("dbx"));

    // `welcome-import` → `import-config` → `onImportClick("dbx")`: one file, no directories.
    assert!(!cx.did_prompt_for_paths());
    click(&mut cx, "welcome-import");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && !options.multiple);
        None
    });
    cx.run_until_parked();
    // A cancelled panel does nothing.
    assert!(select_dialog(&workspace, &mut cx).is_none() && !in_progress(&workspace, &mut cx));
    assert!(toasts.borrow().is_empty());

    click(&mut cx, "welcome-import");
    answer_panel(&mut cx, Some(vec![file]));
    wait_until(&mut cx, |cx| select_dialog(&workspace, cx).is_some());

    // The select dialog: 520 px wide, every connection ticked, "12 / 12".
    let surface = cx.debug_bounds("import-select-dialog").expect("select dialog");
    assert!((surface.size.width - px(SELECT_DIALOG_WIDTH)).abs() <= px(2.), "520 px: {:?}", surface.size.width);
    let dialog = select_dialog(&workspace, &mut cx).unwrap();
    assert_eq!(dialog.read_with(&cx, |dialog, _| dialog.selected().len()), 12);
    assert!(cx.debug_bounds("import-select-row-c-pg").is_some() && cx.debug_bounds("import-select-count").is_some());

    // Deselect all disables the button; nothing is imported by clicking it.
    click(&mut cx, "import-select-none");
    assert!(dialog.read_with(&cx, |dialog, _| dialog.selected().is_empty() && !dialog.can_confirm()));
    click(&mut cx, "import-select-confirm");
    assert!(toasts.borrow().is_empty() && select_dialog(&workspace, &mut cx).is_some());

    // Select all, then untick one row: 11 connections.
    click(&mut cx, "import-select-all");
    click(&mut cx, "import-select-row-c-lite");
    assert_eq!(dialog.read_with(&cx, |dialog, _| dialog.selected().len()), 11);
    assert!(dialog.read_with(&cx, |dialog, _| !dialog.selected().contains(&"c-lite".to_string())));
    drop(dialog);

    click(&mut cx, "import-select-confirm");
    wait_until(&mut cx, |cx| !toasts.borrow().is_empty() && sidebar_names(&workspace, cx).len() == 11);
    assert_eq!(*toasts.borrow(), ["Imported 11 connection(s)"]);
    assert!(!sidebar_names(&workspace, &mut cx).contains(&"SQLite file".to_string()));
    assert!(cx.debug_bounds("import-select-dialog").is_none(), "the select dialog closes");

    // New ids: none of the file's ids is saved. Every secret is in the vault, none in Storage.
    let saved = saved_ids(&mut cx);
    assert_eq!(saved.len(), 11);
    assert!(saved.iter().all(|id| !id.starts_with("c-")));
    let services = cx.update(|_, cx| cx.global::<Services>().clone());
    let loaded = services::runtime().unwrap().block_on(services.connections().load_all()).unwrap();
    let pg = loaded.iter().find(|c| c.name == "Local PG").unwrap();
    assert_eq!(pg.password, "test-pass-1");
    assert_eq!(stored_secret(&mut cx, &format!("connection:{}:password", pg.id)).as_deref(), Some("test-pass-1"));

    // The file has groups: the import-layout confirm (400 px) offers them.
    wait_until(&mut cx, |cx| cx.update(|_, cx| workspace.read(cx).import_layout_confirm()).is_some());
    let confirm = cx.debug_bounds("import-layout-dialog").expect("layout confirm");
    assert!((confirm.size.width - px(LAYOUT_CONFIRM_WIDTH)).abs() <= px(2.), "400 px: {:?}", confirm.size.width);
    assert!(cx.debug_bounds("import-layout-message").is_some());
    click(&mut cx, "import-layout-apply");
    wait_until(&mut cx, |cx| {
        let services = cx.update(|_, cx| cx.global::<Services>().clone());
        let layout = services::runtime().unwrap().block_on(services.connections().load_layout()).unwrap();
        layout.is_some_and(|layout| layout.to_string().contains("Production"))
    });
    let services = cx.update(|_, cx| cx.global::<Services>().clone());
    let layout = services::runtime().unwrap().block_on(services.connections().load_layout()).unwrap().unwrap();
    let names: Vec<&str> = layout["groups"].as_array().unwrap().iter().map(|g| g["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Production", "Local"]);
    assert!(!in_progress(&workspace, &mut cx));
}

/// The Import / Export dropdown (`AppSidebar.vue:209-227`, `LightDropdown.vue:187-201`).
#[gpui_kit::test]
fn sidebar_import_menu_matches_vue_and_starts_each_source(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup_dialogs(cx, &dir);

    click(&mut cx, "sidebar-import-export");
    let trigger = cx.debug_bounds("sidebar-import-export").unwrap();
    let menu = cx.debug_bounds("sidebar-import-menu").expect("menu open");
    // `content-class="w-48"`, `align="start"`, 4 px under the trigger.
    assert!((menu.size.width - px(192.)).abs() <= px(1.), "w-48: {:?}", menu.size.width);
    assert!((menu.origin.x - trigger.origin.x).abs() <= px(1.));
    assert!((menu.origin.y - trigger.bottom() - px(4.)).abs() <= px(1.));
    // Import DBX / Navicat / DBeaver / DataGrip, then Export.
    let order: Vec<f32> = [
        "sidebar-import-dbx",
        "sidebar-import-navicat",
        "sidebar-import-dbeaver",
        "sidebar-import-datagrip",
        "sidebar-export",
    ]
    .into_iter()
    .map(|id| f32::from(cx.debug_bounds(id).unwrap_or_else(|| panic!("{id}")).origin.y))
    .collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "entries in Vue's order: {order:?}");
    // `py-1 text-sm`: 28 px rows.
    assert_eq!(cx.debug_bounds("sidebar-import-dbx").unwrap().size.height, px(28.));
    // Export is enabled (P2.8 Task 10, `export_tests.rs`): it never opens the Open panel.

    for (id, multiple) in [
        ("sidebar-import-dbx", false),
        ("sidebar-import-navicat", false),
        ("sidebar-import-dbeaver", false),
        ("sidebar-import-datagrip", true),
    ] {
        if cx.debug_bounds("sidebar-import-menu").is_none() {
            click(&mut cx, "sidebar-import-export");
        }
        click(&mut cx, id);
        assert!(cx.did_prompt_for_paths(), "{id} opens the Open panel");
        cx.simulate_path_prompt_response(move |options| {
            assert!(options.files && !options.directories);
            assert_eq!(options.multiple, multiple, "{id}: only DataGrip picks several files");
            None
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("sidebar-import-menu").is_none(), "{id} closes the menu");
    }

    // An outside press closes the menu.
    click(&mut cx, "sidebar-import-export");
    assert!(cx.debug_bounds("sidebar-import-menu").is_some());
    cx.simulate_click(gpui_kit::point(px(900.), px(600.)), Modifiers::none());
    cx.run_until_parked();
    assert!(cx.debug_bounds("sidebar-import-menu").is_none());
    assert!(!in_progress(&workspace, &mut cx));
}

/// `wrong_passphrase_shows_vue_error`: an encrypted file asks for its passphrase; a wrong one shows
/// `configExport.wrongPassphrase` in the dialog; the right one opens the select dialog.
#[gpui_kit::test]
fn wrong_passphrase_shows_vue_error(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup_dialogs(cx, &dir);
    let toasts = record_toasts(&mut cx);
    let file = write(&dir, "encrypted.json", &dispatch_content("dbx-encrypted"));

    start_import(&workspace, &mut cx, ImportSource::Dbx);
    answer_panel(&mut cx, Some(vec![file]));
    wait_until(&mut cx, |cx| passphrase_dialog(&workspace, cx).is_some());
    let surface = cx.debug_bounds("import-passphrase-dialog").expect("passphrase dialog");
    assert!((surface.size.width - px(PASSPHRASE_DIALOG_WIDTH)).abs() <= px(2.), "440 px: {:?}", surface.size.width);
    assert!(cx.debug_bounds("import-passphrase-hint").is_some());
    assert!(in_progress(&workspace, &mut cx));

    let type_passphrase = |cx: &mut VisualTestContext, text: &'static str| {
        let dialog = passphrase_dialog(&workspace, cx).expect("dialog");
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.set_passphrase(text, window, cx)));
        cx.run_until_parked();
    };
    type_passphrase(&mut cx, "test-pass-wrong");
    click(&mut cx, "import-passphrase-confirm");
    wait_until(&mut cx, |cx| {
        passphrase_dialog(&workspace, cx).is_some_and(|d| d.read_with(cx, |d, _| d.display_error().is_some()))
    });
    let error = passphrase_dialog(&workspace, &mut cx).unwrap().read_with(&cx, |d, _| d.display_error());
    assert_eq!(error.as_deref(), Some("Wrong passphrase or corrupted file"));
    assert!(cx.debug_bounds("import-passphrase-error").is_some());
    assert!(toasts.borrow().is_empty(), "the failure shows in the dialog, not as a toast");

    type_passphrase(&mut cx, "test-pass-1");
    click(&mut cx, "import-passphrase-confirm");
    wait_until(&mut cx, |cx| select_dialog(&workspace, cx).is_some());
    assert!(cx.debug_bounds("import-passphrase-dialog").is_none(), "the passphrase dialog closes");
    let dialog = select_dialog(&workspace, &mut cx).unwrap();
    assert_eq!(dialog.read_with(&cx, |dialog, _| dialog.selected().len()), 1);
    drop(dialog);

    click(&mut cx, "import-select-confirm");
    wait_until(&mut cx, |cx| !toasts.borrow().is_empty() && sidebar_names(&workspace, cx).len() == 1);
    assert_eq!(*toasts.borrow(), ["Imported 1 connection(s)"]);
}

/// `passphraseRequired`, and closing the dialog discards the import (`onConfigPassphraseOpenChange`).
#[gpui_kit::test]
fn empty_passphrase_is_required_and_closing_discards_the_import(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup_dialogs(cx, &dir);
    let file = write(&dir, "encrypted.json", &dispatch_content("dbx-encrypted"));

    start_import(&workspace, &mut cx, ImportSource::Dbx);
    answer_panel(&mut cx, Some(vec![file]));
    wait_until(&mut cx, |cx| passphrase_dialog(&workspace, cx).is_some());
    click(&mut cx, "import-passphrase-confirm");
    let error = passphrase_dialog(&workspace, &mut cx).unwrap().read_with(&cx, |d, _| d.display_error());
    assert_eq!(error.as_deref(), Some("Passphrase is required"));
    assert!(select_dialog(&workspace, &mut cx).is_none());

    click(&mut cx, "import-passphrase-x");
    cx.run_until_parked();
    assert!(cx.debug_bounds("import-passphrase-dialog").is_none());
    assert!(!in_progress(&workspace, &mut cx), "the pending import is cleared");
    assert!(saved_ids(&mut cx).is_empty());
}

/// A Navicat file is applied at once (no select dialog) and toasts for 4 s with its own text.
#[gpui_kit::test]
fn navicat_import_applies_without_the_select_dialog(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup_dialogs(cx, &dir);
    let toasts = record_toasts(&mut cx);
    let file = write(&dir, "connections.ncx", &dispatch_content("navicat"));

    start_import(&workspace, &mut cx, ImportSource::Navicat);
    answer_panel(&mut cx, Some(vec![file]));
    wait_until(&mut cx, |cx| !toasts.borrow().is_empty() && sidebar_names(&workspace, cx).len() == 1);
    assert_eq!(
        *toasts.borrow(),
        ["Imported 1 Navicat connection(s). Fill in any connection whose password is still empty before testing."]
    );
    assert!(select_dialog(&workspace, &mut cx).is_none() && cx.debug_bounds("import-layout-dialog").is_none());
    assert!(!in_progress(&workspace, &mut cx));
    // The decrypted Navicat password reached the vault only.
    let services = cx.update(|_, cx| cx.global::<Services>().clone());
    let loaded = services::runtime().unwrap().block_on(services.connections().load_all()).unwrap();
    assert_eq!(loaded[0].password, "test-pass-1");
}

/// A file that is not an import file: the failure toasts and nothing is left pending.
#[gpui_kit::test]
fn a_bad_file_toasts_and_clears_the_import(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup_dialogs(cx, &dir);
    let toasts = record_toasts(&mut cx);
    let file = write(&dir, "broken.ncx", "<Connections><Connection></Connections>");

    start_import(&workspace, &mut cx, ImportSource::Navicat);
    answer_panel(&mut cx, Some(vec![file]));
    wait_until(&mut cx, |_| !toasts.borrow().is_empty());
    assert_eq!(*toasts.borrow(), ["Invalid Navicat connection file"]);
    assert!(!in_progress(&workspace, &mut cx) && saved_ids(&mut cx).is_empty());
}

/// DataGrip: several files, the Keychain passwords (a fake lookup here) and the layout confirm.
#[gpui_kit::test]
fn datagrip_import_fills_keychain_passwords_and_offers_the_layout(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = setup_dialogs(cx, &dir);
    let toasts = record_toasts(&mut cx);
    workspace.update(&mut cx, |workspace, _| {
        workspace.set_import_keychain_reader(|service| {
            assert!(service.starts_with("IntelliJ Platform DB \u{2014} "), "{service}");
            "test-pass-dg".to_string()
        })
    });
    let fixture = fixture();
    let call = fixture["specCalls"]["lib/imports/datagripImport.ts#parseDataGripImport"]
        .as_array()
        .unwrap()
        .iter()
        .find(|call| call["test"].as_str().unwrap().contains("modern DataGrip group attribute"))
        .expect("a DataGrip case with groups");
    let idea = dir.path().join(".idea");
    std::fs::create_dir(&idea).unwrap();
    let shared = idea.join("dataSources.xml");
    std::fs::write(&shared, call["args"][0]["dataSources"].as_str().unwrap()).unwrap();
    let count = call["result"]["connections"].as_array().unwrap().len();

    start_import(&workspace, &mut cx, ImportSource::Datagrip);
    answer_panel(&mut cx, Some(vec![shared]));
    wait_until(&mut cx, |cx| !toasts.borrow().is_empty() && sidebar_names(&workspace, cx).len() == count);
    assert_eq!(
        *toasts.borrow(),
        [format!("Imported {count} DataGrip connection(s), filled {count} password(s) from macOS Keychain.")]
    );
    // The passwords came from the vault-bound save, not from Storage.
    let services = cx.update(|_, cx| cx.global::<Services>().clone());
    let loaded = services::runtime().unwrap().block_on(services.connections().load_all()).unwrap();
    assert!(loaded.iter().all(|c| c.password == "test-pass-dg"));
    // The group attribute became sidebar groups: the confirm offers them; Cancel leaves the layout.
    wait_until(&mut cx, |cx| cx.update(|_, cx| workspace.read(cx).import_layout_confirm()).is_some());
    click(&mut cx, "import-layout-cancel");
    assert!(cx.debug_bounds("import-layout-dialog").is_none());
    let layout = services::runtime().unwrap().block_on(services.connections().load_layout()).unwrap();
    assert!(layout.is_none_or(|layout| layout["groups"].as_array().is_none_or(Vec::is_empty)));
}
