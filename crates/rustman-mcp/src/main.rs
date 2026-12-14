//! `rustman-mcp`: the Model Context Protocol entry point.
//!
//! STDIO is the default and is what a host launches. Logs go to stderr only,
//! because stdout carries the protocol. `--http` serves Streamable HTTP on
//! localhost. Either way the workspace is the GUI's when it is running, and
//! only otherwise does this process take the data-directory lock itself.

use std::process::ExitCode;
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use rmcp::ServiceExt;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use rustman_mcp::{RustmanServer, resolve};
use tokio_util::sync::CancellationToken;

const USAGE: &str = "\
rustman-mcp — Model Context Protocol server for Rustman and RustmanX

USAGE:
    rustman-mcp [OPTIONS]

By default it speaks MCP over stdin/stdout, for a host such as Codex, Claude
Code or Cursor to launch. The GUI owns the workspace; when the GUI isn't
running this process takes the data-directory lock and runs headless.

OPTIONS:
    --data-dir <PATH>     Use this data directory (default: the shared Rustman/RustmanX one)
    --headless            Never connect to the GUI; own the data directory
    --require-gui         Connect to a running GUI without opening a headless workspace
    --http                Serve Streamable HTTP instead of STDIO
    --host <ADDR>         Loopback HTTP bind address (default 127.0.0.1)
    --port <PORT>         HTTP port (default 7799)
    --token <TOKEN>       Bearer token (default: the data directory's ipc.token)
    --print-config        Print an MCP client configuration and exit
    -h, --help            Print this help
    -V, --version         Print the version
";

/// Warnings from the library crates on stderr; stdout is the protocol.
struct StderrLog;

impl log::Log for StderrLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Warn && metadata.target().starts_with("rustman")
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            eprintln!("rustman-mcp: {}", record.args());
        }
    }

    fn flush(&self) {}
}

#[derive(Debug, Default)]
struct Options {
    data_dir: Option<std::path::PathBuf>,
    headless: bool,
    require_gui: bool,
    http: bool,
    host: String,
    port: u16,
    token: Option<String>,
    print_config: bool,
    help: bool,
    version: bool,
}

