use super::*;

fn click(shown: &str, name: &str, label: &str) -> Key {
    let (row, line) = shown
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains(name) && line.contains(label))
        .unwrap_or_else(|| panic!("missing {name:?} with {label:?}\n{shown}"));
    Key::Click {
        row,
        col: crate::terminal::cell_width(line.split_once(label).unwrap().0),
    }
}

pub(super) fn output(
    page: &mut Page,
    memory: &mut Memory,
    read: TailRead,
    bytes: &str,
    more: bool,
) {
    let cursor = read.cursor + bytes.len() as u64;
    page.settle(
        memory,
        Response::Tail(
            read,
            Ok(TailPage {
                output: bytes.to_owned(),
                cursor,
                more,
            }),
        ),
    );
}

#[test]
fn shells_open_as_a_list_with_exact_stop_targets_and_no_unrequested_output() {
    let (mut page, mut memory) = loaded(View::Tasks);
    let other = row(Kind::Shell, "sh_other", "other", "prj_b", "running");
    page.data
        .as_mut()
        .unwrap()
        .sessions
        .push(session("other", Some("ses_b"), "prj_b"));
    page.data.as_mut().unwrap().rows.push(other);
    assert!(page.due().is_none());
    page.filtered(2);
    let shown = text(&page, &memory, (140, 36));
    for label in [
        "f State: All states",
        "Matching: 3 shells · 2 active",
        "title-sh_lead",
        "title-sh_kid",
        "title-kid",
        "This machine",
        "release/mac",
        "killed",
    ] {
        assert!(shown.contains(label), "{label}\n{shown}");
    }
    assert_eq!(shown.matches("x Stop").count(), 2, "{shown}");
    assert!(!shown.contains('│') && !shown.contains("└─") && !shown.contains("├─"));
    assert!(!shown.contains("Shell detail") && !shown.contains("enter shows it"));
    assert!(page.due().is_none());
    let stop = click(&shown, "title-sh_other", "x Stop");
    assert!(matches!(press(&mut page, &mut memory, stop), Outcome::None));
    let prompt = text(&page, &memory, (140, 36));
    assert!(prompt.contains("Stop title-sh_other") && prompt.contains("enter stops"));
    let sent = acts(press(&mut page, &mut memory, Key::Enter));
    assert!(
        matches!(sent.as_slice(), [Act::Stop(shell)] if shell.id=="sh_other" && shell.owner=="other")
    );
}

#[test]
fn agents_show_their_own_linked_output_with_location_and_ignore_late_replies() {
    let (mut page, mut memory) = loaded(View::Tasks);
    let data = page.data.as_mut().unwrap();
    data.sessions.push(session("other", Some("ses_b"), "prj_b"));
    data.rows[0].workspace = Some("workspace-atlas".into());
    data.rows[1].title = "echo reviewing-api-handler; sleep 900".into();
    data.rows
        .push(row(Kind::Shell, "sh_other", "other", "prj_b", "running"));
    page.filtered(1);
    let narrow = text(&page, &memory, (119, 24));
    assert!(!narrow.contains("Linked shells") && page.due().is_none());
    let shown = text(&page, &memory, (140, 36));
    for label in [
        "Location",
        "workspace-atlas",
        "Linked shells",
        "reviewing-api-handler",
        "Loading output",
    ] {
        assert!(shown.contains(label), "{label}\n{shown}");
    }
    let preview = shown
        .lines()
        .filter_map(|line| line.rsplit_once('│').map(|(_, pane)| pane.trim()))
        .find(|pane| pane.contains("x Stop"))
        .unwrap();
    assert!(preview.contains("d Remove") && preview.contains("enter Detail"));
    let Some(Request::Tail(first)) = page.due() else {
        panic!("missing linked read")
    };
    assert_eq!(first.row.id, "sh_kid");
    assert!(page.due().is_none());
    press(&mut page, &mut memory, Key::Down);
    let next = text(&page, &memory, (140, 36));
    assert!(next.contains("title-sh_other") && !next.contains("reviewing-api-handler"));
    let Some(Request::Tail(second)) = page.due() else {
        panic!("missing next read")
    };
    assert_eq!(second.row.owner, "other");
    output(&mut page, &mut memory, second, "own output\n", false);
    output(&mut page, &mut memory, first, "foreign output\n", false);
    let shown = text(&page, &memory, (140, 36));
    assert!(
        shown.contains("own output") && !shown.contains("foreign output"),
        "{shown}"
    );
    memory
        .removed
        .push(page.row(&(Kind::Shell, "sh_other".into())).unwrap().clone());
    let hidden = text(&page, &memory, (140, 36));
    assert!(!hidden.contains("own output") && !hidden.contains("title-sh_other"));
    assert!(page.due().is_none());
}

