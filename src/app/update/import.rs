mod clash;
mod merge;
mod refresh;
#[cfg(test)]
mod source_tests;
mod url;

use std::fmt::Write as _;

use iced::Task;
use rustman_core::run::SendOptions;
use rustman_core::store::Change;
use tokio_util::sync::CancellationToken;

use crate::app::AppState;
use crate::message::{AppMsg, ImportMsg, Message, RequestMsg};
use crate::services::http::ReqwestTransport;
use crate::services::import::ImportOutcome;
use crate::services::source::{self, Fetch, Fetched};

pub(super) fn handle(state: &mut AppState, msg: ImportMsg) -> Task<Message> {
    match msg {
        ImportMsg::ImportCollectionFile => {
            state.import_dialog_open = false;
            pick_collection_file()
        }

        ImportMsg::ImportEnvironmentFile => pick_environment_file(),

        ImportMsg::ImportCollectionFolder => {
            state.import_dialog_open = false;
            pick_bruno_folder()
        }

        ImportMsg::OpenExportDialog(col_id) => {
            state.export_dialog_collection = Some(col_id);
            state.sidebar.export_include_secrets = false;
            state.sidebar.context_menu = None;
            Task::none()
        }

        ImportMsg::ExportIncludeSecretsToggled => {
            state.sidebar.export_include_secrets = !state.sidebar.export_include_secrets;
            Task::none()
        }

        ImportMsg::CloseExportDialog => {
            state.export_dialog_collection = None;
            Task::none()
        }

        ImportMsg::ExportCollectionJson(col_id) => export_collection(state, &col_id, Format::Rustman),
        ImportMsg::ExportCollection(col_id) => export_collection(state, &col_id, Format::Postman),

        ImportMsg::ExportAllCollections => {
            let all: Vec<crate::domain::group::ImportedCollection> = state
                .collections
                .iter()
                .map(|c| crate::app::tree::collection_from_state(state, c))
                .collect();
            if all.is_empty() {
                state.status_message = Some("Nothing to export — no collections yet".to_owned());
                return Task::none();
            }
            let json = crate::services::import::native_export_all(
                &all,
                crate::services::import::ExportOptions::default(),
            );
            let file_name = "rustman-collections.json".to_owned();
            save_json(file_name, "Export All Collections", json)
        }

        ImportMsg::SampleRequested => Task::batch([
            Task::done(Message::Request(RequestMsg::UrlChanged(crate::ui::start::SAMPLE_URL.to_owned()))),
            Task::done(Message::Request(RequestMsg::Send)),
        ]),

        ImportMsg::CollectionsImported(outcome) => {
            add(state, outcome);
            Task::none()
        }

        ImportMsg::ClashResolved(choice) => {
            clash::resolve(state, choice);
            Task::none()
        }

        ImportMsg::ExportDone(path) => {
            state.status_message = Some(format!("Exported to {path}"));
            Task::none()
        }

        ImportMsg::ExportFailed(e) => {
            state.status_message = Some(format!("Export failed: {e}"));
            Task::none()
        }

        ImportMsg::Error(e) => {
            state.status_message = Some(format!("Import error: {e}"));
            Task::none()
        }

        ImportMsg::Url(msg) => url::handle(state, msg),
        ImportMsg::Refresh(msg) => refresh::handle(state, msg),
    }
}

fn add(state: &mut AppState, outcome: ImportOutcome) {
    outcome.log_warnings();
    let mut env_added = 0usize;
    let mut env_skipped = 0usize;
    for mut env in outcome.environments {
        if state.environments.iter().any(|e| e.name == env.name) {
            env_skipped += 1;
            continue;
        }
        env.is_active = state.environments.is_empty();
        state.write(vec![Change::PutEnvironment(env.clone())]);
        state.environments.push(env);
        env_added += 1;
    }
    if outcome.collections.is_empty() {
        state.status_message = Some(environment_import_summary(env_added, env_skipped, &outcome.warnings));
        return;
    }
    clash::add(state, outcome.collections, 0, outcome.warnings);
}

