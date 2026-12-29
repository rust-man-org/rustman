use base64::Engine as _;
use iced::Task;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::app::AppState;
use crate::app::request_ops::{apply_collection_request, format_body, send_request};
use crate::consts::{IMPORT_FILE_LIMIT, PASTE_GUARD_LEN, URL_GUARD_LEN};
use crate::domain::request::{BodyType, sync_params_from_url, sync_url_from_params};
use crate::jobs::JobKind;
use crate::message::{
    AppMsg, FormatTarget, KvField, Message, OAuth2Field, OAuth2TokenTarget, PickedFile,
    RequestMsg,
};
use crate::services::curl;
use crate::services::import::{PastedCommand, classify_pasted_command, httpie};
use crate::state::tabs::{
    Completion, CompletionField, EditKind, Keeps, RequestTabState, body_syntax,
    editor_message_edits_content,
};
use rustman_core::text::human_size;
use rustman_core::store::Change;

/// Pasted commands above this size parse on the blocking pool, so a huge
/// paste never adds parsing time to iced's own input shaping.
const ASYNC_IMPORT_LEN: usize = 256 * 1024;

/// A typed timeout in milliseconds: a blank, non-numeric or zero field means
/// "use the app's default timeout".
fn parse_ms(text: &str) -> Option<u64> {
    text.trim().parse::<u64>().ok().filter(|ms| *ms > 0)
}

/// The active tab as code for `target`. `{{variables}}` are filled from the
/// active environment, so the snippet runs as copied, unless the user asked
/// to keep them. Inherited auth and collection headers are applied the same
/// way they are when the request is sent.
fn export_code(
    state: &AppState,
    target: crate::services::codegen::Target,
) -> Result<String, String> {
    use rustman_core::vars::VariableScope;
    let tab = state.tabs.active_tab();
    let scope = if state.chrome.codegen_keep_variables {
        VariableScope::empty()
    } else {
        state.scope_for_tab(tab, state.active_env())
    };
    let mut request = tab.to_request();
    if let Some(collection) = state
        .collections
        .iter()
        .find(|c| c.id == request.collection_id.as_str())
    {
        apply_collection_request(
            &mut request,
            &collection.settings_or_default(),
            &state.groups,
        );
    }
    crate::services::codegen::generate(&request.resolve_in(&scope), target)
}

/// Opens the code dialog on `target`, showing it only when the request can
/// be generated (an invalid GraphQL variables document reports a status).
fn open_codegen(state: &mut AppState, target: crate::services::codegen::Target) -> Task<Message> {
    state.chrome.codegen_target = target;
    match export_code(state, target) {
        Ok(snippet) => {
            state.codegen_snippet = snippet;
            state.codegen_open = true;
        }
        Err(err) => state.status_message = Some(err),
    }
    Task::none()
}

/// Sends the active tab unless its URL is empty, and records what went out
/// for the loading state and the failure card.
/// Moves the focus into `field` of the row an append just made, cursor at
/// the end, so typing carries on there: the placeholder the first key went
/// into is a row further down by the next frame.
fn focus_cell(row_id: &str, field: crate::message::KvField) -> Task<Message> {
    let id = crate::ui::components::kv_table::input_id(row_id, field);
    iced::widget::operation::focus(id.clone()).chain(iced::widget::operation::move_cursor_to_end(id))
}

fn row_mut<'a>(rows: &'a mut [crate::domain::request::KeyValue], id: &str) -> Option<&'a mut crate::domain::request::KeyValue> {
    rows.iter_mut().find(|r| r.id == id)
}

/// Rewrites an open bulk editor from its rows after they changed outside
/// it: the editor's next edit turns its whole text back into rows.
fn show_rows_in_bulk_editors(tab: &mut RequestTabState) {
    use iced::widget::text_editor::Content;
    if tab.headers_bulk.is_some() {
        tab.headers_bulk = Some(Content::with_text(&serialize_bulk_kv(&tab.headers, false)));
    }
    if tab.params_bulk.is_some() {
        tab.params_bulk = Some(Content::with_text(&serialize_bulk_kv(&tab.params, true)));
    }
}

/// Opens a bulk editor on `rows`, or closes it. Its edits became rows as
/// they were typed, so closing only hides it: parsing the text again would
/// rewrite rows a line can't hold exactly.
fn toggle_bulk_editor(
    bulk: &mut Option<iced::widget::text_editor::Content>,
    rows: &[crate::domain::request::KeyValue],
    params: bool,
) {
    if bulk.take().is_none() {
        *bulk = Some(iced::widget::text_editor::Content::with_text(&serialize_bulk_kv(rows, params)));
    }
}

/// Rewrites the URL's query from the params table after a table edit.
fn sync_url_to_params(tab: &mut RequestTabState) {
    let url = sync_url_from_params(&tab.url, &tab.params);
    tab.set_url(url);
    tab.modified = true;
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

fn send(state: &mut AppState) -> Task<Message> {
    if state.tabs.active_tab().url.trim().is_empty() {
        return Task::none();
    }
    let task = send_request(state);
    // What the response view compares against the elapsed time: the request's
    // own timeout when it set one, the app's otherwise.
    let timeout_ms = state
        .tabs
        .active_tab()
        .timeout_ms
        .unwrap_or(state.default_timeout_ms);
    let env = state.environments.iter().find(|e| e.is_active);
    let scope = state.scope_for_tab(state.tabs.active_tab(), env);
    let tab = state.tabs.active_tab_mut();
    let url = rustman_core::template::resolve_url_in(&tab.url, &scope);
    tab.sent = Some(crate::state::response_view::Sent::new(&tab.method, &url, std::time::Instant::now()));
    if !tab.is_loading
        && let Some(resp) = tab.response.take()
    {
        tab.set_response(resp, timeout_ms);
    }
    task
}

/// Addresses what a code editor's task sends back to tab `tab_id`: a Ctrl+V
/// clipboard read can finish after a switch to another tab.
fn for_tab(
    tab_id: &str,
    task: Task<iced_code_editor::Message>,
    edited: impl Fn(iced_code_editor::Message) -> RequestMsg + Send + 'static,
) -> Task<Message> {
    let tab_id = tab_id.to_owned();
    task.map(move |m| Message::Request(RequestMsg::ForTab(tab_id.clone(), Box::new(edited(m)))))
}

/// Creates `{{name}}` with an empty value in the scope chosen from the
/// URL preview's undefined-variable menu.
fn create_variable(state: &mut AppState, name: &str, scope: crate::message::VariableScopeChoice) -> Task<Message> {
    use crate::domain::environment::{AppEnvironment, EnvVariable};
    use crate::message::VariableScopeChoice;
    let name = name.trim();
    if name.is_empty() {
        return Task::none();
    }
    state.chrome.open_menu = None;
    state.chrome.variable_menu_name = None;
    state.chrome.url_hover_x = None;
    let scope_label = match scope {
        VariableScopeChoice::Request => {
            let tab = state.tabs.active_tab_mut();
            if !tab.request_vars.iter().any(|v| v.key.trim() == name) {
                tab.checkpoint(Keeps::Fields);
                tab.request_vars.push(EnvVariable::new(name.to_owned(), String::new()));
                tab.modified = true;
            }
            tab.active_request_tab = crate::message::RequestTab::Vars;
            tab.completion = None;
            "this request"
        }
        VariableScopeChoice::Collection => {
            let Some((collection_id, _)) = state.tabs.active_tab().saved_as.clone() else {
                state.status_message = Some(format!("Save the request in a collection before creating {{{{{name}}}}} there."));
                return Task::none();
            };
            if let Some(collection) = state.collections.iter_mut().find(|c| c.id == collection_id) {
                if !collection.variables.iter().any(|v| v.key.trim() == name) {
                    collection.variables.push(EnvVariable::new(name.to_owned(), String::new()));
                }
                let variables = collection.variables.clone();
                state.write(vec![Change::SetCollectionVariables {
                    id: collection_id,
                    variables,
                }]);
            }
            "the collection"
        }
        VariableScopeChoice::Environment => {
            if let Some(env) = state.environments.iter_mut().find(|e| e.is_active) {
                if !env.variables.iter().any(|v| v.key.trim() == name) {
                    env.variables.push(EnvVariable::new(name.to_owned(), String::new()));
                }
                let env = env.clone();
                state.write(vec![Change::PutEnvironment(env)]);
            } else {
                let mut env = AppEnvironment {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: format!("Environment {}", state.environments.len() + 1),
                    variables: vec![EnvVariable::new(name.to_owned(), String::new())],
                    is_active: true,
                    color: None,
                    parent_id: None,
                };
                env.is_active = true;
                state.write(vec![Change::PutEnvironment(env.clone())]);
                state.environments.push(env);
            }
            "the environment"
        }
        VariableScopeChoice::Global => {
            state.global_variables.entry(name.to_owned()).or_default();
            state.write(vec![Change::SetGlobalVariables(state.global_variables.clone())]);
            "global variables"
        }
    };
    state.status_message = Some(format!("Created {{{{{name}}}}} in {scope_label}."));
    Task::none()
}

/// Clamp a byte offset to a char boundary within `text`.
fn clamp_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// The last unclosed `{{` before `cursor`, with its byte offset and the
/// query typed since it. Text after the caret is not part of the query, so
/// typing `{{` in front of an existing path still suggests every variable.
fn open_placeholder_before(text: &str, cursor: usize) -> Option<(usize, &str)> {
    let cursor = clamp_boundary(text, cursor);
    let before = &text[..cursor];
    let start = before.rfind("{{")?;
    let after = &before[start + 2..];
    if after.contains("}}") || after.contains('{') || after.contains('}') {
        return None;
    }
    Some((start, after))
}

/// Where a single-line input's caret lands after `old` became `new`:
/// after inserted text, or at the deletion point. Text inputs report only
/// the new value, so the common prefix/suffix locates the edit.
fn cursor_after_edit(old: &str, new: &str) -> usize {
    let prefix = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum::<usize>();
    let suffix = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum::<usize>();
    new.len() - suffix
}

/// The URL bar editor's caret as a byte offset into `text`. The bar is
/// single-line; an editor holding different text (a programmatic message)
/// falls back to the end of `text`.
fn url_editor_cursor(text: &str, editor: &iced::widget::text_editor::Content) -> usize {
    let cursor = editor.cursor();
    if cursor.position.line == 0 {
        clamp_boundary(text, cursor.position.column)
    } else {
        text.len()
    }
}

/// Whether a field edit opens, updates or closes the variable-completion
/// popup. Runs on every edit of URL and key-value text fields.
fn track_completion(tab: &mut RequestTabState, field: CompletionField, text: &str, cursor: usize) {
    let cursor = clamp_boundary(text, cursor);
    match open_placeholder_before(text, cursor) {
        Some((_, query)) => {
            tab.completion = Some(Completion {
                field: field.clone(),
                query: query.trim_start().to_owned(),
                selected: 0,
                cursor,
            });
        }
        None => tab.completion = None,
    }
    tab.last_edit_field = Some(field);
}

fn track_text_field_change(tab: &mut RequestTabState, field: CompletionField, old: &str, new: &str) {
    let cursor = cursor_after_edit(old, new);
    track_completion(tab, field, new, cursor);
}

/// Replaces the open `{{query` ending at `cursor` with `{{name}}`, or
/// inserts `{{name}}` at `cursor` when there is no placeholder. Returns the
/// new text and the caret just after the inserted placeholder.
fn insert_completion_at(text: &str, cursor: usize, name: &str) -> (String, usize) {
    let cursor = clamp_boundary(text, cursor);
    let start = open_placeholder_before(text, cursor).map_or(cursor, |(start, _)| start);
    let mut out = String::with_capacity(text.len() + name.len() + 4);
    out.push_str(&text[..start]);
    out.push_str("{{");
    out.push_str(name);
    out.push_str("}}");
    let caret = out.len();
    out.push_str(&text[cursor..]);
    (out, caret)
}

fn completion_references(completion: &Option<Completion>, id: &str) -> bool {
    completion.as_ref().is_some_and(|c| match &c.field {
        CompletionField::HeaderKey(row)
        | CompletionField::HeaderValue(row)
        | CompletionField::ParamKey(row)
        | CompletionField::ParamValue(row)
        | CompletionField::RequestVarKey(row)
        | CompletionField::RequestVarValue(row) => row == id,
        CompletionField::Url => false,
    })
}

fn field_text<'a>(tab: &'a RequestTabState, field: &CompletionField) -> Option<&'a str> {
    match field {
        CompletionField::Url => Some(tab.url.as_str()),
        CompletionField::HeaderKey(id) | CompletionField::HeaderValue(id) => tab
            .headers
            .iter()
            .find(|h| &h.id == id)
            .map(|h| match field {
                CompletionField::HeaderKey(_) => h.key.as_str(),
                _ => h.value.as_str(),
            }),
        CompletionField::ParamKey(id) | CompletionField::ParamValue(id) => tab
            .params
            .iter()
            .find(|p| &p.id == id)
            .map(|p| match field {
                CompletionField::ParamKey(_) => p.key.as_str(),
                _ => p.value.as_str(),
            }),
        CompletionField::RequestVarKey(id) | CompletionField::RequestVarValue(id) => tab
            .request_vars
            .iter()
            .find(|v| &v.id == id)
            .map(|v| match field {
                CompletionField::RequestVarKey(_) => v.key.as_str(),
                _ => v.value.as_str(),
            }),
    }
}

/// The query around the caret in `field`, or an empty query when Alt+Space
/// opens completion on a field with no open placeholder.
fn field_query(tab: &RequestTabState, field: &CompletionField) -> Option<(String, usize)> {
    let text = field_text(tab, field)?;
    let cursor = match field {
        CompletionField::Url if tab.url_editor.text() == text => {
            url_editor_cursor(text, &tab.url_editor)
        }
        _ => tab
            .completion
            .as_ref()
            .filter(|completion| &completion.field == field)
            .map_or(text.len(), |completion| clamp_boundary(text, completion.cursor)),
    };
    let query = open_placeholder_before(text, cursor)
        .map_or(String::new(), |(_, q)| q.trim_start().to_owned());
    Some((query, cursor))
}

fn apply_completion(tab: &mut RequestTabState, field: &CompletionField, name: &str, cursor: usize) {
    match field {
        CompletionField::Url => {
            let (new_url, caret) = insert_completion_at(&tab.url, cursor, name);
            tab.set_url_with_cursor(new_url, caret);
            tab.params = sync_params_from_url(&tab.url, &tab.params);
            tab.modified = true;
            show_rows_in_bulk_editors(tab);
        }
        CompletionField::HeaderKey(id) | CompletionField::HeaderValue(id) => {
            if let Some(header) = row_mut(&mut tab.headers, id) {
                match field {
                    CompletionField::HeaderKey(_) => {
                        header.key = insert_completion_at(&header.key, cursor, name).0;
                    }
                    _ => {
                        header.value = insert_completion_at(&header.value, cursor, name).0;
                    }
                }
                tab.modified = true;
            }
        }
        CompletionField::ParamKey(id) | CompletionField::ParamValue(id) => {
            let mut changed = false;
            if let Some(param) = row_mut(&mut tab.params, id) {
                match field {
                    CompletionField::ParamKey(_) => {
                        param.key = insert_completion_at(&param.key, cursor, name).0;
                    }
                    _ => {
                        param.value = insert_completion_at(&param.value, cursor, name).0;
                    }
                }
                changed = true;
            }
            if changed {
                sync_url_to_params(tab);
            }
        }
        CompletionField::RequestVarKey(id) | CompletionField::RequestVarValue(id) => {
            if let Some(variable) = var_mut(&mut tab.request_vars, id) {
                match field {
                    CompletionField::RequestVarKey(_) => {
                        variable.key = insert_completion_at(&variable.key, cursor, name).0;
                    }
                    _ => {
                        variable.value = insert_completion_at(&variable.value, cursor, name).0;
                    }
                }
                tab.modified = true;
            }
        }
    }
}

fn var_mut<'a>(
    rows: &'a mut [crate::domain::environment::EnvVariable],
    id: &str,
) -> Option<&'a mut crate::domain::environment::EnvVariable> {
    rows.iter_mut().find(|v| v.id == id)
}

/// Editor messages that move the caret without changing text, so the
/// schema-aware completion popup follows the cursor.
fn editor_message_moves_cursor(message: &iced_code_editor::Message) -> bool {
    use iced_code_editor::Message as EditorMessage;
    matches!(
        message,
        EditorMessage::ArrowKey(..)
            | EditorMessage::PageUp
            | EditorMessage::PageDown
            | EditorMessage::Home(_)
            | EditorMessage::End(_)
            | EditorMessage::CtrlHome
            | EditorMessage::CtrlEnd
            | EditorMessage::MouseClick(_)
            | EditorMessage::ShiftClick(_)
            | EditorMessage::DoubleClick(_)
            | EditorMessage::TripleClick(_)
            | EditorMessage::GotoPosition(..)
    )
}

/// Put the query builder's generated document into the body editor, either
/// replacing what is there or appending it after the existing query.
fn apply_graphql_builder(tab: &mut RequestTabState, replace: bool) -> Task<Message> {
    let built = {
        let Some(schema) = tab.graphql.schema.as_ref() else {
            return Task::none();
        };
        let operation = tab.graphql.operation;
        rustman_core::graphql::build_query(
            schema,
            operation,
            tab.graphql.selection(operation),
            &tab.graphql_operation,
        )
    };
    let Some(built) = built else {
        return Task::none();
    };
    let existing = tab.body_editor.content();
    let text = if replace || existing.trim().is_empty() {
        built
    } else {
        format!("{}\n\n{}", existing.trim_end(), built)
    };
    tab.modified = true;
    let tab_id = tab.id.clone();
    for_tab(&tab_id, tab.replace_body_text(text), RequestMsg::BodyEdited)
}

/// Replace the typed prefix before the cursor with the chosen schema field.
fn accept_graphql_completion(tab: &mut RequestTabState, index: usize) -> Task<Message> {
    let Some(completion) = tab.graphql.completion.clone() else {
        return Task::none();
    };
    let Some(candidate) = completion.candidates.get(index).cloned() else {
        return Task::none();
    };
    let query = tab.body_editor.content();
    let Some((new_query, line, col)) = rustman_core::graphql::apply_completion(
        &query,
        completion.line,
        completion.col,
        completion.replace_chars,
        &candidate.name,
    ) else {
        return Task::none();
    };
    tab.graphql.completion = None;
    tab.modified = true;
    let tab_id = tab.id.clone();
    let replace_task = tab.replace_body_text(new_query);
    let goto_task = tab
        .body_editor
        .update(&iced_code_editor::Message::GotoPosition(line, col));
    for_tab(
        &tab_id,
        Task::batch([replace_task, goto_task]),
        RequestMsg::BodyEdited,
    )
}

