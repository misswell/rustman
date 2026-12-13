//! Deterministic fixtures for Rustman's tests: domain builders with fixed ids
//! and timestamps (so their serialized form can be compared byte-for-byte
//! against golden files), JSON comparison helpers and self-cleaning temp dirs.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use base64::Engine as _;
use rustman_core::domain::collection::{Collection, SavedRequest};
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::domain::group::{ImportedCollection, ImportedGroup};
use rustman_core::domain::history::HistoryEntry;
use rustman_core::domain::request::{
    ApiKeyLocation, AuthType, BodyType, FormField, FormFieldType, HttpMethod, KeyValue,
};
use serde_json::Value;
use sspi::{
    AuthIdentity, BufferType, CredentialUse, DataRepresentation, Ntlm, SecurityBuffer,
    SecurityStatus, ServerRequestFlags, Sspi as _, SspiImpl as _, Username,
};

/// A fresh directory under the system temp dir, removed on drop, so a test
/// that panics halfway still cleans up. Tests never touch the user's real
/// data directory.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("rustman-test-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            eprintln!("could not remove temp dir {}: {e}", self.0.display());
        }
    }
}

// ── JSON ──────────────────────────────────────────────────────────────────────

/// Parse JSON text the way it would be read back from disk.
pub fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| {
        let head: String = text.chars().take(80).collect();
        panic!("not valid JSON ({e}): {head}")
    })
}

/// `value` as the real serializer writes it, parsed back. Going through the
/// text (not `serde_json::to_value`) matters: an `f32` such as `0.1` only
/// compares equal once it has been printed and re-read.
pub fn as_written<T: serde::Serialize>(value: &T) -> Value {
    json(&serde_json::to_string(value).expect("serializes"))
}

/// Assert two JSON documents are equal, naming the first place they differ.
pub fn assert_json_eq(what: &str, expected: &Value, actual: &Value) {
    if let Some((at, want, got)) = first_difference(expected, actual) {
        panic!("{what}: JSON differs at {at}:\n  expected: {want}\n  actual:   {got}");
    }
}

/// The JSON pointer and both values at the first place `a` and `b` differ.
pub fn first_difference(a: &Value, b: &Value) -> Option<(String, String, String)> {
    difference_at("", a, b)
}

fn difference_at(at: &str, a: &Value, b: &Value) -> Option<(String, String, String)> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, va) in x {
                let here = format!("{at}/{k}");
                match y.get(k) {
                    Some(vb) => {
                        if let Some(d) = difference_at(&here, va, vb) {
                            return Some(d);
                        }
                    }
                    None => return Some((here, va.to_string(), "(missing)".into())),
                }
            }
            y.keys()
                .find(|k| !x.contains_key(*k))
                .map(|k| (format!("{at}/{k}"), "(missing)".into(), y[k].to_string()))
        }
        (Value::Array(x), Value::Array(y)) => {
            for (i, (va, vb)) in x.iter().zip(y).enumerate() {
                if let Some(d) = difference_at(&format!("{at}/{i}"), va, vb) {
                    return Some(d);
                }
            }
            (x.len() != y.len()).then(|| {
                (
                    format!("{at} (array length)"),
                    x.len().to_string(),
                    y.len().to_string(),
                )
            })
        }
        _ => (a != b).then(|| (at.to_owned(), a.to_string(), b.to_string())),
    }
}

// ── HTTP ──────────────────────────────────────────────────────────────────────

/// Answers one request on a free local port with `response`, a raw HTTP
/// response, returning the URL to send to and a handle that yields the raw
/// request. Join it only once a response arrived, so it can't wait forever.
pub fn serve_once(response: impl Into<Vec<u8>>) -> (String, JoinHandle<String>) {
    let response = response.into();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local port");
    let url = format!("http://{}", listener.local_addr().expect("local address"));
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("a client connects");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("set a read timeout");
        let mut raw = Vec::new();
        let mut buf = [0; 4096];
        while !is_whole_request(&raw) {
            let n = stream.read(&mut buf).expect("read the request");
            assert!(n > 0, "the client closed before sending the whole request");
            raw.extend_from_slice(&buf[..n]);
        }
        stream.write_all(&response).expect("write the response");
        String::from_utf8_lossy(&raw).into_owned()
    });
    (url, server)
}

