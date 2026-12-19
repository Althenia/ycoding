use super::*;
use crate::workbench::{Command, Edge, Layout, Op, PanelId, Placement};
use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
use serde_json::{Value, json};

type Rect = [f32; 4];
const EDGE: f32 = 4.;
type Step = Box<dyn FnMut(&mut Desktop, &mut Window, &mut Context<Root>) -> Result<(), String>>;

struct Journal {
    output: PathBuf,
    results: serde_json::Map<String, Value>,
    marks: BTreeMap<&'static str, Rect>,
    layout: Option<Layout>,
}

fn probe(name: &str) -> Result<Rect, String> {
    GEOMETRY
        .with(|geometry| geometry.borrow().as_ref()?.get(name).copied())
        .ok_or_else(|| format!("{name} is not visible"))
}

fn absent(name: &str) -> Result<(), String> {
    probe(name).map_or(Ok(()), |_| Err(format!("{name} is still visible")))
}

fn near(label: &str, actual: Rect, expected: Rect) -> Result<(), String> {
    within(label, actual, expected, 1.)
}

fn within(label: &str, actual: Rect, expected: Rect, tolerance: f32) -> Result<(), String> {
    if actual
        .iter()
        .zip(expected)
        .all(|(actual, expected)| (actual - expected).abs() <= tolerance)
    {
        Ok(())
    } else {
        Err(format!("{label}: {actual:?} differs from {expected:?}"))
    }
}

fn point(x: f32, y: f32) -> gpui::Point<gpui::Pixels> {
    gpui::point(px(x), px(y))
}

fn middle(rect: Rect) -> (f32, f32) {
    (rect[0] + rect[2] / 2., rect[1] + rect[3] / 2.)
}

thread_local! {
    static POINTER: RefCell<Vec<PlatformInput>> = const { RefCell::new(Vec::new()) };
}

fn queue(event: PlatformInput) {
    POINTER.with(|pending| pending.borrow_mut().push(event));
}

fn press((x, y): (f32, f32)) {
    queue(PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: point(x, y),
        click_count: 1,
        ..Default::default()
    }));
}

fn drag((x, y): (f32, f32)) {
    queue(PlatformInput::MouseMove(MouseMoveEvent {
        position: point(x, y),
        pressed_button: Some(MouseButton::Left),
        ..Default::default()
    }));
}

fn release((x, y): (f32, f32)) {
    queue(PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: point(x, y),
        click_count: 1,
        ..Default::default()
    }));
}

fn command(desktop: &mut Desktop, window: &mut Window, cx: &mut Context<Root>, command: Command) {
    desktop.handle(Action::Workbench(command), window, cx);
}

fn key(desktop: &mut Desktop, window: &mut Window, cx: &mut Context<Root>, key: &str) {
    desktop.handle(Action::WorkbenchKey(key.into()), window, cx);
}

fn window_rect(window: &Window) -> Rect {
    let bounds = super::super::workbench::content_rect(window);
    [bounds.x, bounds.y, bounds.width, bounds.height]
}

impl Journal {
    fn capture(&mut self, name: &str, window: &Window) -> Result<(), String> {
        let image = window
            .render_to_image()
            .map_err(|error| error.to_string())?;
        let viewport = window.viewport_size();
        let stem = self.output.join(format!(
            "workbench-{name}-{}x{}",
            f32::from(viewport.width),
            f32::from(viewport.height)
        ));
        image
            .save(stem.with_extension("png"))
            .map_err(|error| error.to_string())?;
        let manifest = json!({
            "scene": name,
            "capture": "metal-content",
            "synthetic": true,
            "viewport": [f32::from(viewport.width), f32::from(viewport.height)],
            "window": window_rect(window),
            "backingScale": window.scale_factor(),
            "geometry": GEOMETRY.with(|geometry| geometry.borrow().clone()),
        });
        fs::write(stem.with_extension("json"), manifest.to_string())
            .map_err(|error| error.to_string())
    }

    fn pass(&mut self, name: &str, detail: Value) {
        self.results.insert(name.into(), detail);
    }
}

