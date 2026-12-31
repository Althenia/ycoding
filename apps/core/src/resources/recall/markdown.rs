use super::document::Document;
use ring::digest::{SHA256, digest};
use std::collections::HashSet;

pub const CHUNK_REVISION: &str = "chunk-v1";
const TARGET_TOKENS: usize = 192;
const MAX_CHUNK_TOKENS: usize = 256;
const HARD_MAX_TOKENS: usize = 380;
const OVERLAP_TOKENS: usize = 24;
const NEAR_DUPLICATE_JACCARD: f64 = 0.90;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub heading_path: Vec<String>,
    pub section: Option<std::ops::Range<usize>>,
    pub text: String,
    pub hash: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    pub headings: Vec<String>,
    pub chunks: Vec<Chunk>,
}

pub fn positive_description(text: &str) -> &str {
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();
    let mut best: Option<usize> = None;
    for marker in ["not for ", "do not use for "] {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(marker) {
            let idx = search_from + rel;
            if is_sentence_boundary(bytes, idx) {
                best = Some(best.map_or(idx, |prev| prev.min(idx)));
                break;
            }
            search_from = idx + marker.len();
        }
    }
    match best {
        Some(idx) => text[..idx].trim_end(),
        None => text.trim(),
    }
}

fn is_sentence_boundary(bytes: &[u8], idx: usize) -> bool {
    if idx == 0 {
        return true;
    }
    let mut cursor = idx;
    while cursor > 0 && bytes[cursor - 1].is_ascii_whitespace() {
        if bytes[cursor - 1] == b'\n' {
            return true;
        }
        cursor -= 1;
    }
    cursor == 0 || matches!(bytes[cursor - 1], b'.' | b'!' | b'?' | b';' | b'\n')
}

pub fn estimate_tokens(text: &str) -> usize {
    let mut tokens = 0usize;
    let mut run = 0usize;
    for ch in text.chars() {
        if ch.is_alphanumeric() {
            run += 1;
        } else {
            if run > 0 {
                tokens += run.div_ceil(4);
                run = 0;
            }
            if !ch.is_whitespace() {
                tokens += 1;
            }
        }
    }
    if run > 0 {
        tokens += run.div_ceil(4);
    }
    tokens
}

pub fn parse(doc: &Document) -> Parsed {
    let description = positive_description(&doc.fields.description);
    let sections = split_sections(&doc.fields.body);
    let headings = sections
        .iter()
        .filter_map(|s| s.heading_path.last().cloned())
        .collect::<Vec<_>>();

    let mut raw_chunks: Vec<Chunk> = Vec::new();
    let title = doc.fields.title.trim();
    let path_hint = path_context(&doc.source.path, title);
    let lead_meta = build_lead_metadata(doc, description, path_hint.as_deref());

    if sections.is_empty() || sections.iter().all(|s| s.blocks.is_empty()) {
        let mut text = String::new();
        if !title.is_empty() {
            text.push_str(title);
            text.push_str(". ");
        }
        if !lead_meta.is_empty() {
            text.push_str(&lead_meta);
        }
        if !text.trim().is_empty() {
            raw_chunks.push(make_chunk(Vec::new(), text.trim().to_owned()));
        }
    } else {
        for (section_idx, section) in sections.iter().enumerate() {
            let prefix = chunk_prefix(
                title,
                path_hint.as_deref(),
                &section.heading_path,
                if section_idx == 0 { &lead_meta } else { "" },
            );
            let prefix_tokens = estimate_tokens(&prefix);
            let body_target = TARGET_TOKENS.saturating_sub(prefix_tokens).max(64);
            let body_max = MAX_CHUNK_TOKENS
                .saturating_sub(prefix_tokens)
                .clamp(96, HARD_MAX_TOKENS.saturating_sub(prefix_tokens).max(96));

            if section.blocks.is_empty() {
                if !prefix.trim().is_empty() {
                    raw_chunks.push(make_chunk(
                        section.heading_path.clone(),
                        prefix.trim().to_owned(),
                    ));
                }
                continue;
            }

            let first = raw_chunks.len();
            let mut current = String::new();
            let mut current_tokens = 0usize;
            for block in &section.blocks {
                let block_tokens = estimate_tokens(block);
                if block_tokens > body_max {
                    if !current.trim().is_empty() {
                        raw_chunks.push(make_chunk(
                            section.heading_path.clone(),
                            join_prefix(&prefix, current.trim()),
                        ));
                        current.clear();
                        current_tokens = 0;
                    }
                    for piece in split_oversized(block, body_max, OVERLAP_TOKENS) {
                        raw_chunks.push(make_chunk(
                            section.heading_path.clone(),
                            join_prefix(&prefix, piece.trim()),
                        ));
                    }
                    continue;
                }
                if !current.is_empty()
                    && (current_tokens + block_tokens > body_max
                        || (current_tokens >= body_target
                            && current_tokens + block_tokens > TARGET_TOKENS))
                {
                    raw_chunks.push(make_chunk(
                        section.heading_path.clone(),
                        join_prefix(&prefix, current.trim()),
                    ));
                    current.clear();
                    current_tokens = 0;
                }
                if !current.is_empty() {
                    current.push_str("\n\n");
                }
                current.push_str(block);
                current_tokens += block_tokens;
            }
            if !current.trim().is_empty() {
                raw_chunks.push(make_chunk(
                    section.heading_path.clone(),
                    join_prefix(&prefix, current.trim()),
                ));
            }
            for chunk in &mut raw_chunks[first..] {
                chunk.section.clone_from(&section.span);
            }
        }
    }

    let chunks = deduplicate_chunks(raw_chunks);
    Parsed { headings, chunks }
}

