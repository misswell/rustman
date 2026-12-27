//! A running endpoint owns an immutable, pre-validated snapshot. No per-hit
//! schema compilation, editor access, persistence or UI messages.
use super::shape;
use crate::state::workbench::{Design, models::*};
use axum::{
    Router,
    body::{Body, Bytes},
    extract::Request,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::any,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

struct ResponseSpec {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
    delay: u64,
}
struct Test {
    term: Condition,
    path: Vec<String>,
}
struct Branch {
    any: bool,
    tests: Vec<Test>,
    reply: Arc<ResponseSpec>,
}
pub struct Plan {
    branches: Vec<Branch>,
    default: ResponseSpec,
    body: bool,
    form: bool,
    query: bool,
}

fn response(reply: &Reply) -> Result<ResponseSpec, String> {
    let status = reply
        .code()
        .and_then(|n| StatusCode::from_u16(n).ok())
        .ok_or("HTTP 200–599")?;
    let delay = reply.delay_ms().ok_or("0–30000 ms")?;
    if reply.example.len() > TEXT_LIMIT {
        return Err("32 KiB".into());
    }
    let format = reply.model.format;
    let mime = match format {
        Format::Auto if serde_json::from_str::<Value>(&reply.example).is_ok() => "application/json",
        Format::Json => "application/json",
        Format::Xml => "application/xml",
        Format::Html => "text/html; charset=utf-8",
        Format::Binary => "application/octet-stream",
        _ => "text/plain; charset=utf-8",
    };
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; sandbox"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    for h in reply
        .model
        .params
        .iter()
        .filter(|p| p.source == Source::Header)
    {
        if h.example.is_empty() && !h.required {
            continue;
        }
        let name = HeaderName::from_bytes(h.key.trim().as_bytes()).map_err(|_| "Header · name")?;
        if matches!(
            name.as_str(),
            "connection"
                | "content-length"
                | "transfer-encoding"
                | "content-encoding"
                | "upgrade"
                | "trailer"
                | "cache-control"
                | "content-security-policy"
                | "x-content-type-options"
        ) {
            return Err(format!("Header · {name}"));
        }
        if h.example.is_empty() || !shape::scalar(&h.example, h.kind) {
            return Err(format!("Header · {name}"));
        }
        let value = HeaderValue::from_str(&h.example).map_err(|_| format!("Header · {name}"))?;
        if name == header::SET_COOKIE {
            headers.append(name, value);
        } else {
            headers.insert(name, value);
        }
    }
    let body = if matches!(status.as_u16(), 204 | 205 | 304) {
        if !reply.example.is_empty() {
            return Err(format!("HTTP {status} · body must be empty / 正文应留空"));
        }
        Bytes::new()
    } else if format == Format::Binary {
        STANDARD
            .decode(reply.example.trim())
            .map_err(|_| "Base64")?
            .into()
    } else {
        // An intentionally malformed fixture can be used to exercise validation.
        Bytes::copy_from_slice(reply.example.as_bytes())
    };
    Ok(ResponseSpec {
        status,
        delay,
        body,
        headers,
    })
}
impl Plan {
    pub fn compile(d: &Design) -> Result<Self, String> {
        let mut p = Self {
            branches: Vec::new(),
            default: response(&d.fallback)?,
            body: false,
            form: false,
            query: false,
        };
        if d.rules.len() > MAX_RULES {
            return Err("32 rules".into());
        }
        let mut compiled = std::collections::HashMap::<_, Arc<ResponseSpec>>::new();
        for (i, r) in d.rules.iter().enumerate().filter(|(_, r)| r.enabled) {
            let prefix = format!("Mock #{}", i + 1);
            let target = d
                .reply(&r.target)
                .filter(|_| !r.target.is_empty())
                .ok_or_else(|| format!("{prefix} · response / 请选择响应"))?;
            // Multiple rules often serve the same response body and headers.
            let reply = match compiled.entry(&r.target) {
                std::collections::hash_map::Entry::Occupied(e) => e.get().clone(),
                std::collections::hash_map::Entry::Vacant(e) => e
                    .insert(Arc::new(
                        response(target).map_err(|e| format!("{prefix} · {e}"))?,
                    ))
                    .clone(),
            };
            if r.terms.is_empty() || r.terms.len() > MAX_TERMS {
                return Err(format!("{prefix} · 1–8 conditions / 条件"));
            }
            let mut tests = Vec::new();
            for (j, c) in r.terms.iter().enumerate() {
                let err = || format!("{prefix} · condition / 条件 {}", j + 1);
                if (c.source != Source::Method && c.key.trim().is_empty())
                    || (c.source == Source::Path && c.key != "$" && c.key.parse::<usize>().is_err())
                    || (c.op.numeric() && !shape::scalar(&c.value, Kind::Number))
                {
                    return Err(err());
                }
                if c.source == Source::Header && HeaderName::from_bytes(c.key.as_bytes()).is_err() {
                    return Err(err());
                }
                let path = if c.source == Source::Body {
                    shape::tokens(&c.key).map_err(|_| err())?
                } else {
                    vec![]
                };
                p.body |= c.source == Source::Body;
                p.form |= c.source == Source::Form;
                p.query |= c.source == Source::Query;
                tests.push(Test {
                    term: c.clone(),
                    path,
                });
            }
            p.branches.push(Branch {
                any: r.any,
                tests,
                reply,
            });
        }
        Ok(p)
    }
}
impl Test {
    fn matches(&self, s: Option<&str>) -> bool {
        let Some(s) = s else {
            return self.term.op == Op::Missing;
        };
        let expected = &self.term.value;
        match self.term.op {
            Op::Eq => {
                if self.term.source == Source::Method {
                    s.eq_ignore_ascii_case(expected)
                } else {
                    s == expected
                }
            }
            Op::Ne => {
                if self.term.source == Source::Method {
                    !s.eq_ignore_ascii_case(expected)
                } else {
                    s != expected
                }
            }
            Op::Present => true,
            Op::Missing => false,
            Op::Contains => s.contains(expected),
            Op::Starts => s.starts_with(expected),
            Op::Ends => s.ends_with(expected),
            op => {
                let (Ok(x), Ok(y)) = (s.parse::<f64>(), expected.parse::<f64>()) else {
                    return false;
                };
                x.is_finite()
                    && match op {
                        Op::Gt => x > y,
                        Op::Ge => x >= y,
                        Op::Lt => x < y,
                        Op::Le => x <= y,
                        _ => false,
                    }
            }
        }
    }
    fn json(&self, v: &Value, path: &[String]) -> bool {
        if let Some((key, rest)) = path.split_first() {
            if key == "*" {
                return v
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| self.json(v, rest)));
            }
            return shape::child(v, key).map_or_else(|| self.matches(None), |v| self.json(v, rest));
        }
        if self.term.op.unary() {
            return self.matches(Some(""));
        }
        if let Some(s) = v.as_str() {
            self.matches(Some(s))
        } else {
            self.matches(Some(&v.to_string()))
        }
    }
}

