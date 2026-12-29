//! Applying a `Change` to the in-memory snapshot.
//!
//! The SQLite store is authoritative; this mirrors its semantics so reads
//! between a queued write and its commit already see the new workspace.

use std::collections::HashSet;

use rustman_core::store::{Change, Workspace};

/// Applies `change` to `workspace`, with the same cascade rules as the store.
pub(crate) fn apply_change(workspace: &mut Workspace, change: &Change) {
    match change {
        change @ (Change::PutCollection(_)
        | Change::RenameCollection { .. }
        | Change::DeleteCollection { .. }) => apply_collection(workspace, change),
        change @ (Change::AddGroup(_)
        | Change::RenameGroup { .. }
        | Change::PlaceGroup { .. }
        | Change::DeleteGroup { .. }) => apply_group(workspace, change),
        change @ (Change::PutRequest(_)
        | Change::RenameRequest { .. }
        | Change::DeleteRequest { .. }
        | Change::DeleteRequestsIn { .. }) => apply_request(workspace, change),
        change @ (Change::PutEnvironment(_)
        | Change::ActivateEnvironment { .. }
        | Change::DeleteEnvironment { .. }) => apply_environment(workspace, change),
    }
}

fn apply_collection(workspace: &mut Workspace, change: &Change) {
    match change {
        Change::PutCollection(collection) => {
            match workspace
                .collections
                .iter_mut()
                .find(|existing| existing.id == collection.id)
            {
                Some(existing) => *existing = collection.clone(),
                None => workspace.collections.push(collection.clone()),
            }
        }
        Change::RenameCollection { id, name } => {
            if let Some(collection) = workspace
                .collections
                .iter_mut()
                .find(|collection| collection.id == *id)
            {
                collection.name.clone_from(name);
            }
        }
        Change::DeleteCollection { id } => {
            let doomed = groups_under(workspace, id);
            workspace
                .collections
                .retain(|collection| collection.id != *id);
            workspace.groups.retain(|group| !doomed.contains(&group.id));
            workspace
                .requests
                .retain(|request| request.collection_id != *id);
        }
        _ => unreachable!("only collection changes reach here"),
    }
}

fn apply_group(workspace: &mut Workspace, change: &Change) {
    match change {
        Change::AddGroup(group) => {
            workspace.groups.retain(|existing| existing.id != group.id);
            workspace.groups.push(group.clone());
        }
        Change::RenameGroup { id, name } => {
            if let Some(group) = workspace.groups.iter_mut().find(|group| group.id == *id) {
                group.name.clone_from(name);
            }
        }
        Change::PlaceGroup {
            id,
            parent_id,
            parent_is_collection,
            sort_order,
        } => {
            if let Some(group) = workspace.groups.iter_mut().find(|group| group.id == *id) {
                group.parent_id.clone_from(parent_id);
                group.parent_is_collection = *parent_is_collection;
                group.sort_order = *sort_order;
            }
        }
        Change::DeleteGroup { id } => {
            let doomed = group_subtree(workspace, id);
            workspace.groups.retain(|group| !doomed.contains(&group.id));
            workspace.requests.retain(|request| {
                request
                    .group_id
                    .as_ref()
                    .is_none_or(|group| !doomed.contains(group))
            });
        }
        _ => unreachable!("only group changes reach here"),
    }
}

fn apply_request(workspace: &mut Workspace, change: &Change) {
    match change {
        Change::PutRequest(request) => {
            workspace
                .requests
                .retain(|existing| existing.id != request.id);
            workspace.requests.push((**request).clone());
        }
        Change::RenameRequest { id, name } => {
            if let Some(request) = workspace
                .requests
                .iter_mut()
                .find(|request| request.id == *id)
            {
                request.name.clone_from(name);
            }
        }
        Change::DeleteRequest { id } => {
            workspace.requests.retain(|request| request.id != *id);
        }
        Change::DeleteRequestsIn { collection_id } => {
            workspace
                .requests
                .retain(|request| request.collection_id != *collection_id);
        }
        _ => unreachable!("only request changes reach here"),
    }
}

fn apply_environment(workspace: &mut Workspace, change: &Change) {
    match change {
        Change::PutEnvironment(environment) => {
            if environment.is_active {
                for existing in &mut workspace.environments {
                    existing.is_active = false;
                }
            }
            match workspace
                .environments
                .iter_mut()
                .find(|existing| existing.id == environment.id)
            {
                Some(existing) => *existing = environment.clone(),
                None => workspace.environments.push(environment.clone()),
            }
            workspace.environments.sort_by(|a, b| a.name.cmp(&b.name));
        }
        Change::ActivateEnvironment { id } => {
            for environment in &mut workspace.environments {
                environment.is_active = id.as_deref() == Some(environment.id.as_str());
            }
        }
        Change::DeleteEnvironment { id } => {
            workspace
                .environments
                .retain(|environment| environment.id != *id);
        }
        _ => unreachable!("only environment changes reach here"),
    }
}

