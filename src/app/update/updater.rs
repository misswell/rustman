use futures_util::SinkExt as _;

use std::convert::Infallible;

use iced::Task;

use crate::app::{AppState, UpdateState};
use crate::message::{Message, UpdateMsg};
use crate::services::update;

pub(super) fn handle(state: &mut AppState, msg: UpdateMsg) -> Task<Message> {
    if matches!(msg, UpdateMsg::Checked(Ok(_))) {
        state.chrome.update_check_error = None;
        state.chrome.update_check_manual = false;
    }
    match msg {
        UpdateMsg::Check => {
            if matches!(
                state.update,
                UpdateState::Checking | UpdateState::Installing | UpdateState::Ready(_)
            ) {
                return Task::none();
            }
            state.update = UpdateState::Checking;
            state.chrome.update_check_manual = true;
            return Task::perform(update::check(env!("CARGO_PKG_VERSION")), |res| {
                Message::Update(UpdateMsg::Checked(res))
            });
        }
        UpdateMsg::Checked(Ok(Some(info))) => state.update = UpdateState::Available(info),
        UpdateMsg::Checked(Ok(None)) => state.update = UpdateState::UpToDate,
        // A failed check never interrupts: log it, and let Settings show it.
        UpdateMsg::Checked(Err(e)) => {
            log::warn!("update check failed: {e}");
            state.update = UpdateState::Idle;
            state.chrome.update_check_error = Some(e);
        }

        UpdateMsg::Install => {
            // Installs the very release the user was offered, never whatever
            // is latest by the time they click.
            let UpdateState::Available(info) = &state.update else {
                return Task::none();
            };
            let info = info.clone();
            state.update = UpdateState::Installing;
            state.update_progress = Default::default();
            // Release the sibling MCP executable before the updater replaces
            // it. Windows won't overwrite a running process image.
            crate::app::ipc::stop(state);
            // A stream rather than one `perform`: the download reports each
            // chunk, so the bar moves while it runs, and the result arrives
            // as the final message of the same stream.
            return Task::stream(iced::stream::channel(
                8,
                move |mut output: iced::futures::channel::mpsc::Sender<Message>| async move {
                    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
                    let install = update::install_with_progress(
                        info,
                        env!("CARGO_PKG_VERSION"),
                        move |progress| {
                            // `try_send` never blocks the transfer: a full
                            // channel just means the bar skips one frame.
                            let _ = tx.try_send(progress);
                        },
                    );
                    tokio::pin!(install);
                    loop {
                        tokio::select! {
                            Some(progress) = rx.recv() => {
                                let _ = output
                                    .send(Message::Update(UpdateMsg::Progress(progress)))
                                    .await;
                            }
                            result = &mut install => {
                                let _ = output
                                    .send(Message::Update(UpdateMsg::Installed(result)))
                                    .await;
                                break;
                            }
                        }
                    }
                },
            ));
        }
        UpdateMsg::Progress(progress) => state.update_progress = progress,
        UpdateMsg::Installed(Ok(version)) => state.update = UpdateState::Ready(version),
        UpdateMsg::Installed(Err(e)) => {
            state.update = UpdateState::Failed(e);
            if state.mcp_enabled {
                crate::app::ipc::restart(state);
            }
        }
        UpdateMsg::Restart => restart(state, update::restart),
    }
    Task::none()
}

/// Writes what autosave hasn't yet, then relaunches. A relaunch that works
/// replaces the process, so only a failure comes back.
fn restart(state: &mut AppState, relaunch: fn() -> Result<Infallible, String>) {
    crate::app::session::save_before_exit(state);
    let Err(e) = relaunch();
    state.update = UpdateState::Failed(e);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::*;
    use crate::message::RequestMsg;
    use crate::services::storage;
    use crate::state::session::AppSession;

    static DATA_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

    /// Stands in for the relaunch: reports the tab URLs on disk at that moment.
    fn relaunch() -> Result<Infallible, String> {
        let dir = DATA_DIR.lock().unwrap().clone().unwrap();
        let conn = storage::open(&dir).map_err(|e| e.to_string())?;
        let saved: Option<AppSession> = storage::load_session(&conn)?;
        let urls: Vec<String> = saved
            .into_iter()
            .flat_map(|s| s.tabs)
            .map(|t| t.url)
            .collect();
        Err(urls.join(" "))
    }

    #[test]
    fn a_restart_saves_pending_edits_before_relaunching() {
        let dir = crate::test_support::TempDir::new("restart");
        *DATA_DIR.lock().unwrap() = Some(dir.path().to_path_buf());
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let _ = crate::app::update::update(
            &mut state,
            Message::Request(RequestMsg::UrlChanged("https://pending.example".into())),
        );
        assert!(state.session_dirty, "not autosaved yet");
        restart(&mut state, relaunch);
        let UpdateState::Failed(on_disk) = &state.update else {
            panic!("the stand-in relaunch fails")
        };
        assert!(
            on_disk.contains("https://pending.example"),
            "on disk at relaunch: {on_disk:?}"
        );
    }

    /// The bar is drawn from the download's own numbers, and a response
    /// without a size (chunked) never invents a percentage.
    #[test]
    fn the_progress_fraction_comes_from_the_announced_size() {
        use crate::services::update::Progress;
        assert_eq!(
            crate::app::download_fraction(&Progress {
                received: 50,
                total: Some(100)
            }),
            Some(0.5)
        );
        assert_eq!(
            crate::app::download_fraction(&Progress {
                received: 150,
                total: Some(100)
            }),
            Some(1.0),
            "a slow Content-Length never overshoots the bar"
        );
        assert_eq!(
            crate::app::download_fraction(&Progress {
                received: 50,
                total: None
            }),
            None
        );
        assert_eq!(
            crate::app::download_fraction(&Progress {
                received: 5,
                total: Some(0)
            }),
            None
        );
    }

    /// Progress messages move the bar while `Installing` is on screen.
    #[test]
    fn progress_messages_move_the_bar() {
        use crate::services::update::Progress;
        let dir = crate::test_support::TempDir::new("update-progress");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        state.update = UpdateState::Installing;
        let _ = handle(
            &mut state,
            UpdateMsg::Progress(Progress {
                received: 8,
                total: Some(32),
            }),
        );
        assert_eq!(state.update_progress.received, 8);
        assert_eq!(state.update_progress.total, Some(32));
    }

    /// A boot-time check failure stays out of the status-bar chip; only a
    /// check the user asked for turns the chip into a retry.
    #[test]
    fn only_a_user_check_surfaces_its_failure_in_the_chip() {
        let dir = crate::test_support::TempDir::new("update-check-manual");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let _ = handle(&mut state, UpdateMsg::Checked(Err("offline".to_owned())));
        assert_eq!(state.chrome.update_check_error.as_deref(), Some("offline"));
        assert!(!state.chrome.update_check_manual);
        assert!(matches!(state.update, UpdateState::Idle));

        let _ = handle(&mut state, UpdateMsg::Check);
        assert!(matches!(state.update, UpdateState::Checking));
        assert!(state.chrome.update_check_manual);
        let _ = handle(&mut state, UpdateMsg::Checked(Err("offline".to_owned())));
        assert_eq!(state.chrome.update_check_error.as_deref(), Some("offline"));
        assert!(state.chrome.update_check_manual);
        assert!(matches!(state.update, UpdateState::Idle));
    }
}
