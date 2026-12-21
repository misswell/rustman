use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::{
    ResponseView, ScriptError, ScriptInput, ScriptOutput, Subrequest, SubrequestHandler,
    execute_with_subrequests,
};

const WORKER_ARGUMENT: &str = "--rustman-postman-worker";
const WORKER_PATH_ENV: &str = "RUSTMAN_POSTMAN_WORKER_PATH";
const PROTOCOL_VERSION: u16 = 1;
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const HARD_WALL_LIMIT: Duration = Duration::from_secs(10 * 60);

type PendingHostResponses =
    Arc<StdMutex<HashMap<u64, oneshot::Sender<Result<ResponseView, String>>>>>;

#[derive(Debug, Serialize, Deserialize)]
struct Envelope<T> {
    version: u16,
    message: T,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
enum ParentMessage {
    Run {
        input: Box<ScriptInput>,
        source: String,
        timeout_ms: u64,
    },
    HostResponse {
        call_id: u64,
        response: Result<ResponseView, String>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
enum WorkerMessage {
    HostCall {
        call_id: u64,
        request: Subrequest,
    },
    Finished {
        outcome: Box<Result<ScriptOutput, WorkerFailure>>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "message", rename_all = "snake_case")]
enum WorkerFailure {
    Exception(String),
    Worker(String),
    Cancelled,
    Timeout,
    SourceTooLarge,
    ResourceLimit,
}

struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            let _ = child.start_kill();
        }
    }
}

/// Executes Postman JavaScript in a disposable helper process. The parent
/// owns every subrequest, credential, Cookie and store write.
pub async fn execute_with_subrequests_isolated(
    input: ScriptInput,
    source: String,
    cancel: CancellationToken,
    timeout: Duration,
    handler: SubrequestHandler,
) -> Result<ScriptOutput, ScriptError> {
    execute_with_worker(input, source, cancel, timeout, handler, worker_path()).await
}

/// Test hook for exercising a worker that exits before speaking the protocol.
#[doc(hidden)]
pub async fn execute_with_subrequests_isolated_at(
    worker: PathBuf,
    input: ScriptInput,
    source: String,
    cancel: CancellationToken,
    timeout: Duration,
    handler: SubrequestHandler,
) -> Result<ScriptOutput, ScriptError> {
    execute_with_worker(
        input,
        source,
        cancel,
        timeout,
        handler,
        WorkerPath {
            path: worker,
            pass_argument: false,
        },
    )
    .await
}

async fn execute_with_worker(
    input: ScriptInput,
    source: String,
    cancel: CancellationToken,
    timeout: Duration,
    handler: SubrequestHandler,
    worker: WorkerPath,
) -> Result<ScriptOutput, ScriptError> {
    if source.len() > crate::MAX_SOURCE_BYTES {
        return Err(ScriptError::SourceTooLarge);
    }
    let mut command = Command::new(&worker.path);
    if worker.pass_argument {
        command.arg(WORKER_ARGUMENT);
    }
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| {
        ScriptError::Worker(format!(
            "Postman JavaScript helper could not start: {error}"
        ))
    })?;
    let mut input_stream = child
        .stdin
        .take()
        .ok_or_else(|| ScriptError::Worker("helper stdin is unavailable".to_owned()))?;
    let mut output_stream = child
        .stdout
        .take()
        .ok_or_else(|| ScriptError::Worker("helper stdout is unavailable".to_owned()))?;
    let mut child_guard = ChildGuard(Some(child));

    write_envelope(
        &mut input_stream,
        &ParentMessage::Run {
            input: Box::new(input),
            source,
            timeout_ms: u64::try_from(timeout.min(crate::DEFAULT_TIMEOUT).as_millis())
                .unwrap_or(u64::MAX),
        },
    )
    .await
    .map_err(|error| ScriptError::Worker(format!("helper request failed: {error}")))?;

    let (frame_tx, mut frame_rx) = mpsc::channel(8);
    tokio::spawn(async move {
        loop {
            let frame = read_envelope::<WorkerMessage, _>(&mut output_stream).await;
            if frame_tx.send(frame).await.is_err() {
                return;
            }
        }
    });
    let (response_tx, mut response_rx) = mpsc::channel::<ParentMessage>(64);
    let mut calls = JoinSet::new();
    let hard_wall = tokio::time::sleep(HARD_WALL_LIMIT);
    tokio::pin!(hard_wall);

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                terminate(&mut child_guard).await;
                return Err(ScriptError::Timeout);
            }
            () = &mut hard_wall => {
                terminate(&mut child_guard).await;
                return Err(ScriptError::Worker(
                    "Postman JavaScript helper exceeded its hard wall limit".to_owned(),
                ));
            }
            frame = frame_rx.recv() => {
                let frame = frame
                    .ok_or_else(|| ScriptError::Worker("helper protocol ended unexpectedly".to_owned()))?
                    .map_err(|error| ScriptError::Worker(format!("helper protocol failed: {error}")))?;
                match frame.message {
                    WorkerMessage::HostCall { call_id, request } => {
                        let handler = handler.clone();
                        let response_tx = response_tx.clone();
                        let request_cancel = cancel.clone();
                        calls.spawn(async move {
                            let response = handler(request, request_cancel).await;
                            let _ = response_tx
                                .send(ParentMessage::HostResponse { call_id, response })
                                .await;
                        });
                    }
                    WorkerMessage::Finished { outcome } => {
                        calls.abort_all();
                        let _ = child_guard.0.as_mut().map(Child::start_kill);
                        return (*outcome).map_err(map_failure);
                    }
                }
            }
            response = response_rx.recv() => {
                if let Some(response) = response {
                    write_envelope(&mut input_stream, &response).await.map_err(|error| {
                        ScriptError::Worker(format!("helper response failed: {error}"))
                    })?;
                }
            }
        }
    }
}

