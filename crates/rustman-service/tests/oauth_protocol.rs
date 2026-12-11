use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rustman_service::NetworkPolicy;
use rustman_service::oauth::{
    ClientAuth, OAuthConfig, OAuthError, OAuthGrant, OAuthRejection, Pkce, begin_authorization,
    client_credentials, refresh,
};
use rustman_testkit::serve_once;
use sha2::{Digest as _, Sha256};
use tokio_util::sync::CancellationToken;
use url::{Url, form_urlencoded};

fn config(token_url: &str, client_auth: ClientAuth) -> OAuthConfig {
    OAuthConfig {
        grant: OAuthGrant::ClientCredentials,
        token_url: token_url.to_owned(),
        client_id: "test:client".to_owned(),
        client_auth,
        scope: "read write".to_owned(),
        audience: "https://api.example.test".to_owned(),
    }
}

fn browser_config(token_url: &str, pkce: Pkce) -> OAuthConfig {
    OAuthConfig {
        grant: OAuthGrant::AuthorizationCode {
            authorization_url: "http://127.0.0.1/authorize?tenant=demo".to_owned(),
            redirect_uri: "http://127.0.0.1:0/browser/callback?realm=rustman".to_owned(),
            pkce,
            authorization_params: vec![("prompt".to_owned(), "select account".to_owned())],
        },
        ..config(token_url, ClientAuth::None)
    }
}

fn http_response(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn form(wire: &str) -> HashMap<String, String> {
    let (_, body) = wire.split_once("\r\n\r\n").unwrap();
    form_urlencoded::parse(body.as_bytes())
        .into_owned()
        .collect()
}

#[tokio::test]
async fn authorization_code_binds_callback_and_checks_state_before_exchange() {
    let (url, token_server) = serve_once(http_response(
        "200 OK",
        r#"{"access_token":"access-from-provider","token_type":"Bearer","refresh_token":"refresh-from-provider","expires_in":120}"#,
    ));
    let config = browser_config(&format!("{url}/token"), Pkce::default());
    let policy = NetworkPolicy::default();
    let cancel = CancellationToken::new();
    let flow = begin_authorization(&config, &policy, &cancel)
        .await
        .unwrap();
    let query: HashMap<_, _> = flow
        .authorization_url()
        .query_pairs()
        .into_owned()
        .collect();
    assert_eq!(query["response_type"], "code");
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["client_id"], "test:client");
    assert_eq!(query["scope"], "read write");
    assert_eq!(query["audience"], "https://api.example.test");
    assert_eq!(query["tenant"], "demo");
    assert_eq!(query["prompt"], "select account");
    assert_eq!(query["state"].len(), 43);
    assert!(!format!("{flow:?}").contains(&query["state"]));

    let mut good = Url::parse(&query["redirect_uri"]).unwrap();
    assert_eq!(good.path(), "/browser/callback");
    assert_ne!(good.port(), Some(0));
    good.query_pairs_mut()
        .append_pair("state", &query["state"])
        .append_pair("code", "matched+code");
    let mut bad_state = good.clone();
    bad_state.query_pairs_mut().clear().extend_pairs([
        ("realm", "rustman"),
        ("state", "wrong"),
        ("code", "different"),
    ]);
    let mut bad_path = good.clone();
    bad_path.set_path("/wrong");
    let mut duplicate = good.clone();
    duplicate
        .query_pairs_mut()
        .append_pair("state", &query["state"]);
    let mut bad_query = good.clone();
    bad_query.query_pairs_mut().append_pair("realm", "other");
    let callback_client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send_callbacks = async {
        for wrong in [bad_state, bad_path, duplicate, bad_query] {
            let response = callback_client.get(wrong).send().await.unwrap();
            assert_eq!(response.status(), 400);
            assert!(!response.text().await.unwrap().contains(&query["state"]));
        }
        let response = callback_client.get(good.clone()).send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert!(!response.text().await.unwrap().contains("matched+code"));
    };
    let (token, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(flow.complete(None, &cancel), send_callbacks)
    })
    .await
    .unwrap();
    let token = token.unwrap();
    assert_eq!(token.access_token(), "access-from-provider");
    assert_eq!(token.refresh_token(), Some("refresh-from-provider"));
    assert!(!token.is_expired_at(token.issued_at()));
    assert!(token.is_expired_at(token.expires_at().unwrap()));
    assert!(!format!("{token:?}").contains("-from-provider"));

    let wire = token_server.join().unwrap();
    assert!(wire.starts_with("POST /token "));
    let form = form(&wire);
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["redirect_uri"], query["redirect_uri"]);
    assert_eq!(form["code"], "matched+code");
    assert_eq!(form["client_id"], "test:client");
    assert_eq!(form["code_verifier"].len(), 43);
    assert_eq!(
        URL_SAFE_NO_PAD.encode(Sha256::digest(form["code_verifier"].as_bytes())),
        query["code_challenge"]
    );
    assert!(callback_client.get(good).send().await.is_err());
}

