//! Single-file Bruno JSON collection export importer.
//!
//! Bruno's UI exports a full collection as a single `.json` file with top-level
//! `name`, `version`, `items`, optional `root`, and optional `environments`.

use std::collections::HashMap;

use serde_json::Value;

use super::ImportOutcome;
use super::model::{
    BrunoAuth, BrunoBody, BrunoCollection, BrunoEnvironment, BrunoFolder, BrunoFormField,
    BrunoHeader, BrunoParam, BrunoRequest, MAX_FOLDER_DEPTH, parse_api_key_location,
};

/// Imports a single-file Bruno JSON collection export.
pub(super) fn import_json_export(text: &str) -> Result<ImportOutcome, String> {
    let val: Value = serde_json::from_str(text).map_err(|e| format!("Invalid Bruno JSON: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "Bruno JSON must be an object".to_owned())?;

    let items_val = obj
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing 'items' array in Bruno JSON".to_owned())?;

    // Guard against mistaking arbitrary JSON objects that happen to have "items".
    let looks_bruno = obj.contains_key("brunoConfig")
        || obj.contains_key("environments")
        || (obj.contains_key("version") && obj.contains_key("name"));
    if !looks_bruno {
        return Err(
            "missing Bruno collection metadata ('name'/'version' or 'brunoConfig')".to_owned(),
        );
    }

    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| {
            obj.get("brunoConfig")
                .and_then(|c| c.get("name"))
                .and_then(Value::as_str)
        })
        .unwrap_or("Bruno Collection")
        .to_owned();

    let mut col = BrunoCollection {
        name,
        auth: BrunoAuth::None,
        ..BrunoCollection::default()
    };

    if let Some(root_req) = obj.get("root").and_then(|r| r.get("request")) {
        let auth = parse_json_auth(root_req.get("auth"));
        if !matches!(auth, BrunoAuth::Inherit) {
            col.auth = auth;
        }
        col.headers = parse_json_headers(root_req.get("headers"));
        col.variables = parse_json_vars(root_req.get("vars").and_then(|v| v.get("req")));
        if root_req.as_object().is_some_and(has_json_scripts) {
            col.skipped_scripts += 1;
        }
    }

    let (requests, folders) = parse_json_items(items_val, 0, &mut col.warnings);
    col.requests = requests;
    col.folders = folders;
    col.environments = parse_json_environments(obj.get("environments"));

    Ok(super::model::into_outcome(col))
}

fn parse_json_items(
    items: &[Value],
    depth: usize,
    warnings: &mut Vec<String>,
) -> (Vec<BrunoRequest>, Vec<BrunoFolder>) {
    if depth >= MAX_FOLDER_DEPTH {
        if !items.is_empty() {
            warnings.push(format!(
                "Skipped Bruno JSON items nested deeper than {MAX_FOLDER_DEPTH} levels"
            ));
        }
        return (Vec::new(), Vec::new());
    }

    let mut requests = Vec::new();
    let mut folders = Vec::new();

    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let item_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Untitled")
            .to_owned();
        let seq = obj.get("seq").and_then(Value::as_i64);

        if item_type == "folder" || obj.get("items").and_then(Value::as_array).is_some() {
            let child_items = obj
                .get("items")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            let root_req = obj.get("root").and_then(|r| r.get("request"));
            let auth = parse_json_auth(root_req.and_then(|r| r.get("auth")));
            let headers = parse_json_headers(root_req.and_then(|r| r.get("headers")));
            let (child_reqs, child_folders) = parse_json_items(child_items, depth + 1, warnings);
            folders.push(BrunoFolder {
                name,
                seq,
                auth,
                headers,
                requests: child_reqs,
                folders: child_folders,
            });
        } else if let Some(req_val) = obj.get("request").and_then(Value::as_object) {
            requests.push(parse_json_request(name, seq, req_val));
        }
    }

    (requests, folders)
}

fn parse_json_request(
    name: String,
    seq: Option<i64>,
    req: &serde_json::Map<String, Value>,
) -> BrunoRequest {
    let method = req
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let url = req
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let headers = parse_json_headers(req.get("headers"));
    let (query_params, path_params) = parse_json_params(req.get("params"));
    let body = parse_json_body(req.get("body"));
    let auth = parse_json_auth(req.get("auth"));
    let has_scripts_or_tests = has_json_scripts(req);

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
    }
}

fn has_json_scripts(req: &serde_json::Map<String, Value>) -> bool {
    let non_empty_str = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    };
    let script = req.get("script");
    let has_script = non_empty_str(script.and_then(|s| s.get("req")))
        || non_empty_str(script.and_then(|s| s.get("res")));
    let has_tests = non_empty_str(req.get("tests"));
    let has_assertions = req
        .get("assertions")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty());
    has_script || has_tests || has_assertions
}

fn parse_json_headers(val: Option<&Value>) -> Vec<BrunoHeader> {
    val.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let key = item.get("name").and_then(Value::as_str)?;
            let value = item.get("value").and_then(value_text).unwrap_or_default();
            let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            Some(BrunoHeader {
                key: key.to_owned(),
                value,
                disabled: !enabled,
            })
        })
        .collect()
}