/// The Rustman, CLI and MCP binaries call this before their normal entry point.
/// It turns the same executable into the disposable JavaScript helper.
pub fn run_stdio_worker_if_requested() -> bool {
    if !std::env::args_os().any(|argument| argument == WORKER_ARGUMENT) {
        return false;
    }
    run_stdio_worker_process();
}

/// Runs the helper protocol on standard input and output and exits the
/// process. The dedicated helper binary uses this directly.
pub fn run_stdio_worker_process() -> ! {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Postman helper runtime");
    let result = runtime.block_on(run_stdio_worker());
    if let Err(error) = result {
        eprintln!("Postman JavaScript helper failed: {error}");
        std::process::exit(2);
    }
    std::process::exit(0);
}

async fn run_stdio_worker() -> Result<(), String> {
    let mut input = tokio::io::stdin();
    let mut output = tokio::io::stdout();
    let ParentMessage::Run {
        input: script_input,
        source,
        timeout_ms,
    } = read_envelope(&mut input)
        .await
        .map_err(|error| error.to_string())?
        .message
    else {
        return Err("the first helper frame must be a script request".to_owned());
    };
    let pending: PendingHostResponses = Arc::new(StdMutex::new(HashMap::new()));
    let next_call = Arc::new(AtomicU64::new(1));
    let (host_tx, mut host_rx) = mpsc::channel::<WorkerMessage>(64);
    let handler_pending = pending.clone();
    let handler_ids = next_call;
    let handler_tx = host_tx;
    let handler: SubrequestHandler = Arc::new(move |request, cancel| {
        let pending = handler_pending.clone();
        let call_id = handler_ids.fetch_add(1, Ordering::Relaxed);
        let host_tx = handler_tx.clone();
        Box::pin(async move {
            let (sender, receiver) = oneshot::channel();
            pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(call_id, sender);
            host_tx
                .send(WorkerMessage::HostCall { call_id, request })
                .await
                .map_err(|_| "parent disconnected".to_owned())?;
            tokio::select! {
                response = receiver => response.map_err(|_| "parent disconnected".to_owned())?,
                () = cancel.cancelled() => {
                    pending
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&call_id);
                    Err("the script was cancelled".to_owned())
                }
            }
        })
    });

    let reader_pending = pending;
    let reader = tokio::spawn(async move {
        loop {
            let frame = read_envelope::<ParentMessage, _>(&mut input).await;
            let Ok(frame) = frame else {
                return;
            };
            if let ParentMessage::HostResponse { call_id, response } = frame.message
                && let Some(sender) = reader_pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&call_id)
            {
                let _ = sender.send(response);
            }
        }
    });

    let timeout = Duration::from_millis(timeout_ms);
    let execution = execute_with_subrequests(
        *script_input,
        source,
        CancellationToken::new(),
        timeout,
        handler,
    );
    tokio::pin!(execution);
    let outcome = loop {
        tokio::select! {
            result = &mut execution => break result.map_err(WorkerFailure::from),
            message = host_rx.recv() => {
                if let Some(message) = message {
                    write_envelope(&mut output, &message)
                        .await
                        .map_err(|error| error.to_string())?;
                }
            }
        }
    };
    reader.abort();
    write_envelope(
        &mut output,
        &WorkerMessage::Finished {
            outcome: Box::new(outcome),
        },
    )
    .await
    .map_err(|error| error.to_string())
}

impl From<ScriptError> for WorkerFailure {
    fn from(error: ScriptError) -> Self {
        match error {
            ScriptError::SourceTooLarge => Self::SourceTooLarge,
            ScriptError::Timeout => Self::Timeout,
            ScriptError::ResourceLimit => Self::ResourceLimit,
            ScriptError::Exception(message) => Self::Exception(message),
            ScriptError::Worker(message) => Self::Worker(message),
        }
    }
}

