//! Edits to the active request tab, and its actions.

mod auth;
mod command;
mod form;
mod rows;
mod socket;
mod undo;

use iced::Task;
use std::sync::Arc;

use rustman_core::template::Builtins;

use crate::app::AppState;
use crate::app::request_ops::{format_body, send_request};
use crate::domain::request::{BodyType, sync_params_from_url};
use crate::jobs::JobKind;
use crate::message::{CommandMsg, FormatTarget, Message, RequestMsg};
use crate::services::curl;
use crate::services::import::{PastedCommand, classify_pasted_command};
use crate::state::tabs::{RequestTabState, body_syntax, editor_message_edits_content};

use command::paste_bypasses_url_bar;
use rows::show_rows_in_bulk_editors;
use undo::{record_undo, walk_history};

/// The active tab as a cURL command. `{{variables}}` are filled from the
/// active environment, so the command runs as copied, unless the user
/// asked to keep them.
fn export_curl(state: &AppState) -> Result<String, String> {
    let request = state.tabs.active_tab().to_request();
    let resolved = if state.chrome.curl_keep_variables {
        // A leading {{base}} can supply its own scheme.
        request.resolve_at(None, request.target(None, Builtins::Keep))
    } else {
        request.resolve_at(state.active_env(), request.try_target(state.active_env())?)
    };
    curl::export(&resolved)
}

/// Closes the tab with `id`, or asks first when it has unsaved edits. While
/// that question is open, every other close waits for its answer.
fn request_close(state: &mut AppState, id: String) {
    if state.close_confirm_tab.is_some() {
        return;
    }
    match state.tabs.tabs.iter().find(|t| t.id == id) {
        Some(tab) if tab.modified => state.close_confirm_tab = Some(id),
        Some(_) => state.tabs.close(&id),
        None => {}
    }
}

/// Sends the active tab unless its URL is empty, and records what went out
/// for the loading state and the failure card.
fn send(state: &mut AppState) -> Task<Message> {
    if state.tabs.active_tab().url.trim().is_empty() {
        return Task::none();
    }
    let task = send_request(state);
    let timeout_ms = state.default_timeout_ms;
    let tab = state.tabs.active_tab_mut();
    if !tab.is_loading
        && let Some(resp) = tab.response.take()
    {
        tab.set_response(resp, timeout_ms);
    }
    task
}

/// Addresses what a code editor's task sends back to tab `tab_id`: a Ctrl+V
/// clipboard read can finish after a switch to another tab.
pub(super) fn for_tab(
    tab_id: &str,
    task: Task<iced_code_editor::Message>,
    edited: impl Fn(iced_code_editor::Message) -> RequestMsg + Send + 'static,
) -> Task<Message> {
    let tab_id = tab_id.to_owned();
    task.map(move |m| Message::Request(RequestMsg::ForTab(tab_id.clone(), Box::new(edited(m)))))
}

pub(super) fn handle(state: &mut AppState, msg: RequestMsg) -> Task<Message> {
    let (tab, edit) = match &msg {
        RequestMsg::ForTab(tab_id, edit) => (state.tabs.get_mut(tab_id), &**edit),
        edit => (Some(state.tabs.active_tab_mut()), edit),
    };
    let Some(tab) = tab else { return Task::none() };
    let own_step = record_undo(tab, edit);
    let task = apply(state, msg);
    if own_step {
        state.tabs.active_tab_mut().last_edit = None;
    }
    task
}

