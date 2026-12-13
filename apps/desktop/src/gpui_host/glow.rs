use std::time::Duration;

use gpui::{
    AnimationExt as _, AnyElement, Bounds, BoxShadow, Corners, Div, ElementId, FontWeight, Pixels,
    canvas, div, point, prelude::*, px, rgb,
};

use super::{motion, shell};
use crate::gpui_view::SceneProbe;
use crate::presentation::ShellPalette;

/// The root `glow` hue set, in sweep order: pink, orange, yellow, mint, sky, violet.
pub(crate) const HUES: [u32; 6] = [0xFF5FA2, 0xFF9F43, 0xFFD66B, 0x5EF0B5, 0x6FB7FF, 0xA98BFF];
pub(crate) const PERIOD: Duration = Duration::from_millis(4000);
const HALO_DARK: f32 = 0.45;
const HALO_DAYLIGHT: f32 = 0.22;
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

fn reach(phase: f32) -> f32 {
    20. - 4. * (phase * std::f32::consts::TAU).cos()
}

fn layer(phase: f32, strength: f32) -> gpui::Canvas<()> {
    let radius = reach(phase) / 4.;
    canvas(
        |_, _, _| (),
        move |card: Bounds<Pixels>, (), window, _| {
            let mask = gpui::ContentMask {
                bounds: card.dilate(px(8.)),
            };
            window.with_content_mask(Some(mask), |window| {
                let width = f32::from(card.size.width);
                let height = f32::from(card.size.height);
                let steps = (width / 12.).ceil().max(1.) as usize;
                for index in 0..=steps {
                    let t = index as f32 / steps as f32;
                    let x = 6. + t * (width - 12.);
                    for (y, stop) in [(5., 2. * t), (height - 5., 5. - 2. * t)] {
                        let anchor = Bounds::new(
                            card.origin + point(px(x - 6.), px(y - 6.)),
                            gpui::size(px(12.), px(12.)),
                        );
                        window.paint_drop_shadows(
                            anchor,
                            Corners::all(px(6.)),
                            &[BoxShadow {
                                color: shell::alpha(
                                    hue(stop / 6.),
                                    strength * (0.55 + 0.25 * (t * 2. - 1.).abs()),
                                ),
                                offset: point(px(0.), px(0.)),
                                blur_radius: px(radius),
                                spread_radius: px(0.),
                                inset: false,
                            }],
                        );
                    }
                }
            });
        },
    )
}

pub(crate) fn around(card: Div, glow: Glow, palette: ShellPalette) -> AnyElement {
    let strength = halo_strength(palette);
    let halo = match glow {
        Glow::Flowing => motion::cycle(
            layer(motion::phase(PERIOD), strength).size_full(),
            ElementId::Name("composer-glow".into()),
            PERIOD,
            move |_| layer(motion::phase(PERIOD), strength).size_full(),
        ),
        Glow::Static => layer(0.25, strength).size_full().into_any_element(),
        Glow::Off => return card.into_any_element(),
    };
    div()
        .relative()
        .w_full()
        .debug_selector(|| "composer-glow".into())
        .child(
            div()
                .absolute()
                .inset_0()
                .scene_probe("processing-edge")
                .child(halo),
        )
        .child(card)
        .into_any_element()
}

fn working_ink(palette: ShellPalette, phase: f32) -> u32 {
    let color = hue(phase);
    if !daylight(palette) {
        return color;
    }
    let channel =
        |shift: u32| (((color >> shift) & 255) * 2 + ((palette.ink >> shift) & 255) * 3) / 5;
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

/// `Working` with each letter lit by the sweep; still when the glow is static.
pub(crate) fn working(glow: Glow, palette: ShellPalette) -> AnyElement {
    let letters = move |phase: f32| {
        div()
            .flex()
            .flex_none()
            .font_family("Menlo")
            .font_weight(FontWeight::BOLD)
            .text_size(px(12.))
            .children("Working".chars().enumerate().map(move |(index, letter)| {
                div()
                    .text_color(rgb(working_ink(palette, index as f32 / 14. - phase)))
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
    fn radius_breathes_once_in_four_seconds() {
        assert_eq!(PERIOD, Duration::from_secs(4));
        for (step, radius) in [16., 20., 24., 20., 16.].into_iter().enumerate() {
            assert!((reach(step as f32 / 4.) - radius).abs() < 0.001);
        }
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
