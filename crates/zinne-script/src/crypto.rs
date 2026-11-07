//! Digests behind the `CryptoJS` subset: SHA-256, SHA-1, MD5 and their HMACs.

use hmac::{Hmac, KeyInit, Mac};
use sha1::{Digest, Sha1};
use sha2::Sha256;

/// Hash `msg` with `alg` (`SHA256`, `SHA1` or `MD5`); with `key`, the HMAC of
/// it (`SHA256` and `SHA1` only). `None` for anything else.
pub(crate) fn digest(alg: &str, msg: &[u8], key: Option<&[u8]>) -> Option<Vec<u8>> {
    match (alg, key) {
        ("SHA256", None) => Some(Sha256::digest(msg).to_vec()),
        ("SHA1", None) => Some(Sha1::digest(msg).to_vec()),
        ("MD5", None) => Some(md5::Md5::digest(msg).to_vec()),
        ("SHA256", Some(key)) => hmac_of::<Hmac<Sha256>>(key, msg),
        ("SHA1", Some(key)) => hmac_of::<Hmac<Sha1>>(key, msg),
        _ => None,
    }
}

fn hmac_of<M: Mac + KeyInit>(key: &[u8], msg: &[u8]) -> Option<Vec<u8>> {
    let mut mac = <M as KeyInit>::new_from_slice(key).ok()?;
    mac.update(msg);
    Some(mac.finalize().into_bytes().to_vec())
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.is_ascii() || !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}
