//! Table structure tabs of the workspace (P3.4 Task 1): `openTableStructure` (`QS:3152-3189`), the
//! restore (R6: the editor is built at restore and starts on its first activation), the editor's
//! events (`CA:2586-2605`, `APP:3733-3753`) and the post-save wiring of `onStructureEditorSaved`
//! (`NT:369-433`) with `invalidateTableStructure` (`QS:1241-1256`, R7) and the by-name table metadata
//! invalidation (R11).

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription, Task, Window};

use super::editor_group::TabContent;
use super::settings_page::SettingsCategory;
use super::tab_host::now_ms;
use super::Workspace;
use crate::services::Services;
use crate::structure::metadata::{facet_cache, StructureTarget};
use crate::structure::persist::{read_structure_draft, StructureEditorDraft};
use crate::structure_editor::ddl_hook::ddl_tab_available;
use crate::structure_editor::state::EditorContext;
use crate::structure_editor::surface::StructureTestBackend;
use crate::structure_editor::tab::{
    find_structure_tab, saved_context_matches_data_tab, structure_tab_record, structure_tab_title,
    structure_table_name, InitialTabRequest, StructureSavedContext, StructureTabRequest, STRUCTURE_DRAFT_KEY,
};
use crate::structure_editor::{StructureEditor, StructureEditorEvent};
use crate::table_data::meta::TableMetaCache;
use crate::tabs::model::{new_tab_id, RegisterOptions, TabId, TabMode, TabRecord};

/// A `refreshObjectListTreeNode(connectionId, database, schema)` a structure save asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectListRefresh {
    pub connection_id: String,
    pub database: String,
    pub schema: Option<String>,
}

/// The last tree refreshes kept for inspection.
const TREE_REFRESH_LOG: usize = 16;

/// The workspace's structure-tab state.
#[derive(Default)]
pub(super) struct StructureTabs {
    /// The latest tree refreshes after a save, newest last (tests read them).
    pub tree_refreshes: Vec<ObjectListRefresh>,
    /// The structure editor that was in front at the last tab change (`onActivated` fires when
    /// another one comes to the front, P3.4 fix B7).
    pub front: Option<gpui_kit::EntityId>,
}

impl Workspace {
    /// `openTableStructure` (`QS:3159-3189`): an open tab of the same table comes to the front with its
    /// initial request bumped (`applyTableStructureInitialTab`); otherwise a new tab opens, active, and
    /// its editor starts. `None` when the connection is not saved.
    pub fn open_table_structure(
        &mut self,
        request: StructureTabRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TabId> {
        if let Some(id) = find_structure_tab(self.tab_store.read(cx).tabs(), &request) {
            if let Some(editor) = self.structure_editor(&id) {
                let current = editor.read(cx).initial().clone();
                let mut next = current.clone();
                next.bump(request.initial_tab, request.initial_target.clone());
                if next != current {
                    editor.update(cx, |editor, cx| editor.apply_initial_request(next, window, cx));
                }
            }
            self.focus_tab(&id, cx);
            self.start_active_structure_editor(window, cx);
            return Some(id);
        }
        let config = self.saved_config(&request.connection_id)?;
        let target = StructureTarget::from_config(
            &config,
            &request.database,
            request.catalog.as_deref(),
            request.schema.as_deref(),
            &request.table_name,
        );
        let ctx = EditorContext::new(target, config, ddl_tab_available(cx));
        let id = new_tab_id();
        let title =
            structure_tab_title(&request.table_name, &|key, args| crate::i18n::t_args(cx, key, args).to_string());
        let record = structure_tab_record(id.clone(), now_ms(), &request, title);
        let initial = InitialTabRequest::for_new_tab(request.initial_tab, request.initial_target.clone());
        let (editor, subscriptions) = self.build_structure_editor(id.clone(), ctx, initial, None, window, cx)?;
        self.register_tab(
            record,
            TabContent::Structure(editor.clone()),
            RegisterOptions { activate: true, insert_after: None },
            subscriptions,
            cx,
        );
        editor.update(cx, |editor, cx| editor.ensure_started(window, cx));
        Some(id)
    }

    /// The editor of structure tab `id`.
    pub fn structure_editor(&self, id: &str) -> Option<Entity<StructureEditor>> {
        self.contents.get(id).and_then(|content| content.structure().cloned())
    }

    /// The structure editor in front, if one is.
    pub fn active_structure_editor(&self, cx: &App) -> Option<Entity<StructureEditor>> {
        self.active_content(cx).and_then(|content| content.structure().cloned())
    }

    /// The tree refreshes the latest structure saves asked for.
    pub fn structure_tree_refreshes(&self) -> &[ObjectListRefresh] {
        &self.structure.tree_refreshes
    }

    /// A structure editor for tab `id`, over the core backend (or the [`StructureTestBackend`] when a
    /// test installed one), with its event subscription. `None` without `Services`.
    fn build_structure_editor(
        &mut self,
        id: TabId,
        ctx: EditorContext,
        initial: InitialTabRequest,
        draft: Option<StructureEditorDraft>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Entity<StructureEditor>, Vec<Subscription>)> {
        let editor = match cx.try_global::<StructureTestBackend>().cloned() {
            Some(test) => cx.new(|cx| {
                StructureEditor::new_for_test(id.clone(), ctx, initial, draft, test.backend, test.ports, window, cx)
            }),
            None => {
                let services = cx.try_global::<Services>()?.clone();
                let executor = self.executor_for(cx);
                let facets = facet_cache(cx);
                let table_meta = cx.default_global::<TableMetaCache>().clone();
                cx.new(|cx| {
                    StructureEditor::new(
                        id.clone(),
                        ctx,
                        initial,
                        draft,
                        services,
                        executor,
                        facets,
                        table_meta,
                        window,
                        cx,
                    )
                })
            }
        };
        let events = cx.subscribe_in(&editor, window, move |this, _, event: &StructureEditorEvent, window, cx| {
            this.on_structure_event(&id, event, window, cx)
        });
        Some((editor, vec![events]))
    }

    /// What the editor emits (`CA:2600-2603`): `update:draft` writes `tab.structureDraft` (`null` clears
    /// it), `saved` runs the post-save wiring, `close` closes the tab after a create-mode save cleared
    /// the draft (`APP:3753`), `openSettings` opens the Data settings.
    fn on_structure_event(
        &mut self,
        id: &str,
        event: &StructureEditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            StructureEditorEvent::DraftChanged(draft) => {
                let draft = draft.clone();
                self.tab_store.update(cx, |store, cx| {
                    let Some(tab) = store.tab_mut(id) else { return };
                    if draft.is_null() {
                        tab.extra.remove(STRUCTURE_DRAFT_KEY);
                    } else {
                        tab.extra.insert(STRUCTURE_DRAFT_KEY.into(), draft);
                    }
                    cx.notify();
                });
            }
            StructureEditorEvent::Saved { comment_changed } => {
                self.on_structure_saved(id, *comment_changed, window, cx)
            }
            StructureEditorEvent::Close => self.force_close_tab(id, cx),
            // `openSettings('data', 'tableColumnTemplates')` (`TSE:4373`, `APP:1003`).
            StructureEditorEvent::OpenSettings { section } => {
                self.open_settings_at_section(SettingsCategory::Data, Some(section), cx)
            }
        }
    }

