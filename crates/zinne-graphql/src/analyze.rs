//! What is wrong with a query, and what each name in it stands for.

use std::collections::{HashMap, HashSet};

use serde_json::Value as Json;
use zinne_core::graphql_schema::{
    Directive as DirectiveDef, EnumValue, Field as FieldDef, InputValue, Schema, Type, TypeKind,
    TypeRef,
};

use crate::lexer::Span;
use crate::parser::{
    Argument, Definition, Directive, Document, Field, Fragment, Group, Name, Operation,
    OperationKind, Selection, Value, ValueKind, VariableDef, parse,
};
use crate::schema_ext::{
    arguments_text, field, input, input_text, is_composite, is_input, is_required, nearest,
    overlap, root_type,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// Bytes of the query.
    pub span: Span,
    pub severity: Severity,
    pub message: String,
}

/// What a name stands for in the schema.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Symbol<'s> {
    Field(&'s Type, &'s FieldDef),
    /// `__typename`, which every type has and no schema lists.
    Typename,
    Argument(&'s InputValue),
    InputField(&'s Type, &'s InputValue),
    EnumValue(&'s Type, &'s EnumValue),
    Type(&'s Type),
    Directive(&'s DirectiveDef),
}

impl Symbol<'_> {
    /// The symbol's declaration, as GraphQL text.
    pub fn signature(&self) -> String {
        match self {
            Symbol::Field(ty, f) => format!(
                "{}.{}{}: {}",
                ty.name,
                f.name,
                arguments_text(&f.args),
                f.ty
            ),
            Symbol::Typename => "__typename: String!".into(),
            Symbol::Argument(v) => input_text(v),
            Symbol::InputField(ty, v) => format!("{}.{}", ty.name, input_text(v)),
            Symbol::EnumValue(ty, v) => format!("{}.{}", ty.name, v.name),
            Symbol::Type(ty) => format!("{} {}", kind_word(ty.kind), ty.name),
            Symbol::Directive(d) => format!("@{}{}", d.name, arguments_text(&d.args)),
        }
    }

    pub fn description(&self) -> Option<&str> {
        let text = match self {
            Symbol::Field(_, f) => &f.description,
            Symbol::Typename => return Some("The name of the object's type"),
            Symbol::Argument(v) | Symbol::InputField(_, v) => &v.description,
            Symbol::EnumValue(_, v) => &v.description,
            Symbol::Type(ty) => &ty.description,
            Symbol::Directive(d) => &d.description,
        };
        text.as_deref().map(str::trim).filter(|t| !t.is_empty())
    }

    /// Why the symbol shouldn't be used; `Some("")` when no reason is given.
    pub fn deprecated(&self) -> Option<&str> {
        let (deprecated, reason) = match self {
            Symbol::Field(_, f) => (f.is_deprecated, &f.deprecation_reason),
            Symbol::EnumValue(_, v) => (v.is_deprecated, &v.deprecation_reason),
            _ => return None,
        };
        deprecated.then(|| reason.as_deref().unwrap_or_default())
    }

    /// The hover text.
    pub fn markdown(&self) -> String {
        // Inline: the editor writes a code block's language over a short one.
        let signature = self.signature();
        let mut out = match signature.contains('`') {
            true => format!("`` {signature} ``"),
            false => format!("`{signature}`"),
        };
        if let Some(reason) = self.deprecated() {
            out.push_str("\n\n**Deprecated**");
            if !reason.is_empty() {
                out.push_str(": ");
                out.push_str(reason);
            }
        }
        if let Some(description) = self.description() {
            out.push_str("\n\n");
            out.push_str(description);
        }
        out
    }
}

pub(crate) fn kind_word(kind: TypeKind) -> &'static str {
    match kind {
        TypeKind::Scalar => "scalar",
        TypeKind::Object => "type",
        TypeKind::Interface => "interface",
        TypeKind::Union => "union",
        TypeKind::Enum => "enum",
        TypeKind::InputObject => "input",
    }
}

#[derive(Debug, Default)]
pub struct Analysis<'s> {
    /// In the order of the text.
    pub problems: Vec<Problem>,
    symbols: Vec<(Span, Symbol<'s>)>,
}

impl<'s> Analysis<'s> {
    /// The name at byte `offset`, and what it stands for.
    pub fn symbol_at(&self, offset: usize) -> Option<(Span, Symbol<'s>)> {
        self.symbols
            .iter()
            .find(|(span, _)| span.contains(&offset))
            .cloned()
    }
}