pub(super) fn handle(state: &mut AppState, msg: RequestMsg) -> Task<Message> {
    if let RequestMsg::VariableCreated { name, scope } = msg {
        return create_variable(state, &name, scope);
    }
    if matches!(msg, RequestMsg::GraphQlIntrospect) {
        return crate::app::request_ops::introspect_graphql(state);
    }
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

/// Takes one step back (or, `forward`, ahead) in the active tab's history.
/// The tab is unmodified again once it holds what it was last saved as.
fn walk_history(state: &mut AppState, forward: bool) {
    let tab = state.tabs.active_tab_mut();
    if tab.step_history(forward) {
        tab.modified = match &tab.saved_as {
            Some(link) => !crate::app::tree::saved_request(&state.requests, link)
                .is_some_and(|saved| tab.matches_saved(Some(saved))),
            None => !tab.matches_saved(None),
        };
        show_rows_in_bulk_editors(tab);
    }
}

fn oauth2_field_mut(
    tab: &mut RequestTabState,
    field: OAuth2Field,
) -> &mut String {
    use OAuth2Field as F;
    match field {
        F::AuthorizationUrl => &mut tab.oauth2_authorization_url,
        F::AccessTokenUrl => &mut tab.oauth2_access_token_url,
        F::RefreshTokenUrl => &mut tab.oauth2_refresh_token_url,
        F::ClientId => &mut tab.oauth2_client_id,
        F::ClientSecret => &mut tab.oauth2_client_secret,
        F::Scope => &mut tab.oauth2_scope,
        F::Username => &mut tab.oauth2_username,
        F::Password => &mut tab.oauth2_password,
        F::RedirectUri => &mut tab.oauth2_redirect_uri,
        F::TokenId => &mut tab.oauth2_token_id,
        F::TokenPrefix => &mut tab.oauth2_token_prefix,
        F::TokenParam => &mut tab.oauth2_token_param,
        F::AccessToken => &mut tab.oauth2_access_token,
        F::RefreshToken => &mut tab.oauth2_refresh_token,
    }
}

fn oauth2_field_value(tab: &RequestTabState, field: OAuth2Field) -> &str {
    use OAuth2Field as F;
    match field {
        F::AuthorizationUrl => &tab.oauth2_authorization_url,
        F::AccessTokenUrl => &tab.oauth2_access_token_url,
        F::RefreshTokenUrl => &tab.oauth2_refresh_token_url,
        F::ClientId => &tab.oauth2_client_id,
        F::ClientSecret => &tab.oauth2_client_secret,
        F::Scope => &tab.oauth2_scope,
        F::Username => &tab.oauth2_username,
        F::Password => &tab.oauth2_password,
        F::RedirectUri => &tab.oauth2_redirect_uri,
        F::TokenId => &tab.oauth2_token_id,
        F::TokenPrefix => &tab.oauth2_token_prefix,
        F::TokenParam => &tab.oauth2_token_param,
        F::AccessToken => &tab.oauth2_access_token,
        F::RefreshToken => &tab.oauth2_refresh_token,
    }
}

fn aws_v4_field_mut(tab: &mut RequestTabState, field: crate::message::AwsV4Field) -> &mut String {
    use crate::message::AwsV4Field as F;
    match field {
        F::AccessKeyId => &mut tab.aws_access_key_id,
        F::SecretAccessKey => &mut tab.aws_secret_access_key,
        F::SessionToken => &mut tab.aws_session_token,
        F::Region => &mut tab.aws_region,
        F::Service => &mut tab.aws_service,
        F::ProfileName => &mut tab.aws_profile_name,
    }
}

fn aws_v4_field_value(tab: &RequestTabState, field: crate::message::AwsV4Field) -> &str {
    use crate::message::AwsV4Field as F;
    match field {
        F::AccessKeyId => &tab.aws_access_key_id,
        F::SecretAccessKey => &tab.aws_secret_access_key,
        F::SessionToken => &tab.aws_session_token,
        F::Region => &tab.aws_region,
        F::Service => &tab.aws_service,
        F::ProfileName => &tab.aws_profile_name,
    }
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
            // would reset the cursor on every keystroke. When it does match,
            // use its real caret so completion works mid-URL; a direct
            // programmatic UrlChanged falls back to the edit position.
            let cursor = if tab.url_editor.text() == v {
                url_editor_cursor(&v, &tab.url_editor)
            } else {
                cursor_after_edit(&tab.url, &v)
            };
            track_completion(tab, CompletionField::Url, &v, cursor);
            tab.url = v;
            tab.params = sync_params_from_url(&tab.url, &tab.params);
            tab.modified = true;
            show_rows_in_bulk_editors(tab);
        }
        RequestMsg::UrlEdited(action) => {
            tab.revealed = true;
            use iced::widget::text_editor::{Action as UrlAction, Edit as UrlEdit};
            match action {
                // The bar is single-line: Enter never lands.
                UrlAction::Edit(UrlEdit::Enter) => return Task::none(),
                // Pasted curl/HTTPie commands never enter the widget: they go
                // straight to import with their newlines intact (the bar
                // would flatten them, corrupting multi-line bodies). Huge
                // non-command pastes are rejected with a status note instead
                // of freezing the input.
                UrlAction::Edit(UrlEdit::Paste(text)) if paste_bypasses_url_bar(&text) => {
                    return match classify_pasted_command(&text) {
                        PastedCommand::Curl => {
                            handle(state, RequestMsg::ImportCurl(text.to_string()))
                        }
                        PastedCommand::Httpie => {
                            handle(state, RequestMsg::ImportHttpie(text.to_string()))
                        }
                        PastedCommand::Other => {
                            handle(state, RequestMsg::OversizedUrlRejected(text.len()))
                        }
                    };
                }
                UrlAction::Edit(UrlEdit::Paste(text)) => {
                    // URLs are single-line: drop raw line breaks (a trailing
                    // newline from terminal copies is the common case) rather
                    // than growing the bar.
                    let clean = text.replace("\r\n", "").replace(['\r', '\n'], "");
                    tab.url_editor
                        .perform(UrlAction::Edit(UrlEdit::Paste(Arc::new(clean))));
                    let new_url = tab.url_editor.text();
                    return handle(state, RequestMsg::UrlChanged(new_url));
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
                    return Task::none();
                }
            }
        }
        RequestMsg::MethodChanged(m) => {
            if tab.method != m {
                tab.method = m;
                tab.modified = true;
            }
        }
        RequestMsg::TabSelected(t) => {
            tab.active_request_tab = t;
            tab.completion = None;
            tab.graphql.dismiss_completion();
            tab.last_edit_field = None;
        }
        RequestMsg::BodyEdited(msg) => {
            let content_changed = editor_message_edits_content(&msg);
            if content_changed {
                tab.modified = true;
                // A format still running would overwrite what was just typed.
                tab.jobs.cancel(JobKind::Format);
            }
            let task = tab.body_editor.update(&msg);
            // Keep the editor's language in step with what the buffer now holds.
            //
            // The syntax is otherwise fixed at construction, so pasting or typing
            // JSON into a body that was created as plain text (a new tab whose
            // type is still None, or a restored non-JSON request) left it
            // tokenized as text — the "paste JSON and it isn't highlighted"
            // report. `set_syntax` is a no-op when nothing changes, so this only
            // does work on the transition.
            if content_changed {
                // Only the first and last non-space characters decide this, so
                // ask the editor for those rather than calling `content()`
                // (a full buffer copy) on every keystroke. GraphQL is excluded:
                // its queries are brace-delimited too, and tokenizing them as
                // JSON paints the whole buffer as malformed.
                let declared = body_syntax(&tab.body_type);
                let looks_json = declared == "txt"
                    && tab.body_editor.looks_structural()
                    && !matches!(tab.body_type, BodyType::GraphQL);
                let syntax = if declared != "txt" {
                    declared
                } else if looks_json {
                    "json"
                } else {
                    "txt"
                };
                tab.body_editor.set_syntax(syntax);
                tab.refresh_body_json_error();
            }
            if tab.body_type == BodyType::GraphQL {
                if content_changed || editor_message_moves_cursor(&msg) {
                    tab.update_graphql_completion(false);
                } else if matches!(msg, iced_code_editor::Message::CanvasFocusLost) {
                    tab.graphql.dismiss_completion();
                }
            }
            return for_tab(&tab.id, task, RequestMsg::BodyEdited);
        }
        RequestMsg::GraphQLVariablesEdited(msg) => {
            if editor_message_edits_content(&msg) {
                tab.modified = true;
            }
            // Always JSON, never sniffed: this pane only ever holds variables.
            tab.graphql_variables_editor.set_syntax("json");
            let task = tab.graphql_variables_editor.update(&msg);
            return for_tab(&tab.id, task, RequestMsg::GraphQLVariablesEdited);
        }
        RequestMsg::GraphQlOperationChanged(v) => {
            if tab.graphql_operation != v {
                tab.graphql_operation = v;
                tab.modified = true;
            }
        }
        RequestMsg::GraphQlIntrospect => {}
        RequestMsg::GraphQlBuilderFieldToggled(operation, path) => {
            let path: Vec<&str> = path.iter().map(String::as_str).collect();
            tab.graphql.toggle_field(operation, &path);
        }
        RequestMsg::GraphQlBuilderNodeToggled(operation, path) => {
            let path: Vec<&str> = path.iter().map(String::as_str).collect();
            tab.graphql.toggle_expanded(operation, &path);
        }
        RequestMsg::GraphQlBuilderOperationSelected(operation) => {
            tab.graphql.operation = operation;
        }
        RequestMsg::GraphQlBuilderInsert => return apply_graphql_builder(tab, false),
        RequestMsg::GraphQlBuilderReplace => return apply_graphql_builder(tab, true),
        RequestMsg::GraphQlCompletionMoved(delta) => {
            if let Some(completion) = tab.graphql.completion.as_mut() {
                let len = completion.candidates.len();
                if len == 0 {
                    completion.selected = 0;
                } else {
                    let current = completion.selected.min(len - 1) as i32;
                    completion.selected = (current + delta).rem_euclid(len as i32) as usize;
                }
            }
        }
        RequestMsg::GraphQlCompletionAccepted(index) => {
            return accept_graphql_completion(tab, index);
        }
        RequestMsg::GraphQlCompletionAcceptedSelected => {
            let Some(completion) = tab.graphql.completion.as_ref() else {
                return Task::none();
            };
            return accept_graphql_completion(tab, completion.selected);
        }
        RequestMsg::GraphQlCompletionDismissed => {
            tab.graphql.dismiss_completion();
        }
        RequestMsg::PreRequestScriptEdited(msg) => {
            if editor_message_edits_content(&msg) {
                tab.modified = true;
            }
            let task = tab.pre_request_editor.update(&msg);
            return for_tab(&tab.id, task, RequestMsg::PreRequestScriptEdited);
        }
        RequestMsg::PostResponseScriptEdited(msg) => {
            if editor_message_edits_content(&msg) {
                tab.modified = true;
            }
            let task = tab.post_response_editor.update(&msg);
            return for_tab(&tab.id, task, RequestMsg::PostResponseScriptEdited);
        }
        RequestMsg::TestScriptEdited(msg) => {
            if editor_message_edits_content(&msg) {
                tab.modified = true;
            }
            let task = tab.test_editor.update(&msg);
            return for_tab(&tab.id, task, RequestMsg::TestScriptEdited);
        }
        RequestMsg::VarAdded => {
            tab.request_vars
                .push(crate::domain::environment::EnvVariable::new(String::new(), String::new()));
            tab.modified = true;
        }
        RequestMsg::VarRemoved(id) => {
            if let Some(i) = tab.request_vars.iter().position(|v| v.id == id) {
                tab.request_vars.remove(i);
                tab.modified = true;
                if completion_references(&tab.completion, &id) {
                    tab.completion = None;
                }
            }
        }
        RequestMsg::VarToggled(id) => {
            if let Some(row) = var_mut(&mut tab.request_vars, &id) {
                row.enabled = !row.enabled;
                tab.modified = true;
            }
        }
        RequestMsg::VarKeyChanged(id, v) => {
            let field = CompletionField::RequestVarKey(id.clone());
            let old = field_text(tab, &field).unwrap_or_default().to_owned();
            if let Some(row) = var_mut(&mut tab.request_vars, &id) {
                row.key = v.clone();
                tab.modified = true;
            }
            track_text_field_change(tab, field, &old, &v);
        }
        RequestMsg::VarValueChanged(id, v) => {
            let field = CompletionField::RequestVarValue(id.clone());
            let old = field_text(tab, &field).unwrap_or_default().to_owned();
            if let Some(row) = var_mut(&mut tab.request_vars, &id) {
                row.value = v.clone();
                tab.modified = true;
            }
            track_text_field_change(tab, field, &old, &v);
        }
        RequestMsg::VarKindChanged(id, kind) => {
            if let Some(row) = var_mut(&mut tab.request_vars, &id) {
                row.kind = kind;
                tab.modified = true;
            }
        }
        RequestMsg::VarSecretToggled(id) => {
            if let Some(row) = var_mut(&mut tab.request_vars, &id) {
                row.secret = !row.secret;
                tab.modified = true;
            }
        }
        RequestMsg::VarDescriptionChanged(id, v) => {
            if let Some(row) = var_mut(&mut tab.request_vars, &id) {
                row.description = v;
                tab.modified = true;
            }
        }
        RequestMsg::CompletionRequested => {
            if tab.active_request_tab == crate::message::RequestTab::Body
                && tab.body_type == BodyType::GraphQL
                && tab.body_editor.has_keyboard_focus()
                && tab.graphql.schema.is_some()
            {
                tab.update_graphql_completion(true);
                return Task::none();
            }
            let field = tab.last_edit_field.clone().unwrap_or(CompletionField::Url);
            let (query, cursor) = field_query(tab, &field).unwrap_or_default();
            tab.completion = Some(Completion {
                field,
                query,
                selected: 0,
                cursor,
            });
        }
        RequestMsg::CompletionMoved(delta) => {
            let len = {
                let tab = state.tabs.active_tab();
                let env = state.environments.iter().find(|e| e.is_active);
                let scope = state.scope_for_tab(tab, env);
                crate::ui::request::completion::matching(tab, &scope).len()
            };
            if let Some(completion) = state.tabs.active_tab_mut().completion.as_mut() {
                if len == 0 {
                    completion.selected = 0;
                } else {
                    let current = completion.selected.min(len - 1) as i32;
                    completion.selected = (current + delta).rem_euclid(len as i32) as usize;
                }
            }
        }
        RequestMsg::CompletionAcceptedSelected => {
            let pick = {
                let tab = state.tabs.active_tab();
                let Some(completion) = tab.completion.as_ref() else {
                    return Task::none();
                };
                let env = state.environments.iter().find(|e| e.is_active);
                let scope = state.scope_for_tab(tab, env);
                let entries = crate::ui::request::completion::matching(tab, &scope);
                entries
                    .get(completion.selected.min(entries.len().saturating_sub(1)))
                    .map(|entry| entry.name.clone())
            };
            let Some(name) = pick else {
                state.tabs.active_tab_mut().completion = None;
                return Task::none();
            };
            return handle(state, RequestMsg::CompletionAccepted(name));
        }
        RequestMsg::CompletionDismissed => {
            state.tabs.active_tab_mut().completion = None;
        }
        RequestMsg::UrlHovered(Some(x)) => {
            state.chrome.url_hover_x = Some(x);
        }
        RequestMsg::UrlHovered(None) => {}
        RequestMsg::UrlHoverExited => {
            if state.chrome.open_menu != Some(crate::message::MenuId::UndefinedVariable) {
                state.chrome.url_hover_x = None;
            }
        }
        RequestMsg::CompletionAccepted(name) => {
            let (field, cursor) = match tab.completion.as_ref() {
                Some(completion) => (completion.field.clone(), completion.cursor),
                None => {
                    let field = tab
                        .last_edit_field
                        .clone()
                        .unwrap_or(CompletionField::Url);
                    let cursor = field_query(tab, &field).map_or(0, |(_, cursor)| cursor);
                    (field, cursor)
                }
            };
            tab.completion = None;
            tab.last_edit_field = Some(field.clone());
            apply_completion(tab, &field, &name, cursor);
        }
        RequestMsg::VariableMenuOpened(name) => {
            state.chrome.open_menu = Some(crate::message::MenuId::UndefinedVariable);
            state.chrome.variable_menu_name = Some(name);
        }
        RequestMsg::VariableCreated { .. } => {}
        RequestMsg::TimeoutChanged(v) => {
            tab.timeout_text = v;
            // A blank field means "use the global timeout".
            tab.timeout_ms = parse_ms(&tab.timeout_text);
            tab.modified = true;
        }
        RequestMsg::TagsChanged(v) => {
            tab.tags_text = v;
            tab.modified = true;
        }
        RequestMsg::FollowRedirectsToggled => {
            // `None` (inherit the app's "follow") → off; off → inherit; a
            // pinned on → off.
            tab.follow_redirects = match tab.follow_redirects {
                None => Some(false),
                Some(false) => None,
                Some(true) => Some(false),
            };
            tab.modified = true;
        }
        RequestMsg::MaxRedirectsChanged(v) => {
            tab.max_redirects_text = v;
            tab.max_redirects = tab.max_redirects_text.trim().parse::<usize>().ok();
            tab.modified = true;
        }
        RequestMsg::EncodeUrlToggled => {
            tab.encode_url = Some(!tab.encode_url.unwrap_or(false));
            tab.modified = true;
        }
        RequestMsg::AcceptInvalidCertsToggled => {
            let collection_id = tab.collection_id().map(str::to_owned);
            let inherited = collection_id
                .as_deref()
                .and_then(|id| {
                    state
                        .collections
                        .iter()
                        .find(|c| c.id == id)
                        .and_then(|c| c.settings_or_default().accept_invalid_certs)
                })
                .unwrap_or(state.tls_options.accept_invalid_certs);
            let effective = tab.accept_invalid_certs.unwrap_or(inherited);
            let next = Some(!effective);
            if tab.accept_invalid_certs != next {
                tab.accept_invalid_certs = next;
                tab.modified = true;
            }
        }
        RequestMsg::AcceptInvalidCertsReset => {
            if tab.accept_invalid_certs.take().is_some() {
                tab.modified = true;
            }
        }
        RequestMsg::ForTab(..) => {}
        RequestMsg::NewTab => {
            state.collection_page = None;
            state.example_view = None;
            state.tabs.new_tab();
            return super::app_msg::focus_url_bar(state);
        }
        RequestMsg::CloseTab(id) => {
            request_close(state, id);
            if state.tabs.shows_start() {
                state.chrome.open_menu = None;
            }
            return Task::none();
        }
        RequestMsg::CloseTabFromMenu(id) => {
            if state.chrome.open_menu == Some(crate::message::MenuId::OpenTabs) {
                state.chrome.keep_tabs_menu_open = true;
            }
            request_close(state, id);
            if state.tabs.shows_start() {
                state.chrome.open_menu = None;
            }
            return Task::none();
        }
        RequestMsg::CloseCurrentTab => {
            let id = state.tabs.active_tab().id.clone();
            request_close(state, id);
            if state.tabs.shows_start() {
                state.chrome.open_menu = None;
            }
            return Task::none();
        }
        RequestMsg::ConfirmCloseTab => {
            if let Some(id) = state.close_confirm_tab.take() {
                state.tabs.close(&id);
                if state.tabs.shows_start() {
                    state.chrome.open_menu = None;
                    state.chrome.keep_tabs_menu_open = false;
                }
            }
            return Task::none();
        }
        RequestMsg::CancelCloseTab => {
            state.close_confirm_tab = None;
            return Task::none();
        }
        RequestMsg::SwitchTab(i) => {
            state.collection_page = None;
            state.example_view = None;
            state.tabs.switch_to(i);
            return Task::none();
        }
        RequestMsg::Send => return send(state),
        RequestMsg::HeaderAdded => {
            tab.headers
                .push(crate::domain::request::KeyValue::new_empty());
            tab.modified = true;
        }
        // A row removed since the message was made (a double click on ×)
        // is gone: its messages change nothing.
        RequestMsg::HeaderRemoved(id) => {
            if let Some(i) = tab.headers.iter().position(|h| h.id == id) {
                tab.headers.remove(i);
                tab.modified = true;
            }
        }
        RequestMsg::HeaderToggled(id) => {
            if let Some(header) = row_mut(&mut tab.headers, &id) {
                header.enabled = !header.enabled;
                tab.modified = true;
            }
        }
        RequestMsg::HeaderKeyChanged(id, v) => {
            let field = CompletionField::HeaderKey(id.clone());
            let old = field_text(tab, &field).unwrap_or_default().to_owned();
            if let Some(header) = row_mut(&mut tab.headers, &id) {
                header.key = v.clone();
                tab.modified = true;
            }
            track_text_field_change(tab, field, &old, &v);
        }
        RequestMsg::HeaderValueChanged(id, v) => {
            let field = CompletionField::HeaderValue(id.clone());
            let old = field_text(tab, &field).unwrap_or_default().to_owned();
            if let Some(header) = row_mut(&mut tab.headers, &id) {
                header.value = v.clone();
                tab.modified = true;
            }
            track_text_field_change(tab, field, &old, &v);
        }
        RequestMsg::ParamAppended(field, text) => {
            let _ = handle(state, RequestMsg::ParamAdded);
            let row = state.tabs.active_tab().params.last().map(|p| p.id.clone()).unwrap_or_default();
            let focus = focus_cell(&row, field);
            let edited = type_into_added_row(state, match field {
                crate::message::KvField::Key => RequestMsg::ParamKeyChanged(row, text),
                crate::message::KvField::Value => RequestMsg::ParamValueChanged(row, text),
            });
            return Task::batch([edited, focus]);
        }
        RequestMsg::HeaderAppended(field, text) => {
            let _ = handle(state, RequestMsg::HeaderAdded);
            let row = state.tabs.active_tab().headers.last().map(|h| h.id.clone()).unwrap_or_default();
            let focus = focus_cell(&row, field);
            let edited = type_into_added_row(state, match field {
                crate::message::KvField::Key => RequestMsg::HeaderKeyChanged(row, text),
                crate::message::KvField::Value => RequestMsg::HeaderValueChanged(row, text),
            });
            return Task::batch([edited, focus]);
        }
        RequestMsg::ParamAdded => {
            tab.params
                .push(crate::domain::request::KeyValue::new_empty());
            tab.modified = true;
        }
        RequestMsg::ParamRemoved(id) => {
            if let Some(i) = tab.params.iter().position(|p| p.id == id) {
                tab.params.remove(i);
                sync_url_to_params(tab);
            }
        }
        RequestMsg::ParamToggled(id) => {
            if let Some(param) = row_mut(&mut tab.params, &id) {
                param.enabled = !param.enabled;
                sync_url_to_params(tab);
            }
        }
        RequestMsg::ParamKeyChanged(id, v) => {
            let field = CompletionField::ParamKey(id.clone());
            let old = field_text(tab, &field).unwrap_or_default().to_owned();
            if let Some(param) = row_mut(&mut tab.params, &id) {
                param.key = v.clone();
                sync_url_to_params(tab);
            }
            track_text_field_change(tab, field, &old, &v);
        }
        RequestMsg::ParamValueChanged(id, v) => {
            let field = CompletionField::ParamValue(id.clone());
            let old = field_text(tab, &field).unwrap_or_default().to_owned();
            if let Some(param) = row_mut(&mut tab.params, &id) {
                param.value = v.clone();
                sync_url_to_params(tab);
            }
            track_text_field_change(tab, field, &old, &v);
        }
        RequestMsg::HeadersBulkToggle => {
            toggle_bulk_editor(&mut tab.headers_bulk, &tab.headers, false);
        }
        RequestMsg::HeadersBulkEdited(action) => {
            if let Some(content) = &mut tab.headers_bulk {
                let edits = action.is_edit();
                content.perform(action);
                if edits {
                    tab.headers = parse_bulk_kv(&content.text(), false);
                    tab.modified = true;
                }
            }
        }
        RequestMsg::ParamsBulkToggle => {
            toggle_bulk_editor(&mut tab.params_bulk, &tab.params, true);
        }
        RequestMsg::ParamsBulkEdited(action) => {
            if let Some(content) = &mut tab.params_bulk {
                let edits = action.is_edit();
                content.perform(action);
                if edits {
                    tab.params = parse_bulk_kv(&content.text(), true);
                    let url = sync_url_from_params(&tab.url, &tab.params);
                    tab.set_url(url);
                    tab.modified = true;
                }
            }
        }
        RequestMsg::BearerTokenChanged(v) => {
            tab.bearer_token = v;
            tab.modified = true;
        }
        RequestMsg::BasicUserChanged(v) => {
            tab.basic_user = v;
            tab.modified = true;
        }
        RequestMsg::BasicPassChanged(v) => {
            tab.basic_pass = v;
            tab.modified = true;
        }
        RequestMsg::ApiKeyNameChanged(v) => {
            tab.api_key_name = v;
            tab.modified = true;
        }
        RequestMsg::ApiKeyValueChanged(v) => {
            tab.api_key_value = v;
            tab.modified = true;
        }
        RequestMsg::AuthTypeChanged(v) => {
            if let Ok(a) = v.parse()
                && tab.auth_type != a {
                    tab.auth_type = a;
                    tab.modified = true;
                }
        }
        RequestMsg::CookieStringChanged(v) => {
            tab.cookie_string = v;
            tab.modified = true;
        }
        RequestMsg::JwtSecretChanged(v) => {
            tab.jwt_secret = v;
            tab.modified = true;
        }
        RequestMsg::JwtSubjectChanged(v) => {
            tab.jwt_subject = v;
            tab.modified = true;
        }
        RequestMsg::JwtAlgoChanged(v) => {
            if tab.jwt_algo != v {
                tab.jwt_algo = v;
                tab.modified = true;
            }
        }
        RequestMsg::WsseUsernameChanged(v) => {
            tab.wsse_username = v;
            tab.modified = true;
        }
        RequestMsg::WssePasswordChanged(v) => {
            tab.wsse_password = v;
            tab.modified = true;
        }
        RequestMsg::DigestUsernameChanged(v) => {
            tab.digest_username = v;
            tab.modified = true;
        }
        RequestMsg::DigestPasswordChanged(v) => {
            tab.digest_password = v;
            tab.modified = true;
        }
        RequestMsg::NtlmUsernameChanged(v) => {
            tab.ntlm_username = v;
            tab.modified = true;
        }
        RequestMsg::NtlmPasswordChanged(v) => {
            tab.ntlm_password = v;
            tab.modified = true;
        }
        RequestMsg::NtlmDomainChanged(v) => {
            tab.ntlm_domain = v;
            tab.modified = true;
        }
        RequestMsg::OAuth2GrantChanged(v) => {
            let grant = v.parse().unwrap_or_default();
            if tab.oauth2_grant != grant {
                tab.oauth2_grant = grant;
                tab.modified = true;
            }
        }
        RequestMsg::OAuth2FieldChanged(field, v) => {
            *oauth2_field_mut(tab, field) = v;
            tab.modified = true;
        }
        RequestMsg::OAuth2PlacementChanged(v) => {
            let placement = v.parse().unwrap_or_default();
            if tab.oauth2_token_placement != placement {
                tab.oauth2_token_placement = placement;
                tab.modified = true;
            }
        }
        RequestMsg::OAuth2AutoFetchToggled => {
            tab.oauth2_auto_fetch = !tab.oauth2_auto_fetch;
            tab.modified = true;
        }
        RequestMsg::OAuth2AutoRefreshToggled => {
            tab.oauth2_auto_refresh = !tab.oauth2_auto_refresh;
            tab.modified = true;
        }
        RequestMsg::OAuth2ExtraParams(action) => {
            use crate::message::OAuth2ExtraParamAction as A;
            match action {
                A::Appended(field, text) => {
                    tab.oauth2_extra_params
                        .push(crate::domain::request::KeyValue::new_empty());
                    let row = tab.oauth2_extra_params.last_mut().expect("just pushed");
                    match field {
                        KvField::Key => row.key = text,
                        KvField::Value => row.value = text,
                    }
                    let id = row.id.clone();
                    tab.last_edit = Some(match field {
                        KvField::Key => EditKind::OAuth2ExtraKey(id.clone()),
                        KvField::Value => EditKind::OAuth2ExtraValue(id.clone()),
                    });
                    tab.modified = true;
                    return crate::app::oauth2::focus_row(&id, field);
                }
                A::Toggled(id) => {
                    if let Some(row) = row_mut(&mut tab.oauth2_extra_params, &id) {
                        row.enabled = !row.enabled;
                        tab.modified = true;
                    }
                }
                A::KeyChanged(id, v) => {
                    if let Some(row) = row_mut(&mut tab.oauth2_extra_params, &id) {
                        row.key = v;
                        tab.modified = true;
                    }
                }
                A::ValueChanged(id, v) => {
                    if let Some(row) = row_mut(&mut tab.oauth2_extra_params, &id) {
                        row.value = v;
                        tab.modified = true;
                    }
                }
                A::Removed(id) => {
                    if let Some(i) = tab.oauth2_extra_params.iter().position(|r| r.id == id) {
                        tab.oauth2_extra_params.remove(i);
                        tab.modified = true;
                    }
                }
            }
        }
        RequestMsg::OAuth2FetchToken => {
            let tab_id = state.tabs.active_tab().id.clone();
            let resolved = crate::app::oauth2::resolved_tab_oauth2(state, state.tabs.active_tab());
            let Some(resolved) = resolved else {
                state.status_message = Some("Fill in the OAuth 2.0 settings first.".to_owned());
                return Task::none();
            };
            return crate::app::oauth2::fetch_task(
                state,
                resolved,
                OAuth2TokenTarget::Request(tab_id),
            );
        }
        RequestMsg::OAuth2ClearCache => {
            crate::app::oauth2::forget_tab_token(state, state.tabs.active_tab());
            let tab = state.tabs.active_tab_mut();
            tab.oauth2_access_token.clear();
            tab.oauth2_refresh_token.clear();
            tab.oauth2_expires_at = 0;
            tab.modified = true;
            state.status_message = Some("OAuth 2.0 token cache cleared".to_owned());
        }
        RequestMsg::AwsV4FieldChanged(field, v) => {
            *aws_v4_field_mut(tab, field) = v;
            tab.modified = true;
        }
        RequestMsg::FormFieldTypeToggled(id) => {
            use crate::domain::request::FormFieldType;
            if tab.body_type == BodyType::FormUrlEncoded {
                return Task::none();
            }
            if let Some(field) = tab.form_fields.iter_mut().find(|f| f.id == id) {
                field.field_type = if field.field_type == FormFieldType::Text {
                    FormFieldType::File
                } else {
                    FormFieldType::Text
                };
                tab.modified = true;
            }
        }
        RequestMsg::FormFieldPickFile(field_id) => {
            // The dialog is async: rows and tabs may change before the user
            // picks, so the result is addressed by ids, not by position.
            if !tab.form_fields.iter().any(|f| f.id == field_id) {
                return Task::none();
            }
            let tab_id = tab.id.clone();
            return Task::perform(
                async move {
                    let file = rfd::AsyncFileDialog::new().set_title("Select file").pick_file().await?;
                    Some(read_upload(file.path()).await)
                },
                move |picked| match picked {
                    Some(file) => Message::Request(RequestMsg::FormFieldFilePicked {
                        tab_id,
                        field_id,
                        pasted_path: None,
                        file,
                    }),
                    None => Message::App(AppMsg::Noop),
                },
            );
        }
        RequestMsg::FormFieldFilePicked { tab_id, field_id, pasted_path, file } => {
            attach_upload(state, &tab_id, &field_id, pasted_path, file);
        }
        RequestMsg::WsMessageChanged(v) => tab.ws.draft = v,
        RequestMsg::WsConnect => {
            let env = state.environments.iter().find(|e| e.is_active);
            let scope = state.scope_for_tab(state.tabs.active_tab(), env);
            let tab = state.tabs.active_tab_mut();
            tab.ws.url = rustman_core::template::resolve_url_in(&tab.url, &scope);
            tab.ws.connecting = true;
            tab.ws.connected = false;
            tab.ws.messages.clear();
        }
        RequestMsg::WsDisconnect => {
            tab.ws.outgoing_tx = None;
            tab.ws.connected = false;
            tab.ws.connecting = false;
        }
        RequestMsg::WsSend => {
            if let Some(tx) = tab.ws.outgoing_tx.clone() {
                let msg = std::mem::take(&mut tab.ws.draft);
                tab.ws.messages.push(crate::state::tabs::WsMessage::text(&msg, crate::state::tabs::WsFrame::Sent));
                return Task::perform(
                    async move {
                        let _ = tx.send(msg).await;
                    },
                    |_| Message::App(AppMsg::Noop),
                );
            }
        }
        RequestMsg::ImportCurl(cmd) => return import_command(state, cmd, curl::parse),
        RequestMsg::ImportHttpie(cmd) => return import_command(state, cmd, httpie::parse),
        RequestMsg::ImportCommandParsed { tab_id, parsed, cmd_len } => {
            state.importing = false;
            let Some(target) = state.tabs.get_mut(&tab_id) else {
                state.status_message =
                    Some("The tab was closed before the command finished importing.".to_owned());
                return Task::none();
            };
            let (status, reads) = import_into(target, parsed, cmd_len);
            state.status_message = Some(status);
            return reads;
        }
        RequestMsg::ImportCommandFailed(reason) => {
            state.importing = false;
            state.status_message = Some(format!("Couldn't import the command: {reason}."));
        }
        RequestMsg::OversizedUrlRejected(len) => {
            state.status_message = Some(format!(
                "Dropped {} of text: not a curl/HTTPie command, and too large for the URL bar. Use Import for huge commands.",
                human_size(len),
            ));
        }
        RequestMsg::OpenImportDialog => {
            state.import_dialog_open = true;
        }
        RequestMsg::CloseImportDialog => {
            state.import_dialog_open = false;
            state.url_import.stop();
        }
        RequestMsg::ImportFromClipboard => {
            let tab_id = tab.id.clone();
            state.import_dialog_open = false;
            state.importing = true;
            state.status_message = Some("Reading clipboard…".to_owned());
            return iced::clipboard::read().map(move |text| {
                Message::Request(RequestMsg::ImportClipboardText { tab_id: tab_id.clone(), text })
            });
        }
        RequestMsg::ImportClipboardText { tab_id, text } => {
            let Some(text) = text else {
                state.importing = false;
                state.status_message = Some("Clipboard is empty.".to_owned());
                return Task::none();
            };
            return import_pasted_text(state, tab_id, text);
        }
        RequestMsg::ImportFromFile => {
            let tab_id = tab.id.clone();
            state.import_dialog_open = false;
            state.importing = true;
            state.status_message = Some("Choose a file holding the command…".to_owned());
            return Task::perform(
                async move {
                    let file = rfd::AsyncFileDialog::new()
                        .set_title("Import curl / HTTPie command")
                        .pick_file()
                        .await;
                    let file = file?;
                    let name = file.file_name();
                    let bytes = crate::services::files::read_capped(file.path(), IMPORT_FILE_LIMIT)
                        .await
                        .map_err(|e| e.describe(&name, IMPORT_FILE_LIMIT));
                    Some((name, bytes))
                },
                move |file| Message::Request(RequestMsg::ImportFileReady { tab_id, file }),
            );
        }
        RequestMsg::ImportFileReady { tab_id, file } => {
            let Some((name, bytes)) = file else {
                state.importing = false;
                state.status_message = None;
                return Task::none();
            };
            let bytes = match bytes {
                Ok(bytes) => bytes,
                Err(e) => {
                    state.importing = false;
                    state.status_message = Some(e);
                    return Task::none();
                }
            };
            match String::from_utf8(bytes) {
                Ok(mut text) => {
                    // A byte order mark, as Windows editors write, would hide
                    // the program name.
                    if text.starts_with('\u{feff}') {
                        text.drain(..'\u{feff}'.len_utf8());
                    }
                    return import_pasted_text(state, tab_id, text);
                }
                Err(_) => {
                    state.importing = false;
                    state.status_message =
                        Some(format!("{name} is not valid text — nothing imported."));
                    return Task::none();
                }
            }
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
        RequestMsg::ExportCurl => {
            return open_codegen(state, crate::services::codegen::Target::Curl);
        }
        RequestMsg::OpenCodeGenerator => {
            return open_codegen(state, state.chrome.codegen_target);
        }
        RequestMsg::CodegenTargetChanged(target) => {
            return open_codegen(state, target);
        }
        RequestMsg::CodegenKeepVariablesToggled => {
            state.chrome.codegen_keep_variables = !state.chrome.codegen_keep_variables;
            match export_code(state, state.chrome.codegen_target) {
                Ok(snippet) => state.codegen_snippet = snippet,
                Err(err) => state.status_message = Some(err),
            }
        }
        RequestMsg::CloseCodegenModal => {
            state.codegen_open = false;
        }
        RequestMsg::CopyCodegenToClipboard => {
            let snippet = state.codegen_snippet.clone();
            let target = state.chrome.codegen_target;
            state.status_message = Some(
                if target == crate::services::codegen::Target::Curl {
                    "cURL command copied!".to_owned()
                } else {
                    "Code snippet copied!".to_owned()
                },
            );
            return iced::clipboard::write::<Message>(snippet);
        }
        RequestMsg::BodyTypeChanged(b) => {
            if tab.body_type != b {
                tab.body_type = b;
                // The editor's syntax is fixed at construction; re-language it
                // so switching to JSON highlights an existing buffer.
                tab.body_editor.set_syntax(body_syntax(&tab.body_type));
                tab.graphql.dismiss_completion();
                tab.modified = true;
                tab.refresh_body_json_error();
            }
        }
        RequestMsg::FormFieldAdded => {
            use crate::domain::request::{FormField, FormFieldType};
            tab.form_fields.push(FormField {
                id: uuid::Uuid::new_v4().to_string(),
                key: String::new(),
                value: String::new(),
                field_type: FormFieldType::Text,
                enabled: true,
                file_name: None,
                file_data: None,
                mime_type: None,
            });
            tab.modified = true;
        }
        RequestMsg::FormFieldAppended(field, text) => {
            let _ = handle(state, RequestMsg::FormFieldAdded);
            let row = state.tabs.active_tab().form_fields.last().map(|f| f.id.clone()).unwrap_or_default();
            let focus = focus_cell(&row, field);
            let edited = type_into_added_row(state, match field {
                crate::message::KvField::Key => RequestMsg::FormFieldKeyChanged(row, text),
                crate::message::KvField::Value => RequestMsg::FormFieldValueChanged(row, text),
            });
            return Task::batch([edited, focus]);
        }
        RequestMsg::FormFieldToggled(id) => {
            if let Some(f) = tab.form_fields.iter_mut().find(|f| f.id == id) {
                f.enabled = !f.enabled;
                tab.modified = true;
            }
        }
        RequestMsg::FormFieldRemoved(id) => {
            if let Some(i) = tab.form_fields.iter().position(|f| f.id == id) {
                tab.drop_form_expand(&id);
                tab.form_fields.remove(i);
                tab.modified = true;
            }
        }
        RequestMsg::FormFieldKeyChanged(id, v) => {
            if let Some(f) = tab.form_fields.iter_mut().find(|f| f.id == id) {
                f.key = v;
                tab.modified = true;
            }
        }
        RequestMsg::FormFieldValueChanged(id, v) => {
            if let Some(f) = tab.form_fields.iter_mut().find(|f| f.id == id) {
                f.value = v;
                tab.modified = true;
            }
        }
        RequestMsg::FormValueExpandToggled(id) => {
            tab.toggle_form_expand(&id);
        }
        RequestMsg::FormValuePagePrev(id) => {
            tab.turn_form_page(&id, false);
        }
        RequestMsg::FormValuePageNext(id) => {
            tab.turn_form_page(&id, true);
        }
        RequestMsg::FormValueEdited(id, message) => {
            let (task, _changed) = tab.update_form_viewer(&id, &message);
            return for_tab(&tab.id, task, move |m| RequestMsg::FormValueEdited(id.clone(), m));
        }
        RequestMsg::FormValueCopy(id) => {
            let body = tab
                .form_fields
                .iter()
                .find(|f| f.id == id)
                .map(|f| f.value.clone())
                .unwrap_or_default();
            state.status_message = Some("Copied!".to_owned());
            return iced::clipboard::write::<Message>(body);
        }
        RequestMsg::ApiKeyLocationChanged(v) => {
            if let Ok(loc) = v.parse()
                && tab.api_key_location != loc {
                    tab.api_key_location = loc;
                    tab.modified = true;
                }
        }
        RequestMsg::Abort => {
            tab.jobs.cancel(JobKind::Request);
            tab.sse.stop();
            tab.is_loading = false;
        }
        RequestMsg::CommentToggle => return toggle_comments(tab),
        RequestMsg::ToggleBasicPassVisibility => {
            tab.show_basic_pass = !tab.show_basic_pass;
        }
    }
    Task::none()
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
        RequestTab::Scripts if tab.post_response_editor.has_keyboard_focus() => {
            tab.modified = true;
            toggle(&mut tab.post_response_editor)
                .map(|m| Message::Request(RequestMsg::PostResponseScriptEdited(m)))
        }
        RequestTab::Scripts if tab.pre_request_editor.has_keyboard_focus() => {
            tab.modified = true;
            toggle(&mut tab.pre_request_editor).map(|m| Message::Request(RequestMsg::PreRequestScriptEdited(m)))
        }
        _ => Task::none(),
    }
}

