//! Sidebar search, the pure part: the label matcher (`lib/sidebar/sidebarSearch.ts`), the
//! JavaScript-flavoured regex parsing it needs (`lib/common/searchPattern.ts`), the tree filter
//! (`lib/sidebar/sidebarSearchTree.ts`), the scope types, the dispatch mode
//! (`sidebarRegexSearchIndex.ts:87-108`) and the expansion bookkeeping
//! (`sidebarSearchExpansionState.ts`). Replayed against Vue by `tests/sidebar_parity.rs`.
//!
//! Regular expressions run on the `regex` crate, so a pattern JavaScript accepts but Rust does
//! not (look-around, back-references) reads as invalid (docs/gpui/parity-gaps.md).

use std::collections::HashSet;

use regex::{Regex, RegexBuilder};
use serde_json::Value;

use super::node::{NodeType, TreeNode};
use super::pins::apply_pins;
use crate::connections::js;

// ---------------------------------------------------------------------------------------------
// Regular expressions
// ---------------------------------------------------------------------------------------------

/// A pattern the engine rejected (JavaScript would throw a `SyntaxError`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegexError(pub String);

impl std::fmt::Display for RegexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A compiled `RegExp`: `source` and `flags` read as JavaScript's `.source` and `.flags`.
#[derive(Clone, Debug)]
pub struct SearchRegex {
    source: String,
    flags: String,
    re: Regex,
    sticky: bool,
}

/// Flag letters in the order `RegExp.prototype.flags` reports them.
const FLAG_ORDER: &str = "dgimsuvy";

