//! The query tab's editor toolbar (P2.4 Task 5), a port of `components/layout/EditorToolbar.vue` and
//! `lib/tabs/editorToolbarLayout.ts`.
//!
//! The row is `h-9 border-b bg-background/80 px-3 gap-1 text-xs text-muted-foreground overflow-hidden`;
//! a connection colour turns the background into `color/0.10` with a `color/0.18` line on its top edge
//! (`ET:343-350`, `ET:392`). The left group (`gap-0.5`) holds 24 x 24 ghost buttons with 14 px icons, the
//! right side the connection, catalog, database and schema selects (`gap-2`).
//!
//! - **What works in P2.4.** Run / Stop (the toolbar emits [`ToolbarEvent::Run`] / [`ToolbarEvent::Cancel`];
//!   the run flow is Task 6), the transaction group, and the connection / database / schema selects with
//!   Clear database and Set / Clear default database. Explain / Stop and the Autotrace toggle work since
//!   P4.1 Task 6 ([`ToolbarEvent::Explain`], [`ToolbarEvent::ToggleExplainMode`]).
//! - **What is drawn but disabled.** Every other control sits in its Vue place with Vue's icon, size and
//!   colours, at 50 % opacity and without a tooltip (a disabled Vue button has `pointer-events: none`).
//!   [`Control::phase`] names the plan that builds it; `docs/gpui/parity-gaps.md` has one row per control.
//! - **Tiers** (`ET:87-143`, `editorToolbarLayout.ts`): the toolbar measures its own laid-out row after every
//!   paint and steps up one tier while the content does not fit, moving controls into the More menu. It
//!   steps back down with [`toolbar_tier`]'s hysteresis. The row's content width is the left group, the
//!   right group at its natural width (labels capped at `max-w-56`) and the padding. Vue measures after
//!   the right group has shrunk; GPUI cannot read a min-content width, so mid widths condense a little
//!   earlier (parity-gaps.md).

use crate::workspace::metrics::{ds, ds_px, rem_scale};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dbx_core::models::connection::ConnectionConfig;
use futures::future::BoxFuture;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    anchored, canvas, deferred, div, point, prelude::*, px, svg, Animation, AnimationExt as _, AnyElement, App, Bounds,
    Context, Div, Entity, EventEmitter, FocusHandle, FontWeight, KeyDownEvent, MouseButton, Pixels, Rgba, SharedString,
    Subscription, Transformation, Window,
};
use serde_json::Value;

use super::executor::{supports_transaction, Executor, QueryTarget};
use super::safety::production_context;
use super::target::normalize_sqlite_namespace;
use crate::database_icon::connection_icon_type;
use crate::i18n::{t, t_args};
use crate::icons::IconName;
use crate::settings::editor::{EditorSettingsView, Platform};
use crate::sidebar::layout::SidebarLayout;
use crate::sidebar::ordering::sidebar_collator_cmp;
use crate::sidebar::tables::{is_schema_aware, is_single_database, uses_tree_schema_mode};
use crate::sidebar::template_data::database_options_for_connection;
use crate::sidebar::visible::filter_schema_names;
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::widgets::connection_tree_select::{ConnectionTreeSelect, ConnectionTreeSelectEvent, PickerConnection};
use crate::widgets::context_menu::shortcut_display_keys;
use crate::widgets::searchable_select::{shadow_md, SearchableSelect, SearchableSelectEvent};
use crate::workspace::with_tooltip;

// ---------------------------------------------------------------------------------------------
// Tiers (`editorToolbarLayout.ts`)
// ---------------------------------------------------------------------------------------------

/// `EDITOR_TOOLBAR_MAX_TIER`.
pub const MAX_TIER: u8 = 3;
/// `EDITOR_TOOLBAR_STEP_DOWN_SLACK_PX`: room required before a tier is given back.
pub const STEP_DOWN_SLACK_PX: f32 = 48.;
/// `EDITOR_TOOLBAR_STEP_DOWN_MIN_GROWTH_PX`: how much wider than the last condensation before stepping down.
pub const STEP_DOWN_MIN_GROWTH_PX: f32 = 64.;

/// `resolveNextEditorToolbarTier`. `condensed_at` is `condensedAtWidth` (0 when unknown) and
/// `expanded_widths[tier]` the width the row needed at that tier, if it was ever recorded.
pub fn toolbar_tier(
    prev: u8,
    available: f32,
    content: f32,
    condensed_at: f32,
    expanded_widths: &[Option<f32>; 4],
) -> u8 {
    if !available.is_finite() || !content.is_finite() || available <= 0. || content <= 0. {
        // Unmeasured keeps the current tier.
        return prev;
    }
    if content > available && prev < MAX_TIER {
        return prev + 1;
    }
    if prev > 0 {
        for candidate in 0..prev {
            // `requiredWidth &&`: a missing or zero width never qualifies.
            if let Some(required) = expanded_widths[candidate as usize].filter(|required| *required != 0.) {
                if available >= required + STEP_DOWN_SLACK_PX {
                    return candidate;
                }
            }
        }
        if available - content >= STEP_DOWN_SLACK_PX && available - condensed_at >= STEP_DOWN_MIN_GROWTH_PX {
            return prev - 1;
        }
    }
    prev
}

// ---------------------------------------------------------------------------------------------
// Controls
// ---------------------------------------------------------------------------------------------

/// A control of the left group, in `EditorToolbar.vue` order (`ET:393-676`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Control {
    Run,
    Preview,
    Explain,
    Autotrace,
    Format,
    Compress,
    KeywordCase,
    Diagnostics,
    InsertHints,
    RedisShield,
    Save,
    OpenSql,
    ImportArchive,
    ExPaste,
    MultiDb,
    More,
    Tx,
    Commit,
    Rollback,
}

impl Control {
    /// Every control in Vue order.
    pub const ALL: [Control; 19] = [
        Control::Run,
        Control::Preview,
        Control::Explain,
        Control::Autotrace,
        Control::Format,
        Control::Compress,
        Control::KeywordCase,
        Control::Diagnostics,
        Control::InsertHints,
        Control::RedisShield,
        Control::Save,
        Control::OpenSql,
        Control::ImportArchive,
        Control::ExPaste,
        Control::MultiDb,
        Control::More,
        Control::Tx,
        Control::Commit,
        Control::Rollback,
    ];

    /// The element id and debug selector.
    pub const fn selector(self) -> &'static str {
        match self {
            Control::Run => "toolbar-run",
            Control::Preview => "toolbar-preview",
            Control::Explain => "toolbar-explain",
            Control::Autotrace => "toolbar-autotrace",
            Control::Format => "toolbar-format",
            Control::Compress => "toolbar-compress",
            Control::KeywordCase => "toolbar-keyword-case",
            Control::Diagnostics => "toolbar-diagnostics",
            Control::InsertHints => "toolbar-insert-hints",
            Control::RedisShield => "toolbar-redis-shield",
            Control::Save => "toolbar-save",
            Control::OpenSql => "toolbar-open-sql",
            Control::ImportArchive => "toolbar-import-archive",
            Control::ExPaste => "toolbar-expaste",
            Control::MultiDb => "toolbar-multi-db",
            Control::More => "toolbar-more",
            Control::Tx => "toolbar-tx",
            Control::Commit => "toolbar-commit",
            Control::Rollback => "toolbar-rollback",
        }
    }

    /// The plan that builds a control drawn disabled in P2.4 (a row in `docs/gpui/parity-gaps.md`).
    pub const fn phase(self) -> Option<&'static str> {
        match self {
            Control::ImportArchive | Control::MultiDb => Some("P3"),
            // Save works with the SQL Library (P2.7 Task 9), Open SQL with external files (Task 10);
            // Diagnostics and INSERT hints toggle their editor settings (P2.8 Task 7c, 7b); ExPaste
            // pastes the clipboard as an IN condition (Task 9a).
            Control::Diagnostics
            | Control::InsertHints
            // The shield toggles `blockDangerousRedisCommands` (P5.4 Task 4).
            | Control::RedisShield
            | Control::Run
            | Control::Format
            | Control::Compress
            | Control::KeywordCase
            | Control::Save
            | Control::OpenSql
            | Control::ExPaste
            // Preview changes (P2.8 Task 8).
            | Control::Preview
            // Explain and Autotrace (P4.1 Task 6).
            | Control::Explain
            | Control::Autotrace
            | Control::More
            | Control::Tx
            | Control::Commit
            | Control::Rollback => None,
        }
    }
}

/// What the tab tells the toolbar (`activeTab.isExecuting` ...). Task 6 keeps it current.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolbarState {
    pub executing: bool,
    pub cancelling: bool,
    /// `!executableSql.trim()`.
    pub sql_empty: bool,
    /// `autoCommit !== false`.
    pub auto_commit: bool,
    /// `txnSessionId` is set.
    pub txn_session: bool,
    pub txn_auto_rolled_back: bool,
    /// Ruling R7: the connection's family can run SQL (non-SQL families run from P5).
    pub run_supported: bool,
    /// `previewButtonVisible`: the statement looks like DML ([`looks_like_dml`]).
    pub previewable_dml: bool,
    /// `canSaveSql`: the tab has an external file or non-blank SQL.
    pub can_save: bool,
    /// The tab is linked to an external SQL file (the Save tooltip says so, `toolbar.saveSqlFile`).
    pub external_file: bool,
    /// `!activeTab.sql.trim()`: Format and Compress wait for text (`ET:456`, `:464`).
    pub text_blank: bool,
    /// `activeTab.isExplaining` (the mirror of `ExplainState.explaining`, R14).
    pub explaining: bool,
}

impl Default for ToolbarState {
    fn default() -> Self {
        Self {
            executing: false,
            cancelling: false,
            sql_empty: true,
            auto_commit: true,
            txn_session: false,
            txn_auto_rolled_back: false,
            run_supported: true,
            previewable_dml: false,
            can_save: false,
            external_file: false,
            text_blank: true,
            explaining: false,
        }
    }
}

impl ToolbarState {
    /// `isManualTransactionMode`.
    pub fn manual_transaction(&self) -> bool {
        !self.auto_commit || self.txn_session
    }
}

/// `looksLikeDmlStatement(sql) || DML_KEYWORD_RE.test(sql)` (`ET:213-214`).
pub fn looks_like_dml(sql: &str) -> bool {
    static LEADING: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static INNER: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let leading = LEADING.get_or_init(|| regex::Regex::new(r"(?i)^\s*(update|insert|delete)\b").expect("regex"));
    let inner = INNER.get_or_init(|| regex::Regex::new(r"(?i)(^|\s)(update|insert|delete)\s").expect("regex"));
    leading.is_match(sql) || inner.is_match(sql)
}

/// `supportsExplain` (`ET:179-198`): hidden for the non-SQL families.
pub fn supports_explain(db_type: Option<&str>) -> bool {
    !matches!(
        db_type,
        Some(
            "redis"
                | "mongodb"
                | "elasticsearch"
                | "easysearch"
                | "meilisearch"
                | "qdrant"
                | "milvus"
                | "weaviate"
                | "chromadb"
                | "etcd"
                | "zookeeper"
                | "consul"
                | "mq"
                | "nacos"
                | "victoriametrics"
        )
    )
}

/// `supportsExplainAnalyze` (`ET:218-221`).
pub fn supports_explain_analyze(db_type: Option<&str>) -> bool {
    matches!(db_type, Some("dameng" | "postgres" | "sqlserver"))
}

