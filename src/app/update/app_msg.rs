use iced::Task;
use rustman_core::script::{ScopedScripts, run_response_chain};
use rustman_core::store::HistoryStore;

use crate::app::AppState;
use crate::app::scripting::{
    Engine, RequestScripts, save_collection_changes, save_env_changes,
};
use crate::app::session::{AUTOSAVE_PAUSE, persist_session, save_before_exit};
use crate::domain::collection::SavedRequest;
use crate::domain::history::HistoryEntry;
use crate::domain::response::{BinaryPreviewKind, HttpResponse};
use crate::jobs::JobKind;
use crate::message::{AppMsg, FormatTarget, Message};
use crate::services::http::HttpResult;
use crate::state::tabs::{ResponsePreview, TestResult};

/// Largest binary response, in bytes, we will try to render a rich preview for.
///
/// The spreadsheet and image paths decode the entire document in one go, so an
/// oversized download would tie up a blocking worker and can exhaust memory.
/// Past this the UI shows the plain "too large to preview" note instead.
const PREVIEW_BYTE_LIMIT: usize = 32 * 1024 * 1024;

/// What a response shows besides its raw body.
enum Preview {
    /// Text, laid out for the viewer off the UI thread.
    Text,
    /// A spreadsheet small enough to parse for a preview.
    Spreadsheet,
    /// An image small enough to decode for an inline preview.
    Image,
    /// Binary with no preview: a PDF, an archive, or a preview past
    /// [`PREVIEW_BYTE_LIMIT`].
    Nothing,
}

impl Preview {
    fn of(resp: &HttpResponse) -> Self {
        if !resp.is_binary {
            return Preview::Text;
        }
        if resp.body_size > PREVIEW_BYTE_LIMIT {
            return Preview::Nothing;
        }
        match resp.binary_preview_kind() {
            BinaryPreviewKind::Spreadsheet => Preview::Spreadsheet,
            BinaryPreviewKind::Image => Preview::Image,
            BinaryPreviewKind::Other => Preview::Nothing,
        }
    }
}

/// Moves the keyboard focus into the active tab's URL bar. The operation
/// runs on the next view, so it finds a tab opened in the same update.
pub(super) fn focus_url_bar(state: &mut AppState) -> Task<Message> {
    state.tabs.reveal_active();
    // Code editors keep their own focus flag (they take no part in iced's
    // focus operations) and only drop it on an outside click. Moving focus
    // by keyboard must blur them explicitly, or the body editor keeps
    // receiving keystrokes alongside the URL bar.
    let tab = state.tabs.active_tab_mut();
    tab.body_editor.lose_focus();
    tab.graphql_variables_editor.lose_focus();
    tab.pre_request_editor.lose_focus();
    tab.post_response_editor.lose_focus();
    tab.test_editor.lose_focus();
    tab.response_editor.lose_focus();
    iced::widget::operation::focus(crate::ui::request::url_bar::URL_EDITOR_ID)
}

/// Whether the process may end at once once the session is saved: no git
/// job is writing a working tree and no update is replacing the binary.
fn nothing_left_to_write(state: &AppState) -> bool {
    #[cfg(feature = "self-update")]
    if matches!(state.update, crate::app::UpdateState::Installing) {
        return false;
    }
    !state.git.jobs.is_busy()
}

