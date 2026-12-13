//! One variable context per send, shared by native scripts and request fields.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::domain::environment::AppEnvironment;
use crate::template::next_placeholder;

pub const MAX_DEPTH: usize = 32;
const MAX_EXPANSION: usize = 1_000_000;

/// Lowest precedence first. Request and iteration overrides stay out of the
/// environment's persisted values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Global,
    Collection,
    Environment,
    Iteration,
    Local,
    Request,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VariableIssue {
    Undefined { name: String },
    Cycle { chain: Vec<String> },
    TooDeep { name: String },
    ExpansionTooLarge,
}

impl fmt::Display for VariableIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Undefined { name } => write!(f, "undefined variable {name:?}"),
            Self::Cycle { chain } => write!(f, "variable cycle: {}", chain.join(" -> ")),
            Self::TooDeep { name } => write!(f, "variable {name:?} exceeds {MAX_DEPTH} references"),
            Self::ExpansionTooLarge => f.write_str("variable expansion exceeds 1 MB"),
        }
    }
}

/// The scopes known to Postman, including a typed value or a secret marker.
/// Values are kept verbatim until they are requested.
pub fn postman_collection_variables(metadata: &Value) -> Variables {
    let Some(rows) = metadata.get("variable").and_then(Value::as_array) else {
        return Variables::default();
    };
    let mut variables = Variables::default();
    for row in rows {
        let Some(key) = row
            .get("key")
            .or_else(|| row.get("id"))
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty())
        else {
            continue;
        };
        if row.get("disabled").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let value = match row.get("value") {
            Some(Value::String(value)) => value.clone(),
            Some(value) => value.to_string(),
            None => String::new(),
        };
        variables.insert(
            key.to_owned(),
            value,
            row.get("type").and_then(Value::as_str) == Some("secret"),
        );
    }
    variables
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Variables {
    values: BTreeMap<String, String>,
    secrets: BTreeSet<String>,
}

impl Variables {
    /// Reads `key=value` lines. Prefixing a line with `secret:` marks it for
    /// masking. Blank lines and `#` comments are ignored.
    pub fn parse_lines(text: &str) -> (Self, Vec<String>) {
        let mut variables = Self::default();
        let mut errors = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (secret, row) = line
                .strip_prefix("secret:")
                .map_or((false, line), |row| (true, row.trim_start()));
            let Some((name, value)) = row.split_once('=') else {
                errors.push(format!("line {} needs key=value", index + 1));
                continue;
            };
            let name = name.trim();
            if name.is_empty() || name.starts_with('$') || name.contains(['{', '}']) {
                errors.push(format!("line {} has an invalid variable name", index + 1));
                continue;
            }
            variables.insert(name.to_owned(), value.trim_start().to_owned(), secret);
        }
        (variables, errors)
    }

    pub fn from_pairs(pairs: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut variables = Self::default();
        for (name, value) in pairs {
            variables.insert(name, value, false);
        }
        variables
    }

    pub fn insert(&mut self, name: String, value: String, secret: bool) {
        self.values.insert(name.clone(), value);
        if secret {
            self.secrets.insert(name);
        } else {
            self.secrets.remove(&name);
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.values.remove(name);
        self.secrets.remove(name);
    }

    pub fn to_lines(&self) -> String {
        self.iter()
            .map(|(name, value, secret)| {
                format!("{}{name}={value}", if secret { "secret:" } else { "" })
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn from_postman(
        metadata: Option<&crate::domain::collection::PostmanCollectionMetadata>,
    ) -> Self {
        let value = metadata.map_or_else(
            || Value::Object(Map::new()),
            |metadata| Value::Object(metadata.document.clone()),
        );
        postman_collection_variables(&value)
    }

    pub fn secrets(&self) -> &BTreeSet<String> {
        &self.secrets
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str, bool)> {
        self.values
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str(), self.secrets.contains(name)))
    }
}

#[derive(Clone, Default)]
struct Expansion {
    text: String,
    sensitive: bool,
    depth: usize,
}

/// A send owns all six scopes. Only references reached from an enabled
/// request field can block transport. Script snapshots are read-only views.
pub struct VariableContext<'a> {
    scopes: BTreeMap<Scope, Variables>,
    cache: HashMap<String, Expansion>,
    secrets: BTreeSet<String>,
    now: Box<dyn Fn() -> i64 + Send + 'a>,
    random: Box<dyn FnMut() -> u64 + Send + 'a>,
}

