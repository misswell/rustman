//! Local paths are capabilities supplied by the host for one send. Neither
//! saved requests nor import formats can grant access to a local file.
use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::stream;
use rustman_core::domain::resolved::{FieldValue, ResolvedBody};
use tokio::fs::File;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use crate::error::SendError;

/// Bytes of selected files handed to HTTP, excluding multipart framing.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UploadProgress {
    pub sent: u64,
    pub total: u64,
}

#[derive(Clone)]
pub struct RequestUpload {
    binary: Option<PathBuf>,
    fields: HashMap<String, PathBuf>,
    observe: Arc<dyn Fn(UploadProgress) + Send + Sync>,
}

impl fmt::Debug for RequestUpload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestUpload").finish_non_exhaustive()
    }
}

impl RequestUpload {
    pub fn new(observe: impl Fn(UploadProgress) + Send + Sync + 'static) -> Self {
        Self {
            binary: None,
            fields: HashMap::new(),
            observe: Arc::new(observe),
        }
    }

    pub fn binary(mut self, path: PathBuf) -> Self {
        self.binary = Some(path);
        self
    }

    /// IDs identify individual rows even when several parts have the same key.
    pub fn field(mut self, id: String, path: PathBuf) -> Self {
        self.fields.insert(id, path);
        self
    }
}

// A single bounded read per poll keeps memory independent of the file size.
const CHUNK: usize = 64 * 1024;

struct Source {
    file: File,
    remaining: u64,
}

impl Source {
    async fn open(path: &Path) -> Result<Self, SendError> {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            if !path.symlink_metadata()?.is_file() {
                return Err(io::Error::other("Select a regular file to upload"));
            }
            // A FIFO swapped in after the check must not block a worker.
            #[cfg(unix)]
            let file: std::fs::File = {
                use rustix::fs::{Mode, OFlags, open};
                open(
                    &path,
                    OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
                    Mode::empty(),
                )?
                .into()
            };
            #[cfg(not(unix))]
            let file = std::fs::File::open(path)?;
            let meta = file.metadata()?;
            if !meta.is_file() {
                return Err(io::Error::other("Select a regular file to upload"));
            }
            Ok(Self {
                file: File::from_std(file),
                remaining: meta.len(),
            })
        })
        .await
        .map_err(|e| SendError::Upload(io::Error::other(e)))?
        .map_err(SendError::Upload)
    }
}

/// Open and check every selected file before sending any part of the request.
#[derive(Default)]
pub(crate) struct Streams {
    binary: Option<Source>,
    fields: HashMap<String, Source>,
    progress: Option<Arc<Progress>>,
}

struct Progress {
    sent: AtomicU64,
    total: u64,
    observe: Arc<dyn Fn(UploadProgress) + Send + Sync>,
    cancel: CancellationToken,
}

fn selected(path: Option<&PathBuf>, name: &str) -> Option<PathBuf> {
    path.filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy() == name))
        .cloned()
}

impl Streams {
    pub(crate) async fn prepare(
        body: &ResolvedBody<'_>,
        upload: Option<&(RequestUpload, CancellationToken)>,
    ) -> Result<Self, SendError> {
        let mut streams = Self::default();
        let Some((upload, cancel)) = upload else {
            return Ok(streams);
        };
        match body {
            ResolvedBody::Binary(name) => {
                let path =
                    selected(upload.binary.as_ref(), name).ok_or(SendError::MissingBinary)?;
                streams.binary = Some(Source::open(&path).await?);
            }
            ResolvedBody::Form(fields) | ResolvedBody::Multipart(fields) => {
                for field in fields {
                    if let FieldValue::File {
                        id,
                        data: None,
                        file_name,
                        ..
                    } = &field.value
                    {
                        let path = selected(upload.fields.get(*id), file_name.unwrap_or_default())
                            .ok_or_else(|| SendError::MissingFile(field.name.clone()))?;
                        if streams.fields.contains_key(*id) {
                            return Err(SendError::Upload(io::Error::other(
                                "Duplicate upload row ID",
                            )));
                        }
                        streams
                            .fields
                            .insert((*id).to_owned(), Source::open(&path).await?);
                    }
                }
            }
            _ => return Ok(streams),
        }
        let total = streams
            .binary
            .iter()
            .chain(streams.fields.values())
            .try_fold(0_u64, |sum, file| sum.checked_add(file.remaining))
            .ok_or_else(|| SendError::Upload(io::Error::other("Upload size overflow")))?;
        (upload.observe)(UploadProgress { sent: 0, total });
        streams.progress = Some(Arc::new(Progress {
            sent: AtomicU64::default(),
            total,
            observe: upload.observe.clone(),
            cancel: cancel.clone(),
        }));
        Ok(streams)
    }

    pub(crate) fn take(&mut self, id: Option<&str>) -> Option<(reqwest::Body, u64)> {
        let source = match id {
            None => self.binary.take()?,
            Some(id) => self.fields.remove(id)?,
        };
        let len = source.remaining;
        let progress = self.progress.clone()?;
        let chunks = stream::try_unfold((source, progress), |(mut source, progress)| async move {
            if source.remaining == 0 {
                return Ok::<_, io::Error>(None);
            }
            let mut bytes = vec![
                0;
                usize::try_from(source.remaining)
                    .unwrap_or(CHUNK)
                    .min(CHUNK)
            ];
            tokio::select! {
                biased;
                () = progress.cancel.cancelled() => return Err(io::Error::other("Upload cancelled")),
                result = source.file.read_exact(&mut bytes) => { result?; }
            }
            let n = bytes.len() as u64;
            source.remaining -= n;
            let sent = progress.sent.fetch_add(n, Ordering::Relaxed) + n;
            (progress.observe)(UploadProgress {
                sent,
                total: progress.total,
            });
            Ok(Some((bytes, (source, progress))))
        });
        Some((reqwest::Body::wrap_stream(chunks), len))
    }
}
