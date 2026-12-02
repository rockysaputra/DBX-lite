//! The `JsonEditor` view (`RedisJsonEditor.vue` "RJE" on `useCellDetailEditor.ts` "UCE").
//!
//! Ruling R2: this is not a `SqlEditor`. It sits on gpui-base's `EditorState` with the stock `json`
//! (tree-sitter-json) or `text` language, which also supplies the fold candidates and the line
//! numbers, and it takes the SQL editor's theme (`EditorLook` / `ResolvedEditorTheme`).
//!
//! - R3: the built-in find is gpui-base's `searchable(true)` panel (`builtin_find`); off, Mod+F is
//!   the host's (`RJE:25-29`, the Redis value viewer's own find bar).
//! - R4: `Mod+S` is the global `SaveSql` action. The root's `on_action` runs first and stops it, so
//!   it never reaches the workspace (`RJE:55-59`: consumed even while saving is disabled).

use std::ops::Range;

use gpui_kit::component::input::{Editor, EditorState, InputEvent};
use gpui_kit::{
    canvas, div, prelude::*, transparent_black, App, Context, Entity, EventEmitter, FocusHandle, Focusable,
    Subscription, Window,
};

use crate::editor::themes::{EditorLook, ResolvedEditorTheme, EDITOR_LINE_HEIGHT};
use crate::settings::editor::EditorSettingsView;
use crate::workspace::metrics::ds;
use crate::workspace::shortcuts::SaveSql;

const CONTEXT: &str = "JsonEditor";

/// `RJE:19-20`: the viewer is a lighter reading surface (transparent, padded) for read-only previews.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presentation {
    Editor,
    Viewer,
}

/// The `json` or `text` language (`useCellDetailEditor`'s `language`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextMode {
    Json,
    Plain,
}

impl TextMode {
    fn language(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Plain => "text",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct JsonEditorOptions {
    pub mode: TextMode,
    pub read_only: bool,
    /// `RJE:55-59`: the save shortcut is still consumed, but emits nothing.
    pub save_disabled: bool,
    pub word_wrap: bool,
    /// `RJE:31`. Document previews keep the fold gutter but not the line numbers.
    pub line_numbers: bool,
    pub presentation: Presentation,
    /// `RJE:33`. False: the host owns Mod+F.
    pub builtin_find: bool,
}

impl Default for JsonEditorOptions {
    fn default() -> Self {
        Self {
            mode: TextMode::Json,
            read_only: false,
            save_disabled: false,
            word_wrap: false,
            line_numbers: true,
            presentation: Presentation::Editor,
            builtin_find: true,
        }
    }
}

/// `Changed` carries no payload: read [`JsonEditor::text`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JsonEditorEvent {
    Changed,
    Save,
}

/// The `EditorState` switches [`configure`] and [`apply_options`] set. gpui-base has no getters for
/// most of them, so they are data that tests can check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateOptions {
    pub language: &'static str,
    pub line_number: bool,
    pub soft_wrap: bool,
    /// `UCE:216`: always on, also in the viewer (the fold gutter stays without line numbers).
    pub folding: bool,
    pub searchable: bool,
    pub indent_guides: bool,
    pub smart_indent: bool,
    pub read_only: bool,
}

pub fn state_options(o: &JsonEditorOptions) -> StateOptions {
    StateOptions {
        language: o.mode.language(),
        line_number: o.line_numbers,
        soft_wrap: o.word_wrap,
        folding: true,
        searchable: o.builtin_find,
        indent_guides: false,
        smart_indent: true,
        read_only: o.read_only,
    }
}

fn configure(state: EditorState, o: &JsonEditorOptions) -> EditorState {
    let s = state_options(o);
    state
        .language(s.language)
        .line_number(s.line_number)
        .soft_wrap(s.soft_wrap)
        .folding(s.folding)
        .searchable(s.searchable)
        .indent_guides(s.indent_guides)
        .smart_indent(s.smart_indent)
}

/// Re-applies what can change at runtime (`set_options`).
fn apply_options(input: &mut EditorState, o: &JsonEditorOptions, window: &mut Window, cx: &mut Context<EditorState>) {
    let s = state_options(o);
    if input.language_name().as_ref() != s.language {
        input.set_highlighter(s.language, cx);
        if o.mode == TextMode::Plain {
            // The plain language has no highlighter, so nothing would clear the JSON fold candidates
            // (and the lines folded through them) the next layout.
            input.apply_highlighter_fold_candidates(Vec::new(), cx);
        }
    }
    input.set_soft_wrap(s.soft_wrap, window, cx);
    input.set_line_number(s.line_number, window, cx);
    input.set_searchable(s.searchable, cx);
    input.set_readonly(s.read_only, cx);
}