fn arrange_steps(journal: Rc<RefCell<Journal>>) -> Vec<Step> {
    let j = journal;
    let mut steps: Vec<Step> = Vec::new();
    steps.push(Box::new(|desktop, window, cx| {
        command(
            desktop,
            window,
            cx,
            Command::Panel(PanelId::Sessions, Op::Open),
        );
        command(
            desktop,
            window,
            cx,
            Command::Panel(PanelId::Companion, Op::Open),
        );
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |_, window, _| {
        let area = probe("workbench-area")?;
        let sessions = probe("workbench-sessions")?;
        let inspector = probe("workbench-inspector")?;
        let composer = probe("composer-dock")?;
        if (sessions[0] - area[0]).abs() > EDGE || (inspector[0] + inspector[2] - area[0] - area[2]).abs() > EDGE {
            return Err(format!("default docks: sessions {sessions:?}, inspector {inspector:?}, area {area:?}"));
        }
        if composer[2] <= 0. || composer[0] < area[0] - 1. || composer[0] + composer[2] > area[0] + area[2] + 1. {
            return Err(format!("composer {composer:?} is not reachable in {area:?}"));
        }
        let mut journal = journal.borrow_mut();
        journal.pass("defaultDocks", json!({"area": area, "sessions": sessions, "inspector": inspector, "composer": composer}));
        journal.capture("docked", window)
    }));
    let journal = j.clone();
    steps.push(Box::new(move |_, _, _| {
        let header = probe("workbench-sessions-header")?;
        journal.borrow_mut().marks.insert("sessionsHeader", header);
        press(middle(header));
        Ok(())
    }));
    steps.push(Box::new(|_, _, _| {
        let area = probe("workbench-area")?;
        drag((area[0] + area[2] / 2., area[1] + area[3] - 8.));
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |desktop, window, _| {
        let area = probe("workbench-area")?;
        let preview = probe("workbench-drop-preview")?;
        if (preview[1] + preview[3] - area[1] - area[3]).abs() > EDGE
            || (preview[2] - area[2]).abs() > EDGE
        {
            return Err(format!("bottom drop target {preview:?} in {area:?}"));
        }
        if desktop.workbench.state.layout.sessions.placement
            != (Placement::Docked { edge: Edge::Left })
        {
            return Err("layout changed before release".into());
        }
        let mut journal = journal.borrow_mut();
        journal.pass("dropPreviewBeforeRelease", json!({"preview": preview}));
        journal.capture("drop-preview", window)?;
        release((area[0] + area[2] / 2., area[1] + area[3] - 8.));
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |desktop, _, _| {
        let area = probe("workbench-area")?;
        let sessions = probe("workbench-sessions")?;
        if desktop.workbench.state.layout.sessions.placement
            != (Placement::Docked { edge: Edge::Bottom })
            || (sessions[1] + sessions[3] - area[1] - area[3]).abs() > EDGE
            || (sessions[2] - area[2]).abs() > EDGE
        {
            return Err(format!("sessions did not dock bottom: {sessions:?}"));
        }
        journal
            .borrow_mut()
            .pass("pointerDockBottom", json!({"sessions": sessions}));
        press(middle(probe("workbench-inspector-header")?));
        Ok(())
    }));
    steps.push(Box::new(|_, _, _| {
        let area = probe("workbench-area")?;
        drag(middle(area));
        Ok(())
    }));
    steps.push(Box::new(|_, _, _| {
        release(middle(probe("workbench-area")?));
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |desktop, _, _| {
        let inspector = probe("workbench-inspector")?;
        if desktop.workbench.state.layout.companion.placement != Placement::Floating {
            return Err("inspector did not float".into());
        }
        let mut journal = journal.borrow_mut();
        journal.marks.insert("floating", inspector);
        journal.pass("pointerFloat", json!({"inspector": inspector}));
        press((
            inspector[0] + inspector[2] - 3.,
            inspector[1] + inspector[3] - 3.,
        ));
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |_, _, _| {
        let start = journal.borrow().marks["floating"];
        drag((start[0] + start[2] - 43., start[1] + start[3] - 33.));
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |_, _, _| {
        let start = journal.borrow().marks["floating"];
        release((start[0] + start[2] - 43., start[1] + start[3] - 33.));
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |_, _, _| {
        let start = journal.borrow().marks["floating"];
        let inspector = probe("workbench-inspector")?;
        near(
            "bottom-right corner shrink",
            inspector,
            [start[0], start[1], start[2] - 40., start[3] - 30.],
        )?;
        journal.borrow_mut().marks.insert("shrunk", inspector);
        press((inspector[0] + 3., inspector[1] + inspector[3] / 2.));
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |_, _, _| {
        let start = journal.borrow().marks["shrunk"];
        drag((start[0] - 17., start[1] + start[3] / 2.));
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |_, _, _| {
        let start = journal.borrow().marks["shrunk"];
        release((start[0] - 17., start[1] + start[3] / 2.));
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |desktop, _, _| {
        let start = journal.borrow().marks["shrunk"];
        let area = probe("workbench-area")?;
        let grow = 20f32.min(start[0] - area[0]);
        let inspector = probe("workbench-inspector")?;
        near(
            "left edge grow",
            inspector,
            [start[0] - grow, start[1], start[2] + grow, start[3]],
        )?;
        let mut journal = journal.borrow_mut();
        journal.pass(
            "pointerResize",
            json!({"shrunk": start, "grown": inspector}),
        );
        journal.layout = Some(desktop.workbench.state.layout.clone());
        press(middle(probe("workbench-inspector-header")?));
        Ok(())
    }));
    steps.push(Box::new(|_, _, _| {
        let header = probe("workbench-inspector-header")?;
        drag((header[0] + 60., header[1] + 50.));
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        probe("workbench-drop-preview")?;
        key(desktop, window, cx, "Escape");
        if Some(&desktop.workbench.state.layout) != journal.borrow().layout.as_ref() {
            return Err("Escape changed the layout".into());
        }
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        absent("workbench-drop-preview")?;
        release(middle(probe("workbench-area")?));
        if Some(&desktop.workbench.state.layout) != journal.borrow().layout.as_ref() {
            return Err("release after Escape changed the layout".into());
        }
        journal.borrow_mut().pass("escapeCancels", json!(true));
        let inspector = probe("workbench-inspector")?;
        journal
            .borrow_mut()
            .marks
            .insert("beforeKeyboard", inspector);
        command(
            desktop,
            window,
            cx,
            Command::Panel(PanelId::Companion, Op::Move),
        );
        key(desktop, window, cx, "ArrowLeft");
        key(desktop, window, cx, "ArrowLeft");
        key(desktop, window, cx, "Enter");
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        let start = journal.borrow().marks["beforeKeyboard"];
        let area = probe("workbench-area")?;
        let inspector = probe("workbench-inspector")?;
        let x = (start[0] - 32.).max(area[0]);
        near(
            "keyboard move",
            inspector,
            [x, start[1], start[2], start[3]],
        )?;
        let sessions = probe("workbench-sessions")?;
        journal.borrow_mut().marks.insert("beforeDivider", sessions);
        command(
            desktop,
            window,
            cx,
            Command::Panel(PanelId::Sessions, Op::Resize),
        );
        key(desktop, window, cx, "ArrowUp");
        key(desktop, window, cx, "Enter");
        journal
            .borrow_mut()
            .pass("keyboardMove", json!({"inspector": inspector}));
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        let start = journal.borrow().marks["beforeDivider"];
        let area = probe("workbench-area")?;
        let sessions = probe("workbench-sessions")?;
        let height = (start[3] + 16.)
            .min(area[3] - crate::workbench::MIN_CENTER.height)
            .max(crate::workbench::MIN_DOCK);
        within(
            "keyboard divider resize",
            sessions,
            [start[0], area[1] + area[3] - height, start[2], height],
            EDGE,
        )?;
        journal
            .borrow_mut()
            .pass("keyboardResize", json!({"sessions": sessions}));
        command(
            desktop,
            window,
            cx,
            Command::Panel(PanelId::Sessions, Op::Collapse),
        );
        command(
            desktop,
            window,
            cx,
            Command::Panel(PanelId::Companion, Op::Expand),
        );
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        let area = probe("workbench-area")?;
        within(
            "expanded inspector",
            probe("workbench-inspector")?,
            area,
            EDGE,
        )?;
        let sessions = probe("workbench-sessions")?;
        if (sessions[3] - crate::workbench::HEADER).abs() > EDGE {
            return Err(format!("collapsed sessions {sessions:?}"));
        }
        let mut journal = journal.borrow_mut();
        journal.capture("expanded", window)?;
        journal.pass("collapseExpand", json!({"sessions": sessions}));
        drop(journal);
        command(
            desktop,
            window,
            cx,
            Command::Panel(PanelId::Companion, Op::Restore),
        );
        Ok(())
    }));
    let journal = j.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        let restored = probe("workbench-inspector")?;
        journal.borrow_mut().marks.insert("restored", restored);
        command(
            desktop,
            window,
            cx,
            Command::Panel(PanelId::Companion, Op::Close),
        );
        Ok(())
    }));
    steps.push(Box::new(|desktop, window, cx| {
        absent("workbench-inspector")?;
        command(
            desktop,
            window,
            cx,
            Command::Panel(PanelId::Companion, Op::Open),
        );
        Ok(())
    }));
    let journal = j;
    steps.push(Box::new(move |desktop, window, cx| {
        let restored = journal.borrow().marks["restored"];
        let reopened = probe("workbench-inspector")?;
        near("close and reopen", reopened, restored)?;
        desktop.save_window_state(window, cx);
        let mut journal = journal.borrow_mut();
        journal.pass("restoreCloseReopen", json!({"inspector": reopened}));
        journal.capture("arranged", window)?;
        let arranged = json!({
            "layout": serde_json::to_value(&desktop.workbench.state.layout).map_err(|error| error.to_string())?,
            "sessions": probe("workbench-sessions")?,
            "inspector": reopened,
            "window": window_rect(window),
            "viewport": [f32::from(window.viewport_size().width), f32::from(window.viewport_size().height)],
        });
        fs::write(journal.output.join("arranged.json"), arranged.to_string()).map_err(|error| error.to_string())
    }));
    steps
}

fn parking_steps(journal: Rc<RefCell<Journal>>) -> Vec<Step> {
    use super::super::evidence::Action as Evidence;
    use crate::atelier::View;
    const KEY: &str = "shell:msg_candidate:call_after";
    const ZOOM: u8 = 115;
    #[derive(Clone, Copy)]
    struct Parked {
        collapsed: f32,
        expanded: f32,
        timeline: f32,
        initial: gpui::Point<gpui::Pixels>,
        offset: gpui::Point<gpui::Pixels>,
    }
    let parked = Rc::new(std::cell::Cell::new(Parked {
        collapsed: 0.,
        expanded: 0.,
        timeline: 0.,
        initial: point(0., 0.),
        offset: point(0., 0.),
    }));
    let mut steps: Vec<Step> = Vec::new();
    let record = parked.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        if desktop.atelier_view != View::Canvas {
            return Err("the parking journey must start on the Board".into());
        }
        let initial = desktop.atelier_scroll.offset();
        if desktop.atelier_scroll.max_offset().y <= px(0.) || initial.y >= px(0.) {
            return Err(format!(
                "the Board has no scroll range to park: offset {initial:?}"
            ));
        }
        record.set(Parked {
            initial,
            ..record.get()
        });
        desktop.handle(Action::AtelierZoom(ZOOM), window, cx);
        queue(PlatformInput::Scroll(gpui::ScrollEvent {
            position: {
                let (x, y) = middle(probe("atelier-desk")?);
                point(x, y)
            },
            delta: gpui::ScrollDelta::Pixels(point(0., 64.)),
            ..Default::default()
        }));
        Ok(())
    }));
    let record = parked.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        if desktop.atelier_board_anchor.borrow().is_some() {
            return Err("a wheel scroll did not release the Board's newest-prompt anchor".into());
        }
        let offset = desktop.atelier_scroll.offset();
        let initial = record.get().initial;
        if offset.y >= px(0.) || offset.y <= initial.y {
            return Err(format!(
                "the wheel did not move the Board off its pinned offset: {initial:?} to {offset:?}"
            ));
        }
        record.set(Parked {
            offset,
            ..record.get()
        });
        desktop.handle(Action::Evidence(Evidence::Inspect(KEY.into())), window, cx);
        if desktop.atelier_view != View::Focus {
            return Err("Inspect did not open the attempt in Focus".into());
        }
        Ok(())
    }));
    let record = parked.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        let collapsed = probe("evidence-panel")?[3];
        if desktop.evidence.expanded {
            return Err("Focus opened the evidence panel expanded".into());
        }
        record.set(Parked {
            collapsed,
            ..record.get()
        });
        desktop.handle(Action::Evidence(Evidence::Expand), window, cx);
        Ok(())
    }));
    let record = parked.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        let expanded = probe("evidence-panel")?[3];
        let collapsed = record.get().collapsed;
        if !desktop.evidence.expanded || expanded <= collapsed {
            return Err(format!(
                "Expand did not grow the Focus panel: {collapsed} to {expanded}"
            ));
        }
        record.set(Parked {
            expanded,
            ..record.get()
        });
        desktop.handle(Action::AtelierView(View::Timeline), window, cx);
        Ok(())
    }));
    let record = parked.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        let timeline = probe("evidence-panel")?[3];
        if desktop.evidence.expanded || (timeline - record.get().expanded).abs() <= 1. {
            return Err(format!(
                "the Timeline inherited the Focus panel: {timeline} vs {}",
                record.get().expanded
            ));
        }
        record.set(Parked {
            timeline,
            ..record.get()
        });
        desktop.handle(Action::AtelierView(View::Canvas), window, cx);
        Ok(())
    }));
    let record = parked.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        absent("evidence-panel")?;
        if desktop.atelier_zoom != ZOOM {
            return Err(format!("the Board lost its zoom: {}", desktop.atelier_zoom));
        }
        if desktop.atelier_board_anchor.borrow().is_some() {
            return Err("the Board re-armed its newest-prompt anchor".into());
        }
        let offset = record.get().offset;
        if desktop.atelier_scroll.offset() != offset {
            return Err(format!(
                "the Board lost its scroll anchor: {:?} vs {offset:?}",
                desktop.atelier_scroll.offset()
            ));
        }
        desktop.handle(Action::AtelierView(View::Focus), window, cx);
        Ok(())
    }));
    steps.push(Box::new(move |desktop, _, _| {
        let Parked {
            collapsed,
            expanded,
            timeline,
            initial,
            offset,
        } = parked.get();
        let panel = probe("evidence-panel")?[3];
        if !desktop.evidence.expanded || (panel - expanded).abs() > 1. {
            return Err(format!(
                "Focus lost its expanded panel: {panel} vs {expanded}"
            ));
        }
        let mut journal = journal.borrow_mut();
        journal.pass(
            "parking",
            json!({"collapsed": collapsed, "expanded": expanded, "zoom": ZOOM}),
        );
        journal.pass(
            "parking_board",
            json!({"initial": f32::from(initial.y), "scrolled": f32::from(offset.y)}),
        );
        journal.pass(
            "parking_views",
            json!({"timeline": timeline, "board_panel": "absent"}),
        );
        Ok(())
    }));
    steps
}

