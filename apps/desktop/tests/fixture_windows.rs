use std::{fs, path::Path};

mod fixture_guard;

#[test]
fn unconfirmed_environment_cannot_resolve_a_native_scene() {
    if std::env::var("YCODING_TEST_ISOLATED_MACOS").as_deref() != Ok("1") {
        assert!(std::panic::catch_unwind(fixture_guard::scene).is_err());
    }
}

#[test]
fn native_drivers_and_examples_require_isolation_before_appkit_or_spawn() {
    for example in [
        include_str!("../examples/appkit_smoke.rs"),
        include_str!("../examples/visual_scene.rs"),
    ] {
        let body = example
            .split_once("fn main() -> Result<(), String> {")
            .unwrap()
            .1;
        assert!(body.trim_start().starts_with("fixture_guard::require()?;"));
    }
    for driver in [
        include_str!("gpui_shell.rs"),
        include_str!("gpui_atelier.rs"),
        include_str!("gpui_workspace.rs"),
        include_str!("gpui_intelligent.rs"),
        include_str!("gpui_revamp.rs"),
    ] {
        assert!(driver.contains("fixture_guard::scene()"));
        assert!(!driver.contains("examples/visual_scene"));
    }
}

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

#[test]
fn real_backend_journey_is_offscreen_only_and_keeps_foreground_exclusions() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scene_cli = fs::read_to_string(root.join("examples/visual_scene.rs")).unwrap();
    assert!(
        scene_cli.contains("\"--real-backend-journey\""),
        "examples/visual_scene.rs must wire --real-backend-journey"
    );
    assert!(
        scene_cli.contains("real_backend_journey("),
        "examples/visual_scene.rs must dispatch to visual_fixture::real_backend_journey"
    );
    let foreground_gate = scene_cli
        .split("if foreground")
        .nth(1)
        .and_then(|rest| rest.split("return Err(").next())
        .expect("foreground exclusion gate must remain intact");
    assert!(
        !foreground_gate.contains("--real-backend-journey"),
        "--real-backend-journey must never be permitted with --allow-foreground"
    );
    let runner_path = root.join("src/gpui_host/visual_fixture/real_backend.rs");
    assert!(
        runner_path.exists(),
        "real_backend.rs offscreen runner must exist"
    );
    let runner = fs::read_to_string(&runner_path).unwrap();
    assert!(
        runner.contains("offscreen::run("),
        "real_backend.rs must run exclusively through offscreen::run"
    );
    assert!(
        !runner.contains("Foreground::require"),
        "real_backend.rs must never opt into Foreground"
    );
}

#[test]
fn real_backend_journey_uses_real_application_without_fixture_data() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let runner =
        fs::read_to_string(root.join("src/gpui_host/visual_fixture/real_backend.rs")).unwrap();
    for required in [
        "DesktopApplication::start",
        "NativeBackend::new",
        "NativeClientFactory::new",
        "Selection::Shared(",
    ] {
        assert!(
            runner.contains(required),
            "real_backend.rs must use real controller path `{required}`"
        );
    }
    for forbidden in ["Fixture::new", "Scene::", "include_str!("] {
        assert!(
            !runner.contains(forbidden),
            "real_backend.rs must not use synthetic fixture source `{forbidden}`"
        );
    }
}

#[test]
fn real_backend_journey_enforces_loopback_isolation_and_honest_acceptance_label() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let runner =
        fs::read_to_string(root.join("src/gpui_host/visual_fixture/real_backend.rs")).unwrap();
    for required in [
        "is_loopback()",
        "deny_unknown_fields",
        "\"installedWindowAcceptance\": false",
        "\"visual-scene-offscreen-real-backend\"",
    ] {
        assert!(
            runner.contains(required),
            "real_backend.rs must enforce `{required}`"
        );
    }
}
