use std::{collections::HashMap, sync::Arc};

use ycoding_client::atelier::{
    eval::{Evaluation, State},
    spec::{self, Axis, Instances, Property, Shape, Tone, Units, Value},
};

use super::{
    assembly::{Assembly, Part},
    mesh::{Matrix, Mesh, Point},
};

pub(crate) fn tone(tone: Tone, accent: [u8; 3]) -> [u8; 3] {
    match tone {
        Tone::Frame => [72, 110, 156],
        Tone::Metal => [170, 180, 192],
        Tone::Rubber => [52, 56, 62],
        Tone::Accent => accent,
        Tone::Muted => [118, 124, 134],
        Tone::Glass => [150, 192, 214],
        Tone::Warm => [206, 128, 84],
        Tone::Cool => [92, 160, 190],
    }
}

fn unit_label(units: Units) -> &'static str {
    match units {
        Units::Millimetre => "mm",
        Units::Centimetre => "cm",
        Units::Metre => "m",
    }
}

fn point(value: [f64; 3]) -> Point {
    value.map(|v| v as f32)
}

fn mesh(shape: &Shape) -> Option<Mesh> {
    Some(match shape {
        Shape::Box { size } => Mesh::cuboid(point(*size)),
        Shape::Cylinder { radius, height } => {
            Mesh::frustum(*radius as f32, *radius as f32, *height as f32, 48)
        }
        Shape::Cone { radius, height } => Mesh::frustum(*radius as f32, 0., *height as f32, 48),
        Shape::Sphere { radius } => Mesh::sphere(*radius as f32, 32),
        Shape::Torus { radius, tube } => Mesh::torus(*radius as f32, *tube as f32, 64, 16),
        Shape::Tube {
            points,
            radius,
            closed,
        } => Mesh::tube(
            &points.iter().map(|p| point(*p)).collect::<Vec<_>>(),
            *radius as f32,
            12,
            *closed,
        ),
        Shape::Extrude { outline, depth } => Mesh::extrusion(
            &outline
                .iter()
                .map(|p| [p[0] as f32, p[1] as f32])
                .collect::<Vec<_>>(),
            *depth as f32,
        ),
        Shape::Mesh { .. } => return None,
    })
}

fn about(axis: Point, degrees: f32, pivot: Point) -> Matrix {
    let axis = super::mesh::normalize(axis);
    let (sin, cos) = degrees.to_radians().sin_cos();
    let [x, y, z] = axis;
    let t = 1. - cos;
    let rotation = [
        [t * x * x + cos, t * x * y - sin * z, t * x * z + sin * y],
        [t * x * y + sin * z, t * y * y + cos, t * y * z - sin * x],
        [t * x * z - sin * y, t * y * z + sin * x, t * z * z + cos],
    ];
    Matrix::linear(rotation, pivot)
}

fn copies(instances: &Instances) -> Vec<Matrix> {
    match instances {
        Instances::Single => vec![Matrix::IDENTITY],
        Instances::Offsets(offsets) => offsets
            .iter()
            .map(|offset| Matrix::translation(point(*offset)))
            .collect(),
        Instances::Radial {
            count,
            radius,
            axis,
        } => {
            let (direction, reach) = match axis {
                Axis::X => ([1., 0., 0.], [0., *radius as f32, 0.]),
                Axis::Y => ([0., 1., 0.], [*radius as f32, 0., 0.]),
                Axis::Z => ([0., 0., 1.], [*radius as f32, 0., 0.]),
            };
            (0..*count)
                .map(|index| {
                    about(direction, 360. * index as f32 / *count as f32, [0.; 3])
                        .then(Matrix::translation(reach))
                })
                .collect()
        }
    }
}

fn number(value: Option<&Result<Value, impl Sized>>, state: Option<&Value>) -> Option<f64> {
    match value.and_then(|result| result.as_ref().ok()).or(state) {
        Some(Value::Number(number)) => Some(*number),
        Some(Value::Bool(flag)) => Some(f64::from(u8::from(*flag))),
        None => None,
    }
}

pub(crate) struct Built {
    pub assembly: Assembly,
    pub units: &'static str,
    pub missing: Vec<String>,
    pub labels: HashMap<String, String>,
}

