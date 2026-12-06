use super::okf;
use yaml_rust2::Yaml;

struct Layout<'a> {
    bom: &'a str,
    lines: Vec<&'a str>,
    close: usize,
}
fn layout(content: &str) -> Option<Layout<'_>> {
    let (bom, text) = match content.strip_prefix('\u{feff}') {
        Some(rest) => (&content[..content.len() - rest.len()], rest),
        None => ("", content),
    };
    let lines = text.split_inclusive('\n').collect::<Vec<_>>();
    let delimiter = |line: &str| line.trim_end_matches(['\r', '\n']) == "---";
    if !lines.first().is_some_and(|line| delimiter(line)) {
        return None;
    }
    let close = lines
        .iter()
        .enumerate()
        .skip(1)
        .find_map(|(index, line)| delimiter(line).then_some(index))?;
    Some(Layout { bom, lines, close })
}
fn entry_key(line: &str) -> Option<String> {
    let first = line.chars().next()?;
    if first.is_whitespace()
        || first == '#'
        || first == '-' && (line.len() == 1 || line[1..].starts_with([' ', '\t', '\r', '\n']))
    {
        return None;
    }
    let (key, _) = line.split_once(':')?;
    Some(key.trim().trim_matches(['"', '\'']).to_owned())
}
fn span(layout: &Layout<'_>, key: &str) -> Option<(usize, usize)> {
    let start =
        (1..layout.close).find(|index| entry_key(layout.lines[*index]).as_deref() == Some(key))?;
    let mut end = (start + 1..layout.close)
        .find(|index| entry_key(layout.lines[*index]).is_some())
        .unwrap_or(layout.close);
    while end > start + 1 {
        let line = layout.lines[end - 1].trim();
        if line.is_empty() || line.starts_with('#') {
            end -= 1;
        } else {
            break;
        }
    }
    Some((start, end))
}
fn reassemble(layout: &Layout<'_>, lines: Vec<String>) -> String {
    let mut result = String::from(layout.bom);
    for line in lines {
        result.push_str(&line);
    }
    result
}
fn verified(edited: String, content: &str) -> Option<String> {
    let (before, after) = (okf::parse(content), okf::parse(&edited));
    match (before, after) {
        (okf::Parsed::Concept(_), okf::Parsed::Concept(_)) => Some(edited),
        _ => None,
    }
}
fn line_end(layout: &Layout<'_>) -> &'static str {
    if layout
        .lines
        .first()
        .is_some_and(|line| line.ends_with("\r\n"))
    {
        "\r\n"
    } else {
        "\n"
    }
}

pub fn key_text(content: &str, key: &str) -> Option<String> {
    let layout = layout(content)?;
    let (start, end) = span(&layout, key)?;
    Some(layout.lines[start..end].concat().trim_end().to_owned())
}
pub fn remove_key(content: &str, key: &str) -> Option<String> {
    let layout = layout(content)?;
    let Some((start, end)) = span(&layout, key) else {
        return Some(content.to_owned());
    };
    let lines = layout
        .lines
        .iter()
        .enumerate()
        .filter(|(index, _)| !(start..end).contains(index))
        .map(|(_, line)| (*line).to_owned())
        .collect();
    verified(reassemble(&layout, lines), content)
}
pub fn set_key(content: &str, key: &str, rendered: &str) -> Option<String> {
    let layout = layout(content)?;
    let eol = line_end(&layout);
    let entry = rendered
        .lines()
        .map(|line| format!("{line}{eol}"))
        .collect::<Vec<_>>();
    let mut lines = Vec::new();
    match span(&layout, key) {
        Some((start, end)) => {
            for (index, line) in layout.lines.iter().enumerate() {
                if index == start {
                    lines.extend(entry.iter().cloned());
                }
                if !(start..end).contains(&index) {
                    lines.push((*line).to_owned());
                }
            }
        }
        None => {
            for (index, line) in layout.lines.iter().enumerate() {
                if index == layout.close {
                    if let Some(previous) = lines.last_mut()
                        && !previous.ends_with('\n')
                    {
                        previous.push_str(eol);
                    }
                    lines.extend(entry.iter().cloned());
                }
                lines.push((*line).to_owned());
            }
        }
    }
    verified(reassemble(&layout, lines), content)
}
pub fn quote(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.'))
        && !text.starts_with(['-', '.'])
        && !matches!(
            text.to_lowercase().as_str(),
            "null" | "true" | "false" | "yes" | "no" | "on" | "off"
        )
        && text.parse::<f64>().is_err();
    if plain {
        return text.into();
    }
    format!(
        "\"{}\"",
        text.chars()
            .flat_map(|c| match c {
                '"' => vec!['\\', '"'],
                '\\' => vec!['\\', '\\'],
                '\n' => vec!['\\', 'n'],
                '\r' => vec!['\\', 'r'],
                '\t' => vec!['\\', 't'],
                c if c.is_control() => format!("\\u{:04x}", c as u32).chars().collect(),
                c => vec![c],
            })
            .collect::<String>()
    )
}
fn deep_preserved(before: &Yaml, after: &Yaml) -> bool {
    match (before, after) {
        (Yaml::Hash(old), Yaml::Hash(new)) => old.iter().all(|(key, value)| {
            new.get(key)
                .is_some_and(|other| deep_preserved(value, other))
        }),
        (Yaml::Array(old), Yaml::Array(new)) => old == new,
        (Yaml::Hash(_) | Yaml::Array(_), _) => false,
        _ => true,
    }
}

fn unknowns_preserved(before: &Yaml, after: &Yaml, known: &[&str]) -> bool {
    let (Yaml::Hash(old), Yaml::Hash(new)) = (before, after) else {
        return before == after;
    };
    old.iter().all(|(key, value)| {
        if key.as_str().is_some_and(|key| known.contains(&key)) {
            return true;
        }
        new.get(key)
            .is_some_and(|other| deep_preserved(value, other))
    })
}

fn entries_preserved(before: &Yaml, after: &Yaml, family: &str) -> bool {
    let old = okf::items(before);
    let new = okf::items(after);
    if old == new {
        return true;
    }
    let known = match family {
        "sources" => &[
            "id",
            "resource",
            "title",
            "author",
            "usage_count",
            "last_modified",
            "usage_window",
        ][..],
        "verified" => &["by", "at"][..],
        "parameters" => &["name", "type", "required"][..],
        _ => return false,
    };
    for entry in &old {
        let empty = Yaml::Hash(Default::default());
        let known_only = family != "verified"
            && unknowns_preserved(entry, &empty, known)
            && (family != "sources"
                || okf::blank(&entry["usage_window"])
                || unknowns_preserved(&entry["usage_window"], &empty, &["from", "to"]));
        if known_only {
            continue;
        }
        if old.iter().filter(|item| *item == entry).count()
            > new.iter().filter(|item| *item == entry).count()
            && old.iter().filter(|item| *item == entry).count() > 1
        {
            return false;
        }
        if new.contains(entry) {
            continue;
        }
        let identity: &[&str] = match family {
            "sources" => &["id"],
            "verified" => &["by", "at"],
            "parameters" => &["name"],
            _ => return false,
        };
        if identity.iter().any(|key| okf::blank(&entry[*key])) {
            return false;
        }
        if old
            .iter()
            .filter(|item| identity.iter().all(|key| item[*key] == entry[*key]))
            .count()
            != 1
        {
            return false;
        }
        let matches = new
            .iter()
            .filter(|item| identity.iter().all(|key| item[*key] == entry[*key]))
            .collect::<Vec<_>>();
        if matches.len() != 1 || !unknowns_preserved(entry, matches[0], known) {
            return false;
        }
        if family == "sources"
            && !okf::blank(&entry["usage_window"])
            && !unknowns_preserved(
                &entry["usage_window"],
                &matches[0]["usage_window"],
                &["from", "to"],
            )
        {
            return false;
        }
    }
    true
}

pub fn preserve_extensions(before: &str, proposed: &str) -> Option<String> {
    let okf::Parsed::Concept(old) = okf::parse(before) else {
        return None;
    };
    let okf::Parsed::Concept(new) = okf::parse(proposed) else {
        return None;
    };
    let (Yaml::Hash(old_map), Yaml::Hash(new_map)) = (&old.yaml, &new.yaml) else {
        return None;
    };
    let mut merged = proposed.to_owned();
    let mut inserted = Vec::new();
    for key in old_map.keys() {
        let key = key.as_str()?;
        if !okf::KNOWN.contains(&key)
            && let Some(old_value) = old_map.get(&Yaml::String(key.into()))
            && let Some(new_value) = new_map.get(&Yaml::String(key.into()))
            && !deep_preserved(old_value, new_value)
        {
            return None;
        }
        if !new_map.contains_key(&Yaml::String(key.into()))
            && (!okf::KNOWN.contains(&key) || matches!(key, "generated" | "verified"))
        {
            merged = set_key(&merged, key, &key_text(before, key)?)?;
            inserted.push(key.to_owned());
        }
    }
    let okf::Parsed::Concept(result) = okf::parse(&merged) else {
        return None;
    };
    let Yaml::Hash(result_map) = &result.yaml else {
        return None;
    };
    if result.body != new.body
        || result_map.len() != new_map.len() + inserted.len()
        || new_map
            .iter()
            .any(|(key, value)| result_map.get(key) != Some(value))
        || inserted.iter().any(|key| {
            let key = Yaml::String(key.clone());
            result_map.get(&key) != old_map.get(&key)
        })
    {
        return None;
    }
    for (key, known) in [
        ("generated", &["by", "at"][..]),
        ("usage_window", &["from", "to"][..]),
        ("executor", &["resource", "receipt"][..]),
        ("attester", &["resource"][..]),
    ] {
        if !okf::blank(&old.yaml[key])
            && !unknowns_preserved(&old.yaml[key], &result.yaml[key], known)
        {
            return None;
        }
    }
    for key in ["sources", "verified", "parameters"] {
        if !entries_preserved(&old.yaml[key], &result.yaml[key], key) {
            return None;
        }
    }
    Some(merged)
}

pub fn stamp_generated(
    content: &str,
    by: &str,
    at: chrono::DateTime<chrono::Utc>,
) -> Option<String> {
    let actor = by;
    let by = quote(by);
    let timestamp = at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true);
    let at = quote(&timestamp);
    let Some(existing) = key_text(content, "generated") else {
        let result = set_key(
            content,
            "generated",
            &format!("generated: {{ by: {by}, at: {at} }}"),
        )?;
        return verified_stamp(content, result, actor, &timestamp);
    };
    let okf::Parsed::Concept(doc) = okf::parse(content) else {
        return None;
    };
    if !matches!(&doc.yaml["generated"], Yaml::Hash(_)) {
        return None;
    }
    for key in ["by", "at"] {
        if !matches!(
            &doc.yaml["generated"][key],
            Yaml::String(_) | Yaml::Null | Yaml::BadValue
        ) {
            return None;
        }
    }
    let (head, rest) = existing.split_once(':')?;
    let trimmed = rest.trim_start();
    let rendered = if trimmed.starts_with('{') {
        let mut quote_state = None;
        let mut escaped = false;
        let mut depth = 0usize;
        let mut start = 1usize;
        let mut pieces = Vec::new();
        let mut end = None;
        for (i, ch) in trimmed.char_indices().skip(1) {
            if let Some(q) = quote_state {
                if escaped {
                    escaped = false;
                    continue;
                }
                if ch == '\\' && q == '"' {
                    escaped = true;
                    continue;
                }
                if ch == q {
                    quote_state = None;
                }
                continue;
            }
            match ch {
                '\'' | '"' => quote_state = Some(ch),
                '{' | '[' => depth += 1,
                '}' if depth == 0 => {
                    pieces.push(&trimmed[start..i]);
                    end = Some(i);
                    break;
                }
                '}' | ']' => depth = depth.checked_sub(1)?,
                ',' if depth == 0 => {
                    pieces.push(&trimmed[start..i]);
                    start = i + 1;
                }
                '\n' | '\r' | '#' => return None,
                _ => {}
            }
        }
        let end = end?;
        let mut found_by = false;
        let mut found_at = false;
        let mut output = Vec::new();
        for piece in pieces {
            if piece.trim().is_empty() {
                continue;
            }
            let (key, value) = piece.split_once(':')?;
            let name = key.trim().trim_matches(['\'', '"']);
            let replacement = match name {
                "by" => {
                    found_by = true;
                    Some(by.as_str())
                }
                "at" => {
                    found_at = true;
                    Some(at.as_str())
                }
                _ => None,
            };
            if let Some(replacement) = replacement {
                if value.trim_start().starts_with(['&', '*', '|', '>']) {
                    return None;
                }
                let leading = value.len() - value.trim_start().len();
                let trailing = value.len() - value.trim_end().len();
                output.push(format!(
                    "{key}:{}{replacement}{}",
                    &value[..leading],
                    &value[value.len() - trailing..]
                ));
            } else {
                output.push(piece.to_owned());
            }
        }
        if !found_by {
            output.push(format!(" by: {by}"));
        }
        if !found_at {
            output.push(format!(" at: {at}"));
        }
        format!(
            "{head}: {}{{{}}}{}",
            &rest[..rest.len() - trimmed.len()],
            output.join(","),
            &trimmed[end + 1..]
        )
    } else if rest
        .lines()
        .next()
        .is_none_or(|line| line.trim().is_empty())
    {
        let lines = existing.lines().collect::<Vec<_>>();
        let indent = lines
            .iter()
            .skip(1)
            .find(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
            .map(|line| line.len() - line.trim_start_matches(' ').len())?;
        if indent == 0 {
            return None;
        }
        let mut result = vec![lines[0].to_owned()];
        let mut found_by = false;
        let mut found_at = false;
        for (index, line) in lines.iter().enumerate().skip(1) {
            let spaces = line.len() - line.trim_start_matches(' ').len();
            let value = if spaces == indent {
                line.trim_start().split_once(':')
            } else {
                None
            };
            if let Some((key, raw)) = value {
                let replacement = match key.trim().trim_matches(['\'', '"']) {
                    "by" => {
                        found_by = true;
                        Some(by.as_str())
                    }
                    "at" => {
                        found_at = true;
                        Some(at.as_str())
                    }
                    _ => None,
                };
                if let Some(replacement) = replacement {
                    if raw.trim_start().starts_with(['&', '*', '|', '>']) {
                        return None;
                    }
                    if lines.get(index + 1).is_some_and(|next| {
                        !next.trim().is_empty()
                            && !next.trim_start().starts_with('#')
                            && next.len() - next.trim_start_matches(' ').len() > indent
                    }) {
                        return None;
                    }
                    let comment = raw.find(" #").map_or("", |offset| &raw[offset..]);
                    result.push(format!(
                        "{}{}: {replacement}{comment}",
                        " ".repeat(indent),
                        key
                    ));
                    continue;
                }
            }
            result.push((*line).to_owned());
        }
        if !found_by {
            result.push(format!("{}by: {by}", " ".repeat(indent)));
        }
        if !found_at {
            result.push(format!("{}at: {at}", " ".repeat(indent)));
        }
        result.join("\n")
    } else {
        return None;
    };
    let result = set_key(content, "generated", &rendered)?;
    verified_stamp(content, result, actor, &timestamp)
}

fn verified_stamp(content: &str, result: String, by: &str, at: &str) -> Option<String> {
    let (okf::Parsed::Concept(before), okf::Parsed::Concept(after)) =
        (okf::parse(content), okf::parse(&result))
    else {
        return None;
    };
    let (Yaml::Hash(old), Yaml::Hash(new)) = (&before.yaml, &after.yaml) else {
        return None;
    };
    let generated = Yaml::String("generated".into());
    if before.body != after.body
        || new.len() != old.len() + usize::from(!old.contains_key(&generated))
        || old
            .iter()
            .any(|(key, value)| key != &generated && new.get(key) != Some(value))
        || (matches!(&before.yaml["generated"], Yaml::Hash(_))
            && match (&before.yaml["generated"], &after.yaml["generated"]) {
                (Yaml::Hash(old), Yaml::Hash(new)) => old.iter().any(|(key, value)| {
                    !matches!(key.as_str(), Some("by" | "at")) && new.get(key) != Some(value)
                }),
                _ => true,
            })
        || after.yaml["generated"]["by"].as_str() != Some(by)
        || after.yaml["generated"]["at"].as_str() != Some(at)
    {
        return None;
    }
    Some(result)
}

#[cfg(test)]
mod preservation_regression {
    use super::*;
    use chrono::{TimeZone, Utc};

    #[test]
    fn omitted_top_level_extensions_and_verification_history_are_retained() {
        let before = "---\ntype: Note\nx-owner: { name: ops, nested: [a, b] } # keep\nverified: { by: 'human:a', at: '2026-01-01' }\n---\nOld\n";
        let after = "---\ntype: Note\n---\nNew\n";
        let merged = preserve_extensions(before, after).unwrap();
        assert!(merged.contains("x-owner: { name: ops, nested: [a, b] } # keep"));
        assert!(merged.contains("verified: { by: 'human:a', at: '2026-01-01' }"));
        assert!(merged.ends_with("New\n"));
    }

    #[test]
    fn ambiguous_or_removed_nested_extensions_and_events_are_rejected() {
        let before = "---\ntype: Note\nsources: [{ id: a, resource: /a, x-owner: ops }]\nverified: [{ by: 'human:a', at: '2026-01-01' }, { by: 'human:b', at: '2026-01-02' }]\n---\nBody\n";
        let missing_nested = before.replace(", x-owner: ops", "");
        assert!(preserve_extensions(before, &missing_nested).is_none());
        let missing_event = before.replace(", { by: 'human:b', at: '2026-01-02' }", "");
        assert!(preserve_extensions(before, &missing_event).is_none());
        assert_eq!(preserve_extensions(before, before).as_deref(), Some(before));
    }

    #[test]
    fn known_only_sources_and_parameters_can_be_changed_or_removed() {
        let before = "---\ntype: Note\nsources: [{ id: a, resource: /a, usage_window: { from: '2026-01-01', to: '2026-02-01' } }]\nparameters: [{ name: year, type: integer }]\nverified: { by: 'human:a', at: '2026-01-01' }\n---\nBody\n";
        let after = "---\ntype: Note\nsources: [{ id: b, resource: /b }]\nverified: { by: 'human:a', at: '2026-01-01' }\n---\nBody changed\n";
        assert_eq!(preserve_extensions(before, after).as_deref(), Some(after));
        let nested = before.replace("to: '2026-02-01'", "to: '2026-02-01', x-extra: keep");
        assert!(preserve_extensions(&nested, after).is_none());
    }

    #[test]
    fn ambiguous_old_identities_and_misidentified_keys_are_rejected() {
        let before = "---\ntype: Note\nsources: [{ id: a, x-extra: one }, { id: a, x-extra: two }]\n---\nBody\n";
        let after = "---\ntype: Note\nsources: [{ id: a, x-extra: one }]\n---\nBody\n";
        assert!(preserve_extensions(before, after).is_none());
        let before = "---\ntype: Note\nx-extra: keep\n---\nBody\n";
        let after = "---\ntype: Note\n\"x-extra: unrelated\": safe\n---\nBody changed\n";
        assert!(preserve_extensions(before, after).is_none());
        let unsafe_stamp = "---\ntype: Note\n\"generated: unrelated\": safe\n---\nBody\n";
        assert!(stamp_generated(unsafe_stamp, "agent/1", Utc::now()).is_none());
    }

    #[test]
    fn generated_stamp_keeps_extensions_and_subsecond_precision() {
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
            + chrono::Duration::milliseconds(250);
        for content in [
            "---\ntype: Note\ngenerated: { by: old/1, at: '2026-01-01', x-meta: { owner: ops } }\n---\nBody\n",
            "---\ntype: Note\ngenerated:\n  by: old/1\n  at: '2026-01-01'\n  x-meta: { owner: ops } # retained\n---\nBody\n",
        ] {
            let stamped = stamp_generated(content, "new/1", now).unwrap();
            assert!(stamped.contains("x-meta: { owner: ops }"), "{stamped}");
            let okf::Parsed::Concept(doc) = okf::parse(&stamped) else {
                panic!("invalid stamped concept")
            };
            assert_eq!(doc.meta.generated.unwrap().at, Some(now));
        }
    }
}
