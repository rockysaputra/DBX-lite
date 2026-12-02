//! Opening the table import wizard (`useDialogSources.ts:236-251`, `AppDialogs.vue`'s
//! `TableImportDialog`) and what a finished import refreshes.
//!
//! Each open is a fresh dialog on the Root dialog layer: Vue's prefill watcher clears
//! `tableImportSource` after opening and the dialog resets its state on every open (`TID:1047-1059`).
//! The workspace keeps no handle; the dialog's own task runs the import and R3 keeps the dialog open
//! (Esc, the backdrop, X and Cancel) while it runs.

use std::rc::Rc;

use gpui_kit::component::dialog::DialogEntrance;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{prelude::*, Context, Entity, Window};

use super::metrics::ds_px;
use super::Workspace;
use crate::ddl::cache::MetadataMatch;
use crate::services::Services;
use crate::table_import::backend::{AppTableImportBackend, TableImportBackend};
use crate::table_import::dialog::{TableImportDialog, TableImportEvent, TABLE_IMPORT_DIALOG_WIDTH};
use crate::table_import::model::TableImportPrefill;

impl Workspace {
    /// `showTableImportDialog = true` with the prefill props (`DS:236-251`).
    pub fn open_table_import(&mut self, prefill: TableImportPrefill, window: &mut Window, cx: &mut Context<Self>) {
        let Some(services) = cx.try_global::<Services>().cloned() else { return };
        let backend: Rc<dyn TableImportBackend> = Rc::new(AppTableImportBackend::new(self.executor_for(cx), &services));
        self.open_table_import_with(prefill, backend, window, cx);
    }