/// What an incoming message means for the undo history.
enum EditClass {
    /// Changes nothing a step restores (navigation, undo/redo itself, a
    /// pick of what is already picked, a row already gone, …).
    Skip,
    /// Ends a run of typing without recording: a send, a sub-tab switch, or
    /// a paste about to land as a step of its own.
    Break,
    /// A text edit; consecutive edits of the same kind collapse into one entry.
    Coalesce(EditKind, Keeps),
    /// A structural edit (add/remove/toggle/pick) or a paste; always its own entry.
    Discrete(Keeps),
    /// Body text changed in an editor with its own history. Recorded only
    /// while a step would restore body text: undoing an import then reverts
    /// the import alone.
    BodyText,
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

/// Record an undo checkpoint of the request fields *before* a mutating message is
/// applied, coalescing runs of keystrokes in one field into a single entry.
/// Returns whether the message is a paste, which typing after it must not join.
fn record_undo(tab: &mut RequestTabState, msg: &RequestMsg) -> bool {
    match edit_class(tab, msg) {
        EditClass::Skip => {}
        EditClass::Break => tab.last_edit = None,
        EditClass::Coalesce(kind, keeps) => {
            if tab.last_edit.as_ref() != Some(&kind) {
                tab.checkpoint(keeps);
                tab.last_edit = Some(kind);
            }
        }
        EditClass::Discrete(keeps) => {
            tab.checkpoint(keeps);
            tab.last_edit = None;
        }
        EditClass::BodyText => {
            if tab.last_edit != Some(EditKind::Body) {
                if tab.history_restores_body() {
                    tab.checkpoint(Keeps::Body);
                }
                tab.last_edit = Some(EditKind::Body);
            }
        }
    }
    use iced::widget::text_editor::{Action, Edit};
    matches!(msg, RequestMsg::Pasted(_) | RequestMsg::UrlEdited(Action::Edit(Edit::Paste(_))))
}

/// Lands what was typed into a table's placeholder row in the row that made:
/// the step that added the row also takes that typing and what follows it.
fn type_into_added_row(state: &mut AppState, edit: RequestMsg) -> Task<Message> {
    let tab = state.tabs.active_tab_mut();
    if let EditClass::Coalesce(kind, _) = edit_class(tab, &edit) {
        tab.last_edit = Some(kind);
    }
    handle(state, edit)
}

fn edit_class(tab: &RequestTabState, msg: &RequestMsg) -> EditClass {
    use crate::domain::request::{ApiKeyLocation, AuthType, KeyValue, OAuth2Grant, TokenPlacement};
    use EditClass::{Break, Coalesce, Discrete, Skip};
    use EditKind as K;
    use RequestMsg as M;
    use iced::widget::text_editor::{Action, Edit};
    fn row<'a>(rows: &'a [KeyValue], id: &str) -> Option<&'a KeyValue> {
        rows.iter().find(|r| r.id == id)
    }
    let typed = |now: &str, new: &str, kind: EditKind, keeps: Keeps| if now == new { Skip } else { Coalesce(kind, keeps) };
    let field = |now: &str, new: &str, kind: EditKind| typed(now, new, kind, Keeps::Fields);
    let picked = |changes: bool, keeps: Keeps| if changes { Discrete(keeps) } else { Skip };
    let bulk = |open: bool, action: &Action, kind: EditKind| match action {
        _ if !open => Skip,
        Action::Edit(Edit::Paste(_)) => Discrete(Keeps::Fields),
        action if action.is_edit() => Coalesce(kind, Keeps::Fields),
        _ => Skip,
    };
    let form = |id: &str| tab.form_fields.iter().find(|f| f.id == id);
    let var = |id: &str| tab.request_vars.iter().find(|v| v.id == id);
    match msg {
        M::UrlChanged(v) => field(&tab.url, v, K::Url),
        // The edit lands through `UrlChanged`; an imported command
        // checkpoints itself.
        M::UrlEdited(Action::Edit(Edit::Paste(_))) | M::Pasted(_) | M::Send | M::TabSelected(_) => Break,
        M::MethodChanged(m) => picked(tab.method != *m, Keeps::Fields),
        M::HeaderAdded | M::ParamAdded => Discrete(Keeps::Fields),
        M::HeaderRemoved(id) | M::HeaderToggled(id) => picked(row(&tab.headers, id).is_some(), Keeps::Fields),
        M::ParamRemoved(id) | M::ParamToggled(id) => picked(row(&tab.params, id).is_some(), Keeps::Fields),
        M::HeaderKeyChanged(id, v) => row(&tab.headers, id).map_or(Skip, |r| field(&r.key, v, K::HeaderKey(id.clone()))),
        M::HeaderValueChanged(id, v) => row(&tab.headers, id).map_or(Skip, |r| field(&r.value, v, K::HeaderValue(id.clone()))),
        M::ParamKeyChanged(id, v) => row(&tab.params, id).map_or(Skip, |r| field(&r.key, v, K::ParamKey(id.clone()))),
        M::ParamValueChanged(id, v) => row(&tab.params, id).map_or(Skip, |r| field(&r.value, v, K::ParamValue(id.clone()))),
        M::HeadersBulkEdited(action) => bulk(tab.headers_bulk.is_some(), action, K::HeadersBulk),
        M::ParamsBulkEdited(action) => bulk(tab.params_bulk.is_some(), action, K::ParamsBulk),
        M::BearerTokenChanged(v) => field(&tab.bearer_token, v, K::Bearer),
        M::BasicUserChanged(v) => field(&tab.basic_user, v, K::BasicUser),
        M::BasicPassChanged(v) => field(&tab.basic_pass, v, K::BasicPass),
        M::ApiKeyNameChanged(v) => field(&tab.api_key_name, v, K::ApiKeyName),
        M::ApiKeyValueChanged(v) => field(&tab.api_key_value, v, K::ApiKeyValue),
        M::CookieStringChanged(v) => field(&tab.cookie_string, v, K::Cookie),
        M::JwtSecretChanged(v) => field(&tab.jwt_secret, v, K::JwtSecret),
        M::JwtSubjectChanged(v) => field(&tab.jwt_subject, v, K::JwtSubject),
        M::JwtAlgoChanged(v) => picked(tab.jwt_algo != *v, Keeps::Fields),
        M::WsseUsernameChanged(v) => field(&tab.wsse_username, v, K::WsseUsername),
        M::WssePasswordChanged(v) => field(&tab.wsse_password, v, K::WssePassword),
        M::DigestUsernameChanged(v) => field(&tab.digest_username, v, K::DigestUsername),
        M::DigestPasswordChanged(v) => field(&tab.digest_password, v, K::DigestPassword),
        M::NtlmUsernameChanged(v) => field(&tab.ntlm_username, v, K::NtlmUsername),
        M::NtlmPasswordChanged(v) => field(&tab.ntlm_password, v, K::NtlmPassword),
        M::NtlmDomainChanged(v) => field(&tab.ntlm_domain, v, K::NtlmDomain),
        M::OAuth2GrantChanged(v) => {
            picked(v.parse::<OAuth2Grant>().is_ok_and(|g| g != tab.oauth2_grant), Keeps::Fields)
        }
        M::OAuth2FieldChanged(which, v) => {
            field(oauth2_field_value(tab, *which), v, K::OAuth2(*which))
        }
        M::OAuth2PlacementChanged(v) => picked(
            v.parse::<TokenPlacement>().is_ok_and(|p| p != tab.oauth2_token_placement),
            Keeps::Fields,
        ),
        M::OAuth2AutoFetchToggled | M::OAuth2AutoRefreshToggled => Discrete(Keeps::Fields),
        M::OAuth2ExtraParams(action) => {
            use crate::message::OAuth2ExtraParamAction as A;
            match action {
                A::Toggled(id) | A::Removed(id) => {
                    picked(row(&tab.oauth2_extra_params, id).is_some(), Keeps::Fields)
                }
                A::KeyChanged(id, v) => row(&tab.oauth2_extra_params, id).map_or(Skip, |r| {
                    typed(&r.key, v, K::OAuth2ExtraKey(id.clone()), Keeps::Fields)
                }),
                A::ValueChanged(id, v) => row(&tab.oauth2_extra_params, id).map_or(Skip, |r| {
                    typed(&r.value, v, K::OAuth2ExtraValue(id.clone()), Keeps::Fields)
                }),
                A::Appended(..) => Discrete(Keeps::Fields),
            }
        }
        M::OAuth2FetchToken => Break,
        M::OAuth2ClearCache => picked(
            !tab.oauth2_access_token.is_empty()
                || !tab.oauth2_refresh_token.is_empty()
                || tab.oauth2_expires_at != 0,
            Keeps::Fields,
        ),
        M::AwsV4FieldChanged(which, v) => {
            field(aws_v4_field_value(tab, *which), v, K::AwsV4(*which))
        }
        M::AuthTypeChanged(v) => picked(v.parse::<AuthType>().is_ok_and(|a| a != tab.auth_type), Keeps::Fields),
        M::ApiKeyLocationChanged(v) => {
            picked(v.parse::<ApiKeyLocation>().is_ok_and(|l| l != tab.api_key_location), Keeps::Fields)
        }
        M::BodyTypeChanged(b) => picked(tab.body_type != *b, Keeps::Fields),
        M::GraphQlOperationChanged(v) => field(&tab.graphql_operation, v, K::GraphQlOperation),
        M::BodyEdited(m) | M::GraphQLVariablesEdited(m) if editor_message_edits_content(m) => EditClass::BodyText,
        M::GraphQlBuilderInsert | M::GraphQlBuilderReplace => {
            let ready = tab.graphql.schema.as_ref().is_some_and(|schema| {
                rustman_core::graphql::build_query(
                    schema,
                    tab.graphql.operation,
                    tab.graphql.selection(tab.graphql.operation),
                    &tab.graphql_operation,
                )
                .is_some()
            });
            if ready { EditClass::BodyText } else { Skip }
        }
        M::GraphQlCompletionAccepted(index) => {
            let ready = tab
                .graphql
                .completion
                .as_ref()
                .is_some_and(|completion| *index < completion.candidates.len());
            if ready { EditClass::BodyText } else { Skip }
        }
        M::GraphQlCompletionAcceptedSelected => {
            let ready = tab
                .graphql
                .completion
                .as_ref()
                .is_some_and(|completion| !completion.candidates.is_empty());
            if ready { EditClass::BodyText } else { Skip }
        }
        M::FormatBody => EditClass::BodyText,
        M::CommentToggle
            if tab.active_request_tab == crate::message::RequestTab::Body && tab.body_editor.has_keyboard_focus() =>
        {
            EditClass::BodyText
        }
        M::FormFieldAdded => Discrete(Keeps::Form),
        M::FormFieldRemoved(id) | M::FormFieldToggled(id) | M::FormFieldTypeToggled(id) => {
            picked(form(id).is_some(), Keeps::Form)
        }
        M::FormFieldKeyChanged(id, v) => form(id).map_or(Skip, |f| typed(&f.key, v, K::FormKey(id.clone()), Keeps::Form)),
        M::FormFieldValueChanged(id, v) => form(id).map_or(Skip, |f| typed(&f.value, v, K::FormValue(id.clone()), Keeps::Form)),
        M::FormValueEdited(id, iced_code_editor::Message::Paste(_)) => picked(form(id).is_some(), Keeps::Form),
        M::FormValueEdited(id, m) if editor_message_edits_content(m) => {
            form(id).map_or(Skip, |_| Coalesce(K::FormValue(id.clone()), Keeps::Form))
        }
        M::TagsChanged(v) => field(&tab.tags_text, v, K::Tags),
        M::TimeoutChanged(v) => {
            let parsed = parse_ms(v);
            if tab.timeout_text == *v {
                Skip
            } else if tab.timeout_ms == parsed {
                Coalesce(K::Timeout, Keeps::Fields)
            } else {
                Discrete(Keeps::Fields)
            }
        }
        M::MaxRedirectsChanged(v) => {
            let parsed = v.trim().parse::<usize>().ok();
            if tab.max_redirects_text == *v {
                Skip
            } else if tab.max_redirects == parsed {
                Coalesce(K::MaxRedirects, Keeps::Fields)
            } else {
                Discrete(Keeps::Fields)
            }
        }
        M::FollowRedirectsToggled
        | M::EncodeUrlToggled
        | M::AcceptInvalidCertsToggled => Discrete(Keeps::Fields),
        M::AcceptInvalidCertsReset => picked(tab.accept_invalid_certs.is_some(), Keeps::Fields),
        M::VarAdded => Discrete(Keeps::Fields),
        M::VarRemoved(id) => picked(tab.request_vars.iter().any(|v| &v.id == id), Keeps::Fields),
        M::VarToggled(id) | M::VarSecretToggled(id) | M::VarKindChanged(id, _) => {
            picked(tab.request_vars.iter().any(|v| &v.id == id), Keeps::Fields)
        }
        M::VarKeyChanged(id, v) => var(id).map_or(Skip, |r| field(&r.key, v, K::VarKey(id.clone()))),
        M::VarValueChanged(id, v) => var(id).map_or(Skip, |r| field(&r.value, v, K::VarValue(id.clone()))),
        M::VarDescriptionChanged(id, v) => var(id).map_or(Skip, |r| field(&r.description, v, K::VarDescription(id.clone()))),
        M::CompletionAccepted(_) | M::CompletionAcceptedSelected => Discrete(Keeps::Fields),
        // Imports and picked files checkpoint the tab they land in
        // (`import_into`, `attach_upload`): it may not be the active one.
        _ => Skip,
    }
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

