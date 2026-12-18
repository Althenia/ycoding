mod assembly;
mod block;
mod controls;
mod mesh;
mod persist;
mod raster;
mod scene;
mod state;
mod viewport;

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
};

use ycoding_client::atelier::{
    Block,
    eval::{self, State},
    spec::{Control, Spec, Value, ViewBody},
};

use crate::atelier::result_summary;

pub(crate) use block::BlockView;

use self::{
    assembly::Inspection,
    scene::Built,
    state::Live,
    viewport::{Drag, Surface},
};

pub(crate) const RESIDENT_BLOCKS: usize = 64;
pub(crate) const RESIDENT_SESSIONS: usize = 16;

#[derive(Clone, Default)]
pub(crate) struct Store(Rc<RefCell<Blocks>>);

#[derive(Default)]
pub(crate) struct Blocks {
    live: HashMap<String, Live>,
    specs: HashMap<String, Spec>,
    built: HashMap<String, (u64, Rc<Built>)>,
    surfaces: HashMap<String, Surface>,
    drags: HashMap<String, Drag>,
    tables: HashSet<String>,
    order: VecDeque<String>,
    entries: HashMap<String, Entry>,
    session: String,
    parked: VecDeque<(String, Parked)>,
    disk: Option<persist::Disk>,
    runtime: Option<String>,
    dirty: HashSet<String>,
    expanded: HashSet<String>,
    asks: Vec<Ask>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ask {
    pub key: String,
    pub block: String,
    pub label: String,
    pub text: String,
}

#[derive(Default)]
struct Parked {
    live: HashMap<String, Live>,
    specs: HashMap<String, Spec>,
    tables: HashSet<String>,
    order: VecDeque<String>,
}

#[derive(Clone, Default)]
pub(crate) struct Entry {
    pub draft: Option<String>,
    pub note: Option<String>,
}

impl Blocks {
    fn record_key(&self, session: &str, key: &str) -> Option<String> {
        let runtime = self.runtime.as_ref()?;
        Some(format!("{runtime}\u{1f}{session}\u{1f}{key}"))
    }

    fn flush(&mut self) {
        let dirty = std::mem::take(&mut self.dirty);
        let records: Vec<_> = dirty
            .iter()
            .filter_map(|key| Some((self.record_key(&self.session, key)?, key)))
            .collect();
        let Some(disk) = self.disk.as_mut().filter(|_| !records.is_empty()) else {
            return;
        };
        for (record, key) in records {
            if let Some(live) = self.live.get(key) {
                disk.record(&record, live);
            }
        }
        disk.write();
    }

    fn forget(&mut self, key: &str) {
        self.live.remove(key);
        self.specs.remove(key);
        self.built.remove(key);
        self.surfaces.remove(key);
        self.drags.remove(key);
        self.tables.remove(key);
    }

    fn resident(&self) -> usize {
        self.order.len()
            + self
                .parked
                .iter()
                .map(|(_, parked)| parked.order.len())
                .sum::<usize>()
    }

    fn evict_oldest(&mut self) {
        if let Some((_, parked)) = self.parked.front_mut() {
            if let Some(oldest) = parked.order.pop_front() {
                parked.live.remove(&oldest);
                parked.specs.remove(&oldest);
                parked.tables.remove(&oldest);
            }
            if parked.order.is_empty() {
                self.parked.pop_front();
            }
        } else if let Some(oldest) = self.order.pop_front() {
            self.forget(&oldest);
        }
    }

    fn enter(&mut self, session: &str) {
        if self.session == session {
            return;
        }
        self.flush();
        let leaving = Parked {
            live: std::mem::take(&mut self.live),
            specs: std::mem::take(&mut self.specs),
            tables: std::mem::take(&mut self.tables),
            order: std::mem::take(&mut self.order),
        };
        self.built.clear();
        self.surfaces.clear();
        self.drags.clear();
        self.entries.clear();
        self.expanded.clear();
        self.asks.clear();
        let previous = std::mem::replace(&mut self.session, session.to_owned());
        if !leaving.order.is_empty() {
            self.parked.push_back((previous, leaving));
        }
        if let Some(position) = self.parked.iter().position(|(id, _)| id == session)
            && let Some((_, parked)) = self.parked.remove(position)
        {
            self.live = parked.live;
            self.specs = parked.specs;
            self.tables = parked.tables;
            self.order = parked.order;
        }
        while self.parked.len() >= RESIDENT_SESSIONS {
            self.parked.pop_front();
        }
    }
}

impl Store {
    fn with<R>(&self, key: &str, change: impl FnOnce(&mut Live, &Spec) -> R) -> Option<R> {
        let mut blocks = self.0.borrow_mut();
        let blocks = &mut *blocks;
        let spec = blocks.specs.get(key)?;
        blocks.live.get_mut(key).map(|live| change(live, spec))
    }