/// Analyses `query`. Without a schema only the syntax is checked. The
/// problems leave out whatever might be a false alarm:
///
/// - with a syntax error, only that is reported, as the rest may follow
///   from it;
/// - with a `{{var}}` standing where it could add anything, nothing is.
///
/// `variables` and `operation` are the body's own fields, to check that the
/// operation that will run gets the variables it needs.
pub fn analyze<'s>(
    schema: Option<&'s Schema>,
    query: &str,
    variables: &str,
    operation: &str,
) -> Analysis<'s> {
    let mut doc = parse(query);
    let error = doc.error.take();
    let mut a = Analyzer {
        schema,
        problems: Vec::new(),
        symbols: Vec::new(),
        fragments: HashMap::new(),
        uses: Uses::default(),
    };
    a.document(&doc);
    a.missing_values(&doc, variables, operation);
    let mut problems = match error {
        _ if doc.uncertain => Vec::new(),
        Some((span, message)) => vec![Problem {
            span,
            severity: Severity::Error,
            message,
        }],
        None => a.problems,
    };
    problems.sort_by_key(|p| (p.span.start, p.span.end));
    problems.dedup();
    Analysis {
        problems,
        symbols: a.symbols,
    }
}

/// A variable used where a value of type `at` goes.
#[derive(Clone)]
struct VariableUse {
    name: Name,
    /// `None` where the schema doesn't say.
    at: Option<TypeRef>,
    has_default: bool,
}

/// What one definition uses.
#[derive(Clone, Default)]
struct Uses {
    variables: Vec<VariableUse>,
    fragments: Vec<Name>,
}

struct Analyzer<'s, 'd> {
    schema: Option<&'s Schema>,
    problems: Vec<Problem>,
    symbols: Vec<(Span, Symbol<'s>)>,
    fragments: HashMap<&'d str, &'d Fragment>,
    /// Of the definition being read.
    uses: Uses,
}

impl<'s, 'd> Analyzer<'s, 'd> {
    fn error(&mut self, span: &Span, message: String) {
        self.problem(span, Severity::Error, message);
    }

    fn problem(&mut self, span: &Span, severity: Severity, message: String) {
        self.problems.push(Problem {
            span: span.clone(),
            severity,
            message,
        });
    }

    /// `message`, with the known name closest to `name` suggested. `sigil`
    /// is written before such a name.
    fn unknown<'n>(
        &mut self,
        name: &Name,
        message: String,
        sigil: &str,
        known: impl Iterator<Item = &'n str>,
    ) {
        let message = match nearest(&name.text, known) {
            Some(k) => format!("{message}. Did you mean `{sigil}{k}`?"),
            None => message,
        };
        self.error(&name.span, message);
    }

    fn symbol(&mut self, name: &Name, symbol: Symbol<'s>) {
        self.symbols.push((name.span.clone(), symbol));
    }

