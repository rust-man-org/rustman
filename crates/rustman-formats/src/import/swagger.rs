use std::collections::{BTreeMap, HashMap, HashSet};

use rustman_core::domain::{
    collection::{Collection, SavedRequest},
    environment::AppEnvironment,
    group::{ImportedCollection, ImportedGroup},
    request::{ApiKeyLocation, AuthType, BodyType, FormField, FormFieldType, HttpMethod, KeyValue},
};
use rustman_core::url::percent_encode;
use serde_json::{Map, Value};

use super::{ImportOutcome, yaml};

type BodyOf = fn(&Value, &Value) -> ImportedBody;

const MAX_SCHEMA_DEPTH: usize = 16;

const MAX_SCHEMA_NODES: usize = 10_000;

pub fn import(input: &str) -> Result<ImportOutcome, String> {
    let v = parse_spec(input).map_err(|e| format!("Not a valid OpenAPI/Swagger file: {e}"))?;
    let obj = v.as_object().ok_or("spec must be a JSON object")?;
    let is_oas3 = obj.contains_key("openapi");
    if !is_oas3 && !obj.contains_key("swagger") {
        return Err("not an OpenAPI or Swagger spec (missing 'openapi' or 'swagger' key)".into());
    }

    let info = v
        .get("info")
        .and_then(Value::as_object)
        .ok_or("missing 'info'")?;
    let name = info
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("Imported API")
        .to_owned();
    let paths = v
        .get("paths")
        .and_then(Value::as_object)
        .ok_or("missing 'paths'")?;

    let (base_url, body_of): (String, BodyOf) = if is_oas3 {
        ("{{baseUrl}}".to_owned(), extract_request_body_oas3)
    } else {
        (extract_base_url_swagger(&v), extract_request_body_swagger)
    };

    let collection = Collection::new(name.clone());
    let environments = if is_oas3 {
        extract_envs_oas3(&v, &name)
    } else {
        extract_envs_swagger2(&v, &name)
    };
    let mut outcome = ImportOutcome {
        environments,
        ..ImportOutcome::default()
    };

    let (requests, groups) =
        walk_paths(&collection.id, &base_url, paths, &v, body_of, &mut outcome);
    outcome.collections.push(ImportedCollection {
        collection,
        requests,
        groups,
    });
    Ok(outcome)
}

fn parse_spec(input: &str) -> Result<Value, String> {
    match serde_json::from_str(input) {
        Ok(v) => Ok(v),
        Err(e) if input.trim_start().starts_with(['{', '[']) => Err(format!("Not valid JSON: {e}")),
        Err(_) => yaml::to_json(input).map_err(|e| format!("Not JSON or YAML: {e}")),
    }
}

