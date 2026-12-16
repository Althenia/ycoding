use std::f32::consts::TAU;

pub(crate) type Point = [f32; 3];

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Mesh {
    pub positions: Vec<Point>,
    pub triangles: Vec<[u32; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Matrix([[f32; 4]; 3]);

impl Matrix {
    pub const IDENTITY: Self = Self([[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.]]);

    pub fn translation(offset: Point) -> Self {
        let mut matrix = Self::IDENTITY;
        for (axis, value) in offset.into_iter().enumerate() {
            matrix.0[axis][3] = value;
        }
        matrix
    }

    pub fn transform(
        translation: Point,
        rotation_degrees: Point,
        scale: Point,
        pivot: Point,
    ) -> Self {
        let [x, y, z] = rotation_degrees.map(f32::to_radians);
        let (sx, cx) = x.sin_cos();
        let (sy, cy) = y.sin_cos();
        let (sz, cz) = z.sin_cos();
        let rotation = [
            [cy * cz, -cy * sz, sy],
            [cx * sz + sx * sy * cz, cx * cz - sx * sy * sz, -sx * cy],
            [sx * sz - cx * sy * cz, sx * cz + cx * sy * sz, cx * cy],
        ];
        let mut rows = [[0.; 4]; 3];
        for row in 0..3 {
            for column in 0..3 {
                rows[row][column] = rotation[row][column] * scale[column];
            }
            let turned: f32 = (0..3).map(|column| rows[row][column] * pivot[column]).sum();
            rows[row][3] = translation[row] + pivot[row] - turned;
        }
        Self(rows)
    }

    pub fn linear(rotation: [[f32; 3]; 3], pivot: Point) -> Self {
        let mut rows = [[0.; 4]; 3];
        for row in 0..3 {
            rows[row][..3].copy_from_slice(&rotation[row]);
            rows[row][3] = pivot[row] - dot(rotation[row], pivot);
        }
        Self(rows)
    }

    pub fn then(self, inner: Self) -> Self {
        let mut rows = [[0.; 4]; 3];
        for row in 0..3 {
            for column in 0..4 {
                rows[row][column] = (0..3)
                    .map(|k| self.0[row][k] * inner.0[k][column])
                    .sum::<f32>()
                    + if column == 3 { self.0[row][3] } else { 0. };
            }
        }
        Self(rows)
    }

    pub fn apply(&self, point: Point) -> Point {
        let m = &self.0;
        [0, 1, 2].map(|row| {
            m[row][0] * point[0] + m[row][1] * point[1] + m[row][2] * point[2] + m[row][3]
        })
    }
}

impl Mesh {
    fn quad(&mut self, corners: [u32; 4]) {
        self.triangles.push([corners[0], corners[1], corners[2]]);
        self.triangles.push([corners[0], corners[2], corners[3]]);
    }

    fn ring(&mut self, center: Point, radius: f32, segments: u32) -> u32 {
        let start = self.positions.len() as u32;
        for index in 0..segments {
            let angle = TAU * index as f32 / segments as f32;
            self.positions.push([
                center[0] + radius * angle.cos(),
                center[1],
                center[2] - radius * angle.sin(),
            ]);
        }
        start
    }

    fn cap(&mut self, ring: u32, center: Point, segments: u32) {
        let middle = self.positions.len() as u32;
        self.positions.push(center);
        for index in 0..segments {
            self.triangles
                .push([middle, ring + index, ring + (index + 1) % segments]);
        }
    }

    pub fn cuboid(size: Point) -> Self {
        let [x, y, z] = size.map(|value| value * 0.5);
        let mut mesh = Self {
            positions: [-1., 1.]
                .into_iter()
                .flat_map(|w| {
                    [
                        [-x, -y, w * z],
                        [x, -y, w * z],
                        [x, y, w * z],
                        [-x, y, w * z],
                    ]
                })
                .collect(),
            triangles: Vec::with_capacity(12),
        };
        for corners in [
            [0, 3, 2, 1],
            [4, 5, 6, 7],
            [0, 1, 5, 4],
            [1, 2, 6, 5],
            [2, 3, 7, 6],
            [3, 0, 4, 7],
        ] {
            mesh.quad(corners);
        }
        mesh
    }

    pub fn frustum(bottom: f32, top: f32, height: f32, segments: u32) -> Self {
        let segments = segments.clamp(3, 128);
        let mut mesh = Self::default();
        let low = mesh.ring([0., -height / 2., 0.], bottom, segments);
        let high = mesh.ring([0., height / 2., 0.], top, segments);
        for index in 0..segments {
            let next = (index + 1) % segments;
            mesh.quad([low + index, low + next, high + next, high + index]);
        }
        mesh.cap(low, [0., -height / 2., 0.], segments);
        mesh.cap(high, [0., height / 2., 0.], segments);
        mesh
    }

    pub fn sphere(radius: f32, segments: u32) -> Self {
        let segments = segments.clamp(4, 96);
        let rings = segments / 2;
        let mut mesh = Self::default();
        for ring in 0..=rings {
            let polar = std::f32::consts::PI * ring as f32 / rings as f32;
            for index in 0..segments {
                let angle = TAU * index as f32 / segments as f32;
                mesh.positions.push([
                    radius * polar.sin() * angle.cos(),
                    radius * polar.sin() * angle.sin(),
                    radius * polar.cos(),
                ]);
            }
        }
        for ring in 0..rings {
            for index in 0..segments {
                let next = (index + 1) % segments;
                let (a, b) = (ring * segments, (ring + 1) * segments);
                mesh.quad([a + index, b + index, b + next, a + next]);
            }
        }
        mesh
    }

    pub fn torus(major: f32, minor: f32, segments: u32, sides: u32) -> Self {
        let segments = segments.clamp(3, 192);
        let sides = sides.clamp(3, 48);
        let mut mesh = Self::default();
        for index in 0..segments {
            let around = TAU * index as f32 / segments as f32;
            for side in 0..sides {
                let tube = TAU * side as f32 / sides as f32;
                let reach = major + minor * tube.cos();
                mesh.positions.push([
                    reach * around.cos(),
                    minor * tube.sin(),
                    reach * around.sin(),
                ]);
            }
        }
        for index in 0..segments {
            for side in 0..sides {
                let corner = |i: u32, s: u32| (i % segments) * sides + s % sides;
                mesh.quad([
                    corner(index, side),
                    corner(index + 1, side),
                    corner(index + 1, side + 1),
                    corner(index, side + 1),
                ]);
            }
        }
        mesh
    }

    pub fn extrusion(outline: &[[f32; 2]], depth: f32) -> Self {
        let count = outline.len() as u32;
        let mut mesh = Self::default();
        if count < 3 {
            return mesh;
        }
        for z in [-depth / 2., depth / 2.] {
            mesh.positions
                .extend(outline.iter().map(|point| [point[0], point[1], z]));
        }
        for index in 0..count {
            let next = (index + 1) % count;
            mesh.quad([index, next, count + next, count + index]);
        }
        for [a, b, c] in ear_clip(outline) {
            mesh.triangles.push([c, b, a]);
            mesh.triangles.push([count + a, count + b, count + c]);
        }
        mesh
    }

    pub fn tube(path: &[Point], radius: f32, sides: u32, closed: bool) -> Self {
        let sides = sides.clamp(3, 32);
        let mut mesh = Self::default();
        let count = path.len();
        if count < 2 {
            return mesh;
        }
        for (index, point) in path.iter().enumerate() {
            let previous = if index == 0 {
                if closed { path[count - 1] } else { *point }
            } else {
                path[index - 1]
            };
            let next = if index + 1 == count {
                if closed { path[0] } else { *point }
            } else {
                path[index + 1]
            };
            let direction = normalize(sub(next, previous));
            let helper = if direction[2].abs() < 0.9 {
                [0., 0., 1.]
            } else {
                [1., 0., 0.]
            };
            let side = normalize(cross(direction, helper));
            let lift = cross(side, direction);
            for step in 0..sides {
                let angle = TAU * step as f32 / sides as f32;
                let (sin, cos) = angle.sin_cos();
                mesh.positions.push(
                    [0, 1, 2]
                        .map(|axis| point[axis] + radius * (cos * side[axis] + sin * lift[axis])),
                );
            }
        }
        let segments = if closed { count } else { count - 1 } as u32;
        for index in 0..segments {
            let next = (index + 1) % count as u32;
            for step in 0..sides {
                let around = (step + 1) % sides;
                mesh.quad([
                    index * sides + step,
                    next * sides + step,
                    next * sides + around,
                    index * sides + around,
                ]);
            }
        }
        mesh
    }
}

fn ear_clip(outline: &[[f32; 2]]) -> Vec<[u32; 3]> {
    let area: f32 = outline
        .iter()
        .zip(outline.iter().cycle().skip(1))
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum();
    let mut remaining: Vec<u32> = (0..outline.len() as u32).collect();
    if area < 0. {
        remaining.reverse();
    }
    let at = |index: u32| outline[index as usize];
    let turn = |a: [f32; 2], b: [f32; 2], c: [f32; 2]| {
        (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
    };
    let mut triangles = Vec::with_capacity(outline.len().saturating_sub(2));
    let mut guard = remaining.len() * remaining.len();
    while remaining.len() > 3 && guard > 0 {
        guard -= 1;
        let count = remaining.len();
        let ear = (0..count).find(|&i| {
            let (a, b, c) = (
                remaining[(i + count - 1) % count],
                remaining[i],
                remaining[(i + 1) % count],
            );
            turn(at(a), at(b), at(c)) > 0.
                && remaining.iter().all(|&other| {
                    [a, b, c].contains(&other)
                        || turn(at(a), at(b), at(other)) < 0.
                        || turn(at(b), at(c), at(other)) < 0.
                        || turn(at(c), at(a), at(other)) < 0.
                })
        });
        let Some(i) = ear else { break };
        triangles.push([
            remaining[(i + count - 1) % count],
            remaining[i],
            remaining[(i + 1) % count],
        ]);
        remaining.remove(i);
    }
    if remaining.len() == 3 {
        triangles.push([remaining[0], remaining[1], remaining[2]]);
    }
    triangles
}

pub(crate) fn sub(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn dot(a: Point, b: Point) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub(crate) fn normalize(a: Point) -> Point {
    let length = dot(a, a).sqrt();
    if length > f32::EPSILON {
        a.map(|value| value / length)
    } else {
        [0., 0., 1.]
    }
}
