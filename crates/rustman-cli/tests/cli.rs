//! `rustman-cli` end to end: the built binary against a local server.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use rustman_core::domain::collection::{Collection, SavedRequest};
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::group::ImportedCollection;
use rustman_core::domain::request::{AuthType, HttpMethod, KeyValue};
use rustman_core::store::{Change, SessionStore, WorkspaceStore};
use rustman_formats::import::{ExportOptions, native_export};
use rustman_http::{cookie_jar_json, new_shared_cookie_jar, upsert_cookie};
use rustman_store::SqliteStore;
use rustman_testkit::{TempDir, serve_ntlm};

/// A local server: `/fail` answers 500 and anything else 200. Each request
/// head is passed on before the reply goes out, so once the CLI has exited,
/// [`heads`] holds everything it sent.
fn serve() -> (String, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let (sent, heads) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            answer(stream.unwrap(), &sent);
        }
    });
    (base, heads)
}

fn heads(heads: &Receiver<String>) -> Vec<String> {
    heads.try_iter().collect()
}

fn answer(mut stream: TcpStream, heads: &Sender<String>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let mut raw = Vec::new();
    let mut buf = [0; 4096];
    let head = loop {
        let n = stream.read(&mut buf).unwrap();
        assert!(n > 0, "the client closed before sending a request head");
        raw.extend_from_slice(&buf[..n]);
        if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break String::from_utf8_lossy(&raw[..end]).into_owned();
        }
    };
    let status = if head.starts_with("GET /fail ") {
        "500 Internal Server Error"
    } else {
        "200 OK"
    };
    heads.send(head).unwrap();
    let reply = format!("HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
    stream.write_all(reply.as_bytes()).unwrap();
}

fn request(collection: &Collection, name: &str, path: &str, order: i64) -> SavedRequest {
    let mut request = SavedRequest::new_in(collection.id.clone(), name.into());
    request.method = HttpMethod::Get;
    request.url = format!("{{{{base}}}}{path}");
    request.sort_order = order;
    request.headers = vec![KeyValue {
        id: "h".into(),
        key: "X-Token".into(),
        value: "{{token}}".into(),
        enabled: true,
    }];
    request
}

fn collection() -> (Collection, Vec<SavedRequest>) {
    let collection = Collection {
        id: "col-cli".into(),
        name: "Shop".into(),
        created_at: 0,
        source: None,
        postman: None,
    };
    let requests = vec![
        request(&collection, "Healthy", "/ok", 0),
        request(&collection, "Broken", "/fail", 1),
    ];
    (collection, requests)
}

fn collection_file(dir: &TempDir) -> String {
    let (collection, requests) = collection();
    let path = dir.path().join("shop.json");
    let file = ImportedCollection {
        collection,
        requests,
        groups: Vec::new(),
    };
    std::fs::write(&path, native_export(&file, ExportOptions::default())).unwrap();
    path.to_string_lossy().into_owned()
}

fn cli(args: &[&str]) -> Output {
    let home = TempDir::new("cli-home");
    command(args, home.path()).output().unwrap()
}