/// Parse a bulk-edit text block into key/value rows. One entry per line,
/// `Key: Value` (params also accept `key=value`, and spell line breaks
/// `%0A`/`%0D`); a leading `#` disables the row.
pub(super) fn parse_bulk_kv(text: &str, params: bool) -> Vec<crate::domain::request::KeyValue> {
    let unescape = |s: &str| if params { unescape_line_breaks(s) } else { s.to_owned() };
    text.lines()
        .filter_map(|raw| {
            let line = raw.trim();
            if line.is_empty() {
                return None;
            }
            let (enabled, line) = match line.strip_prefix('#') {
                Some(rest) => (false, rest.trim()),
                None => (true, line),
            };
            let sep = if params {
                line.find([':', '='])
            } else {
                line.find(':')
            };
            let (key, value) = match sep {
                Some(i) => (line[..i].trim(), line[i + 1..].trim()),
                None => (line, ""),
            };
            if key.is_empty() {
                return None;
            }
            Some(crate::domain::request::KeyValue {
                id: uuid::Uuid::new_v4().to_string(),
                key: unescape(key),
                value: unescape(value),
                enabled,
            })
        })
        .collect()
}

pub(super) fn serialize_bulk_kv(items: &[crate::domain::request::KeyValue], params: bool) -> String {
    let escape = |s: &str| if params { escape_line_breaks(s) } else { s.to_owned() };
    items
        .iter()
        .filter(|kv| !kv.key.is_empty() || !kv.value.is_empty())
        .map(|kv| {
            let prefix = if kv.enabled { "" } else { "# " };
            format!("{prefix}{}: {}", escape(&kv.key), escape(&kv.value))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `s` for one line of the params bulk text: a query value can decode to a
/// line break, which would split its row in two. A `%` that would read as
/// an escape is written `%25`.
fn escape_line_breaks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        match c {
            '\n' => out.push_str("%0A"),
            '\r' => out.push_str("%0D"),
            '%' if line_escape(&s[i..]).is_some() => out.push_str("%25"),
            c => out.push(c),
        }
    }
    out
}

fn unescape_line_breaks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let (c, len) = line_escape(rest).map_or(('%', 1), |c| (c, 3));
        out.push(c);
        rest = &rest[len..];
    }
    out.push_str(rest);
    out
}

/// The character the bulk-text escape at the start of `s` stands for.
fn line_escape(s: &str) -> Option<char> {
    match s.get(..3)?.to_ascii_uppercase().as_str() {
        "%0A" => Some('\n'),
        "%0D" => Some('\r'),
        "%25" => Some('%'),
        _ => None,
    }
}

#[cfg(test)]
mod import_guard_tests {
    use super::*;

    /// A big markdown doc as a form value: brackets, newlines, tabs, well
    /// past any sane input size.
    fn big_markdown() -> String {
        let para = "# Title\n\nSome **bold** text\twith tabs and [links](https://x.test/y).\n\n- item 1\n- item 2\n";
        para.repeat(20_000) // ~2 MB
    }

    #[test]
    fn huge_blob_without_url_is_dropped_from_url_bar() {
        // No URL anywhere: without the guard the multi-MB command would sit
        // in the single-line URL input and freeze layout every frame. The
        // parsed content still applies — only the bar is cleared.
        let cmd = format!(
            "curl -F \"doc={}\" --header \"X-Nothing: 1\"",
            big_markdown()
        );
        assert!(curl::parse(&cmd).url.is_none());

        let mut tab = RequestTabState::new();
        tab.url = cmd.clone();
        apply_parsed_command(&mut tab, curl::parse(&cmd), cmd.len());

        assert!(
            tab.url.is_empty(),
            "unparseable blob must not linger in the URL bar"
        );
        assert_eq!(tab.form_fields.len(), 1, "parsed fields still apply");
        assert!(tab.form_fields[0].value.len() > 1_000_000);
    }

    #[test]
    fn curl_prefix_match_is_case_insensitive() {
        let parsed = curl::parse("  CURL https://api.example.com/u -F \"a=b\"");
        assert_eq!(parsed.url.as_deref(), Some("https://api.example.com/u"));
        assert_eq!(parsed.form.len(), 1);
    }

    #[test]
    fn short_commands_behave_exactly_as_before() {
        // A normal typed command still imports, including mid-typing states
        // with no URL yet (guard only fires past 4 KB).
        let mut tab = RequestTabState::new();
        let cmd = "curl -X POST https://api.example.com/u -F \"a=b\"";
        apply_parsed_command(&mut tab, curl::parse(cmd), cmd.len());
        assert_eq!(tab.url, "https://api.example.com/u");
        assert_eq!(tab.form_fields.len(), 1);
        assert_eq!(tab.form_fields[0].value, "b");

        let mut typing = RequestTabState::new();
        typing.url = "curl -X POST".to_owned();
        apply_parsed_command(
            &mut typing,
            curl::parse("curl -X POST"),
            "curl -X POST".len(),
        );
        assert_eq!(
            typing.url, "curl -X POST",
            "mid-typing text must be left alone"
        );
    }

    #[test]
    fn multiple_fields_survive_a_huge_middle_value() {
        // Several -F fields, one of them enormous, with apostrophes,
        // expansions and escapes in the mix.
        let big = format!(
            "don't stop $(believin') ${{x}} `code` C:\\path\\ [a](b) {}",
            "z".repeat(500_000)
        );
        let cmd = format!(
            "curl https://api.example.com/multi -F \"first=1\" -F \"doc={big}\" -F \"third=3\""
        );
        let parsed = curl::parse(&cmd);
        let keys: Vec<&str> = parsed.form.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["first", "doc", "third"],
            "all fields must survive"
        );
        assert_eq!(parsed.form[1].value, big);
        assert_eq!(parsed.form[2].value, "3");
    }

    #[test]
    fn nasty_mixed_content_round_trips_byte_identical() {
        // Prompt-template-shaped: markdown, brackets, tabs, CRLF, unicode,
        // emoji and multi-KB single-line runs — the exact shape that broke
        // single-line inputs.
        //
        // `raw` is the value curl must deliver; the shell text carries it
        // backslash-escaped (as devtools "copy as cURL" emits — bare quotes
        // would end quoting even in bash, so expecting them verbatim would
        // be testing invalid shell).
        let raw = "# Tïtle 🎉\n\nSystem: [ASSISTANT] {tools: [x]}.\n\n```json\n{\"k\": [1,\t2]}\r\n```\n\ncafé naïve 日本語 [l](https://x.test/?a[b]=c) &amp;\n\n";
        let shell_doc = raw.replace('"', "\\\"");
        let doc = shell_doc.repeat(2_000); // ~200 KB
        let cmd = format!("curl -X POST https://api.example.com/t -F \"prompt={doc}\"");
        let mut tab = RequestTabState::new();
        apply_parsed_command(&mut tab, curl::parse(&cmd), cmd.len());

        assert_eq!(tab.url, "https://api.example.com/t");
        assert_eq!(tab.form_fields.len(), 1);
        assert_eq!(tab.form_fields[0].value, raw.repeat(2_000));
        // And the preview classification agrees it must not go in an input.
        assert!(!crate::ui::request::cell::is_inline(&doc));
    }
}

#[cfg(test)]
mod curl_export_tests {
    use super::*;
    use crate::domain::environment::AppEnvironment;
    use crate::domain::request::{ApiKeyLocation, AuthType, HttpMethod, KeyValue};

    fn export(tab: &RequestTabState) -> String {
        curl::export(&tab.to_request().resolve(None)).unwrap()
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
                .map(|(k, v)| crate::domain::environment::EnvVariable::new(k.to_owned(), v.to_owned()))
                .collect(),
            is_active: true,
            color: None,
            parent_id: None,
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

    fn state_with_collection(
        settings: crate::domain::collection::CollectionSettings,
    ) -> (crate::test_support::TempDir, AppState) {
        use crate::domain::collection::Collection;
        let dir = crate::test_support::TempDir::new("curl-export-collection");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.collections = vec![Collection {
            description: String::new(),
            id: "col".into(),
            name: "Col".into(),
            created_at: 0,
            source: None,
            variables: Vec::new(),
            settings: Some(Box::new(settings)),
            tags: Vec::new(),
        }];
        (dir, state)
    }

    #[test]
    fn inherited_collection_auth_is_exported() {
        use crate::domain::collection::{CollectionAuth, CollectionSettings};
        let mut settings = CollectionSettings::default();
        settings.auth = CollectionAuth {
            auth_type: AuthType::Bearer,
            bearer_token: "collection-token".into(),
            ..CollectionAuth::default()
        };
        let (_dir, mut state) = state_with_collection(settings);
        let tab = state.tabs.active_tab_mut();
        tab.set_url("https://x.io".into());
        tab.saved_as = Some(("col".into(), "req".into()));
        tab.auth_type = AuthType::Inherit;

        let cmd = export_code(&state, crate::services::codegen::Target::Curl).unwrap();
        assert!(
            cmd.contains("--header 'Authorization: Bearer collection-token'"),
            "{cmd}"
        );
    }

    #[test]
    fn inherited_folder_auth_is_exported_over_collection_auth() {
        use crate::domain::collection::{CollectionAuth, CollectionSettings};
        use crate::domain::group::Group;
        let mut settings = CollectionSettings::default();
        settings.auth = CollectionAuth {
            auth_type: AuthType::Bearer,
            bearer_token: "collection-token".into(),
            ..CollectionAuth::default()
        };
        let (_dir, mut state) = state_with_collection(settings);
        let mut folder = Group::new("col".into(), true, "Folder".into(), 0);
        folder.id = "folder".into();
        folder.auth = Some(CollectionAuth {
            auth_type: AuthType::Basic,
            basic_user: "u".into(),
            basic_pass: "p".into(),
            ..CollectionAuth::default()
        });
        state.groups = vec![folder];
        let tab = state.tabs.active_tab_mut();
        tab.set_url("https://x.io".into());
        tab.saved_as = Some(("col".into(), "req".into()));
        tab.saved_group_id = Some("folder".into());
        tab.auth_type = AuthType::Inherit;

        let cmd = export_code(&state, crate::services::codegen::Target::Curl).unwrap();
        assert!(cmd.contains("--user u:p"), "{cmd}");
        assert!(!cmd.contains("collection-token"), "{cmd}");
    }

    #[test]
    fn inherited_auth_keeps_variables_when_asked() {
        use crate::domain::collection::{CollectionAuth, CollectionSettings};
        let mut settings = CollectionSettings::default();
        settings.auth = CollectionAuth {
            auth_type: AuthType::Bearer,
            bearer_token: "{{token}}".into(),
            ..CollectionAuth::default()
        };
        let (_dir, mut state) = state_with_collection(settings);
        state.chrome.codegen_keep_variables = true;
        let tab = state.tabs.active_tab_mut();
        tab.set_url("https://x.io".into());
        tab.saved_as = Some(("col".into(), "req".into()));
        tab.auth_type = AuthType::Inherit;

        let cmd = export_code(&state, crate::services::codegen::Target::Curl).unwrap();
        assert!(cmd.contains("--header 'Authorization: Bearer {{token}}'"), "{cmd}");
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

    use crate::services::codegen::Target;

    #[test]
    fn code_generator_opens_in_python_and_switches_languages() {
        let dir = crate::test_support::TempDir::new("codegen-open");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        {
            let tab = state.tabs.active_tab_mut();
            tab.method = HttpMethod::Post;
            tab.set_url("https://api.example.com/items".into());
            tab.body_type = BodyType::Json;
            tab.reset_body_editor("{\"name\":\"Rustman\"}");
            tab.auth_type = AuthType::Bearer;
            tab.bearer_token = "token-1".into();
        }

        let _ = handle(&mut state, RequestMsg::OpenCodeGenerator);
        assert!(state.codegen_open);
        assert_eq!(state.chrome.codegen_target, Target::Python);
        assert!(state.codegen_snippet.contains("import requests"), "{}", state.codegen_snippet);
        assert!(state.codegen_snippet.contains("Bearer token-1"), "{}", state.codegen_snippet);
        assert!(state.codegen_snippet.contains("https://api.example.com/items"));

        let _ = handle(&mut state, RequestMsg::CodegenTargetChanged(Target::Go));
        assert!(state.codegen_open);
        assert_eq!(state.chrome.codegen_target, Target::Go);
        assert!(state.codegen_snippet.contains("package main"), "{}", state.codegen_snippet);

        let _ = handle(&mut state, RequestMsg::ExportCurl);
        assert_eq!(state.chrome.codegen_target, Target::Curl);
        assert!(state.codegen_snippet.starts_with("curl "), "{}", state.codegen_snippet);
        assert!(state.codegen_snippet.contains("--header 'Authorization: Bearer token-1'"));

        let _ = handle(&mut state, RequestMsg::CloseCodegenModal);
        assert!(!state.codegen_open);
    }

    #[test]
    fn codegen_dialog_messages_are_transient() {
        for msg in [
            RequestMsg::ExportCurl,
            RequestMsg::OpenCodeGenerator,
            RequestMsg::CodegenTargetChanged(Target::Go),
            RequestMsg::CodegenKeepVariablesToggled,
            RequestMsg::CloseCodegenModal,
            RequestMsg::CopyCodegenToClipboard,
        ] {
            assert!(
                !crate::app::update::marks_session_dirty(&Message::Request(msg)),
                "opening or using the code dialog must not schedule a save"
            );
        }
    }

    #[test]
    fn codegen_copy_copies_the_shown_snippet() {
        fn clipboard_write(task: Task<Message>) -> Option<String> {
            use futures_util::StreamExt;
            use iced_runtime::{Action, clipboard::Action as Clipboard};
            let stream = iced_runtime::task::into_stream(task)?;
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(
                    stream
                        .filter_map(|action| async move {
                            match action {
                                Action::Clipboard(Clipboard::Write { contents, .. }) => Some(contents),
                                _ => None,
                            }
                        })
                        .collect::<Vec<_>>(),
                )
                .into_iter()
                .next()
        }

        let dir = crate::test_support::TempDir::new("codegen-copy");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.active_tab_mut().set_url("https://api.example.com/items".into());
        let _ = handle(&mut state, RequestMsg::OpenCodeGenerator);
        let task = handle(&mut state, RequestMsg::CopyCodegenToClipboard);
        assert_eq!(clipboard_write(task).as_deref(), Some(state.codegen_snippet.as_str()));
        assert_eq!(state.status_message.as_deref(), Some("Code snippet copied!"));

        let _ = handle(&mut state, RequestMsg::ExportCurl);
        let task = handle(&mut state, RequestMsg::CopyCodegenToClipboard);
        assert_eq!(clipboard_write(task).as_deref(), Some(state.codegen_snippet.as_str()));
        assert_eq!(state.status_message.as_deref(), Some("cURL command copied!"));
    }

    #[test]
    fn codegen_applies_inherited_auth_headers_and_variables() {
        use crate::domain::collection::{CollectionAuth, CollectionSettings};
        use crate::domain::environment::{AppEnvironment, EnvVariable};
        let mut settings = CollectionSettings::default();
        settings.headers = vec![KeyValue {
            id: "hc".into(),
            key: "X-Collection".into(),
            value: "from-collection".into(),
            enabled: true,
        }];
        settings.auth = CollectionAuth {
            auth_type: AuthType::Bearer,
            bearer_token: "{{token}}".into(),
            ..CollectionAuth::default()
        };
        let (_dir, mut state) = state_with_collection(settings);
        state.environments.push(AppEnvironment {
            id: "env".into(),
            name: "env".into(),
            variables: [("base", "https://api.example.com"), ("token", "env-token")]
                .into_iter()
                .map(|(k, v)| EnvVariable::new(k.to_owned(), v.to_owned()))
                .collect(),
            is_active: true,
            color: None,
            parent_id: None,
        });
        let tab = state.tabs.active_tab_mut();
        tab.set_url("{{base}}/items".into());
        tab.saved_as = Some(("col".into(), "req".into()));
        tab.auth_type = AuthType::Inherit;

        let _ = handle(&mut state, RequestMsg::OpenCodeGenerator);
        let snippet = &state.codegen_snippet;
        assert!(snippet.contains("https://api.example.com/items"), "{snippet}");
        assert!(snippet.contains("Bearer env-token"), "{snippet}");
        assert!(snippet.contains("X-Collection"), "{snippet}");
        assert!(snippet.contains("from-collection"), "{snippet}");

        let _ = handle(&mut state, RequestMsg::CodegenKeepVariablesToggled);
        let snippet = &state.codegen_snippet;
        assert!(snippet.contains("{{base}}/items"), "{snippet}");
        assert!(snippet.contains("Bearer {{token}}"), "{snippet}");
    }
}

#[cfg(test)]
mod command_import_tests {
    use super::*;
    use crate::domain::request::{AuthType, HttpMethod};
    use crate::test_support::TempDir;
    use base64::engine::general_purpose::STANDARD;
    use iced::widget::text_editor::{Action, Edit};

    fn import(tab: &mut RequestTabState, cmd: &str) -> Vec<String> {
        apply_parsed_command(tab, curl::parse(cmd), cmd.len()).notes
    }

    /// A state booted from an empty data dir. Bind as `let (_dir, state)`
    /// so the state drops before its directory.
    fn app() -> (TempDir, AppState) {
        let dir = TempDir::new("request-import");
        let state = crate::app::scratch_state(dir.path().to_path_buf());
        (dir, state)
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(future)
    }

    fn url_paste(text: String) -> RequestMsg {
        RequestMsg::UrlEdited(Action::Edit(Edit::Paste(Arc::new(text))))
    }

    #[test]
    fn pasted_commands_skip_the_url_bar() {
        assert!(paste_bypasses_url_bar("curl https://x.io \\\n  -H 'a: b'"));
        assert!(paste_bypasses_url_bar("  CURL https://x.io"));
        assert!(paste_bypasses_url_bar("http POST example.org a=1"));
        assert!(!paste_bypasses_url_bar("https://x.io/a?b=1"));
        assert!(!paste_bypasses_url_bar("curling.example.com"));
    }

    #[test]
    fn a_new_command_replaces_the_previous_request() {
        let mut tab = RequestTabState::new();
        import(&mut tab, "curl -X POST https://a.io -H 'X-Old: 1' -H 'Authorization: Bearer old' -d '{\"a\":1}'");
        assert_eq!(tab.body_type, BodyType::Json);

        import(&mut tab, "curl https://b.io/list");
        assert_eq!(tab.url, "https://b.io/list");
        assert_eq!(tab.method.as_str(), "GET");
        assert!(tab.headers.is_empty(), "old headers leaked: {:?}", tab.headers);
        assert_eq!(tab.body_type, BodyType::None);
        assert!(tab.body_editor.content().is_empty());
        assert_eq!(tab.auth_type, AuthType::None);
    }

    #[test]
    fn a_command_without_a_method_resets_it_to_get() {
        let mut tab = RequestTabState::new();
        tab.method = HttpMethod::Delete;
        import(&mut tab, "curl https://x.io");
        assert_eq!(tab.method, HttpMethod::Get);

        tab.method = HttpMethod::Delete;
        let cmd = "http example.org";
        apply_parsed_command(&mut tab, httpie::parse(cmd), cmd.len());
        assert_eq!(tab.method, HttpMethod::Get);
    }

    #[test]
    fn an_unsupported_method_is_noted() {
        let mut tab = RequestTabState::new();
        tab.method = HttpMethod::Delete;
        let notes = import(&mut tab, "curl -X purge https://x.io");
        assert_eq!(tab.method, HttpMethod::Get);
        assert!(notes.iter().any(|n| n.contains("PURGE")), "{notes:?}");
    }

    #[test]
    fn auth_detection_ignores_case_and_keeps_cookies() {
        let mut tab = RequestTabState::new();
        import(&mut tab, "curl https://x.io -H 'authorization: bearer tok' -b 'sid=a+b/c=='");
        assert_eq!(tab.auth_type, AuthType::Bearer);
        assert_eq!(tab.bearer_token, "tok");
        // Bearer holds the auth slot, so cookies travel as a header.
        let cookie: Vec<_> = tab.headers.iter().map(|h| (h.key.as_str(), h.value.as_str())).collect();
        assert_eq!(cookie, [("Cookie", "sid=a+b/c==")]);
    }

    #[test]
    fn unrecognized_auth_stays_a_header() {
        let mut tab = RequestTabState::new();
        import(&mut tab, "curl https://x.io -H 'Authorization: Basic {{token}}'");
        assert_eq!(tab.auth_type, AuthType::None);
        assert_eq!(tab.headers[0].value, "Basic {{token}}");
    }

    #[test]
    fn headers_import_in_command_order() {
        let mut tab = RequestTabState::new();
        import(&mut tab, "curl https://x.io -H 'C: 3' -H 'A: 1' -H 'B: 2' -H 'A: 4'");
        let keys: Vec<_> = tab.headers.iter().map(|h| h.key.as_str()).collect();
        assert_eq!(keys, ["C", "A", "B", "A"]);
    }

    #[test]
    fn notes_reach_the_status_line() {
        assert_eq!(import_status(&[]), "Command imported.");
        let mut tab = RequestTabState::new();
        let notes = import(&mut tab, "curl -d @body.json https://x.io");
        assert!(import_status(&notes).contains("body.json"));
    }

    #[test]
    fn undo_after_an_import_brings_the_old_body_back() {
        let (_dir, mut state) = app();
        let tab = state.tabs.active_tab_mut();
        tab.set_url("https://old.io".into());
        tab.body_type = BodyType::GraphQL;
        tab.reset_body_editor("query { me }");
        tab.graphql_variables_editor = crate::state::tabs::make_code_editor("{\"v\":1}", "json");

        let _ = handle(&mut state, RequestMsg::ImportCurl("curl https://new.io -F a=b".into()));
        assert_eq!(state.tabs.active_tab().body_type, BodyType::FormData);

        let _ = handle(&mut state, RequestMsg::Undo);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.url, "https://old.io");
        assert_eq!(tab.body_type, BodyType::GraphQL);
        assert_eq!(tab.body_editor.content(), "query { me }");
        assert_eq!(tab.graphql_variables_editor.content(), "{\"v\":1}");
        assert!(tab.form_fields.is_empty());

        let _ = handle(&mut state, RequestMsg::Redo);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.url, "https://new.io");
        assert_eq!(tab.body_type, BodyType::FormData);
        assert_eq!(tab.form_fields[0].value, "b");
        assert!(tab.body_editor.content().is_empty());
        assert!(tab.graphql_variables_editor.content().is_empty());
    }

