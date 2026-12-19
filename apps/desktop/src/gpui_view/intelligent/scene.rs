use std::{collections::HashMap, sync::Arc};

use ycoding_client::atelier::{
    eval::{Evaluation, State},
    spec::{self, Axis, Instances, Property, Shape, Tone, Units, Value},
};

use crate::mesh_artifact::{Parsed, State as MeshState};

use super::{
    assembly::{Assembly, Part},
    mesh::{Matrix, Mesh, Point},
    raster::Material,
};

pub(crate) fn tone(tone: Tone, accent: [u8; 3]) -> [u8; 3] {
    match tone {
        Tone::Frame => [72, 110, 156],
        Tone::Metal => [170, 180, 192],
        Tone::Rubber => [30, 32, 38],
        Tone::Accent => accent,
        Tone::Muted => [118, 124, 134],
        Tone::Glass => [70, 62, 190],
        Tone::Warm => [214, 170, 62],
        Tone::Cool => [92, 160, 190],
    }
}

fn material(tone: Tone) -> Material {
    match tone {
        Tone::Metal | Tone::Accent => Material::Metal,
        Tone::Rubber => Material::Rubber,
        Tone::Glass => Material::Glass,
        Tone::Warm => Material::Gold,
        Tone::Frame | Tone::Muted | Tone::Cool => Material::Matte,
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

#[derive(Clone, Debug)]
pub(crate) enum Rendered {
    Loading,
    Ready(Arc<Parsed>, Arc<Mesh>),
    Failed(String),
}

impl PartialEq for Rendered {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Loading, Self::Loading) => true,
            (Self::Ready(left, _), Self::Ready(right, _)) => Arc::ptr_eq(left, right),
            (Self::Failed(left), Self::Failed(right)) => left == right,
            _ => false,
        }
    }
}

pub(crate) fn rendered(before: Option<&Rendered>, state: &MeshState) -> Rendered {
    match (state, before) {
        (MeshState::Loading, _) => Rendered::Loading,
        (MeshState::Failed(message), _) => Rendered::Failed(message.clone()),
        (MeshState::Ready(parsed), Some(Rendered::Ready(held, mesh)))
            if Arc::ptr_eq(parsed, held) =>
        {
            Rendered::Ready(held.clone(), mesh.clone())
        }
        (MeshState::Ready(parsed), _) => Rendered::Ready(
            parsed.clone(),
            Arc::new(Mesh {
                positions: parsed.positions.clone(),
                triangles: (0..parsed.triangles() as u32)
                    .map(|index| [index * 3, index * 3 + 1, index * 3 + 2])
                    .collect(),
            }),
        ),
    }
}

fn mesh(shape: &Shape, meshes: &HashMap<String, Rendered>) -> Option<Arc<Mesh>> {
    if let Shape::Mesh { artifact } = shape {
        return match meshes.get(artifact)? {
            Rendered::Ready(_, mesh) => Some(mesh.clone()),
            _ => None,
        };
    }
    Some(Arc::new(match shape {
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
    }))
}

fn unavailable(label: &str, artifact: &str, state: Option<&Rendered>) -> String {
    match state {
        None => format!(
            "{label}: its mesh artifact {artifact} is not available here, so the part has no geometry in this view."
        ),
        Some(Rendered::Failed(message)) => {
            format!("{label}: its mesh artifact {artifact} could not be loaded: {message}.")
        }
        Some(_) => format!("{label}: its mesh artifact {artifact} is loading."),
    }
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
    pub reasons: Vec<String>,
    pub labels: HashMap<String, String>,
}

pub(crate) fn build(
    spec: &spec::Spec,
    state: &State,
    evaluation: &Evaluation,
    accent: [u8; 3],
    meshes: &HashMap<String, Rendered>,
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
    let mut reasons = Vec::new();
    let parts = scene
        .parts
        .iter()
        .filter(|part| !hidden.contains(&part.id.as_str()))
        .map(|part| {
            let placement = world(part);
            let pieces = match mesh(&part.shape, meshes) {
                Some(mesh) => copies(&part.instances)
                    .into_iter()
                    .map(|copy| (mesh.clone(), placement.then(copy)))
                    .collect(),
                None => {
                    missing.push(part.id.clone());
                    if let Shape::Mesh { artifact } = &part.shape {
                        reasons.push(unavailable(&part.label, artifact, meshes.get(artifact)));
                    }
                    Vec::new()
                }
            };
            Part {
                id: part.id.clone(),
                name: part.label.clone(),
                summary: part.text.clone().unwrap_or_default(),
                color: tone(part.tone, accent),
                material: material(part.tone),
                group: part.group.clone(),
                pieces,
                explode: point(part.explode),
                anchor: placement.apply(point(part.anchor)),
                connected: part.connects.clone(),
                driven: turns.contains_key(part.id.as_str()),
            }
        })
        .collect();
    let angles = spec.views.iter().find_map(|view| match view.body {
        spec::ViewBody::Scene { yaw, pitch, .. } => Some((yaw as f32, pitch as f32)),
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
        reasons,
        labels,
    })
}

