use std::{collections::BTreeSet, sync::Arc};

use super::{
    mesh::{Matrix, Mesh, Point},
    motion::{CHANGE_MS, KEY_MS, MODEL_MS, Tween, settle},
    raster::{Camera, Emphasis, Material, Placed, bounds},
};

pub(crate) const DEFAULT_YAW: f32 = -0.9;
pub(crate) const DEFAULT_PITCH: f32 = 0.45;

#[derive(Clone, Debug)]
pub(crate) struct Part {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub color: [u8; 3],
    pub material: Material,
    pub group: Option<String>,
    pub pieces: Vec<(Arc<Mesh>, Matrix)>,
    pub explode: Point,
    pub anchor: Point,
    pub connected: Vec<String>,
    pub driven: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Assembly {
    pub parts: Vec<Part>,
    pub yaw: Option<f32>,
    pub pitch: Option<f32>,
    pub highlighted: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CameraGlide {
    from: Camera,
    to: Camera,
    homed: bool,
    started: f32,
    span: f32,
}

impl CameraGlide {
    fn at(&self, now: f32) -> Camera {
        let progress = settle((now - self.started) / self.span);
        let mix = |from: f32, to: f32| from + (to - from) * progress;
        Camera {
            target: [0, 1, 2].map(|axis| mix(self.from.target[axis], self.to.target[axis])),
            distance: mix(self.from.distance, self.to.distance),
            yaw: mix(self.from.yaw, self.to.yaw),
            pitch: mix(self.from.pitch, self.to.pitch),
            field_of_view: mix(self.from.field_of_view, self.to.field_of_view),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct SceneState {
    pub selected: Option<Option<String>>,
    pub hidden: Option<BTreeSet<String>>,
    pub isolated: Option<bool>,
    pub explode: Option<f32>,
    pub camera: Option<Option<Camera>>,
}

pub(crate) fn valid_camera(camera: Camera) -> bool {
    camera.target.iter().all(|value| value.is_finite())
        && camera.yaw.is_finite()
        && camera.pitch.is_finite()
        && camera.distance.is_finite()
        && camera.distance > 0.
}

impl SceneState {
    pub fn from_inspection(inspection: &Inspection) -> Self {
        let explode = inspection
            .explode
            .is_finite()
            .then(|| inspection.explode.clamp(0., 1.));
        let camera = inspection.camera.filter(|camera| valid_camera(*camera));
        Self {
            selected: Some(inspection.selected.clone()),
            hidden: Some(inspection.hidden.clone()),
            isolated: Some(inspection.isolated && inspection.selected.is_some()),
            explode,
            camera: Some(camera),
        }
    }

    pub fn is_valid(&self) -> bool {
        let explode_ok = self
            .explode
            .is_none_or(|value| value.is_finite() && (0. ..=1.).contains(&value));
        let camera_ok = self
            .camera
            .is_none_or(|camera| camera.is_none_or(valid_camera));
        explode_ok && camera_ok
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Inspection {
    pub selected: Option<String>,
    pub hidden: BTreeSet<String>,
    pub isolated: bool,
    pub explode: f32,
    pub glide: Option<Tween>,
    pub camera: Option<Camera>,
    pub camera_glide: Option<CameraGlide>,
}

pub(crate) fn group_label(id: &str) -> String {
    let words = id.replace(['-', '_'], " ");
    let mut letters = words.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

impl Assembly {
    pub fn first_of_each_group(&self) -> Vec<usize> {
        let mut seen = BTreeSet::new();
        self.parts
            .iter()
            .enumerate()
            .filter(|(_, part)| {
                part.group
                    .as_ref()
                    .is_some_and(|group| seen.insert(group.clone()))
            })
            .map(|(index, _)| index)
            .collect()
    }

    pub fn index(&self, id: &str) -> Option<usize> {
        self.parts.iter().position(|part| part.id == id)
    }

    fn shown(&self, inspection: &Inspection, part: &Part) -> bool {
        !inspection.hidden.contains(&part.id)
            && (!inspection.isolated || inspection.selected.as_deref() == Some(&part.id))
    }

    fn offset(part: &Part, explode: f32) -> Matrix {
        Matrix::translation(part.explode.map(|value| value * explode.clamp(0., 1.)))
    }

    pub fn placed(&self, inspection: &Inspection) -> Vec<Placed<'_>> {
        let selected = inspection.selected.as_deref().and_then(|id| self.index(id));
        let related = |part: &Part| {
            selected.is_some_and(|index| {
                let chosen = &self.parts[index];
                chosen.connected.contains(&part.id) || part.connected.contains(&chosen.id)
            })
        };
        self.parts
            .iter()
            .enumerate()
            .filter(|(_, part)| self.shown(inspection, part))
            .flat_map(|(index, part)| {
                let emphasis = match selected {
                    Some(chosen) if chosen == index => Emphasis::Selected,
                    Some(_) if !related(part) => Emphasis::Dimmed,
                    _ if self.highlighted.contains(&part.id) => Emphasis::Highlighted,
                    _ => Emphasis::Normal,
                };
                let offset = Self::offset(part, inspection.explode);
                part.pieces.iter().map(move |(mesh, matrix)| Placed {
                    part: index as u16,
                    mesh,
                    matrix: offset.then(*matrix),
                    color: part.color,
                    material: part.material,
                    emphasis,
                })
            })
            .collect()
    }

    fn extent(&self, only: Option<usize>, explode: f32) -> Option<(Point, Point)> {
        let placed: Vec<Placed<'_>> = self
            .parts
            .iter()
            .enumerate()
            .filter(|(index, _)| only.is_none_or(|chosen| chosen == *index))
            .flat_map(|(index, part)| {
                let offset = Self::offset(part, explode);
                part.pieces.iter().map(move |(mesh, matrix)| Placed {
                    part: index as u16,
                    mesh,
                    matrix: offset.then(*matrix),
                    color: part.color,
                    material: part.material,
                    emphasis: Emphasis::Normal,
                })
            })
            .collect();
        bounds(&placed)
    }

    pub fn home(&self, aspect: f32) -> Camera {
        let reach = [0., 1.].map(|explode| self.extent(None, explode));
        let both = match reach {
            [Some((low, high)), Some((far_low, far_high))] => Some((
                [0, 1, 2].map(|axis| low[axis].min(far_low[axis])),
                [0, 1, 2].map(|axis| high[axis].max(far_high[axis])),
            )),
            [one, other] => one.or(other),
        };
        Camera::framing(
            both.unwrap_or(([-1.; 3], [1.; 3])),
            self.yaw.unwrap_or(DEFAULT_YAW),
            self.pitch.unwrap_or(DEFAULT_PITCH),
            aspect,
        )
    }

    pub fn camera(&self, inspection: &Inspection, aspect: f32) -> Camera {
        inspection.camera.unwrap_or_else(|| self.home(aspect))
    }

    pub fn anchor(&self, index: usize, explode: f32) -> Option<Point> {
        let part = self.parts.get(index)?;
        Some(Self::offset(part, explode).apply(part.anchor))
    }

    pub fn dial(&self, id: &str) -> Option<(Vec<Placed<'_>>, Camera)> {
        let group = self.parts.get(self.index(id)?)?.group.as_ref()?;
        let members: Vec<usize> = (0..self.parts.len())
            .filter(|&index| self.parts[index].group.as_ref() == Some(group))
            .collect();
        if !members.iter().any(|&index| self.parts[index].driven) {
            return None;
        }
        let placed: Vec<Placed<'_>> = members
            .iter()
            .flat_map(|&index| {
                let part = &self.parts[index];
                part.pieces.iter().map(move |(mesh, matrix)| Placed {
                    part: index as u16,
                    mesh,
                    matrix: *matrix,
                    color: part.color,
                    material: part.material,
                    emphasis: Emphasis::Normal,
                })
            })
            .collect();
        let (low, high) = bounds(&placed)?;
        let thinnest =
            (0..3).min_by(|a, b| (high[*a] - low[*a]).total_cmp(&(high[*b] - low[*b])))?;
        let (yaw, pitch) = match thinnest {
            2 => (0., 0.),
            0 => (std::f32::consts::FRAC_PI_2, 0.),
            _ => (0., std::f32::consts::FRAC_PI_2 * 0.98),
        };
        Some((placed, Camera::framing((low, high), yaw, pitch, 1.)))
    }

    pub fn related(&self, id: &str) -> Vec<&Part> {
        let Some(chosen) = self.index(id).map(|index| &self.parts[index]) else {
            return vec![];
        };
        self.parts
            .iter()
            .filter(|part| {
                part.id != chosen.id
                    && (chosen.connected.contains(&part.id) || part.connected.contains(&chosen.id))
            })
            .collect()
    }
}

impl Inspection {
    pub fn apply_scene(&mut self, scene: &SceneState) {
        if let Some(selected) = &scene.selected {
            if scene.hidden.is_none() {
                self.select(selected.clone());
            } else {
                self.selected = selected.clone();
                if selected.is_none() && scene.isolated.is_none() {
                    self.isolated = false;
                }
            }
        }
        if let Some(hidden) = &scene.hidden {
            self.hidden = hidden.clone();
        }
        if let Some(isolated) = scene.isolated {
            self.isolated = isolated && self.selected.is_some();
        }
        if let Some(explode) = scene.explode {
            self.explode = explode;
            self.glide = None;
        }
        if let Some(camera) = scene.camera {
            self.camera = camera;
            self.camera_glide = None;
        }
    }

    pub fn select(&mut self, id: Option<String>) {
        if let Some(id) = &id {
            self.hidden.remove(id);
        }
        if id.is_none() {
            self.isolated = false;
        }
        self.selected = id;
    }

    pub fn orbit(&mut self, home: Camera, dx: f32, dy: f32) {
        self.camera_glide = None;
        self.camera = Some(Self::orbited(self.camera.unwrap_or(home), dx, dy));
    }

    pub fn nudge(&mut self, home: Camera, dx: f32, dy: f32, now: f32, animate: bool) {
        let from = self.camera.unwrap_or(home);
        let base = self.camera_glide.map_or(from, |glide| glide.to);
        let to = Self::orbited(base, dx, dy);
        self.glide_camera(from, to, false, now, KEY_MS, animate);
    }

    fn orbited(mut camera: Camera, dx: f32, dy: f32) -> Camera {
        camera.yaw = (camera.yaw - dx * 0.009) % std::f32::consts::TAU;
        camera.pitch = (camera.pitch + dy * 0.006).clamp(-1.2, 1.45);
        camera
    }

    pub fn zoom(&mut self, home: Camera, factor: f32) {
        self.camera_glide = None;
        let mut camera = self.camera.unwrap_or(home);
        camera.distance =
            (camera.distance / factor).clamp(home.distance * 0.15, home.distance * 4.);
        self.camera = Some(camera);
    }

    pub fn pan(&mut self, home: Camera, dx: f32, dy: f32, height: f32) {
        self.camera_glide = None;
        let mut camera = self.camera.unwrap_or(home);
        let per_pixel = 2. * camera.distance * (camera.field_of_view * 0.5).tan() / height.max(1.);
        let (right, up) = camera.basis();
        camera.target = [0, 1, 2]
            .map(|axis| camera.target[axis] - (right[axis] * dx - up[axis] * dy) * per_pixel);
        self.camera = Some(camera);
    }

    pub fn fit(&mut self, assembly: &Assembly, aspect: f32, now: f32, animate: bool) {
        let current = assembly.camera(self, aspect);
        let chosen = self.selected.as_deref().and_then(|id| assembly.index(id));
        match assembly.extent(chosen, self.explode) {
            Some(extent) => {
                let to = Camera::framing(extent, current.yaw, current.pitch, aspect);
                self.glide_camera(current, to, false, now, MODEL_MS, animate);
            }
            None => {
                self.camera = None;
                self.camera_glide = None;
            }
        }
    }

    pub fn reset_view(&mut self, home: Camera, now: f32, animate: bool) {
        let current = self.camera.unwrap_or(home);
        self.glide_camera(current, home, true, now, MODEL_MS, animate);
    }

    fn glide_camera(
        &mut self,
        from: Camera,
        to: Camera,
        homed: bool,
        now: f32,
        span: f32,
        animate: bool,
    ) {
        if animate {
            self.camera = Some(from);
            self.camera_glide = Some(CameraGlide {
                from,
                to,
                homed,
                started: now,
                span,
            });
        } else {
            self.camera = (!homed).then_some(to);
            self.camera_glide = None;
        }
    }

    pub fn hide(&mut self, id: &str) {
        self.hidden.insert(id.to_owned());
        if self.selected.as_deref() == Some(id) {
            self.selected = None;
            self.isolated = false;
        }
    }

    pub fn unhide(&mut self, id: &str) {
        self.hidden.remove(id);
    }

    pub fn show_all(&mut self) {
        self.hidden.clear();
        self.isolated = false;
    }

    pub fn restore(&mut self, now: f32, animate: bool) {
        self.show_all();
        self.glide_explode(0., now, CHANGE_MS, animate);
    }

    pub fn glide_explode(&mut self, to: f32, now: f32, span: f32, animate: bool) {
        let to = to.clamp(0., 1.);
        if animate {
            self.glide = Some(Tween::new(self.explode, to, now, span));
        } else {
            self.explode = to;
            self.glide = None;
        }
    }

    pub fn land(&mut self) {
        if let Some(tween) = self.glide.take() {
            self.explode = tween.target();
        }
        if let Some(glide) = self.camera_glide.take() {
            self.camera = (!glide.homed).then_some(glide.to);
        }
    }

    pub fn advance(&mut self, now: f32) -> bool {
        if let Some(tween) = self.glide {
            self.explode = tween.at(now);
            if tween.finished(now) {
                self.glide = None;
            }
        }
        if let Some(glide) = self.camera_glide {
            if now - glide.started >= glide.span {
                self.camera = (!glide.homed).then_some(glide.to);
                self.camera_glide = None;
            } else {
                self.camera = Some(glide.at(now));
            }
        }
        self.glide.is_some() || self.camera_glide.is_some()
    }

    pub fn step(&mut self, assembly: &Assembly, forward: bool) {
        let shown: Vec<&Part> = assembly
            .parts
            .iter()
            .filter(|part| !self.hidden.contains(&part.id))
            .collect();
        let current = self
            .selected
            .as_deref()
            .and_then(|id| shown.iter().position(|part| part.id == id));
        let count = shown.len();
        let next = match (current, forward) {
            (None, _) if count == 0 => return,
            (None, true) => 0,
            (None, false) => count - 1,
            (Some(at), true) => (at + 1) % count,
            (Some(at), false) => (at + count - 1) % count,
        };
        let id = shown[next].id.clone();
        self.select(Some(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpui_view::intelligent::{
        motion::ASSEMBLE_MS,
        raster::{Palette, render},
    };

    const PALETTE: Palette = Palette {
        background: [10, 12, 16],
        accent: [120, 240, 210],
    };

    fn part(id: &str, z: f32, connected: &[&str]) -> Part {
        Part {
            id: id.into(),
            name: id.to_uppercase(),
            summary: String::new(),
            color: [180, 180, 180],
            material: Material::Matte,
            group: None,
            pieces: vec![(
                Arc::new(Mesh::cuboid([3., 0.4, 3.])),
                Matrix::translation([0., z, 0.]),
            )],
            explode: [0., z * 2., 0.],
            anchor: [1.5, z, 0.],
            connected: connected.iter().map(|id| (*id).to_owned()).collect(),
            driven: false,
        }
    }

    fn stack() -> Assembly {
        Assembly {
            parts: vec![
                part("board", 0., &["plate"]),
                part("plate", 0.5, &[]),
                part("fan", 1.0, &[]),
            ],
            yaw: None,
            pitch: Some(0.2),
            highlighted: vec![],
        }
    }

    fn pick_all(assembly: &Assembly, inspection: &Inspection) -> BTreeSet<u16> {
        let camera = assembly.camera(inspection, 1.5);
        let frame = render(&assembly.placed(inspection), &camera, 240, 160, PALETTE);
        frame
            .parts
            .iter()
            .filter_map(|id| id.checked_sub(1))
            .collect()
    }

    #[test]
    fn explode_separates_parts_without_moving_the_camera() {
        let assembly = stack();
        let mut inspection = Inspection::default();
        let before = assembly.camera(&inspection, 1.5);
        inspection.explode = 1.;
        assert_eq!(assembly.camera(&inspection, 1.5), before);
        assert_eq!(pick_all(&assembly, &inspection), BTreeSet::from([0, 1, 2]));
        inspection.explode = 0.;
        inspection.fit(&assembly, 1.5, 0., false);
        let assembled = inspection.camera.unwrap();
        assert!(
            assembled.distance < before.distance,
            "fit when assembled frames only the assembled parts"
        );
        inspection.explode = 1.;
        assert_eq!(assembly.camera(&inspection, 1.5), assembled);
        inspection.fit(&assembly, 1.5, 0., false);
        let separated = inspection.camera.unwrap();
        assert!(
            separated.distance > assembled.distance,
            "fit with nothing selected frames the separated parts"
        );
        assert_eq!(
            separated, before,
            "complete home spans the union including the separated stack"
        );
        assert_eq!(assembly.anchor(2, 0.).unwrap()[1], 1.0);
        assert_eq!(assembly.anchor(2, 1.).unwrap()[1], 3.0);
        assert_eq!(pick_all(&assembly, &inspection), BTreeSet::from([0, 1, 2]));
        inspection.explode = 0.;
        assert_eq!(assembly.anchor(2, inspection.explode).unwrap()[1], 1.0);
    }

    #[test]
    fn isolate_hide_and_restore_change_only_what_is_drawn() {
        let assembly = stack();
        let mut inspection = Inspection::default();
        inspection.select(Some("plate".into()));
        inspection.isolated = true;
        assert_eq!(pick_all(&assembly, &inspection), BTreeSet::from([1]));
        inspection.isolated = false;
        inspection.hide("fan");
        assert_eq!(pick_all(&assembly, &inspection), BTreeSet::from([0, 1]));
        inspection.explode = 0.6;
        inspection.restore(0., false);
        assert_eq!(inspection.explode, 0.);
        assert_eq!(inspection.selected.as_deref(), Some("plate"));
        assert_eq!(pick_all(&assembly, &inspection), BTreeSet::from([0, 1, 2]));
    }

    #[test]
    fn selection_marks_connected_parts_and_dims_the_rest() {
        let assembly = stack();
        let inspection = Inspection {
            selected: Some("plate".into()),
            ..Inspection::default()
        };
        let emphasis: Vec<_> = assembly
            .placed(&inspection)
            .iter()
            .map(|item| item.emphasis)
            .collect();
        assert_eq!(
            emphasis,
            [Emphasis::Normal, Emphasis::Selected, Emphasis::Dimmed]
        );
        let related: Vec<_> = assembly
            .related("plate")
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(related, ["board"]);
    }

    #[test]
    fn camera_gestures_are_reversible_and_reset_returns_home() {
        let assembly = stack();
        let mut inspection = Inspection::default();
        let home = assembly.home(1.5);
        inspection.orbit(home, 40., -20.);
        inspection.orbit(home, -40., 20.);
        let camera = inspection.camera.unwrap();
        assert!((camera.yaw - home.yaw).abs() < 1e-5 && (camera.pitch - home.pitch).abs() < 1e-5);
        inspection.zoom(home, 2.);
        assert!((inspection.camera.unwrap().distance - home.distance / 2.).abs() < 1e-4);
        inspection.pan(home, 30., 10., 160.);
        assert_ne!(inspection.camera.unwrap().target, home.target);
        inspection.camera = None;
        assert_eq!(assembly.camera(&inspection, 1.5), home);
    }

    #[test]
    fn fit_frames_the_selected_part_closer_than_home() {
        let assembly = stack();
        let mut inspection = Inspection::default();
        inspection.select(Some("fan".into()));
        inspection.fit(&assembly, 1.5, 0., false);
        let fitted = inspection.camera.unwrap();
        assert!(fitted.distance < assembly.home(1.5).distance);
        assert!((fitted.target[1] - 1.0).abs() < 1e-4);
        let frame = render(&assembly.placed(&inspection), &fitted, 240, 160, PALETTE);
        assert_eq!(frame.part_at(120., 80.), Some(2));
    }

    fn fitted_fan() -> (Assembly, Inspection, Camera, Camera) {
        let assembly = stack();
        let mut inspection = Inspection::default();
        inspection.select(Some("fan".into()));
        let home = assembly.camera(&inspection, 1.5);
        let mut direct = inspection.clone();
        direct.fit(&assembly, 1.5, 0., false);
        let target = direct.camera.unwrap();
        (assembly, inspection, home, target)
    }

    #[test]
    fn fitting_settles_over_450_ms_ahead_of_a_linear_ramp_and_lands_on_the_framing() {
        let (assembly, mut inspection, home, target) = fitted_fan();
        inspection.fit(&assembly, 1.5, 100., true);
        assert_eq!(inspection.camera, Some(home));
        assert!(inspection.advance(100. + MODEL_MS / 2.));
        let travelled = home.distance - inspection.camera.unwrap().distance;
        assert!(travelled > (home.distance - target.distance) / 2.);
        assert!(!inspection.advance(100. + MODEL_MS));
        assert_eq!(inspection.camera, Some(target));
        assert_eq!(inspection.camera_glide, None);
    }

    #[test]
    fn a_reversal_leaves_from_the_presented_camera_and_reset_ends_at_home() {
        let (assembly, mut inspection, home, _) = fitted_fan();
        inspection.fit(&assembly, 1.5, 0., true);
        assert!(inspection.advance(200.));
        let presented = inspection.camera.unwrap();
        assert_ne!(presented, home);
        inspection.reset_view(home, 200., true);
        assert_eq!(inspection.camera, Some(presented));
        assert!(inspection.advance(201.));
        let moved = inspection.camera.unwrap();
        assert!(moved.distance > presented.distance && moved.distance < home.distance);
        assert!(
            (moved.distance - presented.distance).abs()
                < (home.distance - presented.distance).abs() * 0.01
        );
        assert!(
            (moved.target[1] - presented.target[1]).abs()
                < (home.target[1] - presented.target[1]).abs() * 0.01
        );
        assert!(!inspection.advance(200. + MODEL_MS));
        assert_eq!(inspection.camera, None);
        assert_eq!(assembly.camera(&inspection, 1.5), home);
    }

    #[test]
    fn arrow_keys_rotate_over_200_ms_accumulate_and_a_drag_still_wins() {
        let (_, mut inspection, home, _) = fitted_fan();
        inspection.nudge(home, 12., 0., 0., true);
        assert_eq!(inspection.camera, Some(home));
        assert!(inspection.advance(KEY_MS - 1.));
        inspection.nudge(home, 12., 0., KEY_MS - 1., true);
        assert!(inspection.advance(KEY_MS));
        assert!(!inspection.advance(KEY_MS - 1. + KEY_MS));
        let turned = home.yaw - inspection.camera.unwrap().yaw;
        assert!((turned - 24. * 0.009).abs() < 1e-5);
        inspection.nudge(home, 12., 0., 500., true);
        inspection.orbit(home, 0., 10.);
        assert_eq!(inspection.camera_glide, None);
        inspection.nudge(home, 12., 0., 600., false);
        assert_eq!(inspection.camera_glide, None);
    }

    #[test]
    fn dragging_takes_over_a_settling_camera_at_once() {
        let (assembly, mut inspection, home, _) = fitted_fan();
        inspection.fit(&assembly, 1.5, 0., true);
        inspection.advance(200.);
        let presented = inspection.camera.unwrap();
        inspection.orbit(home, 10., 0.);
        assert_eq!(inspection.camera_glide, None);
        assert!(!inspection.advance(300.));
        assert!((inspection.camera.unwrap().yaw - (presented.yaw - 0.09)).abs() < 1e-5);
    }

    #[test]
    fn without_animation_fit_and_reset_jump_to_their_targets() {
        let (assembly, mut inspection, home, target) = fitted_fan();
        inspection.fit(&assembly, 1.5, 0., false);
        assert_eq!(
            (inspection.camera, inspection.camera_glide),
            (Some(target), None)
        );
        inspection.reset_view(home, 0., false);
        assert_eq!((inspection.camera, inspection.camera_glide), (None, None));
    }

    #[test]
    fn the_camera_settle_and_the_explode_glide_run_side_by_side_on_their_own_clocks() {
        let (assembly, mut inspection, _, _) = fitted_fan();
        inspection.glide_explode(1., 0., ASSEMBLE_MS, true);
        inspection.fit(&assembly, 1.5, 0., true);
        assert!(inspection.advance(MODEL_MS + 1.));
        assert_eq!(inspection.camera_glide, None);
        assert!(inspection.glide.is_some());
        assert!(!inspection.advance(ASSEMBLE_MS + 1.));
        assert_eq!(inspection.explode, 1.);
    }

    #[test]
    fn restore_returns_the_parts_in_420_ms_while_the_explode_button_takes_740() {
        let mut inspection = Inspection::default();
        inspection.hide("fan");
        inspection.explode = 1.;
        inspection.restore(1000., true);
        assert!(inspection.hidden.is_empty());
        assert_eq!(inspection.explode, 1.);
        assert!(inspection.advance(1000. + CHANGE_MS - 1.));
        assert!(!inspection.advance(1000. + CHANGE_MS));
        assert_eq!((inspection.explode, inspection.glide), (0., None));
        inspection.glide_explode(1., 2000., ASSEMBLE_MS, true);
        assert!(inspection.advance(2000. + CHANGE_MS + 1.));
        assert!(!inspection.advance(2000. + ASSEMBLE_MS));
    }

    #[test]
    fn unhide_restores_one_part_and_keeps_other_hidden_parts_hidden() {
        let mut inspection = Inspection::default();
        inspection.hide("wheels");
        inspection.hide("brakes");
        inspection.unhide("wheels");
        assert!(!inspection.hidden.contains("wheels"));
        assert!(inspection.hidden.contains("brakes"));
    }

    #[test]
    fn restore_in_the_middle_of_an_explode_leaves_from_the_presented_separation() {
        let mut inspection = Inspection::default();
        inspection.glide_explode(1., 0., ASSEMBLE_MS, true);
        assert!(inspection.advance(300.));
        let presented = inspection.explode;
        assert!(presented > 0. && presented < 1.);
        inspection.restore(300., true);
        assert!(inspection.advance(301.));
        assert!((inspection.explode - presented).abs() < 0.05);
        assert!(!inspection.advance(300. + CHANGE_MS));
        assert_eq!(inspection.explode, 0.);
    }

    #[test]
    fn landing_settles_every_glide_at_its_target_when_animation_is_switched_off_midway() {
        let (assembly, mut inspection, home, target) = fitted_fan();
        inspection.glide_explode(1., 0., ASSEMBLE_MS, true);
        inspection.fit(&assembly, 1.5, 0., true);
        assert!(inspection.advance(100.));
        inspection.land();
        assert_eq!(inspection.explode, 1.);
        assert_eq!(
            (inspection.camera, inspection.camera_glide, inspection.glide),
            (Some(target), None, None)
        );
        assert!(!inspection.advance(200.));
        inspection.reset_view(home, 300., true);
        inspection.land();
        assert_eq!((inspection.camera, inspection.camera_glide), (None, None));
    }

    #[test]
    fn stepping_selects_each_visible_part_in_order_and_wraps() {
        let assembly = stack();
        let mut inspection = Inspection::default();
        inspection.hide("plate");
        let mut seen = vec![];
        for _ in 0..3 {
            inspection.step(&assembly, true);
            seen.push(inspection.selected.clone().unwrap());
        }
        assert_eq!(seen, ["board", "fan", "board"]);
        inspection.step(&assembly, false);
        assert_eq!(inspection.selected.as_deref(), Some("fan"));
    }

    #[test]
    fn gliding_reverses_from_where_it_is_and_never_overshoots() {
        let mut inspection = Inspection::default();
        inspection.glide_explode(1., 0., ASSEMBLE_MS, true);
        assert!(inspection.advance(300.));
        let midway = inspection.explode;
        assert!(midway > 0. && midway < 1.);
        inspection.glide_explode(0., 300., ASSEMBLE_MS, true);
        assert!(inspection.advance(301.));
        assert!((inspection.explode - midway).abs() < 0.05);
        assert!(!inspection.advance(300. + ASSEMBLE_MS + 1.));
        assert_eq!(inspection.explode, 0.);
        inspection.glide_explode(1., 0., ASSEMBLE_MS, false);
        assert_eq!((inspection.explode, inspection.glide), (1., None));
    }

    #[test]
    fn the_first_part_of_each_group_carries_its_leader_label() {
        let mut assembly = stack();
        assembly.parts[0].group = Some("front-glass".into());
        assembly.parts[1].group = Some("front-glass".into());
        assembly.parts[2].group = Some("lens_mount".into());
        assert_eq!(assembly.first_of_each_group(), [0, 2]);
        assert_eq!(group_label("front-glass"), "Front glass");
        assert_eq!(group_label("lens_mount"), "Lens mount");
    }
}
