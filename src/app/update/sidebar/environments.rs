use std::collections::HashMap;

use rustman_core::store::Change;

use crate::app::AppState;
use crate::domain::environment::AppEnvironment;
use crate::message::SidebarMsg;
use crate::state::sidebar::EnvEditRow;

pub(super) fn handle(state: &mut AppState, msg: SidebarMsg) {
    match msg {
        SidebarMsg::DuplicateEnvironment(id) => {
            let Some(mut env) = state.environments.iter().find(|e| e.id == id).cloned() else {
                return;
            };
            env.id = uuid::Uuid::new_v4().to_string();
            env.name = format!("{} · {}", env.name, state.tokens().tr("Copy", "副本"));
            env.is_active = false;
            state.sidebar.context_menu = None;
            state.sidebar.environment_filter.clear();
            state.sidebar.open_environment(&env);
            save(state, &env);
            state.environments.push(env);
        }
        SidebarMsg::EnvironmentCreated => {
            state.sidebar.environment_filter.clear();
            let env = AppEnvironment {
                id: uuid::Uuid::new_v4().to_string(),
                name: format!("Environment {}", state.environments.len() + 1),
                variables: HashMap::new(),
                secret_keys: Default::default(),
                is_active: state.environments.is_empty(),
            };
            save(state, &env);
            state.environments.push(env);
        }
        SidebarMsg::EnvironmentSelected(id) => {
            for env in &mut state.environments {
                env.is_active = env.id == id;
            }
            state.write(vec![Change::ActivateEnvironment {
                id: Some(id.clone()),
            }]);
        }
        SidebarMsg::EnvironmentToggleEdit(id) => toggle_edit(state, id),
        SidebarMsg::EnvironmentVarAdded(env_id) => {
            if let Some(rows) = state.sidebar.env_edit_rows.get_mut(&env_id) {
                rows.push(EnvEditRow::new_empty());
            }
        }
        SidebarMsg::EnvironmentVarKeyChanged(env_id, row, key) => {
            // Keep the field under the cursor when editing the search match.
            if !state.sidebar.environment_filter.is_empty() {
                state.sidebar.filtered_environment_edit = Some(env_id.clone());
            }
            edit_row(state, &env_id, &row, |r| {
                r.key = key;
                r.sync_editor();
                true
            })
        }
        SidebarMsg::EnvironmentVarValueAction(env_id, row, action) => {
            edit_row(state, &env_id, &row, |r| r.perform(action))
        }
        SidebarMsg::EnvironmentVarValueHistory(env_id, row, redo) => {
            edit_row(state, &env_id, &row, |r| r.step_history(redo))
        }
        SidebarMsg::EnvironmentVarRemoved(env_id, row) => remove_row(state, &env_id, &row),
        _ => {}
    }
}

fn toggle_edit(state: &mut AppState, id: String) {
    if state.sidebar.env_edit_rows.remove(&id).is_none()
        && let Some(env) = state.environments.iter().find(|e| e.id == id)
    {
        state.sidebar.open_environment(env);
    }
}

fn synced_rows<'a>(state: &'a mut AppState, env_id: &str) -> Option<&'a mut Vec<EnvEditRow>> {
    let env = state.environments.iter().find(|env| env.id == env_id)?;
    state.sidebar.sync_env_rows(env)
}

/// Applies one row's edit to the variables it touches: the key it had and
/// the key it has. Every other variable stays as stored, so a value a
/// script changed meanwhile survives typing in another row.
fn edit_row(
    state: &mut AppState,
    env_id: &str,
    row: &str,
    edit: impl FnOnce(&mut EnvEditRow) -> bool,
) {
    let Some(entry) =
        synced_rows(state, env_id).and_then(|rows| rows.iter_mut().find(|r| r.id == row))
    else {
        return;
    };
    let before = entry.key.trim().to_owned();
    // Cursor motion updates the editor but does not write to the store.
    if !edit(entry) {
        return;
    }
    let after = entry.key.trim().to_owned();
    rekey(state, env_id, &[&before, &after]);
}

fn remove_row(state: &mut AppState, env_id: &str, row: &str) {
    let Some(rows) = synced_rows(state, env_id) else {
        return;
    };
    let Some(i) = rows.iter().position(|r| r.id == row) else {
        return;
    };
    let removed = rows.remove(i);
    rekey(state, env_id, &[removed.key.trim()]);
}

