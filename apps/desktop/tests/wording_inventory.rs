use std::{
    fs,
    path::{Path, PathBuf},
};

const BANNED_IN_ANY_CASE: [&str; 2] = ["unreported", "incomplete"];
const MACHINE_VALUES: [(&str, &str); 1] = [("decision_cli/watch.rs", "incomplete")];

const BANNED_PHRASES: [&str; 6] = [
    "Not reported",
    "Partial data",
    "Loading…",
    "Something went wrong",
    "did not confirm the operation",
    "Queued for preparation",
];

fn product_sources(directory: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("read a source directory") {
        let path = entry.expect("read a source entry").path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if path.is_dir() {
            if name != "visual_fixture" {
                product_sources(&path, files);
            }
        } else if name.ends_with(".rs") && !name.ends_with("_tests.rs") && name != "tests.rs" {
            files.push(path);
        }
    }
}

fn literals(line: &str) -> Vec<(String, &str)> {
    let mut found = Vec::new();
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'"' && !(index > 0 && bytes[index - 1] == b'\'') {
            let start = index + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end] != b'"' {
                end += if bytes[end] == b'\\' { 2 } else { 1 };
            }
            let end = end.min(bytes.len());
            found.push((
                line[start..end].to_owned(),
                &line[(end + 1).min(line.len())..],
            ));
            index = end + 1;
        } else {
            index += 1;
        }
    }
    found
}

fn element_id(literal: &str) -> bool {
    literal.contains('-')
        && literal.chars().all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '-' | '_' | '{' | '}')
        })
}

fn protocol_token(literal: &str, rest: &str, line: &str) -> bool {
    let word = !literal.is_empty()
        && literal
            .chars()
            .all(|character| character.is_ascii_lowercase() || matches!(character, '_' | '-'));
    let rest = rest.trim_start().trim_start_matches(')').trim_start();
    word && (rest.starts_with("=>")
        || rest.starts_with('|')
        || line.contains(" == ")
        || line.contains(" != ")
        || line.contains("matches!("))
}

fn violations(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    product_sources(root, &mut files);
    files.sort();
    let mut found = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).expect("read a product source");
        let machine = |literal: &str| {
            MACHINE_VALUES
                .iter()
                .any(|(path, value)| file.ends_with(path) && literal == *value)
        };
        let lines = text.lines().collect::<Vec<_>>();
        let end = lines
            .windows(2)
            .position(|pair| {
                pair[0].trim() == "#[cfg(test)]"
                    && pair[1].starts_with("mod ")
                    && pair[1].trim_end().ends_with('{')
            })
            .unwrap_or(lines.len());
        for (number, line) in lines[..end].iter().enumerate() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            for (literal, rest) in literals(line) {
                let lowered = literal.to_lowercase();
                let banned_word = BANNED_IN_ANY_CASE.iter().any(|word| lowered.contains(word))
                    && !protocol_token(&literal, rest, line)
                    && !element_id(&literal)
                    && !machine(&literal);
                let banned_phrase = BANNED_PHRASES.iter().any(|phrase| literal.contains(phrase))
                    || matches!(literal.as_str(), "Unavailable" | "Unavailable.");
                if banned_word || banned_phrase {
                    found.push(format!("{}:{}: \"{literal}\"", file.display(), number + 1));
                }
            }
        }
    }
    found
}

#[test]
fn desktop_and_terminal_product_text_avoids_ambiguous_wording() {
    let desktop = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = violations(&desktop.join("src"));
    found.extend(violations(&desktop.join("../tui/src")));
    assert!(
        found.is_empty(),
        "replace these with the specific state, cause and next action:\n{}",
        found.join("\n")
    );
}

#[test]
fn the_inventory_scanner_finds_display_text_and_keeps_protocol_values() {
    let flagged = |line: &str| {
        literals(line).into_iter().any(|(literal, rest)| {
            literal.to_lowercase().contains("incomplete") && !protocol_token(&literal, rest, line)
        })
    };
    assert!(flagged(r#"    .child("incomplete")"#));
    assert!(flagged(r#"    format!("{} · incomplete", cost)"#));
    assert!(!flagged(r#"        "incomplete" => summary(),"#));
    assert!(!flagged(r#"    if status == "incomplete" {"#));
    assert!(!flagged(
        r#"        Some("incomplete") | Some("failed") => {}"#
    ));
    assert!(element_id("usage-model-{index}-{key}-incomplete"));
    assert!(!element_id("Search incomplete"));
}
