use crate::{
    chrome, dialog,
    terminal::{self, Hit, Ink, Line},
    wire,
};
use serde_json::{Value, json};
pub(crate) use ycoding_client::recall::Recall;
use ycoding_client::{Client, Scope};

pub(crate) fn activation_ids(entry: &Value) -> impl Iterator<Item = &str> {
    entry["data"]["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            item["kind"] == "skill"
                && item["method"] != "explicit"
                && matches!(wire::field(item, "stage"), Some("injected" | "restored"))
        })
        .filter_map(|item| wire::field(item, "activationMessageID"))
}

pub(crate) fn resident_entries(app: &crate::session::App) -> impl Iterator<Item = &Value> {
    let messages = &app.transcript.messages;
    let visible = |message: &Value| {
        message["type"] != "compaction"
            && !(matches!(wire::field(message, "type"), Some("system" | "synthetic"))
                && crate::message::internal(message))
    };
    let oldest = messages
        .iter()
        .filter(|message| visible(message))
        .filter_map(|message| message["time"]["created"].as_u64())
        .min();
    app.recall.entries.iter().filter(move |entry| {
        if activation_ids(entry).any(|id| {
            app.transcript
                .find(id)
                .is_some_and(|message| message["type"] == "skill")
        }) {
            return true;
        }
        if let Some(id) = wire::field(&entry["cue"], "messageID") {
            messages
                .iter()
                .any(|message| visible(message) && wire::field(message, "id") == Some(id))
        } else {
            oldest
                .zip(entry["time"]["created"].as_u64())
                .is_some_and(|(start, created)| created >= start)
        }
    })
}

