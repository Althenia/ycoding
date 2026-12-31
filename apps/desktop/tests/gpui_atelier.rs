#![cfg(all(target_os = "macos", feature = "visual-fixture"))]

//! Geometry and role checks for the native Atelier desk. Each case runs the real `visual_scene`
//! fixture (the same synthetic Session the screenshots use) in its own process, because AppKit
//! allows one application run per process, and reads the scene manifest the fixture writes.

use std::{collections::BTreeMap, fs, path::PathBuf, process::Command, sync::Mutex};

static SERIAL: Mutex<()> = Mutex::new(());

type Rect = [f32; 4];

struct Capture {
    view: Option<String>,
    appearance: String,
    viewport: (f32, f32),
    geometry: BTreeMap<String, Rect>,
    pulsing: u64,
    animating: u64,
    glow: String,
    halo_peak: Option<u64>,
    halo_ends: Option<[u8; 2]>,
    gutter_dot: Option<u64>,
    mark_font: Option<String>,
    wires: BTreeMap<String, Vec<[f32; 2]>>,
    paint_order: Vec<String>,
    palette: serde_json::Value,
}

impl Capture {
    fn rect(&self, name: &str) -> Rect {
        *self.geometry.get(name).unwrap_or_else(|| {
            panic!(
                "{name} is missing; recorded: {:?}",
                self.geometry.keys().collect::<Vec<_>>()
            )
        })
    }

    fn has(&self, name: &str) -> bool {
        self.geometry.contains_key(name)
    }

    fn sheets(&self, kind: &str) -> Vec<(&str, Rect)> {
        let prefix = format!("atelier-sheet-{kind}:");
        self.geometry
            .iter()
            .filter(|(name, _)| name.starts_with(&prefix))
            .map(|(name, rect)| (&name[prefix.len()..], *rect))
            .collect()
    }

    fn sheet(&self, kind: &str) -> (&str, Rect) {
        let found = self.sheets(kind);
        assert_eq!(found.len(), 1, "one {kind} sheet, found {found:?}");
        found[0]
    }
}

fn left(rect: Rect) -> f32 {
    rect[0]
}
fn top(rect: Rect) -> f32 {
    rect[1]
}
fn right(rect: Rect) -> f32 {
    rect[0] + rect[2]
}

#[test]
fn generated_video_focus_keeps_one_card_with_original_actions_inside_the_track() {
    for (scene, viewport) in [
        ("atelier-video", (1440, 1000)),
        ("atelier-video-daylight-large", (760, 960)),
    ] {
        let shot = capture(scene, viewport);
        let track = shot.rect("atelier-focus-page");
        let card = shot.rect("generated-video-msg_art-clip-0");
        assert_eq!(shot.rect("composer-input")[3], 44., "{scene}");
        assert_inside(card, track, "completed clip");
        assert!(!shot.has("generated-video-msg_art-again-0"));
        for action in ["play", "save", "edit", "extend", "export"] {
            let button = shot.rect(&format!("generated-video-msg_art-clip-0-{action}"));
            assert_inside(button, card, action);
            assert!(button[2] >= 32. && button[3] >= 32., "{action}: {button:?}");
        }
        assert!(!shot.has("generated-video-msg_art-clip-0-cancel"));
        assert!(bottom(card) <= top(shot.rect("composer-dock")) + 1.);
    }
}

#[test]
fn generated_image_direct_and_nested_originals_render_as_distinct_inline_actions() {
    for (name, viewport) in [
        ("atelier-images", (1440, 1000)),
        ("atelier-images-daylight-large", (1000, 1000)),
    ] {
        let scene = capture(name, viewport);
        assert_eq!(scene.view.as_deref(), Some("Focus"));
        let track = scene.rect("focus-manuscript");
        let dock = scene.rect("composer-dock");
        let mut end = bottom(scene.rect("main-header"));
        for call in ["draw", "code"] {
            let key = format!("generated-image-msg_art-{call}-0");
            let thumbnail = scene.rect(&key);
            assert_eq!([thumbnail[2], thumbnail[3]], [160., 120.]);
            assert_inside(thumbnail, track, &key);
            assert!(top(thumbnail) >= end, "{name} clips or overlaps {key}");
            for action in ["save", "reuse"] {
                let button = scene.rect(&format!("{key}-{action}"));
                assert_inside(button, track, action);
                assert!(button[2] >= 32. && button[3] >= 32.);
                assert!(top(button) >= bottom(thumbnail) && bottom(button) <= top(dock));
                end = end.max(bottom(button));
            }
            assert!(!scene.has(&format!("{key}-load")));
        }
        assert!(!scene.has("generated-original"));
    }
}

#[test]
fn a_short_window_folds_the_composer_to_one_row_with_the_same_controls() {
    let scene = capture("atelier-focus", (1000, 600));
    let dock = scene.rect("composer-dock");
    let (input, tools) = (scene.rect("composer-input"), scene.rect("composer-tools"));
    assert!(dock[3] <= 64., "single-row compact composer: {dock:?}");
    assert_inside(input, tools, "the compact editor shares the tool row");
    for control in ["composer-attach", "voice-entry", "compose"] {
        assert_inside(scene.rect(control), dock, control);
    }
}

#[test]
fn user_prompts_hug_their_text_up_to_the_reading_measure() {
    for viewport in [(1440, 900), (1600, 1000)] {
        let scene = capture("atelier-focus", viewport);
        for id in ["msg_atelier_prompt_1", "msg_atelier_prompt_2"] {
            let bubble = scene.rect(&format!("user-bubble-{id}"));
            assert!(
                bubble[2] <= 673.,
                "{id} stays inside the 672 point measure instead of a fixed share of the page: {bubble:?}"
            );
            assert!(
                right(scene.rect("focus-manuscript")) - right(bubble) <= 40.,
                "{id} stays right-aligned in the page: {bubble:?}"
            );
        }
    }
}

#[test]
fn voice_entry_is_available_without_opening_or_starting_voice() {
    let scene = capture("atelier-focus", (1000, 600));
    assert!(scene.has("composer-dock"), "ordinary composer is available");
    assert!(
        !scene.has("voice-strip"),
        "voice is not open on Session entry"
    );
    let entry = scene.rect("voice-entry");
    assert!(entry[2] >= 24. && entry[3] >= 24., "usable Voice target");
    let dock = scene.rect("composer-dock");
    assert!(
        top(entry) >= top(dock) && bottom(entry) <= bottom(dock),
        "the microphone sits in the composer {dock:?}: {entry:?}"
    );
    let attach = scene.rect("composer-attach");
    assert!(
        (top(attach) - top(entry)).abs() < 0.5 && left(entry) >= right(attach),
        "the microphone sits beside Attach {attach:?}: {entry:?}"
    );
    let timeline = scene.rect("atelier-view-Timeline");
    let activity = scene.rect("atelier-bell");
    assert!(
        right(timeline) + 4. <= left(activity),
        "Timeline {timeline:?} collides with activity {activity:?}"
    );
}

