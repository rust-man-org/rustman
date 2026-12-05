//! Which saved values are credentials, so a shared file can leave them out.

use crate::domain::collection::{CollectionSource, SavedRequest};
use crate::domain::group::{ImportedCollection, ImportedGroup};
use crate::template::{has_placeholder, is_only_placeholders};
use crate::url::{decode_query_component, split_fragment, userinfo_password};

/// Whether `value` is a credential to leave out of a shared file. A value
/// that is only `{{variable}}` placeholders names where the secret is kept
/// rather than holding it, so it isn't one.
pub fn is_secret_value(value: &str) -> bool {
    !value.trim().is_empty() && !is_only_placeholders(value)
}

/// What the last word of a credential's name ends with.
const CREDENTIAL_WORDS: [&str; 12] = [
    "auth",
    "authorization",
    "cookie",
    "jwt",
    "key",
    "passwd",
    "password",
    "secret",
    "session",
    "sig",
    "signature",
    "token",
];

/// Names that end like a credential's but hold none.
const NOT_CREDENTIALS: [&str; 2] = ["idempotency-key", "sec-websocket-key"];

/// Whether a header or query param called `name` holds a credential, going
/// by the last word of its name, any case: `Authorization`, `X-Api-Key`,
/// `apikey`, `Private-Token`, `Ocp-Apim-Subscription-Key` and
/// `client_secret` do; `X-Api-Key-Id`, `Content-Type` and `Keep-Alive`
/// don't.
pub fn is_credential_name(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let last = name
        .rsplit(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or_default();
    CREDENTIAL_WORDS.iter().any(|word| last.ends_with(word))
        && !NOT_CREDENTIALS.iter().any(|other| name.ends_with(other))
}

/// Blanks every credential [`is_secret_value`] flags in `request`: the
/// bearer token, Basic password, API key value, JWT secret and Cookie auth
/// string whichever auth is active, every cookie row's value, the value of
/// each header row [`is_credential_name`] flags, and the password in the
/// URL's `user:password@`. Names, enabled flags and row order stay. Params
/// are left alone, so a value typed into one stays.
pub fn strip_secrets(request: &mut SavedRequest) {
    let auth = [
        &mut request.bearer_token,
        &mut request.basic_pass,
        &mut request.api_key_value,
        &mut request.jwt_secret,
        &mut request.cookie_string,
    ];
    let cookies = request.cookies.iter_mut().map(|row| &mut row.value);
    let headers = request
        .headers
        .iter_mut()
        .filter(|row| is_credential_name(&row.key))
        .map(|row| &mut row.value);
    for value in auth.into_iter().chain(cookies).chain(headers) {
        if is_secret_value(value) {
            value.clear();
        }
    }
    if let Some(password) = userinfo_password(&request.url)
        && is_secret_value(&request.url[password.clone()])
    {
        request
            .url
            .replace_range(password.start - 1..password.end, "");
    }
}

/// `url` safe to print: the password in its `user:password@` and the value
/// of each query param [`is_credential_name`] flags are masked.
pub fn redact_url(url: &str) -> String {
    const MASK: &str = "***";
    let (before, fragment) = split_fragment(url);
    let (base, query) = match before.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (before, None),
    };
    let mut out = String::with_capacity(url.len());
    match userinfo_password(base) {
        Some(password) if is_secret_value(&base[password.clone()]) => {
            out.push_str(&base[..password.start]);
            out.push_str(MASK);
            out.push_str(&base[password.end..]);
        }
        _ => out.push_str(base),
    }
    if let Some(query) = query {
        let pairs: Vec<String> = query
            .split('&')
            .map(|pair| match pair.split_once('=') {
                Some((name, value))
                    if is_credential_name(&decode_query_component(name))
                        && is_secret_value(value) =>
                {
                    format!("{name}={MASK}")
                }
                _ => pair.to_owned(),
            })
            .collect();
        out.push('?');
        out.push_str(&pairs.join("&"));
    }
    out.push_str(fragment);
    out
}

