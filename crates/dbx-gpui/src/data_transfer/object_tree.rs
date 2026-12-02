//! `components/transfer/ObjectSelectionTree.vue` (`OST`): the search box, the Select all / Deselect
//! all button and one card per object kind with a tri-state header checkbox, the items and, for a
//! group over [`VIRTUALIZED_GROUP_ITEM_LIMIT`] items, a virtualized list.
//!
//! The pure half (search ranking, bulk select, tri-state, the expansion rules) works on plain
//! `(kind, names)` lists; [`ObjectSelectionTree`] is the view over it. A selection never holds an
//! empty entry (`updateSelection` deletes the key, OST:96-104).

use std::collections::HashSet;
use std::ops::Range;

use dbx_core::transfer::TransferObjectKind;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    div, prelude::*, uniform_list, AnyElement, Context, Entity, EventEmitter, FontWeight, ScrollHandle, SharedString,
    Subscription, Window,
};

use super::library::kind_name;
use super::model::object_kind_label_key;
use crate::connection_dialog::widgets::{button_frame, icon, ButtonVariant};
use crate::i18n::t;
use crate::icons::IconName;
use crate::theme::{tailwind, with_opacity, DbxTheme};
use crate::workspace::metrics::ds;

/// `VIRTUALIZED_GROUP_ITEM_LIMIT` (OST:19): a group above this is collapsed until expanded or matched
/// and drawn through a virtual list.
pub const VIRTUALIZED_GROUP_ITEM_LIMIT: usize = 200;
/// `OBJECT_ITEM_HEIGHT` (OST:20).
pub const OBJECT_ITEM_HEIGHT: f32 = 28.;
/// `OBJECT_LIST_HEIGHT` (OST:21).
pub const OBJECT_LIST_HEIGHT: f32 = 200.;
/// `max-h-[240px]` of the scroll area (OST:268).
const SCROLL_MAX_HEIGHT: f32 = 240.;

/// One kind with its names.
pub type Groups = Vec<(TransferObjectKind, Vec<String>)>;

// ---------------------------------------------------------------------------------------------
// The pure half
// ---------------------------------------------------------------------------------------------

/// `GroupCheck`: the header checkbox (`groupSelectionState`, OST:239-246).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupCheck {
    None,
    Partial,
    All,
}

/// `searchQuery` (OST:44): trimmed and lower-cased.
fn normalize_query(query: &str) -> String {
    query.trim().to_lowercase()
}

fn is_virtualized(items: &[String]) -> bool {
    items.len() > VIRTUALIZED_GROUP_ITEM_LIMIT
}

fn selected_names(sel: &[(TransferObjectKind, Vec<String>)], kind: TransferObjectKind) -> &[String] {
    sel.iter().find(|(existing, _)| *existing == kind).map(|(_, names)| names.as_slice()).unwrap_or(&[])
}

/// `updateSelection` (OST:92-104): an empty list removes the entry.
fn set_selection_of(sel: &mut Groups, kind: TransferObjectKind, names: Vec<String>) {
    match sel.iter().position(|(existing, _)| *existing == kind) {
        Some(index) if names.is_empty() => {
            sel.remove(index);
        }
        Some(index) => sel[index].1 = names,
        None if names.is_empty() => {}
        None => sel.push((kind, names)),
    }
}

/// `filteredGroups` (OST:128-147): with a query every group keeps its prefix matches, then its
/// substring matches, each in the group's own order.
pub fn filtered_groups(groups: &[(TransferObjectKind, Vec<String>)], query: &str) -> Groups {
    let query = normalize_query(query);
    if query.is_empty() {
        return groups.to_vec();
    }
    groups
        .iter()
        .map(|(kind, items)| {
            let mut prefix = Vec::new();
            let mut substring = Vec::new();
            for name in items {
                let lower = name.to_lowercase();
                if lower.starts_with(&query) {
                    prefix.push(name.clone());
                } else if lower.contains(&query) {
                    substring.push(name.clone());
                }
            }
            prefix.extend(substring);
            (*kind, prefix)
        })
        .collect()
}

/// `toggleItem` (OST:106-110).
pub fn toggle_item(sel: &mut Groups, kind: TransferObjectKind, item: &str) {
    let current = selected_names(sel, kind);
    let next: Vec<String> = if current.iter().any(|name| name == item) {
        current.iter().filter(|name| name.as_str() != item).cloned().collect()
    } else {
        current.iter().cloned().chain(std::iter::once(item.to_string())).collect()
    };
    set_selection_of(sel, kind, next);
}

/// `toggleGroupAll` (OST:112-126): unchecks only the visible items when all of them are checked, else
/// checks the visible ones on top of the (possibly hidden) selection.
pub fn toggle_group_visible(sel: &mut Groups, kind: TransferObjectKind, visible: &[String]) {
    let current = selected_names(sel, kind).to_vec();
    let chosen: HashSet<&String> = current.iter().collect();
    let all_selected = !visible.is_empty() && visible.iter().all(|item| chosen.contains(item));
    let next = if all_selected {
        let hidden_from_toggle: HashSet<&String> = visible.iter().collect();
        current.into_iter().filter(|name| !hidden_from_toggle.contains(name)).collect()
    } else {
        let mut merged = current;
        let mut seen: HashSet<String> = merged.iter().cloned().collect();
        for item in visible {
            if seen.insert(item.clone()) {
                merged.push(item.clone());
            }
        }
        merged
    };
    set_selection_of(sel, kind, next);
}

