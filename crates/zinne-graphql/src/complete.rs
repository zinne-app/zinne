//! What can come next at the caret.

use std::ops::Range;

use zinne_core::graphql_schema::{InputValue, Schema, Type, TypeKind, TypeRef};

use crate::analyze::Symbol;
use crate::lexer::is_name_byte;
use crate::parser::{
    Argument, Definition, Directive, Document, Fragment, Group, Operation, Selection, Value,
    ValueKind, VariableDef, parse,
};
use crate::schema_ext::{field, input, is_composite, is_input, is_required, overlap, root_type};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemKind {
    Keyword,
    Field,
    Argument,
    EnumValue,
    Type,
    Variable,
    Fragment,
    Directive,
    Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub kind: ItemKind,
    /// What replaces the word at the caret.
    pub insert: String,
    /// Its type, shown after the label.
    pub detail: Option<String>,
    /// Markdown.
    pub docs: Option<String>,
    pub deprecated: bool,
    /// The label starts with the word typed so far.
    pub is_prefix: bool,
}

impl Item {
    fn new(kind: ItemKind, label: impl Into<String>) -> Item {
        let label = label.into();
        Item {
            insert: label.clone(),
            label,
            kind,
            detail: None,
            docs: None,
            deprecated: false,
            is_prefix: true,
        }
    }

    fn detail(mut self, detail: impl Into<String>) -> Item {
        self.detail = Some(detail.into());
        self
    }

