use std::time::Instant;

use reqwest::header::AUTHORIZATION;
use reqwest::{Client, StatusCode};
use rustman_core::domain::resolved::ResolvedRequest;
use rustman_core::domain::response::Redirect;
use rustman_core::run::{HttpTransport, Response, SendOptions, TransportError};
use tokio_util::sync::CancellationToken;

use crate::client::{
    TlsOptions, build_direct_with_shared_cookies, build_with_shared_cookies, is_loopback,
};
use crate::client_certificate::{self, ClientCertificate};
use crate::cookies::{SharedCookieJar, new_shared_cookie_jar};
use crate::download::{DownloadFile, ResponseDownload};
use crate::error::SendError;
use crate::request::Built;
use crate::sse::SseOptions;
use crate::{digest, oauth1, redirect, request, response};

/// [`HttpTransport`] over a reqwest [`Client`], whose cookie store, pool and
/// TLS settings every request shares.
#[derive(Debug, Clone)]
pub struct ReqwestTransport {
    client: Client,
    /// Same TLS, cookies and redirect policy, but never proxied. Loopback
    /// requests use this even when the system proxy is active: a proxy cannot
    /// reach the user's own machine, and a local 502 from the proxy hides the
    /// real connection result (usually refused).
    direct_client: Client,
    cookies: SharedCookieJar,
    tls: TlsOptions,
    client_certificates: Vec<ClientCertificate>,
    download: Option<(ResponseDownload, CancellationToken)>,
    upload: Option<(crate::RequestUpload, CancellationToken)>,
    sse: Option<(SseOptions, CancellationToken)>,
}

impl ReqwestTransport {
    /// Builds the shared send transport with a cookie jar used by both
    /// ordinary and client-certificate connections.
    pub fn with_tls(tls: TlsOptions) -> Result<Self, String> {
        Self::with_tls_and_cookies(tls, new_shared_cookie_jar(None)?)
    }

    /// Reuses one persistent jar across clients rebuilt for different TLS
    /// settings.
    pub fn with_tls_and_cookies(tls: TlsOptions, cookies: SharedCookieJar) -> Result<Self, String> {
        let client = build_with_shared_cookies(tls, &cookies)?;
        let direct_client = build_direct_with_shared_cookies(tls, &cookies)?;
        Ok(Self {
            client,
            direct_client,
            cookies,
            tls,
            client_certificates: Vec::new(),
            download: None,
            upload: None,
            sse: None,
        })
    }

    pub fn with_client_certificates(mut self, certificates: Vec<ClientCertificate>) -> Self {
        self.client_certificates = certificates;
        self
    }

    /// Pick the client for a hop: a matching client certificate takes over,
    /// loopback goes direct, and everything else uses the proxied client.
    fn client_for<'a>(&'a self, identity: Option<&'a Client>, url: &reqwest::Url) -> &'a Client {
        if let Some(identity) = identity {
            identity
        } else if is_loopback(url) {
            &self.direct_client
        } else {
            &self.client
        }
    }

    /// Supply only files explicitly chosen for this request.
    pub fn with_upload(mut self, upload: crate::RequestUpload, cancel: CancellationToken) -> Self {
        self.upload = Some((upload, cancel));
        self
    }

    /// Save the next response to a local file while keeping the usual bounded preview.
    pub fn with_download(mut self, download: ResponseDownload, cancel: CancellationToken) -> Self {
        self.download = Some((download, cancel));
        self
    }

    /// Parse complete SSE events while bytes are arriving. The send resolves
    /// when the server closes the stream or the token is cancelled.
    pub fn with_sse(mut self, options: SseOptions, cancel: CancellationToken) -> Self {
        self.sse = Some((options, cancel));
        self
    }

    async fn download(
        &self,
        request: ResolvedRequest<'_>,
        options: &SendOptions,
        target: &ResponseDownload,
        cancel: &CancellationToken,
    ) -> Result<Response, SendError> {
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(SendError::DownloadCancelled),
            result = async {
                let mut file = DownloadFile::open(target).await?;
                let response = exchange(
                    self,
                    request,
                    options,
                    Some(&mut file),
                    self.sse.as_ref().map(|entry| &entry.0),
                )
                .await?;
                file.finish(cancel).await?;
                Ok(response)
            } => result,
        }
    }
}

impl HttpTransport for ReqwestTransport {
    async fn send(
        &self,
        request: ResolvedRequest<'_>,
        options: &SendOptions,
    ) -> Result<Response, TransportError> {
        let send = async {
            if let Some((target, cancel)) = &self.download {
                self.download(request, options, target, cancel).await
            } else {
                exchange(
                    self,
                    request,
                    options,
                    None,
                    self.sse.as_ref().map(|entry| &entry.0),
                )
                .await
            }
        };
        let cancel = self
            .upload
            .as_ref()
            .map(|(_, cancel)| cancel)
            .or_else(|| self.sse.as_ref().map(|(_, cancel)| cancel));
        let result = if let Some(cancel) = cancel {
            tokio::select! {
                biased;
                () = cancel.cancelled() => Err(if self.sse.is_some() {
                    SendError::StreamCancelled
                } else {
                    SendError::UploadCancelled
                }),
                result = send => result,
            }
        } else {
            send.await
        };
        result.map_err(|e| TransportError::new(e.to_string()))
    }
}

