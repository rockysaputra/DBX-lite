//! Redis completion and syntax marks in the query editor (P5.4 Task 3: `provideRedisCompletions`, `QE:4590-4637`, the
//! accept at `:4548-4562`, and the Redis branch of `refreshSemanticDiagnostics`, `QE:3436-3459`).
//!
//! - **Source.** The tab sets a [`RedisEditorSource`] (connection, database, backend) when its target moves; without
//!   one a Redis editor offers nothing.
//! - **Completion.** The provider's own gate decides auto-open (R11: `should_auto_open`; an explicit trigger opens
//!   anywhere). Candidates come only from the server's docs: one `docs_for` load (an error is no items, never a
//!   fallback list), the index built on the background executor and cached next to the docs, key names only at a
//!   documented key argument and with a database. With docs, index and keys cached the popup is computed in the same
//!   turn, so typing refilters as fast as SQL; only a cache miss spawns, and its answer lands only while its epoch
//!   is current and the text and caret are the ones it was asked for. The rows go through `PopupModel::build`, so the
//!   menu filters like CodeMirror's.
//! - **Accept.** The insert is `apply ?? label`; a space follows only an item that asks for it (`appendSpace`): Vue's
//!   `insertSpaceAfterCompletion` is `shouldInsertSqlCompletionSpace() && setting`, false for Redis.
//! - **Marks.** [`redis_outcome`] is the background pass of the diagnostics refresh (`semantic.rs`).

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::Context;

use super::SqlEditor;
use crate::editor::completion::{CompletionItem, ItemKind};
use crate::editor::semantic::DIAGNOSTICS_DELAY_MS;
use crate::redis::completion::{
    build_items_from_context, byte_to_char, char_to_byte, completion_context, should_auto_open, takes_key_argument,
    CompletionContext, CompletionIndex, ContextMode, ItemType,
};
use crate::redis::completion_cache::{completion_cache, docs_for, index_for_docs, keys_for};
use crate::redis::console_backend::RedisConsoleBackend;
use crate::redis::diagnostics::{build_syntax_diagnostics, should_run_diagnostics, DiagSeverity, LineTable};
use crate::sql::completion::popup::PopupModel;
use crate::sql::completion::presentation::append_completion_space;
use crate::sql::semantic::diagnostics::{DocumentDiagnostic, Outcome, Severity};

/// The retry delay while the command name is still being typed (`scheduleSemanticDiagnostics(900)`, `QE:3453`).
pub const DIAGNOSTICS_RETRY_MS: u64 = 900;

/// What the editor asks the server about: the tab's connection and database, and the backend that asks.
#[derive(Clone)]
pub struct RedisEditorSource {
    pub connection_id: String,
    pub database: String,
    pub backend: Rc<dyn RedisConsoleBackend>,
}

impl RedisEditorSource {
    /// `props.database ?? "0"` as the number the docs request takes.
    fn docs_db(&self) -> u32 {
        self.database.parse().unwrap_or(0)
    }

    /// Key names need "a reliable db index" (`QE:4619`): a non-empty database that is a number.
    fn keys_db(&self) -> Option<u32> {
        (!self.database.is_empty()).then(|| self.database.parse().ok()).flatten()
    }
}

/// The tab's editor follows its target: a Redis tab gets the production source (`CoreConsoleBackend` over the
/// `Services` global), any other tab none. Called when the target or the connection changes (`QuerySurface`).
pub fn sync_source(
    editor: &gpui_kit::Entity<SqlEditor>,
    database_type: Option<dbx_core::models::connection::DatabaseType>,
    target: &crate::query::executor::QueryTarget,
    cx: &mut gpui_kit::App,
) {
    let source = (database_type == Some(dbx_core::models::connection::DatabaseType::Redis))
        .then(|| {
            let services = cx.try_global::<crate::services::Services>()?.clone();
            Some(RedisEditorSource {
                connection_id: target.connection_id.clone(),
                database: target.database.clone(),
                backend: crate::redis::console::command_pane::core_backend(&services, cx),
            })
        })
        .flatten();
    editor.update(cx, |editor, cx| editor.set_redis_source(source, cx));
}

