//! Header-based AWS `SigV4` for fully buffered HTTP requests.
//! <https://docs.aws.amazon.com/IAM/latest/UserGuide/reference_sigv-create-signed-request.html>

use std::fmt::Write as _;

use hmac::{Hmac, KeyInit, Mac};
use reqwest::header::{
    AUTHORIZATION, CONTENT_ENCODING, CONTENT_TYPE, HOST, HeaderMap, HeaderName, HeaderValue,
    TRAILER, TRANSFER_ENCODING,
};
use reqwest::{Request, Url};
use rustman_core::domain::request::AwsSigV4;
use rustman_core::template::has_placeholder;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

const DATE: &str = "x-amz-date";
const TOKEN: &str = "x-amz-security-token";
const PAYLOAD_HASH: &str = "x-amz-content-sha256";
const ALGORITHM: &str = "AWS4-HMAC-SHA256";
const TERMINATOR: &str = "aws4_request";

#[derive(Debug, thiserror::Error)]
pub(crate) enum SigningError {
    #[error("AWS Signature V4 requires a valid {0}")]
    Setting(&'static str),
    #[error("AWS Signature V4 requires an HTTP or HTTPS destination with a host")]
    Destination,
    #[error(
        "AWS Signature V4 does not support streaming request bodies (including multipart and aws-chunked)"
    )]
    Streaming,
    #[error("AWS Signature V4 could not encode header {0}")]
    Header(&'static str),
    #[error("AWS Signature V4 cannot sign a non-ASCII header value")]
    HeaderValue,
}

pub(crate) fn sign(
    request: &mut Request,
    config: &AwsSigV4,
    now: OffsetDateTime,
) -> Result<(), SigningError> {
    let fields = AwsSigV4::from(config).map(str::trim);
    let access_key = scope_component(fields.access_key, "access key", u8::is_ascii_alphanumeric)?;
    let secret = fields.secret_key;
    if secret.is_empty() || has_placeholder(secret) || !secret.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(SigningError::Setting("secret key"));
    }
    let scope_byte = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'-';
    let region = scope_component(fields.region, "region", scope_byte)?;
    let service = scope_component(fields.service, "service", scope_byte)?;
    let token = fields.session_token;
    if has_placeholder(token) || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(SigningError::Setting("session token"));
    }

    reject_streaming(request.headers())?;
    let body = match request.body() {
        Some(body) => body.as_bytes().ok_or(SigningError::Streaming)?,
        None => &[],
    };
    let payload_hash = sha256(body);
    let host = authority(request.url())?;
    let path = canonical_path(request.url().path(), service == "s3");
    let query = canonical_query(request.url().query().unwrap_or_default());
    let (year, month, day) = now.to_calendar_date();
    let (hour, minute, second) = now.to_hms();
    let month = u8::from(month);
    let date = format!("{year:04}{month:02}{day:02}");
    let timestamp = format!("{date}T{hour:02}{minute:02}{second:02}Z");

    let headers = request.headers_mut();
    headers.remove(AUTHORIZATION);
    headers.remove(TOKEN);
    headers.insert(HOST, host);
    set_header(headers, DATE, &timestamp)?;
    if service == "s3" || headers.contains_key(PAYLOAD_HASH) {
        set_header(headers, PAYLOAD_HASH, &payload_hash)?;
    }
    if !token.is_empty() {
        set_header(headers, TOKEN, token)?;
    }

    let (canonical_headers, signed_headers) = canonical_headers(request.headers())?;
    let method = request.method();
    let canonical =
        format!("{method}\n{path}\n{query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}");
    let scope = format!("{date}/{region}/{service}/{TERMINATOR}");
    let to_sign = format!("{ALGORITHM}\n{timestamp}\n{scope}\n{}", sha256(canonical));
    let date_key = hmac(format!("AWS4{secret}").as_bytes(), &date);
    let region_key = hmac(&date_key, region);
    let service_key = hmac(&region_key, service);
    let signing_key = hmac(&service_key, TERMINATOR);
    let signature = hex::encode(hmac(&signing_key, &to_sign));
    set_header(
        request.headers_mut(),
        "authorization",
        &format!(
            "{ALGORITHM} Credential={access_key}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
        ),
    )
}

fn scope_component<'a>(
    value: &'a str,
    label: &'static str,
    allow: impl Fn(&u8) -> bool,
) -> Result<&'a str, SigningError> {
    if value.is_empty() || !value.as_bytes().iter().all(allow) {
        return Err(SigningError::Setting(label));
    }
    Ok(value)
}