    /// R6: the structure editor in front starts (mounts) on its first activation.
    pub(super) fn start_active_structure_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.active_structure_editor(cx);
        let front = editor.as_ref().map(|editor| editor.entity_id());
        let activated = front != self.structure.front;
        self.structure.front = front;
        if let Some(editor) = editor {
            if !editor.read(cx).is_started() {
                editor.update(cx, |editor, cx| editor.ensure_started(window, cx));
            } else if activated {
                // `onActivated` (`TSE:3921-3925`): the type list is asked again (P3.4 fix B7).
                editor.update(cx, |editor, cx| editor.on_reactivated(window, cx));
            }
        }
    }

    /// `onStructureEditorSaved` (`NT:369-433`) for the structure tab `tab_id`.
    /// - Create mode: the tree row of the new table's parent reloads; nothing else (`NT:370-375`).
    /// - A comment change reloads it too (`NT:376-380`).
    /// - `invalidateCompletionTableCache` + `invalidateTableStructure` (`QS:1241-1256`): every other editor
    ///   of the table reloads (R7) and the query tabs of the connection and database reload their
    ///   completion schema.
    /// - The table's cached metadata goes in every schema (R11), and each open data tab of the table
    ///   reloads its metadata (forced, no page reload unless it is the active tab, `NT:389-427`).
    pub(super) fn on_structure_saved(
        &mut self,
        tab_id: &str,
        comment_changed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(context) = self.tab_store.read(cx).tab(tab_id).map(StructureSavedContext::of_tab) else { return };
        if context.table_name.is_empty() || comment_changed {
            self.refresh_structure_tree(&context, cx);
        }
        if context.table_name.is_empty() {
            return;
        }
        self.bump_structure_refresh(&context.refresh_key(), Some(tab_id), window, cx);
        for surface in self.query_surfaces(cx) {
            let same = {
                let target = surface.read(cx).target();
                target.connection_id == context.connection_id && target.database == context.database
            };
            if same {
                surface.update(cx, |surface, cx| surface.reload_schema(cx));
            }
        }
        if let Some(cache) = cx.try_global::<TableMetaCache>() {
            cache.invalidate_table_name(&context.connection_id, &context.database, &context.table_name);
        }
        let active = self.active_tab_id(cx);
        let matching: Vec<TabId> = self
            .tab_store
            .read(cx)
            .tabs()
            .iter()
            .filter(|tab| saved_context_matches_data_tab(tab, &context))
            .map(|tab| tab.id.clone())
            .collect();
        for id in matching {
            let Some(surface) = self.contents.get(&id).and_then(|content| content.data().cloned()) else { continue };
            let reload = surface.update(cx, |surface, cx| surface.reload_metadata_forced(cx));
            if active.as_deref() == Some(id.as_str()) {
                // `if (tab.id === queryStore.activeTabId) await reloadData()` (`NT:426`).
                let weak = surface.downgrade();
                cx.spawn(async move |_, cx| {
                    reload.await;
                    let _ = weak.update(cx, |surface, cx| surface.refresh_data(cx));
                })
                .detach();
            } else {
                reload.detach();
            }
        }
    }

    /// `connectionStore.refreshObjectListTreeNode(connectionId, database, schema || undefined)`; a failure
    /// is ignored (`NT:371-373`).
    fn refresh_structure_tree(&mut self, context: &StructureSavedContext, cx: &mut Context<Self>) {
        let schema = context.schema.clone().filter(|schema| !schema.is_empty());
        let refresh = self.sidebar_tree.update(cx, |tree, cx| {
            tree.refresh_object_list(&context.connection_id, &context.database, schema.as_deref(), None, cx)
        });
        refresh.detach();
        let log = &mut self.structure.tree_refreshes;
        log.push(ObjectListRefresh {
            connection_id: context.connection_id.clone(),
            database: context.database.clone(),
            schema,
        });
        if log.len() > TREE_REFRESH_LOG {
            log.remove(0);
        }
    }

    /// R7, `tableStructureRefreshVersion` (`QS:1241-1247`, `TSE:4135`): every other open editor of the
    /// table (`key` is [`crate::structure_editor::tab::structure_refresh_key`]) reloads; `except` (the
    /// one that saved) does not.
    pub(super) fn bump_structure_refresh(
        &mut self,
        key: &str,
        except: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editors: Vec<Entity<StructureEditor>> = self
            .contents
            .iter()
            .filter(|(id, _)| except != Some(id.as_str()))
            .filter_map(|(_, content)| content.structure().cloned())
            .filter(|editor| editor.read(cx).saved_context().refresh_key() == key)
            .collect();
        for editor in editors {
            editor.update(cx, |editor, cx| editor.reload_after_external_save(window, cx));
        }
    }

    /// A restored structure tab (`applyRestoredOpenTabs`): its editor on the saved draft, started on its
    /// first activation (R6). `None` when its connection is gone. An unreadable draft is left in the
    /// record as it is and the editor opens without it.
    pub(super) fn restore_structure_content(
        &mut self,
        record: &TabRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(TabContent, Vec<Subscription>)> {
        let config = self.saved_config(&record.connection_id)?;
        let target = StructureTarget::from_config(
            &config,
            &record.database,
            record.catalog.as_deref(),
            record.schema.as_deref(),
            structure_table_name(record),
        );
        let ctx = EditorContext::new(target, config, ddl_tab_available(cx));
        let draft = read_structure_draft(record.extra.get(STRUCTURE_DRAFT_KEY)).unwrap_or_else(|_| {
            eprintln!("DBX_GPUI structure-draft-unreadable");
            None
        });
        let (editor, subscriptions) =
            self.build_structure_editor(record.id.clone(), ctx, InitialTabRequest::default(), draft, window, cx)?;
        Some((TabContent::Structure(editor), subscriptions))
    }

    /// `discardTabChanges` for a structure tab (`QS:3343-3346`): `structureDraft` goes, and the
    /// editor takes its current draft as the baseline so the next tab switch does not send it back.
    pub(super) fn discard_structure_draft(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let is_structure = self.tab_store.read(cx).tab(id).is_some_and(|tab| tab.mode == TabMode::Structure);
        if !is_structure {
            return false;
        }
        self.tab_store.update(cx, |store, cx| {
            if let Some(tab) = store.tab_mut(id) {
                tab.extra.remove(STRUCTURE_DRAFT_KEY);
                cx.notify();
            }
        });
        if let Some(editor) = self.structure_editor(id) {
            editor.update(cx, |editor, cx| editor.draft_discarded(cx));
        }
        true
    }

    /// Save on a structure tab (`handleSaveTab`, `saveTabForCloseAll`, Mod+S): the tab comes to the front
    /// and its editor applies; true when saved.
    pub(super) fn save_structure_tab(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let Some(editor) = self.structure_editor(id) else { return Task::ready(false) };
        self.focus_tab(id, cx);
        editor.update(cx, |editor, cx| {
            editor.ensure_started(window, cx);
            editor.apply_changes(window, cx)
        })
    }
}