pub(crate) fn build(
    spec: &spec::Spec,
    state: &State,
    evaluation: &Evaluation,
    accent: [u8; 3],
) -> Option<Built> {
    let scene = spec.scene.as_ref()?;
    let read = |node: &str| number(evaluation.get(node), state.get(node));
    let mut turns: HashMap<&str, f32> = HashMap::new();
    let mut hidden = Vec::new();
    let mut highlighted = Vec::new();
    let mut labels = HashMap::new();
    for binding in &spec.bindings {
        let value = read(&binding.node);
        match binding.property {
            Property::Highlight if value.is_some_and(|v| v != 0.) => {
                highlighted.push(binding.part.clone())
            }
            Property::Visible if value == Some(0.) => hidden.push(binding.part.as_str()),
            Property::Rotation => {
                if let Some(degrees) = value {
                    turns.insert(&binding.part, degrees as f32);
                }
            }
            Property::Label => {
                if let Some(text) =
                    ycoding_client::atelier::eval::display(spec, state, evaluation, &binding.node)
                {
                    labels.insert(binding.part.clone(), text);
                }
            }
            _ => {}
        }
    }
    let by_id: HashMap<&str, &spec::Part> = scene
        .parts
        .iter()
        .map(|part| (part.id.as_str(), part))
        .collect();
    let local = |part: &spec::Part| {
        let base = Matrix::transform(
            point(part.position),
            point(part.rotation),
            point(part.scale),
            point(part.pivot),
        );
        match turns.get(part.id.as_str()) {
            Some(degrees) => base.then(about(point(part.axis), *degrees, point(part.pivot))),
            None => base,
        }
    };
    let world = |part: &spec::Part| {
        let mut matrix = local(part);
        let mut parent = part.parent.as_deref();
        let mut depth = 0;
        while let Some(id) = parent
            && let Some(owner) = by_id.get(id)
            && depth < spec::MAX_NESTING
        {
            matrix = local(owner).then(matrix);
            parent = owner.parent.as_deref();
            depth += 1;
        }
        matrix
    };
    let mut missing = Vec::new();
    let parts = scene
        .parts
        .iter()
        .filter(|part| !hidden.contains(&part.id.as_str()))
        .map(|part| {
            let placement = world(part);
            let pieces = match mesh(&part.shape) {
                Some(mesh) => {
                    let mesh = Arc::new(mesh);
                    copies(&part.instances)
                        .into_iter()
                        .map(|copy| (mesh.clone(), placement.then(copy)))
                        .collect()
                }
                None => {
                    missing.push(part.id.clone());
                    Vec::new()
                }
            };
            Part {
                id: part.id.clone(),
                name: part.label.clone(),
                summary: part.text.clone().unwrap_or_default(),
                color: tone(part.tone, accent),
                pieces,
                explode: point(part.explode),
                anchor: placement.apply(point(part.anchor)),
                connected: part.connects.clone(),
            }
        })
        .collect();
    let angles = spec.views.iter().find_map(|view| match view.body {
        spec::ViewBody::Scene { yaw, pitch } => Some((yaw as f32, pitch as f32)),
        _ => None,
    });
    Some(Built {
        units: unit_label(scene.units),
        assembly: Assembly {
            parts,
            yaw: angles.map(|(yaw, _)| yaw.to_radians()),
            pitch: angles.map(|(_, pitch)| pitch.to_radians()),
            highlighted,
        },
        missing,
        labels,
    })
}

#[cfg(test)]
mod tests {
    use ycoding_client::atelier::{compile, eval};

    use super::*;
    use crate::gpui_view::intelligent::raster::{Palette, render};

    const COOLER: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/cooler.md");
    const BICYCLE: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/bicycle.md");

    fn built(text: &str, id: &str, set: &[(&str, Value)]) -> Built {
        let compiled = compile(text);
        let block = compiled.block(id).expect("block compiles");
        let mut state = eval::defaults(&block.spec);
        for (input, value) in set {
            state = eval::set(&block.spec, &state, input, *value).unwrap();
        }
        let evaluation = eval::evaluate(&block.spec, &state);
        build(&block.spec, &state, &evaluation, [0, 255, 200]).expect("scene")
    }

    fn extent(part: &Part) -> (Point, Point) {
        let mut low = [f32::MAX; 3];
        let mut high = [f32::MIN; 3];
        for (mesh, matrix) in &part.pieces {
            for p in &mesh.positions {
                let p = matrix.apply(*p);
                for axis in 0..3 {
                    low[axis] = low[axis].min(p[axis]);
                    high[axis] = high[axis].max(p[axis]);
                }
            }
        }
        (low, high)
    }

