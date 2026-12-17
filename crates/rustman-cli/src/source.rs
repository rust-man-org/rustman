use std::path::{Path, PathBuf};

use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::group::ImportedCollection;
use rustman_core::domain::model::Scripts;
use rustman_core::store::{SessionStore, Workspace, WorkspaceStore};
use rustman_formats::import::{ImportOutcome, import_bruno_dir, import_collection};
use rustman_store::SqliteStore;
use serde::Deserialize;

use crate::args::RunOptions;

/// The collections to run and the environment to run them with.
pub(crate) struct Loaded {
    pub(crate) collections: Vec<ImportedCollection>,
    /// The app's global scripts, for a collection saved in the app.
    pub(crate) global: Scripts,
    /// The `--env` environment, or an empty one, with the `--var`s set and
    /// a source's own variables, like a Postman or Bruno collection's, under
    /// both. It lives for the whole run, so what one request's scripts set,
    /// the next one reads.
    pub(crate) env: AppEnvironment,
}

pub(crate) fn load(options: &RunOptions) -> Result<Loaded, String> {
    let path = Path::new(&options.source);
    let from_path = path.is_file() || path.is_dir();
    let saved = if from_path && options.env.is_none() {
        None
    } else {
        Some(saved_data(&data_dir(options))?)
    };
    let workspace = saved.as_ref().map(|(ws, _)| ws);
    let (outcome, global) = match &saved {
        Some((ws, global)) if !from_path => (
            vec![saved_collection(ws, &options.source)?].into(),
            global.clone(),
        ),
        _ => (imported(path)?, Scripts::default()),
    };
    let mut env = match (&options.env, workspace) {
        (Some(name), Some(ws)) => saved_env(ws, name)?,
        _ => AppEnvironment {
            id: "rustman-cli".to_owned(),
            name: "rustman-cli".to_owned(),
            variables: Default::default(),
            is_active: true,
        },
    };
    for (key, value) in outcome.environments.into_iter().flat_map(|e| e.variables) {
        env.variables.entry(key).or_insert(value);
    }
    env.variables.extend(options.vars.iter().cloned());
    Ok(Loaded {
        collections: outcome.collections,
        global,
        env,
    })
}

fn data_dir(options: &RunOptions) -> PathBuf {
    options.data_dir.clone().unwrap_or_else(|| {
        dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("rustman")
    })
}

/// The app's saved workspace and global scripts. A directory without the
/// app's database is an error rather than a new, empty one.
fn saved_data(data_dir: &Path) -> Result<(Workspace, Scripts), String> {
    /// The session fields that hold the global scripts.
    #[derive(Deserialize)]
    struct Session {
        #[serde(default)]
        global_pre_request_script: String,
        #[serde(default)]
        global_test_script: String,
    }
    if !data_dir.join("rustman.db").is_file() {
        return Err(format!(
            "no saved Rustman data in {}; pass --data-dir, a collection file, or a Bruno directory",
            data_dir.display()
        ));
    }
    let store = SqliteStore::open(data_dir).map_err(|e| e.to_string())?;
    let workspace = store.load_workspace().map_err(|e| e.to_string())?;
    let global = match store.load_session::<Session>() {
        Ok(Some(session)) => Scripts {
            pre_request: session.global_pre_request_script,
            test: session.global_test_script,
        },
        Ok(None) => Scripts::default(),
        Err(e) => {
            eprintln!("rustman-cli: running without the app's global scripts: {e}");
            Scripts::default()
        }
    };
    Ok((workspace, global))
}

fn saved_collection(ws: &Workspace, name: &str) -> Result<ImportedCollection, String> {
    let collection = unique(&ws.collections, name, |c| (&c.id, &c.name), "collection")?;
    let requests: Vec<_> = ws
        .requests
        .iter()
        .filter(|r| r.collection_id == collection.id)
        .cloned()
        .collect();
    Ok(ImportedCollection::from_parts(
        collection.clone(),
        &ws.groups,
        &requests,
    ))
}