fn path_context(path: &str, title: &str) -> Option<String> {
    let trimmed = path.trim().trim_end_matches(".md");
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(title) {
        return None;
    }
    Some(trimmed.to_owned())
}

fn build_lead_metadata(doc: &Document, description: &str, path_hint: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(path) = path_hint
        && doc.fields.body.trim().is_empty()
    {
        parts.push(path.to_owned());
    }
    if !description.is_empty() {
        parts.push(description.to_owned());
    }
    if !doc.fields.tags.is_empty() {
        parts.push(format!("Tags: {}", doc.fields.tags.join(", ")));
    }
    if !doc.fields.keywords.is_empty() && doc.fields.body.trim().is_empty() {
        parts.push(format!("Keywords: {}", doc.fields.keywords.join(", ")));
    }
    parts.join(". ")
}

fn chunk_prefix(
    title: &str,
    path_hint: Option<&str>,
    heading_path: &[String],
    lead_meta: &str,
) -> String {
    let mut breadcrumb = Vec::new();
    if !title.is_empty() {
        breadcrumb.push(title.to_owned());
    }
    for heading in heading_path {
        if !breadcrumb
            .last()
            .is_some_and(|last| last.eq_ignore_ascii_case(heading))
        {
            breadcrumb.push(heading.clone());
        }
    }
    let mut header = String::new();
    if !breadcrumb.is_empty() {
        header.push_str(&breadcrumb.join(" > "));
    }
    if let Some(path) = path_hint
        && !breadcrumb
            .iter()
            .any(|part| part.eq_ignore_ascii_case(path))
    {
        if !header.is_empty() {
            header.push_str(" [");
            header.push_str(path);
            header.push(']');
        } else {
            header.push_str(path);
        }
    }
    if !lead_meta.is_empty() {
        if !header.is_empty() {
            header.push('\n');
        }
        header.push_str(lead_meta);
    }
    header
}

fn join_prefix(prefix: &str, body: &str) -> String {
    if prefix.is_empty() {
        body.to_owned()
    } else if body.is_empty() {
        prefix.to_owned()
    } else {
        format!("{prefix}\n\n{body}")
    }
}

struct Section {
    span: Option<std::ops::Range<usize>>,
    heading_path: Vec<String>,
    blocks: Vec<String>,
}

