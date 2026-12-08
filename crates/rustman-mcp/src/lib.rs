//! Rustman's MCP server: tools, resources and prompts over the shared
//! application service, reached directly or through the GUI's local IPC.

pub mod backend;
pub mod schema;
pub mod server;

pub use backend::{Backend, ToolError, resolve};
pub use server::RustmanServer;
