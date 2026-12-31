mod assembly;
mod block;
mod blur;
mod bridge;
mod compare;
pub(crate) use compare::ratio_text;
mod controls;
mod layout;
mod mesh;
mod motion;
mod persist;
mod present;
mod raster;
mod rollout;
mod scene;
mod state;
mod viewer;
mod viewport;

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    hash::{DefaultHasher, Hash, Hasher},
    rc::Rc,
};

use ycoding_client::atelier::{
    Block,
    eval::{self, State},
    spec::{Control, Shape, Spec, Value, ViewBody},
};

use crate::atelier::result_summary;

pub(crate) use block::BlockView;
pub use bridge::{sync_meshes, sync_retry, sync_scenarios};
pub(super) use viewer::Original;

use self::{
    assembly::Inspection,
    scene::Built,
    state::{Changed, Live, Origin, Saved},
    viewport::{Drag, Surface},
};

pub(crate) const RESIDENT_BLOCKS: usize = 64;
pub(crate) const RESIDENT_SESSIONS: usize = 16;

#[derive(Clone, Default)]
pub(crate) struct Store(Rc<RefCell<Blocks>>);

pub(crate) type RetryHook = Rc<dyn Fn(&str)>;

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
    transcript: Option<gpui::ScrollHandle>,
    streaming: bool,
    expanded: HashMap<String, Option<gpui::Point<gpui::Pixels>>>,
    asks: Vec<Ask>,
    sync: Option<Rc<dyn Fn(Outgoing)>>,
    retry_hook: Option<RetryHook>,
    remote: bool,
    awaiting: Vec<(String, Origin, Option<String>)>,
    bindings: HashMap<String, crate::scenario_sync::Key>,
    requested: Option<(u64, String, u64)>,
    claims: HashMap<(String, String), u64>,
    pins: HashMap<String, Vec<usize>>,
    notices: HashMap<String, String>,
    carries: HashMap<String, Carry>,
    submitted: HashMap<(String, String), Vec<Carry>>,
    submissions: VecDeque<(String, String)>,
    lineage: HashMap<String, String>,
    lineage_session: Option<String>,
    lineage_signature: Option<(usize, String, String)>,
    meshes: HashMap<String, scene::Rendered>,
    mesh_epoch: u64,
    mesh_asked: Option<(u64, String, BTreeSet<String>)>,
    scan: Option<Scan>,
}

struct Scan {
    session: String,
    first: String,
    scanned: usize,
    found: bool,
}

pub(crate) const RESIDENT_SUBMISSIONS: usize = 32;

#[derive(Clone, Debug)]
pub(crate) struct Carry {
    pub message: String,
    pub block: String,
    pub spec: Spec,
    pub values: State,
    pub selected: Option<String>,
}

