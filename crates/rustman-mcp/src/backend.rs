//! Where the tools run: this process' service, or the GUI over IPC.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use rustman_ipc::{Client, Endpoint};
use rustman_service::{Service, ServiceError};
use serde_json::Value;
use tokio::sync::Mutex;

/// A tool failure, shaped for a readable MCP result.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct ToolError {
    pub code: String,
    pub message: String,
}

impl ToolError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl From<ServiceError> for ToolError {
    fn from(error: ServiceError) -> Self {
        Self::new(error.code(), error.to_string())
    }
}

impl From<rustman_ipc::IpcError> for ToolError {
    fn from(error: rustman_ipc::IpcError) -> Self {
        Self::new(error.code(), error.to_string())
    }
}

/// The backend a tool calls.
#[derive(Clone)]
pub enum Backend {
    /// This process owns the workspace (the GUI isn't running).
    Local(Service),
    /// The GUI owns the workspace; every call crosses the socket.
    Ipc(Arc<Mutex<Client>>),
}

impl Backend {
    pub fn describe(&self) -> &'static str {
        match self {
            Self::Local(_) => "headless",
            Self::Ipc(_) => "gui",
        }
    }

    pub async fn call(&self, method: &str, params: Value) -> Result<Value, ToolError> {
        match self {
            Self::Local(service) => rustman_service::rpc::dispatch(service, method, params)
                .await
                .map_err(Into::into),
            Self::Ipc(client) => client
                .lock()
                .await
                .call(method, params)
                .await
                .map_err(Into::into),
        }
    }
}

/// Connect to the GUI, or take the data directory lock as headless owner.
///
/// A GUI that holds the lock but isn't answering is given a short grace
/// period (it may still be booting) and then reported clearly; this never
/// falls back to a second writer.
pub async fn resolve(data_dir: &Path) -> Result<Backend, String> {
    let endpoint = Endpoint::for_data_dir(data_dir);
    if let Ok(client) = Client::connect(&endpoint, "rustman-mcp").await {
        return Ok(Backend::Ipc(Arc::new(Mutex::new(client))));
    }
    match Service::open_owned(data_dir).await {
        Ok(service) => Ok(Backend::Local(service)),
        Err(ServiceError::WorkspaceInUse(reason)) => {
            for _ in 0..10 {
                tokio::time::sleep(Duration::from_millis(200)).await;
                if let Ok(client) = Client::connect(&endpoint, "rustman-mcp").await {
                    return Ok(Backend::Ipc(Arc::new(Mutex::new(client))));
                }
            }
            Err(format!(
                "{reason} The Rustman/RustmanX MCP endpoint ({} ) isn't answering. Restart the app, or quit it to use the headless runtime.",
                endpoint.describe()
            ))
        }
        Err(error) => Err(format!(
            "couldn't open the Rustman/RustmanX data in {}: {error}",
            data_dir.display()
        )),
    }
}

/// Connect to the desktop bridge without trying to own the workspace.
pub async fn resolve_gui(data_dir: &Path) -> Result<Backend, String> {
    let endpoint = Endpoint::for_data_dir(data_dir);
    let mut result = Client::connect(&endpoint, "rustman-mcp").await;
    for _ in 0..10 {
        if result.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        result = Client::connect(&endpoint, "rustman-mcp").await;
    }
    result.map(|client| Backend::Ipc(Arc::new(Mutex::new(client)))).map_err(|error| {
        format!("couldn't connect to the desktop MCP bridge ({}): {error}. Open RustmanX and enable MCP in Settings.", endpoint.describe())
    })
}
