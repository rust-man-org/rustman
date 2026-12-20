//! Fetching the document a collection comes from, and reading it as
//! collections whatever its format.

use rustman_core::domain::collection::{CollectionSource, SavedRequest};
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::request::KeyValue;
use rustman_core::run::{HttpTransport, Response, SendOptions};
use rustman_core::text::human_size;

use super::import::{FormatRegistry, ImportOutcome};

/// A document to fetch.
#[derive(Debug, Clone, Default)]
pub struct Fetch {
    /// As typed, `{{variables}}` unexpanded.
    pub url: String,
    /// As typed; rows without a name or a value aren't sent.
    pub headers: Vec<KeyValue>,
    /// From the last fetch, so an unchanged document comes back as `304`.
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

impl Fetch {
    /// `source` again, asking for it only if it changed.
    pub fn again(source: &CollectionSource) -> Self {
        Self {
            url: source.url.clone(),
            headers: source.headers.clone(),
            etag: source.etag.clone(),
            last_modified: source.last_modified.clone(),
        }
    }

    fn request(&self) -> SavedRequest {
        let mut request = SavedRequest::new_in(String::new(), String::new());
        request.url = self.url.trim().to_owned();
        request.headers = self
            .headers
            .iter()
            .filter(|h| !h.key.trim().is_empty() && !h.value.is_empty())
            .map(|h| KeyValue { enabled: true, ..h.clone() })
            .collect();
        let validators = [("If-None-Match", &self.etag), ("If-Modified-Since", &self.last_modified)];
        for (name, value) in validators {
            if let Some(value) = value {
                request.headers.push(KeyValue {
                    id: name.to_owned(),
                    key: name.to_owned(),
                    value: value.clone(),
                    enabled: true,
                });
            }
        }
        request
    }