fn saved_env(ws: &Workspace, name: &str) -> Result<AppEnvironment, String> {
    unique(&ws.environments, name, |e| (&e.id, &e.name), "environment").cloned()
}

/// The one item whose id or name is `wanted`.
fn unique<'a, T>(
    items: &'a [T],
    wanted: &str,
    id_and_name: impl Fn(&T) -> (&String, &String),
    what: &str,
) -> Result<&'a T, String> {
    let mut matches = items.iter().filter(|item| {
        let (id, name) = id_and_name(item);
        id == wanted || name == wanted
    });
    match (matches.next(), matches.next()) {
        (Some(item), None) => Ok(item),
        (None, _) => Err(format!("no saved {what} is called '{wanted}'")),
        (Some(_), Some(_)) => Err(format!(
            "more than one saved {what} is called '{wanted}'; use its id"
        )),
    }
}

fn imported(path: &Path) -> Result<ImportOutcome, String> {
    let outcome = if path.is_dir() {
        import_bruno_dir(path)?
    } else {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        import_collection(&text)?
    };
    for warning in &outcome.warnings {
        eprintln!("rustman-cli: {}: {warning}", path.display());
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use rustman_testkit::TempDir;

    use super::*;

    fn options_for(source: &Path) -> RunOptions {
        RunOptions {
            source: source.to_string_lossy().into_owned(),
            request: None,
            env: None,
            vars: Vec::new(),
            timeout: Duration::from_secs(30),
            insecure: false,
            scripts: true,
            json: false,
            data_dir: None,
        }
    }

    #[test]
    fn load_classic_bruno_directory() {
        let dir = TempDir::new("cli-source-bruno-classic");
        std::fs::write(
            dir.path().join("bruno.json"),
            r#"{"version":"1","name":"Demo Bruno","type":"collection"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("collection.bru"),
            "vars:pre-request {\n  base: https://example.test\n}\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("ping.bru"),
            "meta {\n  name: Ping\n  type: http\n  seq: 1\n}\n\nget {\n  url: {{base}}/ping\n}\n",
        )
        .unwrap();

        let loaded = load(&options_for(dir.path())).unwrap();
        assert_eq!(loaded.collections.len(), 1);
        assert_eq!(loaded.collections[0].collection.name, "Demo Bruno");
        let requests = loaded.collections[0].all_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].name, "Ping");
        assert_eq!(requests[0].url, "{{base}}/ping");
        assert_eq!(
            loaded.env.variables.get("base").map(String::as_str),
            Some("https://example.test")
        );
    }

    #[test]
    fn load_opencollection_bruno_directory() {
        let dir = TempDir::new("cli-source-bruno-oc");
        std::fs::write(
            dir.path().join("opencollection.yml"),
            "opencollection: 1.0.0\ninfo:\n  name: OpenCollection Demo\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("health.yml"),
            "info:\n  name: Health\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: https://example.test/health\n",
        )
        .unwrap();

        let loaded = load(&options_for(dir.path())).unwrap();
        assert_eq!(loaded.collections.len(), 1);
        assert_eq!(loaded.collections[0].collection.name, "OpenCollection Demo");
        let requests = loaded.collections[0].all_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].name, "Health");
        assert_eq!(requests[0].url, "https://example.test/health");
    }

    #[test]
    fn load_empty_or_non_bruno_directory_returns_clear_error() {
        let empty = TempDir::new("cli-source-empty-dir");
        let err = load(&options_for(empty.path()))
            .err()
            .expect("empty dir should fail");
        assert!(
            err.contains("Bruno"),
            "expected error mentioning Bruno, got: {err}"
        );

        let non_bruno = TempDir::new("cli-source-non-bruno-dir");
        std::fs::write(non_bruno.path().join("notes.json"), r#"{"hello":"world"}"#).unwrap();
        let err = load(&options_for(non_bruno.path()))
            .err()
            .expect("non-Bruno dir should fail");
        assert!(
            err.contains("Not a Bruno project"),
            "expected clear non-Bruno error, got: {err}"
        );
    }
}