pub(super) fn handle(state: &mut AppState, msg: AppMsg) -> Task<Message> {
    match msg {
        AppMsg::SseOpened {
            generation,
            tab_id,
            response,
        } => {
            let timeout_ms = u64::try_from(state.request_timeout().as_millis()).unwrap_or(u64::MAX);
            let Some(tab) = state.tabs.get_mut(&tab_id) else {
                return Task::none();
            };
            if !tab.jobs.is_current(JobKind::Request, generation)
                || tab.sse.generation != generation
            {
                return Task::none();
            }
            tab.jobs.cancel(JobKind::Parse);
            tab.sse.active = true;
            tab.is_loading = true;
            tab.start_sse_response(*response, timeout_ms);
            return Task::none();
        }
        AppMsg::HttpResponse { generation, result } => {
            let HttpResult { tab_id, env_id, request, runtime_vars, response } = *result;
            let timeout_ms = u64::try_from(state.request_timeout().as_millis()).unwrap_or(u64::MAX);
            let Some(tab) = state.tabs.get_mut(&tab_id) else {
                return Task::none();
            };
            if !tab.jobs.is_current(JobKind::Request, generation) {
                return Task::none();
            }
            tab.sse.stop();
            tab.is_loading = false;
            tab.viewer_processing = true;
            let (status, duration_ms) = (response.status, response.duration_ms);
            let preview = Preview::of(&response);
            tab.set_response(response, timeout_ms);
            // A new response resets viewer chrome derived from the old one;
            // the preview task started below fills its own state when ready.
            tab.reset_response_preview();

            let global_test_script = state.global_test_editor.text();
            let script_chain = RequestScripts::load(state, &request);
            let folders = script_chain.folder_scripts();
            let chain = script_chain.chain(&folders, &[]);
            let mut scope = state.scope_for(&request, state.environments.iter().find(|e| Some(&e.id) == env_id.as_ref()));
            for (name, value) in &runtime_vars {
                scope.set_runtime_var(name, value);
            }
            let env = state.environments.iter_mut().find(|e| Some(&e.id) == env_id.as_ref());
            let Some(response) = state.tabs.tabs.iter().find(|t| t.id == tab_id).and_then(|t| t.response.as_ref()) else {
                return Task::none();
            };
            let ScopedScripts {
                outcome: scripts,
                ..
            } = run_response_chain(
                &Engine,
                &global_test_script,
                &chain,
                &request,
                response,
                &scope,
                env,
            );
            save_env_changes(state, env_id.as_deref(), &scripts);
            save_collection_changes(state, request.collection_id.as_str(), &scripts);

            // What was sent, under an id of its own: the tab's id would make
            // every entry from one tab reopen that tab.
            let mut sent = SavedRequest::from(request);
            sent.id = uuid::Uuid::new_v4().to_string();
            let entry = HistoryEntry::new(sent, i32::from(status), i64::try_from(duration_ms).unwrap_or(i64::MAX));
            state.history.insert(0, entry.summary());
            if let Some(store) = &state.store {
                store.write_with(move |store| store.append_history(entry), |e| Message::App(AppMsg::StoreFailed(e)));
            }
            if state.history.len() > 100 {
                state.history.truncate(100);
            }

            let Some(t) = state.tabs.get_mut(&tab_id) else {
                return Task::none();
            };
            t.test_results = scripts
                .tests
                .into_iter()
                .map(|test| TestResult { name: test.name, passed: test.passed })
                .collect();
            t.script_error = scripts.error;
            t.extend_script_logs(scripts.logs);

            let body = match preview {
                Preview::Text => t.response.as_ref().map(|r| r.body.clone()).unwrap_or_default(),
                Preview::Nothing => {
                    t.response_preview = ResponsePreview::None;
                    t.viewer_processing = false;
                    return Task::none();
                }
                Preview::Spreadsheet => {
                    t.response_preview = ResponsePreview::None;
                    t.viewer_processing = false;
                    let Some(bytes) = t.response.as_ref().and_then(|r| r.binary_data.clone()) else {
                        return Task::none();
                    };
                    let (generation, cancel) = t.jobs.start(JobKind::Parse);
                    return Task::perform(
                        async move {
                            tokio::select! {
                                biased;
                                () = cancel.cancelled() => AppMsg::Noop,
                                parsed = tokio::task::spawn_blocking(move || {
                                    crate::services::spreadsheet::parse_first_sheet(&bytes)
                                }) => match parsed {
                                    Ok(result) => AppMsg::SpreadsheetPreviewReady { generation, tab_id, result },
                                    Err(_) => AppMsg::Noop,
                                },
                            }
                        },
                        Message::App,
                    );
                }
                Preview::Image => {
                    t.response_preview = ResponsePreview::None;
                    let Some(bytes) = t.response.as_ref().and_then(|r| r.binary_data.clone()) else {
                        t.viewer_processing = false;
                        return Task::none();
                    };
                    let (generation, cancel) = t.jobs.start(JobKind::Parse);
                    return Task::perform(
                        async move {
                            tokio::select! {
                                biased;
                                () = cancel.cancelled() => AppMsg::Noop,
                                decoded = tokio::task::spawn_blocking(move || {
                                    crate::services::image::decode_preview(&bytes)
                                }) => match decoded {
                                    Ok(result) => AppMsg::ImagePreviewReady { generation, tab_id, result },
                                    Err(error) => AppMsg::ImagePreviewReady {
                                        generation,
                                        tab_id,
                                        result: Err(format!("Image preview failed: {error}")),
                                    },
                                },
                            }
                        },
                        Message::App,
                    );
                }
            };
            let (parse_generation, parse_cancel) = t.jobs.start(JobKind::Parse);
            let use_tabs = t.body_indent_tabs;
            return Task::perform(
                async move {
                    tokio::select! {
                        biased;
                        () = parse_cancel.cancelled() => AppMsg::Noop,
                        built = tokio::task::spawn_blocking(move || {
                            match serde_json::from_str::<serde_json::Value>(&body) {
                                Ok(json) => (rustman_core::text::pretty_value(&json, use_tabs), true),
                                Err(_) => (body, false),
                            }
                        }) => match built {
                            Ok((content_text, is_json)) => AppMsg::ViewerReady {
                                generation: parse_generation,
                                tab_id,
                                content_text,
                                is_json,
                            },
                            Err(_) => AppMsg::Noop,
                        },
                    }
                },
                Message::App,
            );
        }
        AppMsg::ViewerReady {
            generation,
            tab_id,
            content_text,
            is_json,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Parse, generation) {
                    tab.set_viewer_content(content_text, is_json);
                    tab.html_preview = tab
                        .response
                        .as_ref()
                        .and_then(crate::services::format::html_preview_document);
                    tab.viewer_processing = false;
                }
        }
        AppMsg::SpreadsheetPreviewReady {
            generation,
            tab_id,
            result,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Parse, generation)
            {
                tab.response_preview = ResponsePreview::Spreadsheet(result);
            }
        }
        AppMsg::ImagePreviewReady {
            generation,
            tab_id,
            result,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Parse, generation)
            {
                tab.response_preview = ResponsePreview::Image(result);
                tab.viewer_processing = false;
            }
        }
        AppMsg::Formatted {
            generation,
            tab_id,
            target,
            text,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Format, generation) {
                    match target {
                        FormatTarget::RequestBody => {
                            tab.modified = true;
                            return tab.replace_body_text(text).map(|m| {
                                Message::Request(crate::message::RequestMsg::BodyEdited(m))
                            });
                        }
                    }
                }
        }
        AppMsg::GraphQlIntrospected {
            generation,
            tab_id,
            result,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Introspection, generation)
            {
                match result {
                    Ok(schema) => tab.graphql.set_schema(schema),
                    Err(error) => tab.graphql.fail_introspection(error),
                }
            }
        }
        AppMsg::WindowCloseRequested(id) => {
            // Don't let an in-flight collection run hold the runtime open.
            state.runner.cancel();
            save_before_exit(state);
            if state.git.jobs.is_busy() && state.git.close_when_idle.replace(id).is_none() {
                state.status_message = Some("Closing once git is done; close again to quit now".to_owned());
                return Task::none();
            }
            // Everything is on disk. Shutting the runtime down would wait on
            // any blocking task still running (pretty-printing a big body,
            // say) while this process keeps the database locked.
            if !cfg!(test) && nothing_left_to_write(state) {
                std::process::exit(0);
            }
            return iced::window::close(id);
        }
        AppMsg::OpenUrl(url) => {
            return Task::perform(
                async move { open::that_detached(&url).map_err(|e| format!("Couldn't open {url}: {e}")) },
                |opened| Message::App(opened.map_or_else(AppMsg::OpenFailed, |()| AppMsg::Noop)),
            );
        }
        AppMsg::OpenFailed(error) => {
            log::warn!("{error}");
            state.status_message = Some(error);
        }
        AppMsg::AutoSaveSession => {
            if state.session_changed_at.elapsed() >= AUTOSAVE_PAUSE {
                persist_session(state);
            }
        }
        AppMsg::StoreFailed(error) => {
            state.storage_error = Some(format!("Couldn't save: {error}"));
            // The failed write may have been the session's.
            state.session_dirty = true;
        }
        AppMsg::RequestSaveFailed { tab_id, error } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id) {
                tab.modified = true;
            }
            state.status_message = Some(format!("Couldn't save the request: {error}"));
        }
        AppMsg::SpinnerTick => {
            state.spinner_frame = state.spinner_frame.wrapping_add(1);
        }
        AppMsg::DismissStatus(shown) => {
            if state.status_message.as_deref() == Some(shown.as_str()) {
                state.status_message = None;
            }
        }
        AppMsg::FocusUrlBar => return focus_url_bar(state),
        AppMsg::CycleTab(step) => {
            let count = state.tabs.tabs.len();
            if count > 1 {
                let next = (state.tabs.active as isize + step as isize).rem_euclid(count as isize);
                return Task::done(Message::Request(crate::message::RequestMsg::SwitchTab(
                    next as usize,
                )));
            }
        }
        AppMsg::MenuToggled(menu) => {
            state.chrome.open_menu = (state.chrome.open_menu != Some(menu)).then_some(menu);
            state.chrome.keep_tabs_menu_open = false;
            if state.chrome.open_menu != Some(crate::message::MenuId::UndefinedVariable) {
                state.chrome.variable_menu_name = None;
            }
        }
        AppMsg::MenuDismissed => {
            if state.chrome.keep_tabs_menu_open && !state.tabs.shows_start() {
                state.chrome.keep_tabs_menu_open = false;
            } else {
                state.chrome.keep_tabs_menu_open = false;
                state.chrome.open_menu = None;
            }
            state.chrome.variable_menu_name = None;
            state.chrome.url_hover_x = None;
        }
        AppMsg::VariableRevealToggled(id) => {
            if !state.chrome.revealed_variables.remove(&id) {
                state.chrome.revealed_variables.insert(id);
            }
        }
        AppMsg::OAuth2TokenFetched { target, result } => match result {
            Ok(token) => {
                let applied = match target {
                    crate::message::OAuth2TokenTarget::Request(tab_id) => {
                        if let Some(tab) = state.tabs.get_mut(&tab_id) {
                            tab.oauth2_access_token = token.access_token;
                            if !token.refresh_token.is_empty() {
                                tab.oauth2_refresh_token = token.refresh_token;
                            }
                            tab.oauth2_expires_at = token.expires_at;
                            tab.modified = true;
                            true
                        } else {
                            false
                        }
                    }
                    crate::message::OAuth2TokenTarget::Collection(id) => {
                        if let Some(page) = state.collection_page.as_mut()
                            && page.collection_id == id
                        {
                            crate::app::oauth2::store_oauth2_token(&mut page.draft.auth, token);
                            page.dirty = true;
                            true
                        } else {
                            false
                        }
                    }
                    crate::message::OAuth2TokenTarget::Folder(id) => {
                        if let Some(dialog) = state.sidebar.folder_auth_dialog.as_mut()
                            && dialog.id == id
                        {
                            crate::app::oauth2::store_oauth2_token(&mut dialog.auth, token);
                            super::sidebar::folder_auth::persist(state);
                            true
                        } else {
                            false
                        }
                    }
                };
                if applied {
                    state.status_message = Some("OAuth 2.0 access token fetched".to_owned());
                }
            }
            Err(error) => state.status_message = Some(error),
        },
        AppMsg::TabStripScrolled { offset, viewport, content } => {
            state.chrome.strip = crate::app::StripScroll { offset, viewport, content };
        }
        AppMsg::FocusNextField => {
            return if state.modal_open() {
                crate::ui::widgets::focus_nav::focus_next_in(crate::ui::layout::MODAL_ID)
            } else {
                crate::ui::widgets::focus_nav::focus_next()
            };
        }
        AppMsg::FocusPreviousField => {
            return if state.modal_open() {
                crate::ui::widgets::focus_nav::focus_previous_in(crate::ui::layout::MODAL_ID)
            } else {
                crate::ui::widgets::focus_nav::focus_previous()
            };
        }
        AppMsg::Noop => {}
    }
    Task::none()
}