/// `RegExp.prototype.source`: an empty pattern is `(?:)`, an unescaped `/` outside a class is
/// escaped, a line break is spelled out.
fn js_source(source: &str) -> String {
    if source.is_empty() {
        return "(?:)".to_string();
    }
    let mut out = String::with_capacity(source.len());
    let (mut in_class, mut escaped) = (false, false);
    for ch in source.chars() {
        if escaped {
            escaped = false;
            out.push(ch);
            continue;
        }
        match ch {
            '\\' => {
                escaped = true;
                out.push(ch);
            }
            '[' => {
                in_class = true;
                out.push(ch);
            }
            ']' => {
                in_class = false;
                out.push(ch);
            }
            '/' if !in_class => out.push_str("\\/"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}

impl SearchRegex {
    /// `new RegExp(source, flags)`.
    pub fn new(source: &str, flags: &str) -> Result<SearchRegex, RegexError> {
        let mut seen = HashSet::new();
        for flag in flags.chars() {
            if !FLAG_ORDER.contains(flag) || !seen.insert(flag) {
                return Err(RegexError(format!("Invalid flags supplied to RegExp constructor '{flags}'")));
            }
        }
        if seen.contains(&'u') && seen.contains(&'v') {
            return Err(RegexError(format!("Invalid flags supplied to RegExp constructor '{flags}'")));
        }
        let re = RegexBuilder::new(source)
            .case_insensitive(seen.contains(&'i'))
            .multi_line(seen.contains(&'m'))
            .dot_matches_new_line(seen.contains(&'s'))
            .build()
            .map_err(|error| RegexError(error.to_string()))?;
        let flags: String = FLAG_ORDER.chars().filter(|flag| seen.contains(flag)).collect();
        Ok(SearchRegex { source: js_source(source), sticky: seen.contains(&'y'), flags, re })
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn flags(&self) -> &str {
        &self.flags
    }

    /// `testRegex` (sidebarSearch.ts:131-140): the match always starts from index 0, so a sticky
    /// expression has to match at the very start.
    pub fn is_match(&self, value: &str) -> bool {
        if self.sticky {
            self.re.find(value).is_some_and(|found| found.start() == 0)
        } else {
            self.re.is_match(value)
        }
    }
}

/// `parseSlashDelimitedRegexQuery` (searchPattern.ts:9-22): `/pattern/flags`, with `i` added.
pub fn parse_slash_delimited_regex_query(query: &str) -> Option<SearchRegex> {
    if !query.starts_with('/') || query.encode_utf16().count() < 2 {
        return None;
    }
    let last_slash = query.rfind('/')?;
    if last_slash == 0 {
        return None;
    }
    let source = &query[1..last_slash];
    let flags = &query[last_slash + 1..];
    if !flags.chars().all(|flag| FLAG_ORDER.contains(flag)) {
        return None;
    }
    let flags = if flags.contains('i') { flags.to_string() } else { format!("{flags}i") };
    SearchRegex::new(source, &flags).ok()
}

/// `CompiledSearchRegex`.
#[derive(Clone, Debug)]
pub struct CompiledSearchRegex {
    pub regex: Option<SearchRegex>,
    pub invalid: bool,
}

/// `compileSearchRegex` (searchPattern.ts:35-53): the value when Regex mode is on.
pub fn compile_search_regex(query: &str) -> CompiledSearchRegex {
    let value = js::trim(query);
    if value.is_empty() {
        return CompiledSearchRegex { regex: None, invalid: false };
    }
    if value.starts_with('/') {
        if let Some(last_slash) = value.rfind('/').filter(|index| *index > 0) {
            let flags = &value[last_slash + 1..];
            let flags = if flags.is_empty() { "i" } else { flags };
            return match SearchRegex::new(&value[1..last_slash], flags) {
                Ok(regex) => CompiledSearchRegex { regex: Some(regex), invalid: false },
                Err(_) => CompiledSearchRegex { regex: None, invalid: true },
            };
        }
    }
    match SearchRegex::new(value, "i") {
        Ok(regex) => CompiledSearchRegex { regex: Some(regex), invalid: false },
        Err(_) => CompiledSearchRegex { regex: None, invalid: true },
    }
}

// ---------------------------------------------------------------------------------------------
// Label matching
// ---------------------------------------------------------------------------------------------

/// `SidebarSearchMatchKind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchKind {
    Exact,
    Prefix,
    WordPrefix,
    Substring,
    Abbreviation,
    Fuzzy,
    Regex,
}

impl MatchKind {
    /// The Vue string (`"word-prefix"`, …).
    pub fn as_str(self) -> &'static str {
        match self {
            MatchKind::Exact => "exact",
            MatchKind::Prefix => "prefix",
            MatchKind::WordPrefix => "word-prefix",
            MatchKind::Substring => "substring",
            MatchKind::Abbreviation => "abbreviation",
            MatchKind::Fuzzy => "fuzzy",
            MatchKind::Regex => "regex",
        }
    }
}

/// What a label matcher reports: the tier and its score.
pub type LabelMatch = Option<(MatchKind, i32)>;

/// `SidebarLabelMatcher`.
pub type LabelMatcher = Box<dyn Fn(&str) -> LabelMatch>;

/// The search text and whether Regex mode is on (`createSidebarLabelMatcher(query, { regexMode })`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub regex: bool,
}

const SEPARATORS: [char; 6] = ['_', '-', '.', ' ', '/', '\\'];

fn is_word_boundary(text: &[char], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let prev = text[index - 1];
    if SEPARATORS.contains(&prev) {
        return true;
    }
    // camelCase: "camelCaseTable" reads as "camel" | "Case" | "Table".
    prev.is_ascii_lowercase() && text[index].is_ascii_uppercase()
}

fn lower_chars(text: &str) -> Vec<char> {
    // One char per char, so indices stay aligned with the original (`toLowerCase` keeps length).
    text.chars().map(|ch| ch.to_lowercase().next().unwrap_or(ch)).collect()
}

fn matches_word_prefix(text: &[char], lower: &[char], query: &[char]) -> bool {
    (0..text.len()).any(|index| is_word_boundary(text, index) && lower[index..].starts_with(query))
}

fn matches_abbreviation(text: &[char], lower: &[char], query: &[char]) -> bool {
    let mut matched = 0;
    for index in 0..text.len() {
        if matched >= query.len() {
            break;
        }
        if is_word_boundary(text, index) && lower[index] == query[matched] {
            matched += 1;
        }
    }
    matched == query.len()
}

fn matches_subsequence(text: &[char], lower: &[char], query: &[char]) -> bool {
    if query.len() < 2 || query.len() > text.len() {
        return false;
    }
    let mut matched = 0;
    for index in 0..text.len() {
        if matched >= query.len() {
            break;
        }
        if is_word_boundary(text, index) && index > 0 {
            matched = 0;
        }
        if lower[index] == query[matched] {
            matched += 1;
        }
    }
    matched == query.len()
}

const MIN_CONCAT_PREFIX_LEN: usize = 2;

/// `splitLabelWords`: separators and camelCase transitions split a label into words.
fn split_label_words(label: &str) -> Vec<Vec<char>> {
    let mut words = Vec::new();
    for segment in label.split(SEPARATORS) {
        let chars: Vec<char> = segment.chars().collect();
        if chars.is_empty() {
            continue;
        }
        let mut start = 0;
        for index in 1..chars.len() {
            if chars[index - 1].is_ascii_lowercase() && chars[index].is_ascii_uppercase() {
                words.push(chars[start..index].to_vec());
                start = index;
            }
        }
        words.push(chars[start..].to_vec());
    }
    words
}

/// `matchesWordPrefixConcatenation` (sidebarSearch.ts:111-129): the query splits into k >= 2
/// pieces of at least two characters, each a prefix of a distinct label word, in order.
fn matches_word_prefix_concatenation(label: &str, query: &str) -> bool {
    let words = split_label_words(label);
    let query: Vec<char> = lower_chars(query);
    if words.len() < 2 || query.len() < 2 * MIN_CONCAT_PREFIX_LEN {
        return false;
    }
    let length = query.len();
    let mut dp = vec![usize::MAX; length + 1];
    dp[0] = 0;
    for word in &words {
        let mut next = dp.clone();
        let lower_word = lower_chars(&word.iter().collect::<String>());
        for start in 0..length {
            if dp[start] == usize::MAX {
                continue;
            }
            let max_len = word.len().min(length - start);
            for len in MIN_CONCAT_PREFIX_LEN..=max_len {
                if lower_word.starts_with(&query[start..start + len]) {
                    next[start + len] = next[start + len].min(dp[start] + 1);
                }
            }
        }
        dp = next;
    }
    dp[length] != usize::MAX && dp[length] >= 2
}

/// The ordinary (non-regex) tiers of `matchSidebarLabelWithRegex` (sidebarSearch.ts:157-189).
fn match_tiers(label: &str, query: &str) -> LabelMatch {
    let lower_label = label.to_lowercase();
    let lower_query = query.to_lowercase();
    if lower_label == lower_query {
        return Some((MatchKind::Exact, 100));
    }
    if lower_label.starts_with(&lower_query) {
        return Some((MatchKind::Prefix, 90));
    }
    let text: Vec<char> = label.chars().collect();
    let lower = lower_chars(label);
    let query_chars: Vec<char> = lower_query.chars().collect();
    if matches_word_prefix(&text, &lower, &query_chars) {
        return Some((MatchKind::WordPrefix, 80));
    }
    if lower_label.contains(&lower_query) {
        return Some((MatchKind::Substring, 70));
    }
    if query_chars.len() >= 2 && matches_abbreviation(&text, &lower, &query_chars) {
        return Some((MatchKind::Abbreviation, 60));
    }
    if matches_subsequence(&text, &lower, &query_chars) {
        return Some((MatchKind::Fuzzy, 40));
    }
    // Separator-blind: "delo" finds "del_order".
    let stripped: String = lower_label.chars().filter(|ch| !SEPARATORS.contains(ch)).collect();
    if stripped != lower_label && stripped.chars().count() >= query_chars.len() {
        if stripped.starts_with(&lower_query) {
            return Some((MatchKind::WordPrefix, 65));
        }
        if stripped.contains(&lower_query) {
            return Some((MatchKind::Substring, 55));
        }
    }
    if matches_word_prefix_concatenation(label, query) {
        return Some((MatchKind::Abbreviation, 50));
    }
    None
}

/// `createSidebarLabelMatcher`. An invalid expression is an `Err`; Vue's matcher then matches
/// nothing (use [`matcher_or_never`]).
pub fn label_matcher(q: &SearchQuery) -> Result<LabelMatcher, RegexError> {
    let query = q.text.clone();
    let regex = if q.regex {
        let compiled = compile_search_regex(&query);
        if compiled.invalid {
            return Err(RegexError(format!("Invalid regular expression: {query}")));
        }
        compiled.regex
    } else {
        let regex = parse_slash_delimited_regex_query(&query);
        // A slash-delimited expression is an explicit regex request even when malformed.
        let candidate = query.starts_with('/') && query.rfind('/').is_some_and(|index| index > 0);
        if candidate && regex.is_none() {
            return Err(RegexError(format!("Invalid regular expression: {query}")));
        }
        regex
    };
    Ok(Box::new(move |label: &str| {
        if query.is_empty() {
            return None;
        }
        if let Some(regex) = &regex {
            return regex.is_match(label).then_some((MatchKind::Regex, 95));
        }
        // Regex mode with only blanks compiles to no expression: nothing matches.
        match_tiers(label, &query)
    }))
}

/// [`label_matcher`] as Vue has it: an invalid expression matches nothing.
pub fn matcher_or_never(q: &SearchQuery) -> LabelMatcher {
    label_matcher(q).unwrap_or_else(|_| Box::new(|_| None))
}

/// `bestMatch` (sidebarSearchTree.ts:8-16): the label, the comment and the aliases; the highest
/// score wins and the first of equals stays.
pub fn best_match(
    matcher: &dyn Fn(&str) -> LabelMatch,
    label: &str,
    comment: Option<&str>,
    aliases: &[String],
) -> LabelMatch {
    let mut best = matcher(label);
    for candidate in comment.into_iter().chain(aliases.iter().map(String::as_str)) {
        if candidate.is_empty() {
            continue;
        }
        if let Some(found) = matcher(candidate) {
            if best.is_none_or(|current| found.1 > current.1) {
                best = Some(found);
            }
        }
    }
    best
}

// ---------------------------------------------------------------------------------------------
// Scope
// ---------------------------------------------------------------------------------------------

/// `SearchScope` (CT:168): the "Filter by type" entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SearchScope {
    Connection,
    Database,
    Schema,
    Table,
    View,
}

