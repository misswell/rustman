use std::collections::BTreeMap;

use serde::Deserialize;

/// A named GraphQL type reference, including list and non-null wrappers.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TypeRef {
    /// Introspection kind, such as `OBJECT`, `LIST`, or `NON_NULL`.
    pub kind: String,
    /// The name of a named type; wrappers have no name.
    pub name: Option<String>,
    /// The wrapped type for `LIST` and `NON_NULL`.
    #[serde(rename = "ofType")]
    pub of_type: Option<Box<TypeRef>>,
}

impl TypeRef {
    /// Return the innermost named type, if the introspection reference contains one.
    pub fn named_type(&self) -> Option<&str> {
        let mut current = self;
        loop {
            if let Some(name) = current.name.as_deref() {
                return Some(name);
            }
            current = current.of_type.as_deref()?;
        }
    }
}

/// A field argument or input field.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Argument {
    /// Argument name.
    pub name: String,
    /// Server-provided documentation.
    pub description: Option<String>,
    /// Argument type.
    #[serde(rename = "type")]
    pub type_ref: TypeRef,
    /// GraphQL-encoded default value, if present.
    #[serde(rename = "defaultValue")]
    pub default_value: Option<String>,
}

/// A field on an object or interface.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Field {
    /// Field name.
    pub name: String,
    /// Server-provided documentation.
    pub description: Option<String>,
    /// Field arguments.
    #[serde(default)]
    pub args: Vec<Argument>,
    /// Field return type.
    #[serde(rename = "type")]
    pub type_ref: TypeRef,
}

/// An enum member.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EnumValue {
    /// Member name.
    pub name: String,
    /// Server-provided documentation.
    pub description: Option<String>,
}

/// A named introspection type. Unknown introspection properties are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Type {
    /// Introspection kind.
    pub kind: String,
    /// Type name.
    pub name: String,
    /// Server-provided documentation.
    pub description: Option<String>,
    /// Object or interface fields, if applicable.
    pub fields: Option<Vec<Field>>,
    /// Enum members, if applicable.
    #[serde(rename = "enumValues")]
    pub enum_values: Option<Vec<EnumValue>>,
    /// Interfaces implemented by this type.
    pub interfaces: Option<Vec<TypeRef>>,
    /// Possible concrete types of an interface or union.
    #[serde(rename = "possibleTypes")]
    pub possible_types: Option<Vec<TypeRef>>,
    /// Input object fields, if applicable.
    #[serde(rename = "inputFields")]
    pub input_fields: Option<Vec<Argument>>,
}

/// The named types and operation roots of an introspected schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    /// Query root type name.
    pub query_type: String,
    /// Mutation root type name, when supported.
    pub mutation_type: Option<String>,
    /// Subscription root type name, when supported.
    pub subscription_type: Option<String>,
    /// Types indexed by their GraphQL names.
    pub types: BTreeMap<String, Type>,
}

#[derive(Deserialize)]
struct RootName {
    name: String,
}

#[derive(Deserialize)]
struct Introspection {
    #[serde(rename = "queryType")]
    query_type: RootName,
    #[serde(rename = "mutationType")]
    mutation_type: Option<RootName>,
    #[serde(rename = "subscriptionType")]
    subscription_type: Option<RootName>,
    types: Vec<Type>,
}

#[derive(Deserialize)]
struct Data {
    #[serde(rename = "__schema")]
    schema: Introspection,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Envelope {
    Response { data: Data },
    Data(Data),
}

impl Schema {
    /// Parse an introspection response or its `data` object.
    ///
    /// # Errors
    /// Returns a JSON error for malformed or incomplete introspection data.
    pub fn parse(json: &str) -> Result<Self, serde_json::Error> {
        let data = match serde_json::from_str(json)? {
            Envelope::Response { data } | Envelope::Data(data) => data,
        };
        let raw = data.schema;
        Ok(Self {
            query_type: raw.query_type.name,
            mutation_type: raw.mutation_type.map(|root| root.name),
            subscription_type: raw.subscription_type.map(|root| root.name),
            types: raw
                .types
                .into_iter()
                .map(|ty| (ty.name.clone(), ty))
                .collect(),
        })
    }

    /// Look up a field on a named object or interface.
    pub fn field(&self, type_name: &str, field_name: &str) -> Option<&Field> {
        self.types
            .get(type_name)?
            .fields
            .as_ref()?
            .iter()
            .find(|field| field.name == field_name)
    }
}
