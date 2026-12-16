//! Incremental `text/event-stream` parsing. The parser emits complete
//! events while bytes are still arriving; it never waits for the response
//! to close.

use std::fmt;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use rustman_core::text::head_capped;
use serde::Serialize;

use crate::error::SendError;

pub const DEFAULT_MAX_EVENTS: usize = 4_096;
pub const DEFAULT_MAX_EVENT_BYTES: usize = 1024 * 1024;
pub const DEFAULT_MAX_LINE_BYTES: usize = 256 * 1024;
pub const DEFAULT_MAX_STREAM_BYTES: usize = 8 * 1024 * 1024;
const EVENT_RECORD_OVERHEAD: usize = 256;

/// A complete SSE event. `raw` includes comments and field lines exactly as
/// they arrived, which is what the raw view displays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
    pub id: Option<String>,
    pub retry: Option<u64>,
    pub comments: Vec<String>,
    pub raw: String,
    pub received_at_ms: u64,
    pub truncated: bool,
}

/// Connection and event progress delivered while the stream is open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum SseUpdate {
    Connected {
        status: u16,
        content_type: String,
        /// Response headers as received, in wire order.
        headers: Vec<(String, String)>,
    },
    Event(SseEvent),
    /// The bounded event cache stopped accepting events. The network stream
    /// remains open and continues to be consumed.
    Truncated,
    Ended {
        events: usize,
        truncated: bool,
    },
    Unsupported {
        content_type: String,
    },
}

#[derive(Clone)]
pub struct SseOptions {
    pub max_events: usize,
    pub max_event_bytes: usize,
    pub max_line_bytes: usize,
    pub max_stream_bytes: usize,
    redactions: Vec<String>,
    observe: Arc<dyn Fn(SseUpdate) + Send + Sync>,
}

impl fmt::Debug for SseOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SseOptions")
            .field("max_events", &self.max_events)
            .field("max_event_bytes", &self.max_event_bytes)
            .field("max_line_bytes", &self.max_line_bytes)
            .field("max_stream_bytes", &self.max_stream_bytes)
            .finish_non_exhaustive()
    }
}

impl SseOptions {
    pub fn new(observe: impl Fn(SseUpdate) + Send + Sync + 'static) -> Self {
        Self {
            max_events: DEFAULT_MAX_EVENTS,
            max_event_bytes: DEFAULT_MAX_EVENT_BYTES,
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_stream_bytes: DEFAULT_MAX_STREAM_BYTES,
            redactions: Vec::new(),
            observe: Arc::new(observe),
        }
    }

    pub fn with_limits(mut self, max_events: usize, max_event_bytes: usize) -> Self {
        self.max_events = max_events.clamp(1, DEFAULT_MAX_EVENTS);
        self.max_event_bytes = max_event_bytes.clamp(1, DEFAULT_MAX_EVENT_BYTES);
        self
    }

    pub fn with_stream_limit(mut self, max_stream_bytes: usize) -> Self {
        self.max_stream_bytes = max_stream_bytes.clamp(1, DEFAULT_MAX_STREAM_BYTES);
        self
    }

    pub fn with_redactions(mut self, redactions: Vec<String>) -> Self {
        self.redactions = redactions;
        self
    }

    fn emit(&self, mut update: SseUpdate) {
        redact_update(&mut update, &self.redactions);
        (self.observe)(update);
    }

    pub(crate) fn unsupported(&self, content_type: String) {
        self.emit(SseUpdate::Unsupported { content_type });
    }
}

pub(crate) struct SseReader {
    options: SseOptions,
    pending: Vec<u8>,
    pending_cr: bool,
    line_overflowed: bool,
    raw: String,
    field_bytes: usize,
    data: String,
    data_lines: usize,
    event: Option<String>,
    id: Option<String>,
    retry: Option<u64>,
    comments: Vec<String>,
    comment_bytes: usize,
    has_fields: bool,
    truncated: bool,
    events: usize,
    emitted_bytes: usize,
    overflowed: bool,
    truncation_reported: bool,
}

