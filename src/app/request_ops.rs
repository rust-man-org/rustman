use std::time::Duration;

use iced::Task;
use rustman_core::run::{Runner, SendOptions, timeout_or};
use rustman_core::script::prepare;
use rustman_core::template::Builtins;
use rustman_core::store::{Change, WorkspaceStore};

use crate::{
    domain::collection::SavedRequest,
    jobs::JobKind,
    message::{AppMsg, FormatTarget, Message},
    services::http::{HttpResult, ReqwestTransport},
    services::format,
    state::tabs::RequestTabState,
};


use super::scripting::{self, Engine};
use super::AppState;

pub(crate) fn format_body(
    tab: &mut RequestTabState,
    text: String,
    target: FormatTarget,
) -> Task<Message> {
    let use_tabs = tab.body_indent_tabs;
    let tab_id = tab.id.clone();
    let (generation, cancel) = tab.jobs.start(JobKind::Format);
    Task::perform(
        async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => AppMsg::Noop,
                out = tokio::task::spawn_blocking(move || format::pretty_json(&text, use_tabs).filter(|pretty| *pretty != text)) => {
                    match out {
                        Ok(Some(text)) => AppMsg::Formatted { generation, tab_id, target, text },
                        _ => AppMsg::Noop,
                    }
                }
            }
        },
        Message::App,
    )
}

/// Ends the active tab's send before anything went out, with `error` as its
/// outcome. A send still out from before is dropped: its late response
/// would otherwise land over this one.
fn fail_before_sending(state: &mut AppState, error: String) {
    let tab = state.tabs.active_tab_mut();
    tab.jobs.cancel(JobKind::Request);
    tab.is_loading = false;
    tab.response = Some(crate::domain::response::HttpResponse {
        error: Some(error),
        ..Default::default()
    });
}

/// Sends the active tab the way [`Runner::run`] does, split where the app
/// has to touch its state: the pre-request scripts run here, the send runs
/// as a task, and the test scripts run when its result arrives.
pub(crate) fn send_request(state: &mut AppState) -> Task<Message> {
    let global_script = state.global_pre_request_editor.text();
    let mut model = state.tabs.active_tab().to_request();
    let env = state.environments.iter_mut().find(|e| e.is_active);
    let env_id = env.as_ref().map(|e| e.id.clone());
    let mut scripts = prepare(&Engine, &global_script, &mut model, env);
    scripting::save_env_changes(state, env_id.as_deref(), &scripts);
    let target = if scripts.error.is_some() {
        model.target(state.active_env(), Builtins::Keep)
    } else {
        model.try_target(state.active_env()).unwrap_or_else(|error| {
            scripts.error = Some(error);
            model.target(state.active_env(), Builtins::Keep)
        })
    };
    let tab = state.tabs.active_tab_mut();
    tab.sent = Some(crate::state::response_view::Sent::new(&model.method, &target.display_url(), std::time::Instant::now()));
    tab.set_script_logs(scripts.logs);
    tab.script_error.clone_from(&scripts.error);
    tab.test_results.clear();
    if let Some(error) = scripts.error {
        fail_before_sending(state, error);
        return Task::none();
    }
    let active_env = state.active_env().cloned();
    let client = match state.http() {
        Ok(client) => client.clone(),
        Err(e) => {
            fail_before_sending(state, format!("Couldn't set up the HTTP client: {e}"));
            return Task::none();
        }
    };

    let tab = state.tabs.active_tab_mut();
    tab.is_loading = true;
    tab.response = None;
    let (generation, cancel) = tab.jobs.start(JobKind::Request);

    let tab_id = tab.id.clone();
    let runner = Runner::new(
        ReqwestTransport::new(client),
        send_options(timeout_or(model.timeout_ms, state.request_timeout())),
    );

    Task::perform(
        async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                execution = runner.execute(model.resolve_at(active_env.as_ref(), target)) => {
                    Some(HttpResult { tab_id, env_id, request: model, response: execution.into() })
                }
            }
        },
        move |outcome| match outcome {
            Some(result) => Message::App(AppMsg::HttpResponse { generation, result: Box::new(result) }),
            None => Message::App(AppMsg::Noop),
        },
    )
}

fn send_options(timeout: Duration) -> SendOptions {
    SendOptions { timeout, ..SendOptions::default() }
}

