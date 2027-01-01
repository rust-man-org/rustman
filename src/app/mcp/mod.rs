//! Optional stdio agent access. Only the UI reducer can open a draft.
//! No independent database handle, network listener or saved approval.
mod protocol;

use rustman_mcp::Pair;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::time::timeout;

use futures_util::SinkExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::AppState;
use crate::domain::collection::{SavedRequest, is_valid_collection_id};
use crate::domain::request::{BodyType, HttpMethod};
use crate::message::{AppMsg, Message, RequestTab};
use crate::state::tabs::RequestTabState;

pub(super) fn available(state: &AppState, id: &str) -> bool {
    eligible(state, id) && state.collections.iter().any(|c| c.id == id)
}

/// The settings list already iterates existing collections.
pub(crate) fn eligible(state: &AppState, id: &str) -> bool {
    is_valid_collection_id(id)
        && state
            .store
            .as_ref()
            .is_some_and(super::store::Store::writable)
        && state.requests.contains_key(id)
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct Session {
    pub(crate) scope: String,
    pub(crate) pair: Pair,
}

pub(super) fn arm(state: &mut AppState, scope: String) {
    if state.chrome.agent.is_none() && available(state, &scope) {
        state.chrome.agent = Some(Session {
            scope,
            pair: Pair::fresh(),
        });
    }
}

pub(super) fn stop(state: &mut AppState) {
    state.chrome.agent = None;
    state.chrome.agent_ready = false;
    if let Some(call) = state.chrome.mcp_pending.take() {
        call.disconnected.cancel();
        let _ = call.reply.try_send(Err("Session ended"));
    }
}

fn authorized(state: &AppState, call: &Call) -> bool {
    state.chrome.agent_ready
        && state
            .chrome
            .agent
            .as_ref()
            .is_some_and(|s| s.pair.id() == call.session && s.scope == call.scope)
        && available(state, &call.scope)
}

#[derive(Deserialize)]
#[serde(
    tag = "name",
    content = "arguments",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum Operation {
    ListRequests {
        #[serde(default)]
        offset: usize,
    },
    DraftRequest {
        name: String,
        method: String,
        url: String,
        #[serde(default)]
        json_body: Option<String>,
    },
    DraftJsonBody {
        id: String,
        revision: String,
        json_body: String,
    },
}

impl Operation {
    fn prompt(&self) -> &'static str {
        match self {
            Self::ListRequests { .. } => crate::i18n::tr(
                "Share up to 50 request names, IDs and methods with the connected agent? Names may contain private information.",
            ),
            Self::DraftRequest { .. } => {
                crate::i18n::tr("Open a new unsaved request from the agent for review?")
            }
            Self::DraftJsonBody { .. } => crate::i18n::tr(
                "Open an unsaved JSON body edit for an existing request? Review it before saving or sending.",
            ),
        }
    }
}

type Reply = Result<Value, &'static str>;

pub(crate) struct Call {
    pub(crate) id: uuid::Uuid,
    session: uuid::Uuid,
    pub(crate) scope: String,
    operation: Operation,
    revisions: RandomState,
    reply: mpsc::Sender<Reply>,
    expires: Instant,
    disconnected: CancellationToken,
}

impl std::fmt::Debug for Call {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MCP call")
    }
}

impl Call {
    // A session-local change detector, never an access credential.
    fn revision(&self, req: &SavedRequest) -> String {
        format!(
            "{:016x}",
            self.revisions
                .hash_one((&req.id, &req.url, &req.name, req.method.as_str(), &req.body))
        )
    }

    pub(crate) fn prompt(&self, state: &AppState) -> String {
        let question = self.operation.prompt();
        let id = match &self.operation {
            Operation::ListRequests { .. } => return question.to_owned(),
            Operation::DraftRequest { method, url, .. } => {
                return format!("{question}\n\n{} {}", label(method), label(url));
            }
            Operation::DraftJsonBody { id, .. } => id,
        };
        let Some(row) = state.requests.get(&self.scope).and_then(|rows| {
            rows.iter()
                .find(|r| r.collection_id == self.scope && r.id == *id)
        }) else {
            return question.to_owned();
        };
        format!(
            "{question}\n\n{} · {}",
            crate::i18n::tr("Request name"),
            label(&row.name)
        )
    }

