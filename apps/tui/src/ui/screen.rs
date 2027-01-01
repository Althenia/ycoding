use super::{Scene, backend::Overlay, images::Images};
use crate::terminal;
use iocraft::{
    CanvasTextStyle, Color, Weight,
    prelude::*,
    taffy::{Dimension, Size, Style},
};
use std::sync::Arc;

#[derive(Default, Props)]
pub(crate) struct ScreenProps {
    pub scenes: Option<see::sync::Receiver<Arc<Scene>>>,
    pub overlay: Option<Arc<Overlay>>,
    pub images: Option<Arc<Images>>,
    pub wake: Option<async_channel::Receiver<()>>,
}

#[component]
pub(crate) fn Screen(mut hooks: Hooks, props: &ScreenProps) -> impl Into<AnyElement<'static>> {
    let receiver = props.scenes.clone();
    let initial = receiver.clone();
    let mut scene = hooks.use_state(move || {
        initial
            .map(|receiver| receiver.borrow().clone())
            .unwrap_or_default()
    });
    hooks.use_future(async move {
        let Some(mut receiver) = receiver else {
            return;
        };
        while receiver.changed().await.is_ok() {
            let next = receiver.borrow_and_update().clone();
            scene.set(next);
        }
    });
    let mut revision = hooks.use_state(|| 0_u64);
    let wake = props.wake.clone();
    hooks.use_future(async move {
        let Some(wake) = wake else {
            return;
        };
        while wake.recv().await.is_ok() {
            revision.set(revision.get().wrapping_add(1));
        }
    });
    element! {
        Surface(
            scene: Some(scene.read().clone()),
            overlay: props.overlay.clone(),
            images: props.images.clone(),
            revision: revision.get(),
        )
    }
}

#[derive(Default, Props)]
pub(crate) struct SurfaceProps {
    pub scene: Option<Arc<Scene>>,
    pub overlay: Option<Arc<Overlay>>,
    pub images: Option<Arc<Images>>,
    pub revision: u64,
}

#[derive(Default)]
pub(crate) struct Surface {
    scene: Arc<Scene>,
    overlay: Option<Arc<Overlay>>,
    images: Option<Arc<Images>>,
}

pub(crate) fn color(color: crate::style::Color) -> Color {
    use crate::style::Color as Source;
    match color {
        Source::Reset => Color::Reset,
        Source::DarkGrey => Color::DarkGrey,
        Source::Accent | Source::Sun | Source::OnAccent => self::color(color.dark()),
        Source::Rgb { r, g, b } => Color::Rgb { r, g, b },
        Source::AnsiValue(value) => Color::AnsiValue(value),
    }
}

fn text_style(style: &crate::style::ContentStyle) -> CanvasTextStyle {
    use crate::style::Attribute;
    let mut text = CanvasTextStyle::default();
    text.color = style.foreground_color.map(color);
    text.weight = if style.attributes.has(Attribute::Bold) {
        Weight::Bold
    } else if style.attributes.has(Attribute::Dim) {
        Weight::Light
    } else {
        Weight::Normal
    };
    text.italic = style.attributes.has(Attribute::Italic);
    text.underline = style.attributes.has(Attribute::Underlined);
    text.invert = style.attributes.has(Attribute::Reverse);
    text
}

impl Component for Surface {
    type Props<'a> = SurfaceProps;

    fn new(_: &Self::Props<'_>) -> Self {
        Self::default()
    }

    fn update(&mut self, props: &mut Self::Props<'_>, _: Hooks, updater: &mut ComponentUpdater) {
        self.scene = props.scene.clone().unwrap_or_default();
        self.overlay = props.overlay.clone();
        self.images = props.images.clone();
        let frame = &self.scene.frame;
        updater.set_layout_style(Style {
            size: Size {
                width: Dimension::Length(frame.width as f32),
                height: Dimension::Length(frame.lines.len() as f32),
            },
            ..Style::default()
        });
    }

    fn draw(&mut self, drawer: &mut ComponentDrawer<'_>) {
        let frame = &self.scene.frame;
        let mut canvas = drawer.canvas();
        if let Some(images) = &self.images {
            images.begin_frame();
        }
        for (y, line) in frame.lines.iter().enumerate() {
            let mut marked = (!line.images.is_empty()).then(|| vec![false; frame.width]);
            terminal::visit_cells(line, frame.width, |x, style, text| {
                let style = crate::dialog::shaded(style);
                if let Some(background) = style.background_color {
                    canvas.set_background_color(x as isize, y as isize, 1, 1, color(background));
                }
                let hidden = style.attributes.has(crate::style::Attribute::Hidden);
                if let Some(cells) = &mut marked {
                    cells[x] = hidden;
                }
                if !text.is_empty() && !hidden {
                    canvas.set_text(x as isize, y as isize, text, text_style(&style));
                }
            });
            if let Some(images) = &self.images {
                if let Some(mark) = line.mark {
                    images.draw(
                        &mut canvas,
                        mark.col as isize,
                        y as isize,
                        mark,
                        super::images::Layer::OverText,
                    );
                }
                for slice in &line.images {
                    let start = usize::from(slice.col);
                    if matches!(slice.picture, crate::graphics::Picture::Overlay(_)) {
                        images.draw(
                            &mut canvas,
                            start as isize,
                            y as isize,
                            slice,
                            super::images::Layer::OverText,
                        );
                        continue;
                    }
                    let visible = (start..start + usize::from(slice.cols))
                        .map(|col| {
                            marked
                                .as_ref()
                                .and_then(|cells| cells.get(col))
                                .copied()
                                .unwrap_or(false)
                        })
                        .collect::<Vec<_>>();
                    if visible.iter().any(|&shown| shown) {
                        images.draw(
                            &mut canvas,
                            start as isize,
                            y as isize,
                            slice,
                            super::images::Layer::Replace(&visible),
                        );
                    }
                }
            }
        }
        if let Some(images) = &self.images {
            images.dispatch();
        }
        if let Some(overlay) = &self.overlay {
            let size = (frame.width, frame.lines.len());
            overlay.place_cursor(
                &self.scene,
                frame
                    .cursor
                    .filter(|&(col, row)| usize::from(col) < size.0 && usize::from(row) < size.1),
            );
        }
    }
}