/// Where a saved request lives.
pub(crate) struct Placement {
    pub collection_id: String,
    pub group_id: Option<String>,
    pub sort_order: i64,
}

impl Placement {
    /// After the last request directly in `group_id`, or in the collection's
    /// root without one.
    pub(crate) fn last_in(state: &AppState, collection_id: String, group_id: Option<String>) -> Self {
        let parent = group_id.as_deref().unwrap_or(&collection_id);
        let sort_order = state
            .requests
            .get(&collection_id)
            .map_or(0, |reqs| crate::app::tree::next_request_order(reqs, parent, group_id.is_none()));
        Self {
            collection_id,
            group_id,
            sort_order,
        }
    }
}

/// The request tab `tab_id` is saved as and where it lives, while that
/// place still exists. A request missing from a live collection goes back
/// to its root.
pub(crate) fn current_placement(state: &AppState, tab_id: &str) -> Option<(String, Placement)> {
    let (collection_id, request_id) = state.tabs.tabs.iter().find(|t| t.id == tab_id)?.saved_as.clone()?;
    if !state.collections.iter().any(|c| c.id == collection_id) {
        return None;
    }
    let existing = state.requests.get(&collection_id).and_then(|reqs| reqs.iter().find(|r| r.id == request_id));
    let placement = match existing {
        Some(r) if r.group_id.as_ref().is_some_and(|g| !state.groups.iter().any(|x| &x.id == g)) => return None,
        Some(r) => Placement {
            collection_id,
            group_id: r.group_id.clone(),
            sort_order: r.sort_order,
        },
        None => Placement::last_in(state, collection_id, None),
    };
    Some((request_id, placement))
}

/// Writes tab `tab_id` as request `request_id` at `placement`, binds the
/// tab to it and reveals it in the tree.
pub(crate) fn save_request(state: &mut AppState, tab_id: &str, request_id: String, placement: Placement) -> Task<Message> {
    let Some(tab) = state.tabs.get_mut(tab_id) else {
        return Task::none();
    };
    let mut model = tab.to_request();
    model.id = request_id.clone().into();
    model.collection_id = placement.collection_id.clone().into();
    model.group_id = placement.group_id.clone().map(Into::into);
    model.sort_order = placement.sort_order;
    let req = SavedRequest::from(model);
    tab.saved_as = Some((placement.collection_id.clone(), request_id.clone()));
    tab.last_edit = None;
    // Saved once the write is queued; one that fails marks the tab unsaved
    // again (`AppMsg::RequestSaveFailed`).
    match &state.store {
        Some(store) if store.writable() => {
            tab.modified = false;
            state.status_message = Some("Saved!".to_owned());
            let (tab_id, request) = (tab_id.to_owned(), Box::new(req.clone()));
            store.write_with(
                move |store| store.apply(&[Change::PutRequest(request)]),
                move |error| Message::App(AppMsg::RequestSaveFailed { tab_id, error }),
            );
        }
        Some(_) => state.status_message = Some("Couldn't save the request: this window is read-only".to_owned()),
        None => state.status_message = Some("Couldn't save the request: the database isn't open".to_owned()),
    }
    let bucket = state.requests.entry(placement.collection_id.clone()).or_default();
    match bucket.iter_mut().find(|r| r.id == request_id) {
        Some(existing) => *existing = req,
        None => bucket.push(req),
    }
    reveal(state, &placement);
    Task::none()
}