impl SearchScope {
    pub const ALL: [SearchScope; 5] =
        [SearchScope::Connection, SearchScope::Database, SearchScope::Schema, SearchScope::Table, SearchScope::View];

    pub fn as_str(self) -> &'static str {
        match self {
            SearchScope::Connection => "connection",
            SearchScope::Database => "database",
            SearchScope::Schema => "schema",
            SearchScope::Table => "table",
            SearchScope::View => "view",
        }
    }

    /// `SEARCH_SCOPE_TO_NODE_TYPES` (CT:470-476).
    pub fn node_types(self) -> &'static [&'static str] {
        match self {
            SearchScope::Connection => &["connection"],
            SearchScope::Database => {
                &["database", "redis-db", "mq-tenant", "nacos-namespace", "consul-root", "mongo-db"]
            }
            SearchScope::Schema => &["schema"],
            SearchScope::Table => &[
                "table",
                "mongo-collection",
                "mongo-bucket",
                "dynamodb-table",
                "vector-collection",
                "elasticsearch-index",
            ],
            SearchScope::View => &["view"],
        }
    }
}

/// `searchableNodeTypes` (CT:543-552): `None` without a scope.
pub fn searchable_node_types(scopes: &[SearchScope]) -> Option<HashSet<NodeType>> {
    if scopes.is_empty() {
        return None;
    }
    Some(scopes.iter().flat_map(|scope| scope.node_types().iter().map(|name| NodeType::parse(name))).collect())
}

// ---------------------------------------------------------------------------------------------
// Tree filter
// ---------------------------------------------------------------------------------------------

/// `preserveMatchedSubtreeTypes` (sidebarSearchTree.ts:5).
fn preserves_subtree_type(node_type: &NodeType) -> bool {
    matches!(
        node_type.as_str(),
        "connection" | "database" | "schema" | "table" | "view" | "mongo-db" | "mongo-collection"
    )
}

/// `hiddenSearchNodeTypes` (:6).
fn hidden_search_type(node_type: &NodeType) -> bool {
    matches!(node_type.as_str(), "user-admin" | "dameng-job-admin")
}

fn node_best_match(matcher: &dyn Fn(&str) -> LabelMatch, node: &TreeNode) -> LabelMatch {
    best_match(matcher, &node.label, node.comment.as_deref(), node.search_aliases.as_deref().unwrap_or_default())
}

/// `nodePreservesSearchSubtree` (:36-39).
fn node_preserves_subtree(
    node: &TreeNode,
    matcher: &dyn Fn(&str) -> LabelMatch,
    searchable: Option<&HashSet<NodeType>>,
) -> bool {
    if searchable.is_some_and(|types| !types.contains(&node.node_type)) {
        return false;
    }
    preserves_subtree_type(&node.node_type) && node_best_match(matcher, node).is_some()
}

