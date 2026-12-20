//! Shared intermediate representation for Bruno collections (Classic `.bru`,
//! OpenCollection YAML, and Bruno JSON exports) and conversion into Rustman's
//! domain model.

use std::collections::{HashMap, HashSet};

use rustman_core::domain::{
    collection::{Collection, SavedRequest},
    environment::AppEnvironment,
    group::{ImportedCollection, ImportedGroup},
    request::{ApiKeyLocation, AuthType, BodyType, FormField, FormFieldType, HttpMethod, KeyValue},
};
use serde_json::Value;

use super::super::ImportOutcome;

/// Maximum folder nesting depth when converting to Rustman groups.
pub(super) const MAX_FOLDER_DEPTH: usize = 64;

/// A parsed Bruno collection from any of the supported Bruno formats.
#[derive(Debug, Default)]
pub(super) struct BrunoCollection {
    pub(super) name: String,
    pub(super) auth: BrunoAuth,
    pub(super) headers: Vec<BrunoHeader>,
    pub(super) variables: Vec<(String, String)>,
    pub(super) requests: Vec<BrunoRequest>,
    pub(super) folders: Vec<BrunoFolder>,
    pub(super) environments: Vec<BrunoEnvironment>,
    pub(super) warnings: Vec<String>,
    pub(super) skipped_scripts: usize,
}

#[derive(Debug, Default)]
pub(super) struct BrunoFolder {
    pub(super) name: String,
    pub(super) seq: Option<i64>,
    pub(super) auth: BrunoAuth,
    pub(super) headers: Vec<BrunoHeader>,
    pub(super) requests: Vec<BrunoRequest>,
    pub(super) folders: Vec<BrunoFolder>,
}

#[derive(Debug, Default)]
pub(super) struct BrunoRequest {
    pub(super) name: String,
    pub(super) seq: Option<i64>,
    pub(super) method: String,
    pub(super) url: String,
    pub(super) headers: Vec<BrunoHeader>,
    pub(super) query_params: Vec<BrunoParam>,
    pub(super) path_params: Vec<(String, String)>,
    pub(super) body: BrunoBody,
    pub(super) auth: BrunoAuth,
    pub(super) has_scripts_or_tests: bool,
}

#[derive(Debug, Clone)]
pub(super) struct BrunoHeader {
    pub(super) key: String,
    pub(super) value: String,
    pub(super) disabled: bool,
}

#[derive(Debug, Clone)]
pub(super) struct BrunoParam {
    pub(super) key: String,
    pub(super) value: String,
    pub(super) disabled: bool,
}

#[derive(Debug, Default)]
pub(super) enum BrunoBody {
    #[default]
    None,
    Json(String),
    Text(String),
    GraphQl {
        query: String,
        variables: String,
    },
    FormUrlEncoded(Vec<BrunoParam>),
    MultipartForm(Vec<BrunoFormField>),
    File,
}

#[derive(Debug, Clone)]
pub(super) struct BrunoFormField {
    pub(super) key: String,
    pub(super) value: String,
    pub(super) is_file: bool,
    pub(super) file_name: Option<String>,
    pub(super) mime_type: Option<String>,
    pub(super) disabled: bool,
}

#[derive(Debug, Clone, Default)]
pub(super) enum BrunoAuth {
    #[default]
    Inherit,
    None,
    Bearer {
        token: String,
    },
    Basic {
        username: String,
        password: String,
    },
    ApiKey {
        key: String,
        value: String,
        location: ApiKeyLocation,
    },
    Unsupported(String),
}

#[derive(Debug, Default)]
pub(super) struct BrunoEnvironment {
    pub(super) name: String,
    pub(super) variables: HashMap<String, String>,
    pub(super) secret_names: Vec<String>,
}

/// Auth resolved after inheritance, limited to schemes Rustman can send.
#[derive(Debug, Clone)]
enum ResolvedAuth {
    None,
    Bearer {
        token: String,
    },
    Basic {
        user: String,
        pass: String,
    },
    ApiKey {
        name: String,
        value: String,
        location: ApiKeyLocation,
    },
}