/// Blanks every header value of `source` that names no `{{variable}}`.
/// Its headers exist to authenticate the fetch, so any literal value is
/// taken for a credential, while `Bearer {{token}}` keeps the token where
/// it is kept.
pub fn strip_source_secrets(source: &mut CollectionSource) {
    for row in &mut source.headers {
        if !has_placeholder(&row.value) {
            row.value.clear();
        }
    }
}

/// [`strip_secrets`] for every request in `collection`, folders included,
/// and [`strip_source_secrets`] for its source.
pub fn strip_collection_secrets(collection: &mut ImportedCollection) {
    if let Some(source) = &mut collection.collection.source {
        strip_source_secrets(source);
    }
    collection.requests.iter_mut().for_each(strip_secrets);
    collection.groups.iter_mut().for_each(strip_group_secrets);
}

fn strip_group_secrets(group: &mut ImportedGroup) {
    group.requests.iter_mut().for_each(strip_secrets);
    group.groups.iter_mut().for_each(strip_group_secrets);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::request::KeyValue;

    fn row(key: &str, value: &str, enabled: bool) -> KeyValue {
        KeyValue {
            id: key.into(),
            key: key.into(),
            value: value.into(),
            enabled,
        }
    }

    fn rows(rows: &[KeyValue]) -> Vec<(&str, &str, bool)> {
        rows.iter()
            .map(|r| (r.key.as_str(), r.value.as_str(), r.enabled))
            .collect()
    }

    #[test]
    fn placeholders_are_references_not_secrets() {
        assert!(is_secret_value("hunter2"));
        assert!(is_secret_value("Bearer {{token}}"));
        assert!(is_secret_value("{{user}}:{{pass}}"));
        assert!(!is_secret_value("{{token}}"));
        assert!(!is_secret_value(" {{a}}{{b}} "));
        assert!(!is_secret_value(""));
    }

    #[test]
    fn every_credential_is_blanked_and_references_are_kept() {
        let mut request = SavedRequest::new_in("c".into(), "r".into());
        request.bearer_token = "t0k".into();
        request.basic_user = "admin".into();
        request.basic_pass = "{{password}}".into();
        request.api_key_name = "X-Key".into();
        request.api_key_value = "k3y".into();
        request.jwt_secret = "signing".into();
        request.jwt_subject = "user-1".into();
        request.cookie_string = "sid=abc".into();

        strip_secrets(&mut request);

        assert_eq!(request.bearer_token, "");
        assert_eq!(request.basic_pass, "{{password}}");
        assert_eq!(request.api_key_value, "");
        assert_eq!(request.jwt_secret, "");
        assert_eq!(request.cookie_string, "");
        assert_eq!(
            (
                request.basic_user.as_str(),
                request.api_key_name.as_str(),
                request.jwt_subject.as_str()
            ),
            ("admin", "X-Key", "user-1")
        );
    }

    #[test]
    fn a_source_keeps_only_header_values_that_name_a_variable() {
        let mut collection = ImportedCollection {
            collection: crate::domain::collection::Collection::new("c".into()),
            requests: Vec::new(),
            groups: Vec::new(),
        };
        collection.collection.source = Some(CollectionSource {
            url: "https://{{host}}/openapi.json".into(),
            format: "OpenAPI spec".into(),
            fetched_at: 0,
            etag: Some("\"v1\"".into()),
            last_modified: None,
            headers: vec![
                row("Authorization", "Bearer {{token}}", true),
                row("Private-Token", "glpat-123", true),
                row("X-Key", "{{key}}", true),
                row("X-Empty", "{{}}", true),
            ],
            operations: Default::default(),
        });

        strip_collection_secrets(&mut collection);

        let source = collection.collection.source.unwrap();
        assert_eq!(
            rows(&source.headers),
            [
                ("Authorization", "Bearer {{token}}", true),
                ("Private-Token", "", true),
                ("X-Key", "{{key}}", true),
                ("X-Empty", "", true),
            ]
        );
        assert_eq!(source.url, "https://{{host}}/openapi.json");
    }

    #[test]
    fn credential_headers_and_cookie_rows_lose_their_values_in_place() {
        let mut request = SavedRequest::new_in("c".into(), "r".into());
        request.headers = vec![
            row("authorization", "Bearer t0k", true),
            row("X-Tag", "keep-me", true),
            row("Proxy-Authorization", "Basic eHk=", false),
            row("COOKIE", "sid=1", true),
            row("x-api-key", "k3y", true),
            row("Api-Key", "{{api_key}}", true),
            row("X-Auth-Token", "tok", true),
            row("X-Api-Key-Id", "not-a-secret-name", true),
            row("Private-Token", "glpat", true),
            row("Ocp-Apim-Subscription-Key", "azure", true),
            row("apikey", "kong", true),
            row("X-Access-Token", "tok", true),
            row("Content-Type", "application/json", true),
            row("Keep-Alive", "timeout=5", true),
            row("Idempotency-Key", "42", true),
        ];
        request.cookies = vec![row("session", "abc", true), row("csrf", "{{csrf}}", false)];
        request.params = vec![row("token", "in-a-param", true)];

        strip_secrets(&mut request);

        assert_eq!(
            rows(&request.headers),
            [
                ("authorization", "", true),
                ("X-Tag", "keep-me", true),
                ("Proxy-Authorization", "", false),
                ("COOKIE", "", true),
                ("x-api-key", "", true),
                ("Api-Key", "{{api_key}}", true),
                ("X-Auth-Token", "", true),
                ("X-Api-Key-Id", "not-a-secret-name", true),
                ("Private-Token", "", true),
                ("Ocp-Apim-Subscription-Key", "", true),
                ("apikey", "", true),
                ("X-Access-Token", "", true),
                ("Content-Type", "application/json", true),
                ("Keep-Alive", "timeout=5", true),
                ("Idempotency-Key", "42", true),
            ]
        );
        assert_eq!(
            rows(&request.cookies),
            [("session", "", true), ("csrf", "{{csrf}}", false)]
        );
        assert_eq!(rows(&request.params), [("token", "in-a-param", true)]);
    }

    #[test]
    fn a_password_in_the_url_is_blanked_and_the_user_kept() {
        let mut request = SavedRequest::new_in("c".into(), "r".into());
        for (url, stripped) in [
            ("https://me:pw@x.io/a?q=1", "https://me@x.io/a?q=1"),
            ("me:pw@x.io:8443/a", "me@x.io:8443/a"),
            (
                "https://{{user}}:{{pass}}@x.io",
                "https://{{user}}:{{pass}}@x.io",
            ),
            ("https://token@x.io", "https://token@x.io"),
            (
                "https://x.io:8443/a@b?u=me:pw@y",
                "https://x.io:8443/a@b?u=me:pw@y",
            ),
        ] {
            url.clone_into(&mut request.url);
            strip_secrets(&mut request);
            assert_eq!(request.url, stripped);
        }
    }

    #[test]
    fn credential_names_go_by_their_last_word() {
        for name in [
            "Authorization",
            "proxy-authorization",
            "Cookie",
            "X-Api-Key",
            "api_key",
            "apiKey",
            "X-Auth-Token",
            "access_token",
            "client_secret",
            "password",
            "sig",
        ] {
            assert!(is_credential_name(name), "{name}");
        }
        for name in [
            "Content-Type",
            "Keep-Alive",
            "Accept",
            "X-Api-Key-Id",
            "X-Request-Id",
            "X-Idempotency-Key",
            "Sec-WebSocket-Key",
            "page",
            "",
        ] {
            assert!(!is_credential_name(name), "{name}");
        }
    }

    #[test]
    fn a_printed_url_masks_its_password_and_credential_params() {
        assert_eq!(
            redact_url("https://me:pw@x.io/a?api_key=k1&page=2&token&q=a%20b&access%5Ftoken=t#top"),
            "https://me:***@x.io/a?api_key=***&page=2&token&q=a%20b&access%5Ftoken=***#top"
        );
        let plain = "https://x.io/a?page=2&key={{key}}";
        assert_eq!(redact_url(plain), plain);
    }
}
