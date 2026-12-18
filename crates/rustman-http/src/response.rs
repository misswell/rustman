use std::io;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_compression::tokio::bufread::{BrotliDecoder, GzipDecoder, ZlibDecoder, ZstdDecoder};
use futures_util::TryStreamExt;
use reqwest::header::{CONTENT_ENCODING, HeaderMap};
use rustman_core::domain::headers::Headers;
use rustman_core::run::{BodySize, Response, ResponseTransfer};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::io::StreamReader;

use crate::sse::{SseOptions, SseReader};
use crate::{download::DownloadFile, error::SendError};

/// The `Accept-Encoding` sent unless the request sets its own: every
/// encoding [`read`] decodes.
pub(crate) const ACCEPTED_ENCODINGS: &str = "zstd,gzip,deflate,br";

/// How much more decoded body is read at a time.
const READ_CHUNK: usize = 16 * 1024;

#[derive(Debug, Clone, Copy)]
enum Encoding {
    Gzip,
    /// HTTP's `deflate` is zlib-wrapped.
    Deflate,
    Brotli,
    Zstd,
}

impl Encoding {
    /// The encoding `Content-Encoding` names, when it is a single one Rustman
    /// decodes. Anything else is kept as received.
    fn of(headers: &HeaderMap) -> Option<Self> {
        match headers.get(CONTENT_ENCODING)?.as_bytes() {
            b"gzip" => Some(Self::Gzip),
            b"deflate" => Some(Self::Deflate),
            b"br" => Some(Self::Brotli),
            b"zstd" => Some(Self::Zstd),
            _ => None,
        }
    }
}

/// Keeps at most `limit` decoded bytes. Only an explicit download reads the
/// rest of the stream. The headers are kept as received.
pub(crate) async fn read(
    response: reqwest::Response,
    limit: usize,
    download: Option<&mut DownloadFile<'_>>,
    sse: Option<&SseOptions>,
) -> Result<Response, SendError> {
    let status = response.status();
    let protocol = format!("{:?}", response.version());
    let response_headers_bytes = header_bytes(&response);
    let headers: Headers = response
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str(), String::from_utf8_lossy(value.as_bytes())))
        .collect();
    let encoding = Encoding::of(response.headers());
    let content_type = headers.get("content-type").unwrap_or_default().to_owned();
    let mut sse = sse.and_then(|options| {
        if content_type
            .split(';')
            .next()
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("text/event-stream"))
        {
            let observed_headers = headers
                .iter()
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect();
            Some(SseReader::new(
                options.clone(),
                status.as_u16(),
                content_type,
                observed_headers,
            ))
        } else {
            options.unsupported(content_type);
            None
        }
    });
    let expected = response.content_length().filter(|_| encoding.is_none());
    let mut capture = Capture {
        body: Vec::with_capacity(
            usize::try_from(expected.unwrap_or(0))
                .unwrap_or(0)
                .min(limit),
        ),
        limit,
        decoded: 0,
        download,
        sse: sse.as_mut(),
    };
    if let Some(file) = capture.download.as_mut() {
        file.start(expected);
    }
    let wire = match encoding {
        None => read_plain(response, &mut capture).await?,
        Some(encoding) => read_decoded(response, encoding, &mut capture).await?,
    };
    if let Some(sse) = capture.sse.take() {
        sse.finish()?;
    }
    capture.body.shrink_to_fit();
    Ok(Response {
        status: status.as_u16(),
        reason: status.canonical_reason().unwrap_or_default().to_owned(),
        headers,
        body: capture.body,
        truncated: capture.decoded > limit,
        size: BodySize {
            wire,
            decoded: capture.decoded,
        },
        redirects: Vec::new(),
        transfer: ResponseTransfer {
            protocol,
            response_headers_bytes,
            ..Default::default()
        },
    })
}

/// Serialized bytes of the status line and response headers, approximated for
/// the performance page. HTTP/2 compresses headers on the wire, so this
/// reports the decoded header block HTTP/1.x would carry.
fn header_bytes(response: &reqwest::Response) -> u64 {
    let version = format!("{:?}", response.version());
    let status = response.status();
    let reason = status.canonical_reason().unwrap_or("");
    let line = version.len() + 1 + 3 + 1 + reason.len() + 2;
    let fields: usize = response
        .headers()
        .iter()
        .map(|(name, value)| name.as_str().len() + 2 + value.as_bytes().len() + 2)
        .sum();
    u64::try_from(line + fields + 2).unwrap_or(u64::MAX)
}

struct Capture<'file, 'target> {
    body: Vec<u8>,
    limit: usize,
    decoded: usize,
    download: Option<&'file mut DownloadFile<'target>>,
    sse: Option<&'file mut SseReader>,
}

impl Capture<'_, '_> {
    fn needs_more(&self) -> bool {
        self.download.is_some() || self.sse.is_some() || self.decoded <= self.limit
    }