impl SseReader {
    pub(crate) fn new(
        options: SseOptions,
        status: u16,
        content_type: String,
        headers: Vec<(String, String)>,
    ) -> Self {
        let mut options = options;
        options.max_events = options.max_events.clamp(1, DEFAULT_MAX_EVENTS);
        options.max_event_bytes = options.max_event_bytes.clamp(1, DEFAULT_MAX_EVENT_BYTES);
        options.max_line_bytes = options.max_line_bytes.min(DEFAULT_MAX_LINE_BYTES);
        options.max_stream_bytes = options.max_stream_bytes.clamp(1, DEFAULT_MAX_STREAM_BYTES);
        options.emit(SseUpdate::Connected {
            status,
            content_type,
            headers,
        });
        Self {
            options,
            pending: Vec::new(),
            pending_cr: false,
            line_overflowed: false,
            raw: String::new(),
            field_bytes: 0,
            data: String::new(),
            data_lines: 0,
            event: None,
            id: None,
            retry: None,
            comments: Vec::new(),
            comment_bytes: 0,
            has_fields: false,
            truncated: false,
            events: 0,
            emitted_bytes: 0,
            overflowed: false,
            truncation_reported: false,
        }
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<(), SendError> {
        for &byte in bytes {
            if self.pending_cr {
                self.pending_cr = false;
                self.complete_line()?;
                if byte == b'\n' {
                    continue;
                }
            }
            match byte {
                b'\r' => self.pending_cr = true,
                b'\n' => self.complete_line()?,
                _ if self.pending.len() < self.options.max_line_bytes => {
                    if self.pending.len() == self.pending.capacity() {
                        let target = self
                            .pending
                            .capacity()
                            .saturating_mul(2)
                            .max(8)
                            .min(self.options.max_line_bytes);
                        self.pending
                            .try_reserve_exact(target - self.pending.len())
                            .map_err(|_| SendError::SseMemory)?;
                    }
                    self.pending.push(byte);
                }
                _ => self.line_overflowed = true,
            }
        }
        Ok(())
    }

    pub(crate) fn finish(&mut self) -> Result<(), SendError> {
        if self.pending_cr {
            self.pending_cr = false;
            self.complete_line()?;
            self.line("")?;
        } else if !self.pending.is_empty() || self.line_overflowed {
            self.complete_line()?;
        }
        if self.has_fields {
            self.dispatch();
        }
        self.options.emit(SseUpdate::Ended {
            events: self.events,
            truncated: self.truncated || self.overflowed,
        });
        Ok(())
    }

    fn complete_line(&mut self) -> Result<(), SendError> {
        let mut bytes = std::mem::take(&mut self.pending);
        if self.line_overflowed {
            // A truncated UTF-8 character must not become a replacement character.
            let mut offset = 0;
            while let Err(error) = std::str::from_utf8(&bytes[offset..]) {
                offset += error.valid_up_to();
                if let Some(len) = error.error_len() {
                    offset += len;
                } else {
                    bytes.truncate(offset);
                    break;
                }
            }
            self.truncated = true;
        }
        let result = if self.line_overflowed && bytes.is_empty() {
            // A zero-byte limit must not turn a nonempty line into a delimiter.
            self.has_fields = true;
            Ok(())
        } else {
            self.line(&String::from_utf8_lossy(&bytes))
        };
        bytes.clear();
        self.pending = bytes;
        self.line_overflowed = false;
        result
    }

    fn line(&mut self, line: &str) -> Result<(), SendError> {
        self.append_raw_line(line);
        if line.is_empty() {
            if self.has_fields {
                self.dispatch();
            }
            return Ok(());
        }
        self.has_fields = true;
        if let Some(comment) = line.strip_prefix(':') {
            let comment = comment.strip_prefix(' ').unwrap_or(comment).to_owned();
            if self.comments.len() < 64 {
                let remaining = self.field_budget().saturating_sub(self.field_bytes);
                let kept = head_capped(&comment, remaining);
                self.comment_bytes = self.comment_bytes.saturating_add(kept.len());
                self.field_bytes = self.field_bytes.saturating_add(kept.len());
                self.comments.push(kept.to_owned());
                if kept.len() != comment.len() {
                    self.truncated = true;
                }
            } else {
                self.truncated = true;
            }
            return Ok(());
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => self.append_data_line(value),
            "event" if !value.contains('\0') => {
                let previous = self.event.as_ref().map_or(0, String::len);
                let available = self
                    .field_budget()
                    .saturating_sub(self.field_bytes.saturating_sub(previous));
                let kept = head_capped(value, available);
                if kept.len() != value.len() {
                    self.truncated = true;
                }
                self.field_bytes = self
                    .field_bytes
                    .saturating_sub(previous)
                    .saturating_add(kept.len());
                self.event = Some(kept.to_owned());
            }
            "id" if !value.contains('\0') => {
                let previous = self.id.as_ref().map_or(0, String::len);
                let available = self
                    .field_budget()
                    .saturating_sub(self.field_bytes.saturating_sub(previous));
                let kept = head_capped(value, available);
                if kept.len() != value.len() {
                    self.truncated = true;
                }
                self.field_bytes = self
                    .field_bytes
                    .saturating_sub(previous)
                    .saturating_add(kept.len());
                self.id = Some(kept.to_owned());
            }
            "retry" => {
                self.retry = value.parse().ok();
            }
            // Unknown fields are part of the raw event and otherwise ignored.
            _ => {}
        }
        Ok(())
    }

    fn dispatch(&mut self) {
        self.events = self.events.saturating_add(1);
        let event = SseEvent {
            event: self.event.take(),
            data: std::mem::take(&mut self.data),
            id: self.id.clone(),
            retry: self.retry,
            comments: self.comments.split_off(0),
            raw: std::mem::take(&mut self.raw),
            received_at_ms: now_ms(),
            truncated: self.truncated,
        };
        debug_assert!(
            event.stored_bytes().saturating_sub(EVENT_RECORD_OVERHEAD)
                <= self.options.max_event_bytes,
            "event construction exceeded its memory budget"
        );
        self.data_lines = 0;
        self.field_bytes = 0;
        self.comment_bytes = 0;
        self.has_fields = false;
        self.truncated = false;
        let event_bytes = event.stored_bytes();
        if self.events <= self.options.max_events
            && self
                .emitted_bytes
                .checked_add(event_bytes)
                .is_some_and(|bytes| bytes <= self.options.max_stream_bytes)
        {
            self.emitted_bytes = self.emitted_bytes.saturating_add(event_bytes);
            self.options.emit(SseUpdate::Event(event));
        } else {
            self.overflowed = true;
            if !self.truncation_reported {
                self.truncation_reported = true;
                self.options.emit(SseUpdate::Truncated);
            }
        }
    }

    fn append_raw_line(&mut self, line: &str) {
        let cap = self.options.max_event_bytes / 2;
        let remaining = cap.saturating_sub(self.raw.len());
        if remaining > line.len() {
            self.raw.push_str(line);
            self.raw.push('\n');
            return;
        }
        let prefix = head_capped(line, remaining);
        self.raw.push_str(prefix);
        if self.raw.len() < cap {
            self.raw.push('\n');
        }
        self.truncated = true;
    }

    fn append_data_line(&mut self, value: &str) {
        let cap = self
            .options
            .max_event_bytes
            .saturating_sub(self.options.max_event_bytes / 2);
        if self.data_lines > 0 {
            if self.field_bytes >= cap {
                self.truncated = true;
                self.data_lines = self.data_lines.saturating_add(1);
                return;
            }
            self.data.push('\n');
            self.field_bytes = self.field_bytes.saturating_add(1);
        }
        let remaining = cap.saturating_sub(self.field_bytes);
        let kept = head_capped(value, remaining);
        self.data.push_str(kept);
        self.field_bytes = self.field_bytes.saturating_add(kept.len());
        if kept.len() != value.len() {
            self.truncated = true;
        }
        self.data_lines = self.data_lines.saturating_add(1);
    }

    fn field_budget(&self) -> usize {
        self.options
            .max_event_bytes
            .saturating_sub(self.options.max_event_bytes / 2)
    }
}

impl SseEvent {
    #[must_use]
    pub fn stored_bytes(&self) -> usize {
        EVENT_RECORD_OVERHEAD
            .saturating_add(self.raw.len())
            .saturating_add(self.data.len())
            .saturating_add(self.event.as_ref().map_or(0, String::len))
            .saturating_add(self.id.as_ref().map_or(0, String::len))
            .saturating_add(self.comments.iter().map(String::len).sum::<usize>())
    }
}

fn redact_update(update: &mut SseUpdate, redactions: &[String]) {
    let mut values: Vec<_> = redactions.iter().map(String::as_str).collect();
    values.sort_by_key(|value| std::cmp::Reverse(value.len()));
    match update {
        SseUpdate::Connected { content_type, .. } | SseUpdate::Unsupported { content_type } => {
            redact_text(content_type, &values);
        }
        SseUpdate::Event(event) => {
            if let Some(value) = &mut event.event {
                redact_text(value, &values);
            }
            if let Some(value) = &mut event.id {
                redact_text(value, &values);
            }
            redact_text(&mut event.data, &values);
            redact_text(&mut event.raw, &values);
            for comment in &mut event.comments {
                redact_text(comment, &values);
            }
        }
        SseUpdate::Truncated | SseUpdate::Ended { .. } => {}
    }
}

fn redact_text(text: &mut String, redactions: &[&str]) {
    for value in redactions {
        if text.contains(value) {
            *text = text.replace(value, "***");
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    fn bounded_reader(limit: usize) -> (SseReader, Arc<Mutex<Vec<SseUpdate>>>) {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&updates);
        let mut options = SseOptions::new(move |update| sink.lock().unwrap().push(update));
        options.max_line_bytes = limit;
        (
            SseReader::new(options, 200, "text/event-stream".into(), Vec::new()),
            updates,
        )
    }

    fn assert_pending_bounded(reader: &SseReader, limit: usize) {
        assert!(reader.pending.len() <= limit);
        assert!(reader.pending.capacity() <= limit);
    }

    #[test]
    fn zero_line_limit_does_not_turn_data_into_a_blank_line() {
        let (mut reader, updates) = bounded_reader(0);
        reader.push(b"data: ignored\n\n").unwrap();
        assert_pending_bounded(&reader, 0);
        reader.finish().unwrap();
        let updates = updates.lock().unwrap();
        assert!(matches!(&updates[1], SseUpdate::Event(event) if event.truncated));
        assert!(matches!(
            updates.last(),
            Some(SseUpdate::Ended { events: 1, .. })
        ));
    }

    #[test]
    fn huge_single_chunk_and_unterminated_line_stay_bounded() {
        let (mut reader, updates) = bounded_reader(31);
        let mut chunk = b"data: ".to_vec();
        chunk.extend(std::iter::repeat_n(b'x', 2 * 1024 * 1024));
        reader.push(&chunk).unwrap();
        assert_pending_bounded(&reader, 31);
        assert_eq!(reader.pending.len(), 31);
        reader.push(b"\n\ndata: next\n\n").unwrap();
        assert_pending_bounded(&reader, 31);
        reader.finish().unwrap();
        let updates = updates.lock().unwrap();
        let SseUpdate::Event(first) = &updates[1] else {
            panic!("expected event")
        };
        assert_eq!(first.data, "x".repeat(25));
        assert!(first.truncated);
        let SseUpdate::Event(second) = &updates[2] else {
            panic!("expected event")
        };
        assert_eq!(second.data, "next");
        assert!(!second.truncated);
    }

    #[test]
    fn split_crlf_and_multiline_fields_preserve_semantics() {
        let (mut reader, updates) = bounded_reader(32);
        for chunk in [
            b"id: 7\r".as_slice(),
            b"\n: note\r",
            b"\nevent: message\r",
            b"\ndata: one\r",
            b"\ndata: two\r",
            b"\n\r",
            b"\n",
        ] {
            reader.push(chunk).unwrap();
            assert_pending_bounded(&reader, 32);
        }
        reader.finish().unwrap();
        let updates = updates.lock().unwrap();
        let SseUpdate::Event(event) = &updates[1] else {
            panic!("expected event")
        };
        assert_eq!(event.id.as_deref(), Some("7"));
        assert_eq!(event.event.as_deref(), Some("message"));
        assert_eq!(event.comments, ["note"]);
        assert_eq!(event.data, "one\ntwo");
        assert_eq!(
            event.raw,
            "id: 7\n: note\nevent: message\ndata: one\ndata: two\n\n"
        );
    }

    #[test]
    fn oversized_event_and_split_utf8_are_truncated_safely() {
        let (mut reader, updates) = bounded_reader(10);
        reader.push(b"event: ").unwrap();
        reader.push("ééé".as_bytes()).unwrap();
        assert_pending_bounded(&reader, 10);
        reader.push(b"\ndata: ").unwrap();
        let value = "ééé".as_bytes();
        reader.push(&value[..1]).unwrap();
        reader.push(&value[1..]).unwrap();
        assert_pending_bounded(&reader, 10);
        reader.push(b"\n\n").unwrap();
        reader.finish().unwrap();
        let updates = updates.lock().unwrap();
        let SseUpdate::Event(event) = &updates[1] else {
            panic!("expected event")
        };
        assert_eq!(event.event.as_deref(), Some("é"));
        assert_eq!(event.data, "éé");
        assert!(event.truncated);
        assert!(!event.raw.contains('\u{fffd}'));
    }

    #[test]
    fn events_are_emitted_across_split_chunks() {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&updates);
        let options = SseOptions::new(move |update| sink.lock().unwrap().push(update));
        let mut reader = SseReader::new(options, 200, "text/event-stream".into(), Vec::new());
        reader.push(b"id: 7\r\nevent: mess").unwrap();
        reader.push(b"age\r\ndata: hel").unwrap();
        assert!(updates.lock().unwrap().len() == 1);
        reader.push(b"lo\r\ndata: world\r\n\r\n").unwrap();
        reader.finish().unwrap();
        let updates = updates.lock().unwrap();
        let SseUpdate::Event(event) = &updates[1] else {
            panic!("expected one event");
        };
        assert_eq!(event.id.as_deref(), Some("7"));
        assert_eq!(event.event.as_deref(), Some("message"));
        assert_eq!(event.data, "hello\nworld");
        assert!(event.raw.contains("event: message"));
        assert!(matches!(
            updates.last(),
            Some(SseUpdate::Ended { events: 1, .. })
        ));
    }

    #[test]
    fn comments_retry_and_final_event_without_blank_line_are_kept() {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&updates);
        let mut reader = SseReader::new(
            SseOptions::new(move |update| sink.lock().unwrap().push(update)),
            200,
            "text/event-stream".into(),
            Vec::new(),
        );
        reader
            .push(b": keepalive\nretry: 1500\ndata: done")
            .unwrap();
        reader.finish().unwrap();
        let SseUpdate::Event(event) = &updates.lock().unwrap()[1] else {
            panic!("expected one event");
        };
        assert_eq!(event.comments, ["keepalive"]);
        assert_eq!(event.retry, Some(1500));
        assert_eq!(event.data, "done");
    }

