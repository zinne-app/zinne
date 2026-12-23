//! Reads a schema written in GraphQL's own language, as `schema.graphql`
//! files hold it.

use std::collections::HashMap;

use zinne_core::graphql_schema::{
    Directive, EnumValue, Field, InputValue, Named, Schema, Type, TypeKind, TypeRef,
};

use crate::lexer::{Kind, Token, lex};

/// Why a file isn't a schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SdlError {
    /// From 1; `None` when no one line is wrong.
    pub line: Option<usize>,
    pub message: String,
}

impl std::fmt::Display for SdlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(line) => write!(f, "line {line}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for SdlError {}

/// The scalars and directives every schema has without declaring them.
const BUILT_IN: &str = r#"
"A whole number between -2³¹ and 2³¹ - 1" scalar Int
"A number with a fraction" scalar Float
"Text" scalar String
"`true` or `false`" scalar Boolean
"A unique identifier, written as a string or a whole number" scalar ID
"Includes this only if the argument is true"
directive @include(if: Boolean!) on FIELD | FRAGMENT_SPREAD | INLINE_FRAGMENT
"Leaves this out if the argument is true"
directive @skip(if: Boolean!) on FIELD | FRAGMENT_SPREAD | INLINE_FRAGMENT
"#;

pub fn parse_sdl(src: &str) -> Result<Schema, SdlError> {
    let mut reader = Reader::new(src);
    reader.document()?;
    let mut built_in = Reader::new(BUILT_IN);
    built_in.document().expect("the built-in types are valid");
    reader.finish(built_in)
}

/// A type as declared, or what an `extend` adds to one.
struct Declared {
    ty: Type,
    line: usize,
    extends: bool,
}

struct Reader<'a> {
    src: &'a str,
    tokens: Vec<Token>,
    at: usize,
    /// The names given in `schema { … }`.
    roots: HashMap<String, String>,
    declared: Vec<Declared>,
    directives: Vec<Directive>,
    /// Every type a field, argument, union or `implements` names.
    used: Vec<(String, usize)>,
}

type Read<T> = Result<T, SdlError>;

impl<'a> Reader<'a> {
    fn new(src: &'a str) -> Self {
        Reader {
            src,
            tokens: lex(src).tokens,
            at: 0,
            roots: HashMap::new(),
            declared: Vec::new(),
            directives: Vec::new(),
            used: Vec::new(),
        }
    }

    fn kind(&self) -> Option<Kind> {
        self.tokens.get(self.at).map(|t| t.kind)
    }