pub type Resolver<'a> = VariableContext<'a>;

impl<'a> VariableContext<'a> {
    pub fn new(
        environment: Option<&AppEnvironment>,
        collection: Option<&crate::domain::collection::Collection>,
        globals: &Variables,
    ) -> Self {
        let mut resolver = Self {
            scopes: BTreeMap::new(),
            cache: HashMap::new(),
            secrets: BTreeSet::new(),
            now: Box::new(crate::time::now_millis),
            random: Box::new(random_u64),
        };
        resolver.scopes.insert(Scope::Global, globals.clone());
        if let Some(collection) = collection {
            resolver.scopes.insert(
                Scope::Collection,
                Variables::from_postman(collection.postman.as_deref()),
            );
        }
        resolver.set_environment(environment);
        resolver
    }

    #[cfg(test)]
    fn with_test_runtime(mut self, now: i64, random: impl FnMut() -> u64 + Send + 'a) -> Self {
        self.now = Box::new(move || now);
        self.random = Box::new(random);
        self
    }

    pub fn with_overrides(mut self, scope: Scope, variables: Variables) -> Self {
        self.scopes.insert(scope, variables);
        self.cache.clear();
        self
    }

    /// Snapshot one scope for a script host without exposing the context's
    /// cached expansions or redaction set.
    pub fn variables_for_scope(&self, scope: Scope) -> Variables {
        self.scopes.get(&scope).cloned().unwrap_or_default()
    }

    /// Flattens every active scope using the resolver's precedence. The
    /// result is used when a nested Postman request must see the same values
    /// that its parent script does, including earlier script mutations.
    pub fn effective_variables(&self) -> Variables {
        let mut effective = Variables::default();
        for scope in [
            Scope::Global,
            Scope::Collection,
            Scope::Environment,
            Scope::Iteration,
            Scope::Local,
            Scope::Request,
        ] {
            if let Some(variables) = self.scopes.get(&scope) {
                for (name, value, secret) in variables.iter() {
                    effective.insert(
                        name.to_owned(),
                        value.to_owned(),
                        secret || self.secrets.contains(name),
                    );
                }
            }
        }
        effective
    }

    /// Apply a script's scoped writes and removals, preserving transitive
    /// secret classification for new values.
    pub fn apply_script_scope(
        &mut self,
        scope: Scope,
        set: &BTreeMap<String, String>,
        unset: &[String],
    ) {
        let variables = self.scopes.entry(scope).or_default();
        for name in unset {
            variables.values.remove(name);
            variables.secrets.remove(name);
        }
        for (name, value) in set {
            let sensitive = self.secrets.iter().any(|secret| value.contains(secret))
                || crate::secrets::is_credential_name(name);
            variables.insert(name.clone(), value.clone(), sensitive);
        }
        self.cache.clear();
    }

    pub fn set_environment(&mut self, environment: Option<&AppEnvironment>) {
        let mut variables = Variables::default();
        if let Some(environment) = environment {
            for (name, value) in &environment.variables {
                variables.insert(
                    name.clone(),
                    value.clone(),
                    environment.secret_keys.contains(name),
                );
            }
        }
        if self.scopes.get(&Scope::Environment) != Some(&variables) {
            self.scopes.insert(Scope::Environment, variables);
            self.cache.clear();
        }
    }

    pub fn resolve(&mut self, text: &str) -> (String, Vec<VariableIssue>) {
        let mut issues = Vec::new();
        let expanded = self.expand(text, &mut Vec::new(), &mut issues);
        (expanded.text, issues)
    }