fn parse_json_params(val: Option<&Value>) -> (Vec<BrunoParam>, Vec<(String, String)>) {
    let mut query = Vec::new();
    let mut path = Vec::new();
    for item in val.and_then(Value::as_array).into_iter().flatten() {
        let Some(key) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let value = item.get("value").and_then(value_text).unwrap_or_default();
        let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("query");
        if kind.eq_ignore_ascii_case("path") {
            if enabled {
                path.push((key.to_owned(), value));
            }
        } else {
            query.push(BrunoParam {
                key: key.to_owned(),
                value,
                disabled: !enabled,
            });
        }
    }
    (query, path)
}

fn parse_json_vars(val: Option<&Value>) -> Vec<(String, String)> {
    val.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("enabled").and_then(Value::as_bool).unwrap_or(true))
        .filter_map(|item| {
            let key = item.get("name").and_then(Value::as_str)?;
            let value = item.get("value").and_then(value_text).unwrap_or_default();
            (!key.is_empty()).then(|| (key.to_owned(), value))
        })
        .collect()
}

fn parse_json_auth(val: Option<&Value>) -> BrunoAuth {
    let Some(obj) = val.and_then(Value::as_object) else {
        return BrunoAuth::Inherit;
    };
    let mode = obj
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("inherit")
        .to_ascii_lowercase();
    match mode.as_str() {
        "inherit" => BrunoAuth::Inherit,
        "none" | "noauth" => BrunoAuth::None,
        "bearer" => BrunoAuth::Bearer {
            token: obj
                .get("bearer")
                .and_then(|b| b.get("token"))
                .and_then(value_text)
                .unwrap_or_default(),
        },
        "basic" => BrunoAuth::Basic {
            username: obj
                .get("basic")
                .and_then(|b| b.get("username"))
                .and_then(value_text)
                .unwrap_or_default(),
            password: obj
                .get("basic")
                .and_then(|b| b.get("password"))
                .and_then(value_text)
                .unwrap_or_default(),
        },
        "apikey" => {
            let api = obj.get("apikey");
            BrunoAuth::ApiKey {
                key: api
                    .and_then(|a| a.get("key"))
                    .and_then(value_text)
                    .unwrap_or_default(),
                value: api
                    .and_then(|a| a.get("value"))
                    .and_then(value_text)
                    .unwrap_or_default(),
                location: parse_api_key_location(
                    api.and_then(|a| a.get("placement")).and_then(Value::as_str),
                ),
            }
        }
        other => BrunoAuth::Unsupported(other.to_owned()),
    }
}

fn parse_json_body(val: Option<&Value>) -> BrunoBody {
    let Some(obj) = val.and_then(Value::as_object) else {
        return BrunoBody::None;
    };
    let mode = obj
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or("none")
        .to_ascii_lowercase();
    match mode.as_str() {
        "none" | "" => BrunoBody::None,
        "json" => BrunoBody::Json(
            obj.get("json")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        ),
        "text" => BrunoBody::Text(
            obj.get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        ),
        "xml" => BrunoBody::Text(
            obj.get("xml")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        ),
        "sparql" => BrunoBody::Text(
            obj.get("sparql")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        ),
        "graphql" => {
            let gql = obj.get("graphql");
            BrunoBody::GraphQl {
                query: gql
                    .and_then(|g| g.get("query"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                variables: gql
                    .and_then(|g| g.get("variables"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            }
        }
        "formurlencoded" | "form-urlencoded" => {
            let fields = obj
                .get("formUrlEncoded")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|item| {
                    let key = item.get("name").and_then(Value::as_str)?;
                    let value = item.get("value").and_then(value_text).unwrap_or_default();
                    let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    Some(BrunoParam {
                        key: key.to_owned(),
                        value,
                        disabled: !enabled,
                    })
                })
                .collect();
            BrunoBody::FormUrlEncoded(fields)
        }
        "multipartform" | "multipart-form" => {
            let fields = obj
                .get("multipartForm")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(parse_json_multipart_field)
                .collect();
            BrunoBody::MultipartForm(fields)
        }
        "file" => BrunoBody::File,
        _ => BrunoBody::None,
    }
}

fn parse_json_multipart_field(item: &Value) -> Option<BrunoFormField> {
    let key = item.get("name").and_then(Value::as_str)?;
    let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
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
            disabled: !enabled,
        })
    } else {
        let value = item.get("value").and_then(value_text).unwrap_or_default();
        Some(BrunoFormField {
            key: key.to_owned(),
            value,
            is_file: false,
            file_name: None,
            mime_type,
            disabled: !enabled,
        })
    }
}

fn parse_json_environments(val: Option<&Value>) -> Vec<BrunoEnvironment> {
    val.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|env| {
            let name = env
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())?
                .to_owned();
            let mut variables = HashMap::new();
            let mut secret_names = Vec::new();
            if let Some(vars) = env.get("variables").and_then(Value::as_array) {
                for v in vars {
                    if !v.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
                        continue;
                    }
                    let Some(key) = v
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|k| !k.is_empty())
                    else {
                        continue;
                    };
                    let is_secret = v.get("secret").and_then(Value::as_bool).unwrap_or(false);
                    let value = v.get("value").and_then(value_text).unwrap_or_default();
                    if is_secret && value.is_empty() {
                        secret_names.push(key.to_owned());
                    } else {
                        variables.insert(key.to_owned(), value);
                    }
                }
            }
            Some(BrunoEnvironment {
                name,
                variables,
                secret_names,
            })
        })
        .collect()
}

fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}
