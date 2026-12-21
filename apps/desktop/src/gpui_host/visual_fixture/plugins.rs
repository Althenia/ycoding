use super::*;
use gpui::{MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput};

const REVISION: u64 = 1;

struct PluginFixture {
    state: RefCell<Arc<State>>,
    reads: RefCell<Vec<ui::ModelSource>>,
    resolved_conflicts: RefCell<Vec<(String, String)>>,
    allow_skill_resolve: std::cell::Cell<bool>,
    rejected: std::cell::Cell<Option<&'static str>>,
}

impl Application for PluginFixture {
    fn submit(&self, intent: Intent) -> Result<(), &'static str> {
        if let Intent::ReadSystem { revision, source } = intent {
            if revision != REVISION || source != ui::ModelSource::Session(SESSION_ID.into()) {
                self.rejected
                    .set(Some("unexpected Plugins inventory owner"));
                return Err("unexpected Plugins inventory owner");
            }
            self.reads.borrow_mut().push(source);
            Arc::make_mut(&mut *self.state.borrow_mut()).system = Read::Loading;
        } else if let Intent::ManageSystem {
            revision,
            source,
            change: ui::SystemChange::ResolveSkillConflict { winner, loser },
        } = intent
        {
            if !self.allow_skill_resolve.get()
                || revision != REVISION
                || source != ui::ModelSource::Session(SESSION_ID.into())
            {
                self.rejected.set(Some("unexpected Plugins mutation"));
                return Err("unexpected Plugins mutation");
            }
            self.resolved_conflicts.borrow_mut().push((winner, loser));
        } else if matches!(intent, Intent::ManageSystem { .. }) {
            self.rejected.set(Some("unexpected Plugins mutation"));
            return Err("unexpected Plugins mutation");
        }
        Ok(())
    }

    fn snapshot(&self) -> Arc<State> {
        self.state.borrow().clone()
    }

    fn drain_attention(&self) -> (ui::Connection, Vec<serde_json::Value>) {
        (self.state.borrow().connection.clone(), Vec::new())
    }

    fn shutdown(&self) {}
}

