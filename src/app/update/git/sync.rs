//! Applies what git brought in (a pull, a branch switch, a restore, a newly
//! added repository) to the workspace. A collection whose file exists but
//! can't be read is kept as it is: an unreadable file is not a deletion.
//! Only the collections the job read are replaced or deleted, and none that
//! was saved or deleted since: git's result is older than those.

use std::collections::{HashMap, HashSet};

use iced::Task;
use serde::Serialize;

use super::jobs;
use crate::app::AppState;
use crate::app::tree::saved_request;
use crate::domain::group::{Group, ImportedCollection};
use crate::message::{Message, RepoAddPayload, SidebarPanel, SyncPayload};
use crate::services::repos::{self, GitRepo};
use crate::services::vcs::{self, FileProblem, UnreadableFile};
use crate::state::git::GitJob;

pub(super) fn synced(state: &mut AppState, payload: SyncPayload) -> Task<Message> {
    let SyncPayload {
        repo_id,
        base,
        loaded,
        label,
        global_script,
    } = payload;
    let unreadable: HashSet<&str> = loaded
        .unreadable
        .iter()
        .filter_map(UnreadableFile::collection_id)
        .collect();
    let changed = changed_since(state, &base);
    let (mut collections, elsewhere) = split_claimed(state, &repo_id, loaded.collections);
    collections.retain(|c| !changed.contains(&c.collection.id));
    restore_local_data(state, &mut collections);
    let incoming: HashSet<&str> = collections
        .iter()
        .map(|c| c.collection.id.as_str())
        .collect();

    let mut kept = Vec::new();
    let mut edited = Vec::new();
    for id in base.iter().map(|c| c.collection.id.as_str()) {
        if changed.contains(id) {
            if let Some(now) = state.collections.iter().find(|c| c.id == id) {
                edited.push(format!(
                    "{} changed while git ran, so it keeps your version",
                    now.name
                ));
                kept.push(now.id.clone());
            }
        } else if unreadable.contains(id) || !vcs::is_trackable(id) {
            kept.push(id.to_owned());
        } else if !incoming.contains(id) {
            super::remove_collection(state, id);
        }
    }
    let mut notes = unreadable_notes(&loaded.unreadable, &kept);
    notes.extend(edited);
    notes.extend(elsewhere);

    let mut ids: Vec<String> = incoming.iter().map(|id| (*id).to_owned()).collect();
    ids.extend(kept);
    let before = open_requests(state);
    super::apply_sync(state, collections);
    super::apply_global_script(state, global_script);
    resync_tabs(state, &before);
    if let Some(repo) = state.git_repos.iter_mut().find(|r| r.id == repo_id) {
        repo.collection_ids = ids;
    }
    notes.extend(super::save_repos(state));
    state.status_message = Some(with_notes(label, &notes));
    jobs::enqueue(state, GitJob::Refresh)
}

pub(super) fn repo_added(state: &mut AppState, payload: RepoAddPayload) -> Task<Message> {
    let RepoAddPayload {
        name,
        path,
        remote_url,
        loaded,
        global_script,
    } = payload;
    if let Some(reason) = already_added(&state.git_repos, Some(&path), remote_url.as_deref()) {
        state.status_message = Some(reason);
        return Task::none();
    }
    let id = uuid::Uuid::new_v4().to_string();
    let (mut collections, elsewhere) = split_claimed(state, &id, loaded.collections);
    let mut notes = unreadable_notes(&loaded.unreadable, &[]);
    notes.extend(elsewhere);
    let count = collections.len();
    let ids: Vec<String> = collections
        .iter()
        .map(|c| c.collection.id.clone())
        .collect();
    if state.git.local_only.iter().any(|kept| ids.contains(kept)) {
        state.git.local_only.retain(|kept| !ids.contains(kept));
        repos::save_local_only(&state.data_dir, &state.git.local_only);
    }
    restore_local_data(state, &mut collections);
    super::apply_sync(state, collections);
    super::apply_global_script(state, global_script);
    state.git_repos.push(GitRepo {
        id: id.clone(),
        name: name.clone(),
        path,
        remote_url,
        collection_ids: ids,
    });
    notes.extend(super::save_repos(state));
    let label = if count > 0 {
        state.sidebar.panel = SidebarPanel::Collections;
        format!("Imported {count} collection(s) from {name}")
    } else {
        format!("Added {name}: no Rustman collections in it")
    };
    state.status_message = Some(with_notes(label, &notes));
    super::activate_repo(state, id)
}