impl ResolvedAuth {
    fn apply_to(&self, req: &mut SavedRequest) {
        match self {
            Self::None => req.auth_type = AuthType::None,
            Self::Bearer { token } => {
                req.auth_type = AuthType::Bearer;
                req.bearer_token.clone_from(token);
            }
            Self::Basic { user, pass } => {
                req.auth_type = AuthType::Basic;
                req.basic_user.clone_from(user);
                req.basic_pass.clone_from(pass);
            }
            Self::ApiKey {
                name,
                value,
                location,
            } => {
                req.auth_type = AuthType::ApiKey;
                req.api_key_name.clone_from(name);
                req.api_key_value.clone_from(value);
                req.api_key_location = *location;
            }
        }
    }
}

struct Converter {
    collection_id: String,
    warnings: Vec<String>,
    skipped_scripts: usize,
}

struct Parent<'a> {
    group_id: Option<&'a str>,
    auth: &'a ResolvedAuth,
    headers: &'a [BrunoHeader],
}

/// Converts a parsed [`BrunoCollection`] into a Rustman [`ImportOutcome`].
pub(super) fn into_outcome(mut col: BrunoCollection) -> ImportOutcome {
    let name = if col.name.trim().is_empty() {
        "Bruno Collection".to_owned()
    } else {
        col.name.trim().to_owned()
    };
    let collection = Collection::new(name);
    let mut converter = Converter {
        collection_id: collection.id.clone(),
        warnings: std::mem::take(&mut col.warnings),
        skipped_scripts: col.skipped_scripts,
    };

    let root_auth = converter.resolve_auth(&col.auth, &ResolvedAuth::None, &collection.name);
    let root = Parent {
        group_id: None,
        auth: &root_auth,
        headers: &col.headers,
    };

    let requests = converter.convert_requests(&root, col.requests);
    let groups = converter.convert_folders(&root, col.folders, 0);

    let mut environments = Vec::new();
    if !col.variables.is_empty() {
        environments.push(AppEnvironment {
            id: uuid::Uuid::new_v4().to_string(),
            name: collection.name.clone(),
            variables: col.variables.into_iter().collect(),
            is_active: false,
        });
    }
    for mut env in col.environments {
        if !env.secret_names.is_empty() {
            for secret in &env.secret_names {
                env.variables.entry(secret.clone()).or_default();
            }
            converter.warnings.push(format!(
                "Environment \"{}\" has secret variable(s) ({}) whose values are not stored in Bruno files; imported as empty",
                env.name,
                env.secret_names.join(", ")
            ));
        }
        environments.push(AppEnvironment {
            id: uuid::Uuid::new_v4().to_string(),
            name: env.name,
            variables: env.variables,
            is_active: false,
        });
    }

    if converter.skipped_scripts > 0 {
        converter.warnings.push(format!(
            "Skipped Bruno JavaScript scripts/tests/assertions on {} item(s) (Rustman uses its own scripting engine)",
            converter.skipped_scripts
        ));
    }

    ImportOutcome {
        collections: vec![ImportedCollection {
            collection,
            requests,
            groups,
        }],
        environments,
        warnings: converter.warnings,
        ..ImportOutcome::default()
    }
}

impl Converter {
    fn resolve_auth(
        &mut self,
        own: &BrunoAuth,
        inherited: &ResolvedAuth,
        item: &str,
    ) -> ResolvedAuth {
        match own {
            BrunoAuth::Inherit => inherited.clone(),
            BrunoAuth::None => ResolvedAuth::None,
            BrunoAuth::Bearer { token } => ResolvedAuth::Bearer {
                token: token.clone(),
            },
            BrunoAuth::Basic { username, password } => ResolvedAuth::Basic {
                user: username.clone(),
                pass: password.clone(),
            },
            BrunoAuth::ApiKey {
                key,
                value,
                location,
            } => ResolvedAuth::ApiKey {
                name: key.clone(),
                value: value.clone(),
                location: *location,
            },
            BrunoAuth::Unsupported(kind) => {
                self.warnings.push(format!(
                    "\"{item}\" uses {kind} auth, which Rustman can't send, so it was imported without auth"
                ));
                ResolvedAuth::None
            }
        }
    }

