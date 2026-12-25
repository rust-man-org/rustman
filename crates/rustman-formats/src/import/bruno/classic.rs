//! Classic Bruno `.bru` project importer (`bruno.json` + `collection.bru` +
//! `folder.bru` + request `*.bru` + `environments/*.bru`).

use serde::Deserialize;

use rustman_core::domain::environment::AppEnvironment;

use super::bru::{parse_bru, parse_env_bru};
use super::model::{
    BrunoAuth, BrunoCollection, TreeBuilder, file_stem, is_ignored_path, normalize_path,
};
use super::{BrunoFile, ImportOutcome};

#[derive(Deserialize, Default)]
struct BrunoManifest {
    #[serde(default)]
    name: String,
    #[serde(default)]
    ignore: Vec<String>,
}

/// Imports a classic `.bru` collection from in-memory files.
pub(super) fn import_classic(
    files: &[(String, &BrunoFile)],
    manifest_content: &str,
) -> Result<ImportOutcome, String> {
    let manifest_clean = manifest_content
        .strip_prefix('\u{feff}')
        .unwrap_or(manifest_content);
    let manifest: BrunoManifest = serde_json::from_str(manifest_clean)
        .map_err(|e| format!("Invalid bruno.json manifest: {e}"))?;

    let mut col = BrunoCollection {
        name: manifest.name,
        auth: BrunoAuth::None,
        ..BrunoCollection::default()
    };
    let mut tree = TreeBuilder::default();

    for (rel_path, file) in files {
        let rel = rel_path.as_str();
        if rel == "bruno.json" || is_ignored_path(rel, &manifest.ignore) {
            continue;
        }
        if !has_bru_extension(rel) {
            continue;
        }

        if rel == "collection.bru" {
            apply_collection_bru(&mut col, &file.content);
        } else if let Some(env_subpath) = rel.strip_prefix("environments/") {
            if !env_subpath.contains('/') {
                let env_name = file_stem(env_subpath);
                col.environments
                    .push(parse_env_bru(&env_name, &file.content));
            }
        } else if let Some((dir, file_name)) = split_dir_file(rel) {
            if file_name == "folder.bru" {
                let doc = parse_bru(&file.content);
                if doc.has_scripts_or_tests() {
                    col.skipped_scripts += 1;
                }
                let name = doc.meta_name().map(str::to_owned);
                let seq = doc.meta_seq();
                let auth = doc.extract_auth(None);
                let headers = doc.headers();
                tree.set_folder_meta(dir, name, seq, auth, headers);
            } else {
                let doc = parse_bru(&file.content);
                let fallback = file_stem(file_name);
                if let Some(req) = doc.into_request(&fallback) {
                    tree.add_request(dir, req);
                } else {
                    col.warnings
                        .push(format!("Skipped \"{rel}\" (no HTTP method block found)"));
                }
            }
        }
    }

    (col.requests, col.folders) = tree.finish();
    Ok(super::model::into_outcome(col))
}

fn apply_collection_bru(col: &mut BrunoCollection, content: &str) {
    let doc = parse_bru(content);
    if col.name.trim().is_empty()
        && let Some(meta_name) = doc.meta_name()
    {
        meta_name.clone_into(&mut col.name);
    }
    let auth = doc.extract_auth(None);
    if !matches!(auth, BrunoAuth::Inherit) {
        col.auth = auth;
    }
    col.headers = doc.headers();
    col.variables = doc.pre_request_vars();
    if doc.has_scripts_or_tests() {
        col.skipped_scripts += 1;
    }
}

/// Imports a standalone Bruno environment file (`vars { }` only).
pub fn import_standalone_env_bru(text: &str, default_name: &str) -> Result<ImportOutcome, String> {
    let doc = parse_bru(text);
    if doc.http_block().is_some() {
        return Err("this looks like a Bruno request file, not an environment".to_owned());
    }
    if doc.kv_blocks.get("vars").is_none_or(|e| e.is_empty()) {
        return Err("not a Bruno environment file (missing vars block)".to_owned());
    }
    let parsed = parse_env_bru(default_name, text);
    let mut env = AppEnvironment {
        id: uuid::Uuid::new_v4().to_string(),
        name: parsed.name,
        variables: parsed.variables,
        is_active: false,
    };
    let mut warnings = Vec::new();
    if !parsed.secret_names.is_empty() {
        for secret in &parsed.secret_names {
            env.variables.entry(secret.clone()).or_default();
        }
        warnings.push(format!(
            "Environment \"{}\" has secret variable(s) ({}) whose values are not stored in Bruno files; imported as empty",
            env.name,
            parsed.secret_names.join(", ")
        ));
    }
    Ok(ImportOutcome {
        environments: vec![env],
        warnings,
        ..ImportOutcome::default()
    })
}

/// Imports a standalone `.bru` request file into a single-request collection.
pub(super) fn import_standalone_bru(text: &str) -> Result<ImportOutcome, String> {
    let doc = parse_bru(text);
    let Some(req) = doc.into_request("Bruno Request") else {
        return Err("not a Bruno request file (missing HTTP method block)".to_owned());
    };
    let col = BrunoCollection {
        name: req.name.clone(),
        auth: BrunoAuth::None,
        requests: vec![req],
        ..BrunoCollection::default()
    };
    Ok(super::model::into_outcome(col))
}

/// Extracts `ignore` entries from `bruno.json` content (best-effort for the
/// filesystem walker).
pub(super) fn read_bruno_json_ignores(content: &str) -> Vec<String> {
    let clean = content.strip_prefix('\u{feff}').unwrap_or(content);
    serde_json::from_str::<BrunoManifest>(clean)
        .map(|m| m.ignore)
        .unwrap_or_default()
}

fn has_bru_extension(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("bru"))
}

fn split_dir_file(path: &str) -> Option<(&str, &str)> {
    let norm = path.trim_start_matches('/');
    if norm.is_empty() {
        return None;
    }
    match norm.rsplit_once('/') {
        Some((dir, file)) => Some((dir, file)),
        None => Some(("", norm)),
    }
}

/// Finds `bruno.json` at root (or strips a single shared top-level directory).
pub(super) fn normalize_files(files: &[BrunoFile]) -> Vec<(String, &BrunoFile)> {
    let normalized: Vec<(String, &BrunoFile)> = files
        .iter()
        .map(|f| (normalize_path(&f.relative_path), f))
        .collect();
    if normalized
        .iter()
        .any(|(p, _)| p == "bruno.json" || p == "opencollection.yml" || p == "opencollection.yaml")
    {
        return normalized;
    }
    // Check if all files share a single top-level directory containing a manifest.
    let prefix = normalized
        .first()
        .and_then(|(p, _)| p.split_once('/').map(|(dir, _)| dir.to_owned()));
    if let Some(prefix) = prefix {
        let with_slash = format!("{prefix}/");
        if normalized.iter().all(|(p, _)| p.starts_with(&with_slash)) {
            let stripped: Vec<(String, &BrunoFile)> = normalized
                .iter()
                .map(|(p, f)| (p[with_slash.len()..].to_owned(), *f))
                .collect();
            if stripped.iter().any(|(p, _)| {
                p == "bruno.json" || p == "opencollection.yml" || p == "opencollection.yaml"
            }) {
                return stripped;
            }
        }
    }
    normalized
}
