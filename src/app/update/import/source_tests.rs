//! Import from a URL and Refresh, end to end against a local server.

use crate::app::AppState;
use crate::domain::environment::AppEnvironment;
use crate::domain::request::AuthType;
use crate::message::{CommandMsg, ImportMsg, Message, RefreshMsg, RequestMsg, UrlMsg};
use crate::state::source::RefreshPhase;
use crate::test_support::{TempDir, serve_once};

const V1: &str = r#"{"openapi": "3.0.0", "info": {"title": "Pets", "version": "1"},
    "servers": [{"url": "https://pets.example"}],
    "paths": {
        "/pets": {"get": {"operationId": "listPets", "summary": "List pets"},
                  "post": {"operationId": "createPet", "summary": "Add a pet"}},
        "/old": {"get": {"summary": "Old"}}}}"#;

const V2: &str = r#"{"openapi": "3.0.0", "info": {"title": "Pets", "version": "2"},
    "servers": [{"url": "https://pets.example"}],
    "paths": {
        "/pets": {"get": {"operationId": "listPets", "summary": "All the pets"},
                  "post": {"operationId": "createPet", "summary": "Add a pet",
                           "parameters": [{"name": "X-Request-Id", "in": "header", "required": true}]}},
        "/new": {"get": {"summary": "New"}}}}"#;

fn http(status: &str, headers: &str, body: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).into_bytes()
}

fn app(label: &str) -> (AppState, TempDir) {
    let dir = TempDir::new(label);
    (crate::app::boot::load(dir.path().to_path_buf()), dir)
}

fn send(state: &mut AppState, message: Message) {
    let task = crate::app::update::update(state, message);
    crate::app::settle(state, task);
}

/// The local server's address as the active environment's `host`.
fn serve_at_host(state: &mut AppState, response: Vec<u8>) -> std::thread::JoinHandle<String> {
    let (url, server) = serve_once(response);
    state.environments = vec![AppEnvironment {
        id: "env".into(),
        name: "Local".into(),
        variables: [
            ("host".to_owned(), url.trim_start_matches("http://").to_owned()),
            ("token".to_owned(), "t0k".to_owned()),
        ]
        .into(),
        is_active: true,
    }];
    server
}

fn import_url(state: &mut AppState, url: &str, header_value: &str) {
    let url_msg = |msg| Message::Import(ImportMsg::Url(msg));
    send(state, Message::Request(RequestMsg::Command(CommandMsg::OpenDialog)));
    send(state, url_msg(UrlMsg::UrlChanged(url.to_owned())));
    send(state, url_msg(UrlMsg::HeaderValueChanged(header_value.to_owned())));
    send(state, url_msg(UrlMsg::Submitted));
}

fn refresh(state: &mut AppState, msg: RefreshMsg) {
    send(state, Message::Import(ImportMsg::Refresh(msg)));
}

fn names(state: &AppState, collection: &str) -> Vec<String> {
    let mut names: Vec<String> = state.requests[collection].iter().map(|r| r.name.clone()).collect();
    names.sort();
    names
}

fn request<'a>(state: &'a AppState, collection: &str, name: &str) -> &'a crate::domain::collection::SavedRequest {
    state.requests[collection].iter().find(|r| r.name == name).expect(name)
}

#[test]
fn a_url_imports_its_collection_and_remembers_where_it_came_from() {
    let (mut state, _dir) = app("url-import");
    let server = serve_at_host(&mut state, http("200 OK", "ETag: \"v1\"\r\nContent-Type: text/plain\r\n", V1));

    import_url(&mut state, "http://{{host}}/openapi.json", "Bearer {{token}}");

    let wire = server.join().unwrap();
    assert!(wire.starts_with("GET /openapi.json "), "{wire}");
    assert!(wire.to_ascii_lowercase().contains("authorization: bearer t0k"), "variables are filled in: {wire}");
    assert!(!state.import_dialog_open);
    assert_eq!(state.status_message.as_deref(), Some("Imported 3 requests"));
    let source = state.collections[0].source.clone().expect("the source is remembered");
    assert_eq!((source.url.as_str(), source.format.as_str()), ("http://{{host}}/openapi.json", "OpenAPI spec"));
    assert_eq!(source.etag.as_deref(), Some("\"v1\""));
    let headers: Vec<(&str, &str)> = source.headers.iter().map(|h| (h.key.as_str(), h.value.as_str())).collect();
    assert_eq!(headers, [("Authorization", "Bearer {{token}}")], "as typed, never resolved");
    assert_eq!(source.operations.len(), 2);
    let stored = crate::services::storage::get_collections(&state.db()).unwrap();
    assert_eq!(stored[0].source, Some(source), "and saved with the collection");
    assert!(state.url_import.url.is_empty() && state.url_import.header_value.is_empty());
}