#[cfg(test)]
mod format_tests {
    use crate::app::AppState;
    use crate::consts::BODY_PASTE_LIMIT;
    use crate::domain::request::BodyType;
    use crate::message::{Message, RequestMsg};
    use crate::test_support::TempDir;

    fn run(state: &mut AppState, msg: RequestMsg) {
        let task = crate::app::update::update(state, Message::Request(msg));
        crate::app::settle(state, task);
    }

    fn with_body(dir: &TempDir, body: &str) -> AppState {
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab_mut();
        tab.body_type = BodyType::Json;
        tab.reset_body_editor(body);
        tab.modified = false;
        state
    }

    #[test]
    fn formatting_a_formatted_body_leaves_the_tab_unmodified() {
        let dir = TempDir::new("format-noop");
        let mut state = with_body(&dir, "{\n  \"a\": 1\n}");
        run(&mut state, RequestMsg::FormatBody);
        assert!(!state.tabs.active_tab().modified);
    }

    /// A large body is swapped in whole rather than pasted through the
    /// editor's history, and still undoes in one step.
    #[test]
    fn a_large_body_formats_in_one_undoable_step() {
        let dir = TempDir::new("format-large");
        let mut minified = String::from("[");
        while minified.len() <= BODY_PASTE_LIMIT {
            minified.push_str("{\"id\":1,\"name\":\"x\"},");
        }
        minified.push_str("{}]");
        let mut state = with_body(&dir, &minified);

        run(&mut state, RequestMsg::FormatBody);
        let tab = state.tabs.active_tab();
        assert!(tab.modified);
        assert_eq!(tab.body_editor.content(), crate::services::format::pretty_json(&minified, false).unwrap());

        run(&mut state, RequestMsg::Undo);
        assert_eq!(state.tabs.active_tab().body_editor.content(), minified);
    }
}

