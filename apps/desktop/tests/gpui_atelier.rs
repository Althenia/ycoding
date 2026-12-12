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

fn capture(scene: &str, viewport: (u32, u32)) -> Capture {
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
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).expect("read manifest")).expect("manifest");
    let _ = fs::remove_dir_all(&output);
    let pair = |value: &serde_json::Value| {
        (
            value[0].as_f64().expect("width") as f32,
            value[1].as_f64().expect("height") as f32,
        )
    };
    let geometry = manifest["geometry"]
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
        .collect();
    Capture {
        view: manifest["atelierView"].as_str().map(str::to_owned),
        appearance: manifest["appearance"]
            .as_str()
            .expect("appearance")
            .to_owned(),
        viewport: pair(&manifest["viewport"]),
        geometry,
        pulsing: manifest["pulsingWires"].as_u64().expect("pulsingWires"),
        animating: manifest["animating"].as_u64().expect("animating"),
        glow: manifest["glow"].as_str().expect("glow").to_owned(),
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
    assert!(
        (48.0..=64.0).contains(&header[3]),
        "one slim top bar row: {header:?}"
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
    for item in ["composer-agent", "commands"] {
        assert_inside(scene.rect(item), footer, item);
    }
}

#[test]
fn wide_canvas_staggers_the_real_sheets_and_docks_pager_map_and_zoom() {
    let scene = capture("atelier-canvas", (1440, 900));
    assert_eq!(scene.view.as_deref(), Some("Board"));
    assert_eq!(scene.appearance, "dark");
    assert_top_bar(&scene);
    let header = scene.rect("main-header");
    assert_view_tabs(&scene);

    let (prompt_unit, prompt) = scene.sheet("prompt");
    let (agent_unit, agent) = scene.sheet("agent");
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
        top(artifacts_lane) + 8. <= top(agents_lane)
            && top(agents_lane) + 8. <= top(prompt_lane)
            && top(prompt_lane) + 8. <= top(gate_lane),
        "lanes step down from Artifacts through Agents and Prompt to Gate: {lanes:?}"
    );
    for (sheet, lane) in [
        (prompt, prompt_lane),
        (agent, agents_lane),
        (gate, gate_lane),
    ] {
        assert!(
            (top(sheet) - top(lane)).abs() <= 0.5 && (left(sheet) - left(lane)).abs() <= 0.5,
            "a lane starts with its first sheet: {sheet:?} in {lane:?}"
        );
    }
    for sheet in lanes.iter().chain([&prompt, &agent, &gate]) {
        assert!(
            top(*sheet) >= bottom(header) && right(*sheet) <= scene.viewport.0,
            "sheets sit on the desk below the toolbar: {sheet:?}"
        );
    }

    let pager = scene.rect("atelier-pager");
    assert!(
        top(pager) >= bottom(header) && pager[2] >= 120. && pager[3] >= 24.,
        "pager sits under the toolbar and is a real control: {pager:?}"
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
        top(minimap) > bottom(pager) && top(minimap) > bottom(header),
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
        "atelier-pager",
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
    assert!(medium.has("atelier-pager"));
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
    assert!(smallest.has("atelier-pager"));
    assert!(!smallest.has("atelier-minimap") && !smallest.has("atelier-zoom"));
    assert!(
        (top(smallest.rect("Prompt")) - top(smallest.rect("Agents"))).abs() <= 1.,
        "the smallest window still pairs lanes"
    );
}

#[test]
fn a_wide_but_short_window_keeps_the_stagger_and_drops_the_map() {
    let scene = capture("atelier-canvas", (1440, 620));
    assert!(scene.has("atelier-pager"));
    assert!(
        !scene.has("atelier-minimap") && !scene.has("atelier-zoom"),
        "the map needs 640pt of height"
    );
    assert!(top(scene.rect("Artifacts")) < top(scene.rect("Gate")));
}

#[test]
fn default_view_follows_the_window_width() {
    assert_eq!(
        capture("atelier-default", (1440, 900)).view.as_deref(),
        Some("Board")
    );
    let compact = capture("atelier-default", (1100, 800));
    assert_eq!(compact.view.as_deref(), Some("Focus"));
    assert!(
        !compact.has("atelier-pager") && !compact.has("atelier-minimap"),
        "Focus Sheet has no canvas controls"
    );
}

#[test]
fn focus_and_timeline_replace_the_canvas_controls_with_their_own_surfaces() {
    let focus = capture("atelier-focus", (1440, 900));
    assert_eq!(focus.view.as_deref(), Some("Focus"));
    assert_top_bar(&focus);
    assert_view_tabs(&focus);
    for absent in [
        "atelier-pager",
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
    let strip = timeline.rect("atelier-timeline");
    let graph = timeline.rect("atelier-timeline-graph");
    assert!(
        top(graph) >= bottom(strip) && graph[2] <= 840.,
        "the chronology sits under the river"
    );

    assert!(
        top(strip) >= bottom(timeline.rect("main-header")) && strip[2] > 0. && strip[3] > 0.,
        "the resident-prompt strip sits under the toolbar: {strip:?}"
    );
    for absent in [
        "atelier-pager",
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
    assert!(timeline.has("atelier-timeline"));
    for absent in ["atelier-minimap", "atelier-desk", "session-switcher"] {
        assert!(
            !timeline.has(absent),
            "{absent} is not built while Timeline is active"
        );
    }

    let switcher = capture("atelier-switcher", (1440, 900));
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
fn pending_wires_fan_out_from_the_raiser_to_each_gate_and_gates_fit_above_the_composer() {
    let scene = capture("atelier-gates", (1280, 840));
    let desk = scene.rect("atelier-desk");
    let sheet = |name: &str| scene.rect(&format!("atelier-sheet-{name}"));
    assert_eq!(
        scene.wires.len(),
        3,
        "one pending wire per gate: {:?}",
        scene.wires.keys()
    );
    let mut ends = Vec::new();
    let mut origins: BTreeMap<String, [f32; 2]> = BTreeMap::new();
    for (wire, points) in &scene.wires {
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
fn the_desk_extends_behind_the_floating_composer_to_the_window_bottom() {
    let gates = capture("atelier-gates", (1280, 840));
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
        .filter(|(name, _)| name.starts_with("atelier-sheet-"))
        .find(|(_, rect)| top(**rect) < top(composer) - 6. && bottom(**rect) > top(composer) + 24.)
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
        (bottom(stack) - top(timeline.rect("status-footer"))).abs() <= 1.
            && bottom(stack) > top(timeline.rect("composer-dock")),
        "the Timeline scrolls under the composer: {stack:?}"
    );
    let focus = capture("atelier-focus", (1280, 840));
    assert!(
        bottom(focus.rect("transcript-scroll")) > top(focus.rect("composer-dock")),
        "Focus Sheet scrolls under the composer"
    );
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
        2,
        "one fork per subagent lane: {:?}",
        scene.wires.keys()
    );
    assert_eq!(merges.len(), 1, "only the finished lane merges back");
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
    assert!(home.paint_order.iter().any(|name| name == "living-canvas"));
    assert_eq!(home.animating, 0, "animations off draw one composed still");
    let playing = capture("atelier-home-v2-motion", (1280, 840));
    assert!(
        playing.animating >= 1,
        "the living canvas animates: {}",
        playing.animating
    );
    for inactive in ["atelier-settings-motion", "atelier-canvas"] {
        let away = capture(inactive, (1280, 840));
        assert!(
            !away.paint_order.iter().any(|name| name == "living-canvas")
                && !away.has("living-canvas"),
            "{inactive} builds no living canvas"
        );
    }
}

#[test]
fn the_living_canvas_sits_beside_the_hero_on_wide_windows_and_behind_it_on_narrow_ones() {
    let wide = capture("atelier-home-v2", (1440, 900));
    let (living, composer) = (wide.rect("living-canvas"), wide.rect("composer-dock"));
    assert!(
        left(living) >= right(composer),
        "{living:?} clears the composer {composer:?}"
    );
    assert!(right(living) <= wide.viewport.0 + 1. && bottom(living) <= wide.viewport.1 + 1.);
    let narrow = capture("atelier-home-v2", (1000, 700));
    let (living, stage) = (narrow.rect("living-canvas"), narrow.rect("landing"));
    assert!(
        left(living) <= left(stage) && right(living) >= right(stage),
        "a backdrop behind the hero"
    );
    assert!(narrow.has("composer-dock"));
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
        let (outcome, all) = (
            scene.rect("atelier-details-outcome"),
            scene.rect("atelier-details-all"),
        );
        assert!(
            right(outcome) <= left(all) + 0.5,
            "the details toggle keeps its segments apart at {viewport:?}"
        );
        assert!(
            top(outcome) >= bottom(header)
                || items
                    .iter()
                    .all(|(_, rect)| right(*rect) <= left(outcome) || left(*rect) >= right(all)),
            "All details never collides with the toolbar at {viewport:?}"
        );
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
        (616.0..=622.0).contains(&sheet[2]),
        "about 620pt wide: {sheet:?}"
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
        "the ring and the Working shimmer request frames while running: {}",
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
    }
    let focus = capture("atelier-focus", (1280, 840));
    let footer = focus.rect("status-footer");
    for item in [
        "composer-model",
        "companion-context",
        "companion-context-values",
    ] {
        assert_inside(focus.rect(item), footer, item);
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
            assert!(!capture.has(tab), "{scene} has no {tab}");
        }
    }
}
