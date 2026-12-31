use super::{Stack, verified_suite};

const GPUI: &str =
    "cargo test --locked -p ycoding-desktop --features visual-fixture --test gpui_revamp";
const GPUI_REVAMP_3: &str = "running 2 tests
test artifact_viewer_capture_opens_the_files_page_not_conversation_artifacts ... ok
test conversation_artifacts_stay_in_the_side_panel ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 4.43s
";

const SHARED: &str = "bun test --cwd apps/shared ./test/usage-features.test.ts";
const BUN_SUITE_28: &str = "bun test v1.4.5 (a7733435c)

test/usage-features.test.ts:
(pass) feature comparison uses the existing machine dashboard read without a filter or Location override [3.15ms]
(pass) v5 exposes feature evidence only on a ready dashboard and preserves empty rows, arms and trends [0.69ms]
(pass) ready feature rows carry independent optional cache read and write doubles, even without token usage [0.14ms]

 3 pass
 0 fail
 29 expect() calls
Ran 3 tests across 1 file. [173.00ms]
";

#[test]
fn named_commands_require_their_own_runner_output() {
    assert_eq!(verified_suite(GPUI, GPUI_REVAMP_3), Some((Stack::Cargo, 2)));
    assert_eq!(verified_suite(SHARED, BUN_SUITE_28), Some((Stack::Bun, 3)));
    assert_eq!(verified_suite(GPUI, BUN_SUITE_28), None);
    assert_eq!(verified_suite(SHARED, GPUI_REVAMP_3), None);
    for command in [GPUI, SHARED] {
        assert_eq!(verified_suite(command, ""), None);
        assert_eq!(verified_suite("", command), None);
        assert_eq!(
            verified_suite(command, &format!("{GPUI_REVAMP_3}{BUN_SUITE_28}")),
            None
        );
    }
}

#[test]
fn one_cargo_command_requires_both_named_targets_to_finish() {
    let command = "cargo test --locked -p ycoding-desktop --features visual-fixture --test fixture_windows --test gpui_revamp";
    let fixture_10 = "running 5 tests
test drivers_reject_pre_isolation_binaries_before_launching_a_scene ... ok
test real_backend_journey_enforces_loopback_isolation_and_honest_acceptance_label ... ok
test real_backend_journey_is_offscreen_only_and_keeps_foreground_exclusions ... ok
test real_backend_journey_uses_real_application_without_fixture_data ... ok
test automatic_fixtures_do_not_activate_raise_or_post_input ... ok

test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s

running 2 tests
test artifact_viewer_capture_opens_the_files_page_not_conversation_artifacts ... ok
test conversation_artifacts_stay_in_the_side_panel ... ok

test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 4.05s
";
    let (first, second) = fixture_10.split_at(fixture_10.find("running 2 tests").unwrap());
    assert_eq!(verified_suite(command, fixture_10), Some((Stack::Cargo, 7)));
    assert_eq!(verified_suite(command, first), None);
    assert_eq!(verified_suite(command, second), None);
    let (interrupted, _) = fixture_10.rsplit_once("test result:").unwrap();
    assert_eq!(verified_suite(command, interrupted), None);
    assert_eq!(verified_suite(GPUI, fixture_10), None);
}

#[test]
fn passing_counts_never_authenticate_a_script_or_compound_command() {
    for (command, output) in [(GPUI, GPUI_REVAMP_3), (SHARED, BUN_SUITE_28)] {
        for invalid in [
            format!("echo '{command}'"),
            format!("{command}; echo '{output}'"),
            format!("{command} && {command}"),
            format!("{command} || {command}"),
            format!("{command}\n{command}"),
            format!("{command} | cat"),
            format!("{command} $(echo test)"),
        ] {
            assert_eq!(verified_suite(&invalid, output), None, "{invalid}");
        }
    }
    for command in [
        "cargo check",
        "cargo test --no-run",
        "cargo test --lib -- --list",
    ] {
        assert_eq!(verified_suite(command, GPUI_REVAMP_3), None, "{command}");
    }
    for command in ["bun run test", "bun -e 'console.log(3)'", "bun test --help"] {
        assert_eq!(verified_suite(command, BUN_SUITE_28), None, "{command}");
    }
}

#[test]
fn failed_ignored_and_zero_test_runs_are_not_successes() {
    let gpui_revamp_2 = "test result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 2.58s";
    assert_eq!(verified_suite(GPUI, gpui_revamp_2), None);
    let zero_suite_28 = "running 0 tests

test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1902 filtered out; finished in 0.00s";
    assert_eq!(
        verified_suite(
            "cargo test --locked -p ycoding-desktop --lib -- no_matching_case --exact",
            zero_suite_28
        ),
        None
    );
    let ignored_suite_28 = "running 1 test
test gpui_view::usage_page::tests::usage_feature_receipt_keeps_the_published_discovery_decision_without_live_promotion ... ignored, requires YCODING_TEST_USAGE_DASHBOARD with a completed isolated learning.discovery cycle

test result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 1901 filtered out; finished in 0.00s";
    assert_eq!(
        verified_suite(
            "cargo test --locked -p ycoding-desktop --lib -- usage_feature_receipt_keeps_the_published_discovery",
            ignored_suite_28
        ),
        None
    );
}

#[test]
fn a_positive_count_in_a_partial_report_is_not_a_completed_suite() {
    let (cargo, _) = GPUI_REVAMP_3.split_once(" finished in").unwrap();
    let (bun, _) = BUN_SUITE_28.split_once("Ran 3 tests").unwrap();
    assert_eq!(verified_suite(GPUI, cargo), None);
    assert_eq!(verified_suite(SHARED, bun), None);
    let projection_21 = "running 3 tests
test complete_section_keeps_its_exact_source_range_and_rejects_changed_or_unreadable_content ... ok
test rejected_and_duplicate_entries_do_not_hide_smaller_authorized_references ... ok
test repository_references_obey_current_authority_and_never_modify_the_stable_prefix ... ok

test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.12s

error: 1 target failed:
    `-p ycoding-core --test memory_main_parity`";
    assert_eq!(
        verified_suite(
            "cargo test --locked --no-fail-fast -p ycoding-core --test session_recall_boundary --test recall_reconciliation --test memory_main_parity --test recall_event -- --test-threads=2",
            projection_21
        ),
        None
    );
}
