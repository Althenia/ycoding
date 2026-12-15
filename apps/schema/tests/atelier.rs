use ycoding_schema::{
    DomainDecode, DomainEncode, ObjectEncoder,
    atelier::{Component, Composition, composition},
    parse_json,
    session_message::AssistantText,
};

const CODE: &str = r#"{"v":1,"id":"a","kind":"code","title":"Example","text":"Hello"}"#;

fn block(records: &str) -> String {
    format!("```ycoding-ui\n{records}\n```")
}

fn grid(kind: &str, columns: &str, rows: &str, extra: &str) -> String {
    format!(
        r#"{{"v":1,"id":"b","kind":"{kind}","title":"Example","text":"Summary","columns":[{columns}],"rows":[{rows}]{extra}}}"#
    )
}

fn malformed(record: &str) {
    let result = composition(&block(record));
    assert!(result.components.is_empty());
    assert_eq!(result.issue.as_deref(), Some("Malformed UI component"));
}

#[test]
fn assistant_text_is_preserved_but_model_actions_are_not_components() {
    let record =
        r#"{"v":1,"id":"a","kind":"tool","title":"Check","text":"Preview","action":"run"}"#;
    let markdown = format!("```ycoding-ui\n{record}\n```");
    let message = ObjectEncoder::new()
        .field("type", "text")
        .field("text", markdown.as_str())
        .finish();
    let assistant = AssistantText::decode(&message).unwrap();
    assert_eq!(assistant.encode(), message);
    let line = assistant.text.as_str().unwrap().lines().nth(1).unwrap();
    assert!(
        Component::decode(&parse_json(line).unwrap()).is_err(),
        "model-provided actions must be rejected as UI components"
    );
    let result = composition(assistant.text.as_str().unwrap());
    assert!(result.components.is_empty());
    assert_eq!(result.issue.as_deref(), Some("Malformed UI component"));
}

#[test]
fn only_standalone_markers_outside_examples_open_components() {
    let real = block(CODE);
    for example in [
        CODE.into(),
        format!("inline {real}"),
        format!("    {real}"),
        format!("```ycoding-ui other\n{CODE}\n```"),
        format!("````markdown\n{real}\n````"),
        format!("   ~~~ example\n```\n{real}\n  ~~~~ \t"),
        format!("```text\n{real}"),
    ] {
        assert_eq!(composition(&example), Composition::default());
    }
    let text = format!("````md\n{real}\n````\nNow:\n{real}\nDone.").replace('\n', "\r\n");
    assert_eq!(
        composition(&text),
        Composition {
            components: vec![Component {
                id: "a".into(),
                kind: "code".into(),
                title: "Example".into(),
                text: "Hello".into(),
                ..Component::default()
            }],
            issue: None,
        }
    );
}