fn resolve_ref<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    let rest = reference.strip_prefix('#')?;
    if rest.is_empty() {
        return Some(root);
    }
    let mut cur = root;
    for part in rest.trim_start_matches('/').split('/') {
        let part = part.replace("~1", "/").replace("~0", "~");
        cur = match cur {
            Value::Object(map) => map.get(&part)?,
            Value::Array(arr) => arr.get(part.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn deref<'a>(root: &'a Value, value: &'a Value) -> &'a Value {
    let mut seen = HashSet::new();
    let mut cur = value;
    while let Some(reference) = cur.get("$ref").and_then(Value::as_str) {
        if !seen.insert(reference.to_owned()) {
            break;
        }
        match resolve_ref(root, reference) {
            Some(next) if !std::ptr::eq(next, cur) => cur = next,
            _ => break,
        }
    }
    cur
}

fn server_url(server: &Value) -> String {
    let mut url = server
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim_end_matches('/')
        .to_owned();
    if let Some(variables) = server.get("variables").and_then(Value::as_object) {
        for (name, variable) in variables {
            let default = variable
                .get("default")
                .and_then(value_to_text)
                .unwrap_or_default();
            url = url.replace(&format!("{{{name}}}"), &default);
        }
    }
    url
}

fn extract_envs_oas3(v: &Value, coll_name: &str) -> Vec<AppEnvironment> {
    let Some(servers) = v.get("servers").and_then(Value::as_array) else {
        return vec![environment(coll_name, String::new(), false)];
    };
    servers
        .iter()
        .enumerate()
        .map(|(i, server)| {
            let description = server.get("description").and_then(Value::as_str);
            let name = description.map_or_else(
                || format!("{coll_name} server {}", i + 1),
                |description| format!("{coll_name}: {description}"),
            );
            environment(&name, server_url(server), i == 0)
        })
        .collect()
}

fn environment(name: &str, base_url: String, is_active: bool) -> AppEnvironment {
    AppEnvironment {
        id: uuid::Uuid::new_v4().to_string(),
        name: name.to_owned(),
        variables: HashMap::from([("baseUrl".to_owned(), base_url)]),
        is_active,
    }
}

fn extract_base_url_swagger(v: &Value) -> String {
    let scheme = v
        .get("schemes")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_str)
        .unwrap_or("https");
    let host = v.get("host").and_then(Value::as_str).unwrap_or_default();
    let base = v
        .get("basePath")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if host.is_empty() {
        "{{baseUrl}}".to_owned()
    } else {
        format!("{scheme}://{host}{base}")
            .trim_end_matches('/')
            .to_owned()
    }
}

fn extract_envs_swagger2(v: &Value, coll_name: &str) -> Vec<AppEnvironment> {
    let base = extract_base_url_swagger(v);
    let is_active = !base.starts_with("{{");
    let value = if is_active { base } else { String::new() };
    vec![environment(&format!("{coll_name} (env)"), value, is_active)]
}

struct ImportedBody {
    body_type: BodyType,
    text: String,
    form_fields: Vec<FormField>,
    content_type: Option<String>,
}

impl ImportedBody {
    fn none() -> Self {
        Self {
            body_type: BodyType::None,
            text: String::new(),
            form_fields: Vec::new(),
            content_type: None,
        }
    }

    fn json(text: String) -> Self {
        Self {
            body_type: BodyType::Json,
            text,
            ..Self::none()
        }
    }

    fn text(text: String, media_type: &str) -> Self {
        Self {
            body_type: BodyType::Text,
            text,
            content_type: (essence(media_type) != "text/plain").then(|| media_type.to_owned()),
            ..Self::none()
        }
    }

    fn form(form_fields: Vec<FormField>) -> Self {
        Self {
            body_type: BodyType::FormData,
            form_fields,
            ..Self::none()
        }
    }

    fn apply_to(self, req: &mut SavedRequest) {
        req.body_type = self.body_type;
        req.body = self.text;
        req.form_data_fields = self.form_fields;
        if let Some(content_type) = self.content_type
            && !req
                .headers
                .iter()
                .any(|h| h.key.eq_ignore_ascii_case("content-type"))
        {
            req.headers
                .push(row("Content-Type".to_owned(), content_type, true));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaKind {
    Json,
    Form,
    Text,
}

fn essence(media_type: &str) -> String {
    media_type
        .split(';')
        .next()
        .unwrap_or(media_type)
        .trim()
        .to_ascii_lowercase()
}

impl MediaKind {
    fn of(media_type: &str) -> Self {
        let essence = essence(media_type);
        match essence.as_str() {
            "application/json" | "text/json" | "*/*" => Self::Json,
            "multipart/form-data" | "application/x-www-form-urlencoded" => Self::Form,
            _ if essence.ends_with("+json") => Self::Json,
            _ => Self::Text,
        }
    }

    fn rank(self) -> u8 {
        match self {
            Self::Json => 0,
            Self::Form => 1,
            Self::Text => 2,
        }
    }
}

fn extract_request_body_oas3(root: &Value, op: &Value) -> ImportedBody {
    let Some(content) = op
        .get("requestBody")
        .map(|b| deref(root, b))
        .and_then(|b| b.get("content"))
        .and_then(Value::as_object)
    else {
        return ImportedBody::none();
    };
    let mut candidates: Vec<(&str, &Value)> = content
        .iter()
        .map(|(media_type, media)| (media_type.as_str(), media))
        .collect();
    candidates.sort_by_key(|(media_type, _)| MediaKind::of(media_type).rank());

    for (media_type, media) in candidates {
        let kind = MediaKind::of(media_type);
        if kind == MediaKind::Form {
            let fields = form_fields(root, media);
            if !fields.is_empty() {
                return ImportedBody::form(fields);
            }
            continue;
        }
        if let Some(body) = media_body(root, media) {
            return match kind {
                MediaKind::Json => ImportedBody::json(body),
                _ => ImportedBody::text(body, media_type),
            };
        }
    }
    ImportedBody::none()
}

fn media_body(root: &Value, media: &Value) -> Option<String> {
    if let Some(text) = media.get("example").and_then(value_to_text)
        && !text.is_empty()
    {
        return Some(text);
    }
    if let Some(text) = media
        .get("examples")
        .and_then(Value::as_object)
        .and_then(|examples| examples.values().find_map(|e| e.get("value")))
        .and_then(value_to_text)
        && !text.is_empty()
    {
        return Some(text);
    }
    let body = SchemaWalk::new(root).build(media.get("schema"));
    (!body.is_empty() && body != "null").then_some(body)
}

fn form_fields(root: &Value, media: &Value) -> Vec<FormField> {
    let Some(properties) = media
        .get("schema")
        .map(|s| deref(root, s))
        .and_then(|s| s.get("properties"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    properties
        .iter()
        .map(|(name, property)| {
            let property = deref(root, property);
            let is_file = matches!(
                property.get("format").and_then(Value::as_str),
                Some("binary" | "byte")
            );
            form_field(name, param_value(property).unwrap_or_default(), is_file)
        })
        .collect()
}

fn form_field(name: &str, value: String, is_file: bool) -> FormField {
    FormField {
        id: uuid::Uuid::new_v4().to_string(),
        key: name.to_owned(),
        value: if is_file { String::new() } else { value },
        field_type: if is_file {
            FormFieldType::File
        } else {
            FormFieldType::Text
        },
        enabled: true,
        file_name: None,
        file_data: None,
        mime_type: None,
    }
}

fn extract_request_body_swagger(root: &Value, op: &Value) -> ImportedBody {
    let Some(params) = op.get("parameters").and_then(Value::as_array) else {
        return ImportedBody::none();
    };
    let params: Vec<&Value> = params.iter().map(|p| deref(root, p)).collect();
    let param_in =
        |p: &Value, location: &str| p.get("in").and_then(Value::as_str) == Some(location);

    if let Some(body) = params.iter().find(|p| param_in(p, "body")) {
        let text = SchemaWalk::new(root).build(body.get("schema"));
        if !text.is_empty() && text != "null" {
            return ImportedBody::json(text);
        }
    }
    let fields: Vec<FormField> = params
        .iter()
        .filter(|p| param_in(p, "formData"))
        .filter_map(|p| {
            let name = p.get("name").and_then(Value::as_str)?;
            let is_file = p.get("type").and_then(Value::as_str) == Some("file");
            Some(form_field(
                name,
                param_value(p).unwrap_or_default(),
                is_file,
            ))
        })
        .collect();
    if fields.is_empty() {
        ImportedBody::none()
    } else {
        ImportedBody::form(fields)
    }
}

fn walk_paths(
    col_id: &str,
    base_url: &str,
    paths: &Map<String, Value>,
    root: &Value,
    body_of: BodyOf,
    outcome: &mut ImportOutcome,
) -> (Vec<SavedRequest>, Vec<ImportedGroup>) {
    const METHODS: [&str; 8] = [
        "get", "post", "put", "patch", "delete", "head", "options", "trace",
    ];
    let mut tagged: BTreeMap<String, Vec<SavedRequest>> = BTreeMap::new();
    let mut untagged = Vec::new();

    for (path, path_item) in paths {
        let Some(item) = path_item.as_object() else {
            continue;
        };
        let path_params = item
            .get("parameters")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for method in METHODS {
            let Some(op) = item.get(method) else {
                continue;
            };
            let label = format!("{} {path}", method.to_ascii_uppercase());
            let name = op
                .get("summary")
                .or_else(|| op.get("operationId"))
                .and_then(Value::as_str)
                .unwrap_or(&label)
                .to_owned();
            let mut req = SavedRequest::new_in(col_id.to_owned(), name);
            req.method = method.parse().unwrap_or_else(|_| {
                outcome.warnings.push(format!(
                    "{label} uses a method Rustman can't send, so it was imported as GET"
                ));
                HttpMethod::Get
            });
            let (url, params, headers) =
                build_operation_request(root, base_url, path, op, &path_params);
            req.url = url;
            req.params = params;
            req.headers = headers;
            apply_security(root, op, &mut req, outcome);
            body_of(root, op).apply_to(&mut req);
            if let Some(operation_id) = op.get("operationId").and_then(Value::as_str) {
                outcome
                    .operation_ids
                    .insert(req.id.clone(), operation_id.to_owned());
            }
            match op
                .get("tags")
                .and_then(Value::as_array)
                .and_then(|tags| tags.first())
                .and_then(Value::as_str)
            {
                Some(tag) if !tag.is_empty() => tagged.entry(tag.to_owned()).or_default().push(req),
                _ => untagged.push(req),
            }
        }
    }

    for (sort_order, request) in (0_i64..).zip(&mut untagged) {
        request.sort_order = sort_order;
    }
    let groups = tagged
        .into_iter()
        .enumerate()
        .map(|(i, (name, mut requests))| {
            let id = uuid::Uuid::new_v4().to_string();
            requests.sort_by(|a, b| a.name.cmp(&b.name));
            for (sort_order, request) in (0_i64..).zip(&mut requests) {
                request.group_id = Some(id.clone());
                request.sort_order = sort_order;
            }
            ImportedGroup {
                id,
                parent_id: col_id.to_owned(),
                parent_is_collection: true,
                name,
                sort_order: i64::try_from(i).unwrap_or(i64::MAX),
                requests,
                groups: Vec::new(),
            }
        })
        .collect();
    (untagged, groups)
}

fn build_operation_request(
    root: &Value,
    base_url: &str,
    path: &str,
    op: &Value,
    path_params: &[Value],
) -> (String, Vec<KeyValue>, Vec<KeyValue>) {
    let mut params: Vec<(String, String, Value)> = Vec::new();
    let raw: Vec<&Value> = path_params
        .iter()
        .chain(
            op.get("parameters")
                .and_then(Value::as_array)
                .into_iter()
                .flatten(),
        )
        .map(|p| deref(root, p))
        .collect();
    for p in raw {
        let Some(location) = p.get("in").and_then(Value::as_str) else {
            continue;
        };
        let name = p.get("name").and_then(Value::as_str).unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let key = (location.to_owned(), name.to_owned());
        match params
            .iter()
            .position(|(l, n, _)| l == &key.0 && n == &key.1)
        {
            Some(i) => params[i] = (key.0, key.1, p.clone()),
            None => params.push((key.0, key.1, p.clone())),
        }
    }

    let mut url_path = path.to_owned();
    for (location, name, p) in &params {
        if location == "path" {
            let value = param_value(p).unwrap_or_else(|| format!("{{{{{name}}}}}"));
            url_path = url_path.replace(&format!("{{{name}}}"), &value);
        }
    }
    let mut url = format!("{base_url}{url_path}");

    let mut query = Vec::new();
    let mut headers = Vec::new();
    for (location, name, p) in params {
        let enabled = p.get("required").and_then(Value::as_bool).unwrap_or(false);
        let row = row(name, param_value(&p).unwrap_or_default(), enabled);
        match location.as_str() {
            "query" => query.push(row),
            "header" => headers.push(row),
            _ => {}
        }
    }

    let pairs: Vec<String> = query
        .iter()
        .filter(|p| p.enabled && !p.key.is_empty())
        .map(|p| format!("{}={}", percent_encode(&p.key), percent_encode(&p.value)))
        .collect();
    if !pairs.is_empty() {
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str(&pairs.join("&"));
    }
    (url, query, headers)
}

fn row(key: String, value: String, enabled: bool) -> KeyValue {
    KeyValue {
        id: uuid::Uuid::new_v4().to_string(),
        key,
        value,
        enabled,
    }
}

fn param_value(p: &Value) -> Option<String> {
    let value = p
        .get("example")
        .or_else(|| p.get("default"))
        .or_else(|| p.get("schema").and_then(|s| s.get("default")))
        .or_else(|| p.get("schema").and_then(|s| s.get("example")))
        .or_else(|| {
            p.get("schema")
                .and_then(|s| s.get("enum"))
                .and_then(Value::as_array)
                .and_then(|e| e.first())
        })?;
    value_to_text(value)
}

fn value_to_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Null => Some(String::new()),
        _ => serde_json::to_string_pretty(v).ok(),
    }
}

fn apply_security(root: &Value, op: &Value, req: &mut SavedRequest, outcome: &mut ImportOutcome) {
    let security = op.get("security").or_else(|| root.get("security"));
    let Some(requirements) = security.and_then(Value::as_array) else {
        return;
    };
    let Some(requirement) = requirements.first().and_then(Value::as_object) else {
        return;
    };
    let schemes = root
        .get("components")
        .and_then(|c| c.get("securitySchemes"))
        .or_else(|| root.get("securityDefinitions"))
        .and_then(Value::as_object);
    let Some(schemes) = schemes else {
        return;
    };

    let mut unsupported = Vec::new();
    for name in requirement.keys() {
        let Some(scheme) = schemes.get(name) else {
            continue;
        };
        if apply_scheme(scheme, req) {
            return;
        }
        unsupported.push(scheme_label(scheme));
    }
    if let Some(label) = unsupported.first() {
        outcome.warnings.push(format!(
            "\"{}\" uses {label} auth, which Rustman can't send, so it was imported without auth",
            req.name
        ));
    }
}

fn apply_scheme(scheme: &Value, req: &mut SavedRequest) -> bool {
    let kind = scheme
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let http_scheme = scheme
        .get("scheme")
        .and_then(Value::as_str)
        .unwrap_or_default();
    match (kind, http_scheme) {
        ("http", scheme) if scheme.eq_ignore_ascii_case("bearer") => set_bearer(req),
        ("http", scheme) if scheme.eq_ignore_ascii_case("basic") => set_basic(req),
        ("basic", _) => set_basic(req),
        ("oauth2" | "openIdConnect", _) => set_bearer(req),
        ("apiKey", _) => set_api_key(scheme, req),
        _ => return false,
    }
    true
}

fn set_bearer(req: &mut SavedRequest) {
    req.auth_type = AuthType::Bearer;
    "{{token}}".clone_into(&mut req.bearer_token);
}

fn set_basic(req: &mut SavedRequest) {
    req.auth_type = AuthType::Basic;
    "{{username}}".clone_into(&mut req.basic_user);
    "{{password}}".clone_into(&mut req.basic_pass);
}

fn set_api_key(scheme: &Value, req: &mut SavedRequest) {
    req.auth_type = AuthType::ApiKey;
    scheme
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .clone_into(&mut req.api_key_name);
    "{{apiKey}}".clone_into(&mut req.api_key_value);
    req.api_key_location = if scheme.get("in").and_then(Value::as_str) == Some("query") {
        ApiKeyLocation::Query
    } else {
        ApiKeyLocation::Header
    };
}

fn scheme_label(scheme: &Value) -> String {
    let kind = scheme.get("type").and_then(Value::as_str).unwrap_or("an");
    match scheme.get("scheme").and_then(Value::as_str) {
        Some(http_scheme) if kind == "http" && !http_scheme.is_empty() => http_scheme.to_owned(),
        _ => kind.to_owned(),
    }
}

struct SchemaWalk<'a> {
    root: &'a Value,
    open: Vec<&'a str>,
    budget: usize,
}

impl<'a> SchemaWalk<'a> {
    fn new(root: &'a Value) -> Self {
        Self {
            root,
            open: Vec::new(),
            budget: MAX_SCHEMA_NODES,
        }
    }

    fn build(mut self, schema: Option<&'a Value>) -> String {
        let Some(schema) = schema else {
            return String::new();
        };
        let example = self.example(schema, 0);
        if example.is_null() {
            String::new()
        } else {
            serde_json::to_string_pretty(&example).unwrap_or_default()
        }
    }

    fn example(&mut self, schema: &'a Value, depth: usize) -> Value {
        if depth >= MAX_SCHEMA_DEPTH || self.budget == 0 {
            return Value::Null;
        }
        self.budget -= 1;
        let Some(reference) = schema.get("$ref").and_then(Value::as_str) else {
            return self.resolved_example(schema, depth);
        };
        if self.open.contains(&reference) {
            return Value::Null;
        }
        let target = deref(self.root, schema);
        self.open.push(reference);
        let example = self.resolved_example(target, depth);
        self.open.pop();
        example
    }

    fn resolved_example(&mut self, schema: &'a Value, depth: usize) -> Value {
        if let Some(example) = schema.get("example").or_else(|| schema.get("default")) {
            return example.clone();
        }
        if let Some(all_of) = schema.get("allOf").and_then(Value::as_array) {
            let mut props = Map::new();
            for part in all_of {
                if let Value::Object(fields) = self.example(part, depth + 1) {
                    props.extend(fields);
                }
            }
            if !props.is_empty() {
                return Value::Object(props);
            }
        }
        for key in ["anyOf", "oneOf"] {
            if let Some(options) = schema.get(key).and_then(Value::as_array)
                && let Some(first) = options.first()
            {
                let example = self.example(first, depth + 1);
                if !example.is_null() {
                    return example;
                }
            }
        }
        if let Some(first) = schema
            .get("enum")
            .and_then(Value::as_array)
            .and_then(|e| e.first())
        {
            return first.clone();
        }
        match schema.get("type").and_then(Value::as_str) {
            Some("object") => {
                let mut props = Map::new();
                if let Some(fields) = schema.get("properties").and_then(Value::as_object) {
                    for (key, value) in fields {
                        props.insert(key.clone(), self.example(value, depth + 1));
                    }
                }
                Value::Object(props)
            }
            Some("array") => schema.get("items").map_or_else(
                || Value::Array(Vec::new()),
                |items| Value::Array(vec![self.example(items, depth + 1)]),
            ),
            Some("string") => Value::String("string".to_owned()),
            Some("number" | "integer") => Value::Number(serde_json::Number::from(0)),
            Some("boolean") => Value::Bool(false),
            _ => Value::Null,
        }
    }
}

#[cfg(test)]
mod tests {
    use rustman_core::domain::request::ApiKeyLocation;

    use super::*;

    fn requests(spec: &str) -> Vec<SavedRequest> {
        let outcome = super::import(spec).expect("spec imports");
        outcome.collections[0]
            .all_requests()
            .into_iter()
            .cloned()
            .collect()
    }

    #[test]
    fn unsupported_methods_import_as_get_with_a_warning() {
        let spec = r#"{"openapi": "3.0.0", "info": {"title": "T"},
            "paths": {"/debug": {"trace": {"summary": "Trace it"}}}}"#;
        let outcome = super::import(spec).unwrap();
        let req = &outcome.collections[0].all_requests()[0];
        assert_eq!(req.method, HttpMethod::Get);
        assert_eq!(
            outcome.warnings,
            ["TRACE /debug uses a method Rustman can't send, so it was imported as GET"]
        );
    }

    #[test]
    fn operation_ids_are_kept_by_request_id() {
        let spec = r#"{"openapi": "3.0.0", "info": {"title": "T"}, "paths": {
            "/pets": {"get": {"operationId": "listPets", "summary": "List"}, "post": {}}}}"#;
        let outcome = super::import(spec).unwrap();
        let requests = outcome.collections[0].all_requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(outcome.operation_ids.len(), 1);
        assert!(outcome.operation_ids.contains_key(&requests[0].id));
    }

    #[test]
    fn refs_all_of_any_of_and_enum_build_a_request_body() {
        let spec = r##"{
            "openapi": "3.0.0",
            "info": {"title": "T"},
            "paths": {"/items": {"post": {"requestBody": {"content": {
                "application/json": {"schema": {"$ref": "#/components/schemas/Root"}}
            }}}}},
            "components": {"schemas": {
                "Base": {"type": "object", "properties": {"id": {"type": "integer"}}},
                "Root": {"allOf": [
                    {"$ref": "#/components/schemas/Base"},
                    {"type": "object", "properties": {
                        "kind": {"enum": ["one", "two"]},
                        "extra": {"anyOf": [{"type": "string"}, {"type": "number"}]}
                    }}
                ]}
            }}
        }"##;
        let req = &requests(spec)[0];
        assert_eq!(req.body_type, BodyType::Json);
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["id"], 0);
        assert_eq!(body["kind"], "one");
        assert_eq!(body["extra"], "string");
    }

    #[test]
    fn a_schema_that_refers_to_itself_stops_instead_of_fanning_out() {
        let properties: Vec<String> = (0..8)
            .map(|i| format!(r##""p{i}": {{"$ref": "#/components/schemas/Node"}}"##))
            .collect();
        let spec = format!(
            r##"{{"openapi": "3.0.0", "info": {{"title": "T"}},
            "paths": {{"/nodes": {{"post": {{"requestBody": {{"content": {{
                "application/json": {{"schema": {{"$ref": "#/components/schemas/Node"}}}}
            }}}}}}}}}},
            "components": {{"schemas": {{"Node": {{"type": "object", "properties": {{
                "name": {{"type": "string"}}, {}
            }}}}}}}}}}"##,
            properties.join(", ")
        );
        let req = &requests(&spec)[0];
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["name"], "string");
        // The second visit to `Node` is where the example stops.
        assert_eq!(body["p0"], Value::Null);
        assert!(req.body.len() < 1_000, "{} bytes", req.body.len());
    }

    #[test]
    fn a_ref_to_a_shared_request_body_is_resolved() {
        let spec = r##"{
            "openapi": "3.0.0", "info": {"title": "T"},
            "paths": {"/pets": {"post": {
                "requestBody": {"$ref": "#/components/requestBodies/Pet"}
            }}},
            "components": {"requestBodies": {"Pet": {"content": {"application/json": {
                "schema": {"type": "object", "properties": {"name": {"type": "string"}}}
            }}}}}
        }"##;
        let req = &requests(spec)[0];
        assert_eq!(req.body_type, BodyType::Json);
        assert!(req.body.contains("name"), "{}", req.body);
    }

    #[test]
    fn a_form_body_becomes_form_fields() {
        let spec = r#"{
            "openapi": "3.0.0", "info": {"title": "T"},
            "paths": {"/upload": {"post": {"requestBody": {"content": {
                "multipart/form-data": {"schema": {"type": "object", "properties": {
                    "file": {"type": "string", "format": "binary"},
                    "note": {"type": "string", "example": "a caption"}
                }}}
            }}}}}
        }"#;
        let req = &requests(spec)[0];
        assert_eq!(req.body_type, BodyType::FormData);
        assert!(req.body.is_empty());
        let fields = &req.form_data_fields;
        assert_eq!(fields.len(), 2);
        let file = fields.iter().find(|f| f.key == "file").unwrap();
        assert_eq!(file.field_type, FormFieldType::File);
        let note = fields.iter().find(|f| f.key == "note").unwrap();
        assert_eq!(note.field_type, FormFieldType::Text);
        assert_eq!(note.value, "a caption");
    }

    #[test]
    fn swagger_form_data_params_become_form_fields() {
        let spec = r#"{
            "swagger": "2.0", "info": {"title": "T"}, "host": "api.example.com",
            "paths": {"/upload": {"post": {"parameters": [
                {"name": "file", "in": "formData", "type": "file"},
                {"name": "note", "in": "formData", "type": "string", "default": "hi"}
            ]}}}
        }"#;
        let req = &requests(spec)[0];
        assert_eq!(req.body_type, BodyType::FormData);
        assert_eq!(req.form_data_fields.len(), 2);
        assert_eq!(req.form_data_fields[0].field_type, FormFieldType::File);
        assert_eq!(req.form_data_fields[1].value, "hi");
        // A form parameter is the body, not a query or header row.
        assert!(req.params.is_empty() && req.headers.is_empty());
    }

    #[test]
    fn a_json_media_type_wins_over_the_others_and_xml_keeps_its_type() {
        let both = r#"{
            "openapi": "3.0.0", "info": {"title": "T"},
            "paths": {"/pets": {"post": {"requestBody": {"content": {
                "application/xml": {"example": "<pet/>"},
                "application/vnd.api+json": {"schema": {"type": "object",
                    "properties": {"name": {"type": "string"}}}}
            }}}}}
        }"#;
        let req = &requests(both)[0];
        assert_eq!(req.body_type, BodyType::Json);
        assert!(req.body.contains("name"));
        assert!(!req.headers.iter().any(|h| h.key == "Content-Type"));

        let xml_only = r#"{
            "openapi": "3.0.0", "info": {"title": "T"},
            "paths": {"/pets": {"post": {"requestBody": {"content": {
                "application/xml": {"example": "<pet/>"}
            }}}}}
        }"#;
        let req = &requests(xml_only)[0];
        assert_eq!(req.body_type, BodyType::Text);
        assert_eq!(req.body, "<pet/>");
        let content_type = req
            .headers
            .iter()
            .find(|h| h.key == "Content-Type")
            .expect("the media type is sent");
        assert_eq!(content_type.value, "application/xml");
        assert!(content_type.enabled);
    }

    #[test]
    fn path_level_and_ref_params_are_merged_into_a_request() {
        let spec = r##"{
            "openapi": "3.0.0",
            "info": {"title": "T"},
            "paths": {"/owners/{ownerId}/pets": {
                "parameters": [
                    {"$ref": "#/components/parameters/Owner"},
                    {"name": "trace", "in": "header", "required": true, "schema": {"type": "string"}}
                ],
                "get": {"parameters": [
                    {"name": "limit", "in": "query", "schema": {"type": "integer"}}
                ]}
            }},
            "components": {"parameters": {"Owner": {
                "name": "ownerId", "in": "path", "required": true,
                "schema": {"type": "string"}, "example": "42"
            }}}
        }"##;
        let req = &requests(spec)[0];
        assert_eq!(req.url, "{{baseUrl}}/owners/42/pets");
        assert_eq!(req.params.len(), 1);
        assert_eq!(req.params[0].key, "limit");
        assert!(!req.params[0].enabled);
        assert_eq!(req.headers.len(), 1);
        assert!(req.headers[0].enabled);
    }

    #[test]
    fn operation_params_override_path_level_params() {
        let spec = r#"{
            "openapi": "3.0.0", "info": {"title": "T"},
            "paths": {"/pets": {
                "parameters": [{"name": "q", "in": "query", "required": true, "example": "old"}],
                "get": {"parameters": [{"name": "q", "in": "query", "example": "new"}]}
            }}
        }"#;
        let req = &requests(spec)[0];
        assert_eq!(req.params.len(), 1);
        assert_eq!(req.params[0].value, "new");
        assert!(!req.params[0].enabled);
    }

    #[test]
    fn tags_become_folders_and_servers_become_environments() {
        let spec = r#"{
            "openapi": "3.0.0", "info": {"title": "T"},
            "servers": [
                {"url": "https://api.example.com/v1", "description": "Prod"},
                {"url": "https://dev.example.com/v1", "description": "Dev"}
            ],
            "paths": {
                "/a": {"get": {"tags": ["Alpha"], "summary": "A"}},
                "/b": {"get": {"tags": ["Beta"], "summary": "B"}},
                "/c": {"get": {"summary": "C"}}
            }
        }"#;
        let outcome = super::import(spec).unwrap();
        let collection = &outcome.collections[0];
        assert_eq!(collection.groups.len(), 2);
        assert_eq!(collection.groups[0].name, "Alpha");
        assert_eq!(collection.groups[1].name, "Beta");
        assert_eq!(collection.requests.len(), 1);
        assert!(
            collection
                .all_requests()
                .iter()
                .all(|r| r.url.starts_with("{{baseUrl}}"))
        );
        assert_eq!(outcome.environments.len(), 2);
        assert_eq!(outcome.environments[0].name, "T: Prod");
        assert_eq!(
            outcome.environments[0].variables["baseUrl"],
            "https://api.example.com/v1"
        );
        assert_eq!(
            outcome.environments[1].variables["baseUrl"],
            "https://dev.example.com/v1"
        );
    }

    #[test]
    fn requests_inside_folders_carry_their_folder_group_id() {
        let spec = r#"{
            "openapi": "3.0.0", "info": {"title": "T"},
            "paths": {
                "/a": {"get": {"tags": ["Alpha"], "summary": "A"}},
                "/b": {"get": {"tags": ["Alpha"], "summary": "B"}},
                "/c": {"get": {"summary": "C"}}
            }
        }"#;
        let outcome = super::import(spec).unwrap();
        let ic = &outcome.collections[0];
        assert!(ic.requests.iter().all(|r| r.group_id.is_none()));
        for group in ic.all_groups() {
            assert_eq!(
                (group.parent_id.as_str(), group.parent_is_collection),
                (ic.collection.id.as_str(), true),
                "{}",
                group.name
            );
            for request in &group.requests {
                assert_eq!(
                    request.group_id.as_deref(),
                    Some(group.id.as_str()),
                    "{} in {}",
                    request.name,
                    group.name
                );
            }
        }
        let orders: Vec<i64> = ic.groups[0].requests.iter().map(|r| r.sort_order).collect();
        assert_eq!(orders, [0, 1]);
    }

    #[test]
    fn security_schemes_become_request_auth() {
        let spec = r#"{
            "openapi": "3.0.0", "info": {"title": "T"},
            "components": {"securitySchemes": {
                "BearerAuth": {"type": "http", "scheme": "bearer"}
            }},
            "security": [{"BearerAuth": []}],
            "paths": {"/a": {"get": {}}}
        }"#;
        let req = &requests(spec)[0];
        assert_eq!(req.auth_type, AuthType::Bearer);
        assert_eq!(req.bearer_token, "{{token}}");

        let api_key = r#"{
            "swagger": "2.0", "info": {"title": "T"}, "host": "api.example.com",
            "securityDefinitions": {"Key": {"type": "apiKey", "name": "X-Key", "in": "query"}},
            "security": [{"Key": []}],
            "paths": {"/a": {"get": {}}}
        }"#;
        let req = &requests(api_key)[0];
        assert_eq!(req.auth_type, AuthType::ApiKey);
        assert_eq!(req.api_key_name, "X-Key");
        assert_eq!(req.api_key_location, ApiKeyLocation::Query);
    }

    #[test]
    fn oas3_http_basic_oauth2_and_oidc_become_request_auth() {
        let spec = r#"{
            "openapi": "3.0.0", "info": {"title": "T"},
            "components": {"securitySchemes": {
                "basicAuth": {"type": "http", "scheme": "Basic"},
                "oauth": {"type": "oauth2", "flows": {}},
                "oidc": {"type": "openIdConnect", "openIdConnectUrl": "https://id.example.com"}
            }},
            "paths": {
                "/a": {"get": {"summary": "A", "security": [{"basicAuth": []}]}},
                "/b": {"get": {"summary": "B", "security": [{"oauth": []}]}},
                "/c": {"get": {"summary": "C", "security": [{"oidc": []}]}}
            }
        }"#;
        let outcome = super::import(spec).unwrap();
        let requests = outcome.collections[0].all_requests();
        assert_eq!(requests[0].auth_type, AuthType::Basic);
        assert_eq!(requests[0].basic_user, "{{username}}");
        assert_eq!(requests[0].basic_pass, "{{password}}");
        assert_eq!(requests[1].auth_type, AuthType::Bearer);
        assert_eq!(requests[1].bearer_token, "{{token}}");
        assert_eq!(requests[2].auth_type, AuthType::Bearer);
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
    }

    #[test]
    fn a_scheme_rustman_cant_send_warns_once_by_its_name() {
        let spec = r#"{
            "openapi": "3.0.0", "info": {"title": "T"},
            "components": {"securitySchemes": {
                "digestAuth": {"type": "http", "scheme": "digest"},
                "bearerAuth": {"type": "http", "scheme": "bearer"}
            }},
            "paths": {
                "/a": {"get": {"summary": "A", "security": [{"digestAuth": []}]}},
                "/b": {"get": {"summary": "B",
                    "security": [{"digestAuth": [], "bearerAuth": []}]}}
            }
        }"#;
        let outcome = super::import(spec).unwrap();
        let requests = outcome.collections[0].all_requests();
        assert_eq!(requests[0].auth_type, AuthType::None);
        // A requirement its second scheme satisfies is not a warning.
        assert_eq!(requests[1].auth_type, AuthType::Bearer);
        assert_eq!(
            outcome.warnings,
            ["\"A\" uses digest auth, which Rustman can't send, so it was imported without auth"]
        );
    }

    #[test]
    fn real_petstore_oas3() {
        let spec = include_str!("../../tests/fixtures/petstore-oas3.json");
        let outcome = super::import(spec).expect("OAS3 Petstore imports");
        assert_eq!(outcome.collections[0].collection.name, "Swagger Petstore");
        let requests = outcome.collections[0].all_requests();
        assert!(requests.len() >= 2);
        assert!(requests[0].url.starts_with("{{baseUrl}}"));
        assert!(outcome.environments[0].variables["baseUrl"].contains("petstore.swagger.io"));
    }

    #[test]
    fn real_openapi_generator_sample() {
        let spec = include_str!("../../tests/fixtures/storefront-oas3.json");
        let outcome = super::import(spec).expect("Storefront OAS3 imports");
        assert_eq!(outcome.collections[0].collection.name, "E-commerce API");
        assert!(outcome.collections[0].all_requests().len() >= 3);
        assert!(
            outcome.collections[0]
                .all_requests()
                .iter()
                .any(|r| r.auth_type == AuthType::Bearer)
        );
    }

    #[test]
    fn real_petstore_swagger2() {
        let spec = include_str!("../../tests/fixtures/petstore-swagger2.json");
        let requests = requests(spec);
        assert!(requests.len() > 10);
        assert!(
            requests
                .iter()
                .any(|r| r.url.contains("petstore.swagger.io"))
        );
    }

    #[test]
    fn openapi_v3_simple() {
        let spec = r#"
openapi: "3.0.0"
info:
  title: Pet Store
  version: "1.0"
paths:
  /pets:
    get:
      summary: List all pets
      parameters:
        - name: limit
          in: query
          schema:
            type: integer
      responses:
        "200":
          description: OK
    post:
      summary: Create a pet
      requestBody:
        content:
          application/json:
            schema:
              type: object
              properties:
                name:
                  type: string
                species:
                  type: string
      responses:
        "201":
          description: Created
  /pets/{id}:
    get:
      summary: Get pet by ID
      parameters:
        - name: id
          in: path
          required: true
          schema:
            type: string
      responses:
        "200":
          description: OK
"#;
        let requests = requests(spec);
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[1].body_type, BodyType::Json);
        assert!(requests[1].body.contains("name"));
        assert!(requests[2].url.contains("/pets/{{id}}"));
    }

    #[test]
    fn swagger_v2_simple() {
        let json = r#"{
  "swagger": "2.0",
  "info": { "title": "User API", "version": "1.0" },
  "host": "api.example.com",
  "basePath": "/v1",
  "paths": {
    "/users": {
      "get": {
        "summary": "List users",
        "parameters": [
          { "name": "page", "in": "query", "type": "integer", "required": false }
        ],
        "responses": { "200": { "description": "OK" } }
      }
    }
  }
}"#;
        let requests = requests(json);
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0]
                .url
                .starts_with("https://api.example.com/v1/users")
        );
    }

    #[test]
    fn rejects_invalid_json() {
        let err = super::import("not json").unwrap_err();
        assert!(err.contains("JSON") || err.contains("YAML"));
    }
}
