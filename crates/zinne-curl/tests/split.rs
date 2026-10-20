use zinne_curl::{CurlError, split_command};

fn w(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn splits_quoting_table() {
    let cases: Vec<(&str, Vec<&str>)> = vec![
        (
            "curl -H 'X: a b' https://x",
            vec!["curl", "-H", "X: a b", "https://x"],
        ),
        ("curl $'{\\\"a\\\":\\'b\\'}' ", vec!["curl", "{\"a\":'b'}"]),
        ("curl \\\r\n  -X POST", vec!["curl", "-X", "POST"]),
        ("curl \\\n  -X POST", vec!["curl", "-X", "POST"]),
        ("curl ^\n -k", vec!["curl", "-k"]),
        ("curl ^\r\n -k", vec!["curl", "-k"]),
        ("curl 'a^b' a^b", vec!["curl", "a^b", "a^b"]),
        ("curl ''", vec!["curl", ""]),
        ("curl \"\" x", vec!["curl", "", "x"]),
        ("  a\tb\n c\r d ", vec!["a", "b", "c", "d"]),
        ("'a'\"b\"c", vec!["abc"]),
        ("'a\\b $x'", vec!["a\\b $x"]),
        ("\"a \\\" \\\\ \\$ \\` \\n b\"", vec!["a \" \\ $ ` \\n b"]),
        ("\"a\\\nb\"", vec!["ab"]),
        ("a\\ b\\x", vec!["a bx"]),
        (
            "$'\\n\\t\\r\\\\\\'\\\"\\a\\b\\e\\f\\v'",
            vec!["\n\t\r\\'\"\u{7}\u{8}\u{1b}\u{c}\u{b}"],
        ),
        ("$'\\x41\\u00e9\\U0001F600\\101\\q'", vec!["Aé😀A\\q"]),
        ("$'\\303\\251'", vec!["é"]),
        ("$'\\xc3\\xa9'", vec!["é"]),
        ("$'\\xff'", vec!["\u{fffd}"]),
        ("a #c d\nb", vec!["a", "b"]),
        ("a b#c", vec!["a", "b#c"]),
        ("# only\n", vec![]),
        ("a '#' \"#\"", vec!["a", "#", "#"]),
    ];
    for (input, expected) in cases {
        let s = split_command(input).unwrap_or_else(|e| panic!("{input:?}: {e}"));
        assert_eq!(s.words, w(&expected), "input {input:?}");
        assert_eq!(s.trailing, None, "input {input:?}");
    }
}

#[test]
fn trailing_starts_at_operator() {
    let cases = [
        ("curl x | jq .", "| jq ."),
        ("curl x; echo", "; echo"),
        ("curl x && echo", "&& echo"),
        ("curl x &", "&"),
        ("curl x|jq", "|jq"),
    ];
    for (input, trailing) in cases {
        let s = split_command(input).unwrap();
        assert_eq!(s.words, w(&["curl", "x"]), "input {input:?}");
        assert_eq!(s.trailing.as_deref(), Some(trailing), "input {input:?}");
    }
    let s = split_command("curl 'a|b' \"c;d\" e\\|f").unwrap();
    assert_eq!(s.words, w(&["curl", "a|b", "c;d", "e|f"]));
    assert_eq!(s.trailing, None);
}

#[test]
fn unterminated_quotes_error() {
    assert_eq!(
        split_command("curl 'abc"),
        Err(CurlError::UnterminatedQuote('\''))
    );
    assert_eq!(
        split_command("curl \"abc"),
        Err(CurlError::UnterminatedQuote('"'))
    );
    assert_eq!(
        split_command("curl $'abc"),
        Err(CurlError::UnterminatedQuote('\''))
    );
}