#[cfg(test)]
mod response_tests {
    use super::*;
    use rustman_core::script::run_tests_in;
    use crate::domain::environment::AppEnvironment;
    use crate::message::HtmlViewMode;
    use crate::state::tabs::make_code_editor;
    use crate::test_support::TempDir;

    fn env(id: &str, is_active: bool) -> AppEnvironment {
        AppEnvironment {
            id: id.into(),
            name: id.into(),
            variables: vec![crate::domain::environment::EnvVariable::new("token".into(), "old".into())],
            is_active,
            color: None,
            parent_id: None,
        }
    }

    /// The tab's request as it is now, and the generation it was sent under.
    fn send(state: &mut AppState) -> (u64, crate::domain::model::Request) {
        let tab = state.tabs.active_tab_mut();
        let (generation, _) = tab.jobs.start(JobKind::Request);
        (generation, tab.to_request())
    }

    fn respond(state: &mut AppState, generation: u64, request: crate::domain::model::Request, env_id: Option<&str>) {
        let result = HttpResult {
            tab_id: state.tabs.active_tab().id.clone(),
            env_id: env_id.map(str::to_owned),
            request,
            runtime_vars: Default::default(),
            response: HttpResponse { status: 200, ..Default::default() },
        };
        let _ = handle(state, AppMsg::HttpResponse { generation, result: Box::new(result) });
    }