#[test]
fn the_selected_agent_has_its_complete_run_identity_owner_and_only_its_own_output() {
    let (mut page, mut memory) = loaded(View::Tasks);
    let id = "ses_task_0123456789abcdef01234567";
    let data = page.data.as_mut().unwrap();
    data.sessions[1].id = id.into();
    data.rows[0].id = id.into();
    data.rows[0].title = "Review handler 09".into();
    data.rows[1].owner = id.into();
    data.rows[1].title = "echo reviewing-api-handler; sleep 900".into();
    data.rows[2].title = "echo watcher-ready; sleep 900".into();
    page.filtered(1);
    let list = text(&page, &memory, (140, 36));
    press(
        &mut page,
        &mut memory,
        click(&list, "Review handler 09", "Review handler 09"),
    );
    for width in [140, 120, 119, 80] {
        let opened = text(&page, &memory, (width, 36));
        let pane = opened
            .lines()
            .map(|line| line.rsplit('│').next().unwrap().trim())
            .collect::<Vec<_>>();
        assert!(pane.contains(&"Agent detail"), "{opened}");
        assert!(
            pane.contains(&"Execution  Run 2 · ses_task_0123456789abcdef01234567"),
            "{opened}"
        );
        assert!(
            pane.contains(&"Task       Review handler 09")
                && pane.contains(&"Owner      lead-ses_a"),
            "{opened}"
        );
        assert!(
            pane.iter()
                .any(|line| line.contains("reviewing-api-handler"))
                && !opened.contains("watcher-ready")
        );
    }
    let Some(Request::Tail(read)) = page.due() else {
        panic!("no child shell")
    };
    assert_eq!(read.row.owner, id);
    output(
        &mut page,
        &mut memory,
        read,
        "reviewing-api-handler\n",
        false,
    );
    let detail = text(&page, &memory, (140, 36));
    assert!(
        detail
            .lines()
            .any(|line| line.rsplit('│').next().unwrap().trim() == "reviewing-api-handler")
    );
    press(&mut page, &mut memory, Key::Escape);
    page.filtered(2);
    press(&mut page, &mut memory, Key::End);
    let Outcome::Send(Request::Tail(read)) = press(&mut page, &mut memory, Key::Enter) else {
        panic!("no owner shell")
    };
    assert_eq!(read.row.owner, "ses_a");
    output(&mut page, &mut memory, read, "watcher-ready\n", false);
    let detail = text(&page, &memory, (140, 36));
    let pane = detail
        .lines()
        .filter_map(|line| line.rsplit_once('│').map(|(_, cell)| cell.trim()))
        .collect::<Vec<_>>();
    assert!(
        pane.contains(&"watcher-ready")
            && !pane
                .iter()
                .any(|line| line.contains("reviewing-api-handler")),
        "{detail}"
    );
    assert!(
        detail
            .lines()
            .any(|line| line.starts_with('▌') && line.contains("shell · echo watcher-ready"))
    );
}