/// `supportsSqlSemanticDiagnosticsToggle` (`ET:233-236`).
pub fn supports_diagnostics(db_type: Option<&str>) -> bool {
    !matches!(db_type, Some("redis" | "victoriametrics"))
}

/// `supportsInsertValueHints` (`codemirrorInsertValueHints.ts:72`).
pub fn supports_insert_hints(db_type: Option<&str>) -> bool {
    !matches!(db_type, Some("redis" | "mongodb" | "elasticsearch" | "easysearch" | "meilisearch" | "victoriametrics"))
}

/// `supportsSqlInListPaste` (`databaseFeatureSupport.ts:183`).
pub fn supports_ex_paste(db_type: Option<&str>) -> bool {
    crate::editor::commands::comments::supports_in_list_paste(db_type)
}

/// The database `<div>` is hidden for these types besides the single-database ones (`ET:729-741`).
pub fn hides_database_select(db_type: Option<&str>) -> bool {
    matches!(
        db_type,
        Some(
            "elasticsearch"
                | "easysearch"
                | "meilisearch"
                | "qdrant"
                | "milvus"
                | "weaviate"
                | "chromadb"
                | "zookeeper"
                | "consul"
        )
    ) || db_type.is_some_and(is_single_database)
}

/// `isDorisFamilyCatalogCapable`.
pub fn catalog_capable(config: &ConnectionConfig) -> bool {
    matches!(config.db_type.as_str(), "doris" | "starrocks")
        || matches!(config.driver_profile.as_deref(), Some("doris" | "selectdb" | "starrocks"))
}

/// `toggleSqlKeywordCase` (`App.vue:1517-1525`): `sqlFormatter.keywordCase` flips between `upper` and
/// `lower` (`preserve` becomes `lower`); the setting is saved at once (Ruling R3).
pub fn toggled_formatter(current: Option<&Value>) -> Value {
    let mut formatter = match current {
        Some(Value::Object(map)) => map.clone(),
        _ => match crate::sql_format::SqlFormatterSettings::default().to_value() {
            Value::Object(map) => map,
            _ => Default::default(),
        },
    };
    let lower = formatter.get("keywordCase").and_then(Value::as_str) == Some("lower");
    formatter.insert("keywordCase".into(), Value::String(if lower { "upper" } else { "lower" }.into()));
    Value::Object(formatter)
}

/// Saves the flipped keyword case through the applied settings.
pub fn toggle_keyword_case(cx: &mut App) {
    let next = toggled_formatter(cx.try_global::<EditorSettingsView>().and_then(|view| view.get("sqlFormatter")));
    crate::grid::update_grid_setting("sqlFormatter", next, cx);
}

/// `toggleSqlSemanticDiagnostics` (`ET:237-241`): `sqlSemanticDiagnosticsMode` flips between
/// `enabled` and `disabled`, `sqlSemanticDiagnosticsEnabled` follows (`normalizeEditorSettings`),
/// and the settings are saved at once.
pub fn toggle_semantic_diagnostics(cx: &mut App) {
    if !cx.has_global::<EditorSettingsView>() {
        return;
    }
    let enabled = cx.global::<EditorSettingsView>().sql_semantic_diagnostics_enabled();
    let mode = if enabled { "disabled" } else { "enabled" };
    cx.update_global::<EditorSettingsView, _>(|view, _| view.set_raw("sqlSemanticDiagnosticsMode", Value::from(mode)));
    crate::grid::update_grid_setting("sqlSemanticDiagnosticsEnabled", Value::Bool(!enabled), cx);
}

/// `toggleInsertValueHints` (`ET:245-247`): `showInsertValueHints` flips and is saved at once.
pub fn toggle_insert_value_hints(cx: &mut App) {
    if !cx.has_global::<EditorSettingsView>() {
        return;
    }
    let on = cx.global::<EditorSettingsView>().get("showInsertValueHints").and_then(Value::as_bool).unwrap_or(true);
    crate::grid::update_grid_setting("showInsertValueHints", Value::Bool(!on), cx);
}

/// The left group at `tier` (`ET:393-676`), in order: Run, Preview, Explain, Autotrace, Format, Compress,
/// Keyword case, Diagnostics, INSERT hints, Redis shield, Save, Open SQL, Import archive, Paste in IN list,
/// Multi-database execute, More, then the transaction group.
pub fn left_controls(db_type: Option<&str>, tier: u8, state: &ToolbarState) -> Vec<Control> {
    let mut out = vec![Control::Run];
    let mut add = |control: Control, shown: bool| {
        if shown {
            out.push(control);
        }
    };
    add(Control::Preview, state.previewable_dml && tier < 1);
    add(Control::Explain, supports_explain(db_type));
    // `showExplainAnalyzeToggle` is only `tier < 3`: Vue shows the "A" toggle for every database type.
    add(Control::Autotrace, tier < 3);
    add(Control::Format, crate::sql_format::dialect::can_format_db_type(db_type) && tier < 2);
    add(Control::Compress, tier < 1);
    add(Control::KeywordCase, tier < 1);
    add(Control::Diagnostics, supports_diagnostics(db_type) && tier < 1);
    add(Control::InsertHints, supports_insert_hints(db_type) && tier < 1);
    add(Control::RedisShield, db_type == Some("redis"));
    add(Control::Save, true);
    add(Control::OpenSql, tier < 1);
    add(Control::ImportArchive, tier < 1);
    // `showPasteSqlButton` does not check `supportsExPaste` (only the More item does).
    add(Control::ExPaste, tier < 1);
    add(Control::MultiDb, tier < 1);
    add(Control::More, tier >= 1);
    if db_type.is_some_and(supports_transaction) {
        out.push(Control::Tx);
        if state.txn_session {
            out.push(Control::Commit);
            out.push(Control::Rollback);
        }
    }
    out
}

/// Whether a control reacts to clicks in P2.4 and, if it does, whether Vue enables it now.
/// Whether Format and Compress can run now (`ET:456`, `:464`, `:577`, `:616`).
pub fn format_enabled(state: &ToolbarState) -> bool {
    !state.executing && !state.explaining && !state.text_blank
}

pub fn control_enabled(control: Control, state: &ToolbarState) -> bool {
    match control {
        // `:disabled="isCancelling || isExplaining || (!isExecuting && !executableSql.trim())"` (`ET:401`).
        Control::Run => {
            state.run_supported && !state.cancelling && !state.explaining && (state.executing || !state.sql_empty)
        }
        // `:disabled="isExecuting || (!isExplaining && !executableSql.trim())"` (`ET:427`).
        Control::Explain => !state.executing && (state.explaining || !state.sql_empty),
        // `:disabled="activeTab.isExecuting"` (`ET:444`).
        Control::Autotrace => !state.executing,
        // `:disabled="activeTab.isExecuting || activeTab.isExplaining"` (`ET:644`).
        Control::Tx => !state.executing && !state.explaining,
        Control::Commit | Control::Rollback => !state.executing,
        Control::More => true,
        Control::Save => state.can_save,
        // `:disabled="activeTab.isExecuting || activeTab.isExplaining || !activeTab.sql.trim()"`
        // (`ET:456`, `:464`).
        Control::Format | Control::Compress => format_enabled(state),
        // The keyword case toggle has no disabled condition (`ET:470-485`).
        Control::KeywordCase => true,
        // `@click="emit('openSql')"`: no disabled condition (`EditorToolbar.vue:538-545`).
        Control::OpenSql => true,
        // `@click="toggleSqlSemanticDiagnostics"`: no disabled condition (`ET:485-499`).
        Control::Diagnostics => true,
        // `@click="toggleInsertValueHints"`: no disabled condition (`ET:500-515`).
        Control::InsertHints => true,
        // `ET:516-528`: no disabled condition.
        Control::RedisShield => true,
        // `@click="emit('pasteSqlInCondition')"`: no disabled condition (`ET:554-560`).
        Control::ExPaste => true,
        // `:disabled="activeTab.isExecuting || activeTab.isCancelling"` (`ET:414`).
        Control::Preview => !state.executing && !state.cancelling,
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------
// More menu (`ET:570-634`)
// ---------------------------------------------------------------------------------------------

/// What a More item does when clicked (only the actions that work in P2.4 have one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoreAction {
    ClearDatabase,
    SetDefaultDatabase,
    ClearDefaultDatabase,
    /// `@select="emit('pasteSqlInCondition')"` (`ET:599`).
    ExPaste,
    /// `@select="emit('openSql')"` (`ET:590`).
    OpenSql,
    /// `@select="emit('compressSql')"` (`ET:577`).
    Compress,
    /// `@select="emit('toggleSqlKeywordCase')"` (`ET:581`).
    KeywordCase,
    /// `@select="emit('formatSql')"` (`ET:616`).
    Format,
    /// `@select.prevent="toggleSqlSemanticDiagnostics"` (`ET:587`): the menu stays open.
    Diagnostics,
    /// `@select.prevent="toggleInsertValueHints"`: the menu stays open.
    InsertHints,
    /// `@select="emit('previewChanges')"` (`ET:607`).
    PreviewChanges,
    /// `@select.prevent="emit('update:explainMode', ...)"` (`ET:629`): the menu stays open.
    ToggleExplainMode,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MoreEntry {
    /// Debug selector suffix.
    pub id: &'static str,
    pub label: SharedString,
    pub icon: Option<IconName>,
    /// A text glyph in place of an icon (`A` / `a` for the keyword case, the 9 px `A` of Autotrace).
    pub glyph: Option<&'static str>,
    pub disabled: bool,
    /// `DropdownMenuCheckboxItem`: `Some(checked)`.
    pub checked: Option<bool>,
    pub action: Option<MoreAction>,
}

/// What `more_entries` reads of the tab.
pub struct MoreContext<'a> {
    pub db_type: Option<&'a str>,
    pub tier: u8,
    pub state: &'a ToolbarState,
    pub has_connection: bool,
    pub database: &'a str,
    pub catalog: bool,
    pub default_database: bool,
    pub keyword_lower: bool,
    pub diagnostics_enabled: bool,
    pub hints_enabled: bool,
    /// `explainMode === 'autotrace'`.
    pub autotrace_on: bool,
}

/// The More menu in Vue order (`ET:577-632`). Every entry has the enabled state of its button; the
/// buttons of later plans are disabled.
pub fn more_entries(ctx: &MoreContext, label: &dyn Fn(&str) -> SharedString) -> Vec<MoreEntry> {
    let entry = |id: &'static str, key: &str, icon: Option<IconName>| MoreEntry {
        id,
        label: label(key),
        icon,
        glyph: None,
        disabled: true,
        checked: None,
        action: None,
    };
    let enabled = format_enabled(ctx.state);
    let mut compress = entry("compress", "toolbar.compressSql", Some(IconName::Minimize2));
    compress.disabled = !enabled;
    compress.action = Some(MoreAction::Compress);
    let mut out = vec![compress];
    let mut keyword = entry(
        "keyword-case",
        if ctx.keyword_lower { "toolbar.keywordCaseUpper" } else { "toolbar.keywordCaseLower" },
        None,
    );
    keyword.glyph = Some(if ctx.keyword_lower { "A" } else { "a" });
    keyword.disabled = false;
    keyword.action = Some(MoreAction::KeywordCase);
    out.push(keyword);
    if supports_diagnostics(ctx.db_type) {
        let mut item = entry("diagnostics", "settings.sqlSemanticDiagnosticsEnabled", Some(IconName::SpellCheck2));
        item.checked = Some(ctx.diagnostics_enabled);
        item.disabled = false;
        item.action = Some(MoreAction::Diagnostics);
        out.push(item);
    }
    let mut open_sql = entry("open-sql", "toolbar.openSql", Some(IconName::FolderOpen));
    open_sql.disabled = false;
    open_sql.action = Some(MoreAction::OpenSql);
    out.push(open_sql);
    out.push(entry("import-archive", "tabs.importResultArchive", Some(IconName::Download)));
    if supports_ex_paste(ctx.db_type) {
        let mut ex_paste = entry("expaste", "toolbar.exPasteSqlInCondition", Some(IconName::ClipboardPaste));
        ex_paste.disabled = false;
        ex_paste.action = Some(MoreAction::ExPaste);
        out.push(ex_paste);
    }
    out.push(entry("multi-db", "toolbar.multiDbExecute", Some(IconName::CirclePlay)));
    if ctx.state.previewable_dml {
        let mut preview = entry("preview", "editor.previewChanges", Some(IconName::Eye));
        preview.disabled = ctx.state.executing || ctx.state.cancelling;
        preview.action = Some(MoreAction::PreviewChanges);
        out.push(preview);
    }
    if supports_insert_hints(ctx.db_type) {
        let mut item = entry("insert-hints", "settings.showInsertValueHints", Some(IconName::BetweenVerticalStart));
        item.checked = Some(ctx.hints_enabled);
        item.disabled = false;
        item.action = Some(MoreAction::InsertHints);
        out.push(item);
    }
    if ctx.tier >= 2 {
        if crate::sql_format::dialect::can_format_db_type(ctx.db_type) {
            let mut item = entry("format", "toolbar.formatSql", Some(IconName::TextAlignStart));
            item.disabled = !enabled;
            item.action = Some(MoreAction::Format);
            out.push(item);
        }
        if !ctx.database.is_empty() {
            let mut item = entry("clear-database", "editor.clearDatabase", Some(IconName::X));
            item.disabled = !ctx.has_connection;
            item.action = Some(MoreAction::ClearDatabase);
            out.push(item);
        }
        if !ctx.database.is_empty() && !ctx.catalog {
            let key = if ctx.default_database { "editor.defaultDatabase" } else { "editor.setDefaultDatabase" };
            let mut item =
                entry("default-database", key, if ctx.default_database { Some(IconName::Check) } else { None });
            item.disabled = false;
            item.action = Some(if ctx.default_database {
                MoreAction::ClearDefaultDatabase
            } else {
                MoreAction::SetDefaultDatabase
            });
            out.push(item);
        }
    }
    if ctx.tier >= 3 && supports_explain_analyze(ctx.db_type) {
        let mut item = entry("autotrace", explain_analyze_key(ctx.db_type), None);
        item.glyph = Some("A");
        item.checked = Some(ctx.autotrace_on);
        item.disabled = false;
        item.action = Some(MoreAction::ToggleExplainMode);
        out.push(item);
    }
    out
}