#[test]
fn streaming_keeps_complete_records_and_recovers_as_text_arrives() {
    malformed("");
    malformed(" \t");
    assert_eq!(
        composition("```ycoding-ui").issue.as_deref(),
        Some("Partial UI composition")
    );
    let next = CODE.replace(r#""a""#, r#""b""#);
    let start = format!("```ycoding-ui\n{CODE}");
    for pending in [
        start.clone(),
        format!("{start}\n{{\"v\":"),
        format!("{start}\n``` trailing"),
    ] {
        let result = composition(&pending);
        assert_eq!(result.issue.as_deref(), Some("Partial UI composition"));
        assert_eq!(result.components, composition(&block(CODE)).components);
    }
    let closed = composition(&format!("{start}\n{next}\n```"));
    assert_eq!(closed.issue, None);
    assert_eq!(closed.components.len(), 2);
    assert_eq!(closed.components[1].id, "b");
    let broken = composition(&format!("{start}\n{{\n```\n{}", block(&next)));
    assert_eq!(broken.issue.as_deref(), Some("Malformed UI component"));
    assert_eq!(broken.components, closed.components);
}

#[test]
fn unknown_versions_and_kinds_are_skipped_without_claiming_ids() {
    for unsupported in [CODE.replace("code", "custom"), CODE.replace(":1", ":2")] {
        let result = composition(&block(&format!("{unsupported}\n{CODE}")));
        assert_eq!(result.issue.as_deref(), Some("Unsupported UI component"));
        assert_eq!(result.components, composition(&block(CODE)).components);
    }
    let duplicate = CODE.replace("Hello", "Changed");
    let result = composition(&format!("{}\n{}", block(CODE), block(&duplicate)));
    assert_eq!(result.issue.as_deref(), Some("Malformed UI component"));
    assert_eq!(result.components, composition(&block(CODE)).components);
}

#[test]
fn plain_components_accept_only_closed_text_shapes() {
    for kind in ["code", "diff", "tool", "test", "terminal"] {
        let record = CODE.replace("code", kind);
        let result = composition(&block(&record));
        assert_eq!(result.issue, None);
        assert_eq!(result.components[0].kind, kind);
        for extra in [
            r#""rows":[]"#,
            r#""columns":[]"#,
            r#""operation":"add""#,
            r#""callID":"fake""#,
            r#""action":null"#,
        ] {
            malformed(&record.replace('}', &format!(",{extra}}}")));
        }
    }
    for invalid in ["null", "[]", r#"{"v":1}"#, r#"{"id":"x"}"#] {
        malformed(invalid);
    }
    malformed(&CODE.replace(":1", ":\"1\""));
    malformed(&CODE.replace(r#""Hello""#, "null"));
    malformed(&format!("{CODE} {CODE}"));
}

#[test]
fn scalar_limits_count_utf8_bytes_and_reject_unsafe_controls_without_replacement() {
    let full = CODE
        .replace(r#""a""#, &format!("\"{}\"", "A1._-".repeat(12) + "0123"))
        .replace("Example", &"é".repeat(80))
        .replace("Hello", &"🍎".repeat(2048));
    let result = composition(&block(&full));
    assert_eq!(result.issue, None);
    assert_eq!(result.components[0].text, "🍎".repeat(2048));
    for id in ["", "x/y", "a b", "å", &"a".repeat(65)] {
        malformed(&CODE.replace(r#""a""#, &format!("\"{id}\"")));
    }
    for title in [
        "",
        " \u{00a0}",
        r#"a\rb"#,
        r#"a\nb"#,
        r#"a\tb"#,
        &"é".repeat(81),
    ] {
        malformed(&CODE.replace("Example", title));
    }
    for text in [
        "",
        &"🍎".repeat(2049),
        r#"\ud800"#,
        r#"\u0000"#,
        r#"\u001b"#,
        r#"\u007f"#,
        r#"\u009b"#,
        r#"\u061c"#,
        r#"\u200e"#,
        r#"\u200f"#,
        r#"\u202e"#,
        r#"\u2066"#,
        r#"\u2069"#,
    ] {
        malformed(&CODE.replace("Hello", text));
    }
    let escaped = CODE.replace("Hello", r#"\n\t\r\"[[[[[[{{{{\\\ud83c\udf4e"#);
    assert_eq!(
        composition(&block(&escaped)).components[0].text,
        "\n\t\r\"[[[[[[{{{{\\🍎"
    );
}

#[test]
fn tables_require_bounded_rectangular_string_data() {
    let label = format!("\"{}\"", "é".repeat(40));
    let columns = [label.as_str(); 8].join(",");
    let empty_row = format!("[{}]", [r#""""#; 8].join(","));
    let rows = [empty_row.as_str(); 64].join(",");
    let table = grid("table", &columns, &rows, "");
    let result = composition(&block(&table));
    assert_eq!(result.issue, None);
    assert_eq!(result.components[0].columns.len(), 8);
    assert_eq!(result.components[0].rows, vec![vec![""; 8]; 64]);
    let nine_cells = format!("[{}]", [r#""""#; 9].join(","));
    malformed(&grid("table", &format!("{columns},\"X\""), &nine_cells, ""));
    malformed(&grid("table", &columns, &format!("{rows},{empty_row}"), ""));
    let column = r#""X""#;
    let row = format!("[\"{}\"]", "é".repeat(128));
    assert_eq!(
        composition(&block(&grid("table", column, &row, ""))).issue,
        None
    );
    for columns in [
        "",
        r#""""#,
        "1",
        r#""a\tb""#,
        &format!("\"{}\"", "é".repeat(41)),
    ] {
        malformed(&grid("table", columns, &row, ""));
    }
    for rows in [
        "",
        "[]",
        "[1]",
        "null",
        r#"["x","y"]"#,
        r#"["a\nb"]"#,
        &format!("[\"{}\"]", "é".repeat(129)),
    ] {
        malformed(&grid("table", column, rows, ""));
    }
}

#[test]
fn charts_and_diagrams_require_pairs_and_artifacts_allow_only_bounded_arithmetic() {
    let columns = r#""Item","Value""#;
    let rows = r#"["A","-00.50"],["B","0"]"#;
    for kind in ["chart", "diagram", "artifact", "table"] {
        malformed(&CODE.replace("code", kind));
    }
    for kind in ["chart", "diagram"] {
        let result = composition(&block(&grid(kind, columns, rows, "")));
        assert_eq!(result.issue, None);
        assert_eq!(result.components[0].rows[0], ["A", "-00.50"]);
        malformed(&grid(kind, r#""X""#, r#"["1"]"#, ""));
        malformed(&grid(kind, columns, r#"["","1"]"#, ""));
        malformed(&grid(kind, columns, r#"["A",""]"#, ""));
        malformed(&grid(kind, columns, rows, r#", "operation":"add""#));
    }
    for op in ["add", "subtract", "multiply", "divide"] {
        let record = grid(
            "artifact",
            columns,
            r#"["A","-3.25"],["B","text"]"#,
            &format!(r#", "operation":"{op}""#),
        );
        let result = composition(&block(&record));
        assert_eq!(result.issue, None);
        assert_eq!(result.components[0].operation.as_deref(), Some(op));
    }
    malformed(&grid("artifact", columns, rows, ""));
    malformed(&grid(
        "artifact",
        columns,
        rows,
        r#", "operation":"custom""#,
    ));
    for value in [
        ".1", "1.", "1.2.3", "1e3", "+3", "-", "--7", " 1", "1 ", "NaN", "Infinity", "0x20", "２",
    ] {
        let row = format!(r#"["A","{value}"]"#);
        malformed(&grid("chart", columns, &format!("{rows},{row}"), ""));
        malformed(&grid("artifact", columns, &row, r#", "operation":"add""#));
    }
}

#[test]
fn line_and_nesting_limits_reject_only_the_affected_records() {
    let padded = format!("{CODE:<16384}");
    assert_eq!(composition(&block(&padded)), composition(&block(CODE)));
    let over = composition(&block(&format!("{padded} \n{CODE}")));
    assert_eq!(over.issue.as_deref(), Some("UI composition limit exceeded"));
    assert_eq!(over.components, composition(&block(CODE)).components);
    let nested = format!("{}{}", "[".repeat(7000), "]".repeat(7000));
    let result = composition(&block(&format!("{nested}\n{CODE}")));
    assert_eq!(result.issue.as_deref(), Some("Malformed UI component"));
    assert_eq!(result.components, composition(&block(CODE)).components);
}

#[test]
fn budgets_are_shared_across_blocks_and_keep_only_the_bounded_prefix() {
    let line = |i| CODE.replace(r#""a""#, &format!("\"item{i}\""));
    let sixteen = (0..16)
        .map(|i| block(&line(i)))
        .collect::<Vec<_>>()
        .join("\n");
    let result = composition(&sixteen);
    assert_eq!(result.components.len(), 16);
    assert_eq!(result.issue, None);
    let over = composition(&format!("{sixteen}\n{}", block(&line(16))));
    assert_eq!(over.issue.as_deref(), Some("UI composition limit exceeded"));
    assert_eq!(over.components, result.components);
    let full = (0..4)
        .map(|i| block(&format!("{:<16384}", line(i))))
        .collect::<Vec<_>>()
        .join("\n");
    let bounded = composition(&full);
    assert_eq!(bounded.components.len(), 4);
    assert_eq!(bounded.issue, None);
    let over = composition(&format!("{full}\n{}", block(CODE)));
    assert_eq!(over.issue.as_deref(), Some("UI composition limit exceeded"));
    assert_eq!(over.components, bounded.components);
    let mut full_text = block(CODE) + "\n";
    full_text.push_str(&"x".repeat(256 * 1024 - full_text.len()));
    assert_eq!(composition(&full_text), composition(&block(CODE)));
    let too_large = composition(&(full_text + "!"));
    assert!(too_large.components.is_empty());
    assert_eq!(
        too_large.issue.as_deref(),
        Some("UI composition limit exceeded")
    );
    assert_eq!(composition(&"x".repeat(262145)), Composition::default());
}
