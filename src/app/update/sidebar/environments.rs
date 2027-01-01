use std::collections::HashMap;

use rustman_core::store::Change;

use crate::app::AppState;
use crate::domain::environment::AppEnvironment;
use crate::domain::request::KeyValue;
use crate::message::SidebarMsg;
use crate::state::sidebar::variable_rows;

pub(super) fn handle(state: &mut AppState, msg: SidebarMsg) {
    match msg {
        SidebarMsg::EnvironmentCreated => {
            let env = AppEnvironment {
                id: uuid::Uuid::new_v4().to_string(),
                name: format!("Environment {}", state.environments.len() + 1),
                variables: HashMap::new(),
                is_active: state.environments.is_empty(),
            };
            save(state, &env);
            state.environments.push(env);
        }
        SidebarMsg::EnvironmentSelected(id) => {
            for env in &mut state.environments {
                env.is_active = env.id == id;
            }
            state.write(vec![Change::ActivateEnvironment { id: Some(id.clone()) }]);
        }
        SidebarMsg::EnvironmentToggleEdit(id) => toggle_edit(state, id),
        SidebarMsg::EnvironmentGeneratorAdded(env_id)
            if state.sidebar.env_editing.as_deref() == Some(&env_id) => {
                state.sidebar.sync_env_rows(&state.environments);
                let Some(env) = state.environments.iter().find(|e| e.id == env_id) else { return };
                let mut row = KeyValue::new_empty();
                for n in 1..=env.variables.len() + 1 {
                    let name = if n == 1 { "testEmail".to_owned() } else { format!("testEmail{n}") };
                    let key = format!("@gen:{name}");
                    if !env.variables.contains_key(&key) && !env.variables.contains_key(&name) {
                        row.key = key;
                        break;
                    }
                }
                row.value = "qa+{{$guid}}@example.com".into();
                let key = row.key.clone();
                state.sidebar.env_edit_rows.push(row);
                rekey(state, &env_id, &[&key]);
            }
        SidebarMsg::EnvironmentVarAdded(env_id)
            if state.sidebar.env_editing.as_deref() == Some(&env_id) => {
                state.sidebar.env_edit_rows.push(KeyValue::new_empty());
            }
        SidebarMsg::EnvironmentVarKeyChanged(env_id, row, key) => edit_row(state, &env_id, &row, |r| r.key = key),
        SidebarMsg::EnvironmentVarValueChanged(env_id, row, value) => edit_row(state, &env_id, &row, |r| r.value = value),
        SidebarMsg::EnvironmentVarRemoved(env_id, row) => remove_row(state, &env_id, &row),
        _ => {}
    }
}

fn toggle_edit(state: &mut AppState, id: String) {
    if state.sidebar.env_editing.as_deref() == Some(&id) {
        state.sidebar.env_editing = None;
        state.sidebar.env_edit_rows.clear();
        return;
    }
    let rows = state
        .environments
        .iter()
        .find(|e| e.id == id)
        .map(|e| variable_rows(e.variables.iter()))
        .unwrap_or_default();
    state.sidebar.env_editing = Some(id);
    state.sidebar.env_edit_rows = rows;
}

/// Applies one row's edit to the variables it touches: the key it had and
/// the key it has. Every other variable stays as stored, so a value a
/// script changed meanwhile survives typing in another row.
fn edit_row(state: &mut AppState, env_id: &str, row: &str, edit: impl FnOnce(&mut KeyValue)) {
    if state.sidebar.env_editing.as_deref() != Some(env_id) {
        return;
    }
    state.sidebar.sync_env_rows(&state.environments);
    let Some(entry) = state.sidebar.env_edit_rows.iter_mut().find(|r| r.id == row) else { return };
    let before = entry.key.trim().to_owned();
    edit(entry);
    let after = entry.key.trim().to_owned();
    rekey(state, env_id, &[&before, &after]);
}