#[test]
fn a_shell_inspector_keeps_filters_owner_and_live_output_across_resize() {
    let (mut page, mut memory) = loaded(View::Tasks);
    let data = page.data.as_mut().unwrap();
    let shell = shell_row(
        &json!({"id":"sh_kid","command":"echo reviewing-api-handler; sleep 900","cwd":"/work/prj_a/tasks/東京-build","status":"running","startedAt":1000,"pid":709}),
        "ses_a", data.session("kid").unwrap(),
    ).unwrap();
    data.rows[1] = shell;
    page.filtered(2);
    press(&mut page, &mut memory, Key::Char('f'));
    let Outcome::Send(Request::Tail(read)) = press(&mut page, &mut memory, Key::Enter) else {
        panic!("no selected shell")
    };
    assert_eq!(read.row.location().directory, "/work/prj_a");
    output(&mut page, &mut memory, read, "one\n\u{1b}[3", true);
    let Some(Request::Tail(next)) = page.due() else {
        panic!("missing cursor continuation")
    };
    assert_eq!(next.cursor, 7);
    output(
        &mut page,
        &mut memory,
        next,
        "1mverified-output\u{1b}[0m\n",
        false,
    );
    for size in [(140, 36), (120, 24), (119, 24), (80, 20), (140, 36)] {
        let frame = render(&page, &memory, size, 9_000);
        let shown = frame
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(shown.contains("f State: Active"), size.0 >= 120, "{shown}");
        assert!(!shown.contains("title-sh_lead") && !shown.contains('\u{1b}'));
        for label in [
            "Shell detail",
            "PID",
            "709",
            "Owner",
            "lead-kid",
            "Location",
            "東京-build",
            "sh_kid",
            "Command",
            "sleep 900",
            "End latest",
        ] {
            assert!(shown.contains(label), "{size:?} {label}\n{shown}");
        }
        let line = frame
            .lines
            .iter()
            .find(|line| line.text.contains("verified-output"))
            .unwrap();
        assert!(
            line.spans
                .iter()
                .any(|(style, value)| value.contains("verified-output")
                    && style.background_color == Some(crate::chrome::BAND))
        );
    }
    let shown = text(&page, &memory, (140, 36));
    let owner = click(&shown, "o Owner", "o Owner");
    assert!(matches!(press(&mut page, &mut memory, owner), Outcome::Open(id) if id=="kid"));
    press(&mut page, &mut memory, Key::Escape);
    let back = text(&page, &memory, (140, 36));
    assert!(back.contains("f State: Active") && !back.contains("Shell detail"));
}

#[test]
fn stopped_shell_retains_exit_and_scroll_controls_without_an_active_stop() {
    let (mut page, mut memory) = loaded(View::Tasks);
    page.data.as_mut().unwrap().rows[2].exit = Some(3);
    page.filtered(2);
    press(&mut page, &mut memory, Key::End);
    let Outcome::Send(Request::Tail(read)) = press(&mut page, &mut memory, Key::Enter) else {
        panic!("no tail")
    };
    let rows = (1..=95).map(|n| format!("result-{n}")).collect::<Vec<_>>();
    output(&mut page, &mut memory, read, &rows.join("\n"), false);
    press(&mut page, &mut memory, Key::Home);
    let first = text(&page, &memory, (140, 36));
    assert!(first.contains("result-1") && !first.contains("result-95"));
    let latest = click(&first, "End latest", "End latest");
    press(&mut page, &mut memory, latest);
    let end = text(&page, &memory, (140, 36));
    assert!(end.contains("killed 3") && end.contains("result-95"));
    assert!(end.contains("r Restart") && end.contains("d Remove"));
    assert!(page.due().is_none());
    let remove = click(&end, "d Remove", "d Remove");
    let sent = acts(press(&mut page, &mut memory, remove));
    assert!(matches!(sent.as_slice(), [Act::Remove(shell)] if shell.id=="sh_lead"));
}

#[test]
fn refreshed_or_standalone_tasks_cannot_receive_stale_pointer_actions() {
    let (mut page, mut memory) = loaded(View::Tasks);
    page.filtered(2);
    let shown = text(&page, &memory, (140, 36));
    let stop = click(&shown, "title-sh_kid", "x Stop");
    page.mark();
    let Some(Request::Load { generation, .. }) = page.due() else {
        panic!("no refresh")
    };
    let mut changed = data();
    changed.rows[1].id = "replacement".into();
    page.settle(&mut memory, Response::Loaded(generation, Ok(changed)));
    assert!(matches!(press(&mut page, &mut memory, stop), Outcome::None));
    assert!(!text(&page, &memory, (140, 36)).contains("enter stops"));
    page.data.as_mut().unwrap().sessions[0].standalone = true;
    let fixed = text(&page, &memory, (140, 36));
    assert!(!fixed.contains("x Stop"));
    press(&mut page, &mut memory, Key::Char('x'));
    assert!(text(&page, &memory, (140, 36)).contains("cannot be changed here"));
}

#[test]
fn a_team_stop_waits_for_its_exact_owner_and_only_enter_sends_it() {
    let mut page = Page::open(View::Tasks);
    let mut memory = Memory::default();
    page.confirm_stop(&memory, Kind::Shell, "sh_kid", "kid");
    let Some(Request::Load { generation, .. }) = page.due() else {
        panic!("no inventory")
    };
    assert!(matches!(
        press(&mut page, &mut memory, Key::Enter),
        Outcome::None
    ));
    page.settle(&mut memory, Response::Loaded(generation, Ok(data())));
    let shown = text(&page, &memory, (140, 36));
    assert!(
        shown.contains("Stop title-sh_kid") && shown.contains("enter stops"),
        "{shown}"
    );
    assert!(matches!(
        press(&mut page, &mut memory, Key::Escape),
        Outcome::None
    ));
    assert!(!text(&page, &memory, (140, 36)).contains("enter stops"));
    page.confirm_stop(&memory, Kind::Agent, "kid", "ses_a");
    let sent = acts(press(&mut page, &mut memory, Key::Enter));
    assert_eq!(targets(&sent), ["title-kid", "title-sh_kid"]);
    assert_eq!(sent[0].call().unwrap().2["params"]["expectedRun"], 2);
}