/// `selectAllEnabled` (OST:189-196): the visible items of every enabled group, merged into the
/// selection (hidden selections stay).
pub fn select_all_visible(
    sel: &mut Groups,
    visible: &[(TransferObjectKind, Vec<String>)],
    disabled: &[TransferObjectKind],
) {
    for (kind, items) in visible {
        if disabled.contains(kind) {
            continue;
        }
        toggle_merge(sel, *kind, items);
    }
}

fn toggle_merge(sel: &mut Groups, kind: TransferObjectKind, items: &[String]) {
    let mut merged = selected_names(sel, kind).to_vec();
    let mut seen: HashSet<String> = merged.iter().cloned().collect();
    for item in items {
        if seen.insert(item.clone()) {
            merged.push(item.clone());
        }
    }
    set_selection_of(sel, kind, merged);
}

/// `deselectAll` (OST:198-212): clears the visible items of every enabled group; selections hidden by
/// the search or inside disabled groups stay.
pub fn deselect_all_visible(
    sel: &mut Groups,
    visible: &[(TransferObjectKind, Vec<String>)],
    disabled: &[TransferObjectKind],
) {
    for (kind, items) in visible {
        if disabled.contains(kind) {
            continue;
        }
        let shown: HashSet<&String> = items.iter().collect();
        let kept: Vec<String> =
            selected_names(sel, *kind).iter().filter(|name| !shown.contains(name)).cloned().collect();
        set_selection_of(sel, *kind, kept);
    }
}

/// `allVisibleEnabledSelected` (OST:220-229): every visible item of at least one enabled group is selected.
pub fn all_visible_enabled_selected(
    sel: &[(TransferObjectKind, Vec<String>)],
    visible: &[(TransferObjectKind, Vec<String>)],
    disabled: &[TransferObjectKind],
) -> bool {
    let mut any = false;
    for (kind, items) in visible {
        if disabled.contains(kind) || items.is_empty() {
            continue;
        }
        any = true;
        // A set: a group of 40 000 selected names is checked on every frame.
        let selected: HashSet<&String> = selected_names(sel, *kind).iter().collect();
        if !items.iter().all(|item| selected.contains(item)) {
            return false;
        }
    }
    any
}

/// `groupSelectionState` (OST:239-246) over the visible items.
pub fn group_check(
    sel: &[(TransferObjectKind, Vec<String>)],
    kind: TransferObjectKind,
    visible: &[String],
) -> GroupCheck {
    if visible.is_empty() {
        return GroupCheck::None;
    }
    let selected: HashSet<&String> = selected_names(sel, kind).iter().collect();
    let count = visible.iter().filter(|item| selected.contains(item)).count();
    if count == 0 {
        GroupCheck::None
    } else if count == visible.len() {
        GroupCheck::All
    } else {
        GroupCheck::Partial
    }
}

/// The `props.groups` watcher (OST:151-189): groups arriving later keep their expansion; a group that
/// just grew past the limit collapses unless a search is active; a group is auto-expanded when small, or
/// large with a visible search match.
pub fn next_expanded(
    prev: &HashSet<TransferObjectKind>,
    old: &[(TransferObjectKind, Vec<String>)],
    new: &[(TransferObjectKind, Vec<String>)],
    query: &str,
) -> HashSet<TransferObjectKind> {
    let query = normalize_query(query);
    let current: HashSet<TransferObjectKind> = new.iter().map(|(kind, _)| *kind).collect();
    let mut next: HashSet<TransferObjectKind> = prev.intersection(&current).copied().collect();
    let visible = filtered_groups(new, &query);
    for (kind, items) in new {
        let previous = old.iter().find(|(existing, _)| existing == kind);
        let became_virtualized = is_virtualized(items) && previous.is_none_or(|(_, before)| !is_virtualized(before));
        if became_virtualized && query.is_empty() {
            next.remove(kind);
        } else if !next.contains(kind) && should_auto_expand(*kind, items, &visible, &query) {
            next.insert(*kind);
        }
    }
    next
}

/// `shouldAutoExpandGroup` (OST:149-153).
fn should_auto_expand(kind: TransferObjectKind, items: &[String], visible: &Groups, query: &str) -> bool {
    if !is_virtualized(items) {
        return true;
    }
    let shown = visible.iter().find(|(existing, _)| *existing == kind).map_or(0, |(_, items)| items.len());
    !query.is_empty() && shown > 0
}

/// The `searchQuery` watcher (OST:171-181): a query reveals every group that still has an item.
pub fn expand_for_search(
    expanded: &HashSet<TransferObjectKind>,
    visible: &[(TransferObjectKind, Vec<String>)],
    query: &str,
) -> HashSet<TransferObjectKind> {
    let mut next = expanded.clone();
    if normalize_query(query).is_empty() {
        return next;
    }
    for (kind, items) in visible {
        if !items.is_empty() {
            next.insert(*kind);
        }
    }
    next
}

// ---------------------------------------------------------------------------------------------
// The view
// ---------------------------------------------------------------------------------------------

/// What the tree tells its owner.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ObjectTreeEvent {
    /// `update:modelValue`: the user changed the selection (read it with [`ObjectSelectionTree::selection`]).
    Changed,
}