/// Stores the first row for each touched key, with its secret flag. The
/// editor keeps the flag on the row while its key is blank or shadowed.
fn rekey(state: &mut AppState, env_id: &str, keys: &[&str]) {
    let Some(env) = state.environments.iter_mut().find(|e| e.id == env_id) else {
        return;
    };
    let Some(rows) = state.sidebar.env_edit_rows.get(env_id) else {
        return;
    };
    for &key in keys.iter().filter(|k| !k.is_empty()) {
        env.secret_keys.remove(key);
        match rows.iter().find(|r| r.key.trim() == key) {
            Some(row) => {
                env.variables.insert(key.to_owned(), row.value.clone());
                if row.is_secret {
                    env.secret_keys.insert(key.to_owned());
                }
            }
            None => {
                env.variables.remove(key);
            }
        }
    }
    save_by_id(state, env_id);
}

fn save_by_id(state: &mut AppState, id: &str) {
    if let Some(env) = state.environments.iter().find(|e| e.id == id).cloned() {
        save(state, &env);
    }
}

fn save(state: &mut AppState, env: &AppEnvironment) {
    state.write(vec![Change::PutEnvironment(env.clone())]);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crate::message::{Message, SidebarMsg};

    fn send(state: &mut crate::app::AppState, msg: SidebarMsg) {
        let _ = crate::app::update::update(state, Message::Sidebar(msg));
    }

    fn row(state: &crate::app::AppState, env_id: &str, index: usize) -> String {
        state.sidebar.env_edit_rows[env_id][index].id.clone()
    }

    fn write_value(state: &mut crate::app::AppState, id: &str, row: String, value: &str) {
        send(
            state,
            SidebarMsg::EnvironmentVarValueAction(
                id.to_owned(),
                row.clone(),
                iced::widget::text_editor::Action::SelectAll,
            ),
        );
        send(
            state,
            SidebarMsg::EnvironmentVarValueAction(
                id.to_owned(),
                row,
                iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Paste(
                    Arc::new(value.to_owned()),
                )),
            ),
        );
    }

    #[test]
    fn variable_edits_save_trimmed_keys_and_skip_blank_ones() {
        let dir = crate::test_support::TempDir::new("env-edit");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let id = state.environments[0].id.clone();
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(id.clone()));
        send(&mut state, SidebarMsg::EnvironmentVarAdded(id.clone()));
        send(&mut state, SidebarMsg::EnvironmentVarAdded(id.clone()));
        let first = row(&state, &id, 0);
        send(
            &mut state,
            SidebarMsg::EnvironmentVarKeyChanged(id.clone(), first.clone(), " base_url ".into()),
        );
        write_value(&mut state, &id, first.clone(), "https://x");
        let vars = &state.environments[0].variables;
        assert_eq!(vars.get("base_url").map(String::as_str), Some("https://x"));
        assert_eq!(vars.len(), 1, "the blank second row is not saved");

        send(
            &mut state,
            SidebarMsg::EnvironmentVarRemoved(id.clone(), first),
        );
        assert!(state.environments[0].variables.is_empty());
    }

    fn editing(
        vars: &[(&str, &str)],
    ) -> (crate::app::AppState, crate::test_support::TempDir, String) {
        let dir = crate::test_support::TempDir::new("env-rows");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let id = state.environments[0].id.clone();
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(id.clone()));
        for (index, (key, value)) in vars.iter().enumerate() {
            send(&mut state, SidebarMsg::EnvironmentVarAdded(id.clone()));
            let r = row(&state, &id, index);
            send(
                &mut state,
                SidebarMsg::EnvironmentVarKeyChanged(id.clone(), r.clone(), (*key).into()),
            );
            write_value(&mut state, &id, r, value);
        }
        (state, dir, id)
    }

    #[test]
    fn expanded_environments_keep_separate_rows_and_edit_histories() {
        let (mut state, _dir, a) = editing(&[("host", "one")]);
        let host_a = row(&state, &a, 0);
        send(&mut state, SidebarMsg::EnvironmentVarAdded(a.clone()));
        let draft = row(&state, &a, 1);
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let b = state.environments[1].id.clone();
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(b.clone()));
        assert!(state.sidebar.env_edit_rows[&b].is_empty());
        send(&mut state, SidebarMsg::EnvironmentVarAdded(b.clone()));
        let host_b = row(&state, &b, 0);
        send(
            &mut state,
            SidebarMsg::EnvironmentVarKeyChanged(b.clone(), host_b.clone(), "host".into()),
        );
        write_value(&mut state, &b, host_b.clone(), "two");
        send(&mut state, SidebarMsg::EnvironmentSelected(b.clone()));
        assert_eq!(row(&state, &a, 1), draft);
        write_value(&mut state, &a, host_a.clone(), "changed");
        assert_eq!(state.environments[0].variables["host"], "changed");
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(b.clone()));
        send(
            &mut state,
            SidebarMsg::EnvironmentVarRemoved(b.clone(), host_b),
        );
        send(
            &mut state,
            SidebarMsg::EnvironmentVarValueHistory(a.clone(), host_a, false),
        );
        assert_eq!(state.environments[0].variables["host"], "one");
        assert_eq!(state.environments[1].variables["host"], "two");
        assert_eq!(row(&state, &a, 1), draft);
        assert!(!state.sidebar.env_edit_rows.contains_key(&b));
        assert!(state.environments[1].is_active);
    }

    #[test]
    fn restart_restores_each_expander_including_empty_environments() {
        let (mut state, dir, a) = editing(&[("host", "one")]);
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let b = state.environments[1].id.clone();
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(b.clone()));
        crate::app::session::save_before_exit(&mut state);
        drop(state);
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(state.sidebar.env_edit_rows[&a][0].value, "one");
        assert!(state.sidebar.env_edit_rows[&b].is_empty());
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(a.clone()));
        crate::app::session::save_before_exit(&mut state);
        drop(state);
        let state = crate::app::boot::load(dir.path().to_path_buf());
        assert!(!state.sidebar.env_edit_rows.contains_key(&a));
        assert!(state.sidebar.env_edit_rows.contains_key(&b));
        assert_eq!(state.active_env().map(|env| &env.id), Some(&a));
    }

    #[test]
    fn copying_an_environment_keeps_secret_flags_and_the_original_selection() {
        let (mut state, _dir, id) = editing(&[("pin", "example")]);
        state.environments[0].secret_keys.insert("pin".into());
        send(&mut state, SidebarMsg::EnvironmentSelected(id.clone()));
        send(&mut state, SidebarMsg::DuplicateEnvironment(id.clone()));
        assert_eq!(state.active_env().map(|e| &e.id), Some(&id));
        assert_eq!(state.environments.len(), 2);
        let copy = &state.environments[1];
        assert_ne!(copy.id, id);
        assert!(!copy.is_active);
        assert!(copy.secret_keys.contains("pin"));
        assert!(state.sidebar.env_edit_rows.contains_key(&copy.id));
    }

    #[test]
    fn a_secret_flag_follows_its_row_through_value_edits_and_renames() {
        let (mut state, _dir, id) = editing(&[("pin", "4816"), ("count", "2")]);
        state.environments[0].secret_keys.insert("pin".into());
        let pin = row(&state, &id, 0);
        write_value(&mut state, &id, pin.clone(), "6391");
        assert!(state.environments[0].secret_keys.contains("pin"));

        send(
            &mut state,
            SidebarMsg::EnvironmentVarKeyChanged(id.clone(), pin.clone(), String::new()),
        );
        assert!(!state.environments[0].variables.contains_key("pin"));
        assert!(state.environments[0].secret_keys.is_empty());

        send(
            &mut state,
            SidebarMsg::EnvironmentVarKeyChanged(id.clone(), pin.clone(), "entry".into()),
        );
        let env = &state.environments[0];
        assert_eq!(env.variables["entry"], "6391");
        assert_eq!(env.variables["count"], "2");
        assert!(env.secret_keys.contains("entry"));

        send(&mut state, SidebarMsg::EnvironmentVarRemoved(id, pin));
        assert!(state.environments[0].secret_keys.is_empty());
    }

    #[test]
    fn a_value_a_script_set_survives_typing_in_another_row() {
        let (mut state, dir, id) = editing(&[("base", "https://x"), ("token", "old")]);
        state.environments[0]
            .variables
            .insert("token".into(), "fresh".into());
        state.environments[0]
            .variables
            .insert("session".into(), "s1".into());
        let base = row(&state, &id, 0);
        write_value(&mut state, &id, base, "https://y");
        let vars = &state.environments[0].variables;
        assert_eq!(
            (
                vars["base"].as_str(),
                vars["token"].as_str(),
                vars["session"].as_str()
            ),
            ("https://y", "fresh", "s1")
        );
        let shown = state.sidebar.env_edit_rows[&id]
            .iter()
            .any(|r| (r.key.as_str(), r.value.as_str()) == ("token", "fresh"));
        assert!(shown, "the rows show the new value");
        drop(state);
        let stored = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(stored.environments[0].variables["token"], "fresh");
    }

    #[test]
    fn multiline_value_edits_are_persisted_verbatim() {
        let (mut state, dir, id) = editing(&[("payload", "")]);
        let payload = row(&state, &id, 0);
        let text = format!("first line\nsecond line\n{}", "long value ".repeat(300));
        send(
            &mut state,
            SidebarMsg::EnvironmentVarValueAction(
                id,
                payload,
                iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Paste(
                    Arc::new(text.clone()),
                )),
            ),
        );
        assert_eq!(state.environments[0].variables["payload"], text);
        drop(state);
        let stored = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(stored.environments[0].variables["payload"], text);
    }

    #[test]
    fn multiline_value_undo_and_redo_update_the_stored_environment() {
        let (mut state, _dir, id) = editing(&[("payload", "first\nline")]);
        let payload = row(&state, &id, 0);
        write_value(&mut state, &id, payload.clone(), "second\nline");

        send(
            &mut state,
            SidebarMsg::EnvironmentVarValueHistory(id.clone(), payload.clone(), false),
        );
        assert_eq!(state.environments[0].variables["payload"], "first\nline");

        send(
            &mut state,
            SidebarMsg::EnvironmentVarValueHistory(id, payload, true),
        );
        assert_eq!(state.environments[0].variables["payload"], "second\nline");
    }

    #[test]
    fn a_repeated_key_is_flagged_and_takes_over_once_the_first_goes() {
        let (mut state, _dir, id) = editing(&[("a", "1"), ("a", "2")]);
        let rows = &state.sidebar.env_edit_rows[&id];
        assert!(
            !crate::state::sidebar::shadowed(rows, 0) && crate::state::sidebar::shadowed(rows, 1)
        );
        assert_eq!(
            state.environments[0].variables["a"], "1",
            "the first row wins"
        );
        let first = row(&state, &id, 0);
        send(&mut state, SidebarMsg::EnvironmentVarRemoved(id, first));
        assert_eq!(state.environments[0].variables["a"], "2");
    }

    #[test]
    fn a_message_for_a_removed_variable_row_never_lands_on_another() {
        let (mut state, _dir, id) = editing(&[("a", "1"), ("b", "2")]);
        let first = row(&state, &id, 0);
        for _ in 0..2 {
            send(
                &mut state,
                SidebarMsg::EnvironmentVarRemoved(id.clone(), first.clone()),
            );
        }
        write_value(&mut state, &id, first, "x");
        let vars = &state.environments[0].variables;
        assert_eq!(
            (vars.len(), vars["b"].as_str()),
            (1, "2"),
            "the double remove took one variable"
        );
    }

    #[test]
    fn selecting_an_environment_persists_only_the_active_flag() {
        let dir = crate::test_support::TempDir::new("env-select");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, SidebarMsg::EnvironmentCreated);
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let (first, second) = (
            state.environments[0].id.clone(),
            state.environments[1].id.clone(),
        );
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(first.clone()));
        send(&mut state, SidebarMsg::EnvironmentVarAdded(first.clone()));
        let token = row(&state, &first, 0);
        send(
            &mut state,
            SidebarMsg::EnvironmentVarKeyChanged(first.clone(), token, "token".into()),
        );
        state.environments[0].variables.clear();

        send(&mut state, SidebarMsg::EnvironmentSelected(second.clone()));
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        let active: Vec<&str> = reloaded
            .environments
            .iter()
            .filter(|e| e.is_active)
            .map(|e| e.id.as_str())
            .collect();
        assert_eq!(active, vec![second.as_str()]);
        let kept = reloaded
            .environments
            .iter()
            .find(|e| e.id == first)
            .unwrap();
        assert!(
            kept.variables.contains_key("token"),
            "selecting never rewrites other environments' variables"
        );
    }

    #[test]
    fn the_curl_dialog_resolves_variables_unless_asked_to_keep_them() {
        let dir = crate::test_support::TempDir::new("curl-vars");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let id = state.environments[0].id.clone();
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(id.clone()));
        send(&mut state, SidebarMsg::EnvironmentVarAdded(id.clone()));
        let base = row(&state, &id, 0);
        send(
            &mut state,
            SidebarMsg::EnvironmentVarKeyChanged(id.clone(), base.clone(), "base".into()),
        );
        write_value(&mut state, &id, base, "https://api.example");
        send(&mut state, SidebarMsg::EnvironmentSelected(id));
        let request = |state: &mut crate::app::AppState, msg| {
            let _ = crate::app::update::update(state, Message::Request(msg));
        };
        request(
            &mut state,
            crate::message::RequestMsg::UrlChanged("{{base}}/users".into()),
        );
        request(&mut state, crate::message::RequestMsg::ExportCurl);
        assert!(
            state
                .curl_modal_command
                .contains("https://api.example/users"),
            "{}",
            state.curl_modal_command
        );
        request(
            &mut state,
            crate::message::RequestMsg::CurlKeepVariablesToggled,
        );
        assert!(
            state.curl_modal_command.contains("{{base}}/users"),
            "{}",
            state.curl_modal_command
        );
    }
}
