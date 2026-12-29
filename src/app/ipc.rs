//! The GUI side of the local IPC endpoint MCP clients connect to.
//!
//! The GUI keeps the data-directory lock. The service behind this handler
//! queues on the GUI's own store thread, so the window and MCP share one
//! SQLite writer and no other process can write. Every MCP write makes the
//! GUI re-read the workspace so both sides show the same data.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use iced::Subscription;
use iced::futures::stream;
use rustman_ipc::{Endpoint, Handler, RpcError};
use rustman_service::{Service, ServiceEvent, rpc};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::message::{AppMsg, Message};

struct ServiceHandler {
    service: Service,
    events: mpsc::UnboundedSender<Message>,
    activity: Arc<Mutex<Vec<String>>>,
    calls: Arc<AtomicU64>,
    clients: Arc<Mutex<BTreeMap<String, usize>>>,
}

#[async_trait::async_trait]
impl Handler for ServiceHandler {
    fn revision(&self) -> u64 {
        self.service.snapshot().revision
    }

    async fn handle(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let call = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
        {
            let mut activity = self.activity.lock().unwrap_or_else(PoisonError::into_inner);
            activity.push(format!("#{call} {method}"));
            if activity.len() > 100 {
                activity.remove(0);
            }
        }
        // The GUI's own writes went through its store thread, so the service
        // re-reads before serving each call.
        if let Err(error) = self.service.refresh().await {
            log::warn!("couldn't refresh the MCP workspace: {error}");
        }
        let writing = !method.starts_with("collections.list")
            && !method.starts_with("groups.list")
            && !method.starts_with("requests.list")
            && !method.starts_with("requests.get")
            && !method.starts_with("requests.search")
            && !method.starts_with("requests.last_response")
            && !method.starts_with("environments.list")
            && !method.starts_with("environments.get")
            && !method.starts_with("environments.variables")
            && !method.starts_with("history.list")
            && !method.starts_with("history.detail")
            && !method.starts_with("workspace.")
            && !matches!(method, "import.preview" | "import.batches")
            && method != "ping";
        let result = rpc::dispatch(&self.service, method, params).await;
        if result.is_ok() && writing {
            let _ = self
                .events
                .send(Message::App(AppMsg::ExternalWorkspaceChanged));
        }
        result.map_err(|error| RpcError::new(error.code(), error.to_string()))
    }

    fn client_connected(&self, client: &str) {
        let mut clients = self.clients.lock().unwrap_or_else(PoisonError::into_inner);
        *clients.entry(client_label(client)).or_default() += 1;
    }

    fn client_disconnected(&self, client: &str) {
        let mut clients = self.clients.lock().unwrap_or_else(PoisonError::into_inner);
        let client = client_label(client);
        if let Some(count) = clients.get_mut(&client) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                clients.remove(&client);
            }
        }
    }
}

/// The receiving end of the IPC change feed, taken once by its subscription.
#[derive(Clone)]
pub(crate) struct IpcFeed {
    receiver: Arc<Mutex<Option<mpsc::UnboundedReceiver<Message>>>>,
    activity: Arc<Mutex<Vec<String>>>,
    calls: Arc<AtomicU64>,
    clients: Arc<Mutex<BTreeMap<String, usize>>>,
}

impl Hash for IpcFeed {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.receiver).hash(state);
    }
}

impl IpcFeed {
    /// Messages produced when MCP changed the workspace.
    pub(crate) fn messages(&self) -> Subscription<Message> {
        Subscription::run_with(self.clone(), |feed| {
            let feed = feed
                .receiver
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            stream::unfold(feed, |feed| async move {
                let mut feed = feed?;
                let message = feed.recv().await?;
                Some((message, Some(feed)))
            })
        })
    }

    pub(crate) fn recent(&self) -> Vec<String> {
        self.activity
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }

    /// Authenticated clients currently connected, with their connection counts.
    pub(crate) fn clients(&self) -> Vec<(String, usize)> {
        self.clients
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(name, count)| (name.clone(), *count))
            .collect()
    }
}