    async fn push(&mut self, bytes: &[u8]) -> Result<(), SendError> {
        let keep = self.limit.saturating_sub(self.body.len()).min(bytes.len());
        self.body.extend_from_slice(&bytes[..keep]);
        self.decoded = self.decoded.saturating_add(bytes.len());
        if let Some(file) = &mut self.download {
            file.write(bytes).await?;
        }
        if let Some(sse) = &mut self.sse {
            sse.push(bytes)?;
        }
        Ok(())
    }
}

async fn read_plain(
    mut response: reqwest::Response,
    capture: &mut Capture<'_, '_>,
) -> Result<usize, SendError> {
    while capture.needs_more()
        && let Some(chunk) = response.chunk().await.map_err(SendError::ReadBody)?
    {
        capture.push(&chunk).await?;
    }
    Ok(capture.decoded)
}

async fn read_decoded(
    response: reqwest::Response,
    encoding: Encoding,
    capture: &mut Capture<'_, '_>,
) -> Result<usize, SendError> {
    let wire = AtomicUsize::new(0);
    let input = StreamReader::new(
        response
            .bytes_stream()
            .inspect_ok(|chunk| {
                wire.fetch_add(chunk.len(), Ordering::Relaxed);
            })
            .map_err(io::Error::other),
    );
    let read = match encoding {
        Encoding::Gzip => {
            let mut decoder = GzipDecoder::new(input);
            decoder.multiple_members(true);
            drain(decoder, capture).await
        }
        Encoding::Deflate => {
            let mut decoder = ZlibDecoder::new(input);
            decoder.multiple_members(capture.download.is_some());
            drain(decoder, capture).await
        }
        Encoding::Brotli => {
            let mut decoder = BrotliDecoder::new(input);
            decoder.multiple_members(capture.download.is_some());
            drain(decoder, capture).await
        }
        Encoding::Zstd => {
            let mut decoder = ZstdDecoder::new(input);
            decoder.multiple_members(true);
            drain(decoder, capture).await
        }
    };
    let wire = wire.into_inner();
    match read {
        // HEAD and 304 can have an encoding header and no body.
        Err(SendError::Decode(_)) if wire == 0 => Ok(wire),
        Ok(()) => Ok(wire),
        Err(e) => Err(e),
    }
}