/// Fetches `what` off the UI thread with the app's HTTP client, so its TLS
/// settings and timeout apply, `{{variables}}` from the active environment
/// and bodies capped like imported files. `done` wraps the outcome unless
/// `cancel` fires first.
fn fetch_source(
    state: &AppState,
    what: Fetch,
    cancel: CancellationToken,
    done: impl FnOnce(Result<Fetched, String>) -> Message + Send + 'static,
) -> Task<Message> {
    let client = match state.http() {
        Ok(client) => client.clone(),
        Err(e) => return Task::done(done(Err(format!("Couldn't set up the HTTP client: {e}")))),
    };
    let transport = ReqwestTransport::new(client);
    let env = state.active_env().cloned();
    let options = SendOptions {
        timeout: state.request_timeout(),
        body_limit: crate::consts::IMPORT_FILE_LIMIT,
    };
    Task::perform(
        async move {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => None,
                outcome = source::fetch(&transport, what, env.as_ref(), &options) => Some(outcome),
            }
        },
        move |outcome| outcome.map_or(Message::App(AppMsg::Noop), done),
    )
}

#[derive(Debug, Clone, Copy)]
enum Format {
    Postman,
    Rustman,
}

/// Closes the Export dialog and saves the collection in `format`, with
/// secrets only when the dialog's switch was on.
fn export_collection(state: &mut AppState, col_id: &str, format: Format) -> Task<Message> {
    state.export_dialog_collection = None;
    let Some((name, json)) = exported(state, col_id, format) else { return Task::none() };
    match format {
        Format::Postman => save_json(format!("{name}.postman_collection.json"), "Export Postman Collection", json),
        Format::Rustman => save_json(format!("{name}.rustman.json"), "Export Rustman Collection", json),
    }
}

/// The collection's name and its export as JSON.
fn exported(state: &AppState, col_id: &str, format: Format) -> Option<(String, String)> {
    let collection = state.collections.iter().find(|c| c.id == col_id)?;
    let imported = crate::app::tree::collection_from_state(state, collection);
    let options = crate::services::import::ExportOptions {
        include_secrets: state.sidebar.export_include_secrets,
    };
    let json = match format {
        Format::Postman => crate::services::import::postman::export(&imported, options),
        Format::Rustman => crate::services::import::native_export(&imported, options),
    };
    Some((collection.name.clone(), json))
}

fn pick_environment_file() -> Task<Message> {
    Task::perform(
        async {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("Postman or Bruno environment", &["json", "bru"])
                .set_title("Import environment (Postman or Bruno)")
                .pick_file()
                .await?;
            let name = file.file_name();
            let limit = crate::consts::IMPORT_FILE_LIMIT;
            Some(match crate::services::files::read_capped(file.path(), limit).await {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    tokio::task::spawn_blocking(move || {
                        crate::services::import::import_environment(&text, Some(&name))
                    })
                    .await
                    .unwrap_or_else(|e| Err(format!("Import task failed: {e}")))
                }
                Err(e) => Err(e.describe(&name, limit)),
            })
        },
        |outcome| match outcome {
            Some(Ok(outcome)) => Message::Import(ImportMsg::CollectionsImported(outcome)),
            Some(Err(e)) => Message::Import(ImportMsg::Error(e)),
            None => Message::App(AppMsg::Noop),
        },
    )
}

fn pick_collection_file() -> Task<Message> {
    Task::perform(
        async {
            let file = rfd::AsyncFileDialog::new()
                .add_filter("JSON | YAML | Bruno", &["json", "yml", "yaml", "bru"])
                .set_title("Import a collection (Postman, Bruno, OpenAPI, HTTPie or Rustman)")
                .pick_file()
                .await?;
            let limit = crate::consts::IMPORT_FILE_LIMIT;
            Some(match crate::services::files::read_capped(file.path(), limit).await {
                Ok(bytes) => {
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    tokio::task::spawn_blocking(move || crate::services::import::import_collection(&text))
                        .await
                        .unwrap_or_else(|e| Err(format!("Import task failed: {e}")))
                }
                Err(e) => Err(e.describe(&file.file_name(), limit)),
            })
        },
        |outcome| match outcome {
            Some(Ok(outcome)) => Message::Import(ImportMsg::CollectionsImported(outcome)),
            Some(Err(e)) => Message::Import(ImportMsg::Error(e)),
            None => Message::App(AppMsg::Noop),
        },
    )
}

