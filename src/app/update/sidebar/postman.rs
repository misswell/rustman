//! Edit private Postman fields separately from Rustman's executable scripts.
mod fields;

use iced::Task;
use iced::widget::text_editor::{Action, Edit};
use rustman_core::domain::{
    collection::{Collection, SavedRequest},
    group::Group,
};
use rustman_core::store::{Change, StoreError, WorkspaceStore};
use rustman_formats::import::postman;
use serde_json::{Map, Value};

use crate::app::AppState;
use crate::message::Message;
use crate::state::{
    postman::{Draft, Editor, Field, PostmanMsg as Msg},
    sidebar::RenameTarget as Target,
};

enum Row<'a> {
    Collection(&'a mut Collection),
    Group(&'a mut Group),
    Request(&'a mut SavedRequest),
}

fn lookup<'a>(state: &'a mut AppState, target: &Target) -> Option<Row<'a>> {
    match target {
        Target::Collection { id } => state
            .collections
            .iter_mut()
            .find(|c| c.id == *id)
            .map(Row::Collection),
        Target::Group { id } => state
            .groups
            .iter_mut()
            .find(|g| g.id == *id)
            .map(Row::Group),
        Target::Request { id, collection_id } => state
            .requests
            .get_mut(collection_id)?
            .iter_mut()
            .find(|r| r.id == *id)
            .map(Row::Request),
        Target::Environment { .. } => None,
    }
}

impl Row<'_> {
    fn value(&self, field: Field) -> Option<Value> {
        let map = match self {
            Self::Collection(c) => {
                let m = c.postman.as_ref()?;
                if field == Field::Description {
                    &m.info
                } else {
                    &m.document
                }
            }
            Self::Group(g) => g.postman.as_deref()?,
            Self::Request(r) => {
                if field == Field::Auth && r.postman.is_none() {
                    return Some(postman::auth_block(r));
                }
                let m = r.postman.as_ref()?;
                if matches!(field, Field::Description | Field::Auth) {
                    &m.request
                } else {
                    &m.item
                }
            }
        };
        map.get(field.key()).cloned()
    }

    fn open(&self, target: Target) -> Editor {
        let (name, extra) = match self {
            Self::Collection(c) => (&c.name, Some(Field::Variables)),
            Self::Group(g) => (&g.name, None),
            Self::Request(r) => (&r.name, Some(Field::ItemDescription)),
        };
        let drafts = [
            Field::Description,
            Field::Scripts,
            Field::Examples,
            Field::Auth,
        ]
        .into_iter()
        .chain(extra)
        .map(|field| Draft {
            field,
            original: self.value(field),
            content: None,
            dirty: false,
        })
        .collect();
        Editor {
            name: name.clone(),
            target,
            drafts,
            selected: Field::Description,
            visible: false,
            saving: false,
            error: None,
        }
    }

    fn apply(&mut self, field: Field, value: Option<Value>) {
        let map: &mut Map<String, Value> = match self {
            Row::Collection(c) => {
                let m = c.postman.get_or_insert_with(Default::default);
                if field == Field::Description {
                    &mut m.info
                } else {
                    &mut m.document
                }
            }
            Row::Group(g) => g.postman.get_or_insert_with(Default::default),
            Row::Request(r) => {
                if field == Field::Auth {
                    postman::set_request_auth(r, value);
                    return;
                }
                // Adding a description to a native request must not opt it
                // into credentials from the collection.
                if r.postman.is_none() {
                    let block = postman::auth_block(r);
                    r.postman
                        .get_or_insert_with(Default::default)
                        .request
                        .insert("auth".to_owned(), block);
                }
                let m = r.postman.get_or_insert_with(Default::default);
                if field == Field::Description {
                    &mut m.request
                } else {
                    &mut m.item
                }
            }
        };
        if let Some(value) = value {
            map.insert(field.key().to_owned(), value);
        } else {
            map.remove(field.key());
        }
    }
}

