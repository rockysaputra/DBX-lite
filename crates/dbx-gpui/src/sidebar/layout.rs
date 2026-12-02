//! The sidebar layout: connection groups and the manual order of groups and connections
//! (`SidebarLayout`, types/database.ts:998-1008), with the operations of lib/sidebar/sidebarLayout.ts,
//! and the root rows built from it (`buildTreeNodesFromLayout`, `sortConnectionListForDisplay`).
//!
//! JSON shape: `{ groups: [{id, name, collapsed}], order: [{type: "group", id, children} |
//! {type: "connection", id}] }`. A group entry may still carry the legacy `connectionIds` instead
//! of `children`; it is read as connection children. Top-level and group fields this module does
//! not name are kept, so a load → save round trip never loses data.

use std::collections::HashSet;

use dbx_core::models::connection::ConnectionConfig;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::node::{NodeType, TreeNode};
use super::ordering::sidebar_collator_cmp;
use super::pins::{apply_pins, migrate_legacy_pinned, order_pinned};

/// `ConnectionGroup`. Unknown fields are kept in `extra`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConnectionGroup {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl ConnectionGroup {
    pub fn new(id: impl Into<String>, name: impl Into<String>, collapsed: bool) -> Self {
        ConnectionGroup { id: id.into(), name: name.into(), collapsed, extra: Map::new() }
    }
}

/// `SidebarOrderEntry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrderEntry {
    Group { id: String, children: Vec<OrderEntry> },
    Connection { id: String },
}

impl OrderEntry {
    pub fn id(&self) -> &str {
        match self {
            OrderEntry::Group { id, .. } | OrderEntry::Connection { id } => id,
        }
    }

    /// Vue treats every entry that is not `type: "connection"` as a group (`normalizeEntry`);
    /// `entryChildren` reads `children`, else the legacy `connectionIds`.
    fn from_value(value: &Value) -> Option<OrderEntry> {
        let id = value.get("id")?.as_str()?.to_string();
        if value.get("type").and_then(Value::as_str) == Some("connection") {
            return Some(OrderEntry::Connection { id });
        }
        let children = match (value.get("children"), value.get("connectionIds")) {
            (Some(Value::Array(children)), _) => children.iter().filter_map(OrderEntry::from_value).collect(),
            (None | Some(Value::Null), Some(Value::Array(ids))) => {
                ids.iter().filter_map(Value::as_str).map(|id| OrderEntry::Connection { id: id.to_string() }).collect()
            }
            _ => Vec::new(),
        };
        Some(OrderEntry::Group { id, children })
    }

    fn to_value(&self) -> Value {
        match self {
            OrderEntry::Group { id, children } => {
                json!({ "type": "group", "id": id, "children": children.iter().map(OrderEntry::to_value).collect::<Vec<_>>() })
            }
            OrderEntry::Connection { id } => json!({ "type": "connection", "id": id }),
        }
    }
}

/// A drop on a tree row: before it, after it, or into it (a group).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropPosition {
    Before,
    After,
    Inside,
}

impl DropPosition {
    /// `"before"` / `"after"` / `"inside"`.
    pub fn parse(value: &str) -> Option<DropPosition> {
        match value {
            "before" => Some(DropPosition::Before),
            "after" => Some(DropPosition::After),
            "inside" => Some(DropPosition::Inside),
            _ => None,
        }
    }
}

/// `sidebarConnectionSortMode` (`ConnectionListSortMode`: "manual" | "asc" | "desc").
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConnectionSortMode {
    #[default]
    Manual,
    NameAsc,
    NameDesc,
}

impl ConnectionSortMode {
    /// `normalizeConnectionListSortMode`: anything but `"asc"` / `"desc"` is manual.
    pub fn from_setting(value: &str) -> ConnectionSortMode {
        match value {
            "asc" => ConnectionSortMode::NameAsc,
            "desc" => ConnectionSortMode::NameDesc,
            _ => ConnectionSortMode::Manual,
        }
    }
}

/// `ConnectionGroupDestinationRow`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GroupDestinationRow {
    pub id: String,
    pub name: String,
    pub depth: usize,
    pub path: Vec<String>,
}

/// `SidebarLayout`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SidebarLayout {
    pub groups: Vec<ConnectionGroup>,
    pub order: Vec<OrderEntry>,
    extra: Map<String, Value>,
}

/// `removeEntry`: removes the first entry (connection or group) with `id`, depth first.
fn remove_entry(entries: &mut Vec<OrderEntry>, id: &str) -> Option<OrderEntry> {
    for index in 0..entries.len() {
        if entries[index].id() == id {
            return Some(entries.remove(index));
        }
        if let OrderEntry::Group { children, .. } = &mut entries[index] {
            if let Some(removed) = remove_entry(children, id) {
                return Some(removed);
            }
        }
    }
    None
}

/// `findGroupEntry`: the children of the first group entry with `id`, depth first.
fn find_group_children<'a>(entries: &'a mut [OrderEntry], id: &str) -> Option<&'a mut Vec<OrderEntry>> {
    for entry in entries.iter_mut() {
        if let OrderEntry::Group { id: group_id, children } = entry {
            if group_id == id {
                return Some(children);
            }
            if let Some(found) = find_group_children(children, id) {
                return Some(found);
            }
        }
    }
    None
}