    #[test]
    fn httpie_imports_are_undoable() {
        let (_dir, mut state) = app();
        let _ = handle(&mut state, RequestMsg::ImportHttpie("http POST example.org a=1".into()));
        assert_eq!(state.tabs.active_tab().method, HttpMethod::Post);

        let _ = handle(&mut state, RequestMsg::Undo);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.method, HttpMethod::Get);
        assert!(tab.url.is_empty());
        assert_eq!(tab.body_type, BodyType::None);
    }

    #[test]
    fn a_background_parse_checkpoints_its_own_tab() {
        let (_dir, mut state) = app();
        let background = state.tabs.active_tab().id.clone();
        state.tabs.new_tab();
        let cmd = "curl https://x.io";
        let _ = handle(
            &mut state,
            RequestMsg::ImportCommandParsed { tab_id: background.clone(), parsed: curl::parse(cmd), cmd_len: cmd.len() },
        );

        assert!(state.tabs.active_tab().undo.is_empty());
        let target = state.tabs.get_mut(&background).unwrap();
        assert_eq!(target.url, "https://x.io");
        assert_eq!(target.undo.len(), 1);
    }

    #[test]
    fn a_url_bar_paste_records_one_undo_entry() {
        let (_dir, mut state) = app();
        let _ = handle(&mut state, url_paste("curl https://x.io -H 'a: b'".into()));
        assert_eq!(state.tabs.active_tab().url, "https://x.io");
        assert_eq!(state.tabs.active_tab().undo.len(), 1);

        let big = format!("curl https://y.io -d '{}'", "z".repeat(ASYNC_IMPORT_LEN));
        let tab_id = state.tabs.active_tab().id.clone();
        let _ = handle(&mut state, url_paste(big.clone()));
        assert_eq!(state.tabs.active_tab().undo.len(), 1, "nothing is recorded before the parse lands");
        let _ = handle(
            &mut state,
            RequestMsg::ImportCommandParsed { tab_id, parsed: curl::parse(&big), cmd_len: big.len() },
        );
        assert_eq!(state.tabs.active_tab().undo.len(), 2);
    }

    #[test]
    fn form_files_are_read_after_the_import_and_announced() {
        let files = TempDir::new("import-form-file");
        let path = files.path().join("pic.png");
        std::fs::write(&path, b"PNGDATA").unwrap();
        let (_dir, mut state) = app();
        let cmd = format!("curl https://x.io -F 'a=@{};type=image/x-raw' -F 'b=@rel/x.txt'", path.display());

        let tab = state.tabs.active_tab_mut();
        let Applied { notes, mut uploads } = apply_parsed_command(tab, curl::parse(&cmd), cmd.len());
        assert_eq!(notes.len(), 1, "the relative path is noted: {notes:?}");
        assert_eq!(uploads.len(), 1);
        let upload = uploads.remove(0);
        let field = &tab.form_fields[0];
        assert_eq!(upload.field_id, field.id);
        assert_eq!(field.file_name.as_deref(), Some("pic.png"));
        assert!(field.file_data.is_none(), "applying a command reads no files");
        let tab_id = tab.id.clone();
        state.status_message = Some(import_status(&notes));

        let file = block_on(read_upload(&upload.path));
        let _ = handle(
            &mut state,
            RequestMsg::FormFieldFilePicked { tab_id, field_id: upload.field_id, pasted_path: Some(upload.written), file },
        );

        let field = &state.tabs.active_tab().form_fields[0];
        assert_eq!(field.file_data.as_deref(), Some(STANDARD.encode(b"PNGDATA").as_str()));
        assert_eq!(field.mime_type.as_deref(), Some("image/x-raw"), "the command's type is kept");
        let status = state.status_message.unwrap_or_default();
        assert!(status.starts_with("Command imported."), "{status}");
        assert!(status.contains(&format!("Attached {} (7 B).", path.display())), "{status}");
    }

    #[test]
    fn a_form_file_that_is_not_a_regular_file_is_refused_unread() {
        let not_a_file = TempDir::new("import-form-dir");
        let (_dir, mut state) = app();
        let cmd = format!("curl https://x.io -F 'a=@{}'", not_a_file.path().display());
        let tab = state.tabs.active_tab_mut();
        let Applied { mut uploads, .. } = apply_parsed_command(tab, curl::parse(&cmd), cmd.len());
        let upload = uploads.remove(0);
        let tab_id = tab.id.clone();

        let file = block_on(read_upload(&upload.path));
        let _ = handle(
            &mut state,
            RequestMsg::FormFieldFilePicked { tab_id, field_id: upload.field_id, pasted_path: Some(upload.written), file },
        );

        let status = state.status_message.unwrap_or_default();
        assert!(status.starts_with("Field a:") && status.contains("isn't a regular file"), "{status}");
        assert!(state.tabs.active_tab().form_fields[0].file_data.is_none());
    }

    #[test]
    fn a_picked_file_lands_in_its_row_after_rows_move() {
        let (_dir, mut state) = app();
        let _ = handle(&mut state, RequestMsg::FormFieldAdded);
        let _ = handle(&mut state, RequestMsg::FormFieldAdded);
        let tab = state.tabs.active_tab();
        let (tab_id, first, second) = (tab.id.clone(), tab.form_fields[0].id.clone(), tab.form_fields[1].id.clone());
        let _ = handle(&mut state, RequestMsg::FormFieldRemoved(first));

        let file = Ok(PickedFile { name: "notes.txt".into(), base64: STANDARD.encode(b"hi") });
        let _ = handle(
            &mut state,
            RequestMsg::FormFieldFilePicked { tab_id, field_id: second.clone(), pasted_path: None, file },
        );

        let field = &state.tabs.active_tab().form_fields[0];
        assert_eq!(field.id, second);
        assert_eq!(field.file_name.as_deref(), Some("notes.txt"));
        assert_eq!(field.mime_type.as_deref(), Some("text/plain"));
        assert_eq!(field.file_data.as_deref(), Some("aGk="));
    }

    #[test]
    fn picked_file_sizes_count_bytes_not_base64() {
        for len in 0..5 {
            let file = PickedFile { name: String::new(), base64: STANDARD.encode(vec![0u8; len]) };
            assert_eq!(file.size(), len);
        }
    }

    #[test]
    fn a_crashed_parse_ends_the_import_with_a_status() {
        let failed = block_on(parse_off_thread("tab".into(), "curl x".into(), |_| panic!("parser bug")));
        let RequestMsg::ImportCommandFailed(reason) = failed else {
            panic!("expected a failure, got {failed:?}");
        };

        let (_dir, mut state) = app();
        state.importing = true;
        let _ = handle(&mut state, RequestMsg::ImportCommandFailed(reason));
        assert!(!state.importing);
        let status = state.status_message.unwrap_or_default();
        assert!(status.contains("parser bug"), "{status}");
    }

    /// Notepad on Windows saves UTF-8 with a byte order mark.
    #[test]
    fn a_command_file_with_a_byte_order_mark_imports() {
        let (_dir, mut state) = app();
        let bytes = "\u{feff}curl https://bom.example/a".as_bytes().to_vec();
        let tab_id = state.tabs.active_tab().id.clone();
        let task = handle(&mut state, RequestMsg::ImportFileReady { tab_id, file: Some(("cmd.txt".into(), Ok(bytes))) });
        crate::app::settle(&mut state, task);
        assert_eq!(state.tabs.active_tab().url, "https://bom.example/a", "{:?}", state.status_message);
    }
}

#[cfg(test)]
mod undo_tests {
    use super::*;
    use crate::domain::request::KeyValue;
    use iced_code_editor::Message as EditorMessage;

    /// Bind as `let (_dir, state)` so the state drops before its directory.
    fn app() -> (crate::test_support::TempDir, AppState) {
        let dir = crate::test_support::TempDir::new("undo");
        let state = crate::app::scratch_state(dir.path().to_path_buf());
        (dir, state)
    }

    fn send(state: &mut AppState, msg: RequestMsg) {
        let _ = handle(state, msg);
    }

    /// Makes the active tab show a request saved in a collection.
    fn saved_tab(state: &mut AppState, url: &str) {
        use crate::domain::collection::{Collection, SavedRequest};
        let collection = Collection::new("c".into());
        let mut saved = SavedRequest::new_in(collection.id.clone(), "r".into());
        saved.url = url.into();
        saved.params = sync_params_from_url(url, &[]);
        state.requests.entry(collection.id.clone()).or_default().push(saved.clone());
        state.collections.push(collection);
        state.tabs.open_request(&saved);
    }

    fn row(id: &str) -> KeyValue {
        KeyValue { id: id.into(), ..KeyValue::new_empty() }
    }

    /// Gives `editor` the keyboard, as a click into it would.
    fn focus(editor: &mut iced_code_editor::CodeEditor) {
        editor.request_focus();
        let _ = editor.update(&EditorMessage::CanvasFocusGained);
    }

    /// Bulk edit shows its own text, which becomes the rows again when it
    /// closes; undo and redo must change that text too.
    #[test]
    fn undo_in_bulk_edit_shows_and_keeps_the_undone_rows() {
        use iced::widget::text_editor::{Action, Edit};
        let dir = crate::test_support::TempDir::new("bulk-undo");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let typed = |text: &str| Action::Edit(Edit::Paste(Arc::new(text.to_owned())));
        let _ = handle(&mut state, RequestMsg::HeadersBulkToggle);
        let _ = handle(&mut state, RequestMsg::HeadersBulkEdited(typed("X-A: 1")));
        let _ = handle(&mut state, RequestMsg::Undo);
        let _ = handle(&mut state, RequestMsg::ParamsBulkToggle);
        let _ = handle(&mut state, RequestMsg::ParamsBulkEdited(typed("q=1")));
        let _ = handle(&mut state, RequestMsg::Undo);
        let tab = state.tabs.active_tab();
        let shown = |bulk: &Option<iced::widget::text_editor::Content>| bulk.as_ref().map(|c| c.text().trim().to_owned());
        assert_eq!(shown(&tab.headers_bulk).as_deref(), Some(""));
        assert_eq!(shown(&tab.params_bulk).as_deref(), Some(""));
        let _ = handle(&mut state, RequestMsg::HeadersBulkToggle);
        let _ = handle(&mut state, RequestMsg::ParamsBulkToggle);
        let tab = state.tabs.active_tab();
        assert!(tab.headers.is_empty() && tab.params.is_empty(), "{:?} {:?}", tab.headers, tab.params);

        let _ = handle(&mut state, RequestMsg::HeadersBulkToggle);
        let _ = handle(&mut state, RequestMsg::HeadersBulkEdited(typed("X-B: 2")));
        let _ = handle(&mut state, RequestMsg::Undo);
        let _ = handle(&mut state, RequestMsg::Redo);
        let tab = state.tabs.active_tab();
        assert_eq!(shown(&tab.headers_bulk).as_deref(), Some("X-B: 2"));
    }

    #[test]
    fn mime_guessed_from_extension() {
        assert_eq!(guess_mime("photo.PNG").as_deref(), Some("image/png"));
        assert_eq!(
            guess_mime("archive.tar.gz").as_deref(),
            Some("application/gzip")
        );
        assert_eq!(guess_mime("noext").as_deref(), None); // falls back to octet-stream
        assert_eq!(guess_mime("weird.xyz").as_deref(), None);
    }

    #[test]
    fn mime_guessed_for_office_documents() {
        assert_eq!(
            guess_mime("report.xlsx").as_deref(),
            Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet")
        );
        assert_eq!(
            guess_mime("legacy.xls").as_deref(),
            Some("application/vnd.ms-excel")
        );
        assert_eq!(
            guess_mime("doc.docx").as_deref(),
            Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document")
        );
        assert_eq!(
            guess_mime("legacy.doc").as_deref(),
            Some("application/msword")
        );
        assert_eq!(
            guess_mime("slides.pptx").as_deref(),
            Some("application/vnd.openxmlformats-officedocument.presentationml.presentation")
        );
        assert_eq!(
            guess_mime("legacy.ppt").as_deref(),
            Some("application/vnd.ms-powerpoint")
        );
    }

    #[test]
    fn coalesces_a_run_in_one_field() {
        let mut tab = RequestTabState::new();
        tab.headers.push(row("h"));
        record_undo(&mut tab, &RequestMsg::HeaderValueChanged("h".into(), "a".into()));
        record_undo(&mut tab, &RequestMsg::HeaderValueChanged("h".into(), "ab".into()));
        assert_eq!(tab.undo.len(), 1, "same field keystrokes collapse");

        record_undo(&mut tab, &RequestMsg::UrlChanged("x".into()));
        assert_eq!(tab.undo.len(), 2, "a different field starts a new entry");
    }

    #[test]
    fn structural_edits_each_get_an_entry() {
        let mut tab = RequestTabState::new();
        tab.params.push(row("p"));
        record_undo(&mut tab, &RequestMsg::HeaderAdded);
        record_undo(&mut tab, &RequestMsg::HeaderAdded);
        record_undo(&mut tab, &RequestMsg::ParamRemoved("p".into()));
        assert_eq!(tab.undo.len(), 3);
        record_undo(&mut tab, &RequestMsg::ParamRemoved("gone".into()));
        assert_eq!(tab.undo.len(), 3, "a row already removed changes nothing");
    }

    /// Picking what is already picked, or acting on a row already gone,
    /// is no step: it must not clear what redo would bring back either.
    #[test]
    fn edits_that_change_nothing_record_nothing() {
        use crate::domain::request::HttpMethod;
        let mut tab = RequestTabState::new();
        tab.redo.push(tab.edit_snapshot(Keeps::Fields));
        for msg in [
            RequestMsg::MethodChanged(HttpMethod::Get),
            RequestMsg::AuthTypeChanged("none".into()),
            RequestMsg::ApiKeyLocationChanged("header".into()),
            RequestMsg::JwtAlgoChanged("HS256".into()),
            RequestMsg::BodyTypeChanged(BodyType::None),
            RequestMsg::HeaderRemoved("gone".into()),
            RequestMsg::HeaderToggled("gone".into()),
            RequestMsg::HeaderKeyChanged("gone".into(), "x".into()),
            RequestMsg::ParamToggled("gone".into()),
            RequestMsg::FormFieldRemoved("gone".into()),
            RequestMsg::FormFieldKeyChanged("gone".into(), "x".into()),
            RequestMsg::HeadersBulkToggle,
            RequestMsg::ParamsBulkToggle,
            RequestMsg::UrlChanged(String::new()),
        ] {
            record_undo(&mut tab, &msg);
            assert!(tab.undo.is_empty(), "{msg:?} recorded a step");
        }
        assert_eq!(tab.redo.len(), 1);

        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::JwtAlgoChanged("HS256".into()));
        assert!(!state.tabs.active_tab().modified, "picking the algorithm in use edits nothing");
    }

    /// Moving the cursor, selecting or clicking in a bulk editor edits
    /// nothing, and neither does opening and closing it: rows keep their
    /// ids, a value without a key survives, the tab stays unmodified.
    #[test]
    fn a_bulk_editor_opened_and_closed_unedited_changes_nothing() {
        use iced::widget::text_editor::{Action, Motion};
        let (_dir, mut state) = app();
        let tab = state.tabs.active_tab_mut();
        tab.headers.push(KeyValue { value: "keyless".into(), ..row("h") });
        tab.set_url("https://x.io/?b=2&a=1".into());
        tab.params = sync_params_from_url(&tab.url, &[]);
        let (headers, params, url) = (tab.headers.clone(), tab.params.clone(), tab.url.clone());
        for (toggle, edited) in [
            (RequestMsg::HeadersBulkToggle, RequestMsg::HeadersBulkEdited as fn(Action) -> RequestMsg),
            (RequestMsg::ParamsBulkToggle, RequestMsg::ParamsBulkEdited),
        ] {
            send(&mut state, toggle.clone());
            for action in [Action::Move(Motion::Right), Action::SelectAll, Action::Move(Motion::DocumentEnd)] {
                send(&mut state, edited(action));
            }
            send(&mut state, toggle);
        }
        let tab = state.tabs.active_tab();
        assert_eq!((&tab.headers, &tab.params, &tab.url), (&headers, &params, &url));
        assert!(!tab.modified);
        assert!(tab.undo.is_empty());
    }

    #[test]
    fn a_send_or_a_sub_tab_switch_ends_a_run_of_typing() {
        let mut tab = RequestTabState::new();
        for (url, end) in [("a", RequestMsg::Send), ("ab", RequestMsg::TabSelected(crate::message::RequestTab::Headers))] {
            record_undo(&mut tab, &RequestMsg::UrlChanged(url.into()));
            tab.url = url.into();
            record_undo(&mut tab, &end);
        }
        record_undo(&mut tab, &RequestMsg::UrlChanged("abc".into()));
        assert_eq!(tab.undo.len(), 3);
    }

    #[test]
    fn typing_after_a_save_is_a_step_of_its_own() {
        let (_dir, mut state) = app();
        saved_tab(&mut state, "https://x.io");
        send(&mut state, RequestMsg::UrlChanged("https://x.io/a".into()));
        send(&mut state, RequestMsg::SaveRequest);
        assert!(!state.tabs.active_tab().modified);
        send(&mut state, RequestMsg::UrlChanged("https://x.io/ab".into()));
        send(&mut state, RequestMsg::Undo);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.url, "https://x.io/a", "undo stops where the save was");
        assert!(!tab.modified, "back to what was saved");
    }

    #[test]
    fn a_paste_is_a_step_of_its_own() {
        use iced::widget::text_editor::{Action, Edit};
        let (_dir, mut state) = app();
        state.tabs.active_tab_mut().headers.push(row("h"));
        for value in ["a", "a-pasted", "a-pastedb"] {
            let edit = RequestMsg::HeaderKeyChanged("h".into(), value.into());
            send(&mut state, if value == "a-pasted" { RequestMsg::Pasted(Box::new(edit)) } else { edit });
        }
        assert_eq!(state.tabs.active_tab().undo.len(), 3, "typing, the paste, typing");
        for action in [Edit::Insert('x'), Edit::Paste(Arc::new("yz".into())), Edit::Insert('w')] {
            send(&mut state, RequestMsg::UrlEdited(Action::Edit(action)));
        }
        let tab = state.tabs.active_tab();
        assert_eq!(tab.url, "xyzw");
        assert_eq!(tab.undo.len(), 6, "the URL bar paste is one step too");
    }

    #[test]
    fn typing_into_the_placeholder_row_is_one_step() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::HeaderAppended(crate::message::KvField::Key, "a".into()));
        let id = state.tabs.active_tab().headers[0].id.clone();
        send(&mut state, RequestMsg::HeaderKeyChanged(id, "ab".into()));
        assert_eq!(state.tabs.active_tab().undo.len(), 1);
        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().headers.is_empty(), "one undo takes the row and its typing");
    }

    #[test]
    fn body_type_and_form_edits_are_undone_one_step_at_a_time() {
        let (_dir, mut state) = app();
        let tab_id = state.tabs.active_tab().id.clone();
        send(&mut state, RequestMsg::BodyTypeChanged(BodyType::FormData));
        send(&mut state, RequestMsg::FormFieldAdded);
        let id = state.tabs.active_tab().form_fields[0].id.clone();
        send(&mut state, RequestMsg::FormFieldKeyChanged(id.clone(), "a".into()));
        send(&mut state, RequestMsg::FormFieldKeyChanged(id.clone(), "ab".into()));
        send(&mut state, RequestMsg::FormFieldValueChanged(id.clone(), "1".into()));
        send(&mut state, RequestMsg::FormFieldTypeToggled(id.clone()));
        let file = Ok(PickedFile { name: "a.txt".into(), base64: "aGk=".into() });
        send(&mut state, RequestMsg::FormFieldFilePicked { tab_id, field_id: id, pasted_path: None, file });
        send(&mut state, RequestMsg::FormFieldAdded);
        let added = state.tabs.active_tab().form_fields[1].id.clone();
        send(&mut state, RequestMsg::FormFieldRemoved(added));

        let field = |state: &AppState| state.tabs.active_tab().form_fields.first().cloned();
        let mut undo = |check: &dyn Fn(&AppState) -> bool, what: &str| {
            send(&mut state, RequestMsg::Undo);
            assert!(check(&state), "undo brought back {what}");
        };
        undo(&|s| s.tabs.active_tab().form_fields.len() == 2, "the removed row");
        undo(&|s| s.tabs.active_tab().form_fields.len() == 1, "one row");
        undo(&|s| field(s).is_some_and(|f| f.file_name.is_none()), "no file");
        undo(&|s| field(s).is_some_and(|f| f.field_type == crate::domain::request::FormFieldType::Text), "a text row");
        undo(&|s| field(s).is_some_and(|f| f.value.is_empty() && f.key == "ab"), "the typed key alone");
        undo(&|s| field(s).is_some_and(|f| f.key.is_empty()), "an empty key");
        undo(&|s| s.tabs.active_tab().form_fields.is_empty(), "no rows");
        undo(&|s| s.tabs.active_tab().body_type == BodyType::None, "no body");
        assert!(state.tabs.active_tab().is_pristine());
    }

    #[test]
    fn an_edit_in_an_expanded_form_value_is_undoable() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::FormFieldAdded);
        let id = state.tabs.active_tab().form_fields[0].id.clone();
        send(&mut state, RequestMsg::FormFieldValueChanged(id.clone(), "line\nvalue".into()));
        send(&mut state, RequestMsg::FormValueExpandToggled(id.clone()));
        send(&mut state, RequestMsg::FormValueEdited(id.clone(), EditorMessage::SelectAll));
        send(&mut state, RequestMsg::FormValueEdited(id, EditorMessage::Paste("edited".into())));
        assert_eq!(state.tabs.active_tab().form_fields[0].value, "edited");
        send(&mut state, RequestMsg::Undo);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.form_fields[0].value, "line\nvalue");
        let viewer = &tab.form_viewers[&tab.form_fields[0].id];
        assert_eq!(viewer.editor().content(), "line\nvalue", "the open editor shows the restored value");
    }

    /// Body typed after an import is a step of its own: undoing the import
    /// never takes it along, so it can't be lost to the next edit.
    #[test]
    fn body_typed_after_an_import_is_undone_before_the_import() {
        let (_dir, mut state) = app();
        state.tabs.active_tab_mut().reset_body_editor("old");
        send(&mut state, RequestMsg::ImportCurl("curl https://new.io -d 'imported'".into()));
        send(&mut state, RequestMsg::BodyEdited(EditorMessage::SelectAll));
        send(&mut state, RequestMsg::BodyEdited(EditorMessage::Paste("typed".into())));
        let body = |state: &AppState| state.tabs.active_tab().body_editor.content();

        send(&mut state, RequestMsg::Undo);
        assert_eq!(body(&state), "imported", "the typing goes first");
        assert_eq!(state.tabs.active_tab().url, "https://new.io");
        send(&mut state, RequestMsg::Undo);
        assert_eq!(body(&state), "old");
        send(&mut state, RequestMsg::Redo);
        send(&mut state, RequestMsg::Redo);
        assert_eq!(body(&state), "typed");
    }

    #[test]
    fn steps_that_would_change_nothing_are_skipped() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::UrlChanged("a".into()));
        send(&mut state, RequestMsg::TabSelected(crate::message::RequestTab::Headers));
        send(&mut state, RequestMsg::UrlChanged("ab".into()));
        send(&mut state, RequestMsg::UrlChanged("a".into()));
        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().url.is_empty(), "one undo, one visible change");
    }

    #[test]
    fn undoing_back_to_what_was_saved_clears_modified() {
        let (_dir, mut state) = app();
        saved_tab(&mut state, "https://x.io/users?page=1&q=a");
        send(&mut state, RequestMsg::UrlChanged("https://x.io/users?page=2&q=a".into()));
        assert!(state.tabs.active_tab().modified);
        send(&mut state, RequestMsg::Undo);
        assert!(!state.tabs.active_tab().modified, "params rebuilt on open still match the saved ones");
        send(&mut state, RequestMsg::Redo);
        assert!(state.tabs.active_tab().modified);

        send(&mut state, RequestMsg::Undo);
        send(&mut state, RequestMsg::BodyEdited(EditorMessage::Paste("typed".into())));
        send(&mut state, RequestMsg::HeaderAdded);
        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().modified, "the body still differs");
    }

    #[test]
    fn undoing_every_edit_of_a_new_tab_leaves_it_pristine() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::UrlChanged("https://x.io".into()));
        send(&mut state, RequestMsg::MethodChanged(crate::domain::request::HttpMethod::Post));
        send(&mut state, RequestMsg::Undo);
        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().is_pristine());
    }

    /// With the body editor focused but holding no history of its own (an
    /// import just rebuilt it), undo goes to the request and takes the
    /// import back; once the editor has history, undo is the editor's.
    #[test]
    fn undo_in_a_body_editor_rebuilt_by_an_import_undoes_the_import() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::ImportCurl("curl https://new.io -d 'imported'".into()));
        let tab = state.tabs.active_tab_mut();
        assert_eq!(tab.active_request_tab, crate::message::RequestTab::Body);
        focus(&mut tab.body_editor);
        assert!(!state.code_editor_keeps_history_key(false), "the request undoes the import");
        assert!(state.code_editor_keeps_history_key(true), "nothing to redo: the editor keeps the key");

        send(&mut state, RequestMsg::BodyEdited(EditorMessage::Paste("typed".into())));
        focus(&mut state.tabs.active_tab_mut().body_editor);
        assert!(state.code_editor_keeps_history_key(false), "the editor undoes its own typing");
    }

    /// A format too large to paste through the editor rebuilds it behind a
    /// request step, as an import does: undo in the body takes it back.
    #[test]
    fn undo_in_a_body_editor_rebuilt_by_a_large_format_undoes_the_format() {
        let (_dir, mut state) = app();
        let tab = state.tabs.active_tab_mut();
        tab.active_request_tab = crate::message::RequestTab::Body;
        tab.reset_body_editor("{}");
        let _ = tab.replace_body_text(format!("{{}}{}", " ".repeat(crate::consts::BODY_PASTE_LIMIT)));
        focus(&mut tab.body_editor);
        assert!(!state.code_editor_keeps_history_key(false));
        send(&mut state, RequestMsg::Undo);
        assert_eq!(state.tabs.active_tab().body_editor.content(), "{}");
    }

    #[test]
    fn an_expanded_form_value_keeps_undo_for_itself() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::BodyTypeChanged(BodyType::FormData));
        send(&mut state, RequestMsg::FormFieldAdded);
        let id = state.tabs.active_tab().form_fields[0].id.clone();
        send(&mut state, RequestMsg::FormValueExpandToggled(id.clone()));
        let tab = state.tabs.active_tab_mut();
        tab.active_request_tab = crate::message::RequestTab::Body;
        tab.form_viewers[&id].editor().request_focus();
        let _ = tab.update_form_viewer(&id, &EditorMessage::CanvasFocusGained);
        assert!(state.any_visible_code_editor_focused());
        assert!(state.code_editor_keeps_history_key(false));
    }

    #[test]
    fn non_edits_record_nothing() {
        let mut tab = RequestTabState::new();
        record_undo(&mut tab, &RequestMsg::Send);
        record_undo(&mut tab, &RequestMsg::Undo);
        record_undo(
            &mut tab,
            &RequestMsg::TabSelected(crate::message::RequestTab::Headers),
        );
        assert!(tab.undo.is_empty());
    }

    #[test]
    fn snapshot_restores_all_fields() {
        let mut tab = RequestTabState::new();
        tab.url = "first".into();
        tab.bearer_token = "tok1".into();
        record_undo(&mut tab, &RequestMsg::UrlChanged("ignored".into()));
        tab.url = "second".into();
        tab.bearer_token = "tok2".into();
        let prev = tab.undo.pop().unwrap();
        tab.restore_edit(prev);
        assert_eq!(tab.url, "first");
        assert_eq!(tab.bearer_token, "tok1");
    }
}

