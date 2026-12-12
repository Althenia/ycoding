//! The landing's living canvas: an abstract ghost Atelier Canvas that plays one turn on a loop.
//! It is illustrative only, so it draws skeleton bars and shapes, never titles, numbers or
//! costs. The camera slowly zooms into the work while sheets rise and wires draw; the gate
//! lights up, settles to green and the scene crossfades back to wide.

use std::time::Duration;

use gpui::{ElementId, ease_out_quint};

use super::*;

pub(in crate::gpui_host) const CYCLE: Duration = Duration::from_secs(14);
const SECONDS: f32 = 14.;
const STILL: f32 = 9.4;
const WIDTH: f32 = 1100.;
const HEIGHT: f32 = 600.;
const ZOOM: (f32, f32) = (0.85, 1.08);
const FADE_OUT: f32 = 12.6;
const _: () = assert!(STILL > 7. && STILL < 10.6 && STILL < FADE_OUT);

#[derive(Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

const PROMPT: Rect = Rect {
    x: 60.,
    y: 235.,
    w: 180.,
    h: 120.,
};
const AGENT: Rect = Rect {
    x: 300.,
    y: 205.,
    w: 200.,
    h: 170.,
};
const FIRST: Rect = Rect {
    x: 580.,
    y: 90.,
    w: 190.,
    h: 100.,
};
const SECOND: Rect = Rect {
    x: 580.,
    y: 310.,
    w: 190.,
    h: 100.,
};
const DIFF: Rect = Rect {
    x: 840.,
    y: 50.,
    w: 210.,
    h: 170.,
};
const TERMINAL: Rect = Rect {
    x: 840.,
    y: 280.,
    w: 210.,
    h: 100.,
};
const GATE: Rect = Rect {
    x: 600.,
    y: 470.,
    w: 230.,
    h: 96.,
};

fn rise(seconds: f32, start: f32) -> f32 {
    ease_out_quint()(((seconds - start) / 0.9).clamp(0., 1.))
}

fn draw(seconds: f32, start: f32, length: f32) -> f32 {
    ease_out_quint()(((seconds - start) / length).clamp(0., 1.))
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    x * x * (3. - 2. * x)
}

struct Camera {
    center: (f32, f32),
    focal: (f32, f32),
    scale: f32,
}

impl Camera {
    fn at(&self, x: f32, y: f32) -> (f32, f32) {
        (
            self.center.0 + (x - self.focal.0) * self.scale,
            self.center.1 + (y - self.focal.1) * self.scale,
        )
    }

    fn rect(&self, rect: Rect) -> Rect {
        let (x, y) = self.at(rect.x, rect.y);
        Rect {
            x,
            y,
            w: rect.w * self.scale,
            h: rect.h * self.scale,
        }
    }
}

fn quad(
    window: &mut Window,
    rect: Rect,
    radius: f32,
    fill: gpui::Hsla,
    border: Option<(f32, gpui::Hsla)>,
) {
    window.paint_quad(gpui::quad(
        Bounds::new(point(px(rect.x), px(rect.y)), size(px(rect.w), px(rect.h))),
        px(radius),
        fill,
        px(border.map_or(0., |(width, _)| width)),
        border.map_or_else(gpui::transparent_black, |(_, color)| color),
        gpui::BorderStyle::Solid,
    ));
}

fn bar(window: &mut Window, rect: Rect, color: gpui::Hsla, shimmer: Option<f32>) {
    quad(window, rect, rect.h / 2., color, None);
    if let Some(at) = shimmer {
        let center = rect.x + at * rect.w;
        let from = (center - rect.w * 0.12).max(rect.x);
        let to = (center + rect.w * 0.12).min(rect.x + rect.w);
        if to > from {
            quad(
                window,
                Rect {
                    x: from,
                    y: rect.y,
                    w: to - from,
                    h: rect.h,
                },
                rect.h / 2.,
                shell::alpha(0xffffff, 0.22 * color.a),
                None,
            );
        }
    }
}

struct Scene<'a> {
    camera: &'a Camera,
    palette: ShellPalette,
    seconds: f32,
    life: f32,
    animated: bool,
    left: f32,
    span: f32,
}