    /// Include both spellings because query parameters are encoded after expansion.
    pub fn redact(&self, text: &mut String) {
        for secret in ordered_redactions(&self.secrets) {
            if text.contains(secret) {
                *text = text.replace(secret, "***");
            }
        }
    }

    pub fn contains_secret(&self, text: &str) -> bool {
        self.secrets.iter().any(|secret| text.contains(secret))
    }

    pub fn redaction_values(&self) -> Vec<String> {
        ordered_redactions(&self.secrets)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    fn remember_secret(&mut self, value: &str) {
        if !value.is_empty() {
            self.secrets.extend(redaction_variants(value));
        }
    }

    pub fn snapshot(&mut self) -> (AppEnvironment, Vec<VariableIssue>) {
        let mut environment = AppEnvironment {
            id: "variable-snapshot".to_owned(),
            name: "Variable snapshot".to_owned(),
            variables: HashMap::new(),
            secret_keys: BTreeSet::new(),
            is_active: true,
        };
        let mut issues = Vec::new();
        let names: BTreeSet<_> = self
            .scopes
            .values()
            .flat_map(|scope| scope.values.keys().cloned())
            .collect();
        for name in names {
            if let Some(value) = self.value(&name, &mut Vec::new(), &mut issues) {
                if value.sensitive {
                    environment.secret_keys.insert(name.clone());
                }
                environment.variables.insert(name, value.text);
            }
        }
        (environment, issues)
    }

    fn expand(
        &mut self,
        text: &str,
        chain: &mut Vec<String>,
        issues: &mut Vec<VariableIssue>,
    ) -> Expansion {
        let mut out = Expansion::default();
        let mut rest = text;
        // Limit generated data, not literal request bodies.
        let limit = if chain.is_empty() {
            MAX_EXPANSION.saturating_add(text.len())
        } else {
            MAX_EXPANSION
        };
        while let Some((span, name)) = next_placeholder(rest) {
            out.text.push_str(&rest[..span.start]);
            if let Some(value) = self.value(name, chain, issues) {
                out.sensitive |= value.sensitive;
                out.depth = out.depth.max(value.depth);
                out.text.push_str(&value.text);
            } else {
                out.text.push_str(&rest[span.clone()]);
            }
            if out.text.len() > limit || issues.len() >= 32 {
                if out.text.len() > limit {
                    issues.push(VariableIssue::ExpansionTooLarge);
                }
                return Expansion::default();
            }
            rest = &rest[span.end..];
        }
        if out.text.len().saturating_add(rest.len()) > limit {
            issues.push(VariableIssue::ExpansionTooLarge);
            return Expansion::default();
        }
        out.text.push_str(rest);
        out
    }

    fn value(
        &mut self,
        name: &str,
        chain: &mut Vec<String>,
        issues: &mut Vec<VariableIssue>,
    ) -> Option<Expansion> {
        if let Some(dynamic) = name.strip_prefix('$') {
            let Some(text) = self.dynamic(dynamic) else {
                issues.push(VariableIssue::Undefined {
                    name: name.to_owned(),
                });
                return None;
            };
            let sensitive = dynamic == "randomPassword";
            if sensitive {
                self.remember_secret(&text);
            }
            return Some(Expansion {
                text,
                sensitive,
                depth: 0,
            });
        }
        if chain.len() >= MAX_DEPTH
            || self
                .cache
                .get(name)
                .is_some_and(|v| v.depth + chain.len() > MAX_DEPTH)
        {
            issues.push(VariableIssue::TooDeep {
                name: name.to_owned(),
            });
            return None;
        }
        if let Some(value) = self.cache.get(name) {
            return Some(value.clone());
        }
        if chain.iter().any(|existing| existing == name) {
            let mut names = chain.clone();
            names.push(name.to_owned());
            issues.push(VariableIssue::Cycle { chain: names });
            return None;
        }
        let Some((raw, secret)) = self.scopes.values().rev().find_map(|variables| {
            variables
                .values
                .get(name)
                .map(|value| (value.clone(), variables.secrets.contains(name)))
        }) else {
            issues.push(VariableIssue::Undefined {
                name: name.to_owned(),
            });
            return None;
        };
        let before = issues.len();
        chain.push(name.to_owned());
        let mut value = self.expand(&raw, chain, issues);
        chain.pop();
        value.depth += 1;
        value.sensitive |= secret || crate::secrets::is_credential_name(name);
        if value.sensitive {
            self.remember_secret(&value.text);
        }
        // Never let a script snapshot consume a diagnostic that must block sending.
        if issues.len() == before {
            self.cache.insert(name.to_owned(), value.clone());
        }
        Some(value)
    }

    fn dynamic(&mut self, name: &str) -> Option<String> {
        match name {
            "guid" | "randomUUID" => Some(uuid::Uuid::new_v4().to_string()),
            "timestamp" => Some((self.now)().div_euclid(1000).to_string()),
            "isoTimestamp" => Some(iso_timestamp((self.now)())),
            "randomInt" => Some((self.random)().to_string()),
            "randomBoolean" => Some(((self.random)() & 1 == 1).to_string()),
            "randomPassword" => Some(password(&mut *self.random)),
            "randomEmail" => Some(format!("user{}@example.com", (self.random)())),
            "randomFirstName" => Some(first_name((self.random)())),
            "randomLastName" => Some(last_name((self.random)())),
            _ => None,
        }
    }
}

fn ordered_redactions(secrets: &BTreeSet<String>) -> Vec<&str> {
    let mut values: Vec<_> = secrets.iter().map(String::as_str).collect();
    values.sort_by_key(|value| Reverse(value.len()));
    values
}

fn redaction_variants(value: &str) -> impl Iterator<Item = String> {
    [
        value.to_owned(),
        crate::url::encode_query_component(value),
        escaped_json(value),
        STANDARD.encode(value.as_bytes()),
        URL_SAFE.encode(value.as_bytes()),
    ]
    .into_iter()
    .filter(|variant| !variant.is_empty())
}

fn escaped_json(value: &str) -> String {
    let encoded = serde_json::to_string(value).unwrap_or_else(|_| format!("{value:?}"));
    encoded
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(&encoded)
        .to_owned()
}

fn random_u64() -> u64 {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).unwrap_or_else(|_| bytes = crate::time::now_millis().to_le_bytes());
    u64::from_le_bytes(bytes)
}