pub struct NtlmFixture {
    pub requests: Vec<String>,
}

/// Serves a real NTLM handshake on one HTTP/1.1 connection, validating the
/// client's username, domain and password, then answering the user request
/// with `200 authenticated`.
pub fn serve_ntlm(username: &str, domain: &str, pass: &str) -> (String, JoinHandle<NtlmFixture>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local port");
    let url = format!(
        "http://{}/private",
        listener.local_addr().expect("local address"),
    );
    let username = username.to_owned();
    let domain = domain.to_owned();
    let pass = pass.to_owned();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("a client connects");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("set a read timeout");
        let mut ntlm = Ntlm::new();
        let username = Username::new(&username, Some(&domain)).expect("valid username");
        let identity = AuthIdentity {
            username,
            password: pass.into(),
        };
        let mut credentials = ntlm
            .acquire_credentials_handle()
            .with_credential_use(CredentialUse::Inbound)
            .with_auth_data(&identity)
            .execute(&mut ntlm)
            .expect("server credentials");

        let probe = read_wire_request(&mut stream);
        assert!(probe.starts_with("HEAD /private "), "{probe}");
        assert!(!probe.to_ascii_lowercase().contains("authorization:"));
        write_ntlm_response(&mut stream, "401 Unauthorized", "", None);

        let negotiate = read_wire_request(&mut stream);
        assert!(negotiate.starts_with("HEAD /private "), "{negotiate}");
        let mut input = [SecurityBuffer::new(
            ntlm_token(&negotiate).expect("negotiate token"),
            BufferType::Token,
        )];
        let mut output = [SecurityBuffer::new(Vec::new(), BufferType::Token)];
        let builder = ntlm
            .accept_security_context()
            .with_credentials_handle(&mut credentials.credentials_handle)
            .with_context_requirements(ServerRequestFlags::empty())
            .with_target_data_representation(DataRepresentation::Native)
            .with_input(&mut input)
            .with_output(&mut output);
        let challenge = ntlm
            .accept_security_context_impl(builder)
            .and_then(|mut generator| generator.resolve_to_result())
            .expect("NTLM challenge");
        assert_eq!(challenge.status, SecurityStatus::ContinueNeeded);
        write_ntlm_response(&mut stream, "401 Unauthorized", "", Some(&output[0].buffer));

        let request = read_wire_request(&mut stream);
        let mut input = [SecurityBuffer::new(
            ntlm_token(&request).expect("authenticate token"),
            BufferType::Token,
        )];
        let mut output = [SecurityBuffer::new(Vec::new(), BufferType::Token)];
        let builder = ntlm
            .accept_security_context()
            .with_credentials_handle(&mut credentials.credentials_handle)
            .with_context_requirements(ServerRequestFlags::empty())
            .with_target_data_representation(DataRepresentation::Native)
            .with_input(&mut input)
            .with_output(&mut output);
        let accepted = ntlm
            .accept_security_context_impl(builder)
            .and_then(|mut generator| generator.resolve_to_result())
            .expect("NTLM authenticate");
        assert!(matches!(
            accepted.status,
            SecurityStatus::CompleteNeeded | SecurityStatus::CompleteAndContinue
        ));
        ntlm.complete_auth_token(&mut output)
            .expect("valid credentials");
        write_ntlm_response(&mut stream, "200 OK", "authenticated", None);

        NtlmFixture {
            requests: vec![probe, negotiate, request],
        }
    });
    (url, server)
}

fn read_wire_request(stream: &mut TcpStream) -> String {
    let mut raw = Vec::new();
    let mut buf = [0; 4096];
    while !is_whole_request(&raw) {
        let n = stream.read(&mut buf).expect("read the request");
        assert!(n > 0, "the client closed before sending the whole request");
        raw.extend_from_slice(&buf[..n]);
    }
    String::from_utf8_lossy(&raw).into_owned()
}