fn parse_args() -> Result<Options, String> {
    let mut options = Options {
        host: "127.0.0.1".to_owned(),
        port: 7799,
        ..Options::default()
    };
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        let arg = arg
            .into_string()
            .map_err(|_| "arguments must be valid UTF-8".to_owned())?;
        match arg.as_str() {
            "--data-dir" => {
                let value = args
                    .next()
                    .ok_or("--data-dir needs a path")?
                    .into_string()
                    .map_err(|_| "--data-dir must be valid UTF-8".to_owned())?;
                options.data_dir = Some(value.into());
            }
            "--headless" => options.headless = true,
            "--require-gui" => options.require_gui = true,
            "--http" => options.http = true,
            "--host" => {
                options.host = args
                    .next()
                    .ok_or("--host needs an address")?
                    .into_string()
                    .map_err(|_| "--host must be valid UTF-8".to_owned())?;
            }
            "--port" => {
                let value = args
                    .next()
                    .ok_or("--port needs a number")?
                    .into_string()
                    .map_err(|_| "--port must be valid UTF-8".to_owned())?;
                options.port = value
                    .parse()
                    .map_err(|_| format!("'{value}' is not a port number"))?;
            }
            "--token" => {
                options.token = Some(
                    args.next()
                        .ok_or("--token needs a value")?
                        .into_string()
                        .map_err(|_| "--token must be valid UTF-8".to_owned())?,
                );
            }
            "--print-config" => options.print_config = true,
            "-h" | "--help" => options.help = true,
            "-V" | "--version" => options.version = true,
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    if options.headless && options.require_gui {
        return Err("--headless and --require-gui cannot be used together".to_owned());
    }
    Ok(options)
}

fn data_dir(options: &Options) -> std::path::PathBuf {
    options.data_dir.clone().unwrap_or_else(|| {
        dirs::data_dir()
            .unwrap_or_else(|| std::path::PathBuf::from("."))
            .join("rustman")
    })
}

fn print_config(options: &Options) {
    let binary = std::env::current_exe()
        .ok()
        .and_then(|path| path.to_str().map(str::to_owned))
        .unwrap_or_else(|| "rustman-mcp".to_owned());
    let mut args = vec![binary];
    if options.require_gui {
        args.push("--require-gui".to_owned());
    } else if options.headless {
        args.push("--headless".to_owned());
    }
    if let Some(data_dir) = &options.data_dir {
        args.push("--data-dir".to_owned());
        args.push(data_dir.display().to_string());
    }
    let config = serde_json::json!({
        "mcpServers": {
            "rustman": {
                "command": args[0],
                "args": args[1..],
            }
        }
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&config).unwrap_or_else(|_| "{}".to_owned())
    );
}

fn main() -> ExitCode {
    if rustman_service::run_postman_worker_if_requested() {
        return ExitCode::SUCCESS;
    }
    if log::set_logger(&StderrLog).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    let options = match parse_args() {
        Ok(options) => options,
        Err(error) => {
            eprintln!("rustman-mcp: {error}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if options.help {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    if options.version {
        println!("rustman-mcp {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    if options.print_config {
        print_config(&options);
        return ExitCode::SUCCESS;
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("rustman-mcp: cannot start the async runtime: {error}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(options)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rustman-mcp: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(options: Options) -> Result<(), String> {
    let dir = data_dir(&options);
    let backend = if options.headless {
        match rustman_service::Service::open_owned(&dir).await {
            Ok(service) => rustman_mcp::Backend::Local(service),
            Err(error) => {
                return Err(format!(
                    "couldn't own {} for a headless runtime: {error}",
                    dir.display()
                ));
            }
        }
    } else if options.require_gui {
        rustman_mcp::backend::resolve_gui(&dir).await?
    } else {
        resolve(&dir).await?
    };
    let server = RustmanServer::new(backend);
    if options.http {
        return serve_http(server, &options, &dir).await;
    }
    let service = server
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|error| format!("couldn't start STDIO: {error}"))?;
    service
        .waiting()
        .await
        .map_err(|error| format!("the MCP session ended: {error}"))?;
    Ok(())
}

async fn serve_http(
    server: RustmanServer,
    options: &Options,
    dir: &std::path::Path,
) -> Result<(), String> {
    if !is_loopback_host(&options.host) {
        return Err(format!(
            "Streamable HTTP only binds loopback addresses; '{}' would expose the workspace without authentication. Use an SSH tunnel or an authenticated reverse proxy.",
            options.host
        ));
    }
    let token = match &options.token {
        Some(token) => token.clone(),
        None => rustman_ipc::load_or_create_token(dir).map_err(|error| {
            format!(
                "couldn't read the bearer token in {}: {error}",
                dir.display()
            )
        })?,
    };
    if token.trim().is_empty() {
        return Err("the HTTP bearer token is empty".to_owned());
    }
    let cancel = CancellationToken::new();
    let router = http_router(server, token, cancel.clone());
    let listener = tokio::net::TcpListener::bind((options.host.as_str(), options.port))
        .await
        .map_err(|error| {
            format!(
                "couldn't listen on {}:{}: {error}",
                options.host, options.port
            )
        })?;
    let address = listener
        .local_addr()
        .map_err(|error| format!("couldn't read the bound address: {error}"))?;
    eprintln!(
        "rustman-mcp: Streamable HTTP on http://{address}/mcp (bearer token from {})",
        rustman_ipc::token_path(dir).display()
    );
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            cancel.cancel();
        })
        .await
        .map_err(|error| format!("the HTTP server stopped: {error}"))
}

fn http_router(server: RustmanServer, token: String, cancel: CancellationToken) -> axum::Router {
    let config = StreamableHttpServerConfig::default()
        .with_cancellation_token(cancel)
        .with_allowed_origins(["http://localhost:*", "http://127.0.0.1:*", "http://[::1]:*"])
        .enforce_origin_validation();
    let service: StreamableHttpService<RustmanServer, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(server.clone()), Default::default(), config);
    axum::Router::new()
        .route_service("/mcp", service)
        .layer(middleware::from_fn_with_state(
            Arc::<str>::from(token),
            require_bearer,
        ))
}

async fn require_bearer(State(token): State<Arc<str>>, request: Request, next: Next) -> Response {
    let authorized = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|value| rustman_ipc::constant_time_eq(value.trim(), &token));
    if !authorized {
        return (
            StatusCode::UNAUTHORIZED,
            "Unauthorized: missing or invalid bearer token",
        )
            .into_response();
    }
    next.run(request).await
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use tower::ServiceExt;

    use rustman_mcp::{Backend, RustmanServer};
    use rustman_service::{Service, ServiceSettings};

    use super::http_router;
    use super::is_loopback_host;

    #[test]
    fn streamable_http_stays_on_loopback() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("localhost"));
        assert!(!is_loopback_host("0.0.0.0"));
        assert!(!is_loopback_host("192.168.1.2"));
    }

    fn router() -> axum::Router {
        let service = Service::in_memory(ServiceSettings::default()).unwrap();
        http_router(
            RustmanServer::new(Backend::Local(service)),
            "test-token".to_owned(),
            tokio_util::sync::CancellationToken::new(),
        )
    }

    #[tokio::test]
    async fn http_requires_a_bearer_token() {
        let response = router()
            .oneshot(
                HttpRequest::builder()
                    .uri("http://localhost/mcp")
                    .header("host", "localhost")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);

        let response = router()
            .oneshot(
                HttpRequest::builder()
                    .uri("http://localhost/mcp")
                    .header("host", "localhost")
                    .header("authorization", "Bearer wrong")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn http_rejects_a_cross_origin_request() {
        let response = router()
            .oneshot(
                HttpRequest::builder()
                    .uri("http://localhost/mcp")
                    .header("host", "localhost")
                    .header("authorization", "Bearer test-token")
                    .header("origin", "http://evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn http_allows_a_loopback_origin() {
        let status = router()
            .oneshot(
                HttpRequest::builder()
                    .uri("http://localhost/mcp")
                    .header("host", "localhost")
                    .header("authorization", "Bearer test-token")
                    .header("origin", "http://localhost:6274")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
            .status();
        assert_ne!(status, axum::http::StatusCode::UNAUTHORIZED);
        assert_ne!(status, axum::http::StatusCode::FORBIDDEN);
    }
}
