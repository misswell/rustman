use std::time::Instant;

use iced::Task;
use rustman_service::oauth::{ClientAuth, OAuthGrant};
use rustman_service::{OAuthProfile, OAuthStatus, ServiceError};

use crate::app::AppState;
use crate::jobs::JobKind;
use crate::message::{Message, SettingsMsg};
use crate::state::oauth::{Feedback, OAuthMsg, Operation, Pending};
use crate::ui::settings::Page;

pub(super) fn enter(state: &mut AppState) {
    if state.oauth.draft.is_none() {
        state.oauth.show(state.oauth.profiles.first().cloned());
    }
}

pub(super) fn handle(state: &mut AppState, msg: OAuthMsg) -> Task<Message> {
    if let OAuthMsg::Finished { generation, result } = msg {
        finish(state, generation, result);
        return Task::none();
    }
    if matches!(msg, OAuthMsg::Open(_)) {
        state.settings_page = Some(Page::OAuth);
        enter(state);
    }
    if state.settings_page != Some(Page::OAuth) {
        return Task::none();
    }

    if let Some(pending) = &state.oauth.pending {
        if matches!(msg, OAuthMsg::Cancel)
            && let Some(cancel) = &pending.cancel
        {
            // Keep the editor locked until the service has finished with the
            // listener and possible vault write.
            cancel.cancel();
        }
        return Task::none();
    }

    let writable = state.oauth_profiles_writable();
    match msg {
        OAuthMsg::Open(id) | OAuthMsg::Select(id) if !state.oauth.has_edits() => {
            if let Some(profile) = state.oauth.profiles.iter().find(|profile| profile.id == id)
                && state
                    .oauth
                    .draft
                    .as_ref()
                    .is_none_or(|draft| draft.id != id)
            {
                state.oauth.show(Some(profile.clone()));
            }
        }
        OAuthMsg::Add if writable && !state.oauth.has_edits() => {
            state.oauth.show(Some(OAuthProfile::new()));
        }
        OAuthMsg::Edit(edit) if writable => {
            if let Some(draft) = &mut state.oauth.draft {
                edit.apply(draft);
            }
            state.oauth.secret = Default::default();
        }
        OAuthMsg::Save if writable => save(state),
        OAuthMsg::Discard => {
            let profile = state
                .oauth
                .saved_profile()
                .or(state.oauth.profiles.first())
                .cloned();
            state.oauth.show(profile);
        }
        OAuthMsg::SecretChanged(secret)
            if writable
                && !state.oauth.has_edits()
                && state
                    .oauth
                    .saved_profile()
                    .is_some_and(|p| p.config.client_auth != ClientAuth::None) =>
        {
            state.oauth.secret = secret;
        }
        OAuthMsg::Start(operation) => return start(state, operation),
        _ => {}
    }
    Task::none()
}

fn save(state: &mut AppState) {
    let Some(draft) = &mut state.oauth.draft else {
        return;
    };
    let name = draft.name.trim();
    if name.is_empty() {
        return;
    }
    if name != draft.name {
        draft.name = name.to_owned();
    }
    if let Some(profile) = state.oauth.profiles.iter_mut().find(|p| p.id == draft.id) {
        if profile == draft {
            return;
        }
        profile.clone_from(draft);
    } else {
        state.oauth.profiles.push(draft.clone());
    }
    state.oauth.status = None;
    state.oauth.feedback = None;
    crate::app::ipc::sync_service_settings(state);
    state.session_dirty = true;
    state.session_changed_at = Instant::now();
}