fn pairs(bytes: &[u8]) -> Vec<(String, String)> {
    form_urlencoded::parse(bytes)
        .into_owned()
        .take(512)
        .collect()
}
impl Plan {
    async fn handle(&self, req: Request, route: &str) -> Response {
        let (parts, body) = req.into_parts();
        let suffix = parts.uri.path().strip_prefix(route).unwrap_or_default();
        let query = if self.query {
            pairs(parts.uri.query().unwrap_or_default().as_bytes())
        } else {
            vec![]
        };
        let bytes = if self.body || self.form {
            match tokio::time::timeout(
                Duration::from_secs(3),
                axum::body::to_bytes(body, 256 * 1024),
            )
            .await
            {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(_)) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
                Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
            }
        } else {
            Bytes::new()
        };
        let form_type = parts
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(';').next().is_some_and(|mime| {
                    mime.trim()
                        .eq_ignore_ascii_case("application/x-www-form-urlencoded")
                })
            });
        let form = if self.form && form_type {
            pairs(&bytes)
        } else {
            vec![]
        };
        let json: Option<Value> = if self.body && !form_type {
            serde_json::from_slice(&bytes).ok()
        } else {
            None
        };
        let test = |t: &Test| {
            let key = t.term.key.as_str();
            let value = match t.term.source {
                Source::Method => Some(parts.method.as_str()),
                Source::Path => {
                    let value = if key == "$" {
                        Some(suffix)
                    } else {
                        key.parse::<usize>()
                            .ok()
                            .and_then(|n| suffix.strip_prefix('/')?.split('/').nth(n))
                    };
                    return t.matches(
                        value
                            .map(|s| percent_encoding::percent_decode_str(s).decode_utf8_lossy())
                            .as_deref(),
                    );
                }
                Source::Header => parts.headers.get(key).and_then(|v| v.to_str().ok()),
                Source::Cookie => parts
                    .headers
                    .get_all(header::COOKIE)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .flat_map(|s| s.split(';'))
                    .filter_map(|s| s.trim().split_once('='))
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| v),
                Source::Body => {
                    return json
                        .as_ref()
                        .map_or_else(|| t.matches(None), |v| t.json(v, &t.path));
                }
                src => {
                    let pairs = if src == Source::Form { &form } else { &query };
                    let mut found = false;
                    for (k, v) in pairs {
                        if k == key {
                            found = true;
                            if t.matches(Some(v)) {
                                return true;
                            }
                        }
                    }
                    return !found && t.matches(None);
                }
            };
            t.matches(value)
        };
        let response = self
            .branches
            .iter()
            .find(|r| {
                if r.any {
                    r.tests.iter().any(test)
                } else {
                    r.tests.iter().all(test)
                }
            })
            .map_or(&self.default, |b| &b.reply);
        if response.delay != 0 {
            tokio::time::sleep(Duration::from_millis(response.delay)).await;
        }
        (
            response.status,
            response.headers.clone(),
            Body::from(response.body.clone()),
        )
            .into_response()
    }
    pub fn router(self, route: String, cancel: tokio_util::sync::CancellationToken) -> Router {
        let plan = Arc::new(self);
        let base = route.clone();
        let slots = Arc::new(tokio::sync::Semaphore::new(32));
        let handler = any(move |req: Request| {
            let plan = plan.clone();
            let route = base.clone();
            let cancel = cancel.clone();
            let slot = slots.clone().try_acquire_owned();
            async move {
                let Ok(_permit) = slot else {
                    return StatusCode::TOO_MANY_REQUESTS.into_response();
                };
                tokio::select! {
                    _=cancel.cancelled()=>StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    res=plan.handle(req,&route)=>res
                }
            }
        });
        Router::new()
            .route(&route, handler.clone())
            .route(&format!("{route}/"), handler.clone())
            .route(&format!("{route}/{{*rest}}"), handler)
    }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "timing probe, run separately without concurrent builds"]