pub struct ObjectSelectionTree {
    groups: Groups,
    /// [`filtered_groups`] of `groups` under the query, kept so a frame does not re-filter 40 000 names.
    filtered: Groups,
    selection: Groups,
    disabled: Vec<TransferObjectKind>,
    /// The one hint every disabled group shows (`disabledHints`, DTD:129-136).
    hint: SharedString,
    search: Entity<InputState>,
    /// The raw text of the search box.
    search_text: String,
    expanded: HashSet<TransferObjectKind>,
    loading: bool,
    scroll: ScrollHandle,
    _subscription: Subscription,
}

impl EventEmitter<ObjectTreeEvent> for ObjectSelectionTree {}

impl ObjectSelectionTree {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t(cx, "transfer.searchObjects")));
        let subscription = cx.subscribe(&search, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                this.apply_search(text, cx);
            }
        });
        Self {
            groups: Vec::new(),
            filtered: Vec::new(),
            selection: Vec::new(),
            disabled: Vec::new(),
            hint: SharedString::default(),
            search,
            search_text: String::new(),
            expanded: HashSet::new(),
            loading: false,
            scroll: ScrollHandle::new(),
            _subscription: subscription,
        }
    }

    /// `props.groups` changing (OST:151-189).
    pub fn set_groups(&mut self, groups: Groups, cx: &mut Context<Self>) {
        self.expanded = next_expanded(&self.expanded, &self.groups, &groups, &self.search_text);
        self.groups = groups;
        self.filtered = filtered_groups(&self.groups, &self.search_text);
        cx.notify();
    }

    /// `props.modelValue`, set by the owner (no event).
    pub fn set_selection(&mut self, selection: Groups, cx: &mut Context<Self>) {
        self.selection = selection.into_iter().filter(|(_, names)| !names.is_empty()).collect();
        cx.notify();
    }

    pub fn selection(&self) -> &[(TransferObjectKind, Vec<String>)] {
        &self.selection
    }

    /// `props.disabledGroups` and the hint they all show.
    pub fn set_disabled(
        &mut self,
        disabled: Vec<TransferObjectKind>,
        hint: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.disabled = disabled;
        self.hint = hint.into();
        cx.notify();
    }

    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<Self>) {
        if self.loading != loading {
            self.loading = loading;
            cx.notify();
        }
    }

    /// The search text, set by the owner (the swap clears it, DTD:759).
    pub fn set_search(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_search(text.to_string(), cx);
        self.search.update(cx, |input, cx| input.set_value(text.to_string(), window, cx));
    }

    pub fn search_text(&self) -> &str {
        &self.search_text
    }

    pub fn groups(&self) -> &[(TransferObjectKind, Vec<String>)] {
        &self.groups
    }

    /// The groups under the search (`filteredGroups`).
    pub fn visible_groups(&self) -> &[(TransferObjectKind, Vec<String>)] {
        &self.filtered
    }

    pub fn is_expanded(&self, kind: TransferObjectKind) -> bool {
        self.expanded.contains(&kind)
    }

    pub fn is_disabled(&self, kind: TransferObjectKind) -> bool {
        self.disabled.contains(&kind)
    }

    /// The header checkbox of `kind` over its visible items.
    pub fn check_state(&self, kind: TransferObjectKind) -> GroupCheck {
        group_check(&self.selection, kind, self.visible_items(kind))
    }

    /// The bulk button shows "Deselect All" (`allVisibleEnabledSelected`).
    pub fn shows_deselect_all(&self) -> bool {
        all_visible_enabled_selected(&self.selection, &self.filtered, &self.disabled)
    }

    fn visible_items(&self, kind: TransferObjectKind) -> &[String] {
        self.filtered.iter().find(|(existing, _)| *existing == kind).map(|(_, items)| items.as_slice()).unwrap_or(&[])
    }

    fn apply_search(&mut self, text: String, cx: &mut Context<Self>) {
        if text == self.search_text {
            return;
        }
        self.search_text = text;
        self.filtered = filtered_groups(&self.groups, &self.search_text);
        self.expanded = expand_for_search(&self.expanded, &self.filtered, &self.search_text);
        cx.notify();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(ObjectTreeEvent::Changed);
        cx.notify();
    }

    /// `toggleGroup` (OST:57-65).
    pub fn toggle_expanded(&mut self, kind: TransferObjectKind, cx: &mut Context<Self>) {
        if !self.expanded.remove(&kind) {
            self.expanded.insert(kind);
        }
        cx.notify();
    }

    /// The header checkbox: a disabled group ignores it.
    pub fn toggle_group(&mut self, kind: TransferObjectKind, cx: &mut Context<Self>) {
        if self.is_disabled(kind) {
            return;
        }
        let visible = self.visible_items(kind).to_vec();
        toggle_group_visible(&mut self.selection, kind, &visible);
        self.changed(cx);
    }

    /// An item checkbox: a disabled group ignores it.
    pub fn toggle_item(&mut self, kind: TransferObjectKind, item: &str, cx: &mut Context<Self>) {
        if self.is_disabled(kind) {
            return;
        }
        toggle_item(&mut self.selection, kind, item);
        self.changed(cx);
    }

    /// The bulk button.
    pub fn toggle_all(&mut self, cx: &mut Context<Self>) {
        if self.shows_deselect_all() {
            deselect_all_visible(&mut self.selection, &self.filtered, &self.disabled);
        } else {
            select_all_visible(&mut self.selection, &self.filtered, &self.disabled);
        }
        self.changed(cx);
    }
}