/// Sends `request`, following redirects by hand (see [`redirect::follow`]),
/// all within one timeout.
async fn exchange(
    transport: &ReqwestTransport,
    request: ResolvedRequest<'_>,
    options: &SendOptions,
    download: Option<&mut DownloadFile<'_>>,
    sse: Option<&SseOptions>,
) -> Result<Response, SendError> {
    if let Some(guard) = &options.guard {
        guard(&request.full_url()).map_err(SendError::Blocked)?;
    }
    let deadline = Instant::now() + options.timeout;
    let Built {
        request: mut next,
        mut digest,
        aws_signed,
        mut oauth1,
        ntlm,
        has_payload,
    } = tokio::time::timeout_at(
        deadline.into(),
        request::build(&transport.client, request, transport.upload.as_ref()),
    )
    .await
    .map_err(|_| SendError::UploadTimeout)??;
    let origin = next.url().origin();
    if let Some(credentials) = ntlm {
        if transport.tls.accept_invalid_certs
            || client_certificate::has_for_request(&transport.client_certificates, next.url())
        {
            return Err(crate::ntlm::NtlmError::TlsSettings.into());
        }
        return tokio::time::timeout_at(
            deadline.into(),
            crate::ntlm::send(
                next,
                credentials,
                &transport.cookies,
                transport.tls.pin,
                None,
                options.body_limit,
                download,
            ),
        )
        .await
        .map_err(|_| crate::ntlm::NtlmError::Timeout)?;
    }
    let mut identity = tokio::time::timeout_at(
        deadline.into(),
        client_certificate::for_request(
            &transport.client_certificates,
            next.url(),
            transport.tls,
            transport.cookies.clone(),
        ),
    )
    .await
    .map_err(|_| SendError::ClientCertificateTimeout)??;
    let mut redirects = Vec::new();
    loop {
        // A streamed upload can't be sent twice, so its
        // redirect is returned rather than followed.
        // A signature binds the exact request. Returning the 3xx keeps both
        // credentials and signed headers at the destination the user chose.
        let again = if aws_signed { None } else { next.try_clone() };
        // Sign only the initial request. The redirect template above has no
        // header to replay, even when the next hop is on the same origin.
        if let Some(credentials) = oauth1.take() {
            let signed = oauth1::authorization(&next, &credentials)?;
            next.headers_mut().insert(AUTHORIZATION, signed);
        }
        *next.timeout_mut() = Some(deadline.saturating_duration_since(Instant::now()));
        let client = transport.client_for(identity.as_ref(), next.url());
        let mut response = client.execute(next).await.map_err(SendError::Transport)?;
        if response.status() == StatusCode::UNAUTHORIZED
            && let Some((user, pass)) = &digest
            && let Some(base) = &again
            && base.url().origin() == origin
            && response.url().origin() == origin
            && response.url().path() == base.url().path()
            && response.url().query() == base.url().query()
            && let Some(header) = digest::authorization(response.headers(), base, user, pass)
            && let Some(mut retry) = base.try_clone()
        {
            // A 401 permits resubmitting this request with credentials. Spend the
            // retry once, and keep `again` free of Digest for any subsequent redirect.
            digest = None;
            drop(response);
            retry.headers_mut().insert(AUTHORIZATION, header);
            *retry.timeout_mut() = Some(deadline.saturating_duration_since(Instant::now()));
            response = client.execute(retry).await.map_err(SendError::Transport)?;
        }
        let followed = options
            .follow_redirects
            .then(|| again.zip(redirect::target(&response)))
            .flatten();
        let Some((again, to)) = followed else {
            return read_final_response(response, options, download, sse, redirects).await;
        };
        if redirects.len() == redirect::MAX_REDIRECTS {
            return Err(SendError::TooManyRedirects);
        }
        if let Some(guard) = &options.guard {
            guard(to.as_str()).map_err(SendError::Blocked)?;
        }
        redirects.push(Redirect {
            status: response.status().as_u16(),
            to: to.to_string(),
        });
        // Once the chain leaves the original origin it stays identity-free,
        // even if a later hop returns to an origin with a configured certificate.
        if again.url().origin() != to.origin() {
            identity = None;
        }
        next = redirect::follow(again, response.status(), to, has_payload)?;
    }
}

async fn read_final_response(
    response: reqwest::Response,
    options: &SendOptions,
    download: Option<&mut DownloadFile<'_>>,
    sse: Option<&SseOptions>,
    redirects: Vec<Redirect>,
) -> Result<Response, SendError> {
    let mut out = response::read(response, options.body_limit, download, sse).await?;
    out.redirects = redirects;
    Ok(out)
}
