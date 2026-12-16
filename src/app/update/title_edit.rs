//! Editing the request title in the meta row. Keystrokes retitle the tab,
//! every other tab open on the same saved request, and that request's tree
//! row; the store sees one rename when the edit finishes.

use iced::Task;
use rustman_core::store::Change;

use crate::app::AppState;
use crate::message::{Message, RequestMsg};
use crate::state::sidebar::RenameEdit;
use crate::state::title_edit::{TITLE_EDITOR_ID, TitleEdit};

/// The tab's own title while editing; the meta row shows this field.
pub(super) fn start(state: &mut AppState) -> Task<Message> {
    super::finish_rename(state);
    let tab_id = state.tabs.active_tab().id.clone();
    if state
        .chrome
        .title_edit
        .as_ref()
        .is_some_and(|edit| edit.tab_id == tab_id)
    {
        return iced::widget::operation::focus(TITLE_EDITOR_ID);
    }
    finish(state);
    let original = state.tabs.active_tab().title.clone();
    let trimmed = original.trim();
    let seed = if trimmed.is_empty() || trimmed == "New Request" {
        String::new()
    } else {
        trimmed.to_owned()
    };
    state.chrome.title_edit = Some(TitleEdit::new(tab_id, original, &seed));
    iced::widget::operation::focus(TITLE_EDITOR_ID)
}

pub(super) fn edited(state: &mut AppState, action: iced::widget::text_editor::Action) {
    use iced::widget::text_editor::{Action, Edit};

    let Some(edit) = state.chrome.title_edit.as_mut() else {
        return;
    };
    let Some(editor) = edit.editor.as_mut() else {
        return;
    };
    let action = match action {
        Action::Edit(Edit::Paste(text)) => {
            // The title is one line: a paste keeps it on one logical line.
            let name = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
            Action::Edit(Edit::Paste(std::sync::Arc::new(name)))
        }
        // Enter commits the title through its key binding; never insert a
        // line break if one slips through.
        Action::Edit(Edit::Enter) | Action::Edit(Edit::Insert('\n' | '\r')) => return,
        action => action,
    };
    let edited = action.is_edit();
    let before = step(editor);
    let text_before = before.text.clone();
    editor.perform(action);
    let text_after = editor.text();
    if !edited || text_after == text_before {
        return;
    }
    push_edit(edit, before);
    let tab_id = edit.tab_id.clone();
    apply_title(state, &tab_id, &text_after);
}

pub(super) fn step_history(state: &mut AppState, forward: bool) {
    let Some(edit) = state.chrome.title_edit.as_mut() else {
        return;
    };
    let Some((current, cursor)) = edit
        .editor
        .as_ref()
        .map(|editor| (editor.text(), editor.cursor()))
    else {
        return;
    };
    let restored = if forward {
        edit.redo.pop()
    } else {
        edit.undo.pop()
    };
    let Some(restored) = restored else {
        return;
    };
    let current_edit = RenameEdit {
        cursor,
        text: current,
    };
    if forward {
        edit.undo.push(current_edit);
    } else {
        edit.redo.push(current_edit);
    }
    if let Some(editor) = edit.editor.as_mut() {
        *editor = iced::widget::text_editor::Content::with_text(&restored.text);
        editor.move_to(restored.cursor);
    }
    let tab_id = edit.tab_id.clone();
    apply_title(state, &tab_id, &restored.text);
}

/// Commits the typed title. An empty title falls back to the one the edit
/// started from, so a tab cannot lose its name.
pub(in crate::app) fn finish(state: &mut AppState) {
    let Some(TitleEdit {
        tab_id,
        original,
        editor,
        ..
    }) = state.chrome.title_edit.take()
    else {
        return;
    };
    let typed = editor.map_or_else(|| original.clone(), |editor| editor.text());
    let trimmed = typed.trim();
    let name = if trimmed.is_empty() {
        original.clone()
    } else {
        trimmed.to_owned()
    };
    apply_title(state, &tab_id, &name);
    if name == original {
        return;
    }
    let link = state
        .tabs
        .tabs
        .iter()
        .find(|tab| tab.id == tab_id)
        .and_then(|tab| tab.saved_as.clone());
    let Some((collection_id, request_id)) = link else {
        return;
    };
    let saved = state
        .requests
        .get(&collection_id)
        .is_some_and(|requests| requests.iter().any(|request| request.id == request_id));
    if saved {
        state.write(vec![Change::RenameRequest {
            id: request_id,
            name,
        }]);
    }
}

pub(in crate::app) fn cancel(state: &mut AppState) {
    let Some(TitleEdit {
        tab_id, original, ..
    }) = state.chrome.title_edit.take()
    else {
        return;
    };
    apply_title(state, &tab_id, &original);
}

fn step(editor: &iced::widget::text_editor::Content) -> RenameEdit {
    RenameEdit {
        text: editor.text(),
        cursor: editor.cursor(),
    }
}

fn push_edit(edit: &mut TitleEdit, step: RenameEdit) {
    const MAX_TITLE_EDITS: usize = 64;

    edit.undo.push(step);
    let excess = edit.undo.len().saturating_sub(MAX_TITLE_EDITS);
    edit.undo.drain(..excess);
    edit.redo.clear();
}

/// Shows `name` on the tab and on any other tab open on the same saved
/// request, and retitles that request's row. Nothing is stored here.
fn apply_title(state: &mut AppState, tab_id: &str, name: &str) {
    let link = state
        .tabs
        .tabs
        .iter()
        .find(|tab| tab.id == tab_id)
        .and_then(|tab| tab.saved_as.clone());
    for tab in &mut state.tabs.tabs {
        if tab.id == tab_id
            || link
                .as_ref()
                .is_some_and(|link| tab.saved_as.as_ref() == Some(link))
        {
            name.clone_into(&mut tab.title);
        }
    }
    if let Some((collection_id, request_id)) = link
        && let Some(request) = state
            .requests
            .get_mut(&collection_id)
            .and_then(|requests| requests.iter_mut().find(|r| r.id == request_id))
    {
        request.name = name.to_owned();
    }
}

/// Every lifecycle message that can change what the meta row shows commits
/// the title first, so an open field never retitles the wrong tab.
pub(super) fn is_lifecycle(msg: &RequestMsg) -> bool {
    matches!(
        msg,
        RequestMsg::NewTab
            | RequestMsg::NewTabFromClipboard
            | RequestMsg::SwitchTab(_)
            | RequestMsg::TabPressed(_)
            | RequestMsg::CloseTab(_)
            | RequestMsg::CloseCurrentTab
            | RequestMsg::ConfirmCloseTab
            | RequestMsg::SaveAndCloseTab
            | RequestMsg::DuplicateTab(_)
            | RequestMsg::Send
            | RequestMsg::SendAndSave
            | RequestMsg::SaveRequest
            | RequestMsg::OpenImportDialog
    )
}

#[cfg(test)]
mod tests;
