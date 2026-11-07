//! `btoa`, `atob` and the `CryptoJS` subset.

use std::sync::Arc;

use zinne_core::model::Request;
use zinne_script::{Iteration, Limits, Phase, PhaseInput, Script, Vars, run_phase};

fn input(code: &str) -> PhaseInput {
    PhaseInput {
        phase: Phase::Pre,
        scripts: vec![Script {
            origin: "request".into(),
            code: code.into(),
        }],
        request: Request::default(),
        response: None,
        vars: Vars::default(),
        limits: Limits::default(),
        cancelled: Arc::new(|| false),
        iteration: Iteration::default(),
        sender: None,
    }
}

// (snippet, expected console line)
const CASES: &[(&str, &str)] = &[
    ("btoa('id:secret')", "aWQ6c2VjcmV0"),
    ("btoa('hello')", "aGVsbG8="),
    ("atob('aGVsbG8=')", "hello"),
    ("atob(' aGVs\\nbG8= ')", "hello"),
    (
        "CryptoJS.enc.Base64.stringify(CryptoJS.enc.Utf8.parse('id:secret'))",
        "aWQ6c2VjcmV0",
    ),
    (
        "CryptoJS.enc.Utf8.stringify(CryptoJS.enc.Base64.parse('aWQ6c2VjcmV0'))",
        "id:secret",
    ),
    ("CryptoJS.enc.Utf8.parse('é').toString()", "c3a9"),
    ("CryptoJS.enc.Latin1.parse('é').toString()", "e9"),
    (
        "CryptoJS.enc.Hex.stringify(CryptoJS.enc.Hex.parse('00ff'))",
        "00ff",
    ),
    (
        "CryptoJS.SHA256('abc').toString()",
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    ),
    (
        "CryptoJS.SHA1('abc').toString()",
        "a9993e364706816aba3e25717850c26c9cd0d89d",
    ),
    (
        "CryptoJS.MD5('abc').toString()",
        "900150983cd24fb0d6963f7d28e17f72",
    ),
    (
        "CryptoJS.HmacSHA256('The quick brown fox jumps over the lazy dog', 'key').toString()",
        "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8",
    ),
    (
        "CryptoJS.HmacSHA1('The quick brown fox jumps over the lazy dog', 'key').toString()",
        "de7c9b85b8b78aa6bc8a7a36f70a90701c9db4d9",
    ),
    (
        "CryptoJS.SHA256(CryptoJS.enc.Hex.parse('616263')).toString()",
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    ),
    (
        "CryptoJS.enc.Utf8.parse('ab').concat(CryptoJS.enc.Utf8.parse('c')).toString()",
        "616263",
    ),
    ("typeof CryptoJS.AES", "undefined"),
    ("typeof __rc_hash", "undefined"),
    (
        "const w = CryptoJS.enc.Hex.parse('00112233445566'); w.sigBytes + ' ' + w.words.join(',')",
        "7 1122867,1146447360",
    ),
];

#[test]
fn encoding_and_crypto_cases() {
    for (snippet, expected) in CASES {
        let code = format!("console.log(eval({snippet:?}))");
        let out = run_phase(input(&code));
        assert!(out.failures.is_empty(), "{snippet}: {:?}", out.failures);
        let got: Vec<&str> = out.console.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(got, [*expected], "{snippet}");
    }
}

#[test]
fn btoa_rejects_characters_above_latin1() {
    let out = run_phase(input("btoa('€')"));
    assert_eq!(out.failures.len(), 1, "{:?}", out.failures);
    assert!(
        out.failures[0].message.starts_with("InvalidCharacterError"),
        "{}",
        out.failures[0].message
    );
}
