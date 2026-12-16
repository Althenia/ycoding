use crate::workbench::{
    Command, DEFAULT_WINDOW, Display, Edge, Gesture, Handle, Layout, Loaded, MIN_WINDOW, Op,
    PanelId, Placement, Point, Rect, SAVE_FAILED, Scope, Size, Store, Target, WindowState,
    Workbench, center_width, restore_window,
};

const AREA: Size = Size {
    width: 1200.,
    height: 800.,
};

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn open(layout: &mut Workbench, panel: PanelId) {
    layout.apply(Command::Panel(panel, Op::Open), AREA);
}

fn floating(bench: &mut Workbench, panel: PanelId, at: Rect) {
    open(bench, panel);
    bench.layout.panel_mut(panel).placement = Placement::Floating;
    bench.layout.panel_mut(panel).floating = at;
}

fn scope(profile: &str, workbench: &str) -> Scope {
    Scope {
        profile: profile.into(),
        workbench: workbench.into(),
    }
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ycoding-workbench-{name}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn default_layout_docks_sessions_left_and_the_inspector_right() {
    let mut bench = Workbench::default();
    assert_eq!(bench.layout.sessions.frame(AREA), None);
    open(&mut bench, PanelId::Sessions);
    open(&mut bench, PanelId::Companion);
    let sessions = bench.layout.sessions.frame(AREA).unwrap();
    let companion = bench.layout.companion.frame(AREA).unwrap();
    assert_eq!(sessions.rect, rect(0., 0., 248., 800.));
    assert_eq!(sessions.dock, Some(Edge::Left));
    assert!(!sessions.overlay);
    assert_eq!(companion.rect, rect(880., 0., 320., 800.));
    assert_eq!(companion.dock, Some(Edge::Right));
}

#[test]
fn center_width_subtracts_only_side_docked_panels_that_take_space() {
    let mut bench = Workbench::default();
    open(&mut bench, PanelId::Sessions);
    open(&mut bench, PanelId::Companion);
    assert_eq!(center_width(AREA.width, &bench.layout.frames(AREA)), 632.);
    floating(&mut bench, PanelId::Companion, rect(400., 100., 360., 420.));
    assert_eq!(center_width(AREA.width, &bench.layout.frames(AREA)), 952.);
    bench.layout.companion.placement = Placement::Docked { edge: Edge::Bottom };
    bench.layout.sessions.open = false;
    assert_eq!(center_width(AREA.width, &bench.layout.frames(AREA)), 1200.);
}

#[test]
fn dragging_a_header_previews_each_dock_edge_and_docks_on_release() {
    for (pointer, edge, expected) in [
        (
            Point { x: 1190., y: 300. },
            Edge::Right,
            rect(952., 0., 248., 800.),
        ),
        (
            Point { x: 600., y: 790. },
            Edge::Bottom,
            rect(0., 560., 1200., 240.),
        ),
        (
            Point { x: 10., y: 300. },
            Edge::Left,
            rect(0., 0., 248., 800.),
        ),
    ] {
        let mut bench = Workbench::default();
        open(&mut bench, PanelId::Sessions);
        bench.begin_move(PanelId::Sessions, Point { x: 40., y: 12. }, AREA);
        bench.drag_to(Point { x: 500., y: 300. });
        assert!(matches!(
            bench.preview(AREA),
            Some((_, Target::Float(_), _))
        ));
        bench.drag_to(pointer);
        let (panel, target, shown) = bench.preview(AREA).unwrap();
        assert_eq!(panel, PanelId::Sessions);
        assert_eq!(target, Target::Dock(edge));
        assert_eq!(shown, expected, "drop target for {edge:?}");
        assert_eq!(bench.finish(AREA), Some(PanelId::Sessions));
        assert_eq!(bench.layout.sessions.placement, Placement::Docked { edge });
        assert_eq!(bench.layout.sessions.frame(AREA).unwrap().rect, expected);
        assert!(bench.gesture().is_none());
    }
}

#[test]
fn dragging_into_the_middle_floats_the_panel_at_the_pointer() {
    let mut bench = Workbench::default();
    open(&mut bench, PanelId::Companion);
    bench.begin_move(PanelId::Companion, Point { x: 900., y: 10. }, AREA);
    bench.drag_to(Point { x: 420., y: 210. });
    assert_eq!(bench.finish(AREA), Some(PanelId::Companion));
    let frame = bench.layout.companion.frame(AREA).unwrap();
    assert_eq!(bench.layout.companion.placement, Placement::Floating);
    assert_eq!(frame.rect, rect(400., 200., 360., 520.));
    assert!(frame.overlay);
}

#[test]
fn escape_cancels_a_pointer_or_keyboard_gesture_without_changing_layout() {
    let mut bench = Workbench::default();
    open(&mut bench, PanelId::Sessions);
    let before = bench.layout.clone();
    bench.begin_move(PanelId::Sessions, Point { x: 40., y: 12. }, AREA);
    bench.drag_to(Point { x: 1190., y: 400. });
    bench.cancel();
    assert_eq!(bench.layout, before);
    assert_eq!(bench.finish(AREA), None);
    bench.apply(Command::Panel(PanelId::Sessions, Op::Resize), AREA);
    bench.nudge(4, 0);
    bench.cancel();
    assert_eq!(bench.layout, before);
}

#[test]
fn floating_panels_resize_from_every_edge_and_corner_both_ways() {
    let start = rect(300., 200., 400., 300.);
    for (handle, delta, grown) in [
        (Handle::Left, (-50., 0.), rect(250., 200., 450., 300.)),
        (Handle::Right, (50., 0.), rect(300., 200., 450., 300.)),
        (Handle::Top, (0., -40.), rect(300., 160., 400., 340.)),
        (Handle::Bottom, (0., 40.), rect(300., 200., 400., 340.)),
        (Handle::TopLeft, (-50., -40.), rect(250., 160., 450., 340.)),
        (Handle::TopRight, (50., -40.), rect(300., 160., 450., 340.)),
        (
            Handle::BottomLeft,
            (-50., 40.),
            rect(250., 200., 450., 340.),
        ),
        (
            Handle::BottomRight,
            (50., 40.),
            rect(300., 200., 450., 340.),
        ),
    ] {
        for (sign, expected) in [(1., grown), (-1., shrunk(start, grown))] {
            let mut bench = Workbench::default();
            floating(&mut bench, PanelId::Companion, start);
            let origin = Point { x: 500., y: 350. };
            bench.begin_resize(PanelId::Companion, handle, origin, AREA);
            bench.drag_to(Point {
                x: origin.x + sign * delta.0,
                y: origin.y + sign * delta.1,
            });
            bench.finish(AREA);
            assert_eq!(
                bench.layout.companion.frame(AREA).unwrap().rect,
                expected,
                "{handle:?} sign {sign}"
            );
        }
    }
}

fn shrunk(start: Rect, grown: Rect) -> Rect {
    rect(
        start.x - (grown.x - start.x),
        start.y - (grown.y - start.y),
        start.width - (grown.width - start.width),
        start.height - (grown.height - start.height),
    )
}

#[test]
fn floating_resize_stops_at_the_minimum_and_the_workbench_edge() {
    let mut bench = Workbench::default();
    floating(&mut bench, PanelId::Sessions, rect(300., 200., 400., 300.));
    bench.begin_resize(
        PanelId::Sessions,
        Handle::Right,
        Point { x: 700., y: 300. },
        AREA,
    );
    bench.drag_to(Point { x: 100., y: 300. });
    bench.finish(AREA);
    assert_eq!(
        bench.layout.sessions.frame(AREA).unwrap().rect,
        rect(300., 200., 200., 300.)
    );
    bench.begin_resize(
        PanelId::Sessions,
        Handle::BottomRight,
        Point { x: 500., y: 500. },
        AREA,
    );
    bench.drag_to(Point { x: 5000., y: 5000. });
    bench.finish(AREA);
    assert_eq!(
        bench.layout.sessions.frame(AREA).unwrap().rect,
        rect(300., 200., 900., 600.)
    );
}

#[test]
fn docked_dividers_resize_both_ways_and_keep_the_center_reachable() {
    let mut bench = Workbench::default();
    open(&mut bench, PanelId::Companion);
    bench.begin_resize(
        PanelId::Companion,
        Handle::Divider,
        Point { x: 880., y: 400. },
        AREA,
    );
    bench.drag_to(Point { x: 780., y: 400. });
    bench.finish(AREA);
    assert_eq!(bench.layout.companion.dock.right, 420.);
    bench.begin_resize(
        PanelId::Companion,
        Handle::Divider,
        Point { x: 780., y: 400. },
        AREA,
    );
    bench.drag_to(Point { x: 1000., y: 400. });
    bench.finish(AREA);
    assert_eq!(bench.layout.companion.dock.right, 200.);
    bench.begin_resize(
        PanelId::Companion,
        Handle::Divider,
        Point { x: 1000., y: 400. },
        AREA,
    );
    bench.drag_to(Point { x: 0., y: 400. });
    bench.finish(AREA);
    assert_eq!(
        bench.layout.companion.frame(AREA).unwrap().rect.width,
        1020.
    );
    let small = Size {
        width: 640.,
        height: 420.,
    };
    let frame = bench.layout.companion.frame(small).unwrap();
    assert_eq!(frame.rect, rect(180., 0., 460., 420.));
    assert!(!frame.overlay);
    let tiny = Size {
        width: 360.,
        height: 300.,
    };
    let frame = bench.layout.companion.frame(tiny).unwrap();
    assert_eq!(frame.rect, rect(160., 0., 200., 300.));
    assert!(frame.overlay, "too narrow to keep both: the panel overlays");
    assert_eq!(
        bench.layout.companion.dock.right, 1020.,
        "saved size is kept"
    );
}

#[test]
fn collapse_expand_restore_close_and_reopen_keep_the_saved_rectangles() {
    let mut bench = Workbench::default();
    floating(&mut bench, PanelId::Companion, rect(100., 80., 400., 300.));
    bench.apply(Command::Panel(PanelId::Companion, Op::Collapse), AREA);
    let collapsed = bench.layout.companion.frame(AREA).unwrap();
    assert!(collapsed.collapsed);
    assert_eq!(collapsed.rect, rect(100., 80., 400., 40.));
    bench.apply(Command::Panel(PanelId::Companion, Op::Expand), AREA);
    let expanded = bench.layout.companion.frame(AREA).unwrap();
    assert!(expanded.expanded && !expanded.collapsed);
    assert_eq!(expanded.rect, rect(0., 0., 1200., 800.));
    assert_eq!(
        bench.layout.companion.restore,
        Some(rect(100., 80., 400., 300.))
    );
    bench.apply(Command::Panel(PanelId::Companion, Op::Restore), AREA);
    assert_eq!(
        bench.layout.companion.frame(AREA).unwrap().rect,
        rect(100., 80., 400., 300.)
    );
    assert_eq!(bench.layout.companion.restore, None);
    bench.apply(Command::Panel(PanelId::Companion, Op::Close), AREA);
    assert_eq!(bench.layout.companion.frame(AREA), None);
    bench.apply(Command::Panel(PanelId::Companion, Op::Open), AREA);
    assert_eq!(
        bench.layout.companion.frame(AREA).unwrap().rect,
        rect(100., 80., 400., 300.)
    );
    bench.apply(Command::Panel(PanelId::Sessions, Op::Open), AREA);
    bench.apply(Command::Panel(PanelId::Sessions, Op::Collapse), AREA);
    assert_eq!(
        bench.layout.sessions.frame(AREA).unwrap().rect,
        rect(0., 0., 40., 800.)
    );
}

#[test]
fn keyboard_commands_dock_float_move_and_resize() {
    let mut bench = Workbench::default();
    open(&mut bench, PanelId::Sessions);
    assert!(bench.apply(
        Command::Panel(PanelId::Sessions, Op::Dock(Edge::Bottom)),
        AREA
    ));
    assert_eq!(
        bench.layout.sessions.frame(AREA).unwrap().rect,
        rect(0., 560., 1200., 240.)
    );
    assert!(bench.apply(Command::Panel(PanelId::Sessions, Op::Float), AREA));
    let start = bench.layout.sessions.frame(AREA).unwrap().rect;
    assert_eq!(bench.layout.sessions.placement, Placement::Floating);
    assert!(!bench.apply(Command::Panel(PanelId::Sessions, Op::Move), AREA));
    assert!(matches!(bench.gesture(), Some(Gesture::Move { .. })));
    bench.nudge(2, 1);
    assert!(bench.keyboard());
    assert_eq!(bench.finish(AREA), Some(PanelId::Sessions));
    assert_eq!(
        bench.layout.sessions.frame(AREA).unwrap().rect,
        rect(start.x + 32., start.y + 16., start.width, start.height)
    );
    bench.apply(Command::Panel(PanelId::Sessions, Op::Resize), AREA);
    bench.nudge(-1, 3);
    bench.finish(AREA);
    assert_eq!(
        bench.layout.sessions.frame(AREA).unwrap().rect,
        rect(
            start.x + 32.,
            start.y + 16.,
            start.width - 16.,
            start.height + 48.
        )
    );
    bench.apply(
        Command::Panel(PanelId::Sessions, Op::Dock(Edge::Right)),
        AREA,
    );
    bench.apply(Command::Panel(PanelId::Sessions, Op::Resize), AREA);
    bench.nudge(-2, 0);
    bench.finish(AREA);
    assert_eq!(bench.layout.sessions.dock.right, 280.);
}

#[test]
fn reset_restores_default_geometry_for_the_active_workbench_only() {
    let dir = temp_dir("reset");
    let path = dir.join("workbench.json");
    let (mut store, _) = Store::open(path.clone());
    let mut bench = Workbench::default();
    floating(&mut bench, PanelId::Sessions, rect(10., 10., 300., 300.));
    bench.layout.companion.tab = Some("changes".into());
    bench.apply(Command::Panel(PanelId::Companion, Op::Expand), AREA);
    store
        .save_layout(&scope("own", "main"), &bench.layout)
        .unwrap();
    store
        .save_layout(&scope("own", "meeting"), &bench.layout)
        .unwrap();
    assert!(bench.apply(Command::Reset, AREA));
    let mut expected = Layout::default();
    expected.sessions.open = true;
    expected.companion.open = true;
    expected.companion.tab = Some("changes".into());
    assert_eq!(bench.layout, expected);
    store
        .save_layout(&scope("own", "main"), &bench.layout)
        .unwrap();
    let (store, _) = Store::open(path);
    assert_eq!(store.layout(&scope("own", "main")), Some(expected));
    assert!(store.layout(&scope("own", "meeting")).is_some());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn layout_survives_relaunch_per_profile_and_workbench() {
    let dir = temp_dir("relaunch");
    let path = dir.join("workbench.json");
    let (mut store, loaded) = Store::open(path.clone());
    assert_eq!(loaded, Loaded::Fresh);
    let mut bench = Workbench::default();
    floating(
        &mut bench,
        PanelId::Companion,
        rect(120.5, 64.25, 410., 333.),
    );
    bench.layout.companion.tab = Some("changes".into());
    bench.layout.companion.dock.bottom = 310.;
    bench.apply(Command::Panel(PanelId::Companion, Op::Expand), AREA);
    open(&mut bench, PanelId::Sessions);
    bench.apply(
        Command::Panel(PanelId::Sessions, Op::Dock(Edge::Right)),
        AREA,
    );
    store
        .save_layout(&scope("own", "main"), &bench.layout)
        .unwrap();
    let window = WindowState {
        bounds: rect(40., 30., 640., 480.),
        display: Some("display-a".into()),
        maximized: true,
    };
    store.save_window("main", &window).unwrap();
    let (store, loaded) = Store::open(path);
    assert_eq!(loaded, Loaded::Restored);
    assert_eq!(
        store.layout(&scope("own", "main")),
        Some(bench.layout.clone())
    );
    assert_eq!(
        store.layout(&scope("shared:https://a.example/", "main")),
        None
    );
    assert_eq!(store.layout(&scope("own", "meeting")), None);
    assert_eq!(store.window("main"), Some(window));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn corrupt_future_and_invalid_entries_fall_back_to_a_valid_layout() {
    let dir = temp_dir("corrupt");
    let path = dir.join("workbench.json");
    std::fs::write(&path, b"{not json").unwrap();
    let (store, loaded) = Store::open(path.clone());
    assert_eq!(loaded, Loaded::Recovered);
    assert_eq!(store.layout(&scope("own", "main")), None);
    std::fs::write(&path, br#"{"version":99,"workbenches":{}}"#).unwrap();
    assert_eq!(Store::open(path.clone()).1, Loaded::Recovered);
    std::fs::write(
        &path,
        br#"{"version":1,"workbenches":{"own|main":{"sessions":{"open":true,"placement":{"kind":"floating"},"dock":{"left":-5,"right":248,"bottom":240},"floating":{"x":0,"y":0,"width":0,"height":10}},"companion":{"open":true,"placement":{"kind":"docked","edge":"right"},"tab":"removed-tab","dock":{"left":320,"right":320,"bottom":280},"floating":{"x":24,"y":24,"width":360,"height":520}}}}}"#,
    )
    .unwrap();
    let (store, loaded) = Store::open(path);
    assert_eq!(loaded, Loaded::Restored);
    let mut layout = store.layout(&scope("own", "main")).unwrap();
    layout.sanitize(|tab| ["activity", "changes", "context"].contains(&tab));
    let defaults = Layout::default();
    assert!(layout.sessions.open);
    assert_eq!(layout.sessions.floating, defaults.sessions.floating);
    assert_eq!(layout.sessions.dock.left, defaults.sessions.dock.left);
    assert_eq!(layout.companion.tab, None);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_failed_save_keeps_the_layout_and_reports_the_loss() {
    let dir = temp_dir("failed");
    std::fs::write(dir.join("blocker"), b"file").unwrap();
    let (mut store, _) = Store::open(dir.join("blocker").join("workbench.json"));
    let mut bench = Workbench::default();
    open(&mut bench, PanelId::Sessions);
    assert_eq!(
        store.save_layout(&scope("own", "main"), &bench.layout),
        Err(SAVE_FAILED)
    );
    assert_eq!(store.layout(&scope("own", "main")), Some(bench.layout));
    assert_eq!(
        SAVE_FAILED,
        "Layout changes will be lost when this window closes."
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn migration_seeds_saved_inspector_visibility_without_a_layout_file() {
    let layout = Layout::migrated(true);
    assert!(layout.companion.open);
    assert!(!layout.sessions.open);
    assert_eq!(Layout::migrated(false), Layout::default());
}

fn display(id: &str, width: f32, height: f32) -> Display {
    Display {
        id: Some(id.into()),
        usable: rect(0., 25., width, height - 25.),
    }
}

#[test]
fn first_launch_and_invalid_saves_center_the_default_window() {
    let displays = [display("main", 1728., 1117.)];
    let placed = restore_window(None, &displays, DEFAULT_WINDOW);
    assert_eq!(placed.bounds, rect(184., 141., 1360., 860.));
    assert!(!placed.maximized);
    let invalid = WindowState {
        bounds: rect(f32::NAN, 0., 640., 480.),
        display: Some("main".into()),
        maximized: false,
    };
    assert_eq!(
        restore_window(Some(&invalid), &displays, DEFAULT_WINDOW).bounds,
        placed.bounds
    );
    assert_eq!(
        MIN_WINDOW,
        Size {
            width: 480.,
            height: 360.
        }
    );
}

#[test]
fn saved_bounds_display_and_maximized_state_restore_exactly() {
    let displays = [display("main", 1728., 1117.), display("side", 2560., 1440.)];
    let saved = WindowState {
        bounds: rect(300.5, 200., 640., 480.),
        display: Some("side".into()),
        maximized: true,
    };
    let placed = restore_window(Some(&saved), &displays, DEFAULT_WINDOW);
    assert_eq!(placed.bounds, saved.bounds);
    assert_eq!(placed.display.as_deref(), Some("side"));
    assert!(placed.maximized);
}

#[test]
fn removed_or_smaller_displays_constrain_the_window_onto_a_usable_display() {
    let saved = WindowState {
        bounds: rect(2000., 900., 1400., 900.),
        display: Some("side".into()),
        maximized: false,
    };
    let primary = [display("main", 1280., 800.)];
    let placed = restore_window(Some(&saved), &primary, DEFAULT_WINDOW);
    assert_eq!(placed.display.as_deref(), Some("main"));
    assert_eq!(placed.bounds, rect(0., 25., 1280., 775.));
    let tiny = [display("main", 400., 300.)];
    let placed = restore_window(Some(&saved), &tiny, DEFAULT_WINDOW);
    assert_eq!(placed.bounds, rect(0., 25., 400., 275.));
    let shifted = WindowState {
        bounds: rect(1000., 600., 640., 480.),
        display: Some("main".into()),
        maximized: false,
    };
    assert_eq!(
        restore_window(Some(&shifted), &primary, DEFAULT_WINDOW).bounds,
        rect(640., 320., 640., 480.)
    );
}

#[test]
fn a_header_click_without_movement_keeps_the_layout() {
    let mut bench = Workbench::default();
    open(&mut bench, PanelId::Companion);
    let before = bench.layout.clone();
    bench.begin_move(PanelId::Companion, Point { x: 1000., y: 20. }, AREA);
    bench.drag_to(Point { x: 1000., y: 20. });
    assert_eq!(bench.finish(AREA), None);
    assert_eq!(bench.layout, before);
}
