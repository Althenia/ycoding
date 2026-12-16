use std::{collections::BTreeSet, sync::Arc};

use super::{
    mesh::{Matrix, Mesh, Point},
    raster::{Camera, Emphasis, Placed, bounds},
};

pub(crate) const DEFAULT_YAW: f32 = -0.9;
pub(crate) const DEFAULT_PITCH: f32 = 0.45;

#[derive(Clone, Debug)]
pub(crate) struct Part {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub color: [u8; 3],
    pub pieces: Vec<(Arc<Mesh>, Matrix)>,
    pub explode: Point,
    pub anchor: Point,
    pub connected: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Assembly {
    pub parts: Vec<Part>,
    pub yaw: Option<f32>,
    pub pitch: Option<f32>,
    pub highlighted: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Inspection {
    pub selected: Option<String>,
    pub hidden: BTreeSet<String>,
    pub isolated: bool,
    pub explode: f32,
    pub camera: Option<Camera>,
}

impl Assembly {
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
                    emphasis: Emphasis::Normal,
                })
            })
            .collect();
        bounds(&placed)
    }

    pub fn home(&self, aspect: f32) -> Camera {
        Camera::framing(
            self.extent(None, 0.).unwrap_or(([-1.; 3], [1.; 3])),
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
        let mut camera = self.camera.unwrap_or(home);
        camera.yaw = (camera.yaw - dx * 0.009) % std::f32::consts::TAU;
        camera.pitch = (camera.pitch + dy * 0.006).clamp(-1.2, 1.45);
        self.camera = Some(camera);
    }

    pub fn zoom(&mut self, home: Camera, factor: f32) {
        let mut camera = self.camera.unwrap_or(home);
        camera.distance =
            (camera.distance / factor).clamp(home.distance * 0.15, home.distance * 4.);
        self.camera = Some(camera);
    }

    pub fn pan(&mut self, home: Camera, dx: f32, dy: f32, height: f32) {
        let mut camera = self.camera.unwrap_or(home);
        let per_pixel = 2. * camera.distance * (camera.field_of_view * 0.5).tan() / height.max(1.);
        let (right, up) = camera.basis();
        camera.target = [0, 1, 2]
            .map(|axis| camera.target[axis] - (right[axis] * dx - up[axis] * dy) * per_pixel);
        self.camera = Some(camera);
    }

    pub fn fit(&mut self, assembly: &Assembly, aspect: f32) {
        let current = assembly.camera(self, aspect);
        let chosen = self.selected.as_deref().and_then(|id| assembly.index(id));
        self.camera = assembly
            .extent(chosen, self.explode)
            .map(|extent| Camera::framing(extent, current.yaw, current.pitch, aspect));
    }

    pub fn hide(&mut self, id: &str) {
        self.hidden.insert(id.to_owned());
        if self.selected.as_deref() == Some(id) {
            self.selected = None;
            self.isolated = false;
        }
    }

    pub fn show_all(&mut self) {
        self.hidden.clear();
        self.isolated = false;
    }

    pub fn restore(&mut self) {
        self.show_all();
        self.explode = 0.;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpui_view::intelligent::raster::{Palette, render};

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
            pieces: vec![(
                Arc::new(Mesh::cuboid([3., 0.4, 3.])),
                Matrix::translation([0., z, 0.]),
            )],
            explode: [0., z * 2., 0.],
            anchor: [1.5, z, 0.],
            connected: connected.iter().map(|id| (*id).to_owned()).collect(),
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
        inspection.fit(&assembly, 1.5);
        assert!(
            inspection.camera.unwrap().distance > before.distance,
            "fit with nothing selected frames the separated parts"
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
        inspection.restore();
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
        inspection.fit(&assembly, 1.5);
        let fitted = inspection.camera.unwrap();
        assert!(fitted.distance < assembly.home(1.5).distance);
        assert!((fitted.target[1] - 1.0).abs() < 1e-4);
        let frame = render(&assembly.placed(&inspection), &fitted, 240, 160, PALETTE);
        assert_eq!(frame.part_at(120., 80.), Some(2));
    }
}