    fn text(&self) -> &'a str {
        self.tokens
            .get(self.at)
            .map_or("", |t| &self.src[t.span.clone()])
    }

    fn line(&self) -> usize {
        let at = self
            .tokens
            .get(self.at)
            .map_or(self.src.len(), |t| t.span.start);
        self.src[..at].matches('\n').count() + 1
    }

    fn expected<T>(&self, what: &str) -> Read<T> {
        let found = match self.text() {
            "" => "the end of the file".to_string(),
            text => format!("`{}`", text.lines().next().unwrap_or_default()),
        };
        Err(SdlError {
            line: Some(self.line()),
            message: format!("expected {what}, found {found}"),
        })
    }

    fn eat(&mut self, c: u8) -> bool {
        let found = self.kind() == Some(Kind::Punct(c));
        self.at += usize::from(found);
        found
    }

    fn need(&mut self, c: u8) -> Read<()> {
        if self.eat(c) {
            return Ok(());
        }
        self.expected(&format!("`{}`", c as char))
    }

    fn keyword(&mut self, word: &str) -> bool {
        let found = self.kind() == Some(Kind::Name) && self.text() == word;
        self.at += usize::from(found);
        found
    }

    fn name(&mut self, what: &str) -> Read<String> {
        if self.kind() != Some(Kind::Name) {
            return self.expected(what);
        }
        let name = self.text().to_string();
        self.at += 1;
        Ok(name)
    }

    fn type_name(&mut self) -> Read<String> {
        let line = self.line();
        let name = self.name("a type")?;
        self.used.push((name.clone(), line));
        Ok(name)
    }

    fn description(&mut self) -> Option<String> {
        if self.kind() != Some(Kind::Str) {
            return None;
        }
        let text = string_value(self.text());
        self.at += 1;
        Some(text).filter(|t| !t.is_empty())
    }

    fn document(&mut self) -> Read<()> {
        while self.kind().is_some() {
            let description = self.description();
            let extends = self.keyword("extend");
            let line = self.line();
            let kind = match self.text() {
                "schema" => {
                    self.at += 1;
                    self.schema()?;
                    continue;
                }
                "directive" if !extends => {
                    self.at += 1;
                    let directive = self.directive(description)?;
                    self.directives.push(directive);
                    continue;
                }
                "scalar" => TypeKind::Scalar,
                "type" => TypeKind::Object,
                "interface" => TypeKind::Interface,
                "union" => TypeKind::Union,
                "enum" => TypeKind::Enum,
                "input" => TypeKind::InputObject,
                _ => return self.expected("a type, input, enum or another definition"),
            };
            self.at += 1;
            let ty = self.ty(kind, description)?;
            self.declared.push(Declared { ty, line, extends });
        }
        Ok(())
    }

    fn schema(&mut self) -> Read<()> {
        self.applied_directives()?;
        // `extend schema @link(…)` has no body.
        if !self.eat(b'{') {
            return Ok(());
        }
        while !self.eat(b'}') {
            let operation = self.name("query, mutation or subscription")?;
            self.need(b':')?;
            let ty = self.type_name()?;
            self.roots.insert(operation, ty);
        }
        Ok(())
    }

    fn directive(&mut self, description: Option<String>) -> Read<Directive> {
        self.need(b'@')?;
        let name = self.name("a directive name")?;
        let args = self.arguments()?;
        self.keyword("repeatable");
        if !self.keyword("on") {
            return self.expected("`on`");
        }
        self.eat(b'|');
        let mut locations = vec![self.name("a location")?];
        while self.eat(b'|') {
            locations.push(self.name("a location")?);
        }
        Ok(Directive {
            name,
            description,
            locations,
            args,
        })
    }

    fn ty(&mut self, kind: TypeKind, description: Option<String>) -> Read<Type> {
        let mut ty = Type {
            kind,
            name: self.name("a name")?,
            description,
            fields: Vec::new(),
            input_fields: Vec::new(),
            interfaces: Vec::new(),
            enum_values: Vec::new(),
            possible_types: Vec::new(),
        };
        if self.keyword("implements") {
            self.eat(b'&');
            // Old schemas leave the `&` out.
            while self.kind() == Some(Kind::Name) {
                let name = self.type_name()?;
                ty.interfaces.push(Named { name });
                self.eat(b'&');
            }
        }
        self.applied_directives()?;
        if kind == TypeKind::Union {
            if self.eat(b'=') {
                self.eat(b'|');
                loop {
                    let name = self.type_name()?;
                    ty.possible_types.push(Named { name });
                    if !self.eat(b'|') {
                        break;
                    }
                }
            }
            return Ok(ty);
        }
        if kind == TypeKind::Scalar || !self.eat(b'{') {
            return Ok(ty);
        }
        while !self.eat(b'}') {
            match kind {
                TypeKind::InputObject => {
                    let field = self.input_value()?;
                    ty.input_fields.push(field);
                }
                TypeKind::Enum => {
                    let description = self.description();
                    let name = self.name("a value")?;
                    let deprecated = self.applied_directives()?;
                    ty.enum_values.push(EnumValue {
                        name,
                        description,
                        is_deprecated: deprecated.is_some(),
                        deprecation_reason: deprecated,
                    });
                }
                _ => {
                    let field = self.field()?;
                    ty.fields.push(field);
                }
            }
        }
        Ok(ty)
    }

    fn field(&mut self) -> Read<Field> {
        let description = self.description();
        let name = self.name("a field")?;
        let args = self.arguments()?;
        self.need(b':')?;
        let ty = self.type_ref(0)?;
        let deprecated = self.applied_directives()?;
        Ok(Field {
            name,
            description,
            args,
            ty,
            is_deprecated: deprecated.is_some(),
            deprecation_reason: deprecated,
        })
    }

    fn arguments(&mut self) -> Read<Vec<InputValue>> {
        let mut args = Vec::new();
        if self.eat(b'(') {
            while !self.eat(b')') {
                args.push(self.input_value()?);
            }
        }
        Ok(args)
    }

    fn input_value(&mut self) -> Read<InputValue> {
        let description = self.description();
        let name = self.name("a name")?;
        self.need(b':')?;
        let ty = self.type_ref(0)?;
        let default_value = if self.eat(b'=') {
            Some(self.value()?)
        } else {
            None
        };
        self.applied_directives()?;
        Ok(InputValue {
            name,
            description,
            ty,
            default_value,
        })
    }

    fn type_ref(&mut self, depth: usize) -> Read<TypeRef> {
        let ty = if depth < 50 && self.eat(b'[') {
            let of = self.type_ref(depth + 1)?;
            self.need(b']')?;
            TypeRef::List(Box::new(of))
        } else {
            TypeRef::Named(self.type_name()?)
        };
        Ok(if self.eat(b'!') {
            TypeRef::NonNull(Box::new(ty))
        } else {
            ty
        })
    }

    /// Passes a value and gives its text.
    fn value(&mut self) -> Read<String> {
        let start = self.at;
        let mut depth = 0usize;
        loop {
            match self.kind() {
                None | Some(Kind::Bad | Kind::Spread) => return self.expected("a value"),
                Some(Kind::Punct(b'[' | b'{')) => depth += 1,
                Some(Kind::Punct(b']' | b'}')) if depth > 0 => depth -= 1,
                Some(Kind::Punct(b':' | b'$')) if depth > 0 => {}
                Some(Kind::Punct(_)) => return self.expected("a value"),
                Some(_) => {}
            }
            self.at += 1;
            if depth == 0 {
                break;
            }
        }
        let span = self.tokens[start].span.start..self.tokens[self.at - 1].span.end;
        Ok(self.src[span].to_string())
    }

    /// Passes the directives here. `Some` with the reason, which may be
    /// empty, when one is `@deprecated`.
    fn applied_directives(&mut self) -> Read<Option<String>> {
        let mut deprecated = None;
        while self.eat(b'@') {
            let is_deprecated = self.name("a directive name")? == "deprecated";
            let mut reason = String::new();
            if self.eat(b'(') {
                while !self.eat(b')') {
                    let argument = self.name("an argument")?;
                    self.need(b':')?;
                    let value = self.value()?;
                    if argument == "reason" {
                        reason = string_value(&value);
                    }
                }
            }
            if is_deprecated {
                deprecated = Some(reason);
            }
        }
        Ok(deprecated)
    }

    fn finish(self, built_in: Reader) -> Read<Schema> {
        let wrong = |line: Option<usize>, message: String| Err(SdlError { line, message });
        let mut types: Vec<Type> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        let (extensions, definitions): (Vec<_>, Vec<_>) =
            self.declared.into_iter().partition(|d| d.extends);
        for d in definitions {
            if index.insert(d.ty.name.clone(), types.len()).is_some() {
                return wrong(Some(d.line), format!("`{}` is defined twice", d.ty.name));
            }
            types.push(d.ty);
        }
        for d in extensions {
            // Part of a larger schema may extend a type it doesn't hold.
            let Some(at) = index.get(&d.ty.name) else {
                index.insert(d.ty.name.clone(), types.len());
                types.push(d.ty);
                continue;
            };
            let ty = &mut types[*at];
            if ty.kind != d.ty.kind {
                let message = format!("`{}` is extended as another kind of type", ty.name);
                return wrong(Some(d.line), message);
            }
            ty.fields.extend(d.ty.fields);
            ty.input_fields.extend(d.ty.input_fields);
            ty.interfaces.extend(d.ty.interfaces);
            ty.enum_values.extend(d.ty.enum_values);
            ty.possible_types.extend(d.ty.possible_types);
        }
        for d in built_in.declared {
            if !index.contains_key(&d.ty.name) {
                index.insert(d.ty.name.clone(), types.len());
                types.push(d.ty);
            }
        }
        if let Some((name, line)) = self.used.iter().find(|(n, _)| !index.contains_key(n)) {
            return wrong(Some(*line), format!("there is no type `{name}`"));
        }
        for at in 0..types.len() {
            if types[at].kind != TypeKind::Object {
                continue;
            }
            let name = types[at].name.clone();
            for interface in types[at].interfaces.clone() {
                types[index[&interface.name]]
                    .possible_types
                    .push(Named { name: name.clone() });
            }
        }
        let mut directives = self.directives;
        for d in built_in.directives {
            if !directives.iter().any(|x| x.name == d.name) {
                directives.push(d);
            }
        }
        // Without `schema { … }` the usual names are the roots.
        let root = |operation: &str, usual: &str| {
            let name = match self.roots.is_empty() {
                true => index.contains_key(usual).then(|| usual.to_string()),
                false => self.roots.get(operation).cloned(),
            };
            name.map(|name| Named { name })
        };
        let Some(query_type) = root("query", "Query") else {
            return wrong(None, "the schema has no `Query` type".into());
        };
        Ok(Schema {
            query_type,
            mutation_type: root("mutation", "Mutation"),
            subscription_type: root("subscription", "Subscription"),
            types,
            directives,
        })
    }
}

/// What a string token stands for.
fn string_value(token: &str) -> String {
    let block = token
        .strip_prefix("\"\"\"")
        .and_then(|t| t.strip_suffix("\"\"\""));
    if let Some(block) = block {
        return dedent(&block.replace("\\\"\"\"", "\"\"\""));
    }
    // GraphQL's escapes are JSON's.
    serde_json::from_str(token).unwrap_or_else(|_| token.trim_matches('"').to_string())
}

/// A block string without the indentation its lines share, nor blank lines
/// around it.
fn dedent(text: &str) -> String {
    let indent = |line: &str| line.len() - line.trim_start_matches([' ', '\t']).len();
    let shared = text
        .lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(indent)
        .min()
        .unwrap_or(0);
    let lines: Vec<&str> = text
        .lines()
        .enumerate()
        .map(|(i, line)| match i {
            0 => line.trim_start(),
            _ => line.get(shared..).unwrap_or_default(),
        })
        .collect();
    lines.join("\n").trim_matches('\n').trim_end().to_string()
}