/// `createSidebarSearchSubtreePreserver` (:41-44).
pub fn subtree_preserver(q: &SearchQuery, searchable: Option<HashSet<NodeType>>) -> impl Fn(&TreeNode) -> bool {
    let matcher = (!q.text.is_empty()).then(|| matcher_or_never(q));
    move |node| {
        matcher.as_ref().is_some_and(|matcher| node_preserves_subtree(node, matcher.as_ref(), searchable.as_ref()))
    }
}

fn find_node_path<'a>(
    nodes: &'a [TreeNode],
    target: &str,
    ancestors: &mut Vec<&'a TreeNode>,
) -> Option<Vec<&'a TreeNode>> {
    for node in nodes {
        ancestors.push(node);
        if node.id == target {
            return Some(ancestors.clone());
        }
        if let Some(children) = &node.children {
            if let Some(path) = find_node_path(children, target, ancestors) {
                return Some(path);
            }
        }
        ancestors.pop();
    }
    None
}

/// `resolveSidebarObjectSearchFilter` (:46-53): a folder below a node that already matches the
/// query by name lists everything (no filter); any other folder filters by the query.
pub fn resolve_object_search_filter(
    nodes: &[TreeNode],
    target_id: &str,
    q: &SearchQuery,
    searchable: Option<&HashSet<NodeType>>,
) -> String {
    if q.text.is_empty() {
        return String::new();
    }
    let matcher = matcher_or_never(q);
    let path = find_node_path(nodes, target_id, &mut Vec::new());
    let preserves =
        path.is_some_and(|path| path.iter().any(|node| node_preserves_subtree(node, matcher.as_ref(), searchable)));
    if preserves {
        String::new()
    } else {
        q.text.clone()
    }
}

/// What a filter run needs besides the nodes.
pub struct FilterOptions<'a> {
    /// `None` when there is no text query (a scope-only filter).
    pub matcher: Option<&'a dyn Fn(&str) -> LabelMatch>,
    /// `searchCollapsedIds`.
    pub collapsed: &'a HashSet<String>,
    pub searchable: Option<&'a HashSet<NodeType>>,
    /// The pinned keys: the hidden children an object browser projects get their pin flags.
    pub pinned: &'a [String],
}

/// `applySearchCollapsedState` (:264-277).
fn apply_collapsed(node: &TreeNode, collapsed: &HashSet<String>) -> TreeNode {
    let mut out = node.clone();
    out.children =
        node.children.as_ref().map(|children| children.iter().map(|child| apply_collapsed(child, collapsed)).collect());
    if collapsed.contains(&node.id) {
        out.is_expanded = Some(false);
    }
    out
}

/// `preservedSearchChildren` (:279-282).
fn preserved_children(node: &TreeNode, collapsed: &HashSet<String>) -> Option<Vec<TreeNode>> {
    node.children.as_ref().map(|children| {
        children
            .iter()
            .filter(|child| !hidden_search_type(&child.node_type))
            .map(|child| apply_collapsed(child, collapsed))
            .collect()
    })
}

/// An object browser's `hiddenChildren` projection (JSON in `extra`), pins applied. Vue's pin
/// functions walk these rows; `apply_pins` here does not, so the projection is pinned on its own.
fn hidden_children(node: &TreeNode, pinned: &[String]) -> Option<Vec<TreeNode>> {
    let list = node.extra.get("hiddenChildren")?.as_array()?;
    let rows: Vec<TreeNode> =
        list.iter().filter_map(|value| serde_json::from_value::<TreeNode>(value.clone()).ok()).collect();
    Some(apply_pins(rows, pinned, &|_| false))
}

/// `filterSidebarTreeWithMatcher` (:284-336): the rows that match, or that have a matching
/// descendant, best score first. A matching connection, database, schema, table or view keeps
/// its whole loaded subtree. `is_expanded` of a rebuilt row is "has rows and not collapsed by
/// the user"; every other row keeps the flag it came with, so the caller sets the flags from its
/// expansion state first.
pub fn filter_sidebar_tree(nodes: &[TreeNode], opts: &FilterOptions) -> Vec<TreeNode> {
    let mut filtered: Vec<(TreeNode, i32)> = Vec::new();
    for node in nodes {
        if opts.matcher.is_some() && hidden_search_type(&node.node_type) {
            continue;
        }
        if node.node_type == NodeType::ObjectBrowser {
            if let Some(children) = hidden_children(node, opts.pinned) {
                for child in children {
                    if opts.searchable.is_some_and(|types| !types.contains(&child.node_type)) {
                        continue;
                    }
                    let found = opts.matcher.map(|matcher| matcher(&child.label));
                    if opts.matcher.is_some() && found.flatten().is_none() {
                        continue;
                    }
                    let score = found.flatten().map_or(0, |found| found.1);
                    filtered.push((child, score));
                }
                continue;
            }
        }

        let can_self_match = opts.searchable.is_none_or(|types| types.contains(&node.node_type));
        let self_match: Option<i32> = if can_self_match {
            match opts.matcher {
                Some(matcher) => node_best_match(matcher, node).map(|found| found.1),
                None => Some(0),
            }
        } else {
            None
        };
        let preserves_subtree =
            opts.matcher.is_some() && self_match.is_some() && preserves_subtree_type(&node.node_type);
        let preserves_typed_table = opts.matcher.is_none() && self_match.is_some() && node.node_type == NodeType::Table;
        let children: Option<Vec<TreeNode>> = if preserves_subtree {
            preserved_children(node, opts.collapsed)
        } else {
            node.children.as_ref().map(|children| filter_sidebar_tree(children, opts))
        };

        if self_match.is_some() || children.as_ref().is_some_and(|children| !children.is_empty()) {
            let score = self_match.unwrap_or(0);
            if node.children.is_none() || preserves_typed_table {
                filtered.push((node.clone(), score));
            } else {
                let children = children.unwrap_or_default();
                let mut rebuilt = node.clone();
                rebuilt.is_expanded = Some(!children.is_empty() && !opts.collapsed.contains(&node.id));
                rebuilt.children = Some(children);
                filtered.push((rebuilt, score));
            }
        }
    }
    filtered.sort_by(|a, b| b.1.cmp(&a.1));
    filtered.into_iter().map(|(node, _)| node).collect()
}

