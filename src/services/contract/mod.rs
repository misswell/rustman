//! HTTP models are local UI metadata. They do not change how the transport sends.
pub mod mock;
pub mod shape;
#[cfg(test)]
mod tests;

use crate::state::workbench::{self, Design, models::*};
use rustman_core::domain::{collection::SavedRequest, response::HttpResponse};
use rustman_core::script::TestResult;
use std::sync::Arc;

#[derive(Default)]
pub struct Payload {
    pub status: Option<u16>,
    pub values: Vec<(Source, String, String)>,
    pub body: String,
    pub binary: bool,
}
impl Payload {
    pub fn request(req: &SavedRequest) -> Self {
        let mut values = Vec::new();
        for (s, rows) in [
            (Source::Query, &req.params),
            (Source::Header, &req.headers),
            (Source::Cookie, &req.cookies),
        ] {
            values.extend(
                rows.iter()
                    .filter(|p| p.enabled && !p.key.is_empty())
                    .map(|p| (s, p.key.clone(), p.value.clone())),
            );
        }
        let raw = (req.auth_type == crate::domain::request::AuthType::Cookie)
            .then_some(req.cookie_string.as_str());
        for (key, value) in req
            .headers
            .iter()
            .filter(|p| p.enabled && p.key.eq_ignore_ascii_case("cookie"))
            .map(|p| p.value.as_str())
            .chain(raw)
            .flat_map(|line| line.split(';'))
            .filter_map(|c| c.trim().split_once('='))
        {
            values.push((Source::Cookie, key.trim().into(), value.trim().into()));
        }
        use crate::domain::request::BodyType;
        let form = matches!(req.body_type, BodyType::FormData | BodyType::UrlEncoded);
        if form {
            values.extend(
                req.form_data_fields
                    .iter()
                    .filter(|p| p.enabled && !p.key.is_empty())
                    .map(|p| (Source::Form, p.key.clone(), p.value.clone())),
            );
        }
        for (n, part) in workbench::path(&req.url).split('/').skip(1).enumerate() {
            let key = workbench::parameter(part).map_or_else(|| n.to_string(), str::to_owned);
            values.push((
                Source::Path,
                key,
                percent_encoding::percent_decode_str(part)
                    .decode_utf8_lossy()
                    .into_owned(),
            ));
        }
        Self {
            values,
            body: if form || req.body_type == BodyType::None {
                String::new()
            } else {
                req.body.clone()
            },
            binary: req.body_type == crate::domain::request::BodyType::Binary,
            status: None,
        }
    }
    pub fn response(resp: &HttpResponse) -> Result<Self, String> {
        if resp.body_stored || resp.body_size > shape::MAX_BODY || resp.body.len() > shape::MAX_BODY
        {
            return Err("Body · 512 KiB / incomplete".into());
        }
        Ok(Self {
            status: Some(resp.status),
            values: resp
                .headers
                .iter()
                .map(|(k, v)| (Source::Header, k.clone(), v.clone()))
                .collect(),
            binary: resp.is_binary,
            body: resp.body.clone(),
        })
    }
    pub fn check(&self, model: &Model) -> Result<(), String> {
        for f in model.params.iter().filter(|f| f.source != Source::Body) {
            let position = f.path_index.map(|n| n.to_string());
            let mut found = false;
            for (_, _, v) in self.values.iter().filter(|(s, k, _)| {
                *s == f.source
                    && if *s == Source::Header {
                        k.eq_ignore_ascii_case(&f.key)
                    } else {
                        k == &f.key || (*s == Source::Path && position.as_ref() == Some(k))
                    }
            }) {
                found = true;
                if !shape::scalar(v, f.kind) {
                    return Err(format!("{:?} · {} · {}", f.source, f.key, f.kind.name()));
                }
            }
            if f.required && !found {
                return Err(format!("{:?} · {} · required / 缺失", f.source, f.key));
            }
        }
        if model.format == Format::Binary {
            return self.binary.then_some(()).ok_or_else(|| "Binary".into());
        }
        shape::check(model, &self.body)
    }
    pub fn infer(&self, format: Format) -> Result<Vec<Field>, String> {
        let mut rows = if self.body.trim().is_empty() || self.binary {
            Vec::new()
        } else {
            shape::infer(&shape::parse(&self.body, format)?)?
        };
        let mut path_index = 0;
        for (s, k, _) in &self.values {
            let index = (*s == Source::Path).then(|| {
                path_index += 1;
                path_index - 1
            });
            if *s == Source::Path && k.parse::<usize>().is_ok() {
                continue;
            }
            if k.len() > 256 || k.is_empty() || rows.iter().any(|f| f.key == *k && f.source == *s) {
                continue;
            }
            if rows.len() >= MAX_ROWS {
                return Err("128 fields".into());
            }
            rows.push(Field {
                source: *s,
                key: k.clone(),
                path_index: index,
                ..Field::default()
            });
        }
        Ok(rows)
    }
}