#[tokio::test]
async fn plain_authorization_code_reports_callback_denial_without_provider_text() {
    let config = browser_config("http://127.0.0.1/token", Pkce::Disabled);
    let cancel = CancellationToken::new();
    let flow = begin_authorization(&config, &NetworkPolicy::default(), &cancel)
        .await
        .unwrap();
    let query: HashMap<_, _> = flow
        .authorization_url()
        .query_pairs()
        .into_owned()
        .collect();
    assert!(!query.contains_key("code_challenge"));
    assert!(!query.contains_key("code_challenge_method"));
    let mut callback = Url::parse(&query["redirect_uri"]).unwrap();
    callback
        .query_pairs_mut()
        .append_pair("state", &query["state"])
        .append_pair("error", "access_denied")
        .append_pair("error_description", "private provider diagnostic");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let (result, response) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(flow.complete(None, &cancel), client.get(callback).send())
    })
    .await
    .unwrap();
    assert_eq!(response.unwrap().status(), 200);
    assert_eq!(
        result.unwrap_err(),
        OAuthError::AuthorizationRejected(OAuthRejection::AccessDenied)
    );
}

#[tokio::test]
async fn cancelled_flow_releases_its_listener_and_preserves_configured_port_and_path() {
    let mut config = browser_config("http://127.0.0.1/token", Pkce::default());
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = socket.local_addr().unwrap();
    let fixed_redirect = format!("http://{address}/browser/callback");
    if let OAuthGrant::AuthorizationCode { redirect_uri, .. } = &mut config.grant {
        *redirect_uri = fixed_redirect.clone();
    }
    let cancel = CancellationToken::new();
    let policy = NetworkPolicy::default();
    assert_eq!(
        begin_authorization(&config, &policy, &cancel)
            .await
            .unwrap_err(),
        OAuthError::CallbackBindFailed
    );
    drop(socket);
    let flow = begin_authorization(&config, &policy, &cancel)
        .await
        .unwrap();
    assert!(
        flow.authorization_url()
            .query_pairs()
            .any(|(key, value)| key == "redirect_uri" && value == fixed_redirect)
    );
    cancel.cancel();
    assert_eq!(
        flow.complete(None, &cancel).await.unwrap_err(),
        OAuthError::Cancelled
    );
    assert!(std::net::TcpListener::bind(address).is_ok());
}

#[tokio::test]
async fn client_credentials_authenticates_with_form_or_oauth_basic() {
    for method in [ClientAuth::Form, ClientAuth::Basic] {
        let (url, server) = serve_once(http_response(
            "200 OK",
            r#"{"access_token":"access","token_type":"bearer","expires_in":0,"scope":"read"}"#,
        ));
        let tokens = client_credentials(
            &config(&url, method),
            &NetworkPolicy::default(),
            Some("secret +:"),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        let wire = server.join().unwrap();
        let form = form(&wire);
        assert_eq!(form["grant_type"], "client_credentials");
        assert_eq!(form["scope"], "read write");
        assert_eq!(form["audience"], "https://api.example.test");
        match method {
            ClientAuth::Basic => {
                let credential = wire
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        if name.eq_ignore_ascii_case("authorization") {
                            return value.trim().strip_prefix("Basic ");
                        }
                        None
                    })
                    .unwrap();
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(credential)
                    .unwrap();
                assert_eq!(decoded, b"test%3Aclient:secret+%2B%3A");
                assert!(!form.contains_key("client_id"));
                assert!(!form.contains_key("client_secret"));
            }
            ClientAuth::Form => {
                assert_eq!(form["client_id"], "test:client");
                assert_eq!(form["client_secret"], "secret +:");
                assert!(!wire.to_ascii_lowercase().contains("authorization:"));
            }
            ClientAuth::None => unreachable!(),
        }
        assert_eq!(tokens.access_token(), "access");
        assert_eq!(tokens.scope(), Some("read"));
        assert!(tokens.is_expired_at(SystemTime::now()));
    }
}

