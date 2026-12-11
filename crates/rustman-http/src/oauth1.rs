//! RFC 5849 request signing over the method, URI and eligible parameters of
//! the built HTTP request.

use std::time::{SystemTime, UNIX_EPOCH};

use aws_lc_rs::hmac;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::Request;
use reqwest::header::{CONTENT_TYPE, HOST, HeaderValue};
use rustman_core::domain::model::OAuth1Credentials;
use rustman_core::url::percent_encode;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub(crate) enum SigningError {
    #[error("OAuth 1.0 requires a consumer key and consumer secret")]
    Consumer,
    #[error("OAuth 1.0 requires a token when a token secret is supplied")]
    Token,
    #[error("OAuth 1.0 requires an HTTP(S) URL and a matching Host header")]
    Authority,
    #[error("OAuth 1.0 cannot sign an ambiguous or streamed form body")]
    Form,
    #[error("OAuth 1.0 authentication parameters belong in the Authorization header")]
    ProtocolParameter,
    #[error("OAuth 1.0 could not get a timestamp from the system clock")]
    Timestamp,
    #[error("OAuth 1.0 could not build the Authorization header")]
    Header,
}

pub(crate) fn authorization(
    request: &Request,
    credentials: &OAuth1Credentials,
) -> Result<HeaderValue, SigningError> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| SigningError::Timestamp)?
        .as_secs();
    authorization_at(
        request,
        credentials,
        &Uuid::new_v4().simple().to_string(),
        &seconds.to_string(),
    )
}