/// `containsGroup`.
fn contains_group(entry: &OrderEntry, id: &str) -> bool {
    match entry {
        OrderEntry::Group { id: group_id, children } => {
            group_id == id || children.iter().any(|child| contains_group(child, id))
        }
        OrderEntry::Connection { .. } => false,
    }
}

/// `findEntryParentGroupId`: `Some(None)` at top level, `Some(Some(group))` inside a group.
fn entry_parent_group<'a>(entries: &'a [OrderEntry], id: &str, parent: Option<&'a str>) -> Option<Option<&'a str>> {
    for entry in entries {
        if entry.id() == id {
            return Some(parent);
        }
        if let OrderEntry::Group { id: group_id, children } = entry {
            if let Some(found) = entry_parent_group(children, id, Some(group_id)) {
                return Some(found);
            }
        }
    }
    None
}

/// `findConnectionLocation(...).groupId` with the same `Some(None)` / `Some(Some(_))` shape.
fn connection_parent_group<'a>(
    entries: &'a [OrderEntry],
    id: &str,
    parent: Option<&'a str>,
) -> Option<Option<&'a str>> {
    for entry in entries {
        match entry {
            OrderEntry::Connection { id: connection_id } if connection_id == id => return Some(parent),
            OrderEntry::Group { id: group_id, children } => {
                if let Some(found) = connection_parent_group(children, id, Some(group_id)) {
                    return Some(found);
                }
            }
            OrderEntry::Connection { .. } => {}
        }
    }
    None
}

fn collect_connection_ids(entries: &[OrderEntry], out: &mut Vec<String>) {
    for entry in entries {
        match entry {
            OrderEntry::Connection { id } => out.push(id.clone()),
            OrderEntry::Group { children, .. } => collect_connection_ids(children, out),
        }
    }
}

/// A non-empty id, as Vue's truthiness checks (`if (targetGroupId)`) read it.
fn non_empty(id: Option<&str>) -> Option<&str> {
    id.filter(|id| !id.is_empty())
}

impl SidebarLayout {
    pub fn new(groups: Vec<ConnectionGroup>, order: Vec<OrderEntry>) -> Self {
        SidebarLayout { groups, order, extra: Map::new() }
    }

    /// The stored layout JSON. `None`, a non-object and unreadable members read as empty; group
    /// rows without an `id` and order entries without an `id` are skipped.
    pub fn from_value(value: Option<&Value>) -> Self {
        let Some(Value::Object(object)) = value else { return SidebarLayout::default() };
        let groups = object
            .get("groups")
            .and_then(Value::as_array)
            .map(|groups| groups.iter().filter_map(|group| serde_json::from_value(group.clone()).ok()).collect())
            .unwrap_or_default();
        let order = object
            .get("order")
            .and_then(Value::as_array)
            .map(|entries| entries.iter().filter_map(OrderEntry::from_value).collect())
            .unwrap_or_default();
        let extra = object
            .iter()
            .filter(|(key, _)| *key != "groups" && *key != "order")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        SidebarLayout { groups, order, extra }
    }

    pub fn to_value(&self) -> Value {
        let mut object = self.extra.clone();
        object.insert("groups".into(), serde_json::to_value(&self.groups).expect("groups serialize"));
        object.insert("order".into(), Value::Array(self.order.iter().map(OrderEntry::to_value).collect()));
        Value::Object(object)
    }

    /// `reconcileLayout(connectionIds, layout)` (sidebarLayout.ts:76-106): unknown connection ids,
    /// groups missing from `groups` (with their subtrees) and repeats are dropped; saved ids the
    /// layout does not place are appended at the top level in `connection_ids` order; groups no
    /// entry uses are dropped from `groups`.
    pub fn reconcile(self, connection_ids: &[String]) -> Self {
        fn normalize(
            entry: &OrderEntry,
            valid_ids: &HashSet<&str>,
            valid_groups: &HashSet<String>,
            seen_connections: &mut HashSet<String>,
            seen_groups: &mut HashSet<String>,
        ) -> Option<OrderEntry> {
            match entry {
                OrderEntry::Connection { id } => {
                    (valid_ids.contains(id.as_str()) && seen_connections.insert(id.clone())).then(|| entry.clone())
                }
                OrderEntry::Group { id, children } => {
                    if !valid_groups.contains(id) || !seen_groups.insert(id.clone()) {
                        return None;
                    }
                    let children = children
                        .iter()
                        .filter_map(|child| normalize(child, valid_ids, valid_groups, seen_connections, seen_groups))
                        .collect();
                    Some(OrderEntry::Group { id: id.clone(), children })
                }
            }
        }
        fn used_groups(entries: &[OrderEntry], out: &mut HashSet<String>) {
            for entry in entries {
                if let OrderEntry::Group { id, children } = entry {
                    out.insert(id.clone());
                    used_groups(children, out);
                }
            }
        }

        let valid_ids: HashSet<&str> = connection_ids.iter().map(String::as_str).collect();
        let valid_groups: HashSet<String> = self.groups.iter().map(|group| group.id.clone()).collect();
        let mut seen_connections = HashSet::new();
        let mut seen_groups = HashSet::new();
        let mut order: Vec<OrderEntry> = self
            .order
            .iter()
            .filter_map(|entry| normalize(entry, &valid_ids, &valid_groups, &mut seen_connections, &mut seen_groups))
            .collect();
        for id in connection_ids {
            if !seen_connections.contains(id) {
                order.push(OrderEntry::Connection { id: id.clone() });
            }
        }
        let mut used = HashSet::new();
        used_groups(&order, &mut used);
        let groups = self.groups.into_iter().filter(|group| used.contains(&group.id)).collect();
        SidebarLayout { groups, order, extra: self.extra }
    }

