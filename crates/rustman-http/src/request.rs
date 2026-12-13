use base64::{Engine as _, engine::general_purpose};
use reqwest::header::{
    ACCEPT_ENCODING, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue,
};
use reqwest::multipart::{Form, Part};
use reqwest::{Client, Method, RequestBuilder};
use rustman_core::domain::headers::Headers;
use rustman_core::domain::model::{Auth, OAuth1Credentials};
use rustman_core::domain::request::graphql_body;
use rustman_core::domain::resolved::{FieldValue, ResolvedBody, ResolvedField, ResolvedRequest};

use crate::auth::auth_header;
use crate::error::SendError;
use crate::response::ACCEPTED_ENCODINGS;

/// A request ready to send.
pub(crate) struct Built {
    pub(crate) request: reqwest::Request,
    pub(crate) digest: Option<(String, String)>,
    pub(crate) aws_signed: bool,
    pub(crate) oauth1: Option<OAuth1Credentials>,
    pub(crate) ntlm: Option<crate::ntlm::Credentials>,
    /// Whether it carries anything beyond its URL (headers, auth or a body)
    /// that a redirect to plain HTTP would expose.
    pub(crate) has_payload: bool,
}

pub(crate) async fn build(
    client: &Client,
    request: ResolvedRequest<'_>,
    upload: Option<&(crate::RequestUpload, tokio_util::sync::CancellationToken)>,
) -> Result<Built, SendError> {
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
    let multipart = body.is_multipart();
    let streaming = multipart || matches!(body, ResolvedBody::Binary(_));
    if streaming {
        // Only the encoder may frame a streamed payload.
        headers.retain(|name, _| {
            !name.eq_ignore_ascii_case("content-length")
                && !name.eq_ignore_ascii_case("transfer-encoding")
        });
    }
    if streaming && matches!(auth, Auth::Digest { .. }) {
        return Err(SendError::DigestStreaming);
    }
    if streaming && matches!(auth, Auth::AwsSigV4(_)) {
        return Err(crate::aws_sigv4::SigningError::Streaming.into());
    }
    if streaming && matches!(auth, Auth::Ntlm { .. }) {
        return Err(crate::ntlm::NtlmError::Streaming.into());
    }
    if matches!(&body, ResolvedBody::Multipart(_)) {
        // The multipart encoder supplies the only Content-Type with its boundary.
        headers.retain(|name, _| !name.eq_ignore_ascii_case(CONTENT_TYPE.as_str()));
    } else if multipart {
        headers.retain(|name, value| !is_multipart_type(name, value));
    }
    let method = Method::from_bytes(method.as_str().as_bytes()).map_err(|_| SendError::Method)?;
    let builder = client.request(method, url);
    let streams = crate::upload::Streams::prepare(&body, upload).await?;
    let mut request = with_body(
        builder.headers(header_map(headers, &auth)?),
        body,
        multipart,
        streams,
    )?
    .build()
    .map_err(SendError::Transport)?;
    let (digest, aws_signed, oauth1, ntlm) = match auth {
        Auth::Digest { user, pass } => {
            // Neither a manual row nor Basic auth from URL userinfo can preempt the challenge.
            request.headers_mut().remove(AUTHORIZATION);
            (Some((user, pass)), false, None, None)
        }
        Auth::Ntlm { user, pass, domain } => {
            request.headers_mut().remove(AUTHORIZATION);
            (
                None,
                false,
                None,
                Some(crate::ntlm::Credentials { user, pass, domain }),
            )
        }
        Auth::OAuth1(credentials) => {
            request.headers_mut().remove(AUTHORIZATION);
            (None, false, Some(credentials), None)
        }
        Auth::AwsSigV4(config) => {
            crate::aws_sigv4::sign(&mut request, &config, time::OffsetDateTime::now_utc())?;
            (None, true, None, None)
        }
        _ => (None, false, None, None),
    };
    Ok(Built {
        request,
        aws_signed,
        digest,
        oauth1,
        ntlm,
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

fn with_body(
    builder: RequestBuilder,
    body: ResolvedBody<'_>,
    multipart: bool,
    mut streams: crate::upload::Streams,
) -> Result<RequestBuilder, SendError> {
    Ok(match body {
        ResolvedBody::None => builder,
        ResolvedBody::Binary(_) => {
            let (stream, len) = streams.take(None).ok_or(SendError::MissingBinary)?;
            builder
                .header(reqwest::header::CONTENT_LENGTH, len)
                .body(stream)
        }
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
        ResolvedBody::Form(fields) | ResolvedBody::Multipart(fields) => {
            with_form(builder, fields, multipart, &mut streams)?
        }
    })
}

fn with_form(
    builder: RequestBuilder,
    fields: Vec<ResolvedField<'_>>,
    multipart: bool,
    streams: &mut crate::upload::Streams,
) -> Result<RequestBuilder, SendError> {
    if !multipart {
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
                id,
                file_name,
                data,
                mime_type,
            } => {
                let part = if let Some(data) = data {
                    Part::bytes(general_purpose::STANDARD.decode(data)?)
                } else {
                    let (stream, len) = streams
                        .take(Some(id))
                        .ok_or_else(|| SendError::MissingFile(name.clone()))?;
                    Part::stream_with_length(stream, len)
                };
                form.part(name, file_part(part, file_name, mime_type)?)
            }
        };
    }
    Ok(builder.multipart(form))
}

fn file_part(
    part: Part,
    file_name: Option<&str>,
    mime_type: Option<&str>,
) -> Result<Part, SendError> {
    let part = part.file_name(file_name.unwrap_or("file").to_owned());
    match mime_type {
        Some(mime) => part.mime_str(mime).map_err(SendError::Mime),
        None => Ok(part),
    }
}