fn start(state: &mut AppState, operation: Operation) -> Task<Message> {
    let writable = state.oauth_profiles_writable();
    if state.oauth.has_edits() || (!writable && operation != Operation::CheckStatus) {
        return Task::none();
    }
    let (Some(service), Some(profile)) = (state.service.clone(), state.oauth.saved_profile())
    else {
        return Task::none();
    };
    if operation == Operation::SaveSecret
        && (profile.config.client_auth == ClientAuth::None || state.oauth.secret.0.is_empty())
    {
        return Task::none();
    }
    let id = profile.id.clone();
    let cancellable = operation == Operation::Authorize
        && matches!(profile.config.grant, OAuthGrant::AuthorizationCode { .. });
    let (generation, cancel) = state.oauth.jobs.start(JobKind::OAuth);
    state.oauth.pending = Some(Pending {
        operation,
        cancel: cancellable.then(|| cancel.clone()),
    });
    state.oauth.feedback = None;
    let secret = if matches!(operation, Operation::SaveSecret | Operation::Forget) {
        std::mem::take(&mut state.oauth.secret)
    } else {
        Default::default()
    };

    Task::perform(
        async move {
            match operation {
                Operation::Authorize => service
                    .oauth_authorize(&id, &cancel, |url| {
                        if cancel.is_cancelled() {
                            return Err(ServiceError::Cancelled);
                        }
                        // The service supplies the validated browser URL. The OS
                        // error may echo it, so use a fixed failure message.
                        open::that_detached(url).map_err(|_| {
                            ServiceError::Transport("Could not open the system browser".to_owned())
                        })
                    })
                    .await
                    .map(Some),
                Operation::Refresh => service.oauth_refresh(&id, &cancel).await.map(Some),
                Operation::Forget => service
                    .oauth_forget(&id)
                    .await
                    .map(|()| Some(OAuthStatus::default())),
                Operation::CheckStatus => service.oauth_status(&id).await.map(Some),
                Operation::SaveSecret => service
                    .oauth_set_client_secret(&id, secret.0)
                    .await
                    .map(|()| None),
            }
        },
        move |result| {
            Message::Settings(SettingsMsg::OAuth(OAuthMsg::Finished {
                generation,
                result,
            }))
        },
    )
}

fn finish(
    state: &mut AppState,
    generation: u64,
    result: Result<Option<OAuthStatus>, ServiceError>,
) {
    if !state.oauth.jobs.is_current(JobKind::OAuth, generation) {
        return;
    }
    let Some(pending) = state.oauth.pending.take() else {
        return;
    };
    state.oauth.feedback = match result {
        Ok(Some(status)) => {
            state.oauth.status = Some(status);
            (pending.operation == Operation::Forget).then_some(Feedback::Forgotten)
        }
        Ok(None) => Some(Feedback::SecretSaved),
        Err(ServiceError::Cancelled) => Some(Feedback::Cancelled),
        Err(error) => {
            state.oauth.status = None;
            Some(Feedback::Error(error))
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{scratch_state, session::session_from_state, update::update};
    use crate::domain::collection::SavedRequest;
    use crate::domain::request::AuthType;
    use crate::message::RequestMsg;
    use crate::state::oauth::{ClientSecret, ProfileEdit};
    use crate::state::tabs::{RequestTabState, TabSnapshot};
    use crate::test_support::TempDir;

    #[test]
    fn oauth_profile_metadata_persists_and_secret_input_stays_transient() {
        let dir = TempDir::new("oauth-session");
        let mut state = scratch_state(dir.path().to_path_buf());
        let empty = serde_json::to_value(session_from_state(&state)).unwrap();
        assert!(empty.get("oauth_profiles").is_none());

        let _ = update(
            &mut state,
            Message::Settings(SettingsMsg::PageSelected(Page::OAuth)),
        );
        let send = |state: &mut AppState, msg| {
            let _ = update(state, Message::Settings(SettingsMsg::OAuth(msg)));
        };
        send(&mut state, OAuthMsg::Add);
        send(
            &mut state,
            OAuthMsg::Edit(ProfileEdit::Name("Local API".into())),
        );
        send(
            &mut state,
            OAuthMsg::Edit(ProfileEdit::ClientAuth(ClientAuth::Basic)),
        );
        send(&mut state, OAuthMsg::Save);

        let secret = "redaction-test-value";
        let message = OAuthMsg::SecretChanged(ClientSecret(secret.into()));
        assert!(!format!("{message:?}").contains(secret));
        send(&mut state, message);

        let service = state.service.as_ref().unwrap();
        let session = session_from_state(&state);
        assert_eq!(session.oauth_profiles, service.settings().oauth_profiles);
        assert_eq!(session.oauth_profiles[0].name, "Local API");
        assert!(!serde_json::to_string(&session).unwrap().contains(secret));
    }

    #[test]
    fn oauth_request_profile_id_survives_undo_redo_and_snapshot_restore() {
        let dir = TempDir::new("oauth-request");
        let mut state = scratch_state(dir.path().to_path_buf());
        let send = |state: &mut AppState, msg| {
            let _ = update(state, Message::Request(msg));
        };
        send(&mut state, RequestMsg::AuthTypeChanged("oauth2".into()));
        send(
            &mut state,
            RequestMsg::OAuthProfileChanged("profile-id".into()),
        );
        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().oauth_profile_id.is_empty());
        send(&mut state, RequestMsg::Redo);

        let snap = TabSnapshot::from(state.tabs.active_tab());
        let restored = RequestTabState::from_snapshot(snap);
        let saved = SavedRequest::from(restored.to_request());
        assert_eq!(saved.auth_type, AuthType::OAuth2);
        assert_eq!(saved.oauth_profile_id, "profile-id");
    }
}