fn remove_row(state: &mut AppState, env_id: &str, row: &str) {
    if state.sidebar.env_editing.as_deref() != Some(env_id) {
        return;
    }
    state.sidebar.sync_env_rows(&state.environments);
    let Some(i) = state.sidebar.env_edit_rows.iter().position(|r| r.id == row) else { return };
    let removed = state.sidebar.env_edit_rows.remove(i);
    rekey(state, env_id, &[removed.key.trim()]);
}

/// Stores each of `keys` with the value of the first row holding it, or
/// drops it when no row does. Blank keys are never stored.
fn rekey(state: &mut AppState, env_id: &str, keys: &[&str]) {
    let Some(env) = state.environments.iter_mut().find(|e| e.id == env_id) else { return };
    for &key in keys.iter().filter(|k| !k.is_empty()) {
        match state.sidebar.env_edit_rows.iter().find(|r| r.key.trim() == key) {
            Some(row) => env.variables.insert(key.to_owned(), row.value.clone()),
            None => env.variables.remove(key),
        };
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
    use crate::message::{Message, SidebarMsg};

    fn send(state: &mut crate::app::AppState, msg: SidebarMsg) {
        let _ = crate::app::update::update(state, Message::Sidebar(msg));
    }

    fn row(state: &crate::app::AppState, index: usize) -> String {
        state.sidebar.env_edit_rows[index].id.clone()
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
        let first = row(&state, 0);
        send(&mut state, SidebarMsg::EnvironmentVarKeyChanged(id.clone(), first.clone(), " base_url ".into()));
        send(&mut state, SidebarMsg::EnvironmentVarValueChanged(id.clone(), first.clone(), "https://x".into()));
        let vars = &state.environments[0].variables;
        assert_eq!(vars.get("base_url").map(String::as_str), Some("https://x"));
        assert_eq!(vars.len(), 1, "the blank second row is not saved");

        send(&mut state, SidebarMsg::EnvironmentVarRemoved(id.clone(), first));
        assert!(state.environments[0].variables.is_empty());
    }

    fn editing(vars: &[(&str, &str)]) -> (crate::app::AppState, crate::test_support::TempDir, String) {
        let dir = crate::test_support::TempDir::new("env-rows");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let id = state.environments[0].id.clone();
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(id.clone()));
        for (index, (key, value)) in vars.iter().enumerate() {
            send(&mut state, SidebarMsg::EnvironmentVarAdded(id.clone()));
            let r = row(&state, index);
            send(&mut state, SidebarMsg::EnvironmentVarKeyChanged(id.clone(), r.clone(), (*key).into()));
            send(&mut state, SidebarMsg::EnvironmentVarValueChanged(id.clone(), r, (*value).into()));
        }
        (state, dir, id)
    }

    #[test]
    fn generator_button_preserves_names_and_saves_only_the_template() {
        let (mut state, _dir, id) = editing(&[("testEmail", "fixed")]);
        send(&mut state, SidebarMsg::EnvironmentGeneratorAdded(id));
        let vars = &state.environments[0].variables;
        assert_eq!(vars["testEmail"], "fixed");
        assert_eq!(vars["@gen:testEmail2"], "qa+{{$guid}}@example.com");
        assert!(!vars.contains_key("testEmail2"));
    }

    #[test]
    fn a_value_a_script_set_survives_typing_in_another_row() {
        let (mut state, dir, id) = editing(&[("base", "https://x"), ("token", "old")]);
        state.environments[0].variables.insert("token".into(), "fresh".into());
        state.environments[0].variables.insert("session".into(), "s1".into());
        let base = row(&state, 0);
        send(&mut state, SidebarMsg::EnvironmentVarValueChanged(id.clone(), base, "https://y".into()));
        let vars = &state.environments[0].variables;
        assert_eq!((vars["base"].as_str(), vars["token"].as_str(), vars["session"].as_str()), ("https://y", "fresh", "s1"));
        let shown = state.sidebar.env_edit_rows.iter().any(|r| (r.key.as_str(), r.value.as_str()) == ("token", "fresh"));
        assert!(shown, "the rows show the new value");
        drop(state);
        let stored = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(stored.environments[0].variables["token"], "fresh");
    }

    #[test]
    fn a_repeated_key_is_flagged_and_takes_over_once_the_first_goes() {
        let (mut state, _dir, id) = editing(&[("a", "1"), ("a", "2")]);
        let rows = &state.sidebar.env_edit_rows;
        assert!(!crate::state::sidebar::shadowed(rows, 0) && crate::state::sidebar::shadowed(rows, 1));
        assert_eq!(state.environments[0].variables["a"], "1", "the first row wins");
        let first = row(&state, 0);
        send(&mut state, SidebarMsg::EnvironmentVarRemoved(id, first));
        assert_eq!(state.environments[0].variables["a"], "2");
    }

    #[test]
    fn a_message_for_a_removed_variable_row_never_lands_on_another() {
        let (mut state, _dir, id) = editing(&[("a", "1"), ("b", "2")]);
        let first = row(&state, 0);
        for _ in 0..2 {
            send(&mut state, SidebarMsg::EnvironmentVarRemoved(id.clone(), first.clone()));
        }
        send(&mut state, SidebarMsg::EnvironmentVarValueChanged(id, first, "x".into()));
        let vars = &state.environments[0].variables;
        assert_eq!((vars.len(), vars["b"].as_str()), (1, "2"), "the double remove took one variable");
    }

    #[test]
    fn selecting_an_environment_persists_only_the_active_flag() {
        let dir = crate::test_support::TempDir::new("env-select");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, SidebarMsg::EnvironmentCreated);
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let (first, second) = (state.environments[0].id.clone(), state.environments[1].id.clone());
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(first.clone()));
        send(&mut state, SidebarMsg::EnvironmentVarAdded(first.clone()));
        let token = row(&state, 0);
        send(&mut state, SidebarMsg::EnvironmentVarKeyChanged(first.clone(), token, "token".into()));
        state.environments[0].variables.clear();

        send(&mut state, SidebarMsg::EnvironmentSelected(second.clone()));
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        let active: Vec<&str> = reloaded.environments.iter().filter(|e| e.is_active).map(|e| e.id.as_str()).collect();
        assert_eq!(active, vec![second.as_str()]);
        let kept = reloaded.environments.iter().find(|e| e.id == first).unwrap();
        assert!(kept.variables.contains_key("token"), "selecting never rewrites other environments' variables");
    }

    #[test]
    fn the_curl_dialog_resolves_variables_unless_asked_to_keep_them() {
        let dir = crate::test_support::TempDir::new("curl-vars");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, SidebarMsg::EnvironmentCreated);
        let id = state.environments[0].id.clone();
        send(&mut state, SidebarMsg::EnvironmentToggleEdit(id.clone()));
        send(&mut state, SidebarMsg::EnvironmentVarAdded(id.clone()));
        let base = row(&state, 0);
        send(&mut state, SidebarMsg::EnvironmentVarKeyChanged(id.clone(), base.clone(), "base".into()));
        send(&mut state, SidebarMsg::EnvironmentVarValueChanged(id.clone(), base, "https://api.example".into()));
        send(&mut state, SidebarMsg::EnvironmentSelected(id));
        let request = |state: &mut crate::app::AppState, msg| {
            let _ = crate::app::update::update(state, Message::Request(msg));
        };
        request(&mut state, crate::message::RequestMsg::UrlChanged("{{base}}/users".into()));
        request(&mut state, crate::message::RequestMsg::ExportCurl);
        assert!(state.curl_modal_command.contains("https://api.example/users"), "{}", state.curl_modal_command);
        request(&mut state, crate::message::RequestMsg::CurlKeepVariablesToggled);
        assert!(state.curl_modal_command.contains("--url '{{base}}/users'"), "{}", state.curl_modal_command);
    }
}
