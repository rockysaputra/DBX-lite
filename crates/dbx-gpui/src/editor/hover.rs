//! The editor's hover tooltip: `hoverTooltip(resolveSqlHoverTooltip)` (QE:3058, 6491) and its DOM
//! (`createHoverDom`, QE:2938-3056) (P2.8 Task 7b). The DDL it shows is built by [`super::hover_sql`]
//! (`lib/editor/hoverTableSql.ts`, `sqlHoverSearch.ts`, `sqlHoverLayout.ts`).
//!
//! - **Trigger.** gpui-base asks its `HoverProvider` when the pointer has rested on a position for
//!   150 ms; [`SqlHoverProvider`] only forwards that offset (it answers "no hover" so gpui-component's
//!   own markdown popover never shows) and the editor resolves it.
//! - **Table or view** (with `showTableDdlHoverPreview` on, and the name not a row source of the
//!   statement): the backend's display DDL, off the foreground thread; tables are realigned
//!   (`reformatHoverDdl`), views go through the display formatter; the aligned-DDL builder
//!   (`buildHoverTableSql`) is the fallback when the backend has no DDL. A search box filters the
//!   already loaded text, and a copy button puts the DDL on the clipboard without the alignment padding.
//! - **Column** of a table the statement reads: its type, the table and its comment.
//! - **Staleness** (Ruling R4): every request has a generation; an edit, a blur, another hover or
//!   a metadata source change drops the answers still in flight.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use dbx_core::connection::AppState;
use dbx_core::models::connection::DatabaseType;
use gpui_kit::component::input::{HoverProvider, Input, InputEvent, InputState};
use gpui_kit::component::{Rope, RopeExt};
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, px, AnyElement, App, Bounds, ClipboardItem, Context, Entity,
    EntityInputHandler, FontWeight, HighlightStyle, Hsla, MouseButton, MouseMoveEvent, Pixels, ScrollHandle,
    SharedString, StyledText, Subscription, Task, WeakEntity, Window,
};
use serde_json::Value;

use super::hover_sql::{
    build_hover_table_sql, ddl_for_hover_preview, find_hover_search_matches, identifier_range_at, match_table,
    normalize_aligned_sql_whitespace, object_hover_detail, omit_ddl_identifier_quotes, quote_qualified_name,
    reformat_hover_ddl, split_qualified_identifier, table_matches_scope, HoverColumn, HoverIndex, HoverObjectKind,
    HoverScope,
};
use super::insert_hints::MetadataSource;
use super::SqlEditor;
use crate::i18n::t;
use crate::settings::editor::EditorSettingsView;
use crate::sql::completion::popup::utf16_ranges_to_bytes;
use crate::sql::completion::{behavior_dialect, Column, Table};
use crate::sql::semantic::build_model;
use crate::sql::semantic::references::resolve_navigation_target;
use crate::sql::tokens::{tokenize, TokenKind, TokenizeOptions};
use crate::theme::DbxTheme;
use crate::workspace::metrics::{ds, ds_px};

/// `MAX_COMPLETION_TABLES`.
const MAX_LOOKUP_TABLES: usize = 100;
/// `sqlStructureHoverContent`'s `maxHeight`.
const CONTENT_MAX_HEIGHT: f32 = 480.;
/// The tooltip's `maxWidth` and share of the window.
const MAX_WIDTH: f32 = 900.;

/// Forwards "the pointer rested on `offset`" to the editor.
pub(super) struct SqlHoverProvider {
    pub editor: WeakEntity<SqlEditor>,
}

