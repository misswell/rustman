//! Bounded, pollable SSE sessions shared by the GUI, CLI and MCP.

use std::collections::HashMap;
use std::sync::PoisonError;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rustman_http::{SseEvent, SseOptions, SseUpdate};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::error::ServiceError;
use crate::policy::Action;
use crate::service::{Origin, RawRequest, SendRequestOptions, Service};

const MAX_RETAINED_SESSIONS: usize = 64;
const FINISHED_SESSION_TTL_MS: u64 = 10 * 60 * 1000;
const MAX_RETAINED_STREAM_BYTES: usize = 64 * 1024 * 1024;
const MAX_POLL_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct StreamStartOptions {
    pub environment_id: Option<String>,
    pub timeout: Option<Duration>,
    pub max_events: usize,
    pub max_event_bytes: usize,
    pub auto_reconnect: bool,
}

impl Default for StreamStartOptions {
    fn default() -> Self {
        Self {
            environment_id: None,
            timeout: None,
            max_events: rustman_http::DEFAULT_MAX_EVENTS,
            max_event_bytes: rustman_http::DEFAULT_MAX_EVENT_BYTES,
            auto_reconnect: false,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamedEvent {
    pub sequence: u64,
    #[serde(flatten)]
    pub event: SseEvent,
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamState {
    pub id: String,
    pub status: String,
    pub http_status: Option<u16>,
    pub content_type: Option<String>,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    pub events: Vec<StreamedEvent>,
    pub next_sequence: u64,
    pub truncated: bool,
    pub last_event_id: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StreamPoll {
    pub id: String,
    pub status: String,
    pub http_status: Option<u16>,
    pub content_type: Option<String>,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    pub truncated: bool,
    pub last_event_id: Option<String>,
    pub error: Option<String>,
    pub next_after: u64,
    pub events: Vec<StreamedEvent>,
}

#[derive(Debug, Default)]
pub(crate) struct StreamRegistry {
    pub(crate) sessions: std::sync::Mutex<HashMap<String, StreamSession>>,
    pub(crate) cancels: std::sync::Mutex<HashMap<String, CancellationToken>>,
}

#[derive(Debug)]
pub(crate) struct StreamSession {
    pub(crate) state: StreamState,
    pub(crate) max_events: usize,
    pub(crate) retained_bytes: usize,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

impl Service {
    #[allow(clippy::too_many_lines)]
    pub fn start_stream(
        &self,
        raw: RawRequest,
        options: SendRequestOptions,
        stream: StreamStartOptions,
    ) -> Result<StreamState, ServiceError> {
        self.authorize(Action::Send, false)?;
        if raw.url.trim().is_empty() {
            return Err(ServiceError::Invalid("the request has no URL".to_owned()));
        }
        if stream.auto_reconnect
            && (!matches!(raw.method, rustman_core::domain::request::HttpMethod::Get)
                || !raw.body.is_empty())
        {
            return Err(ServiceError::Invalid(
                "automatic SSE reconnect only supports bodyless GET requests with Last-Event-ID replay"
                    .to_owned(),
            ));
        }
        let handle = tokio::runtime::Handle::try_current().map_err(|_| {
            ServiceError::Invalid("no async runtime is running to open an SSE stream".to_owned())
        })?;
        let id = format!("stream-{}", uuid::Uuid::new_v4());
        let max_events = stream.max_events.clamp(1, rustman_http::DEFAULT_MAX_EVENTS);
        let cancel = CancellationToken::new();
        let state = StreamState {
            id: id.clone(),
            status: "running".to_owned(),
            http_status: None,
            content_type: None,
            started_at_ms: now_ms(),
            finished_at_ms: None,
            events: Vec::new(),
            next_sequence: 1,
            truncated: false,
            last_event_id: None,
            error: None,
        };
        self.prune_streams();
        let mut sessions = self
            .inner
            .streams
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if sessions.len() >= MAX_RETAINED_SESSIONS {
            return Err(ServiceError::Invalid(format!(
                "the limit of {MAX_RETAINED_SESSIONS} retained SSE streams has been reached"
            )));
        }
        sessions.insert(
            id.clone(),
            StreamSession {
                state: state.clone(),
                max_events,
                retained_bytes: 0,
            },
        );
        drop(sessions);
        self.inner
            .streams
            .cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id.clone(), cancel.clone());

        let service = self.clone();
        let update_service = self.clone();
        let update_id = id.clone();
        let mut send_options = options;
        send_options.environment_id = stream.environment_id;
        send_options.timeout = stream.timeout;
        send_options.record_history = false;
        send_options.include_secrets = false;
        let observe = SseOptions::new(move |update| {
            update_service.record_stream_update(&update_id, update);
        })
        .with_limits(
            max_events,
            stream
                .max_event_bytes
                .clamp(1, rustman_http::DEFAULT_MAX_EVENT_BYTES),
        );
        send_options.sse = Some(observe);
        let auto_reconnect = stream.auto_reconnect;
        handle.spawn(async move {
            let mut request = raw;
            let mut attempts = 0_u8;
            loop {
                let result = service
                    .send_raw(
                        request.clone(),
                        send_options.clone(),
                        cancel.clone(),
                        Origin::Mcp,
                    )
                    .await;
                let retry = auto_reconnect
                    && !cancel.is_cancelled()
                    && attempts < 1
                    && match result.as_ref() {
                        Err(_) => true,
                        Ok(outcome) => outcome.response.error.is_some(),
                    };
                if !retry {
                    service.finish_stream_task(&id, result, cancel.is_cancelled());
                    break;
                }
                attempts = attempts.saturating_add(1);
                service.mark_stream_reconnecting(&id);
                if let Some(last_event_id) = service.stream_last_event_id(&id) {
                    request
                        .headers
                        .retain(|header| !header.key.eq_ignore_ascii_case("last-event-id"));
                    request
                        .headers
                        .push(rustman_core::domain::request::KeyValue {
                            id: uuid::Uuid::new_v4().to_string(),
                            key: "Last-Event-ID".to_owned(),
                            value: last_event_id,
                            enabled: true,
                        });
                }
                tokio::select! {
                    () = cancel.cancelled() => {
                        service.finish_stream_task(&id, result, true);
                        break;
                    }
                    () = tokio::time::sleep(Duration::from_millis(500)) => {}
                }
            }
        });
        Ok(state)
    }

    pub fn poll_stream(
        &self,
        id: &str,
        after: u64,
        limit: usize,
    ) -> Result<StreamPoll, ServiceError> {
        let sessions = self
            .inner
            .streams
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let session = sessions.get(id).ok_or_else(|| ServiceError::NotFound {
            kind: "stream",
            id: id.to_owned(),
        })?;
        let limit = limit.clamp(1, 1_000);
        let mut events = Vec::new();
        let mut bytes = 0_usize;
        for event in session
            .state
            .events
            .iter()
            .filter(|event| event.sequence > after)
            .take(limit)
        {
            let event_bytes = event.event.stored_bytes();
            if bytes.saturating_add(event_bytes) > MAX_POLL_BYTES {
                break;
            }
            bytes = bytes.saturating_add(event_bytes);
            events.push(event.clone());
        }
        let next_after = events.last().map_or(after, |event| event.sequence);
        Ok(StreamPoll {
            id: session.state.id.clone(),
            status: session.state.status.clone(),
            http_status: session.state.http_status,
            content_type: session.state.content_type.clone(),
            started_at_ms: session.state.started_at_ms,
            finished_at_ms: session.state.finished_at_ms,
            truncated: session.state.truncated,
            last_event_id: session.state.last_event_id.clone(),
            error: session.state.error.clone(),
            next_after,
            events,
        })
    }

    pub fn cancel_stream(&self, id: &str) -> Result<StreamState, ServiceError> {
        let state = self
            .inner
            .streams
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .map(|session| session.state.clone())
            .ok_or_else(|| ServiceError::NotFound {
                kind: "stream",
                id: id.to_owned(),
            })?;
        if matches!(
            state.status.as_str(),
            "running" | "disconnected" | "reconnecting"
        ) && let Some(cancel) = self
            .inner
            .streams
            .cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
        {
            cancel.cancel();
            if let Some(session) = self
                .inner
                .streams
                .sessions
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_mut(id)
            {
                "cancelling".clone_into(&mut session.state.status);
                return Ok(session.state.clone());
            }
        }
        Ok(state)
    }

    fn record_stream_update(&self, id: &str, update: SseUpdate) {
        let mut sessions = self
            .inner
            .streams
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let retained_elsewhere = sessions
            .iter()
            .filter(|(session_id, _)| session_id.as_str() != id)
            .map(|(_, session)| session.retained_bytes)
            .sum::<usize>();
        let Some(session) = sessions.get_mut(id) else {
            return;
        };
        match update {
            SseUpdate::Connected {
                status,
                content_type,
                ..
            } => {
                "running".clone_into(&mut session.state.status);
                session.state.http_status = Some(status);
                session.state.content_type = Some(content_type);
            }
            SseUpdate::Event(event) => {
                if event.id.is_some() && event.id == session.state.last_event_id {
                    return;
                }
                session.state.last_event_id.clone_from(&event.id);
                let event_bytes = event.stored_bytes();
                if session.state.events.len() < session.max_events
                    && retained_elsewhere
                        .saturating_add(session.retained_bytes)
                        .saturating_add(event_bytes)
                        <= MAX_RETAINED_STREAM_BYTES
                {
                    let sequence = session.state.next_sequence;
                    session.state.next_sequence = sequence.saturating_add(1);
                    session.retained_bytes = session.retained_bytes.saturating_add(event_bytes);
                    session.state.events.push(StreamedEvent { sequence, event });
                } else {
                    session.state.truncated = true;
                }
            }
            SseUpdate::Truncated => session.state.truncated = true,
            SseUpdate::Ended { .. } => {
                "completed".clone_into(&mut session.state.status);
                session.state.finished_at_ms = Some(now_ms());
            }
            SseUpdate::Unsupported { content_type } => {
                "unsupported".clone_into(&mut session.state.status);
                session.state.content_type = Some(content_type);
                session.state.error = Some("the response is not an event stream".to_owned());
                session.state.finished_at_ms = Some(now_ms());
            }
        }
    }

    fn mark_stream_reconnecting(&self, id: &str) {
        if let Some(session) = self
            .inner
            .streams
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(id)
        {
            "reconnecting".clone_into(&mut session.state.status);
        }
    }

    fn stream_last_event_id(&self, id: &str) -> Option<String> {
        self.inner
            .streams
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .and_then(|session| session.state.last_event_id.clone())
    }

    fn finish_stream_task(
        &self,
        id: &str,
        result: Result<crate::SendOutcome, ServiceError>,
        cancelled: bool,
    ) {
        self.inner
            .streams
            .cancels
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(id);
        let mut sessions = self
            .inner
            .streams
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(session) = sessions.get_mut(id) else {
            return;
        };
        match result {
            _ if cancelled => {
                "cancelled".clone_into(&mut session.state.status);
            }
            Ok(outcome) => {
                if matches!(
                    session.state.status.as_str(),
                    "running" | "reconnecting" | "completed"
                ) {
                    session.state.status = if outcome.response.error.is_some() {
                        "disconnected".to_owned()
                    } else {
                        "completed".to_owned()
                    };
                }
                if let Some(error) = outcome.response.error {
                    session.state.error = Some(error);
                }
            }
            Err(error) => {
                "failed".clone_into(&mut session.state.status);
                session.state.error = Some(error.to_string());
            }
        }
        session.state.finished_at_ms.get_or_insert_with(now_ms);
    }

    fn prune_streams(&self) {
        let now = now_ms();
        let mut sessions = self
            .inner
            .streams
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        sessions.retain(|_, session| {
            session.state.status == "running"
                || session
                    .state
                    .finished_at_ms
                    .is_none_or(|finished| now.saturating_sub(finished) <= FINISHED_SESSION_TTL_MS)
        });
        if sessions.len() >= MAX_RETAINED_SESSIONS {
            let finished = sessions
                .iter()
                .filter(|(_, session)| session.state.status != "running")
                .map(|(id, _)| id.clone())
                .collect::<Vec<_>>();
            let remove_count = sessions.len() - MAX_RETAINED_SESSIONS + 1;
            for id in finished.into_iter().take(remove_count) {
                sessions.remove(&id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::PoisonError;

    fn session(id: &str, status: &str, finished_at_ms: Option<u64>) -> StreamSession {
        StreamSession {
            state: StreamState {
                id: id.to_owned(),
                status: status.to_owned(),
                http_status: None,
                content_type: None,
                started_at_ms: 1,
                finished_at_ms,
                events: Vec::new(),
                next_sequence: 1,
                truncated: false,
                last_event_id: None,
                error: None,
            },
            max_events: 1,
            retained_bytes: 0,
        }
    }

    #[tokio::test]
    async fn active_streams_are_capped_and_finished_streams_make_room() {
        let service = Service::in_memory(crate::ServiceSettings::default()).unwrap();
        {
            let mut sessions = service
                .inner
                .streams
                .sessions
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            sessions.clear();
            for index in 0..MAX_RETAINED_SESSIONS {
                sessions.insert(
                    format!("active-{index}"),
                    session(&format!("active-{index}"), "running", None),
                );
            }
        }
        let error = service
            .start_stream(
                RawRequest {
                    method: rustman_core::domain::request::HttpMethod::Get,
                    url: "http://127.0.0.1:9/events".to_owned(),
                    ..RawRequest::default()
                },
                SendRequestOptions::default(),
                StreamStartOptions::default(),
            )
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&MAX_RETAINED_SESSIONS.to_string())
        );

        {
            let mut sessions = service
                .inner
                .streams
                .sessions
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            sessions.clear();
            for index in 0..MAX_RETAINED_SESSIONS {
                sessions.insert(
                    format!("finished-{index}"),
                    session(&format!("finished-{index}"), "completed", Some(now_ms())),
                );
            }
        }
        service.prune_streams();
        let sessions = service
            .inner
            .streams
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        assert_eq!(sessions.len(), MAX_RETAINED_SESSIONS - 1);
    }

    #[test]
    fn aggregate_retained_budget_caps_all_64_sessions() {
        let service = Service::in_memory(crate::ServiceSettings::default()).unwrap();
        let per_other_session = MAX_RETAINED_STREAM_BYTES / (MAX_RETAINED_SESSIONS - 1);
        {
            let mut sessions = service
                .inner
                .streams
                .sessions
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for index in 0..(MAX_RETAINED_SESSIONS - 1) {
                let id = format!("other-{index}");
                let mut other = session(&id, "running", None);
                other.retained_bytes = per_other_session;
                sessions.insert(id, other);
            }
            sessions.insert("target".to_owned(), session("target", "running", None));
        }
        assert!(per_other_session.saturating_mul(MAX_RETAINED_SESSIONS - 1) > 0);
        service.record_stream_update(
            "target",
            SseUpdate::Event(SseEvent {
                event: None,
                data: "x".to_owned(),
                id: None,
                retry: None,
                comments: Vec::new(),
                raw: "data: x\n\n".to_owned(),
                received_at_ms: 0,
                truncated: false,
            }),
        );
        let sessions = service
            .inner
            .streams
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let target = sessions.get("target").unwrap();
        assert!(target.state.events.is_empty());
        assert!(target.state.truncated);
        let retained = sessions
            .values()
            .map(|session| session.retained_bytes)
            .sum::<usize>();
        assert!(retained <= MAX_RETAINED_STREAM_BYTES);
    }
}