fn split_sections(body: &str) -> Vec<Section> {
    let mut sections: Vec<Section> = Vec::new();
    let mut stack: Vec<(u8, String)> = Vec::new();
    let mut blocks: Vec<String> = Vec::new();
    let mut current_block = Vec::<&str>::new();
    let mut fence: Option<(char, usize)> = None;

    let flush_block = |blocks: &mut Vec<String>, current: &mut Vec<&str>| {
        if !current.is_empty() {
            let text = current.join("\n").trim().to_owned();
            if !text.is_empty() {
                blocks.push(text);
            }
            current.clear();
        }
    };

    let mut start = 0;
    let mut offset = 0;
    for raw in body.split_inclusive('\n') {
        let line = raw.trim_end_matches(['\r', '\n']);
        let position = offset;
        offset += raw.len();
        let trimmed = line.trim_start();
        if let Some((fence_ch, fence_len)) = fence {
            current_block.push(line);
            if is_closing_fence(trimmed, fence_ch, fence_len) {
                fence = None;
                flush_block(&mut blocks, &mut current_block);
            }
            continue;
        }

        if let Some(opened) = opening_fence(trimmed) {
            flush_block(&mut blocks, &mut current_block);
            fence = Some(opened);
            current_block.push(line);
            continue;
        }

        if let Some((level, heading)) = parse_atx_heading(trimmed) {
            flush_block(&mut blocks, &mut current_block);
            if !blocks.is_empty() || !stack.is_empty() {
                sections.push(Section {
                    span: (!stack.is_empty() && !blocks.is_empty()).then_some(start..position),
                    heading_path: stack.iter().map(|(_, h)| h.clone()).collect(),
                    blocks: std::mem::take(&mut blocks),
                });
            }
            while stack.last().is_some_and(|(prev, _)| *prev >= level) {
                stack.pop();
            }
            start = position;
            stack.push((level, heading));
            continue;
        }

        if trimmed.is_empty() {
            flush_block(&mut blocks, &mut current_block);
        } else {
            current_block.push(line);
        }
    }

    flush_block(&mut blocks, &mut current_block);
    if !blocks.is_empty() || !stack.is_empty() {
        sections.push(Section {
            span: (fence.is_none() && !stack.is_empty() && !blocks.is_empty())
                .then_some(start..body.len()),
            heading_path: stack.iter().map(|(_, h)| h.clone()).collect(),
            blocks,
        });
    }
    sections
}

fn opening_fence(trimmed: &str) -> Option<(char, usize)> {
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    (count >= 3).then_some((first, count))
}

fn is_closing_fence(trimmed: &str, ch: char, min_len: usize) -> bool {
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    count >= min_len && trimmed[count * ch.len_utf8()..].trim().is_empty()
}

fn parse_atx_heading(trimmed: &str) -> Option<(u8, String)> {
    let hashes = trimmed.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
        return None;
    }
    let text = rest.trim().trim_end_matches('#').trim();
    (!text.is_empty()).then(|| (hashes as u8, text.to_owned()))
}

fn split_oversized(block: &str, max_tokens: usize, overlap_tokens: usize) -> Vec<String> {
    let lines: Vec<&str> = block.lines().collect();
    if lines.len() > 1 {
        let mut out = Vec::new();
        let mut start = 0usize;
        while start < lines.len() {
            let mut end = start;
            let mut tokens = 0usize;
            while end < lines.len() {
                let line_tokens = estimate_tokens(lines[end]).max(1);
                if end > start && tokens + line_tokens > max_tokens {
                    break;
                }
                tokens += line_tokens;
                end += 1;
            }
            if end == start {
                end = start + 1;
            }
            let slice = lines[start..end].join("\n");
            if estimate_tokens(&slice) > max_tokens && end == start + 1 {
                out.extend(split_by_words(lines[start], max_tokens, overlap_tokens));
            } else {
                out.push(slice);
            }
            if end >= lines.len() {
                break;
            }
            let mut back = end;
            let mut carried = 0usize;
            while back > start + 1 && carried < overlap_tokens {
                back -= 1;
                carried += estimate_tokens(lines[back]).max(1);
            }
            start = back.max(start + 1);
        }
        return out;
    }
    split_by_words(block, max_tokens, overlap_tokens)
}

fn split_by_words(text: &str, max_tokens: usize, overlap_tokens: usize) -> Vec<String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < words.len() {
        let mut end = start;
        let mut tokens = 0usize;
        while end < words.len() {
            let w_tokens = estimate_tokens(words[end]).max(1);
            if end > start && tokens + w_tokens > max_tokens {
                break;
            }
            tokens += w_tokens;
            end += 1;
        }
        if end == start {
            end = start + 1;
        }
        out.push(words[start..end].join(" "));
        if end >= words.len() {
            break;
        }
        let mut back = end;
        let mut carried = 0usize;
        while back > start + 1 && carried < overlap_tokens {
            back -= 1;
            carried += estimate_tokens(words[back]).max(1);
        }
        start = back.max(start + 1);
    }
    out
}

