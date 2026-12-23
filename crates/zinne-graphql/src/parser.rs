//! A parser that takes any text. It reports what is wrong but always gives
//! a tree, whose parts may be missing: `users(limit:` is a field with an
//! argument that has no value yet. Completion relies on that, reading only
//! the text before the caret.

use crate::lexer::{Kind, Lexed, Span, Token, lex};
use zinne_core::graphql_schema::TypeRef;

/// Deeper nesting is refused rather than risking the stack.
const MAX_DEPTH: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct Name {
    pub text: String,
    pub span: Span,
    /// A `{{var}}` stands here, so the name isn't known.
    pub template: bool,
}

pub struct Document {
    pub definitions: Vec<Definition>,
    /// The first thing that isn't GraphQL. Later ones mostly follow from it.
    pub error: Option<(Span, String)>,
    /// A `{{var}}` stands where it may add anything.
    pub uncertain: bool,
    pub ends_inside: bool,
}

pub enum Definition {
    Operation(Operation),
    Fragment(Fragment),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationKind {
    Query,
    Mutation,
    Subscription,
}

pub struct Operation {
    pub kind: OperationKind,
    /// The keyword, or the `{` of a query without one.
    pub span: Span,
    pub name: Option<Name>,
    pub variables: Option<Group<VariableDef>>,
    pub directives: Vec<Directive>,
    pub selection: Option<Group<Selection>>,
}

pub struct Fragment {
    pub name: Option<Name>,
    /// `on` was read.
    pub on: bool,
    pub condition: Option<Name>,
    pub directives: Vec<Directive>,
    pub selection: Option<Group<Selection>>,
}

/// What is between a pair of brackets.
#[derive(Clone, Debug, PartialEq)]
pub struct Group<T> {
    pub items: Vec<T>,
    /// The closing bracket was read.
    pub closed: bool,
}

pub struct VariableDef {
    pub name: Option<Name>,
    pub colon: bool,
    pub ty: Option<TypeUse>,
    /// `=` was read.
    pub equals: bool,
    pub default: Option<Value>,
    pub directives: Vec<Directive>,
}

pub struct TypeUse {
    pub ty: TypeRef,
    pub name: Name,
}

pub struct Directive {
    pub name: Option<Name>,
    pub args: Option<Group<Argument>>,
}

pub enum Selection {
    Field(Field),
    Spread {
        /// `None` after a bare `...`.
        name: Option<Name>,
        directives: Vec<Directive>,
    },
    Inline {
        on: bool,
        condition: Option<Name>,
        directives: Vec<Directive>,
        selection: Option<Group<Selection>>,
    },
}

pub struct Field {
    /// `None` after `alias:`.
    pub name: Option<Name>,
    pub args: Option<Group<Argument>>,
    pub directives: Vec<Directive>,
    pub selection: Option<Group<Selection>>,
}

/// An argument, or a field of an object value.
#[derive(Clone, Debug, PartialEq)]
pub struct Argument {
    pub name: Name,
    pub colon: bool,
    pub value: Option<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Value {
    pub span: Span,
    pub kind: ValueKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ValueKind {
    Variable(Option<Name>),
    Int,
    Float,
    Str,
    Bool,
    Null,
    Enum(Name),
    List(Group<Value>),
    Object(Group<Argument>),
    Template,
}

/// What running `query` would do: the kind of the operation called `name`,
/// or of the only one when `name` is blank. `None` when that names none.
pub fn operation_kind(query: &str, name: &str) -> Option<OperationKind> {
    let name = name.trim();
    let document = parse(query);
    let mut operations = document.definitions.iter().filter_map(|d| match d {
        Definition::Operation(o) => Some(o),
        Definition::Fragment(_) => None,
    });
    if !name.is_empty() {
        return operations
            .find(|o| o.name.as_ref().is_some_and(|n| n.text == name))
            .map(|o| o.kind);
    }
    let only = operations.next()?;
    operations.next().is_none().then_some(only.kind)
}

pub fn parse(src: &str) -> Document {
    let Lexed {
        tokens,
        ends_inside,
    } = lex(src);
    let mut p = Parser {
        src,
        tokens,
        at: 0,
        depth: 0,
        error: None,
        uncertain: false,
    };
    let definitions = p.definitions();
    Document {
        definitions,
        error: p.error,
        uncertain: p.uncertain,
        ends_inside,
    }
}

struct Parser<'a> {
    src: &'a str,
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
    error: Option<(Span, String)>,
    uncertain: bool,
}

impl Parser<'_> {
    fn kind(&self) -> Option<Kind> {
        self.tokens.get(self.at).map(|t| t.kind)
    }

