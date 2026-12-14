//! An NTLM exchange owns the HTTP/1.1 connection until its final body is read.

use std::net::SocketAddr;
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http::header::{
    AUTHORIZATION, CONNECTION, CONTENT_LENGTH, COOKIE, HOST, PROXY_AUTHORIZATION,
    TRANSFER_ENCODING, UPGRADE, USER_AGENT, WWW_AUTHENTICATE,
};
use http::{HeaderMap, HeaderValue, Method, Request, StatusCode, Uri, Version};
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use reqwest::cookie::CookieStore as _;
use reqwest::{Body, Url};
use rustls::ClientConfig;
use rustls::crypto::aws_lc_rs::default_provider;
use rustls::pki_types::ServerName;
use rustls::version::{TLS12, TLS13};
use rustls_platform_verifier::BuilderVerifierExt as _;
use rustman_core::run::Response;
use sha2::{Digest as _, Sha224, Sha256, Sha384, Sha512};
use sspi::{
    AuthIdentity, BufferType, ClientRequestFlags, CredentialUse, DataRepresentation, Ntlm,
    SecurityBuffer, SecurityStatus, Sspi as _, SspiImpl as _, Username,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_util::task::AbortOnDropHandle;
use x509_parser::prelude::{FromDer as _, X509Certificate};
use x509_parser::signature_algorithm::SignatureAlgorithm;

use crate::client::{TlsPin, USER_AGENT as APP_USER_AGENT};
use crate::error::SendError;
use crate::response;

// A challenge fits in one HTTP header. Cap it before passing bytes to SSPI.
const MAX_TOKEN_LENGTH: usize = 32 * 1024;
const MAX_IDENTITY_FIELD: usize = 1024;

#[derive(Debug, thiserror::Error)]
pub(crate) enum NtlmError {
    #[error("NTLM needs an HTTP or HTTPS origin without URL credentials")]
    Origin,
    #[error("Could not resolve the NTLM origin")]
    Dns,
    #[error("Could not connect to the NTLM origin")]
    Connect,
    #[error("Could not establish a verified TLS connection to the NTLM origin")]
    Tls,
    #[error("NTLM cannot use the current insecure-certificate or mTLS connection settings")]
    TlsSettings,
    #[error("NTLM requires a buffered body and cannot send multipart uploads")]
    Streaming,
    #[error("Could not derive NTLM channel binding from the server certificate")]
    ChannelBinding,
    #[error("The NTLM connection closed or failed during the exchange")]
    Exchange,
    #[error("The server did not offer NTLM authentication on HEAD")]
    NotOffered,
    #[error("The server returned an invalid NTLM challenge")]
    Challenge,
    #[error("Could not prepare NTLM credentials")]
    Identity,
    #[error("Request timed out during NTLM")]
    Timeout,
}

pub(crate) struct Credentials {
    pub(crate) user: String,
    pub(crate) pass: String,
    pub(crate) domain: String,
}

pub(crate) async fn send(
    request: reqwest::Request,
    credentials: Credentials,
    cookies: &reqwest_cookie_store::CookieStoreRwLock,
    pin: TlsPin,
    address: Option<SocketAddr>,
    body_limit: usize,
    download: Option<&mut crate::download::DownloadFile<'_>>,
) -> Result<Response, SendError> {
    let url = request.url().clone();
    let host = url.host_str().ok_or(NtlmError::Origin)?;
    let dns_name = host.trim_matches(['[', ']']);
    let port = url.port_or_known_default().ok_or(NtlmError::Origin)?;
    if !matches!(url.scheme(), "https" | "http")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(NtlmError::Origin.into());
    }
    let authority = url
        .port()
        .map_or_else(|| host.to_owned(), |p| format!("{host}:{p}"));
    let target: Uri = url
        .query()
        .map_or_else(
            || url.path().parse(),
            |query| format!("{}?{query}", url.path()).parse(),
        )
        .map_err(|_| NtlmError::Origin)?;
    let mut request: Request<Body> = request.try_into().map_err(|_| NtlmError::Origin)?;
    *request.uri_mut() = target;
    *request.version_mut() = Version::HTTP_11;
    let headers = request.headers_mut();
    for name in [
        AUTHORIZATION,
        PROXY_AUTHORIZATION,
        CONNECTION,
        CONTENT_LENGTH,
        TRANSFER_ENCODING,
        UPGRADE,
    ] {
        headers.remove(name);
    }
    headers.insert(
        HOST,
        HeaderValue::try_from(authority).map_err(|_| NtlmError::Origin)?,
    );
    headers
        .entry(USER_AGENT)
        .or_insert(HeaderValue::from_static(APP_USER_AGENT));

    let address = match address {
        Some(address) if address.port() == port => address,
        Some(_) => return Err(NtlmError::Origin.into()),
        None => tokio::net::lookup_host((dns_name, port))
            .await
            .map_err(|_| NtlmError::Dns)?
            .next()
            .ok_or(NtlmError::Dns)?,
    };
    // One call with one SocketAddr. There is no retry, pool or proxy.
    let socket = TcpStream::connect(address)
        .await
        .map_err(|_| NtlmError::Connect)?;
    let exchange = Exchange {
        request,
        url: &url,
        credentials,
        cookies,
        body_limit,
        download,
    };
    if url.scheme() == "http" {
        return exchange.run(socket, None).await;
    }
    let name = ServerName::try_from(dns_name.to_owned()).map_err(|_| NtlmError::Origin)?;
    let tls = tls_config(pin)?;
    let socket = TlsConnector::from(Arc::new(tls))
        .connect(name, socket)
        .await
        .map_err(|_| NtlmError::Tls)?;
    let certificate = socket
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|certificates| certificates.first())
        .ok_or(NtlmError::ChannelBinding)?;
    let binding = channel_binding(certificate.as_ref())?;
    exchange.run(socket, Some(binding)).await
}

