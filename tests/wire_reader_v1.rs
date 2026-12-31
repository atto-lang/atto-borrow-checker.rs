//! The JSON reader must take time proportional to the document, because
//! reports and MCP requests can come from anywhere.
use atto_borrow_checker::wire_v1::{parse_json, write_json, Json};
use std::time::Instant;

fn text(source: &str) -> Result<String, String> {
    match parse_json(source) {
        Ok(Json::Str(text)) => Ok(text),
        Ok(other) => panic!("not a string: {other:?}"),
        Err(error) => Err(error.to_string()),
    }
}

#[test]
fn strings_keep_every_character() {
    for plain in [
        "",
        "a",
        "é",
        "日本語",
        "🦀🦀",
        "a é 日 🦀 z",
        "\u{7f}\u{80}\u{ffff}",
    ] {
        assert_eq!(text(&format!("\"{plain}\"")).unwrap(), plain);
    }
    let escaped = r#""é\n日\"\\🦀\u00e9\ud83e\udd80x""#;
    assert_eq!(text(escaped).unwrap(), "é\n日\"\\🦀é🦀x");
    for bad in [
        "\"é",
        "\"a\u{1}\"",
        "\"日\n\"",
        r#""日\x""#,
        r#""\ud83e日""#,
    ] {
        assert!(text(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_repeated_key_is_refused_wherever_it_is() {
    let object = |keys: &[usize]| {
        let fields: Vec<String> = keys.iter().map(|key| format!("\"k{key}\":1")).collect();
        format!("{{{}}}", fields.join(","))
    };
    // 32 is where the reader switches from scanning to an index.
    for size in [1, 2, 31, 32, 33, 34, 80] {
        let mut keys: Vec<usize> = (0..size).collect();
        let source = object(&keys);
        assert_eq!(write_json(&parse_json(&source).unwrap()), source);
        for repeated in [0, size / 2, size - 1] {
            keys.push(repeated);
            let error = parse_json(&object(&keys)).unwrap_err().to_string();
            assert!(error.contains("duplicate object key"), "{size}: {error}");
            keys.pop();
        }
    }
}

#[test]
fn large_documents_are_read_in_proportional_time() {
    let start = Instant::now();
    let strings = format!("[{}\"\"]", "\"instructionId\",".repeat(500_000));
    assert!(parse_json(&strings).is_ok());
    let fields: Vec<String> = (0..500_000).map(|key| format!("\"k{key}\":1")).collect();
    assert!(parse_json(&format!("{{{}}}", fields.join(","))).is_ok());
    // Seconds at worst in a debug build. Rescanning took many minutes.
    assert!(start.elapsed().as_secs() < 60);
}
