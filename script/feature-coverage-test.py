"""Exercise the gate with the checkout's own registrations, definitions and omitted evidence."""

from dataclasses import replace
from pathlib import Path
import re
import runpy
import tempfile
import unittest


gate = runpy.run_path(str(Path(__file__).with_name("feature-coverage.py")))


class CombinedRegistries(unittest.TestCase):
    def test_real_journey_rollups_distinguish_session_removal_from_other_deletes(self):
        inventory, tables = gate["discover"]()
        self.assertEqual(inventory.errors, [])
        operations = gate["wire_operations"]()
        rows = gate["reconciliation_rows"](inventory, tables, operations)
        rules = dict(gate["JOURNEY_RULES"])
        for key, expected in {
            "v5.session.remove": True, "session.remove": True, "web.dialog.delete_session": True,
            "desktop.palette.session_delete": True, "tui.binding.session_delete": True,
            "v5.session.archive": False, "tui.binding.input_delete": False,
            "v5.session.delete_message": False, "action.memory.delete": False,
        }.items():
            self.assertIn(key, inventory.features)
            with self.subTest(feature=key):
                self.assertEqual(gate["matches_journey"](key, rules["delete"]), expected)
        for key, name in [("v5.session.archive", "archive"), ("v5.session.unarchive", "archive"),
                          ("action.video_gen.cancel", "media"), ("tool.image_gen", "media"),
                          ("action.subagent_control.cancel", "orchestration"), ("session.older", "history")]:
            self.assertIn(key, inventory.features)
            self.assertTrue(gate["matches_journey"](key, rules[name]), key)
        families = [row for row in rows if row[0] == "journey_group"]
        self.assertEqual(sum(int(row[2]) for row in families), len(inventory.features))
        for i, state in enumerate(("instrumented", "unknown", "uninstrumented"), 3):
            self.assertEqual(sum(int(row[i]) for row in families),
                             sum(item.coverage == state for item in inventory.features.values()))

    def scan(self, *names):
        inventory = gate["Inventory"]()
        for name in names:
            try:
                gate[name](inventory)
            except ValueError as error:
                self.fail(str(error))
        self.assertEqual(inventory.errors, [])
        return inventory.features

    def test_shared_native_frame_keeps_both_dialog_sources_and_no_example_actions(self):
        features = self.scan("desktop")
        for name, origin in (("expanded_viewer", "#present"), ("image", "#Original::render")):
            row = features["desktop.dialog." + name]
            self.assertIn(origin, row.owner)
            self.assertIn("viewer.rs#frame", row.owner)
            self.assertEqual((row.coverage, row.evidence), ("uninstrumented", "-"))
        self.assertIn("component_states.rs#Action::OpenScreen", features["desktop.host.open_screen"].owner)
        self.assertFalse(any(key.startswith("desktop.gallery.") for key in features))
        self.assertIn("#sync_live", features["desktop.live_control.end_voice"].owner)
        self.assertIn("#live_action", features["desktop.live_control.end_voice"].owner)

    def test_phone_and_terminal_each_resolve_every_destination(self):
        features = self.scan("terminal", "web", "mobile")
        terminal = {row.trigger: row for key, row in features.items() if key.startswith("tui.destination.")}
        phone = {row.trigger: row for key, row in features.items() if key.startswith("mobile.destination.")}
        self.assertEqual(len(terminal), 157)
        self.assertEqual(terminal.keys(), phone.keys())
        for name in ("focus", "board", "timeline", "home"):
            self.assertIn("workbench.rs#PRIMARY", terminal[name].owner)
        for name, row in phone.items():
            with self.subTest(name=name):
                self.assertIn("phone/contract.ts#" + name, row.owner)
                self.assertIn(" → ", row.owner)
                self.assertEqual((row.clients, row.coverage), ("mobile", "uninstrumented"))
        for key in ("mobile.route.explore", "mobile.route.search", "mobile.dialog.sign_in_result",
                    "mobile.sheet.project_review", "mobile.sheet.models", "mobile.sheet.agents"):
            self.assertEqual(features[key].clients, "mobile")
        self.assertEqual(features["web.screen.screen_1"].clients, "Web")
        numbered = [(int(alias.removeprefix("#screen/")), key) for key, row in features.items()
                    if "mobile" in row.clients.split(",") for alias in row.aliases.split("; ") if alias.startswith("#screen/")]
        self.assertEqual(sorted(number for number, _ in numbered), list(range(1, 136)))
        for index, expected in [(1, "mobile.destination.focus"), (14, "mobile.destination.context"),
                                (69, "web.screen.screen_69"), (135, "mobile.destination.motion")]:
            self.assertIn((index, expected), numbered)
        search = features["mobile.route.search"]
        self.assertEqual((search.trigger, search.aliases), ("#phone/search", "-"))
        self.assertIn("#Finder", search.owner)
        self.assertNotIn("mobile.route.commands", features)
        self.assertFalse(any("#phone/commands" in (item.trigger, *item.aliases.split("; ")) for item in features.values()))
        for name in ("appearance.color_scheme", "session_list.workspace"):
            self.assertTrue("mobile.control." + name in features)
            control = features["mobile.control." + name]
            self.assertEqual(control.clients, "mobile")
            self.assertIn("/phone/", control.owner)
            self.assertNotIn("web.control." + name, features)
        self.assertNotIn("web.dialog.sign_in_result", features)
        self.assertNotIn("web.dialog.confirm_example", features)

    def test_phone_dispatch_rejects_missing_duplicate_or_disconnected_owners(self):
        base = gate["PHONE"]
        for path, method, item in ((base + "workspace.tsx", "Body", "board"), (base + "details.tsx", "PhoneDetails", "context")):
            text = gate["production"](gate["read"](path))
            case = 'case "' + item + '":'
            self.assertIn(case, text)
            dispatch = gate["phone_dispatch"]
            self.assertIn(item, dispatch(path, method, text))
            self.assertNotIn(item, dispatch(path, method, text.replace(case, "")))
            with self.assertRaisesRegex(ValueError, "duplicate"):
                dispatch(path, method, text.replace(case, case + " " + case))
            with self.assertRaisesRegex(ValueError, "unparsed"):
                dispatch(path, method, text.replace(case, case + " return null;"))

    def test_terminal_inspection_and_media_dispatch_have_real_owners(self):
        features = self.scan("terminal", "terminal_actions")
        for name, offer in (("finished", "Filter::Finished"), ("remove", "Pick::Remove"), ("confirm", "Pick::Confirm"),
                            ("check", "Pick::Check"), ("term", "Pick::Term"), ("call", "Pick::Call"), ("group", "Pick::Group"), ("other_groups", "Pick::OtherGroups"),
                            ("tasks", "Pick::Page"), ("more", "Pick::Agents"), ("inspect", "Pick::Manage")):
            self.assertTrue("tui.inspection." + name in features, name)
            row = features["tui.inspection." + name]
            self.assertIn("#" + offer, row.owner)
            history = name in {"term", "call", "group", "other_groups"}
            self.assertIn("inspection.rs#apply" if history else "inspection/team.rs#apply", row.owner)
            self.assertNotIn("retirement.rs#activate", row.owner)
            self.assertEqual((row.clients, row.coverage), ("TUI", "uninstrumented"))
        for name, method in (("remove", "preview"), ("confirm", "remove"), ("check", "check"), ("report", "report")):
            self.assertIn("retirement.rs#" + method, features["tui.inspection." + name].owner)
        for name in ("image.save", "image.retry", "image.attach", "video.save", "video.open", "video.resume", "video.retry"):
            self.assertIn("#edit", features["tui.binding.dialog." + name].owner)

    def test_team_menu_controls_filters_and_shortcuts_require_actual_targets(self):
        features = self.scan("terminal", "terminal_actions")
        self.assertIn("tui.atelier.team", features)
        self.assertIn("tui.atelier.task_group", features)
        self.assertEqual({key.removeprefix("tui.inspection.") for key in features if key.startswith("tui.inspection.")}, {
            "term", "call", "group", "other_groups", "close", "dismiss", "back", "reset", "clear", "search", "list", "row", "tasks", "refresh",
            "guide", "send", "keep", "stop", "inspect", "menu", "more", "shells", "processes", "remove", "confirm", "report", "check",
            "active", "finished", "running_agents", "running_shells", "held",
        })
        self.assertIn("inspection.rs#apply", features["tui.inspection.close"].owner)
        self.assertIn("inspection/team.rs#apply", features["tui.inspection.close"].owner)
        self.assertEqual(
            features["tui.inspection.other_groups"].owner,
            "apps/tui/src/session/recorded_history.rs#Pick::OtherGroups → apps/tui/src/session/inspection.rs#apply",
        )
        for key, trigger in (("menu", "More"), ("more", "Manage individual agents"), ("tasks", "Newer agents"),
                             ("inspect", "Manage"), ("check", "Check removal receipt"), ("confirm", "Confirm removal"),
                             ("remove", "Remove finished agents"), ("search", "Find a task"), ("keep", "Keep task"), ("stop", "Stop task")):
            self.assertEqual(features["tui.inspection." + key].trigger, trigger)
        self.assertEqual(set(features["tui.inspection.tasks"].aliases.split("; ")), {"Older agents", "Newer", "Older"})
        self.assertIn("destinations.rs#open_voice_input", features["tui.binding.chat_input"].owner)
        for key in ("chat_audio", "chat_input", "chat_running", "team_search", "team_finished", "team_active", "team_next", "team_previous"):
            row = features["tui.binding." + key]
            self.assertIn("keymap.rs#DEFAULTS", row.owner)
            self.assertIn("workbench.rs#workbench_input" if key.startswith("chat_") else "inspection/team.rs#input", row.owner)
        for name, variant in (("active", "All"), ("finished", "Finished"), ("running_agents", "Agents"), ("running_shells", "Shells"), ("held", "Held")):
            owner = features["tui.inspection." + name].owner
            self.assertIn("#Filter::" + variant, owner)
            self.assertIn("team.rs#Filter::matches", owner)
        for name in ("menu", "send", "keep", "stop", "search", "row", "guide", "refresh", "processes", "shells"):
            self.assertIn("inspection/team/panel.rs#Pick::", features["tui.inspection." + name].owner)
        actions = {k.removeprefix("tui.team_control."): v for k, v in features.items() if k.startswith("tui.team_control.")}
        self.assertEqual(set(actions), {"steer", "pause", "resume", "stop", "retry", "activity", "session", "output"})
        for name, row in actions.items():
            with self.subTest(control=name):
                self.assertIn("#Control::" + name.title(), row.owner)
                self.assertIn("task_control.rs#control_task", row.owner)
                self.assertEqual("task_control.rs#dispatch" in row.owner, name != "session")
                self.assertEqual((row.clients, row.coverage, row.evidence), ("TUI", "uninstrumented", "-"))
        self.assertEqual(actions["retry"].trigger, "Try again")
        self.assertEqual(actions["activity"].trigger, "View activity")
        for action in ("stop", "retry"):
            row = actions[action]
            self.assertIn("remote_derived/session.rs#shell_control", row.owner)
            self.assertIn("session_subagent.rs#" + ("cancel" if action == "stop" else "control"), row.owner)
        self.assertIn("shell.rs#output", actions["output"].owner)
        self.assertIn("task_control.rs#snapshot", actions["activity"].owner)

    def test_subagent_control_only_times_the_local_rpc_not_its_actions(self):
        operations = gate["wire_operations"]()
        name = "session.subagent.control"
        op = operations[name]
        self.assertEqual(op, gate["Operation"](4137, "SESSION", ("LOCAL_CLIENT",), "MUTATION", "COMPLETED", "TYPED_BULK", (), gate["CUE_PROTO"]))
        self.assertNotIn(name, gate["transport_aliases"]().values())
        inventory = gate["Inventory"]()
        gate["check_wire"](inventory, operations)
        self.assertEqual(inventory.errors, [])
        rpc = inventory.features["v5." + name]
        self.assertIn("session.proto#4137 → apps/runtime/src/handlers.rs#" + name, rpc.owner)
        self.assertEqual(rpc.evidence, "monitoring.get historical.rows: rpc_write_micros; cohort=local:" + name)
        self.assertEqual(rpc.clients, "LOCAL_CLIENT,CLI")
        actions = {k.removeprefix("subagent.control."): v for k, v in inventory.features.items() if k.startswith("subagent.control.")}
        self.assertEqual(set(actions), {"pause", "resume", "steer", "retry"})
        for action, row in actions.items():
            self.assertEqual((row.trigger, row.clients), (name + " " + action, "LOCAL_CLIENT,CLI"))
            self.assertEqual((row.contract, row.coverage, row.evidence), ("mutation", "uninstrumented", "-"))
            self.assertIn("session.proto#SESSION_SUBAGENT_CONTROL_ACTION_" + action.upper(), row.owner)
            self.assertIn("session_subagent.rs#control", row.owner)
            self.assertIn("control.rs#Command::commit", row.owner)
            self.assertIn("run", row.applicability)
            self.assertIn("revision", row.applicability)
        self.assertNotIn("v5.session.subagent.control", {row[0] for row in gate["runtime_rows"](inventory.rows())})
        for changed in (dict(number=4136), dict(roles=("LOCAL_CLIENT", "REMOTE_CLIENT")), dict(scope="GLOBAL"),
                        dict(mutation="READ"), dict(streaming="EVENTS"), dict(settlement="DURABLY_ADMITTED")):
            with self.subTest(changed=changed):
                invalid = gate["Inventory"]()
                gate["check_wire"](invalid, {**operations, name: replace(op, **changed)})
                self.assertTrue(any("local" in e and name in e for e in invalid.errors), invalid.errors)

    def test_idle_pill_uses_the_prompt_receipt_and_keeps_all_five_controls(self):
        rows = self.scan("voice_and_interaction")
        idle = {key.removeprefix("web.interaction.idle."): row for key, row in rows.items() if key.startswith("web.interaction.idle.")}
        self.assertEqual(set(idle), {"send", "close", "microphone", "stop_voice", "settings"})
        for row in idle.values():
            self.assertIn("interaction-control.tsx#IdleControlPill", row.owner)
            self.assertIn("shell.tsx#WideWorkspace", row.owner)
            self.assertEqual(row.clients, "Web")
        self.assertEqual(rows["web.interaction.preview.undo"].clients, "Web,mobile")
        self.assertIn("receipt", idle["send"].applicability)
        self.assertNotEqual(idle["send"].owner, rows["web.interaction.steer"].owner)

    def test_wide_profile_effort_controls_have_distinct_bindings_from_phone_profile(self):
        rows = self.scan("terminal", "web", "mobile")
        phone = rows["mobile.destination.profile"]
        self.assertEqual(phone.clients, "mobile")
        self.assertIn("#screen/77", phone.aliases)
        self.assertIn("phone/details/catalog.tsx#Catalog", phone.owner)
        for trigger, handler in (("Profile", "chooseProfile"), ("Reasoning", "chooseEffort"), ("Speed", "chooseSpeed")):
            row = rows["web.control.profile_effort_page." + trigger.lower()]
            self.assertEqual((row.trigger, row.clients, row.coverage, row.evidence), (trigger, "Web", "uninstrumented", "-"))
            self.assertIn("shell.tsx#WideWorkspace", row.owner)
            self.assertIn("session-tool-pages.tsx#ProfileEffortPage", row.owner)
            self.assertIn("session-tool-pages.tsx#" + handler, row.owner)
            self.assertNotIn("phone/", row.owner)

    def test_local_only_retirement_and_meeting_rpc_are_not_the_same_scope(self):
        inventory = gate["Inventory"]()
        operations = gate["wire_operations"]()
        gate["check_wire"](inventory, operations)
        self.assertEqual(inventory.errors, [])
        removal = operations["session.subagent.removeFinished"]
        self.assertEqual((removal.roles, removal.overrides, removal.scope, removal.mutation),
                         (("LOCAL_CLIENT",), (), "SESSION", "MUTATION"))
        invalid = gate["Inventory"]()
        gate["check_wire"](invalid, {**operations, "session.subagent.removeFinished": replace(removal, roles=("LOCAL_CLIENT", "REMOTE_CLIENT"))})
        self.assertTrue(any("session.subagent.removeFinished" in error and "local" in error for error in invalid.errors), invalid.errors)
        for method, number, metric, remote in (("session.subagent.removeFinished", 4135, "write", False),
                                                ("meeting.review", 7011, "read", True), ("meeting.revise", 7012, "write", True)):
            row = inventory.features["v5." + gate["snake"](method)]
            self.assertIn("#" + str(number) + " → ", row.owner)
            self.assertIn("rpc_" + metric + "_micros", row.evidence)
            self.assertIn("local:" + method, row.evidence)
            self.assertEqual("remote:" + method in row.evidence, remote)
            self.assertEqual("REMOTE_CLIENT" in row.clients, remote)

    def test_cue_profile_descriptor_and_runtime_are_local_only(self):
        operations = gate["wire_operations"]()
        name = "cue.profile"
        self.assertTrue(name in operations, "missing local cue.profile descriptor 4136")
        operation = operations[name]
        self.assertEqual((operation.number, operation.roles), (4136, ("LOCAL_CLIENT",)))
        self.assertEqual((operation.scope, operation.mutation, operation.settlement, operation.streaming),
                         ("SESSION", "MUTATION", "COMPLETED", "TYPED_BULK"))
        self.assertFalse(any("REMOTE_CLIENT" in scope or "RELAY" in scope for scope in operation.overrides))
        self.assertNotIn(name, gate["transport_aliases"]().values())
        inventory = gate["Inventory"]()
        gate["check_wire"](inventory, operations)
        self.assertEqual(inventory.errors, [])
        row = inventory.features["v5.cue.profile"]
        self.assertEqual(row.trigger, name)
        self.assertIn(operation.source + "#4136 → " + gate["RUNTIME"], row.owner)
        self.assertTrue(row.owner.endswith("#cue.profile"))
        self.assertEqual(set(row.clients.split(",")), {"LOCAL_CLIENT", "CLI"})
        metric = {"READ": "rpc_read_micros", "MUTATION": "rpc_write_micros"}[operation.mutation]
        self.assertEqual(row.evidence, f"monitoring.get historical.rows: {metric}; cohort=local:cue.profile")
        for change in (dict(number=4135), dict(roles=("LOCAL_CLIENT", "REMOTE_CLIENT")), dict(roles=("RELAY",))):
            with self.subTest(change=change):
                changed = gate["Inventory"]()
                gate["check_wire"](changed, {**operations, name: replace(operation, **change)})
                self.assertTrue(any("generated" in error for error in changed.errors), changed.errors)

    def test_cue_profile_shared_changes_are_not_memory_tool_actions(self):
        features = self.scan("tools")
        actions = {key for key in features if key.startswith("action.memory.model_")}
        self.assertEqual(actions, {"action.memory.model_install"})
        install = features["action.memory.model_install"]
        self.assertEqual(install.coverage, "instrumented")
        self.assertIn("action=model-install", install.evidence)
        self.assertNotIn("cue.profile", install.evidence)
        self.assertNotIn("action=model_install", install.evidence)
        self.assertFalse(any(row.trigger in {"cue.profile", "memory cue.profile"} for row in features.values()))

    def test_cue_profile_actions_are_distinct_from_the_one_timed_rpc(self):
        inventory = gate["Inventory"]()
        gate["check_wire"](inventory, gate["wire_operations"]())
        actions = {k: v for k, v in inventory.features.items() if k.startswith("cue.profile.")}
        expected = ("status", "model-install", "model-pause", "model-resume", "model-retry", "model-reindex", "model-switch", "model-rollback")
        self.assertEqual(set(actions), {"cue.profile." + gate["snake"](verb) for verb in expected})
        for verb in expected:
            with self.subTest(verb=verb):
                row = actions["cue.profile." + gate["snake"](verb)]
                self.assertEqual((row.trigger, row.clients), ("cue.profile " + verb, "LOCAL_CLIENT,CLI"))
                self.assertEqual((row.coverage, row.evidence), ("uninstrumented", "-"))
                self.assertEqual(row.contract, "read" if verb == "status" else "mutation")
                self.assertIn("session.proto#CUE_PROFILE_ACTION_" + verb.replace("-", "_").upper(), row.owner)
                self.assertIn("handlers/cue_profile.rs#settle", row.owner)
                self.assertIn("memory/profiles.rs#Memory::control", row.owner)
                if verb in {"model-reindex", "model-switch", "model-rollback"}:
                    self.assertIn("restart", row.applicability)
                    self.assertIn("Preference::activate", row.owner)
        self.assertEqual(inventory.errors, [])

    def test_verified_session_methods_are_not_missing_or_test_only(self):
        source = gate["production"](gate["read"](gate["CORE"] + "session/runner/success.rs"))
        for symbol, edge in (("Detector::prepare", "draft.observed == draft.checks"),
                             ("Pending::take", ".remove(id)"), ("Prepared::publish", "window.save(tx, now)"),
                             ("Window::read", "Self::decode(doc.value())"), ("Window::summary", "result.tasks += 1"),
                             ("revoke", "window.save(tx, now)")):
            with self.subTest(symbol=symbol):
                self.assertIn(gate["compact_expression"](edge), gate["publication_method"](source, symbol))
        declaration = "    pub(in crate::session) fn publish("
        self.assertEqual(source.count(declaration), 1)
        test_only = source.replace(declaration, "    #[cfg(test)]\n" + declaration)
        self.assertEqual(gate["publication_method"](test_only, "Prepared::publish"), "")

    def test_current_recall_receipts_can_be_emitted_while_older_records_remain_readable(self):
        producer = gate["CORE"] + "session/activation.rs"
        self.assertTrue('event("session.recall.recorded.2",' in gate["publication_method"](gate["production"](gate["read"](producer)), "recorded"))
        item = self.scan("services")["service.recall"]
        self.assertIn("session.recall.recorded.2", item.evidence)
        self.assertIn("session.recall.recorded.1", item.evidence)
        self.assertEqual(item.version, 2)

    def test_retirement_hold_and_removal_are_distinct_from_rpc_timing(self):
        features = self.scan("services")
        for key, owner in (("team.retirement_hold", "ResourceOwners::held"), ("team.remove_finished", "Service::remove_finished")):
            row = features[key]
            self.assertIn(owner, row.owner)
            self.assertEqual((row.coverage, row.evidence), ("unknown", "-"))

    def test_discovery_and_learning_are_distinct_from_ordinary_trial_execution(self):
        features = self.scan("commands", "services")
        for verb in ("discover", "learning", "revert-learning"):
            row = features["cli.harness." + gate["snake"](verb)]
            self.assertEqual(row.trigger, "ycoding-runtime harness " + verb)
            self.assertEqual(row.coverage, "uninstrumented")
        self.assertTrue("learning.discovery" in features)
        discovery = features["learning.discovery"]
        self.assertEqual(discovery.contract, "trial")
        self.assertIn("discovery.rs#discover", discovery.owner)
        self.assertIn("#discovery_comparison", discovery.owner)
        self.assertIn("usage.dashboard features.rows id=learning.discovery", discovery.evidence)
        self.assertIn("source checks", discovery.evidence)
        self.assertNotEqual(discovery.evidence, features["service.harness_trial"].evidence)

    def test_media_units_do_not_mix_estimated_and_confirmed_credits_with_cost(self):
        units = gate["metric_units"]()
        for key in ("MediaFlowIncludedEstimateCredits", "MediaFlowItemConfirmedCredits"):
            self.assertEqual(units.get(key), "credits")
        self.assertEqual(units["MediaDurationMs"], "milliseconds")
        self.assertEqual(units["MediaWidthPixels"], "pixels")

    def test_local_acceptance_needs_its_own_evidence_not_a_discovery_or_trial(self):
        features = self.scan("services")
        self.assertIn("learning.verified", features.keys() & {"learning.verified"})
        row = features["learning.verified"]
        self.assertIn("runner/harness_hooks.rs#", row.owner)
        self.assertIn("feature_value/comparison.rs#", row.owner)
        self.assertEqual((row.contract, row.coverage), ("projection", "instrumented"))
        self.assertEqual(row.evidence, gate["evidence"]("learning.verified", row.trigger))
        for key in ("learning.comparison", "learning.discovery", "service.harness_trial"):
            self.assertNotEqual(row.evidence, features[key].evidence)

    def test_verified_owners_include_the_committed_window_and_prepared_row(self):
        row = self.scan("services")["learning.verified"]
        owners = set(row.owner.split(";"))
        for symbol in ("session/runner/harness_hooks.rs#Checkpoint::scan", "session/runner/success.rs#Detector::prepare",
                       "session/completion.rs#Completion::commit", "session/runner/success.rs#Prepared::publish",
                       "session/runner/success.rs#Window::read", "session/runner/success.rs#Window::summary",
                       "usage_view.rs#Service::publish_inner", "feature_value/comparison.rs#verified_comparison"):
            with self.subTest(symbol=symbol):
                self.assertIn(gate["CORE"] + symbol, owners)
        self.assertFalse(any(owner.endswith(("#lesson_comparison", "#trial_comparison", "#discovery_comparison")) for owner in owners))

    def test_verified_selector_is_scoped_to_first_pass_observations(self):
        try:
            selector = gate["evidence"]("learning.verified", "Check a local task outcome")
        except KeyError as missing:
            self.fail(f"No evidence selector for {missing}")
        for part in ("usage.dashboard features.rows id=learning.verified", "named_local_checks", "first-pass", "unknown",
                     "one per root", "not assignment or benefit"):
            self.assertIn(part, selector)
        self.assertNotIn("harness results", selector)
        self.assertNotIn("learning.comparison", selector)

    def test_media_producers_follow_dispatch_and_commit_not_just_metric_constants(self):
        inventory = gate["Inventory"]()
        owners = gate["metric_owners"](inventory, gate["metric_labels"]())
        self.assertEqual(inventory.errors, [])
        self.assertEqual(len([name for name in owners if name.startswith("media_")]), 21)
        for label, expected in (("completed", {"Report::settle", "Observation::record"}),
                                ("failure_timeout", {"Report::settle"}), ("input_tokens", {"Report::settle"}),
                                ("duration_ms", {"Observation::record"}), ("flow_included_estimate_credits", {"observe_estimate"}),
                                ("flow_item_confirmed_credits", {"Observation::record"})):
            self.assertEqual({site.split("#")[1] for site in owners["media_" + label]}, expected)

    def test_recall_telemetry_separates_routing_reranking_and_original_workloads(self):
        inventory = gate["Inventory"]()
        owners = gate["metric_owners"](inventory, gate["metric_labels"]())
        self.assertEqual(inventory.errors, [])
        metrics = gate["CORE"] + "observability/retrieval.rs#"
        for metric, unit in (("RecallRankMicros", "microseconds"), ("RecallRankedCandidates", "count"), ("RecallWork", "count")):
            label = gate["metric_labels"]()[metric]
            self.assertEqual(gate["metric_units"]()[metric], unit)
            self.assertEqual(gate["metric_feature"](label), "service.recall")
            expected = ({metrics + "routing", "apps/store/src/analytics/operations/recall.rs#Work::record"} if metric == "RecallWork"
                        else {metrics + "local_rerank", metrics + "ranked"})
            self.assertEqual(owners[label], expected)
        features = self.scan("services")
        row = features["service.recall"]
        for pointer in ("route_", "local_rerank_", "not delivery", "recall_rank_micros", "recall_ranked_candidates", "recall_work"):
            self.assertIn(pointer, row.evidence)
        self.assertEqual(features["memory.hybrid"].coverage, "unknown")
        self.assertEqual(features["advice.feedback"].coverage, "unknown")

    def test_provider_routes_keep_acp_public_gemini_and_both_grok_transports(self):
        features = self.scan("providers")
        for route in ("antigravity-acp", "gemini", "grok-responses", "grok-websocket-responses"):
            with self.subTest(route=route):
                key = "route." + gate["snake"](route)
                self.assertTrue(key in features, key)
                self.assertEqual(features[key].trigger, route)
                self.assertEqual(features[key].coverage, "instrumented")
        self.assertFalse("route.antigravity_interactions" in features)

    def test_media_generation_routes_are_distinct_from_generic_providers(self):
        features = self.scan("providers", "tools")
        for route in ("chatgpt-images", "antigravity-acp-images", "flow"):
            name = "route." + gate["snake"](route)
            self.assertTrue(name in features, name)
            self.assertEqual(features[name].trigger, route)
            self.assertIn("reporting.rs#", features[name].owner)
        for tool, actions in (("image_gen", ("generate", "edit", "save")),
                              ("video_gen", ("generate", "animate", "reference", "edit", "extend", "status", "cancel", "resume", "save"))):
            self.assertEqual(features["tool." + tool].coverage, "instrumented")
            for action in actions:
                row = features[f"action.{tool}.{action}"]
                self.assertEqual(row.coverage, "instrumented")
                self.assertIn("operation=" + action, row.evidence)
                self.assertNotIn("monitoring.get", row.evidence)
                self.assertNotIn("provider request", row.evidence)
                self.assertIn("input.rs#decode", row.owner)
                self.assertIn("mod.rs#settle", row.owner)

    def test_subscription_routes_tool_entries_and_actions_do_not_imply_default_access(self):
        features = self.scan("providers", "tools", "services")
        tools = {"image_gen", "video_gen"}
        affected = {k for k in features if k.startswith(("tool.", "action.")) and k.split(".")[1] in tools}
        self.assertEqual(len(affected), 14)
        for key in affected | {"route.chatgpt_images", "route.antigravity_acp_images", "route.flow",
                               "media.image_costs", "media.video_costs", "media.generation"}:
            with self.subTest(key=key):
                row = features[key]
                self.assertIn("subscription-media", row.applicability)
                self.assertIn("enabled in default builds", row.applicability)
                self.assertIn("--no-default-features", row.applicability)
                self.assertIn("retained", row.applicability.lower())
                if key.startswith(("tool.", "action.")):
                    self.assertIn("apps/runtime/src/production/tools.rs#compose", row.owner)
                    self.assertIn("apps/runtime/Cargo.toml#features", row.owner)
                    self.assertIn("execute", row.applicability)
                    self.assertEqual(row.clients, "runner,Code Mode")
                    self.assertNotIn("also standalone", row.applicability)
        self.assertIn("Flow-capable extension", features["route.flow"].applicability)
        for key in ("tool.interaction", "tool.read", "tool.execute", "action.interaction.run", "media.voice_costs", "route.gemini",
                    "image.provider.google", "image.provider.openai", "inference.image_generation"):
            self.assertNotIn("subscription-media", features[key].applicability)

    def test_only_literal_top_level_tool_actions_have_a_distinct_observational_selector(self):
        features = self.scan("tools")
        fields = {tool: "action" for tool in ("goal", "lsp", "meeting", "memory", "project", "session_control",
                                                "subagent_control", "subagent_report", "worktree")}
        fields.update({tool: "operation" for tool in ("image_gen", "video_gen", "interaction")})
        covered, excluded = set(), set()
        for key, item in features.items():
            if not key.startswith("action."):
                continue
            tool, verb = item.trigger.split(" ", 1)
            if tool not in fields or "." in verb:
                excluded.add(key)
                self.assertEqual((item.coverage, item.evidence), ("uninstrumented", "-"), key)
                continue
            covered.add(key)
            with self.subTest(key=key):
                self.assertEqual(item.coverage, "instrumented")
                self.assertEqual(item.contract, "tool")
                self.assertIn("usage.dashboard features.rows id=" + key + ";", item.evidence)
                self.assertIn(f"{fields[tool]}={verb}", item.evidence)
                self.assertIn("subset of " + tool, item.evidence)
                self.assertIn("not", item.evidence)
                self.assertIn("outcomes.rs#Outcomes::tool", item.owner)
                self.assertIn("outcomes.rs#Projection::message", item.owner)
                self.assertIn("outcomes.rs#Outcomes::append", item.owner)
                self.assertNotEqual(item.evidence, features["tool." + tool].evidence)
        self.assertEqual({key.split(".")[1] for key in covered}, set(fields))
        self.assertEqual((len(covered), len(excluded)), (99, 29))
        self.assertIn("action.memory.model_install", covered)
        self.assertIn("action.session_control.history", covered)
        self.assertIn("action.interaction.run", covered)
        self.assertTrue({"action.interaction.run.code", "action.interaction.overlay.arrow", "action.decision.ranking"} <= excluded)

    def test_media_clients_separate_local_delivery_from_drafting_a_request(self):
        features = self.scan("desktop", "web")
        for client in ("web", "desktop"):
            for key in ("video.play", "video.download", "video.refresh", "video_draft.save", "video_draft.edit",
                        "video_draft.extend", "video_draft.cancel", "video_draft.resume", "image.download", "image.attach"):
                row = features[client + "." + key]
                self.assertEqual((row.coverage, row.evidence), ("uninstrumented", "-"))
                self.assertEqual(row.clients, "Web,mobile" if client == "web" else "Desktop")
                if "_draft" in key:
                    self.assertIn("draft", row.applicability.lower())

    def test_flow_is_a_negotiated_extension_target_not_an_ordinary_interaction_action(self):
        features = self.scan("tools", "extensions")
        flow = features["chrome.request.flow"]
        self.assertEqual((flow.clients, flow.coverage, flow.evidence), ("Chrome", "uninstrumented", "-"))
        self.assertIn("Flow-capable extension", flow.applicability)
        self.assertIn("job", flow.applicability)
        self.assertIn("#authenticated", flow.owner)
        self.assertIn("#receive", flow.owner)
        self.assertNotIn("action.interaction.flow", features.keys())

    def test_media_cost_rows_are_reserved_for_the_specific_prompt_agent(self):
        features = self.scan("services")
        ordinary = features["inference.prompt"]
        self.assertEqual(ordinary.version, 2)
        for name in ("image", "video"):
            key = "media." + name + "_costs"
            self.assertTrue(key in features, key)
            row = features[key]
            self.assertEqual(row.coverage, "instrumented")
            self.assertIn("source=prompt", row.evidence)
            self.assertIn("agent=" + name + "_gen", row.evidence)
            self.assertIn(name + "_gen", ordinary.evidence)
            self.assertIn("source_feature", row.owner)
            self.assertIn("reported", row.evidence)
            self.assertIn("priced", row.evidence)


class FeatureCoverage(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.inventory, cls.tables = gate["discover"]()
        cls.history = gate["HISTORY"]
        cls.query = gate["block"](cls.history, 'const SUMMARIES: &str = "', '";')
        cls.report = gate["production"](gate["block"](cls.history, 'fn report(', 'fn sizes('))
        cls.monitor = gate["production"](gate["read"](gate["MONITOR"]))

    def test_all_real_registries_match_published_tables(self):
        self.assertEqual(self.inventory.errors, [])
        for path, header, expected in self.tables.values():
            with self.subTest(path=path):
                self.assertEqual(gate["check_table"](path, header, expected), [])

    def test_runtime_catalog_is_exactly_the_rows_consumed_by_core(self):
        self.assertIn("runtime", self.tables.keys())
        path, header, rows = self.tables["runtime"]
        self.assertEqual(path, "specs/feature-inventory-runtime.tsv")
        self.assertEqual(header, "id\tlabel\tversion\tcoverage\ttrigger")
        source = gate["CORE"] + "feature_value.rs"
        lookup = gate["block"](source, "static FEATURES:", "\n});")
        families = set(gate["literals"](lookup.split("id.split_once('.')?.0,", 1)[1].split(") {", 1)[0]))
        self.assertEqual(families, {"service", "analytics", "learning", "inference", "team", "run", "tool", "goal", "route", "media", "action"})
        full = gate["tabular"](gate["LABELS"], header)
        self.assertEqual(rows, [row for row in full if row[0].partition(".")[0] in families])
        self.assertEqual({row[0].partition(".")[0] for row in rows}, families)
        self.assertEqual({row[3] for row in rows}, {"instrumented", "unknown", "uninstrumented"})
        ids = {row[0] for row in rows}
        self.assertTrue({"action.session_control.history", "action.interaction.run.code", "learning.verified", "tool.image_gen", "route.flow"} <= ids)
        self.assertFalse({"web.screen.screen_69", "mobile.route.search", "chrome.request.flow", "refinement.canary", "v5.cue.profile"} & ids)
        self.assertEqual(gate["tabular"](path, header), rows)

    def test_runtime_catalog_never_expands_for_client_or_prefix_lookalike_rows(self):
        self.assertIn("runtime", self.tables.keys())
        full = self.tables["labels"][2]
        source = next(row for row in full if row[0] == "tool.read")
        retained = [(key, *source[1:]) for key in ("action.sample.deep", "media.sample", "tool.sample")]
        outside = [(key, *source[1:]) for key in ("actions.sample", "media_ui.sample", "tools.sample", "web.tool.sample", "tool")]
        self.assertEqual(gate["runtime_rows"](sorted(retained + outside)), retained)
        inventory = gate["Inventory"]()
        inventory.features["tool.read"] = replace(self.inventory.features["tool.read"], label="Reader", version=2, trigger="new_read", coverage="unknown")
        self.assertEqual(gate["runtime_rows"](inventory.rows()), [("tool.read", "Reader", "2", "unknown", "new_read")])

    def test_runtime_drift_rejects_an_extra_client_row_a_lost_runtime_row_and_stale_fields(self):
        self.assertIn("runtime", self.tables.keys())
        path, header, rows = self.tables["runtime"]
        sample = next(row for row in rows if row[0] == "action.session_control.history")
        extra = next(row for row in self.tables["labels"][2] if row[0] == "web.screen.screen_69")
        original = (gate["ROOT"] / path).read_bytes()
        encoded = ("\t".join(sample) + "\n").encode()
        self.assertEqual(original.count(encoded), 1)
        with tempfile.TemporaryDirectory() as directory:
            candidate = Path(directory).resolve() / Path(path).name

            def drift(data):
                candidate.write_bytes(data)
                return gate["check_table"](candidate, header, rows)

            self.assertEqual(drift(original), [])
            self.assertEqual(drift(original.replace(encoded, b"")), [f"unmapped {candidate} (1): {sample[0]}"])
            self.assertEqual(drift(original + ("\t".join(extra) + "\n").encode()), [f"obsolete {candidate} (1): {extra[0]}"])
            for index, field in enumerate(("label", "version", "coverage", "trigger"), 1):
                with self.subTest(field=field):
                    changed = (*sample[:index], sample[index] + "_stale", *sample[index + 1:])
                    actual = original.replace(encoded, ("\t".join(changed) + "\n").encode())
                    self.assertEqual(drift(actual), [f"stale mapping: {candidate}#{sample[0]}: {field}"])
            lines = original.splitlines(keepends=True)
            out_of_order = b"".join([lines[0], lines[2], lines[1], *lines[3:]])
            self.assertEqual(drift(out_of_order), [f"unsorted mapping: {candidate}"])
            for name, data, cause in (("duplicate", original + encoded, "repeated key"), ("empty", lines[0], "empty mapping"),
                                      ("field", original.replace(encoded, b"bad\n"), "invalid row"),
                                      ("header", original.replace(b"coverage", b"status", 1), "invalid header"),
                                      ("crlf", original.replace(b"\n", b"\r\n"), "invalid header"),
                                      ("partial", original[:-1], "invalid header")):
                with self.subTest(name=name), self.assertRaisesRegex(ValueError, cause):
                    drift(data)
            self.assertEqual(drift(original), [])

    def test_runtime_consumer_cannot_load_the_full_table_or_change_family_and_field_semantics(self):
        source = gate["CORE"] + "feature_value.rs"
        registry = "static FEATURES:"
        self.assertIn("check_runtime_registry", gate.keys() & {"check_runtime_registry"})
        evidence = gate["read"]("apps/core/tests/feature_evidence.rs")
        self.assertIn('include_str!("../../../specs/feature-inventory-runtime.tsv")', evidence)
        self.assertNotIn('include_str!("../../../specs/feature-inventory.tsv")', evidence)
        self.check_source_changes([
            (source, "const INVENTORY:", "feature-inventory-runtime.tsv", "feature-inventory.tsv"),
            (source, "const INVENTORY:", "feature-inventory-runtime.tsv", "feature-inventory-sources.tsv"),
            (source, registry, "INVENTORY", "OTHER"),
            (source, registry, ".skip(1)", ".skip(2)"),
            (source, registry, "id.split_once('.')?.0", "id.split_once('.')?.1"),
            (source, registry, "if !matches!(", "if matches!("),
            (source, registry, '"action"', '"action" | "web"'),
            (source, registry, '"goal"', '"service"'),
            (source, registry, '"learning"', '"legacy"'),
            (source, registry, "label: fields.next()?", 'label: "replacement"'),
            (source, registry, "fields.next()?.parse().ok()?", "1"),
            (source, registry, "coverage: fields.next()?", 'coverage: "instrumented"'),
            (source, registry, "trigger: fields.next()?", "trigger: id"),
            (source, registry, ".collect()", ".take(1).collect()"),
        ], {source: gate["production"](gate["read"](source))}, lambda sources: gate["check_runtime_registry"](sources[source]))

    def test_unmapped_addition_is_rejected_in_every_family(self):
        ids = set(self.inventory.features)
        for family in {key.partition(".")[0] for key in ids}:
            key = min(item for item in ids if item.startswith(family + "."))
            with self.subTest(key=key):
                self.assertEqual(gate["compare"](ids, ids - {key}, "capability"),
                                 [f"unmapped capability (1): {key}"])

    def test_obsolete_live_label_is_rejected(self):
        path, header, mapped = self.tables["metrics"]
        for row in mapped:
            if row[1] != "live":
                continue
            with self.subTest(label=row[0]):
                errors = gate["check_table"](path, header, [other for other in mapped if other != row])
                self.assertEqual(errors, [f"obsolete {path} (1): {row[0]}"])

    def test_lost_producer_is_not_excused_by_a_label_or_projection(self):
        labels = gate["metric_labels"]()
        producers = {row[0]: row[3] for row in self.tables["metrics"][2] if row[3] != "-"}
        self.assertEqual(gate["check_emitters"](labels, producers), [])
        for label in producers:
            with self.subTest(label=label):
                remaining = {key: owner for key, owner in producers.items() if key != label}
                self.assertEqual(gate["check_emitters"](labels, remaining),
                                 [f"missing production emitter: {label}"])

    def test_empty_summary_or_consumer_is_rejected(self):
        evidence = [self.query, self.report, self.monitor]
        self.assertEqual(gate["check_history"](*evidence), [])
        for index, name in enumerate(("summary query", "summary rows", "monitoring.get")):
            with self.subTest(missing=name):
                remaining = evidence.copy()
                remaining[index] = ""
                errors = gate["check_history"](*remaining)
                self.assertTrue(any(name in error for error in errors), errors)

    def test_zero_row_ingest_setup_is_not_a_summary_query(self):
        setup = gate["read"](self.history).split("CREATE TEMP TABLE operations_ingest AS ", 1)[1].split(";", 1)[0]
        self.assertIn("LIMIT 0", setup)
        self.assertIn("empty or disconnected projection: operational summary query",
                      gate["check_history"](setup, self.report, self.monitor))

    def test_remote_alias_is_not_a_retired_operation(self):
        aliases = {row[0]: row[2:] for row in self.tables["latency"][2]}
        self.assertEqual(aliases["session.message.delete"], ("request-eligible", "v5.session.delete_message"))
        self.assertNotIn("v5.session.message.delete", self.inventory.features)
        self.assertIn("session.message.delete", self.inventory.features["v5.session.delete_message"].aliases)

    def test_registered_nonliteral_selectors_have_ids(self):
        for key in ("tui.setting.character_labels", "tui.setting.permissions", "tui.setting.reset_office",
                    "desktop.palette.go_usage", "desktop.palette.session_archive", "web.binding.atelier_timeline",
                    "route.claude_agent", "route.ai_sdk", "setting_value.harness.mode.parallel"):
            with self.subTest(key=key):
                self.assertTrue(key in self.inventory.features, key)

    def test_tool_latency_is_not_discovery_time(self):
        time = next(row for row in self.tables["metrics"][2] if row[0] == "tool_micros")
        self.assertEqual(time[4], "tools.execution")
        self.assertIn("ToolMeasurement", time[3])
        self.assertEqual(self.inventory.features["tools.execution"].contract, "tool")

    def test_each_instrumented_capability_has_a_distinct_evidence_selector(self):
        sources = self.tables["sources"]
        self.assertIn("evidence", sources[1].split("\t"))
        index = sources[1].split("\t").index("evidence")
        selectors = [row[index] for row in sources[2] if self.inventory.features[row[0]].coverage == "instrumented"]
        self.assertTrue(selectors)
        self.assertNotIn("-", selectors)
        self.assertEqual(len(selectors), len(set(selectors)))

    def test_report_order_and_selectable_fields_follow_the_current_encoder(self):
        for key in ("usage.report_order.asc", "usage.report_order.desc", "usage.report_input.model_id",
                    "usage.report_input.time_zone", "usage.report_input.selected_effort"):
            with self.subTest(key=key):
                self.assertTrue(key in self.inventory.features, key)

    def test_retired_metric_is_not_eligible_for_a_live_emitter(self):
        labels = gate["metric_labels"]()
        rows = self.tables["metrics"][2]
        owners = {row[0]: row[3] for row in rows if row[1] == "live"}
        for row in rows:
            if row[1] == "legacy":
                with self.subTest(label=row[0]):
                    self.assertEqual(row[3:], ("-", "-"))
                    self.assertNotIn(row[0], owners)
                    self.assertIn(row[0], labels.values())
                    self.assertIn(row[0], gate["LEGACY"])

    def test_production_scan_rejects_tests_and_comments_as_emitters(self):
        body = gate["read"]("apps/store/src/analytics/operations/tests.rs")
        self.assertIn("Metric::HarnessEvaluation", body)
        self.assertNotIn("Metric::HarnessEvaluation", gate["production"](body))
        sources = set(gate["source_files"]("apps", "*/src/**/*.rs"))
        self.assertNotIn("apps/store/src/analytics/operations/tests.rs", sources)
        self.assertIn(gate["HISTORY"], sources)

    def test_every_service_has_a_registered_receipt_or_an_explicit_gap(self):
        required = {"provider", "compaction", "prediction", "decision", "recall", "harness",
                    "harness-reflect", "harness-probe", "harness-propose", "harness-compose", "harness-trial"}
        services = [item for key, item in self.inventory.features.items() if key.startswith("service.")]
        self.assertTrue(required <= {item.trigger for item in services})
        for item in services:
            with self.subTest(trigger=item.trigger):
                self.assertEqual(item.evidence != "-", item.coverage == "instrumented")

    def test_rpc_routes_exclude_health_monitoring_and_relay_notices(self):
        wire = gate["wire_operations"]()
        for name, operation in wire.items():
            with self.subTest(operation=name):
                row = self.inventory.features["v5." + gate["snake"](name)]
                if name in {"health.get", "monitoring.get"} or name.startswith("notice."):
                    self.assertEqual((row.coverage, row.evidence), ("uninstrumented", "-"))
                    continue
                self.assertIn("rpc_write_micros" if operation.mutation == "MUTATION" else "rpc_read_micros", row.evidence)
                self.assertEqual("local:" + name in row.evidence, "LOCAL_CLIENT" in operation.roles)
                self.assertEqual("remote:" + name in row.evidence, "REMOTE_CLIENT" in operation.roles)

    def test_rpc_decode_keeps_remote_on_the_odd_pages(self):
        source = gate["production"](gate["read"](gate["OPERATIONS"]))
        selector = "remote: !(index / Self::PAGE).is_multiple_of(2)"
        self.assertIn(selector, gate["block"](gate["OPERATIONS"], "impl Rpc {", "\n}"))
        self.assertEqual(gate["check_rpc_decode"](source), [])
        for expression in ("!", " / Self::PAGE", ".is_multiple_of(2)"):
            with self.subTest(removed=expression):
                changed = source.replace(selector, selector.replace(expression, ""), 1)
                self.assertTrue(gate["check_rpc_decode"](changed))

    def test_declared_helper_source_is_not_proof_of_execution(self):
        names = gate["literals"](gate["block"]("apps/runtime/src/usage_accounting.rs", "const SOURCES:"))
        for source in ("harness-probe", "harness-propose", "harness-compose"):
            self.assertIn(source, names)
            item = self.inventory.features["service." + gate["snake"](source)]
            if item.owner == "apps/runtime/src/usage_accounting.rs#helpers":
                self.assertEqual((item.coverage, item.evidence), ("unknown", "-"))
        self.assertIn("source=harness-reflect", self.inventory.features["service.harness_reflect"].evidence)

    def test_retired_label_cannot_be_added_to_the_live_set(self):
        labels = gate["metric_labels"]()
        rows = self.tables["metrics"][2]
        declared = {row[0]: row[3] for row in rows}
        errors = gate["check_emitters"](labels, declared)
        self.assertEqual(set(errors), {"obsolete label emitted: " + name for name in gate["LEGACY"]})

    def test_published_summary_cannot_lose_its_rows(self):
        self.assertIn("rows,", self.report)
        errors = gate["check_history"](self.query, self.report.replace("rows,", ""), self.monitor)
        self.assertIn("empty or disconnected projection: prepared operational report", errors)

    def test_losing_one_rpc_emitter_site_is_detected_even_with_a_valid_metric(self):
        path, header, expected = self.tables["metrics"]
        targets = [row for row in expected if row[0] == "cancel_latency_micros"]
        self.assertEqual(len(targets), 1)
        row = targets[0]
        sites = row[3].split(";")
        self.assertGreaterEqual(len(sites), 2)
        remaining = [r if r != row else (*r[:3], ";".join(sites[1:]), r[4]) for r in expected]
        self.assertEqual(gate["check_table"](path, header, remaining), [f"stale mapping: {path}#{row[0]}: producer"])

    def test_repeated_method_names_resolve_to_the_emitting_type(self):
        rows = {row[0]: row[3] for row in self.tables["metrics"][2]}
        for name, owner in (("recall_context_tokens", "Context::record"), ("recall_opportunity", "Opportunity::record"),
                            ("recall_work", "Work::record"), ("tool_micros", "ToolMeasurement::drop"),
                            ("store_observer_lag_micros", "Inbox::run"), ("store_dispatch_micros", "WriteState::publish"),
                            ("event_subscriber_overflow", "Feed::gap"), ("moq_credit_exhausted", "Delivery::reserve"),
                            ("blocking_queue_wait_micros", "BlockingPool::work")):
            with self.subTest(name=name):
                self.assertIn("#" + owner, rows[name])

    def test_only_shipped_window_and_dialog_owners_are_considered(self):
        meeting = gate["read"]("apps/desktop/src/gpui_host/meeting.rs")
        self.assertIn("fn verify_stopped_recap_sync(", meeting)
        self.assertNotIn("fn verify_stopped_recap_sync(", gate["production"](meeting))
        self.assertIn("fn launch_meeting(", gate["production"](meeting))

    def test_every_location_has_a_source_locator(self):
        for key, item in self.inventory.features.items():
            for site in item.owner.replace(" → ", ";").split(";"):
                with self.subTest(key=key, site=site):
                    self.assertTrue(site.partition("#")[2])
                    self.assertTrue((gate["ROOT"] / site.partition("#")[0]).is_file())

    def test_dynamic_controls_do_not_disappear_or_include_instance_data(self):
        expected = {
            "desktop.dialog.expanded_viewer": "Expanded viewer",
            "desktop.dialog.artifact_viewer": "Artifact viewer",
            "desktop.dialog.voice_conversation": "Voice conversation",
            "desktop.session.draft": "Edit prompt draft",
            "web.dialog.session_controls": "Composer controls",
            "web.dialog.delete_session": "Delete Session",
            "web.dialog.command_palette": "Command palette",
            "web.dialog.review_all_screens": "Review all screens",
            "web.dialog.image_preview": "Image preview",
            "web.dialog.choose_profile": "Choose profile",
            "web.setting.agent_settings_rows.project_memory": "Project memory",
            "web.setting.workspace_settings.permissions": "Permissions",
            "web.setting.integration_switches.mcp_servers": "MCP servers",
            "web.setting.office_settings.speech_bubbles": "Speech bubbles",
            "web.setting.notification_settings.quota_pace": "Quota pace",
        }
        for key, trigger in expected.items():
            with self.subTest(key=key):
                self.assertIn(key, self.inventory.features.keys() & expected.keys())
                self.assertEqual(self.inventory.features[key].trigger, trigger)
        for key, item in self.inventory.features.items():
            if key.startswith(("desktop.", "web.")):
                self.assertNotIn("${", item.trigger)
                self.assertNotIn("props.", item.trigger)

    def test_command_palette_page_and_shortcut_keep_separate_activation_paths(self):
        page = self.inventory.features["web.screen.screen_69"]
        dialog = self.inventory.features["web.dialog.command_palette"]
        self.assertEqual((page.trigger, page.aliases), ("Screen 69", "#screen/69"))
        self.assertEqual((dialog.trigger, dialog.aliases), ("Command palette", "-"))
        for row in (page, dialog):
            self.assertEqual((row.clients, row.coverage, row.evidence), ("Web,mobile", "uninstrumented", "-"))
            for symbol in ("CommandPalette", "WorkspacePalette", "Palette", "PaletteBody"):
                self.assertIn(gate["WEB"] + "command-palette.tsx#" + symbol, row.owner.replace(" → ", ";").split(";"))
        for symbol in ("screen-index-model.ts#69", "shell.tsx#WideWorkspace", "phone/navigation.ts#routeFrom",
                       "phone/navigation.ts#createPhoneNavigation", "phone/workspace.tsx#PhoneWorkspace"):
            self.assertIn(symbol, page.owner)
        self.assertNotIn("#Finder", page.owner)
        self.assertNotIn("#routeFrom", dialog.owner)

    def test_recall_page_view_context_keeps_its_action_not_a_retired_event(self):
        key = "desktop.session_tools.view_context"
        self.assertIn(key, self.inventory.features.keys() & {key})
        action = self.inventory.features[key]
        self.assertEqual((action.trigger, action.clients, action.coverage, action.evidence), ("ViewContext", "Desktop", "uninstrumented", "-"))
        self.assertIn("View context", action.aliases.split("; "))
        self.assertNotIn("Event::ViewContext", action.owner)
        self.assertNotIn("#handle_tool", action.owner)
        for source in ("session_tools.rs#Desktop::tool_page", "gpui_host.rs#Desktop::handle", "screen_index.rs#Desktop::open_screen_destination",
                       "screen_index.rs#Desktop::route_screen", "screen_index.rs#companion_action_for_screen",
                       "companion.rs#Desktop::apply_companion_open", "companion.rs#apply_context_screen"):
            self.assertIn(source, action.owner)
        self.assertEqual(self.inventory.features["desktop.screen.screen_14"].label, "Desktop 14 · Context window")
        self.assertIn("#handle_tool", self.inventory.features["desktop.session_tools.toggle_recall_withheld"].owner)

    def test_recall_context_button_must_reach_the_correct_screen_without_losing_a_draft(self):
        host = gate["DESKTOP"] + "gpui_host"
        tools, index, panel = (host + "/" + file + ".rs" for file in ("session_tools", "screen_index", "companion"))
        self.assertIn("check_context_screen_sources", gate.keys() & {"check_context_screen_sources"})
        self.check_source_changes([
            (tools, "fn screen(self)", 'Self::Recall => Some((80, "Cue & Recall"))', 'Self::Recall => None'),
            (tools, "fn open_session_screen(", "80 => Tab::Recall", "80 => Tab::PromptMap"),
            (tools, "fn tools_panel(", "return self.tool_page(editor, screen, title, content, buttons, narrow);", "return content;"),
            (tools, "fn tool_page(", ".when(screen == 80,", ".when(screen == 79,"),
            (tools, "fn tool_page(", '"recall-view-context"', '"unrelated"'),
            (tools, "fn tool_page(", '"View context"', '"Context settings"'),
            (tools, "fn tool_page(", "Action::OpenScreen(14)", "Action::OpenScreen(55)"),
            (host + ".rs", "let navigates =", "Action::OpenScreen(_)", "Action::Changed(_)"),
            (host + ".rs", "let navigates =", "!self.leave_tool_page(window, cx)", "false"),
            (tools, "fn leave_tool_page(", "editor.pending_edit.is_some()", "false"),
            (tools, "fn leave_tool_page(", "return false;", "return true;"),
            (host + ".rs", "Action::OpenScreen(id) =>", "self.open_screen_destination(id, window, cx);", ""),
            (index, "fn open_screen_destination(", "self.route_screen(id, Origin::Jump, window, cx);", "self.route_screen(55, Origin::Jump, window, cx);"),
            (index, "fn route_screen(", "companion_action_for_screen(id)", "companion_action_for_screen(15)"),
            (index, "if let Some(action) = companion_action_for_screen(id)", "self.handle_companion(action, window, cx);", ""),
            (index, "fn companion_action_for_screen(", "14 | 15 | 40 | 41", "15 | 40 | 41"),
            (panel, "fn is_deferred_open(", "Action::OpenContextScreen(_)", "Action::Context"),
            (panel, "fn handle_companion(", "self.apply_companion_open(action, window, cx);", ""),
            (panel, "fn apply_companion_open(", "Action::Tab(Tab::Context)", "Action::Tab(Tab::Changes)"),
            (panel, "fn apply_companion_open(", "self.companion.state.show(Tab::Context)", "self.companion.state.show(Tab::Changes)"),
            (panel, "fn apply_context_screen(", "14 =>", "55 =>"),
        ], {path: gate["production"](gate["read"](path)) for path in (host + ".rs", tools, index, panel)}, gate["check_context_screen_sources"])

    def test_palette_registration_and_both_screen_hosts_must_reach_live_actions(self):
        shell, palette, model = (gate["WEB"] + file for file in ("shell.tsx", "command-palette.tsx", "screen-index-model.ts"))
        workspace, nav, screens, contract = (gate["PHONE"] + file for file in ("workspace.tsx", "navigation.ts", "screen-index.tsx", "contract.ts"))
        self.assertIn("check_palette_sources", gate.keys() & {"check_palette_sources"})
        self.check_source_changes([
            (shell, "function RemoteShell(", "<WorkspacePalette>", "<>"),
            (shell, "function suiteOverlaySpec(", "if (screen === 69)", "if (screen === 68)"),
            (shell, "const routeScreenTarget =", "setSuiteOverlay(suiteTarget.screen)", "setSuiteOverlay(undefined)"),
            (shell, "function WideWorkspace(", "suiteOverlay() === 69 ? paletteHost() : undefined", "undefined"),
            (shell, "spec().screen === 69", "ref={setPaletteHost}", ""),
            (model, "const SCREEN_GROUPS", '{ number: 69, name: "Command palette" }', '{ number: 69, name: "Search" }'),
            (model, "function parseScreenHash(", "isValidScreenNumber(value) ? value : undefined", "undefined"),
            (nav, "const screenDestinations:", '"commands"', '"search"'),
            (nav, "const screenDestinations:", '"repair", "commands"', '"commands", "commands"'),
            (nav, "const routeFrom =", "screenDestinations[number - 1]", "screenDestinations[number]"),
            (nav, "const screen = (number: number)", "screenDestinations[number - 1]", "screenDestinations[number]"),
            (nav, "const screen = (number: number)", "return go(id,", 'return go("search",'),
            (nav, "function entryFor(", "routeFrom(url.hash)", 'routeFrom("")'),
            (screens, "function PhoneScreenIndex(", "nav.screen(number)", "nav.screen(1)"),
            (contract, "function phoneDestination(", 'return "search"', 'return "commands"'),
            (contract, "function phoneDestination(", 'return destinations.find', 'if (hash === "#phone/commands") return "commands"\n  return destinations.find'),
            (workspace, "const view = (current: PhonePage)", 'if (id === "commands")', 'if (id === "search")'),
            (workspace, "const view = (current: PhonePage)", 'ref={setPaletteHost}', ''),
            (workspace, "const view = (current: PhonePage)", 'current => view(current)', 'current => null'),
            (workspace, "function PhoneWorkspace(", 'nav.page().id === "commands" ? paletteHost() : undefined', 'undefined'),
            (palette, "function CommandPalette(", "register(props)", "register(other)"),
            (palette, "function WorkspacePalette(", "setBinding(active)", "setBinding(undefined)"),
            (palette, "function WorkspacePalette(", "current === active ? undefined : current", "undefined"),
            (palette, "function WorkspacePalette(", "<Palette {...current()} />", "null"),
            (palette, "function Palette(", "paletteActions(context())", "[]"),
            (palette, "function Palette(", "openPalette(undefined, false)", "openPalette(undefined, true)"),
            (palette, "function Palette(", "openedScope !== actionScope() : !props.pageHost", "false : false"),
            (palette, "function Palette(", "!actions().includes(action)", "false"),
            (palette, "function Palette(", "<Portal mount={host}>", "<Portal>"),
            (palette, "function Palette(", "catalog page", "page"),
            (palette, "function Palette(", 'label="Command palette"', 'label="Other"'),
            (palette, "function Palette(", "overlayPage={!!props.pageHost}", "overlayPage={false}"),
            (palette, "function PaletteBody(", "props.onRun(action)", ""),
            (palette, "function PaletteBody(", "props.onRun(current)", ""),
        ], {path: gate["production"](gate["read"](path)) for path in (shell, palette, model, workspace, nav, screens, contract)}, gate["check_palette_sources"])

    def test_help_paths_are_distinct_from_the_operator_action(self):
        cli = {item.trigger: item for key, item in self.inventory.features.items() if key.startswith("cli.")}
        for command in ("api", "service", "config", "decision", "decision watch", "remote", "remote enroll"):
            with self.subTest(command=command):
                trigger = f"ycoding {command} --help"
                self.assertIn(trigger, cli.keys() & {trigger})
                self.assertIn(f"ycoding {command} -h", cli[trigger].aliases)
        self.assertNotIn("ycoding service compact --help", cli)

    def test_usage_controls_and_stored_display_fields_have_a_surface_owner(self):
        for key in ("desktop.preference.diff.wrap", "desktop.preference.text_size", "desktop.usage_control.confirm_clear",
                    "desktop.usage_metric.requests", "tui.usage_filter.selected_effort", "tui.usage_group.provider_model",
                    "web.usage_group.prompt", "web.usage_range.custom", "web.control.timeline_history.inspect_event"):
            with self.subTest(key=key):
                self.assertTrue(key in self.inventory.features, key)

    def test_family_trigger_lookup_only_identifies_native_or_fully_scoped_rows(self):
        by_prefix = set()
        for key, item in self.inventory.features.items():
            prefix = key.rpartition(".")[0]
            pair = (prefix, item.trigger)
            with self.subTest(key=key):
                self.assertFalse(pair in by_prefix, pair)
                by_prefix.add(pair)

    def test_service_owners_disambiguate_multiple_implementations(self):
        for key, methods in {
            "service.decision": ["DecisionEngine::evaluate"],
            "memory.fit": ["fit_context"],
            "learning.detect": ["scoped_trigger", "finish_harness_run"],
            "media.transcribe": ["HuggingFaceProvider::transcribe", "LiveTranscriptionProvider::transcribe"],
            "media.microphone": ["Conversation::start"],
            "runtime.gap": ["Feed::gap"],
            "platform.process": ["Control::reap_group"],
            "transport.credit": ["Delivery::reserve"],
            "transport.renewal": ["Device::renew"],
        }.items():
            with self.subTest(key=key):
                owners = {site.partition("#")[2] for site in self.inventory.features[key].owner.split(";")}
                self.assertTrue(set(methods) <= owners, (methods, owners))

    def test_native_actions_and_extension_endpoints_have_individual_rows(self):
        for key in ("desktop.meeting.toggle_bookmark", "desktop.voice.interrupt", "desktop.voice_lab.allow_cloud",
                    "desktop.live_control.stop_step", "desktop.invitation.decline", "desktop.interaction.open_chrome",
                    "tui.meeting.ask", "tui.meeting.pause", "tui.tool_action.edit_goal", "tui.interaction.steer",
                    "chrome.interaction.status", "chrome.request.cancel_run", "chrome.request.present",
                    "chrome.browser_request.history", "meeting.control.retry_audio.click", "meeting.control.capture_form.submit",
                    "action.interaction.overlay.freehand", "action.interaction.mode.owned", "action.interaction.run.code",
                    "meeting.transcription.google", "meeting.transcription.openai", "meeting.transcription.huggingface",
                    "web.invitation.accept", "web.prompt_mode.queue", "web.completion.resource", "tui.completion.mention",
                    "desktop.completion.skill"):
            with self.subTest(key=key):
                self.assertTrue(key in self.inventory.features, key)
        self.assertNotIn("tool.browser", self.inventory.features.keys() & {"tool.browser", "tool.computer"})
        self.assertNotIn("tool.computer", self.inventory.features.keys() & {"tool.browser", "tool.computer"})

    def test_aggregate_diagnostics_identify_related_unknown_features_without_claiming_coverage(self):
        grouped = {}
        for metric, state, _, _, feature in self.tables["metrics"][2]:
            if state == "live":
                grouped.setdefault(feature, set()).add(metric)
        for key, names in grouped.items():
            with self.subTest(key=key):
                row = next(row for row in self.tables["sources"][2] if row[0] == key)
                self.assertIn("diagnostics", self.tables["sources"][1].split("\t"))
                self.assertEqual(set(row[-1].split(";")), names)
        self.assertEqual(self.inventory.features["runtime.resources"].coverage, "unknown")
        self.assertEqual(self.inventory.features["runtime.resources"].evidence, "-")

    def test_work_completion_receipt_is_not_a_verified_outcome(self):
        for key in ("run.completion", "learning.lifecycle", "learning.exclusion", "learning.comparison", "learning.checkpoint"):
            self.assertTrue(key in self.inventory.features, key)
        receipt = self.inventory.features["run.completion"]
        self.assertIn("session.work.completed", receipt.trigger)
        self.assertIn("not independent verification", receipt.applicability)
        self.assertIn("session/completion.rs#complete", receipt.owner)

    def test_launch_inputs_are_names_not_values_and_aliases_share_one_owner(self):
        settings = {item.trigger: item for key, item in self.inventory.features.items() if key.startswith("environment.")}
        for name in ("XDG_DATA_HOME", "YCODING_CONFIG_CONTENT", "YCODING_MODELS_URL", "YCODING_DISABLE_MODELS_FETCH",
                     "YCODING_DISABLE_AUTOUPDATE", "YCODING_SEND_WITNESS", "YCODING_WEBSEARCH_PROVIDER", "NO_COLOR"):
            with self.subTest(name=name):
                self.assertIn(name, settings.keys() & {name})
                self.assertEqual(settings[name].contract, "setting")
        for name, alias in (("YCODING_PASSWORD", "YCODING_SERVER_PASSWORD"),
                            ("YCODING_CONFIG_PROJECT_DISABLE", "YCODING_DISABLE_PROJECT_CONFIG"),
                            ("YCODING_ENABLE_EXA", "YCODING_EXPERIMENTAL_EXA")):
            with self.subTest(name=name):
                self.assertIn(name, settings.keys() & {name})
                self.assertIn(alias, settings[name].aliases)
                self.assertNotIn(alias, settings)
        self.assertFalse({"YCODING_TERMINAL", "YCODING_TEST_HOME", "YCODING_SIMULATE"} & settings.keys())
        for name, item in settings.items():
            self.assertRegex(name, r"^[A-Z][A-Z0-9_]+$")
            self.assertEqual(item.evidence, "-")

    def test_other_processes_are_not_public_runtime_subcommands(self):
        for key in ("cli.native_executor", "cli.native_executor.option.workspace", "cli.native_executor.option.listen",
                    "cli.runtime.config.option.help", "runtime.service_config.hostname", "runtime.service_config.port",
                    "runtime.service_config.password", "runtime.bridge.provider_mcp", "runtime.bridge.resources",
                    "runtime.bridge.keep_awake_guard", "runtime.resource.memory.search", "runtime.resource.skill",
                    "chrome.native.service.address", "chrome.native.profile.connect"):
            with self.subTest(key=key):
                self.assertTrue(key in self.inventory.features, key)
        self.assertFalse(any("--ycoding-internal" in item.trigger for key, item in self.inventory.features.items()
                             if key.startswith("cli.")))

    def test_installation_and_recovery_are_distinct_from_checking_for_an_update(self):
        for name in ("check", "cli_only", "replace_bun", "repair_chrome_host", "cleanup_rollback", "defer_rollback_cleanup"):
            key = "installer.option." + name
            with self.subTest(action=name):
                self.assertTrue(key in self.inventory.features, key)
                item = self.inventory.features[key]
                self.assertEqual(item.trigger, "--" + name.replace("_", "-"))
                self.assertIn("script/install.sh#", item.owner)
                self.assertNotEqual(item.coverage, "instrumented")
        for key, expected in (("installer.resume", "interrupted_native_install"), ("installer.verify", "fetch_verified"),
                              ("installer.rollback", "cleanup"), ("installer.receipt", "transaction_move"),
                              ("desktop.update.finish", "finish_install"), ("desktop.update.cleanup", "cleanup_rollback")):
            with self.subTest(feature=key):
                self.assertTrue(key in self.inventory.features, key)
                self.assertIn("#" + expected, self.inventory.features[key].owner)
        self.assertFalse(any("--cleanup-rollback" in item.trigger for key, item in self.inventory.features.items()
                             if key.startswith("cli.")))

    def test_provider_and_install_selectors_do_not_include_generated_or_test_values(self):
        names = {item.trigger: item for key, item in self.inventory.features.items() if key.startswith("environment.")}
        self.assertFalse(any(name.startswith("YCODING_ANTIGRAVITY_") for name in names))
        self.assertIn("YCODING_DESKTOP_APP", names.keys() & {"YCODING_DESKTOP_APP"})
        self.assertFalse({"YCODING_VOICE_TEST_PEER", "YCODING_FRONTEND_ARGUMENTS", "YCODING_PROVIDER_MCP_CAPABILITY",
                          "YCODING_RESTORE_LOW_LIMIT", "YCODING_ROLLED_BACK"} & names.keys())

    def test_terminal_journeys_have_both_an_offered_action_and_a_dispatch(self):
        for key, owner in (("tui.conversation.copy_table", "#chat_action"), ("tui.conversation.edit_recovery", "#chat_action"),
                           ("tui.work.restore", "#work_intent"), ("tui.insights.refresh_skills", "#insight_action"),
                           ("tui.transfer.save", "#transfer_action"), ("tui.atelier.remove_session", "#perform_intent"),
                           ("tui.composer.recover", "#perform"), ("tui.dot_thread.respond_answers", "#perform"),
                           ("tui.projects.attach", "#execute"), ("tui.workspaces.force_delete_copy", "#write"),
                           ("tui.operations.tail", "#respond"), ("tui.services.monitoring", "#perform"),
                           ("tui.authorize.cancel", "#perform"), ("tui.connect.authorize", "#perform"),
                           ("tui.swarm.stop", "#key"), ("tui.transfer_format.structured", "#title"),
                           ("tui.operation.steer", "#call"), ("tui.usage_sort.cache_write", "#wire")):
            with self.subTest(key=key):
                self.assertTrue(key in self.inventory.features, key)
                row = self.inventory.features[key]
                self.assertIn(owner, row.owner)
                self.assertIn(" → ", row.owner)
                self.assertEqual((row.clients, row.coverage), ("TUI", "uninstrumented"))

    def test_native_operator_controls_and_artifacts_are_not_just_destination_pages(self):
        for key, owner in (("account.cancel_sign_in", "#account_action"), ("board.inspect", "#board_action"),
                           ("companion.submit_review_text", "#handle_companion"), ("evidence.compare_picks", "#evidence_action"),
                           ("files.commit_revert", "#files_action"), ("console.open_integrations", "#management_action"),
                           ("reading.through", "#reading_action"), ("screen_index.start_guide", "#screen_index_action"),
                           ("office.retry_save", "#apply_action"), ("session_tools.toggle_recall_withheld", "#handle_tool"),
                           ("services.add_mcp", "#handle_service_form"), ("artifact.load_more", "#handle_artifact_command"),
                           ("artifact.play", "#handle"), ("artifact.save_original", "#handle_artifact_command"),
                           ("usage_dock.toggle_quota_provider", "#handle_companion"), ("clipboard.mcp_copy_html", "#clipboard_button")):
            name = "desktop." + key
            with self.subTest(key=name):
                self.assertTrue(name in self.inventory.features, name)
                row = self.inventory.features[name]
                self.assertIn(owner, row.owner)
                self.assertEqual((row.clients, row.coverage), ("Desktop", "uninstrumented"))
        self.assertFalse({"desktop.account.arrived", "desktop.companion.goal_ready", "desktop.session_tools.changed",
                          "desktop.files.set_copy_status", "desktop.gallery.delete"} & self.inventory.features.keys())

    def test_nested_choices_are_not_merged_into_the_parent_action(self):
        for key, selector in (("desktop.credential.rename", "CredentialAction::Rename"), ("desktop.mcp.disconnect", "McpAction::Disconnect"),
                              ("desktop.attempt.cancel", "AttemptAction::Cancel"), ("tui.meeting_view.join", "Intent::Join"),
                              ("tui.usage_request.guidance", "Request::Guidance"), ("tui.swarm_filter.project", "Filter::Project"),
                              ("tui.system.telemetry", "Op::Telemetry"), ("tui.files.attachment", "Op::Attachment")):
            with self.subTest(key=key):
                self.assertTrue(key in self.inventory.features, key)
                self.assertIn(selector, self.inventory.features[key].owner)
        self.assertEqual(self.inventory.features["installer.selector.ycoding_progress"].trigger, "YCODING_PROGRESS")
        self.assertIn("YCODING_REPLACE_BUN", self.inventory.features["installer.option.replace_bun"].aliases)

    def test_native_dispatch_ignores_matching_names_in_the_handler_itself(self):
        self.assertIn("action_paths", gate.keys() & {"action_paths"})
        for path, enum, item, handler in (("apps/tui/src/session/destinations/conversation.rs", "Intent", "CopyTable", "chat_action"),
                                          ("apps/desktop/src/gpui_host/account.rs", "Action", "CancelSignIn", "account_action")):
            with self.subTest(trigger=item):
                body = gate["production"](gate["read"](path))
                symbol = enum + "::" + item
                method = gate["production"](gate["block"](path, "fn " + handler + "(", "\n    }"))
                linked = gate["action_paths"](path, enum, {path: body}, {(path, handler): method})
                self.assertIn(symbol, linked[item])
                no_offer = body.replace(method, "").replace(symbol, "") + method
                self.assertNotIn(item, gate["action_paths"](path, enum, {path: no_offer}, {(path, handler): method}))
                self.assertNotIn(item, gate["action_paths"](path, enum, {path: body}, {(path, handler): method.replace(symbol, "")}))

    def test_filtering_existing_hits_does_not_offer_another_finder_action(self):
        atelier, view, session = (gate["TUI"] + name + ".rs" for name in ("atelier", "view", "session"))
        handler = gate["production"](gate["block"](session, 'fn perform_intent(', '\n    }'))
        handlers = {(session, "perform_intent"): handler}
        qualifiers = {atelier: r'\bIntent', view: r'\bIntent'}
        offer = gate["production"](gate["read"](atelier))
        expected = atelier + '#Intent::Finder → ' + session + '#perform_intent'
        self.assertEqual(self.inventory.features["tui.atelier.finder"].owner, expected)
        for predicate in ('hit.intent == atelier::Intent::Finder', 'hit.intent !=\ncrate::atelier::Intent::Finder',
                          'Intent::Finder == hit.intent', 'atelier::Intent::Finder!=hit.intent'):
            with self.subTest(predicate=predicate):
                offers = {view: 'hits.retain(|hit| ' + predicate + ');'}
                self.assertNotIn('Finder', gate['action_paths'](atelier, 'Intent', offers, handlers, qualifiers=qualifiers))
                offers[atelier] = offer
                self.assertEqual(gate['action_paths'](atelier, 'Intent', offers, handlers, qualifiers=qualifiers)['Finder'], expected)
                offers[view] += 'hits.push(Hotspot { row, cols, intent: atelier::Intent::Finder });'
                actual = gate['action_paths'](atelier, 'Intent', offers, handlers, qualifiers=qualifiers)['Finder']
                self.assertIn(view + '#Intent::Finder', actual)
        for predicate in ('matches!(hit.intent, atelier::Intent::Finder)', 'matches!(hit.intent, Intent::Finder if !matches!(other, Intent::Back))'):
            with self.subTest(predicate=predicate):
                offers = {view: 'if ' + predicate + ' { continue; }'}
                self.assertNotIn('Finder', gate['action_paths'](atelier, 'Intent', offers, handlers, qualifiers=qualifiers))
                offers[atelier] = offer
                self.assertEqual(gate['action_paths'](atelier, 'Intent', offers, handlers, qualifiers=qualifiers)['Finder'], expected)

    def test_native_router_entries_keep_real_controls_and_exclude_results_and_examples(self):
        for key in ("desktop.host.remove_image", "desktop.host.search_dot_threads", "desktop.host.dot_thread_answer",
                    "desktop.host.reset_shortcuts", "desktop.host.retry_composer", "tui.detail.advanced", "tui.detail.theme",
                    "tui.detail.confirm", "tui.meeting_request.speak", "tui.interaction_request.read"):
            with self.subTest(feature=key):
                self.assertTrue(key in self.inventory.features, key)
        self.assertFalse({"desktop.host.changed", "desktop.host.gallery", "desktop.host.intent", "desktop.host.input",
                          "desktop.host.companion", "tui.detail.chat", "tui.detail.specimen"} & self.inventory.features.keys())

    def test_ready_recovery_has_distinct_consumers_in_the_trial_journal(self):
        for key, owner in (("prior", "evidence.rs#prior"), ("journal", "budget.rs#Journal::write"),
                           ("lineage", "budget.rs#lineage"), ("revert", "evidence.rs#rollback"),
                           ("canary", "evidence.rs#record"), ("retention", "evidence.rs#retain"),
                           ("holdout", "evidence.rs#qualified"), ("policy", "dispatch.rs#check_configuration")):
            with self.subTest(feature=key):
                name = "refinement." + key
                self.assertTrue(name in self.inventory.features, name)
                self.assertIn(owner, self.inventory.features[name].owner)
        self.assertIn("evidence.rs#prior", self.inventory.features["setting.harness.recall_limit"].owner)
        self.assertIn("#rollback_committed", self.inventory.features["learning.rollback"].owner)
        self.assertNotEqual(self.inventory.features["cli.harness.revert"].trigger, self.inventory.features["cli.harness.rollback"].trigger)

    def test_prior_canaries_and_automatic_reversals_are_retained_evidence_only(self):
        for key in ("refinement.canary", "refinement.auto_revert"):
            row = self.inventory.features[key]
            self.assertEqual((row.coverage, row.clients), ("instrumented", "CLI"))
            self.assertIn("historical", row.applicability.lower())
            self.assertIn("historical", row.evidence.lower())
            self.assertIn("evidence.rs#History::view", row.owner)
            self.assertIn("trials.rs#status", row.owner)
            self.assertNotIn("#canary", row.owner)
        for key, needle in (("setting.harness.enabled", "off by default"), ("setting.harness.mode", "sequential"),
                            ("setting_value.harness.mode.adaptive", "explicit"), ("learning.persist", "candidate"),
                            ("learning.holdout", "already active"), ("learning.replay", "already active"),
                            ("refinement.prior", "proposals"), ("refinement.holdout", "no automatic promotion")):
            with self.subTest(key=key):
                self.assertIn(needle, self.inventory.features[key].applicability.lower())
        self.assertIn("automatic=false", self.inventory.features["refinement.revert"].evidence)
        self.assertIn("harness/resources.rs#rollback_committed", self.inventory.features["learning.rollback"].owner)

    def check_learning_policy_changes(self, sites):
        self.assertIn("check_learning_policy", gate.keys() & {"check_learning_policy"})
        sources = {path: gate["production"](gate["read"](path)) for path in gate["LEARNING_POLICY_PATHS"]}
        self.check_source_changes(sites, sources, gate["check_learning_policy"])

    def test_harness_default_and_trusted_trial_opt_in_are_independent(self):
        config = gate["CORE"] + "session/harness_config.rs"
        self.check_learning_policy_changes([
            (config, "#[derive(Clone, Debug,", "Default,", ""),
            (config, "fn active(", "self.enabled && !self.disabled_mode", "!self.disabled_mode"),
            (config, "fn layer(", ".unwrap_or(resolved.enabled)", ".unwrap_or(true)"),
            (config, "fn layer(", "mode == Mode::Disabled", "false"),
            (config, "fn resolve<", "resolved.unwrap_or_default()", "always_on"),
            (config, "fn trial(", "let mut opted_in = false;", "let mut opted_in = true;"),
            (config, "fn trial(", "mode: Mode::Sequential", "mode: Mode::Adaptive"),
            (config, "fn trial(", "next && (trusted || opted_in)", "next"),
            (config, "fn trial(", "if trusted || next == Mode::Disabled", "if true"),
            (config, "fn trial(", "!enabled || !opted_in || limits.mode == Mode::Disabled", "!enabled"),
            (config, "fn trial(", "Ok(Trial {", "limits.mode = Mode::Adaptive; Ok(Trial {"),
            (gate["RUNTIME"] + "production.rs", "fn compose_started(", ".filter(ycoding_core::session::harness_config::Resolved::active)", ""),
            (gate["CORE"] + "session/recall/lessons.rs", "fn enabled(", "value.is_some_and(|settings| settings.active())", "true"),
        ])

    def test_lesson_evidence_can_accumulate_and_expire_but_never_promote_on_read_or_record(self):
        ledger = gate["CORE"] + "harness/ledger.rs"
        self.check_learning_policy_changes([(ledger, anchor, edge, after) for anchor, edge, after in (
            ("pub enum State {", "#[default]\n    Candidate,\n    Active,", "Candidate,\n    #[default]\n    Active,"),
            ("impl Index {", "entry.state != State::Active", "false"),
            ("fn active(", "self.state == State::Active", "self.state != State::Retired"),
            ("fn active(", "!self.sources.contains(family)", "true"),
            ("fn active(", "now.saturating_sub(self.used_ms) <= IDLE_MS", "true"),
            ("fn record(", "trials.families.contains_key(&source) || trials.evicted(&source)", "false"),
            ("fn record(", "entry.sources.contains(&source)", "false"),
            ("fn record(", "entry.sources.len() < EVIDENCE_LIMIT", "true"),
            ("fn record(", "entry.sources.insert(source.clone());", ""),
            ("fn record(", "entry.seen.saturating_add(1)", "entry.seen"),
            ("fn record(", "entry.used_ms = now;", "entry.used_ms = now; entry.state = State::Active;"),
            ("fn record(", "..Entry::default()", "state: State::Active, ..Entry::default()"),
            ("fn candidates(", "let mut choices =", "self.update(|book, _| {book.lessons[0].state = State::Active; Ok(())})?; let mut choices ="),
            ("fn candidates(", "if !entry.active(&owner, now)", "if false"),
            ("fn select(", "!entry.active(&owner, now)", "false"),
            ("fn replay(", "!entry.active(&owner, now)", "false"),
            ("fn replay(", "revision(entry) != version", "false"),
            ("fn expire(", "> IDLE_MS", ">= IDLE_MS"),
            ("fn expire(", "entry.state = State::Retired;", ""),
            ("fn update<", "expire(&mut book, now);", ""),
            ("fn status(", "candidate: count(State::Candidate)", "candidate: count(State::Active)"),
        )])

    def test_retained_comparisons_never_activate_or_replay_historical_canaries(self):
        evidence = gate["REFINEMENT"] + "evidence.rs"
        dispatch = gate["REFINEMENT"] + "dispatch.rs"
        self.check_learning_policy_changes([
            (evidence, "const PAIRS:", "8;", "1;"),
            (evidence, "fn view(", "canary: None", "canary: self.current.clone()"),
            (evidence, "fn view(", "last_known_good: None", "last_known_good: self.previous()"),
            (evidence, "fn view(", "improvement_established: false", "improvement_established: true"),
            (evidence, "fn view(", "revisions: self.revisions.clone()", "revisions: Vec::new()"),
            (evidence, "fn view(", "reversals: self.reversals.clone()", "reversals: Vec::new()"),
            (evidence, "fn retain(", "row.evidence_revision.as_ref() == Some(&r.id)", "true"),
            (evidence, "fn retain(", "revision.id == event.from", "false"),
            *((evidence, "fn prior(", edge, "false") for edge in (
                "selected.expires_ms <= now()", "selected.canary.is_some()", "selected.graph != task.graph", "selected.snapshot != digest(task.revision())",
                "selected.baseline != baseline()", "revision.held_out == *id", "reverted.guidance == selected.guidance", "reverted.tools == selected.tools",
            )),
            (evidence, "fn prior(", "Disposition::ScopedCanary | Disposition::Regression", "Disposition::Regression"),
            (evidence, "fn prior(", "filter(|_| selected.qualified)", "filter(|_| true)"),
            (evidence, "fn record(", "row.canary_revision.is_some()", "false"),
            (evidence, "fn record(", "if !row.held_out_fresh", "if false"),
            (evidence, "fn record(", "row.decision = Some(disposition);", "row.incumbent_retained = false; row.decision = Some(disposition);"),
            (evidence, "fn record(", "Disposition::Retained", "Disposition::ScopedCanary"),
            (evidence, "fn record(", "canary: None", "canary: Some(id.clone())"),
            (evidence, "fn record(", "self.current = Some(id);", "self.current = Some(id); self.reversals.push(reversal);"),
            (dispatch, "fn execute(", "composition.sort_unstable();", "composition.clone_from(&prior.guidance); composition.sort_unstable();"),
            (dispatch, "fn execute(", "if plan::improves(&composed, &baseline)", "if true"),
            (dispatch, "fn execute(", "let mut holdout =", "row.canary_revision = row.prior_revision.clone(); let mut holdout ="),
            (gate["REFINEMENT"] + "budget.rs", "fn persist(", "row.incumbent_retained = true;", "row.incumbent_retained = false;"),
        ])

    def test_independent_pairs_exact_reversal_and_raw_resource_rollback_are_still_bound(self):
        evidence, budget = (gate["REFINEMENT"] + name + ".rs" for name in ("evidence", "budget"))
        cli = gate["RUNTIME"] + "launch/trials.rs"
        resources = gate["CORE"] + "harness/resources.rs"
        self.check_learning_policy_changes([
            *((evidence, "fn record(", edge, "false") for edge in (
                "row.recovered", "row.cancellation_requested", "row.task_id == row.held_out_id", "row.tokens.is_none()", "row.cost_microusd.is_none()",
                "probe.verified.is_none()", "probe.attempts != 1", "probe.cost_microusd.is_none()", "receipts.insert(id.clone())", "receipts.contains(id)",
                "probes.next().is_some()", "p.supported == Some(true)", "r.model == row.model_key", "r.tools == row.tool_key", "r.graph == row.graph_key",
                "r.snapshot == row.snapshot", "r.guidance == row.guidance", "r.baseline == baseline", "pairs >= PAIRS", "r.expires_ms > now()",
                "event.from == r.id", "supported && qualified(candidate, control)",
            )),
            (evidence, "fn qualified(", "candidate.cost_microusd <= control.cost_microusd", "true"),
            (evidence, "fn qualified(", "old.saturating_mul(95)", "old.saturating_mul(100)"),
            (evidence, "fn record(", "previous.clone().count() + 1", "PAIRS"),
            (evidence, "fn record(", "row.started_ms + DAY", "now() + DAY"),
            (evidence, "fn record(", "expiry.min(r.expires_ms)", "expiry.max(r.expires_ms)"),
            (evidence, "fn record(", "qualified: win", "qualified: true"),
            (evidence, "fn rollback(", "self.current.as_deref() != Some(expected)", "false"),
            (evidence, "fn rollback(", "automatic: false", "automatic: true"),
            (evidence, "fn rollback(", "self.current = Some(to);", ""),
            (budget, "fn rollback(", "history.rollback(expected_revision)?;", ""),
            (budget, "fn rollback(", "state.write(&directory)?;", ""),
            (cli, "fn execute(", "state.previous.as_ref() != Some(&previous)", "false"),
            *((resources, "fn rollback_committed(", before, after) for before, after in (
                ('prepared["repositoryId"] != repository', 'false'), ('prepared["beforeSha256"] != sha256(original)', 'false'),
                ('prepared["afterSha256"] != sha256(installed)', 'false'), ('row["outcome"] == "committed"', 'true'),
                ('before: installed,', 'before: original,'), ('after: original,', 'after: installed,'), ('Some(transaction),', 'None,'),
            )),
        ])

    def test_comparison_controls_follow_their_own_published_report(self):
        for feature, trigger in (("tui.feature_sort.steps", "samples"), ("tui.feature_filter.feature_name", "Feature name"),
                                 ("tui.features.receipt", "Enter"), ("desktop.features.harness", "Harness² only"),
                                 ("desktop.feature_sort.latency", "p95 latency"), ("desktop.feature_filter.day", "Trend day (UTC)"),
                                 ("web.features.harness", "Harness²"), ("web.feature_sort.cost_per_verified", "Cost per verified outcome"),
                                 ("web.control.feature_comparison.filter_features_by_model", "Filter features by Model"),
                                 ("web.dialog.feature_evidence", "Feature evidence")):
            with self.subTest(feature=feature):
                self.assertTrue(feature in self.inventory.features, feature)
                entry = self.inventory.features[feature]
                self.assertEqual(entry.trigger, trigger)
                self.assertEqual(entry.coverage, "uninstrumented")
                self.assertEqual(entry.clients, {"tui": "TUI", "desktop": "Desktop", "web": "Web,mobile"}[feature.split(".")[0]])

    def test_tab_local_diagnostics_are_distinct_from_consent_gated_machine_samples(self):
        samples = {row[0]: row[1:] for row in self.tables["latency"][2]}
        self.assertEqual(samples.get("long-task"), ("1", "Web,mobile", "web.latency.long_task"))
        self.assertNotIn("account.read", samples)
        self.assertNotIn("connection", samples)
        for name in ("account_read", "connection", "create", "request_trace", "clear", "copy", "read", "older"):
            key = "web.latency." + name
            with self.subTest(key=key):
                self.assertTrue(key in self.inventory.features, key)
                if name in {"account_read", "connection", "create", "request_trace"}:
                    self.assertIn("tab only", self.inventory.features[key].applicability)
                    self.assertNotIn("telemetry.list", self.inventory.features[key].evidence)

    def test_voice_catalog_and_native_and_web_actions_cover_actual_options(self):
        for key in ("voice.choice.gemini_live.kore", "voice.choice.openai_realtime.vesper", "voice.persona.coach",
                    "voice.locale.th_th", "voice.cue.felt", "tui.voice.interrupt_playback", "tui.voice.speed_next",
                    "web.voice.choose_voice", "web.voice.interrupt", "web.voice.use_text", "web.voice_lab.preview",
                    "web.voice_lab.output", "web.voice_lab.allow_cloud", "web.interaction.stop_action",
                    "web.interaction.pause", "web.interaction.steer", "web.interaction.draw", "web.interaction.pip"):
            with self.subTest(key=key):
                self.assertTrue(key in self.inventory.features, key)
        self.assertEqual(self.inventory.features["tui.voice.start"].aliases, "Enter")
        self.assertEqual(self.inventory.features["tui.voice.interrupt_playback"].trigger, "i")
        self.assertFalse({"web.interaction.request", "web.interaction.speak"} & self.inventory.features.keys())

    def test_summary_must_keep_public_values_and_window_not_only_projection_scaffolding(self):
        for index, field, section in ((0, "sum(value::HUGEINT)::DOUBLE / count(*)", "summary query"),
                                      (1, "params![self.generation, window_start_ms, now]", "summary rows"),
                                      (1, "row.get(8)?", "summary rows"), (1, "last_observed_at_ms,", "summary rows"),
                                      (2, "mean: finite(row.mean)?", "monitoring.get"),
                                      (2, "p95: row.p95.map(finite).transpose()?", "monitoring.get")):
            with self.subTest(field=field):
                evidence = [self.query, self.report, self.monitor]
                self.assertIn(field, evidence[index])
                evidence[index] = evidence[index].replace(field, "")
                self.assertTrue(any(section in message for message in gate["check_history"](*evidence)), field)

    def test_harness_operator_usage_dispatch_and_actual_trial_evidence_are_distinct(self):
        for action in ("preview", "start", "results", "cancel", "revert", "status", "report", "restore", "rollback"):
            key = "cli.harness." + action
            with self.subTest(key=key):
                self.assertTrue(key in self.inventory.features, key)
                self.assertEqual(self.inventory.features[key].trigger, "ycoding-runtime harness " + action)
        for name in ("trials", "max_cost_microusd", "max_attempts", "steps", "max_concurrency", "max_depth", "max_tokens",
                     "max_latency_ms", "min_signals", "recall_limit", "ceiling.max_items", "ceiling.max_item_bytes"):
            with self.subTest(name=name):
                self.assertIn("session/harness_config.rs#trial", self.inventory.features["setting.harness." + name].owner)
        for service, symbol in (("trial", "#execute"), ("probe", "#probe"), ("propose", "#proposals"), ("compose", "#execute")):
            with self.subTest(service=service):
                row = self.inventory.features["service.harness_" + service]
                self.assertIn("session/refinement/", row.owner)
                self.assertIn(symbol, row.owner)
                if service in {"compose", "propose"}:
                    self.assertNotIn("provider request source=", row.evidence)

    def test_include_lookup_matches_actual_source_owners_not_just_similar_names(self):
        items = self.inventory.features
        for source, key in [("step", "run.step"), ("title", "inference.title"), ("prompt", "inference.prompt"),
                            ("goal", "goal.synthesis"), ("harness-probe", "service.harness_probe")]:
            with self.subTest(source=source):
                self.assertIn("source=" + source, items[key].evidence)
                self.assertEqual(items[key].coverage, "instrumented")
        self.assertNotIn("source=step", items["inference.session"].evidence)
        self.assertIn("session/generate.rs#generate_prepared", items["inference.session"].owner)
        for key in ("run.admission", "team.delegation", "action.session_control.history", "route.ai_sdk",
                    "route.openai_responses", "route.gemini", "analytics.feature_value"):
            with self.subTest(key=key):
                self.assertTrue(key in items, key)
                self.assertIn("usage.dashboard", items[key].evidence)
                self.assertIn(key, items[key].evidence)
        history = items["action.session_control.history"]
        rename = items["action.session_control.rename"]
        self.assertIn("action=history", history.evidence)
        self.assertIn("session_control.rs#settle", history.owner)
        self.assertIn("action=rename", rename.evidence)
        self.assertNotIn("action=history", rename.evidence)
        self.assertNotIn("usage.dashboard", items["action.interaction.run.script"].evidence)

    def test_feature_publication_cannot_lose_rows_sources_or_revision(self):
        self.assertIn("check_feature_projection", gate.keys() & {"check_feature_projection"})
        source = {path: gate["production"](gate["read"](path)) for path in gate["FEATURE_PATHS"]}
        dashboard = gate["CORE"] + "usage_dashboard.rs"
        source[dashboard] = re.sub(r"\n[ \t]+(?=\.)", "", source[dashboard])
        self.assertEqual(gate["check_feature_projection"](self.inventory.features, source), [])
        for path, field in [("feature_value.rs", "rows.extend(self.context.rows(legacy)?)"),
                            ("feature_value.rs", "self.outcomes.append(&mut rows)?"),
                            ("feature_value.rs", "revision: data.revision.clone()"),
                            ("feature_value.rs", "as_of: data.as_of"),
                            ("feature_value.rs", "projection.finish(data)"),
                            ("feature_value.rs", "client.analytics_privacy_current(&privacy)"),
                            ("feature_value.rs", "self.0.store(publications)"),
                            ("feature_value/requests.rs", '"step" => Some("run.step")'),
                            ("feature_value/requests.rs", 'Some("media.voice_costs")'),
                            ("feature_value/requests.rs", "source_feature(&request.source, &request.agent)"),
                            ("feature_value/requests.rs", "source_feature(&cell.dimensions.source, &cell.dimensions.agent)"),
                            ("feature_value/requests.rs", "totals.all.add(request, amount.as_ref())"),
                            ("feature_value/context.rs", "self.harness.record(day, exposure.harness)"),
                            ("feature_value/outcomes.rs", 'let action = action_id(name, state);'),
                            ("usage_view.rs", "features.admission(&snapshot, &row)"),
                            ("usage_view.rs", "features.request(&row, &model, timing.as_ref())"),
                            ("usage_view.rs", "features.corrected(&row.cell, &amount, requests as u64)"),
                            ("usage_dashboard.rs", "self.views.features_for(&prepared.revision, prepared.as_of)")]:
            with self.subTest(field=field):
                file = gate["CORE"] + path
                self.assertIn(field, source[file])
                self.assertTrue(gate["check_feature_projection"](self.inventory.features,
                                {**source, file: source[file].replace(field, "")}))
        root = gate["CORE"] + "feature_value.rs"
        for field in ("revision: data.revision.clone()", "as_of: data.as_of"):
            sites = source[root].split(field)
            self.assertEqual(len(sites), 3)
            for index, kind in enumerate(("reused", "fresh")):
                with self.subTest(field=field, kind=kind):
                    omitted = field.join(sites[:index + 1]) + field.join(sites[index + 1:])
                    self.assertTrue(gate["check_feature_projection"](self.inventory.features, {**source, root: omitted}))
        for key in ("service.recall", "run.step", "tool.session_control", "action.session_control.history", "action.image_gen.generate", "route.gemini"):
            with self.subTest(missing=key):
                remaining = {name: item for name, item in self.inventory.features.items() if name != key}
                self.assertTrue(gate["check_feature_projection"](remaining, source))

    def test_action_keys_are_bound_to_the_full_schema_trigger_not_invented_ids(self):
        features = self.inventory.features
        sources = {path: gate["production"](gate["read"](path)) for path in gate["FEATURE_PATHS"]}
        self.assertEqual(gate["check_feature_projection"](features, sources), [])
        for key, edit in (("action.session_control.history", dict(trigger="session_control get")),
                          ("action.memory.model_install", dict(trigger="memory model_install")),
                          ("action.image_gen.generate", dict(trigger="video_gen generate")),
                          ("action.interaction.run", dict(coverage="uninstrumented", evidence="-")),
                          ("action.interaction.run.code", dict(coverage="instrumented", evidence="invented")),
                          ("action.decision.ranking", dict(coverage="instrumented", evidence="invented")),
                          ("action.video_gen.save", dict(evidence=features["tool.video_gen"].evidence))):
            with self.subTest(key=key):
                changed = {**features, key: replace(features[key], **edit)}
                self.assertTrue(any(key in error for error in gate["check_feature_projection"](changed, sources)))
        extra = "action.memory.model_pause"
        changed = {**features, extra: replace(features["action.memory.model_install"], trigger="memory model-pause")}
        self.assertTrue(any(extra in error for error in gate["check_feature_projection"](changed, sources)))

    def test_action_projection_rejects_cross_tool_keys_aliases_facets_and_secondary_charges(self):
        root = gate["CORE"] + "feature_value.rs"
        outcomes = gate["FEATURE"] + "outcomes.rs"
        actions = "static ACTIONS:"
        tool = "fn tool("
        message = "fn message("
        self.check_publication_changes([
            (root, "static FEATURES:", "trigger: fields.next()?", 'trigger: ""'),
            (outcomes, actions, 'id.starts_with("action.")', 'id.starts_with("tool.")'),
            (outcomes, actions, "feature.trigger.split_once(' ')?", "id.split_once('.')?"),
            (outcomes, actions, "!value.contains('.')", "true"),
            (outcomes, actions, 'name != "decision"', "true"),
            (outcomes, actions, "((name, value), id)", "((value, name), id)"),
            (outcomes, "fn text<", "JsonValue::String(value) => value.as_str()", 'JsonValue::String(_) => Some("get")'),
            *((outcomes, "fn action_id(", '"' + tool_name + '"', '"unmapped"') for tool_name in (
                "goal", "lsp", "meeting", "memory", "project", "session_control", "subagent_control", "subagent_report", "worktree",
                "image_gen", "video_gen", "interaction")),
            (outcomes, "fn action_id(", '=> "operation"', '=> "action"'),
            (outcomes, "fn action_id(", '_ => return None', '_ => "action"'),
            (outcomes, "fn action_id(", 'state.get(&"input".into())?', 'state.get(&"structured".into())?'),
            (outcomes, "fn action_id(", 'text(input, field)?', 'text(input, field)?.trim()'),
            (outcomes, "fn action_id(", 'ACTIONS.get(&(name, value)).copied()', 'ACTIONS.get(&("session_control", value)).copied()'),
            (outcomes, message, 'message.type_.as_str() != Some("assistant")', "false"),
            (outcomes, message, 'text(part, "type") != Some("tool")', "false"),
            (outcomes, message, 'self.outcomes.tool(name, state)', 'self.outcomes.tool(name, part)'),
            (outcomes, message, 'name == "execute"', 'true'),
            (outcomes, message, 'structured.get(&"toolCalls".into())', 'structured.get(&"calls".into())'),
            (outcomes, message, 'let Some(name) = text(call, "name")', 'let Some(name) = text(call, "tool")'),
            (outcomes, message, 'text(call, "id").is_some()', 'true'),
            (outcomes, message, 'Some("completed" | "error")', 'Some("completed" | "running")'),
            (outcomes, message, 'self.outcomes.tool(name, call);', 'self.outcomes.tool(name, call); self.outcomes.tool(name, call);'),
            (outcomes, tool, 'FEATURES.get_key_value(id.as_str())', 'FEATURES.get_key_value("tool.memory")'),
            (outcomes, tool, 'action_id(name, state)', 'Some("action.session_control.history")'),
            (outcomes, tool, 'std::iter::once(self.tools.entry(id).or_default())', 'std::iter::empty()'),
            (outcomes, tool, '.chain(action.map(|key| self.actions.entry(key).or_default()))', ''),
            (outcomes, tool, 'totals.observations += 1;', 'totals.observations += 2;'),
            (outcomes, tool, 'Some("completed") => {}', 'Some("completed") => totals.verified += 1,'),
            (outcomes, tool, 'Some("error") => totals.failed += 1', 'Some("error") => {}'),
            (outcomes, tool, 'Some("running" | "streaming") => totals.pending += 1', 'Some("running") => totals.pending += 1'),
            (outcomes, tool, '_ => totals.unknown += 1', '_ => {}'),
            (outcomes, "fn append(", 'self.tools.into_iter().chain(self.actions)', 'self.actions.into_iter().chain(self.tools)'),
            (outcomes, "fn append(", '"tool_call"', '"verified_task"'),
            (outcomes, "fn append(", '"downstream_use_unobserved"', '"confirmed"'),
            *((outcomes, "fn append(", 'rows.push(tool);', replacement + ' rows.push(tool);') for replacement in (
                'tool.verified = tool.observations;', 'tool.known_cost = Finite::new(0.0).ok();', 'tool.status = "measured".into();')),
            (root, 'fn finish(', 'partial = true;', 'partial = false;'),
            (root, 'fn finish(', 'let status = if partial', 'let status = if false'),
            (root, 'fn merge(', 'report.rows.len() + self.rows.len() > MAX_ROWS', 'false'),
            ('apps/schema/src/feature_value.rs', 'pub const MAX_ROWS: usize = ', '64', '256'),
        ])

    def test_direct_and_nested_actions_need_the_same_scoped_retained_call(self):
        session = gate["CORE"] + "session/"
        publisher = session + "runner/publisher.rs"
        runner = session + "runner/mod.rs"
        builtin = gate["BUILTIN"] + "execute.rs"
        history = gate["BUILTIN"] + "session_control.rs"
        message = session + "message_updater.rs"
        invocation = session + "tool_invocation.rs"
        self.assertIn("check_tool_receipts", gate.keys() & {"check_tool_receipts"})
        sources = {path: gate["production"](gate["read"](path)) for path in gate["TOOL_RECEIPT_PATHS"]}
        self.check_source_changes([
            (publisher, "fn start_tool(", '.field("name", name)', ''),
            (publisher, "fn push(", 'tool.name != call.name', 'false'),
            (publisher, '"session.tool.called"', '.field("callID", &call.id)', ''),
            (publisher, '"session.tool.called"', '.field("input", &call.input)', ''),
            (history, 'fn settle(', 'action == "history"', 'true'),
            (history, 'fn settle(', 'authorize_control(&self.policy, &context, "session_control", action, &value)', 'Ok(())'),
            (history, 'fn settle(', '.model_lookup(&context, &self.policy, earlier)', '.get(&context.session_id)'),
            (builtin, 'fn invoke(', 'input: input.clone()', 'input: None'),
            (builtin, 'fn invoke(', 'name: Some(name.clone())', 'name: None'),
            (builtin, 'fn invoke(', 'index: Some(sequence)', 'index: Some(0)'),
            (builtin, 'fn invoke(', 'ycoding_schema::tool_invocation::Status::Error', 'ycoding_schema::tool_invocation::Status::Completed'),
            (builtin, 'fn invoke(', 'ycoding_schema::tool_invocation::Status::Completed', 'ycoding_schema::tool_invocation::Status::Error'),
            (builtin, 'fn settle_invocation(', 'input: call.input.clone()', 'input: None'),
            (builtin, 'fn settle_invocation(', 'settle(invocation).await', 'Ok(())'),
            (builtin, 'fn call_list(', '.optional("input", &call.input)', ''),
            (runner, 'fn physical(', 'let invocations = (call.name.as_str() == Some("execute"))', 'let invocations = true'),
            (runner, 'fn physical(', 'invocations.settle(invocation, now).await', 'Ok(())'),
            (runner, 'fn physical(', 'invocations.finish(structured, clock.now()).await?', 'structured'),
            ('apps/schema/src/tool_invocation.rs', 'record_type!(Settled {', 'input: JsonValue => "input"', 'input: JsonValue => "arguments"'),
            (publisher, 'impl Invocations {', '.field("invocation", &invocation)', ''),
            (publisher, 'impl Invocations {', 'crate::session::projector::append_invocation(tx, &event)', 'Ok(())'),
            (publisher, 'fn finish(', 'self.settle(invocation, now).await?', '()'),
            (publisher, 'fn finish(', 'JsonValue::Array(remaining)', 'JsonValue::Array(calls.clone())'),
            *((session + 'projector.rs', 'fn append_invocation(', edge, 'true') for edge in (
                'row.session_id == event.aggregate_id', 'tool.id == call', 'tool.name.as_str() == Some("execute")', 'previous.id == invocation.id')),
            (session + 'projector.rs', 'fn append_invocation(', 'append(tx, event)?;', ''),
            (message, 'fn fold(', 'update_assistant(&mut assistant, decoded)?;', ''),
            (message, 'fn update_assistant(', 'tool.id == call_id', 'true'),
            (message, 'fn update_assistant(', 'input: object.field("input").map_err(record_error)?', 'input: JsonObject::new()'),
            (message, 'fn update_assistant(', 'super::tool_invocation::settle(&state.structured,', 'super::tool_invocation::settle(&JsonObject::new(),'),
            (message, 'Some("session.tool.success") =>', 'super::tool_invocation::merge_structured(&state.structured, &structured)', 'structured'),
            (message, 'Some("session.tool.success") =>', 'input: state.input.clone()', 'input: JsonObject::new()'),
            (message, 'Some("session.tool.failed") =>', 'state.input.clone(), state.structured.clone()', 'JsonObject::new(), JsonObject::new()'),
            (message, 'fn update_message(', 'data: JsonValue::Object(data)', 'data: JsonValue::Null'),
            (invocation, 'fn settle(', 'found = true;', ''),
            (invocation, 'fn settle(', 'if !found', 'if true'),
            (invocation, 'fn merge_structured(', 'held.insert(settled.id, call.clone());', ''),
            (invocation, 'fn merge_structured(', '*call = settled.clone();', ''),
            (invocation, 'fn merge_structured(', 'if !seen.contains(&id)', 'if true'),
            (gate['CORE'] + 'usage_view.rs', 'fn prepare(', 'features.message(&row);', 'features.message(&row); features.message(&row);'),
        ], sources, gate["check_tool_receipts"])

    def check_media_availability_changes(self, sites):
        self.assertIn("check_media_availability", gate.keys() & {"check_media_availability"})
        sources = {path: gate["production"](gate["read"](path)) for path in gate["MEDIA_AVAILABILITY_PATHS"]}
        self.check_source_changes(sites, sources, gate["check_media_availability"])

    def test_subscription_media_cannot_be_enabled_by_defaults_ungated_entries_or_alternate_registries(self):
        cargo = "apps/runtime/Cargo.toml"
        tools = gate["RUNTIME"] + "production/tools.rs"
        runtime = gate["RUNTIME"] + "production.rs"
        flag = '#[cfg(feature = "subscription-media")]'
        self.check_media_availability_changes([
            (cargo, "[features]", "subscription-media = []", ""),
            (cargo, "[features]", "subscription-media = []", 'subscription-media = ["other"]\nother = []'),
            (cargo, "[features]", 'default = ["subscription-media"]', 'default = ["a"]\na = ["subscription-media"]'),
            (cargo, "[features]", 'default = ["subscription-media"]', 'default = ["b"]\na = ["subscription-media"]\nb = ["a"]'),
            (tools, "let mut entries:", flag, ""),
            (tools, '"video_gen".into()', flag, '#[cfg(any(feature = "subscription-media", target_os = "macos"))]'),
            (tools, '"video_gen".into()', flag, ""),
            (tools, "let mut entries:", flag, '#[cfg(not(feature = "subscription-media"))]'),
            (tools, "let mut entries:", '"video_gen".into()', '"generate_video".into()'),
            (tools, "let mut entries:", '"image_gen".into()', '"generate_image".into()'),
            (tools, "let mut entries:", "video_gen::VideoGen {", "image_gen::ImageGen {"),
            (tools, "let mut entries:", "entries.push((", 'entries.push(("image_gen".into(), extra)); entries.push(('),
            (tools, "let mut entries:", "entries.push((", 'entries.push(("generate_video".into(), extra)); entries.push(('),
            (tools, "let mut entries:", '"interaction".into()', '"image_gen".into()'),
            (tools, "let mut entries:", "registry::Options::direct()", "registry::Options::default()"),
            (tools, "struct Handles", flag, ""),
            (tools, "pub attachments:", flag, ""),
            (runtime, "tools::Handles {", flag, ""),
            (runtime, "attachments: attachments.clone(),\n                    #[cfg", '(feature = "subscription-media")', '(any())'),
            (gate["RUNTIME"] + "production/standalone.rs", "let tools: Vec<", '"question"', '"video_gen"'),
            (gate["CORE"] + "tools/context/consumers.rs", "pub fn entries(self)", '"goal"', '"image_gen"'),
        ])

    def test_unrelated_cargo_defaults_do_not_enable_subscription_media(self):
        cargo = "apps/runtime/Cargo.toml"
        sources = {path: gate["production"](gate["read"](path)) for path in gate["MEDIA_AVAILABILITY_PATHS"]}
        manifest = sources[cargo]
        for values, expected in ((('default = []',), False),
                                 (('default = ["subscription-media"]',), False),
                                 (('default = ["a"]', 'a = []'), False),
                                 (('default = ["a"]', 'a = ["b"]', 'b = ["a"]'), False),
                                 (('default = ["a"]', 'a = ["subscription-media"]'), True),
                                 (('default = ["a"]', 'a = ["b"]', 'b = ["a", "subscription-media"]'), True)):
            with self.subTest(values=values):
                changed = manifest.replace('default = ["subscription-media"]', "\n".join(values), 1)
                self.assertTrue(changed != manifest or values == ('default = ["subscription-media"]',))
                errors = gate["check_media_availability"]({**sources, cargo: changed})
                self.assertEqual(bool(errors), expected, errors)
                self.assertTrue(all(cargo in error for error in errors), errors)

    def test_direct_and_nested_tools_require_the_same_registration_and_policy(self):
        registry = gate["CORE"] + "tools/registry/mod.rs"
        execute = gate["BUILTIN"] + "execute.rs"
        self.check_media_availability_changes([
            (registry, "pub fn register(", "self.register_batch(vec![(tools, options)])", "self.register_batch(overrides)"),
            (registry, "pub fn register_batch(", "let direct = !options.codemode;", "let direct = true;"),
            (registry, "fn install(", "entries.insert(index, (reservation.token, entry))", "entries.clear()"),
            (registry, "fn available(", ".chain(codemode.into_keys())", ""),
            (registry, "fn select(", "codemode.clear();", ""),
            (registry, "fn select_entries(", "entries.last()", "entries.first()"),
            (registry, "fn select_entries(", "wholly_disabled(entry.tool.permission().unwrap_or(name), permissions)", "false"),
            (registry, "fn select_entries(", "disabled_tools.contains(name)", "false"),
            (registry, "fn select_entries(", "!policy.allows_tool(&name.as_str().into())", "false"),
            (registry, "fn select_entries(", "entry.codemode || entry.direct", "entry.codemode"),
            (registry, "fn select_entries(", "if entry.direct", "if true"),
            (registry, "fn select_entries(", '!wholly_disabled("execute", permissions)', "true"),
            (registry, "fn select_entries(", "(direct, codemode, execute_allowed)", 'codemode.insert("video_gen".into(), extra); (direct, codemode, execute_allowed)'),
            (registry, "fn materialize_for_provider(", "permissions, expose_code_tools, false", "&[], expose_code_tools, false"),
            (registry, "fn materialize_selected(", "self.select_entries(permissions)", "self.select_entries(&[])"),
            (registry, "fn materialize_selected(", "if execute_allowed && !codemode.is_empty()", "if true"),
            (registry, "fn materialize_selected(", "Execute::new(codemode,", "Execute::new(default_tools(),"),
            (registry, "fn materialize_selected(", "let mut definitions = direct", 'direct.insert("image_gen".into(), extra); let mut definitions = direct'),
            (execute, "impl Execute {", "registrations,", "registrations: defaults(),"),
            (execute, "fn settle(", "for (name, entry) in &self.registrations", "for (name, entry) in &other"),
            (execute, "fn settle(", "context.history.start_program();", 'registrations.insert("image_gen".into(), entry); context.history.start_program();'),
            (execute, "fn settle(", "let host = Arc::new(Host {\n                registrations,", "let host = Arc::new(Host { registrations: defaults(),"),
            (execute, "fn has_tool(", "self.registrations.contains_key(path)", "true"),
            (execute, "fn describe_tool(", "self.registrations.get(key)?", "fallback.get(key)?"),
            (execute, "fn invoke(", "self.registrations.get(path)", "fallback.get(path)"),
            (execute, "fn invoke(", ".ok_or(ToolFailure::Internal)?", ".unwrap_or(&fallback)"),
        ])

    def test_subscription_media_recovery_and_retirement_are_available_without_resubmission(self):
        runtime = gate["RUNTIME"] + "production.rs"
        record = gate["VIDEO"] + "record.rs"
        self.check_media_availability_changes([
            (runtime, "let tasks_fut = async {", "ycoding_core::tools::builtin::video_gen::recover(&sessions)", "recover(&sessions)"),
            (runtime, "let tasks_fut = async {", "ycoding_core::tools::builtin::video_gen::recover(&sessions)",
             '#[cfg(feature = "subscription-media")] ycoding_core::tools::builtin::video_gen::recover(&sessions)'),
            (runtime, "fn spawn(", "if ycoding_core::tools::builtin::video_gen::retire(",
             '#[cfg(feature = "subscription-media")] if ycoding_core::tools::builtin::video_gen::retire('),
            (gate["VIDEO"] + "mod.rs", "pub use artifact::", "pub use record::{recover, retire};", '#[cfg(feature = "subscription-media")] pub use record::{recover, retire};'),
            (record, "fn interrupted(", "self.submitted && self.item.is_none() && !self.remote_done", "false"),
            (record, "fn interrupted(", "Stage::Uncertain", "Stage::Interrupted"),
            (record, "fn recover(", "resources::remove_kv(tx, &index.key)?;", ""),
            (record, "fn recover(", "!job.stage.active()", "false"),
            (record, "fn recover(", "job.stage = job.interrupted();", "job.restart();"),
            (record, "fn recover(", "job.write(tx, Some(&previous), true, &mut observations)?;", ""),
            (record, "fn recover(", "observations.record();", "resubmit(); observations.record();"),
            (record, "fn retire(", "super::input::job_id(id).is_ok()", "true"),
            (record, "fn retire(", "super::media::retire(&root)", "Ok(())"),
            (record, "fn retire(", "resources::remove_kv(tx, &marker.key)", "Ok(())"),
        ])

    def test_each_state_round_trips_the_fields_used_for_action_counts(self):
        message = "apps/schema/src/session_message.rs"
        sources = {path: gate["production"](gate["read"](path)) for path in (*gate["TOOL_RECEIPT_PATHS"], message)}
        self.check_source_changes([
            (message, 'fn base_encode<', '.field("type", tag)', '.field("type", "user")'),
            (message, 'fn decode_tag<', 'object.literal("type",', 'object.literal("other",'),
            (message, 'fn decode_status<', 'object.literal("status",', 'object.literal("other",'),
            (message, 'struct ToolStateStreaming {', 'input: LosslessString', 'input: JsonObject'),
            *((message, f'struct ToolState{state} {{', f'{key}: JsonObject', f'{key}: LosslessString')
              for state in ('Running', 'Completed', 'Error') for key in ('input', 'structured')),
            (message, "impl DomainEncode for Info {", 'Self::Assistant(v) => v.encode()', 'Self::Assistant(_) => JsonValue::Null'),
            (message, "impl DomainDecode for Info {", 'Some("assistant") =>', 'Some("other") =>'),
            (message, "impl DomainEncode for Assistant {", '.field("content", &self.content)', ''),
            (message, "impl DomainDecode for Assistant {", 'content: o.field("content")?', 'content: o.field("other")?'),
            (message, "impl DomainEncode for AssistantContent {", 'Self::Tool(v) => v.encode()', 'Self::Tool(_) => JsonValue::Null'),
            (message, "impl DomainDecode for AssistantContent {", 'Some("tool") => AssistantTool', 'Some("other") => AssistantTool'),
            (message, "impl DomainEncode for AssistantTool {", '.field("type", "tool")', '.field("type", "text")'),
            (message, "impl DomainDecode for AssistantTool {", 'decode_tag(v, p, "tool")?', 'decode_tag(v, p, "text")?'),
            *((message, "impl DomainEncode for AssistantTool {", f'.field("{field}", &self.{field})', '') for field in ('id', 'name', 'state')),
            *((message, "impl DomainDecode for AssistantTool {", f'{field}: o.field("{field}")?', f'{field}: o.field("other")?')
              for field in ('id', 'name', 'state')),
            *((message, f"impl DomainEncode for ToolState{state} {{", f'.field("{field}", &self.{field})', '')
              for state in ('Running', 'Completed', 'Error') for field in ('input', 'structured')),
            *((message, f"impl DomainDecode for ToolState{state} {{", f'{field}: o.field("{field}")?', f'{field}: o.field("other")?')
              for state in ('Running', 'Completed', 'Error') for field in ('input', 'structured')),
            *((message, f"impl DomainEncode for ToolState{state} {{", f'.field("status", "{state.lower()}")', '.field("status", "other")')
              for state in ('Streaming', 'Running', 'Completed', 'Error')),
            *((message, f"impl DomainDecode for ToolState{state} {{", f'decode_status(v, p, "{state.lower()}")?', 'decode_status(v, p, "other")?')
              for state in ('Streaming', 'Running', 'Completed', 'Error')),
            (message, 'impl DomainEncode for ToolStateStreaming {', '.field("input", &self.input)', ''),
            (message, 'impl DomainDecode for ToolStateStreaming {', 'input: o.field("input")?', 'input: o.field("other")?'),
            (message, "impl DomainEncode for ToolState {", 'Self::Error(v) => v.encode()', 'Self::Error(_) => JsonValue::Null'),
            (message, "impl DomainDecode for ToolState {", 'Some("error") => ToolStateError', 'Some("unknown") => ToolStateError'),
            (message, "impl DomainDecode for ToolState {", '.tag("status",', '.tag("result",'),
        ], sources, gate["check_tool_receipts"])
        self.assertIn(message, gate["TOOL_RECEIPT_PATHS"])

    def test_action_registrations_and_top_level_schema_owners_must_agree(self):
        builtin = gate["BUILTIN"]
        compose = gate["RUNTIME"] + 'production/tools.rs'
        production = gate["RUNTIME"] + 'production.rs'
        consumers = gate["CORE"] + 'tools/context/consumers.rs'
        interaction = gate["CORE"] + 'platform/interaction/boundary.rs'
        meeting = gate["CORE"] + 'meeting/tool.rs'
        changes = [
            (production, 'fn compose_started(', 'tools::compose(', 'other::compose('),
            (production, 'fn compose_started(', 'tools.clone().entries()', 'Vec::new()'),
            (production, 'fn compose_started(', 'ycoding_core::meeting::tool::register(', 'other::register('),
            (production, 'fn compose_started(', '_meeting_tool: meeting_tool', '_meeting_tool: None'),
            (production, 'fn compose_started(', '_session_tools: session_registration', '_session_tools: None'),
            (production, 'fn session_tools(', 'Some(SessionTools::new(SessionDependencies {', 'Some(Other::new(SessionDependencies {'),
            *((compose, 'fn compose(', f'"{name}".into()', '"other".into()') for name in ('lsp', 'worktree', 'memory', 'interaction', 'image_gen', 'video_gen')),
            (compose, 'fn compose(', 'Arc::new(Project {', 'Arc::new(Other {'),
            (compose, 'fn compose(', '.register(entries, registry::Options::direct())', '.register(Vec::new(), registry::Options::direct())'),
            *((consumers, 'fn entries(', f'self.{name}', 'self.other') for name in ('goal', 'session_control', 'subagent_control', 'subagent_report')),
            (consumers, 'fn new(', 'subagent_control: Arc::new(SubagentControl {', 'subagent_control: Arc::new(SubagentReport {'),
            (builtin + 'native.rs', 'fn definition(', 'input_schema: part("inputSchema")', 'input_schema: part("outputSchema")'),
            (builtin + 'session_control.rs', 'fn definition(', 'include_str!("session-control.tool.json")', 'include_str!("subagent-control.tool.json")'),
            (builtin + 'session_control.rs', 'fn settle(', '"todos", "history"', '"todos", "logs"'),
            (builtin + 'goal.rs', 'fn settle(', '"rework"', '"retry"'),
            (builtin + 'project.rs', 'fn input(', '"escalate"', '"ask"'),
            (builtin + 'worktree.rs', 'fn settle(', 'utf8(input, "action")?', 'utf8(input, "operation")?'),
            (builtin + 'lsp.rs', 'fn settle(', 'run(decode(&input)?, context)', 'run(Default::default(), context)'),
            (builtin + 'lsp.rs', 'enum Action {', 'TypeDefinition,', 'TypeLookup,'),
            (builtin + 'lsp.rs', 'struct Input {', 'action: Action,', 'operation: Action,'),
            (builtin + 'lsp.tool.json', '"inputSchema"', '"type_definition"', '"type_lookup"'),
            (builtin + 'memory.rs', 'fn validate_input(', '"model-install"', '"model_install"'),
            (builtin + 'memory.input-schema.json', '"properties"', '"model-install"', '"model_install"'),
            (builtin + 'memory.rs', 'fn definition(', 'include_str!("memory.input-schema.json")', 'include_str!("memory.output-schema.json")'),
            (builtin + 'session-control.tool.json', '"inputSchema"', '"history"', '"logs"'),
            (builtin + 'project.tool.json', '"inputSchema"', '"escalate"', '"ask"'),
            *((builtin + name + '.tool.json', '"inputSchema"', '"' + action + '"', '"other"') for name, action in (
                ('goal', 'rework'), ('subagent-control', 'switch_model'), ('subagent-report', 'question'),
                ('interaction', 'perform'), ('image_gen', 'edit'), ('video_gen', 'extend'))),
            (builtin + 'subagent_control.rs', 'fn settle(', 'Control::decode(&input)', 'Report::decode(&input)'),
            (builtin + 'subagent_report.rs', 'fn settle(', 'Report::decode(&input)', 'Control::decode(&input)'),
            ('apps/schema/src/session_orchestration.rs', 'impl DomainDecode for Control {', '"switch_model"', '"switch"'),
            ('apps/schema/src/session_orchestration.rs', 'impl DomainDecode for Report {', '"question"', '"query"'),
            (meeting, 'fn tool_with(', 'run_action(input, starter)', 'run_other(input, starter)'),
            (meeting, 'fn register(', 'NAME.into(), tool_with(starter)', 'NAME.into(), other(starter)'),
            (meeting, 'fn input_schema(', '"start", "status", "stop"', '"start", "state", "stop"'),
            (meeting, 'fn run_action(', 'text("action", 32)?', 'text("operation", 32)?'),
            (builtin + 'worktree.rs', 'fn definition(', '"const":"create"', '"const":"make"'),
            (builtin + 'interaction.rs', 'fn settle(', 'boundary::execute(&self.authority, &policy, &call, input)', 'unrelated(input)'),
            (interaction, 'fn decode_input(', 'contract["inputSchema"]', 'contract["outputSchema"]'),
            (interaction, 'fn execute(', 'text(&input, "operation")', 'text(&input, "action")'),
            (interaction, 'fn execute(', '"highlight" => {', '"paint" => {'),
            (interaction, 'fn execute(', 'authority.propose(session,generation,revision,', 'authority.other(session,generation,revision,'),
            (gate["VIDEO"] + 'mod.rs', 'fn definition(', 'include_str!("../video_gen.tool.json")', 'include_str!("../image_gen.tool.json")'),
            (gate["IMAGE"] + 'mod.rs', 'fn definition(', 'include_str!("../image_gen.tool.json")', 'include_str!("../video_gen.tool.json")'),
            *((folder + 'input.rs', 'fn decode(', 'text(fields, "operation")?', 'text(fields, "action")?') for folder in (gate["VIDEO"], gate["IMAGE"])),
            (gate["IMAGE"] + 'input.rs', 'fn decode(', 'Some("edit") => Operation::Edit', 'Some("edit") => Operation::Generate'),
            (gate["VIDEO"] + 'input.rs', 'fn decode(', '"edit" | "extend" => {}', '"edit" | "lengthen" => {}'),
        ]
        paths = {path for path, _, _, _ in changes}
        sources = {path: gate["production"](gate["read"](path)) for path in paths | set(gate["TOOL_RECEIPT_PATHS"])}
        self.check_source_changes(changes, sources, gate["check_tool_receipts"])
        self.assertFalse(paths - set(gate["TOOL_RECEIPT_PATHS"]))

    def check_publication_edges(self, sites):
        self.check_publication_changes([(path, anchor, edge, "") for path, anchor, edge in sites])

    def check_publication_changes(self, sites):
        sources = {path: gate["production"](gate["read"](path)) for path in gate["FEATURE_PATHS"]}
        self.check_source_changes(sites, sources, lambda current: gate["check_feature_projection"](self.inventory.features, current))

    def check_verified_changes(self, sites):
        paths = {path for path, _, _, _ in sites}
        sources = {path: gate["production"](gate["read"](path)) for path in set(gate["FEATURE_PATHS"]) | paths}
        self.check_source_changes(sites, sources, lambda current: gate["check_feature_projection"](self.inventory.features, current))
        self.assertFalse(paths - set(gate["FEATURE_PATHS"]), "verified sources must be loaded by discovery")

    def check_trial_launch_changes(self, sites):
        sources = {path: gate["production"](gate["read"](path)) for path in gate["TRIAL_LAUNCH_PATHS"]}
        self.check_source_changes(sites, sources, gate["check_trial_launch"])

    def check_trial_omissions(self, *groups):
        self.check_trial_launch_changes([(path, anchor, edge, "") for path, anchor, edges in groups for edge in edges])

    def check_source_changes(self, sites, sources, check):
        original = check(sources)
        for path, anchor, edge, replacement in sites:
            with self.subTest(path=path, after=anchor, edge=edge, replacement=replacement):
                before, found, rest = sources[path].partition(anchor)
                self.assertTrue(found, anchor)
                self.assertTrue(edge in rest, edge)
                self.assertNotEqual(edge, replacement)
                changed = before + found + rest.replace(edge, replacement, 1)
                errors = check({**sources, path: changed})
                self.assertTrue(any(path in error for error in set(errors) - set(original)), errors)
        self.assertEqual(original, [])

    def test_trial_standalone_pressure_uses_live_gauges_before_first_sample(self):
        budget = gate["REFINEMENT"] + "budget.rs"
        governor = gate["CORE"] + "exec/governor.rs"
        sample = "fn check_pressure("
        classify = "fn classify_pressure("
        self.check_trial_launch_changes([
            (budget, sample, "budgets.total_physical_bytes()", "budgets.total_hard_bytes()"),
            (budget, sample, "budgets.total_hard_bytes()", "budgets.total_physical_bytes()"),
            (budget, sample, "store.client.write_queue_telemetry().1", "Duration::ZERO"),
            (budget, sample, "blocking_oldest_wait_ms()", "0"),
            (budget, sample, ".max(writer_age.as_millis() as u64)", ""),
            (budget, sample, "scheduling_delay.as_millis() as u64", "0"),
            (budget, sample, ".max(classify_pressure(&sample))", ""),
            (budget, sample, ".max(classify_pressure(&sample))", ".min(classify_pressure(&sample))"),
            (budget, sample, "if pressure >= PressureBand::Elevated", "if pressure > PressureBand::Elevated"),
            (budget, sample, "return Err(Stop::Pressure);", "return Ok(());"),
            (governor, "pub const PRESSURE_ELEVATED_PCT:", "70;", "85;"),
            (governor, classify, "pct >= PRESSURE_ELEVATED_PCT", "pct > PRESSURE_ELEVATED_PCT"),
            (governor, classify, "sample.queue_age_ms >= 100", "sample.queue_age_ms >= 500"),
            (governor, classify, "sample.scheduling_delay_ms >= 50", "sample.scheduling_delay_ms >= 250"),
            (governor, classify, "memory_band.max(os_band).max(latency_band)", "memory_band"),
        ])

    def test_trial_pressure_precedes_store_open_and_both_creation_checks(self):
        start = gate["RUNTIME"] + "launch/trials/start.rs"
        before_open = "Task::check_pressure(None, Duration::ZERO)?;"
        before_create = "Task::check_pressure(Some(&generated.store), Duration::ZERO)?;"
        self.check_trial_launch_changes([
            (start, "fn run(", before_open, ""),
            (start, "fn run(", before_open, "let _ = Task::check_pressure(None, Duration::ZERO);"),
            (start, "fn execute(", "queued.elapsed()", "Duration::ZERO"),
            (start, "fn execute(", "Some(&job.session_generate.store)", "None"),
            (start, "fn execute(", "if token.is_cancelled()", "if !token.is_cancelled()"),
            (start, "fn create_owner(", before_create, ""),
            (start, "refinement::begin_owner(", before_create, ""),
            (start, "refinement::begin_owner(", "if cancellation.is_cancelled()", "if !cancellation.is_cancelled()"),
        ])

    def test_trial_reservation_and_checkpoint_enforce_pressure_and_cancellation(self):
        budget = gate["REFINEMENT"] + "budget.rs"
        self.check_trial_launch_changes([
            (budget, "fn reserve(", "self.admit(", ""),
            (budget, "fn reserve_inner(", "Self::check_pressure(None, Duration::ZERO)?;", ""),
            (budget, "fn reserve_inner(", "ticket.checkpoint()?;", ""),
            (budget, "fn checkpoint(", "Task::check_pressure(None, Duration::ZERO)", "Ok(())"),
            (budget, "fn checkpoint(", "cancelled(&self.directory, &self.id)?", "false"),
            (budget, "fn checkpoint(", "Instant::now() >= self.deadline", "Instant::now() > self.deadline"),
            (budget, "fn persist(", "let check = ticket.checkpoint();", "let check = Ok(());"),
            (budget, "fn persist(", "check?;", "let _ = check;"),
        ])

    def test_trial_live_checks_reach_the_last_handoff_and_cancel_in_flight_work(self):
        dispatch = gate["REFINEMENT"] + "dispatch.rs"
        self.check_trial_omissions(
            (dispatch, "fn batch(", ("self.check(resolved).await?", "self.runtime.generation.active() != 0", "route_quota(self.runtime.quota, &resolved.selection)?",
                                     "reason = self.controlled().fuse()", "cancellation.cancel();", "collect.await")),
            (dispatch, "fn probe(", ("self.before_send(resolved, cancellation, refusal.clone())", "Handoff::new(false, Some(check))")),
            (dispatch, "fn before_send(", ("let check = self.authorization(resolved)", "once.swap(true, Ordering::AcqRel)",
                                           "exec::spawn_read_blocking(move || check())", "ticket.cancellation.is_cancelled()", "return false;")),
            (dispatch, "fn controlled(", ("exec::spawn_read_blocking(move || watch.checkpoint())", "self.check_owner()")),
            (dispatch, "fn authorization(", ("ticket.checkpoint()?;", "check_configuration(&configuration)?;",
                                             "current.permission_ceiling != session.permission_ceiling", ".identity(Some(&session), &selected)")),
            (dispatch, "!= account", ("ticket.checkpoint()",)),
        )

    def test_trial_recovery_is_awaited_at_startup_before_admission_and_after_owner_release(self):
        start = gate["RUNTIME"] + "launch/trials/start.rs"
        runtime = gate["RUNTIME"] + "production.rs"
        startup = "fn production_registered("
        execute = "fn execute("
        recover = "refinement::recover(data, &client).await?"
        self.check_trial_launch_changes([
            (runtime, startup, "ycoding_core::session::refinement::recover(", ""),
            (runtime, "refinement::recover(", "&production.configuration.roots.data", "&production.configuration.roots.config"),
            (runtime, "refinement::recover(", "&client", ""),
            (runtime, "refinement::recover(", ".await", ""),
            (runtime, startup, 'stage = "refinement_recovery"', ""),
            (runtime, startup, "let cause = match stop", "return Err(unavailable(\"recovery\")); let cause = match stop"),
            (runtime, startup, "let globals_started =",
             "let _ = ycoding_core::session::refinement::recover(&production.configuration.roots.data, &client).await; let globals_started ="),
            (start, "fn open(", "lease.try_lock()", ""),
            (start, "fn open(", "fs::TryLockError::WouldBlock => Stop::Busy", ""),
            (start, "fn open(", "lease.custom_flags(libc::O_NOFOLLOW);", ""),
            (start, "fn open(", "let mut lease =", "let _ = Store::open(storage.file, Options::core(), native::catalog(native::DatabaseKind::Core)); let mut lease ="),
            (start, "fn run(", "let (_lease, store)", "let (_, store)"),
            (start, "fn run(", "let closed = store.shutdown();", ""),
            (start, execute, "runtime.block_on(refinement::recover(&options.roots.data, &client))?;", ""),
            (start, execute, "runtime.block_on(refinement::recover(&options.roots.data, &client))?;",
             "let _ = runtime.block_on(refinement::recover(&options.roots.data, &client));"),
            (start, "compose_refinement(", "client.clone()", "client"),
            (start, execute, "let pool =", "let id = ids::session_id().map_err(|_| Stop::Storage)?; let pool ="),
            (start, execute, "let pool =", "let data = &composed.configuration.roots().config; let pool ="),
            (start, execute, "let pool =", "runtime.block_on(refinement::recover(data, &client))?; let pool ="),
            (start, execute, "work.await", ""),
            (start, execute, "let shutdown = composed.shutdown().await;", "composed.shutdown().await?;"),
            (start, execute, recover, "true"),
            (start, execute, recover, recover + "; let recovered = true"),
            (start, execute, "if !recovered", "if recovered"),
            (start, execute, "let recovered =", "sessions.change(&id, Change::RemoveFromWorkspace).await?; let recovered ="),
        ])

    def test_trial_owner_is_registered_for_the_exact_event_before_creation(self):
        start = gate["RUNTIME"] + "launch/trials/start.rs"
        dispatch = "fn dispatch("
        create = "fn create_owner("
        begin = "refinement::begin_owner(data, &generated.store, task, &event).await?"
        self.check_trial_launch_changes([
            (start, create, begin, "refinement::begin_owner(data, &generated.store, task, &event)"),
            (start, create, "let guard =", "let _ ="),
            (start, create, "task, &event", "task, &other"),
            (start, create, "Ok(guard)", "Err(Stop::Scope)"),
            (start, dispatch, "create_owner(composed, id, &task, cancellation).await?", "create_owner(composed, id, &task, cancellation)"),
            (start, dispatch, "let guard =", "let _ ="),
            (start, dispatch, "owner: &guard", "owner: &other"),
            (start, create, "aggregate_id: id.as_lossless().clone()", "aggregate_id: event.id.clone()"),
            (start, create, ".create(event, Some(&composed.binding))", ".create(event, None)"),
            (start, create, "let created = composed", "drop(guard); let created = composed"),
            (start, create, "let guard =", "composed.runner.create(event, Some(&composed.binding)).await?; let guard ="),
            *((start, "fn idle(", edge, "false") for edge in (
                "!snapshot.activity.running.is_empty()", "!snapshot.status.pending_sessions.is_empty()", "!snapshot.status.active_tasks.is_empty()",
                "!snapshot.status.active_goal_sessions.is_empty()", "!snapshot.status.durable_waiting.is_empty()",
            )),
            *((start, "fn execute(", edge, "") for edge in (
                "idle(&index)?.get(id.as_lossless()).is_some()", "task.limits(current.limits)? != trial.limits", "current.review_only != trial.review_only",
            )),
            *((start, create, edge, "") for edge in (
                'type_: "session.created.2"', '.field("sessionID", id)', '.field("scope", &session::Scope::Bound)',
                '.field("permissionCeiling", &composed.agent.permissions)', "created.id != *id", "created.location != generated.location",
                "created.project_id.as_lossless() != &composed.project.id", "created.scope != session::Scope::Bound", "created.parent_id.is_some()",
                "created.model.as_ref() != Some(&composed.model)", "created.agent.as_ref() != Some(&composed.agent.id)",
                "created.permission_ceiling.as_ref() != Some(&composed.agent.permissions)", "store.profile_binding(&session)",
                "binding.as_ref() != Some(&composed.binding)",
            )),
            *((start, dispatch, edge, "") for edge in (
                "runner: &composed.runner", "store: &generated.store", "session: id",
                "executor: &generated.executor", "decisions: Some(&composed.decisions)", "quota: composed.quota.as_ref()",
            )),
        ])

    def test_trial_and_source_discovery_share_one_idle_snapshot_before_admission(self):
        start = gate["RUNTIME"] + "launch/trials/start.rs"
        self.check_trial_launch_changes([
            (start, "fn idle(", "index.snapshot().map_err(|_| Stop::Storage)?", "other.snapshot().map_err(|_| Stop::Storage)?"),
            (start, "fn idle(", "return Err(Stop::Busy);", "return Ok(snapshot);"),
            (start, "fn idle(", "Ok(snapshot)", "index.snapshot().map_err(|_| Stop::Storage)"),
            (start, "fn discover(", "Task::check_pressure(None, Duration::ZERO)?;", ""),
            (start, "fn discover(", "let (_lease, store)", "let (_, store)"),
            (start, "fn discover(", "idle(&SessionIndex::for_client(&store.client()))", "Ok(())"),
            (start, "fn discover(", ".and_then(|_|", ".or_else(|_|"),
            (start, "fn discover(", "trial.limits,", "Limits::default(),"),
            (start, "fn discover(", "let closed = store.shutdown();", "let closed = Ok(());"),
            (start, "fn discover(", "closed.map_err(|_| Stop::Storage)?;", ""),
            (start, "fn execute(", "idle(&index)?", "index.snapshot()?"),
            (start, "fn execute(", "return Err(Stop::RepeatedOwner);", ""),
        ])

    def test_trial_caps_have_scheduling_and_persistent_reservation_consumers(self):
        for limit in ("max_attempts", "max_tokens", "max_cost_microusd", "max_concurrency"):
            with self.subTest(limit=limit):
                owner = self.inventory.features["setting.harness." + limit].owner
                self.assertIn(gate["REFINEMENT"] + "budget.rs#reserve_batch", owner)
                if limit != "max_cost_microusd":
                    method = "batch" if limit == "max_concurrency" else "execute"
                    self.assertIn(gate["REFINEMENT"] + "dispatch.rs#" + method, owner)

    def test_trial_pending_identity_is_fixed_before_fanout(self):
        dispatch = gate["REFINEMENT"] + "dispatch.rs"
        recovery = gate["REFINEMENT"] + "recovery.rs"
        self.check_trial_omissions(
            (recovery, "fn route(", ('field("model", model)', 'field("route", route)', 'optional("account",', "prompt_cache::canonical_json")),
            (recovery, "fn prepare_probe(", (
                "let id = provider_request::new_id().map_err(storage)?;", "request: digest(id.as_lossless().as_str().ok_or(Stop::Storage)?)",
                "arm,", "guidance: guidance.to_vec()", "&resolved.selection", "&resolved.model.route.id", "resolved.account_identity.as_deref()",
                "prompt_cache::system_digest(&request.system)", "prompt_cache::tool_digest(&request.tools)", "tokens,", "cost,", "Ok((id, slot))",
            )),
            (dispatch, "fn batch(", (
                "variants.is_empty()", "variants.len() > row.limits.max_concurrency as usize", "variants.iter().enumerate()",
                "variant.system(row.limits)?", "llm::Message::user(build.input.clone())", 'format!("{}:{}:{}", row.id, row.attempts, index)',
                "isolate(&mut request, &namespace)", "let (tokens, cost) = cap(&mut request, resolved)?;", "let (id, slot) = prepare_probe(",
                "variant.arm,", "&variant.guidance,", "pending.push(slot);", "prepared.push((variant, request, id));",
                "self.ticket.reserve_batch(row, pending.clone()).await?;", "join_all(prepared.into_iter().map(|(variant, request, id)|",
                "self.probe(variant, request, resolved, &cancellation, id)",
            )),
            (dispatch, "fn execute(", ("row.attempts + pending.len() as u32 + 3 > row.limits.max_attempts",
                                       "row.limits.max_tokens < 2 * row.reserved_tokens.saturating_mul(5)",
                                       "pending.chunks(row.limits.max_concurrency as usize)")),
        )
        self.check_trial_launch_changes([
            (dispatch, "fn batch(", "pending.push(slot);", "pending.push(slot); pending.reverse();"),
            (dispatch, "fn batch(", "self.ticket.reserve_batch(row, pending.clone()).await?;",
             "let _ = self.ticket.reserve_batch(row, pending.clone()).await;"),
            (dispatch, "fn batch(", "let mut pending =", "self.probe(variant, request, resolved, &cancellation, id).await; let mut pending ="),
            (recovery, "fn prepare_probe(", "let slot =", "let id = provider_request::new_id().map_err(storage)?; let slot ="),
        ])

    def test_trial_reservation_persists_slot_and_owner_as_one_sealed_write(self):
        budget = gate["REFINEMENT"] + "budget.rs"
        self.check_trial_omissions(
            (budget, "struct Journal {", ('#[serde(default, skip_serializing_if = "Vec::is_empty")]', "pending: Vec<PendingProbe>")),
            (budget, "fn reserve_batch(", (
                "pending.is_empty()", "pending.len() > summary.limits.max_concurrency as usize", "summary.owner_key.is_none()",
                "summary.in_flight != 0", "let count = pending.len() as u32", "summary.attempts + count > summary.limits.max_attempts",
                "reservation.in_flight = count;", "reservation.max_in_flight.max(count)", "summary.tokens.ok_or(Stop::MissingUsage)?",
                "summary.cost_microusd.ok_or(Stop::MissingUsage)?", "for slot in &pending", ".checked_add(slot.tokens)",
                "*n <= summary.limits.max_tokens", "ok_or(Stop::TokenLimit)?", ".checked_add(slot.cost)",
                "*n <= summary.limits.max_cost_microusd", "ok_or(Stop::SpendLimit)?", "self.persist(&mut reservation, false, pending).await?;",
                "*summary = reservation;",
            )),
            (budget, "fn save(", ("summary.in_flight != 0", "return Err(summary.stop.unwrap_or(Stop::MissingReceipt))", "self.persist(summary, finish, Vec::new()).await")),
            (budget, "fn persist(", (
                "*summary = crate::exec::spawn_blocking(move ||", "lock(&ticket.directory, Access::Control, false)?", "journal(&ticket.directory)?",
                "entry.id == ticket.id && entry.finished_ms.is_none()", "current.owner_key != row.owner_key", "!pending.is_empty() && !state.pending.is_empty()",
                "let check = ticket.checkpoint();", "row.cancellation_requested = check == Err(Stop::Cancelled)", "row.stop.or(check.err())",
                "row.stop.is_none()", ".record(&mut row)", "check?;", "state.pending = pending;", "*current = row.clone();", "state.write(&ticket.directory)?;",
            )),
            (budget, "impl Journal {", ("serde_json::to_vec(self)", "hmac::sign(&key(directory)?, &self.bytes()?)", "journal: self,", "tag: tag.as_ref().try_into()")),
            (budget, "fn write(directory:", ("bytes.len() as u64 > MAX_BYTES", "write_all(&bytes)", "stage.file.sync_all()",
                                               "fs::rename(&stage.path, directory.join(name))", "if result.is_err()", "File::open(directory)")),
            (budget, "fn journal(", (
                "read::<Option<Sealed>>(directory, JOURNAL, MAX_BYTES)?", "hmac::verify(&key(directory)?, &sealed.journal.bytes()?, &sealed.tag)",
                "rows.len() > MAX_ROWS", "sealed.journal.pending.len() > 2", "row.owner_key.is_some()", "row.finished_ms.is_none()",
                "row.in_flight as usize == sealed.journal.pending.len()", "row.probes.len() > MAX_CALLS as usize", "row.attempts > MAX_CALLS",
            )),
        )
        self.check_trial_launch_changes([
            (budget, "fn reserve_batch(", "self.persist(&mut reservation, false, pending).await?;", "self.persist(&mut reservation, false, Vec::new()).await?;"),
            (budget, "fn persist(", "state.pending = pending;", "state.pending = pending; state.pending.clear();"),
            (budget, "fn persist(", "*current = row.clone();", "*current = row.clone(); return Ok(row);"),
        ])

    def test_trial_helper_uses_the_reserved_id_and_real_handoff_until_durable_settlement(self):
        dispatch = gate["REFINEMENT"] + "dispatch.rs"
        helper = gate["CORE"] + "tools/policy/helper.rs"
        requests = gate["CORE"] + "session/provider_request.rs"
        self.check_trial_omissions(
            (dispatch, "fn probe(", (
                "request_id: provider_request::Id", "helper::stream_observed_with_id(", "self.runtime.store,", "session: &self.owner",
                "agent: &self.agent", 'source: "harness-probe"', "input_id: None", "require_stop: true", "attribution: Attribution::Unanchored",
                "handoff.clone()", "Some(self.ticket.deadline)", "request_id,", "trace.sends == 1", "trace.confirmed", "!trace.rejected",
                "!reply.too_large", "!reply.saw_tool_call", "reply.finish_reason == Some(llm::FinishReason::Stop)",
                "Some(build.verify(&artifact))", "sent: trace.sends", "arm: variant.arm", "guidance: variant.guidance.clone()",
            )),
            (helper, "fn stream_observed(", ("let request_id =", "provider_request::new_id()", "stream_observed_with_id(", "request_id,")),
            (helper, "fn stream_observed_with_id(", (
                "request_id: ycoding_schema::provider_request::Id", "input.request.id = Some(request_id.as_lossless().clone());",
                "session: input.session.id.clone()", "model: input.resolved.selection.clone()", "route_id: input.request.model.route.id.clone()",
                "connection_identity_digest: input.resolved.account_identity.clone()", "prompt_cache::system_digest(&input.request.system)",
                "prompt_cache::tool_digest(&input.request.tools)", "begin_provider_request_attributed_with_id(&begin, request_id, input.attribution.clone())",
                ".start(begin, pending, Some(handoff.clone()))", "executor.stream_observed(&input.request, handoff)",
            )),
            (helper, "fn start<S: Events>(", ("pending.id.clone()", "active: Some((pending, meter))")),
            (helper, "fn consume_inner<", ("input.cancellation.cancelled().fuse() => result.cancelled = true", "settlement.finish(outcome).await?")),
            (helper, "fn submit(", ('expect("helper settlement is submitted once")', "trace.state().sends", "pending.with_usage(self.totals)",
                                    '"session.provider.request.recorded.3"', "&pending,", "type_: kind.into()", "projector::append(tx, &request)?;")),
            (requests, "fn begin_provider_request_attributed_with_id(", ("begin_provider_request_with_pending_id(begin, id, attribution)",)),
            (requests, "fn begin_provider_request_with_pending_id(", ("let (id, request, default_invalidation, instruction_reset)", "Ok(Pending {")),
            (requests, "fn recorded_fields(", ("request_fields(begin, &pending.id, pending.request, completion)",)),
            (requests, "fn request_fields(", ('field("id", id)', 'field("source", completion.source)', 'field("agent", completion.agent)')),
            (requests, "RequestTable::insert(", ("id: id.clone()", "session_id: session_id.clone()", "source: source.clone()", "agent: agent.clone()")),
        )
        self.check_trial_launch_changes([
            (helper, "fn stream_observed_with_id(", "let begin =", "let request_id = provider_request::new_id()?; let begin ="),
            (helper, "fn stream_observed_with_id(", "let input_tokens =", "let request_id = provider_request::new_id()?; let input_tokens ="),
            (dispatch, "fn probe(", "let output =", "let request_id = provider_request::new_id()?; let output ="),
        ])

    def test_trial_receipts_are_unique_and_matched_by_reserved_identity_not_position(self):
        dispatch = gate["REFINEMENT"] + "dispatch.rs"
        recovery = gate["REFINEMENT"] + "recovery.rs"
        self.check_trial_omissions(
            (dispatch, "fn read_receipts(", ("store.client.snapshot()", "history::latest_seq(&snapshot, id)", "id.as_lossless()", "IndexOrder::Ascending", "limit,")),
            (dispatch, "fn batch(", (
                "let session = self.owner.id.clone()", "let total = offset + observed.len()", "exec::spawn_read_blocking(move || read_receipts(&store, &session, total + 1))",
                "unmatched(row, receipts)?", "pending.iter().zip(observed)", "slot.take(&mut unmatched, &self.owner.id, &self.agent.id)?",
                "reason.or(result.probe.stop).or(Some(Stop::MissingReceipt))", "settle(row, result.probe, &entry, Some(result.sent))?",
                "!unmatched.is_empty() || row.in_flight != 0", "value > row.reserved_tokens", "value > row.reserved_microusd as i64",
                "self.ticket.save(row, false).await?;", "Ok(row.probes[offset..].to_vec())",
            )),
            (recovery, "fn take_receipt(", ("entry.id.as_str().is_some_and(|id| digest(id) == expected)", "return Ok(None)",
                                            "matches.next().is_some()", "return Err(Stop::MissingReceipt)", "entries.swap_remove(index)")),
            (recovery, "fn unmatched(", ("for probe in &row.probes", "probe.receipt.as_deref().ok_or(Stop::MissingReceipt)?",
                                          "take_receipt(&mut entries, id)?.ok_or(Stop::MissingReceipt)?", "entry.attempts != i64::from(probe.attempts)",
                                          'entry.source.as_str() != Some("harness-probe")')),
            (recovery, "fn matches(", (
                'entry.source.as_str() == Some("harness-probe")', "&entry.session_id == id.as_lossless()", "&entry.agent == agent", "entry.input_id.is_none()",
                "entry.assistant_message_id.is_none()", "entry.usage_anchor.is_none()", "entry.system_digest.as_str() == Some(self.system.as_str())",
                "entry.tool_digest.as_str() == Some(self.tools.as_str())", "entry.route_id.as_str().is_some_and", "connection_identity_digest",
                "account != Some(None)", "route(&model, route_id, account.flatten()) == self.route", "v.version == 2", "(0..=1).contains(&entry.attempts)",
            )),
            (recovery, "fn take(", ("take_receipt(entries, &self.request)?", "!self.matches(entry, id, agent)", "return Err(Stop::MissingReceipt)")),
        )
        self.check_trial_launch_changes([
            (dispatch, "fn batch(", "unmatched(row, receipts)?", "receipts.into_iter().skip(offset).collect()"),
            (recovery, "fn take_receipt(", "entries.swap_remove(index)", "entries.remove(0)"),
            (recovery, "fn take(", "Ok(entry)", "Ok(entries.pop())"),
        ])

    def test_trial_settlement_never_infers_a_send_price_or_pass_from_a_receipt(self):
        recovery = gate["REFINEMENT"] + "recovery.rs"
        self.check_trial_omissions(
            (recovery, "fn settle(", (
                "probe.receipt = entry.id.as_str().map(digest)", "u32::try_from(entry.attempts).map_err(|_| Stop::MissingReceipt)?",
                "entry.measurement().ok_or(Stop::MissingReceipt)?", "entry.usage_reported == Some(1)", "v.reported_attempts == 1",
                "probe.tokens = token_count(entry)", "v.priced_attempts == 1", "v.known_cost == entry.cost", "v.is_finite() && *v >= 0.0",
                "(v * 1_000_000.0).ceil()", 'outcome != Some("completed")', 'outcome == Some("cancelled")', "Stop::ProviderFailed",
                "if sent.is_none()", "probe.stop.get_or_insert(Stop::Interrupted)", "probe.attempts != 1", "probe.receipt.is_none()",
                "sent != Some(probe.attempts)", "probe.stop.get_or_insert(Stop::MissingReceipt)", "probe.tokens.is_none() || probe.cost_microusd.is_none()",
                "probe.stop.get_or_insert(Stop::MissingUsage)", "row.in_flight.checked_sub(1).ok_or(Stop::MissingReceipt)?",
                "row.attempts.saturating_add(probe.attempts)", ".zip(probe.tokens)", ".zip(probe.cost_microusd)", "row.probes.push(probe);", "Ok(reason)",
            )),
            (gate["REFINEMENT"] + "dispatch.rs", "fn token_count(", ("tokens.cache.read", "tokens.cache.write", "count.fract() != 0.0", "sum.checked_add(count as u64)")),
        )
        self.check_trial_launch_changes([
            *((recovery, after, "probe.verified = None;", "probe.verified = Some(true);") for after in (
                'outcome != Some("completed")', "if sent.is_none()", "sent != Some(probe.attempts)",
            )),
            *((recovery, after, "a.checked_add(b)", "Some(a)") for after in (".zip(probe.tokens)", ".zip(probe.cost_microusd)")),
            (recovery, "fn settle(", "let reason = probe.stop;", "probe.tokens = Some(0); let reason = probe.stop;"),
        ])

    def test_trial_owner_is_sealed_for_the_exact_database_event_and_repository(self):
        recovery = gate["REFINEMENT"] + "recovery.rs"
        dispatch = gate["REFINEMENT"] + "dispatch.rs"
        self.check_trial_omissions(
            (gate["CORE"] + "session/refinement.rs", "mod plan;", ("mod recovery;", "pub use recovery::{Owner, begin_owner, recover};")),
            (recovery, "impl Marker {", (
                "id.as_lossless() != &event.aggregate_id", 'event.type_.as_str() != Some("session.created.2")',
                'fields.field::<session::Scope>("scope") != Ok(session::Scope::Bound)', 'fields.optional::<session::Id>("parentID") != Ok(None)',
                'fields.field::<f64>("created") != Ok(event.created as f64)', 'fields.field::<model::Ref>("model").is_err()',
                'fields.field::<LosslessString>("agent").is_err()', 'rule.action.as_str() == Some("*")', 'rule.resource.as_str() == Some("*")',
                'rule.effect.0.as_str() == Some("deny")', "std::fs::canonicalize(directory).map_err(|_| Stop::Scope)? != task.root",
                "session: event.aggregate_id.as_str()", "creation: event.id.as_str()", "created: event.created", "payload: digest(&prompt_cache::canonical_json(&event.data))",
                "repository: task.repository().to_owned()", "task: task.id().to_owned()", "revision: digest(task.revision())", "previous: locked.state.rows.last()",
                "db.database_identity", "db.generation", "directory.as_os_str().as_encoded_bytes()", "self.bytes(client, directory)?",
                "hmac::sign(", "hmac::verify(", "&marker.bytes(client, directory)?", "&tag,",
            )),
            (recovery, "fn begin_owner(", (
                "Task::check_pressure(Some(store), Duration::ZERO)?;", "exec::spawn_blocking(move ||", "Locked::acquire(&data, &task, None)?",
                "Marker::new(&event, &task, &locked)?", "marker.seal(&client, &locked.directory)?", "client: client.downgrade()",
                "lease: locked.owner", "let _control = control;", "tx.get::<KvTable>(&key(&OWNER.into()))?.is_some()", "Stop::Busy",
                "tx.get::<SessionTable>(&id)?.is_some()", "tx.get::<SequenceTable>(&id)?.is_some()", "get::<EventTable>(&key(&claim.marker.creation.as_str().into()))?",
                "Stop::RepeatedOwner", "set_kv(", "JsonValue::String(claim.sealed.as_ref().into())", "claim.marker.created,", ".map_err(storage)??;", "Ok(owner)",
            )),
            (recovery, "impl Owner {", (
                "digest(&self.sealed)", "self.directory != directory", "self.marker.task != task.id()", "self.marker.repository != task.repository()",
                "self.marker.revision != digest(task.revision())", "Ok(self.lease.clone())", "!self.client.refers_to(client)",
                "id.as_lossless().as_str() != Some(self.marker.session.as_str())", "State::read(&mut snapshot, id, &self.sealed)",
                "state.validate(&self.marker)?", "state.session.is_some().then_some(()).ok_or(Stop::Scope)",
            )),
            (dispatch, "fn run(", (
                "let guard = runtime.owner.clone();", "!read_receipts(&store, &session.id, 1)?.is_empty()", "guard.check(&store.client, &session.id)?;",
                "task.admit(&path, limits, &cancel, Some(&guard), prior.as_ref())?", "execution.ticket.save(&mut row, true).await?;",
            )),
            (dispatch, "fn authorization(", ("let guard = self.runtime.owner.clone();", "guard.check(&bound.store.client, &session.id)?;")),
        )

    def test_trial_recovery_needs_both_nonblocking_private_locks_and_preserves_active_work(self):
        budget = gate["REFINEMENT"] + "budget.rs"
        recovery = gate["REFINEMENT"] + "recovery.rs"
        self.check_trial_omissions(
            (budget, "const OWNER:", ('"owner.lock"', '"control.lock"')),
            (budget, "fn lock(", (
                "Access::Inspect | Access::Owner => OWNER", "Access::Control | Access::TryControl => CONTROL", ".create(create)",
                "!matches!(access, Access::Inspect)", ".truncate(false)", "custom_flags(staging::unix::FLAGS)", "!meta.is_file() || !private(&meta)",
                "Access::Inspect => file.try_lock_shared()", "Access::Owner | Access::TryControl => file.try_lock()", "fs::TryLockError::WouldBlock => Stop::Busy",
            )),
            (budget, "fn acquire(", (
                "data.starts_with(&task.root)", "if guard.is_none()", "ycoding_crash::ensure_private_directory(&directory)",
                "let control = lock(&directory, Access::TryControl, initialize)?", "guard.lease(&directory, task)?", "lock(&directory, Access::Owner, initialize)?",
                "let state = journal(&directory)?;", "row.owner_key.is_some() && row.finished_ms.is_none()", "return Err(Stop::Busy)",
            )),
            (budget, "fn interrupted(", (
                "existing(&data)?.ok_or(Stop::Scope)?", "lock(&directory, Access::TryControl, false)?", "lock(&directory, Access::Owner, false)?",
                "let state = journal(&directory)?;",
            )),
            (recovery, "fn recover(", (
                "let prepared = exec::spawn_blocking(move ||", "get_kv(&reader.snapshot().map_err(storage)?, &OWNER.into())", "return Ok(None)",
                "s.len() <= 2048", "Locked::interrupted(&data)?", "Marker::open(sealed, &reader, &locked.directory)?",
                "session::Id::new(marker.session.as_str())", "State::read(&mut reader.snapshot().map_err(storage)?, &id, sealed)", "state.validate(&marker)?;",
                "usage_activity::snapshot(&reader)", "Execution::global().is_some_and(|current| current.is_active(&id))",
                "chain(&activity.contributors)", "session == &id", "return Err(Stop::Busy);", "locked.control,", "locked.owner,", "return Ok(false);",
            )),
        )
        self.check_trial_launch_changes([
            (budget, "fn interrupted(", "Access::TryControl, false", "Access::Control, false"),
            (budget, "fn interrupted(", "Access::Owner, false", "Access::Inspect, false"),
            (recovery, "fn recover(", "get_kv(", "get_kv(&reader.snapshot()?, &OTHER.into())?; get_kv("),
            (recovery, "fn recover(", "let (retired, _leases)", "drop(owner); let (retired, _leases)"),
        ])

    def test_trial_renamed_owner_queued_input_and_foreign_activity_block_removal(self):
        recovery = gate["REFINEMENT"] + "recovery.rs"
        self.check_trial_omissions(
            (recovery, "fn read(", (
                "let prefix = key(id.as_lossless())", "prefix: Some(&prefix)", "order: IndexOrder::Ascending", "get::<KvTable>(&key(&OWNER.into()))?",
                "v.as_str() == Some(sealed)", "reader.get::<TaskTable>(&prefix)?.is_some()", "range::<PendingTable>(PENDING_ORDER, query(1))?",
                'range::<SessionTable>("session_parent_idx", query(1))?', 'range::<GroupTable>("coordination_group_master_idx", query(1))?',
                'range::<MemberTable>("coordination_member_session_idx", query(1))?', "reader.get::<SessionTable>(&prefix)?", "reader.get::<SequenceTable>(&prefix)?",
                "session.is_some() != sequence.is_some()", "seq.owner_id.is_some()", "!(0..=i64::from(MAX_CALLS) + 1).contains(&seq.seq)",
                'range::<EventTable>("event_aggregate_seq_idx", query(MAX_CALLS as usize + 3))?', "events.len() != sequence.map_or(0, |seq| seq.seq as usize + 1)",
                "range::<RequestTable>(", "provider_request::REQUEST_ORDER", "query(MAX_CALLS as usize + 1)",
            )),
            (recovery, "fn validate(", (
                "self.receipts.is_empty().then_some(()).ok_or(Stop::Scope)", "info::from_row(session)", "self.events.first().ok_or(Stop::Scope)?",
                'field("sessionID", &owner.id)', 'field("projectID", &owner.project_id)', 'field("scope", &owner.scope)', 'field("location", &owner.location)',
                'optional("agent", &owner.agent)', 'optional("model", &owner.model)', 'optional("permissionCeiling", &owner.permission_ceiling)',
                'field("title", &owner.title)', 'field("created", &(session.time_created as f64))', "created.id.as_str() != Some(marker.creation.as_str())",
                "created.created != marker.created", 'created.type_.as_str() != Some("session.created.2")', "created.data != expected",
                "digest(&prompt_cache::canonical_json(&expected)) != marker.payload", "let mut events = self.events.iter().skip(1)",
                "if let Some(binding) = &session.profile_binding", "events.next().ok_or(Stop::Scope)?", 'event.type_.as_str() != Some("session.profile.bound.1")',
                "event.created != marker.created", 'field("sessionID", &session.id)', 'field("binding", binding.value())',
                'event.type_.as_str() != Some("session.provider.request.recorded.3")', "!seen.insert(id)", "&entry.id == id",
                'entry.source.as_str() == Some("harness-probe")', "entry.session_id == session.id", "Some(&entry.agent) == session.agent.as_ref()",
                "Some(&entry.model) == session.model.as_ref()", "seen.len() != self.receipts.len()",
                *(f"session.{field}.is_some()" for field in ("parent_id", "fork_session_id", "revert", "time_archived", "time_removed", "time_pinned", "time_suspended", "autonomy", "origin")),
            )),
        )
        self.check_trial_launch_changes([
            (recovery, "fn validate(", "let expected =", "return Ok(()); let expected ="),
            (recovery, "fn validate(", "if let Some(binding)", "if false && let Some(binding)"),
            (recovery, "fn read(", "range::<PendingTable>", "range::<EventTable>"),
            (recovery, "fn read(", "seq.owner_id.is_some()", "seq.owner_id.is_none()"),
        ])

    def test_trial_reconciliation_handles_pre_admission_unreceipted_cancelled_and_finished_crashes(self):
        recovery = gate["REFINEMENT"] + "recovery.rs"
        budget = gate["REFINEMENT"] + "budget.rs"
        evidence = gate["REFINEMENT"] + "evidence.rs"
        self.check_trial_omissions(
            (recovery, "fn reconcile(", (
                "let journal = &mut locked.state", "last_mut()", "row.owner_key.as_deref() == Some(owner)",
                "journal.rows.last().map(|row| &row.id) != marker.previous.as_ref()", "!state.receipts.is_empty()", "!journal.pending.is_empty()",
                "return Ok(false);", "state.session.as_ref().ok_or(Stop::Scope)?", "row.repository != marker.repository", "row.task_id != marker.task",
                "row.snapshot != marker.revision", "session.agent.as_ref().ok_or(Stop::Scope)?", "unmatched(row, state.receipts.clone())?",
                "if row.finished_ms.is_some()", "return if entries.is_empty()", "row.in_flight as usize != journal.pending.len()",
                "for slot in journal.pending.drain(..)", "slot.take(&mut entries, id, agent)?", "continue;", "arm: slot.arm", "guidance: slot.guidance",
                "receipt: None", "attempts: 0", "verified: None", "tokens: None", "cost_microusd: None", "cancelled |= settle(row, probe, &entry, None)?",
                "if !entries.is_empty()", "budget::recover(&locked.directory, std::slice::from_mut(row))?;", "row.stop = Some(Stop::Cancelled)", "Ok(true)",
            )),
            (budget, "fn recover(", (
                "filter(|row| row.finished_ms.is_none())", "cancelled(directory, &row.id)?", "row.recovered = true;", "Stop::Cancelled", "Stop::Interrupted",
                "row.finished_ms = Some(row.started_ms.saturating_add(row.elapsed_ms as i64))", "row.incumbent_retained = true;", "if row.in_flight != 0",
                "row.tokens = None;", "row.cost_microusd = None;",
            )),
            (evidence, "fn record(", ("row.owner_key.is_none()", "row.stop.is_some()", "row.finished_ms.is_none()", "row.recovered", "row.cancellation_requested",
                                      "row.in_flight != 0", "probe.attempts != 1", "probe.verified.is_none()", "receipts.insert(id.clone())", "receipts.contains(id)")),
        )
        self.check_trial_launch_changes([
            (recovery, "fn reconcile(", "continue;", "row.in_flight = 0; continue;"),
            (recovery, "fn reconcile(", "let probe = Probe", "helper::stream_observed_with_id(input).await; let probe = Probe"),
            (recovery, "fn reconcile(", "let mut entries =", "row.attempts += 1; let mut entries ="),
            (recovery, "fn reconcile(", "verified: None", "verified: Some(true)"),
            (recovery, "fn reconcile(", "Ok(true)", "history.record(row)?; Ok(true)"),
            (budget, "fn recover(", "row.recovered = true;", "row.recovered = true; row.in_flight = 0;"),
            (budget, "fn recover(", "row.tokens = None;", "row.tokens = Some(0);"),
        ])

    def test_trial_retirement_rechecks_the_same_state_and_removes_once_in_the_same_write(self):
        recovery = gate["REFINEMENT"] + "recovery.rs"
        lifecycle = gate["CORE"] + "session/lifecycle.rs"
        self.check_trial_omissions(
            (recovery, "impl Reader for Commit", ("self.0.get::<T>(key)", "self.0.index_range::<T>(index, query)")),
            (recovery, "fn recover(", (
                "if reconcile(&mut locked, &state, &marker, &digest(sealed), &id)?", "locked.state.write(&locked.directory)?;",
                "sealed.to_owned()", "let Some((control, owner, id, state, sealed)) = prepared", "let (retired, _leases) = client", ".submit(move |tx|",
                "State::read(&mut Commit(tx), &id, &sealed)? != state", "return Err(Error::Rejected(FOREIGN));", "if state.session.is_some()",
                "lifecycle::workspace_removal(", "projector::random_event_id()?.into_lossless()", "projector::append(tx, &event)?;",
                "remove_kv(tx, &OWNER.into())?", "(control, owner)", ".await", "Ok(retired)",
            )),
            (lifecycle, "fn workspace_removal(", ("id: event_id", "aggregate_id: id.as_lossless().clone()", 'type_: "session.archived.2"',
                                                  'field("sessionID", id)', 'field("removed", &true)')),
            (lifecycle, "fn change_when(", ("Change::RemoveFromWorkspace if row.time_removed.is_none()", "append(tx, &workspace_removal(&id, event_id, created))?")),
        )
        self.check_trial_launch_changes([
            (recovery, "fn recover(", "let mut locked =", "let _ = helper::stream_observed(input); let mut locked ="),
            (recovery, "fn recover(", "locked.state.write(&locked.directory)?;", "let _ = locked.state.write(&locked.directory);"),
            (recovery, "fn recover(", "if State::read(", "remove_kv(tx, &OWNER.into())?; if State::read("),
            (recovery, "fn recover(", "projector::append(tx, &event)?;", "projector::append(tx, &event)?; projector::append(tx, &event)?;"),
            (recovery, "fn recover(", "remove_kv(tx, &OWNER.into())?", "true"),
            (recovery, "remove_kv(tx,", ".await", ""),
            (recovery, "fn recover(", "Ok(retired)", "Ok(true)"),
        ])

    def test_trial_unresolved_capacity_stays_charged_and_inspection_is_read_only(self):
        budget = gate["REFINEMENT"] + "budget.rs"
        cli = gate["RUNTIME"] + "launch/trials.rs"
        self.check_trial_omissions(
            (budget, "fn reserve_inner(", (
                "control: _control", "Locked::acquire(data, self, guard)?", "guard.map(Owner::key)", "recover(&directory, rows)?",
                "row.owner_key == owner_key", "row.started_ms >= started_ms - DAY", ".filter(|row| row.repository == self.repository())",
                "daily.collect::<Vec<_>>()", "scoped.collect::<Vec<_>>()", "u64::from(entry.attempts) + u64::from(entry.in_flight)",
                "entry.tokens.unwrap_or(entry.reserved_tokens)", "entry.reserved_microusd", "attempts > 64 * scale", "tokens > 262_144 * scale",
                "cost > 4_000_000 * scale", "_owner: owner", "ticket.checkpoint()?;", "snapshot: digest(self.revision())", "owner_key,",
                "rows.push(row.clone());", "state.write(&ticket.directory)?;",
            )),
            (budget, "fn results(", ("scope(repository)?", "retained(data, |row| row.repository == repository)")),
            (budget, "fn retained(", ("existing(data)?", "lock(&directory, Access::Inspect, false)", "recover(&directory, &mut rows)?",
                                       "row.cancellation_requested = cancelled(&directory, &row.id)?", "eligible(row) && row.started_ms >= cutoff", "rows.reverse()")),
            (budget, "fn lineage(", ("scope(repository)?", "state.retain_history();", ".remove(repository)")),
            (cli, "fn settled_usage(", ("row.attempts > 0", "row.in_flight == 0")),
            (cli, "fn public_summary(", ('["ownerKey", "repository"]', 'object.remove(&key.into())', "if !settled_usage(row)",
                                         '["tokens", "costMicrousd"]', 'object.insert(key.into(), JsonValue::Null)', 'JsonValue::Bool(false)')),
            (cli, "fn results(", ("refinement::results(data, &repository()?)?", "public_summary(rows.iter().find(", "rows.iter().map(public_summary)")),
            (cli, "fn status_line(", ("(true, 1, None, Some(success))", '"no verified checks"', '"recovered without replay"')),
        )
        self.check_trial_launch_changes([
            (budget, "fn retained(", "rows.reverse();", "state.write(&directory)?; rows.reverse();"),
            (budget, "fn retained(", "Access::Inspect, false", "Access::Owner, true"),
            (budget, "fn lineage(", "state.retain_history();", "state.retain_history(); state.write(&directory)?;"),
            (cli, "fn public_summary(", "Ok(JsonValue::Object(object))", "Ok(row.json().into())"),
            (cli, "fn results(", "let rows =", "refinement::recover(data, &client).await?; let rows ="),
            (cli, "fn status(", "let mut lines =", "refinement::cancel(data, &id)?; let mut lines ="),
        ])

    def test_trial_six_crash_boundaries_and_both_lock_controls_are_registered_separately(self):
        dispatch = gate["REFINEMENT"] + "dispatch.rs"
        cases = gate["REFINEMENT"] + "recovery_tests.rs"
        self.assertNotIn(cases, gate["source_files"]("apps/core/src/session/refinement", "*.rs"))
        self.check_trial_omissions(
            (dispatch, "#[cfg(test)]", ('#[path = "recovery_tests.rs"]', "mod recovery_tests;")),
            (cases, "macro_rules! crash_case", (
                "#[test]", "restart(Boundary::$boundary, stringify!($name))", "crash_after_creation_before_admission, Created",
                "crash_after_reservation_without_a_receipt, Reserved", "crash_after_cancelled_receipt_before_journal_settlement,",
                "crash_after_final_save_before_cleanup, Finished", "preserve_renamed_owner, Renamed", "preserve_new_queued_input, Queued",
            )),
            (cases, "fn crash(", (
                "Store::initialize(", "store.create(create(&neighbor))", "refinement::begin_owner(data, &store, &task, &event)", "store.create(event)",
                "if at == Boundary::Created", "if at == Boundary::Finished", "ticket.save(&mut row, true)", "Change::Rename(", "Delivery::Queue",
                "prepare_probe(", "ticket.reserve_batch(&mut row, vec![pending])", "if at == Boundary::Reserved", "cancel.cancel();",
                "helper::stream_observed_with_id(", "assert_eq!(handoff.state().sends, 0)", "&receipts[0].id == request_id.as_lossless()",
            )),
            (cases, "fn contention(", ('"owner.lock"', '"control.lock"', "lock.try_lock().unwrap()", "guard.join().unwrap() && released",
                                        "assert_eq!(result, Err(Stop::Busy)", "store.client.versions_current(&before)", "journal(data) == charges")),
            (cases, "fn restart(", (
                "Some(EXIT_AT_BOUNDARY)", "for pass in 0..2", "Store::open(", "contention(&runtime, &data.0, &store)", "refinement::recover(&data.0, &store.client)",
                "assert_eq!(recovered, Err(Stop::Scope))", "assert_eq!(recovered, Ok(pass == 0))", "store.log(&neighbor, None, 3).unwrap() == untouched",
                "read_receipts(&store, &id, 2).unwrap() == receipts", "assert_eq!(row.attempts, 0)", "(row.tokens, row.cost_microusd), (None, None)",
                "probe.receipt, Some(digest(receipt.id.as_str().unwrap()))", "assert_eq!(row.in_flight, 0)", "assert_eq!(row.in_flight, 1)",
                "!row.recovered && row.json() == before[0].json()", "log == owner_log && journal(&data.0) == bytes", "owner.archived && owner.removed.is_some()",
                "Some(state) == first", "db.shutdown().unwrap()",
            )),
        )

    def test_trial_identity_cannot_be_shadowed_or_replaced_after_validation(self):
        dispatch = gate["REFINEMENT"] + "dispatch.rs"
        helper = gate["CORE"] + "tools/policy/helper.rs"
        requests = gate["CORE"] + "session/provider_request.rs"
        self.check_trial_launch_changes([
            (dispatch, "fn run(", "let guard =", "refinement::run(extra); let guard ="),
            (dispatch, "fn run(", "let settings =", "return Err(Stop::Busy); let settings ="),
            (dispatch, "fn run(", "let settings =", "let guard = other; let settings ="),
            (dispatch, "fn authorization(", "let bound =", "let guard = other; let bound ="),
            (dispatch, "fn authorization(", "let bound =", "let session = other; let bound ="),
            (dispatch, "fn before_send(", "let duplicate =", "let check = || Ok(()); let duplicate ="),
            (helper, "fn submit(", "let fields = provider_request::recorded_fields(", "let pending = other; let fields = provider_request::recorded_fields("),
            (helper, "fn submit(", "let session =", "let attempts = 1; let session ="),
            (helper, "fn submit(", "let source = self.input.source", 'let source = "title"'),
            (helper, "fn start<S: Events>(", "let clock =", "let pending = other; let clock ="),
            (requests, "fn begin_provider_request_with_pending_id(", "let session =", "let id = new_id()?; let session ="),
            (requests, "fn begin_provider_request_with_pending_id(", "let reason =", "let id = new_id()?; let reason ="),
            (requests, "fn apply(", "let model_document =", "let id = another; let model_document ="),
            (requests, "fn apply(", "let model_document =", "let session_id = other; let model_document ="),
        ])

    def test_trial_recovery_cannot_be_test_only_disabled_or_skipped(self):
        module = gate["CORE"] + "session/refinement.rs"
        cases = gate["REFINEMENT"] + "recovery_tests.rs"
        self.check_trial_launch_changes([
            (module, "mod plan;", "mod recovery;", "#[cfg(test)]\nmod recovery;"),
            (module, "mod plan;", "pub use recovery::", "#[cfg(test)]\npub use recovery::"),
            (cases, "macro_rules! crash_case", "crash_case!(preserve_renamed_owner, Renamed);",
             "#[cfg(any())]\ncrash_case!(preserve_renamed_owner, Renamed);"),
            (cases, "macro_rules! crash_case", "#[test]", "#[test]\n        #[ignore]"),
            (cases, "fn restart(", "let mut first =", "if true {return;} let mut first ="),
            (cases, "fn crash(", "let task =", "process::exit(EXIT_AT_BOUNDARY); let task ="),
            (cases, "fn contention(", "let charges =", "if true {return;} let charges ="),
        ])
        sources = {p: gate["production"](gate["read"](p)) for p in gate["TRIAL_LAUNCH_PATHS"]}
        for missing in sources:
            with self.subTest(missing=missing):
                errors = gate["check_trial_launch"]({p: src for p, src in sources.items() if p != missing})
                self.assertEqual(errors, [f"missing trial launch source: {missing}"])

    def test_trial_live_guards_and_quota_cannot_be_bypassed_by_stale_owner_or_empty_history(self):
        budget = gate["REFINEMENT"] + "budget.rs"
        dispatch = gate["REFINEMENT"] + "dispatch.rs"
        self.check_trial_launch_changes([
            (budget, "fn reserve_inner(", "let charged =", "let rows = Vec::new(); let charged ="),
            (budget, "fn reserve_inner(", "let charged =", "rows.clear(); let charged ="),
            (budget, "fn reserve_inner(", "let charged =", "let limits = Limits::default(); let charged ="),
            (budget, "fn reserve_inner(", "let started_ms =", "rows.clear(); let started_ms ="),
            (budget, "fn latest(", "Ok(retained(", "write(data, CANCEL, id)?; Ok(retained("),
            (budget, "fn latest(", "Ok(retained(", "refinement::recover(data, &client).await; Ok(retained("),
            (budget, "fn rollback(", "if state", "if false && state"),
            (budget, "fn cancel(", "row.id == id", "row.id != id"),
        ])
        self.check_trial_omissions(
            (budget, "fn read<T:", ("!private(&meta)", "meta.len() > max", "file.take(max + 1)", "bytes.len() as u64 != meta.len()")),
            (budget, "fn rollback(", ("lock(&directory, Access::Control, false)?", "lock(&directory, Access::Inspect, false)?", "row.finished_ms.is_none()")),
            (dispatch, "fn owner(", ("record.archived", "record.removed.is_some()", "record.goal_active", "store.index_is_degraded()",
                                     "index.has_any_open_review_in_family(id.as_lossless())", "!index.children_of(id.as_lossless()).is_empty()",
                                     "!index.activity.running.is_empty()", "!index.status.pending_sessions.is_empty()", "!index.status.active_tasks.is_empty()",
                                     "!index.status.active_goal_sessions.is_empty()", "!index.status.durable_waiting.is_empty()")),
            (dispatch, "fn check_owner(", ("current.permission_ceiling != self.owner.permission_ceiling", "prior.expires_ms <= now()")),
        )

    def test_trial_owner_projection_keeps_binding_and_both_workspace_removal_fields(self):
        projector = gate["CORE"] + "session/projector.rs"
        self.check_trial_omissions(
            (gate["CORE"] + "session/runner/ingress.rs", "fn create(", (
                "selection.profile.is_some()", "resolve_model(&selection, &saved, inherited_binding)", "resolved.binding", "store.create_with_binding(event, binding).await?",
            )),
            (projector, "fn create_with_binding(", ("append(tx, &event)?;", "bind_profile(tx, &event, &binding)?;")),
            (projector, "fn bind_profile(", ("aggregate_id: created.aggregate_id.clone()", "created: created.created", 'type_: "session.profile.bound.1"',
                                           'field("sessionID", &created.aggregate_id)', 'field("binding", binding)')),
            (projector, "fn append(", ("publish_record(tx, event, None)",)),
            (projector, "fn publish_record(", ("let appended = tables::append(tx, event, None)?;", "fold_decoded(tx, &event, decoded).map_err(|error| tx.reject(error))?;")),
            (projector, 'Some("session.archived.2") =>', ('.optional::<bool>("removed")', "row.time_archived.get_or_insert(event.created);", "if removed",
                                                         "row.time_removed.get_or_insert(event.created);", "SessionTable::put(tx, &row)?;")),
            (projector, "fn fold_decoded(", ("_ => return super::message_updater::fold(tx, event, &decoded.0)",)),
            (gate["CORE"] + "session/message_updater.rs", 'Some("session.profile.bound") =>', (
                'object.optional("binding").map_err(record_error)?', "session.profile_binding = binding.as_ref().map(Document::from_domain).transpose()?;",
                "SessionTable::put(tx, &session)",
            )),
            (gate["REFINEMENT"] + "dispatch.rs", "fn run(", ("owner(runtime.store, runtime.session)?", "current.permission_ceiling.as_ref() != Some(&agent.permissions)",
                                                                "current.agent.as_ref() != Some(&agent.id)", "route_quota(runtime.quota, selected)?;")),
        )

    def test_trial_journal_keeps_durable_identity_out_of_public_records(self):
        module = gate["CORE"] + "session/refinement.rs"
        recovery = gate["REFINEMENT"] + "recovery.rs"
        budget = gate["REFINEMENT"] + "budget.rs"
        self.check_trial_launch_changes([
            (module, "pub struct Probe {", "pub arm: Arm,", "pub arm: Arm, pub request_id: String,"),
            (module, "pub struct Summary {", "pub probes: Vec<Probe>,", "pub probes: Vec<Probe>, pub pending: Vec<String>,"),
            (module, "pub struct Summary {", "owner_key: Option<String>,", "owner_key: Option<String>, pub session: String,"),
            (module, "pub struct Summary {", "pub repository: String,", '#[serde(rename = "repo")] pub repository: String,'),
            (module, "pub struct Probe {", "pub receipt: Option<String>", "pub receipt: String"),
            (module, "impl Summary {", "serde_json::to_string(self)", "serde_json::to_string(&self.probes)"),
            (budget, "struct Journal {", "pub(super) rows:", "#[serde(skip)] pub(super) rows:"),
            *((recovery, "struct PendingProbe {", field, "#[serde(skip)] " + field) for field in (
                "request: String", "arm: Arm", "guidance: Vec<Guidance>", "route: String", "system: String", "tools: String",
            )),
            *((recovery, "struct Marker {", field, "#[serde(skip)] " + field) for field in (
                "session: String", "creation: String", "payload: String", "repository: String", "task: String", "revision: String", "previous: Option<String>",
            )),
        ])

    def test_provider_cache_subtotals_are_optional_feature_row_fields(self):
        schema = gate["block"]("apps/schema/src/feature_value.rs", "record_type!(Row {", "});")
        required, separator, optional = schema.partition("} {")
        self.assertTrue(separator)
        proto = gate["block"]("protocol/ycoding/v5/resources.proto", "message FeatureValue_Row {", "\n}")
        generated = "apps/shared/src/protocol/generated/v5/"
        binding = gate["block"](generated + "ycoding/v5/resources_pb.ts", "export type FeatureValue_Row = ", "\n}")
        contract = gate["block"](generated + "contract.ts", '"ycoding.v5.FeatureValue_Row": {', "\n  },")
        for name, tag in (("cacheReadTokens", 46), ("cacheWriteTokens", 47)):
            field = gate["snake"](name)
            with self.subTest(schema=name):
                self.assertNotIn(field, required)
                self.assertEqual(optional.count(f'{field}: Finite => "{name}"'), 1)
            with self.subTest(proto=name):
                self.assertEqual(proto.count(f"optional double {name} = {tag};"), 1)
            with self.subTest(binding=name):
                self.assertEqual(binding.splitlines().count(f"  {name}: number"), 1)
            with self.subTest(contract=name):
                descriptor = f'tag: {tag}, name: "{name}", type: 1, required: false, repeated: false, target: ""'
                self.assertEqual(gate["compact_expression"](contract).count(gate["compact_expression"](descriptor)), 1)

    def test_provider_cache_producers_keep_both_counters_and_reported_flags(self):
        usage = gate["CORE"] + "session/usage.rs"
        runner = gate["CORE"] + "session/runner/mod.rs"
        helper = gate["CORE"] + "tools/policy/helper.rs"
        request = gate["CORE"] + "session/provider_request.rs"
        records = "apps/store/src/resources/records.rs"
        codec = "apps/store/src/session/codec.rs"
        sites = [
            ("apps/ai/src/route.rs", "fn normalize_input_usage(", "cache_read_input_tokens: read"),
            ("apps/ai/src/route.rs", "fn normalize_input_usage(", "cache_write_input_tokens: write"),
            (usage, "fn valid_counter(", "value.is_finite() && value >= 0.0"),
            (usage, "fn add(self, next: Self)", "self.counts[index] + next.counts[index]"),
            (usage, "fn observe(", "*self = self.add(attempt)"),
            (runner, "fn settle_handoff(", "self.attempts.fetch_add(sends, Ordering::Relaxed)"),
            (runner, "fn request_usage(", ".or(latest.as_ref())"),
            (runner, "fn request_usage(", "AttemptUsage::reported(report, costs, route_id, context_used)"),
            (runner, "fn record_request(", "let tokens = totals.tokens()"),
            (runner, "fn record_request(", "attempts: work.attempts.load("),
            (runner, "fn reroute(", "tokens: &totals.tokens()"),
            (helper, "impl<S: Events> Settlement", "self.totals.observe("),
            (helper, "fn submit(", "let tokens = self.totals.tokens()"),
            (gate["CORE"] + "voice_usage.rs", "fn record(", "cache_read_reported: cache.map(|_| true)"),
            (gate["CORE"] + "voice_usage.rs", "fn record(", "cache_write_reported: None"),
            (gate["CORE"] + "session/projector.rs", "fn fold_decoded(", "super::provider_request::apply(tx, &object, &event.aggregate_id)?"),
            (request, "fn recorded_fields(", "request_fields(begin, &pending.id, pending.request, completion)"),
            (request, "fn request_fields(", '.field("attempts", &f64::from(completion.attempts))'),
            (request, "fn request_fields(", '.field("tokens", completion.tokens)'),
            (request, "fn apply(", 'let tokens: token_usage::Info = object.field("tokens")'),
            (request, "fn apply(", "let mut tokens_document = Document::from_domain(&tokens)?"),
            (request, "UsageAnalyticsRequestTable::insert(", "tokens: tokens_document,"),
            (records, "fn pack(", "insert(CACHE_WRITE.into(), JsonValue::Bool(value == 1))"),
            (records, "fn unpack(", "*reported = Some(i64::from(*value))"),
            (records, "impl RequestCoverage for UsageAnalyticsRequest", "&mut self.cache_write_reported"),
            (records, 'UsageAnalyticsRequest, "usage_analytics_request",', "cache_read_reported: Option<i64>"),
            (records, 'UsageAnalyticsRequest, "usage_analytics_request",', "4 => cache_write_reported: Option<i64>"),
            (records, 'Request, "session_provider_request",', "cache_read_reported: Option<i64>"),
            (records, 'Request, "session_provider_request",', "4 => cache_write_reported: Option<i64>"),
            (records, "impl RequestCoverage for Request", "&mut self.cache_write_reported"),
            (codec, "macro_rules! table", "$codec::pack($r)?"),
            (codec, "macro_rules! table", "if version == $write"),
            (codec, "macro_rules! table", "$codec::unpack(&mut record)?"),
            (gate["CORE"] + "usage_view.rs", "readable::<UsageAnalyticsRequestTable>(", "features.request(&row, &model, timing.as_ref())"),
        ]
        for axis, marker in (("read", "reported"), ("write", "written")):
            name = f"cache{axis.title()}Reported"
            sites.extend([
                (usage, "impl Default for AttemptUsage", f"{axis}_reported: true"),
                (usage, "fn missing(", f"{axis}_reported: false"),
                (usage, "fn reported(", f"normalized.cache.{axis}.get()"),
                (usage, "fn reported(", f"{axis}_reported: valid_counter(report.cache_{axis}_input_tokens)"),
                (usage, "fn add(self, next: Self)", f"{axis}_reported: self.{axis}_reported && next.{axis}_reported"),
                (usage, "fn tokens(self)", f'.field("{axis}", &{axis})'),
                (usage, "fn tokens(usage:", f"usage.cache_{axis}_input_tokens"),
                (runner, "fn record_request(", f"cache_{axis}_reported: settlement.map(|_| totals.{axis}_reported)"),
                (runner, "fn reroute(", f"cache_{axis}_reported: Some(totals.{axis}_reported)"),
                (helper, "fn submit(", f"cache_{axis}_reported: cache.then_some(self.totals.{axis}_reported)"),
                (request, "fn request_fields(", f'.optional("{name}", &completion.cache_{axis}_reported)'),
                (request, "fn apply(", f'.optional("{name}")'),
                *((request, table + "::insert(", f"cache_{axis}_reported: {marker}.map(i64::from)")
                  for table in ("RequestTable", "UsageAnalyticsRequestTable")),
            ])
        self.check_publication_edges(sites)

    def test_provider_cache_wire_rejects_lost_fields_and_renumbered_tags(self):
        generated = "apps/shared/src/protocol/generated/v5/"
        schema = "apps/schema/src/feature_value.rs"
        changes = []
        for axis, tag, other, wrong_tag in (("read", 46, "write", 47), ("write", 47, "read", 46)):
            name = f"cache{axis.title()}Tokens"
            descriptor = f'name: "{name}",'
            changes.extend([
                (schema, "record_type!(Row {", f'cache_{axis}_tokens: Finite => "{name}"', ""),
                (schema, "record_type!(Row {", f'cache_{axis}_tokens: Finite => "{name}"', f'cache_{other}_tokens: Finite => "{name}"'),
                (schema, "impl DomainDecode for Report", f"{axis}.get() < 0.0", f"{axis}.get() <= 0.0"),
                (schema, "impl DomainDecode for Report", f"t.cache.{axis} != {axis}", f"t.cache.{other} != {axis}"),
                ("protocol/ycoding/v5/resources.proto", "message FeatureValue_Row {", f"optional double {name}", f"required double {name}"),
                ("protocol/ycoding/v5/resources.proto", "message FeatureValue_Row {", f"{name} = {tag};", f"{name} = {wrong_tag};"),
                (generated + "ycoding/v5/resources_pb.ts", "export type FeatureValue_Row = ", f"{name}: number", f"{name}: bigint"),
                (generated + "ycoding/v5/resources_pb.ts", "export type FeatureValue_Row = ", f"{name}: number", f"{name}: number[]"),
                (generated + "contract.ts", '"ycoding.v5.FeatureValue_Row": {', f"tag: {tag},", f"tag: {wrong_tag},"),
                *((generated + "contract.ts", descriptor, before, after) for before, after in (
                    ("required: false", "required: true"), ("repeated: false", "repeated: true"), ("type: 1,", "type: 4,"),
                )),
            ])
        self.check_publication_changes(changes)

    def test_provider_cache_native_receipts_distinguish_reported_zero_from_missing(self):
        terminal = gate["TUI"] + "usage/features.rs"
        desktop = gate["DESKTOP"] + "gpui_view/usage_page/features.rs"
        self.check_publication_edges([
            *((path, anchor, edge) for path, anchor in ((terminal, "fn tokens("), (desktop, "fn receipt("))
              for edge in ('"0 reported"', 'None => MISSING.to_owned()', "normalized.filter(", "tokens.map(|t| t.cache.read)",
                           "tokens.map(|t| t.cache.write)", "let tokens = row.tokens.as_ref()")),
            (terminal, "fn tokens(", "subtotal(observed, normalized)"),
            (terminal, "fn tokens(", '"Cache read"'),
            (terminal, "fn tokens(", '"Cache write"'),
            (desktop, "fn receipt(", "Cache read {} · Cache write {}"),
        ])

    def test_provider_cache_subtotals_flow_into_independent_client_receipts(self):
        root = gate["CORE"] + "feature_value.rs"
        requests = gate["FEATURE"] + "requests.rs"
        terminal = gate["TUI"] + "usage/features.rs"
        desktop = gate["DESKTOP"] + "gpui_view/usage_page/features.rs"
        web = gate["WEB"] + "usage-feature-receipt.tsx"
        self.check_publication_edges([
            (root, "fn row(", "context_tokens: None"),
            (root, "task_class: None,", "tokens: None"),
            (requests, "fn request(", "request.tokens.domain()"),
            (requests, "fn request(", "m.reported_attempts > 0"),
            (requests, "fn request(", "request.usage_reported == Some(1)"),
            (requests, "fn finish(", "value.tokens = Some(token_usage::Info"),
            (terminal, "fn evidence(", "tokens(row)"),
            (desktop, "fn detail(", "receipt(row, date)"),
            (gate["WEB"] + "usage-features.tsx", "function FeatureComparison(", "<FeatureReceipt row={row()} report={publication()}"),
            *((path, anchor, edge) for axis in ("read", "write") for path, anchor, edge in (
                (root, "fn row(", f"cache_{axis}_tokens: None"),
                (requests, "fn request(", f"request.cache_{axis}_reported"),
                (requests, "fn finish(", f"value.cache_{axis}_tokens"),
                (terminal, f'"Cache {axis}"', f"row.cache_{axis}_tokens"),
                (desktop, "fn receipt(", f"row.cache_{axis}_tokens"),
                (gate["WEB"] + "usage-feature-model.ts", "function featureCacheBound(", f"row.cache{axis.title()}Tokens"),
                (web, "function FeatureReceipt(", f'featureCacheBound(row(), "{axis}")'),
            )),
        ])

    def test_provider_cache_projection_cannot_require_complete_usage_or_invent_zero(self):
        path = gate["FEATURE"] + "requests.rs"
        changes = [
            (path, "impl CacheSubtotal", "let value = value.get();", "if reported != Some(1) { return; } let value = value.get();"),
            (path, "impl CacheSubtotal", "value > 0.0", "value >= 0.0"),
            (path, "impl CacheSubtotal", "value == 0.0 && reported == Some(1)", "value == 0.0"),
            (path, "impl CacheSubtotal", "value > 0.0 ||", "value > 0.0 &&"),
            (path, "impl CacheSubtotal", "*self.tokens.get_or_insert(0.0) += value", "self.tokens = Some(value)"),
            (path, "impl CacheSubtotal", "self.reported += u64::from(reported == Some(1))", "self.reported += 1"),
            (path, "impl CacheSubtotal", "self.reported +=", "self.tokens = Some(0.0); self.reported +="),
            (path, "fn request(", "request.attempts > 0", "request.attempts >= 0"),
            (path, "fn request(", "request.attempts > 0", "request.usage_reported == Some(1)"),
            (path, "fn request(", "let provider = match", "let tokens = tokens.filter(|_| reported); let provider = match"),
            (path, "fn request(", "let provider = match", "let _ = request.tokens.domain(); let provider = match"),
            (path, "fn request(", "let provider = match", "if !reported { return; } let provider = match"),
            (path, "fn request(", "if let Some(measurement) = measured", "if !reported { continue; } if let Some(measurement) = measured"),
            (path, "fn request(", "if let Some(usage) = &tokens", "if reported && let Some(usage) = &tokens"),
            (path, "fn request(", "if let Some(usage) = &tokens", "if !reported { continue; } if let Some(usage) = &tokens"),
            (path, "fn request(", "if reported {", "if request.attempts > 0 {"),
            (path, "fn request(", ".zip([usage.input, usage.output, usage.reasoning])", ""),
            (path, "fn finish(", "Cache subtotals include partial reports.", ""),
            (path, "fn finish(", "self.cache_read.reported,", "self.cache_write.reported,"),
            (path, "fn finish(", "value.cache_read_tokens =", "if self.reported == 0 { return None; } value.cache_read_tokens ="),
            (path, "fn finish(", "value.cache_read_tokens =", "if self.token_totals.is_none() { return Some(value); } value.cache_read_tokens ="),
            (path, "fn finish(", "if let Some([input, output, reasoning])", "value.cache_read_tokens = None; if let Some([input, output, reasoning])"),
            (path, "fn finish(", "if !self.latency.is_empty()", "value.cache_write_tokens = None; if !self.latency.is_empty()"),
        ]
        for axis, other in (("read", "write"), ("write", "read")):
            changes.extend([
                (path, "fn request(", f"usage.cache.{axis}", f"usage.cache.{other}"),
                (path, "fn request(", f"request.cache_{axis}_reported", f"request.cache_{other}_reported"),
                (path, "fn request(", f".cache_{axis}\n", f".cache_{other}\n"),
                (path, "fn finish(", f"self.cache_{axis}.tokens.map", f"self.cache_{other}.tokens.map"),
                (path, "fn finish(", f"self.cache_{axis}.tokens.map", f"self.cache_{axis}.tokens.or(Some(0.0)).map"),
                (path, "fn finish(", f"{axis}: value.cache_{axis}_tokens", f"{axis}: value.cache_{other}_tokens"),
            ])
        self.check_publication_changes(changes)

    def test_provider_cache_rejects_discarded_measurements_and_unreachable_receipts(self):
        usage = gate["CORE"] + "session/usage.rs"
        runner = gate["CORE"] + "session/runner/mod.rs"
        helper = gate["CORE"] + "tools/policy/helper.rs"
        model = gate["WEB"] + "usage-feature-model.ts"
        self.check_publication_changes([
            (usage, "fn reported(", "let cost = estimated_cost_from_llm", "let counts = [0.0; 5]; let cost = estimated_cost_from_llm"),
            (runner, "fn record_request(", "let reported = settlement", "let tokens = AttemptUsage::missing().tokens(); let reported = settlement"),
            (helper, "fn submit(", "let tokens = self.totals.tokens();", "self.totals = AttemptUsage::missing(); let tokens = self.totals.tokens();"),
            (model, "function featureCacheBound(", "const measured =", 'return "not reported"; const measured ='),
            (model, "function featureTokenBound(", "const observed =", 'return "not reported"; const observed ='),
            (model, "function featureCacheBound(", '"0 reported"', '"0reported"'),
            (gate["TUI"] + "usage/features.rs", "fn tokens(", '"0 reported"', '"0reported"'),
            (gate["DESKTOP"] + "gpui_view/usage_page/features.rs", "fn receipt(", '"0 reported"', '"0reported"'),
        ])

    def test_provider_cache_web_and_mobile_retain_cache_only_rows(self):
        shared = "apps/shared/src/remote/usage-features.ts"
        model = gate["WEB"] + "usage-feature-model.ts"
        web = gate["WEB"] + "usage-features.tsx"
        receipt = gate["WEB"] + "usage-feature-receipt.tsx"
        self.check_publication_edges([
            (shared, "const row = ", 'messages["ycoding.v5.FeatureValue_Row"]'),
            (shared, "type RemoteFeatureRow = ", "Fields<typeof row>"),
            (shared, "function fields<", "if (item === undefined) return !field.required"),
            (shared, "function fields<", "field.type !== 1 || finite(item)"),
            (shared, "function validRow(", "!fields(value, row)"),
            (shared, "function validRow(", "if (tokens !== undefined)"),
            (gate["WEB"] + "usage-model.ts", "function cacheCount(", "tokens === 0 && !reported"),
            (model, "const hasResources = ", "hasFeatureCache(row)"),
            (model, "function featureCacheBound(", 'side === "read"'),
            (model, "function featureCacheBound(", 'measured === 0 ? "0 reported"'),
            (model, "function featureCacheBound(", "measured ?? row.tokens?.cache[side]"),
            (model, "function featureTokenBound(", '"not reported"'),
            (web, "function FeatureComparison(", ".some(hasResources)"),
            (web, "function FeatureRow(", "hasFeatureCache(row())"),
            (receipt, "function FeatureReceipt(", "hasFeatureCache(row())"),
            *((path, marker, edge) for axis in ("read", "write") for path, marker, edge in (
                (shared, "function validRow(", f"value.cache{axis.title()}Tokens < 0"),
                (shared, "function validRow(", f"value.cache{axis.title()}Tokens !== tokens.cache.{axis}"),
                (model, "const hasFeatureCache = ", f"row.cache{axis.title()}Tokens !== undefined"),
                (model, "const hasFeatureCache = ", f"cacheCount(row.tokens?.cache.{axis})"),
                (web, "function FeatureRow(", f'featureCacheBound(row(), "{axis}")'),
                (receipt, "function FeatureReceipt(", f'"Cache {axis} tokens"'),
            )),
        ])

    def test_usage_publication_wakes_local_and_remote_readers_only_on_a_changed_build(self):
        composition = gate["RUNTIME"] + "production/composition.rs"
        view = gate["CORE"] + "usage_view.rs"
        tracks = gate["RUNTIME"] + "tracks.rs"
        remote = gate["RUNTIME"] + "connector/transport.rs"
        self.check_publication_edges([
            (view, "fn last_publication(", "self.last_build"),
            (view, "fn last_publication(", ".map(|(built, _)| built)"),
            (composition, "fn build(", "usage_published: watch::Sender::new(())"),
            (composition, "fn start_analytics(", "maintain(reports, inputs, signal, incoming, runtime)"),
            (composition, "fn usage_published(", "self.wake.usage_published.clone()"),
            (composition, "fn maintain_usage(", "let mut announced = None;"),
            (composition, "fn maintain_usage(", "source.views.restore()"),
            (composition, "fn maintain_usage(", "views = Some(source.views.clone());"),
            (composition, "fn maintain_usage(", "wake.usage_published.send_modify(|_| {});"),
            (composition, "source.views.publish()", "source.views.last_publication()"),
            (composition, "source.views.publish()", "publication != announced"),
            (composition, "source.views.publish()", "announced = publication;"),
            (composition, "source.views.publish()", "wake.usage_published.send_modify(|_| {});"),
            (gate["RUNTIME"] + "production.rs", "fn bootstrap(", "usage_published: Some(factory.globals.composition.usage_published())"),
            (tracks, "fn run_index_track(", ".filter(|_| !remote)"),
            (tracks, "fn run_index_track(", "changes.changed().await.ok()?"),
            (tracks, "fn run_index_track(", "changed = publication.fuse()"),
            (tracks, "fn run_index_track(", "IndexNoticeKind::IndexNoticeUsageUpdated"),
            (tracks, "IndexNoticeKind::IndexNoticeUsageUpdated as i32,", "publish_event(&publisher, frame, &mut delivery)"),
            (remote, "if quota_published.is_none()", "core.quota_published.as_ref().map(watch::Sender::subscribe)"),
            (remote, "fn connect(", "invalidation_pending |= raised || quota_changed"),
            (remote, "invalidation_pending |= raised || quota_changed", "v5::control::Kind::InventoryInvalidated"),
            (remote, "let mut quota_wait", "publication.changed().await.is_ok()"),
            (remote, "fn connect(", "changed = quota_wait => Event::UsageChanged(changed)"),
            (remote, "if quota_published.is_none()", 'descriptor.diagnostic_name == "usage.dashboard"'),
            (remote, "if quota_published.is_none()", 'descriptor.diagnostic_name.starts_with("providerUsage.")'),
            (remote, "Event::UsageChanged(changed) =>", "invalidation_pending = true;"),
        ])

    def test_usage_publication_cannot_wake_on_failure_duplicate_or_idle(self):
        composition = gate["RUNTIME"] + "production/composition.rs"
        view = gate["CORE"] + "usage_view.rs"
        notice = "wake.usage_published.send_modify(|_| {});"
        changes = [
            (view, "fn last_publication(", ".map(|(built, _)| built)", ".map(|_| Instant::now())"),
            (view, "fn last_publication(", ".map(|(built, _)| built)", ".map(|(built, _)| built).or_else(|| Some(Instant::now()))"),
            (view, "fn publish_inner(", "return Ok(true);", "*self.last_build.lock().unwrap() = None; return Ok(true);"),
            (composition, "fn maintain_usage(", "if views.is_none()", "if views.is_some()"),
            (composition, "fn maintain_usage(", "let source = inputs", "announced = None; let source = inputs"),
            *((composition, "fn maintain_usage(", "let source = inputs", f"wake.{method}(); let source = inputs")
              for method in ("notify", "notify_usage", "notify_presentations", "notify_quota")),
            (composition, "fn maintain_usage(", "let source = inputs", "let _ = wake.sender.try_send(()); let source = inputs"),
            (composition, "fn maintain_usage(", "let maintained = contained", "needs_retry = true; let maintained = contained"),
            (composition, "fn maintain_usage(", "let source = inputs", "publication_retry = Duration::from_millis(250); let source = inputs"),
            (composition, "source.views.publish()", "if capacity_error(&error)", "announced.take(); if capacity_error(&error)"),
            (composition, "source.views.publish()", "if capacity_error(&error)", "needs_retry &= false; if capacity_error(&error)"),
            (composition, "source.views.publish()", "if publication != announced", "if publication == announced"),
            (gate["RUNTIME"] + "tracks.rs", "fn run_index_track(", "let wake = Arc::new", "publications = None; let wake = Arc::new"),
            (gate["RUNTIME"] + "connector/transport.rs", "let mut quota_published:", "driver.machine.start(0)",
             "quota_published = core.usage_published.as_ref().map(watch::Sender::subscribe); driver.machine.start(0)"),
        ]
        for anchor, edge in (("fn maintain_usage(", "let source = inputs"), ("source.views.publish()", "needs_retry = true;"),
                             ("source.views.publish()", "if capacity_error(&error)"), ("source.views.publish()", "wake.notify_presentations();"),
                             ("source.views.publish()", notice)):
            changes.append((composition, anchor, edge, notice + " " + edge))
        self.check_publication_changes(changes)

    def test_usage_publication_retry_is_bounded_and_only_for_unfinished_work(self):
        path = gate["RUNTIME"] + "production/composition.rs"
        self.check_publication_changes([
            (path, "fn maintain_usage(", "Duration::from_millis(250)", "Duration::from_secs(30)"),
            (path, "source.views.publish()", "matches!(result, Ok(false))", "matches!(result, Ok(true))"),
            (path, "source.views.publish()", "matches!(result, Ok(false))", "result.is_err()"),
            (path, "source.views.publish()", "needs_retry = true;", "needs_retry = false;"),
            (path, "source.views.publish()", "if capacity_error(&error)", "needs_retry = false; if capacity_error(&error)"),
            (path, "source.views.publish()", "let unfinished =", "needs_retry = false; let unfinished ="),
            (path, "source.views.publish()", "let wait_timeout = if unfinished", "let wait_timeout = if needs_retry"),
            (path, "source.views.publish()", "wait_timeout.min(publication_retry)", "publication_retry"),
            (path, "source.views.publish()", "publication_retry * 2", "publication_retry"),
            (path, "publication_retry * 2", ".min(Duration::from_secs(30))", ""),
            (path, "publication_retry * 2", "publication_retry = Duration::from_millis(250);", ""),
            (path, "publication_retry * 2", "incoming.recv_timeout(wait_timeout)", "incoming.recv_timeout(publication_retry)"),
            (path, "fn next_usage_wait(", "wait.min(std::time::Duration::from_secs(30))", "wait"),
            (path, "fn next_usage_wait(", "wait.min(due)", "due"),
            (path, "fn next_usage_wait(", ".map_or(wait, |due| wait.min(due))", ".map_or(wait, |due| wait.min(due)).max(Duration::from_secs(30))"),
            (path, "fn until_next_hour(", "rem_euclid(3_600_000)", "rem_euclid(1_000)"),
            (path, "fn next_usage_wait(", "if needs_retry || overdue", "if overdue"),
            (path, "fn maintain_usage(", "wait.min(next_usage_wait(crate::ids::now_millis(), needs_retry, None))", "wait"),
            (path, "fn next_usage_wait(", "due.is_zero()", "!due.is_zero()"),
        ])

    def test_harness_locations_register_the_same_weak_source_for_publication_and_reads(self):
        production = gate["RUNTIME"] + "production.rs"
        globals_path = gate["RUNTIME"] + "production/globals.rs"
        composition = gate["RUNTIME"] + "production/composition.rs"
        root = gate["CORE"] + "feature_value.rs"
        self.check_publication_edges([
            (production, "fn compose_started(", "ledger.clone()"),
            (production, "fn compose_started(", "usage_views.track_harness(&roots.data, &ledger)"),
            (production, "fn compose_started(", "self.wake_usage()"),
            (production, "fn bootstrap(", "Some(factory.globals.usage_dashboard.clone())"),
            (globals_path, "usage_dashboard::Service::new(", "views.clone()"),
            (globals_path, "fn start_with_catalog(", "usage_views: views"),
            (globals_path, ".bind_reports(", "globals.usage_views.clone()"),
            (composition, "fn bind_reports(", "Some(Inputs {"),
            (composition, "fn maintain_usage(", "source.views.publish()"),
            (gate["CORE"] + "usage_view.rs", "fn track_harness(", "self.harness.track(data, ledger)"),
            (root, "fn track(", "ledger.usage_key(data)"),
            (root, "fn track(", "Arc::downgrade(ledger)"),
            (root, "fn track(", "s.owner.strong_count() > 0"),
            (root, "fn track(", "active.len() < 32"),
            (root, "fn track(", "s.owner.ptr_eq(&owner)"),
            (root, "fn track(", "active.push(Source {"),
        ])

    def test_comparisons_require_current_scope_time_and_distinct_producers(self):
        root = gate["CORE"] + "feature_value.rs"
        ledger = gate["CORE"] + "harness/ledger.rs"
        budget = gate["REFINEMENT"] + "budget.rs"
        self.check_publication_edges([
            (root, "fn collect(", "let Some(since) = since"),
            (root, "fn collect(", "s.owner.upgrade()?"),
            (root, "fn collect(", "ledger.usage_key(data)"),
            (root, "fn collect(", "root != data || !keys.insert(key)"),
            (root, "fn collect(", "owners.push(Arc::downgrade(ledger))"),
            (root, "fn collect(", "ledger.accumulate_since(since, &mut comparison)"),
            (root, "fn collect(", "comparison.incomplete = true"),
            (root, "fn collect(", "lesson_comparison(&comparison)"),
            (root, "lesson_comparison(&comparison)", "rows.push(value)"),
            (root, "fn collect(", "refinement::latest(data, &keys, since)"),
            (root, "fn collect(", "rows.extend(trial_comparison(&latest))"),
            (root, "fn collect(", 'value.status = "unavailable".into()'),
            (root, '"history_unavailable"', "rows.push(value)"),
            (root, "fn collect(", "Learning { rows, owners }"),
            (ledger, "fn usage_key(", 'data.join("repositories").join(key).join("harness")'),
            (ledger, "fn accumulate_since(", "f.assigned_ms >= since && f.assigned_ms <= now"),
            (ledger, "fn accumulate_since(", "family.count(totals, family.trials.values(), now, false)"),
            (ledger, "fn accumulate_since(", "trials.evicted.eligible != 0"),
            (budget, "fn latest(", "row.started_ms >= since"),
            (budget, "fn latest(", "keys.contains(row.repository.as_str())"),
            (budget, "fn latest(", ".next()"),
            (budget, "fn retained(", "eligible(row) && row.started_ms >= cutoff"),
            (budget, "fn retained(", "rows.reverse()"),
        ])

    def test_learning_rows_bind_the_build_before_the_usage_revision_is_visible(self):
        view = gate["CORE"] + "usage_view.rs"
        root = gate["CORE"] + "feature_value.rs"
        handle = "apps/store/src/analytics/mod.rs"
        stage = "apps/store/src/analytics/usage.rs"
        self.check_publication_edges([
            (view, "fn publish_inner(", ".collect(candidate.projection.consent_start, candidate.checked.take())"),
            (view, "fn publish_inner(", "&candidate.learning"),
            (view, "fn publish_inner(", "fingerprint = candidate.learning.digest()"),
            (view, "fn publish_inner(", ".baseline(&self.sessions.client, &data.revision, data.as_of)"),
            (view, "fn publish_inner(", ".bind_usage_features(build, digest)"),
            (view, "handle.publish_usage_with(build,", "features.stage(&client, data, candidate, report)"),
            (view, "handle.publish_usage_with(build,", "features.commit(publications)"),
            (root, "fn digest(", "self.rows.is_empty()"),
            (root, "fn digest(", "self.rows.encode()"),
            (handle, "fn bind_usage_features(", "self.usage_stage()?.features(build, digest)"),
            (handle, "fn publish_usage(", "usage.publish(&self.0.store, build)?"),
            (handle, "fn publish_usage(", "self.update_usage(&usage)"),
            (handle, "fn publish_usage_with<", "usage.publish_with(&self.0.store, build, prepare)?"),
            (handle, "fn publish_usage_with<", "self.update_usage(&usage)"),
            (stage, "fn features(", "*id == build"),
            (stage, "fn features(", "data.feature_digest = Some(digest)"),
            (stage, "fn reuse(", "active.data.aggregates.clone()"),
            (stage, "fn publish(", "data.feature_digest.map("),
            (stage, "fn publish(", "digest.update(source.as_bytes())"),
            (stage, "fn publish(", "digest.update(&feature_digest)"),
            (stage, "fn publish(", "bound.as_ref().unwrap_or(source)"),
            (stage, "fn publish(", 'data.revision = format!("{source}-{pricing}").into()'),
            (stage, "fn publish(", "self.active = Some(Publication {"),
            (gate["RUNTIME"] + "usage_dashboard.rs", "fn read(", "data: wire(&data)?"),
        ])

    def test_learning_cache_checks_each_reader_and_merges_into_a_clean_baseline_once(self):
        root = gate["CORE"] + "feature_value.rs"
        self.check_publication_edges([
            (root, "fn current(", "owner.strong_count() > 0"),
            (root, "fn contains(", "value.learning.rows == learning.rows"),
            (root, "fn baseline(", "value.base.as_ref().unwrap_or(&value.report).clone()"),
            (root, "fn get(", "value.report.clone()"),
            (root, "fn stage(", "(!learning.rows.is_empty()).then(|| report.clone())"),
            (root, "fn stage(", "learning.merge(report)"),
            (root, "fn merge(", "report.rows.len() + self.rows.len() > MAX_ROWS"),
            (root, "fn merge(", "report.rows.truncate(MAX_ROWS - self.rows.len())"),
            (root, "fn merge(", "report.rows.extend_from_slice(&self.rows)"),
            *((root, "fn " + method + "(", "value.learning.current()") for method in ("contains", "get")),
            *((root, "fn " + method + "(", edge) for method in ("contains", "baseline", "get")
              for edge in ("&value.report.revision == revision", "analytics_privacy_current(&value.privacy)")),
        ])

    def test_equal_revision_requires_the_same_publication_time_for_hits_and_reuse(self):
        root = gate["CORE"] + "feature_value.rs"
        view = gate["CORE"] + "usage_view.rs"
        self.check_publication_edges([
            *((view, anchor, edge) for anchor in ("self.features.contains(", ".baseline(")
              for edge in ("&data.revision", "data.as_of")),
            *((root, "fn " + method + "(", edge) for method in ("contains", "baseline")
              for edge in ("as_of: NonNegativeInt", "value.report.as_of == as_of")),
            (view, "fn publish_inner(", "!handle"),
            (view, "fn publish_inner(", "let previous = published.as_ref()"),
            (view, "fn publish_inner(", "handle.reuse_usage(build)"),
            (root, "fn stage(", "last.report.revision != data.revision || last.report.as_of != data.as_of"),
        ])

    def test_cache_hit_and_retry_cannot_replace_the_authoritative_state(self):
        sources = {path: gate["production"](gate["read"](path)) for path in gate["FEATURE_PATHS"]}
        view = gate["CORE"] + "usage_view.rs"
        root = gate["CORE"] + "feature_value.rs"
        composition = gate["RUNTIME"] + "production/composition.rs"
        check = gate["check_feature_projection"]
        self.assertEqual(check(self.inventory.features, sources), [])
        for path, anchor, before, injected in [
            (view, "fn publish(", "let result = self.publish_inner();", "let result = self.publish_inner();"),
            (view, "fn publish(", "if result.is_err()", "if result.is_err() { self.sessions.client.analytics().map_err(usage_read::analytics_error)?.fail_usage().map_err(usage_read::analytics_error)?; }"),
            (view, "fn publish_inner(", "let mut report = None;", "let _ = handle.reuse_usage(build);"),
            (root, "fn stage(", "if !client.versions_current", "if !client.versions_current(&versions) { return Some(None); }"),
            (root, "fn commit(", "self.0.store(", "self.0.store(publications.clone());"),
            (root, "fn baseline(", "let value = cached", "let as_of = cached.first()?.report.as_of;"),
            (root, "fn contains(", "self.0.load().iter().any", "let as_of = self.0.load()[0].report.as_of;"),
            (view, "fn publish_inner(", "if !expired_price", "return Ok(true);"),
            (view, "handle.publish_usage_with(build,", "self.stage.store(0,", "handle.abort_usage(build, false);"),
            (view, "match result {", "*self", "self.retry_pending.store(true, Ordering::Release);"),
            (view, "self.warm_standard_presentations(*now)", "tracing::warn!", "return Ok(false);"),
            (composition, "source.views.publish()", "let wait_timeout = next_usage_wait(", "needs_retry = false;"),
            (composition, "fn next_usage_wait(", "provider_due\n        .filter", "wait = until_next_hour(now_ms);"),
        ]:
            with self.subTest(path=path, before=before, injected=injected):
                prefix, marker, rest = sources[path].partition(anchor)
                self.assertTrue(marker and before in rest)
                altered = prefix + marker + rest.replace(before, injected + " " + before, 1)
                errors = check(self.inventory.features, {**sources, path: altered})
                self.assertTrue(any(path in error for error in errors), errors)

    def test_feature_retry_keeps_accounting_warm_and_optional_unavailability_distinct(self):
        root = gate["CORE"] + "feature_value.rs"
        view = gate["CORE"] + "usage_view.rs"
        composition = gate["RUNTIME"] + "production/composition.rs"
        self.check_publication_edges([
            *((root, "fn stage(", edge) for edge in (
                "!client.versions_current(&versions)", "!client.analytics_privacy_current(&privacy)",
                "return None;", "return Some(None);", "Some(Some(Arc::new(publications)))",
            )),
            *((view, "handle.publish_usage_with(build,", edge) for edge in (
                "features.stage(&client, data, candidate, report)", "None => return None",
                "None => None", "features.commit(publications)",
                "self.retry_pending.store(false, Ordering::Release)", ".last_build",
                "Some((Instant::now(), started.elapsed()))", "self.warm_standard_presentations(*now)",
                "Ok(true)", "self.retry_pending.store(true, Ordering::Release)",
            )),
            (view, "fn publish(", "if result.is_err()"),
            (view, "fn refresh_in(", ".usage_outdated()"),
            (view, "fn refresh_in(", "saturating_sub(built.elapsed())"),
            (composition, "source.views.publish()", "needs_retry = true;"),
            (composition, "source.views.publish()", "next_usage_wait(crate::ids::now_millis(), needs_retry, None)"),
            (composition, "fn next_usage_wait(", "needs_retry || overdue"),
        ])

    def test_completed_accounting_may_defer_a_feature_retry_only_for_current_but_outdated_usage(self):
        view = gate["CORE"] + "usage_view.rs"
        stage = gate["ANALYTICS"] + "usage.rs"
        handle = gate["ANALYTICS"] + "mod.rs"
        self.check_publication_changes([
            (view, "Err(Error::Domain {", "self.retry_pending.store(true, Ordering::Release);",
             "self.retry_pending.store(false, Ordering::Release);"),
            (view, "handle.publish_usage_with(build,", "None => return None,", "None => None,"),
            (view, "match result {", "self.retry_pending.store(false, Ordering::Release);", ""),
            (stage, "fn publish_with<", "if !fence.current(store) {\n            return Err(Error::Unavailable);\n        }\n        commit();", "commit();"),
            (handle, "fn usage_outdated(", "value.current(&self.0.store)", "true"),
            (handle, "fn usage_outdated(", "!value.fence.unchanged", "value.fence.unchanged"),
            (stage, "impl Publication {", "self.epoch_current() && self.servable(store)", "self.servable(store)"),
            (stage, "impl Publication {", "self.revocation == store.analytics_revocation()", "true"),
            (stage, "impl UsageStageFence {", "self.privacy_current_in(&snapshot, store)", "true"),
            (stage, "impl UsageStageFence {", "current.privacy == self.delivery.privacy", "true"),
        ])

    def test_feature_retry_cannot_abort_a_completed_build_or_skip_warming(self):
        sources = {path: gate["production"](gate["read"](path)) for path in gate["FEATURE_PATHS"]}
        view = gate["CORE"] + "usage_view.rs"
        check = gate["check_feature_projection"]
        original = check(self.inventory.features, sources)
        for anchor in ("*self", "let now = self", "Ok(true)"):
            prefix, marker, rest = sources[view].partition("match result {\n            Ok(()) => {")
            before, found, after = rest.partition(anchor)
            self.assertTrue(marker and found, anchor)
            for interruption in ("return Ok(true);", "return Ok(false);", "handle.abort_usage(build, false)",
                                 "handle.abort_usage(build, true)", "self.sessions.client.analytics().map_err(usage_read::analytics_error)?.fail_usage()"):
                with self.subTest(before=anchor, interruption=interruption):
                    self.assertIn(gate["compact_expression"](interruption), gate["compact_expression"](sources[view]))
                    interrupted = prefix + marker + before + interruption.rstrip(";") + ";\n                " + anchor + after
                    errors = check(self.inventory.features, {**sources, view: interrupted})
                    self.assertTrue(any(view in error for error in set(errors) - set(original)), errors)
        self.assertEqual(original, [])

    def test_usage_coverage_absence_is_charged_once_per_snapshot_not_inferred_from_one_missing_key(self):
        engine = "apps/store/src/engine.rs"
        coverage = "apps/store/src/usage_cells/coverage.rs"
        snapshot = "impl Snapshot {"
        self.check_verified_changes([
            (engine, "pub struct Snapshot {", "usage_coverage: OnceLock<bool>", "usage_coverage: Arc<OnceLock<bool>>"),
            *((engine, method, "usage_coverage: OnceLock::new()", "usage_coverage: self.0.coverage.clone()")
              for method in ("fn open_snapshot(", "fn submit_with_snapshot<")),
            (engine, snapshot, "self.usage_coverage.get().is_none()", "true"),
            (engine, snapshot, "budget.reserve()?;", ""),
            (engine, snapshot, "coverage::has_entries(&self.read)?", "false"),
            (engine, snapshot, 'budget.observe("storage_metadata");', ""),
            (engine, snapshot, "self.usage_coverage.set(present)", "self.usage_coverage.set(false)"),
            (engine, snapshot, "self.usage_coverage.get() == Some(&false)", "self.usage_coverage.get().is_some()"),
            (engine, "self.usage_coverage.get() == Some(&false)", "budget.reserve()?;", ""),
            (engine, "self.usage_coverage.get() == Some(&false)", ".get(key)?", ".get(other)?"),
            (engine, "self.usage_coverage.get() == Some(&false)", 'budget.observe("storage_metadata");', ""),
            (engine, "fn get_with_budget<", "self.materialize::<T>(decode_record::<T>(key, value.value())?, budget)", "decode_record::<T>(key, value.value())"),
            (engine, "fn scan_with_budget<", "self.materialize::<T>(decode_record::<T>(key.value(), value.value())?, budget)", "decode_record::<T>(key.value(), value.value())"),
            (coverage, "const TABLES:", "CellTable::NAME,", ""),
            (coverage, "fn has_entries(", "let lower = [0, 1];", "let lower = [0, 2];"),
            (coverage, "fn has_entries(", "TABLES.len() as u8 + 1", "TABLES.len() as u8"),
            (coverage, "fn has_entries(", ".range(lower.as_slice()..upper.as_slice())?", ".iter()?"),
            (coverage, "fn has_entries(", ".transpose()?", ".ok().flatten()"),
            (coverage, "fn key(", "slot as u8 + 1", "slot as u8"),
            (coverage, "fn key(", "Digest::of(primary)", "Digest::of(&[])"),
            (coverage, "fn restore<", "key(T::NAME, &T::primary_key(record))", "key(T::NAME, &[])"),
            (coverage, "fn restore<", "get(&key)?", "get(&key).ok().flatten()"),
        ])

    def test_mixed_cache_and_partial_prices_survive_cell_replacement_without_becoming_fully_priced(self):
        cells = "apps/store/src/usage_cells.rs"
        engine = "apps/store/src/engine.rs"
        coverage = "apps/store/src/usage_cells/coverage.rs"
        read = gate["CORE"] + "session/usage_read.rs"
        reports = gate["ANALYTICS"] + "reports.rs"
        self.check_verified_changes([
            *((cells, "fn " + method + "(", "cache_write_reported: row.cache_write_reported", "cache_write_reported: row.cache_read_reported")
              for method in ("fact_projection", "request_projection")),
            (cells, "fn projection(", "request.usage_reported != Some(0)", "true"),
            (cells, "fn projection(", "tokens.cache.read.get() == 0.0", "true"),
            (cells, "fn projection(", "i64::from(request.cost.is_some())", "1"),
            (cells, "fn projection(", "i64::from(request.cache_write_reported == Some(1))", "1"),
            (cells, "fn projection(", "i64::from(aligned)", "1"),
            (cells, "fn projection(", "measurement.known_cost", "Some(0.0)"),
            (cells, "fn projection(", "amounts[11] = context.clone();", "amounts[11] = amounts[1].clone();"),
            (cells, "fn projection(", "request.cost.is_none() && known_cost.is_some()", "known_cost.is_some()"),
            (cells, "fn update(", "apply(tx, &old, -1)?;", ""),
            (cells, "fn update(", "partial_cost_requests: projection.partial_cost_requests", "partial_cost_requests: 0"),
            (cells, "fn accumulate(", "contribution.partial_cost_requests,", "0,"),
            (cells, "fn apply(", "leaf.contribution.partial_cost_requests == 0", "true"),
            (cells, "fn session_total(", "partial_cost_requests: self.partial_cost_requests", "partial_cost_requests: 0"),
            (cells, "fn decode_stored(", "partial_cost_requests: 0", "partial_cost_requests: 1"),
            (cells, "fn normalize_coverage(", "self.counts.resize(COUNTS.len(), 0)", "self.counts.resize(COUNTS.len(), 1)"),
            (cells, "fn check(", "!(0..=self.counts[7]).contains(&self.partial_cost_requests)", "false"),
            (engine, "fn put_inner<", "coverage::store(self.transaction, T::NAME, &key, Some(record))?;", ""),
            (engine, "fn delete<", "coverage::store(self.transaction, T::NAME, key, None)?;", ""),
            (engine, "impl Write<'_> {", "coverage::restore::<T>(&mut record", "ignore::<T>(&mut record"),
            *((coverage, "fn cell(", f"downcast_ref::<{row}>()", "downcast_ref::<Other>()")
              for row in ("Cell", "Leaf", "Sample", "Unpriced")),
            *((coverage, "fn restore<", f"downcast_mut::<{row}>()", "downcast_mut::<Other>()")
              for row in ("Cell", "Leaf", "Sample", "Unpriced")),
            (coverage, "fn store(", "table.remove(key.as_slice())?;", ""),
            *((coverage, "fn encoded(", edge, "false") for edge in (
                "cell.counts[18] != 0", "cell.counts[19] != 0", "!cell.amounts[11].is_zero()", "cell.partial_cost_requests != 0")),
            *((coverage, "fn encoded(", f"cell.{field}.encode(&mut bytes)?;", "")
              for field in ("counts[18]", "counts[19]", "amounts[11]", "partial_cost_requests")),
            *((coverage, "fn restore<", f"cell.{field} =", "other =")
              for field in ("counts[18]", "counts[19]", "amounts[11]", "partial_cost_requests")),
            (coverage, "fn restore<", "cell.partial_cost_requests <= 0", "false"),
            (coverage, "fn restore<", "cell.check()?;", ""),
            (read, "fn cell_range(", "correct(&self.data, &key, &mut cell)?", "(0, None)"),
            (read, "fn apply_correction(", "value >= cell.partial_cost_requests", "value >= 0"),
            (read, "fn session_summary(", "cell.counts[7] - cell.partial_cost_requests", "cell.counts[7]"),
            (read, "impl Aggregate {", "checked_add(row.cell.partial_cost_requests)", "checked_add(0)"),
            (read, "impl Aggregate {", "self.counts[18] == self.counts[0]", "self.counts[18] > 0"),
            (read, "impl Aggregate {", "self.counts[19] == self.counts[0]", "self.counts[19] > 0"),
            (read, "impl Aggregate {", "Value::Blob(self.amounts[11].to_bytes()?)", "Value::Blob(self.amounts[1].to_bytes()?)"),
            (read, "impl Aggregate {", "Value::BigInt(self.partial_cost_requests)", "Value::BigInt(0)"),
            (reports, "fn metrics(", ".get(20)", ".get(17)"),
            (reports, "fn metrics(", "let corrections =", "let known = true; let corrections ="),
            (reports, "fn metrics(", '"pricedRequests", &value(11)?', '"pricedRequests", &value(0)?'),
            (reports, "fn metrics(", "value(0)? - value(11)?", "0.0"),
            (reports, "fn metrics(", "known.then(|| value(10))", "true.then(|| value(10))"),
            (reports, "fn metrics(", "row.get(18)", "row.get(12)"),
            (reports, "fn metrics(", "row.get(19)", "row.get(5)"),
        ])

    def test_usage_source_fence_tracks_receipts_and_pending_not_unrelated_writes(self):
        sources = {path: gate["production"](gate["read"](path)) for path in gate["FEATURE_PATHS"]}
        view = gate["CORE"] + "usage_view.rs"
        check = gate["check_feature_projection"]
        original = check(self.inventory.features, sources)
        prefix, name, rest = sources[view].partition("pub const USAGE_SOURCE_TABLES:")
        registry, end, suffix = rest.partition("];\n")
        self.assertTrue(name and end)
        with self.subTest(whole_registry="test-only"):
            altered = prefix + "#[cfg(test)]\n" + name + rest
            errors = check(self.inventory.features, {**sources, view: altered})
            self.assertTrue(any("USAGE_SOURCE_TABLES" in e for e in set(errors) - set(original)), errors)
        for table in ("PendingTable::NAME", "AdmissionReceiptTable::NAME"):
            self.assertEqual(registry.count(table), 1)
            for kind, changed in (("absent", ""), ("duplicate", f"{table}, {table},"),
                                  ("comment", f"// {table},"), ("test-only", f"#[cfg(test)] {table},")):
                with self.subTest(table=table, kind=kind):
                    altered = prefix + name + registry.replace(table + ",", changed) + end + suffix
                    errors = check(self.inventory.features, {**sources, view: altered})
                    self.assertTrue(any("USAGE_SOURCE_TABLES" in e for e in set(errors) - set(original)), errors)
        for table in ("MessageTable::NAME", "ycoding_store::session::EventTable::NAME", "ycoding_store::resources::CredentialTable::NAME"):
            with self.subTest(unrelated_write=table):
                self.assertIn(table, gate["read"](view))
                altered = prefix + name + registry + "    " + table + ",\n" + end + suffix
                errors = check(self.inventory.features, {**sources, view: altered})
                self.assertTrue(any("USAGE_SOURCE_TABLES" in e for e in set(errors) - set(original)), errors)
        self.assertEqual(original, [])

    def test_only_accounting_inputs_may_exclude_pending_from_the_shared_comparison(self):
        engine = "apps/store/src/engine.rs"
        compare = "fn same_usage_sources("
        pending = "inputs.remove(crate::session::PendingTable::NAME);"
        self.check_publication_changes([
            (engine, "fn same_usage_inputs(", "same_usage_sources(next, true)", "same_usage_sources(next, false)"),
            (engine, "fn same_accounting_inputs(", "same_usage_sources(next, false)", "same_usage_sources(next, true)"),
            (engine, "fn same_usage_inputs(", "self.same_usage_sources", "!self.same_usage_sources"),
            (engine, "fn same_accounting_inputs(", "same_usage_sources(next, false)", "same_usage_sources(self, false)"),
            (engine, compare, "if reuse_aggregates", "if !reuse_aggregates"),
            (engine, compare, "if reuse_aggregates", pending + " if reuse_aggregates"),
            (engine, compare, "if reuse_aggregates", "inputs.remove(crate::session::SessionTable::NAME); if reuse_aggregates"),
            (engine, compare, "} else {", "} if reuse_aggregates {"),
            (engine, compare, "return false;", "return true;"),
            (engine, compare, "self.view.same_reads(&next.view, &inputs)", "self.view.same_reads(&self.view, &inputs)"),
            (engine, compare, "self.view.same_reads(&next.view, &inputs)", "self.view.same_reads(&next.view, &inputs) || !reuse_aggregates"),
            *((engine, compare, edge, "") for edge in (
                "self.view.usage_structure != next.view.usage_structure", "|| self.tables != next.tables",
                "|| !self.tables.contains(crate::session::SessionTable::NAME)",
                "inputs.remove(crate::session::SessionTable::NAME);", "inputs.remove(crate::analytics::facts::CursorTable::NAME);",
                pending, "inputs.insert(crate::session::MessageTable::NAME);",
            )),
        ])

    def test_aggregate_reuse_requires_the_full_usage_fence(self):
        view = gate["CORE"] + "usage_view.rs"
        stage = gate["ANALYTICS"] + "usage.rs"
        call = ".same_usage_inputs(&next.source_versions)"
        self.check_publication_changes([
            (view, "fn publish_inner(", "let mut report = None;", "let mut report = previous.clone();"),
            (view, "handle.reuse_usage(build)", "if reused {", "let reused = true; if reused {"),
            (view, "handle.reuse_usage(build)", "if reused {", "if reused {return Ok(());} if reused {"),
            (view, "handle.reuse_usage(build)", "self.stage.store(1,", "report = previous; self.stage.store(1,"),
            (gate["ANALYTICS"] + "mod.rs", "fn reuse_usage(", "self.usage_stage()?.reuse(build)", "Ok(true)"),
            (stage, "fn candidate(", "self.candidate", "let build = self.candidate.as_ref().ok_or(Error::Invalid)?.0; self.candidate"),
            (stage, "fn candidate(", ".filter(|(id, _, _)| *id == build)", ""),
            (stage, "fn reuse(", "return Ok(false);", "return Ok(true);"),
            (stage, "fn reuse(", "let previous = &active.fence;", "let previous = next;"),
            (stage, "fn reuse(", "if self.failed", "if !self.failed"),
            (stage, "fn reuse(", call, ".same_accounting_inputs(&next.source_versions)"),
            (stage, "fn reuse(", call, ".same_usage_inputs(&previous.source_versions)"),
            (stage, "fn reuse(", "|| !previous", "|| previous"),
            (stage, call, "return Ok(false);", "return Ok(true);"),
            (stage, call, "Ok(true)", "Ok(false)"),
            *((stage, "fn reuse(", edge, "") for edge in (
                "|| previous.expected_epoch != next.expected_epoch", "|| !Arc::ptr_eq(&previous.epoch, &next.epoch)",
                "|| !Arc::ptr_eq(&previous.price_epochs, &next.price_epochs)", "|| previous.delivery.privacy != next.delivery.privacy",
                "|| previous.delivery.source_generation != next.delivery.source_generation", call,
            )),
        ])

    def test_source_revision_reuse_requires_matching_accounting_and_digests(self):
        stage = gate["ANALYTICS"] + "usage.rs"
        call = ".same_accounting_inputs(&fence.source_versions)"
        self.check_publication_changes([
            (stage, "fn publish(", call, ".same_usage_inputs(&fence.source_versions)"),
            (stage, "fn publish(", call, ".same_accounting_inputs(&previous.fence.source_versions)"),
            (stage, ".is_some_and(|(old, _)| old == source)", "&& previous", "&& !previous"),
            (stage, "fn publish(", "old == source", "old != source"),
            (stage, "fn publish(", "let now = std::time::SystemTime", "let _ = self.active.take(); let now = std::time::SystemTime"),
            (stage, "fn publish(", "let (_, _, mut data) =",
             "let fence = self.active.as_ref().ok_or(Error::Invalid)?.fence.clone(); let (_, _, mut data) ="),
            (stage, "fn publish(", "if data.digests.is_none()", "data.feature_digest = None; if data.digests.is_none()"),
            (stage, "fn publish(", "digests(&data)", "digests(&UsageData::default())"),
            (stage, call, "previous.data.source_revision.clone()", "source.clone()"),
            (stage, call, "data.revision = format!", "let source = String::new(); data.revision = format!"),
            (stage, call, "data.source_revision = source;", "data.source_revision = source; data.source_revision.clear();"),
            (stage, call, "self.active = Some(Publication", "data.source_revision.clear(); self.active = Some(Publication"),
            (stage, call, "self.failed = false;", "self.active = None; self.failed = false;"),
            (gate["ANALYTICS"] + "mod.rs", "fn publish_usage(", "self.update_usage(&usage)",
             "self.update_usage(&usage)?; usage.failed(); Ok(())"),
            *((stage, "fn publish(", edge, "") for edge in (
                "&& previous.revocation == revocation", "&& previous.fence.delivery.privacy == fence.delivery.privacy",
                "&& previous.fence.delivery.source_generation == fence.delivery.source_generation",
                "&& previous.data.feature_digest == data.feature_digest", ".is_some_and(|(old, _)| old == source)", call,
            )),
        ])

    def test_pending_withdrawal_reaches_the_admission_row_through_usage_invalidation(self):
        view = gate["CORE"] + "usage_view.rs"
        root = gate["CORE"] + "feature_value.rs"
        outcomes = gate["FEATURE"] + "outcomes.rs"
        composition = gate["RUNTIME"] + "production/composition.rs"
        stage = gate["ANALYTICS"] + "usage.rs"
        self.check_publication_edges([
            (composition, "fn is_usage_table(", "usage_view::USAGE_SOURCE_TABLES.contains(&table)"),
            (composition, "fn bind_reports(", "tables.iter().any(|table| is_usage_table(table))"),
            (composition, "is_usage_table(table)", "wake.notify_usage()"),
            (view, "fn publish_inner(", "UsageStageFence::versions(&snapshot, USAGE_SOURCE_TABLES)"),
            (view, "fn publish_inner(", "source_versions: versions"),
            (view, "fn publish_inner(", ".usage_outdated()"),
            (stage, "fn versions(", "snapshot.versions(tables)?"),
            (stage, "fn unchanged(", "self.source_versions.current(&snapshot)"),
            (gate["ANALYTICS"] + "mod.rs", "fn usage_outdated(", "!value.fence.unchanged(&self.0.store)"),
            ("apps/store/src/engine.rs", "fn versions(", "reads.extend(tables)"),
            ("apps/store/src/engine.rs", "fn versions_current(", "versions.tables.iter().all(|name|"),
            ("apps/store/src/engine.rs", "fn analytics_privacy_current(", "== fence.generation"),
            ("apps/store/src/engine.rs", "impl Versions {", "self.view.same_reads(&next.view, &inputs)"),
            ("apps/store/src/engine.rs", "impl Versions {", "self.view.same_reads(view, &self.tables)"),
            ("apps/store/src/engine.rs", "fn same_reads(", "reads.iter().all(|name|"),
            (root, "fn capture(", "PendingTable::NAME"),
            (root, "fn capture(", "AdmissionReceiptTable::NAME"),
            (root, "fn capture(", "MessageTable::NAME"),
            (view, "readable::<AdmissionReceiptTable>(", "features.admission(&snapshot, &row)"),
            *((outcomes, "fn admission(", edge) for edge in (
                "crate::session::key(&receipt.id)", "snapshot.get::<MessageTable>(&key)", "totals.verified += 1",
                "snapshot.get::<PendingTable>(&key)", "row.session_id == receipt.session_id", "row.type_ == receipt.type_",
                "row.admitted_seq == receipt.admitted_seq", "totals.pending += 1", "_ => totals.unknown += 1",
            )),
            (outcomes, "fn fill(", "value.pending = count(self.pending)"),
            (outcomes, "fn fill(", "value.unknown = count(self.unknown)"),
            (outcomes, "fn append(", "self.admissions.fill(&mut admission)"),
            (outcomes, "fn append(", "self.admissions.unknown == 0"),
        ])

    def test_harness_evidence_selectors_keep_dashboard_and_cli_scopes_distinct(self):
        for key, cli, fields in [
            ("learning.comparison", "harness status", ("Ledger::accumulate_since", "lesson_comparison")),
            ("learning.discovery", "harness learning", ("budget.rs#latest_discovery", "discovery_comparison")),
            ("service.harness_trial", "harness results", ("budget.rs#latest", "trial_comparison")),
        ]:
            with self.subTest(key=key):
                item = self.inventory.features[key]
                self.assertEqual(item.coverage, "instrumented")
                self.assertIn(cli, item.evidence)
                self.assertIn("usage.dashboard features.rows id=" + key, item.evidence)
                self.assertTrue({"TUI", "Desktop", "Web", "mobile", "CLI"} <= set(item.clients.split(",")))
                for field in fields:
                    self.assertIn(field, item.owner)
        owner = self.inventory.features["analytics.feature_value"].owner
        for edge in ("track_harness", "Sources::collect", "Cache::baseline", "Learning::merge", "Handle::bind_usage_features"):
            with self.subTest(owner=edge):
                self.assertIn(edge, owner)

    def test_learning_publication_rejects_reordered_and_repeated_bindings(self):
        sources = {path: gate["production"](gate["read"](path)) for path in gate["FEATURE_PATHS"]}
        check = gate["check_feature_projection"]
        original = check(self.inventory.features, sources)
        root = gate["CORE"] + "feature_value.rs"
        view = gate["CORE"] + "usage_view.rs"
        for path, first, second in [
            (root, "let base = (!learning.rows.is_empty()).then(|| report.clone());", "let report = learning.merge(report);"),
            (root, "report.rows.truncate(MAX_ROWS - self.rows.len());", "report.rows.extend_from_slice(&self.rows);"),
            (view, "candidate.learning = self\n                .harness\n                .collect(candidate.projection.consent_start, candidate.checked.take());",
             "fingerprint = candidate.learning.digest();"),
        ]:
            before, first_match, rest = sources[path].partition(first)
            middle, second_match, after = rest.partition(second)
            self.assertEqual((first_match, second_match), (first, second))
            for kind, change in [("reversed", second + middle + first), ("repeated", first + middle + second + second)]:
                with self.subTest(kind=kind, binding=second):
                    errors = check(self.inventory.features, {**sources, path: before + change + after})
                    self.assertTrue(any(path in error for error in set(errors) - set(original)), errors)
        self.assertEqual(original, [])

    def test_learning_publication_rejects_test_only_and_unreachable_bindings(self):
        sources = {path: gate["production"](gate["read"](path)) for path in gate["FEATURE_PATHS"]}
        check = gate["check_feature_projection"]
        self.assertEqual(check(self.inventory.features, sources), [])
        root = gate["CORE"] + "feature_value.rs"
        view = gate["CORE"] + "usage_view.rs"
        runtime = gate["RUNTIME"] + "production.rs"
        test_only = next(line.strip() for line in sources[view].splitlines() if line.strip() == "#[cfg(test)]")
        for path, anchor, statement in [
            (root, "fn collect(", "if let Some(value) = lesson_comparison(&comparison) {"),
            (root, "fn collect(", "match refinement::latest(data, &keys, since) {"),
            (root, "fn merge(", "report.rows.extend_from_slice(&self.rows);"),
            (root, "fn commit(", "self.0.store(publications);"),
            (view, "fn publish_inner(", "fingerprint = candidate.learning.digest();"),
            (runtime, "fn compose_started(", "self.globals.usage_views.track_harness(&roots.data, &ledger);"),
        ]:
            with self.subTest(test_only=statement):
                before, found, rest = sources[path].partition(anchor)
                self.assertTrue(found, anchor)
                line = next(line for line in rest.splitlines() if line.strip() == statement)
                indent = line.removesuffix(statement)
                guarded = before + found + rest.replace(line, indent + test_only + "\n" + line, 1)
                errors = check(self.inventory.features, {**sources, path: guarded})
                self.assertTrue(any(path in error for error in errors), errors)
        for path, method, early in [
            (root, "track", "return;"), (root, "collect", "return Learning::default();"),
            (root, "get", "return None;"), (root, "stage", "return None;"),
            (root, "stage", "return Some(None);"),
            (view, "publish_inner", "return Ok(true);"),
            (gate["ANALYTICS"] + "usage.rs", "publish_with<C: FnOnce()>", "return Err(Error::Unavailable);"),
        ]:
            with self.subTest(path=path, method=method):
                anchor = "fn " + method if "<" in method else "fn " + method + "("
                before, found, rest = sources[path].partition(anchor)
                self.assertTrue(found, anchor)
                signature, start, body = rest.partition("{\n")
                self.assertTrue(start)
                self.assertIn(early, body.partition("\n    }")[0])
                interrupted = before + found + signature + start + "        " + early + "\n" + body
                errors = check(self.inventory.features, {**sources, path: interrupted})
                self.assertTrue(any(path in error for error in errors), errors)

    def test_learning_collection_cannot_discard_the_rows_or_the_owners(self):
        sources = {path: gate["production"](gate["read"](path)) for path in gate["FEATURE_PATHS"]}
        check = gate["check_feature_projection"]
        self.assertEqual(check(self.inventory.features, sources), [])
        root = gate["CORE"] + "feature_value.rs"
        before, found, rest = sources[root].partition("Learning { rows, owners }")
        self.assertTrue(found)
        for name in ("rows", "owners"):
            declaration = f"let mut {name} = Vec::new();"
            self.assertIn(declaration, before)
            with self.subTest(discarded=name):
                lost = before + declaration + "\n        " + found + rest
                errors = check(self.inventory.features, {**sources, root: lost})
                self.assertTrue(any(root in error for error in errors), errors)
        for target, before in (("rows", found), ("owners", found), ("keys", "match refinement::latest("),
                               ("report.rows", "report.rows.extend_from_slice(&self.rows);"), ("rows", "let status = if partial")):
            with self.subTest(cleared=target, before=before):
                self.assertIn(before, sources[root])
                lost = sources[root].replace(before, f"{target}.clear();\n        {before}", 1)
                errors = check(self.inventory.features, {**sources, root: lost})
                self.assertTrue(any(root in error for error in errors), errors)

    def test_missing_publication_files_do_not_fall_back_to_a_cli_comparison(self):
        sources = {path: gate["production"](gate["read"](path)) for path in gate["FEATURE_PATHS"]}
        for path in ("apps/runtime/src/production.rs", "apps/core/src/harness/ledger.rs",
                     "apps/core/src/session/refinement/budget.rs", "apps/store/src/analytics/mod.rs",
                     "apps/store/src/analytics/usage.rs", "apps/store/src/engine.rs", "apps/core/src/usage_view.rs",
                     "apps/core/src/feature_value.rs", "apps/core/src/feature_value/outcomes.rs", "apps/runtime/src/production/composition.rs"):
            with self.subTest(path=path):
                remaining = {key: text for key, text in sources.items() if key != path}
                errors = gate["check_feature_projection"](self.inventory.features, remaining)
                self.assertTrue(any(path in error for error in errors), errors)

    def test_comparison_receipts_require_their_own_denominator_and_outcome(self):
        comparison = gate["FEATURE"] + "comparison.rs"
        self.check_publication_edges([
            (comparison, "fn lesson_arm(", "observations: count(counts.families)?"),
            (comparison, "fn lesson_arm(", "exposed: count(counts.delivered)?"),
            (comparison, "fn lesson_arm(", "verified: None"),
            (comparison, "fn lesson_comparison(", "(comparison.offered, comparison.withheld)"),
            (comparison, "fn lesson_comparison(", "offered.families.checked_add(withheld.families)"),
            (comparison, "fn lesson_comparison(", "offered.assignments.checked_add(withheld.assignments)"),
            (comparison, "fn lesson_comparison(", "offered.attempted.checked_add(withheld.attempted)"),
            (comparison, "fn lesson_comparison(", "value.exposed = count(offered.delivered)"),
            (comparison, "fn lesson_comparison(", "comparison.incomplete || offered.unknown != 0"),
            (comparison, "fn held_out_arm(", "probe.verified.filter(|_| confirmed)"),
            (comparison, "fn trial_comparison(", "summary.probes.iter().filter(|probe|"),
            (comparison, "fn trial_comparison(", "base.receipt.as_ref().is_some_and(|id| !id.is_empty())"),
            (comparison, "fn trial_comparison(", "candidate.receipt.as_ref().is_some_and(|id| !id.is_empty())"),
            (comparison, "fn trial_comparison(", "base.guidance.is_empty()"),
            (comparison, "fn trial_comparison(", "!candidate.guidance.is_empty()"),
            (comparison, "fn trial_comparison(", "summary.task_id != summary.held_out_id"),
            (comparison, "fn trial_comparison(", "held_out.next().is_none()"),
            (comparison, "fn trial_comparison(", "value.arms = Some(vec![baseline, composed])"),
            (comparison, "fn trial_comparison(", "summary.model_key.is_empty()"),
            (comparison, "fn trial_comparison(", "summary.snapshot.is_empty()"),
            (comparison, "fn trial_comparison(", 'value.cost_basis = Some("all_probe_catalog_estimates".into())'),
            (comparison, "fn trial_comparison(", "value.known_cost.is_none()"),
            (comparison, "fn trial_comparison(", "value.unknown = count(1)"),
            (comparison, "fn trial_comparison(", "value.verified = Some(composed)"),
            (comparison, "fn trial_comparison(", "value.failed = count(u64::from(composed.get() == 0))"),
            (comparison, "fn trial_comparison(", "(composed.get() - baseline.get()) as f64"),
            (comparison, "fn trial_comparison(", 'value.reason = Some("single_pair".into())'),
        ])

    def test_lesson_confirmation_counts_each_family_once_and_never_exposes_the_control(self):
        ledger = gate["CORE"] + "harness/ledger.rs"
        self.check_publication_edges([
            (ledger, "fn confirmed(", "attempt.dispatched && attempt.outcome == Some(Transport::Confirmed)"),
            *((ledger, "fn count<'a>(", edge) for edge in (
                "totals.overlap += u64::from(self.trials.len() > 1)", "if self.withheld", "arm.families += 1",
                "totals.eligible += 1", "arm.assignments += 1", "confirmed |= trial.confirmed()",
                "trial.returned && trial.reason == Reason::ToolError", "trial.returned && trial.reason == Reason::Path",
                "expired && (missing_follow_up || pending)", "unknown |= evicted || ambiguous || timed_out",
                "arm.delivered += u64::from(confirmed && !self.withheld)", "totals.incomplete |= unknown || pending || !expired || !confirmed",
            )),
        ])

    def test_trial_authority_and_executed_prior_have_live_owners(self):
        policy = self.inventory.features["refinement.policy"]
        for field in ("harness_config.rs#trial_documents", "harness_config.rs#global", "refinement.rs#trusted_model"):
            with self.subTest(owner=field):
                self.assertIn(field, policy.owner)
        prior = self.inventory.features["refinement.prior"]
        self.assertIn("launch/trials.rs#public_summary", prior.owner)
        self.assertIn("priorRevision", prior.evidence)
        self.assertIn("priorChangedOrder", prior.evidence)

    def test_completed_canary_regression_has_a_distinct_reversal_receipt(self):
        items = self.inventory.features
        self.assertIn("refinement.auto_revert", items.keys() & {"refinement.auto_revert"})
        auto = items["refinement.auto_revert"]
        self.assertIn("History::record", auto.owner)
        self.assertIn("History::prior", auto.owner)
        self.assertIn("automatic=true", auto.evidence)
        self.assertIn("trigger", auto.evidence)
        self.assertIn("automatic=false", items["refinement.revert"].evidence)
        self.assertNotEqual(auto.trigger, items["refinement.revert"].trigger)

    def test_dashboard_readers_require_timestamp_and_revision_from_the_same_publication(self):
        self.check_publication_edges([
            (gate["CORE"] + "usage_dashboard.rs", "fn read(", "self.views.features_for(&prepared.revision, prepared.as_of)"),
            (gate["CORE"] + "usage_view.rs", "fn features_for(", ".get_for(&self.sessions.client, revision, as_of)"),
            (gate["CORE"] + "feature_value.rs", "fn get_for(", "value.report.as_of == as_of"),
            ("apps/schema/src/feature_value.rs", "impl DomainDecode for Report", 'as_of: object.field("asOf")?'),
            ("apps/schema/src/feature_value.rs", "impl DomainEncode for Report", '.field("revision", &self.revision)'),
            ("apps/schema/src/feature_value.rs", "impl DomainEncode for Report", '.field("asOf", &self.as_of)'),
            ("apps/schema/src/usage_dashboard.rs", "impl DomainEncode for Info", "for (key, value) in fields.iter()"),
            ("apps/schema/src/usage_dashboard.rs", "impl DomainDecode for Info", "report.revision != ready.revision"),
            ("apps/schema/src/usage_dashboard.rs", "impl DomainDecode for Info", "report.as_of != ready.as_of"),
            (gate["TUI"] + "usage.rs", "fn settle_dashboard(", "self.features.publish(&mut result)"),
            (gate["TUI"] + "usage/features.rs", "fn publish(", "Report::decode(&value).ok()"),
            (gate["TUI"] + "usage/features.rs", "fn publish(", 'info["revision"] == revision'),
            (gate["TUI"] + "usage/features.rs", "fn publish(", 'info["asOf"].as_i64() == Some(report.as_of.get())'),
            (gate["DESKTOP"] + "usage.rs", "fn present(", "report.features = feature_report(value)"),
            (gate["DESKTOP"] + "usage.rs", "fn feature_report(", "feature_value::Report::decode(&value).ok()"),
            (gate["DESKTOP"] + "usage.rs", "fn feature_report(", 'dashboard["revision"]'),
            (gate["DESKTOP"] + "usage.rs", "fn feature_report(", 'dashboard["asOf"].as_i64() != Some(report.as_of.get())'),
            ("apps/web/src/remote/queries.ts", "function readUsageOverview(", "readFeatureReport(value.features, value.revision, value.asOf)"),
            ("apps/shared/src/remote/usage-features.ts", "function readFeatureReport(", "value.asOf !== asOf"),
            ("apps/shared/src/remote/usage-features.ts", "function readFeatureReport(", "new Set(value.rows.map((entry) => entry.id)).size !== value.rows.length"),
            (gate["WEB"] + "usage-feature-model.ts", "function visibleFeatureReport(", "report.asOf !== state.asOf"),
            (gate["WEB"] + "usage-feature-model.ts", "function visibleFeatureReport(", "consent.consent.decidedAt > report.asOf"),
            (gate["WEB"] + "usage-features.tsx", "function UsageFeatures(", "visibleFeatureReport(props.state, props.consent)"),
        ])

    def test_wide_and_phone_dashboards_must_each_forward_their_own_publication_and_consent(self):
        sites = [
            (gate["WEB"] + "usage.tsx", "<UsageFeatures ", "state={overview()}"),
            (gate["WEB"] + "usage.tsx", "<UsageFeatures ", "consent={remote.state().telemetryConsent}"),
            (gate["PHONE"] + "details/usage.tsx", "function useReports(", "remote.queries.usageStage(remote.scope())"),
            (gate["PHONE"] + "details/usage.tsx", "function useReports(", "stage().data?.overview"),
            (gate["PHONE"] + "details/usage.tsx", "function useReports(", 'inputs(), "reconnect", "overview"'),
            (gate["PHONE"] + "details/usage.tsx", "function Breakdown(", "state={data.overview()}"),
            (gate["PHONE"] + "details/usage.tsx", "function Breakdown(", "scope={data.featureScope()}"),
            (gate["PHONE"] + "details/usage.tsx", "function Breakdown(", "consent={data.detail.state().telemetryConsent}"),
            (gate["PHONE"] + "details/usage.tsx", "function Usage(", "<Breakdown data={data}/>"),
        ]
        for path, _, _ in sites:
            self.assertIn(path, gate["FEATURE_PATHS"])
        self.check_publication_edges(sites)

    def test_recall_version_transition_needs_both_decoders_query_and_the_current_producer(self):
        session = gate["CORE"] + "session/"
        schema = "apps/schema/src/"
        runtime = gate["RUNTIME"]
        sources = {path: gate["production"](gate["read"](path)) for path in gate["RECALL_PATHS"]}
        self.check_source_changes([
            (session + "activation.rs", "fn recorded(", '"session.recall.recorded.2"', '"session.recall.recorded.1"'),
            (session + "activation.rs", "fn record_recall_selection(", "selection.write(tx, &session, &prompt, now)?;", ""),
            (session + "activation.rs", "fn record_recall_selection(", 'once_key(&session, "recall", &key)', "key"),
            (session + "activation.rs", "fn append_once_in(", "super::projector::append(tx, &event)?;", ""),
            (session + "activation.rs", "fn scores(", "semantic_rank: source_rank(Method::Semantic)", "semantic_rank: source_rank(Method::Bm25)"),
            (session + "activation.rs", "fn scores(", "decision: candidate.decision", "decision: None"),
            (session + "recall.rs", "fn gather(", "scores.end_byte = Some(", "scores.start_byte = Some("),
            (session + "recall.rs", "fn gather(", "recall::Digest::new(&passage.digest)", "recall::Digest::new(&passage.chunk)"),
            *((session + "recall.rs", "fn parent_references(", f'"session.recall.recorded.{version}"', '"session.cue.detected.1"') for version in (1, 2)),
            (session + "recall.rs", "fn parent_references(", "std::cmp::Reverse(row.record.seq)", "row.record.seq"),
            (session + "recall.rs", "fn parent_references(", "recent.into_iter().take(16)", "recent.into_iter()"),
            (session + "recall.rs", "fn parent_references(", "row.record.seq <= seq", "false"),
            *((schema + "durable_event_manifest.rs", "const DURABLE:", f'"session.recall.recorded.{version}"', "") for version in (1, 2)),
            (schema + "session_event.rs", "fn definitions(", 'durable("session.recall.recorded", 2)', ""),
            (schema + "session_event.rs", "fn durable_definitions(", 'durable("session.recall.recorded", 1)', ""),
            (schema + "session_event.rs", "impl DomainDecode for PublicDurableEvent", 'definitions.push(durable("session.recall.recorded", 1));', ""),
            (schema + "session_event.rs", 'if event_type.as_str() == Some("session.recall.recorded")', "version == Some(1)", "version == Some(2)"),
            *((runtime + "handlers.rs", "const RECALL_TYPES:", f'"session.recall.recorded.{version}"', "") for version in (1, 2)),
            (runtime + "handlers.rs", "fn session_log_read(", "(query.recall, RECALL_TYPES)", "(query.recall, LIFECYCLE_TYPES)"),
            (runtime + "log.rs", "fn record(", 'Some("session.recall.recorded" | "session.task.updated") if version == 2 => 2,', ""),
            (runtime + "log.rs", "fn record(", '"session.recall.recorded" | "session.task.updated"', '"session.task.updated"'),
            (runtime + "log.rs", "fn record(", 'if version == 2 => 2', 'if version == 1 => 2'),
            (runtime + "log.rs", "fn record(", 'payload::recall_items(data.field("items")?)?', "None"),
            (runtime + "log/payload.rs", "fn recall_items(", 'opt_count(scores, "startByte")?', 'opt_count(scores, "endByte")?'),
            (schema + "recall.rs", "impl DomainEncode for Scores", '.optional("bm25Rank", &self.bm25_rank)', ""),
            (schema + "recall.rs", "impl DomainDecode for Scores", "start.get() < end.get()", "true"),
            ("protocol/ycoding/v5/session.proto", "message Recall_Scores {", "decision = 12", "decision = 13"),
            (gate["GENERATED_V5"] + "ycoding/v5/session_pb.ts", "export type Recall_Scores =", "bm25Rank: bigint", "bm25Rank: number"),
            (gate["GENERATED_V5"] + "contract.ts", '"ycoding.v5.Recall_Scores": {', 'name: "startByte"', 'name: "endByte"'),
        ], sources, gate["check_recall_sources"])

    def check_team_changes(self, sites):
        self.assertTrue(callable(gate.get("check_team_sources")), "missing Team source checker")
        sources = {path: gate["production"](gate["read"](path)) for path in gate["TEAM_PATHS"]}
        self.check_source_changes(sites, sources, gate["check_team_sources"])

    def test_team_selection_and_finished_cleanup_must_use_the_current_frozen_run(self):
        session = gate["TUI"] + "session/"
        host, team, panel = (session + x for x in ("inspection.rs", "inspection/team.rs", "inspection/team/panel.rs"))
        retire = session + "retirement.rs"
        self.check_team_changes([
            (host, "fn input(", "return self.apply(press.pick);", "return keep;"),
            (host, "fn input(", "self.apply((*pick).clone())", "keep"),
            (host, "fn apply(", "self.reader.detail = Some(key)", "self.reader.detail = None"),
            (host, "fn apply(", "self.reader.other_groups_open = !self.reader.other_groups_open;", ""),
            (host, "fn apply(", "self.reader.target = Some(key);", "self.reader.target = None;"),
            (session + "recorded_history.rs", "fn list(", "Pick::Term(first.term_key.clone())", "Pick::Close"),
            (session + "recorded_history.rs", "fn list(", "Pick::OtherGroups", "Pick::Close"),
            (session + "recorded_history.rs", "fn list(", "Pick::Group(first.call_key())", "Pick::Close"),
            (host, "fn inspect_team(", "self.open_team(Filter::All, None)", "Action::None"),
            (host, "fn render_inspection(", "team.panel(self, size)", "empty()"),
            (host, "fn inspection_input(", "!page.current(self)", "false"),
            (host, "fn inspection_input(", "team.input(self, key, size)", "(true, Action::None)"),
            (team, "fn current(", "self.revision == entry.revision", "true"),
            (team, "fn entries<'a>(", "self.filter.matches(entry)", "true"),
            (team, "fn input(", "layout.hit(row, col).as_ref() == Some(&press.pick)", "true"),
            (team, "fn input(", "self.apply(app, &layout, &roster, &entries, press.pick)", "keep"),
            (team, "fn input(", "if layout.contains(&pick)", "if true"),
            (team, "fn input(", "retirement::preview(app).as_ref() != Some(frozen)", "false"),
            (team, "fn apply(", "current.filter(|entry| subject.current(entry))", "current"),
            (team, "fn apply(", "current.filter(|entry| self.mode.matches(Some(entry)))", "current"),
            (team, "fn apply(", "composer::rail_task_page(app, older)", "None"),
            (team, "fn apply(", "Page::inspect(subject.target, false)", "Page::inspect(subject.target, true)"),
            (team, "fn apply(", "Pick::Agents => Command::Subagents", "Pick::Agents => Command::Shells"),
            (team, "fn apply(", "self.filter == Filter::Finished && self.query.is_empty()", "true"),
            (team, "fn apply(", "retirement::preview(app).as_ref() != Some(&frozen)", "false"),
            (team, "fn apply(", "retirement::remove(app, frozen.clone())", "retirement::remove(app, current())"),
            (team, "fn apply(", "retirement::check(app, &command)", "Action::None"),
            (panel, "fn tools(", '"Finished", &roster.finished, !active, Filter::Finished', '"Finished", &roster.active, !active, Filter::All'),
            (panel, "fn list(", "retirement::preview(self.app)", "None"),
            (panel, "fn secondary(", "retirement::preview(app).as_ref() == Some(frozen)", "true"),
            (panel, "fn secondary(", '"Confirm removal", Pick::Confirm', '"Confirm removal", Pick::Keep'),
            (panel, "fn secondary(", '"Check removal receipt", Pick::Check(id)', '"Check removal receipt", Pick::Confirm'),
            (retire, "fn preview(", "app.retirement.as_ref().is_some_and(State::unresolved)", "false"),
            (retire, "fn preview(", "(1..=100).contains(&targets.len())", "true"),
            (retire, "fn from_task(", 'field(task, "parentID") == Some(parent)', "true"),
            (retire, "fn from_task(", 'preview["eligible"] != true', "false"),
            (retire, "fn report(", "check = Some(state.request.command.clone());", ""),
            (retire, "fn remove(", "preview(app).as_ref() != Some(&frozen)", "false"),
            (retire, "fn remove(", "preview: frozen", "preview: selection"),
            (retire, "fn check(", "s.request.command == command", "true"),
            (retire, "fn check(", "matches!(s.status, Status::Unknown(_))", "true"),
            (retire, "fn check(", "check: true", "check: false"),
            (retire, "fn check(", "..state.request.clone()", "..replacement()"),
        ])

    def test_team_rail_and_footer_reach_the_same_roster_and_refresh_after_settlement(self):
        tui = gate["TUI"]
        self.check_team_changes([
            (tui + "keymap.rs", "const DEFAULTS:", '"team_active"', '"unused_tab"'),
            (tui + "session/inspection/team.rs", "const BINDINGS:", '"team_next"', '"team_active"'),
            (tui + "session/inspection/team.rs", "fn input(", 'self.mode.matches(entries.get(at).copied())', 'true'),
            (tui + "session/inspection/team.rs", "fn input(", 'if repeat', 'if false'),
            (tui + "session/inspection/team.rs", "fn task(", 'Mode::Stopping(Subject::of(entry))', 'Mode::Browse'),
            (tui + "session/inspection/team.rs", "fn apply(", 'text.encode_utf16().count() > 65_536', 'false'),
            (tui + "session/inspection/team/panel.rs", 'fn secondary(', '"Manage individual agents", Pick::Agents', '"Manage individual agents", Pick::More'),
            (tui + "session/inspection/team/panel.rs", 'fn list(', 'Pick::Row(Subject::of(entry))', 'Pick::List'),
            (tui + "session/inspection/team/panel.rs", 'fn layout(', 'sheet.list(', 'sheet.other('),
            (tui + "session/inspection/team/panel.rs", 'fn layout(', 'sheet.detail(', 'sheet.other('),
            (tui + "session/inspection/team/panel.rs", 'fn button(', 'self.target(x..x + width, y, pick);', ''),
            (tui + "session/inspection/team/panel.rs", 'fn target(', 'self.layout.tabs.push(pick.clone());', ''),
            (tui + "session/inspection/team/panel.rs", 'fn field(\n', 'self.target(cols, y, pick);', ''),
            (tui + "session/inspection.rs", "fn current(", "self.epoch == app.epoch", "true"),
            (tui + "session/inspection.rs", "fn inspection_input(", "history.input(self, key, size)", "(true, Action::None)"),
            (tui + "session/workbench.rs", "fn workbench_input(", "self.inspection_input(key, size)", "None"),
            (tui + "rail.rs", "fn render(", "crate::team::Roster::read(app)", "other()"),
            (tui + "rail.rs", "fn render(", "Target::Inspect(entry.target.clone(), entry.running)", "Target::Finished"),
            (tui + "rail/side.rs", "fn fill(", "tasks(builder, app, roster, tab == Tab::Running);", ""),
            (tui + "rail/side.rs", "fn tasks(", "e.active && e.target.kind == kind", "e.running"),
            (tui + "view.rs", "fn activity(", "Some(target.clone())", "None"),
            (tui + "session.rs", "fn observe_event(", 'Some("session.task.updated") => self.composer.dirty = true', '_ => {}'),
            (tui + "session.rs", "pub(crate) async fn run(", 'app.retirement_unsupported = !client.has_matching_contract();', 'app.retirement_unsupported = false;'),
            (tui + "session.rs", "fn settle_shells(", "self.reconcile_task_controls();", ""),
            (tui + "session.rs", "fn perform_intent(", "self.rail.fold_agents = !self.rail.fold_agents;", ""),
            (tui + "team.rs", "fn project(", 'held: matches!(state, "waiting" | "paused")', 'held: false'),
            (tui + "team.rs", "fn project(", '.filter(|s| s.status() == "running")', '.filter(|_| true)'),
            (tui + "team.rs", "fn current(", 'shells[index].status() == "running" && shell.status() != "running"', 'true'),
            (tui + "team.rs", "fn count(", 'exact.unwrap_or(n), exact.is_some()', '0, true'),
        ])

    def test_team_shortcuts_and_agent_shell_actions_stop_at_their_own_handlers(self):
        tui = gate["TUI"]
        core = gate["CORE"]
        runtime = gate["RUNTIME"]
        detail = tui + "session/destinations"
        shell = runtime + "remote_derived/session.rs"
        service = core + "session/orchestration/service.rs"
        self.assertTrue(callable(gate.get("check_team_targets")), "missing Team target checker")
        self.check_source_changes([
            (detail + ".rs", "fn open_voice_input(", "Inspection::Device(Device::Microphone)", "Inspection::Device(Device::Output)"),
            (detail + ".rs", "fn input(", "Some(device) => Inspection::Device(device)", "Some(device) => Inspection::Device(Device::Microphone)"),
            (detail + "/preferences.rs", "fn content(", "Device::Output.row(app)", "Device::Microphone.row(app)"),
            (detail + "/preferences.rs", "fn row(", "Do::Inspect(Some(self))", "Do::Inspect(None)"),
            (detail + "/presentation.rs", "fn overlay(&self, app:", "let row = device.row(app);", "let row = Device::Microphone.row(app);"),
            (tui + "shell.rs", "async fn verify(", 'root(client, owner, &direct).await?["id"] != view["id"]', "false"),
            (tui + "shell.rs", "async fn verify(", 'field(&info["metadata"], "sessionID") != Some(&shell.owner)', "false"),
            (tui + "shell.rs", "async fn output(", "verify(client, view, shell).await?", "unchecked()"),
            (tui + "shell.rs", "async fn output(", '"limit":65536', '"limit":65537'),
            (runtime + "handlers.rs", '"session.subagent.cancel"', 'session_subagent::cancel', 'session_subagent::resume'),
            (runtime + "session_subagent.rs", "fn cancel(", ".cancel_expected(&parent, &child, request.params.expected_run)", ".cancel_expected(&parent, &child, None)"),
            (service, "fn check_run(", "if current != expected", "if false"),
            (service, "fn cancel_expected(", "self.check_run(child_id, expected_run)?;", ""),
            (service, "fn cancel_expected(", '"paused", "supervising"', '"supervising"'),
            (service, "fn cancel_expected(", "self.execution.interrupt(child_id)", "self.execution.interrupt(parent_id)"),
            (runtime + "remote_derived/mod.rs", '"session.team.shell.control"', 'session::shell_control', 'session::shell_kill'),
            (shell, "fn owned_shell(", "member.id != scoped.id", "false"),
            (shell, "fn owned_shell(", "!target::descends(", "target::descends("),
            (shell, "fn owned_shell(", "member.location != location", "false"),
            (shell, "fn shell_control(", "owned_shell(&invocation, &id)", "unverified(&id)"),
            (shell, "fn shell_control(", ".stop(&id)", ".revoke(&id)"),
            (shell, "fn shell_control(", "shell.restart_current(&check_id)", "true"),
            (shell, "fn shell_control(", "platform.shell.claim_restart(&id)", "Ok((0, None))"),
            (shell, "fn shell_control(", '.invoke("shell", input, scope.context)', '.invoke("other", input, scope.context)'),
            (shell, "fn shell_control(", "result.shell_id = Some(convert::wire(new_id));", ""),
            (core + "platform/shell/mod.rs", "fn claim_restart(", "session.restarting.swap(true, Ordering::AcqRel)", "false"),
        ], {path: gate["production"](gate["read"](path)) for path in gate["TEAM_TARGETS"]}, gate["check_team_targets"])

    def test_team_bindings_counters_and_actions_require_connected_consumers(self):
        tui = gate["TUI"]
        team, panel, task = (tui + "session/" + x for x in ("inspection/team.rs", "inspection/team/panel.rs", "task_control.rs"))
        roster = tui + "team.rs"
        self.check_team_changes([
            (tui + "session.rs", "fn perform_intent(", "self.open_team(filter, target)", "self.inspect_team()"),
            (tui + "session.rs", "Action::TeamTask(request)", "task_control::perform(&client,*request)", "other(&client,*request)"),
            (tui + "session.rs", "Reply::TeamTask(reply)", "task_control::settle(app,*reply)", "other(app,*reply)"),
            (tui + "session.rs", "fn disconnected(", "task_control::disconnect(self);", ""),
            (tui + "composer.rs", "fn apply(", "app.reconcile_task_controls();", ""),
            (tui + "operations.rs", "fn active(state: &str)", '"waiting" | "paused"', '"waiting"'),
            (tui + "session/workbench.rs", "fn workbench_input(", '"chat_audio" => self.show_destination("setvoice")', '"chat_audio" => Action::None'),
            (tui + "session/workbench.rs", '"chat_running" =>', "self.rail.tab = crate::rail::Tab::Running", "self.rail.tab = other"),
            (tui + "session/workbench.rs", '"chat_audio" =>', "self.open_voice_input()", "Action::None"),
            (tui + "atelier.rs", "fn footer(", "Roster::counts(app)", "Roster::default()"),
            (tui + "atelier.rs", "fn footer(", "roster.running_agents", "roster.active"),
            (tui + "atelier.rs", "fn footer(", "roster.running_shells", "roster.finished"),
            (tui + "atelier.rs", "fn footer(", "Some(Intent::Team(filter, None))", "None"),
            (roster, "fn matches(", "Self::Agents => item.running", "Self::Agents => item.active"),
            (roster, "fn matches(", "Self::Shells => item.running", "Self::Shells => item.active"),
            (roster, "fn matches(", "Self::Finished => !item.active", "Self::Finished => !item.running"),
            (roster, "fn current(", 'field(task, "parentID") != parent', "false"),
            (roster, "fn current(", "key(task) > key(agents[index])", "true"),
            (roster, "fn current(", ".entry((&shell.owner, &shell.id))", ".entry(&shell.id)"),
            (roster, "fn project(", 'work.count("running", |s| s == "running")', 'work.count("active", |_| true)'),
            (roster, "fn project(", "running_shells: running.text()", "running_shells: finished.text()"),
            (roster, "fn project(", "let now = app.presentation_time();", "let now = 0;"),
            (roster, "fn project(", "duration(task_elapsed(task, now))", "duration(None)"),
            (roster, "fn task_elapsed(", 'task["runStartedAt"]', 'task["created"]'),
            (roster, "fn task_elapsed(", 'task["time"]["created"]', 'task["time"]["updated"]'),
            (roster, "fn task_elapsed(", '.filter(|_| task["run"] == 1)', ''),
            (roster, "fn task_elapsed(", 'task["state"] == "running"', 'true'),
            (roster, "fn task_elapsed(", 'task["stoppedRecovery"]["itemID"].is_null()', 'true'),
            (roster, "fn task_elapsed(", 'task["time"]["updated"].as_u64()?', 'now'),
            (roster, "fn task_elapsed(", 'end.checked_sub(start)', 'Some(end.saturating_sub(start))'),
            (tui + "composer.rs", "fn metadata(", "crate::team::task_elapsed(entry.task, now).map(duration)", "None"),
            (tui + "composer.rs", "fn metadata(", "[model, status, Some(cache), elapsed]", "[model, status, Some(cache)]"),
            (tui + "composer.rs", "fn subagent_row(", "metadata(app, entry, available.saturating_sub(reserve + 4), now)", "String::new()"),
            (tui + "composer.rs", "fn subagent_row(", "spans.push(text(metadata, SUBDUED));", ""),
            (tui + "composer.rs", "fn subagents(", "rows.push(subagent_row(app, entry, chosen, width, now));", ""),
            (team, "fn input(", 'bound("team_previous")', 'bound("team_next")'),
            (team, "fn input(", 'bound("team_search")', "false"),
            (team, "fn input(", 'bound("team_finished")', "false"),
            (team, "fn controls(", "controls.push(Control::Pause)", "controls.push(Control::Resume)"),
            (team, "fn controls(", "controls.push(Control::Retry)", "controls.push(Control::Stop)"),
            (team, "fn task(", "self.focus(app, Pick::Keep)", "self.focus(app, Pick::Stop)"),
            (team, "fn task(", "app.control_task(entry, control)", "Action::None"),
            (panel, "fn detail(", "let controls = Team::controls(entry)", "let controls = []"),
            (panel, "fn detail(", "Pick::Control(subject.clone(), control)", "Pick::Close"),
            (panel, "fn detail(", "Pick::Control(subject.clone(), Control::Session)", "Pick::Close"),
            (task, "fn task_blocked(", "self.retirement_unsupported || self.remote_runtime()", "false"),
            (task, "fn outstanding(", "Phase::Pending | Phase::Unknown", "Phase::Pending"),
            (task, "fn task_blocked(", "r.outstanding()", "false"),
            (task, "fn task_blocked(", "r.phase == Phase::Retried", "false"),
            (task, "fn control_task(", "e.revision == entry.revision", "true"),
            (task, "fn control_task(", "self.task_blocked(entry, &control).is_some()", "false"),
            (task, "fn control_task(", "Control::Pause => Verb::Pause", "Control::Pause => Verb::Retry"),
            (task, "fn control_task(", "revision: entry.revision", "revision: None"),
        ])

    def test_team_dispatch_separates_agent_shell_read_mutation_and_lost_receipt(self):
        path = gate["TUI"] + "session/task_control.rs"
        self.check_team_changes([
            (path, "fn label(", 'Self::Pause => "pause"', 'Self::Pause => "resume"'),
            (path, "fn dispatch(", "client.source_epoch() != t.epoch", "false"),
            (path, "fn dispatch(", "!client.has_matching_contract()", "false"),
            (path, "fn dispatch(", "activity(&snapshot(client, t).await?)", "activity(&empty)"),
            (path, "fn dispatch(", "shell::output(client, &t.view, shell, 0)", "get_output()"),
            (path, "fn dispatch(", 'result.info["time"]["started"] != target.started', "false"),
            (path, "fn dispatch(", 'info["status"] != shell.status()', "false"),
            (path, "fn dispatch(", '"session.team.shell.control"', '"session.subagent.control"'),
            (path, "fn dispatch(", '"restart"', '"stop"'),
            (path, "fn dispatch(", 'id != target.id', 'true'),
            (path, "fn dispatch(", '"expectedRun":target.run', '"expectedRun":1'),
            (path, "fn dispatch(", '"session.subagent.cancel"', '"session.subagent.control"'),
            (path, "fn dispatch(", 'params["expectedRevision"] = json!(t.revision)', 'params["expectedRevision"] = json!(0)'),
            (path, "fn dispatch(", 'payload["messageID"] = json!(t.id)', 'payload["messageID"] = json!(other)'),
            (path, "fn dispatch(", '"session.subagent.control"', '"session.subagent.message"'),
            (path, "fn dispatch(", "Scope::Session(target.owner.clone())", "Scope::Session(target.id.clone())"),
            (path, "fn dispatch(", "run + u64::from(t.action == Verb::Retry)", "run"),
            (path, "fn dispatch(", 'task["parentID"] != target.owner', "false"),
            (path, "fn dispatch(", 'task["run"].as_u64() != expected', "false"),
            (path, "fn dispatch(", 'if !e.service_unavailable()', 'if true'),
            (path, "fn snapshot(", 'data["sourceEpoch"] != ticket.epoch', "false"),
            (path, "fn perform(", "request.ticket.action == Verb::Steer", "true"),
            (path, "fn perform(", 'm["id"] == request.ticket.id', "true"),
            (path, "fn perform(", "Reply(request.ticket, result)", "dispatch(client, &request).await; Reply(request.ticket, result)"),
            (path, "fn settle(", "r.ticket == ticket && r.phase == Phase::Pending", "r.phase == Phase::Pending"),
            (path, "fn settle(", "record.phase = Phase::Retried", "record.phase = Phase::Settled"),
            (path, "fn settle(", "record.phase = Phase::Unknown", "record.phase = Phase::Settled"),
            (path, "fn disconnect(", "if record.ticket.action.read()", "if true"),
            (path, "fn reconcile_task_controls(", "self.epoch != t.epoch", "false"),
            (path, "fn reconcile_task_controls(", "observed.run > t.target.run", "observed.run >= t.target.run"),
            (path, "fn reconcile_task_controls(", 'task["revision"].as_u64() <= t.revision', "false"),
            (path, "fn reconcile_task_controls(", '(Verb::Pause, Some("paused"))', '(Verb::Pause, Some("waiting"))'),
        ])

    def check_subagent_changes(self, sites):
        self.assertTrue(callable(gate.get("check_subagent_sources")), "missing subagent control source checker")
        sources = {path: gate["production"](gate["read"](path)) for path in gate["SUBAGENT_PATHS"]}
        self.check_source_changes(sites, sources, gate["check_subagent_sources"])

    def test_subagent_control_id_roles_actions_and_target_fields_match_shared_bindings(self):
        proto = "protocol/ycoding/v5/session.proto"
        generated = gate["GENERATED_V5"]
        ts = generated + "ycoding/v5/session_pb.ts"
        contract = generated + "contract.ts"
        rpc = "rpc session_subagent_control("
        self.check_subagent_changes([
            (proto, rpc, "operation_id: 4137", "operation_id: 4136"),
            (proto, rpc, "roles: LOCAL_CLIENT", "roles: LOCAL_CLIENT roles: RELAY"),
            (proto, rpc, "sensitivity: PRIVATE", "sensitivity: PUBLIC"),
            (proto, "enum SessionSubagentControlAction {", '"pause"', '"resume"'),
            (proto, "enum SessionSubagentControlAction {", "ACTION_RETRY = 4", "ACTION_RETRY = 5"),
            (proto, "message session_subagent_control_Request_params {", "required uint64 expectedRun", "optional uint64 expectedRun"),
            (proto, "message session_subagent_control_Request_params {", "expectedRevision = 4", "expectedRevision = 3"),
            (proto, "message session_subagent_control_Request_payload {", "utf16_max: 65536", "utf16_max: 65537"),
            (proto, "message session_subagent_control_Request_payload {", "messageID = 3", "messageID = 4"),
            (generated + "operations.ts", 'diagnosticName: "session.subagent.control"', "session_subagent_control_Request", "session_subagent_resume_Request"),
            (generated + "operations.ts", 'operationId: 4137,', "sensitivity: 2", "sensitivity: 1"),
            (generated + "operations.ts", 'diagnosticName: "cue.profile"', 'roles: [1]', 'roles: [1, 2]'),
            (contract, '"ycoding.v5.session_subagent_control_Request_params": {', 'name: "expectedRun"', 'name: "expectedRevision"'),
            (contract, '"ycoding.v5.session_subagent_control_Request_params": {', 'integerMin: "1"', 'integerMin: "0"'),
            (contract, '"ycoding.v5.session_subagent_control_Request_payload": {', 'name: "messageID"', 'name: "id"'),
            (contract, '"ycoding.v5.SessionSubagentControlAction": [', '1, 2, 3, 4', '1, 2, 3'),
            (ts, "export enum SessionSubagentControlAction {", "RETRY = 4", "RETRY = 3"),
            (ts, "export type session_subagent_control_Request_params =", "expectedRevision: bigint", "expectedRevision: number"),
            (ts, "export type session_subagent_control_Request_payload =", "action: SessionSubagentControlAction", "action: string"),
            (gate["CUE_DOMAIN"], '"ycoding.v5.SessionSubagentControlAction": {', '"3": "steer"', '"3": "retry"'),
        ])

    def test_control_effects_require_exact_run_revision_authority_and_postcommit_dispatch(self):
        runtime = gate["RUNTIME"] + "session_subagent.rs"
        core = gate["CORE"] + "session/orchestration/control.rs"
        self.check_subagent_changes([
            (gate["TUI"] + "api.rs", "fn parse(", 'path_values.get("parentID")', 'None'),
            (gate["RUNTIME"] + "connection.rs", "fn dispatch(", '| "session.subagent.control"', ""),
            (gate["RUNTIME"] + "dispatch.rs", "pub fn session(", 'id != LosslessString::from(scoped.as_str())', 'false'),
            (gate["RUNTIME"] + "handlers.rs", '"session.subagent.control"', "session_subagent::control", "session_subagent::resume"),
            (runtime, "fn local_control(", "!invocation.remote", "invocation.remote"),
            (runtime, "fn control(", "!local_control(&invocation)", "false"),
            (runtime, "fn control(", "invocation.session(&request.params.parent_id)", "invocation.session(&request.params.child_id)"),
            (runtime, "fn control(", "(Ok(Action::Pause), None, None)", "(Ok(Action::Pause), _, _)"),
            (runtime, "fn control(", "=> LocalAction::Retry", "=> LocalAction::Resume"),
            (runtime, "fn control(", "message_id: convert::identifier(&id)?", "message_id: new_id()"),
            (runtime, "fn control(", "request.params.expected_run", "1"),
            (runtime, "fn control(", "request.params.expected_revision", "1"),
            (runtime, "fn control(", "project_task(&task, &detail, false)", "project_task(&task, &detail, true)"),
            (gate["CORE"] + "session/orchestration/service.rs", "pub fn get(", "&task.parent_id == parent_id", "true"),
            (gate["CORE"] + "session/runner/mod.rs", "fn run_steps(", 'guard.wait_while(|| orchestration::paused(&services.store, &session.id))', 'guard.wait_while(|| Ok(false))'),
            (core, "fn allowed(", "(Self::Resume, State::Paused)", "(Self::Resume, State::Running)"),
            (core, "fn allowed(", "State::Cancelled | State::Failed", "State::Completed"),
            (core, "fn input(", "text.trim().is_empty()", "false"),
            (core, "fn input(", "text.encode_utf16().count() > 65_536", "false"),
            (core, "fn control(", "!action.allowed(&task.state)", "false"),
            (core, "fn control(", "run == expected_run", "true"),
            (core, "fn control(", "row.revision as u64 == expected_revision", "true"),
            (core, "fn control(", "row.parent_id == *parent.as_lossless()", "true"),
            (core, "fn control(", "snapshot.task_owner(&expected) == ledger::Owner::Absent", "true"),
            (core, "fn control(", "boundary.boundary_guard(child).await", "()"),
            (core, "fn commit(", "task.parent_id != self.expected.parent_id", "false"),
            (core, "fn commit(", "task.revision != self.expected.revision", "false"),
            (core, "fn commit(", "task.owner_started != self.expected.owner_started", "false"),
            (core, "fn commit(", "run != self.run", "false"),
            (core, "fn commit(", "interrupted::requires_repair_in(tx, id)?", "false"),
            (core, "fn commit(", "(Some(Change::Paused), Dispatch::None)", "(Some(Change::Paused), Dispatch::Wake)"),
            (core, "fn commit(", "(Some(Change::Unpaused), Dispatch::Resume)", "(Some(Change::Started), Dispatch::Wake)"),
            (core, "fn commit(", "one.record.id == task.input_id", "true"),
            (core, "fn commit(", "let fresh = self.admit(tx)?;", "let fresh = true;"),
            (core, "fn commit(", '"session.task.updated.2"', '"session.task.updated.1"'),
            (core, "fn commit(", "if retry {\n            current_run(tx, id)?", "if retry {\n            (run, start)"),
            (core, "fn admit(", "original.data == sent.data.encode()", "true"),
            (core, "fn settle_control(", "command.commit(tx, &sessions)", "command.commit_unchecked(tx)"),
            (core, "fn settle_control(", "self.execution.resume(child).await?", "self.execution.wake(child)?"),
        ])

    def test_task_v2_keeps_the_two_new_transitions_separate_from_v1_and_recall(self):
        runtime = gate["RUNTIME"]
        projection = gate["CORE"] + "session/orchestration/projection.rs"
        schema = "apps/schema/src/"
        generated = gate["GENERATED_V5"]
        ts = generated + "ycoding/v5/session_pb.ts"
        proto = "protocol/ycoding/v5/session.proto"
        self.check_subagent_changes([
            (schema + "session_event.rs", "fn definitions(", 'durable("session.task.updated", 2)', 'durable("session.task.updated", 1)'),
            (schema + "session_event.rs", "fn durable_definitions(", 'durable("session.task.updated", 1)', ""),
            (schema + "session_event.rs", 'if event_type.as_str() == Some("session.task.updated")', "version == Some(1)", "version == Some(2)"),
            (schema + "session_event.rs", 'if event_type.as_str() == Some("session.task.updated")', 'Some("paused" | "unpaused")', 'Some("paused")'),
            *((schema + "durable_event_manifest.rs", "const DURABLE:", f'"session.task.updated.{v}"', "") for v in (1, 2)),
            (schema + "session_orchestration.rs", "impl DomainEncode for Change", 'Self::Unpaused => ObjectEncoder::new().field("type", "unpaused")', 'Self::Unpaused => ObjectEncoder::new().field("type", "resumed")'),
            (projection, "fn apply(", "Change::Paused | Change::Unpaused", "Change::Resumed"),
            (projection, "fn raise_run(", 'row.value.value())) + 1', 'row.value.value()))'),
            (gate["CORE"] + "session/projector.rs", "fn fold_decoded(", '"session.task.updated.1" | "session.task.updated.2"', '"session.task.updated.1"'),
            (projection, "Change::Started =>", "raise_run(tx, &event.aggregate_id, event.created)?;", ""),
            (projection, "Change::Paused =>", 'row.state = "paused"', 'row.state = "running"'),
            (projection, "Change::Unpaused =>", 'state != "paused"', 'state != "running"'),
            (runtime + "log.rs", "fn record(", '"session.recall.recorded" | "session.task.updated"', '"session.recall.recorded"'),
            (runtime + "log.rs", 'Some("session.task.updated") => item!(', 'payload::change(data.field("change")?)?', 'None'),
            (runtime + "log/payload.rs", "fn change(", 'Some("unpaused") => Kind::Value16', 'Some("unpaused") => Kind::Value15'),
            (runtime + "convert.rs", "fn task(", "Wire::SessionorchestrationTaskStatePaused", "Wire::SessionorchestrationTaskStateWaiting"),
            (runtime + "session_subagent.rs", "fn list(", "page.summary.paused.map(count)", "None"),
            (proto, "message SessionOrchestration_Task {", "runStartedAt = 16", "runStartedAt = 17"),
            (proto, "message SessionLogItemValue24_data_change {", "value_16 = 16", "value_16 = 15"),
            (proto, "enum SessionOrchestration_Task_state {", "STATE_PAUSED = 10", "STATE_PAUSED = 9"),
            (generated + "contract.ts", '"ycoding.v5.SessionOrchestration_Summary": {', 'name: "paused"', 'name: "waiting"'),
            (ts, "export type SessionOrchestration_Task =", "runStartedAt: bigint", "runStartedAt: number"),
            (ts, "export type SessionLogItemValue24_data_change =", 'case: "value15"', 'case: "value16"'),
            (ts, "export type SessionLogItemValue24_data_change =", 'case: "value13"', 'case: "value16"'),
            (gate["CUE_DOMAIN"], '"ycoding.v5.SessionLogItemValue24_data_changeValue16_type": {', '"unpaused"', '"resumed"'),
            ("apps/shared/src/protocol/public-durable-versions.json", '"session.task.updated": ', "2", "1"),
            ("apps/web/src/remote/coordination.ts", 'const swarmTaskState:', 'unpaused: "running"', 'unpaused: "paused"'),
            ("apps/web/src/remote/coordination.ts", 'function reduceSwarm(', 'event.durable.version !== 2', 'event.durable.version !== 1'),
            ("apps/web/src/remote/coordination.ts", 'function swarmExecution(', '(reported ?? node.state) === "paused"', 'false'),
        ])

    def test_idle_send_distinguishes_accepted_from_sent_and_never_clears_a_newer_draft(self):
        shell, pill = (gate["WEB"] + name for name in ("shell.tsx", "interaction-control.tsx"))
        store = "apps/web/src/remote/store.ts"
        start = "function IdleControlPill("
        self.assertTrue(callable(gate.get("check_idle_sources")), "missing idle prompt receipt checker")
        self.check_source_changes([
            (shell, "const questionReceipt =", "item.id === id && item.sessionID === sessionID", "true"),
            (shell, "const questionReceipt =", 'item.kind === "user" && item.id === id', 'item.kind === "user"'),
            (shell, "<IdleControlPill", "scope === idleScope()", "true"),
            (shell, "<IdleControlPill", 'sendPrompt({ text, id, delivery: "steer" })', 'sendPrompt({ text, delivery: "steer" })'),
            (shell, "<IdleControlPill", "receipt={questionReceipt}", "receipt={other}"),
            (store, "sendPrompt: async (input)", "input.id ?? createMessageID()", "createMessageID()"),
            (store, "sendPrompt: async (input)", 'operation: "session.prompt", input: { id: messageID', 'operation: "session.prompt", input: { id: other'),
            (store, "const acceptSend =", "sends.has(mutation.id)", "false"),
            (store, "const acceptSend =", "mutations: [...container.state.mutations, mutation]", "mutations: []"),
            (pill, start, "props.receipt(current.id)", '"sent"'),
            (pill, start, "attempt()?.text === text().trim()", "false"),
            (pill, start, 'result === "sent" && current.text === text().trim()', 'result === "sent"'),
            (pill, start, 'setText("")', 'setText("different")'),
            (pill, start, "if (disabled()) return", ""),
            (pill, start, "props.onSend(input.text, input.id)", "props.onSend(input.text, other)"),
            (pill, start, "setAttempt(accepted ? input : undefined)", 'setText("")'),
            (pill, start, "setSubmitting(false)", 'setText(""); setSubmitting(false)'),
            (pill, start, "onClick={props.onClose}", "onClick={other}"),
            (pill, start, 'aria-label="Send to this Session"', 'aria-label="Send"'),
            (pill, start, "props.onOpenSettings?.(access().settingsUrl)", "other()"),
        ], {path: gate["production"](gate["read"](path)) for path in (shell, pill, store)}, gate["check_idle_sources"])

    def test_profile_effort_page_binds_each_wide_selection_to_the_current_session_and_device(self):
        shell, page = (gate["WEB"] + name for name in ("shell.tsx", "session-tool-pages.tsx"))
        self.assertTrue(callable(gate.get("check_profile_controls")), "missing model control checker")
        self.check_source_changes([
            (shell, "const suiteModel =", "modelSelectionKey({ sessionID }, state().activeDeviceID, state().generation)", "otherKey()"),
            (shell, "const suiteModel =", "paletteModels().get(key)", "undefined"),
            (shell, "<Show when={spec().screen === 77}", "binding={suiteModel()}", "binding={other()}"),
            (page, "function ProfileEffortPage(", "!profiles().some(row => row.value === name)", "false"),
            (page, "function ProfileEffortPage(", "!efforts().includes(variant)", "false"),
            (page, "function ProfileEffortPage(", "item.speed === value && item.available", "true"),
            (page, "function ProfileEffortPage(", "switchModelSpeed(models(), selected(), speed.speed)", "undefined"),
            *((page, f'<CustomSelect label="{label}"', 'onChange={' + method + '}', 'onChange={other}')
              for label, method in (("Profile", "chooseProfile"), ("Reasoning", "chooseEffort"), ("Speed", "chooseSpeed"))),
        ], {path: gate["production"](gate["read"](path)) for path in (shell, page)}, gate["check_profile_controls"])

    def test_lost_removal_reply_cannot_be_counted_as_a_new_removal(self):
        local = gate["TUI"] + "session/retirement.rs"
        runtime = gate["RUNTIME"] + "session_subagent.rs"
        removal = gate["CORE"] + "session/orchestration/retirement.rs"
        self.assertTrue("check_retirement_sources" in gate)
        sources = {path: gate["production"](gate["read"](path)) for path in gate["RETIREMENT_PATHS"]}
        self.check_source_changes([
            (runtime, "fn local_control(", "!invocation.remote", "true"),
            (runtime, "fn local_control(", "!invocation.older_peer", "true"),
            (runtime, "fn remove_finished(", "request.payload.receipt_only", "false"),
            (runtime, "fn remove_finished(", ".zip(receipt.outcomes)", ""),
            (runtime, "fn project_task(", "wire.retirement = preview.then", "wire.retirement = true.then"),
            (removal, "fn remove_selected(", "return command.replay(receipt);", ""),
            (removal, "fn remove_selected(", "if receipt_only", "if false"),
            (removal, "fn remove_selected(", "command.commit(tx, &sessions, &proof, &reserved)?", "unreachable!()"),
            (removal, "fn commit(", "return self.replay(row);", ""),
            (removal, "fn commit(", "set_kv(tx, &self.name, &Document::new(value)?, created)?;", ""),
            (removal, "fn replay(", "digest == &self.digest", "true"),
            (removal, "fn replay(", "values.len() != self.targets.len()", "false"),
            (removal, "fn held(", "return true;", "return false;"),
            (local, "fn perform(", "current.check = true;", "current.check = false;"),
            (local, "fn receipt(", 'field(data, "commandID")? != self.command', "false"),
            (local, "fn receipt(", 'result["run"].as_u64()? != target.run', "false"),
            (local, "fn receipt(", 'result["revision"].as_u64()? != target.revision', "false"),
            (local, "fn settle(", "!matches!(result, ResultStatus::Refused(_))", "true"),
        ], sources, gate["check_retirement_sources"])

    def test_task_run_is_current_but_retirement_preview_is_only_for_matching_local_readers(self):
        runtime = gate["RUNTIME"] + "session_subagent.rs"
        ingress = gate["RUNTIME"] + "session_ingress.rs"
        handlers = gate["RUNTIME"] + "handlers.rs"
        removal = gate["CORE"] + "session/orchestration/retirement.rs"
        paths = set(gate["RETIREMENT_PATHS"]) | {ingress, handlers}
        sources = {path: gate["production"](gate["read"](path)) for path in paths}
        self.check_source_changes([
            (handlers, "fn standard(", '"session.subagent.list", session_subagent::list', '"session.subagent.list", other'),
            (handlers, '"session.subagent.removeFinished"', "session_subagent::remove_finished", "session_remove"),
            (ingress, "fn register(", '"session.subagent.switchModel", switch_child_model', '"session.subagent.switchModel", switch_model'),
            (runtime, "fn local_control(", "invocation.mcp.is_none()", "true"),
            (runtime, "fn local_control(", "invocation.external.is_none()", "true"),
            (runtime, "fn remove_finished(", "!local_control(&invocation)", "false"),
            (runtime, "fn list(", "let preview = local_control(&invocation);", "let preview = true;"),
            (runtime, "fn list(", ".list_details(&parent, &page.data, preview)", ".list_details(&parent, &page.data, true)"),
            (runtime, "fn list(", ".zip(&details)", ".zip(details.iter().rev())"),
            *((runtime, anchor, "project_task(task, detail, preview)", "project_task(task, detail, true)")
              for anchor in ("fn list(", "fn task_reply(")),
            (runtime, "fn task_reply(", "preview_for.is_some_and(local_control)", "preview_for.is_some()"),
            (runtime, "fn task_reply(", "std::slice::from_ref(task), preview", "std::slice::from_ref(task), true"),
            (runtime, "fn task_reply(", "let [detail] = details.as_slice()", "let Some(detail) = details.first()"),
            (runtime, "fn project_task(", "let mut wire =", "let preview = true; let mut wire ="),
            (runtime, "fn project_task(", "wire.run = detail.run;", "wire.run = preview.then_some(1);"),
            (runtime, "fn project_task(", "wire.run = detail.run;", "wire.run = None;"),
            (runtime, "fn project_task(", "wire.run_started_at = detail.run_started_at;", "wire.run_started_at = None;"),
            (runtime, "fn project_task(", "detail.protected.is_none()", "true"),
            (runtime, "fn project_task(", "detail.protected.map(convert::text)", "None"),
            (runtime, "fn project_task(", "Ok(wire)", "wire.retirement = None; Ok(wire)"),
            (ingress, "fn switch_child_model(", "&task, Some(&invocation)", "&task, None"),
            (ingress, "fn launch(", "&task, None", "&task, Some(&invocation)"),
            *((runtime, f"fn {method}(", "&task, None", "&task, Some(&invocation)") for method in ("message", "answer", "cancel", "resume")),
            (removal, "fn list_details(", "task.revision.get() as u64", "0"),
            (removal, "fn list_details(", "let targets = tasks", "let preview = true; let targets = tasks"),
            (removal, "fn list_details(", "current_run(&mut snapshot, child_id.as_lossless())?", "(1, None)"),
            (removal, "fn list_details(", "task.time.created.get() as u64", "0"),
            (removal, "fn list_details(", "if run > 1", "if false"),
            (removal, "fn list_details(", "row.revision as u64 != revision", "false"),
            (removal, "fn list_details(", "row.parent_id != *parent.as_lossless()", "false"),
            (removal, "fn list_details(", "run: None", "run: Some(run)"),
            (removal, "fn list_details(", "run_started_at: None", "run_started_at: Some(created)"),
            (removal, "fn list_details(", 'protected: Some("changed")', "protected: None"),
            (removal, "fn list_details(", "let protected = if preview", "let protected = if true"),
            (removal, "fn list_details(", "run: Some(run)", "run: Some(1)"),
            (removal, "fn list_details(", "start.unwrap_or(created)", "created"),
            (removal, "start.unwrap_or(created)", "protected,", "protected: None,"),
            (removal, "fn current_run(", "*value != JsonValue::Number(run as f64)", "false"),
            (removal, "fn current_run(", "u64::try_from(row.time_updated)", "u64::try_from(0)"),
            (removal, "fn current_run(", "*value <= MAX_NUMBER", "true"),
            (removal, "fn protection(", "current_run(read, id)?.0 != target.run", "false"),
            (removal, "fn protection(", "u64::try_from(task.revision).ok() != Some(target.revision)", "false"),
        ], sources, gate["check_retirement_sources"])
        self.assertEqual(paths, set(gate["RETIREMENT_PATHS"]))

    def check_cue_changes(self, sites):
        self.assertIn("check_cue_profile_sources", gate.keys() & {"check_cue_profile_sources"})
        sources = {path: gate["production"](gate["read"](path)) for path in gate["CUE_PROFILE_PATHS"]}
        self.check_source_changes(sites, sources, gate["check_cue_profile_sources"])

    def test_cue_profile_operation_labels_and_actions_must_match_the_local_decoder(self):
        proto = "protocol/ycoding/v5/session.proto"
        generated = gate["GENERATED_V5"]
        native = gate["RUNTIME"] + "handlers/cue_profile.rs"
        memory = gate["BUILTIN"] + "memory/profiles.rs"
        self.check_cue_changes([
            *((proto, "rpc cue_profile(", edge, replacement) for edge, replacement in (
                ("operation_id: 4136", "operation_id: 4137"), ("roles: LOCAL_CLIENT", "roles: LOCAL_CLIENT roles: REMOTE_CLIENT"),
                ("scope: SESSION", "scope: LOCATION"), ("mutation: MUTATION", "mutation: READ"), ("sensitivity: PRIVATE", "sensitivity: PUBLIC"))),
            (proto, "enum CueProfileAction {", '"model-reindex"', '"model-retry"'),
            (proto, "enum CueProfileAction {", 'CUE_PROFILE_ACTION_STATUS = 1', 'CUE_PROFILE_ACTION_NEW = 9 [(ycoding.v5.domain_label) = "new"]; CUE_PROFILE_ACTION_STATUS = 1'),
            (proto, "enum CueProfileScope {", "CUE_PROFILE_SCOPE_REPOSITORY = 1", "CUE_PROFILE_SCOPE_REPOSITORY = 2"),
            (proto, "message cue_profile_Request_params {", "sessionID = 1", "sessionID = 2"),
            (proto, "message cue_profile_Request_payload {", "expectedDigest = 5", "expectedDigest = 4"),
            (proto, "message cue_profile_Request_payload {", "utf16_min: 64", "utf16_min: 1"),
            (proto, "message cue_profile_Request_payload {", "required CueProfileAction action", "optional CueProfileAction action"),
            (generated + "operations.ts", 'diagnosticName: "cue.profile"', '"ycoding.v5.cue_profile_Request"', '"ycoding.v5.cue_profile_Result"'),
            (generated + "ycoding/v5/session_pb.ts", "export enum CueProfileAction {", "MODEL_SWITCH = 7", "MODEL_SWITCH = 8"),
            (generated + "ycoding/v5/session_pb.ts", "export type cue_profile_Request_payload =", "action: CueProfileAction", "action: CueProfileScope"),
            (generated + "contract.ts", '"ycoding.v5.cue_profile_Request_payload": {', 'name: "candidateDigest"', 'name: "baselineDigest"'),
            (generated + "contract.ts", '"ycoding.v5.cue_profile_Request_payload": {', 'utf16Max: 64', 'utf16Max: 256'),
            (generated + "contract.ts", '"ycoding.v5.CueProfileScope":', '[1, 2]', '[1]'),
            ("apps/shared/src/client/generated/domain.ts", '"ycoding.v5.CueProfileAction": {', '"model-switch"', '"model-rollback"'),
            (native, "fn input(", 'Action::ModelRetry => "model-retry"', 'Action::ModelRetry => "model-resume"'),
            (native, "fn input(", 'Some(Scope::Knowledge) => Some("knowledge".into())', 'Some(Scope::Knowledge) => None'),
            (native, "fn input(", "&payload.authorized", "&Some(true)"),
            *((native, "fn input(", "text(payload." + field + ")?", "None") for field in ("profile", "expected_digest", "baseline_digest", "candidate_digest")),
            (memory, "impl Request {", '"model-switch" => Action::Switch', '"model-switch" => Action::Rollback'),
            (memory, "impl Request {", '"model-reindex" => Action::Reindex', '"model-reindex" => Action::Retry'),
        ])

    def test_cue_profile_timing_never_replaces_local_authority_or_the_reply(self):
        runtime = gate["RUNTIME"]
        native = runtime + "handlers/cue_profile.rs"
        connection = runtime + "connection.rs"
        settle = "async fn settle("
        self.check_cue_changes([
            (gate["TUI"] + "api.rs", "fn parse(", "op.diagnostic_name == canonical", "false"),
            (gate["TUI"] + "api.rs", "fn run(", "target.connect_operator().await?", "test_client"),
            (runtime + "handlers.rs", "fn standard(", 'dispatcher.handle("cue.profile", cue_profile::settle)?;', ''),
            (connection, "fn dispatch(", 'descriptor.diagnostic_name == "cue.profile"', "false"),
            (connection, "fn dispatch(", "profile.then_some(cancelled)", "None"),
            (connection, "fn dispatch(", "profile_abort = Some(handle);", ""),
            *((connection, method, "handle.abort();", "") for method in ("fn cancel(", "fn finish(")),
            (runtime + "dispatch.rs", "fn invoke_local(", "v5::PeerRole::LocalClient", "v5::PeerRole::RemoteClient"),
            (runtime + "dispatch.rs", "fn invoke_local(", "cancellation.unwrap_or_default()", "Default::default()"),
            (runtime + "wire_trace.rs", "fn start(", '"health.get" | "monitoring.get"', '"health.get" | "monitoring.get" | "cue.profile"'),
            (runtime + "wire_trace.rs", "fn start(", "Metric::RpcWriteMicros", "Metric::RpcReadMicros"),
            (runtime + "wire_trace.rs", "fn measure(", "operation: self.operation_id", "operation: 4135"),
            (native, "fn eligible(", "info.parent_id.is_none()", "true"),
            (native, "fn eligible(", "info.origin.is_none()", "true"),
            *((native, settle, edge, "false") for edge in ("invocation.remote", "invocation.mcp.is_some()", "invocation.external.is_some()",
                                                        "invocation.older_peer", "!eligible(&owner.info)", "held.info.project.id != owner.info.project_id")),
            (native, settle, "invocation.session(&request.params.session_id)?", "other_id"),
            *((native, settle, edge, "true") for edge in ("!cancelled.load(Ordering::Acquire)", "locations.is_current(&held)",
                "Arc::ptr_eq(&agents, &held.agents.snapshot())", "eligible(info)", "info.time.created == owner.info.time.created",
                "info.agent == owner.info.agent", "info.permission_ceiling == owner.info.permission_ceiling")),
            (native, "fn drop(", "self.0.cancel();", ""),
            (native, settle, ".cue_profile(current.clone())", ".unrestricted()"),
            (native, settle, "memory.settle_local(input, context)", "memory.settle(input, context)"),
            (native, settle, "current().await.map_err(refusal)?;", ""),
            (native, settle, "convert::json_to_value(&result.structured)", "Default::default()"),
            (native, "fn refusal(", "Failure::Forbidden(message)", "Failure::Invalid(message)"),
            (gate["CORE"] + "tools/context/policy.rs", "fn cue_profile(", "current: Some(current)", "current: None"),
            (gate["BUILTIN"] + "memory.rs", "mod findings;", "mod profiles;", ""),
            (gate["BUILTIN"] + "memory.rs", "fn settle(", "validate_input(input, &action)?;", ""),
            (gate["BUILTIN"] + "memory.rs", "fn settle(", "validate_input(input, &action)?;", "validate_input(input, &action)?; self.settle_local(input, context);"),
            (gate["BUILTIN"] + "memory.rs", "fn validate_input(", '"model-install" =>', '"model-switch" | "model-install" =>'),
            (gate["BUILTIN"] + "memory.input-schema.json", '"oneOf"', '"model-install"', '"model-switch"'),
        ])

    def test_cue_profile_selection_requires_current_proof_and_committed_activation(self):
        profile = gate["BUILTIN"] + "memory/profiles.rs"
        self.check_cue_changes([
            (profile, "fn decode(", 'optional_bool(fields, "authorized")', "Ok(Some(true))"),
            (profile, "fn decode(", "required_digest(fields)", "Ok(String::new())"),
            (profile, "fn decode(", "!reports.valid()", "false"),
            (profile, "fn decode(", "allowed.contains(&key)", "true"),
            (profile, "fn current(", "context.current.is_none()", "false"),
            (profile, "fn current(", "!super::active(context).await", "false"),
            (gate["BUILTIN"] + "memory.rs", "fn active(", "context.is_current().fuse()", "other.is_current().fuse()"),
            (profile, "fn ready_for(", "request.expected.as_deref()", "Some(\"stale\")"),
            (profile, "fn ready_for(", "active.space_id() != expected.space_id()", "false"),
            (profile, "fn commit(", "row.parent_id.is_some()", "false"),
            (profile, "fn commit(", "context.cancellation.is_cancelled()", "false"),
            (profile, "fn commit(", "current.as_ref().map(|record| record.value.value())", "None"),
            (profile, "fn commit(", "resources::set_kv(", "resources::remove_kv("),
            (profile, "fn verify_measurement(", "model.validate_readiness(report)", "Some(1)"),
            (profile, "fn verify(", "sha256(&bytes) != digest", "false"),
            (profile, "fn verify(", "quality(&before, &after)?;", ""),
            (profile, "fn activate(", "target.load_for_activation()", "true"),
            (profile, "fn activate(", "published.activation_failed = !can_activate;", "published.activation_failed = false;"),
            (profile, "fn activate(", "published.active = staged.clone();", ""),
            (profile, "fn activate(", "commit(client, self, &published, None)?;", ""),
            (profile, "fn start_semantic(", "fallback.disable();", ""),
            (profile, "fn settle_local(", "self.control(input, context)", "self.settle(input, context)"),
            (gate["RUNTIME"] + "production.rs", "fn production_registered(", "globals::Globals::semantic(client.clone(), &production).await?", "default()"),
            (gate["RUNTIME"] + "production/globals.rs", "fn semantic(", "Memory::start_semantic", "Memory::new"),
        ])

    def test_cue_profile_cancellation_preempts_current_identity_and_is_checked_again(self):
        memory = gate["BUILTIN"] + "memory.rs"
        context = gate["CORE"] + "tools/context/mod.rs"
        self.assertIn(context, gate["CUE_PROFILE_PATHS"])
        self.check_cue_changes([
            (gate["CUE_PROFILE"], "fn current(", "source.invocation_id==context.invocation_id", "true"),
            (gate["CUE_PROFILE"], "fn current(", "!super::active(context).await", "context.cancellation.is_cancelled()"),
            (memory, "fn active(", "select_biased!", "select!"),
            (memory, "fn active(", "context.cancellation.cancelled().fuse() => false", "context.cancellation.cancelled().fuse() => true"),
            (memory, "fn active(", "current && !context.cancellation.is_cancelled()", "current"),
            (memory, "fn active(", "current && !context.cancellation.is_cancelled()", "!context.cancellation.is_cancelled()"),
            (context, "fn is_current(", "current().await.is_ok()", "true"),
        ])

    def test_cue_profile_control_binds_authorized_actions_to_their_own_effects(self):
        profile = gate["BUILTIN"] + "memory/profiles.rs"
        recall = gate["RESOURCES"] + "recall/"
        self.check_cue_changes([
            *((profile, "fn control(", edge, "") for edge in (
                "Request::decode(&input)?", "current(&context).await?;", "access.read(0).await?;", "view(&service, &status, preference.as_ref().ok(), &client)",
                "ready_for(&request, &preference, &active, &client, &data)?;", "next.paused = request.action == Action::Pause;",
                "target.generation(next.revision)", "stage = Some(candidate);", "next.staged = None;", "next.staged = Some(previous.clone());",
                "access.reserve().await?", "active.try_control()", "Preference::read(&checked)? != observed", "Self::install_model(&target)",
                "stage.prepare(&service,", "generation: Some(prepared)", "!access.valid()", "commit(&client, &preference, &next, Some(&context))?;",
                "active.set_paused(next.paused);", "active.retry_failed();", 'health.insert("paused".into(), JsonValue::Bool(next.paused));',
                "output(value).map_err(|_| Unavailable)")),
            (profile, "impl Access {", 'self.authorize("memory_read",', 'self.authorize("memory",'),
            (profile, "impl Access {", 'self.authorize("external_directory",', 'self.authorize("memory",'),
            (profile, "fn reserve(", 'self.authorize("memory_write",', 'self.authorize("memory_read",'),
            (profile, "fn reserve(", '"file_mutation"', '"memory_read"'),
            (profile, "impl Access {", "rule.effect != Effect::Deny", "true"),
            (profile, "fn output(", 'health["profileDigest"]', 'health["unrelated"]'),
            (profile, "fn output(", 'json!(self.staged.is_some())', 'json!(false)'),
            (profile, "fn prepare(", "changing != report.is_some()", "false"),
            (profile, "fn prepare(", '!matches_collection(report, &all, &eligible)', "false"),
            (profile, "fn matches_collection(", 'report["eligible_sha256"] != fingerprint(eligible)', "false"),
            (profile, "fn matches_collection(", 'report["corpus_sha256"] != fingerprint(all)', "false"),
            (profile, "fn matches_collection(", 'report["eligible_documents"] != eligible.len()', "false"),
            (profile, "fn verify(", "!same_cohort(&before, &after)", "false"),
            (profile, "fn same_cohort(", 'before["readiness"]["membership"] == after["readiness"]["membership"]', "true"),
            (profile, "fn same_cohort(", '"passage_membership_sha256",', ""),
            (profile, "fn same_cohort(", '.all(|k| before[*k] == after[*k])', '.any(|k| before[*k] == after[*k])'),
            (profile, "fn same_cohort(", 'positive(&before["benchmark_executable_bytes"])', "true"),
            (profile, "fn same_cohort(", 'target == after.get("target_executable_bytes")', "true"),
            (profile, "fn same_cohort(", '"build",', ""),
            (profile, "fn matches_collection(", 'for doc in eligible', 'for doc in all'),
            (profile, "fn matches_collection(", 'embedding_chunks(doc)', 'Vec::new()'),
            (profile, "fn matches_collection(", 'chunks.len() as u64 == expected', 'true'),
            (profile, "fn matches_collection(", 'report["passage_membership_sha256"] == sha256(chunks.into_iter().collect::<String>())', 'true'),
            (profile, "fn prepare(", "prepare_generation(&scope, &eligible, &still_allowed)", "prepare_generation(&scope, &all, &still_allowed)"),
            (profile, "fn prepare(", "!generation.matches_staged(self.target)", "false"),
            (profile, "fn matches_staged(", "self.matches(model)", "true"),
            (profile, "fn matches_staged(", "self.matches_file(model, model.vector_path(&self.scope))", "true"),
            (profile, "fn matches(", "self.matches_file(model, model.checkpoint_path(&self.scope))", "true"),
            (profile, "fn matches_file(", "projection == self.projection", "true"),
            (recall + "semantic.rs", "fn set_paused(", "self.shared.paused.swap(paused,", "self.shared.paused.swap(false,"),
            (recall + "semantic.rs", "fn retry_failed(", "plan.retry_failed();", ""),
            (recall + "semantic/staging.rs", "fn prepare_generation(", "health.entries != expected.len()", "false"),
            (recall + "semantic/staging.rs", "fn prepare_generation(", "work.cache.checkpoint(path)?", "fake()"),
            (recall + "semantic/staging.rs", "fn prepare_generation(", "work.cache.checkpoint(checkpoint)? != seal", "false"),
            (recall + "vectors.rs", "fn checkpoint(", "Self::read_seal(path, self.revision(), self.dimensions, Some(&snapshot))", "None"),
            (gate["RUNTIME"] + "production.rs", "fn compose_started(", ".with_semantic(semantic.clone())", ""),
        ])

    def test_cue_profile_authority_covers_model_files_proofs_and_the_vector_lock(self):
        profile = gate["BUILTIN"] + "memory/profiles.rs"
        self.check_cue_changes([
            (profile, "fn model(", "self.target(directory, &dir, &dir, write)?;", ""),
            (profile, "fn model(", "self.target(directory, &dir, &file, write)?;", ""),
            (profile, "fn file(", "target.parent().ok_or(Denied)?", "directory"),
            (profile, "fn target(", 'path(&boundary.join("*"))', 'path(&directory.join("*"))'),
            (profile, "fn target(", "self.read.push(path(target));", ""),
            (profile, "fn target(", "self.write.push(path(target));", ""),
            (profile, "if let Some(pair) = &request.pair", "access.model(&status.directory, &active, false)?;", ""),
            (profile, "fn control(", "vector_path.starts_with(&status.root)", "false"),
            (profile, "fn control(", "vector_path.starts_with(&status.knowledge_root)", "false"),
            (gate["RESOURCES"] + "recall/semantic.rs", "fn model_files(", "provision::verified_marker(&dir)", "dir.clone()"),
            (gate["RESOURCES"] + "recall/semantic.rs", "fn model_files(", "dir.join(artifact.name)", "dir.clone()"),
            *((profile, "fn control(", edge, "") for edge in (
                "access.model(&status.directory, &target, true)?;", "access.model(&status.directory, &active, false)?;",
                "candidate.checkpoint_path(&revision).ok_or(Unavailable)?",
                "access.file(&status.directory, &file, true)?;", 'file.with_added_extension("lock")',
                "access.model(&status.directory, &candidate, false)?;", "access.file(&status.directory, &proof, false)?;",
                "access.model(&status.directory, &model, false)?;", "model.vector_path(&g.scope).ok_or(Unavailable)?",
                "model.checkpoint_path(&g.scope).ok_or(Unavailable)?")),
        ])

    def test_republishing_unchanged_accounting_replaces_the_presentation_timestamp(self):
        handle = "apps/store/src/analytics/mod.rs"
        read = gate["CORE"] + "session/usage_read.rs"
        self.check_publication_edges([
            (handle, "fn update_usage(", "state.replace(publication.ok().cloned())"),
            (handle, "fn replace(", "previous.revision != current.revision"),
            (handle, "fn replace(", "previous.data.as_of != current.data.as_of"),
            (handle, "fn replace(", "next.revision = current.revision.clone()"),
            (handle, "fn replace(", "next.as_of = current.data.as_of"),
            (handle, "fn replace(", "entry.last_good = Some(updated)"),
            (handle, "fn replace(", "self.publication = Some(current)"),
            (read, "fn prepare_presentation(", "as_of: read.data.as_of"),
            (read, "fn presentation_inner(", "let mut as_of = summary_pres.as_of"),
            (read, "fn presentation_inner(", "as_of = value.as_of"),
        ])

    def test_voice_receipts_are_not_ordinary_prompt_helper_requests(self):
        voice = self.inventory.features["media.voice_costs"]
        self.assertEqual(voice.coverage, "instrumented")
        self.assertIn("source=prompt", voice.evidence)
        self.assertIn("agent=voice", voice.evidence)
        self.assertIn("media.voice_costs", voice.evidence)
        self.assertIn("exclude", self.inventory.features["inference.prompt"].evidence)
        self.assertNotIn("media.voice_costs", gate["REQUEST_FEATURES"].values())
        self.assertEqual(gate["REQUEST_FEATURES"]["prompt"], "inference.prompt")
        self.assertIn("session.provider.request.recorded.2", gate["production"](gate["read"]("apps/core/src/voice_usage.rs")))

    def test_media_request_guards_reject_misattribution_and_shadowing(self):
        requests = gate["FEATURE"] + "requests.rs"
        prompt = '"prompt" => Some("inference.prompt"),'
        for agent, name in (("image_gen", "image"), ("video_gen", "video")):
            arm = f'"prompt" if agent.as_str() == Some("{agent}") => Some("media.{name}_costs"),'
            self.check_publication_changes([
                (requests, "fn source_feature(", arm, variant)
                for variant in ("", arm.replace(agent, "voice"), arm.replace('"prompt"', '"step"'),
                                arm.replace(name + "_costs", "voice_costs"), prompt + arm)
            ])

    def test_discovery_is_scoped_and_does_not_replace_the_trial_or_claim_a_win(self):
        budget = gate["REFINEMENT"] + "budget.rs"
        comparison = gate["FEATURE"] + "comparison.rs"
        root = gate["CORE"] + "feature_value.rs"
        self.check_publication_changes([
            (budget, "fn latest(", "row.discovery.is_none() &&", ""),
            (budget, "fn latest_discovery(", "keys.contains(key.as_str())", "true"),
            (budget, "fn latest_discovery(", "cycle.started_ms >= since", "true"),
            (budget, "fn latest_discovery(", "history.active()", "history.cycles.last()"),
            (root, "fn collect(", "refinement::latest_discovery(data, &keys, since)", "refinement::latest_discovery(data, &keys, 0)"),
            (root, "fn collect(", "rows.extend(discovery_comparison(&cycle))", "()"),
            (root, '"learning.discovery"', 'value.status = "unavailable".into();', ""),
            (root, '"service.harness_trial"', 'value.status = "unavailable".into();', ""),
            (comparison, "fn discovery_comparison(", "checks.iter().filter(|m| m.verified).count()", "checks.len()"),
            (comparison, "fn discovery_comparison(", "value.failed = count((checks.len() - passed) as u64);", ""),
            (comparison, "fn discovery_comparison(", "Some(value)", 'value.status = "measured".into(); Some(value)'),
            (comparison, "fn trial_comparison(", "summary.discovery.is_some()", "false"),
        ])

    def test_discovery_report_keeps_controls_distinct_and_includes_costs_of_both_policies(self):
        owner = gate["FEATURE"] + "comparison.rs"
        self.check_publication_changes([(owner, "fn discovery_comparison(", before, after) for before, after in (
            ("&cycle.incumbent", "&cycle.challenger"), ("&cycle.transfer_control", "&cycle.baseline"),
            ("&cycle.evaluation_control", "&cycle.transfer_control"), ("&cycle.baseline, transfer, evaluation", "transfer, evaluation"),
            (".chain(&cycle.challenger)", ""), ("&run.probe, &run.composed, &run.transfer, &run.evaluation", "&run.transfer, &run.evaluation"),
            ("run.transfer.calls as i128", "run.probe.calls as i128"), ("run.evaluation.bytes as i128", "0"),
            ("i128::from(run.evaluation.micros)", "0"), ("run.later_net_calls,", "calls,"), ("run.later_net_micros,", "micros,"),
            ("if cycle.challenger.is_none()", "if false"), ("m.calls as u128", "1"), ("m.bytes as u128", "0"), ("u128::from(m.micros)", "0"),
            ("{comparison}Experiment", "Experiment"), ("cycle.probes,", "0,"), ("cycle.limit,", "cycle.probes,"),
            ("cycle.verifier_micros,", "0,"), ("cycle.elapsed_micros,", "micros,"), ("cycle.provider_calls,", "calls,"),
            ("cycle.added_tokens,", "0,"), ("cycle.provider_spend_microusd,", "0,"), ("cycle.retained_policy,", "cycle.choice,"),
            ("no general benefit established", "general benefit established"), ("Net excludes shared verification and setup", "Net includes verification"),
        )])

    def test_verified_only_accepts_first_pass_named_local_suites(self):
        session = gate["CORE"] + "session/"
        source = session + "runner/success.rs"
        verification = session + "autonomy/verification.rs"
        answer = session + "runner/answer.rs"
        self.check_verified_changes([
            (source, "fn stack(", '(Some("cargo"), Some("test"))', '(Some("cargo"), Some("check"))'),
            (source, "fn stack(", '(Some("bun"), Some("test"))', '(Some("bun"), Some("run"))'),
            *((source, "fn stack(", flag, "--other") for flag in ("--no-run", "--list", "--skip", "--pass-with-no-tests")),
            (source, "fn verified_suite(", "answer::parse_counts(output)?", "Default::default()"),
            (source, "fn verified_suite(", "total == 0 || counts.skipped != 0", "false"),
            (source, "fn verified_suite(", "finished != expected.max(1)", "false"),
            (source, "fn verified_suite(", "passed != total", "false"),
            (source, "fn verified_suite(", "ran.parse::<u32>().ok()? != total", "false"),
            (answer, "fn output(", '"truncated"', '"ignored"'),
            (answer, "fn parse_counts(", '" passed; 0 failed; "', '" passed; 1 failed; "'),
            (answer, "fn parse_counts(", 'line == "0 fail"', 'line == "1 fail"'),
            (verification, "fn calls(", 'field(structured, "toolCalls")', 'field(structured, "other")'),
            (verification, "fn passed(", 'field(structured, "exit") == Some(&JsonValue::Number(0.0))', "true"),
            *((verification, "fn passed(", f'field(structured, "{field}") != Some(&JsonValue::Bool(true))', "true")
              for field in ("timeout", "memoryLimit")),
            (source, "impl Draft {", 'pending::input_origin(Some(metadata)) != Some("direct")', "false"),
            (source, "impl Draft {", "verification::required_checks(task)", "Vec::new()"),
            (source, "impl Draft {", "stack(required.first()?)?", "Stack::Cargo"),
            (source, "impl Draft {", "required.len() > 8", "false"),
            (source, "impl Draft {", "checks.len() != required.len()", "false"),
            *((source, "fn observe(&mut self, assistant:", edge, "false") for edge in (
                "assistant.retry.is_some()", "assistant.error.is_some()", "assistant.rating == Some(msg::Rating::Down)",
                "tool.executed == Some(true)", "!matches!(tool.state, msg::ToolState::Completed(_))",
                'text(call, "status") != Some("completed")', 'verification::field(call, "executed") == Some(&JsonValue::Bool(true))',
                "!verification::passed(call)", "!self.checks.contains(&digest)", "!self.observed.insert(digest)", "stack != self.stack")),
            (source, "fn observe(&mut self, assistant:", "verified_suite(command, answer::output(call)?)?", "(self.stack, 1)"),
            (source, "fn observe(&mut self, assistant:", "self.passed.checked_add(n)?", "1"),
        ])

    def test_verified_detector_rejects_interrupted_reused_and_unscoped_work(self):
        runner = gate["CORE"] + "session/runner/"
        source = runner + "success.rs"
        hooks = runner + "harness_hooks.rs"
        local = runner + "mod.rs"
        self.check_verified_changes([
            (hooks, "fn scan(", "previous.is_none()", "true"),
            (hooks, "fn scan(", "ycoding_store::resources::telemetry_allowed(&snapshot, &[]).unwrap_or(false)", "true"),
            (hooks, "fn scan(", "ordinary.then(super::success::Detector::default)", "None"),
            (hooks, "fn scan(", "current.success = None;", ""),
            (hooks, "fn scan(", "last.saturating_sub(start) > 512", "false"),
            (hooks, "fn scan(", "success.observe(&message);", ""),
            (source, "impl Detector {", "if !self.started", "if true"),
            (source, "impl Detector {", "self.draft = Draft::new(user);", ""),
            (source, "impl Detector {", "d.observe(assistant)", "Some(())"),
            (source, "impl Detector {", "_ => self.disqualified = true", "_ => return"),
            (source, "fn prepare(", "let access = Access::open(", "return None; let access = Access::open("),
            (source, "fn prepare(", "owner.parent_id.is_some()", "false"),
            (source, "fn prepare(", "owner.fork.is_some()", "false"),
            (source, "fn prepare(", "sha256(access.scope().repository)", "String::new()"),
            (source, "fn prepare(", "draft.observed == draft.checks", "true"),
            (source, "fn prepare(", "draft.passed > 0", "true"),
            (source, "fn prepare(", "at != &final_message", "true"),
            (source, "record: Record {", "verified,", "verified: true,"),
            (local, "async fn run(&self, request: DrainRequest)", "self.0.services.store.pipeline.checked.take(&id);", ""),
            (local, "async fn run(&self, request: DrainRequest)", "self.finish_harness_run(&id, &lifecycle, &outcome).await", "Ok(())"),
            (local, "async fn finish_harness_run(", "harness_hooks::Checkpoint::scan(store, id, previous, start)", "Ok(None)"),
            (local, "async fn finish_harness_run(", "outcome != RunOutcome::Succeeded || checkpoint.unanswered()", "false"),
            (local, "async fn finish_harness_run(", "checkpoint.success.take()", "None"),
            (local, "async fn finish_harness_run(", "else if let Some(detector) = success", "if let Some(detector) = success"),
            (local, "async fn finish_harness_run(", ".prepare(&self.0.services, recall, session, plan)", ".prepare(&self.0.services, recall, session, None)"),
            (local, "async fn finish_harness_run(", ".stage(session.clone(), work)", ".take(session)"),
            (local, "fn retire_session(", "self.0.services.store.pipeline.checked.take(id);", ""),
            (source, "impl Pending {", "pending.len() < CAP", "true"),
            (source, "impl Pending {", "pending.insert(id, work);", ""),
            (source, "fn take(", ".remove(id)", ".get(id)"),
            (source, "fn take(", "value.at.elapsed() < PUBLISH_WITHIN", "true"),
            (gate["CORE"] + "session/read_pipeline.rs", "pub struct ReadPipeline {", "checked: super::runner::success::Pending", "checked: ()"),
        ])

    def test_verified_requires_completion_commit_and_matching_current_receipt(self):
        session = gate["CORE"] + "session/"
        source = session + "runner/success.rs"
        completion = session + "completion.rs"
        self.check_verified_changes([
            (session + "execution.rs", "if !lifecycle(&store, &id, Some(terminal.clone()))", "terminal == Terminal::Succeeded", "true"),
            (session + "execution.rs", "Completion::new(store.clone(), jobs)", ".complete(&id, coordinated)", ".latest(page)"),
            (completion, "fn complete(", "self.commit(session_id, active).await.map(drop)", "Ok(())"),
            (completion, "fn commit(", "!reviews.holds(tx)?", "false"),
            (completion, "fn commit(", "candidate_is_current(&mut reader, &jobs, &session_id, &active, &candidate)?", "true"),
            (completion, "fn candidate_is_current(", "current == *expected", "true"),
            (completion, "fn candidate_is_current(", ".get::<EventTable>(&key(&current.id.as_str().into()))?", "None"),
            (completion, "fn candidate_is_current(", "!unfinished(reader, jobs, session_id, active)?", "true"),
            (completion, "fn commit(", "if !publishable", "if false"),
            (completion, "fn commit(", "let appended = tables::append(", "return Ok(None); let appended = tables::append("),
            (completion, "fn commit(", "Append::Appended(event)", "Append::Existing(event)"),
            (completion, "fn commit(", "receipt(&event)", "receipt(&previous)"),
            (completion, "fn commit(", "pipeline.checked.take(&session_id)", "None"),
            (completion, "fn commit(", ".publish(tx, &published)", ".publish(tx, &previous)"),
            (completion, ".publish(tx, &published)", ".map_err(|error| tx.reject(error))?", ".ok()"),
            *((source, "impl Prepared {", edge, "false") for edge in (
                "self.input != receipt.input_id", "self.final_message != receipt.assistant_message_id", "self.record.owner != owner_key(id)",
                "self.at.elapsed() >= PUBLISH_WITHIN", "consent.enabled != 1", "consent.notice_version != ycoding_schema::telemetry::CURRENT_NOTICE_VERSION",
                "consent.decided_at >= self.started", "self.started > receipt.created", "owner.time_removed.is_some()", "owner.time_archived.is_some()",
                "owner.revert.is_some()", "owner.project_id != self.project", 'owner.scope.as_str() != Some("bound")', "owner.parent_id.is_some()",
                "owner.fork_session_id.is_some()", "owner.origin.is_some()", "&admission.session_id != id", "admission.time_created <= consent.decided_at",
                "admission.caused_by.is_some()", 'admission.input_origin.as_ref().and_then(|v| v.as_str()) != Some("direct")',
                "admission.coordination_group_id.is_some()")),
            (source, "impl Prepared {", "Window::load(tx)?", "None"),
            (source, "impl Prepared {", "let now = receipt.created;", "let now = self.started;"),
            (source, "impl Prepared {", "sha256(&stringify_json(&receipt.id.encode()))", "String::new()"),
            (source, "impl Prepared {", "value.owner != self.record.owner", "true"),
            (source, "impl Prepared {", "window.0.len() >= CAP", "false"),
            (source, "impl Prepared {", "window.0.push(self.record);", ""),
            (source, "impl Prepared {", "window.save(tx, now)", "Ok(())"),
        ])

    def test_verified_window_is_bounded_scoped_and_revocable(self):
        source = gate["CORE"] + "session/runner/success.rs"
        projector = gate["CORE"] + "session/projector.rs"
        resources = "apps/store/src/resources/"
        self.check_verified_changes([
            (source, "const CAP: usize = ", "64;", "6400;"),
            (source, "const TTL: i64 = ", "30 * DAY", "300 * DAY"),
            (source, "fn decode(", "items.len()<=CAP", "true"),
            (source, "fn load(", "tx.get::<KvTable>(&key(&VERIFIED_WINDOW.into()))", "Ok(None)"),
            (source, "fn save(", "resources::set_kv(tx, key, &Document::new(value)?, now)", "Ok(())"),
            (source, "fn read(", "resources::get_kv(snapshot, &VERIFIED_WINDOW.into())", "resources::get_kv(snapshot, &other)"),
            (source, "fn summary(", "v.time >= since.max(now.saturating_sub(TTL))", "true"),
            (source, "fn summary(", "v.time <= now", "true"),
            (source, "fn summary(", "owners.contains(&v.repository)", "true"),
            (source, "fn summary(", "result.tasks += 1;", ""),
            (source, "fn summary(", "if !row.verified", "if false"),
            (source, "fn summary(", "result.verified += 1;", "result.verified += row.tests as u64;"),
            (source, "fn summary(", "if let Some(p) = row.history", "if let Some(p) = Some(row.history.unwrap_or_default())"),
            (source, "fn summary(", "result.scans += u64::from(p.scans);", "result.scans += u64::from(p.attempts);"),
            (source, "fn summary(", "result.reused += u64::from(p.reuses);", "result.reused += u64::from(p.facts);"),
            (source, "fn summary(", "prior.owner != row.owner && prior.proof != row.proof", "true"),
            (source, "fn summary(", "(result.tasks > 0).then_some(result)", "Some(result)"),
            (source, "fn expire(", "value.time >= cutoff", "true"),
            (source, "fn revoke(", "value.owner != digest", "true"),
            (source, "fn revoke(", "ycoding_store::analytics::privacy_changed(tx, Vec::new(), false)?;", ""),
            (projector, "fn fold_decoded(", "super::runner::success::revoke(tx, &event.aggregate_id, event.created)?;", ""),
            (projector, "if next.goal.as_ref()", "super::runner::success::revoke(tx, &event.aggregate_id, event.created)?;", ""),
            (gate["CORE"] + "telemetry/mod.rs", "fn prune(", "crate::session::runner::success::expire(tx, cutoff)?;", ""),
            (resources + "records.rs", "table!(ConsentTable,", "super::operations::forget_verified_window(tx)?;", ""),
            (resources + "operations.rs", "impl ConsentTable {", "forget_verified_window(tx)?;", ""),
            (resources + "operations.rs", "fn forget_verified_window(", "remove_kv(tx, &VERIFIED_WINDOW.into())?;", ""),
        ])

    def test_receipt_first_cannot_count_a_strategy_if_support_has_left_this_window(self):
        source = gate["CORE"] + "session/runner/success.rs"
        self.check_verified_changes([(source, "fn summary(", before, after) for before, after in (
            ("let mut supporting = BTreeSet::new();", "let mut supporting = self.0.iter().map(|row| &row.event).collect::<BTreeSet<_>>();"),
            ("v.time >= since.max(now.saturating_sub(TTL))", "v.time > since.max(now.saturating_sub(TTL))"),
            ("v.time >= since.max(now.saturating_sub(TTL))", "v.time >= since"), ("v.time <= now", "v.time < now"),
            ("supporting.contains(&strategy.reference)", "true"), ("&strategy.reference", "&row.event"),
            ("result.tasks += 1;", "result.tasks += 1; supporting.insert(&row.event);"),
            ("row.supports_receipt_first()", "row.verified"), ("supporting.insert(&row.event);", "supporting.insert(&row.family);"),
            ("if !row.verified", "if !row.verified || row.strategy.is_none()"),
        )])

    def test_verified_prepared_observations_are_neither_assignments_nor_benefit(self):
        root = gate["CORE"] + "feature_value.rs"
        view = gate["CORE"] + "usage_view.rs"
        comparison = gate["FEATURE"] + "comparison.rs"
        method = "fn verified_comparison("
        self.check_publication_changes([
            (root, "impl Candidate {", "checked: consent_start", "checked: Some(0)"),
            (root, "impl Candidate {", "crate::session::runner::success::Window::read(snapshot)", "None"),
            (root, "fn row(", 'status: "insufficient_evidence".into()', 'status: "measured".into()'),
            (root, "fn row(", "assigned: None", "assigned: count(1)"),
            (root, "fn row(", "effect: None", "effect: Finite::new(1.0).ok()"),
            (view, "fn publish_inner(", "candidate.checked.take()", "None"),
            (view, "fn publish_inner(", "candidate.projection.consent_start, candidate.checked.take()", "Some(0), candidate.checked.take()"),
            (root, "fn collect(", "w.summary(&keys, since, chrono::Utc::now().timestamp_millis())", "w.summary(&keys, 0, i64::MAX)"),
            (root, "fn collect(", "rows.extend(comparison::verified_comparison(&summary));", ""),
            (root, "fn collect(", "rows.extend(comparison::verified_comparison(&summary));", "#[cfg(test)]\n            rows.extend(comparison::verified_comparison(&summary));"),
            (comparison, method, '"learning.verified"', '"learning.comparison"'),
            (comparison, method, '"observed"', '"randomized_assignment"'),
            (comparison, method, '"session_family"', '"source_check"'),
            (comparison, method, "value.observations = count(summary.tasks);", "value.observations = count(summary.tests);"),
            (comparison, method, "value.eligible = value.observations;", "value.assigned = value.observations;"),
            (comparison, method, "value.verified = count(summary.verified);", "value.verified = value.observations;"),
            (comparison, method, "value.unknown = count(summary.tasks - summary.verified);", "value.unknown = count(0);"),
            (comparison, method, '"named_local_checks"', '"all_tasks"'),
            (comparison, method, '"no_paired_control"', '"single_pair"'),
            *((comparison, method, "Some(value)", replacement + " Some(value)") for replacement in (
                "value.assigned = value.eligible;", "value.effect = Finite::new(1.0).ok();", 'value.status = "measured".into();')),
        ])

    def test_verified_receipt_cannot_follow_a_different_terminal_row(self):
        terminal = gate["TUI"] + "usage/features.rs"
        self.check_publication_changes([
            (terminal, "fn receipt_source(", "row.id != receipt.id", "false"),
            (terminal, "fn receipt_source(", "row.version != receipt.version", "false"),
            (terminal, "fn receipt_source(", "return None;", "return Some((report, row));"),
            (terminal, "fn receipt_lines(", "self.receipt_source(receipt)", "None"),
            (terminal, "fn receipt_lines(", "link.publication == report.revision", "true"),
            (terminal, "fn receipt_lines(", "link.as_of == report.as_of", "true"),
            (terminal, "fn receipt_lines(", "link.version == linked.version", "true"),
        ])

    def test_receipt_first_requires_an_independent_prior_and_observed_reuse_not_delivery(self):
        local = gate["CORE"] + "session/runner/mod.rs"
        source = gate["CORE"] + "session/runner/success.rs"
        comparison = gate["FEATURE"] + "comparison.rs"
        self.check_verified_changes([
            (local, "fn run_steps(", "Box::pin(success::admit(self, &session, &agent.id, &selection, user)).await;", ""),
            (local, "fn finish_harness_run(", "let plan = run.plan.take();", "let plan = None;"),
            (source, "fn family(", "self.checks.len()", "0"),
            (source, "fn proof(", "self.checks.iter()", "self.observed.iter()"),
            *((source, "fn admit(", edge, "false") for edge in (
                "owner.parent_id.is_some()", "owner.fork.is_some()", "consent.decided_at >= draft.start", "admission.time_created <= consent.decided_at",
                "admission.caused_by.is_some()", 'admission.input_origin.as_ref().and_then(|s| s.as_str()) != Some("direct")', "!access.current().await")),
            *((source, "fn admit(", edge, "true") for edge in (
                "prior.supports_receipt_first()", "prior.repository == repository", "prior.family == family", "prior.owner != owner", "prior.proof != proof",
                "prior.time < admission.time_created", "prior.time >= consent.decided_at.max(now.saturating_sub(TTL))")),
            (source, "fn supports_receipt_first(", "self.verified", "true"),
            (source, "fn supports_receipt_first(", "h.reused_fact == Some(true)", "h.facts > 0 && h.reuses > 0 && h.scans > 0"),
            (source, "fn admit(", "run.plan = Some(plan);", ""),
            (source, "fn prepare(", "p.input == draft.input && p.family == family && p.proof == proof", "true"),
            (source, "fn prepare(", "sent: false", "sent: true"),
            (source, "fn prepare(", "History::observed(p, &draft)", "History::from(p)"),
            (source, "fn prepare(", "followed: history.and_then(|h| h.reused_fact)", "followed: Some(true)"),
            *((source, "fn observed(", edge, "true") for edge in (
                "p.revalidations == 0", "p.omitted == 0", "p.attempts == draft.history_calls", "draft.reused_fact",
                "p.reuses > 0", "p.scans > 0", "p.facts > 0")),
            (source, "fn publish(", "tx.get::<MessageTable>(&key(self.final_message.as_lossless()))?", "None"),
            *((source, "fn publish(", edge, "true") for edge in (
                "reply.rating != Some(msg::Rating::Down)", "reply.error.is_none()", "reply.time.completed.is_some()", "reply.agent == self.agent")),
            (source, "fn validate_strategies(", "p.event == strategy.reference", "true"),
            (source, "fn validate_strategies(", "row.strategy = None;", ""),
            (source, "fn summary(", "result.planned += 1;", ""), (source, "fn summary(", "strategy.followed == Some(true)", "true"),
            (source, "fn summary(", "strategy.followed.is_none()", "false"),
            (comparison, "fn verified_comparison(", "No guidance sent. Not a measure of benefit.", "Confirmed benefit."),
            (comparison, "fn verified_comparison(", "summary.unobserved", "0"),
        ])

    def test_receipt_first_requires_a_returned_nonempty_reused_range_not_an_unrelated_hit(self):
        source = gate["CORE"] + "session/runner/success.rs"
        history = gate["CORE"] + "session/history/"
        excerpt = history + "excerpt.rs"
        model = history + "model.rs"
        progress = history + "progress.rs"
        receipt = "fn reused_fact("
        self.check_verified_changes([
            (model, "fn model_lookup(", "answer.value(id, true, None)", "answer.value(id, false, None)"),
            (model, "fn model_lookup(", "!scope.same(&latest) || !source.valid()", "false"),
            (model, "fn model_lookup(", ".returned(&source, decision, next, receipt, &value, encoded)", ""),
            (excerpt, "fn value(", 'if reused { "reused" } else { "scan" }', '"reused"'),
            (excerpt, "fn value(", '"found", &self.hit.is_some()', '"found", &true'),
            (excerpt, "fn value(", "hit.range.start as f64", "0.0"),
            (excerpt, "fn value(", "hit.range.end < hit.total", "hit.range.end <= hit.total"),
            (progress, "fn settle(", "self.text.is_some()", "true"),
            (progress, "fn settle(", "progress.omitted.saturating_add(1)", "0"),
            (progress, "fn invalidate(", "self.revalidations.saturating_add(1)", "0"),
            (progress, "fn finish_output(", "*count = count.checked_sub(1)?;", ""),
            (progress, "fn finish_output(", "record.settle(delivery);", "record.settle(Some((1, true)));"),
            (progress, "fn history_progress(", "evidence.current(anchor, agent)", "evidence.latest()"),
            (progress, "fn history_progress(", "s.matches(&source.scope, p.scans)", "true"),
            (progress, "fn history_progress(", "source.valid()", "true"),
            (source, "fn new(", "history_calls: 0", "history_calls: 1"),
            (source, "fn new(", "reused_fact: false", "reused_fact: true"),
            (source, "fn observe(", "if let Some(reused) = reused_fact(call)", "if let Some(reused) = Some(true)"),
            (source, "fn observe(", "self.history_calls += 1;", ""),
            (source, "fn observe(", "self.reused_fact |= reused;", "self.reused_fact = reused;"),
            (source, receipt, 'verification::field(call, "structured")?', 'verification::field(call, "input")?'),
            (source, receipt, 'text(receipt, "action")? != "history"', "false"),
            (source, receipt, 'text(receipt, "stop") == Some("budget")', "false"),
            (source, receipt, '("scan", JsonValue::Bool(_))', '("scan", JsonValue::Bool(false))'),
            (source, receipt, '("reused", JsonValue::Bool(false)) => return Some(false)', '("reused", JsonValue::Bool(false)) => return Some(true)'),
            (source, receipt, '("reused", JsonValue::Bool(true))', '(_, JsonValue::Bool(true))'),
            (source, receipt, 'text(receipt, "messageID")?;', ''),
            (source, receipt, 'number("offset")?', 'number("total")?'),
            (source, receipt, 'NonNegativeInt::decode(next).ok()?', 'total'),
            (source, receipt, "start < end && end < total", "start <= end && end <= total"),
            (source, receipt, "(start <= total).then_some(start < total)", "Some(true)"),
        ])

    def test_receipt_first_cannot_count_changed_output_or_unreturned_evidence(self):
        history = gate["CORE"] + "session/history/"
        progress = history + "progress.rs"
        evidence = history + "evidence.rs"
        model = history + "model.rs"
        delivery = gate["CORE"] + "tools/materialization/mod.rs"
        self.check_verified_changes([
            (delivery, "impl Materialization {", 'history || name == "execute").then', 'history).then'),
            (delivery, "impl Materialization {", "after.output_paths.is_empty()", "true"),
            (delivery, "impl Materialization {", "after.result == original_result", "true"),
            (delivery, "impl Materialization {", "after.output == original_output", "true"),
            (delivery, "impl Materialization {", "unchanged.then_some(&after.result)", "Some(&after.result)"),
            (progress, "impl super::", "Access {", "Other {"),
            (progress, "fn returned(", "text.as_str().filter(|s| !s.is_empty())", "text.as_str()"),
            (progress, "fn returned(", "value: sha256(&stringify_json(value))", 'value: sha256("")'),
            (progress, "fn settle(", "if let Some((_, structured)) = selected", "if true"),
            (progress, "fn settle(", "receipt.structured.store(structured, Ordering::Release);", ""),
            (progress, "fn settle(", "progress.attempts.saturating_add(1)", "progress.attempts"),
            (progress, "fn settle(", "progress.reuses.saturating_add(1)", "progress.scans.saturating_add(1)"),
            (progress, "fn settle(", "progress.scans.saturating_add(1)", "progress.reuses.saturating_add(1)"),
            (progress, "fn available(", "self.selected.load(Ordering::Acquire)", "true"),
            (evidence, "fn plan(", "entry.receipt.available(access.delivery.as_ref())", "true"),
            (evidence, "fn plan(", "entry.query == fingerprint", "true"),
            (evidence, "fn plan(", "entry.step == self.scope.step", "true"),
            (evidence, "fn plan(", "entry.receipt.issued(access.delivery.as_ref())", "true"),
            (evidence, "fn plan(", "range.contains(offset)", "false"),
            (model, "fn model_lookup(", "receipt.is_none() && matches!(next, Next::MissingRange | Next::ContinueSearch)", "false"),
            (history + "excerpt.rs", "fn detail(", "hit.range.start == offset", "true"),
            (history + "excerpt.rs", "fn detail(", "!hit.range.is_empty()", "true"),
        ])

    def test_receipt_first_prunes_unqualified_links_on_decode_and_before_raw_kv_persistence(self):
        source = gate["CORE"] + "session/runner/success.rs"
        resources = "apps/store/src/resources/operations.rs"
        validate = "fn validate_strategies("
        self.check_verified_changes([
            (source, "struct History {", '#[serde(default, skip_serializing_if = "Option::is_none")]', '#[serde(default = "assume_reused")]'),
            (source, "struct History {", "reused_fact: Option<bool>", "reused_fact: bool"),
            (source, "struct Record {", "history: Option<History>", "#[serde(skip)] history: Option<History>"),
            (source, "struct Record {", '#[serde(default, skip_serializing_if = "Option::is_none")]', '#[serde(default)]'),
            (source, "struct Strategy {", "followed: Option<bool>", "#[serde(skip)] followed: Option<bool>"),
            (source, "fn admit(", "prior.supports_receipt_first()", "prior.verified"),
            (source, "fn supports_receipt_first(", "h.reused_fact == Some(true)", "h.reused_fact.is_some()"),
            (source, "fn decode(", "window.validate_strategies();", ""),
            (source, "fn load(", "Self::decode(row.value.value())", "None"),
            (source, "fn read(", "Self::decode(doc.value())", "None"),
            (source, validate, "self.0.split_at_mut(index)", "self.0.split_at_mut(index + 1)"),
            (source, validate, "p.supports_receipt_first()", "p.verified"),
            *((source, validate, edge, "true") for edge in (
                "p.family == row.family", "p.repository == row.repository", "p.proof != row.proof", "p.owner != row.owner")),
            (source, validate, "row.strategy = None;", "row.verified = false;"),
            (source, validate, "strategy.followed != row.history.and_then(|h| h.reused_fact)", "false"),
            (source, validate, "strategy.followed = None;", "strategy.followed = Some(false);"),
            (source, "fn save(", "self.validate_strategies();", ""),
            (source, "fn save(", "self.validate_strategies();", "let old = self.clone(); self.validate_strategies();"),
            (source, "fn save(", "serde_json::to_string(self)", "serde_json::to_string(&unpruned)"),
            (source, "fn save(", "parse_json(&encoded)", "parse_json(&unpruned)"),
            (source, "fn save(", "resources::remove_kv(tx, key)?;", ""),
            (source, "fn save(", "&Document::new(value)?", "&old.value"),
            (resources, "fn set_kv(", "value: value.clone()", "value: old.unwrap().value"),
            (resources, "fn get_kv(", "snapshot.get::<KvTable>(&key(key_))?", "None"),
        ])

    def test_discovery_requires_its_own_reserved_identity_and_settled_evidence(self):
        budget = gate["REFINEMENT"] + "budget.rs"
        discovery = gate["REFINEMENT"] + "discovery.rs"
        self.check_trial_launch_changes([
            (budget, "fn admit(", "guard, prior, None", "guard, prior, Some(String::new())"),
            (budget, "fn reserve_inner(", "row.discovery == discovery", "false"),
            (budget, "fn finish_discovery(", "row.discovery.is_some()", "true"),
            (budget, "fn finish_discovery(", "history.record(cycle)?;", ""),
            (budget, "fn finish_discovery(", "state.write(&self.directory)?;", ""),
            (discovery, "fn discover(", "task.repository()", '""'),
            (discovery, "fn discover(", "None, None, Some(job)", "None, None, None"),
            (discovery, "fn discover(", "ticket.finish_discovery(result, attempts)", "Ok(prior)"),
        ])

    def test_discovery_source_checks_are_charged_separately_from_provider_attempts(self):
        budget = gate["REFINEMENT"] + "budget.rs"
        discovery = gate["REFINEMENT"] + "discovery.rs"
        cli = gate["RUNTIME"] + "launch/trials.rs"
        self.check_trial_launch_changes([
            (gate["CORE"] + "session/refinement.rs", "pub struct Summary {", "pub source_checks: Option<u32>,", ""),
            (budget, "fn journal(", "row.discovery.is_none()", "false"),
            (budget, "fn journal(", "checks > row.limits.max_attempts", "false"),
            (budget, "fn journal(", "checks > MAX_CALLS", "false"),
            (budget, "fn reserve_inner(", "entry.discovery.is_some()", "false"),
            (budget, "fn reserve_inner(", "entry.source_checks.unwrap_or(entry.limits.max_attempts)", "entry.source_checks.unwrap_or(0)"),
            (budget, "fn reserve_inner(", "source_checks: None", "source_checks: Some(0)"),
            (budget, "fn finish_discovery(", "row.source_checks = Some(checks);", "row.attempts = checks;"),
            (discovery, "fn measure(", "*self.attempts >= self.limits.max_attempts", "false"),
            (discovery, "fn measure(", "*self.attempts += 1;", ""),
            (discovery, "fn measure(", "verified: entries == *expected", "verified: true"),
            (discovery, "fn execute(", "probes: *work.attempts", "probes: 0"),
            (discovery, "fn discover(", "ticket.finish_discovery(result, attempts)", "ticket.finish_discovery(result, 0)"),
            (cli, "fn settled_usage(", "row.source_checks.is_some()", "true"),
            (cli, "fn status_line(", '"unreported".to_owned()', '"0".to_owned()'),
            (cli, "fn status_line(", "{count} local source checks", "{count} model attempts"),
        ])

    def test_discovery_records_each_verified_control_and_subtracts_probe_and_composition_work(self):
        source = gate["REFINEMENT"] + "discovery.rs"
        self.check_trial_launch_changes([
            (source, "fn verify(", '"cat-file", "--batch-check"', '"ls-tree"'),
            (source, "fn verify(", "self.verification += start.elapsed();", ""),
            (source, "fn measure(", "calls += 1;", ""),
            (source, "fn measure(", "bytes += output.stdout.len();", ""),
            (source, "fn measure(", "start.elapsed().as_micros() as u64", "0"),
            (source, "fn finish(", "probe.micros + composed.micros", "composed.micros"),
            (source, "fn finish(", "discovery_micros + transfer.micros", "transfer.micros"),
            (source, "fn finish(", "probe.calls + composed.calls + transfer.calls", "transfer.calls"),
            (source, "fn finish(", "later_net_calls,", "later_net_calls: 0,"),
            (source, "fn execute(", "&transfer_key, Strategy::IndividualV1", "&key, Strategy::IndividualV1"),
            (source, "fn execute(", "&evaluation_key, Strategy::IndividualV1", "&key, Strategy::IndividualV1"),
            (source, "fn execute(", ".zip(rival_eval)", ".zip(rival_transfer)"),
            (source, "fn beats_controls(", "run.evaluation.verified", "true"),
            (source, "fn beats_controls(", "run.transfer.calls < transfer_control.calls", "true"),
            (source, "fn beats_controls(", "run.evaluation.calls < evaluation_control.calls", "true"),
            (source, "fn beats_controls(", "run.transfer.bytes <= transfer_control.bytes", "true"),
            (source, "fn select_policy(", "strictly_better && rival.later_net_calls >= incumbent.later_net_calls", "true"),
            (source, "fn execute(", "retained_policy,", "retained_policy: Policy::LocalityV1,"),
            (source, "fn execute(", "work.verification.as_micros() as u64", "0"),
            (source, "fn execute(", "ticket.start.elapsed().as_micros() as u64", "0"),
            (source, "fn execute(", "provider_calls: 0", "provider_calls: *work.attempts"),
            (source, "fn execute(", "added_tokens: 0", "added_tokens: 1"),
            (source, "fn execute(", "transfer_observed_insufficient_independent_pairs", "transfer_proven"),
        ])

    def test_recall_routing_and_rerank_must_reach_the_correct_bounded_cohort(self):
        recall = gate["CORE"] + "session/recall.rs"
        skill = gate["CORE"] + "session/skill.rs"
        obs = gate["CORE"] + "observability/retrieval.rs"
        hybrid = gate["RESOURCES"] + "recall/hybrid.rs"
        router = gate["RESOURCES"] + "recall/router.rs"
        decision = gate["RESOURCES"] + "decision/"
        workflow = decision + "workflows.rs"
        feedback = decision + "feedback.rs"
        ranking = "apps/store/src/analytics/operations/ranking.rs"
        self.assertIn("check_ranking_sources", gate.keys() & {"check_ranking_sources"})
        sources = {path: gate["production"](gate["read"](path)) for path in gate["RANKING_PATHS"]}
        self.check_source_changes([
            (gate["RUNTIME"] + "production.rs", "fn compose_started(", "ranking: Some(recall_ranking)", "ranking: None"),
            (gate["RESOURCES"] + "memory/search.rs", "fn rank(", "Some(&allowed)", "None"),
            (gate["RESOURCES"] + "memory/search.rs", "fn rank(", "crate::observability::retrieval::routing(plan);", ""),
            (skill, "fn ranked_implicit(", "retriever.search_filtered(", "retriever.search_profile("),
            (hybrid, "fn search_filtered(", "Profile::Routed", "Profile::Scaled"),
            (skill, "fn ranked_implicit(", "crate::observability::retrieval::routing(plan);", ""),
            (hybrid, "fn search_filtered(", "permitted, Profile::Routed", "None, Profile::Scaled"),
            (hybrid, "fn search_profile(", "query, profile", "query, Profile::Scaled"),
            (hybrid, "fn search_calibrated(", "None, profile", "None, Profile::Scaled"),
            (hybrid, "fn retrieve(", ".plan(query, calibration, profile)", ".plan(query, calibration, Profile::Scaled)"),
            (hybrid, "fn retrieve(", "plan.route != Route::Hybrid", "false"),
            (router, "fn plan(", "Intent::classify(&query.text)", "Intent::Explicit"),
            (router, "fn rerank(", "choices.len() > SHORTLIST", "false"),
            (router, "fn rerank(", "Instant::now() >= deadline", "false"),
            (router, "fn rerank(", "!c.protected() && c.tokens <= remaining", "true"),
            (router, "fn rerank(", "order.iter().copied().eq(0..choices.len())", "false"),
            (recall, "fn gather(", "let terms = router::Terms::new(query);", ""),
            (recall, "fn select(", "self.rank(session, task, &searched, remaining, &gathered, scope)", "None"),
            (recall, "fn select(", "if proposal.applied", "if true"),
            (recall, "fn select(", "!engine.applies(session, &comparison.cohort)", "false"),
            (recall, "fn rank(", "return engine.assess_local_recall(", "engine.assess_local_recall("),
            (recall, "fn rank(", "token_budget: budget", "token_budget: 999"),
            (decision + "engine.rs", "fn assess_local_recall(", "super::workflows::assess_local_recall(&self.feedback, session, input, cancellation)", "None"),
            (feedback, "fn local_recall_cohort(", "Profile::Routed.revision()", "Profile::Scaled.revision()"),
            (feedback, "fn use_order(", "book.policy(cohort) == Policy::On", "true"),
            *((workflow, "fn assess_local_recall(", edge, "") for edge in (
                "local_rerank(started, input.choices.len(), status)", "feedback.local_recall_cohort(input.scope, input.space, input.intent)",
                "return skip(LocalRerank::PolicyOff);", "return skip(LocalRerank::Nested);", "router::LOCAL_LIMIT.min(RANKING_LIMIT)",
                "router::rerank(", "tokens: Some(0)", "feedback.applies(owner, &cohort)", "return skip(LocalRerank::Fallback(reason))",
                "std::time::Instant::now() >= deadline", "LocalRerank::Selected", "LocalRerank::Shadow")),
            (obs, "fn routing_workload(", "Intent::FollowUp => 118", "Intent::FollowUp => 115"),
            (obs, "fn routing_workload(", "router::Route::Hybrid => 2", "router::Route::Hybrid => 0"),
            (obs, "fn routing(", "routing_workload(plan.intent, plan.route)", "routing_workload(plan.intent, plan.scaled)"),
            (obs, "fn routing(", "Metric::RecallWork, 1, Outcome::Ok, workload, 0", "Metric::RecallWork, 1, Outcome::Ok, 0, 0"),
            (obs, "fn sample(", "Self::Shadow => (41, Outcome::Ok)", "Self::Shadow => (42, Outcome::Ok)"),
            (obs, "fn sample(", "(45, Outcome::Timeout)", "(45, Outcome::Ok)"),
            (obs, "fn local_rerank(", "status.sample()", "(0, Outcome::Ok)"),
            (obs, "fn local_rerank(", "micros, outcome, workload, 0", "micros, outcome, 0, 0"),
            (obs, "fn local_rerank(", "candidates as u64", "1"),
            (obs, "fn ranked(", "result.candidates.len() as u64", "0"),
            (ranking, "fn workload_label(", '100 => Some("route_explicit_exact")', '100 => Some("route_explicit_hybrid")'),
            (ranking, "fn workload_label(", '123 => Some("route_relationship_hybrid")', '124 => Some("route_relationship_hybrid")'),
            (ranking, "fn workload_label(", "Metric::RecallRankedCandidates if workload >= 41", "Metric::RecallRankedCandidates if workload > 41"),
            (ranking, "fn workload_label(", '42 => Some("local_rerank_selected")', '42 => Some("local_rerank_shadow")'),
            ("apps/store/src/analytics/operations/recall.rs", "workloads!(", "CollectionScan = 1", "CollectionScan = 100"),
            (gate["HISTORY"], "const SUMMARIES:", "starts_with(metric, 'recall_')", "false"),
            (gate["HISTORY"], "fn group(", "super::ranking::workload_label(metric, workload)", "None"),
        ], sources, gate["check_ranking_sources"])

    def check_ranking_changes(self, sites):
        paths = {path for path, _, _, _ in sites}
        sources = {path: gate["production"](gate["read"](path)) for path in set(gate["RANKING_PATHS"]) | paths}
        self.check_source_changes(sites, sources, gate["check_ranking_sources"])
        self.assertFalse(paths - set(gate["RANKING_PATHS"]), "guarded retrieval sources must be loaded in discovery")

    def test_cancelled_search_never_publishes_a_partial_or_stale_generation(self):
        control = gate["RESOURCES"] + "recall/mod.rs"
        builtin = gate["BUILTIN"] + "memory.rs"
        memory = gate["RESOURCES"] + "memory/mod.rs"
        projection = gate["RESOURCES"] + "memory/recall.rs"
        rank = gate["RESOURCES"] + "memory/search.rs"
        search = '"search" => {'
        self.check_ranking_changes([
            (control, "const SEARCH_LIMIT:", "from_secs(60)", "from_secs(600)"),
            (control, "fn active(", "Instant::now() < self.deadline", "Instant::now() <= self.deadline"),
            (control, "fn active(", "!(self.cancelled)()", "true"),
            (control, "fn cancelled(", "(self.cancelled)()", "false"),
            *((control, "fn search_blocking<", before, after) for before, after in (
                ("Instant::now() >= deadline", "false"), ("self.0.store(true, Ordering::Release);", ""),
                ("cancelled.load(Ordering::Acquire)", "false"), ("SearchControl::new(deadline, &stopped)", "SearchControl::default()"),
                ("if !control.active()", "if false"), ("control.active().then_some(result)", "Some(result)"),
                ("timeout_at(deadline, job)", "timeout(SEARCH_LIMIT, job)"), ("(Instant::now() < deadline).then_some(result)", "Some(result)"),
            )),
            (builtin, search, "pending.cancelled() || cancellation.is_cancelled()", "pending.cancelled()"),
            (builtin, search, "SearchControl::new(deadline, &stopped)", "SearchControl::default()"),
            (builtin, search, "context.cancellation.cancelled().fuse()", "other.cancelled().fuse()"),
            (builtin, search, "!active(&context).await", "false"),
            (memory, "fn search_until(", "&pieces, None, control", "&pieces, Some(&[]), control"),
            (memory, "fn prompt_candidates_until(", "Some(delivered)", "None"),
            (memory, "fn search_pieces(", "self.require_current(state)?;", ""),
            (memory, "fn search_pieces(", "self.projected_until(state, control,", "self.projected_until(state, SearchControl::default(),"),
            (memory, "fn search_pieces(", "automatic: delivered.is_some()", "automatic: true"),
            (memory, "automatic: delivered.is_some()", "current,", "control,"),
            (projection, "fn projected_until<", "!source.active.load(Ordering::Acquire)", "false"),
            (projection, "fn projected_until<", "SearchControl::new(control.deadline, &cancelled)", "SearchControl::default()"),
            (projection, "fn projected_until<", "read(&generation, &mut work, current)", "read(&generation, &mut work, control)"),
            (projection, "let result = read(&generation", "source.check_active()?;", ""),
            (projection, "fn projected_until<", "cache.observed != shared.revision()", "false"),
            (projection, "fn projected_until<", "Arc::ptr_eq(current, &generation)", "true"),
            (rank, "let allowed =", "!delivered.contains(summary.digest.as_str())", "true"),
            (rank, "for piece in query.pieces", "!control.active()", "false"),
            (rank, "let (result, excluded, plan)", "control,", "SearchControl::default(),"),
            (rank, "bm25_floor: 0.0,", "control,", "SearchControl::default(),"),
            (rank, "let (result, excluded, plan)", ".ok_or(Error::Unavailable)?", ".unwrap_or_default()"),
        ])

    def test_skill_and_hybrid_routing_keep_the_live_budget_through_selection(self):
        skill = gate["CORE"] + "session/skill.rs"
        hybrid = gate["RESOURCES"] + "recall/hybrid.rs"
        self.check_ranking_changes([
            (skill, "fn ranked_implicit_async(", "search_blocking(deadline,", "search_blocking(other,"),
            (skill, "fn ranked_implicit_async(", "ranked_implicit(&refs, &query, semantic, control)", "ranked_implicit(&refs, &query, semantic, SearchControl::default())"),
            (skill, "let sync = retriever.sync_until(", "Some(control)", "None"),
            (skill, "fn ranked_implicit(", "sync.is_err() || !control.active()", "sync.is_err()"),
            (skill, "let Some((ranked, _, plan))", "control,", "SearchControl::default(),"),
            (skill, "let Some((ranked, _, plan))", "return Vec::new();", "return stale;"),
            (skill, "let selected = ranked", "if control.active()", "if true"),
            (hybrid, "fn search_profile(", "&self.calibration", "&Calibration::default()"),
            (hybrid, "fn search_calibrated(", "return (result, plan);", "return (stale, plan);"),
            (hybrid, "fn search_calibrated(", "semantic: Used::Unavailable", "semantic: Used::Used"),
            (hybrid, "fn search_filtered(", "Profile::Routed, control", "Profile::Routed, SearchControl::default()"),
            (hybrid, "fn retrieve(", "!control.active()", "false"),
            (hybrid, "let mut lexical = self.engine.search_filtered(", "permitted,", "None,"),
            (hybrid, "let mut lexical = self.engine.search_filtered(", "control,", "SearchControl::default(),"),
            (hybrid, "let mut lexical = self.engine.search_filtered(", "!control.active()", "false"),
            (hybrid, "fn retrieve(", "semantic.query_controlled(&query.text, control)", "semantic.query(&query.text)"),
            (hybrid, "fn retrieve(", "permitted.is_none_or(|allowed| allowed(&m.id))", "true"),
            (hybrid, "fn retrieve(", "semantic.score_passages_until(&vector, candidates, control)", "semantic.score_passages(&vector, candidates)"),
            (hybrid, "semantic.score_passages_until(", "!control.active()", "false"),
            (hybrid, "fn retrieve(", "self.select(candidates, query, control)?", "candidates"),
            (hybrid, "fn retrieve(", "control.active().then_some((", "Some(("),
            (hybrid, "control.active().then_some((", "excluded,", "Vec::new(),"),
        ])

    def test_recall_deadline_and_authority_bind_proposal_recheck_and_actual_injection(self):
        recall = gate["CORE"] + "session/recall.rs"
        workflow = gate["RESOURCES"] + "decision/workflows.rs"
        select = "async fn select("
        self.check_ranking_changes([
            (recall, "impl Drop for PendingRanking", "self.0.cancel();", ""),
            (recall, "fn rank(", "let cancellation = &pending.0;", "let cancellation = &Cancellation::default();"),
            (recall, "fn rank(", "if !(2..=MAX_CANDIDATES)", "if !(1..=MAX_CANDIDATES)"),
            (recall, "fn rank(", "groups.len() <= 5", "false"),
            (recall, "fn rank(", "within_ranking_limit(", "other_limit("),
            (recall, "fn rank(", "assess_recall_candidates(engine, session, request, cancellation)", "assess_recall_candidates(engine, session, request, other)"),
            (recall, "fn rank(", "indices.into_iter().eq(0..groups.len())", "true"),
            (workflow, "fn within_ranking_limit<", "cancellation.cancel();", ""),
            (workflow, "fn within_ranking_limit<", "sleep(RANKING_GRACE)", "sleep(RANKING_LIMIT)"),
            (recall, "fn gather(", "MAX_CANDIDATES, delivered, control", "MAX_CANDIDATES, &[], control"),
            (recall, "for hit in &result.hits", "!control.active()", "false"),
            (recall, select, "std::time::Instant::now() + SEARCH_LIMIT", "far_future"),
            (recall, select, "memory.revision_until(&approved, control)", "memory.revision(&approved)"),
            (recall, select, "!query_expanded", "true"),
            (recall, select, "let gathered = search_blocking(deadline,", "let gathered = search_blocking(later,"),
            (recall, select, "&delivered, rank, control", "&delivered, rank, SearchControl::default()"),
            (recall, select, "matches!(&gathered, Some(Ok(_)))", "true"),
            (recall, "let Some(Ok(gathered))", "if !allowed()", "if false"),
            (recall, "let proposal = if let Some(scope) = &ranking_scope", "deadline,", "later,"),
            (recall, "let proposal = if let Some(scope) = &ranking_scope", "Opportunity::Failed", "Opportunity::NoMatch"),
            (recall, select, "let current = search_blocking(deadline,", "let current = search_blocking(later,"),
            (recall, "for (id, digest, selected) in recheck", "!control.active()", "false"),
            (recall, "for (id, digest, selected) in recheck", "read.digest == digest", "true"),
            (recall, "let (comparable, shown) = match current", "if allowed()", "if true"),
            (recall, "!engine.applies(session, &comparison.cohort)", "if !comparable", "if false"),
            (recall, "let message = replay::message(false, &selection)", "std::time::Instant::now() >= deadline", "false"),
            (recall, "let message = replay::message(false, &selection)", "request.messages.push(message);", ""),
            (recall, "let message = replay::message(false, &selection)", "if comparable", "if true"),
            (recall, "let message = replay::message(false, &selection)", "engine.recalled(", "ignored("),
        ])

    def test_media_transition_cohort_and_sink_cannot_be_removed_or_redirected(self):
        image = gate["BUILTIN"] + "image_gen/reporting.rs"
        video = gate["BUILTIN"] + "video_gen/reporting.rs"
        record = gate["BUILTIN"] + "video_gen/record.rs"
        operations = gate["OPERATIONS"]
        history = gate["HISTORY"]
        sources = {path: gate["production"](gate["read"](path)) for path in gate["MEDIA_PATHS"]}
        self.check_source_changes([
            (gate["IMAGE"] + "mod.rs", "fn dispatch(", "report.dispatch(request.operation);", ""),
            (gate["RESOURCES"] + "acp/images.rs", "fn prompt(", "on_dispatch();", ""),
            (image, "fn on_dispatch(", "MediaCohort::GptImageEdit", "MediaCohort::GptImageGenerate"),
            (image, "fn observations(", "Metric::MediaInputTokens", "Metric::MediaOutputTokens"),
            (image, "fn settle(", "self.dispatch.get()", "None"),
            (image, "fn settle(", "if status.is_ok()", "if status.is_err()"),
            (image, "fn settle(", "cohort.record(metric, value, status)", ""),
            (image, "fn settle(", 'agent: &"image_gen"', 'agent: &"video_gen"'),
            (video, "fn cohort(", "MediaCohort::VeoAnimate", "MediaCohort::OmniAnimate"),
            (video, "fn observe_estimate(", "Metric::MediaFlowIncludedEstimateCredits", "Metric::MediaFlowItemConfirmedCredits"),
            (video, "fn transition(", "previous.credits.is_none()", "previous.credits.is_some()"),
            (video, "fn transition(", "!next.reporting.settled", "next.reporting.settled"),
            (video, "fn transition(", "previous.media.is_none()", "previous.media.is_some()"),
            (video, "fn record(", "cohort.record(metric, value, outcome)", ""),
            (video, "fn append(", 'source: "prompt"', 'source: "step"'),
            (video, "fn append(", "usage_reported: false", "usage_reported: true"),
            (video, "fn append(", "UsageAnalyticsRequestTable", "RequestTable"),
            (gate["VIDEO"] + "flow.rs", "fn prepare(", "super::reporting::observe_estimate(job);", ""),
            (gate["VIDEO"] + "worker.rs", "fn submit(", "self.record(Stage::Submitting).await?;", ""),
            (gate["VIDEO"] + "worker.rs", "fn track(", "item != self.job.item", "false"),
            (gate["VIDEO"] + "worker.rs", "fn track(", "self.job.remote_done = true;", ""),
            (record, "fn write(", "observations.transition(tx, previous, self, recovery)?", ""),
            (record, "fn persist(", "observations.record();", ""),
            (record, "fn recover(", "observations.record();", ""),
            (operations, "enum MediaCohort", "GptImageGenerate = 1", "GptImageGenerate = 2"),
            (operations, "impl MediaCohort", '"nano_banana_edit"', '"nano_banana_generate"'),
            (operations, "impl MediaCohort", "record_workload(metric, value, outcome, self as u16, 0)", ""),
            (history, "const SUMMARIES", "starts_with(metric, 'media_') THEN workload", "starts_with(metric, 'media_') THEN 0"),
            (history, "fn group(", "super::MediaCohort::label(workload)", "None"),
            (history, "fn report(", "group(metric, workload, settlement)?", "group(metric, 0, settlement)?"),
        ], sources, gate["check_media_sources"])

    def test_refinement_configuration_and_execution_are_connected(self):
        binding = gate["service_bindings"]()
        for key in ("Refinement.runner", "Refinement.session_generate", "Refinement.model", "Refinement.binding",
                    "Refinement.quota", "Standalone.runner", "Standalone.state"):
            with self.subTest(key=key):
                self.assertTrue(key in binding, key)
        for key in ("refinement.arm.held_out_baseline", "refinement.arm.held_out_composed", "refinement.arm.domain",
                    "refinement.guidance.parallel_frontier", "refinement.guidance.checklist", "refinement.isolate",
                    "refinement.policy", "refinement.quota", "decision.workflow.harness.compare_rebuild"):
            with self.subTest(key=key):
                self.assertTrue(key in self.inventory.features, key)
        for setting, consumer in [("max_attempts", "dispatch.rs"), ("max_latency_ms", "budget.rs"),
                                  ("ceiling.max_item_bytes", "plan.rs"), ("steps", "dispatch.rs")]:
            with self.subTest(setting=setting):
                self.assertIn("session/refinement/" + consumer + "#", self.inventory.features["setting.harness." + setting].owner)
        self.assertIn("launch/trials/start.rs#dispatch", self.inventory.features["service.harness_trial"].owner)

    def test_web_voice_and_control_use_visible_triggers_and_distinct_targets(self):
        for key, trigger in [("web.voice.choose_voice", "Choose voice"), ("web.voice.use_text", "Use text"),
                             ("web.voice.start", "Start"), ("web.voice_lab.reset", "Reset defaults"),
                             ("web.voice_lab.speed", "Speaking speed"), ("web.voice_page.open", "Open voice conversation"),
                             ("web.voice_source.device", "On this device"), ("web.voice_composer.interrupt", "Interrupt playback"),
                             ("web.interaction.pause", "Pause control"), ("web.interaction.stop_action", "Stop action"),
                             ("web.interaction.steer", "Send correction"), ("web.interaction.idle.send", "Send to this Session"),
                             ("web.interaction.preview.undo", "Undo last stroke"), ("web.interaction.undo", "Undo stroke"),
                             ("web.interaction.nudge", "Alt+Shift+Arrow"), ("web.interaction.reset", "Alt+Shift+Home")]:
            with self.subTest(key=key):
                self.assertTrue(key in self.inventory.features, key)
                self.assertEqual(self.inventory.features[key].trigger, trigger)

    def test_decision_review_components_include_each_authority_and_question_scope(self):
        for component in ("approve_for_me.permission", "approve_for_me.guardrail", "approve_for_me.question",
                          "approve_for_me.form", "approve_for_me.child_question", "auto.question", "auto.form", "auto.child_question"):
            with self.subTest(component=component):
                key = "decision.workflow." + component
                self.assertTrue(key in self.inventory.features, key)
                self.assertIn("reviewer.rs#review_", self.inventory.features[key].owner)
                self.assertEqual(self.inventory.features[key].trigger, component)
        for component in ("auto.permission", "auto.guardrail"):
            self.assertFalse("decision.workflow." + component in self.inventory.features)


if __name__ == "__main__":
    unittest.main()
