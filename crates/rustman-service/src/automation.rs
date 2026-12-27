//! Local visual checks and isolated, serial scenario bindings.
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use rustman_core::{domain::response::HttpResponse, script::TestResult, variables::Variables};
use serde::{Deserialize, Serialize};
use serde_json::Value as V;

const DEPTH: usize = 24;
const MAX_BODY: usize = 512 * 1024;
pub const MAX_CHECKS: usize = 32;
pub const MAX_STEPS: usize = 128;

// Support JSON pointers (including escaped keys), $.items[].id and indexed paths.
pub fn tokens(path: &str) -> Result<Vec<String>, String> {
    let path = path.trim();
    if path.is_empty() || path.len() > 256 {
        return Err("JSON · path".into());
    }
    if path == "$" {
        return Ok(Vec::new());
    }
    let path = path.strip_prefix('$').unwrap_or(path);
    let keys: Vec<String> = if let Some(pointer) = path.strip_prefix('/') {
        pointer
            .split('/')
            .map(|s| s.replace("~1", "/").replace("~0", "~"))
            .collect()
    } else {
        path.trim_start_matches('.')
            .replace("[]", ".*")
            .replace('[', ".")
            .replace(']', "")
            .trim_start_matches('.')
            .split('.')
            .map(str::to_owned)
            .collect()
    };
    if keys.len() > DEPTH || keys.iter().any(String::is_empty) {
        return Err("JSON · path".into());
    }
    Ok(keys)
}
pub fn child<'a>(v: &'a V, key: &str) -> Option<&'a V> {
    match v {
        V::Array(a) => a.get(key.parse::<usize>().ok()?),
        V::Object(o) => o.get(key),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Target {
    #[default]
    Status,
    Duration,
    Bytes,
    Header,
    Cookie,
    Body,
    Json,
}
impl Target {
    pub fn keyed(self) -> bool {
        matches!(self, Self::Header | Self::Json | Self::Cookie)
    }
    fn label(self) -> &'static str {
        match self {
            Self::Status => "HTTP",
            Self::Duration => "Duration (ms)",
            Self::Bytes => "Size (B)",
            Self::Header => "Header",
            Self::Cookie => "Cookie",
            Self::Body => "Body",
            Self::Json => "JSON",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Compare {
    #[default]
    Eq,
    Ne,
    Contains,
    NotContains,
    Starts,
    Ends,
    Present,
    Missing,
    Gt,
    Ge,
    Lt,
    Le,
    Type,
    Extract,
}
impl Compare {
    pub fn unary(self) -> bool {
        matches!(self, Self::Present | Self::Missing)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Eq => "=",
            Self::Ne => "≠",
            Self::Contains => "contains",
            Self::NotContains => "excludes",
            Self::Starts => "starts with",
            Self::Ends => "ends with",
            Self::Present => "exists",
            Self::Missing => "missing",
            Self::Gt => ">",
            Self::Ge => "≥",
            Self::Lt => "<",
            Self::Le => "≤",
            Self::Type => "type",
            Self::Extract => "→",
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Check {
    pub enabled: bool,
    pub target: Target,
    pub key: String,
    pub op: Compare,
    pub expected: String,
}
impl Default for Check {
    fn default() -> Self {
        Self {
            enabled: true,
            target: Target::Status,
            key: String::new(),
            op: Compare::Eq,
            expected: "200".into(),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Step {
    pub request_id: String,
    pub name: String,
    pub enabled: bool,
    pub delay_ms: String,
    pub repeat: String,
    pub guard: String,
    pub predicate: Compare,
    pub operand: String,
    pub checks: Vec<Check>,
}
impl Default for Step {
    fn default() -> Self {
        Self {
            request_id: String::new(),
            name: String::new(),
            enabled: true,
            delay_ms: String::new(),
            repeat: "1".into(),
            guard: String::new(),
            predicate: Compare::Eq,
            operand: String::new(),
            checks: Vec::new(),
        }
    }
}
impl Step {
    pub(crate) fn delay(&self) -> Option<u64> {
        if self.delay_ms.is_empty() {
            Some(0)
        } else {
            self.delay_ms.parse().ok().filter(|ms| *ms <= 60_000)
        }
    }
}

fn key_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}

impl Check {
    fn valid(&self) -> bool {
        if self.key.len() > 256
            || self.expected.len() > 1024
            || (self.target.keyed() && self.key.trim().is_empty())
        {
            return false;
        }
        if self.target == Target::Json && tokens(&self.key).is_err() {
            return false;
        }
        match self.op {
            Compare::Extract => key_ok(&self.expected),
            Compare::Gt | Compare::Ge | Compare::Lt | Compare::Le => {
                self.expected.parse::<f64>().is_ok_and(f64::is_finite)
                    || reference(&self.expected).is_some()
            }
            Compare::Type => matches!(
                self.expected.as_str(),
                "string" | "integer" | "number" | "boolean" | "null" | "object" | "array"
            ),
            _ => true,
        }
    }
    fn describe(&self) -> String {
        let key = if self.target.keyed() {
            self.key.as_str()
        } else {
            ""
        };
        // Expected values can be tokens. Report field names and safe numeric thresholds only.
        let arg = if self.op == Compare::Extract
            || self.op == Compare::Type
            || matches!(
                self.target,
                Target::Status | Target::Duration | Target::Bytes
            ) && self.expected.parse::<u64>().is_ok()
        {
            &self.expected
        } else {
            ""
        };
        format!(
            "{}{}{key} {} {arg}",
            self.target.label(),
            if key.is_empty() { "" } else { " " },
            self.op.label()
        )
        .trim_end()
        .to_owned()
    }
}

fn reference(s: &str) -> Option<&str> {
    s.strip_prefix("{{")?
        .strip_suffix("}}")
        .map(str::trim)
        .filter(|s| key_ok(s))
}

fn compare(op: Compare, value: &str, expected: &str, kind: &str) -> bool {
    match op {
        Compare::Eq => value == expected,
        Compare::Ne => value != expected,
        Compare::Contains => value.contains(expected),
        Compare::NotContains => !value.contains(expected),
        Compare::Starts => value.starts_with(expected),
        Compare::Ends => value.ends_with(expected),
        Compare::Present | Compare::Extract => true,
        Compare::Missing => false,
        Compare::Type => kind == expected || (kind == "integer" && expected == "number"),
        _ => {
            let (Ok(a), Ok(b)) = (value.parse::<f64>(), expected.parse::<f64>()) else {
                return false;
            };
            a.is_finite()
                && b.is_finite()
                && match op {
                    Compare::Gt => a > b,
                    Compare::Ge => a >= b,
                    Compare::Lt => a < b,
                    Compare::Le => a <= b,
                    _ => false,
                }
        }
    }
}

struct ResponseView<'a> {
    response: &'a HttpResponse,
    json: Option<V>,
    complete: bool,
}
impl<'a> ResponseView<'a> {
    fn new(response: &'a HttpResponse, checks: &[Check]) -> Self {
        let complete = !response.body_stored
            && !response.is_binary
            && response.body_size <= MAX_BODY
            && response.body.len() <= MAX_BODY;
        let json = if complete && checks.iter().any(|c| c.enabled && c.target == Target::Json) {
            serde_json::from_str(&response.body).ok()
        } else {
            None
        };
        Self {
            response,
            json,
            complete,
        }
    }
    fn header(&self, key: &str) -> Option<&str> {
        self.response
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
    fn value(&self, c: &Check) -> Result<Option<(Cow<'_, str>, &'static str)>, &'static str> {
        let r = self.response;
        let pair = match c.target {
            Target::Status => (Cow::Owned(r.status.to_string()), "integer"),
            Target::Duration => (Cow::Owned(r.duration_ms.to_string()), "integer"),
            Target::Bytes => (Cow::Owned(r.body_size.to_string()), "integer"),
            Target::Header => return Ok(self.header(&c.key).map(|s| (Cow::Borrowed(s), "string"))),
            Target::Cookie => {
                return Ok(self
                    .header("set-cookie")
                    .and_then(|s| s.split(';').next()?.split_once('='))
                    .filter(|(k, _)| k.trim() == c.key)
                    .map(|(_, v)| (Cow::Borrowed(v), "string")));
            }
            Target::Body | Target::Json if !self.complete => {
                return Err("incomplete or binary body / 512 KiB");
            }
            Target::Body => (Cow::Borrowed(r.body.as_str()), "string"),
            Target::Json => {
                let mut v = self.json.as_ref().ok_or("invalid JSON")?;
                for key in tokens(&c.key).map_err(|_| "JSON path")? {
                    let Some(next) = child(v, &key) else {
                        return Ok(None);
                    };
                    v = next;
                }
                match v {
                    V::String(s) => (Cow::Borrowed(s.as_str()), "string"),
                    V::Object(_) => (Cow::Owned(v.to_string()), "object"),
                    V::Array(_) => (Cow::Owned(v.to_string()), "array"),
                    V::Number(n) => (
                        Cow::Owned(n.to_string()),
                        if n.is_u64() || n.is_i64() {
                            "integer"
                        } else {
                            "number"
                        },
                    ),
                    V::Bool(b) => (Cow::Owned(b.to_string()), "boolean"),
                    V::Null => (Cow::Borrowed("null"), "null"),
                }
            }
        };
        Ok(Some(pair))
    }
}

#[derive(Default)]
struct Bindings {
    values: HashMap<String, String>,
    blocked: bool,
}
impl Bindings {
    fn evaluate(&mut self, r: &HttpResponse, checks: &[Check]) -> Vec<TestResult> {
        let view = ResponseView::new(r, checks);
        checks
            .iter()
            .filter(|c| c.enabled)
            .take(MAX_CHECKS)
            .map(|c| {
                let mut name = c.describe();
                let result = if c.valid() {
                    self.check(&view, c)
                } else {
                    Err("invalid check")
                };
                if let Err(reason) = result {
                    name.push_str(" · ");
                    name.push_str(reason);
                }
                if c.op == Compare::Extract && result.is_err() {
                    self.blocked = true;
                }
                TestResult {
                    name,
                    passed: result.is_ok(),
                }
            })
            .collect()
    }
    fn check(&mut self, view: &ResponseView<'_>, c: &Check) -> Result<(), &'static str> {
        let Some((value, kind)) = view.value(c)? else {
            return if c.op == Compare::Missing {
                Ok(())
            } else {
                Err("missing")
            };
        };
        if c.op == Compare::Extract {
            if value.len() > 8192 || kind == "null" || value.is_empty() {
                return Err("empty or > 8 KiB");
            }
            if self.values.len() >= 128 && !self.values.contains_key(&c.expected) {
                return Err("128 variables");
            }
            self.values.insert(c.expected.clone(), value.into_owned());
            return Ok(());
        }
        let expected = if c.op.unary() {
            ""
        } else if let Some(k) = reference(&c.expected) {
            self.values.get(k).ok_or("unbound variable")?
        } else {
            &c.expected
        };
        if compare(c.op, &value, expected, kind) {
            Ok(())
        } else {
            Err("mismatch")
        }
    }
}

/// Evaluate checks for a manual send. Extracted values stay within this evaluation.
pub fn evaluate(response: &HttpResponse, checks: &[Check]) -> Vec<TestResult> {
    Bindings::default().evaluate(response, checks)
}

pub(crate) struct Execution {
    steps: Vec<Step>,
    // Repeat by index, never by cloning every check for every loop.
    order: Vec<usize>,
    bindings: Mutex<Bindings>,
}
impl Execution {
    pub(crate) fn new(steps: Vec<Step>) -> Result<Self, String> {
        if steps.is_empty() || steps.len() > MAX_STEPS {
            return Err("1–128 enabled steps / 请启用步骤".into());
        }
        let mut order = Vec::new();
        for (i, s) in steps.iter().enumerate() {
            let repeat = s
                .repeat
                .parse::<usize>()
                .ok()
                .filter(|n| (1..=1000).contains(n))
                .ok_or_else(|| format!("#{} · Repeat / 重复 1–1000", i + 1))?;
            if order.len() + repeat > 1000 {
                return Err("Maximum 1000 requests / 每次运行最多 1000 个请求".into());
            }
            order.extend(std::iter::repeat_n(i, repeat));
            if !s.guard.is_empty()
                && (!key_ok(&s.guard)
                    || !matches!(
                        s.predicate,
                        Compare::Eq
                            | Compare::Ne
                            | Compare::Present
                            | Compare::Missing
                            | Compare::Contains
                    ))
            {
                return Err(format!("#{} · Invalid condition / 请检查执行条件", i + 1));
            }
            if s.delay().is_none() {
                return Err(format!("#{} · 0–60000 ms", i + 1));
            }
            if s.checks.len() > MAX_CHECKS
                || s.checks.iter().any(|c| {
                    c.enabled
                        && (!c.valid()
                            || (c.target == Target::Json
                                && tokens(&c.key).is_ok_and(|p| p.iter().any(|k| k == "*"))))
                })
            {
                return Err(format!(
                    "#{} · invalid assertion or binding / 请检查断言与变量",
                    i + 1
                ));
            }
        }
        Ok(Self {
            steps,
            order,
            bindings: Mutex::default(),
        })
    }
    pub(crate) fn step(&self, sequence: usize) -> &Step {
        // Construction rejects empty steps, and the immutable plan is never resized.
        &self.steps[self.order[sequence % self.order.len()]]
    }
    pub(crate) fn ids(&self) -> Vec<String> {
        self.order
            .iter()
            .map(|i| self.steps[*i].request_id.clone())
            .collect()
    }
    pub(crate) fn should_run(
        &self,
        sequence: usize,
        row: Option<&HashMap<String, String>>,
    ) -> bool {
        let step = self.step(sequence);
        if step.guard.is_empty() {
            return true;
        }
        let vars = self.bindings.lock().unwrap_or_else(PoisonError::into_inner);
        let actual = vars
            .values
            .get(&step.guard)
            .or_else(|| row?.get(&step.guard));
        actual.map_or(step.predicate == Compare::Missing, |v| {
            compare(step.predicate, v, &step.operand, "string")
        })
    }
    pub(crate) fn reset(&self) {
        *self.bindings.lock().unwrap_or_else(PoisonError::into_inner) = Bindings::default();
    }
    pub(crate) fn prepare(&self, vars: &mut Variables) -> bool {
        let bindings = self.bindings.lock().unwrap_or_else(PoisonError::into_inner);
        for (k, v) in &bindings.values {
            vars.insert(k.clone(), v.clone(), true);
        }
        !bindings.blocked
    }
    pub(crate) fn block_if_capturing(&self, sequence: usize) {
        if self
            .step(sequence)
            .checks
            .iter()
            .any(|c| c.enabled && c.op == Compare::Extract)
        {
            self.bindings
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .blocked = true;
        }
    }
    pub(crate) fn evaluate(&self, sequence: usize, response: &HttpResponse) -> Vec<TestResult> {
        self.bindings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .evaluate(response, &self.step(sequence).checks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn check(target: Target, key: &str, op: Compare, expected: &str) -> Check {
        Check {
            target,
            key: key.into(),
            op,
            expected: expected.into(),
            enabled: true,
        }
    }
    fn sample() -> HttpResponse {
        HttpResponse {
            body: r#"{"data":[{"count":23,"value":null}]}"#.into(),
            status: 201,
            body_size: 36,
            duration_ms: 33,
            headers: [
                ("Set-Cookie".into(), "session=abc; Path=/".into()),
                ("Content-Type".into(), "application/json".into()),
            ]
            .into(),
            ..Default::default()
        }
    }
    #[test]
    #[ignore = "Local performance sample, excludes HTTP and renderer"]
    fn bench_scenario_checks() {
        let payload = sample();
        for n in [1, 8, 32] {
            let checks = vec![check(Target::Json, "$.data[0].count", Compare::Ge, "22"); n];
            let start = std::time::Instant::now();
            for _ in 0..2000 {
                std::hint::black_box(evaluate(&payload, &checks));
            }
            eprintln!(
                "SCENARIO {n} checks × 2000 responses · {:?}",
                start.elapsed()
            );
        }
    }
    #[test]
    fn fields_headers_cookies_and_comparisons() {
        use Compare::*;
        use Target::*;
        let checks = [
            check(Status, "", Eq, "201"),
            check(Duration, "", Le, "35"),
            check(Bytes, "", Ge, "30"),
            check(Header, "content-TYPE", Contains, "json"),
            check(Cookie, "session", Eq, "abc"),
            check(Body, "", NotContains, "wrong"),
            check(Json, "$.data[0].count", Type, "integer"),
            check(Json, "/data/0/value", Present, ""),
            check(Json, "$.data[1]", Missing, ""),
            check(Json, "$.data[0].count", Extract, "count"),
            check(Json, "$.data[0].count", Eq, "{{count}}"),
        ];
        assert!(evaluate(&sample(), &checks).iter().all(|c| c.passed));
        let mut sample = sample();
        sample.body_size = MAX_BODY + 1;
        assert!(!evaluate(&sample, &checks[8..])[0].passed);
        sample.body_size = 0;
        sample.body = "not json".into();
        assert!(!evaluate(&sample, &checks[8..])[0].passed);
    }
    #[test]
    fn captures_are_per_round_and_missing_inputs_fail_closed() {
        let step = Step {
            checks: vec![check(
                Target::Json,
                "$.data[0].count",
                Compare::Extract,
                "quantity",
            )],
            ..Default::default()
        };
        let exec = Execution::new(vec![step, Step::default()]).unwrap();
        let mut vars = Variables::default();
        assert!(exec.prepare(&mut vars));
        assert!(exec.evaluate(0, &sample())[0].passed);
        assert!(exec.prepare(&mut vars));
        assert!(vars.to_lines().contains("quantity"));
        let mut next = Variables::default();
        exec.reset();
        assert!(exec.prepare(&mut next));
        assert!(next.to_lines().is_empty());
        assert!(!exec.evaluate(2, &HttpResponse::default())[0].passed);
        assert!(!exec.prepare(&mut next));
        exec.reset();
        assert!(exec.prepare(&mut next));
    }
}