    fn convert_folders(
        &mut self,
        parent: &Parent<'_>,
        mut folders: Vec<BrunoFolder>,
        depth: usize,
    ) -> Vec<ImportedGroup> {
        if depth >= MAX_FOLDER_DEPTH {
            if !folders.is_empty() {
                self.warnings.push(format!(
                    "Skipped folder(s) nested deeper than {MAX_FOLDER_DEPTH} levels"
                ));
            }
            return Vec::new();
        }
        folders.sort_by_key(|a| sort_key(a.seq, &a.name));
        folders
            .into_iter()
            .enumerate()
            .map(|(idx, folder)| {
                let id = uuid::Uuid::new_v4().to_string();
                let auth = self.resolve_auth(&folder.auth, parent.auth, &folder.name);
                let merged_headers = merge_headers(parent.headers, &folder.headers);
                let inside = Parent {
                    group_id: Some(&id),
                    auth: &auth,
                    headers: &merged_headers,
                };
                let requests = self.convert_requests(&inside, folder.requests);
                let groups = self.convert_folders(&inside, folder.folders, depth + 1);
                let sort_order = i64::try_from(idx).unwrap_or(i64::MAX);
                ImportedGroup {
                    parent_id: parent.group_id.unwrap_or(&self.collection_id).to_owned(),
                    parent_is_collection: parent.group_id.is_none(),
                    name: folder.name,
                    sort_order,
                    requests,
                    groups,
                    id,
                }
            })
            .collect()
    }

    fn convert_requests(
        &mut self,
        parent: &Parent<'_>,
        mut requests: Vec<BrunoRequest>,
    ) -> Vec<SavedRequest> {
        requests.sort_by_key(|a| sort_key(a.seq, &a.name));
        requests
            .into_iter()
            .enumerate()
            .map(|(idx, item)| {
                let sort_order = i64::try_from(idx).unwrap_or(i64::MAX);
                self.convert_request(parent, item, sort_order)
            })
            .collect()
    }

    fn convert_request(
        &mut self,
        parent: &Parent<'_>,
        item: BrunoRequest,
        sort_order: i64,
    ) -> SavedRequest {
        if item.has_scripts_or_tests {
            self.skipped_scripts += 1;
        }
        let mut req = SavedRequest::new_in_group(
            self.collection_id.clone(),
            parent.group_id.map(str::to_owned),
            item.name.clone(),
            sort_order,
        );
        req.method = if item.method.is_empty() {
            HttpMethod::Get
        } else {
            item.method.parse().unwrap_or_else(|_| {
                self.warnings.push(format!(
                    "\"{}\" uses {}, which Rustman can't send, so it was imported as GET",
                    item.name, item.method
                ));
                HttpMethod::Get
            })
        };

        let params: Vec<KeyValue> = item
            .query_params
            .iter()
            .map(|p| key_value(&p.key, &p.value, p.disabled))
            .collect();
        let base_url = match item.url.find('?') {
            Some(i) if !params.is_empty() => item.url[..i].to_owned(),
            _ => item.url,
        };
        req.url = with_path_variables(&base_url, &item.path_params);
        req.params = params;

        let merged_headers = merge_headers(parent.headers, &item.headers);
        req.headers = merged_headers
            .iter()
            .map(|h| key_value(&h.key, &h.value, h.disabled))
            .collect();

        self.apply_body(&item.name, item.body, &mut req);
        self.resolve_auth(&item.auth, parent.auth, &item.name)
            .apply_to(&mut req);
        req
    }

