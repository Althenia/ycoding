//! The processing glow: a flowing six-hue ring around the composer card while the Session runs,
//! with layered coloured halos spilling onto the desk and a matching `Working` shimmer.

use std::time::Duration;

use gpui::{
    AnimationExt as _, AnyElement, Bounds, BoxShadow, Corners, Div, ElementId, FontWeight, Pixels,
    Window, canvas, div, point, prelude::*, px, rgb,
};

use super::{motion, shell};
use crate::presentation::ShellPalette;

/// The root `glow` hue set, in sweep order: pink, orange, yellow, mint, sky, violet.
pub(crate) const HUES: [u32; 6] = [0xFF5FA2, 0xFF9F43, 0xFFD66B, 0x5EF0B5, 0x6FB7FF, 0xA98BFF];
pub(crate) const PERIOD: Duration = Duration::from_millis(4000);
pub(crate) const EASE: Duration = Duration::from_millis(600);
pub(crate) const RING: f32 = 2.;
const HALO_DARK: f32 = 0.45;
const HALO_DAYLIGHT: f32 = 0.22;
const STEP: f32 = 12.;
const ARC_STEPS: usize = 6;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Glow {
    #[default]
    Off,
    Static,
    Flowing,
}

/// The glow follows execution: it flows while the Session runs and no gate waits, holds a still
/// gradient when motion is reduced or animations are off, and is absent otherwise.
pub(crate) fn mode(running: bool, gated: bool, animate: bool) -> Glow {
    match (running && !gated, animate) {
        (false, _) => Glow::Off,
        (true, true) => Glow::Flowing,
        (true, false) => Glow::Static,
    }
}

pub(crate) fn daylight(palette: ShellPalette) -> bool {
    let channel = |shift: u32| ((palette.canvas >> shift) & 0xff) as f32;
    (channel(16) + channel(8) + channel(0)) / 3. > 127.
}

pub(crate) fn halo_strength(palette: ShellPalette) -> f32 {
    if daylight(palette) {
        HALO_DAYLIGHT
    } else {
        HALO_DARK
    }
}

