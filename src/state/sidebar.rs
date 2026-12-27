use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Instant;

use crate::domain::collection::SavedRequest;
use crate::domain::environment::AppEnvironment;
use crate::domain::group::ImportedCollection;
use crate::domain::request::KeyValue;
use crate::message::SidebarPanel;
use crate::services::import::ImportOutcome;
use crate::ui::sidebar::collections::TreeCache;
use crate::ui::sidebar::history::HistoryCache;

/// One environment variable as edited in the sidebar. The text-editor
/// content lives beside the stored value so focus, selection and cursor
/// survive the widget tree being rebuilt on every state change.
#[derive(Debug)]
pub struct EnvEditRow {
    pub id: String,
    pub key: String,
    pub value: String,
    pub is_secret: bool,
    editor: iced::widget::text_editor::Content,
    undo: Vec<EnvEditSnapshot>,
    redo: Vec<EnvEditSnapshot>,
}

#[derive(Debug, Clone)]
struct EnvEditSnapshot {
    text: String,
    cursor: iced::widget::text_editor::Cursor,
}

impl Clone for EnvEditRow {
    fn clone(&self) -> Self {
        Self {
            id: self.id.clone(),
            key: self.key.clone(),
            value: self.value.clone(),
            is_secret: self.is_secret,
            editor: iced::widget::text_editor::Content::with_text(&self.value),
            undo: self.undo.clone(),
            redo: self.redo.clone(),
        }
    }
}

impl EnvEditRow {
    pub fn new(key: String, value: String) -> Self {
        let row = KeyValue::new_empty();
        Self {
            id: row.id,
            key,
            editor: iced::widget::text_editor::Content::with_text(&value),
            value,
            is_secret: false,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn new_empty() -> Self {
        Self::new(String::new(), String::new())
    }

    pub fn editor(&self) -> &iced::widget::text_editor::Content {
        &self.editor
    }

    /// Applies an editor action and records undo history only for edits that
    /// actually changed the text. Moves, selections and clicks leave history
    /// alone so every cursor motion does not consume an undo step.
    pub fn perform(&mut self, action: iced::widget::text_editor::Action) -> bool {
        let before = action.is_edit().then(|| self.snapshot());
        let text_before = before.as_ref().map(|snapshot| snapshot.text.clone());
        self.editor.perform(action);
        let Some(before) = before else { return false };
        let after = self.editor.text();
        if text_before.as_deref() == Some(after.as_str()) {
            return false;
        }
        self.push_undo(before, true);
        self.value = after;
        true
    }

    /// Restores one history step and keeps both stacks bounded. Returns
    /// whether the editor changed, so the caller only persists real edits.
    pub fn step_history(&mut self, redo: bool) -> bool {
        let restored = if redo {
            self.redo.pop()
        } else {
            self.undo.pop()
        };
        let Some(restored) = restored else {
            return false;
        };
        let current = self.snapshot();
        if redo {
            self.push_undo(current, false);
        } else {
            self.redo.push(current);
        }
        self.editor = iced::widget::text_editor::Content::with_text(&restored.text);
        self.editor.move_to(restored.cursor);
        self.value.clone_from(&restored.text);
        true
    }

    /// Replaces the editor's contents only when a value changed elsewhere,
    /// so ordinary rerenders never reset its cursor.
    pub fn sync_editor(&mut self) {
        if self.editor.text() != self.value {
            self.editor = iced::widget::text_editor::Content::with_text(&self.value);
        }
    }

    fn take_stored_value(&mut self, value: &str) {
        if self.value != value {
            self.value = value.to_owned();
            self.editor = iced::widget::text_editor::Content::with_text(value);
            self.undo.clear();
            self.redo.clear();
        }
    }

    fn snapshot(&self) -> EnvEditSnapshot {
        EnvEditSnapshot {
            text: self.editor.text(),
            cursor: self.editor.cursor(),
        }
    }

    fn push_undo(&mut self, snapshot: EnvEditSnapshot, clear_redo: bool) {
        const MAX_ENV_VALUE_EDITS: usize = 64;

        self.undo.push(snapshot);
        let excess = self.undo.len().saturating_sub(MAX_ENV_VALUE_EDITS);
        self.undo.drain(..excess);
        if clear_redo {
            self.redo.clear();
        }
    }
}

/// How many history entries the History panel lists, as many as are kept.
pub const HISTORY_LISTED: usize = 100;

/// Widget id of the inline rename field; the update handler focuses it.
pub fn rename_input_id() -> iced::widget::Id {
    iced::widget::Id::new("sidebar-rename")
}

/// Widget id of the "New folder" dialog's name field, focused on open.
pub fn folder_name_input_id() -> iced::widget::Id {
    iced::widget::Id::new("folder-dialog-name")
}

/// The tree row a rename applies to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RenameTarget {
    Collection { id: String },
    Group { id: String },
    Request { id: String, collection_id: String },
    Environment { id: String },
}

impl RenameTarget {
    pub fn id(&self) -> &str {
        match self {
            RenameTarget::Collection { id }
            | RenameTarget::Group { id }
            | RenameTarget::Request { id, .. }
            | RenameTarget::Environment { id } => id,
        }
    }
}

/// An open rename field. Renames apply per keystroke, so the name it
/// started from is kept for Escape to restore.
#[derive(Debug, Clone)]
pub struct Rename {
    pub target: RenameTarget,
    pub original: String,
    pub editor: Option<iced::widget::text_editor::Content>,
    pub undo: Vec<RenameEdit>,
    pub redo: Vec<RenameEdit>,
}

impl Rename {
    pub fn new(target: RenameTarget, original: String) -> Self {
        Self {
            target,
            editor: Some(iced::widget::text_editor::Content::with_text(&original)),
            original,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }
}

/// A rename value before an edit. Editor fields also preserve the caret so
/// undo does not put the cursor back at the start of every name.
#[derive(Debug, Clone)]
pub struct RenameEdit {
    pub text: String,
    pub cursor: iced::widget::text_editor::Cursor,
}

/// Where a dragged row lands relative to the row under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropPosition {
    /// Sibling of the target, placed just above it.
    Before,
    /// Child of the target (folders and collections only), appended last.
    Inside,
    /// Sibling of the target, placed just below it.
    After,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DropTarget {
    pub id: String,
    pub position: DropPosition,
}

/// One press on a tree row, from button-down to button-up.
///
/// A press stays a click until the pointer travels past the drag threshold,
/// so hand jitter still opens the request. The gesture always ends: on
/// release anywhere, on Escape, or when the window loses focus.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TreeDrag {
    pub item: String,
    /// The pointer moved past the threshold: this is a drag, not a click.
    pub active: bool,
    /// Valid drop slot currently under the pointer.
    pub target: Option<DropTarget>,
}

impl TreeDrag {
    pub fn pressed(item: String) -> Self {
        Self {
            item,
            active: false,
            target: None,
        }
    }
}

/// A collection or folder, whose deletion takes everything inside with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteTarget {
    Collection(String),
    Folder(String),
}

