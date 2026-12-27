//! Only authored data is persisted. Live payloads used for inference never enter a model.
use super::Design;
use serde::{Deserialize, Serialize};

pub const PER_PAGE: usize = 12;
pub const MAX_ROWS: usize = 128;
pub const MAX_REPLIES: usize = 16;
pub const MAX_RULES: usize = 32;
pub const MAX_TERMS: usize = 8;
pub const TEXT_LIMIT: usize = 32 * 1024;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    #[default]
    Auto,
    Json,
    Xml,
    Html,
    Text,
    Binary,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    Method,
    Path,
    #[default]
    Query,
    Header,
    Cookie,
    Form,
    Body,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    String,
    Integer,
    Number,
    Boolean,
    Object,
    Array,
    Null,
    Any,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::Object => "object",
            Self::Array => "array",
            Self::Null => "null",
            Self::Any => "any",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Field {
    pub source: Source,
    pub key: String,
    // Keep the position when ":id" in the URL becomes a concrete value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_index: Option<usize>,
    pub kind: Kind,
    pub required: bool,
    pub example: String,
    pub note: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Model {
    pub format: Format,
    pub params: Vec<Field>,
    pub schema: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Reply {
    // The fallback has an empty ID. Rules bind to stable IDs, never a label or position.
    pub id: String,
    pub name: String,
    pub status: String,
    pub delay: String,
    pub example: String,
    pub model: Model,
}

impl Reply {
    pub fn code(&self) -> Option<u16> {
        if self.status.is_empty() {
            Some(200)
        } else {
            self.status.parse().ok().filter(|v| (200..=599).contains(v))
        }
    }
    pub fn delay_ms(&self) -> Option<u64> {
        if self.delay.is_empty() {
            Some(0)
        } else {
            self.delay.parse().ok().filter(|v| *v <= 30_000)
        }
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    #[default]
    Eq,
    Ne,
    Contains,
    Starts,
    Ends,
    Present,
    Missing,
    Gt,
    Ge,
    Lt,
    Le,
}
impl Op {
    pub fn unary(self) -> bool {
        matches!(self, Self::Present | Self::Missing)
    }
    pub fn numeric(self) -> bool {
        matches!(self, Self::Gt | Self::Ge | Self::Lt | Self::Le)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Condition {
    pub source: Source,
    pub key: String,
    pub op: Op,
    pub value: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub name: String,
    pub enabled: bool,
    pub any: bool,
    pub target: String,
    pub terms: Vec<Condition>,
}

impl Design {
    pub fn reply(&self, id: &str) -> Option<&Reply> {
        if id.is_empty() {
            Some(&self.fallback)
        } else {
            self.replies.iter().find(|v| v.id == id)
        }
    }
    pub fn reply_mut(&mut self, id: &str) -> Option<&mut Reply> {
        if id.is_empty() {
            Some(&mut self.fallback)
        } else {
            self.replies.iter_mut().find(|v| v.id == id)
        }
    }
    pub fn expectations(&self) -> impl Iterator<Item = &Reply> {
        std::iter::once(&self.fallback).chain(&self.replies)
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    #[default]
    Fields,
    Example,
    Schema,
}
#[derive(Debug, Default)]
pub struct Panel {
    pub response: bool,
    pub selected: String,
    pub section: Section,
    pub page: usize,
    pub rule: usize,
    pub notice: Option<(bool, String)>,
    pub busy: bool,
    pub removing: bool,
    pub confirm: Option<Operation>,
}
impl Panel {
    pub fn model<'a>(&self, d: &'a Design) -> &'a Model {
        if self.response {
            &self.reply(d).model
        } else {
            &d.request
        }
    }
    pub fn reply<'a>(&self, d: &'a Design) -> &'a Reply {
        d.reply(&self.selected).unwrap_or(&d.fallback)
    }
    pub fn sample<'a>(&self, d: &'a Design) -> &'a str {
        if self.response {
            &self.reply(d).example
        } else {
            &d.request_example
        }
    }
}

#[derive(Debug, Clone)]
pub enum FieldEdit {
    Source(Source),
    Key(String),
    Kind(Kind),
    Required(bool),
    Example(String),
    Note(String),
    Remove,
}
#[derive(Debug, Clone)]
pub enum TermEdit {
    Source(Source),
    Key(String),
    Op(Op),
    Value(String),
    Remove,
}
#[derive(Debug, Clone)]
pub enum RuleEdit {
    Name(String),
    Enabled(bool),
    Any(bool),
    Target(String),
    Add,
    Term(usize, TermEdit),
    Move(bool),
    Remove,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Infer,
    FromLive,
    Sample,
    Schema,
    Check,
    CheckLive,
    Apply,
}
#[derive(Debug, Clone)]
pub enum Output {
    Fields(Vec<Field>),
    Schema(String),
    Sample(String),
    Checked,
    Applied(String, Format),
}
#[derive(Debug, Clone)]
pub enum Edit {
    OpenResponses,
    Side(bool),
    Section(Section),
    FieldPage(usize),
    Choose(String),
    AddReply(bool),
    RemoveReply,
    Name(String),
    Format(Format),
    Fill,
    AddField,
    Field(usize, FieldEdit),
    Auto(bool),
    AddRule,
    ShowRule(usize),
    Rule(usize, RuleEdit),
    Work(Operation),
    Done {
        tab: String,
        generation: u64,
        result: Result<Output, String>,
    },
}
impl Edit {
    pub fn persistent(&self) -> bool {
        !matches!(
            self,
            Self::OpenResponses
                | Self::Side(_)
                | Self::Section(_)
                | Self::FieldPage(_)
                | Self::ShowRule(_)
                | Self::Choose(_)
                | Self::Work(_)
                | Self::Done {
                    result: Err(_) | Ok(Output::Checked),
                    ..
                }
        )
    }
}
