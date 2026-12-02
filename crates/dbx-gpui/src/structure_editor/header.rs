//! The editor header (Task 2, `TSE:4197-4284`): target row, create-mode name, comment, MySQL engine
//! and PostgreSQL owner, with their loads (`TSE:1952-2066`) and the two loads `loadStructure` ends
//! with (the table collation, `TSE:998`, and the auto-increment counter, `TSE:1952`).

use std::rc::Rc;

use dbx_core::models::connection::DatabaseType;
use futures::FutureExt as _;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{div, prelude::*, AnyElement, Context, Entity, FontWeight, SharedString, Subscription, Task, Window};

use super::state::EditorContext;
use super::surface::{with_window, StructureEditor};
use super::tab_strip::{icon, refresh_disabled, spinner, tool_button, ToolKind};
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::structure::draft::{build_structure_target_label, ColumnDraft};
use crate::structure::metadata::{
    load_mysql_auto_increment, load_mysql_table_default_collation, load_mysql_table_engine, load_table_owner,
    load_table_owner_roles, MetadataFacet, Sequencer,
};
use crate::structure::mysql::{
    can_edit_mysql_auto_increment_counter, refresh_mysql_auto_increment_counter_draft,
    refresh_mysql_table_engine_draft, supports_mysql_table_engine, MysqlAutoIncrementCounterDraft,
    MysqlTableEngineDraft,
};
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::searchable_select::{SearchableSelect, SearchableSelectEvent, TriggerStyle};
use crate::workspace::metrics::ds;

/// `w-[220px] max-w-[220px]` of the engine and owner selects (`TSE:4235`, `:4263`).
const SELECT_WIDTH: f32 = 220.;
/// `max-w-[220px]` of the table name input (`TSE:4210`).
const NAME_MAX_WIDTH: f32 = 220.;
/// `max-w-[320px]` of the comment input (`TSE:4215`).
const COMMENT_MAX_WIDTH: f32 = 320.;

/// `mysqlTableEngineLoading`, `mysqlTableEngineLoadError`, `mysqlTableEngineOptions` (`TSE:1979-2014`).
/// The loading and error flags are mirrored into `EditorState` (the preview and `canApply` read them).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EngineState {
    pub loading: bool,
    pub error: String,
    pub options: Vec<String>,
}

/// `tableOwnerLoading`, `tableOwnerLoadError` and the roles' own state (`TSE:2016-2066`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OwnerState {
    pub loading: bool,
    pub error: String,
    pub roles: Vec<String>,
    pub roles_loading: bool,
    pub roles_error: String,
}

/// `mysqlAutoIncrementLoading`, `mysqlAutoIncrementLoadError` and whether the counter's original value
/// is defined (`originalMysqlAutoIncrementValue !== undefined`, `TSE:1144`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CounterState {
    pub loading: bool,
    pub error: String,
    pub loaded: bool,
}

/// What a select was last given, so a draw only touches it when something changed (a notify during
/// a draw would redraw forever).
#[derive(Clone, Debug, PartialEq)]
struct SelectSync {
    value: String,
    options: Vec<String>,
    loading: bool,
    disabled: bool,
}

/// The header fields' controls and load state.
pub struct HeaderState {
    pub engine: EngineState,
    pub owner: OwnerState,
    pub counter: CounterState,
    pub(super) name_input: Entity<InputState>,
    pub(super) comment_input: Entity<InputState>,
    pub(super) engine_select: Entity<SearchableSelect>,
    pub(super) owner_select: Entity<SearchableSelect>,
    engine_sync: Option<SelectSync>,
    owner_sync: Option<SelectSync>,
    /// `mysqlTableEngineLoadRequestId`, `tableOwnerLoadRequestId`, `tableOwnerRolesLoadRequestId`,
    /// `mysqlAutoIncrementLoadRequestId` and the collation lookup.
    engine_seq: Sequencer,
    owner_seq: Sequencer,
    roles_seq: Sequencer,
    counter_seq: Sequencer,
    collation_seq: Sequencer,
    _subscriptions: Vec<Subscription>,
}