/// Import a command pasted into the active tab, parsing it off the UI thread
/// when it is large.
fn import_command(
    state: &mut AppState,
    cmd: String,
    parse: fn(&str) -> curl::ParsedCurl,
) -> Task<Message> {
    let tab = state.tabs.active_tab_mut();
    if cmd.len() > ASYNC_IMPORT_LEN {
        let tab_id = tab.id.clone();
        state.status_message = Some(format!("Parsing {} command…", human_size(cmd.len())));
        state.importing = true;
        return parse_command_off_thread(tab_id, cmd, parse);
    }
    let (status, reads) = import_into(tab, parse(&cmd), cmd.len());
    state.status_message = Some(status);
    reads
}

/// Load a parsed command into `tab` as one undoable step, body included.
/// Returns the status line and the reads of the files the command attaches.
fn import_into(
    tab: &mut RequestTabState,
    parsed: curl::ParsedCurl,
    cmd_len: usize,
) -> (String, Task<Message>) {
    tab.checkpoint(Keeps::Body);
    tab.last_edit = None;
    if parsed.url.is_some() || parsed.body.is_some() {
        // The command replaces the body a running format started from.
        tab.jobs.cancel(JobKind::Format);
    }
    let Applied { notes, uploads } = apply_parsed_command(tab, parsed, cmd_len);
    show_rows_in_bulk_editors(tab);
    (import_status(&notes), read_uploads(&tab.id, uploads))
}

/// Parse a command on the blocking pool, then apply it via
/// `ImportCommandParsed`. Used for large URL-bar pastes and always for the
/// clipboard/file import path, whose bytes never enter a text widget.
fn parse_command_off_thread(
    tab_id: String,
    cmd: String,
    parse: fn(&str) -> curl::ParsedCurl,
) -> Task<Message> {
    Task::perform(parse_off_thread(tab_id, cmd, parse), Message::Request)
}

async fn parse_off_thread(
    tab_id: String,
    cmd: String,
    parse: fn(&str) -> curl::ParsedCurl,
) -> RequestMsg {
    let cmd_len = cmd.len();
    match tokio::task::spawn_blocking(move || parse(&cmd)).await {
        Ok(parsed) => RequestMsg::ImportCommandParsed { tab_id, parsed, cmd_len },
        Err(e) => RequestMsg::ImportCommandFailed(e.to_string()),
    }
}

/// Apply command text obtained without a text widget (clipboard/file import)
/// to tab `tab_id`. Unrecognized text is reported, never stored: only
/// commands produce tabs.
fn import_pasted_text(state: &mut AppState, tab_id: String, text: String) -> Task<Message> {
    let parse: fn(&str) -> curl::ParsedCurl = match classify_pasted_command(&text) {
        PastedCommand::Curl => curl::parse,
        PastedCommand::Httpie => httpie::parse,
        PastedCommand::Other => {
            state.importing = false;
            state.status_message =
                Some("That isn't a curl or HTTPie command — nothing imported.".to_owned());
            return Task::none();
        }
    };
    state.status_message = Some(format!("Parsing {} command…", human_size(text.len())));
    parse_command_off_thread(tab_id, text, parse)
}

/// Read a file for upload. Uploads live in the request itself (and so in
/// autosave and history), so oversized files are refused before being read.
async fn read_upload(path: &Path) -> Result<PickedFile, String> {
    let name = path
        .file_name()
        .map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let bytes = crate::services::files::read_capped(path, IMPORT_FILE_LIMIT)
        .await
        .map_err(|e| e.describe(&name, IMPORT_FILE_LIMIT))?;
    Ok(PickedFile { name, base64: base64::engine::general_purpose::STANDARD.encode(bytes) })
}

/// One read per file a command attaches, each landing through
/// `FormFieldFilePicked`.
fn read_uploads(tab_id: &str, uploads: Vec<PendingUpload>) -> Task<Message> {
    Task::batch(uploads.into_iter().map(|PendingUpload { field_id, written, path }| {
        let tab_id = tab_id.to_owned();
        Task::perform(async move { read_upload(&path).await }, move |file| {
            Message::Request(RequestMsg::FormFieldFilePicked {
                tab_id,
                field_id,
                pasted_path: Some(written),
                file,
            })
        })
    }))
}

/// Land a file read for form field `field_id`. A file a pasted command named
/// is announced with its size, so a snippet can't attach one unnoticed.
fn attach_upload(
    state: &mut AppState,
    tab_id: &str,
    field_id: &str,
    pasted_path: Option<String>,
    file: Result<PickedFile, String>,
) {
    let Some(tab) = state.tabs.get_mut(tab_id) else { return };
    let Some(index) = tab.form_fields.iter().position(|f| f.id == field_id) else { return };
    if file.is_ok() && pasted_path.is_none() {
        tab.checkpoint(Keeps::Form);
        tab.last_edit = None;
    }
    let field = &mut tab.form_fields[index];
    let note = match (file, pasted_path) {
        (Ok(file), None) => {
            field.mime_type = guess_mime(&file.name);
            field.file_name = Some(file.name);
            field.file_data = Some(file.base64);
            tab.modified = true;
            return;
        }
        (Err(reason), None) => {
            state.status_message = Some(reason);
            return;
        }
        (Ok(file), Some(path)) => {
            let note = format!("Attached {path} ({}).", human_size(file.size()));
            field.file_data = Some(file.base64);
            tab.modified = true;
            note
        }
        (Err(reason), Some(_)) => format!("Field {}: {reason}. Pick the file again.", field.key),
    };
    // A command's files land one by one after its import status: add to it.
    state.status_message = Some(match state.status_message.take() {
        Some(status) => format!("{status} {note}"),
        None => note,
    });
}

/// Whether a paste skips the URL bar: commands go to the importer with their
/// newlines intact, and anything huge is too big for a single-line input.
fn paste_bypasses_url_bar(text: &str) -> bool {
    text.len() > URL_GUARD_LEN || classify_pasted_command(text) != PastedCommand::Other
}

/// Status line for a finished import: anything that could not be carried
/// over is worth reading before sending.
fn import_status(notes: &[String]) -> String {
    if notes.is_empty() {
        "Command imported.".to_owned()
    } else {
        format!("Command imported. {}", notes.join(" "))
    }
}

/// What applying a command leaves to do.
struct Applied {
    /// What didn't make it across, phrased for the user.
    notes: Vec<String>,
    uploads: Vec<PendingUpload>,
}

/// A file a `-F field=@path` attaches, read after the command is applied.
struct PendingUpload {
    field_id: String,
    /// The path as the command wrote it.
    written: String,
    path: PathBuf,
}

/// Load a parsed command into `tab`.
///
/// A command with a URL describes a whole request, so it replaces the tab's
/// request rather than merging into it: an old method, body, headers or auth
/// must not ride along with the new URL. A command without one is still
/// being typed, and only what it does hold is applied.
fn apply_parsed_command(
    tab: &mut RequestTabState,
    parsed: curl::ParsedCurl,
    cmd_len: usize,
) -> Applied {
    use crate::domain::request::{AuthType, HttpMethod, KeyValue};
    use crate::message::RequestTab;
    use crate::state::tabs::make_code_editor;

    let curl::ParsedCurl {
        method,
        url,
        header: mut headers,
        body,
        cookies,
        form,
        mut notes,
    } = parsed;

    // A paste that parses to no URL must not linger in the URL bar: a
    // multi-MB command would sit in the single-line input and freeze layout
    // every frame.
    if url.is_none() && cmd_len > PASTE_GUARD_LEN {
        tab.set_url(String::new());
        tab.modified = true;
    }

    if let Some(url) = url {
        tab.set_url(url);
        tab.method = HttpMethod::Get;
        tab.params = sync_params_from_url(&tab.url, &[]);
        tab.headers.clear();
        tab.body_type = BodyType::None;
        tab.body_editor = make_code_editor("", "json");
        tab.graphql_variables_editor = make_code_editor("", "json");
        tab.form_fields.clear();
        tab.form_viewers.clear();
        tab.auth_type = AuthType::None;
        tab.cookie_string.clear();
        tab.request_vars.clear();
        tab.completion = None;
    }
    if let Some(method) = method {
        match method.parse() {
            Ok(m) => tab.method = m,
            Err(_) => notes.push(format!(
                "Rustman can't send {method} requests, so this one is {}.",
                tab.method.as_str()
            )),
        }
    }

    let has_auth = apply_auth(tab, &mut headers, &cookies);

    let content_type = headers.get("content-type").map(str::to_ascii_lowercase);
    if !headers.is_empty() {
        tab.headers = headers
            .into_iter()
            .map(|(key, value)| KeyValue {
                id: uuid::Uuid::new_v4().to_string(),
                key,
                value,
                enabled: true,
            })
            .collect();
    }

    let has_body = body.is_some();
    if let Some(body) = body {
        let header_type = content_type.as_deref();
        let is_json = header_type.is_some_and(|ct| ct.contains("json"))
            || rustman_core::text::is_json_document(&body);
        let trimmed = body.trim_start();
        let is_xml = header_type.is_some_and(|ct| ct.contains("xml"))
            || (!is_json && (trimmed.starts_with("<?xml") || trimmed.starts_with('<')));
        let (body_type, syntax) = if is_json {
            (BodyType::Json, "json")
        } else if is_xml {
            (BodyType::Xml, "xml")
        } else {
            (BodyType::Text, "txt")
        };
        tab.body_type = body_type;
        tab.body_editor = make_code_editor(&body, syntax);
    }

    let mut uploads = Vec::new();
    if !form.is_empty() {
        tab.body_type = BodyType::FormData;
        // Fresh rows, fresh ids: any expanded viewers point at dead rows.
        tab.form_viewers.clear();
        tab.form_fields = form
            .into_iter()
            .map(|f| form_field_from_command(f, &mut notes, &mut uploads))
            .collect();
    }

    let focus = if has_body || !tab.form_fields.is_empty() {
        Some(RequestTab::Body)
    } else if has_auth {
        Some(RequestTab::Auth)
    } else if !tab.params.is_empty() {
        Some(RequestTab::Params)
    } else if !tab.headers.is_empty() {
        Some(RequestTab::Headers)
    } else {
        None
    };
    tab.refresh_body_json_error();
    if let Some(focus) = focus {
        tab.active_request_tab = focus;
    }
    tab.modified = true;
    Applied { notes, uploads }
}

/// Move a recognized `Authorization` header and the command's cookies into
/// the auth tab. Returns whether an `Authorization` header was taken.
fn apply_auth(
    tab: &mut RequestTabState,
    headers: &mut curl::Headers,
    cookies: &[(String, String)],
) -> bool {
    use crate::domain::request::AuthType;

    let auth = headers.get("authorization").and_then(detect_auth);
    let has_auth = auth.is_some();
    if let Some(auth) = auth {
        headers.remove("authorization");
        match auth {
            DetectedAuth::Bearer(token) => {
                tab.auth_type = AuthType::Bearer;
                tab.bearer_token = token;
            }
            DetectedAuth::Basic { user, pass } => {
                tab.auth_type = AuthType::Basic;
                tab.basic_user = user;
                tab.basic_pass = pass;
            }
        }
    }

    if !cookies.is_empty() {
        let cookie_string = cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        if has_auth {
            // Auth is taken, and cookie auth is the only other place the app
            // sends cookies from: a Cookie header keeps them on the wire.
            headers.push("Cookie", cookie_string);
        } else {
            tab.auth_type = AuthType::Cookie;
            tab.cookie_string = cookie_string;
        }
    }
    has_auth
}

#[derive(Debug, PartialEq, Eq)]
enum DetectedAuth {
    Bearer(String),
    Basic { user: String, pass: String },
}

/// Recognize an `Authorization` value the auth tab can represent. Anything
/// else (other schemes, `Basic {{token}}` that isn't base64) stays a header.
fn detect_auth(value: &str) -> Option<DetectedAuth> {
    let (scheme, credentials) = value.trim().split_once(' ')?;
    let credentials = credentials.trim();
    if credentials.is_empty() {
        return None;
    }
    if scheme.eq_ignore_ascii_case("bearer") {
        return Some(DetectedAuth::Bearer(credentials.to_owned()));
    }
    if scheme.eq_ignore_ascii_case("basic") {
        let decoded = base64::engine::general_purpose::STANDARD.decode(credentials).ok()?;
        let decoded = String::from_utf8(decoded).ok()?;
        let (user, pass) = decoded.split_once(':').unwrap_or((&decoded, ""));
        return Some(DetectedAuth::Basic { user: user.to_owned(), pass: pass.to_owned() });
    }
    None
}

/// A form row for one `-F` field. A file field is applied with its file still
/// to read: queued in `uploads` when the path is absolute or `~/`, noted
/// otherwise, since a relative path was relative to a shell we never saw.
fn form_field_from_command(
    f: curl::CurlForm,
    notes: &mut Vec<String>,
    uploads: &mut Vec<PendingUpload>,
) -> crate::domain::request::FormField {
    use crate::domain::request::{FormField, FormFieldType};

    let mut field = FormField {
        id: uuid::Uuid::new_v4().to_string(),
        key: f.key,
        value: String::new(),
        field_type: FormFieldType::Text,
        enabled: true,
        file_name: None,
        file_data: None,
        mime_type: f.content_type,
    };
    if !f.is_file {
        field.value = f.value;
        return field;
    }

    let path = expand_home(&f.value);
    let name = path
        .file_name()
        .map_or_else(|| f.value.clone(), |n| n.to_string_lossy().into_owned());
    field.field_type = FormFieldType::File;
    if field.mime_type.is_none() {
        field.mime_type = guess_mime(&name);
    }
    field.file_name = Some(name);
    if path.is_absolute() {
        uploads.push(PendingUpload { field_id: field.id.clone(), written: f.value, path });
    } else {
        notes.push(format!(
            "Field {}: {} is a relative path; pick the file again.",
            field.key, f.value
        ));
    }
    field
}

fn expand_home(path: &str) -> std::path::PathBuf {
    match path.strip_prefix("~/").zip(dirs::home_dir()) {
        Some((rest, home)) => home.join(rest),
        None => std::path::PathBuf::from(path),
    }
}

/// Best-effort Content-Type from a file extension for multipart uploads.
fn guess_mime(name: &str) -> Option<String> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    let m = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "xml" => "application/xml",
        "csv" => "text/csv",
        "txt" | "log" => "text/plain",
        "html" | "htm" => "text/html",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "xls" => "application/vnd.ms-excel",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "doc" => "application/msword",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "ppt" => "application/vnd.ms-powerpoint",
        _ => return None,
    };
    Some(m.to_owned())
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

    #[test]
    fn closing_from_the_open_tabs_menu_keeps_the_menu_open() {
        let dir = TempDir::new("close-from-menu");
        let (mut state, before) = three_tabs(&dir);
        state.chrome.open_menu = Some(crate::message::MenuId::OpenTabs);
        let _ = handle(&mut state, RequestMsg::CloseTabFromMenu(before[1].clone()));
        assert_eq!(ids(&state), [before[0].clone(), before[2].clone()]);
        let _ = crate::app::update::update(&mut state, Message::App(AppMsg::MenuDismissed));
        assert_eq!(
            state.chrome.open_menu,
            Some(crate::message::MenuId::OpenTabs),
            "the menu stays open after closing a tab from it"
        );
        let _ = crate::app::update::update(&mut state, Message::App(AppMsg::MenuDismissed));
        assert_eq!(state.chrome.open_menu, None, "a later outside click closes it");
    }

    #[test]
    fn closing_the_last_tab_from_the_menu_also_closes_the_menu() {
        let dir = TempDir::new("close-last-from-menu");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let id = ids(&state)[0].clone();
        state.chrome.open_menu = Some(crate::message::MenuId::OpenTabs);
        let _ = handle(&mut state, RequestMsg::CloseTabFromMenu(id));
        let _ = crate::app::update::update(&mut state, Message::App(AppMsg::MenuDismissed));
        assert!(state.tabs.shows_start());
        assert_eq!(state.chrome.open_menu, None);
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
        let _ = handle(&mut state, RequestMsg::ImportCurl("curl https://x.io -d '{\"new\":2}'".into()));
        let _ = crate::app::update::update(&mut state, formatted(1));
        assert_eq!(state.tabs.active_tab().body_editor.content(), "{\"new\":2}", "an import");

        let _ = handle(&mut state, RequestMsg::FormatBody);
        let _ = handle(&mut state, RequestMsg::Undo);
        let _ = crate::app::update::update(&mut state, formatted(3));
        assert_eq!(state.tabs.active_tab().body_editor.content(), "{\"old\":1}", "an undo");
    }
}

#[cfg(test)]
mod json_validation_tests {
    use super::*;
    use crate::domain::request::BodyType;
    use crate::message::RequestMsg;
    use crate::test_support::TempDir;

    #[test]
    fn json_body_errors_follow_edits_and_type_changes() {
        let dir = TempDir::new("json-validation");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab_mut();
        tab.body_type = BodyType::Json;
        tab.reset_body_editor("{\"aku\": \"test\",\n  sds : 32\n}");
        let error = tab.body_json_error.as_deref().expect("an unquoted key is an error");
        assert!(error.contains("key must be a string"), "{error}");
        assert!(error.contains("line 2"), "{error}");

        let tab = state.tabs.active_tab_mut();
        tab.reset_body_editor("{\"aku\": \"test\"}");
        assert_eq!(tab.body_json_error, None);

        let tab = state.tabs.active_tab_mut();
        tab.reset_body_editor("{oops");
        assert!(tab.body_json_error.is_some());
        let _ = handle(&mut state, RequestMsg::BodyTypeChanged(BodyType::Text));
        assert_eq!(state.tabs.active_tab().body_json_error, None);
        let _ = handle(&mut state, RequestMsg::BodyTypeChanged(BodyType::Json));
        assert!(state.tabs.active_tab().body_json_error.is_some());

        let _ = handle(
            &mut state,
            RequestMsg::BodyEdited(iced_code_editor::Message::Paste("{\"ok\": true}".into())),
        );
        // The paste lands after the old text, so the buffer is still invalid...
        assert!(state.tabs.active_tab().body_json_error.is_some());
        let _ = handle(
            &mut state,
            RequestMsg::BodyEdited(iced_code_editor::Message::SelectAll),
        );
        let _ = handle(
            &mut state,
            RequestMsg::BodyEdited(iced_code_editor::Message::Paste("{\"ok\": true}".into())),
        );
        assert_eq!(state.tabs.active_tab().body_json_error, None);
    }

    #[test]
    fn loading_a_saved_invalid_json_body_shows_the_error() {
        let mut saved = crate::domain::collection::SavedRequest::new_in("c".into(), "r".into());
        saved.body_type = BodyType::Json;
        saved.body = "{oops".into();
        let tab = RequestTabState::from_saved(&saved);
        assert!(tab.body_json_error.is_some());
    }
}

#[cfg(test)]
mod stale_row_tests {
    use super::*;
    use crate::test_support::TempDir;

    #[test]
    fn a_message_for_a_removed_row_never_lands_on_another() {
        let dir = TempDir::new("stale-rows");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        for _ in 0..2 {
            let _ = handle(&mut state, RequestMsg::HeaderAdded);
            let _ = handle(&mut state, RequestMsg::ParamAdded);
        }
        let tab = state.tabs.active_tab();
        let (header, param) = (tab.headers[0].id.clone(), tab.params[0].id.clone());
        for _ in 0..2 {
            let _ = handle(&mut state, RequestMsg::HeaderRemoved(header.clone()));
            let _ = handle(&mut state, RequestMsg::ParamRemoved(param.clone()));
        }
        for msg in [
            RequestMsg::HeaderToggled(header.clone()),
            RequestMsg::HeaderKeyChanged(header.clone(), "k".into()),
            RequestMsg::HeaderValueChanged(header, "v".into()),
            RequestMsg::ParamToggled(param.clone()),
            RequestMsg::ParamKeyChanged(param.clone(), "k".into()),
            RequestMsg::ParamValueChanged(param, "v".into()),
        ] {
            let _ = handle(&mut state, msg);
        }
        let tab = state.tabs.active_tab();
        assert_eq!((tab.headers.len(), tab.params.len()), (1, 1), "the double remove took one row each");
        let untouched = |r: &crate::domain::request::KeyValue| r.enabled && r.key.is_empty() && r.value.is_empty();
        assert!(untouched(&tab.headers[0]) && untouched(&tab.params[0]), "the next row was left alone");
    }

    #[test]
    fn a_message_for_a_removed_form_row_never_lands_on_another() {
        use crate::domain::request::FormFieldType;
        let dir = TempDir::new("stale-form-rows");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        for _ in 0..2 {
            let _ = handle(&mut state, RequestMsg::FormFieldAdded);
        }
        let first = state.tabs.active_tab().form_fields[0].id.clone();
        for _ in 0..2 {
            let _ = handle(&mut state, RequestMsg::FormFieldRemoved(first.clone()));
        }
        for msg in [
            RequestMsg::FormFieldToggled(first.clone()),
            RequestMsg::FormFieldKeyChanged(first.clone(), "k".into()),
            RequestMsg::FormFieldValueChanged(first.clone(), "v".into()),
            RequestMsg::FormFieldTypeToggled(first),
        ] {
            let _ = handle(&mut state, msg);
        }
        let fields = &state.tabs.active_tab().form_fields;
        assert_eq!(fields.len(), 1, "the double remove took one row");
        let next = &fields[0];
        assert!(
            next.enabled
                && next.key.is_empty()
                && next.value.is_empty()
                && next.field_type == FormFieldType::Text
        );
    }
}

