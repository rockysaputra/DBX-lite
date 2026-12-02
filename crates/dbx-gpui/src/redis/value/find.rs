//! The value find bar (P5.3 Task 3): `lib/common/textContentSearch.ts` (the pure helpers), the floating
//! `TextContentSearchBar.vue` and the state machine of `RedisValueViewer.vue:2540-2640`.
//!
//! R5: every text surface is a `JsonEditor`, so the active match is selected with `JsonEditor::select_range`
//! (focus stays in the find input) and the other matches are not highlighted; the panel is not draggable.

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::Focusable;
use gpui_kit::{div, prelude::*, App, Context, Entity, EventEmitter, KeyDownEvent, SharedString, Subscription, Window};

use crate::connection_dialog::widgets::{icon, icon_button, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::DbxTheme;
use crate::workspace::metrics::ds;

/// `TEXT_CONTENT_SEARCH_MATCH_LIMIT` (`TCS:2`).
pub const MATCH_LIMIT: usize = 1000;
/// `TEXT_CONTENT_SEARCH_FULL_HIGHLIGHT_MAX_CHARS` (`TCS:3`): above it the scan runs on the background executor.
pub const FULL_HIGHLIGHT_MAX_CHARS: usize = 256_000;

fn single(mut chars: impl Iterator<Item = char>) -> Option<char> {
    let first = chars.next()?;
    chars.next().is_none().then_some(first)
}

/// The simple case folding of `/giu` (`TCS:21`): one char to one char. `lower(upper(c))` while each step gives a
/// single char; `ı` (dotless i, no simple folding) stays. Equal classes are what matters, not the representative.
fn fold(c: char) -> char {
    if c == 'ı' {
        return c;
    }
    let upper = single(c.to_uppercase()).unwrap_or(c);
    single(upper.to_lowercase()).unwrap_or(upper)
}

/// `findTextContentMatches` (`TCS:15-28`): the byte ranges of the non-overlapping, case-folded occurrences of
/// `query`, at most `limit`. Vue's offsets are UTF-16 units: here they are bytes.
pub fn find_matches(text: &str, query: &str, limit: usize) -> Vec<Range<usize>> {
    if query.is_empty() || limit == 0 {
        return Vec::new();
    }
    let wanted: Vec<char> = query.chars().map(fold).collect();
    let mut matches = Vec::new();
    let mut at = 0;
    while at < text.len() && matches.len() < limit {
        let rest = &text[at..];
        let mut chars = rest.chars();
        let mut length = 0;
        let mut hit = true;
        for &want in &wanted {
            match chars.next() {
                Some(c) if fold(c) == want => length += c.len_utf8(),
                _ => {
                    hit = false;
                    break;
                }
            }
        }
        if hit {
            matches.push(at..at + length);
            at += length;
        } else {
            at += rest.chars().next().map_or(1, char::len_utf8);
        }
    }
    matches
}

/// `textContentSearchStatus` (`TCS:30-34`).
pub fn status(active: usize, count: usize, limited: bool) -> String {
    if count == 0 {
        return "0/0".to_owned();
    }
    if limited {
        format!("{}/{count}+", active + 1)
    } else {
        format!("{}/{count}", active + 1)
    }
}

/// `nextTextContentSearchMatchIndex` (`TCS:35-38`): wraps both ways.
pub fn next_index(current: usize, delta: i32, count: usize) -> usize {
    if count == 0 {
        return 0;
    }
    (current as i64 + i64::from(delta) + count as i64).rem_euclid(count as i64) as usize
}

/// The text a find runs over: a surface's own shared text, or a copy of an editor's.
#[derive(Clone)]
pub enum SearchText {
    Shared(Arc<str>),
    Owned(String),
}

impl SearchText {
    pub fn as_str(&self) -> &str {
        match self {
            SearchText::Shared(text) => text,
            SearchText::Owned(text) => text,
        }
    }
}

/// `valueSearchOpen`, `valueSearchQuery`, `valueSearchMatchIndex` and `valueSearchHasNavigated`
/// (`RVV:2540-2640`) as one pure state machine.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct FindState {
    pub open: bool,
    pub query: String,
    index: usize,
    has_navigated: bool,
}

impl FindState {
    /// `openValueSearch`: opens and forgets the navigation (the query stays, as the Vue input keeps it).
    pub fn open(&mut self) {
        self.open = true;
        self.has_navigated = false;
    }