/// Starts the IPC listener on its own thread and returns the GUI's feed.
///
/// A bind failure is reported, not fatal: the GUI keeps working without MCP
/// while another Rustman owns the endpoint.
pub(crate) fn start(
    service: Service,
    data_dir: std::path::PathBuf,
) -> (IpcFeed, Option<String>, tokio_util::sync::CancellationToken) {
    let (events, receiver) = mpsc::unbounded_channel();
    let activity = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::new(AtomicU64::new(0));
    let clients = Arc::new(Mutex::new(BTreeMap::new()));
    let feed = IpcFeed {
        receiver: Arc::new(Mutex::new(Some(receiver))),
        activity: activity.clone(),
        calls: calls.clone(),
        clients: clients.clone(),
    };
    let shutdown = tokio_util::sync::CancellationToken::new();
    let thread_shutdown = shutdown.clone();
    let (ready, status) = std::sync::mpsc::channel();
    let result = std::thread::Builder::new()
        .name("rustman-ipc".to_owned())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = ready.send(Err(format!("cannot start MCP IPC: {error}")));
                    return;
                }
            };
            runtime.block_on(async move {
                let endpoint = Endpoint::for_data_dir(&data_dir);
                let token = match rustman_ipc::load_or_create_token(&data_dir) {
                    Ok(token) => token,
                    Err(error) => {
                        let _ = ready.send(Err(format!("cannot create the IPC token: {error}")));
                        return;
                    }
                };
                let handler = Arc::new(ServiceHandler {
                    service: service.clone(),
                    events: events.clone(),
                    activity,
                    calls,
                    clients,
                });
                // Service events tell this process' own writes from MCP's;
                // the handler already sends on IPC writes, so this feed only
                // covers a change made by another service path.
                let mut subscription = service.subscribe();
                let feed = events.clone();
                tokio::spawn(async move {
                    while let Ok(event) = subscription.recv().await {
                        match event {
                            ServiceEvent::WorkspaceChanged { origin, .. }
                                if origin != rustman_service::Origin::Gui =>
                            {
                                let _ = feed.send(Message::App(AppMsg::ExternalWorkspaceChanged));
                            }
                            ServiceEvent::GlobalsChanged { globals, origin }
                                if origin != rustman_service::Origin::Gui =>
                            {
                                let _ = feed.send(Message::App(AppMsg::GlobalsChanged(globals)));
                            }
                            _ => {}
                        }
                    }
                });
                // A just-cancelled listener needs a moment to remove its socket.
                // Never unlink a live listener or start accepting alongside it.
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
                loop {
                    let mut bound = false;
                    let result = rustman_ipc::serve_when_ready(
                        &endpoint,
                        token.clone(),
                        handler.clone(),
                        thread_shutdown.clone(),
                        || {
                            bound = true;
                            let _ = ready.send(Ok(()));
                        },
                    )
                    .await;
                    match result {
                        Err(error) if !bound => {
                            if error.kind() == std::io::ErrorKind::AddrInUse
                                && tokio::time::Instant::now() < deadline
                                && !thread_shutdown.is_cancelled()
                            {
                                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                                continue;
                            }
                            let _ = ready.send(Err(format!("cannot start MCP IPC: {error}")));
                        }
                        Err(error) => log::warn!("MCP IPC stopped: {error}"),
                        Ok(()) => {}
                    }
                    break;
                }
            });
        });
    let status = match result {
        Ok(_) => status
            .recv()
            .unwrap_or_else(|_| Err("the MCP IPC thread ended".to_owned())),
        Err(error) => Err(format!("cannot start the MCP IPC thread: {error}")),
    };
    (feed, status.err(), shutdown)
}

/// Keeps a client-supplied name to one short, display-safe line.
fn client_label(client: &str) -> String {
    let label: String = client
        .chars()
        .filter(|ch| !ch.is_control())
        .take(80)
        .collect();
    let label = label.trim();
    if label.is_empty() {
        "unnamed client".to_owned()
    } else {
        label.to_owned()
    }
}

/// Stops the listener; the socket is removed as the serve loop unwinds.
pub(crate) fn stop(state: &mut crate::app::AppState) {
    if let Some(shutdown) = state.mcp_shutdown.take() {
        shutdown.cancel();
    }
    state.mcp_ipc = None;
    stop_http(state);
}

