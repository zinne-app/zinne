mod common;

use common::schema;
use pretty_assertions::assert_eq;
use zinne_graphql::{Completions, complete};

/// Completes at the `^` in `query`.
fn at(query: &str) -> Completions {
    let offset = query.find('^').expect("no caret");
    complete(Some(&schema()), &query.replacen('^', "", 1), offset)
}

fn labels(query: &str) -> Vec<String> {
    at(query).items.into_iter().map(|i| i.label).collect()
}

/// The query once the first item is taken.
fn take_first(query: &str) -> String {
    let c = at(query);
    let mut text = query.replacen('^', "", 1);
    text.replace_range(c.replace, &c.items[0].insert);
    text
}

const USER: [&str; 6] = ["id", "name", "role", "friends", "at", "__typename"];

#[test]
fn fields_of_the_selected_type() {
    assert_eq!(labels("{ users { ^ } }"), USER);
    assert_eq!(labels("{ users { friends { friends { ^"), USER);
    assert_eq!(
        labels("query A { all: users(limit: 1) @include(if: true) { id ^"),
        USER
    );
    assert_eq!(labels("mutation { ^ }"), ["addUser", "__typename"]);
    assert_eq!(labels("{ search(text: \"\") { ^ } }"), ["__typename"]);
    assert_eq!(labels("{ search(text: \"\") { ... on User { ^ } } }"), USER);
    assert_eq!(labels("{ users { ... @include(if: true) { ^ } } }"), USER);
    assert_eq!(labels("{ users { x: ^ } }"), USER);
    assert_eq!(labels("fragment F on User { ^ }"), USER);
    // Unknown or without fields.
    assert_eq!(labels("{ nope { ^ } }"), [""; 0]);
    assert_eq!(labels("{ users { name { ^ } } }"), [""; 0]);
}

#[test]
fn an_earlier_mistake_does_not_get_in_the_way() {
    assert_eq!(labels("{ users(limit: ) { ^ } }"), USER);
    assert_eq!(labels("{ users(limit { ^ } }"), USER);
    assert_eq!(labels("{ users(role: \"x) \n { ^ } }"), USER);
    assert_eq!(labels("{ {{base}} users(limit: {{n}}) { ^ } }"), USER);
}

#[test]
fn the_word_so_far_filters() {
    let c = at("{ us^ }");
    let items: Vec<(&str, bool)> = c
        .items
        .iter()
        .map(|i| (i.label.as_str(), i.is_prefix))
        .collect();
    assert_eq!(items, [("users", true), ("user", true)]);
    assert_eq!(c.replace, 2..4);
    // The name's start first, then anywhere in it; case doesn't matter.
    assert_eq!(
        labels("{ users { E^ } }"),
        ["name", "role", "friends", "__typename"]
    );
    assert_eq!(
        labels("{ users { friends { NA^ } } }"),
        ["name", "__typename"]
    );
    assert_eq!(labels("{ user^ }"), ["user", "users"]);
    // Nothing is offered for a word that is complete.
    assert_eq!(labels("{ users { role^ } }"), [""; 0]);
    assert_eq!(take_first("{ us^ }"), "{ users }");
}

#[test]
fn deprecated_fields_come_last_and_say_why() {
    let c = at("{ ^ }");
    let old = c.items.last().unwrap();
    assert_eq!(old.label, "old");
    assert!(old.deprecated);
    assert_eq!(old.docs.as_deref(), Some("**Deprecated**: use `users`"));
    assert_eq!(c.items[0].detail.as_deref(), Some("[User!]!"));
    assert_eq!(c.items[0].docs.as_deref(), Some("Everyone"));
}

#[test]
fn arguments_not_given_yet() {
    assert_eq!(labels("{ users(^) }"), ["limit", "role", "filter", "ids"]);
    assert_eq!(labels("{ users(limit: 1, ^) }"), ["role", "filter", "ids"]);
    // What must be given comes first.
    assert_eq!(labels("mutation { addUser(^) }"), ["input", "notify"]);
    assert_eq!(labels("{ users @cached(^) }"), ["seconds"]);
    assert_eq!(take_first("{ users(l^) }"), "{ users(limit: ) }");
    assert_eq!(take_first("{ users(l^: 3) }"), "{ users(limit: 3) }");
    // Waiting for the `:`.
    assert_eq!(labels("{ users(limit ^) }"), [""; 0]);
}