    fn execute(&self, state: &mut AppState) -> Reply {
        if self.disconnected.is_cancelled()
            || Instant::now() >= self.expires
            || !authorized(state, self)
            || state.modal_open()
        {
            return Err("Collection unavailable or app busy");
        }
        let rows = &state.requests[&self.scope];
        let mut tab = match &self.operation {
            Operation::ListRequests { offset } => {
                let items: Vec<_> = rows
                    .iter()
                    .skip(*offset)
                    .take(50)
                    .filter(|r| r.collection_id == self.scope && r.id.len() <= 128)
                    .map(|r| {
                        json!({
                            "id": r.id, "name": rustman_core::text::head_capped(&r.name, 256),
                            "method": r.method.as_str(), "revision": self.revision(r)
                        })
                    })
                    .collect();
                let next = offset.saturating_add(50);
                return Ok(
                    json!({"requests":items, "next_offset":(next < rows.len()).then_some(next)}),
                );
            }
            Operation::DraftRequest {
                name,
                method,
                url,
                json_body,
            } => {
                if name.trim().is_empty()
                    || name.len() > 128
                    || name.contains(char::is_control)
                    || url.len() > 2048
                    || url.contains(char::is_control)
                    || !(url.starts_with("https://") || url.starts_with("http://"))
                {
                    return Err("Invalid name or URL");
                }
                let parsed = reqwest::Url::parse(url).map_err(|_| "Invalid URL")?;
                if !parsed.username().is_empty() || parsed.password().is_some() {
                    return Err("URL credentials are forbidden");
                }
                let method: HttpMethod = method.parse().map_err(|_| "Invalid method")?;
                let mut request =
                    SavedRequest::new_in(self.scope.clone(), format!("Agent draft · {name}"));
                request.url.clone_from(url);
                request.method = method;
                if let Some(text) = json_body {
                    request.body_type = BodyType::Json;
                    request.body = checked_body(text)?;
                }
                let mut tab = RequestTabState::from_saved(&request);
                tab.saved_as = None;
                tab
            }
            Operation::DraftJsonBody {
                id,
                revision,
                json_body,
            } => {
                let row = rows
                    .iter()
                    .find(|r| r.collection_id == self.scope && r.id == *id)
                    .ok_or("Unknown request")?;
                if row.body_type != BodyType::Json
                    || self.revision(row) != *revision
                    || state
                        .tabs
                        .tabs
                        .iter()
                        .any(|tab| tab.saved_as.as_ref().is_some_and(|(_, rid)| rid == id))
                {
                    return Err("Request changed, already open or not JSON");
                }
                let mut tab = RequestTabState::from_saved(row);
                tab.reset_body_editor(&checked_body(json_body)?);
                tab
            }
        };
        tab.modified = true;
        if tab.body_type == BodyType::Json {
            tab.active_request_tab = RequestTab::Body;
        }
        state.tabs.tabs.push(tab);
        state.tabs.active = state.tabs.tabs.len() - 1;
        state.tabs.reveal_active();
        state.session_dirty = true;
        state.session_changed_at = Instant::now();
        state.status_message = Some("Agent draft opened. Review before saving or sending.".into());
        Ok(json!({"draft_opened": true, "saved": false}))
    }
}

