//! Importing a cURL or HTTPie command into a tab.

use base64::Engine as _;
use iced::Task;
use std::path::PathBuf;

use rustman_core::text::human_size;

use crate::app::AppState;
use crate::consts::{IMPORT_FILE_LIMIT, PASTE_GUARD_LEN, URL_GUARD_LEN};
use crate::domain::request::{BodyType, sync_params_from_url};
use crate::jobs::JobKind;
use crate::message::{CommandMsg, FormMsg, Message, RequestMsg};
use crate::services::curl;
use crate::services::import::{PastedCommand, classify_pasted_command, httpie};
use crate::state::tabs::{Keeps, RequestTabState};

use super::form::{guess_mime, read_upload};
use super::rows::show_rows_in_bulk_editors;

pub(super) fn handle(state: &mut AppState, msg: CommandMsg) -> Task<Message> {
    match msg {
        CommandMsg::Curl(cmd) => import_command(state, cmd, curl::parse),
        CommandMsg::Httpie(cmd) => import_command(state, cmd, httpie::parse),
        CommandMsg::Parsed { tab_id, parsed, cmd_len } => {
            let Some(target) = state.tabs.get_mut(&tab_id) else {
                return stop(state, "The tab was closed before the command finished importing.");
            };
            let (status, reads) = import_into(target, parsed, cmd_len);
            let _ = stop(state, status);
            reads
        }
        CommandMsg::Failed(reason) => stop(state, format!("Couldn't import the command: {reason}.")),
        CommandMsg::TooLargeForUrl(len) => {
            state.status_message = Some(format!(
                "Dropped {} of text: not a curl/HTTPie command, and too large for the URL bar. Use Import for huge commands.",
                human_size(len),
            ));
            Task::none()
        }
        CommandMsg::OpenDialog => {
            state.import_dialog_open = true;
            Task::none()
        }
        CommandMsg::CloseDialog => {
            state.import_dialog_open = false;
            state.url_import.stop();
            Task::none()
        }
        CommandMsg::FromClipboard => {
            let tab_id = start(state, "Reading clipboard…");
            iced::clipboard::read().map(move |text| {
                Message::Request(RequestMsg::Command(CommandMsg::ClipboardText { tab_id: tab_id.clone(), text }))
            })
        }
        CommandMsg::ClipboardText { tab_id, text: Some(text) } => import_pasted_text(state, tab_id, text),
        CommandMsg::ClipboardText { text: None, .. } => stop(state, "Clipboard is empty."),
        CommandMsg::FromFile => {
            let tab_id = start(state, "Choose a file holding the command…");
            Task::perform(pick_command_file(), move |file| {
                Message::Request(RequestMsg::Command(CommandMsg::FileReady { tab_id, file }))
            })
        }
        CommandMsg::FileReady { file: None, .. } => {
            state.importing = false;
            state.status_message = None;
            Task::none()
        }
        CommandMsg::FileReady { file: Some((_, Err(reason))), .. } => stop(state, reason),
        CommandMsg::FileReady { tab_id, file: Some((name, Ok(bytes))) } => match String::from_utf8(bytes) {
            Ok(mut text) => {
                // A byte order mark, as Windows editors write, would hide
                // the program name.
                if text.starts_with('\u{feff}') {
                    text.drain(..'\u{feff}'.len_utf8());
                }
                import_pasted_text(state, tab_id, text)
            }
            Err(_) => stop(state, format!("{name} is not valid text — nothing imported.")),
        },
    }
}

/// Starts an import from the dialog, for the active tab.
fn start(state: &mut AppState, status: &str) -> String {
    state.import_dialog_open = false;
    state.importing = true;
    state.status_message = Some(status.to_owned());
    state.tabs.active_tab().id.clone()
}

fn stop(state: &mut AppState, status: impl Into<String>) -> Task<Message> {
    state.importing = false;
    state.status_message = Some(status.into());
    Task::none()
}

async fn pick_command_file() -> Option<(String, Result<Vec<u8>, String>)> {
    let file = rfd::AsyncFileDialog::new()
        .set_title(crate::i18n::tr("Import cURL / HTTPie Command"))
        .pick_file()
        .await?;
    let name = file.file_name();
    let bytes = crate::services::files::read_capped(file.path(), IMPORT_FILE_LIMIT)
        .await
        .map_err(|e| e.describe(&name, IMPORT_FILE_LIMIT));
    Some((name, bytes))
}