/// Ctrl+/ comments the lines of the code editor being typed in, and only
/// that one: with the focus anywhere else, the URL bar included, it does
/// nothing.
fn toggle_comments(tab: &mut RequestTabState) -> Task<Message> {
    use crate::message::RequestTab;
    fn toggle(editor: &mut iced_code_editor::CodeEditor) -> Task<iced_code_editor::Message> {
        let toggled = toggle_js_comments(&editor.content());
        let _ = editor.update(&iced_code_editor::Message::SelectAll);
        editor.update(&iced_code_editor::Message::Paste(toggled))
    }
    match tab.active_request_tab {
        RequestTab::Body if tab.body_editor.has_keyboard_focus() => {
            tab.modified = true;
            let toggled = toggle_js_comments(&tab.body_editor.content());
            tab.replace_body_text(toggled).map(|m| Message::Request(RequestMsg::BodyEdited(m)))
        }
        RequestTab::Scripts if tab.test_editor.has_keyboard_focus() => {
            tab.modified = true;
            toggle(&mut tab.test_editor).map(|m| Message::Request(RequestMsg::TestScriptEdited(m)))
        }
        RequestTab::Scripts if tab.pre_request_editor.has_keyboard_focus() => {
            tab.modified = true;
            toggle(&mut tab.pre_request_editor).map(|m| Message::Request(RequestMsg::PreRequestScriptEdited(m)))
        }
        _ => Task::none(),
    }
}

/// Whether a URL-bar editor action mutates the text (for the `UrlChanged`
/// follow-up). Navigation, selection and focus never count — cursor moves
/// must not mark the tab modified.
fn url_action_edits_content(action: &iced::widget::text_editor::Action) -> bool {
    use iced::widget::text_editor::{Action as UrlAction, Edit as UrlEdit};
    matches!(
        action,
        UrlAction::Edit(
            UrlEdit::Insert(_)
                | UrlEdit::Paste(_)
                | UrlEdit::Indent
                | UrlEdit::Unindent
                | UrlEdit::Backspace
                | UrlEdit::Delete
        )
    )
}