impl HeaderState {
    pub(super) fn new(window: &mut Window, cx: &mut Context<StructureEditor>) -> Self {
        let name_placeholder = t(cx, "contextMenu.duplicateNamePlaceholder");
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder(name_placeholder));
        let comment_placeholder = t(cx, "structureEditor.tableCommentPlaceholder");
        let comment_input = cx.new(|cx| InputState::new(window, cx).placeholder(comment_placeholder));
        let engine_select = new_select(
            "structure-engine-select",
            [
                "structureEditor.mysqlTableEnginePlaceholder",
                "structureEditor.mysqlTableEngineSearchPlaceholder",
                "structureEditor.mysqlTableEngineEmpty",
            ],
            window,
            cx,
        );
        let owner_select = new_select(
            "structure-owner-select",
            [
                "structureEditor.ownerPlaceholder",
                "structureEditor.ownerSearchPlaceholder",
                "structureEditor.ownerRolesEmpty",
            ],
            window,
            cx,
        );
        // `allow-custom`, `:trim-custom="false"` (`TSE:4260-4261`).
        owner_select.update(cx, |select, _| {
            select.set_allow_custom(Rc::new(|value| value.to_string()), Rc::new(|value| value.to_string()));
            select.set_trim_custom(false);
        });
        let subscriptions = vec![
            cx.subscribe_in(
                &name_input,
                window,
                |this: &mut StructureEditor, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        this.set_new_table_name(text, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &comment_input,
                window,
                |this: &mut StructureEditor, input, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        let text = input.read(cx).value().to_string();
                        this.set_table_comment(text, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &engine_select,
                window,
                |this: &mut StructureEditor, _, event: &SearchableSelectEvent, window, cx| {
                    if let SearchableSelectEvent::Selected(value) = event {
                        this.set_table_engine(value.clone(), window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &owner_select,
                window,
                |this: &mut StructureEditor, _, event: &SearchableSelectEvent, window, cx| {
                    if let SearchableSelectEvent::Selected(value) = event {
                        this.set_table_owner(value.clone(), window, cx);
                    }
                },
            ),
        ];
        Self {
            engine: EngineState::default(),
            owner: OwnerState::default(),
            counter: CounterState::default(),
            name_input,
            comment_input,
            engine_select,
            owner_select,
            engine_sync: None,
            owner_sync: None,
            engine_seq: Sequencer::default(),
            owner_seq: Sequencer::default(),
            roles_seq: Sequencer::default(),
            counter_seq: Sequencer::default(),
            collation_seq: Sequencer::default(),
            _subscriptions: subscriptions,
        }
    }
}

/// A select with the header's `SearchableSelect` props: the outline trigger, the texts of its three
/// keys (placeholder, search placeholder, empty text) and `common.loading`.
fn new_select(
    id: &'static str,
    keys: [&'static str; 3],
    window: &mut Window,
    cx: &mut Context<StructureEditor>,
) -> Entity<SearchableSelect> {
    let [placeholder, search, empty] = keys.map(|key| t(cx, key));
    let loading = t(cx, "common.loading");
    let select = cx.new(|cx| SearchableSelect::new(id, placeholder, search, empty, loading, window, cx));
    select.update(cx, |select, _| select.set_outline(true));
    select
}

// ---------------------------------------------------------------------------------------------
// Pure rules
// ---------------------------------------------------------------------------------------------

/// `supportsTableOwner` (`TSE:1142`): an existing PostgreSQL table.
pub fn supports_table_owner(ctx: &EditorContext, create_mode: bool) -> bool {
    !create_mode && ctx.db() == Some(DatabaseType::Postgres)
}

/// `supportsMysqlEngine` (`TSE:1145`): native MySQL connections.
pub fn supports_engine(ctx: &EditorContext) -> bool {
    supports_mysql_table_engine(&ctx.config)
}

/// `isTableCommentDisabled` (`TSE:879`).
pub fn comment_disabled(ctx: &EditorContext) -> bool {
    !ctx.caps.caps.comment
}

/// `tableOwnerOptions` (`TSE:1164-1168`): the roles, led by the owner when it is not one of them.
pub fn owner_options(owner: &str, roles: &[String]) -> Vec<String> {
    if owner.is_empty() || roles.iter().any(|role| role == owner) {
        return roles.to_vec();
    }
    std::iter::once(owner.to_string()).chain(roles.iter().cloned()).collect()
}

/// `mysqlTableEngineOptions` (`TSE:2003-2005`): the server's engines, led by the draft's engine when
/// the list lacks it (case-insensitively).
pub fn engine_options(engines: &[String], value: &str) -> Vec<String> {
    let mut options = engines.to_vec();
    if !value.is_empty() && !options.iter().any(|option| option.to_lowercase() == value.to_lowercase()) {
        options.insert(0, value.to_string());
    }
    options
}

/// `targetLabel` (`TSE:1169`): connection, database, schema and (outside create mode) the table.
pub fn target_label(ctx: &EditorContext) -> String {
    let target = &ctx.target;
    build_structure_target_label(
        Some(&ctx.config.name),
        Some(&target.database),
        target.schema.as_deref(),
        (!ctx.create_mode()).then_some(target.table_name.as_str()),
    )
}

/// The badge text (`connection?.driver_label || databaseType`, `TSE:4201`).
pub fn driver_badge(ctx: &EditorContext) -> String {
    ctx.config
        .driver_label
        .clone()
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| ctx.db().map(|db| db.as_str().to_string()).unwrap_or_default())
}

/// `hasPersistedMysqlAutoIncrementColumn` (`TSE:1146`).
pub fn has_persisted_auto_increment_column(columns: &[ColumnDraft]) -> bool {
    columns.iter().any(|column| {
        !column.marked_for_drop
            && column
                .original
                .as_ref()
                .and_then(|original| original.extra.as_deref())
                .unwrap_or("")
                .to_lowercase()
                .contains("auto_increment")
    })
}

// ---------------------------------------------------------------------------------------------
// Edits and loads
// ---------------------------------------------------------------------------------------------

impl StructureEditor {
    /// `v-model="newTableName"` (`TSE:4210`).
    pub(super) fn set_new_table_name(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.draft.new_table_name != text {
            // `watch([tableName, newTableName])` (`TSE:4129-4133`): the indexes' auto names follow.
            let table = crate::query::rules::js_trim(&text).to_string();
            let gaussdb_m = super::index_rules::is_gaussdb_m(self.ctx.target.driver_profile.as_deref());
            self.update_draft(
                |draft| {
                    draft.new_table_name = text;
                    super::index_rules::refresh_auto_index_names(&mut draft.indexes, &table, gaussdb_m);
                },
                window,
                cx,
            );
        }
    }

    /// `v-model="tableComment"` (`TSE:4215`).
    pub(super) fn set_table_comment(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.draft.table_comment != text {
            self.update_draft(|draft| draft.table_comment = text, window, cx);
        }
    }

    /// `v-model="mysqlTableEngine"` (`TSE:4227`).
    pub(super) fn set_table_engine(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.draft.mysql_table_engine != value {
            self.update_draft(|draft| draft.mysql_table_engine = value, window, cx);
        }
    }

    /// `v-model="tableOwner"` (`TSE:4253`).
    pub(super) fn set_table_owner(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.draft.table_owner != value {
            self.update_draft(|draft| draft.table_owner = value, window, cx);
        }
    }

    /// Whether the header shows the owner row.
    pub fn supports_table_owner(&self) -> bool {
        supports_table_owner(&self.ctx, self.ctx.create_mode())
    }

    /// Whether the header shows the storage engine row.
    pub fn supports_engine(&self) -> bool {
        supports_engine(&self.ctx)
    }

    pub fn comment_disabled(&self) -> bool {
        comment_disabled(&self.ctx)
    }

    pub fn engine_state(&self) -> &EngineState {
        &self.header.engine
    }

    pub fn owner_state(&self) -> &OwnerState {
        &self.header.owner
    }

    pub fn counter_state(&self) -> &CounterState {
        &self.header.counter
    }

    /// The table name input of create mode (`TSE:4210`).
    pub fn name_input(&self) -> &Entity<InputState> {
        &self.header.name_input
    }

    /// The comment input (`TSE:4215`).
    pub fn comment_input(&self) -> &Entity<InputState> {
        &self.header.comment_input
    }

    /// The storage engine select (`TSE:4226`).
    pub fn engine_select(&self) -> &Entity<SearchableSelect> {
        &self.header.engine_select
    }

    /// The owner select (`TSE:4252`).
    pub fn owner_select(&self) -> &Entity<SearchableSelect> {
        &self.header.owner_select
    }

    /// Whether the header's Refresh button is disabled (`TSE:4202`).
    pub fn refresh_disabled(&self) -> bool {
        refresh_disabled(&self.state, self.ddl_tab.as_ref().is_some_and(|tab| tab.is_loading()))
    }

    fn engine_ready(&self) -> bool {
        let target = &self.ctx.target;
        !target.connection_id.is_empty() && !target.database.is_empty()
    }

    /// Mirrors the engine's loading and error flags into the state the preview and `canApply` read.
    fn mirror_engine(&mut self) {
        self.state.engine_loading = self.header.engine.loading;
        self.state.engine_load_error = !self.header.engine.error.is_empty();
    }

    /// `loadMysqlTableEngine(preserveDraft)` (`TSE:1979-2014`).
    pub(super) fn load_engine(&mut self, preserve: bool, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        if !self.supports_engine() || !self.engine_ready() {
            return Task::ready(());
        }
        let id = self.header.engine_seq.begin();
        self.header.engine.loading = true;
        self.header.engine.error.clear();
        self.mirror_engine();
        cx.notify();
        let (backend, target, create_mode) = (self.backend.clone(), self.ctx.target.clone(), self.ctx.create_mode());
        let fetch = async move { load_mysql_table_engine(&*backend, &target).await }.boxed_local();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            with_window(&this, handle, cx, |this, window, cx| {
                if !this.header.engine_seq.is_current(id) {
                    return;
                }
                this.header.engine.loading = false;
                match result {
                    Ok(meta) => {
                        let draft = &this.state.draft;
                        let current = MysqlTableEngineDraft {
                            value: draft.mysql_table_engine.clone(),
                            original_value: draft.original_mysql_table_engine.clone(),
                        };
                        let next = refresh_mysql_table_engine_draft(&meta, &current, create_mode, preserve);
                        this.header.engine.options = engine_options(&meta.engines, &next.value);
                        this.state.draft.mysql_table_engine = next.value;
                        this.state.draft.original_mysql_table_engine = next.original_value;
                    }
                    Err(error) => this.header.engine.error = error,
                }
                this.mirror_engine();
                this.draft_changed(window, cx);
            });
        })
    }

    /// `loadTableOwner(force, preserveDraft)` (`TSE:2016-2040`).
    pub(super) fn load_owner(
        &mut self,
        force: bool,
        preserve: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let target = self.ctx.target.clone();
        if !self.supports_table_owner()
            || target.connection_id.is_empty()
            || target.database.is_empty()
            || target.metadata_schema.is_empty()
            || target.table_name.is_empty()
        {
            return Task::ready(());
        }
        let id = self.header.owner_seq.begin();
        self.header.owner.loading = true;
        self.header.owner.error.clear();
        cx.notify();
        let (backend, facets) = (self.backend.clone(), self.facets.clone());
        let fetch = async move { load_table_owner(&*backend, &facets, &target, force).await }.boxed_local();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            with_window(&this, handle, cx, |this, window, cx| {
                if !this.header.owner_seq.is_current(id) {
                    return;
                }
                this.header.owner.loading = false;
                match result {
                    Ok(owner) => {
                        this.state.draft.original_table_owner = owner.clone();
                        if !preserve {
                            this.state.draft.table_owner = owner;
                        }
                        this.state.loaded.insert(MetadataFacet::Owner);
                    }
                    Err(error) => this.header.owner.error = error,
                }
                this.draft_changed(window, cx);
            });
        })
    }

