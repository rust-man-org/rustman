//! OpenCollection YAML v1.0.0 importer (`opencollection.yml`, `folder.yml`,
//! request `*.yml`, and `environments/*.yml`).

use std::collections::HashMap;

use serde_json::Value;

use super::super::yaml;
use super::model::{
    BrunoAuth, BrunoBody, BrunoCollection, BrunoEnvironment, BrunoFormField, BrunoHeader,
    BrunoParam, BrunoRequest, TreeBuilder, file_stem, is_ignored_path, normalize_text,
    parse_api_key_location,
};
use super::{BrunoFile, ImportOutcome};

/// Imports an OpenCollection YAML project from in-memory files.
pub(super) fn import_opencollection(
    files: &[(String, &BrunoFile)],
    manifest_content: &str,
) -> Result<ImportOutcome, String> {
    let manifest = parse_yaml_resilient(manifest_content)
        .map_err(|e| format!("Invalid opencollection.yml: {e}"))?;

    let ignores = extract_ignores(&manifest);
    let mut col = BrunoCollection {
        name: str_at(&manifest, &["info", "name"])
            .unwrap_or("OpenCollection")
            .to_owned(),
        auth: BrunoAuth::None,
        ..BrunoCollection::default()
    };

    if let Some(req_obj) = manifest.get("request") {
        let auth = parse_auth(req_obj.get("auth"));
        if !matches!(auth, BrunoAuth::Inherit) {
            col.auth = auth;
        }
        col.headers = parse_headers(req_obj.get("headers"));
        col.variables = parse_variables_vec(req_obj.get("variables"));
    }

    let mut tree = TreeBuilder::default();
    for (rel_path, file) in files {
        let rel = rel_path.as_str();
        if rel == "opencollection.yml"
            || rel == "opencollection.yaml"
            || is_ignored_path(rel, &ignores)
            || !has_yaml_extension(rel)
        {
            continue;
        }

        if let Some(env_subpath) = rel.strip_prefix("environments/") {
            if !env_subpath.contains('/') {
                parse_env_file(env_subpath, &file.content, &mut col);
            }
            continue;
        }

        let Some((dir, file_name)) = split_dir_file(rel) else {
            continue;
        };
        if file_name == "folder.yml" || file_name == "folder.yaml" {
            parse_folder_file(rel, dir, &file.content, &mut tree, &mut col);
        } else {
            parse_request_file(rel, dir, file_name, &file.content, &mut tree, &mut col);
        }
    }

    (col.requests, col.folders) = tree.finish();
    Ok(super::model::into_outcome(col))
}

fn parse_env_file(env_subpath: &str, content: &str, col: &mut BrunoCollection) {
    let val = match parse_yaml_resilient(content) {
        Ok(v) => v,
        Err(e) => {
            col.warnings.push(format!(
                "Skipped environment \"environments/{env_subpath}\": {e}"
            ));
            return;
        }
    };
    let name = val
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map_or_else(|| file_stem(env_subpath), str::to_owned);

    let mut variables = HashMap::new();
    let mut secret_names = Vec::new();
    if let Some(list) = val.get("variables").and_then(Value::as_array) {
        for entry in list {
            if entry
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                continue;
            }
            let Some(key) = entry
                .get("name")
                .and_then(Value::as_str)
                .filter(|k| !k.is_empty())
            else {
                continue;
            };
            let is_secret = entry
                .get("secret")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let value = entry.get("value").and_then(value_text).unwrap_or_default();
            if is_secret && value.is_empty() {
                secret_names.push(key.to_owned());
            } else {
                variables.insert(key.to_owned(), value);
            }
        }
    }
    col.environments.push(BrunoEnvironment {
        name,
        variables,
        secret_names,
    });
}

fn parse_folder_file(
    rel: &str,
    dir: &str,
    content: &str,
    tree: &mut TreeBuilder,
    col: &mut BrunoCollection,
) {
    let val = match parse_yaml_resilient(content) {
        Ok(v) => v,
        Err(e) => {
            col.warnings.push(format!("Skipped folder \"{rel}\": {e}"));
            return;
        }
    };
    let name = str_at(&val, &["info", "name"]).map(str::to_owned);
    let seq = val
        .get("info")
        .and_then(|i| i.get("seq"))
        .and_then(Value::as_i64);
    let req_obj = val.get("request");
    let auth = parse_auth(req_obj.and_then(|r| r.get("auth")));
    let headers = parse_headers(req_obj.and_then(|r| r.get("headers")));
    tree.set_folder_meta(dir, name, seq, auth, headers);
}

