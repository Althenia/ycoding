#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let scene = args.next().and_then(|arg| arg.into_string().ok()).ok_or(
        "usage: visual_scene <streaming|settings|new-chat|context-meter|context-breakdown> <output-directory> [WIDTHxHEIGHT] or --editor-focus|--plugins-recovery [WIDTHxHEIGHT]",
    )?;
    if matches!(scene.as_str(), "--editor-focus" | "--plugins-recovery") {
        let viewport = args
            .next()
            .map(|value| value.into_string().map_err(|_| "invalid viewport"))
            .transpose()?;
        if args.next().is_some() {
            return Err("unexpected argument".into());
        }
        use ycoding_desktop::gpui_host::visual_fixture::{editor_focus, plugins_recovery};
        return if scene == "--plugins-recovery" {
            plugins_recovery(viewport.as_deref())
        } else {
            editor_focus(viewport.as_deref())
        };
    }
    let output = args.next().ok_or("missing output directory")?;
    let viewport = args
        .next()
        .map(|value| value.into_string().map_err(|_| "invalid viewport"))
        .transpose()?;
    if args.next().is_some() {
        return Err("unexpected argument".into());
    }
    ycoding_desktop::gpui_host::visual_fixture::capture(&scene, output.into(), viewport.as_deref())
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result<(), &'static str> {
    Err("Visual scene capture requires macOS")
}