    /// Ctrl+Enter sends again while a request is out. When the new send's
    /// pre-request script fails, that failure is the outcome, not the late
    /// response of the send it replaced.
    #[test]
    fn a_resend_whose_script_fails_shows_the_failure_not_the_older_response() {
        let dir = TempDir::new("response-resend-script");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.active_tab_mut().set_url("http://127.0.0.1:9/slow".to_owned());
        let (generation, request) = send(&mut state);
        state.tabs.active_tab_mut().is_loading = true;

        state.tabs.active_tab_mut().pre_request_editor = make_code_editor("set_env(", "txt");
        let _ = crate::app::update::update(&mut state, Message::Request(crate::message::RequestMsg::Send));
        respond(&mut state, generation, request, None);

        let tab = state.tabs.active_tab();
        assert!(!tab.is_loading);
        let shown = tab.response.as_ref().and_then(|r| r.error.as_deref()).unwrap_or_default();
        assert!(shown.starts_with("Pre-request script error"), "{shown:?}");
        let kind = tab.response_view.as_ref().and_then(|v| v.failure.as_ref()).map(|f| f.kind);
        assert_eq!(kind, Some(crate::state::response_view::FailureKind::Script));
    }

    #[test]
    fn response_scripts_use_the_runtime_vars_and_flow_and_persist_collection_writes() {
        use std::collections::BTreeMap;

        use rustman_core::domain::collection::{
            Collection, CollectionScripts, CollectionSettings, ScriptFlow,
        };
        use rustman_core::domain::environment::EnvVariable;
        use rustman_core::domain::group::Group;
        use rustman_core::domain::model::Scripts;
        use rustman_core::store::Change;

        let dir = TempDir::new("response-folder-flow");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let mut collection = Collection::new("Col".into());
        collection.id = "col".into();
        collection.variables = vec![EnvVariable::new("tenant".into(), "old".into())];
        collection.settings = Some(Box::new(CollectionSettings {
            scripts: CollectionScripts {
                post_response: "test(\"collection post\", true)\nset_collection_var(\"tenant\", \"new\")".into(),
                ..CollectionScripts::default()
            },
            tests: "test(\"collection test\", true)".into(),
            script_flow: ScriptFlow::Sandwich,
            ..CollectionSettings::default()
        }));
        state.write(vec![Change::PutCollection(collection.clone())]);
        state.collections.push(collection);
        let mut folder = Group::new("col".into(), true, "Folder".into(), 0);
        folder.id = "folder".into();
        folder.scripts = Scripts {
            post_response: "test(\"folder post\", true)\nset_collection_var(\"folder_var\", \"f\")".into(),
            test: "test(\"folder test\", env(\"token\") == \"runtime\")".into(),
            ..Scripts::default()
        };
        state.groups.push(folder);

        let tab = state.tabs.active_tab_mut();
        tab.saved_as = Some(("col".into(), "req".into()));
        tab.saved_group_id = Some("folder".into());
        tab.post_response_editor = make_code_editor("test(\"request post\", true)", "txt");
        tab.test_editor = make_code_editor(
            "test(\"request test\", env(\"token\") == \"runtime\" && env(\"tenant\") == \"new\" && env(\"folder_var\") == \"f\")",
            "txt",
        );
        let (generation, request) = send(&mut state);
        let result = HttpResult {
            tab_id: state.tabs.active_tab().id.clone(),
            env_id: None,
            request,
            runtime_vars: BTreeMap::from([("token".to_owned(), "runtime".to_owned())]),
            response: HttpResponse { status: 200, ..Default::default() },
        };
        let _ = handle(&mut state, AppMsg::HttpResponse { generation, result: Box::new(result) });

        let tab = state.tabs.active_tab();
        assert_eq!(tab.script_error, None);
        let results: Vec<_> = tab
            .test_results
            .iter()
            .map(|t| (t.name.as_str(), t.passed))
            .collect();
        assert_eq!(
            results,
            [
                ("request post", true),
                ("folder post", true),
                ("collection post", true),
                ("request test", true),
                ("folder test", true),
                ("collection test", true),
            ]
        );
        let stored = state.collections[0].variables.clone();
        let value = |key: &str, rows: &[EnvVariable]| {
            rows.iter()
                .find(|v| v.key == key)
                .map(|v| v.value.clone())
        };
        assert_eq!(value("tenant", &stored).as_deref(), Some("new"));
        assert_eq!(value("folder_var", &stored).as_deref(), Some("f"));
        drop(state);
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(value("tenant", &reloaded.collections[0].variables).as_deref(), Some("new"));
        assert_eq!(value("folder_var", &reloaded.collections[0].variables).as_deref(), Some("f"));
    }