/// A deletion waiting for confirmation, with what it takes along.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDelete {
    pub target: DeleteTarget,
    pub name: String,
    pub requests: usize,
}

impl PendingDelete {
    /// "Delete 'Acme API' and its 24 requests?"
    pub fn question(&self, language: crate::ui::i18n::Language) -> String {
        let name = &self.name;
        match (language.is_english(), self.requests) {
            (true, 0) => format!("Delete '{name}'?"),
            (true, 1) => format!("Delete '{name}' and its request?"),
            (true, n) => format!("Delete '{name}' and its {n} requests?"),
            (false, 0) => format!("删除“{name}”？"),
            (false, n) => format!("删除“{name}”及其中的 {n} 个请求？"),
        }
    }
}

/// The last single deletion, restorable until its toast expires.
#[derive(Debug, Clone)]
pub struct Undo {
    /// Which deletion this is, so the timer of an earlier one can't end it.
    pub seq: u64,
    pub item: Deleted,
}

#[derive(Debug, Clone)]
pub enum Deleted {
    /// A request, where it was in its collection, and the tabs it was open
    /// in.
    Request {
        request: Box<SavedRequest>,
        index: usize,
        tabs: Vec<String>,
    },
    Environment {
        env: AppEnvironment,
        index: usize,
        rows: Option<Vec<EnvEditRow>>,
    },
}

impl Deleted {
    pub fn name(&self) -> &str {
        match self {
            Self::Request { request, .. } => &request.name,
            Self::Environment { env, .. } => &env.name,
        }
    }
}

/// Why an imported collection can't simply be added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Clash {
    /// It is collection `name` already here, with `requests` requests: it
    /// can replace it or come in as a copy.
    Replaces { name: String, requests: usize },
    /// Some of its folder or request ids belong to other collections, so
    /// only a copy with fresh ids leaves those intact.
    SharesIds,
}

/// An imported collection waiting for its clash to be resolved, and the
/// ones imported with it, still to be added after it.
#[derive(Debug, Clone)]
pub struct ImportClash {
    pub collection: ImportedCollection,
    pub clash: Clash,
    /// The remaining collections, defaults and report for this batch.
    pub remaining: ImportOutcome,
    pub imported: usize,
    pub environments_added: usize,
}

/// The Save dialog, for the tab it was opened for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SaveDialog {
    pub tab_id: String,
    pub name: String,
    /// The picked collection or folder; nothing is guessed.
    pub parent: Option<String>,
    /// The name typed into the inline "New collection" row while it is open.
    pub new_collection: Option<String>,
}