impl HoverProvider for SqlHoverProvider {
    fn hover(
        &self,
        _: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<Option<lsp_types::Hover>>> {
        let editor = self.editor.clone();
        cx.defer(move |cx| {
            let _ = editor.update(cx, |editor, cx| editor.hover_at(offset, cx));
        });
        Task::ready(Ok(None))
    }
}

/// What the tooltip shows.
#[derive(Clone)]
struct Content {
    title: String,
    detail: String,
    ddl: Option<Ddl>,
    rows: Vec<String>,
}

/// The DDL block: its text and the syntax colours of that text.
#[derive(Clone)]
struct Ddl {
    text: String,
    base: Vec<(Range<usize>, HighlightStyle)>,
}

struct Popover {
    /// The identifier hovered, as byte offsets of the document it was resolved for.
    range: Range<usize>,
    content: Content,
}

/// What the editor keeps for the tooltip.
pub(super) struct HoverState {
    generation: u64,
    task: Option<Task<()>>,
    popover: Option<Popover>,
    search: Option<(Entity<InputState>, Subscription)>,
    scroll: ScrollHandle,
    /// The search box is emptied at the next frame.
    reset_search: bool,
    /// The tooltip's bounds of the last frame (the pointer leaving both it and the editor closes it).
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Default for HoverState {
    fn default() -> Self {
        HoverState {
            generation: 0,
            task: None,
            popover: None,
            search: None,
            scroll: ScrollHandle::new(),
            reset_search: false,
            bounds: Rc::default(),
        }
    }
}

/// `DATABASE_SCHEMA_QUALIFIED_TYPES`.
fn database_schema_qualified(db: Option<&str>) -> bool {
    matches!(db, Some("sqlserver" | "trino" | "prestosql"))
}

/// A statement row source the hovered column may belong to.
struct Candidate {
    table: String,
    schema: Option<String>,
    columns: Option<Vec<String>>,
    snapshot_columns: Vec<Column>,
}

/// What a resolution reads, all owned so it can run off the foreground thread.
struct Job {
    source: MetadataSource,
    database: String,
    schema: Option<String>,
    catalog: Option<String>,
    lookup_name: String,
    qualified_lookup: String,
    identifier: String,
    name: String,
    qualifier: Option<String>,
    qualifier_is_row_source: bool,
    tables: Vec<Table>,
    candidates: Vec<Candidate>,
    show_ddl: bool,
}

/// What the runtime half found.
enum Loaded {
    Nothing,
    /// A table or view with the backend's display DDL (or none) and the fallback inputs.
    Table {
        table: Table,
        kind: HoverObjectKind,
        qualified: String,
        raw_ddl: Option<String>,
        fallback: Option<(Vec<HoverColumn>, Vec<HoverIndex>, Option<String>)>,
        failed: bool,
    },
    Column(Content),
}

impl SqlEditor {
    /// The tooltip now showing, if any: the title and its DDL (a test seam).
    pub fn hover_content(&self) -> Option<(String, Option<String>)> {
        self.hover.popover.as_ref().map(|p| (p.content.title.clone(), p.content.ddl.as_ref().map(|d| d.text.clone())))
    }

    /// Closes the tooltip and drops the answers still on the way.
    pub fn dismiss_hover(&mut self, cx: &mut Context<Self>) {
        self.hover.generation += 1;
        self.hover.task = None;
        if self.hover.popover.take().is_some() {
            cx.notify();
        }
    }