pub(super) fn handle(state: &mut AppState, msg: Msg) -> Task<Message> {
    let t = state.tokens();
    if let Msg::Open(target) = msg {
        if state.postman_editor.is_none() {
            state.sidebar.context_menu = None;
            state.postman_editor = lookup(state, &target).map(|row| row.open(target));
        }
        return Task::none();
    }
    let Some(mut editor) = state.postman_editor.take() else {
        return Task::none();
    };
    if editor.saving {
        if let Msg::Saved(done) = msg {
            editor.saving = false;
            if done {
                finish(state, &editor);
                return Task::none();
            }
            editor.error = Some(t.tr(
                "Save failed. Check for changes and retry.",
                "保存失败，请检查数据是否有变化后重试。",
            ));
        }
    } else {
        editor.error = None;
        match msg {
            Msg::Close => return Task::none(),
            Msg::Select(field) => {
                editor.visible = false;
                editor.selected = field;
            }
            Msg::Reveal => {
                editor.visible = !editor.visible;
                if editor.visible
                    && let Some(d) = editor.current_mut()
                {
                    editor.error = fields::reveal(d, t).err();
                }
            }
            Msg::Edit(action) if editor.visible => {
                if let Some(d) = editor.current_mut()
                    && let Some(content) = d.content.as_mut()
                {
                    if matches!(&action, Action::Edit(Edit::Paste(s)) if s.len() > fields::LIMIT) {
                        editor.error = Some(fields::too_large(t));
                    } else {
                        d.dirty |= action.is_edit();
                        content.perform(action);
                    }
                }
            }
            Msg::Insert(template) if editor.visible => {
                if let Some(d) = editor.current_mut() {
                    editor.error = fields::insert(d, template, t).err();
                }
            }
            Msg::Save => match save(state, &mut editor) {
                Ok(task) => {
                    editor.saving = true;
                    state.postman_editor = Some(editor);
                    return task;
                }
                Err(error) => editor.error = Some(error),
            },
            _ => {}
        }
    }
    state.postman_editor = Some(editor);
    Task::none()
}

struct Patch {
    field: Field,
    old: Option<Value>,
    value: Option<Value>,
}

fn save(state: &mut AppState, editor: &mut Editor) -> Result<Task<Message>, &'static str> {
    let t = state.tokens();
    let store = state
        .store
        .as_ref()
        .filter(|s| s.writable())
        .ok_or_else(|| t.tr("This workspace is read-only.", "当前工作区只读。"))?;
    let mut patches = Vec::new();
    for d in editor.drafts.iter().filter(|d| d.dirty) {
        let value = fields::parse(d, t).inspect_err(|_| {
            editor.selected = d.field;
            editor.visible = true;
        })?;
        patches.push(Patch {
            field: d.field,
            old: d.original.clone(),
            value,
        });
    }
    if let Target::Request { collection_id, id } = &editor.target
        && state.tabs.tabs.iter().any(|tab| {
            tab.modified
                && tab
                    .saved_as
                    .as_ref()
                    .is_some_and(|(c, r)| c == collection_id && r == id)
        })
        && patches.iter().any(|p| p.field == Field::Auth)
    {
        return Err(t.tr(
            "Save the request tab before changing its auth.",
            "请先保存请求标签页，再修改认证。",
        ));
    }
    let target = editor.target.clone();
    let job = store.thread().run(move |db| persist(db, &target, patches));
    Ok(Task::perform(job, |result| {
        Msg::Saved(result.is_ok()).message()
    }))
}