/// Why a repository at `path`, or cloned from `remote`, can't be added.
pub(super) fn already_added(
    repos: &[GitRepo],
    path: Option<&std::path::Path>,
    remote: Option<&str>,
) -> Option<String> {
    let same_remote = |url: &str| remote.is_some_and(|r| repos::same_remote(r, url));
    repos.iter().find_map(|r| {
        if let Some(path) = path.filter(|p| *p == r.path) {
            Some(format!("{} is already added as {}", path.display(), r.name))
        } else if r.remote_url.as_deref().is_some_and(same_remote) {
            Some(format!("{} already syncs with that remote", r.name))
        } else {
            None
        }
    })
}

/// `collections` split into those `repo` may take and notes for the ones
/// another repository already holds: a collection lives in one repository.
fn split_claimed(
    state: &AppState,
    repo: &str,
    collections: Vec<ImportedCollection>,
) -> (Vec<ImportedCollection>, Vec<String>) {
    let claimed: HashSet<&str> = state
        .git_repos
        .iter()
        .filter(|r| r.id != repo && r.id != repos::LOCAL_ID)
        .flat_map(|r| r.collection_ids.iter().map(String::as_str))
        .collect();
    let (theirs, mine): (Vec<_>, Vec<_>) = collections
        .into_iter()
        .partition(|c| claimed.contains(c.collection.id.as_str()));
    let notes = theirs
        .iter()
        .map(|c| format!("{} is already in another repository", c.collection.name))
        .collect();
    (mine, notes)
}

/// Match Postman metadata before any sync writes: a request or folder can
/// move out of a collection that the checkout removes entirely.
fn restore_local_data(state: &AppState, collections: &mut [ImportedCollection]) {
    let requests_by_id: HashMap<_, _> = state
        .requests
        .values()
        .flatten()
        .map(|request| (request.id.as_str(), request))
        .collect();
    for incoming in collections {
        let id = &incoming.collection.id;
        let collection = state.collections.iter().find(|c| &c.id == id);
        let requests = state.requests.get(id).map_or(&[][..], Vec::as_slice);
        vcs::keep_local_secrets(incoming, requests);
        let local_requests: Vec<_> = incoming
            .all_requests()
            .into_iter()
            .filter_map(|request| requests_by_id.get(request.id.as_str()).copied())
            .collect();
        vcs::keep_local_postman_metadata(incoming, collection, &state.groups, local_requests);
    }
}

/// The saved request behind each linked tab, as JSON, to tell afterwards
/// which ones git changed.
fn open_requests(state: &AppState) -> HashMap<String, String> {
    state
        .tabs
        .tabs
        .iter()
        .filter_map(|tab| {
            Some((
                tab.id.clone(),
                as_json(saved_request(&state.requests, tab.saved_as.as_ref()?)?),
            ))
        })
        .collect()
}

fn as_json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("the workspace is plain data")
}

/// The ids in `base` whose collection the workspace no longer holds as
/// `base` has it: saved or deleted since the job read them.
fn changed_since(state: &AppState, base: &[ImportedCollection]) -> HashSet<String> {
    base.iter()
        .filter(|then| {
            state
                .collections
                .iter()
                .find(|c| c.id == then.collection.id)
                .is_none_or(|now| {
                    rows(&crate::app::tree::collection_from_state(state, now)) != rows(then)
                })
        })
        .map(|then| then.collection.id.clone())
        .collect()
}

/// A collection and each of its folders and requests as JSON, sorted: the
/// same saved content compares equal whatever order its rows were read in.
fn rows(collection: &ImportedCollection) -> Vec<String> {
    let mut rows = vec![as_json(&collection.collection)];
    rows.extend(
        collection
            .all_groups()
            .into_iter()
            .map(|g| as_json(&Group::from(g))),
    );
    rows.extend(collection.all_requests().into_iter().map(as_json));
    rows.sort_unstable();
    rows
}

/// Brings tabs up to date with requests git changed. A clean tab shows the
/// new version and stays the same tab; one with unsaved edits keeps them
/// and is flagged until the user picks which version wins.
fn resync_tabs(state: &mut AppState, before: &HashMap<String, String>) {
    for tab in &mut state.tabs.tabs {
        let Some(saved) = tab
            .saved_as
            .as_ref()
            .and_then(|link| saved_request(&state.requests, link))
        else {
            continue;
        };
        if before.get(&tab.id) == Some(&as_json(saved)) {
            continue;
        }
        if !tab.modified {
            tab.reload_saved(saved);
        } else if !state.git.changed_upstream.contains(&tab.id) {
            state.git.changed_upstream.push(tab.id.clone());
        }
    }
}