/// Every test run gets its own user data directory. The test cookie key is
/// ephemeral, so a CLI invocation that fell back to the default data
/// directory would leave an undecryptable jar in the developer's real one.
fn command(args: &[&str], home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rustman-cli"));
    command
        .args(args)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("APPDATA", home.join("appdata"))
        .env("LOCALAPPDATA", home.join("local-appdata"))
        .env(
            "RUSTMAN_TEST_COOKIE_KEY",
            (0..32)
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
        );
    command
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_native_oauth1_request_signs_with_cli_variables() {
    let dir = TempDir::new("cli-oauth1");
    let (collection, _) = collection();
    let mut request = request(&collection, "Signed", "/oauth1", 0);
    request.headers.clear();
    request.auth_type = AuthType::OAuth1;
    "{{consumer}}".clone_into(&mut request.oauth1.consumer_key);
    "{{signing_secret}}".clone_into(&mut request.oauth1.consumer_secret);
    let file = ImportedCollection {
        collection,
        requests: vec![request],
        groups: Vec::new(),
    };
    let path = dir.path().join("oauth1.json");
    std::fs::write(&path, native_export(&file, ExportOptions::default())).unwrap();
    let (base, server) = serve();

    let output = cli(&[
        "run",
        path.to_str().unwrap(),
        "--var",
        &format!("base={base}"),
        "--var",
        "consumer=cli-consumer",
        "--var",
        "signing_secret=cli-secret",
    ]);

    assert!(output.status.success(), "{}", stderr(&output));
    let [head]: [String; 1] = heads(&server).try_into().unwrap();
    assert!(head.contains("authorization: OAuth oauth_consumer_key=\"cli-consumer\","));
    assert!(head.contains("oauth_signature_method=\"HMAC-SHA1\""));
    assert!(!head.contains("cli-secret"));
}

#[test]
fn a_native_ntlm_request_authenticates_without_printing_its_password() {
    let dir = TempDir::new("cli-ntlm");
    let (collection, _) = collection();
    let mut request = request(&collection, "Private", "", 0);
    request.headers.clear();
    request.auth_type = AuthType::Ntlm;
    "alice".clone_into(&mut request.ntlm_user);
    "cli-private-pass".clone_into(&mut request.ntlm_pass);
    "CORP".clone_into(&mut request.ntlm_domain);
    let file = ImportedCollection {
        collection,
        requests: vec![request],
        groups: Vec::new(),
    };
    let path = dir.path().join("ntlm.json");
    let options = ExportOptions {
        include_secrets: true,
    };
    std::fs::write(&path, native_export(&file, options)).unwrap();
    let (url, server) = serve_ntlm("alice", "CORP", "cli-private-pass");

    let output = cli(&[
        "run",
        path.to_str().unwrap(),
        "--var",
        &format!("base={url}"),
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let printed = stdout(&output);
    assert!(printed.starts_with("200 "), "{printed}");
    assert!(!printed.contains("cli-private-pass"));
    assert!(!stderr(&output).contains("cli-private-pass"));
    let fixture = server.join().unwrap();
    assert!(fixture.requests[2].lines().any(|line| {
        line.to_ascii_lowercase()
            .starts_with("authorization: ntlm ")
    }),);
}

#[test]
fn a_collection_file_runs_in_order_and_a_failure_sets_the_exit_status() {
    let dir = TempDir::new("cli-file");
    let file = collection_file(&dir);
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &file,
        "--var",
        &format!("base={base}"),
        "--var",
        "token=t1",
    ]);

    let heads = heads(&server);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let printed = stdout(&output);
    let lines: Vec<&str> = printed.lines().collect();
    assert!(
        lines[0].starts_with("200 ") && lines[0].ends_with("GET Healthy"),
        "{printed}"
    );
    assert!(
        lines[1].starts_with("500 ") && lines[1].ends_with("GET Broken"),
        "{printed}"
    );
    assert!(printed.ends_with("2 requests, 1 failed\n"), "{printed}");
    assert!(heads[0].starts_with("GET /ok ") && heads[1].starts_with("GET /fail "));
    assert!(
        heads
            .iter()
            .all(|h| h.to_ascii_lowercase().contains("x-token: t1"))
    );
}

#[test]
fn json_output_reports_every_request() {
    let dir = TempDir::new("cli-json");
    let file = collection_file(&dir);
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &file,
        "--json",
        "--var",
        &format!("base={base}"),
        "--var",
        "token=t1",
    ]);

    heads(&server);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        (report["total"].as_u64(), report["failed"].as_u64()),
        (Some(2), Some(1))
    );
    let requests = report["requests"].as_array().unwrap();
    assert_eq!(requests[0]["status"], 200);
    assert_eq!(requests[0]["url"], format!("{base}/ok"));
    assert_eq!(requests[0]["size"], 2);
    assert_eq!(requests[1]["passed"], false);
}

#[test]
fn one_request_can_be_picked_by_name() {
    let dir = TempDir::new("cli-pick");
    let file = collection_file(&dir);
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &file,
        "--request",
        "Healthy",
        "--var",
        &format!("base={base}"),
        "--var",
        "token=t1",
    ]);

    assert_eq!(heads(&server).len(), 1);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(stdout(&output).ends_with("1 request, 0 failed\n"));
}