    /// The pointer rested on `offset` (`resolveSqlHoverTooltip`).
    pub(super) fn hover_at(&mut self, offset: usize, cx: &mut Context<Self>) {
        // No hover while the editor context menu is open (QE `contextMenuOpen`, Task 8).
        if self.context_menu_open(cx) {
            self.dismiss_hover(cx);
            return;
        }
        let Some(source) = self.metadata.clone().filter(|_| !self.read_only) else {
            self.dismiss_hover(cx);
            return;
        };
        let text = self.input.read(cx).text().to_string();
        let Some(range) = identifier_range_at(&text, offset) else {
            self.dismiss_hover(cx);
            return;
        };
        let span = range.from..range.to;
        if self.hover.popover.as_ref().is_some_and(|p| p.range == span) {
            return;
        }
        let Some(job) = self.hover_job(source, &text, offset, &range.text, cx) else {
            self.dismiss_hover(cx);
            return;
        };
        self.hover.generation += 1;
        let generation = self.hover.generation;
        let format_dialect = crate::sql_format::dialect_for(self.database_type);
        let settings = crate::sql_format::editing::applied_settings(cx.try_global::<EditorSettingsView>());
        let quote_identifiers = cx
            .try_global::<EditorSettingsView>()
            .and_then(|view| view.get("generateSqlQuoteIdentifiers"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let name = job.name.clone();
        self.hover.task = Some(cx.spawn(async move |this, cx| {
            let loaded = load(job).await;
            let content = match loaded {
                Loaded::Nothing => None,
                Loaded::Column(content) => Some(content),
                Loaded::Table { table, kind, qualified, raw_ddl, fallback, failed } => {
                    let mut ddl = None;
                    if let Some(raw) = raw_ddl.filter(|raw| !raw.trim().is_empty()) {
                        let formatted = if kind == HoverObjectKind::Table {
                            reformat_hover_ddl(&raw, Some(&quote_qualified_name(&qualified)))
                        } else {
                            crate::sql_format::format_for_display(raw.clone(), format_dialect, settings.clone())
                                .await
                                .unwrap_or(raw)
                        };
                        ddl = Some(if quote_identifiers {
                            formatted
                        } else {
                            omit_ddl_identifier_quotes(&formatted, format_dialect.as_str())
                        });
                    }
                    if ddl.is_none() {
                        if let Some((columns, indexes, comment)) =
                            fallback.filter(|(columns, _, _)| !columns.is_empty())
                        {
                            ddl = Some(build_hover_table_sql(
                                &quote_qualified_name(&qualified),
                                &columns,
                                &indexes,
                                comment.as_deref(),
                            ));
                        }
                    }
                    let rows = if ddl.is_none() && failed {
                        vec!["[DBX] Failed to load table structure — check connection".to_string()]
                    } else {
                        Vec::new()
                    };
                    Some(Content {
                        title: table.name.clone(),
                        detail: object_hover_detail(kind, table.schema.as_deref()),
                        ddl: ddl.map(|text| Ddl { base: ddl_highlights(&text, format_dialect.as_str()), text }),
                        rows,
                    })
                }
            };
            let _ = this.update(cx, |this, cx| this.hover_resolved(generation, span, content, name, cx));
        }));
    }

    fn hover_resolved(
        &mut self,
        generation: u64,
        range: Range<usize>,
        content: Option<Content>,
        _name: String,
        cx: &mut Context<Self>,
    ) {
        if generation != self.hover.generation {
            return;
        }
        match content {
            Some(content) => {
                self.hover.popover = Some(Popover { range, content });
                // A new tooltip starts with an empty search.
                self.hover.reset_search = true;
            }
            None => self.hover.popover = None,
        }
        cx.notify();
    }

    /// The synchronous half: the identifier, its semantic target and the scope to look in.
    fn hover_job(&self, source: MetadataSource, sql: &str, offset: usize, identifier: &str, cx: &App) -> Option<Job> {
        let db_name = self.database_type.map(DatabaseType::as_str);
        let parts = split_qualified_identifier(identifier);
        let name = parts.last().cloned().unwrap_or_else(|| identifier.to_string());
        let qualifier = (parts.len() > 1).then(|| parts[parts.len() - 2].clone());
        let model = build_model(sql, offset, db_name, Some(behavior_dialect(db_name)));
        let target = resolve_navigation_target(&model, &parts);
        let lower = |s: &str| s.to_lowercase();
        let qualifier_is_row_source = match (&qualifier, &target) {
            (Some(qualifier), Some(target)) => {
                target.alias.as_deref().map(lower) == Some(lower(qualifier))
                    || lower(&target.source.name) == lower(qualifier)
            }
            _ => false,
        };
        let lookup_name = match &target {
            Some(target) if !qualifier_is_row_source => target.name.clone(),
            _ => name.clone(),
        };
        let qualified_lookup = match target.as_ref().and_then(|t| t.schema.as_deref().map(|s| (s, &t.name))) {
            Some((schema, target_name)) => format!("{schema}.{target_name}"),
            None => identifier.to_string(),
        };

        // `completionMetadataTarget`.
        let current = source.target.database.clone();
        let selected = target.as_ref().and_then(|t| t.schema.clone()).or(source.target.schema.clone());
        let effective = selected.or_else(|| (db_name == Some("sqlserver")).then(|| "dbo".to_string()));
        let target_database = target.as_ref().and_then(|t| t.database.clone());
        let (database, schema) = if database_schema_qualified(db_name) && target_database.is_some() {
            (target_database.unwrap_or_default(), effective)
        } else if db_name.is_some_and(|db| {
            !crate::sidebar::tables::is_schema_aware(db) && !crate::sidebar::tables::is_single_database(db)
        }) && effective.is_some()
        {
            (effective.unwrap_or_default(), None)
        } else {
            (current, effective)
        };

        let shared = self.completion.borrow();
        let scope =
            HoverScope { catalog: source.target.catalog.clone(), database: database.clone(), schema: schema.clone() };
        let tables: Vec<Table> = scoped_tables(&shared.schema.0.tables, &scope)
            .into_iter()
            .filter(|t| table_matches_scope(t.catalog.as_deref(), t.database.as_deref(), t.schema.as_deref(), &scope))
            .collect();

        let candidates = model
            .row_sources
            .iter()
            .filter(|row| {
                qualifier
                    .as_ref()
                    .is_none_or(|q| row.alias.as_deref().map(lower) == Some(lower(q)) || lower(&row.name) == lower(q))
            })
            .map(|row| {
                let table =
                    row.metadata_target.as_ref().and_then(|t| t.table.clone()).unwrap_or_else(|| row.name.clone());
                let schema = row.metadata_target.as_ref().and_then(|t| t.schema.clone());
                let key = match &schema {
                    Some(schema) => format!("{schema}.{table}"),
                    None => table.clone(),
                };
                Candidate {
                    snapshot_columns: shared.schema.0.columns_by_table.get(&key).cloned().unwrap_or_default(),
                    table,
                    schema,
                    columns: row.columns.clone(),
                }
            })
            .collect();
        drop(shared);

        let show_ddl = cx
            .try_global::<EditorSettingsView>()
            .and_then(|view| view.get("showTableDdlHoverPreview"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        Some(Job {
            catalog: source.target.catalog.clone(),
            source,
            database,
            schema,
            lookup_name,
            qualified_lookup,
            identifier: identifier.to_string(),
            name,
            qualifier,
            qualifier_is_row_source,
            tables,
            candidates,
            show_ddl,
        })
    }

    /// The tooltip and the pointer watcher that closes it.
    pub(super) fn render_hover(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(popover) = self.hover.popover.as_ref() else { return Vec::new() };
        let utf16 = {
            let input = self.input.read(cx);
            input.text().offset_to_offset_utf16(popover.range.start.min(input.text().len()))
        };
        let Some(line) = self.input.update(cx, |input, cx| {
            let bounds = input.text_bounds()?;
            input.bounds_for_range(utf16..utf16, bounds, window, cx)
        }) else {
            return Vec::new();
        };
        let content = popover.content.clone();
        let theme = DbxTheme::get(cx);
        let family = self.look.resolved_font_family(cx);
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) * 0.8).min(MAX_WIDTH * crate::workspace::metrics::rem_scale(cx));
        let max_height = f32::from(viewport.height) * 0.5 - 12.;

        let border: Hsla = gpui_kit::Rgba { a: 0.6, ..theme.border }.into();
        let mut surface = div()
            .id("sql-hover")
            .debug_selector(|| "sql-hover".into())
            .occlude()
            .flex()
            .flex_col()
            .w(px(width))
            .max_h(px(max_height))
            .overflow_hidden()
            .px(ds(12.))
            .py(ds(8.))
            .rounded(theme.radius_md)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .text_size(ds(12.))
            .shadow(vec![gpui_kit::BoxShadow {
                color: Hsla::from(gpui_kit::rgba(0x0000001a)),
                offset: point(px(0.), ds_px(4., window)),
                blur_radius: ds_px(6., window),
                spread_radius: ds_px(-1., window),
                inset: false,
            }])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        let copy_text = content.ddl.as_ref().map(|d| normalize_aligned_sql_whitespace(&d.text));
        let heading = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(ds(12.))
            .font_weight(FontWeight::MEDIUM)
            .child(content.title.clone())
            .when_some(copy_text, |heading, text| {
                heading.child(
                    div()
                        .id("sql-hover-copy")
                        .px(ds(6.))
                        .py(ds(2.))
                        .rounded(ds(4.))
                        .border_1()
                        .border_color(border)
                        .text_size(ds(11.))
                        .line_height(ds(11.))
                        .font_weight(FontWeight::NORMAL)
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .hover(|style| style.bg(theme.accent).text_color(theme.accent_foreground))
                        .child(t(cx, "grid.copyDdl"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                crate::workspace::title_bar::Toast::show(
                                    t(cx, "contextMenu.ddlCopied"),
                                    std::time::Duration::from_millis(2000),
                                    cx,
                                );
                                cx.stop_propagation();
                            }),
                        ),
                )
            });
        surface = surface
            .child(heading)
            .child(div().mt(ds(4.)).text_color(theme.muted_foreground).child(content.detail.clone()));

        if let Some(ddl) = content.ddl.as_ref() {
            let query = self.hover_search_text(window, cx);
            let matches = find_hover_search_matches(&ddl.text, &query);
            let byte_ranges =
                utf16_ranges_to_bytes(&ddl.text, &matches.iter().map(|m| m.start..m.end).collect::<Vec<_>>());
            let mark: HighlightStyle =
                HighlightStyle { background_color: Some(gpui_kit::rgba(0xfde047b3).into()), ..Default::default() };
            let overlay: Vec<(Range<usize>, HighlightStyle)> = byte_ranges.iter().map(|r| (r.clone(), mark)).collect();
            let highlights = merge_highlights(&ddl.base, &overlay);
            let text = StyledText::new(SharedString::from(ddl.text.clone())).with_highlights(highlights);
            let search_input = self.hover.search.as_ref().map(|(input, _)| input.clone());
            surface = surface
                .child(div().mt(ds(8.)).border_t_1().border_color(border))
                .when_some(search_input, |surface, input| {
                    surface.child(div().mt(ds(8.)).flex_none().child(Input::new(&input).h(ds(24.)).text_size(ds(11.))))
                })
                .child(
                    div()
                        .id("sql-hover-content")
                        .debug_selector(|| "sql-hover-content".into())
                        .mt(ds(6.))
                        .flex_initial()
                        .min_h_0()
                        .max_h(ds(CONTENT_MAX_HEIGHT))
                        .overflow_scroll()
                        .track_scroll(&self.hover.scroll)
                        .font_family(family.clone())
                        .text_size(ds(11.))
                        .line_height(ds(20.))
                        .whitespace_nowrap()
                        .child(text),
                )
                .when(!query.trim().is_empty() && matches.is_empty(), |surface| {
                    surface.child(
                        div()
                            .mt(ds(6.))
                            .text_size(ds(11.))
                            .text_color(theme.muted_foreground)
                            .child(t(cx, "grid.hoverSearchNoResult")),
                    )
                });
        }
        for row in &content.rows {
            surface = surface.child(
                div().mt(ds(4.)).font_family(family.clone()).text_color(theme.muted_foreground).child(row.clone()),
            );
        }

        let cell = self.hover.bounds.clone();
        let surface = surface.child(
            gpui_kit::canvas(move |bounds, _, _| cell.set(Some(bounds)), |_, _, _, _| {}).absolute().size_full(),
        );

        // The pointer leaving both the editor and the tooltip closes it (CodeMirror's hover end).
        let weak = cx.entity().downgrade();
        let tooltip_bounds = self.hover.bounds.clone();
        let watcher = gpui_kit::canvas(
            |_, _, _| {},
            move |editor_bounds, _, window, _| {
                let weak = weak.clone();
                let tooltip_bounds = tooltip_bounds.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != gpui_kit::DispatchPhase::Bubble {
                        return;
                    }
                    let inside = editor_bounds.contains(&event.position)
                        || tooltip_bounds.get().is_some_and(|b| b.contains(&event.position));
                    if !inside {
                        let _ = weak.update(cx, |this, cx| this.dismiss_hover(cx));
                    }
                });
            },
        )
        .absolute()
        .size_full();

