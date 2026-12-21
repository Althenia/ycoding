#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1).peekable();
    let foreground = args.peek().is_some_and(|arg| arg == "--allow-foreground");
    if foreground || args.peek().is_some_and(|arg| arg == "--offscreen") {
        args.next();
    }
    let scene = args.next().and_then(|arg| arg.into_string().ok()).ok_or(
        "usage: visual_scene focus-<activity|review|running|changes|context>[-expanded|-loading|-empty|-unavailable|-error] or focus-context-stale, focus-activity-waiting, focus-review-waiting, focus-review-input, focus-journey <output-directory> [320xHEIGHT|440xHEIGHT]; visual_scene <reading-focus|reading-project|reading-both|reading-sessions|reading-changes|reading-outcomes|reading-menu|reading-timeline|reading-inspector|streaming|settings|new-chat|context-meter|context-breakdown|atelier-default|atelier-canvas|atelier-sending|atelier-model|atelier-slash-board|atelier-slash-timeline|atelier-daylight|atelier-focus|atelier-processing|atelier-companion-window|atelier-timeline|atelier-timeline-v2|atelier-recovery|atelier-home|atelier-tools|atelier-home-v2|atelier-switcher|atelier-settings|atelier-usage|atelier-projects|atelier-workspaces|atelier-team|atelier-sessions|atelier-dots|atelier-gates|atelier-palette|atelier-palette-calm|atelier-palette-empty|atelier-offline|atelier-slash|atelier-slash-home> <output-directory> [WIDTHxHEIGHT] (append -daylight to an atelier-* scene for the light theme), --paging-journey|--scroll-journey|--voice-journey|--live-journey|--workbench-journey <output-directory> [WIDTHxHEIGHT[-daylight|-parking]], or --editor-focus|--plugins-recovery|--usage-journey|--view-keys|--needs-you|--floating|--first-send|--model-apply|--composer-paste|--reading-journey|--timeline-click|--landing-click|--landing-slash [WIDTHxHEIGHT]",
    )?;
    if foreground
        && !matches!(
            scene.as_str(),
            "--goal-journey" | "--scroll-journey" | "focus-review-input"
        )
    {
        return Err("--allow-foreground is restricted to native sheets, scroll measurement and Review screen capture".into());
    }
    if scene == "--media-journey" {
        let path = args
            .next()
            .ok_or("expected synthetic 24-second MP4 fixture")?;
        if args.next().is_some() {
            return Err("unexpected argument".into());
        }
        return ycoding_desktop::gpui_host::visual_fixture::media_journey(path.into());
    }
    if scene == "--goal-journey" {
        let port = args
            .next()
            .and_then(|value| value.to_str()?.parse().ok())
            .ok_or("missing fixture port")?;
        if args.next().is_some() {
            return Err("unexpected argument".into());
        }
        return ycoding_desktop::gpui_host::visual_fixture::goal_journey(port);
    }
    if scene == "--real-backend-journey" {
        let spec = args
            .next()
            .ok_or("missing real-backend journey spec JSON path")?;
        let output = args.next().ok_or("missing output directory")?;
        let viewport = args
            .next()
            .map(|value| value.into_string().map_err(|_| "invalid viewport"))
            .transpose()?;
        if args.next().is_some() {
            return Err("unexpected argument".into());
        }
        return ycoding_desktop::gpui_host::visual_fixture::real_backend_journey(
            spec.into(),
            output.into(),
            viewport.as_deref(),
        );
    }
    if matches!(
        scene.as_str(),
        "--evidence-journey"
            | "--sent-context-journey"
            | "--history-journey"
            | "--activity-journey"
            | "--intelligent-journey"
            | "--lens-journey"
            | "--bicycle-journey"
            | "--workers-journey"
    ) {
        let viewport = args.next().and_then(|value| value.into_string().ok());
        let output = args.next().map(Into::into);
        if args.next().is_some() {
            return Err("unexpected argument".into());
        }
        if scene == "--activity-journey" {
            return ycoding_desktop::gpui_host::visual_fixture::activity_journey(
                viewport.as_deref(),
                output,
            );
        }
        if scene == "--lens-journey" {
            return ycoding_desktop::gpui_host::visual_fixture::lens_journey(
                viewport.as_deref(),
                output,
            );
        }
        if let Some(probe) = scene
            .strip_suffix("-journey")
            .and_then(|name| name.strip_prefix("--"))
            .filter(|name| matches!(*name, "bicycle" | "workers"))
        {
            return ycoding_desktop::gpui_host::visual_fixture::probe_journey(
                probe,
                viewport.as_deref(),
                output,
            );
        }
        if scene == "--intelligent-journey" {
            return ycoding_desktop::gpui_host::visual_fixture::intelligent_journey(
                viewport.as_deref(),
                output,
            );
        }
        if scene == "--history-journey" {
            return ycoding_desktop::gpui_host::visual_fixture::history_journey(
                viewport.as_deref(),
                output,
            );
        }
        if scene == "--sent-context-journey" {
            return ycoding_desktop::gpui_host::visual_fixture::sent_context_journey(
                viewport.as_deref(),
                output,
            );
        }
        return ycoding_desktop::gpui_host::visual_fixture::evidence_journey(
            viewport.as_deref(),
            output,
        );
    }
    if scene == "--audition-check" {
        let output = args.next().ok_or("missing output directory")?;
        let audible = match args.next() {
            None => false,
            Some(flag) if flag == "--audible" => true,
            Some(_) => return Err("unexpected argument".into()),
        };
        if args.next().is_some() {
            return Err("unexpected argument".into());
        }
        return ycoding_desktop::gpui_host::visual_fixture::audition_check(output.into(), audible);
    }
    if scene == "--review-journey" {
        if args.next().is_some() {
            return Err("unexpected argument".into());
        }
        return ycoding_desktop::gpui_host::visual_fixture::review_journey();
    }
    if matches!(
        scene.as_str(),
        "--paging-journey"
            | "--scroll-journey"
            | "--voice-journey"
            | "--live-journey"
            | "--workbench-journey"
    ) {
        use ycoding_desktop::gpui_host::visual_fixture::{
            live_journey, paging_journey, scroll_journey, voice_journey, workbench_journey,
        };
        let output = args.next().ok_or("missing output directory")?;
        let viewport = args
            .next()
            .map(|value| value.into_string().map_err(|_| "invalid viewport"))
            .transpose()?;
        if args.next().is_some() {
            return Err("unexpected argument".into());
        }
        let journey = match scene.as_str() {
            "--scroll-journey" => scroll_journey,
            "--voice-journey" => voice_journey,
            "--live-journey" => live_journey,
            "--workbench-journey" => workbench_journey,
            _ => paging_journey,
        };
        return journey(output.into(), viewport.as_deref());
    }
    if matches!(
        scene.as_str(),
        "--editor-focus"
            | "--plugins-recovery"
            | "--usage-journey"
            | "--view-keys"
            | "--needs-you"
            | "--floating"
            | "--decision-feedback"
            | "--first-send"
            | "--model-apply"
            | "--composer-paste"
            | "--reading-journey"
            | "--timeline-click"
            | "--landing-click"
            | "--landing-slash"
    ) {
        let viewport = args
            .next()
            .map(|value| value.into_string().map_err(|_| "invalid viewport"))
            .transpose()?;
        if args.next().is_some() {
            return Err("unexpected argument".into());
        }
        use ycoding_desktop::gpui_host::visual_fixture::{
            composer_paste, editor_focus, first_send, floating_journey, landing_click_journey,
            model_apply, needs_you_journey, plugins_recovery, timeline_click_journey,
            usage_journey, view_keys,
        };
        return match scene.as_str() {
            "--plugins-recovery" => plugins_recovery(viewport.as_deref()),
            "--usage-journey" => usage_journey(viewport.as_deref()),
            "--view-keys" => view_keys(viewport.as_deref()),
            "--needs-you" => needs_you_journey(viewport.as_deref()),
            "--decision-feedback" => {
                ycoding_desktop::gpui_host::visual_fixture::decision_feedback(viewport.as_deref())
            }
            "--first-send" => first_send(viewport.as_deref()),
            "--model-apply" => model_apply(viewport.as_deref()),
            "--composer-paste" => composer_paste(viewport.as_deref()),
            "--floating" => floating_journey(viewport.as_deref()),
            "--reading-journey" => {
                ycoding_desktop::gpui_host::visual_fixture::reading_journey(viewport.as_deref())
            }
            "--timeline-click" => timeline_click_journey(viewport.as_deref()),
            "--landing-click" => landing_click_journey(viewport.as_deref()),
            "--landing-slash" => ycoding_desktop::gpui_host::visual_fixture::landing_slash_journey(
                viewport.as_deref(),
            ),
            _ => editor_focus(viewport.as_deref()),
        };
    }
    let output = args.next().ok_or("missing output directory")?;
    let mut rest = args
        .map(|value| value.into_string().map_err(|_| "invalid argument"))
        .collect::<Result<Vec<_>, _>>()?;
    let mut frames = None;
    if let Some(at) = rest.iter().position(|value| value == "--frames") {
        let count = rest
            .get(at + 1)
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|count| *count > 0)
            .ok_or("--frames needs a positive count")?;
        let step = match rest.iter().position(|value| value == "--frame-ms") {
            Some(ms) => rest
                .get(ms + 1)
                .and_then(|value| value.parse::<f64>().ok())
                .filter(|value| *value > 0.)
                .ok_or("--frame-ms needs a positive number")?,
            None => 1000. / 15.,
        };
        frames = Some((count, step));
        rest.retain(|value| {
            !["--frames", "--frame-ms"].contains(&value.as_str()) && value.parse::<f64>().is_err()
        });
    }
    if rest.len() > 1 {
        return Err("unexpected argument".into());
    }
    ycoding_desktop::gpui_host::visual_fixture::capture_frames(
        &scene,
        output.into(),
        rest.first().map(String::as_str),
        frames,
    )
}

#[cfg(not(target_os = "macos"))]
fn main() -> Result<(), &'static str> {
    Err("Visual scene capture requires macOS")
}
