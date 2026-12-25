fn calls(source: &str, needle: &str) -> usize {
    let code = source.split("\nmod spoken_tests").next().unwrap_or(source);
    code.match_indices(needle)
        .filter(|(at, _)| {
            let before = &code[..*at];
            !before.ends_with("fn ") && !before.ends_with(|c: char| c.is_alphanumeric() || c == '_')
        })
        .count()
}

fn still_speaks(source: &str, wanted: &[(&str, usize)]) {
    for (needle, at_least) in wanted {
        let found = calls(source, needle);
        assert!(found >= *at_least, "{needle}: {found} of {at_least}");
    }
}

#[test]
fn the_dot_thread_screen_speaks_its_approval_errors_and_notices() {
    still_speaks(
        include_str!("../gpui_host.rs"),
        &[
            ("dot_request_facts(", 1),
            ("\"Action required\",", 1),
            ("said(view::safe_text(error))", 1),
            ("said(view::safe_text(notice))", 1),
        ],
    );
}

#[test]
fn the_focus_sheet_screen_speaks_what_it_draws() {
    still_speaks(include_str!("atelier.rs"), &[("sheet_words(", 1)]);
}

#[test]
fn the_files_screen_speaks_its_errors_and_restore_list() {
    still_speaks(
        include_str!("files.rs"),
        &[("alert(", 10), ("restore_file_path(", 1)],
    );
}

#[test]
fn the_tool_terminal_and_pending_screens_speak_their_text() {
    still_speaks(
        include_str!("session_tools.rs"),
        &[("terminal_screen(", 2), ("heard_line(", 2)],
    );
    still_speaks(
        include_str!("session_tools/tool_details.rs"),
        &[("code_well(", 2), ("heard_line(", 2), ("read_failed(", 1)],
    );
    still_speaks(
        include_str!("session_tools/pending.rs"),
        &[("read_failed(", 1)],
    );
}

#[test]
fn the_file_changes_board_and_artifact_screens_speak_their_content() {
    still_speaks(
        include_str!("files.rs"),
        &[("code_box(", 2), ("render_patch_preview(", 3)],
    );
    still_speaks(include_str!("companion.rs"), &[("formatted_patch(", 2)]);
    still_speaks(
        include_str!("atelier/board/lanes.rs"),
        &[("preview_line(", 2)],
    );
    still_speaks(
        include_str!("../gpui_view/artifact_viewer.rs"),
        &[("preview_text(", 1)],
    );
}

#[test]
fn the_meeting_screens_speak_their_text() {
    still_speaks(include_str!("meeting.rs"), &[("meeting_words(", 3)]);
    still_speaks(include_str!("meeting/idle.rs"), &[("meeting_words(", 5)]);
}
