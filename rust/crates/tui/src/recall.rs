use crate::{
    terminal::{Hit, Ink, Line},
    wire,
};
use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
pub(crate) use ycoding_client::recall::Recall;
use ycoding_client::{Client, Scope};

fn clip(text: &str, width: usize) -> String {
    let mut used = 0;
    text.graphemes(true)
        .take_while(|glyph| {
            used += glyph.width();
            used <= width
        })
        .collect()
}

pub(crate) fn lines(event: &Value, expanded: bool, withheld: bool, width: usize) -> Vec<Line> {
    let Some(id) = wire::field(event, "id") else {
        return Vec::new();
    };
    let Some(summary) = ycoding_client::recall::summary(event) else {
        return Vec::new();
    };
    let hit = Hit::Toggle {
        message: id.into(),
        part: "recall".into(),
        target: "recall".into(),
    };
    let prefix = clip(
        &format!(" ↺  {}    ", if expanded { "-" } else { "+" }),
        width,
    );
    let meta = clip(&summary.meta, width.saturating_sub(prefix.width()));
    let available = width.saturating_sub(prefix.width() + meta.width() + 1);
    let title = clip(&summary.title, available);
    let spaces = width.saturating_sub(prefix.width() + title.width() + meta.width());
    let mut row = Line::new(
        format!("{prefix}{title}{}{meta}", " ".repeat(spaces)),
        Ink::Normal,
    )
    .action(hit);
    row.spans = vec![
        (
            crossterm::style::ContentStyle::default(),
            format!("{prefix}{title}{}", " ".repeat(spaces)),
        ),
        (
            crossterm::style::ContentStyle {
                foreground_color: Some(crate::dialog::SUBDUED),
                ..Default::default()
            },
            meta,
        ),
    ];
    let mut lines = vec![
        Line::new(
            format!(" {}", "─".repeat(width.saturating_sub(1))),
            Ink::Subdued,
        ),
        row,
    ];
    if expanded {
        lines.push(Line::new("", Ink::Normal));
        for detail in ycoding_client::recall::details(event, withheld) {
            let value = if detail.label == "withheld" {
                format!(
                    "        {} {}",
                    if withheld { "-" } else { "+" },
                    detail.value
                )
            } else if detail.label.is_empty() {
                format!("        {}", detail.value)
            } else {
                format!("        {} {}", detail.label, detail.value)
            };
            let mut remaining = value.as_str();
            while !remaining.is_empty() {
                let part = clip(remaining, width.max(1));
                if part.is_empty() {
                    break;
                }
                remaining = &remaining[part.len()..];
                let mut line = Line::new(part, Ink::Subdued);
                if detail.label == "withheld" {
                    line = line.action(Hit::Toggle {
                        message: id.into(),
                        part: "recall-withheld".into(),
                        target: "recall".into(),
                    });
                }
                lines.push(line);
            }
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recall_summary_preserves_right_aligned_metadata_at_narrow_width() {
        let event = json!({"id":"evt","data":{"trigger":"prompt","outcome":"injected","items":[{"kind":"memory","id":"long-name-for-truncation","stage":"injected","method":"bm25","source":{"id":"fixture","revision":"r1"}}],"elapsedMs":25,"injectedTokens":35}});
        for width in [40, 60, 100] {
            let rows = lines(&event, false, false, width);
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[1].text.width(), width);
            assert!(rows[1].text.ends_with("25 ms · ~35 tokens"));
            assert!(rows[0].text.contains('─'));
        }
        for width in [1, 4, 12] {
            assert!(
                lines(&event, false, false, width)
                    .iter()
                    .all(|row| row.text.width() <= width)
            );
        }
    }
}

pub(crate) async fn load(client: &Client, id: &str) -> std::io::Result<Recall> {
    let mut stream = client
        .subscribe(
            "session.log",
            Scope::Session(id.into()),
            wire::encode(json!({"params":{"sessionID":id},"query":{"follow":false}})),
        )
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    let mut recall = Recall::default();
    while let Some(event) = stream
        .next()
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))?
    {
        recall.event(&wire::decode(event)?);
    }
    Ok(recall)
}
