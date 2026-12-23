mod common;

use common::schema;
use pretty_assertions::assert_eq;
use zinne_core::graphql_schema::{Schema, TypeKind};
use zinne_graphql::parse_sdl;

fn error(src: &str) -> String {
    parse_sdl(src).unwrap_err().to_string()
}

#[test]
fn reads_every_kind_of_type() {
    let s = schema();
    assert_eq!(s.query_type.name, "Query");
    assert_eq!(s.mutation_type.as_ref().unwrap().name, "Mutation");
    assert_eq!(s.subscription_type, None);
    let users = &s.type_named("Query").unwrap().fields[0];
    assert_eq!(users.description.as_deref(), Some("Everyone"));
    assert_eq!(users.ty.to_string(), "[User!]!");
    assert_eq!(users.args[0].default_value.as_deref(), Some("10"));
    assert_eq!(users.args[3].ty.to_string(), "[ID!]");
    let old = &s.type_named("Query").unwrap().fields[4];
    assert!(old.is_deprecated);
    assert_eq!(old.deprecation_reason.as_deref(), Some("use `users`"));
    let user = s.type_named("User").unwrap();
    assert_eq!(
        user.description.as_deref(),
        Some("Someone with an account.\n  Indented.")
    );
    assert_eq!(user.interfaces[0].name, "Node");
    let node: Vec<_> = s
        .type_named("Node")
        .unwrap()
        .possible_types
        .iter()
        .collect();
    assert_eq!(node.len(), 2);
    assert_eq!(s.type_named("Hit").unwrap().possible_types.len(), 2);
    let role = s.type_named("Role").unwrap();
    assert_eq!(role.enum_values[1].description.as_deref(), Some("Can read"));
    assert!(role.enum_values[2].is_deprecated);
    let new_user = s.type_named("NewUser").unwrap();
    assert_eq!(new_user.kind, TypeKind::InputObject);
    assert_eq!(
        new_user.input_fields[1].default_value.as_deref(),
        Some("MEMBER")
    );
    // Not declared, but every schema has them.
    assert_eq!(s.type_named("Boolean").unwrap().kind, TypeKind::Scalar);
    assert!(s.directives.iter().any(|d| d.name == "include"));
}

#[test]
fn reads_back_as_introspection() {
    let s = schema();
    let body = format!(
        r#"{{"data": {{"__schema": {}}}}}"#,
        serde_json::to_string(&s).unwrap()
    );
    assert_eq!(Schema::from_response(body.as_bytes()).unwrap(), s);
}

#[test]
fn extensions_add_to_a_type() {
    let s = parse_sdl(
        "extend type Query { b(x: In = {a: [1, 2], b: \"}\"}): Int @x(y: [1]) }
         type Query { a: Int }
         input In { a: [Int] b: String }
         extend schema @link(url: \"https://example.com\")
         # a comment
         type A implements & I & J { i: Int } interface I { i: Int } interface J { i: Int }",
    )
    .unwrap();
    let query = s.type_named("Query").unwrap();
    let names: Vec<&str> = query.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(
        query.fields[1].args[0].default_value.as_deref(),
        Some("{a: [1, 2], b: \"}\"}")
    );
}

#[test]
fn says_what_is_wrong_and_where() {
    assert_eq!(
        error("type Query {\n  a Int\n}"),
        "line 2: expected `:`, found `Int`"
    );
    assert_eq!(
        error("type Query {\n  a: Int"),
        "line 2: expected a field, found the end of the file"
    );
    assert_eq!(
        error("type Query { a: Nope }"),
        "line 1: there is no type `Nope`"
    );
    assert_eq!(
        error("type Query { a: Int }\ntype Query { a: Int }"),
        "line 2: `Query` is defined twice"
    );
    assert_eq!(error("type A { a: Int }"), "the schema has no `Query` type");
    assert_eq!(error(""), "the schema has no `Query` type");
    assert!(error("{ users }").starts_with("line 1: expected a type"));
    assert!(error(&format!("type Query {{ a: {} }}", "[".repeat(100_000))).contains("line 1"));
}
