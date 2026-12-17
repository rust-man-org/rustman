//! Parser for Bruno's classic `.bru` format (requests, `collection.bru`,
//! `folder.bru`, and `environments/*.bru`).
//!
//! Operates in a single linear pass over lines and never panics on malformed
//! input.

use std::collections::HashMap;

use super::model::{
    BrunoAuth, BrunoBody, BrunoEnvironment, BrunoFormField, BrunoHeader, BrunoParam, BrunoRequest,
    normalize_text, parse_api_key_location,
};

/// A single `key: value` entry inside a `.bru` dictionary block.
#[derive(Debug, Clone)]
pub(super) struct BruEntry {
    pub(super) key: String,
    pub(super) value: String,
    pub(super) disabled: bool,
}

/// Raw parsed blocks of a `.bru` file.
#[derive(Debug, Default)]
pub(super) struct BruDocument {
    /// Dictionary/KV blocks keyed by block name (e.g. `meta`, `headers`).
    pub(super) kv_blocks: HashMap<String, Vec<BruEntry>>,
    /// Raw text blocks keyed by block name (e.g. `body:json`, `tests`, `docs`).
    pub(super) raw_blocks: HashMap<String, String>,
    /// Array blocks keyed by block name (e.g. `vars:secret`).
    pub(super) array_blocks: HashMap<String, Vec<String>>,
}

const RAW_BLOCK_NAMES: &[&str] = &[
    "body:json",
    "body:text",
    "body:xml",
    "body:sparql",
    "body:graphql",
    "body:graphql:vars",
    "script:pre-request",
    "script:post-response",
    "tests",
    "docs",
];

const HTTP_METHOD_BLOCKS: &[&str] = &[
    "get", "post", "put", "patch", "delete", "head", "options", "http",
];

/// Parses any `.bru` file into its constituent blocks.
pub(super) fn parse_bru(input: &str) -> BruDocument {
    let normalized = normalize_text(input);
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut doc = BruDocument::default();
    let mut idx = 0;

    while idx < lines.len() {
        let line = lines[idx];
        idx += 1;

        let Some((name, kind, inline_empty)) = parse_block_header(line) else {
            continue;
        };
        if inline_empty {
            match kind {
                BlockKind::Brace if is_raw_block(name) => {
                    doc.raw_blocks.insert(name.to_owned(), String::new());
                }
                BlockKind::Brace => {
                    doc.kv_blocks.entry(name.to_owned()).or_default();
                }
                BlockKind::Bracket => {
                    doc.array_blocks.entry(name.to_owned()).or_default();
                }
            }
            continue;
        }

        let body_lines = collect_block_lines(&lines, &mut idx, kind);
        match kind {
            BlockKind::Brace if is_raw_block(name) => {
                doc.raw_blocks
                    .insert(name.to_owned(), dedent_raw_block(&body_lines));
            }
            BlockKind::Brace => {
                let entries = parse_kv_lines(&body_lines);
                doc.kv_blocks
                    .entry(name.to_owned())
                    .or_default()
                    .extend(entries);
            }
            BlockKind::Bracket => {
                let items = parse_array_lines(&body_lines);
                doc.array_blocks
                    .entry(name.to_owned())
                    .or_default()
                    .extend(items);
            }
        }
    }

    doc
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Brace,
    Bracket,
}

fn is_raw_block(name: &str) -> bool {
    RAW_BLOCK_NAMES.contains(&name)
}

/// Recognizes a top-level block opening at column 0:
/// `<name> {`, `<name> {}`, `<name> [`, or `<name> []`.
fn parse_block_header(line: &str) -> Option<(&str, BlockKind, bool)> {
    if line.is_empty() || line.starts_with([' ', '\t']) {
        return None;
    }
    let trimmed = line.trim_end();
    let (head, kind, empty) = if let Some(h) = trimmed.strip_suffix("{}") {
        (h, BlockKind::Brace, true)
    } else if let Some(h) = trimmed.strip_suffix('{') {
        (h, BlockKind::Brace, false)
    } else if let Some(h) = trimmed.strip_suffix("[]") {
        (h, BlockKind::Bracket, true)
    } else {
        let h = trimmed.strip_suffix('[')?;
        (h, BlockKind::Bracket, false)
    };
    let name = head.trim();
    if name.is_empty() || !is_valid_block_name(name) {
        return None;
    }
    Some((name, kind, empty))
}

fn is_valid_block_name(name: &str) -> bool {
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_'))
}

