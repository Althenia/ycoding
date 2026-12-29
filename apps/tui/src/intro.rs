use crate::{
    chrome::{INFO, LABEL, NOTE, PEAK, RIDGE, SUN, TEXT, WARNING},
    projects::Canvas,
    style::Color,
};
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

struct Landscape {
    width: usize,
    height: usize,
    cells: Vec<(usize, usize, char, Color)>,
}

thread_local! {
    static LANDSCAPES: RefCell<VecDeque<Rc<Landscape>>> = const { RefCell::new(VecDeque::new()) };
}

fn sky(u: f64, v: f64, x: usize, y: usize, aspect: f64) -> Option<Color> {
    let sample = (x as f64 * 135.1 + y as f64 * 293.9).sin() * 43758.545;
    let n = sample - sample.floor();
    let front = 0.78 + 0.12 * (7. * u - 3.5).sin() + 0.03 * (27. * u).sin();
    if v > front {
        return (v < front + 0.025 || n > 0.92 + (v - front) * 0.4).then_some(PEAK);
    }
    let middle = 0.59 + 0.115 * (9. * u - 1.6).sin() + 0.025 * (33. * u).sin() + 0.04 * (n - 0.5);
    if v > middle {
        return if v < middle + 0.02 {
            Some(NOTE)
        } else if n > 0.38 + (v - middle) * 1.8 {
            Some(RIDGE)
        } else {
            (n > 0.34).then_some(PEAK)
        };
    }
    let back = 0.43 + 0.11 * (7. * u + 0.3).sin() + 0.025 * (32. * u).sin() + 0.028 * (n - 0.5);
    if v > back {
        return Some(if v < back + 0.025 {
            INFO
        } else if n > (v - back) * 2. + 0.13 {
            NOTE
        } else {
            RIDGE
        });
    }
    if ((u - 0.64) * aspect).powi(2) + (v - 0.37).powi(2) < 0.226_f64.powi(2) {
        return if v > 0.37 && y.is_multiple_of(4) {
            None
        } else if v < 0.29 {
            Some(TEXT)
        } else if v < 0.38 {
            Some(WARNING)
        } else {
            Some(SUN)
        };
    }
    if v > 0.32 && y.is_multiple_of(3) && n > 0.47 + (u - 0.64).abs() * 0.65 {
        return Some(if v > 0.49 { SUN } else { PEAK });
    }
    (n > 0.992 && v < 0.3).then_some(LABEL)
}

impl Landscape {
    fn new(width: usize, height: usize) -> Self {
        const MASKS: [u32; 8] = [1, 2, 4, 64, 8, 16, 32, 128];
        let aspect = width as f64 / (2 * height) as f64;
        let mut cells = Vec::with_capacity(width * height);
        for row in 0..height {
            for col in 0..width {
                let mut dots = 0;
                let mut colors = [(LABEL, 0u8); 8];
                let mut count = 0;
                for (bit, mask) in MASKS.into_iter().enumerate() {
                    let x = col * 2 + bit / 4;
                    let y = row * 4 + bit % 4;
                    let Some(ink) = sky(
                        x as f64 / (2 * width) as f64,
                        y as f64 / (4 * height) as f64,
                        x,
                        y,
                        aspect,
                    ) else {
                        continue;
                    };
                    dots |= mask;
                    if let Some((_, weight)) =
                        colors[..count].iter_mut().find(|(tone, _)| *tone == ink)
                    {
                        *weight += 1;
                    } else {
                        colors[count] = (ink, 1);
                        count += 1;
                    }
                }
                if let Some(&(ink, _)) = colors[..count]
                    .iter()
                    .rev()
                    .max_by_key(|(_, weight)| *weight)
                    && let Some(symbol) = char::from_u32(0x2800 + dots)
                {
                    cells.push((col, row, symbol, ink));
                }
            }
        }
        Self {
            width,
            height,
            cells,
        }
    }
}

pub(crate) fn draw(canvas: &mut Canvas, left: usize, top: usize, width: usize, height: usize) {
    if width == 0 || height == 0 {
        return;
    }
    let image = LANDSCAPES.with_borrow_mut(|cache| {
        if let Some(image) = cache
            .iter()
            .find(|item| item.width == width && item.height == height)
        {
            return Rc::clone(image);
        }
        let image = Rc::new(Landscape::new(width, height));
        cache.truncate(3);
        cache.push_front(Rc::clone(&image));
        image
    });
    for &(x, y, symbol, ink) in &image.cells {
        canvas.text(
            left + x,
            top + y,
            left + width,
            symbol.encode_utf8(&mut [0; 4]),
            ink,
            false,
        );
    }
    if width > 25 && height >= 3 {
        canvas.text(
            left + width * 18 / 100,
            top + 1,
            left + width,
            "✦",
            WARNING,
            false,
        );
        canvas.text(
            left + width * 85 / 100,
            top + 2,
            left + width,
            "✧",
            INFO,
            false,
        );
    }
}