fn authority(url: &Url) -> Result<HeaderValue, SigningError> {
    let Some(host) = url
        .host_str()
        .filter(|_| matches!(url.scheme(), "https" | "http"))
    else {
        return Err(SigningError::Destination);
    };
    let authority = url
        .port()
        .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"));
    HeaderValue::from_str(&authority).map_err(|_| SigningError::Destination)
}

fn reject_streaming(headers: &HeaderMap) -> Result<(), SigningError> {
    let values = |name| {
        headers
            .get_all(name)
            .iter()
            .filter_map(|value| value.to_str().ok())
    };
    let chunked = values(CONTENT_ENCODING.as_str())
        .flat_map(|value| value.split(','))
        .any(|encoding| encoding.trim().eq_ignore_ascii_case("aws-chunked"));
    let event_stream = values(CONTENT_TYPE.as_str()).any(|value| {
        let media = value.split(';').next().unwrap_or_default();
        media
            .trim()
            .eq_ignore_ascii_case("application/vnd.amazon.eventstream")
    });
    let streaming_hash = values(PAYLOAD_HASH)
        .any(|value| value.trim().to_ascii_uppercase().starts_with("STREAMING-"));
    if headers.contains_key(TRANSFER_ENCODING)
        || headers.contains_key(TRAILER)
        || headers.contains_key("x-amz-trailer")
        || headers.contains_key("x-amz-decoded-content-length")
        || chunked
        || event_stream
        || streaming_hash
    {
        return Err(SigningError::Streaming);
    }
    Ok(())
}

fn set_header(headers: &mut HeaderMap, name: &'static str, text: &str) -> Result<(), SigningError> {
    let mut value = HeaderValue::from_str(text).map_err(|_| SigningError::Header(name))?;
    value.set_sensitive(true);
    headers.insert(HeaderName::from_static(name), value);
    Ok(())
}

fn canonical_headers(headers: &HeaderMap) -> Result<(String, String), SigningError> {
    // SDKs and intermediaries can add or rewrite these headers after signing.
    let volatile = [
        "accept-encoding",
        "authorization",
        "connection",
        "content-length",
        "cookie",
        "expect",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        "user-agent",
        "x-amzn-trace-id",
        "x-amz-user-agent",
    ];
    let mut names: Vec<&str> = headers
        .keys()
        .map(HeaderName::as_str)
        .filter(|name| !volatile.contains(name))
        .collect();
    names.sort_unstable();
    let mut canonical = String::new();
    for name in &names {
        canonical.push_str(name);
        canonical.push(':');
        let mut values = headers.get_all(*name).iter().peekable();
        while let Some(value) = values.next() {
            // A valid HTTP header may contain interior tabs. Canonicalizing
            // bytes also preserves non-UTF-8 values until we can reject them.
            let value =
                std::str::from_utf8(value.as_bytes()).map_err(|_| SigningError::HeaderValue)?;
            for (i, word) in value.split_ascii_whitespace().enumerate() {
                if i != 0 {
                    canonical.push(' ');
                }
                canonical.push_str(word);
            }
            if values.peek().is_some() {
                canonical.push(',');
            }
        }
        canonical.push('\n');
    }
    Ok((canonical, names.join(";")))
}

fn canonical_path(path: &str, s3: bool) -> String {
    if s3 {
        // S3 object names preserve repeated slashes and are only encoded once.
        return path
            .split('/')
            .map(|segment| encode_component(segment, true, false))
            .collect::<Vec<_>>()
            .join("/");
    }
    // Url has resolved dot segments already. Ordinary AWS services collapse
    // repeated separators and apply URI encoding again to the wire path.
    let mut canonical = String::new();
    for segment in path.split('/').filter(|segment| !segment.is_empty()) {
        canonical.push('/');
        canonical.push_str(&encode_component(segment, false, false));
    }
    if canonical.is_empty() || path.ends_with('/') {
        canonical.push('/');
    }
    canonical
}