    fn type_of(&self, ty: &TypeRef) -> Option<&'s Type> {
        self.schema?.type_named(ty.name())
    }

    fn document(&mut self, doc: &'d Document) {
        for def in &doc.definitions {
            if let Definition::Fragment(f) = def
                && let Some(name) = &f.name
                && !name.template
                && self.fragments.insert(&name.text, f).is_some()
            {
                self.error(
                    &name.span,
                    format!("There is already a fragment `{}`", name.text),
                );
            }
        }
        let mut fragment_uses: HashMap<&str, Uses> = HashMap::new();
        let mut operations: Vec<(&Operation, Uses)> = Vec::new();
        for def in &doc.definitions {
            self.uses = Uses::default();
            match def {
                Definition::Operation(op) => {
                    self.operation(op);
                    operations.push((op, std::mem::take(&mut self.uses)));
                }
                Definition::Fragment(f) => {
                    self.fragment(f);
                    if let Some(name) = &f.name {
                        fragment_uses.insert(&name.text, std::mem::take(&mut self.uses));
                    }
                }
            }
        }
        self.fragment_cycles(&fragment_uses);
        let mut reached: HashSet<String> = HashSet::new();
        for (op, uses) in &operations {
            let all = with_fragments(uses, &fragment_uses);
            reached.extend(all.fragments.iter().map(|n| n.text.clone()));
            self.variable_uses(op, &all);
        }
        // Nothing to compare with while the first operation is being written.
        if operations.is_empty() {
            return;
        }
        let unused: Vec<&Name> = self
            .fragments
            .values()
            .filter_map(|f| f.name.as_ref())
            .filter(|n| !reached.contains(&n.text))
            .collect();
        for name in unused {
            self.problem(
                &name.span,
                Severity::Warning,
                format!("Fragment `{}` isn't used", name.text),
            );
        }
        if operations.len() > 1 {
            for (op, _) in &operations {
                if op.name.is_none() {
                    let message = "With several operations, each needs a name";
                    self.error(&op.span, message.into());
                }
            }
        }
    }

    fn fragment_cycles(&mut self, uses: &HashMap<&str, Uses>) {
        let mut found = Vec::new();
        for (name, own) in uses {
            let reached = with_fragments(own, uses);
            if reached.fragments.iter().any(|n| n.text == *name)
                && let Some(n) = self.fragments.get(name).and_then(|f| f.name.as_ref())
            {
                found.push(n);
            }
        }
        for name in found {
            self.error(
                &name.span,
                format!("Fragment `{}` includes itself", name.text),
            );
        }
    }

    fn operation(&mut self, op: &Operation) {
        for var in op.variables.iter().flat_map(|v| &v.items) {
            self.variable_def(var);
        }
        self.directives(&op.directives);
        let root = self.schema.and_then(|s| root_type(s, op.kind));
        if self.schema.is_some() && root.is_none() {
            let what = match op.kind {
                OperationKind::Query => "queries",
                OperationKind::Mutation => "mutations",
                OperationKind::Subscription => "subscriptions",
            };
            self.error(&op.span, format!("The schema has no {what}"));
        }
        self.selections(root, op.selection.as_ref());
    }

    fn variable_def(&mut self, var: &VariableDef) {
        self.directives(&var.directives);
        let Some(used) = &var.ty else {
            return;
        };
        self.type_name(&used.name);
        if let Some(ty) = self.type_of(&used.ty)
            && !is_input(ty)
        {
            self.error(
                &used.name.span,
                format!("`{}` can't be a variable's type", ty.name),
            );
        }
        if let Some(default) = &var.default {
            self.value(default, Some(&used.ty), true);
        }
    }

    /// A type's name, which must be in the schema.
    fn type_name(&mut self, name: &Name) -> Option<&'s Type> {
        let schema = self.schema?;
        if name.template {
            return None;
        }
        let found = schema.type_named(&name.text);
        match found {
            Some(ty) => self.symbol(name, Symbol::Type(ty)),
            None => self.unknown(
                name,
                format!("There is no type `{}`", name.text),
                "",
                schema.types.iter().map(|t| t.name.as_str()),
            ),
        }
        found
    }

    /// The type a fragment is on, which must have fields.
    fn condition(&mut self, name: &Name) -> Option<&'s Type> {
        let ty = self.type_name(name)?;
        if is_composite(ty) {
            return Some(ty);
        }
        self.error(&name.span, format!("`{}` has no fields", ty.name));
        None
    }

    fn fragment(&mut self, f: &Fragment) {
        let ty = f.condition.as_ref().and_then(|c| self.condition(c));
        self.directives(&f.directives);
        self.selections(ty, f.selection.as_ref());
    }

    /// Selections of `ty`; `None` when it isn't known, and then only what
    /// doesn't depend on it is checked.
    fn selections(&mut self, ty: Option<&'s Type>, group: Option<&Group<Selection>>) {
        for selection in group.iter().flat_map(|g| &g.items) {
            match selection {
                Selection::Field(f) => self.field(ty, f),
                Selection::Spread { name, directives } => {
                    self.directives(directives);
                    if let Some(name) = name {
                        self.spread(ty, name);
                    }
                }
                Selection::Inline {
                    condition,
                    directives,
                    selection,
                    ..
                } => {
                    self.directives(directives);
                    let inner = match condition {
                        Some(c) => {
                            let on = self.condition(c);
                            self.fits(ty, on, &c.span);
                            on
                        }
                        None => ty,
                    };
                    self.selections(inner, selection.as_ref());
                }
            }
        }
    }

    fn fits(&mut self, parent: Option<&Type>, on: Option<&Type>, span: &Span) {
        if let (Some(parent), Some(on)) = (parent, on)
            && !overlap(parent, on)
        {
            self.error(span, format!("`{}` is never a `{}`", parent.name, on.name));
        }
    }

    fn spread(&mut self, parent: Option<&'s Type>, name: &Name) {
        if name.template {
            return;
        }
        self.uses.fragments.push(name.clone());
        let Some(fragment) = self.fragments.get(name.text.as_str()).copied() else {
            let known: Vec<&str> = self.fragments.keys().copied().collect();
            self.unknown(
                name,
                format!("There is no fragment `{}`", name.text),
                "",
                known.into_iter(),
            );
            return;
        };
        let on = fragment
            .condition
            .as_ref()
            .and_then(|c| self.schema?.type_named(&c.text))
            .filter(|t| is_composite(t));
        self.fits(parent, on, &name.span);
    }

    fn field(&mut self, parent: Option<&'s Type>, f: &Field) {
        self.directives(&f.directives);
        let known = f
            .name
            .as_ref()
            .filter(|n| !n.template)
            .and_then(|n| self.field_def(parent?, n));
        let Some((name, def)) = known else {
            self.arguments(None, f.args.as_ref(), None);
            self.selections(None, f.selection.as_ref());
            return;
        };
        let what = format!("`{}`", name.text);
        self.arguments(Some(&def.args), f.args.as_ref(), Some((name, &what)));
        let ty = self.type_of(&def.ty);
        match (ty.map(is_composite), &f.selection) {
            (Some(true), None) => self.error(
                &name.span,
                format!("{what} is a `{}`: select some of its fields", def.ty),
            ),
            (Some(false), Some(_)) => self.error(
                &name.span,
                format!("{what} is a `{}`, which has no fields", def.ty),
            ),
            _ => {}
        }
        let ty = ty.filter(|t| is_composite(t));
        self.selections(ty, f.selection.as_ref());
    }

    /// `None` also when the field takes no arguments and has no fields, as
    /// `__typename`.
    fn field_def<'n>(
        &mut self,
        parent: &'s Type,
        name: &'n Name,
    ) -> Option<(&'n Name, &'s FieldDef)> {
        if name.text == "__typename" {
            self.symbol(name, Symbol::Typename);
            return None;
        }
        if let Some(def) = field(parent, &name.text) {
            self.symbol(name, Symbol::Field(parent, def));
            return Some((name, def));
        }
        // `__schema` and `__type`, which no type lists.
        if !name.text.starts_with("__") {
            self.unknown(
                name,
                format!("`{}` has no field `{}`", parent.name, name.text),
                "",
                parent.fields.iter().map(|f| f.name.as_str()),
            );
        }
        None
    }

    fn directives(&mut self, directives: &[Directive]) {
        for d in directives {
            let def = match (&d.name, self.schema) {
                (Some(name), Some(schema)) if !name.template => {
                    let def = schema.directives.iter().find(|x| x.name == name.text);
                    match def {
                        Some(def) => self.symbol(name, Symbol::Directive(def)),
                        // A schema that lists none may just not say.
                        None if schema.directives.is_empty() => {}
                        None => self.unknown(
                            name,
                            format!("There is no directive `@{}`", name.text),
                            "@",
                            schema.directives.iter().map(|x| x.name.as_str()),
                        ),
                    }
                    def.map(|def| (name, def))
                }
                _ => None,
            };
            match def {
                Some((name, def)) => self.arguments(
                    Some(&def.args),
                    d.args.as_ref(),
                    Some((name, &format!("`@{}`", def.name))),
                ),
                None => self.arguments(None, d.args.as_ref(), None),
            }
        }
    }

    /// `owner` is what takes the arguments: where its name is, and how a
    /// message calls it.
    fn arguments(
        &mut self,
        defs: Option<&'s [InputValue]>,
        args: Option<&Group<Argument>>,
        owner: Option<(&Name, &str)>,
    ) {
        let given = args.map_or(&[][..], |g| &g.items);
        for arg in given {
            let def = defs.and_then(|d| input(d, &arg.name.text));
            if let (Some(defs), None, Some((_, owner))) = (defs, def, owner) {
                self.unknown(
                    &arg.name,
                    format!("{owner} has no argument `{}`", arg.name.text),
                    "",
                    defs.iter().map(|d| d.name.as_str()),
                );
            }
            if let Some(def) = def {
                self.symbol(&arg.name, Symbol::Argument(def));
            }
            if let Some(value) = &arg.value {
                self.input_value(value, def);
            }
        }
        if let (Some(defs), Some((name, owner))) = (defs, owner) {
            self.required(defs, given, &name.span, owner, "argument");
        }
    }

    fn input_value(&mut self, value: &Value, def: Option<&InputValue>) {
        let has_default = def.is_some_and(|d| d.default_value.is_some());
        self.value(value, def.map(|d| &d.ty), has_default);
    }

    fn required(
        &mut self,
        defs: &[InputValue],
        given: &[Argument],
        span: &Span,
        owner: &str,
        what: &str,
    ) {
        for def in defs.iter().filter(|d| is_required(d)) {
            if !given.iter().any(|a| a.name.text == def.name) {
                self.error(
                    span,
                    format!("{owner} needs the {what} `{}: {}`", def.name, def.ty),
                );
            }
        }
    }

    /// A value where `ty` goes. `None` for an unknown type, whose variables
    /// still count as used.
    fn value(&mut self, value: &Value, ty: Option<&TypeRef>, has_default: bool) {
        match (&value.kind, ty) {
            (ValueKind::Template | ValueKind::Variable(None), _) => {}
            (ValueKind::Variable(Some(name)), _) => {
                if !name.template {
                    self.uses.variables.push(VariableUse {
                        name: name.clone(),
                        at: ty.cloned(),
                        has_default,
                    });
                }
            }
            (ValueKind::Null, Some(TypeRef::NonNull(_))) => {
                let ty = ty.expect("matched above");
                self.error(&value.span, format!("Expected `{ty}`, which can't be null"));
            }
            (ValueKind::Null, _) => {}
            (_, Some(TypeRef::NonNull(of))) => self.value(value, Some(of), false),
            (ValueKind::List(items), Some(TypeRef::List(of))) => {
                for item in &items.items {
                    self.value(item, Some(of), false);
                }
            }
            // One value stands for a list of it.
            (_, Some(TypeRef::List(of))) => self.value(value, Some(of), false),
            (_, Some(TypeRef::Named(name))) => match self.schema.and_then(|s| s.type_named(name)) {
                Some(def) => self.named_value(value, def),
                None => self.untyped(value),
            },
            (_, None) => self.untyped(value),
        }
    }

    fn untyped(&mut self, value: &Value) {
        match &value.kind {
            ValueKind::List(items) => {
                for item in &items.items {
                    self.value(item, None, false);
                }
            }
            ValueKind::Object(fields) => {
                for v in fields.items.iter().filter_map(|f| f.value.as_ref()) {
                    self.value(v, None, false);
                }
            }
            _ => {}
        }
    }

    fn named_value(&mut self, value: &Value, ty: &'s Type) {
        let ok = match (ty.kind, &value.kind) {
            (TypeKind::Enum, ValueKind::Enum(name)) if !name.template => {
                match ty.enum_values.iter().find(|v| v.name == name.text) {
                    Some(v) => self.symbol(name, Symbol::EnumValue(ty, v)),
                    None => self.unknown(
                        name,
                        format!("`{}` has no value `{}`", ty.name, name.text),
                        "",
                        ty.enum_values.iter().map(|v| v.name.as_str()),
                    ),
                }
                true
            }
            (TypeKind::InputObject, ValueKind::Object(fields)) => {
                self.object(value, fields, ty);
                true
            }
            (TypeKind::Enum | TypeKind::InputObject, _) => false,
            (TypeKind::Scalar, kind) => match (ty.name.as_str(), kind) {
                ("Int", ValueKind::Int)
                | ("Float", ValueKind::Int | ValueKind::Float)
                | ("String", ValueKind::Str)
                | ("Boolean", ValueKind::Bool)
                | ("ID", ValueKind::Str | ValueKind::Int) => true,
                ("Int" | "Float" | "String" | "Boolean" | "ID", _) => false,
                // A scalar of the server's own takes what it likes.
                _ => {
                    self.untyped(value);
                    true
                }
            },
            // Not a type a value can have; its definition is what is wrong.
            _ => true,
        };
        if !ok {
            self.error(
                &value.span,
                format!("Expected a value of type `{}`", ty.name),
            );
        }
    }

    fn object(&mut self, value: &Value, fields: &Group<Argument>, ty: &'s Type) {
        for f in &fields.items {
            let def = input(&ty.input_fields, &f.name.text);
            match def {
                Some(def) => self.symbol(&f.name, Symbol::InputField(ty, def)),
                None => self.unknown(
                    &f.name,
                    format!("`{}` has no field `{}`", ty.name, f.name.text),
                    "",
                    ty.input_fields.iter().map(|d| d.name.as_str()),
                ),
            }
            if let Some(v) = &f.value {
                self.input_value(v, def);
            }
        }
        let owner = format!("`{}`", ty.name);
        self.required(
            &ty.input_fields,
            &fields.items,
            &value.span,
            &owner,
            "field",
        );
    }

    fn variable_uses(&mut self, op: &Operation, uses: &Uses) {
        let defs: Vec<(&Name, &VariableDef)> = op
            .variables
            .iter()
            .flat_map(|v| &v.items)
            .filter_map(|v| Some((v.name.as_ref()?, v)))
            .collect();
        for used in &uses.variables {
            let Some((_, def)) = defs.iter().find(|(n, _)| n.text == used.name.text) else {
                let what = match &op.name {
                    Some(name) if !name.template => format!("`{}`", name.text),
                    _ => "the operation".to_string(),
                };
                self.unknown(
                    &used.name,
                    format!("`${}` isn't declared by {what}", used.name.text),
                    "$",
                    defs.iter().map(|(n, _)| n.text.as_str()),
                );
                continue;
            };
            let (Some(ty), Some(at)) = (&def.ty, &used.at) else {
                continue;
            };
            let default = def
                .default
                .as_ref()
                .is_some_and(|d| d.kind != ValueKind::Null);
            if !ty.name.template && !variable_fits(&ty.ty, at, default || used.has_default) {
                self.error(
                    &used.name.span,
                    format!("`${}` is a `{}`, not a `{at}`", used.name.text, ty.ty),
                );
            }
        }
        for (name, _) in &defs {
            if !name.template && !uses.variables.iter().any(|u| u.name.text == name.text) {
                self.problem(
                    &name.span,
                    Severity::Warning,
                    format!("`${}` isn't used", name.text),
                );
            }
        }
    }

    /// Warns about the variables the operation that will run needs and the
    /// variables JSON doesn't have.
    fn missing_values(&mut self, doc: &Document, variables: &str, operation: &str) {
        let operations: Vec<&Operation> = doc
            .definitions
            .iter()
            .filter_map(|d| match d {
                Definition::Operation(op) => Some(op),
                Definition::Fragment(_) => None,
            })
            .collect();
        let operation = operation.trim();
        let op = match operations[..] {
            [only] if operation.is_empty() => Some(only),
            _ => operations
                .iter()
                .find(|op| op.name.as_ref().is_some_and(|n| n.text == operation))
                .copied(),
        };
        let (Some(op), Some(values)) = (op, given_variables(variables)) else {
            return;
        };
        for var in op.variables.iter().flat_map(|v| &v.items) {
            if let (Some(name), Some(ty), None) = (&var.name, &var.ty, &var.default)
                && matches!(ty.ty, TypeRef::NonNull(_))
                && !name.template
                && values.get(&name.text).is_none_or(Json::is_null)
            {
                self.problem(
                    &name.span,
                    Severity::Warning,
                    format!("The variables have no value for `${}`", name.text),
                );
            }
        }
    }
}

