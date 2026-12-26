//! Ephemeral, per-response views. Only the text editor owns a full preview.
//! Structured views get a bounded list of short rows from a blocking worker.

use std::{collections::HashSet, fmt, sync::Arc};

use crate::{domain::history::HistorySummary, jobs::JobKind, state::tabs::RequestTabState};
use rustman_core::text::head_capped;
use serde_json::Value;

// A dense JSON array can cost many times its wire size as a Value. Two
// documents coexist during a diff. Bound widget count independently of bytes.
pub(crate) const INPUT_LIMIT: usize = 1024 * 1024;
const TREE_LIMIT: usize = 4096;
const DIFF_LIMIT: usize = 512;
pub(crate) const PAGE_SIZE: usize = 64;
const LABEL_BYTES: usize = 160;

#[derive(Debug, Clone)]
pub(crate) enum Action {
    Raw(bool),
    ToggleSecrets,
    ToggleLongText,
    ToggleMaximize,
    Tree,
    Diff,
    DiffPanel(Panel),
    Compare(String),
    Toggle(usize),
    Page(usize),
    Ready {
        tab_id: String,
        generation: u64,
        result: Result<Arc<Report>, Problem>,
    },
}

#[derive(Debug, Default)]
pub(crate) struct Inspector {
    pub history_id: Option<String>,
    pub raw: bool,
    pub maximized: bool,
    pub json: JsonPreview,
    formatted: Option<String>,
    pub panel: Option<Panel>,
}

/// Only the worker's parsed copy is modified. New responses always start
/// with both disclosure switches off, even when a tab is reused.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct JsonPreview {
    pub reveal: bool,
    pub expanded: bool,
    pub has_secrets: bool,
    pub has_long_text: bool,
}

fn sensitive(name: &str) -> bool {
    rustman_core::secrets::is_credential_name(name)
        || matches!(
            name.trim().to_ascii_lowercase().as_str(),
            "pwd" | "pass" | "credentials" | "credential" | "tokens" | "secrets" | "cookies"
        )
}

const MASK: &str = "••••••";
const FOLD_AFTER: usize = 120;
const PREFIX_CHARS: usize = 48;

impl JsonPreview {
    pub fn apply(&mut self, value: &mut Value) {
        match value {
            Value::Object(map) => {
                for (name, child) in map {
                    if sensitive(name) && !child.is_null() {
                        self.has_secrets = true;
                        if !self.reveal {
                            *child = Value::String(MASK.into());
                            continue;
                        }
                    }
                    self.apply(child);
                }
            }
            Value::Array(items) => {
                for child in items {
                    self.apply(child);
                }
            }
            Value::String(s) if s.len() > FOLD_AFTER && s.chars().nth(FOLD_AFTER).is_some() => {
                self.has_long_text = true;
                if !self.expanded {
                    let prefix: String = s.chars().take(PREFIX_CHARS).collect();
                    *s = format!("{prefix}… [{}]", s.chars().count());
                }
            }
            _ => {}
        }
    }
}

impl RequestTabState {
    // The initial parse must have finished before a panel can take over
    // the Parse slot. Don't cancel a pending ViewerReady on Ctrl+F.
    pub(crate) fn clear_inspection(&mut self) {
        if self.inspector.panel.take().is_some() {
            self.jobs.cancel(JobKind::Parse);
        }
    }