fn canonical_query(query: &str) -> String {
    let mut pairs: Vec<_> = query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            let name = encode_component(name, true, true);
            let value = encode_component(value, true, true);
            (name, value)
        })
        .collect();
    pairs.sort_unstable();
    pairs
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// RFC 3986 encoding, without losing non-UTF-8 percent-escaped query bytes.
fn encode_component(text: &str, decode_escapes: bool, form_query: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut remaining = text.as_bytes();
    while let [first, rest @ ..] = remaining {
        let (byte, tail) = match (*first, rest) {
            (b'%', [hi, lo, tail @ ..]) if decode_escapes => {
                match (char::from(*hi).to_digit(16), char::from(*lo).to_digit(16)) {
                    (Some(hi), Some(lo)) => (u8::try_from(hi * 16 + lo).unwrap_or_default(), tail),
                    _ => (*first, rest),
                }
            }
            (b'+', _) if form_query => (b' ', rest),
            _ => (*first, rest),
        };
        remaining = tail;
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

fn sha256(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn hmac(key: &[u8], text: &str) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts keys of any length");
    mac.update(text.as_bytes());
    mac.finalize().into_bytes().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::{Body, Method};
    use time::{Date, Month};

    const EMPTY_HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const DOC_SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";
    const S3_DOC_SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";

    fn at(year: i32, month: Month, day: u8, hour: u8, minute: u8, second: u8) -> OffsetDateTime {
        Date::from_calendar_date(year, month, day)
            .unwrap()
            .with_hms(hour, minute, second)
            .unwrap()
            .assume_utc()
    }

    fn request(method: Method, url: &str, headers: &[(&str, &str)], body: Option<&str>) -> Request {
        let mut request = Request::new(method, Url::parse(url).unwrap());
        for (name, value) in headers {
            request.headers_mut().insert(
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            );
        }
        *request.body_mut() = body.map(|text| Body::from(text.to_owned()));
        request
    }

    fn config(access_key: &str, secret_key: &str, service: &str) -> AwsSigV4 {
        AwsSigV4 {
            access_key: access_key.to_owned(),
            secret_key: secret_key.to_owned(),
            session_token: String::new(),
            region: "us-east-1".to_owned(),
            service: service.to_owned(),
        }
    }

    #[test]
    fn aws_sigv4_suite_vanilla_requests_match_published_vectors() {
        let suite_at = at(2015, Month::August, 30, 12, 36, 0);
        let cases = [
            (
                Method::GET,
                "https://example.amazonaws.com/",
                "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31",
            ),
            (
                Method::GET,
                "https://example.amazonaws.com/?Param2=value2&Param1=value1",
                "b97d918cfa904a5beff61c982a1b6f458b799221646efd99d3219ec94cdf2500",
            ),
            (
                Method::POST,
                "https://example.amazonaws.com/",
                "5da7c1a2acd57cee7505fc6676e4e544621c30862966e37dddb68e92efbe5d6b",
            ),
        ];
        for (method, url, signature) in cases {
            let mut request = request(method, url, &[], None);
            sign(
                &mut request,
                &config("AKIDEXAMPLE", DOC_SECRET, "service"),
                suite_at,
            )
            .unwrap();
            assert_eq!(
                request.headers()[AUTHORIZATION].to_str().unwrap(),
                format!(
                    "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders=host;x-amz-date, Signature={signature}"
                )
            );
        }
    }

    #[test]
    #[allow(clippy::type_complexity)]
    fn aws_sigv4_s3_document_vectors_match_published_examples() {
        let s3_at = at(2013, Month::May, 24, 0, 0, 0);
        let config = config("AKIAIOSFODNN7EXAMPLE", S3_DOC_SECRET, "s3");
        let cases: [(&str, Method, &str, &[(&str, &str)], Option<&str>, &str); 4] = [
            (
                "s3 GET object",
                Method::GET,
                "https://examplebucket.s3.amazonaws.com/test.txt",
                &[("Range", "bytes=0-9"), ("X-Amz-Content-Sha256", EMPTY_HASH)],
                None,
                "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41",
            ),
            (
                "s3 PUT object",
                Method::PUT,
                "https://examplebucket.s3.amazonaws.com/test%24file.text",
                &[
                    ("Date", "Fri, 24 May 2013 00:00:00 GMT"),
                    ("X-Amz-Storage-Class", "REDUCED_REDUNDANCY"),
                    (
                        "X-Amz-Content-Sha256",
                        "44ce7dd67c959e0d3524ffac1771dfbba87d2b6b4b4e99e42034a8b803f8b072",
                    ),
                ],
                Some("Welcome to Amazon S3."),
                "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=date;host;x-amz-content-sha256;x-amz-date;x-amz-storage-class, Signature=98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd",
            ),
            (
                "s3 GET lifecycle",
                Method::GET,
                "https://examplebucket.s3.amazonaws.com/?lifecycle",
                &[("X-Amz-Content-Sha256", EMPTY_HASH)],
                None,
                "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature=fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543",
            ),
            (
                "s3 list objects",
                Method::GET,
                "https://examplebucket.s3.amazonaws.com/?max-keys=2&prefix=J",
                &[("X-Amz-Content-Sha256", EMPTY_HASH)],
                None,
                "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature=34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7",
            ),
        ];
        for (name, method, url, headers, body, expected) in cases {
            let mut request = request(method, url, headers, body);
            sign(&mut request, &config, s3_at).unwrap();
            assert_eq!(
                request.headers()[AUTHORIZATION].to_str().unwrap(),
                expected,
                "{name}"
            );
        }
    }
}