/// Collects lines belonging to an open block until a matching closing
/// delimiter (`}` or `]`) at column 0, respecting `'''` multiline fences.
fn collect_block_lines<'a>(lines: &[&'a str], idx: &mut usize, kind: BlockKind) -> Vec<&'a str> {
    let close_char = match kind {
        BlockKind::Brace => '}',
        BlockKind::Bracket => ']',
    };
    let mut out = Vec::new();
    let mut in_triple_quote = false;

    while *idx < lines.len() {
        let line = lines[*idx];
        *idx += 1;

        if in_triple_quote {
            if line.trim() == "'''" {
                in_triple_quote = false;
            }
            out.push(line);
            continue;
        }

        if line.starts_with(close_char) && line[1..].trim().is_empty() {
            break;
        }

        let trimmed = line.trim();
        if trimmed.ends_with("'''")
            && trimmed
                .strip_suffix("'''")
                .is_some_and(|before| before.trim_end().ends_with(':'))
        {
            in_triple_quote = true;
        }

        out.push(line);
    }
    out
}

/// Removes Bruno's standard 2-space block indentation from raw block lines.
fn dedent_raw_block(lines: &[&str]) -> String {
    lines
        .iter()
        .map(|line| line.strip_prefix("  ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parses lines inside a `{ ... }` KV block, skipping `@<type>` annotations
/// and supporting `~key: val` disabled entries and `'''` multiline values.
fn parse_kv_lines(lines: &[&str]) -> Vec<BruEntry> {
    let mut entries = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];
        i += 1;

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Skip Bruno type annotations such as `@number`, `@string`, `@boolean`.
        if trimmed.starts_with('@') && !trimmed.contains(':') {
            continue;
        }
        let Some((raw_key, raw_val)) = trimmed.split_once(':') else {
            continue;
        };
        let raw_key = raw_key.trim();
        let (disabled, key) = match raw_key.strip_prefix('~') {
            Some(rest) => (true, rest.trim()),
            None => (false, raw_key),
        };
        if key.is_empty() {
            continue;
        }

        let val_trimmed = raw_val.trim();
        let value = if val_trimmed == "'''" {
            collect_multiline_value(lines, &mut i)
        } else {
            val_trimmed.to_owned()
        };

        entries.push(BruEntry {
            key: key.to_owned(),
            value,
            disabled,
        });
    }

    entries
}

fn collect_multiline_value(lines: &[&str], idx: &mut usize) -> String {
    let mut collected = Vec::new();
    while *idx < lines.len() {
        let line = lines[*idx];
        *idx += 1;
        if line.trim() == "'''" {
            break;
        }
        collected.push(line);
    }
    let min_indent = collected
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    collected
        .into_iter()
        .map(|l| {
            if l.len() >= min_indent && l.as_bytes()[..min_indent].iter().all(|&b| b == b' ') {
                &l[min_indent..]
            } else {
                l.trim_start()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parses a `[ ... ]` block (such as `vars:secret [...]`) into bare item names.
fn parse_array_lines(lines: &[&str]) -> Vec<String> {
    let mut items = Vec::new();
    for line in lines {
        let trimmed = line.trim().trim_end_matches(',').trim();
        if trimmed.is_empty() || trimmed.starts_with('~') {
            continue;
        }
        items.push(trimmed.to_owned());
    }
    items
}

impl BruDocument {
    pub(super) fn kv_get(&self, block: &str, key: &str) -> Option<&str> {
        self.kv_blocks.get(block)?.iter().find_map(|e| {
            (!e.disabled && e.key.eq_ignore_ascii_case(key)).then_some(e.value.as_str())
        })
    }

    pub(super) fn meta_name(&self) -> Option<&str> {
        self.kv_get("meta", "name").filter(|s| !s.is_empty())
    }

    pub(super) fn meta_seq(&self) -> Option<i64> {
        self.kv_get("meta", "seq")?.parse::<i64>().ok()
    }

    pub(super) fn headers(&self) -> Vec<BrunoHeader> {
        self.kv_blocks
            .get("headers")
            .into_iter()
            .flatten()
            .map(|e| BrunoHeader {
                key: e.key.clone(),
                value: e.value.clone(),
                disabled: e.disabled,
            })
            .collect()
    }

    pub(super) fn pre_request_vars(&self) -> Vec<(String, String)> {
        self.kv_blocks
            .get("vars:pre-request")
            .into_iter()
            .flatten()
            .filter(|e| !e.disabled)
            .map(|e| (e.key.clone(), e.value.clone()))
            .collect()
    }

    pub(super) fn has_scripts_or_tests(&self) -> bool {
        let has_raw = |name: &str| {
            self.raw_blocks
                .get(name)
                .is_some_and(|s| !s.trim().is_empty())
        };
        let has_assert = self
            .kv_blocks
            .get("assert")
            .is_some_and(|entries| !entries.is_empty());
        has_raw("script:pre-request")
            || has_raw("script:post-response")
            || has_raw("tests")
            || has_assert
    }

    /// Finds the HTTP verb block (`get`, `post`, ..., `http`) if present.
    pub(super) fn http_block(&self) -> Option<(&'static str, &[BruEntry])> {
        for &verb in HTTP_METHOD_BLOCKS {
            if let Some(entries) = self.kv_blocks.get(verb) {
                return Some((verb, entries.as_slice()));
            }
        }
        None
    }

    /// Extracts auth configuration from `auth` block / HTTP block's `auth` key
    /// plus `auth:<scheme>` blocks.
    pub(super) fn extract_auth(&self, explicit_mode: Option<&str>) -> BrunoAuth {
        let mode = explicit_mode
            .or_else(|| self.kv_get("auth", "mode"))
            .map(str::to_ascii_lowercase);

        match mode.as_deref() {
            None => self.infer_auth_from_blocks(),
            Some("inherit") => BrunoAuth::Inherit,
            Some("none" | "noauth") => BrunoAuth::None,
            Some("bearer") => self.extract_bearer(),
            Some("basic") => self.extract_basic(),
            Some("apikey") => self.extract_apikey(),
            Some(other) => BrunoAuth::Unsupported(other.to_owned()),
        }
    }

    fn infer_auth_from_blocks(&self) -> BrunoAuth {
        if self.kv_blocks.contains_key("auth:bearer") {
            self.extract_bearer()
        } else if self.kv_blocks.contains_key("auth:basic") {
            self.extract_basic()
        } else if self.kv_blocks.contains_key("auth:apikey") {
            self.extract_apikey()
        } else {
            for key in self.kv_blocks.keys() {
                if let Some(scheme) = key.strip_prefix("auth:") {
                    return BrunoAuth::Unsupported(scheme.to_owned());
                }
            }
            BrunoAuth::Inherit
        }
    }

    fn extract_bearer(&self) -> BrunoAuth {
        BrunoAuth::Bearer {
            token: self.kv_get("auth:bearer", "token").unwrap_or("").to_owned(),
        }
    }

    fn extract_basic(&self) -> BrunoAuth {
        BrunoAuth::Basic {
            username: self
                .kv_get("auth:basic", "username")
                .unwrap_or("")
                .to_owned(),
            password: self
                .kv_get("auth:basic", "password")
                .unwrap_or("")
                .to_owned(),
        }
    }

    fn extract_apikey(&self) -> BrunoAuth {
        BrunoAuth::ApiKey {
            key: self.kv_get("auth:apikey", "key").unwrap_or("").to_owned(),
            value: self.kv_get("auth:apikey", "value").unwrap_or("").to_owned(),
            location: parse_api_key_location(self.kv_get("auth:apikey", "placement")),
        }
    }

    /// Extracts the body based on the HTTP block's `body` key (or inferred from
    /// present `body:*` blocks).
    pub(super) fn extract_body(&self, body_mode: Option<&str>) -> BrunoBody {
        let mode = body_mode.map(str::to_ascii_lowercase);
        match mode.as_deref() {
            Some("none") => BrunoBody::None,
            Some("json") => BrunoBody::Json(self.raw_block("body:json")),
            Some("text") => BrunoBody::Text(self.raw_block("body:text")),
            Some("xml") => BrunoBody::Text(self.raw_block("body:xml")),
            Some("sparql") => BrunoBody::Text(self.raw_block("body:sparql")),
            Some("graphql") => BrunoBody::GraphQl {
                query: self.raw_block("body:graphql"),
                variables: self.raw_block("body:graphql:vars"),
            },
            Some("formurlencoded" | "form-urlencoded") => {
                BrunoBody::FormUrlEncoded(self.extract_form_urlencoded())
            }
            Some("multipartform" | "multipart-form") => {
                BrunoBody::MultipartForm(self.extract_multipart_form())
            }
            Some("file") => BrunoBody::File,
            _ => self.infer_body_from_blocks(),
        }
    }

    fn infer_body_from_blocks(&self) -> BrunoBody {
        if self.raw_blocks.contains_key("body:json") {
            BrunoBody::Json(self.raw_block("body:json"))
        } else if self.raw_blocks.contains_key("body:graphql") {
            BrunoBody::GraphQl {
                query: self.raw_block("body:graphql"),
                variables: self.raw_block("body:graphql:vars"),
            }
        } else if self.kv_blocks.contains_key("body:multipart-form") {
            BrunoBody::MultipartForm(self.extract_multipart_form())
        } else if self.kv_blocks.contains_key("body:form-urlencoded") {
            BrunoBody::FormUrlEncoded(self.extract_form_urlencoded())
        } else if self.raw_blocks.contains_key("body:text") {
            BrunoBody::Text(self.raw_block("body:text"))
        } else if self.raw_blocks.contains_key("body:xml") {
            BrunoBody::Text(self.raw_block("body:xml"))
        } else if self.raw_blocks.contains_key("body:sparql") {
            BrunoBody::Text(self.raw_block("body:sparql"))
        } else if self.kv_blocks.contains_key("body:file") {
            BrunoBody::File
        } else {
            BrunoBody::None
        }
    }

    fn raw_block(&self, name: &str) -> String {
        self.raw_blocks.get(name).cloned().unwrap_or_default()
    }

    fn extract_form_urlencoded(&self) -> Vec<BrunoParam> {
        self.kv_blocks
            .get("body:form-urlencoded")
            .into_iter()
            .flatten()
            .map(|e| BrunoParam {
                key: e.key.clone(),
                value: e.value.clone(),
                disabled: e.disabled,
            })
            .collect()
    }

    fn extract_multipart_form(&self) -> Vec<BrunoFormField> {
        self.kv_blocks
            .get("body:multipart-form")
            .into_iter()
            .flatten()
            .map(parse_multipart_entry)
            .collect()
    }

    /// Converts a request `.bru` document into a [`BrunoRequest`].
    pub(super) fn into_request(self, fallback_name: &str) -> Option<BrunoRequest> {
        let (verb, entries) = self.http_block()?;
        let entry_val = |k: &str| {
            entries
                .iter()
                .find(|e| !e.disabled && e.key.eq_ignore_ascii_case(k))
                .map(|e| e.value.as_str())
        };
        let method = if verb == "http" {
            entry_val("method").unwrap_or("GET").to_ascii_uppercase()
        } else {
            verb.to_ascii_uppercase()
        };
        let url = entry_val("url").unwrap_or("").to_owned();
        let body_mode = entry_val("body").map(str::to_owned);
        let auth_mode = entry_val("auth").map(str::to_owned);

        let name = self.meta_name().unwrap_or(fallback_name).to_owned();
        let seq = self.meta_seq();
        let headers = self.headers();
        let query_params = self
            .kv_blocks
            .get("params:query")
            .into_iter()
            .flatten()
            .map(|e| BrunoParam {
                key: e.key.clone(),
                value: e.value.clone(),
                disabled: e.disabled,
            })
            .collect();
        let path_params = self
            .kv_blocks
            .get("params:path")
            .into_iter()
            .flatten()
            .filter(|e| !e.disabled)
            .map(|e| (e.key.clone(), e.value.clone()))
            .collect();
        let body = self.extract_body(body_mode.as_deref());
        let auth = self.extract_auth(auth_mode.as_deref());
        let has_scripts_or_tests = self.has_scripts_or_tests();

        Some(BrunoRequest {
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
        })
    }
}

/// Parses a `body:multipart-form` entry, recognizing `@file(...)` and optional
/// `@contentType(...)` annotations.
fn parse_multipart_entry(entry: &BruEntry) -> BrunoFormField {
    let (rest, mime_type) = strip_content_type(&entry.value);
    if let Some(path) = rest
        .strip_prefix("@file(")
        .and_then(|s| s.strip_suffix(')'))
    {
        BrunoFormField {
            key: entry.key.clone(),
            value: String::new(),
            is_file: true,
            file_name: (!path.is_empty()).then(|| path.to_owned()),
            mime_type,
            disabled: entry.disabled,
        }
    } else {
        BrunoFormField {
            key: entry.key.clone(),
            value: rest.to_owned(),
            is_file: false,
            file_name: None,
            mime_type,
            disabled: entry.disabled,
        }
    }
}

/// Extracts a trailing `@contentType(...)` annotation if present.
fn strip_content_type(value: &str) -> (&str, Option<String>) {
    let trimmed = value.trim();
    if let Some(pos) = trimmed.rfind("@contentType(")
        && let Some(inner) = trimmed[pos + "@contentType(".len()..].strip_suffix(')')
    {
        let before = trimmed[..pos].trim_end();
        let mime = inner.trim();
        return (before, (!mime.is_empty()).then(|| mime.to_owned()));
    }
    (trimmed, None)
}

/// Parses a Bruno environment file (`environments/*.bru`).
pub(super) fn parse_env_bru(name: &str, input: &str) -> BrunoEnvironment {
    let doc = parse_bru(input);
    let mut variables = HashMap::new();
    if let Some(entries) = doc.kv_blocks.get("vars") {
        for entry in entries {
            if !entry.disabled {
                variables.insert(entry.key.clone(), entry.value.clone());
            }
        }
    }
    let secret_names = doc
        .array_blocks
        .get("vars:secret")
        .cloned()
        .unwrap_or_default();

    BrunoEnvironment {
        name: name.to_owned(),
        variables,
        secret_names,
    }
}