/// Starts the listener again after it was stopped.
pub(crate) fn restart(state: &mut crate::app::AppState) {
    stop(state);
    let Some(service) = state.service.clone() else {
        state.mcp_status = Some("the workspace couldn't be opened".to_owned());
        return;
    };
    if !service.writable() {
        return;
    }
    let (feed, error, shutdown) = start(service, state.data_dir.clone());
    state.mcp_ipc = Some(feed);
    state.mcp_shutdown = Some(shutdown);
    state.mcp_status = error;
    sync_http(state);
}

/// Keeps the IPC service's scripts, timeout, TLS and permission in step with
/// the settings the GUI is showing.
pub(crate) fn sync_service_settings(state: &crate::app::AppState) {
    let Some(service) = &state.service else {
        return;
    };
    let mut settings = service.settings();
    settings.global_pre_request_script = state.global_pre_request_editor.text();
    settings.global_test_script = state.global_test_editor.text();
    let (globals, _) =
        rustman_core::variables::Variables::parse_lines(&state.global_variables_editor.text());
    settings.globals = globals;
    settings.timeout = state.request_timeout();
    settings.body_limit = usize::from(state.preview_limit_mb) * 1_000_000;
    settings.tls = state.tls_options;
    settings
        .client_certificates
        .clone_from(&state.client_certificates);
    settings.oauth_profiles.clone_from(&state.oauth.profiles);
    if let Ok(permission) = state.mcp_permission_mode.parse() {
        settings.permission = permission;
    }
    settings.network.allow_private = state.mcp_allow_private;
    settings.network.allow_public = state.mcp_allow_public;
    settings.network.denied_hosts = state
        .mcp_denied_hosts_text
        .split([',', '\n'])
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    service.set_settings(settings);
}

pub(crate) struct HttpStartup {
    pub port: u16,
    result: std::sync::mpsc::Receiver<Result<(), String>>,
}

