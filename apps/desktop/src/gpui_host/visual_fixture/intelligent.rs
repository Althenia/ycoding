use super::*;
use crate::{
    atelier::View,
    ui::{self, Read, State},
};

const COOLER: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/cooler.md");
const BICYCLE: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/bicycle.md");
const LENS: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/lens.md");
const WORKERS: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/workers.md");
const NEW_SUBJECT: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/new-subject.md");
const KEY: &str = "msg_candidate-cooler";
const LENS_KEY: &str = "msg_candidate-lens";
const LENS_DRAFT: &str = "Set aperture to f/4";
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

pub(super) fn lens() -> State {
    answer(
        "Can you break down a 50 mm lens in 3D and show me how aperture works?",
        LENS,
    )
}

pub(super) fn workers() -> State {
    answer(
        "How does worker concurrency affect backlog and latency?",
        WORKERS,
    )
}

pub(super) fn new_subject() -> State {
    answer(
        "How much paint do I need for a 4 m by 2.5 m wall?",
        NEW_SUBJECT,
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

pub(super) fn visible(desktop: &Desktop, name: &str) -> Result<Option<[f32; 4]>, String> {
    let rect = probe(name).ok_or_else(|| format!("Missing {name}"))?;
    if name.starts_with("board-scope-") {
        return Ok(Some(rect));
    }
    let scroll = match desktop.atelier_view {
        View::Canvas => &desktop.atelier_scroll,
        View::Timeline => &desktop.atelier_timeline_scroll,
        _ => &desktop.scroll,
    };
    let area = scroll.bounds();
    let floating = if desktop.atelier_view == View::Canvas {
        desktop.atelier_floating.get()
    } else {
        0.
    };
    let (top, bottom) = (
        f32::from(area.top()) + 8.,
        f32::from(area.bottom()) - floating - 8.,
    );
    if rect[1] >= top && rect[1] + rect[3] <= bottom {
        return Ok(Some(rect));
    }
    let offset = scroll.offset();
    let shift = rect[1] + rect[3] / 2. - (top + bottom) / 2.;
    scroll.set_offset(gpui::point(offset.x, offset.y - px(shift)));
    Ok(None)
}

fn scope_pressed(name: &str) -> Result<(), String> {
    let active = probe("board-scope-active").ok_or("No Board scope is pressed")?;
    if probe(name) != Some(active) {
        return Err(format!("{name} is not the pressed Board scope"));
    }
    Ok(())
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
    let range = if input == "power" {
        (0., 150.)
    } else {
        (0., 100.)
    };
    dial_in(desktop, window, cx, (KEY, input, range), target, unit)
}

fn dial_in(
    desktop: &Desktop,
    window: &mut Window,
    cx: &mut App,
    (key, input, (min, max)): (&str, &str, (f64, f64)),
    target: f64,
    unit: &str,
) -> Result<bool, String> {
    let current = shown(&format!("readout-{key}-{input}="))
        .and_then(|text| text.trim_end_matches(unit).trim().parse::<f64>().ok())
        .ok_or_else(|| format!("Missing readout for {input}"))?;
    steer(
        desktop,
        window,
        cx,
        (key, input, (min, max)),
        current,
        target,
    )
}

fn steer(
    desktop: &Desktop,
    window: &mut Window,
    cx: &mut App,
    (key, input, (min, max)): (&str, &str, (f64, f64)),
    current: f64,
    target: f64,
) -> Result<bool, String> {
    if current == target {
        return Ok(true);
    }
    let direction = if current < target { "more" } else { "less" };
    if (current - target).abs() > 3. {
        let Some([x, y, w, h]) = visible(desktop, &format!("slider-{key}-{input}"))? else {
            return Ok(false);
        };
        let fraction = ((target - min) / (max - min)) as f32;
        click_at(window, cx, x + 8. + (w - 16.) * fraction, y + h / 2.);
        return Ok(false);
    }
    press(desktop, window, cx, &format!("{direction}-{key}-{input}"))?;
    Ok(false)
}

pub fn intelligent_journey(viewport: Option<&str>, output: Option<PathBuf>) -> Result<(), String> {
    let mut waited = 0;
    let mut phase = 0;
    run_click_journey(
        viewport,
        cooler(),
        "Cooler scenario saved in Focus, read on Board and Timeline, inspected and restored as a copy (a new revision).",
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
                    5 if probe("board-prompt-lanes").is_some() => {
                        let variant = shown(&format!("variant-{KEY}-1="))
                            .ok_or("Board shows no saved variant beside the working result")?;
                        if variant != SAVED {
                            return Err(format!(
                                "Variant lane shows {variant:?}, expected {SAVED:?}"
                            ));
                        }
                        let width = |name: &str| {
                            probe(name)
                                .map(|rect| rect[2])
                                .ok_or(format!("Missing {name}"))
                        };
                        let (chat, result, variants) = (
                            width("board-lane-conversation")?,
                            width("board-lane-result")?,
                            width("board-lane-variants")?,
                        );
                        if !(result > chat && result > variants) {
                            return Err(format!(
                                "Lane widths {chat:.0}/{result:.0}/{variants:.0} do not give the working result the centre"
                            ));
                        }
                        capture(window, "board-lanes")?;
                        scope_pressed("board-scope-prompt")?;
                        press(desktop, window, cx, "board-scope-project")
                    }
                    6 if probe("board-prompt-lanes").is_some() => {
                        waited += 1;
                        if waited > 40 {
                            return Err(format!(
                                "Project scope did not replace the prompt lanes; view {:?}",
                                desktop.atelier_view
                            ));
                        }
                        Ok(false)
                    }
                    6 if probe("board-prompt-lanes").is_none() => {
                        scope_pressed("board-scope-project")?;
                        println!("Board scope pressed: Prompt, then Project");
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
                    7 if probe(&format!("preset-{KEY}-workload-2")).is_some() => {
                        press(desktop, window, cx, &format!("preset-{KEY}-workload-2"))
                    }
                    8 if temperature.as_deref() == Some("68.2 °C") => {
                        desktop.atelier_view = View::Timeline;
                        Ok(true)
                    }
                    9 => {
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
                    10 if desktop.atelier_view != View::Focus => {
                        Err("Inspect in Focus did not open Focus".into())
                    }
                    10 if probe(&format!("live-{KEY}")).is_some() => {
                        if temperature.as_deref() != Some("65.8 °C") {
                            return Err(format!("Saved scenario shows {temperature:?}"));
                        }
                        if desktop.draft.text() != DRAFT {
                            return Err(format!("Draft changed to {:?}", desktop.draft.text()));
                        }
                        capture(window, "focus-inspecting-saved")?;
                        press(desktop, window, cx, &format!("live-{KEY}"))
                    }
                    11 if probe(&format!("live-{KEY}")).is_none() => {
                        if temperature.as_deref() != Some("68.2 °C") {
                            return Err(format!("Return to live shows {temperature:?}"));
                        }
                        press(desktop, window, cx, &format!("restore-saved-{KEY}-1"))
                    }
                    12 if temperature.as_deref() == Some("65.8 °C") => {
                        if probe(&format!("saved-{KEY}-2")).is_none() {
                            return Err("Restoring did not append a revision".into());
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
                Ok(true) if phase == 12 => Some(Ok(())),
                Ok(advanced) => {
                    if advanced {
                        phase += 1;
                    }
                    JOURNEY_PHASE.set(phase);
                    window.refresh();
                    None
                }
            }
        },
    )
}

fn capture(output: &Option<PathBuf>, window: &mut Window, name: &str) -> Result<(), String> {
    let Some(dir) = output else {
        return Ok(());
    };
    fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    window
        .render_to_image()
        .map_err(|error| error.to_string())?
        .save(dir.join(format!("{name}.png")))
        .map_err(|error| error.to_string())
}

fn expect_readouts(key: &str, expected: &[(&str, &str)]) -> Result<(), String> {
    for (node, value) in expected {
        let shown = shown(&format!("readout-{key}-{node}="));
        if shown.as_deref() != Some(*value) {
            return Err(format!("{node} shows {shown:?}, expected {value:?}"));
        }
    }
    Ok(())
}

fn lens_spec() -> Result<serde_json::Value, String> {
    let block = LENS
        .split("```ycoding-ui\n")
        .nth(1)
        .and_then(|rest| rest.split("\n```").next())
        .ok_or("The lens answer carries no view block")?;
    serde_json::from_str(block).map_err(|error| error.to_string())
}

fn lens_stop(key: &str) -> Result<f64, String> {
    let spec = lens_spec()?;
    let table = spec["nodes"]
        .as_array()
        .and_then(|nodes| nodes.iter().find(|node| node["id"] == "aperture"))
        .and_then(|node| node["expr"]["table"].as_array())
        .ok_or("The lens answer declares no aperture table")?;
    let reading = shown(&format!("readout-{key}-aperture="))
        .and_then(|text| text.trim().parse::<f64>().ok())
        .ok_or("Missing readout for aperture")?;
    table
        .iter()
        .find_map(|row| {
            let (stop, number) = (row[0].as_f64()?, row[1].as_f64()?);
            ((number - reading).abs() < 1e-9).then_some(stop)
        })
        .ok_or_else(|| format!("No aperture stop reads ƒ/{reading}"))
}

fn portrait_preset(key: &str) -> Result<(String, String), String> {
    let spec = lens_spec()?;
    let input = spec["inputs"]
        .as_array()
        .and_then(|inputs| inputs.iter().find(|input| input["type"] == "scenario"))
        .ok_or("The lens answer offers no scenario input")?;
    let position = input["scenarios"]
        .as_array()
        .and_then(|ids| {
            ids.iter().position(|id| {
                spec["scenarios"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|scenario| scenario["id"] == *id && scenario["label"] == "Portrait")
            })
        })
        .ok_or("The lens answer offers no Portrait preset")?;
    let input = input["id"].as_str().ok_or("The scenario input has no id")?;
    Ok((
        format!("preset-{key}-{input}-{position}"),
        format!("scenario-{key}-{input}=Portrait preset"),
    ))
}

pub fn lens_journey(viewport: Option<&str>, output: Option<PathBuf>) -> Result<(), String> {
    let mut phase = 0;
    let key = LENS_KEY;
    let stop = (key, "stop", (0., 19.));
    run_click_journey(
        viewport,
        lens(),
        "Lens opened at ƒ/2.8, saved at ƒ/8 with rays, set to the Portrait preset (ƒ/1.8, rays off) and saved, compared on Board (19.8×) and Timeline, then the ƒ/8 original restored as a new entry with the draft intact.",
        |desktop| desktop.atelier_view = View::Focus,
        move |desktop, window, cx| {
            let step = (|| -> Result<bool, String> {
                match phase {
                    0 if probe(&format!("part-{key}-iris")).is_some() => {
                        expect_readouts(
                            key,
                            &[
                                ("opening", "17.9 mm"),
                                ("light", "41.3 %"),
                                ("depth", "26 cm"),
                            ],
                        )?;
                        capture(&output, window, "lens-focus-f2-8")?;
                        Ok(true)
                    }
                    1 => steer(desktop, window, cx, stop, lens_stop(key)?, 13.),
                    2 => {
                        expect_readouts(
                            key,
                            &[
                                ("opening", "6.3 mm"),
                                ("light", "5.1 %"),
                                ("depth", "77 cm"),
                            ],
                        )?;
                        press(desktop, window, cx, &format!("toggle-{key}-rays"))
                    }
                    3 if probe(&format!("part-detail-{key}-iris")).is_some() => Ok(true),
                    3 => press(desktop, window, cx, &format!("part-{key}-iris")),
                    4 if probe(&format!("part-detail-{key}-iris")).is_some() => {
                        desktop.composer.set_text(LENS_DRAFT);
                        desktop.read_composer();
                        capture(&output, window, "lens-focus-f8-rays")?;
                        press(desktop, window, cx, &format!("save-{key}"))
                    }
                    5 if probe(&format!("saved-{key}-1")).is_some() => {
                        let (preset, _) = portrait_preset(key)?;
                        press(desktop, window, cx, &preset)
                    }
                    6 if shown(&portrait_preset(key)?.1).is_some() => {
                        expect_readouts(
                            key,
                            &[
                                ("aperture", "1.8"),
                                ("opening", "27.8 mm"),
                                ("light", "100.0 %"),
                                ("depth", "17 cm"),
                            ],
                        )?;
                        press(desktop, window, cx, &format!("save-{key}"))
                    }
                    7 if probe(&format!("saved-{key}-2")).is_some() => {
                        desktop.atelier_view = View::Canvas;
                        Ok(true)
                    }
                    8 if probe("board-prompt-lanes").is_some() => {
                        for number in [1, 2] {
                            shown(&format!("variant-{key}-{number}=")).ok_or(format!(
                                "Board shows no saved variant {number} beside the working result"
                            ))?;
                        }
                        press(desktop, window, cx, &format!("variant-pin-{key}-1"))
                    }
                    9 => press(desktop, window, cx, &format!("variant-pin-{key}-2")),
                    10 if shown(&format!("variant-comparison-{key}=")).is_some() => {
                        let comparison = shown(&format!("variant-comparison-{key}=")).unwrap();
                        if !comparison.contains("19.8") {
                            return Err(format!(
                                "Comparison shows {comparison:?}, expected the 19.8× light ratio"
                            ));
                        }
                        capture(&output, window, "lens-board-comparison")?;
                        desktop.atelier_view = View::Timeline;
                        Ok(true)
                    }
                    11 => {
                        let saved = shown(&format!("timeline-saved-{key}-1="))
                            .ok_or("Timeline does not show the saved ƒ/8 scenario")?;
                        let live = shown(&format!("timeline-live-{key}="))
                            .ok_or("Timeline does not show the live ƒ/1.8 scenario")?;
                        if saved == live {
                            return Err(format!("Timeline saved and live agree: {saved:?}"));
                        }
                        capture(&output, window, "lens-timeline")?;
                        press(desktop, window, cx, &format!("timeline-compare-{key}-1"))
                    }
                    12 if shown(&format!("timeline-compare-{key}-1=")).is_some() => {
                        capture(&output, window, "lens-timeline-compare")?;
                        press(desktop, window, cx, &format!("timeline-inspect-{key}-1"))
                    }
                    13 if desktop.atelier_view != View::Focus => {
                        Err("Inspect in Focus did not open Focus".into())
                    }
                    13 if probe(&format!("live-{key}")).is_some() => {
                        expect_readouts(key, &[("opening", "6.3 mm")])?;
                        if desktop.draft.text() != LENS_DRAFT {
                            return Err(format!("Draft changed to {:?}", desktop.draft.text()));
                        }
                        capture(&output, window, "lens-inspecting-f8")?;
                        press(desktop, window, cx, &format!("live-{key}"))
                    }
                    14 if probe(&format!("live-{key}")).is_none() => {
                        expect_readouts(key, &[("opening", "27.8 mm")])?;
                        press(desktop, window, cx, &format!("restore-saved-{key}-1"))
                    }
                    15 if shown(&format!("readout-{key}-opening=")).as_deref()
                        == Some("6.3 mm") =>
                    {
                        if probe(&format!("saved-{key}-3")).is_none() {
                            return Err("Restoring did not append a new entry".into());
                        }
                        if probe(&format!("saved-{key}-1")).is_none() {
                            return Err("Restoring replaced the original".into());
                        }
                        if probe(&format!("part-detail-{key}-iris")).is_none() {
                            return Err("Restored copy lost the selected iris".into());
                        }
                        if desktop.draft.text() != LENS_DRAFT {
                            return Err("Draft lost after restore".into());
                        }
                        capture(&output, window, "lens-restored")?;
                        Ok(true)
                    }
                    _ => Ok(false),
                }
            })();
            match step {
                Err(error) => Some(Err(format!("phase {phase}: {error}"))),
                Ok(true) if phase == 15 => Some(Ok(())),
                Ok(advanced) => {
                    if advanced {
                        phase += 1;
                    }
                    JOURNEY_PHASE.set(phase);
                    window.refresh();
                    None
                }
            }
        },
    )
}

fn reading(key: &str, input: &str) -> String {
    match input {
        "gear" => format!("readout-{key}-speed="),
        _ => format!("entry-{key}-{input}="),
    }
}

pub fn probe_journey(
    which: &str,
    viewport: Option<&str>,
    output: Option<PathBuf>,
) -> Result<(), String> {
    let (state, key, success, ready, input) = match which {
        "bicycle" => (
            bicycle(),
            "msg_candidate-bike",
            "Bicycle scene, sprocket parts and gear control rendered and changed speed.",
            "scene-msg_candidate-bike",
            "gear",
        ),
        "workers" => (
            workers(),
            "msg_candidate-workers",
            "Worker simulator rendered and its worker count control changed its readout.",
            "slider-msg_candidate-workers-workers",
            "workers",
        ),
        other => return Err(format!("Unknown probe {other}")),
    };
    let which = which.to_owned();
    let mut phase = 0;
    let mut before = None;
    run_click_journey(
        viewport,
        state,
        success,
        |desktop| desktop.atelier_view = View::Focus,
        move |desktop, window, cx| {
            let step = (|| -> Result<bool, String> {
                match phase {
                    0 if probe(ready).is_some() => {
                        before = shown(&reading(key, input));
                        before.as_ref().ok_or("No readout before the change")?;
                        capture(&output, window, &format!("{which}-before"))?;
                        let control = if input == "gear" {
                            format!("option-{key}-gear-2")
                        } else {
                            format!("more-{key}-workers")
                        };
                        press(desktop, window, cx, &control)
                    }
                    1 => {
                        let after = shown(&reading(key, input));
                        if after.is_none() || after == before {
                            return Err(format!("Readout stayed {after:?}"));
                        }
                        capture(&output, window, &format!("{which}-after"))?;
                        Ok(true)
                    }
                    _ => Ok(false),
                }
            })();
            match step {
                Err(error) => Some(Err(format!("phase {phase}: {error}"))),
                Ok(true) if phase == 1 => Some(Ok(())),
                Ok(advanced) => {
                    if advanced {
                        phase += 1;
                    }
                    JOURNEY_PHASE.set(phase);
                    window.refresh();
                    None
                }
            }
        },
    )
}
