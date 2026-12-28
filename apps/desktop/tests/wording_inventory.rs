use std::{
    fs,
    path::{Path, PathBuf},
};

const BANNED_IN_ANY_CASE: [&str; 2] = ["unreported", "incomplete"];
const MACHINE_VALUES: [(&str, &str); 1] = [("decision_cli/watch.rs", "incomplete")];
const MANDATED_COST_QUALIFIERS: [(&str, &str); 3] = [
    ("gpui_host/companion/usage_dock.rs", "$0.00 · incomplete"),
    ("gpui_host/companion/usage_dock.rs", "{} · incomplete"),
    (
        "gpui_host/companion/usage_dock.rs",
        "{} · incomplete ({} unpriced)",
    ),
];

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

fn mandated_cost_qualifier(file: &Path, literal: &str) -> bool {
    MANDATED_COST_QUALIFIERS
        .iter()
        .any(|(path, value)| file.ends_with(path) && literal == *value)
}

fn is_violation(file: &Path, line: &str, literal: &str, rest: &str) -> bool {
    let machine = MACHINE_VALUES
        .iter()
        .any(|(path, value)| file.ends_with(path) && literal == *value);
    let lowered = literal.to_lowercase();
    let banned_word = BANNED_IN_ANY_CASE.iter().any(|word| lowered.contains(word))
        && !protocol_token(literal, rest, line)
        && !element_id(literal)
        && !machine
        && !mandated_cost_qualifier(file, literal);
    let banned_phrase = BANNED_PHRASES.iter().any(|phrase| literal.contains(phrase))
        || matches!(literal, "Unavailable" | "Unavailable.");
    banned_word || banned_phrase
}

fn violations(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    product_sources(root, &mut files);
    files.sort();
    let mut found = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).expect("read a product source");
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
                if is_violation(&file, line, &literal, rest) {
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
    let other_file = Path::new("apps/desktop/src/usage.rs");
    let usage_dock = Path::new("apps/desktop/src/gpui_host/companion/usage_dock.rs");
    let flagged = |file: &Path, line: &str| {
        literals(line)
            .into_iter()
            .any(|(literal, rest)| is_violation(file, line, &literal, rest))
    };
    assert!(flagged(other_file, r#"    .child("incomplete")"#));
    assert!(flagged(
        other_file,
        r#"    format!("{} · incomplete", cost)"#
    ));
    assert!(flagged(other_file, r#"    "$0.00 · incomplete".into()"#));
    for file in [other_file, Path::new("apps/tui/src/usage/dashboard.rs")] {
        assert!(flagged(file, r#"    " · incomplete""#));
        assert!(flagged(file, r#"    format!("{}%{incomplete}", amount)"#));
        assert!(flagged(file, r#"    .child("Cache hit incomplete")"#));
        assert!(!flagged(file, r#"    .child("Cache hit not reported")"#));
    }
    assert!(!flagged(
        other_file,
        r#"        "incomplete" => summary(),"#
    ));
    assert!(!flagged(other_file, r#"    if status == "incomplete" {"#));
    assert!(!flagged(
        other_file,
        r#"        Some("incomplete") | Some("failed") => {}"#
    ));
    assert!(!flagged(usage_dock, r#"    "$0.00 · incomplete".into()"#));
    assert!(!flagged(
        usage_dock,
        r#"    |sum| format!("{} · incomplete", format_cost(sum)),"#
    ));
    assert!(!flagged(
        usage_dock,
        r#"    "{} · incomplete ({} unpriced)","#
    ));
    assert!(flagged(usage_dock, r#"    .child("incomplete")"#));
    assert!(flagged(
        usage_dock,
        r#"    "$0.00 · incomplete data".into()"#
    ));
    assert!(flagged(
        usage_dock,
        r#"    quota.status.as_deref().unwrap_or("unreported")"#
    ));
    assert!(element_id("usage-model-{index}-{key}-incomplete"));
    assert!(!element_id("Search incomplete"));
}

#[test]
fn native_cache_rates_qualify_only_partial_measurements() {
    use serde_json::json;
    use ycoding_client::usage::cache_hit;

    let mut total =
        json!({"tokens":{"input":1600,"cache":{"read":700,"write":100}},"cacheReportedInput":1400});
    assert_eq!(cache_hit(&total), "50% · incomplete");
    total["tokens"]["input"] = json!(600);
    assert_eq!(cache_hit(&total), "50%");
    total["cacheReportedInput"] = serde_json::Value::Null;
    assert_eq!(cache_hit(&total), "not reported");
}
