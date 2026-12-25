//! Bruno collection importer: classic `.bru` projects, OpenCollection YAML
//! v1.0.0 projects, single-file Bruno JSON exports, and standalone `.bru`
//! requests.

mod bru;
mod classic;
mod fs;
mod json_export;
mod model;
mod opencollection;
#[cfg(test)]
mod tests;

pub use classic::import_standalone_env_bru;
pub use fs::import_bruno_dir;

use super::ImportOutcome;
use super::registry::Confidence;

/// One UTF-8 file from a Bruno project tree, keyed by its path relative to the
/// collection root (forward or backward slashes accepted).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrunoFile {
    pub relative_path: String,
    pub content: String,
}

/// Imports an in-memory Bruno project tree (zero I/O).
///
/// Detects classic `.bru` projects (`bruno.json`) and OpenCollection YAML
/// v1.0.0 projects (`opencollection.yml` / `opencollection.yaml`).
pub fn import_bruno_files(files: &[BrunoFile]) -> Result<ImportOutcome, String> {
    if files.is_empty() {
        return Err("No files provided for Bruno import".to_owned());
    }
    let normalized = classic::normalize_files(files);

    if let Some((_, manifest)) = normalized.iter().find(|(p, _)| p == "bruno.json") {
        return classic::import_classic(&normalized, &manifest.content);
    }
    if let Some((_, manifest)) = normalized
        .iter()
        .find(|(p, _)| p == "opencollection.yml" || p == "opencollection.yaml")
    {
        return opencollection::import_opencollection(&normalized, &manifest.content);
    }

    Err("Not a Bruno project: missing bruno.json or opencollection.yml".to_owned())
}

/// Imports a single-file Bruno document: either a Bruno JSON collection export
/// or a standalone `.bru` request file.
pub fn import(text: &str) -> Result<ImportOutcome, String> {
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(text).trim_start();
    if trimmed.starts_with('{') {
        json_export::import_json_export(trimmed)
    } else {
        classic::import_standalone_bru(text)
    }
}

/// Sniffs whether the head of a single file looks like a Bruno JSON export or
/// a standalone `.bru` request.
pub(super) fn sniff(head: &str) -> Confidence {
    let trimmed = head.strip_prefix('\u{feff}').unwrap_or(head).trim_start();
    if trimmed.starts_with('{') {
        return sniff_json(trimmed);
    }
    sniff_bru(trimmed)
}

fn sniff_json(head: &str) -> Confidence {
    // Exclude other JSON formats that have their own importers.
    if head.contains("\"_postman_id\"")
        || head.contains("getpostman.com")
        || head.contains("\"openapi\"")
        || head.contains("\"swagger\"")
        || head.contains("\"collection\"")
    {
        return Confidence::No;
    }
    if !head.contains("\"items\"") {
        return Confidence::No;
    }
    if head.contains("\"brunoConfig\"") || head.contains("\"http-request\"") {
        Confidence::Certain
    } else if head.contains("\"environments\"")
        || (head.contains("\"version\"") && head.contains("\"name\""))
    {
        Confidence::Possible
    } else {
        Confidence::No
    }
}

fn sniff_bru(head: &str) -> Confidence {
    let mut has_meta = false;
    let mut has_http_verb = false;
    for line in head.lines() {
        let clean = line.trim_end();
        if clean.starts_with([' ', '\t']) {
            continue;
        }
        if clean.starts_with("meta {") {
            has_meta = true;
        }
        if matches!(
            clean,
            "get {"
                | "post {"
                | "put {"
                | "patch {"
                | "delete {"
                | "head {"
                | "options {"
                | "http {"
        ) {
            has_http_verb = true;
        }
    }
    if has_meta && has_http_verb {
        Confidence::Certain
    } else if has_meta && head.contains("type: http") {
        Confidence::Possible
    } else {
        Confidence::No
    }
}
