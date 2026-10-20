//! Serde adapter for byte fields: standard base64, padded.
//! Use as `#[serde(with = "crate::serde_b64")]`.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Deserializer, Serializer};

pub fn serialize<T: AsRef<[u8]>, S: Serializer>(bytes: &T, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&STANDARD.encode(bytes.as_ref()))
}

pub fn deserialize<'de, T: From<Vec<u8>>, D: Deserializer<'de>>(d: D) -> Result<T, D::Error> {
    let text = String::deserialize(d)?;
    STANDARD
        .decode(text)
        .map(T::from)
        .map_err(serde::de::Error::custom)
}