/// The header's "New folder" dialog: a name and where the folder goes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderDialog {
    pub name: String,
    /// The picked collection or folder; nothing is guessed.
    pub parent: Option<String>,
    /// The name typed into the inline "New collection" row while it is open.
    pub new_collection: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SidebarState {
    pub panel: SidebarPanel,
    pub expanded: HashSet<String>,
    pub renaming: Option<Rename>,
    pub drag: Option<TreeDrag>,
    /// Tree row whose action menu is open.
    pub context_menu: Option<String>,
    /// Last row pressed and when, for double-click-to-rename.
    pub last_press: Option<(String, Instant)>,
    /// An entry marks an expanded environment, even when it has no variables.
    pub env_edit_rows: HashMap<String, Vec<EnvEditRow>>,
    pub collapsed: bool,
    /// Collection names for files a pending commit deletes, from the last commit.
    pub git_removed_names: HashMap<String, String>,
    /// Derived rows of the collections tree. Behind a `RefCell` because the
    /// view refreshes it when the workspace fingerprint changes, wherever
    /// the change came from.
    pub tree_cache: RefCell<TreeCache>,
    /// How far the collections tree is scrolled; it builds only the rows
    /// near there.
    pub tree_scroll: f32,
    pub tree_search: String,
    pub history_filter: String,
    pub history_failures: bool,
    pub environment_filter: String,
    pub filtered_environment_edit: Option<String>,
    pub search_collapsed: HashSet<String>,
    pub history_cache: RefCell<HistoryCache>,
    pub folder_dialog: Option<FolderDialog>,
    pub confirm_delete: Option<PendingDelete>,
    pub import_clash: Option<ImportClash>,
    pub postman_report: Option<(String, Vec<String>)>,
    /// The Export dialog's "Include secrets", off each time it opens.
    pub export_include_secrets: bool,
    pub undo: Option<Undo>,
    /// Counts deletions, numbering each [`Undo`].
    pub deletions: u64,
}

impl SidebarState {
    pub fn open_environment(&mut self, env: &AppEnvironment) {
        self.env_edit_rows.insert(
            env.id.clone(),
            variable_rows(env.variables.iter(), &env.secret_keys),
        );
    }

    /// Brings one open environment's rows up to date with its stored
    /// variables, which a script's `set_env` may have changed: each key's
    /// first row takes the stored value, keys gone from the environment
    /// lose their rows, and new keys get one. Blank rows and later
    /// duplicates stay as typed.
    pub fn sync_env_rows(&mut self, env: &AppEnvironment) -> Option<&mut Vec<EnvEditRow>> {
        let rows = self.env_edit_rows.get_mut(&env.id)?;
        let mut seen = HashSet::new();
        rows.retain_mut(|row| {
            let key = row.key.trim();
            if key.is_empty() || !seen.insert(key.to_owned()) {
                return true;
            }
            let Some(stored) = env.variables.get(key) else {
                return false;
            };
            row.is_secret = env.secret_keys.contains(key);
            row.take_stored_value(stored);
            true
        });
        let added = variable_rows(
            env.variables
                .iter()
                .filter(|(key, _)| !seen.contains(key.as_str())),
            &env.secret_keys,
        );
        rows.extend(added);
        Some(rows)
    }
}

/// Editor rows for `variables`, sorted by name.
fn variable_rows<'a>(
    variables: impl Iterator<Item = (&'a String, &'a String)>,
    secret_keys: &BTreeSet<String>,
) -> Vec<EnvEditRow> {
    let mut rows: Vec<EnvEditRow> = variables
        .map(|(key, value)| {
            let mut row = EnvEditRow::new(key.clone(), value.clone());
            row.is_secret = secret_keys.contains(key);
            row
        })
        .collect();
    rows.sort_by(|a, b| a.key.cmp(&b.key));
    rows
}

/// Whether row `index` repeats the key of an earlier row, which wins.
pub fn shadowed(rows: &[EnvEditRow], index: usize) -> bool {
    let key = rows[index].key.trim();
    !key.is_empty() && rows[..index].iter().any(|r| r.key.trim() == key)
}

impl Default for SidebarState {
    fn default() -> Self {
        Self {
            panel: SidebarPanel::Collections,
            expanded: HashSet::new(),
            renaming: None,
            drag: None,
            context_menu: None,
            last_press: None,
            env_edit_rows: HashMap::new(),
            collapsed: false,
            git_removed_names: HashMap::new(),
            tree_cache: RefCell::default(),
            tree_scroll: 0.0,
            tree_search: String::new(),
            history_filter: String::new(),
            history_failures: false,
            environment_filter: String::new(),
            filtered_environment_edit: None,
            search_collapsed: HashSet::new(),
            history_cache: RefCell::default(),
            folder_dialog: None,
            confirm_delete: None,
            import_clash: None,
            postman_report: None,
            export_include_secrets: false,
            undo: None,
            deletions: 0,
        }
    }
}
