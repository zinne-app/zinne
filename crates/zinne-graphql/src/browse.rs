//! A schema as pages to read: the list of types, a type, a field.

use zinne_core::graphql_schema::{InputValue, Schema, Type};

use crate::analyze::{Symbol, kind_word};
use crate::parser::OperationKind;
use crate::schema_ext::{field, root_type};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Page {
    /// The operations and every type.
    Schema,
    Type(String),
    Field {
        ty: String,
        field: String,
    },
}

/// A line of a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Heading(&'static str),
    Entry(Entry),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// Its type, or what kind of type it is.
    pub detail: String,
    /// The start of its description.
    pub note: String,
    pub deprecated: bool,
    /// The page about it; `None` when there is no more to say.
    pub page: Option<Page>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Content {
    pub title: String,
    /// Markdown: the declaration of what the page is about, and its docs.
    pub docs: String,
    pub lines: Vec<Line>,
}

/// `page` of `schema`; `None` when the schema has no such thing.
pub fn browse(schema: &Schema, page: &Page) -> Option<Content> {
    match page {
        Page::Schema => Some(overview(schema)),
        Page::Type(name) => Some(type_page(schema, schema.type_named(name)?)),
        Page::Field { ty, field: name } => {
            let ty = schema.type_named(ty)?;
            let f = field(ty, name)?;
            let mut lines = Vec::new();
            let args = f.args.iter().map(|a| argument(a, Symbol::Argument(a)));
            section(&mut lines, "Arguments", args);
            let of = schema.type_named(f.ty.name());
            section(&mut lines, "Type", of.map(type_entry));
            Some(Content {
                title: format!("{}.{}", ty.name, f.name),
                docs: Symbol::Field(ty, f).markdown(),
                lines,
            })
        }
    }
}

/// The types, fields and enum values whose name holds `text`, those that
/// start with it first.
pub fn search(schema: &Schema, text: &str) -> Vec<Entry> {
    let text = text.trim().to_ascii_lowercase();
    // How well `name` matches: smaller is better.
    let rank = |name: &str| {
        let name = name.to_ascii_lowercase();
        match name.find(&text)? {
            0 if name.len() == text.len() => Some(0),
            0 => Some(1),
            _ => Some(2),
        }
    };
    let mut found: Vec<(u8, Entry)> = Vec::new();
    for ty in listed(schema) {
        found.extend(rank(&ty.name).map(|r| (r, type_entry(ty))));
        let qualified = |name: &str| format!("{}.{name}", ty.name);
        // `user.na` finds `User.name`.
        let member = |name: &str| match text.contains('.') {
            true => rank(&qualified(name)),
            false => rank(name),
        };
        for f in &ty.fields {
            let mut entry = field_entry(ty, f);
            entry.name = qualified(&f.name);
            found.extend(member(&f.name).map(|r| (r, entry)));
        }
        let page = || Some(Page::Type(ty.name.clone()));
        for v in &ty.input_fields {
            let mut entry = argument(v, Symbol::InputField(ty, v));
            entry.name = qualified(&v.name);
            entry.page = page();
            found.extend(member(&v.name).map(|r| (r, entry)));
        }
        for v in &ty.enum_values {
            let symbol = Symbol::EnumValue(ty, v);
            let entry = entry(qualified(&v.name), "value".into(), symbol, page());
            found.extend(member(&v.name).map(|r| (r, entry)));
        }
    }
    // Stable, so the schema's own order is kept within a rank.
    found.sort_by_key(|(rank, _)| *rank);
    found.into_iter().map(|(_, entry)| entry).collect()
}

/// The types worth listing: not those introspection adds.
fn listed(schema: &Schema) -> impl Iterator<Item = &Type> {
    schema.types.iter().filter(|t| !t.name.starts_with("__"))
}

