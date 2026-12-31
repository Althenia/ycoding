#![cfg(all(target_os = "macos", feature = "visual-fixture"))]

use std::{collections::BTreeMap, env, fs, process::Command};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scene {
    screen: u16,
    state: String,
    requested_viewport: [u16; 2],
    geometry: BTreeMap<String, [f32; 4]>,
}

impl Scene {
    fn shows(&self, id: &str) -> bool {
        self.geometry
            .get(id)
            .is_some_and(|[_, _, width, height]| *width > 0. && *height > 0.)
    }
}

fn capture(screen: u16) -> Scene {
    let test = env::current_exe().expect("test executable");
    let fixture = test
        .ancestors()
        .map(|directory| directory.join("examples/visual_scene"))
        .find(|path| path.is_file())
        .expect("build the matching visual_scene example before running this test");
    let name = format!("screen-{screen:02}");
    let output = env::temp_dir().join(format!("gpui-revamp-{}-{name}", std::process::id()));
    fs::create_dir(&output).expect("fresh scene directory");
    let run = Command::new(fixture)
        .arg("--offscreen")
        .arg(&name)
        .arg(&output)
        .arg("1363x936")
        .output();
    let manifest = fs::read(output.join(format!("{name}-1363x936.json")));
    fs::remove_dir_all(output).expect("remove test-owned scene");
    let run = run.expect("build the matching visual_scene example before running this test");
    assert!(
        run.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let scene: Scene = serde_json::from_slice(&manifest.expect("scene manifest"))
        .expect("read native scene geometry");
    assert_eq!(scene.screen, screen);
    assert_eq!(scene.state, "simulated");
    assert_eq!(scene.requested_viewport, [1363, 936]);
    scene
}

#[test]
fn conversation_artifacts_stay_in_the_side_panel() {
    let dock = capture(20);
    assert!(dock.shows("inline-artifact-viewer"));
    assert!(!dock.shows("artifact-drawer-close"));
    assert!(!dock.shows("companion-page-dock"));
    assert!(!dock.shows("session-library-rail"));
}

#[test]
fn artifact_viewer_capture_opens_the_files_page_not_conversation_artifacts() {
    let page = capture(99);
    assert!(page.shows("inline-artifact-viewer"));
    assert!(!page.shows("artifact-drawer-close"));
    assert!(
        page.shows("companion-page-dock"),
        "#99 must offer Show in side panel; #20 already opens in that panel"
    );
    assert!(page.shows("session-library-rail"));
    assert!(page.shows("session-library-rail-page-99"));
    assert!(!page.shows("workbench-inspector"));
    assert!(!page.shows("composer-dock"));
    let [left, top, width, height] = page.geometry["session-library-rail"];
    let [x, y, w, h] = page.geometry["session-library-rail-page-99"];
    assert!(x >= left && y >= top && x + w <= left + width && y + h <= top + height);
    let [dock, ..] = page.geometry["companion-page-dock"];
    assert!(left + width <= dock);
}