    /// `closeValueSearch`: closes and clears everything.
    pub fn close(&mut self) {
        *self = FindState::default();
    }

    /// `watch(valueSearchQuery)` and `watch(contentSearchText)` (`:2644-2655`): back to the first match.
    pub fn reset_index(&mut self) {
        self.index = 0;
        self.has_navigated = false;
    }

    pub fn set_query(&mut self, query: &str) {
        self.query = query.to_owned();
        self.reset_index();
    }

    /// `contentSearchActiveIndex`.
    pub fn active(&self, count: usize) -> usize {
        if count == 0 {
            0
        } else {
            self.index.min(count - 1)
        }
    }

    /// `moveContentSearchMatch` (the Prev and Next buttons): always moves. The index to show, or none.
    pub fn step(&mut self, delta: i32, count: usize) -> Option<usize> {
        if count == 0 {
            return None;
        }
        self.index = next_index(self.active(count), delta, count);
        self.has_navigated = true;
        Some(self.index)
    }

    /// `activateValueSearchMatch` (Enter): the first press after typing activates the current match without
    /// moving (`:2574-2583`).
    pub fn activate(&mut self, delta: i32, count: usize) -> Option<usize> {
        if count == 0 {
            return None;
        }
        if !self.has_navigated {
            self.has_navigated = true;
            return Some(self.active(count));
        }
        self.step(delta, count)
    }
}

/// What the bar tells its host.
#[derive(Clone, PartialEq, Eq)]
pub enum FindBarEvent {
    QueryChanged(String),
    Prev,
    Next,
    /// Enter (+1) or Shift+Enter (-1).
    Activate(i32),
    Close,
}

// Rule 7: the search text is user data and never reaches a log; only its length does.
impl std::fmt::Debug for FindBarEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FindBarEvent::QueryChanged(query) => write!(f, "QueryChanged({} bytes)", query.len()),
            FindBarEvent::Prev => write!(f, "Prev"),
            FindBarEvent::Next => write!(f, "Next"),
            FindBarEvent::Activate(delta) => write!(f, "Activate({delta})"),
            FindBarEvent::Close => write!(f, "Close"),
        }
    }
}

impl std::fmt::Debug for FindState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FindState")
            .field("open", &self.open)
            .field("query_bytes", &self.query.len())
            .field("index", &self.index)
            .field("has_navigated", &self.has_navigated)
            .finish()
    }
}

/// `TextContentSearchBar.vue`: a find input, the status, previous, next and close.
pub struct FindBar {
    input: Entity<InputState>,
    status: SharedString,
    count: usize,
    query_present: bool,
    /// The text the last `QueryChanged` carried.
    last_query: String,
    _subscription: Subscription,
}

impl EventEmitter<FindBarEvent> for FindBar {}

impl FindBar {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = t(cx, "editor.search.find");
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let subscription = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| match event {
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                this.query_present = !text.is_empty();
                // Enter makes the input report a change again: only a different text is a new query.
                if this.last_query != text {
                    this.last_query = text.clone();
                    cx.emit(FindBarEvent::QueryChanged(text));
                }
                cx.notify();
            }
            // `@keydown.enter.prevent="onEnter"`: Shift+Enter goes back.
            InputEvent::PressEnter { shift, .. } => cx.emit(FindBarEvent::Activate(if *shift { -1 } else { 1 })),
            _ => {}
        });
        FindBar {
            input,
            status: "0/0".into(),
            count: 0,
            query_present: false,
            last_query: String::new(),
            _subscription: subscription,
        }
    }

    pub fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    pub fn status_text(&self) -> &str {
        &self.status
    }

    pub fn set_status(&mut self, status: String, count: usize, cx: &mut Context<Self>) {
        self.status = status.into();
        self.count = count;
        cx.notify();
    }

    /// `focusInput(select)`: the caret goes into the input, its text selected.
    pub fn focus_input(&mut self, select: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            input.focus(window, cx);
            if select {
                input.select_all(window, cx);
            }
        });
    }

    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.input.read(cx).focus_handle(cx).contains_focused(window, cx)
    }

    /// Types `text` into the input (test seam and paste target): it emits `QueryChanged` like typing.
    pub fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = text.to_owned();
        self.input.update(cx, |input, cx| input.set_value(value, window, cx));
        self.query_present = !text.is_empty();
        if self.last_query != text {
            self.last_query = text.to_owned();
            cx.emit(FindBarEvent::QueryChanged(text.to_owned()));
        }
        cx.notify();
    }
}