    /// Connection ids in order, depth first (groups flattened).
    pub fn connection_ids(&self) -> Vec<String> {
        let mut out = Vec::new();
        collect_connection_ids(&self.order, &mut out);
        out
    }

    /// The group a connection sits in: `Some(None)` at top level, `None` when it is not placed.
    pub fn connection_group(&self, connection_id: &str) -> Option<Option<&str>> {
        connection_parent_group(&self.order, connection_id, None)
    }

    fn expand_group(&mut self, id: &str) {
        for group in self.groups.iter_mut().filter(|group| group.id == id) {
            group.collapsed = false;
        }
    }

    /// `expandGroups`: each listed group opens.
    pub fn expand_groups(&mut self, ids: &[String]) {
        for id in ids {
            self.expand_group(id);
        }
    }

    /// `createGroup` (sidebarLayout.ts:519-545): a new expanded group at the end of `parent`
    /// (which is expanded), or of the top level when `parent` is `None` or unknown. Returns its id.
    pub fn create_group(&mut self, name: &str, parent: Option<&str>, new_id: &mut dyn FnMut() -> String) -> String {
        let id = new_id();
        let entry = OrderEntry::Group { id: id.clone(), children: Vec::new() };
        let parent = non_empty(parent);
        let parent_found = match parent.and_then(|parent| find_group_children(&mut self.order, parent)) {
            Some(children) => {
                children.push(entry);
                true
            }
            None => {
                self.order.push(entry);
                false
            }
        };
        self.groups.push(ConnectionGroup::new(id.clone(), name, false));
        if let (true, Some(parent)) = (parent_found, parent) {
            self.expand_group(parent);
        }
        id
    }

    /// `renameGroup`.
    pub fn rename_group(&mut self, id: &str, name: &str) {
        for group in self.groups.iter_mut().filter(|group| group.id == id) {
            group.name = name.to_string();
        }
    }

    /// `connectionIdsInGroups` (sidebarLayout.ts:554-579): the connections under the outermost
    /// listed groups, nested groups included, each once, in order.
    pub fn connection_ids_in_groups(&self, ids: &[String]) -> Vec<String> {
        fn visit(entries: &[OrderEntry], targets: &HashSet<&str>, out: &mut Vec<String>) {
            for entry in entries {
                if let OrderEntry::Group { id, children } = entry {
                    if targets.contains(id.as_str()) {
                        collect_connection_ids(children, out);
                    } else {
                        visit(children, targets, out);
                    }
                }
            }
        }
        let targets: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut found = Vec::new();
        visit(&self.order, &targets, &mut found);
        let mut seen = HashSet::new();
        found.into_iter().filter(|id| seen.insert(id.clone())).collect()
    }

    /// `removeConnectionGroups` (connectionStore.ts:8454-8463) on the layout: with
    /// `delete_connections`, the groups' connections (`connectionIdsInGroups`, before the delete)
    /// leave the layout and are returned for the caller to delete; then `deleteGroups`
    /// (sidebarLayout.ts:617-643) drops the groups, lifting their remaining children into the
    /// parent in place. Unknown ids change nothing.
    pub fn delete_groups(&mut self, ids: &[String], delete_connections: bool) -> Vec<String> {
        let connection_ids = if delete_connections { self.connection_ids_in_groups(ids) } else { Vec::new() };
        for id in &connection_ids {
            self.remove_connection(id);
        }
        fn flatten_deleted(children: Vec<OrderEntry>, removed: &mut HashSet<String>) -> Vec<OrderEntry> {
            children
                .into_iter()
                .flat_map(|child| match child {
                    OrderEntry::Connection { .. } => vec![child],
                    OrderEntry::Group { id, children } => {
                        removed.insert(id);
                        flatten_deleted(children, removed)
                    }
                })
                .collect()
        }
        fn remove_groups(
            entries: Vec<OrderEntry>,
            targets: &HashSet<&str>,
            removed: &mut HashSet<String>,
        ) -> Vec<OrderEntry> {
            entries
                .into_iter()
                .flat_map(|entry| match entry {
                    OrderEntry::Connection { .. } => vec![entry],
                    OrderEntry::Group { id, children } if targets.contains(id.as_str()) => {
                        removed.insert(id);
                        flatten_deleted(children, removed)
                    }
                    OrderEntry::Group { id, children } => {
                        vec![OrderEntry::Group { id, children: remove_groups(children, targets, removed) }]
                    }
                })
                .collect()
        }
        let targets: HashSet<&str> = ids.iter().map(String::as_str).collect();
        if !targets.is_empty() {
            let mut removed = HashSet::new();
            let order = remove_groups(self.order.clone(), &targets, &mut removed);
            if !removed.is_empty() {
                self.order = order;
                self.groups.retain(|group| !removed.contains(&group.id));
            }
        }
        connection_ids
    }

    /// `removeConnectionFromSidebarLayout`: the first entry with this id leaves the order.
    pub fn remove_connection(&mut self, id: &str) {
        remove_entry(&mut self.order, id);
    }