    fn apply_body(&mut self, name: &str, body: BrunoBody, req: &mut SavedRequest) {
        match body {
            BrunoBody::None => {
                req.body_type = BodyType::None;
            }
            BrunoBody::Json(text) => {
                req.body_type = BodyType::Json;
                req.body = text;
            }
            BrunoBody::Text(text) => {
                req.body_type = BodyType::Text;
                req.body = text;
            }
            BrunoBody::GraphQl { query, variables } => {
                req.body_type = BodyType::GraphQL;
                req.body = query;
                req.graphql_variables = variables;
            }
            BrunoBody::FormUrlEncoded(fields) => {
                req.body_type = BodyType::FormData;
                req.form_data_fields = fields
                    .into_iter()
                    .map(|f| FormField {
                        id: uuid::Uuid::new_v4().to_string(),
                        key: f.key,
                        value: f.value,
                        field_type: FormFieldType::Text,
                        enabled: !f.disabled,
                        file_name: None,
                        file_data: None,
                        mime_type: None,
                    })
                    .collect();
            }
            BrunoBody::MultipartForm(fields) => {
                req.body_type = BodyType::FormData;
                req.form_data_fields = fields
                    .into_iter()
                    .map(|f| FormField {
                        id: uuid::Uuid::new_v4().to_string(),
                        key: f.key,
                        value: f.value,
                        field_type: if f.is_file {
                            FormFieldType::File
                        } else {
                            FormFieldType::Text
                        },
                        enabled: !f.disabled,
                        file_name: f.file_name,
                        file_data: None,
                        mime_type: f.mime_type,
                    })
                    .collect();
            }
            BrunoBody::File => {
                req.body_type = BodyType::None;
                self.warnings.push(format!(
                    "\"{name}\" uses a binary file body, which Rustman can't import directly"
                ));
            }
        }
    }
}

fn sort_key(seq: Option<i64>, name: &str) -> (i64, String, String) {
    (
        seq.unwrap_or(i64::MAX),
        name.to_lowercase(),
        name.to_owned(),
    )
}

/// Merges parent headers with child headers. Child headers override inherited
/// headers with the same case-insensitive key.
fn merge_headers(parent: &[BrunoHeader], own: &[BrunoHeader]) -> Vec<BrunoHeader> {
    if parent.is_empty() {
        return own.to_vec();
    }
    if own.is_empty() {
        return parent.to_vec();
    }
    let own_keys: HashSet<String> = own.iter().map(|h| h.key.to_ascii_lowercase()).collect();
    let mut merged: Vec<BrunoHeader> = parent
        .iter()
        .filter(|h| !own_keys.contains(&h.key.to_ascii_lowercase()))
        .cloned()
        .collect();
    merged.extend(own.iter().cloned());
    merged
}

fn key_value(key: &str, value: &str, disabled: bool) -> KeyValue {
    KeyValue {
        id: uuid::Uuid::new_v4().to_string(),
        key: key.to_owned(),
        value: value.to_owned(),
        enabled: !disabled,
    }
}

/// Replaces `/:name` path segments with the corresponding path parameter value,
/// or `{{name}}` when the parameter has an empty value.
fn with_path_variables(url: &str, variables: &[(String, String)]) -> String {
    if variables.is_empty() {
        return url.to_owned();
    }
    let path_end = url.find(['?', '#']).unwrap_or(url.len());
    let (path, rest) = url.split_at(path_end);
    let mut out = String::with_capacity(url.len());
    for (i, segment) in path.split('/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        let value = segment
            .strip_prefix(':')
            .filter(|_| i > 0)
            .and_then(|name| variables.iter().find(|(key, _)| key == name));
        match value {
            Some((name, value)) if value.is_empty() => {
                out.push_str("{{");
                out.push_str(name);
                out.push_str("}}");
            }
            Some((_, value)) => out.push_str(value),
            None => out.push_str(segment),
        }
    }
    out.push_str(rest);
    out
}

/// Normalizes line endings (`\r\n` and `\r` -> `\n`) and strips a leading BOM.
pub(super) fn normalize_text(input: &str) -> String {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    if input.contains('\r') {
        input.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        input.to_owned()
    }
}

/// Normalizes a relative path to forward slashes without leading `./` or `/`.
pub(super) fn normalize_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let mut trimmed = replaced.as_str();
    loop {
        if let Some(rest) = trimmed.strip_prefix("./") {
            trimmed = rest;
        } else if let Some(rest) = trimmed.strip_prefix('/') {
            trimmed = rest;
        } else {
            break;
        }
    }
    trimmed.to_owned()
}