    pub(crate) fn enter(&self, session: &str) {
        self.0.borrow_mut().enter(session);
    }

    pub(crate) fn attach(&self, path: std::path::PathBuf) {
        self.0.borrow_mut().disk = Some(persist::Disk::open(path));
    }

    pub(crate) fn runtime(&self, runtime: &str) {
        let mut blocks = self.0.borrow_mut();
        if blocks.runtime.as_deref() != Some(runtime) {
            blocks.flush();
            blocks.runtime = Some(runtime.to_owned());
        }
    }

    pub(crate) fn flush(&self) {
        self.0.borrow_mut().flush();
    }

    pub(crate) fn purge_session(&self, session: &str) {
        let mut blocks = self.0.borrow_mut();
        if blocks.session == session {
            blocks.dirty.clear();
        }
        let Some(prefix) = blocks.record_key(session, "") else {
            return;
        };
        if let Some(disk) = blocks.disk.as_mut() {
            disk.forget(&prefix);
            disk.write();
        }
    }

    fn touch(&self, key: &str) {
        self.0.borrow_mut().dirty.insert(key.to_owned());
    }

    #[cfg(test)]
    fn footprint(&self) -> (usize, usize, usize) {
        let blocks = self.0.borrow();
        (
            blocks.resident(),
            blocks.parked.len() + 1,
            blocks.built.len(),
        )
    }

    pub(crate) fn expanded(&self, key: &str) -> bool {
        self.0.borrow().expanded.contains(key)
    }

    pub(crate) fn toggle_expanded(&self, key: &str) {
        let mut blocks = self.0.borrow_mut();
        if !blocks.expanded.remove(key) {
            blocks.expanded.insert(key.to_owned());
        }
    }

    fn attach_ask(&self, key: &str, block: &Block, kind: &str, label: String, detail: String) {
        let text = format!(
            "From the interactive answer \"{}\" (block {}, revision {}; illustrative model calculation, not a measurement)\n{detail}",
            block.spec.title, block.id, block.revision
        );
        let ask = Ask {
            key: format!("{key}/{kind}"),
            block: key.to_owned(),
            label,
            text,
        };
        let mut blocks = self.0.borrow_mut();
        blocks.asks.retain(|item| item.key != ask.key);
        blocks.asks.push(ask);
    }

    pub(crate) fn ask_scenario(&self, key: &str, block: &Block) {
        let spec = &block.spec;
        let (values, _) = self.values(key);
        let evaluation = eval::evaluate(spec, &values);
        let inputs: Vec<String> = spec
            .inputs
            .iter()
            .filter(|input| !matches!(input.control, Control::Scenario { .. }))
            .filter_map(|input| {
                let shown = eval::display(spec, &values, &evaluation, &input.id)?;
                Some(format!("{} {shown}", input.label))
            })
            .collect();
        let reading = spec
            .views
            .iter()
            .find_map(|view| match &view.body {
                ViewBody::Values { items } => items.first(),
                _ => None,
            })
            .and_then(|id| {
                let node = spec.nodes.iter().find(|node| &node.id == id)?;
                let shown = eval::display(spec, &values, &evaluation, id)?;
                Some(format!("{} {shown}", node.label))
            });
        let label = format!(
            "Scenario · {}",
            reading.as_deref().unwrap_or(spec.title.as_str())
        );
        let detail = format!(
            "- Scenario: {}{}",
            inputs.join(", "),
            reading.map(|text| format!(" → {text}")).unwrap_or_default()
        );
        self.attach_ask(key, block, "scenario", label, detail);
    }

    pub(crate) fn ask_part(&self, key: &str, block: &Block, part: &str) {
        let Some(found) = block
            .spec
            .scene
            .as_ref()
            .and_then(|scene| scene.parts.iter().find(|item| item.id == part))
        else {
            return;
        };
        let about = found
            .text
            .as_deref()
            .map(|text| format!(" — {text}"))
            .unwrap_or_default();
        self.attach_ask(
            key,
            block,
            "part",
            format!("Part · {}", found.label),
            format!("- Selected part: {}{about}", found.label),
        );
    }

    pub(crate) fn asks(&self) -> Vec<Ask> {
        self.0.borrow().asks.clone()
    }

    pub(crate) fn remove_ask(&self, ask: &str) {
        self.0.borrow_mut().asks.retain(|item| item.key != ask);
    }

    pub(crate) fn clear_asks(&self) {
        self.0.borrow_mut().asks.clear();
    }