    #[test]
    fn test_scripts_write_to_the_environment_the_request_was_sent_with() {
        let dir = TempDir::new("response-env");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.active_tab_mut().test_editor = make_code_editor("set_env(\"token\", \"new\")", "txt");
        state.environments = vec![env("a", true), env("b", false)];
        let (generation, request) = send(&mut state);
        state.environments[0].is_active = false;
        state.environments[1].is_active = true;
        respond(&mut state, generation, request, Some("a"));
        assert_eq!(state.environments[0].get("token"), Some("new"));
        assert_eq!(state.environments[1].get("token"), Some("old"), "switched to after the send");
    }

    /// The test-script run on a response, which happens on the UI thread.
    /// Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "bench: test-script run per response"]
    fn test_script_run_time() {
        let mut tab = crate::state::tabs::RequestTabState::new();
        tab.test_editor = make_code_editor("test(\"ok\", status() == 200)", "txt");
        let request = tab.to_request();
        let response = HttpResponse { status: 200, body: "{}".into(), ..Default::default() };
        let runs = 20;
        for (label, script) in [("no scripts", ""), ("one global test", "test(\"g\", true)")] {
            let start = std::time::Instant::now();
            for _ in 0..runs {
                std::hint::black_box(run_tests_in(&Engine, script, &request, &response, &rustman_core::vars::VariableScope::empty(), None));
            }
            println!("{label}: {:?} per response", start.elapsed() / runs);
        }
    }