fn parse_request_file(
    rel: &str,
    dir: &str,
    file_name: &str,
    content: &str,
    tree: &mut TreeBuilder,
    col: &mut BrunoCollection,
) {
    let val = match parse_yaml_resilient(content) {
        Ok(v) => v,
        Err(e) => {
            col.warnings.push(format!("Skipped \"{rel}\": {e}"));
            return;
        }
    };
    let Some(http) = val.get("http").and_then(Value::as_object) else {
        // Non-request YAML (e.g. auxiliary config) — skip with a warning.
        col.warnings
            .push(format!("Skipped \"{rel}\" (missing 'http' section)"));
        return;
    };

    let info = val.get("info");
    let name = info
        .and_then(|i| i.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map_or_else(|| file_stem(file_name), str::to_owned);
    let seq = info.and_then(|i| i.get("seq")).and_then(Value::as_i64);

    let method = http
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let url = http
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let headers = parse_headers(http.get("headers"));
    let (query_params, path_params) = parse_params(http.get("params"));
    let body = parse_body(http.get("body"));
    let auth = parse_auth(http.get("auth"));
    let has_scripts_or_tests = has_runtime_scripts(&val);

    tree.add_request(
        dir,
        BrunoRequest {
            name,
            seq,
            method,
            url,
            headers,
            query_params,
            path_params,
            body,
            auth,
            has_scripts_or_tests,
        },
    );
}

fn has_runtime_scripts(val: &Value) -> bool {
    let Some(runtime) = val.get("runtime").and_then(Value::as_object) else {
        return false;
    };
    let has_scripts = runtime
        .get("scripts")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    let has_assertions = runtime
        .get("assertions")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    has_scripts || has_assertions
}

fn parse_headers(val: Option<&Value>) -> Vec<BrunoHeader> {
    val.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let key = item.get("name").and_then(Value::as_str)?;
            let value = item.get("value").and_then(value_text).unwrap_or_default();
            let disabled = item
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some(BrunoHeader {
                key: key.to_owned(),
                value,
                disabled,
            })
        })
        .collect()
}

fn parse_params(val: Option<&Value>) -> (Vec<BrunoParam>, Vec<(String, String)>) {
    let mut query = Vec::new();
    let mut path = Vec::new();
    for item in val.and_then(Value::as_array).into_iter().flatten() {
        let Some(key) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let value = item.get("value").and_then(value_text).unwrap_or_default();
        let disabled = item
            .get("disabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("query");
        if kind.eq_ignore_ascii_case("path") {
            if !disabled {
                path.push((key.to_owned(), value));
            }
        } else {
            query.push(BrunoParam {
                key: key.to_owned(),
                value,
                disabled,
            });
        }
    }
    (query, path)
}

fn parse_variables_vec(val: Option<&Value>) -> Vec<(String, String)> {
    val.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| {
            !item
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        })
        .filter_map(|item| {
            let key = item.get("name").and_then(Value::as_str)?;
            let value = item.get("value").and_then(value_text).unwrap_or_default();
            (!key.is_empty()).then(|| (key.to_owned(), value))
        })
        .collect()
}

fn parse_auth(val: Option<&Value>) -> BrunoAuth {
    let Some(val) = val else {
        return BrunoAuth::Inherit;
    };
    if let Some(s) = val.as_str() {
        return match s.to_ascii_lowercase().as_str() {
            "inherit" => BrunoAuth::Inherit,
            "none" | "noauth" => BrunoAuth::None,
            other => BrunoAuth::Unsupported(other.to_owned()),
        };
    }
    let Some(obj) = val.as_object() else {
        return BrunoAuth::Inherit;
    };
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("inherit")
        .to_ascii_lowercase();
    match kind.as_str() {
        "inherit" => BrunoAuth::Inherit,
        "none" | "noauth" => BrunoAuth::None,
        "bearer" => BrunoAuth::Bearer {
            token: obj.get("token").and_then(value_text).unwrap_or_default(),
        },
        "basic" => BrunoAuth::Basic {
            username: obj.get("username").and_then(value_text).unwrap_or_default(),
            password: obj.get("password").and_then(value_text).unwrap_or_default(),
        },
        "apikey" => BrunoAuth::ApiKey {
            key: obj.get("key").and_then(value_text).unwrap_or_default(),
            value: obj.get("value").and_then(value_text).unwrap_or_default(),
            location: parse_api_key_location(obj.get("placement").and_then(Value::as_str)),
        },
        other => BrunoAuth::Unsupported(other.to_owned()),
    }
}

