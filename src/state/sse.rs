//! Ephemeral, bounded SSE events for one request tab.

use std::collections::VecDeque;

use rustman_http::{SseEvent, SseUpdate};

pub const MAX_EVENTS: usize = 4_096;
pub const MAX_RAW_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Inactive,
    Connecting,
    Open {
        status: u16,
        content_type: String,
    },
    Ended {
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
            } => {
                self.status = Status::Open {
                    status,
                    content_type,
                }
            }
            SseUpdate::Event(event) => self.push(event),
            SseUpdate::Ended { events, truncated } => {
                self.status = Status::Ended {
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
            Status::Connecting | Status::Open { .. } | Status::Ended { .. }
        )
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
        });
        for number in 0..MAX_EVENTS + 2 {
            state.update(SseUpdate::Event(event(number)));
        }
        state.update(SseUpdate::Ended {
            events: MAX_EVENTS + 2,
            truncated: false,
        });
        assert_eq!(state.events().count(), MAX_EVENTS);
        assert_eq!(state.dropped_events, 2);
        assert_eq!(
            state.status,
            Status::Ended {
                events: MAX_EVENTS + 2,
                truncated: true
            }
        );
        assert!(state.raw().contains(&format!("data: {MAX_EVENTS}\n\n")));
    }
}
