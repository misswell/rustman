use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::collection::{Collection, SavedRequest};

/// A folder inside a collection. Groups nest to any depth.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    /// The enclosing collection's id, or the parent group's id when nested.
    pub parent_id: String,
    /// Which kind of id `parent_id` is: both are UUIDs, so it can't be told
    /// from the id alone.
    pub parent_is_collection: bool,
    pub name: String,
    /// Manual order among siblings; lower sorts first.
    pub sort_order: i64,
    /// Opaque Postman folder fields, kept locally because they may contain secrets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postman: Option<Box<Map<String, Value>>>,
}

impl Group {
    /// Nearest folder first. Validate the *whole* path before exposing any
    /// ancestor, since a broken link must never grant another collection's auth.
    #[must_use]
    pub fn ancestors<'a>(
        groups: &'a [Self],
        group_id: Option<&str>,
        collection_id: &str,
    ) -> Option<Vec<&'a Self>> {
        let mut path = Vec::new();
        let Some(mut id) = group_id else {
            return Some(path);
        };
        let mut seen = std::collections::HashSet::new();
        loop {
            if !seen.insert(id) {
                return None;
            }
            let group = groups.iter().find(|g| g.id == id)?;
            path.push(group);
            if group.parent_is_collection {
                return (group.parent_id == collection_id).then_some(path);
            }
            id = &group.parent_id;
        }
    }

    /// A new group under `parent_id` with a fresh id.
    pub fn new(
        parent_id: String,
        parent_is_collection: bool,
        name: String,
        sort_order: i64,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            parent_id,
            parent_is_collection,
            name,
            sort_order,
            postman: None,
        }
    }
}

/// A group together with everything nested inside it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedGroup {
    pub id: String,
    pub parent_id: String,
    pub parent_is_collection: bool,
    pub name: String,
    pub sort_order: i64,
    pub requests: Vec<SavedRequest>,
    pub groups: Vec<ImportedGroup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postman: Option<Box<Map<String, Value>>>,
}

impl From<&ImportedGroup> for Group {
    /// The group alone, without its contents.
    fn from(g: &ImportedGroup) -> Self {
        Self {
            id: g.id.clone(),
            parent_id: g.parent_id.clone(),
            parent_is_collection: g.parent_is_collection,
            name: g.name.clone(),
            sort_order: g.sort_order,
            postman: g.postman.clone(),
        }
    }
}

/// A collection together with its whole tree, as imported, exported or
/// synced through git.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImportedCollection {
    pub collection: Collection,
    pub requests: Vec<SavedRequest>,
    pub groups: Vec<ImportedGroup>,
}

impl ImportedCollection {
    /// `collection` as a tree, from flat `groups` (of any collection) and the
    /// collection's own `requests`, each level in manual order.
    pub fn from_parts(collection: Collection, groups: &[Group], requests: &[SavedRequest]) -> Self {
        Self {
            requests: direct_requests(requests, &collection.id, true),
            groups: subtree(groups, requests, &collection.id, true),
            collection,
        }
    }

    /// Every group in this collection, depth-first (parents before children).
    pub fn all_groups(&self) -> Vec<&ImportedGroup> {
        fn walk<'a>(g: &'a ImportedGroup, out: &mut Vec<&'a ImportedGroup>) {
            out.push(g);
            for child in &g.groups {
                walk(child, out);
            }
        }
        let mut out = Vec::new();
        for g in &self.groups {
            walk(g, &mut out);
        }
        out
    }

    /// Every request in this collection, depth-first.
    pub fn all_requests(&self) -> Vec<&SavedRequest> {
        fn walk<'a>(g: &'a ImportedGroup, out: &mut Vec<&'a SavedRequest>) {
            out.extend(&g.requests);
            for child in &g.groups {
                walk(child, out);
            }
        }
        let mut out: Vec<&SavedRequest> = self.requests.iter().collect();
        for g in &self.groups {
            walk(g, &mut out);
        }
        out
    }

    /// Every request inside one folder, including nested folders, in the
    /// same depth-first order used by a collection run.
    pub fn requests_for_group(&self, group_id: &str) -> Option<Vec<&SavedRequest>> {
        fn find<'a>(groups: &'a [ImportedGroup], id: &str) -> Option<&'a ImportedGroup> {
            for group in groups {
                if group.id == id {
                    return Some(group);
                }
                if let Some(found) = find(&group.groups, id) {
                    return Some(found);
                }
            }
            None
        }

        fn walk<'a>(group: &'a ImportedGroup, out: &mut Vec<&'a SavedRequest>) {
            out.extend(&group.requests);
            for child in &group.groups {
                walk(child, out);
            }
        }

        find(&self.groups, group_id).map(|group| {
            let mut requests = Vec::new();
            walk(group, &mut requests);
            requests
        })
    }

    /// [`Self::all_requests`], mutably, in the same order.
    pub fn all_requests_mut(&mut self) -> Vec<&mut SavedRequest> {
        fn walk<'a>(g: &'a mut ImportedGroup, out: &mut Vec<&'a mut SavedRequest>) {
            out.extend(&mut g.requests);
            for child in &mut g.groups {
                walk(child, out);
            }
        }
        let mut out: Vec<&mut SavedRequest> = self.requests.iter_mut().collect();
        for g in &mut self.groups {
            walk(g, &mut out);
        }
        out
    }
}