/// Pasted commands above this size parse on the blocking pool, so a huge
/// paste never adds parsing time to iced's own input shaping.
const ASYNC_IMPORT_LEN: usize = 256 * 1024;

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
        Ok(parsed) => RequestMsg::Command(CommandMsg::Parsed { tab_id, parsed, cmd_len }),
        Err(e) => RequestMsg::Command(CommandMsg::Failed(e.to_string())),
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

/// One read per file a command attaches, each landing through
/// `FormFieldFilePicked`.
fn read_uploads(tab_id: &str, uploads: Vec<PendingUpload>) -> Task<Message> {
    Task::batch(uploads.into_iter().map(|PendingUpload { field_id, written, path }| {
        let tab_id = tab_id.to_owned();
        Task::perform(async move { read_upload(&path).await }, move |file| {
            Message::Request(RequestMsg::Form(FormMsg::FilePicked {
                tab_id,
                field_id,
                pasted_path: Some(written),
                file,
            }))
        })
    }))
}

/// Whether a paste skips the URL bar: commands go to the importer with their
/// newlines intact, and anything huge is too big for a single-line input.
pub(super) fn paste_bypasses_url_bar(text: &str) -> bool {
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
pub(super) struct Applied {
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
pub(super) fn apply_parsed_command(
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
        let is_json = content_type.as_deref().is_some_and(|ct| ct.contains("json"))
            || rustman_core::text::is_json_document(&body);
        let (body_type, syntax) = if is_json { (BodyType::Json, "json") } else { (BodyType::Text, "txt") };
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

fn expand_home(path: &str) -> PathBuf {
    match path.strip_prefix("~/").zip(dirs::home_dir()) {
        Some((rest, home)) => home.join(rest),
        None => PathBuf::from(path),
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
mod command_import_tests {
    use super::*;
    use super::super::handle;
    use std::sync::Arc;
    use crate::message::PickedFile;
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

        let _ = handle(&mut state, RequestMsg::Command(CommandMsg::Curl("curl https://new.io -F a=b".into())));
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
        let _ = handle(&mut state, RequestMsg::Command(CommandMsg::Httpie("http POST example.org a=1".into())));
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
            RequestMsg::Command(CommandMsg::Parsed { tab_id: background.clone(), parsed: curl::parse(cmd), cmd_len: cmd.len() }),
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
            RequestMsg::Command(CommandMsg::Parsed { tab_id, parsed: curl::parse(&big), cmd_len: big.len() }),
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
            RequestMsg::Form(FormMsg::FilePicked { tab_id, field_id: upload.field_id, pasted_path: Some(upload.written), file }),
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
            RequestMsg::Form(FormMsg::FilePicked { tab_id, field_id: upload.field_id, pasted_path: Some(upload.written), file }),
        );

        let status = state.status_message.unwrap_or_default();
        assert!(status.starts_with("Field a:") && status.contains("isn't a regular file"), "{status}");
        assert!(state.tabs.active_tab().form_fields[0].file_data.is_none());
    }

    #[test]
    fn a_picked_file_lands_in_its_row_after_rows_move() {
        let (_dir, mut state) = app();
        let _ = handle(&mut state, RequestMsg::Form(FormMsg::Added));
        let _ = handle(&mut state, RequestMsg::Form(FormMsg::Added));
        let tab = state.tabs.active_tab();
        let (tab_id, first, second) = (tab.id.clone(), tab.form_fields[0].id.clone(), tab.form_fields[1].id.clone());
        let _ = handle(&mut state, RequestMsg::Form(FormMsg::Removed(first)));

        let file = Ok(PickedFile { name: "notes.txt".into(), base64: STANDARD.encode(b"hi") });
        let _ = handle(
            &mut state,
            RequestMsg::Form(FormMsg::FilePicked { tab_id, field_id: second.clone(), pasted_path: None, file }),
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
        let RequestMsg::Command(CommandMsg::Failed(reason)) = failed else {
            panic!("expected a failure, got {failed:?}");
        };

        let (_dir, mut state) = app();
        state.importing = true;
        let _ = handle(&mut state, RequestMsg::Command(CommandMsg::Failed(reason)));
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
        let task = handle(&mut state, RequestMsg::Command(CommandMsg::FileReady { tab_id, file: Some(("cmd.txt".into(), Ok(bytes))) }));
        crate::app::settle(&mut state, task);
        assert_eq!(state.tabs.active_tab().url, "https://bom.example/a", "{:?}", state.status_message);
    }
}