    pub(crate) fn answer_context(&self) -> String {
        self.0
            .borrow()
            .asks
            .iter()
            .map(|ask| ask.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(crate) fn entry(&self, key: &str, input: &str) -> Entry {
        self.0
            .borrow()
            .entries
            .get(&format!("{key}-{input}"))
            .cloned()
            .unwrap_or_default()
    }

    pub(crate) fn edit_entry(&self, key: &str, input: &str, edit: impl FnOnce(&mut String)) {
        let mut blocks = self.0.borrow_mut();
        let entry = blocks.entries.entry(format!("{key}-{input}")).or_default();
        let mut draft = entry.draft.take().unwrap_or_default();
        edit(&mut draft);
        entry.draft = Some(draft);
        entry.note = None;
    }

    pub(crate) fn cancel_entry(&self, key: &str, input: &str) {
        self.0
            .borrow_mut()
            .entries
            .remove(&format!("{key}-{input}"));
    }

    pub(crate) fn commit_entry(&self, key: &str, spec: &Spec, input: &str) {
        let Some((min, max, step, unit)) = spec
            .inputs
            .iter()
            .find(|item| item.id == input)
            .and_then(|item| match &item.control {
                ycoding_client::atelier::spec::Control::Slider {
                    min,
                    max,
                    step,
                    unit,
                    ..
                } => Some((*min, *max, *step, unit.clone().unwrap_or_default())),
                _ => None,
            })
        else {
            return;
        };
        let decimals = eval::step_decimals(step);
        let with_unit = |value: f64| {
            format!("{} {unit}", eval::format(value, decimals))
                .trim_end()
                .to_owned()
        };
        let entry_key = format!("{key}-{input}");
        let typed = self
            .0
            .borrow()
            .entries
            .get(&entry_key)
            .and_then(|entry| entry.draft.as_deref()?.trim().parse::<f64>().ok())
            .filter(|value| value.is_finite() && (min..=max).contains(value));
        let mut blocks = self.0.borrow_mut();
        let Some(typed) = typed else {
            blocks.entries.entry(entry_key).or_default().note = Some(format!(
                "Enter a value from {} to {}",
                eval::format(min, decimals),
                with_unit(max)
            ));
            return;
        };
        let snapped = eval::snap(min, max, step, typed);
        if let Some(live) = blocks.live.get_mut(key)
            && live.inspecting.is_none()
            && live.set(spec, input, Value::Number(snapped))
        {
            blocks.dirty.insert(key.to_owned());
        }
        blocks.entries.insert(
            entry_key,
            Entry {
                draft: None,
                note: (snapped != typed).then(|| format!("Snapped to {}", with_unit(snapped))),
            },
        );
    }

    pub(crate) fn prepare(&self, key: &str, spec: &Spec, revision: u32) {
        let mut blocks = self.0.borrow_mut();
        let old = blocks.specs.get(key).cloned();
        match blocks.live.get_mut(key) {
            Some(live) if live.revision == revision => {}
            Some(live) => {
                live.rebase(old.as_ref().unwrap_or(spec), spec, revision);
                blocks.specs.insert(key.to_owned(), spec.clone());
            }
            None => {
                while blocks.resident() >= RESIDENT_BLOCKS {
                    blocks.evict_oldest();
                }
                blocks.order.push_back(key.to_owned());
                let mut live = Live::new(spec, revision);
                let session = blocks.session.clone();
                if let (Some(record), Some(disk)) =
                    (blocks.record_key(&session, key), blocks.disk.as_ref())
                {
                    disk.restore(&record, &mut live, spec);
                }
                blocks.live.insert(key.to_owned(), live);
                blocks.specs.insert(key.to_owned(), spec.clone());
            }
        }
    }

    pub(crate) fn set(&self, key: &str, spec: &Spec, input: &str, value: Value) {
        let mut blocks = self.0.borrow_mut();
        if let Some(live) = blocks.live.get_mut(key)
            && live.inspecting.is_none()
            && live.set(spec, input, value)
        {
            blocks.dirty.insert(key.to_owned());
        }
    }

    pub(crate) fn inspection(&self, key: &str) -> Inspection {
        self.0
            .borrow()
            .live
            .get(key)
            .map(|live| live.inspection.clone())
            .unwrap_or_default()
    }

    pub(crate) fn select(&self, key: &str, part: Option<String>) {
        self.with(key, |live, _| live.inspection.select(part));
    }

    pub(crate) fn fault(&self, key: &str) -> Option<(String, String)> {
        self.0
            .borrow()
            .live
            .get(key)
            .and_then(|live| live.fault.clone())
    }

    pub(crate) fn viewing(&self, key: &str) -> Option<usize> {
        self.0
            .borrow()
            .live
            .get(key)
            .and_then(|live| live.inspecting)
    }

    pub(crate) fn values(&self, key: &str) -> (State, Option<State>) {
        let blocks = self.0.borrow();
        let live = blocks.live.get(key);
        (
            live.map(|live| live.shown().clone()).unwrap_or_default(),
            live.and_then(|live| live.baseline.clone()),
        )
    }

    pub(crate) fn built(
        &self,
        key: &str,
        revision: u32,
        values: &State,
        build: impl FnOnce() -> Option<Built>,
    ) -> Option<Rc<Built>> {
        let mut hasher = DefaultHasher::new();
        (revision, format!("{values:?}")).hash(&mut hasher);
        let signature = hasher.finish();
        if let Some((known, built)) = self.0.borrow().built.get(key)
            && *known == signature
        {
            return Some(built.clone());
        }
        let built = Rc::new(build()?);
        self.0
            .borrow_mut()
            .built
            .insert(key.to_owned(), (signature, built.clone()));
        Some(built)
    }

    pub(crate) fn table(&self, key: &str) -> bool {
        self.0.borrow().tables.contains(key)
    }

    pub(crate) fn toggle_table(&self, key: &str) {
        let mut blocks = self.0.borrow_mut();
        if !blocks.tables.remove(key) {
            blocks.tables.insert(key.to_owned());
        }
    }

    pub(crate) fn saved(&self, key: &str) -> Vec<(usize, u32, String)> {
        let blocks = self.0.borrow();
        let Some(live) = blocks.live.get(key) else {
            return vec![];
        };
        live.saved
            .iter()
            .map(|saved| (saved.number, saved.revision, saved.summary.clone()))
            .collect()
    }

    pub(crate) fn has_baseline(&self, key: &str) -> bool {
        self.0
            .borrow()
            .live
            .get(key)
            .is_some_and(|live| live.baseline.is_some())
    }

    pub(crate) fn pin(&self, key: &str) {
        self.with(key, |live, _| live.pin());
    }

    pub(crate) fn save(&self, key: &str) {
        self.with(key, |live, spec| live.save(spec));
        self.touch(key);
    }

    pub(crate) fn undo(&self, key: &str) {
        self.with(key, |live, _| live.undo());
        self.touch(key);
    }

    pub(crate) fn reset(&self, key: &str, spec: &Spec) {
        self.with(key, |live, _| live.reset(spec));
        self.touch(key);
    }

    pub(crate) fn view_saved(&self, key: &str, number: Option<usize>) {
        self.with(key, |live, _| live.inspecting = number);
    }

    pub(crate) fn restore(&self, key: &str, number: usize) {
        self.with(key, |live, _| live.restore_copy(number));
        self.touch(key);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Revisions {
    pub key: String,
    pub title: String,
    pub saved: Vec<(usize, u32, String)>,
    pub live: String,
}

impl Store {
    pub(crate) fn board_line(&self, answer: &crate::atelier::AnswerBlock) -> String {
        let blocks = self.0.borrow();
        let key = format!("{}-{}", answer.message, answer.block);
        let (Some(live), Some(spec)) = (blocks.live.get(&key), blocks.specs.get(&key)) else {
            return format!("{} · {}", answer.title, answer.scenario);
        };
        let part = live.inspection.selected.as_deref().and_then(|id| {
            spec.scene
                .as_ref()?
                .parts
                .iter()
                .find(|part| part.id == id)
                .map(|part| part.label.clone())
        });
        let saved = match live.saved.len() {
            0 => None,
            1 => Some("1 saved scenario".to_owned()),
            count => Some(format!("{count} saved scenarios")),
        };
        [
            Some(spec.title.clone()),
            Some(crate::atelier::scenario_line(spec, &live.values)),
            part,
            saved,
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
    }

    pub(crate) fn revisions(&self) -> Vec<Revisions> {
        let blocks = self.0.borrow();
        blocks
            .order
            .iter()
            .filter_map(|key| {
                let (live, spec) = (blocks.live.get(key)?, blocks.specs.get(key)?);
                (!live.saved.is_empty()).then(|| Revisions {
                    key: key.clone(),
                    title: spec.title.clone(),
                    saved: live
                        .saved
                        .iter()
                        .map(|saved| (saved.number, saved.revision, saved.summary.clone()))
                        .collect(),
                    live: result_summary(spec, &live.values),
                })
            })
            .collect()
    }
}

pub(crate) fn store(ui: &super::TranscriptUi) -> Store {
    ui.studio.blocks()
}

pub fn persist_scenarios(ui: &super::TranscriptUi, path: std::path::PathBuf) {
    store(ui).attach(path);
}

pub fn observe_runtime(ui: &super::TranscriptUi, state: &crate::ui::State) {
    let runtime = match state.connection.mode {
        Some(crate::ui::Mode::Own) => "own".to_owned(),
        Some(crate::ui::Mode::Shared) => format!(
            "shared {}",
            state
                .settings
                .shared_endpoint
                .as_deref()
                .unwrap_or_default()
        ),
        None => return,
    };
    store(ui).runtime(&runtime);
}

pub(crate) fn forget_session(ui: &super::TranscriptUi, session: &str) {
    store(ui).purge_session(session);
}

pub(crate) fn board_lines(
    ui: &super::TranscriptUi,
    blocks: &[crate::atelier::AnswerBlock],
    palette: crate::presentation::ShellPalette,
) -> Vec<gpui::Stateful<gpui::Div>> {
    use super::SceneProbe;
    use gpui::{InteractiveElement, ParentElement, Styled, div, px, rgb};
    let store = store(ui);
    blocks
        .iter()
        .map(|block| {
            let line = store.board_line(block);
            let id = format!("board-block-{}-{}={line}", block.message, block.block);
            div()
                .scene_probe(&id)
                .id(id.clone())
                .debug_selector(move || id)
                .min_w_0()
                .text_size(px(12.))
                .text_color(rgb(palette.secondary_ink))
                .child(crate::view::safe_text(&format!("▸ {line}")))
        })
        .collect()
}

pub(crate) fn timeline_cards(
    ui: &super::TranscriptUi,
    left: f32,
    palette: crate::presentation::ShellPalette,
    open_focus: std::rc::Rc<dyn Fn()>,
) -> Vec<gpui::AnyElement> {
    use super::SceneProbe;
    use gpui::{FontWeight, InteractiveElement, IntoElement, ParentElement, Styled, div, px, rgb};
    let store = store(ui);
    store
        .revisions()
        .into_iter()
        .map(|revisions| {
            let rows = revisions.saved.iter().map(|(number, revision, summary)| {
                let (store, key, number) = (store.clone(), revisions.key.clone(), *number);
                let open_focus = open_focus.clone();
                let id = format!("timeline-saved-{}-{number}={summary}", revisions.key);
                div()
                    .scene_probe(&id)
                    .id(id.clone())
                    .debug_selector(move || id)
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(crate::view::safe_text(&format!("Saved {number} · r{revision} · {summary}"))),
                    )
                    .child(crate::gpui_host::shell::text_action(
                        super::action_button_with_context(
                            format!("timeline-inspect-{}-{number}", revisions.key),
                            "Inspect in Focus",
                            format!("Inspect saved scenario {number} in Focus without changing the live scenario"),
                            None,
                            std::rc::Rc::new(move |cx| {
                                store.view_saved(&key, Some(number));
                                open_focus();
                                cx.refresh_windows();
                            }),
                        ),
                        palette,
                    ))
            });
            let live = format!("timeline-live-{}={}", revisions.key, revisions.live);
            div()
                .w_full()
                .flex()
                .child(div().flex_none().w(px(left)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_3()
                        .rounded(px(8.))
                        .bg(rgb(palette.sheet))
                        .border_1()
                        .border_color(rgb(palette.divider))
                        .text_size(px(13.))
                        .text_color(rgb(palette.ink))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(crate::view::safe_text(&format!("Saved scenarios · {} · stored on this device", revisions.title))),
                        )
                        .children(rows)
                        .child(
                            div()
                                .scene_probe(&live)
                                .id(live.clone())
                                .debug_selector(move || live)
                                .text_color(rgb(palette.current_ink))
                                .child(crate::view::safe_text(&format!("Live · {}", revisions.live))),
                        ),
                )
                .into_any_element()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ycoding_client::atelier::compile;

    use super::*;

    const COOLER: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/cooler.md");
    const BICYCLE: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/bicycle.md");

    fn answer(message: &str, text: &str) -> crate::atelier::AnswerBlock {
        let units = crate::atelier::units(
            &[crate::ui::Message {
                id: message.into(),
                created: 1,
                streaming: false,
                author: "Agent".into(),
                text: text.into(),
                from_user: false,
                delivery: crate::ui::DeliveryStatus::Sent,
                parts: vec![],
                rating: None,
            }],
            false,
        );
        units[0].blocks[0].clone()
    }

    #[test]
    fn board_line_shows_the_evaluated_result_and_scenario_before_focus_opens() {
        let store = Store::default();
        assert_eq!(
            store.board_line(&answer("msg_a", COOLER)),
            "Tower cooler under load · 60.5 °C · 60 W · 60 % · 60 s · Build preset"
        );
        assert_eq!(
            store.board_line(&answer("msg_b", BICYCLE)),
            "Seven-speed drivetrain · 20.16 km/h · 2.000 · 160.0 rpm · Gear 4"
        );
    }

    #[test]
    fn saved_scenarios_and_user_values_survive_a_relaunch_within_their_scope() {
        let spec = compile(COOLER).block("cooler").unwrap().spec.clone();
        let directory = std::env::temp_dir().join(format!(
            "ycoding-scenarios-{}-{}",
            std::process::id(),
            line!()
        ));
        let path = directory.join("scenarios.json");
        let open = |account: &str, session: &str, revision: u32| {
            let store = Store::default();
            store.attach(path.clone());
            store.runtime(account);
            store.enter(session);
            store.prepare("msg_a-cooler", &spec, revision);
            store
        };
        let temp = |store: &Store| {
            let (values, _) = store.values("msg_a-cooler");
            summary_of(&spec, &values)
        };
        let first = open("own", "ses_one", 1);
        first.select("msg_a-cooler", Some("plate".into()));
        first.set("msg_a-cooler", &spec, "power", Value::Number(80.));
        first.set("msg_a-cooler", &spec, "fan", Value::Number(75.));
        first.save("msg_a-cooler");
        first.set("msg_a-cooler", &spec, "workload", Value::Number(2.));
        first.flush();
        drop(first);

        let relaunched = open("own", "ses_one", 1);
        assert_eq!(temp(&relaunched), "68.2 °C · 95 W · 85 % · 60 s");
        assert_eq!(
            relaunched.saved("msg_a-cooler"),
            [(1, 1, "65.8 °C · 80 W · 75 % · 60 s".to_owned())]
        );
        assert_eq!(
            relaunched.inspection("msg_a-cooler").selected,
            None,
            "camera and pointer selection are not persisted"
        );
        relaunched.restore("msg_a-cooler", 1);
        assert_eq!(temp(&relaunched), "65.8 °C · 80 W · 75 % · 60 s");
        assert_eq!(
            relaunched.inspection("msg_a-cooler").selected.as_deref(),
            Some("plate")
        );

        let revised = open("own", "ses_one", 2);
        assert_eq!(
            temp(&revised),
            "60.5 °C · 60 W · 60 % · 60 s",
            "values bind to the source revision"
        );
        assert_eq!(
            revised.saved("msg_a-cooler").len(),
            1,
            "saved scenarios keep their revision label"
        );

        assert_eq!(
            temp(&open("own", "ses_two", 1)),
            "60.5 °C · 60 W · 60 % · 60 s"
        );
        assert_eq!(
            temp(&open("shared", "ses_one", 1)),
            "60.5 °C · 60 W · 60 % · 60 s"
        );

        relaunched.purge_session("ses_one");
        let purged = open("own", "ses_one", 1);
        assert_eq!(purged.saved("msg_a-cooler"), []);
        assert!(!std::fs::read_to_string(&path).unwrap().contains("ses_one"));

        std::fs::write(&path, b"{not json").unwrap();
        let recovered = open("own", "ses_one", 1);
        assert_eq!(temp(&recovered), "60.5 °C · 60 W · 60 % · 60 s");
        recovered.set("msg_a-cooler", &spec, "power", Value::Number(70.));
        recovered.flush();
        assert_eq!(
            temp(&open("own", "ses_one", 1)),
            summary_of(&spec, &{
                let mut values = eval::defaults(&spec);
                values = eval::set(&spec, &values, "power", Value::Number(70.)).unwrap();
                values
            })
        );
        std::fs::remove_dir_all(directory).unwrap();
    }

    fn summary_of(spec: &Spec, values: &State) -> String {
        result_summary(spec, values)
    }

    #[test]
    fn resetting_the_reading_room_keeps_each_sessions_scenarios() {
        let spec = compile(COOLER).block("cooler").unwrap().spec.clone();
        let studio = super::super::composition::Studio::default();
        let store = studio.blocks();
        store.enter("ses_one");
        store.prepare("msg_a-cooler", &spec, 1);
        store.set("msg_a-cooler", &spec, "power", Value::Number(80.));
        studio.clear();
        let store = studio.blocks();
        store.enter("ses_two");
        store.enter("ses_one");
        assert_eq!(
            store.values("msg_a-cooler").0.get("power"),
            Some(&Value::Number(80.))
        );
    }

    #[test]
    fn a_hundred_open_interact_switch_close_cycles_keep_every_cache_bounded() {
        let spec = compile(COOLER).block("cooler").unwrap().spec.clone();
        let store = Store::default();
        for cycle in 0..100 {
            store.enter(&format!("ses_{cycle}"));
            let key = format!("msg_{cycle}-cooler");
            store.prepare(&key, &spec, 1);
            store.select(&key, Some("plate".into()));
            store.set(&key, &spec, "power", Value::Number(80.));
            store.save(&key);
            let values = store.values(&key).0;
            let evaluation = eval::evaluate(&spec, &values);
            assert!(
                store
                    .built(&key, 1, &values, || scene::build(
                        &spec,
                        &values,
                        &evaluation,
                        [0; 3]
                    ))
                    .is_some()
            );
            let (resident, sessions, built) = store.footprint();
            assert!(
                resident <= RESIDENT_BLOCKS,
                "cycle {cycle}: {resident} blocks"
            );
            assert!(
                sessions <= RESIDENT_SESSIONS,
                "cycle {cycle}: {sessions} sessions"
            );
            assert!(
                built <= 1,
                "cycle {cycle}: {built} meshes outside the open Session"
            );
        }
        store.enter("ses_99");
        assert_eq!(store.saved("msg_99-cooler").len(), 1);
        assert_eq!(
            store.inspection("msg_99-cooler").selected.as_deref(),
            Some("plate")
        );
        store.enter("ses_0");
        assert_eq!(
            store.saved("msg_0-cooler").len(),
            0,
            "oldest Session was evicted"
        );
    }

    fn scenario_file(name: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("ycoding-{name}-{}", std::process::id()))
            .join("scenarios.json")
    }

    fn reopen(path: &std::path::Path, spec: &Spec, revision: u32) -> Store {
        let store = Store::default();
        store.attach(path.to_path_buf());
        store.runtime("own");
        store.enter("ses_one");
        store.prepare("msg_a-cooler", spec, revision);
        store
    }

    fn permutations<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
        if items.len() <= 1 {
            return vec![items.to_vec()];
        }
        (0..items.len())
            .flat_map(|index| {
                let mut rest = items.to_vec();
                let first = rest.remove(index);
                permutations(&rest).into_iter().map(move |mut tail| {
                    tail.insert(0, first.clone());
                    tail
                })
            })
            .collect()
    }

    #[test]
    fn input_order_never_changes_live_edits_undo_saving_reopening_or_a_new_revision() {
        let cooler = compile(COOLER).block("cooler").unwrap().spec.clone();
        for (index, inputs) in permutations(&cooler.inputs).into_iter().enumerate() {
            let spec = Spec {
                inputs,
                ..cooler.clone()
            };
            let order: Vec<&str> = spec.inputs.iter().map(|input| input.id.as_str()).collect();
            let path = scenario_file(&format!("order-{index}"));
            let store = reopen(&path, &spec, 1);
            let temp = |store: &Store| result_summary(&spec, &store.values("msg_a-cooler").0);
            store.set("msg_a-cooler", &spec, "workload", Value::Number(2.));
            store.set("msg_a-cooler", &spec, "power", Value::Number(80.));
            store.set("msg_a-cooler", &spec, "fan", Value::Number(90.));
            store.undo("msg_a-cooler");
            store.set("msg_a-cooler", &spec, "fan", Value::Number(75.));
            let wanted = "65.8 °C · 80 W · 75 % · 60 s";
            assert_eq!(temp(&store), wanted, "live {order:?}");
            store.save("msg_a-cooler");
            store.flush();
            drop(store);
            let reopened = reopen(&path, &spec, 1);
            assert_eq!(temp(&reopened), wanted, "reopened {order:?}");
            assert_eq!(
                reopened.saved("msg_a-cooler"),
                [(1, 1, wanted.to_owned())],
                "saved {order:?}"
            );
            reopened.prepare("msg_a-cooler", &spec, 2);
            assert_eq!(temp(&reopened), wanted, "new revision {order:?}");
            std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
        }
    }

    #[test]
    fn saved_summaries_keep_the_result_units_and_revision_they_were_saved_with() {
        let spec = compile(COOLER).block("cooler").unwrap().spec.clone();
        let mut patched = spec.clone();
        let temp = patched
            .nodes
            .iter_mut()
            .find(|node| node.id == "temp")
            .unwrap();
        let ycoding_client::atelier::spec::Expr::Apply(_, args) = &mut temp.expr else {
            panic!("cooler temperature is a sum");
        };
        args[0] = ycoding_client::atelier::spec::Expr::Number(30.);
        temp.unit = Some("degC".into());
        let path = scenario_file("frozen");
        let store = reopen(&path, &spec, 1);
        store.set("msg_a-cooler", &spec, "power", Value::Number(80.));
        store.set("msg_a-cooler", &spec, "fan", Value::Number(75.));
        store.save("msg_a-cooler");
        store.prepare("msg_a-cooler", &patched, 2);
        let frozen = vec![(1, 1, "65.8 °C · 80 W · 75 % · 60 s".to_owned())];
        assert_eq!(store.saved("msg_a-cooler"), frozen);
        let revisions = store.revisions();
        assert_eq!(revisions[0].saved, frozen);
        assert_eq!(revisions[0].live, "71.8 degC · 80 W · 75 % · 60 s");
        store.flush();
        drop(store);
        let reopened = reopen(&path, &patched, 2);
        assert_eq!(reopened.saved("msg_a-cooler"), frozen);
        assert_eq!(reopened.revisions()[0].saved, frozen);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn board_and_timeline_read_the_same_live_and_saved_scenario() {
        let spec = compile(COOLER).block("cooler").unwrap().spec.clone();
        let store = Store::default();
        store.prepare("msg_a-cooler", &spec, 1);
        assert_eq!(store.revisions(), []);
        store.select("msg_a-cooler", Some("plate".into()));
        store.set("msg_a-cooler", &spec, "power", Value::Number(80.));
        store.set("msg_a-cooler", &spec, "fan", Value::Number(75.));
        store.save("msg_a-cooler");
        assert_eq!(
            store.board_line(&answer("msg_a", COOLER)),
            "Tower cooler under load · 65.8 °C · 80 W · 75 % · 60 s · Manual settings · Cold plate · 1 saved scenario"
        );
        store.set("msg_a-cooler", &spec, "workload", Value::Number(2.));
        let revisions = store.revisions();
        assert_eq!(revisions.len(), 1);
        assert_eq!(
            revisions[0].saved,
            [(1, 1, "65.8 °C · 80 W · 75 % · 60 s".to_owned())]
        );
        assert_eq!(revisions[0].live, "68.2 °C · 95 W · 85 % · 60 s");
        assert_eq!(
            store.board_line(&answer("msg_b", COOLER)),
            "Tower cooler under load · 60.5 °C · 60 W · 60 % · 60 s · Build preset"
        );
    }

    #[test]
    fn ask_about_this_previews_the_live_scenario_and_part_without_storing_or_sending() {
        let block = compile(BICYCLE).block("bike").unwrap().clone();
        let store = Store::default();
        store.prepare("k", &block.spec, block.revision);
        store.set("k", &block.spec, "gear", Value::Number(7.));
        store.flush();
        let provenance = "From the interactive answer \"Seven-speed drivetrain\" (block bike, revision 1; illustrative model calculation, not a measurement)";
        store.ask_scenario("k", &block);
        store.ask_part("k", &block, "sprocket-7");
        store.ask_part("k", &block, "missing");
        let asks = store.asks();
        assert_eq!(
            asks.iter()
                .map(|ask| ask.label.as_str())
                .collect::<Vec<_>>(),
            [
                "Scenario · Ideal speed 30.24 km/h",
                "Part · Sprocket 7 (14 teeth)"
            ]
        );
        assert_eq!(
            asks[0].text,
            format!(
                "{provenance}\n- Scenario: Gear 7, Cadence 80 rpm, Chainring 42 teeth, Wheel circumference 2.10 m → Ideal speed 30.24 km/h"
            )
        );
        assert_eq!(
            asks[1].text,
            format!("{provenance}\n- Selected part: Sprocket 7 (14 teeth)")
        );
        assert!(store.0.borrow().dirty.is_empty());
        store.set("k", &block.spec, "gear", Value::Number(1.));
        store.ask_scenario("k", &block);
        let asks = store.asks();
        assert_eq!(asks.len(), 2);
        assert_eq!(asks[1].label, "Scenario · Ideal speed 13.23 km/h");
        assert_eq!(
            store.answer_context(),
            format!("{}\n{}", asks[0].text, asks[1].text)
        );
        store.remove_ask(&asks[0].key);
        assert_eq!(store.asks().len(), 1);
        store.clear_asks();
        assert!(store.asks().is_empty() && store.answer_context().is_empty());
    }

    #[test]
    fn expand_is_a_per_block_view_state_that_survives_rerenders_but_not_a_session_switch() {
        let store = Store::default();
        store.enter("ses_a");
        assert!(!store.expanded("k"));
        store.toggle_expanded("k");
        assert!(store.expanded("k") && !store.expanded("other"));
        store.enter("ses_b");
        assert!(!store.expanded("k"));
        store.enter("ses_a");
        store.toggle_expanded("k");
        store.toggle_expanded("k");
        assert!(!store.expanded("k"));
    }
}