/// Every group that belongs to `collection_id`, at any depth.
pub(crate) fn groups_under(workspace: &Workspace, collection_id: &str) -> HashSet<String> {
    workspace
        .groups
        .iter()
        .filter(|group| root_collection(workspace, &group.id).as_deref() == Some(collection_id))
        .map(|group| group.id.clone())
        .collect()
}

/// `group_id` and every group under it. Bounded, so a cycle a hand-edited
/// database holds can't hang the caller.
pub(crate) fn group_subtree(workspace: &Workspace, group_id: &str) -> HashSet<String> {
    let mut doomed: HashSet<String> = HashSet::new();
    let mut frontier = vec![group_id.to_owned()];
    for _ in 0..=workspace.groups.len() {
        let Some(current) = frontier.pop() else {
            break;
        };
        if !doomed.insert(current.clone()) {
            continue;
        }
        frontier.extend(
            workspace
                .groups
                .iter()
                .filter(|group| !group.parent_is_collection && group.parent_id == current)
                .map(|group| group.id.clone()),
        );
    }
    doomed
}

/// The collection a group lives in, walking parents up.
pub(crate) fn root_collection(workspace: &Workspace, group_id: &str) -> Option<String> {
    let mut current = group_id;
    for _ in 0..=workspace.groups.len() {
        let group = workspace.groups.iter().find(|group| group.id == current)?;
        if group.parent_is_collection {
            return Some(group.parent_id.clone());
        }
        let parent = workspace
            .groups
            .iter()
            .find(|candidate| candidate.id == group.parent_id)?;
        current = &parent.id;
    }
    None
}

/// The highest sort order among a parent's requests, plus one.
pub(crate) fn next_request_order(
    workspace: &Workspace,
    collection_id: &str,
    group_id: Option<&str>,
) -> i64 {
    workspace
        .requests
        .iter()
        .filter(|request| request.collection_id == collection_id)
        .filter(|request| request.group_id.as_deref() == group_id)
        .map(|request| request.sort_order)
        .max()
        .map_or(0, |order| order.saturating_add(1))
}

/// The highest sort order among a parent's groups, plus one.
pub(crate) fn next_group_order(
    workspace: &Workspace,
    parent_id: &str,
    parent_is_collection: bool,
) -> i64 {
    workspace
        .groups
        .iter()
        .filter(|group| {
            group.parent_id == parent_id && group.parent_is_collection == parent_is_collection
        })
        .map(|group| group.sort_order)
        .max()
        .map_or(0, |order| order + 1)
}

#[cfg(test)]
mod tests {
    use rustman_core::domain::collection::{Collection, SavedRequest};
    use rustman_core::domain::group::Group;

    use super::*;

    fn workspace() -> Workspace {
        let collection = Collection {
            id: "c".into(),
            name: "C".into(),
            created_at: 0,
            source: None,
            postman: None,
        };
        let parent = Group::new("c".into(), true, "parent".into(), 0);
        let child = Group::new(parent.id.clone(), false, "child".into(), 0);
        let mut request = SavedRequest::new_in("c".into(), "r".into());
        request.group_id = Some(child.id.clone());
        Workspace {
            collections: vec![collection],
            groups: vec![parent, child],
            requests: vec![request],
            environments: Vec::new(),
        }
    }

    #[test]
    fn deleting_a_group_removes_its_nested_requests() {
        let mut ws = workspace();
        let parent = ws.groups[0].id.clone();
        apply_change(&mut ws, &Change::DeleteGroup { id: parent });
        assert!(ws.groups.is_empty());
        assert!(ws.requests.is_empty());
    }

    #[test]
    fn deleting_a_collection_removes_every_group() {
        let mut ws = workspace();
        apply_change(&mut ws, &Change::DeleteCollection { id: "c".into() });
        assert!(ws.collections.is_empty());
        assert!(ws.groups.is_empty());
        assert!(ws.requests.is_empty());
    }

    #[test]
    fn a_cycle_does_not_hang_the_walk() {
        let mut ws = workspace();
        ws.groups[0].parent_is_collection = false;
        ws.groups[0].parent_id = ws.groups[1].id.clone();
        ws.groups[1].parent_is_collection = false;
        ws.groups[1].parent_id = ws.groups[0].id.clone();
        assert!(root_collection(&ws, &ws.groups[0].id).is_none());
        let _ = groups_under(&ws, "c");
        assert!(group_subtree(&ws, &ws.groups[0].id).len() == 2);
    }
}