    /// `moveConnectionToGroup` (sidebarLayout.ts:444-458) for each id in turn: the connection
    /// leaves its place and goes to the end of `group` (which is expanded), or to the end of the
    /// top level when `group` is `None` or not in the order.
    pub fn move_connections_to_group(&mut self, ids: &[String], group: Option<&str>) {
        let group = non_empty(group);
        for id in ids {
            remove_entry(&mut self.order, id);
            let entry = OrderEntry::Connection { id: id.clone() };
            match group.and_then(|group| find_group_children(&mut self.order, group)) {
                Some(children) => {
                    children.push(entry);
                    self.expand_group(group.unwrap_or_default());
                }
                None => self.order.push(entry),
            }
        }
    }

    /// `appendConnectionToLayout` (sidebarLayout.ts:667).
    pub fn append_connection(&mut self, id: &str, group: Option<&str>) {
        self.move_connections_to_group(&[id.to_string()], group);
    }

    /// `reorderEntry` (sidebarLayout.ts:476-507).
    fn reorder_entry(&mut self, dragged_id: &str, target: &str, position: DropPosition) {
        if dragged_id == target {
            return;
        }
        let mut order = self.order.clone();
        let Some(dragged) = remove_entry(&mut order, dragged_id) else { return };
        if contains_group(&dragged, target) {
            return;
        }
        if position == DropPosition::Inside {
            if let Some(children) = find_group_children(&mut order, target) {
                children.push(dragged);
                self.order = order;
                return;
            }
        }
        fn insert_near(
            entries: &mut Vec<OrderEntry>,
            target: &str,
            position: DropPosition,
            dragged: &mut Option<OrderEntry>,
        ) {
            for index in 0..entries.len() {
                if entries[index].id() == target {
                    let at = if position == DropPosition::After { index + 1 } else { index };
                    entries.insert(at, dragged.take().expect("dragged is inserted once"));
                    return;
                }
                if let OrderEntry::Group { children, .. } = &mut entries[index] {
                    insert_near(children, target, position, dragged);
                    if dragged.is_none() {
                        return;
                    }
                }
            }
        }
        let mut dragged = Some(dragged);
        insert_near(&mut order, target, position, &mut dragged);
        if let Some(dragged) = dragged {
            order.push(dragged);
        }
        self.order = order;
    }

    /// `reorderEntries` (sidebarLayout.ts:509-517): each dragged entry in turn moves before, after
    /// or into `target`. With `preserve_same_group_order`, an entry dropped into the group it is
    /// already in stays where it is.
    pub fn reorder_entries(
        &mut self,
        dragged: &[String],
        target: &str,
        position: DropPosition,
        preserve_same_group_order: bool,
    ) {
        for dragged_id in dragged {
            if dragged_id == target {
                continue;
            }
            if position == DropPosition::Inside
                && preserve_same_group_order
                && entry_parent_group(&self.order, dragged_id, None) == Some(Some(target))
            {
                continue;
            }
            self.reorder_entry(dragged_id, target, position);
        }
    }

    /// `toggleGroupCollapsed`.
    pub fn toggle_group_collapsed(&mut self, id: &str) {
        for group in self.groups.iter_mut().filter(|group| group.id == id) {
            group.collapsed = !group.collapsed;
        }
    }

    /// `collapseAllGroups`.
    pub fn collapse_all_groups(&mut self) {
        for group in &mut self.groups {
            group.collapsed = true;
        }
    }

    /// `connectionGroupDestinationRows` (sidebarLayout.ts:366-386): each group in tree order, depth
    /// first, with its path of names. Groups missing from `groups` (and their subtrees) and
    /// repeats are skipped.
    pub fn group_destination_rows(&self) -> Vec<GroupDestinationRow> {
        fn visit(
            entries: &[OrderEntry],
            parent: &[String],
            groups: &[ConnectionGroup],
            seen: &mut HashSet<String>,
            rows: &mut Vec<GroupDestinationRow>,
        ) {
            for entry in entries {
                let OrderEntry::Group { id, children } = entry else { continue };
                if seen.contains(id) {
                    continue;
                }
                let Some(group) = groups.iter().find(|group| &group.id == id) else { continue };
                seen.insert(id.clone());
                let mut path = parent.to_vec();
                path.push(group.name.clone());
                rows.push(GroupDestinationRow {
                    id: group.id.clone(),
                    name: group.name.clone(),
                    depth: parent.len(),
                    path: path.clone(),
                });
                visit(children, &path, groups, seen, rows);
            }
        }
        let mut rows = Vec::new();
        visit(&self.order, &[], &self.groups, &mut HashSet::new(), &mut rows);
        rows
    }

    /// `hasSidebarLayoutEntries` (sidebarLayout.ts:9-11).
    pub fn has_entries(&self) -> bool {
        !self.groups.is_empty() || !self.order.is_empty()
    }