fn overview(schema: &Schema) -> Content {
    let mut lines = Vec::new();
    let operations = [
        ("query", OperationKind::Query),
        ("mutation", OperationKind::Mutation),
        ("subscription", OperationKind::Subscription),
    ];
    let roots = operations.into_iter().filter_map(|(word, kind)| {
        let ty = root_type(schema, kind)?;
        Some(Entry {
            name: word.into(),
            detail: ty.name.clone(),
            ..type_entry(ty)
        })
    });
    section(&mut lines, "Operations", roots);
    let mut types: Vec<&Type> = listed(schema).collect();
    types.sort_by_key(|t| t.name.to_ascii_lowercase());
    section(&mut lines, "Types", types.into_iter().map(type_entry));
    Content {
        title: "Schema".into(),
        docs: String::new(),
        lines,
    }
}

fn type_page(schema: &Schema, ty: &Type) -> Content {
    let mut lines = Vec::new();
    let fields = ty.fields.iter().map(|f| field_entry(ty, f));
    section(&mut lines, "Fields", fields);
    let inputs = ty.input_fields.iter();
    let inputs = inputs.map(|v| argument(v, Symbol::InputField(ty, v)));
    section(&mut lines, "Input Fields", inputs);
    let values = ty.enum_values.iter();
    let values = values.map(|v| {
        entry(
            v.name.clone(),
            String::new(),
            Symbol::EnumValue(ty, v),
            None,
        )
    });
    section(&mut lines, "Values", values);
    let named = |list: &[zinne_core::graphql_schema::Named]| -> Vec<Entry> {
        let types = list.iter().filter_map(|n| schema.type_named(&n.name));
        types.map(type_entry).collect()
    };
    section(&mut lines, "Implements", named(&ty.interfaces));
    section(&mut lines, "Possible Types", named(&ty.possible_types));
    let users = listed(schema).flat_map(|user| {
        let fields = user.fields.iter().filter(|f| f.ty.name() == ty.name);
        fields.map(move |f| Entry {
            name: format!("{}.{}", user.name, f.name),
            ..field_entry(user, f)
        })
    });
    section(&mut lines, "Returned By", users);
    Content {
        title: ty.name.clone(),
        docs: Symbol::Type(ty).markdown(),
        lines,
    }
}

/// Adds the entries under a heading, or nothing when there are none.
fn section(lines: &mut Vec<Line>, heading: &'static str, entries: impl IntoIterator<Item = Entry>) {
    let mut entries = entries.into_iter().map(Line::Entry).peekable();
    if entries.peek().is_some() {
        lines.push(Line::Heading(heading));
        lines.extend(entries);
    }
}

fn entry(name: String, detail: String, symbol: Symbol, page: Option<Page>) -> Entry {
    let first = symbol.description().and_then(|d| d.lines().next());
    Entry {
        name,
        detail,
        note: first.unwrap_or_default().trim().to_string(),
        deprecated: symbol.deprecated().is_some(),
        page,
    }
}

fn type_entry(ty: &Type) -> Entry {
    let page = Page::Type(ty.name.clone());
    let kind = kind_word(ty.kind).to_string();
    entry(ty.name.clone(), kind, Symbol::Type(ty), Some(page))
}

fn field_entry(ty: &Type, f: &zinne_core::graphql_schema::Field) -> Entry {
    let page = Page::Field {
        ty: ty.name.clone(),
        field: f.name.clone(),
    };
    let name = match f.args.is_empty() {
        true => f.name.clone(),
        false => format!("{}(…)", f.name),
    };
    entry(name, f.ty.to_string(), Symbol::Field(ty, f), Some(page))
}

/// An argument or input field, which leads to its type.
fn argument(value: &InputValue, symbol: Symbol) -> Entry {
    let detail = match &value.default_value {
        Some(default) => format!("{} = {default}", value.ty),
        None => value.ty.to_string(),
    };
    let page = Page::Type(value.ty.name().to_string());
    entry(value.name.clone(), detail, symbol, Some(page))
}
