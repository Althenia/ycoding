#[cfg(target_os = "macos")]
#[path = "../tests/fixture_guard/require.rs"]
mod fixture_guard;

#[cfg(target_os = "macos")]
fn main() -> Result<(), String> {
    fixture_guard::require()?;
    let mut args = std::env::args_os().skip(1).peekable();
    let foreground = args.peek().is_some_and(|arg| arg == "--allow-foreground");
    if foreground || args.peek().is_some_and(|arg| arg == "--offscreen") {
        args.next();
    }
    let scene = args.next().and_then(|arg| arg.into_string().ok()).ok_or(
        "usage: visual_scene focus-<activity|review|running|changes|context>[-expanded|-loading|-empty|-unavailable|-error] or focus-context-stale, focus-activity-waiting, focus-review-waiting, focus-review-input, focus-journey <output-directory> [320xHEIGHT|440xHEIGHT]; visual_scene <reading-focus|reading-project|reading-both|reading-sessions|reading-changes|reading-outcomes|reading-menu|reading-timeline|reading-inspector|streaming|settings|new-chat|context-meter|context-breakdown|atelier-default|atelier-canvas|atelier-sending|atelier-model|atelier-slash-board|atelier-slash-timeline|atelier-daylight|atelier-focus|atelier-processing|atelier-companion-window|atelier-timeline|atelier-timeline-v2|atelier-recovery|atelier-home|atelier-tools|atelier-home-v2|atelier-switcher|atelier-settings|atelier-usage|atelier-projects|atelier-workspaces|atelier-team|atelier-sessions|atelier-dots|atelier-gates|atelier-palette|atelier-palette-calm|atelier-palette-empty|atelier-offline|atelier-slash|atelier-slash-home|screen-01|screen-02|screen-03|screen-04|screen-05|screen-06|screen-07|screen-08|screen-09|screen-10|screen-11|screen-12|screen-13|screen-14|screen-15|screen-16|screen-17|screen-18|screen-19|screen-20|screen-21|screen-22|screen-23|screen-24|screen-25|screen-26|screen-27|screen-28|screen-29|screen-30|screen-31|screen-32|screen-33|screen-34|screen-35|screen-36|screen-37|screen-38|screen-39|screen-40|screen-41|screen-42|screen-43|screen-44|screen-45|screen-46|screen-47|screen-48|screen-49|screen-50|screen-51|screen-52|screen-53|screen-54|screen-55|screen-56|screen-57|screen-58|screen-59|screen-60|screen-61|screen-62|screen-63|screen-64|screen-65|screen-66|screen-67|screen-68|screen-69|screen-70|screen-71|screen-72|screen-73|screen-74|screen-75|screen-76|screen-77|screen-78|screen-79|screen-80|screen-81|screen-82|screen-83|screen-84|screen-85|screen-86|screen-87|screen-88|screen-89|screen-90|screen-91|screen-92|screen-93|screen-94|screen-95|screen-96|screen-97|screen-98|screen-99|screen-100|screen-101|screen-102|screen-103|screen-104|screen-105|screen-106|screen-107|screen-108|screen-109|screen-110|screen-111|screen-112|screen-113|screen-114|screen-115|screen-116|screen-117|screen-118|screen-119|screen-120|screen-121|screen-122|screen-123|screen-124|screen-125|screen-126|screen-127|screen-128|screen-129|screen-130|screen-131|screen-132|screen-133|screen-134|screen-135> <output-directory> [WIDTHxHEIGHT] (append -daylight to an atelier-* scene for the light theme), --engineering-journey <fresh-output-directory> [WIDTHxHEIGHT], --paging-journey|--scroll-journey|--voice-journey|--live-journey|--workbench-journey <output-directory> [WIDTHxHEIGHT[-daylight|-parking]], or --editor-focus|--plugins-recovery|--usage-journey|--view-keys|--needs-you|--floating|--first-send|--model-apply|--custom-model|--composer-paste|--reading-journey|--timeline-click|--landing-click|--landing-slash|--library-more [WIDTHxHEIGHT]",
    )?;
    if foreground
        && !matches!(
            scene.as_str(),
            "--goal-journey" | "--scroll-journey" | "focus-review-input"
        )
    {
        return Err("--allow-foreground is restricted to native sheets, scroll measurement and Review screen capture".into());
    }
    if scene == "--video-journey" {
        let path = args
            .next()
            .ok_or("expected synthetic 3-second MP4 with audio")?;
        if args.next().is_some() {
            return Err("unexpected argument".into());
        }
        return ycoding_desktop::gpui_host::visual_fixture::video_journey(path.into());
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
            | "--engineering-journey"
            | "--scroll-journey"
            | "--voice-journey"
            | "--live-journey"
            | "--workbench-journey"
    ) {
        use ycoding_desktop::gpui_host::visual_fixture::{
            engineering_journey, live_journey, paging_journey, scroll_journey, voice_journey,
            workbench_journey,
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
            "--engineering-journey" => engineering_journey,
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
            | "--custom-model"
            | "--composer-paste"
            | "--reading-journey"
            | "--timeline-click"
            | "--landing-click"
            | "--landing-slash"
            | "--library-more"
    ) {
        let viewport = args
            .next()
            .map(|value| value.into_string().map_err(|_| "invalid viewport"))
            .transpose()?;
        if args.next().is_some() {
            return Err("unexpected argument".into());
        }
        use ycoding_desktop::gpui_host::visual_fixture::{
            composer_paste, custom_model_journey, editor_focus, first_send, floating_journey,
            landing_click_journey, library_more_journey, model_apply, needs_you_journey,
            plugins_recovery, timeline_click_journey, usage_journey, view_keys,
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
            "--custom-model" => custom_model_journey(viewport.as_deref()),
            "--composer-paste" => composer_paste(viewport.as_deref()),
            "--floating" => floating_journey(viewport.as_deref()),
            "--reading-journey" => {
                ycoding_desktop::gpui_host::visual_fixture::reading_journey(viewport.as_deref())
            }
            "--timeline-click" => timeline_click_journey(viewport.as_deref()),
            "--landing-click" => landing_click_journey(viewport.as_deref()),
            "--library-more" => library_more_journey(viewport.as_deref()),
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