    #[test]
    fn a_timeout_too_short_to_use_is_reported_as_the_one_used() {
        let dir = TempDir::new("response-timeout");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        for (typed, used) in [(0, 30_000), (500, 30_000), (4_500, 4_500)] {
            state.default_timeout_ms = typed;
            assert_eq!(state.request_timeout(), std::time::Duration::from_millis(used));
            assert_eq!(state.timeout_overridden(), typed != used);
        }
        state.default_timeout_ms = 500;
        let (generation, request) = send(&mut state);
        let result = HttpResult {
            tab_id: state.tabs.active_tab().id.clone(),
            env_id: None,
            request,
            runtime_vars: Default::default(),
            response: HttpResponse { error: Some("Request timed out: operation timed out".into()), ..Default::default() },
        };
        let _ = handle(&mut state, AppMsg::HttpResponse { generation, result: Box::new(result) });
        let failure = state.tabs.active_tab().response_view.as_ref().and_then(|v| v.failure.clone()).unwrap();
        assert_eq!(failure.title, "Timed out after 30 s");
    }

    #[test]
    fn history_keeps_what_was_sent_under_an_id_of_its_own() {
        let dir = TempDir::new("response-history");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.active_tab_mut().set_url("https://sent.example/a".to_owned());
        for _ in 0..2 {
            let (generation, request) = send(&mut state);
            state.tabs.active_tab_mut().set_url("https://edited.example/b".to_owned());
            respond(&mut state, generation, request, None);
            state.tabs.active_tab_mut().set_url("https://sent.example/a".to_owned());
        }
        let [newer, older] = &state.history[..2] else { panic!("two entries") };
        assert_eq!(newer.url, "https://sent.example/a");
        assert_ne!(newer.id, older.id);
        assert_ne!(newer.id, state.tabs.active_tab().id);
    }

