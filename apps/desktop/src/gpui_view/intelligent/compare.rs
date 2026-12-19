use std::collections::HashMap;

use ycoding_client::atelier::{
    eval::{self, State},
    spec::{Spec, Value, ViewBody},
};

pub(crate) const THUMBNAIL_METRICS: usize = 3;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Line {
    pub label: String,
    pub left: String,
    pub right: String,
    pub ratio: Option<f64>,
}

fn items(spec: &Spec) -> Vec<(String, String)> {
    let ids = spec
        .views
        .iter()
        .find_map(|view| match &view.body {
            ViewBody::Values { items } => Some(items.clone()),
            _ => None,
        })
        .unwrap_or_else(|| spec.inputs.iter().map(|input| input.id.clone()).collect());
    ids.into_iter()
        .filter_map(|id| {
            let label = spec
                .nodes
                .iter()
                .find(|node| node.id == id)
                .map(|node| node.label.clone())
                .or_else(|| {
                    spec.inputs
                        .iter()
                        .find(|input| input.id == id)
                        .map(|input| input.label.clone())
                })?;
            Some((id, label))
        })
        .collect()
}

pub(super) fn number(state: &State, evaluation: &eval::Evaluation, id: &str) -> Option<f64> {
    match evaluation.get(id) {
        Some(Ok(Value::Number(value))) => Some(*value),
        Some(_) => None,
        None => match state.get(id) {
            Some(Value::Number(value)) => Some(*value),
            _ => None,
        },
    }
    .filter(|value| value.is_finite())
}

pub(crate) fn lines(spec: &Spec, left: &State, right: &State) -> Vec<Line> {
    let (then, now) = (eval::evaluate(spec, left), eval::evaluate(spec, right));
    items(spec)
        .into_iter()
        .filter_map(|(id, label)| {
            let (left_text, right_text) = (
                eval::display(spec, left, &then, &id)?,
                eval::display(spec, right, &now, &id)?,
            );
            let ratio = number(left, &then, &id)
                .zip(number(right, &now, &id))
                .filter(|(from, _)| *from != 0.)
                .map(|(from, to)| to / from)
                .filter(|ratio| ratio.is_finite());
            Some(Line {
                label,
                left: left_text,
                right: right_text,
                ratio,
            })
        })
        .collect()
}

pub(crate) fn ratio_text(ratio: f64) -> String {
    let decimals = if ratio.abs() >= 10. { 1 } else { 2 };
    format!("{}×", eval::format(ratio, decimals))
}

pub(crate) fn bars(spec: &Spec, saved: &[(usize, &State)]) -> HashMap<usize, Vec<f32>> {
    let ids: Vec<String> = items(spec)
        .into_iter()
        .map(|(id, _)| id)
        .take(THUMBNAIL_METRICS)
        .collect();
    let readings: Vec<(usize, Vec<Option<f64>>)> = saved
        .iter()
        .map(|(number_of, state)| {
            let evaluation = eval::evaluate(spec, state);
            (
                *number_of,
                ids.iter()
                    .map(|id| number(state, &evaluation, id))
                    .collect(),
            )
        })
        .collect();
    let peak: Vec<f64> = (0..ids.len())
        .map(|column| {
            readings
                .iter()
                .filter_map(|(_, row)| row[column])
                .map(f64::abs)
                .fold(0., f64::max)
        })
        .collect();
    readings
        .into_iter()
        .map(|(number_of, row)| {
            let fractions = row
                .iter()
                .zip(&peak)
                .map(|(value, peak)| match value {
                    Some(value) if *peak > 0. => (value.abs() / peak).clamp(0., 1.) as f32,
                    _ => 0.,
                })
                .collect();
            (number_of, fractions)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ycoding_client::atelier::compile;

    use super::*;

    const COOLER: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/cooler.md");

    fn spec() -> Spec {
        compile(COOLER).block("cooler").unwrap().spec.clone()
    }

    fn state(spec: &Spec, power: f64) -> State {
        eval::set(spec, &eval::defaults(spec), "power", Value::Number(power)).unwrap()
    }

    #[test]
    fn a_comparison_shows_both_readings_with_units_and_the_ratio_of_the_underlying_values() {
        let spec = spec();
        let (low, high) = (state(&spec, 40.), state(&spec, 120.));
        let rows = lines(&spec, &low, &high);
        let temperature = rows
            .iter()
            .find(|row| row.label == "CPU temperature")
            .unwrap();
        assert!(temperature.left.ends_with("°C") && temperature.right.ends_with("°C"));
        let (a, b) = (
            number(&low, &eval::evaluate(&spec, &low), "temp").unwrap(),
            number(&high, &eval::evaluate(&spec, &high), "temp").unwrap(),
        );
        assert_eq!(temperature.ratio, Some(b / a));
        assert_eq!(ratio_text(2.), "2.00×");
        assert_eq!(ratio_text((8. / 1.8) * (8. / 1.8)), "19.8×");
        let power = rows.iter().find(|row| row.label == "CPU power").unwrap();
        assert_eq!(
            (power.left.as_str(), power.right.as_str()),
            ("40 W", "120 W")
        );
        assert_eq!(power.ratio, Some(3.));
    }

    #[test]
    fn a_zero_baseline_has_no_ratio_instead_of_infinity() {
        let spec = spec();
        let (zero, some) = (state(&spec, 0.), state(&spec, 80.));
        let rows = lines(&spec, &zero, &some);
        assert_eq!(
            rows.iter()
                .find(|row| row.label == "CPU power")
                .unwrap()
                .ratio,
            None
        );
    }

    #[test]
    fn thumbnails_scale_each_metric_against_the_largest_saved_value() {
        let spec = spec();
        let (low, high) = (state(&spec, 40.), state(&spec, 120.));
        let bars = bars(&spec, &[(1, &low), (2, &high)]);
        assert!(bars[&1].len() <= THUMBNAIL_METRICS);
        let first = bars[&1][0];
        let second = bars[&2][0];
        assert!(first < second && second == 1.);
        assert!(
            bars.values()
                .flatten()
                .all(|fraction| (0. ..=1.).contains(fraction))
        );
    }
}
