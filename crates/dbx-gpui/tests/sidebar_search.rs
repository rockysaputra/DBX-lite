//! Replays `matchSidebarLabel`, the regex parsers and `filterSidebarTree` (and its siblings)
//! recorded in `tests/fixtures/sidebar-parity.json` (`search`, `searchTree`) against
//! `dbx_gpui::sidebar::search`, and checks the remote-search and locate planners on small trees.

use std::collections::HashSet;

use dbx_gpui::sidebar::node::{NodeType, TreeNode};
use dbx_gpui::sidebar::search::{
    collect_search_tasks, compile_search_regex, filter_roots_by_connection_state, filter_sidebar_tree,
    filter_to_connected_connections, filter_tree, locate_step, matcher_or_never, parse_slash_delimited_regex_query,
    project, resolve_filter_guards, resolve_object_search_filter, FilterContext, FilterOptions, LocateStep,
    LocateTarget, SearchExpansion, SearchQuery, SearchScope, SearchTask, SearchTaskKind, SweepContext,
};
use serde_json::{json, Value};

const FIXTURE: &str = include_str!("fixtures/sidebar-parity.json");

/// The generator's `searchRoots()` (scripts/gpui/sidebar-parity.mjs, "searchTree"), evaluated once.
const SEARCH_ROOTS: &str = r##"[{"id":"g1","label":"Prod","type":"connection-group","isExpanded":true,"children":[{"id":"c1","label":"Prod MySQL","type":"connection","connectionId":"c1","searchAliases":["db.example.com","root"],"isExpanded":true,"children":[{"id":"c1:shop","label":"shop","type":"database","connectionId":"c1","database":"shop","isExpanded":true,"children":[{"id":"c1:shop:__tables","label":"tree.tables","type":"group-tables","connectionId":"c1","database":"shop","isExpanded":true,"children":[{"id":"c1:shop:__tables:orders","label":"orders","type":"table","connectionId":"c1","database":"shop","isExpanded":false,"children":[{"id":"c1:shop:__tables:orders:__columns","label":"tree.columns","type":"group-columns","connectionId":"c1","children":[]}]},{"id":"c1:shop:__tables:order_items","label":"order_items","type":"table","connectionId":"c1","database":"shop","children":[]},{"id":"c1:shop:__tables:customers","label":"customers","type":"table","connectionId":"c1","database":"shop","comment":"buyers","children":[]},{"id":"c1:shop:__tables:camelCaseTable","label":"camelCaseTable","type":"table","connectionId":"c1","database":"shop","children":[]}]},{"id":"c1:shop:__views","label":"tree.views","type":"group-views","connectionId":"c1","database":"shop","isExpanded":false,"children":[{"id":"c1:shop:__views:v_orders","label":"v_orders","type":"view","connectionId":"c1","database":"shop","children":[]}]},{"id":"c1:shop:browser","label":"browser","type":"object-browser","connectionId":"c1","database":"shop","hiddenChildren":[{"id":"c1:shop:__procedures:order_proc","label":"order_proc","type":"procedure","connectionId":"c1","database":"shop"}]}]},{"id":"c1:admin","label":"Users","type":"user-admin","connectionId":"c1"}]}]},{"id":"c2","label":"Local SQLite","type":"connection","connectionId":"c2","searchAliases":["/tmp/local.db"],"isExpanded":false,"children":[]},{"id":"c3","label":"Orders Archive","type":"connection","connectionId":"c3","isExpanded":true,"children":[{"id":"c3:main","label":"main","type":"database","connectionId":"c3","database":"main","children":[]},{"id":"c3:admin","label":"Users","type":"user-admin","connectionId":"c3"}]}]"##;

fn cases(name: &str) -> Vec<Value> {
    let fixture: Value = serde_json::from_str(FIXTURE).expect("fixture is JSON");
    fixture[name].as_array().unwrap_or_else(|| panic!("fixture lacks {name}")).clone()
}

fn search_roots() -> Vec<TreeNode> {
    serde_json::from_str(SEARCH_ROOTS).expect("search roots")
}

fn projected(nodes: &[TreeNode]) -> Value {
    Value::Array(nodes.iter().map(project).collect())
}

fn set(value: &Value) -> HashSet<String> {
    value.as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_string()).collect()
}

