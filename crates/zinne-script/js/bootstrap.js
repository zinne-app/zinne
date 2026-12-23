// Evaluated first in every phase's context, before any user script.
// Host functions (installed by engine.rs and bridge.rs, all named `__rc_*`,
// hidden from scripts by convention):
//   __rc_console(level, text)  level: "log" | "info" | "warn" | "error" | "debug"
//   __rc_test(name, passed, message | null, skipped)
//   __rc_var(target, name, value | null)  target: "env" | "collection" | "local"
//   __rc_next(name | null)  pm.setNextRequest; null stops the run
//   __rc_dynamic(name)  a dynamic built-in's value (`$guid`, ...), else undefined
//   __rc_body()  the response body as text (lossy UTF-8), read once on demand
// Input: `__rc_input`, one JSON string
//   {phase, requestName, request, response, vars, iteration, canSend, sendLimit}.
// Output: the host calls `__rc_take()` after each script (at the end).
// pm.sendRequest: calls are queued here; after each script's promise jobs the
// host drains the queue, oldest first, until it is empty:
//   __rc_send_next() -> string | null  pops the oldest call, as
//     {"request": {method, url, headers: [[k, v]],
//                  body: {type: "none"|"text"|"form"|"multipart", text?, fields?: [[k, v]]}}}
//     or {"error": "..."} (invalid, or over the limit); null when empty.
//   __rc_send_done(json)  json is {"error": "..."} or {"response": {code, status,
//     headers: [{key, value}], responseTime, responseSize, body}}: calls the
//     popped call's callback with (err, res), then the host runs promise jobs.
// `__rc_crypto_env` is handed to crypto.js, which adds `utf8Base64(text)`.
(function () {
  "use strict";
  const hostConsole = globalThis.__rc_console;

  function fnLabel(f) {
    return "[Function: " + (f.name || "(anonymous)") + "]";
  }

  // Compact JSON, with `[Circular]` for cycles and `[Function: name]` for
  // functions (both unquoted, as Node prints them).
  function json(v, stack) {
    if (v === null) return "null";
    switch (typeof v) {
      case "string":
        return JSON.stringify(v);
      case "number":
        return isFinite(v) ? String(v) : "null";
      case "boolean":
        return String(v);
      case "bigint":
        return String(v);
      case "function":
        return fnLabel(v);
      case "undefined":
      case "symbol":
        return undefined;
    }
    if (stack.indexOf(v) !== -1) return "[Circular]";
    if (v instanceof Error) return JSON.stringify(String(v));
    if (typeof v.toJSON === "function") return json(v.toJSON(), stack);
    stack.push(v);
    let out;
    if (Array.isArray(v)) {
      const parts = [];
      for (let i = 0; i < v.length; i++) {
        const s = json(v[i], stack);
        parts.push(s === undefined ? "null" : s);
      }
      out = "[" + parts.join(",") + "]";
    } else {
      const parts = [];
      for (const k of Object.keys(v)) {
        const s = json(v[k], stack);
        if (s !== undefined) parts.push(JSON.stringify(k) + ":" + s);
      }
      out = "{" + parts.join(",") + "}";
    }
    stack.pop();
    return out;
  }

  function format(arg) {
    if (typeof arg === "string") return arg;
    if (typeof arg === "function") return fnLabel(arg);
    if (arg === null || typeof arg !== "object") return String(arg);
    if (arg instanceof Error) return String(arg);
    try {
      return json(arg, []);
    } catch (e) {
      return String(arg);
    }
  }

  function method(level) {
    return function () {
      const parts = [];
      for (let i = 0; i < arguments.length; i++) parts.push(format(arguments[i]));
      hostConsole(level, parts.join(" "));
    };
  }

  globalThis.console = {
    log: method("log"),
    info: method("info"),
    warn: method("warn"),
    error: method("error"),
    debug: method("debug"),
  };

  // ---------------------------------------------------------------- input
  const hostTest = globalThis.__rc_test;
  const hostVar = globalThis.__rc_var;
  const hostDynamic = globalThis.__rc_dynamic;
  const hostBody = globalThis.__rc_body;
  const input = JSON.parse(globalThis.__rc_input);
  delete globalThis.__rc_input;
  const isPre = input.phase === "pre";

  function def(obj, name, get, set) {
    Object.defineProperty(obj, name, { get, set, enumerable: true, configurable: true });
  }

  // ------------------------------------------------------- property lists
  // A Postman-style list over an array of `{key, value, disabled}` members.
  // `members()` returns the current array; `guard()` runs before a change.
  function memberOf(item, header) {
    if (typeof item === "string" && header) {
      const at = item.indexOf(":");
      return at === -1
        ? { key: item.trim(), value: "", disabled: false }
        : { key: item.slice(0, at).trim(), value: item.slice(at + 1).trim(), disabled: false };
    }
    if (item === null || typeof item !== "object") {
      throw new TypeError("expected an object with a key and a value");
    }
    return {
      key: String(item.key),
      value: item.value === undefined || item.value === null ? "" : String(item.value),
      disabled: item.disabled === true,
    };
  }

  function propertyList(members, opts) {
    const header = !!opts.header;
    const same = header
      ? (a, b) => String(a).toLowerCase() === String(b).toLowerCase()
      : (a, b) => String(a) === String(b);
    const enabled = () => members().filter((m) => !m.disabled);
    const find = (key) => enabled().find((m) => same(m.key, key));
    const list = {
      all() {
        return members().map((m) =>
          m.disabled ? { key: m.key, value: m.value, disabled: true } : { key: m.key, value: m.value }
        );
      },
      get(key) {
        const m = find(key);
        return m === undefined ? undefined : m.value;
      },
      has(key, value) {
        const m = find(key);
        return m !== undefined && (arguments.length < 2 || m.value === String(value));
      },
      toObject() {
        const out = {};
        for (const m of enabled()) out[m.key] = m.value;
        return out;
      },
      count() {
        return members().length;
      },
      each(fn) {
        list.all().forEach((m) => fn(m));
      },
      add(item) {
        opts.guard();
        members().push(memberOf(item, header));
      },
      upsert(item) {
        opts.guard();
        const next = memberOf(item, header);
        const m = members().find((x) => same(x.key, next.key));
        if (m !== undefined) {
          m.value = next.value;
          m.disabled = false;
        } else if (!opts.fixed) {
          members().push(next);
        }
      },
      remove(what) {
        opts.guard();
        const hit =
          typeof what === "function"
            ? (m) => what({ key: m.key, value: m.value, disabled: m.disabled })
            : (m) => same(m.key, what !== null && typeof what === "object" ? what.key : what);
        const list = members();
        for (let i = list.length - 1; i >= 0; i--) if (hit(list[i])) list.splice(i, 1);
      },
      toJSON() {
        return list.all();
      },
    };
    if (opts.fixed) {
      delete list.add;
      delete list.remove;
    }
    return list;
  }

  // ------------------------------------------------------------ variables
  // R6. Layers are Maps (so any name is safe); the writable ones change as
  // scripts set and unset, so a later `get` in the phase sees the change.
  const layer = (pairs) => new Map(pairs);
  const vars = input.vars;
  const local = layer(vars.local);
  const dataTyped = layer(vars.data);
  const dataText = layer(vars.dataText);
  const runtimeEnv = layer(vars.runtimeEnv);
  const runtimeCollection = layer(vars.runtimeCollection);
  const secrets = layer(vars.secrets);
  const envFile = layer(vars.environment);
  const collectionFile = layer(vars.collection);
  const envActive = vars.envName !== null && vars.envName !== undefined;

  function stored(v) {
    if (v === undefined) return "";
    if (v !== null && typeof v === "object") return JSON.stringify(v);
    return String(v);
  }

  // `layers`: highest priority first. `target`: the VarOp target of `set`.
  function scope(layers, writes, target) {
    const s = {
      get(name) {
        name = String(name);
        for (const l of layers) if (l.has(name)) return l.get(name);
        return undefined;
      },
      has(name) {
        return s.get(name) !== undefined;
      },
      set(name, value) {
        name = String(name);
        const v = stored(value);
        writes.set(name, v);
        hostVar(target, name, v);
      },
      unset(name) {
        name = String(name);
        writes.delete(name);
        hostVar(target, name, null);
      },
      toObject() {
        const out = {};
        for (let i = layers.length - 1; i >= 0; i--) for (const [k, v] of layers[i]) out[k] = v;
        return out;
      },
      // Interpolates with this scope's own view (what its `get` reads).
      replaceIn(text) {
        return typeof text === "string" ? expand(text, 0, s.get) : text;
      },
    };
    return s;
  }

  // With no active environment, `pm.environment` is the collection runtime
  // set, but its writes are still recorded as "env": the caller maps them.
  const environment = envActive
    ? scope([runtimeEnv, secrets, envFile], runtimeEnv, "env")
    : scope([runtimeCollection], runtimeCollection, "env");
  environment.name = envActive ? vars.envName : undefined;
  const collectionVariables = scope([runtimeCollection, collectionFile], runtimeCollection, "collection");
  const globals = scope([runtimeCollection, collectionFile], runtimeCollection, "collection");
  const variables = scope(
    [local, dataText, runtimeEnv, runtimeCollection, secrets, envFile, collectionFile],
    local,
    "local"
  );

  // The current data row: read-only, typed values.
  const iterationData = {
    get(name) {
      return dataTyped.get(String(name));
    },
    has(name) {
      return dataTyped.has(String(name));
    },
    toObject() {
      const out = {};
      for (const [k, v] of dataTyped) Object.defineProperty(out, k, { value: v, enumerable: true, writable: true, configurable: true });
      return out;
    },
    toJSON() {
      return iterationData.toObject();
    },
    replaceIn(text) {
      return typeof text === "string" ? expand(text, 0, (n) => dataText.get(n)) : text;
    },
  };
  // Legacy `data`: a shallow copy of the row.
  globalThis.data = iterationData.toObject();

  // `{{name}}` interpolation with the full priority, as zinne_core::vars does:
  // recursive to depth 10, unknown names kept, dynamic built-ins included.
  const MAX_DEPTH = 10;
  const MAX_LEN = 1 << 20;
  function nextRef(text, from) {
    for (;;) {
      const start = text.indexOf("{{", from);
      if (start === -1) return null;
      const end = text.indexOf("}}", start + 2);
      if (end === -1) return null;
      const inner = text.slice(start + 2, end);
      if (inner.indexOf("{") !== -1) {
        from = start + 1;
        continue;
      }
      const name = inner.trim();
      if (name === "") {
        from = end + 2;
        continue;
      }
      return { start, stop: end + 2, name };
    }
  }
  function expand(text, depth, get) {
    let out = "";
    let copied = 0;
    let ref;
    while ((ref = nextRef(text, copied)) !== null) {
      out += text.slice(copied, ref.start);
      const value = out.length >= MAX_LEN ? undefined : expandName(ref.name, depth, get);
      out += value === undefined ? text.slice(ref.start, ref.stop) : value;
      copied = ref.stop;
    }
    return out + text.slice(copied);
  }
  function expandName(name, depth, get) {
    if (depth >= MAX_DEPTH) return undefined;
    if (name.charAt(0) === "$") {
      const dynamic = hostDynamic(name);
      if (dynamic !== undefined) return dynamic;
    }
    const raw = get(name);
    return raw === undefined ? undefined : expand(raw, depth + 1, get);
  }

  // -------------------------------------------------------------- request
  // R9: the effective request in template form, writable in the pre phase.
  const req = input.request;
  const READ_ONLY = "pm.request is read-only after the request is sent";
  function mutable() {
    if (!isPre) throw new TypeError(READ_ONLY);
  }
  function bodyMutable() {
    mutable();
    if (req.body.mode === "formdata" || req.body.mode === "file") {
      throw new TypeError("pm.request.body is read-only for formdata and file bodies");
    }
  }

  // `:name` path params, as zinne_core::path_params scans them.
  function pathParamNames(url) {
    const names = [];
    const skipBraces = (i) => {
      const e = url.indexOf("}}", i + 2);
      return e === -1 ? url.length : e + 2;
    };
    let i = 0;
    let start = 0;
    while (i < url.length) {
      if (url.startsWith("{{", i)) i = skipBraces(i);
      else if (url[i] === "?" || url[i] === "#") break;
      else if (url.startsWith("://", i)) {
        start = i + 3;
        break;
      } else i++;
    }
    const isStart = (c) => c !== undefined && /[A-Za-z_]/.test(c);
    const isRest = (c) => c !== undefined && /[A-Za-z0-9_]/.test(c);
    for (i = start; i < url.length; ) {
      if (url.startsWith("{{", i)) {
        i = skipBraces(i);
        continue;
      }
      if (url[i] === "?" || url[i] === "#") break;
      if (url[i] === "/" && url[i + 1] === ":" && isStart(url[i + 2])) {
        let end = i + 3;
        while (isRest(url[end])) end++;
        const name = url.slice(i + 2, end);
        if (names.indexOf(name) === -1) names.push(name);
        i = end;
        continue;
      }
      i++;
    }
    return names;
  }

  // Form decoding: `+` is a space, bad `%` escapes stay as written.
  function formDecode(s) {
    s = s.replace(/\+/g, " ");
    return s.replace(/(%[0-9A-Fa-f]{2})+/g, (run) => {
      try {
        return decodeURIComponent(run);
      } catch (e) {
        return run;
      }
    });
  }

  const knownParams = new Map();

  // The cURL rule: drop the fragment, move the query into params.
  function setUrl(text) {
    mutable();
    text = String(text);
    const hash = text.indexOf("#");
    if (hash !== -1) text = text.slice(0, hash);
    const q = text.indexOf("?");
    const query = [];
    if (q !== -1) {
      for (const pair of text.slice(q + 1).split("&")) {
        if (pair === "") continue;
        const eq = pair.indexOf("=");
        const key = eq === -1 ? pair : pair.slice(0, eq);
        const value = eq === -1 ? "" : pair.slice(eq + 1);
        query.push({ key: formDecode(key), value: formDecode(value), disabled: false });
      }
      text = text.slice(0, q);
    }
    // Path params keep their values by name, also across a URL that
    // dropped them, so a later script can restore the URL.
    for (const m of req.variables) knownParams.set(m.key, m.value);
    req.url = text;
    req.query = query;
    req.variables = pathParamNames(text).map((name) => {
      const value = knownParams.get(name);
      return { key: name, value: value === undefined ? "" : value, disabled: false };
    });
  }

  const query = propertyList(() => req.query, { guard: mutable });
  const pathVariables = propertyList(() => req.variables, { guard: mutable, fixed: true });
  const headers = propertyList(() => req.headers, { guard: mutable, header: true });

  function urlText() {
    const q = req.query
      .filter((m) => !m.disabled)
      .map((m) => m.key + "=" + m.value)
      .join("&");
    return q === "" ? req.url : req.url + "?" + q;
  }
  const url = {
    toString: urlText,
    update: setUrl,
    query,
    variables: pathVariables,
    toJSON: urlText,
  };

  function contentLanguage() {
    const type = (headers.get("content-type") || "").toLowerCase();
    if (type.indexOf("json") !== -1) return "json";
    if (type.indexOf("xml") !== -1) return "xml";
    return "text";
  }
  function setRaw(text, language) {
    bodyMutable();
    const keep = req.body.mode === "raw" ? req.body.language : contentLanguage();
    req.body = { mode: "raw", raw: stored(text), language: language || keep };
  }
  function setUrlencoded(list) {
    bodyMutable();
    const items = list !== null && typeof list === "object" && typeof list.all === "function" ? list.all() : list;
    if (!Array.isArray(items)) throw new TypeError("pm.request.body.urlencoded takes a list");
    req.body = { mode: "urlencoded", urlencoded: items.map((m) => memberOf(m, false)) };
  }
  // Keys left out become empty; `variables` may be an object, as in Postman.
  function setGraphql(next) {
    bodyMutable();
    if (next === null || typeof next !== "object") {
      throw new TypeError("pm.request.body.graphql takes an object with a query");
    }
    const text = (v) => (v === null ? "" : stored(v));
    req.body = {
      mode: "graphql",
      graphql: { query: text(next.query), variables: text(next.variables), operationName: text(next.operationName) },
    };
  }
  // Setting one field goes through setGraphql too, so it is checked the same.
  const graphql = {
    toJSON() {
      return Object.assign({}, req.body.graphql);
    },
  };
  for (const key of ["query", "variables", "operationName"]) {
    def(graphql, key, () => (req.body.mode === "graphql" ? req.body.graphql[key] : undefined), (v) =>
      setGraphql(Object.assign({}, req.body.graphql, { [key]: v }))
    );
  }
  const urlencoded = propertyList(() => req.body.urlencoded, { guard: bodyMutable });
  const formdata = propertyList(
    () =>
      req.body.formdata.map((p) => ({
        key: p.key,
        value: p.type === "file" ? p.src : p.value,
        disabled: p.disabled,
      })),
    { guard: bodyMutable }
  );
  const body = {
    update(next) {
      if (typeof next === "string") return setRaw(next);
      const mode = next !== null && typeof next === "object" ? next.mode : undefined;
      if (mode === "raw") {
        const options = next.options && next.options.raw;
        const language = options && ["json", "xml", "text"].indexOf(options.language) !== -1 ? options.language : undefined;
        return setRaw(next.raw, language);
      }
      if (mode === "urlencoded") return setUrlencoded(next.urlencoded);
      if (mode === "graphql") return setGraphql(next.graphql);
      bodyMutable();
      throw new TypeError("pm.request.body.update takes text, or a raw, urlencoded or graphql body");
    },
    toString() {
      return req.body.mode === "raw" ? req.body.raw : "";
    },
    toJSON() {
      const out = { mode: body.mode };
      if (req.body.mode === "raw") out.raw = req.body.raw;
      if (req.body.mode === "urlencoded") out.urlencoded = urlencoded.all();
      if (req.body.mode === "graphql") out.graphql = graphql.toJSON();
      if (req.body.mode === "formdata") out.formdata = req.body.formdata.map((p) => Object.assign({}, p));
      if (req.body.mode === "file") out.file = { src: req.body.file.src };
      return out;
    },
  };
  def(body, "mode", () => (req.body.mode === null ? undefined : req.body.mode));
  def(body, "raw", () => (req.body.mode === "raw" ? req.body.raw : undefined), (v) => setRaw(v));
  def(body, "urlencoded", () => (req.body.mode === "urlencoded" ? urlencoded : undefined), setUrlencoded);
  def(body, "graphql", () => (req.body.mode === "graphql" ? graphql : undefined), setGraphql);
  def(body, "formdata", () => (req.body.mode === "formdata" ? formdata : undefined));
  def(body, "file", () => (req.body.mode === "file" ? { src: req.body.file.src } : undefined));

  const request = {
    toJSON() {
      return { name: req.name, method: req.method, url: urlText(), headers: headers.all(), body: body.toJSON() };
    },
  };
  def(request, "name", () => req.name);
  def(request, "url", () => url, setUrl);
  def(
    request,
    "method",
    () => req.method,
    (m) => {
      mutable();
      req.method = String(m).toUpperCase();
    }
  );
  def(request, "headers", () => headers);
  def(request, "body", () => body);

  // ------------------------------------------------------------- response
  class JSONError extends Error {
    constructor(message) {
      super(message);
      this.name = "JSONError";
    }
  }
  let bodyText;
  function responseText() {
    if (bodyText === undefined) bodyText = hostBody();
    return bodyText;
  }
  // `pm.response`, and the `res` of a `pm.sendRequest` callback. `res` is
  // the host's response JSON; `text()` returns the body.
  function makeResponse(res, text, name) {
    return {
      code: res.code,
      status: res.status,
      responseTime: res.responseTime,
      responseSize: res.responseSize,
      headers: propertyList(() => res.headers, {
        header: true,
        guard() {
          throw new TypeError(name + ".headers is read-only");
        },
      }),
      text,
      json() {
        const body = text();
        try {
          return JSON.parse(body);
        } catch (e) {
          if (e instanceof SyntaxError) throw new JSONError(e.message);
          throw e;
        }
      },
    };
  }
  const response = input.response === null ? undefined : makeResponse(input.response, responseText, "pm.response");

  // ---------------------------------------------------------- sendRequest
  const cryptoEnv = {};
  globalThis.__rc_crypto_env = cryptoEnv;
  const sendQueue = [];
  let sendCount = 0;
  let sendCallback = null;

  // Postman's `Request` JSON (or a URL) as the host's request, with every
  // string through `{{var}}` resolution as the script sees it now (§4.1).
  // Throws on what can't be sent; the callback then gets the error.
  function sendSpec(arg) {
    const sub = (v) => variables.replaceIn(v === undefined || v === null ? "" : String(v));
    if (typeof arg === "string") return { method: "GET", url: sub(arg), headers: [], body: { type: "none" } };
    if (arg === null || typeof arg !== "object") throw new TypeError("the request must be a URL or a request object");
    let url = arg.url;
    if (url !== null && typeof url === "object") url = url.raw;
    url = typeof url === "string" ? sub(url) : "";
    if (url.trim() === "") throw new TypeError("the request has no URL");
    const method = arg.method === undefined || arg.method === null ? "GET" : sub(arg.method).toUpperCase();
    if (!/^[!#$%&'*+.^_`|~0-9A-Z-]+$/.test(method)) throw new TypeError("invalid method " + JSON.stringify(method));

    let headers = [];
    const h = arg.header;
    if (Array.isArray(h)) {
      for (const item of h) {
        const m = memberOf(item, true);
        if (!m.disabled) headers.push([sub(m.key), sub(m.value)]);
      }
    } else if (h !== null && typeof h === "object") {
      for (const k of Object.keys(h)) headers.push([sub(k), sub(h[k])]);
    }
    const hasHeader = (name) => headers.some((x) => x[0].toLowerCase() === name);
    const fields = (list, file) =>
      (Array.isArray(list) ? list : [])
        .filter((m) => m !== null && typeof m === "object" && m.disabled !== true)
        .map((m) => {
          if (file && m.type === "file") throw new TypeError("file parts in formdata are not supported");
          return [sub(m.key), sub(m.value)];
        });

    let body = { type: "none" };
    const b = arg.body;
    const mode = b !== null && typeof b === "object" ? b.mode : undefined;
    if (mode === "raw") {
      body = { type: "text", text: sub(b.raw) };
      const language = b.options && b.options.raw && b.options.raw.language;
      if (language === "json" && !hasHeader("content-type")) headers.push(["Content-Type", "application/json"]);
    } else if (mode === "urlencoded") {
      body = { type: "form", fields: fields(b.urlencoded, false) };
      if (!hasHeader("content-type")) headers.push(["Content-Type", "application/x-www-form-urlencoded"]);
    } else if (mode === "formdata") {
      body = { type: "multipart", fields: fields(b.formdata, true) };
    } else if (mode !== undefined && mode !== null) {
      throw new TypeError("body mode " + JSON.stringify(String(mode)) + " is not supported");
    }

    const auth = arg.auth;
    const type = auth !== null && typeof auth === "object" ? auth.type : undefined;
    const authValue = (key) => {
      const list = Array.isArray(auth[type]) ? auth[type] : [];
      const m = list.find((x) => x !== null && typeof x === "object" && x.key === key);
      return m === undefined ? "" : sub(m.value);
    };
    let authorization;
    if (type === "basic") {
      authorization = "Basic " + cryptoEnv.utf8Base64(authValue("username") + ":" + authValue("password"));
    } else if (type === "bearer") {
      authorization = "Bearer " + authValue("token");
    } else if (type !== undefined && type !== null && type !== "noauth") {
      throw new TypeError("auth type " + JSON.stringify(String(type)) + " is not supported");
    }
    if (authorization !== undefined) {
      headers = headers.filter((x) => x[0].toLowerCase() !== "authorization");
      headers.push(["Authorization", authorization]);
    }
    return { method, url, headers, body };
  }

  function sendRequest(arg, callback) {
    if (!input.canSend) throw new Error("pm.sendRequest is not available here");
    if (typeof callback !== "function") {
      throw new TypeError("pm.sendRequest needs a callback (the Promise form is not supported)");
    }
    sendCount++;
    let call;
    if (sendCount > input.sendLimit) {
      call = { error: "too many pm.sendRequest calls in one phase (limit " + input.sendLimit + ")" };
    } else {
      try {
        call = { request: sendSpec(arg) };
      } catch (e) {
        call = { error: e instanceof Error ? e.message : String(e) };
      }
    }
    sendQueue.push({ call, callback });
  }

  globalThis.__rc_send_next = function () {
    const next = sendQueue.shift();
    if (next === undefined) return null;
    sendCallback = next.callback;
    return JSON.stringify(next.call);
  };
  globalThis.__rc_send_done = function (text) {
    const done = JSON.parse(text);
    const callback = sendCallback;
    sendCallback = null;
    if (done.error !== undefined) {
      callback(new Error(done.error), null);
    } else {
      const res = done.response;
      callback(null, makeResponse(res, () => res.body, "response"));
    }
  };

  // ---------------------------------------------------------------- tests
  function failureMessage(e) {
    try {
      if (e instanceof Error) {
        if (e.name === "AssertionError") return String(e.message);
        return e.message ? e.name + ": " + e.message : String(e.name);
      }
      return String(e);
    } catch (inner) {
      return "an exception was thrown";
    }
  }
  function noop() {}

  // A test whose function returns a promise is recorded when it settles,
  // or as failed if it is still pending when its script's jobs are done.
  const pending = [];
  function test(name, fn) {
    name = String(name);
    if (typeof fn !== "function") {
      hostTest(name, false, null, true);
      return pm;
    }
    let result;
    try {
      result = fn.length > 0 ? fn(noop) : fn();
    } catch (e) {
      hostTest(name, false, failureMessage(e), false);
      return pm;
    }
    if (result !== null && typeof result === "object" && typeof result.then === "function") {
      const entry = { name, open: true };
      pending.push(entry);
      const settle = (passed, message) => {
        if (!entry.open) return;
        entry.open = false;
        pending.splice(pending.indexOf(entry), 1);
        hostTest(name, passed, message, false);
      };
      result.then(
        () => settle(true, null),
        (e) => settle(false, failureMessage(e))
      );
    } else {
      hostTest(name, true, null, false);
    }
    return pm;
  }
  test.skip = function (name) {
    hostTest(String(name), false, null, true);
    return pm;
  };

  // ------------------------------------------------------------------- pm
  const hostNext = globalThis.__rc_next;
  function setNextRequest(name) {
    hostNext(name === null || name === undefined ? null : String(name));
  }
  const pm = {
    test,
    info: {
      eventName: isPre ? "prerequest" : "test",
      requestName: input.requestName,
      iteration: input.iteration.index,
      iterationCount: input.iteration.count,
    },
    environment,
    collectionVariables,
    globals,
    variables,
    iterationData,
    request,
    response,
    setNextRequest,
    sendRequest,
  };
  globalThis.pm = pm;
  // Handed to expect.js, which the engine evaluates next (and which removes it).
  globalThis.__rc_expect_env = { pm, format, text: responseText };

  // ------------------------------------------------------- legacy globals
  globalThis.tests = {};
  globalThis.postman = {
    setEnvironmentVariable: (name, value) => environment.set(name, value),
    getEnvironmentVariable: (name) => environment.get(name),
    clearEnvironmentVariable: (name) => environment.unset(name),
    setGlobalVariable: (name, value) => globals.set(name, value),
    getGlobalVariable: (name) => globals.get(name),
    clearGlobalVariable: (name) => globals.unset(name),
    setNextRequest,
  };
  // Snapshots, taken again before each script.
  function snapshots() {
    globalThis.environment = environment.toObject();
    globalThis.globals = globals.toObject();
    globalThis.request = { url: urlText(), method: req.method, headers: headers.toObject(), name: req.name };
  }
  snapshots();
  if (response === undefined) {
    globalThis.responseBody = undefined;
    globalThis.responseCode = undefined;
    globalThis.responseTime = undefined;
    globalThis.responseHeaders = undefined;
  } else {
    Object.defineProperty(globalThis, "responseBody", {
      // Not enumerable: logging or copying `globalThis` must not read the body.
      get: responseText,
      enumerable: false,
      configurable: true,
    });
    globalThis.responseCode = { code: response.code, name: response.status };
    globalThis.responseTime = response.responseTime;
    globalThis.responseHeaders = response.headers.toObject();
  }
  // The Postman legacy sandbox's string helper.
  Object.defineProperty(String.prototype, "has", {
    value: function has(s) {
      return String(this).indexOf(s) !== -1;
    },
    writable: true,
    configurable: true,
  });

  // --------------------------------------------------------------- output
  // Called by the host after each script (and its promise jobs): async tests
  // still pending fail, then the request state and the legacy `tests[...]`
  // results (in key order); `tests` starts empty again.
  globalThis.__rc_take = function () {
    for (const entry of pending.splice(0)) {
      entry.open = false;
      hostTest(entry.name, false, "test did not complete", false);
    }
    const t = globalThis.tests;
    const legacyTests = [];
    if (t !== null && typeof t === "object") {
      for (const name of Object.keys(t)) legacyTests.push({ name, passed: !!t[name] });
    }
    globalThis.tests = {};
    snapshots();
    return { request: req, legacyTests };
  };
})();