fn ntlm_token(request: &str) -> Option<Vec<u8>> {
    let header = request.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("authorization")
            .then(|| value.trim())
    })?;
    let (scheme, token) = header.split_once(' ')?;
    scheme.eq_ignore_ascii_case("ntlm").then(|| {
        base64::engine::general_purpose::STANDARD
            .decode(token)
            .expect("base64 NTLM token")
    })
}

fn write_ntlm_response(stream: &mut TcpStream, status: &str, body: &str, challenge: Option<&[u8]>) {
    let authenticate = challenge.map_or_else(String::new, |token| {
        format!(
            " {}",
            base64::engine::general_purpose::STANDARD.encode(token)
        )
    });
    let response = format!(
        "HTTP/1.1 {status}\r\nWWW-Authenticate: NTLM{authenticate}\r\n\
         Content-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
        body.len(),
    );
    stream
        .write_all(response.as_bytes())
        .expect("write response");
}

fn is_whole_request(raw: &[u8]) -> bool {
    let text = String::from_utf8_lossy(raw);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let length = head
        .lines()
        .find_map(|line| {
            let line = line.to_ascii_lowercase();
            line.strip_prefix("content-length:")
                .map(|v| v.trim().parse().unwrap_or(0))
        })
        .unwrap_or(0);
    body.len() >= length
}

// ── Exhaustive variant lists ──────────────────────────────────────────────────
//
// The `match`es are there so adding a variant fails to compile until the
// fixtures cover it too.

pub fn every_auth_type() -> Vec<AuthType> {
    let all = [
        AuthType::None,
        AuthType::Basic,
        AuthType::Digest,
        AuthType::Ntlm,
        AuthType::OAuth1,
        AuthType::OAuth2,
        AuthType::AwsSigV4,
        AuthType::Bearer,
        AuthType::ApiKey,
        AuthType::JwtUser,
        AuthType::Cookie,
    ];
    for a in &all {
        match a {
            AuthType::None
            | AuthType::Basic
            | AuthType::Digest
            | AuthType::Ntlm
            | AuthType::OAuth1
            | AuthType::OAuth2
            | AuthType::AwsSigV4
            | AuthType::Bearer
            | AuthType::ApiKey
            | AuthType::JwtUser
            | AuthType::Cookie => {}
        }
    }
    all.to_vec()
}

pub fn every_body_type() -> Vec<BodyType> {
    let all = [
        BodyType::None,
        BodyType::Json,
        BodyType::Text,
        BodyType::Xml,
        BodyType::Html,
        BodyType::Binary,
        BodyType::FormData,
        BodyType::UrlEncoded,
        BodyType::GraphQL,
    ];
    for b in &all {
        match b {
            BodyType::None
            | BodyType::Json
            | BodyType::Text
            | BodyType::Xml
            | BodyType::Html
            | BodyType::Binary
            | BodyType::FormData
            | BodyType::UrlEncoded
            | BodyType::GraphQL => {}
        }
    }
    all.to_vec()
}

// ── Builders ──────────────────────────────────────────────────────────────────

pub const COLLECTION_ID: &str = "col-storefront";

pub fn kv(id: &str, key: &str, value: &str, enabled: bool) -> KeyValue {
    KeyValue {
        id: id.into(),
        key: key.into(),
        value: value.into(),
        enabled,
    }
}

