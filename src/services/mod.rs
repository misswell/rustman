//! The app's services. Most now live in workspace crates; the re-exports keep
//! the `crate::services::*` paths stable.

pub mod contract;
pub mod files;
pub mod format;
pub mod source;
pub mod spreadsheet;

pub use rustman_formats::{curl, import};
pub use rustman_git::{repos, vcs};
pub use rustman_http::websocket;
#[cfg(feature = "self-update")]
pub use rustman_update as update;

pub mod http {
    pub use rustman_http::*;

    /// A completed service send, tagged with the tab that started it.
    #[derive(Debug, Clone)]
    pub struct HttpResult {
        pub tab_id: String,
        pub outcome: rustman_service::SendOutcome,
    }

    #[cfg(test)]
    impl HttpResult {
        pub(crate) fn from_test_parts(
            tab_id: String,
            request: crate::domain::model::Request,
            environment: Option<crate::domain::environment::AppEnvironment>,
            response: crate::domain::response::HttpResponse,
        ) -> Self {
            let request = crate::domain::collection::SavedRequest::from(request);
            let request_id = request.id.clone();
            let url = request.url.clone();
            Self {
                tab_id,
                outcome: rustman_service::SendOutcome {
                    request_id,
                    url,
                    request,
                    environment,
                    globals: rustman_core::variables::Variables::default(),
                    response,
                    tests: Vec::new(),
                    logs: Vec::new(),
                    warnings: Vec::new(),
                    script_error: None,
                    variable_issues: Vec::new(),
                    history: None,
                    history_id: None,
                },
            }
        }
    }
}

pub mod storage {
    pub use rustman_store::*;

    use crate::state::session::AppSession;

    pub fn load_session(conn: &Connection) -> Result<Option<AppSession>, String> {
        rustman_store::load_session(conn)
    }
}
