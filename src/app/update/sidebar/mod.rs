mod delete;
mod environments;
mod folder_dialog;
mod history;
mod postman;
mod runner;
pub(super) mod tree;

use iced::Task;
use rustman_core::store::HistoryStore;

use crate::app::AppState;
use crate::message::{GitMsg, Message, SidebarMsg, SidebarPanel};

pub(in crate::app) use tree::finish_rename;
pub(super) use tree::{NEW_COLLECTION, new_collection};

pub(super) fn handle(state: &mut AppState, msg: SidebarMsg) -> Task<Message> {
    match msg {
        SidebarMsg::ToggleCollapsed => state.sidebar.collapsed = !state.sidebar.collapsed,
        SidebarMsg::TreeSearchChanged(query) => {
            let sidebar = &mut state.sidebar;
            sidebar.tree_search = query;
            sidebar.search_collapsed.clear();
            sidebar.last_press = None;
            sidebar.context_menu = None;
            sidebar.drag = None;
            sidebar.tree_scroll = 0.0;
            return iced::widget::operation::scroll_to(
                "collection-tree",
                iced::widget::scrollable::AbsoluteOffset {
                    x: None,
                    y: Some(0.0),
                },
            );
        }
        SidebarMsg::TreeExpandAll(expand) => {
            let sidebar = &mut state.sidebar;
            let ids = state
                .collections
                .iter()
                .map(|c| &c.id)
                .chain(state.groups.iter().map(|g| &g.id));
            if sidebar.tree_search.trim().is_empty() {
                sidebar.expanded.clear();
                if expand {
                    sidebar.expanded.extend(ids.cloned());
                }
            } else {
                sidebar.search_collapsed.clear();
                if !expand {
                    sidebar.search_collapsed.extend(ids.cloned());
                }
            }
            sidebar.context_menu = None;
            sidebar.tree_scroll = 0.0;
            return iced::widget::operation::scroll_to(
                "collection-tree",
                iced::widget::scrollable::AbsoluteOffset {
                    x: None,
                    y: Some(0.),
                },
            );
        }
        SidebarMsg::LocateRequest => return tree::locate(state),
        SidebarMsg::HistoryFilter(s) => state.sidebar.history_filter = s,
        SidebarMsg::HistoryFailures(failed) => state.sidebar.history_failures = failed,
        SidebarMsg::EnvironmentFilter(s) => {
            state.sidebar.filtered_environment_edit = None;
            state.sidebar.environment_filter = s;
        }
        SidebarMsg::TreeScrolled(y) => state.sidebar.tree_scroll = y,
        SidebarMsg::PanelSelected(panel) => return select_panel(state, panel),
        SidebarMsg::HistoryEntryOpened(id) => {
            state.sidebar.context_menu = None;
            return history::open(state, id);
        }
        SidebarMsg::HistoryCopyUrl(id) => {
            state.sidebar.context_menu = None;
            if let Some(entry) = state.history.iter().find(|entry| entry.id == id) {
                state.status_message = Some(state.tokens().tr("URL copied", "已复制地址").into());
                return iced::clipboard::write(entry.url.clone());
            }
        }
        SidebarMsg::HistoryRequestLoaded(result) => history::loaded(state, result),
        SidebarMsg::FolderDialog(msg) => return folder_dialog::handle(state, msg),
        SidebarMsg::Postman(msg) => return postman::handle(state, msg),
        SidebarMsg::Runner(msg) => return runner::handle(state, msg),
        SidebarMsg::ClearHistory => {
            state.history.clear();
            if let Some(store) = &state.store {
                store.write_with(HistoryStore::clear_history, |e| {
                    Message::App(crate::message::AppMsg::StoreFailed(e))
                });
            }
        }
        SidebarMsg::DeleteAsked(_)
        | SidebarMsg::DeleteConfirmed
        | SidebarMsg::DeleteCancelled
        | SidebarMsg::DeleteRequest { .. }
        | SidebarMsg::EnvironmentDeleted(_)
        | SidebarMsg::UndoDelete
        | SidebarMsg::UndoExpired(_) => return delete::handle(state, msg),
        SidebarMsg::EnvironmentSelected(_)
        | SidebarMsg::DuplicateEnvironment(_)
        | SidebarMsg::EnvironmentCreated
        | SidebarMsg::EnvironmentToggleEdit(_)
        | SidebarMsg::EnvironmentVarAdded(_)
        | SidebarMsg::EnvironmentVarKeyChanged(..)
        | SidebarMsg::EnvironmentVarValueAction(..)
        | SidebarMsg::EnvironmentVarValueHistory(..)
        | SidebarMsg::EnvironmentVarRemoved(..) => environments::handle(state, msg),
        tree_msg => return tree::handle(state, tree_msg),
    }
    Task::none()
}

/// Selecting the open panel again collapses the sidebar.
fn select_panel(state: &mut AppState, panel: SidebarPanel) -> Task<Message> {
    if state.sidebar.panel == panel && !state.sidebar.collapsed {
        state.sidebar.collapsed = true;
        return Task::none();
    }
    let refresh_git = panel == SidebarPanel::Git;
    let refresh_runner = panel == SidebarPanel::Runner;
    state.sidebar.panel = panel;
    state.sidebar.collapsed = false;
    if refresh_git {
        Task::done(Message::Git(GitMsg::Refresh))
    } else if refresh_runner {
        Task::done(Message::Sidebar(SidebarMsg::Runner(
            crate::message::RunnerMsg::LoadHistory,
        )))
    } else {
        Task::none()
    }
}

#[cfg(test)]
mod open_bench;