/// `filterSidebarSearchRootsByConnectionState` (:338-343).
pub fn filter_roots_by_connection_state(nodes: Vec<TreeNode>, connected: &HashSet<String>) -> Vec<TreeNode> {
    nodes
        .into_iter()
        .filter(|node| {
            if matches!(node.node_type, NodeType::ConnectionGroup | NodeType::Connection) {
                return true;
            }
            node.connection_id.as_ref().is_none_or(|id| connected.contains(id))
        })
        .collect()
}

/// `filterSidebarTreeToConnectedConnections` (:358-390): connected connections and the groups
/// that still hold one.
pub fn filter_to_connected_connections(nodes: &[TreeNode], connected: &HashSet<String>) -> Vec<TreeNode> {
    let mut out = Vec::new();
    for node in nodes {
        match node.node_type {
            NodeType::Connection => {
                if node.connection_id.as_ref().is_some_and(|id| connected.contains(id)) {
                    out.push(node.clone());
                }
            }
            NodeType::ConnectionGroup => {
                let children = filter_to_connected_connections(node.children.as_deref().unwrap_or_default(), connected);
                if children.is_empty() {
                    continue;
                }
                let mut group = node.clone();
                group.children = Some(children);
                out.push(group);
            }
            _ => out.push(node.clone()),
        }
    }
    out
}

/// `resolveSidebarFilterGuards` (:345-352).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilterGuards {
    pub is_tree_search_filtering: bool,
    pub is_root_list_partial: bool,
}

pub fn resolve_filter_guards(show_connected_only: bool, search_query: &str, has_scope_filter: bool) -> FilterGuards {
    let filtering = !js::trim(search_query).is_empty() || has_scope_filter;
    FilterGuards { is_tree_search_filtering: filtering, is_root_list_partial: show_connected_only || filtering }
}

/// The display tree of a filter run.
#[derive(Clone, Debug, Default)]
pub struct FilteredTree {
    pub roots: Vec<TreeNode>,
}

impl FilteredTree {
    fn walk<'a>(nodes: &'a [TreeNode], out: &mut Vec<&'a TreeNode>) {
        for node in nodes {
            out.push(node);
            Self::walk(node.children.as_deref().unwrap_or_default(), out);
        }
    }

    /// Every id that stays in the tree, depth first.
    pub fn visible_ids(&self) -> Vec<String> {
        let mut all = Vec::new();
        Self::walk(&self.roots, &mut all);
        all.into_iter().map(|node| node.id.clone()).collect()
    }

    /// The ids shown open: the ancestors search opened, and the rows that were open already.
    pub fn expanded_ids(&self) -> HashSet<String> {
        let mut all = Vec::new();
        Self::walk(&self.roots, &mut all);
        all.into_iter().filter(|node| node.is_expanded == Some(true)).map(|node| node.id.clone()).collect()
    }
}

/// What `filter_tree` needs besides the roots and the query.
pub struct FilterContext<'a> {
    /// `searchCollapsedIds`: rows the user closed while filtering.
    pub collapsed: &'a HashSet<String>,
    /// `store.connectedIds`: outside Regex mode a text search hides rows of other connections.
    pub connected: &'a HashSet<String>,
    pub pinned: &'a [String],
}

/// The brief's `filter_tree` (ConnectionTree.vue:779-796): connected-only when `active_only`
/// holds the connected ids, then the text and type filters, then (outside Regex mode, with a
/// query) the connection-state filter of the roots. `roots` carry the user's expansion in
/// `is_expanded`.
pub fn filter_tree(
    roots: &[TreeNode],
    q: &SearchQuery,
    scope: &[SearchScope],
    active_only: Option<&HashSet<String>>,
    ctx: &FilterContext,
) -> FilteredTree {
    let searchable = searchable_node_types(scope);
    let mut nodes = match active_only {
        Some(connected) => filter_to_connected_connections(roots, connected),
        None => roots.to_vec(),
    };
    let matcher = (!q.text.is_empty()).then(|| matcher_or_never(q));
    if matcher.is_some() || searchable.is_some() {
        let options = FilterOptions {
            matcher: matcher.as_deref(),
            collapsed: ctx.collapsed,
            searchable: searchable.as_ref(),
            pinned: ctx.pinned,
        };
        nodes = filter_sidebar_tree(&nodes, &options);
    }
    if !q.text.is_empty() && !q.regex {
        nodes = filter_roots_by_connection_state(nodes, ctx.connected);
    }
    FilteredTree { roots: nodes }
}

// ---------------------------------------------------------------------------------------------
// Dispatch and expansion bookkeeping
// ---------------------------------------------------------------------------------------------

/// `SidebarSearchDispatchMode` (sidebarRegexSearchIndex.ts:87).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispatchMode {
    /// Regex mode: a projection over the loaded rows, never a backend call.
    Regex,
    /// Local search, or the end of a regex search: nothing is loaded.
    None,
    /// Folders reload filtered by the query.
    Ordinary,
}