    /// `buildSidebarLayoutFromFolderPaths` (sidebarLayout.ts:17-51): a nested group per
    /// slash-delimited folder path (declared `folder_paths` first, then each connection's), each
    /// connection under its folder; `None` when no folder results. `new_id` is Vue's `uuid()`.
    pub fn from_folder_paths(
        connection_ids: &[String],
        folder_paths: &[String],
        connection_folder_paths: &std::collections::HashMap<String, String>,
        new_id: &mut dyn FnMut() -> String,
    ) -> Option<SidebarLayout> {
        use std::collections::HashMap;

        struct Builder<'a> {
            groups: Vec<ConnectionGroup>,
            // Path of the group entry -> its id; the tree is rebuilt from these at the end.
            ids: HashMap<String, String>,
            // Children of each group id, then the top level, in insertion order.
            children: HashMap<String, Vec<Child>>,
            top: Vec<Child>,
            new_id: &'a mut dyn FnMut() -> String,
        }
        enum Child {
            Group(String),
            Connection(String),
        }
        impl Builder<'_> {
            fn ensure_folder(&mut self, path: &str) -> Option<String> {
                let mut parent: Option<String> = None;
                let mut current = String::new();
                for segment in path.split('/').filter(|segment| !segment.is_empty()) {
                    if !current.is_empty() {
                        current.push('/');
                    }
                    current.push_str(segment);
                    let id = match self.ids.get(&current) {
                        Some(id) => id.clone(),
                        None => {
                            let id = (self.new_id)();
                            self.ids.insert(current.clone(), id.clone());
                            self.children.insert(id.clone(), Vec::new());
                            self.groups.push(ConnectionGroup::new(id.clone(), segment, false));
                            match &parent {
                                Some(parent) => {
                                    self.children.entry(parent.clone()).or_default().push(Child::Group(id.clone()))
                                }
                                None => self.top.push(Child::Group(id.clone())),
                            }
                            id
                        }
                    };
                    parent = Some(id);
                }
                parent
            }
        }
        fn build(children: &[Child], all: &HashMap<String, Vec<Child>>) -> Vec<OrderEntry> {
            children
                .iter()
                .map(|child| match child {
                    Child::Connection(id) => OrderEntry::Connection { id: id.clone() },
                    Child::Group(id) => OrderEntry::Group {
                        id: id.clone(),
                        children: build(all.get(id).map_or(&[], Vec::as_slice), all),
                    },
                })
                .collect()
        }

        let mut builder =
            Builder { groups: Vec::new(), ids: HashMap::new(), children: HashMap::new(), top: Vec::new(), new_id };
        for path in folder_paths {
            builder.ensure_folder(path);
        }
        for id in connection_ids {
            let folder = connection_folder_paths.get(id).and_then(|path| builder.ensure_folder(path));
            match folder {
                Some(folder) => builder.children.entry(folder).or_default().push(Child::Connection(id.clone())),
                None => builder.top.push(Child::Connection(id.clone())),
            }
        }
        if builder.groups.is_empty() {
            return None;
        }
        let order = build(&builder.top, &builder.children);
        Some(SidebarLayout::new(builder.groups, order))
    }

    /// `filterSidebarLayoutByConnectionIds` (sidebarLayout.ts:115-157): only the listed
    /// connections stay (each once), groups left empty are dropped.
    pub fn filter_by_connection_ids(&self, ids: &[String]) -> SidebarLayout {
        fn prune(
            entry: &OrderEntry,
            valid: &HashSet<&str>,
            groups: &HashSet<&str>,
            seen_connections: &mut HashSet<String>,
            seen_groups: &mut HashSet<String>,
        ) -> Option<OrderEntry> {
            match entry {
                OrderEntry::Connection { id } => {
                    (valid.contains(id.as_str()) && seen_connections.insert(id.clone())).then(|| entry.clone())
                }
                OrderEntry::Group { id, children } => {
                    if !groups.contains(id.as_str()) || !seen_groups.insert(id.clone()) {
                        return None;
                    }
                    let children: Vec<OrderEntry> = children
                        .iter()
                        .filter_map(|child| prune(child, valid, groups, seen_connections, seen_groups))
                        .collect();
                    (!children.is_empty()).then(|| OrderEntry::Group { id: id.clone(), children })
                }
            }
        }
        fn used(entries: &[OrderEntry], out: &mut HashSet<String>) {
            for entry in entries {
                if let OrderEntry::Group { id, children } = entry {
                    out.insert(id.clone());
                    used(children, out);
                }
            }
        }
        let valid: HashSet<&str> = ids.iter().map(String::as_str).filter(|id| !id.is_empty()).collect();
        let groups: HashSet<&str> = self.groups.iter().map(|group| group.id.as_str()).collect();
        let (mut seen_connections, mut seen_groups) = (HashSet::new(), HashSet::new());
        let order: Vec<OrderEntry> = self
            .order
            .iter()
            .filter_map(|entry| prune(entry, &valid, &groups, &mut seen_connections, &mut seen_groups))
            .collect();
        let mut used_groups = HashSet::new();
        used(&order, &mut used_groups);
        let kept = self.groups.iter().filter(|group| used_groups.contains(&group.id)).cloned().collect();
        SidebarLayout { groups: kept, order, extra: self.extra.clone() }
    }

    /// `remapSidebarLayoutConnectionIds` (sidebarLayout.ts:159-175): connection ids through
    /// `id_map` (unmapped connections leave; groups stay, even when emptied).
    pub fn remap_connection_ids(&self, id_map: &std::collections::HashMap<String, String>) -> SidebarLayout {
        fn remap(entries: &[OrderEntry], id_map: &std::collections::HashMap<String, String>) -> Vec<OrderEntry> {
            entries
                .iter()
                .filter_map(|entry| match entry {
                    OrderEntry::Connection { id } => id_map.get(id).map(|id| OrderEntry::Connection { id: id.clone() }),
                    OrderEntry::Group { id, children } => {
                        Some(OrderEntry::Group { id: id.clone(), children: remap(children, id_map) })
                    }
                })
                .collect()
        }
        SidebarLayout { groups: self.groups.clone(), order: remap(&self.order, id_map), extra: self.extra.clone() }
    }

    /// `mergeSidebarLayout` (sidebarLayout.ts:177-221): the imported layout owns the placement of
    /// the connections it lists; its folders are matched by name within a level (a repeated
    /// import reuses them), and new ones get a fresh id from `new_id`.
    pub fn merge(&self, imported: &SidebarLayout, new_id: &mut dyn FnMut() -> String) -> SidebarLayout {
        use std::collections::HashMap;

        fn merge_into(
            target: &mut Vec<OrderEntry>,
            source: &[OrderEntry],
            imported_groups: &HashMap<&str, &ConnectionGroup>,
            groups: &mut Vec<ConnectionGroup>,
            names: &mut HashMap<String, String>,
            new_id: &mut dyn FnMut() -> String,
        ) {
            for entry in source {
                match entry {
                    OrderEntry::Connection { id } => target.push(OrderEntry::Connection { id: id.clone() }),
                    OrderEntry::Group { id, children } => {
                        let Some(group) = imported_groups.get(id.as_str()) else { continue };
                        let existing = target.iter().position(|candidate| {
                            matches!(candidate, OrderEntry::Group { id, .. }
                                if names.get(id).is_some_and(|name| *name == group.name))
                        });
                        let index = match existing {
                            Some(index) => index,
                            None => {
                                let id = new_id();
                                let mut fresh = (*group).clone();
                                fresh.id = id.clone();
                                groups.push(fresh);
                                names.insert(id.clone(), group.name.clone());
                                target.push(OrderEntry::Group { id, children: Vec::new() });
                                target.len() - 1
                            }
                        };
                        if let OrderEntry::Group { children: destination, .. } = &mut target[index] {
                            merge_into(destination, children, imported_groups, groups, names, new_id);
                        }
                    }
                }
            }
        }

        let imported_groups: HashMap<&str, &ConnectionGroup> =
            imported.groups.iter().map(|group| (group.id.as_str(), group)).collect();
        let mut groups = self.groups.clone();
        let mut names: HashMap<String, String> =
            groups.iter().map(|group| (group.id.clone(), group.name.clone())).collect();
        let mut order = self.order.clone();
        for id in imported.connection_ids() {
            remove_entry(&mut order, &id);
        }
        merge_into(&mut order, &imported.order, &imported_groups, &mut groups, &mut names, new_id);
        SidebarLayout { groups, order, extra: self.extra.clone() }
    }
}