fn check_box(checked: bool, theme: &DbxTheme, size: f32) -> gpui_kit::Svg {
    if checked {
        icon(IconName::SquareCheckBig, size, theme.primary)
    } else {
        icon(IconName::Square, size, theme.muted_foreground)
    }
}

impl ObjectSelectionTree {
    /// One item row (OST:310-313): `flex cursor-pointer items-center gap-2 rounded px-1.5 text-xs`.
    fn item_row(
        &self,
        kind: TransferObjectKind,
        name: &str,
        height: Option<f32>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let disabled = self.is_disabled(kind);
        let checked = selected_names(&self.selection, kind).iter().any(|item| item == name);
        let selector = format!("transfer-item-{}-{name}", kind_name(kind));
        let hover = with_opacity(theme.muted, 0.7);
        let target = name.to_string();
        h_flex()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .w_full()
            .min_w_0()
            .items_center()
            .gap(ds(8.))
            .rounded(ds(4.))
            .px(ds(6.))
            .map(|row| match height {
                Some(height) => row.h(ds(height)),
                None => row.py(ds(4.)),
            })
            .text_size(ds(12.))
            .line_height(ds(16.))
            .map(
                |row| {
                    if disabled {
                        row.opacity(0.5)
                    } else {
                        row.cursor_pointer().hover(move |style| style.bg(hover))
                    }
                },
            )
            .child(check_box(checked, &theme, 14.))
            .child(div().min_w_0().truncate().text_color(with_opacity(theme.foreground, 0.8)).child(name.to_string()))
            .when(!disabled, |row| row.on_click(cx.listener(move |this, _, _, cx| this.toggle_item(kind, &target, cx))))
            .into_any_element()
    }

    fn render_group(&self, kind: TransferObjectKind, cx: &mut Context<Self>) -> AnyElement {
        let theme = DbxTheme::get(cx);
        let disabled = self.is_disabled(kind);
        let expanded = self.is_expanded(kind);
        let state = self.check_state(kind);
        let key = kind_name(kind);
        let count = selected_names(&self.selection, kind).len();
        let total = self.groups.iter().find(|(existing, _)| *existing == kind).map_or(0, |(_, items)| items.len());
        let label = t(cx, object_kind_label_key(kind));
        let toggle_id = format!("transfer-group-toggle-{key}");
        let toggle_selector = toggle_id.clone();
        let expand_id = format!("transfer-group-expand-{key}");
        let expand_selector = expand_id.clone();
        let label_id = format!("transfer-group-label-{key}");
        let group_selector = format!("transfer-group-{key}");

        // `CheckSquare` / `MinusSquare` / `Square` `h-4 w-4` (OST:279-281). There is no minus-square icon
        // in the bundle: the partial state is the empty square with a primary bar.
        let checkbox = match state {
            GroupCheck::All => icon(IconName::SquareCheckBig, 16., theme.primary).into_any_element(),
            GroupCheck::Partial => div()
                .relative()
                .size(ds(16.))
                .flex_shrink_0()
                .child(icon(IconName::Square, 16., theme.primary))
                .child(div().absolute().left(ds(4.)).top(ds(7.)).w(ds(8.)).h(ds(2.)).rounded(ds(1.)).bg(theme.primary))
                .into_any_element(),
            GroupCheck::None => icon(IconName::Square, 16., theme.muted_foreground).into_any_element(),
        };

        let header = h_flex()
            .items_center()
            .gap(ds(8.))
            .px(ds(4.))
            .py(ds(2.))
            .child(
                h_flex()
                    .id(SharedString::from(toggle_id))
                    .debug_selector(move || toggle_selector.clone())
                    .flex_shrink_0()
                    .items_center()
                    .gap(ds(8.))
                    .when(!disabled, |button| {
                        button.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.toggle_group(kind, cx)))
                    })
                    .child(checkbox),
            )
            .child(
                div()
                    .id(SharedString::from(label_id.clone()))
                    .debug_selector(move || label_id.clone())
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(with_opacity(theme.foreground, 0.9))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_expanded(kind, cx)))
                    .child(label),
            )
            .child(
                // `text-[10px] px-1 py-0.5 rounded-full bg-muted/60 font-mono`.
                div()
                    .flex_shrink_0()
                    .rounded(ds(999.))
                    .px(ds(4.))
                    .py(ds(2.))
                    .bg(with_opacity(theme.muted, 0.6))
                    .text_size(ds(10.))
                    .line_height(ds(12.))
                    .font_family("monospace")
                    .text_color(theme.muted_foreground)
                    .child(format!("{count}/{total}")),
            )
            .when(disabled && !self.hint.is_empty(), |row| {
                let amber = tailwind("amber-700");
                let selector = format!("transfer-group-hint-{key}");
                row.child(
                    div()
                        .debug_selector(move || selector.clone())
                        .flex_shrink_0()
                        .rounded(ds(4.))
                        .border_1()
                        .border_color(with_opacity(tailwind("amber-500"), 0.2))
                        .bg(with_opacity(tailwind("amber-500"), 0.1))
                        .px(ds(6.))
                        .py(ds(2.))
                        .text_size(ds(10.))
                        .line_height(ds(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(amber)
                        .child(self.hint.clone()),
                )
            })
            .child(
                div()
                    .id(SharedString::from(expand_id))
                    .debug_selector(move || expand_selector.clone())
                    .flex_shrink_0()
                    .p(ds(2.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_expanded(kind, cx)))
                    .child(icon(
                        if expanded { IconName::ChevronDown } else { IconName::ChevronRight },
                        14.,
                        with_opacity(theme.muted_foreground, 0.8),
                    )),
            );

        let body: Option<AnyElement> = expanded.then(|| {
            let items = self.visible_items(kind);
            if items.is_empty() {
                // OST:306: the hard-coded "无匹配" is the shared "No results" text.
                return div()
                    .pl(ds(24.))
                    .pr(ds(4.))
                    .mt(ds(4.))
                    .px(ds(4.))
                    .py(ds(4.))
                    .text_size(ds(12.))
                    .line_height(ds(16.))
                    .text_color(theme.muted_foreground)
                    .child(t(cx, "common.noResults"))
                    .into_any_element();
            }
            if is_virtualized(items) {
                let count = items.len();
                return div()
                    .pl(ds(24.))
                    .pr(ds(4.))
                    .mt(ds(4.))
                    .h(ds(OBJECT_LIST_HEIGHT))
                    .child(
                        uniform_list(
                            SharedString::from(format!("transfer-object-list-{key}")),
                            count,
                            cx.processor(move |this: &mut Self, range: Range<usize>, _, cx| {
                                let names: Vec<String> =
                                    this.visible_items(kind).get(range).map(<[String]>::to_vec).unwrap_or_default();
                                names
                                    .iter()
                                    .map(|name| this.item_row(kind, name, Some(OBJECT_ITEM_HEIGHT), cx))
                                    .collect()
                            }),
                        )
                        .h_full(),
                    )
                    .into_any_element();
            }
            v_flex()
                .gap(ds(2.))
                .pl(ds(24.))
                .pr(ds(4.))
                .mt(ds(4.))
                .children(items.iter().map(|name| self.item_row(kind, name, None, cx)).collect::<Vec<_>>())
                .into_any_element()
        });

        v_flex()
            .debug_selector(move || group_selector.clone())
            .rounded(ds(8.))
            .border_1()
            .border_color(with_opacity(theme.border, 0.6))
            .bg(with_opacity(theme.card, 0.6))
            .p(ds(6.))
            .when(disabled, |card| card.opacity(0.5))
            .child(header)
            .children(body)
            .into_any_element()
    }
}