/// One viewer surface's find: the state machine, the matches over the surface's text and the bar entity.
#[derive(Default)]
pub struct FindSession {
    pub state: FindState,
    pub matches: Vec<Range<usize>>,
    pub limited: bool,
    /// `valueViewerSearchActive`: the last pointer-down was inside the viewer (`RVV:2627-2631`).
    pub surface_active: bool,
    scan_gen: u64,
    bar: Option<(Entity<FindBar>, Subscription)>,
}

impl FindSession {
    pub fn bar(&self) -> Option<&Entity<FindBar>> {
        self.bar.as_ref().map(|(bar, _)| bar)
    }
}

/// The find behaviour of a surface that owns a [`FindSession`] (`RVV:2540-2640`). The host says what text the
/// find runs over and how to show a match; the rest is shared.
pub trait FindHost: Sized + 'static {
    fn session(&self) -> &FindSession;
    fn session_mut(&mut self) -> &mut FindSession;
    /// `valueSearchSupported` for this surface right now.
    fn find_supported(&self) -> bool;
    /// `contentSearchText`: the surface's visible text.
    fn find_text(&self, cx: &App) -> Option<SearchText>;
    /// Shows the byte `range` without taking focus (`select_range(range, false)`). False when the surface has no
    /// editor (the hex table shows the status only).
    fn find_select(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> bool;

    /// Whether a new scan (typing in the bar or in the surface) selects its first match. False for the plain
    /// text editor: Vue only scrolls its `<textarea>` there (`scrollTextareaToMatch`, `RVV:2585-2590`, `:2612`),
    /// and a selection would be typed over by the next keystroke. Prev, Next and Enter always select.
    fn find_selects_on_refresh(&self) -> bool {
        true
    }

    /// `valueSearchOpen`: the auto-refresh pause rule reads it.
    fn find_is_open(&self) -> bool {
        self.session().state.open
    }

    fn find_overlay(&self) -> Option<gpui_kit::AnyView> {
        self.session().bar().map(|bar| bar.clone().into())
    }

    /// `openValueSearch`: the bar, its input focused with the text selected.
    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.find_supported() {
            return false;
        }
        let bar = match self.session().bar().cloned() {
            Some(bar) => bar,
            None => {
                let bar = cx.new(|cx| FindBar::new(window, cx));
                let subscription =
                    cx.subscribe_in(&bar, window, |this: &mut Self, _, event: &FindBarEvent, window, cx| {
                        this.on_find_event(event, window, cx)
                    });
                self.session_mut().bar = Some((bar.clone(), subscription));
                bar
            }
        };
        let session = self.session_mut();
        session.state.open();
        session.surface_active = true;
        bar.update(cx, |bar, cx| bar.focus_input(true, window, cx));
        self.find_refresh(window, cx);
        cx.notify();
        true
    }

    /// `closeValueSearch`.
    fn close_find(&mut self, cx: &mut Context<Self>) {
        let session = self.session_mut();
        session.state.close();
        session.matches.clear();
        session.limited = false;
        session.scan_gen += 1;
        session.bar = None;
        cx.notify();
    }

    /// `focusSearch` (`RVV:2622-2626`): only while the surface is active or the bar is already open.
    fn focus_find_if_active(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let session = self.session();
        if !session.surface_active && !session.state.open {
            return false;
        }
        self.open_find(window, cx)
    }

    fn on_find_event(&mut self, event: &FindBarEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FindBarEvent::QueryChanged(query) => {
                self.session_mut().state.set_query(query);
                self.find_refresh(window, cx);
            }
            FindBarEvent::Prev => self.find_step(-1, window, cx),
            FindBarEvent::Next => self.find_step(1, window, cx),
            FindBarEvent::Activate(delta) => self.find_activate(*delta, window, cx),
            FindBarEvent::Close => self.close_find(cx),
        }
    }

    /// The text or the query changed (`watch(valueSearchQuery)`, `watch(contentSearchText)`): back to the first
    /// match, a new scan, and the first match shown. Text above 256,000 chars scans on the background executor
    /// (rule 3).
    fn find_refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.session().state.open {
            return;
        }
        let text = self.find_text(cx);
        let session = self.session_mut();
        session.state.reset_index();
        session.scan_gen += 1;
        let (generation, query) = (session.scan_gen, session.state.query.clone());
        let Some(text) = text.filter(|_| !query.is_empty()) else {
            self.apply_matches(Vec::new(), window, cx);
            return;
        };
        if text.as_str().len() <= FULL_HIGHLIGHT_MAX_CHARS {
            let found = find_matches(text.as_str(), &query, MATCH_LIMIT);
            self.apply_matches(found, window, cx);
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            let found =
                cx.background_executor().spawn(async move { find_matches(text.as_str(), &query, MATCH_LIMIT) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                // A newer scan, or a closed bar, makes this one stale.
                if this.session().scan_gen == generation && this.session().state.open {
                    this.apply_matches(found, window, cx);
                }
            });
        })
        .detach();
    }

    fn apply_matches(&mut self, found: Vec<Range<usize>>, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session_mut();
        session.limited = found.len() >= MATCH_LIMIT;
        session.matches = found;
        self.update_find_status(cx);
        if self.find_selects_on_refresh() {
            self.show_active_match(window, cx);
        }
    }

    fn update_find_status(&mut self, cx: &mut Context<Self>) {
        let session = self.session();
        let count = session.matches.len();
        let text = status(session.state.active(count), count, session.limited);
        if let Some(bar) = session.bar().cloned() {
            bar.update(cx, |bar, cx| bar.set_status(text, count, cx));
        }
    }

    /// One `select_range` call per refresh, step or activation (it costs a gpui-base selection pass).
    fn show_active_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = self.session();
        let active = session.state.active(session.matches.len());
        if let Some(range) = session.matches.get(active).cloned() {
            self.find_select(range, window, cx);
        }
    }

    /// `moveContentSearchMatch`.
    fn find_step(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.session().matches.len();
        if self.session_mut().state.step(delta, count).is_some() {
            self.update_find_status(cx);
            self.show_active_match(window, cx);
        }
    }

    /// `activateValueSearchMatch`.
    fn find_activate(&mut self, delta: i32, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.session().matches.len();
        if self.session_mut().state.activate(delta, count).is_some() {
            self.update_find_status(cx);
            self.show_active_match(window, cx);
        }
    }
}

