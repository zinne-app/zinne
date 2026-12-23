use serde_json::json;
use zinne_core::graphql_schema::{
    INTROSPECTION_OPERATION, INTROSPECTION_QUERY, Schema, SchemaError, TypeKind,
};

fn read(v: serde_json::Value) -> Result<Schema, SchemaError> {
    Schema::from_response(v.to_string().as_bytes())
}

fn schema() -> serde_json::Value {
    json!({
        "queryType": {"name": "Query"}, "mutationType": null, "subscriptionType": null,
        "types": [
            {"kind": "OBJECT", "name": "Query", "description": "Root", "inputFields": null,
             "interfaces": [], "enumValues": null, "possibleTypes": null,
             "fields": [{"name": "users", "description": null, "isDeprecated": true,
                "deprecationReason": "use people",
                "args": [{"name": "limit", "description": null, "defaultValue": "10",
                    "type": {"kind": "SCALAR", "name": "Int", "ofType": null}}],
                "type": {"kind": "NON_NULL", "name": null, "ofType":
                    {"kind": "LIST", "name": null, "ofType":
                        {"kind": "NON_NULL", "name": null, "ofType":
                            {"kind": "OBJECT", "name": "User", "ofType": null}}}}}]},
            {"kind": "ENUM", "name": "Role", "description": null, "fields": null,
             "inputFields": null, "interfaces": null, "possibleTypes": null,
             "enumValues": [{"name": "ADMIN", "description": null, "isDeprecated": false,
                "deprecationReason": null}]}
        ],
        "directives": [{"name": "include", "description": null, "locations": ["FIELD"], "args": []}]
    })
}

#[test]
fn reads_types_fields_and_arguments() {
    let s = read(json!({"data": {"__schema": schema()}})).unwrap();
    assert_eq!(s.query_type.name, "Query");
    assert!(s.mutation_type.is_none());
    let users = &s.type_named("Query").unwrap().fields[0];
    assert_eq!(users.ty.to_string(), "[User!]!");
    assert_eq!(users.ty.name(), "User");
    assert_eq!(users.args[0].default_value.as_deref(), Some("10"));
    assert_eq!(users.deprecation_reason.as_deref(), Some("use people"));
    let role = s.type_named("Role").unwrap();
    assert_eq!(role.kind, TypeKind::Enum);
    assert!(role.fields.is_empty());
    assert_eq!(role.enum_values[0].name, "ADMIN");
}

#[test]
fn a_written_schema_reads_back_the_same() {
    let s = read(json!({"data": {"__schema": schema()}})).unwrap();
    let text = serde_json::to_string(&s).unwrap();
    assert_eq!(serde_json::from_str::<Schema>(&text).unwrap(), s);
}

#[test]
fn a_schema_with_errors_is_used() {
    let r = read(json!({"errors": [{"message": "x"}], "data": {"__schema": schema()}}));
    assert!(r.is_ok());
}

#[test]
fn says_why_there_is_no_schema() {
    let refused = json!({"data": null, "errors": [{"message": "not allowed"}]});
    assert_eq!(
        read(refused),
        Err(SchemaError::Refused("not allowed".into()))
    );
    assert_eq!(read(json!({"path": "/"})), Err(SchemaError::NotGraphQl));
    assert_eq!(read(json!({"errors": []})), Err(SchemaError::NotGraphQl));
    assert_eq!(
        Schema::from_response(b"<html>"),
        Err(SchemaError::NotGraphQl)
    );
    let mut deep = schema();
    deep["types"][0]["fields"][0]["type"] = json!({"kind": "LIST", "name": null, "ofType": null});
    assert!(matches!(
        read(json!({"data": {"__schema": deep}})),
        Err(SchemaError::Malformed(_))
    ));
}

#[test]
fn the_query_holds_its_operation() {
    assert!(INTROSPECTION_QUERY.starts_with(&format!("query {INTROSPECTION_OPERATION} ")));
}
