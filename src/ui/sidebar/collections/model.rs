//! The collections tree flattened into the rows on screen, and a cheap
//! fingerprint of everything those rows are built from.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use crate::app::AppState;
use crate::app::tree::NodeKind;
use crate::domain::collection::SavedRequest;
use crate::domain::group::Group;
use crate::domain::request::HttpMethod;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    /// `refreshable` when it was imported from a URL.
    Collection {
        expanded: bool,
        refreshable: bool,
    },
    Folder {
        expanded: bool,
    },
    Request {
        collection_id: String,
        method: HttpMethod,
    },
    /// Stands in for the children of an open collection or folder that has none.
    Empty {
        parent_is_collection: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// The node's id; for [`RowKind::Empty`], the open parent's.
    pub id: String,
    pub name: String,
    pub depth: usize,
    pub kind: RowKind,
}

impl Row {
    pub fn node_kind(&self) -> Option<NodeKind> {
        match self.kind {
            RowKind::Collection { .. } => Some(NodeKind::Collection),
            RowKind::Folder { .. } => Some(NodeKind::Group),
            RowKind::Request { .. } => Some(NodeKind::Request),
            RowKind::Empty { .. } => None,
        }
    }

    pub fn is_open(&self) -> bool {
        matches!(
            self.kind,
            RowKind::Collection { expanded: true, .. } | RowKind::Folder { expanded: true }
        )
    }
}

/// Every visible row, top to bottom: each collection, then (when open) its
/// folders and requests in their saved order, folders first.
pub fn rows(state: &AppState) -> Vec<Row> {
    let index = Index::new(state);
    let mut out = Vec::new();
    for collection in &state.collections {
        if !index.visible(&collection.id) {
            continue;
        }
        let expanded = index.expanded(state, &collection.id);
        out.push(Row {
            id: collection.id.clone(),
            name: collection.name.clone(),
            depth: 0,
            kind: RowKind::Collection {
                expanded,
                refreshable: collection.source.is_some(),
            },
        });
        if expanded {
            index.push_children(state, &mut out, &collection.id, true, 1, false);
        }
    }
    out
}

struct Matches<'a> {
    visible: HashSet<&'a str>,
    subtrees: HashSet<&'a str>,
}

/// Walk up only until we hit a previously matched path. Even a malformed
/// parent cycle cannot make this walk unbounded.
fn search_matches<'a>(state: &'a AppState) -> Option<Matches<'a>> {
    let query = state.sidebar.tree_search.trim().to_lowercase();
    if query.is_empty() {
        return None;
    }
    let matches = |text: &str| text.to_lowercase().contains(&query);
    let parents: HashMap<_, _> = state
        .groups
        .iter()
        .map(|g| (g.id.as_str(), g.parent_id.as_str()))
        .collect();
    let mut subtrees = HashSet::new();
    let mut visible = HashSet::new();
    let mut include = |mut id: &'a str| {
        while visible.insert(id) {
            let Some(parent) = parents.get(id) else { break };
            id = parent;
        }
    };
    for collection in &state.collections {
        if matches(&collection.name) {
            subtrees.insert(collection.id.as_str());
            include(&collection.id);
        }
    }
    for group in &state.groups {
        if matches(&group.name) {
            subtrees.insert(group.id.as_str());
            include(&group.id);
        }
    }
    for request in state.requests.values().flatten() {
        if matches(&request.name) || matches(request.method.as_str()) || matches(&request.url) {
            include(&request.id);
            include(
                request
                    .group_id
                    .as_deref()
                    .unwrap_or(&request.collection_id),
            );
        }
    }
    Some(Matches { visible, subtrees })
}

struct Index<'a> {
    matches: Option<Matches<'a>>,
    folders: HashMap<(&'a str, bool), Vec<&'a Group>>,
    grouped: HashMap<&'a str, Vec<&'a SavedRequest>>,
}

impl<'a> Index<'a> {
    fn new(state: &'a AppState) -> Self {
        let mut folders: HashMap<(&str, bool), Vec<&Group>> = HashMap::new();
        for group in &state.groups {
            folders
                .entry((group.parent_id.as_str(), group.parent_is_collection))
                .or_default()
                .push(group);
        }
        for siblings in folders.values_mut() {
            siblings.sort_by_key(|g| g.sort_order);
        }
        let mut grouped: HashMap<&str, Vec<&SavedRequest>> = HashMap::new();
        for request in state.requests.values().flatten() {
            if let Some(group_id) = request.group_id.as_deref() {
                grouped.entry(group_id).or_default().push(request);
            }
        }
        for siblings in grouped.values_mut() {
            siblings.sort_by_key(|r| r.sort_order);
        }
        Index {
            folders,
            grouped,
            matches: search_matches(state),
        }
    }

