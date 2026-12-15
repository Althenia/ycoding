use super::*;

#[derive(Clone, Copy)]
pub(super) struct Foreground(());

impl Foreground {
    pub(super) fn require(scene: &str) -> Result<Self, String> {
        let mut args = std::env::args_os().skip(1);
        if args.next().is_some_and(|arg| arg == "--allow-foreground")
            && args.next().is_some_and(|arg| arg == scene)
        {
            return Ok(Self(()));
        }
        Err(format!(
            "{scene} needs a visible AppKit window; manual only: visual_scene --allow-foreground {scene} ..."
        ))
    }

    pub(super) fn run(self, start: impl FnOnce(&mut App) + 'static) {
        gpui_platform::application().run(start);
    }

    pub(super) fn window(self, bounds: Bounds<gpui::Pixels>) -> WindowOptions {
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            show: true,
            focus: true,
            ..Default::default()
        }
    }
}
