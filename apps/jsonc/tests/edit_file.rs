use std::{fs, path::PathBuf};
use ycoding_jsonc::{edit_file, parse};
use ycoding_schema::{JsonValue, parse_json};

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let directory = std::env::temp_dir().join(format!(
            "ycoding-jsonc-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        Self(directory)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn path(segments: &[&str]) -> Vec<String> {
    segments
        .iter()
        .map(|segment| (*segment).to_owned())
        .collect()
}

#[test]
fn edits_keep_comments_and_unrelated_settings() {
    let fixture = Fixture::new("comments");
    let file = fixture.0.join("cli.json");
    fs::create_dir_all(&fixture.0).unwrap();
    fs::write(
        &file,
        "{\n  // leader wait\n  \"leader\": { \"timeout\": 900 },\n  /* layout */\n  \"session\": {\n    \"sidebar\": \"auto\", // keep\n  },\n}\n",
    )
    .unwrap();
    let edits = [
        (
            path(&["session", "sidebar"]),
            JsonValue::String("hide".into()),
        ),
        (
            path(&["session", "thinking"]),
            JsonValue::String("hide".into()),
        ),
    ];
    let value = edit_file(&file, &edits).unwrap();
    let text = fs::read_to_string(&file).unwrap();
    assert_eq!(
        text,
        "{\n  // leader wait\n  \"leader\": { \"timeout\": 900 },\n  /* layout */\n  \"session\": {\n    \"sidebar\": \"hide\", // keep\n    \"thinking\": \"hide\",\n  },\n}\n"
    );
    assert_eq!(value, parse(&text).unwrap());
    assert_eq!(
        value,
        parse_json(
            "{\"leader\":{\"timeout\":900},\"session\":{\"sidebar\":\"hide\",\"thinking\":\"hide\"}}"
        )
        .unwrap()
    );
}

#[test]
fn a_missing_file_is_created_private_with_a_trailing_newline() {
    let fixture = Fixture::new("missing");
    let file = fixture.0.join("nested").join("settings.json");
    edit_file(&file, &[(path(&["keybindings", "new"]), JsonValue::Null)]).unwrap();
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "{\n  \"keybindings\": {\n    \"new\": null\n  }\n}\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(
        fs::read_dir(file.parent().unwrap()).unwrap().count(),
        1,
        "no temporary file is left behind"
    );
}

#[test]
fn an_invalid_file_is_rejected_and_left_unchanged() {
    let fixture = Fixture::new("invalid");
    let file = fixture.0.join("cli.json");
    fs::create_dir_all(&fixture.0).unwrap();
    fs::write(&file, "{ \"mouse\": tru").unwrap();
    assert!(edit_file(&file, &[(path(&["mouse"]), JsonValue::Bool(false))]).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), "{ \"mouse\": tru");
}

#[test]
fn adding_a_sibling_after_a_multiline_value_never_copies_inline_delimiters() {
    for prefix in ["", "// keep\n  "] {
        let input = format!("{prefix}{{\"items\":{{\"first\":{{\n    \"key\": true\n  }}}}}}\n");
        let edited =
            ycoding_jsonc::modify(&input, &path(&["items", "second"]), &JsonValue::Bool(false))
                .unwrap();
        assert_eq!(
            edited,
            format!(
                "{prefix}{{\"items\":{{\"first\":{{\n    \"key\": true\n  }},\n    \"second\": false\n}}}}\n"
            )
        );
        assert_eq!(
            parse(&edited).unwrap(),
            parse_json(r#"{"items":{"first":{"key":true},"second":false}}"#).unwrap()
        );
    }
}