impl Carry {
    fn applies(&self, spec: &Spec, id: &str, value: &Value) -> bool {
        let (before, after) = (eval::defaults(&self.spec), eval::defaults(spec));
        state::compatible(&self.spec, spec, id)
            && before.get(id) == after.get(id)
            && before.get(id) != Some(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ask {
    pub key: String,
    pub block: String,
    pub label: String,
    pub text: String,
    pub revision: u32,
    pub part: Option<String>,
    pub stale: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Outgoing {
    pub block: String,
    pub origin: Origin,
    pub from: Option<String>,
    pub label: String,
    pub revision: u32,
    pub content: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Incoming {
    pub id: String,
    pub origin: Origin,
    pub from: Option<String>,
    pub revision: u32,
    pub values: State,
    pub scene: assembly::SceneState,
}

#[derive(Default)]
struct Parked {
    runtime: Option<String>,
    asks: Vec<Ask>,
    carries: HashMap<String, Carry>,
    bindings: HashMap<String, crate::scenario_sync::Key>,
    claims: HashMap<(String, String), u64>,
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
    fn carry_submitted(&self, key: &str, live: &mut Live, spec: &Spec) -> bool {
        let Some(binding) = self.bindings.get(key) else {
            return false;
        };
        let session = self.session.as_str();
        let Some(prompt) = self
            .lineage
            .get(&binding.message)
            .filter(|_| self.lineage_session.as_deref() == Some(session))
        else {
            return false;
        };
        let Some(carried) = self.submitted.get(&(session.to_owned(), prompt.clone())) else {
            return false;
        };
        let mut changed = false;
        for carry in carried
            .iter()
            .filter(|carry| carry.block == binding.block && carry.message != binding.message)
        {
            for (id, value) in &carry.values {
                if carry.applies(spec, id, value) {
                    changed |= live.set(spec, id, *value);
                }
            }
            if let Some(part) = &carry.selected
                && spec
                    .scene
                    .as_ref()
                    .is_some_and(|scene| scene.parts.iter().any(|item| &item.id == part))
            {
                live.inspection.select(Some(part.clone()));
                changed = true;
            }
        }
        changed
    }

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
        self.surfaces.remove(&format!("{key}\u{1f}dial"));
        self.drags.remove(key);
        self.tables.remove(key);
        self.expanded.remove(key);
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

    fn switch(&mut self, session: &str, runtime: Option<String>) {
        self.flush();
        let leaving = Parked {
            runtime: std::mem::replace(&mut self.runtime, runtime),
            asks: std::mem::take(&mut self.asks),
            carries: std::mem::take(&mut self.carries),
            bindings: std::mem::take(&mut self.bindings),
            claims: std::mem::take(&mut self.claims),
            live: std::mem::take(&mut self.live),
            specs: std::mem::take(&mut self.specs),
            tables: std::mem::take(&mut self.tables),
            order: std::mem::take(&mut self.order),
        };
        self.built.clear();
        self.notices.clear();
        self.surfaces.clear();
        self.drags.clear();
        self.entries.clear();
        self.expanded.clear();
        let previous = std::mem::replace(&mut self.session, session.to_owned());
        if !leaving.order.is_empty() || !leaving.asks.is_empty() {
            self.parked.push_back((previous, leaving));
        }
        if let Some(position) = self
            .parked
            .iter()
            .position(|(id, parked)| id == session && parked.runtime == self.runtime)
            && let Some((_, parked)) = self.parked.remove(position)
        {
            self.asks = parked.asks;
            self.carries = parked.carries;
            self.claims = parked.claims;
            self.bindings = parked.bindings;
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
        let mut blocks = self.0.borrow_mut();
        if blocks.session != session {
            let runtime = blocks.runtime.clone();
            blocks.switch(session, runtime);
        }
    }

    pub(crate) fn attach(&self, path: std::path::PathBuf) {
        let mut blocks = self.0.borrow_mut();
        let mut disk = persist::Disk::open(path);
        if blocks.remote {
            disk.serve_remote();
        }
        blocks.disk = Some(disk);
    }

    pub(crate) fn runtime(&self, runtime: &str) {
        let mut blocks = self.0.borrow_mut();
        if blocks.runtime.is_none() {
            blocks.runtime = Some(runtime.to_owned());
        } else if blocks.runtime.as_deref() != Some(runtime) {
            let session = blocks.session.clone();
            blocks.switch(&session, Some(runtime.to_owned()));
            blocks.submitted.clear();
            blocks.submissions.clear();
        }
    }

    pub(crate) fn flush(&self) {
        self.0.borrow_mut().flush();
    }

    pub(crate) fn purge_session(&self, session: &str) {
        let mut blocks = self.0.borrow_mut();
        blocks.submitted.retain(|(owner, _), _| owner != session);
        blocks.submissions.retain(|(owner, _)| owner != session);
        let runtime = blocks.runtime.clone();
        blocks
            .parked
            .retain(|(id, parked)| id != session || parked.runtime != runtime);
        if blocks.session == session {
            blocks.dirty.clear();
            blocks.asks.clear();
            blocks.carries.clear();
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
        self.0.borrow().expanded.contains_key(key)
    }

    pub(crate) fn toggle_expanded(&self, key: &str) {
        let mut blocks = self.0.borrow_mut();
        if let Some(origin) = blocks.expanded.remove(key) {
            if let (Some(scroll), Some(offset)) = (&blocks.transcript, origin) {
                scroll.set_offset(offset);
            }
            return;
        }
        let origin = blocks
            .transcript
            .as_ref()
            .filter(|_| {
                key.starts_with("generated-image-")
                    || blocks
                        .specs
                        .get(key)
                        .is_some_and(|spec| spec.scene.is_some())
            })
            .map(gpui::ScrollHandle::offset);
        blocks.expanded.insert(key.to_owned(), origin);
    }

    fn attach_ask(
        &self,
        key: &str,
        block: &Block,
        kind: &str,
        label: String,
        detail: String,
        selected: Option<&str>,
    ) {
        let (shown, _) = self.values(key);
        let text = format!(
            "From the interactive answer \"{}\" (block {}, revision {}; illustrative model calculation, not a measurement)\n{detail}",
            block.spec.title, block.id, block.revision
        );
        let ask = Ask {
            key: format!("{key}/{kind}"),
            block: key.to_owned(),
            label,
            text,
            revision: block.revision,
            part: selected.map(str::to_owned),
            stale: None,
        };
        let mut blocks = self.0.borrow_mut();
        let touched = blocks
            .live
            .get(key)
            .map(|live| live.touched.clone())
            .unwrap_or_default();
        let values = block
            .spec
            .inputs
            .iter()
            .filter(|input| !matches!(input.control, Control::Scenario { .. }))
            .filter(|input| kind == "scenario" && touched.contains(&input.id))
            .filter_map(|input| Some((input.id.clone(), *shown.get(&input.id)?)))
            .collect();
        let carry = Carry {
            message: blocks
                .bindings
                .get(key)
                .map(|binding| binding.message.clone())
                .unwrap_or_default(),
            block: block.id.clone(),
            spec: block.spec.clone(),
            values,
            selected: selected.map(str::to_owned),
        };
        blocks.carries.insert(ask.key.clone(), carry);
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
        self.attach_ask(key, block, "scenario", label, detail, None);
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
            Some(found.id.as_str()),
        );
    }

    pub(crate) fn asks(&self) -> Vec<Ask> {
        self.0.borrow().asks.clone()
    }

    pub(crate) fn remove_ask(&self, ask: &str) {
        let mut blocks = self.0.borrow_mut();
        blocks.asks.retain(|item| item.key != ask);
        blocks.carries.remove(ask);
    }

    pub(crate) fn clear_asks(&self) {
        let mut blocks = self.0.borrow_mut();
        blocks.asks.clear();
        blocks.carries.clear();
    }

    pub(crate) fn submit_asks(&self, message: &str) {
        let mut blocks = self.0.borrow_mut();
        let mut carried: Vec<Carry> = Vec::new();
        let mut retained: Vec<Ask> = Vec::new();
        for mut ask in std::mem::take(&mut blocks.asks) {
            let reason = match (blocks.live.get(&ask.block), blocks.specs.get(&ask.block)) {
                (Some(live), Some(spec)) => {
                    if live.revision != ask.revision {
                        Some(format!(
                            "Target answer changed from revision {} to {}.",
                            ask.revision, live.revision
                        ))
                    } else if let Some(part_id) = ask.part.as_deref()
                        && !spec
                            .scene
                            .as_ref()
                            .is_some_and(|scene| scene.parts.iter().any(|part| part.id == part_id))
                    {
                        Some(format!(
                            "Selected part {part_id} is no longer in the answer."
                        ))
                    } else {
                        None
                    }
                }
                _ => Some("Target answer is no longer available.".to_owned()),
            };
            if let Some(reason) = reason {
                ask.stale = Some(reason);
                retained.push(ask);
            } else if let Some(carry) = blocks.carries.remove(&ask.key) {
                carried.push(carry);
            }
        }
        blocks.asks = retained;
        if carried.is_empty() {
            return;
        }
        let key = (blocks.session.clone(), message.to_owned());
        if blocks.submitted.insert(key.clone(), carried).is_none() {
            blocks.submissions.push_back(key);
        }
        while blocks.submissions.len() > RESIDENT_SUBMISSIONS {
            if let Some(oldest) = blocks.submissions.pop_front() {
                blocks.submitted.remove(&oldest);
            }
        }
    }

    pub(crate) fn observe_transcript(
        &self,
        session: Option<&str>,
        messages: &[crate::ui::Message],
    ) {
        let signature = (
            messages.len(),
            messages.first().map(|m| m.id.clone()).unwrap_or_default(),
            messages.last().map(|m| m.id.clone()).unwrap_or_default(),
        );
        let mut blocks = self.0.borrow_mut();
        if blocks.lineage_session.as_deref() == session
            && blocks.lineage_signature.as_ref() == Some(&signature)
        {
            return;
        }
        let mut prompt: Option<&str> = None;
        blocks.lineage = messages
            .iter()
            .filter_map(|message| {
                if message.from_user {
                    prompt = Some(message.id.as_str());
                    return None;
                }
                Some((message.id.clone(), prompt?.to_owned()))
            })
            .collect();
        blocks.lineage_session = session.map(str::to_owned);
        blocks.lineage_signature = Some(signature);
    }

    fn ask_target_state(
        blocks: &Blocks,
        state: &crate::ui::State,
        ask: &Ask,
    ) -> (
        crate::view::AnswerTargetState,
        Option<crate::ui::AnswerTarget>,
    ) {
        let Some(key) = blocks.bindings.get(&ask.block) else {
            return (crate::view::AnswerTargetState::Unavailable, None);
        };
        let target = crate::ui::AnswerTarget {
            key: key.clone(),
            revision: ask.revision,
            part: ask.part.clone(),
        };
        let status = crate::view::answer_target_state(state, &blocks.session, &target);
        (status, Some(target))
    }

    pub(crate) fn detached_asks(
        &self,
        state: &crate::ui::State,
    ) -> Vec<(Ask, crate::view::AnswerTargetState)> {
        let blocks = self.0.borrow();
        blocks
            .asks
            .iter()
            .filter_map(|ask| {
                let (status, _) = Self::ask_target_state(&blocks, state, ask);
                (status != crate::view::AnswerTargetState::Current).then(|| (ask.clone(), status))
            })
            .collect()
    }

    pub(crate) fn answer_targets(
        &self,
        state: &crate::ui::State,
    ) -> Option<Vec<crate::ui::AnswerTarget>> {
        let mut blocks = self.0.borrow_mut();
        let checked: Vec<_> = blocks
            .asks
            .iter()
            .map(|ask| Self::ask_target_state(&blocks, state, ask))
            .collect();
        let mut targets = Vec::with_capacity(checked.len());
        let mut all_current = true;
        for (ask, (status, target)) in blocks.asks.iter_mut().zip(checked) {
            let current = status == crate::view::AnswerTargetState::Current;
            ask.stale = (!current).then(|| crate::view::STALE_ANSWER.to_owned());
            if current && let Some(target) = target {
                targets.push(target);
            } else {
                all_current = false;
            }
        }
        all_current.then_some(targets)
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
        if let Some(live) = blocks.live.get(key) {
            if live.revision == revision && blocks.specs.get(key) == Some(spec) {
                return;
            }
            let revision_changed = live.revision != revision;
            let old = revision_changed
                .then(|| blocks.specs.get(key).cloned())
                .flatten();
            if revision_changed && let Some(live) = blocks.live.get_mut(key) {
                live.rebase(old.as_ref().unwrap_or(spec), spec, revision);
            }
            blocks.specs.insert(key.to_owned(), spec.clone());
            for ask in blocks.asks.iter_mut().filter(|ask| ask.block == key) {
                if crate::view::answer_target_matches(
                    revision,
                    spec,
                    ask.revision,
                    ask.part.as_deref(),
                ) {
                    ask.stale = None;
                } else if ask.stale.is_none() {
                    ask.stale = Some(crate::view::STALE_ANSWER.to_owned());
                }
            }
            return;
        }
        while blocks.resident() >= RESIDENT_BLOCKS {
            blocks.evict_oldest();
        }
        blocks.order.push_back(key.to_owned());
        let mut live = Live::new(spec, revision);
        let session = blocks.session.clone();
        if let (Some(record), Some(disk)) = (blocks.record_key(&session, key), blocks.disk.as_ref())
        {
            disk.restore(&record, &mut live, spec);
        }
        if live.touched.is_empty()
            && live.inspection.selected == live.initial
            && live.saved.is_empty()
            && blocks.carry_submitted(key, &mut live, spec)
        {
            blocks.dirty.insert(key.to_owned());
        }
        blocks.live.insert(key.to_owned(), live);
        blocks.specs.insert(key.to_owned(), spec.clone());
    }

    pub(crate) fn set(&self, key: &str, spec: &Spec, input: &str, value: Value) {
        self.change(key, spec, input, value, motion::CHANGE_MS);
    }

    pub(crate) fn set_direct(&self, key: &str, spec: &Spec, input: &str, value: Value) {
        self.change(key, spec, input, value, 0.);
    }

    fn change(&self, key: &str, spec: &Spec, input: &str, value: Value, span: f32) {
        let mut blocks = self.0.borrow_mut();
        if let Some(live) = blocks.live.get_mut(key)
            && live.set(spec, input, value)
        {
            live.presenter.hint(span);
            blocks.dirty.insert(key.to_owned());
        }
    }

    pub(crate) fn present(
        &self,
        key: &str,
        values: &State,
        now: f32,
        animate: bool,
    ) -> (State, bool) {
        let mut blocks = self.0.borrow_mut();
        match blocks.live.get_mut(key) {
            Some(live) => live.presenter.show(values, now, animate),
            None => (values.clone(), false),
        }
    }

    pub(crate) fn inspection(&self, key: &str) -> Inspection {
        self.0
            .borrow()
            .live
            .get(key)
            .map(Live::shown_inspection)
            .unwrap_or_default()
    }

    pub(crate) fn select(&self, key: &str, part: Option<String>) {
        self.with(key, |live, _| live.inspection.select(part));
    }

    pub(crate) fn hide_part(&self, key: &str, id: &str) {
        self.with(key, |live, _| live.inspection.hide(id));
    }

    pub(crate) fn unhide_part(&self, key: &str, id: &str) {
        self.with(key, |live, _| live.inspection.unhide(id));
    }

    pub(crate) fn set_retry_hook(&self, hook: Option<RetryHook>) {
        self.0.borrow_mut().retry_hook = hook;
    }

    pub(crate) fn retry_update(&self, key: &str) {
        let hook = self.0.borrow().retry_hook.clone();
        match hook {
            Some(hook) => {
                self.0.borrow_mut().notices.remove(key);
                self.forget_mesh_request();
                hook(key);
            }
            None => {
                self.fail(key, "Retry requires an active connection and open Session.");
            }
        }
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
        (revision, format!("{values:?}"), self.0.borrow().mesh_epoch).hash(&mut hasher);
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

    pub(crate) fn saved(&self, key: &str) -> Vec<Row> {
        let blocks = self.0.borrow();
        blocks
            .live
            .get(key)
            .map_or_else(Vec::new, |live| live.saved.iter().map(Row::of).collect())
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
        if self.remote() {
            self.request(key, Origin::Save, None);
            return;
        }
        self.with(key, |live, spec| live.save(spec));
        self.touch(key);
    }

    fn remote(&self) -> bool {
        self.0.borrow().remote
    }

    pub(crate) fn serve_remote(&self) {
        let mut blocks = self.0.borrow_mut();
        blocks.remote = true;
        if let Some(disk) = blocks.disk.as_mut() {
            disk.serve_remote();
        }
    }

    pub(crate) fn link(&self, hook: Option<Rc<dyn Fn(Outgoing)>>) {
        self.0.borrow_mut().sync = hook;
    }

    pub(crate) fn key_for(&self, message: &str, part: u64, block: &str) -> String {
        let mut blocks = self.0.borrow_mut();
        let claimed = *blocks
            .claims
            .entry((message.to_owned(), block.to_owned()))
            .or_insert(part);
        let key = Self::name(message, claimed == part, part, block);
        blocks.bindings.insert(
            key.clone(),
            crate::scenario_sync::Key {
                message: message.to_owned(),
                part,
                block: block.to_owned(),
            },
        );
        key
    }

    fn name(message: &str, first: bool, part: u64, block: &str) -> String {
        if first {
            format!("{message}-{block}")
        } else {
            format!("{message}~{part}-{block}")
        }
    }

    pub(crate) fn peek_key(&self, message: &str, part: u64, block: &str) -> String {
        let claimed = self
            .0
            .borrow()
            .claims
            .get(&(message.to_owned(), block.to_owned()))
            .copied();
        Self::name(
            message,
            claimed.is_none_or(|first| first == part),
            part,
            block,
        )
    }

    pub(crate) fn fail(&self, key: &str, text: &str) {
        self.0
            .borrow_mut()
            .notices
            .insert(key.to_owned(), text.to_owned());
    }

    pub(crate) fn notice(&self, key: &str) -> Option<String> {
        self.0.borrow().notices.get(key).cloned()
    }

    pub(crate) fn binding(&self, key: &str) -> Option<crate::scenario_sync::Key> {
        self.0.borrow().bindings.get(key).cloned()
    }

    pub(crate) fn bound(&self) -> Vec<(String, crate::scenario_sync::Key)> {
        self.0
            .borrow()
            .bindings
            .iter()
            .map(|(key, binding)| (key.clone(), binding.clone()))
            .collect()
    }

    pub(crate) fn wanted_meshes(&self) -> BTreeSet<String> {
        self.0
            .borrow()
            .specs
            .values()
            .filter_map(|spec| spec.scene.as_ref())
            .flat_map(|scene| scene.parts.iter())
            .filter_map(|part| match &part.shape {
                Shape::Mesh { artifact } => Some(artifact.clone()),
                _ => None,
            })
            .collect()
    }

    pub(crate) fn begin_mesh_request(&self, owner: (u64, String, BTreeSet<String>)) -> bool {
        let mut blocks = self.0.borrow_mut();
        let before = blocks.mesh_asked.replace(owner.clone());
        before.as_ref() != Some(&owner)
            && (!owner.2.is_empty()
                || before.is_some_and(|(_, _, artifacts)| !artifacts.is_empty()))
    }

    pub(crate) fn forget_mesh_request(&self) {
        self.0.borrow_mut().mesh_asked = None;
    }

    pub(crate) fn set_meshes(&self, meshes: &BTreeMap<String, crate::mesh_artifact::State>) {
        let mut blocks = self.0.borrow_mut();
        let next: HashMap<_, _> = meshes
            .iter()
            .map(|(artifact, state)| {
                (
                    artifact.clone(),
                    scene::rendered(blocks.meshes.get(artifact), state),
                )
            })
            .collect();
        if blocks.meshes != next {
            blocks.meshes = next;
            blocks.mesh_epoch += 1;
        }
    }

    pub(crate) fn meshes(&self) -> HashMap<String, scene::Rendered> {
        self.0.borrow().meshes.clone()
    }

    pub(crate) fn has_interactive(&self, session: &str, messages: &[crate::ui::Message]) -> bool {
        const FENCE: &str = "```ycoding-ui";
        let first = messages
            .first()
            .map(|message| message.id.as_str())
            .unwrap_or_default();
        let mut blocks = self.0.borrow_mut();
        let mut scan = match blocks.scan.take() {
            Some(scan)
                if scan.session == session
                    && scan.first == first
                    && scan.scanned <= messages.len() =>
            {
                scan
            }
            _ => Scan {
                session: session.to_owned(),
                first: first.to_owned(),
                scanned: 0,
                found: false,
            },
        };
        if !scan.found {
            scan.found = messages[scan.scanned.saturating_sub(1)..]
                .iter()
                .any(|message| {
                    message.text.contains(FENCE)
                    || message.parts.iter().any(|part| {
                        matches!(part, crate::ui::MessagePart::Text(text) if text.contains(FENCE))
                    })
                });
            scan.scanned = messages.len();
        }
        let found = scan.found;
        blocks.scan = Some(scan);
        found
    }

    pub(crate) fn begin_load(&self, owner: (u64, String, u64)) -> bool {
        let mut blocks = self.0.borrow_mut();
        if blocks.requested.as_ref() == Some(&owner) {
            return false;
        }
        blocks.requested = Some(owner);
        true
    }

    fn request(&self, key: &str, origin: Origin, source: Option<usize>) {
        let (hook, outgoing) = {
            let blocks = self.0.borrow();
            let Some(hook) = blocks.sync.clone() else {
                drop(blocks);
                self.fail(
                    key,
                    "Not saved: reconnect to save this scenario. Your edits are kept.",
                );
                return;
            };
            let (Some(live), Some(spec)) = (blocks.live.get(key), blocks.specs.get(key)) else {
                return;
            };
            let named = |prefix: &str, summary: &str| {
                format!("{prefix} {summary}")
                    .chars()
                    .take(64)
                    .collect::<String>()
            };
            let outgoing =
                match source {
                    None => Outgoing {
                        block: key.to_owned(),
                        origin,
                        from: None,
                        label: named("Saved", &result_summary(spec, &live.values)),
                        revision: live.revision,
                        content: bridge::snapshot(
                            spec,
                            &live.values,
                            &assembly::SceneState::from_inspection(&live.inspection),
                        ),
                    },
                    Some(number) => {
                        let Some(saved) = live.saved.iter().find(|saved| {
                            saved.number == number && saved.revision == live.revision
                        }) else {
                            return;
                        };
                        let prefix = if origin == Origin::Fork {
                            "Fork of"
                        } else {
                            "Restore of"
                        };
                        Outgoing {
                            block: key.to_owned(),
                            origin,
                            from: Some(saved.id.clone()),
                            label: named(prefix, &saved.summary),
                            revision: live.revision,
                            content: bridge::encode(&saved.values, &saved.scene),
                        }
                    }
                };
            (hook, outgoing)
        };
        self.0.borrow_mut().notices.remove(key);
        if outgoing.origin != Origin::Save {
            let mut blocks = self.0.borrow_mut();
            if blocks.awaiting.len() == 32 {
                blocks.awaiting.remove(0);
            }
            blocks
                .awaiting
                .push((key.to_owned(), outgoing.origin, outgoing.from.clone()));
        }
        hook(outgoing);
    }

    pub(crate) fn apply_remote(&self, key: &str, entries: Vec<Incoming>) -> usize {
        let mut guard = self.0.borrow_mut();
        let blocks = &mut *guard;
        let (Some(live), Some(spec)) = (blocks.live.get_mut(key), blocks.specs.get(key)) else {
            return 0;
        };
        let mut added = 0;
        for entry in entries {
            let from = entry.from.as_ref().and_then(|id| {
                live.saved
                    .iter()
                    .find(|saved| &saved.id == id)
                    .map(|saved| saved.number)
            });
            let wanted = blocks.awaiting.iter().position(|(owner, origin, source)| {
                owner == key && *origin == entry.origin && *source == entry.from
            });
            let fresh = live.absorb(
                spec,
                Saved {
                    id: entry.id,
                    number: 0,
                    revision: entry.revision,
                    values: entry.values,
                    summary: String::new(),
                    scene: entry.scene,
                    origin: entry.origin,
                    from,
                },
            );
            if !fresh {
                continue;
            }
            added += 1;
            if let Some(position) = wanted {
                blocks.awaiting.remove(position);
                if let Some(number) = live.saved.last().map(|saved| saved.number) {
                    live.apply(number);
                }
            }
        }
        if added > 0 {
            blocks.dirty.insert(key.to_owned());
        }
        added
    }

    pub(crate) fn undo(&self, key: &str) {
        self.with(key, |live, _| live.undo());
        self.touch(key);
    }

    pub(crate) fn reset(&self, key: &str, spec: &Spec) {
        self.with(key, |live, _| live.reset(spec));
        for input in &spec.inputs {
            self.cancel_entry(key, &input.id);
        }
        self.touch(key);
    }

    pub(crate) fn view_saved(&self, key: &str, number: Option<usize>) {
        self.with(key, |live, _| match number {
            Some(number) => {
                if live.saved.iter().any(|saved| saved.number == number) {
                    live.presenter.hint(motion::PREVIEW_MS);
                    live.inspecting = Some(number);
                }
            }
            None => {
                live.presenter.hint(motion::LIVE_MS);
                live.back_to_live()
            }
        });
    }

    pub(crate) fn restore(&self, key: &str, number: usize) {
        if self.remote() {
            self.request(key, Origin::Restore, Some(number));
            return;
        }
        self.with(key, |live, spec| live.restore(spec, number));
        self.touch(key);
    }

    pub(crate) fn fork(&self, key: &str, number: usize) {
        if self.remote() {
            self.request(key, Origin::Fork, Some(number));
            return;
        }
        self.with(key, |live, spec| live.fork(spec, number));
        self.touch(key);
    }

    pub(crate) fn pin_variant(&self, key: &str, number: usize) {
        let mut blocks = self.0.borrow_mut();
        let pins = blocks.pins.entry(key.to_owned()).or_default();
        if let Some(at) = pins.iter().position(|pinned| *pinned == number) {
            pins.remove(at);
            return;
        }
        if pins.len() == 2 {
            pins.remove(0);
        }
        pins.push(number);
    }

    pub(crate) fn pinned(&self, key: &str) -> Vec<usize> {
        let blocks = self.0.borrow();
        let Some(live) = blocks.live.get(key) else {
            return Vec::new();
        };
        blocks.pins.get(key).map_or_else(Vec::new, |pins| {
            pins.iter()
                .copied()
                .filter(|number| live.saved.iter().any(|saved| saved.number == *number))
                .collect()
        })
    }

    pub(crate) fn pinned_comparison(
        &self,
        key: &str,
    ) -> Option<(usize, usize, Vec<compare::Line>)> {
        let pins = self.pinned(key);
        let [left, right] = pins.as_slice() else {
            return None;
        };
        let blocks = self.0.borrow();
        let (live, spec) = (blocks.live.get(key)?, blocks.specs.get(key)?);
        let find = |number: usize| live.saved.iter().find(|saved| saved.number == number);
        let (a, b) = (find(*left)?, find(*right)?);
        Some((*left, *right, compare::lines(spec, &a.values, &b.values)))
    }

    pub(crate) fn variant_bars(&self, key: &str) -> HashMap<usize, Vec<f32>> {
        let blocks = self.0.borrow();
        let (Some(live), Some(spec)) = (blocks.live.get(key), blocks.specs.get(key)) else {
            return HashMap::new();
        };
        let saved: Vec<(usize, &State)> = live
            .saved
            .iter()
            .map(|saved| (saved.number, &saved.values))
            .collect();
        compare::bars(spec, &saved)
    }

    pub(crate) fn compare(&self, key: &str, number: usize) -> Vec<Changed> {
        self.with(key, |live, spec| live.compare(spec, number))
            .flatten()
            .unwrap_or_default()
    }

    pub(crate) fn saved_scene_label(&self, key: &str, number: usize) -> Option<String> {
        let blocks = self.0.borrow();
        let (live, spec) = (blocks.live.get(key)?, blocks.specs.get(key)?);
        let saved = live.saved.iter().find(|saved| saved.number == number)?;
        let part = saved
            .scene
            .selected
            .as_ref()
            .and_then(|selected| selected.as_deref())
            .and_then(|id| {
                spec.scene
                    .as_ref()?
                    .parts
                    .iter()
                    .find(|part| part.id == id)
                    .map(|part| part.label.clone())
            });
        let pct = saved
            .scene
            .explode
            .map(|explode| format!("{}%", (explode.clamp(0., 1.) * 100.).round() as i32));
        Some(match (part, pct) {
            (Some(part), Some(pct)) => format!("{part} · {pct}"),
            (Some(part), None) => part,
            (None, Some(pct)) => format!("Saved {number} · {pct}"),
            (None, None) => format!("Saved {number}"),
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Row {
    pub number: usize,
    pub revision: u32,
    pub label: String,
    pub summary: String,
}

impl Row {
    fn of(saved: &Saved) -> Self {
        let number = saved.number;
        let label = match (saved.origin, saved.from) {
            (Origin::Fork, Some(from)) => format!("Fork {number} of {from}"),
            (Origin::Restore, Some(from)) => format!("Restore {number} of {from}"),
            _ => format!("Saved {number}"),
        };
        Self {
            number,
            revision: saved.revision,
            label,
            summary: saved.summary.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Revisions {
    pub key: String,
    pub block: Option<ycoding_client::atelier::Block>,
    pub title: String,
    pub saved: Vec<Row>,
    pub live: String,
}

impl Store {
    pub(crate) fn board_line(&self, answer: &crate::atelier::AnswerBlock) -> String {
        let key = self.peek_key(&answer.message, answer.part, &answer.block);
        let blocks = self.0.borrow();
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
                Some(Revisions {
                    key: key.clone(),
                    block: blocks
                        .bindings
                        .get(key)
                        .map(|binding| ycoding_client::atelier::Block {
                            id: binding.block.clone(),
                            revision: live.revision,
                            state: ycoding_client::atelier::BlockState::Final,
                            spec: spec.clone(),
                            issue: None,
                        }),
                    title: spec.title.clone(),
                    saved: live.saved.iter().map(Row::of).collect(),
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

pub fn answer_tray(
    ui: &super::TranscriptUi,
    state: &crate::ui::State,
    palette: crate::presentation::ShellPalette,
) -> Option<gpui::Stateful<gpui::Div>> {
    let store = store(ui);
    let detached = store.detached_asks(state);
    block::detached_tray(&store, detached, palette)
}

pub fn record_submission(ui: &super::TranscriptUi, message: &str) {
    store(ui).submit_asks(message);
}

pub(crate) fn snapshot_asks(
    ui: &super::TranscriptUi,
) -> (Vec<Ask>, Vec<(String, crate::scenario_sync::Key)>) {
    let store = store(ui);
    let blocks = store.0.borrow();
    let asks = blocks.asks.clone();
    let mut bindings = Vec::new();
    for ask in &asks {
        if let Some(key) = blocks.bindings.get(&ask.block)
            && !bindings.iter().any(|(block, _)| block == &ask.block)
        {
            bindings.push((ask.block.clone(), key.clone()));
        }
    }
    (asks, bindings)
}

pub(crate) fn has_asks_for_session(ui: &super::TranscriptUi, session: &str) -> bool {
    let store = store(ui);
    let blocks = store.0.borrow();
    if blocks.session == session {
        return !blocks.asks.is_empty();
    }
    blocks.parked.iter().any(|(id, parked)| {
        id == session && parked.runtime == blocks.runtime && !parked.asks.is_empty()
    })
}

pub(crate) fn restore_stale_asks(
    ui: &super::TranscriptUi,
    session: &str,
    asks: Vec<Ask>,
    bindings: Vec<(String, crate::scenario_sync::Key)>,
    mark: Option<&str>,
) -> bool {
    if asks.is_empty() {
        return false;
    }
    let store = store(ui);
    let mut blocks = store.0.borrow_mut();
    let restored: Vec<Ask> = asks
        .into_iter()
        .map(|mut ask| {
            if let Some(mark) = mark {
                ask.stale = Some(mark.to_owned());
            }
            ask
        })
        .collect();
    if blocks.session == session {
        if !blocks.asks.is_empty() {
            return false;
        }
        for (block, key) in bindings {
            blocks.bindings.entry(block).or_insert(key);
        }
        blocks.asks = restored;
        return true;
    }
    let runtime = blocks.runtime.clone();
    let position = blocks
        .parked
        .iter()
        .position(|(id, parked)| id == session && parked.runtime == runtime);
    let parked = if let Some(index) = position {
        &mut blocks.parked[index].1
    } else {
        blocks.parked.push_back((
            session.to_owned(),
            Parked {
                runtime,
                ..Default::default()
            },
        ));
        &mut blocks.parked.back_mut().expect("pushed parked session").1
    };
    if !parked.asks.is_empty() {
        return false;
    }
    for (block, key) in bindings {
        parked.bindings.entry(block).or_insert(key);
    }
    parked.asks = restored;
    true
}

pub fn observe_runtime(ui: &super::TranscriptUi, state: &crate::ui::State) {
    let store = store(ui);
    {
        let mut blocks = store.0.borrow_mut();
        blocks.transcript = Some(ui.scroll().clone());
        blocks.streaming = state
            .chat
            .session
            .as_ref()
            .is_some_and(|session| session.running)
            || matches!(&state.chat.transcript, crate::ui::Read::Ready(messages) if messages.value.last().is_some_and(|message| message.streaming));
    }
    if let crate::ui::Read::Ready(messages) = &state.chat.transcript {
        store.observe_transcript(state.chat.selected_session.as_deref(), &messages.value);
    }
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
    store.runtime(&runtime);
}

pub(crate) fn forget_session(ui: &super::TranscriptUi, session: &str) {
    store(ui).purge_session(session);
}

pub(crate) fn prepare_answers<'a>(
    ui: &super::TranscriptUi,
    units: impl Iterator<Item = &'a crate::atelier::Unit>,
) {
    let store = store(ui);
    for unit in units.filter(|unit| !unit.blocks.is_empty()) {
        store.prepare_answers(&unit.blocks, &unit.source);
    }
}

impl Store {
    fn prepare_answers(&self, answers: &[crate::atelier::AnswerBlock], source: &str) {
        let compiled = ycoding_client::atelier::compile(source);
        for answer in answers {
            if let Some(block) = compiled.block(&answer.block) {
                let key = self.key_for(&answer.message, answer.part, &answer.block);
                self.prepare(&key, &block.spec, block.revision);
            }
        }
    }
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

#[derive(gpui::IntoElement)]
struct TimelineInspector {
    store: Store,
    key: String,
    block: Block,
    palette: crate::presentation::ShellPalette,
    title: String,
}

impl gpui::RenderOnce for TimelineInspector {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl gpui::IntoElement {
        use super::SceneProbe;
        use gpui::{FontWeight, InteractiveElement, ParentElement, Styled, div, px, rgb};
        use ycoding_client::atelier::spec::Property;
        let p = self.palette;
        let spec = &self.block.spec;
        let revision = self.block.revision;
        self.store.prepare(&self.key, spec, revision);
        let viewing = self.store.viewing(&self.key).is_some();
        let (values, _) = self.store.values(&self.key);
        let evaluation = eval::evaluate(spec, &values);
        let (shown, moving) = self.store.present(
            &self.key,
            &values,
            motion::now_ms(),
            crate::gpui_view::frame_motion(),
        );
        if moving {
            window.request_animation_frame();
        }
        let built = spec.scene.as_ref().and_then(|_| {
            self.store.built(&self.key, revision, &shown, || {
                scene::build(
                    spec,
                    &shown,
                    &eval::evaluate(spec, &shown),
                    [
                        (p.accent_graphic >> 16) as u8,
                        (p.accent_graphic >> 8) as u8,
                        p.accent_graphic as u8,
                    ],
                    &self.store.meshes(),
                )
            })
        });
        let dial = built.as_ref().and_then(|built| {
            let part = spec.views.iter().find_map(|view| {
                let ViewBody::Values { items } = &view.body else {
                    return None;
                };
                items.iter().find_map(|id| {
                    spec.bindings.iter().find_map(|binding| {
                        (binding.property == Property::Label && &binding.node == id)
                            .then_some(&binding.part)
                    })
                })
            })?;
            built.assembly.dial(part)?;
            Some((built.clone(), part.clone()))
        });
        let block_view = BlockView {
            store: self.store.clone(),
            key: self.key.clone(),
            block: self.block.clone(),
            palette: p,
            stale: false,
        };
        let stage = built.map(|built| {
            let focus = window
                .use_keyed_state(format!("scene-focus-{}", self.key), cx, |_, cx| {
                    cx.focus_handle().tab_stop(true)
                })
                .read(cx)
                .clone();
            div()
                .w(px(260.))
                .flex_none()
                .child(viewport::viewport(&block_view, built, 132., focus))
        });
        let slider = spec.inputs.iter().find_map(|input| match &input.control {
            Control::Slider { min, max, step, .. } => Some((input, *min, *max, *step)),
            _ => None,
        });
        let control = slider.map(|(input, min, max, step)| {
            let shown_value =
                eval::display(spec, &values, &evaluation, &input.id).unwrap_or_default();
            let shown_value =
                block::mapped_display(spec, &values, &evaluation, &input.id).unwrap_or(shown_value);
            let current = match values.get(&input.id) {
                Some(Value::Number(value)) => *value,
                _ => min,
            };
            let value_id = format!("value-{}-{}={shown_value}", self.key, input.id);
            let set = {
                let (store, key, id, spec) = (
                    self.store.clone(),
                    self.key.clone(),
                    input.id.clone(),
                    spec.clone(),
                );
                move |value: f64| {
                    if !viewing {
                        store.set_direct(&key, &spec, &id, Value::Number(value));
                    }
                }
            };
            let nudge = {
                let set = set.clone();
                move |delta: controls::Step| {
                    let next = match delta {
                        controls::Step::Down => current - step,
                        controls::Step::Up => current + step,
                        controls::Step::PageDown => current - step * 10.,
                        controls::Step::PageUp => current + step * 10.,
                        controls::Step::Start => min,
                        controls::Step::End => max,
                    };
                    set(next);
                }
            };
            let drag = set;
            let (minus, plus) = (nudge.clone(), nudge.clone());
            let btn = |prefix: &str, text: &str, help: String, run: Rc<dyn Fn(&mut gpui::App)>| {
                crate::gpui_host::shell::text_action(
                    super::action_button_with_context(
                        format!("{prefix}-{}-{}", self.key, input.id),
                        text.to_owned(),
                        help,
                        None,
                        run,
                    ),
                    p,
                )
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(rgb(p.secondary_ink))
                                .child(crate::view::safe_text(&input.label)),
                        )
                        .child(
                            div()
                                .scene_probe(&value_id)
                                .id(value_id.clone())
                                .debug_selector(move || value_id)
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(p.ink))
                                .child(crate::view::safe_text(&shown_value)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(btn(
                            "less",
                            "−",
                            format!("Decrease {}", crate::view::safe_text(&input.label)),
                            Rc::new(move |cx| {
                                minus(controls::Step::Down);
                                cx.refresh_windows();
                            }),
                        ))
                        .child(div().flex_1().min_w_0().child(controls::track(
                            controls::Track {
                                id: format!("slider-{}-{}", self.key, input.id),
                                label: crate::view::safe_text(&input.label),
                                value_text: shown_value.clone(),
                                value: current,
                                range: (min, max, step),
                                fraction: if max > min {
                                    ((current - min) / (max - min)) as f32
                                } else {
                                    0.
                                },
                                stops: vec![],
                                disabled: viewing,
                                set: Rc::new(move |fraction, _, _| {
                                    drag(min + (max - min) * f64::from(fraction));
                                }),
                                nudge: Rc::new(move |delta, _, _| nudge(delta)),
                            },
                            p,
                            window,
                            cx,
                        )))
                        .child(btn(
                            "more",
                            "+",
                            format!("Increase {}", crate::view::safe_text(&input.label)),
                            Rc::new(move |cx| {
                                plus(controls::Step::Up);
                                cx.refresh_windows();
                            }),
                        )),
                )
        });
        let save = (!viewing).then(|| {
            let (store, key) = (self.store.clone(), self.key.clone());
            crate::gpui_host::shell::text_action(
                super::action_button_with_context(
                    format!("save-{}", self.key),
                    "Save to Board".to_owned(),
                    format!("Save to Board: {}", crate::view::safe_text(&spec.title)),
                    None,
                    Rc::new(move |cx| {
                        store.save(&key);
                        cx.refresh_windows();
                    }),
                ),
                p,
            )
        });
        let dial_id = format!("value-dial-{}", self.key);
        let inspector_id = format!("timeline-inspector-{}", self.key);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(px(8.))
            .bg(rgb(p.sheet))
            .border_1()
            .border_color(rgb(p.divider))
            .child(
                div()
                    .scene_probe(&inspector_id)
                    .id(inspector_id.clone())
                    .debug_selector(move || inspector_id)
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.secondary_ink))
                    .child(crate::view::safe_text(&if viewing {
                        format!("Snapshot preview · {}", self.title)
                    } else {
                        format!("Live view · {}", self.title)
                    })),
            )
            .child(
                div().flex().items_start().gap_3().children(stage).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .children(dial.map(|(built, part)| {
                                    div()
                                        .scene_probe(&dial_id)
                                        .id(dial_id.clone())
                                        .debug_selector(move || dial_id)
                                        .child(viewport::dial(
                                            self.store.clone(),
                                            self.key.clone(),
                                            built,
                                            part,
                                            p,
                                            54.,
                                        ))
                                }))
                                .children(save),
                        )
                        .children(control),
                ),
            )
    }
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
            let viewing = store.viewing(&revisions.key);
            let rows = revisions.saved.iter().map(|row| {
                let number = row.number;
                let act = |name: &str, text: &'static str, help: String, run: fn(&Store, &str, usize), open: bool| {
                    let (store, key, open_focus) = (store.clone(), revisions.key.clone(), open_focus.clone());
                    crate::gpui_host::shell::text_action(
                        super::action_button_with_context(
                            format!("timeline-{name}-{}-{number}", revisions.key),
                            text,
                            help,
                            None,
                            std::rc::Rc::new(move |cx| {
                                run(&store, &key, number);
                                if open {
                                    open_focus();
                                }
                                cx.refresh_windows();
                            }),
                        ),
                        palette,
                    )
                };
                let id = format!("timeline-saved-{}-{number}={}", revisions.key, row.summary);
                let differences = (viewing == Some(number)).then(|| {
                    store
                        .compare(&revisions.key, number)
                        .into_iter()
                        .map(|change| {
                            let line = format!("{} · {} → {}", change.label, change.saved, change.live);
                            let id = format!("timeline-compare-{}-{number}={line}", revisions.key);
                            div()
                                .scene_probe(&id)
                                .id(id.clone())
                                .debug_selector(move || id)
                                .text_size(px(12.))
                                .text_color(rgb(palette.secondary_ink))
                                .child(crate::view::safe_text(&line))
                        })
                        .collect::<Vec<_>>()
                });
                div()
                    .flex()
                    .flex_col()
                    .child(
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
                                    .child(crate::view::safe_text(&format!(
                                        "{} · r{} · {}",
                                        row.label, row.revision, row.summary
                                    ))),
                            )
                            .child(act(
                                "inspect",
                                "Inspect in Focus",
                                format!("Inspect saved scenario {number} in Focus without changing the live scenario"),
                                |s, k, n| s.view_saved(k, Some(n)),
                                true,
                            ))
                            .child(act(
                                "compare",
                                "Compare",
                                format!("Compare saved scenario {number} with the live scenario"),
                                |s, k, n| s.view_saved(k, Some(n)),
                                false,
                            ))
                            .child(act(
                                "restore",
                                "Restore",
                                format!("Restore saved scenario {number} as a new revision and keep the original"),
                                Store::restore,
                                false,
                            ))
                            .child(act(
                                "fork",
                                "Fork",
                                format!("Fork a new branch from saved scenario {number}"),
                                Store::fork,
                                false,
                            )),
                    )
                    .children(differences.into_iter().flatten())
            });
            let back = viewing.map(|_| {
                let (store, key) = (store.clone(), revisions.key.clone());
                crate::gpui_host::shell::text_action(
                    super::action_button_with_context(
                        format!("timeline-back-{}", revisions.key),
                        "Back to live",
                        "Leave the preview and return to the live scenario".into(),
                        None,
                        std::rc::Rc::new(move |cx| {
                            store.view_saved(&key, None);
                            cx.refresh_windows();
                        }),
                    ),
                    palette,
                )
            });
            let live = format!("timeline-live-{}={}", revisions.key, revisions.live);
            let inspector = revisions.block.clone().map(|block| TimelineInspector {
                store: store.clone(),
                key: revisions.key.clone(),
                block,
                palette,
                title: revisions.title.clone(),
            });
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
                        .gap_2()
                        .children(inspector)
                        .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .p_2()
                        .rounded(px(8.))
                        .bg(rgb(palette.sheet))
                        .border_1()
                        .border_color(rgb(palette.divider))
                        .text_size(px(13.))
                        .text_color(rgb(palette.ink))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(crate::view::safe_text(&if revisions.saved.is_empty() {
                                    format!("Live scenario · {}", revisions.title)
                                } else {
                                    format!("Saved scenarios · {} · stored on this device", revisions.title)
                                })),
                        )
                        .children(rows)
                        .child(
                            div()
                                .scene_probe(&live)
                                .id(live.clone())
                                .debug_selector(move || live)
                                .text_color(rgb(palette.current_ink))
                                .child(crate::view::safe_text(&format!("Live · {}", revisions.live))),
                        )
                        .children(back),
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

    fn flat(rows: Vec<Row>) -> Vec<(usize, u32, String)> {
        rows.into_iter()
            .map(|row| (row.number, row.revision, row.summary))
            .collect()
    }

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
            flat(relaunched.saved("msg_a-cooler")),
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

    #[test]
    fn scene_state_persists_previews_and_restores_across_relaunch() {
        let tower_md = concat!(
            "```ycoding-ui\n",
            r#"{"v":2,"op":"create","id":"tower","kind":"assembly","title":"Tower","fallback":"Two-part tower.","inputs":[],"nodes":[],"scene":{"units":"mm","parts":[{"id":"base","label":"Base","shape":{"type":"box","size":[10,10,10]},"tone":"metal"},{"id":"cap","label":"Cap","shape":{"type":"box","size":[6,4,6]},"position":[0,7,0],"tone":"glass"}]},"views":[{"id":"model","type":"scene","selected":"base"}]}"#,
            "\n```",
        );
        let spec = compile(tower_md).block("tower").unwrap().spec.clone();
        let directory = std::env::temp_dir().join(format!(
            "ycoding-scene-scenarios-{}-{}",
            std::process::id(),
            line!()
        ));
        let path = directory.join("scenarios.json");
        let open = || {
            let store = Store::default();
            store.attach(path.clone());
            store.runtime("own");
            store.enter("ses_scene");
            store.prepare("msg_t-tower", &spec, 1);
            store
        };
        let saved_cam = raster::Camera {
            target: [0.5, 1.0, -0.25],
            distance: 9.5,
            yaw: -1.1,
            pitch: 0.6,
            field_of_view: raster::FIELD_OF_VIEW,
        };
        let first = open();
        first.select("msg_t-tower", Some("cap".into()));
        first.hide_part("msg_t-tower", "base");
        first.with("msg_t-tower", |live, _| {
            live.inspection.isolated = true;
            live.inspection.explode = 0.35;
            live.inspection.camera = Some(saved_cam);
        });
        first.save("msg_t-tower");
        first.with("msg_t-tower", |live, _| {
            live.inspection = Inspection {
                explode: 0.9,
                ..Inspection::default()
            };
        });
        first.flush();
        drop(first);

        let relaunched = open();
        assert_eq!(
            relaunched.inspection("msg_t-tower").selected.as_deref(),
            Some("base")
        );
        assert!(relaunched.inspection("msg_t-tower").explode.abs() < 1e-6);
        relaunched.view_saved("msg_t-tower", Some(1));
        let preview = relaunched.inspection("msg_t-tower");
        assert_eq!(preview.selected.as_deref(), Some("cap"));
        assert!(preview.hidden.contains("base"));
        assert!(preview.isolated);
        assert!((preview.explode - 0.35).abs() < 1e-6);
        assert_eq!(preview.camera, Some(saved_cam));
        relaunched.view_saved("msg_t-tower", None);
        assert_eq!(
            relaunched.inspection("msg_t-tower").selected.as_deref(),
            Some("base")
        );
        assert_eq!(relaunched.inspection("msg_t-tower").camera, None);
        relaunched.restore("msg_t-tower", 1);
        let restored = relaunched.inspection("msg_t-tower");
        assert_eq!(restored.selected.as_deref(), Some("cap"));
        assert!(restored.hidden.contains("base"));
        assert!(restored.isolated);
        assert!((restored.explode - 0.35).abs() < 1e-6);
        assert_eq!(restored.camera, Some(saved_cam));
        let _ = std::fs::remove_dir_all(directory);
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
                        [0; 3],
                        &HashMap::new()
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
                flat(reopened.saved("msg_a-cooler")),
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
        assert_eq!(flat(store.saved("msg_a-cooler")), frozen);
        let revisions = store.revisions();
        assert_eq!(flat(revisions[0].saved.clone()), frozen);
        assert_eq!(revisions[0].live, "71.8 degC · 80 W · 75 % · 60 s");
        store.flush();
        drop(store);
        let reopened = reopen(&path, &patched, 2);
        assert_eq!(flat(reopened.saved("msg_a-cooler")), frozen);
        assert_eq!(flat(reopened.revisions()[0].saved.clone()), frozen);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn board_and_timeline_read_the_same_live_and_saved_scenario() {
        let spec = compile(COOLER).block("cooler").unwrap().spec.clone();
        let store = Store::default();
        store.prepare("msg_a-cooler", &spec, 1);
        let unsaved = store.revisions();
        assert_eq!(unsaved.len(), 1);
        assert!(unsaved[0].saved.is_empty());
        assert_eq!(unsaved[0].live, "60.5 °C · 60 W · 60 % · 60 s");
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
            flat(revisions[0].saved.clone()),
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

    fn serving(path: Option<&std::path::Path>, spec: &Spec) -> (Store, Rc<RefCell<Vec<Outgoing>>>) {
        let store = Store::default();
        if let Some(path) = path {
            store.attach(path.to_owned());
        }
        store.runtime("own");
        store.enter("ses_one");
        store.serve_remote();
        store.prepare("msg_a-cooler", spec, 1);
        let sent = Rc::new(RefCell::new(Vec::new()));
        let log = sent.clone();
        store.link(Some(Rc::new(move |outgoing| {
            log.borrow_mut().push(outgoing)
        })));
        (store, sent)
    }

    fn echo(sent: &Outgoing, id: &str) -> Incoming {
        let (values, scene) = bridge::decode(&sent.content).unwrap();
        Incoming {
            id: id.into(),
            origin: sent.origin,
            from: sent.from.clone(),
            revision: sent.revision,
            values,
            scene,
        }
    }

    #[test]
    fn a_connected_session_saves_only_what_the_server_returns() {
        let spec = compile(COOLER).block("cooler").unwrap().spec.clone();
        let (store, sent) = serving(None, &spec);
        store.set("msg_a-cooler", &spec, "power", Value::Number(80.));
        store.save("msg_a-cooler");
        assert!(
            store.saved("msg_a-cooler").is_empty(),
            "nothing is saved locally"
        );
        assert_eq!(sent.borrow().len(), 1);
        let first = sent.borrow()[0].clone();
        assert_eq!(first.origin, Origin::Save);
        let key = crate::scenario_sync::Key {
            message: "msg_a".into(),
            part: 0,
            block: "cooler".into(),
        };
        let change = bridge::change(&first, key, 1, 1, "ses_a".into()).unwrap();
        let crate::scenario_sync::Operation::Save { content, .. } = change.operation else {
            panic!()
        };
        assert_eq!(content["result"]["id"], "temp");
        assert_eq!(content["result"]["label"], "CPU temperature");
        assert!(content["result"]["value"].as_str().unwrap().ends_with("°C"));
        assert!(content["result"]["amount"].is_number());
        assert_eq!(content["inputs"][1]["label"], "CPU power");
        assert_eq!(content["inputs"][1]["text"], "80 W");
        assert!(first.label.starts_with("Saved ") && first.label.chars().count() <= 64);
        assert_eq!(
            store.apply_remote("msg_a-cooler", vec![echo(&first, "scn_1")]),
            1
        );
        assert_eq!(
            store.apply_remote("msg_a-cooler", vec![echo(&first, "scn_1")]),
            0,
            "acknowledgement and event converge"
        );
        assert_eq!(flat(store.saved("msg_a-cooler")).len(), 1);
    }

    #[test]
    fn fork_and_restore_ask_the_server_then_adopt_only_their_own_entry() {
        let spec = compile(COOLER).block("cooler").unwrap().spec.clone();
        let (store, sent) = serving(None, &spec);
        store.set("msg_a-cooler", &spec, "power", Value::Number(80.));
        store.save("msg_a-cooler");
        let first = sent.borrow()[0].clone();
        store.apply_remote("msg_a-cooler", vec![echo(&first, "scn_1")]);
        store.set("msg_a-cooler", &spec, "power", Value::Number(120.));
        store.restore("msg_a-cooler", 1);
        store.restore("msg_a-cooler", 99);
        assert_eq!(sent.borrow().len(), 2, "an unknown snapshot sends nothing");
        let asked = sent.borrow()[1].clone();
        assert_eq!(
            (asked.origin, asked.from.as_deref()),
            (Origin::Restore, Some("scn_1"))
        );
        assert_eq!(
            flat(store.saved("msg_a-cooler")).len(),
            1,
            "no local append"
        );
        let other_client = Incoming {
            id: "scn_other".into(),
            origin: Origin::Restore,
            from: Some("scn_9".into()),
            ..echo(&asked, "scn_other")
        };
        store.apply_remote("msg_a-cooler", vec![other_client]);
        let live = store.values("msg_a-cooler").0;
        assert_eq!(
            live.get("power"),
            Some(&Value::Number(120.)),
            "another client's restore leaves this live state alone"
        );
        store.apply_remote("msg_a-cooler", vec![echo(&asked, "scn_2")]);
        let live = store.values("msg_a-cooler").0;
        assert_eq!(
            live.get("power"),
            Some(&Value::Number(80.)),
            "its own restore is adopted"
        );
        assert_eq!(flat(store.saved("msg_a-cooler")).len(), 3);
    }

    #[test]
    fn a_disconnected_client_sends_nothing_and_saves_nothing() {
        let spec = compile(COOLER).block("cooler").unwrap().spec.clone();
        let (store, sent) = serving(None, &spec);
        store.link(None);
        store.save("msg_a-cooler");
        assert!(sent.borrow().is_empty());
        assert!(store.saved("msg_a-cooler").is_empty());
    }

    #[test]
    fn local_saved_arrays_stay_recoverable_but_never_canonical_for_a_connected_session() {
        let spec = compile(COOLER).block("cooler").unwrap().spec.clone();
        let path = scenario_file("recoverable");
        let local = reopen(&path, &spec, 1);
        local.set("msg_a-cooler", &spec, "power", Value::Number(80.));
        local.save("msg_a-cooler");
        local.flush();
        drop(local);
        let (connected, _) = serving(Some(&path), &spec);
        assert!(connected.saved("msg_a-cooler").is_empty());
        connected.set("msg_a-cooler", &spec, "fan", Value::Number(75.));
        connected.flush();
        drop(connected);
        let again = reopen(&path, &spec, 1);
        assert_eq!(
            flat(again.saved("msg_a-cooler")).len(),
            1,
            "the earlier local save survived"
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn identical_block_ids_in_two_parts_keep_separate_scenario_keys_and_the_first_keeps_the_legacy_key()
     {
        let store = Store::default();
        let first = store.key_for("msg_a", 1, "cooler");
        let second = store.key_for("msg_a", 3, "cooler");
        assert_eq!(first, "msg_a-cooler", "the persisted legacy key is kept");
        assert_ne!(first, second);
        assert_eq!(
            store.key_for("msg_a", 3, "cooler"),
            second,
            "stable on every render"
        );
        assert_eq!(store.key_for("msg_a", 1, "cooler"), first);
        assert_eq!(store.binding(&first).map(|key| key.part), Some(1));
        assert_eq!(store.binding(&second).map(|key| key.part), Some(3));
        assert_eq!(store.peek_key("msg_a", 3, "cooler"), second);
        assert_eq!(store.key_for("msg_b", 3, "cooler"), "msg_b-cooler");
    }

    #[test]
    fn an_offline_save_explains_itself_and_keeps_the_local_edit() {
        let spec = compile(COOLER).block("cooler").unwrap().spec.clone();
        let (store, sent) = serving(None, &spec);
        store.set("msg_a-cooler", &spec, "power", Value::Number(80.));
        store.link(None);
        store.save("msg_a-cooler");
        assert!(sent.borrow().is_empty());
        assert!(store.saved("msg_a-cooler").is_empty());
        let note = store
            .notice("msg_a-cooler")
            .expect("a truthful failure is shown");
        assert!(note.contains("reconnect") && note.contains("edits are kept"));
        assert_eq!(
            store.values("msg_a-cooler").0.get("power"),
            Some(&Value::Number(80.))
        );
        let log = sent.clone();
        store.link(Some(Rc::new(move |outgoing| {
            log.borrow_mut().push(outgoing)
        })));
        store.save("msg_a-cooler");
        assert_eq!(sent.borrow().len(), 1);
        assert_eq!(
            store.notice("msg_a-cooler"),
            None,
            "a sent request clears the note"
        );
    }

    #[test]
    fn pinning_two_saved_variants_builds_a_side_by_side_comparison_and_a_third_pin_replaces_the_oldest()
     {
        let spec = compile(COOLER).block("cooler").unwrap().spec.clone();
        let store = Store::default();
        store.enter("ses_one");
        store.prepare("msg_a-cooler", &spec, 1);
        for power in [40., 80., 120.] {
            store.set("msg_a-cooler", &spec, "power", Value::Number(power));
            store.save("msg_a-cooler");
        }
        assert!(store.pinned_comparison("msg_a-cooler").is_none());
        store.pin_variant("msg_a-cooler", 1);
        assert!(
            store.pinned_comparison("msg_a-cooler").is_none(),
            "one pin is not a comparison"
        );
        store.pin_variant("msg_a-cooler", 3);
        let (left, right, lines) = store.pinned_comparison("msg_a-cooler").unwrap();
        assert_eq!((left, right), (1, 3));
        let power = lines.iter().find(|line| line.label == "CPU power").unwrap();
        assert_eq!(
            (power.left.as_str(), power.right.as_str(), power.ratio),
            ("40 W", "120 W", Some(3.))
        );
        store.pin_variant("msg_a-cooler", 2);
        assert_eq!(store.pinned("msg_a-cooler"), [3, 2]);
        store.pin_variant("msg_a-cooler", 2);
        assert_eq!(store.pinned("msg_a-cooler"), [3]);
        store.pin_variant("msg_a-cooler", 99);
        assert_eq!(
            store.pinned("msg_a-cooler"),
            [3],
            "a number that is not saved never counts"
        );
        let bars = store.variant_bars("msg_a-cooler");
        assert_eq!(bars.len(), 3);
        assert!(bars[&1][0] < bars[&3][0]);
    }
    const LENS: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/lens.md");

    fn lens_f4() -> String {
        let slider = "\"label\":\"Aperture stop\",\"min\":0,\"max\":19,\"step\":1,\"default\":4";
        let everyday = "{\"id\":\"everyday\",\"label\":\"Everyday\",\"values\":{\"stop\":4,";
        assert!(LENS.contains(slider) && LENS.contains(everyday));
        LENS.replacen(slider, &slider.replace("\"default\":4", "\"default\":7"), 1)
            .replacen(everyday, &everyday.replace("\"stop\":4", "\"stop\":7"), 1)
    }

    fn turn(id: &str, from_user: bool) -> crate::ui::Message {
        crate::ui::Message {
            id: id.into(),
            created: 1,
            streaming: false,
            author: if from_user { "You" } else { "Agent" }.into(),
            text: "Set aperture to f/4".into(),
            from_user,
            delivery: crate::ui::DeliveryStatus::Sent,
            parts: vec![],
            rating: None,
        }
    }

    struct Lens {
        store: Store,
        source: Block,
        reply: Block,
        key: String,
    }

    fn lens(session: &str) -> Lens {
        let (source, reply) = (
            compile(LENS).block("lens").unwrap().clone(),
            compile(&lens_f4()).block("lens").unwrap().clone(),
        );
        let store = Store::default();
        store.enter(session);
        let key = store.key_for("msg_a", 0, "lens");
        store.prepare(&key, &source.spec, source.revision);
        store.set(&key, &source.spec, "rays", Value::Bool(true));
        store.select(&key, Some("front-element".into()));
        Lens {
            store,
            source,
            reply,
            key,
        }
    }

    #[test]
    fn a_scene_selected_part_opens_chosen_and_escape_or_a_new_choice_survives_revisions() {
        let block = compile(LENS).block("lens").unwrap().clone();
        let store = Store::default();
        store.enter("ses_one");
        store.prepare("k", &block.spec, 1);
        assert_eq!(store.inspection("k").selected.as_deref(), Some("iris"));

        store.prepare("k", &block.spec, 2);
        assert_eq!(
            store.inspection("k").selected.as_deref(),
            Some("iris"),
            "an untouched revision keeps the opening choice"
        );

        store.select("k", None);
        store.set("k", &block.spec, "rays", Value::Bool(true));
        store.prepare("k", &block.spec, 3);
        assert_eq!(store.inspection("k").selected, None, "Escape stays cleared");

        store.select("k", Some("front-element".into()));
        store.prepare("k", &block.spec, 4);
        assert_eq!(
            store.inspection("k").selected.as_deref(),
            Some("front-element"),
            "a new choice survives the next revision"
        );
    }

    #[test]
    fn the_timeline_opened_cold_shows_the_live_scenario_of_an_answer_never_rendered() {
        let store = Store::default();
        store.enter("ses_one");
        assert!(store.revisions().is_empty());
        let answer = crate::atelier::AnswerBlock {
            message: "msg_a".into(),
            part: 0,
            block: "lens".into(),
            title: "lens".into(),
            scenario: String::new(),
        };
        store.prepare_answers(&[answer], LENS);
        let revisions = store.revisions();
        assert_eq!(revisions.len(), 1);
        assert_eq!(revisions[0].key, "msg_a-lens");
        assert!(revisions[0].saved.is_empty());
        assert!(revisions[0].live.contains("2.8"), "{}", revisions[0].live);
    }

    #[test]
    fn the_timeline_revisions_carry_the_whole_block_so_the_inspector_is_the_one_live_scene() {
        let block = compile(LENS).block("lens").unwrap().clone();
        let store = Store::default();
        store.enter("ses_one");
        let answer = crate::atelier::AnswerBlock {
            message: "msg_a".into(),
            part: 0,
            block: "lens".into(),
            title: "lens".into(),
            scenario: String::new(),
        };
        store.prepare_answers(&[answer.clone(), answer], LENS);
        let revisions = store.revisions();
        assert_eq!(
            revisions.len(),
            1,
            "a repeated answer is one inspector, not two scenes"
        );
        let carried = revisions[0].block.as_ref().expect("block");
        assert_eq!(
            (carried.id.as_str(), carried.revision),
            ("lens", block.revision)
        );
        assert_eq!(carried.spec, block.spec);
    }

    #[test]
    fn a_stop_index_that_selects_an_f_number_reads_as_that_f_number() {
        let spec = compile(LENS).block("lens").unwrap().spec.clone();
        let shown = |stop: f64| {
            let values =
                eval::set(&spec, &eval::defaults(&spec), "stop", Value::Number(stop)).unwrap();
            let evaluation = eval::evaluate(&spec, &values);
            block::mapped_display(&spec, &values, &evaluation, "stop")
        };
        assert_eq!(shown(4.).as_deref(), Some("f-number 2.8"));
        assert_eq!(shown(13.).as_deref(), Some("f-number 8.0"));
        let values = eval::defaults(&spec);
        let evaluation = eval::evaluate(&spec, &values);
        assert_eq!(
            block::mapped_display(&spec, &values, &evaluation, "distance"),
            None,
            "an input no lookup reads keeps its own value"
        );
    }

    #[test]
    fn the_timeline_shows_the_live_scenario_before_anything_is_saved() {
        let block = compile(LENS).block("lens").unwrap().clone();
        let store = Store::default();
        store.prepare("k", &block.spec, 1);
        let revisions = store.revisions();
        assert_eq!(revisions.len(), 1);
        assert!(revisions[0].saved.is_empty());
        assert!(revisions[0].live.contains("2.8"), "{}", revisions[0].live);
    }

    fn lens_default() -> Option<String> {
        Live::new(&compile(LENS).block("lens").unwrap().spec, 1).initial
    }

    fn follow(lens: &Lens, session: &str, prompt: &str, reply: &str) -> String {
        lens.store.observe_transcript(
            Some(session),
            &[
                turn("msg_q", true),
                turn("msg_a", false),
                turn(prompt, true),
                turn(reply, false),
            ],
        );
        let key = lens.store.key_for(reply, 0, "lens");
        lens.store
            .prepare(&key, &lens.reply.spec, lens.reply.revision);
        key
    }

    fn shown(lens: &Lens, key: &str) -> (Value, Value, Option<String>) {
        let (values, _) = lens.store.values(key);
        (
            values["stop"],
            values["rays"],
            lens.store.inspection(key).selected,
        )
    }

    #[test]
    fn the_submitted_chips_carry_the_selected_front_element_and_touched_rays_into_the_reply_with_its_own_f4_default()
     {
        let lens = lens("ses_one");
        lens.store.ask_scenario(&lens.key, &lens.source);
        lens.store
            .ask_part(&lens.key, &lens.source, "front-element");
        lens.store.submit_asks("msg_t");
        assert!(lens.store.asks().is_empty());
        let key = follow(&lens, "ses_one", "msg_t", "msg_r");
        assert_eq!(
            shown(&lens, &key),
            (
                Value::Number(7.),
                Value::Bool(true),
                Some("front-element".into())
            )
        );
        assert_eq!(
            shown(&lens, &lens.key),
            (
                Value::Number(4.),
                Value::Bool(true),
                Some("front-element".into())
            ),
            "the source keeps its own state"
        );
    }

    #[test]
    fn a_reply_to_another_message_a_removed_chip_or_another_session_inherits_nothing() {
        let plain = (Value::Number(7.), Value::Bool(false), lens_default());

        let lens_a = lens("ses_one");
        lens_a.store.ask_scenario(&lens_a.key, &lens_a.source);
        lens_a
            .store
            .ask_part(&lens_a.key, &lens_a.source, "front-element");
        lens_a.store.submit_asks("msg_t");
        let key = follow(&lens_a, "ses_one", "msg_later", "msg_r");
        assert_eq!(
            shown(&lens_a, &key),
            plain,
            "a later prompt is not the submitted one"
        );

        let lens_b = lens("ses_one");
        lens_b.store.ask_scenario(&lens_b.key, &lens_b.source);
        lens_b
            .store
            .ask_part(&lens_b.key, &lens_b.source, "front-element");
        lens_b.store.submit_asks("msg_t");
        lens_b.store.enter("ses_two");
        let key = follow(&lens_b, "ses_two", "msg_t", "msg_r");
        assert_eq!(
            shown(&lens_b, &key),
            plain,
            "another session never inherits"
        );

        let lens_c = lens("ses_one");
        lens_c.store.ask_scenario(&lens_c.key, &lens_c.source);
        lens_c
            .store
            .ask_part(&lens_c.key, &lens_c.source, "front-element");
        let part = lens_c
            .store
            .asks()
            .into_iter()
            .find(|ask| ask.key.ends_with("/part"))
            .unwrap();
        lens_c.store.remove_ask(&part.key);
        lens_c.store.submit_asks("msg_t");
        let key = follow(&lens_c, "ses_one", "msg_t", "msg_r");
        assert_eq!(
            shown(&lens_c, &key),
            (Value::Number(7.), Value::Bool(true), lens_default()),
            "only the submitted scenario chip carries; the removed part chip does not"
        );

        let lens_d = lens("ses_one");
        lens_d.store.ask_scenario(&lens_d.key, &lens_d.source);
        lens_d.store.clear_asks();
        lens_d.store.submit_asks("msg_t");
        let key = follow(&lens_d, "ses_one", "msg_t", "msg_r");
        assert_eq!(
            shown(&lens_d, &key),
            plain,
            "cleared chips are never submitted"
        );
    }

    #[test]
    fn retry_update_invokes_wired_hook_and_falls_back_to_notice_when_unwired() {
        let store = Store::default();
        store.retry_update("msg_45-bike");
        assert!(
            store
                .notice("msg_45-bike")
                .is_some_and(|text| text.contains("Retry"))
        );

        let seen: Rc<RefCell<Vec<String>>> = Rc::default();
        let captured = seen.clone();
        store.set_retry_hook(Some(Rc::new(move |key| {
            captured.borrow_mut().push(key.to_owned());
        })));
        store.retry_update("msg_45-bike");
        assert_eq!(seen.borrow().as_slice(), &["msg_45-bike"]);
        assert!(store.notice("msg_45-bike").is_none());
    }

    #[test]
    fn an_unsent_part_follows_its_session_but_not_another_runtime_or_a_purge() {
        let lens = lens("ses_one");
        let store = lens.store;
        store.runtime("own");
        store.ask_part(&lens.key, &lens.source, "front-element");
        let draft = store.answer_context();
        assert!(!draft.is_empty());
        store.enter("ses_two");
        assert!(store.answer_context().is_empty());
        store.enter("ses_one");
        assert_eq!(store.answer_context(), draft);
        store.runtime("shared");
        assert!(store.answer_context().is_empty());
        store.runtime("own");
        assert_eq!(store.answer_context(), draft);
        store.enter("ses_two");
        store.purge_session("ses_one");
        store.enter("ses_one");
        assert!(store.answer_context().is_empty());
    }

    #[test]
    fn stale_ask_is_retained_and_not_submitted_when_revision_or_part_changes() {
        let lens_rev = lens("ses_one");
        lens_rev
            .store
            .ask_part(&lens_rev.key, &lens_rev.source, "front-element");
        let next = lens_rev.source.spec.clone();
        lens_rev.store.prepare(&lens_rev.key, &next, 2);
        lens_rev.store.submit_asks("msg_t");
        let retained = lens_rev.store.asks();
        assert_eq!(retained.len(), 1);
        assert!(retained[0].stale.is_some());
        assert!(lens_rev.store.0.borrow().submitted.is_empty());

        let lens_part = lens("ses_one");
        lens_part
            .store
            .ask_part(&lens_part.key, &lens_part.source, "front-element");
        let mut missing_part = lens_part.source.spec.clone();
        if let Some(scene) = missing_part.scene.as_mut() {
            scene.parts.retain(|part| part.id != "front-element");
        }
        lens_part
            .store
            .0
            .borrow_mut()
            .specs
            .insert(lens_part.key.clone(), missing_part);
        lens_part.store.submit_asks("msg_t");
        let retained_part = lens_part.store.asks();
        assert_eq!(retained_part.len(), 1);
        assert!(
            retained_part[0]
                .stale
                .as_deref()
                .is_some_and(|reason| reason.contains("front-element"))
        );
        assert!(lens_part.store.0.borrow().submitted.is_empty());
    }
}