impl Render for ObjectSelectionTree {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = DbxTheme::get(cx);
        let deselect = self.shows_deselect_all();
        let bulk_label = t(cx, if deselect { "transfer.deselectAll" } else { "transfer.selectAll" });
        // `h-8 pl-8 pr-2.5 text-xs` behind a 14 px `Search` icon (OST:244-254).
        let search = div().debug_selector(|| "transfer-object-search".into()).relative().flex_1().min_w_0().child(
            Styled::h(Input::new(&self.search), ds(32.)).text_size(ds(12.)).rounded(theme.radius_md).prefix(icon(
                IconName::Search,
                14.,
                with_opacity(theme.muted_foreground, 0.6),
            )),
        );
        let bulk = button_frame("transfer-object-bulk", ButtonVariant::Outline, false, &theme)
            .h(ds(28.))
            .px(ds(10.))
            .text_size(ds(12.8))
            .line_height(ds(16.))
            .child(bulk_label)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_all(cx)));
        let top = h_flex().flex_shrink_0().items_center().gap(ds(8.)).child(search).child(bulk);

        let body: AnyElement = if self.loading {
            centered_message("transfer-object-loading", t(cx, "common.loading"), &theme)
        } else if self.groups.is_empty() {
            centered_message("transfer-object-empty", t(cx, "transfer.noObjects"), &theme)
        } else {
            let kinds: Vec<TransferObjectKind> = self.filtered.iter().map(|(kind, _)| *kind).collect();
            let cards: Vec<AnyElement> = kinds.into_iter().map(|kind| self.render_group(kind, cx)).collect();
            // `max-h-[240px] gap-1.5 overflow-y-auto rounded-md border border-border/80 bg-muted/10 p-1.5 mr-4`.
            v_flex()
                .id("transfer-object-scroll")
                .debug_selector(|| "transfer-object-scroll".into())
                .flex_1()
                .min_h_0()
                .max_h(ds(SCROLL_MAX_HEIGHT))
                .gap(ds(6.))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .mr(ds(16.))
                .rounded(theme.radius_md)
                .border_1()
                .border_color(with_opacity(theme.border, 0.8))
                .bg(with_opacity(theme.muted, 0.1))
                .p(ds(6.))
                .children(cards)
                .into_any_element()
        };

        v_flex().flex_1().min_h_0().gap(ds(10.)).child(top).child(body)
    }
}

