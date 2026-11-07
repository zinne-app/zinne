// `btoa`, `atob` and a CryptoJS subset (enc.Utf8/Latin1/Hex/Base64, SHA256,
// SHA1, MD5, HmacSHA256, HmacSHA1). Evaluated by the engine after expect.js.
// Takes `__rc_crypto_env` from the bootstrap and adds `utf8Base64` to it.
// The digests run in Rust through `__rc_hash(alg, msgHex, keyHex | undefined)`.
(function () {
  "use strict";
  const hostHash = globalThis.__rc_hash;
  delete globalThis.__rc_hash;
  // Shared with the bootstrap, for `pm.sendRequest`'s basic auth.
  const env = globalThis.__rc_crypto_env;
  delete globalThis.__rc_crypto_env;

  const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

  class InvalidCharacterError extends Error {
    constructor(message) {
      super(message);
      this.name = "InvalidCharacterError";
    }
  }

  function base64Encode(bytes) {
    let out = "";
    for (let i = 0; i < bytes.length; i += 3) {
      const n = (bytes[i] << 16) | ((bytes[i + 1] || 0) << 8) | (bytes[i + 2] || 0);
      out += B64[(n >> 18) & 63] + B64[(n >> 12) & 63];
      out += i + 1 < bytes.length ? B64[(n >> 6) & 63] : "=";
      out += i + 2 < bytes.length ? B64[n & 63] : "=";
    }
    return out;
  }

  // Browser semantics: ASCII whitespace is ignored, padding is optional but
  // must be correct when present, anything else throws.
  function base64Decode(input) {
    let s = String(input).replace(/[\t\n\f\r ]/g, "");
    if (s.length % 4 === 0) s = s.replace(/==?$/, "");
    if (s.length % 4 === 1 || /[^A-Za-z0-9+/]/.test(s)) {
      throw new InvalidCharacterError("The string to be decoded is not correctly encoded.");
    }
    const bytes = [];
    let bits = 0;
    let acc = 0;
    for (let i = 0; i < s.length; i++) {
      acc = (acc << 6) | B64.indexOf(s[i]);
      bits += 6;
      if (bits >= 8) {
        bits -= 8;
        bytes.push((acc >> bits) & 255);
        acc &= (1 << bits) - 1;
      }
    }
    return bytes;
  }

  function latin1Bytes(str) {
    const bytes = new Array(str.length);
    for (let i = 0; i < str.length; i++) {
      const c = str.charCodeAt(i);
      if (c > 255) {
        throw new InvalidCharacterError("The string to be encoded contains characters outside of the Latin1 range.");
      }
      bytes[i] = c;
    }
    return bytes;
  }

  function utf8Bytes(str) {
    const bytes = [];
    for (let i = 0; i < str.length; i++) {
      let c = str.charCodeAt(i);
      if (c >= 0xd800 && c < 0xdc00 && i + 1 < str.length) {
        const d = str.charCodeAt(i + 1);
        if (d >= 0xdc00 && d < 0xe000) {
          c = 0x10000 + ((c - 0xd800) << 10) + (d - 0xdc00);
          i++;
        }
      }
      if (c >= 0xd800 && c < 0xe000) c = 0xfffd; // lone surrogate
      if (c < 0x80) bytes.push(c);
      else if (c < 0x800) bytes.push(0xc0 | (c >> 6), 0x80 | (c & 63));
      else if (c < 0x10000) bytes.push(0xe0 | (c >> 12), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
      else bytes.push(0xf0 | (c >> 18), 0x80 | ((c >> 12) & 63), 0x80 | ((c >> 6) & 63), 0x80 | (c & 63));
    }
    return bytes;
  }

  function utf8String(bytes) {
    let out = "";
    for (let i = 0; i < bytes.length; ) {
      const b = bytes[i];
      let need = 0;
      let c = 0xfffd;
      if (b < 0x80) c = b;
      else if (b >= 0xc2 && b < 0xe0) { need = 1; c = b & 0x1f; }
      else if (b >= 0xe0 && b < 0xf0) { need = 2; c = b & 0x0f; }
      else if (b >= 0xf0 && b < 0xf5) { need = 3; c = b & 0x07; }
      i++;
      if (need) {
        let ok = true;
        for (let k = 0; k < need; k++) {
          if (i + k < bytes.length && (bytes[i + k] & 0xc0) === 0x80) c = (c << 6) | (bytes[i + k] & 63);
          else { ok = false; need = k; break; }
        }
        i += need;
        if (!ok) c = 0xfffd;
      }
      out += String.fromCodePoint(c > 0x10ffff || (c >= 0xd800 && c < 0xe000) ? 0xfffd : c);
    }
    return out;
  }

  function bytesToLatin1(bytes) {
    let out = "";
    for (let i = 0; i < bytes.length; i += 8192) {
      out += String.fromCharCode.apply(null, bytes.slice(i, i + 8192));
    }
    return out;
  }

  function hexEncode(bytes) {
    let out = "";
    for (let i = 0; i < bytes.length; i++) out += (bytes[i] < 16 ? "0" : "") + bytes[i].toString(16);
    return out;
  }

  function hexDecode(str) {
    const s = String(str);
    const bytes = [];
    for (let i = 0; i + 1 < s.length; i += 2) {
      const n = parseInt(s.substr(i, 2), 16);
      bytes.push(Number.isNaN(n) ? 0 : n);
    }
    return bytes;
  }

  class WordArray {
    constructor(bytes) {
      this._bytes = bytes || [];
    }
    // CryptoJS stores big-endian 32-bit signed words.
    get words() {
      const b = this._bytes;
      const words = [];
      for (let i = 0; i < b.length; i += 4) {
        words.push(((b[i] << 24) | ((b[i + 1] || 0) << 16) | ((b[i + 2] || 0) << 8) | (b[i + 3] || 0)) | 0);
      }
      return words;
    }
    get sigBytes() {
      return this._bytes.length;
    }
    toString(encoder) {
      return (encoder || Hex).stringify(this);
    }
    concat(other) {
      this._bytes = this._bytes.concat(other._bytes);
      return this;
    }
    clone() {
      return new WordArray(this._bytes.slice());
    }
  }

  const Utf8 = {
    parse: (s) => new WordArray(utf8Bytes(String(s))),
    stringify: (w) => utf8String(w._bytes),
  };
  const Latin1 = {
    parse: (s) => new WordArray(latin1Bytes(String(s))),
    stringify: (w) => bytesToLatin1(w._bytes),
  };
  const Hex = {
    parse: (s) => new WordArray(hexDecode(s)),
    stringify: (w) => hexEncode(w._bytes),
  };
  const Base64 = {
    parse: (s) => new WordArray(base64Decode(s)),
    stringify: (w) => base64Encode(w._bytes),
  };

  function toWords(v) {
    return v instanceof WordArray ? v : Utf8.parse(v);
  }

  function hasher(alg) {
    return (message) => {
      const hex = hostHash(alg, hexEncode(toWords(message)._bytes));
      return new WordArray(hexDecode(hex));
    };
  }

  function hmac(alg) {
    return (message, key) => {
      const hex = hostHash(alg, hexEncode(toWords(message)._bytes), hexEncode(toWords(key)._bytes));
      return new WordArray(hexDecode(hex));
    };
  }

  env.utf8Base64 = (text) => base64Encode(utf8Bytes(String(text)));

  globalThis.btoa = function btoa(data) {
    return base64Encode(latin1Bytes(String(data)));
  };
  globalThis.atob = function atob(data) {
    return bytesToLatin1(base64Decode(data));
  };
  globalThis.CryptoJS = {
    lib: { WordArray },
    enc: { Utf8, Latin1, Hex, Base64 },
    SHA256: hasher("SHA256"),
    SHA1: hasher("SHA1"),
    MD5: hasher("MD5"),
    HmacSHA256: hmac("SHA256"),
    HmacSHA1: hmac("SHA1"),
  };
})();
