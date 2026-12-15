use std::{fs, path::Path};

#[test]
fn automatic_fixtures_do_not_activate_raise_or_post_input() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut paths = vec![
        root.join("examples/appkit_smoke.rs"),
        root.join("examples/visual_scene.rs"),
        root.join("src/gpui_host/offscreen.rs"),
        root.join("src/gpui_host/visual_fixture.rs"),
    ];
    paths.extend(
        fs::read_dir(root.join("src/gpui_host/visual_fixture"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "rs")),
    );
    let mut violations = vec![];
    for path in paths {
        let source = fs::read_to_string(&path).unwrap();
        if !path.ends_with("foreground.rs") && !path.ends_with("offscreen.rs") {
            for forbidden in ["gpui_platform::application()", "show: true", "focus: true"] {
                if source.contains(forbidden) {
                    violations.push((path.file_name().unwrap().to_owned(), forbidden));
                }
            }
        }
        for forbidden in [
            ".activate(",
            ".activate_window(",
            "orderFront",
            "makeKey",
            "activateIgnoringOtherApps",
            "CGEventPost",
            "postEvent:",
            "FileDropEvent::Submit",
            "WindowOptions::default()",
        ] {
            if source.contains(forbidden) {
                violations.push((path.file_name().unwrap().to_owned(), forbidden));
            }
        }
    }
    assert!(violations.is_empty(), "unsafe launch paths: {violations:?}");
}

#[test]
fn drivers_reject_pre_isolation_binaries_before_launching_a_scene() {
    for driver in [
        include_str!("gpui_shell.rs"),
        include_str!("gpui_atelier.rs"),
    ] {
        assert_eq!(
            driver.matches("Command::new(").count(),
            driver.matches(".arg(\"--offscreen\")").count()
        );
    }
    assert!(include_str!("../examples/visual_scene.rs").contains("\"--offscreen\""));
}
