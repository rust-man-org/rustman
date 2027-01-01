use iced::Task;
use rustman_core::run::timeout_or;
use rustman_core::script::run_tests;
use rustman_core::store::HistoryStore;

use crate::app::AppState;
use crate::app::scripting::{Engine, save_env_changes};
use crate::app::session::{AUTOSAVE_PAUSE, persist_session, save_before_exit};
use crate::domain::collection::SavedRequest;
use crate::domain::history::HistoryEntry;
use crate::domain::model::Request;
use crate::domain::response::{BinaryPreviewKind, HttpResponse};
use crate::jobs::JobKind;
use crate::message::{AppMsg, FormatTarget, Message};
use crate::services::http::HttpResult;
use crate::state::tabs::{RequestTabState, ResponsePreview, TestResult};

/// Largest binary response, in bytes, we will try to render a rich preview for.
///
/// The spreadsheet path decodes the entire document in one go, so an oversized
/// download would tie up a blocking worker and can exhaust memory. Past this
/// the UI shows the plain "too large to preview" note instead.
const PREVIEW_BYTE_LIMIT: usize = 32 * 1024 * 1024;

/// Bodies up to this size are laid out at once. Handing them to another
/// thread would blank the viewer for a moment on every send.
const LAID_OUT_AT_ONCE: usize = 64 * 1024;

/// Entries the sidebar keeps.
const HISTORY_SHOWN: usize = 100;

/// What a response shows besides its raw body.
enum Preview {
    /// Text, laid out for the viewer off the UI thread.
    Text,
    /// A spreadsheet small enough to parse for a preview.
    Spreadsheet,
    /// Binary with no preview: an image, a PDF, an archive, or a spreadsheet
    /// past [`PREVIEW_BYTE_LIMIT`].
    Nothing,
}