fn tls_config(pin: TlsPin) -> Result<ClientConfig, NtlmError> {
    let versions = match pin {
        TlsPin::Any => &[&TLS13, &TLS12][..],
        TlsPin::Tls12 => &[&TLS12],
        TlsPin::Tls13 => &[&TLS13],
    };
    let mut tls = ClientConfig::builder_with_provider(Arc::new(default_provider()))
        .with_protocol_versions(versions)
        .map_err(|_| NtlmError::Tls)?
        .with_platform_verifier()
        .map_err(|_| NtlmError::Tls)?
        .with_no_client_auth();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(tls)
}

fn channel_binding(der: &[u8]) -> Result<Vec<u8>, NtlmError> {
    let (_, cert) = X509Certificate::from_der(der).map_err(|_| NtlmError::ChannelBinding)?;
    let signature = &cert.signature_algorithm;
    let oid = signature.algorithm.to_id_string();
    let digest = if let Ok(SignatureAlgorithm::RSASSA_PSS(params)) =
        SignatureAlgorithm::try_from(signature)
    {
        match params.hash_algorithm_oid().to_id_string().as_str() {
            "1.3.14.3.2.26" | "2.16.840.1.101.3.4.2.1" => Sha256::digest(der).to_vec(),
            "2.16.840.1.101.3.4.2.2" => Sha384::digest(der).to_vec(),
            "2.16.840.1.101.3.4.2.3" => Sha512::digest(der).to_vec(),
            "2.16.840.1.101.3.4.2.4" => Sha224::digest(der).to_vec(),
            _ => return Err(NtlmError::ChannelBinding),
        }
    } else {
        match oid.as_str() {
            // RFC 5929 substitutes SHA-256 for MD5 and SHA-1.
            "1.2.840.113549.1.1.4"
            | "1.2.840.113549.1.1.5"
            | "1.2.840.113549.1.1.11"
            | "1.2.840.113549.1.1.16"
            | "1.2.840.10040.4.3"
            | "1.2.840.10045.4.1"
            | "1.2.840.10045.4.3.2"
            | "1.3.101.112"
            | "1.3.101.113" => Sha256::digest(der).to_vec(),
            "1.2.840.113549.1.1.12" | "1.2.840.10045.4.3.3" => Sha384::digest(der).to_vec(),
            "1.2.840.113549.1.1.13" | "1.2.840.10045.4.3.4" => Sha512::digest(der).to_vec(),
            "1.2.840.113549.1.1.14"
            | "1.2.840.113549.1.1.15"
            | "2.16.840.1.101.3.4.3.1"
            | "1.2.840.10045.4.3.1" => Sha224::digest(der).to_vec(),
            _ => return Err(NtlmError::ChannelBinding),
        }
    };
    let mut binding = b"tls-server-end-point:".to_vec();
    binding.extend_from_slice(&digest);
    Ok(binding)
}

struct Exchange<'a, 'file, 'target> {
    request: Request<Body>,
    url: &'a Url,
    credentials: Credentials,
    cookies: &'a reqwest_cookie_store::CookieStoreRwLock,
    body_limit: usize,
    download: Option<&'file mut crate::download::DownloadFile<'target>>,
}

