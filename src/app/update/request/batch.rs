//! Bulk tab commands pause for the existing Save and Discard dialogs.
use super::{AppState, Message, Task, close_tab, current_placement, save_request};
use crate::message::TabCommand;

pub(super) fn start(state: &mut AppState, id: &str, command: TabCommand) -> Task<Message> {
    use TabCommand::{All, ForceAll, ForceOthers, Left, Others, Right, SaveAll};
    state.chrome.tab_menu = None;
    if state.close_confirm_tab.is_some()
        || state.save_dialog.is_some()
        || state.chrome.batch.is_some()
    {
        return Task::none();
    }
    let Some(at) = state.tabs.tabs.iter().position(|tab| tab.id == id) else {
        return Task::none();
    };
    let mut discard_count = 0;
    let force = matches!(command, ForceAll | ForceOthers);
    let remaining = state
        .tabs
        .tabs
        .iter()
        .enumerate()
        .filter(|(i, t)| match command {
            All | ForceAll => true,
            Others | ForceOthers => *i != at,
            Left => *i < at,
            Right => *i > at,
            SaveAll => t.modified,
        })
        .map(|(_, tab)| {
            if force && tab.modified {
                discard_count += 1
            }
            tab.id.clone()
        })
        .collect();
    let restore = state.tabs.active_tab().id.clone();
    state.chrome.batch = Some(crate::app::TabBatch {
        remaining,
        restore,
        command,
        discard_count,
    });
    if discard_count > 0 {
        state.close_confirm_tab = Some(id.into());
        return Task::none();
    }
    advance(state)
}

pub(super) fn forcing(state: &AppState) -> bool {
    state
        .chrome
        .batch
        .as_ref()
        .is_some_and(|b| b.discard_count > 0)
}

pub(in crate::app::update) fn stop(state: &mut AppState) {
    if let Some(b) = state.chrome.batch.take()
        && let Some(i) = state.tabs.tabs.iter().position(|t| t.id == b.restore)
    {
        state.tabs.switch_to(i)
    }
}

pub(in crate::app::update) fn advance(state: &mut AppState) -> Task<Message> {
    let Some(batch) = &state.chrome.batch else {
        return Task::none();
    };
    let command = batch.command;
    let mut tasks = Vec::new();
    while let Some(id) = state
        .chrome
        .batch
        .as_mut()
        .and_then(|b| b.remaining.pop_front())
    {
        let Some(tab) = state.tabs.get(&id) else {
            continue;
        };
        if command == TabCommand::SaveAll {
            if !tab.modified {
                continue;
            }
            if !state.store.as_ref().is_some_and(|s| s.writable()) {
                state.status_message = Some(
                    state
                        .tokens()
                        .tr(
                            "Workspace is read-only or unavailable",
                            "工作区只读或不可用，无法保存",
                        )
                        .into(),
                );
                break;
            }
            if let Some((request_id, placement)) = current_placement(state, &id) {
                tasks.push(save_request(state, &id, request_id, placement));
            } else if let Some(i) = state.tabs.tabs.iter().position(|t| t.id == id) {
                state.tabs.switch_to(i);
                tasks.push(super::super::save_dialog::save_as(state));
                return Task::batch(tasks);
            }
        } else if tab.modified && !forcing(state) {
            state.close_confirm_tab = Some(id);
            return Task::batch(tasks);
        } else {
            close_tab(state, &id);
        }
    }
    stop(state);
    Task::batch(tasks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::{RequestMsg, SaveDialogMsg};
    use crate::test_support::TempDir;
    fn setup() -> (TempDir, AppState, Vec<String>) {
        let dir = TempDir::new("batch-tabs");
        let mut state = crate::app::scratch_state(dir.path().to_owned());
        state.tabs.new_tab();
        state.tabs.new_tab();
        let ids = state.tabs.tabs.iter().map(|t| t.id.clone()).collect();
        (dir, state, ids)
    }
    #[test]
    fn closing_siblings_is_anchored_and_cancel_stops_the_queue() {
        let (_dir, mut state, ids) = setup();
        for t in &mut state.tabs.tabs {
            t.modified = true
        }
        let _ = start(&mut state, &ids[1], TabCommand::Others);
        assert_eq!(state.close_confirm_tab.as_ref(), Some(&ids[0]));
        let _ = super::super::handle(&mut state, RequestMsg::ConfirmCloseTab);
        assert_eq!(state.close_confirm_tab.as_ref(), Some(&ids[2]));
        let _ = super::super::handle(&mut state, RequestMsg::CancelCloseTab);
        assert!(state.chrome.batch.is_none());
        assert_eq!(state.tabs.tabs.len(), 2);
        let _ = start(&mut state, &ids[1], TabCommand::ForceOthers);
        assert!(forcing(&state));
        assert_eq!(state.tabs.tabs.len(), 2);
        let _ = super::super::handle(&mut state, RequestMsg::ConfirmCloseTab);
        assert_eq!(state.tabs.active_tab().id, ids[1]);
        let _ = start(&mut state, &ids[1], TabCommand::ForceAll);
        let _ = super::super::handle(&mut state, RequestMsg::ConfirmCloseTab);
        assert_eq!(state.tabs.tabs.len(), 1);
        assert!(!state.tabs.active_tab().modified);
        assert_ne!(state.tabs.active_tab().id, ids[1]);
    }
    #[test]
    fn save_all_steps_through_new_tabs_and_restores_focus() {
        let (_dir, mut state, ids) = setup();
        for t in &mut state.tabs.tabs {
            t.modified = true;
            t.set_url("https://example.test".into())
        }
        let _ = start(&mut state, &ids[1], TabCommand::SaveAll);
        let handle = super::super::super::save_dialog::handle;
        assert_eq!(state.save_dialog.as_ref().unwrap().tab_id, ids[0]);
        let _ = handle(
            &mut state,
            SaveDialogMsg::NewCollectionNameChanged("Test".into()),
        );
        let _ = handle(&mut state, SaveDialogMsg::Confirm);
        assert_eq!(state.save_dialog.as_ref().unwrap().tab_id, ids[1]);
        let _ = handle(&mut state, SaveDialogMsg::Close);
        assert_eq!(state.tabs.active_tab().id, ids[2]);
        assert!(state.chrome.batch.is_none());
        assert!(!state.tabs.tabs[0].modified);
        assert!(state.tabs.tabs[1].modified);
        let _ = start(&mut state, &ids[1], TabCommand::Left);
        assert_eq!(state.tabs.tabs.len(), 2);
    }
}