fn parse_body(val: Option<&Value>) -> BrunoBody {
    let Some(obj) = val.and_then(Value::as_object) else {
        return BrunoBody::None;
    };
    let kind = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("none")
        .to_ascii_lowercase();
    let data = obj.get("data");
    match kind.as_str() {
        "none" | "" => BrunoBody::None,
        "json" => BrunoBody::Json(data_as_text(data)),
        "text" | "xml" | "sparql" => BrunoBody::Text(data_as_text(data)),
        "graphql" => {
            let query = data
                .and_then(|d| d.get("query"))
                .and_then(Value::as_str)
                .map_or_else(|| data_as_text(data), str::to_owned);
            let variables = data
                .and_then(|d| d.get("variables"))
                .map(|v| data_as_text(Some(v)))
                .unwrap_or_default();
            BrunoBody::GraphQl { query, variables }
        }
        "form-urlencoded" | "formurlencoded" => {
            let fields = data
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    let key = item.get("name").and_then(Value::as_str)?;
                    let value = item.get("value").and_then(value_text).unwrap_or_default();
                    let disabled = item
                        .get("disabled")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    Some(BrunoParam {
                        key: key.to_owned(),
                        value,
                        disabled,
                    })
                })
                .collect();
            BrunoBody::FormUrlEncoded(fields)
        }
        "multipart-form" | "multipartform" => {
            let fields = data
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(parse_multipart_item)
                .collect();
            BrunoBody::MultipartForm(fields)
        }
        "file" => BrunoBody::File,
        _ => BrunoBody::None,
    }
}

fn parse_multipart_item(item: &Value) -> Option<BrunoFormField> {
    let key = item.get("name").and_then(Value::as_str)?;
    let disabled = item
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_file = item
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.eq_ignore_ascii_case("file"));
    let mime_type = item
        .get("contentType")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if is_file {
        let file_name = match item.get("value") {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            Some(Value::Array(arr)) => arr
                .iter()
                .find_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            _ => None,
        };
        Some(BrunoFormField {
            key: key.to_owned(),
            value: String::new(),
            is_file: true,
            file_name,
            mime_type,
            disabled,
        })
    } else {
        let value = item.get("value").and_then(value_text).unwrap_or_default();
        Some(BrunoFormField {
            key: key.to_owned(),
            value,
            is_file: false,
            file_name: None,
            mime_type,
            disabled,
        })
    }
}

fn data_as_text(data: Option<&Value>) -> String {
    match data {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

fn str_at<'a>(val: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut current = val;
    for key in path {
        current = current.get(*key)?;
    }
    current.as_str()
}

fn extract_ignores(manifest: &Value) -> Vec<String> {
    manifest
        .get("extensions")
        .and_then(|e| e.get("bruno"))
        .and_then(|b| b.get("ignore"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

/// Extracts `extensions.bruno.ignore` from `opencollection.yml` content
/// (best-effort for the filesystem walker).
pub(super) fn read_opencollection_ignores(content: &str) -> Vec<String> {
    parse_yaml_resilient(content)
        .map(|v| extract_ignores(&v))
        .unwrap_or_default()
}

/// Parses YAML into a JSON [`Value`] using the DoS-bounded YAML loader,
/// retrying with stray literal tabs sanitized if `serde_yaml` rejects them.
pub(super) fn parse_yaml_resilient(input: &str) -> Result<Value, String> {
    let normalized = normalize_text(input);
    match yaml::to_json(&normalized) {
        Ok(v) => Ok(v),
        Err(first_err) if normalized.contains('\t') => {
            let sanitized = sanitize_yaml_tabs(&normalized);
            yaml::to_json(&sanitized).map_err(|_| first_err)
        }
        Err(e) => Err(e),
    }
}

/// Replaces stray literal tabs in YAML indentation (with two spaces) and in
/// unquoted scalar values (with a single space) so files like
/// `name: GET\t/api/endpoint` parse cleanly.
fn sanitize_yaml_tabs(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for (idx, line) in input.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let mut chars = line.chars().peekable();
        // Leading indentation tabs -> 2 spaces each.
        while let Some(&c) = chars.peek() {
            if c == '\t' {
                out.push_str("  ");
                chars.next();
            } else if c == ' ' {
                out.push(' ');
                chars.next();
            } else {
                break;
            }
        }
        let mut in_single = false;
        let mut in_double = false;
        let mut escaped = false;
        for c in chars {
            if escaped {
                out.push(c);
                escaped = false;
                continue;
            }
            if in_double && c == '\\' {
                out.push(c);
                escaped = true;
                continue;
            }
            if c == '"' && !in_single {
                in_double = !in_double;
                out.push(c);
            } else if c == '\'' && !in_double {
                in_single = !in_single;
                out.push(c);
            } else if c == '\t' && !in_single && !in_double {
                out.push(' ');
            } else {
                out.push(c);
            }
        }
    }
    out
}

fn has_yaml_extension(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml"))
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