pub(crate) fn lines(event: &Value, expanded: bool, withheld: bool, width: usize) -> Vec<Line> {
    if width == 0 {
        return Vec::new();
    }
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
    let paint = |color| dialog::style(color, chrome::BACKGROUND, false);
    let disclosure = if expanded { "-" } else { "+" };
    let mut spans = if width >= 18 {
        vec![
            (paint(chrome::INFO), " ↺  ".into()),
            (paint(chrome::SUBDUED), format!("{disclosure}    ")),
        ]
    } else {
        let mut compact = vec![(paint(chrome::INFO), "↺".into())];
        if width >= 2 {
            compact.push((paint(chrome::SUBDUED), disclosure.into()));
        }
        if width >= 3 {
            compact.push((paint(chrome::TEXT), " ".into()));
        }
        compact
    };
    let prefix = spans
        .iter()
        .map(|(_, text): &(_, String)| terminal::cell_width(text))
        .sum::<usize>();
    let room = width - prefix;
    let meta_width = terminal::cell_width(&summary.meta);
    let title_width = terminal::cell_width(&summary.title);
    let show_meta = room > meta_width + title_width.min(8);
    let title = terminal::trim_cells(
        &summary.title,
        if show_meta {
            room - meta_width - 1
        } else {
            room
        },
    );
    let used = terminal::cell_width(&title);
    spans.push((paint(chrome::TEXT), title));
    if show_meta {
        spans.push((paint(chrome::SUBDUED), " ".repeat(room - used - meta_width)));
        spans.push((paint(chrome::SUBDUED), summary.meta));
    }
    let row = chrome::line(spans, width, chrome::BACKGROUND).action(hit);
    let mut lines = vec![row];
    if expanded {
        lines.push(Line::new("", Ink::Normal));
        let detail_width = width.saturating_sub(3).max(1);
        let inset = 5.min(detail_width / 3);
        for detail in ycoding_client::recall::details(event, withheld) {
            let toggle = detail.label == "withheld";
            let label = if toggle {
                if withheld { "-" } else { "+" }
            } else {
                &detail.label
            };
            let value = if label.is_empty() {
                detail.value
            } else {
                format!("{label} {}", detail.value)
            };
            for (index, part) in terminal::wrap(&value, detail_width - inset)
                .into_iter()
                .enumerate()
            {
                let mut spans = vec![(paint(chrome::TEXT), " ".repeat(inset))];
                if index == 0
                    && !label.is_empty()
                    && !toggle
                    && let Some(value) = part.strip_prefix(label)
                {
                    spans.push((paint(chrome::LABEL), label.into()));
                    spans.push((paint(chrome::SUBDUED), value.into()));
                } else {
                    let color = if label.is_empty() {
                        chrome::TEXT
                    } else {
                        chrome::SUBDUED
                    };
                    spans.push((paint(color), part));
                }
                let mut line = chrome::line(spans, 0, chrome::BACKGROUND);
                if toggle && index == 0 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend, style::Color};
    use unicode_width::UnicodeWidthStr;

    #[test]
    fn resident_recall_follows_loaded_history_and_compaction_boundary() {
        let mut app = crate::session::App::new(
            ycoding_client::Location {
                directory: "/synthetic".into(),
                workspace_id: None,
            },
            crate::launch::Selection::Exact("ses_test".into()),
        );
        app.recall.entries = vec![
            json!({"id":"old", "time":{"created":10}}),
            json!({"id":"linked", "time":{"created":15}, "cue":{"messageID":"current"}}),
            json!({"id":"new", "time":{"created":30}}),
            json!({"id":"orphan", "time":{"created":40}, "cue":{"messageID":"absent"}}),
        ];
        assert_eq!(resident_entries(&app).count(), 0);
        app.transcript.messages = vec![json!({"id":"current","type":"user","time":{"created":20}})];
        assert_eq!(
            resident_entries(&app)
                .map(|v| v["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["linked", "new"]
        );
        app.transcript
            .messages
            .insert(0, json!({"id":"past","type":"user","time":{"created":5}}));
        assert_eq!(resident_entries(&app).count(), 3);
        app.transcript.messages = vec![
            json!({"id":"compact","type":"compaction","time":{"created":25}}),
            json!({"id":"after","type":"user","time":{"created":28}}),
        ];
        assert_eq!(
            resident_entries(&app)
                .map(|v| v["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["new"]
        );
        app.transcript.messages = vec![
            json!({"id":"checkpoint","type":"synthetic","metadata":{"compactionCheckpoint":{}},"time":{"created":1}}),
        ];
        app.recall.entries.push(
            json!({"id":"hidden-cue", "time":{"created":35}, "cue":{"messageID":"checkpoint"}}),
        );
        assert_eq!(resident_entries(&app).count(), 0);
        app.transcript
            .messages
            .push(json!({"id":"after","type":"user","time":{"created":28}}));
        assert_eq!(
            resident_entries(&app)
                .map(|v| v["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["new"]
        );
    }

    #[test]
    fn recall_draws_semantic_inks_and_keeps_the_disclosures_separate() {
        let event = json!({"id":"evt","data":{"trigger":"cue","outcome":"injected","elapsedMs":20,"injectedTokens":10,"items":[
            {"kind":"memory","id":"guide","stage":"injected","method":"bm25","source":{"id":"docs","revision":"r1"}},
            {"kind":"skill","id":"hidden-skill","stage":"rejected","method":"cue","source":{"id":"skills","revision":"r2"}}
        ]}});
        let width = 40;
        let mut display = Terminal::new(TestBackend::new(width as u16, 16)).unwrap();
        let mut render = |expanded, withheld, monochrome| {
            let frame = terminal::Frame {
                width,
                lines: lines(&event, expanded, withheld, width),
                cursor: None,
            };
            display
                .draw(|target| terminal::render_screen(target, &frame, monochrome))
                .unwrap();
            (frame, display.backend().buffer().clone())
        };
        let (collapsed, buffer) = render(false, false, false);
        let glyph = buffer.cell((1, 0)).unwrap();
        let Color::Rgb(r, g, b) = glyph.fg else {
            panic!("recall marker has no RGB ink")
        };
        assert_eq!(glyph.symbol(), "↺");
        assert_eq!(chrome::INFO, crossterm::style::Color::Rgb { r, g, b });
        assert_eq!(buffer.cell((4, 0)).unwrap().symbol(), "+");
        assert_eq!(collapsed.lines.len(), 1);
        let (expanded, buffer) = render(true, false, true);
        assert_eq!(buffer.cell((4, 0)).unwrap().symbol(), "-");
        let withheld_hit = Hit::Toggle {
            message: "evt".into(),
            part: "recall-withheld".into(),
            target: "recall".into(),
        };
        assert_ne!(expanded.lines[0].hit, Some(withheld_hit.clone()));
        assert!(
            expanded
                .lines
                .iter()
                .any(|line| line.hit.as_ref() == Some(&withheld_hit)
                    && line.text.contains("+ 1 not injected"))
        );
        assert!(
            !expanded
                .lines
                .iter()
                .any(|line| line.text.contains("hidden-skill"))
        );
        let (diagnostics, _) = render(true, true, true);
        assert!(
            diagnostics
                .lines
                .iter()
                .any(|line| line.text.contains("hidden-skill"))
        );
    }

    #[test]
    fn recall_narrow_buffer_keeps_the_outcome_when_metadata_cannot_fit() {
        let event = json!({"id":"evt","data":{"trigger":"cue","outcome":"abstained","elapsedMs":20,"injectedTokens":0,"items":[]},"cue":{"kind":"path","subject":"src/main.rs"}});
        let width = 22;
        let frame = terminal::Frame {
            width,
            lines: lines(&event, false, false, width),
            cursor: None,
        };
        let mut display = Terminal::new(TestBackend::new(width as u16, 3)).unwrap();
        display
            .draw(|target| terminal::render_screen(target, &frame, true))
            .unwrap();
        let buffer = display.backend().buffer();
        let row = (0..width as u16)
            .map(|x| buffer.cell((x, 0)).unwrap().symbol())
            .collect::<String>();
        assert!(row.contains("+"));
        assert!(row.contains("No match"), "{row}");
    }

    #[test]
    fn recall_summary_preserves_right_aligned_metadata_at_narrow_width() {
        let event = json!({"id":"evt","data":{"trigger":"prompt","outcome":"injected","items":[{"kind":"memory","id":"long-name-for-truncation","stage":"injected","method":"bm25","source":{"id":"fixture","revision":"r1"}}],"elapsedMs":25,"injectedTokens":35}});
        for width in [40, 60, 100] {
            let rows = lines(&event, false, false, width);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].text.width(), width);
            assert!(rows[0].text.ends_with("25 ms · ~35 tokens"));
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
