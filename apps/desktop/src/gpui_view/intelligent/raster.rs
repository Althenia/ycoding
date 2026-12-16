use super::mesh::{Matrix, Mesh, Point, cross, dot, normalize, sub};

pub(crate) const MAX_PIXELS: usize = 2048 * 2048;
pub(crate) const MAX_TRIANGLES: usize = 400_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Emphasis {
    Normal,
    Selected,
    Highlighted,
    Dimmed,
}

pub(crate) struct Placed<'a> {
    pub part: u16,
    pub mesh: &'a Mesh,
    pub matrix: Matrix,
    pub color: [u8; 3],
    pub emphasis: Emphasis,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Camera {
    pub target: Point,
    pub distance: f32,
    pub yaw: f32,
    pub pitch: f32,
    pub field_of_view: f32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Palette {
    pub background: [u8; 3],
    pub accent: [u8; 3],
}

pub(crate) struct Frame {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
    pub parts: Vec<u16>,
    pub depth: Vec<f32>,
    pub triangles: usize,
}

struct View {
    eye: Point,
    right: Point,
    up: Point,
    back: Point,
    focal: f32,
    width: f32,
    height: f32,
}

impl View {
    fn new(camera: &Camera, width: usize, height: usize) -> Self {
        let pitch = camera.pitch.clamp(-1.5, 1.5);
        let back = [
            pitch.cos() * camera.yaw.sin(),
            pitch.sin(),
            pitch.cos() * camera.yaw.cos(),
        ];
        let right = normalize(cross([0., 1., 0.], back));
        let up = cross(back, right);
        let eye = [0, 1, 2].map(|axis| camera.target[axis] + back[axis] * camera.distance);
        let focal = height as f32 * 0.5 / (camera.field_of_view * 0.5).tan();
        Self {
            eye,
            right,
            up,
            back,
            focal,
            width: width as f32,
            height: height as f32,
        }
    }

    fn project(&self, point: Point) -> Option<[f32; 3]> {
        let offset = sub(point, self.eye);
        let depth = -dot(offset, self.back);
        if depth < 1e-3 {
            return None;
        }
        Some([
            self.width * 0.5 + dot(offset, self.right) * self.focal / depth,
            self.height * 0.5 - dot(offset, self.up) * self.focal / depth,
            1. / depth,
        ])
    }
}

impl Camera {
    pub fn project(&self, point: Point, width: usize, height: usize) -> Option<[f32; 3]> {
        View::new(self, width, height).project(point)
    }

    pub fn framing(bounds: (Point, Point), yaw: f32, pitch: f32, aspect: f32) -> Self {
        let (low, high) = bounds;
        let target = [0, 1, 2].map(|axis| (low[axis] + high[axis]) * 0.5);
        let field_of_view = 0.6f32;
        let vertical = (field_of_view * 0.5).tan() * 0.9;
        let horizontal = vertical * aspect.max(0.1);
        let mut camera = Self {
            target,
            distance: 1.,
            yaw,
            pitch,
            field_of_view,
        };
        let (right, up) = camera.basis();
        let back = cross(right, up);
        let reach = (dot(sub(high, low), sub(high, low)).sqrt() * 0.5).max(1e-3);
        camera.distance = (0..8)
            .map(|corner| {
                let point = [0, 1, 2].map(|axis| {
                    if corner >> axis & 1 == 1 {
                        high[axis]
                    } else {
                        low[axis]
                    }
                });
                let offset = sub(point, target);
                let depth = dot(offset, back);
                depth
                    + (dot(offset, right).abs() / horizontal).max(dot(offset, up).abs() / vertical)
            })
            .fold(reach * 0.5, f32::max);
        camera
    }

    pub fn basis(&self) -> (Point, Point) {
        let view = View::new(self, 1, 1);
        (view.right, view.up)
    }
}

pub(crate) fn bounds(placed: &[Placed<'_>]) -> Option<(Point, Point)> {
    placed
        .iter()
        .flat_map(|item| item.mesh.positions.iter().map(|p| item.matrix.apply(*p)))
        .fold(None, |acc: Option<(Point, Point)>, p| {
            Some(match acc {
                None => (p, p),
                Some((low, high)) => (
                    [0, 1, 2].map(|axis| low[axis].min(p[axis])),
                    [0, 1, 2].map(|axis| high[axis].max(p[axis])),
                ),
            })
        })
}

fn mix(color: [u8; 3], other: [u8; 3], amount: f32) -> [u8; 3] {
    [0, 1, 2].map(|i| (color[i] as f32 * (1. - amount) + other[i] as f32 * amount).round() as u8)
}

pub(crate) fn render(
    placed: &[Placed<'_>],
    camera: &Camera,
    width: usize,
    height: usize,
    palette: Palette,
) -> Frame {
    let (width, height) = if width * height > MAX_PIXELS {
        let shrink = (MAX_PIXELS as f32 / (width * height) as f32).sqrt();
        (
            (width as f32 * shrink) as usize,
            (height as f32 * shrink) as usize,
        )
    } else {
        (width, height)
    };
    let count = width * height;
    let mut frame = Frame {
        width,
        height,
        rgb: Vec::with_capacity(count * 3),
        parts: vec![0; count],
        depth: vec![0.; count],
        triangles: 0,
    };
    let mut shade = vec![palette.background; count];
    let view = View::new(camera, width, height);
    let light = normalize(
        [0, 1, 2]
            .map(|axis| -0.45 * view.right[axis] + 0.75 * view.up[axis] + 0.6 * view.back[axis]),
    );
    let mut budget = MAX_TRIANGLES;
    for item in placed {
        let world: Vec<Point> = item
            .mesh
            .positions
            .iter()
            .map(|p| item.matrix.apply(*p))
            .collect();
        let screen: Vec<Option<[f32; 3]>> = world.iter().map(|p| view.project(*p)).collect();
        let base = match item.emphasis {
            Emphasis::Dimmed => mix(item.color, mix(palette.background, [140; 3], 0.5), 0.6),
            Emphasis::Selected => mix(item.color, palette.accent, 0.25),
            Emphasis::Highlighted => mix(item.color, palette.accent, 0.6),
            Emphasis::Normal => item.color,
        };
        for triangle in &item.mesh.triangles {
            if budget == 0 {
                break;
            }
            budget -= 1;
            let [a, b, c] = triangle.map(|index| index as usize);
            let (Some(Some(sa)), Some(Some(sb)), Some(Some(sc))) =
                (screen.get(a), screen.get(b), screen.get(c))
            else {
                continue;
            };
            let mut normal = normalize(cross(sub(world[b], world[a]), sub(world[c], world[a])));
            if dot(normal, sub(view.eye, world[a])) < 0. {
                normal = normal.map(|value| -value);
            }
            let intensity = 0.42 + 0.58 * dot(normal, light).max(0.);
            let color = base.map(|channel| (channel as f32 * intensity).min(255.) as u8);
            frame.triangles += 1;
            fill(&mut frame, &mut shade, [*sa, *sb, *sc], item.part, color);
        }
    }
    outline(&mut frame, &mut shade, placed, palette);
    for pixel in shade {
        frame.rgb.extend_from_slice(&pixel);
    }
    frame
}

fn fill(
    frame: &mut Frame,
    shade: &mut [[u8; 3]],
    vertices: [[f32; 3]; 3],
    part: u16,
    color: [u8; 3],
) {
    let [a, b, c] = vertices;
    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    if area.abs() < 1e-6 {
        return;
    }
    let edges = [(b, c), (c, a), (a, b)].map(|(p, q)| {
        let step_x = -(q[1] - p[1]) / area;
        let step_y = (q[0] - p[0]) / area;
        (step_x, step_y, -(step_x * p[0] + step_y * p[1]))
    });
    let low_y = a[1].min(b[1]).min(c[1]).floor().max(0.) as usize;
    let high_y = (a[1].max(b[1]).max(c[1]).ceil().max(0.) as usize).min(frame.height);
    let bound_x = (
        a[0].min(b[0]).min(c[0]).floor().max(0.),
        a[0].max(b[0]).max(c[0]).ceil().min(frame.width as f32),
    );
    let id = part + 1;
    for y in low_y..high_y {
        let center_y = y as f32 + 0.5;
        let mut span = (bound_x.0, bound_x.1);
        let mut weights = [0.; 3];
        for (index, (step_x, step_y, offset)) in edges.into_iter().enumerate() {
            let row = step_y * center_y + offset;
            weights[index] = row;
            if step_x > 0. {
                span.0 = span.0.max(-row / step_x - 0.5);
            } else if step_x < 0. {
                span.1 = span.1.min(-row / step_x - 0.5);
            } else if row < 0. {
                span = (1., 0.);
            }
        }
        if span.0 > span.1 {
            continue;
        }
        let first = span.0.ceil().max(0.) as usize;
        let last = (span.1.floor() as usize).min(frame.width.saturating_sub(1));
        let row = y * frame.width;
        for x in first..=last {
            let center_x = x as f32 + 0.5;
            let w = [0, 1, 2].map(|i| weights[i] + edges[i].0 * center_x);
            if w[0] < -1e-4 || w[1] < -1e-4 || w[2] < -1e-4 {
                continue;
            }
            let depth = w[0] * a[2] + w[1] * b[2] + w[2] * c[2];
            let index = row + x;
            if depth > frame.depth[index] {
                frame.depth[index] = depth;
                frame.parts[index] = id;
                shade[index] = color;
            }
        }
    }
}

fn outline(frame: &mut Frame, shade: &mut [[u8; 3]], placed: &[Placed<'_>], palette: Palette) {
    let mut chosen = vec![false; usize::from(u16::MAX) + 1];
    for item in placed
        .iter()
        .filter(|item| item.emphasis == Emphasis::Selected)
    {
        chosen[usize::from(item.part) + 1] = true;
    }
    let selected = |id: u16| chosen[usize::from(id)];
    let (width, height) = (frame.width, frame.height);
    let mut marks = vec![None; width * height];
    for y in 0..height {
        for x in 0..width {
            let index = y * width + x;
            let id = frame.parts[index];
            if id == 0 {
                continue;
            }
            let depth = frame.depth[index];
            let neighbours = [
                (x > 0).then(|| index - 1),
                (x + 1 < width).then(|| index + 1),
                (y > 0).then(|| index - width),
                (y + 1 < height).then(|| index + width),
            ];
            let mut boundary = false;
            let mut crease = false;
            for other in neighbours.into_iter().flatten() {
                let other_id = frame.parts[other];
                if other_id != id && (other_id == 0 || frame.depth[other] < depth) {
                    boundary = true;
                } else if other_id == id && frame.depth[other] < depth * 0.93 {
                    crease = true;
                }
            }
            if boundary && selected(id) {
                marks[index] = Some(palette.accent);
            } else if boundary || crease {
                marks[index] = Some(mix(shade[index], [0, 0, 0], 0.55));
            }
        }
    }
    for (index, mark) in marks.into_iter().enumerate() {
        if let Some(color) = mark {
            shade[index] = color;
        }
    }
}

impl Frame {
    pub fn part_at(&self, x: f32, y: f32) -> Option<u16> {
        if !(x >= 0. && y >= 0.) {
            return None;
        }
        let (x, y) = (x as usize, y as usize);
        (x < self.width && y < self.height)
            .then(|| self.parts[y * self.width + x])
            .and_then(|id| id.checked_sub(1))
    }

    pub fn netpbm(&self) -> Vec<u8> {
        let mut bytes = format!("P6\n{} {}\n255\n", self.width, self.height).into_bytes();
        bytes.extend_from_slice(&self.rgb);
        bytes
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    const PALETTE: Palette = Palette {
        background: [20, 24, 30],
        accent: [120, 240, 210],
    };

    fn place(part: u16, mesh: &Mesh, offset: Point) -> Placed<'_> {
        Placed {
            part,
            mesh,
            matrix: Matrix::translation(offset),
            color: [200, 120, 80],
            emphasis: Emphasis::Normal,
        }
    }

    fn front_camera() -> Camera {
        Camera {
            target: [0., 0., 0.],
            distance: 10.,
            yaw: 0.,
            pitch: 0.,
            field_of_view: 0.8,
        }
    }

    #[test]
    fn nearer_geometry_wins_each_pixel_regardless_of_draw_order() {
        let cube = Mesh::cuboid([2., 2., 2.]);
        let near = place(7, &cube, [0., 0., 2.]);
        let far = place(3, &cube, [0., 0., -2.]);
        for order in [
            vec![near, far],
            vec![
                place(3, &cube, [0., 0., -2.]),
                place(7, &cube, [0., 0., 2.]),
            ],
        ] {
            let frame = render(&order, &front_camera(), 200, 120, PALETTE);
            assert_eq!(frame.part_at(100., 60.), Some(7));
        }
    }

    #[test]
    fn intersecting_parts_split_by_depth_per_pixel() {
        let slab = Mesh::cuboid([4., 3., 0.1]);
        let turned = |part: u16, degrees: f32| Placed {
            matrix: Matrix::transform([0.; 3], [0., degrees, 0.], [1.; 3], [0.; 3]),
            ..place(part, &slab, [0.; 3])
        };
        for order in [[(1, 30.), (2, -30.)], [(2, -30.), (1, 30.)]] {
            let placed = order.map(|(part, degrees)| turned(part, degrees));
            let frame = render(&placed, &front_camera(), 300, 200, PALETTE);
            assert_eq!(frame.part_at(110., 100.), Some(1), "left of the crossing");
            assert_eq!(frame.part_at(190., 100.), Some(2), "right of the crossing");
        }
    }

    #[test]
    fn picking_reads_actual_geometry_and_misses_background() {
        let ring = Mesh::torus(2., 0.4, 48, 12);
        let frame = render(
            &[place(4, &ring, [0.; 3])],
            &Camera {
                pitch: 1.5,
                ..front_camera()
            },
            240,
            240,
            PALETTE,
        );
        assert_eq!(
            frame.part_at(120., 120.),
            None,
            "the hole in the ring picks nothing"
        );
        let on_ring = (0..240).find_map(|x| frame.part_at(x as f32, 120.));
        assert_eq!(on_ring, Some(4));
        assert_eq!(frame.part_at(-1., 5.), None);
        assert_eq!(frame.part_at(5000., 5.), None);
    }

    #[test]
    fn framing_keeps_the_whole_assembly_inside_the_view() {
        let cube = Mesh::cuboid([4., 1., 1.]);
        let placed = [
            place(0, &cube, [10., 0., 0.]),
            place(1, &cube, [-10., 0., 3.]),
        ];
        let camera = Camera::framing(bounds(&placed).unwrap(), 0.7, 0.4, 1.6);
        for item in &placed {
            for p in &item.mesh.positions {
                let [x, y, _] = camera.project(item.matrix.apply(*p), 320, 200).unwrap();
                assert!(
                    (0. ..=320.).contains(&x) && (0. ..=200.).contains(&y),
                    "{x} {y}"
                );
            }
        }
    }

    #[test]
    fn selected_part_gets_accent_outline_and_others_dim() {
        let cube = Mesh::cuboid([2., 2., 2.]);
        let selected = Placed {
            emphasis: Emphasis::Selected,
            ..place(0, &cube, [-2., 0., 0.])
        };
        let dimmed = Placed {
            emphasis: Emphasis::Dimmed,
            ..place(1, &cube, [2., 0., 0.])
        };
        let normal = render(
            &[place(1, &cube, [2., 0., 0.])],
            &front_camera(),
            200,
            120,
            PALETTE,
        );
        let frame = render(&[selected, dimmed], &front_camera(), 200, 120, PALETTE);
        let pixel = |f: &Frame, x: usize, y: usize| f.rgb[(y * f.width + x) * 3..][..3].to_vec();
        assert!(
            frame.rgb.chunks(3).any(|p| p == PALETTE.accent),
            "accent outline present"
        );
        let dim = pixel(&frame, 130, 60);
        let full = pixel(&normal, 130, 60);
        assert!(
            dim.iter().sum::<u8>() as u32 != full.iter().map(|v| *v as u32).sum::<u32>()
                || dim != full
        );
        assert!(dim[0] < full[0], "dimmed part moves toward the background");
    }

    #[test]
    fn dimmed_dark_part_stays_distinct_from_a_dark_background() {
        let cube = Mesh::cuboid([2., 2., 2.]);
        let rubber = |emphasis| Placed {
            color: [52, 56, 62],
            emphasis,
            ..place(1, &cube, [0., 0., 0.])
        };
        let normal = render(
            &[rubber(Emphasis::Normal)],
            &front_camera(),
            200,
            120,
            PALETTE,
        );
        let dimmed = render(
            &[rubber(Emphasis::Dimmed)],
            &front_camera(),
            200,
            120,
            PALETTE,
        );
        let pixel = |f: &Frame| f.rgb[(60 * f.width + 100) * 3..][..3].to_vec();
        let distance = pixel(&dimmed)
            .iter()
            .zip(PALETTE.background)
            .map(|(a, b)| (i32::from(*a) - i32::from(b)).abs())
            .sum::<i32>();
        assert!(
            distance >= 60,
            "dimmed {:?} vs background {:?}",
            pixel(&dimmed),
            PALETTE.background
        );
        assert_ne!(pixel(&dimmed), pixel(&normal));
    }

    #[test]
    fn netpbm_header_matches_frame_size() {
        let frame = render(&[], &front_camera(), 3, 2, PALETTE);
        let bytes = frame.netpbm();
        assert!(bytes.starts_with(b"P6\n3 2\n255\n"));
        assert_eq!(bytes.len(), 11 + 18);
    }

    #[test]
    fn extrusion_and_tube_produce_closed_shapes() {
        let star: Vec<[f32; 2]> = (0..10)
            .map(|i| {
                let r = if i % 2 == 0 { 1. } else { 0.4 };
                let a = std::f32::consts::TAU * i as f32 / 10.;
                [r * a.cos(), r * a.sin()]
            })
            .collect();
        let solid = Mesh::extrusion(&star, 0.5);
        assert_eq!(solid.triangles.len(), 10 * 2 + 8 * 2);
        let chain = Mesh::tube(&[[0., 0., 0.], [1., 0., 0.], [1., 1., 0.]], 0.05, 6, true);
        assert_eq!(chain.triangles.len(), 3 * 6 * 2);
    }

    #[test]
    fn cooler_scale_frame_renders_within_budget() {
        let fin = Mesh::cuboid([0.083, 3.75, 0.95]);
        let fan = Mesh::frustum(1.9, 1.9, 0.38, 96);
        let blade = Mesh::extrusion(&[[0.4, 0.], [1.7, 0.2], [1.6, 0.6], [0.4, 0.2]], 0.02);
        let plate = Mesh::cuboid([3.55, 3.55, 0.31]);
        let board = Mesh::cuboid([5.4, 4.33, 0.14]);
        let mut placed = vec![
            place(4, &board, [0., 0., 0.]),
            place(3, &plate, [0., 0., 1.0]),
        ];
        placed.extend((0..21).map(|i| place(2, &fin, [(i as f32 - 10.) * 0.185, 0., 2.2])));
        placed.push(place(1, &fan, [0., 0., 4.0]));
        placed.extend((0..9).map(|i| Placed {
            matrix: Matrix::transform([0., 0., 4.2], [0., 0., 40. * i as f32], [1.; 3], [0.; 3]),
            ..place(0, &blade, [0.; 3])
        }));
        let camera = Camera::framing(bounds(&placed).unwrap(), -0.63, 0.43, 1440. / 840.);
        let started = Instant::now();
        let runs = 5;
        for _ in 0..runs {
            let frame = render(&placed, &camera, 1440, 840, PALETTE);
            assert!(frame.triangles > 500);
        }
        let average = started.elapsed() / runs;
        eprintln!("cooler frame 1440x840: {average:?} per frame");
    }
}