fn regex_json(regex: Option<&dbx_gpui::sidebar::search::SearchRegex>) -> Value {
    regex.map_or(Value::Null, |regex| json!({ "source": regex.source(), "flags": regex.flags() }))
}

/// `matchSidebarLabel` (447 recorded cases, every tier, camelCase boundaries, separators and the
/// `/…/i` forms) and the two regex parsers.
#[test]
fn search_tiers_match_vue() {
    let all = cases("search");
    assert!(all.len() >= 447, "{} cases", all.len());
    for case in &all {
        match case["fn"].as_str().unwrap() {
            "matchSidebarLabel" => {
                let (label, query) = (case["label"].as_str().unwrap(), case["query"].as_str().unwrap());
                let regex = case["regexMode"].as_bool().unwrap();
                let found = matcher_or_never(&SearchQuery { text: query.to_string(), regex })(label);
                let actual =
                    found.map_or(Value::Null, |(kind, score)| json!({ "kind": kind.as_str(), "score": score }));
                assert_eq!(actual, case["output"], "{label:?} against {query:?} (regex mode {regex})");
            }
            "parseSlashDelimitedRegexQuery" => {
                let query = case["query"].as_str().unwrap();
                assert_eq!(regex_json(parse_slash_delimited_regex_query(query).as_ref()), case["output"], "{query:?}");
            }
            "compileSearchRegex" => {
                let query = case["query"].as_str().unwrap();
                let compiled = compile_search_regex(query);
                assert_eq!(regex_json(compiled.regex.as_ref()), case["output"]["regex"], "{query:?}");
                assert_eq!(compiled.invalid, case["output"]["invalid"].as_bool().unwrap(), "{query:?}");
            }
            other => panic!("unknown search fn {other}"),
        }
    }
}

/// `filterSidebarTree`, `filterSidebarTreeToConnectedConnections`, `resolveSidebarObjectSearchFilter`
/// and `resolveSidebarFilterGuards` over the generator's tree.
#[test]
fn search_tree_matches_vue() {
    let all = cases("searchTree");
    assert!(all.len() >= 30, "{} cases", all.len());
    for case in &all {
        match case["fn"].as_str().unwrap() {
            "filterSidebarTree" => {
                let query = case["query"].as_str().unwrap();
                let regex = case["regexMode"].as_bool().unwrap();
                let collapsed = set(&case["collapsedIds"]);
                let searchable: Option<HashSet<NodeType>> = case["searchableNodeTypes"]
                    .as_array()
                    .map(|types| types.iter().map(|name| NodeType::parse(name.as_str().unwrap())).collect());
                let matcher =
                    (!query.is_empty()).then(|| matcher_or_never(&SearchQuery { text: query.to_string(), regex }));
                let roots = search_roots();
                // `if (!matchLabel && searchableNodeTypes === undefined) return nodes`.
                let output = if matcher.is_none() && searchable.is_none() {
                    roots
                } else {
                    let options = FilterOptions {
                        matcher: matcher.as_deref(),
                        collapsed: &collapsed,
                        searchable: searchable.as_ref(),
                        pinned: &[],
                    };
                    filter_sidebar_tree(&roots, &options)
                };
                assert_eq!(
                    projected(&output),
                    case["output"],
                    "query {query:?}, collapsed {collapsed:?}, types {searchable:?}, regex {regex}"
                );
            }
            "filterSidebarTreeToConnectedConnections" => {
                let output = filter_to_connected_connections(&search_roots(), &set(&case["connectedIds"]));
                assert_eq!(projected(&output), case["output"], "connected {}", case["connectedIds"]);
            }
            "resolveSidebarObjectSearchFilter" => {
                let (target, query) = (case["targetNodeId"].as_str().unwrap(), case["query"].as_str().unwrap());
                let filter = resolve_object_search_filter(
                    &search_roots(),
                    target,
                    &SearchQuery { text: query.to_string(), regex: false },
                    None,
                );
                assert_eq!(json!(filter), case["output"], "{target} for {query:?}");
            }
            "resolveSidebarFilterGuards" => {
                let guards = resolve_filter_guards(
                    case["showConnectedOnly"].as_bool().unwrap(),
                    case["query"].as_str().unwrap(),
                    case["hasScopeFilter"].as_bool().unwrap(),
                );
                let actual = json!({ "isTreeSearchFiltering": guards.is_tree_search_filtering, "isRootListPartial": guards.is_root_list_partial });
                assert_eq!(actual, case["output"], "{case}");
            }
            other => panic!("unknown searchTree fn {other}"),
        }
    }
}