async fn drain(reader: impl AsyncRead, capture: &mut Capture<'_, '_>) -> Result<(), SendError> {
    let mut reader = pin!(reader);
    let mut chunk = vec![0; READ_CHUNK];
    while capture.needs_more() {
        let bytes = reader
            .read(&mut chunk)
            .await
            .map_err(|e| match e.downcast() {
                Ok(e) => SendError::ReadBody(e),
                Err(e) => SendError::Decode(e),
            })?;
        if bytes == 0 {
            break;
        }
        capture.push(&chunk[..bytes]).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use async_compression::tokio::bufread::{BrotliEncoder, GzipEncoder, ZlibEncoder, ZstdEncoder};
    use futures_util::stream;
    use reqwest::Body;

    use super::*;

    async fn read(response: reqwest::Response, limit: usize) -> Result<Response, SendError> {
        super::read(response, limit, None, None).await
    }

    fn response(encoding: Option<&str>, chunks: Vec<Vec<u8>>) -> reqwest::Response {
        let chunks: Vec<Result<Vec<u8>, io::Error>> = chunks.into_iter().map(Ok).collect();
        let mut builder = http::Response::builder();
        if let Some(encoding) = encoding {
            builder = builder.header("content-encoding", encoding);
        }
        reqwest::Response::from(
            builder
                .body(Body::wrap_stream(stream::iter(chunks)))
                .unwrap(),
        )
    }

    async fn encoded(encoding: &str, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        match encoding {
            "gzip" => GzipEncoder::new(data).read_to_end(&mut out).await,
            "deflate" => ZlibEncoder::new(data).read_to_end(&mut out).await,
            "br" => BrotliEncoder::new(data).read_to_end(&mut out).await,
            "zstd" => ZstdEncoder::new(data).read_to_end(&mut out).await,
            other => unreachable!("{other}"),
        }
        .unwrap();
        out
    }

    #[tokio::test]
    async fn a_small_body_is_read_whole() {
        let out = read(
            response(None, vec![b"hello ".to_vec(), b"world".to_vec()]),
            64,
        )
        .await
        .unwrap();
        assert_eq!(out.body, b"hello world");
        assert_eq!(
            out.size,
            BodySize {
                wire: 11,
                decoded: 11
            }
        );
        assert!(!out.truncated);
    }

    #[tokio::test]
    async fn reading_stops_past_the_limit() {
        let out = read(response(None, vec![vec![b'a'; 100]; 50]), 250)
            .await
            .unwrap();
        assert_eq!(out.body.len(), 250);
        assert!(out.truncated, "the body is marked partial");
        assert!(out.size.wire <= 300, "read stopped early: {:?}", out.size);
    }

    #[tokio::test]
    async fn every_accepted_encoding_is_decoded_and_its_wire_facts_kept() {
        let text = br#"{"hello":"world","pad":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}"#;
        for encoding in ACCEPTED_ENCODINGS.split(',') {
            let wire = encoded(encoding, text).await;
            let halves = wire
                .chunks(wire.len() / 2 + 1)
                .map(<[u8]>::to_vec)
                .collect();
            let out = read(response(Some(encoding), halves), 1024).await.unwrap();
            assert_eq!(out.body, text, "{encoding}");
            assert_eq!(
                out.size,
                BodySize {
                    wire: wire.len(),
                    decoded: text.len()
                },
                "{encoding}"
            );
            assert_eq!(out.headers.get("content-encoding"), Some(encoding));
        }
    }

    #[tokio::test]
    async fn a_compression_bomb_is_read_only_to_the_limit() {
        let wire = encoded("gzip", &vec![0; 4_000_000]).await;
        let chunks = wire.chunks(64).map(<[u8]>::to_vec).collect();
        let out = read(response(Some("gzip"), chunks), 1000).await.unwrap();
        assert!(out.truncated);
        assert_eq!(out.body.len(), 1000);
        assert!(
            out.size.wire < wire.len(),
            "read stopped early: {:?}",
            out.size
        );
    }

    #[tokio::test]
    async fn a_download_keeps_only_the_preview_in_memory_for_each_supported_encoding() {
        let directory = rustman_testkit::TempDir::new("decoded-download");
        let expected = b"decoded response\n".repeat(3000);
        for encoding in ACCEPTED_ENCODINGS.split(',') {
            let wire = encoded(encoding, &expected).await;
            let path = directory.path().join(encoding);
            let target = crate::ResponseDownload::new(path.clone(), |_| {});
            let mut file = DownloadFile::open(&target).await.unwrap();
            let out = super::read(
                response(Some(encoding), vec![wire.clone()]),
                100,
                Some(&mut file),
                None,
            )
            .await
            .unwrap();
            file.finish(&tokio_util::sync::CancellationToken::new())
                .await
                .unwrap();

            assert_eq!(out.body, expected[..100], "{encoding}");
            assert!(out.truncated);
            assert_eq!(out.size.decoded, expected.len());
            assert_eq!(out.size.wire, wire.len());
            assert_eq!(std::fs::read(path).unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn a_download_rejects_an_incomplete_gzip_stream_after_the_preview_limit() {
        let directory = rustman_testkit::TempDir::new("incomplete-download");
        let path = directory.path().join("response.txt");
        std::fs::write(&path, b"existing").unwrap();
        let mut wire = encoded("gzip", &b"decoded response\n".repeat(3000)).await;
        wire.pop();
        let target = crate::ResponseDownload::new(path.clone(), |_| {});
        let mut file = DownloadFile::open(&target).await.unwrap();
        let result = super::read(
            response(Some("gzip"), vec![wire]),
            100,
            Some(&mut file),
            None,
        )
        .await;
        assert!(matches!(result, Err(SendError::Decode(_))));
        drop(file);
        assert_eq!(std::fs::read(path).unwrap(), b"existing");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn an_encoded_empty_body_is_empty() {
        let out = read(response(Some("gzip"), Vec::new()), 64).await.unwrap();
        assert!(out.body.is_empty() && !out.truncated);
    }

    #[tokio::test]
    async fn a_transport_error_before_the_first_encoded_byte_is_an_error() {
        let failing = stream::iter([Err::<Vec<u8>, _>(io::Error::other("connection reset"))]);
        let raw = http::Response::builder()
            .header("content-encoding", "gzip")
            .body(Body::wrap_stream(failing))
            .unwrap();
        let err = read(reqwest::Response::from(raw), 64).await.unwrap_err();
        assert!(matches!(err, SendError::ReadBody(_)), "{err}");
    }

    #[tokio::test]
    async fn a_corrupt_encoding_is_an_error() {
        let err = read(
            response(Some("gzip"), vec![b"not gzip at all".to_vec()]),
            64,
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string()
                .starts_with("Read body: error decoding response body: "),
            "{err}"
        );
    }

    #[tokio::test]
    async fn unknown_or_stacked_encodings_are_kept_as_received() {
        for encoding in ["compress", "gzip, br", "GZIP"] {
            let out = read(response(Some(encoding), vec![b"raw".to_vec()]), 64)
                .await
                .unwrap();
            assert_eq!(out.body, b"raw", "{encoding}");
        }
    }

    #[tokio::test]
    async fn header_values_that_are_not_utf8_are_kept() {
        let raw = http::Response::builder()
            .header("x-raw", &b"caf\xe9"[..])
            .header("set-cookie", "a=1")
            .header("set-cookie", "b=2")
            .body(Body::from(Vec::new()))
            .unwrap();
        let out = read(reqwest::Response::from(raw), 64).await.unwrap();
        assert_eq!(out.headers.get("x-raw"), Some("caf\u{fffd}"));
        assert_eq!(
            out.headers.get_all("set-cookie").collect::<Vec<_>>(),
            ["a=1", "b=2"]
        );
    }
}