    #[test]
    fn cooler_record_becomes_five_selectable_solids() {
        let built = built(COOLER, "cooler", &[]);
        let ids: Vec<_> = built.assembly.parts.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["plate", "pipes", "fins", "fan", "bracket"]);
        assert_eq!(
            built.assembly.parts[1].pieces.len(),
            4,
            "heat pipe instances"
        );
        assert_eq!(built.assembly.parts[2].pieces.len(), 16, "fin instances");
        let (low, high) = extent(&built.assembly.parts[3]);
        assert!(
            (high[2] - low[2] - 25.).abs() < 0.01,
            "fan axis turned onto Z"
        );
        assert!((high[0] - low[0] - 116.).abs() < 0.5);
        let assembly = &built.assembly;
        let inspection = Default::default();
        let frame = render(
            &assembly.placed(&inspection),
            &assembly.camera(&inspection, 1.6),
            480,
            300,
            Palette {
                background: [0; 3],
                accent: [0, 255, 200],
            },
        );
        let seen: std::collections::BTreeSet<u16> = frame
            .parts
            .iter()
            .filter_map(|id| id.checked_sub(1))
            .collect();
        assert!(
            seen.len() >= 4,
            "most parts visible from the authored view: {seen:?}"
        );
    }

    #[test]
    fn bicycle_highlight_follows_the_selected_gear() {
        let fourth = built(BICYCLE, "bike", &[]);
        let second = built(BICYCLE, "bike", &[("gear", Value::Number(2.))]);
        assert_eq!(fourth.assembly.highlighted, ["sprocket-4"]);
        assert_eq!(second.assembly.highlighted, ["sprocket-2"]);
        let emphasis = |built: &Built, id: &str| {
            let index = built.assembly.index(id).unwrap() as u16;
            built
                .assembly
                .placed(&Default::default())
                .iter()
                .find(|item| item.part == index)
                .map(|item| item.emphasis)
        };
        assert_eq!(
            emphasis(&second, "sprocket-2"),
            Some(crate::gpui_view::intelligent::raster::Emphasis::Highlighted)
        );
        assert_eq!(
            emphasis(&second, "sprocket-4"),
            Some(crate::gpui_view::intelligent::raster::Emphasis::Normal)
        );
    }

    #[test]
    fn ycoding_ui_records_reach_the_compiler_unredacted_while_prose_stays_redacted() {
        let message = crate::ui::Message {
            id: "msg".into(),
            created: 1,
            streaming: false,
            author: "Assistant".into(),
            text: format!("token: abc123\n{BICYCLE}"),
            from_user: false,
            delivery: crate::ui::DeliveryStatus::Sent,
            parts: vec![],
            rating: None,
        };
        let body = crate::view::transcript_body(&message, false);
        assert!(body.starts_with("token: [REDACTED]\n"));
        assert!(compile(&body).block("bike").is_some());
    }

    fn assistant(text: String) -> crate::ui::Message {
        crate::ui::Message {
            id: "msg".into(),
            created: 1,
            streaming: false,
            author: "Assistant".into(),
            text,
            from_user: false,
            delivery: crate::ui::DeliveryStatus::Sent,
            parts: vec![],
            rating: None,
        }
    }

    #[test]
    fn a_contract_valid_record_above_sixteen_kib_renders_whole_while_prose_stays_bounded() {
        let record = BICYCLE
            .lines()
            .find(|line| line.starts_with('{'))
            .expect("bicycle record");
        let mut value: serde_json::Value = serde_json::from_str(record).unwrap();
        let parts = value["scene"]["parts"].as_array_mut().unwrap();
        let expected_parts = parts.len() + 100;
        for index in 0..100 {
            parts.push(serde_json::json!({
                "id": format!("spoke-{index}"),
                "label": format!("Spoke {index}"),
                "group": "wheels",
                "shape": {"type": "box", "size": [0.002, 0.3, 0.002]},
                "position": [0.55, 0.35, 0.01],
                "rotation": [0, 0, index as f64 * 3.6],
                "tone": "metal",
                "text": "Holds the rim true under load."
            }));
        }
        let record = value.to_string();
        assert!((16 * 1024..48 * 1024).contains(&record.len()));
        let text =
            format!("Here is the bicycle.\n\n```ycoding-ui\n{record}\n```\n\nClosing prose.");
        let body = crate::view::transcript_body(&assistant(text.clone()), false);
        let compiled = compile(&body);
        let block = compiled.block("bike").expect("bike block");
        assert_eq!(Some(block), compile(&text).block("bike"));
        assert_eq!(block.state, ycoding_client::atelier::BlockState::Open);
        assert_eq!(
            block.spec.scene.as_ref().map(|scene| scene.parts.len()),
            Some(expected_parts)
        );
        assert!(body.ends_with("Closing prose."));

        let prose = crate::view::transcript_body(&assistant("a".repeat(20_000)), false);
        assert_eq!(prose.chars().count(), 16_384);

        let flood = crate::view::transcript_body(
            &assistant(format!("```ycoding-ui\n{}\n```", "x".repeat(4 << 20))),
            false,
        );
        assert!(flood.len() <= 256 * 1024);
    }
}
