//! Standalone Postman environment exports.

use std::collections::{BTreeSet, HashMap};

use rustman_core::domain::environment::AppEnvironment;
use serde_json::Value;

use super::{ImportOutcome, PostmanCompatibility, PostmanReport};

pub(super) fn import(text: &str) -> Result<ImportOutcome, String> {
    let file: Value = serde_json::from_str(text)
        .map_err(|error| format!("Invalid Postman environment JSON: {error}"))?;
    let scope = file.get("_postman_variable_scope").and_then(Value::as_str);
    let exported_by_postman = file
        .get("_postman_exported_using")
        .and_then(Value::as_str)
        .is_some_and(|value| value.starts_with("Postman/"));
    if scope != Some("environment") && !(scope.is_none() && exported_by_postman) {
        return Err("Not a standalone Postman environment.".to_owned());
    }
    let name = file
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .ok_or("Postman environment needs a name.")?;
    let values = file
        .get("values")
        .and_then(Value::as_array)
        .ok_or("Postman environment needs a values array.")?;

    let mut variables = HashMap::new();
    let mut secret_keys = BTreeSet::new();
    let mut warnings = Vec::new();
    for (index, item) in values.iter().enumerate() {
        let row = index + 1;
        let Some(key) = item
            .get("key")
            .and_then(Value::as_str)
            .filter(|key| !key.is_empty())
        else {
            warnings.push(format!(
                "Environment variable {row} has no valid key and was skipped."
            ));
            continue;
        };
        match item.get("enabled") {
            Some(Value::Bool(false)) => {
                warnings.push(format!(
                    "Environment variable {row} is disabled and was skipped."
                ));
                continue;
            }
            None | Some(Value::Bool(true)) => {}
            Some(_) => {
                warnings.push(format!(
                    "Environment variable {row} has an invalid enabled flag and was skipped."
                ));
                continue;
            }
        }
        if variables.contains_key(key) {
            warnings.push(format!(
                "Environment variable {row} duplicates an earlier key and was skipped."
            ));
            continue;
        }
        let Some(value) = item.get("value") else {
            warnings.push(format!(
                "Environment variable {row} has no value and was skipped."
            ));
            continue;
        };
        let value = match value {
            Value::String(value) => value.clone(),
            other => {
                warnings.push(format!(
                    "Environment variable {row} was converted to JSON text."
                ));
                other.to_string()
            }
        };
        if item.get("type").and_then(Value::as_str) == Some("secret") {
            secret_keys.insert(key.to_owned());
        }
        variables.insert(key.to_owned(), value);
    }
    let postman_report = Some(PostmanReport {
        variables: variables.len(),
        compatibility: if warnings.is_empty() {
            PostmanCompatibility::Complete
        } else {
            PostmanCompatibility::Partial
        },
        ..PostmanReport::default()
    });
    Ok(ImportOutcome {
        environments: vec![AppEnvironment {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.to_owned(),
            variables,
            secret_keys,
            is_active: false,
        }],
        warnings,
        postman_report,
        ..ImportOutcome::default()
    })
}

#[cfg(test)]
mod tests {
    use super::super::FormatRegistry;

    #[test]
    fn standalone_export_imports_through_registry_without_exposing_values() {
        let text = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/postman/environment.json"
        ));
        let (format, outcome) = FormatRegistry::standard().import_with_format(text).unwrap();
        assert_eq!(format, "Postman environment");
        assert!(outcome.collections.is_empty());
        let [env] = outcome.environments.as_slice() else {
            panic!("expected one environment")
        };
        assert_eq!(env.name, "Development");
        assert!(!env.is_active);
        assert_eq!(env.variables["host"], "https://example.test");
        assert_eq!(env.variables["count"], "42");
        assert_eq!(env.variables["object"], r#"{"nested":true}"#);
        assert!(!env.variables.contains_key("disabled"));
        assert!(env.secret_keys.is_empty());
        assert_eq!(env.variables.len(), 3);
        assert_eq!(outcome.warnings.len(), 4);
        assert!(
            outcome
                .warnings
                .iter()
                .all(|w| !w.contains("private-value") && !w.contains("second-value"))
        );
    }

    #[test]
    fn only_the_accepted_row_can_mark_a_key_secret() {
        let text = r#"{
            "name":"Env",
            "_postman_variable_scope":"environment",
            "values":[
                {"key":"pin","value":"4816","type":"secret"},
                {"key":"pin","value":"0000","type":"default"},
                {"key":"count","value":"42","type":"default"},
                {"key":"count","value":"0","type":"secret"},
                {"key":"other","value":"private","type":"secret","enabled":false}
            ]
        }"#;
        let outcome = FormatRegistry::standard().import(text).unwrap();
        let env = &outcome.environments[0];
        assert_eq!(env.variables["pin"], "4816");
        assert_eq!(env.variables["count"], "42");
        assert_eq!(env.secret_keys.len(), 1);
        assert!(env.secret_keys.contains("pin"));
    }

    #[test]
    fn supports_export_marker_without_scope_and_rejects_other_scopes() {
        let registry = FormatRegistry::standard();
        let text = r#"{"name":"Env","values":[],"_postman_exported_using":"Postman/11.0"}"#;
        assert_eq!(
            registry.import_with_format(text).unwrap().0,
            "Postman environment"
        );
        assert!(
            registry
                .import(r#"{"name":"Env","values":[],"_postman_variable_scope":"globals"}"#)
                .is_err()
        );
        assert!(registry.import(r#"{"name":"Env","values":[]}"#).is_err());
    }

    #[test]
    fn malformed_entries_warn_without_exposing_values() {
        let text = r#"{"name":"Env","_postman_variable_scope":"environment","values":[{"key":"x","value":"private-value","enabled":"no"},{"value":"private-value"},{"key":"missing"}]}"#;
        let outcome = FormatRegistry::standard().import(text).unwrap();
        assert!(outcome.environments[0].variables.is_empty());
        assert_eq!(outcome.warnings.len(), 3);
        assert!(
            outcome
                .warnings
                .iter()
                .all(|w| !w.contains("private-value"))
        );
    }
}
