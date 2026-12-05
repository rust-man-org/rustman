use base64::{Engine as _, engine::general_purpose};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::multipart::{Form, Part};
use reqwest::{Client, Method, RequestBuilder};
use rustman_core::domain::headers::Headers;
use rustman_core::domain::model::Auth;
use rustman_core::domain::request::{HttpMethod, graphql_body};
use rustman_core::domain::resolved::{
    FieldValue, ResolvedBody, ResolvedField, ResolvedRequest, is_multipart_form,
};

use crate::auth::auth_header;
use crate::error::SendError;
use crate::response::ACCEPTED_ENCODINGS;

/// A request ready to send.
pub(crate) struct Built {
    pub(crate) request: reqwest::Request,
    /// Whether it carries anything beyond its URL (headers, auth or a body)
    /// that a redirect to plain HTTP would expose.
    pub(crate) has_payload: bool,
}

pub(crate) fn build(client: &Client, request: ResolvedRequest<'_>) -> Result<Built, SendError> {
    let url = request.full_url();
    let ResolvedRequest {
        method,
        mut headers,
        auth,
        body,
        ..
    } = request;
    let has_payload =
        !headers.is_empty() || !matches!(auth, Auth::None) || !matches!(body, ResolvedBody::None);
    if matches!(&body, ResolvedBody::Form(fields) if is_multipart_form(fields)) {
        headers.retain(|name, value| !is_multipart_type(name, value));
    }
    let builder = client.request(reqwest_method(&method), url);
    let request = with_body(builder.headers(header_map(headers, &auth)?), body)?
        .build()
        .map_err(SendError::Transport)?;
    Ok(Built {
        request,
        has_payload,
    })
}

/// A `Content-Type: multipart/…` row, which can't carry the boundary the
/// form is sent with.
fn is_multipart_type(name: &str, value: &str) -> bool {
    name.eq_ignore_ascii_case(CONTENT_TYPE.as_str())
        && value
            .trim_start()
            .get(..10)
            .is_some_and(|kind| kind.eq_ignore_ascii_case("multipart/"))
}

fn reqwest_method(method: &HttpMethod) -> Method {
    match method {
        HttpMethod::Get => Method::GET,
        HttpMethod::Post => Method::POST,
        HttpMethod::Put => Method::PUT,
        HttpMethod::Patch => Method::PATCH,
        HttpMethod::Delete => Method::DELETE,
        HttpMethod::Head => Method::HEAD,
        HttpMethod::Options => Method::OPTIONS,
    }
}

/// The header rows, then the auth header, which replaces any row with its
/// name, then the encodings Rustman decodes unless the rows name their own.
fn header_map(headers: Headers, auth: &Auth<String>) -> Result<HeaderMap, SendError> {
    let mut map = HeaderMap::with_capacity(headers.len() + 2);
    for (name, value) in headers {
        let name =
            HeaderName::from_bytes(name.as_bytes()).map_err(|_| SendError::HeaderName(name))?;
        let value = HeaderValue::try_from(value)
            .map_err(|_| SendError::HeaderValue(name.as_str().to_owned()))?;
        // Two rows with one name are two headers on the wire, as in curl.
        map.append(name, value);
    }
    if let Some((name, value)) = auth_header(auth)? {
        map.insert(name, value);
    }
    if !map.contains_key(ACCEPT_ENCODING) {
        map.insert(
            ACCEPT_ENCODING,
            HeaderValue::from_static(ACCEPTED_ENCODINGS),
        );
    }
    Ok(map)
}

fn with_body(builder: RequestBuilder, body: ResolvedBody<'_>) -> Result<RequestBuilder, SendError> {
    Ok(match body {
        ResolvedBody::None => builder,
        ResolvedBody::Json(text) | ResolvedBody::Text(text) if text.is_empty() => builder,
        ResolvedBody::Json(text) | ResolvedBody::Text(text) => builder.body(text),
        ResolvedBody::GraphQl { query, variables }
            if query.trim().is_empty() && variables.trim().is_empty() =>
        {
            builder
        }
        ResolvedBody::GraphQl { query, variables } => {
            builder.body(graphql_body(&query, &variables).map_err(SendError::GraphQl)?)
        }
        ResolvedBody::Form(fields) => with_form(builder, fields)?,
    })
}

/// Urlencoded unless [`is_multipart_form`].
fn with_form(
    builder: RequestBuilder,
    fields: Vec<ResolvedField<'_>>,
) -> Result<RequestBuilder, SendError> {
    if !is_multipart_form(&fields) {
        let pairs: Vec<(&str, &str)> = fields
            .iter()
            .filter_map(|f| match &f.value {
                FieldValue::Text(text) => Some((f.name.as_str(), text.as_str())),
                FieldValue::File { .. } => None,
            })
            .collect();
        return Ok(builder.form(&pairs));
    }
    let mut form = Form::new();
    for ResolvedField { name, value } in fields {
        form = match value {
            FieldValue::Text(text) => form.text(name, text),
            FieldValue::File {
                file_name,
                data,
                mime_type,
            } => {
                let data = data.ok_or_else(|| SendError::MissingFile(name.clone()))?;
                form.part(name, file_part(data, file_name, mime_type)?)
            }
        };
    }
    Ok(builder.multipart(form))
}

fn file_part(
    data: &str,
    file_name: Option<&str>,
    mime_type: Option<&str>,
) -> Result<Part, SendError> {
    let part = Part::bytes(general_purpose::STANDARD.decode(data)?)
        .file_name(file_name.unwrap_or("file").to_owned());
    match mime_type {
        Some(mime) => part.mime_str(mime).map_err(SendError::Mime),
        None => Ok(part),
    }
}