fn pick_bruno_folder() -> Task<Message> {
    Task::perform(
        async {
            let folder = rfd::AsyncFileDialog::new()
                .set_title("Import Bruno project folder")
                .pick_folder()
                .await?;
            let path = folder.path().to_path_buf();
            let outcome = tokio::task::spawn_blocking(move || crate::services::import::import_bruno_dir(&path))
                .await
                .unwrap_or_else(|e| Err(format!("Bruno import task failed: {e}")));
            Some(outcome)
        },
        |outcome| match outcome {
            Some(Ok(outcome)) => Message::Import(ImportMsg::CollectionsImported(outcome)),
            Some(Err(e)) => Message::Import(ImportMsg::Error(e)),
            None => Message::App(AppMsg::Noop),
        },
    )
}

/// Warnings listed in the import summary; the rest are counted.
const WARNINGS_LISTED: usize = 3;

/// "Imported environment Development" or why nothing was added.
fn environment_import_summary(added: usize, skipped: usize, warnings: &[String]) -> String {
    let mut summary = match (added, skipped) {
        (0, 0) => "No variables in that file".to_owned(),
        (0, 1) => "Environment not imported — one with the same name already exists".to_owned(),
        (0, _) => format!("Environment not imported — {skipped} with the same name already exist"),
        (1, _) => "Imported environment".to_owned(),
        (n, _) => format!("Imported {n} environments"),
    };
    if warnings.is_empty() {
        return summary;
    }
    let s = if warnings.len() == 1 { "" } else { "s" };
    let _ = write!(summary, " · {} warning{s}: ", warnings.len());
    summary.push_str(&rustman_core::text::listed(warnings, WARNINGS_LISTED));
    summary
}

/// "Imported 12 requests · 2 warnings: …", naming what didn't carry over.
fn import_summary(requests: usize, warnings: &[String]) -> String {
    let mut summary = format!("Imported {requests} request{}", if requests == 1 { "" } else { "s" });
    if warnings.is_empty() {
        return summary;
    }
    let s = if warnings.len() == 1 { "" } else { "s" };
    let _ = write!(summary, " · {} warning{s}: ", warnings.len());
    summary.push_str(&rustman_core::text::listed(warnings, WARNINGS_LISTED));
    summary
}

/// Ask where to save `json`, write it, and report the outcome. Cancelling
/// the dialog is silent; a failed write is reported, never shown as success.
fn save_json(file_name: String, title: &'static str, json: String) -> Task<Message> {
    Task::perform(
        async move {
            let file = rfd::AsyncFileDialog::new()
                .set_file_name(&file_name)
                .add_filter("JSON", &["json"])
                .set_title(title)
                .save_file()
                .await?;
            let path = file.path().to_path_buf();
            let written = tokio::task::spawn_blocking({
                let path = path.clone();
                move || write_atomically(&path, json.as_bytes())
            })
            .await
            .map_err(std::io::Error::other)
            .and_then(|r| r);
            Some(
                written
                    .map(|()| path.display().to_string())
                    .map_err(|e| format!("{}: {e}", path.display())),
            )
        },
        |outcome| match outcome {
            Some(Ok(path)) => Message::Import(ImportMsg::ExportDone(path)),
            Some(Err(e)) => Message::Import(ImportMsg::ExportFailed(e)),
            None => Message::App(AppMsg::Noop),
        },
    )
}