impl Exchange<'_, '_, '_> {
    async fn run(
        mut self,
        socket: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        binding: Option<Vec<u8>>,
    ) -> Result<Response, SendError> {
        let (mut sender, connection) = http1::handshake(TokioIo::new(socket))
            .await
            .map_err(|_| NtlmError::Exchange)?;
        // Cancellation, errors and the response cap all close this exact socket.
        let _connection = AbortOnDropHandle::new(tokio::spawn(connection));
        let first = send_one(&mut sender, self.probe(None)?, self.url, self.cookies).await?;
        if first.status() != StatusCode::UNAUTHORIZED
            || !ntlm_offers(first.headers()).any(str::is_empty)
        {
            return Err(NtlmError::NotOffered.into());
        }
        drop(first);

        let (mut ntlm, identity) = self.credentials.context(binding.as_deref())?;
        let negotiate = token(
            &mut ntlm,
            &identity,
            Vec::new(),
            SecurityStatus::ContinueNeeded,
        )?;
        let second = send_one(
            &mut sender,
            self.probe(Some(negotiate))?,
            self.url,
            self.cookies,
        )
        .await?;
        let challenge = challenge(&second)?;
        drop(second);

        let authenticate = token(&mut ntlm, &identity, challenge, SecurityStatus::Ok)?;
        self.request
            .headers_mut()
            .insert(AUTHORIZATION, authenticate);
        let mut final_response =
            send_one(&mut sender, self.request, self.url, self.cookies).await?;
        // A final 401 can carry another challenge token; that is session data,
        // so it must not enter response history, MCP output or diagnostics.
        final_response.headers_mut().remove(WWW_AUTHENTICATE);
        // Expose the final status and body as usual, including 401 and 3xx.
        // Reuse the shared capped decoder for this streaming Hyper response.
        response::read(
            reqwest::Response::from(final_response.map(Body::wrap)),
            self.body_limit,
            self.download,
            None,
        )
        .await
    }

    fn probe(&self, authorization: Option<HeaderValue>) -> Result<Request<Body>, NtlmError> {
        // HEAD avoids running a user operation before credentials are accepted.
        let mut probe = Request::builder()
            .method(Method::HEAD)
            .uri(self.request.uri())
            .body(Body::from(""))
            .map_err(|_| NtlmError::Origin)?;
        *probe.headers_mut() = self.request.headers().clone();
        probe
            .headers_mut()
            .insert(HOST, self.request.headers()[HOST].clone());
        probe
            .headers_mut()
            .insert(USER_AGENT, self.request.headers()[USER_AGENT].clone());
        if let Some(cookie) = self.request.headers().get(COOKIE) {
            probe.headers_mut().insert(COOKIE, cookie.clone());
        }
        if let Some(authorization) = authorization {
            probe.headers_mut().insert(AUTHORIZATION, authorization);
        }
        Ok(probe)
    }
}

async fn send_one(
    sender: &mut http1::SendRequest<Body>,
    mut request: Request<Body>,
    url: &Url,
    cookies: &reqwest_cookie_store::CookieStoreRwLock,
) -> Result<http::Response<Incoming>, NtlmError> {
    if let Some(cookie) = crate::cookies::strict_cookie_header(cookies, url) {
        request.headers_mut().entry(COOKIE).or_insert(cookie);
    }
    sender.ready().await.map_err(|_| NtlmError::Exchange)?;
    let response = sender
        .send_request(request)
        .await
        .map_err(|_| NtlmError::Exchange)?;
    cookies.set_cookies(
        &mut response.headers().get_all(http::header::SET_COOKIE).iter(),
        url,
    );
    Ok(response)
}

impl Credentials {
    fn context(&self, binding: Option<&[u8]>) -> Result<(Ntlm, AuthIdentity), NtlmError> {
        if self.user.is_empty()
            || [&self.user, &self.pass, &self.domain]
                .iter()
                .any(|field| field.len() > MAX_IDENTITY_FIELD)
        {
            return Err(NtlmError::Identity);
        }
        let username = if self.domain.is_empty() {
            Username::parse(&self.user)
        } else {
            Username::new(&self.user, Some(&self.domain))
        }
        .map_err(|_| NtlmError::Identity)?;
        let mut ntlm = Ntlm::new();
        if let Some(binding) = binding {
            ntlm.set_channel_bindings(binding);
        }
        Ok((
            ntlm,
            AuthIdentity {
                username,
                password: self.pass.clone().into(),
            },
        ))
    }
}