/// A request with every field empty or default, under fixed ids.
pub fn blank_request(id: &str, name: &str) -> SavedRequest {
    SavedRequest {
        id: id.into(),
        collection_id: COLLECTION_ID.into(),
        group_id: None,
        sort_order: 0,
        name: name.into(),
        method: HttpMethod::Get,
        url: String::new(),
        headers: Vec::new(),
        params: Vec::new(),
        body: String::new(),
        body_type: BodyType::None,
        graphql_variables: String::new(),
        auth_type: AuthType::None,
        bearer_token: String::new(),
        basic_user: String::new(),
        basic_pass: String::new(),
        digest_user: String::new(),
        digest_pass: String::new(),
        ntlm_user: String::new(),
        ntlm_pass: String::new(),
        ntlm_domain: String::new(),
        aws_sigv4: Default::default(),
        oauth1: Default::default(),
        oauth_profile_id: String::new(),
        api_key_name: String::new(),
        api_key_value: String::new(),
        api_key_location: ApiKeyLocation::Header,
        form_data_fields: Vec::new(),
        force_multipart: false,
        cookie_string: String::new(),
        cookies: Vec::new(),
        jwt_secret: String::new(),
        jwt_subject: String::new(),
        jwt_algo: "HS256".into(),
        pre_request_script: String::new(),
        test_script: String::new(),
        timeout_ms: None,
        follow_redirects: true,
        postman: None,
    }
}

pub fn form_fields() -> Vec<FormField> {
    vec![
        FormField {
            id: "ff-text".into(),
            key: "caption".into(),
            value: "Front view".into(),
            field_type: FormFieldType::Text,
            enabled: true,
            file_name: None,
            file_data: None,
            mime_type: None,
        },
        FormField {
            id: "ff-file".into(),
            key: "image".into(),
            value: String::new(),
            field_type: FormFieldType::File,
            enabled: false,
            file_name: Some("front.png".into()),
            // base64 of "hello world": file uploads live inside the model.
            file_data: Some("aGVsbG8gd29ybGQ=".into()),
            mime_type: Some("image/png".into()),
        },
    ]
}

/// One request with every field set to a non-default value. (`jwt_algo`
/// keeps `HS256`: it is the only value the app accepts.)
pub fn full_saved_request() -> SavedRequest {
    SavedRequest {
        id: "req-full".into(),
        collection_id: COLLECTION_ID.into(),
        group_id: Some("grp-products".into()),
        sort_order: 7,
        name: "Update product (every field)".into(),
        method: HttpMethod::Patch,
        url: "{{base_url}}/products/42?expand=variants&trace=on".into(),
        headers: vec![
            kv("h-ct", "Content-Type", "application/json", true),
            kv("h-debug", "X-Debug", "1", false),
        ],
        params: vec![
            kv("p-expand", "expand", "variants", true),
            kv("p-trace", "trace", "on", true),
            kv("p-draft", "draft", "true", false),
        ],
        body: "query Product($id: ID!) { product(id: $id) { id name } }".into(),
        body_type: BodyType::GraphQL,
        graphql_variables: "{\n  \"id\": \"42\"\n}".into(),
        auth_type: AuthType::JwtUser,
        bearer_token: "bearer-token-123".into(),
        basic_user: "alice".into(),
        basic_pass: "s3cret: with spaces".into(),
        digest_user: String::new(),
        digest_pass: String::new(),
        ntlm_user: "alice".into(),
        ntlm_pass: "ntlm-password".into(),
        ntlm_domain: "CORP".into(),
        aws_sigv4: Default::default(),
        oauth1: Default::default(),
        oauth_profile_id: String::new(),
        api_key_name: "X-Api-Key".into(),
        api_key_value: "key-456".into(),
        api_key_location: ApiKeyLocation::Query,
        form_data_fields: form_fields(),
        force_multipart: false,
        cookie_string: "session=abc; theme=dark".into(),
        cookies: vec![
            kv("c-session", "session", "abc", true),
            kv("c-theme", "theme", "dark", false),
        ],
        jwt_secret: "jwt-signing-secret".into(),
        jwt_subject: "user-42".into(),
        jwt_algo: "HS256".into(),
        pre_request_script: "env.set(\"started\", now())\n".into(),
        test_script: "test(\"ok\", status == 200)\n".into(),
        timeout_ms: None,
        follow_redirects: true,
        postman: None,
    }
}