impl Scene<'_> {
    fn reach(&self, x: f32) -> f32 {
        smooth((x - self.left) / self.span)
    }

    fn bars(
        &self,
        window: &mut Window,
        frame: Rect,
        rows: &[(f32, f32, f32)],
        alpha: f32,
        tone: u32,
    ) {
        let unit = self.camera.scale;
        for (index, (x, y, w)) in rows.iter().enumerate() {
            let shimmer = self
                .animated
                .then(|| (self.seconds * 0.45 + index as f32 * 0.17).fract());
            bar(
                window,
                Rect {
                    x: frame.x + x * unit,
                    y: frame.y + y * unit,
                    w: w * unit,
                    h: 6. * unit,
                },
                shell::alpha(tone, 0.24 * alpha),
                shimmer,
            );
        }
    }

    fn sheet(
        &self,
        window: &mut Window,
        rect: Rect,
        appeared: f32,
        edge: u32,
        body: impl FnOnce(&Self, &mut Window, Rect, f32),
    ) {
        if appeared <= 0.01 {
            return;
        }
        let mut frame = self.camera.rect(rect);
        let alpha = appeared * self.life * self.reach(frame.x + frame.w / 2.);
        frame.y += (1. - appeared) * 18. * self.camera.scale;
        let unit = self.camera.scale;
        for (grow, level) in [(14., 0.05), (8., 0.07), (3., 0.1)] {
            quad(
                window,
                Rect {
                    x: frame.x - grow * unit * 0.5,
                    y: frame.y + (grow * 0.9) * unit,
                    w: frame.w + grow * unit,
                    h: frame.h + grow * unit * 0.4,
                },
                (10. + grow * 0.5) * unit,
                shell::alpha(self.palette.terminal, level * alpha),
                None,
            );
        }
        quad(
            window,
            frame,
            10. * unit,
            shell::alpha(self.palette.sheet, 0.94 * alpha),
            Some((1.2, shell::alpha(edge, alpha))),
        );
        body(self, window, frame, alpha);
    }

    fn wire(
        &self,
        window: &mut Window,
        curve: &[(f32, f32)],
        progress: f32,
        color: u32,
        alpha: f32,
    ) {
        let alpha = alpha * curve.first().map_or(0., |start| self.reach(start.0));
        if progress <= 0. || alpha <= 0.01 {
            return;
        }
        let shown = trace(curve, 0., length(curve) * progress);
        stroke_line(
            window,
            &shown,
            7. * self.camera.scale,
            shell::alpha(color, 0.07 * alpha),
        );
        stroke_line(
            window,
            &shown,
            1.8 * self.camera.scale.max(0.9),
            shell::alpha(color, 0.85 * alpha),
        );
        if let Some(end) = shown.last() {
            disc(
                window,
                *end,
                3.4 * self.camera.scale,
                shell::alpha(color, alpha),
            );
        }
    }

    fn link(&self, from: (f32, f32), to: (f32, f32)) -> Vec<(f32, f32)> {
        let (a, b) = (self.camera.at(from.0, from.1), self.camera.at(to.0, to.1));
        let reach = (b.0 - a.0).abs() * 0.5;
        bezier(
            point(px(a.0), px(a.1)),
            point(px(b.0), px(b.1)),
            point(px(a.0 + reach), px(a.1)),
            point(px(b.0 - reach), px(b.1)),
        )
    }
}

fn paint_dots(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    camera: &Camera,
    palette: ShellPalette,
    life: f32,
    dim: f32,
) {
    let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let spacing = 34. * camera.scale;
    let (offset_x, offset_y) = (
        (camera.center.0 - camera.focal.0 * camera.scale).rem_euclid(spacing),
        (camera.center.1 - camera.focal.1 * camera.scale).rem_euclid(spacing),
    );
    let mut y = offset_y;
    while y < height {
        let mut x = offset_x;
        while x < width {
            let edge = smooth((x / width).min(1. - x / width) * 5.)
                * smooth((y / height).min(1. - y / height) * 5.);
            if edge > 0.02 {
                quad(
                    window,
                    Rect {
                        x: left + x - 1.,
                        y: top + y - 1.,
                        w: 2.,
                        h: 2.,
                    },
                    1.,
                    shell::alpha(palette.dot, 0.5 * edge * life * dim),
                    None,
                );
            }
            x += spacing;
        }
        y += spacing;
    }
}