/// Writes beside `path`, then renames over it, so a failed write never
/// destroys the file being replaced. Owner-only permissions keep an export
/// that includes secrets out of other users' reach.
fn write_atomically(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    let result = (|| {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        // A leftover from a killed export is replaced without following a
        // symlink someone may have left at the temp path.
        let mut file = match options.open(&tmp) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = std::fs::remove_file(&tmp);
                options.open(&tmp)?
            }
            other => other?,
        };
        file.write_all(bytes)?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        // Best effort: the write error is the one worth reporting.
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{environment_import_summary, import_summary, write_atomically};
    use crate::services::import::ImportOutcome;
    use crate::test_support::TempDir;

    #[test]
    fn the_environment_import_summary_describes_what_happened() {
        assert_eq!(environment_import_summary(1, 0, &[]), "Imported environment");
        assert_eq!(environment_import_summary(2, 0, &[]), "Imported 2 environments");
        assert_eq!(
            environment_import_summary(0, 1, &[]),
            "Environment not imported — one with the same name already exists"
        );
        assert_eq!(environment_import_summary(0, 0, &[]), "No variables in that file");
        assert!(
            environment_import_summary(1, 0, &["secret omitted".into()])
                .contains("1 warning")
        );
    }

    #[test]
    fn the_import_summary_names_what_did_not_carry_over() {
        let clean: ImportOutcome = vec![crate::test_support::sample_collection()].into();
        let requests = clean.collections[0].all_requests().len();
        assert_eq!(import_summary(requests, &[]), format!("Imported {requests} requests"));
        let warnings = ["PROPFIND imported as GET".to_owned(), "Digest auth isn't supported".to_owned()];
        assert_eq!(
            import_summary(requests, &warnings),
            format!("Imported {requests} requests · 2 warnings: PROPFIND imported as GET; Digest auth isn't supported")
        );
        let many: Vec<String> = (1..=5).map(|i| format!("w{i}")).collect();
        assert!(import_summary(requests, &many).ends_with("w1; w2; w3; and 2 more"));
    }

    #[test]
    fn secrets_leave_with_an_export_only_when_the_switch_is_on() {
        let dir = TempDir::new("export-secrets");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let mut collection = crate::test_support::sample_collection();
        collection.requests[0].auth_type = crate::domain::request::AuthType::Bearer;
        collection.requests[0].bearer_token = "s3cret-token".into();
        let id = collection.collection.id.clone();
        crate::app::tree::insert_collection(&mut state, collection);
        let send = |state: &mut crate::app::AppState, msg| {
            let _ = crate::app::update::update(state, crate::message::Message::Import(msg));
        };
        send(&mut state, super::ImportMsg::OpenExportDialog(id.clone()));
        for format in [super::Format::Postman, super::Format::Rustman] {
            assert!(!super::exported(&state, &id, format).unwrap().1.contains("s3cret-token"), "{format:?} strips by default");
        }
        send(&mut state, super::ImportMsg::ExportIncludeSecretsToggled);
        for format in [super::Format::Postman, super::Format::Rustman] {
            assert!(super::exported(&state, &id, format).unwrap().1.contains("s3cret-token"), "{format:?} keeps them when asked");
        }
        send(&mut state, super::ImportMsg::OpenExportDialog(id));
        assert!(!state.sidebar.export_include_secrets, "every export starts with secrets left out");
    }

    #[test]
    fn the_sample_request_fills_in_the_url_then_sends() {
        let dir = TempDir::new("start-card");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let sample = crate::app::update::update(&mut state, crate::message::Message::Import(super::ImportMsg::SampleRequested));
        assert_eq!(sample.units(), 2);
    }

    #[test]
    fn importing_a_postman_file_reports_its_warnings() {
        let postman = r#"{"info":{"name":"Dav","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
            "item":[{"name":"Find","request":{"method":"PROPFIND","url":"https://dav.example/files"}}]}"#;
        let outcome = crate::services::import::import_collection(postman).expect("valid Postman file");
        assert!(!outcome.warnings.is_empty(), "PROPFIND has no Rustman method");
        let dir = TempDir::new("postman-warnings");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let _ = crate::app::update::update(&mut state, crate::message::Message::Import(super::ImportMsg::CollectionsImported(outcome)));
        assert!(state.status_message.as_deref().is_some_and(|m| m.contains("1 warning")));
    }

    #[test]
    fn a_postman_environment_file_imports_from_the_environments_panel() {
        let postman_env = r#"{"name":"Staging","values":[{"key":"host","value":"https://staging.example"}]}"#;
        let outcome = crate::services::import::import_environment(postman_env, None).expect("valid Postman environment");
        let dir = TempDir::new("postman-env-file");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let _ = crate::app::update::update(
            &mut state,
            crate::message::Message::Import(super::ImportMsg::CollectionsImported(outcome)),
        );
        assert_eq!(state.environments.len(), 1);
        assert_eq!(state.environments[0].name, "Staging");
        assert!(state.status_message.as_deref().is_some_and(|m| m.contains("Imported environment")));
    }

    #[test]
    fn importing_an_environment_with_a_duplicate_name_is_skipped() {
        let bru = "vars {\n  api: https://api.example.com\n}\n";
        let outcome =
            crate::services::import::import_environment(bru, Some("Staging.bru")).expect("valid Bruno environment");
        let dir = TempDir::new("env-duplicate-name");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let import = |state: &mut crate::app::AppState, outcome: ImportOutcome| {
            let _ = crate::app::update::update(
                state,
                crate::message::Message::Import(super::ImportMsg::CollectionsImported(outcome)),
            );
        };
        import(&mut state, outcome.clone());
        assert_eq!(state.environments.len(), 1);
        import(&mut state, outcome);
        assert_eq!(state.environments.len(), 1);
        assert!(state.status_message.as_deref().is_some_and(|m| m.contains("same name already exists")));
    }

    #[test]
    fn a_postman_file_s_variables_arrive_as_an_environment_once() {
        let postman = r#"{"info":{"name":"Shop","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
            "variable":[{"key":"base","value":"https://shop.example"}],
            "item":[{"name":"List","request":{"method":"GET","url":"{{base}}/items"}}]}"#;
        let dir = TempDir::new("postman-variables");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        for _ in 0..2 {
            let outcome = crate::services::import::import_collection(postman).expect("valid Postman file");
            let _ = crate::app::update::update(&mut state, crate::message::Message::Import(super::ImportMsg::CollectionsImported(outcome)));
        }
        let [env] = state.environments.as_slice() else { panic!("{:?}", state.environments) };
        assert_eq!((env.name.as_str(), env.is_active), ("Shop", true), "the only environment is the active one");
        assert_eq!(env.variables.get("base").map(String::as_str), Some("https://shop.example"));
        let _ = state.db();
        let reloaded = crate::app::boot::load(dir.path().to_path_buf());
        assert_eq!(reloaded.environments.len(), 1, "saved, and not added twice");
        assert!(reloaded.environments[0].is_active);
    }

    #[test]
    fn an_export_replaces_the_file_whole() {
        let dir = TempDir::new("export");
        let path = dir.path().join("out.json");
        std::fs::write(&path, b"old").unwrap();
        write_atomically(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert!(!dir.path().join("out.json.tmp").exists());
    }

    #[test]
    fn importing_a_bruno_project_dir_adds_collection_and_environment() {
        let proj = TempDir::new("bruno-gui-proj");
        std::fs::write(
            proj.path().join("bruno.json"),
            r#"{"version":"1","name":"Acme Bruno","type":"collection"}"#,
        )
        .unwrap();
        std::fs::write(
            proj.path().join("ping.bru"),
            "meta {\n  name: Ping\n  type: http\n  seq: 1\n}\n\nget {\n  url: {{base}}/ping\n}\n",
        )
        .unwrap();
        let envs = proj.path().join("environments");
        std::fs::create_dir(&envs).unwrap();
        std::fs::write(envs.join("Local.bru"), "vars {\n  base: http://localhost:8080\n}\n").unwrap();

        let outcome = crate::services::import::import_bruno_dir(proj.path()).expect("valid Bruno dir");
        let dir = TempDir::new("bruno-gui-state");
        let mut state = crate::app::boot::load(dir.path().to_path_buf());
        let _ = crate::app::update::update(
            &mut state,
            crate::message::Message::Import(super::ImportMsg::CollectionsImported(outcome)),
        );
        assert_eq!(state.collections.len(), 1);
        assert_eq!(state.collections[0].name, "Acme Bruno");
        assert_eq!(state.environments.len(), 1);
        assert_eq!(state.environments[0].name, "Local");
        assert_eq!(
            state.environments[0].variables.get("base").map(String::as_str),
            Some("http://localhost:8080")
        );
        assert!(
            state.status_message.as_deref().is_some_and(|m| m.contains("Imported 1 request")),
            "{:?}",
            state.status_message
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_export_is_not_world_readable_and_does_not_follow_a_temp_symlink() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("export-mode");
        let path = dir.path().join("out.json");
        let victim = dir.path().join("victim");
        std::fs::write(&victim, b"untouched").unwrap();
        std::os::unix::fs::symlink(&victim, dir.path().join("out.json.tmp")).unwrap();
        write_atomically(&path, b"secret").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"secret");
        assert_eq!(std::fs::read(&victim).unwrap(), b"untouched");
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
            0
        );
    }

    #[test]
    fn a_failed_export_leaves_the_target_alone() {
        let dir = TempDir::new("export-fail");
        let target = dir.path().join("taken");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("keep"), b"data").unwrap();
        assert!(write_atomically(&target, b"new").is_err(), "a file can't replace a directory");
        assert_eq!(std::fs::read(target.join("keep")).unwrap(), b"data");
        assert!(!dir.path().join("taken.tmp").exists(), "the temp file is cleaned up");
    }
}