/// Keep imported names on one line and out of the dialog's trusted instructions.
pub(crate) fn label(name: &str) -> String {
    name.chars()
        .take(64)
        .filter(|c| {
            !c.is_control()
                && !matches!(c,
        '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}

fn checked_body(text: &str) -> Result<String, &'static str> {
    if text.len() > 32 * 1024 || !rustman_core::text::is_json_document(text) {
        return Err("Expected a JSON object or array of at most 32 KiB");
    }
    Ok(text.to_owned())
}

pub(super) fn prompt(state: &mut AppState, call: Arc<Call>) -> iced::Task<Message> {
    if call.disconnected.is_cancelled() || state.modal_open() || !authorized(state, &call) {
        let _ = call
            .reply
            .try_send(Err("Collection unavailable or app busy"));
        return iced::Task::none();
    }
    let (id, expires) = (call.id, call.expires);
    let disconnected = call.disconnected.clone();
    state.chrome.mcp_pending = Some(call);
    iced::Task::perform(
        async move {
            tokio::select! {
                () = tokio::time::sleep_until(expires.into()) => (),
                () = disconnected.cancelled() => (),
            }
        },
        move |()| Message::App(AppMsg::AgentDecision(id, false)),
    )
}

pub(super) fn decide(state: &mut AppState, id: uuid::Uuid, approved: bool) {
    let Some(call) = state.chrome.mcp_pending.take_if(|c| c.id == id) else {
        return;
    };
    let result = if approved && !call.disconnected.is_cancelled() && Instant::now() < call.expires {
        call.execute(state)
    } else {
        stop(state);
        Err("Access denied")
    };
    call.disconnected.cancel();
    let _ = call.reply.try_send(result);
}

type Output = iced::futures::channel::mpsc::Sender<Message>;

pub(super) fn stream(session: &Session) -> impl iced::futures::Stream<Item = Message> + use<> {
    let session = session.clone();
    iced::stream::channel(1, move |mut output: Output| async move {
        let id = session.pair.id();
        let _ = run(&session, &mut output).await;
        let _ = output
            .send(Message::App(AppMsg::AgentState(id, false)))
            .await;
    })
}

async fn run(session: &Session, output: &mut Output) -> io::Result<()> {
    let pending = session.pair.listen()?;
    let socket = timeout(Duration::from_secs(120), pending.accept()).await??;
    let (read, mut write) = tokio::io::split(socket);
    let mut input = BufReader::new(read);
    let revisions = RandomState::new();
    let mut phase = protocol::Phase::New;
    let disconnected = CancellationToken::new();
    let _guard = disconnected.clone().drop_guard();
    let (reply, mut answers) = mpsc::channel(1);
    let mut outstanding: Option<Value> = None;
    let mut deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let idle = Duration::from_secs(15 * 60);
    loop {
        // Retain a partially read frame while a local decision is delivered.
        let read = tokio::time::timeout_at(deadline, protocol::frame(&mut input));
        tokio::pin!(read);
        let msg = loop {
            tokio::select! {
                frame=&mut read => break frame??,
                Some(answer)=answers.recv(), if outstanding.is_some() => {
                    if let Some(id)=outstanding.take() {
                        send(&mut write,protocol::result(id,answer)).await?;
                    }
                }
            }
        };
        if msg["method"] == "notifications/cancelled"
            && outstanding.as_ref() == Some(&msg["params"]["requestId"])
        {
            return Ok(());
        }
        let before = phase == protocol::Phase::Ready;
        let mut op = None;
        if let Some(response) = protocol::handle(&mut phase, msg, &mut op) {
            send(&mut write, response).await?;
        }
        // Keepalive traffic and discovery must not hold an unused session open.
        if (!before && phase == protocol::Phase::Ready) || (op.is_some() && outstanding.is_none()) {
            deadline = tokio::time::Instant::now() + idle;
        }
        if !before && phase == protocol::Phase::Ready {
            output
                .send(Message::App(AppMsg::AgentState(session.pair.id(), true)))
                .await
                .map_err(io::Error::other)?;
        }
        if let Some((id, operation)) = op {
            if outstanding.is_some() {
                send(
                    &mut write,
                    protocol::result(id, Err("Another operation is pending")),
                )
                .await?;
                continue;
            }
            outstanding = Some(id);
            let call = Call {
                id: uuid::Uuid::new_v4(),
                session: session.pair.id(),
                scope: session.scope.clone(),
                operation,
                revisions: revisions.clone(),
                reply: reply.clone(),
                expires: Instant::now() + Duration::from_secs(60),
                disconnected: disconnected.child_token(),
            };
            output
                .send(Message::App(AppMsg::Agent(Arc::new(call))))
                .await
                .map_err(io::Error::other)?;
        }
    }
}

async fn send(write: &mut (impl tokio::io::AsyncWrite + Unpin), value: Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    timeout(Duration::from_secs(5), write.write_all(&bytes)).await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::collection::Collection;
    use crate::test_support::TempDir;

    fn setup() -> (TempDir, AppState, Call) {
        let dir = TempDir::new("mcp");
        let mut state = crate::app::scratch_state(dir.path().to_owned());
        let col = Collection::new("QA".into());
        let id = col.id.clone();
        state.collections.push(col);
        let mut row = SavedRequest::new_in(id.clone(), "Test".into());
        row.body_type = BodyType::Json;
        row.url = "https://example.org/?token=private".into();
        row.bearer_token = "private".into();
        row.body = r#"{"secret":"private"}"#.into();
        state.requests.insert(id.clone(), vec![row]);
        assert!(state.chrome.agent.is_none());
        arm(&mut state, id.clone());
        state.chrome.agent_ready = true;
        let call = Call {
            session: state.chrome.agent.as_ref().unwrap().pair.id(),
            id: uuid::Uuid::new_v4(),
            scope: id,
            operation: Operation::ListRequests { offset: 0 },
            revisions: RandomState::new(),
            reply: mpsc::channel(1).0,
            expires: Instant::now() + Duration::from_secs(30),
            disconnected: CancellationToken::new(),
        };
        (dir, state, call)
    }

    #[test]
    fn pairing_is_transient_and_removes_its_only_subscription_on_stop() {
        use crate::app::{session::session_from_state, subscription::subscription};
        use crate::message::SettingsMsg;
        let (_dir, mut state, call) = setup();
        stop(&mut state);
        let count =
            |s: &AppState| iced::advanced::subscription::into_recipes(subscription(s)).len();
        let before = count(&state);
        let snapshot = serde_json::to_value(session_from_state(&state)).unwrap();
        let _ = crate::app::update::update(
            &mut state,
            Message::Settings(SettingsMsg::PairAgent(call.scope)),
        );
        assert!(!state.chrome.agent_ready);
        assert!(!state.session_dirty);
        assert_eq!(count(&state), before + 1);
        assert_eq!(
            serde_json::to_value(session_from_state(&state)).unwrap(),
            snapshot
        );
        let _ =
            crate::app::update::update(&mut state, Message::Settings(SettingsMsg::DisconnectAgent));
        assert_eq!(count(&state), before);
        assert!(!state.session_dirty);
    }

    #[tokio::test]
    async fn socket_requires_handshake_and_disconnect_revokes_pending_access() {
        use futures_util::StreamExt;
        let (_dir, mut state, _) = setup();
        state.chrome.agent_ready = false;
        let session = state.chrome.agent.clone().unwrap();
        let pair = session.pair.clone();
        let desktop = async {
            let events = stream(&session);
            tokio::pin!(events);
            let ready = events.next().await.unwrap();
            assert!(matches!(ready, Message::App(AppMsg::AgentState(_, true))));
            let _ = crate::app::update::update(&mut state, ready);
            let call = events.next().await.unwrap();
            let _ = crate::app::update::update(&mut state, call);
            let pending = state.chrome.mcp_pending.clone().unwrap();
            let end = events.next().await.unwrap();
            assert!(pending.disconnected.is_cancelled());
            let _ = crate::app::update::update(&mut state, end);
            assert!(!state.chrome.agent_ready && state.chrome.agent.is_none());
            assert!(!state.modal_open());
        };
        let client = async {
            let mut io = BufReader::new(pair.connect().await.unwrap());
            io.write_all(br#"{"jsonrpc":"2.0","method":"initialize","id":1,"params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}
{"jsonrpc":"2.0","method":"tools/list","id":2}
"#).await.unwrap();
            assert_eq!(protocol::frame(&mut io).await.unwrap()["id"], 1);
            assert_eq!(
                protocol::frame(&mut io).await.unwrap()["error"]["code"],
                -32002
            );
            io.write_all(
                br#"{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","method":"tools/call","id":3,"params":{"name":"list_requests"}}
{"jsonrpc":"2.0","method":"ping","id":4}
"#,
            )
            .await
            .unwrap();
            assert_eq!(protocol::frame(&mut io).await.unwrap()["id"], 4);
        };
        timeout(Duration::from_secs(5), async {
            tokio::join!(biased;desktop,client);
        })
        .await
        .unwrap();
    }

    #[test]
    fn denial_revokes_access_and_stale_dialog_messages_are_ignored() {
        let (_dir, mut state, mut call) = setup();
        let (tx, mut rx) = mpsc::channel(1);
        call.reply = tx;
        let id = call.id;
        let _ = prompt(&mut state, Arc::new(call));
        assert!(state.modal_open());
        let _ = crate::ui::layout::view(&state);
        decide(&mut state, uuid::Uuid::new_v4(), true);
        assert!(rx.try_recv().is_err());
        decide(&mut state, id, false);
        assert!(rx.try_recv().unwrap().is_err());
        assert!(!state.modal_open());
        assert!(state.chrome.agent.is_none());
    }

    #[test]
    fn disconnect_while_prompt_is_open_cancels_even_an_approval() {
        let (_dir, mut state, mut call) = setup();
        let (tx, mut rx) = mpsc::channel(1);
        call.reply = tx;
        let id = call.id;
        let disconnected = call.disconnected.clone();
        let _ = prompt(&mut state, Arc::new(call));
        disconnected.cancel();
        decide(&mut state, id, true);
        assert!(rx.try_recv().unwrap().is_err());
        assert!(!state.modal_open());
    }

    #[test]
    fn approvals_are_single_use_and_read_only_metadata_does_not_trigger_autosave() {
        let (_dir, mut state, mut call) = setup();
        let (tx, mut rx) = mpsc::channel(1);
        call.reply = tx;
        let id = call.id;
        let _ = crate::app::update::update(&mut state, Message::App(AppMsg::Agent(Arc::new(call))));
        let _ =
            crate::app::update::update(&mut state, Message::App(AppMsg::AgentDecision(id, true)));
        assert_eq!(
            rx.try_recv().unwrap().unwrap()["requests"][0]["name"],
            "Test"
        );
        assert!(!state.session_dirty);
        assert!(!state.modal_open());
        decide(&mut state, id, false);
        assert!(state.chrome.agent.is_some());
    }

    #[test]
    fn only_an_explicit_writable_scope_is_eligible() {
        let (dir, mut state, call) = setup();
        let mut other = crate::app::scratch_state(dir.path().to_owned());
        arm(&mut other, call.scope.clone());
        assert!(other.chrome.agent.is_none());
        state.chrome.agent_ready = false;
        assert!(call.execute(&mut state).is_err());
        stop(&mut state);
        assert!(call.execute(&mut state).is_err());
    }

    #[test]
    fn metadata_is_scoped_and_does_not_expose_request_content() {
        let (_dir, mut state, call) = setup();
        state
            .requests
            .get_mut(&call.scope)
            .unwrap()
            .push(SavedRequest::new_in("other".into(), "private".into()));
        let list = call.execute(&mut state).unwrap();
        assert_eq!(list["requests"].as_array().unwrap().len(), 1);
        assert!(!list.to_string().contains("private"));
        assert_eq!(list["requests"][0]["name"], "Test");
    }

    #[test]
    fn stale_and_open_requests_are_protected_and_a_draft_never_changes_the_saved_row() {
        let (_dir, mut state, mut call) = setup();
        let row = &state.requests[&call.scope][0];
        call.operation = Operation::DraftJsonBody {
            id: row.id.clone(),
            revision: call.revision(row),
            json_body: "[1]".into(),
        };
        state.requests.get_mut(&call.scope).unwrap()[0].body = "[]".into();
        assert!(call.execute(&mut state).is_err());
        let row = &state.requests[&call.scope][0];
        call.operation = Operation::DraftJsonBody {
            id: row.id.clone(),
            revision: call.revision(row),
            json_body: "[1]".into(),
        };
        assert!(call.execute(&mut state).is_ok());
        assert!(state.tabs.active_tab().modified);
        assert_eq!(state.tabs.active_tab().body_editor.content(), "[1]");
        assert_eq!(state.requests[&call.scope][0].body, "[]");
        assert!(call.execute(&mut state).is_err());
    }

    #[test]
    fn drafts_reject_non_http_credentials_and_invalid_json() {
        let (_dir, mut state, mut call) = setup();
        let initial = state.tabs.tabs.len();
        for (url, body) in [
            ("file:///tmp/x", "{}"),
            ("http://me:key@example.org", "{}"),
            ("https://example.org", "{"),
        ] {
            call.operation = Operation::DraftRequest {
                name: "demo".into(),
                method: "GET".into(),
                url: url.into(),
                json_body: Some(body.into()),
            };
            assert!(call.execute(&mut state).is_err());
        }
        assert_eq!(state.tabs.tabs.len(), initial);
        call.operation = Operation::DraftRequest {
            name: "demo".into(),
            method: "POST".into(),
            url: "https://example.org".into(),
            json_body: Some("{}".into()),
        };
        assert!(call.prompt(&state).ends_with("POST https://example.org"));
        call.execute(&mut state).unwrap();
        let tab = state.tabs.active_tab();
        assert!(tab.modified && tab.saved_as.is_none() && !tab.is_loading);
        assert_eq!(tab.active_request_tab, RequestTab::Body);
        call.expires = Instant::now();
        assert!(call.execute(&mut state).is_err());
    }
}