/// `connectionSidebarSearchAliases` (sidebarLayout.ts:229-231): host and user name, blanks dropped.
pub fn connection_search_aliases(host: &str, username: &str) -> Vec<String> {
    [host, username].into_iter().filter(|value| !value.trim().is_empty()).map(str::to_string).collect()
}

/// `makeConnectionNode` (sidebarLayout.ts:233-246).
fn connection_node(config: &ConnectionConfig, pinned: bool) -> TreeNode {
    let mut node = TreeNode::new(config.id.clone(), config.name.clone(), NodeType::Connection);
    node.search_aliases = Some(connection_search_aliases(&config.host, &config.username));
    node.connection_id = Some(config.id.clone());
    node.is_expanded = Some(false);
    node.children = Some(Vec::new());
    node.pinned = Some(pinned);
    // Vue `config.note || null`; null and absent read alike.
    node.comment = Some(config.note.clone()).filter(|note| !note.is_empty());
    node
}

/// The layout's rows, unordered by pins; `pinned(node)` gives each row's `pinned` flag.
fn layout_nodes(
    layout: &SidebarLayout,
    configs: &[ConnectionConfig],
    pinned: &dyn Fn(&TreeNode) -> bool,
) -> Vec<TreeNode> {
    fn build(
        entries: &[OrderEntry],
        layout: &SidebarLayout,
        configs: &[ConnectionConfig],
        pinned: &dyn Fn(&TreeNode) -> bool,
    ) -> Vec<TreeNode> {
        let mut nodes = Vec::new();
        for entry in entries {
            match entry {
                OrderEntry::Connection { id } => {
                    if let Some(config) = configs.iter().find(|config| &config.id == id) {
                        let mut node = connection_node(config, false);
                        node.pinned = Some(pinned(&node));
                        nodes.push(node);
                    }
                }
                OrderEntry::Group { id, children } => {
                    let Some(group) = layout.groups.iter().find(|group| &group.id == id) else { continue };
                    let mut node = TreeNode::new(group.id.clone(), group.name.clone(), NodeType::ConnectionGroup);
                    node.pinned = Some(pinned(&node));
                    node.is_expanded = Some(!group.collapsed);
                    node.children = Some(build(children, layout, configs, pinned));
                    nodes.push(node);
                }
            }
        }
        nodes
    }
    build(&layout.order, layout, configs, pinned)
}

fn order_pinned_recursive(nodes: Vec<TreeNode>) -> Vec<TreeNode> {
    let nodes = nodes
        .into_iter()
        .map(|mut node| {
            if node.node_type == NodeType::ConnectionGroup {
                node.children = node.children.take().map(order_pinned_recursive);
            }
            node
        })
        .collect();
    order_pinned(nodes, &[])
}

