//! What a read returns when secrets aren't explicitly requested.

use rustman_core::domain::collection::SavedRequest;
use rustman_core::domain::environment::AppEnvironment;
use rustman_core::secrets::{is_credential_name, is_secret_value, redact_url};

/// Replaces a credential a caller isn't allowed to see.
const MASK: &str = "***";

fn mask(value: &mut String) {
    if is_secret_value(value) {
        MASK.clone_into(value);
    }
}

/// `request` as a tool may show it. With `include_secrets`, it is returned
/// unchanged; that flag is checked against the permission mode by the
/// caller.
pub fn request_for_output(request: &SavedRequest, include_secrets: bool) -> SavedRequest {
    if include_secrets {
        return request.clone();
    }
    let mut out = request.clone();
    for field in [
        &mut out.bearer_token,
        &mut out.basic_pass,
        &mut out.api_key_value,
        &mut out.jwt_secret,
        &mut out.cookie_string,
    ] {
        mask(field);
    }
    for header in &mut out.headers {
        if is_credential_name(&header.key) {
            mask(&mut header.value);
        }
    }
    for cookie in &mut out.cookies {
        mask(&mut cookie.value);
    }
    for param in &mut out.params {
        if is_credential_name(&param.key) {
            mask(&mut param.value);
        }
    }
    out.url = redact_url(&out.url);
    out
}

/// `environment` as a tool may show it. Variables whose name looks like a
/// credential are masked; names and order stay.
pub fn environment_for_output(env: &AppEnvironment, include_secrets: bool) -> AppEnvironment {
    if include_secrets {
        return env.clone();
    }
    let mut out = env.clone();
    for (name, value) in &mut out.variables {
        if is_credential_name(name) && is_secret_value(value) {
            MASK.clone_into(value);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use rustman_core::domain::request::{ApiKeyLocation, AuthType, BodyType, HttpMethod, KeyValue};

    use super::*;

    fn request() -> SavedRequest {
        let mut request = SavedRequest::new_in("c".into(), "r".into());
        request.method = HttpMethod::Post;
        request.url = "https://user:hunter2@api.test/x?api_key=abc".into();
        request.auth_type = AuthType::Bearer;
        request.bearer_token = "real-token".into();
        request.basic_pass = "hunter2".into();
        request.api_key_value = "k".into();
        request.api_key_location = ApiKeyLocation::Header;
        request.headers = vec![
            KeyValue {
                id: "h".into(),
                key: "Authorization".into(),
                value: "Bearer real-token".into(),
                enabled: true,
            },
            KeyValue {
                id: "h2".into(),
                key: "Accept".into(),
                value: "application/json".into(),
                enabled: true,
            },
        ];
        request.params = vec![KeyValue {
            id: "p".into(),
            key: "access_token".into(),
            value: "secret".into(),
            enabled: true,
        }];
        request.body_type = BodyType::Json;
        request
    }

    #[test]
    fn credentials_are_masked_and_ordinary_values_survive() {
        let shown = request_for_output(&request(), false);
        assert_eq!(shown.bearer_token, MASK);
        assert_eq!(shown.basic_pass, MASK);
        assert_eq!(shown.api_key_value, MASK);
        assert_eq!(shown.headers[0].value, MASK);
        assert_eq!(shown.headers[1].value, "application/json");
        assert_eq!(shown.params[0].value, MASK);
        assert!(!shown.url.contains("hunter2"));
    }

    #[test]
    fn placeholders_are_not_masked() {
        let mut request = request();
        request.bearer_token = "{{token}}".into();
        assert_eq!(
            request_for_output(&request, false).bearer_token,
            "{{token}}"
        );
    }

    #[test]
    fn include_secrets_returns_the_original() {
        let request = request();
        assert_eq!(
            request_for_output(&request, true).bearer_token,
            "real-token"
        );
    }

    #[test]
    fn environment_credentials_are_masked_by_name() {
        let env = AppEnvironment {
            id: "e".into(),
            name: "e".into(),
            variables: HashMap::from([
                ("API_TOKEN".into(), "abc".into()),
                ("BASE_URL".into(), "https://api.test".into()),
            ]),
            is_active: true,
        };
        let shown = environment_for_output(&env, false);
        assert_eq!(shown.variables["API_TOKEN"], MASK);
        assert_eq!(shown.variables["BASE_URL"], "https://api.test");
    }
}