/// Replaces the tab's edits with the version git brought in.
pub(super) fn reload_tab(state: &mut AppState, tab_id: &str) {
    state.git.changed_upstream.retain(|id| id != tab_id);
    let Some(tab) = state.tabs.tabs.iter_mut().find(|t| t.id == tab_id) else {
        return;
    };
    if let Some(saved) = tab
        .saved_as
        .as_ref()
        .and_then(|link| saved_request(&state.requests, link))
    {
        tab.reload_saved(saved);
    }
}

/// Keeps the tab's edits. They stay unsaved: only saving the tab, by the
/// user's hand, writes them over the version git brought in.
pub(super) fn keep_mine(state: &mut AppState, tab_id: &str) {
    state.git.changed_upstream.retain(|id| id != tab_id);
}

/// Drops flags for tabs that were closed or saved since.
pub(super) fn prune_changed_upstream(state: &mut AppState) {
    let tabs = &state.tabs.tabs;
    state
        .git
        .changed_upstream
        .retain(|id| tabs.iter().any(|t| &t.id == id && t.modified));
}

/// The unreadable files worth a word: those of collections that were kept,
/// and Rustman-shaped ones this version can't read. A `package.json` in the
/// folder is nobody's concern.
fn unreadable_notes(unreadable: &[UnreadableFile], kept: &[String]) -> Vec<String> {
    unreadable
        .iter()
        .filter(|u| {
            matches!(u.problem, FileProblem::Unsupported(_))
                || u.collection_id()
                    .is_some_and(|id| kept.iter().any(|k| k == id))
        })
        .map(|u| format!("{u}; left as it was"))
        .collect()
}

pub(super) fn with_notes(label: String, notes: &[String]) -> String {
    if notes.is_empty() {
        label
    } else {
        format!("{label}. {}", notes.join(". "))
    }
}

#[cfg(test)]
mod tests {
    use rustman_core::secrets::strip_postman_metadata;
    use rustman_testkit::{sample_collection, second_collection};

    use super::*;
    use crate::app::tree::{collection_from_state, insert_collection};
    use crate::domain::collection::PostmanRequestMetadata;
    use crate::test_support::TempDir;

    #[test]
    fn checkout_preserves_metadata_on_moves_from_a_deleted_collection() {
        let dir = TempDir::new("git-moved-postman-metadata");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let mut source = sample_collection();
        let mut destination = second_collection();
        let source_id = source.collection.id.clone();
        let destination_id = destination.collection.id.clone();

        let metadata = serde_json::Map::from_iter([(
            "description".to_owned(),
            serde_json::json!("Local Postman description"),
        )]);
        let request_metadata = Box::new(PostmanRequestMetadata {
            item: metadata.clone(),
            ..PostmanRequestMetadata::default()
        });
        source.requests[0].postman = Some(request_metadata.clone());
        source.groups[0].postman = Some(Box::new(metadata.clone()));
        source.groups[0].requests[0].postman = Some(request_metadata.clone());
        insert_collection(&mut state, source.clone());
        insert_collection(&mut state, destination.clone());
        let base = state
            .collections
            .iter()
            .map(|collection| collection_from_state(&state, collection))
            .collect();

        let mut root = source.requests.remove(0);
        root.collection_id.clone_from(&destination_id);
        let mut folder = source.groups.remove(0);
        folder.parent_id.clone_from(&destination_id);
        folder.groups.clear();
        folder.requests[0].collection_id.clone_from(&destination_id);
        let folder_id = folder.id.clone();
        let request_ids = [root.id.clone(), folder.requests[0].id.clone()];
        destination.requests.push(root);
        destination.groups.push(folder);
        strip_postman_metadata(&mut destination);

        let _ = synced(
            &mut state,
            SyncPayload {
                repo_id: repos::LOCAL_ID.to_owned(),
                base,
                loaded: vcs::LoadedCollections {
                    collections: vec![destination],
                    ..vcs::LoadedCollections::default()
                },
                label: "Checkout: done".to_owned(),
                global_script: None,
            },
        );
        assert!(state.store.as_ref().unwrap().failed_so_far().is_empty());
        drop(state);

        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert!(reloaded.collections.iter().all(|c| c.id != source_id));
        let folder = reloaded.groups.iter().find(|g| g.id == folder_id).unwrap();
        assert_eq!(folder.parent_id, destination_id);
        assert_eq!(folder.postman.as_deref(), Some(&metadata));
        for id in request_ids {
            let request = reloaded.requests[&destination_id]
                .iter()
                .find(|request| request.id == id)
                .unwrap();
            assert_eq!(request.postman.as_deref(), Some(request_metadata.as_ref()));
        }
    }
}