/// `explainAnalyzeTooltip` (`ET:222-227`).
pub fn explain_analyze_key(db_type: Option<&str>) -> &'static str {
    match db_type {
        Some("postgres") => "toolbar.explainAnalyze",
        Some("sqlserver") => "toolbar.actualPlan",
        _ => "toolbar.autotrace",
    }
}

// ---------------------------------------------------------------------------------------------
// Looks
// ---------------------------------------------------------------------------------------------

/// Colours of an icon button: Tailwind `text-*`, `bg-*`, `hover:bg-*`, `hover:text-*` already resolved
/// for the theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub fg: Rgba,
    pub bg: Option<Rgba>,
    pub hover_bg: Option<Rgba>,
    pub hover_fg: Option<Rgba>,
}

fn pick(theme: &DbxTheme, light: &str, dark: &str) -> Rgba {
    tailwind(if theme.dark { dark } else { light })
}

/// The ghost variant's hover (`hover:bg-muted hover:text-foreground`, `dark:hover:bg-muted/50`).
fn ghost_hover(theme: &DbxTheme) -> (Option<Rgba>, Option<Rgba>) {
    (Some(if theme.dark { with_opacity(theme.muted, 0.5) } else { theme.muted }), Some(theme.foreground))
}

/// A `text-X-600 hover:bg-X-500/10 hover:text-X-700 dark:text-X-300 dark:hover:text-X-200` button.
fn hue_look(theme: &DbxTheme, hue: &str) -> Look {
    Look {
        fg: pick(theme, &format!("{hue}-600"), &format!("{hue}-300")),
        bg: None,
        hover_bg: Some(with_opacity(tailwind(&format!("{hue}-500")), 0.1)),
        hover_fg: Some(pick(theme, &format!("{hue}-700"), &format!("{hue}-200"))),
    }
}

/// What the Run button looks like (`ET:396-411`, `ET:264-267`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunLook {
    /// `Play` on the emerald tint.
    Idle,
    /// `Play` on the red tint of a production context.
    Production,
    /// The destructive variant with a filled `Square`.
    Executing,
    /// `Loader2` spinning, disabled.
    Cancelling,
}

pub fn run_look(state: &ToolbarState, production: bool) -> RunLook {
    if state.cancelling {
        RunLook::Cancelling
    } else if state.executing {
        RunLook::Executing
    } else if production {
        RunLook::Production
    } else {
        RunLook::Idle
    }
}

fn run_colors(look: RunLook, theme: &DbxTheme) -> Look {
    match look {
        RunLook::Idle | RunLook::Production => {
            let hue = if look == RunLook::Idle { "emerald" } else { "red" };
            Look {
                fg: pick(theme, &format!("{hue}-700"), &format!("{hue}-300")),
                bg: Some(with_opacity(tailwind(&format!("{hue}-500")), 0.1)),
                hover_bg: Some(with_opacity(tailwind(&format!("{hue}-500")), 0.2)),
                hover_fg: Some(pick(theme, &format!("{hue}-800"), &format!("{hue}-200"))),
            }
        }
        RunLook::Executing | RunLook::Cancelling => Look {
            fg: theme.destructive,
            bg: Some(with_opacity(theme.destructive, if theme.dark { 0.2 } else { 0.1 })),
            hover_bg: Some(with_opacity(theme.destructive, if theme.dark { 0.3 } else { 0.2 })),
            hover_fg: Some(theme.destructive),
        },
    }
}

/// The look of a control (`ET:396-676` classes).
pub fn control_look(control: Control, theme: &DbxTheme, flags: &LookFlags) -> Look {
    let (ghost_bg, ghost_fg) = ghost_hover(theme);
    let faded = with_opacity(theme.muted_foreground, 0.5);
    match control {
        Control::Run => run_colors(flags.run, theme),
        Control::Preview => Look {
            fg: tailwind("sky-600"),
            bg: None,
            hover_bg: Some(with_opacity(tailwind("sky-500"), 0.1)),
            hover_fg: Some(tailwind("sky-700")),
        },
        // The destructive variant while explaining (`ET:423`), the violet ghost otherwise (`ET:426`).
        Control::Explain => {
            if flags.explaining {
                run_colors(RunLook::Executing, theme)
            } else {
                hue_look(theme, "violet")
            }
        }
        Control::Autotrace => {
            if flags.autotrace_on {
                Look {
                    fg: pick(theme, "green-600", "green-300"),
                    bg: Some(if theme.dark { with_opacity(tailwind("green-900"), 0.3) } else { tailwind("green-100") }),
                    hover_bg: ghost_bg,
                    hover_fg: ghost_fg,
                }
            } else {
                Look { fg: faded, bg: None, hover_bg: ghost_bg, hover_fg: ghost_fg }
            }
        }
        Control::Format | Control::Compress => hue_look(theme, "amber"),
        Control::KeywordCase => {
            if flags.keyword_lower {
                Look {
                    fg: pick(theme, "amber-700", "amber-300"),
                    bg: Some(with_opacity(tailwind("amber-500"), 0.1)),
                    hover_bg: Some(with_opacity(tailwind("amber-500"), 0.2)),
                    hover_fg: Some(pick(theme, "amber-800", "amber-200")),
                }
            } else {
                Look {
                    fg: with_opacity(pick(theme, "amber-600", "amber-300"), 0.7),
                    bg: None,
                    hover_bg: Some(with_opacity(tailwind("amber-500"), 0.1)),
                    hover_fg: Some(pick(theme, "amber-700", "amber-200")),
                }
            }
        }
        Control::Diagnostics | Control::InsertHints => {
            let (hue, on) = if control == Control::Diagnostics {
                ("emerald", flags.diagnostics_on)
            } else {
                ("sky", flags.hints_on)
            };
            if on {
                Look {
                    fg: pick(theme, &format!("{hue}-600"), &format!("{hue}-300")),
                    bg: Some(with_opacity(tailwind(&format!("{hue}-500")), 0.1)),
                    hover_bg: Some(with_opacity(tailwind(&format!("{hue}-500")), 0.2)),
                    hover_fg: Some(pick(theme, &format!("{hue}-700"), &format!("{hue}-200"))),
                }
            } else {
                Look { fg: faded, bg: None, hover_bg: Some(theme.muted), hover_fg: Some(theme.muted_foreground) }
            }
        }
        Control::RedisShield => {
            if flags.redis_block {
                Look {
                    fg: pick(theme, "orange-600", "orange-300"),
                    bg: Some(if theme.dark {
                        with_opacity(tailwind("orange-900"), 0.3)
                    } else {
                        tailwind("orange-100")
                    }),
                    hover_bg: ghost_bg,
                    hover_fg: ghost_fg,
                }
            } else {
                Look { fg: faded, bg: None, hover_bg: ghost_bg, hover_fg: ghost_fg }
            }
        }
        Control::Save => hue_look(theme, "blue"),
        Control::OpenSql => hue_look(theme, "sky"),
        Control::ImportArchive => hue_look(theme, "cyan"),
        Control::ExPaste => hue_look(theme, "teal"),
        Control::MultiDb => {
            Look { fg: theme.primary, bg: None, hover_bg: Some(with_opacity(theme.primary, 0.1)), hover_fg: None }
        }
        Control::More => {
            Look { fg: theme.muted_foreground, bg: None, hover_bg: ghost_bg, hover_fg: Some(theme.foreground) }
        }
        Control::Tx => {
            if flags.manual {
                Look {
                    fg: pick(theme, "orange-600", "orange-300"),
                    bg: Some(if theme.dark {
                        with_opacity(tailwind("orange-900"), 0.3)
                    } else {
                        tailwind("orange-100")
                    }),
                    hover_bg: ghost_bg,
                    hover_fg: ghost_fg,
                }
            } else {
                Look {
                    fg: with_opacity(pick(theme, "orange-600", "orange-300"), 0.7),
                    bg: None,
                    hover_bg: Some(with_opacity(tailwind("orange-500"), 0.1)),
                    hover_fg: Some(pick(theme, "orange-700", "orange-200")),
                }
            }
        }
        Control::Commit => hue_look(theme, "green"),
        Control::Rollback => hue_look(theme, "red"),
    }
}

