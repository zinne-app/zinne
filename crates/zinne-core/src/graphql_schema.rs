//! A GraphQL schema as a server's introspection describes it.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// The operation in [`INTROSPECTION_QUERY`].
pub const INTROSPECTION_OPERATION: &str = "IntrospectionQuery";

/// Asks only for what the June 2018 spec has, so older servers answer too.
pub const INTROSPECTION_QUERY: &str = "\
query IntrospectionQuery {
  __schema {
    queryType { name }
    mutationType { name }
    subscriptionType { name }
    types { ...FullType }
    directives {
      name
      description
      locations
      args { ...InputValue }
    }
  }
}

fragment FullType on __Type {
  kind
  name
  description
  fields(includeDeprecated: true) {
    name
    description
    args { ...InputValue }
    type { ...TypeRef }
    isDeprecated
    deprecationReason
  }
  inputFields { ...InputValue }
  interfaces { name }
  enumValues(includeDeprecated: true) {
    name
    description
    isDeprecated
    deprecationReason
  }
  possibleTypes { name }
}

fragment InputValue on __InputValue {
  name
  description
  type { ...TypeRef }
  defaultValue
}

fragment TypeRef on __Type {
  kind
  name
  ofType {
    kind
    name
    ofType {
      kind
      name
      ofType {
        kind
        name
        ofType {
          kind
          name
          ofType {
            kind
            name
            ofType {
              kind
              name
              ofType { kind name }
            }
          }
        }
      }
    }
  }
}
";

/// Serialises to the shape introspection returns, so it reads itself back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Schema {
    pub query_type: Named,
    #[serde(default)]
    pub mutation_type: Option<Named>,
    #[serde(default)]
    pub subscription_type: Option<Named>,
    pub types: Vec<Type>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub directives: Vec<Directive>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Named {
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TypeKind {
    Scalar,
    Object,
    Interface,
    Union,
    Enum,
    InputObject,
}

/// A named type. The lists its kind doesn't have are empty.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Type {
    pub kind: TypeKind,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub fields: Vec<Field>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub input_fields: Vec<InputValue>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub interfaces: Vec<Named>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub enum_values: Vec<EnumValue>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub possible_types: Vec<Named>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Field {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub args: Vec<InputValue>,
    #[serde(rename = "type")]
    pub ty: TypeRef,
    #[serde(default)]
    pub is_deprecated: bool,
    #[serde(default)]
    pub deprecation_reason: Option<String>,
}

/// An argument or an input object's field.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputValue {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "type")]
    pub ty: TypeRef,
    /// GraphQL text, e.g. `10` or `"asc"`.
    #[serde(default)]
    pub default_value: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnumValue {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub is_deprecated: bool,
    #[serde(default)]
    pub deprecation_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Directive {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub locations: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub args: Vec<InputValue>,
}

/// A use of a type, as `[User!]!`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RawTypeRef", into = "RawTypeRef")]
pub enum TypeRef {
    Named(String),
    List(Box<TypeRef>),
    NonNull(Box<TypeRef>),
}

impl TypeRef {
    /// The type's name without its `[]` and `!`.
    pub fn name(&self) -> &str {
        match self {
            TypeRef::Named(name) => name,
            TypeRef::List(of) | TypeRef::NonNull(of) => of.name(),
        }
    }
}

impl std::fmt::Display for TypeRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeRef::Named(name) => f.write_str(name),
            TypeRef::List(of) => write!(f, "[{of}]"),
            TypeRef::NonNull(of) => write!(f, "{of}!"),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTypeRef {
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    of_type: Option<Box<RawTypeRef>>,
}

impl TryFrom<RawTypeRef> for TypeRef {
    type Error = String;

    fn try_from(raw: RawTypeRef) -> Result<TypeRef, String> {
        let wrapped = |of: Option<Box<RawTypeRef>>| {
            let of = of.ok_or("a type is nested too deeply")?;
            TypeRef::try_from(*of).map(Box::new)
        };
        match raw.kind.as_str() {
            "LIST" => wrapped(raw.of_type).map(TypeRef::List),
            "NON_NULL" => wrapped(raw.of_type).map(TypeRef::NonNull),
            _ => raw
                .name
                .map(TypeRef::Named)
                .ok_or_else(|| "a type has no name".into()),
        }
    }
}

impl From<TypeRef> for RawTypeRef {
    fn from(ty: TypeRef) -> RawTypeRef {
        let wrap = |kind: &str, of: TypeRef| RawTypeRef {
            kind: kind.into(),
            name: None,
            of_type: Some(Box::new(of.into())),
        };
        match ty {
            // The named type's own kind is in `Schema::types`.
            TypeRef::Named(name) => RawTypeRef {
                kind: "NAMED".into(),
                name: Some(name),
                of_type: None,
            },
            TypeRef::List(of) => wrap("LIST", *of),
            TypeRef::NonNull(of) => wrap("NON_NULL", *of),
        }
    }
}

/// Introspection gives `null` for the lists a kind doesn't have.
fn null_as_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

/// Why a response holds no schema.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum SchemaError {
    #[error("the response isn't a GraphQL response")]
    NotGraphQl,
    /// The server's first error message.
    #[error("the server refused introspection: {0}")]
    Refused(String),
    #[error("the schema can't be read: {0}")]
    Malformed(String),
}

impl Schema {
    /// Reads the response to [`INTROSPECTION_QUERY`]. A schema that came
    /// with errors is still used. Files saved by some tools hold only the
    /// response's `data`.
    pub fn from_response(body: &[u8]) -> Result<Schema, SchemaError> {
        let mut response: Value =
            serde_json::from_slice(body).map_err(|_| SchemaError::NotGraphQl)?;
        let schema = ["/data/__schema", "/__schema"]
            .into_iter()
            .find_map(|at| response.pointer_mut(at).map(Value::take))
            .filter(|s| !s.is_null());
        if let Some(schema) = schema {
            return serde_json::from_value(schema)
                .map_err(|e| SchemaError::Malformed(e.to_string()));
        }
        let error = response
            .get("errors")
            .and_then(Value::as_array)
            .and_then(|errors| errors.first())
            .ok_or(SchemaError::NotGraphQl)?;
        let message = error.get("message").and_then(Value::as_str);
        Err(SchemaError::Refused(
            message.unwrap_or("no reason given").to_string(),
        ))
    }

    pub fn type_named(&self, name: &str) -> Option<&Type> {
        self.types.iter().find(|t| t.name == name)
    }
}