fn saved_workspace(data_dir: &Path, base: &str) {
    let (collection, requests) = collection();
    let env = AppEnvironment {
        id: "env-staging".into(),
        name: "Staging".into(),
        variables: [
            ("base".to_owned(), base.to_owned()),
            ("token".to_owned(), "from-env".to_owned()),
        ]
        .into(),
        secret_keys: Default::default(),
        is_active: false,
    };
    let mut changes = vec![
        Change::PutCollection(collection),
        Change::PutEnvironment(env),
    ];
    changes.extend(
        requests
            .into_iter()
            .map(|r| Change::PutRequest(Box::new(r))),
    );
    SqliteStore::open(data_dir)
        .unwrap()
        .apply(&changes)
        .unwrap();
}

#[test]
fn a_saved_collection_runs_with_a_saved_environment() {
    let dir = TempDir::new("cli-store");
    let (base, server) = serve();
    saved_workspace(dir.path(), &base);
    let data_dir = dir.path().to_string_lossy().into_owned();

    let output = cli(&[
        "run",
        "Shop",
        "--data-dir",
        &data_dir,
        "--env",
        "Staging",
        "--request",
        "Healthy",
    ]);

    let heads = heads(&server);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(
        heads[0].to_ascii_lowercase().contains("x-token: from-env"),
        "{heads:?}"
    );
}

#[test]
fn a_saved_collection_sends_the_persistent_cookie_jar() {
    let dir = TempDir::new("cli-cookie-jar");
    let (base, server) = serve();
    saved_workspace(dir.path(), &base);
    let jar = new_shared_cookie_jar(None).unwrap();
    upsert_cookie(&jar, "session=from-saved-jar; Path=/; Max-Age=3600", &base).unwrap();
    let cookie_json = cookie_jar_json(&jar).unwrap();
    let mut store = SqliteStore::open(dir.path()).unwrap();
    store
        .save_session(&serde_json::json!({ "http_cookies_json": cookie_json }))
        .unwrap();
    drop(store);
    let data_dir = dir.path().to_string_lossy().into_owned();

    let output = cli(&[
        "run",
        "Shop",
        "--data-dir",
        &data_dir,
        "--env",
        "Staging",
        "--request",
        "Healthy",
    ]);

    let heads = heads(&server);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(
        heads[0]
            .to_ascii_lowercase()
            .contains("cookie: session=from-saved-jar"),
        "{heads:?}"
    );
}

#[test]
fn persistent_cookies_from_one_cli_run_are_sent_by_the_next() {
    let dir = TempDir::new("cli-cookie-persist");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let mut heads = Vec::new();
        for index in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut raw = Vec::new();
            let mut buf = [0; 4096];
            while !raw.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = stream.read(&mut buf).unwrap();
                assert!(read > 0);
                raw.extend_from_slice(&buf[..read]);
            }
            heads.push(String::from_utf8_lossy(&raw).into_owned());
            let set_cookie = if index == 0 {
                "Set-Cookie: sid=cli-cookie; Path=/; Max-Age=3600\r\n"
            } else {
                ""
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\n{set_cookie}Content-Length: 2\r\nConnection: close\r\n\r\nok"
            );
            stream.write_all(response.as_bytes()).unwrap();
        }
        heads
    });
    saved_workspace(dir.path(), &base);
    let data_dir = dir.path().to_string_lossy().into_owned();

    for _ in 0..2 {
        let output = cli(&[
            "run",
            "Shop",
            "--data-dir",
            &data_dir,
            "--env",
            "Staging",
            "--request",
            "Healthy",
        ]);
        assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    }

    let heads = server.join().unwrap();
    assert!(
        !heads[0]
            .to_ascii_lowercase()
            .contains("cookie: sid=cli-cookie")
    );
    assert!(
        heads[1]
            .to_ascii_lowercase()
            .contains("cookie: sid=cli-cookie"),
        "{heads:?}"
    );
    let store = SqliteStore::open(dir.path()).unwrap();
    assert!(
        rustman_store::load_secure_blob(store.connection(), rustman_store::SECURE_COOKIE_JAR,)
            .unwrap()
            .is_some()
    );
    let session = store
        .load_session::<serde_json::Value>()
        .unwrap()
        .unwrap_or_default();
    assert!(session.get("http_cookies_json").is_none());
    let database = std::fs::read(dir.path().join("rustman.db")).unwrap();
    assert!(
        !database
            .windows(b"cli-cookie".len())
            .any(|window| window == b"cli-cookie")
    );
}

