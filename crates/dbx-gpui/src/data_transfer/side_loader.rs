//! The one awaited loader of a side's catalog, database and schema chain (end-fix (g)). The dialog's
//! open prefill, a picked connection, catalog or database (`DTD:297-391`, the connection, catalog and
//! database watchers `DTD:482-605`) and a saved task's load (`loadTaskIntoForm`, `DTD:926-994`) all run
//! it, so the two cannot drift apart. A stage that is stale (another generation, another task) ends it.

use dbx_core::models::connection::ConnectionConfig;
use gpui_kit::{AsyncApp, Context, WeakEntity};

use super::dialog::{DataTransferDialog, Side};
use super::model::{
    encode_transfer_database_option, is_doris_family_catalog_capable, is_transfer_database_selected, TaskLoadToken,
};
use crate::sidebar::tables::is_schema_aware;
use crate::sidebar::template_data::namespace_options_are_schemas;

/// Where a side load starts. Every later stage runs too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LoadStage {
    /// A new connection: the catalogs (when the type has them), then the databases.
    Catalogs,
    /// A new catalog: the databases of it.
    Databases,
    /// A new database: its schema (the database is already applied).
    Schema,
}

/// What a load wants applied.
#[derive(Clone, Debug, Default)]
pub(super) struct SideLoad {
    /// The catalog that wins over the single one (the open prefill's, a saved task's).
    pub catalog: Option<String>,
    /// The database that wins over a single option, whether or not it is listed.
    pub database: Option<String>,
    /// The preferred schema; else the one the open prefill left in `pending_schema`.
    pub schema: Option<String>,
    /// A saved task's load: with no catalog chosen it still applies the saved database and schema.
    pub saved: bool,
}

/// How a side load ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LoadEnd {
    /// A newer load or another task took over (or the dialog is gone): nothing more to do.
    Stale,
    /// Nothing was chosen to go on with (no catalog, no database): the lists are drawn and that is all.
    Stopped,
    /// The schema is resolved.
    Resolved,
}

enum SchemaPlan {
    /// The schema is the database (and the schema list is empty when `clear`).
    Database { clear: bool },
    /// The backend lists the schemas.
    List,
}