/// The groups directly under a parent, each with its own subtree.
fn subtree(
    groups: &[Group],
    requests: &[SavedRequest],
    parent_id: &str,
    parent_is_collection: bool,
) -> Vec<ImportedGroup> {
    let mut children: Vec<&Group> = groups
        .iter()
        .filter(|g| g.parent_id == parent_id && g.parent_is_collection == parent_is_collection)
        .collect();
    children.sort_by_key(|g| g.sort_order);
    children
        .into_iter()
        .map(|g| ImportedGroup {
            id: g.id.clone(),
            parent_id: g.parent_id.clone(),
            parent_is_collection: g.parent_is_collection,
            name: g.name.clone(),
            sort_order: g.sort_order,
            requests: direct_requests(requests, &g.id, false),
            groups: subtree(groups, requests, &g.id, false),
            postman: g.postman.clone(),
        })
        .collect()
}

fn direct_requests(
    requests: &[SavedRequest],
    parent_id: &str,
    parent_is_collection: bool,
) -> Vec<SavedRequest> {
    let mut out: Vec<&SavedRequest> = requests
        .iter()
        .filter(|r| match &r.group_id {
            None => parent_is_collection,
            Some(group) => !parent_is_collection && group == parent_id,
        })
        .collect();
    out.sort_by_key(|r| r.sort_order);
    out.into_iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(id: &str, parent: &str, parent_is_collection: bool, order: i64) -> Group {
        Group {
            id: id.into(),
            parent_id: parent.into(),
            parent_is_collection,
            name: id.into(),
            sort_order: order,
            postman: None,
        }
    }

    fn request(id: &str, group: Option<&str>, order: i64) -> SavedRequest {
        let mut request = SavedRequest::new_in("c".into(), id.into());
        request.id = id.into();
        request.group_id = group.map(Into::into);
        request.sort_order = order;
        request
    }

    #[test]
    fn a_tree_is_built_from_flat_parts_in_manual_order() {
        let groups = [
            group("b", "c", true, 2),
            group("a", "c", true, 1),
            group("a1", "a", false, 0),
            group("elsewhere", "other", true, 0),
        ];
        let requests = [
            request("r2", None, 2),
            request("r1", None, 1),
            request("in-a1", Some("a1"), 0),
            request("in-b", Some("b"), 0),
        ];

        let collection = Collection {
            id: "c".into(),
            name: "c".into(),
            created_at: 0,
            source: None,
            postman: None,
        };
        let tree = ImportedCollection::from_parts(collection, &groups, &requests);

        let top: Vec<_> = tree.groups.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(top, ["a", "b"]);
        assert_eq!(tree.groups[0].groups[0].requests[0].id, "in-a1");
        let order: Vec<_> = tree.all_requests().iter().map(|r| r.id.as_str()).collect();
        assert_eq!(order, ["r1", "r2", "in-a1", "in-b"]);
        let folder_order: Vec<_> = tree
            .requests_for_group("a")
            .expect("folder a")
            .into_iter()
            .map(|request| request.id.as_str())
            .collect();
        assert_eq!(folder_order, ["in-a1"]);
        assert!(tree.requests_for_group("missing").is_none());
        let mut tree = tree;
        let order_mut: Vec<_> = tree
            .all_requests_mut()
            .into_iter()
            .map(|r| r.id.clone())
            .collect();
        assert_eq!(order_mut, ["r1", "r2", "in-a1", "in-b"]);
    }
}