pub(super) fn paint(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    delta: Option<f32>,
    palette: ShellPalette,
    dim: f32,
) {
    #[cfg(feature = "visual-fixture")]
    super::super::visual_fixture::record_paint("living-canvas");
    let animated = delta.is_some();
    let seconds = delta.map_or(STILL, |delta| delta * SECONDS);
    let life = if animated {
        smooth(seconds / 0.7) * (1. - smooth((seconds - FADE_OUT) / 1.1))
    } else {
        1.
    };
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let fit = (width / WIDTH).min(height / HEIGHT) * 0.96;
    let travel = smooth(seconds / FADE_OUT);
    let zoom = ZOOM.0 + (ZOOM.1 - ZOOM.0) * travel;
    let focal = (480. + 150. * travel, 290. + 40. * travel);
    let center = (
        f32::from(bounds.origin.x) + width / 2.,
        f32::from(bounds.origin.y) + height / 2.,
    );
    let camera = Camera {
        center,
        focal,
        scale: fit * zoom,
    };
    let backdrop = Camera {
        center,
        focal: (480. + 90. * travel, 290. + 24. * travel),
        scale: fit * (ZOOM.0 + (zoom - ZOOM.0) * 0.55),
    };
    let breath = if animated {
        motion::breath((seconds * 0.5).fract())
    } else {
        RESTING_BREATH
    };
    for (radius, level, tone) in [
        (320., 0.018, palette.accent_graphic),
        (230., 0.022, palette.accent_graphic),
        (150., 0.026, palette.danger_graphic),
    ] {
        let at = camera.at(
            FIRST.x + 40. + (GATE.x - FIRST.x) * smooth((seconds - 6.) / 3.),
            290. + 100. * smooth((seconds - 6.) / 3.),
        );
        disc(
            window,
            at,
            radius * camera.scale,
            shell::alpha(tone, level * life * dim),
        );
    }
    paint_dots(window, bounds, &backdrop, palette, life, dim);
    let scene = Scene {
        camera: &camera,
        palette,
        seconds,
        life: life * dim,
        animated,
        left: f32::from(bounds.origin.x),
        span: width * 0.16,
    };
    let structure = palette.accent_graphic;
    let anchor = |rect: Rect, right: bool, upper: f32| {
        (
            if right { rect.x + rect.w } else { rect.x },
            rect.y + rect.h * upper,
        )
    };
    for (from, to, begin, length_s) in [
        (
            anchor(PROMPT, true, 0.4),
            anchor(AGENT, false, 0.4),
            1.2,
            0.9,
        ),
        (
            anchor(AGENT, true, 0.3),
            anchor(FIRST, false, 0.5),
            2.6,
            0.9,
        ),
        (
            anchor(AGENT, true, 0.6),
            anchor(SECOND, false, 0.5),
            2.8,
            0.9,
        ),
        (anchor(FIRST, true, 0.5), anchor(DIFF, false, 0.4), 4.4, 0.9),
        (
            anchor(SECOND, true, 0.5),
            anchor(TERMINAL, false, 0.5),
            4.8,
            0.9,
        ),
    ] {
        scene.wire(
            window,
            &scene.link(from, to),
            draw(seconds, begin, length_s),
            structure,
            life * dim,
        );
    }
    let text = palette.ink;
    scene.sheet(
        window,
        PROMPT,
        rise(seconds, 0.3),
        palette.field_edge,
        |scene, window, frame, alpha| {
            scene.bars(
                window,
                frame,
                &[
                    (14., 14., 40.),
                    (14., 36., 150.),
                    (14., 52., 138.),
                    (14., 68., 92.),
                ],
                alpha,
                text,
            );
            quad(
                window,
                Rect {
                    x: frame.x + 14. * scene.camera.scale,
                    y: frame.y + 84. * scene.camera.scale,
                    w: 70. * scene.camera.scale,
                    h: 22. * scene.camera.scale,
                },
                4. * scene.camera.scale,
                shell::alpha(scene.palette.recess, alpha),
                None,
            );
            disc(
                window,
                (
                    frame.x + 36. * scene.camera.scale,
                    frame.y + 95. * scene.camera.scale,
                ),
                6. * scene.camera.scale,
                shell::alpha(scene.palette.danger_graphic, 0.7 * alpha),
            );
        },
    );
    scene.sheet(
        window,
        AGENT,
        rise(seconds, 1.5),
        palette.accent_line,
        |scene, window, frame, alpha| {
            scene.bars(
                window,
                frame,
                &[
                    (14., 14., 60.),
                    (14., 38., 170.),
                    (14., 54., 150.),
                    (14., 70., 164.),
                    (14., 86., 120.),
                    (14., 112., 74.),
                ],
                alpha,
                text,
            );
            let unit = scene.camera.scale;
            quad(
                window,
                Rect {
                    x: frame.x + 130. * unit,
                    y: frame.y + 10. * unit,
                    w: 56. * unit,
                    h: 14. * unit,
                },
                7. * unit,
                shell::alpha(scene.palette.accent_graphic, 0.3 * alpha),
                None,
            );
            quad(
                window,
                Rect {
                    x: frame.x + 14. * unit,
                    y: frame.y + 136. * unit,
                    w: 172. * unit,
                    h: 4. * unit,
                },
                2. * unit,
                shell::alpha(scene.palette.accent_graphic, 0.5 * alpha),
                None,
            );
        },
    );
    for (rect, start) in [(FIRST, 3.0), (SECOND, 3.3)] {
        scene.sheet(
            window,
            rect,
            rise(seconds, start),
            palette.field_edge,
            |scene, window, frame, alpha| {
                scene.bars(
                    window,
                    frame,
                    &[
                        (14., 14., 56.),
                        (14., 36., 150.),
                        (14., 54., 120.),
                        (14., 72., 140.),
                    ],
                    alpha,
                    text,
                );
            },
        );
    }
    scene.sheet(
        window,
        DIFF,
        rise(seconds, 4.8),
        palette.field_edge,
        |scene, window, frame, alpha| {
            let unit = scene.camera.scale;
            scene.bars(window, frame, &[(14., 14., 60.)], alpha, text);
            for (index, tone) in [
                Some(palette.danger_graphic),
                Some(palette.success_graphic),
                Some(palette.success_graphic),
                Some(palette.success_graphic),
                None,
                Some(palette.success_graphic),
            ]
            .into_iter()
            .enumerate()
            {
                let y = frame.y + (40. + index as f32 * 20.) * unit;
                if let Some(tone) = tone {
                    quad(
                        window,
                        Rect {
                            x: frame.x + 10. * unit,
                            y: y - 3. * unit,
                            w: frame.w - 20. * unit,
                            h: 16. * unit,
                        },
                        3. * unit,
                        shell::alpha(tone, 0.16 * alpha),
                        None,
                    );
                }
                bar(
                    window,
                    Rect {
                        x: frame.x + 18. * unit,
                        y,
                        w: (80. + (index * 37 % 70) as f32) * unit,
                        h: 6. * unit,
                    },
                    shell::alpha(tone.unwrap_or(scene.palette.secondary_ink), 0.5 * alpha),
                    None,
                );
            }
        },
    );
    scene.sheet(
        window,
        TERMINAL,
        rise(seconds, 5.2),
        palette.field_edge,
        |scene, window, frame, alpha| {
            let unit = scene.camera.scale;
            quad(
                window,
                Rect {
                    x: frame.x + 6. * unit,
                    y: frame.y + 6. * unit,
                    w: frame.w - 12. * unit,
                    h: frame.h - 12. * unit,
                },
                6. * unit,
                shell::alpha(scene.palette.terminal, alpha),
                None,
            );
            scene.bars(
                window,
                frame,
                &[(18., 22., 140.), (18., 42., 96.)],
                alpha,
                scene.palette.tertiary_ink,
            );
            let tick = draw(scene.seconds, 6.2, 0.5);
            if tick > 0. {
                let base = (frame.x + 22. * unit, frame.y + 70. * unit);
                let points = [
                    base,
                    (base.0 + 6. * unit, base.1 + 6. * unit),
                    (base.0 + 18. * unit, base.1 - 7. * unit),
                ];
                stroke_line(
                    window,
                    &trace(&points, 0., length(&points) * tick),
                    2.4 * unit,
                    shell::alpha(scene.palette.success_graphic, alpha),
                );
            }
        },
    );
    let settled = if animated {
        smooth((seconds - 10.6) / 0.8)
    } else {
        0.
    };
    let gate_edge = lerp_color(palette.danger_graphic, palette.success_graphic, settled);
    let lit = rise(seconds, 7.).min(1.);
    if lit > 0.01 {
        let frame = camera.rect(GATE);
        let halo = (1. - settled) * (0.1 + 0.16 * breath) * lit * life * dim;
        for (grow, factor) in [(30., 0.5), (16., 0.8), (6., 1.2)] {
            quad(
                window,
                Rect {
                    x: frame.x - grow * camera.scale,
                    y: frame.y - grow * camera.scale,
                    w: frame.w + 2. * grow * camera.scale,
                    h: frame.h + 2. * grow * camera.scale,
                },
                (10. + grow) * camera.scale,
                shell::alpha(gate_edge, halo * factor),
                None,
            );
        }
    }
    scene.sheet(
        window,
        GATE,
        rise(seconds, 7.),
        gate_edge,
        |scene, window, frame, alpha| {
            let unit = scene.camera.scale;
            scene.bars(
                window,
                frame,
                &[(14., 14., 70.), (14., 34., 170.)],
                alpha,
                scene.palette.secondary_ink,
            );
            for (index, width) in [46., 62., 86.].into_iter().enumerate() {
                quad(
                    window,
                    Rect {
                        x: frame.x + (14. + index as f32 * 76.) * unit,
                        y: frame.y + 60. * unit,
                        w: width * unit,
                        h: 22. * unit,
                    },
                    6. * unit,
                    shell::alpha(
                        if index == 0 {
                            gate_edge
                        } else {
                            scene.palette.recess
                        },
                        0.4 * alpha,
                    ),
                    Some((1., shell::alpha(gate_edge, 0.6 * alpha))),
                );
            }
        },
    );
    let curve = scene.link(anchor(AGENT, true, 0.95), anchor(GATE, false, 0.5));
    let drawn = draw(seconds, 7., 1.1);
    if settled < 1. && drawn > 0. {
        let phase = if animated {
            (seconds * 6.) % ((DASH + GAP) * 50.)
        } else {
            0.
        };
        if settled == 0. {
            paint_pending(
                window,
                "living-gate",
                &curve,
                palette,
                Motion {
                    progress: drawn,
                    phase,
                    breath,
                    cycle: animated.then(|| (seconds * 0.5).fract()),
                },
            );
        } else {
            scene.wire(
                window,
                &curve,
                1.,
                palette.success_graphic,
                (1. - settled) * life * dim,
            );
        }
    }
}