/// `resolveSidebarSearchDispatchMode` (:103-108).
pub fn resolve_dispatch_mode(query: &str, regex_mode: bool, was_regex_mode: bool, local_search: bool) -> DispatchMode {
    if regex_mode {
        return DispatchMode::Regex;
    }
    if local_search {
        return DispatchMode::None;
    }
    if was_regex_mode && query.is_empty() {
        return DispatchMode::None;
    }
    DispatchMode::Ordinary
}

/// `resolveSidebarRemoteSearchQuery` (:43-45): the regex source never reaches the backend.
pub fn remote_search_query(regex_mode: bool, query: &str) -> &str {
    if regex_mode {
        ""
    } else {
        query
    }
}

/// `SidebarSearchExpansionState`: the rows search reloaded filtered, and which of them it opened
/// itself (so clearing the query closes them again).
#[derive(Clone, Debug, Default)]
pub struct SearchExpansion {
    filtered: HashSet<String>,
    auto_expanded: HashSet<String>,
}

impl SearchExpansion {
    pub fn mark_filtered(&mut self, id: &str, auto_expanded: bool) {
        self.filtered.insert(id.to_string());
        if auto_expanded {
            self.auto_expanded.insert(id.to_string());
        }
    }

    pub fn mark_unfiltered(&mut self, id: &str) -> bool {
        self.filtered.remove(id)
    }

    pub fn should_restore(&self, id: &str) -> bool {
        self.filtered.contains(id) || self.auto_expanded.contains(id)
    }

    pub fn is_filtered(&self, id: &str) -> bool {
        self.filtered.contains(id)
    }

    pub fn is_auto_expanded(&self, id: &str) -> bool {
        self.auto_expanded.contains(id)
    }

    pub fn has_tracked_nodes(&self) -> bool {
        !self.filtered.is_empty() || !self.auto_expanded.is_empty()
    }

    /// Everything tracked, filtered rows and auto-opened ones.
    pub fn tracked(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.filtered.union(&self.auto_expanded).cloned().collect();
        ids.sort();
        ids
    }

    pub fn clear(&mut self) {
        self.filtered.clear();
        self.auto_expanded.clear();
    }
}

/// `sidebarSearchLoadingTracker`: a new search supersedes the previous one.
#[derive(Clone, Debug, Default)]
pub struct SearchLoadingTracker {
    generation: u64,
    loading: bool,
}

impl SearchLoadingTracker {
    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn begin(&mut self) -> u64 {
        self.generation += 1;
        self.loading = true;
        self.generation
    }

    pub fn end(&mut self, generation: u64) -> bool {
        if generation != self.generation {
            return false;
        }
        self.loading = false;
        true
    }

