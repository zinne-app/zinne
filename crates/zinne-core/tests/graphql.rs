use zinne_core::graphql::check_variables;
use zinne_core::model::GraphQl;

fn gql(query: &str, variables: &str, operation: &str) -> GraphQl {
    GraphQl {
        query: query.into(),
        variables: variables.into(),
        operation: operation.into(),
        connection: String::new(),
    }
}

#[test]
fn payload_escapes_the_query_and_leaves_out_blank_parts() {
    assert_eq!(
        gql("{\n  a(b: \"c\")\n}", " \n", " ").payload(),
        r#"{"query":"{\n  a(b: \"c\")\n}"}"#
    );
    assert_eq!(
        gql("query A { a }", " {\"x\": 1} ", "A").payload(),
        r#"{"query":"query A { a }","variables":{"x": 1},"operationName":"A"}"#
    );
}

#[test]
fn payload_keeps_every_digit_of_a_number() {
    let vars = r#"{"id": 123456789012345678901234567890, "p": 1.10}"#;
    assert!(gql("{ a }", vars, "").payload().contains(vars));
}

#[test]
fn variables_must_be_blank_or_an_object() {
    for ok in ["", "  \n", "{}", " {\"a\": [1]}\n"] {
        assert_eq!(check_variables(ok), Ok(()), "{ok:?}");
    }
    for bad in ["[1]", "1", "null", "{", "{\"a\": }", "{} {}", "nope"] {
        assert!(check_variables(bad).is_err(), "{bad:?}");
    }
    let error = check_variables("{\"token\": s3cret}").unwrap_err();
    assert!(!error.contains("s3cret"), "{error}");
}

#[test]
fn from_payload_reads_back_what_payload_writes() {
    let g = gql(
        "# hi\nquery A($x: Int) { a(x: $x) }",
        "{\n  \"x\": 1\n}",
        "A",
    );
    assert_eq!(GraphQl::from_payload(&g.payload()), Some(g));
    assert_eq!(
        GraphQl::from_payload(r#"{"operationName":null,"variables":null,"query":"{ a }"}"#),
        Some(gql("{ a }", "", ""))
    );
}

#[test]
fn from_payload_indents_compact_variables_only_when_nothing_is_lost() {
    let read = |v: &str| {
        GraphQl::from_payload(&format!(r#"{{"query":"{{ a }}","variables":{v}}}"#))
            .unwrap()
            .variables
    };
    assert_eq!(read(r#"{"b":1,"a":2}"#), "{\n  \"b\": 1,\n  \"a\": 2\n}");
    let big = r#"{"id":123456789012345678901234567890}"#;
    assert_eq!(read(big), big);
}

#[test]
fn from_payload_refuses_what_is_not_graphql() {
    for text in [
        r#"{"query":"shoes"}"#,
        r#"{"query":"query shoes"}"#,
        r#"{"query":"querying { a }"}"#,
        r#"{"query":{"match_all":{}}}"#,
        r#"{"query":"{ a }","size":10}"#,
        r#"{"query":"{ a }","extensions":{}}"#,
        r#"{"query":"{ a }","variables":[1]}"#,
        r#"[{"query":"{ a }"}]"#,
        "not json",
    ] {
        assert_eq!(GraphQl::from_payload(text), None, "{text}");
    }
}