/// Ten requests: one per HTTP method, covering every auth type, every body
/// type and both API-key locations, each with the fields its kind uses.
pub fn request_variants() -> Vec<SavedRequest> {
    let mut none = blank_request("req-get", "List products");
    none.url = "{{base_url}}/products?page=1".into();
    none.params = vec![kv("p-page", "page", "1", true)];

    let mut basic = blank_request("req-post", "Create product");
    basic.method = HttpMethod::Post;
    basic.url = "{{base_url}}/products".into();
    basic.auth_type = AuthType::Basic;
    basic.basic_user = "admin".into();
    basic.basic_pass = "hunter2".into();
    basic.body_type = BodyType::Json;
    basic.body = "{\n  \"name\": \"Lamp\",\n  \"price\": 12.5\n}".into();
    basic.headers = vec![kv("h-ct", "Content-Type", "application/json", true)];

    let mut bearer = blank_request("req-put", "Replace description");
    bearer.method = HttpMethod::Put;
    bearer.url = "{{base_url}}/products/1/description".into();
    bearer.auth_type = AuthType::Bearer;
    bearer.bearer_token = "{{token}}".into();
    bearer.body_type = BodyType::Text;
    bearer.body = "Plain text, with \"quotes\" and a\nnewline.".into();

    let mut xml = blank_request("req-post-xml", "Publish XML event");
    xml.method = HttpMethod::Post;
    xml.url = "{{base_url}}/events.xml".into();
    xml.body_type = BodyType::Xml;
    xml.body = "<event><name>{{name}}</name></event>".into();

    let mut html = blank_request("req-post-html", "Render preview");
    html.method = HttpMethod::Post;
    html.url = "{{base_url}}/preview".into();
    html.body_type = BodyType::Html;
    html.body = "<p>Hello {{name}}</p>".into();

    let mut api_key_header = blank_request("req-patch", "Upload image");
    api_key_header.method = HttpMethod::Patch;
    api_key_header.url = "{{base_url}}/products/1/image".into();
    api_key_header.auth_type = AuthType::ApiKey;
    api_key_header.api_key_name = "X-Api-Key".into();
    api_key_header.api_key_value = "abc123".into();
    api_key_header.api_key_location = ApiKeyLocation::Header;
    api_key_header.body_type = BodyType::FormData;
    api_key_header.form_data_fields = form_fields();

    let mut jwt = blank_request("req-delete", "Delete product");
    jwt.method = HttpMethod::Delete;
    jwt.url = "{{base_url}}/products/1".into();
    jwt.auth_type = AuthType::JwtUser;
    jwt.jwt_secret = "secret".into();
    jwt.jwt_subject = "admin".into();
    jwt.body_type = BodyType::GraphQL;
    jwt.body = "mutation { deleteProduct(id: 1) }".into();
    jwt.graphql_variables = "{\"dryRun\": true}".into();

    let mut cookie = blank_request("req-head", "Check session");
    cookie.method = HttpMethod::Head;
    cookie.url = "{{base_url}}/session".into();
    cookie.auth_type = AuthType::Cookie;
    cookie.cookie_string = "sid=xyz".into();
    cookie.cookies = vec![kv("c-sid", "sid", "xyz", true)];

    let mut api_key_query = blank_request("req-options", "CORS preflight");
    api_key_query.method = HttpMethod::Options;
    api_key_query.url = "{{base_url}}/products".into();
    api_key_query.auth_type = AuthType::ApiKey;
    api_key_query.api_key_name = "api_key".into();
    api_key_query.api_key_value = "q-789".into();
    api_key_query.api_key_location = ApiKeyLocation::Query;
    api_key_query.body_type = BodyType::Json;
    api_key_query.body = "{}".into();

    let mut urlencoded = blank_request("req-post-form", "Sign in");
    urlencoded.method = HttpMethod::Post;
    urlencoded.url = "{{base_url}}/session".into();
    urlencoded.body_type = BodyType::UrlEncoded;
    urlencoded.form_data_fields = form_fields()
        .into_iter()
        .filter(|field| field.field_type == FormFieldType::Text)
        .collect();

    let mut out = vec![
        none,
        basic,
        bearer,
        api_key_header,
        jwt,
        cookie,
        api_key_query,
        xml,
        html,
        urlencoded,
    ];
    for (i, r) in out.iter_mut().enumerate() {
        r.sort_order = i64::try_from(i).expect("a handful of variants");
    }
    out
}