    /// The source to remember: secret header values left out.
    fn source(&self, format: &str, response: &Response) -> CollectionSource {
        let mut source = CollectionSource {
            url: self.url.trim().to_owned(),
            format: format.to_owned(),
            fetched_at: rustman_core::time::now_millis(),
            etag: response.headers.get("etag").map(str::to_owned),
            last_modified: response.headers.get("last-modified").map(str::to_owned),
            headers: self.headers.iter().filter(|h| !h.key.trim().is_empty()).cloned().collect(),
            operations: Default::default(),
        };
        rustman_core::secrets::strip_source_secrets(&mut source);
        source
    }
}

/// What a fetch brought back.
#[derive(Debug, Clone)]
pub enum Fetched {
    /// The document is the one fetched last time.
    Unchanged,
    /// The document's collections, each with its [`CollectionSource`] set.
    Read(ImportOutcome),
}

/// Fetches `what` through `transport`, `{{variables}}` expanded from `env`,
/// and reads the document by its content: the `Content-Type` a server sends
/// for a spec is often `text/plain` or plain wrong. The errors are worded
/// for the user.
pub async fn fetch(
    transport: &impl HttpTransport,
    what: Fetch,
    env: Option<&AppEnvironment>,
    options: &SendOptions,
) -> Result<Fetched, String> {
    let request = what.request();
    let response = transport
        .send(request.resolve(env), options)
        .await
        .map_err(|e| format!("Couldn't fetch it. {e}"))?;
    if response.status == 304 {
        return Ok(Fetched::Unchanged);
    }
    check(&response, options.body_limit)?;
    tokio::task::spawn_blocking(move || read(&what, &response))
        .await
        .map_err(|e| format!("Couldn't read it: {e}"))?
        .map(Fetched::Read)
}

/// Whether `response` carries a whole document.
fn check(response: &Response, limit: usize) -> Result<(), String> {
    if !(200..300).contains(&response.status) {
        let status = match response.reason.as_str() {
            "" => response.status.to_string(),
            reason => format!("{} {reason}", response.status),
        };
        let hint = if matches!(response.status, 401 | 403) { " Check the header it needs." } else { "" };
        return Err(format!("The server answered {status}.{hint}"));
    }
    if response.truncated {
        return Err(format!("The document is past the {} limit, so it wasn't imported.", human_size(limit)));
    }
    Ok(())
}

fn read(fetch: &Fetch, response: &Response) -> Result<ImportOutcome, String> {
    let text = String::from_utf8_lossy(&response.body);
    let (format, mut outcome) = FormatRegistry::standard().import_with_format(&text)?;
    if outcome.collections.is_empty() {
        return Err(format!("The {format} holds no collection."));
    }
    let source = fetch.source(format, response);
    for collection in &mut outcome.collections {
        let mut own = source.clone();
        own.operations = collection
            .all_requests()
            .iter()
            .filter_map(|r| Some((r.id.clone(), outcome.operation_ids.get(&r.id)?.clone())))
            .collect();
        collection.collection.source = Some(own);
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, body: &str) -> Response {
        Response {
            status,
            reason: String::new(),
            headers: [("ETag", "\"v2\""), ("Content-Type", "text/plain")].into_iter().collect(),
            body: body.as_bytes().to_vec(),
            truncated: false,
            size: Default::default(),
            redirects: Vec::new(),
        }
    }

    fn header(key: &str, value: &str) -> KeyValue {
        KeyValue { id: key.into(), key: key.into(), value: value.into(), enabled: true }
    }

    #[test]
    fn the_format_comes_from_the_content_not_the_content_type() {
        let fetch = Fetch { url: "https://x.io/spec".into(), ..Fetch::default() };
        let yaml = "openapi: 3.0.0\ninfo: {title: Pets, version: '1'}\npaths: {/pets: {get: {operationId: listPets}}}\n";
        let postman = r#"{"info": {"_postman_id": "x", "name": "P", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/"}, "item": []}"#;
        let native = r#"{"collection": {"id": "c1", "name": "C", "created_at": 0}, "requests": []}"#;
        for (body, format) in [(yaml, "OpenAPI spec"), (postman, "Postman collection"), (native, "Rustman collection")] {
            let outcome = read(&fetch, &response(200, body)).unwrap();
            let source = outcome.collections[0].collection.source.clone().unwrap();
            assert_eq!(source.format, format);
            assert_eq!(source.etag.as_deref(), Some("\"v2\""));
        }
        let outcome = read(&fetch, &response(200, yaml)).unwrap();
        let request = &outcome.collections[0].requests[0];
        let source = outcome.collections[0].collection.source.as_ref().unwrap();
        assert_eq!(source.operations.get(&request.id).map(String::as_str), Some("listPets"));
        let err = read(&fetch, &response(200, "<html>Sign in</html>")).unwrap_err();
        assert!(err.starts_with("Not a Postman collection"), "{err}");
    }

    #[test]
    fn a_failed_or_cut_response_is_refused() {
        let mut missing = response(404, "");
        missing.reason = "Not Found".into();
        assert_eq!(check(&missing, 10), Err("The server answered 404 Not Found.".into()));
        assert_eq!(
            check(&response(401, ""), 10),
            Err("The server answered 401. Check the header it needs.".into())
        );
        let mut cut = response(200, "{}");
        cut.truncated = true;
        assert_eq!(check(&cut, 1024), Err("The document is past the 1.0 KB limit, so it wasn't imported.".into()));
        assert_eq!(check(&response(200, "{}"), 10), Ok(()));
    }

    #[test]
    fn literal_header_values_are_sent_but_not_remembered() {
        let fetch = Fetch {
            url: " https://x.io/spec ".into(),
            headers: vec![header("Authorization", "Bearer s3cret"), header("X-Key", "{{key}}"), header("", "stray")],
            etag: Some("\"v1\"".into()),
            last_modified: None,
        };
        let sent: Vec<(String, String)> = fetch.request().headers.into_iter().map(|h| (h.key, h.value)).collect();
        assert_eq!(
            sent,
            [
                ("Authorization".to_owned(), "Bearer s3cret".to_owned()),
                ("X-Key".to_owned(), "{{key}}".to_owned()),
                ("If-None-Match".to_owned(), "\"v1\"".to_owned()),
            ]
        );
        let source = fetch.source("OpenAPI spec", &response(200, ""));
        let kept: Vec<(&str, &str)> = source.headers.iter().map(|h| (h.key.as_str(), h.value.as_str())).collect();
        assert_eq!(kept, [("Authorization", ""), ("X-Key", "{{key}}")]);
        assert_eq!(source.url, "https://x.io/spec");
        assert_eq!(Fetch::again(&source).headers, source.headers);
    }
}