async fn bench_mock_plan() {
    use std::time::Instant;
    let mut d = Design::default();
    d.replies.push(Reply {
        id: "id".into(),
        status: "201".into(),
        example: "ok".into(),
        ..Default::default()
    });
    for i in 0..MAX_RULES {
        let mut terms = vec![
            Condition {
                source: Source::Query,
                key: "order".into(),
                value: "1".into(),
                ..Default::default()
            };
            MAX_TERMS - 1
        ];
        terms.push(Condition {
            source: Source::Body,
            key: "items[0].id".into(),
            value: i.to_string(),
            ..Default::default()
        });
        d.rules.push(Rule {
            target: "id".into(),
            enabled: true,
            terms,
            ..Default::default()
        });
    }
    for count in [MAX_RULES, 0] {
        d.rules.truncate(count);
        let plan = Plan::compile(&d).unwrap();
        let mut times = Vec::new();
        for _ in 0..2000 {
            let req = Request::builder()
                .uri("/demo?order=1")
                .body(Body::from(r#"{"items":[{"id":31}]}"#))
                .unwrap();
            let start = Instant::now();
            let r = plan.handle(req, "/demo").await;
            times.push(start.elapsed());
            assert_eq!(r.status().as_u16(), if count == 0 { 200 } else { 201 });
        }
        times.sort_unstable();
        eprintln!(
            "Mock rules {count} · 2000 samples · median {:?} · p95 {:?}",
            times[1000], times[1900]
        );
    }
}