    /// `loadTableOwnerRoles()` (`TSE:2042-2066`).
    pub(super) fn load_owner_roles(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        let target = self.ctx.target.clone();
        if !self.supports_table_owner() || target.connection_id.is_empty() || target.database.is_empty() {
            return Task::ready(());
        }
        let id = self.header.roles_seq.begin();
        self.header.owner.roles_loading = true;
        self.header.owner.roles_error.clear();
        cx.notify();
        let backend = self.backend.clone();
        let fetch = async move { load_table_owner_roles(&*backend, &target).await }.boxed_local();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            with_window(&this, handle, cx, |this, _, cx| {
                if !this.header.roles_seq.is_current(id) {
                    return;
                }
                this.header.owner.roles_loading = false;
                match result {
                    Ok(roles) => this.header.owner.roles = roles,
                    Err(error) => {
                        this.header.owner.roles.clear();
                        this.header.owner.roles_error = error;
                    }
                }
                cx.notify();
            });
        })
    }

    /// `canBuildMysqlAutoIncrement` (`TSE:1144`).
    pub(super) fn refresh_can_build_auto_increment(&mut self) {
        let counter = &self.header.counter;
        self.state.can_build_mysql_auto_increment =
            can_edit_mysql_auto_increment_counter(&self.ctx.config, self.ctx.create_mode(), &self.state.draft.columns)
                && !counter.loading
                && counter.error.is_empty()
                && counter.loaded;
    }

    /// `loadMysqlAutoIncrementCounter(preserveDraft)` (`TSE:1952-1977`).
    pub(super) fn load_auto_increment(
        &mut self,
        preserve: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let id = self.header.counter_seq.begin();
        let target = self.ctx.target.clone();
        let can_edit =
            can_edit_mysql_auto_increment_counter(&self.ctx.config, self.ctx.create_mode(), &self.state.draft.columns);
        if !can_edit || target.connection_id.is_empty() || target.database.is_empty() || target.table_name.is_empty() {
            self.state.draft.mysql_auto_increment_value = None;
            self.state.draft.original_mysql_auto_increment_value = None;
            self.header.counter = CounterState::default();
            self.refresh_can_build_auto_increment();
            return Task::ready(());
        }
        self.header.counter.loading = true;
        self.header.counter.error.clear();
        self.refresh_can_build_auto_increment();
        cx.notify();
        let backend = self.backend.clone();
        let fetch = async move { load_mysql_auto_increment(&*backend, &target).await }.boxed_local();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            with_window(&this, handle, cx, |this, window, cx| {
                if !this.header.counter_seq.is_current(id) {
                    return;
                }
                this.header.counter.loading = false;
                match result {
                    Ok(value) => {
                        let server =
                            if value.is_none() && !has_persisted_auto_increment_column(&this.state.draft.columns) {
                                Some(String::new())
                            } else {
                                value
                            };
                        let draft = &this.state.draft;
                        let current = MysqlAutoIncrementCounterDraft {
                            value: draft.mysql_auto_increment_value.clone(),
                            original_value: draft.original_mysql_auto_increment_value.clone(),
                        };
                        let next = refresh_mysql_auto_increment_counter_draft(server.as_deref(), &current, preserve);
                        this.state.draft.original_mysql_auto_increment_value = next.original_value;
                        this.state.draft.mysql_auto_increment_value = next.value;
                        this.header.counter.loaded = true;
                    }
                    Err(error) => this.header.counter.error = error,
                }
                this.draft_changed(window, cx);
            });
        })
    }

    /// `loadMysqlTableDefaultCollation()` (`TSE:998-1012`): optional metadata, "" on any failure.
    pub(super) fn load_table_collation(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        let id = self.header.collation_seq.begin();
        let target = self.ctx.target.clone();
        // `showCharacterSet` (`TSE:963`).
        if self.ctx.caps.dialect != "mysql"
            || self.ctx.create_mode()
            || target.connection_id.is_empty()
            || target.database.is_empty()
        {
            self.state.table_collation.clear();
            return Task::ready(());
        }
        let backend = self.backend.clone();
        let fetch = async move { load_mysql_table_default_collation(&*backend, &target).await }.boxed_local();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let collation = fetch.await;
            with_window(&this, handle, cx, |this, window, cx| {
                if !this.header.collation_seq.is_current(id) || this.state.table_collation == collation {
                    return;
                }
                this.state.table_collation = collation;
                this.draft_changed(window, cx);
            });
        })
    }

    /// `resetState`'s header part (`TSE:1826-1849`) is the editor's construction; a reload from the
    /// database reloads owner, roles and engine (`TSE:1880`, `:1883`).
    pub(super) fn reload_header(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.load_owner(true, false, window, cx).detach();
        self.load_owner_roles(window, cx).detach();
        self.load_engine(true, window, cx).detach();
    }

    /// Brings the inputs and selects in line with the drafts and load state, touching each only when
    /// it differs.
    fn sync_header(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = &self.state.draft;
        for (input, text) in [
            (self.header.name_input.clone(), draft.new_table_name.clone()),
            (self.header.comment_input.clone(), draft.table_comment.clone()),
        ] {
            if input.read(cx).value().as_ref() != text.as_str() {
                input.update(cx, |input, cx| input.set_value(text, window, cx));
            }
        }
        let m = self.density_metrics();
        let style = TriggerStyle {
            height: m.control_height,
            width: SELECT_WIDTH,
            padding_x: m.control_padding_x,
            text_size: m.font_size,
            radius: 6.,
            mono: true,
        };
        let draft = &self.state.draft;
        let engine = SelectSync {
            value: draft.mysql_table_engine.clone(),
            options: self.header.engine.options.clone(),
            loading: self.header.engine.loading,
            // `:disabled="mysqlTableEngineLoading || !!mysqlTableEngineLoadError || saving"`.
            disabled: self.header.engine.loading || !self.header.engine.error.is_empty() || self.state.saving,
        };
        let owner = SelectSync {
            value: draft.table_owner.clone(),
            options: owner_options(&draft.table_owner, &self.header.owner.roles),
            loading: self.header.owner.roles_loading,
            // `:disabled="tableOwnerLoading || !!tableOwnerLoadError"`.
            disabled: self.header.owner.loading || !self.header.owner.error.is_empty(),
        };
        for (select, sync, last) in [
            (self.header.engine_select.clone(), engine, &mut self.header.engine_sync),
            (self.header.owner_select.clone(), owner, &mut self.header.owner_sync),
        ] {
            select.update(cx, |select, _| select.set_trigger_style(Some(style)));
            if last.as_ref() == Some(&sync) {
                continue;
            }
            select.update(cx, |select, cx| {
                select.set_options(sync.options.clone(), cx);
                select.set_value(sync.value.clone(), cx);
                select.set_loading(sync.loading, cx);
                select.set_disabled(sync.disabled, cx);
            });
            *last = Some(sync);
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------------------------

/// `<label class="shrink-0 font-medium text-muted-foreground">`.
fn field_label(text: SharedString, theme: &DbxTheme) -> gpui_kit::Div {
    div().flex_shrink_0().font_weight(FontWeight::MEDIUM).text_color(theme.muted_foreground).child(text)
}

/// An icon with a tooltip (`<Tooltip><TooltipTrigger as-child><Icon/>`).
fn tip_icon(
    id: &'static str,
    name: IconName,
    size: f32,
    color: gpui_kit::Rgba,
    text: SharedString,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .flex_shrink_0()
        .child(icon(name, size, color))
        .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
}

/// The header slot of the shell: the target row, then the optional name, comment, engine and owner
/// rows (`TSE:4197-4279`), `gap-2` apart.
pub fn render_header(
    editor: &mut StructureEditor,
    window: &mut Window,
    cx: &mut Context<StructureEditor>,
) -> AnyElement {
    let theme = DbxTheme::get(cx);
    editor.sync_header(window, cx);
    let m = editor.density_metrics();
    let font = ds(m.font_size);
    let create_mode = editor.ctx.create_mode();
    let label = {
        let text = target_label(&editor.ctx);
        if text.is_empty() {
            t(cx, "editor.noDatabase")
        } else {
            text.into()
        }
    };
    let badge = driver_badge(&editor.ctx);

    // `TSE:4198-4206`.
    let refresh = (!create_mode).then(|| {
        tool_button(
            "structure-refresh",
            ToolKind::Ghost,
            editor.refresh_disabled(),
            m,
            &theme,
            cx.listener(|this, _, window, cx| this.reload_from_database(window, cx)),
        )
        .child(icon(IconName::RefreshCw, m.icon_size, theme.foreground))
        .child(t(cx, "structureEditor.refresh"))
    });
    let target_row = h_flex()
        .id("structure-target-row")
        .debug_selector(|| "structure-target-row".into())
        .flex_shrink_0()
        .items_center()
        .gap(ds(8.))
        .rounded(theme.radius_md)
        .border_1()
        .border_color(theme.border)
        .bg(with_opacity(theme.muted, 0.2))
        .px(ds(m.cell_padding_x))
        .py(ds(m.header_padding_y))
        .text_size(font)
        .child(icon(IconName::Database, m.icon_size, theme.muted_foreground))
        .child(
            div()
                .debug_selector(|| "structure-target-label".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .child(label),
        )
        .child(
            // `Badge variant="outline"`: `h-5 rounded-4xl border border-border px-2 py-0.5 text-xs font-medium`.
            div()
                .debug_selector(|| "structure-driver-badge".into())
                .h(ds(20.))
                .flex()
                .items_center()
                .flex_shrink_0()
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .px(ds(8.))
                .text_size(ds(12.))
                .line_height(ds(16.))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .child(SharedString::from(badge)),
        )
        .children(refresh);

    let control = |input: &Entity<InputState>, disabled: bool| {
        Input::new(input)
            .h(ds(m.control_height))
            .px(ds(m.control_padding_x))
            .rounded(ds(6.))
            .text_size(font)
            .disabled(disabled)
    };

    // `TSE:4208-4211`.
    let name_row = create_mode.then(|| {
        h_flex()
            .id("structure-name-row")
            .debug_selector(|| "structure-name-row".into())
            .flex_shrink_0()
            .items_center()
            .gap(ds(8.))
            .child(field_label(t(cx, "structureEditor.tableName"), &theme))
            .child(
                div()
                    .debug_selector(|| "structure-new-table-name".into())
                    .w_full()
                    .max_w(ds(NAME_MAX_WIDTH))
                    .min_w_0()
                    .child(control(&editor.header.name_input, false)),
            )
    });

    // `TSE:4213-4222`.
    let comment_disabled = editor.comment_disabled();
    let comment_row = h_flex()
        .id("structure-comment-row")
        .debug_selector(|| "structure-comment-row".into())
        .flex_shrink_0()
        .items_center()
        .gap(ds(8.))
        .child(field_label(t(cx, "structureEditor.comment"), &theme))
        .child(
            div()
                .debug_selector(|| "structure-comment-input".into())
                .w_full()
                .max_w(ds(COMMENT_MAX_WIDTH))
                .min_w_0()
                .child(control(&editor.header.comment_input, comment_disabled)),
        )
        .when(comment_disabled, |row| {
            row.child(tip_icon(
                "structure-comment-unsupported",
                IconName::Info,
                m.icon_size,
                theme.muted_foreground,
                t(cx, "structureEditor.tableCommentUnsupported"),
            ))
        });

    // `TSE:4224-4245`.
    let engine_row = editor.supports_engine().then(|| {
        let engine = &editor.header.engine;
        h_flex()
            .id("structure-engine-row")
            .debug_selector(|| "structure-engine-row".into())
            .flex_shrink_0()
            .items_center()
            .gap(ds(8.))
            .child(field_label(t(cx, "structureEditor.mysqlTableEngine"), &theme))
            .child(editor.header.engine_select.clone())
            .when(engine.loading, |row| {
                row.child(div().debug_selector(|| "structure-engine-loading".into()).child(spinner(
                    "structure-engine-spinner",
                    m.icon_size,
                    theme.muted_foreground,
                )))
            })
            .when(!engine.loading && !engine.error.is_empty(), |row| {
                row.child(tip_icon(
                    "structure-engine-error",
                    IconName::TriangleAlert,
                    m.icon_size,
                    theme.destructive,
                    t_args(cx, "structureEditor.mysqlTableEngineLoadFailed", &[("message", engine.error.as_str())]),
                ))
            })
    });

    // `TSE:4247-4279`.
    let owner_row = editor.supports_table_owner().then(|| {
        let owner = &editor.header.owner;
        h_flex()
            .id("structure-owner-row")
            .debug_selector(|| "structure-owner-row".into())
            .flex_shrink_0()
            .items_center()
            .gap(ds(8.))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(ds(4.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(icon(IconName::UserRound, m.icon_size, theme.muted_foreground))
                    .child(t(cx, "structureEditor.owner")),
            )
            .child(editor.header.owner_select.clone())
            .when(owner.loading, |row| {
                row.child(div().debug_selector(|| "structure-owner-loading".into()).child(spinner(
                    "structure-owner-spinner",
                    m.icon_size,
                    theme.muted_foreground,
                )))
            })
            .when(!owner.loading && !owner.error.is_empty(), |row| {
                row.child(tip_icon(
                    "structure-owner-error",
                    IconName::TriangleAlert,
                    m.icon_size,
                    theme.destructive,
                    t_args(cx, "structureEditor.ownerLoadFailed", &[("message", owner.error.as_str())]),
                ))
            })
            .when(!owner.loading && owner.error.is_empty() && !owner.roles_error.is_empty(), |row| {
                row.child(tip_icon(
                    "structure-owner-roles-error",
                    IconName::TriangleAlert,
                    m.icon_size,
                    tailwind("amber-500"),
                    t_args(cx, "structureEditor.ownerRolesLoadFailed", &[("message", owner.roles_error.as_str())]),
                ))
            })
    });

    div()
        .flex()
        .flex_col()
        .gap(ds(8.))
        .flex_shrink_0()
        .child(target_row)
        .children(name_row)
        .child(comment_row)
        .children(engine_row)
        .children(owner_row)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use dbx_core::models::connection::ConnectionConfig;
    use serde_json::json;

    use super::*;
    use crate::structure::metadata::StructureTarget;

    fn ctx(db: &str, profile: Option<&str>, table: &str) -> EditorContext {
        let mut value = json!({
            "id": "c1", "name": "Main", "db_type": db, "host": "localhost", "port": 1,
            "username": "", "password": "",
        });
        if let Some(profile) = profile {
            value["driver_profile"] = json!(profile);
        }
        let config: ConnectionConfig = serde_json::from_value(value).expect("config");
        let target = StructureTarget::from_config(&config, "app", None, Some("public"), table);
        EditorContext::new(target, config, true)
    }

    #[test]
    fn owner_only_for_postgres_edit_mode() {
        // TSE:1142: an existing PostgreSQL table only.
        let pg = ctx("postgres", None, "users");
        assert!(supports_table_owner(&pg, false));
        assert!(!supports_table_owner(&pg, true), "create mode has no owner row");
        assert!(!supports_table_owner(&ctx("mysql", None, "users"), false));
        assert!(!supports_table_owner(&ctx("sqlite", None, "users"), false));
        assert!(!supports_table_owner(&ctx("sqlserver", None, "users"), false));
        // The context's own rule agrees.
        assert!(pg.supports_table_owner());
        assert!(!ctx("postgres", None, "").supports_table_owner());
    }

    #[test]
    fn engine_only_when_supported() {
        // MTE:85-88: native MySQL only (no profile, or the `mysql` profile).
        assert!(supports_engine(&ctx("mysql", None, "users")));
        assert!(supports_engine(&ctx("mysql", Some(""), "users")));
        assert!(supports_engine(&ctx("mysql", Some(" MySQL "), "users")));
        assert!(!supports_engine(&ctx("mysql", Some("tidb"), "users")));
        assert!(!supports_engine(&ctx("postgres", None, "users")));
        assert!(!supports_engine(&ctx("sqlite", None, "users")));
        // Create mode still shows the row (TSE:4224 has no create-mode test).
        assert!(supports_engine(&ctx("mysql", None, "")));
    }

    #[test]
    fn comment_is_disabled_without_the_capability() {
        assert!(comment_disabled(&ctx("iris", None, "users")), "IRIS cannot alter descriptions");
        assert!(!comment_disabled(&ctx("mysql", None, "users")));
        assert!(!comment_disabled(&ctx("postgres", None, "users")));
    }

    #[test]
    fn owner_options_lead_with_a_custom_owner() {
        let roles = vec!["app".to_string(), "admin".to_string()];
        assert_eq!(owner_options("", &roles), roles);
        assert_eq!(owner_options("app", &roles), roles);
        assert_eq!(owner_options("legacy", &roles), ["legacy", "app", "admin"]);
        assert_eq!(owner_options("legacy", &[]), ["legacy"]);
    }

    #[test]
    fn engine_options_lead_with_a_missing_engine_ignoring_case() {
        let engines = vec!["InnoDB".to_string(), "MyISAM".to_string()];
        assert_eq!(engine_options(&engines, "innodb"), engines);
        assert_eq!(engine_options(&engines, ""), engines);
        assert_eq!(engine_options(&engines, "Aria"), ["Aria", "InnoDB", "MyISAM"]);
    }

    #[test]
    fn target_label_drops_the_table_in_create_mode() {
        // buildStructureTargetLabel: connection / database / schema (when it differs) / table.
        assert_eq!(target_label(&ctx("postgres", None, "users")), "Main / app / public / users");
        assert_eq!(target_label(&ctx("postgres", None, "")), "Main / app / public");
        assert_eq!(driver_badge(&ctx("postgres", None, "users")), "postgres");
        let mut labelled = ctx("mysql", None, "users");
        labelled.config.driver_label = Some("Aurora MySQL".to_string());
        assert_eq!(driver_badge(&labelled), "Aurora MySQL");
    }
}
