use super::*;
const HTML: &[u8] = b"<!doctype html><html><head><meta charset='utf-8'></head><body><canvas></canvas></body></html>";
const VALID: &[u8] = br#"{"stick":"arrows","buttons":[{"key":"Space","id":"jump","label":{"en":"Jump","ja":"Jump-ja"},"word":"jump"}]}"#;
#[test]
fn declarative_keys_localized_words_and_external_script_are_bounded() {
    let patch = prepare(
        VALID,
        Some(br#"{"words":{"jump":{"zh":"jump-zh"}}}"#),
        HTML,
        "game/play.html",
        None,
    )
    .unwrap();
    let html = String::from_utf8(patch.html).unwrap();
    let script = String::from_utf8(patch.script).unwrap();
    assert!(html.contains("src=\"../cadre-touch-controls.js\" data-cadre-touch-controls defer"));
    assert!(html.starts_with("<!doctype html>"));
    assert!(script.contains(r#""labels":["Jump","jump-zh","Jump-ja"]"#));
    assert!(script.contains(r#"["ArrowUp","ArrowRight","ArrowDown","ArrowLeft"]"#));
    let hostile =
        br#"{"buttons":[{"key":"KeyA","label":"</script><img src=x onerror=alert(1)>"}]}"#;
    let patch = prepare(hostile, None, HTML, "index.html", None).unwrap();
    assert!(!String::from_utf8(patch.html).unwrap().contains("onerror"));
}
#[test]
fn malformed_oversized_and_executable_declarations_are_refused() {
    for raw in [
        r#"{}"#,
        r#"{"stick":"../escape"}"#,
        r#"{"buttons":[{"key":"MetaLeft"}]}"#,
        r#"{"stick":"wasd","script":"evil.js"}"#,
        r#"{"buttons":[{"key":"Space","onClick":"evil()"}]}"#,
        r#"{"stick":"wasd","buttons":[{"key":"Space","id":"stick"}]}"#,
        r#"{"buttons":[{"key":"Space","id":"same"},{"key":"KeyJ","id":"same"}]}"#,
        r#"{"stick":{"up":"KeyW","right":"KeyD","down":"KeyS","left":"KeyA","more":true}}"#,
    ] {
        assert!(
            prepare(raw.as_bytes(), None, HTML, "index.html", None).is_err(),
            "{raw}"
        );
    }
    assert!(prepare(
        &vec![b' '; MAX_LAYOUT as usize + 1],
        None,
        HTML,
        "index.html",
        None
    )
    .is_err());
    assert!(prepare(
        VALID,
        None,
        &vec![b' '; MAX_HTML as usize + 1],
        "index.html",
        None
    )
    .is_err());
    assert!(prepare(
        VALID,
        Some(&vec![b' '; MAX_WORDS as usize + 1]),
        HTML,
        "index.html",
        None
    )
    .is_err());
    let many = serde_json::json!({"buttons":vec![serde_json::json!({"key":"Space"});7]});
    assert!(prepare(many.to_string().as_bytes(), None, HTML, "index.html", None).is_err());
}
#[test]
fn html_scan_ignores_comments_raw_text_and_quoted_delimiters() {
    let html=br#"<!doctype html><html><body><!-- </body> --><script>const text='</body>';</script><textarea></body></textarea><div title='</body>'>game</div></body></html>"#;
    let patched = prepare(VALID, None, html, "index.html", None).unwrap();
    let text = String::from_utf8(patched.html).unwrap();
    assert!(text.contains("</div><script src=\"cadre-touch-controls.js\" data-cadre-touch-controls defer></script></body>"));
    for html in [
        "<body><!-- unclosed </body>",
        "<body><script>unclosed </body>",
        "<body><base href='https://example.test'></body>",
        "<body><template></body></template></body>",
        "<body><script data-cadre-touch-controls>evil()</script></body>",
        "<body><div title='></body>",
        "<body>missing end",
    ] {
        assert!(
            prepare(VALID, None, html.as_bytes(), "index.html", None).is_err(),
            "{html}"
        );
    }
}
#[test]
fn recaptured_generated_pages_are_exactly_idempotent_but_conflicts_are_refused() {
    let patch = prepare(VALID, None, HTML, "index.html", None).unwrap();
    let again = prepare(VALID, None, &patch.html, "index.html", Some(&patch.script)).unwrap();
    assert_eq!(again.html, patch.html);
    assert_eq!(again.script, patch.script);
    assert!(prepare(
        VALID,
        None,
        &patch.html,
        "index.html",
        Some(b"project script")
    )
    .is_err());
    assert!(prepare(VALID, None, HTML, "index.html", Some(&patch.script)).is_err());
    assert!(prepare(VALID, None, &patch.html, "index.html", None).is_err());
}

#[test]
fn generated_runtime_is_ascii_with_exact_supplementary_labels() {
    let data = "{\"buttons\":[{\"key\":\"Space\",\"label\":\"跳😀\"}]}";
    let patch = prepare(data.as_bytes(), None, HTML, "index.html", None).unwrap();
    assert!(patch.script.is_ascii());
    assert!(String::from_utf8(patch.script)
        .unwrap()
        .contains("\\u8df3\\ud83d\\ude00"));
}

#[test]
fn custom_elements_remain_ordinary_tags_and_invalid_label_maps_are_refused() {
    assert!(prepare(
        VALID,
        None,
        b"<body><script-widget></script-widget><style-widget></style-widget></body>",
        "index.html",
        None
    )
    .is_ok());
    for label in [
        r#"{"en":42,"typo":"Jump"}"#,
        r#"{"en":"Jump","de":"Springen"}"#,
    ] {
        let json = format!(r#"{{"buttons":[{{"key":"Space","label":{label}}}]}}"#);
        assert!(prepare(json.as_bytes(), None, HTML, "index.html", None).is_err());
    }
}

#[test]
fn browser_tag_starts_and_comment_terminators_cannot_hide_active_markup() {
    for html in [
        "<body>1 < 2<base href=\"https://example.test/\"></body>",
        "<body>1 < 2<script>const s=\"</body>\";</script>",
        "<!doctype html><meta charset=iso-2022-jp><body>\u{1b}$B<script>\u{1b}(B<base href='https://example.test/'></script></body>",
        "<body><select><style></select><base href='https://example.test/'></style></body>",
        "<body><select><style></select><script>const s=\"</style></body>\";</script>",
        "<body><frameset><style></frameset><base href='https://example.test/'></style></body>",
        "<body><script>1</script/><base href='https://example.test/'></body>",
        "<body><!-- --!><base href=\"https://example.test/\"> --></body>",
        "<body><!--><base href=\"https://example.test/\"> --></body>",
        "<body><!---><base href=\"https://example.test/\"> --></body>",
        "<body><div title=a\" ><base href='https://example.test/'>\"></body>",
        "<body><div title=a' ><script>const s=\"</body>\";</script>",
    ] {
        assert!(
            prepare(VALID, None, html.as_bytes(), "index.html", None).is_err(),
            "{html}"
        );
    }
    assert!(prepare(
        VALID,
        None,
        b"<!DOCTYPE html><body><div title='1 < 2 > 0' data-x=ok>1 &lt; 2</div></body>",
        "index.html",
        None
    )
    .is_ok());
}
