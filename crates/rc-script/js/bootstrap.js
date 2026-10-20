// Evaluated first in every phase's context, before any user script.
// Host functions (installed by engine.rs, all named `__rc_*`):
//   __rc_console(level, text)  level: "log" | "info" | "warn" | "error" | "debug"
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

  // Filled by later bootstrap code (Task 4).
  globalThis.pm = {};
})();
