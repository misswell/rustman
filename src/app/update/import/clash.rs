//! Imported collections whose ids are already taken. A re-import of a
//! collection that is here may replace it; ids that belong to other
//! collections only ever come in as a copy, so nothing here is overwritten
//! unasked.

use rustman_core::store::Change;

use crate::app::AppState;
use crate::app::tree::{insert_collection_with_environments, root_collection_of};
use crate::domain::environment::AppEnvironment;
use crate::domain::group::{ImportedCollection, ImportedGroup};
use crate::message::ClashChoice;
use crate::services::import::{ImportOutcome, PostmanCompatibility};
use crate::state::sidebar::{Clash, ImportClash};

pub(super) fn add(state: &mut AppState, mut outcome: ImportOutcome) {
    if outcome.collections.is_empty() {
        let environments = take_environments(state, &mut outcome);
        let added = environments.len();
        if added != 0 {
            state.write(
                environments
                    .iter()
                    .cloned()
                    .map(Change::PutEnvironment)
                    .collect(),
            );
            state.environments.extend(environments);
        }
        super::report_import(state, outcome, 0, added);
    } else {
        add_collections(state, outcome, 0, 0);
    }
}

/// Adds collections in order until one clashes; that one waits for an
/// answer with the rest queued behind it. Once all are in, the status line
/// sums up the batch.
fn add_collections(
    state: &mut AppState,
    mut outcome: ImportOutcome,
    mut imported: usize,
    mut environments_added: usize,
) {
    let mut rest = std::mem::take(&mut outcome.collections).into_iter();
    while let Some(collection) = rest.next() {
        match clash(state, &collection) {
            None => {
                imported += collection.all_requests().len();
                environments_added += insert(state, collection, &mut outcome);
            }
            Some(clash) => {
                outcome.collections = rest.collect();
                state.sidebar.import_clash = Some(ImportClash {
                    collection,
                    clash,
                    remaining: outcome,
                    imported,
                    environments_added,
                });
                return;
            }
        }
    }
    super::report_import(state, outcome, imported, environments_added);
}

pub(super) fn resolve(state: &mut AppState, choice: ClashChoice) {
    let Some(mut pending) = state.sidebar.import_clash.take() else {
        return;
    };
    let accepted = match (choice, &pending.clash) {
        (ClashChoice::Replace, Clash::Replaces { .. }) => Some(pending.collection),
        (ClashChoice::Copy, _) => Some(as_copy(state, pending.collection)),
        _ => None,
    };
    if let Some(collection) = accepted {
        pending.imported += collection.all_requests().len();
        pending.environments_added += insert(state, collection, &mut pending.remaining);
    }
    add_collections(
        state,
        pending.remaining,
        pending.imported,
        pending.environments_added,
    );
}

fn insert(
    state: &mut AppState,
    collection: ImportedCollection,
    outcome: &mut ImportOutcome,
) -> usize {
    let environments = take_environments(state, outcome);
    let added = environments.len();
    insert_collection_with_environments(state, collection, environments);
    added
}

pub(super) fn take_environments(
    state: &AppState,
    outcome: &mut ImportOutcome,
) -> Vec<AppEnvironment> {
    let mut added = Vec::new();
    for mut environment in std::mem::take(&mut outcome.environments) {
        let existing = || state.environments.iter().chain(&added);
        if existing().any(|e| e.name == environment.name) {
            if let Some(report) = &mut outcome.postman_report {
                if report.compatibility == PostmanCompatibility::Complete {
                    report.compatibility = PostmanCompatibility::Partial;
                }
                outcome.warnings.push(format!(
                    "An environment named {:?} already exists. The existing environment was kept",
                    environment.name,
                ));
            }
            continue;
        }
        while existing().any(|e| e.id == environment.id) {
            environment.id = fresh();
        }
        environment.is_active = state.environments.is_empty() && added.is_empty();
        added.push(environment);
    }
    added
}

pub(super) fn clash(state: &AppState, imported: &ImportedCollection) -> Option<Clash> {
    let own = imported.collection.id.as_str();
    let foreign_request = imported.all_requests().iter().any(|r| {
        state
            .requests
            .iter()
            .any(|(collection, reqs)| collection != own && reqs.iter().any(|x| x.id == r.id))
    });
    let foreign_group = imported.all_groups().iter().any(|g| {
        state.groups.iter().any(|x| x.id == g.id)
            && root_collection_of(&state.groups, &g.id).as_deref() != Some(own)
    });
    if foreign_request || foreign_group {
        return Some(Clash::SharesIds);
    }
    let existing = state.collections.iter().find(|c| c.id == own)?;
    Some(Clash::Replaces {
        name: existing.name.clone(),
        requests: state.requests.get(own).map_or(0, Vec::len),
    })
}

/// `imported` with fresh ids throughout, links between them kept, and
/// " copy" after its name when that name is taken.
fn as_copy(state: &AppState, mut imported: ImportedCollection) -> ImportedCollection {
    let id = fresh();
    if state
        .collections
        .iter()
        .any(|c| c.name == imported.collection.name)
    {
        imported.collection.name.push_str(" copy");
    }
    let old_ids = request_ids(&imported);
    imported.collection.id.clone_from(&id);
    for request in &mut imported.requests {
        request.id = fresh();
        request.collection_id.clone_from(&id);
        request.group_id = None;
    }
    for group in &mut imported.groups {
        remint(group, &id, true, &id);
    }
    let renamed = old_ids.into_iter().zip(request_ids(&imported)).collect();
    if let Some(source) = &mut imported.collection.source {
        source.rekey_operations(&renamed);
    }
    imported
}