fn authorization_at(
    request: &Request,
    credentials: &OAuth1Credentials,
    nonce: &str,
    timestamp: &str,
) -> Result<HeaderValue, SigningError> {
    let OAuth1Credentials {
        consumer_key,
        consumer_secret,
        token,
        token_secret,
    } = credentials;
    if consumer_key.is_empty() || consumer_secret.is_empty() {
        return Err(SigningError::Consumer);
    }
    if token.is_empty() && !token_secret.is_empty() {
        return Err(SigningError::Token);
    }
    let mut oauth = vec![
        ("oauth_consumer_key", percent_encode(consumer_key)),
        ("oauth_nonce", percent_encode(nonce)),
        ("oauth_signature_method", "HMAC-SHA1".to_owned()),
        ("oauth_timestamp", timestamp.to_owned()),
    ];
    if !token.is_empty() {
        oauth.push(("oauth_token", percent_encode(token)));
    }

    let uri = base_uri(request)?;
    let form = form_body(request)?;
    let mut params = Vec::new();
    for (name, value) in request
        .url()
        .query_pairs()
        .chain(form_urlencoded::parse(form))
    {
        if is_protocol_parameter(&name) {
            return Err(SigningError::ProtocolParameter);
        }
        params.push((percent_encode(&name), percent_encode(&value)));
    }
    params.extend(
        oauth
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone())),
    );
    params.sort_unstable();
    let normalized = params
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    let base = format!(
        "{}&{}&{}",
        percent_encode(request.method().as_str()),
        percent_encode(&uri),
        percent_encode(&normalized),
    );

    let secret = format!(
        "{}&{}",
        percent_encode(consumer_secret),
        percent_encode(token_secret)
    );
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret.as_bytes());
    let signature = STANDARD.encode(hmac::sign(&key, base.as_bytes()));
    oauth.push(("oauth_signature", percent_encode(&signature)));
    let fields = oauth
        .into_iter()
        .map(|(name, value)| format!("{name}=\"{value}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let mut header =
        HeaderValue::try_from(format!("OAuth {fields}")).map_err(|_| SigningError::Header)?;
    header.set_sensitive(true);
    Ok(header)
}

fn base_uri(request: &Request) -> Result<String, SigningError> {
    let url = request.url();
    let default_port = match url.scheme() {
        "http" => 80,
        "https" => 443,
        _ => return Err(SigningError::Authority),
    };
    let host = url.host_str().ok_or(SigningError::Authority)?;
    let authority = url
        .port()
        .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"));
    let hosts = request.headers().get_all(HOST);
    let mut hosts = hosts.iter();
    if let Some(header) = hosts.next() {
        // A mismatched Host can produce a different signing authority on
        // HTTP/1.1 and HTTP/2. Refuse it before sending credentials.
        let header = header.to_str().map_err(|_| SigningError::Authority)?.trim();
        let matches = header.eq_ignore_ascii_case(&authority)
            || (url.port().is_none()
                && header.eq_ignore_ascii_case(&format!("{host}:{default_port}")));
        if !matches || hosts.next().is_some() {
            return Err(SigningError::Authority);
        }
    }
    Ok(format!("{}://{authority}{}", url.scheme(), url.path()))
}

fn form_body(request: &Request) -> Result<&[u8], SigningError> {
    let Some(body) = request.body() else {
        return Ok(&[]);
    };
    let content_types = request.headers().get_all(CONTENT_TYPE);
    let is_form = content_types.iter().any(|value| {
        value.to_str().is_ok_and(|value| {
            let media_type = value
                .split_once(';')
                .map_or(value, |(media_type, _)| media_type);
            media_type
                .trim()
                .eq_ignore_ascii_case("application/x-www-form-urlencoded")
        })
    });
    if !is_form {
        return Ok(&[]);
    }
    if content_types.iter().count() != 1 {
        return Err(SigningError::Form);
    }
    body.as_bytes().ok_or(SigningError::Form)
}

fn is_protocol_parameter(name: &str) -> bool {
    matches!(
        name,
        "oauth_consumer_key"
            | "oauth_token"
            | "oauth_signature_method"
            | "oauth_timestamp"
            | "oauth_nonce"
            | "oauth_version"
            | "oauth_signature"
            | "oauth_callback"
            | "oauth_verifier"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::{Method, Url};

    #[test]
    fn rfc_5849_post_vector_with_verified_erratum_2550() {
        let mut request = Request::new(
            Method::POST,
            Url::parse("http://example.com/request?b5=%3D%253D&a3=a&c%40=&a2=r%20b").unwrap(),
        );
        request.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );
        *request.body_mut() = Some("c2&a3=2+q".into());

        let credentials = OAuth1Credentials {
            consumer_key: "9djdj82h48djs9d2".to_owned(),
            consumer_secret: "j49sk3j29djd".to_owned(),
            token: "kkk9d7dh3k39sjv7".to_owned(),
            token_secret: "dh893hdasih9".to_owned(),
        };
        let header = authorization_at(&request, &credentials, "7d8f3e4a", "137131201").unwrap();
        assert!(header.is_sensitive());
        assert_eq!(
            header.to_str().unwrap(),
            concat!(
                "OAuth oauth_consumer_key=\"9djdj82h48djs9d2\", oauth_nonce=\"7d8f3e4a\", ",
                "oauth_signature_method=\"HMAC-SHA1\", oauth_timestamp=\"137131201\", ",
                "oauth_token=\"kkk9d7dh3k39sjv7\", oauth_signature=\"r6%2FTJjbCOr97%2F%2BUU0NsvSne7s5g%3D\"",
            ),
        );
    }

    #[test]
    fn only_urlencoded_bodies_contribute_parameters() {
        let mut request = Request::new(Method::POST, Url::parse("https://api.test/").unwrap());
        let credentials = OAuth1Credentials {
            consumer_key: "consumer".to_owned(),
            consumer_secret: "signing-test".to_owned(),
            ..OAuth1Credentials::default()
        };
        let empty = authorization_at(&request, &credentials, "nonce", "1").unwrap();
        *request.body_mut() = Some("a=one+two".into());
        request
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let json = authorization_at(&request, &credentials, "nonce", "1").unwrap();
        assert_eq!(empty, json);
        request.headers_mut().insert(
            CONTENT_TYPE,
            HeaderValue::from_static("Application/X-Www-Form-Urlencoded; charset=UTF-8"),
        );
        let form = authorization_at(&request, &credentials, "nonce", "1").unwrap();
        assert_ne!(empty, form);
    }

    #[test]
    fn signature_uri_uses_normalized_authority_and_preserves_the_encoded_path() {
        let request = Request::new(
            Method::GET,
            Url::parse("https://[2001:DB8::1]:443/a%2fb?extra=yes#ignored").unwrap(),
        );
        assert_eq!(base_uri(&request).unwrap(), "https://[2001:db8::1]/a%2fb");
    }
}