/// What the editor keeps for Redis.
#[derive(Default)]
pub(super) struct RedisState {
    source: Option<RedisEditorSource>,
    /// `completionEpoch`: bumped by every request; an older answer is dropped.
    epoch: u64,
}

fn same_source(a: &Option<RedisEditorSource>, b: &Option<RedisEditorSource>) -> bool {
    match (a, b) {
        (None, None) => true,
        // The same connection and database keep their backend: a reload of the connection list changes nothing.
        (Some(a), Some(b)) => a.connection_id == b.connection_id && a.database == b.database,
        _ => false,
    }
}

impl SqlEditor {
    /// Sets (or clears) where Redis completion and marks read from.
    pub fn set_redis_source(&mut self, source: Option<RedisEditorSource>, cx: &mut Context<Self>) {
        if same_source(&self.redis.source, &source) {
            // The latest backend serves the next request; nothing in flight is dropped.
            if source.is_some() {
                self.redis.source = source;
            }
            return;
        }
        self.redis.source = source;
        // A request for the old source never lands (its epoch is gone).
        self.redis.epoch += 1;
        if self.database_type == Some(dbx_core::models::connection::DatabaseType::Redis) {
            self.close_completion(cx);
            self.schedule_semantic_diagnostics(DIAGNOSTICS_DELAY_MS, cx);
        }
    }

    pub fn redis_source(&self) -> Option<&RedisEditorSource> {
        self.redis.source.as_ref()
    }

    /// Whether the diagnostics refresh may run: `props.connectionId && props.database != null` (`QE:3436`).
    pub(super) fn has_redis_source(&self) -> bool {
        self.redis.source.is_some()
    }