        vec![
            watcher.into_any_element(),
            deferred(
                anchored()
                    .position(point(line.left(), line.bottom()))
                    .anchor(gpui_kit::Anchor::TopLeft)
                    .snap_to_window()
                    .child(surface),
            )
            .with_priority(1)
            .into_any_element(),
        ]
    }

    /// The search box (created with the first tooltip) and what it holds.
    fn hover_search_text(&mut self, window: &mut Window, cx: &mut Context<Self>) -> String {
        if self.hover.search.is_none() {
            let placeholder = t(cx, "grid.hoverSearchPlaceholder");
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let subscription = cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.hover.search = Some((input, subscription));
        }
        if std::mem::take(&mut self.hover.reset_search) {
            if let Some((input, _)) = &self.hover.search {
                input.update(cx, |input, cx| input.set_value("", window, cx));
            }
        }
        self.hover.search.as_ref().map(|(input, _)| input.read(cx).value().to_string()).unwrap_or_default()
    }
}

/// `scopeHoverTables`: the scope fills what a table lacks.
fn scoped_tables(tables: &[Table], scope: &HoverScope) -> Vec<Table> {
    tables
        .iter()
        .map(|table| Table {
            catalog: table.catalog.clone().or(scope.catalog.clone()),
            database: table.database.clone().or(Some(scope.database.clone())),
            schema: table.schema.clone().or(scope.schema.clone()),
            ..table.clone()
        })
        .collect()
}

/// The runtime half of a resolution: table lookup, DDL, fallback metadata, or a column. A newer
/// hover or a dismiss drops the GPUI task, which aborts the runtime load too.
async fn load(job: Job) -> Loaded {
    let Ok(runtime) = crate::services::runtime() else { return Loaded::Nothing };
    super::completion::AbortOnDrop(runtime.spawn(load_on_runtime(job))).await.unwrap_or(Loaded::Nothing)
}

async fn load_on_runtime(job: Job) -> Loaded {
    let state = job.source.state.clone();
    let connection_id = job.source.target.connection_id.clone();
    let Some(config) = state.configs.read().await.get(&connection_id).cloned() else { return Loaded::Nothing };
    let query_schema =
        |schema: Option<&str>| crate::sidebar::children::object_tree_query_schema(&config, &job.database, schema);

    let find = |tables: &[Table]| {
        match_table(&job.qualified_lookup, tables)
            .or_else(|| match_table(&job.lookup_name, tables))
            .or_else(|| match_table(&job.identifier, tables))
            .or_else(|| match_table(&job.name, tables))
            .map(|index| tables[index].clone())
    };
    let mut table = find(&job.tables);
    if table.is_none() {
        let listed = dbx_core::schema::list_tables_core(
            &state,
            &connection_id,
            &job.database,
            &query_schema(job.schema.as_deref()),
            Some(&job.lookup_name),
            Some(MAX_LOOKUP_TABLES),
            None,
            None,
            None,
        )
        .await
        .unwrap_or_default();
        let scope =
            HoverScope { catalog: job.catalog.clone(), database: job.database.clone(), schema: job.schema.clone() };
        let found: Vec<Table> = listed
            .iter()
            .map(|info| Table {
                name: info.name.clone(),
                schema: job.schema.clone(),
                kind: Some(if info.table_type.eq_ignore_ascii_case("VIEW") { "view".into() } else { "table".into() }),
                table_type: Some(info.table_type.clone()),
                ..Default::default()
            })
            .collect();
        table = find(&scoped_tables(&found, &scope));
    }

    if let Some(table) = table {
        let name_matches = job.qualifier.as_ref().is_none_or(|qualifier| {
            table.schema.as_deref().map(str::to_lowercase) == Some(qualifier.to_lowercase()) || table.name == job.name
        });
        if job.show_ddl && !job.qualifier_is_row_source && name_matches {
            return load_table(&job, &state, &connection_id, &config, table).await;
        }
    }
    load_column(&job, &state, &connection_id, &config).await
}

async fn load_table(
    job: &Job,
    state: &AppState,
    connection_id: &str,
    config: &dbx_core::models::connection::ConnectionConfig,
    table: Table,
) -> Loaded {
    use dbx_core::types::ObjectSourceKind;
    let kind = HoverObjectKind::of(&table);
    let hover_schema = job.schema.clone().or(table.schema.clone()).unwrap_or_default();
    let qualified =
        [job.catalog.as_deref(), Some(job.database.as_str()), Some(hover_schema.as_str()), Some(table.name.as_str())]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(".");
    let ddl_schema = if hover_schema.is_empty() { job.database.as_str() } else { hover_schema.as_str() };
    let raw = match kind {
        HoverObjectKind::View => {
            match dbx_core::schema::get_object_source_core(
                state,
                connection_id,
                &job.database,
                ddl_schema,
                &table.name,
                ObjectSourceKind::View,
                None,
                None,
            )
            .await
            {
                Ok(source) => Ok(dbx_core::object_source_sql::build_view_ddl_sql(
                    dbx_core::object_source_sql::BuildViewDdlInput {
                        database_type: Some(config.db_type),
                        schema: Some(ddl_schema.to_string()),
                        name: table.name.clone(),
                        source: source.source,
                        identifier_quote: None,
                    },
                )),
                Err(error) => Err(error),
            }
        }
        HoverObjectKind::MaterializedView => {
            dbx_core::schema::get_table_display_ddl_core(
                state,
                connection_id,
                &job.database,
                ddl_schema,
                &table.name,
                Some(ObjectSourceKind::MaterializedView),
            )
            .await
        }
        HoverObjectKind::Table => {
            dbx_core::schema::get_table_display_ddl_core(
                state,
                connection_id,
                &job.database,
                ddl_schema,
                &table.name,
                None,
            )
            .await
        }
    };
    let raw_ddl = raw.ok().map(|ddl| ddl_for_hover_preview(&ddl)).filter(|ddl| !ddl.trim().is_empty());
    if raw_ddl.is_some() {
        return Loaded::Table { table, kind, qualified, raw_ddl, fallback: None, failed: false };
    }

    // The backend DDL is unavailable: rebuild from the columns and indexes.
    let columns =
        dbx_core::schema::get_columns_core(state, connection_id, &job.database, &hover_schema, &table.name).await;
    let (fallback, failed) = match columns {
        Ok(columns) => {
            let indexes =
                dbx_core::schema::list_indexes_core(state, connection_id, &job.database, &hover_schema, &table.name)
                    .await
                    .unwrap_or_default();
            let comment = dbx_core::schema::get_table_comment_core(
                state,
                connection_id,
                &job.database,
                &hover_schema,
                &table.name,
            )
            .await
            .ok()
            .flatten();
            (
                Some((
                    columns.iter().map(HoverColumn::from).collect(),
                    indexes.iter().map(HoverIndex::from).collect(),
                    comment,
                )),
                false,
            )
        }
        Err(_) => (None, true),
    };
    Loaded::Table { table, kind, qualified, raw_ddl: None, fallback, failed }
}

/// A column of a table the statement reads: its type, its table and its comment.
async fn load_column(
    job: &Job,
    state: &AppState,
    connection_id: &str,
    config: &dbx_core::models::connection::ConnectionConfig,
) -> Loaded {
    let wanted = job.name.to_lowercase();
    for candidate in &job.candidates {
        let mut columns: Vec<Column> = candidate.snapshot_columns.clone();
        if columns.is_empty() {
            if let Some(names) = &candidate.columns {
                columns = names
                    .iter()
                    .map(|name| Column {
                        name: name.clone(),
                        table: candidate.table.clone(),
                        schema: candidate.schema.clone(),
                        ..Default::default()
                    })
                    .collect();
            }
        }
        if columns.is_empty() {
            let schema = crate::sidebar::children::object_tree_query_schema(
                config,
                &job.database,
                candidate.schema.as_deref().or(job.schema.as_deref()),
            );
            if let Ok(loaded) =
                dbx_core::schema::get_columns_core(state, connection_id, &job.database, &schema, &candidate.table).await
            {
                columns = loaded
                    .into_iter()
                    .map(|c| Column {
                        name: c.name,
                        table: candidate.table.clone(),
                        schema: candidate.schema.clone(),
                        data_type: Some(c.data_type),
                        comment: c.comment,
                        ..Default::default()
                    })
                    .collect();
            }
        }
        let Some(column) = columns.iter().find(|c| c.name.to_lowercase() == wanted) else { continue };
        let mut rows = vec![match &column.schema {
            Some(schema) => format!("{schema}.{}", column.table),
            None => column.table.clone(),
        }];
        if let Some(comment) = column.comment.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            rows.push(comment.to_string());
        }
        return Loaded::Column(Content {
            title: column.name.clone(),
            detail: column.data_type.clone().filter(|d| !d.is_empty()).unwrap_or_else(|| "column".into()),
            ddl: None,
            rows,
        });
    }
    Loaded::Nothing
}

