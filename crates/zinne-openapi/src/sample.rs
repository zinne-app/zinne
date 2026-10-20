//! Sample JSON values for schemas (§8b): used for request bodies when a spec
//! gives no example.

use serde_json::{Map, Number, Value};

use crate::spec::{DocId, Resolved, Spec, SpecVersion};

/// Nesting past this many levels is cut short (`{}`, `[]` or `null`).
pub const MAX_SAMPLE_DEPTH: usize = 8;
/// The most nodes one `sample` call generates; past it containers come out empty.
pub const MAX_SAMPLE_NODES: usize = 10_000;
/// How far [`Ctx::shape`] looks through combinators.
const SHAPE_HOPS: usize = 4;

/// A sample value for `schema` (in `doc`) and the refs that could not be followed.
///
/// Deterministic and total: malformed schemas give `null` (or an empty
/// container), never a panic.
pub fn sample(spec: &Spec, doc: DocId, schema: &Value) -> (Value, Vec<String>) {
    let mut ctx = Ctx {
        spec,
        path: Vec::new(),
        nodes: 0,
        gaps: Vec::new(),
    };
    let value = ctx.node(doc, schema, 0);
    (value, ctx.gaps)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Object,
    Array,
    String,
    Integer,
    Number,
    Boolean,
    /// `null`, or a type name we don't know.
    Null,
}

struct Ctx<'a> {
    spec: &'a Spec,
    /// The resolved targets of the refs being expanded, by identity.
    path: Vec<(DocId, *const Value)>,
    /// Nodes generated so far, against [`MAX_SAMPLE_NODES`].
    nodes: usize,
    gaps: Vec<String>,
}

impl<'a> Ctx<'a> {
    fn gap(&mut self, message: String) {
        if !self.gaps.contains(&message) {
            self.gaps.push(message);
        }
    }

    /// Rule 1 (refs), then the rest through [`Ctx::body`].
    fn node(&mut self, doc: DocId, v: &'a Value, depth: usize) -> Value {
        if !is_ref(v) {
            return self.body(doc, v, depth);
        }
        match self.spec.resolve(doc, v) {
            Resolved::Found(d, target) => {
                let key = (d, target as *const Value);
                if self.path.contains(&key) {
                    return empty(self.shape(d, target, SHAPE_HOPS));
                }
                self.path.push(key);
                let out = self.body(d, target, depth);
                self.path.pop();
                out
            }
            Resolved::Remote(r) => {
                self.gap(r);
                Value::Null
            }
            Resolved::Broken(m) => {
                self.gap(m);
                Value::Null
            }
        }
    }

    fn body(&mut self, doc: DocId, v: &'a Value, depth: usize) -> Value {
        match v.as_object() {
            Some(schema) => self.schema(doc, v, schema, depth, true),
            None => Value::Null,
        }
    }

    /// `use_all_of` is off when sampling the keys that sit beside an `allOf`.
    fn schema(
        &mut self,
        doc: DocId,
        v: &'a Value,
        schema: &'a Map<String, Value>,
        depth: usize,
        use_all_of: bool,
    ) -> Value {
        // 2. Explicit values.
        if let Some(x) = self.explicit(schema) {
            return x;
        }
        // 7. Depth.
        self.nodes += 1;
        if depth > MAX_SAMPLE_DEPTH || self.nodes > MAX_SAMPLE_NODES {
            return empty(self.shape(doc, v, SHAPE_HOPS));
        }
        // 3. allOf.
        if use_all_of && let Some(branches) = non_empty_array(schema, "allOf") {
            let mut samples: Vec<Value> =
                branches.iter().map(|b| self.node(doc, b, depth)).collect();
            // The keys beside `allOf` are one more branch, merged last.
            let own = self.schema(doc, v, schema, depth, false);
            if !own.is_null() {
                samples.push(own);
            }
            return merge(samples);
        }
        // 4. oneOf / anyOf.
        for key in ["oneOf", "anyOf"] {
            if let Some(branches) = non_empty_array(schema, key) {
                let first = branches.iter().find(|b| !self.only_null(doc, b));
                return match first {
                    Some(b) => self.node(doc, b, depth),
                    None => Value::Null,
                };
            }
        }
        // 5. and 6. By type.
        match kind(schema) {
            Some(Kind::Object) => self.object(doc, schema, depth),
            Some(Kind::Array) => match schema.get("items") {
                Some(items) if items.is_object() => {
                    Value::Array(vec![self.node(doc, items, depth + 1)])
                }
                _ => Value::Array(Vec::new()),
            },
            Some(Kind::String) => Value::String(string_sample(schema).to_string()),
            Some(Kind::Integer) => Value::from(0),
            Some(Kind::Number) => Number::from_f64(0.0).map_or(Value::Null, Value::Number),
            Some(Kind::Boolean) => Value::Bool(false),
            Some(Kind::Null) | None => Value::Null,
        }
    }

