use std::collections::BTreeMap;

pub(crate) type Cell = (usize, isize);
type Point = (f64, f64);

pub(crate) const PERIOD: f64 = 8.0;
pub(crate) const DASH: f64 = 5.0;
pub(crate) const SPEED: f64 = 1.6;

const STEP: f64 = 0.4;

pub(crate) fn seed(key: &str) -> u64 {
    key.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

pub(crate) fn lit(at: f64, shift: f64) -> bool {
    (at - shift).rem_euclid(PERIOD) < DASH
}

pub(crate) fn braille(mask: u8) -> char {
    char::from_u32(0x2800 + u32::from(mask)).unwrap_or(' ')
}

pub(crate) struct Curve {
    samples: Vec<(Point, f64)>,
}

fn centre((col, row): Cell) -> Point {
    ((col as f64 + 0.5) * 2.0, (row as f64 + 0.5) * 4.0)
}

fn length(a: Point, b: Point) -> f64 {
    ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()
}

fn cubic(out: &mut Vec<Point>, [p0, p1, p2, p3]: [Point; 4]) {
    let estimate = length(p0, p1) + length(p1, p2) + length(p2, p3);
    let count = ((estimate / STEP).ceil() as usize).max(8);
    for index in 0..=count {
        let t = index as f64 / count as f64;
        let u = 1.0 - t;
        let weight = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        out.push((
            weight[0] * p0.0 + weight[1] * p1.0 + weight[2] * p2.0 + weight[3] * p3.0,
            weight[0] * p0.1 + weight[1] * p1.1 + weight[2] * p2.1 + weight[3] * p3.1,
        ));
    }
}

impl Curve {
    fn new(points: Vec<Point>) -> Self {
        let mut at = 0.0;
        let mut samples = Vec::with_capacity(points.len());
        for (index, point) in points.iter().enumerate() {
            if index > 0 {
                at += length(points[index - 1], *point);
            }
            samples.push((*point, at));
        }
        Self { samples }
    }

    fn cell((x, y): Point) -> (isize, isize) {
        (
            (x.floor() as isize).div_euclid(2),
            (y.floor() as isize).div_euclid(4),
        )
    }

    #[cfg(test)]
    pub(crate) fn length(&self) -> f64 {
        self.samples.last().map_or(0.0, |(_, at)| *at)
    }

    #[cfg(test)]
    pub(crate) fn dash_starts(&self, shift: f64) -> Vec<f64> {
        let mut starts = Vec::new();
        let mut before = false;
        for (_, at) in &self.samples {
            let now = lit(*at, shift);
            if now && !before {
                starts.push(*at);
            }
            before = now;
        }
        starts
    }

    /// The cells the stroke passes through, in order from the raiser, each joined to the next
    /// along an edge so a box-drawing path can follow them.
    pub(crate) fn cells(&self) -> Vec<Cell> {
        let mut cells: Vec<(isize, isize)> = Vec::new();
        for (point, _) in &self.samples {
            let next = Self::cell(*point);
            let Some(last) = cells.last().copied() else {
                cells.push(next);
                continue;
            };
            if next == last {
                continue;
            }
            if next.0 != last.0 && next.1 != last.1 {
                let horizontal = (next.0, last.1);
                let vertical = (last.0, next.1);
                let miss =
                    |cell: (isize, isize)| length(centre((cell.0.max(0) as usize, cell.1)), *point);
                cells.push(if miss(horizontal) <= miss(vertical) {
                    horizontal
                } else {
                    vertical
                });
            }
            cells.push(next);
        }
        cells
            .into_iter()
            .filter_map(|(col, row)| Some((usize::try_from(col).ok()?, row)))
            .collect()
    }

    /// The braille dots of the stroke that are inside a dash at `shift`, one mask per cell.
    pub(crate) fn dots(&self, shift: f64) -> BTreeMap<Cell, u8> {
        let mut cells: BTreeMap<Cell, u8> = BTreeMap::new();
        for ((x, y), at) in &self.samples {
            if !lit(*at, shift) {
                continue;
            }
            let (dot_x, dot_y) = (x.floor() as isize, y.floor() as isize);
            let Ok(col) = usize::try_from(dot_x.div_euclid(2)) else {
                continue;
            };
            let bit = match (dot_x.rem_euclid(2), dot_y.rem_euclid(4)) {
                (0, 0) => 0x01,
                (0, 1) => 0x02,
                (0, 2) => 0x04,
                (0, _) => 0x40,
                (_, 0) => 0x08,
                (_, 1) => 0x10,
                (_, 2) => 0x20,
                _ => 0x80,
            };
            *cells.entry((col, dot_y.div_euclid(4))).or_insert(0) |= bit;
        }
        cells
    }
}

/// A fluid sweep from `start` to `end`: horizontal where it leaves and where it arrives, with a
/// gentle bow through the middle that the seed picks, so wires from one raiser fan out instead of
/// stacking.
pub(crate) fn sweep(start: Cell, end: Cell, seed: u64, top: usize) -> Curve {
    let from = (start.0 as f64 * 2.0 + 0.5, centre(start).1);
    let to = ((end.0 as f64 + 1.0) * 2.0 - 0.5, centre(end).1);
    let sign = if seed & 1 == 0 { 1.0 } else { -1.0 };
    let bow = sign * (1 + (seed >> 8) % 3) as f64 * 4.0;
    let mid_y = (from.1 + to.1) / 2.0;
    let bow = if mid_y + bow < top as f64 * 4.0 {
        bow.abs()
    } else {
        bow
    };
    let middle = ((from.0 + to.0) / 2.0, mid_y + bow);
    let mut points = Vec::new();
    for (a, b) in [(from, middle), (middle, to)] {
        let reach = (b.0 - a.0) / 2.0;
        cubic(&mut points, [a, (a.0 + reach, a.1), (b.0 - reach, b.1), b]);
    }
    Curve::new(points)
}
