use super::*;
use crate::{
    atelier::View,
    ui::{self, Read, State},
};

const COOLER: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/cooler.md");
const BICYCLE: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/bicycle.md");
const KEY: &str = "msg_candidate-cooler";
const DRAFT: &str = "Why does the plate run hot?";
const SAVED: &str = "65.8 °C · 80 W · 75 % · 60 s";
const STRESS: &str = "68.2 °C · 95 W · 85 % · 60 s";

fn answer(prompt: &str, response: &str) -> State {
    let mut state = super::evidence::composition();
    let Read::Ready(messages) = &mut state.chat.transcript else {
        unreachable!()
    };
    messages.value[0].text = prompt.into();
    messages.value[0].parts = vec![ui::MessagePart::Text(prompt.into())];
    messages.value[1].text = response.into();
    messages.value[1].parts = vec![ui::MessagePart::Text(response.into())];
    state
}

pub(super) fn cooler() -> State {
    answer(
        "How does a tower cooler keep the CPU cool under load?",
        COOLER,
    )
}

pub(super) fn bicycle() -> State {
    answer(
        "Break down a seven-speed bicycle in 3D, show me how the drivetrain works, and let me change gears.",
        BICYCLE,
    )
}

fn shown(prefix: &str) -> Option<String> {
    GEOMETRY.with(|geometry| {
        geometry
            .borrow()
            .as_ref()?
            .keys()
            .find_map(|name| name.strip_prefix(prefix).map(str::to_owned))
    })
}

fn visible(desktop: &Desktop, name: &str) -> Result<Option<[f32; 4]>, String> {
    let rect = probe(name).ok_or_else(|| format!("Missing {name}"))?;
    let area = desktop.scroll.bounds();
    let (top, bottom) = (f32::from(area.top()) + 8., f32::from(area.bottom()) - 8.);
    if rect[1] >= top && rect[1] + rect[3] <= bottom {
        return Ok(Some(rect));
    }
    let offset = desktop.scroll.offset();
    let shift = rect[1] + rect[3] / 2. - (top + bottom) / 2.;
    desktop
        .scroll
        .set_offset(gpui::point(offset.x, offset.y - px(shift)));
    Ok(None)
}

fn press(desktop: &Desktop, window: &mut Window, cx: &mut App, name: &str) -> Result<bool, String> {
    let Some([x, y, w, h]) = visible(desktop, name)? else {
        return Ok(false);
    };
    click_at(window, cx, x + w / 2., y + h / 2.);
    Ok(true)
}

fn dial(
    desktop: &Desktop,
    window: &mut Window,
    cx: &mut App,
    input: &str,
    target: f64,
    unit: &str,
) -> Result<bool, String> {
    let current = shown(&format!("readout-{KEY}-{input}="))
        .and_then(|text| text.trim_end_matches(unit).trim().parse::<f64>().ok())
        .ok_or_else(|| format!("Missing readout for {input}"))?;
    if current == target {
        return Ok(true);
    }
    let direction = if current < target { "more" } else { "less" };
    if (current - target).abs() > 3. {
        let Some([x, y, w, h]) = visible(desktop, &format!("slider-{KEY}-{input}"))? else {
            return Ok(false);
        };
        let (min, max) = if input == "power" {
            (0., 150.)
        } else {
            (0., 100.)
        };
        let fraction = ((target - min) / (max - min)) as f32;
        click_at(window, cx, x + 8. + (w - 16.) * fraction, y + h / 2.);
        return Ok(false);
    }
    press(desktop, window, cx, &format!("{direction}-{KEY}-{input}"))?;
    Ok(false)
}

