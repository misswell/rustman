//! The wire protocol: versioned, length-prefixed JSON frames.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Bumped when a frame's shape changes incompatibly.
pub const PROTOCOL_VERSION: u32 = 1;

/// The first frame a client sends.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub protocol: u32,
    pub token: String,
    pub client: String,
}

/// The server's answer to an accepted [`Hello`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Welcome {
    pub protocol: u32,
    pub server_version: String,
    pub revision: u64,
}

/// One call. `method` names a service operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// The answer to one [`Request`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            id,
            ok: true,
            result: Some(result),
            error: None,
        }
    }

    pub fn failed(id: u64, error: RpcError) -> Self {
        Self {
            id,
            ok: false,
            result: None,
            error: Some(error),
        }
    }
}

/// A failure a client can act on without parsing prose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

impl RpcError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// Every frame on the socket.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Frame {
    Hello(Hello),
    Welcome(Welcome),
    Request(Request),
    Response(Response),
    /// Only before a session is established, e.g. a bad token.
    Rejected(RpcError),
}

/// Method names, shared by the server and the MCP client.
pub mod methods {
    pub const PING: &str = "ping";
    pub const SNAPSHOT: &str = "workspace.snapshot";

    pub const LIST_COLLECTIONS: &str = "collections.list";
    pub const GET_COLLECTION: &str = "collections.get";
    pub const CREATE_COLLECTION: &str = "collections.create";
    pub const UPDATE_COLLECTION: &str = "collections.update";
    pub const DELETE_COLLECTION: &str = "collections.delete";
    pub const LIST_GROUPS: &str = "groups.list";
    pub const CREATE_GROUP: &str = "groups.create";
    pub const UPDATE_GROUP: &str = "groups.update";
    pub const DELETE_GROUP: &str = "groups.delete";
    pub const MOVE_REQUEST: &str = "requests.move";

    pub const LIST_REQUESTS: &str = "requests.list";
    pub const GET_REQUEST: &str = "requests.get";
    pub const CREATE_REQUEST: &str = "requests.create";
    pub const UPDATE_REQUEST: &str = "requests.update";
    pub const DELETE_REQUEST: &str = "requests.delete";
    pub const DUPLICATE_REQUEST: &str = "requests.duplicate";
    pub const SEARCH_REQUESTS: &str = "requests.search";
    pub const SEND_REQUEST: &str = "requests.send";
    pub const SEND_RAW: &str = "requests.send_raw";
    pub const LAST_RESPONSE: &str = "requests.last_response";

    pub const LIST_ENVIRONMENTS: &str = "environments.list";
    pub const GET_ENVIRONMENT: &str = "environments.get";
    pub const CREATE_ENVIRONMENT: &str = "environments.create";
    pub const UPDATE_ENVIRONMENT: &str = "environments.update";
    pub const DELETE_ENVIRONMENT: &str = "environments.delete";
    pub const ACTIVATE_ENVIRONMENT: &str = "environments.activate";
    pub const SET_VARIABLE: &str = "environments.set_variable";
    pub const DELETE_VARIABLE: &str = "environments.delete_variable";

    pub const LIST_HISTORY: &str = "history.list";
    pub const HISTORY_DETAIL: &str = "history.detail";
    pub const CLEAR_HISTORY: &str = "history.clear";
}