#[cfg(test)]
mod tests {
    use ycoding_client::atelier::{compile, eval};

    use super::*;
    use crate::gpui_view::intelligent::{
        assembly::Inspection,
        raster::{Palette, render},
    };

    #[test]
    fn glass_is_a_deep_indigo_that_keeps_its_hue_and_every_other_tone_is_unchanged() {
        let [red, green, blue] = tone(Tone::Glass, [0, 255, 200]).map(f32::from);
        let luminance = 0.2126 * red + 0.7152 * green + 0.0722 * blue;
        assert!((40. ..=90.).contains(&luminance), "luminance {luminance}");
        assert!(
            blue >= red + 100. && blue >= green + 100.,
            "{red} {green} {blue}"
        );
        assert!(red >= 0.8 * green, "violet leaning: {red} {green}");
        assert_eq!(tone(Tone::Metal, [0; 3]), [170, 180, 192]);
        assert_eq!(tone(Tone::Rubber, [0; 3]), [30, 32, 38]);
        assert_eq!(tone(Tone::Warm, [0; 3]), [214, 170, 62]);
    }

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
        build(
            &block.spec,
            &state,
            &evaluation,
            [0, 255, 200],
            &HashMap::new(),
        )
        .expect("scene")
    }

    const LENS: &str = include_str!("../../../../schema/tests/fixtures/ui-v2/lens.md");

    fn screen(lens: &Built, aspect: f32, point: Point) -> [f32; 3] {
        let camera = lens.assembly.home(aspect);
        let (width, height) = ((aspect * 400.) as usize, 400);
        camera
            .project(point, width, height)
            .expect("in front of the camera")
    }

    #[test]
    fn the_lens_home_camera_shows_the_whole_exploded_and_assembled_model_inside_the_stage() {
        let lens = built(LENS, "lens", &[]);
        let aspect = 1.6;
        let camera = lens.assembly.home(aspect);
        let (width, height) = ((aspect * 400.) as usize, 400);
        for explode in [0., 1.] {
            let inspection = Inspection {
                explode,
                ..Inspection::default()
            };
            for item in lens.assembly.placed(&inspection) {
                for position in &item.mesh.positions {
                    let [x, y, _] = camera
                        .project(item.matrix.apply(*position), width, height)
                        .expect("in front of the camera");
                    assert!(
                        (0. ..=width as f32).contains(&x) && (0. ..=height as f32).contains(&y),
                        "explode {explode}: vertex at {x:.0},{y:.0} leaves {width}x{height}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_lens_pose_projects_with_the_approved_axis_slope_and_front_rim_ratio() {
        let lens = built(LENS, "lens", &[]);
        let rear = screen(&lens, 1.6, [0., 0., -60.]);
        let front = screen(&lens, 1.6, [0., 0., 60.]);
        let slope = (front[1] - rear[1]).atan2(rear[0] - front[0]).to_degrees();
        assert!(
            (slope - 13.7).abs() < 2.,
            "the lens rises to the right at about 13.7 degrees, got {slope}"
        );
        let rim: Vec<[f32; 3]> = (0..180)
            .map(|step| {
                let angle = step as f32 * std::f32::consts::PI / 90.;
                screen(&lens, 1.6, [30. * angle.cos(), 30. * angle.sin(), 65.1])
            })
            .collect();
        let span = |axis: usize| {
            let low = rim.iter().map(|p| p[axis]).fold(f32::MAX, f32::min);
            let high = rim.iter().map(|p| p[axis]).fold(f32::MIN, f32::max);
            high - low
        };
        let ratio = span(0).min(span(1)) / span(0).max(span(1));
        assert!(
            (ratio - 0.5894).abs() < 0.04,
            "front rim minor over major is about 0.59, got {ratio}"
        );
    }

    #[test]
    fn a_group_with_a_rotation_bound_part_gets_a_front_dial_that_opens_with_the_binding() {
        let frame = |stop: f64| {
            let lens = built(LENS, "lens", &[("stop", Value::Number(stop))]);
            let (placed, camera) = lens.assembly.dial("iris").expect("iris group is driven");
            render(
                &placed,
                &camera,
                96,
                96,
                Palette {
                    background: [0; 3],
                    accent: [0, 255, 200],
                },
            )
            .rgb
        };
        assert_ne!(frame(0.), frame(13.), "the blades move with the f-number");
        let lens = built(LENS, "lens", &[]);
        let driven: Vec<usize> = (0..lens.assembly.parts.len())
            .filter(|&index| lens.assembly.parts[index].driven)
            .collect();
        assert_eq!(driven.len(), 9, "nine blades are rotation-driven");
        let (placed, _) = lens.assembly.dial("iris").unwrap();
        for index in driven {
            assert!(
                placed.iter().any(|item| usize::from(item.part) == index),
                "blade {index} is in the dial"
            );
        }
        let lens = built(LENS, "lens", &[]);
        assert!(
            lens.assembly.dial("front-element").is_none(),
            "a group nothing drives has no dial"
        );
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
    fn a_mesh_part_draws_its_loaded_geometry_and_is_listed_unavailable_until_then() {
        let tube = r#""shape":{"type":"tube","points":[[-0.5,0.35,0],[0.05,0.35,0],[0.45,0.85,0],[-0.1,0.9,0],[-0.5,0.35,0]],"radius":0.02}"#;
        let text = BICYCLE.replacen(tube, r#""shape":{"type":"mesh","artifact":"frame"}"#, 1);
        assert_ne!(text, BICYCLE);
        let compiled = compile(&text);
        let block = compiled.block("bike").expect("block compiles");
        let state = eval::defaults(&block.spec);
        let evaluation = eval::evaluate(&block.spec, &state);
        let unloaded = build(
            &block.spec,
            &state,
            &evaluation,
            [0, 255, 200],
            &HashMap::new(),
        )
        .expect("scene");
        assert_eq!(unloaded.missing, ["frame"]);
        assert!(unloaded.assembly.parts[0].pieces.is_empty());
        let parsed = crate::mesh_artifact::parse_stl(
            b"solid part\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendsolid part\n",
        )
        .unwrap();
        assert_eq!(
            unloaded.reasons,
            [
                "Frame: its mesh artifact frame is not available here, so the part has no geometry in this view."
            ]
        );
        let loading = HashMap::from([("frame".to_owned(), Rendered::Loading)]);
        let waiting =
            build(&block.spec, &state, &evaluation, [0, 255, 200], &loading).expect("scene");
        assert_eq!(
            waiting.reasons,
            ["Frame: its mesh artifact frame is loading."]
        );
        let ready = MeshState::Ready(Arc::new(parsed));
        let first = rendered(None, &ready);
        let again = rendered(Some(&first), &ready);
        let (Rendered::Ready(_, one), Rendered::Ready(_, two)) = (&first, &again) else {
            panic!("a ready mesh renders");
        };
        assert!(
            Arc::ptr_eq(one, two),
            "the same parsed geometry is converted once"
        );
        let meshes = HashMap::from([("frame".to_owned(), first.clone())]);
        let loaded =
            build(&block.spec, &state, &evaluation, [0, 255, 200], &meshes).expect("scene");
        let rebuilt =
            build(&block.spec, &state, &evaluation, [0, 255, 200], &meshes).expect("scene");
        assert!(
            Arc::ptr_eq(
                &loaded.assembly.parts[0].pieces[0].0,
                &rebuilt.assembly.parts[0].pieces[0].0
            ),
            "rebuilding a scene shares the geometry instead of copying it"
        );
        assert!(
            Arc::ptr_eq(&loaded.assembly.parts[0].pieces[0].0, one),
            "the part draws the one held mesh"
        );
        assert!(loaded.missing.is_empty());
        let piece = &loaded.assembly.parts[0].pieces[0].0;
        assert_eq!(
            (piece.positions.len(), piece.triangles.clone()),
            (3, vec![[0, 1, 2]])
        );
        let drawn = |built: &Built| {
            let assembly = &built.assembly;
            let inspection = Default::default();
            render(
                &assembly.placed(&inspection),
                &assembly.camera(&inspection, 1.6),
                480,
                300,
                Palette {
                    background: [0; 3],
                    accent: [0, 255, 200],
                },
            )
            .parts
            .iter()
            .filter(|id| **id == 1)
            .count()
        };
        assert_eq!(drawn(&unloaded), 0, "no geometry before the mesh is ready");
        assert!(
            drawn(&loaded) > 500,
            "the loaded mesh covers pixels of the frame part"
        );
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