/// `buildTreeNodesFromLayout(layout, connections, pinnedIds)` (sidebarLayout.ts:248-276), exactly:
/// a row is pinned when its id is in `pinned_ids`, and pinned rows float first in layout order.
pub fn build_tree_nodes_from_layout(
    layout: &SidebarLayout,
    configs: &[ConnectionConfig],
    pinned_ids: &HashSet<String>,
) -> Vec<TreeNode> {
    order_pinned_recursive(layout_nodes(layout, configs, &|node| pinned_ids.contains(&node.id)))
}

/// The root rows as the store shows them: `rebuildTreeNodes` (connectionStore.ts:8406-8446) on the
/// reconciled layout, then `sortConnectionListForDisplay` (ConnectionTree.vue:654).
///
/// `pinned` is the persisted pinned list (`pinnedTreeNodeOrder`). Legacy bare ids are migrated to
/// v2 keys first; a row is pinned when its key or id is listed, and pinned rows come first among
/// their siblings in list order. The connections' `Queries` child is added by the children loader.
pub fn build_root_nodes(
    configs: &[ConnectionConfig],
    layout: &SidebarLayout,
    pinned: &[String],
    sort: ConnectionSortMode,
) -> Vec<TreeNode> {
    let ids: Vec<String> = configs.iter().map(|config| config.id.clone()).collect();
    let layout = layout.clone().reconcile(&ids);
    let nodes = layout_nodes(&layout, configs, &|_| false);
    let pinned = migrate_legacy_pinned(&nodes, pinned);
    sort_connection_list(apply_pins(nodes, &pinned, &|_| false), sort)
}

/// `sortConnectionListForDisplay` (lib/sidebar/connectionListSort.ts): in name modes, the
/// connection rows of each sibling list are sorted by name (ties keep their order) into the
/// connection slots; groups keep their positions and are sorted inside the same way.
pub fn sort_connection_list(nodes: Vec<TreeNode>, mode: ConnectionSortMode) -> Vec<TreeNode> {
    if mode == ConnectionSortMode::Manual {
        return nodes;
    }
    let mut connections: Vec<TreeNode> =
        nodes.iter().filter(|node| node.node_type == NodeType::Connection).cloned().collect();
    connections.sort_by(|left, right| {
        let compared = sidebar_collator_cmp(&left.label, &right.label);
        if mode == ConnectionSortMode::NameAsc {
            compared
        } else {
            compared.reverse()
        }
    });
    let mut connections = connections.into_iter();
    nodes
        .into_iter()
        .map(|mut node| match node.node_type {
            NodeType::Connection => connections.next().expect("one sorted row per connection slot"),
            NodeType::ConnectionGroup => {
                node.children = node.children.take().map(|children| sort_connection_list(children, mode));
                node
            }
            _ => node,
        })
        .collect()
}

/// P2.2's JSON entry point for `appendConnectionToLayout`: a non-object layout is returned as is.
pub fn append_connection_to_layout(layout: Value, connection_id: &str, group_id: Option<&str>) -> Value {
    if !layout.is_object() {
        return layout;
    }
    let mut typed = SidebarLayout::from_value(Some(&layout));
    typed.append_connection(connection_id, group_id);
    typed.to_value()
}

/// The connection dialog's Group select (`ConnectionDialog.vue:274`): `(id, path joined by " / ")`
/// for each `connectionGroupDestinationRows` row.
pub fn group_options(layout: Option<&Value>) -> Vec<(String, String)> {
    SidebarLayout::from_value(layout)
        .group_destination_rows()
        .into_iter()
        .map(|row| (row.id, row.path.join(" / ")))
        .collect()
}

