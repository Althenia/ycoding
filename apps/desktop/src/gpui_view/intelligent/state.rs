use std::collections::BTreeSet;

use ycoding_client::atelier::{
    eval::{self, State},
    spec::{Control, Spec, Value},
};

use super::assembly::Inspection;

pub(crate) const UNDO_DEPTH: usize = 32;
pub(crate) const SAVED_LIMIT: usize = 24;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Saved {
    pub number: usize,
    pub revision: u32,
    pub values: State,
    pub summary: String,
    pub selected: Option<String>,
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
    pub fault: Option<(String, String)>,
    pub inspecting: Option<usize>,
}

fn compatible(old: &Spec, new: &Spec, id: &str) -> bool {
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

impl Live {
    pub fn new(spec: &Spec, revision: u32) -> Self {
        Self {
            revision,
            values: eval::defaults(spec),
            touched: BTreeSet::new(),
            baseline: None,
            undo: Vec::new(),
            saved: Vec::new(),
            inspection: Inspection::default(),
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
    }

    pub fn set(&mut self, spec: &Spec, id: &str, value: Value) -> bool {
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
        let number = self.saved.last().map_or(1, |last| last.number + 1);
        if self.saved.len() == SAVED_LIMIT {
            self.saved.remove(0);
        }
        self.saved.push(Saved {
            number,
            revision: self.revision,
            values: self.values.clone(),
            summary: crate::atelier::result_summary(spec, &self.values),
            selected: self.inspection.selected.clone(),
        });
        number
    }

    pub fn restore_copy(&mut self, number: usize) -> bool {
        let Some(saved) = self.saved.iter().find(|saved| saved.number == number) else {
            return false;
        };
        if saved.revision != self.revision {
            return false;
        }
        let values = saved.values.clone();
        let selected = saved.selected.clone();
        self.undo.push(std::mem::replace(&mut self.values, values));
        self.touched.extend(self.values.keys().cloned());
        self.inspection.select(selected);
        self.inspecting = None;
        true
    }

    pub fn shown(&self) -> &State {
        self.inspecting
            .and_then(|number| self.saved.iter().find(|saved| saved.number == number))
            .map_or(&self.values, |saved| &saved.values)
    }
}

#[cfg(test)]
mod tests {
    use ycoding_client::atelier::compile;

    use super::*;

    const COOLER: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/cooler.md");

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
        assert!(live.restore_copy(number));
        assert_eq!(shown(&live, &spec, "temp"), "65.8 °C");
        assert_eq!(
            live.saved, before,
            "history is unchanged by restoring a copy"
        );
        assert_eq!(live.inspection.selected.as_deref(), Some("plate"));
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
    fn exploding_the_view_changes_no_result() {
        let spec = cooler();
        let mut live = Live::new(&spec, 1);
        let before = eval::evaluate(&spec, live.shown());
        live.inspection.explode = 1.;
        assert_eq!(eval::evaluate(&spec, live.shown()), before);
    }
}