    pub fn cancel(&mut self) {
        self.generation += 1;
        self.loading = false;
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

/// `searchableObjectGroupTypes` (CT:341-355): the folders search reloads.
pub fn is_searchable_object_group(node_type: &NodeType) -> bool {
    matches!(
        node_type.as_str(),
        "group-tables"
            | "group-dolt-system-tables"
            | "group-views"
            | "group-materialized-views"
            | "group-procedures"
            | "group-functions"
            | "group-triggers"
            | "group-events"
            | "group-sequences"
            | "group-synonyms"
            | "group-jobs"
            | "group-packages"
            | "group-types"
    )
}

/// `isSidebarSearchContainer` (CT:362-364): a database or schema row with a database context.
pub fn is_search_container(node: &TreeNode) -> bool {
    matches!(node.node_type.as_str(), "database" | "schema" | "linked-server-schema")
        && node.connection_id.is_some()
        && node.database.is_some()
}

// ---------------------------------------------------------------------------------------------
// Remote search: which rows to load
// ---------------------------------------------------------------------------------------------

/// What one sweep of a remote search does to a row (`collectExpandedObjectSearchTargets`,
/// ConnectionTree.vue:381-452).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchTaskKind {
    /// `loadConnectedConnectionRootForSidebarSearch`: a connected connection without rows loads.
    ConnectionRoot,
    /// A database or schema without rows loads (forced), so its folders appear.
    Container,
    /// An object folder reloads filtered by the query.
    FilterFolder,
    /// A folder under a row that matches by name lists everything again.
    UnfilterFolder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchTask {
    pub id: String,
    pub kind: SearchTaskKind,
    /// The row was closed before search touched it: clearing the query closes it again.
    pub was_collapsed: bool,
}

/// What a sweep reads.
pub struct SweepContext<'a> {
    pub connected: &'a HashSet<String>,
    pub active_connection: Option<&'a str>,
    pub expanded: &'a HashSet<String>,
    /// Rows whose children are loaded this session.
    pub loaded: &'a HashSet<String>,
    pub expansion: &'a SearchExpansion,
    /// `createSidebarSearchSubtreePreserver`.
    pub preserves: &'a dyn Fn(&TreeNode) -> bool,
}

/// One sweep: the tasks for rows not scheduled yet. Only the active connection is searched below
/// its root (CT:389). The caller adds the ids to `scheduled` and marks the expansion state.
pub fn collect_search_tasks(roots: &[TreeNode], ctx: &SweepContext, scheduled: &HashSet<String>) -> Vec<SearchTask> {
    fn visit(
        node: &TreeNode,
        ancestor_preserves: bool,
        ctx: &SweepContext,
        scheduled: &HashSet<String>,
        seen: &mut HashSet<String>,
        out: &mut Vec<SearchTask>,
    ) {
        let preserves = ancestor_preserves || (ctx.preserves)(node);
        let mut task = |id: &str, kind: SearchTaskKind, was_collapsed: bool, seen: &mut HashSet<String>| {
            if scheduled.contains(id) || !seen.insert(id.to_string()) {
                return false;
            }
            out.push(SearchTask { id: id.to_string(), kind, was_collapsed });
            true
        };
        if node.node_type == NodeType::Connection {
            if let Some(connection_id) = node.connection_id.as_deref() {
                if ctx.connected.contains(connection_id) && !ctx.loaded.contains(&node.id) {
                    task(&node.id, SearchTaskKind::ConnectionRoot, false, seen);
                }
                if ctx.active_connection != Some(connection_id) {
                    return;
                }
            }
        }
        if is_search_container(node) && node.children.as_ref().is_none_or(|children| children.is_empty()) {
            task(&node.id, SearchTaskKind::Container, !ctx.expanded.contains(&node.id), seen);
        }
        for child in node.children.as_deref().unwrap_or_default() {
            if child.connection_id.is_some() && is_searchable_object_group(&child.node_type) {
                if preserves {
                    if ctx.expansion.is_filtered(&child.id) {
                        task(&child.id, SearchTaskKind::UnfilterFolder, false, seen);
                    }
                } else {
                    task(&child.id, SearchTaskKind::FilterFolder, !ctx.expanded.contains(&child.id), seen);
                }
            }
        }
        for child in node.children.as_deref().unwrap_or_default() {
            visit(child, preserves, ctx, scheduled, seen, out);
        }
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for root in roots {
        visit(root, false, ctx, scheduled, &mut seen, &mut out);
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Locate
// ---------------------------------------------------------------------------------------------

/// What "Locate in sidebar" looks for: the active tab's connection and, below it, a database,
/// a schema and a table (`ActiveTabSidebarTarget`, lib/sidebar/sidebarActiveTabTarget.ts).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocateTarget {
    pub connection_id: String,
    pub database: Option<String>,
    pub schema: Option<String>,
    pub table: Option<String>,
    /// A saved SQL file (`type: "saved-sql-file"`, `sidebarActiveTabTarget.ts:228`): the Queries row
    /// of `database` is opened and this file selected.
    pub saved_sql_id: Option<String>,
}

/// The next move of a locate run over the rows loaded so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocateStep {
    /// The target's row ids from the root: groups, connection, database, schema, folder, table.
    Found(Vec<String>),
    /// This row's children must load first.
    Load(String),
    /// This folder has more pages: every page must load to look for the table.
    LoadAll(String),
    /// No such row.
    Missing,
}

fn find_connection_path<'a>(nodes: &'a [TreeNode], connection_id: &str, path: &mut Vec<&'a TreeNode>) -> bool {
    for node in nodes {
        path.push(node);
        let is_target = node.node_type == NodeType::Connection && node.connection_id.as_deref() == Some(connection_id);
        if is_target
            || (node.node_type == NodeType::ConnectionGroup
                && find_connection_path(node.children.as_deref().unwrap_or_default(), connection_id, path))
        {
            return true;
        }
        path.pop();
    }
    false
}

fn same_name(a: Option<&str>, b: &str) -> bool {
    a.is_some_and(|a| a.eq_ignore_ascii_case(b))
}

fn is_table_folder(node_type: &NodeType) -> bool {
    matches!(node_type, NodeType::GroupTables | NodeType::GroupViews | NodeType::GroupMaterializedViews)
}

/// `ensureTreeLoadedForTarget` + `findNodePathForTarget` (CT:1699-1740, 1591-1637) as a pure
/// step: the connection, then its database, schema, object folders and table, each loaded before
/// the next is looked for. `is_loaded` says whether a row's children are in.
pub fn locate_step(roots: &[TreeNode], is_loaded: &dyn Fn(&TreeNode) -> bool, target: &LocateTarget) -> LocateStep {
    let mut path = Vec::new();
    if !find_connection_path(roots, &target.connection_id, &mut path) {
        return LocateStep::Missing;
    }
    let mut current = *path.last().expect("path has the connection");
    let mut ids: Vec<String> = path.iter().map(|node| node.id.clone()).collect();
    for (wanted, node_type) in
        [(target.database.as_deref(), NodeType::Database), (target.schema.as_deref(), NodeType::Schema)]
    {
        let Some(wanted) = wanted else { continue };
        if !is_loaded(current) {
            return LocateStep::Load(current.id.clone());
        }
        let children = current.children.as_deref().unwrap_or_default();
        let found = children.iter().find(|child| {
            child.node_type == node_type
                && if node_type == NodeType::Database {
                    same_name(child.database.as_deref(), wanted)
                } else {
                    same_name(child.schema.as_deref().or(Some(child.label.as_str())), wanted)
                }
        });
        match found {
            Some(child) => {
                ids.push(child.id.clone());
                current = child;
            }
            // A tree without that level (SQLite has no schema row): keep going from here.
            None if node_type == NodeType::Schema
                && !children.iter().any(|child| child.node_type == NodeType::Schema) => {}
            None => return LocateStep::Missing,
        }
    }
    if let Some(file_id) = target.saved_sql_id.as_deref() {
        if !is_loaded(current) {
            return LocateStep::Load(current.id.clone());
        }
        let root = current
            .children
            .as_deref()
            .unwrap_or_default()
            .iter()
            .find(|child| child.node_type.as_str() == "saved-sql-root");
        let hit = root.and_then(|root| {
            root.children
                .as_deref()
                .unwrap_or_default()
                .iter()
                .find(|file| crate::saved_sql::rules::node_saved_sql_id(file) == Some(file_id))
                .map(|file| (root, file))
        });
        return match hit {
            Some((root, file)) => {
                ids.push(root.id.clone());
                ids.push(file.id.clone());
                LocateStep::Found(ids)
            }
            None => LocateStep::Missing,
        };
    }
    let Some(table) = target.table.as_deref() else {
        return LocateStep::Found(ids);
    };
    if !is_loaded(current) {
        return LocateStep::Load(current.id.clone());
    }
    for folder in
        current.children.as_deref().unwrap_or_default().iter().filter(|child| is_table_folder(&child.node_type))
    {
        if !is_loaded(folder) {
            return LocateStep::Load(folder.id.clone());
        }
        let rows = folder.children.as_deref().unwrap_or_default();
        let hit = rows.iter().find(|row| {
            matches!(row.node_type, NodeType::Table | NodeType::View | NodeType::MaterializedView)
                && (same_name(row.table_name.as_deref(), table) || same_name(Some(row.label.as_str()), table))
        });
        if let Some(row) = hit {
            ids.push(folder.id.clone());
            ids.push(row.id.clone());
            return LocateStep::Found(ids);
        }
        if rows.iter().any(|row| row.node_type == NodeType::LoadMore) {
            return LocateStep::LoadAll(folder.id.clone());
        }
    }
    LocateStep::Missing
}

/// Sets every row's `is_expanded` from the user's expansion state (the live tree keeps it in
/// `TreeState`, the Vue filter reads it from the node).
pub fn with_expansion(nodes: &[TreeNode], expanded: &HashSet<String>) -> Vec<TreeNode> {
    nodes
        .iter()
        .map(|node| {
            let mut out = node.clone();
            out.is_expanded = Some(expanded.contains(&node.id));
            out.children = node.children.as_deref().map(|children| with_expansion(children, expanded));
            out
        })
        .collect()
}

/// `{id, label, type, isExpanded?, children?}` of a filtered row, the shape the parity fixture
/// records (`project` in sidebar-parity.mjs).
pub fn project(node: &TreeNode) -> Value {
    let mut out = serde_json::Map::new();
    out.insert("id".into(), Value::String(node.id.clone()));
    out.insert("label".into(), Value::String(node.label.clone()));
    out.insert("type".into(), Value::String(node.node_type.as_str().to_string()));
    if let Some(expanded) = node.is_expanded {
        out.insert("isExpanded".into(), Value::Bool(expanded));
    }
    if let Some(children) = &node.children {
        out.insert("children".into(), Value::Array(children.iter().map(project).collect()));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(label: &str, query: &str) -> Option<(&'static str, i32)> {
        let q = SearchQuery { text: query.to_string(), regex: false };
        matcher_or_never(&q)(label).map(|(kind, score)| (kind.as_str(), score))
    }

    #[test]
    fn tiers_in_priority_order() {
        assert_eq!(kind("orders", "orders"), Some(("exact", 100)));
        assert_eq!(kind("orders", "ORD"), Some(("prefix", 90)));
        assert_eq!(kind("order_items", "item"), Some(("word-prefix", 80)));
        assert_eq!(kind("camelCaseTable", "case"), Some(("word-prefix", 80)));
        assert_eq!(kind("orders", "der"), Some(("substring", 70)));
        assert_eq!(kind("camelCaseTable", "cct"), Some(("abbreviation", 60)));
        assert_eq!(kind("del_order", "delo"), Some(("word-prefix", 65)));
        assert_eq!(kind("system_exception_log", "exclog"), Some(("abbreviation", 50)));
        assert_eq!(kind("orders", "zzz"), None);
        assert_eq!(kind("orders", ""), None);
    }

    #[test]
    fn regex_flags_and_sources_read_like_javascript() {
        let parsed = parse_slash_delimited_regex_query("/a/v").unwrap();
        assert_eq!((parsed.source(), parsed.flags()), ("a", "iv"));
        let empty = parse_slash_delimited_regex_query("//").unwrap();
        assert_eq!(empty.source(), "(?:)");
        assert!(parse_slash_delimited_regex_query("/x/z").is_none());
        let compiled = compile_search_regex("/abc");
        assert_eq!(compiled.regex.unwrap().source(), "\\/abc");
        assert!(compile_search_regex("a(b").invalid);
    }

    #[test]
    fn sticky_regex_matches_at_the_start_only() {
        let regex = SearchRegex::new("ord", "y").unwrap();
        assert!(regex.is_match("orders"));
        assert!(!regex.is_match("my_orders"));
    }

    #[test]
    fn expansion_state_tracks_filtered_and_auto_opened() {
        let mut state = SearchExpansion::default();
        assert!(!state.has_tracked_nodes());
        state.mark_filtered("a", true);
        state.mark_filtered("b", false);
        assert!(state.should_restore("a") && state.should_restore("b") && state.is_auto_expanded("a"));
        assert!(state.mark_unfiltered("b"));
        assert!(!state.mark_unfiltered("b"));
        state.clear();
        assert!(!state.has_tracked_nodes());
    }

    #[test]
    fn dispatch_mode_follows_regex_and_local() {
        assert_eq!(resolve_dispatch_mode("x", true, false, false), DispatchMode::Regex);
        assert_eq!(resolve_dispatch_mode("x", false, false, true), DispatchMode::None);
        assert_eq!(resolve_dispatch_mode("", false, true, false), DispatchMode::None);
        assert_eq!(resolve_dispatch_mode("x", false, true, false), DispatchMode::Ordinary);
        assert_eq!(remote_search_query(true, "^a"), "");
    }

    #[test]
    fn loading_tracker_ignores_a_superseded_end() {
        let mut tracker = SearchLoadingTracker::default();
        let first = tracker.begin();
        let second = tracker.begin();
        assert!(!tracker.end(first) && tracker.is_loading());
        assert!(tracker.end(second) && !tracker.is_loading());
        let third = tracker.begin();
        tracker.cancel();
        assert!(!tracker.end(third) && !tracker.is_loading());
    }
}