/// The toggles `control_look` reads.
#[derive(Clone, Copy, Debug)]
pub struct LookFlags {
    pub run: RunLook,
    pub autotrace_on: bool,
    /// `activeTab.isExplaining`.
    pub explaining: bool,
    pub keyword_lower: bool,
    pub diagnostics_on: bool,
    pub hints_on: bool,
    pub redis_block: bool,
    pub manual: bool,
}

// ---------------------------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------------------------

/// `hexToRgba(color, alpha)` without the alpha: `#rgb`, `#rrggbb`, `rgb()` and `rgba()` give the RGB bytes.
pub fn parse_css_color(color: &str) -> Option<[u8; 3]> {
    let trimmed = crate::connections::js::trim(color);
    let lower = trimmed.to_lowercase();
    if let Some(inner) =
        lower.strip_prefix("rgba(").or_else(|| lower.strip_prefix("rgb(")).and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() < 3 {
            return None;
        }
        let channel = |part: &str| part.parse::<u32>().ok().map(|value| value.min(255) as u8);
        return Some([channel(parts[0])?, channel(parts[1])?, channel(parts[2])?]);
    }
    let hex = trimmed.trim_start_matches('#');
    let expanded: String = if hex.len() == 3 { hex.chars().flat_map(|c| [c, c]).collect() } else { hex.to_string() };
    if expanded.len() != 6 || !expanded.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(&expanded, 16).ok()?;
    Some([(value >> 16) as u8, (value >> 8) as u8, value as u8])
}

fn rgba_of([r, g, b]: [u8; 3], alpha: f32) -> Rgba {
    Rgba { r: r as f32 / 255., g: g as f32 / 255., b: b as f32 / 255., a: alpha }
}

/// The tint of a connection colour: background `color/0.10` and the top line `color/0.18` (`ET:343-350`).
pub fn connection_tint(color: Option<&str>) -> Option<(Rgba, Rgba)> {
    let rgb = parse_css_color(color?)?;
    Some((rgba_of(rgb, 0.1), rgba_of(rgb, 0.18)))
}

/// `formatShortcutDisplay`: strokes joined by `, `, keys by a space on macOS and ` + ` elsewhere.
pub fn shortcut_display(shortcut: &str, mac: bool) -> String {
    if shortcut.is_empty() {
        return "\u{2014}".to_string();
    }
    let separator = if mac { " " } else { " + " };
    shortcut
        .split_whitespace()
        .map(|stroke| shortcut_display_keys(stroke, mac).join(separator))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `formatDatabaseLabel`.
pub fn format_database_label(db_type: Option<&str>, database: &str, default_label: &str, none_label: &str) -> String {
    if db_type == Some("redis") && !database.is_empty() {
        return format!("db{database}");
    }
    if database.is_empty() && db_type.is_some_and(uses_tree_schema_mode) {
        return default_label.to_string();
    }
    if database.is_empty() {
        none_label.to_string()
    } else {
        database.to_string()
    }
}

/// `isDefaultDatabase`.
pub fn is_default_database(config: Option<&ConnectionConfig>, database: &str) -> bool {
    let Some(config) = config else { return false };
    match config.db_type.as_str() {
        "cloudflare-d1" => database == "main",
        "sqlite" => database == normalize_sqlite_namespace(config.database.as_deref(), &config.host),
        _ => {
            config.database.as_deref().is_some_and(|default| !default.is_empty())
                && !database.is_empty()
                && config.database.as_deref() == Some(database)
        }
    }
}

/// The `database-required-shake` keyframes (`ET:847-862`): the horizontal offset in px at progress
/// `t` of the 420 ms animation. Stops are at 12 % steps; `-3`, `3`, `-3`, `3`, `-3`, `3`, then back to 0.
pub fn shake_offset(t: f32) -> f32 {
    const STOPS: [(f32, f32); 9] =
        [(0., 0.), (0.12, -3.), (0.24, 3.), (0.36, -3.), (0.48, 3.), (0.60, -3.), (0.72, 3.), (0.86, 0.), (1., 0.)];
    let t = t.clamp(0., 1.);
    for pair in STOPS.windows(2) {
        let ((t0, x0), (t1, x1)) = (pair[0], pair[1]);
        if t <= t1 {
            return x0 + (x1 - x0) * ((t - t0) / (t1 - t0));
        }
    }
    0.
}

/// Duration of the shake.
pub const SHAKE_DURATION: Duration = Duration::from_millis(420);

// ---------------------------------------------------------------------------------------------
// Backend
// ---------------------------------------------------------------------------------------------

/// What a background schema load returns while the connection is not open yet: the load waits for
/// the connect the tab (or the user) starts, and is not cached as a failure.
pub const SCHEMA_LOAD_NOT_CONNECTED: &str = "The connection is not open yet";

/// What the selects load: the databases of a connection and the schemas of one of its databases.
pub trait ToolbarBackend: Send + Sync + 'static {
    /// `getDatabaseOptions`, after the connection's visibility filters. The connection is opened
    /// first (`ensureConnected`).
    fn database_options(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<Vec<String>, String>>;
    /// `schemaOptionsForConnection(api.listSchemas(...))`: filtered and sorted.
    ///
    /// `connect` is false for the toolbar's own background loads (the `watchEffect` of `ET:304-309`):
    /// they must not start a second connect next to the one the tab's opening runs through the
    /// sidebar tree (Vue shares one in-flight connect per connection; GPUI's tree and
    /// `sidebar::loader::ensure_connected` do not), so a connection that is not open answers
    /// [`SCHEMA_LOAD_NOT_CONNECTED`]. A load the user asks for (the select opened) connects through
    /// `sidebar::loader::ensure_connected`.
    fn schema_options(
        &self,
        config: ConnectionConfig,
        database: String,
        connect: bool,
    ) -> BoxFuture<'static, Result<Vec<String>, String>>;
}

impl ToolbarBackend for Executor {
    fn database_options(&self, config: ConnectionConfig) -> BoxFuture<'static, Result<Vec<String>, String>> {
        let executor = self.clone();
        Box::pin(async move {
            if !crate::sidebar::loader::is_sql_loadable(&config) {
                return Ok(Vec::new());
            }
            let names = executor.list_database_names(&config).await?;
            Ok(database_options_for_connection(names, &config))
        })
    }

    fn schema_options(
        &self,
        config: ConnectionConfig,
        database: String,
        connect: bool,
    ) -> BoxFuture<'static, Result<Vec<String>, String>> {
        let executor = self.clone();
        Box::pin(async move {
            if !connect {
                // The first step of `ensure_connected`, without its connect.
                let (state, id) = (executor.state().clone(), config.id.clone());
                let healthy = crate::connection_dialog::footer::on_runtime(async move {
                    state.check_connection_health(&id).await.is_ok()
                })
                .await
                .unwrap_or(false);
                if !healthy {
                    return Err(SCHEMA_LOAD_NOT_CONNECTED.to_string());
                }
            }
            let key = if database == "_" { "" } else { database.as_str() };
            let names = executor.list_schema_names(&config, key).await?;
            let mut names = filter_schema_names(names, &config, &database, config.show_system_schemas);
            names.sort_by(|a, b| sidebar_collator_cmp(a, b));
            Ok(names)
        })
    }
}

// ---------------------------------------------------------------------------------------------
// The toolbar
// ---------------------------------------------------------------------------------------------

/// What the toolbar asks of its owner (`EditorToolbar.vue` `emit`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolbarEvent {
    /// Run clicked (`toolbarExecute`).
    Run,
    /// Stop clicked while executing (`cancel`).
    Cancel,
    ChangeConnection(String),
    ChangeDatabase(String),
    ChangeSchema(Option<String>),
    /// The catalog select (Doris family): the new catalog and the database that goes with it.
    ChangeCatalog {
        catalog: Option<String>,
        database: String,
    },
    SetDefaultDatabase,
    ClearDefaultDatabase,
    /// The `Tx:` toggle (`update:autoCommit`).
    ToggleAutoCommit,
    Commit,
    Rollback,
    DismissTxnRolledBack,
    /// Save clicked (`emit('saveSql', tabId)`).
    Save,
    /// Format clicked (`emit('formatSql')`).
    Format,
    /// Compress clicked (`emit('compressSql')`).
    Compress,
    /// ExPaste clicked or chosen in More (`emit('pasteSqlInCondition')`).
    ExPaste,
    /// Preview changes clicked or chosen in More (`emit('previewChanges')`, P2.8 Task 8).
    PreviewChanges,
    /// Open SQL clicked or chosen in More (`emit('openSql')`, `toolbar.openSqlFile()`).
    OpenSql,
    /// Explain clicked while idle (`emit('explain')`, `ET:428`).
    Explain,
    /// The Autotrace toggle or its More item (`emit('update:explainMode', ...)`, `ET:447`, `:629`).
    ToggleExplainMode,
}

const TOOLBAR_HEIGHT: f32 = 36.;
const BUTTON: f32 = 24.;
const ICON: f32 = 14.;
/// `px-3`.
const PADDING_X: f32 = 12.;
/// The root's `gap-1`.
const ROW_GAP: f32 = 4.;

/// Bounds the paint pass measured, read by [`EditorToolbar::measure`].
#[derive(Default)]
struct Measured {
    root: Cell<Bounds<Pixels>>,
    left: Cell<Bounds<Pixels>>,
    right: Cell<Bounds<Pixels>>,
    more: Cell<Bounds<Pixels>>,
}

pub struct EditorToolbar {
    backend: Arc<dyn ToolbarBackend>,
    target: QueryTarget,
    connection: Option<ConnectionConfig>,
    state: ToolbarState,
    tier: u8,
    condensed_at: f32,
    expanded: [Option<f32>; 4],
    measured: Rc<Measured>,
    /// `databaseOptions[connection.id]`.
    database_options: HashMap<String, Vec<String>>,
    loading_databases: bool,
    /// `schemaOptions["<connection>:<database key>"]`.
    schema_options: HashMap<String, Vec<String>>,
    loading_schemas: HashSet<String>,
    catalogs: Vec<String>,
    connection_select: Entity<ConnectionTreeSelect>,
    catalog_select: Entity<SearchableSelect>,
    database_select: Entity<SearchableSelect>,
    schema_select: Entity<SearchableSelect>,
    /// `databaseRequiredVisible`: the animation generation while the prompt shows.
    required_prompt: Option<u64>,
    required_generation: u64,
    more_open: bool,
    /// The More menu holds the focus while open, so Escape reaches it (Reka's `DropdownMenu`).
    more_focus: FocusHandle,
    /// Where the focus was before the More menu opened; Escape and a chosen item give it back.
    more_restore: Option<FocusHandle>,
    _subscriptions: Vec<Subscription>,
    _tasks: Vec<gpui_kit::Task<()>>,
}

impl EventEmitter<ToolbarEvent> for EditorToolbar {}

