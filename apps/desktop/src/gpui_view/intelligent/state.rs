use std::collections::BTreeSet;

use ycoding_client::atelier::{
    eval::{self, State},
    spec::{Control, Spec, Value, ViewBody},
};

use super::{
    assembly::{Inspection, SceneState},
    present::Presenter,
};

pub(crate) const UNDO_DEPTH: usize = 32;
pub(crate) const SAVED_LIMIT: usize = 24;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Origin {
    #[default]
    Save,
    Fork,
    Restore,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Saved {
    pub id: String,
    pub number: usize,
    pub revision: u32,
    pub values: State,
    pub summary: String,
    pub scene: SceneState,
    pub origin: Origin,
    pub from: Option<usize>,
}

pub(crate) fn fresh_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    format!(
        "scn_{nanos:x}_{:x}",
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Changed {
    pub label: String,
    pub saved: String,
    pub live: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Live {
    pub revision: u32,
    pub values: State,
    pub touched: BTreeSet<String>,
    pub baseline: Option<State>,
    pub undo: Vec<State>,
    pub saved: Vec<Saved>,
    pub inspection: Inspection,
    pub initial: Option<String>,
    pub presenter: Presenter,
    pub fault: Option<(String, String)>,
    pub inspecting: Option<usize>,
}

pub(super) fn compatible(old: &Spec, new: &Spec, id: &str) -> bool {
    let control = |spec: &Spec| {
        spec.inputs
            .iter()
            .find(|input| input.id == id)
            .map(|input| match &input.control {
                Control::Slider { unit, .. } => (0, unit.clone()),
                Control::Toggle { .. } => (1, None),
                Control::Segmented { .. } => (2, None),
                Control::Scenario { .. } => (3, None),
            })
    };
    control(old).is_some_and(|kind| control(new) == Some(kind))
}

pub(super) fn is_assembly_spec(spec: &Spec) -> bool {
    spec.scene.is_some()
        && spec.inputs.is_empty()
        && !spec.views.iter().any(|view| {
            matches!(
                view.body,
                ViewBody::Values { .. }
                    | ViewBody::Chart { .. }
                    | ViewBody::Text { .. }
                    | ViewBody::Blur { .. }
            )
        })
}

fn initial_selection(spec: &Spec) -> Option<String> {
    spec.views.iter().find_map(|view| match &view.body {
        ViewBody::Scene { selected, .. } => selected.clone(),
        _ => None,
    })
}

impl Live {
    pub fn new(spec: &Spec, revision: u32) -> Self {
        let initial = initial_selection(spec);
        Self {
            revision,
            values: eval::defaults(spec),
            touched: BTreeSet::new(),
            baseline: None,
            undo: Vec::new(),
            saved: Vec::new(),
            inspection: Inspection {
                explode: if is_assembly_spec(spec) { 0. } else { 1. },
                selected: initial.clone(),
                ..Inspection::default()
            },
            initial,
            presenter: Presenter::default(),
            fault: None,
            inspecting: None,
        }
    }

    pub fn rebase(&mut self, old: &Spec, new: &Spec, revision: u32) {
        let mut values = eval::defaults(new);
        let mut kept = BTreeSet::new();
        let preset = |id: &String| {
            new.inputs
                .iter()
                .any(|input| &input.id == id && matches!(input.control, Control::Scenario { .. }))
        };
        let (presets, explicit): (Vec<&String>, Vec<&String>) =
            self.touched.iter().partition(|id| preset(id));
        for id in presets.into_iter().chain(explicit) {
            if compatible(old, new, id)
                && let Some(value) = self.values.get(id)
                && let Ok(next) = eval::set(new, &values, id, *value)
            {
                values = next;
                kept.insert(id.clone());
            }
        }
        self.values = values;
        self.touched = kept;
        self.revision = revision;
        self.baseline = None;
        self.undo.clear();
        self.inspecting = None;
        let initial = initial_selection(new);
        if self.inspection.selected == self.initial {
            self.inspection.select(initial.clone());
        }
        self.initial = initial;
        let exists = |id: &String| {
            new.scene.as_ref().is_some_and(|scene| {
                scene
                    .parts
                    .iter()
                    .any(|part| &part.id == id || part.group.as_ref() == Some(id))
            })
        };
        self.inspection.hidden.retain(exists);
        if self
            .inspection
            .selected
            .as_ref()
            .is_some_and(|id| !exists(id))
        {
            self.inspection.select(None);
        }
        self.inspection.land();
        self.presenter.land();
    }

    pub fn set(&mut self, spec: &Spec, id: &str, value: Value) -> bool {
        self.inspecting = None;
        match eval::set(spec, &self.values, id, value) {
            Ok(next) if next == self.values => {
                self.fault = None;
                false
            }
            Ok(next) => {
                if self.undo.len() == UNDO_DEPTH {
                    self.undo.remove(0);
                }
                self.undo.push(std::mem::replace(&mut self.values, next));
                self.touched.insert(id.to_owned());
                if let Some(Control::Scenario { scenarios, .. }) = spec
                    .inputs
                    .iter()
                    .find(|input| input.id == id)
                    .map(|input| &input.control)
                {
                    for scenario in spec.scenarios.iter().filter(|s| scenarios.contains(&s.id)) {
                        self.touched
                            .extend(scenario.values.iter().map(|(id, _)| id.clone()));
                    }
                }
                self.fault = None;
                true
            }
            Err(fault) => {
                self.fault = Some((id.to_owned(), fault.code.message().to_owned()));
                false
            }
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        self.values = previous;
        true
    }

    pub fn reset(&mut self, spec: &Spec) {
        let defaults = eval::defaults(spec);
        if defaults != self.values {
            self.undo
                .push(std::mem::replace(&mut self.values, defaults));
        }
        self.touched.clear();
        self.fault = None;
    }

    pub fn pin(&mut self) {
        self.baseline = Some(self.values.clone());
    }

    pub fn save(&mut self, spec: &Spec) -> usize {
        self.append(
            spec,
            self.values.clone(),
            SceneState::from_inspection(&self.inspection),
            Origin::Save,
            None,
        )
    }

    fn append(
        &mut self,
        spec: &Spec,
        values: State,
        scene: SceneState,
        origin: Origin,
        from: Option<usize>,
    ) -> usize {
        let number = self.saved.last().map_or(1, |last| last.number + 1);
        if self.saved.len() == SAVED_LIMIT {
            self.saved.remove(0);
        }
        self.saved.push(Saved {
            id: fresh_id(),
            number,
            revision: self.revision,
            summary: crate::atelier::result_summary(spec, &values),
            values,
            scene,
            origin,
            from,
        });
        number
    }

    fn take(&mut self, number: usize) -> Option<()> {
        let source = self
            .saved
            .iter()
            .find(|saved| saved.number == number && saved.revision == self.revision)?;
        if !source.scene.is_valid() {
            return None;
        }
        let mut next_inspection = self.inspection.clone();
        next_inspection.apply_scene(&source.scene);
        let values = source.values.clone();
        self.undo
            .push(std::mem::replace(&mut self.values, values.clone()));
        self.touched.extend(values.keys().cloned());
        self.inspection = next_inspection;
        self.inspecting = None;
        Some(())
    }

    pub fn apply(&mut self, number: usize) -> bool {
        self.take(number).is_some()
    }

    fn adopt(&mut self, spec: &Spec, number: usize, origin: Origin) -> Option<usize> {
        self.take(number)?;
        let source = self.saved.iter().find(|saved| saved.number == number)?;
        let (values, scene) = (source.values.clone(), source.scene.clone());
        Some(self.append(spec, values, scene, origin, Some(number)))
    }

    pub fn absorb(&mut self, spec: &Spec, incoming: Saved) -> bool {
        if !incoming.scene.is_valid() || self.saved.iter().any(|saved| saved.id == incoming.id) {
            return false;
        }
        let number = self.saved.last().map_or(1, |last| last.number + 1);
        if self.saved.len() == SAVED_LIMIT {
            self.saved.remove(0);
        }
        let summary = if incoming.revision == self.revision {
            crate::atelier::result_summary(spec, &incoming.values)
        } else {
            format!("result from revision {} not recorded", incoming.revision)
        };
        self.saved.push(Saved {
            number,
            summary,
            ..incoming
        });
        true
    }

    pub fn restore(&mut self, spec: &Spec, number: usize) -> Option<usize> {
        self.adopt(spec, number, Origin::Restore)
    }

    pub fn fork(&mut self, spec: &Spec, number: usize) -> Option<usize> {
        self.adopt(spec, number, Origin::Fork)
    }

    pub fn back_to_live(&mut self) {
        self.inspecting = None;
    }

    pub fn compare(&self, spec: &Spec, number: usize) -> Option<Vec<Changed>> {
        let saved = self.saved.iter().find(|saved| saved.number == number)?;
        let (then, now) = (
            eval::evaluate(spec, &saved.values),
            eval::evaluate(spec, &self.values),
        );
        let labelled = spec
            .inputs
            .iter()
            .map(|input| (&input.id, &input.label))
            .chain(spec.nodes.iter().map(|node| (&node.id, &node.label)));
        Some(
            labelled
                .filter_map(|(id, label)| {
                    let (saved_text, live_text) = (
                        eval::display(spec, &saved.values, &then, id)?,
                        eval::display(spec, &self.values, &now, id)?,
                    );
                    let raw_changed = match (
                        then.get(id)
                            .and_then(|v| v.as_ref().ok())
                            .or_else(|| saved.values.get(id)),
                        now.get(id)
                            .and_then(|v| v.as_ref().ok())
                            .or_else(|| self.values.get(id)),
                    ) {
                        (Some(Value::Bool(a)), Some(Value::Bool(b))) => a != b,
                        (Some(Value::Number(a)), Some(Value::Number(b))) => a != b,
                        (Some(_), Some(_)) => true,
                        (None, None) => false,
                        _ => true,
                    };
                    (saved_text != live_text || raw_changed).then(|| Changed {
                        label: label.clone(),
                        live: if saved_text == live_text && raw_changed {
                            format!("{live_text} (differs)")
                        } else {
                            live_text
                        },
                        saved: saved_text,
                    })
                })
                .collect(),
        )
    }

    pub fn shown(&self) -> &State {
        self.inspecting
            .and_then(|number| self.saved.iter().find(|saved| saved.number == number))
            .map_or(&self.values, |saved| &saved.values)
    }

    pub fn shown_inspection(&self) -> Inspection {
        match self
            .inspecting
            .and_then(|number| self.saved.iter().find(|saved| saved.number == number))
            .filter(|saved| saved.scene.is_valid())
        {
            Some(saved) => {
                let mut preview = self.inspection.clone();
                preview.apply_scene(&saved.scene);
                preview.glide = None;
                preview.camera_glide = None;
                preview
            }
            None => self.inspection.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use ycoding_client::atelier::compile;

    use super::*;

    const COOLER: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/cooler.md");

    const LENS: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/lens.md");

    fn lens() -> Spec {
        compile(LENS).block("lens").unwrap().spec.clone()
    }

    fn cooler() -> Spec {
        compile(COOLER).block("cooler").unwrap().spec.clone()
    }

    fn shown(live: &Live, spec: &Spec, id: &str) -> String {
        eval::display(spec, live.shown(), &eval::evaluate(spec, live.shown()), id).unwrap()
    }

    #[test]
    fn scenario_presets_and_manual_values_drive_one_result() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        assert_eq!(shown(&live, &spec, "temp"), "60.5 °C");
        assert!(live.set(&spec, "workload", Value::Number(2.)));
        assert_eq!(shown(&live, &spec, "temp"), "68.2 °C");
        assert!(live.set(&spec, "workload", Value::Number(0.)));
        assert_eq!(shown(&live, &spec, "temp"), "33.7 °C");
        assert!(live.set(&spec, "time", Value::Number(0.)));
        assert_eq!(shown(&live, &spec, "temp"), "24.0 °C");
        assert!(live.undo());
        assert_eq!(shown(&live, &spec, "temp"), "33.7 °C");
    }

    #[test]
    fn saved_scenario_stays_fixed_while_live_moves_and_restore_makes_a_copy() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        live.inspection.select(Some("plate".into()));
        live.set(&spec, "power", Value::Number(80.));
        live.set(&spec, "fan", Value::Number(75.));
        assert_eq!(shown(&live, &spec, "temp"), "65.8 °C");
        let number = live.save(&spec);
        live.set(&spec, "workload", Value::Number(2.));
        assert_eq!(shown(&live, &spec, "temp"), "68.2 °C");
        live.inspecting = Some(number);
        assert_eq!(shown(&live, &spec, "temp"), "65.8 °C");
        live.inspecting = None;
        assert_eq!(shown(&live, &spec, "temp"), "68.2 °C");
        let before = live.saved.clone();
        let restored = live.restore(&spec, number).unwrap();
        assert_eq!(shown(&live, &spec, "temp"), "65.8 °C");
        assert_eq!(live.saved[..before.len()], before[..]);
        assert_eq!(live.saved.len(), before.len() + 1);
        let revision = live.saved.last().unwrap();
        assert_eq!(revision.number, restored);
        assert_eq!(revision.origin, Origin::Restore);
        assert_eq!(revision.from, Some(number));
        assert_eq!(live.inspection.selected.as_deref(), Some("plate"));
    }

    #[test]
    fn forking_branches_from_a_snapshot_and_names_its_source() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        live.set(&spec, "power", Value::Number(80.));
        let first = live.save(&spec);
        live.set(&spec, "power", Value::Number(120.));
        let forked = live.fork(&spec, first).unwrap();
        assert_eq!(live.values.get("power"), Some(&Value::Number(80.)));
        let entry = live.saved.iter().find(|s| s.number == forked).unwrap();
        assert_eq!((entry.origin, entry.from), (Origin::Fork, Some(first)));
        assert_eq!(live.saved[0].origin, Origin::Save);
        assert!(live.fork(&spec, 99).is_none());
    }

    #[test]
    fn leaving_a_preview_changes_no_live_value() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        let number = live.save(&spec);
        live.set(&spec, "power", Value::Number(120.));
        let before = live.values.clone();
        live.inspecting = Some(number);
        live.back_to_live();
        assert_eq!(live.inspecting, None);
        assert_eq!(live.values, before);
    }

    #[test]
    fn moving_a_control_while_previewing_returns_to_live_and_applies_it() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        let number = live.save(&spec);
        live.inspecting = Some(number);
        assert!(live.set(&spec, "power", Value::Number(120.)));
        assert_eq!(live.inspecting, None);
        assert_eq!(shown(&live, &spec, "power"), "120 W");
    }

    #[test]
    fn comparing_lists_only_what_differs_between_the_snapshot_and_live() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        live.set(&spec, "power", Value::Number(80.));
        live.set(&spec, "fan", Value::Number(75.));
        let number = live.save(&spec);
        assert!(live.compare(&spec, number).unwrap().is_empty());
        live.set(&spec, "power", Value::Number(120.));
        let changed = live.compare(&spec, number).unwrap();
        assert!(
            changed
                .iter()
                .any(|c| c.label == "CPU power" && c.saved == "80 W" && c.live == "120 W")
        );
        assert!(changed.iter().all(|c| c.saved != c.live));
        assert!(!changed.iter().any(|c| c.label == "Fan speed"));
        assert!(live.compare(&spec, 99).is_none());
    }

    #[test]
    fn compare_distinguishes_opposite_booleans_and_small_numeric_deltas() {
        let spec = lens();
        let mut live = Live::new(&spec, 1);
        let number = live.save(&spec);
        live.set(&spec, "rays", Value::Bool(true));
        let bool_changes = live.compare(&spec, number).unwrap();
        assert!(
            bool_changes
                .iter()
                .any(|c| c.label.contains("ray") || c.saved != c.live)
        );

        let cooler_spec = cooler();
        let mut cooler_live = Live::new(&cooler_spec, 1);
        cooler_live.set(&cooler_spec, "power", Value::Number(60.0));
        let saved_num = cooler_live.save(&cooler_spec);
        cooler_live
            .values
            .insert("power".into(), Value::Number(60.01));
        let delta_changes = cooler_live.compare(&cooler_spec, saved_num).unwrap();
        assert!(
            delta_changes
                .iter()
                .any(|c| c.label == "CPU power" && c.live.contains("differs"))
        );
    }

    #[test]
    fn the_lens_reads_the_reference_numbers_at_each_stop() {
        let spec = lens();
        let mut live = Live::new(&spec, 1);
        let read = |live: &Live, id: &str| shown(live, &spec, id);
        assert_eq!(read(&live, "aperture"), "2.8");
        assert_eq!(read(&live, "opening"), "17.9 mm");
        assert_eq!(read(&live, "light"), "41.3 %");
        assert_eq!(read(&live, "depth"), "26 cm");
        assert!(live.set(&spec, "stop", Value::Number(13.)));
        assert_eq!(read(&live, "aperture"), "8.0");
        assert_eq!(read(&live, "light"), "5.1 %");
        assert_eq!(read(&live, "depth"), "77 cm");
        assert_eq!(read(&live, "light-ratio"), "19.8 ×");
    }

    #[test]
    fn invalid_values_are_reported_beside_the_input_and_change_nothing() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        let before = live.values.clone();
        assert!(!live.set(&spec, "power", Value::Bool(true)));
        assert_eq!(live.values, before);
        assert_eq!(live.fault.as_ref().map(|f| f.0.as_str()), Some("power"));
    }

    #[test]
    fn a_new_revision_keeps_compatible_edits_and_drops_the_rest() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        live.set(&spec, "power", Value::Number(90.));
        live.set(&spec, "time", Value::Number(30.));
        let mut next = spec.clone();
        next.inputs.retain(|input| input.id != "time");
        next.nodes.retain(|node| node.id == "fan-rpm");
        next.views.retain(|view| view.id == "model");
        next.checks.clear();
        live.rebase(&spec, &next, 2);
        assert_eq!(live.values.get("power"), Some(&Value::Number(90.)));
        assert!(!live.values.contains_key("time"));
        assert_eq!(live.revision, 2);
    }

    #[test]
    fn a_new_block_opens_exploded_and_the_reader_s_separation_survives_a_rebase() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        assert_eq!(live.inspection.explode, 1.);
        live.inspection.explode = 0.;
        live.rebase(&spec, &spec, 2);
        assert_eq!(live.inspection.explode, 0.);
        assert_eq!(Live::new(&spec, 1).inspection.explode, 1.);
    }

    #[test]
    fn exploding_the_view_changes_no_result() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        let before = eval::evaluate(&spec, live.shown());
        live.inspection.explode = 1.;
        assert_eq!(eval::evaluate(&spec, live.shown()), before);
    }

    #[test]
    fn an_entry_delivered_twice_or_after_its_own_acknowledgement_appears_once() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        live.set(&spec, "power", Value::Number(80.));
        let number = live.save(&spec);
        let own = live.saved[0].clone();
        assert!(
            !live.absorb(&spec, own.clone()),
            "acknowledgement of a pending entry"
        );
        let remote = Saved {
            id: "scn_remote".into(),
            number: 0,
            summary: String::new(),
            from: Some(number),
            origin: Origin::Fork,
            ..own
        };
        assert!(live.absorb(&spec, remote.clone()));
        assert!(!live.absorb(&spec, remote));
        assert_eq!(live.saved.len(), 2);
        let adopted = &live.saved[1];
        assert_eq!((adopted.number, adopted.origin), (2, Origin::Fork));
        assert!(!adopted.summary.is_empty());
    }

    #[test]
    fn every_new_entry_gets_its_own_stable_identity() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        live.save(&spec);
        live.save(&spec);
        assert_ne!(live.saved[0].id, live.saved[1].id);
        assert!(live.saved[0].id.starts_with("scn_"));
    }
}