fn centered_message(selector: &'static str, text: SharedString, theme: &DbxTheme) -> AnyElement {
    div()
        .debug_selector(move || selector.into())
        .py(ds(16.))
        .flex()
        .justify_center()
        .text_size(ds(14.))
        .line_height(ds(20.))
        .text_color(theme.muted_foreground)
        .child(text)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use TransferObjectKind::{Function, Sequence, Table, View};

    use super::*;

    fn g(kind: TransferObjectKind, items: &[&str]) -> (TransferObjectKind, Vec<String>) {
        (kind, items.iter().map(|item| item.to_string()).collect())
    }

    fn views() -> (TransferObjectKind, Vec<String>) {
        g(View, &["v1", "v2", "v3"])
    }

    fn functions() -> (TransferObjectKind, Vec<String>) {
        g(Function, &["f1", "f2"])
    }

    fn tables() -> (TransferObjectKind, Vec<String>) {
        g(Table, &["t1", "t2"])
    }

    fn of(sel: &[(TransferObjectKind, Vec<String>)], kind: TransferObjectKind) -> Vec<String> {
        selected_names(sel, kind).to_vec()
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    /// OSTS "toggles all items of a group through the group header checkbox".
    #[test]
    fn group_header_toggles_all_items() {
        let mut sel = Vec::new();
        let (kind, items) = views();
        toggle_group_visible(&mut sel, kind, &items);
        assert_eq!(of(&sel, View), strings(&["v1", "v2", "v3"]));
        toggle_group_visible(&mut sel, kind, &items);
        assert!(sel.is_empty(), "an emptied selection leaves no entry");
    }

    /// OSTS "group toggle under a search only touches the visible items".
    #[test]
    fn group_toggle_under_search_touches_only_visible() {
        let mut sel = vec![views()];
        let visible = filtered_groups(&[views()], "v2");
        toggle_group_visible(&mut sel, View, &visible[0].1);
        assert_eq!(of(&sel, View), strings(&["v1", "v3"]));
    }

    /// OSTS "search ranks exact-prefix matches before mid-name matches".
    #[test]
    fn search_ranks_prefix_before_substring() {
        let groups = [g(Table, &["abc_users", "users_archive", "xuser_log", "user_log"])];
        let visible = filtered_groups(&groups, "user");
        assert_eq!(visible[0].1, strings(&["users_archive", "user_log", "abc_users", "xuser_log"]));
        assert_eq!(filtered_groups(&groups, "  ").len(), 1, "a blank query filters nothing");
        assert_eq!(filtered_groups(&groups, "  ")[0].1.len(), 4);
        assert_eq!(filtered_groups(&groups, "USER")[0].1.len(), 4, "the query is case-insensitive");
    }

    /// OSTS "deselect all only clears visible enabled selections, keeping hidden ones".
    #[test]
    fn deselect_all_keeps_hidden_selections() {
        let mut sel = vec![g(View, &["v1", "v2", "v3"]), g(Function, &["f1", "f2"])];
        let visible = filtered_groups(&[views(), functions()], "v1");
        deselect_all_visible(&mut sel, &visible, &[]);
        assert_eq!(of(&sel, View), strings(&["v2", "v3"]));
        assert_eq!(of(&sel, Function), strings(&["f1", "f2"]), "f1/f2 were not visible, the group has no match");
    }

    /// OSTS "deselect all skips disabled groups entirely".
    #[test]
    fn deselect_all_skips_disabled_groups() {
        let mut sel = vec![g(Table, &["t1", "t2"]), g(View, &["v1", "v2"])];
        deselect_all_visible(&mut sel, &[tables(), views()], &[View]);
        assert!(of(&sel, Table).is_empty());
        assert_eq!(of(&sel, View), strings(&["v1", "v2"]));
    }

    /// OSTS "select all only selects visible enabled groups, merging hidden selections".
    #[test]
    fn select_all_merges_hidden_selections() {
        let mut sel = vec![g(View, &["v1"])];
        let visible = filtered_groups(&[views(), functions()], "v2");
        select_all_visible(&mut sel, &visible, &[]);
        assert_eq!(of(&sel, View), strings(&["v1", "v2"]));
        assert!(of(&sel, Function).is_empty(), "no visible function, no entry");
    }

    /// OSTS "select all skips disabled groups".
    #[test]
    fn select_all_skips_disabled_groups() {
        let mut sel = Vec::new();
        select_all_visible(&mut sel, &[tables(), views()], &[View]);
        assert_eq!(of(&sel, Table), strings(&["t1", "t2"]));
        assert!(of(&sel, View).is_empty());
    }

    /// OSTS "shows select-all while some visible enabled items are still unselected".
    #[test]
    fn shows_select_all_while_some_visible_unselected() {
        let sel = vec![g(Table, &["t1", "t2"]), g(View, &["v1"])];
        assert!(!all_visible_enabled_selected(&sel, &[tables(), views()], &[]));
    }

    /// OSTS "shows deselect-all only when every visible enabled item is selected".
    #[test]
    fn shows_deselect_all_only_when_every_visible_enabled_selected() {
        let mut sel = vec![g(View, &["v1", "v2", "v3"]), g(Function, &["f1", "f2"])];
        let all = [views(), functions()];
        assert!(all_visible_enabled_selected(&sel, &all, &[]));
        deselect_all_visible(&mut sel, &all, &[]);
        assert!(sel.is_empty());
        assert!(!all_visible_enabled_selected(&sel, &all, &[]), "back to select-all");
    }

    /// OSTS "search-filtered view: all visible items selected still shows deselect-all".
    #[test]
    fn filtered_view_all_selected_shows_deselect() {
        let sel = vec![g(View, &["v1", "v2", "v3"]), g(Function, &["f1"])];
        let all = [views(), functions()];
        assert!(all_visible_enabled_selected(&sel, &filtered_groups(&all, "1"), &[]), "only v1 and f1 are visible");
        let none = filtered_groups(&all, "zzz-no-match");
        assert!(!all_visible_enabled_selected(&sel, &none, &[]), "only hidden selections remain");
    }

    /// OSTS "hidden selections in disabled groups do not surface the deselect button".
    #[test]
    fn hidden_selections_in_disabled_groups_do_not_show_deselect() {
        let sel = vec![g(View, &["v1", "v2"])];
        assert!(!all_visible_enabled_selected(&sel, &[tables(), views()], &[View]));
    }

    /// OSTS "item checkbox toggles a single selection".
    #[test]
    fn item_toggle_single() {
        let mut sel = Vec::new();
        toggle_item(&mut sel, View, "v2");
        assert_eq!(of(&sel, View), strings(&["v2"]));
        toggle_item(&mut sel, View, "v2");
        assert!(sel.is_empty());
    }

    /// OSTS "group header checkbox shows none / partial / all tri-state".
    #[test]
    fn group_tri_state() {
        let (_, items) = views();
        assert_eq!(group_check(&[], View, &items), GroupCheck::None);
        assert_eq!(group_check(&[g(View, &["v1"])], View, &items), GroupCheck::Partial);
        assert_eq!(group_check(&[g(View, &["v1", "v2", "v3"])], View, &items), GroupCheck::All);
        assert_eq!(group_check(&[g(View, &["v1"])], View, &[]), GroupCheck::None, "no visible item");
    }

    /// OSTS "group header state is computed over visible items only".
    #[test]
    fn group_state_counts_visible_only() {
        let sel = vec![g(View, &["v1", "v2", "v3"])];
        let narrowed = filtered_groups(&[views()], "v1");
        assert_eq!(group_check(&sel, View, &narrowed[0].1), GroupCheck::All);
        let wide = filtered_groups(&[views()], "");
        assert_eq!(group_check(&sel, View, &wide[0].1), GroupCheck::All);
        let sel = vec![g(View, &["v2"])];
        assert_eq!(group_check(&sel, View, &narrowed[0].1), GroupCheck::None, "v2 is hidden");
    }

    fn large() -> Vec<String> {
        (0..400).map(|index| format!("table_{index:05}")).collect()
    }

    /// OST:151-189: expansion bookkeeping.
    #[test]
    fn expansion_rules_follow_the_vue_watchers() {
        let none = HashSet::new();
        let big = [(Table, large())];
        assert!(next_expanded(&none, &[], &big, "").is_empty(), "a large group arrives collapsed");
        assert!(next_expanded(&none, &[], &big, "table_00399").contains(&Table), "a match expands it");
        let small = [g(View, &["v1"])];
        assert!(next_expanded(&none, &[], &small, "").contains(&View), "a small group expands");
        // A user-expanded group stays expanded when its list reloads at the same size class.
        let kept: HashSet<_> = [Table].into_iter().collect();
        assert!(next_expanded(&kept, &big, &big, "").contains(&Table));
        // A group that disappears loses its flag.
        assert!(next_expanded(&kept, &big, &small, "").iter().all(|kind| *kind != Table));
        // A search reveals every group that still has a visible item.
        let visible = filtered_groups(&[views(), functions()], "f1");
        let revealed = expand_for_search(&none, &visible, "f1");
        assert!(revealed.contains(&Function) && !revealed.contains(&View));
        assert!(expand_for_search(&none, &visible, "").is_empty());
    }

    // ------------------------------------------------------------------------------ view ports

    use gpui_kit::component::WindowExt as _;
    use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};

    use crate::connection_dialog::modal_queue::test_support::window;

    struct Rig {
        cx: VisualTestContext,
        tree: Entity<ObjectSelectionTree>,
    }

    fn rig(cx: &mut TestAppContext, groups: Groups, selection: Groups, disabled: Vec<TransferObjectKind>) -> Rig {
        let mut cx = window(cx);
        let tree = cx.update(|window, cx| {
            window.activate_window();
            let tree = cx.new(|cx| ObjectSelectionTree::new(window, cx));
            tree.update(cx, |tree, cx| {
                tree.set_groups(groups, cx);
                tree.set_selection(selection, cx);
                tree.set_disabled(disabled, "hint", cx);
            });
            let shown = tree.clone();
            window.open_dialog(cx, move |dialog, _, _| dialog.w(gpui_kit::px(900.)).child(shown.clone()));
            tree
        });
        cx.run_until_parked();
        Rig { cx, tree }
    }

    impl Rig {
        fn rendered(&mut self, selector: &'static str) -> bool {
            self.cx.debug_bounds(selector).is_some()
        }

        fn search(&mut self, text: &str) {
            let tree = self.tree.clone();
            self.cx.update(|window, cx| tree.update(cx, |tree, cx| tree.set_search(text, window, cx)));
            self.cx.run_until_parked();
        }

        fn click(&mut self, selector: &'static str) {
            let bounds = self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not rendered"));
            self.cx.simulate_click(bounds.center(), Modifiers::none());
            self.cx.run_until_parked();
        }

        fn selection(&mut self) -> Groups {
            let tree = self.tree.clone();
            self.cx.update(|_, cx| tree.read(cx).selection().to_vec())
        }

        fn item_count(&mut self, kind: &str) -> usize {
            // The rendered rows of a kind: probe the known names.
            // Rendered rows can only be near the top of a virtual list: probe the first 400 names.
            let prefix = format!("transfer-item-{kind}-");
            (0..400)
                .filter(|index| {
                    let selector: &'static str = Box::leak(format!("{prefix}table_{index:05}").into_boxed_str());
                    self.cx.debug_bounds(selector).is_some()
                })
                .count()
        }
    }

    fn big_table_group() -> (TransferObjectKind, Vec<String>) {
        let mut items: Vec<String> = (0..40_000).map(|index| format!("table_{index:05}")).collect();
        items[20_000] = "customer_order_special".into();
        (Table, items)
    }

    /// OSTS "renders group headers, items and the search input".
    #[gpui_kit::test]
    fn renders_headers_items_and_search(cx: &mut TestAppContext) {
        let mut rig = rig(cx, vec![views(), functions()], Vec::new(), Vec::new());
        assert!(rig.rendered("transfer-group-VIEW"));
        assert!(rig.rendered("transfer-item-VIEW-v1"));
        assert!(rig.rendered("transfer-item-FUNCTION-f2"));
        assert!(rig.rendered("transfer-object-search"));
        assert!(rig.rendered("transfer-object-bulk"));
    }

    /// OSTS "does not render a large group until the user expands it".
    #[gpui_kit::test]
    fn large_group_not_rendered_until_expanded(cx: &mut TestAppContext) {
        let mut rig = rig(cx, vec![big_table_group()], Vec::new(), Vec::new());
        assert!(rig.rendered("transfer-group-TABLE"));
        assert!(!rig.rendered("transfer-item-TABLE-table_00000"));
        rig.click("transfer-group-expand-TABLE");
        assert!(rig.rendered("transfer-item-TABLE-table_00000"), "expanded now");
    }

    /// OSTS "keeps asynchronously loaded large groups collapsed".
    #[gpui_kit::test]
    fn async_large_groups_stay_collapsed(cx: &mut TestAppContext) {
        let mut rig = rig(cx, Vec::new(), Vec::new(), Vec::new());
        let tree = rig.tree.clone();
        rig.cx.update(|_, cx| tree.update(cx, |tree, cx| tree.set_groups(vec![big_table_group()], cx)));
        rig.cx.run_until_parked();
        assert!(rig.rendered("transfer-group-TABLE"));
        assert!(!rig.rendered("transfer-item-TABLE-table_00000"));
        assert!(!rig.cx.update(|_, cx| tree.read(cx).is_expanded(Table)));
    }

    /// OSTS "virtualizes expanded large groups while keeping the full selection model".
    #[gpui_kit::test]
    fn expanded_large_group_is_virtualized_but_keeps_full_selection(cx: &mut TestAppContext) {
        let mut rig = rig(cx, vec![big_table_group()], Vec::new(), Vec::new());
        rig.click("transfer-group-expand-TABLE");
        let rendered = rig.item_count("TABLE");
        assert!(rendered > 0 && rendered < 100, "{rendered} rows rendered");
        assert!(rig.rendered("transfer-item-TABLE-table_00000"));
        assert!(!rig.rendered("transfer-item-TABLE-table_39999"));

        rig.click("transfer-group-toggle-TABLE");
        assert_eq!(rig.selection()[0].1.len(), 40_000);
        assert!(rig.item_count("TABLE") < 100);
    }

    /// OSTS "reveals large-group search matches without rendering every result".
    #[gpui_kit::test]
    fn search_reveals_large_group_matches(cx: &mut TestAppContext) {
        let mut rig = rig(cx, vec![big_table_group()], Vec::new(), Vec::new());
        rig.search("customer_order");
        assert!(rig.rendered("transfer-item-TABLE-customer_order_special"));
        assert_eq!(rig.item_count("TABLE"), 0, "only the one match is shown");

        rig.search("table_");
        assert!(rig.rendered("transfer-item-TABLE-table_00000"));
        assert!(rig.item_count("TABLE") < 100);
    }

    /// OSTS "updates expanded PostgreSQL object lists immediately while searching".
    #[gpui_kit::test]
    fn expanded_postgres_lists_update_while_searching(cx: &mut TestAppContext) {
        let functions = g(Function, &["_st_beststride", "_st_coveredby", "box", "box2d"]);
        let sequences = g(Sequence, &["biz_banner_id_seq"]);
        let mut rig = rig(cx, vec![functions, sequences], Vec::new(), Vec::new());
        assert!(rig.rendered("transfer-item-FUNCTION-box"));
        rig.search("biz_ban");
        assert!(!rig.rendered("transfer-item-FUNCTION-box"));
        assert!(rig.rendered("transfer-item-SEQUENCE-biz_banner_id_seq"));
        let tree = rig.tree.clone();
        assert!(
            rig.cx.update(|_, cx| tree.read(cx).visible_groups()[0].1.is_empty()),
            "the function group has no match"
        );
    }
}