fn map_failure(failure: WorkerFailure) -> ScriptError {
    match failure {
        WorkerFailure::Exception(message) => ScriptError::Exception(message),
        WorkerFailure::Worker(message) => ScriptError::Worker(message),
        WorkerFailure::Cancelled | WorkerFailure::Timeout => ScriptError::Timeout,
        WorkerFailure::SourceTooLarge => ScriptError::SourceTooLarge,
        WorkerFailure::ResourceLimit => ScriptError::ResourceLimit,
    }
}

struct WorkerPath {
    path: PathBuf,
    pass_argument: bool,
}

fn worker_path() -> WorkerPath {
    if let Some(path) = std::env::var_os(WORKER_PATH_ENV).filter(|path| !path.is_empty()) {
        return WorkerPath {
            path: PathBuf::from(path),
            pass_argument: false,
        };
    }
    let current = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rustman"));
    let worker_name = format!("rustman-postman-worker{}", std::env::consts::EXE_SUFFIX);
    // Test binaries run from target/<profile>/deps in older Cargo layouts and
    // from target/<profile>/build/<crate>/<hash>/out in newer ones.
    if let Some(worker) = current
        .ancestors()
        .skip(1)
        .take(6)
        .map(|dir| dir.join(&worker_name))
        .find(|path| path.is_file())
    {
        return WorkerPath {
            path: worker,
            pass_argument: false,
        };
    }
    WorkerPath {
        path: current,
        pass_argument: true,
    }
}

async fn terminate(child: &mut ChildGuard) {
    if let Some(mut process) = child.0.take() {
        let _ = process.start_kill();
        let _ = tokio::time::timeout(Duration::from_secs(1), process.wait()).await;
    }
}

async fn write_envelope<T: Serialize, W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &T,
) -> std::io::Result<()> {
    let payload = serde_json::to_vec(&Envelope {
        version: PROTOCOL_VERSION,
        message,
    })
    .map_err(std::io::Error::other)?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(std::io::Error::other("helper frame exceeds its size limit"));
    }
    writer.write_all(&payload).await?;
    writer.write_all(b"\n").await?;
    writer.flush().await
}

async fn read_envelope<T: for<'de> Deserialize<'de>, R: AsyncRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<Envelope<T>> {
    let mut payload = Vec::new();
    loop {
        let mut byte = [0_u8; 1];
        reader.read_exact(&mut byte).await?;
        if byte[0] == b'\n' {
            break;
        }
        if payload.len() == MAX_FRAME_BYTES {
            return Err(std::io::Error::other("helper frame exceeds its size limit"));
        }
        payload.push(byte[0]);
    }
    if payload.is_empty() {
        return Err(std::io::Error::other("helper frame is empty"));
    }
    let envelope: Envelope<T> = serde_json::from_slice(&payload).map_err(std::io::Error::other)?;
    if envelope.version != PROTOCOL_VERSION {
        return Err(std::io::Error::other(format!(
            "helper protocol version {} is unsupported",
            envelope.version
        )));
    }
    Ok(envelope)
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;

    use super::*;

    #[tokio::test]
    async fn malformed_empty_oversized_and_newer_frames_are_rejected() {
        for input in [b"".as_slice(), b"\n".as_slice(), b"not-json\n".as_slice()] {
            let (mut tx, mut rx) = tokio::io::duplex(64);
            tx.write_all(input).await.unwrap();
            tx.shutdown().await.unwrap();
            drop(tx);
            assert!(read_envelope::<ParentMessage, _>(&mut rx).await.is_err());
        }

        let oversized = vec![b'x'; MAX_FRAME_BYTES + 1];
        let (mut tx, mut rx) = tokio::io::duplex(MAX_FRAME_BYTES + 2);
        tokio::spawn(async move {
            for chunk in oversized.chunks(16 * 1024) {
                tx.write_all(chunk).await.unwrap();
            }
            tx.write_all(b"\n").await.unwrap();
        });
        assert!(read_envelope::<ParentMessage, _>(&mut rx).await.is_err());

        let frame = Envelope {
            version: PROTOCOL_VERSION + 1,
            message: ParentMessage::HostResponse {
                call_id: 1,
                response: Ok(ResponseView::default()),
            },
        };
        let (mut tx, mut rx) = tokio::io::duplex(1024);
        tx.write_all(&serde_json::to_vec(&frame).unwrap())
            .await
            .unwrap();
        tx.write_all(b"\n").await.unwrap();
        tx.shutdown().await.unwrap();
        drop(tx);
        assert!(read_envelope::<ParentMessage, _>(&mut rx).await.is_err());
    }
}