fn request_ids(collection: &ImportedCollection) -> Vec<String> {
    collection
        .all_requests()
        .iter()
        .map(|r| r.id.clone())
        .collect()
}

fn remint(
    group: &mut ImportedGroup,
    parent_id: &str,
    parent_is_collection: bool,
    collection_id: &str,
) {
    group.id = fresh();
    parent_id.clone_into(&mut group.parent_id);
    group.parent_is_collection = parent_is_collection;
    for request in &mut group.requests {
        request.id = fresh();
        collection_id.clone_into(&mut request.collection_id);
        request.group_id = Some(group.id.clone());
    }
    let id = group.id.clone();
    for child in &mut group.groups {
        remint(child, &id, false, collection_id);
    }
}

fn fresh() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{ImportMsg, Message};
    use crate::test_support::TempDir;

    fn app() -> (AppState, TempDir) {
        let dir = TempDir::new("import-clash");
        (crate::app::boot::load(dir.path().to_path_buf()), dir)
    }

    fn import(state: &mut AppState, collections: Vec<ImportedCollection>) {
        let _ = crate::app::update::update(
            state,
            Message::Import(ImportMsg::CollectionsImported(collections.into())),
        );
    }

    fn answer(state: &mut AppState, choice: ClashChoice) {
        let _ =
            crate::app::update::update(state, Message::Import(ImportMsg::ClashResolved(choice)));
    }

    fn ids(state: &AppState, collection: &str) -> Vec<String> {
        let mut ids: Vec<String> = state.requests[collection]
            .iter()
            .map(|r| r.id.clone())
            .collect();
        ids.sort();
        ids
    }

    #[test]
    fn a_re_import_asks_before_replacing_the_collection_here() {
        let (mut state, _dir) = app();
        let original = rustman_testkit::sample_collection();
        let id = original.collection.id.clone();
        import(&mut state, vec![original.clone()]);
        let mut changed = original.clone();
        changed.requests.truncate(1);
        changed.groups.clear();
        import(&mut state, vec![changed]);
        let pending = state.sidebar.import_clash.as_ref().expect("asks first");
        assert_eq!(
            pending.clash,
            Clash::Replaces {
                name: "Storefront API".into(),
                requests: original.all_requests().len()
            }
        );
        assert_eq!(
            state.requests[&id].len(),
            original.all_requests().len(),
            "nothing replaced yet"
        );
        answer(&mut state, ClashChoice::Replace);
        assert_eq!(state.requests[&id].len(), 1);
        assert!(state.sidebar.import_clash.is_none());
    }

    #[test]
    fn a_copy_gets_fresh_ids_and_keeps_its_folders() {
        let (mut state, _dir) = app();
        let original = rustman_testkit::sample_collection();
        let id = original.collection.id.clone();
        import(&mut state, vec![original.clone()]);
        let before = ids(&state, &id);
        import(&mut state, vec![original.clone()]);
        answer(&mut state, ClashChoice::Copy);
        assert_eq!(ids(&state, &id), before, "the collection here is untouched");
        let copy = state
            .collections
            .iter()
            .find(|c| c.id != id)
            .expect("a second collection");
        assert_eq!(copy.name, "Storefront API copy");
        let copied = &state.requests[&copy.id];
        assert_eq!(copied.len(), before.len());
        assert!(copied.iter().all(|r| !before.contains(&r.id)));
        for request in copied {
            if let Some(group) = &request.group_id {
                assert_eq!(
                    root_collection_of(&state.groups, group).as_deref(),
                    Some(copy.id.as_str()),
                    "folder links follow the copy"
                );
            }
        }
    }

    #[test]
    fn request_ids_of_another_collection_only_come_in_as_a_copy() {
        let (mut state, _dir) = app();
        let original = rustman_testkit::sample_collection();
        let id = original.collection.id.clone();
        import(&mut state, vec![original.clone()]);
        let mut other = original.clone();
        other.collection.id = "other".into();
        other.collection.name = "Other".into();
        import(&mut state, vec![other]);
        assert_eq!(
            state.sidebar.import_clash.as_ref().unwrap().clash,
            Clash::SharesIds
        );
        answer(&mut state, ClashChoice::Replace);
        assert!(
            !state.requests.contains_key("other"),
            "replace isn't offered, so it skips"
        );
        assert_eq!(ids(&state, &id).len(), original.all_requests().len());
    }

    #[test]
    fn collections_after_a_clash_wait_for_its_answer() {
        let (mut state, _dir) = app();
        let original = rustman_testkit::sample_collection();
        import(&mut state, vec![original.clone()]);
        let mut fresh_one = as_copy(&state, original.clone());
        fresh_one.collection.name = "Fresh".into();
        let fresh_id = fresh_one.collection.id.clone();
        import(&mut state, vec![original, fresh_one]);
        assert!(!state.collections.iter().any(|c| c.id == fresh_id));
        answer(&mut state, ClashChoice::Skip);
        assert!(state.collections.iter().any(|c| c.id == fresh_id));
        let fresh_requests = state.requests[&fresh_id].len();
        assert_eq!(
            state.status_message,
            Some(format!("Imported {fresh_requests} requests")),
            "the skipped one isn't counted"
        );
    }
}