#[test]
fn voice_journey_uses_explicit_scoped_controls_without_moving_the_composer() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let output = std::env::temp_dir().join(format!("ycoding-voice-{}", std::process::id()));
    let result = Command::new(fixture())
        .arg("--offscreen")
        .arg("--voice-journey")
        .arg(&output)
        .arg("1000x600")
        .output()
        .expect("run the hidden voice journey");
    if output.exists() {
        fs::remove_dir_all(&output).expect("remove the journey's temporary captures");
    }
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}
#[test]
fn live_journey_steers_stops_and_survives_view_switches_without_reexecution() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for viewport in ["1000x600", "1440x900"] {
        let output =
            std::env::temp_dir().join(format!("ycoding-live-{}-{viewport}", std::process::id()));
        let result = Command::new(fixture())
            .arg("--offscreen")
            .arg("--live-journey")
            .arg(&output)
            .arg(viewport)
            .output()
            .expect("run the hidden live control journey");
        if output.exists() {
            fs::remove_dir_all(&output).expect("remove the journey's temporary captures");
        }
        assert!(
            result.status.success(),
            "{viewport}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

fn bottom(rect: Rect) -> f32 {
    rect[1] + rect[3]
}

fn fixture() -> PathBuf {
    let executable = std::env::current_exe().expect("test executable");
    executable
        .ancestors()
        .map(|directory| directory.join("examples/visual_scene"))
        .find(|example| example.is_file())
        .expect("build the fixture first: cargo build --locked -p ycoding-desktop --features visual-fixture --example visual_scene")
}

fn scene_manifest(scene: &str, viewport: (u32, u32)) -> serde_json::Value {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let output = std::env::temp_dir().join(format!(
        "ycoding-gpui-atelier-{}-{scene}-{}x{}",
        std::process::id(),
        viewport.0,
        viewport.1
    ));
    let _ = fs::remove_dir_all(&output);
    let result = Command::new(fixture())
        .arg("--offscreen")
        .arg(scene)
        .arg(&output)
        .arg(format!("{}x{}", viewport.0, viewport.1))
        .output()
        .expect("run the visual_scene fixture");
    assert!(
        result.status.success(),
        "{scene} at {viewport:?} failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let manifest = fs::read_dir(&output)
        .expect("fixture output directory")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .expect("scene manifest");
    let manifest =
        serde_json::from_slice(&fs::read(&manifest).expect("read manifest")).expect("manifest");
    let _ = fs::remove_dir_all(&output);
    manifest
}

fn geometry(manifest: &serde_json::Value) -> BTreeMap<String, Rect> {
    manifest["geometry"]
        .as_object()
        .expect("geometry")
        .iter()
        .map(|(name, rect)| {
            let rect = rect
                .as_array()
                .filter(|rect| rect.len() == 4)
                .unwrap_or_else(|| panic!("{name} rect"));
            let mut out = [0.; 4];
            for (slot, value) in out.iter_mut().zip(rect) {
                *slot = value.as_f64().expect("number") as f32;
            }
            (name.clone(), out)
        })
        .collect()
}

fn capture(scene: &str, viewport: (u32, u32)) -> Capture {
    let manifest = scene_manifest(scene, viewport);
    let pair = |value: &serde_json::Value| {
        (
            value[0].as_f64().expect("width") as f32,
            value[1].as_f64().expect("height") as f32,
        )
    };
    Capture {
        view: manifest["atelierView"].as_str().map(str::to_owned),
        appearance: manifest["appearance"]
            .as_str()
            .expect("appearance")
            .to_owned(),
        viewport: pair(&manifest["viewport"]),
        geometry: geometry(&manifest),
        pulsing: manifest["pulsingWires"].as_u64().expect("pulsingWires"),
        animating: manifest["animating"].as_u64().expect("animating"),
        glow: manifest["glow"].as_str().expect("glow").to_owned(),
        halo_peak: manifest["haloPeak"].as_u64(),
        halo_ends: serde_json::from_value(manifest["haloEnds"].clone()).expect("halo samples"),
        gutter_dot: manifest["gutterDot"].as_u64(),
        mark_font: manifest["markFont"].as_str().map(str::to_owned),
        palette: manifest["palette"].clone(),
        paint_order: manifest["paintOrder"]
            .as_array()
            .expect("paintOrder")
            .iter()
            .map(|name| name.as_str().expect("paint name").to_owned())
            .collect(),
        wires: manifest["wires"]
            .as_object()
            .expect("wires")
            .iter()
            .map(|(name, points)| {
                let points = points
                    .as_array()
                    .expect("wire points")
                    .iter()
                    .map(|point| {
                        [
                            point[0].as_f64().expect("x") as f32,
                            point[1].as_f64().expect("y") as f32,
                        ]
                    })
                    .collect();
                (name.clone(), points)
            })
            .collect(),
    }
}

fn assert_inside(inner: Rect, outer: Rect, what: &str) {
    assert!(
        left(inner) >= left(outer) - 1.
            && top(inner) >= top(outer) - 1.
            && right(inner) <= right(outer) + 1.
            && bottom(inner) <= bottom(outer) + 1.,
        "{what}: {inner:?} escapes {outer:?}"
    );
}

fn assert_view_tabs(scene: &Capture) {
    let header = scene.rect("main-header");
    for tab in ["atelier-view-Focus", "atelier-view-Timeline"] {
        let rect = scene.rect(tab);
        assert_inside(rect, header, tab);
        assert!(
            rect[2] >= 24. && rect[3] >= 24.,
            "{tab} is a real target: {rect:?}"
        );
    }
}

fn assert_top_bar(scene: &Capture) {
    let header = scene.rect("main-header");
    assert!(
        left(header) <= 0.5 && top(header) <= 0.5 && right(header) >= scene.viewport.0 - 0.5,
        "the top bar spans the window edge to edge: {header:?} in {:?}",
        scene.viewport
    );
    let expected = if scene.viewport.0 <= 700. { 54. } else { 65. };
    assert_eq!(
        header[3], expected,
        "the top bar is {expected}pt at {:?}: {header:?}",
        scene.viewport
    );
}

fn assert_status_footer(scene: &Capture) {
    let footer = scene.rect("status-footer");
    assert!(
        left(footer) <= 0.5
            && right(footer) >= scene.viewport.0 - 0.5
            && (bottom(footer) - scene.viewport.1).abs() <= 1.,
        "the status footer spans the window bottom: {footer:?} in {:?}",
        scene.viewport
    );
    assert_eq!(footer[3], 32., "the status strip is 32pt: {footer:?}");
    assert!(
        right(scene.rect("commands")) <= left(scene.rect("footer-shortcuts")),
        "Shortcuts ends the strip after Commands"
    );
    for item in ["composer-agent", "commands", "footer-shortcuts"] {
        assert_inside(scene.rect(item), footer, item);
    }
}

#[test]
fn companion_is_captured_in_its_own_hidden_window() {
    let scene = capture("atelier-companion-window", (1280, 840));
    assert_eq!(scene.viewport, (560., 460.));
    assert_eq!(scene.rect("companion-window-card"), [0., 0., 560., 460.]);
}

#[test]
fn native_foreground_only_checks_fail_before_opening_a_window() {
    let output = std::env::temp_dir().join(format!("ycoding-denied-{}", std::process::id()));
    for (scene, argument) in [
        ("--scroll-journey", output.as_os_str()),
        ("focus-review-input", output.as_os_str()),
        ("--goal-journey", std::ffi::OsStr::new("1234")),
    ] {
        let result = Command::new(fixture())
            .arg("--offscreen")
            .arg(scene)
            .arg(argument)
            .output()
            .expect("run the visual_scene fixture");
        assert!(!result.status.success(), "{scene}");
        let message = String::from_utf8_lossy(&result.stderr);
        assert!(message.contains("--allow-foreground"), "{scene}: {message}");
        assert!(!output.exists());
    }
}

#[test]
fn wide_canvas_staggers_the_real_sheets_and_docks_map_and_zoom() {
    let scene = capture("atelier-canvas", (1440, 900));
    assert_eq!(scene.view.as_deref(), Some("Board"));
    assert_eq!(scene.appearance, "dark");
    assert_top_bar(&scene);
    let header = scene.rect("main-header");
    assert_view_tabs(&scene);

    let newest = |kind: &str| {
        scene
            .sheets(kind)
            .into_iter()
            .max_by(|a, b| top(a.1).total_cmp(&top(b.1)))
            .unwrap_or_else(|| panic!("no {kind} sheet"))
    };
    let (prompt_unit, prompt) = newest("prompt");
    let (agent_unit, agent) = newest("agent");
    assert_eq!(prompt_unit, agent_unit, "one unit's sheets");
    assert!(!prompt_unit.is_empty());
    let artifacts = scene
        .sheets("diff")
        .into_iter()
        .chain(scene.sheets("shell"))
        .collect::<Vec<_>>();
    assert!(!artifacts.is_empty(), "real artifact sheets are placed");
    assert!(
        artifacts.iter().all(|(unit, _)| *unit == prompt_unit),
        "{artifacts:?}"
    );
    let (gate_key, gate) = scene.sheet("gate");
    assert!(
        !gate_key.is_empty(),
        "the Gate carries the real request key"
    );

    let lanes = ["Prompt", "Agents", "Artifacts", "Gate"].map(|lane| scene.rect(lane));
    for pair in lanes.windows(2) {
        assert!(
            right(pair[0]) <= left(pair[1]) + 1.,
            "four lanes side by side: {lanes:?}"
        );
    }
    let [prompt_lane, agents_lane, artifacts_lane, gate_lane] = lanes;
    assert!(
        top(artifacts_lane) + 8. <= top(prompt_lane)
            && top(prompt_lane) + 8. <= top(agents_lane)
            && top(agents_lane) + 8. <= top(gate_lane),
        "Signal lanes step down from Artifacts through Prompt and Agents to Gate: {lanes:?}"
    );
    for (kind, lane) in ["Prompt", "Agents", "Artifacts", "Gate"]
        .into_iter()
        .zip(lanes)
    {
        let header = scene.rect(&format!("lane-title-{kind}"));
        assert_inside(header, lane, kind);
        assert!(header[3] >= 14. && (top(header) - top(lane)).abs() <= 1.);
        assert!(
            (lane[2] - prompt_lane[2]).abs() <= 1.,
            "equal Signal lanes: {lanes:?}"
        );
    }
    for (sheet, kind, lane) in [
        (prompt, "Prompt", prompt_lane),
        (agent, "Agents", agents_lane),
        (gate, "Gate", gate_lane),
    ] {
        let header = scene.rect(&format!("lane-title-{kind}"));
        assert!(
            (top(sheet) - bottom(header) - 16.).abs() <= 1.
                && (left(sheet) - left(lane)).abs() <= 1.,
            "the first sheet follows the exterior lane header by one gap: {sheet:?} after {header:?}"
        );
    }
    let composer = scene.rect("composer-dock");
    assert!((composer[2] - 850.).abs() <= 2.);
    assert!((left(composer) + right(composer) - scene.viewport.0).abs() <= 1.);
    for sheet in lanes.iter().chain([&prompt, &agent, &gate]) {
        assert!(
            top(*sheet) >= bottom(header) && right(*sheet) <= scene.viewport.0,
            "sheets sit on the desk below the toolbar: {sheet:?}"
        );
    }

    let count = scene.rect("atelier-board-count");
    assert!(
        top(count) >= bottom(header) && !scene.has("atelier-pager"),
        "the Board names its resident prompts under the toolbar and has no pager: {count:?}"
    );
    let minimap = scene.rect("atelier-minimap");
    let zoom = scene.rect("atelier-zoom");
    assert!(
        (minimap[2] - 174.).abs() <= 2.,
        "minimap keeps its fixed dock width: {minimap:?}"
    );
    assert!(
        (right(minimap) - right(zoom)).abs() <= 1.
            && right(minimap) <= scene.viewport.0 - 16.
            && top(zoom) >= bottom(minimap) - 1.
            && bottom(zoom) <= scene.viewport.1,
        "zoom stacks under the minimap at the right edge: {minimap:?} {zoom:?}"
    );
    assert!(
        zoom[2] >= 72. && zoom[3] >= 24. && minimap[3] >= 48.,
        "map and zoom are large enough to act on: {minimap:?} {zoom:?}"
    );
    let zoom_in = scene.rect("atelier-zoom-in");
    assert_inside(zoom_in, zoom, "zoom in");
    assert!(
        zoom_in[2] >= 24. && zoom_in[3] >= 24.,
        "zoom in is a real target: {zoom_in:?}"
    );
    assert!(
        top(minimap) > bottom(count) && top(minimap) > bottom(header),
        "the map never covers the toolbar or pager"
    );
}

#[test]
fn daylight_canvas_keeps_the_same_desk_in_the_light_palette() {
    let dark = capture("atelier-canvas", (1440, 900));
    let light = capture("atelier-daylight", (1440, 900));
    assert_eq!(light.appearance, "light");
    assert_eq!(light.view.as_deref(), Some("Board"));
    for name in [
        "main-header",
        "atelier-board-count",
        "atelier-minimap",
        "atelier-zoom",
        "Prompt",
        "Agents",
        "Artifacts",
        "Gate",
    ] {
        assert_eq!(
            light.rect(name),
            dark.rect(name),
            "{name} geometry does not depend on the palette"
        );
    }
}

#[test]
fn below_the_wide_threshold_the_canvas_reflows_without_map_zoom_or_stagger() {
    let medium = capture("atelier-canvas", (1100, 800));
    assert_eq!(medium.view.as_deref(), Some("Board"));
    assert_top_bar(&medium);
    assert!(medium.has("atelier-board-count"));
    for absent in ["atelier-minimap", "atelier-zoom"] {
        assert!(!medium.has(absent), "{absent} is wide-only");
    }
    let [prompt, agents, artifacts, gate] =
        ["Prompt", "Agents", "Artifacts", "Gate"].map(|lane| medium.rect(lane));
    assert!(
        (top(prompt) - top(agents)).abs() <= 1. && left(prompt) < left(agents),
        "two lanes share a row without a stagger: {prompt:?} {agents:?}"
    );
    assert!(
        top(artifacts) >= bottom(prompt).max(bottom(agents))
            && top(gate) >= bottom(artifacts)
            && gate[2] >= prompt[2] + agents[2],
        "Artifacts then a full-width Gate follow below: {artifacts:?} {gate:?}"
    );

    let smallest = capture("atelier-canvas", (1000, 700));
    assert!(smallest.has("atelier-board-count"));
    assert!(!smallest.has("atelier-minimap") && !smallest.has("atelier-zoom"));
    assert!(
        (top(smallest.rect("Prompt")) - top(smallest.rect("Agents"))).abs() <= 1.,
        "the smallest window still pairs lanes"
    );
}

#[test]
fn a_wide_but_short_window_keeps_the_stagger_and_drops_the_map() {
    let scene = capture("atelier-canvas", (1440, 620));
    assert!(scene.has("atelier-board-count"));
    assert!(
        !scene.has("atelier-minimap") && !scene.has("atelier-zoom"),
        "the map needs 640pt of height"
    );
    assert!(top(scene.rect("Artifacts")) < top(scene.rect("Gate")));
}

#[test]
fn first_open_defaults_to_focus_at_both_widths() {
    assert_eq!(
        capture("atelier-default", (1440, 900)).view.as_deref(),
        Some("Focus")
    );
    let compact = capture("atelier-default", (1100, 800));
    assert_eq!(compact.view.as_deref(), Some("Focus"));
    assert!(
        !compact.has("atelier-board-count") && !compact.has("atelier-minimap"),
        "Focus Sheet has no canvas controls"
    );
}

const CANDIDATE_EVENTS: [&str; 4] = [
    "tool:msg_candidate:call_edit",
    "shell:msg_candidate:call_after",
    "reply:msg_candidate:2",
    "diff:msg_reverse",
];

fn check_reference_journey(journey: &str, receipt: &str) {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut failures = Vec::new();
    for viewport in ["1363x936", "950x816"] {
        let output = Command::new(fixture())
            .arg("--offscreen")
            .args([journey, viewport])
            .output()
            .expect("drive the native journey");
        let stdout = String::from_utf8_lossy(&output.stdout);
        if !output.status.success() || !stdout.contains(receipt) {
            failures.push(format!(
                "{journey} {viewport}: {} {stdout} {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn revamp_controls_open_activity_and_keep_the_scoped_counts() {
    check_reference_journey(
        "--activity-journey",
        "activity: scoped counts and native entry points",
    );
}

#[test]
fn revamp_controls_recover_plugins_and_resolve_one_skill_pair() {
    check_reference_journey(
        "--plugins-recovery",
        "Plugins failure, empty recovery and loaded rows used the same Session",
    );
}

#[test]
fn revamp_controls_open_incident_details_and_confirm_one_clear() {
    check_reference_journey(
        "--usage-journey",
        "confirmed exactly one model-guidance clear",
    );
}

#[test]
fn revamp_controls_compare_and_revisit_both_recorded_attempts() {
    check_reference_journey("--evidence-journey", "one explicit edited question sent");
}

#[test]
fn revamp_controls_keep_enlarged_evidence_lines_inside_the_panel() {
    for size in [(950, 816), (1363, 936)] {
        let scene = capture("atelier-evidence-compare-daylight-large", size);
        let body = scene.rect("evidence-body");
        assert!(scene.rect("subject-call_after")[3] >= 30.);
        for key in [
            "output-call_after",
            "output-call_before",
            "evidence-output-shell:msg_candidate:call_after-lines",
            "evidence-output-shell:msg_control:call_before-lines",
        ] {
            assert_inside(scene.rect(key), body, key);
        }
        assert!(right(scene.rect("output-call_after")) <= left(scene.rect("output-call_before")));
        assert!(bottom(scene.rect("evidence-panel")) <= top(scene.rect("evidence-tray")));
        assert!(bottom(scene.rect("evidence-tray")) <= top(scene.rect("composer-dock")));
        assert!(bottom(scene.rect("composer-dock")) < top(scene.rect("status-footer")));
    }
}

#[test]
fn evidence_workspace_reflows_with_both_references_outside_the_composer() {
    for (name, size) in [
        ("atelier-evidence-compare", (1440, 900)),
        ("atelier-evidence-compare-daylight", (1000, 600)),
    ] {
        let scene = capture(name, size);
        let current = scene.rect("output-call_after");
        let previous = scene.rect("output-call_before");
        let panel = scene.rect("evidence-panel");
        let body = scene.rect("evidence-body");
        let tray = scene.rect("evidence-tray");
        assert!(left(panel) >= 0. && right(panel) <= scene.viewport.0);
        assert_inside(current, panel, "selected attempt");
        assert_inside(previous, panel, "comparison");
        assert_inside(current, body, "selected attempt in evidence-body");
        assert_inside(previous, body, "comparison in evidence-body");
        assert_inside(
            scene.rect("evidence-output-shell:msg_candidate:call_after-lines"),
            body,
            "selected lines in evidence-body",
        );
        assert_inside(
            scene.rect("evidence-output-shell:msg_control:call_before-lines"),
            body,
            "comparison lines in evidence-body",
        );
        assert!(
            right(current) <= left(previous),
            "{name} at {size:?}: compare should stay side-by-side: {current:?} vs {previous:?}"
        );
        for action in [
            "evidence-code",
            "end-comparison",
            "attach-both",
            "evidence-expand",
            "evidence-close",
        ] {
            assert_inside(scene.rect(action), panel, action);
        }
        assert!(bottom(panel) <= top(tray) && bottom(tray) <= top(scene.rect("composer-dock")));
        assert!(bottom(scene.rect("composer-dock")) < top(scene.rect("status-footer")));
        assert!(right(scene.rect("remove-call_after")) <= left(scene.rect("remove-call_before")));
        assert_eq!(scene.glow, "off");
        assert_eq!(scene.animating, 0);
    }
    let large = capture("atelier-evidence-compare-large", (1440, 900));
    assert!(large.rect("subject-call_after")[3] >= 30.);
    assert_inside(
        large.rect("output-call_after"),
        large.rect("evidence-body"),
        "enlarged selected attempt",
    );
    assert_inside(
        large.rect("output-call_before"),
        large.rect("evidence-body"),
        "enlarged comparison",
    );
    assert!(right(large.rect("output-call_after")) <= left(large.rect("output-call_before")));
    assert!(bottom(large.rect("evidence-panel")) <= top(large.rect("evidence-tray")));
    let code = capture("atelier-evidence-code", (1000, 600));
    assert!(code.has("evidence-patch") && code.has("evidence-expand"));
    assert!(bottom(code.rect("evidence-panel")) <= top(code.rect("composer-dock")));
    let timeline = capture("atelier-evidence-timeline", (1280, 840));
    assert!(timeline.has("selected-call_after") && !timeline.has("selected-call_before"));
    let events = CANDIDATE_EVENTS.map(|key| timeline.rect(&format!("atelier-event-{key}")));
    assert!(
        events
            .windows(2)
            .all(|pair| bottom(pair[0]) <= top(pair[1]))
    );
}

#[test]
fn locating_the_failed_check_keeps_its_edit_reply_and_change_visible() {
    let scene = capture("atelier-evidence-timeline", (1440, 900));
    let track = scene.rect("atelier-timeline-stack");
    for key in CANDIDATE_EVENTS {
        assert_inside(scene.rect(&format!("atelier-event-{key}")), track, key);
    }
    assert!(bottom(track) <= top(scene.rect("composer-dock")));

    let compact = capture("atelier-evidence-timeline", (1000, 600));
    let compact_track = compact.rect("atelier-timeline-stack");
    assert!(compact_track[3] >= 100., "{compact_track:?}");
    assert!(bottom(compact.rect("evidence-panel")) <= top(compact_track));
    assert_inside(
        compact.rect("atelier-event-shell:msg_candidate:call_after"),
        compact_track,
        "selected attempt at 1000x600",
    );
    assert!(bottom(compact_track) <= top(compact.rect("composer-dock")));
}

#[test]
fn first_open_board_keeps_project_members_and_live_activity_distinct() {
    let scene = capture("atelier-first-project", (2000, 1256));
    assert_eq!(scene.view.as_deref(), Some("Board"));
    assert_status_footer(&scene);
    for id in ["footer-subagents-2", "footer-shells-1"] {
        assert_inside(scene.rect(id), scene.rect("status-footer"), id);
    }
    assert!(bottom(scene.rect("project-masters")) <= top(scene.rect("project-current")));
    assert!(bottom(scene.rect("project-current")) <= top(scene.rect("project-members")));
    for member in ["ses_carrier", "ses_notes"] {
        let title = scene.rect(&format!("project-title-{member}"));
        let status = scene.rect(&format!("project-state-{member}"));
        assert!(
            title[3] >= 40. && right(title) <= left(status) && right(status) <= scene.viewport.0,
            "{title:?} {status:?}"
        );
        assert!(bottom(title) <= top(scene.rect("status-footer")));
    }
    assert!(!scene.has("project-title-ses_child_build"));
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let result = Command::new(fixture())
        .arg("--offscreen")
        .args(["--activity-journey", "2000x1256"])
        .output()
        .expect("drive native Activity");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        String::from_utf8_lossy(&result.stdout)
            .contains("activity: scoped counts and native entry points")
    );
}

#[test]
fn native_composition_has_inline_controls_and_a_readable_fallback() {
    let scene = capture("atelier-composition", (1440, 1000));
    let batch = scene.rect("model-ui-batch");
    assert_inside(scene.rect("increase-batch"), batch, "increase");
    assert_inside(scene.rect("result-batch-18"), batch, "result");
    assert!(bottom(batch) <= top(scene.rect("model-ui-times")));
    assert!(scene.has("model-ui-source") && !scene.has("model-ui-issue"));
}

#[test]
fn revamp_click_journey_uses_the_exact_reference_viewport() {
    let scene = scene_manifest("atelier-default", (1363, 936));
    assert_eq!(scene["viewport"], serde_json::json!([1363.0, 936.0]));
    let scale = scene["backingScale"].as_f64().expect("backing scale");
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = std::env::temp_dir().join(format!("ycoding-click-size-{}", std::process::id()));
    fs::create_dir(&path).expect("fresh capture directory");
    let result = Command::new(fixture())
        .arg("--offscreen")
        .args(["--history-journey", "1363x936"])
        .arg(&path)
        .output()
        .expect("drive history in the click window");
    let image = fs::read(path.join("board-recovered.png"));
    fs::remove_dir_all(path).expect("remove the journey's temporary captures");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let bytes = image.expect("captured Board after reconnect");
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
    assert_eq!(
        (width, height),
        ((1363. * scale) as u32, (936. * scale) as u32)
    );
}

#[test]
fn running_history_survives_changes_to_the_head_in_every_view() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for viewport in ["1440x900", "1000x600"] {
        let result = Command::new(fixture())
            .arg("--offscreen")
            .args(["--history-journey", viewport])
            .output()
            .expect("run the history journey");
        assert!(
            result.status.success(),
            "{viewport}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            String::from_utf8_lossy(&result.stdout)
                .contains("history: retained 20 steps / 21 tools")
        );
    }
}

#[test]
fn each_view_parks_its_own_panel_zoom_and_scroll_across_switches() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let output = std::env::temp_dir().join(format!(
        "ycoding-atelier-view-parking-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&output);
    let result = Command::new(fixture())
        .arg("--offscreen")
        .arg("--workbench-journey")
        .arg(&output)
        .arg("1360x860-parking")
        .output()
        .expect("run the view parking journey");
    let _ = fs::remove_dir_all(&output);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).expect("journey report");
    assert_eq!(report["error"], serde_json::Value::Null);
    assert_eq!(report["steps"], 7);
    let parking = &report["results"]["parking"];
    assert_eq!(parking["zoom"], 115);
    let [collapsed, expanded] = ["collapsed", "expanded"].map(|key| parking[key].as_f64().unwrap());
    assert!(
        expanded > collapsed,
        "Focus expands its own panel: {parking}"
    );
    let board = &report["results"]["parking_board"];
    let [initial, scrolled] = ["initial", "scrolled"].map(|key| board[key].as_f64().unwrap());
    assert!(
        initial < 0. && scrolled < 0. && scrolled > initial,
        "a real wheel moved the Board off its pinned offset: {board}"
    );
    let views = &report["results"]["parking_views"];
    assert_eq!(views["board_panel"], "absent");
    let timeline = views["timeline"].as_f64().unwrap();
    assert!(
        (timeline - expanded).abs() > 1.,
        "the Timeline keeps its own panel height: {views}"
    );
}

#[test]
fn recorded_failure_to_explicit_question() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for viewport in ["1440x900", "1000x600"] {
        let result = Command::new(fixture())
            .arg("--offscreen")
            .args(["--evidence-journey", viewport])
            .output()
            .expect("drive the recorded evidence journey");
        assert!(
            result.status.success(),
            "{viewport}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            String::from_utf8_lossy(&result.stdout).contains("one explicit edited question sent")
        );
    }
}

#[test]
fn sent_context_stays_readable_through_consumption() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for viewport in ["1000x900", "1000x600"] {
        let result = Command::new(fixture())
            .arg("--offscreen")
            .args(["--sent-context-journey", viewport])
            .output()
            .expect("drive the sent context journey");
        assert!(
            result.status.success(),
            "{viewport}: {}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(
            String::from_utf8_lossy(&result.stdout)
                .contains("one explicit Send, readable pending and consumed Focus")
        );
    }
}

#[test]
fn unavailable_timeline_keeps_retry_and_pending_rows_above_the_composer() {
    let scene = capture("atelier-recovery", (1000, 600));
    assert_eq!(scene.view.as_deref(), Some("Timeline"));
    assert!(!scene.has("atelier-timeline"));
    let retry = scene.rect("transcript-retry");
    let first = scene.rect("Remove-msg_first");
    let second = scene.rect("Steer-msg_second");
    assert!(bottom(retry) <= top(first));
    assert!(bottom(first) <= top(second));
    assert!(bottom(second) <= top(scene.rect("composer-dock")));
    assert_status_footer(&scene);
}

#[test]
fn focus_and_timeline_replace_the_canvas_controls_with_their_own_surfaces() {
    let focus = capture("atelier-focus", (1440, 900));
    assert_eq!(focus.view.as_deref(), Some("Focus"));
    assert_top_bar(&focus);
    assert_view_tabs(&focus);
    for absent in [
        "atelier-board-count",
        "atelier-minimap",
        "atelier-zoom",
        "atelier-desk",
        "atelier-timeline",
    ] {
        assert!(
            !focus.has(absent),
            "{absent} does not belong to Focus Sheet"
        );
    }
    assert!(
        focus
            .geometry
            .keys()
            .all(|name| !name.starts_with("atelier-sheet-"))
    );

    let timeline = capture("atelier-timeline", (1440, 900));
    assert_eq!(timeline.view.as_deref(), Some("Timeline"));
    assert_top_bar(&timeline);
    assert_view_tabs(&timeline);
    let graph = timeline.rect("atelier-timeline-graph");
    assert!((graph[2] - 848.).abs() <= 1.);
    assert!((timeline.rect("composer-dock")[2] - 850.).abs() <= 2.);
    assert!(timeline.has("timeline-gate-actions"));
    assert!(timeline.has("timeline-latest"));
    assert!(focus.has("reading-mark"));
    assert!(!focus.has("focus-author"));
    assert!(
        focus.has("focus-patch"),
        "incomplete captured hunks still have an inline excerpt"
    );
    let dock = focus.rect("composer-dock");
    let (input, tools) = (focus.rect("composer-input"), focus.rect("composer-tools"));
    assert!(
        (dock[3] - 97.).abs() <= 4.,
        "two-row Focus composer is about 97 high: {dock:?}"
    );
    assert!(
        bottom(input) <= top(tools) + 0.5
            && top(input) >= top(dock)
            && bottom(tools) <= bottom(dock),
        "the editor sits above the tool row inside the card: {input:?} {tools:?} {dock:?}"
    );
    let send = focus.rect("compose");
    assert!(
        (send[2] - 37.).abs() <= 0.5
            && (send[3] - 37.).abs() <= 0.5
            && right(send) <= right(tools) + 0.5
            && top(send) >= top(tools) - 0.5
            && bottom(send) <= bottom(tools) + 0.5,
        "the 37 point action closes the tool row: {send:?} in {tools:?}"
    );
    assert!(
        left(focus.rect("composer-attach")) < left(focus.rect("voice-entry"))
            && right(focus.rect("voice-entry")) < left(send),
        "Attach and Voice precede the action"
    );
    assert!(!timeline.has("atelier-timeline-units"));
    assert!(
        top(timeline.rect("atelier-event-prompt:msg_atelier_prompt_1"))
            < top(timeline.rect("atelier-event-prompt:msg_atelier_prompt_2"))
    );
    for absent in [
        "atelier-board-count",
        "atelier-minimap",
        "atelier-zoom",
        "atelier-desk",
    ] {
        assert!(
            !timeline.has(absent),
            "{absent} does not belong to Timeline"
        );
    }
}

#[test]
fn only_the_active_view_page_and_open_overlays_are_built() {
    let canvas = capture("atelier-canvas", (1440, 900));
    for present in ["atelier-minimap", "atelier-zoom", "atelier-desk"] {
        assert!(
            canvas.has(present),
            "{present} belongs to the active Canvas"
        );
    }
    for absent in [
        "atelier-timeline",
        "session-switcher",
        "session-list",
        "navigation",
        "landing",
        "settings-body",
    ] {
        assert!(
            !canvas.has(absent),
            "{absent} is built only when its view or overlay is active"
        );
    }

    let focus = capture("atelier-focus", (1440, 900));
    assert!(
        focus.has("transcript-scroll"),
        "the Focus transcript is the active view"
    );
    for absent in [
        "atelier-minimap",
        "atelier-desk",
        "atelier-timeline",
        "session-switcher",
    ] {
        assert!(
            !focus.has(absent),
            "{absent} is not built while Focus Sheet is active"
        );
    }

    let timeline = capture("atelier-timeline", (1440, 900));
    assert!(timeline.has("atelier-timeline-stack"));
    for absent in ["atelier-minimap", "atelier-desk", "session-switcher"] {
        assert!(
            !timeline.has(absent),
            "{absent} is not built while Timeline is active"
        );
    }

    let switcher = capture("atelier-switcher", (1440, 900));
    let rail = switcher.rect("session-switcher");
    assert!(left(rail) <= 1. && (rail[2] - 380.).abs() <= 1.);
    for present in [
        "session-switcher",
        "session-list",
        "navigation",
        "dots-origin-ses_dots",
    ] {
        assert!(
            switcher.has(present),
            "{present} belongs to the open switcher"
        );
    }
    assert!(
        !switcher
            .geometry
            .keys()
            .any(|name| name.contains("dot-thread")),
        "cloud Dot threads never mix into the Session list"
    );

    let home = capture("atelier-home", (1440, 900));
    assert!(home.has("landing"));
    assert!(home.has("composer-model"));
    assert!(!home.has("companion-context") && !home.has("footer-cache"));
    for absent in [
        "atelier-desk",
        "atelier-minimap",
        "session-switcher",
        "settings-body",
    ] {
        assert!(
            !home.has(absent),
            "{absent} is not built on the landing page"
        );
    }

    let settings = capture("atelier-settings", (1440, 900));
    assert!(settings.has("settings-body"));
    assert!(settings.has("settings-appearance"));
    assert!(!settings.has("toggle-latency-log") && !settings.has("settings-voice-summary"));
    let settings = capture("settings-diagnostics", (1440, 900));
    assert!(settings.has("toggle-latency-log"));
    assert!(!settings.has("latency-samples"));
    assert!(settings.has("toggle-monitoring"));
    assert!(!settings.has("monitoring-log"));
    let settings = capture("settings-voice", (1440, 900));
    assert!(
        settings.has("settings-voice-summary") && settings.has("voice-lab-open"),
        "Settings offers the Voice & audio summary and dialog"
    );
    for absent in [
        "landing",
        "atelier-desk",
        "composer-dock",
        "session-switcher",
    ] {
        assert!(!settings.has(absent), "{absent} is not built on Settings");
    }
}

#[test]
fn session_list_pin_search_and_refresh_are_icon_controls_like_web() {
    let switcher = capture("atelier-switcher", (1440, 900));
    for id in [
        "pin-ses_test",
        "pin-ses_carrier",
        "pin-ses_relay",
        "refresh",
    ] {
        let rect = switcher.rect(id);
        assert!(
            (rect[2] - rect[3]).abs() <= 1. && rect[2] <= 28.,
            "{id} is a square icon target, not a text label: {rect:?}"
        );
    }
    let sessions = library_more((1440, 900));
    for id in ["pin-mode", "search-sessions"] {
        let rect = *sessions
            .get(id)
            .unwrap_or_else(|| panic!("{id} is missing after More: {sessions:?}"));
        assert!(
            (rect[2] - rect[3]).abs() <= 1. && rect[2] <= 32.,
            "Sessions {id} is a square icon target, not a text label: {rect:?}"
        );
    }
    let carrier = switcher.rect("pin-ses_carrier");
    let relay = switcher.rect("pin-ses_relay");
    assert!(
        (carrier[0] - relay[0]).abs() <= 1.,
        "Pin and Unpin share one column: {carrier:?} {relay:?}"
    );
}

#[test]
fn deferred_review_preserves_focus_geometry_and_independent_work() {
    for (suffix, size) in [("", (1440, 900)), ("-daylight", (1000, 780))] {
        let before = capture(&format!("atelier-processing{suffix}"), size);
        let after = capture(&format!("atelier-deferred{suffix}"), size);
        assert!(!after.has("decision-dock") && !after.has("decision-dock-collapsed"));
        assert_eq!(before.glow, after.glow);
        for key in ["composer-dock", "focus-manuscript", "status-footer"] {
            assert_eq!(before.rect(key), after.rect(key), "{key} at {size:?}");
        }
    }
}

#[test]
fn every_pending_decision_gets_its_own_gate_sheet_in_arrival_order() {
    let scene = capture("atelier-gates", (1440, 900));
    let gates = scene.sheets("gate");
    let mut order = gates
        .iter()
        .map(|(id, rect)| (top(*rect), *id))
        .collect::<Vec<_>>();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert_eq!(
        order.iter().map(|(_, id)| *id).collect::<Vec<_>>(),
        ["req_bundle", "req_secret", "req_scope"],
        "three pending decisions stack in arrival order"
    );
    let (_, first) = gates[0];
    for (_, rect) in &gates {
        assert_eq!(left(*rect), left(first), "gate sheets share one lane");
    }
    for raiser in ["agent", "subagent"] {
        assert!(
            scene
                .geometry
                .keys()
                .any(|name| name.starts_with(&format!("atelier-sheet-{raiser}:"))),
            "{raiser} sheet a gate wires to"
        );
    }
}

#[test]
fn pending_wires_animate_only_while_visible_in_the_active_canvas_view() {
    let canvas = capture("atelier-gates-motion", (1440, 900));
    assert_eq!(
        canvas.pulsing, 1,
        "one continuous wire layer; frameless gate sheets and the Needs you text never breathe"
    );
    assert_eq!(
        capture("atelier-gates", (1440, 900)).pulsing,
        0,
        "animations off draws static wires and halos"
    );
    assert!(
        capture("atelier-focus-motion", (1440, 900))
            .paint_order
            .is_empty(),
        "the Focus folio paints no canvas layer: it has no spine"
    );
    let timeline = capture("atelier-timeline-motion", (1440, 900));
    assert!(
        timeline.paint_order.iter().all(|name| name == "timeline"),
        "Timeline paints only its own surface and no Canvas wire layer: {:?}",
        timeline.paint_order
    );
    assert_eq!(
        capture("atelier-gates-motion", (1000, 900)).pulsing,
        0,
        "a reflowed Canvas draws no wires"
    );
}

#[test]
fn working_agent_edges_fit_their_cards_and_only_wide_board_wires_move() {
    let moving = capture("atelier-processing-board-motion", (1440, 900));
    let still = capture("atelier-processing-board", (1440, 900));
    let reflowed = capture("atelier-processing-board-motion", (1000, 900));
    for scene in [&moving, &still, &reflowed] {
        assert_eq!(scene.view.as_deref(), Some("Board"));
        assert!(scene.sheets("gate").is_empty());
        for id in [
            "agent:msg_atelier_prompt_2",
            "subagent:ses_child_build",
            "subagent:ses_child_docs",
        ] {
            assert_eq!(
                scene.rect(&format!("atelier-working-edge-{id}")),
                scene.rect(&format!("atelier-sheet-{id}")),
                "the activity edge overlays the card without taking layout space",
            );
        }
        for id in ["agent:msg_atelier_prompt_1", "subagent:ses_child_audit"] {
            assert!(scene.has(&format!("atelier-sheet-{id}")));
            assert!(!scene.has(&format!("atelier-working-edge-{id}")));
        }
    }

    assert_eq!(moving.pulsing, 1, "all active links share one wire loop");
    assert_eq!(still.pulsing, 0);
    assert_eq!(reflowed.pulsing, 0);
    assert_eq!(
        moving
            .wires
            .keys()
            .filter(|name| name.starts_with("working:"))
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "working:agent:msg_atelier_prompt_2>subagent:ses_child_build",
            "working:agent:msg_atelier_prompt_2>subagent:ses_child_docs",
            "working:prompt:msg_atelier_prompt_2>agent:msg_atelier_prompt_2",
        ],
    );
    for scene in [&still, &reflowed] {
        assert!(scene.wires.keys().all(|name| !name.starts_with("working:")));
    }
    for (name, bounds) in moving
        .geometry
        .iter()
        .filter(|(name, _)| name.starts_with("atelier-sheet-"))
    {
        assert_eq!(*bounds, still.rect(name), "{name} stays put with motion on");
    }
}

#[test]
fn pending_wires_fan_out_from_the_raiser_to_each_gate_and_gates_fit_above_the_composer() {
    let scene = capture("atelier-gates", (1280, 840));
    let desk = scene.rect("atelier-desk");
    let sheet = |name: &str| scene.rect(&format!("atelier-sheet-{name}"));
    let pending = scene
        .wires
        .iter()
        .filter(|(wire, _)| wire.starts_with("gate:"))
        .collect::<Vec<_>>();
    assert_eq!(
        pending.len(),
        3,
        "one pending wire per gate: {:?}",
        scene.wires.keys()
    );
    let mut ends = Vec::new();
    let mut origins: BTreeMap<String, [f32; 2]> = BTreeMap::new();
    for (wire, points) in pending {
        let (gate, raiser) = wire.split_once('>').expect("gate>raiser");
        let (gate_rect, raiser_rect) = (sheet(gate), sheet(raiser));
        let (first, last) = (points[0], points[points.len() - 1]);
        assert_eq!(
            first[0],
            right(raiser_rect),
            "{wire} starts on the raiser's right edge"
        );
        assert!(
            first[1] > top(raiser_rect) && first[1] < bottom(raiser_rect),
            "{wire} starts beside the raiser's header"
        );
        assert_eq!(
            last[0],
            left(gate_rect),
            "{wire} ends on the gate's left edge"
        );
        assert!(
            last[1] > top(gate_rect) && last[1] < bottom(gate_rect),
            "{wire} ends at the gate's header row"
        );
        if let Some(shared) = origins.insert(raiser.to_owned(), first) {
            assert_eq!(shared, first, "wires from {raiser} share one origin");
        }
        let (low, high) = (first[1].min(last[1]) - 28., first[1].max(last[1]) + 28.);
        for point in points {
            assert!(
                point[1] >= low && point[1] <= high,
                "{wire} detours outside the origin-to-gate span at {point:?}"
            );
            assert!(
                point[1] > top(desk) && point[1] < bottom(desk),
                "{wire} leaves the desk at {point:?}"
            );
            assert!(
                point[0] >= first[0] - 0.5 && point[0] <= last[0] + 0.5,
                "{wire} loops back at {point:?}"
            );
        }
        ends.push((top(gate_rect), last));
    }
    ends.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert!(
        ends.windows(2).all(|pair| pair[0].1[1] < pair[1].1[1]),
        "end points are distinct and ordered like the gates: {ends:?}"
    );
    for (id, rect) in scene.sheets("gate") {
        assert!(
            bottom(rect) <= bottom(desk),
            "gate {id} must sit above the composer without scrolling: {rect:?} vs {desk:?}"
        );
    }
}

#[test]
fn pending_wires_paint_before_every_sheet_so_cards_cover_them() {
    let scene = capture("atelier-gates", (1280, 840));
    let wires = scene
        .paint_order
        .iter()
        .position(|name| name == "wires")
        .expect("the wire layer paints");
    let sheets = scene
        .paint_order
        .iter()
        .enumerate()
        .filter(|(_, name)| *name != "wires")
        .collect::<Vec<_>>();
    assert!(
        sheets.iter().any(|(_, name)| name.starts_with("diff:")),
        "the intervening Diff sheet paints: {:?}",
        scene.paint_order
    );
    for (index, name) in sheets {
        assert!(
            wires < index,
            "wires must paint before sheet {name}: {:?}",
            scene.paint_order
        );
    }
}

#[test]
fn processing_board_keeps_the_dotted_desk_visible_beside_the_composer() {
    for name in [
        "atelier-processing-board",
        "atelier-processing-board-reduced-motion",
        "atelier-processing-board-daylight",
    ] {
        let scene = capture(name, (1440, 900));
        assert_eq!(scene.glow, "static");
        assert_eq!(scene.animating, 0);
        let contrast = scene
            .gutter_dot
            .expect("sample the dot and adjacent canvas");
        assert!(contrast > 2, "{name} lost the desk dot: {contrast}");
        if scene.appearance == "dark" {
            let ends = scene.halo_ends.expect("both ends on the dotted desk");
            assert!(
                ends.iter().all(|lift| *lift >= 24),
                "24pt end lift: {ends:?}"
            );
        }
    }
}

#[test]
fn the_desk_extends_behind_the_floating_composer_to_the_window_bottom() {
    let gates = capture("atelier-floating", (1280, 775));
    let desk = gates.rect("atelier-desk");
    let composer = gates.rect("composer-dock");
    assert!(
        (bottom(desk) - top(gates.rect("status-footer"))).abs() <= 1.,
        "the Canvas runs to the status footer, not to a band above the composer: {desk:?} in {:?}",
        gates.viewport
    );
    assert!(
        top(composer) > top(desk) && bottom(composer) <= bottom(desk),
        "the composer floats over the Canvas: {composer:?} over {desk:?}"
    );
    let (id, under) = gates
        .geometry
        .iter()
        .filter(|(name, _)| name.starts_with("atelier-sheet-shell:"))
        .find(|(_, rect)| {
            top(**rect) < top(composer) - 6.
                && bottom(**rect) > top(composer) + 24.
                && left(**rect) < right(composer)
                && right(**rect) > left(composer)
        })
        .map(|(name, rect)| (name.trim_start_matches("atelier-sheet-").to_owned(), *rect))
        .expect("a sheet runs under the composer");
    assert!(
        gates.paint_order.contains(&id),
        "the sheet under the composer is painted: {id} in {:?}",
        gates.paint_order
    );
    assert!(
        top(under) < top(composer),
        "part of the sheet stays above the composer, where it takes clicks"
    );
    for dock in ["atelier-minimap", "atelier-zoom"] {
        let rect = gates.rect(dock);
        assert!(
            bottom(rect) <= bottom(desk) && top(rect) > top(desk),
            "{dock} floats inside the desk: {rect:?}"
        );
    }
    let timeline = capture("atelier-timeline", (1280, 840));
    let stack = timeline.rect("atelier-timeline-stack");
    assert!(
        bottom(stack) <= top(timeline.rect("composer-dock"))
            && top(timeline.rect("composer-dock")) - bottom(stack) < 36.,
        "the Timeline must clip just above its composer: {stack:?}"
    );
    let focus = capture("atelier-focus", (1280, 840));
    assert!(
        bottom(focus.rect("transcript-scroll")) <= top(focus.rect("composer-dock"))
            && top(focus.rect("composer-dock")) - bottom(focus.rect("transcript-scroll")) < 36.,
        "Focus must clip just above its composer"
    );
}

#[test]
fn timeline_renders_one_shared_decision_row_inside_the_matching_gate() {
    let scene = capture("atelier-timeline-v2", (1440, 900));
    let event = scene.rect("atelier-event-gate:req_bundle");
    let editor = scene.rect("decision-dock");
    let actions = scene.rect("timeline-gate-actions");
    assert_inside(actions, editor, "shared Timeline action row");
    assert_inside(editor, event, "the decision editor belongs to its own gate");
    assert_inside(scene.rect("close-request"), editor, "collapse control");
    assert!(!scene.has("decision-dock-collapsed"));
    let key = "decision-actions:1:ses_child_build:req_bundle";
    assert_eq!(scene.rect(key), actions);
    assert_eq!(
        scene
            .geometry
            .keys()
            .filter(|name| name.starts_with(key))
            .count(),
        1,
        "a request key must not own two sets of controls"
    );
    for label in ["Deny", "Allow once", "Allow for this Session"] {
        assert_inside(scene.rect(label), actions, label);
    }
}

#[test]
fn timeline_keeps_later_decisions_in_order_without_parallel_editors() {
    let scene = capture("atelier-timeline-gates", (1280, 840));
    let oldest = scene.rect("atelier-event-gate:req_bundle");
    let guardrail = scene.rect("atelier-event-gate:req_secret");
    let question = scene.rect("atelier-event-gate:req_scope");
    assert!(bottom(oldest) < top(guardrail) && bottom(guardrail) < top(question));
    assert_inside(
        scene.rect("decision-dock"),
        oldest,
        "oldest pending decision",
    );
    let keys: Vec<_> = scene
        .geometry
        .keys()
        .filter(|name| name.starts_with("decision-actions:"))
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["decision-actions:1:ses_child_build:req_bundle"]);
    assert_inside(
        scene.rect("timeline-gate-actions"),
        oldest,
        "oldest gate actions",
    );
    assert!(!scene.has("send-child-answer"));
}

#[test]
fn the_timeline_forks_subagent_lanes_off_the_root_thread_and_merges_finished_ones_back() {
    let scene = capture("atelier-timeline-v2", (1280, 840));
    let graph = scene.rect("atelier-timeline-graph");
    let forks = scene
        .wires
        .iter()
        .filter(|(name, _)| name.ends_with("-fork"))
        .collect::<Vec<_>>();
    let merges = scene
        .wires
        .iter()
        .filter(|(name, _)| name.ends_with("-merge"))
        .collect::<Vec<_>>();
    assert_eq!(
        forks.len(),
        3,
        "one fork per subagent lane: {:?}",
        scene.wires.keys()
    );
    assert_eq!(
        merges.len(),
        2,
        "the earlier and current finished lanes merge back"
    );
    let root = forks[0].1[0][0];
    for (name, points) in &forks {
        let (first, last) = (points[0], points[points.len() - 1]);
        assert!(
            (first[0] - root).abs() < 0.5,
            "{name} leaves the root thread"
        );
        assert!(
            last[0] > first[0] && last[1] > first[1],
            "{name} curves down and out"
        );
        assert!(left(graph) <= first[0] && last[0] <= right(graph));
    }
    for (name, points) in &merges {
        let (first, last) = (points[0], points[points.len() - 1]);
        assert!(
            (last[0] - root).abs() < 0.5,
            "{name} lands on the root thread"
        );
        assert!(
            first[0] > last[0] && last[1] > first[1],
            "{name} curves back in"
        );
    }
    let rows = (0..)
        .map_while(|index| {
            scene
                .geometry
                .get(&format!("atelier-tl-row-{index}"))
                .copied()
        })
        .collect::<Vec<_>>();
    assert!(rows.len() >= 8, "one row per event: {}", rows.len());
    assert!(rows.windows(2).all(|pair| top(pair[1]) > top(pair[0])));
    for (index, row) in rows.iter().enumerate() {
        let card = scene.rect(&format!("atelier-tl-card-{index}"));
        let border = top(card) - top(*row);
        assert_eq!(border, 1.);
        assert_eq!(
            right(card) + border,
            right(*row),
            "card {index} must fill its track"
        );
    }
    let gate = rows[rows.len() - 1];
    assert!(
        bottom(gate) <= top(scene.rect("composer-dock")),
        "the pending gate stays above the composer at 1280x840"
    );
}

#[test]
fn the_timeline_and_the_landing_request_frames_only_while_animated_and_visible() {
    let still = capture("atelier-timeline-v2", (1280, 840));
    assert_eq!(
        (still.animating, still.pulsing),
        (0, 0),
        "animations off draw static threads"
    );
    let live = capture("atelier-timeline-v2-motion", (1280, 840));
    assert!(
        live.animating > 0 && live.pulsing > 0,
        "a running lane and a gate animate"
    );

    let home = capture("atelier-home-v2", (1280, 840));
    assert!(
        home.has("empty-focus-view") && home.has("empty-scenery"),
        "the v3 empty Focus landing renders the scenery banner"
    );
    assert!(
        !home.paint_order.iter().any(|name| name == "living-canvas") && !home.has("living-canvas"),
        "the retired living canvas is absent from the landing"
    );
    assert_eq!(home.animating, 0, "animations off request no frames");
    let playing = capture("atelier-home-v2-motion", (1280, 840));
    assert!(
        playing.has("empty-focus-view") && playing.has("empty-scenery"),
        "the v3 empty Focus landing renders with motion enabled"
    );
    assert!(
        !playing
            .paint_order
            .iter()
            .any(|name| name == "living-canvas")
            && !playing.has("living-canvas"),
        "the retired living canvas stays absent with motion enabled"
    );
    assert_eq!(
        playing.animating, 0,
        "an idle v3 landing holds still without looping frames: {}",
        playing.animating
    );
    for inactive in ["atelier-settings-motion", "atelier-canvas"] {
        let away = capture(inactive, (1280, 840));
        assert!(
            !away.paint_order.iter().any(|name| name == "living-canvas")
                && !away.has("living-canvas")
                && !away.has("empty-scenery"),
            "{inactive} builds no landing backdrop"
        );
    }
}

#[test]
fn landing_scenery_and_composer_share_the_same_centered_measure() {
    for viewport in [(1440, 900), (1000, 700)] {
        let scene = capture("atelier-home-v2", viewport);
        assert!(
            !scene.has("living-canvas"),
            "{viewport:?}: retired living canvas is absent"
        );
        let (stage, scenery, composer) = (
            scene.rect("empty-focus-view"),
            scene.rect("empty-scenery"),
            scene.rect("composer-dock"),
        );
        assert_inside(scenery, scene.rect("landing"), "empty scenery banner");
        assert_inside(composer, stage, "bottom composer dock");
        let expected_width = (stage[2] * 0.91).min(850.);
        assert!(
            (left(composer) + right(composer) - (left(stage) + right(stage))).abs() <= 2.
                && (composer[2] - expected_width).abs() <= 2.,
            "{viewport:?}: composer {composer:?} centers inside {stage:?} at {expected_width}"
        );
        assert!(
            (left(scenery) + right(scenery) - (left(stage) + right(stage))).abs() <= 2.
                && (scenery[2] - expected_width).abs() <= 2.,
            "{viewport:?}: scenery {scenery:?} centers inside {stage:?} at {expected_width}"
        );
        assert!(right(stage) <= scene.viewport.0 + 1. && bottom(stage) <= scene.viewport.1 + 1.);
    }
}

#[test]
fn the_brand_lockup_resolves_the_bundled_geist_pixel_face_in_both_themes() {
    for name in ["atelier-default", "atelier-daylight"] {
        let scene = capture(name, (1440, 900));
        assert_eq!(
            scene.mark_font.as_deref(),
            Some("Geist Pixel"),
            "{name} lockup font"
        );
    }
}

#[test]
fn the_focus_top_bar_keeps_title_tabs_and_controls_apart_from_1000_to_1440() {
    for viewport in [(1000, 700), (1280, 840), (1440, 900)] {
        let scene = capture("atelier-focus", viewport);
        let header = scene.rect("main-header");
        let mut items = [
            "toggle-switcher",
            "atelier-view-Board",
            "atelier-view-Focus",
            "atelier-view-Timeline",
            "atelier-bell",
        ]
        .iter()
        .map(|name| (*name, scene.rect(name)))
        .collect::<Vec<_>>();
        if scene.has("atelier-execution") {
            items.push(("atelier-execution", scene.rect("atelier-execution")));
        }
        if scene.has("reading-panels") {
            items.push(("reading-panels", scene.rect("reading-panels")));
        }
        items.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
        for (name, rect) in &items {
            assert_inside(*rect, header, name);
        }
        for pair in items.windows(2) {
            assert!(
                right(pair[0].1) <= left(pair[1].1) + 0.5,
                "{} overlaps {} at {viewport:?}: {:?} vs {:?}",
                pair[0].0,
                pair[1].0,
                pair[0].1,
                pair[1].1
            );
        }
        assert!(!scene.has("atelier-details-toggle"));
        if viewport.0 >= 1200 {
            assert!(scene.has("reading-toggle-project"));
        }
        assert!(!scene.has("atelier-details-outcome"));
        assert!(!scene.has("atelier-details-all"));
    }
}

type PaletteRow = (String, Option<String>);

fn palette_rows(scene: &Capture) -> Vec<(String, Vec<PaletteRow>)> {
    scene.palette["sections"]
        .as_array()
        .expect("the palette is open")
        .iter()
        .map(|section| {
            let rows = section["rows"]
                .as_array()
                .expect("rows")
                .iter()
                .map(|row| {
                    (
                        row["id"].as_str().expect("id").to_owned(),
                        row["shortcut"].as_str().map(str::to_owned),
                    )
                })
                .collect();
            (section["group"].as_str().expect("group").to_owned(), rows)
        })
        .collect()
}

#[test]
fn the_command_palette_is_a_centered_sheet_over_the_focus_view_with_grouped_rows_and_gate_actions()
{
    let scene = capture("atelier-palette", (1280, 840));
    assert_eq!(scene.view.as_deref(), Some("Focus"));
    assert!(
        scene.has("transcript-scroll"),
        "the Focus page stays built behind the scrim"
    );
    let sheet = scene.rect("palette-sheet");
    assert!(
        (670.0..=672.0).contains(&sheet[2]),
        "672pt Signal command width: {sheet:?}"
    );
    assert!(
        (left(sheet) + right(sheet) - scene.viewport.0).abs() <= 2.,
        "centered horizontally: {sheet:?} in {:?}",
        scene.viewport
    );
    assert!(
        top(sheet) >= 40. && bottom(sheet) <= scene.viewport.1 - 40.,
        "clear of the window edges: {sheet:?}"
    );
    assert_inside(scene.rect("palette-search"), sheet, "search field");
    assert_inside(scene.rect("palette-list"), sheet, "command list");
    assert!(
        bottom(scene.rect("palette-search")) <= top(scene.rect("palette-list")),
        "the search field sits above the list"
    );

    let sections = palette_rows(&scene);
    let labels: Vec<_> = sections.iter().map(|(group, _)| group.as_str()).collect();
    assert_eq!(
        labels[..6],
        ["Needs you", "View", "Session", "Model", "Autonomy", "Usage"]
    );
    let mut previous = f32::MIN;
    for label in &labels {
        let heading = top(scene.rect(&format!("palette-group-{label}")));
        assert!(heading > previous, "{label} follows the section above it");
        previous = heading;
    }

    let gate = &sections[0].1;
    assert_eq!(
        gate,
        &[
            ("gate-req_bundle-n".to_owned(), Some("n".to_owned())),
            ("gate-req_bundle-y".to_owned(), Some("y".to_owned())),
            ("gate-req_bundle-a".to_owned(), Some("a".to_owned())),
        ]
    );
    let view = &sections[1].1;
    for (id, keys) in [
        ("command-canvas", "⌘+1"),
        ("command-focus-sheet", "⌘+2"),
        ("command-timeline", "⌘+3"),
        ("command-previous-view", "⌘+["),
        ("command-next-view", "⌘+]"),
    ] {
        let row = view
            .iter()
            .find(|(row, _)| row == id)
            .unwrap_or_else(|| panic!("{id} is listed under View: {view:?}"));
        assert_eq!(row.1.as_deref(), Some(keys), "{id}");
    }
    for row in ["command-command-canvas", "command-gate-req_bundle-y"] {
        assert!(scene.has(row), "{row} is a real row of the sheet");
        assert_inside(scene.rect(row), scene.rect("palette-list"), row);
    }
    assert_eq!(scene.palette["active"], 0, "the first row starts selected");
}

#[test]
fn the_command_palette_lists_gate_actions_only_while_a_gate_is_pending() {
    let calm = capture("atelier-palette-calm", (1280, 840));
    let sections = palette_rows(&calm);
    assert!(
        sections.iter().all(|(group, _)| group != "Needs you"),
        "no gate section without a pending decision: {sections:?}"
    );
    assert!(
        sections
            .iter()
            .flat_map(|(_, rows)| rows)
            .all(|(id, _)| !id.starts_with("gate-")),
        "no gate row without a pending decision"
    );
    assert_eq!(sections[0].0, "View", "View leads when nothing waits");
    assert!(!calm.has("palette-group-Needs you"));
}

#[test]
fn the_command_palette_shows_an_empty_state_and_keeps_its_size_when_nothing_matches() {
    let full = capture("atelier-palette", (1280, 840));
    let empty = capture("atelier-palette-empty", (1280, 840));
    assert!(
        empty.has("palette-empty"),
        "an empty state replaces the rows"
    );
    assert!(palette_rows(&empty).is_empty());
    assert!(
        !empty
            .geometry
            .keys()
            .any(|name| name.starts_with("palette-group-")),
        "no section headings without matches"
    );
    assert_inside(
        empty.rect("palette-empty"),
        empty.rect("palette-sheet"),
        "empty state",
    );
    assert_eq!(
        empty.rect("palette-sheet"),
        full.rect("palette-sheet"),
        "the sheet keeps one size while the query changes"
    );
}

#[test]
fn the_daylight_command_palette_keeps_the_dark_geometry() {
    let dark = capture("atelier-palette", (1280, 840));
    let light = capture("atelier-palette-daylight", (1280, 840));
    assert_eq!(light.appearance, "light");
    for name in ["palette-sheet", "palette-search", "palette-list"] {
        assert_eq!(dark.rect(name), light.rect(name), "{name}");
    }
}

#[test]
fn compact_workspace_navigation_uses_four_columns_and_a_double_width_launcher() {
    for height in [480, 720] {
        let scene = capture("atelier-home", (640, height));
        let bar = scene.rect("ops-nav");
        assert_eq!(bar[3], 80.);
        let first = scene.rect("ops-nav-projects");
        let second = scene.rect("ops-nav-context");
        let screens = scene.rect("open-screen-index");
        assert!(bottom(first) <= top(second));
        for (key, row) in [
            ("projects", first),
            ("team", first),
            ("subagents", first),
            ("shells", first),
            ("context", second),
            ("usage", second),
        ] {
            let item = scene.rect(&format!("ops-nav-{key}"));
            assert_inside(item, bar, key);
            assert_eq!(top(item), top(row));
            assert!((item[2] - first[2]).abs() <= 1.);
        }
        assert_inside(screens, bar, "Screens");
        assert_eq!(top(screens), top(second));
        assert!((screens[2] - (2. * first[2] + 4.)).abs() <= 2.);
    }
}

#[test]
fn settings_search_and_categories_keep_a_single_active_detail() {
    for (name, width) in [
        ("atelier-settings", 1360),
        ("atelier-settings-daylight", 1000),
    ] {
        let frame = capture(name, (width, 900));
        let rail = frame.rect("settings-index");
        let body = frame.rect("settings-body");
        assert_eq!(
            rail[2] + 1.,
            (width as f32 * 0.22).clamp(240., 304.).round()
        );
        assert!(right(rail) <= left(body));
        assert_inside(frame.rect("settings-search"), rail, "Search settings");
        assert_inside(
            frame.rect("settings-appearance"),
            frame.rect("settings-card"),
            "Appearance",
        );
        let dark = frame.rect("appearance-dark");
        let light = frame.rect("appearance-light");
        let system = frame.rect("appearance-system");
        assert!(right(dark) < left(light) && right(light) < left(system));
        assert!((dark[2] - system[2]).abs() <= 1.);
        for card in [dark, light, system] {
            assert_inside(card, body, "scheme card");
            assert!(card[2] > 170. && card[3] > 100.);
        }
        assert!(bottom(dark) < top(frame.rect("accent-Mint")));
        assert!(!frame.has("settings-machine"));
        assert!(!frame.has("settings-updates"));
    }
}

#[test]
fn processing_halo_preserves_the_card_on_a_short_window() {
    let scene = capture("atelier-processing-motion", (1000, 600));
    assert_eq!(scene.glow, "flowing");
    let [x, y, w, h] = scene.rect("composer-dock");
    assert_eq!(
        scene.rect("processing-edge"),
        [x - 1., y - 1., w + 2., h + 2.]
    );
    let peak = scene.halo_peak.expect("rendered halo outside the composer");
    assert!(peak <= 140, "solid highlight extends into the halo: {peak}");
    assert!(bottom(scene.rect("atelier-live")) < top(scene.rect("composer-dock")));
}

#[test]
fn the_composer_glows_only_while_the_session_runs_ungated_and_holds_still_without_motion() {
    let still = capture("atelier-processing", (1280, 840));
    assert_eq!(still.view.as_deref(), Some("Focus"));
    assert_eq!(still.glow, "static", "animations off hold a still gradient");
    assert_eq!(still.animating, 0, "a still glow requests no frames");
    assert!(
        still.has("atelier-live"),
        "the Working row sits above the composer"
    );
    assert!(
        bottom(still.rect("atelier-live")) <= top(still.rect("composer-dock")),
        "the Working row stays above the composer"
    );

    let flowing = capture("atelier-processing-motion", (1280, 840));
    assert_eq!(flowing.glow, "flowing");
    assert!(
        flowing.animating >= 2,
        "the halo and the Working shimmer request frames while running: {}",
        flowing.animating
    );

    let daylight = capture("atelier-processing-daylight", (1280, 840));
    assert_eq!(daylight.appearance, "light");
    assert_eq!(daylight.glow, "static");
    assert_eq!(
        daylight.rect("composer-dock"),
        still.rect("composer-dock"),
        "the glow never moves the composer"
    );

    for gated in ["atelier-focus-motion", "atelier-gates-motion"] {
        let scene = capture(gated, (1280, 840));
        assert_eq!(
            scene.glow, "off",
            "{gated} waits on a gate, so the edge is plain"
        );
        assert!(!scene.has("atelier-live"), "{gated} shows no Working row");
    }
    for away in ["atelier-settings-motion", "atelier-home-v2-motion"] {
        assert_eq!(
            capture(away, (1280, 840)).glow,
            "off",
            "{away} has no running composer"
        );
    }
}

#[test]
fn timeline_context_keeps_accounting_and_controls_in_place_through_lag() {
    let live = capture("atelier-timeline-context", (1440, 1000));
    let lag = capture("atelier-timeline-lag", (1440, 1000));
    for name in [
        "atelier-bell",
        "top-bar-cost",
        "companion-context-values",
        "companion-context-footer",
        "companion-usage",
        "refresh-context",
    ] {
        assert_eq!(live.rect(name), lag.rect(name), "{name} shifted");
    }
    for scene in [&live, &lag] {
        assert!(!scene.has("retry-context-report"));
        for name in ["companion-usage", "refresh-context"] {
            let [_, _, width, height] = scene.rect(name);
            assert_eq!((width, height), (36., 36.), "{name} hit area");
            assert_inside(scene.rect(name), scene.rect("companion"), name);
        }
    }
    let goal = capture("atelier-timeline-goal", (1440, 1000));
    assert_inside(
        goal.rect("companion-policy-goal"),
        goal.rect("companion"),
        "Goal inspection",
    );
    let palette = capture("atelier-goal-palette-daylight", (1080, 840));
    assert_eq!(
        palette_rows(&palette)
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .collect::<Vec<_>>(),
        [("command-goal".into(), None)]
    );
}

#[test]
fn the_top_bar_shows_the_reported_session_cost_between_activity_and_execution() {
    let focus = capture("atelier-focus", (1280, 840));
    let header = focus.rect("main-header");
    let cost = focus.rect("top-bar-cost");
    assert_inside(cost, header, "top-bar-cost");
    assert!(
        left(cost) >= right(focus.rect("atelier-bell"))
            && right(cost) <= left(focus.rect("atelier-execution")),
        "the cost sits between the activity word and the execution mode"
    );
    assert!(
        !capture("atelier-home", (1280, 840)).has("top-bar-cost"),
        "no Session, no cost"
    );
}

#[test]
fn every_page_ends_in_the_status_footer_and_the_composer_holds_no_chips() {
    for (scene, viewport) in [
        ("atelier-focus", (1280, 840)),
        ("atelier-canvas", (1440, 900)),
        ("atelier-timeline", (1280, 840)),
        ("atelier-home-v2", (1280, 840)),
        ("atelier-settings", (1280, 840)),
        ("atelier-usage", (1280, 840)),
        ("atelier-sessions", (1280, 840)),
        ("atelier-processing", (1000, 700)),
    ] {
        let capture = capture(scene, viewport);
        assert_top_bar(&capture);
        assert_status_footer(&capture);
        if capture.has("composer-dock") {
            let (composer, footer) = (capture.rect("composer-dock"), capture.rect("status-footer"));
            for chip in ["composer-model", "composer-agent", "composer-approval"] {
                if capture.has(chip) {
                    let rect = capture.rect(chip);
                    assert!(
                        top(rect) >= bottom(composer),
                        "{scene}: {chip} lives in the footer, not in the composer card"
                    );
                    assert_inside(rect, footer, chip);
                }
            }
        }
        if matches!(
            scene,
            "atelier-canvas"
                | "atelier-timeline"
                | "atelier-settings"
                | "atelier-usage"
                | "atelier-sessions"
        ) {
            assert!(
                !capture.has("footer-connection"),
                "{scene} must keep the shared status footer without the Focus-only connection item"
            );
        }
    }
    let stale = capture("atelier-processing-board", (1280, 840));
    assert!(!stale.has("companion-context"));
    assert!(
        !stale.has("footer-cache"),
        "a response without cache counts omits the cache item"
    );
    let focus = capture("atelier-focus", (1280, 840));
    let footer = focus.rect("status-footer");
    for item in [
        "footer-connection",
        "composer-model",
        "companion-context",
        "companion-context-values",
    ] {
        assert_inside(focus.rect(item), footer, item);
    }
}

#[test]
fn focus_chrome_at_950_keeps_339x42_tabs_five_shortcuts_and_security_controls() {
    let scene = capture("atelier-focus", (950, 816));
    let header = scene.rect("main-header");
    let ops = scene.rect("ops-nav");
    let tabs = scene.rect("atelier-views");
    let footer = scene.rect("status-footer");
    assert_eq!(header[3], 65., "65px top header outside AppKit: {header:?}");
    assert_eq!(ops[3], 51., "51px ops nav below header: {ops:?}");
    assert!(
        (tabs[2] - 339.).abs() <= 1. && (tabs[3] - 42.).abs() <= 1.,
        "339x42 centered view tabs at 950: {tabs:?}"
    );
    for id in [
        "top-meetings",
        "top-live-control",
        "top-voice",
        "top-settings",
        "top-commands",
    ] {
        let rect = scene.rect(id);
        assert_inside(rect, header, id);
        assert!(
            left(rect) >= right(tabs),
            "{id} must clear centered tabs at 950: {rect:?} vs {tabs:?}"
        );
    }
    for id in [
        "footer-connection",
        "composer-approval",
        "composer-execution",
    ] {
        assert_inside(scene.rect(id), footer, id);
    }
}

#[test]
fn management_pages_show_the_wordmark_and_page_name_without_view_tabs() {
    for scene in ["atelier-settings", "atelier-usage", "atelier-projects"] {
        let capture = capture(scene, (1280, 840));
        assert!(capture.has("wordmark"), "{scene} keeps the wordmark");
        assert!(
            capture.has("toggle-switcher"),
            "{scene} keeps navigation reachable"
        );
        for tab in [
            "atelier-view-Board",
            "atelier-view-Focus",
            "atelier-view-Timeline",
        ] {
            assert_eq!(
                capture.has(tab),
                scene == "atelier-projects",
                "{scene} shows {tab} only on Projects"
            );
        }
    }
}

#[test]
fn usage_and_settings_hide_ops_nav_while_projects_and_home_keep_it() {
    for scene in [
        "atelier-usage",
        "atelier-settings",
        "atelier-sessions",
        "atelier-workspaces",
    ] {
        let frame = capture(scene, (1280, 840));
        assert!(
            !frame.has("ops-nav"),
            "{scene} must not render ops-nav above its own navigation"
        );
        assert!(
            frame.has("toggle-switcher"),
            "{scene} must keep the top switcher navigation reachable"
        );
    }
    for scene in ["atelier-projects", "atelier-home"] {
        let frame = capture(scene, (1280, 840));
        assert!(frame.has("ops-nav"), "{scene} must keep ops-nav rendered");
    }
}

#[test]
fn every_settings_page_is_listed_above_the_account_card_at_1363x936() {
    let scene = capture("atelier-settings", (1363, 936));
    let account = scene.rect("settings-account");
    for id in [59, 60, 61, 62] {
        let row = scene.rect(&format!("settings-category-{id}"));
        assert!(
            bottom(row) <= top(account),
            "settings page {id} is hidden behind the account card: {row:?} over {account:?}"
        );
    }
}

#[test]
fn pages_with_a_page_list_start_it_at_the_window_edge() {
    for (scene, rail) in [
        ("atelier-sessions", "session-library-rail"),
        ("atelier-usage", "session-library-rail"),
    ] {
        let frame = capture(scene, (1363, 936));
        assert!(
            left(frame.rect(rail)) <= 0.5,
            "{scene}: the page list is boxed inside the window: {:?}",
            frame.rect(rail)
        );
    }
    let usage = capture("atelier-usage", (1363, 936));
    let (rail, content) = (usage.rect("session-library-rail"), usage.rect("usage-page"));
    assert!(
        left(content) >= right(rail) + 24.,
        "the usage report runs into the page list: {content:?} beside {rail:?}"
    );
}

#[test]
fn session_tools_keep_the_status_footer_below_the_dialog() {
    let scene = capture("atelier-tools", (1280, 840));
    let tools = scene.rect("session-tools");
    let footer = scene.rect("status-footer");
    assert!(bottom(tools) <= top(footer));
    assert!((bottom(footer) - scene.viewport.1).abs() <= 1.);
    assert_inside(scene.rect("commands"), footer, "commands");
}

#[test]
fn a_refused_backend_shows_one_placed_banner_a_phase_word_and_no_invented_repository_count() {
    for name in ["atelier-offline", "atelier-offline-daylight"] {
        let scene = capture(name, (1280, 840));
        let header = scene.rect("main-header");
        let banner = scene.rect("connection-banner");
        assert!(
            top(banner) >= bottom(header),
            "{name}: banner under the top bar"
        );
        for part in [
            "connection-error",
            "connection-endpoint",
            "connection-actions",
            "connection-Retry",
            "connection-Open Settings",
        ] {
            assert_inside(scene.rect(part), banner, part);
        }
        let actions = scene.rect("connection-actions");
        assert!(
            left(actions) >= right(scene.rect("connection-endpoint")) - 1.
                && right(actions) >= right(banner) - 40.,
            "{name}: actions sit at the banner's trailing edge: {actions:?} {banner:?}"
        );
        for button in ["connection-Retry", "connection-Open Settings"] {
            let rect = scene.rect(button);
            assert!(
                rect[3] >= 32. && rect[2] >= 56.,
                "{name}: {button} {rect:?}"
            );
        }
        assert_inside(scene.rect("atelier-bell"), header, "phase word");
        assert!(
            scene.rect("atelier-bell")[2] <= 120.,
            "{name}: the top bar holds a phase word, not the failure"
        );
        assert!(
            !scene.has("landing-repository-count"),
            "{name}: nothing was read"
        );
    }
    let home = capture("atelier-home", (1280, 840));
    assert!(home.has("landing-repository-count"));
    assert!(!home.has("connection-banner") || home.rect("connection-banner")[3] < 1.);
}

#[test]
fn landing_slash_fits_the_visible_desk_without_moving_the_draft() {
    for viewport in [(1000, 600), (1280, 840), (1440, 900)] {
        let scene = capture("atelier-slash-home", viewport);
        let menu = scene.rect("composer-completion");
        let dock = scene.rect("composer-dock");
        let desk = scene.rect("empty-focus-view");
        let header = scene.rect("main-header");
        let footer = scene.rect("status-footer");
        assert!(
            top(menu) >= top(desk).max(bottom(header)) + 8.
                && bottom(menu) <= bottom(desk).min(top(footer)) - 8.,
            "{viewport:?}: complete slash panel {menu:?} must clear the header {header:?} and stay inside {desk:?}"
        );
        assert!(
            bottom(menu) <= top(dock) - 8.,
            "{viewport:?}: {menu:?} must open above the bottom dock {dock:?}"
        );
        assert!((left(menu) - left(dock)).abs() <= 1. && (right(menu) - right(dock)).abs() <= 1.);
        let title = scene.rect("composer-completion-title");
        let hints = scene.rect("composer-completion-hints");
        assert_inside(title, menu, "command group and result count");
        assert_inside(hints, menu, "navigation hints");
        let rows = (0..12)
            .map_while(|index| scene.geometry.get(&format!("suggestion-{index}")).copied())
            .collect::<Vec<_>>();
        assert!((3..=4).contains(&rows.len()), "{viewport:?}: {rows:?}");
        assert!(
            rows.iter().all(|row| row[3] == 36.
                && top(*row) >= bottom(title)
                && bottom(*row) <= top(hints))
        );
        assert!(rows.windows(2).all(|pair| bottom(pair[0]) <= top(pair[1])));
        let closed = capture("atelier-home", viewport);
        for id in ["composer-dock", "empty-scenery", "landing-suggestion-1"] {
            assert_eq!(
                scene.rect(id),
                closed.rect(id),
                "{id} must not shift when the menu opens"
            );
        }
    }
}

#[test]
fn short_workspace_slash_keeps_the_whole_panel_above_the_dock() {
    for name in [
        "atelier-slash",
        "atelier-slash-board",
        "atelier-slash-timeline",
    ] {
        let scene = capture(name, (1000, 600));
        let menu = scene.rect("composer-completion");
        assert!(top(menu) >= bottom(scene.rect("main-header")) + 8.);
        assert!(bottom(menu) <= top(scene.rect("composer-dock")) - 8.);
        for part in [
            "composer-completion-title",
            "suggestion-0",
            "composer-completion-hints",
        ] {
            assert_inside(scene.rect(part), menu, part);
        }
    }
}

#[test]
fn the_slash_popover_floats_above_the_composer_with_described_rows() {
    for name in [
        "atelier-slash",
        "atelier-slash-daylight",
        "atelier-slash-board",
        "atelier-slash-timeline",
    ] {
        let scene = capture(name, (1280, 840));
        let menu = scene.rect("composer-completion");
        let dock = scene.rect("composer-dock");
        assert!(
            bottom(menu) <= top(dock),
            "{name}: {menu:?} floats above {dock:?}"
        );
        assert!(
            (left(menu) - left(dock)).abs() <= 1. && (right(menu) - right(dock)).abs() <= 1.,
            "{name}: {menu:?} must align with {dock:?}"
        );
        let rows: Vec<Rect> = (0..8)
            .map(|index| scene.rect(&format!("suggestion-{index}")))
            .collect();
        for (index, row) in rows.iter().enumerate() {
            assert_inside(*row, menu, "suggestion row");
            assert!(row[3] >= 28., "{name}: row {index} is a real target");
        }
        assert!(rows.windows(2).all(|pair| top(pair[1]) >= bottom(pair[0])));
        assert!(
            !scene.has("suggestion-8"),
            "{name}: only a window of rows is built"
        );
    }
}

#[test]
fn the_board_is_one_continuous_canvas_of_every_prompt_joined_in_order() {
    for name in ["atelier-canvas", "atelier-canvas-daylight", "atelier-gates"] {
        let scene = capture(name, (1440, 900));
        assert!(!scene.has("atelier-pager") && !scene.has("atelier-previous"));
        let mut groups = scene
            .geometry
            .iter()
            .filter(|(key, _)| key.starts_with("atelier-group-"))
            .map(|(key, rect)| (key.trim_start_matches("atelier-group-").to_owned(), *rect))
            .collect::<Vec<_>>();
        assert_eq!(
            groups.len(),
            2,
            "{name}: both resident prompts are laid out"
        );
        groups.sort_by(|a, b| top(a.1).total_cmp(&top(b.1)));
        assert!(
            bottom(groups[0].1) + 24. <= top(groups[1].1)
                && (left(groups[0].1) - left(groups[1].1)).abs() <= 1.,
            "{name}: prompts stack vertically in one column: {groups:?}"
        );
        let desk = scene.rect("atelier-desk");
        assert!(
            (top(groups[1].1) - top(desk)).abs() <= 60.,
            "{name}: the newest prompt opens at the top of the desk: {groups:?} {desk:?}"
        );
        let prompts = scene.sheets("prompt");
        assert_eq!(prompts.len(), 2, "{name}: one prompt sheet per prompt");
        let key = format!("sequence:prompt:{}>prompt:{}", groups[0].0, groups[1].0);
        let line = scene.wires.get(&key).unwrap_or_else(|| {
            panic!("{name}: chronology {key} missing: {:?}", scene.wires.keys())
        });
        let rail = line[1][0];
        assert!(
            prompts.iter().all(|(_, rect)| rail < left(*rect)) && line[1][0] == line[2][0],
            "{name}: the chronology runs in the gutter left of every prompt: {line:?}"
        );
        assert!(
            scene
                .wires
                .keys()
                .all(|wire| !wire.starts_with("sequence:") || *wire == key),
            "{name}: one chronology link per adjacent pair"
        );
        let gates = scene.sheets("gate");
        let mut keys = gates.iter().map(|(key, _)| *key).collect::<Vec<_>>();
        let count = keys.len();
        keys.dedup();
        assert_eq!(keys.len(), count, "{name}: every gate appears once");
        for (_, gate) in &gates {
            assert!(
                top(*gate) >= top(groups[1].1) - 1.,
                "{name}: gates sit on the newest prompt only"
            );
        }
    }
}

#[test]
fn board_gates_are_framed_cards_whose_actions_stay_inside() {
    let scene = capture("atelier-gates", (1440, 900));
    let gates = scene.sheets("gate");
    assert_eq!(gates.len(), 3);
    for (key, gate) in &gates {
        assert!(
            gate[2] >= 240. && gate[3] >= 96.,
            "{key}: a real card {gate:?}"
        );
        for hint in ["n", "y", "a"] {
            let name = format!("gate-{key}-{hint}");
            if scene.has(&name) {
                assert_inside(scene.rect(&name), *gate, &name);
            }
        }
    }
    assert!(
        scene.has("gate-req_bundle-y"),
        "keyed decisions are rendered"
    );
}

#[test]
fn reading_room_activity_and_checks_share_structured_shell_failures() {
    let scene = capture("reading-outcomes", (1600, 1000));
    for section in ["activity", "checks"] {
        for (index, expected) in [
            "failed",
            "failed",
            "failed",
            "failed",
            "completed",
            "completed",
        ]
        .iter()
        .enumerate()
        {
            assert!(
                scene.has(&format!("reading-{section}-{index}-{expected}")),
                "{section} row {index} should be {expected}: {:?}",
                scene
                    .geometry
                    .keys()
                    .filter(|key| key.starts_with(&format!("reading-{section}-")))
                    .collect::<Vec<_>>()
            );
            if *expected == "failed" {
                assert!(!scene.has(&format!("reading-{section}-{index}-completed")));
            }
        }
    }
}

#[test]
fn animated_reading_panels_dock_sessions_beside_the_conversation() {
    for width in [1000, 1440] {
        let both = capture("reading-both-motion", (width, 600));
        assert_eq!(both.glow, "off");
        let sessions = both.rect("workbench-sessions");
        assert_eq!(left(sessions), 0.);
        for id in ["composer-dock", "focus-manuscript"] {
            assert!(
                left(both.rect(id)) >= right(sessions),
                "{id} must sit beside the docked Sessions panel"
            );
        }
        let panel = both.rect("workbench-inspector");
        assert_eq!(top(panel), bottom(both.rect("ops-nav")));
        assert!((right(panel) - width as f32).abs() <= 1.);
        assert_inside(both.rect("reading-changes"), panel, "Changes");
        for id in ["composer-dock", "focus-manuscript"] {
            assert!(
                right(both.rect(id)) <= left(panel),
                "{id} must sit beside the docked Inspector"
            );
        }
    }
}

#[test]
fn session_project_overlays_the_same_track_at_both_widths() {
    for viewport in [(1000, 700), (1440, 900)] {
        let baseline = capture("reading-focus", viewport);
        for name in ["reading-project", "reading-project-daylight"] {
            let scene = capture(name, viewport);
            let panel = scene.rect("reading-float");
            for id in [
                "reading-project",
                "project-panel-close",
                "reading-member-cgrp_release-ses_relay",
                "project-panel-home",
                "project-panel-open",
            ] {
                assert_inside(scene.rect(id), panel, id);
            }
            for id in ["focus-manuscript", "composer-dock"] {
                assert_eq!(scene.rect(id), baseline.rect(id));
            }
            assert!(!scene.has("reading-changes"));
        }
    }
}

#[test]
fn project_home_preserves_reading_order_and_reconnect_geometry() {
    for (name, viewport) in [
        ("atelier-projects", (1000, 600)),
        ("atelier-projects-daylight", (1440, 900)),
    ] {
        let capture = capture(name, viewport);
        let track = capture.rect("project-home-scroll");
        let mut lower_edge = top(track);
        for name in [
            "project-home-outcome",
            "project-home-next",
            "project-conversation-ses_lead",
            "project-home-inbox",
            "project-home-priorities",
            "project-home-responsibilities",
            "project-home-results",
            "project-home-decisions",
            "project-home-provenance",
        ] {
            let item = capture.rect(name);
            assert!(
                top(item) >= lower_edge,
                "{name} overlaps the previous section"
            );
            assert!(
                left(item) >= left(track) && right(item) <= right(track),
                "{name} overflows the paper reading track"
            );
            lower_edge = bottom(item);
        }
        assert_inside(
            capture.rect("project-conversation-ses_lead"),
            track,
            "conversation entry",
        );
        assert!(!capture.has("project-section-Tasks"));
    }
    let ready = capture("atelier-projects", (1000, 700));
    let reconnecting = capture("atelier-projects-reconnect", (1000, 700));
    let failed = capture("atelier-projects-error", (1000, 700));
    for name in [
        "project-home-scroll",
        "project-home-outcome",
        "project-conversation-ses_lead",
        "project-inbox-open-0",
        "project-home-results",
    ] {
        assert_eq!(
            ready.rect(name),
            reconnecting.rect(name),
            "{name} moved while reconnecting"
        );
        assert_eq!(
            ready.rect(name),
            failed.rect(name),
            "{name} moved after an error"
        );
    }
    assert!(failed.has("project-home-error"));
}

#[test]
fn reading_room_panels_leave_a_centered_conversation_and_real_evidence() {
    for (name, left_open, right_open) in [
        ("reading-focus", false, false),
        ("reading-sessions", true, false),
        ("reading-changes", false, true),
        ("reading-both", true, true),
    ] {
        let scene = capture(name, (1600, 1000));
        assert_eq!(scene.has("reading-sessions"), left_open);
        assert_eq!(scene.has("reading-changes"), right_open);
        let end = if right_open {
            let panel = scene.rect("workbench-inspector");
            assert_inside(scene.rect("reading-changes"), panel, "Changes");
            assert!((right(panel) - scene.viewport.0).abs() <= 1.);
            left(panel)
        } else {
            scene.viewport.0
        };
        assert_eq!(scene.has("reading-checks"), right_open);
        assert_eq!(scene.has("reading-activity"), right_open);
        assert_eq!(scene.has("reading-patch"), right_open);
        assert!(scene.has("reading-table"));
        assert_eq!(scene.view.as_deref(), Some("Focus"));
        let middle = scene.rect("composer-dock");
        let track = scene.rect("focus-manuscript");
        let start = if left_open {
            right(scene.rect("workbench-sessions")) + 1.
        } else {
            0.
        };
        assert!(
            track[2] > 640. && middle[2] > 640.,
            "{name}: {track:?}, {middle:?}"
        );
        for rect in [track, middle] {
            assert!(
                (left(rect) + right(rect) - start - end).abs() <= 7.,
                "{name}: {rect:?}"
            );
        }
        assert!((left(track) - left(middle)).abs() <= 3.);
        assert!((right(track) - right(middle)).abs() <= 3.);
    }
    let menu = capture("reading-menu", (1000, 600));
    let popup = menu.rect("reading-panel-menu");
    for id in [
        "reading-toggle-sessions",
        "reading-toggle-project",
        "reading-toggle-changes",
    ] {
        assert_inside(menu.rect(id), popup, id);
    }
    let inspector = capture("reading-inspector", (1600, 1000));
    assert_eq!(inspector.view.as_deref(), Some("Timeline"));
    assert!(inspector.has("reading-selected"));
    assert!(inspector.has("reading-patch-1"));
    assert!(!inspector.has("reading-patch-0"));
    assert!(inspector.has("reading-diff-added"));
    let added = inspector.rect("reading-diff-added");
    let patch = inspector.rect("reading-patch-1");
    assert!(added[2] > 0. && added[3] > 0. && added[3] < patch[3]);
    assert_inside(added, patch, "added line in the selected patch");
    assert!(!inspector.has("reading-diff-removed"));
    assert!(inspector.has("reading-panel-indicator"));
    assert_inside(
        inspector.rect("reading-open-focus"),
        inspector.rect("reading-inspector"),
        "Open in Focus",
    );
}

#[test]
fn reading_room_focus_insets_prompts_and_keeps_receipts_outside() {
    for viewport in [(1600, 1000), (1000, 600)] {
        let scene = capture("atelier-focus", viewport);
        let track = scene.rect("focus-manuscript");
        let prompt = scene.rect("focus-prompt-text");
        assert!(
            left(prompt) >= left(track) + 32.,
            "right inset user prompt {prompt:?} vs track {track:?}"
        );
        assert!(!scene.has("reading-sessions") && !scene.has("reading-changes"));
        assert!(scene.has("reading-mark"));
        for id in ["msg_atelier_prompt_1", "msg_atelier_prompt_2"] {
            let bubble = scene.rect(&format!("user-bubble-{id}"));
            let receipt = scene.rect(&format!("delivery-status-{id}"));
            assert!(!scene.has(&format!("reading-you-{id}")));
            assert!(
                top(receipt) >= bottom(bubble) && (right(receipt) - right(bubble)).abs() <= 14.,
                "{receipt:?} below {bubble:?}"
            );
        }
    }
}

#[test]
fn focus_is_one_continuous_chat_without_prompt_pages() {
    for (name, viewport) in [
        ("atelier-focus-details", (1440, 900)),
        ("atelier-focus-details-daylight", (1440, 900)),
        ("atelier-focus-details", (1000, 1000)),
        ("atelier-focus-details-daylight", (2000, 1100)),
    ] {
        let scene = capture(name, viewport);
        let page = scene.rect("atelier-focus-page");
        let manuscript = scene.rect("focus-manuscript");
        assert!(!scene.has("focus-folio-map"));
        let chip = scene.rect("focus-tool-chip");
        let first = scene.rect("delivery-status-msg_atelier_prompt_1");
        let second = scene.rect("delivery-status-msg_atelier_prompt_2");
        assert!(bottom(first) < top(second));
        let prompt = scene.rect("focus-prompt-text");
        assert!(left(prompt) > left(manuscript) && right(prompt) < right(manuscript));
        {
            let selector = "focus-reply-text";
            let text = scene.rect(selector);
            assert!(
                (left(text) - left(manuscript)).abs() <= 1.
                    && (right(text) - right(manuscript)).abs() <= 1.,
                "{name}: {selector} shares both page edges: {text:?} {manuscript:?}"
            );
        }
        assert!(
            right(chip) >= right(manuscript) - 2.,
            "{name}: tool rows run to the manuscript's edge, nothing is reserved for the map: {chip:?} {manuscript:?}"
        );
        let track = (scene.viewport.0 * 0.91).min(850.);
        assert!(
            (page[2] - scene.viewport.0.min(track + 70.)).abs() <= 1.
                && (left(page) + right(page) - scene.viewport.0).abs() <= 1.
                && (manuscript[2] - track).abs() <= 1.
                && (left(manuscript) + right(manuscript) - scene.viewport.0).abs() <= 1.,
            "{name}: the manuscript shares the centered composer track: {manuscript:?} {page:?}"
        );
    }
}

#[test]
fn board_keeps_its_sheets_and_delivery_status_while_sending() {
    let scene = capture("atelier-sending", (1280, 840));
    assert!(scene.has("atelier-desk"));
    assert!(!scene.sheets("prompt").is_empty());
    assert!(scene.has("delivery-status-msg_sending"));
}

#[test]
fn an_active_profile_exposes_effort_and_apply_without_reselection() {
    let scene = capture("atelier-model-daylight", (1000, 600));
    let track = scene.rect("effort-slider");
    let thumb = scene.rect("effort-thumb");
    assert!(left(thumb) > left(track) && right(thumb) < right(track));
    assert!(bottom(track) <= top(scene.rect("apply-model")));
}

#[test]
fn meeting_window_separates_private_focus_from_live_speech_and_preserves_geometry() {
    for (scene, viewport) in [
        ("meeting-setup", (1360, 860)),
        ("meeting-setup-daylight", (1000, 600)),
    ] {
        let setup = capture(scene, viewport);
        assert!(
            setup.has("meeting-empty"),
            "{scene} explains chat-first capture"
        );
        for field in [
            "meeting-url",
            "meeting-profile",
            "meeting-model",
            "meeting-agent-0",
            "meeting-voice",
            "meeting-join",
            "meeting-start",
            "meeting-speak",
        ] {
            assert!(!setup.has(field), "{scene} offers {field} outside chat");
        }
    }
    let ready = capture("meeting-ready", (1360, 860));
    for id in ["meeting-when-addressed", "meeting-speaking", "meeting-join"] {
        assert_inside(ready.rect(id), ready.rect("meeting-room"), id);
    }
    assert!(!ready.has("meeting-speak"));
    let review = capture("meeting-review", (1000, 600));
    for id in [
        "meeting-exact-review",
        "meeting-cancel-review",
        "meeting-speak",
    ] {
        assert_inside(review.rect(id), review.rect("meeting-room"), id);
    }
    assert!(!review.has("meeting-speech"));
    let waiting = capture("meeting-waiting", (1000, 600));
    let live = capture("meeting-live", (1000, 600));
    for id in [
        "meeting-phase",
        "meeting-private",
        "meeting-work",
        "meeting-details",
        "meeting-room",
        "meeting-leave",
        "composer-input",
        "meeting-transcript-scroll",
    ] {
        assert_eq!(
            waiting.rect(id),
            live.rect(id),
            "{id} must not jump on admission"
        );
    }
    for scene in [live, capture("meeting-live-daylight", (1360, 860))] {
        assert_status_footer(&scene);
        assert!(!scene.has("voice-entry") && !scene.has("voice-strip"));
        let private = scene.rect("meeting-private");
        let room = scene.rect("meeting-room");
        assert!(right(private) <= left(room) + 1.);
        assert_inside(scene.rect("meeting-work"), private, "private work");
        assert_inside(scene.rect("meeting-review"), private, "private review");
        assert_inside(scene.rect("meeting-details"), room, "participant health");
        assert_inside(scene.rect("composer-input"), private, "private composer");
        assert_inside(
            scene.rect("meeting-transcript-scroll"),
            room,
            "meeting transcript",
        );
        assert_inside(scene.rect("meeting-speak-tab"), room, "review entry");
        assert!(!scene.has("meeting-speech") && !scene.has("meeting-speak"));
        assert_eq!(scene.animating, 0);
    }
}

#[test]
fn a_meeting_tool_result_shows_as_an_in_chat_card_inside_the_reading_track() {
    for scene in ["meeting-chat", "meeting-chat-daylight"] {
        let chat = capture(scene, (1360, 860));
        let card = chat.rect("focus-meeting-msg_meeting-part_meeting");
        assert_inside(card, chat.rect("reading-track"), scene);
        assert!(bottom(card) <= top(chat.rect("composer-dock")), "{scene}");
        assert!(
            !chat.has("focus-tool-msg_meeting-part_meeting-chip"),
            "{scene}"
        );
        assert!(
            !chat.has("meeting-room") && !chat.has("meeting-join"),
            "{scene}"
        );
    }
}

#[test]
fn stopped_meeting_sync_and_frame_default_to_centered_recap_without_inspector() {
    let _ = capture("meeting-recap-sync", (1000, 600));
}

#[test]
fn a_narrow_meeting_header_keeps_leave_and_refresh_inside_the_window() {
    for size in [(950, 816), (480, 360)] {
        let scene = capture("meeting-live", size);
        for id in [
            "meeting-back-chat",
            "meeting-live-control",
            "meeting-voice-audio",
            "meeting-leave",
            "meeting-refresh",
        ] {
            let rect = scene.rect(id);
            assert!(
                left(rect) >= 0. && right(rect) <= size.0 as f32 + 0.5,
                "{id} leaves a {size:?} window: {rect:?}"
            );
        }
    }
}

#[test]
fn meeting_controls_preserve_the_private_session_through_leave() {
    let left = capture("meeting-journey", (1000, 600));
    assert!(
        !left.has("meeting-another"),
        "a finished meeting offers no New Meeting control"
    );
    assert!(
        left.has("meeting-recap-summary"),
        "leaving a meeting lands on centered recap"
    );
    assert!(
        !left.has("meeting-open-recap")
            && !left.has("meeting-transcript")
            && !left.has("meeting-url")
            && !left.has("meeting-join")
            && !left.has("meeting-start")
            && !left.has("meeting-speak")
            && !left.has("meeting-voice-tab")
            && !left.has("meeting-leave")
    );
}

#[test]
fn instant_composer_offscreen_keyboard_retry_selection_and_model_feedback() {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    for journey in [
        "--landing-slash",
        "--model-apply",
        "--first-send",
        "--decision-feedback",
    ] {
        let result = Command::new(fixture())
            .arg("--offscreen")
            .args([journey, "1440x900"])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{journey}: {} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}

#[test]
fn timeline_inspector_never_clips_header_evidence_or_composer_at_1000x600() {
    for (viewport, expected_inspector) in [((1000, 600), 320.), ((1600, 1000), 506.)] {
        let scene = capture("reading-inspector", viewport);
        let inspector = scene.rect("reading-inspector");
        assert!(
            (inspector[2] - expected_inspector).abs() <= 1.,
            "inspector width at {viewport:?}: {inspector:?} vs {expected_inspector}"
        );
        for id in ["timeline-latest", "atelier-timeline-stack", "composer-dock"] {
            let rect = scene.rect(id);
            assert!(
                right(rect) <= left(inspector) + 1.,
                "{id} clipped by reading-inspector at {viewport:?}: {rect:?} vs {inspector:?}"
            );
        }
    }
}

#[test]
fn the_redesigned_desk_keeps_its_chrome_and_composer_inside_a_640x480_window() {
    for scene in [
        "atelier-default",
        "atelier-focus-daylight",
        "atelier-projects",
    ] {
        let capture = capture(scene, (640, 480));
        for id in ["main-header", "composer-dock"] {
            if id == "composer-dock" && !capture.has(id) {
                continue;
            }
            let rect = capture.rect(id);
            assert!(
                left(rect) >= -0.5 && right(rect) <= 640.5,
                "{id} leaves the 640pt window in {scene}: {rect:?}"
            );
            assert!(
                top(rect) >= -0.5 && top(rect) + rect[3] <= 480.5,
                "{id} leaves the 480pt window in {scene}: {rect:?}"
            );
        }
        if capture.has("atelier-view-Timeline") {
            let tabs = capture.rect("atelier-view-Timeline");
            for id in ["atelier-bell", "top-bar-cost", "atelier-execution"] {
                if capture.has(id) {
                    let control = capture.rect(id);
                    assert!(
                        right(tabs) <= left(control) + 0.5,
                        "{id} overlaps the view tabs in {scene}: {control:?} vs {tabs:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn the_top_bar_reflows_inside_the_reading_track_between_docked_panels_at_640x480() {
    let items = [
        "wordmark",
        "toggle-switcher",
        "atelier-view-Board",
        "atelier-view-Focus",
        "atelier-view-Timeline",
        "atelier-bell",
        "top-bar-cost",
        "atelier-execution",
        "reading-panels",
    ];
    for viewport in ["640x480", "640x480-daylight"] {
        let output = std::env::temp_dir().join(format!(
            "ycoding-atelier-docked-top-bar-{}-{viewport}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&output);
        let run = Command::new(fixture())
            .arg("--offscreen")
            .arg("--workbench-journey")
            .arg(&output)
            .arg(viewport)
            .output()
            .expect("run the workbench journey");
        assert!(
            run.status.success(),
            "{viewport}: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let frames = fs::read_dir(&output)
            .expect("journey output")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("workbench-") && name.ends_with(".json"))
            })
            .collect::<Vec<_>>();
        assert!(frames.len() >= 4, "{viewport}: {frames:?}");
        for frame in frames {
            let manifest: serde_json::Value =
                serde_json::from_slice(&fs::read(&frame).expect("frame manifest")).unwrap();
            let rect = |id: &str| -> Option<Rect> {
                serde_json::from_value(manifest["geometry"][id].clone()).ok()
            };
            let header = rect("main-header").expect("main-header");
            let mut shown = items
                .iter()
                .filter_map(|id| rect(id).map(|found| (*id, found)))
                .filter(|(_, found)| found[2] > 0.5 && top(*found) < bottom(header))
                .collect::<Vec<_>>();
            shown.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
            for (id, found) in &shown {
                assert!(
                    left(*found) >= left(header) - 0.5 && right(*found) <= right(header) + 0.5,
                    "{id} leaves the top bar in {frame:?}: {found:?} vs {header:?}"
                );
            }
            for pair in shown.windows(2) {
                assert!(
                    right(pair[0].1) <= left(pair[1].1) + 0.5,
                    "{} overlaps {} in {frame:?}: {:?} vs {:?}",
                    pair[0].0,
                    pair[1].0,
                    pair[0].1,
                    pair[1].1
                );
            }
        }
        fs::remove_dir_all(&output).expect("remove the journey output");
    }
}

#[test]
fn the_board_changed_files_card_lists_only_repository_changes() {
    for (name, size) in [
        ("atelier-canvas", (1440, 900)),
        ("atelier-canvas-daylight", (1000, 600)),
    ] {
        let scene = capture(name, size);
        let files = scene
            .geometry
            .keys()
            .filter_map(|key| key.strip_prefix("atelier-diff-file:"))
            .collect::<Vec<_>>();
        assert_eq!(
            files,
            ["src/page.ts", "test/page.test.ts"],
            "{name}: only paths inside the Session repository belong on the card"
        );
    }
}

#[test]
fn a_shell_run_status_and_its_select_action_share_one_line() {
    for (name, size) in [
        ("atelier-evidence-board", (1440, 900)),
        ("atelier-evidence-board-daylight", (1000, 600)),
    ] {
        let scene = capture(name, size);
        for part in ["call_after", "call_before"] {
            let outcome = scene.rect(&format!("outcome-{part}"));
            let select = scene.rect(&format!("pick-{part}"));
            let middle = |rect: Rect| top(rect) + rect[3] / 2.;
            assert!(
                (middle(outcome) - middle(select)).abs() <= 1.,
                "{name} {part}: status {outcome:?} and Select {select:?} sit on different lines"
            );
            assert!(
                right(outcome) <= left(select),
                "{name} {part}: Select follows the status"
            );
        }
    }
}

#[test]
fn the_top_bar_cost_carries_no_stale_marker_when_accounting_lags() {
    for (name, size) in [
        ("atelier-timeline-lag", (1440, 900)),
        ("atelier-timeline-lag-daylight", (1280, 800)),
    ] {
        let scene = capture(name, size);
        let cost = scene.rect("top-bar-cost");
        assert_inside(cost, scene.rect("main-header"), "top-bar-cost");
        assert!(
            !scene.has("top-bar-cost-stale"),
            "{name}: the cost must not carry a stale marker"
        );
    }
}

#[test]
fn the_sessions_panel_keeps_its_actions_in_its_one_header_row() {
    for (name, size) in [
        ("reading-sessions", (1440, 900)),
        ("reading-both-daylight", (1000, 600)),
    ] {
        let scene = capture(name, size);
        let bar = scene.rect("workbench-sessions-bar");
        for action in ["reading-new", "reading-close-sessions"] {
            assert_inside(scene.rect(action), bar, action);
        }
        assert_inside(
            scene.rect("workbench-sessions-header"),
            bar,
            "Sessions grip",
        );
        assert!(
            bottom(bar) - top(scene.rect("workbench-sessions")) <= 49.,
            "{name}: one header row carries the grip and the actions: {bar:?}"
        );
    }
}

#[test]
fn the_focus_changes_panel_is_the_movable_inspector_workbench_panel() {
    for (name, size) in [
        ("reading-changes", (1600, 1000)),
        ("reading-both-daylight", (1000, 600)),
    ] {
        let scene = capture(name, size);
        assert!(
            !scene.has("reading-float"),
            "{name}: no fixed floating Changes column"
        );
        let panel = scene.rect("workbench-inspector");
        assert_inside(
            scene.rect("workbench-inspector-header"),
            panel,
            "Inspector grip",
        );
        assert_inside(
            scene.rect("workbench-inspector-menu"),
            panel,
            "Inspector layout menu",
        );
        assert_inside(scene.rect("reading-changes"), panel, "Changes");
        assert!(
            right(scene.rect("focus-manuscript")) <= left(panel) + 1.,
            "{name}: the conversation sits beside the docked Inspector"
        );
    }
}

#[test]
fn focus_inspector_keeps_its_five_tabs_on_one_row_before_close() {
    for width in [320, 440] {
        let scene = inspector("focus-context-expanded", (width, 1008));
        let rect = |name: &str| {
            *scene
                .get(name)
                .unwrap_or_else(|| panic!("{width}: {name} is missing"))
        };
        let close = rect("companion-close");
        let tabs = [
            "companion-tab-Activity",
            "companion-tab-Review",
            "companion-tab-Running",
            "companion-tab-Changes",
            "companion-tab-Context",
        ]
        .map(|name| (name, rect(name)));
        assert!(
            !scene.contains_key("companion-tab-more"),
            "{width}: no More menu"
        );
        assert!(
            rect("companion-tabs")[3] <= 41.,
            "{width}: the tab header is one row"
        );
        for pair in tabs.windows(2) {
            let ((_, before), (name, after)) = (pair[0], pair[1]);
            assert_eq!(top(after), top(before), "{width}: {name} shares the row");
            assert!(
                left(after) >= right(before),
                "{width}: {name} follows in order"
            );
        }
        assert!(
            right(tabs[4].1) <= left(close),
            "{width}: tabs end before Close"
        );
    }
}

#[test]
fn focus_context_legend_keeps_reasoning_and_tool_calls_on_one_line() {
    for width in [320, 440] {
        let scene = inspector("focus-context-expanded", (width, 1008));
        let legend = scene["companion-context-category-legend"];
        let one_line_rows = 7. * 29. + 1.;
        assert!(
            legend[3] <= one_line_rows,
            "{width}: a category label wrapped, legend is {}pt tall for 7 rows",
            legend[3]
        );
        assert!(legend[2] >= 192., "{width}: legend keeps its label room");
    }
}

fn inspector(scene: &str, viewport: (u32, u32)) -> BTreeMap<String, Rect> {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let output = std::env::temp_dir().join(format!(
        "ycoding-gpui-atelier-{}-{scene}-{}x{}",
        std::process::id(),
        viewport.0,
        viewport.1
    ));
    let _ = fs::remove_dir_all(&output);
    let result = Command::new(fixture())
        .arg("--offscreen")
        .arg(scene)
        .arg(&output)
        .arg(format!("{}x{}", viewport.0, viewport.1))
        .output()
        .expect("run the visual_scene fixture");
    assert!(
        result.status.success(),
        "{scene} at {viewport:?} failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let manifest = output.join(format!("stitch-{scene}-{}x{}.json", viewport.0, viewport.1));
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).expect("read manifest")).expect("manifest");
    let _ = fs::remove_dir_all(&output);
    manifest["geometry"]
        .as_object()
        .expect("geometry")
        .iter()
        .map(|(name, rect)| {
            let value = |index: usize| rect[index].as_f64().expect("rect") as f32;
            (name.clone(), [value(0), value(1), value(2), value(3)])
        })
        .collect()
}

#[test]
fn access_page_rails_draw_icon_rows() {
    for (scene, row) in [
        ("screen-65", "access-nav-65"),
        ("screen-68", "access-nav-68"),
    ] {
        let page = screen_probes_at(scene, (1363, 936));
        let item = page[row];
        assert_inside(page[&format!("nav-icon-{row}")], item, row);
        assert!(item[3] <= 36.5, "{row} is a framed button: {item:?}");
    }
}

#[test]
fn the_attention_bell_is_never_clipped_by_the_header() {
    for size in [(1363, 936), (950, 816)] {
        let scene = screen_probes_at("screen-05", size);
        let bell = scene["atelier-bell"];
        let side = scene["main-header-right"];
        assert!(
            left(bell) >= left(side) - 0.5,
            "{size:?}: {bell:?} starts before {side:?}"
        );
    }
}

#[test]
fn office_desks_leave_the_selected_agent_inside_the_window() {
    let office = screen_probes_at("screen-87", (1363, 936));
    let agent = office["office-actor-inspector"];
    assert!(bottom(office["office-floor-desks"]) <= top(agent) + 1.);
    assert!(bottom(agent) <= 936.5, "{agent:?}");
}

#[test]
fn an_open_artifact_is_drawn_once() {
    let scene = screen_probes_at("screen-20", (1363, 936));
    assert!(scene.contains_key("inline-artifact-viewer"));
    assert!(!scene.contains_key("artifact-drawer-close"));
}

fn library_more(viewport: (u32, u32)) -> BTreeMap<String, [f32; 4]> {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let result = Command::new(fixture())
        .arg("--offscreen")
        .arg("--library-more")
        .arg(format!("{}x{}", viewport.0, viewport.1))
        .output()
        .expect("run the Session library More journey");
    assert!(
        result.status.success(),
        "the More journey failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stdout = String::from_utf8_lossy(&result.stdout);
    let controls = stdout
        .lines()
        .find(|line| line.starts_with('{'))
        .expect("the journey reports the controls More shows");
    serde_json::from_str(controls).expect("drawn controls")
}

fn screen_probes(scene: &str) -> BTreeMap<String, [f32; 4]> {
    screen_probes_at(scene, (1363, 1600))
}

fn screen_probes_at(scene: &str, viewport: (u32, u32)) -> BTreeMap<String, [f32; 4]> {
    let _serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let output = std::env::temp_dir().join(format!(
        "ycoding-gpui-screen-{}-{scene}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&output);
    let result = Command::new(fixture())
        .arg("--offscreen")
        .arg(scene)
        .arg(&output)
        .arg(format!("{}x{}", viewport.0, viewport.1))
        .output()
        .expect("run the visual_scene fixture");
    assert!(
        result.status.success(),
        "{scene} failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let manifest = fs::read_dir(&output)
        .expect("fixture output directory")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .expect("scene manifest");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(manifest).expect("read manifest")).expect("manifest");
    let _ = fs::remove_dir_all(&output);
    serde_json::from_value(manifest["geometry"].take()).expect("drawn probes")
}

#[test]
fn revamp_numbered_selected_rail_row_stays_whole_above_screen_index() {
    for size in [(1363, 936), (950, 816)] {
        for id in [99, 134, 100, 135, 95, 111, 129] {
            let page = screen_probes_at(&format!("screen-{id}"), size);
            let row = page[&format!("session-library-rail-page-{id}")];
            let index = page["session-library-screen-index"];
            let search = page["app-field-session-library-rail-search"];
            assert_inside(row, page["session-library-rail"], "selected page");
            assert_eq!(row[3], 36., "{id} at {size:?}: {row:?}");
            assert!(
                top(row) >= bottom(search) + 12. && bottom(row) + 8. <= top(index),
                "{id} at {size:?}: {row:?} clipped between {search:?} and {index:?}"
            );
        }
    }
}

#[test]
fn revamp_numbered_more_menu_has_ten_contiguous_targets() {
    for size in [(1363, 936), (950, 816)] {
        let page = screen_probes_at("screen-38", size);
        let menu = page["composer-menu"];
        let order = [4, 7, 5, 13, 22, 21, 14, 16, 6, 20];
        let mut y = top(menu) + 6.;
        for id in order {
            let row = page[&format!("composer-destination-{id}")];
            assert_inside(row, menu, "More menu entry");
            assert_eq!(row[3], 41., "{id} at {size:?}: {row:?}");
            assert_eq!(top(row), y, "{id} at {size:?}: gap before {row:?}");
            y = bottom(row);
        }
        assert_eq!(bottom(menu), y + 6.);
        assert_eq!(menu[3] + 2., 424., "{size:?}: menu including border");
    }
}

#[test]
fn revamp_more_menu_anchors_to_its_button_without_moving_the_editor_or_hiding_stop() {
    for size in [(1363, 936), (950, 816), (1000, 600), (480, 360)] {
        let manifest = scene_manifest("screen-38", size);
        let page = geometry(&manifest);
        let button = page["composer-more"];
        let expected = if size.0 <= 590 { 26. } else { 36. };
        assert_eq!([button[2], button[3]], [expected, expected]);
        let menu = page["composer-menu"];
        let width = menu[2] + 2.;
        let x = (left(button) + (button[2] - width) / 2.).clamp(9., size.0 as f32 - width - 9.);
        assert!(
            (left(menu) - 1. - x).abs() <= 0.5 && (top(button) - bottom(menu) - 8.).abs() <= 0.5,
            "{size:?}: outer More menu must align to {button:?} at x={x}, 7pt above; interior {menu:?}"
        );
        assert!(top(menu) >= 9., "{size:?}: {menu:?} outside safe area");
        assert!(bottom(menu) + 1. <= top(page["compose"]));
        let closed: BTreeMap<String, Rect> =
            serde_json::from_value(manifest["closedGeometry"].clone())
                .expect("same Session before opening More");
        assert!(!closed.contains_key("composer-menu"));
        for name in [
            "composer-input",
            "composer-dock",
            "composer-model-menu",
            "composer-more",
            "compose",
            "status-footer",
        ] {
            assert_eq!(page[name], closed[name], "{size:?}: {name} moved");
        }
    }
}

#[test]
fn revamp_workspace_idle_running_opens_its_own_empty_dock_only_on_request() {
    for (scene, size) in [
        ("screen-38-idle", (1363, 936)),
        ("screen-38-idle-daylight", (950, 816)),
    ] {
        let result = scene_manifest(scene, size);
        let menu: BTreeMap<String, Rect> =
            serde_json::from_value(result["runningGeometry"].clone())
                .expect("More reopened over an idle Running dock");
        assert!(menu.contains_key("companion-running-projects"));
        assert!(!menu.contains_key("activity-recent"));
        let checked = menu
            .keys()
            .map(String::as_str)
            .filter(|id| id.starts_with("menu-check-composer-destination-"))
            .collect::<Vec<_>>();
        assert_eq!(checked, ["menu-check-composer-destination-13"]);
        assert_inside(
            menu[checked[0]],
            menu["composer-destination-13"],
            "Running mark",
        );
    }
}

#[test]
fn revamp_workspace_more_routes_keep_the_origin_and_native_draft() {
    for (scene, size) in [
        ("screen-38-journey", (1363, 936)),
        ("screen-38-journey-daylight", (950, 816)),
    ] {
        let result = scene_manifest(scene, size);
        let routes = result["routes"].as_array().expect("More action results");
        assert_eq!(routes.len(), 30);
        for (view, group) in ["Board", "Focus", "Timeline"]
            .into_iter()
            .zip(routes.as_chunks::<10>().0)
        {
            for (id, route) in [4, 7, 5, 13, 22, 21, 14, 16, 6, 20].into_iter().zip(group) {
                assert_eq!(route["from"], view);
                assert_eq!(route["screen"], id);
                assert_eq!(
                    route["opened"], view,
                    "{size:?}: {view} → {id} replaced the workspace"
                );
                assert_eq!(
                    route["back"], view,
                    "{size:?}: {view} → {id} changed the return view"
                );
                let page = geometry(route);
                if id == 7 {
                    assert!(page.contains_key("projects-new"));
                    assert!(route["menuGeometry"].is_null());
                    continue;
                }
                let menu: BTreeMap<String, Rect> =
                    serde_json::from_value(route["menuGeometry"].clone()).expect("reopened menu");
                let marks = menu
                    .keys()
                    .filter(|k| k.starts_with("menu-check-composer-destination-"))
                    .collect::<Vec<_>>();
                let expected = format!("menu-check-composer-destination-{id}");
                assert_eq!(marks, [&expected], "{size:?}: {view} → {id}: checked row");
                let row = menu[&format!("composer-destination-{id}")];
                let mark = menu[&expected];
                assert!(
                    left(mark) >= left(row)
                        && right(mark) <= right(row)
                        && top(mark) >= top(row)
                        && bottom(mark) <= bottom(row)
                        && mark[2] > 0.
                        && mark[3] > 0.,
                    "{size:?}: {view} → {id}: {mark:?} outside {row:?}"
                );
                for name in [
                    "composer-dock",
                    "composer-input",
                    "composer-more",
                    "compose",
                    "status-footer",
                    "workbench-inspector",
                ] {
                    assert_eq!(
                        page[name], menu[name],
                        "{size:?}: {view} → {id}: {name} moved"
                    );
                }
            }
        }
    }
}

#[test]
fn revamp_numbered_voice_destinations_survive_the_first_connected_read() {
    for viewport in [(1363, 936), (950, 816)] {
        let frame = [0., 0., viewport.0 as f32, viewport.1 as f32];
        for (scene, heading) in [
            ("screen-28", "voice-lab-now=Kore · Direct"),
            ("screen-29", "voice-lab-now=vesper · Direct"),
            ("screen-30", "voice-lab-persona-guide"),
            ("screen-112", "voice-conversation-status"),
        ] {
            let probes = screen_probes_at(scene, viewport);
            assert!(
                probes.contains_key("voice-lab"),
                "{scene} closed before display"
            );
            assert_inside(probes[heading], probes["voice-lab"], heading);
            assert_inside(probes[heading], frame, heading);
            assert!(
                !probes.contains_key("voice-strip"),
                "{scene} started voice chat"
            );
            if scene == "screen-30" {
                assert_inside(probes["voice-lab-cue-felt"], frame, scene);
            }
        }
    }
    let narrow = screen_probes_at("screen-30", (899, 816));
    assert!(narrow.contains_key("voice-lab-sounds-summary"));
    assert!(!narrow.contains_key("voice-lab-voices"));
}

#[test]
fn revamp_project_review_steps_keep_the_empty_detail_after_the_page_update() {
    for (scene, size) in [
        ("screen-83-review", (1363, 936)),
        ("screen-83-review-daylight", (950, 816)),
    ] {
        let page = screen_probes_at(scene, size);
        assert!(page.contains_key("review-end"));
        assert!(page.contains_key("projects-empty-back"));
        assert!(page.contains_key("session-library-rail-page-86"));
        assert!(!page.contains_key("projects-new"));
    }
}

#[test]
fn revamp_composer_review_keeps_the_requested_menu_when_account_identity_arrives() {
    for (id, target) in [
        (34, "choose-files"),
        (35, "model-menu-custom"),
        (36, "composer-destination-56"),
        (37, "composer-destination-28"),
        (38, "composer-destination-13"),
        (44, "catalog-retry"),
    ] {
        let page = screen_probes_at(&format!("screen-{id}-review"), (1363, 936));
        assert!(page.contains_key("review-end"));
        assert!(page.contains_key("composer-menu"), "#{id} lost its menu");
        assert_inside(page[target], page["composer-menu"], target);
    }
}

#[test]
fn revamp_skill_conflict_offers_both_exact_winners_and_recovery_links() {
    for (scene, size) in [
        ("screen-95", (1363, 936)),
        ("screen-95-daylight", (950, 816)),
    ] {
        let page = screen_probes_at(scene, size);
        let panel = page["system-panel"];
        for key in [
            "Keep skill-a over skill-b",
            "Keep skill-b over skill-a",
            "management-conflict-requests",
            "management-conflict-history",
        ] {
            assert_inside(page[key], panel, key);
        }
        assert!(right(page["Keep skill-a over skill-b"]) < left(page["Keep skill-b over skill-a"]));
    }
}

#[test]
fn revamp_index_from_projects_opens_the_requested_composer_menu() {
    let page = screen_probes_at("screen-34-from-projects", (1363, 936));
    assert!(page.contains_key("review-end"));
    assert!(page.contains_key("composer-dock"));
    assert!(page.contains_key("composer-menu"));
    assert_inside(page["choose-files"], page["composer-menu"], "Attach");
}

#[test]
fn revamp_index_from_projects_opens_the_requested_session_tool() {
    let page = screen_probes_at("screen-80-from-projects-daylight", (950, 816));
    assert!(page.contains_key("review-end"));
    assert!(page.contains_key("session-tools"));
    assert!(page.contains_key("recall-memory-settings"));
    assert!(page.contains_key("recall-view-context"));
}

#[test]
fn revamp_recall_page_offers_one_view_context_action_beside_memory_settings() {
    for (scene, size) in [
        ("screen-80", (1363, 936)),
        ("screen-80-daylight", (950, 816)),
    ] {
        let page = screen_probes_at(scene, size);
        let settings = page["recall-memory-settings"];
        let context = page["recall-view-context"];
        assert!(page.contains_key("recall-source-rec_sample_1#1"));
        assert!(
            !page.contains_key("recall-view-context#2"),
            "duplicate View context action on {scene}"
        );
        assert_eq!(top(settings), top(context));
        assert!(right(settings) < left(context));
    }
}

#[test]
fn revamp_numbered_busy_preview_uses_one_retry_and_no_second_alert() {
    for viewport in [(1363, 936), (950, 816), (899, 816)] {
        let scene = screen_probes_at("screen-46", viewport);
        assert!(
            scene.contains_key("voice-lab-recovery"),
            "missing recovery at {viewport:?}"
        );
        assert_inside(
            scene["voice-lab-retry"],
            scene["voice-lab-recovery"],
            "Retry",
        );
        assert_inside(
            scene["voice-lab-retry"],
            [0., 0., viewport.0 as f32, viewport.1 as f32],
            "Retry",
        );
        assert!(
            !scene.contains_key("voice-lab-error"),
            "duplicate alert and Retry"
        );
        assert!(!scene.contains_key("voice-lab-retry#2"));
        assert!(!scene.contains_key("voice-lab-disclosure"));
        assert!(!scene.contains_key("voice-strip"));
    }
}

#[test]
fn revamp_numbered_context_selects_the_recorded_compaction_not_the_latest_turn() {
    for viewport in [(1363, 936), (950, 816)] {
        let overview = screen_probes_at("screen-14", viewport);
        let compaction = screen_probes_at("screen-41", viewport);
        for scene in [&overview, &compaction] {
            assert!(
                scene.contains_key("companion-compaction-jump"),
                "the chart must include a completed compaction"
            );
            assert!(scene.contains_key("companion-context-turn-prev"));
            assert!(scene.contains_key("companion-context-turn-next"));
        }
        assert!(!overview.contains_key("companion-compaction-detail"));
        assert_inside(
            compaction["companion-compaction-detail"],
            [0., 0., viewport.0 as f32, viewport.1 as f32],
            "selected compaction",
        );
    }
}

#[test]
fn provider_page_has_one_search_one_list_and_the_listed_provider_form() {
    let connected = screen_probes("screen-102-connected");
    let search = connected["provider-search"];
    let filter = connected["management-provider-filter-Connected"];
    assert!(
        search[1] + search[3] <= filter[1],
        "a second search box is drawn below the filter"
    );
    assert!(connected.contains_key("refresh-providers"));
    assert!(connected.contains_key("management-provider-openai"));
    for unconnected in [
        "provider-registry",
        "provider-openrouter",
        "management-provider-openrouter",
    ] {
        assert!(
            !connected.contains_key(unconnected),
            "{unconnected} ignores the filter"
        );
    }

    let picked = screen_probes("screen-102-picked");
    assert!(
        picked.contains_key("provider-key"),
        "the listed provider's form"
    );
    assert!(!picked.contains_key("provider-registry"));

    let none = screen_probes("screen-102-none");
    assert!(
        !none.contains_key("provider-registry"),
        "a second empty list"
    );
    assert!(!none.contains_key("management-provider-openai"));
    assert!(none.contains_key("refresh-providers"));
    assert!(none.contains_key("custom-provider"));
}

#[test]
fn meeting_translation_offers_the_transcript_once() {
    let page = geometry(&scene_manifest("screen-113", (1363, 936)));
    assert!(page.contains_key("meeting-tr-open-transcript"), "{page:?}");
    assert!(!page.contains_key("meeting-open-transcript"), "{page:?}");
}

#[test]
fn meeting_without_speech_has_its_page_list_and_landscape() {
    for viewport in [(1363, 936), (950, 816)] {
        let page = geometry(&scene_manifest("screen-114", viewport));
        let rect = |name: &str| {
            *page
                .get(name)
                .unwrap_or_else(|| panic!("{name} is missing: {:?}", page.keys()))
        };
        let band = rect("meeting-empty-band");
        assert!(right(rect("access-nav-114")) <= left(band), "{viewport:?}");
        assert_inside(rect("scenery-art"), band, "the landscape sits in its band");
    }
}
