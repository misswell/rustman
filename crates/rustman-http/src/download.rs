use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tempfile::{NamedTempFile, TempPath};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::error::SendError;

/// Bytes written to the staged file, after any supported content decoding.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DownloadProgress {
    pub received: u64,
    /// Unknown for streamed or compressed responses without a decoded length.
    pub total: Option<u64>,
}

/// An explicit local destination for the full response of one request.
#[derive(Clone)]
pub struct ResponseDownload {
    destination: PathBuf,
    observe: Arc<dyn Fn(DownloadProgress) + Send + Sync>,
}

impl ResponseDownload {
    pub fn new(
        destination: PathBuf,
        observe: impl Fn(DownloadProgress) + Send + Sync + 'static,
    ) -> Self {
        Self {
            destination,
            observe: Arc::new(observe),
        }
    }
}

impl fmt::Debug for ResponseDownload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResponseDownload").finish_non_exhaustive()
    }
}

pub(crate) struct DownloadFile<'a> {
    // Close the file handle before removing its path on Windows.
    file: File,
    path: TempPath,
    target: &'a ResponseDownload,
    progress: DownloadProgress,
}

impl<'a> DownloadFile<'a> {
    pub(crate) async fn open(target: &'a ResponseDownload) -> Result<Self, SendError> {
        let directory = target
            .destination
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_owned();
        let staged = tokio::task::spawn_blocking(move || {
            NamedTempFile::with_prefix_in(".rustman-download-", directory)
        })
        .await
        .map_err(|e| SendError::Download(io::Error::other(e)))?
        .map_err(SendError::Download)?;
        let (file, path) = staged.into_parts();
        Ok(Self {
            file: File::from_std(file),
            path,
            target,
            progress: DownloadProgress::default(),
        })
    }

    pub(crate) fn start(&mut self, total: Option<u64>) {
        self.progress.total = total;
        (self.target.observe)(self.progress);
    }

    pub(crate) async fn write(&mut self, bytes: &[u8]) -> Result<(), SendError> {
        self.file
            .write_all(bytes)
            .await
            .map_err(SendError::Download)?;
        self.progress.received = self
            .progress
            .received
            .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        (self.target.observe)(self.progress);
        Ok(())
    }

    pub(crate) async fn finish(self, cancel: &CancellationToken) -> Result<(), SendError> {
        let Self {
            mut file,
            path,
            target,
            ..
        } = self;
        file.flush().await.map_err(SendError::Download)?;
        file.sync_all().await.map_err(SendError::Download)?;
        drop(file);
        if cancel.is_cancelled() {
            return Err(SendError::DownloadCancelled);
        }
        path.persist(&target.destination)
            .map_err(|e| SendError::Download(e.error))
    }
}
