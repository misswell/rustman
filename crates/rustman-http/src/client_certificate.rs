use std::fmt;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reqwest::cookie::Jar;
use reqwest::{Certificate, Client, Identity, Url};
use rustls::pki_types::{PrivateKeyDer, pem::PemObject as _};
use serde::{Deserialize, Serialize};

use crate::client::{TlsOptions, client_builder};

// Even a long certificate chain is small. Check the read as well as the
// reported length, since a file can grow or report an inaccurate size.
const PEM_LIMIT: u64 = 1024 * 1024;

/// A client identity configured in local network settings for one HTTPS origin.
#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ClientCertificate {
    origin: String,
    certificate: PathBuf,
    private_key: PathBuf,
    root_ca: Option<PathBuf>,
}

impl ClientCertificate {
    pub fn new(
        origin: &str,
        certificate: PathBuf,
        private_key: PathBuf,
        root_ca: Option<PathBuf>,
    ) -> Result<Self, ClientCertificateConfigError> {
        let origin = normalize_origin(origin).ok_or(ClientCertificateConfigError::Origin)?;
        if !certificate.is_absolute()
            || !private_key.is_absolute()
            || root_ca.as_ref().is_some_and(|path| !path.is_absolute())
        {
            return Err(ClientCertificateConfigError::Paths);
        }
        Ok(Self {
            origin,
            certificate,
            private_key,
            root_ca,
        })
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn certificate(&self) -> &Path {
        &self.certificate
    }

    pub fn private_key(&self) -> &Path {
        &self.private_key
    }

    pub fn root_ca(&self) -> Option<&Path> {
        self.root_ca.as_deref()
    }
}

impl fmt::Debug for ClientCertificate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientCertificate").finish_non_exhaustive()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ClientCertificateConfigError {
    #[error(
        "Enter an HTTPS origin with a host and optional port, such as https://api.example.com:8443."
    )]
    Origin,
    #[error("Enter absolute local paths for the certificate, private key, and any custom root CA.")]
    Paths,
}

fn normalize_origin(text: &str) -> Option<String> {
    let text = text.trim();
    let (scheme, authority) = text.split_once("://")?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if !scheme.eq_ignore_ascii_case("https")
        || authority.is_empty()
        || authority.contains(['/', '\\', '@', '?', '#'])
        || authority.contains(char::is_whitespace)
    {
        return None;
    }
    let url = Url::parse(text).ok()?;
    Some(url.origin().ascii_serialization())
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ClientCertificateError {
    #[error("mTLS {file}: {reason}")]
    Read {
        file: &'static str,
        reason: PemReadError,
    },
    #[error("mTLS client certificate file does not contain a valid PEM certificate chain.")]
    Certificate,
    #[error("mTLS private key file must contain one supported unencrypted PEM key.")]
    PrivateKey,
    #[error("mTLS custom root CA file does not contain valid PEM certificates.")]
    RootCa,
    #[error(
        "Could not configure mTLS. Check that the certificate and private key match and the root CA and TLS settings are valid."
    )]
    Client,
    #[error("Could not load the configured mTLS files.")]
    Worker,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum PemReadError {
    #[error("use an absolute local path")]
    RelativePath,
    #[error("could not read the configured file")]
    Io,
    #[error("the configured file must be a regular file")]
    NotRegular,
    #[error("the configured file exceeds the 1 MiB limit")]
    TooLarge,
}

pub(crate) async fn for_request(
    configured: &[ClientCertificate],
    url: &Url,
    tls: TlsOptions,
    cookies: Arc<Jar>,
) -> Result<Option<Client>, ClientCertificateError> {
    if url.scheme() != "https" || configured.is_empty() {
        return Ok(None);
    }
    let origin = url.origin().ascii_serialization();
    let Some(certificate) = configured
        .iter()
        .find(|item| item.origin == origin)
        .cloned()
    else {
        return Ok(None);
    };
    // Open the local files and build the TLS client off the async runtime.
    // Reading on each send also picks up certificate rotations at the same path.
    tokio::task::spawn_blocking(move || build(&certificate, tls, cookies))
        .await
        .map_err(|_| ClientCertificateError::Worker)?
        .map(Some)
}

pub(crate) fn has_for_request(configured: &[ClientCertificate], url: &Url) -> bool {
    url.scheme() == "https"
        && configured
            .iter()
            .any(|item| item.origin == url.origin().ascii_serialization())
}

fn build(
    configured: &ClientCertificate,
    tls: TlsOptions,
    cookies: Arc<Jar>,
) -> Result<Client, ClientCertificateError> {
    let mut pem = read_file(&configured.certificate, "client certificate")?;
    if !Certificate::from_pem_bundle(&pem).is_ok_and(|certs| !certs.is_empty()) {
        return Err(ClientCertificateError::Certificate);
    }
    let key = read_file(&configured.private_key, "private key")?;
    let mut keys = PrivateKeyDer::pem_slice_iter(&key);
    if !matches!(keys.next(), Some(Ok(_))) || keys.next().is_some() {
        return Err(ClientCertificateError::PrivateKey);
    }
    pem.push(b'\n');
    pem.extend_from_slice(&key);
    let identity = Identity::from_pem(&pem).map_err(|_| ClientCertificateError::Certificate)?;
    let mut builder = client_builder(TlsOptions {
        accept_invalid_certs: false,
        ..tls
    })
    .identity(identity)
    .cookie_provider(cookies)
    .https_only(true)
    // reqwest can reuse the authenticated TLS configuration for an HTTPS
    // proxy handshake. Direct connections keep the identity on the target origin.
    .no_proxy();
    if let Some(path) = &configured.root_ca {
        let pem = read_file(path, "custom root CA")?;
        let roots =
            Certificate::from_pem_bundle(&pem).map_err(|_| ClientCertificateError::RootCa)?;
        if roots.is_empty() {
            return Err(ClientCertificateError::RootCa);
        }
        builder = builder.tls_certs_merge(roots);
    }
    builder.build().map_err(|_| ClientCertificateError::Client)
}

fn read_file(path: &Path, file: &'static str) -> Result<Vec<u8>, ClientCertificateError> {
    read_pem(path).map_err(|reason| ClientCertificateError::Read { file, reason })
}

fn read_pem(path: &Path) -> Result<Vec<u8>, PemReadError> {
    if !path.is_absolute() {
        return Err(PemReadError::RelativePath);
    }
    if !fs::metadata(path).map_err(|_| PemReadError::Io)?.is_file() {
        return Err(PemReadError::NotRegular);
    }
    let file = open_file(path).map_err(|_| PemReadError::Io)?;
    let metadata = file.metadata().map_err(|_| PemReadError::Io)?;
    if !metadata.is_file() {
        return Err(PemReadError::NotRegular);
    }
    if metadata.len() > PEM_LIMIT {
        return Err(PemReadError::TooLarge);
    }
    let mut bytes = Vec::new();
    file.take(PEM_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| PemReadError::Io)?;
    if bytes.len() as u64 > PEM_LIMIT {
        return Err(PemReadError::TooLarge);
    }
    Ok(bytes)
}

#[cfg(unix)]
fn open_file(path: &Path) -> std::io::Result<File> {
    use rustix::fs::{Mode, OFlags, open};

    // A regular file could be swapped for a FIFO between the metadata check
    // and open. Nonblocking open lets us reject the actual descriptor safely.
    Ok(open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?
    .into())
}

#[cfg(not(unix))]
fn open_file(path: &Path) -> std::io::Result<File> {
    File::open(path)
}
