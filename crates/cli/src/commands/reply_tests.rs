use super::*;

#[test]
fn a_step_line_splits_like_a_shell_line_and_parses_as_the_verb_it_names() {
    assert_eq!(
        split_words(r#"type "hello world" --into 'Name field' a\ b"#).unwrap(),
        ["type", "hello world", "--into", "Name field", "a b"]
    );
    assert_eq!(split_words(r#"tap """#).unwrap(), ["tap", ""]);
    assert!(split_words("tap 'x").is_err());
    let step = parse_step_line(r#"type "hello world" --into @e3 --submit"#).unwrap();
    assert_eq!(step["kind"], "type");
    assert_eq!(step["text"], "hello world");
    assert_eq!(step["into"], json!({"ref": "e3"}));
    assert_eq!(step["submit"], true);
    assert_eq!(
        parse_step_line("wait gone:Loading").unwrap(),
        json!({"kind": "wait", "condition": {"gone": {"text": "Loading"}}})
    );
    assert!(
        parse_step_line("type --secret")
            .unwrap_err()
            .contains("secret")
    );
    assert!(parse_step_line("devices").unwrap_err().contains("batch"));
    assert_eq!(
        parse_step_line("wait gone:Loading --timeout 800").unwrap()["timeout_ms"],
        800
    );
    for (line, flag) in [
        ("press home --device android:emulator-9999", "`--device`"),
        ("tap One --timeout 800", "`--timeout`"),
        ("tap One --no-settle", "`--no-settle`"),
    ] {
        let why = parse_step_line(line).unwrap_err();
        assert!(why.contains(flag) && why.contains("on the batch"), "{why}");
    }
    assert!(parse_step_line("").is_err());
    assert!(parse_step_line("tap").is_err());
}