fn reveal(state: &mut AppState, placement: &Placement) {
    let Some(mut current) = placement.group_id.clone() else {
        state.sidebar.expanded.insert(placement.collection_id.clone());
        return;
    };
    for _ in 0..=state.groups.len() {
        state.sidebar.expanded.insert(current.clone());
        let Some(g) = state.groups.iter().find(|g| g.id == current) else {
            break;
        };
        if g.parent_is_collection {
            state.sidebar.expanded.insert(g.parent_id.clone());
            break;
        }
        current = g.parent_id.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::environment::AppEnvironment;
    use crate::domain::request::{BodyType, HttpMethod, KeyValue};
    use crate::state::tabs::make_code_editor;
    use crate::test_support::{TempDir, serve_once};

    #[test]
    fn scripts_shape_the_request_that_is_sent_and_test_what_was_sent() {
        let dir = TempDir::new("send-with-scripts");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.environments = vec![AppEnvironment {
            id: "env".into(),
            name: "env".into(),
            variables: [("token".to_owned(), "old".to_owned())].into(),
            is_active: true,
        }];
        let (url, server) = serve_once(&b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"[..]);
        let tab = state.tabs.active_tab_mut();
        tab.url = format!("{url}/") + "{{$guid}}?id={{$guid}}";
        tab.params = vec![KeyValue {
            id: "q".into(), key: "id".into(), value: "{{$guid}}".into(), enabled: true,
        }];
        tab.method = HttpMethod::Post;
        tab.body_type = BodyType::Text;
        tab.reset_body_editor("typed");
        tab.headers = vec![KeyValue {
            id: "h".into(),
            key: "X-Token".into(),
            value: "{{token}}".into(),
            enabled: true,
        }];
        tab.pre_request_editor = make_code_editor("set_env(\"token\", \"new\")\nset_body(\"sent\")", "txt");
        tab.test_editor = make_code_editor("test(\"saw the sent body\", body() == \"sent\")", "txt");

        let task = send_request(&mut state);
        crate::app::settle(&mut state, task);

        let tab = state.tabs.active_tab();
        assert_eq!(tab.response.as_ref().and_then(|r| r.error.clone()), None);
        let wire = server.join().unwrap();
        let path = wire.split_whitespace().nth(1).unwrap();
        let (id, query) = path.trim_start_matches('/').split_once("?id=").unwrap();
        assert!(uuid::Uuid::parse_str(id).is_ok());
        assert!(uuid::Uuid::parse_str(query).is_ok());
        assert_ne!(id, query);
        assert_eq!(tab.sent.as_ref().unwrap().request_line, format!("POST {url}{path}"));
        assert!(wire.to_ascii_lowercase().contains("x-token: new"), "set_env then {{{{token}}}}: {wire}");
        assert!(wire.ends_with("\r\n\r\nsent"), "set_body is what goes out: {wire}");
        assert_eq!(tab.script_error, None);
        let results: Vec<_> = tab.test_results.iter().map(|t| (t.name.as_str(), t.passed)).collect();
        assert_eq!(results, [("saw the sent body", true)], "body() in a test is the body sent");
    }

    #[test]
    fn a_failed_pre_request_script_shows_this_sends_logs_not_the_last_ones() {
        use rustman_core::script::{ScriptLog, ScriptSource};
        let dir = TempDir::new("send-script-fails");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        state.global_pre_request_editor = iced::widget::text_editor::Content::with_text("print(\"this send\")");
        let tab = state.tabs.active_tab_mut();
        tab.url = "http://127.0.0.1:9".into();
        tab.pre_request_editor = make_code_editor("set_env(", "txt");
        tab.set_script_logs(vec![ScriptLog { source: ScriptSource::Test, text: "last send".into() }]);
        tab.test_results = vec![crate::state::tabs::TestResult { name: "old".into(), passed: true }];

        let _ = send_request(&mut state);

        let tab = state.tabs.active_tab();
        assert_eq!(tab.script_logs, [ScriptLog { source: ScriptSource::GlobalPreRequest, text: "this send".into() }]);
        assert_eq!(tab.console_editor.text(), "[global pre] this send");
        assert!(tab.test_results.is_empty());
        assert!(tab.script_error.as_deref().is_some_and(|e| e.starts_with("Pre-request script error")));
    }

    #[test]
    fn revealing_a_request_in_a_folder_cycle_ends() {
        use crate::domain::group::Group;
        let dir = TempDir::new("reveal-cycle");
        let mut state = crate::app::scratch_state(dir.path().to_path_buf());
        let group = |id: &str, parent: &str| Group {
            id: id.into(),
            parent_id: parent.into(),
            parent_is_collection: false,
            name: id.into(),
            sort_order: 0,
        };
        state.groups = vec![group("a", "b"), group("b", "a")];
        let placement = Placement { collection_id: "c".into(), group_id: Some("a".into()), sort_order: 0 };

        reveal(&mut state, &placement);

        assert!(state.sidebar.expanded.contains("a") && state.sidebar.expanded.contains("b"));
    }
}