#[tokio::test]
async fn refresh_rotates_or_retains_tokens_and_reports_expired_refresh() {
    let original = "current-refresh-token";
    let policy = NetworkPolicy::default();
    let cancel = CancellationToken::new();
    for (body, expected) in [
        (
            r#"{"access_token":"new-access","token_type":"Bearer","refresh_token":"rotated"}"#,
            "rotated",
        ),
        (
            r#"{"access_token":"new-access","token_type":"Bearer"}"#,
            original,
        ),
    ] {
        let (url, server) = serve_once(http_response("200 OK", body));
        let config = browser_config(&url, Pkce::default());
        let tokens = refresh(&config, &policy, None, original, &cancel)
            .await
            .unwrap();
        assert_eq!(tokens.refresh_token(), Some(expected));
        assert_eq!(tokens.access_token(), "new-access");
        assert_eq!(tokens.expires_at(), None);
        let form = form(&server.join().unwrap());
        assert_eq!(form["grant_type"], "refresh_token");
        assert_eq!(form["refresh_token"], original);
        assert_eq!(form["client_id"], "test:client");
        assert!(!form.contains_key("scope"));
    }
    let (url, server) = serve_once(http_response(
        "400 Bad Request",
        r#"{"error":"invalid_grant","error_description":"expired current-refresh-token","error_uri":"https://example.test/private"}"#,
    ));
    let error = refresh(
        &browser_config(&url, Pkce::default()),
        &policy,
        None,
        original,
        &cancel,
    )
    .await
    .unwrap_err();
    server.join().unwrap();
    assert_eq!(error, OAuthError::InvalidRefreshToken);
    assert!(!error.to_string().contains(original));
}

#[tokio::test]
async fn token_errors_are_typed_and_do_not_expose_provider_text_or_urls() {
    let (url, server) = serve_once(http_response(
        "401 Unauthorized",
        r#"{"error":"invalid_client","error_description":"private diagnostic from provider"}"#,
    ));
    let error = client_credentials(
        &config(&format!("{url}/private-token-path"), ClientAuth::Basic),
        &NetworkPolicy::default(),
        Some("private client secret"),
        &CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error,
        OAuthError::TokenRejected {
            status: 401,
            reason: OAuthRejection::InvalidClient
        }
    );
    for sensitive in [
        "private-token-path",
        "private diagnostic",
        "private client secret",
    ] {
        assert!(!format!("{error} {error:?}").contains(sensitive));
    }
    server.join().unwrap();
}

#[tokio::test]
async fn token_endpoint_never_follows_redirects_or_accepts_large_responses() {
    for (response, expected) in [
        (
            b"HTTP/1.1 307 Temporary Redirect\r\nLocation: http://127.0.0.1:1/private\r\nContent-Length: 0\r\n\r\n".to_vec(),
            OAuthError::TokenRedirect,
        ),
        (
            format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10001\r\n{}\r\n0\r\n\r\n", "a".repeat(65_537)).into_bytes(),
            OAuthError::TokenResponseTooLarge,
        ),
    ] {
        let (url, server) = serve_once(response);
        let result = client_credentials(
            &config(&url, ClientAuth::Form),
            &NetworkPolicy::default(),
            Some("client-secret"),
            &CancellationToken::new(),
        )
        .await;
        assert_eq!(result.unwrap_err(), expected);
        server.join().unwrap();
    }
}

#[tokio::test]
async fn endpoint_policy_rejects_insecure_or_denied_hosts() {
    let policy = NetworkPolicy {
        allow_private: false,
        ..NetworkPolicy::default()
    };
    let cancel = CancellationToken::new();
    for (url, expected) in [
        ("http://localhost/token", OAuthError::InvalidTokenUrl),
        ("http://example.test/token", OAuthError::InvalidTokenUrl),
        (
            "https://user:secret@example.test/token",
            OAuthError::InvalidTokenUrl,
        ),
        (
            "https://169.254.169.254/token",
            OAuthError::TokenEndpointBlocked,
        ),
        ("https://[::1]/token", OAuthError::TokenEndpointBlocked),
        ("http://127.0.0.1/token", OAuthError::TokenEndpointBlocked),
    ] {
        let result = client_credentials(
            &config(url, ClientAuth::Form),
            &policy,
            Some("secret"),
            &cancel,
        )
        .await;
        assert_eq!(result.unwrap_err(), expected);
    }

    let config = browser_config("https://example.test/token", Pkce::default());
    assert_eq!(
        begin_authorization(&config, &policy, &cancel)
            .await
            .unwrap_err(),
        OAuthError::AuthorizationEndpointBlocked
    );
}

#[tokio::test]
async fn config_enables_pkce_by_default_and_rejects_security_parameter_overrides() {
    let mut config: OAuthConfig = serde_json::from_str(
        r#"{
        "grant": {
            "type": "authorization_code",
            "authorization_url": "http://127.0.0.1/authorize",
            "redirect_uri": "http://127.0.0.1:0/callback"
        },
        "token_url": "http://127.0.0.1/token",
        "client_id": "test-client"
    }"#,
    )
    .unwrap();
    let OAuthGrant::AuthorizationCode {
        pkce,
        authorization_params,
        ..
    } = &mut config.grant
    else {
        panic!("Expected authorization code grant");
    };
    assert_eq!(*pkce, Pkce::S256);
    authorization_params.push(("state".to_owned(), "attacker override".to_owned()));
    assert_eq!(
        begin_authorization(
            &config,
            &NetworkPolicy::default(),
            &CancellationToken::new()
        )
        .await
        .unwrap_err(),
        OAuthError::InvalidAuthorizationParameter
    );
}