fn relaunch_steps(journal: Rc<RefCell<Journal>>, fixture: Rc<Fixture>) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    let j = journal;
    let journal = j.clone();
    steps.push(Box::new(move |desktop, window, _| {
        let mut journal = journal.borrow_mut();
        let arranged: Value = serde_json::from_slice(
            &fs::read(journal.output.join("arranged.json")).map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        let rect = |name: &str| -> Result<Rect, String> {
            serde_json::from_value(arranged[name].clone())
                .map_err(|error| format!("{name}: {error}"))
        };
        let layout = serde_json::to_value(&desktop.workbench.state.layout)
            .map_err(|error| error.to_string())?;
        if layout != arranged["layout"] {
            return Err(format!(
                "relaunched layout {layout} differs from {}",
                arranged["layout"]
            ));
        }
        near(
            "relaunched sessions",
            probe("workbench-sessions")?,
            rect("sessions")?,
        )?;
        near(
            "relaunched inspector",
            probe("workbench-inspector")?,
            rect("inspector")?,
        )?;
        near("relaunched window", window_rect(window), rect("window")?)?;
        journal.pass(
            "relaunchRestores",
            json!({"window": window_rect(window), "layout": layout}),
        );
        journal.capture("relaunched", window)
    }));
    let journal = j.clone();
    steps.push(Box::new(move |desktop, window, cx| {
        let settings = desktop.layout_path.with_file_name("settings.json");
        let before = (
            fs::read(&settings).ok(),
            desktop.appearance,
            fixture.admissions.borrow().len(),
        );
        desktop.draft.edit("Keep this draft".into());
        command(desktop, window, cx, Command::Reset);
        let after = (
            fs::read(&settings).ok(),
            desktop.appearance,
            fixture.admissions.borrow().len(),
        );
        if before != after || desktop.draft.text() != "Keep this draft" {
            return Err(format!(
                "Reset changed settings, appearance or admissions: {:?} -> {:?}",
                (before.0.map(|bytes| bytes.len()), before.2),
                (after.0.map(|bytes| bytes.len()), after.2)
            ));
        }
        let mut expected = Layout::default();
        expected.sessions.open = desktop.workbench.state.layout.sessions.open;
        expected.companion.open = desktop.workbench.state.layout.companion.open;
        expected.companion.tab = desktop.workbench.state.layout.companion.tab.clone();
        if desktop.workbench.state.layout != expected {
            return Err("Reset did not restore the default geometry".into());
        }
        let stored: Value = serde_json::from_slice(
            &fs::read(desktop.layout_path.with_file_name("workbench.json"))
                .map_err(|error| error.to_string())?,
        )
        .map_err(|error| error.to_string())?;
        let saved = stored["workbenches"]
            .as_object()
            .and_then(|saved| saved.values().next())
            .cloned()
            .unwrap_or_default();
        let expected = serde_json::to_value(&expected).map_err(|error| error.to_string())?;
        if saved != expected || stored["windows"]["main"].is_null() {
            return Err(format!("reset left stored layout {stored}"));
        }
        journal
            .borrow_mut()
            .pass("resetScoped", json!({"stored": stored}));
        Ok(())
    }));
    let journal = j;
    steps.push(Box::new(move |_, window, _| {
        let area = probe("workbench-area")?;
        let sessions = probe("workbench-sessions")?;
        let inspector = probe("workbench-inspector")?;
        if (sessions[0] - area[0]).abs() > EDGE
            || (inspector[0] + inspector[2] - area[0] - area[2]).abs() > EDGE
        {
            return Err(format!(
                "reset docks: sessions {sessions:?}, inspector {inspector:?}"
            ));
        }
        journal.borrow_mut().capture("reset", window)
    }));
    steps
}