impl EditorToolbar {
    pub fn new(
        backend: Arc<dyn ToolbarBackend>,
        target: QueryTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let empty = t(cx, "grid.noSearchResults");
        let loading = t(cx, "common.loading");
        let connection_select = cx.new(|cx| {
            ConnectionTreeSelect::new(
                t(cx, "editor.selectConnection"),
                t(cx, "editor.searchConnection"),
                empty.clone(),
                window,
                cx,
            )
        });
        let catalog_select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                "toolbar-catalog",
                t(cx, "editor.selectCatalog"),
                t(cx, "editor.searchCatalog"),
                empty.clone(),
                loading.clone(),
                window,
                cx,
            );
            select.set_trigger_icon(Some(IconName::Layers));
            select
        });
        let database_select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                "toolbar-database",
                t(cx, "editor.selectDatabase"),
                t(cx, "editor.searchDatabase"),
                empty.clone(),
                loading.clone(),
                window,
                cx,
            );
            select.set_trigger_icon(Some(IconName::Database));
            select
        });
        let schema_select = cx.new(|cx| {
            let mut select = SearchableSelect::new(
                "toolbar-schema",
                t(cx, "editor.selectSchema"),
                t(cx, "editor.searchSchema"),
                empty,
                loading,
                window,
                cx,
            );
            select.set_trigger_icon(Some(IconName::Layers));
            select
        });
        let subscriptions = vec![
            cx.subscribe(&connection_select, |_, _, event: &ConnectionTreeSelectEvent, cx| {
                if let ConnectionTreeSelectEvent::Selected(id) = event {
                    cx.emit(ToolbarEvent::ChangeConnection(id.clone()));
                }
            }),
            cx.subscribe(&database_select, |this, _, event: &SearchableSelectEvent, cx| match event {
                SearchableSelectEvent::Opened => this.load_databases(cx),
                SearchableSelectEvent::Selected(database) => cx.emit(ToolbarEvent::ChangeDatabase(database.clone())),
                SearchableSelectEvent::Closed => {}
            }),
            cx.subscribe(&schema_select, |this, _, event: &SearchableSelectEvent, cx| match event {
                SearchableSelectEvent::Opened => this.load_schemas(true, cx),
                SearchableSelectEvent::Selected(schema) => {
                    cx.emit(ToolbarEvent::ChangeSchema((!schema.is_empty()).then(|| schema.clone())))
                }
                SearchableSelectEvent::Closed => {}
            }),
            cx.subscribe(&catalog_select, |this, _, event: &SearchableSelectEvent, cx| {
                if let SearchableSelectEvent::Selected(catalog) = event {
                    // `changeCatalog`: the internal catalog is no catalog; the database is kept.
                    cx.emit(ToolbarEvent::ChangeCatalog {
                        catalog: (!catalog.is_empty()).then(|| catalog.clone()),
                        database: this.target.database.clone(),
                    });
                }
            }),
        ];
        let mut toolbar = Self {
            backend,
            target,
            connection: None,
            state: ToolbarState::default(),
            tier: 0,
            condensed_at: 0.,
            expanded: [None; 4],
            measured: Rc::default(),
            database_options: HashMap::new(),
            loading_databases: false,
            schema_options: HashMap::new(),
            loading_schemas: HashSet::new(),
            catalogs: Vec::new(),
            connection_select,
            catalog_select,
            database_select,
            schema_select,
            required_prompt: None,
            required_generation: 0,
            more_open: false,
            more_focus: cx.focus_handle(),
            more_restore: None,
            _subscriptions: subscriptions,
            _tasks: Vec::new(),
        };
        toolbar.sync_children(cx);
        toolbar
    }

    // ---- inputs ------------------------------------------------------------------------------

    pub fn set_target(&mut self, target: QueryTarget, cx: &mut Context<Self>) {
        if self.target == target {
            return;
        }
        // `watch(activeDatabaseValue)`: a database chosen ends the prompt.
        if !target.database.is_empty() {
            self.required_prompt = None;
        }
        self.target = target;
        self.sync_children(cx);
        self.load_schemas(false, cx);
        cx.notify();
    }

    pub fn set_connection(&mut self, connection: Option<ConnectionConfig>, cx: &mut Context<Self>) {
        self.connection = connection;
        self.sync_children(cx);
        self.load_schemas(false, cx);
        cx.notify();
    }

    /// The saved connections and the sidebar layout the connection picker lists.
    pub fn set_connection_list(
        &mut self,
        configs: &[ConnectionConfig],
        layout: Option<&Value>,
        cx: &mut Context<Self>,
    ) {
        let connections = configs
            .iter()
            .map(|config| PickerConnection {
                id: config.id.clone(),
                name: config.name.trim().to_string(),
                icon_type: connection_icon_type(config.db_type.as_str(), config.driver_profile.as_deref()).to_string(),
                production: production_context(Some(config), None).active,
            })
            .collect();
        let layout = SidebarLayout::from_value(layout);
        self.connection_select.update(cx, |select, cx| select.set_connections(connections, layout, cx));
    }

    pub fn set_state(&mut self, state: ToolbarState, cx: &mut Context<Self>) {
        if self.state != state {
            self.state = state;
            cx.notify();
        }
    }

    /// The Doris-family catalogs (`catalogOptions`); the toolbar lists none until a loader exists.
    pub fn set_catalogs(&mut self, catalogs: Vec<String>, cx: &mut Context<Self>) {
        self.catalogs = catalogs;
        self.sync_children(cx);
        cx.notify();
    }

    /// Run was blocked by `requires_database_selection` (`databaseRequiredSignal`): the database
    /// control turns destructive and shakes once.
    pub fn signal_database_required(&mut self, cx: &mut Context<Self>) {
        self.required_generation += 1;
        self.required_prompt = Some(self.required_generation);
        self.sync_children(cx);
        cx.notify();
    }

    // ---- state read by the owner and the tests ------------------------------------------------

    pub fn tier(&self) -> u8 {
        self.tier
    }

    pub fn state(&self) -> &ToolbarState {
        &self.state
    }

    /// The controls of the left group at the current tier.
    pub fn controls(&self) -> Vec<Control> {
        left_controls(self.db_type(), self.tier, &self.state)
    }

    pub fn database_required_prompt(&self) -> bool {
        self.required_prompt.is_some()
    }

    pub fn is_more_open(&self) -> bool {
        self.more_open
    }

    pub fn database_select(&self) -> &Entity<SearchableSelect> {
        &self.database_select
    }

    pub fn schema_select(&self) -> &Entity<SearchableSelect> {
        &self.schema_select
    }

    pub fn connection_select(&self) -> &Entity<ConnectionTreeSelect> {
        &self.connection_select
    }

    /// `toolbarStyle`: the background tint and the top line of the connection colour.
    pub fn tint(&self) -> Option<(Rgba, Rgba)> {
        connection_tint(self.connection.as_ref().and_then(|connection| connection.color.as_deref()))
    }

    fn db_type(&self) -> Option<&str> {
        self.connection.as_ref().map(|connection| connection.db_type.as_str())
    }

    fn production_active(&self) -> bool {
        production_context(self.connection.as_ref(), Some(&self.target.database)).active
    }

    // ---- derived select state (`ET:150-286`) --------------------------------------------------

    fn single_database(&self) -> bool {
        self.db_type().is_some_and(is_single_database)
    }

    fn active_database_options(&self) -> Vec<String> {
        self.connection
            .as_ref()
            .and_then(|connection| self.database_options.get(&connection.id))
            .cloned()
            .unwrap_or_default()
    }

    fn schema_database_key(&self) -> String {
        if !self.target.database.is_empty() {
            self.target.database.clone()
        } else if self.single_database() {
            "_".to_string()
        } else {
            String::new()
        }
    }

    fn schema_key(&self) -> Option<String> {
        self.connection.as_ref().map(|connection| format!("{}:{}", connection.id, self.schema_database_key()))
    }

    /// `schemaSelectorAvailable`.
    pub fn schema_selector_available(&self) -> bool {
        let Some(connection) = &self.connection else { return false };
        is_schema_aware(connection.db_type.as_str())
            && (!self.target.database.is_empty()
                || self.single_database()
                || self.active_database_options().iter().any(String::is_empty))
    }

    fn show_schema_select(&self) -> bool {
        self.schema_selector_available() && self.tier < 3
    }

    fn show_catalog_select(&self) -> bool {
        self.connection.as_ref().is_some_and(catalog_capable) && !self.catalogs.is_empty() && self.tier < 3
    }

    fn show_database_group(&self) -> bool {
        !hides_database_select(self.db_type())
    }

    /// The database select's labels (`databaseDisplayName`).
    fn database_labels(&self, cx: &App) -> Rc<dyn Fn(&str) -> String> {
        let db_type = self.db_type().map(str::to_string);
        let default_label = t(cx, "editor.defaultDatabase").to_string();
        let none_label = t(cx, "editor.noDatabase").to_string();
        Rc::new(move |database| format_database_label(db_type.as_deref(), database, &default_label, &none_label))
    }

    /// Pushes the props of the child selects.
    fn sync_children(&mut self, cx: &mut Context<Self>) {
        let connection_id = self.target.connection_id.clone();
        self.connection_select.update(cx, |select, cx| select.set_value(connection_id, cx));

        let database = self.target.database.clone();
        let mut options = self.active_database_options();
        if options.is_empty() && !database.is_empty() {
            options.push(database.clone());
        }
        let labels = self.database_labels(cx);
        let loading = self.loading_databases;
        let prompt = self.required_prompt.is_some();
        // `showDatabaseProductionBadge`: the database is listed as production (not the whole connection).
        let db_badge = production_context(self.connection.as_ref(), Some(&self.target.database)).reason
            == Some(super::safety::ProductionReason::Database);
        let production_options: HashSet<String> = match &self.connection {
            Some(connection) if !connection.is_production => options
                .iter()
                .filter(|option| {
                    !option.is_empty()
                        && production_context(Some(connection), Some(option.as_str())).reason
                            == Some(super::safety::ProductionReason::Database)
                })
                .cloned()
                .collect(),
            _ => HashSet::new(),
        };
        self.database_select.update(cx, |select, cx| {
            select.set_value(database, cx);
            select.set_options(options, cx);
            select.set_loading(loading, cx);
            select.set_display_name(labels, cx);
            select.set_destructive(prompt, cx);
            select.set_trigger_badge(db_badge, cx);
            select.set_option_badge(Rc::new(move |option| production_options.contains(option)), cx);
        });

        let schema = self.target.schema.clone().unwrap_or_default();
        let schema_options =
            self.schema_key().and_then(|key| self.schema_options.get(&key).cloned()).unwrap_or_default();
        let schema_options =
            if schema_options.is_empty() && !schema.is_empty() { vec![schema.clone()] } else { schema_options };
        let schema_loading = self.schema_key().is_some_and(|key| self.loading_schemas.contains(&key));
        let clearable =
            self.db_type().is_some_and(|db| matches!(db, "oracle" | "dameng" | "gaussdb" | "oceanbase-oracle"));
        self.schema_select.update(cx, |select, cx| {
            select.set_value(schema, cx);
            select.set_options(schema_options, cx);
            select.set_loading(schema_loading, cx);
            select.set_clear_selected_option(clearable);
        });

        let catalog = self.target.catalog.clone().unwrap_or_default();
        let catalogs = self.catalogs.clone();
        self.catalog_select.update(cx, |select, cx| {
            select.set_value(catalog, cx);
            select.set_options(catalogs, cx);
        });
    }

    // ---- loading ------------------------------------------------------------------------------

    /// `loadDatabaseOptions` when the database select opens.
    fn load_databases(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.connection.clone() else { return };
        self.loading_databases = true;
        self.sync_children(cx);
        let future = self.backend.database_options(config.clone());
        let task = cx.spawn(async move |this, cx| {
            let result = future.await;
            let _ = this.update(cx, |this, cx| {
                this.loading_databases = false;
                match result {
                    Ok(options) => {
                        this.database_options.insert(config.id.clone(), options);
                    }
                    Err(error) => eprintln!("DBX_GPUI toolbar-databases-error {error}"),
                }
                this.sync_children(cx);
                this.load_schemas(false, cx);
                cx.notify();
            });
        });
        self._tasks.push(task);
    }

    /// The tab's connection has opened: a background schema load that was waiting for it runs now
    /// (Vue's load awaits the shared in-flight connect instead).
    pub fn connection_opened(&mut self, cx: &mut Context<Self>) {
        self.load_schemas(false, cx);
    }

    /// `loadSchemaOptions(connection.id, schemaDatabaseKey)`. `force` is the select opening: it reloads
    /// and may connect. The background loads (`force == false`) never connect, and skip a key that is
    /// cached. A failed load is cached as an empty list (`useSchemaOptions.ts:52-54`), so it is not
    /// retried, and the connection not reconnected, on every target or tier change; a load that only
    /// found the connection not open yet is not cached.
    fn load_schemas(&mut self, force: bool, cx: &mut Context<Self>) {
        if !self.show_schema_select() {
            return;
        }
        let (Some(config), Some(key)) = (self.connection.clone(), self.schema_key()) else { return };
        let database_key = self.schema_database_key();
        // `if (!database && !isSingleDatabase && !usesTreeSchemaMode) return`.
        if database_key.is_empty() && !self.single_database() && !uses_tree_schema_mode(config.db_type.as_str()) {
            return;
        }
        if self.loading_schemas.contains(&key) || (!force && self.schema_options.contains_key(&key)) {
            return;
        }
        self.loading_schemas.insert(key.clone());
        self.sync_children(cx);
        let future = self.backend.schema_options(config, database_key, force);
        let task = cx.spawn(async move |this, cx| {
            let result = future.await;
            let _ = this.update(cx, |this, cx| {
                this.loading_schemas.remove(&key);
                match result {
                    Ok(options) => {
                        this.schema_options.insert(key, options);
                    }
                    // The select was opened while this load ran (its own load was skipped): load
                    // for it now, connecting as an open select does.
                    Err(error) if error == SCHEMA_LOAD_NOT_CONNECTED => {
                        if this.schema_select.read(cx).is_open() {
                            this.load_schemas(true, cx);
                        }
                    }
                    Err(error) => {
                        eprintln!("DBX_GPUI toolbar-schemas-error {error}");
                        this.schema_options.insert(key, Vec::new());
                    }
                }
                this.sync_children(cx);
                cx.notify();
            });
        });
        self._tasks.push(task);
    }

    // ---- measuring ----------------------------------------------------------------------------

    /// `measureToolbarTier`: runs after every paint with the bounds that paint measured.
    fn measure(&mut self, cx: &mut Context<Self>) {
        let root = self.measured.root.get();
        // Design px (R1): measured widths over the UI scale, against the design constants.
        let s = rem_scale(cx);
        let available = f32::from(root.size.width) / s;
        if available <= 0. {
            return;
        }
        let left = f32::from(self.measured.left.get().size.width) / s;
        let right = f32::from(self.measured.right.get().size.width) / s;

        // `scrollWidth` is never less than `clientWidth`.
        let content = (PADDING_X * 2. + left + ROW_GAP * 2. + right).max(available);
        let next = toolbar_tier(self.tier, available, content, self.condensed_at, &self.expanded);
        if next == self.tier {
            return;
        }
        if next > self.tier {
            let current = self.tier as usize;
            self.expanded[current] = Some(self.expanded[current].map_or(content, |known| known.max(content)));
            self.condensed_at = available;
        }
        self.tier = next;
        if self.tier < 1 {
            self.more_open = false;
            self.more_restore = None;
        }
        self.load_schemas(false, cx);
        cx.notify();
    }

    // ---- actions ------------------------------------------------------------------------------

    fn run_clicked(&mut self, cx: &mut Context<Self>) {
        if !control_enabled(Control::Run, &self.state) {
            return;
        }
        cx.emit(if self.state.executing { ToolbarEvent::Cancel } else { ToolbarEvent::Run });
    }

    fn toggle_more(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.more_open {
            self.close_more(true, window, cx);
            return;
        }
        self.more_open = true;
        self.more_restore = window.focused(cx);
        window.focus(&self.more_focus, cx);
        cx.notify();
    }

    /// Closes the More menu; `restore_focus` puts the focus back where it was (Escape, an item).
    fn close_more(&mut self, restore_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.more_open = false;
        if let Some(handle) = self.more_restore.take().filter(|_| restore_focus) {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// `activeTab.isExplaining ? emit('cancel') : emit('explain')` (`ET:428`).
    fn explain_clicked(&mut self, cx: &mut Context<Self>) {
        if !control_enabled(Control::Explain, &self.state) {
            return;
        }
        cx.emit(if self.state.explaining { ToolbarEvent::Cancel } else { ToolbarEvent::Explain });
    }

    fn more_action(&mut self, action: MoreAction, window: &mut Window, cx: &mut Context<Self>) {
        if action == MoreAction::ToggleExplainMode {
            cx.emit(ToolbarEvent::ToggleExplainMode);
            cx.notify();
            return;
        }
        if action == MoreAction::Diagnostics {
            toggle_semantic_diagnostics(cx);
            cx.notify();
            return;
        }
        if action == MoreAction::InsertHints {
            toggle_insert_value_hints(cx);
            cx.notify();
            return;
        }
        self.close_more(true, window, cx);
        cx.emit(match action {
            MoreAction::Format => ToolbarEvent::Format,
            MoreAction::Compress => ToolbarEvent::Compress,
            MoreAction::KeywordCase => {
                toggle_keyword_case(cx);
                cx.notify();
                return;
            }
            MoreAction::ClearDatabase => ToolbarEvent::ChangeDatabase(String::new()),
            MoreAction::SetDefaultDatabase => ToolbarEvent::SetDefaultDatabase,
            MoreAction::ClearDefaultDatabase => ToolbarEvent::ClearDefaultDatabase,
            MoreAction::OpenSql => ToolbarEvent::OpenSql,
            MoreAction::ExPaste => ToolbarEvent::ExPaste,
            MoreAction::PreviewChanges => ToolbarEvent::PreviewChanges,
            MoreAction::Diagnostics | MoreAction::InsertHints | MoreAction::ToggleExplainMode => return,
        });
        cx.notify();
    }

    /// The More menu's entries now (a test seam and the renderer's source).
    pub fn more_entry_ids(&self, cx: &App) -> Vec<&'static str> {
        self.more_entries(cx).iter().map(|entry| entry.id).collect()
    }

    /// The checkbox state of More item `id`: `None` when it has no checkbox or is not listed (a test
    /// seam).
    pub fn more_entry_checked(&self, id: &str, cx: &App) -> Option<bool> {
        self.more_entries(cx).iter().find(|entry| entry.id == id).and_then(|entry| entry.checked)
    }

    fn more_entries(&self, cx: &App) -> Vec<MoreEntry> {
        let setting_bool = |key: &str, default: bool| {
            cx.try_global::<EditorSettingsView>()
                .and_then(|view| view.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(default)
        };
        let keyword_lower = cx
            .try_global::<EditorSettingsView>()
            .and_then(|view| view.get("sqlFormatter"))
            .and_then(|formatter| formatter.get("keywordCase"))
            .and_then(Value::as_str)
            == Some("lower");
        let ctx = MoreContext {
            db_type: self.db_type(),
            tier: self.tier,
            state: &self.state,
            has_connection: self.connection.is_some(),
            database: &self.target.database,
            catalog: self.target.catalog.is_some(),
            default_database: is_default_database(self.connection.as_ref(), &self.target.database),
            keyword_lower,
            diagnostics_enabled: setting_bool("sqlSemanticDiagnosticsEnabled", false),
            hints_enabled: setting_bool("showInsertValueHints", true),
            autotrace_on: crate::explain::state::explain_mode(cx) == crate::explain::state::ExplainMode::Autotrace,
        };
        more_entries(&ctx, &|key| t(cx, key))
    }

    fn look_flags(&self, cx: &App) -> LookFlags {
        let setting_bool = |key: &str, default: bool| {
            cx.try_global::<EditorSettingsView>()
                .and_then(|view| view.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(default)
        };
        let keyword_lower = cx
            .try_global::<EditorSettingsView>()
            .and_then(|view| view.get("sqlFormatter"))
            .and_then(|formatter| formatter.get("keywordCase"))
            .and_then(Value::as_str)
            == Some("lower");
        LookFlags {
            run: run_look(&self.state, self.production_active()),
            autotrace_on: crate::explain::state::explain_mode(cx) == crate::explain::state::ExplainMode::Autotrace,
            explaining: self.state.explaining,
            keyword_lower,
            diagnostics_on: setting_bool("sqlSemanticDiagnosticsEnabled", false),
            hints_on: setting_bool("showInsertValueHints", true),
            redis_block: crate::redis::shield::shield_on(cx),
            manual: self.state.manual_transaction(),
        }
    }

    fn is_mac(cx: &App) -> bool {
        cx.try_global::<EditorSettingsView>().map_or(Platform::current(), |view| view.platform()) == Platform::Mac
    }

    /// The Run tooltip text (`ET:410`).
    fn run_tooltip(&self, cx: &App) -> SharedString {
        if self.state.executing {
            return t(cx, "toolbar.stopQuery");
        }
        let shortcut = cx
            .try_global::<EditorSettingsView>()
            .and_then(|view| view.shortcut("executeSql"))
            .unwrap_or_else(|| "Mod+Enter".to_string());
        t_args(cx, "toolbar.executeShortcut", &[("shortcut", &shortcut_display(&shortcut, Self::is_mac(cx)))])
    }
}

// ---------------------------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------------------------

fn glyph(icon: IconName, color: Rgba) -> impl IntoElement {
    svg().path(icon.path()).size(ds(ICON)).flex_shrink_0().text_color(color)
}

fn spinner(id: &'static str, color: Rgba) -> impl IntoElement {
    svg().path(IconName::LoaderCircle.path()).size(ds(ICON)).flex_shrink_0().text_color(color).with_animation(
        id,
        Animation::new(Duration::from_secs(1)).repeat(),
        |svg, delta| svg.with_transformation(Transformation::rotate(gpui_kit::percentage(delta))),
    )
}

/// `DropdownMenuContent` surface (`cn-menu-translucent`).
fn dropdown_surface(theme: &DbxTheme, cx: &App) -> Div {
    let (background, border) = if theme.dark {
        (gpui_kit::rgb(0x171717), gpui_kit::rgba(0xffffff1f))
    } else {
        (gpui_kit::rgb(0xffffff), gpui_kit::rgba(0x0000001a))
    };
    v_flex()
        .min_w(ds(224.))
        .p_1()
        .rounded(theme.radius_md)
        .bg(background)
        .border_1()
        .border_color(border)
        .text_color(theme.popover_foreground)
        .shadow(shadow_md(cx))
}

impl EditorToolbar {
    /// One 24 x 24 ghost icon button. A disabled one has no handler and no tooltip.
    #[allow(clippy::too_many_arguments)]
    fn button_at(
        &self,
        selector: &'static str,
        width: f32,
        content: impl IntoElement,
        look: Look,
        enabled: bool,
        tooltip: Option<SharedString>,
        theme: &DbxTheme,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (hover_bg, hover_fg) = (look.hover_bg, look.hover_fg);
        let button = h_flex()
            .id(selector)
            .debug_selector(move || selector.to_string())
            .w(ds(width))
            .h(ds(BUTTON))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(theme.radius_md)
            .text_color(look.fg)
            .when_some(look.bg, |button, bg| button.bg(bg))
            .when(!enabled, |button| button.opacity(0.5))
            .when(enabled, |button| {
                button
                    .cursor_pointer()
                    .hover(move |style| {
                        let style = match hover_bg {
                            Some(bg) => style.bg(bg),
                            None => style,
                        };
                        match hover_fg {
                            Some(fg) => style.text_color(fg),
                            None => style,
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
            })
            .child(content);
        let tooltip_text = tooltip.filter(|_| enabled);
        match tooltip_text {
            Some(text) => with_tooltip(button, true, text).into_any_element(),
            None => button.into_any_element(),
        }
    }

    /// A 24 x 24 button for `control`.
    #[allow(clippy::too_many_arguments)]
    fn button(
        &self,
        control: Control,
        content: impl IntoElement,
        look: Look,
        enabled: bool,
        tooltip: Option<SharedString>,
        theme: &DbxTheme,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.button_at(control.selector(), BUTTON, content, look, enabled, tooltip, theme, on_click, cx)
    }

    /// A control that exists but waits for a later plan: drawn in place, disabled.
    fn later_button(
        &self,
        control: Control,
        content: impl IntoElement,
        look: Look,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.button(control, content, look, false, None, theme, |_, _, _| {}, cx)
    }

    fn render_left(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let flags = self.look_flags(cx);
        let controls = self.controls();
        let mut children: Vec<AnyElement> = Vec::new();
        let mut group: Vec<AnyElement> = Vec::new();
        let transaction_start = controls.iter().position(|control| *control == Control::Tx);
        for (index, control) in controls.iter().copied().enumerate() {
            let look = control_look(control, theme, &flags);
            let element = match control {
                Control::Run => {
                    let enabled = control_enabled(Control::Run, &self.state);
                    let content: AnyElement = match flags.run {
                        RunLook::Cancelling => div()
                            .debug_selector(|| "toolbar-run-spinner".into())
                            .child(spinner("toolbar-run-spinner", look.fg))
                            .into_any_element(),
                        // `Square` with `fill-current`: the glyph's 18 x 18 body plus its 2 px stroke.
                        RunLook::Executing => div()
                            .debug_selector(|| "toolbar-run-stop".into())
                            .size(ds(ICON * 20. / 24.))
                            .rounded(ds(ICON * 3. / 24.))
                            .bg(look.fg)
                            .into_any_element(),
                        _ => div()
                            .debug_selector(|| "toolbar-run-play".into())
                            .child(glyph(IconName::Play, look.fg))
                            .into_any_element(),
                    };
                    let tooltip = self.run_tooltip(cx);
                    self.button(
                        control,
                        content,
                        look,
                        enabled,
                        Some(tooltip),
                        theme,
                        |this, _, cx| this.run_clicked(cx),
                        cx,
                    )
                }
                Control::Preview => self.button(
                    control,
                    glyph(IconName::Eye, look.fg),
                    look,
                    control_enabled(control, &self.state),
                    Some(t(cx, "editor.previewChanges")),
                    theme,
                    |_, _, cx| cx.emit(ToolbarEvent::PreviewChanges),
                    cx,
                ),
                Control::Explain => {
                    let enabled = control_enabled(Control::Explain, &self.state);
                    let (content, tooltip): (AnyElement, SharedString) = if self.state.explaining {
                        // `Square` with `fill-current`, as the Run button's Stop.
                        (
                            div()
                                .debug_selector(|| "toolbar-explain-stop".into())
                                .size(ds(ICON * 20. / 24.))
                                .rounded(ds(ICON * 3. / 24.))
                                .bg(look.fg)
                                .into_any_element(),
                            t(cx, "toolbar.stopExplain"),
                        )
                    } else {
                        (
                            div()
                                .debug_selector(|| "toolbar-explain-glyph".into())
                                .child(glyph(IconName::GitBranch, look.fg))
                                .into_any_element(),
                            t(cx, "toolbar.explainPlan"),
                        )
                    };
                    self.button(
                        control,
                        content,
                        look,
                        enabled,
                        Some(tooltip),
                        theme,
                        |this, _, cx| this.explain_clicked(cx),
                        cx,
                    )
                }
                Control::Autotrace => {
                    // `explainAnalyzeTooltip` (`ET:222-227`); the toggle is disabled while executing (`ET:444`).
                    let tooltip = t(cx, explain_analyze_key(self.db_type()));
                    self.button(
                        control,
                        div().text_size(ds(9.)).font_weight(FontWeight::BOLD).child("A"),
                        look,
                        control_enabled(Control::Autotrace, &self.state),
                        Some(tooltip),
                        theme,
                        |_, _, cx| cx.emit(ToolbarEvent::ToggleExplainMode),
                        cx,
                    )
                }
                Control::Format => self.button(
                    control,
                    glyph(IconName::TextAlignStart, look.fg),
                    look,
                    control_enabled(control, &self.state),
                    Some(t(cx, "toolbar.formatSql")),
                    theme,
                    |_, _, cx| cx.emit(ToolbarEvent::Format),
                    cx,
                ),
                Control::Compress => self.button(
                    control,
                    glyph(IconName::Minimize2, look.fg),
                    look,
                    control_enabled(control, &self.state),
                    Some(t(cx, "toolbar.compressSql")),
                    theme,
                    |_, _, cx| cx.emit(ToolbarEvent::Compress),
                    cx,
                ),
                Control::KeywordCase => self.button(
                    control,
                    div()
                        .font_family("Menlo")
                        .text_size(ds(14.))
                        .line_height(ds(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if flags.keyword_lower { "a" } else { "A" }),
                    look,
                    true,
                    Some(t(
                        cx,
                        if flags.keyword_lower { "toolbar.keywordCaseUpper" } else { "toolbar.keywordCaseLower" },
                    )),
                    theme,
                    |_, _, cx| {
                        toggle_keyword_case(cx);
                        cx.notify();
                    },
                    cx,
                ),
                Control::Diagnostics => {
                    // `sqlSemanticDiagnosticsToggleTooltip` (`ET:232`).
                    let tooltip = t(
                        cx,
                        if flags.diagnostics_on {
                            "toolbar.sqlSemanticDiagnosticsToggleOn"
                        } else {
                            "toolbar.sqlSemanticDiagnosticsToggleOff"
                        },
                    );
                    self.button(
                        control,
                        glyph(IconName::SpellCheck2, look.fg),
                        look,
                        true,
                        Some(tooltip),
                        theme,
                        |_, _, cx| {
                            toggle_semantic_diagnostics(cx);
                            cx.notify();
                        },
                        cx,
                    )
                }
                Control::InsertHints => {
                    // `insertValueHintsToggleTooltip` (`ET:243`).
                    let tooltip = t(
                        cx,
                        if flags.hints_on {
                            "toolbar.insertValueHintsToggleOn"
                        } else {
                            "toolbar.insertValueHintsToggleOff"
                        },
                    );
                    self.button(
                        control,
                        glyph(IconName::BetweenVerticalStart, look.fg),
                        look,
                        true,
                        Some(tooltip),
                        theme,
                        |_, _, cx| {
                            toggle_insert_value_hints(cx);
                            cx.notify();
                        },
                        cx,
                    )
                }
                Control::RedisShield => {
                    // `ET:516-528`: a ghost button that flips the window-wide shield.
                    let tooltip = t(cx, "toolbar.blockDangerousRedisCommands");
                    self.button(
                        control,
                        glyph(IconName::Shield, look.fg),
                        look,
                        true,
                        Some(tooltip),
                        theme,
                        |_, _, cx| {
                            crate::redis::shield::toggle_shield(cx);
                            cx.notify();
                        },
                        cx,
                    )
                }
                Control::Save => {
                    let enabled = control_enabled(Control::Save, &self.state);
                    let tooltip =
                        t(cx, if self.state.external_file { "toolbar.saveSqlFile" } else { "toolbar.saveSql" });
                    self.button(
                        control,
                        glyph(IconName::Save, look.fg),
                        look,
                        enabled,
                        Some(tooltip),
                        theme,
                        |_, _, cx| cx.emit(ToolbarEvent::Save),
                        cx,
                    )
                }
                Control::OpenSql => {
                    let tooltip = t(cx, "toolbar.openSql");
                    self.button(
                        control,
                        glyph(IconName::FolderOpen, look.fg),
                        look,
                        true,
                        Some(tooltip),
                        theme,
                        |_, _, cx| cx.emit(ToolbarEvent::OpenSql),
                        cx,
                    )
                }
                Control::ImportArchive => {
                    self.later_button(control, glyph(IconName::Download, look.fg), look, theme, cx)
                }
                Control::ExPaste => {
                    // `showPasteSqlButton`: a teal ghost button that is never disabled.
                    let tooltip = t(cx, "toolbar.exPasteSqlInCondition");
                    self.button(
                        control,
                        glyph(IconName::ClipboardPaste, look.fg),
                        look,
                        true,
                        Some(tooltip),
                        theme,
                        |_, _, cx| cx.emit(ToolbarEvent::ExPaste),
                        cx,
                    )
                }
                Control::MultiDb => self.later_button(control, glyph(IconName::CirclePlay, look.fg), look, theme, cx),
                Control::More => {
                    let cell = self.measured.clone();
                    let button = self.button(
                        control,
                        glyph(IconName::Ellipsis, look.fg),
                        look,
                        true,
                        None,
                        theme,
                        |this, window, cx| this.toggle_more(window, cx),
                        cx,
                    );
                    div()
                        .relative()
                        .flex_shrink_0()
                        .child(button)
                        .child(
                            canvas(move |bounds, _, _| cell.more.set(bounds), |_, _, _, _| {}).absolute().size_full(),
                        )
                        .into_any_element()
                }
                Control::Tx => {
                    let enabled = control_enabled(Control::Tx, &self.state);
                    let manual = self.state.manual_transaction();
                    let tooltip = t(cx, if manual { "toolbar.manualTransaction" } else { "toolbar.autoCommit" });
                    let badge = div()
                        .debug_selector(|| "toolbar-tx-badge".into())
                        .flex()
                        .items_center()
                        .justify_center()
                        .h(ds(12.))
                        .min_w(ds(12.))
                        .px(ds(1.))
                        .rounded(ds(3.))
                        .border_1()
                        .border_color(look.fg)
                        .text_size(ds(8.))
                        .line_height(ds(8.))
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .child(if manual { "M" } else { "A" });
                    let content = h_flex()
                        .items_center()
                        .gap(ds(1.))
                        .child(div().text_size(ds(11.)).line_height(ds(11.)).font_weight(FontWeight::BOLD).child("Tx:"))
                        .child(badge);
                    // `h-6 w-8 px-1`.
                    self.button_at(
                        Control::Tx.selector(),
                        32.,
                        content,
                        look,
                        enabled,
                        Some(tooltip),
                        theme,
                        |_, _, cx| cx.emit(ToolbarEvent::ToggleAutoCommit),
                        cx,
                    )
                }
                Control::Commit => {
                    let enabled = control_enabled(control, &self.state);
                    let tooltip = t(cx, "toolbar.commit");
                    self.button(
                        control,
                        glyph(IconName::Check, look.fg),
                        look,
                        enabled,
                        Some(tooltip),
                        theme,
                        |_, _, cx| cx.emit(ToolbarEvent::Commit),
                        cx,
                    )
                }
                Control::Rollback => {
                    let enabled = control_enabled(control, &self.state);
                    let tooltip = t(cx, "toolbar.rollback");
                    self.button(
                        control,
                        glyph(IconName::RotateCcw, look.fg),
                        look,
                        enabled,
                        Some(tooltip),
                        theme,
                        |_, _, cx| cx.emit(ToolbarEvent::Rollback),
                        cx,
                    )
                }
            };
            if transaction_start.is_some_and(|start| index >= start) {
                group.push(element);
            } else {
                children.push(element);
            }
        }
        let cell = self.measured.clone();
        let mut left = h_flex()
            .relative()
            .flex_shrink_0()
            .items_center()
            .gap(ds(2.))
            .child(canvas(move |bounds, _, _| cell.left.set(bounds), |_, _, _, _| {}).absolute().size_full())
            .children(children);
        if !group.is_empty() {
            // `ml-1 border-l border-border/60 pl-1 gap-0.5`.
            left = left.child(
                h_flex()
                    .debug_selector(|| "toolbar-tx-group".into())
                    .ml_1()
                    .pl_1()
                    .items_center()
                    .gap(ds(2.))
                    .border_l_1()
                    .border_color(with_opacity(theme.border, 0.6))
                    .children(group),
            );
        }
        left
    }

    fn render_right(&mut self, theme: &DbxTheme, cx: &mut Context<Self>) -> Div {
        let colour_bar =
            self.connection.as_ref().and_then(|connection| connection.color.as_deref()).and_then(parse_css_color).map(
                |rgb| {
                    div()
                        .debug_selector(|| "toolbar-connection-color".into())
                        .w(ds(4.))
                        .h(ds(16.))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(rgba_of(rgb, 1.))
                },
            );
        let connection_group =
            h_flex().min_w_0().items_center().gap_1().children(colour_bar).child(self.connection_select.clone());

        let catalog = self
            .show_catalog_select()
            .then(|| h_flex().min_w_0().items_center().gap_1().child(self.catalog_select.clone()));

        let database = (self.show_database_group()).then(|| {
            let helpers = self.tier < 2 && !self.target.database.is_empty();
            let clear = (helpers && !self.single_database()).then(|| {
                let look = Look {
                    fg: theme.muted_foreground,
                    bg: None,
                    hover_bg: ghost_hover(theme).0,
                    hover_fg: Some(theme.foreground),
                };
                let tooltip = t(cx, "editor.clearDatabase");
                self.button_at(
                    "toolbar-clear-database",
                    BUTTON,
                    glyph(IconName::X, look.fg),
                    look,
                    true,
                    Some(tooltip),
                    theme,
                    |_, _, cx| cx.emit(ToolbarEvent::ChangeDatabase(String::new())),
                    cx,
                )
            });
            let default_button = (helpers && self.target.catalog.is_none()).then(|| {
                let is_default = is_default_database(self.connection.as_ref(), &self.target.database);
                let hover = ghost_hover(theme);
                h_flex()
                    .id("toolbar-default-database")
                    .debug_selector(|| "toolbar-default-database".into())
                    .h(ds(BUTTON))
                    .flex_shrink_0()
                    .items_center()
                    .gap(ds(4.))
                    .px_2()
                    .rounded(theme.radius_md)
                    .text_size(ds(11.))
                    .line_height(ds(16.))
                    .cursor_pointer()
                    .hover(move |style| {
                        let style = style.bg(hover.0.unwrap_or(theme.muted));
                        style.text_color(hover.1.unwrap_or(theme.foreground))
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(if is_default {
                            ToolbarEvent::ClearDefaultDatabase
                        } else {
                            ToolbarEvent::SetDefaultDatabase
                        })
                    }))
                    .when(is_default, |button| button.child(glyph_sized(IconName::Check, 12., theme.muted_foreground)))
                    .child(t(cx, if is_default { "editor.defaultDatabase" } else { "editor.setDefaultDatabase" }))
            });
            let group = h_flex()
                .debug_selector(|| "toolbar-database-group".into())
                .relative()
                .items_center()
                .gap_1()
                .when(self.required_prompt.is_some(), |group| group.text_color(theme.destructive))
                .child(self.database_select.clone())
                .children(clear)
                .children(default_button);
            match self.required_prompt {
                Some(generation) => group
                    .with_animation(
                        gpui_kit::ElementId::from(SharedString::from(format!("database-required-{generation}"))),
                        Animation::new(SHAKE_DURATION),
                        |group, delta| group.left(ds(shake_offset(delta))),
                    )
                    .into_any_element(),
                None => group.into_any_element(),
            }
        });

        let schema = self
            .show_schema_select()
            .then(|| h_flex().min_w_0().items_center().gap_1().child(self.schema_select.clone()));

        let cell = self.measured.clone();
        h_flex()
            .relative()
            .min_w_0()
            .items_center()
            .gap_2()
            .flex_shrink_0()
            .child(canvas(move |bounds, _, _| cell.right.set(bounds), |_, _, _, _| {}).absolute().size_full())
            .child(connection_group)
            .children(catalog)
            .children(database)
            .children(schema)
    }

    fn render_more_menu(
        &mut self,
        window: &mut Window,
        theme: &DbxTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if !self.more_open || self.tier < 1 {
            return None;
        }
        let anchor = self.measured.more.get();
        let viewport = window.viewport_size();
        let accent = theme.accent;
        let accent_fg = theme.accent_foreground;
        let rows = self.more_entries(cx).into_iter().map(|entry| {
            let id = entry.id;
            let tint = theme.popover_foreground;
            let leading: AnyElement = match (entry.icon, entry.glyph) {
                (Some(icon), _) => glyph(icon, tint).into_any_element(),
                (None, Some(text)) => div()
                    .size(ds(ICON))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .font_family("Menlo")
                    .text_size(ds(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(text)
                    .into_any_element(),
                (None, None) => div().size(px(0.)).into_any_element(),
            };
            let action = entry.action;
            let disabled = entry.disabled;
            h_flex()
                .id(SharedString::from(format!("toolbar-more-item-{id}")))
                .debug_selector(move || format!("toolbar-more-item-{id}"))
                .w_full()
                .items_center()
                .gap(ds(6.))
                .px(ds(6.))
                .py_1()
                .rounded(theme.radius_md)
                .text_size(ds(14.))
                .line_height(ds(20.))
                .when(disabled, |row| row.opacity(0.5))
                .when(!disabled, |row| {
                    row.cursor_pointer().hover(move |style| style.bg(accent).text_color(accent_fg)).on_click(
                        cx.listener(move |this, _, window, cx| {
                            if let Some(action) = action {
                                this.more_action(action, window, cx);
                            }
                        }),
                    )
                })
                .child(leading)
                .child(div().flex_1().whitespace_nowrap().child(entry.label))
                .when(entry.checked == Some(true), |row| row.child(glyph(IconName::Check, tint)))
        });
        Some(
            deferred(
                anchored().position(point(px(0.), px(0.))).child(
                    div()
                        .id("toolbar-more-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.close_more(false, window, cx)),
                        )
                        .child(
                            dropdown_surface(theme, cx)
                                .id("toolbar-more-menu")
                                .debug_selector(|| "editor-toolbar-more-menu".into())
                                .track_focus(&self.more_focus)
                                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                                    if event.keystroke.key == "escape" {
                                        this.close_more(true, window, cx);
                                        cx.stop_propagation();
                                    }
                                }))
                                .absolute()
                                .left(anchor.origin.x)
                                .top(anchor.bottom() + ds_px(4., window))
                                .max_w(viewport.width - ds_px(16., window))
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .children(rows),
                        ),
                ),
            )
            .with_priority(1),
        )
    }

    fn render_banner(&self, theme: &DbxTheme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.state.txn_auto_rolled_back {
            return None;
        }
        let amber = tailwind("amber-500");
        let text = pick(theme, "amber-700", "amber-300");
        Some(
            h_flex()
                .id("toolbar-txn-banner")
                .debug_selector(|| "toolbar-txn-banner".into())
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .text_size(ds(12.))
                .line_height(ds(16.))
                .bg(with_opacity(amber, 0.1))
                .text_color(text)
                .border_b_1()
                .border_color(with_opacity(amber, 0.2))
                .child(glyph(IconName::TriangleAlert, text))
                .child(t(cx, "toolbar.txnAutoRolledBack"))
                .child(
                    h_flex()
                        .id("toolbar-txn-banner-dismiss")
                        .debug_selector(|| "toolbar-txn-banner-dismiss".into())
                        .ml_auto()
                        .size(ds(20.))
                        .items_center()
                        .justify_center()
                        .rounded(theme.radius_md)
                        .cursor_pointer()
                        .hover({
                            let hover = ghost_hover(theme);
                            move |style| {
                                style.bg(hover.0.unwrap_or(theme.muted)).text_color(hover.1.unwrap_or(theme.foreground))
                            }
                        })
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ToolbarEvent::DismissTxnRolledBack)))
                        .child(glyph_sized(IconName::X, 12., text)),
                ),
        )
    }
}
fn glyph_sized(icon: IconName, size: f32, color: Rgba) -> impl IntoElement {
    svg().path(icon.path()).size(ds(size)).flex_shrink_0().text_color(color)
}

impl gpui_kit::Render for EditorToolbar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let tint = self.tint();
        let background = tint.map_or(theme.editor_toolbar, |(background, _)| background);
        let root_cell = self.measured.clone();
        let entity = cx.entity().downgrade();
        let left = self.render_left(&theme, cx);
        let right = self.render_right(&theme, cx);
        let more_menu = self.render_more_menu(window, &theme, cx);
        let banner = self.render_banner(&theme, cx);

        let row = h_flex()
            .id("editor-toolbar")
            .debug_selector(|| "editor-toolbar".into())
            .relative()
            .h(ds(TOOLBAR_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .px_3()
            .overflow_hidden()
            .border_b_1()
            .border_color(theme.border)
            .bg(background)
            .text_size(ds(12.))
            .line_height(ds(16.))
            .text_color(theme.muted_foreground)
            .child(
                canvas(
                    move |bounds, _, _| root_cell.root.set(bounds),
                    move |_, _, window, cx| {
                        // `ResizeObserver` plus the tier watchers: measure once this paint is done.
                        let entity = entity.clone();
                        window.defer(cx, move |_, cx| {
                            entity.update(cx, |this, cx| this.measure(cx)).ok();
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            // `inset 0 1px 0 color/0.18`.
            .children(tint.map(|(_, line)| {
                div()
                    .debug_selector(|| "toolbar-tint-line".into())
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(ds(1.))
                    .bg(line)
            }))
            .child(left)
            .child(div().flex_1().min_w_0())
            .child(right)
            .children(more_menu);

        v_flex().w_full().flex_shrink_0().child(row).children(banner)
    }
}

#[cfg(test)]
mod tests;