/// `h-7 w-7` ghost button with a 16 px icon.
fn nav_button(id: &'static str, name: IconName, disabled: bool, theme: &DbxTheme) -> gpui_kit::Stateful<gpui_kit::Div> {
    let button = icon_button(id, name, 28., 16., ButtonVariant::Ghost, disabled, theme);
    if disabled {
        button.opacity(0.4)
    } else {
        button.cursor_pointer()
    }
}

impl Render for FindBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let none = self.count == 0;
        let status_color = if self.query_present && none { theme.destructive } else { theme.muted_foreground };
        let prev = nav_button("redis-find-prev", IconName::ChevronUp, none, &theme);
        let next = nav_button("redis-find-next", IconName::ChevronDown, none, &theme);
        let close = nav_button("redis-find-close", IconName::X, false, &theme);
        div()
            .id("redis-find-bar")
            .debug_selector(|| "redis-find-bar".into())
            // `absolute right-3 top-3 z-50 flex flex-col rounded-lg border bg-popover p-1.5 shadow-xl`.
            .absolute()
            .right(ds(12.))
            .top(ds(12.))
            .flex()
            .flex_col()
            .gap(ds(4.))
            .p(ds(6.))
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .shadow_lg()
            .occlude()
            // Escape closes even when the input swallows the key.
            .capture_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    cx.emit(FindBarEvent::Close);
                }
            }))
            .child(
                h_flex()
                    .items_center()
                    .gap(ds(4.))
                    .child(div().flex_none().w(ds(28.)).h(ds(32.)).flex().items_center().justify_center().child(icon(
                        IconName::GripVertical,
                        16.,
                        theme.muted_foreground,
                    )))
                    .child(
                        div()
                            .debug_selector(|| "redis-find-input".into())
                            .flex_none()
                            .w(ds(256.))
                            .h(ds(32.))
                            .flex()
                            .items_center()
                            .rounded(theme.radius_md)
                            .border_1()
                            .border_color(theme.input)
                            .bg(theme.background)
                            .px(ds(4.))
                            .child(Input::new(&self.input).appearance(false).bordered(false).text_size(ds(14.))),
                    )
                    .child(
                        div()
                            .debug_selector(|| "redis-find-status".into())
                            .flex_none()
                            .min_w(ds(54.))
                            .text_center()
                            .text_size(ds(12.))
                            .line_height(ds(16.))
                            .text_color(status_color)
                            .child(self.status.clone()),
                    )
                    .child(prev.when(!none, |b| b.on_click(cx.listener(|_, _, _, cx| cx.emit(FindBarEvent::Prev)))))
                    .child(next.when(!none, |b| b.on_click(cx.listener(|_, _, _, cx| cx.emit(FindBarEvent::Next)))))
                    .child(close.on_click(cx.listener(|_, _, _, cx| cx.emit(FindBarEvent::Close)))),
            )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/redis-value-parity.json");

    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).expect("fixture is JSON")
    }

    /// Code points before byte `at`.
    fn code_points_before(text: &str, at: usize) -> usize {
        text[..at].chars().count()
    }

    #[test]
    fn find_cases_replay_fixture() {
        let fixture = fixture();
        let cases = fixture["find"].as_array().expect("find cases");
        assert!(cases.len() >= 30);
        for case in cases {
            let (name, text, query) =
                (case["name"].as_str().unwrap(), case["text"].as_str().unwrap(), case["query"].as_str().unwrap());
            let limit = case.get("limit").and_then(Value::as_u64).map_or(MATCH_LIMIT, |n| n as usize);
            let found = find_matches(text, query, limit);
            let expected = case["matches"].as_array().unwrap();
            assert_eq!(found.len(), expected.len(), "{name}: match count");
            for (range, want) in found.iter().zip(expected) {
                assert_eq!(&text[range.clone()], want["text"].as_str().unwrap(), "{name}: matched text");
                assert_eq!(
                    code_points_before(text, range.start),
                    want["startCp"].as_u64().unwrap() as usize,
                    "{name}: start"
                );
            }
        }
    }

    #[test]
    fn find_helpers_replay_fixture() {
        let fixture = fixture();
        let helpers = &fixture["searchHelpers"];
        assert_eq!(helpers["matchLimit"].as_u64().unwrap() as usize, MATCH_LIMIT);
        assert_eq!(helpers["fullHighlightMax"].as_u64().unwrap() as usize, FULL_HIGHLIGHT_MAX_CHARS);
        for case in helpers["status"].as_array().unwrap() {
            let got = status(
                case["active"].as_u64().unwrap() as usize,
                case["count"].as_u64().unwrap() as usize,
                case["limited"].as_bool().unwrap(),
            );
            assert_eq!(got, case["result"].as_str().unwrap());
        }
        for case in helpers["next"].as_array().unwrap() {
            let got = next_index(
                case["current"].as_u64().unwrap() as usize,
                case["delta"].as_i64().unwrap() as i32,
                case["count"].as_u64().unwrap() as usize,
            );
            assert_eq!(got as u64, case["result"].as_u64().unwrap());
        }
    }

    #[test]
    fn state_activates_before_moving() {
        let mut state = FindState::default();
        state.open();
        state.set_query("x");
        assert_eq!(state.activate(1, 3), Some(0), "the first Enter shows the current match");
        assert_eq!(state.activate(1, 3), Some(1));
        assert_eq!(state.activate(-1, 3), Some(0));
        assert_eq!(state.activate(-1, 3), Some(2), "wraps");
        state.set_query("xy");
        assert_eq!(state.activate(1, 3), Some(0), "typing starts over");
        assert_eq!(state.step(1, 0), None);
        state.close();
        assert_eq!(state, FindState::default());
    }

    #[test]
    fn debug_prints_lengths_only() {
        let mut state = FindState::default();
        state.set_query("secret-needle");
        assert!(!format!("{state:?}").contains("secret"));
        assert!(!format!("{:?}", FindBarEvent::QueryChanged("secret-needle".into())).contains("secret"));
    }

    #[test]
    fn status_marks_a_limited_count() {
        assert_eq!(status(0, 0, false), "0/0");
        assert_eq!(status(2, 5, false), "3/5");
        assert_eq!(status(0, 1000, true), "1/1000+");
    }
}