fn password(mut random: impl FnMut() -> u64) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!@#$%";
    (0..24)
        .map(|_| {
            let len = u64::try_from(ALPHABET.len()).unwrap_or(1);
            let index = usize::try_from(random() % len).unwrap_or_default();
            char::from(ALPHABET.get(index).copied().unwrap_or(b'!'))
        })
        .collect()
}

fn pick_name(names: &[&str], value: u64) -> String {
    let len = u64::try_from(names.len()).unwrap_or(1);
    let index = usize::try_from(value % len).unwrap_or_default();
    names.get(index).copied().unwrap_or_default().to_owned()
}

fn first_name(value: u64) -> String {
    pick_name(
        &["Ada", "Grace", "Linus", "Margaret", "Alan", "Edsger"],
        value,
    )
}

fn last_name(value: u64) -> String {
    pick_name(
        &[
            "Lovelace", "Hopper", "Torvalds", "Hamilton", "Turing", "Dijkstra",
        ],
        value,
    )
}

fn iso_timestamp(millis: i64) -> String {
    let days = millis.div_euclid(86_400_000);
    let day_millis = millis.rem_euclid(86_400_000);
    let (year, month, day) = civil_date(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        day_millis / 3_600_000,
        day_millis / 60_000 % 60,
        day_millis / 1000 % 60,
        day_millis % 1000
    )
}