    fn is(&self, c: u8) -> bool {
        self.kind() == Some(Kind::Punct(c))
    }

    fn text(&self) -> &str {
        self.tokens
            .get(self.at)
            .map_or("", |t| &self.src[t.span.clone()])
    }

    /// The next token's span; the last character's at the end.
    fn span(&self) -> Span {
        match self.tokens.get(self.at) {
            Some(t) => t.span.clone(),
            None => self.tokens.last().map_or(0..0, |t| {
                let last = self.src[t.span.clone()].chars().next_back();
                t.span.end - last.map_or(0, char::len_utf8)..t.span.end
            }),
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        let found = self.is(c);
        self.at += usize::from(found);
        found
    }

    fn expected(&mut self, what: &str) {
        if self.error.is_some() {
            return;
        }
        let message = match self.kind() {
            None => format!("Expected {what}"),
            Some(Kind::Bad) if self.text().starts_with('"') => "The string isn't closed".into(),
            Some(_) => format!("Expected {what}, found `{}`", self.text()),
        };
        self.error = Some((self.span(), message));
    }

    /// Reports the next token and passes it, so loops always advance.
    fn skip(&mut self, what: &str) {
        if self.kind() == Some(Kind::Template) {
            self.uncertain = true;
        } else {
            self.expected(what);
        }
        self.at += 1;
    }

    fn name(&mut self) -> Option<Name> {
        let template = match self.kind()? {
            Kind::Name => false,
            Kind::Template => true,
            _ => return None,
        };
        let name = Name {
            text: self.text().to_string(),
            span: self.span(),
            template,
        };
        self.at += 1;
        Some(name)
    }

    fn keyword(&mut self, word: &str) -> bool {
        let found = self.kind() == Some(Kind::Name) && self.text() == word;
        self.at += usize::from(found);
        found
    }

    /// Runs `f` one level deeper; `None` when that is too deep, which ends
    /// the parse.
    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> Option<T> {
        if self.depth == MAX_DEPTH {
            self.expected("less nesting");
            self.at = self.tokens.len();
            return None;
        }
        self.depth += 1;
        let out = f(self);
        self.depth -= 1;
        Some(out)
    }

    fn definitions(&mut self) -> Vec<Definition> {
        let mut out = Vec::new();
        while self.kind().is_some() {
            let span = self.span();
            let kind = match self.text() {
                "query" => OperationKind::Query,
                "mutation" => OperationKind::Mutation,
                "subscription" => OperationKind::Subscription,
                "{" => {
                    out.push(Definition::Operation(Operation {
                        kind: OperationKind::Query,
                        span,
                        name: None,
                        variables: None,
                        directives: Vec::new(),
                        selection: self.selection_set(),
                    }));
                    continue;
                }
                "fragment" => {
                    self.at += 1;
                    out.push(Definition::Fragment(self.fragment()));
                    continue;
                }
                _ => {
                    self.skip("a query, mutation, subscription or fragment");
                    continue;
                }
            };
            self.at += 1;
            out.push(Definition::Operation(Operation {
                kind,
                span,
                name: self.name(),
                variables: self.variables(),
                directives: self.directives(),
                selection: self.required_selection_set(),
            }));
        }
        out
    }

    fn fragment(&mut self) -> Fragment {
        // `fragment on User` has no name, as `on` can't be one.
        let name = if self.text() == "on" {
            None
        } else {
            self.name()
        };
        if name.is_none() {
            self.expected("a fragment name");
        }
        let on = self.keyword("on");
        if !on {
            self.expected("`on` and a type");
        }
        let condition = if on { self.name() } else { None };
        if on && condition.is_none() {
            self.expected("a type");
        }
        Fragment {
            name,
            on,
            condition,
            directives: self.directives(),
            selection: self.required_selection_set(),
        }
    }

    fn variables(&mut self) -> Option<Group<VariableDef>> {
        if !self.eat(b'(') {
            return None;
        }
        let mut items = Vec::new();
        loop {
            if self.eat(b')') {
                if items.is_empty() && !self.uncertain {
                    self.at -= 1;
                    self.expected("a variable");
                    self.at += 1;
                }
                return Some(Group {
                    items,
                    closed: true,
                });
            }
            // A `{` is the selection: the `)` was left out.
            if self.kind().is_none() || self.is(b'{') {
                self.expected("`)`");
                return Some(Group {
                    items,
                    closed: false,
                });
            }
            if !self.eat(b'$') {
                self.skip("a variable");
                continue;
            }
            let name = self.name();
            if name.is_none() {
                self.expected("a variable name");
            }
            let colon = self.eat(b':');
            if !colon {
                self.expected("`:` and a type");
            }
            let ty = if colon { self.type_use() } else { None };
            let equals = self.eat(b'=');
            let default = if equals { self.value() } else { None };
            items.push(VariableDef {
                name,
                colon,
                ty,
                equals,
                default,
                directives: self.directives(),
            });
        }
    }

    fn type_use(&mut self) -> Option<TypeUse> {
        let mut found = if self.eat(b'[') {
            let inner = self.deeper(Self::type_use)??;
            if !self.eat(b']') {
                self.expected("`]`");
            }
            TypeUse {
                ty: TypeRef::List(Box::new(inner.ty)),
                name: inner.name,
            }
        } else {
            let Some(name) = self.name() else {
                self.expected("a type");
                return None;
            };
            TypeUse {
                ty: TypeRef::Named(name.text.clone()),
                name,
            }
        };
        if self.eat(b'!') {
            found.ty = TypeRef::NonNull(Box::new(found.ty));
        }
        Some(found)
    }

    fn directives(&mut self) -> Vec<Directive> {
        let mut out = Vec::new();
        while self.eat(b'@') {
            let name = self.name();
            if name.is_none() {
                self.expected("a directive name");
            }
            out.push(Directive {
                name,
                args: self.arguments(),
            });
        }
        out
    }

    fn required_selection_set(&mut self) -> Option<Group<Selection>> {
        if !self.is(b'{') {
            self.expected("`{`");
        }
        self.selection_set()
    }

    fn selection_set(&mut self) -> Option<Group<Selection>> {
        if !self.eat(b'{') {
            return None;
        }
        self.deeper(|p| {
            let mut items = Vec::new();
            loop {
                match p.kind() {
                    None => {
                        p.expected("`}`");
                        return Group {
                            items,
                            closed: false,
                        };
                    }
                    Some(Kind::Punct(b'}')) => {
                        if items.is_empty() {
                            p.expected("a field");
                        }
                        p.at += 1;
                        return Group {
                            items,
                            closed: true,
                        };
                    }
                    Some(Kind::Name) => items.push(Selection::Field(p.field())),
                    // On its own it may be a field, several, or a fragment.
                    Some(Kind::Template) => {
                        p.uncertain = true;
                        items.push(Selection::Field(p.field()));
                    }
                    Some(Kind::Spread) => items.push(p.spread()),
                    Some(_) => p.skip("a field"),
                }
            }
        })
    }

    fn field(&mut self) -> Field {
        let mut name = self.name();
        if self.eat(b':') {
            name = self.name();
            if name.is_none() {
                self.expected("a field name");
            }
        }
        Field {
            name,
            args: self.arguments(),
            directives: self.directives(),
            selection: self.selection_set(),
        }
    }

    fn spread(&mut self) -> Selection {
        self.at += 1;
        let on = self.keyword("on");
        if on || self.is(b'{') || self.is(b'@') {
            let condition = if on { self.name() } else { None };
            if on && condition.is_none() {
                self.expected("a type");
            }
            return Selection::Inline {
                on,
                condition,
                directives: self.directives(),
                selection: self.required_selection_set(),
            };
        }
        let name = self.name();
        if name.is_none() {
            self.expected("a fragment name or `on`");
        }
        Selection::Spread {
            name,
            directives: self.directives(),
        }
    }

    fn arguments(&mut self) -> Option<Group<Argument>> {
        self.eat(b'(')
            .then(|| self.fields_until(b')', "an argument"))
    }

    /// `name: value` pairs up to `close`.
    fn fields_until(&mut self, close: u8, what: &str) -> Group<Argument> {
        let mut items = Vec::new();
        loop {
            if self.is(close) {
                if close == b')' && items.is_empty() && !self.uncertain {
                    self.expected(what);
                }
                self.at += 1;
                return Group {
                    items,
                    closed: true,
                };
            }
            // Another bracket belongs to what is around: this one was left out.
            let ends = matches!(self.kind(), None | Some(Kind::Punct(b'{' | b'}' | b')')));
            if ends {
                self.expected(&format!("`{}`", close as char));
                return Group {
                    items,
                    closed: false,
                };
            }
            if self.kind() != Some(Kind::Name) {
                self.skip(what);
                continue;
            }
            let name = self.name().expect("the next token is a name");
            let colon = self.eat(b':');
            if !colon {
                self.expected("`:` and a value");
            }
            let value = if colon { self.value() } else { None };
            items.push(Argument { name, colon, value });
        }
    }

    fn value(&mut self) -> Option<Value> {
        let start = self.span().start;
        let kind = match self.kind() {
            Some(Kind::Punct(b'$')) => {
                self.at += 1;
                let name = self.name();
                if name.is_none() {
                    self.expected("a variable name");
                }
                ValueKind::Variable(name)
            }
            Some(Kind::Punct(b'[')) => {
                self.at += 1;
                ValueKind::List(self.deeper(Self::list_items)?)
            }
            Some(Kind::Punct(b'{')) => {
                self.at += 1;
                ValueKind::Object(self.deeper(|p| p.fields_until(b'}', "a field"))?)
            }
            Some(Kind::Name) => match self.text() {
                "true" | "false" => self.one(ValueKind::Bool),
                "null" => self.one(ValueKind::Null),
                _ => ValueKind::Enum(self.name().expect("the next token is a name")),
            },
            Some(Kind::Int) => self.one(ValueKind::Int),
            Some(Kind::Float) => self.one(ValueKind::Float),
            Some(Kind::Str) => self.one(ValueKind::Str),
            Some(Kind::Template) => self.one(ValueKind::Template),
            _ => {
                self.expected("a value");
                // An unclosed string is a value, whatever it holds.
                if self.kind() == Some(Kind::Bad) {
                    self.at += 1;
                }
                return None;
            }
        };
        let end = self.tokens[self.at - 1].span.end;
        Some(Value {
            span: start..end,
            kind,
        })
    }

    fn one(&mut self, kind: ValueKind) -> ValueKind {
        self.at += 1;
        kind
    }

    fn list_items(&mut self) -> Group<Value> {
        let mut items = Vec::new();
        loop {
            if self.eat(b']') {
                return Group {
                    items,
                    closed: true,
                };
            }
            if matches!(self.kind(), None | Some(Kind::Punct(b')' | b'}'))) {
                self.expected("`]`");
                return Group {
                    items,
                    closed: false,
                };
            }
            let before = self.at;
            match self.value() {
                Some(v) => items.push(v),
                None if self.at == before => self.at += 1,
                None => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OperationKind::{Mutation, Query, Subscription};
    use super::operation_kind;

    #[test]
    fn kinds() {
        let two = "query A { a } subscription B { b } fragment F on T { c }";
        for (query, name, want) in [
            ("{ a }", "", Some(Query)),
            ("mutation { a }", "", Some(Mutation)),
            ("# subscription\nquery { subscription }", "", Some(Query)),
            (
                "fragment F on T { c } subscription S { b }",
                "",
                Some(Subscription),
            ),
            ("subscription S { b", "", Some(Subscription)),
            (two, "", None),
            (two, " B ", Some(Subscription)),
            (two, "A", Some(Query)),
            (two, "C", None),
            ("", "", None),
        ] {
            assert_eq!(operation_kind(query, name), want, "{query} / {name}");
        }
    }
}