#[test]
fn a_cookie_does_not_create_a_database_for_a_plain_collection_file() {
    let dir = TempDir::new("cli-cookie-no-db");
    let file = collection_file(&dir);
    let workspace = dir.path().join("not-created");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut raw = Vec::new();
        let mut buf = [0; 4096];
        while !raw.windows(4).any(|window| window == b"\r\n\r\n") {
            let read = stream.read(&mut buf).unwrap();
            assert!(read > 0);
            raw.extend_from_slice(&buf[..read]);
        }
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nSet-Cookie: sid=run-only; Path=/; Max-Age=3600\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
            )
            .unwrap();
        String::from_utf8_lossy(&raw).into_owned()
    });

    let output = cli(&[
        "run",
        &file,
        "--data-dir",
        &workspace.to_string_lossy(),
        "--request",
        "Healthy",
        "--var",
        &format!("base={base}"),
        "--var",
        "token=t1",
    ]);

    let head = server.join().unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(head.to_ascii_lowercase().contains("get /ok "));
    assert!(!workspace.join("rustman.db").exists());
    assert!(stderr(&output).contains("cookies from this run were not saved"));
}

#[test]
fn nothing_to_run_is_a_usage_error() {
    let dir = TempDir::new("cli-errors");
    let data_dir = dir.path().to_string_lossy().into_owned();

    let output = cli(&["run", "Shop", "--data-dir", &data_dir]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("no saved Rustman/RustmanX data in"),
        "{}",
        stderr(&output)
    );
    assert!(
        !dir.path().join("rustman.db").exists(),
        "no database is created"
    );

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let output = Command::new(env!("CARGO_BIN_EXE_rustman-cli"))
            .args(["run".as_ref(), std::ffi::OsStr::from_bytes(b"caf\xe9.json")])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
        assert!(
            stderr(&output).contains("argument 'caf\u{fffd}.json' is not valid UTF-8"),
            "{}",
            stderr(&output)
        );
    }

    let output = cli(&["fly"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("unknown command 'fly'"));
    assert!(stderr(&output).contains("Usage: rustman-cli run"));

    let file = collection_file(&dir);
    let output = cli(&["run", &file, "--request", "Nope"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("no request is called 'Nope'"));
}

#[test]
fn a_postman_collection_s_variables_are_used_under_the_given_ones() {
    let dir = TempDir::new("cli-postman-vars");
    let file = dir.path().join("postman.json");
    let (base, server) = serve();
    let collection = serde_json::json!({
        "info": {
            "name": "PM",
            "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
        },
        "item": [{
            "name": "Ping",
            "request": {
                "method": "GET",
                "url": "{{base}}/ok",
                "header": [{ "key": "X-Token", "value": "{{token}}" }]
            }
        }],
        "variable": [
            { "key": "base", "value": base },
            { "key": "token", "value": "from-collection" }
        ]
    });
    std::fs::write(&file, collection.to_string()).unwrap();
    let file = file.to_string_lossy().into_owned();

    let output = cli(&["run", &file]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let output = cli(&["run", &file, "--var", "token=typed"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));

    let heads: Vec<String> = heads(&server)
        .iter()
        .map(|h| h.to_ascii_lowercase())
        .collect();
    assert!(heads[0].contains("x-token: from-collection"), "{heads:?}");
    assert!(heads[1].contains("x-token: typed"), "{heads:?}");
}

#[test]
fn a_postman_environment_file_layers_variables_and_skips_disabled_values() {
    let dir = TempDir::new("cli-postman-environment");
    let (base, server) = serve();
    let collection = serde_json::json!({
        "info": {"name": "PM", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "item": [{"name": "Ping", "request": {
            "method": "GET", "url": "{{base}}/ok",
            "header": [
                {"key": "X-Token", "value": "{{token}}"},
                {"key": "X-Choice", "value": "{{choice}}"},
                {"key": "X-Disabled", "value": "{{disabled}}"}
            ]
        }}],
        "variable": [
            {"key": "base", "value": "http://127.0.0.1:1"},
            {"key": "token", "value": "collection-token"},
            {"key": "choice", "value": "collection-choice"},
            {"key": "disabled", "value": "collection-fallback"}
        ]
    });
    let environment = serde_json::json!({
        "name": "Local", "_postman_variable_scope": "environment",
        "values": [
            {"key": "base", "value": base, "enabled": true},
            {"key": "token", "value": "env-token", "enabled": true},
            {"key": "choice", "value": "env-choice", "enabled": true},
            {"key": "disabled", "value": "private-value", "enabled": false}
        ]
    });
    let collection_path = dir.path().join("collection.json");
    let environment_path = dir.path().join("environment.json");
    std::fs::write(&collection_path, collection.to_string()).unwrap();
    std::fs::write(&environment_path, environment.to_string()).unwrap();
    let file = collection_path.to_string_lossy();
    let env_file = environment_path.to_string_lossy();

    let output = cli(&[
        "run",
        &file,
        "--env-file",
        &env_file,
        "--var",
        "token=cli-token",
    ]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let received = heads(&server);
    assert_eq!(received.len(), 1);
    let head = received[0].to_ascii_lowercase();
    assert!(head.contains("x-token: cli-token"), "{head}");
    assert!(head.contains("x-choice: env-choice"), "{head}");
    assert!(head.contains("x-disabled: collection-fallback"), "{head}");
    assert!(!head.contains("private-value"), "{head}");

    let output = cli(&["run", &env_file]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("Postman environment, not a collection"),
        "{}",
        stderr(&output)
    );
    let output = cli(&["run", &file, "--env-file", &file]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("not a standalone Postman environment"),
        "{}",
        stderr(&output)
    );
    let output = cli(&["run", &file, "--env", "Local", "--env-file", &env_file]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("--env and --env-file cannot be used together"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_postman_collection_runs_too() {
    let dir = TempDir::new("cli-postman");
    let file = dir.path().join("postman.json");
    std::fs::write(
        &file,
        r#"{
            "info": {
                "name": "PM",
                "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
            },
            "item": [{ "name": "Ping", "request": { "method": "GET", "url": "{{base}}/ok" } }]
        }"#,
    )
    .unwrap();
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &file.to_string_lossy(),
        "--var",
        &format!("base={base}"),
    ]);

    assert!(heads(&server)[0].starts_with("GET /ok "));
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(stdout(&output).contains("GET Ping"));
}

/// A file with `Login`, whose test script stores a token, then `Profile`,
/// which sends it, and whose own test fails.
fn scripted_file(dir: &TempDir) -> String {
    let (collection, _) = collection();
    let mut login = request(&collection, "Login", "/login", 0);
    login.headers.clear();
    login.test_script =
        "set_env(\"token\", \"from-login\")\ntest(\"logged in\", response.status == 200)".into();
    let mut profile = request(&collection, "Profile", "/profile", 1);
    profile.test_script = "test(\"is created\", response.status == 201)".into();
    let path = dir.path().join("scripted.json");
    let file = ImportedCollection {
        collection,
        requests: vec![login, profile],
        groups: Vec::new(),
    };
    std::fs::write(&path, native_export(&file, ExportOptions::default())).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn a_script_sets_a_variable_the_next_request_sends_and_a_failed_test_fails_the_run() {
    let dir = TempDir::new("cli-scripts");
    let file = scripted_file(&dir);
    let (base, server) = serve();

    let output = cli(&["run", &file, "--var", &format!("base={base}")]);

    let heads = heads(&server);
    assert!(
        heads[1]
            .to_ascii_lowercase()
            .contains("x-token: from-login"),
        "{heads:?}"
    );
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let printed = stdout(&output);
    assert!(printed.contains("failed: is created"), "{printed}");
    assert!(!printed.contains("failed: logged in"), "{printed}");
    assert!(printed.ends_with("2 requests, 1 failed\n"), "{printed}");
}

#[test]
fn the_report_shows_the_url_as_sent_with_its_credentials_masked() {
    let dir = TempDir::new("cli-report-url");
    let (collection, _) = collection();
    let mut keyed = request(&collection, "Keyed", "/ok", 0);
    let param = |key: &str, value: &str| KeyValue {
        id: key.into(),
        key: key.into(),
        value: value.into(),
        enabled: true,
    };
    keyed.params = vec![param("api_key", "{{key}}"), param("step", "{{step}}")];
    keyed.test_script = "set_env(\"step\", \"after\")".into();
    let path = dir.path().join("keyed.json");
    let file = ImportedCollection {
        collection,
        requests: vec![keyed],
        groups: Vec::new(),
    };
    std::fs::write(&path, native_export(&file, ExportOptions::default())).unwrap();
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &path.to_string_lossy(),
        "--json",
        "--var",
        &format!("base={base}"),
        "--var",
        "key=s3cret",
        "--var",
        "step=before",
        "--var",
        "token=t1",
    ]);

    let heads = heads(&server);
    assert!(
        heads[0].starts_with("GET /ok?api_key=s3cret&step=before "),
        "{heads:?}"
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["requests"][0]["url"],
        format!("{base}/ok?api_key=***&step=before")
    );
}

#[test]
fn json_output_lists_each_test() {
    let dir = TempDir::new("cli-scripts-json");
    let file = scripted_file(&dir);
    let (base, server) = serve();

    let output = cli(&["run", &file, "--json", "--var", &format!("base={base}")]);

    heads(&server);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["requests"][1]["tests"],
        serde_json::json!([{ "name": "is created", "passed": false }])
    );
    assert_eq!(report["requests"][0]["passed"], true);
}

#[test]
fn no_scripts_runs_none() {
    let dir = TempDir::new("cli-no-scripts");
    let file = scripted_file(&dir);
    let (base, server) = serve();

    let output = cli(&[
        "run",
        &file,
        "--no-scripts",
        "--var",
        &format!("base={base}"),
        "--var",
        "token=typed",
    ]);

    let heads = heads(&server);
    assert!(
        heads[1].to_ascii_lowercase().contains("x-token: typed"),
        "{heads:?}"
    );
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
}

#[test]
fn a_saved_collection_runs_the_app_s_global_scripts() {
    let dir = TempDir::new("cli-global");
    let (base, server) = serve();
    saved_workspace(dir.path(), &base);
    let mut store = SqliteStore::open(dir.path()).unwrap();
    store
        .save_session(&serde_json::json!({ "global_test_script": "test(\"global\", true)" }))
        .unwrap();
    drop(store);
    let data_dir = dir.path().to_string_lossy().into_owned();

    let output = cli(&[
        "run",
        "Shop",
        "--data-dir",
        &data_dir,
        "--env",
        "Staging",
        "--request",
        "Healthy",
        "--json",
    ]);

    heads(&server);
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        report["requests"][0]["tests"],
        serde_json::json!([{ "name": "global", "passed": true }])
    );
}

#[test]
fn cli_uses_local_client_certificate_settings_for_saved_and_file_collections() {
    let dir = TempDir::new("cli-mtls");
    let origin = "https://127.0.0.1:1";
    let certificate = dir.path().join("local-client-cert.pem");
    let key = dir.path().join("local-client-key.pem");
    saved_workspace(dir.path(), origin);
    let mut store = SqliteStore::open(dir.path()).unwrap();
    store
        .save_session(&serde_json::json!({
            "client_certificates": [{
                "origin": origin,
                "certificate": certificate,
                "private_key": key,
                "root_ca": null
            }]
        }))
        .unwrap();
    drop(store);
    let file = collection_file(&dir);
    let data_dir = dir.path().to_str().unwrap();

    for source in ["Shop", file.as_str()] {
        let output = cli(&[
            "run",
            source,
            "--data-dir",
            data_dir,
            "--request",
            "Healthy",
            "--var",
            &format!("base={origin}"),
            "--var",
            "token=t1",
            "--json",
        ]);
        assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
        let report = stdout(&output);
        assert!(report.contains("mTLS client certificate"), "{report}");
        for path in [certificate.as_path(), key.as_path()] {
            assert!(!report.contains(path.to_str().unwrap()));
            assert!(!stderr(&output).contains(path.to_str().unwrap()));
        }
    }
}

#[test]
fn iteration_data_drives_requests_from_csv_and_json() {
    let dir = TempDir::new("cli-iteration-data");
    let file = collection_file(&dir);
    for (extension, data) in [
        ("csv", "token\nalpha\nbeta\n"),
        ("json", "[{\"token\":\"alpha\"},{\"token\":\"beta\"}]"),
    ] {
        let data_path = dir.path().join(format!("data.{extension}"));
        std::fs::write(&data_path, data).unwrap();
        let (base, server) = serve();
        let output = cli(&[
            "run",
            &file,
            "--request",
            "Healthy",
            "--var",
            &format!("base={base}"),
            "--data",
            data_path.to_str().unwrap(),
            "--iterations",
            "3",
            "--json",
        ]);
        assert!(output.status.success(), "{}", stderr(&output));
        let received = heads(&server);
        assert_eq!(received.len(), 3);
        for (head, token) in received.iter().zip(["alpha", "beta", "alpha"]) {
            assert!(
                head.to_ascii_lowercase()
                    .contains(&format!("x-token: {token}")),
                "{head}"
            );
        }
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["total"], 3);
        assert_eq!(json["failed"], 0);
    }
}

