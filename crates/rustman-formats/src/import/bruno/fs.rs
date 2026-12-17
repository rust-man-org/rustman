//! Safe filesystem walker for importing a Bruno project directory.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use super::classic::read_bruno_json_ignores;
use super::model::{MAX_FOLDER_DEPTH, is_ignored_path};
use super::opencollection::read_opencollection_ignores;
use super::{BrunoFile, ImportOutcome, import_bruno_files};

/// Maximum total UTF-8 bytes read across all files in a Bruno directory (32 MiB).
const MAX_TOTAL_BYTES: u64 = 32 * 1024 * 1024;

/// Allowed text file extensions for Bruno projects.
const ALLOWED_EXTENSIONS: &[&str] = &["bru", "json", "yml", "yaml"];

/// Walks a Bruno project directory on disk and imports it as a Rustman
/// collection.
///
/// Safety guarantees:
/// - Skips symlinks and tracks canonical directories to prevent loops.
/// - Respects `.git`, `node_modules`, `bruno.json` `ignore`, and
///   `opencollection.yml` `extensions.bruno.ignore`.
/// - Reads only UTF-8 `.bru`, `.json`, `.yml`, and `.yaml` files, ignoring
///   binary and companion asset files (`.png`, `.zip`, `.sql`, `.txt`, etc.).
/// - Enforces a 32 MiB total byte cap and a directory depth limit.
pub fn import_bruno_dir(dir: &Path) -> Result<ImportOutcome, String> {
    if !dir.is_dir() {
        return Err(format!("Not a directory: {}", dir.display()));
    }

    let ignores = load_root_ignores(dir);
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    if let Ok(canon) = fs::canonicalize(dir) {
        visited_dirs.insert(canon);
    }

    let mut stack: Vec<(PathBuf, String, usize)> = vec![(dir.to_path_buf(), String::new(), 0)];
    let mut files: Vec<BrunoFile> = Vec::new();
    let mut total_bytes: u64 = 0;

    while let Some((current_dir, rel_prefix, depth)) = stack.pop() {
        if depth > MAX_FOLDER_DEPTH {
            continue;
        }
        let entries = fs::read_dir(&current_dir)
            .map_err(|e| format!("Failed to read directory {}: {e}", current_dir.display()))?;

        let mut dir_entries: Vec<fs::DirEntry> = entries.filter_map(Result::ok).collect();
        dir_entries.sort_by_key(fs::DirEntry::file_name);

        for entry in dir_entries {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            // Never follow symlinks (prevents cycles and escapes outside `dir`).
            if ft.is_symlink() {
                continue;
            }
            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            let rel_path = if rel_prefix.is_empty() {
                name_str.to_owned()
            } else {
                format!("{rel_prefix}/{name_str}")
            };

            if is_ignored_path(&rel_path, &ignores) {
                continue;
            }

            let path = entry.path();
            if ft.is_dir() {
                if let Ok(canon) = fs::canonicalize(&path)
                    && !visited_dirs.insert(canon)
                {
                    continue;
                }
                stack.push((path, rel_path, depth + 1));
            } else if ft.is_file() && has_allowed_extension(&path) {
                let meta = entry
                    .metadata()
                    .map_err(|e| format!("Failed to read metadata for {}: {e}", path.display()))?;
                total_bytes = total_bytes.saturating_add(meta.len());
                if total_bytes > MAX_TOTAL_BYTES {
                    return Err(format!(
                        "Bruno project exceeds the {} MiB read limit",
                        MAX_TOTAL_BYTES / (1024 * 1024)
                    ));
                }
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                if let Ok(content) = String::from_utf8(bytes) {
                    files.push(BrunoFile {
                        relative_path: rel_path,
                        content,
                    });
                }
            }
        }
    }

    import_bruno_files(&files)
}

fn has_allowed_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ALLOWED_EXTENSIONS
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        })
}

/// Reads ignore patterns from `bruno.json` or `opencollection.yml` at the root
/// of `dir` before walking, so ignored subtrees are never even descended into.
fn load_root_ignores(dir: &Path) -> Vec<String> {
    let bruno_json = dir.join("bruno.json");
    if bruno_json.is_file()
        && let Ok(content) = fs::read_to_string(&bruno_json)
    {
        return read_bruno_json_ignores(&content);
    }
    for name in ["opencollection.yml", "opencollection.yaml"] {
        let oc = dir.join(name);
        if oc.is_file()
            && let Ok(content) = fs::read_to_string(&oc)
        {
            return read_opencollection_ignores(&content);
        }
    }
    Vec::new()
}