pub fn intelligent_journey(viewport: Option<&str>, output: Option<PathBuf>) -> Result<(), String> {
    let mut phase = 0;
    run_click_journey(
        viewport,
        cooler(),
        "Cooler scenario saved in Focus, read on Board and Timeline, inspected and restored as a copy.",
        |desktop| desktop.atelier_view = View::Focus,
        move |desktop, window, cx| {
            let capture = |window: &mut Window, name: &str| -> Result<(), String> {
                if let Some(dir) = &output {
                    fs::create_dir_all(dir).map_err(|error| error.to_string())?;
                    window
                        .render_to_image()
                        .map_err(|error| error.to_string())?
                        .save(dir.join(format!("{name}.png")))
                        .map_err(|error| error.to_string())?;
                }
                Ok(())
            };
            let temperature = shown(&format!("readout-{KEY}-temp="));
            let step = (|| -> Result<bool, String> {
                match phase {
                    0 if probe(&format!("part-{KEY}-plate")).is_some() => {
                        press(desktop, window, cx, &format!("part-{KEY}-plate"))
                    }
                    1 if probe(&format!("part-detail-{KEY}-plate")).is_some() => {
                        dial(desktop, window, cx, "power", 80., "W")
                    }
                    2 => dial(desktop, window, cx, "fan", 75., "%"),
                    3 => {
                        if temperature.as_deref() != Some("65.8 °C") {
                            return Err(format!("80 W at 75 % shows {temperature:?}"));
                        }
                        desktop.composer.set_text(DRAFT);
                        desktop.read_composer();
                        press(desktop, window, cx, &format!("save-{KEY}"))
                    }
                    4 if probe(&format!("saved-{KEY}-1")).is_some() => {
                        capture(window, "focus-saved")?;
                        desktop.atelier_view = View::Canvas;
                        Ok(true)
                    }
                    5 => {
                        let line = shown(&format!("board-block-{KEY}="))
                            .ok_or("Board does not show the answer block")?;
                        let expected = format!(
                            "Tower cooler under load · {SAVED} · Manual settings · Cold plate · 1 saved scenario"
                        );
                        if line != expected {
                            return Err(format!("Board shows {line:?}, expected {expected:?}"));
                        }
                        let [_, _, width, height] = probe(&format!("board-block-{KEY}={line}"))
                            .ok_or("Board line has no geometry")?;
                        let text = format!("▸ {line}");
                        let run = window.text_style().to_run(text.len());
                        let needed = window
                            .text_system()
                            .shape_line(text.into(), px(12.), &[run], None)
                            .width;
                        let lines = (f32::from(needed) / width).ceil();
                        if height < lines * 12. {
                            return Err(format!(
                                "Board line clipped at 100 %: {width:.0}x{height:.0} holds {:.0} px of text",
                                f32::from(needed)
                            ));
                        }
                        capture(window, "board")?;
                        desktop.atelier_view = View::Focus;
                        Ok(true)
                    }
                    6 if probe(&format!("preset-{KEY}-workload-2")).is_some() => {
                        press(desktop, window, cx, &format!("preset-{KEY}-workload-2"))
                    }
                    7 if temperature.as_deref() == Some("68.2 °C") => {
                        desktop.atelier_view = View::Timeline;
                        Ok(true)
                    }
                    8 => {
                        let saved = shown(&format!("timeline-saved-{KEY}-1="))
                            .ok_or("Timeline does not show the saved scenario")?;
                        let live = shown(&format!("timeline-live-{KEY}="))
                            .ok_or("Timeline does not show the live scenario")?;
                        if saved != SAVED || live != STRESS {
                            return Err(format!("Timeline saved {saved:?} live {live:?}"));
                        }
                        capture(window, "timeline")?;
                        let [x, y, w, h] = probe(&format!("timeline-inspect-{KEY}-1"))
                            .ok_or("Missing timeline-inspect")?;
                        click_at(window, cx, x + w / 2., y + h / 2.);
                        Ok(true)
                    }
                    9 if desktop.atelier_view != View::Focus => {
                        Err("Inspect in Focus did not open Focus".into())
                    }
                    9 if probe(&format!("live-{KEY}")).is_some() => {
                        if temperature.as_deref() != Some("65.8 °C") {
                            return Err(format!("Saved scenario shows {temperature:?}"));
                        }
                        if desktop.draft.text() != DRAFT {
                            return Err(format!("Draft changed to {:?}", desktop.draft.text()));
                        }
                        capture(window, "focus-inspecting-saved")?;
                        press(desktop, window, cx, &format!("live-{KEY}"))
                    }
                    10 if probe(&format!("live-{KEY}")).is_none() => {
                        if temperature.as_deref() != Some("68.2 °C") {
                            return Err(format!("Return to live shows {temperature:?}"));
                        }
                        press(desktop, window, cx, &format!("restore-saved-{KEY}-1"))
                    }
                    11 if temperature.as_deref() == Some("65.8 °C") => {
                        if probe(&format!("saved-{KEY}-2")).is_some() {
                            return Err("Restoring a copy added history".into());
                        }
                        if probe(&format!("part-detail-{KEY}-plate")).is_none() {
                            return Err("Restored copy lost the selected part".into());
                        }
                        if desktop.draft.text() != DRAFT {
                            return Err("Draft lost after restore".into());
                        }
                        capture(window, "focus-restored")?;
                        Ok(true)
                    }
                    _ => Ok(false),
                }
            })();
            match step {
                Err(error) => Some(Err(format!("phase {phase}: {error}"))),
                Ok(true) if phase == 11 => Some(Ok(())),
                Ok(advanced) => {
                    if advanced {
                        phase += 1;
                    }
                    window.refresh();
                    None
                }
            }
        },
    )
}