fn check_response(d: &Design, resp: &HttpResponse) -> Result<(), String> {
    let payload = Payload::response(resp)?;
    let mut reason = format!("HTTP {} · no expectation / 无匹配响应", resp.status);
    // An empty fallback must not silently accept every 200 when a typed
    // success response has also been defined for that status.
    let typed = |r: &Reply| {
        r.model.format != Format::Auto
            || !r.model.params.is_empty()
            || !r.model.schema.trim().is_empty()
    };
    let matching = d.expectations().filter(|r| r.code() == Some(resp.status));
    let candidates: Vec<_> = matching.collect();
    let has_model = candidates.iter().any(|r| typed(r));
    for r in candidates.into_iter().filter(|r| !has_model || typed(r)) {
        match payload.check(&r.model) {
            Ok(()) => return Ok(()),
            Err(e) => reason = format!("{} · {e}", r.name),
        }
    }
    Err(reason)
}

// The unchecked path never parses or copies payloads. Limit copies before
// entering the blocking pool, including for paged and binary responses.
pub async fn checked(
    outcome: rustman_service::SendOutcome,
    design: Option<Arc<Design>>,
    english: bool,
) -> rustman_service::SendOutcome {
    let Some(d) = design.filter(|_| outcome.response.error.is_none()) else {
        return outcome;
    };
    let mut outcome = outcome;
    if !d.checks.is_empty() {
        let rules = Arc::clone(&d);
        let response = std::mem::take(&mut outcome.response);
        // The worker returns ownership. Even a multi-megabyte response is never cloned.
        let result = tokio::task::spawn_blocking(move || {
            let tests = rustman_service::automation::evaluate(&response, &rules.checks);
            (response, tests)
        })
        .await;
        match result {
            Ok((response, tests)) => {
                outcome.response = response;
                outcome.tests.extend(tests);
            }
            Err(_) => {
                outcome.response.error = Some("Assertion worker failed".into());
                return outcome;
            }
        }
    }
    if !d.check_on_send {
        return outcome;
    }
    let req = if outcome.request.body.len() <= shape::MAX_BODY {
        Some(Payload::request(&outcome.request))
    } else {
        None
    };
    let result = if outcome.response.body_stored
        || outcome.response.body_size > shape::MAX_BODY
        || outcome.response.body.len() > shape::MAX_BODY
    {
        None
    } else {
        Some(HttpResponse {
            status: outcome.response.status,
            headers: outcome.response.headers.clone(),
            body: outcome.response.body.clone(),
            is_binary: outcome.response.is_binary,
            ..Default::default()
        })
    };
    let limit = "512 KiB / incomplete".to_owned();
    let checks = tokio::task::spawn_blocking(move || {
        [
            req.ok_or_else(|| limit.clone())
                .and_then(|q| q.check(&d.request)),
            result.ok_or(limit).and_then(|r| check_response(&d, &r)),
        ]
    })
    .await
    .unwrap_or_else(|_| [Err("Model".into()), Err("Model".into())]);
    let labels = if english {
        ["Request model", "Response model"]
    } else {
        ["请求模型", "响应模型"]
    };
    outcome.tests.extend(
        labels
            .into_iter()
            .zip(checks)
            .map(|(label, check)| TestResult {
                passed: check.is_ok(),
                name: match check {
                    Ok(()) => label.into(),
                    Err(e) => format!("{label} · {}", rustman_core::text::head_capped(&e, 512)),
                },
            }),
    );
    outcome
}