fn parse_size(value: &str) -> Result<(f32, f32), String> {
    let invalid = || "viewport must be WIDTHxHEIGHT within 480×360 and 2560×4000".to_owned();
    let (width, height) = value.split_once('x').ok_or_else(invalid)?;
    let width: f32 = width.parse().map_err(|_| invalid())?;
    let height: f32 = height.parse().map_err(|_| invalid())?;
    if !(480. ..=2560.).contains(&width) || !(360. ..=4000.).contains(&height) {
        return Err(invalid());
    }
    Ok((width, height))
}

pub fn workbench_journey(output: PathBuf, viewport: Option<&str>) -> Result<(), String> {
    let viewport = viewport.unwrap_or("1360x860");
    let parking = viewport.ends_with("-parking");
    let viewport = viewport.trim_end_matches("-parking");
    let light = viewport.ends_with("-daylight");
    let (width, height) = parse_size(viewport.trim_end_matches("-daylight"))?;
    fs::create_dir_all(&output).map_err(|error| error.to_string())?;
    let relaunch = output.join("arranged.json").exists();
    let fixture = Rc::new(Fixture::new(if parking {
        super::evidence::recorded()
    } else {
        Scene::Streaming.state()
    }));
    let journal = Rc::new(RefCell::new(Journal {
        output: output.clone(),
        results: serde_json::Map::new(),
        marks: BTreeMap::new(),
        layout: None,
    }));
    let mut steps = if parking {
        parking_steps(journal.clone())
    } else if relaunch {
        relaunch_steps(journal.clone(), fixture.clone())
    } else {
        arrange_steps(journal.clone())
    };
    let outcome = Rc::new(RefCell::new(Err("workbench journey exited early".into())));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        MIRROR_COMPOSER.set(true);
        cx.set_quit_mode(QuitMode::Explicit);
        cx.set_reduce_motion(true);
        let layout = output.join("preferences").join("layout.json");
        let (window_bounds, display_id) =
            super::workbench::window_options(&layout, "main", crate::workbench::DEFAULT_WINDOW, cx);
        let backend: Rc<dyn Application> = fixture.clone();
        let init = result.clone();
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(window_bounds),
                display_id,
                window_min_size: Some(super::workbench::minimum_window()),
                ..offscreen::options()
            },
            move |window, cx| {
                if !relaunch {
                    window.resize(size(px(width), px(height)));
                }
                cx.new(|cx| match Desktop::new(backend, layout, window, cx) {
                    Ok(mut desktop) => {
                        desktop.appearance.animations = false;
                        desktop.appearance.theme = if light { "light" } else { "dark" };
                        desktop.apply_theme(cx);
                        desktop.atelier_view = if parking {
                            crate::atelier::View::Canvas
                        } else {
                            crate::atelier::View::Focus
                        };
                        Root(Some(desktop))
                    }
                    Err(error) => {
                        *init.borrow_mut() = Err(error);
                        Root(None)
                    }
                })
            },
        );
        let window = match window {
            Ok(window) => window,
            Err(error) => {
                *result.borrow_mut() = Err(format!("open workbench window: {error}"));
                cx.quit();
                return;
            }
        };
        cx.spawn(async move |cx| {
            let mut index = 0;
            let mut frames = 0;
            let finished = loop {
                let (tx, rx) = futures_channel::oneshot::channel();
                let requested = window.update(cx, |_, window, _| {
                    window.refresh();
                    window.on_next_frame(move |_, _| {
                        let _ = tx.send(());
                    })
                });
                let timeout = cx.background_executor().timer(Duration::from_secs(2));
                if requested.is_err()
                    || !matches!(
                        futures_util::future::select(rx, timeout).await,
                        futures_util::future::Either::Left((Ok(()), _))
                    )
                {
                    break Err("workbench journey lost its native frame".to_owned());
                }
                frames += 1;
                if frames % 3 != 0 {
                    continue;
                }
                if index == steps.len() {
                    break Ok(());
                }
                let step = &mut steps[index];
                let outcome = window.update(cx, |root, window, cx| match &mut root.0 {
                    Some(desktop) => step(desktop, window, cx),
                    None => Err("workbench desktop did not initialize".into()),
                });
                let events = POINTER.with(|pending| std::mem::take(&mut *pending.borrow_mut()));
                for event in events {
                    let _ = cx.update_window(window.into(), |_, window, cx| {
                        window.dispatch_event(event, cx);
                    });
                }
                match outcome {
                    Ok(Ok(())) => index += 1,
                    Ok(Err(error)) => break Err(format!("step {index}: {error}")),
                    Err(error) => break Err(error.to_string()),
                }
            };
            let report = {
                let journal = journal.borrow();
                json!({
                    "phase": if relaunch { "relaunch" } else { "arrange" },
                    "synthetic": true,
                    "steps": index,
                    "error": finished.as_ref().err(),
                    "results": journal.results,
                })
            };
            let name = if relaunch {
                "relaunch.json"
            } else {
                "arrange.json"
            };
            let written = fs::write(journal.borrow().output.join(name), report.to_string());
            println!("{report}");
            *result.borrow_mut() = finished.and(written.map_err(|error| error.to_string()));
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    outcome.replace(Ok(()))
}