#[test]
fn runner_options_validate_and_stop_after_error() {
    let dir = TempDir::new("cli-run-options");
    let file = collection_file(&dir);
    for (flag, value) in [
        ("--iterations", "0"),
        ("--concurrency", "0"),
        ("--concurrency", "33"),
        ("--delay", "invalid"),
    ] {
        let output = cli(&["run", &file, flag, value]);
        assert!(!output.status.success());
        assert!(stderr(&output).contains(flag), "{}", stderr(&output));
    }
    let (base, server) = serve();
    let start = std::time::Instant::now();
    let output = cli(&[
        "run",
        &file,
        "--var",
        &format!("base={base}"),
        "--var",
        "token=x",
        "--iterations",
        "2",
        "--concurrency",
        "1",
        "--delay",
        "150",
        "--stop-on-error",
    ]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert_eq!(heads(&server).len(), 2);
    assert!(start.elapsed() >= Duration::from_millis(140));
    assert!(stdout(&output).ends_with("2 requests, 1 failed\n"));
}

#[test]
fn file_reports_contain_iteration_assertions_and_logs() {
    let dir = TempDir::new("cli-file-reports");
    let (collection, _) = collection();
    let mut pass = request(&collection, "Pass & check", "/ok", 0);
    pass.test_script =
        "print(\"hello & log\")\ntest(\"status < 300\", response.status == 200)".into();
    let mut fail = request(&collection, "Fail", "/fail", 1);
    fail.test_script = "test(\"status is 200\", response.status == 200)".into();
    let file = dir.path().join("report-input.json");
    std::fs::write(
        &file,
        native_export(
            &ImportedCollection {
                collection,
                requests: vec![pass, fail],
                groups: Vec::new(),
            },
            ExportOptions::default(),
        ),
    )
    .unwrap();
    for kind in ["json", "html", "junit"] {
        let path = dir.path().join(format!("report.{kind}"));
        let (base, server) = serve();
        let output = cli(&[
            "run",
            file.to_str().unwrap(),
            "--var",
            &format!("base={base}"),
            "--var",
            "token=x",
            "--iterations",
            "2",
            "--report",
            kind,
            "--output",
            path.to_str().unwrap(),
        ]);
        assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
        assert_eq!(heads(&server).len(), 4);
        let text = std::fs::read_to_string(path).unwrap();
        if kind == "json" {
            let report: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(
                (
                    report["total"].as_u64(),
                    report["passed"].as_u64(),
                    report["failed"].as_u64()
                ),
                (Some(4), Some(2), Some(2))
            );
            assert_eq!(report["requests"][0]["status"], 200);
            assert!(report["requests"][0]["duration_ms"].is_u64());
            assert_eq!(report["requests"][0]["tests"][0]["name"], "status < 300");
            assert_eq!(report["requests"][0]["logs"][0]["text"], "hello & log");
            assert_eq!(report["requests"][2]["iteration"], 2);
        } else {
            for value in [
                "200",
                "500",
                "status &lt; 300",
                "hello &amp; log",
                "iteration",
                "2",
            ] {
                assert!(
                    text.to_lowercase().contains(&value.to_lowercase()),
                    "missing {value}: {text}"
                );
            }
            if kind == "html" {
                assert!(text.contains("4 requests, 2 passed, 2 failed"));
            } else {
                assert!(text.contains("tests=\"4\" failures=\"2\""));
            }
        }
    }
}

#[test]
fn concurrency_starts_two_requests_before_either_finishes() {
    let dir = TempDir::new("cli-concurrency");
    let file = collection_file(&dir);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut streams = Vec::new();
        while streams.len() < 2 && std::time::Instant::now() < deadline {
            match listener.accept() {
                Ok((stream, _)) => streams.push(stream),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("accept failed: {error}"),
            }
        }
        let count = streams.len();
        for mut stream in streams {
            let mut buf = [0; 4096];
            let _ = stream.read(&mut buf);
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
        }
        count
    });
    let output = cli(&[
        "run",
        &file,
        "--var",
        &format!("base={base}"),
        "--var",
        "token=x",
        "--concurrency",
        "2",
    ]);
    assert_eq!(server.join().unwrap(), 2, "requests did not overlap");
    assert!(output.status.success(), "{}", stderr(&output));
}

