//! Pure GraphQL introspection, document assistance and response error helpers.
//!
//! Document analysis intentionally handles a small executable-query subset. Cursor
//! offsets are UTF-8 byte offsets; diagnostic line and column numbers are one-based.

mod document;
mod schema;

pub use document::{
    Candidate, CandidateKind, Diagnostic, Position, complete, diagnose, documentation,
};
pub use schema::{Argument, EnumValue, Field, Schema, Type, TypeRef};

use serde::Deserialize;

/// The standard introspection query, with type references expanded to seven levels.
pub const INTROSPECTION_QUERY: &str = r#"query IntrospectionQuery {
  __schema {
    queryType { name } mutationType { name } subscriptionType { name }
    types {
      kind name description
      fields(includeDeprecated: true) {
        name description args { name description defaultValue type { ...TypeRef } }
        type { ...TypeRef } isDeprecated deprecationReason
      }
      inputFields { name description defaultValue type { ...TypeRef } }
      interfaces { ...TypeRef } enumValues(includeDeprecated: true) { name description }
      possibleTypes { ...TypeRef }
    }
    directives { name description locations args { name description type { ...TypeRef } } }
  }
}
fragment TypeRef on __Type {
  kind name ofType { kind name ofType { kind name ofType { kind name
    ofType { kind name ofType { kind name ofType { kind name ofType { kind name } } } }
  } } }
}"#;

/// One GraphQL response error, including server-provided locations and path.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ResponseError {
    /// Human-readable server message.
    pub message: String,
    /// One-based source locations reported by the server.
    #[serde(default)]
    pub locations: Vec<Position>,
    /// Field names and list indices identifying the failed response value.
    #[serde(default)]
    pub path: Vec<PathSegment>,
}

/// A component of a GraphQL response error path.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum PathSegment {
    /// A response field name.
    Field(String),
    /// A zero-based list index.
    Index(u64),
}

/// Extract errors from a JSON response. Missing or null `errors` means no errors.
pub fn response_errors(json: &str) -> Result<Vec<ResponseError>, serde_json::Error> {
    #[derive(Deserialize)]
    struct Response {
        errors: Option<Vec<ResponseError>>,
    }
    Ok(serde_json::from_str::<Response>(json)?
        .errors
        .unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Schema {
        Schema::parse(include_str!("fixtures/schema.json")).expect("fixture is valid")
    }

    fn names(schema: &Schema, text: &str) -> Vec<String> {
        complete(schema, text, text.len())
            .into_iter()
            .map(|candidate| candidate.name)
            .collect()
    }

    #[test]
    fn graphql_schema_and_completions() {
        let schema = schema();
        assert_eq!(names(&schema, "query { us"), ["user"]);
        assert_eq!(names(&schema, "mutation { re"), ["rename"]);
        assert_eq!(names(&schema, "{ user(id: $id) { friends { na"), ["name"]);
        assert_eq!(names(&schema, "{ user(i"), ["id"]);
        assert!(names(&schema, "query ($id: ID!) { user(id: $i").is_empty());
        assert_eq!(
            documentation(&schema, "{ user }", 4)
                .and_then(|item| item.description)
                .as_deref(),
            Some("Find a user")
        );
        assert_eq!(
            schema.types["Role"].enum_values.as_ref().expect("enum")[0].name,
            "ADMIN"
        );
        assert_eq!(
            schema.types["SearchResult"]
                .possible_types
                .as_ref()
                .expect("union")[0]
                .named_type(),
            Some("User")
        );
    }

    #[test]
    fn graphql_document_diagnostics() {
        let schema = schema();
        assert!(
            diagnose(
                Some(&schema),
                "query Q($id: ID!) { user(id: $id) { name } }"
            )
            .is_empty()
        );
        let errors = diagnose(Some(&schema), "{\n  user {\n    missing\n  }\n");
        assert!(errors.iter().any(
            |d| d.message.contains("missing") && d.position == Position { line: 3, column: 5 }
        ));
        assert!(errors.iter().any(
            |d| d.message.contains("Unclosed") && d.position == Position { line: 1, column: 1 }
        ));
        assert!(
            diagnose(None, "}")
                .iter()
                .any(|d| d.message.contains("Unexpected"))
        );
    }

    #[test]
    fn graphql_response_locations_and_invalid_inputs() {
        let errors = response_errors(r#"{"errors":[{"message":"bad","locations":[{"line":2,"column":4}],"path":["user",0,"name"]}]}"#).expect("response");
        assert_eq!(errors[0].locations[0], Position { line: 2, column: 4 });
        assert_eq!(
            errors[0].path,
            [
                PathSegment::Field("user".into()),
                PathSegment::Index(0),
                PathSegment::Field("name".into())
            ]
        );
        assert!(Schema::parse("{").is_err());
        assert!(Schema::parse(r#"{"data":{"__schema":{"types":[]}}}"#).is_err());
        assert!(response_errors("[").is_err());
        assert!(complete(&schema(), "é", 1).is_empty());
    }
}