#[test]
fn missing_or_reassigned_team_targets_do_not_move_selection_or_redirect_stop() {
    for (kind, id, owner) in [
        (Kind::Shell, "sh_kid", "ses_a"),
        (Kind::Agent, "sh_kid", "kid"),
        (Kind::Agent, "gone", "ses_a"),
        (Kind::Shell, "sh_lead", "ses_a"),
    ] {
        let (mut page, mut memory) = loaded(View::Tasks);
        press(&mut page, &mut memory, Key::End);
        page.confirm_stop(&memory, kind, id, owner);
        let shown = text(&page, &memory, (140, 36));
        assert!(
            shown
                .lines()
                .any(|line| line.starts_with('▌') && line.contains("title-other"))
        );
        assert!(
            !shown.contains("enter stops") && shown.contains("nothing was sent"),
            "{shown}"
        );
    }
    for changed in ["owner", "run", "child", "gone", "failure"] {
        let (mut page, mut memory) = loaded(View::Tasks);
        page.confirm_stop(&memory, Kind::Agent, "kid", "ses_a");
        page.mark();
        let Some(Request::Load { generation, .. }) = page.due() else {
            panic!("no refresh")
        };
        let mut latest = data();
        match changed {
            "owner" => latest.rows[0].owner = "other".to_owned(),
            "run" => latest.rows[0].run = Some(3),
            "child" => latest.rows[1].started += 10,
            "gone" => latest.rows.clear(),
            _ => {}
        }
        let result = if changed == "failure" {
            Err("offline".into())
        } else {
            Ok(latest)
        };
        page.settle(&mut memory, Response::Loaded(generation, result));
        assert!(matches!(
            press(&mut page, &mut memory, Key::Enter),
            Outcome::None
        ));
        assert!(
            text(&page, &memory, (140, 36)).contains("nothing was sent"),
            "{changed}"
        );
    }
}

#[test]
fn inspector_distinguishes_empty_output_from_failed_reads_and_retries_only_the_selected_shell() {
    let (mut page, mut memory) = loaded(View::Tasks);
    page.filtered(2);
    let Outcome::Send(Request::Tail(read)) = press(&mut page, &mut memory, Key::Enter) else {
        panic!("no tail")
    };
    page.settle(
        &mut memory,
        Response::Tail(read, Err("fixture denied".into())),
    );
    let failed = text(&page, &memory, (140, 36));
    assert!(
        failed.contains("Output could not be read")
            && failed.contains("fixture denied")
            && !failed.contains("No output")
    );
    let Outcome::Send(Request::Tail(read)) = press(&mut page, &mut memory, Key::Char('g')) else {
        panic!("no retry")
    };
    assert_eq!(read.row.id, "sh_kid");
    output(&mut page, &mut memory, read, "", false);
    let recovered = text(&page, &memory, (140, 36));
    assert!(recovered.contains("No output") && !recovered.contains("fixture denied"));
}

#[test]
fn visible_live_output_resumes_at_the_exact_cursor_and_stops_on_close() {
    let (mut page, mut memory) = loaded(View::Tasks);
    page.filtered(2);
    let Outcome::Send(Request::Tail(start)) = press(&mut page, &mut memory, Key::Enter) else {
        panic!("missing output")
    };
    output(&mut page, &mut memory, start, "watcher-ready\n", false);
    let Some(Request::Tail(next)) = page.due() else {
        panic!("missing live continuation")
    };
    assert_eq!(next.cursor, 14);
    assert!(page.due().is_none());
    output(&mut page, &mut memory, next, "phase two\n", false);
    let shown = text(&page, &memory, (140, 36));
    assert_eq!(shown.matches("watcher-ready").count(), 1);
    assert!(shown.contains("phase two"));
    press(&mut page, &mut memory, Key::Escape);
    assert!(page.due().is_none());
}