fn variant(id: &str) -> SavedRequest {
    request_variants()
        .into_iter()
        .find(|r| r.id == id)
        .expect("known variant id")
}

/// A collection with root requests, a nested folder (Catalog → Products) and
/// an empty folder: the shape `app::tree::collection_from_state` produces,
/// where every request inside a folder carries that folder's `group_id`.
pub fn sample_collection() -> ImportedCollection {
    let mut catalog_req = variant("req-post");
    catalog_req.group_id = Some("grp-catalog".into());
    catalog_req.sort_order = 0;

    let mut full = full_saved_request();
    full.group_id = Some("grp-products".into());
    full.sort_order = 0;
    let mut upload = variant("req-patch");
    upload.group_id = Some("grp-products".into());
    upload.sort_order = 1;

    let mut root_first = variant("req-get");
    root_first.sort_order = 0;
    let mut root_second = variant("req-put");
    root_second.sort_order = 1;

    ImportedCollection {
        collection: Collection {
            id: COLLECTION_ID.into(),
            name: "Storefront API".into(),
            created_at: 1_785_000_000_000,
            source: None,
            postman: None,
        },
        requests: vec![root_first, root_second],
        groups: vec![
            ImportedGroup {
                id: "grp-catalog".into(),
                parent_id: COLLECTION_ID.into(),
                parent_is_collection: true,
                name: "Catalog".into(),
                sort_order: 0,
                requests: vec![catalog_req],
                groups: vec![ImportedGroup {
                    id: "grp-products".into(),
                    parent_id: "grp-catalog".into(),
                    parent_is_collection: false,
                    name: "Products".into(),
                    sort_order: 0,
                    requests: vec![full, upload],
                    groups: Vec::new(),
                    postman: None,
                }],
                postman: None,
            },
            ImportedGroup {
                id: "grp-empty".into(),
                parent_id: COLLECTION_ID.into(),
                parent_is_collection: true,
                name: "Empty folder".into(),
                sort_order: 1,
                requests: Vec::new(),
                groups: Vec::new(),
                postman: None,
            },
        ],
    }
}

/// A second, flat collection, for the "export all" shape.
pub fn second_collection() -> ImportedCollection {
    let mut req = variant("req-head");
    req.collection_id = "col-auth".into();
    ImportedCollection {
        collection: Collection {
            id: "col-auth".into(),
            name: "Auth service".into(),
            created_at: 1_785_000_100_000,
            source: None,
            postman: None,
        },
        requests: vec![req],
        groups: Vec::new(),
    }
}

pub const GLOBAL_PRE_REQUEST_SCRIPT: &str = "env.set(\"run_id\", uuid())\n";
pub const GLOBAL_TEST_SCRIPT: &str = "test(\"fast\", duration < 2000)\n";

pub fn environments() -> Vec<AppEnvironment> {
    let vars = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    };
    vec![
        AppEnvironment {
            id: "env-dev".into(),
            name: "Development".into(),
            variables: vars(&[
                ("base_url", "http://localhost:8080"),
                ("token", "dev-token"),
            ]),
            secret_keys: Default::default(),
            is_active: false,
        },
        AppEnvironment {
            id: "env-prod".into(),
            name: "Production".into(),
            variables: vars(&[
                ("base_url", "https://api.example.com"),
                ("token", "{{vault_token}}"),
                ("empty", ""),
            ]),
            secret_keys: Default::default(),
            is_active: true,
        },
    ]
}

pub fn history_entry() -> HistoryEntry {
    // A sent request is stored without its group placement.
    let mut request = variant("req-post");
    request.id = "hist-req".into();
    request.url = "https://api.example.com/products".into();
    HistoryEntry {
        id: "hist-1".into(),
        timestamp: 1_785_000_200_000,
        method: "POST".into(),
        url: request.url.clone(),
        status: 201,
        duration_ms: 87,
        request,
        response: None,
        omitted: Vec::new(),
    }
}