pub struct JsonEditor {
    input: Entity<EditorState>,
    look: EditorLook,
    theme_cache: Option<ResolvedEditorTheme>,
    options: JsonEditorOptions,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<JsonEditorEvent> for JsonEditor {}

impl JsonEditor {
    pub fn new(options: JsonEditorOptions, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut state = configure(EditorState::new(window, cx), &options);
            state.set_readonly(options.read_only, cx);
            state
        });
        let mut subscriptions = vec![cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.emit(JsonEditorEvent::Changed);
            }
        })];
        // The settings the SQL editor follows: font, size and theme.
        let look = match cx.try_global::<EditorSettingsView>().map(EditorLook::from_settings) {
            Some(look) => {
                subscriptions.push(cx.observe_global::<EditorSettingsView>(|this, cx| {
                    this.look = EditorLook::from_settings(cx.global::<EditorSettingsView>());
                    cx.notify();
                }));
                look
            }
            None => EditorLook::defaults(),
        };
        Self { input, look, theme_cache: None, options, _subscriptions: subscriptions }
    }

    /// The editor state, for hosts that drive the find engine themselves (`set_search_query`).
    pub fn input(&self) -> &Entity<EditorState> {
        &self.input
    }

    pub fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// RJE:78-83: a no-op when `text` equals the current text, so the caret is not reset. Emits no
    /// `Changed`.
    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        // The rope is borrowed: no copy of the document just to compare it.
        if *self.input.read(cx).text() == text {
            return;
        }
        self.input.update(cx, |input, cx| input.set_value(text.to_string(), window, cx));
        cx.notify();
    }

    pub fn set_options(&mut self, options: JsonEditorOptions, window: &mut Window, cx: &mut Context<Self>) {
        if self.options == options {
            return;
        }
        self.input.update(cx, |input, cx| apply_options(input, &options, window, cx));
        self.options = options;
        cx.notify();
    }

    pub fn options(&self) -> &JsonEditorOptions {
        &self.options
    }

    /// RJE:82-84. False when `builtin_find` is off.
    pub fn open_search(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.options.builtin_find {
            return false;
        }
        self.input.update(cx, |input, cx| input.open_search(false, cx));
        true
    }

    /// RJE:86-88 (byte offsets). False when out of range, reversed or not on a char boundary. Vue
    /// instead clamps both ends, takes a reversed range as anchor/head and returns `true` (`UCE:354-367`)
    /// and counts UTF-16 units: do not port a clamping or reversing call one-to-one (parity-gaps).
    pub fn select_range(
        &mut self,
        range: Range<usize>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let valid = {
            let text = self.input.read(cx).text();
            range.start <= range.end
                && range.end <= text.len()
                && text.is_char_boundary(range.start)
                && text.is_char_boundary(range.end)
        };
        if !valid {
            return false;
        }
        self.input.update(cx, |input, cx| {
            input.set_selected_range(range, cx);
            if focus {
                input.focus(window, cx);
            }
        });
        true
    }

    pub fn selected_range(&self, cx: &App) -> Range<usize> {
        self.input.read(cx).selected_range()
    }

    pub fn caret(&self, cx: &App) -> usize {
        self.input.read(cx).cursor()
    }

    fn save(&mut self, _: &SaveSql, _: &mut Window, cx: &mut Context<Self>) {
        // R4: consumed even while saving is disabled, so the workspace's handler never sees it.
        cx.stop_propagation();
        if !self.options.save_disabled {
            cx.emit(JsonEditorEvent::Save);
        }
    }
}

impl Focusable for JsonEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for JsonEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = ResolvedEditorTheme::current(&self.look, self.theme_cache.take(), cx);
        let mut style = theme.input_style(cx);
        let chrome = theme.chrome;
        self.theme_cache = Some(theme);
        let viewer = self.options.presentation == Presentation::Viewer;
        let background = if viewer {
            // RJE:96-98: `.cm-editor` and `.cm-gutters` are transparent.
            style.background = transparent_black();
            style.editor_gutter_background = Some(transparent_black());
            transparent_black()
        } else {
            chrome.background
        };
        let input = self.input.clone();
        let surface = div()
            .debug_selector(|| "json-editor-surface".into())
            .relative()
            .size_full()
            // gpui-component's `Input` projects the app theme's editor style while rendering; this
            // canvas comes first in prepaint order, so the editor paints with the editor theme
            // (the SqlEditor's trick).
            .child(
                canvas(move |_, _, cx| input.update(cx, |input, _| input.set_editor_style(style)), |_, _, _, _| {})
                    .absolute()
                    .size_0(),
            )
            .child(
                Editor::new(&self.input)
                    .readonly(self.options.read_only)
                    .h_full()
                    .font_family(self.look.resolved_font_family(cx))
                    .text_size(ds(self.look.font_size))
                    .line_height(gpui_kit::relative(EDITOR_LINE_HEIGHT))
                    .text_color(chrome.foreground)
                    .bg(background),
            );
        div()
            .key_context(CONTEXT)
            .debug_selector(|| "json-editor".into())
            .relative()
            .size_full()
            .on_action(cx.listener(Self::save))
            // RJE:100-107 scroller `padding-block: 0.75rem`, content `padding-right: 1rem`.
            .when(viewer, |d| d.pt(ds(12.)).pb(ds(12.)).pr(ds(16.)))
            .child(surface)
    }
}
