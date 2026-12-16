//! Ephemeral, bounded SSE events for one request tab.

use std::collections::VecDeque;

use rustman_http::{SseEvent, SseUpdate};

pub const MAX_EVENTS: usize = 4_096;
pub const MAX_RAW_BYTES: usize = 8 * 1024 * 1024;

/// Which SSE panel tab the user is looking at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    Events,
    Raw,
    Headers,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Inactive,
    Connecting,
    Connected {
        status: u16,
        content_type: String,
    },
    Receiving {
        status: u16,
        content_type: String,
        events: usize,
    },
    Truncated {
        status: u16,
        content_type: String,
        events: usize,
    },
    Completed {
        events: usize,
        truncated: bool,
    },
    Unsupported {
        content_type: String,
    },
    Failed(String),
    Cancelled,
}

#[derive(Default)]
pub struct SseState {
    pub status: Status,
    events: VecDeque<SseEvent>,
    headers: Vec<(String, String)>,
    raw_bytes: usize,
    pub dropped_events: usize,
}

impl SseState {
    pub fn begin(&mut self) {
        *self = Self {
            status: Status::Connecting,
            ..Self::default()
        };
    }

    pub fn update(&mut self, update: SseUpdate) {
        match update {
            SseUpdate::Connected {
                status,
                content_type,
                headers,
            } => {
                self.headers = headers;
                self.status = Status::Connected {
                    status,
                    content_type,
                };
            }
            SseUpdate::Event(event) => {
                let (status, content_type) = self.connection_details();
                let previously_truncated = matches!(self.status, Status::Truncated { .. });
                self.push(event);
                self.status = if previously_truncated || self.dropped_events > 0 {
                    Status::Truncated {
                        status,
                        content_type,
                        events: self.events.len(),
                    }
                } else {
                    Status::Receiving {
                        status,
                        content_type,
                        events: self.events.len(),
                    }
                };
            }
            SseUpdate::Truncated => {
                let (status, content_type) = self.connection_details();
                self.status = Status::Truncated {
                    status,
                    content_type,
                    events: self.events.len(),
                };
            }
            SseUpdate::Ended { events, truncated } => {
                self.status = Status::Completed {
                    events,
                    truncated: truncated || self.dropped_events > 0,
                };
            }
            SseUpdate::Unsupported { content_type } => {
                if matches!(self.status, Status::Connecting) {
                    self.status = Status::Unsupported { content_type };
                }
            }
        }
    }

    pub fn fail(&mut self, message: String) {
        self.status = Status::Failed(message);
    }

    pub fn cancel(&mut self) {
        if self.is_active() {
            self.status = Status::Cancelled;
        }
    }

    fn push(&mut self, event: SseEvent) {
        self.raw_bytes = self.raw_bytes.saturating_add(event.raw.len());
        self.events.push_back(event);
        while self.events.len() > MAX_EVENTS || self.raw_bytes > MAX_RAW_BYTES {
            let Some(old) = self.events.pop_front() else {
                break;
            };
            self.raw_bytes = self.raw_bytes.saturating_sub(old.raw.len());
            self.dropped_events = self.dropped_events.saturating_add(1);
        }
    }

    pub fn events(&self) -> impl DoubleEndedIterator<Item = &SseEvent> {
        self.events.iter()
    }

    /// Response headers received with the stream, in wire order.
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    pub fn raw(&self) -> String {
        let capacity = self.raw_bytes.min(MAX_RAW_BYTES);
        let mut raw = String::with_capacity(capacity);
        for event in &self.events {
            raw.push_str(&event.raw);
            if !event.raw.ends_with("\n\n") {
                raw.push('\n');
            }
        }
        raw
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self.status,
            Status::Connecting
                | Status::Connected { .. }
                | Status::Receiving { .. }
                | Status::Truncated { .. }
        )
    }

    /// The stream panel owns the response pane only after a stream has been
    /// accepted or explicitly stopped. `Connecting` is the generic
    /// pre-response state and must not replace the normal request spinner.
    pub fn shows_panel(&self) -> bool {
        matches!(
            self.status,
            Status::Connected { .. }
                | Status::Receiving { .. }
                | Status::Truncated { .. }
                | Status::Completed { .. }
                | Status::Cancelled
        )
    }

    fn connection_details(&self) -> (u16, String) {
        match &self.status {
            Status::Connected {
                status,
                content_type,
            }
            | Status::Receiving {
                status,
                content_type,
                ..
            }
            | Status::Truncated {
                status,
                content_type,
                ..
            } => (*status, content_type.clone()),
            _ => (0, String::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(number: usize) -> SseEvent {
        SseEvent {
            event: None,
            data: number.to_string(),
            id: None,
            retry: None,
            comments: Vec::new(),
            raw: format!("data: {number}\n\n"),
            received_at_ms: 0,
            truncated: false,
        }
    }

    #[test]
    fn accepted_events_and_end_status_are_bounded() {
        let mut state = SseState::default();
        state.update(SseUpdate::Connected {
            status: 200,
            content_type: "text/event-stream".into(),
            headers: vec![("x-trace".into(), "abc".into())],
        });
        assert_eq!(
            state.status,
            Status::Connected {
                status: 200,
                content_type: "text/event-stream".into()
            }
        );
        assert_eq!(state.headers(), [("x-trace".to_owned(), "abc".to_owned())]);
        for number in 0..MAX_EVENTS + 2 {
            state.update(SseUpdate::Event(event(number)));
        }
        assert!(matches!(state.status, Status::Truncated { .. }));
        assert!(
            state.is_active(),
            "cache truncation must not end the stream"
        );
        state.update(SseUpdate::Ended {
            events: MAX_EVENTS + 2,
            truncated: false,
        });
        assert_eq!(state.events().count(), MAX_EVENTS);
        assert_eq!(state.dropped_events, 2);
        assert_eq!(
            state.status,
            Status::Completed {
                events: MAX_EVENTS + 2,
                truncated: true
            }
        );
        assert!(state.raw().contains(&format!("data: {MAX_EVENTS}\n\n")));
    }

    #[test]
    fn connecting_and_failed_do_not_own_the_response_pane() {
        let mut state = SseState::default();
        state.begin();
        assert_eq!(state.status, Status::Connecting);
        assert!(!state.shows_panel());
        state.update(SseUpdate::Connected {
            status: 200,
            content_type: "text/event-stream".into(),
            headers: Vec::new(),
        });
        assert!(state.shows_panel());
        state.fail("connection refused".into());
        assert!(!state.shows_panel());
    }
}
