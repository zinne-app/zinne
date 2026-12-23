mod common;

use common::schema;
use pretty_assertions::assert_eq;
use zinne_graphql::{Entry, Line, Page, browse, search};

/// The page's lines as text, headings with a `#`.
fn lines(page: Page) -> Vec<String> {
    let content = browse(&schema(), &page).unwrap();
    let line = |l| match l {
        Line::Heading(h) => format!("# {h}"),
        Line::Entry(e) => format!("{}: {}", e.name, e.detail),
    };
    content.lines.into_iter().map(line).collect()
}

fn ty(name: &str) -> Page {
    Page::Type(name.into())
}

fn field(ty: &str, field: &str) -> Page {
    Page::Field {
        ty: ty.into(),
        field: field.into(),
    }
}

#[test]
fn the_schema_lists_its_operations_and_types() {
    let all = lines(Page::Schema);
    assert_eq!(
        all[..5],
        [
            "# Operations",
            "query: Query",
            "mutation: Mutation",
            "# Types",
            "Boolean: scalar"
        ]
    );
    assert!(all.contains(&"Hit: union".to_string()));
}

#[test]
fn a_type_and_where_it_is_used() {
    assert_eq!(
        lines(ty("User")),
        [
            "# Fields",
            "id: ID!",
            "name: String",
            "role: Role!",
            "friends(…): [User!]",
            "at: DateTime",
            "# Implements",
            "Node: interface",
            "# Returned By",
            "Query.users: [User!]!",
            "Query.user: User",
            "Mutation.addUser: User!",
            "User.friends: [User!]",
            "Post.author: User",
        ]
    );
    let user = browse(&schema(), &ty("User")).unwrap();
    assert_eq!(user.title, "User");
    assert!(user.docs.starts_with("`type User`\n\nSomeone with"));
    assert_eq!(
        lines(ty("Hit"))[..3],
        ["# Possible Types", "User: type", "Post: type"]
    );
    assert_eq!(lines(ty("Role"))[..2], ["# Values", "ADMIN: "]);
    assert_eq!(lines(ty("NewUser"))[2], "role: Role = MEMBER");
    assert_eq!(browse(&schema(), &ty("Nope")), None);
}

#[test]
fn a_field_shows_its_arguments_and_type() {
    assert_eq!(
        lines(field("Query", "search")),
        [
            "# Arguments",
            "text: String!",
            "active: Boolean",
            "# Type",
            "Hit: union"
        ]
    );
    let old = browse(&schema(), &field("Query", "old")).unwrap();
    assert_eq!(old.title, "Query.old");
    assert!(old.docs.contains("**Deprecated**"));
    assert_eq!(browse(&schema(), &field("Query", "nope")), None);
}

#[test]
fn every_page_leads_somewhere() {
    let s = schema();
    let mut next = vec![Page::Schema];
    let mut seen = Vec::new();
    while let Some(page) = next.pop() {
        if seen.contains(&page) {
            continue;
        }
        let content = browse(&s, &page).unwrap_or_else(|| panic!("no page {page:?}"));
        for line in content.lines {
            if let Line::Entry(Entry { page: Some(p), .. }) = line {
                next.push(p);
            }
        }
        seen.push(page);
    }
    assert!(seen.len() > 30, "{}", seen.len());
}

#[test]
fn search_finds_types_and_members() {
    let names = |text: &str| -> Vec<String> {
        let found = search(&schema(), text).into_iter();
        found.map(|e| e.name).collect()
    };
    // The name itself, then names that start with it, then the rest.
    let user = names("user");
    assert_eq!(user[..2], ["Query.user", "User"]);
    assert!(user[2..].contains(&"UserFilter".to_string()));
    assert_eq!(user.last().unwrap(), "NewUser");
    assert_eq!(names("guest"), ["Role.GUEST"]);
    assert_eq!(names("user.na"), ["User.name", "NewUser.name"]);
    assert_eq!(names("zzz"), [""; 0]);
    let hits = search(&schema(), "guest");
    assert_eq!(hits[0].page, Some(ty("Role")));
    assert!(hits[0].deprecated);
}