    fn png_bytes() -> Vec<u8> {
        let pixels = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(pixels)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .expect("encode test png");
        bytes.into_inner()
    }

    fn deliver(state: &mut AppState, response: HttpResponse) {
        let (generation, request) = send(state);
        let result = HttpResult {
            tab_id: state.tabs.active_tab().id.clone(),
            env_id: None,
            request,
            runtime_vars: Default::default(),
            response,
        };
        let task = handle(state, AppMsg::HttpResponse { generation, result: Box::new(result) });
        crate::app::settle(state, task);
    }

    #[test]
    fn an_image_response_is_decoded_for_inline_preview() {
        let dir = TempDir::new("response-image");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let bytes = png_bytes();
        deliver(
            &mut state,
            HttpResponse {
                status: 200,
                headers: std::collections::HashMap::from([(
                    "Content-Type".to_owned(),
                    "image/png".to_owned(),
                )]),
                is_binary: true,
                body_size: bytes.len(),
                binary_data: Some(bytes),
                ..Default::default()
            },
        );
        let tab = state.tabs.active_tab();
        assert!(!tab.viewer_processing);
        match &tab.response_preview {
            ResponsePreview::Image(Ok(image)) => {
                assert_eq!((image.width, image.height), (2, 2));
                assert_eq!(image.format, "PNG");
            }
            _ => panic!("expected an image preview"),
        }
    }

    #[test]
    fn an_undecodable_image_falls_back_to_an_error_note() {
        let dir = TempDir::new("response-image-bad");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        deliver(
            &mut state,
            HttpResponse {
                status: 200,
                headers: std::collections::HashMap::from([(
                    "Content-Type".to_owned(),
                    "image/png".to_owned(),
                )]),
                is_binary: true,
                body_size: 12,
                binary_data: Some(b"not an image".to_vec()),
                ..Default::default()
            },
        );
        let tab = state.tabs.active_tab();
        assert!(!tab.viewer_processing);
        assert!(matches!(
            tab.response_preview,
            ResponsePreview::Image(Err(_))
        ));
    }

    #[test]
    fn an_oversized_image_is_not_sent_to_the_decoder() {
        let dir = TempDir::new("response-image-large");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        deliver(
            &mut state,
            HttpResponse {
                status: 200,
                headers: std::collections::HashMap::from([(
                    "Content-Type".to_owned(),
                    "image/png".to_owned(),
                )]),
                is_binary: true,
                body_size: PREVIEW_BYTE_LIMIT + 1,
                binary_data: Some(png_bytes()),
                ..Default::default()
            },
        );
        let tab = state.tabs.active_tab();
        assert!(!tab.viewer_processing);
        assert!(matches!(tab.response_preview, ResponsePreview::None));
    }

    #[test]
    fn a_new_response_resets_the_html_view_mode_and_preview() {
        let dir = TempDir::new("response-html-reset");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let tab = state.tabs.active_tab_mut();
        tab.html_view = HtmlViewMode::Raw;
        tab.html_preview = Some(crate::services::format::HtmlDocument::default());
        deliver(
            &mut state,
            HttpResponse {
                status: 200,
                headers: std::collections::HashMap::from([(
                    "Content-Type".to_owned(),
                    "text/plain".to_owned(),
                )]),
                body: "ok".into(),
                body_size: 2,
                ..Default::default()
            },
        );
        let tab = state.tabs.active_tab();
        assert_eq!(tab.html_view, HtmlViewMode::Preview);
        assert!(tab.html_preview.is_none());
    }
}

#[cfg(test)]
mod exit_tests {
    use super::*;
    use crate::state::git::GitJob;
    use crate::test_support::TempDir;

    #[test]
    fn the_process_ends_at_once_only_while_nothing_else_writes() {
        let dir = TempDir::new("fast-exit");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        assert!(nothing_left_to_write(&state));

        state.git.jobs.push(GitJob::Refresh);
        assert!(!nothing_left_to_write(&state), "a git job may be writing the working tree");
    }
}