#[test]
fn connected_state_filter_keeps_groups_and_connections() {
    let connected: HashSet<String> = ["c1".to_string()].into();
    let mut stray = TreeNode::new("x", "x", NodeType::Table);
    stray.connection_id = Some("c9".into());
    let mut mine = TreeNode::new("y", "y", NodeType::Table);
    mine.connection_id = Some("c1".into());
    let kept = filter_roots_by_connection_state(
        vec![stray, mine, TreeNode::new("g", "g", NodeType::ConnectionGroup)],
        &connected,
    );
    let ids: Vec<&str> = kept.iter().map(|node| node.id.as_str()).collect();
    assert_eq!(ids, ["y", "g"]);
}

#[test]
fn scope_only_filter_keeps_matching_types_and_their_ancestors() {
    let collapsed = HashSet::new();
    let connected = HashSet::new();
    let context = FilterContext { collapsed: &collapsed, connected: &connected, pinned: &[] };
    let tree = filter_tree(&search_roots(), &SearchQuery::default(), &[SearchScope::Table], None, &context);
    let ids = tree.visible_ids();
    assert!(ids.contains(&"c1:shop:__tables:orders".to_string()));
    assert!(ids.contains(&"c1".to_string()), "ancestors stay");
    assert!(!ids.contains(&"c1:shop:__views:v_orders".to_string()), "views are out of scope");
    assert!(!ids.contains(&"c2".to_string()));
}

#[test]
fn connected_only_filter_drops_other_connections_and_empty_groups() {
    let collapsed = HashSet::new();
    let connected: HashSet<String> = ["c2".to_string()].into();
    let context = FilterContext { collapsed: &collapsed, connected: &connected, pinned: &[] };
    let tree = filter_tree(&search_roots(), &SearchQuery::default(), &[], Some(&connected), &context);
    assert_eq!(tree.visible_ids(), ["c2"]);
}

fn folder_tree() -> Vec<TreeNode> {
    let tree = json!([{
        "id": "c1", "label": "Conn", "type": "connection", "connectionId": "c1", "children": [{
            "id": "c1:main", "label": "main", "type": "database", "connectionId": "c1", "database": "main", "children": [
                { "id": "c1:main:__tables", "label": "tree.tables", "type": "group-tables", "connectionId": "c1", "database": "main", "children": [
                    { "id": "c1:main:__tables:t1", "label": "t1", "type": "table", "connectionId": "c1", "database": "main", "tableName": "t1" },
                    { "id": "c1:main:__tables:t2", "label": "t2", "type": "table", "connectionId": "c1", "database": "main", "tableName": "t2" },
                ] },
                { "id": "c1:main:__views", "label": "tree.views", "type": "group-views", "connectionId": "c1", "database": "main" },
            ],
        }],
    }]);
    serde_json::from_value(tree).unwrap()
}

#[test]
fn sweep_filters_folders_of_the_active_connection_only() {
    let roots = folder_tree();
    let connected: HashSet<String> = ["c1".to_string()].into();
    let loaded: HashSet<String> = ["c1".to_string()].into();
    let expanded: HashSet<String> = ["c1".to_string(), "c1:main".to_string()].into();
    let expansion = SearchExpansion::default();
    let never = |_: &TreeNode| false;
    let plan = |active: Option<&str>| {
        let context = SweepContext {
            connected: &connected,
            active_connection: active,
            expanded: &expanded,
            loaded: &loaded,
            expansion: &expansion,
            preserves: &never,
        };
        collect_search_tasks(&roots, &context, &HashSet::new())
    };
    let task =
        |id: &str, was_collapsed: bool| SearchTask { id: id.into(), kind: SearchTaskKind::FilterFolder, was_collapsed };
    assert_eq!(plan(Some("c1")), [task("c1:main:__tables", true), task("c1:main:__views", true)]);
    assert!(plan(Some("c9")).is_empty(), "only the active connection is searched below its root");
}