    #[test]
    fn event_cache_and_large_fields_are_bounded() {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&updates);
        let mut reader = SseReader::new(
            SseOptions::new(move |update| sink.lock().unwrap().push(update)).with_limits(1, 16),
            200,
            "text/event-stream".into(),
            Vec::new(),
        );
        reader.push(b"data: 012345678901234567890\n\n").unwrap();
        reader.push(b"data: second\n\n").unwrap();
        reader.finish().unwrap();
        let updates = updates.lock().unwrap();
        let SseUpdate::Event(event) = &updates[1] else {
            panic!("expected first event");
        };
        assert_eq!(event.data.len(), 8);
        assert!(event.truncated);
        assert!(matches!(
            updates.last(),
            Some(SseUpdate::Ended {
                events: 2,
                truncated: true
            })
        ));
    }

    #[test]
    fn event_data_truncation_stays_on_a_utf8_boundary() {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&updates);
        let mut reader = SseReader::new(
            SseOptions::new(move |update| sink.lock().unwrap().push(update)).with_limits(1, 3),
            200,
            "text/event-stream".into(),
            Vec::new(),
        );
        reader.push("data: éé\n\n".as_bytes()).unwrap();
        reader.finish().unwrap();
        let updates = updates.lock().unwrap();
        let SseUpdate::Event(event) = &updates[1] else {
            panic!("expected one event");
        };
        assert_eq!(event.data, "é");
        assert!(event.truncated);
    }

    #[test]
    fn bare_carriage_returns_end_lines_and_events() {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&updates);
        let mut reader = SseReader::new(
            SseOptions::new(move |update| sink.lock().unwrap().push(update)),
            200,
            "text/event-stream".into(),
            Vec::new(),
        );
        reader.push(b"data: one\r\rdata: two\r\r").unwrap();
        reader.finish().unwrap();
        let updates = updates.lock().unwrap();
        let SseUpdate::Event(first) = &updates[1] else {
            panic!("expected the first event");
        };
        let SseUpdate::Event(second) = &updates[2] else {
            panic!("expected the second event");
        };
        assert_eq!(first.data, "one");
        assert_eq!(second.data, "two");
    }

    #[test]
    fn live_updates_use_the_same_secret_replacements_as_responses() {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&updates);
        let mut reader = SseReader::new(
            SseOptions::new(move |update| sink.lock().unwrap().push(update))
                .with_redactions(vec!["opaque-secret".into()]),
            200,
            "text/event-stream".into(),
            Vec::new(),
        );
        reader
            .push(b"event: opaque-secret\ndata: opaque-secret\n\n")
            .unwrap();
        reader.finish().unwrap();
        let SseUpdate::Event(event) = &updates.lock().unwrap()[1] else {
            panic!("expected one event");
        };
        assert_eq!(event.event.as_deref(), Some("***"));
        assert_eq!(event.data, "***");
        assert!(!event.raw.contains("opaque-secret"));
    }

    #[test]
    fn total_delivered_stream_bytes_are_bounded() {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&updates);
        let mut reader = SseReader::new(
            SseOptions::new(move |update| sink.lock().unwrap().push(update))
                .with_limits(100, 64)
                .with_stream_limit(32),
            200,
            "text/event-stream".into(),
            Vec::new(),
        );
        for _ in 0..4 {
            reader.push(b"data: 0123456789\n\n").unwrap();
        }
        reader.finish().unwrap();
        let updates = updates.lock().unwrap();
        assert!(matches!(
            updates.last(),
            Some(SseUpdate::Ended {
                events: 4,
                truncated: true
            })
        ));
        assert!(
            updates
                .iter()
                .filter(|update| matches!(update, SseUpdate::Event(_)))
                .count()
                < 4
        );
    }

    #[test]
    fn field_storage_is_bounded_before_dispatch_and_later_events_still_parse() {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&updates);
        let mut reader = SseReader::new(
            SseOptions::new(move |update| sink.lock().unwrap().push(update)).with_limits(8, 32),
            200,
            "text/event-stream".into(),
            Vec::new(),
        );
        reader
            .push(
                b": comment-comment-comment\n\
                  event: oversized-event-name\n\
                  id: oversized-event-id\n\
                  data: 0123456789\n\
                  data: abcdefghij\n\
                  data: klmnopqrst\n\n\
                  data: surviving-event\n\n",
            )
            .unwrap();
        reader.finish().unwrap();
        let updates = updates.lock().unwrap();
        let SseUpdate::Event(first) = &updates[1] else {
            panic!("expected the first event");
        };
        assert!(first.truncated);
        assert!(first.data.len() <= 32);
        assert!(first.event.as_deref().is_some_and(|value| {
            value.len() <= 32 && "oversized-event-name".starts_with(value)
        }));
        assert!(
            first.id.as_deref().is_some_and(|value| {
                value.len() <= 32 && "oversized-event-id".starts_with(value)
            })
        );
        assert!(first.raw.len() <= 32);
        assert!(
            first.stored_bytes().saturating_sub(EVENT_RECORD_OVERHEAD) <= 32,
            "constructed event exceeded its aggregate budget"
        );
        assert!(first.comments.iter().map(String::len).sum::<usize>() <= 32);
        let SseUpdate::Event(second) = &updates[2] else {
            panic!("the oversized event broke the next event");
        };
        assert_eq!(second.data, "surviving-event");
    }

    #[test]
    fn cache_overflow_is_reported_without_ending_the_reader() {
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&updates);
        let mut reader = SseReader::new(
            SseOptions::new(move |update| sink.lock().unwrap().push(update))
                .with_limits(1, 64)
                .with_stream_limit(16),
            200,
            "text/event-stream".into(),
            Vec::new(),
        );
        reader.push(b"data: first\n\n").unwrap();
        reader.push(b"data: second\n\n").unwrap();
        assert!(
            updates
                .lock()
                .unwrap()
                .iter()
                .any(|update| matches!(update, SseUpdate::Truncated))
        );
        reader.push(b"data: third\n\n").unwrap();
        reader.finish().unwrap();
        assert!(matches!(
            updates.lock().unwrap().last(),
            Some(SseUpdate::Ended {
                events: 3,
                truncated: true
            })
        ));
    }
}