    pub(crate) fn show_raw(&mut self, raw: bool) {
        self.clear_inspection();
        if raw == self.inspector.raw || self.viewer_processing {
            return;
        }
        let Some(response) = self.response.as_ref().filter(|r| !r.is_binary) else {
            return;
        };
        self.inspector.raw = raw;
        // HTML's readable preview is separate; its editor already holds source.
        if !matches!(self.viewer_full_syntax, "json" | "xml") {
            return;
        }
        let content = if raw {
            self.inspector.formatted = Some(std::mem::take(&mut self.viewer_full));
            response.body.clone()
        } else {
            self.inspector.formatted.take().unwrap_or_default()
        };
        self.set_viewer_content(content, self.viewer_full_syntax);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Baseline {
    pub id: String,
    label: String,
}

impl fmt::Display for Baseline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Panel {
    pub choices: Option<Vec<Baseline>>,
    pub selected: Option<Baseline>,
    pub result: Option<Result<Arc<Report>, Problem>>,
    pub page: usize,
    pub visible: Vec<usize>,
    pub expanded: HashSet<usize>,
}

impl Panel {
    pub fn with_problem(problem: Problem) -> Self {
        Self {
            result: Some(Err(problem)),
            ..Self::default()
        }
    }

    // Match the recorded send, never the editable URL or the newest entry
    // (another tab can finish first). Don't expose queries in the picker.
    pub fn diff(history: &[HistorySummary], own: Option<&str>, pick: Option<&str>) -> Self {
        let recent = history.iter().take(100);
        let current = recent.clone().find(|h| Some(h.id.as_str()) == own);
        let preferred = pick.or_else(|| {
            let current = current?;
            recent
                .clone()
                .skip_while(|h| h.id != current.id)
                .skip(1)
                .find(|h| h.method == current.method && h.url == current.url)
                .map(|h| h.id.as_str())
        });
        let choices: Vec<_> = recent
            .filter(|h| Some(h.id.as_str()) != own)
            .enumerate()
            .map(|(index, h)| {
                let time = chrono::DateTime::from_timestamp_millis(h.timestamp)
                    .map(|d| {
                        d.with_timezone(&chrono::Local)
                            .format("%m-%d %H:%M:%S")
                            .to_string()
                    })
                    .unwrap_or_default();
                let url = h.url.split(['?', '#']).next().unwrap_or_default();
                let url = url.rsplit('@').next().unwrap_or_default();
                Baseline {
                    id: h.id.clone(),
                    label: format!(
                        "#{}  {time}  {}  {}  {}",
                        index + 1,
                        h.status,
                        h.method,
                        short(url)
                    ),
                }
            })
            .collect();
        let selected = choices
            .iter()
            .find(|b| Some(b.id.as_str()) == preferred)
            .cloned();
        Self {
            choices: Some(choices),
            selected,
            ..Self::default()
        }
    }

    pub fn finish(&mut self, result: Result<Arc<Report>, Problem>) {
        self.result = Some(result);
        self.expanded.insert(0);
        self.rebuild();
    }

    pub fn toggle(&mut self, index: usize) {
        if !self.visible.contains(&index)
            || !self
                .result
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .and_then(|r| r.lines.get(index))
                .is_some_and(|line| line.kind == Kind::Branch)
        {
            return;
        }
        if !self.expanded.insert(index) {
            self.expanded.remove(&index);
        }
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.visible.clear();
        let Some(Ok(report)) = &self.result else {
            return;
        };
        let mut depth = 0;
        for (i, line) in report.lines.iter().enumerate() {
            if line.depth <= depth {
                self.visible.push(i);
                depth = line.depth + usize::from(self.expanded.contains(&i));
            }
        }
        self.page = self.page.min(self.pages().saturating_sub(1));
    }

    pub fn pages(&self) -> usize {
        self.visible.len().div_ceil(PAGE_SIZE)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Problem {
    TooLarge,
    Unavailable,
    NoSnapshot,
    InvalidHistory,
    InvalidCurrent,
    Worker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Branch,
    Leaf,
    Added,
    Removed,
    Changed,
}

#[derive(Debug)]
pub(crate) struct Line {
    pub depth: usize,
    pub kind: Kind,
    pub label: String,
}

#[derive(Debug, Default)]
pub(crate) struct Report {
    pub lines: Vec<Line>,
    pub limited: bool,
}

fn short(text: &str) -> String {
    let prefix = head_capped(text, LABEL_BYTES);
    if prefix.len() == text.len() {
        prefix.to_owned()
    } else {
        format!("{prefix}…")
    }
}

impl Report {
    pub fn build(body: &str, baseline: Option<&str>) -> Result<Arc<Self>, Problem> {
        if body.len() > INPUT_LIMIT || baseline.is_some_and(|b| b.len() > INPUT_LIMIT) {
            return Err(Problem::TooLarge);
        }
        let mut value: Value = serde_json::from_str(body).map_err(|_| Problem::InvalidCurrent)?;
        let mut report = Self::default();
        if let Some(old) = baseline {
            let old: Value = serde_json::from_str(old).map_err(|_| Problem::InvalidHistory)?;
            report.compare("$", Some(&old), Some(&value), false);
        } else {
            JsonPreview::default().apply(&mut value);
            report.tree("$".into(), &value, 0);
        }
        Ok(Arc::new(report))
    }

    fn tree(&mut self, key: String, value: &Value, depth: usize) {
        if self.lines.len() == TREE_LIMIT {
            self.limited = true;
            return;
        }
        let (label, branch) = match value {
            Value::Object(map) => (format!("{key}: {{ {} }}", map.len()), !map.is_empty()),
            Value::Array(items) => (format!("{key}: [ {} ]", items.len()), !items.is_empty()),
            _ => (format!("{key}: {}", short(&value.to_string())), false),
        };
        self.lines.push(Line {
            depth,
            kind: if branch { Kind::Branch } else { Kind::Leaf },
            label,
        });
        match value {
            Value::Object(map) => {
                for (k, v) in map {
                    self.tree(short(&format!("{k:?}")), v, depth + 1);
                    if self.limited {
                        break;
                    }
                }
            }
            Value::Array(items) => {
                for (i, v) in items.iter().enumerate() {
                    self.tree(format!("[{i}]"), v, depth + 1);
                    if self.limited {
                        break;
                    }
                }
            }
            _ => {}
        }
    }

    // Compare objects by key regardless of insertion order, arrays by index.
    // None represents an absent member; JSON null is an ordinary value.
    fn compare(&mut self, path: &str, old: Option<&Value>, new: Option<&Value>, hidden: bool) {
        match (old, new) {
            (Some(Value::Object(a)), Some(Value::Object(b))) => {
                for k in a.keys().chain(b.keys().filter(|k| !a.contains_key(*k))) {
                    let key = short(&format!("{k:?}"));
                    self.compare(
                        &short(&format!("{path}[{key}]")),
                        a.get(k),
                        b.get(k),
                        hidden || sensitive(k),
                    );
                    if self.limited {
                        break;
                    }
                }
            }
            (Some(Value::Array(a)), Some(Value::Array(b))) => {
                for i in 0..a.len().max(b.len()) {
                    self.compare(&short(&format!("{path}[{i}]")), a.get(i), b.get(i), hidden);
                    if self.limited {
                        break;
                    }
                }
            }
            _ if old == new => {}
            _ if self.lines.len() == DIFF_LIMIT => self.limited = true,
            _ => {
                // Compare the originals so a changed credential still registers.
                // A whole added/removed object can contain nested secrets too.
                let display = |value: &Value| {
                    if hidden {
                        return MASK.to_owned();
                    }
                    let mut preview = value.clone();
                    JsonPreview::default().apply(&mut preview);
                    short(&preview.to_string())
                };
                let (kind, label) = match (old, new) {
                    (None, Some(v)) => (Kind::Added, format!("+ {path}  {}", display(v))),
                    (Some(v), None) => (Kind::Removed, format!("- {path}  {}", display(v))),
                    (Some(a), Some(b)) => (
                        Kind::Changed,
                        format!("~ {path}  {} → {}", display(a), display(b)),
                    ),
                    (None, None) => return,
                };
                self.lines.push(Line {
                    depth: 0,
                    kind,
                    label,
                });
            }
        }
    }
}
