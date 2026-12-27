//! Request-local workbench. Only authored metadata enters the local session.
//! A live listener, an editor cursor and transient substitutions never do.
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use iced::widget::text_editor;
use serde::{Deserialize, Serialize};

use super::tabs::RequestTabState;
pub mod models;
use crate::app::AppState;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Debug,
    Design,
    Models,
    Cases,
    Automation,
    Mock,
    Library,
    Dictionary,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Developing,
    Testing,
    Ready,
    Deprecated,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Design {
    pub stage: Stage,
    pub description: String,
    pub case_collection: Option<String>,
    pub heading: String,
    // Preserve beta.50's top-level status/example/delay on disk.
    #[serde(flatten)]
    pub fallback: models::Reply,
    pub request: models::Model,
    pub request_example: String,
    pub replies: Vec<models::Reply>,
    pub rules: Vec<models::Rule>,
    pub check_on_send: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<rustman_service::automation::Check>,
    pub fields: BTreeMap<String, String>,
}

pub type Dictionary = Arc<BTreeMap<String, String>>;
pub fn dictionary_empty(d: &Dictionary) -> bool {
    d.is_empty()
}

pub type Designs = BTreeMap<String, Arc<Design>>;

#[derive(Default)]
pub struct Workspace {
    pub page: Page,
    pub panel: models::Panel,
    pub editor: Option<Box<text_editor::Content>>,
    pub mock: Mock,
    pub case_name: String,
    pub path_values: BTreeMap<String, String>,
    pub post_script: bool,
    pub filter: String,
    pub stage: Option<Stage>,
    pub list_page: usize,
    pub term: String,
    pub definition: String,
}

#[derive(Default, Debug)]
pub enum Mock {
    #[default]
    Off,
    Starting,
    Live(String),
}

#[derive(Debug, Clone)]
pub enum Action {
    Select(Page),
    Model(models::Edit),
    Automation(super::automation::Edit),
    New(crate::domain::request::BodyType),
    WebSocket,
    SaveAs,
    Stage(Stage),
    Heading(String),
    Notes(text_editor::Action),
    Field(String, String),
    CopyDoc,
    Filter(String),
    StageFilter(Option<Stage>),
    ListPage(usize),
    OpenDesign(String),
    Term(String),
    Definition(String),
    SaveTerm,
    EditTerm(String),
    RemoveTerm(String),
    UseTerm(String, String),
    CaseName(String),
    AddCase,
    Run(String),
    Status(String),
    Delay(String),
    Start,
    Stop,
    Listener {
        tab_id: String,
        generation: u64,
        result: Result<String, String>,
    },
    CopyMock,
    TryMock,
    Script(bool),
    Snippet(&'static str),
    Path(String, String),
    ApplyPath,
    EditLargeBody,
}

impl Action {
    pub fn persistent(&self) -> bool {
        match self {
            Self::Model(edit) => edit.persistent(),
            Self::Automation(edit) => edit.persistent(),
            Self::Notes(action) => action.is_edit(),
            Self::Filter(_)
            | Self::StageFilter(_)
            | Self::ListPage(_)
            | Self::Term(_)
            | Self::Definition(_)
            | Self::EditTerm(_)
            | Self::Select(_)
            | Self::CopyDoc
            | Self::CaseName(_)
            | Self::Start
            | Self::Stop
            | Self::Listener { .. }
            | Self::CopyMock
            | Self::Path(..)
            | Self::EditLargeBody
            | Self::Script(_)
            | Self::SaveAs => false,
            _ => true,
        }
    }
}

pub fn key(tab: &RequestTabState) -> &str {
    tab.saved_as
        .as_ref()
        .map_or(tab.id.as_str(), |(_, id)| id.as_str())
}

pub fn get(state: &AppState) -> &Design {
    static EMPTY: std::sync::LazyLock<Design> = std::sync::LazyLock::new(Design::default);
    state
        .chrome
        .designs
        .get(key(state.tabs.active_tab()))
        .map_or(&EMPTY, Arc::as_ref)
}

pub fn edit(state: &mut AppState) -> &mut Design {
    let tab = state.tabs.active_tab_mut();
    // Closing a draft discards its local-only design and examples too.
    if tab.saved_as.is_none() {
        tab.modified = true;
    }
    Arc::make_mut(
        state
            .chrome
            .designs
            .entry(key(state.tabs.active_tab()).to_owned())
            .or_default(),
    )
}

pub fn bind(designs: &mut Designs, tab: &RequestTabState, new: &str) {
    let old = key(tab);
    if old == new {
        return;
    }
    // Save As keeps the original documentation but never shares its test suite.
    let design = if tab.saved_as.is_some() {
        designs.get(old).map(|design| {
            Arc::new(Design {
                case_collection: None,
                ..(**design).clone()
            })
        })
    } else {
        designs.remove(old)
    };
    if let Some(design) = design {
        designs.insert(new.into(), design);
    }
}

pub fn snapshot(state: &AppState) -> Designs {
    if state.chrome.designs.is_empty() {
        return Designs::new();
    }
    let mut live: HashSet<_> = state.tabs.tabs.iter().map(key).collect();
    live.extend(state.requests.values().flatten().map(|r| r.id.as_str()));
    state
        .chrome
        .designs
        .iter()
        .filter(|(id, _)| live.contains(id.as_str()))
        .map(|(id, d)| (id.clone(), Arc::clone(d)))
        .collect()
}

// Keep substitutions out of the authority, query, fragment and {{environment}} references.
pub fn path(url: &str) -> &str {
    let base = url.split(['?', '#']).next().unwrap_or_default();
    let rest = base.split_once("://").map_or(base, |(_, r)| r);
    rest.find('/').map_or("", |start| &rest[start..])
}

pub fn parameter(segment: &str) -> Option<&str> {
    let name = segment
        .strip_prefix(':')
        .or_else(|| segment.strip_prefix('{')?.strip_suffix('}'))?;
    (!name.is_empty() && !name.contains(['{', '}', ':'])).then_some(name)
}

pub fn apply_path(url: &str, values: &BTreeMap<String, String>) -> String {
    use std::fmt::Write;
    let path = path(url);
    if path.is_empty() {
        return url.to_owned();
    }
    let start = url.split(['?', '#']).next().unwrap_or_default().len() - path.len();
    let mut out = url[..start].to_string();
    for segment in path.split('/').skip(1) {
        if out.len() > crate::consts::URL_GUARD_LEN {
            return out;
        }
        out.push('/');
        let value = parameter(segment)
            .and_then(|k| values.get(k))
            .filter(|v| !v.is_empty() && !matches!(v.as_str(), "." | ".."));
        if let Some(value) = value {
            for byte in value.bytes() {
                if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                    out.push(char::from(byte));
                } else {
                    let _ = write!(out, "%{byte:02X}");
                }
            }
        } else {
            out.push_str(segment);
        }
    }
    out.push_str(&url[start + path.len()..]);
    out
}