// Re-read just the target on the shared writer queue. Never replace an
// unreadable row, resurrect a deletion or overwrite an intervening MCP edit.
fn persist(
    db: &mut rustman_store::SqliteStore,
    target: &Target,
    patches: Vec<Patch>,
) -> Result<(), StoreError> {
    let failed = || StoreError::new("Cannot save Postman metadata");
    let update = |mut row: Row<'_>| {
        for patch in patches {
            if row.value(patch.field) != patch.old {
                return Err(failed());
            }
            row.apply(patch.field, patch.value);
        }
        Ok(())
    };
    let conn = db.connection();
    match target {
        Target::Request { id, collection_id } => {
            let data: String = conn
                .query_row(
                    "SELECT data FROM requests WHERE id=?1 AND collection_id=?2",
                    [id, collection_id],
                    |r| r.get(0),
                )
                .map_err(|_| failed())?;
            let mut r: SavedRequest = serde_json::from_str(&data).map_err(|_| failed())?;
            if r.id != *id || r.collection_id != *collection_id {
                return Err(failed());
            }
            update(Row::Request(&mut r))?;
            db.apply(&[Change::PutRequest(Box::new(r))])
        }
        Target::Collection { id } | Target::Group { id } => {
            // Change::AddGroup only inserts. Update the private column in
            // place, preserving ordering, source, placement and descendants.
            let (read, write) = if matches!(target, Target::Collection { .. }) {
                (
                    "SELECT postman FROM collections WHERE id=?1",
                    "UPDATE collections SET postman=?1 WHERE id=?2",
                )
            } else {
                (
                    "SELECT postman FROM groups WHERE id=?1",
                    "UPDATE groups SET postman=?1 WHERE id=?2",
                )
            };
            let raw: Option<String> = conn
                .query_row(read, [id], |r| r.get(0))
                .map_err(|_| failed())?;
            let data = if matches!(target, Target::Collection { .. }) {
                let mut c = Collection::new(String::new());
                c.postman = raw
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()
                    .map_err(|_| failed())?;
                update(Row::Collection(&mut c))?;
                serde_json::to_string(&c.postman)
            } else {
                let mut g = Group::new(String::new(), true, String::new(), 0);
                g.postman = raw
                    .as_deref()
                    .map(serde_json::from_str)
                    .transpose()
                    .map_err(|_| failed())?;
                update(Row::Group(&mut g))?;
                serde_json::to_string(&g.postman)
            }
            .map_err(|_| failed())?;
            if conn.execute(write, [&data, id]).map_err(|_| failed())? != 1 {
                return Err(failed());
            }
            Ok(())
        }
        Target::Environment { .. } => Err(failed()),
    }
}

fn finish(state: &mut AppState, editor: &Editor) {
    let t = state.tokens();
    let Some(mut row) = lookup(state, &editor.target) else {
        return;
    };
    for d in editor.drafts.iter().filter(|d| d.dirty) {
        if let Ok(value) = fields::parse(d, t) {
            row.apply(d.field, value);
        }
    }
    if editor
        .drafts
        .iter()
        .any(|d| d.dirty && d.field == Field::Auth)
    {
        state.refresh_postman_auth();
    }
    if let Target::Request { id, collection_id } = &editor.target
        && let Some(saved) = state
            .requests
            .get(collection_id)
            .and_then(|rows| rows.iter().find(|r| r.id == *id))
    {
        for tab in &mut state.tabs.tabs {
            if !tab
                .saved_as
                .as_ref()
                .is_some_and(|(c, r)| c == collection_id && r == id)
            {
                continue;
            }
            // Keep unsaved request edits, including an Auth-tab override.
            let local_auth = tab
                .postman
                .as_ref()
                .and_then(|m| m.request.get("auth"))
                .cloned();
            tab.postman.clone_from(&saved.postman);
            if tab.modified {
                if let (Some(m), Some(auth)) = (&mut tab.postman, local_auth) {
                    m.request.insert("auth".to_owned(), auth);
                }
            } else if editor
                .drafts
                .iter()
                .any(|d| d.dirty && d.field == Field::Auth)
            {
                tab.copy_postman_auth(saved);
            }
        }
    }
    state.status_message = Some(
        t.tr("Postman metadata saved.", "Postman 元数据已保存。")
            .to_owned(),
    );
}

#[cfg(test)]
mod tests;
