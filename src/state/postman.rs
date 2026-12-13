//! Private, transient editor state. The session only receives saved metadata.
use iced::widget::text_editor::{Action, Content};
use serde_json::{Value, json};

use super::sidebar::RenameTarget;
use crate::message::{Message, SidebarMsg};

#[derive(Clone)]
pub enum PostmanMsg {
    Open(RenameTarget),
    Select(Field),
    Reveal,
    Edit(Action),
    Insert(Template),
    Save,
    Saved(bool),
    Close,
}

// An editor action can carry an entire clipboard, including credentials.
impl std::fmt::Debug for PostmanMsg {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PostmanMsg(..)")
    }
}

impl PostmanMsg {
    pub fn message(self) -> Message {
        Message::Sidebar(SidebarMsg::Postman(self))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Description,
    ItemDescription,
    Scripts,
    Examples,
    Variables,
    Auth,
}

impl Field {
    pub fn key(self) -> &'static str {
        match self {
            Self::Description | Self::ItemDescription => "description",
            Self::Scripts => "event",
            Self::Examples => "response",
            Self::Variables => "variable",
            Self::Auth => "auth",
        }
    }

    pub fn plain(self) -> bool {
        matches!(self, Self::Description | Self::ItemDescription)
    }
}

#[derive(Clone, Copy)]
pub enum Template {
    PreRequest,
    Test,
    Example,
    Variable,
    Inherit,
    NoAuth,
    Bearer,
    Basic,
    ApiKey,
}

impl Template {
    pub fn value(self) -> Value {
        match self {
            Self::PreRequest | Self::Test => json!({
                "listen": if matches!(self, Self::Test) { "test" } else { "prerequest" },
                "script": {"type":"text/javascript","exec":[""]}
            }),
            Self::Example => {
                json!({"name":"Example","status":"OK","code":200,"header":[],"body":""})
            }
            Self::Variable => json!({"key":"","value":"","type":"string"}),
            Self::Inherit => json!({"type":"inherit"}),
            Self::NoAuth => json!({"type":"noauth"}),
            Self::Bearer => json!({"type":"bearer","bearer":[{"key":"token","value":"{{token}}"}]}),
            Self::Basic => {
                json!({"type":"basic","basic":[{"key":"username","value":""},{"key":"password","value":"{{password}}"}]})
            }
            Self::ApiKey => {
                json!({"type":"apikey","apikey":[{"key":"key","value":"X-API-Key"},{"key":"value","value":"{{token}}"},{"key":"in","value":"header"}]})
            }
        }
    }
}

pub struct Editor {
    pub target: RenameTarget,
    pub name: String,
    pub selected: Field,
    pub drafts: Vec<Draft>,
    pub visible: bool,
    pub saving: bool,
    pub error: Option<&'static str>,
}

pub struct Draft {
    pub field: Field,
    pub original: Option<Value>,
    pub content: Option<Content>,
    pub dirty: bool,
}

impl Editor {
    pub fn current(&self) -> Option<&Draft> {
        self.drafts.iter().find(|d| d.field == self.selected)
    }

    pub fn current_mut(&mut self) -> Option<&mut Draft> {
        self.drafts.iter_mut().find(|d| d.field == self.selected)
    }
}