impl PluginFixture {
    fn report(&self, list: Option<Vec<&str>>) {
        let mut sections = BTreeMap::new();
        let mut notices = Vec::new();
        if let Some(ids) = list {
            sections.insert(
                "Plugins".into(),
                ui::DisplayValue::List(
                    ids.into_iter()
                        .map(|id| {
                            ui::DisplayValue::Fields(BTreeMap::from([(
                                "id".into(),
                                ui::DisplayValue::Text(id.into()),
                            )]))
                        })
                        .collect(),
                ),
            );
        } else {
            notices.push("Plugins".into());
        }
        Arc::make_mut(&mut *self.state.borrow_mut()).system = Read::Ready(ui::AtRevision {
            revision: REVISION,
            value: ui::SystemView {
                source: ui::ModelSource::Session(SESSION_ID.into()),
                sections,
                notices,
                pairing: None,
                dots_attachment: None,
                dots_consent_binding: None,
            },
        });
    }
    fn report_console_snapshot(&self) {
        let fields = |pairs: Vec<(&str, ui::DisplayValue)>| {
            ui::DisplayValue::Fields(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
        };
        let text = |value: &str| ui::DisplayValue::Text(value.into());
        let mut sections = BTreeMap::new();
        sections.insert(
            "Agents".into(),
            ui::DisplayValue::List(vec![fields(vec![
                ("name", text("build-agent")),
                ("description", text("Default agent")),
            ])]),
        );
        sections.insert(
            "Skills".into(),
            ui::DisplayValue::List(vec![
                fields(vec![
                    ("id", text("skill-a")),
                    ("name", text("Skill A")),
                    ("description", text("Checks build rules")),
                    ("source", text("project")),
                    ("scope", text("project")),
                    ("slash", ui::DisplayValue::Flag(true)),
                    ("autoinvoke", ui::DisplayValue::Flag(true)),
                ]),
                fields(vec![
                    ("id", text("skill-c")),
                    ("name", text("Skill C")),
                    ("description", text("Built-in helper")),
                    ("source", text("builtin")),
                    ("scope", text("global")),
                    ("autoinvoke", ui::DisplayValue::Flag(false)),
                ]),
            ]),
        );
        sections.insert(
            "Session skills".into(),
            ui::DisplayValue::List(vec![
                fields(vec![
                    ("id", text("skill-a")),
                    ("name", text("Skill A")),
                    ("state", text("active")),
                    ("activatedBy", text("tool")),
                    (
                        "conflicts",
                        ui::DisplayValue::List(vec![fields(vec![
                            ("type", text("skill")),
                            ("id", text("skill-b")),
                            ("name", text("Skill B")),
                        ])]),
                    ),
                ]),
                fields(vec![
                    ("id", text("skill-b")),
                    ("name", text("Skill B")),
                    ("state", text("active")),
                    ("activatedBy", text("reference")),
                    (
                        "conflicts",
                        ui::DisplayValue::List(vec![fields(vec![
                            ("type", text("skill")),
                            ("id", text("skill-a")),
                            ("name", text("Skill A")),
                        ])]),
                    ),
                ]),
            ]),
        );
        sections.insert(
            "Plugins".into(),
            ui::DisplayValue::List(vec![
                fields(vec![
                    ("id", text("synthetic-z")),
                    ("kind", text("builtin")),
                    (
                        "tools",
                        ui::DisplayValue::List(vec![text("shell"), text("read_file")]),
                    ),
                ]),
                fields(vec![
                    ("id", text("synthetic-a")),
                    ("kind", text("extension")),
                    ("tools", ui::DisplayValue::List(vec![text("docs.search")])),
                ]),
            ]),
        );
        Arc::make_mut(&mut *self.state.borrow_mut()).system = Read::Ready(ui::AtRevision {
            revision: REVISION,
            value: ui::SystemView {
                source: ui::ModelSource::Session(SESSION_ID.into()),
                sections,
                notices: Vec::new(),
                pairing: None,
                dots_attachment: None,
                dots_consent_binding: None,
            },
        });
    }
}

fn recorded(id: &str) -> Option<[f32; 4]> {
    GEOMETRY.with(|geometry| geometry.borrow().as_ref()?.get(id).copied())
}

fn click(id: &str, window: &mut Window, cx: &mut App) -> Option<()> {
    let [left, top, width, height] = recorded(id)?;
    let position = gpui::point(px(left + width / 2.), px(top + height / 2.));
    window.dispatch_event(
        PlatformInput::MouseDown(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
    window.dispatch_event(
        PlatformInput::MouseUp(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count: 1,
            ..Default::default()
        }),
        cx,
    );
    Some(())
}

/// Opens a real AppKit window on a synthetic inventory and drives the production hit targets.
pub fn plugins_recovery(viewport: Option<&str>) -> Result<(), String> {
    let (width, height) = viewport
        .map(parse_viewport)
        .transpose()?
        .unwrap_or(REFERENCE);
    let size = size(px(f32::from(width)), px(f32::from(height)));
    let mut state = Scene::Streaming.state();
    state.companion = None;
    let fixture = Rc::new(PluginFixture {
        state: RefCell::new(Arc::new(state)),
        reads: RefCell::new(Vec::new()),
        resolved_conflicts: RefCell::new(Vec::new()),
        allow_skill_resolve: std::cell::Cell::new(false),
        rejected: std::cell::Cell::new(None),
    });
    fixture.report(None);
    let outcome = Rc::new(RefCell::new(Err(
        "Plugins window fixture exited early".into()
    )));
    let result = outcome.clone();
    offscreen::run(outcome.clone(), move |cx| {
        GEOMETRY.with(|geometry| *geometry.borrow_mut() = Some(BTreeMap::new()));
        cx.set_quit_mode(QuitMode::Explicit);
        let backend: Rc<dyn Application> = fixture.clone();
        let bounds = Bounds::centered(None, size, cx);
        let layout = std::env::temp_dir()
            .join(format!("ycoding-plugins-{}", std::process::id()))
            .join("layout.json");
        let init = result.clone();
        let window = match cx.open_window(scene_window(bounds), move |window, cx| {
            cx.new(|cx| match Desktop::new(backend, layout, window, cx) {
                Ok(mut desktop) => {
                    desktop.system = Some(management::Tab::Status);
                    desktop.companion.state.open = false;
                    Root(Some(desktop))
                }
                Err(error) => {
                    *init.borrow_mut() = Err(error);
                    Root(None)
                }
            })
        }) {
            Ok(window) => window,
            Err(error) => {
                *result.borrow_mut() = Err(format!("open Plugins window: {error}"));
                cx.quit();
                return;
            }
        };
        cx.spawn(async move |cx| {
            let mut phase = 0;
            for _ in 0..80 {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let step = window.update(cx, |root, window, cx| {
                    let Some(desktop) = root.0.as_mut() else {
                        return Some(Err("Plugins fixture desktop did not initialize".into()));
                    };
                    if let Some(error) = fixture.rejected.get() {
                        return Some(Err(error.into()));
                    }
                    let count = fixture.reads.borrow().len();
                    match phase {
                        0 if recorded("Plugins").is_some() => {
                            if recorded("plugin-inventory-failed").is_some() {
                                return Some(Err(
                                    "Plugins failure appeared outside the Plugins tab".into(),
                                ));
                            }
                            click("Plugins", window, cx)?;
                        }
                        1 if count == 1 && matches!(desktop.state.system, Read::Loading) => {
                            fixture.report(None)
                        }
                        2 if desktop.system == Some(management::Tab::Plugins)
                            && recorded("plugin-inventory-failed").is_some() =>
                        {
                            click("refresh-system", window, cx)?;
                        }
                        3 if count == 2 && matches!(desktop.state.system, Read::Loading) => {
                            fixture.report(Some(vec![]))
                        }
                        4 if recorded("plugin-inventory-empty").is_some() => {
                            if recorded("plugin-inventory-failed").is_some() {
                                return Some(Err("empty recovery retained the failure".into()));
                            }
                            click("refresh-system", window, cx)?;
                        }
                        5 if count == 3 && matches!(desktop.state.system, Read::Loading) => {
                            fixture.report(Some(vec!["synthetic-z", "synthetic-a"]))
                        }
                        6 => {
                            let [_, first, _, height] = recorded("plugin-inventory-row-0")?;
                            let [_, second, _, _] = recorded("plugin-inventory-row-1")?;
                            if first + height > second
                                || recorded("plugin-inventory-empty").is_some()
                            {
                                return Some(Err(
                                    "recovered Plugin rows are not in distinct ordered bounds"
                                        .into(),
                                ));
                            }
                            click("Dots", window, cx)?;
                        }
                        7 if count == 4 && desktop.system == Some(management::Tab::Dots) => {
                            if recorded("plugin-inventory-row-0").is_some()
                                || recorded("plugin-inventory-failed").is_some()
                            {
                                return Some(Err("Plugins inventory leaked outside its tab".into()));
                            }
                            fixture.allow_skill_resolve.set(true);
                            desktop.open_management_screen(105, window, cx);
                        }
                        8 if count == 5 && matches!(desktop.state.system, Read::Loading) => {
                            fixture.report_console_snapshot();
                        }
                        9 if recorded("management-skill-skill-a").is_some()
                            && recorded("management-skill-skill-b").is_some()
                            && recorded("management-skill-skill-c").is_some() =>
                        {
                            if recorded("management-skill-build-agent").is_some() {
                                return Some(Err(
                                    "Agents leaked into #105 Skills management screen".into(),
                                ));
                            }
                            if recorded("management-resolve-Keep skill-a over skill-b").is_none() {
                                return Some(Err(
                                    "Skill conflict resolution control missing on #105".into(),
                                ));
                            }
                            click("management-skill-filter-Active", window, cx)?;
                        }
                        10 if recorded("management-skill-skill-a").is_some()
                            && recorded("management-skill-skill-b").is_some()
                            && recorded("management-skill-skill-c").is_none() =>
                        {
                            click("management-resolve-Keep skill-a over skill-b", window, cx)?;
                        }
                        11 if !fixture.resolved_conflicts.borrow().is_empty() => {
                            if fixture.resolved_conflicts.borrow().as_slice()
                                != &[("skill-a".to_owned(), "skill-b".to_owned())]
                            {
                                return Some(Err(
                                    "Unexpected #105 skill conflict resolution payload".into(),
                                ));
                            }
                            fixture.allow_skill_resolve.set(false);
                            desktop.open_management_screen(106, window, cx);
                        }
                        12 if count == 6 && matches!(desktop.state.system, Read::Loading) => {
                            fixture.report_console_snapshot();
                        }
                        13 if recorded("management-plugin-synthetic-z").is_some()
                            && recorded("management-plugin-synthetic-a").is_some() =>
                        {
                            let [_, first, _, height] = recorded("management-plugin-synthetic-z")?;
                            let [_, second, _, _] = recorded("management-plugin-synthetic-a")?;
                            if first + height > second {
                                return Some(Err(
                                    "#106 plugin rows are not in distinct ordered bounds".into(),
                                ));
                            }
                            click("management-plugin-synthetic-a", window, cx)?;
                        }
                        14 if desktop.management_console.selected_plugin.as_deref()
                            == Some("synthetic-a") =>
                        {
                            let [_, second, _, height] = recorded("management-plugin-synthetic-a")?;
                            let Some([_, detail_top, _, _]) = recorded("management-plugin-detail")
                            else {
                                return Some(Err(
                                    "#106 selected plugin detail card is missing".into(),
                                ));
                            };
                            if detail_top < second + height {
                                return Some(Err(
                                    "#106 selected plugin detail overlaps the plugin list".into(),
                                ));
                            }
                            return Some(Ok(()));
                        }
                        _ => return None,
                    }
                    phase += 1;
                    None
                });
                match step {
                    Ok(Some(checked)) => {
                        if checked.is_ok() {
                            println!("Plugins failure, empty recovery and loaded rows used the same Session and stayed in the Plugins tab.");
                        }
                        *result.borrow_mut() = checked;
                        cx.update(|cx| cx.quit());
                        return;
                    }
                    Ok(None) => {}
                    Err(error) => {
                        *result.borrow_mut() = Err(format!("update Plugins fixture: {error}"));
                        cx.update(|cx| cx.quit());
                        return;
                    }
                }
            }
            *result.borrow_mut() = Err(format!("Plugins fixture did not finish phase {phase}"));
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    outcome.replace(Ok(()))
}