/// File stem (name without extension) from a normalized forward-slash path.
pub(super) fn file_stem(path: &str) -> String {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    match file_name.rsplit_once('.') {
        Some((stem, _)) if !stem.is_empty() => stem.to_owned(),
        _ => file_name.to_owned(),
    }
}

/// Maps Bruno's `placement` / `in` string to [`ApiKeyLocation`].
pub(super) fn parse_api_key_location(raw: Option<&str>) -> ApiKeyLocation {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        Some("query" | "queryparams") => ApiKeyLocation::Query,
        _ => ApiKeyLocation::Header,
    }
}

/// Builds a recursive [`BrunoFolder`] tree from relative directory paths,
/// creating implicit folders automatically for directories that hold requests
/// without an explicit `folder.bru` or `folder.yml`.
#[derive(Default)]
pub(super) struct TreeBuilder {
    root_requests: Vec<BrunoRequest>,
    children: HashMap<String, FolderNode>,
}

#[derive(Default)]
struct FolderNode {
    dir_name: String,
    meta_name: Option<String>,
    seq: Option<i64>,
    auth: BrunoAuth,
    headers: Vec<BrunoHeader>,
    requests: Vec<BrunoRequest>,
    children: HashMap<String, FolderNode>,
}

impl TreeBuilder {
    pub(super) fn set_folder_meta(
        &mut self,
        dir_path: &str,
        name: Option<String>,
        seq: Option<i64>,
        auth: BrunoAuth,
        headers: Vec<BrunoHeader>,
    ) {
        let Some(node) = self.ensure_node(dir_path) else {
            return;
        };
        node.meta_name = name;
        node.seq = seq;
        node.auth = auth;
        node.headers = headers;
    }

    pub(super) fn add_request(&mut self, dir_path: &str, req: BrunoRequest) {
        if let Some(node) = self.ensure_node(dir_path) {
            node.requests.push(req);
        } else {
            self.root_requests.push(req);
        }
    }

    fn ensure_node(&mut self, dir_path: &str) -> Option<&mut FolderNode> {
        let mut segments = dir_path.split('/').filter(|s| !s.is_empty());
        let first = segments.next()?;
        let mut current = self
            .children
            .entry(first.to_owned())
            .or_insert_with(|| FolderNode {
                dir_name: first.to_owned(),
                ..FolderNode::default()
            });
        for (depth, seg) in segments.enumerate() {
            if depth + 1 >= MAX_FOLDER_DEPTH {
                break;
            }
            current = current
                .children
                .entry(seg.to_owned())
                .or_insert_with(|| FolderNode {
                    dir_name: seg.to_owned(),
                    ..FolderNode::default()
                });
        }
        Some(current)
    }

    pub(super) fn finish(self) -> (Vec<BrunoRequest>, Vec<BrunoFolder>) {
        let folders = self
            .children
            .into_values()
            .map(FolderNode::into_folder)
            .collect();
        (self.root_requests, folders)
    }
}

impl FolderNode {
    fn into_folder(self) -> BrunoFolder {
        let name = self
            .meta_name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or(self.dir_name);
        let folders = self.children.into_values().map(Self::into_folder).collect();
        BrunoFolder {
            name,
            seq: self.seq,
            auth: self.auth,
            headers: self.headers,
            requests: self.requests,
            folders,
        }
    }
}

/// Text form of a JSON value, or `None` for null.
pub(super) fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

/// Checks whether a normalized relative path matches any entry in an ignore list
/// (or default ignored directories `.git`, `node_modules`).
pub(super) fn is_ignored_path(rel_path: &str, ignore_list: &[String]) -> bool {
    let segments: Vec<&str> = rel_path.split('/').filter(|s| !s.is_empty()).collect();
    if segments
        .iter()
        .any(|s| *s == ".git" || *s == "node_modules")
    {
        return true;
    }
    for pattern in ignore_list {
        let norm = normalize_path(pattern);
        let norm = norm.trim_end_matches('/');
        if norm.is_empty() {
            continue;
        }
        if rel_path == norm
            || rel_path
                .strip_prefix(norm)
                .is_some_and(|rest| rest.starts_with('/'))
            || segments.contains(&norm)
        {
            return true;
        }
    }
    false
}