    /// `provideRedisCompletions`: opens, refilters or closes the popup at the caret.
    pub(super) fn refresh_redis_completion(&mut self, explicit: bool, cx: &mut Context<Self>) {
        // A newer request makes every older answer stale. Nothing is cancelled: an older task is the leader of the
        // shared `docs_for` / `keys_for` load, and dropping it would make the next keystroke fetch again.
        self.redis.epoch += 1;
        let Some(source) = self.redis.source.clone() else {
            self.close_completion(cx);
            return;
        };
        let epoch = self.redis.epoch;
        let (text, cursor) = {
            let input = self.input.read(cx);
            (input.value().to_string(), input.cursor())
        };
        let chars = byte_to_char(&text, cursor);
        if !explicit && !should_auto_open(&text, chars) {
            self.close_completion(cx);
            return;
        }

        let cache = completion_cache(cx);
        // The warm path: docs, index and (when needed) keys cached, so the popup is computed now.
        let index = cache.borrow().index(&source.connection_id);
        if let Some(index) = index {
            let context = completion_context(&text, chars, &index);
            let needs_keys = needs_keys(&context, &source, &index);
            if !needs_keys {
                self.show_redis_items(&text, cursor, &context, &index, &[], explicit, cx);
                return;
            }
            let cached = source.keys_db().and_then(|_| cache.borrow().keys(&source.connection_id, &source.database));
            if let Some(keys) = cached {
                self.show_redis_items(&text, cursor, &context, &index, &keys, explicit, cx);
                return;
            }
        }

        cx.spawn(async move |this, cx| {
            let docs =
                Box::pin(docs_for(cache.clone(), &*source.backend, &source.connection_id, source.docs_db())).await;
            let index = match docs {
                Ok(docs) => index_for_docs(&cache, &source.connection_id, docs, cx).await,
                Err(_) => {
                    // Instance-driven: no metadata, no popup and no substitute list.
                    let _ = this.update(cx, |this, cx| {
                        if this.redis.epoch == epoch {
                            this.close_completion(cx);
                        }
                    });
                    return;
                }
            };
            let context = completion_context(&text, chars, &index);
            let mut keys: Arc<Vec<String>> = Arc::default();
            if needs_keys(&context, &source, &index) {
                if let Some(db) = source.keys_db() {
                    // A failed key load is no keys.
                    if let Ok(loaded) =
                        Box::pin(keys_for(cache.clone(), &*source.backend, &source.connection_id, db)).await
                    {
                        keys = loaded;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                if this.redis.epoch != epoch {
                    return;
                }
                // Typing since the request starts a new one; a moved caret or an edit without it is not answered.
                let (now, at) = {
                    let input = this.input.read(cx);
                    (input.value().to_string(), input.cursor())
                };
                if now != text || at != cursor {
                    return;
                }
                this.show_redis_items(&text, cursor, &context, &index, &keys, explicit, cx);
            });
        })
        .detach();
    }

    /// The items of `context` as the editor popup: `CompletionItem`s whose insert text is final, then `PopupModel`.
    #[allow(clippy::too_many_arguments)]
    fn show_redis_items(
        &mut self,
        text: &str,
        cursor: usize,
        context: &CompletionContext,
        index: &CompletionIndex,
        keys: &[String],
        explicit: bool,
        cx: &mut Context<Self>,
    ) {
        let from = char_to_byte(text, context.from).min(cursor);
        let following = text[cursor..].chars().next();
        let items: Vec<CompletionItem> = build_items_from_context(context, index, keys)
            .into_iter()
            .map(|item| {
                let kind = match item.ty {
                    ItemType::Keyword => ItemKind::Keyword,
                    ItemType::Text => ItemKind::Text,
                };
                let mut out = CompletionItem::new(item.label.clone(), kind, f64::from(item.boost));
                out.detail = item.detail.clone();
                out.info = item.info.clone();
                out.apply = item.apply.clone();
                let base = item.apply.unwrap_or(item.label);
                out.insert = append_completion_space(&base, item.append_space, kind.as_str(), following);
                out.replace = from..cursor;
                out
            })
            .collect();
        let pattern = text.get(from..cursor).unwrap_or_default().to_string();
        let (sort_columns, select_first) = {
            let shared = self.completion.borrow();
            (shared.settings.sort_columns, shared.settings.select_first)
        };
        // An empty prefix: Vue's Redis result uses CodeMirror's default filter, never the bypassed one.
        let model = PopupModel::build(
            items,
            from,
            cursor,
            &pattern,
            "",
            sort_columns,
            select_first,
            explicit,
            self.completion_popup.as_ref(),
        );
        match model {
            Some(model) => {
                let from_utf16 = text[..model.from].encode_utf16().count();
                self.completion_anchor =
                    Some(super::completion_popup::PopupAnchor { from_utf16, text_len: text.len() });
                self.completion_popup = Some(model);
                self.scroll_completion_to_selection();
                cx.notify();
            }
            None => self.close_completion(cx),
        }
    }
}

/// Key names are asked for only at a documented key argument, with a database (`QE:4617-4619`).
fn needs_keys(context: &CompletionContext, source: &RedisEditorSource, index: &CompletionIndex) -> bool {
    context.mode == ContextMode::Argument
        && source.keys_db().is_some()
        && takes_key_argument(
            context.command_name.as_deref(),
            index,
            context.argument_index.unwrap_or(0),
            context.argument_values.as_deref().unwrap_or_default(),
        )
}

/// The background pass of a Redis diagnostics refresh (`QE:3445-3453`): `Retry(900)` while the command name of the
/// cursor line is being typed, else the syntax marks as document ranges. `cursor` is a byte offset.
pub(super) fn redis_outcome(text: &str, cursor: usize) -> Outcome {
    if !should_run_diagnostics(text, byte_to_char(text, cursor)) {
        return Outcome::Retry(DIAGNOSTICS_RETRY_MS);
    }
    let lines = LineTable::new(text);
    let diagnostics = build_syntax_diagnostics(text)
        .into_iter()
        .filter_map(|d| {
            let range = lines.range(&d)?;
            let severity = match d.severity {
                DiagSeverity::Error => Severity::Error,
                DiagSeverity::Warning => Severity::Warning,
            };
            Some(DocumentDiagnostic { range, message: d.message, severity })
        })
        .collect();
    Outcome::Set(diagnostics)
}
