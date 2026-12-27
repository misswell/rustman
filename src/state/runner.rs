/// Transient controls and live results for the collection Runner.
#[derive(Debug, Clone)]
pub struct RunnerState {
    pub collection_id: Option<String>,
    pub folder_id: Option<String>,
    pub request_id: Option<String>,
    pub starting: bool,
    pub result_page: usize,
    pub history_page: usize,
    pub environment_id: Option<String>,
    pub iterations: String,
    pub delay_ms: String,
    pub concurrency: String,
    pub stop_on_error: bool,
    /// The selected iteration file's display name. The path stays local to
    /// the picker task and never enters the saved session.
    pub data_file_name: Option<String>,
    /// Parsed rows are transient and are passed to the shared Runner for
    /// each started run.
    pub iteration_data: Vec<std::collections::HashMap<String, String>>,
    pub run_id: Option<String>,
    pub run: Option<rustman_service::RunState>,
    pub history: Vec<rustman_service::RunHistorySummary>,
    pub selected_history: Option<String>,
    pub history_detail: Option<rustman_service::RunState>,
    pub response_detail: Option<rustman_core::domain::history::HistoryEntry>,
    pub error: Option<String>,
}

impl RunnerState {
    pub fn busy(&self) -> bool {
        self.starting
            || self
                .run
                .as_ref()
                .map_or(self.run_id.is_some(), |run| run.status == "running")
    }
}

impl Default for RunnerState {
    fn default() -> Self {
        Self {
            collection_id: None,
            folder_id: None,
            request_id: None,
            starting: false,
            result_page: 0,
            history_page: 0,
            environment_id: None,
            iterations: "1".to_owned(),
            delay_ms: "0".to_owned(),
            concurrency: "1".to_owned(),
            stop_on_error: false,
            data_file_name: None,
            iteration_data: Vec::new(),
            run_id: None,
            run: None,
            history: Vec::new(),
            selected_history: None,
            history_detail: None,
            response_detail: None,
            error: None,
        }
    }
}
