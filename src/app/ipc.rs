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
                        if matches!(event, ServiceEvent::WorkspaceChanged { origin, .. } if origin != rustman_service::Origin::Gui)
                        {
                            let _ = feed.send(Message::App(AppMsg::ExternalWorkspaceChanged));
                        }
                    }
                });
                let _ = ready.send(Ok(()));
                if let Err(error) = rustman_ipc::serve(
                    &endpoint,
                    token,
                    handler,
                    thread_shutdown,
                )
                .await
                {
                    log::warn!("MCP IPC stopped: {error}");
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
    if let Some(mut child) = state.mcp_http_child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    state.mcp_http_port_active = None;
}

/// Starts the listener again after it was stopped.
pub(crate) fn restart(state: &mut crate::app::AppState) {
    stop(state);
    let Some(service) = state.service.clone() else {
        state.mcp_status = Some("the workspace couldn't be opened".to_owned());
        return;
    };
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
    settings.timeout = state.request_timeout();
    settings.tls = state.tls_options.clone();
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

/// Keeps the HTTP child in step with the settings.
pub(crate) fn sync_http(state: &mut crate::app::AppState) {
    let want = state.mcp_enabled && state.mcp_http_enabled;
    if !want {
        if let Some(mut child) = state.mcp_http_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        state.mcp_http_port_active = None;
        return;
    }
    let port = state.mcp_http_port_text.trim();
    let port: u16 = port.parse().unwrap_or(7799);
    if state.mcp_http_child.is_some() {
        if state.mcp_http_port_active == Some(port) {
            return;
        }
        if let Some(mut child) = state.mcp_http_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        state.mcp_http_port_active = None;
    }
    let binary = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("rustman-mcp")))
        .unwrap_or_else(|| std::path::PathBuf::from("rustman-mcp"));
    match std::process::Command::new(&binary)
        .arg("--http")
        .arg("--port")
        .arg(port.to_string())
        .arg("--data-dir")
        .arg(&state.data_dir)
        .spawn()
    {
        Ok(child) => {
            state.mcp_http_child = Some(child);
            state.mcp_http_port_active = Some(port);
            if state.mcp_status.is_some() {
                state.mcp_status = None;
            }
        }
        Err(error) => {
            state.mcp_http_port_active = None;
            state.mcp_status = Some(format!(
                "couldn't start {} for Streamable HTTP: {error}",
                binary.display()
            ));
        }
    }
}

/// The JSON a client pastes into its MCP configuration.
pub(crate) fn client_config(state: &crate::app::AppState) -> String {
    let binary = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("rustman-mcp")))
        .map_or_else(
            || "rustman-mcp".to_owned(),
            |path| path.display().to_string(),
        );
    serde_json::to_string_pretty(&serde_json::json!({
        "mcpServers": {
            "rustman": {
                "command": binary,
                "args": ["--data-dir", state.data_dir.display().to_string()],
            }
        }
    }))
    .unwrap_or_else(|_| "{}".to_owned())
}

#[cfg(test)]
mod tests {
    use super::client_label;

    #[test]
    fn client_labels_are_single_line_and_bounded() {
        assert_eq!(client_label("  Claude Code\n"), "Claude Code");
        assert_eq!(client_label("\n\t"), "unnamed client");
        assert_eq!(client_label(&"x".repeat(100)).len(), 80);
    }
}
