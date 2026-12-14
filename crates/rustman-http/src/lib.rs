//! Rustman's transport: [`ReqwestTransport`] sends resolved requests over
//! HTTP, decoding bodies itself so the wire headers and sizes survive, and
//! [`websocket`] drives WebSocket connections.

mod auth;
mod aws_sigv4;
mod client;
mod client_certificate;
mod cookies;
mod digest;
mod download;
mod error;
mod ntlm;
mod oauth1;
mod redirect;
mod request;
mod response;
mod sse;
mod transport;
mod upload;
pub mod websocket;

pub use client::{TlsOptions, TlsPin, build_client_with, try_build_client};
pub use client_certificate::{ClientCertificate, ClientCertificateConfigError};
pub(crate) use cookies::StrictCookieProvider;
pub use cookies::{
    CookieRecord, CookieWrite, CookieWriteError, CookieWriteOutcome, SharedCookieJar,
    clear_cookies, cookie_jar_json, cookie_records, cookie_records_for_url, delete_cookie,
    delete_cookies_for_url, new_shared_cookie_jar, upsert_cookie, upsert_structured_cookie,
};
pub use download::{DownloadProgress, ResponseDownload};
pub use rustman_core::jwt::{make_jwt, make_jwt_at};
pub use sse::{
    DEFAULT_MAX_EVENT_BYTES, DEFAULT_MAX_EVENTS, DEFAULT_MAX_LINE_BYTES, DEFAULT_MAX_STREAM_BYTES,
    SseEvent, SseOptions, SseUpdate,
};
pub use transport::ReqwestTransport;
pub use upload::{RequestUpload, UploadProgress};