impl DataTransferDialog {
    /// Runs the chain on a detached task; the source's objects load once the schema is resolved
    /// (`watch(sourceSchema)`, `DTD:542-548`).
    pub(super) fn spawn_side_load(
        &mut self,
        side: Side,
        generation: u64,
        from: LoadStage,
        load: SideLoad,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let end = Self::load_side_chain(&this, cx, side, generation, from, load, None).await;
            if end == LoadEnd::Resolved {
                let _ = this.update(cx, |dialog, cx| dialog.after_schema(side, cx));
            }
        })
        .detach();
    }

    /// The database option and what follows it at once (the database watcher's synchronous half).
    pub(super) fn apply_database_state(&mut self, side: Side, option: String, cx: &mut Context<Self>) {
        let state = self.form_side_mut(side);
        state.database = option;
        state.schemas.clear();
        state.schema.clear();
        if side == Side::Source {
            self.clear_objects(cx);
        }
        self.sync(cx);
        cx.notify();
    }

    fn schema_plan(&self, side: Side, config: Option<&ConnectionConfig>) -> SchemaPlan {
        let db_type = self.form_side(side).db_type.as_deref();
        match config {
            Some(config) if namespace_options_are_schemas(config) => SchemaPlan::Database { clear: true },
            _ if db_type.is_some_and(is_schema_aware) => {
                if db_type == Some("mongodb") {
                    SchemaPlan::Database { clear: true }
                } else {
                    SchemaPlan::List
                }
            }
            _ => SchemaPlan::Database { clear: false },
        }
    }

    /// The chain: catalogs (`loadCatalogs`), databases (`loadDatabases` / `loadDatabasesForCatalog`,
    /// `DTD:297-349`), the database option, then the schema (`loadSchemas`, `DTD:351-391`). Every stage
    /// checks that `generation` (and `token`, for a saved task) is still current after its await.
    pub(super) async fn load_side_chain(
        this: &WeakEntity<Self>,
        cx: &mut AsyncApp,
        side: Side,
        generation: u64,
        from: LoadStage,
        load: SideLoad,
        token: Option<&TaskLoadToken>,
    ) -> LoadEnd {
        let start = this.update(cx, |dialog, _| {
            let id = dialog.form_side(side).connection_id.clone();
            let config = dialog.config(&id).cloned();
            (id, config, dialog.backend.clone())
        });
        let Ok((id, config, backend)) = start else { return LoadEnd::Stale };
        let live = |dialog: &Self| {
            dialog.is_current(side, generation, &id) && token.is_none_or(|token| dialog.task_is_current(token))
        };
        // Without the connection's config the dialog does nothing; a saved task still applies its names.
        if config.is_none() && !load.saved {
            return LoadEnd::Stopped;
        }
        let db_type = config.as_ref().map(|config| config.db_type.as_str().to_string());
        let by_catalog = config.as_ref().is_some_and(is_doris_family_catalog_capable);

        // The catalog stage: a failure is no catalogs; the single one is chosen, the wanted one wins.
        let mut catalog = String::new();
        if by_catalog && from == LoadStage::Catalogs {
            let catalogs = backend.catalogs(id.clone()).await.unwrap_or_default();
            let wanted = load.catalog.clone().filter(|wanted| !wanted.is_empty());
            let applied = this.update(cx, |dialog, _| {
                if !live(dialog) {
                    return None;
                }
                let state = dialog.form_side_mut(side);
                state.catalog = if catalogs.len() == 1 { catalogs[0].name.clone() } else { String::new() };
                state.catalogs = catalogs;
                if let Some(wanted) = wanted {
                    state.catalog = wanted;
                }
                Some(state.catalog.clone())
            });
            let Ok(Some(chosen)) = applied else { return LoadEnd::Stale };
            catalog = chosen;
        } else if by_catalog {
            let read = this.update(cx, |dialog, _| live(dialog).then(|| dialog.form_side(side).catalog.clone()));
            let Ok(Some(current)) = read else { return LoadEnd::Stale };
            catalog = current;
        }

        if from != LoadStage::Schema {
            // The database stage: connect and list (not before a catalog is chosen).
            let names = match &config {
                Some(config) if !(by_catalog && catalog.is_empty()) => {
                    Some(match backend.ensure_connected(config.clone()).await {
                        Ok(()) if by_catalog => {
                            backend.catalog_namespace_options(config.clone(), catalog.clone()).await
                        }
                        Ok(()) => backend.namespace_options(config.clone()).await,
                        Err(error) => Err(error),
                    })
                }
                _ => None,
            };
            if names.is_none() && !load.saved {
                // No catalog to list under: the catalogs are drawn and that is all.
                let _ = this.update(cx, |dialog, cx| {
                    if live(dialog) {
                        dialog.sync(cx);
                        cx.notify();
                    }
                });
                return LoadEnd::Stopped;
            }
            let wanted = load.database.clone();
            let applied = this.update(cx, |dialog, cx| {
                if !live(dialog) {
                    return None;
                }
                if let Some(names) = &names {
                    let options: Vec<String> = match names {
                        Ok(names) => {
                            names.iter().map(|name| encode_transfer_database_option(db_type.as_deref(), name)).collect()
                        }
                        Err(_) => Vec::new(),
                    };
                    dialog.form_side_mut(side).databases = options;
                }
                // The prefill's or the saved database wins, listed or not; a lone option is taken.
                let options = dialog.form_side(side).databases.clone();
                let chosen = wanted
                    .map(|database| encode_transfer_database_option(db_type.as_deref(), &database))
                    .or_else(|| (matches!(names, Some(Ok(_))) && options.len() == 1).then(|| options[0].clone()));
                Some(match chosen {
                    Some(option) => {
                        let selected = is_transfer_database_selected(&option);
                        dialog.apply_database_state(side, option, cx);
                        selected
                    }
                    None => {
                        dialog.sync(cx);
                        cx.notify();
                        false
                    }
                })
            });
            match applied {
                Ok(Some(true)) => {}
                Ok(Some(false)) => return LoadEnd::Stopped,
                _ => return LoadEnd::Stale,
            }
        }

        // The schema stage (`resolveSchema`): the namespace is the schema, the backend lists them, or the
        // database is the schema.
        let planned = this.update(cx, |dialog, _| {
            if !live(dialog) {
                return None;
            }
            let plan = dialog.schema_plan(side, config.as_ref());
            let database = dialog.form_side(side).database_name();
            let pending = std::mem::take(&mut dialog.form_side_mut(side).pending_schema);
            Some((plan, database, pending))
        });
        let Ok(Some((plan, database, pending))) = planned else { return LoadEnd::Stale };
        let listed = match plan {
            SchemaPlan::Database { clear } => {
                let applied = this.update(cx, |dialog, cx| {
                    if !live(dialog) {
                        return false;
                    }
                    let state = dialog.form_side_mut(side);
                    if clear {
                        state.schemas.clear();
                    }
                    state.schema = database;
                    dialog.sync(cx);
                    cx.notify();
                    true
                });
                return if matches!(applied, Ok(true)) { LoadEnd::Resolved } else { LoadEnd::Stale };
            }
            SchemaPlan::List => backend.schemas(id.clone(), database.clone()).await,
        };
        let preferred = load.schema.clone().filter(|schema| !schema.is_empty()).unwrap_or(pending);
        let applied = this.update(cx, |dialog, cx| {
            if !live(dialog) || dialog.form_side(side).database_name() != database {
                return false;
            }
            let state = dialog.form_side_mut(side);
            match listed {
                Ok(schemas) => {
                    let chosen = if !preferred.is_empty() && schemas.contains(&preferred) {
                        preferred
                    } else if schemas.iter().any(|schema| schema == "public") {
                        "public".to_string()
                    } else {
                        schemas.first().cloned().unwrap_or_default()
                    };
                    state.schemas = schemas;
                    state.schema = chosen;
                }
                Err(_) => {
                    state.schemas.clear();
                    state.schema.clear();
                }
            }
            dialog.sync(cx);
            cx.notify();
            true
        });
        if matches!(applied, Ok(true)) {
            LoadEnd::Resolved
        } else {
            LoadEnd::Stale
        }
    }
}