#[cfg(test)]
mod append_tests {
    use super::*;
    use crate::message::KvField;
    use crate::test_support::TempDir;

    /// Types `text` into a table's placeholder `field` the way the cells
    /// see it: the first key appends a row, the rest edit that row.
    fn type_into_placeholder(
        state: &mut AppState,
        text: &str,
        append: fn(KvField, String) -> RequestMsg,
        edit: fn(String, String) -> RequestMsg,
        rows: fn(&RequestTabState) -> &[crate::domain::request::KeyValue],
        field: KvField,
    ) {
        let mut typed = String::new();
        for (i, c) in text.chars().enumerate() {
            typed.push(c);
            if i == 0 {
                let focus = handle(state, append(field, typed.clone()));
                assert!(focus.units() > 0, "the append moves the focus");
            } else {
                let id = rows(state.tabs.active_tab()).last().unwrap().id.clone();
                let _ = handle(state, edit(id, typed.clone()));
            }
        }
    }

    #[test]
    fn typing_into_the_placeholder_builds_one_row_and_follows_it() {
        let dir = TempDir::new("kv-append");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        type_into_placeholder(&mut state, "abc", RequestMsg::ParamAppended, RequestMsg::ParamKeyChanged, |t| &t.params, KvField::Key);
        type_into_placeholder(&mut state, "xyz", RequestMsg::HeaderAppended, RequestMsg::HeaderValueChanged, |t| &t.headers, KvField::Value);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.params.len(), 1);
        assert_eq!(tab.params[0].key, "abc");
        assert_eq!(tab.headers.len(), 1);
        assert_eq!(tab.headers[0].value, "xyz");
        assert!(tab.url.ends_with("?abc"), "the URL follows: {}", tab.url);
    }

    #[test]
    fn typing_into_the_form_placeholder_builds_one_row_and_follows_it() {
        let dir = TempDir::new("form-append");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let focus = handle(&mut state, RequestMsg::FormFieldAppended(KvField::Key, "a".into()));
        assert!(focus.units() > 0, "the append moves the focus");
        let id = state.tabs.active_tab().form_fields[0].id.clone();
        let _ = handle(&mut state, RequestMsg::FormFieldKeyChanged(id.clone(), "ab".into()));
        let focus = handle(&mut state, RequestMsg::FormFieldAppended(KvField::Value, "v".into()));
        assert!(focus.units() > 0, "the append moves the focus");
        let _ = handle(&mut state, RequestMsg::FormFieldToggled(id));
        let tab = state.tabs.active_tab();
        assert_eq!(tab.form_fields.len(), 2);
        assert_eq!(tab.form_fields[0].key, "ab");
        assert!(!tab.form_fields[0].enabled);
        assert_eq!(tab.form_fields[1].value, "v");
    }
}

#[cfg(test)]
mod variable_tests {
    use super::*;
    use crate::domain::environment::{AppEnvironment, EnvVariable, VariableKind};
    use crate::domain::collection::{Collection, SavedRequest};
    use crate::message::{AppMsg, Message, RequestTab, VariableScopeChoice};
    use crate::test_support::TempDir;

    fn app() -> (TempDir, AppState) {
        let dir = TempDir::new("request-vars");
        let state = crate::app::boot::load(dir.path().to_path_buf());
        (dir, state)
    }

    fn send(state: &mut AppState, msg: RequestMsg) {
        let _ = handle(state, msg);
    }

    #[test]
    fn request_variables_keep_their_metadata_and_undo() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::VarAdded);
        let id = state.tabs.active_tab().request_vars[0].id.clone();
        send(&mut state, RequestMsg::VarKeyChanged(id.clone(), "token".into()));
        send(&mut state, RequestMsg::VarValueChanged(id.clone(), "s3cret".into()));
        send(&mut state, RequestMsg::VarKindChanged(id.clone(), VariableKind::Boolean));
        send(&mut state, RequestMsg::VarSecretToggled(id.clone()));
        send(&mut state, RequestMsg::VarDescriptionChanged(id.clone(), "api token".into()));
        send(&mut state, RequestMsg::VarToggled(id.clone()));
        let row = state.tabs.active_tab().request_vars[0].clone();
        assert_eq!(row.key, "token");
        assert_eq!(row.value, "s3cret");
        assert_eq!(row.kind, VariableKind::Boolean);
        assert!(row.secret && !row.enabled);
        assert_eq!(row.description, "api token");
        assert!(state.tabs.active_tab().modified);
        assert_eq!(state.tabs.active_tab().to_request().request_vars.len(), 1);

        // A blank row isn't written out with the request.
        send(&mut state, RequestMsg::VarAdded);
        assert_eq!(state.tabs.active_tab().request_vars.len(), 2);
        assert_eq!(state.tabs.active_tab().to_request().request_vars.len(), 1);

        send(&mut state, RequestMsg::Undo);
        assert_eq!(state.tabs.active_tab().request_vars.len(), 1, "undo removes the blank row");
        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().request_vars[0].enabled, "undo restores the toggle");
        send(&mut state, RequestMsg::Redo);
        assert!(!state.tabs.active_tab().request_vars[0].enabled);
    }

    #[test]
    fn request_variables_enter_the_resolver_scope() {
        let (_dir, mut state) = app();
        let mut environment = AppEnvironment {
            id: "e".into(),
            name: "Local".into(),
            variables: vec![EnvVariable::new("host".into(), "env.test".into())],
            is_active: true,
            color: None,
            parent_id: None,
        };
        environment.variables[0].secret = true;
        state.environments.push(environment);
        let mut collection = Collection::new("API".into());
        collection.id = "c".into();
        collection.variables = vec![EnvVariable::new("host".into(), "collection.test".into())];
        state.collections.push(collection);
        {
            let tab = state.tabs.active_tab_mut();
            tab.saved_as = Some(("c".into(), "r".into()));
            tab.request_vars = vec![EnvVariable::new("host".into(), "request.test".into())];
        }
        let tab = state.tabs.active_tab();
        let scope = state.scope_for_tab(tab, state.active_env());
        assert_eq!(scope.get("host").as_deref(), Some("request.test"));
        let entries = scope.entries();
        let host = entries.iter().find(|e| e.name == "host").unwrap();
        assert_eq!(host.scope.label(), "Request");
        assert!(!host.secret, "a request variable overrides the environment's secret flag");
    }

    #[test]
    fn dotenv_is_the_lowest_layer_and_its_entries_are_secret() {
        let (dir, mut state) = app();
        std::fs::write(
            dir.path().join(".env"),
            "host=dotenv.test\nonly_dotenv=from-dotenv\nPATH=from-dotenv\n",
        )
        .unwrap();
        let mut collection = Collection::new("API".into());
        collection.id = "c".into();
        collection.variables = vec![EnvVariable::new("host".into(), "collection.test".into())];
        collection.settings = Some(Box::new(crate::domain::collection::CollectionSettings {
            env_file: ".env".into(),
            ..Default::default()
        }));
        state.collections.push(collection);
        state.global_variables.insert("host".into(), "global.test".into());
        {
            let tab = state.tabs.active_tab_mut();
            tab.saved_as = Some(("c".into(), "r".into()));
        }
        let tab = state.tabs.active_tab();
        let scope = state.scope_for_tab(tab, state.active_env());
        assert_eq!(scope.get("host").as_deref(), Some("collection.test"));
        assert_eq!(scope.get("only_dotenv").as_deref(), Some("from-dotenv"));
        assert_eq!(scope.get("PATH").as_deref(), Some("from-dotenv"));
        assert_eq!(
            scope.get("process.env.PATH"),
            std::env::var("PATH").ok(),
            "process.env still reads the OS environment, not .env"
        );
        let entries = scope.entries();
        let only_dotenv = entries
            .iter()
            .find(|e| e.name == "only_dotenv")
            .expect(".env entry listed");
        assert_eq!(only_dotenv.scope.label(), ".env");
        assert!(only_dotenv.secret);
        let host = entries.iter().find(|e| e.name == "host").unwrap();
        assert_eq!(host.scope.label(), "Collection");
    }

    #[test]
    fn completion_opens_on_placeholder_input_and_inserts_the_pick() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::UrlChanged("https://api.test/users?token={{to".into()));
        let completion = state.tabs.active_tab().completion.as_ref().expect("completion");
        assert_eq!(completion.field, CompletionField::Url);
        assert_eq!(completion.query, "to");
        send(&mut state, RequestMsg::CompletionAccepted("token".into()));
        assert_eq!(state.tabs.active_tab().url, "https://api.test/users?token={{token}}");
        assert!(state.tabs.active_tab().completion.is_none());

        send(&mut state, RequestMsg::UrlChanged("https://api.test/".into()));
        assert!(state.tabs.active_tab().completion.is_none());
        send(&mut state, RequestMsg::CompletionRequested);
        let completion = state.tabs.active_tab().completion.as_ref().expect("Alt+Space opens");
        assert_eq!(completion.query, "");
        send(&mut state, RequestMsg::CompletionAccepted("host".into()));
        assert_eq!(state.tabs.active_tab().url, "https://api.test/{{host}}");

        send(&mut state, RequestMsg::HeaderAdded);
        let header_id = state.tabs.active_tab().headers[0].id.clone();
        send(&mut state, RequestMsg::HeaderValueChanged(header_id.clone(), "Bearer {{tok".into()));
        let completion = state.tabs.active_tab().completion.as_ref().expect("completion");
        assert_eq!(completion.field, CompletionField::HeaderValue(header_id));
        assert_eq!(completion.query, "tok");
        send(&mut state, RequestMsg::CompletionAccepted("token".into()));
        assert_eq!(state.tabs.active_tab().headers[0].value, "Bearer {{token}}");
    }

    #[test]
    fn completion_uses_collection_variables_and_the_caret_inside_the_url() {
        use iced::widget::text_editor::{Action, Edit, Motion};
        use rustman_core::vars::VariableScopeKind;

        let (_dir, mut state) = app();
        let mut collection = Collection::new("API".into());
        collection.variables = vec![EnvVariable::new(
            "base".into(),
            "https://collection.test".into(),
        )];
        let collection_id = collection.id.clone();
        state.collections.push(collection);
        let mut saved = SavedRequest::new_in(collection_id.clone(), "r".into());
        saved.url = "/api/mon-h58/get-data-outroute".into();
        saved.params = sync_params_from_url(&saved.url, &[]);
        state.requests.entry(collection_id).or_default().push(saved.clone());
        state.tabs.open_request(&saved);

        // Type `{{` at the start of an existing path: the query is empty,
        // not the path after the braces, so collection variables show up.
        send(&mut state, RequestMsg::UrlEdited(Action::Move(Motion::DocumentStart)));
        send(&mut state, RequestMsg::UrlEdited(Action::Edit(Edit::Insert('{'))));
        send(&mut state, RequestMsg::UrlEdited(Action::Edit(Edit::Insert('{'))));
        let tab = state.tabs.active_tab();
        assert_eq!(tab.url, "{{/api/mon-h58/get-data-outroute");
        let completion = tab.completion.as_ref().expect("completion opens on {{");
        assert_eq!(completion.field, CompletionField::Url);
        assert_eq!(completion.query, "");
        assert_eq!(completion.cursor, 2);
        let scope = state.scope_for_tab(tab, state.active_env());
        let entries = crate::ui::request::completion::matching(tab, &scope);
        assert!(
            entries
                .iter()
                .any(|entry| entry.name == "base" && entry.scope == VariableScopeKind::Collection),
            "{entries:?}"
        );

        send(&mut state, RequestMsg::CompletionAccepted("base".into()));
        let tab = state.tabs.active_tab();
        assert_eq!(tab.url, "{{base}}/api/mon-h58/get-data-outroute");
        assert_eq!(tab.url_editor.cursor().position.column, "{{base}}".len());
        assert!(tab.completion.is_none());
    }

    #[test]
    fn completion_in_a_table_field_tracks_the_edit_caret() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::HeaderAdded);
        let id = state.tabs.active_tab().headers[0].id.clone();
        send(&mut state, RequestMsg::HeaderValueChanged(id.clone(), "https://api.test".into()));
        send(&mut state, RequestMsg::HeaderValueChanged(id.clone(), "{{https://api.test".into()));
        let completion = state.tabs.active_tab().completion.as_ref().expect("completion");
        assert_eq!(completion.query, "");
        assert_eq!(completion.cursor, 2);
        send(&mut state, RequestMsg::CompletionAccepted("host".into()));
        assert_eq!(
            state.tabs.active_tab().headers[0].value,
            "{{host}}https://api.test"
        );
    }

    #[test]
    fn creating_an_undefined_variable_in_request_and_global_scope_writes_there() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::VariableCreated {
            name: "host".into(),
            scope: VariableScopeChoice::Request,
        });
        let tab = state.tabs.active_tab();
        assert!(tab.request_vars.iter().any(|v| v.key == "host"));
        assert_eq!(tab.active_request_tab, RequestTab::Vars);
        assert!(tab.modified);
        assert_eq!(state.chrome.open_menu, None);
        assert!(state.chrome.variable_menu_name.is_none());
        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().request_vars.is_empty());

        state.global_variables.insert("other".into(), "kept".into());
        send(&mut state, RequestMsg::VariableCreated {
            name: "host".into(),
            scope: VariableScopeChoice::Global,
        });
        assert_eq!(state.global_variables.get("host").map(String::as_str), Some(""));
        assert_eq!(state.global_variables.get("other").map(String::as_str), Some("kept"));
        send(&mut state, RequestMsg::VariableCreated {
            name: "other".into(),
            scope: VariableScopeChoice::Global,
        });
        assert_eq!(state.global_variables.get("other").map(String::as_str), Some("kept"), "existing value survives");
    }

    #[test]
    fn creating_an_undefined_variable_in_the_environment_persists() {
        let dir = TempDir::new("create-var-env");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, RequestMsg::VariableCreated {
            name: "host".into(),
            scope: VariableScopeChoice::Environment,
        });
        assert_eq!(state.environments.len(), 1);
        assert!(state.environments[0].is_active);
        assert_eq!(state.environments[0].get("host"), Some(""));
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(reloaded.environments[0].get("host"), Some(""));
    }

    #[test]
    fn creating_an_undefined_variable_in_the_collection_needs_a_saved_request() {
        let dir = TempDir::new("create-var-collection");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        send(&mut state, RequestMsg::VariableCreated {
            name: "host".into(),
            scope: VariableScopeChoice::Collection,
        });
        assert!(state.collections.is_empty());
        assert!(state.status_message.as_deref().is_some_and(|m| m.contains("Save the request")));

        let collection = Collection::new("API".into());
        let collection_id = collection.id.clone();
        state.write(vec![Change::PutCollection(collection.clone())]);
        state.collections.push(collection);
        let saved = SavedRequest::new_in(collection_id.clone(), "r".into());
        state.requests.entry(collection_id.clone()).or_default().push(saved.clone());
        state.tabs.open_request(&saved);
        send(&mut state, RequestMsg::VariableCreated {
            name: "host".into(),
            scope: VariableScopeChoice::Collection,
        });
        assert!(state.collections[0].variables.iter().any(|v| v.key == "host"));
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert!(reloaded.collections[0].variables.iter().any(|v| v.key == "host"));
    }

    #[test]
    fn revealing_a_secret_is_ui_state_only() {
        let (_dir, mut state) = app();
        let msg = || Message::App(AppMsg::VariableRevealToggled("row".into()));
        let _ = crate::app::update::update(&mut state, msg());
        assert!(state.chrome.revealed_variables.contains("row"));
        assert!(!state.session_dirty);
        let _ = crate::app::update::update(&mut state, msg());
        assert!(!state.chrome.revealed_variables.contains("row"));
    }
}

#[cfg(test)]
mod tab_routing_tests {
    use super::*;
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
        let read = handle(&mut state, RequestMsg::ImportFromClipboard);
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
        let ready = |tab_id: &str| RequestMsg::ImportFileReady {
            tab_id: tab_id.to_owned(),
            file: Some(("cmd.sh".into(), Ok(b"curl https://file.test".to_vec()))),
        };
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
        let editors: [Editor; 5] = [
            (RequestMsg::BodyEdited, |t| t.body_editor.content()),
            (RequestMsg::GraphQLVariablesEdited, |t| t.graphql_variables_editor.content()),
            (RequestMsg::PreRequestScriptEdited, |t| t.pre_request_editor.content()),
            (RequestMsg::PostResponseScriptEdited, |t| t.post_response_editor.content()),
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
        let _ = handle(&mut state, RequestMsg::FormFieldAdded);
        let id = state.tabs.active_tab().form_fields[0].id.clone();
        let _ = handle(&mut state, RequestMsg::FormFieldValueChanged(id.clone(), "line 1\nline 2".into()));
        let _ = handle(&mut state, RequestMsg::FormValueExpandToggled(id.clone()));
        let read = handle(&mut state, RequestMsg::FormValueEdited(id, ctrl_v()));
        state.tabs.new_tab();
        deliver(&mut state, with_clipboard(read, "pasted"));
        assert!(state.tabs.tabs[0].form_fields[0].value.contains("pasted"));
    }
}

#[cfg(test)]
mod bulk_edit_tests {
    use super::*;
    use crate::test_support::TempDir;
    use iced::widget::text_editor::{Action, Edit, Motion};

    #[test]
    fn params_bulk_edit_keeps_a_value_holding_a_line_break() {
        let dir = TempDir::new("bulk-line-break");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let url = "https://x.test/?q=a%0Ab&flag";
        let _ = handle(&mut state, RequestMsg::UrlChanged(url.into()));
        let _ = handle(&mut state, RequestMsg::ParamsBulkToggle);
        let _ = handle(&mut state, RequestMsg::ParamsBulkToggle);
        assert_eq!(state.tabs.active_tab().url, url, "opening and closing changes nothing");

        let _ = handle(&mut state, RequestMsg::ParamsBulkToggle);
        for action in [Action::Move(Motion::DocumentEnd), Action::Edit(Edit::Insert('1'))] {
            let _ = handle(&mut state, RequestMsg::ParamsBulkEdited(action));
        }
        let _ = handle(&mut state, RequestMsg::ParamsBulkToggle);
        assert_eq!(state.tabs.active_tab().url, "https://x.test/?q=a%0Ab&flag=1", "an edit on another line");
    }

    fn bulk_text(bulk: &Option<iced::widget::text_editor::Content>) -> String {
        bulk.as_ref().map(iced::widget::text_editor::Content::text).unwrap_or_default()
    }

    #[test]
    fn a_url_edit_shows_in_an_open_params_bulk_editor() {
        let dir = TempDir::new("bulk-url-edit");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let _ = handle(&mut state, RequestMsg::UrlChanged("https://x.test/?q=a".into()));
        let _ = handle(&mut state, RequestMsg::ParamsBulkToggle);
        let _ = handle(&mut state, RequestMsg::UrlChanged("https://x.test/?q=a&page=2".into()));
        assert_eq!(bulk_text(&state.tabs.active_tab().params_bulk), "q: a\npage: 2");
        let _ = handle(&mut state, RequestMsg::ParamsBulkEdited(Action::Move(Motion::DocumentEnd)));
        let _ = handle(&mut state, RequestMsg::ParamsBulkEdited(Action::Edit(Edit::Insert('0'))));
        let _ = handle(&mut state, RequestMsg::ParamsBulkToggle);
        assert_eq!(state.tabs.active_tab().url, "https://x.test/?q=a&page=20");
    }

    #[test]
    fn a_pasted_command_shows_in_open_bulk_editors() {
        let dir = TempDir::new("bulk-import");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let _ = handle(&mut state, RequestMsg::HeaderAdded);
        let id = state.tabs.active_tab().headers[0].id.clone();
        let _ = handle(&mut state, RequestMsg::HeaderKeyChanged(id, "X-Old".into()));
        let _ = handle(&mut state, RequestMsg::HeadersBulkToggle);
        let _ = handle(&mut state, RequestMsg::ParamsBulkToggle);
        let _ = handle(&mut state, RequestMsg::ImportCurl("curl 'https://y.test/?a=1' -H 'X-New: 1'".into()));
        let tab = state.tabs.active_tab();
        assert_eq!((bulk_text(&tab.headers_bulk).as_str(), bulk_text(&tab.params_bulk).as_str()), ("X-New: 1", "a: 1"));
        let _ = handle(&mut state, RequestMsg::HeadersBulkEdited(Action::Move(Motion::DocumentEnd)));
        let _ = handle(&mut state, RequestMsg::HeadersBulkEdited(Action::Edit(Edit::Insert('0'))));
        let _ = handle(&mut state, RequestMsg::HeadersBulkToggle);
        let headers: Vec<_> = state.tabs.active_tab().headers.iter().map(|h| (h.key.as_str(), h.value.as_str())).collect();
        assert_eq!(headers, [("X-New", "10")]);
    }

    #[test]
    fn line_break_escapes_round_trip() {
        assert_eq!(escape_line_breaks("a\r\nb"), "a%0D%0Ab");
        assert_eq!(escape_line_breaks("100% %41"), "100% %41");
        for s in ["a\nb", "%0A", "%250a", "%%0D", "50%2", "%25\n", "é%"] {
            assert_eq!(unescape_line_breaks(&escape_line_breaks(s)), s);
        }
    }

    #[test]
    fn settings_edits_update_the_tab_and_mark_it_modified() {
        let dir = TempDir::new("request-settings");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab();
        assert_eq!(
            (tab.timeout_ms, tab.follow_redirects, tab.max_redirects, tab.encode_url, tab.accept_invalid_certs),
            (None, None, None, None, None)
        );

        let _ = handle(&mut state, RequestMsg::TimeoutChanged("5000".into()));
        let _ = handle(&mut state, RequestMsg::MaxRedirectsChanged("3".into()));
        let _ = handle(&mut state, RequestMsg::EncodeUrlToggled);
        let _ = handle(&mut state, RequestMsg::AcceptInvalidCertsToggled);
        let _ = handle(&mut state, RequestMsg::FollowRedirectsToggled);
        let _ = handle(&mut state, RequestMsg::FollowRedirectsToggled);
        let _ = handle(&mut state, RequestMsg::FollowRedirectsToggled);
        let _ = handle(&mut state, RequestMsg::TagsChanged(" smoke , auth ".into()));

        let tab = state.tabs.active_tab();
        assert_eq!(tab.tags_text, " smoke , auth ");
        assert_eq!(tab.timeout_ms, Some(5000));
        assert_eq!(tab.max_redirects, Some(3));
        assert_eq!(tab.encode_url, Some(true));
        assert_eq!(tab.accept_invalid_certs, Some(true));
        assert_eq!(tab.follow_redirects, Some(false), "toggled off after on and off");
        assert!(tab.modified);

        let model = tab.to_request();
        assert_eq!(model.timeout_ms, Some(5000));
        assert_eq!(model.max_redirects, Some(3));
        assert_eq!(model.encode_url, Some(true));
        assert_eq!(model.accept_invalid_certs, Some(true));
        assert_eq!(model.follow_redirects, Some(false));
        assert_eq!(model.tags, ["smoke", "auth"]);

        // Clearing a field goes back to inheriting the app default.
        let _ = handle(&mut state, RequestMsg::TimeoutChanged(String::new()));
        let _ = handle(&mut state, RequestMsg::MaxRedirectsChanged(String::new()));
        let _ = handle(&mut state, RequestMsg::AcceptInvalidCertsReset);
        let tab = state.tabs.active_tab();
        assert_eq!(
            (tab.timeout_ms, tab.max_redirects, tab.accept_invalid_certs),
            (None, None, None)
        );
        assert_eq!(
            (
                tab.to_request().timeout_ms,
                tab.to_request().max_redirects,
                tab.to_request().accept_invalid_certs,
            ),
            (None, None, None)
        );
    }

