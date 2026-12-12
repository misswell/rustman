//! Credentials stay in the local database: collection files in git hold
//! them blanked by [`rustman_core::secrets`], and loading a file back must
//! never let those blanks replace the values kept locally.

use std::collections::HashMap;

use rustman_core::domain::collection::{Collection, SavedRequest};
use rustman_core::domain::group::{Group, ImportedCollection, ImportedGroup};
use rustman_core::domain::request::KeyValue;
use rustman_core::secrets::{is_secret_value, strip_secrets};

fn restore_groups(groups: &mut [ImportedGroup], local: &HashMap<&str, &Group>) {
    for group in groups {
        group.postman = local.get(group.id.as_str()).and_then(|g| g.postman.clone());
        restore_groups(&mut group.groups, local);
    }
}

/// Fills the secrets an incoming (pulled, checked out or restored)
/// collection lacks from `local`, the same collection's requests as stored
/// now.
///
/// A blank incoming secret never replaces a local one. A non-blank one, from
/// a commit made before secrets were stripped, fills only a blank local
/// field; a changed `{{variable}}` reference follows git. Header and cookie rows are
/// matched by id and merged only where stripping would have blanked them,
/// so other edits to them still come from git. The local URL, password and
/// all, is kept while git holds it as stripping leaves it.
pub fn keep_local_secrets(incoming: &mut ImportedCollection, local: &[SavedRequest]) {
    let local: HashMap<&str, &SavedRequest> = local.iter().map(|r| (r.id.as_str(), r)).collect();
    for_each_request(incoming, |theirs| {
        if let Some(mine) = local.get(theirs.id.as_str()) {
            merge(theirs, mine);
        }
    });
}

/// Restores private Postman metadata by stable id when applying a Git tree.
/// Remote-only rows start without metadata, even if the Git file has some.
pub fn keep_local_postman_metadata<'a>(
    incoming: &mut ImportedCollection,
    local_collection: Option<&Collection>,
    local_groups: &[Group],
    local_requests: impl IntoIterator<Item = &'a SavedRequest>,
) {
    let groups: HashMap<&str, &Group> = local_groups.iter().map(|g| (g.id.as_str(), g)).collect();
    let requests: HashMap<&str, &SavedRequest> = local_requests
        .into_iter()
        .map(|r| (r.id.as_str(), r))
        .collect();

    incoming.collection.postman = local_collection
        .filter(|c| c.id == incoming.collection.id)
        .and_then(|c| c.postman.clone());
    restore_groups(&mut incoming.groups, &groups);
    for_each_request(incoming, |request| {
        request.postman = requests
            .get(request.id.as_str())
            .and_then(|r| r.postman.clone());
    });
}

fn merge(theirs: &mut SavedRequest, mine: &SavedRequest) {
    let mut stripped = mine.clone();
    strip_secrets(&mut stripped);
    keep(&mut theirs.bearer_token, &mine.bearer_token);
    keep(&mut theirs.basic_pass, &mine.basic_pass);
    keep(&mut theirs.digest_pass, &mine.digest_pass);
    keep(&mut theirs.ntlm_pass, &mine.ntlm_pass);
    keep(&mut theirs.aws_sigv4.access_key, &mine.aws_sigv4.access_key);
    keep(&mut theirs.aws_sigv4.secret_key, &mine.aws_sigv4.secret_key);
    keep(
        &mut theirs.aws_sigv4.session_token,
        &mine.aws_sigv4.session_token,
    );
    keep(&mut theirs.oauth1.consumer_key, &mine.oauth1.consumer_key);
    keep(
        &mut theirs.oauth1.consumer_secret,
        &mine.oauth1.consumer_secret,
    );
    keep(&mut theirs.oauth1.token, &mine.oauth1.token);
    keep(&mut theirs.oauth1.token_secret, &mine.oauth1.token_secret);
    keep(&mut theirs.api_key_value, &mine.api_key_value);
    keep(&mut theirs.jwt_secret, &mine.jwt_secret);
    keep(&mut theirs.cookie_string, &mine.cookie_string);
    keep_rows(&mut theirs.headers, &mine.headers, &stripped.headers);
    keep_rows(&mut theirs.cookies, &mine.cookies, &stripped.cookies);
    for field in &mut theirs.form_data_fields {
        if let Some((local, blanked)) = mine
            .form_data_fields
            .iter()
            .zip(&stripped.form_data_fields)
            .find(|(local, _)| {
                local.id == field.id
                    && local.key == field.key
                    && local.field_type == field.field_type
            })
            && blanked.value != local.value
        {
            keep(&mut field.value, &local.value);
        }
    }
    if theirs.url == stripped.url {
        mine.url.clone_into(&mut theirs.url);
    }
}

/// The local value wins, unless both are `{{variable}}` references: then
/// git's choice of variable does. A real local secret is never replaced.
fn keep(theirs: &mut String, mine: &str) {
    let reference_from_git =
        !theirs.trim().is_empty() && !is_secret_value(theirs) && !is_secret_value(mine);
    if !mine.is_empty() && !reference_from_git {
        mine.clone_into(theirs);
    }
}

/// [`keep`] for the rows whose local value stripping blanks.
fn keep_rows(theirs: &mut [KeyValue], mine: &[KeyValue], stripped: &[KeyValue]) {
    for row in theirs {
        let local = mine.iter().zip(stripped).find(|(m, _)| m.id == row.id);
        if let Some((mine, stripped)) = local
            && stripped.value != mine.value
        {
            keep(&mut row.value, &mine.value);
        }
    }
}

fn for_each_request(collection: &mut ImportedCollection, mut f: impl FnMut(&mut SavedRequest)) {
    fn walk(group: &mut ImportedGroup, f: &mut impl FnMut(&mut SavedRequest)) {
        group.requests.iter_mut().for_each(&mut *f);
        for child in &mut group.groups {
            walk(child, f);
        }
    }
    collection.requests.iter_mut().for_each(&mut f);
    for group in &mut collection.groups {
        walk(group, &mut f);
    }
}
