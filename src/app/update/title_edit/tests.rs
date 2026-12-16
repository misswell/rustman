use std::sync::Arc;

use iced::widget::text_editor::{Action, Content, Edit};

use super::*;
use crate::domain::collection::Collection;
use crate::domain::collection::SavedRequest;
use crate::services::storage;
use crate::test_support::TempDir;

const COLLECTION: &str = "api";

fn app() -> (AppState, TempDir, SavedRequest) {
    let dir = TempDir::new("title-edit");
    let mut state = crate::app::scratch_state(dir.path().to_path_buf());
    let collection = Collection {
        id: COLLECTION.into(),
        name: "API".into(),
        created_at: 0,
        source: None,
        postman: None,
    };
    storage::create_collection(&state.db(), &collection).unwrap();
    state.collections.push(collection);
    let request = SavedRequest::new_in_group(COLLECTION.to_owned(), None, "Old name".to_owned(), 0);
    storage::create_request(&state.db(), &request).unwrap();
    state
        .requests
        .entry(COLLECTION.to_owned())
        .or_default()
        .push(request.clone());
    state.tabs.open_request(&request);
    (state, dir, request)
}

fn send(state: &mut AppState, msg: RequestMsg) {
    let _ = crate::app::update::update(state, Message::Request(msg));
}

fn action(state: &mut AppState, action: Action) {
    send(state, RequestMsg::TitleEdited(action));
}

fn text(state: &AppState) -> String {
    state
        .chrome
        .title_edit
        .as_ref()
        .and_then(|edit| edit.editor.as_ref())
        .map(Content::text)
        .unwrap_or_default()
}

#[test]
fn typing_retitles_the_tab_and_the_saved_row_live() {
    let (mut state, _dir, request) = app();
    send(&mut state, RequestMsg::TitleEditStarted);
    assert_eq!(text(&state), "Old name");
    action(&mut state, Action::SelectAll);
    action(&mut state, Action::Edit(Edit::Insert('N')));

    assert_eq!(text(&state), "N");
    assert_eq!(state.tabs.active_tab().title, "N");
    assert!(
        state
            .requests
            .get(COLLECTION)
            .and_then(|rs| rs.iter().find(|r| r.id == request.id))
            .is_some_and(|r| r.name == "N")
    );
}

#[test]
fn a_pasted_title_stays_on_one_line() {
    let (mut state, _dir, _) = app();
    send(&mut state, RequestMsg::TitleEditStarted);
    action(&mut state, Action::SelectAll);
    action(
        &mut state,
        Action::Edit(Edit::Paste(Arc::new("first\r\nsecond\nthird".to_owned()))),
    );
    assert_eq!(text(&state), "first second third");
    assert!(!text(&state).contains('\n'));
}

#[test]
fn undo_and_redo_step_through_typed_titles() {
    let (mut state, _dir, _) = app();
    send(&mut state, RequestMsg::TitleEditStarted);
    action(&mut state, Action::SelectAll);
    action(&mut state, Action::Edit(Edit::Insert('N')));

    send(&mut state, RequestMsg::TitleUndo);
    assert_eq!(text(&state), "Old name");
    assert_eq!(state.tabs.active_tab().title, "Old name");

    send(&mut state, RequestMsg::TitleRedo);
    assert_eq!(text(&state), "N");
    assert_eq!(state.tabs.active_tab().title, "N");
}

#[test]
fn finishing_keeps_the_title_and_cancelling_restores_it() {
    let (mut state, _dir, _) = app();
    send(&mut state, RequestMsg::TitleEditStarted);
    action(&mut state, Action::SelectAll);
    action(&mut state, Action::Edit(Edit::Insert('N')));
    send(&mut state, RequestMsg::TitleEditFinished);
    assert!(state.chrome.title_edit.is_none());
    assert_eq!(state.tabs.active_tab().title, "N");

    send(&mut state, RequestMsg::TitleEditStarted);
    action(&mut state, Action::SelectAll);
    action(&mut state, Action::Edit(Edit::Insert('X')));
    send(&mut state, RequestMsg::TitleEditCancelled);
    assert!(state.chrome.title_edit.is_none());
    assert_eq!(state.tabs.active_tab().title, "N");
}

#[test]
fn an_empty_title_falls_back_to_the_original() {
    let (mut state, _dir, _) = app();
    send(&mut state, RequestMsg::TitleEditStarted);
    action(&mut state, Action::SelectAll);
    action(&mut state, Action::Edit(Edit::Backspace));
    send(&mut state, RequestMsg::TitleEditFinished);
    assert_eq!(state.tabs.active_tab().title, "Old name");
}

#[test]
fn every_tab_open_on_the_request_is_retitled() {
    let (mut state, _dir, request) = app();
    let mut second = crate::state::tabs::RequestTabState::from_saved(&request);
    second.title = "Other tab".to_owned();
    state.tabs.tabs.push(second);
    state.tabs.active = state.tabs.tabs.len() - 1;

    send(&mut state, RequestMsg::TitleEditStarted);
    action(&mut state, Action::SelectAll);
    action(&mut state, Action::Edit(Edit::Insert('N')));
    assert!(
        state
            .tabs
            .tabs
            .iter()
            .filter(|tab| tab
                .saved_as
                .as_ref()
                .is_some_and(|(_, id)| id == &request.id))
            .all(|tab| tab.title == "N")
    );
}

#[test]
fn opening_or_adding_a_tab_commits_the_title_first() {
    let (mut state, _dir, _) = app();
    send(&mut state, RequestMsg::TitleEditStarted);
    action(&mut state, Action::SelectAll);
    action(&mut state, Action::Edit(Edit::Insert('N')));
    send(&mut state, RequestMsg::NewTab);

    assert!(
        state.chrome.title_edit.is_none(),
        "the edit does not follow the tab it started on"
    );
    assert_eq!(
        state
            .tabs
            .tabs
            .iter()
            .find(|tab| tab.saved_as.is_some())
            .expect("the renamed tab")
            .title,
        "N"
    );
}

#[test]
fn title_edits_are_untracked_by_the_request_undo() {
    let (mut state, _dir, _) = app();
    send(&mut state, RequestMsg::TitleEditStarted);
    action(&mut state, Action::SelectAll);
    action(&mut state, Action::Edit(Edit::Insert('N')));

    let before = state.tabs.active_tab().url.clone();
    send(&mut state, RequestMsg::Undo);
    assert_eq!(
        state.tabs.active_tab().url,
        before,
        "Ctrl+Z belongs to the title field, not the request history"
    );
    assert_eq!(state.tabs.active_tab().title, "N");
}

#[test]
fn a_title_edit_is_not_dirty_until_characters_change() {
    let started = Message::Request(RequestMsg::TitleEditStarted);
    let finished = Message::Request(RequestMsg::TitleEditFinished);
    let cancelled = Message::Request(RequestMsg::TitleEditCancelled);
    let selected = Message::Request(RequestMsg::TitleEdited(Action::SelectAll));
    let typed = Message::Request(RequestMsg::TitleEdited(Action::Edit(Edit::Insert('x'))));
    let undone = Message::Request(RequestMsg::TitleUndo);

    for msg in [&started, &finished, &cancelled, &selected] {
        assert!(!crate::app::update::marks_session_dirty(msg));
    }
    assert!(crate::app::update::marks_session_dirty(&typed));
    assert!(crate::app::update::marks_session_dirty(&undone));
}
