mod common;

use common::schema;
use pretty_assertions::assert_eq;
use zinne_graphql::{Severity, analyze};

/// Each problem as `text it is under: message`.
fn problems(query: &str) -> Vec<String> {
    with_variables(query, r#"{"id": 1, "input": {}, "n": 1}"#, "")
}

fn with_variables(query: &str, variables: &str, operation: &str) -> Vec<String> {
    analyze(Some(&schema()), query, variables, operation)
        .problems
        .into_iter()
        .map(|p| {
            let mark = match p.severity {
                Severity::Error => "",
                Severity::Warning => "(warning) ",
            };
            format!("{mark}{}: {}", &query[p.span], p.message)
        })
        .collect()
}

const NONE: [&str; 0] = [];

#[test]
fn a_right_query_has_no_problems() {
    for q in [
        "",
        "# nothing yet",
        "{ users { id name role friends(first: 2) { id } at __typename } }",
        "{ __schema { types { name } } __type(name: \"User\") { fields { name } } }",
        "query ($id: ID!) { user(id: $id) { ...F } } fragment F on Node { id }",
        "{ search(text: \"a\") { __typename ... on User { id } ... on Post { title } ... on Node { id } } }",
        "mutation ($input: NewUser!) { addUser(input: $input) { id } }",
        "mutation { addUser(input: {name: \"a\", tags: \"one\"}, notify: false) { id } }",
        "{ users(limit: null, ids: [1, \"b\"], filter: {since: 5, and: [{role: ADMIN}]}) @cached(seconds: 1) { id } }",
        "{ users @include(if: true) @skip(if: false) { id } }",
        // A default makes up for a variable that may be null.
        "mutation ($n: Boolean) { addUser(input: {name: \"\"}, notify: $n) { id } }",
    ] {
        assert_eq!(problems(q), NONE, "{q}");
    }
}

#[test]
fn unknown_names() {
    assert_eq!(
        problems("{ usres { id } }"),
        ["usres: `Query` has no field `usres`. Did you mean `users`?"]
    );
    assert_eq!(
        problems("{ users { zzzzzz } }"),
        ["zzzzzz: `User` has no field `zzzzzz`"]
    );
    assert_eq!(
        problems("{ users(limt: 1) { id } }"),
        ["limt: `users` has no argument `limt`. Did you mean `limit`?"]
    );
    assert_eq!(
        problems("{ users(role: ADMN, filter: {nme: \"\"}) { id } }"),
        [
            "ADMN: `Role` has no value `ADMN`. Did you mean `ADMIN`?",
            "nme: `UserFilter` has no field `nme`. Did you mean `name`?"
        ]
    );
    assert_eq!(
        problems("{ users @incldue(if: true) { ...G } } fragment F on Usr { id }"),
        [
            "incldue: There is no directive `@incldue`. Did you mean `@include`?",
            "G: There is no fragment `G`. Did you mean `F`?",
            "(warning) F: Fragment `F` isn't used",
            "Usr: There is no type `Usr`. Did you mean `User`?"
        ]
    );
}

#[test]
fn selections_a_type_does_not_take() {
    assert_eq!(
        problems("{ users }"),
        ["users: `users` is a `[User!]!`: select some of its fields"]
    );
    assert_eq!(
        problems("{ users { name { a } } }"),
        ["name: `name` is a `String`, which has no fields"]
    );
    assert_eq!(
        problems("{ users { ... on Post { id } } }"),
        ["Post: `User` is never a `Post`"]
    );
    assert_eq!(
        problems("subscription { a }"),
        ["subscription: The schema has no subscriptions"]
    );
}

#[test]
fn arguments_and_values() {
    assert_eq!(
        problems("{ user { id } }"),
        ["user: `user` needs the argument `id: ID!`"]
    );
    assert_eq!(
        problems("mutation { addUser(input: {role: ADMIN}) { id } }"),
        ["{role: ADMIN}: `NewUser` needs the field `name: String!`"]
    );
    assert_eq!(
        problems("{ users(limit: \"1\", role: \"ADMIN\", ids: [null]) { id } }"),
        [
            "\"1\": Expected a value of type `Int`",
            "\"ADMIN\": Expected a value of type `Role`",
            "null: Expected `ID!`, which can't be null"
        ]
    );
}

#[test]
fn variables() {
    assert_eq!(
        problems("query A($n: Int) { users(limit: $m) { id } }"),
        [
            "(warning) n: `$n` isn't used",
            "m: `$m` isn't declared by `A`. Did you mean `$n`?"
        ]
    );
    assert_eq!(
        problems("query ($n: Int) { user(id: $n) { id } }"),
        ["n: `$n` is a `Int`, not a `ID!`"]
    );
    // A list takes one value as it is, but not from a variable.
    assert_eq!(problems("{ users(ids: 1) { id } }"), NONE);
    assert_eq!(
        problems("query ($id: ID!) { users(ids: $id) { id } }"),
        ["id: `$id` is a `ID!`, not a `[ID!]`"]
    );
    // Used through a fragment, which each operation must provide for.
    let q = "query A($n: Int) { users { ...F } } query B { users { ...F } } \
             fragment F on User { friends(first: $n) { id } }";
    assert_eq!(problems(q), ["n: `$n` isn't declared by `B`"]);
    assert_eq!(
        problems("query ($a: User) { users(limit: $a) { id } }"),
        [
            "User: `User` can't be a variable's type",
            "a: `$a` is a `User`, not a `Int`"
        ]
    );
}

#[test]
fn values_missing_from_the_variables() {
    let q = "query A($id: ID!) { user(id: $id) { id } } query B { old }";
    let missing = ["(warning) id: The variables have no value for `$id`"];
    assert_eq!(with_variables(q, "", "A"), missing);
    assert_eq!(with_variables(q, "{\"id\": null}", "A"), missing);
    assert_eq!(with_variables(q, "{\"id\": {{id}}}", "A"), NONE);
    assert_eq!(with_variables(q, "{\"id\": \"{{id}}\"}", "A"), NONE);
    // Not what will run, or not known.
    assert_eq!(with_variables(q, "", "B"), NONE);
    assert_eq!(with_variables(q, "", ""), NONE);
    assert_eq!(with_variables(q, "{", "A"), NONE);
}

#[test]
fn fragments_and_operations() {
    assert_eq!(
        problems("{ users { ...F } } fragment F on User { friends { ...F } }"),
        ["F: Fragment `F` includes itself"]
    );
    assert_eq!(
        problems("query A { old } { old }"),
        ["{: With several operations, each needs a name"]
    );
    assert_eq!(
        problems("{ users { ...F } } fragment F on User { id } fragment F on User { id }"),
        ["F: There is already a fragment `F`"]
    );
}

#[test]
fn a_syntax_error_is_reported_alone() {
    assert_eq!(problems("{ nope("), ["(: Expected `)`"]);
    assert_eq!(problems("{ users { id }"), ["}: Expected `}`"]);
    assert_eq!(
        problems("{ users { } }"),
        ["}: Expected a field, found `}`"]
    );
    assert_eq!(
        problems("{ user(id: ) { id } }"),
        ["): Expected a value, found `)`"]
    );
    assert_eq!(
        problems("{ user(id: \"a) }"),
        ["\"a) }: The string isn't closed"]
    );
    assert_eq!(
        problems("querry { a }"),
        ["querry: Expected a query, mutation, subscription or fragment, found `querry`"]
    );
    assert_eq!(
        analyze(None, "{ a( }", "", "").problems[0].message,
        "Expected `)`, found `}`"
    );
    assert_eq!(
        analyze(None, "{ anything { goes(x: $y) } }", "", "")
            .problems
            .len(),
        1
    );
}

#[test]
fn zinne_variables_are_never_a_problem() {
    for q in [
        "{ users(limit: {{n}}, role: {{role}}) { id } }",
        "{ users(limit: {{n}}) { {{fields}} } }",
        "{ {{field}}(a: 1) { b } }",
        "{{query}}",
        "query { {{a}} } {{fragments}}",
        "{ users { ...{{f}} } }",
        "{ users({{args}}) { id } }",
    ] {
        assert_eq!(problems(q), NONE, "{q}");
    }
}

#[test]
fn names_have_docs() {
    let s = schema();
    let q = "query ($r: Role) { users(role: MEMBER) { __typename id @include(if: true) } old }";
    let a = analyze(Some(&s), q, "", "");
    let docs = |word: &str| {
        let at = q.find(word).unwrap();
        let (span, symbol) = a.symbol_at(at + 1)?;
        assert_eq!(&q[span], word);
        Some(symbol.markdown())
    };
    assert_eq!(
        docs("users").unwrap(),
        "`Query.users(limit: Int = 10, role: Role, filter: UserFilter, \
         ids: [ID!]): [User!]!`\n\nEveryone"
    );
    assert_eq!(docs("role").unwrap(), "`role: Role`");
    assert_eq!(docs("MEMBER").unwrap(), "`Role.MEMBER`\n\nCan read");
    assert_eq!(docs("Role").unwrap(), "`enum Role`");
    assert!(docs("include").unwrap().contains("@include(if: Boolean!)"));
    assert!(docs("old").unwrap().contains("**Deprecated**: use `users`"));
    assert!(docs("query").is_none());
}