/// `uses`, with those of every fragment it reaches.
fn with_fragments(uses: &Uses, fragments: &HashMap<&str, Uses>) -> Uses {
    let mut all = uses.clone();
    let mut seen: HashSet<String> = HashSet::new();
    let mut next = 0;
    while let Some(name) = all.fragments.get(next).map(|n| n.text.clone()) {
        next += 1;
        if seen.insert(name.clone())
            && let Some(more) = fragments.get(name.as_str())
        {
            all.variables.extend(more.variables.iter().cloned());
            all.fragments.extend(more.fragments.iter().cloned());
        }
    }
    all
}

/// Whether a variable of type `var` can go where `at` is wanted (the
/// spec's "All Variable Usages Are Allowed").
fn variable_fits(var: &TypeRef, at: &TypeRef, has_default: bool) -> bool {
    match (var, at) {
        (TypeRef::NonNull(var), TypeRef::NonNull(at)) => variable_fits(var, at, false),
        (TypeRef::NonNull(var), at) => variable_fits(var, at, false),
        (var, TypeRef::NonNull(at)) => has_default && variable_fits(var, at, false),
        (TypeRef::List(var), TypeRef::List(at)) => variable_fits(var, at, false),
        (TypeRef::Named(var), TypeRef::Named(at)) => var == at,
        _ => false,
    }
}

/// The variables, with each `{{var}}` read as some value; `None` when they
/// still aren't a JSON object, which the editor reports by itself.
fn given_variables(text: &str) -> Option<serde_json::Map<String, Json>> {
    if text.trim().is_empty() {
        return Some(serde_json::Map::new());
    }
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        plain.push_str(&rest[..start]);
        let Some(end) = rest[start..].find("}}") else {
            break;
        };
        plain.push('0');
        rest = &rest[start + end + 2..];
    }
    plain.push_str(rest);
    serde_json::from_str(&plain).ok()
}