    #[test]
    fn request_settings_round_trip_through_snapshots() {
        let dir = TempDir::new("request-settings-snapshot");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let _ = handle(&mut state, RequestMsg::TimeoutChanged("7000".into()));
        let _ = handle(&mut state, RequestMsg::MaxRedirectsChanged("4".into()));
        let _ = handle(&mut state, RequestMsg::EncodeUrlToggled);
        let _ = handle(&mut state, RequestMsg::AcceptInvalidCertsToggled);
        let _ = handle(&mut state, RequestMsg::FollowRedirectsToggled);
        let _ = handle(&mut state, RequestMsg::TagsChanged("smoke, auth".into()));

        let snap = crate::state::tabs::TabSnapshot::from(state.tabs.active_tab());
        assert_eq!(snap.tags, ["smoke", "auth"]);
        assert_eq!(snap.timeout_ms, Some(7000));
        assert_eq!(snap.max_redirects, Some(4));
        assert_eq!(snap.encode_url, Some(true));
        assert_eq!(snap.accept_invalid_certs, Some(true));
        assert_eq!(snap.follow_redirects, Some(false));

        let restored = crate::state::tabs::RequestTabState::from_snapshot(snap);
        assert_eq!(restored.timeout_ms, Some(7000));
        assert_eq!(restored.timeout_text, "7000");
        assert_eq!(restored.max_redirects, Some(4));
        assert_eq!(restored.max_redirects_text, "4");
        assert_eq!(restored.encode_url, Some(true));
        assert_eq!(restored.accept_invalid_certs, Some(true));
        assert_eq!(restored.follow_redirects, Some(false));
        assert_eq!(restored.tags_text, "smoke, auth");
    }

    #[test]
    fn request_certificate_toggle_overrides_collection_and_can_reset_or_undo() {
        let dir = TempDir::new("request-tls-inherit");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let mut collection = crate::domain::collection::Collection::new("API".into());
        collection.settings = Some(Box::new(
            crate::domain::collection::CollectionSettings {
                accept_invalid_certs: Some(true),
                ..Default::default()
            },
        ));
        let collection_id = collection.id.clone();
        state.collections.push(collection);
        let tab = state.tabs.active_tab_mut();
        tab.scope_collection_id = Some(collection_id);
        tab.url = "https://api.test".into();
        assert_eq!(tab.accept_invalid_certs, None);

        // Inherited from the collection (on), so the first toggle pins it off.
        let _ = handle(&mut state, RequestMsg::AcceptInvalidCertsToggled);
        assert_eq!(state.tabs.active_tab().accept_invalid_certs, Some(false));
        let _ = handle(&mut state, RequestMsg::AcceptInvalidCertsReset);
        assert_eq!(state.tabs.active_tab().accept_invalid_certs, None);
        let _ = handle(&mut state, RequestMsg::AcceptInvalidCertsToggled);
        assert_eq!(state.tabs.active_tab().accept_invalid_certs, Some(false));
        // Undoing the toggle brings back the inherited state.
        let _ = handle(&mut state, RequestMsg::Undo);
        assert_eq!(state.tabs.active_tab().accept_invalid_certs, None);
        let _ = handle(&mut state, RequestMsg::Redo);
        assert_eq!(state.tabs.active_tab().accept_invalid_certs, Some(false));
    }
}

#[cfg(test)]
mod auth_form_tests {
    use super::*;
    use crate::domain::request::{AuthType, OAuth2Grant, TokenPlacement};
    use rustman_core::domain::model::{Auth, AuthKind};
    use crate::message::{
        AwsV4Field, KvField, OAuth2ExtraParamAction as Extra, OAuth2Field,
    };

    fn app() -> (crate::test_support::TempDir, AppState) {
        let dir = crate::test_support::TempDir::new("request-auth-form");
        let state = crate::app::scratch_state(dir.path().to_path_buf());
        (dir, state)
    }

    fn send(state: &mut AppState, msg: RequestMsg) {
        let _ = handle(state, msg);
    }

    #[test]
    fn oauth2_and_aws_fields_reach_the_request_model() {
        let (_dir, mut state) = app();
        send(&mut state, RequestMsg::AuthTypeChanged("oauth2".into()));
        send(&mut state, RequestMsg::OAuth2GrantChanged("password".into()));
        for (field, value) in [
            (OAuth2Field::AuthorizationUrl, "https://auth.test/authorize"),
            (OAuth2Field::AccessTokenUrl, "https://auth.test/token"),
            (OAuth2Field::RefreshTokenUrl, "https://auth.test/refresh"),
            (OAuth2Field::ClientId, "client-id"),
            (OAuth2Field::ClientSecret, "client-secret"),
            (OAuth2Field::Scope, "read"),
            (OAuth2Field::Username, "alice"),
            (OAuth2Field::Password, "password"),
            (OAuth2Field::RedirectUri, "https://app.test/cb"),
            (OAuth2Field::TokenId, "storefront"),
            (OAuth2Field::TokenPrefix, "Token"),
            (OAuth2Field::TokenParam, "token"),
            (OAuth2Field::AccessToken, "access-token"),
            (OAuth2Field::RefreshToken, "refresh-token"),
        ] {
            send(&mut state, RequestMsg::OAuth2FieldChanged(field, value.into()));
        }
        send(&mut state, RequestMsg::OAuth2PlacementChanged("url".into()));
        send(&mut state, RequestMsg::OAuth2AutoFetchToggled);
        send(&mut state, RequestMsg::OAuth2AutoRefreshToggled);
        for (field, value) in [
            (AwsV4Field::AccessKeyId, "AKIAEXAMPLE"),
            (AwsV4Field::SecretAccessKey, "aws-secret"),
            (AwsV4Field::SessionToken, "aws-session"),
            (AwsV4Field::Region, "us-east-1"),
            (AwsV4Field::Service, "execute-api"),
            (AwsV4Field::ProfileName, "dev"),
        ] {
            send(&mut state, RequestMsg::AwsV4FieldChanged(field, value.into()));
        }
        let auth = state.tabs.active_tab().to_request().auth;
        assert_eq!(auth.active, AuthKind::OAuth2);
        assert_eq!(auth.oauth2.grant, OAuth2Grant::Password);
        assert_eq!(auth.oauth2.authorization_url, "https://auth.test/authorize");
        assert_eq!(auth.oauth2.access_token_url, "https://auth.test/token");
        assert_eq!(auth.oauth2.refresh_token_url, "https://auth.test/refresh");
        assert_eq!(auth.oauth2.client_id, "client-id");
        assert_eq!(auth.oauth2.client_secret, "client-secret");
        assert_eq!(auth.oauth2.scope, "read");
        assert_eq!(auth.oauth2.username, "alice");
        assert_eq!(auth.oauth2.password, "password");
        assert_eq!(auth.oauth2.redirect_uri, "https://app.test/cb");
        assert_eq!(auth.oauth2.token_id, "storefront");
        assert_eq!(auth.oauth2.placement, TokenPlacement::Url);
        assert_eq!(auth.oauth2.token_prefix, "Token");
        assert_eq!(auth.oauth2.token_param, "token");
        assert!(auth.oauth2.auto_fetch && auth.oauth2.auto_refresh);
        assert_eq!(auth.oauth2.token.access_token, "access-token");
        assert_eq!(auth.oauth2.token.refresh_token, "refresh-token");
        assert_eq!(auth.aws_v4.access_key_id, "AKIAEXAMPLE");
        assert_eq!(auth.aws_v4.secret_access_key, "aws-secret");
        assert_eq!(auth.aws_v4.session_token, "aws-session");
        assert_eq!(auth.aws_v4.region, "us-east-1");
        assert_eq!(auth.aws_v4.service, "execute-api");
        assert_eq!(auth.aws_v4.profile_name, "dev");
    }

    #[test]
    fn oauth2_and_aws_typing_coalesces_and_pastes_stand_alone() {
        let (_dir, mut state) = app();
        let edit = |text: &str| RequestMsg::OAuth2FieldChanged(OAuth2Field::ClientId, text.into());
        send(&mut state, edit("a"));
        send(&mut state, edit("ab"));
        assert_eq!(state.tabs.active_tab().undo.len(), 1, "same field coalesces");
        send(&mut state, RequestMsg::Pasted(Box::new(edit("abc"))));
        assert_eq!(state.tabs.active_tab().undo.len(), 2, "a paste is its own step");
        send(&mut state, RequestMsg::AwsV4FieldChanged(AwsV4Field::Region, "eu".into()));
        assert_eq!(state.tabs.active_tab().undo.len(), 3);

        send(&mut state, RequestMsg::Undo);
        assert_eq!(state.tabs.active_tab().aws_region, "");
        send(&mut state, RequestMsg::Undo);
        assert_eq!(state.tabs.active_tab().oauth2_client_id, "ab");
        send(&mut state, RequestMsg::Undo);
        assert_eq!(state.tabs.active_tab().oauth2_client_id, "");
    }

    #[test]
    fn oauth2_extra_params_undo_in_steps_and_preserve_disabled_rows() {
        let (_dir, mut state) = app();
        state.tabs.active_tab_mut().auth_type = AuthType::OAuth2;
        send(
            &mut state,
            RequestMsg::OAuth2ExtraParams(Extra::Appended(KvField::Key, "aud".into())),
        );
        let id = state.tabs.active_tab().oauth2_extra_params[0].id.clone();
        send(
            &mut state,
            RequestMsg::OAuth2ExtraParams(Extra::KeyChanged(id.clone(), "audience".into())),
        );
        assert_eq!(state.tabs.active_tab().undo.len(), 1, "row and typing one step");
        send(
            &mut state,
            RequestMsg::OAuth2ExtraParams(Extra::ValueChanged(id.clone(), "storefront".into())),
        );
        send(
            &mut state,
            RequestMsg::OAuth2ExtraParams(Extra::Toggled(id.clone())),
        );
        assert_eq!(state.tabs.active_tab().undo.len(), 3);

        let tab = state.tabs.active_tab();
        assert_eq!(tab.oauth2_extra_params.len(), 1);
        let row = &tab.oauth2_extra_params[0];
        assert_eq!((row.key.as_str(), row.value.as_str(), row.enabled), ("audience", "storefront", false));
        assert_eq!(tab.to_request().auth.oauth2.extra_params.len(), 1, "disabled rows stay stored");
        let resolved = tab.to_request().resolve(None).auth;
        let Auth::OAuth2(oauth) = resolved else { panic!("oauth2 auth") };
        assert!(oauth.extra_params.is_empty(), "disabled rows do not reach resolution");

        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().oauth2_extra_params[0].enabled);
        send(&mut state, RequestMsg::Undo);
        let row = &state.tabs.active_tab().oauth2_extra_params[0];
        assert_eq!((row.key.as_str(), row.value.as_str()), ("audience", ""));
        send(&mut state, RequestMsg::Undo);
        assert!(state.tabs.active_tab().oauth2_extra_params.is_empty());

        send(
            &mut state,
            RequestMsg::OAuth2ExtraParams(Extra::Appended(KvField::Key, "audience".into())),
        );
        let id = state.tabs.active_tab().oauth2_extra_params[0].id.clone();
        send(
            &mut state,
            RequestMsg::OAuth2ExtraParams(Extra::Removed(id.clone())),
        );
        assert!(state.tabs.active_tab().oauth2_extra_params.is_empty());
        send(&mut state, RequestMsg::Undo);
        assert_eq!(state.tabs.active_tab().oauth2_extra_params.len(), 1, "undo brings the row back");
    }

    #[test]
    fn clearing_the_oauth2_cache_is_undoable() {
        let (_dir, mut state) = app();
        {
            let tab = state.tabs.active_tab_mut();
            tab.oauth2_access_token = "tok".into();
            tab.oauth2_refresh_token = "refresh".into();
            tab.oauth2_expires_at = 42;
        }
        send(&mut state, RequestMsg::OAuth2ClearCache);
        {
            let tab = state.tabs.active_tab();
            assert_eq!(
                (tab.oauth2_access_token.as_str(), tab.oauth2_refresh_token.as_str(), tab.oauth2_expires_at),
                ("", "", 0)
            );
            assert!(tab.modified);
        }
        assert_eq!(
            state.status_message.as_deref(),
            Some("OAuth 2.0 token cache cleared")
        );
        send(&mut state, RequestMsg::Undo);
        let tab = state.tabs.active_tab();
        assert_eq!(
            (tab.oauth2_access_token.as_str(), tab.oauth2_refresh_token.as_str(), tab.oauth2_expires_at),
            ("tok", "refresh", 42)
        );

        send(&mut state, RequestMsg::OAuth2ClearCache);
        let undo_len = state.tabs.active_tab().undo.len();
        send(&mut state, RequestMsg::OAuth2ClearCache);
        assert_eq!(state.tabs.active_tab().undo.len(), undo_len, "clearing an empty cache changes nothing");
    }
}

#[cfg(test)]
mod graphql_tests {
    use super::*;
    use crate::domain::request::BodyType;
    use crate::message::{Message, RequestMsg, RequestTab};
    use crate::state::tabs::{RequestTabState, TabSnapshot, make_code_editor};
    use crate::test_support::{TempDir, graphql_schema};
    use iced_code_editor::Message as EditorMessage;
    use rustman_core::domain::request::graphql_body;
    use rustman_core::domain::resolved::ResolvedBody;
    use rustman_core::graphql::{GraphQlOperation, is_selected};

    fn app(name: &str) -> (TempDir, AppState) {
        let dir = TempDir::new(name);
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab_mut();
        tab.body_type = BodyType::GraphQL;
        tab.active_request_tab = RequestTab::Body;
        tab.reset_body_editor("");
        tab.graphql.set_schema(graphql_schema());
        tab.modified = false;
        tab.undo.clear();
        tab.redo.clear();
        tab.last_edit = None;
        tab.last_edit_field = None;
        state.session_dirty = false;
        (dir, state)
    }

    fn deliver(state: &mut AppState, msg: Message) {
        let task = crate::app::update::update(state, msg);
        crate::app::settle(state, task);
    }

    fn send(state: &mut AppState, msg: RequestMsg) {
        deliver(state, Message::Request(msg));
    }

    fn focus(editor: &mut iced_code_editor::CodeEditor) {
        editor.request_focus();
        let _ = editor.update(&EditorMessage::CanvasFocusGained);
        assert!(editor.has_keyboard_focus());
    }

    fn put_cursor(tab: &mut RequestTabState, line: usize, col: usize) {
        let _ = tab
            .body_editor
            .update(&EditorMessage::GotoPosition(line, col));
        assert_eq!(tab.body_editor.cursor_position(), (line, col));
    }

    #[test]
    fn the_operation_name_travels_to_requests_snapshots_and_undo() {
        let (_dir, mut state) = app("graphql-operation");

        send(&mut state, RequestMsg::GraphQlOperationChanged("GetUser".into()));
        send(&mut state, RequestMsg::GraphQlOperationChanged("GetUserById".into()));
        let tab = state.tabs.active_tab();
        assert_eq!(tab.graphql_operation, "GetUserById");
        assert!(tab.modified);
        assert_eq!(tab.undo.len(), 1, "typing into the field coalesces");

        let snapshot = TabSnapshot::from(tab);
        assert_eq!(snapshot.graphql_operation, "GetUserById");
        let value = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(value["graphql_operation"], "GetUserById");
        assert!(value.get("graphql").is_none(), "schema state stays transient");
        let restored = RequestTabState::from_snapshot(snapshot);
        assert_eq!(restored.graphql_operation, "GetUserById");
        assert!(restored.graphql.schema.is_none());

        send(&mut state, RequestMsg::Undo);
        assert_eq!(state.tabs.active_tab().graphql_operation, "");
        let blank = serde_json::to_value(TabSnapshot::from(state.tabs.active_tab())).unwrap();
        assert!(
            blank.get("graphql_operation").is_none(),
            "blank names stay out of saved files"
        );
        send(&mut state, RequestMsg::Redo);
        assert_eq!(state.tabs.active_tab().graphql_operation, "GetUserById");

        let tab = state.tabs.active_tab_mut();
        tab.reset_body_editor("query A { a } query B { b }");
        tab.graphql_variables_editor = make_code_editor("{\"id\": 1}", "json");
        tab.graphql_operation = "B".into();
        let model = tab.to_request();
        let resolved = model.resolve(None);
        let ResolvedBody::GraphQl {
            query,
            variables,
            operation,
        } = &resolved.body
        else {
            panic!("expected a GraphQL body");
        };
        assert_eq!(operation, "B");
        let body = graphql_body(query, variables, operation).unwrap();
        let sent: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(sent["operationName"], "B");
        assert_eq!(sent["variables"]["id"], 1);
    }

    #[test]
    fn the_query_builder_edits_are_transient_and_insert_or_replace_the_body() {
        let (_dir, mut state) = app("graphql-builder");
        let query_op = GraphQlOperation::Query;
        let mutation_op = GraphQlOperation::Mutation;
        {
            let tab = state.tabs.active_tab_mut();
            tab.reset_body_editor("query Old { old }");
            tab.graphql_operation = "GetUser".into();
        }
        state.session_dirty = false;

        send(
            &mut state,
            RequestMsg::GraphQlBuilderFieldToggled(query_op, vec!["user".into(), "name".into()]),
        );
        let tab = state.tabs.active_tab();
        assert!(is_selected(tab.graphql.selection(query_op), &["user"]));
        assert!(is_selected(tab.graphql.selection(query_op), &["user", "name"]));
        send(
            &mut state,
            RequestMsg::GraphQlBuilderNodeToggled(query_op, vec!["user".into()]),
        );
        assert!(state.tabs.active_tab().graphql.is_expanded(query_op, &["user"]));
        send(
            &mut state,
            RequestMsg::GraphQlBuilderOperationSelected(mutation_op),
        );
        assert_eq!(state.tabs.active_tab().graphql.operation, mutation_op);
        send(
            &mut state,
            RequestMsg::GraphQlBuilderOperationSelected(query_op),
        );
        let tab = state.tabs.active_tab();
        assert!(!tab.modified, "explorer checkboxes and expansion edit no request");
        assert!(tab.undo.is_empty());
        assert!(!state.session_dirty, "schema builder UI is transient");

        send(&mut state, RequestMsg::GraphQlBuilderInsert);
        let expected = "query GetUser {\n  user {\n    name\n  }\n}";
        let tab = state.tabs.active_tab();
        assert_eq!(
            tab.body_editor.content(),
            format!("query Old {{ old }}\n\n{expected}")
        );
        assert!(tab.modified);
        assert!(state.session_dirty);

        send(&mut state, RequestMsg::GraphQlBuilderReplace);
        assert_eq!(state.tabs.active_tab().body_editor.content(), expected);

        // Empty bodies get the query without leading blank lines.
        state.tabs.active_tab_mut().reset_body_editor("  \n");
        send(&mut state, RequestMsg::GraphQlBuilderInsert);
        assert_eq!(state.tabs.active_tab().body_editor.content(), expected);

        // A mutation builds its own operation keyword and shared name.
        send(
            &mut state,
            RequestMsg::GraphQlBuilderOperationSelected(mutation_op),
        );
        send(
            &mut state,
            RequestMsg::GraphQlBuilderFieldToggled(mutation_op, vec!["deleteUser".into()]),
        );
        {
            let tab = state.tabs.active_tab_mut();
            tab.graphql_operation = "Remove".into();
            tab.reset_body_editor("  ");
        }
        send(&mut state, RequestMsg::GraphQlBuilderInsert);
        assert_eq!(
            state.tabs.active_tab().body_editor.content(),
            "mutation Remove {\n  deleteUser\n}"
        );

        // With no checked field, Insert does nothing and records no undo step.
        send(
            &mut state,
            RequestMsg::GraphQlBuilderFieldToggled(mutation_op, vec!["deleteUser".into()]),
        );
        let tab = state.tabs.active_tab();
        let (body, undo) = (tab.body_editor.content(), tab.undo.len());
        let modified = tab.modified;
        send(&mut state, RequestMsg::GraphQlBuilderInsert);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.body_editor.content(), body);
        assert_eq!(tab.undo.len(), undo);
        assert_eq!(tab.modified, modified);
    }

    #[test]
    fn explicit_completion_opens_on_an_empty_prefix_moves_and_accepts() {
        let (_dir, mut state) = app("graphql-completion-root");
        {
            let tab = state.tabs.active_tab_mut();
            tab.reset_body_editor("query {\n  \n}");
            put_cursor(tab, 1, 2);
            focus(&mut tab.body_editor);
        }
        state.session_dirty = false;

        send(&mut state, RequestMsg::CompletionRequested);
        let completion = state
            .tabs
            .active_tab()
            .graphql
            .completion
            .clone()
            .expect("Ctrl+Space opens completion with an empty prefix");
        assert_eq!(completion.prefix, "");
        assert_eq!(completion.replace_chars, 0);
        let names: Vec<&str> = completion
            .candidates
            .iter()
            .map(|candidate| candidate.name.as_str())
            .collect();
        assert_eq!(names, ["user", "health", "__typename"]);
        assert!(state.tabs.active_tab().completion.is_none());
        assert!(!state.session_dirty);

        send(&mut state, RequestMsg::GraphQlCompletionDismissed);
        assert!(state.tabs.active_tab().graphql.completion.is_none());
        assert!(!state.session_dirty);

        send(&mut state, RequestMsg::CompletionRequested);
        send(&mut state, RequestMsg::GraphQlCompletionMoved(1));
        assert_eq!(
            state.tabs.active_tab().graphql.completion.as_ref().unwrap().selected,
            1
        );
        send(&mut state, RequestMsg::GraphQlCompletionMoved(-1));
        assert_eq!(
            state.tabs.active_tab().graphql.completion.as_ref().unwrap().selected,
            0
        );
        send(&mut state, RequestMsg::GraphQlCompletionMoved(-1));
        assert_eq!(
            state.tabs.active_tab().graphql.completion.as_ref().unwrap().selected,
            2,
            "moving up from the first entry wraps to the last"
        );
        send(&mut state, RequestMsg::GraphQlCompletionMoved(-1));
        assert!(!state.session_dirty, "moving through suggestions is transient");

        send(&mut state, RequestMsg::GraphQlCompletionAcceptedSelected);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.body_editor.content(), "query {\n  health\n}");
        assert_eq!(tab.body_editor.cursor_position(), (1, 8));
        assert!(tab.graphql.completion.is_none());
        assert!(tab.modified);
        assert!(state.session_dirty);
    }

    #[test]
    fn typing_filters_schema_completion_and_accepting_moves_the_cursor() {
        let (_dir, mut state) = app("graphql-completion-typed");
        {
            let tab = state.tabs.active_tab_mut();
            tab.reset_body_editor("query {\n  user {\n    na\n  }\n}");
            put_cursor(tab, 2, 6);
            focus(&mut tab.body_editor);
        }

        send(
            &mut state,
            RequestMsg::BodyEdited(EditorMessage::CharacterInput('m')),
        );
        let tab = state.tabs.active_tab();
        assert_eq!(tab.body_editor.content(), "query {\n  user {\n    nam\n  }\n}");
        let completion = tab
            .graphql
            .completion
            .as_ref()
            .expect("typing a prefix opens completion");
        assert_eq!(completion.prefix, "nam");
        assert_eq!(completion.replace_chars, 3);
        assert_eq!(completion.candidates.len(), 1);
        assert_eq!(completion.candidates[0].name, "name");
        assert_eq!(completion.candidates[0].detail, "String");
        assert_eq!(
            completion.candidates[0].description.as_deref(),
            Some("Display name")
        );

        send(&mut state, RequestMsg::GraphQlCompletionAcceptedSelected);
        let tab = state.tabs.active_tab();
        assert_eq!(tab.body_editor.content(), "query {\n  user {\n    name\n  }\n}");
        assert_eq!(tab.body_editor.cursor_position(), (2, 8));
        assert!(tab.graphql.completion.is_none());

        // Clicking a suggestion accepts it by index; an index past the end is
        // ignored without changing the query.
        {
            let tab = state.tabs.active_tab_mut();
            tab.reset_body_editor("query {\n  he\n}");
            put_cursor(tab, 1, 4);
            focus(&mut tab.body_editor);
        }
        send(
            &mut state,
            RequestMsg::BodyEdited(EditorMessage::CharacterInput('a')),
        );
        let before = state.tabs.active_tab().body_editor.content();
        send(&mut state, RequestMsg::GraphQlCompletionAccepted(99));
        assert_eq!(state.tabs.active_tab().body_editor.content(), before);
        assert!(state.tabs.active_tab().graphql.completion.is_some());
        send(&mut state, RequestMsg::GraphQlCompletionAccepted(0));
        assert_eq!(
            state.tabs.active_tab().body_editor.content(),
            "query {\n  health\n}"
        );
        assert!(state.tabs.active_tab().graphql.completion.is_none());
    }
}