fn lerp_color(from: u32, to: u32, amount: f32) -> u32 {
    let channel = |shift: u32| {
        let (a, b) = (
            ((from >> shift) & 0xff) as f32,
            ((to >> shift) & 0xff) as f32,
        );
        ((a + (b - a) * amount).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

pub(in crate::gpui_host) fn element(palette: ShellPalette, animate: bool, dim: f32) -> AnyElement {
    let layer = move |delta: Option<f32>| {
        drawing(
            |_, _, _| (),
            move |bounds, (), window, _| paint(window, bounds, delta, palette, dim),
        )
        .absolute()
        .inset_0()
    };
    if animate {
        motion::cycle(
            layer(Some(0.62)),
            ElementId::Name("living-canvas".into()),
            CYCLE,
            move |delta| layer(Some(delta)),
        )
    } else {
        layer(None).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presentation::shell_palette;

    #[test]
    fn sheets_rise_and_wires_draw_from_nothing_to_complete() {
        assert_eq!(rise(0., 1.), 0.);
        assert!(rise(1.45, 1.) > 0. && rise(1.45, 1.) < 1.);
        assert_eq!(rise(5., 1.), 1.);
        assert_eq!(draw(1., 2., 1.), 0.);
        assert_eq!(draw(4., 2., 1.), 1.);
    }

    #[test]
    fn the_gate_color_runs_from_terracotta_to_green() {
        assert_eq!(lerp_color(0xff0000, 0x00ff00, 0.), 0xff0000);
        assert_eq!(lerp_color(0xff0000, 0x00ff00, 1.), 0x00ff00);
        assert_eq!(lerp_color(0x000000, 0x0000fe, 0.5), 0x00007f);
    }

    #[test]
    fn frames_are_requested_only_while_animations_are_on() {
        let palette = shell_palette("dark", true);
        motion::begin_frame();
        let _ = element(palette, false, 1.);
        assert_eq!(motion::running(), 0);
        let _ = element(palette, true, 1.);
        assert_eq!(motion::running(), 1);
    }
}
