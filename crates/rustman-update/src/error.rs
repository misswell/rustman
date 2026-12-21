/// Why an update couldn't be found, downloaded or installed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum UpdateError {
    #[error(transparent)]
    Http(reqwest::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[cfg(not(target_os = "macos"))]
    #[error("{0}")]
    Unsupported(String),
    #[cfg(target_os = "macos")]
    #[error(
        "Rustman couldn't replace the macOS app bundle in its current location. Download and open the latest DMG to update it safely."
    )]
    MacosAppBundle,
    #[cfg(target_os = "macos")]
    #[error("macOS update failed: {0}")]
    MacosInstall(String),
    #[error("release {release} has no 'RustmanX-{target}{extension}' asset")]
    NoAsset {
        release: String,
        target: &'static str,
        extension: &'static str,
    },
    #[error("the update channel has no published releases")]
    NoRelease,
    #[error("the update download stalled")]
    Stalled,
    #[error("invalid RUSTMANX_UPDATE_PROXY setting")]
    InvalidProxy,
    #[error("GitHub returned an unexpected update response (HTTP {0})")]
    UnexpectedStatus(reqwest::StatusCode),
    #[error("'{0}' not found in archive")]
    NotInArchive(&'static str),
    #[error("the binary in the archive is larger than {} MB; refusing it", .0 / (1024 * 1024))]
    ExtractedTooLarge(u64),
    #[error("extracted binary is too small")]
    TooSmall,
    #[error("extracted binary has unknown header {0:02x?} — refusing to replace")]
    NotABinary([u8; 4]),
    #[error("current exe has no parent dir")]
    NoExeDir,
    #[error("APPIMAGE is not set; not running from an AppImage")]
    NotInAppImage,
    #[error("the AppImage path has no parent dir")]
    NoAppImageDir,
    #[cfg(target_os = "windows")]
    #[error("{0}")]
    Archive(String),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
    #[error("{version} is not newer than the running {current}; refusing to install it")]
    NotNewer { version: String, current: String },
    #[error("refusing an update outside the official GitHub release")]
    Untrusted,
    #[error("release {0} has no SHA256SUMS asset; refusing an update that can't be verified")]
    MissingChecksums(String),
    #[error("the update download exceeds the limit of {0} bytes")]
    TooLarge(usize),
    #[error("the release's SHA256SUMS is invalid or ambiguous")]
    BadChecksums,
    #[error("the release's SHA256SUMS has no entry for {0}")]
    NoChecksum(String),
    #[error("{0} doesn't match the release's SHA256SUMS; the download is damaged or was altered")]
    ChecksumMismatch(String),
}

impl From<reqwest::Error> for UpdateError {
    fn from(error: reqwest::Error) -> Self {
        // GitHub's storage URLs include temporary credentials in the query.
        Self::Http(error.without_url())
    }
}