fn make_chunk(heading_path: Vec<String>, text: String) -> Chunk {
    let normalized = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let hash: String = digest(&SHA256, format!("{CHUNK_REVISION}:{normalized}").as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Chunk {
        section: None,
        heading_path,
        text,
        hash,
    }
}

fn deduplicate_chunks(chunks: Vec<Chunk>) -> Vec<Chunk> {
    let mut kept: Vec<(Chunk, HashSet<String>)> = Vec::new();
    let mut seen_hashes = HashSet::new();
    for chunk in chunks {
        if !seen_hashes.insert(chunk.hash.clone()) {
            continue;
        }
        let tokens = chunk_token_set(&chunk.text);
        let duplicate = !tokens.is_empty()
            && kept
                .iter()
                .any(|(_, existing)| jaccard(&tokens, existing) >= NEAR_DUPLICATE_JACCARD);
        if !duplicate {
            kept.push((chunk, tokens));
        }
    }
    kept.into_iter().map(|(chunk, _)| chunk).collect()
}

fn chunk_token_set(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|t| t.len() >= 2)
        .map(|t| t.to_ascii_lowercase())
        .collect()
}

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let inter = a.intersection(b).count();
    let union = a.len() + b.len() - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

pub fn chunk_hash_overlap(a: &[String], b: &[String]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let set_a: HashSet<&str> = a.iter().map(String::as_str).collect();
    let set_b: HashSet<&str> = b.iter().map(String::as_str).collect();
    let inter = set_a.intersection(&set_b).count();
    let min_len = set_a.len().min(set_b.len());
    if min_len == 0 {
        0.0
    } else {
        inter as f64 / min_len as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::recall::document::{Fields, Kind, Lifecycle, Scope, Source};

    fn sample(body: &str) -> Document {
        Document {
            id: "guide/runtime".into(),
            kind: Kind::Concept,
            scope: Scope::Workspace,
            source: Source {
                path: "guide/runtime.md".into(),
                revision: "1".into(),
                content_hash: "h1".into(),
            },
            fields: Fields {
                title: "Runtime Guide".into(),
                description: "Core runtime design.".into(),
                body: body.into(),
                ..Fields::default()
            },
            lifecycle: Lifecycle::default(),
        }
    }

    #[test]
    fn strips_negative_routing_clauses_at_sentence_boundaries() {
        let input = "Implement Java services. Use when touching pom.xml. Not for Kotlin code (kotlin-developer).";
        assert_eq!(
            positive_description(input),
            "Implement Java services. Use when touching pom.xml."
        );
        let kept = "Handles cannot for loop edge cases in parser.";
        assert_eq!(positive_description(kept), kept);
    }

    #[test]
    fn respects_headings_and_ignores_hashes_inside_code_fences() {
        let md = "# Top\n\nIntro paragraph.\n\n## Config\n\n```toml\n# Not a heading\nkey = 1\n```\n\n## Limits\n\nBound concurrency.\n";
        let parsed = parse(&sample(md));
        assert_eq!(parsed.headings, ["Top", "Config", "Limits"]);
        assert_eq!(parsed.chunks.len(), 3);
        assert!(
            parsed.chunks[1]
                .text
                .contains("Runtime Guide > Top > Config")
        );
        assert!(parsed.chunks[1].text.contains("# Not a heading"));
        assert!(
            parsed.chunks[2]
                .text
                .contains("Runtime Guide > Top > Limits")
        );
        assert!(!parsed.chunks[2].text.contains("key = 1"));
    }

    #[test]
    fn splits_long_sections_within_token_limit_and_deduplicates_repeats() {
        let repeated =
            "Consistent hashing assigns partitions to nodes deterministically using a ring. "
                .repeat(30);
        let md = format!(
            "# Sharding\n\n{repeated}\n\n## Duplicate\n\nIdentical short note.\n\n## Duplicate\n\nIdentical short note.\n"
        );
        let parsed = parse(&sample(&md));
        assert!(parsed.chunks.len() >= 2);
        for chunk in &parsed.chunks {
            assert!(
                estimate_tokens(&chunk.text) <= HARD_MAX_TOKENS,
                "chunk exceeded hard token cap: {}",
                estimate_tokens(&chunk.text)
            );
        }
        let dup_count = parsed
            .chunks
            .iter()
            .filter(|c| c.text.contains("Identical short note."))
            .count();
        assert_eq!(dup_count, 1, "identical chunks must be deduplicated");
    }
}
