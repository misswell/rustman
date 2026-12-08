//! The MCP side of the socket.

use std::path::Path;

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::auth::read_token;
use crate::endpoint::Endpoint;
use crate::framing::{FrameError, read_frame, write_frame};
use crate::protocol::{Frame, Hello, PROTOCOL_VERSION, Request, Response, RpcError, Welcome};

/// Anything the client can talk over.
pub(crate) trait Transport: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Transport for T {}

/// Why a call couldn't be made or returned an error.
#[derive(Debug, thiserror::Error)]
pub enum IpcError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol: {0}")]
    Frame(#[from] FrameError),
    #[error("{message}")]
    Rejected { code: String, message: String },
    #[error("protocol: {0}")]
    Protocol(String),
}

impl IpcError {
    pub fn code(&self) -> &str {
        match self {
            Self::Rejected { code, .. } => code,
            Self::Io(_) => "io",
            Self::Frame(_) => "protocol",
            Self::Protocol(_) => "protocol",
        }
    }
}

impl From<RpcError> for IpcError {
    fn from(error: RpcError) -> Self {
        Self::Rejected {
            code: error.code,
            message: error.message,
        }
    }
}

pub struct Client {
    stream: Box<dyn Transport>,
    revision: u64,
    next_id: u64,
}

impl Client {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Connects with the token in `endpoint`'s data directory.
    pub async fn connect(endpoint: &Endpoint, client_name: &str) -> Result<Self, IpcError> {
        let token = read_token(endpoint.data_dir())?;
        Self::connect_with_token(endpoint, client_name, &token).await
    }

    /// Connects with an explicit token, for tests and for a client that got
    /// it from the GUI.
    pub async fn connect_with_token(
        endpoint: &Endpoint,
        client_name: &str,
        token: &str,
    ) -> Result<Self, IpcError> {
        #[cfg(unix)]
        let stream: Box<dyn Transport> =
            Box::new(tokio::net::UnixStream::connect(endpoint.path()).await?);
        #[cfg(windows)]
        let stream: Box<dyn Transport> = Box::new(
            tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint.pipe_name())?,
        );
        let mut client = Self {
            stream,
            revision: 0,
            next_id: 1,
        };
        write_frame(
            &mut client.stream,
            &Frame::Hello(Hello {
                protocol: PROTOCOL_VERSION,
                token: token.to_owned(),
                client: client_name.to_owned(),
            }),
        )
        .await?;
        match read_frame::<_, Frame>(&mut client.stream).await? {
            Frame::Welcome(Welcome { revision, .. }) => {
                client.revision = revision;
                Ok(client)
            }
            Frame::Rejected(error) => Err(error.into()),
            other => Err(IpcError::Protocol(format!(
                "expected welcome, got {}",
                frame_name(&other)
            ))),
        }
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, IpcError> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        write_frame(
            &mut self.stream,
            &Frame::Request(Request {
                id,
                method: method.to_owned(),
                params,
            }),
        )
        .await?;
        match read_frame::<_, Frame>(&mut self.stream).await? {
            Frame::Response(Response {
                id: got,
                ok: true,
                result,
                ..
            }) if got == id => Ok(result.unwrap_or(Value::Null)),
            Frame::Response(Response {
                id: got,
                ok: false,
                error,
                ..
            }) if got == id => Err(error
                .unwrap_or_else(|| RpcError::new("unknown_error", "the call failed"))
                .into()),
            Frame::Rejected(error) => Err(error.into()),
            other => Err(IpcError::Protocol(format!(
                "expected response {id}, got {}",
                frame_name(&other)
            ))),
        }
    }

    /// A cheap readiness check for backend selection.
    pub async fn ping(&mut self) -> Result<(), IpcError> {
        self.call(crate::protocol::methods::PING, Value::Null)
            .await
            .map(|_| ())
    }
}

fn frame_name(frame: &Frame) -> &'static str {
    match frame {
        Frame::Hello(_) => "hello",
        Frame::Welcome(_) => "welcome",
        Frame::Request(_) => "request",
        Frame::Response(_) => "response",
        Frame::Rejected(_) => "rejected",
    }
}

/// The token file is private; the connection is only as strong as that file
/// plus the socket's permissions.
pub fn token_from(data_dir: &Path) -> std::io::Result<String> {
    read_token(data_dir)
}