/// Connection ids in sidebar order: `reconcileLayout(connectionIds, layout)` flattened depth first.
pub fn sidebar_connection_order(connection_ids: &[String], layout: Option<&Value>) -> Vec<String> {
    SidebarLayout::from_value(layout).reconcile(connection_ids).connection_ids()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn config(id: &str, name: &str) -> ConnectionConfig {
        serde_json::from_value(json!({
            "id": id, "name": name, "db_type": "mysql", "host": "h", "port": 3306, "username": "u", "password": "",
        }))
        .expect("config deserializes")
    }

    fn labels(nodes: &[TreeNode]) -> Vec<String> {
        nodes.iter().map(|node| node.id.clone()).collect()
    }

    #[test]
    fn reconcile_keeps_every_saved_connection() {
        let layout = SidebarLayout::from_value(Some(&json!({
            "groups": [{ "id": "g1", "name": "G", "collapsed": false }],
            "order": [
                { "type": "group", "id": "g1", "children": [{ "type": "connection", "id": "c2" }] },
                { "type": "connection", "id": "deleted" },
                { "type": "group", "id": "gMissing", "children": [{ "type": "connection", "id": "c3" }] },
            ],
        })));
        let reconciled = layout.reconcile(&ids(&["c1", "c2", "c3", "c4"]));
        assert_eq!(
            reconciled.to_value(),
            json!({
                "groups": [{ "id": "g1", "name": "G", "collapsed": false }],
                "order": [
                    { "type": "group", "id": "g1", "children": [{ "type": "connection", "id": "c2" }] },
                    { "type": "connection", "id": "c1" },
                    { "type": "connection", "id": "c3" },
                    { "type": "connection", "id": "c4" },
                ],
            })
        );
        // The missing group's subtree is dropped; its connection comes back unplaced, in saved order.
        assert_eq!(reconciled.connection_ids(), ["c2", "c1", "c3", "c4"]);
    }

    #[test]
    fn layout_round_trip_keeps_unknown_fields() {
        let input = json!({
            "groups": [{ "id": "g1", "name": "G", "collapsed": true, "color": "red" }],
            "order": [
                { "type": "group", "id": "g1", "children": [{ "type": "connection", "id": "c1" }] },
                { "type": "connection", "id": "c2" },
            ],
            "x": 1,
        });
        assert_eq!(SidebarLayout::from_value(Some(&input)).to_value(), input);
    }

    #[test]
    fn legacy_connection_ids_read_as_children() {
        let layout = SidebarLayout::from_value(Some(&json!({
            "groups": [{ "id": "g1", "name": "G", "collapsed": false }],
            "order": [{ "type": "group", "id": "g1", "connectionIds": ["a", "b"] }],
        })));
        assert_eq!(layout.connection_ids(), ["a", "b"]);
    }

    #[test]
    fn pinned_connection_floats_first_within_its_siblings() {
        let configs = vec![config("a", "A"), config("b", "B"), config("c", "C"), config("d", "D")];
        let layout = SidebarLayout::from_value(Some(&json!({
            "groups": [{ "id": "g1", "name": "G", "collapsed": false }],
            "order": [
                { "type": "connection", "id": "a" },
                { "type": "group", "id": "g1", "children": [{ "type": "connection", "id": "b" }, { "type": "connection", "id": "c" }] },
                { "type": "connection", "id": "d" },
            ],
        })));
        // Legacy bare ids: `c` floats first inside g1, `d` first at the top level.
        let roots = build_root_nodes(&configs, &layout, &ids(&["c", "d"]), ConnectionSortMode::Manual);
        assert_eq!(labels(&roots), ["d", "a", "g1"]);
        assert_eq!(labels(roots[2].children.as_deref().unwrap()), ["c", "b"]);
        assert_eq!(roots[0].pinned, Some(true));
        assert_eq!(roots[1].pinned, Some(false));

        // The pinned list order decides between pinned siblings.
        let key = |id: &str| {
            let config = configs.iter().find(|config| config.id == id).unwrap();
            crate::sidebar::pins::pin_key(&connection_node(config, false))
        };
        let roots = build_root_nodes(&configs, &layout, &[key("d"), "g1".into(), key("a")], ConnectionSortMode::Manual);
        assert_eq!(labels(&roots), ["d", "g1", "a"]);
    }

    #[test]
    fn sort_modes() {
        let configs = vec![
            config("c3", "zeta"),
            config("c4", "b10"),
            config("c5", "b2"),
            config("c1", "Alpha"),
            config("c2", "alpha"),
        ];
        let layout = SidebarLayout::from_value(Some(&json!({
            "groups": [{ "id": "g1", "name": "Group", "collapsed": false }],
            "order": [
                { "type": "connection", "id": "c3" },
                { "type": "group", "id": "g1", "children": [{ "type": "connection", "id": "c4" }, { "type": "connection", "id": "c5" }] },
                { "type": "connection", "id": "c1" },
                { "type": "connection", "id": "c2" },
            ],
        })));
        let manual = build_root_nodes(&configs, &layout, &[], ConnectionSortMode::Manual);
        assert_eq!(labels(&manual), ["c3", "g1", "c1", "c2"]);
        assert_eq!(labels(manual[1].children.as_deref().unwrap()), ["c4", "c5"]);

        let asc = build_root_nodes(&configs, &layout, &[], ConnectionSortMode::NameAsc);
        assert_eq!(labels(&asc), ["c1", "g1", "c2", "c3"]);
        assert_eq!(labels(asc[1].children.as_deref().unwrap()), ["c5", "c4"]);

        let desc = build_root_nodes(&configs, &layout, &[], ConnectionSortMode::NameDesc);
        assert_eq!(labels(&desc), ["c3", "g1", "c1", "c2"]);
        assert_eq!(labels(desc[1].children.as_deref().unwrap()), ["c4", "c5"]);

        assert_eq!(ConnectionSortMode::from_setting("asc"), ConnectionSortMode::NameAsc);
        assert_eq!(ConnectionSortMode::from_setting("desc"), ConnectionSortMode::NameDesc);
        assert_eq!(ConnectionSortMode::from_setting("invalid"), ConnectionSortMode::Manual);
    }

    #[test]
    fn delete_groups_lifts_children_or_returns_connections() {
        let value = json!({
            "groups": [{ "id": "g1", "name": "G", "collapsed": false }, { "id": "g2", "name": "H", "collapsed": false }],
            "order": [
                { "type": "group", "id": "g1", "children": [
                    { "type": "connection", "id": "a" },
                    { "type": "group", "id": "g2", "children": [{ "type": "connection", "id": "b" }] },
                ] },
                { "type": "connection", "id": "c" },
            ],
        });
        let mut kept = SidebarLayout::from_value(Some(&value));
        assert!(kept.delete_groups(&ids(&["g1"]), false).is_empty());
        assert_eq!(kept.connection_ids(), ["a", "b", "c"]);
        assert!(kept.groups.is_empty());

        let mut deleted = SidebarLayout::from_value(Some(&value));
        assert_eq!(deleted.delete_groups(&ids(&["g1"]), true), ["a", "b"]);
        assert_eq!(deleted.connection_ids(), ["c"]);
    }
}