#[test]
fn out_of_order_completion_keeps_all_reports_and_exit_status_consistent() {
    let dir = TempDir::new("cli-out-of-order");
    let file = collection_file(&dir);
    for kind in ["json", "html", "junit"] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (tx, rx) = mpsc::channel();
            let mut workers = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let tx = tx.clone();
                workers.push(thread::spawn(move || {
                    let mut buf = [0; 4096];
                    let size = stream.read(&mut buf).unwrap();
                    let slow = String::from_utf8_lossy(&buf[..size]).starts_with("GET /ok ");
                    if slow {
                        thread::sleep(Duration::from_millis(500));
                    }
                    let status = if slow {
                        "200 OK"
                    } else {
                        "500 Internal Server Error"
                    };
                    write!(
                        stream,
                        "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .unwrap();
                    tx.send(slow).unwrap();
                }));
            }
            for worker in workers {
                worker.join().unwrap();
            }
            rx.try_iter().collect::<Vec<_>>()
        });
        let path = dir.path().join(format!("out-of-order.{kind}"));
        let output = cli(&[
            "run",
            &file,
            "--var",
            &format!("base={base}"),
            "--var",
            "token=x",
            "--concurrency",
            "2",
            "--json",
            "--report",
            kind,
            "--output",
            path.to_str().unwrap(),
        ]);
        assert_eq!(server.join().unwrap(), [false, true]);
        assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
        let stdout: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(stdout["total"], 2);
        assert_eq!(stdout["failed"], 1);
        assert_eq!(stdout["requests"].as_array().unwrap().len(), 2);
        assert_eq!(stdout["requests"][0]["name"], "Healthy");
        assert_eq!(stdout["requests"][1]["name"], "Broken");
        let report = std::fs::read_to_string(path).unwrap();
        if kind == "json" {
            let report: serde_json::Value = serde_json::from_str(&report).unwrap();
            assert_eq!(report["total"], 2);
            assert_eq!(report["requests"].as_array().unwrap().len(), 2);
            assert_eq!(report["failed"], 1);
        } else {
            assert_eq!(report.matches("Healthy").count(), 1);
            assert_eq!(report.matches("Broken").count(), 1);
            assert!(report.contains(if kind == "html" {
                "2 requests, 1 passed, 1 failed"
            } else {
                "tests=\"2\" failures=\"1\""
            }));
        }
    }
}