#[test]
fn sweep_loads_a_connected_root_and_empty_containers_and_respects_scheduling() {
    let mut roots = folder_tree();
    roots[0].children.as_mut().unwrap()[0].children = Some(Vec::new());
    let connected: HashSet<String> = ["c1".to_string()].into();
    let (loaded, expanded) = (HashSet::new(), HashSet::new());
    let expansion = SearchExpansion::default();
    let never = |_: &TreeNode| false;
    let context = SweepContext {
        connected: &connected,
        active_connection: Some("c1"),
        expanded: &expanded,
        loaded: &loaded,
        expansion: &expansion,
        preserves: &never,
    };
    let tasks = collect_search_tasks(&roots, &context, &HashSet::new());
    let kinds: Vec<(&str, SearchTaskKind)> = tasks.iter().map(|task| (task.id.as_str(), task.kind)).collect();
    assert_eq!(kinds, [("c1", SearchTaskKind::ConnectionRoot), ("c1:main", SearchTaskKind::Container)]);
    let scheduled: HashSet<String> = ["c1".to_string(), "c1:main".to_string()].into();
    assert!(collect_search_tasks(&roots, &context, &scheduled).is_empty());
}

#[test]
fn folders_under_a_matching_row_list_everything_again() {
    let roots = folder_tree();
    let connected: HashSet<String> = ["c1".to_string()].into();
    let loaded: HashSet<String> = ["c1".to_string()].into();
    let expanded = HashSet::new();
    let mut expansion = SearchExpansion::default();
    expansion.mark_filtered("c1:main:__tables", false);
    let preserves = |node: &TreeNode| node.id == "c1:main";
    let context = SweepContext {
        connected: &connected,
        active_connection: Some("c1"),
        expanded: &expanded,
        loaded: &loaded,
        expansion: &expansion,
        preserves: &preserves,
    };
    let tasks = collect_search_tasks(&roots, &context, &HashSet::new());
    let kinds: Vec<(&str, SearchTaskKind)> = tasks.iter().map(|task| (task.id.as_str(), task.kind)).collect();
    // Only the folder search filtered earlier is reloaded; the other stays as it is.
    assert_eq!(kinds, [("c1:main:__tables", SearchTaskKind::UnfilterFolder)]);
}

#[test]
fn locate_walks_down_to_the_table() {
    let roots = folder_tree();
    let target = LocateTarget {
        connection_id: "c1".into(),
        database: Some("main".into()),
        schema: None,
        table: Some("t2".into()),
        saved_sql_id: None,
    };
    let nothing_loaded = |_: &TreeNode| false;
    assert_eq!(locate_step(&roots, &nothing_loaded, &target), LocateStep::Load("c1".into()));
    let rows_in = |node: &TreeNode| node.children.is_some();
    assert_eq!(
        locate_step(&roots, &rows_in, &target),
        LocateStep::Found(["c1", "c1:main", "c1:main:__tables", "c1:main:__tables:t2"].map(String::from).to_vec())
    );
    // The views folder has not loaded and the table is not in the tables folder.
    let missing = LocateTarget { table: Some("v1".into()), ..target.clone() };
    assert_eq!(locate_step(&roots, &rows_in, &missing), LocateStep::Load("c1:main:__views".into()));
    let unknown = LocateTarget { connection_id: "c9".into(), ..target };
    assert_eq!(locate_step(&roots, &rows_in, &unknown), LocateStep::Missing);
}

#[test]
fn locate_asks_for_every_page_when_the_table_is_further_down() {
    let mut roots = folder_tree();
    let folder = &mut roots[0].children.as_mut().unwrap()[0].children.as_mut().unwrap()[0];
    folder.children.as_mut().unwrap().push(TreeNode::new("c1:main:__tables:__load_more", "more", NodeType::LoadMore));
    let target = LocateTarget {
        connection_id: "c1".into(),
        database: Some("main".into()),
        schema: None,
        table: Some("t99".into()),
        saved_sql_id: None,
    };
    let rows_in = |node: &TreeNode| node.children.is_some();
    assert_eq!(locate_step(&roots, &rows_in, &target), LocateStep::LoadAll("c1:main:__tables".into()));
}