#[test]
fn a_failed_fetch_says_why_and_imports_nothing() {
    let (mut state, _dir) = app("url-import-errors");
    let cases = [
        (http("404 Not Found", "", ""), "The server answered 404 Not Found."),
        (http("200 OK", "Content-Type: application/json\r\n", "<html>Sign in</html>"), "Not a Postman collection"),
    ];
    for (response, error) in cases {
        let server = serve_at_host(&mut state, response);
        import_url(&mut state, "http://{{host}}/spec", "");
        server.join().unwrap();
        let shown = state.url_import.error.clone().unwrap_or_default();
        assert!(shown.starts_with(error), "{shown}");
        assert!(state.import_dialog_open, "the dialog stays up to retry");
        assert!(state.collections.is_empty());
    }
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    import_url(&mut state, &format!("http://{closed}/spec"), "");
    let shown = state.url_import.error.clone().unwrap_or_default();
    assert!(shown.starts_with("Couldn't fetch it."), "{shown}");

    send(&mut state, Message::Request(RequestMsg::Command(CommandMsg::CloseDialog)));
    assert!(state.url_import.error.is_none() && !state.url_import.fetching);
}

#[test]
fn an_unchanged_source_is_up_to_date_and_left_alone() {
    let (mut state, _dir) = app("refresh-304");
    let server = serve_at_host(&mut state, http("200 OK", "ETag: \"v1\"\r\n", V1));
    import_url(&mut state, "http://{{host}}/openapi.json", "");
    server.join().unwrap();
    let id = state.collections[0].id.clone();
    let before = names(&state, &id);

    let server = serve_at_host(&mut state, http("304 Not Modified", "", ""));
    refresh(&mut state, RefreshMsg::Asked(id.clone()));

    let wire = server.join().unwrap();
    assert!(wire.to_ascii_lowercase().contains("if-none-match: \"v1\""), "{wire}");
    assert!(matches!(state.refresh.as_ref().map(|r| &r.phase), Some(RefreshPhase::UpToDate)));
    assert_eq!(names(&state, &id), before);
    refresh(&mut state, RefreshMsg::Closed);
    assert!(state.refresh.is_none());
}

#[test]
fn a_refresh_shows_what_changes_then_replaces_in_place() {
    let (mut state, _dir) = app("refresh-replace");
    let server = serve_at_host(&mut state, http("200 OK", "ETag: \"v1\"\r\n", V1));
    import_url(&mut state, "http://{{host}}/openapi.json", "");
    server.join().unwrap();
    let id = state.collections[0].id.clone();
    let list = state.requests.get_mut(&id).unwrap().iter_mut().find(|r| r.name == "List pets").unwrap();
    list.auth_type = AuthType::Bearer;
    list.bearer_token = "s3cret".into();
    let list = list.clone();
    let create = request(&state, &id, "Add a pet").clone();
    state.tabs.open_request(&list);
    let clean = state.tabs.active_tab().id.clone();
    state.tabs.open_request(&create);
    state.tabs.active_tab_mut().set_url("https://my.unsaved.edit".into());
    state.tabs.active_tab_mut().modified = true;
    let dirty = state.tabs.active_tab().id.clone();

    let server = serve_at_host(&mut state, http("200 OK", "ETag: \"v2\"\r\n", V2));
    refresh(&mut state, RefreshMsg::Asked(id.clone()));
    server.join().unwrap();

    let Some(RefreshPhase::Ready { summary, .. }) = state.refresh.as_ref().map(|r| &r.phase) else {
        panic!("expected a summary, got {:?}", state.refresh.as_ref().map(|r| &r.phase));
    };
    assert_eq!(summary.counts(), "1 added, 2 changed, 1 removed");
    assert_eq!(names(&state, &id), ["Add a pet", "List pets", "Old"], "nothing replaced before the go-ahead");

    refresh(&mut state, RefreshMsg::Confirmed);

    assert!(state.refresh.is_none());
    assert_eq!(names(&state, &id), ["Add a pet", "All the pets", "New"]);
    let listed = request(&state, &id, "All the pets");
    assert_eq!(listed.id, list.id, "matched by operationId");
    assert_eq!((&listed.auth_type, listed.bearer_token.as_str()), (&AuthType::Bearer, "s3cret"), "the local secret stays");
    assert_eq!(request(&state, &id, "Add a pet").id, create.id);
    let tab = |id: &str| state.tabs.tabs.iter().find(|t| t.id == id).unwrap();
    assert_eq!((tab(&clean).title.as_str(), tab(&clean).modified), ("All the pets", false), "a clean tab shows the new version");
    assert_eq!((tab(&dirty).url.as_str(), tab(&dirty).modified), ("https://my.unsaved.edit", true), "unsaved edits stay");
    assert_eq!(state.collections[0].source.as_ref().and_then(|s| s.etag.as_deref()), Some("\"v2\""));
    assert_eq!(state.status_message.as_deref(), Some("Refreshed “Pets”: 1 added, 2 changed, 1 removed"));
    let mut stored: Vec<String> = crate::services::storage::get_requests(&state.db(), &id).unwrap().into_iter().map(|r| r.name).collect();
    stored.sort();
    assert_eq!(stored, ["Add a pet", "All the pets", "New"]);
}