#[test]
fn a_bruno_project_directory_runs_and_uses_its_variables() {
    let dir = TempDir::new("cli-bruno-dir");
    let (base, server) = serve();
    std::fs::write(
        dir.path().join("bruno.json"),
        r#"{"version":"1","name":"Bruno Shop","type":"collection"}"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("collection.bru"),
        format!("vars:pre-request {{\n  base: {base}\n  token: from-bruno\n}}\n"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("ping.bru"),
        "meta {\n  name: Ping\n  type: http\n  seq: 1\n}\n\nget {\n  url: {{base}}/ok\n}\n\nheaders {\n  X-Token: {{token}}\n}\n",
    )
    .unwrap();
    let dir_arg = dir.path().to_string_lossy().into_owned();

    let output = cli(&["run", &dir_arg]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(stdout(&output).contains("GET Ping"), "{}", stdout(&output));

    let output = cli(&["run", &dir_arg, "--var", "token=override"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));

    let heads: Vec<String> = heads(&server)
        .iter()
        .map(|h| h.to_ascii_lowercase())
        .collect();
    assert!(heads[0].starts_with("get /ok "), "{heads:?}");
    assert!(heads[0].contains("x-token: from-bruno"), "{heads:?}");
    assert!(heads[1].contains("x-token: override"), "{heads:?}");

    let empty = TempDir::new("cli-bruno-empty");
    let output = cli(&["run", &empty.path().to_string_lossy()]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(stderr(&output).contains("Bruno"), "{}", stderr(&output));
}
