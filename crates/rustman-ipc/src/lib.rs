//! Rustman's local IPC: authenticated, length-prefixed JSON over a Unix
//! socket or a Windows named pipe.

mod auth;
mod client;
mod endpoint;
mod framing;
mod protocol;
mod server;

pub use auth::{constant_time_eq, load_or_create_token, read_token, token_path};
pub use client::{Client, IpcError, token_from};
pub use endpoint::Endpoint;
pub use framing::{FrameError, MAX_FRAME};
pub use protocol::{Frame, Hello, PROTOCOL_VERSION, Request, Response, RpcError, Welcome, methods};
pub use server::{Handler, serve, serve_when_ready};