/// Cancels the pending startup status along with its process.
pub(crate) fn stop_http(state: &mut crate::app::AppState) {
    state.mcp_http_startup = None;
    state.mcp_http_port_active = None;
    state.mcp_http_error = None;
    if let Some(mut child) = state.mcp_http_child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn http_port(value: &str) -> Option<u16> {
    value.trim().parse().ok().filter(|port| *port != 0)
}

pub(crate) fn apply_http_port(state: &mut crate::app::AppState) {
    let Some(port) = http_port(&state.mcp_http_port_text) else {
        state.mcp_http_error = Some("Enter a port between 1 and 65535.".to_owned());
        return;
    };
    state.mcp_http_port = port;
    state.mcp_http_port_text = port.to_string();
    sync_http(state);
}

/// Starts a new HTTP child only when a port is applied or the bridge is enabled.
pub(crate) fn sync_http(state: &mut crate::app::AppState) {
    use std::process::{Command, Stdio};

    if !state.mcp_enabled || !state.mcp_http_enabled {
        stop_http(state);
        return;
    }
    if state.mcp_ipc.is_none() || state.mcp_status.is_some() {
        stop_http(state);
        state.mcp_http_error = Some("The local MCP socket must be running first.".to_owned());
        return;
    }
    let port = state.mcp_http_port;
    poll_http(state);
    if state.mcp_http_child.is_some()
        && (state.mcp_http_port_active == Some(port)
            || state
                .mcp_http_startup
                .as_ref()
                .is_some_and(|startup| startup.port == port))
    {
        state.mcp_http_error = None;
        return;
    }
    stop_http(state);
    let binary = companion_binary();
    let started = Command::new(&binary)
        .args([
            "--require-gui",
            "--http",
            "--port",
            &port.to_string(),
            "--data-dir",
        ])
        .arg(&state.data_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn();
    match started {
        Ok(mut child) => {
            if let Some(stderr) = child.stderr.take() {
                match monitor_http_startup(stderr, port) {
                    Ok(startup) => {
                        state.mcp_http_child = Some(child);
                        state.mcp_http_startup = Some(startup);
                        return;
                    }
                    Err(error) => state.mcp_http_error = Some(error.to_string()),
                }
            } else {
                state.mcp_http_error =
                    Some("Couldn't read the HTTP server's startup status.".to_owned());
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        Err(error) => {
            state.mcp_http_error = Some(format!("Couldn't start {}: {error}", binary.display()))
        }
    }
}

fn monitor_http_startup(
    stderr: std::process::ChildStderr,
    port: u16,
) -> std::io::Result<HttpStartup> {
    use std::io::{BufRead, BufReader};

    let (sender, result) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("rustman-mcp-http-status".to_owned())
        .spawn(move || {
            let mut sender = Some(sender);
            let mut last_error = None;
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                // The companion prints this only after the loopback bind has succeeded.
                if line.starts_with("rustman-mcp: Streamable HTTP on ") {
                    if let Some(sender) = sender.take() {
                        let _ = sender.send(Ok(()));
                    }
                } else if sender.is_some() {
                    last_error = Some(
                        line.trim_start_matches("rustman-mcp: ")
                            .chars()
                            .take(500)
                            .collect(),
                    );
                }
            }
            if let Some(sender) = sender {
                let _ = sender.send(Err(last_error
                    .unwrap_or_else(|| "The HTTP server exited before binding.".to_owned())));
            }
        })?;
    Ok(HttpStartup { port, result })
}

/// Reaps a failed child without changing the local socket status.
pub(crate) fn poll_http(state: &mut crate::app::AppState) {
    use std::sync::mpsc::TryRecvError;

    if let Some(startup) = &state.mcp_http_startup {
        match startup.result.try_recv() {
            Ok(Ok(())) => {
                state.mcp_http_port_active = Some(startup.port);
                state.mcp_http_startup = None;
            }
            Ok(Err(error)) => {
                state.mcp_http_error = Some(error);
                state.mcp_http_startup = None;
            }
            Err(TryRecvError::Disconnected) => {
                state.mcp_http_error = Some("The HTTP startup monitor stopped.".to_owned());
                state.mcp_http_startup = None;
            }
            Err(TryRecvError::Empty) => {}
        }
    }
    if let Some(child) = &mut state.mcp_http_child {
        match child.try_wait() {
            Ok(Some(status)) => {
                state.mcp_http_child = None;
                state.mcp_http_port_active = None;
                if state.mcp_http_startup.is_none() && state.mcp_http_error.is_none() {
                    state.mcp_http_error = Some(format!("The HTTP server stopped ({status})."));
                }
            }
            Err(error) => {
                state.mcp_http_error = Some(format!("Couldn't check the HTTP server: {error}"))
            }
            Ok(None) => {}
        }
    }
}

fn companion_binary() -> std::path::PathBuf {
    use std::path::PathBuf;

    let name = format!("rustman-mcp{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(&name)))
        .filter(|path| path.is_file())
        .or_else(|| {
            std::env::var_os("PATH").and_then(|paths| {
                std::env::split_paths(&paths)
                    .map(|dir| dir.join(&name))
                    .find(|path| path.is_file())
            })
        })
        .unwrap_or_else(|| PathBuf::from(name))
}

/// The JSON a client pastes into its MCP configuration.
pub(crate) fn client_config(state: &crate::app::AppState) -> String {
    let binary = companion_binary();
    serde_json::to_string_pretty(&serde_json::json!({
        "mcpServers": {
            "rustman": {
                "command": binary.display().to_string(),
                "args": ["--require-gui", "--data-dir", state.data_dir.display().to_string()],
            }
        }
    }))
    .unwrap_or_else(|_| "{}".to_owned())
}

#[cfg(test)]
mod tests {
    use super::{apply_http_port, client_label};

    #[test]
    fn client_labels_are_single_line_and_bounded() {
        assert_eq!(client_label("  Claude Code\n"), "Claude Code");
        assert_eq!(client_label("\n\t"), "unnamed client");
        assert_eq!(client_label(&"x".repeat(100)).len(), 80);
    }

    #[test]
    fn applying_an_invalid_http_port_keeps_the_saved_port() {
        let dir = crate::test_support::TempDir::new("mcp-http-port");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.mcp_http_port_text = " 17999 ".to_owned();
        apply_http_port(&mut state);
        assert_eq!(
            crate::app::session::session_from_state(&state).mcp_http_port,
            17999
        );
        for input in ["", "0", "65536", "not a port"] {
            state.mcp_http_port_text = input.to_owned();
            apply_http_port(&mut state);
            assert_eq!(
                crate::app::session::session_from_state(&state).mcp_http_port,
                17999
            );
            assert!(state.mcp_http_error.is_some());
        }
    }
}