/// Toggle `// ` comments on every non-empty line. If ALL non-empty lines already
/// start with `//` they are removed; otherwise `// ` is prepended to each.
fn toggle_js_comments(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let all_commented = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .all(|l| l.trim_start().starts_with("//"));
    lines
        .iter()
        .map(|l| {
            if l.trim().is_empty() {
                l.to_string()
            } else if all_commented {
                let trimmed = l.trim_start();
                let without = trimmed
                    .strip_prefix("// ")
                    .or_else(|| trimmed.strip_prefix("//"))
                    .unwrap_or(trimmed);
                let leading = &l[..l.len() - trimmed.len()];
                format!("{leading}{without}")
            } else {
                format!("// {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn apply(state: &mut AppState, msg: RequestMsg) -> Task<Message> {
    let (tab, msg) = match msg {
        RequestMsg::ForTab(tab_id, msg) => {
            let Some(tab) = state.tabs.get_mut(&tab_id) else { return Task::none() };
            (tab, *msg)
        }
        msg => (state.tabs.active_tab_mut(), msg),
    };
    match msg {
        RequestMsg::Undo => walk_history(state, false),
        RequestMsg::Redo => walk_history(state, true),
        RequestMsg::Pasted(edit) => return handle(state, *edit),
        RequestMsg::UrlChanged(v) => {
            // The bar editor already holds this text; rebuilding it here
            // would reset the cursor on every keystroke.
            tab.url = v;
            tab.params = sync_params_from_url(&tab.url, &tab.params);
            tab.modified = true;
            show_rows_in_bulk_editors(tab);
        }
        RequestMsg::UrlEdited(action) => return edit_url(state, action),
        RequestMsg::MethodChanged(m) => {
            if tab.method != m {
                tab.method = m;
                tab.modified = true;
            }
        }
        RequestMsg::TabSelected(t) => tab.active_request_tab = t,
        RequestMsg::BodyEdited(msg) => return edit_body(tab, &msg),
        RequestMsg::GraphQLVariablesEdited(msg) => {
            // Always JSON, never sniffed: this pane only ever holds variables.
            tab.graphql_variables_editor.set_syntax("json");
            return edit_code(tab, |t| &mut t.graphql_variables_editor, &msg, RequestMsg::GraphQLVariablesEdited);
        }
        RequestMsg::PreRequestScriptEdited(msg) => {
            return edit_code(tab, |t| &mut t.pre_request_editor, &msg, RequestMsg::PreRequestScriptEdited);
        }
        RequestMsg::TestScriptEdited(msg) => {
            return edit_code(tab, |t| &mut t.test_editor, &msg, RequestMsg::TestScriptEdited);
        }
        RequestMsg::ForTab(..) => {}
        RequestMsg::NewTab => {
            state.tabs.new_tab();
            return super::app_msg::focus_url_bar(state);
        }
        RequestMsg::CloseTab(id) => request_close(state, id),
        RequestMsg::CloseCurrentTab => {
            let id = state.tabs.active_tab().id.clone();
            request_close(state, id);
        }
        RequestMsg::ConfirmCloseTab => {
            if let Some(id) = state.close_confirm_tab.take() {
                state.tabs.close(&id);
            }
        }
        RequestMsg::CancelCloseTab => state.close_confirm_tab = None,
        RequestMsg::SwitchTab(i) => state.tabs.switch_to(i),
        RequestMsg::Send => return send(state),
        RequestMsg::Row(table, edit) => rows::edit(tab, table, edit),
        RequestMsg::RowAppended(table, field, text) => return rows::append(state, table, field, text),
        RequestMsg::Auth(edit) => auth::edit(tab, edit),
        RequestMsg::Form(msg) => {
            let tab_id = tab.id.clone();
            return form::handle(state, &tab_id, msg);
        }
        RequestMsg::Command(msg) => return command::handle(state, msg),
        RequestMsg::Socket(msg) => return socket::handle(state, msg),
        RequestMsg::TimeoutChanged(v) => {
            tab.timeout_text = v;
            tab.modified = true;
        }
        RequestMsg::SaveRequest => return super::save_dialog::save(state),
        RequestMsg::FormatBody => {
            let text = tab.body_editor.content();
            return format_body(tab, text, FormatTarget::RequestBody);
        }
        RequestMsg::ToggleBodyIndentStyle => {
            tab.body_indent_tabs = !tab.body_indent_tabs;
            let style = if tab.body_indent_tabs {
                iced_code_editor::IndentStyle::Tab
            } else {
                iced_code_editor::IndentStyle::Spaces(4)
            };
            tab.body_editor.set_indent_style(style);
        }
        RequestMsg::ExportCurl => match export_curl(state) {
            Ok(cmd) => {
                state.curl_modal_command = cmd;
                state.curl_modal_open = true;
            }
            Err(err) => state.status_message = Some(err),
        },
        RequestMsg::CurlKeepVariablesToggled => {
            state.chrome.curl_keep_variables = !state.chrome.curl_keep_variables;
            match export_curl(state) {
                Ok(cmd) => state.curl_modal_command = cmd,
                Err(err) => state.status_message = Some(err),
            }
        }
        RequestMsg::CloseCurlModal => state.curl_modal_open = false,
        RequestMsg::CopyCurlToClipboard => {
            let cmd = state.curl_modal_command.clone();
            state.status_message = Some("cURL command copied!".to_owned());
            return iced::clipboard::write::<Message>(cmd);
        }
        RequestMsg::BodyTypeChanged(b) => {
            if tab.body_type != b {
                tab.body_type = b;
                // The editor's syntax is fixed at construction; re-language it
                // so switching to JSON highlights an existing buffer.
                tab.body_editor.set_syntax(body_syntax(&tab.body_type));
                tab.modified = true;
            }
        }
        RequestMsg::Abort => {
            tab.jobs.cancel(JobKind::Request);
            tab.is_loading = false;
        }
        RequestMsg::CommentToggle => return toggle_comments(tab),
    }
    Task::none()
}

/// An action in the URL bar, which performs nothing itself.
fn edit_url(state: &mut AppState, action: iced::widget::text_editor::Action) -> Task<Message> {
    use iced::widget::text_editor::{Action as UrlAction, Edit as UrlEdit};
    let tab = state.tabs.active_tab_mut();
    tab.revealed = true;
    match action {
        // The bar is single-line: Enter never lands.
        UrlAction::Edit(UrlEdit::Enter) => Task::none(),
        // Pasted curl/HTTPie commands never enter the widget: they go
        // straight to import with their newlines intact (the bar
        // would flatten them, corrupting multi-line bodies). Huge
        // non-command pastes are rejected with a status note instead
        // of freezing the input.
        UrlAction::Edit(UrlEdit::Paste(text)) if paste_bypasses_url_bar(&text) => {
            match classify_pasted_command(&text) {
                PastedCommand::Curl => {
                    handle(state, RequestMsg::Command(CommandMsg::Curl(text.to_string())))
                }
                PastedCommand::Httpie => {
                    handle(state, RequestMsg::Command(CommandMsg::Httpie(text.to_string())))
                }
                PastedCommand::Other => {
                    handle(state, RequestMsg::Command(CommandMsg::TooLargeForUrl(text.len())))
                }
            }
        }
        UrlAction::Edit(UrlEdit::Paste(text)) => {
            // URLs are single-line: drop raw line breaks (a trailing
            // newline from terminal copies is the common case) rather
            // than growing the bar.
            let clean = text.replace("\r\n", "").replace(['\r', '\n'], "");
            tab.url_editor
                .perform(UrlAction::Edit(UrlEdit::Paste(Arc::new(clean))));
            let new_url = tab.url_editor.text();
            handle(state, RequestMsg::UrlChanged(new_url))
        }
        action => {
            let edits = url_action_edits_content(&action);
            tab.url_editor.perform(action);
            // Only content edits flow on to params, undo and dirty;
            // navigation and selection mark nothing.
            if edits {
                let new_url = tab.url_editor.text();
                return handle(state, RequestMsg::UrlChanged(new_url));
            }
            Task::none()
        }
    }
}

fn edit_body(tab: &mut RequestTabState, msg: &iced_code_editor::Message) -> Task<Message> {
    let content_changed = editor_message_edits_content(msg);
    if content_changed {
        tab.modified = true;
        // A format still running would overwrite what was just typed.
        tab.jobs.cancel(JobKind::Format);
    }
    let task = tab.body_editor.update(msg);
    // The syntax is fixed at construction, so text that becomes JSON (or
    // stops being it) has to switch it. The editor is asked for its shape:
    // `content()` would copy the whole buffer on every keystroke. GraphQL is
    // brace-delimited too, and isn't JSON.
    if content_changed {
        let looks_json = tab.body_editor.looks_structural()
            && !matches!(tab.body_type, BodyType::GraphQL);
        let syntax = if body_syntax(&tab.body_type) == "json" || looks_json {
            "json"
        } else {
            "txt"
        };
        tab.body_editor.set_syntax(syntax);
    }
    for_tab(&tab.id, task, RequestMsg::BodyEdited)
}

/// An event in one of the tab's other code editors.
fn edit_code(
    tab: &mut RequestTabState,
    editor: fn(&mut RequestTabState) -> &mut iced_code_editor::CodeEditor,
    msg: &iced_code_editor::Message,
    edited: fn(iced_code_editor::Message) -> RequestMsg,
) -> Task<Message> {
    tab.modified |= editor_message_edits_content(msg);
    let task = editor(tab).update(msg);
    for_tab(&tab.id, task, edited)
}

#[cfg(test)]
mod curl_export_tests {
    use super::*;
    use super::command::apply_parsed_command;
    use crate::domain::environment::AppEnvironment;
    use crate::domain::request::{ApiKeyLocation, AuthType, HttpMethod, KeyValue};

    fn export(tab: &RequestTabState) -> String {
        curl::export(&tab.to_request().resolve(None)).unwrap()
    }

    #[test]
    fn keeping_variables_preserves_the_base_and_dynamic_values() {
        let dir = crate::test_support::TempDir::new("curl-keep");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.active_tab_mut().set_url("{{base}}/{{$guid}}".into());
        state.chrome.curl_keep_variables = true;
        let command = export_curl(&state).unwrap();
        assert!(command.contains("'{{base}}/{{$guid}}'"), "{command}");
        state.chrome.curl_keep_variables = false;
        assert!(!export_curl(&state).unwrap().contains("$guid"));
    }

    #[test]
    fn header_api_keys_are_exported() {
        let mut tab = RequestTabState::new();
        tab.set_url("https://x.io".into());
        tab.auth_type = AuthType::ApiKey;
        tab.api_key_location = ApiKeyLocation::Header;
        tab.api_key_name = "X-Api-Key".into();
        tab.api_key_value = "k1".into();
        assert!(export(&tab).contains("--header 'X-Api-Key: k1'"), "{}", export(&tab));
    }

    #[test]
    fn cookie_auth_is_exported() {
        let mut tab = RequestTabState::new();
        tab.set_url("https://x.io".into());
        tab.auth_type = AuthType::Cookie;
        tab.cookie_string = "sid=abc; theme=dark".into();
        assert!(export(&tab).contains("--cookie 'sid=abc; theme=dark'"), "{}", export(&tab));
    }

    #[test]
    fn jwt_auth_is_exported_as_a_signed_bearer_token() {
        let mut tab = RequestTabState::new();
        tab.set_url("https://x.io".into());
        tab.auth_type = AuthType::JwtUser;
        tab.jwt_subject = "user-1".into();
        tab.jwt_secret = "s3cret".into();
        let cmd = export(&tab);
        assert!(cmd.contains("Authorization: Bearer ey"), "{cmd}");
    }

    #[test]
    fn jwt_is_signed_with_environment_values() {
        use base64::Engine as _;
        use crate::services::http::make_jwt_at;

        let mut tab = RequestTabState::new();
        tab.set_url("https://x.io".into());
        tab.auth_type = AuthType::JwtUser;
        tab.jwt_subject = "{{user}}".into();
        tab.jwt_secret = "{{jwt_key}}".into();
        let env = AppEnvironment {
            id: "env".into(),
            name: "env".into(),
            variables: [("user", "user-1"), ("jwt_key", "s3cret")]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            is_active: true,
        };

        let cmd = curl::export(&tab.to_request().resolve(Some(&env))).unwrap();
        let token = cmd
            .split("Bearer ")
            .nth(1)
            .and_then(|rest| rest.split('\'').next())
            .unwrap_or_else(|| panic!("no bearer token in {cmd}"));
        // The token carries the second it was issued: read that back rather
        // than race the clock.
        let payload = token.split('.').nth(1).expect("a JWT has three parts");
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload).unwrap();
        let claims: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        let issued_at = claims["iat"].as_u64().expect("an iat claim");
        assert_eq!(token, make_jwt_at("user-1", "s3cret", issued_at), "{cmd}");
    }

    #[test]
    fn json_bodies_export_their_content_type() {
        let mut tab = RequestTabState::new();
        tab.method = HttpMethod::Post;
        tab.set_url("https://x.io".into());
        tab.body_type = BodyType::Json;
        tab.reset_body_editor("{\"a\":1}");
        let cmd = export(&tab);
        assert!(cmd.contains("--header 'Content-Type: application/json'"), "{cmd}");

        tab.headers.push(KeyValue {
            id: "ct".into(),
            key: "content-type".into(),
            value: "application/vnd.api+json".into(),
            enabled: true,
        });
        let cmd = export(&tab);
        assert_eq!(cmd.to_ascii_lowercase().matches("content-type").count(), 1, "{cmd}");
        assert!(cmd.contains("application/vnd.api+json"), "{cmd}");
    }

    #[test]
    fn exported_commands_import_back_to_the_same_request() {
        let mut tab = RequestTabState::new();
        tab.method = "POST".parse().unwrap();
        tab.set_url("https://x.io/a".into());
        tab.auth_type = AuthType::Bearer;
        tab.bearer_token = "tok".into();
        tab.body_type = BodyType::Json;
        tab.body_editor = crate::state::tabs::make_code_editor("{\"a\":1}", "json");

        let mut back = RequestTabState::new();
        apply_parsed_command(&mut back, curl::parse(&export(&tab)), 0);
        assert_eq!(back.url, "https://x.io/a");
        assert_eq!(back.method.as_str(), "POST");
        assert_eq!(back.auth_type, AuthType::Bearer);
        assert_eq!(back.bearer_token, "tok");
        assert_eq!(back.body_editor.content(), "{\"a\":1}");
    }
}

#[cfg(test)]
mod close_tab_tests {
    use super::*;
    use crate::test_support::TempDir;

    /// Tabs A, B and a modified C.
    fn three_tabs(dir: &TempDir) -> (AppState, Vec<String>) {
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.new_tab();
        state.tabs.new_tab();
        state.tabs.tabs[2].modified = true;
        let ids = ids(&state);
        (state, ids)
    }

    fn ids(state: &AppState) -> Vec<String> {
        state.tabs.tabs.iter().map(|t| t.id.clone()).collect()
    }

    #[test]
    fn closes_wait_for_the_discard_answer_and_then_close_the_asked_tab() {
        let dir = TempDir::new("close-confirm");
        let (mut state, before) = three_tabs(&dir);
        let _ = handle(&mut state, RequestMsg::CloseTab(before[2].clone()));
        assert_eq!(state.close_confirm_tab.as_deref(), Some(before[2].as_str()));
        assert!(state.modal_open(), "the question is a modal: app keys stop");
        state.tabs.switch_to(0);
        let _ = handle(&mut state, RequestMsg::CloseCurrentTab);
        let _ = handle(&mut state, RequestMsg::CloseTab(before[1].clone()));
        assert_eq!(ids(&state), before, "nothing closes under the question");
        let _ = handle(&mut state, RequestMsg::ConfirmCloseTab);
        assert_eq!(ids(&state), before[..2]);
        assert_eq!(state.tabs.active_tab().id, before[0]);
        let _ = handle(&mut state, RequestMsg::ConfirmCloseTab);
        assert_eq!(ids(&state), before[..2], "a second confirm has nothing to close");
    }

    #[test]
    fn ctrl_slash_outside_a_code_editor_comments_nothing() {
        let dir = TempDir::new("comment-unfocused");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab_mut();
        tab.active_request_tab = crate::message::RequestTab::Body;
        tab.body_editor = crate::state::tabs::make_code_editor("{\"a\": 1}", "json");
        let _ = handle(&mut state, RequestMsg::CommentToggle);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.body_editor.content(), "{\"a\": 1}", "focus is in the URL bar, not the body");
        assert!(!tab.modified);
    }

    #[test]
    fn a_new_tab_opens_with_the_focus_in_its_url_bar() {
        let dir = TempDir::new("new-tab-focus");
        let (mut state, before) = three_tabs(&dir);
        let focus = handle(&mut state, RequestMsg::NewTab);
        assert!(focus.units() > 0, "the URL bar is focused");
        let tab = state.tabs.active_tab();
        assert!(!before.contains(&tab.id), "the new tab is the active one");
        assert!(tab.revealed && !tab.body_editor.has_keyboard_focus());
    }

    #[test]
    fn a_tab_with_unsaved_edits_still_asks_before_closing_after_a_restart() {
        let dir = TempDir::new("close-after-restart");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let edit = Message::Request(RequestMsg::UrlChanged("https://typed.test".into()));
        let _ = crate::app::update::update(&mut state, edit);
        crate::app::session::save_before_exit(&mut state);
        drop(state);
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        assert!(state.tabs.active_tab().modified, "a git pull must not reload over it either");
        let _ = handle(&mut state, RequestMsg::CloseCurrentTab);
        assert!(state.close_confirm_tab.is_some());
    }

    #[test]
    fn a_double_click_on_close_closes_one_tab() {
        let dir = TempDir::new("close-twice");
        let (mut state, before) = three_tabs(&dir);
        for _ in 0..2 {
            let _ = handle(&mut state, RequestMsg::CloseTab(before[1].clone()));
        }
        assert_eq!(ids(&state), [before[0].clone(), before[2].clone()]);
    }
}

#[cfg(test)]
mod format_race_tests {
    use super::*;
    use crate::message::{AppMsg, FormatTarget};
    use crate::test_support::TempDir;

    #[test]
    fn typing_after_format_drops_the_formatted_body() {
        let dir = TempDir::new("format-race");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.active_tab_mut().body_editor = crate::state::tabs::make_code_editor("{\"a\":1}", "json");
        let tab_id = state.tabs.active_tab().id.clone();
        let _ = handle(&mut state, RequestMsg::FormatBody);
        let _ = handle(&mut state, RequestMsg::BodyEdited(iced_code_editor::Message::Paste("x".to_owned())));
        let typed = state.tabs.active_tab().body_editor.content();
        let formatted = AppMsg::Formatted {
            generation: 1,
            tab_id,
            target: FormatTarget::RequestBody,
            text: "{\n  \"a\": 1\n}".to_owned(),
        };
        let _ = crate::app::update::update(&mut state, Message::App(formatted));
        assert_eq!(state.tabs.active_tab().body_editor.content(), typed, "the edit wins");
    }

    /// A command pasted, or an import undone, while Format runs replaces the
    /// body the format started from: the late result must not land on the
    /// new one.
    #[test]
    fn a_body_replaced_while_formatting_keeps_its_new_text() {
        let dir = TempDir::new("format-race-import");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab_id = state.tabs.active_tab().id.clone();
        let formatted = |generation| {
            Message::App(AppMsg::Formatted {
                generation,
                tab_id: tab_id.clone(),
                target: FormatTarget::RequestBody,
                text: "{\n  \"old\": 1\n}".to_owned(),
            })
        };
        state.tabs.active_tab_mut().body_editor = crate::state::tabs::make_code_editor("{\"old\":1}", "json");

        let _ = handle(&mut state, RequestMsg::FormatBody);
        let _ = handle(&mut state, RequestMsg::Command(CommandMsg::Curl("curl https://x.io -d '{\"new\":2}'".into())));
        let _ = crate::app::update::update(&mut state, formatted(1));
        assert_eq!(state.tabs.active_tab().body_editor.content(), "{\"new\":2}", "an import");

        let _ = handle(&mut state, RequestMsg::FormatBody);
        let _ = handle(&mut state, RequestMsg::Undo);
        let _ = crate::app::update::update(&mut state, formatted(3));
        assert_eq!(state.tabs.active_tab().body_editor.content(), "{\"old\":1}", "an undo");
    }
}

#[cfg(test)]
mod tab_routing_tests {
    use super::*;
    use crate::message::FormMsg;
    use crate::test_support::TempDir;

    /// The messages `task` ends with, as the runtime would deliver them with
    /// `clipboard` on the clipboard.
    fn with_clipboard(task: Task<Message>, clipboard: &str) -> Vec<Message> {
        use futures_util::StreamExt;
        use iced_runtime::{Action, clipboard::Action as Clipboard};
        let Some(stream) = iced_runtime::task::into_stream(task) else { return Vec::new() };
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(
            stream
                .filter_map(|action| async move {
                    match action {
                        Action::Output(message) => Some(message),
                        Action::Clipboard(Clipboard::Read { channel, .. }) => {
                            let _ = channel.send(Some(clipboard.to_owned()));
                            None
                        }
                        _ => None,
                    }
                })
                .collect(),
        )
    }

    fn deliver(state: &mut AppState, messages: Vec<Message>) {
        for message in messages {
            let next = crate::app::update::update(state, message);
            crate::app::settle(state, next);
        }
    }

    #[test]
    fn a_clipboard_import_lands_in_the_tab_it_was_asked_from() {
        let dir = TempDir::new("import-clipboard-tab");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let read = handle(&mut state, RequestMsg::Command(CommandMsg::FromClipboard));
        state.tabs.new_tab();
        deliver(&mut state, with_clipboard(read, "curl https://imported.test/a"));
        assert_eq!(state.tabs.tabs[0].url, "https://imported.test/a");
        assert!(state.tabs.active_tab().url.is_empty());
    }

    #[test]
    fn a_file_import_lands_in_the_tab_it_was_asked_from_or_nowhere() {
        let dir = TempDir::new("import-file-tab");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let origin = state.tabs.active_tab().id.clone();
        state.tabs.new_tab();
        let ready = |tab_id: &str| RequestMsg::Command(CommandMsg::FileReady {
            tab_id: tab_id.to_owned(),
            file: Some(("cmd.sh".into(), Ok(b"curl https://file.test".to_vec()))),
        });
        let parse = handle(&mut state, ready(&origin));
        crate::app::settle(&mut state, parse);
        assert_eq!(state.tabs.tabs[0].url, "https://file.test");
        assert!(state.tabs.active_tab().url.is_empty());

        state.tabs.close(&origin);
        let parse = handle(&mut state, ready(&origin));
        crate::app::settle(&mut state, parse);
        assert!(state.tabs.active_tab().url.is_empty(), "a closed tab's import lands nowhere");
    }

    fn ctrl_v() -> iced_code_editor::Message {
        iced_code_editor::Message::Paste(String::new())
    }

    #[test]
    fn a_paste_lands_in_the_tab_it_was_made_in_after_a_switch() {
        type Editor = (fn(iced_code_editor::Message) -> RequestMsg, fn(&RequestTabState) -> String);
        let editors: [Editor; 4] = [
            (RequestMsg::BodyEdited, |t| t.body_editor.content()),
            (RequestMsg::GraphQLVariablesEdited, |t| t.graphql_variables_editor.content()),
            (RequestMsg::PreRequestScriptEdited, |t| t.pre_request_editor.content()),
            (RequestMsg::TestScriptEdited, |t| t.test_editor.content()),
        ];
        let dir = TempDir::new("paste-tab");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.new_tab();
        for (edited, text) in editors {
            state.tabs.switch_to(0);
            let read = handle(&mut state, edited(ctrl_v()));
            state.tabs.switch_to(1);
            deliver(&mut state, with_clipboard(read, "pasted"));
            assert_eq!(text(&state.tabs.tabs[0]), "pasted");
            assert!(!text(&state.tabs.tabs[1]).contains("pasted"));
        }
    }

    #[test]
    fn a_paste_into_an_expanded_form_value_lands_in_its_tab() {
        let dir = TempDir::new("paste-form-tab");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let _ = handle(&mut state, RequestMsg::Form(FormMsg::Added));
        let id = state.tabs.active_tab().form_fields[0].id.clone();
        let _ = handle(&mut state, RequestMsg::Form(FormMsg::ValueChanged(id.clone(), "line 1\nline 2".into())));
        let _ = handle(&mut state, RequestMsg::Form(FormMsg::ExpandToggled(id.clone())));
        let read = handle(&mut state, RequestMsg::Form(FormMsg::ValueEdited(id, ctrl_v())));
        state.tabs.new_tab();
        deliver(&mut state, with_clipboard(read, "pasted"));
        assert!(state.tabs.tabs[0].form_fields[0].value.contains("pasted"));
    }
}
