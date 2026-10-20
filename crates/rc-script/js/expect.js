// `pm.expect` (a Chai-compatible subset, R2) and `pm.response.to`. Evaluated
// by the engine right after bootstrap.js, which hands over what it shares in
// `__rc_expect_env`: `{pm, format, text}` (the console formatter R8, and the
// response body reader).
(function () {
  "use strict";
  const env = globalThis.__rc_expect_env;
  delete globalThis.__rc_expect_env;
  const pm = env.pm;
  const format = env.format;
  const hasOwn = Object.prototype.hasOwnProperty;

  class AssertionError extends Error {
    constructor(message) {
      super(message);
      this.name = "AssertionError";
    }
  }

  function tagOf(v) {
    return Object.prototype.toString.call(v).slice(8, -1);
  }

  // ------------------------------------------------------------- messages
  // Node/Chai style values: `'text'`, `{ a: 1 }`, `[ 1, 2 ]`. Primitives and
  // functions go through the console formatter.
  const MAX_STRING = 120;
  const MAX_ITEMS = 20;
  const MAX_DEPTH = 2;
  function quote(s) {
    const cut = s.length > MAX_STRING ? s.slice(0, MAX_STRING) + "…" : s;
    return "'" + JSON.stringify(cut).slice(1, -1).replace(/\\"/g, '"').replace(/'/g, "\\'") + "'";
  }
  function keyText(k) {
    if (typeof k === "symbol") return "[" + String(k) + "]";
    return /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(k) ? k : quote(k);
  }
  function ownKeys(v) {
    const keys = Object.keys(v);
    for (const s of Object.getOwnPropertySymbols(v)) {
      if (Object.prototype.propertyIsEnumerable.call(v, s)) keys.push(s);
    }
    return keys;
  }
  function inspect(v, depth, stack) {
    if (typeof v === "string") return quote(v);
    if (typeof v === "number") return Object.is(v, -0) ? "-0" : format(v);
    if (typeof v === "bigint") return String(v) + "n";
    if (v === null || typeof v !== "object") return format(v);
    if (stack.indexOf(v) !== -1) return "[Circular]";
    const tag = tagOf(v);
    if (v instanceof Error) return format(v);
    if (tag === "RegExp") return String(v);
    if (tag === "Date") {
      try {
        return v.toISOString();
      } catch (e) {
        return "Invalid Date";
      }
    }
    const list = Array.isArray(v);
    if (depth > MAX_DEPTH) return list ? "[Array]" : "[Object]";
    stack.push(v);
    const parts = [];
    let open = "{";
    let close = "}";
    try {
      if (list) {
        open = "[";
        close = "]";
        for (let i = 0; i < v.length && i < MAX_ITEMS; i++) parts.push(inspect(v[i], depth + 1, stack));
        if (v.length > MAX_ITEMS) parts.push("… " + (v.length - MAX_ITEMS) + " more items");
      } else if (tag === "Map") {
        open = "Map {";
        for (const [k, x] of v) {
          if (parts.length >= MAX_ITEMS) break;
          parts.push(inspect(k, depth + 1, stack) + " => " + inspect(x, depth + 1, stack));
        }
      } else if (tag === "Set") {
        open = "Set {";
        for (const x of v) {
          if (parts.length >= MAX_ITEMS) break;
          parts.push(inspect(x, depth + 1, stack));
        }
      } else {
        const proto = Object.getPrototypeOf(v);
        const ctor = proto === null ? undefined : proto.constructor;
        const name = typeof ctor === "function" ? ctor.name : "";
        if (name && name !== "Object") open = name + " {";
        for (const k of ownKeys(v)) {
          if (parts.length >= MAX_ITEMS) break;
          parts.push(keyText(k) + ": " + inspect(v[k], depth + 1, stack));
        }
      }
    } catch (e) {
      stack.pop();
      return list ? "[Array]" : "[Object]";
    }
    stack.pop();
    return parts.length === 0 ? open + close : open + " " + parts.join(", ") + " " + close;
  }
  function show(v) {
    return inspect(v, 0, []);
  }

  // ---------------------------------------------------------- deep equality
  function indexed(v) {
    return Array.isArray(v) || (ArrayBuffer.isView(v) && tagOf(v) !== "DataView");
  }
  function deepEq(a, b, memo) {
    if (a === b) return a !== 0 || 1 / a === 1 / b;
    if (a !== a && b !== b) return true;
    if (a === null || b === null || typeof a !== "object" || typeof b !== "object") return false;
    const tag = tagOf(a);
    if (tag !== tagOf(b)) return false;
    for (const pair of memo) if (pair[0] === a && pair[1] === b) return true;
    memo.push([a, b]);
    const ok = deepEqBody(a, b, tag, memo);
    memo.pop();
    return ok;
  }
  function deepEqBody(a, b, tag, memo) {
    switch (tag) {
      case "Date":
        return deepEq(a.getTime(), b.getTime(), memo);
      case "RegExp":
        return a.source === b.source && a.flags === b.flags;
      case "Number":
      case "String":
      case "Boolean":
        return deepEq(a.valueOf(), b.valueOf(), memo);
      case "Error":
        return a.name === b.name && a.message === b.message;
      case "Function":
        return false;
    }
    if (indexed(a)) {
      if (a.length !== b.length) return false;
      for (let i = 0; i < a.length; i++) if (!deepEq(a[i], b[i], memo)) return false;
      return true;
    }
    if (tag === "Set") {
      if (a.size !== b.size) return false;
      outer: for (const x of a) {
        for (const y of b) if (deepEq(x, y, memo)) continue outer;
        return false;
      }
      return true;
    }
    if (tag === "Map") {
      if (a.size !== b.size) return false;
      outer: for (const [k, x] of a) {
        for (const [j, y] of b) if (deepEq(k, j, memo) && deepEq(x, y, memo)) continue outer;
        return false;
      }
      return true;
    }
    const ka = ownKeys(a);
    const kb = ownKeys(b);
    if (ka.length !== kb.length) return false;
    for (const k of ka) {
      if (!Object.prototype.propertyIsEnumerable.call(b, k)) return false;
      if (!deepEq(a[k], b[k], memo)) return false;
    }
    return true;
  }

  // ----------------------------------------------------------------- chains
  const CHAINS = "to be been is that which and has have with at of same but does still also".split(" ");

  function fail(message) {
    throw new AssertionError(message);
  }

  // The flags and the chain words, shared by `pm.expect` and `pm.response.to`.
  class Chain {
    constructor() {
      this.flags = {};
    }
    // Getters return `this`, or a callable that inherits from it, so that
    // `include`, `contain` and `length` work as a chain word and as a method.
    // A function has its own `length` and `name`, which would shadow the
    // assertions of that name, so everything called through the callable runs
    // on, and returns, the real assertion (`target`).
    callable(fn) {
      const target = this.target || this;
      const f = function () {
        return fn.apply(target, arguments);
      };
      Object.setPrototypeOf(f, target);
      Object.defineProperty(f, "target", { value: target });
      return f;
    }
  }
  for (const word of CHAINS) {
    Object.defineProperty(Chain.prototype, word, {
      get() {
        return this.target || this;
      },
      configurable: true,
    });
  }
  for (const flag of ["not", "deep", "own", "any", "all"]) {
    Object.defineProperty(Chain.prototype, flag, {
      get() {
        this.flags[flag] = true;
        return this.target || this;
      },
      configurable: true,
    });
  }

  function getter(proto, names, fn) {
    for (const name of [].concat(names)) {
      Object.defineProperty(proto, name, {
        get() {
          return fn.call(this.target || this);
        },
        configurable: true,
      });
    }
  }
  function methods(proto, names, fn) {
    for (const name of [].concat(names)) {
      const value = function () {
        return fn.apply(this.target || this, arguments);
      };
      Object.defineProperty(proto, name, { value, writable: true, configurable: true });
    }
  }

  // `ok` is whether the check holds before `not`; `pos` the wording of the
  // positive failure (`but` appended), `neg` the wording under `not`.
  function verdict(self, subject, ok, pos, neg, but) {
    const negate = self.flags.not === true;
    if (negate ? !ok : ok) return self;
    const text = negate ? neg || "not " + pos : pos + (but || "");
    const prefix = self.label === undefined ? "" : self.label + ": ";
    return fail(prefix + "expected " + subject + " to " + text);
  }

  class Assertion extends Chain {
    constructor(value, label) {
      super();
      this.obj = value;
      this.label = label === undefined ? undefined : String(label);
    }
    check(ok, pos, neg, but) {
      return verdict(this, show(this.obj), ok, pos, neg, but);
    }
    agree(a, b) {
      return this.flags.deep ? deepEq(a, b, []) : a === b;
    }
  }
  const A = Assertion.prototype;

  // Equality and type.
  methods(A, ["equal", "equals", "eq"], function (v) {
    const deep = this.flags.deep === true;
    return this.check(this.agree(this.obj, v), (deep ? "deeply " : "") + "equal " + show(v));
  });
  methods(A, ["eql", "eqls"], function (v) {
    return this.check(deepEq(this.obj, v, []), "deeply equal " + show(v));
  });
  function typeIs(type) {
    const want = String(type).toLowerCase();
    const article = /^[aeiou]/.test(want) ? "an " : "a ";
    return this.check(tagOf(this.obj).toLowerCase() === want, "be " + article + want);
  }
  for (const name of ["a", "an"]) {
    Object.defineProperty(A, name, {
      get() {
        return this.callable(typeIs);
      },
      configurable: true,
    });
  }
  methods(A, ["instanceof", "instanceOf"], function (C) {
    if (typeof C !== "function") {
      throw new TypeError("The instanceof assertion needs a constructor but " + typeof C + " was given.");
    }
    const name = C.name || show(C);
    return this.check(this.obj instanceof C, "be an instance of " + name);
  });

  // Containment.
  function includeProperty(self, key, value) {
    const obj = self.obj;
    const o = Object(obj);
    const has = self.flags.own ? hasOwn.call(o, key) : key in o;
    const negate = self.flags.not === true;
    const holds = has && self.agree(o[key], value);
    const what = "property " + show(key);
    if (negate ? !holds : holds) return;
    if (negate) fail("expected " + show(obj) + " to not have " + what + " of " + show(value));
    fail(
      "expected " +
        show(obj) +
        " to have " +
        what +
        (has ? " of " + show(value) + ", but got " + show(o[key]) : "")
    );
  }
  function include(v) {
    const obj = this.obj;
    const deep = this.flags.deep ? "deep " : "";
    const pos = deep + "include " + show(v);
    if (typeof obj === "string") return this.check(obj.indexOf(String(v)) !== -1, pos);
    if (Array.isArray(obj)) return this.check(obj.some((x) => this.agree(x, v)), pos);
    const tag = tagOf(obj);
    if (tag === "Set") return this.check([...obj].some((x) => this.agree(x, v)), pos);
    if (tag === "Map") return this.check([...obj.values()].some((x) => this.agree(x, v)), pos);
    if (obj !== null && typeof obj === "object" && v !== null && typeof v === "object") {
      for (const key of ownKeys(v)) includeProperty(this, key, v[key]);
      return this;
    }
    return fail(
      "the given combination of arguments (" + tagOf(obj).toLowerCase() + " and " + tagOf(v).toLowerCase() + ") is invalid for this assertion"
    );
  }
  for (const name of ["include", "includes", "contain", "contains"]) {
    Object.defineProperty(A, name, {
      get() {
        this.flags.contains = true;
        return this.callable(include);
      },
      configurable: true,
    });
  }
  methods(A, "property", function (name, value) {
    if (this.obj === null || this.obj === undefined) fail("Target cannot be null or undefined.");
    const o = Object(this.obj);
    const own = this.flags.own ? "own " : "";
    const deep = this.flags.deep ? "deep " : "";
    const has = this.flags.own ? hasOwn.call(o, name) : name in o;
    const given = arguments.length > 1;
    const holds = has && (!given || this.agree(o[name], value));
    const descriptor = deep + own + "property " + show(name) + (given ? " of " + show(value) : "");
    const negate = this.flags.not === true;
    this.check(
      holds,
      descriptor.replace(/^/, "have "),
      "not have " + descriptor,
      has && given ? ", but got " + show(o[name]) : ""
    );
    if (!negate || !given) {
      this.obj = o[name];
      this.flags = {};
    }
    return this;
  });
  methods(A, ["keys", "key"], function () {
    let names = Array.prototype.slice.call(arguments);
    if (names.length === 1 && Array.isArray(names[0])) names = names[0];
    if (names.length === 0) throw new TypeError("keys required");
    const obj = this.obj;
    if (obj === null || typeof obj !== "object") {
      return fail("expected " + show(obj) + " to be an object");
    }
    const tag = tagOf(obj);
    if (tag !== "Map" && tag !== "Set") names = names.map((n) => (typeof n === "symbol" ? n : String(n)));
    const actual = tag === "Map" ? [...obj.keys()] : tag === "Set" ? [...obj] : ownKeys(obj);
    const found = (n) => actual.some((k) => (typeof n === "string" || typeof k === "string" ? k === n : this.agree(k, n)));
    const any = this.flags.any === true;
    const contains = this.flags.contains === true;
    const ok = any
      ? names.some(found)
      : names.every(found) && (contains || actual.length === names.length);
    const list = names.map(show).join(", ");
    const word = (contains ? "contain " : "have ") + (any ? "any " : this.flags.all ? "all " : "");
    return this.check(ok, word + (names.length > 1 ? "keys " : "key ") + list);
  });
  methods(A, "members", function (list) {
    const obj = this.obj;
    if (!Array.isArray(obj)) fail("expected " + show(obj) + " to be an array");
    if (!Array.isArray(list)) fail("expected " + show(list) + " to be an array");
    const has = (set, x) => set.some((y) => this.agree(x, y));
    const contains = this.flags.contains === true;
    const ok = contains
      ? list.every((x) => has(obj, x))
      : obj.length === list.length && obj.every((x) => has(list, x));
    return this.check(ok, contains ? "be a superset of " + show(list) : "have the same members as " + show(list));
  });
  methods(A, "oneOf", function (list) {
    if (!Array.isArray(list)) fail("expected " + show(list) + " to be an array");
    return this.check(list.indexOf(this.obj) !== -1, "be one of " + show(list));
  });
  methods(A, "string", function (s) {
    if (typeof this.obj !== "string") fail("expected " + show(this.obj) + " to be a string");
    return this.check(this.obj.indexOf(String(s)) !== -1, "contain " + show(s));
  });

  // Values.
  getter(A, "ok", function () {
    return this.check(!!this.obj, "be truthy", "be falsy");
  });
  getter(A, "true", function () {
    return this.check(this.obj === true, "be true");
  });
  getter(A, "false", function () {
    return this.check(this.obj === false, "be false");
  });
  getter(A, "null", function () {
    return this.check(this.obj === null, "be null");
  });
  getter(A, "undefined", function () {
    return this.check(this.obj === undefined, "be undefined");
  });
  getter(A, "NaN", function () {
    return this.check(typeof this.obj === "number" && this.obj !== this.obj, "be NaN");
  });
  getter(A, "exist", function () {
    return this.check(this.obj !== null && this.obj !== undefined, "exist", "not exist");
  });
  getter(A, "empty", function () {
    const obj = this.obj;
    const tag = tagOf(obj);
    let empty;
    if (tag === "String" || tag === "Array") empty = obj.length === 0;
    else if (tag === "Map" || tag === "Set") empty = obj.size === 0;
    else if (tag === "Object") empty = Object.keys(obj).length === 0;
    else if (obj !== null && typeof obj === "object") throw new TypeError(".empty was passed an object of type " + tag);
    else throw new TypeError(".empty was passed non-string primitive " + show(obj));
    return this.check(empty, "be empty");
  });

  // Numbers and size.
  function lengthOf(obj) {
    if (obj === null || obj === undefined) fail("expected " + show(obj) + " to have property 'length'");
    const tag = tagOf(obj);
    const n = tag === "Map" || tag === "Set" ? obj.size : obj.length;
    if (typeof n !== "number") fail("expected " + show(obj) + " to have property 'length'");
    return n;
  }
  // The number under test is the value, or its length after `length`.
  function compare(name, pos, neg, test) {
    methods(A, name, function (n) {
      const sized = this.flags.size === true;
      const value = sized ? lengthOf(this.obj) : this.obj;
      if (typeof value !== "number") fail("expected " + show(value) + " to be a number");
      const prefix = sized ? "have a length " : "be ";
      return this.check(
        test(value, n),
        prefix + pos + " " + show(n),
        prefix + neg + " " + show(n),
        sized ? " but got " + value : ""
      );
    });
  }
  compare(["above", "gt", "greaterThan"], "above", "at most", (v, n) => v > n);
  compare(["least", "gte"], "at least", "below", (v, n) => v >= n);
  compare(["below", "lt", "lessThan"], "below", "at least", (v, n) => v < n);
  compare(["most", "lte"], "at most", "above", (v, n) => v <= n);
  methods(A, "within", function (lo, hi) {
    const sized = this.flags.size === true;
    const value = sized ? lengthOf(this.obj) : this.obj;
    if (typeof value !== "number") fail("expected " + show(value) + " to be a number");
    const range = lo + ".." + hi;
    return this.check(
      value >= lo && value <= hi,
      (sized ? "have a length within " : "be within ") + range,
      undefined,
      sized ? " but got " + value : ""
    );
  });
  function length(n) {
    const actual = lengthOf(this.obj);
    return this.check(
      actual === n,
      "have a length of " + show(n),
      "not have a length of " + actual,
      " but got " + actual
    );
  }
  for (const name of ["length", "lengthOf"]) {
    Object.defineProperty(A, name, {
      get() {
        this.flags.size = true;
        return this.callable(length);
      },
      configurable: true,
    });
  }

  // Patterns.
  methods(A, ["match", "matches"], function (re) {
    const plain = new RegExp(re.source, re.flags.replace(/[gy]/g, ""));
    return this.check(plain.test(this.obj), "match " + show(re));
  });

  // -------------------------------------------------------------- response
  function headerText(res, name) {
    return res.headers.get(name);
  }

  class ResponseAssertion extends Chain {
    constructor(res) {
      super();
      this.res = res;
    }
    check(ok, pos, neg, but) {
      return verdict(this, "response", ok, pos, neg, but);
    }
    code(pos, neg, test) {
      return this.check(test(this.res.code), pos, neg, " but got status " + this.res.code);
    }
  }
  const R = ResponseAssertion.prototype;
  methods(R, "status", function (want) {
    if (typeof want === "number") {
      return this.check(this.res.code === want, "have status code " + want, undefined, " but got " + this.res.code);
    }
    return this.check(
      this.res.status === String(want),
      "have status reason " + show(String(want)),
      undefined,
      " but got " + show(this.res.status)
    );
  });
  methods(R, "header", function (name, value) {
    const actual = headerText(this.res, name);
    if (arguments.length < 2) return this.check(actual !== undefined, "have header " + show(String(name)));
    return this.check(
      actual === String(value),
      "have header " + show(String(name)) + " with value " + show(String(value)),
      undefined,
      actual === undefined ? "" : " but got " + show(actual)
    );
  });
  methods(R, "body", function (text) {
    const actual = env.text();
    return this.check(actual === text, "have body " + show(text), undefined, " but got " + show(actual));
  });
  methods(R, "jsonBody", function () {
    let parses = true;
    try {
      JSON.parse(env.text());
    } catch (e) {
      parses = false;
    }
    return this.check(parses, "have a JSON body");
  });
  const statuses = [
    [["ok", "success"], "be ok", (c) => c >= 200 && c < 300],
    ["error", "be an error", (c) => c >= 400 && c < 600],
    ["clientError", "be a client error", (c) => c >= 400 && c < 500],
    ["serverError", "be a server error", (c) => c >= 500 && c < 600],
    ["notFound", "be not found", (c) => c === 404],
    ["unauthorized", "be unauthorized", (c) => c === 401],
    ["forbidden", "be forbidden", (c) => c === 403],
    ["badRequest", "be a bad request", (c) => c === 400],
  ];
  for (const [names, pos, test] of statuses) {
    getter(R, names, function () {
      return this.code(pos, undefined, test);
    });
  }
  getter(R, "json", function () {
    const type = headerText(this.res, "content-type");
    return this.check(
      type !== undefined && type.toLowerCase().indexOf("json") !== -1,
      "be JSON",
      undefined,
      type === undefined ? " but got no Content-Type" : " but got Content-Type " + show(type)
    );
  });

  pm.expect = function expect(value, message) {
    return new Assertion(value, message);
  };
  if (pm.response !== undefined) {
    const res = pm.response;
    Object.defineProperty(res, "to", {
      get() {
        return new ResponseAssertion(res);
      },
      enumerable: false,
      configurable: true,
    });
  }
})();
