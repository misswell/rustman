//! Only authored scenarios are persisted. Runtime values live in the service.
pub use rustman_service::automation::{Check, Compare, MAX_CHECKS, MAX_STEPS, Step, Target};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub type Scenarios = Arc<Vec<Arc<Scenario>>>;
pub fn empty(s: &Scenarios) -> bool {
    s.is_empty()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Scenario {
    pub name: String,
    pub environment: Option<String>,
    pub iterations: String,
    pub delay: String,
    pub stop: bool,
    pub steps: Vec<Step>,
}
impl Default for Scenario {
    fn default() -> Self {
        Self {
            name: String::new(),
            environment: None,
            iterations: "1".into(),
            delay: "0".into(),
            stop: true,
            steps: Vec::new(),
        }
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    #[default]
    Steps,
    Checks,
    Report,
}

#[derive(Debug, Default)]
pub struct Panel {
    pub scenarios: Scenarios,
    pub selected: usize,
    pub confirm_delete: bool,
    pub section: Section,
    pub step: usize,
    pub filter: String,
    pub step_page: usize,
    pub request_page: usize,
    pub outcome: Option<bool>,
    pub expanded: Option<usize>,
    pub report_page: usize,
    pub round: usize,
}

impl Panel {
    pub fn current(&self) -> Option<&Scenario> {
        self.scenarios.get(self.selected).map(Arc::as_ref)
    }
    pub fn edit(&mut self) -> Option<&mut Scenario> {
        Arc::make_mut(&mut self.scenarios)
            .get_mut(self.selected)
            .map(Arc::make_mut)
    }
    pub fn select(&mut self, i: usize) {
        self.selected = i;
        self.step = 0;
        self.step_page = 0;
        self.section = Section::Steps;
        self.confirm_delete = false;
    }
    pub fn show_report(&mut self) {
        self.section = Section::Report;
        self.report_page = 0;
        self.outcome = None;
        self.expanded = None;
        self.round = 0;
    }
}

// Bound the number of widgets, including on large collections and long histories.
pub const STEP_PAGE: usize = 8;
pub const REQUEST_PAGE: usize = 16;
pub const REPORT_PAGE: usize = 12;

#[derive(Debug, Clone)]
pub enum Rule {
    Add(Target, Compare),
    Enabled(usize, bool),
    Remove(usize),
    Target(usize, Target),
    Key(usize, String),
    Compare(usize, Compare),
    Expected(usize, String),
}

#[derive(Debug, Clone)]
pub enum Edit {
    Section(Section),
    New,
    Select(usize),
    Copy,
    Delete,
    Keep,
    Name(String),
    Environment(Option<String>),
    Iterations(String),
    Delay(String),
    Stop(bool),
    Filter(String),
    Browse(usize),
    AddFrom(String),
    Add(String),
    Step(usize),
    Page(usize),
    Move(bool),
    Duplicate,
    Remove,
    Enable(usize, bool),
    Wait(String),
    Repeat(String),
    Guard(String),
    Predicate(Compare),
    Operand(String),
    Append(usize),
    Rule(Rule),
    Run,
    History(String),
    Latest,
    Outcome(Option<bool>),
    Expand(usize),
    Results(usize),
    Round(usize),
}
impl Edit {
    pub fn persistent(&self) -> bool {
        !matches!(
            self,
            Self::Section(_)
                | Self::Select(_)
                | Self::Keep
                | Self::Filter(_)
                | Self::Browse(_)
                | Self::Step(_)
                | Self::Page(_)
                | Self::Run
                | Self::History(_)
                | Self::Latest
                | Self::Outcome(_)
                | Self::Expand(_)
                | Self::Results(_)
                | Self::Round(_)
        )
    }
}