/// The hue at `position` along the cyclic sweep, blended between neighbouring stops.
pub(crate) fn hue(position: f32) -> u32 {
    let scaled = position.rem_euclid(1.) * HUES.len() as f32;
    let index = scaled.floor() as usize % HUES.len();
    let (from, to) = (HUES[index], HUES[(index + 1) % HUES.len()]);
    let amount = scaled.fract();
    let channel = |shift: u32| {
        let a = ((from >> shift) & 0xff) as f32;
        let b = ((to >> shift) & 0xff) as f32;
        ((a + (b - a) * amount).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

#[derive(Clone, Copy)]
struct Sample {
    base: (f32, f32),
    normal: (f32, f32),
    radius: f32,
}

impl Sample {
    fn at(self, reach: f32) -> (f32, f32) {
        (
            self.base.0 + self.normal.0 * reach,
            self.base.1 + self.normal.1 * reach,
        )
    }
}

/// Samples clockwise around a rounded card from the end of its top-left corner. Each sample
/// carries a corner centre (or an edge point) and an outward normal, so the inner and outer
/// contours of the ring share one parameter.
fn contour(card: Bounds<Pixels>, radius: f32) -> Vec<Sample> {
    let (x0, y0) = (f32::from(card.origin.x), f32::from(card.origin.y));
    let (x1, y1) = (
        x0 + f32::from(card.size.width),
        y0 + f32::from(card.size.height),
    );
    let radius = radius.min((x1 - x0) / 2.).min((y1 - y0) / 2.).max(0.);
    let mut samples = Vec::new();
    let edge = |from: (f32, f32), to: (f32, f32), normal: (f32, f32), out: &mut Vec<Sample>| {
        let length = ((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt();
        let steps = (length / STEP).ceil().max(1.) as usize;
        for step in 0..steps {
            let amount = step as f32 / steps as f32;
            out.push(Sample {
                base: (
                    from.0 + (to.0 - from.0) * amount,
                    from.1 + (to.1 - from.1) * amount,
                ),
                normal,
                radius: 0.,
            });
        }
    };
    let arc = |center: (f32, f32), start: f32, out: &mut Vec<Sample>| {
        for step in 0..ARC_STEPS {
            let angle = (start + 90. * step as f32 / ARC_STEPS as f32).to_radians();
            out.push(Sample {
                base: center,
                normal: (angle.cos(), angle.sin()),
                radius,
            });
        }
    };
    edge(
        (x0 + radius, y0),
        (x1 - radius, y0),
        (0., -1.),
        &mut samples,
    );
    arc((x1 - radius, y0 + radius), -90., &mut samples);
    edge((x1, y0 + radius), (x1, y1 - radius), (1., 0.), &mut samples);
    arc((x1 - radius, y1 - radius), 0., &mut samples);
    edge((x1 - radius, y1), (x0 + radius, y1), (0., 1.), &mut samples);
    arc((x0 + radius, y1 - radius), 90., &mut samples);
    edge(
        (x0, y1 - radius),
        (x0, y0 + radius),
        (-1., 0.),
        &mut samples,
    );
    arc((x0 + radius, y0 + radius), 180., &mut samples);
    samples
}

/// Cumulative fraction of the outer contour at each sample, closing the loop at 1.
fn fractions(samples: &[Sample], reach: f32) -> Vec<f32> {
    let mut lengths = Vec::with_capacity(samples.len() + 1);
    let mut total = 0.;
    lengths.push(0.);
    for index in 0..samples.len() {
        let (a, b) = (
            samples[index].at(samples[index].radius + reach),
            samples[(index + 1) % samples.len()]
                .at(samples[(index + 1) % samples.len()].radius + reach),
        );
        total += ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
        lengths.push(total);
    }
    lengths
        .into_iter()
        .map(|length| if total > 0. { length / total } else { 0. })
        .collect()
}

/// The coloured halo: one soft and one tight spill per hue, each pushed toward the part of the
/// edge that hue currently occupies.
pub(crate) fn halo(card: Bounds<Pixels>, phase: f32, strength: f32) -> Vec<BoxShadow> {
    let samples = contour(card, 0.);
    if samples.is_empty() {
        return Vec::new();
    }
    let centre = card.center();
    let (cx, cy) = (f32::from(centre.x), f32::from(centre.y));
    let mut shadows = Vec::with_capacity(HUES.len() * 2);
    for slot in 0..HUES.len() {
        let at = (slot as f32 + 0.5) / HUES.len() as f32;
        let sample = samples[((at * samples.len() as f32) as usize).min(samples.len() - 1)];
        let (px_, py_) = sample.at(0.);
        let (dx, dy) = (px_ - cx, py_ - cy);
        let norm = (dx * dx + dy * dy).sqrt().max(1.);
        let (dx, dy) = (dx / norm, dy / norm);
        let color = hue(at - phase);
        shadows.push(BoxShadow {
            color: shell::alpha(color, strength * 0.55),
            offset: point(px(dx * 18.), px(dy * 10.)),
            blur_radius: px(36.),
            spread_radius: px(-4.),
            inset: false,
        });
        shadows.push(BoxShadow {
            color: shell::alpha(color, strength * 0.45),
            offset: point(px(dx * 4.), px(dy * 3.)),
            blur_radius: px(12.),
            spread_radius: px(0.),
            inset: false,
        });
    }
    shadows
}

fn paint(
    window: &mut Window,
    outer: Bounds<Pixels>,
    radius: f32,
    phase: f32,
    level: f32,
    strength: f32,
) {
    if level <= 0. {
        return;
    }
    let card = Bounds::new(
        point(outer.origin.x + px(RING), outer.origin.y + px(RING)),
        gpui::size(
            (outer.size.width - px(2. * RING)).max(px(1.)),
            (outer.size.height - px(2. * RING)).max(px(1.)),
        ),
    );
    window.paint_drop_shadows(
        card,
        Corners::all(px(radius)),
        &halo(card, phase, strength * level),
    );
    let samples = contour(card, radius);
    let positions = fractions(&samples, RING);
    for index in 0..samples.len() {
        let (from, to) = (samples[index], samples[(index + 1) % samples.len()]);
        let mut path = gpui::PathBuilder::fill();
        let corner = |sample: Sample, reach: f32| {
            let (x, y) = sample.at(sample.radius + reach);
            point(px(x), px(y))
        };
        path.move_to(corner(from, 0.));
        path.line_to(corner(from, RING + 0.25));
        path.line_to(corner(to, RING + 0.25));
        path.line_to(corner(to, 0.));
        path.close();
        let middle = (positions[index] + positions[index + 1]) / 2.;
        if let Ok(path) = path.build() {
            window.paint_path(path, shell::alpha(hue(middle - phase), level));
        }
    }
}

fn layer(radius: f32, phase: f32, level: f32, strength: f32) -> gpui::Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| paint(window, bounds, radius, phase, level, strength),
    )
}

/// Places the ring and halo layer behind a composer card with `radius` corners; the card is
/// returned unchanged when there is no glow and no ease-out in progress.
pub(crate) fn around(
    card: Div,
    radius: f32,
    glow: Glow,
    easing: Option<u64>,
    palette: ShellPalette,
) -> AnyElement {
    let strength = halo_strength(palette);
    let place = |layer: AnyElement| {
        div()
            .absolute()
            .top(px(-RING))
            .left(px(-RING))
            .right(px(-RING))
            .bottom(px(-RING))
            .child(layer)
    };
    let layer = match (glow, easing) {
        (Glow::Flowing, _) => Some(motion::cycle(
            layer(radius, motion::phase(PERIOD), 1., strength).size_full(),
            ElementId::Name("composer-glow".into()),
            PERIOD,
            move |_| layer(radius, motion::phase(PERIOD), 1., strength).size_full(),
        )),
        (Glow::Static, _) => Some(
            layer(radius, 0., 1., strength)
                .size_full()
                .into_any_element(),
        ),
        (Glow::Off, Some(generation)) => {
            let phase = motion::phase(PERIOD);
            Some(motion::fade(
                layer(radius, phase, 1., strength).size_full(),
                ElementId::NamedInteger("composer-glow-ease".into(), generation),
                EASE,
                move |delta| layer(radius, phase, 1. - delta, strength).size_full(),
            ))
        }
        (Glow::Off, None) => None,
    };
    let Some(layer) = layer else {
        return card.into_any_element();
    };
    div()
        .relative()
        .w_full()
        .debug_selector(|| "composer-glow".into())
        .child(place(layer))
        .child(card.border_color(gpui::transparent_black()))
        .into_any_element()
}

/// `Working` with each letter lit by the sweep; still when the glow is static.
pub(crate) fn working(glow: Glow, palette: ShellPalette) -> AnyElement {
    let letters = |phase: f32| {
        div()
            .flex()
            .flex_none()
            .font_family("Menlo")
            .font_weight(FontWeight::BOLD)
            .text_size(px(12.))
            .children("Working".chars().enumerate().map(move |(index, letter)| {
                div()
                    .text_color(rgb(hue(index as f32 / 14. - phase)))
                    .child(letter.to_string())
            }))
    };
    match glow {
        Glow::Flowing => {
            let id = ElementId::Name("working-shimmer".into());
            motion::count();
            letters(motion::phase(PERIOD))
                .with_animation(
                    id,
                    gpui::Animation::new(PERIOD).repeat().with_max_fps(30.),
                    move |_, _| letters(motion::phase(PERIOD)),
                )
                .into_any_element()
        }
        Glow::Static => letters(0.).into_any_element(),
        Glow::Off => div()
            .flex_none()
            .font_family("Menlo")
            .font_weight(FontWeight::BOLD)
            .text_size(px(12.))
            .text_color(rgb(palette.current_ink))
            .child("Working")
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_glow_flows_only_while_running_and_ungated_and_holds_still_without_motion() {
        assert_eq!(mode(true, false, true), Glow::Flowing);
        assert_eq!(mode(true, false, false), Glow::Static);
        assert_eq!(mode(true, true, true), Glow::Off);
        assert_eq!(mode(false, false, true), Glow::Off);
        assert_eq!(mode(false, false, false), Glow::Off);
    }

    #[test]
    fn the_sweep_passes_through_every_root_hue_in_order_and_wraps() {
        for (index, stop) in HUES.iter().enumerate() {
            assert_eq!(hue(index as f32 / HUES.len() as f32), *stop);
        }
        assert_eq!(hue(1.), HUES[0]);
        assert_eq!(hue(-1. / 6.), HUES[5]);
    }

    #[test]
    fn the_ring_contour_closes_and_the_halo_spills_one_soft_and_one_tight_layer_per_hue() {
        let card = Bounds::new(point(px(10.), px(20.)), gpui::size(px(400.), px(60.)));
        let samples = contour(card, 12.);
        let positions = fractions(&samples, RING);
        assert_eq!(positions.first().copied(), Some(0.));
        assert!((positions.last().copied().unwrap_or_default() - 1.).abs() < 1e-4);
        assert!(positions.windows(2).all(|pair| pair[1] >= pair[0]));
        let shadows = halo(card, 0.25, HALO_DARK);
        assert_eq!(shadows.len(), HUES.len() * 2);
        assert!(shadows.iter().all(|shadow| !shadow.inset));
    }

    #[test]
    fn daylight_halos_are_weaker_than_dark_ones() {
        let dark = crate::presentation::shell_palette("dark", true);
        let light = crate::presentation::shell_palette("light", false);
        assert!(!daylight(dark) && daylight(light));
        assert!(halo_strength(light) < halo_strength(dark));
        assert!((halo_strength(dark) - 0.45).abs() < f32::EPSILON);
    }
}