fn civil_date(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    year += i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(&str, &str)]) -> Variables {
        Variables::from_pairs(
            pairs
                .iter()
                .map(|(key, value)| ((*key).into(), (*value).into())),
        )
    }

    #[test]
    fn the_closest_scope_wins_and_input_stays_untouched() {
        let env = AppEnvironment {
            id: "env".into(),
            name: "Development".into(),
            variables: [
                ("host".into(), "environment".into()),
                ("token".into(), "secret".into()),
            ]
            .into(),
            secret_keys: ["token".into()].into(),
            is_active: true,
        };
        let collection = crate::domain::collection::Collection::new("Shop".into());
        let mut resolver = Resolver::new(
            Some(&env),
            Some(&collection),
            &values(&[("host", "global")]),
        )
        .with_overrides(Scope::Collection, values(&[("host", "collection")]))
        .with_overrides(Scope::Iteration, values(&[("host", "iteration")]))
        .with_overrides(Scope::Local, values(&[("host", "local")]))
        .with_overrides(Scope::Request, values(&[("host", "request")]));
        assert_eq!(resolver.resolve("{{host}}").0, "request");
        assert_eq!(env.variables["host"], "environment");
        assert_eq!(
            resolver.scopes[&Scope::Environment].secrets(),
            &["token".to_owned()].into()
        );
    }

    #[test]
    fn nested_values_report_missing_and_cycles_without_erasing_the_reference() {
        let mut resolver = Resolver::new(
            None,
            None,
            &values(&[("base", "https://{{host}}"), ("host", "example.test")]),
        );
        assert_eq!(resolver.resolve("{{base}}/v1").0, "https://example.test/v1");
        let mut resolver = Resolver::new(
            None,
            None,
            &values(&[("a", "{{b}}"), ("b", "{{a}}"), ("missing", "{{none}}")]),
        );
        let (text, issues) = resolver.resolve("{{a}}/{{missing}}");
        assert_eq!(text, "{{a}}/{{none}}");
        assert!(
            issues
                .iter()
                .any(|issue| matches!(issue, VariableIssue::Cycle { .. }))
        );
        assert!(
            issues
                .iter()
                .any(|issue| matches!(issue, VariableIssue::Undefined { name } if name == "none"))
        );
    }

    #[test]
    fn dynamic_values_use_one_runtime_and_iso_dates_are_utc() {
        let mut resolver =
            Resolver::new(None, None, &Variables::default()).with_test_runtime(0, || 42);
        let (text, _) =
            resolver.resolve("{{$timestamp}} {{$isoTimestamp}} {{$randomInt}} {{$randomBoolean}}");
        assert_eq!(text, "0 1970-01-01T00:00:00.000Z 42 false");
        assert_eq!(iso_timestamp(1_704_067_200_000), "2024-01-01T00:00:00.000Z");
        assert_eq!(iso_timestamp(-1), "1969-12-31T23:59:59.999Z");
    }

    #[test]
    fn sensitive_values_are_masked_in_common_serialized_forms() {
        let token = "p\"a\\b";
        let mut variables = Variables::default();
        variables.insert("token".to_owned(), token.to_owned(), true);
        let mut resolver = Resolver::new(None, None, &variables);
        assert_eq!(resolver.resolve("{{token}}").0, token);
        let escaped = escaped_json(token);
        let encoded = crate::url::encode_query_component(token);
        let base64 = STANDARD.encode(token.as_bytes());
        let mut text = format!("raw={token} json=\"{escaped}\" url={encoded} base64={base64}");
        resolver.redact(&mut text);
        for value in [token, escaped.as_str(), encoded.as_str(), base64.as_str()] {
            assert!(!text.contains(value), "redaction missed {value:?}: {text}");
        }
        assert!(text.contains("***"));
    }

    #[test]
    fn global_text_reports_bad_lines_and_marks_secrets() {
        let (variables, errors) =
            Variables::parse_lines("host = example.test\nsecret:token=abc\nbroken\n# comment\n");
        assert_eq!(variables.values["host"], "example.test");
        assert!(variables.secrets().contains("token"));
        assert_eq!(errors, ["line 3 needs key=value"]);
    }
}