impl Preview {
    fn of(resp: &HttpResponse) -> Self {
        if !resp.is_binary {
            Preview::Text
        } else if matches!(resp.binary_preview_kind(), BinaryPreviewKind::Spreadsheet) && resp.body_size <= PREVIEW_BYTE_LIMIT {
            Preview::Spreadsheet
        } else {
            Preview::Nothing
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

/// Shows a response in the tab that sent it, runs the test scripts on it and
/// records it in the history. A reply to a send since replaced is dropped.
fn receive_response(state: &mut AppState, generation: u64, result: HttpResult) -> Task<Message> {
    let HttpResult { tab_id, env_id, request, response } = result;
    let timeout = timeout_or(request.timeout_ms, state.request_timeout());
    let Some(tab) = state.tabs.get_mut(&tab_id).filter(|t| t.jobs.is_current(JobKind::Request, generation)) else {
        return Task::none();
    };
    let global_test_script = state.global_test_editor.text();
    let env = state.environments.iter_mut().find(|e| Some(&e.id) == env_id.as_ref());
    let scripts = run_tests(&Engine, &global_test_script, &request, &response, env);
    let (status, duration_ms) = (response.status, response.duration_ms);

    tab.is_loading = false;
    tab.test_results = scripts.tests.iter().map(|t| TestResult { name: t.name.clone(), passed: t.passed }).collect();
    tab.script_error.clone_from(&scripts.error);
    tab.extend_script_logs(scripts.logs.clone());
    tab.set_response(response, u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX));
    let preview = prepare_preview(tab);

    save_env_changes(state, env_id.as_deref(), &scripts);
    record_history(state, request, status, duration_ms);
    preview
}

/// Adds what was sent under an id of its own: the tab's id would make every
/// entry from one tab reopen that tab.
fn record_history(state: &mut AppState, request: Request, status: u16, duration_ms: u64) {
    let mut sent = SavedRequest::from(request);
    sent.id = uuid::Uuid::new_v4().to_string();
    let entry = HistoryEntry::new(sent, i32::from(status), i64::try_from(duration_ms).unwrap_or(i64::MAX));
    state.history.insert(0, entry.summary());
    state.history.truncate(HISTORY_SHOWN);
    if let Some(store) = &state.store {
        store.write_with(move |store| store.append_history(entry), |e| Message::App(AppMsg::StoreFailed(e)));
    }
}

/// Lays the tab's new response out for its viewer, off the UI thread unless
/// it is small.
fn prepare_preview(tab: &mut RequestTabState) -> Task<Message> {
    tab.response_preview = ResponsePreview::None;
    tab.viewer_processing = false;
    let Some(response) = &tab.response else { return Task::none() };
    let tab_id = tab.id.clone();
    match Preview::of(response) {
        Preview::Nothing => Task::none(),
        Preview::Spreadsheet => {
            let Some(bytes) = response.binary_data.clone() else { return Task::none() };
            parse(
                tab,
                move || crate::services::spreadsheet::parse_first_sheet(&bytes),
                |generation, result| AppMsg::SpreadsheetPreviewReady { generation, tab_id, result },
            )
        }
        Preview::Text => {
            let body = response.body.clone();
            let use_tabs = tab.body_indent_tabs;
            let lay_out = move || match rustman_core::text::pretty_json(&body, use_tabs) {
                Some(text) => (text, true),
                None => (body, false),
            };
            if response.body.len() <= LAID_OUT_AT_ONCE {
                tab.jobs.cancel(JobKind::Parse);
                let (text, is_json) = lay_out();
                show_body(tab, text, is_json);
                return Task::none();
            }
            tab.viewer_processing = true;
            parse(
                tab,
                lay_out,
                |generation, (content_text, is_json)| AppMsg::ViewerReady { generation, tab_id, content_text, is_json },
            )
        }
    }
}

fn show_body(tab: &mut RequestTabState, text: String, is_json: bool) {
    tab.set_viewer_content(text, is_json);
    tab.html_fallback_text = tab.response.as_ref().and_then(crate::services::format::html_preview_text);
    tab.viewer_processing = false;
}

/// Runs `work` on the blocking pool as the tab's parse job, unless a newer
/// one replaces it first.
fn parse<T: Send + 'static>(
    tab: &mut RequestTabState,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(u64, T) -> AppMsg + Send + 'static,
) -> Task<Message> {
    let (generation, cancel) = tab.jobs.start(JobKind::Parse);
    Task::perform(
        async move {
            tokio::select! {
                biased;
                () = cancel.cancelled() => AppMsg::Noop,
                result = tokio::task::spawn_blocking(work) => {
                    result.map_or(AppMsg::Noop, |result| done(generation, result))
                }
            }
        },
        Message::App,
    )
}

pub(super) fn handle(state: &mut AppState, msg: AppMsg) -> Task<Message> {
    match msg {
        #[cfg(feature = "mcp")]
        AppMsg::AgentState(id, ready) => {
            if state.chrome.agent.as_ref().is_some_and(|s| s.pair.id() == id) {
                if ready {
                    state.chrome.agent_ready = true;
                    state.status_message = Some("Agent connected".into());
                } else {
                    crate::app::mcp::stop(state);
                    state.status_message = Some("Agent disconnected".into());
                }
            }
            return Task::none();
        }
        #[cfg(feature = "mcp")]
        AppMsg::Agent(call) => return crate::app::mcp::prompt(state, call),
        #[cfg(feature = "mcp")]
        AppMsg::AgentDecision(id, approved) => {
            crate::app::mcp::decide(state, id, approved);
            return Task::none();
        }
        AppMsg::HttpResponse { generation, result } => return receive_response(state, generation, *result),
        AppMsg::ViewerReady {
            generation,
            tab_id,
            content_text,
            is_json,
        } => {
            if let Some(tab) = state.tabs.get_mut(&tab_id)
                && tab.jobs.is_current(JobKind::Parse, generation) {
                    show_body(tab, content_text, is_json);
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
                tab.response_preview = crate::state::tabs::ResponsePreview::Spreadsheet(result);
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
        AppMsg::WindowCloseRequested(id) => {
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
        }
        AppMsg::MenuDismissed => state.chrome.open_menu = None,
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
    use crate::domain::environment::AppEnvironment;
    use crate::state::tabs::make_code_editor;
    use crate::test_support::TempDir;

    fn env(id: &str, is_active: bool) -> AppEnvironment {
        AppEnvironment {
            id: id.into(),
            name: id.into(),
            variables: [("token".to_owned(), "old".to_owned())].into(),
            is_active,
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
    fn test_scripts_write_to_the_environment_the_request_was_sent_with() {
        let dir = TempDir::new("response-env");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.tabs.active_tab_mut().test_editor = make_code_editor("set_env(\"token\", \"new\")", "txt");
        state.environments = vec![env("a", true), env("b", false)];
        let (generation, request) = send(&mut state);
        state.environments[0].is_active = false;
        state.environments[1].is_active = true;
        respond(&mut state, generation, request, Some("a"));
        assert_eq!(state.environments[0].variables["token"], "new");
        assert_eq!(state.environments[1].variables["token"], "old", "switched to after the send");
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
                std::hint::black_box(run_tests(&Engine, script, &request, &response, None));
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
            response: HttpResponse { error: Some("Request timed out: operation timed out".into()), ..Default::default() },
        };
        let _ = handle(&mut state, AppMsg::HttpResponse { generation, result: Box::new(result) });
        let failure = state.tabs.active_tab().response_view.as_ref().and_then(|v| v.failure.clone()).unwrap();
        assert_eq!(failure.title, "Timed out after 30 s");

        state.tabs.active_tab_mut().timeout_text = "2000".to_owned();
        let (generation, request) = send(&mut state);
        assert_eq!(request.timeout_ms, Some(2_000));
        let result = HttpResult {
            tab_id: state.tabs.active_tab().id.clone(),
            env_id: None,
            request,
            response: HttpResponse { error: Some("Request timed out: operation timed out".into()), ..Default::default() },
        };
        let _ = handle(&mut state, AppMsg::HttpResponse { generation, result: Box::new(result) });
        let failure = state.tabs.active_tab().response_view.as_ref().and_then(|v| v.failure.clone()).unwrap();
        assert_eq!(failure.title, "Timed out after 2 s", "the request's own timeout is the one reported");
    }

    #[test]
    fn a_small_body_shows_at_once_and_a_big_one_is_laid_out_in_the_background() {
        let dir = TempDir::new("response-layout");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        for (padding, at_once) in [(0, true), (LAID_OUT_AT_ONCE, false)] {
            let (generation, request) = send(&mut state);
            let body = format!("{{\"id\":1,\"pad\":\"{}\"}}", "x".repeat(padding));
            let result = HttpResult {
                tab_id: state.tabs.active_tab().id.clone(),
                env_id: None,
                request,
                response: HttpResponse { status: 200, body, ..Default::default() },
            };
            let task = handle(&mut state, AppMsg::HttpResponse { generation, result: Box::new(result) });
            assert_eq!(state.tabs.active_tab().viewer_processing, !at_once);
            crate::app::settle(&mut state, task);
            let tab = state.tabs.active_tab();
            assert!(!tab.viewer_processing && tab.viewer_full_is_json);
            assert!(tab.viewer_full.starts_with("{\n"));
        }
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