    fn explicit(&self, schema: &Map<String, Value>) -> Option<Value> {
        if let Some(x) = schema.get("example") {
            return Some(x.clone());
        }
        if self.spec.version() == SpecVersion::V3_1
            && let Some(x) = non_empty_array(schema, "examples").and_then(|a| a.first())
        {
            return Some(x.clone());
        }
        for key in ["const", "default"] {
            if let Some(x) = schema.get(key) {
                return Some(x.clone());
            }
        }
        non_empty_array(schema, "enum").and_then(|a| a.first().cloned())
    }

    /// Only the `required` properties, in the order `required` gives.
    fn object(&mut self, doc: DocId, schema: &'a Map<String, Value>, depth: usize) -> Value {
        let mut out = Map::new();
        let required = schema.get("required").and_then(Value::as_array);
        let properties = schema.get("properties").and_then(Value::as_object);
        if let (Some(required), Some(properties)) = (required, properties) {
            for name in required.iter().filter_map(Value::as_str) {
                if let Some(prop) = properties.get(name) {
                    let value = self.node(doc, prop, depth + 1);
                    out.insert(name.to_string(), value);
                }
            }
        }
        Value::Object(out)
    }

    /// Is the branch a schema whose only type is `null`?
    fn only_null(&self, doc: DocId, branch: &'a Value) -> bool {
        let Resolved::Found(_, target) = self.spec.resolve(doc, branch) else {
            return false;
        };
        let Some(schema) = target.as_object() else {
            return false;
        };
        match schema.get("type") {
            Some(Value::String(s)) => s == "null",
            Some(Value::Array(a)) => !a.is_empty() && a.iter().all(|t| t.as_str() == Some("null")),
            _ => false,
        }
    }

    /// What kind of container a node would produce, looking through the
    /// first branch of a combinator; used where recursion or depth cuts it.
    fn shape(&self, doc: DocId, v: &'a Value, hops: usize) -> Option<Kind> {
        let Resolved::Found(d, target) = self.spec.resolve(doc, v) else {
            return None;
        };
        let schema = target.as_object()?;
        if hops == 0 {
            return None;
        }
        match kind(schema) {
            Some(k) => Some(k),
            None => ["allOf", "oneOf", "anyOf"]
                .iter()
                .find_map(|key| non_empty_array(schema, key))
                .and_then(|a| a.first())
                .and_then(|b| self.shape(d, b, hops - 1)),
        }
    }
}

fn is_ref(v: &Value) -> bool {
    v.get("$ref").is_some_and(Value::is_string)
}

fn empty(shape: Option<Kind>) -> Value {
    match shape {
        Some(Kind::Object) => Value::Object(Map::new()),
        Some(Kind::Array) => Value::Array(Vec::new()),
        _ => Value::Null,
    }
}

fn non_empty_array<'v>(schema: &'v Map<String, Value>, key: &str) -> Option<&'v Vec<Value>> {
    schema
        .get(key)
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
}

fn kind_named(name: &str) -> Kind {
    match name {
        "object" => Kind::Object,
        "array" => Kind::Array,
        "string" => Kind::String,
        "integer" => Kind::Integer,
        "number" => Kind::Number,
        "boolean" => Kind::Boolean,
        _ => Kind::Null,
    }
}

/// Rule 5: 3.0 `type` and `nullable`, and 3.1 `type: [..]`, both choose the
/// first non-`"null"` type. Without a usable `type`, `properties` means an
/// object and `items` an array.
fn kind(schema: &Map<String, Value>) -> Option<Kind> {
    match schema.get("type") {
        Some(Value::String(s)) => return Some(kind_named(s)),
        Some(Value::Array(names)) => {
            let names: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
            if let Some(name) = names.iter().find(|n| **n != "null") {
                return Some(kind_named(name));
            }
            if !names.is_empty() {
                return Some(Kind::Null);
            }
        }
        _ => {}
    }
    if schema.contains_key("properties") {
        Some(Kind::Object)
    } else if schema.contains_key("items") {
        Some(Kind::Array)
    } else {
        None
    }
}

fn string_sample(schema: &Map<String, Value>) -> &'static str {
    match schema.get("format").and_then(Value::as_str) {
        Some("date-time") => "2024-01-01T00:00:00Z",
        Some("date") => "2024-01-01",
        Some("email") => "user@example.com",
        Some("uuid") => "00000000-0000-0000-0000-000000000000",
        Some("uri" | "url") => "https://example.com",
        Some("binary" | "byte") => "",
        _ => "string",
    }
}

/// Rule 3: objects merge key by key, later branches winning; otherwise the
/// first non-null sample wins.
fn merge(samples: Vec<Value>) -> Value {
    if samples.iter().all(Value::is_object) {
        let mut out = Map::new();
        for sample in samples {
            if let Value::Object(m) = sample {
                out.extend(m);
            }
        }
        return Value::Object(out);
    }
    samples
        .into_iter()
        .find(|s| !s.is_null())
        .unwrap_or(Value::Null)
}