/// The syntax colours of a DDL text (the tooltip's `hoverSqlHighlighter`).
fn ddl_highlights(ddl: &str, dialect: &str) -> Vec<(Range<usize>, HighlightStyle)> {
    let colour = |hex: u32| -> Hsla { gpui_kit::rgb(hex).into() };
    tokenize(ddl, dialect, TokenizeOptions::default())
        .iter()
        .filter_map(|token| {
            let style = match token.kind {
                TokenKind::Comment => HighlightStyle { color: Some(colour(0x6b7280)), ..Default::default() },
                TokenKind::String => HighlightStyle { color: Some(colour(0x059669)), ..Default::default() },
                TokenKind::Number => HighlightStyle { color: Some(colour(0xd97706)), ..Default::default() },
                TokenKind::Word if super::hover_sql::is_sql_keyword(&token.text) => {
                    HighlightStyle { color: Some(colour(0x7c3aed)), ..Default::default() }
                }
                _ => return None,
            };
            Some((token.span.start..token.span.end, style))
        })
        .collect()
}

/// `base` with `overlay` painted over it (a search match keeps the token colour under it).
fn merge_highlights(
    base: &[(Range<usize>, HighlightStyle)],
    overlay: &[(Range<usize>, HighlightStyle)],
) -> Vec<(Range<usize>, HighlightStyle)> {
    if overlay.is_empty() {
        return base.to_vec();
    }
    let mut points: Vec<usize> = base.iter().chain(overlay).flat_map(|(r, _)| [r.start, r.end]).collect();
    points.sort_unstable();
    points.dedup();
    let covering = |set: &[(Range<usize>, HighlightStyle)], a: usize, b: usize| {
        set.iter().find(|(r, _)| r.start <= a && b <= r.end).map(|(_, style)| *style)
    };
    points
        .windows(2)
        .filter_map(|w| {
            let (a, b) = (w[0], w[1]);
            match (covering(base, a, b), covering(overlay, a, b)) {
                (None, None) => None,
                (Some(style), None) | (None, Some(style)) => Some((a..b, style)),
                (Some(under), Some(over)) => Some((
                    a..b,
                    HighlightStyle {
                        color: over.color.or(under.color),
                        background_color: over.background_color.or(under.background_color),
                        font_weight: over.font_weight.or(under.font_weight),
                        ..under
                    },
                )),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::*;

    #[test]
    fn search_marks_keep_the_token_colour_under_them() {
        let red = HighlightStyle { color: Some(gpui_kit::rgb(0xff0000).into()), ..Default::default() };
        let mark = HighlightStyle { background_color: Some(gpui_kit::rgb(0xffff00).into()), ..Default::default() };
        let merged = merge_highlights(&[(0..6, red)], &[(3..8, mark)]);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].0, 0..3);
        assert!(merged[1].1.color.is_some() && merged[1].1.background_color.is_some());
        assert!(merged[2].1.color.is_none() && merged[2].1.background_color.is_some());
    }

    #[test]
    fn ddl_is_coloured_by_token_kind() {
        let found = ddl_highlights("create table t (a int default 'x'); -- c", "postgres");
        assert!(found.iter().any(|(r, _)| &"create table t (a int default 'x'); -- c"[r.clone()] == "create"));
        assert!(found.iter().any(|(r, _)| &"create table t (a int default 'x'); -- c"[r.clone()] == "'x'"));
    }

    #[test]
    fn schema_qualified_engines_are_the_vue_set() {
        assert!(database_schema_qualified(Some("sqlserver")));
        assert!(!database_schema_qualified(Some("mysql")));
    }

    #[test]
    fn scope_fills_missing_table_parts() {
        let scope = HoverScope { catalog: None, database: "app".into(), schema: Some("public".into()) };
        let tables = scoped_tables(&[Table { name: "t".into(), ..Default::default() }], &scope);
        assert_eq!(tables[0].database.as_deref(), Some("app"));
        assert_eq!(tables[0].schema.as_deref(), Some("public"));
        assert!(table_matches_scope(None, tables[0].database.as_deref(), tables[0].schema.as_deref(), &scope));
    }

    /// Plan Task 7 Step 1 (B5 / C-6): with `showTableDdlHoverPreview` on, hovering a table shows
    /// the backend's DDL; with it off, no DDL block. A temp SQLite file is the metadata source.
    #[gpui_kit::test]
    fn hover_shows_ddl_when_setting_on(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let data_dir = tempfile::tempdir().unwrap();
        let db_dir = tempfile::tempdir().unwrap();
        let session =
            crate::core_session::CoreSession::open_sqlite(data_dir.path(), &db_dir.path().join("hover.sqlite"))
                .unwrap();
        session
            .runtime
            .block_on(session.execute("create table orders (id integer primary key, total real)", 10))
            .unwrap();
        let (editor, mut cx) = crate::editor::semantic::tests::setup(cx, false, "sqlite");
        let source = MetadataSource {
            state: session.state.clone(),
            target: crate::query::executor::QueryTarget {
                connection_id: session.connection_id.clone(),
                database: session.database.clone(),
                schema: None,
                catalog: None,
            },
        };
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.set_metadata_source(source, cx)));
        crate::editor::semantic::tests::type_text(&editor, "SELECT * FROM orders", 0, &mut cx);

        let hover = |on: bool, cx: &mut gpui_kit::VisualTestContext| {
            cx.update(|_, cx| {
                cx.global_mut::<EditorSettingsView>().set_raw("showTableDdlHoverPreview", serde_json::json!(on));
                editor.update(cx, |editor, cx| {
                    editor.dismiss_hover(cx);
                    editor.hover_at(16, cx);
                });
            });
            let mut content = None;
            for _ in 0..(if on { 500 } else { 50 }) {
                cx.run_until_parked();
                content = cx.update(|_, cx| editor.read(cx).hover_content());
                if content.is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            content
        };

        let (title, ddl) = hover(true, &mut cx).expect("a tooltip with the setting on");
        assert_eq!(title, "orders");
        let ddl = ddl.expect("the DDL block");
        assert!(ddl.to_uppercase().contains("CREATE TABLE"), "{ddl}");

        let off = hover(false, &mut cx);
        assert!(off.as_ref().is_none_or(|(_, ddl)| ddl.is_none()), "no DDL with the setting off: {off:?}");
    }

    /// With no metadata source (no connection) nothing is resolved and nothing shows.
    #[gpui_kit::test]
    fn no_connection_no_hover(cx: &mut TestAppContext) {
        let (editor, mut cx) = crate::editor::semantic::tests::setup(cx, false, "postgres");
        crate::editor::semantic::tests::type_text(&editor, "SELECT * FROM orders", 0, &mut cx);
        cx.update(|_, cx| editor.update(cx, |editor, cx| editor.hover_at(16, cx)));
        cx.run_until_parked();
        assert!(cx.update(|_, cx| editor.read(cx).hover_content().is_none()));
    }
}
