use gpui::{Div, FontWeight, Role, div, prelude::*, px, relative, rgb};
use serde_json::Value;

use crate::presentation::ShellPalette;
use crate::view;

const TILE_LIMIT: usize = 12;

#[derive(Debug, PartialEq)]
struct Tile {
    name: String,
    status: Option<String>,
    progress: f32,
}

impl Tile {
    fn passed(&self) -> bool {
        self.status.as_deref().is_some_and(|status| {
            ["passed", "success", "succeeded", "completed", "ok"]
                .iter()
                .any(|done| status.eq_ignore_ascii_case(done))
        })
    }
}

fn tiles(output: &str) -> Vec<Tile> {
    let Ok(value) = serde_json::from_str::<Value>(output) else {
        return Vec::new();
    };
    let items = value.as_array().or_else(|| {
        ["checks", "results", "items"]
            .iter()
            .find_map(|key| value.get(key).and_then(Value::as_array))
    });
    let text = |item: &Value, keys: &[&str]| {
        keys.iter()
            .find_map(|key| item.get(key).and_then(Value::as_str))
            .map(str::to_owned)
    };
    items
        .into_iter()
        .flatten()
        .filter_map(|item| {
            let mut tile = Tile {
                name: text(item, &["name", "title", "label"])?,
                status: text(item, &["status", "state"]),
                progress: 0.,
            };
            tile.progress = item.get("progress").and_then(Value::as_f64).map_or_else(
                || if tile.passed() { 1. } else { 0. },
                |progress| progress.clamp(0., 1.) as f32,
            );
            Some(tile)
        })
        .collect()
}

fn summary(tiles: &[Tile]) -> String {
    if tiles.is_empty() {
        return "Checks \u{b7} none recorded".to_owned();
    }
    let passed = tiles.iter().filter(|tile| tile.passed()).count();
    format!("{passed} of {} passed", tiles.len())
}

pub(super) fn result_tiles(output: &str, palette: ShellPalette) -> Div {
    let tiles = tiles(output);
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child(summary(&tiles)),
        )
        .child(
            div().flex().flex_wrap().gap(px(14.)).children(
                tiles
                    .into_iter()
                    .take(TILE_LIMIT)
                    .enumerate()
                    .map(|(index, tile)| {
                        let name = view::safe_text(&tile.name);
                        let status = tile
                            .status
                            .as_deref()
                            .map_or_else(|| "No status sent".to_owned(), view::safe_text);
                        div()
                            .id(("mcp-result-tile", index))
                            .debug_selector(move || format!("mcp-result-tile-{index}"))
                            .role(Role::Group)
                            .aria_label(format!("{name}: {status}"))
                            .flex_1()
                            .min_w(px(160.))
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .p(px(20.))
                            .rounded(px(14.))
                            .border_1()
                            .border_color(rgb(palette.divider))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(rgb(palette.secondary_ink))
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_size(px(18.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(palette.ink))
                                    .child(status),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(6.))
                                    .rounded_full()
                                    .bg(rgb(palette.subtle))
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(tile.progress))
                                            .rounded_full()
                                            .bg(rgb(palette.accent_graphic)),
                                    ),
                            )
                    }),
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_count_only_what_the_completed_result_reports() {
        let reported = tiles(
            r#"{"checks":[{"name":"Mac","status":"Passed"},{"name":"Web","status":"passed"},{"name":"Voice","status":"Waiting","progress":0.6}]}"#,
        );
        assert_eq!(summary(&reported), "2 of 3 passed");
        assert_eq!(reported[2].progress, 0.6);
        assert_eq!(
            summary(&tiles("All checks passed")),
            "Checks \u{b7} none recorded"
        );
    }
}
