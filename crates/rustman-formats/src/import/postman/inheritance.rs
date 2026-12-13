//! Only an imported request (or one explicitly opted in) follows its parents.
//! Its native auth fields are a compatibility snapshot, never a second parent.

use super::{Auth, PostmanAuth, export_auth};
use rustman_core::domain::{
    collection::{Collection, PostmanRequestMetadata, SavedRequest},
    group::{Group, ImportedCollection},
    request::AuthType,
};
use serde::Deserialize;
use serde_json::Value;

fn inherits(raw: Option<&Value>) -> bool {
    raw.is_none_or(|v| v.is_null() || v.get("type").and_then(Value::as_str) == Some("inherit"))
}

/// A native request without Postman data must never acquire credentials just
/// because it was moved into an imported collection.
#[must_use]
pub fn inherits_auth(metadata: Option<&PostmanRequestMetadata>) -> bool {
    metadata.is_some_and(|m| inherits(m.request.get("auth")))
}

/// The request's own Postman block for an explicit native auth edit.
#[must_use]
pub fn auth_block(request: &SavedRequest) -> Value {
    export_auth(request)
}

/// Accept the same v2.0 maps and v2.1 lists as the importer. An unsupported
/// scheme can round-trip untouched, but the editor mustn't create one silently.
#[must_use]
pub fn valid_auth(block: &Value) -> bool {
    PostmanAuth::deserialize(block)
        .is_ok_and(|auth| auth.kind == "inherit" || Auth::from_postman(&auth).is_some())
}

/// Change a request's own block. `None` opts into inheritance. Call
/// [`apply_inherited_auth`] afterwards with the request's live placement.
/// Returns false without changing anything for an invalid block.
pub fn set_request_auth(request: &mut SavedRequest, block: Option<Value>) -> bool {
    if !inherits(block.as_ref()) {
        let Some(auth) = block
            .as_ref()
            .and_then(|v| PostmanAuth::deserialize(v).ok())
            .and_then(|a| Auth::from_postman(&a))
        else {
            return false;
        };
        replace_auth(request, auth);
    } else {
        replace_auth(request, Auth::None);
    }
    let fields = &mut request.postman.get_or_insert_with(Default::default).request;
    if let Some(block) = block {
        fields.insert("auth".to_owned(), block);
    } else {
        fields.remove("auth");
    }
    true
}

/// Apply **before** variable resolution on a disposable request. Returns true
/// for an inheriting Postman request, even if the result is no auth. Explicit
/// overrides (including noauth) and native requests are left alone. Broken
/// ancestry fails closed so a stale credential can't cross collections.
pub fn apply_inherited_auth(
    request: &mut SavedRequest,
    collection: &Collection,
    groups: &[Group],
) -> bool {
    if !inherits_auth(request.postman.as_deref()) {
        return false;
    }
    let auth = Group::ancestors(groups, request.group_id.as_deref(), &collection.id)
        .filter(|_| request.collection_id == collection.id)
        .and_then(|parents| {
            parents
                .iter()
                .find_map(|g| {
                    g.postman
                        .as_ref()?
                        .get("auth")
                        .filter(|v| !inherits(Some(v)))
                })
                .or_else(|| collection.postman.as_ref()?.document.get("auth"))
        });
    replace_auth(request, Auth::resolve(auth, &Auth::None));
    true
}

/// Refresh a file import in place before running it, without cloning bodies.
pub fn apply_tree_auth(tree: &mut ImportedCollection) {
    fn visit(group: &mut super::ImportedGroup, parent: &Auth) {
        let auth = Auth::resolve(group.postman.as_ref().and_then(|m| m.get("auth")), parent);
        refresh(&mut group.requests, &auth);
        for child in &mut group.groups {
            visit(child, &auth);
        }
    }
    fn refresh(requests: &mut [SavedRequest], parent: &Auth) {
        for request in requests {
            if inherits_auth(request.postman.as_deref()) {
                replace_auth(request, parent.clone());
            }
        }
    }
    let root = Auth::resolve(
        tree.collection
            .postman
            .as_ref()
            .and_then(|m| m.document.get("auth")),
        &Auth::None,
    );
    refresh(&mut tree.requests, &root);
    for group in &mut tree.groups {
        visit(group, &root);
    }
}

// Remove the previous inherited credential even when its scheme is no longer
// active. Switching schemes in the editor must not resurrect a parent's token.
fn replace_auth(request: &mut SavedRequest, auth: Auth) {
    match request.auth_type {
        AuthType::None => {}
        AuthType::Bearer => request.bearer_token.clear(),
        AuthType::Basic => {
            request.basic_user.clear();
            request.basic_pass.clear();
        }
        AuthType::Digest => {
            request.digest_user.clear();
            request.digest_pass.clear();
        }
        AuthType::Ntlm => {
            request.ntlm_user.clear();
            request.ntlm_pass.clear();
            request.ntlm_domain.clear();
        }
        AuthType::OAuth1 => request.oauth1 = Default::default(),
        AuthType::OAuth2 => request.oauth_profile_id.clear(),
        AuthType::AwsSigV4 => request.aws_sigv4 = Default::default(),
        AuthType::ApiKey => {
            request.api_key_name.clear();
            request.api_key_value.clear();
        }
        AuthType::Cookie => request.cookie_string.clear(),
        AuthType::JwtUser => {
            request.jwt_secret.clear();
            request.jwt_subject.clear();
        }
    }
    auth.apply_to(request);
}