fn token(
    ntlm: &mut Ntlm,
    identity: &AuthIdentity,
    input: Vec<u8>,
    expected: SecurityStatus,
) -> Result<HeaderValue, NtlmError> {
    // SSPI traces its raw security buffers. Suppress trace dispatch only while
    // minting a token, without changing logging on any other thread or task.
    tracing::dispatcher::with_default(&tracing::Dispatch::none(), || {
        let mut credentials = ntlm
            .acquire_credentials_handle()
            .with_credential_use(CredentialUse::Outbound)
            .with_auth_data(identity)
            .execute(ntlm)
            .map_err(|_| NtlmError::Identity)?;
        let mut output = [SecurityBuffer::new(Vec::new(), BufferType::Token)];
        let mut input = [SecurityBuffer::new(input, BufferType::Token)];
        let mut exchange = ntlm
            .initialize_security_context()
            .with_credentials_handle(&mut credentials.credentials_handle)
            .with_context_requirements(ClientRequestFlags::empty())
            .with_target_data_representation(DataRepresentation::Native)
            .with_input(&mut input)
            .with_output(&mut output);
        let result = ntlm
            .initialize_security_context_impl(&mut exchange)
            .map_err(|_| NtlmError::Challenge)?
            .resolve_to_result()
            .map_err(|_| NtlmError::Challenge)?;
        if result.status != expected {
            return Err(NtlmError::Challenge);
        }
        let [output] = output;
        let mut header = HeaderValue::try_from(format!("NTLM {}", STANDARD.encode(output.buffer)))
            .map_err(|_| NtlmError::Challenge)?;
        header.set_sensitive(true);
        Ok(header)
    })
}

fn ntlm_offers(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    headers
        .get_all(WWW_AUTHENTICATE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| {
            // Auth challenges can share a field with quoted parameters.
            let mut quoted = false;
            let mut escaped = false;
            value.split(move |ch| {
                if escaped {
                    escaped = false;
                } else if quoted && ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    quoted = !quoted;
                } else if ch == ',' && !quoted {
                    return true;
                }
                false
            })
        })
        .filter_map(|value| {
            let value = value.trim();
            let end = value.find([' ', '\t']).unwrap_or(value.len());
            let (scheme, token) = value.split_at(end);
            scheme.eq_ignore_ascii_case("ntlm").then(|| token.trim())
        })
}

fn challenge(response: &http::Response<Incoming>) -> Result<Vec<u8>, NtlmError> {
    challenge_token(response.status(), response.headers())
}

fn challenge_token(status: StatusCode, headers: &HeaderMap) -> Result<Vec<u8>, NtlmError> {
    if status != StatusCode::UNAUTHORIZED {
        return Err(NtlmError::Challenge);
    }
    let mut offers = ntlm_offers(headers).filter(|offer| !offer.is_empty());
    let encoded = offers.next().ok_or(NtlmError::Challenge)?;
    if offers.next().is_some() || encoded.len() > MAX_TOKEN_LENGTH {
        return Err(NtlmError::Challenge);
    }
    STANDARD.decode(encoded).map_err(|_| NtlmError::Challenge)
}

#[cfg(test)]
mod tests {
    use super::{challenge_token, channel_binding, ntlm_offers};
    use http::StatusCode;
    use http::header::{HeaderMap, HeaderValue, WWW_AUTHENTICATE};
    use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256};
    use sha2::{Digest as _, Sha256};

    fn headers(values: &[&str]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(WWW_AUTHENTICATE, HeaderValue::from_str(value).unwrap());
        }
        headers
    }

    #[test]
    fn parses_ntlm_among_quoted_commas_and_other_schemes() {
        let map = headers(&[
            r#"Basic realm="a,b", NTLM"#,
            r#"Digest realm="quoted\",comma", NTLM dG9rZW4="#,
        ]);
        let offers = ntlm_offers(&map).collect::<Vec<_>>();
        assert_eq!(offers, ["", "dG9rZW4="]);
    }

    #[test]
    fn accepts_one_nonempty_challenge_token() {
        assert_eq!(
            challenge_token(
                StatusCode::UNAUTHORIZED,
                &headers(&[r#"Basic realm="login", NTLM dG9rZW4="#]),
            )
            .unwrap(),
            b"token",
        );
    }

    #[test]
    fn rejects_missing_duplicate_malformed_and_oversized_tokens() {
        for headers in [
            headers(&["NTLM"]),
            headers(&["NTLM dG9rZW4=", "NTLM b3RoZXI="]),
            headers(&["NTLM not-base64"]),
            headers(&[&format!("NTLM {}", "A".repeat(32 * 1024 + 1))]),
        ] {
            assert!(challenge_token(StatusCode::UNAUTHORIZED, &headers).is_err());
        }
        assert!(challenge_token(StatusCode::OK, &headers(&["NTLM dG9rZW4="])).is_err(),);
    }

    #[test]
    fn channel_binding_hashes_the_end_entity_certificate() {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let cert = CertificateParams::new(Vec::new())
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let binding = channel_binding(cert.der()).unwrap();
        assert_eq!(
            binding.strip_prefix(b"tls-server-end-point:").unwrap(),
            Sha256::digest(cert.der()).as_slice(),
        );
    }
}