    fn visible(&self, id: &str) -> bool {
        self.matches
            .as_ref()
            .is_none_or(|set| set.visible.contains(id))
    }

    fn expanded(&self, state: &AppState, id: &str) -> bool {
        if self.matches.is_some() {
            !state.sidebar.search_collapsed.contains(id)
        } else {
            state.sidebar.expanded.contains(id)
        }
    }

    fn push_children(
        &self,
        state: &AppState,
        out: &mut Vec<Row>,
        parent: &str,
        parent_is_collection: bool,
        depth: usize,
        in_match: bool,
    ) {
        let in_match = in_match
            || self
                .matches
                .as_ref()
                .is_some_and(|m| m.subtrees.contains(parent));
        let folders = self
            .folders
            .get(&(parent, parent_is_collection))
            .map_or(&[][..], Vec::as_slice);
        let requests: Vec<&SavedRequest> = if parent_is_collection {
            let mut root: Vec<&SavedRequest> = state
                .requests
                .get(parent)
                .into_iter()
                .flatten()
                .filter(|r| r.group_id.is_none())
                .collect();
            root.sort_by_key(|r| r.sort_order);
            root
        } else {
            self.grouped.get(parent).cloned().unwrap_or_default()
        };
        if folders.is_empty() && requests.is_empty() {
            out.push(Row {
                id: parent.to_owned(),
                name: String::new(),
                depth,
                kind: RowKind::Empty {
                    parent_is_collection,
                },
            });
            return;
        }
        for folder in folders {
            if !in_match && !self.visible(&folder.id) {
                continue;
            }
            let expanded = self.expanded(state, &folder.id);
            out.push(Row {
                id: folder.id.clone(),
                name: folder.name.clone(),
                depth,
                kind: RowKind::Folder { expanded },
            });
            if expanded {
                self.push_children(state, out, &folder.id, false, depth + 1, in_match);
            }
        }
        out.extend(
            requests
                .into_iter()
                .filter(|r| in_match || self.visible(&r.id))
                .map(|request| Row {
                    id: request.id.clone(),
                    name: request.name.clone(),
                    depth,
                    kind: RowKind::Request {
                        collection_id: request.collection_id.clone(),
                        method: request.method.clone(),
                    },
                }),
        );
    }
}

/// A hash of every input to [`rows`]. Comparing it is how the view knows
/// the tree is unchanged, whichever code path mutated the workspace.
pub fn fingerprint(state: &AppState) -> u64 {
    let mut h = FxHasher::default();
    let query = state.sidebar.tree_search.trim();
    query.hash(&mut h);
    for c in &state.collections {
        (&c.id, &c.name, c.source.is_some()).hash(&mut h);
    }
    for g in &state.groups {
        (
            &g.id,
            &g.parent_id,
            g.parent_is_collection,
            g.sort_order,
            &g.name,
        )
            .hash(&mut h);
    }
    for (collection_id, requests) in &state.requests {
        collection_id.hash(&mut h);
        for r in requests {
            if !query.is_empty() {
                r.url.hash(&mut h);
            }
            (&r.id, &r.group_id, r.sort_order, &r.name, r.method.as_str()).hash(&mut h);
        }
    }
    let toggled = if query.is_empty() {
        &state.sidebar.expanded
    } else {
        &state.sidebar.search_collapsed
    };
    let expanded = toggled
        .iter()
        .map(|id| {
            let mut one = FxHasher::default();
            id.hash(&mut one);
            one.finish()
        })
        .fold(0, u64::wrapping_add);
    expanded.hash(&mut h);
    h.finish()
}

/// The multiply-rotate hash rustc uses internally: much faster than SipHash
/// on the short strings hashed here, and collision resistance against
/// adversarial input is irrelevant for a cache key.
#[derive(Default)]
struct FxHasher(u64);

impl FxHasher {
    const SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(Self::SEED);
    }
}

impl Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rest) = bytes.as_chunks::<8>();
        for chunk in chunks {
            self.add(u64::from_le_bytes(*chunk));
        }
        if !rest.is_empty() {
            let mut word = [0; 8];
            word[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, n: u8) {
        self.add(u64::from(n));
    }

    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }

    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }

    fn finish(&self) -> u64 {
        self.0
    }
}
