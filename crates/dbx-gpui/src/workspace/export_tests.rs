//! Connection export in the workspace (P2.8 Task 10c): the Export menu entry, the select dialog,
//! the passphrase dialog (validation, remembered passphrase), the unencrypted confirm, the save
//! panel and the written file.
//!
//! Synthetic data only (the import fixture's `test-pass-N` passwords, a `MemorySecretStore`, temp
//! dirs); nothing reads a real file or the Keychain.

use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::Value;

use super::export_flow::passphrase_error_key;
use super::tests::setup;
use super::Workspace;
use crate::connections::transfer::apply::apply_connections_import;
use crate::connections::transfer::{is_encrypted_config, parse_import};
use crate::query::query_surface::tests::wait_until;
use crate::services::{self, Services};
use crate::settings::editor::EditorSettingsView;

const FIXTURE: &str = include_str!("../../tests/fixtures/connection-transfer-parity.json");

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

/// A workspace with the fixture's DBX connections saved.
fn workspace_with_connections(
    cx: &mut TestAppContext,
    dir: &tempfile::TempDir,
) -> (Entity<Workspace>, VisualTestContext) {
    let (workspace, mut cx) = setup(cx, dir, |_| {});
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let content = fixture["importDispatch"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["kind"] == "dbx" && case["bundle"]["layout"].is_object())
        .map(|case| case["content"].as_str().unwrap().to_string())
        .unwrap();
    let bundle = parse_import(&content, None).unwrap();
    let services = cx.update(|_, cx| cx.global::<Services>().clone());
    let mut settings = cx.update(|_, cx| cx.global::<EditorSettingsView>().clone());
    services::runtime().unwrap().block_on(apply_connections_import(&services, &bundle, None, &mut settings)).unwrap();
    cx.update(|_, cx| workspace.update(cx, |workspace, cx| workspace.reload_connections(cx)));
    // The reload reads storage on the runtime, which `run_until_parked` does not wait for: an
    // Export clicked before it lands would list no connections.
    wait_until(&mut cx, |cx| cx.update(|_, cx| !workspace.read(cx).saved_connections().is_empty()));
    (workspace, cx)
}

fn dialogs(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> (bool, Option<Entity<super::export_flow::ExportPassphraseDialog>>, bool) {
    cx.update(|_, cx| {
        let (select, passphrase, confirm) = workspace.read(cx).export_dialogs();
        (select.is_some(), passphrase, confirm.is_some())
    })
}

#[test]
fn passphrase_rules_match_the_vue_dialog() {
    assert_eq!(passphrase_error_key("", ""), Some("configExport.passphraseRequired"));
    assert_eq!(passphrase_error_key("abcd", "abce"), Some("configExport.passphraseMismatch"));
    assert_eq!(passphrase_error_key("abc", "abc"), Some("configExport.passphraseTooShort"));
    assert_eq!(passphrase_error_key("abcd", "abcd"), None);
}

/// The Export entry opens the select dialog; Next asks for a passphrase (checked, remembered after
/// a successful export); the save panel names `dbx-connections.json`; the file is encrypted.
#[gpui_kit::test]
fn export_flow_selects_then_encrypts_and_writes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = workspace_with_connections(cx, &dir);
    click(&mut cx, "sidebar-import-export");
    click(&mut cx, "sidebar-export");
    assert!(!cx.did_prompt_for_paths(), "Export never opens the Open panel");
    assert!(dialogs(&workspace, &mut cx).0, "the select dialog opens");
    click(&mut cx, "import-select-confirm");
    let (select, passphrase, _) = dialogs(&workspace, &mut cx);
    assert!(!select, "the select dialog closes");
    let passphrase = passphrase.expect("the passphrase dialog opens");
    assert!(!workspace.read_with(&cx, |w, _| w.pending_export_ids().is_empty()));

    cx.update(|window, cx| passphrase.update(cx, |d, cx| d.set_passphrases("abcd", "abce", window, cx)));
    click(&mut cx, "export-passphrase-confirm");
    assert!(passphrase.read_with(&cx, |d, _| d.display_error().is_some()), "a mismatch is reported");
    assert!(!cx.did_prompt_for_new_path());

    cx.update(|window, cx| {
        passphrase.update(cx, |d, cx| d.set_passphrases("test-pass-export", "test-pass-export", window, cx))
    });
    click(&mut cx, "export-passphrase-confirm");
    wait_until(&mut cx, |cx| cx.did_prompt_for_new_path());
    let target = dir.path().join("dbx-connections.json");
    let path = target.clone();
    cx.simulate_new_path_selection(move |_| Some(path.clone()));
    wait_until(&mut cx, |_| target.exists());
    // The test's own handle keeps the dialog alive: let go of it, then a closed Root dialog is dropped
    // by the next frame.
    drop(passphrase);
    wait_until(&mut cx, |cx| {
        cx.update(|window, _| window.refresh());
        dialogs(&workspace, cx).1.is_none()
    });

    let written: Value = serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert!(is_encrypted_config(&written));
    let parsed = parse_import(&written.to_string(), Some("test-pass-export")).unwrap();
    assert!(parsed.connections.iter().any(|c| c.password.starts_with("test-pass-")));
    assert_eq!(workspace.read_with(&cx, |w, _| w.remembered_export_passphrase().to_string()), "test-pass-export");

    // The next export shows the remembered passphrase again.
    click(&mut cx, "sidebar-import-export");
    click(&mut cx, "sidebar-export");
    click(&mut cx, "import-select-confirm");
    let again = dialogs(&workspace, &mut cx).1.expect("the passphrase dialog");
    assert_eq!(again.read_with(&cx, |d, cx| d.passphrase_text(cx)), "test-pass-export");
}

/// "Export without encryption" asks first; Cancel goes back to the passphrase dialog.
#[gpui_kit::test]
fn unencrypted_export_asks_for_confirmation(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (workspace, mut cx) = workspace_with_connections(cx, &dir);
    click(&mut cx, "sidebar-import-export");
    click(&mut cx, "sidebar-export");
    click(&mut cx, "import-select-confirm");
    click(&mut cx, "export-passphrase-unencrypted");
    assert!(dialogs(&workspace, &mut cx).2, "the confirm opens");
    assert!(cx.debug_bounds("export-unencrypted-message").is_some());
    assert!(!cx.did_prompt_for_new_path());
    click(&mut cx, "export-unencrypted-cancel");
    assert!(dialogs(&workspace, &mut cx).1.is_some(), "Cancel returns to the passphrase dialog");
}
