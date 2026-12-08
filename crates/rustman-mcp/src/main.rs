//! `rustman-mcp`: the Model Context Protocol entry point.
//!
//! STDIO is the default and is what a host launches. Logs go to stderr only,
//! because stdout carries the protocol. `--http` serves Streamable HTTP on
//! localhost. Either way the workspace is the GUI's when it is running, and
//! only otherwise does this process take the data-directory lock itself.

use std::process::ExitCode;

use rmcp::ServiceExt;
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};
use rustman_mcp::{RustmanServer, resolve};
use tokio_util::sync::CancellationToken;

const USAGE: &str = "\
rustman-mcp — Model Context Protocol server for Rustman

USAGE:
    rustman-mcp [OPTIONS]

By default it speaks MCP over stdin/stdout, for a host such as Codex, Claude
Code or Cursor to launch. The GUI owns the workspace; when the GUI isn't
running this process takes the data-directory lock and runs headless.

OPTIONS:
    --data-dir <PATH>     Use this data directory (default: the Rustman one)
    --headless            Never connect to the GUI; own the data directory
    --http                Serve Streamable HTTP instead of STDIO
    --host <ADDR>         Loopback HTTP bind address (default 127.0.0.1)
    --port <PORT>         HTTP port (default 7799)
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
    http: bool,
    host: String,
    port: u16,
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
            "--print-config" => options.print_config = true,
            "-h" | "--help" => options.help = true,
            "-V" | "--version" => options.version = true,
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    if !options.host.is_empty() && !options.http {
        // Harmless; --host only matters with --http.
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
    } else {
        resolve(&dir).await?
    };
    let server = RustmanServer::new(backend);
    if options.http {
        return serve_http(server, &options).await;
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

async fn serve_http(server: RustmanServer, options: &Options) -> Result<(), String> {
    if !is_loopback_host(&options.host) {
        return Err(format!(
            "Streamable HTTP only binds loopback addresses; '{}' would expose the workspace without authentication. Use an SSH tunnel or an authenticated reverse proxy.",
            options.host
        ));
    }
    let cancel = CancellationToken::new();
    let config = StreamableHttpServerConfig::default().with_cancellation_token(cancel.clone());
    let service: StreamableHttpService<RustmanServer, LocalSessionManager> =
        StreamableHttpService::new(move || Ok(server.clone()), Default::default(), config);
    let router = axum::Router::new().route_service("/mcp", service);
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
    eprintln!("rustman-mcp: Streamable HTTP on http://{address}/mcp");
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            cancel.cancel();
        })
        .await
        .map_err(|error| format!("the HTTP server stopped: {error}"))
}

fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::is_loopback_host;

    #[test]
    fn streamable_http_stays_on_loopback() {
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("localhost"));
        assert!(!is_loopback_host("0.0.0.0"));
        assert!(!is_loopback_host("192.168.1.2"));
    }
}
