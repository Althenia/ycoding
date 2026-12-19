use gpui::{Bounds, Hsla, Window, canvas, div, point, prelude::*, px, rgb, size};

use crate::presentation::ShellPalette;

const LIGHTS: [(f32, f32); 7] = [
    (0.12, 0.28),
    (0.27, 0.74),
    (0.41, 0.22),
    (0.58, 0.8),
    (0.72, 0.3),
    (0.86, 0.7),
    (0.93, 0.2),
];

pub(crate) fn level(value: Option<f64>) -> Option<f32> {
    value
        .filter(|value| value.is_finite())
        .map(|value| value.clamp(0., 1.) as f32)
}

pub(crate) fn percent(level: f32) -> u32 {
    (level * 100.).round() as u32
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Disc {
    pub x: f32,
    pub y: f32,
    pub radius: f32,
    pub alpha: f32,
}

pub(crate) fn discs(level: f32) -> Vec<Disc> {
    let level = level.clamp(0., 1.);
    LIGHTS
        .iter()
        .map(|&(x, y)| Disc {
            x,
            y,
            radius: 0.012 + 0.075 * level,
            alpha: 0.95 - 0.5 * level,
        })
        .collect()
}

pub(crate) fn sample(level: f32, palette: ShellPalette) -> impl IntoElement {
    div()
        .w_full()
        .h(px(104.))
        .rounded(px(8.))
        .overflow_hidden()
        .bg(rgb(palette.recess))
        .border_1()
        .border_color(rgb(palette.divider))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window: &mut Window, _| {
                    let (width, height) =
                        (f32::from(bounds.size.width), f32::from(bounds.size.height));
                    for disc in discs(level) {
                        let radius = disc.radius * height.max(width * 0.4);
                        let color: Hsla = rgb(palette.accent_graphic).into();
                        window.paint_quad(
                            gpui::fill(
                                Bounds::new(
                                    point(
                                        bounds.origin.x + px(disc.x * width - radius),
                                        bounds.origin.y + px(disc.y * height - radius),
                                    ),
                                    size(px(2. * radius), px(2. * radius)),
                                ),
                                color.opacity(disc.alpha * 0.55),
                            )
                            .corner_radii(px(radius)),
                        );
                    }
                    let subject = Bounds::new(
                        point(
                            bounds.origin.x + px(width * 0.5 - 14.),
                            bounds.origin.y + px(height * 0.5 - 30.),
                        ),
                        size(px(28.), px(60.)),
                    );
                    window.paint_quad(gpui::fill(subject, rgb(palette.ink)).corner_radii(px(10.)));
                },
            )
            .size_full(),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_is_clamped_to_zero_through_one_and_unavailable_stays_unavailable() {
        assert_eq!(level(Some(-0.4)), Some(0.));
        assert_eq!(level(Some(0.37)), Some(0.37));
        assert_eq!(level(Some(7.)), Some(1.));
        assert_eq!(level(Some(f64::NAN)), None);
        assert_eq!(level(None), None);
        assert_eq!(percent(0.376), 38);
    }

    #[test]
    fn more_blur_makes_larger_and_fainter_lights_without_moving_them() {
        let (sharp, soft) = (discs(0.), discs(1.));
        assert_eq!(sharp.len(), soft.len());
        for (a, b) in sharp.iter().zip(&soft) {
            assert!(b.radius > a.radius && b.alpha < a.alpha);
            assert_eq!((a.x, a.y), (b.x, b.y));
        }
        assert_eq!(discs(3.), soft);
    }
}