#[test]
fn values_of_the_argument() {
    assert_eq!(labels("{ users(role: ^) }"), ["ADMIN", "MEMBER", "GUEST"]);
    assert!(at("{ users(role: ^) }").wants_word);
    assert_eq!(labels("{ search(active: ^) }"), ["true", "false"]);
    assert_eq!(labels("{ users(limit: ^) }"), [""; 0]);
    assert_eq!(
        labels("{ users(filter: {^}) }"),
        ["name", "role", "and", "since"]
    );
    assert_eq!(
        labels("{ users(filter: {name: \"a\", and: [{role: ^}]}) }"),
        ["ADMIN", "MEMBER", "GUEST"]
    );
    assert_eq!(
        labels("{ users(filter: {and: [{name: \"a\"}, {^}]}) }"),
        ["name", "role", "and", "since"]
    );
    // The object is closed: back to the arguments.
    assert_eq!(labels("{ users(filter: {}, ^) }"), ["limit", "role", "ids"]);
}

#[test]
fn variables() {
    let q = "query A($a: Int, $role: Role = ^) { users }";
    assert_eq!(labels(q), ["ADMIN", "MEMBER", "GUEST"]);
    assert_eq!(
        labels("query A($a: ^) { users }"),
        [
            "Role",
            "UserFilter",
            "NewUser",
            "DateTime",
            "Int",
            "Float",
            "String",
            "Boolean",
            "ID"
        ]
    );
    assert_eq!(labels("query A($a: [Ne^"), ["NewUser"]);
    let q = "query A($n: Int, $r: Role) { users(limit: $^) } query B($z: Int) { old }";
    assert_eq!(labels(q), ["$n", "$r"]);
    assert_eq!(
        labels("query A($n: Int) { users(role: ^) }"),
        ["ADMIN", "MEMBER", "$n", "GUEST"]
    );
    assert_eq!(
        take_first("query A($num: Int) { users(limit: $n^) }"),
        "query A($num: Int) { users(limit: $num) }"
    );
    // A fragment may be used by any operation.
    let q = "query A($n: Int) { old } query B($z: Int) { old } fragment F on User { friends(first: $^) }";
    assert_eq!(labels(q), ["$n", "$z"]);
    // Naming a new one.
    assert_eq!(labels("query A($^) { users }"), [""; 0]);
}

#[test]
fn fragments_and_types() {
    let q = "{ users { ...^ } } fragment U on User { id } fragment R on Robot { model }";
    assert_eq!(labels(q), ["on", "U"]);
    assert_eq!(labels("{ users { ... on ^ } }"), ["Node", "User", "Hit"]);
    assert_eq!(labels("fragment F ^"), ["on"]);
    let on = labels("fragment F on ^");
    assert_eq!(
        on,
        ["Query", "Mutation", "Node", "User", "Post", "Robot", "Hit"]
    );
}

#[test]
fn directives_that_a_query_can_have() {
    assert_eq!(labels("{ users @^ }"), ["@cached", "@include", "@skip"]);
    assert_eq!(take_first("{ users @in^ }"), "{ users @include }");
}

#[test]
fn definitions() {
    assert_eq!(labels("^"), ["query", "mutation", "fragment"]);
    assert_eq!(labels("{ old } m^"), ["mutation", "fragment"]);
    let c = complete(None, "", 0);
    assert_eq!(c.items.len(), 4);
    assert!(complete(None, "{ a }", 3).items.is_empty());
}

#[test]
fn nothing_in_comments_strings_and_zinne_variables() {
    assert_eq!(labels("{ users { # ^"), [""; 0]);
    assert_eq!(labels("{ user(id: \"^"), [""; 0]);
    assert_eq!(labels("{ user(id: {{us^"), [""; 0]);
}

/// Every prefix of a query, and every caret in it, has some answer.
#[test]
fn takes_any_text() {
    let q = "query A($a: [ID!]! = [\"é\"], $b: Int) @x(a: {b: [1.5e-3]}) { u: users(ids: $a, \
             filter: {and: [{name: \"\"\"b\"\"\"}]}) { ...F ... on User { id } {{v}} } } \
             fragment F on User { at } # end";
    let schema = schema();
    for (cut, _) in q.char_indices() {
        for text in [&q[..cut], &q[cut..]] {
            for (caret, _) in text.char_indices() {
                complete(Some(&schema), text, caret);
            }
            complete(Some(&schema), text, text.len());
            zinne_graphql::analyze(Some(&schema), text, "", "");
        }
    }
    for deep in ["{a", "{a(b:[", "{a(b:{c:", "query(", "query($a:[", "}", ")"] {
        let text = deep.repeat(20_000);
        zinne_graphql::analyze(Some(&schema), &text, "", "");
    }
}