    /// [`Self::open_table_import`] over any backend (tests pass a fake).
    pub(crate) fn open_table_import_with(
        &mut self,
        prefill: TableImportPrefill,
        backend: Rc<dyn TableImportBackend>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TableImportDialog> {
        let config = self.saved_configs.iter().find(|config| config.id == prefill.connection_id).cloned();
        let connection_id = prefill.connection_id.clone();
        let dialog = cx.new(|cx| TableImportDialog::new(prefill, config, backend, window, cx));
        // `store.getConfig(prefillConnectionId)` at Start (`TID:788`): the gate sees a read-only switch made
        // after the dialog opened.
        let workspace = cx.entity().downgrade();
        dialog.update(cx, |dialog, _| {
            dialog.set_config_lookup(Rc::new(move |cx| {
                let workspace = workspace.upgrade()?;
                workspace.read(cx).saved_configs.iter().find(|config| config.id == connection_id).cloned()
            }))
        });
        cx.subscribe_in(&dialog, window, |this, _, event: &TableImportEvent, window, cx| match event {
            TableImportEvent::Close => window.close_dialog(cx),
            TableImportEvent::Imported { connection_id, database, schema, tables, created } => {
                this.on_table_imported(connection_id, database, schema.as_deref(), tables, *created, cx)
            }
        })
        .detach();
        let content = dialog.clone();
        window.open_dialog(cx, move |modal, window, cx| {
            // R3: Esc, the backdrop and the X are ignored while a run goes (re-read on every frame).
            let closable = content.read(cx).can_close();
            modal
                .w(ds_px(TABLE_IMPORT_DIALOG_WIDTH, window))
                .centered()
                .p_0()
                .close_button(false)
                // `@interact-outside.prevent` (`TID:1099`): only Escape and the buttons close it.
                .overlay_closable(false)
                .keyboard(closable)
                .entrance(DialogEntrance::None)
                .child(content.clone())
        });
        dialog
    }

    /// `store.invalidateMetadataCache(connection, database, schema, table)` per imported table (R7,
    /// `TID:843-847`, `:945`), then `refreshObjectListTreeNode` when a table was created.
    pub(crate) fn on_table_imported(
        &mut self,
        connection_id: &str,
        database: &str,
        schema: Option<&str>,
        tables: &[String],
        created: bool,
        cx: &mut Context<Self>,
    ) {
        for table in tables {
            let m = MetadataMatch {
                connection_id: Some(connection_id.to_string()),
                database: Some(database.to_string()),
                schema: schema.map(str::to_string),
                table_name: Some(table.clone()),
            };
            crate::ddl::invalidate_object_metadata(m, cx).detach();
        }
        if created {
            let refresh = self
                .sidebar_tree
                .update(cx, |tree, cx| tree.refresh_object_list(connection_id, database, schema, None, cx));
            // `console.warn("[DBX][table-import:refresh-created-table-failed]")`: logged, no toast.
            let connection_id = connection_id.to_string();
            cx.spawn(async move |_, _| {
                // Ids only: the backend text can carry object names or server SQL.
                if refresh.await.is_err() {
                    eprintln!("DBX_GPUI table-import refresh-created-table-failed connection={connection_id}");
                }
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use dbx_app::table_import::TableImportSummary;
    use futures::channel::oneshot;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::super::tests::setup;
    use super::*;
    use crate::table_data::meta::{TableMetaCache, TableMetaRequest};
    use crate::table_import::dialog::tests::{Answer, FakeImportBackend};
    use crate::table_import::model::WizardStep;

    const DIALOG: &str = "table-import-dialog";

    fn prefill() -> TableImportPrefill {
        TableImportPrefill { connection_id: "c1".into(), database: "app".into(), schema: None, table: None }
    }

    fn open(
        workspace: &Entity<Workspace>,
        backend: &Rc<FakeImportBackend>,
        cx: &mut VisualTestContext,
    ) -> Entity<TableImportDialog> {
        let backend: Rc<dyn TableImportBackend> = backend.clone();
        let dialog = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.open_table_import_with(prefill(), backend, window, cx))
        });
        cx.run_until_parked();
        dialog
    }

    fn table_request(table: &str) -> TableMetaRequest {
        TableMetaRequest {
            connection_id: "c1".into(),
            database: "app".into(),
            schema: "public".into(),
            table_name: table.into(),
            table_type: Some("TABLE".into()),
            db_type: None,
            driver_profile: None,
            catalog: None,
        }
    }

    fn cached(cx: &mut VisualTestContext, table: &str) -> bool {
        cx.update(|_, cx| cx.global::<TableMetaCache>().cached(&table_request(table), Instant::now()).is_some())
    }

    /// The entry points end here: the sidebar row sends `OpenTableImport` and the table-data toolbox row
    /// sends it through `on_table_data_event`; both call `open_table_import` (`DS:236-251`).
    #[gpui_kit::test]
    fn an_entry_opens_the_wizard_on_the_prefill(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| cx.set_reduce_motion(true));
        assert!(cx.debug_bounds(DIALOG).is_none());
        let backend = Rc::new(FakeImportBackend::default());
        let dialog = open(&workspace, &backend, &mut cx);
        assert!(cx.debug_bounds(DIALOG).is_some(), "the wizard is on screen");
        cx.update(|_, cx| {
            let wizard = dialog.read(cx).wizard();
            assert_eq!(wizard.step, WizardStep::Source);
            assert_eq!((wizard.prefill.connection_id.as_str(), wizard.prefill.database.as_str()), ("c1", "app"));
        });
    }

    /// R7 (`TID:843-847`, `:945`): each imported table's metadata is dropped; a created table also
    /// refreshes the object list, which drops the whole database's entries.
    #[gpui_kit::test]
    fn imported_event_invalidates_tables_and_refreshes_when_created(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let cache = cx.update(|_, cx| {
            if cx.try_global::<TableMetaCache>().is_none() {
                cx.set_global(TableMetaCache::new());
            }
            cx.global::<TableMetaCache>().clone()
        });
        let seed = |cx: &mut VisualTestContext| {
            for table in ["users", "orders"] {
                let _ = futures::executor::block_on(
                    cache.load_with(table_request(table), Instant::now(), || async { Ok((Vec::new(), Vec::new())) }),
                );
            }
            assert!(cached(cx, "users") && cached(cx, "orders"));
        };
        seed(&mut cx);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.on_table_imported("c1", "app", None, &["users".to_string()], false, cx))
        });
        cx.run_until_parked();
        assert!(!cached(&mut cx, "users"), "the imported table is dropped");
        assert!(cached(&mut cx, "orders"), "an append refreshes nothing else");

        seed(&mut cx);
        cx.update(|_, cx| {
            workspace.update(cx, |ws, cx| ws.on_table_imported("c1", "app", None, &["users".to_string()], true, cx))
        });
        cx.run_until_parked();
        assert!(!cached(&mut cx, "users"));
        assert!(!cached(&mut cx, "orders"), "a created table refreshes the object list, which drops the database");
    }

    /// R3: the dialog builder re-reads `can_close` on every frame, so Esc is ignored while the import
    /// runs (the run's task owns the import, and no dialog on screen would hide it).
    #[gpui_kit::test]
    fn esc_does_not_close_the_wizard_while_it_runs(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| cx.set_reduce_motion(true));
        let backend = Rc::new(FakeImportBackend::default());
        let (send, receive) = oneshot::channel();
        backend.script_import(vec![], Answer::Later(receive));
        let dialog = open(&workspace, &backend, &mut cx);
        cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| dialog.select_files(vec!["/tmp/a.csv".to_string()], window, cx))
        });
        cx.run_until_parked();
        for _ in 0..2 {
            cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.go_next(cx)));
            cx.run_until_parked();
        }
        cx.update(|window, cx| dialog.update(cx, |dialog, cx| dialog.start(window, cx)));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| dialog.read(cx).run().running), "the import started");

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds(DIALOG).is_some(), "Esc is ignored while the import runs");

        let _ =
            send.send(Ok(TableImportSummary { import_id: "i".into(), rows_imported: 1, total_rows: 1, elapsed_ms: 1 }));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| dialog.read(cx).can_close()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds(DIALOG).is_none(), "Esc closes it once the run ended");
    }

    /// The truncate warning (`TID:1531`) is drawn for Truncate and not for Append.
    #[gpui_kit::test]
    fn review_draws_the_truncate_warning_for_truncate_only(cx: &mut TestAppContext) {
        const WARNING: &str = "table-import-truncate-warning";
        let dir = tempfile::tempdir().expect("temp dir");
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        cx.update(|_, cx| cx.set_reduce_motion(true));
        let backend = Rc::new(FakeImportBackend::default());
        let backend_dyn: Rc<dyn TableImportBackend> = backend.clone();
        let existing = TableImportPrefill { table: Some("users".into()), ..prefill() };
        let dialog = cx.update(|window, cx| {
            workspace.update(cx, |ws, cx| ws.open_table_import_with(existing, backend_dyn, window, cx))
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            dialog.update(cx, |dialog, cx| dialog.select_files(vec!["/tmp/a.csv".to_string()], window, cx))
        });
        cx.run_until_parked();
        cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.show_review_for_test(true, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds(WARNING).is_some(), "Truncate warns");
        cx.update(|_, cx| dialog.update(cx, |dialog, cx| dialog.show_review_for_test(false, cx)));
        cx.run_until_parked();
        assert!(cx.debug_bounds(WARNING).is_none(), "Append does not");
    }

    /// M4: the unlock gate reads the saved config at Start, not the copy taken when the dialog opened.
    #[gpui_kit::test]
    fn the_gate_reads_the_config_the_workspace_has_now(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("temp dir");
        let (workspace, mut cx) = setup(cx, &dir, |_| {});
        let backend = Rc::new(FakeImportBackend::default());
        let dialog = open(&workspace, &backend, &mut cx);
        let seen = cx.update(|_, cx| dialog.read(cx).current_config(cx));
        assert!(seen.is_none(), "no saved config for c1 in this workspace");
        cx.update(|_, cx| {
            workspace.update(cx, |ws, _| {
                let mut config: dbx_core::models::connection::ConnectionConfig =
                    serde_json::from_value(serde_json::json!({
                        "id": "c1", "name": "local", "db_type": "mysql", "host": "h", "port": 1, "username": "u",
                        "password": "",
                    }))
                    .expect("config");
                config.read_only = true;
                ws.saved_configs.push(config);
            })
        });
        let seen = cx.update(|_, cx| dialog.read(cx).current_config(cx));
        assert!(seen.is_some_and(|config| config.read_only), "the lookup sees the connection as it is now");
    }
}