    fn of(kind: ItemKind, label: &str, symbol: Symbol) -> Item {
        let reason = symbol.deprecated();
        let docs: Vec<String> = [
            symbol.description().map(str::to_string),
            reason.map(|r| match r {
                "" => "**Deprecated**".to_string(),
                r => format!("**Deprecated**: {r}"),
            }),
        ]
        .into_iter()
        .flatten()
        .collect();
        Item {
            docs: (!docs.is_empty()).then(|| docs.join("\n\n")),
            deprecated: reason.is_some(),
            ..Item::new(kind, label)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completions {
    /// The bytes an item replaces: the word before the caret, with its `$`
    /// or `@`.
    pub replace: Range<usize>,
    pub items: Vec<Item>,
    /// The caret is where a value or a type goes, so the menu may open
    /// before a word is started.
    pub wants_word: bool,
}

/// What can replace the word that ends at byte `offset` of `query`.
/// Without a schema only what the query itself declares is known.
pub fn complete(schema: Option<&Schema>, query: &str, offset: usize) -> Completions {
    let mut start = offset;
    while start > 0 && is_name_byte(query.as_bytes()[start - 1]) {
        start -= 1;
    }
    let sigil = query[..start]
        .chars()
        .next_back()
        .filter(|c| matches!(c, '$' | '@'));
    start -= usize::from(sigil.is_some());
    let word = &query[start..offset];

    let before = parse(&query[..start]);
    let mut c = Completer {
        schema,
        whole: query,
        before: &before,
        colon_follows: query[offset..].trim_start().starts_with(':'),
        items: Vec::new(),
        wants_word: false,
    };
    if !before.ends_inside {
        match sigil {
            Some('@') => c.directives(),
            Some(_) if in_variable_defs(&before) => {}
            Some(_) => c.variables(),
            None => c.document(&before),
        }
    }
    let mut items = c.items;
    let lower = word.to_ascii_lowercase();
    items.retain_mut(|i| {
        let label = i.label.to_ascii_lowercase();
        i.is_prefix = label.starts_with(&lower);
        i.is_prefix || label.contains(&lower)
    });
    // Stable: the schema's own order is kept within each group. The whole
    // word comes first, so taking it doesn't turn `user` into `users`.
    items.sort_by_key(|i| (i.label != word, !i.is_prefix, i.deprecated));
    // Nothing left to complete.
    if let [only] = &items[..]
        && only.insert == word
    {
        items.clear();
    }
    Completions {
        replace: start..offset,
        items,
        wants_word: c.wants_word,
    }
}

fn last_operation(doc: &Document) -> Option<&Operation> {
    match doc.definitions.last()? {
        Definition::Operation(op) => Some(op),
        Definition::Fragment(_) => None,
    }
}

fn in_variable_defs(doc: &Document) -> bool {
    last_operation(doc).is_some_and(|op| {
        // In a default value `$` means nothing either.
        op.selection.is_none() && op.variables.as_ref().is_some_and(|v| !v.closed)
    })
}

/// The part of `group` still being written; `None` once it is closed.
fn open<T>(group: Option<&Group<T>>) -> Option<&Group<T>> {
    group.filter(|g| !g.closed)
}

struct Completer<'a> {
    schema: Option<&'a Schema>,
    whole: &'a str,
    /// The query up to the caret's word.
    before: &'a Document,
    /// The caret's word already has its `:`.
    colon_follows: bool,
    items: Vec<Item>,
    wants_word: bool,
}

impl<'a> Completer<'a> {
    fn keyword(&mut self, word: &str) {
        self.items.push(Item::new(ItemKind::Keyword, word));
    }

    fn type_of(&self, ty: &TypeRef) -> Option<&'a Type> {
        self.schema?.type_named(ty.name())
    }

    fn document(&mut self, doc: &Document) {
        match doc.definitions.last() {
            Some(Definition::Operation(op)) => {
                if let Some(vars) = open(op.variables.as_ref()) {
                    self.variable_defs(vars);
                } else if let Some(args) = open_directive(&op.directives) {
                    self.directive_arguments(args);
                } else if let Some(selection) = &op.selection {
                    let root = self.schema.and_then(|s| root_type(s, op.kind));
                    self.definition(root, selection);
                }
            }
            Some(Definition::Fragment(f)) => self.fragment(f),
            None => self.top_level(),
        }
    }

    fn definition(&mut self, ty: Option<&'a Type>, selection: &Group<Selection>) {
        if selection.closed {
            self.top_level();
        } else {
            self.selections(ty, selection);
        }
    }

    fn top_level(&mut self) {
        self.keyword("query");
        let has = |found: fn(&Schema) -> bool| self.schema.is_none_or(found);
        let (mutation, subscription) = (
            has(|s| s.mutation_type.is_some()),
            has(|s| s.subscription_type.is_some()),
        );
        if mutation {
            self.keyword("mutation");
        }
        if subscription {
            self.keyword("subscription");
        }
        self.keyword("fragment");
    }

    fn fragment(&mut self, f: &Fragment) {
        if let Some(args) = open_directive(&f.directives) {
            self.directive_arguments(args);
        } else if let Some(selection) = &f.selection {
            let on = f.condition.as_ref();
            let ty = on.and_then(|c| self.schema?.type_named(&c.text));
            self.definition(ty, selection);
        } else if f.on && f.condition.is_none() {
            self.types(is_composite);
        } else if !f.on && f.name.is_some() {
            self.keyword("on");
        }
    }

    fn types(&mut self, wanted: impl Fn(&Type) -> bool) {
        self.wants_word = true;
        for ty in self.schema.iter().flat_map(|s| &s.types) {
            if wanted(ty) && !ty.name.starts_with("__") {
                self.items.push(
                    Item::of(ItemKind::Type, &ty.name, Symbol::Type(ty))
                        .detail(crate::analyze::kind_word(ty.kind)),
                );
            }
        }
    }

    fn variable_defs(&mut self, vars: &Group<VariableDef>) {
        let Some(var) = vars.items.last() else {
            return;
        };
        if let Some(args) = open_directive(&var.directives) {
            self.directive_arguments(args);
        } else if var.colon && var.ty.is_none() {
            self.types(is_input);
        } else if let Some(used) = var.ty.as_ref().filter(|_| var.equals) {
            match &var.default {
                None => self.values(Some(&used.ty)),
                Some(v) if is_open(v) => self.inside(v, Some(&used.ty)),
                Some(_) => {}
            }
        }
    }

    fn selections(&mut self, ty: Option<&'a Type>, group: &Group<Selection>) {
        match group.items.last() {
            Some(Selection::Field(f)) => {
                let def = f.name.as_ref().and_then(|n| field(ty?, &n.text));
                if let Some(selection) = open(f.selection.as_ref()) {
                    let inner = def.and_then(|d| self.type_of(&d.ty));
                    return self.selections(inner, selection);
                }
                if let Some(args) = open(f.args.as_ref()) {
                    return self.arguments(def.map(|d| &d.args[..]), args);
                }
                if let Some(args) = open_directive(&f.directives) {
                    return self.directive_arguments(args);
                }
            }
            Some(Selection::Spread { name: None, .. }) => return self.spread(ty),
            Some(Selection::Spread { directives, .. }) => {
                if let Some(args) = open_directive(directives) {
                    return self.directive_arguments(args);
                }
            }
            Some(Selection::Inline {
                on,
                condition,
                directives,
                selection,
            }) => {
                if let Some(selection) = open(selection.as_ref()) {
                    let inner = match condition {
                        Some(c) => self.schema.and_then(|s| s.type_named(&c.text)),
                        None => ty,
                    };
                    return self.selections(inner, selection);
                }
                if let Some(args) = open_directive(directives) {
                    return self.directive_arguments(args);
                }
                if *on && condition.is_none() {
                    return self
                        .types(|t| is_composite(t) && ty.is_none_or(|parent| overlap(parent, t)));
                }
                // `... on User` wants its `{`.
                if selection.is_none() {
                    return;
                }
            }
            None => {}
        }
        self.fields(ty);
    }

    fn fields(&mut self, ty: Option<&'a Type>) {
        let Some(ty) = ty.filter(|t| is_composite(t)) else {
            return;
        };
        for f in &ty.fields {
            self.items.push(
                Item::of(ItemKind::Field, &f.name, Symbol::Field(ty, f)).detail(f.ty.to_string()),
            );
        }
        self.items
            .push(Item::of(ItemKind::Field, "__typename", Symbol::Typename).detail("String!"));
    }

    /// After `...`: `on`, or a fragment that fits.
    fn spread(&mut self, ty: Option<&'a Type>) {
        self.keyword("on");
        for def in &parse(self.whole).definitions {
            let Definition::Fragment(f) = def else {
                continue;
            };
            let (Some(name), Some(on)) = (&f.name, &f.condition) else {
                continue;
            };
            let on_type = self.schema.and_then(|s| s.type_named(&on.text));
            let fits = match (ty, on_type) {
                (Some(ty), Some(on)) => overlap(ty, on),
                _ => true,
            };
            if fits && !name.template {
                self.items.push(
                    Item::new(ItemKind::Fragment, &name.text).detail(format!("on {}", on.text)),
                );
            }
        }
    }

    fn directives(&mut self) {
        let executable = |location: &String| {
            matches!(
                location.as_str(),
                "QUERY"
                    | "MUTATION"
                    | "SUBSCRIPTION"
                    | "FIELD"
                    | "FRAGMENT_DEFINITION"
                    | "FRAGMENT_SPREAD"
                    | "INLINE_FRAGMENT"
                    | "VARIABLE_DEFINITION"
            )
        };
        for d in self.schema.iter().flat_map(|s| &s.directives) {
            if d.locations.iter().any(executable) {
                let label = format!("@{}", d.name);
                self.items
                    .push(Item::of(ItemKind::Directive, &label, Symbol::Directive(d)));
            }
        }
    }

    fn directive_arguments(&mut self, (name, args): (&str, &Group<Argument>)) {
        let def = self
            .schema
            .and_then(|s| s.directives.iter().find(|d| d.name == name));
        self.arguments(def.map(|d| &d.args[..]), args);
    }

    fn arguments(&mut self, defs: Option<&'a [InputValue]>, args: &Group<Argument>) {
        self.pairs(defs, args, |v| (Symbol::Argument(v), ItemKind::Argument));
    }

    /// The arguments of a field, or the fields of an object value.
    fn pairs(
        &mut self,
        defs: Option<&'a [InputValue]>,
        group: &Group<Argument>,
        symbol: impl Fn(&'a InputValue) -> (Symbol<'a>, ItemKind),
    ) {
        if let Some(last) = group.items.last() {
            let def = defs.and_then(|d| input(d, &last.name.text));
            match &last.value {
                _ if !last.colon => return,
                None => return self.values(def.map(|d| &d.ty)),
                Some(v) if is_open(v) => return self.inside(v, def.map(|d| &d.ty)),
                Some(_) => {}
            }
        }
        for def in defs.unwrap_or_default() {
            if group.items.iter().any(|a| a.name.text == def.name) {
                continue;
            }
            let (symbol, kind) = symbol(def);
            let mut item = Item::of(kind, &def.name, symbol).detail(def.ty.to_string());
            if !self.colon_follows {
                item.insert = format!("{}: ", def.name);
            }
            self.items.push(item);
        }
        // What must be given comes first.
        let defs = defs.unwrap_or_default();
        self.items
            .sort_by_key(|i| !input(defs, &i.label).is_some_and(is_required));
    }

    /// The caret is inside the list or object `value`, where `ty` goes.
    fn inside(&mut self, value: &Value, ty: Option<&TypeRef>) {
        match &value.kind {
            ValueKind::List(items) => {
                let of = ty.map(|t| match nullable(t) {
                    TypeRef::List(of) => of,
                    other => other,
                });
                match items.items.last() {
                    Some(last) if is_open(last) => self.inside(last, of),
                    _ => self.values(of),
                }
            }
            ValueKind::Object(fields) => {
                let ty = ty.and_then(|t| self.type_of(t));
                let defs = ty.map(|t| &t.input_fields[..]);
                self.pairs(defs, fields, |v| {
                    let ty = ty.expect("its fields are being listed");
                    (Symbol::InputField(ty, v), ItemKind::Argument)
                });
            }
            _ => {}
        }
    }

    fn values(&mut self, ty: Option<&TypeRef>) {
        self.wants_word = true;
        let named = ty.and_then(|t| self.type_of(t));
        if let Some(named) = named {
            match named.kind {
                TypeKind::Enum => {
                    for v in &named.enum_values {
                        self.items.push(Item::of(
                            ItemKind::EnumValue,
                            &v.name,
                            Symbol::EnumValue(named, v),
                        ));
                    }
                }
                TypeKind::Scalar if named.name == "Boolean" => {
                    self.items.push(Item::new(ItemKind::Value, "true"));
                    self.items.push(Item::new(ItemKind::Value, "false"));
                }
                _ => {}
            }
        }
        // A default value can't use variables.
        if !in_variable_defs(self.before) {
            self.variables();
        }
    }

    /// The variables the caret's operation declares; in a fragment, those
    /// of every operation.
    fn variables(&mut self) {
        let whole = parse(self.whole);
        let own = last_operation(self.before);
        let all = whole.definitions.iter().filter_map(|d| match d {
            Definition::Operation(op) => Some(op),
            Definition::Fragment(_) => None,
        });
        let operations: Vec<&Operation> = match own {
            Some(op) => vec![op],
            None => all.collect(),
        };
        for var in operations
            .iter()
            .flat_map(|op| &op.variables)
            .flat_map(|v| &v.items)
        {
            let Some(name) = var.name.as_ref().filter(|n| !n.template) else {
                continue;
            };
            let label = format!("${}", name.text);
            if self.items.iter().any(|i| i.label == label) {
                continue;
            }
            let mut item = Item::new(ItemKind::Variable, label);
            item.detail = var.ty.as_ref().map(|t| t.ty.to_string());
            self.items.push(item);
        }
    }
}

fn nullable(ty: &TypeRef) -> &TypeRef {
    match ty {
        TypeRef::NonNull(of) => of,
        other => other,
    }
}

fn is_open(value: &Value) -> bool {
    match &value.kind {
        ValueKind::List(items) => !items.closed,
        ValueKind::Object(fields) => !fields.closed,
        _ => false,
    }
}

/// The arguments being written of the last directive, with its name.
fn open_directive(directives: &[Directive]) -> Option<(&str, &Group<Argument>)> {
    let last = directives.last()?;
    Some((&last.name.as_ref()?.text, open(last.args.as_ref())?))
}
