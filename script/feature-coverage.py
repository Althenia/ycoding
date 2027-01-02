"""Check the local feature catalogue against the product's source registries."""

from __future__ import annotations

import argparse
from collections import Counter, defaultdict
from dataclasses import dataclass
from functools import lru_cache
import json
from pathlib import Path
import re
import sys
import tomllib


ROOT = Path(__file__).resolve().parents[1]
LABELS = "specs/feature-inventory.tsv"
RUNTIME_LABELS = "specs/feature-inventory-runtime.tsv"
RUNTIME_FAMILIES = {"service", "analytics", "learning", "inference", "team", "run", "tool", "goal", "route", "media", "action"}
HEADER = "id\tlabel\tversion\tcoverage\ttrigger"
OPERATIONS = "apps/store/src/analytics/operations.rs"
HISTORY = "apps/store/src/analytics/operations/history.rs"
MONITOR = "apps/runtime/src/monitoring.rs"
SOURCES = "specs/feature-inventory-sources.tsv"
PROFILES = "specs/feature-inventory-contracts.tsv"
METRICS = "specs/feature-inventory-metrics.tsv"
LATENCY = "specs/feature-inventory-latency.tsv"
SERVICES = "specs/feature-inventory-services.tsv"
CLI = "apps/tui/assets/cli-surface.json"
WEB = "apps/web/src/remote/ui/"
PHONE = WEB + "phone/"
DESKTOP = "apps/desktop/src/"
TUI = "apps/tui/src/"
CORE = "apps/core/src/"
RUNTIME = "apps/runtime/src/"
RESOURCES = CORE + "resources/"
BUILTIN = CORE + "tools/builtin/"
IMAGE = BUILTIN + "image_gen/"
VIDEO = BUILTIN + "video_gen/"
MEDIA_PATHS = (IMAGE + "mod.rs", IMAGE + "reporting.rs", RESOURCES + "acp/images.rs", VIDEO + "mod.rs",
               VIDEO + "flow.rs", VIDEO + "worker.rs", VIDEO + "record.rs", VIDEO + "reporting.rs", OPERATIONS, HISTORY)
RETRIEVAL = CORE + "observability/retrieval.rs"
RANKING = "apps/store/src/analytics/operations/ranking.rs"
RECALL_WORK = "apps/store/src/analytics/operations/recall.rs"
RANKING_PATHS = (RESOURCES + "recall/hybrid.rs", RESOURCES + "recall/router.rs", RESOURCES + "memory/search.rs",
                 RESOURCES + "recall/mod.rs", RESOURCES + "memory/mod.rs", RESOURCES + "memory/recall.rs", BUILTIN + "memory.rs",
                 CORE + "session/skill.rs", CORE + "session/recall.rs", RESOURCES + "decision/engine.rs", RESOURCES + "decision/workflows.rs",
                 RESOURCES + "decision/feedback.rs", RUNTIME + "production.rs", RETRIEVAL, RECALL_WORK, RANKING, HISTORY)
RETIREMENT_PATHS = (TUI + "session/retirement.rs", RUNTIME + "session_subagent.rs", RUNTIME + "locations.rs",
                    RUNTIME + "handlers.rs", RUNTIME + "session_ingress.rs", CORE + "session/orchestration/retirement.rs")
INSPECTION = TUI + "session/inspection.rs"
TEAM = TUI + "session/inspection/team.rs"
TEAM_PANEL = TUI + "session/inspection/team/panel.rs"
ROSTER = TUI + "team.rs"
TASK_CONTROL = TUI + "session/task_control.rs"
TEAM_PATHS = (
    INSPECTION, TEAM, TEAM_PANEL, ROSTER, TASK_CONTROL, TUI + "session/retirement.rs", TUI + "session/recorded_history.rs",
    TUI + "session.rs", TUI + "session/workbench.rs", TUI + "keymap.rs", TUI + "composer.rs", TUI + "operations.rs",
    TUI + "atelier.rs", TUI + "view.rs", TUI + "rail.rs", TUI + "rail/side.rs",
)
TEAM_BINDINGS = {
    "chat_running": "r,shift+r", "chat_audio": "comma", "chat_input": "shift+i",
    "team_search": "/", "team_active": "left", "team_finished": "right", "team_next": "tab", "team_previous": "shift+tab",
}
TEAM_TARGETS = (
    TUI + "session/destinations.rs", TUI + "session/destinations/preferences.rs", TUI + "session/destinations/presentation.rs",
    TUI + "shell.rs", RUNTIME + "handlers.rs", RUNTIME + "session_subagent.rs", CORE + "session/orchestration/service.rs",
    RUNTIME + "remote_derived/mod.rs", RUNTIME + "remote_derived/session.rs", CORE + "platform/shell/mod.rs",
)
DOTS = RUNTIME + "dots/carrier/executor_rpc/"
MCP = RUNTIME + "connector/mcp/"
REFINEMENT = CORE + "session/refinement/"
FEATURE = CORE + "feature_value/"
LEARNING_POLICY_PATHS = (
    CORE + "session/harness_config.rs", CORE + "session/recall/lessons.rs", CORE + "harness/ledger.rs", CORE + "harness/resources.rs",
    REFINEMENT + "evidence.rs", REFINEMENT + "budget.rs", REFINEMENT + "dispatch.rs", RUNTIME + "launch/trials.rs", RUNTIME + "production.rs",
)
MEDIA_AVAILABILITY_PATHS = (
    "apps/runtime/Cargo.toml", RUNTIME + "production/tools.rs", RUNTIME + "production/standalone.rs", RUNTIME + "production.rs",
    CORE + "tools/context/consumers.rs", CORE + "tools/registry/mod.rs", BUILTIN + "execute.rs", VIDEO + "mod.rs", VIDEO + "record.rs",
)
MEDIA_GATE = "apps/runtime/Cargo.toml#features → " + RUNTIME + "production/tools.rs#compose"
MEDIA_SCOPE = "New calls require subscription-media, enabled in default builds and omitted with --no-default-features; retained evidence remains readable"
MEDIA_TOOLS = {"image_gen", "video_gen"}
MEDIA_TOOL_SCOPE = MEDIA_SCOPE + "; bound Session and policy required for direct calls and nested execute"
TOOL_FIELDS = {
    "operation": ("image_gen", "video_gen", "interaction"),
    "action": ("goal", "lsp", "meeting", "memory", "project", "session_control", "subagent_control", "subagent_report", "worktree"),
}
TOOL_DEFINITIONS = {name: BUILTIN + name + ".rs" for names in TOOL_FIELDS.values() for name in names}
TOOL_DEFINITIONS.update(image_gen=IMAGE + "mod.rs", video_gen=VIDEO + "mod.rs", meeting=CORE + "meeting/tool.rs")
TOOL_SCHEMAS = {name: BUILTIN + name.replace("_control", "-control").replace("_report", "-report") + ".tool.json"
                for name in TOOL_DEFINITIONS if name not in ("worktree", "meeting", "memory")}
TOOL_SCHEMAS["memory"] = BUILTIN + "memory.input-schema.json"
TOOL_RECEIPT_PATHS = (
    *TOOL_DEFINITIONS.values(), *TOOL_SCHEMAS.values(), RUNTIME + "production.rs", RUNTIME + "production/tools.rs", CORE + "tools/context/consumers.rs",
    CORE + "platform/interaction/boundary.rs", BUILTIN + "native.rs", IMAGE + "input.rs", VIDEO + "input.rs",
    BUILTIN + "execute.rs", CORE + "session/runner/mod.rs", CORE + "session/runner/publisher.rs", CORE + "session/projector.rs",
    CORE + "session/message_updater.rs", CORE + "session/tool_invocation.rs", CORE + "usage_view.rs",
    "apps/schema/src/session_message.rs", "apps/schema/src/session_orchestration.rs", "apps/schema/src/tool_invocation.rs",
)
ANALYTICS = "apps/store/src/analytics/"
GENERATED_V5 = "apps/shared/src/protocol/generated/v5/"
CUE_PROTO = "protocol/ycoding/v5/session.proto"
CUE_PROFILE = BUILTIN + "memory/profiles.rs"
CUE_HANDLER = RUNTIME + "handlers/cue_profile.rs"
CUE_DOMAIN = "apps/shared/src/client/generated/domain.ts"
SESSION_TS = GENERATED_V5 + "ycoding/v5/session_pb.ts"
SESSION_WIRE = (CUE_PROTO, GENERATED_V5 + "operations.ts", GENERATED_V5 + "contract.ts", SESSION_TS, CUE_DOMAIN)
SUBAGENT_CONTROL = CORE + "session/orchestration/control.rs"
SUBAGENT_PATHS = (
    *SESSION_WIRE, "apps/shared/src/protocol/public-durable-versions.json", "apps/web/src/remote/coordination.ts",
    TUI + "api.rs", RUNTIME + "connection.rs", RUNTIME + "dispatch.rs", RUNTIME + "handlers.rs", RUNTIME + "session_subagent.rs",
    SUBAGENT_CONTROL, CORE + "session/orchestration/service.rs", CORE + "session/runner/mod.rs", CORE + "session/projector.rs",
    CORE + "session/orchestration/projection.rs", "apps/schema/src/session_event.rs", "apps/schema/src/session_orchestration.rs",
    "apps/schema/src/durable_event_manifest.rs", RUNTIME + "convert.rs", RUNTIME + "log.rs", RUNTIME + "log/payload.rs",
)
SUBAGENT_ACTIONS = {
    "pause": "Running child; pause between Steps without changing the run",
    "resume": "Paused child; continue the same run",
    "steer": "Running child; admit nonblank guidance with a message ID",
    "retry": "Failed or cancelled child; start the next run once",
}
CUE_PROFILE_PATHS = (
    *SESSION_WIRE, TUI + "api.rs", RUNTIME + "connection.rs", RUNTIME + "dispatch.rs", RUNTIME + "wire_trace.rs", CORE + "tools/context/mod.rs",
    RUNTIME + "handlers.rs", CUE_HANDLER, CORE + "tools/context/policy.rs", BUILTIN + "memory.rs", BUILTIN + "memory.input-schema.json",
    CUE_PROFILE, RESOURCES + "recall/semantic.rs", RESOURCES + "recall/semantic/staging.rs", RESOURCES + "recall/vectors.rs",
    RUNTIME + "production.rs", RUNTIME + "production/globals.rs",
)
CUE_ACTIONS = {
    "status": ("Inspect the local embedding profile", "Read the selected scope; distinguish active, staged and fallback state"),
    "model-install": ("Install a pinned embedding profile", "Select a supported profile; installation does not switch the active model"),
    "model-pause": ("Pause local embedding work", "Current profile digest; preserve the pause across restarts"),
    "model-resume": ("Resume local embedding work", "Current profile digest; wake pending reconciliation"),
    "model-retry": ("Retry failed local embedding work", "Current profile digest; scheduling a retry is not a completed index"),
    "model-reindex": ("Stage a new local embedding index", "Current profile digest and eligible documents; verify the new generation at restart"),
    "model-switch": ("Stage a different embedding profile", "Current digest and matched local evidence for both profiles; activation requires restart"),
    "model-rollback": ("Roll back the embedding profile", "Current digest; cancel a staged selection or restore the previous profile at restart"),
}
RECALL_PATHS = (CORE + "session/activation.rs", CORE + "session/recall.rs", "apps/schema/src/durable_event_manifest.rs",
                "apps/schema/src/session_event.rs", "apps/schema/src/recall.rs", RUNTIME + "handlers.rs", RUNTIME + "log.rs",
                RUNTIME + "log/payload.rs", "protocol/ycoding/v5/session.proto", GENERATED_V5 + "contract.ts", GENERATED_V5 + "ycoding/v5/session_pb.ts")
TRIAL_CRASH_TESTS = REFINEMENT + "recovery_tests.rs"
TRIAL_LAUNCH_PATHS = (
    RUNTIME + "production.rs", RUNTIME + "launch/trials/start.rs", RUNTIME + "launch/trials.rs", CORE + "exec/governor.rs",
    CORE + "session/refinement.rs", REFINEMENT + "budget.rs", REFINEMENT + "dispatch.rs", REFINEMENT + "recovery.rs", REFINEMENT + "discovery.rs",
    REFINEMENT + "evidence.rs", CORE + "tools/policy/helper.rs", CORE + "session/provider_request.rs", CORE + "session/lifecycle.rs",
    CORE + "session/runner/ingress.rs", CORE + "session/projector.rs", CORE + "session/message_updater.rs", TRIAL_CRASH_TESTS,
)
FEATURE_PATHS = (
    CORE + "feature_value.rs", FEATURE + "requests.rs", FEATURE + "context.rs", FEATURE + "outcomes.rs",
    FEATURE + "comparison.rs", CORE + "usage_view.rs", CORE + "usage_dashboard.rs", "apps/schema/src/feature_value.rs",
    "apps/schema/src/usage_dashboard.rs", CORE + "harness/ledger.rs", CORE + "session/refinement.rs", REFINEMENT + "budget.rs",
    CORE + "session/usage_read.rs", "apps/ai/src/route.rs", CORE + "session/usage.rs", CORE + "session/runner/mod.rs",
    CORE + "session/runner/harness_hooks.rs", CORE + "session/runner/success.rs", CORE + "session/runner/answer.rs",
    CORE + "session/history/model.rs", CORE + "session/history/evidence.rs", CORE + "session/history/excerpt.rs",
    CORE + "session/history/progress.rs", CORE + "tools/materialization/mod.rs",
    CORE + "session/autonomy/verification.rs", CORE + "session/execution.rs", CORE + "session/completion.rs",
    CORE + "session/read_pipeline.rs", CORE + "telemetry/mod.rs", "apps/store/src/resources/operations.rs",
    CORE + "tools/policy/helper.rs", CORE + "voice_usage.rs", CORE + "session/provider_request.rs", CORE + "session/projector.rs",
    "apps/store/src/resources/records.rs", "apps/store/src/session/codec.rs", "protocol/ycoding/v5/resources.proto",
    GENERATED_V5 + "ycoding/v5/resources_pb.ts", GENERATED_V5 + "contract.ts",
    RUNTIME + "production.rs", RUNTIME + "production/globals.rs", RUNTIME + "production/composition.rs",
    RUNTIME + "tracks.rs", RUNTIME + "connector/transport.rs",
    ANALYTICS + "mod.rs", ANALYTICS + "usage.rs", "apps/store/src/engine.rs", RUNTIME + "usage_dashboard.rs", RUNTIME + "handlers.rs",
    ANALYTICS + "reports.rs", "apps/store/src/usage_cells.rs", "apps/store/src/usage_cells/coverage.rs",
    TUI + "usage.rs", TUI + "usage/features.rs", DESKTOP + "usage.rs", "apps/shared/src/remote/usage-features.ts",
    DESKTOP + "gpui_view/usage_page/features.rs", "apps/web/src/remote/queries.ts", WEB + "usage-model.ts",
    WEB + "usage-feature-model.ts", WEB + "usage-features.tsx", WEB + "usage-feature-receipt.tsx", WEB + "usage.tsx", PHONE + "details/usage.tsx",
)
REQUEST_FEATURES = {
    "step": "run.step", "title": "inference.title", "goal": "goal.synthesis", "prompt": "inference.prompt",
    "decision": "service.decision", "compaction": "service.compaction", "prediction": "service.prediction",
    "harness-probe": "service.harness_probe", "harness-reflect": "service.harness_reflect",
    "harness-propose": "service.harness_propose", "harness-compose": "service.harness_compose",
}
CLIENTS = "TUI,Desktop,Web,mobile"
SOURCE_HEADER = "id\towner\tcontract\tapplicability\tclients\taliases\tevidence\tdiagnostics"
PROFILE_HEADER = "contract\tdenominator\tproducer\toutcome\tcost\tcomparison\tvalidation"
METRIC_HEADER = "metric\tstate\tunit\tproducer\tfeature"
LATENCY_HEADER = "label\tcode\tstate\tfeature"
SERVICE_HEADER = "id\tlabel\ttrigger\towner\tcontract\tapplicability\tclients\tcoverage\tregistration"


@lru_cache(maxsize=128)
def read(path: str) -> str:
    return (ROOT / path).read_text(encoding="utf-8")


def snake(text: str) -> str:
    text = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", text)
    return ".".join(re.sub(r"[^a-z0-9]+", "_", part.lower()).strip("_") for part in text.split("."))


def block(path: str, start: str, end: str = "\n];") -> str:
    _, found, rest = read(path).partition(start)
    body, closed, _ = rest.partition(end)
    if not found or not closed:
        raise ValueError(f"missing registry {path}#{start}")
    return body


def literals(text: str) -> list[str]:
    return re.findall(r'"([^"\n]+)"', text)


def one(pattern: str, text: str) -> str:
    (match,) = re.findall(pattern, text)
    return match


def variants(path: str, name: str) -> list[str]:
    body = block(path, f"enum {name} {{", "\n}")
    return re.findall(r"^    ([A-Z]\w*)\b", body, re.M)


def source_files(folder: str, pattern: str):
    for path in sorted((ROOT / folder).glob(pattern)):
        parts = path.relative_to(ROOT).parts
        if {"tests", "testing", "fixtures", "visual_fixture"}.intersection(parts):
            continue
        if path.is_file() and not re.search(r"(?:^|[_.])(?:tests?|testing|visual_fixture)(?:[_.]|$)", path.name):
            yield path.relative_to(ROOT).as_posix()


def production(text: str) -> str:
    text = re.sub(r'(?ms)^#\[(?:(?:\w+::)?test|cfg\((?:test|feature = "visual-fixture"|any\(test, feature = "visual-fixture"\))\))\]\n'
                  r'(?:#\[[^\n]+\]\n)*[^;{]+?\{.*?^\}', "", text)
    return re.sub(r"(?m)^\s*//.*$|(?s:/\*.*?\*/)", "", text)


@dataclass(frozen=True)
class Feature:
    label: str
    trigger: str
    owner: str
    contract: str
    applicability: str
    clients: str
    aliases: str = "-"
    coverage: str = "uninstrumented"
    version: int = 1
    evidence: str = "-"


class Inventory:
    def __init__(self):
        self.features: dict[str, Feature] = {}
        self.errors: list[str] = []

    def add(self, family, name, label, trigger, owner, contract, applicability, clients,
            aliases=(), coverage="uninstrumented", version=1, selector=None):
        key = f"{family}.{snake(name)}"
        if key in self.features:
            raise ValueError(f"duplicate feature {key}: {self.features[key].trigger} and {trigger}")
        if coverage == "instrumented" and not selector:
            selector = evidence(key, trigger)
        self.features[key] = Feature(label, trigger, owner, contract, applicability, clients,
                                     "; ".join(sorted(set(aliases) - {trigger})) or "-", coverage, version, selector or "-")

    def rows(self):
        for key, value in sorted(self.features.items()):
            yield (key, value.label, str(value.version), value.coverage, value.trigger)

    def sources(self, metric_rows):
        diagnostics = defaultdict(list)
        for metric, state, _, _, feature in metric_rows:
            if state == "live":
                diagnostics[feature].append(metric)
        for key, value in sorted(self.features.items()):
            yield (key, value.owner, value.contract, value.applicability, value.clients, value.aliases, value.evidence,
                   ";".join(diagnostics[key]) or "-")

    def require(self, path, *edges):
        body = "".join(production(read(path)).split())
        for edge in edges:
            if "".join(edge.split()) not in body:
                self.errors.append(f"disconnected source: {path} needs {edge}")


@dataclass(frozen=True)
class Operation:
    number: int
    scope: str
    roles: tuple[str, ...]
    mutation: str
    settlement: str
    streaming: str
    overrides: tuple[str, ...]
    source: str


def evidence(key, trigger):
    dashboard = "usage.dashboard features.rows id=" + key
    if key.startswith("tool."):
        return "session.tool.input.started name=" + trigger + "; match callID to session.tool.called and success/failed; " + dashboard
    if key.startswith("action."):
        tool, _, verb = trigger.partition(" ")
        field = next((name for name, tools in TOOL_FIELDS.items() if tool in tools), None)
        if not field or not verb or "." in verb or " " in verb or key != f"action.{tool}.{snake(verb)}":
            raise ValueError("unresolvable tool action selector: " + key)
        return (f"{dashboard}; subset of {tool} calls with {field}={verb}; retained direct calls and nested settlements, "
                "not downstream use or a separate charge")
    if key.startswith("route."):
        return dashboard + "; retained Session request count for " + trigger + "; included in provider totals"
    if key in {"run.step", "inference.title", "goal.synthesis", "inference.prompt"}:
        source = next(name for name, feature in REQUEST_FEATURES.items() if feature == key)
        scope = "; exclude agent=voice, image_gen, video_gen" if source == "prompt" else ""
        return "provider request source=" + source + scope + "; " + dashboard + "; overlaps provider totals"
    if key in {"media.image_costs", "media.video_costs"}:
        agent = "image_gen" if key == "media.image_costs" else "video_gen"
        return (f"provider request source=prompt, agent={agent}; {dashboard}; reported usage and priced attempts are distinct; "
                "overlaps provider totals; subscription credits are not prices")
    return {
        "media.voice_costs": "provider request source=prompt, agent=voice; " + dashboard + "; overlaps provider totals, not playback evidence",
        "analytics.feature_value": "analytics.feature_value: usage.dashboard features revision, asOf, status and rows",
        "run.admission": dashboard + "; same Session, input and message after admission; pending and unknown separate",
        "team.delegation": dashboard + "; retained child task states, not parent integration",
        "learning.comparison": "ycoding-runtime harness status: offered and withheld families, excluded slots and incomplete follow-up; "
                               + dashboard + "; assigned families since opt-in, not the lifetime CLI totals",
        "learning.discovery": "ycoding-runtime harness learning and harness status: isolated source checks; "
                              + dashboard + "; latest active cycle since opt-in, not task success or general improvement",
        "learning.verified": dashboard + "; named_local_checks, observed first-pass local suites since opt-in, one per root; "
                             "incomplete checks unknown; not assignment or benefit",
        "analytics.monitoring": "monitoring.get historical availability, runtimeGeneration and droppedSamples",
        "analytics.operational": "monitoring.get historical.rows: analytics_queue_depth, analytics_queue_drops, analytics_execution_micros",
        "analytics.telemetry": "telemetry.append accepted count; telemetry.list entries at permitted cursor",
        "runtime.trace": "monitoring.get historical.rows: rpc_read_micros and rpc_write_micros by route and operation",
        "tools.execution": "monitoring.get historical.rows: tool_micros; not attributable to individual tool names",
        "service.compaction": "provider request source=compaction; monitoring.get compaction_micros, compaction_helper_passes",
        "service.decision": "provider request source=decision; session.promptCosts and session.taskCosts helper breakdown",
        "service.harness": "monitoring.get harness_prepare_micros, harness_guidance_bytes; scoped assignment and transport state",
        "service.harness_reflect": "provider request source=harness-reflect; monitoring.get harness_evaluation by workload",
        "service.harness_probe": "provider request source=harness-probe; harness results probes by receipt, arm and verified check",
        "service.harness_trial": "harness results native-refinement; distinguish reservations, inFlight, probes, attempts and stop; "
                                 + dashboard + "; latest in-scope trial, not a sum of trials",
        "refinement.prior": "harness results priorRevision and priorChangedOrder; match attempted probes, not just proposals; canaryRevision is historical only",
        "refinement.lineage": "harness status adoption and rollback: current, previous, revisions, reversals in this repository",
        "refinement.revert": "harness revert current previous; reconcile reversals from, to, automatic=false with subsequent harness status",
        "refinement.auto_revert": "harness status historical reversals automatic=true: match from, to and trigger to the regression evidenceRevision and restored parent",
        "refinement.canary": "harness status historical revisions with disposition=scoped_canary; historical use requires matching harness results canaryRevision",
        "refinement.holdout": "harness results heldOutFresh, decision, evidenceRevision and both held-out probes; no independent unit for reused holdout",
        "service.prediction": "provider request source=prediction; monitoring.get prediction_micros",
        "service.provider": "session.provider.request.recorded by source and attempt; usage.dashboard, usage.report",
        "service.recall": "session.recall.recorded.2 by key, outcome and stage; session.recall.recorded.1 historical; monitoring.get recall_opportunity and recall_context_tokens; "
                          "recall_work route_* counts plans; recall_rank_micros and recall_ranked_candidates local_rerank_* record decisions, not delivery or benefit",
    }[key]


def wire_operations() -> dict[str, Operation]:
    result = {}
    for path in sorted((ROOT / "protocol/ycoding/v5").glob("*.proto")):
        text = re.sub(r"//[^\n]*|/\*.*?\*/", "", path.read_text(encoding="utf-8"), flags=re.S)
        for block in re.split(r"\brpc\s+", text)[1:]:
            body = block.split("};", 1)[0]
            fields = re.findall(r'\b(\w+):\s*"?([\w.-]+)', body)
            values = dict(fields)
            name = values["diagnostic_name"]
            if name in result:
                raise ValueError(f"duplicate v5 operation: {name}")
            result[name] = Operation(
                int(values["operation_id"]), values["scope"],
                tuple(value for field, value in fields if field == "roles"),
                values["mutation"], values["settlement"], values["streaming"],
                tuple(" ".join(entry.split()) for entry in re.findall(r"role_scopes:\s*\{([^}]+)\}", body)),
                str(path.relative_to(ROOT)),
            )
    return result


def transport_aliases():
    body = production(read("apps/shared/src/remote/transport.ts"))
    pairs = re.findall(r'requestedOperation === "([\w.]+)" \? "([\w.]+)" : requestedOperation', body)
    if len(pairs) != len(dict(pairs)) or len(pairs) != body.count("requestedOperation ==="):
        raise ValueError("ambiguous or unparsed request alias")
    return dict(pairs)


def check_binding_shapes(inventory, operations, bindings):
    proto = "protocol/ycoding/v5/foundation.proto"
    types = {"scope": "ScopeKind", "mutation": "MutationClass", "settlement": "Settlement", "streaming": "Streaming"}
    enums = {kind: dict(re.findall(r'(\w+)\s*=\s*(\d+)', block(proto, "enum " + kind + " {", "}")))
             for kind in ["PeerRole", *types.values()]}
    entries = bindings.split('$typeName: "ycoding.v5.OperationDescriptor",')[1:]
    if len(entries) != len(operations):
        inventory.errors.append("incomplete generated v5 descriptors")
    for entry in entries:
        name = one(r'diagnosticName: "([\w.-]+)"', entry)
        op = operations[name]
        fields = dict(re.findall(r'(?m)^    (scope|mutation|settlement|streaming): (\d+)', entry))
        expected = {key: enums[kind][getattr(op, key)] for key, kind in types.items()}
        roles = one(r'\broles: \[([^\]]+)\]', entry).split(", ")
        overrides = [(role, scopes.split(", ")) for scopes, role in re.findall(r'\bscopes: \[([\d, ]+)\],\s*role: (\d+)', entry)]
        scopes = [(enums["PeerRole"][one(r'role: (\w+)', rule)],
                   [enums["ScopeKind"][value] for value in re.findall(r'scopes: (\w+)', rule)]) for rule in op.overrides]
        if fields != expected or roles != [enums["PeerRole"][role] for role in op.roles] or overrides != scopes:
            inventory.errors.append("generated v5 operation scope, role or behavior mismatch: " + name)


def check_wire(inventory: Inventory, operations: dict[str, Operation]):
    errors = inventory.errors
    bindings = read("apps/shared/src/protocol/generated/v5/operations.ts")
    generated = re.findall(r'operationId:\s*(\d+),\s*diagnosticName:\s*"([^"]+)"', bindings)
    expected = {name: op.number for name, op in operations.items()}
    if not expected or len(set(expected.values())) != len(expected):
        errors.append("empty or duplicate v5 operation IDs")
    if len(generated) != len(expected) or {name: int(n) for n, name in generated} != expected:
        errors.append("v5 operation IDs or names diverge from generated client bindings")
    check_binding_shapes(inventory, operations, bindings)
    if operations.get("session.subagent.removeFinished") != Operation(4135, "SESSION", ("LOCAL_CLIENT",), "MUTATION", "COMPLETED", "TYPED_BULK", (), CUE_PROTO):
        errors.append("invalid local retirement operation: session.subagent.removeFinished")
    retired = read("apps/shared/src/protocol/v5/retired-operations.ts")
    for name, number in re.findall(r'"([\w.-]+)":\s*(\d+)', retired):
        if name in expected or int(number) in expected.values():
            errors.append(f"obsolete v5 operation or ID reused: {name}")
    handlers = defaultdict(list)
    for file in source_files(RUNTIME, "**/*.rs"):
        text = read(file)
        if "dispatcher" in text:
            for name in re.findall(r'\bdispatcher\s*\.handle\w*\(\s*"([\w.-]+)"', production(text)):
                handlers[name].append(file)
    relay = "infra/cloudflare/src/relay/binary-core.ts"
    inventory.require(relay, 'operation.diagnosticName.startsWith("notice.")', 'name === "notice.list"',
                      'name === "notice.subscribe"', 'name === "notice.readAll"',
                      "deps.notices.remove(input.ids", "deps.notices.clear()", "deps.notices.page(")
    for name in ("notice.list", "notice.read", "notice.readAll", "notice.subscribe"):
        handlers[name].append(relay)
    for name in sorted(expected.keys() | handlers.keys()):
        if len(handlers[name]) != 1 or name not in expected:
            errors.append(f"v5 dispatch mismatch: {name} ({len(handlers[name])} routes)")
    inventory.require(TUI + "api.rs", 'include_str!("../assets/cli-surface.json")',
                      'op.diagnostic_name != "coordination.memberExecution"', 'PeerRole::LocalClient',
                      'entry.method == *name', 'entry.alias.as_deref() == Some(name)')
    aliases = defaultdict(list)
    for alias, name in transport_aliases().items():
        if alias in expected or name not in operations or "REMOTE_CLIENT" not in operations[name].roles:
            errors.append("obsolete or conflicting remote alias: " + alias)
        inventory.require("apps/web/src/remote/store.ts", f'.request("{alias}",')
        aliases[name].append("Web: " + alias)
    cli = {name: name for name, op in operations.items()
           if "LOCAL_CLIENT" in op.roles and name != "coordination.memberExecution"}
    seen = set()
    for item in json.loads(read(CLI)):
        name = item["operation"]
        if name not in cli or expected.get(name) != item["operationID"]:
            errors.append(f"obsolete CLI operation: {name}")
        for method in [item["method"]] + ([item["cliAlias"]] if "cliAlias" in item else []):
            if method in seen or cli.setdefault(method, name) != name:
                errors.append(f"ambiguous CLI alias: {method}")
            seen.add(method)
            if method != name:
                aliases[name].append("ycoding api " + method)
    for name, op in operations.items():
        clients = list(op.roles)
        if name in cli:
            clients.append("CLI")
        scope = "; ".join((op.scope, op.settlement, op.streaming, *op.overrides))
        owner = f"{op.source}#{op.number} → {','.join(handlers[name])}#{name}"
        coverage = "uninstrumented" if name.startswith("notice.") or name in {"monitoring.get", "health.get"} else "instrumented"
        kind = "admission" if op.settlement == "DURABLY_ADMITTED" else op.mutation.lower()
        if op.streaming in {"EVENTS", "ASSET_BULK"}:
            kind = "stream"
        selector = None
        if coverage == "instrumented":
            cohorts = [route + ":" + name for role, route in [("LOCAL_CLIENT", "local"), ("REMOTE_CLIENT", "remote")]
                       if role in op.roles]
            if not cohorts:
                errors.append("unmapped RPC transport: " + name)
            metric = {"READ": "rpc_read_micros", "MUTATION": "rpc_write_micros"}[op.mutation]
            selector = f"monitoring.get historical.rows: {metric}; cohort=" + "|".join(cohorts)
        inventory.add("v5", name, "API · " + name, name, owner, kind, scope, ",".join(clients), aliases[name], coverage,
                      selector=selector)
    cue_profile(inventory, operations)
    subagent_control(inventory, operations)


def subagent_control(inventory, operations):
    name = "session.subagent.control"
    if operations.get(name) != Operation(4137, "SESSION", ("LOCAL_CLIENT",), "MUTATION", "COMPLETED", "TYPED_BULK", (), CUE_PROTO):
        inventory.errors.append("invalid local subagent operation: " + name)
        return
    sources = {path: production(read(path)) for path in SUBAGENT_PATHS}
    inventory.errors += check_subagent_sources(sources)
    for action, condition in SUBAGENT_ACTIONS.items():
        owner = (f"{CUE_PROTO}#SESSION_SUBAGENT_CONTROL_ACTION_{action.upper()} → {RUNTIME}session_subagent.rs#control"
                 f" → {SUBAGENT_CONTROL}#Service::control → {SUBAGENT_CONTROL}#Command::commit → {SUBAGENT_CONTROL}#Service::settle_control")
        inventory.add("subagent.control", action, "Child task · " + action.title(), name + " " + action, owner, "mutation",
                      "Matching local client, direct child, expected run and revision; " + condition, "LOCAL_CLIENT,CLI")


def cue_profile(inventory, operations):
    expected = Operation(4136, "SESSION", ("LOCAL_CLIENT",), "MUTATION", "COMPLETED", "TYPED_BULK", (), CUE_PROTO)
    if operations.get("cue.profile") != expected:
        inventory.errors.append("invalid local Cue profile operation: " + CUE_PROTO)
        return
    sources = {path: production(read(path)) for path in CUE_PROFILE_PATHS}
    inventory.errors += check_cue_profile_sources(sources)
    for symbol, _, action in cue_enum(sources[CUE_PROTO], "Action"):
        if action not in CUE_ACTIONS:
            inventory.errors.append("unmapped Cue profile action: " + action)
            continue
        label, condition = CUE_ACTIONS[action]
        owner = (f"{CUE_PROTO}#CUE_PROFILE_ACTION_{symbol} → {CUE_HANDLER}#settle → {CUE_PROFILE}#Memory::settle_local"
                 f" → {CUE_PROFILE}#Memory::control")
        if action == "status":
            owner += f";{CUE_PROFILE}#view;{CUE_PROFILE}#Preference::output"
        elif action == "model-install":
            owner += f";{BUILTIN}memory.rs#Memory::install_model;{RESOURCES}recall/semantic.rs#Semantic::install"
        else:
            owner += f";{CUE_PROFILE}#commit"
            if action in {"model-switch", "model-reindex"}:
                owner += f";{CUE_PROFILE}#Stage::prepare;{RESOURCES}recall/semantic/staging.rs#Semantic::prepare_generation"
            if action in {"model-switch", "model-reindex", "model-rollback"}:
                owner += f";{RUNTIME}production/globals.rs#Globals::semantic;{CUE_PROFILE}#Preference::activate"
            else:
                owner += f";{RESOURCES}recall/semantic.rs#Semantic::" + ("retry_failed" if action == "model-retry" else "set_paused")
        scope = "Local operator in a current bound root Session; "
        if action != "status":
            scope += "explicit authorization and profile required; "
        inventory.add("cue.profile", action, label, "cue.profile " + action, owner, "read" if action == "status" else "mutation",
                      scope + condition, "LOCAL_CLIENT,CLI")


def cue_enum(source, kind):
    body = declaration_body(source, "enum CueProfile" + kind + " {", "\n}")
    return re.findall(r'CUE_PROFILE_' + kind.upper() + r'_(\w+)=(\d+)\[\(ycoding\.v5\.domain_label\)="([\w-]+)"\];', body)


def check_local_rpc(sources, errors, name, number, messages):
    stem = name.replace(".", "_")
    operations = GENERATED_V5 + "operations.ts"
    contract = GENERATED_V5 + "contract.ts"
    rpc = declaration_body(sources[CUE_PROTO], f"rpc {stem}({stem}_Request) returns ({stem}_Result) {{", "};")
    if not re.fullmatch(r'option\(ycoding\.v5\.operation\)=\{operation_id:' + str(number) + 'diagnostic_name:"' + re.escape(name) + '"'
                        r'(?:error_types:"ycoding\.v5\.\w+Error")+roles:LOCAL_CLIENTscope:SESSIONmutation:MUTATION'
                        r'settlement:COMPLETEDpaging:UNPAGEDstreaming:TYPED_BULKsensitivity:PRIVATE', rpc):
        errors.append(f"missing or nonlocal {name} contract: {CUE_PROTO}")
    marker = f'diagnosticName: "{name}",'
    binding = declaration_body(sources[operations], marker, "\n  },")
    roles = sources[operations].partition(marker)[0].rpartition('$typeName: "ycoding.v5.OperationDescriptor",')[2]
    if (not compact_expression(roles).endswith('roles:[1],sensitiveFields:[],roleScopes:[],eventTypes:[],operationId:' + str(number) + ',')
            or binding != ('scope:3,mutation:2,settlement:1,paging:1,streaming:2,sensitivity:2,'
                           f'requestType:"ycoding.v5.{stem}_Request",resultType:"ycoding.v5.{stem}_Result",')):
        errors.append(f"stale generated {name} operation: {operations}")
    for part, fields in messages.items():
        message = stem + "_" + part
        declared, generated, properties = [], [], []
        for tag, (field, kind, low, high) in enumerate(fields, 1):
            required = part != "Request_payload" or field == "action"
            if kind == "uint64":
                limits = f'integer_min:"{low}" integer_max:"{high}"'
            else:
                limits = "" if low is None else f"utf16_min:{low}" + (f" utf16_max:{high}" if high else "")
            bound = "[(ycoding.v5.constraints)={" + limits + "}]" if limits else ""
            declared.append(f"{'required' if required else 'optional'}{kind}{field}={tag}{bound};")
            code = {"uint64": 4, "bool": 8}.get(kind, 14 if kind.endswith(("Action", "Scope")) else 11)
            target = "" if code in {4, 8} else "ycoding.v5." + kind
            bounds = ",constraints:{" + limits.replace(" ", ",").replace("_min", "Min").replace("_max", "Max") + "}" if limits else ""
            generated.append(f'{{tag:{tag},name:"{field}",type:{code},required:{str(required).lower()},repeated:false,target:"{target}"{bounds}}}')
            properties.append((field, {"uint64": "bigint", "bool": "boolean"}.get(kind, kind)))
        if declaration_body(sources[CUE_PROTO], f"message {message} {{", "\n}") != compact_expression("".join(declared)):
            errors.append(f"stale or unbounded {message}: {CUE_PROTO}")
        if declaration_body(sources[contract], f'"ycoding.v5.{message}": {{', "\n  },") != "oneofs:0,fields:[" + ",".join(generated) + "],":
            errors.append(f"stale generated {message}: {contract}")
        body = declaration_body(sources[SESSION_TS], f"export type {message} =", "}", compact=False)
        if re.findall(r'^ +(\w+)\??: (\w+)', body, re.M) != properties:
            errors.append(f"stale generated {message}: {SESSION_TS}")


def check_session_enum(sources, errors, name, prefix, labels, *, short=False):
    contract = GENERATED_V5 + "contract.ts"
    pairs = [(label.upper().replace("-", "_"), n, label) for n, label in labels.items()]
    declared = "".join(f'{prefix}{symbol}={n}[(ycoding.v5.domain_label)="{label}"];' for symbol, n, label in pairs)
    if declaration_body(sources[CUE_PROTO], f"enum {name} {{", "\n}") != declared:
        errors.append(f"unmapped or reassigned {name}: {CUE_PROTO}")
    client = declaration_body(sources[SESSION_TS], f"export enum {name} {{", "\n}")
    if client != "".join(f"{'' if short else prefix}{symbol}={n}," for symbol, n, _ in pairs):
        errors.append(f"stale generated {name}: {SESSION_TS}")
    values = declaration_body(sources[contract], f'"ycoding.v5.{name}": [', "]")
    if values != ",".join(map(str, labels)):
        errors.append(f"stale generated {name}: {contract}")
    domain = declaration_body(sources[CUE_DOMAIN], f'"ycoding.v5.{name}": {{', "\n  },")
    if domain != "".join(f'"{n}":"{label}",' for n, label in sorted(labels.items())):
        errors.append(f"stale generated {name}: {CUE_DOMAIN}")


def check_cue_wire(sources, errors):
    for kind, labels in (("Action", CUE_ACTIONS), ("Scope", ("repository", "knowledge"))):
        check_session_enum(sources, errors, "CueProfile" + kind, "CUE_PROFILE_" + kind.upper() + "_", dict(enumerate(labels, 1)), short=True)
    messages = {
        "Request_params": [("sessionID", "LosslessString", 1, None)],
        "Request_payload": [("action", "CueProfileAction", None, None), ("scope", "CueProfileScope", None, None),
                            ("profile", "LosslessString", 1, 128), ("authorized", "bool", None, None),
                            *((name + "Digest", "LosslessString", 64, 64) for name in ("expected", "baseline", "candidate"))],
        "Request": [("params", "cue_profile_Request_params", None, None), ("payload", "cue_profile_Request_payload", None, None)],
        "Result": [("data", "Value", None, None)],
    }
    check_local_rpc(sources, errors, "cue.profile", 4136, messages)


def check_subagent_wire(sources, errors):
    check_session_enum(sources, errors, "SessionSubagentControlAction", "SESSION_SUBAGENT_CONTROL_ACTION_", dict(enumerate(SUBAGENT_ACTIONS, 1)), short=True)
    maximum = 9_007_199_254_740_991
    check_local_rpc(sources, errors, "session.subagent.control", 4137, {
        "Request_params": [("parentID", "LosslessString", 1, None), ("childID", "LosslessString", 1, None),
                           ("expectedRun", "uint64", 1, maximum), ("expectedRevision", "uint64", 0, maximum)],
        "Request_payload": [("action", "SessionSubagentControlAction", None, None), ("text", "LosslessString", 1, 65536),
                            ("messageID", "LosslessString", 1, None)],
        "Request": [("params", "session_subagent_control_Request_params", None, None), ("payload", "session_subagent_control_Request_payload", None, None)],
        "Result": [("data", "SessionOrchestration_Task", None, None)],
    })
    check_session_enum(sources, errors, "SessionOrchestration_Task_state", "SESSIONORCHESTRATION_TASK_STATE_", {
        1: "starting", 2: "running", 3: "waiting", 9: "supervising", 4: "cancelling", 5: "cancelled", 6: "completed", 7: "failed", 8: "lost", 10: "paused",
    })
    contract = GENERATED_V5 + "contract.ts"
    for message, fields in (("SessionOrchestration_Task", ((14, "run", 1), (16, "runStartedAt", 0))),
                            ("SessionOrchestration_Summary", ((5, "paused", 0), (6, "failed", 0)))):
        proto = declaration_body(sources[CUE_PROTO], f"message {message} {{", "\n}")
        binding = declaration_body(sources[contract], f'"ycoding.v5.{message}": {{', "\n  },")
        properties = declaration_body(sources[SESSION_TS], f"export type {message} =", "}", compact=False)
        for tag, field, low in fields:
            if proto.count(f'optionaluint64{field}={tag}[(ycoding.v5.constraints)={{integer_min:"{low}"integer_max:"{maximum}"}}];') != 1:
                errors.append(f"stale or unbounded {message}.{field}: {CUE_PROTO}")
            if binding.count(f'{{tag:{tag},name:"{field}",type:4,required:false,repeated:false,target:"",constraints:{{integerMin:"{low}",integerMax:"{maximum}"}}}}') != 1:
                errors.append(f"stale generated {message}.{field}: {contract}")
            if len(re.findall(rf'^ +{field}: bigint$', properties, re.M)) != 1:
                errors.append(f"stale generated {message}.{field}: {SESSION_TS}")
    change = "SessionLogItemValue24_data_change"
    tags = (1, 2, 3, 14, 4, 5, 6, 12, 7, 8, 9, 10, 11, 13, 15, 16)
    branches = "".join(f"{change}Value{tag}value_{tag}={tag};" for tag in tags)
    if declaration_body(sources[CUE_PROTO], f"message {change} {{", "\n}") != "oneofkind{" + branches + "}":
        errors.append("missing or reassigned task change branch: " + CUE_PROTO)
    fields = ",".join(f'{{tag:{tag},name:"value_{tag}",type:11,required:false,repeated:false,target:"ycoding.v5.{change}Value{tag}",group:0}}' for tag in tags)
    if declaration_body(sources[contract], f'"ycoding.v5.{change}": {{', "\n  },") != "oneofs:1,fields:[" + fields + "],":
        errors.append("stale task change branches: " + contract)
    cases = "".join(f'|{{value:{change}Value{tag}case:"value{tag}"}}' for tag in tags)
    if declaration_body(sources[SESSION_TS], f"export type {change} =", "\n}") != f'Message<"ycoding.v5.{change}">&{{kind:' + cases + '|{case:undefined;value?:undefined}':
        errors.append("stale task change cases: " + SESSION_TS)
    for tag, label in ((13, "resumed"), (15, "paused"), (16, "unpaused")):
        message = f"{change}Value{tag}"
        check_session_enum(sources, errors, message + "_type", message.upper() + "_TYPE_", {1: label})
        if declaration_body(sources[CUE_PROTO], f"message {message} {{", "\n}") != f"required{message}_typetype=1;":
            errors.append(f"missing {label} task change: {CUE_PROTO}")
        value = declaration_body(sources[contract], f'"ycoding.v5.{message}": {{', "\n  },")
        if value != f'oneofs:0,fields:[{{tag:1,name:"type",type:14,required:true,repeated:false,target:"ycoding.v5.{message}_type"}}],':
            errors.append(f"stale {label} task binding: {contract}")
        if declaration_body(sources[SESSION_TS], f"export type {message} =", "}") != f'Message<"ycoding.v5.{message}">&{{type:{message}_type':
            errors.append(f"stale {label} task change: {SESSION_TS}")


def check_subagent_dispatch(follow):
    check_local_control(follow)
    follow(TUI + "api.rs", "parse", 'op.diagnostic_name == canonical && op.diagnostic_name != "coordination.memberExecution" && op.roles.contains(&(PeerRole::LocalClient as i32))',
           '["sessionID", "parentID"].iter().any(|name| field(path, name).is_some())',
           'path_values.get("sessionID").or_else(|| path_values.get("parentID"))', 'ScopeKind::Session => Scope::Session(session()?)')
    follow(RUNTIME + "connection.rs", "Driver::dispatch", 'let serialized = mutation && !matches!(descriptor.diagnostic_name.as_str(),',
           '| "session.subagent.control"', 'let trace = Trace::start(descriptor);',
           'else if serialized {self.lanes.submit(lane, job, unsettled); None} else if mutation {Some(offload(lane.as_deref(), job, unsettled))}')
    follow(RUNTIME + "dispatch.rs", "Invocation::session", 'let Some(v5::scope::Target::Session(scoped)) = &self.scope.target else {return Err(Failure::Invalid(',
           'if id != LosslessString::from(scoped.as_str()) {return Err(Failure::Invalid(', 'session::Id::decode(&JsonValue::String(id))')
    follow(RUNTIME + "handlers.rs", "standard", 'dispatcher.handle("session.subagent.control", session_subagent::control)?;')
    follow(RUNTIME + "session_subagent.rs", "control", 'if !local_control(&invocation) {return Err(Failure::Forbidden(',
           'let parent = invocation.session(&request.params.parent_id)?; let child = convert::identifier(&request.params.child_id)?;',
           'let action = match (Action::try_from(request.payload.action), request.payload.text, request.payload.message_id) {',
           '(Ok(Action::Pause), None, None) => LocalAction::Pause, (Ok(Action::Resume), None, None) => LocalAction::Resume,',
           '(Ok(Action::Steer), Some(text), Some(id)) => LocalAction::Steer {message_id: convert::identifier(&id)?, text: convert::domain(&text)?.to_utf8()',
           '(Ok(Action::Retry), None, None) => LocalAction::Retry, _ => {return Err(Failure::Invalid(',
           'let (task, detail) = invocation.core()?.orchestration.control(&parent, &child, request.params.expected_run, request.params.expected_revision, action).await.map_err(failure)?;',
           'Ok(v5::SessionSubagentControlResult {data: project_task(&task, &detail, false)?})', final=True)
    core = SUBAGENT_CONTROL
    follow(CORE + "session/orchestration/service.rs", "Service::get", 'let index = self.parent_index(parent_id)?;',
           'if let Some(task) = index.task(child_id.as_lossless()) && &task.parent_id == parent_id {return Ok(task.clone());}')
    follow(core, "LocalAction::allowed", 'matches!((self, state), (Self::Pause | Self::Steer {..}, State::Running) | (Self::Resume, State::Paused) '
           '| (Self::Retry, State::Cancelled | State::Failed))', final=True)
    follow(core, "LocalAction::input", 'Self::Pause | Self::Resume => return Ok(None), Self::Steer {message_id, text} => {',
           'if text.trim().is_empty() || text.encode_utf16().count() > 65_536 {return Err(Error::InvalidRequest(',
           '(Some(message_id.clone()), text.as_str())} Self::Retry => (None, RETRY)',
           'id: message_id.unwrap_or_else(|| session_message::Id::from_event(&event_id)), session_id: child.clone(), input: parent_message(parent, child, text, "steer")?')
    follow(core, "Service::control", 'let task = self.get(parent, child)?; if !action.allowed(&task.state) || task.revision.get() as u64 != expected_revision {return Err(Error::Conflict(CHANGED.into()));}',
           'let input = action.input(parent, child)?;', 'let (expected, run) = exec::spawn_read_blocking(', 'current_run(&mut snapshot, child_id.as_lossless())?.0',
           'expected.filter(|row| {run == expected_run && row.revision as u64 == expected_revision && row.parent_id == *parent.as_lossless()}).ok_or_else(|| Error::Conflict(CHANGED.into()))?;',
           'let local = ledger::locally_owned(&expected); if !local && (!matches!(action, LocalAction::Resume | LocalAction::Retry) || '
           '!ledger::observe(ledger::owner_pids([&expected])).await.is_ok_and(|snapshot| snapshot.task_owner(&expected) == ledger::Owner::Absent)) {return Err(Error::Conflict(',
           'let boundary = if matches!(action, LocalAction::Pause | LocalAction::Resume)',
           'Some((boundary.boundary_guard(child).await, selection))} else {None}; let guard = self.lock(child.as_lossless()).await;',
           'let command = Command {action, expected, run, local, input, anchor};',
           'let result = service.settle_control(&child, command).await; drop((guard, boundary)); let _ = send.send(result);',
           'receive.await.map_err(|_| StoreError::WriterPanicked)?', final=True)
    follow(core, "Command::commit", 'let id = &self.expected.session_id;', 'let task = tx.get::<TaskTable>(&child_key)?',
           'let child = tx.get::<SessionTable>(&child_key)?', 'let parent = tx.get::<SessionTable>(&key(&self.expected.parent_id))?',
           'let (run, start) = current_run(tx, id)?; if task.parent_id != self.expected.parent_id || child.parent_id.as_ref() != Some(&task.parent_id) '
           '|| task.revision != self.expected.revision || task.state != self.expected.state || task.owner_pid != self.expected.owner_pid '
           '|| task.owner_started != self.expected.owner_started || run != self.run {return Err(tx.reject(conflict(CHANGED)));}',
           'let retry = matches!(self.action, LocalAction::Retry); if retained(&parent) || retained(&child) || parent.time_suspended.is_some() '
           '|| (child.time_suspended.is_some() && !matches!(self.action, LocalAction::Resume)) || task.question_id.is_some() || task.question.is_some() '
           '|| (task.attempt_started != 0 && !matches!(self.action, LocalAction::Steer {..})) || ((!self.local || retry) && interrupted::open(tx, id)?) '
           '|| interrupted::requires_repair_in(tx, id)? || sessions.index_snapshot()?.reviews.retirement_blocked(id, review_fold::latest_in(tx, id)?) {return Err(tx.reject(',
           'let (change, dispatch) = match self.action {LocalAction::Pause => {if tx.index_range::<PendingTable>(',
           '.is_empty() && finished_step(tx, id)? {return Err(tx.reject(conflict(CHANGED)));} (Some(Change::Paused), Dispatch::None)}',
           'LocalAction::Resume => (Some(Change::Unpaused), Dispatch::Resume), LocalAction::Retry => {let pending = tx.index_range::<PendingTable>(',
           'match pending.as_slice() {[] => {if !self.admit(tx)? {return Err(tx.reject(conflict(CHANGED)));}} '
           '[one] if one.record.id == task.input_id && one.record.type_.as_str() == Some("user") => {} _ => {return Err(tx.reject(',
           '(Some(Change::Started), Dispatch::Wake)} LocalAction::Steer {..} => {let fresh = self.admit(tx)?; (None, if fresh {Dispatch::Wake} else {Dispatch::None})}',
           'if let Some(change) = change {projector::append(tx, &NewEvent {', 'aggregate_id: id.clone(), type_: if retry {"session.task.updated.1"} else {"session.task.updated.2"}.into()',
           '.field("sessionID", id).field("change", &change).finish()', 'let (run, start) = if retry {current_run(tx, id)?} else {(run, start)};',
           'let detail = Detail {run: Some(run), run_started_at: Some(start.unwrap_or(projected.time.created.get() as u64)), protected: None}; Ok((projected, detail, dispatch))', final=True)
    follow(core, "Command::admit", 'let (original, fresh) = pending::admit_in(tx, input, &self.anchor)?;',
           'if !fresh && !matches!(&input.input, session_pending::Message::Synthetic(sent) if original.data == sent.data.encode() '
           '&& original.delivery.as_ref().and_then(LosslessString::as_str) == Some("steer")) {return Err(tx.reject(pending::conflict()));} Ok(fresh)', adjacent=True, final=True)
    follow(core, "Service::settle_control", 'let (task, detail, dispatch) = self.sessions.client.submit(move |tx| command.commit(tx, &sessions))?.await',
           'match dispatch {Dispatch::None => {} Dispatch::Wake => self.execution.wake(child)?, Dispatch::Resume => self.execution.resume(child).await?} Ok((task, detail))', final=True)


def check_task_versions(sources, follow, errors):
    events = "apps/schema/src/session_event.rs"
    schema = "apps/schema/src/session_orchestration.rs"
    manifest = "apps/schema/src/durable_event_manifest.rs"
    versions = "apps/shared/src/protocol/public-durable-versions.json"
    projection = CORE + "session/orchestration/projection.rs"
    names = literals(declaration_body(sources[manifest], "const DURABLE:", "\n];", compact=False))
    if sorted(name for name in names if name.startswith("session.task.updated.")) != ["session.task.updated.1", "session.task.updated.2"]:
        errors.append("missing or duplicated task change version: " + manifest)
    if re.findall(r'"session\.task\.updated"\s*:\s*(\d+)\b', sources[versions]) != ["2"]:
        errors.append("stale task change version: " + versions)
    follow(events, "definitions", 'durable("session.task.updated", 2)')
    for symbol in ("all_definitions", "durable_definitions", "PublicDurableEvent::decode_at"):
        follow(events, symbol, 'durable("session.task.updated", 1)')
    follow(events, "decode_event_data", 'if event_type.as_str() == Some("session.task.updated") && version == Some(1) '
           '&& let Some(JsonValue::Object(change)) = data.get(&"change".into()) && let Some(JsonValue::String(kind)) = change.get(&"type".into()) '
           '&& matches!(kind.as_str(), Some("paused" | "unpaused")) {return Err(path.key("change").error(')
    follow(schema, "State::encode", 'Self::Paused => "paused"')
    follow(schema, "State::decode_at", 'Some("paused") => Ok(Self::Paused)')
    follow(schema, "Change::encode", *(f'Self::{kind} => ObjectEncoder::new().field("type", "{kind.lower()}").finish()' for kind in ("Paused", "Unpaused")))
    follow(schema, "Change::decode_at", '"paused", "unpaused"', 'Some("paused") => Ok(Self::Paused), Some("unpaused") => Ok(Self::Unpaused)')
    follow(schema, "Summary::encode", '.optional("paused", &self.paused).optional("failed", &self.failed).finish()', final=True)
    follow(schema, "Summary::decode_at", 'paused: o.optional("paused")?, failed: o.optional("failed")?')
    follow(CORE + "session/projector.rs", "fold_decoded", 'Some("session.task.updated.1" | "session.task.updated.2") => {super::orchestration::apply(tx, event, &decoded.0)?}')
    follow(projection, "apply", 'if matches!(change, Change::Paused | Change::Unpaused) != (event.type_.as_str() == Some("session.task.updated.2")) {return Err(',
           'let revision = row.revision + 1;', 'Change::Started => {if TERMINAL.contains(&state.as_str()) {raise_run(tx, &event.aggregate_id, event.created)?;}',
           'Change::Paused => {if state != "running" || row.attempt_started != 0 || row.question_id.is_some() {return Err(invalid);} row.state = "paused".into();}',
           'Change::Unpaused => {if state != "paused" || row.attempt_started != 0 || row.question_id.is_some() {return Err(invalid);} row.state = "running".into();',
           'Change::CancelRequested => {if !["starting", "running", "waiting", "paused", "supervising"].contains(&state.as_str())',
           'row.revision = revision; row.time_updated = event.created; TaskTable::put(tx, &row)?; bump_parent(tx, &row.parent_id)?;')
    follow(projection, "raise_run", 'let name = run_key(child);', 'let next = run_number(current.as_ref().map(|row| row.value.value())) + 1;',
           'ycoding_store::resources::set_kv(tx, &name, &Document::new(ycoding_schema::JsonValue::Number(next as f64))?, now)', final=True)
    follow(SUBAGENT_CONTROL, "paused", '.task(id.as_lossless()).is_some_and(|task| task.state == State::Paused))', final=True)
    follow(CORE + "session/runner/mod.rs", "Local::run_steps", 'if session.parent_id.is_some() && orchestration::paused(&services.store, &session.id)? {',
           'let wait = guard.wait_while(|| orchestration::paused(&services.store, &session.id));', 'owner.coordinator().park(&session.id, wait).await?;} else {wait.await?;} continue;')
    follow(RUNTIME + "convert.rs", "task", 'State::Paused => Wire::SessionorchestrationTaskStatePaused')
    follow(RUNTIME + "session_subagent.rs", "list", 'running: count(page.summary.running), waiting: count(page.summary.waiting), paused: page.summary.paused.map(count), failed: page.summary.failed.map(count)')
    follow(RUNTIME + "log.rs", "record", 'Some("session.recall.recorded" | "session.task.updated") if version == 2 => 2', '_ => 1,}; let position = event.durable.as_ref()',
           'if entry.version != expected || position.version.get() != entry.version', 'output.durable.version = entry.version;',
           'Some("session.task.updated") => item!(Value24, SessionLogItemValue24, v5::SessionLogItemValue24Data {session_id: text(data, "sessionID")?, change: payload::change(data.field("change")?)?})')
    follow(RUNTIME + "log/payload.rs", "change", *(f'Some("{label}") => Kind::Value{tag}(v5::SessionLogItemValue24DataChangeValue{tag} {{r#type: 1}})' for tag, label in ((13, "resumed"), (15, "paused"), (16, "unpaused"))),
           'Ok(v5::SessionLogItemValue24DataChange {kind: Some(kind)})', final=True)
    web = "apps/web/src/remote/coordination.ts"
    mapping = declaration_body(sources[web], "const swarmTaskState:", "\n}")
    if re.findall(r'\b(paused|unpaused|resumed):"(\w+)"', mapping) != [("paused", "paused"), ("unpaused", "running"), ("resumed", "running")]:
        errors.append("missing or reassigned task state: " + web)
    follow(web, "reduceSwarm", 'case "session.task.updated":', 'if ((change.type === "paused" || change.type === "unpaused") && event.durable !== undefined '
           '&& (!record(event.durable) || event.durable.version !== 2)) return ledger', 'const state = swarmTaskState[String(change.type)]',
           'taskEvents: {...ledger.taskEvents, [session]: state}')
    follow(web, "applySwarmEvent", 'const reduced = reduceSwarm(ledger, event)')
    follow(web, "swarmExecution", 'const reported = ledger.taskEvents[node.sessionID] ?? task?.state', 'const state = (reported ?? node.state) === "paused" ? "paused" : pending ? "waiting" : reported ??')


def check_subagent_sources(sources):
    errors = ["missing subagent control source: " + path for path in SUBAGENT_PATHS if not sources.get(path)]
    if not errors:
        follow = source_bindings(sources, errors)
        check_subagent_wire(sources, errors)
        check_subagent_dispatch(follow)
        check_task_versions(sources, follow, errors)
    return errors


def check_cue_dispatch(follow):
    cli = TUI + "api.rs"
    connection = RUNTIME + "connection.rs"
    trace = RUNTIME + "wire_trace.rs"
    follow(cli, "parse", 'let descriptor = OPERATIONS.iter().find(|op| {op.diagnostic_name == canonical '
           '&& op.diagnostic_name != "coordination.memberExecution" && op.roles.contains(&(PeerRole::LocalClient as i32))})',
           'data.insert("payload".into(), body);', 'ScopeKind::Session => Scope::Session(session()?)',
           'domain_json::encode(&descriptor.request_type,', 'operation: canonical.to_owned(), scope, body')
    follow(cli, "run", 'let client = target.connect_operator().await?;',
           'client.call(&request.operation, request.scope, crate::wire::encode(request.body)).await', 'crate::wire::decode(result)?')
    follow(RUNTIME + "handlers.rs", "standard", 'dispatcher.handle("cue.profile", cue_profile::settle)?;')
    follow(connection, "Driver::dispatch", 'let profile = descriptor.diagnostic_name == "cue.profile";', 'let trace = Trace::start(descriptor);',
           '.invoke_local(environment, connection_id.clone(), request, profile.then_some(cancelled)).await',
           'if profile {let (job, handle) = futures_util::future::abortable(job); profile_abort = Some(handle);',
           'self.inflight.insert(request_id, Inflight {cancelled, profile_abort, abort, trace, mutation});')
    for symbol, request, reason in (("cancel", "request_id", "cancelled"), ("finish", "&request_id", "connection_closed")):
        follow(connection, "Driver::" + symbol, f'trace.abandoned("local", &self.epoch, {request}, "{reason}");',
               'inflight.cancelled.store(true, Ordering::Release); if let Some(handle) = inflight.profile_abort {handle.abort();}')
    follow(connection, "Driver::complete", 'trace.settled("local", &self.epoch, &request_id, settled.as_ref());')
    follow(RUNTIME + "dispatch.rs", "Dispatcher::invoke_local", 'if !entry.descriptor.roles.contains(&(v5::PeerRole::LocalClient as i32)) {return None;}',
           'run(entry, environment, connection_id, request, false, None, None, cancellation.unwrap_or_default(), older_peer).await')
    follow(trace, "Trace::start", 'if matches!(descriptor.diagnostic_name.as_str(), "health.get" | "monitoring.get") {return None;}',
           'let metric = if descriptor.mutation == v5::MutationClass::Mutation as i32 {Metric::RpcWriteMicros} else {Metric::RpcReadMicros};',
           'Some(Self {log, metric, operation_id: descriptor.operation_id, started: Instant::now()})', final=True)
    follow(trace, "Trace::measure", 'if let Some(workload) = (operations::Rpc {operation: self.operation_id, remote: route == "remote"}).encode()',
           'operations::record_workload(self.metric, micros, outcome, workload, key);')
    native = CUE_HANDLER
    follow(native, "input", 'match Action::try_from(payload.action).map_err(invalid)? {',
           ",".join(f'Action::{action.title().replace("-", "")} => "{action}"' for action in CUE_ACTIONS),
           'match payload.scope.map(Scope::try_from).transpose().map_err(invalid)? {Some(Scope::Repository) => Some("repository".into()), '
           'Some(Scope::Knowledge) => Some("knowledge".into()), None => None}',
           'Ok(ObjectEncoder::new().field("action", action).optional("scope", &scope).optional("profile", &text(payload.profile)?)'
           '.optional("authorized", &payload.authorized).optional("expectedDigest", &text(payload.expected_digest)?)'
           '.optional("baselineDigest", &text(payload.baseline_digest)?).optional("candidateDigest", &text(payload.candidate_digest)?).finish())', final=True)
    follow(native, "eligible", '-> bool {info.scope == session::Scope::Bound && info.parent_id.is_none() && info.origin.is_none() '
           '&& info.time.archived.is_none() && info.time.removed.is_none() && info.revert.is_none()', final=True)
    follow(native, "Pending::drop", 'self.0.cancel();', final=True)
    follow(native, "refusal", 'let reason = ProfileRefusal::classify(&error);', 'ProfileRefusal::InvalidInput => Failure::Invalid(message)',
           'ProfileRefusal::Denied => Failure::Forbidden(message)', 'ProfileRefusal::Stale | ProfileRefusal::Cancelled => Failure::Conflict(message)',
           'ProfileRefusal::Unavailable | ProfileRefusal::NotReady => Failure::Unavailable(message)}', final=True)
    follow(native, "settle", 'if invocation.remote || invocation.mcp.is_some() || invocation.external.is_some() || invocation.older_peer {return Err(denied());}',
           'let id = invocation.session(&request.params.session_id)?; let input = input(request.payload)?;', 'let owner = sessions.get_cached_async(&id).await',
           'if !eligible(&owner.info) {return Err(denied());}', 'locations.session_async(&id).await',
           'if held.info.project.id != owner.info.project_id || held.info.workspace_id != owner.info.location.workspace_id '
           '|| held.info.directory != owner.info.location.directory {return Err(denied());}',
           'let service = held.production.as_ref().ok_or_else(unavailable)?.memory.clone();', 'agents.resolve(owner.info.agent.as_ref()).ok_or_else(denied)?',
           'let memory = Memory {service, sessions: Some(sessions.clone()), policy: Arc::new(LeafPolicy {permissions: held.permissions.clone(), guardrails: held.guardrails.clone()})};',
           'let pending = Pending(Cancellation::default()); let cancelled = invocation.cancelled;',
           'let current = !cancelled.load(Ordering::Acquire) && locations.is_current(&held) && Arc::ptr_eq(&agents, &held.agents.snapshot()) && sessions.index_snapshot()',
           'snapshot.get(owner.info.id.as_lossless()).is_some_and(|entry|', 'eligible(info) && info.time.created == owner.info.time.created '
           '&& info.project_id == owner.info.project_id && info.location == owner.info.location && info.agent == owner.info.agent '
           '&& info.permission_ceiling == owner.info.permission_ceiling', 'current.then_some(()).ok_or(ToolFailure::Cancelled)',
           'let context = DirectLeaf {session_id: id, agent, invocation_id: ids::prefixed("cue_").map_err(|_| unavailable())?, cancellation: pending.0.clone()}.cue_profile(current.clone());',
           'let result = memory.settle_local(input, context).await.map_err(refusal)?; current().await.map_err(refusal)?; '
           'Ok(v5::CueProfileResult {data: convert::json_to_value(&result.structured)})', final=True)
    follow(CORE + "tools/context/policy.rs", "DirectLeaf::cue_profile", 'let source = Identity::from(&self).source;',
           'source, invocation_id: self.invocation_id, current: Some(current)', 'cancellation: self.cancellation')


def check_cue_control(sources, follow, errors):
    memory, schema = BUILTIN + "memory.rs", BUILTIN + "memory.input-schema.json"
    profile = CUE_PROFILE
    model_actions = {action for action in schema_actions(json.loads(sources[schema]), "action") if action.startswith("model-")}
    if model_actions != {"model-install"}:
        errors.append("unexpected model-visible Cue actions: " + schema)
    if not re.search(r'^mod profiles;$', sources[memory], re.M) or 'pub use profiles::ProfileRefusal;' not in sources[memory]:
        errors.append("missing local Cue controls: " + memory)
    for symbol in ("Memory::settle", "validate_input"):
        body = publication_method(sources[memory], symbol)
        if re.search(r'\b(?:settle_local|control)\(|profiles::Request::decode|"model-(?!install")[\w-]+"', body):
            errors.append(f"local Cue controls exposed to the memory tool: {memory}#{symbol}")
    follow(memory, "Memory::definition", 'input_schema: parse_json(include_str!("memory.input-schema.json")).unwrap()')
    follow(memory, "Memory::settle", 'let action = text(input, "action")?; validate_input(input, &action)?;',
           '"model-install" => {let model = self.service.semantic()', 'let installed = Self::install_model(model).await;')
    follow(memory, "validate_input", '"model-install" => &["action", "scope", "authorized"], _ => return Err(Failure::message("Unknown memory action."))',
           '"model-install" if optional_bool(input, "authorized")? != Some(true) => {return Err(')
    follow(memory, "Memory::install_model", 'let directory = semantic.install().await.map_err(', 'let (model, revision) = semantic.model();')
    follow(profile, "Memory::settle_local", 'Box::pin(async move {self.control(input, context).await.map_err(ProfileRefusal::failure)})', final=True)
    follow(profile, "Request::decode", 'None | Some("repository") => Scope::Repository, Some("knowledge") => Scope::Knowledge, _ => return Err(InvalidInput)',
           'let action = match field("action")?.as_str() {' + ''.join(f'"{action}" => Action::{action.split("-")[-1].title()},' for action in CUE_ACTIONS)
           + '_ => return Err(InvalidInput)};', 'let mut allowed = vec!["action", "scope"];',
           'if action != Action::Status {if optional_bool(fields, "authorized").map_err(|_| InvalidInput)? != Some(true) {return Err(InvalidInput);}',
           'let id = field("profile")?; profile = [Model::Bge, Model::Multilingual].into_iter().find(|model| model.id() == id).ok_or(InvalidInput)?;',
           'if action != Action::Install {expected = Some(required_digest(fields).map_err(|_| InvalidInput)?); allowed.push("expectedDigest");}',
           'if action == Action::Switch {let reports = Pair {baseline: field("baselineDigest")?, candidate: field("candidateDigest")?}; '
           'if !reports.valid() {return Err(InvalidInput);} pair = Some(reports);',
           'if fields.iter().any(|(key, _)| !key.as_str().is_some_and(|key| allowed.contains(&key))) {return Err(InvalidInput);}',
           'Ok(Self {action, scope, profile, expected, pair})', final=True)
    follow(profile, "current", '-> Result<()> {if !matches!(&context.source, tool_invocation::Source::External(source) '
           'if !source.invocation_id.is_empty() && source.invocation_id == context.invocation_id) || context.current.is_none() {return Err(Denied);}',
           'if !super::active(context).await {return Err(Cancelled);} Ok(())', adjacent=True, final=True)
    follow(memory, "active", '-> bool {futures_util::select_biased! {() = context.cancellation.cancelled().fuse() => false, '
           'current = context.is_current().fuse() => current && !context.cancellation.is_cancelled()}', final=True)
    follow(CORE + "tools/context/mod.rs", "Context::is_current", '-> bool {match &self.current {Some(current) => current().await.is_ok(), None => true}', final=True)
    follow(profile, "Access::authorize", 'self.policy.assert(&self.context, action, targets.to_vec(), targets.to_vec(), Some(self.metadata.clone())).await.map_err(ProfileRefusal::policy)', final=True)
    follow(profile, "Access::read", 'self.authorize("external_directory", &self.external).await?; self.authorize("memory", &self.read[start..]).await?; '
           'self.authorize("memory_read", &self.read[start..]).await', final=True)
    follow(profile, "Access::reserve", 'self.authorize("memory_write", &self.write).await?;',
           'self.policy.reserve(&self.context, "file_mutation", self.write.clone(), Some(self.metadata.clone())).await.map_err(ProfileRefusal::policy)', final=True)
    follow(profile, "Access::valid", 'if context.cancellation.is_cancelled() {return false;}',
           'self.policy.permissions.evaluate_effective(&context.session_id, Some(&context.agent), &action.into(), target)',
           'self.policy.guardrails.evaluate(', 'skip_review: false', '.is_ok_and(|rule| rule.effect != Effect::Deny)', final=True)
    follow(RESOURCES + "recall/semantic.rs", "Semantic::model_files", 'let dir = self.directory(); std::iter::once(provision::verified_marker(&dir))'
           '.chain(self.config().pin.artifacts.iter().map(move |artifact| dir.join(artifact.name)))', final=True)
    follow(profile, "Access::model", 'let dir = model.directory(); self.target(directory, &dir, &dir, write)?; '
           'for file in model.model_files() {self.target(directory, &dir, &file, write)?;} Ok(())', final=True)
    follow(profile, "Access::file", 'self.target(directory, target.parent().ok_or(Denied)?, target, write)', final=True)
    follow(profile, "Access::target", 'if !target.is_absolute() || target.to_str().is_none() {return Err(Denied);}',
           'if !target.starts_with(directory) {let pattern = path(&boundary.join("*")); '
           'if !self.external.contains(&pattern) {self.external.push(pattern);}}',
           'self.read.push(path(target)); if write {self.write.push(path(target));} Ok(())', adjacent=True, final=True)
    follow(profile, "Memory::control", 'let request = Request::decode(&input)?; current(&context).await?;', 'let active = self.service.semantic().cloned()',
           'let scope = request.scope;', 'let status = blocking(move || service.layout(scope).map_err(|_| Denied)).await?;',
           'if !status.enabled && request.action != Action::Status {return Err(Denied);}',
           'context: context.clone(), policy: self.policy.clone(), metadata, read: vec![path(&status.root), RESOURCE.into()]',
           'access.read(0).await?; current(&context).await?;', 'let preference = blocking(move || Preference::read(&source)).await;',
           'if request.action == Action::Status {let service = self.service.clone(); let value = blocking(move || view(&service, &status, preference.as_ref().ok(), &client))'
           '.await?; current(&context).await?; return output(value).map_err(|_| Unavailable);}',
           'let target = if request.profile == preference.active.model {active.clone()} else {request.profile.open(&data)};',
           'if request.action != Action::Install {ready_for(&request, &preference, &active, &client, &data)?;',
           'access.write.extend([path(&status.root), RESOURCE.into()]);}',
           'Action::Install => {access.write.push(path(&status.root)); access.model(&status.directory, &target, true)?;}',
           'Action::Pause | Action::Resume => {next.paused = request.action == Action::Pause; if preference.paused == next.paused {next = preference.clone();}}',
           'Action::Retry => {access.model(&status.directory, &active, false)?;}',
           'Action::Switch | Action::Reindex => {let candidate = target.generation(next.revision); let revision = scope_key(&candidate, &status);',
           'let vector_path = candidate.vector_path(&revision).ok_or(Unavailable)?; '
           'if vector_path.starts_with(&status.root) || vector_path.starts_with(&status.knowledge_root) {return Err(Denied);}',
           'let checkpoint = candidate.checkpoint_path(&revision).ok_or(Unavailable)?; '
           'for file in [vector_path, checkpoint] {access.file(&status.directory, &file, true)?; access.file(&status.directory, &file.with_added_extension("lock"), true)?;} '
           'access.model(&status.directory, &candidate, false)?;',
           'if let Some(pair) = &request.pair {access.model(&status.directory, &active, false)?; '
           'for proof in pair.paths(&data) {access.file(&status.directory, &proof, false)?;}}',
           'stage = Some(candidate);', 'Action::Rollback => {if next.staged.is_some() {next.staged = None;} else {let previous = next.previous.as_ref().ok_or(NotReady)?;',
           'let model = previous.open(&data); access.model(&status.directory, &model, false)?; if let Some(g) = &previous.generation '
           '{access.file(&status.directory, &model.vector_path(&g.scope).ok_or(Unavailable)?, false)?; '
           'access.file(&status.directory, &model.checkpoint_path(&g.scope).ok_or(Unavailable)?, false)?;}',
           'next.staged = Some(previous.clone());', 'if access.read.len() > 2 {access.read(2).await?;}', 'let reservation = access.reserve().await?; current(&context).await?;',
           'let lock = Arc::new(active.try_control().ok_or(Stale)?);', 'if !verify.valid() {return Err(Denied);}',
           'if service.layout(scope).as_ref() != Ok(&state) || Preference::read(&checked)? != observed {return Err(Stale);}',
           'current(&context).await?; if request.action == Action::Install {let result = Self::install_model(&target).await.map_err(|_| Unavailable)?;',
           'if let Some(candidate) = stage', 'stage.prepare(&service, || !validate.context.cancellation.is_cancelled())',
           'next.staged = Some(Selection {model: request.profile, generation: Some(prepared), evidence: request.pair.clone().or_else(|| preference.active.evidence.clone())});',
           'else if request.action == Action::Rollback && let Some(staged) = next.staged.clone()',
           'if !installed(&target) || staged.generation.as_ref().is_some_and(|g| !g.matches(&target)) {return Err(NotReady);}',
           'current(&context).await?; let service = self.service.clone(); let value = blocking(move || {let _lock = lock; let _reservation = reservation;',
           'if context.cancellation.is_cancelled() {return Err(Cancelled);} if !access.valid() {return Err(Denied);}',
           'let mut receipt = view(&service, &status, Some(&next), &client)?; if preference != next {commit(&client, &preference, &next, Some(&context))?; '
           'active.set_paused(next.paused); if request.action == Action::Retry {active.retry_failed();}}',
           'health.insert("paused".into(), JsonValue::Bool(next.paused));} Ok(receipt)}).await?; output(value).map_err(|_| Unavailable)', final=True)


def check_cue_selection(follow):
    profile = CUE_PROFILE
    semantic = RESOURCES + "recall/semantic.rs"
    follow(profile, "Model::recipe", 'Self::Bge => (Profile::BGE_SMALL, provision::BGE_SMALL)',
           'Self::Multilingual => (Profile::MULTILINGUAL_E5_SMALL, provision::MULTILINGUAL_E5_SMALL)')
    follow(profile, "Preference::read", 'resources::get_kv(&snapshot, &KEY.into())', 'serde_json::from_str(&stringify_json(record.value()))',
           '!preference.active.valid(preference.revision)', 'preference.previous.iter().chain(&preference.staged)', 'Ok(preference)', final=True)
    follow(profile, "Preference::digest", 'client.metadata().database_identity.to_vec()', 'model.space_id().as_bytes()', 'self.encoded()?.as_bytes()', 'Ok(sha256(bytes))', final=True)
    follow(profile, "Preference::output", 'health["profileDigest"] = json!(self.digest(client, model)?); health["restartRequired"] = json!(self.staged.is_some());',
           'health["stagedProfile"] = json!(staged.model.id());', 'health["rollbackProfile"] = json!(previous.model.id());',
           'if self.activation_failed {health["profileFallback"] = json!("activation_failed");} Ok(())', final=True)
    follow(profile, "view", 'service.retrieval_status(status)', 'preference.output(client, model, &mut health)?;',
           'health["profileFallback"] = json!("selection_unavailable");', 'fields.insert("retrieval".into(), parse_json(&health.to_string()).map_err(|_| Unavailable)?);}', 'Ok(value)', final=True)
    follow(profile, "ready_for", 'if request.expected.as_deref() != Some(preference.digest(client, active)?.as_str()) || active.space_id() != expected.space_id() '
           '|| active.cache().revision() != expected.cache().revision() || active.health().paused != preference.paused {return Err(Stale);}',
           'Action::Switch | Action::Reindex if preference.staged.is_some() => Err(Stale)', 'Action::Switch | Action::Reindex if preference.paused => Err(NotReady)',
           'selection.model == request.profile', '_ if request.profile != preference.active.model => Err(Stale)')
    follow(profile, "Pair::valid", 'valid_digest(&self.baseline) && valid_digest(&self.candidate) && self.candidate != self.baseline', final=True)
    follow(profile, "Pair::verify", 'let bytes = approved_file(path)?; if sha256(&bytes) != digest {return Err(NotReady);}',
           'let before = report(&baseline, &self.baseline)?; let after = report(&candidate, &self.candidate)?;',
           'let old = verify_measurement(&before, active)?; let new = verify_measurement(&after, target)?;',
           'if old.max(new) > now || old.abs_diff(new) > DAY_MS as u64 || fresh && now - old.min(new) > DAY_MS * 7 '
           '|| !same_cohort(&before, &after) {return Err(NotReady);}', 'quality(&before, &after)?; Ok(after)', final=True)
    follow(profile, "same_cohort", 'let build = &before["build"]; let positive = |value: &Value| value.as_u64().is_some_and(|n| n > 0); '
           'let target = before.get("target_executable_bytes"); ["version", "os", "arch"].iter().all(|key| {build[*key].as_str().is_some_and(|text| !text.trim().is_empty())}) '
           '&& build["debug_assertions"].is_boolean() && positive(&build["parallelism"]) && positive(&before["benchmark_executable_bytes"]) '
           '&& target.is_some_and(|value| value.is_null() || positive(value)) && target == after.get("target_executable_bytes") '
           '&& before["readiness"]["membership"] == after["readiness"]["membership"] '
           '&& ["build", "benchmark_executable_bytes", "documents", "eligible_documents", "indexed_documents", "unique_chunks", "observations", '
           '"corpus_sha256", "eligible_sha256", "observations_sha256", "passage_membership_sha256"].iter().all(|k| before[*k] == after[*k])', final=True)
    follow(profile, "matches_collection", 'let Ok(expected) = count(report, "unique_chunks") else {return false;}; '
           'if expected == 0 || report["documents"] != all.len() || report["eligible_documents"] != eligible.len() '
           '|| report["corpus_sha256"] != fingerprint(all) || report["eligible_sha256"] != fingerprint(eligible) {return false;}',
           'let mut chunks = BTreeSet::new(); for doc in eligible {let passages = embedding_chunks(doc); if passages.is_empty() {return false;} '
           'chunks.extend(passages.into_iter().map(|(hash, _)| hash)); if chunks.len() as u64 > expected {return false;}}',
           'chunks.len() as u64 == expected && report["passage_membership_sha256"] == sha256(chunks.into_iter().collect::<String>())', adjacent=True, final=True)
    follow(profile, "verify_measurement", 'model.validate_readiness(report).ok_or(NotReady)?;', 'report["variant"] != "real" || report["evidence"] != "local_okf_snapshot"',
           'inference["model"] != profile.model_id || inference["revision"] != pin.revision', 'count(inference, "reopened_chunks")? != chunks', 'Ok(recorded)', final=True)
    follow(profile, "Stage::prepare", 'let changing = self.active.model() != self.target.model();', 'let report = self.pair.map(|pair| pair.verify(self.data, self.active, self.target, true)).transpose()?;',
           'if changing != report.is_some() {return Err(NotReady);}', '.filter(|d| d.lifecycle.eligible(now.timestamp())).cloned()',
           'if eligible.is_empty() || report.as_ref().is_some_and(|report| !matches_collection(report, &all, &eligible)) {return Err(NotReady);}',
           'let (projection, chunks) = self.target.prepare_generation(&scope, &eligible, &still_allowed)', 'report["unique_chunks"] != chunks',
           'collection(self.state, now)? != all || !generation.matches_staged(self.target) {return Err(Stale);}',
           'if let Some(pair) = self.pair {pair.verify(self.data, self.active, self.target, true)?;} Ok(generation)', final=True)
    follow(semantic, "Semantic::install", 'if !self.profile().valid_for(&config.pin)',
           'provision::provision_for(&config.models, &config.pin, config.base_url.as_deref(), self.profile().model_id).await?', 'Ok(directory)', final=True)
    follow(semantic, "Semantic::set_paused", 'self.shared.paused.swap(paused, Ordering::AcqRel)', 'scope.wake_reconciliation();', 'self.shared.notify();', final=True)
    follow(semantic, "Semantic::retry_failed", 'plan.retry_failed();', 'scope.wake_reconciliation();', 'self.warm_if_provisioned(); self.shared.notify();', final=True)
    follow(RESOURCES + "recall/semantic/staging.rs", "Semantic::prepare_generation", 'if !plan.enqueue(&work.cache, &hash, text, self.profile(), BATCH)',
           'if expected.is_empty() || health.entries != expected.len() || health.evictions != 0 || expected.iter().any(|hash| !work.cache.contains(hash))',
           'let seal = work.cache.checkpoint(path)?;',
           'let checkpoint = self.checkpoint_path(revision).ok_or(Error::Busy)?;',
           'if work.cache.checkpoint(checkpoint)? != seal {return Err(Error::Busy);} Ok(seal)', final=True)
    follow(RESOURCES + "recall/vectors.rs", "VectorCache::checkpoint", 'journal.commit(&Changes::new(), Some(&snapshot), self.health().bytes)?;',
           'Self::read_seal(path, self.revision(), self.dimensions, Some(&snapshot))')
    follow(profile, "Generation::matches", 'if self.space != model.space_id() || !valid_digest(&self.scope) {return false;}',
           'self.matches_file(model, model.checkpoint_path(&self.scope))', final=True)
    follow(profile, "Generation::matches_staged", 'self.matches(model) && self.matches_file(model, model.vector_path(&self.scope))', final=True)
    follow(profile, "Generation::matches_file", 'VectorCache::persisted_seal(path, &self.scope, model.profile().dimensions)',
           '.is_some_and(|(projection, chunks)| projection == self.projection && chunks == self.chunks)', final=True)
    follow(profile, "commit", 'let expected = if original.revision == 0 {None} else {Some(parse_json(&original.encoded()?).map_err(|_| Unavailable)?)};',
           'let document = Document::new(parse_json(&next.encoded()?)', 'let owner = caller.cloned(); client.submit(move |tx| {if let Some(context) = owner {',
           'if context.cancellation.is_cancelled() {return Ok(Err(Cancelled));}', 'tx.get::<SessionTable>(&key(context.session_id.as_lossless()))?',
           'if row.time_removed.is_some() || row.time_archived.is_some() || row.revert.is_some() || row.origin.is_some() || row.parent_id.is_some() '
           '|| row.scope.as_str() != Some("bound") || row.agent.as_ref().is_some_and(|agent| agent != &context.agent) {return Ok(Err(Denied));}',
           'let current = tx.get::<KvTable>(&key(&KEY.into()))?; if current.as_ref().map(|record| record.value.value()) != expected.as_ref() {return Ok(Err(Stale));}',
           'resources::set_kv(tx, &KEY.into(), &document, chrono::Utc::now().timestamp_millis())?; Ok(Ok(()))}).and_then(|receipt| receipt.wait()).map_err(|_| Unavailable)?', final=True)
    follow(profile, "Preference::activate", 'let active = self.active.open(data); let Some(staged) = &self.staged else {return Ok(active);};',
           'let target = staged.open(data);', 'pair.verify(data, &active, &target, false).is_ok()', 'g.matches(&target)', '&& target.load_for_activation();',
           'published.staged = None; published.activation_failed = !can_activate; if can_activate {published.active = staged.clone(); published.previous = Some(self.active.clone());}',
           'commit(client, self, &published, None)?; Ok(if can_activate {target} else {active})', final=True)
    follow(profile, "Memory::start_semantic", 'Preference::read(client).and_then(|preference| {preference.activate(data, client)',
           'fallback.disable(); return fallback;', 'model.set_paused(paused); model.warm_if_provisioned(); model', final=True)
    follow(RUNTIME + "production/globals.rs", "Globals::semantic", 'ycoding_core::exec::spawn_blocking(move || {ycoding_core::tools::builtin::memory::Memory::start_semantic(&client, &data)})')
    follow(RUNTIME + "production.rs", "Core::production_registered", 'let semantic = globals::Globals::semantic(client.clone(), &production).await?;',
           'globals::Globals::start_with_catalog(', 'composition, accounts, catalog, &global, semantic)')
    follow(RUNTIME + "production.rs", "Factory::compose_started", 'let semantic = self.globals.semantic.clone();', 'memory::Service::new(memory_options)', '.with_semantic(semantic.clone())')


def check_cue_profile_sources(sources):
    errors = ["missing Cue profile source: " + path for path in CUE_PROFILE_PATHS if not sources.get(path)]
    if errors:
        return errors
    follow = source_bindings(sources, errors)
    check_cue_wire(sources, errors)
    check_cue_dispatch(follow)
    check_cue_control(sources, follow, errors)
    check_cue_selection(follow)
    return errors


def settings(inventory: Inventory):
    path = RESOURCES + "config/validation.rs"
    inventory.require(RESOURCES + "config/mod.rs", "validation::recover(input, target)")
    inventory.require(path, "match inspect(&input, ROOT, &JsonPath::default())")
    shapes = dict(re.findall(r"const (\w+): Shape =\s*(.*?);", production(read(path)), re.S))
    special = {"Shape::Dots": "DOTS", "Shape::McpServer": "MCP_SERVER", "Shape::McpTimeout": "TIMEOUT",
               "Shape::Selection": "MODEL_EXPLICIT", "Shape::Fallbacks": "Shape::Record(&Shape::Selection)"}
    for key, name in special.items():
        inventory.require(path, key + " =>", "inspect(value, " + name if key != "Shape::Fallbacks" else "inspect(entry, Shape::Selection,")
    paths = set()
    visited = set()
    menus = defaultdict(set)
    instructions = literals(block(RESOURCES + "config/capabilities.rs", "const BUILTIN_INSTRUCTIONS:"))

    def walk(prefix, expression):
        expression = expression.strip().lstrip("&")
        if expression in shapes:
            if expression in visited:
                raise ValueError(f"recursive configuration shape: {expression}")
            visited.add(expression)
            walk(prefix, shapes[expression])
            visited.remove(expression)
            return
        if expression in special:
            walk(prefix, special[expression])
            return
        constructor, _, body = expression.partition("(")
        if constructor in {"Shape::Record", "Shape::Array"}:
            walk(prefix + (".*" if constructor == "Shape::Record" else "[]"), body[:-1].rstrip(", \n"))
        elif constructor in {"Shape::Object", "Shape::Union"}:
            for item in arguments(body.strip()[2:-2]):
                if constructor == "Shape::Union":
                    walk(prefix, item)
                    continue
                field = re.fullmatch(r'(?:required|optional)\(\s*"([^"\n]+)",\s*(.*?)\s*,?\s*\)', item, re.S)
                if not field:
                    raise ValueError(f"unrecognised field shape under {prefix}: {item[:80]}")
                name, shape = field.groups()
                key = prefix + "." + name if prefix else name
                paths.add(key)
                walk(key, shape)
        elif constructor == "Shape::Enum":
            choices = instructions if body == "super::capabilities::BUILTIN_INSTRUCTIONS)" else literals(body)
            if not choices or len(choices) != len(set(choices)):
                raise ValueError("invalid setting choices: " + prefix)
            menus[prefix].update(choices)
        elif constructor not in {"Shape::" + name for name in ("Bool", "Int", "Json", "Finite", "True", "False", "String",
                                                              "Unknown", "Nonblank", "Nonempty", "Color", "MemoryLimit",
                                                              "DotsName", "SandboxPath")}:
            raise ValueError(f"unmapped setting structure under {prefix}: {constructor}")

    walk("", "ROOT")
    harness = CORE + "session/harness_config.rs"
    limits = {
        "mode": ("dispatch.rs#execute",), "steps": ("dispatch.rs#execute",), "max_depth": ("dispatch.rs#execute",),
        "max_attempts": ("dispatch.rs#execute", "budget.rs#reserve_batch"),
        "max_concurrency": ("dispatch.rs#batch", "budget.rs#reserve_batch"), "min_signals": ("dispatch.rs#execute",),
        "max_tokens": ("dispatch.rs#execute", "budget.rs#reserve_batch"), "max_cost_microusd": ("budget.rs#reserve_batch",),
        "max_latency_ms": ("budget.rs#reserve_inner",), "recall_limit": ("evidence.rs#prior",),
        "max_items": ("plan.rs#system",), "max_item_bytes": ("plan.rs#system",),
    }
    declared = set(re.findall(r'pub (\w+):', block(CORE + "session/refinement.rs", "struct Limits {", "\n}")))
    inventory.errors += compare(declared, limits.keys(), "trial limit consumers")
    inventory.errors += compare({key.rsplit(".", 1)[-1] for key in paths if key.startswith("harness.")},
                                declared | {"enabled", "trials", "ceiling", "agents", "skills", "scripts", "plugins"}, "trial setting fields")
    inventory.errors += compare(menus["harness.mode"], {name.lower() for name in variants(CORE + "session/refinement.rs", "Mode")},
                                "trial modes")
    for name in variants(CORE + "session/refinement.rs", "Mode"):
        inventory.require(harness, f'Some("{name.lower()}") => Ok(Mode::{name})')
    inventory.require(harness, "let mut opted_in = false", "for (fields, trusted) in trial_documents(configuration)", 'flag("trials")?',
                      "let directory = &configuration.roots().config", "position(|entry| matches!(entry, Entry::Directory(path) if path == directory))",
                      "let trusted = index < end && path.as_ref().is_some_and(|path| global(directory, path)); Some((fields, trusted))",
                      "!directory.is_absolute() || path.parent() != Some(directory)", 'Some("ycoding.json" | "ycoding.jsonc")',
                      "(directory.symlink_metadata(), path.symlink_metadata())", "!parent.is_dir() || !file.is_file()",
                      "file.nlink() != 1", "m.uid() != uid || m.mode() & 0o022 != 0", "enabled = next && (trusted || enabled)",
                      "opted_in = next && (trusted || opted_in)", "!enabled || !opted_in || limits.mode == Mode::Disabled",
                      'if name == "min_signals" {current.max(next)} else {current.min(next)}', "review_only.push(key)")
    for trigger in sorted(paths):
        name = trigger.replace(".*", "").replace("[]", "_item").replace("$schema", "schema")
        owner = path + "#ROOT"
        applicability = "Valid applicable configuration layer; field and enclosing scope admitted"
        if trigger.startswith("harness."):
            owner += " → " + harness + "#trial_documents → " + harness + "#trial"
            ingredient = trigger.split(".")[-1]
            inventory.require(harness, '"' + ingredient + '"')
            if ingredient in limits:
                if ingredient != "mode":
                    source = "ceiling" if trigger.startswith("harness.ceiling.") else "fields"
                    inventory.require(harness, f'{source}, "{ingredient}", limits.{ingredient}')
                for site in limits[ingredient]:
                    owner += " → " + REFINEMENT + site
                    file, method = site.split("#")
                    consumer = production(block(REFINEMENT + file, "fn " + method + "(", "\n    }"))
                    if not re.search(r'\blimits\.' + ingredient + r'\b', consumer):
                        inventory.errors.append(f"unconsumed trial limit: {trigger} at {site}")
            applicability = "Trial limits require trusted global settings; other layers may only constrain the trial"
            if ingredient in {"enabled", "mode"}:
                owner += ";" + harness + "#resolve"
                applicability = ("Normal guidance is off by default; false also disables trials" if ingredient == "enabled" else
                                 "Explicit trials default to sequential; a mode alone enables neither guidance nor trials")
            if ingredient == "trials":
                applicability = "Off by default; requires trusted global opt-in and explicit invocation; no automatic promotion"
            if ingredient in {"agents", "skills", "scripts", "plugins"}:
                applicability = "Review-only ceiling; no resource changes granted"
        inventory.add("setting", name, "Configuration · " + trigger, trigger, owner, "setting", applicability, "runtime", coverage="unknown")
    for trigger, choices in menus.items():
        name = trigger.replace(".*", "").replace("[]", "_item")
        for choice in choices:
            label = trigger + " = " + choice
            applicability = "Accepted selector; use effective configuration to verify behavior"
            if trigger == "harness.mode" and choice == "adaptive":
                applicability = "Explicit trusted trial mode only; does not opt in, activate lessons or promote guidance"
            inventory.add("setting_value", name + "." + choice, "Configuration choice · " + label, label, path + "#ROOT",
                          "setting", applicability, "runtime", coverage="unknown")
    path = RESOURCES + "config/capabilities.rs"
    for name in instructions:
        inventory.add("instruction", name, "Built-in instruction · " + name, name,
                      path + "#BUILTIN_INSTRUCTIONS", "guidance", "Built-in instructions enabled and selector matches", "runtime")
    path = CORE + "extension/capabilities.rs"
    selectable = set(literals(block(path, "const DISABLEABLE:")))
    registered = set()
    for stage in ("PRE", "POST"):
        for name in literals(block(path, f"const {stage}:")):
            registered.add(name)
            rule = "selectable" if name in selectable else "fixed"
            inventory.add("extension", name.removeprefix("ycoding."), "Extension · " + name, name,
                          path + "#" + stage, "extension", f"{stage} registry; {rule}; dependent service available",
                          "runtime", coverage="unknown")
    inventory.errors += compare(selectable, selectable & registered, "selectable extensions")
    inventory.require(CORE + "extension/plugin.rs", "fn resolve_builtins(", "fn builtins_from_enabled(",
                      "capabilities::PRE.iter().chain(capabilities::POST)", "capabilities::DISABLEABLE.contains(&text)")


def launch_settings(inventory):
    launch = RUNTIME + "launch.rs"
    parse = production(block(launch, "fn parse_launch(", "\n}"))
    roots = RESOURCES + "config/roots.rs"
    load = block(launch, "fn prepare_launch(", "\n}")
    inventory.require(launch, "config::Roots::runtime(&home, &temp, &environment)", "config::LoadOptions {", "models_dev::Options {",
                      "select_storage(&channel, &roots, database.as_deref(),", 'key != "YCODING_PASSWORD" && key != "YCODING_SERVER_PASSWORD"')
    inventory.require(TUI + "launch.rs", '["YCODING_PASSWORD", "YCODING_SERVER_PASSWORD"]')
    inventory.require(DESKTOP + "connection.rs", '["YCODING_PASSWORD", "YCODING_SERVER_PASSWORD"]')
    names = set(literals(block(launch, "let environment = [", "]"))) - {"YCODING_TEST_HOME"}
    paths = set(re.findall(r'"(XDG_\w+|YCODING_CONFIG_DIR)"', block(roots, "fn runtime(", "\n    }")))
    values = set(re.findall(r'\.get\("(YCODING_\w+)"\)', load))
    inventory.errors += compare(names, paths | values, "launch configuration and catalog selectors")
    aliases = {"YCODING_CONFIG_PROJECT_DISABLE": ["YCODING_DISABLE_PROJECT_CONFIG"], "YCODING_PASSWORD": ["YCODING_SERVER_PASSWORD"],
               "YCODING_ENABLE_EXA": ["YCODING_EXPERIMENTAL", "YCODING_EXPERIMENTAL_EXA"],
               "YCODING_ENABLE_PARALLEL": ["YCODING_EXPERIMENTAL_PARALLEL"], "YCODING_EDITOR_SSE_PORT": ["CLAUDE_CODE_SSE_PORT"]}
    runtime = set(re.findall(r'\benv\("(YCODING_\w+)"\)', parse)) - {"YCODING_VERSION", "YCODING_CHANNEL", "YCODING_SERVICE_STARTUP_ERROR_FILE"}
    inventory.require(launch, '.get("YCODING_CONFIG_PROJECT_DISABLE").or_else(|| config.environment.get("YCODING_DISABLE_PROJECT_CONFIG"))',
                      'env("YCODING_PASSWORD").filter(|value| !value.is_empty()).or_else(|| env("YCODING_SERVER_PASSWORD")')
    details = {"YCODING_PASSWORD": "Explicit or private server only; managed service uses its own configuration",
               "YCODING_REPAIR_SETTINGS": "Repair launch only; private in-memory store",
               "YCODING_DISABLE_CHANNEL_DB": "Channel storage selection when no explicit store overrides it"}
    for name in (names | runtime) - {"YCODING_DISABLE_PROJECT_CONFIG", "YCODING_SERVER_PASSWORD"}:
        owner = launch + "#parse_launch"
        if name in paths:
            owner += " → " + roots + "#runtime"
        if name in values:
            owner += " → " + launch + "#prepare_launch"
        inventory.add("environment", name, "Environment · " + name, name, owner, "setting",
                      details.get(name, "Applicable launch layer, nonempty process setting"), "runtime", aliases.get(name, ()), "unknown")
    config = block(launch, "let service_config = if mode == Mode::Service", "let password_generated =")
    inventory.require(launch, "read_service_config(&config_dir.join(service_filename(&channel)))")
    service = set(re.findall(r'json_(?:string|u16)\(value, "(\w+)"\)', config))
    inventory.errors += compare(set(literals(block(launch, "fn read_service_config(", "\n}"))), service, "managed service configuration")
    for field in service:
        inventory.add("runtime.service_config", field, "Managed service · " + field, field, launch + "#read_service_config → " + launch + "#parse_launch",
                      "setting", "Managed runtime only; valid channel file and no overriding argument", "runtime", coverage="unknown")
    inventory.require(RUNTIME + "production/tools.rs", "websearch::Config::from_environment(&factory.options.env)")
    inventory.require(BUILTIN + "websearch.rs", "select_provider(context.session_id.as_lossless(), &self.config)", "configuration.capabilities.websearch_provider")
    inventory.require("apps/client/src/driver.rs", "witness: witness::from_environment()", "witness.opened()", "witness.sent(", "witness.closed()")
    inventory.require(TUI + "session.rs", "ycoding_client::editor_socket::run(", "ycoding_client::editor::zed_selection(")
    inventory.require(DESKTOP + "inspector.rs", "editor_socket::run(", "zed_selection(")
    inventory.require(CORE + "observability/mod.rs", "config::minimum(", "otlp::Exporter::new(")
    selection = [
        (TUI + "ink.rs", "depth", "NO_COLOR COLORTERM TERM", "Terminal color detection", "TUI"),
        (TUI + "updates.rs", "perform", "YCODING_DISABLE_AUTOUPDATE", "Automatic checks only, not manual update", "TUI"),
        ("apps/client/src/driver/witness.rs", "from_environment", "YCODING_SEND_WITNESS", "Native client diagnostics, opt-in new file only", "native"),
        ("apps/client/src/editor.rs", "zed_selection", "YCODING_ZED_DB", "Zed selection lookup, matching workspace", "TUI,Desktop"),
        ("apps/client/src/editor_socket.rs", "connection", "YCODING_EDITOR_SSE_PORT", "Loopback editor connection on a valid port", "TUI,Desktop"),
        (CORE + "observability/mod.rs", "start", "YCODING_LOG_LEVEL YCODING_PRINT_LOGS", "Process diagnostic logging", "runtime"),
        (CORE + "observability/otlp.rs", "new", "YCODING_CLIENT OTEL_EXPORTER_OTLP_ENDPOINT OTEL_EXPORTER_OTLP_HEADERS OTEL_RESOURCE_ATTRIBUTES",
         "Existing optional exporter and persistent logging; not machine-local latency", "runtime"),
        (BUILTIN + "websearch.rs", "from_environment", "YCODING_WEBSEARCH_PROVIDER YCODING_ENABLE_EXA YCODING_ENABLE_PARALLEL",
         "No pinned web search capability overrides the provider", "runner"),
        (RESOURCES + "auth/claude/adapter.rs", "locate", "YCODING_CLAUDE_AGENT_ACP YCODING_CLAUDE_EXECUTABLE",
         "Unix Claude agent discovery with a compatible executable", "runtime"),
    ]
    for path, function, keys, scope, clients in selection:
        for name in keys.split():
            names = aliases.get(name, ())
            inventory.require(path, "fn " + function + "(", *(f'"{key}"' for key in (name, *names)))
            inventory.add("environment", name, "Environment · " + name, name, path + "#" + function, "setting", scope, clients, names, "unknown")
    auth = RESOURCES + "auth/builtin.rs"
    providers = RESOURCES + "model/providers.rs"
    inventory.require(auth, "integration::Method::Env(", "names: vec![name.into()]")
    inventory.require(providers, "vendor_env(family).and_then(|name| self.environment.get(name)")
    bindings = defaultdict(list)
    for path, function in [(auth, "register"), (providers, "vendor_env"), (BUILTIN + "websearch.rs", "from_environment")]:
        for name in set(re.findall(r'"(\w+_API_KEY)"', production(read(path)))):
            bindings[name].append(path + "#" + function)
    for name, owners in bindings.items():
        inventory.add("environment", name, "Provider environment · " + name, name, ";".join(owners), "setting",
                      "Eligible provider and permitted authentication path; variable name only", "runtime", coverage="unknown")


def installation(inventory):
    script = "script/install.sh"
    update = TUI + "launch/unix/update.rs"
    app = DESKTOP + "application.rs"
    cli = DESKTOP + "updates/cli.rs"
    install = DESKTOP + "updates/install.rs"
    source = read(script)
    inventory.require(update, 'include_str!("../../../../../script/install.sh")', 'command.arg("-c").arg(INSTALLER)',
                      'std::env::var_os("YCODING_DESKTOP_APP")', 'installer(version, None, &["--check"])',
                      'installer(None, None, &["--repair-chrome-host"])', 'installer(None, desktop, &["--cleanup-rollback"])')
    inventory.require(cli, 'include_str!("../../../../script/install.sh")', '"--cli-only", "--defer-rollback-cleanup"',
                      '"--cleanup-rollback"', '.env("YCODING_EXPECTED_RUNTIME_SHA256", runtime_sha256)',
                      '.env("YCODING_EXPECTED_CLI_SHA256", cli_sha256)')
    inventory.require(app, "crate::updates::check(APP_VERSION)", "crate::updates::recorded_install(", "crate::updates::replaced_bundle(",
                      "crate::updates::finish_abandoned_install(", "crate::updates::cleanup_verified_rollback(")
    inventory.require(install, "Bundle::new(installed, current).verify().await?", "super::staging::stage(installed, &assets)",
                      "atomic_exchange, super::cli::install,", "super::cli::finish_install(current, runtime.sha256())",
                      "cleanup_desktop_rollback_manifest(&installed, &current, &runtime_sha256)", "super::cli::cleanup_rollback,")
    options = {
        "check": ("read", "Compare installed release and selected version without replacing files"),
        "cli_only": ("mutation", "Install the terminal and its runtime without replacing Desktop"),
        "replace_bun": ("mutation", "Explicit migration of a legacy installation; not a pinned update"),
        "repair_chrome_host": ("recovery", "Standalone macOS repair for an existing verified host"),
        "defer_rollback_cleanup": ("command", "Accepted by the installer; no independent cleanup delay is inferred"),
        "cleanup_rollback": ("recovery", "Standalone cleanup of verified rollback artifacts after commit"),
    }
    flags = re.findall(r'^    (--[a-z-]+)\) (\w+)=', block(script, 'case "$1" in', '\n  esac'), re.M)
    inventory.errors += compare(set(options), {key for _, key in flags}, "installer options")
    for flag, key in flags:
        if snake(flag) != key or '$' + key not in source:
            inventory.errors.append("unbound installer option: " + flag)
        contract, scope = options[key]
        inventory.add("installer.option", key, "Installer · " + flag, flag, script + "#" + flag, contract, scope, "installer",
                      ["YCODING_REPLACE_BUN"] if key == "replace_bun" else ())
    inventory.add("environment", "YCODING_DESKTOP_APP", "Environment · YCODING_DESKTOP_APP", "YCODING_DESKTOP_APP",
                  update + "#installed → " + script + "#YCODING_DESKTOP_APP", "setting", "macOS Desktop location for installation and updates",
                  "installer,CLI", coverage="unknown")
    selectors = {"YCODING_VERSION", "YCODING_EXPECTED_CLI_SHA256", "YCODING_EXPECTED_RUNTIME_SHA256", "YCODING_CLEANUP_REPORT", "YCODING_PROGRESS"}
    inventory.errors += compare(selectors | {"YCODING_REPLACE_BUN", "YCODING_DESKTOP_APP"},
                                set(re.findall(r'\$\{?(YCODING_\w+)', source)), "installer selectors")
    for name in selectors:
        inventory.add("installer.selector", name, "Installer · " + name, name, script + "#" + name, "setting",
                      "Install or cleanup process input; only the selector name is mapped", "installer", coverage="unknown")
    for name, trigger, method, contract, edge in [
        ("install", "Install YCoding", "install_launcher", "mutation", 'transaction_move "$candidate" "$install_dir/ycoding"'),
        ("select", "Select a stable release", "stable_rust_version", "read", 'version=$(stable_rust_version "$temporary/releases")'),
        ("verify", "Verify a release archive", "fetch_verified", "safeguard", 'fetch_verified "$asset"'),
        ("resume", "Resume an interrupted install", "interrupted_native_install", "recovery", 'elif interrupted_native_install; then'),
        ("rollback", "Restore a failed replacement", "cleanup", "recovery", "trap cleanup 0"),
        ("receipt", "Commit the release receipt", "transaction_move", "mutation", 'transaction_move "$receipt_candidate" "$receipt"'),
        ("register", "Register Chrome host", "register_chrome_host", "mutation", 'register_chrome_host "$install_dir/ycoding-chrome-host"'),
        ("retain", "Record rollback artifacts", "write_rollback_manifest", "recovery", "write_rollback_manifest || :"),
    ]:
        if "\n" + method + "() {" not in source or edge not in source:
            inventory.errors.append("missing installation path: " + name)
        inventory.add("installer", name, "Installer · " + trigger, trigger, script + "#" + method, contract,
                      "Applicable target, signed release and matching local install state", "installer", coverage="unknown")
    for name, trigger, file, method in [("check", "Check for a release", "updates.rs", "check"),
                                        ("install", "Install Desktop update", "updates.rs", "recorded_install"),
                                        ("detect", "Detect replaced Desktop bundle", "updates.rs", "replaced_bundle"),
                                        ("finish", "Finish interrupted terminal update", "updates/cli.rs", "finish_install"),
                                        ("cleanup", "Remove verified rollback artifacts", "updates/cli.rs", "cleanup_rollback")]:
        inventory.require(DESKTOP + file, "fn " + method + "(")
        origin = {"detect": "watch_bundle", "install": "begin_update_install"}.get(name, "window_loop")
        inventory.require(app, "fn " + origin + "(")
        inventory.add("desktop.update", name, "Desktop · " + trigger, trigger, app + "#" + origin + " → " + DESKTOP + file + "#" + method,
                      "recovery" if name in {"finish", "cleanup"} else "journey", "Supported native build with matching release state", "Desktop")


def arguments(body: str):
    depth = start = 0
    for match in re.finditer(r'"(?:[^"\\]|\\.)*"|[\[\](),]', body):
        token = match[0]
        if token in ("(", "["):
            depth += 1
        elif token in (")", "]"):
            depth -= 1
        elif token == "," and not depth:
            yield body[start:match.start()].strip()
            start = match.end()
    if depth:
        raise ValueError("unbalanced registry expression")
    if body[start:].strip():
        yield body[start:].strip()


def schema_actions(schema, field):
    prop = schema.get("properties", {}).get(field, {})
    values = set(prop.get("enum", []))
    if "const" in prop:
        values.add(prop["const"])
    for combinator in ("oneOf", "anyOf", "allOf"):
        for child in schema.get(combinator, []):
            values.update(schema_actions(child, field))
    return values


def tools(inventory: Inventory):
    path = RUNTIME + "production/tools.rs"
    rows = block(path, "let mut entries:", "let registration")
    names = {name: path + "#compose" for name in re.findall(r'\(\s*"(\w+)"\.into\(\),', rows)}
    inventory.require(path, "project::NAME.into()", ".register(entries, registry::Options::direct())")
    path = CORE + "tools/context/consumers.rs"
    entries = block(path, "pub fn entries(self)", "pub struct ControlTools")
    names.update({name: path + "#SessionTools" for name in re.findall(r'\(\s*"(\w+)"\.into\(\),', entries)})
    for path in (BUILTIN + "project.rs", CORE + "meeting/history.rs", CORE + "meeting/tool.rs"):
        names[one(r'const NAME: &str = "(\w+)"', read(path))] = path + "#NAME"
    path = CORE + "tools/registry/mod.rs"
    inventory.require(path, 'definitions.push(entry.tool.definition("execute"))', 'builtin::execute::Execute::new(')
    names["execute"] = path + "#materialize_for_provider"
    inventory.require(RUNTIME + "production.rs", "tools.clone().entries()", "meeting::history::register(",
                      "meeting::tool::register(", "register_builtin_ycoding_app(", "tools::compose(")
    path = RUNTIME + "production/standalone.rs"
    standalone = set(re.findall(r'\(\s*"(\w+)",\s*Arc::new', block(path, "let tools: Vec<", "let registration")))
    inventory.errors += compare(standalone, names.keys() & standalone, "standalone tools")
    for name, owner in sorted(names.items()):
        scope = "Session; exposed by registry and policy"
        clients = "runner"
        if name in standalone:
            scope += "; also standalone"
        elif name in MEDIA_TOOLS:
            owner, scope, clients = MEDIA_GATE, MEDIA_TOOL_SCOPE, "runner,Code Mode"
        elif name in ("meeting", "meeting_history"):
            scope += "; meeting services available"
        elif name == "execute":
            scope += "; nonempty Code Mode catalog"
        inventory.add("tool", name, "Tool · " + name, name, owner, "tool", scope, clients, coverage="instrumented")
    schemas = {Path(path).name.split(".")[0].replace("-", "_"): path for path in source_files(BUILTIN, "*.tool.json")}
    schemas["memory"] = BUILTIN + "memory.input-schema.json"
    inventory.errors += compare(set(schemas) - {"browser", "computer"}, set(names) & set(schemas), "tool schemas")
    for name in sorted(set(names) & set(schemas)):
        path = schemas[name]
        payload = json.loads(read(path))
        schema = payload.get("inputSchema", payload)
        for field in ("action", "operation"):
            for action in schema_actions(schema, field):
                tool_action(inventory, name, action, path + "#" + field, field)
        if name == "decision":
            questions = schema["properties"]["request"]["properties"]["questions"]["items"]
            for action in schema_actions(questions, "type"):
                tool_action(inventory, name, action, path + "#questions")
        if name == "interaction":
            definitions = schema["$defs"]
            for kind, action_schema in definitions.items():
                if kind.endswith("Action"):
                    for action in schema_actions(action_schema, "type"):
                        platform = kind.split(".")[-1].removesuffix("Action").lower()
                        tool_action(inventory, name, platform + "." + action, path + "#" + kind)
            controls = {"mode": ("Request", schema_actions(definitions["Interaction.Request"], "mode")),
                        "overlay": ("Overlay", schema_actions(definitions["Interaction.Overlay"], "kind")),
                        "run": ("ScriptMode", definitions["Interaction.ScriptMode"]["enum"])}
            for facet, (definition, choices) in controls.items():
                for choice in choices:
                    tool_action(inventory, name, facet + "." + choice, path + "#Interaction." + definition)
    for tool, folder in (("image_gen", IMAGE), ("video_gen", VIDEO)):
        source = folder + "input.rs"
        body = production(block(source, "fn decode(", "\n}"))
        if tool == "image_gen":
            actions = set(re.findall(r'Some\("(\w+)"\) => Operation::', body))
            inventory.errors += compare({snake(name) for name in variants(source, "Operation")}, actions, "image operations")
        else:
            operations = body.partition("match operation {")[2].partition("\n    }")[0]
            actions = {name for arm in re.findall(r'^        ("\w+"(?: \| "\w+")*) =>', operations, re.M) for name in literals(arm)}
            inventory.require(source, 'value @ ("auto" | "flow") => value', '"acp" => { return Err(Failure::message(',
                              "settings: settings(operation, fields)?", "inputs: inputs(operation, fields)?")
        inventory.errors += compare(actions, {item.trigger.split()[-1] for key, item in inventory.features.items()
                                              if key.startswith("action." + tool + ".")}, tool + " operation schema")
    path = BUILTIN + "worktree.rs"
    for action in set(re.findall(r'"action":\{"type":"string","const":"(\w+)"', block(path, "input_schema:", "output_schema:"))):
        tool_action(inventory, "worktree", action, path + "#definition", "action")
    path = CORE + "meeting/tool.rs"
    for action in literals(one(r'"enum": \[([^\]]+)\]', block(path, "fn input_schema()", "async fn run_action"))):
        tool_action(inventory, "meeting", action, path + "#input_schema", "action")
    path = CORE + "lsp/catalog.rs"
    for name in re.findall(r'\bbuiltin\(\s*"([^"]+)"', block(path, "fn builtins()", "\n}")):
        inventory.add("lsp", name, "Language server · " + name, name, path + "#builtins", "tool",
                      "Matching file and installed server allowed for this Location", "runner")


def tool_action(inventory, name, action, owner, field=None):
    trigger = name + " " + action
    tracked = field is not None and name in TOOL_FIELDS.get(field, ()) and "." not in action
    if field is not None and not tracked:
        inventory.errors.append(f"unmapped tool discriminator: {trigger} ({field})")
    scope = "Authorized " + name + " call with matching discriminator"
    if tracked:
        if name in MEDIA_TOOLS:
            folder = BUILTIN + name + "/"
            owner = MEDIA_GATE + " → " + owner + " → " + folder + "input.rs#decode → " + folder + "mod.rs#settle"
        elif name == "meeting":
            owner += " → " + CORE + "meeting/tool.rs#run_action"
        else:
            owner += " → " + BUILTIN + name + ".rs#settle"
        owner += ";" + CORE + "usage_view.rs#Service::prepare;" + ";".join(
            FEATURE + "outcomes.rs#" + symbol for symbol in ("Projection::message", "Outcomes::tool", "action_id", "Outcomes::append"))
        scope = f"Retained assistant {name} call with exact top-level input.{field}; nested calls require a settled ID; bounded report may omit subsets"
    if name in MEDIA_TOOLS:
        scope = MEDIA_TOOL_SCOPE + ". " + scope
    inventory.add("action." + name, action, "Tool action · " + trigger, trigger, owner, "tool", scope, "runner,Code Mode" if name in MEDIA_TOOLS else "runner",
                  coverage="instrumented" if tracked else "uninstrumented")


def resources(inventory: Inventory):
    path = RESOURCES + "agent/prompts.rs"
    for kind, family, label in [("SEEDS", "prompt", "System prompt"), ("ROLE_SEEDS", "agent", "Agent")]:
        for name in re.findall(r'\(\s*"([^"/]+)\.md"', block(path, "const " + kind + ":")):
            inventory.require(RESOURCES + "agent/builtin.rs", '"' + name + ('.md"' if kind == "SEEDS" else '"'))
            inventory.add(family, name, label + " · " + name, name, path + "#" + kind,
                          "guidance", "Resolved role and Session scope select this resource", "runner")
    path = CORE + "session/generate.rs"
    for name in re.findall(r'\(\s*"([^"/]+)\.md"', block(path, "const SYSTEM_PROMPT_SEEDS:")):
        inventory.add("prompt.family", name, "Model prompt · " + name, name, path + "#SYSTEM_PROMPT_SEEDS",
                      "guidance", "Selected model family; corresponding prompt enabled", "runner")
    path = RESOURCES + "skill/builtin.rs"
    for name in re.findall(r'include_str!\("bundled/([^/]+)/SKILL.md"\)', block(path, "const DOCUMENTS:")):
        document = RESOURCES + f"skill/bundled/{name}/SKILL.md"
        if not re.search(r'^name:\s*[\'\"]?' + re.escape(name) + r'[\'\"]?\s*$', read(document), re.M):
            inventory.errors.append(f"unmatched built-in skill: {document}")
        inventory.add("skill", name, "Bundled skill · " + name, "$" + name, path + "#DOCUMENTS",
                      "guidance", "Skill catalog permits activation", CLIENTS + ",runner")
    path = RESOURCES + "command/mod.rs"
    for name, file in re.findall(r'\(\s*"([\w:-]+)(?:\.md)?",\s*include_str!\("([^"]+)"\)', read(path)):
        if not (ROOT / path).parent.joinpath(file).is_file():
            inventory.errors.append(f"missing command source: {name}")
        inventory.add("command", name.replace(":", "."), "Command · /" + name, "/" + name,
                      path + "#" + file, "guidance", "Command resolved in active catalog", CLIENTS + ",CLI")
    path = RESOURCES + "decision/workflows.rs"
    for symbol, name in re.findall(r'pub const (\w+): &str = "([\w.]+)"', production(read(path))):
        inventory.add("decision.workflow", name, "Decision · " + name, name, path + "#" + symbol,
                      "decision", "Workflow has eligible inputs and decision route", "runtime", coverage="unknown")
    path = CORE + "tools/policy/reviewer.rs"
    reviewers = {"permission": "tools/policy/permissions", "guardrail": "process/guardrails/service",
                 "form": "tools/policy/forms", "question": "tools/policy/questions", "child_question": "session/orchestration/service"}
    inventory.errors += compare(set(re.findall(r'async fn review_(\w+)\(', production(read(path)))), reviewers.keys(),
                                "Decision review entry points")
    for name, caller in reviewers.items():
        method = "review_" + name
        inventory.require(CORE + caller + ".rs", "reviewer::" + method + "(")
        body = production(block(path, "fn " + method + "(", "\n}"))
        components = re.findall(r'"((?:auto|approve_for_me)\.\w+)"', body.partition("component:")[2].partition("state,")[0])
        if not components or ".evaluate(decision_request, session_id, cancellation)" not in body:
            inventory.errors.append("missing Decision request for " + method)
        for component in components:
            inventory.add("decision.workflow", component, "Decision · " + component, component,
                          CORE + caller + ".rs#" + method + " → " + path + "#" + method, "decision",
                          "Matching delegated review and scope; decision cannot widen a deny or ceiling", "runtime", coverage="unknown")
    path = RESOURCES + "decision/operations.rs"
    for name in variants(path, "Operation"):
        inventory.require(path, "Self::" + name)
        inventory.add("decision.operation", name, "Decision · " + name, name, path + "#Operation", "decision",
                      "Typed question can express this operation", "runtime", coverage="unknown")
    path = CORE + "harness/signal.rs"
    for name in re.findall(r'Self::\w+ => "([\w-]+)"', block(path, "impl Kind {", "\n}")):
        inventory.add("harness.signal", name, "Harness² signal · " + name, name, path + "#Kind", "guidance",
                      "Eligible scoped signal; never a grant", "runtime", coverage="unknown")


def integrations(inventory, operations):
    catalog = MCP + "catalog.rs"
    directory = one(r'const DIRECTORY: &str = "(\w+)"', read(catalog))
    inventory.require(catalog, ".chain(DIRECT_ROWS)", "descriptor.diagnostic_name == operation")
    inventory.require(MCP + "direct.rs", 'spec.tool.name != "session_create"', "spec.tool.name == catalog::DIRECTORY",
                      'definitions.extend(native::definitions())')
    inventory.require(DOTS + "direct_mcp.rs", "mcp::DirectControls::definitions()", "LocalDirectTools::all_definitions()",
                      "definitions.extend(dot_events::definitions_for(", "definitions.extend(dot_projects::definitions())",
                      "extra.push(dot_events::delegation::definition())", 'namespace: Some("ycoding_app".into())',
                      'Some("session_tools_list" | "session_tool_call")', 'codemode: true')
    direct = "Direct MCP,Code Mode"
    for registry in ("ROWS", "DIRECT_ROWS"):
        body = block(catalog, "const " + registry + ":")
        for item in arguments(body.split("= &[", 1)[1]):
            row = list(arguments(item[1:-1]))
            if len(row) != 4:
                raise ValueError(f"unknown MCP catalog row in {registry}")
            name = directory if row[0] == "DIRECTORY" else one(r'"(\w+)"', row[0])
            channels = direct if registry == "DIRECT_ROWS" else "Relay MCP," + direct
            if name == directory:
                scope, channels = "Authorized existing directory", "Relay MCP"
            else:
                op = one(r'Some\("([\w.-]+)"\)', row[1])
                if op not in operations:
                    inventory.errors.append(f"obsolete MCP operation {op}: {name}")
                scope = "Authorized " + op + " target"
                if name == "session_create":
                    scope += "; direct uses admitted directory; relay uses workspace"
            inventory.add("mcp.control", name, "MCP · " + name, name, catalog + "#" + registry,
                          "mcp", scope, channels)
    path = MCP + "direct/native.rs"
    for name in re.findall(r'\(\s*"(\w+)"', block(path, "const CONTROLS:")):
        inventory.add("mcp.control", name, "MCP · " + name, name, path + "#CONTROLS",
                      "mcp", "Authorized root Session lifecycle", direct)
    for file, method, scope in [("direct_mcp", "wrapper_definitions", "Authorized Session wrapper"),
                                ("dot_projects", "definitions", "Native project authority"),
                                ("dot_events", "definitions_for", "Delivery route available"),
                                ("dot_events/delegation", "definition", "Native delegation authority")]:
        path = DOTS + file + ".rs"
        for name in re.findall(r'name:\s*"(\w+)"\.into\(\)', block(path, "fn " + method + "(", "\n}")):
            channels = direct if file in {"dot_projects", "dot_events"} else "Direct MCP"
            condition = "No Dot push delivery" if name == "events_wait" else scope
            inventory.add("mcp.control", name, "MCP · " + name, name, path + "#" + method,
                          "mcp", condition, channels)
    path = DOTS + "dot_events.rs"
    for name in re.findall(r'\(\s*"([\w.]+)"', block(path, "const SUPPORTED_EVENTS:")):
        inventory.add("mcp.event", name, "MCP event · " + name, name, path + "#SUPPORTED_EVENTS",
                      "stream", "Authorized subscription with matching event", direct)
    path = MCP + "wire.rs"
    methods = set()
    for function in ("serve_direct_standard", "serve"):
        body = block(path, "async fn " + function + "(", "\n}")
        for arms in re.findall(r'^        ("[\w/]+"(?: \| "[\w/]+")*)(?: if [^\n]+?)? =>', body, re.M):
            methods.update(literals(arms))
    for method in methods:
        inventory.add("mcp.method", method, "MCP method · " + method, method, path + "#" + method, "mcp",
                      "Negotiated transport and advertised capabilities", "MCP")
    path = DOTS + "session.rs"
    inventory.require(path, "SUPPORTED_METHODS.contains(&name.as_str())")
    for method in literals(block(path, "const SUPPORTED_METHODS:")):
        inventory.add("dots.executor", method, "Dots executor · " + method, method, path + "#SUPPORTED_METHODS",
                      "executor", "Negotiated channel; request within native authority", "Dots")
    methods = {}
    for file in ("lifecycle", "server", "wire"):
        path = "apps/native-executor/src/" + file + ".rs"
        text = production(read(path))
        for method in re.findall(r'"([\w$]+(?:/\w+)+|initialize|initialized)"', text):
            if method not in {"thread/started", "thread/archived"}:
                methods.setdefault(method, path)
    for method, path in methods.items():
        inventory.add("native.executor", method, "Native executor · " + method, method, path + "#" + method,
                      "executor", "Protocol state permits method; thread in scope", "native executor")


def commands(inventory):
    root = TUI + "main.rs"
    groups = set(literals(one(r'((?:"[\w-]+" \| )+"[\w-]+") => \{\s*return Some\(index\);', read(root))))
    for group in groups:
        inventory.add("cli", group, "CLI · " + group, "ycoding " + group, root + "#dispatch",
                      "command", "Supported operating system; command target available", "CLI")
    inventory.require(root, 'Ok(api::Invocation::Help)', 'print!("{}", api::HELP)')
    inventory.require(TUI + "api.rs", "ErrorKind::DisplayHelp => return Ok(Invocation::Help)")
    help_paths = [("api", TUI + "api.rs#parse", [])]
    for group, path in [("decision", TUI + "decision_cli/command.rs"), ("remote", TUI + "remote_cli.rs"),
                        ("service", TUI + "launch/unix/service.rs"), ("config", TUI + "launch/unix/config.rs")]:
        if group == "service":
            actions = literals(one(r'Some\(action @ \(([^)]*)\)\)', read(path)))
            inventory.require(path, 'Some("--help" | "-h") =>', 'print!("{HELP}")')
            help_paths.append((group, path + "#run", []))
        elif group == "config":
            actions = [" ".join(literals(item)) for item in re.findall(r'\[([^\]]+)\]', block(path, 'ExitCode::SUCCESS\n        }', '=> runtime(args)'))]
            inventory.require(path, '[Some("-h" | "--help")] | [Some("update" | "restore"), Some("-h" | "--help")]')
            help_paths.append((group, path + "#run", [f"ycoding config {verb} {flag}" for verb in ("update", "restore")
                                                      for flag in ("--help", "-h")]))
        else:
            actions = re.findall(r'\.subcommand\(\s*Command::new\("([\w-]+)"\)', production(read(path)))
            inventory.require(TUI + group + "_cli.rs", ".try_get_matches_from(", "error.exit_code()", "error.print()")
            if ".disable_help_flag(true)" in production(read(path)):
                inventory.errors.append(f"disabled CLI help: {group}")
            help_paths.append((group, path + "#command", [f"ycoding {group} help"]))
            help_paths.extend((f"{group} {action}", path + "#command", [f"ycoding {group} help {action}"]) for action in actions)
        for action in actions:
            trigger = f"{group} {action}"
            inventory.add("cli." + group, action, "CLI · " + trigger, "ycoding " + trigger, path + "#" + action.split()[0],
                          "command", "Local command; required target and permissions available", "CLI")
    for command, owner, aliases in help_paths:
        inventory.add("cli." + command.replace(" ", ".") + ".option", "help", "CLI · " + command + " --help",
                      f"ycoding {command} --help", owner, "command", "Print help without executing the action", "CLI",
                      [f"ycoding {command} -h", *aliases])
    for group, file, end in [("launch", "launch", "let matches = match command"), ("api", "api", '.arg(Arg::new("operation")'),
                             ("decision", "decision_cli/command", "pub(super) struct Options"), ("remote", "remote_cli", "fn parse("),
                             ("update", "launch/unix/update", "fn versions("), ("mcp", "mcp_stdio", "pub(crate) fn run(")]:
        path = TUI + file + ".rs"
        body = read(path).split(end, 1)[0]
        flags = set(re.findall(r'\b(?:long|flag|count)\("([\w-]+)"\)', body))
        short = {long: key for key, long in re.findall(r'''\.short\('(.)'\)\s*\.long\("([\w-]+)"\)''', body)}
        if group in ("update", "mcp"):
            flags.update(re.findall(r'"--([\w-]+)"', body.partition('fn parse(')[2]))
            short.update({long: key for key, long in re.findall(r'"-(\w)" \| "--([\w-]+)"', body)})
        if group == "launch":
            flags.update(("help", "version"))
            short.update({"help": "h", "version": "V"})
            inventory.require(path, 'Command::new("ycoding-tui").version(VERSION)', 'Arg::new("directory")')
            inventory.add("cli", "launch", "CLI · Open the terminal", "ycoding", path + "#parse", "command",
                          "Default or selected directory, workspace and runtime mode", "CLI")
        for flag in flags:
            command = "" if group == "launch" else group + " "
            if group == "decision" and flag not in {"server", "standalone"}:
                command += "list " if flag == "json" else "watch "
            if group == "remote" and flag in {"name", "replace", "relay"}:
                command += "enroll "
            trigger = command + "--" + flag
            aliases = ["ycoding " + command + "-" + short[flag]] if flag in short else []
            inventory.add("cli." + group + ".option", flag, "CLI · " + trigger, "ycoding " + trigger,
                          path + "#" + flag, "command", "Option on a valid command invocation", "CLI", aliases)
            for parent, option, verb in [("remote", "relay", "connect"), ("decision", "json", "watch")]:
                if group == parent and flag == option:
                    invocation = f"{parent} {verb} --{flag}"
                    inventory.require(path, f'Command::new("{verb}")', '.arg(relay()' if parent == 'remote' else 'arg(flag("json"))')
                    inventory.add("cli." + group + ".option." + verb, flag, "CLI · " + invocation, "ycoding " + invocation,
                                  path + "#" + verb, "command", "Option on a valid command invocation", "CLI")
    path = RUNTIME + "launch.rs"
    body = block(path, "fn parse_launch", "let mut hostname")
    actions = set(re.findall(r'action == "([\w-]+)"', body))
    for choices in re.findall(r'matches!\(action.as_str\(\), ([^)]+)\)', body):
        actions.update(literals(choices))
    trial = RUNTIME + "launch/trials.rs"
    inventory.require(path, 'group == "harness" && matches!(help.as_str(), "-h" | "--help")', "trials::parse(args)?", "Parsed::HarnessTrial {")
    inventory.require(RUNTIME + "bin/ycoding-runtime.rs", "trials::execute(&roots, action)", "sections.push(trials::status(roots, current.as_deref()))")
    trial_actions = set(re.findall(r'\(\s*"([\w-]+)"\s*,\s*\[', block(trial, "fn parse(", "\n}")))
    handled = set(re.findall(r'\bAction::(\w+)', block(trial, "fn execute(", "\n}")))
    inventory.errors += compare(set(variants(trial, "Action")), handled, "trial action handlers")
    inventory.errors += compare({snake(value).replace("_", "-") for value in handled}, trial_actions, "trial command names")
    inventory.errors += compare(set(re.findall(r'ycoding-runtime harness ([\w-]+)', block(path, "const USAGE:", "Options:"))),
                                actions | trial_actions, "Harness operator help")
    inventory.add("cli.harness.option", "help", "Harness² · help", "ycoding-runtime harness --help", path + "#parse_launch",
                  "command", "Print the runtime command list without running a trial", "CLI", ["ycoding-runtime harness -h"])
    scopes = {"preview": "Validate local task and resolved limits only; no model execution",
              "start": "Eligible committed Cargo task, idle runtime store, trusted opt-in, applicable route and budget",
              "results": "Retained local trial within this repository", "cancel": "Active trial in this repository",
              "discover": "Explicit local trial with a Cargo manifest and distinct committed study, transfer and evaluation inputs",
              "learning": "Read isolated discovery history for the current repository",
              "revert-learning": "Match current and prior unexpired discovery revisions in the same repository snapshot",
              "revert": "Current and previous guidance revisions both match repository history"}
    for name in actions | trial_actions:
        owner = path + "#parse_launch"
        if name in trial_actions:
            owner += " → " + trial + "#parse;" + trial + "#execute"
        if name == "start":
            owner += " → " + RUNTIME + "launch/trials/start.rs#dispatch"
        if name == "discover":
            owner += " → " + RUNTIME + "launch/trials/start.rs#discover;" + REFINEMENT + "discovery.rs#discover"
        if name in {"learning", "revert-learning"}:
            owner += " → " + REFINEMENT + "budget.rs#" + snake(name)
        if name == "status":
            owner += " → " + RUNTIME + "bin/ycoding-runtime.rs#harness_lessons;" + trial + "#status"
        inventory.add("cli.harness", name, "Harness² · " + name, "ycoding-runtime harness " + name, owner, "command",
                      scopes.get(name, "Local Harness operator; platform and policy permit action"), "CLI")
    for name in re.findall(r'arg == "(serve|compact)"', body):
        inventory.add("cli.runtime", name, "Runtime · " + name, "ycoding-runtime " + name, path + "#parse_launch",
                      "command", "Local runtime launch", "CLI")
    for options in re.findall(r'\[([^\]]+)\] => Some\(ConfigOperation::', body):
        config = " ".join(literals(options))
        inventory.add("cli.runtime.config", config, "Runtime · config " + config, "ycoding-runtime config " + config,
                      path + "#parse_launch", "command", "Local runtime configuration", "CLI")
    body = block(path, "match flag {", "position += 1")
    short = {long: key for key, long in re.findall(r'"-(\w)" \| "--([\w-]+)"', body)}
    for name, branch in re.findall(r'"--([\w-]+)" => (.*?)(?=\n            (?:"|_))', body, re.S):
        if "is unsupported" not in branch:
            inventory.add("cli.runtime.option", name, "Runtime · --" + name, "ycoding-runtime --" + name,
                          path + "#parse_launch", "command", "Supported runtime launch combination", "CLI",
                          ["ycoding-runtime -" + short[name]] if name in short else [])


def process_entries(inventory):
    launch = RUNTIME + "launch.rs"
    program = RUNTIME + "bin/ycoding-runtime.rs"
    inventory.require(launch, '[] | ["-h" | "--help"] | ["update" | "restore", "-h" | "--help"] => {return Ok(Parsed::Help);')
    inventory.add("cli.runtime.config.option", "help", "Runtime · config --help", "ycoding-runtime config --help",
                  launch + "#parse_launch", "command", "Print help without changing configuration", "CLI",
                  ["ycoding-runtime config", "ycoding-runtime config -h", *[f"ycoding-runtime config {op} {flag}"
                   for op in ("update", "restore") for flag in ("--help", "-h")]])
    executor = "apps/native-executor/src/main.rs"
    inventory.require(executor, 's == "app-server"', "Native::new(registration, workspace.clone())", 'Some("--help" | "-h")',
                      'Some("stdio://")', 'url.starts_with("unix://")', "peer_uid(&stream)? != file.uid()")
    inventory.add("cli", "native_executor", "Local app server", "native-executor", executor + "#main", "command",
                  "Private runtime registration and matching workspace", "CLI", ["native-executor app-server"])
    for name in re.findall(r'Some\("--([\w-]+)"', block(executor, "match arg.to_str() {", "\n        };")):
        trigger = "native-executor --" + name
        inventory.add("cli.native_executor.option", name, "App server · --" + name, trigger, executor + "#main", "command",
                      "Print help without starting a server" if name == "help" else "Local app-server invocation", "CLI",
                      ["native-executor -h"] if name == "help" else [])
    for kind, owner, scope in [("stdio", "main", "Standard streams available"), ("unix", "socket", "Private Unix socket and same-user peer")]:
        inventory.add("native.listen", kind, "App server transport · " + kind, "--listen " + kind + "://", executor + "#" + owner,
                      "stream", scope, "native executor")
    inventory.require(program, "parent_descriptors(args)", "data.is_some() != cleanup.is_some()", "run_inherited((*config).clone(), &runtime, data, cleanup)")
    for flag in re.findall(r'"--([\w-]+)" => &mut', block(program, "fn parent_descriptors(", "\n}")):
        inventory.add("runtime.attachment", flag, "Runtime attachment · " + flag, "--" + flag, program + "#parent_descriptors",
                      "extension", "Both inherited parent plugin descriptors required", "runtime")
    controls = dict(re.findall(r'args == \["(--ycoding-internal-([\w-]+)-v\d+)"\]', production(read(program))))
    lid = CORE + "platform/keep_awake/lid.rs"
    inventory.require(program, "keep_awake::LID_GUARD_ARGUMENT", "keep_awake::run_lid_guard(")
    inventory.require(lid, ".arg(GUARD_ARGUMENT)")
    controls[one(r'const GUARD_ARGUMENT: &str = "([^"]+)"', read(lid))] = "keep-awake-guard"
    handlers = {"keep-awake-guard": (CORE + "platform/keep_awake/mod.rs", "run_lid_guard"),
                "provider-mcp": (RUNTIME + "bin/provider_mcp_stdio/mod.rs", "run"),
                "resources": (RUNTIME + "bin/resources_stdio/mod.rs", "run"),
                "antigravity-login": (BUILTIN + "antigravity.rs", "login")}
    inventory.errors += compare(set(controls.values()), handlers.keys(), "runtime bridge commands")
    inventory.require(program, "provider_mcp_stdio::run()", "resources_stdio::run()", "antigravity::login(&path, &home)")
    for flag, name in controls.items():
        path, function = handlers[name]
        inventory.require(path, "fn " + function + "(")
        inventory.add("runtime.bridge", name, "Internal runtime · " + name, flag, program + "#main → " + path + "#" + function,
                      "runtime", "Internal process contract, not a public operator command", "runtime")
    resources = handlers["resources"][0]
    inventory.require(resources, "and_then(dispatch)", "skill::Service::list_resolved(sources)", "service.approved(scope, &approved)")
    ops = re.findall(r'^        "(\w+)" =>', block(resources, "fn dispatch(", "\n}"), re.M)
    inventory.errors += compare(set(ops), {"skill", "memory"}, "internal resource operations")
    inventory.add("runtime.resource", "skill", "Resolve local skills", "skill", resources + "#dispatch", "read",
                  "Local resource bridge with non-URL sources", "runtime")
    for name in literals(one(r'!matches!\(action.as_str\(\), ([^)]*)\)', read(resources))):
        inventory.require(resources, 'action == "root"' if name == "root" else f'"{name}" => service.{name}_at(')
        inventory.add("runtime.resource.memory", name, "Local memory · " + name, "memory " + name, resources + "#read_memory",
                      "read", "Approved scope and local memory root", "runtime")
    host = RUNTIME + "bin/ycoding-chrome-host.rs"
    discovery = "extensions/interaction-chrome/discovery.js"
    inventory.require(host, "answer(&request, discovery_file)", "Some(METHOD) => false", "issue_pairing(", ".and_then(loopback)")
    inventory.require(discovery, "api.runtime.sendNativeMessage(nativeHost, { method: operation })", "request(api, method)")
    methods = [one(r'const METHOD: &str = "([\w.]+)"', read(host)), *re.findall(r'Some\("([\w.]+)"\) => true', block(host, "fn answer(", "\n}"))]
    for name in methods:
        inventory.require(discovery, '"' + name + '"')
        inventory.add("chrome.native", name, "Chrome host · " + name, name, discovery + "#request → " + host + "#answer",
                      "read" if name == "service.address" else "mutation", "Installed native host and authorized Chrome extension", "Chrome")


def terminal(inventory):
    path = TUI + "palette.rs"
    palette = block(path, "const ENTRIES:")
    pattern = (r'entry\(\s*Command::(\w+)(?:\(crate::tool_page::Kind::(\w+)\))?,\s*"([^"]+)",'
               r'\s*"[^"]+",\s*&\[([^]]*)\],\s*"[^"]*",\s*Scope::(\w+)')
    choices = re.findall(pattern, palette)
    if len(choices) != len(re.findall(r'\bentry\(', palette)):
        inventory.errors.append("unparsed terminal palette action")
    actions = defaultdict(set)
    for command, kind, title, aliases, scope in choices:
        key = command + ("." + kind if kind else "")
        actions[key, title, aliases].add(scope)
    inventory.require(path, "fn slash_entries(", "fn options(", "fn available(")
    inventory.require(TUI + "slash.rs", "palette::slash_entries(app)", "for command in &app.commands", "for skill in &app.skill_catalog")
    for (key, title, aliases), scopes in actions.items():
        title = title.split(": off")[0]
        names = ["/" + token for token in literals(aliases)]
        if key == "Share":
            inventory.require(TUI + "session/destinations/transfer.rs", 'detail.id == "share"', 'Intent::Select(Format::Preview)')
            title = "Private Session preview"
        inventory.add("tui.command", key, "Terminal · " + title, names[0] if names else title,
                      path + "#Command::" + key, "journey", "Palette: " + ", ".join(sorted(scopes)), "TUI", names[1:])
    inventory.require(path, "app.frontend_manifests().iter()", "commands.push(Command::FrontendRoute(package, index))")
    inventory.add("tui.command", "frontend_route", "Terminal · Extension route", "FrontendRoute", path + "#options",
                  "journey", "Available frontend manifest and selected route", "TUI")
    commands = set(variants(path, "Command"))
    path = TUI + "keymap.rs"
    mapped = set(re.findall(r'Command::(\w+)', block(path, "const COMMANDS:")))
    palette_commands = {command for command, *_ in choices}
    inventory.errors += compare(commands, mapped | palette_commands | {"FrontendRoute"}, "terminal commands")
    for command in mapped - palette_commands:
        keys = re.findall(r'\("([\w.]+)", Command::' + command + r'\b', block(path, "const COMMANDS:"))
        if not keys:
            raise ValueError("unparsed terminal binding: " + command)
        inventory.add("tui.command", command, "Terminal · " + command, command, path + "#COMMANDS", "journey",
                      "Keyboard action in focused context; bindings: " + ", ".join(keys), "TUI")
    media_bindings = {}
    for kind, file, controls in (("image", "image_view.rs", "actions"), ("video", "video/viewer.rs", "controls")):
        source = TUI + file
        inventory.require(TUI + "session.rs", f'crate::{"image_view" if kind == "image" else kind}::edit(')
        offered = production(block(source, "fn " + controls + "(", "\n}"))
        dispatch = production(block(source, "fn edit(", "\n}"))
        for name, binding in re.findall(r'const (\w+): &str = "(dialog\.\w+\.\w+)"', production(read(source))):
            if (not binding.startswith("dialog." + kind + ".") or not re.search(r'\badd\(' + name + ',', offered)
                    or not re.search(r'\b' + name + r'\s*(?:\||=>)', dispatch)):
                inventory.errors.append("disconnected media binding: " + binding)
            media_bindings[binding] = source + "#" + controls + " → " + source + "#edit"
    defaults = block(path, "const DEFAULTS:").split("= &[", 1)[1]
    for item in arguments(defaults):
        name, keys = arguments(item[1:-1])
        if not name.startswith('"'):
            source = TUI + "composer.rs" if name.startswith("crate::composer::") else path
            name = '"' + one(r'const ' + name.split("::")[-1] + r': &str = "([\w.]+)"', read(source)) + '"'
        name, keys = name.strip('"'), keys.strip('"')
        owner = path + "#DEFAULTS"
        if name in media_bindings:
            owner += " → " + media_bindings.pop(name)
        if name in TEAM_BINDINGS:
            owner += " → " + (TEAM + "#input" if name.startswith("team_") else TUI + "session/workbench.rs#workbench_input")
            if name == "chat_input":
                owner += " → " + TUI + "session/destinations.rs#open_voice_input"
        inventory.add("tui.binding", name, "Terminal shortcut · " + name, name, owner, "shortcut",
                      "Bound, focused and not shadowed; default " + keys, "TUI")
    inventory.errors += compare(media_bindings.keys(), set(), "terminal media shortcuts")
    primary = TUI + "session/workbench.rs"
    detail = TUI + "session/destinations.rs"
    inventory.require(primary, "PRIMARY.into_iter().chain(super::destinations::SCREENS.iter().copied())",
                      'if id == "home" && self.id.is_some() { return Action::Landing; }',
                      "if let Some(view) = primary(id) { self.switch_view(view);", "self.open_destination(id)")
    inventory.require(detail, "fn open_destination(", "SCREENS.iter().find(")
    for path, group, method in ((primary, "PRIMARY", "show_destination"), (detail, "SCREENS", "open_destination")):
        body = production(block(path, "const " + group + ":"))
        entries = re.findall(r'\(\s*"([\w-]+)",\s*"([^"]+)",\s*"([^"]+)"\s*,?\s*\)', body)
        if not entries or len(entries) * 3 != len(literals(body)):
            inventory.errors.append("unparsed terminal destination: " + path)
        for name, label, scope in entries:
            if group == "PRIMARY" and name != "home":
                inventory.require(path, f'"{name}" => Some(View::{name.title()})')
            inventory.add("tui.destination", name, "Terminal · " + label, name, path + "#" + group + " → " + path + "#" + method,
                          "journey", scope, "TUI")
    path = TUI + "pages.rs"
    for name, group, label in re.findall(r'PageId::(\w+),\s*"([^"]+)",\s*"([^"]+)"', block(path, "const PAGES:")):
        inventory.add("tui.page", name, "Terminal settings · " + label, label, path + "#PAGES", "journey", group, "TUI")
    path = TUI + "settings.rs"
    text = production(read(path))
    keys = {".".join(literals(key)) for key in re.findall(r'self.value((?:\["[\w]+"\])+)', text)}
    keys.update("diffs." + key for key in re.findall(r'diffs\["(\w+)"\]', text))
    for key in keys:
        if key not in {"scrap.drafts", "dots.archivedThreads", "dots.pinnedThreads"}:
            inventory.add("tui.preference", key, "Terminal preference · " + key, key, path + "#Settings",
                          "setting", "Parsed terminal preferences", "TUI")
    path = TUI + "usage.rs"
    for name in literals(block(path, "const VIEWS:")):
        inventory.add("tui.usage", name, "Terminal Usage · " + name, name, path + "#VIEWS", "report",
                      "Authorized Usage scope and range", "TUI")
    inventory.require(path, "FILTERS.iter().zip(&self.filters)", "GROUPS[index].0", "RANGES.iter().enumerate()")
    for field, key, label in re.findall(r'''\("(\w+)", '(.)', "([^"]+)"\)''', block(path, "const FILTERS:")):
        inventory.add("tui.usage_filter", field, "Terminal Usage filter · " + label, field, path + "#FILTERS", "report",
                      "Usage filters available; key " + key, "TUI")
    for group, label in re.findall(r'\("([\w-]+)", "([^"]+)"\)', block(path, "const GROUPS:")):
        inventory.add("tui.usage_group", group, "Terminal Usage group · " + label, group, path + "#GROUPS", "report",
                      "Usage breakdown can change group", "TUI")
    for name in literals(block(path, "const RANGES:")):
        inventory.add("tui.usage_range", name, "Terminal Usage · " + name, name, path + "#RANGES", "report",
                      "Retained Usage range; custom dates require valid bounds", "TUI")
    path = TUI + "controls/settings_pages.rs"
    body = production(read(path))
    controls = re.findall(r'page\.setting\([^;]*?\bat,\s*"([^"\n]+)"', body)
    loops = re.findall(r'for \(label, key(?:, about)?\) in \[(.*?)\]\s*\{[^}]*?page\.setting\(', body, re.S)
    if len(controls) + len(loops) + body.count("page.setting(Row::Reset, at, label,") != body.count("page.setting("):
        inventory.errors.append("unparsed terminal settings control")
    for loop in loops:
        controls.extend(re.findall(r'\(\s*"([^"]+)"', loop))
    controls.extend(re.findall(r'reset_row\(\s*page,\s*at,\s*"([^"]+)"', body))
    for name in controls:
        inventory.add("tui.setting", name, "Terminal settings · " + name, name, path + "#" + name, "journey",
                      "Settings page is available in current context", "TUI")
    for name in set(re.findall(r'\(\s*"([^"]+)",\s*Row::', body)):
        inventory.add("tui.related", name, "Terminal settings link · " + name, name, path + "#related", "journey",
                      "Related destination available from a settings page", "TUI")
    path = TUI + "tool_page.rs"
    consumer = TUI + "session/tool_pages.rs"
    inventory.require(consumer, "let act = page.key(self, &key, size)")
    emitters = [path, *source_files(TUI + "tool_page", "*.rs")]
    for name in variants(path, "Act"):
        sites = [p + "#Act::" + name for p in emitters if re.search(r'\bAct::' + name + r'\b', production(read(p)))]
        if not sites or not re.search(r'Some\(Act::' + name + r'\b', production(block(consumer, "fn tool_key(", "\n    }"))):
            raise ValueError("disconnected terminal tool-page action: " + name)
        inventory.add("tui.tool_action", name, "Terminal tool page · " + name, name,
                      ";".join(sites) + " → " + consumer + "#tool_key", "journey", "Focused tool page offers this action", "TUI")
    path = TUI + "interaction.rs"
    inventory.require(path, "can_control(app, action)", "mutate(app, Op::Control(action)", 'Op::Control("steer")',
                      "mutate(app, Op::Stop,", "mutate(app, Op::Resume,", "fn open_pill(")
    for name in {"stop", "resume", "open_pill", *re.findall(r'\b(?:can_control|control)\(app, "([\w_]+)"', production(read(path)))}:
        owner = {"pause": "control", "stop_action": "control", "steer": "send_correction"}.get(name, name)
        inventory.require(path, "fn " + owner + "(")
        inventory.add("tui.interaction", name, "Terminal live control · " + name, name, path + "#" + owner, "journey",
                      "Eligible Session and active local control where required", "TUI")


def strip_matches_macro(source):
    out, i = [], 0
    while match := re.search(r'(?<![\w])matches!\s*\(', source[i:]):
        start = i + match.start()
        out.append(source[i:start] + " ")
        j, depth, in_string = i + match.end(), 1, False
        while j < len(source) and depth:
            ch = source[j]
            if in_string:
                if ch == "\\":
                    j += 1
                elif ch == '"':
                    in_string = False
            elif ch == '"':
                in_string = True
            elif ch == "'":
                if char_lit := re.match(r"'(?:\\.|[^'\\])'", source[j:]):
                    j += char_lit.end() - 1
            elif ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
            j += 1
        i = j
    out.append(source[i:])
    return "".join(out)


def action_paths(path, enum, offers, handlers, *, dispatch=None, qualifiers=None):
    names = set(variants(path, enum))
    targets = defaultdict(list)
    origins = defaultdict(list)
    for (file, method), body in handlers.items():
        for name in names & set(re.findall(r'(?<!:)\b' + (dispatch or enum) + r'::(\w+)', body)):
            targets[name].append(file + "#" + method)
    for file, source in offers.items():
        for (handler, _), body in handlers.items():
            if file == handler:
                source = source.replace(body, "")
        qualifier = qualifiers[file] if qualifiers else r'(?<!:)\b' + enum
        source = strip_matches_macro(re.sub(r'[!=]=\s*(?:\w+::)+\w+', ' ', source))
        for name in names & set(re.findall(qualifier + r'::(\w+)\b(?!\s*[!=]=)', source)):
            origins[name].append(file + "#" + enum + "::" + name)
    return {name: ";".join(sorted(origins[name])) + " → " + ";".join(targets[name]) for name in origins.keys() & targets.keys()}


def add_actions(inventory, family, path, enum, offers, handlers, *, omit=(), contract="journey", dispatch=None, qualifiers=None):
    paths = action_paths(path, enum, offers, handlers, dispatch=dispatch, qualifiers=qualifiers)
    client = "TUI" if family.startswith("tui.") else "Desktop"
    title = "Terminal" if client == "TUI" else client
    inventory.errors += compare(set(variants(path, enum)) - set(omit), paths.keys() - set(omit), family + " action paths")
    for name in paths.keys() - set(omit):
        label = re.sub(r'([a-z])([A-Z])', r'\1 \2', name)
        scope = family.partition(".")[2].replace("_", " ")
        inventory.add(family, name, f"{title} {scope} · {label}", name, paths[name], contract,
                      f"Active {scope} surface or request; current state, scope and authority permit this action", client)


def check_team_roster(sources, follow, errors):
    session = TUI + "session.rs"
    keys = TUI + "keymap.rs"
    defaults = declaration_body(sources[keys], "const DEFAULTS:", "\n];")
    for binding, value in TEAM_BINDINGS.items():
        if defaults.count(f'("{binding}","{value}")') != 1:
            errors.append(f"missing or changed Team shortcut {binding}: {keys}")
    bindings = literals(declaration_body(sources[TEAM], "const BINDINGS:", "\n];"))
    expected = {key for key in TEAM_BINDINGS if key.startswith("team_")} | {"chat_team", "landscape_motion", "input_paste"}
    if len(bindings) != len(expected) or set(bindings) != expected:
        errors.append("missing or duplicate Team key handler: " + TEAM)
    follow(TUI + "session/workbench.rs", "App::workbench_input", 'if let Some(action) = self.inspection_input(key, size) {return Some(action);}',
           'if main && !editing && !completion && self.workbench.focus.is_none() && self.text_selection.is_none() && !self.clipboard_pending {',
           'for name in ["chat_running", "chat_audio", "chat_input"] {if has(name)', '&& (name != "chat_running" || self.id.is_some())',
           '"chat_running" => {', 'self.rail.tab = crate::rail::Tab::Running;', '"chat_audio" => self.show_destination("setvoice"), _ => self.open_voice_input()',
           '("chat_history", Command::RecordedHistory), ("chat_team", Command::Team)')
    follow(session, "App::run", 'Command::Team => self.inspect_team(), Command::RecordedHistory => self.inspect_history(None)')
    follow(session, "run", 'app.remote_runtime = target.is_remote();', 'app.bind_connection(location, client.source_epoch()); app.retirement_unsupported = !client.has_matching_contract();')
    follow(session, "App::perform_intent", 'Intent::Team(filter, target) => self.open_team(filter, target),',
           'Intent::TaskGroup(shells) => {if shells {self.rail.fold_shells = !self.rail.fold_shells;} else {self.rail.fold_agents = !self.rail.fold_agents;} Action::None}')
    follow(session, "App::observe_event", 'Some("session.task.updated") => self.composer.dirty = true', '=> self.shell_sync.mark()')
    follow(TUI + "atelier.rs", "footer", 'let roster = Roster::counts(app);',
           'roster.running_agents, "subagent", INFO, Filter::Agents', 'roster.running_shells, "shell", SUCCESS, Filter::Shells',
           'roster.waiting, "waiting", WARNING, Filter::Held', 'roster.paused, "paused", WARNING, Filter::Held',
           'Some(Intent::Team(filter, None))', 'if roster.stale', 'Some(Intent::Team(Filter::All, None))')
    follow(TUI + "rail.rs", "render", 'matches!(app.rail.tab, Tab::Running | Tab::Activity).then(|| crate::team::Roster::read(app))',
           'side::fill(&mut builder, app, app.rail.tab, roster.as_ref());', 'roster.as_ref().and_then(|r| r.entries.get(index))',
           'Target::Inspect(entry.target.clone(), entry.running)', 'targets.push((rows - 1, Target::Finished))')
    follow(TUI + "rail/side.rs", "fill", 'Tab::Activity | Tab::Running =>', 'tasks(builder, app, roster, tab == Tab::Running);')
    follow(TUI + "rail/side.rs", "tasks", 'Kind::Agent, "Subagents", &roster.running_agents, app.rail.fold_agents',
           'Kind::Shell, "Shells", &roster.running_shells, app.rail.fold_shells', 'Target::TaskGroup(kind == Kind::Shell)',
           '.filter(|(_, e)| e.active && e.target.kind == kind)', 'Target::Task(index, part)')
    follow(TUI + "view.rs", "activity", 'Intent::Team(crate::team::Filter::All, None)', 'crate::rail::Target::TaskGroup(shells) => Intent::TaskGroup(*shells)',
           'crate::rail::Target::Inspect(target, running) =>', 'Intent::Team(crate::team::Filter::All, Some(target.clone()))',
           'crate::rail::Target::Finished => Intent::Team(crate::team::Filter::Finished, None)')
    follow(TUI + "operations.rs", "active", 'matches!(state, "starting" | "running" | "waiting" | "paused" | "supervising" | "cancelling")', final=True)
    follow(ROSTER, "Work::current", 'let parent = app.id.as_deref();', '.filter(|p| Some(p.parent.as_str()) == parent)',
           'if field(task, "parentID") != parent || Some(id) == parent || crate::switcher::suppressed(app, id) {continue;}',
           't["run"].as_u64(), t["revision"].as_u64(), !operations::active(t["state"].as_str().unwrap_or_default())',
           'by_id.entry(id).or_insert(agents.len())', 'if key(task) > key(agents[index]) {agents[index] = task}',
           'p.top && !p.has_page(true) && !p.has_page(false) && p.summary["total"].as_u64() == Some(agents.len() as u64)',
           'let family = app.shell_sync.retained_family || parent.is_some_and(|view| {crate::shell::family_root(&app.shell_sync.known, view).is_some()});',
           'if parent.is_none() || (!family && Some(shell.owner.as_str()) != parent)',
           'field(&shell.info["metadata"], "sessionID").is_some_and(|owner| owner != shell.owner)',
           'seen.entry((&shell.owner, &shell.id)).or_insert(shells.len())', 'shells[index].status() == "running" && shell.status() != "running" {shells[index] = shell}',
           'let stale = !app.online || !app.fresh || app.shell_sync.retained_family || issue.is_some() || (page.is_some() && !app.composer.tasks_ready())')
    follow(ROSTER, "Work::count", 'self.page.and_then(|p| p.summary[key].as_u64()).filter(|&m| m >= n)',
           'if self.complete {Count::at_least(n, true)} else {Count::at_least(exact.unwrap_or(n), exact.is_some())}', final=True)
    follow(ROSTER, "Roster::read", 'Self::project(app, true)', final=True)
    follow(ROSTER, "Roster::counts", 'Self::project(app, false)', final=True)
    follow(ROSTER, "task_elapsed", 'let start = task["runStartedAt"].as_u64().or_else(|| {task["time"]["created"].as_u64().filter(|_| task["run"] == 1)})?;',
           'let end = if task["state"] == "running" && task["stoppedRecovery"]["itemID"].is_null() {now} else {task["time"]["updated"].as_u64()?};',
           'end.checked_sub(start)', adjacent=True, final=True)
    composer = TUI + "composer.rs"
    follow(composer, "metadata", 'let elapsed = crate::team::task_elapsed(entry.task, now).map(duration);', 'let fields = [model, status, Some(cache), elapsed]')
    follow(composer, "subagent_row", 'let metadata = metadata(app, entry, available.saturating_sub(reserve + 4), now);', 'spans.push(text(metadata, SUBDUED)); spans', final=True)
    follow(composer, "subagents", 'rows.push(subagent_row(app, entry, chosen, width, now));')
    follow(ROSTER, "Roster::project", 'let work = Work::current(app); let active = work.count("active", operations::active);',
           'let commands = work.shells.iter().filter(|s| s.status() == "running").count() as u64;',
           'let running = Count::at_least(commands, matches!(app.shell_coverage, Coverage::Complete | Coverage::History));',
           'active: active.total(running).text(), finished: completed.total(finished).text(),',
           'running_agents: work.count("running", |s| s == "running").text(), running_shells: running.text(),',
           'waiting: work.count("waiting", |s| s == "waiting").text(), paused: work.count("paused", |s| s == "paused").text(), stale: work.stale',
           'let now = app.presentation_time();', 'run: task["run"].as_u64()', '"paused" => "Paused"',
           'revision: task["revision"].as_u64()', 'elapsed: duration(task_elapsed(task, now))', 'running: state == "running", held: matches!(state, "waiting" | "paused")',
           'let running = state == "Running";', 'let end = if running {Some(now)} else {shell.info["time"]["completed"].as_u64()}', 'active: running, running, held: false')
    follow(ROSTER, "Filter::matches", 'match self {Self::All => item.active, Self::Agents => item.running && item.target.kind == Kind::Agent, '
           'Self::Shells => item.running && item.target.kind == Kind::Shell, Self::Held => item.held, Self::Finished => !item.active}', final=True)


def check_team_inspection(follow):
    follow(TUI + "view.rs", "foreground", 'app.render_inspection(frame, size);')
    follow(INSPECTION, "Inspection::current", 'app.id.as_ref() == Some(&self.session) && self.epoch == app.epoch && self.location == app.location && !crate::switcher::suppressed(app, &self.session)', final=True)
    follow(INSPECTION, "App::inspect_content", 'self.inspection = Some(Inspection {session, location: self.location.clone(), epoch: self.epoch.clone(), content});')
    follow(INSPECTION, "App::inspect_history", 'let reader = Reader {target: pinned, ..Default::default()};',
           'let list = Rc::new(reader.list(&snapshot));', 'let cache = HistoryCache::seed(stamp, snapshot, &reader, list);',
           'self.inspect_content(Content::History(Box::new(History {reader,')
    follow(INSPECTION, "App::inspect_team", 'self.open_team(Filter::All, None)', final=True)
    follow(INSPECTION, "App::open_team", 'self.inspect_content(Content::Team(Box::new(team::Team::new(self, filter, selected))))', final=True)
    follow(INSPECTION, "App::render_inspection", 'content if !page.current(self) =>', 'let list = history.list(self); history.layout(self, &list, size).panel', 'team.panel(self, size)')
    follow(INSPECTION, "App::inspection_input", 'if !page.current(self) {return Some(Action::None);}',
           'Content::History(history) => history.input(self, key, size), Content::Team(team) => team.input(self, key, size)',
           'if keep {self.inspection = Some(page);} Some(action)', final=True)
    follow(TUI + "session/recorded_history.rs", "Reader::list", 'Pick::Call(entry.call_key())', 'Pick::Term(first.term_key.clone())', 'Pick::OtherGroups', 'Pick::Group(first.call_key())')
    follow(INSPECTION, "History::input", 'let list = self.list(app);', 'p.size == size && p.cell == (row, col) && Some(&p.pick) == layout.pick(row, col).as_ref()',
           'return self.apply(press.pick);', '&& let Some(pick) = options.get(index) {return self.apply((*pick).clone());}')
    follow(INSPECTION, "History::apply", 'Pick::Close => return (self.back(), Action::None),',
           'Pick::OtherGroups => {self.reader.other_groups_open = !self.reader.other_groups_open;',
           'Pick::Term(key) => {', 'self.reader.term = Some(key);',
           'Pick::Call(key) => {', 'self.reader.detail = Some(key);',
           'Pick::Group(key) => {self.reader.target = Some(key); self.reader.term = None; self.reader.detail = None; self.reader.other_groups_open = false;')
    follow(TEAM, "Subject::current", 'self.target == entry.target && self.revision == entry.revision', final=True)
    follow(TEAM, "Mode::matches", 'Self::Steering(bound, _) | Self::Stopping(bound) => {entry.is_some_and(|e| bound.current(e))}')
    follow(TEAM, "Team::entries", 'self.filter.matches(entry) && (query.is_empty()', '.to_lowercase().contains(&query)')
    follow(TEAM, "Team::panel", 'let roster = Roster::read(app); let entries = self.entries(&roster); let at = self.index(&entries); let layout = self.layout(app, size, &roster, &entries, at);',
           'if !roster.stale && matches!(self.mode, Mode::Browse) {selection.target = Some(entry.target.clone());}} layout.panel', final=True)
    follow(TEAM_PANEL, "Team::layout", 'return self.secondary(app, size);', 'sheet.heading("Team & shells", title, false);', 'sheet.tools(roster, top, roomy)', 'sheet.list(', 'sheet.detail(')
    follow(TEAM_PANEL, "Sheet::button", 'self.target(x..x + width, y, pick); x + width', final=True)
    follow(TEAM_PANEL, "Sheet::field", 'self.target(cols, y, pick);', final=True)
    follow(TEAM_PANEL, "Sheet::target", 'self.layout.tabs.push(pick.clone()); self.layout.hits.push((Area {cols, rows: y..y + 1}, pick));', final=True)
    follow(TEAM_PANEL, "Sheet::heading", '"More", Pick::More', 'let pick = if back {Pick::Back} else {Pick::Close};', 'self.target(at..end, y, pick)')
    follow(TEAM_PANEL, "Sheet::tools", '("Active", &roster.active, active, Filter::All), ("Finished", &roster.finished, !active, Filter::Finished)',
           'let pick = Pick::Scope(scope);', 'self.target(x..last, row, pick);', 'self.target(at..at + used, y, Pick::Reset);', 'Pick::Search, &self.team.query')
    follow(TEAM_PANEL, "Sheet::list", '["Newer agents", "Older agents"]} else {["Newer", "Older"]}', 'if page.has_page(older)', 'Pick::Page(older)', 'retirement::report(self.app)',
           'let action = check.map_or(Pick::Report, |id| Pick::Check(id.clone()));', 'if finished && !search', 'if let Some(preview) = retirement::preview(self.app)',
           '"Remove finished agents", Pick::Remove(preview)', '"Clear filters", Pick::Clear', 'self.layout.tabs.push(Pick::List)', 'Pick::Row(Subject::of(entry))')
    follow(TEAM_PANEL, "Sheet::detail", '"Keep task", Pick::Keep', '"Stop task", Pick::Stop', '"Send", Pick::Send', 'Pick::Guide, editor',
           'let controls = Team::controls(entry);', 'let caption = label(&control);', 'self.app.task_blocked(entry, &control)',
           'caption, Pick::Control(subject.clone(), control)', 'Pick::Control(subject.clone(), Control::Session)', '"Manage", Pick::Manage(subject)')
    follow(TEAM_PANEL, "Team::secondary", 'Mode::Removing(frozen) =>', 'if retirement::preview(app).as_ref() == Some(frozen) {actions.push(("Confirm removal", Pick::Confirm, ERROR));}',
           'if let Some(report) = retirement::report(app)', 'if let Some(id) = report.check {actions.push(("Check removal receipt", Pick::Check(id), ACTIVE));}',
           '"Refresh agents", Pick::Refresh', '"Manage individual agents", Pick::Agents', '"Open shell output", Pick::Shells', '"Team & processes", Pick::Processes',
           'actions.into_iter().enumerate()', 'sheet.button(x..end, y + if stacked {index} else {0}, text, pick, ink)')
    follow(TEAM, "Team::input", 'let commands = app.keymap.commands(prefix, key); let bound = |name: &str| commands.contains(&name);',
           'if repeat && (matches!(selection, Some(SelectAction::Submit)) || matches!(key, Key::Escape | Key::Enter) || bound("input_paste")) {return keep;}',
           'let roster = Roster::read(app); let entries = self.entries(&roster); let at = self.index(&entries); let layout = self.layout(app, size, &roster, &entries, at);',
           'if matches!(self.mode, Mode::Stopping(_)) && !self.mode.matches(entries.get(at).copied()) {self.back(app, size);',
           'if let Mode::Removing(frozen) = &self.mode && retirement::preview(app).as_ref() != Some(frozen) {self.back(app, size);',
           'press.size == size && press.cell == (row, col) && layout.hit(row, col).as_ref() == Some(&press.pick)',
           'return self.apply(app, &layout, &roster, &entries, press.pick);', 'if editing && typing {self.edit(key, &roster); return keep;}',
           'if bound("team_next") || bound("team_previous") {if let Some(next) = layout.traverse(&self.focus, bound("team_previous"))',
           'if bound("team_search") && size.0 >= 27 && size.1 >= 7 {self.zoom = false; self.focus(app, Pick::Search);',
           'if bound("team_active") || bound("team_finished") {self.reset(app, &roster, if bound("team_active") {Filter::All} else {Filter::Finished});',
           'if layout.contains(&pick) {return self.apply(app, &layout, &roster, &entries, pick);}')
    follow(TEAM, "Team::apply", 'Pick::Scope(filter) => self.reset(app, roster, filter)', 'Pick::Clear | Pick::Reset => self.reset(', 'Pick::Search | Pick::Guide => self.focus(app, pick)',
           'Pick::Row(ref subject) => {if let Some(index) = entries.iter().position(|e| subject.current(e))',
           'Pick::Control(subject, control) => {if let Some(entry) = current.filter(|entry| subject.current(entry)) {return self.task(app, entry, control);}}',
           'Pick::Send | Pick::Stop => {let Some(entry) = current.filter(|entry| self.mode.matches(Some(entry))) else {return keep;};',
           '(Mode::Steering(_, input), Pick::Send) =>', 'if text.trim().is_empty()', 'if text.encode_utf16().count() > 65_536',
           'Control::Steer(text)} (Mode::Stopping(_), Pick::Stop) => Control::Stop, _ => return keep,}; return self.task(app, entry, control);',
           'Pick::Page(older) => {if app.online && app.fresh && app.composer.tasks_ready() && let Some(op) = composer::rail_task_page(app, older)',
           'Pick::Refresh => {app.composer.refresh_tasks();', 'Pick::Manage(subject) => {if current.is_some_and(|entry| subject.current(entry))',
           'Page::inspect(subject.target, false)', 'Pick::More => {self.mode = Mode::More;',
           'Pick::Agents => Command::Subagents, Pick::Processes => Command::Processes, _ => Command::Shells', 'return (false, app.run(command));',
           'Pick::Remove(frozen) if self.filter == Filter::Finished && self.query.is_empty() => {if retirement::preview(app).as_ref() != Some(&frozen) {return keep;} '
           'self.mode = Mode::Removing(frozen); self.focus(app, Pick::Keep);',
           'Pick::Confirm => {if let Mode::Removing(frozen) = &self.mode {let result = retirement::remove(app, frozen.clone());',
           'Pick::Report => {self.mode = Mode::Report;', 'Pick::Check(command) => return (true, retirement::check(app, &command))')
    follow(TEAM, "Team::controls", 'Kind::Agent if entry.running => {controls.push(Control::Steer(String::new())); controls.push(Control::Pause);}',
           'Kind::Agent if entry.state == "Paused" => controls.push(Control::Resume), Kind::Agent => controls.push(Control::Activity), Kind::Shell => controls.push(Control::Output)',
           'if entry.active {controls.push(Control::Stop);} else if matches!(entry.state.as_str(), "Failed" | "Stopped" | "Cancelled") {controls.push(Control::Retry);} controls', final=True)
    follow(TEAM, "Team::task", 'if let Some(reason) = app.task_blocked(entry, &control)',
           'Control::Steer(ref text) if text.is_empty() => {self.mode = Mode::Steering(Subject::of(entry), Box::default()); self.focus(app, Pick::Guide); return (true, Action::None);}',
           'Control::Stop if !matches!(self.mode, Mode::Stopping(_)) => {self.mode = Mode::Stopping(Subject::of(entry)); self.focus(app, Pick::Keep); return (true, Action::None);}',
           'Control::Output | Control::Activity => {self.mode = Mode::Reading(entry.target.clone());', 'let action = app.control_task(entry, control);')


def check_team_retirement(follow):
    path = TUI + "session/retirement.rs"
    follow(path, "Child::from_task", 'let preview = &task["retirement"];', '*id != parent && field(task, "parentID") == Some(parent)',
           'Some("completed" | "cancelled" | "failed") => {}', 'if preview["eligible"] != true || !preview["reason"].is_null() {return Err(',
           'let revision = task["revision"].as_u64().filter(|&n| n <= MAX_INTEGER)', 'let run = task["run"].as_u64().filter(|n| (1..=MAX_INTEGER).contains(n))',
           'Ok(Self {id: id.into(), revision, run})', final=True)
    follow(path, "Child::payload", 'json!({"childID":self.id,"revision":self.revision,"run":self.run})', final=True)
    follow(path, "State::current", 'self.request.location == app.location && app.id.as_deref() == Some(&self.request.preview.parent)', final=True)
    follow(path, "State::unresolved", 'matches!(self.status, Status::Sending | Status::Unknown(_))', final=True)
    follow(path, "available", 'app.can_write() && !app.remote_runtime() && !app.retirement_unsupported && app.session_info()["parentID"].is_null()')
    follow(path, "preview", 'if !available(app) || !app.composer.tasks_ready() || app.retirement.as_ref().is_some_and(State::unresolved) {return None;}',
           'for task in &page.tasks {if !seen.insert(field(task, "sessionID")?) {return None;}',
           'if let Ok(target) = Child::from_task(&page.parent, task) && !switcher::suppressed(app, &target.id) {targets.push(target);}',
           '(1..=100).contains(&targets.len()).then(|| Preview {parent: page.parent.clone(), targets})', final=True)
    follow(path, "report", 'if !state.current(app)', 'Status::Unknown(message) => {lines.push(message.clone()); if available(app) {check = Some(state.request.command.clone());}')
    follow(path, "remove", 'if preview(app).as_ref() != Some(&frozen) {return Err(', 'let command = new_id("remove")',
           'let request = Request {preview: frozen, location: app.location.clone(), command, check: false}; Ok(dispatch(app, request))', final=True)
    follow(path, "check", 'let Some(state) = app.retirement.as_ref().filter(|s| {s.current(app) && s.request.command == command '
           '&& matches!(s.status, Status::Unknown(_)) && available(app)}) else {return Action::None;};',
           'let request = Request {check: true, ..state.request.clone()}; dispatch(app, request)', adjacent=True, final=True)
    follow(path, "dispatch", 'app.retirement = Some(State {request: request.clone(), status: Status::Sending}); Action::Retire(request)', final=True)
    follow(path, "Request::body", '"receiptOnly":self.check,"targets":self.preview.targets.iter().map(Child::payload)')
    follow(path, "perform", 'client.call("session.subagent.removeFinished", Scope::Session(current.preview.parent.clone()), wire::encode(current.body()))')


def check_team_dispatch(follow):
    session = TUI + "session.rs"
    follow(session, "connected", 'Action::TeamTask(request) => {let client = client.clone(); jobs.spawn(async move {Reply::TeamTask(Box::new(task_control::perform(&client, *request).await))});}',
           'Action::Retire(request) => {let client = client.clone(); jobs.spawn(async move {Reply::Retired(retirement::perform(&client, request).await)});}',
           'Reply::TeamTask(reply) => task_control::settle(app, *reply)', 'Reply::Retired(reply) => {if retirement::settle(app, reply)',
           'Reply::Composer(session_gen, outcome) => if session_gen == state.session_gen {crate::composer::apply(app, outcome);}')
    follow(session, "App::disconnected", 'retirement::disconnect(self); task_control::disconnect(self); self.inspection = None;')
    follow(session, "App::settle_shells", 'self.shells = listing.shells; self.reconcile_task_controls();')
    follow(session, "shell_notice", 'app.reconcile_task_controls();')
    follow(TUI + "composer.rs", "apply", 'app.reconcile_task_controls();')
    path = TASK_CONTROL
    follow(path, "Ticket::current", 'app.location == self.location && app.id.as_ref() == Some(&self.view) && app.epoch == self.epoch', final=True)
    follow(path, "Verb::read", 'matches!(self, Self::Activity | Self::Output)', final=True)
    follow(path, "Verb::label", *(f'Self::{verb} => "{verb.lower()}"' for verb in ("Steer", "Pause", "Resume", "Stop", "Retry", "Activity", "Output")))
    follow(path, "Record::outstanding", 'matches!(self.phase, Phase::Pending | Phase::Unknown)', final=True)
    follow(path, "App::task_blocked", 'if !self.online || !self.fresh || self.session_sync_error.is_some()', 'agent && self.id.as_ref() != Some(&target.owner)',
           'let read = matches!(control, Control::Output | Control::Activity); if !read && !self.can_write()',
           'if agent && (!self.composer.tasks_ready() || target.run.is_none() || entry.revision.is_none())',
           'if !read && (self.retirement_unsupported || self.remote_runtime()) {return Some(',
           'if matches!(control, Control::Retry) && self.task_record(entry, false).is_some_and(|r| r.phase == Phase::Retried)',
           'r.ticket.current(self) && r.ticket.target == *target && r.ticket.action.read() == read && r.outstanding() && !(r.ticket.action == Verb::Pause && *control == Control::Stop)',
           'Control::Pause | Control::Steer(_) if !agent || !entry.running', 'Control::Resume if !agent || entry.state != "Paused"',
           'Control::Stop if !entry.active || entry.state == "Cancelling"', 'Control::Retry if !matches!(entry.state.as_str(), "Failed" | "Stopped" | "Cancelled")',
           'Control::Retry if entry.protected.as_deref() == Some("recovery pending")')
    follow(path, "App::control_task", 'let current = Roster::read(self); if !current.entries.iter().any(|e| {e.target == entry.target && e.revision == entry.revision '
           '&& e.state == entry.state}) || self.task_blocked(entry, &control).is_some() {return Action::None;}',
           'Control::Session => return Action::Switch(entry.target.id.clone())',
           *(f'Control::{verb} => Verb::{verb}' for verb in ("Pause", "Resume", "Stop", "Retry", "Output", "Activity")),
           'Control::Steer(input) => {if input.trim().is_empty() || input.encode_utf16().count() > 65536 {return Action::None;} text = Some(input); Verb::Steer}',
           'Target::shell(s).as_ref() == Some(&entry.target)', 'let Ok(id) = new_id("msg")',
           'let ticket = Ticket {id, view, location: self.location.clone(), epoch: self.epoch.clone(), target: entry.target.clone(), revision: entry.revision, action};',
           'items.retain(|r| {r.outstanding() || r.ticket.target != ticket.target || r.ticket.action.read() != action.read()});',
           'items.push(Record {ticket: ticket.clone(), status: action.pending().into(), phase: Phase::Pending, detail: None}); Action::TeamTask(Box::new(Request {ticket, text, shell}))', final=True)
    follow(path, "snapshot", 'let id = &ticket.target.id; let mut result = wire::read(client, "session.snapshot", Scope::Session(id.clone()),',
           'if data["session"]["id"] != *id || data["session"]["parentID"] != ticket.target.owner || data["sourceEpoch"] != ticket.epoch {return Err(', 'Ok(data)', final=True)
    follow(path, "dispatch", 'let t = &req.ticket; let target = &t.target; if client.source_epoch() != t.epoch {return Ok(Receipt::Refused(',
           'if t.action == Verb::Activity {return activity(&snapshot(client, t).await?).map(Receipt::Read);}',
           'if !client.has_matching_contract() && !t.action.read() {return Ok(Receipt::Refused(',
           'if let Some(shell) = &req.shell {if t.action == Verb::Output {let result = shell::output(client, &t.view, shell, 0)',
           'if result.info["time"]["started"] != target.started {return Err(', 'return Ok(Receipt::Read(text));}',
           'let (info, _) = match shell::verify(client, &t.view, shell).await',
           'if info["time"]["started"] != target.started || info["status"] != shell.status() {return Ok(Receipt::Refused(',
           'let action = if t.action == Verb::Retry {"restart"} else {"stop"}; ("session.team.shell.control", json!({"payload":{"shellID":target.id,"action":action}}))',
           'let mut params = json!({"parentID":target.owner,"childID":target.id,"expectedRun":target.run});',
           'if t.action == Verb::Stop {("session.subagent.cancel", json!({"params":params}))} else {params["expectedRevision"] = json!(t.revision);',
           'let mut payload = json!({"action":t.action.label()}); if let Some(text) = &req.text {payload["messageID"] = json!(t.id); payload["text"] = json!(text)}',
           '("session.subagent.control", json!({"params":params,"payload":payload}))',
           'let result = match client.call(operation, Scope::Session(target.owner.clone()), wire::encode(body)).await',
           'Err(e @ ycoding_client::Error::Server {..}) if !e.service_unavailable() => {return Ok(Receipt::Refused(crate::actions::failure(e)));}',
           'Err(e) => return Err(crate::actions::failure(e))', 'if target.kind == Kind::Agent {let task = &result["data"];',
           'let expected = target.run.map(|run| run + u64::from(t.action == Verb::Retry));',
           'if task["sessionID"] != target.id || task["parentID"] != target.owner || task["run"].as_u64() != expected {return Err(',
           'else if t.action == Verb::Retry && !field(&result, "shellID").is_some_and(|id| !id.is_empty() && id != target.id) {return Err(', 'Ok(Receipt::Accepted(match t.action')
    follow(path, "perform", 'dispatch(client, &request)', 'if result.is_err() && request.ticket.action == Verb::Steer',
           'snapshot(client, &request.ticket)', 'm["id"] == request.ticket.id && m["type"] == "user"', 'result = Ok(Receipt::Accepted(', 'Reply(request.ticket, result)', final=True)
    follow(path, "settle", 'let current = ticket.current(app);', 'find(|r| r.ticket == ticket && r.phase == Phase::Pending) else {return;};',
           'record.phase = Phase::Settled;', 'if ticket.action == Verb::Retry {record.phase = Phase::Retried;}',
           'Ok(Receipt::Refused(why)) => record.status = terminal::safe(&why)', 'Err(error) if ticket.action.read() => record.status = terminal::safe(&error)',
           'Err(error) => {record.phase = Phase::Unknown;', 'if current && !ticket.action.read() {match ticket.target.kind {Kind::Shell => app.shell_sync.ask(), Kind::Agent => app.composer.refresh_tasks()}}', final=True)
    follow(path, "disconnect", 'filter(|r| r.phase == Phase::Pending)', 'record.phase = if record.ticket.action.read() {Phase::Settled} else {Phase::Unknown};')
    follow(path, "App::reconcile_task_controls", 'if !self.online || !self.fresh || !self.team_actions.items.iter().any(|r| r.phase == Phase::Unknown && r.ticket.current(self)) {return;}',
           'self.composer.page.as_ref().filter(|_| self.composer.tasks_ready())', 'self.team_actions.items.retain(|record|',
           'if record.phase != Phase::Unknown || self.id.as_ref() != Some(&t.view) || self.epoch != t.epoch || self.location != t.location {return true;}',
           'return t.action != Verb::Stop || !self.shells.iter().any(|s| {Target::shell(s).as_ref() == Some(&t.target) && matches!(s.status(), "exited" | "stopped" | "failed")});',
           'page.filter(|p| p.parent == t.target.owner)', 'task["sessionID"] == t.target.id && task["parentID"] == t.target.owner',
           'let Some(observed) = Target::agent(task) else {return true;}; if observed.started != t.target.started || observed.run > t.target.run {return false;}',
           'if observed != t.target || task["revision"].as_u64() <= t.revision {return true;}',
           '!matches!((t.action, field(task, "state")), (Verb::Pause, Some("paused")) | (Verb::Resume, Some("running")) '
           '| (Verb::Stop, Some("cancelling")) | (_, Some("completed" | "failed" | "cancelled" | "lost")))});', final=True)


def check_team_sources(sources):
    errors = ["missing Team source: " + path for path in TEAM_PATHS if not sources.get(path)]
    if not errors:
        follow = source_bindings(sources, errors)
        check_team_roster(sources, follow, errors)
        check_team_inspection(follow)
        check_team_retirement(follow)
        check_team_dispatch(follow)
    return errors


def check_team_targets(sources):
    errors = ["missing Team action target: " + path for path in TEAM_TARGETS if not sources.get(path)]
    if errors:
        return errors
    follow = source_bindings(sources, errors)
    detail = TUI + "session/destinations"
    follow(detail + ".rs", "App::open_voice_input", 'let action = self.show_destination("setvoice"); let input = Device::Microphone.row(self);',
           'detail.selected_key = Some(input.identity); detail.inspect = Some(Inspection::Device(Device::Microphone));')
    follow(detail + ".rs", "Detail::input", 'if let Do::Inspect(device) = row.action {self.inspect = Some(match device {Some(device) => Inspection::Device(device), None => Inspection::Detail(')
    follow(detail + "/preferences.rs", "content", 'Device::Microphone.row(app), Device::Output.row(app)')
    follow(detail + "/preferences.rs", "Device::row", 'Self::Microphone => ("Input",', 'Self::Output => ("Output",', 'Row::new(label, device, Do::Inspect(Some(self))).describe(guidance)', final=True)
    follow(detail + "/presentation.rs", "Detail::overlay", 'Some(Inspection::Device(device)) => {let row = device.row(app);', 'Device::Microphone =>', 'Device::Output =>')
    follow(detail + "/presentation.rs", "Detail::draw", 'if let Some(sheet) = self.overlay(app, size) {view.overlay(sheet, self.scroll);} view', final=True)
    follow(TUI + "shell.rs", "verify", 'let owner = session(client, &shell.owner).await?;', 'if shell.location.as_ref().is_some_and(|known| *known != place)',
           'if root(client, owner, &direct).await?["id"] != view["id"] {return Err(invalid());}', '"shell.get", Scope::Location(place.clone())',
           'if field(&info, "id") != Some(&shell.id) || field(&info["metadata"], "sessionID") != Some(&shell.owner) {return Err(invalid());} Ok((info, place))', final=True)
    follow(TUI + "shell.rs", "output", 'let (info, location) = verify(client, view, shell).await?;',
           'read(client, "shell.output", Scope::Location(location), json!({"params":{"id":shell.id},"query":{"location":place,"cursor":cursor,"limit":65536}}))',
           'more: next > cursor && next < size})', final=True)
    follow(RUNTIME + "handlers.rs", "standard", 'dispatcher.handle_encoded("session.snapshot", session_snapshot)?;',
           'dispatcher.handle("session.subagent.cancel", session_subagent::cancel)?;')
    follow(RUNTIME + "session_subagent.rs", "cancel", 'let parent = invocation.session(&request.params.parent_id)?;',
           'let child = convert::identifier::<session::Id>(&request.params.child_id)?;',
           'core.orchestration.cancel_expected(&parent, &child, request.params.expected_run).await.map_err(failure)?;',
           'Ok(v5::SessionSubagentCancelResult {data: task_reply(&core.orchestration, &task, None).await?})', final=True)
    service = CORE + "session/orchestration/service.rs"
    follow(service, "Service::check_run", 'let current = self.run_of(child_id)?; if current != expected {return Err(Error::Conflict(')
    follow(service, "Service::cancel_expected", 'let _guard = self.lock(child_id.as_lossless()).await; let row = self.owned(parent_id, child_id)?; self.check_run(child_id, expected_run)?;',
           'if !["starting", "running", "waiting", "paused", "supervising"].contains(&state.as_str()) {return Err(',
           'self.request_cancel(child_id).await?; match self.execution.interrupt(child_id).await',
           'self.publish(child_id, Change::Cancelled, None).await?; self.current(child_id)', final=True)
    shell = RUNTIME + "remote_derived/session.rs"
    follow(RUNTIME + "remote_derived/mod.rs", "register", 'dispatcher.handle("session.team.shell.control", session::shell_control)?;')
    follow(shell, "owned_shell", 'let scoped = target::session_recorded_async(invocation).await?;', 'platform.shell.get(id).await', 'let owner = owner(&shell)',
           'let member = target::verify_recorded_async(core, &owner).await?;', 'if scoped.parent_id.is_some() {if member.id != scoped.id {return Err(',
           'else if !target::descends(', '&scoped, &member) {return Err(', 'if member.location != location {return Err(', 'return Ok((platform, member, shell));')
    follow(shell, "shell_control", 'let id = convert::identifier::<shell::Id>(&request.payload.shell_id)?;', 'let (platform, member, job) = owned_shell(&invocation, &id).await?;',
           'match action.as_str() {Some("stop") => platform.shell.stop(&id).await', 'Some("restart") =>', 'if services.runner.location() != &member.location',
           'services.runner.external_scope(', '!cancelled.load(std::sync::atomic::Ordering::Acquire) && shell.restart_current(&check_id)',
           'let (timeout, memory) = platform.shell.claim_restart(&id)',
           '.field("command", &job.command).field("workdir", &job.cwd).field("background", &true).field("timeout", &(timeout as f64)).optional("memory_limit_mb", &memory.map(|n| n as f64))',
           'let settlement = scope.materialization.invoke("shell", input, scope.context).await', 'let Some(output) = settlement.output else {return Err(',
           'let Some(JsonValue::String(new_id)) = fields.get(&"shellID".into()) else {return Err(', 'result.shell_id = Some(convert::wire(new_id));', 'Ok(result)', final=True)
    platform = CORE + "platform/shell/mod.rs"
    follow(platform, "Shell::stop", 'if session.status()? == Status::Running', 'session.control()?.kill(TERMINATION).await?;', 'wait(&session).await.map(|_| ())', final=True)
    follow(platform, "Shell::claim_restart", 'if session.status()? == Status::Running || !session.settled() || session.hidden.load(Ordering::Acquire) '
           '|| session.restarting.swap(true, Ordering::AcqRel) {return Err(', 'Ok(session.limits)', final=True)
    follow(platform, "Shell::restart_current", 'session.restarting.load(Ordering::Acquire) && !session.hidden.load(Ordering::Acquire) && !session.removing.load(Ordering::Acquire)})', final=True)
    return errors


def terminal_inspection(inventory, surfaces):
    inventory.errors += check_team_sources(surfaces)
    inventory.errors += check_team_targets({path: surfaces[path] if path in surfaces else production(read(path)) for path in TEAM_TARGETS})
    history = TUI + "session/recorded_history.rs"
    retirement = TUI + "session/retirement.rs"
    reader = action_paths(INSPECTION, "Pick", {
        INSPECTION: production(block(INSPECTION, "fn layout(", "\n    }")),
        history: production(block(history, "fn list(", "\n    }")),
    }, {(INSPECTION, "apply"): production(block(INSPECTION, "fn apply(", "\n    }"))})
    picks = action_paths(TEAM, "Pick", {TEAM_PANEL: surfaces[TEAM_PANEL]}, {(TEAM, "apply"): production(block(TEAM, "fn apply(", "\n    }"))})
    inventory.errors += compare(set(variants(INSPECTION, "Pick")), reader.keys(), "recorded history action paths")
    inventory.errors += compare(set(variants(TEAM, "Pick")), picks.keys(), "Team action paths")
    if reader.keys() & picks.keys() != {"Close"}:
        inventory.errors.append("ambiguous or missing common inspection action: " + TEAM)
    if not {"Scope", "Control"} <= picks.keys():
        inventory.errors.append("missing Team filter or control path: " + TEAM_PANEL)
        return
    shared = "Active inspection surface or request; current state, scope and authority permit this action"
    for name, path in reader.items():
        if name == "Close" and name in picks:
            path += ";" + picks[name]
        inventory.add("tui.inspection", name, "Terminal inspection · " + name, name, path, "journey", shared, "TUI")
    identities = {"Page": "Tasks", "Manage": "Inspect", "Agents": "More", "More": "Menu"}
    triggers = {"Page": "Newer agents", "Agents": "Manage individual agents", "Shells": "Open shell output", "Processes": "Team & processes",
                "Refresh": "Refresh agents", "Remove": "Remove finished agents", "Confirm": "Confirm removal", "Check": "Check removal receipt",
                "Search": "Find a task", "Keep": "Keep task", "Stop": "Stop task", "Clear": "Clear filters"}
    retirement_paths = {"Remove": "preview", "Confirm": "remove", "Check": "check", "Report": "report"}
    for pick in picks.keys() - {"Close", "Scope", "Control"}:
        name, trigger = identities.get(pick, pick), triggers.get(pick, pick)
        aliases = ("Older agents", "Newer", "Older") if pick == "Page" else ()
        path = picks[pick]
        scope = "Team & shells; current selection, mode and authority permit this action"
        if pick in retirement_paths:
            path += " → " + retirement + "#" + retirement_paths[pick]
            scope = {"Remove": "Finished tab; unfiltered page with a verified removal preview and no outstanding command",
                     "Confirm": "Matching local runtime; same frozen parent, child IDs, revisions and runs",
                     "Report": "Finished tab; outcome of a prior removal command",
                     "Check": "Matching local runtime; check only the unresolved command and original selection"}[pick]
        if pick in triggers and '"' + trigger + '"' not in surfaces[TEAM_PANEL]:
            inventory.errors.append(f"missing Team trigger {trigger}: {TEAM_PANEL}")
        inventory.add("tui.inspection", name, "Terminal inspection · " + ("Agent pages" if pick == "Page" else trigger), trigger, path, "journey", scope, "TUI", aliases)
    filters = {"All": "Active", "Finished": "Finished", "Agents": "Running agents", "Shells": "Running shells", "Held": "Held"}
    inventory.errors += compare(set(variants(ROSTER, "Filter")), filters.keys(), "Team filters")
    for variant, title in filters.items():
        if variant in {"All", "Finished"}:
            path = TEAM_PANEL + "#Filter::" + variant + " → " + picks["Scope"]
        else:
            path = TUI + "atelier.rs#Filter::" + variant + " → " + TUI + "session.rs#perform_intent → " + INSPECTION + "#open_team"
        path += " → " + TEAM + "#entries → " + ROSTER + "#Filter::matches"
        scope = {"All": "active work", "Finished": "finished work", "Held": "waiting or paused agents"}.get(variant, title.lower())
        inventory.add("tui.inspection", title, "Terminal inspection · " + title, title, path, "journey", "Current Team roster; " + scope, "TUI")
    controls = action_paths(ROSTER, "Control", {
        TEAM: production(block(TEAM, "fn controls(", "\n    }")),
        TEAM_PANEL: production(block(TEAM_PANEL, "fn detail(", "\n    }")),
    }, {(TASK_CONTROL, "control_task"): production(block(TASK_CONTROL, "fn control_task(", "\n    }"))})
    labels = dict(re.findall(r'Control::(\w+)(?:\(_\))?=>"([^"]+)"', publication_method(surfaces[TEAM_PANEL], "label")))
    scopes = {"Steer": "Running child; nonblank guidance with a fresh message ID", "Pause": "Running child at a Step boundary",
              "Resume": "Paused child; same run", "Stop": "Confirm the selected active child run or shell before stopping",
              "Retry": "Failed or cancelled child or stopped, failed or cancelled shell; new run or shell identity required",
              "Activity": "Child Session snapshot for the selected owner and runtime", "Output": "Output for the same shell start time",
              "Session": "Open the selected child Session"}
    for group, entries in (("actions", controls), ("labels", labels), ("eligibility", scopes)):
        inventory.errors += compare(set(variants(ROSTER, "Control")), entries.keys(), "Team control " + group)
    for name in controls.keys() & labels.keys() & scopes.keys():
        origin, _, handler = controls[name].partition(" → ")
        path = origin + " → " + picks["Control"] + " → " + TEAM + "#task → " + handler
        scope = scopes[name]
        if name != "Session":
            targets = []
            if name == "Output":
                targets.append(TUI + "shell.rs#output")
            elif name == "Activity":
                targets.append(TASK_CONTROL + "#snapshot")
            else:
                targets.append(RUNTIME + "session_subagent.rs#" + ("cancel" if name == "Stop" else "control"))
                if name in {"Stop", "Retry"}:
                    targets.append(RUNTIME + "remote_derived/session.rs#shell_control")
            path += " → " + TASK_CONTROL + "#dispatch → " + ";".join(targets) + " → " + TASK_CONTROL + "#settle"
        if name not in {"Session", "Activity", "Output"}:
            scope = "Matching local runtime and current selection; " + scope
        inventory.add("tui.team_control", name, "Terminal Team · " + labels[name], labels[name], path, "journey", scope, "TUI")


def terminal_actions(inventory):
    session = TUI + "session.rs"
    detail = TUI + "session/destinations.rs"
    surfaces = {file: production(read(file)) for file in source_files(TUI, "**/*.rs")}
    terminal_inspection(inventory, surfaces)
    modules = {"conversation": "chat", "insights": "insight", "transfer": "transfer", "work": "work", "meeting": "meeting"}
    registry = {file: code for file, code in surfaces.items() if file == detail or file.startswith(detail[:-3] + "/")}
    inventory.require(detail, "detail.input(self, key, size)", "self.activate(app, action)", "self.invoke_detail(intent, size)")
    add_actions(inventory, "tui.detail", detail, "Do", registry,
                {(detail, fn): production(block(detail, "fn " + fn + "(", "\n    }")) for fn in ("input", "activate", "invoke_detail")},
                omit={"Chat", "Insights", "Transfer", "Work", "Meeting", "Specimen"})
    inventory.errors += compare(set(modules), {Path(file).stem for file, code in registry.items() if "enum Intent {" in code},
                                "terminal destination intent modules")
    for module, prefix in modules.items():
        path = TUI + "session/destinations/" + module + ".rs"
        methods = [prefix + "_action"]
        if module != "transfer":
            methods.append(prefix + "_intent")
        inventory.require(detail, *("self." + fn + "(" for fn in methods))
        add_actions(inventory, "tui." + ("meeting_view" if module == "meeting" else module), path, "Intent", {path: surfaces[path]},
                    {(path, fn): production(block(path, "fn " + fn + "(", "\n    }")) for fn in methods},
                    contract="media" if module == "meeting" else "journey")

    path = TUI + "session/destinations/transfer.rs"
    labels = dict(re.findall(r'Self::(\w+) => "([^"]+)"', block(path, "fn title(self)", "\n    }")))
    inventory.errors += compare(set(variants(path, "Format")), labels.keys(), "terminal transfer formats")
    for name, label in labels.items():
        inventory.require(path, "Format::" + name, "preview.format.title()")
        inventory.add("tui.transfer_format", name, "Terminal export · " + label, label, path + "#Format::" + name + " → " + path + "#title",
                      "journey", "Current transcript or chosen attachment; preview is not a save", "TUI")
    path = TUI + "atelier.rs"
    offers = {file: code for file, code in surfaces.items() if file == path or re.search(r'atelier::(?:\{[^}]*\bIntent\b|Intent\b)', code)}
    inventory.require(session, "self.perform_intent(intent, size)")
    add_actions(inventory, "tui.atelier", path, "Intent", offers,
                {(session, "perform_intent"): production(block(session, "fn perform_intent(", "\n    }"))},
                qualifiers={file: r'\bIntent' for file in offers})

    linked = {"projects": ["project_members", "project_views"], "connect": ["authorize", "services"],
              "services": ["account", "manage", "controls"]}
    routers = {"projects": ("Write", "execute"), "workspaces": ("Write", "write"), "operations": ("Request", "respond"),
               "actions": ("Op", "request"), "authorize": ("Request", "perform"), "connect": ("Request", "perform"),
               "services": ("Request", "perform")}
    for module in ("composer", "drafting", "switcher", "history", "navigate", "dot_thread", "files", "system"):
        routers[module] = ("Op", "perform")
    routers_found = {file.removeprefix(TUI).removesuffix(".rs") for file, code in surfaces.items()
                     if re.search(r'\benum (?:Write|Op|Request) \{', code)}
    inventory.errors += compare(routers.keys() | {"usage", "meeting", "interaction", "audio_linux", "graphics/store"},
                                routers_found, "terminal request routers")
    for module, (enum, fn) in routers.items():
        path = TUI + module + ".rs"
        caller = TUI + {"connect": "services.rs", "authorize": "connect.rs"}.get(module, "session.rs")
        inventory.require(caller, module + "::" + ("perform" if module == "actions" else fn) + "(")
        origins = {TUI + name + ".rs": surfaces[TUI + name + ".rs"] for name in [module, *linked.get(module, [])]}
        qualifiers = {file: r'\bconnect::Request' if module == "connect" and file != path else r'(?<!:)\b' + enum for file in origins}
        add_actions(inventory, "tui." + module, path, enum, origins, {(path, fn): production(block(path, "fn " + fn + "(", "\n}"))},
                    qualifiers=qualifiers)
    inventory.require(TUI + "actions.rs", "request(id, op, version)")
    path = TUI + "operations.rs"
    inventory.require(path, "perform(client, acts).await", "match act.call()")
    add_actions(inventory, "tui.operation", path, "Act", {path: surfaces[path]},
                {(path, "call"): production(block(path, "fn call(", "\n    }"))}, dispatch="Self")
    for module in ("meeting", "interaction"):
        path = TUI + module + ".rs"
        inventory.require(path, "op.name()", "wire::read(client, operation, scope, request)")
        offers = {path: surfaces[path]}
        if module == "meeting":
            for extra in (TUI + "meeting/engineering.rs", TUI + "meeting/engineering/media.rs"):
                offers[extra] = surfaces[extra]
        add_actions(inventory, "tui." + module + "_request", path, "Op", offers,
                    {(path, "name"): production(block(path, "fn name(self)", "\n    }"))}, dispatch="Self")
    path = TUI + "swarm/team.rs"
    inventory.require(TUI + "swarm.rs", "team::key(app, self, &nodes, key)", "team::draw(")
    inventory.require(path, "menu_key(page, key, click)", "row.stop(app, &nodes[row.node])")
    for enum, family in (("Control", "tui.swarm"), ("Filter", "tui.swarm_filter")):
        add_actions(inventory, family, path, enum, {path: surfaces[path]},
                    {(path, fn): production(block(path, "fn " + fn + "(", "\n}")) for fn in ("key", "menu_key")},
                    qualifiers={path: r'control: Control' if enum == "Control" else r'\bFilter'})
    path = TUI + "usage.rs"
    inventory.require(session, "crate::usage::read(&client, &location, request)")
    inventory.require(path, "request.payload()", "controls::resolve(client, target)", "Sort::from_key(key)", "Key::Char(sort.bind())", '"sort": sort.wire()')
    add_actions(inventory, "tui.usage_request", path, "Request", {file: surfaces[file] for file in (path, TUI + "usage/controls.rs")},
                {(path, "payload"): production(block(path, "fn payload(", "\n    }"))}, dispatch="Self", contract="report")
    keys = dict(re.findall(r"Self::(\w+) => '(.)'", block(path, "fn bind(self)", "\n    }")))
    choices = dict(re.findall(r"'(.)' => Self::(\w+)", block(path, "fn from_key(", "\n    }")))
    names = dict(re.findall(r'Self::(\w+) => "(\w+)"', block(path, "fn wire(self)", "\n    }")))
    if set(variants(path, "Sort")) != names.keys() or names.keys() != keys.keys() or {v: k for k, v in keys.items()} != choices:
        inventory.errors.append("terminal Usage sort shortcuts do not match the submitted query fields")
    for name, field in names.items():
        inventory.add("tui.usage_sort", name, "Terminal Usage sort · " + field, field,
                      path + "#from_key → " + path + "#wire", "report", "Sortable report; key " + keys[name], "TUI")


def screen_index(inventory, client, path, pattern, count):
    screens = re.findall(pattern, production(read(path)))
    if [int(number) for number, _ in screens] != list(range(1, count + 1)):
        inventory.errors.append(f"missing, reordered or duplicate {client} screen IDs")
    for number, label in screens:
        if client == "Web" and number == "69":
            inventory.errors += check_palette_sources({source: production(read(source)) for source in PALETTE_PATHS})
            owner = (path + "#69 → " + WEB + "shell.tsx#WideWorkspace;" + PHONE + "navigation.ts#routeFrom;"
                     + PHONE + "navigation.ts#createPhoneNavigation → " + PHONE + "workspace.tsx#PhoneWorkspace → " + PALETTE_OWNER)
            inventory.add("web.screen", "screen_69", f"Web 69 · {label}", "Screen 69", owner, "journey",
                          "Command catalog page in the current workspace; only actions available in this scope can run",
                          "Web,mobile", ["#screen/69"])
            continue
        inventory.add(client.lower() + ".screen", "screen_" + number, f"{client} {number} · {label}",
                      "Screen " + number, path + "#" + number, "journey", "Screen index navigation; destination prerequisites apply",
                      client)


def desktop(inventory):
    path = DESKTOP + "gpui_host/screen_index.rs"
    inventory.require(path, "fn open_screen_destination(", "fn screen_index_action(")
    screen_index(inventory, "Desktop", path, r'ScreenEntry\s*\{\s*id:\s*(\d+),\s*group:\s*"[^"]+",\s*label:\s*"([^"]+)"',
                 int(one(r"const TOTAL_SCREENS: usize = (\d+)", read(path))))
    for file, kind, family, label in [("ui", "Page", "page", "page"), ("management", "Tab", "management", "management"),
                                      ("workbench", "PanelId", "panel", "panel"), ("usage", "View", "usage", "Usage")]:
        path = DESKTOP + file + ".rs"
        for name in variants(path, kind):
            display = re.search(r'Self::' + name + r' => "([^"]+)"', read(path)) if kind != "Page" else None
            trigger = display[1] if display else name
            inventory.add("desktop." + family, name, f"Desktop {label} · {trigger}", trigger, path + "#" + kind,
                          "report" if kind == "View" else "journey", "Native " + label + " available", "Desktop")
    path = DESKTOP + "presentation.rs"
    inventory.require(DESKTOP + "settings.rs", "Presentation::parse(value.as_ref())", "next.to_json().to_string()")
    inventory.require(DESKTOP + "gpui_host.rs", "settings::load_presentation(", "settings::save_presentation(")
    decoder = block(path, "impl Presentation {", "pub fn to_json(")
    encoder = block(path, "pub fn to_json(self)", "pub fn palette(")
    fields = set(re.findall(r'(?:object\s*\.get|word)\("(\w+)"\)', decoder))
    nested = set(re.findall(r'diff\.get\("(\w+)"\)', decoder))
    inventory.errors += compare(fields | nested, set(re.findall(r'"(\w+)":', encoder)), "Desktop presentation fields")
    for key in fields - {"diff"} | {"diff." + field for field in nested}:
        inventory.add("desktop.preference", key, "Desktop preference · " + key, "presentation." + key,
                      path + "#Presentation::parse", "setting", "Saved presentation for this installation", "Desktop")
    path = DESKTOP + "gpui_host/session_tools.rs"
    inventory.require(path, "fn open_tools(", "fn tools_panel(", "if selected == Tab::Draft { selected.label()",
                      "buttons.choice(tab.label(),", "Event::Tab(tab)")
    labels = dict(re.findall(r'Self::(\w+) => "([^"]+)"', block(path, "impl Tab {", "fn field(")))
    inventory.errors += compare(set(variants(path, "Tab")), labels.keys(), "Desktop Session action tabs")
    for name, label in labels.items():
        inventory.require(path, "Tab::" + name)
        inventory.add("desktop.session", name, "Desktop Session · " + label, label, path + "#Tab::" + name, "journey",
                      "Chat is active and the required Session revision or draft is available", "Desktop")
    desktop_usage(inventory)
    desktop_actions(inventory)
    path = DESKTOP + "gpui_host/settings_pages.rs"
    rows = block(path, "const SEARCH_ITEMS:")
    matches = re.findall(r'SearchItem\s*\{\s*page_id:\s*(\d+),\s*label:\s*"([^"]+)"', rows)
    if len(matches) != rows.count("SearchItem {"):
        inventory.errors.append("unmapped Desktop settings entry")
    for number, label in matches:
        inventory.add("desktop.setting.page_" + number, label, "Desktop settings · " + label,
                      number + " · " + label, path + "#SEARCH_ITEMS", "journey", "Settings page " + number, "Desktop")
    path = DESKTOP + "slash.rs"
    rows = block(path, "const BUILT_IN_SLASH_COMMANDS:")
    inventory.require(path, "BUILT_IN_SLASH_COMMANDS.iter()")
    inventory.require(DESKTOP + "commands.rs", '"share" | "unshare" => Effect::Note(SHARING_UNAVAILABLE.into())',
                      'crate::slash::composer_slash(text, &[])', 'Effect::Note(unavailable(&name, &args))')
    matches = re.findall(r'command\(\s*"([^"]+)",\s*&\[([^]]*)\],\s*"([^"]+)"', rows)
    if len(matches) != rows.count("command("):
        inventory.errors.append("unmapped Desktop slash command")
    for name, aliases, description in matches:
        availability = "Command is advertised in this context; requires a supported native effect"
        if name in {"share", "unshare"}:
            availability = "Sharing unsupported; availability notice only, no change sent"
        inventory.add("desktop.command", name, "Desktop · " + description, "/" + name, path + "#BUILT_IN_SLASH_COMMANDS",
                      "journey", availability, "Desktop", ["/" + key for key in literals(aliases)])
    path = DESKTOP + "keyboard.rs"
    inventory.require(path, 'id: "palette"', '.chain(advertised_slash_commands().map(|command|', 'id: command.name,')
    shortcuts = set()
    for action, label, key, modifier, scope in re.findall(
        r'shortcut\(\s*"([^"]+)",\s*"([^"]+)",\s*"([^"]+)",\s*Modifier::(\w+),\s*Context::(\w+)', block(path, "const SHORTCUTS:")
    ):
        shortcuts.add(action)
        inventory.add("desktop.binding", action, "Desktop shortcut · " + label, action, path + "#SHORTCUTS",
                      "shortcut", f"{scope} focus; default {modifier}+{key}", "Desktop")
    if len(shortcuts) != block(path, "const SHORTCUTS:").count("shortcut("):
        inventory.errors.append("unparsed Desktop keyboard binding")
    for action, _, label in matches:
        if action not in shortcuts:
            inventory.add("desktop.binding", action, "Desktop shortcut · " + label, action, path + "#keyboard_actions",
                          "shortcut", "Bound by owner and allowed in focused native context", "Desktop")
    path = DESKTOP + "palette.rs"
    inventory.require(path, "advertised_slash_commands()", "workbench_actions()", "fn native_actions(",
                      "for (id, label, page, detail) in DESTINATIONS", "effect(&action.run, &connected).is_some()")
    body = production(read(path))
    sections = block(path, "impl Group {", "\n}")
    headings = dict(re.findall(r'Self::(\w+) => "([^"]+)"', sections))
    order = set(re.findall(r'Self::(\w+)', sections.split("pub fn label", 1)[0]))
    inventory.errors += compare(set(variants(path, "Group")), order | {"Results"}, "Desktop command groups")
    inventory.require(path, "Group::ORDER.into_iter()", "Group::Results, ranked.into_iter()")
    inventory.require(DESKTOP + "gpui_host/command_sheet.rs", "group.label().to_uppercase()")
    for group in order | {"Results"}:
        inventory.add("desktop.palette_group", group, "Desktop commands · " + headings[group], headings[group],
                      path + "#Group::" + group, "journey", "Palette has a matching action in this group", "Desktop")
    dynamic = set(re.findall(r'\baction\(\s*&format!\("([^"]+)"', body))
    inventory.errors += compare(dynamic, {"workbench-{}-{id}", "gate-{}-{}", "go-{id}", "open-{}", "theme-{id}",
                                          "command-{name}", "session-{kind}"}, "Desktop palette factories")
    for name in re.findall(r'\baction\(\s*"([^"]+)"', body):
        inventory.add("desktop.palette", name, "Desktop command · " + name, name, path + "#" + name,
                      "journey", "Palette shows action in current context", "Desktop")
    for name, label in re.findall(r'\(\s*"([\w-]+)",\s*"([^"]+)",\s*Page::', block(path, "const DESTINATIONS:")):
        inventory.add("desktop.palette", "go-" + name, "Desktop · Go to " + label, "go-" + name, path + "#DESTINATIONS",
                      "journey", "Destination differs from selected page", "Desktop")
    for kind, label in re.findall(r'\(\s*"(\w+)",\s*"([^"]+)"', block(path, "for (kind, label) in [", "] {")):
        inventory.add("desktop.palette", "session-" + kind, "Desktop · " + label, "session-" + kind,
                      path + "#actions", "journey", "Selected Session and applicable lifecycle action", "Desktop")
    for choice in variants(path, "Answer"):
        answer = block(path, "impl Answer {", "pub enum Run {")
        label, key = re.findall(r'Self::' + choice + r' => "([^"]+)"', answer)
        inventory.add("desktop.palette", "gate-" + choice, "Desktop · " + label, "gate-*-" + key, path + "#Answer",
                      "safeguard", "Pending gate offers this response to its owner", "Desktop")
    inventory.add("desktop.palette", "open", "Desktop · Open a Session", "open-*", path + "#actions", "journey",
                  "Session visible in current navigation group", "Desktop")
    for name, title in re.findall(r'\(\s*"([\w-]+)",\s*"([^"]+)"', block(path, "const THEMES:")):
        inventory.add("desktop.theme", name, "Desktop theme · " + title, name, path + "#THEMES", "journey",
                      "Theme differs from current selection", "Desktop")
    path = DESKTOP + "workbench.rs"
    for panel in variants(path, "PanelId"):
        for action in variants(path, "Op"):
            targets = variants(path, "Edge") if action == "Dock" else [""]
            for target in targets:
                name = " ".join(filter(None, (panel, action, target)))
                inventory.add("desktop.layout", name, "Desktop panel · " + name, name, path + "#Op", "journey",
                              "Panel state and available area permit action", "Desktop")
    path = DESKTOP + "gpui_host/panels.rs"
    for name in re.findall(r'settings_section\(\s*"([^"]+)"', production(read(path))):
        inventory.add("desktop.section", name, "Desktop section · " + name, name, path + "#settings_section", "journey",
                      "Settings section shown", "Desktop")
    desktop_overlays(inventory)


def check_context_screen_sources(sources):
    errors = []
    follow = source_bindings(sources, errors)
    host = DESKTOP + "gpui_host.rs"
    tools, index, panel = (DESKTOP + "gpui_host/" + file + ".rs" for file in ("session_tools", "screen_index", "companion"))
    follow(tools, "Tab::screen", 'Self::Recall => Some((80, "Cue & Recall"))')
    follow(tools, "Desktop::open_session_screen", 'let tab = match screen_id {', '80 => Tab::Recall', 'if self.state.chat.session.is_none()')
    follow(tools, "Desktop::tools_panel", 'if let Some((screen, title)) = editor.tab.screen() {',
           'return self.tool_page(editor, screen, title, content, buttons, narrow);')
    follow(tools, "Desktop::tool_page", '.when(screen == 80, |page| {page.child(',
           '.child(self.button("recall-view-context", "View context", None, Action::OpenScreen(14)))')
    follow(host, "Desktop::handle", 'let navigates = matches!(action, Action::OpenScreen(_)',
           'if !navigates || !self.tool_page_open() || !self.leave_tool_page(window, cx) {return;}',
           'Action::OpenScreen(id) => {', 'self.open_screen_destination(id, window, cx);}')
    follow(tools, "Desktop::leave_tool_page", 'editor.pending_edit.is_some() || editor.tab.holds_draft() && !editor.text().trim().is_empty()',
           'if unsent {', 'return false;} self.close_tools(window, cx); true', final=True)
    follow(index, "Desktop::open_screen_destination", 'self.route_screen(id, Origin::Jump, window, cx);', final=True)
    follow(index, "Desktop::route_screen", 'if let Some(action) = companion_action_for_screen(id) {',
           'self.handle_companion(action, window, cx); cx.notify(); return;}', '73..=76 | 78..=80 => {', 'self.open_session_screen(id, window, cx);')
    follow(index, "companion_action_for_screen", '14 | 15 | 40 | 41 => Some(super::companion::Action::OpenContextScreen(id))')
    follow(panel, "is_deferred_open", 'matches!(action, Action::Show(_) | Action::OpenContextScreen(_) | Action::OpenUsageScreen(_))', final=True)
    follow(panel, "Desktop::handle_companion", 'if is_deferred_open(&action) {self.apply_companion_open(action, window, cx); return;}')
    apply = ('apply_context_screen(&mut self.companion.selected_source, &mut self.companion.expanded_category, '
             '&mut self.companion.selected_turn, id, first_child, first_compaction);')
    follow(panel, "Desktop::apply_companion_open", apply + 'Action::Tab(Tab::Context)', apply + 'Some(self.companion.state.show(Tab::Context))')
    follow(panel, "apply_context_screen", 'match id {14 => {*selected_source = None; *expanded_category = None; *selected_turn = None;}')
    return errors


def desktop_actions(inventory):
    host = DESKTOP + "gpui_host.rs"
    base = DESKTOP + "gpui_host/"
    app = DESKTOP + "application.rs"
    sources = {file: production(read(file)) for file in source_files(base, "**/*.rs")}
    modules = {"account": "account_action", "atelier/board": "board_action", "companion": "handle_companion",
               "evidence": "evidence_action", "files": "files_action", "management_console": "management_action",
               "reading": "reading_action", "screen_index": "screen_index_action", "office": "office_action",
               "session_tools": "handle_tool", "services": "handle_service_form", "meeting": "meeting_action",
               "voice": "voice_action", "voice_lab": "voice_lab_action", "live_control": "live_action",
               "interaction": "handle_interaction", "invitation": "act"}
    kinds = {name: "Action" for name in modules}
    kinds.update({"office": "OfficeAction", "session_tools": "Event", "services": "Form",
                  "companion/usage_dock": "DockAction"})
    declared = {file.removeprefix(base).removesuffix(".rs") + ":" + enum for file, code in sources.items()
                for enum in re.findall(r'\benum (Action|OfficeAction|Form|Event|DockAction) \{', code)}
    inventory.errors += compare({module + ":" + kind for module, kind in kinds.items()}, declared, "Desktop action registries")
    sources[host] = production(read(host))
    inventory.errors += check_context_screen_sources(sources)
    tools, index, panel = (base + file + ".rs" for file in ("session_tools", "screen_index", "companion"))
    inventory.add("desktop.session_tools", "ViewContext", "Desktop session tools · View Context", "ViewContext",
                  tools + "#Desktop::tool_page → " + host + "#Desktop::handle → " + index + "#Desktop::open_screen_destination → "
                  + index + "#Desktop::route_screen → " + index + "#companion_action_for_screen → " + panel + "#Desktop::handle_companion → "
                  + panel + "#Desktop::apply_companion_open → " + panel + "#apply_context_screen", "journey",
                  "Cue & Recall page in an open Session; leaving the page must not discard an unsent draft", "Desktop", ["View context", "Action::OpenScreen(14)"])
    handle = production(block(host, "fn handle(", "\n    }"))
    qualifiers = {file: (r'\b(?:super::Action|gpui_host::Action|HostAction)' if file != host and "enum Action {" in code
                         else r'\b(?:HostAction|Action)') for file, code in sources.items()}
    nested = {"Board", "Evidence", "Meeting", "Reading", "Voice", "Live", "Management", "Account", "Invitation", "ScreenIndex",
              "Files", "Office", "Companion", "Intent", "Interaction", "ServiceForm", "Tool", "Input", "Changed"}
    add_actions(inventory, "desktop.host", host, "Action", sources, {(host, "handle"): handle}, qualifiers=qualifiers, omit=nested)
    omitted = {"account": {"Arrived"}, "companion": {"GoalReady", "UsageDock"}, "session_tools": {"Changed"},
               "files": {"SetCopyStatus"}, "live_control": {"AccessRead"}, "invitation": {"Arrived"}}
    inventory.require(host, ".invitation_action(action,", "self.component_panel(screen, palette, window, cx)", "Action::OpenScreen(id) =>")
    inventory.require(base + "component_states.rs", "for &id in destinations(screen)", "send.try_send(Action::OpenScreen(id))")
    for module, fn in modules.items():
        enum = kinds[module]
        path = base + module + ".rs"
        caller = {"invitation": path, "voice_lab": base + "voice.rs"}.get(module, host)
        arg = {"session_tools": "event", "services": "form"}.get(module, "action")
        inventory.require(caller, "." + fn + "(" + arg)
        handlers = {(path, fn): production(block(path, "fn " + fn + "(", "\n    }"))}
        if module == "office":
            inventory.require(path, "other => apply_action(&mut self.office_store, other)")
            handlers[path, "apply_action"] = production(block(path, "fn apply_action(", "\n}"))
        if module == "live_control":
            inventory.require(path, '"end_voice" => self.end_listening()', "HostAction::Live(Action::SubmitCommand)",
                              "self.live_action(Action::EndVoice, window, cx)", "Action::EndVoice => self.end_listening()")
            inventory.require(DESKTOP + "interaction.rs", "self.pill_event(generation, action)", '"end_voice" => "end_voice"')
            inventory.require("script/interaction-macos/Presence.swift", '"End voice"', 'actions.voice(false)')
            inventory.require("script/interaction-macos/Service.swift", 'voice: { [weak self] enabled in self?.notice("voice", enabled: enabled) }')
            inventory.require(CORE + "platform/interaction/macos.rs", 'if event["enabled"] == true {"listen"} else {"end_voice"}')
            inventory.require(RUNTIME + "production/globals.rs", 'adapter.on_pill_action(Arc::new(move |session, generation, action| {pill_action(session, generation, Some(action))')
            inventory.require(DESKTOP + "application.rs", 'v["data"]["pillAction"].as_str()', "flow.pill_notice(generation, action,")
            inventory.add("desktop.live_control", "EndVoice", "Desktop live control · End Voice", "EndVoice",
                          "script/interaction-macos/Presence.swift#endVoice → script/interaction-macos/Service.swift#ensurePill → "
                          + CORE + "platform/interaction/macos.rs#Adapter::event → " + RUNTIME + "production/globals.rs#interaction → "
                          + DESKTOP + "application.rs#window_loop → " + DESKTOP + "interaction.rs#Flow::pill_event → " + path + "#sync_live;" + path + "#live_action",
                          "journey", "Listening in the active pill; End voice or empty Submit command", "Desktop")
            omitted[module].add("EndVoice")
        handled = {name for body in handlers.values() for name in re.findall(r'(?<!:)\b' + enum + r'::(\w+)', body)}
        inventory.errors += compare(set(variants(path, enum)), handled, "Desktop " + module + " actions")
        external = enum if enum == "OfficeAction" else module.split("/")[-1] + "::" + enum
        qualifiers = {}
        for file, code in sources.items():
            if file == path or file.startswith(path[:-3] + "/"):
                qualifiers[file] = r'(?<!:)\b' + enum
            elif external + "::" in code:
                qualifiers[file] = r'\b' + external
        family = {"atelier/board": "board", "management_console": "console"}.get(module, module)
        contract = "media" if family in {"meeting", "voice", "voice_lab"} else "journey"
        add_actions(inventory, "desktop." + family, path, enum, {file: sources[file] for file in qualifiers}, handlers,
                    qualifiers=qualifiers, omit=omitted.get(module, ()), contract=contract)
    path = base + "companion/usage_dock.rs"
    parent = base + "companion.rs"
    inventory.require(parent, "Action::UsageDock(dock_action) =>", "Action::Companion(Action::UsageDock(dock_action))")
    add_actions(inventory, "desktop.usage_dock", path, "DockAction", {path: sources[path]},
                {(parent, "handle_companion"): production(block(parent, "fn handle_companion(", "\n    }"))}, contract="report")

    path = base + "services.rs"
    inventory.require(app, "change_service(", "workspace.manage_mcp(", "workspace.manage_integration(")
    for family, enum in (("credential", "CredentialAction"), ("attempt", "AttemptAction"), ("mcp", "McpAction")):
        add_actions(inventory, "desktop." + family, DESKTOP + "ui.rs", enum, {path: sources[path]},
                    {(app, "change_service"): production(block(app, "fn change_service(", "\n}"))})

    path = base + "files.rs"
    buttons = re.findall(r'clipboard_button\(\s*"([\w-]+)",\s*"([^"]+)",\s*palette,\s*move \|cx\| \{\s*cx.write_to_clipboard\(', sources[path])
    if not buttons or len(buttons) + 1 != sources[path].count("clipboard_button("):
        inventory.errors.append("unmapped Desktop clipboard action")
    for choice, title in buttons:
        inventory.add("desktop.clipboard", choice, "Desktop · " + title, choice, path + "#" + choice + " → " + path + "#clipboard_button",
                      "journey", "Selected file, change, or tool output available for copying", "Desktop")

    path = DESKTOP + "artifact.rs"
    inventory.require(app, "Intent::Artifact(command) => {handle_artifact_command(", "save_artifact_original(")
    inventory.require(host, "appkit::media::Player::open(source,", "self.save_artifact(revision, session_id, target, window, cx)",
                      "root.write(Intent::Artifact(crate::artifact::Command::SaveOriginal {")
    receivers = production(block(app, "fn handle_artifact_command(", "\n}"))
    origins = {file: production(read(file)) for file in source_files(DESKTOP, "gpui_view/**/*.rs") if "Intent::Artifact(" in read(file)}
    origins.update({file: text for file, text in sources.items() if "Intent::Artifact(" in text})
    origins[host] = sources[host].replace(handle, "")
    commands = set(variants(path, "Command"))
    inventory.errors += compare(commands, set(re.findall(r'(?<!:)\bCommand::(\w+)', receivers)), "Desktop artifact dispatch")
    for name in commands:
        pattern = r'Intent::Artifact\(\s*(?:crate::)?(?:artifact::)?Command::' + name + r'\b'
        sites = sorted(file + "#Command::" + name for file, source in origins.items() if re.search(pattern, source))
        if not sites:
            inventory.errors.append("missing Desktop artifact selection: " + name)
        target = host + "#handle" if name in {"Play", "PromptSaveOriginal"} else app + "#handle_artifact_command"
        inventory.add("desktop.artifact", name, "Desktop artifact · " + name, name, ";".join(sites) + " → " + target,
                      "journey", "Current artifact and Session revision; choosing a destination does not prove saving", "Desktop")
    desktop_media(inventory)


def desktop_media(inventory):
    host = DESKTOP + "gpui_host.rs"
    card = DESKTOP + "gpui_view/video.rs"
    model = DESKTOP + "video.rs"
    jobs = DESKTOP + "application/video_jobs.rs"
    inventory.require(host, "Action::Intent(Intent::Video(command)) => self.video_action(command, window, cx)",
                      "Command::Draft(selection, action)", ".reference_video(&self.application.snapshot(), &selection, action)",
                      "root.write(Intent::Video(Command::Save(selection, path)))", "self.write(Intent::Video(command))")
    inventory.require(card, "submit(Intent::Video(command.clone()))", "Command::Draft(selection.clone(), action)")
    inventory.require(DESKTOP + "application.rs", "Intent::Video(command) => { video_jobs::handle(")
    inventory.require(jobs, "Command::Save(selection, path)", "Command::Leave(owner, token)", "Command::Watch(owner, token)")
    choices = {"Play", "StopPlayback", "Download", "Refresh"}
    inventory.errors += compare(set(variants(model, "Command")), choices | {"Draft", "Save", "Watch", "Leave"}, "Desktop video commands")
    for name in choices:
        inventory.require(card, "Command::" + name + "(")
        path, method = (jobs, "handle") if name == "Refresh" else (host, "video_action")
        inventory.require(path, "Command::" + name + "(")
        inventory.add("desktop.video", name, "Desktop video · " + name, name, card + "#row → " + path + "#" + method,
                      "media", "Current video selection on macOS; local action, not generation", "Desktop")
    for name in variants(model, "Control"):
        inventory.require(card, "draft(Control::" + name + ")")
        inventory.require(model, "Control::" + name)
        inventory.add("desktop.video_draft", name, "Desktop video draft · " + name, name,
                      card + "#Control::" + name + " → " + host + "#video_action;" + model + "#Selection::draft",
                      "media", "Eligible job and editable draft; does not send the request", "Desktop")
    image = DESKTOP + "gpui_view/transcript_focus.rs"
    for name, title, edge in (("download", "Save original", "save(target.revision,"), ("cancel", "Cancel save", "cancel(Intent::CancelAttachment)"),
                              ("attach", "Use again", "reuse(selection.clone())"), ("load", "Load image", "load(click.clone())"),
                              ("retry", "Retry preview", "Intent::PreviewImage {")):
        inventory.require(image, '"' + title + '"', edge)
        inventory.add("desktop.image", name, "Desktop image · " + title, title, image + "#asset", "media",
                      "Generated image belongs to the selected Session and revision", "Desktop")


def desktop_usage(inventory):
    path = DESKTOP + "usage.rs"
    inventory.require(DESKTOP + "application.rs", "Intent::Usage(control) =>")
    for family, name in [("usage_group", "GROUPS"), ("usage_sort", "SORTS"), ("usage_filter", "FILTER_KEYS")]:
        for key in literals(block(path, "const " + name + ":", "];")):
            inventory.add("desktop." + family, key, "Desktop Usage · " + family.split("_")[1] + " · " + key, key,
                          path + "#" + name, "report", "Applicable Usage query and supported dimensions", "Desktop")
    surfaces = {file: production(read(file)) for file in (DESKTOP + "gpui_view/usage_page.rs", DESKTOP + "gpui_host/companion.rs",
                                                          DESKTOP + "gpui_host/companion/usage_dock.rs")}
    consumers = [production(read(file)) for file in (path, DESKTOP + "application.rs")]
    for enum, family in [("Control", "usage_control"), ("ReportMetric", "usage_metric"),
                         ("LedgerRange", "ledger_range"), ("LedgerMetric", "ledger_metric")]:
        for name in variants(path, enum):
            symbol = enum + "::" + name
            pattern = re.compile(r'\b' + symbol + r'\b')
            owners = [file + "#" + symbol for file, source in surfaces.items() if pattern.search(source)]
            if not owners:
                raise ValueError("missing Desktop Usage control: " + symbol)
            if not any(pattern.search(source) for source in consumers):
                inventory.errors.append("missing Desktop Usage action consumer: " + symbol)
            inventory.add("desktop." + family, name, "Desktop Usage · " + name, name, ";".join(owners), "report",
                          "Available on an eligible Usage view or companion panel", "Desktop")


def desktop_overlays(inventory):
    overlays = defaultdict(set)
    for path in source_files(DESKTOP, "**/*.rs"):
        text = read(path)
        if ".open_window(" not in text and "Role::Dialog" not in text:
            continue
        text = production(text)
        for item in re.finditer(r'\.open_window\(|\.role\(Role::Dialog\)', text):
            function = re.findall(r'\bfn (\w+)\b', text[:item.start()])[-1]
            owner = path + "#" + function
            snippet = text[item.end():item.end() + 900]
            if item[0] == ".open_window(":
                overlays["window", one(r'title:\s*Some\("([^"]+)"', snippet)].add(owner)
                continue
            title = re.match(r'\s*\.aria_label\("([^"]+)"\)', snippet)
            if title:
                label = title[1]
            elif function == "tool_panel":
                inventory.require(path, '.aria_label(name.to_owned())', 'selected.label() } else { "Session actions"')
                label = "Session actions"
            elif function == "voice_lab_sheet":
                inventory.require(path, "return Some(self.voice_conversation_sheet(", "screen != Some(VoiceScreen::VoiceConversation)")
                continue
            elif function == "voice_conversation_sheet":
                inventory.require(path, ".aria_label(VoiceScreen::VoiceConversation.title())")
                label = one(r'Self::VoiceConversation => "([^"]+)"', block(path, "fn title(self)", "\n    }"))
            elif function == "render_drawer":
                label = one(r'aria_label\(format!\("([^"]+): \{title\}"', snippet)
            elif function == "frame" and path == DESKTOP + "gpui_view/intelligent/viewer.rs":
                inventory.require(path, ".role(Role::Dialog).aria_label(view.title)", "self.frame(Frame {store: &view.store,",
                                  "viewer.frame(Frame {store: &self.store, key: &self.key, title, palette,}")
                inventory.require(DESKTOP + "gpui_view/intelligent/block.rs", "viewer.present(&self, card, window, cx)")
                inventory.require(DESKTOP + "gpui_view/transcript_focus.rs", "super::intelligent::Original {")
                if len(re.findall(r'\.frame\(\s*Frame\s*\{', text)) != 2:
                    raise ValueError("unmapped Desktop viewer caller: " + owner)
                label = one(r'title: format!\("\{\} · ([^"]+)", safe_text\(&view.block.spec.title\)\)', text)
                image = one(r'let title = format!\("([^":]+): \{\}", self.label\)', text)
                overlays["dialog", image].add(path + "#Original::render → " + owner)
                owner = path + "#present → " + owner
            else:
                raise ValueError("unparsed Desktop dialog: " + owner)
            overlays["dialog", label].add(owner)
    for (kind, label), files in overlays.items():
        inventory.add("desktop." + kind, label, "Desktop · " + label, label, ";".join(sorted(files)), "journey",
                      "Native " + kind + " available", "Desktop")


PALETTE_PATHS = (WEB + "shell.tsx", WEB + "command-palette.tsx", WEB + "screen-index-model.ts", PHONE + "workspace.tsx",
                 PHONE + "navigation.ts", PHONE + "screen-index.tsx", PHONE + "contract.ts")
PALETTE_OWNER = " → ".join(WEB + "command-palette.tsx#" + symbol for symbol in ("CommandPalette", "WorkspacePalette", "Palette", "PaletteBody"))


def check_palette_sources(sources):
    shell, palette, model, workspace, nav, screens, contract = PALETTE_PATHS
    errors = []
    follow = source_bindings(sources, errors)
    if '{number:69,name:"Command palette"}' not in compact_expression(sources[model]):
        errors.append("missing command palette screen: " + model)
    follow(model, "parseScreenHash", 'const match = SCREEN_HASH_PATTERN.exec(hash) if (!match) return undefined '
           'const value = Number(match[1]) return isValidScreenNumber(value) ? value : undefined', final=True)
    follow(model, "formatScreenHash", 'return `#screen/${screen}`', final=True)
    follow(shell, "RemoteShell", '<WorkspacePalette> <Show when={phoneLayout()} fallback={<WideWorkspace />}>',
           '<PhoneWorkspace navigation={navigation}', '</WorkspacePalette>')
    follow(shell, "suiteOverlaySpec", 'if (screen === 69) return {screen: 69, group: "Access & navigation"}')
    follow(shell, "WideWorkspace", 'const [paletteHost, setPaletteHost] = createSignal<HTMLElement>()',
           'const suiteTargetForScreen = (screen: number) => {', 'return suiteOverlaySpec(screen)}',
           'const routeScreenTarget = (screen: number, hash?: string) => {const hashOption = hash ? {hash} : {} const suiteTarget = suiteTargetForScreen(screen)',
           'setSuiteOverlay(suiteTarget.screen)', 'routeScreenTarget(screen, hash) scheduleScreenDispatch(screen, preserveHash)',
           '<CommandPalette inbox={inbox} pageHost={suiteOverlay() === 69 ? paletteHost() : undefined}',
           '<Show when={spec().screen === 69}><div ref={setPaletteHost} class="session-tool-page command-palette-page" /></Show>')
    pages = literals(declaration_body(sources[nav], "const screenDestinations:", "\n]", compact=False))
    if [i for i, name in enumerate(pages, 1) if name == "commands"] != [69]:
        errors.append("phone command catalog must be screen 69 only: " + nav)
    route = declaration_body(sources[nav], "const routeFrom = ", "\n}")
    if not route.endswith(compact_expression('if (number !== undefined) {const id = screenDestinations[number - 1] if (id) return {id, screen}} '
                                             'const id = phoneDestination(hash) return id ? {id} : undefined')):
        errors.append("disconnected phone screen lookup: " + nav + "#routeFrom")
    follow(contract, "phoneDestination", 'if (hash === "#phone/explore") return "explore" if (hash === "#phone/search") return "search" '
           'return destinations.find(item => hash === `#phone/${item.id}`)?.id', final=True)
    follow(nav, "entryFor", 'const route = routeFrom(url.hash) const id = route?.id ??', 'const target = {screen: route?.screen, projectID, sessionID: requested?.sessionID}')
    follow(nav, "createPhoneNavigation", 'const screen = (number: number) => {const id = screenDestinations[number - 1] '
           'if (!id || page().target.screen === number) return if (page().target.screen === undefined) return go(id, {screen: number, sessionID: page().owner})',
           'const next: PhonePage = {id, owner, target: {screen: number, sessionID: owner}',
           'apply({tab: current.tab, stack: [...current.stack.slice(0, -1), next]}, "replace")')
    follow(screens, "PhoneScreenIndex", 'const select = (number: number) => {if (open()) close() nav.screen(number)}', 'onJump={select}')
    follow(workspace, "PhoneWorkspace", 'const [paletteHost, setPaletteHost] = createSignal<HTMLElement>()',
           'const view = (current: PhonePage) => {const id = current.id const screen = current.target.screen '
           'if (id === "commands") return <PhoneScreenPage desk={desk}><div ref={setPaletteHost} class="session-tool-page command-palette-page"/></PhoneScreenPage>',
           'id === "explore" || id === "search" ? <Finder desk={desk} query={query()}/> : content(id, current.target)',
           '<Show when={nav.page()} keyed>{current => view(current)}</Show>',
           '<CommandPalette handlers={palette} inbox={props.inbox} pageHost={nav.page().id === "commands" ? paletteHost() : undefined}')
    follow(palette, "CommandPalette", 'const register = useContext(PaletteRegistration)', 'register(props) return null', final=True)
    follow(palette, "WorkspacePalette", 'const register = (active: PaletteProps) => {setBinding(active) '
           'onCleanup(() => setBinding(current => current === active ? undefined : current))}',
           'return <PaletteRegistration.Provider value={register}>{props.children}<Show when={binding()}>{current => <Palette {...current()} />}</Show>'
           '</PaletteRegistration.Provider>', adjacent=True, final=True)
    follow(palette, "Palette", 'const actions = createMemo(() => paletteActions(context()))', 'setCatalogView(catalog) setOpen(true)',
           'if (!ownsShortcut()) return event.preventDefault() openPalette(undefined, false)',
           'window.addEventListener("keydown", keydown) window.addEventListener(COMMAND_PALETTE_EVENT, invoke)',
           'const run = (action: PaletteAction) => {if ((open() ? openedScope !== actionScope() : !props.pageHost) || !actions().includes(action)) return',
           '<Show when={props.pageHost} keyed>{(host) => <Portal mount={host}> <PaletteBody view={props.view} actions={actions()} catalog page '
           'onBack={() => {}} onClose={() => {}} onRun={run} /></Portal>}</Show>', '<Show when={open() || closing()}>', '<Modal', 'label="Command palette"',
           '<PaletteBody overlayPage={!!props.pageHost} view={props.view} actions={actions()} catalog={catalogView()}', 'onRun={run} />}>')
    follow(palette, "PaletteBody", 'filterPaletteActions(props.actions, query())',
           'if (event.key !== "Enter") return const action = activeAction() if (!action) return event.preventDefault() props.onRun(action)',
           'onClick={() => {const current = action(); if (current) props.onRun(current)}}')
    return errors


def web(inventory):
    path = WEB + "screen-index-model.ts"
    inventory.require(WEB + "screen-index.tsx", "function ScreenIndexDialog(", "screenByNumber(")
    screen_index(inventory, "Web", path, r'\{ number: (\d+), name: "([^"]+)"', int(one(r'const SCREEN_COUNT = (\d+)', read(path))))
    clients = "Web,mobile"
    path = WEB + "settings-navigation.ts"
    for number, slug, title in re.findall(r'id: (\d+), slug: "([^"]+)", title: "([^"]+)"', read(path)):
        inventory.add("web.settings", slug, "Web settings · " + title, slug, path + "#" + slug, "journey",
                      "Settings destination " + number, clients)
    path = WEB + "workspace-display.ts"
    for name in re.findall(r'^  (\w+):', block(path, "type WorkspaceDisplay = {", "\n}"), re.M):
        inventory.add("web.preference", name, "Web display · " + name, name, path + "#WorkspaceDisplay",
                      "setting", "Local display preferences", clients)
    for name, label in re.findall(r'(\w+): "([^"]+)"', block(path, "const workspaceActions = {", "}")):
        inventory.add("web.binding", name, "Web shortcut · " + label, name, path + "#workspaceActions", "shortcut",
                      "Keyboard available and focus permits shortcut", clients)
    path = WEB + "atelier-view.ts"
    inventory.require(path, "function runAtelierShortcut(", "candidate.code === event.code", "function plainShortcutBlocked(")
    for name, label, shortcut, digit in re.findall(r'id: "(\w+)", label: "([^"]+)", shortcut: "([^"]+)", code: "Digit(\d)"',
                                                   block(path, "const ATELIER_VIEWS = [", "] as const")):
        inventory.add("web.binding", "atelier_" + name, "Web view · " + label, shortcut, path + "#ATELIER_VIEWS",
                      "shortcut", "Keyboard available; bare digit requires unclaimed input", clients, [digit])
    for name, shortcut in re.findall(r'const ATELIER_(\w+)_SHORTCUT = "([^"]+)"', read(path)):
        inventory.add("web.binding", "atelier_" + name, "Web view · " + name.lower(), shortcut, path + "#atelierShortcut",
                      "shortcut", "Keyboard available and view navigation active", clients)
    path = WEB + "shell-model.ts"
    for route in literals(block(path, "const views = [", "]")):
        inventory.add("web.route", route, "Web · " + route, route, path + "#views", "journey",
                      "Remote workspace and device access as required", clients)
    path = WEB + "composer-logic.ts"
    inventory.require(WEB + "composer.tsx", "promptGenerateModes(props.sessionSelected)", "triggerAt(text, position)", "optionsForTrigger(")
    modes = dict(re.findall(r'id: "(\w+)" as const, label: "([^"]+)"', block(path, "function promptGenerateModes(", "\n}")))
    inventory.errors += compare(set(literals(block(path, "type PromptGenerateMode = ", "\n"))), modes.keys(), "prompt generation modes")
    for mode, label in modes.items():
        inventory.add("web.prompt_mode", mode, "Web generated prompt · " + label, mode, path + "#promptGenerateModes", "journey",
                      "Selected Session" if mode in {"steer", "queue"} else "Prompt generation offered", clients)
    actions = set(re.findall(r'command\?\.\[1\] === "([\w-]+)"', read(path)))
    for group in ("approvalActions", "autonomyActions"):
        actions.update(re.findall(r'^  "?([\w-]+)"?: \{', block(path, "const " + group + " = {", "\n}"), re.M))
    for name in actions:
        inventory.add("web.command", name, "Web · /" + name, "/" + name, path + "#submission", "journey",
                      "Local slash action in eligible composer", clients)
    path = WEB + "command-palette-model.ts"
    for name in literals(block(path, "const paletteGroups = [", "]")):
        inventory.add("web.palette_group", name, "Web commands · " + name, name, path + "#paletteGroups",
                      "journey", "Palette has a matching action in this group", clients)
    for name in re.findall(r'(?:\bid:\s*|\bto\()[`"]([^"`]+)["`]', read(path)):
        name = re.sub(r'\.\$\{[^}]+\}', ".*", name)
        inventory.add("web.palette", name.replace(".*", ""), "Web command · " + name, name, path + "#paletteActions",
                      "journey", "Palette entry available for focused workspace", clients)
    path = "apps/web/src/theme/schemes.ts"
    for name in literals(block(path, "const SCHEME_IDS = [", "]")):
        inventory.add("web.theme", name, "Web scheme · " + name, name, path + "#SCHEME_IDS", "journey",
                      "Scheme available in current mode", clients)
    path = WEB + "usage-screens.ts"
    for number, view in re.findall(r'screen: (\d+),\s*view: "([^"]+)"', read(path)):
        inventory.add("web.usage", view, "Web Usage · " + view, view, path + "#USAGE_SCREEN_VIEWS",
                      "report", "Usage screen " + number, clients)
    path = WEB + "usage-filter-model.ts"
    inventory.require(WEB + "usage-filters.tsx", "usageGroups.find(", "each={usageRangeChoices}")
    for table, kind in (("usageGroups", "group"), ("usageRangeChoices", "range")):
        entries = block(path, "const " + table + " = [", "] as const")
        for value, title in re.findall(r'value: "([\w-]+)", label: "([^"]+)"', entries):
            inventory.add("web.usage_" + kind, value, f"Web Usage {kind} · {title}", value, path + "#" + table,
                          "report", "Applicable Usage query and supported dimensions", clients)
    path = WEB + "usage-dock-model.ts"
    for kind in ("Range", "Metric"):
        for value in literals(block(path, "export type UsageDock" + kind + " = ", "\n")):
            inventory.require(WEB + "usage-dock.tsx", f'select{kind}("{value}")')
            inventory.add("web.ledger_" + kind.lower(), value, "Web Usage dock · " + value, value,
                          path + "#UsageDock" + kind, "report", "Usage dock available", clients)
    web_controls(inventory)
    web_media(inventory)
    path = WEB + "invite.tsx"
    for name, label, edge in [("accept", "Accept invitation", "createInviteHttp().redeem(token)"),
                              ("decline", "Decline", 'setPhase("declined")'), ("copy", "Copy", "clipboard.writeText(key())"),
                              ("continue", "Continue", "window.location.assign(REMOTE_ROOT)")]:
        inventory.require(path, edge, label)
        inventory.add("web.invitation", name, "Web invitation · " + label, label, path + "#InvitePage", "journey",
                      "Eligible invitation state; one-time information stays outside diagnostics", clients)


def web_media(inventory):
    path = WEB + "conversation.tsx"
    inventory.require(path, "function ToolPart(", "imageResults(props.part())", "videoResults(props.part())",
                      "<ImageResults results={images()}", "<VideoResults results={videos()}")
    inventory.require(PHONE + "transcript.tsx", "<ToolPart part={first}")
    image = WEB + "image-results.tsx"
    video = WEB + "video-results.tsx"
    inventory.require(image, "<ImageFile", "draft()?.add({", "downloadAttachment(loaded.original, props.image.name)",
                      "remote.store.interrupt(state().activeSessionID)")
    inventory.require(video, "<VideoCard job={job()}", "<VideoViewer opener={opener()!}", "onClick={() => prepare(verb)}",
                      "draft()?.add(owner.scope,", "videoStream(owner, file, signal", "downloadAttachment(blob,")
    actions = [("image", "download", "Download original", "ImageFile", "onClick={download}"),
               ("image", "attach", "Attach to draft", "ImageFile", "onClick={attach}"),
               ("image", "retry", "Retry image", "ImageFile", "onClick={() => setFailed(false)}"),
               ("image", "stop", "Stop this step", "ImageResults", "onClick={stop}"),
               ("video", "play", "Play video", "VideoCard", 'aria-label="Play video"'),
               ("video", "download", "Download original", "VideoCard", "onClick={download}"),
               ("video", "refresh", "Refresh status", "VideoCard", "setVerified(undefined) setIssue(undefined)")]
    for kind, name, title, method, edge in actions:
        file = image if kind == "image" else video
        inventory.require(file, edge)
        inventory.add("web." + kind, name, "Web " + kind + " · " + title, title, path + "#ToolPart → " + file + "#" + method,
                      "media", "Current Session and matching tool result; local controls do not submit a new generation", "Web,mobile")
    choices = re.findall(r'\{action\("([^"]+)", "([^"]+)"', production(read(video)))
    if len(choices) != read(video).count("{action("):
        inventory.errors.append("unparsed Web video draft action")
    for title, verb in choices:
        name = "save" if verb == "Save original" else verb
        inventory.add("web.video_draft", name, "Web video draft · " + title, title, video + "#VideoCard → " + video + "#prepare",
                      "media", "Current job and editable draft; does not send the request", "Web,mobile")


def completions(inventory):
    symbols = {"@": "mention", "#": "resource", "$": "skill", "/": "command"}
    tui = TUI + "completion.rs"
    native = DESKTOP + "slash.rs"
    web = WEB + "composer-logic.ts"
    inventory.require(TUI + "session.rs", "completion::trigger(&text, cursor)")
    inventory.require(DESKTOP + "gpui_host.rs", "slash::composer_trigger(")
    inventory.require(web, "function triggerAt(", "function optionsForTrigger(")
    for family, path, handler, enum, pattern in [
        ("tui", tui, "trigger", "Mode", r"\('(.)', Mode::(\w+)\)"),
        ("desktop", native, "composer_trigger", "TriggerKind", r"'(.)' => [\s\S]*?TriggerKind::(\w+)"),
        ("web", web, "triggerAt", None, None),
    ]:
        clients = {"tui": "TUI", "desktop": "Desktop", "web": "Web,mobile"}[family]
        if enum:
            pairs = re.findall(pattern, block(path, "fn " + handler + "(", "\n}"))
            inventory.errors += compare(set(variants(path, enum)), {name for _, name in pairs}, family + " completion modes")
        else:
            pairs = [(token, symbols[token].capitalize()) for token in literals(block(path, "type Trigger = ", "\n"))]
        for token, name in pairs:
            if symbols[token] != name.lower():
                raise ValueError("unmapped composer trigger in " + path)
            inventory.add(family + ".completion", name, clients.split(",")[0] + " completion · " + name,
                          token, path + "#" + handler, "journey", "Composer token boundary and matching eligible catalog entry", clients)


PROFILE_CONTROLS = {"Profile": "chooseProfile", "Reasoning": "chooseEffort", "Speed": "chooseSpeed"}


def check_profile_controls(sources):
    shell = WEB + "shell.tsx"
    page = WEB + "session-tool-pages.tsx"
    errors = ["missing Profile & effort source: " + path for path in (shell, page) if not sources.get(path)]
    if errors:
        return errors
    follow = source_bindings(sources, errors)
    follow(shell, "suiteOverlaySpec", 'if (screen === 75 || screen === 76 || screen === 77) return {screen, group: "Session tools"}')
    follow(shell, "WideWorkspace", 'const suiteSessionID = () => suiteSelection() && suiteSessionScoped() ? state().activeSessionID : undefined',
           'const suiteModel = () => {const sessionID = suiteSessionID() const key = sessionID && modelSelectionKey({sessionID}, state().activeDeviceID, state().generation) '
           'return key ? paletteModels().get(key) : undefined}',
           '<Show when={spec().screen === 77}><ProfileEffortPage sessionID={suiteSessionID()} binding={suiteModel()} /></Show>')
    follow(page, "ProfileEffortPage", 'const chooseProfile = (name: string) => {const item = option() if (!item || !profiles().some(row => row.value === name)) return '
           'props.binding?.choose(modelWithProfile(item, name, selected()?.variant, props.binding.rememberedVariant(item, name || undefined)))}',
           'const chooseEffort = (variant: string) => {const current = selected() if (!current || variant && !efforts().includes(variant)) return '
           'props.binding?.choose({providerID: current.providerID, id: current.id, ...(current.profile ? {profile: current.profile} : {}), ...(variant ? {variant} : {})})}',
           'const chooseSpeed = (value: string) => {const speed = speeds()?.options.find(item => item.speed === value && item.available) '
           'const next = speed && switchModelSpeed(models(), selected(), speed.speed) if (next) props.binding?.choose(next)}',
           '<Show when={props.binding && catalog()?.status === "ready"}')
    body = publication_method(sources[page], "ProfileEffortPage")
    controls = re.findall(r'<CustomSelectlabel="(\w+)"(?:(?!/>).)*?onChange=\{(\w+)\}/>', body)
    if controls != list(PROFILE_CONTROLS.items()) or len(controls) != body.count("<CustomSelect"):
        errors.append("unmapped or redirected Profile & effort control: " + page)
    return errors


def web_controls(inventory):
    clients = "Web,mobile"
    inventory.errors += check_profile_controls({path: production(read(path)) for path in (WEB + "shell.tsx", WEB + "session-tool-pages.tsx")})
    inventory.require("apps/web/src/ui/modal.tsx", "element?.showModal()", "aria-label={props.label}")
    inventory.require(WEB + "settings-rows.tsx", "function SettingsRow(", "function SettingsLink(", "props.onOpen(")
    sections = r'(?m)^(?:export )?(?:default )?function (\w+)(?:<[^>]+>)?\('
    controls = ("SettingsRow|SettingsLink|SelectRow|ChoiceRow|OfficeSwitchRow|Segmented|SegmentedControl|SwitchControl|"
                "CustomSelect|ComposerPicker|PickList|DotsSwitch")
    label_prop = r'[^>]*?\blabel=("[^"\n]+"|\{`[^`]+`\}|\{.*?\})(?:\s|>)'
    settings = set()
    dynamic_rows = {
        "{provider}": ["Provider model count"], "{remote.deviceName(device)}": ["Paired device status"],
        "{agent.name}": ["Available agent"], "{skill.name}": ["Available skill"],
        '{props.label ?? "Dots"}': ["Dots"], "{prompt.message}": ["Authentication option"],
        "{workspaceActions[action]}": [title for title in literals(block(WEB + "workspace-display.ts", "const workspaceActions = {", "}"))],
        "{category.charAt(0).toUpperCase() + category.slice(1)}": [
            value.capitalize() for value in literals(block("apps/web/src/remote/autonomy.ts", "const autonomyCategories = [", "]"))],
    }
    factories = {"AgentSettingsRows": "toggle", "NotificationSettings": "alertRow", "IntegrationSwitches": "row"}
    dialogs = defaultdict(set)
    for path in source_files("apps/web/src", "**/*.tsx"):
        text = read(path)
        components = list(re.finditer(sections, text))

        def component(position):
            return next(section[1] for section in reversed(components) if section.start() < position)

        for item in re.finditer(r'<(' + controls + r')\b', text):
            kind = item[1]
            section = component(item.start())
            if section.startswith("Shared") and path == WEB + "shared-workspace.tsx":
                continue
            prop = re.match(label_prop, text[item.end():])
            if not prop:
                if kind == "DotsSwitch" and text[item.end():].startswith(" />"):
                    continue
                raise ValueError(f"unparsed Web control: {path}#{section} {kind}")
            value = prop[1]
            if value.startswith('"'):
                names = [value[1:-1]]
            elif value == "{label}" and section in factories:
                names = re.findall(r'\{' + factories[section] + r'\("[\w-]+", "([^"]+)"', text)
            elif value == "{props.label}" and section == "SelectRow":
                continue
            elif value == "{`Filter features by ${label}`}" and section == "FeatureComparison":
                names = ["Filter features by " + label for label in re.findall(r'label: "([^"]+)"',
                         block(WEB + "usage-feature-model.ts", "const featureDimensions = [", "] as const"))]
            else:
                names = dynamic_rows.get(value)
            if not names:
                raise ValueError(f"unmapped Web control label: {path}#{section} {kind}")
            for name in names:
                phone = path.startswith(PHONE)
                if (phone, section, name) in settings:
                    continue
                settings.add((phone, section, name))
                setting = kind in {"SettingsRow", "SettingsLink", "ChoiceRow", "SelectRow", "OfficeSwitchRow", "DotsSwitch"}
                prefix = ("mobile" if phone else "web") + (".setting." if setting else ".control.")
                title = ("Phone" if phone else "Web") + (" settings · " if setting else " control · ")
                owner = path + "#" + section
                applies = "Applicable settings section" if setting else "Active surface permits control"
                surfaces = "mobile" if phone else clients
                if section == "ProfileEffortPage" and path == WEB + "session-tool-pages.tsx":
                    owner = WEB + "shell.tsx#WideWorkspace → " + owner + " → " + path + "#" + PROFILE_CONTROLS[name]
                    applies = "Wide workspace, screen 77; current Session model binding and available selection"
                    surfaces = "Web"
                inventory.add(prefix + snake(section), name, title + name, name, owner, "journey", applies, surfaces)
        for item in re.finditer(r'<Modal\b|<dialog\b|\srole=(?:"(?:alert)?dialog"|\{[^}\n]*?"dialog"[^}\n]*?\})', text):
            section = component(item.start())
            site = path + "#" + section
            if item[0] == "<Modal":
                prop = re.match(label_prop, text[item.end():])
                if not prop:
                    raise ValueError("unparsed Web modal: " + site)
                if path == PHONE + "details/reference.tsx" and section == "ExamplesDialog" and prop[1] == "{label}":
                    inventory.require(path, 'const label = `${props.panel.kind} example`', "Component reference only. Nothing is sent or saved.",
                                      "<ExamplesDialog phone={props}")
                    continue
                names = modal_names(path, section, prop[1])
            elif path == PHONE + "workspace.tsx" and section == "PhoneSheet":
                inventory.require(path, "const name = sheets[layer.id]", '<dialog class="phone-sheet" aria-label={name}', "dialog?.showModal()")
                continue
            elif path == PHONE + "details/access.tsx" and section == "ResultDialog":
                inventory.require(path, "node?.showModal()", "<ResultDialog")
                names = [one(r'<dialog class="phone pd-account-result" aria-label="([^"]+)"', text)]
            elif section == "Modal":
                continue
            elif section == "ImageLightbox":
                inventory.require(path, 'aria-label={`Image: ${props.name}`}')
                names = ["Image preview"]
            elif section == "VoiceAudioDialogSurface":
                inventory.require(path, 'aria-labelledby="voice-lab-title"', 'id="voice-lab-title"', 'Voice &amp; audio')
                names = ["Voice & audio"]
            elif section == "ScreenIndexDialog":
                names = [one(r'aria-label="([^"]+)"\s+onKeyDown=\{handleDialogKey\}', text)]
            elif section == "ModelControl":
                inventory.require(path, "aria-label={compact() ? undefined : panelLabel()}")
                names = modal_names(path, section, "{panelLabel()}")
            elif section == "ComposerToolbar":
                names = [one(r'aria-label=\{compact\(\) \? "([^"]+)" : undefined\}', text)]
            else:
                prop = re.match(r'\s+aria-label="([^"]+)"', text[item.end():])
                if not prop:
                    raise ValueError("unparsed Web dialog: " + site)
                names = [prop[1]]
            for name in names:
                key = "session_controls" if section == "ComposerToolbar" else name
                if section == "ProjectsDialogs":
                    key = "project." + key
                dialogs[path.startswith(PHONE), key, name].add(site)
    for (phone, key, label), sites in dialogs.items():
        family, prefix, surfaces = ("mobile.dialog", "Phone", "mobile") if phone else ("web.dialog", "Web", clients)
        owner = ";".join(sorted(sites))
        if family == "web.dialog" and key == "Command palette":
            inventory.errors += compare({WEB + "command-palette.tsx#Palette"}, sites, "command palette dialog owners")
            owner = PALETTE_OWNER
        inventory.add(family, key, prefix + " · " + label, label, owner, "journey",
                      "Dialog trigger available", surfaces)


def modal_names(path, section, value):
    if value.startswith('"'):
        return [value[1:-1]]
    if section == "ProjectsDialogs" and value == "{label}":
        names = re.findall(r'[?:] "([^"]+)"', one(r'const label = (entry.kind [^\n]+)', read(path)))
        if len(names) == len(literals(block(path, "type ProjectDialog = { readonly kind:", ";"))):
            return names
    if section == "ModelControl" and value == "{panelLabel()}":
        return re.findall(r'[?:] "([^"]+)"', block(path, "const panelLabel = ", "\n"))
    if section == "DocsShell" and value == "{props.navLabel}":
        return sorted(set(re.findall(r'\bnavLabel="([^"]+)"', read(path))))
    choices = re.fullmatch(r'\{[^?]+\? "([^"]+)" : "([^"]+)"\}', value)
    if choices:
        return list(choices.groups())
    names = {
        ("ComposerPicker", "{props.label}"): ["Composer picker"],
        ("Workspace", "{props.item.title}"): ["Expanded workspace"],
        ("RemotePathPickerModal", "{modalTitle()}"): ["Choose folder", "Choose folder or file"],
        ("ProjectsPage", "{project().name}"): ["Project details"],
        ("ReaderPanels", "{room.label(side)}"): ["Reading panels"],
        ("SessionManageActions", "{`Manage ${props.session.title}`}"): ["Manage Session"],
        ("RemoteShell", "{context().detail.name}"): ["Project context"],
        ("UsageDetails", "{label()}"): ["Usage details"],
        ("FeatureComparison", "{`${row().label} evidence`}"): ["Feature evidence"],
        ("WorkspacesPage", "{labels().get(workspace().id) ?? workspace().directory}"): ["Workspace details"],
        ("CustomSelect", "{props.sheetTitle ?? props.label}"): ["Choice sheet"],
    }
    if (section, value) not in names:
        raise ValueError(f"unmapped Web modal: {path}#{section}")
    return names[section, value]


def comparison_surfaces(inventory):
    terminal = TUI + "usage/features.rs"
    desktop = DESKTOP + "gpui_view/usage_page/features.rs"
    web = WEB + "usage-features.tsx"
    model = WEB + "usage-feature-model.ts"
    inventory.require(TUI + "usage.rs", "self.draw_features(&mut canvas, top, bottom)",
                      "self.features.open = true", "self.receipt_panel(receipt, size)", "self.features.choose_filter(index)")
    inventory.require(terminal, "self.receipt_source(receipt)", "self.evidence(report, row)", "field(row, report, at)",
                      "compare(&report.rows[left], &report.rows[right], sort)", "for (sort, name) in SORTS", "self.open_receipt()")
    inventory.require(DESKTOP + "gpui_view/usage_page.rs", "Some(report) => &report.features", "body.child(features::panel(")
    inventory.require(desktop, "let rows = controls.read(cx).rows(report)", "register(&rows, &controls,", "receipt(row, date)",
                      "text(&row.receipt)", "s.sort = s.sort.next()", "self.sort.compare(a, b, self.reversed)",
                      "for dim in Dimension::ALL", "dim.values(row).contains(value)", "!self.harness || harness(row)")
    inventory.require(WEB + "usage.tsx", "<UsageFeatures state={overview()}", "consent={remote.state().telemetryConsent}")
    inventory.require(web, "selectFeatures(publication().rows, filters(), sort(), direction())",
                      "row.version === target?.version", "<FeatureReceipt row={row()} report={publication()}", "options={featureSorts}",
                      "<For each={featureDimensions}>", "setSort(next.value)", "setDirection(value)")
    inventory.require(model, "featureDimensions.every(", "const left = a[sort]")
    inventory.require(WEB + "usage-feature-receipt.tsx", "{row().receipt}", "row().trend?.filter(")
    for surface, clients, path, controls in [
        ("tui", "TUI", terminal, [("open", "Features", "feature_heading"), ("receipt", "Enter", "open_receipt"),
                                  ("range", "Trend dates", "set_range"), ("clear", "Clear filters", "choose_filter"),
                                  ("back", "Escape", "feature_key")]),
        ("desktop", "Desktop", desktop, [("open", "Compare features", "panel"), ("back", "Hide comparison", "panel"),
                                           ("harness", "Harness² only", "toolbar"), ("filters", "Filters", "toolbar"),
                                           ("clear", "Clear filters", "toolbar"), ("reverse", "Reverse", "toolbar"),
                                           ("receipt", "View evidence receipt", "register"), ("close", "Close evidence receipt", "detail")]),
        ("web", "Web,mobile", web, [("harness", "Harness²", "FeatureComparison"), ("all", "All features", "FeatureComparison"),
                                      ("open", "Sort and filter", "FeatureComparison"), ("clear", "Clear filters", "FeatureComparison"),
                                      ("retry", "Retry", "UsageFeatures"), ("receipt", "View evidence", "FeatureRow")]),
    ]:
        for name, title, method in controls:
            inventory.require(path, title)
            inventory.add(surface + ".features", name, "Feature comparison · " + title, title, path + "#" + method,
                          "report", "Usage overview offers the action for the current report state", clients)
    cols = literals(block(terminal, "const FIELDS:"))
    indices = re.findall(r'\b(\d+) =>', block(terminal, "fn field(", "\n}"))
    if indices != [str(index) for index in range(len(cols))]:
        inventory.errors.append("missing terminal feature filter consumer")
    for label in cols:
        inventory.add("tui.feature_filter", label, "Feature comparison filter · " + label, label, terminal + "#FIELDS → " + terminal + "#field",
                      "report", "Filter published feature rows; unreported dimensions stay unavailable", "TUI")
    for name, label in re.findall(r'\(Sort::(\w+), "([^"]+)"\)', block(terminal, "const SORTS:")):
        inventory.require(terminal, "Sort::" + name + " =>")
        inventory.add("tui.feature_sort", name, "Feature comparison sort · " + label, label, terminal + "#SORTS → " + terminal + "#compare",
                      "report", "Sort the current published feature rows", "TUI")
    for enum, family, method in [("Sort", "sort", "compare"), ("Dimension", "filter", "values")]:
        scope = block(desktop, "impl " + enum + " {", "\n}")
        labels = dict(re.findall(r'Self::(\w+) => "([^"]+)"', scope))
        inventory.errors += compare(set(variants(desktop, enum)), labels.keys(), "Desktop feature " + family)
        for name, title in labels.items():
            if "Self::" + name not in scope.split("fn " + method + "(", 1)[1]:
                inventory.errors.append("unbound Desktop feature " + family + ": " + name)
            inventory.add("desktop.feature_" + family, name, "Feature comparison " + family + " · " + title, title,
                          desktop + "#" + enum + "::" + method, "report", "Applied to published rows or their trend points", "Desktop")
    for name, label in re.findall(r'value: "(\w+)", label: "([^"]+)"', block(model, "const featureSorts = [", "] as const")):
        inventory.add("web.feature_sort", name, "Feature comparison sort · " + label, label, model + "#featureSorts → " + model + "#selectFeatures",
                      "report", "Sort rows of the selected report without changing the reporting window", "Web,mobile")


def check_idle_sources(sources):
    shell = WEB + "shell.tsx"
    pill = WEB + "interaction-control.tsx"
    store = "apps/web/src/remote/store.ts"
    errors = ["missing idle prompt source: " + path for path in (shell, pill, store) if not sources.get(path)]
    if errors:
        return errors
    follow = source_bindings(sources, errors)
    follow(shell, "WideWorkspace", 'const floorScope = createMemo(() => JSON.stringify([state().owner?.id, state().activeDeviceID, state().activeSessionID]))',
           'const idleScope = createMemo(() => idlePill() && !conversationHidden() && state().activeSessionID !== undefined && !interactionControlVisible(state().interaction) ? floorScope() : undefined)',
           'const questionReceipt = (id: string) => {const sessionID = state().activeSessionID '
           'const mutation = state().mutations.find(item => item.id === id && item.sessionID === sessionID && item.kind === "prompt") '
           'if (mutation) return mutation.state const view = state().view '
           'return view && view.id === sessionID && view.messages.some(item => item.kind === "user" && item.id === id) ? "sent" : "removed"}',
           '<Show when={idleScope()} keyed>{scope => <IdleControlPill onSend={(text, id) => scope === idleScope() ? '
           'remote.store.sendPrompt({text, id, delivery: "steer"}) : Promise.resolve(false)} receipt={questionReceipt} onClose={() => setIdlePill(false)}',
           'onOpenSettings={openSettingsUrl} />}</Show>')
    follow(pill, "IdleControlPill", 'const receipt = createMemo(() => {const current = attempt() return current && props.receipt(current.id)})',
           'const sending = () => submitting() || receipt() === "sending" const disabled = () => !text().trim() || sending() || attempt()?.text === text().trim()',
           'if (receipt() === "unknown") return "Outcome unknown. Check this Session before retrying."',
           'if (receipt() === "failed") return "Not sent. Your text is kept."',
           'createEffect(() => {const current = attempt() if (!current) return const result = receipt() '
           'if (result !== "sent" && result !== "removed") return if (result === "sent" && current.text === text().trim()) setText("")',
           'setAttempt(undefined)})',
           'const send = async (event: SubmitEvent) => {event.preventDefault() if (disabled()) return '
           'const input = {id: `msg_${crypto.randomUUID().replaceAll("-", "")}`, text: text().trim()} setSubmitting(true) '
           'const accepted = await props.onSend(input.text, input.id) setAttempt(accepted ? input : undefined) '
           'setNote(accepted ? "" : "Not sent. Your text is kept.") setSubmitting(false)}',
           'props.onOpenSettings && isAllowedSettingsUrl(access().settingsUrl)', 'onClick={() => props.onOpenSettings?.(access().settingsUrl)}>Open Settings</button>',
           'onSubmit={(event) => void send(event)}', 'value={text()} onInput={event => {setText(event.currentTarget.value); setNote("")}}',
           'aria-label={connectedVoiceBusy() ? "Stop talking to YCoding" : "Talk to YCoding"}', 'onClick={() => setNote(invokeConnectedVoice()?.text ?? "")}',
           'type="submit" class="interaction-control__button" aria-label="Send to this Session" aria-busy={sending()} disabled={disabled()}',
           'aria-label="Close Live Control" onClick={props.onClose}')
    body = publication_method(sources[pill], "IdleControlPill")
    if body.count('setText(') != 2 or body.count('props.onSend(') != 1:
        errors.append("unexpected idle prompt resubmission or draft change: " + pill)
    send = declaration_body(sources[store], "sendPrompt: async (input) => {", "\n    },")
    accept = declaration_body(sources[store], "const acceptSend =", "\n  }")
    if not (send.startswith('constsessionID=container.state.activeSessionID') and send.endswith('returnaccepted')
            and 'constmessageID=input.id??createMessageID()constaccepted=acceptSend({id:messageID,kind:"prompt"' in send
            and 'sessionID,operation:"session.prompt",input:{id:messageID,...payload' in send
            and 'if(sends.has(mutation.id)||' in accept and 'sends.set(mutation.id,progress)' in accept
            and 'setState({mutations:[...container.state.mutations,mutation]' in accept
            and accept.endswith('voidprogressSend(progress)returntrue')):
        errors.append("disconnected idle prompt acceptance or mutation ID: " + store)
    return errors


def voice_and_interaction(inventory):
    path = TUI + "voice.rs"
    inventory.require(TUI + "session.rs", "self.voice.key_action(key, self.online, &self.capabilities)",
                      "app.voice.start_audition(client)", "app.voice.start(client, id)", "self.voice.save_preferences(")
    inventory.require(path, "Key::Char(VOICE_START) | Key::Enter", "device.interrupt()", "device.mute(muted)", "self.preview_cue()")
    assigned = set()
    for file in (TUI + "keymap.rs", path):
        for action, key in re.findall(r"const VOICE_(\w+): char = '(.)';", production(read(file))):
            assigned.add(action)
            inventory.add("tui.voice", action, "Terminal voice · " + action.lower().replace("_", " "), key,
                          file + "#VOICE_" + action + " → " + path + "#key_action", "media",
                          "Focused voice panel and matching conversation state; audio requires supported device",
                          "TUI", ["Enter"] if action == "START" else [])
    for method in ("key_action", "panel"):
        body = block(path, "fn " + method + "(", "\n    }")
        inventory.errors += compare(assigned, set(re.findall(r'\bVOICE_(\w+)', body)), "terminal voice " + method)

    schema = "apps/schema/src/voice.rs"
    shared = "apps/shared/src/remote/voice.ts"
    catalog = "apps/shared/src/protocol/voice-catalog.json"
    preferences = "apps/web/src/remote/voice-preference.ts"
    native = DESKTOP + "voice_audio.rs"
    terminal = TUI + "voice/preferences.rs"
    sounds = "apps/client/src/voice_device/cue.rs"
    lab = WEB + "voice-audio-settings.tsx"
    inventory.require(schema, "choice.id == voice", "route.locales.contains(&locale)", "route.speed && (75..=130).contains(&speed)")
    inventory.require(RUNTIME + "voice_media.rs", "options.check(provider)?", "VoiceProvider::OpenAIRealtime", "VoiceProvider::GeminiLive")
    inventory.require(RUNTIME + "voice.rs", "start.options.check(start.provider)", "match start.provider", "live::Provider::OpenAILive")
    inventory.require(shared, 'import catalog from "../protocol/voice-catalog.json"', "export const voiceCatalog:")
    inventory.require(terminal, "voice::route(provider)", "fn cycle_voice(", "fn cycle_speed(")
    inventory.require(native, "route(self.provider()).voices", "route(self.provider()).default_voice")
    inventory.require(preferences, "voiceCatalog.geminiLive", "voiceCatalog.openAiRealtime", "saveVoicePreferences(browserStorage(), next,",
                      "routes[provider].speed ?", "voice: preferences.voices[provider]", "persona: preferences.persona")
    locales = literals(block(schema, "const LOCALES:", ";"))
    routes = json.loads(read(catalog))
    variants_by_key = {"geminiLive": "GeminiLive", "openAiRealtime": "OpenAIRealtime"}
    inventory.errors += compare(set(variants(schema, "VoiceProvider")), set(variants_by_key.values()), "voice provider selection")
    inventory.errors += compare(variants_by_key.keys(), routes.keys(), "voice route catalog")
    for key, route in routes.items():
        symbol = one(r'VoiceProvider::' + variants_by_key[key] + r' => &(\w+)', block(schema, "fn route(", "\n}"))
        body = block(schema, "const " + symbol + ": VoiceRoute = VoiceRoute {", "\n};")
        choices = re.findall(r'choice\("([^"]+)", "([^"]+)"\)', body)
        expected = {"model": one(r'model: "([^"]+)"', body), "defaultVoice": one(r'default_voice: "([^"]+)"', body),
                    "voices": [{"id": name, "description": detail} for name, detail in choices],
                    "locales": locales, "speed": one(r'speed: (true|false)', body) == "true"}
        if route != expected or len(choices) != body.count("choice(") or expected["defaultVoice"] not in dict(choices):
            inventory.errors.append("voice catalog does not match supported " + key + " choices")
        for name, _ in choices:
            inventory.add("voice.choice." + symbol.lower(), name, "Voice · " + name, name,
                          schema + "#" + symbol + ";" + catalog + "#" + key, "media",
                          "Enabled compatible " + variants_by_key[key] + " route; preview and conversation have separate prerequisites", CLIENTS)
    for locale in locales:
        for file in (terminal, native, preferences):
            inventory.require(file, '"' + locale + '"')
        inventory.add("voice.locale", locale, "Voice language · " + locale, locale, schema + "#LOCALES", "media",
                      "Voice language supported by selected device or route", CLIENTS)
    for kind, file, enum, source, field in [("persona", schema, "VoicePersona", preferences, "VoicePersona"),
                                            ("cue", sounds, "Cue", preferences, "VoiceCue"),
                                            ("moment", sounds, "CueKind", "apps/web/src/remote/voice-audition.ts", "CueMoment")]:
        options = {name.lower() for name in variants(file, enum)}
        inventory.errors += compare(options, set(literals(block(source, "type " + field + " = ", "\n"))), "Web voice " + kind)
        if kind == "persona":
            for file_name, name in ((terminal, "PersonaChoice"), (native, "Persona")):
                inventory.errors += compare(options, {opt.lower() for opt in variants(file_name, name)}, file_name + " personas")
        for option in options:
            inventory.add("voice." + kind, option, "Voice " + kind + " · " + option, option, file + "#" + enum + ";" + source + "#" + field,
                          "media", "Selected voice or interface cue and applicable playback context", CLIENTS)

    shell = WEB + "shell.tsx"
    panel = WEB + "voice-conversation.tsx"
    inventory.require(shell, "<VoiceAudioDialog", "<VoiceConversationHost", "<VoiceConversationPanel", "voice.mute(!current.muted)",
                      "voice.interrupt()", "voice.stop()", "voice.start(props.sessionID,")
    inventory.require(WEB + "composer.tsx", "<VoiceControl sessionID=")
    inventory.require(WEB + "voice-control.tsx", "createVoiceSession({", "voice.start(props.sessionID,", "voice.stop()", "setVoiceSettingsOpen(true)")
    inventory.require("apps/web/src/remote/voice-session.ts", "options.openAudio(", "options.openStream(", "attempt.stream.setMuted(muted)",
                      "attempt.stream.interrupt(cursor.outputID, cursor.playedSamples)", "previous?.stream?.stop()")
    host = block(shell, "<VoiceConversationPanel", "/>")
    buttons = set(re.findall(r'onClick=\{props\.on(\w+)\}', read(panel)))
    inventory.errors += compare(buttons, set(re.findall(r'\bon(\w+)=\{', host)), "Web voice conversation handlers")
    for name in buttons:
        title = {"UseText": "Use text", "ChooseVoice": "Choose voice"}.get(name, name)
        inventory.require(panel, title)
        inventory.add("web.voice", name, "Web voice · " + title, title,
                      panel + "#on" + name + " → " + shell + "#VoiceConversationHost", "media",
                      "Voice conversation available and action compatible with current state", "Web,mobile")
    composer = WEB + "voice-control.tsx"
    for name, title, edge in [("start", "Start voice chat", "voice.start(props.sessionID,"), ("stop", "End voice chat", "voice.stop()"),
                              ("mute", "Mute microphone", "voice.mute(!current().muted)"), ("unmute", "Unmute microphone", "voice.mute(!current().muted)"),
                              ("interrupt", "Interrupt playback", "onClick={voice.interrupt}")]:
        inventory.require(composer, title, edge)
        inventory.add("web.voice_composer", name, "Composer voice · " + title, title, composer + "#VoiceControl", "media",
                      "Composer attached to the current Session; matching microphone and playback state", "Web,mobile")
    inventory.require(composer, "onContextMenu={(event) => { event.preventDefault(); setVoiceSettingsOpen(true)", "onClick={toggle}")
    inventory.add("web.voice_composer", "settings", "Open voice settings from the microphone", "Microphone context menu",
                  composer + "#VoiceControl → " + lab + "#VoiceAudioDialog", "journey", "Composer microphone available", "Web,mobile")
    inventory.require(panel, '"Unmute" : "Mute"')
    inventory.add("web.voice", "unmute", "Web voice · Unmute", "Unmute", panel + "#onMute → " + shell + "#VoiceConversationHost",
                  "media", "Muted live conversation", "Web,mobile")
    page = WEB + "voice-audio-page.tsx"
    inventory.require(shell, "<VoiceAudioPage", "applyVoiceScreenEvent(")
    inventory.require(page, "createVoicePreviewController({", "createVoiceOutput(preview.cancel)", "output.control()", "openConversation",
                      'new CustomEvent("ycoding-navigate", {detail: 112})', "<VoiceAccountPicker", "update({ routeToken })",
                      'preview.save(chooseVoicePreferences, true, "save")', "onClick={() => selectVoice(row.id)}", "output.reset()")
    inventory.require("apps/web/src/remote/voice-audition.ts", 'request.route === "device"', "speakLocally(request, events)", "synth.speak(utterance)")
    sources = dict(re.findall(r'\b(\w+): \{ label: "([^"]+)"', block(preferences, "const routes:", "\n}")))
    inventory.errors += compare(set(literals(block(preferences, "const voiceSources = ([", "]"))), sources.keys(), "Web voice sources")
    for name, title in sources.items():
        scope = "Local browser sample only; no Session chat" if name == "device" else "Configured cloud profile and supported route"
        inventory.add("web.voice_source", name, "Web audio · " + title, title, preferences + "#voiceSources → " + page + "#VoiceAudioPage",
                      "media", scope, "Web,mobile")
    for name, title, edge in [("open", "Open voice conversation", "onClick={openConversation}"),
                              ("waveform", "Play waveform preview", "preview.listen(heroKey())"),
                              ("stop_waveform", "Stop waveform preview", "playingKey() ? preview.cancel()"),
                              ("select", "Voices", "selectVoice(row.id)"), ("account", "Voice account", "<VoiceAccountPicker"),
                              ("source", "Voice source", "update(voiceSourceChange(source.id,"), ("persona", "Persona", "update({ persona: persona.id })"),
                              ("cue", "Live Control sounds", "update({ cue: cue.id })"), ("speed", "Speaking speed", 'id="voice-page-speed"'),
                              ("reset", "Reset defaults", "output.reset()"), ("save", "Save", "onClick={save}"),
                              ("save_try", "Save & try", "canTryOnSave()"), ("retry", "Retry", "onClick={preview.retry}"),
                              ("allow_cloud", "Allow cloud preview", "onClick={preview.allowCloudPreview}")]:
        inventory.require(page, edge)
        inventory.require(lab if name == "account" else page, title)
        inventory.add("web.voice_page", name, "Voice page · " + title, title, page + "#VoiceAudioPage", "media",
                      "Voice page open; selected source and current preview state allow action", "Web,mobile")
    for tab in literals(block(lab, "type Tab = ", "\n")):
        inventory.require(lab, 'switchTab("' + tab + '")')
        inventory.add("web.voice_tab", tab, "Voice settings · " + tab, tab, lab + "#VoiceAudioPanel", "journey",
                      "Web voice settings open", "Web,mobile")
    inventory.require(lab, "select: () => void, onPreview: () => void", "() => selectRow({ voices:",
                      "() => selectRow({ persona: persona.id })", "() => selectRow({ cue: cue.id })")
    for name, title, edge in [("preview", "Play sample", "preview.listen(heroKey())"), ("stop", "Stop preview", "playingKey() ? preview.cancel()"),
                              ("retry", "Retry", "onClick={preview.retry}"),
                              ("allow_cloud", "Allow cloud preview", "onClick={preview.allowCloudPreview}"),
                              ("select", "Use selected option", "aria-pressed={selected()} onClick={select}"), ("cancel", "Cancel", "onClick={close}"),
                              ("source", "Source", 'id="voice-lab-source"'), ("language", "Language", 'id="voice-lab-locale"'),
                              ("account", "Voice account", 'aria-label="Voice account"'), ("speed", "Speaking speed", 'id="voice-lab-speed"'),
                              ("reset", "Reset defaults", "setDraft(clampVoicePreferences(defaultVoicePreferences"),
                              ("save_try", "Save & try", "tryout.play(buildSpeechRequest(saved,"), ("save", "Save", "preview.save(chooseVoicePreferences, false)")]:
        inventory.require(lab, edge)
        inventory.require(lab, title if name != "select" else 'aria-label={`Use ${row.label}`}')
        inventory.add("web.voice_lab", name, "Voice settings · " + title, title, lab + "#VoiceAudioPanel", "media",
                      "Voice settings offer the action; cloud preview requires an eligible configured route", "Web,mobile")
    for file, family, owner in [(page, "web.voice_page", "VoiceAudioPage"), (lab, "web.voice_lab", "VoiceAudioPanel")]:
        for kind in ("Voice", "Persona", "Cue"):
            inventory.require(file, "preview.preview" + kind + "Row(")
            inventory.add(family, "preview_" + kind.lower(), "Preview selected " + kind.lower(), "Preview " + kind.lower(),
                          file + "#" + owner + " → " + lab + "#createVoicePreviewController", "media",
                          "Available selection and playback route; preview is distinct from saving", "Web,mobile")
    output = WEB + "voice-output.tsx"
    inventory.require(output, 'aria-label="Output device"', "saveVoiceOutput(id)")
    inventory.require("apps/web/src/remote/voice-output.ts", "context.setSinkId(id)")
    for file in ("audio", "audition", "preview"):
        inventory.require("apps/web/src/remote/voice-" + file + ".ts", "readVoiceOutput()", "routeVoiceOutput(")
    inventory.add("web.voice_lab", "output", "Voice settings · Output device", "Output device", page + "#VoiceAudioPage → " + output + "#createVoiceOutput",
                  "media", "Browser supports output selection; device voices use system audio", "Web,mobile")
    control = WEB + "interaction-control.tsx"
    view = one(r'<InteractionControl\b([^>]+)/>', production(read(shell)))
    controls = {"RefreshAccess": "Recheck access", "OpenSettings": "Open Settings", "Reveal": "Show interaction preview",
                "Stop": "Stop control", "Resume": "Resume interaction", "Refresh": "Refresh interaction status",
                "Steer": "Send correction", "Pause": "Pause control", "StopAction": "Stop action"}
    inventory.errors += compare(set(re.findall(r'\bon(\w+)=', view)), controls.keys(), "mounted Live Control actions")
    handlers = dict(re.findall(r'\bon(\w+)=\{(\w+(?:\.\w+)*)\}', view))
    inventory.errors += compare(controls.keys(), handlers.keys(), "mounted Live Control handlers")
    for action, handler in handlers.items():
        title = controls[action]
        inventory.require(control, "props.on" + action, title)
        if handler.startswith("remote.store."):
            inventory.require("apps/web/src/remote/store.ts", handler.split(".")[-1] + ": interaction.")
        inventory.add("web.interaction", action, "Live Control · " + title, title,
                      control + "#InteractionControl → " + shell + "#" + handler, "journey", "Active Session with matching Interaction state", "Web,mobile")
    for name in literals(block("apps/web/src/remote/interaction-control.ts", "type InteractionControlAction = ", "\n")):
        inventory.require("apps/web/src/remote/interaction-control.ts", 'control(generation, "' + name + '"')
        if "web.interaction." + name not in inventory.features:
            inventory.errors.append("no mounted Web action for Interaction control: " + name)
    idle = {path: production(read(path)) for path in (shell, control, "apps/web/src/remote/store.ts")}
    inventory.errors += check_idle_sources(idle)
    inventory.require(shell, "<InteractionPreview")
    inventory.require(control, "onDblClick={resetPill}", "writeAnchor(storage, storageKey, next)",
                      "api.requestWindow(", "grant() !== generation", "setPillVoiceNotice(invokeConnectedVoice())")
    for name, trigger, edge in [("draw", "Draw on this page", "createScreenPen()"), ("undo", "Undo stroke", "setInk(undoStroke)"),
                                ("pen", "Toggle pen", "setDrawing(!drawing())"), ("clear", "Clear annotations", "setInk(emptyInk)"),
                                ("done", "Done drawing", "onClick={close}"), ("annotate", "Draw on preview", "setPen(!pen())"),
                                ("pip", "Open picture-in-picture", "pip.open(event.currentTarget)"),
                                ("microphone", "Try a spoken command", "invokeConnectedVoice()"), ("end_voice", "End voice chat", "voiceActive()"),
                                ("hide", "Hide interaction preview", "props.onReveal(!props.view.revealed)"),
                                ("drag", "Drag the pill to move it", "onPointerMove={pointerMove}"), ("cancel_drag", "Escape", "setAnchor(current.prior)"),
                                ("nudge", "Alt+Shift+Arrow", "nudgePill(anchor(), event.key,"), ("reset", "Alt+Shift+Home", "onKeyDown={keyDown}")]:
        inventory.require(control, trigger, edge)
        inventory.add("web.interaction", name, "Live Control · " + trigger, trigger, control + "#" + trigger, "journey",
                      "Matching preview, platform support and owner scope", "Web,mobile")
    for group, owner, actions in [
        ("idle", "IdleControlPill", [("send", "Send to this Session", "props.onSend(input.text, input.id)"), ("close", "Close Live Control", "onClick={props.onClose}"),
                                     ("microphone", "Talk to YCoding", "invokeConnectedVoice()"), ("stop_voice", "Stop talking to YCoding", "connectedVoiceBusy()"),
                                     ("settings", "Open Settings", "props.onOpenSettings?.(access().settingsUrl)")]),
        ("preview", "InteractionPreview", [("undo", "Undo last stroke", "setInk(undoStroke)"), ("clear", "Clear drawing", "setInk(emptyInk)"),
                                           ("done", "Done drawing", "setPen(false)")]),
    ]:
        body = declaration_body(idle[control], "export function " + owner + "(", "\n}\n", compact=False)
        for name, title, edge in actions:
            if title not in body or edge not in body:
                inventory.errors.append("unmounted Live Control action: " + group + "." + name)
            site = control + "#" + owner
            scope = "Matching " + group + " view and Session scope"
            if group == "idle":
                site += " → " + shell + "#WideWorkspace"
                if name == "send":
                    site += " → apps/web/src/remote/store.ts#sendPrompt"
                    scope += "; only a matching sent prompt receipt clears the unchanged text"
            inventory.add("web.interaction." + group, name, "Live Control · " + title, title, site, "journey", scope, "Web" if group == "idle" else "Web,mobile")


def providers(inventory):
    path = RESOURCES + "model/mod.rs"
    for name in literals(block(path, "const BUILTIN_PROVIDER_IDS:", "];")):
        inventory.add("provider", name, "Provider · " + name, name, path + "#BUILTIN_PROVIDER_IDS", "provider",
                      "Provider available for selected model and profile", "runtime", coverage="unknown")
    path = "apps/ai/src/voice.rs"
    for name in variants(path, "Provider"):
        inventory.require(path, f"Provider::{name} => Box::new(", "transport::connect(config, credential, protocol)")
        inventory.require(RUNTIME + "voice.rs", "live::Provider::" + name)
        inventory.add("voice.provider", name, "Voice · " + name, name, path + "#Provider", "media",
                      "Authorized voice provider, supported device and audio source", CLIENTS)
    path = "apps/schema/src/provider_request.rs"
    for dimension in ("ReportGroup", "ReportSort", "ReportOrder"):
        for value in literals(block(path, f"literal_type!({dimension}[", "]")):
            inventory.add("usage." + snake(dimension), value, "Usage · " + dimension.removeprefix("Report") + " · " + value,
                          value, path + "#" + dimension, "report", "Supported usage report dimension", "v5")
    encoder = block(path, "impl DomainEncode for ReportInput {", "\n}")
    decoder = block(path, "impl DomainDecode for ReportInput {", "\n}")
    fields = re.findall(r'\.(?:field|optional)\("(\w+)",\s*&self\.(\w+)\)', encoder)
    inventory.errors += compare(set(re.findall(r'pub (\w+):', block(path, "struct ReportInput {", "\n}"))),
                                {member for _, member in fields}, "usage report inputs")
    for name, member in fields:
        if not re.search(r'\b' + member + r':\s*o\s*\.(?:field|optional)(?:::[^\(]+)?\("' + name + r'"\)', decoder):
            inventory.errors.append("missing report input decoder: " + name)
        inventory.add("usage.report_input", member, "Usage report field · " + name, name, path + "#ReportInput",
                      "report", "Permitted usage scope and valid report query", "v5")
    path = RESOURCES + "model/route.rs"
    for name in variants(RESOURCES + "model/mod.rs", "ProviderFamily"):
        inventory.require(path, "ProviderFamily::" + name)
    for file in ("route", "openai_codex", "google", "grok", "providers"):
        path = "apps/ai/src/" + file + ".rs"
        body = production(read(path))
        if file == "route":
            body = block(path, "impl Route {", "\n}")
        pattern = r'(?:\bid:\s*|route\.id = |const \w*ROUTE_ID: &str = |Api::\w+ => )"([a-z][\w-]+)"'
        for name in set(re.findall(pattern, body)):
            inventory.add("route", name, "Provider route · " + name, name, path + "#" + name, "provider",
                          "Applicable protocol and selected credential class", "runtime", coverage="instrumented")
    path = RESOURCES + "acp/language.rs"
    for name in re.findall(r'route\.id = "([\w-]+)"', production(read(path))):
        inventory.add("route", name, "Provider route · " + name, name, path + "#" + name, "provider",
                      "Downstream agent owns its inner loop", "runtime", coverage="instrumented")
    path = RESOURCES + "auth/claude/sdk.rs"
    inventory.require(RESOURCES + "model/route.rs", "return claude::sdk::model(")
    inventory.require(path, "route.transport = Transport::Language(Arc::new(AgentAttempt {")
    for name in re.findall(r'route\.id = "([\w-]+)"', production(read(path))):
        inventory.add("route", name, "Provider route · " + name, name, path + "#model", "provider",
                      "Claude agent package and authorized account available", "runtime", coverage="instrumented")
    path = RESOURCES + "model/language.rs"
    inventory.require(path, 'id: format!("ai-sdk:{package}")', 'language::claim(', 'from_language(info, attempt)')
    inventory.add("route", "ai_sdk", "Provider route · Language plugin", "ai-sdk:*", path + "#from_language", "provider",
                  "Enabled extension claims the package; activation still current; route ID at most 64 bytes", "runtime", coverage="instrumented")
    path = "apps/ai/src/image_providers.rs"
    for name in re.findall(r'pub fn (\w+)\(', production(read(path))):
        inventory.require(path, f"crate::{name}_images::model(")
        inventory.add("image.provider", name, "Image provider · " + name, name, path + "#" + name, "media",
                      "Image request on supported provider", "runtime", coverage="unknown")
    image = IMAGE + "reporting.rs"
    video = VIDEO + "reporting.rs"
    image_routes = dict(re.findall(r'Provider::(\w+) => \("[^"]+", "[^"]+", "([\w-]+)"\)', production(block(image, "fn begin(", "let begin = Begin"))))
    inventory.errors += compare(set(variants(IMAGE + "input.rs", "Provider")), image_routes.keys(), "image route owners")
    for name, route in image_routes.items():
        inventory.require(IMAGE + "mod.rs", "Provider::" + name + " =>")
        inventory.add("route", route, "Provider route · " + route, route, MEDIA_GATE + " → " + image + "#Report::begin → " + image + "#Report::settle",
                      "provider", MEDIA_SCOPE + "; dispatched image generation or edit, excluding local saves", "runtime", coverage="instrumented")
    route = one(r'route_id: "([\w-]+)"\.into\(\)', production(block(video, "fn append(", "\n}")))
    inventory.require(VIDEO + "mod.rs", f'self.authorize(&context, "{route}").await?')
    inventory.add("route", route, "Provider route · " + route, route, MEDIA_GATE + " → " + video + "#Observation::transition → " + video + "#append",
                  "provider", MEDIA_SCOPE + "; submission requires a Flow-capable extension; status, resuming delivery and saving are not new generations",
                  "runtime", coverage="instrumented")


def tabular(path, header):
    data = (ROOT / path).read_bytes().decode("utf-8")
    if not data.endswith("\n") or "\r" in data or not data.startswith(header + "\n"):
        raise ValueError(f"invalid header or newline in {path}")
    rows = [tuple(line.split("\t")) for line in data[:-1].split("\n")[1:]]
    if not rows:
        raise ValueError(f"empty mapping: {path}")
    seen = set()
    for line, row in enumerate(rows, 2):
        if len(row) != header.count("\t") + 1 or not all(x.strip() == x and x.isprintable() and x for x in row):
            raise ValueError(f"invalid row at {path}:{line}")
        if row[0] in seen:
            raise ValueError(f"repeated key at {path}:{line}")
        seen.add(row[0])
    return rows


def check_lesson_activation(sources, follow, errors):
    config = CORE + "session/harness_config.rs"
    runtime = RUNTIME + "production.rs"
    access = CORE + "session/recall/lessons.rs"
    ledger = CORE + "harness/ledger.rs"
    if declaration_body(sources[config], "#[derive(Clone, Debug, Default, PartialEq, Eq)]\npub struct Resolved {", "\n}") != "pubenabled:bool,pubdisabled_mode:bool,":
        errors.append("guidance must be off by default: " + config)
    follow(config, "Resolved::active", '-> bool {self.enabled && !self.disabled_mode', final=True)
    follow(config, "layer", 'let disabled_mode = mode(&object, path)?.map_or(resolved.disabled_mode, |mode| mode == Mode::Disabled); '
           'Ok(Resolved {enabled: object.optional::<bool>("enabled")?.unwrap_or(resolved.enabled), disabled_mode})', final=True)
    follow(config, "resolve", 'values.try_fold(None, |resolved: Option<Resolved>, value| {layer(resolved.unwrap_or_default(), value, &path).map(Some)})', final=True)
    follow(config, "trial", 'let mut enabled = true; let mut opted_in = false; let mut limits = Limits {mode: Mode::Sequential, ..Limits::default()};',
           'for (fields, trusted) in trial_documents(configuration) {',
           'if let Some(next) = flag("enabled")? {enabled = next && (trusted || enabled);} '
           'if let Some(next) = flag("trials")? {opted_in = next && (trusted || opted_in);} '
           'if let Some(next) = mode(&object, &path).map_err(|_| Stop::InvalidLimits)? {if trusted || next == Mode::Disabled {limits.mode = next;} '
           'else if enabled && opted_in && limits.mode != Mode::Disabled && next != limits.mode {return Err(Stop::InvalidLimits);}}',
           'if !enabled || !opted_in || limits.mode == Mode::Disabled {return Err(Stop::Disabled);} Ok(Trial {limits, review_only})', final=True)
    follow(runtime, "Factory::compose_started", 'let harness = ycoding_core::session::harness_config::resolve(prepared.disk.values("harness"))'
           '.map_err(|_| unavailable("harness configuration"))?.filter(ycoding_core::session::harness_config::Resolved::active);',
           'if harness.is_some() && let Some(directory) = harness_directory(roots, repository.as_ref())? {',
           'let ledger = Arc::new(ycoding_core::harness::Ledger::new(directory)); let engine = ycoding_core::harness::Engine::new(ledger.clone(),',
           'runner.install_harness(ycoding_core::session::runner::harness_hooks::Hooks::new(engine)); '
           'self.globals.usage_views.track_harness(&roots.data, &ledger); self.wake_usage();}')
    follow(access, "enabled", '-> bool {!configuration.left_out() && harness_config::resolve(configuration.values("harness"))'
           '.is_ok_and(|value| value.is_some_and(|settings| settings.active()))', final=True)
    follow(access, "Access::open", 'if owner.scope != session::Scope::Bound || agent.is_empty() || !enabled(configuration) {return None;}',
           'access.current().await.then_some(access)', final=True)
    follow(access, "Access::authorized", 'let Ok(configuration) = self.configuration.snapshot() else {return false;}; '
           'let limits = memory::Limits::from_configuration(&configuration); if !enabled(&configuration) || !limits.enabled {return false;}',
           '["memory", "memory_read"].into_iter().all(|action| {matches!(self.permissions.evaluate_effective(&self.owner.id, '
           'Some(&self.agent), &action.into(), &resource), Ok(Effect::Allow))})', final=True)
    if (declaration_body(sources[ledger], "pub enum State {", "\n}") != "#[default]Candidate,Active,Retired,"
            or declaration_body(sources[ledger], "const IDLE_MS: i64 = ", ";") != "30*24*60*60*1000"
            or declaration_body(sources[ledger], "const EVIDENCE_LIMIT: usize = ", ";") != "64"
            or re.search(r'(?:\.state\s*=|\bstate\s*:)\s*State::Active\b', sources[ledger])):
        errors.append("lesson retention or automatic activation changed: " + ledger)
    follow(ledger, "Index::build", 'if entry.state != State::Active || entry.ineffective || !entry.keyed() {continue;}',
           'index.errors.entry((tool.clone(), error.clone())).or_default().push(at);', 'index.paths.entry(path.clone()).or_default().push(at);}} Ok(index)', final=True)
    follow(ledger, "Entry::active", '-> bool {self.state == State::Active && !self.ineffective && !self.sources.contains(family) && self.keyed() '
           '&& now.saturating_sub(self.used_ms) <= IDLE_MS', final=True)
    follow(ledger, "Ledger::record", 'self.update(|book, now| {let source = self.owner(book, session); let trials = self.trials(book)?; '
           'if trials.families.contains_key(&source) || trials.evicted(&source) {return Err(Error::Denied("evaluation families cannot teach lessons".into()));}',
           'if entry.sources.contains(&source) || entry.last_session == session || entry.last_session == source {return Ok(entry.id.clone());} '
           'if entry.sources.len() < EVIDENCE_LIMIT {entry.sources.insert(source.clone()); entry.seen = entry.seen.saturating_add(1); '
           'entry.last_session = source; entry.used_ms = now; book.saved_ms = Some(now);} return Ok(entry.id.clone());} self.make_room(book)?;',
           'book.lessons.push(Entry {id: id.clone(), cue, lesson, tool: draft.tool.clone(), error, path, last_session: source.clone(), '
           'sources: BTreeSet::from([source]), seen: 1, used_ms: now, ..Entry::default()}); Ok(id)})', final=True)
    follow(ledger, "Ledger::candidates", 'let index = self.index()?; let hits = index.matches(event);',
           'let owner = self.owner(&index.book, family); let now = (self.clock)(); let mut choices = Vec::new(); '
           'for at in hits {let entry = &index.book.lessons[at]; if !entry.active(&owner, now) {continue;} let lesson = entry.lesson(false);',
           'if event.failure.is_some() && !choices.is_empty() {self.observe(&owner, event, &index)?;} '
           'Ok(choices.into_iter().map(|(_, lesson)| lesson).collect())', final=True)
    follow(ledger, "Ledger::select", 'if delivery.withheld || !ids.insert(&delivery.id) || !entry.active(&owner, now) || revision(entry) != delivery.revision '
           '|| entry.lesson(false).matches(event).map(|hit| hit.reason) != Some(delivery.reason) {return Ok(Vec::new());}')
    follow(ledger, "Ledger::replay", 'if !entry.active(&owner, now) || revision(entry) != version {return Ok(None);}',
           'if !group.open(now) || trial.incomplete {return Ok(None);}')
    follow(ledger, "expire", 'for entry in &mut book.lessons {if now.saturating_sub(entry.used_ms) > IDLE_MS {entry.state = State::Retired;}}', final=True)
    follow(ledger, "Ledger::update", 'expire(&mut book, now); let value = change(&mut book, now)?; replace(&self.directory, BOOK, &book).map_err(unavailable)?; '
           'self.finish_archive(&mut book)?; Ok(value)', final=True)
    follow(ledger, "Ledger::status", 'expire(&mut book, (self.clock)()); let count = |state| {book.lessons.iter().filter(|entry| entry.state == state).count()};',
           'candidate: count(State::Candidate), active: count(State::Active), retired: count(State::Retired), archived: book.archived')


def check_learning_policy(sources):
    errors = ["missing learning policy source: " + path for path in LEARNING_POLICY_PATHS if not sources.get(path)]
    if errors:
        return errors
    follow = source_bindings(sources, errors)
    check_lesson_activation(sources, follow, errors)
    history, dispatch, budget = (REFINEMENT + name + ".rs" for name in ("evidence", "dispatch", "budget"))
    cli = RUNTIME + "launch/trials.rs"
    if declaration_body(sources[history], "const PAIRS: usize = ", ";") != "8":
        errors.append("changed required independent pair count: " + history)
    historical = {"ScopedCanary", "Regression"}
    emitted = {"ReusedHoldout", "UnsupportedComposition", "InsufficientEvidence", "Retained"}
    declared = set(re.findall(r'\b([A-Z]\w*)\s*,', declaration_body(sources[history], "pub enum Disposition {", "\n}", compact=False)))
    errors += compare(historical | emitted, declared, "trial evidence decisions: " + history)
    errors += compare(emitted, set(re.findall(r'Disposition::(\w+)', publication_method(sources[history], "History::record"))),
                      "live trial evidence decisions: " + history)
    for path in (history, dispatch, budget):
        if re.search(r'\b(?:incumbent_retained\s*[:=]\s*false|canary_revision\s*[:=]\s*Some\b|automatic\s*:\s*true)', sources[path]):
            errors.append("automatic trial promotion or rollback: " + path)
    follow(history, "History::view", '-> Lineage {Lineage {current: self.current.clone(), previous: self.previous(), version: 1, '
           'scope: "workspace_rebuild_trials_only", improvement_established: false,', 'canary: None, last_known_good: None, '
           'revisions: self.revisions.clone(), reversals: self.reversals.clone()}', final=True)
    follow(history, "History::retain", 'self.revisions.retain(|r| {rows.iter().any(|row| {row.repository == repository && row.id == r.trial '
           '&& row.evidence_revision.as_ref() == Some(&r.id)})}); self.reversals.retain(|event| {self.revisions.iter().any(|revision| revision.id == event.from)});',
           'if self.tip().is_none() && self.current.as_ref() != Some(&baseline()) {self.current = None;}', adjacent=True, final=True)
    follow(history, "History::prior", 'let selected = self.tip()?; if selected.expires_ms <= now() || selected.canary.is_some() '
           '|| matches!(selected.disposition, Disposition::ScopedCanary | Disposition::Regression) || selected.graph != task.graph '
           '|| selected.snapshot != digest(task.revision()) || selected.baseline != baseline()',
           '|| self.revisions.iter().any(|revision| {[task.id(), task.held_out_id()].iter().any(|id| revision.task == *id || revision.held_out == *id)})',
           '|| self.reversals.iter().filter(|event| event.automatic).filter_map(|event| self.get(&event.from)).any(|reverted| {'
           'reverted.guidance == selected.guidance && reverted.snapshot == selected.snapshot && reverted.model == selected.model '
           '&& reverted.tools == selected.tools}) {return None;}',
           'let max = limits.recall_limit.min(limits.max_items) as usize; let guidance = selected.guidance.iter().copied().filter(|_| selected.qualified)'
           '.filter(|g| g.text().len() <= limits.max_item_bytes as usize).take(max).collect::<Vec<_>>();',
           'let rejected = selected.rejected.iter().copied().filter(|g| g.text().len() <= limits.max_item_bytes as usize).take(max - guidance.len()).collect::<Vec<_>>();',
           'if guidance.is_empty() && rejected.is_empty() {return None;} Some(Prior {revision: selected.id.clone(), guidance, rejected, '
           'expires_ms: selected.expires_ms, model_key: selected.model.clone(), tool_key: selected.tools.clone()})', adjacent=True, final=True)
    follow(history, "qualified", '-> bool {plan::improves(candidate, control) && candidate.cost_microusd <= control.cost_microusd '
           '&& candidate.tokens.zip(control.tokens).is_some_and(|(new, old)| old > 0 && new.saturating_mul(100) <= old.saturating_mul(95))', final=True)
    follow(history, "History::record", '-> Result<(), Stop> {if row.canary_revision.is_some() {return Err(Stop::Stale);} '
           'if !row.held_out_fresh {row.decision = Some(Disposition::ReusedHoldout); return Ok(());} let mut receipts = BTreeSet::new();',
           'if row.owner_key.is_none() || row.stop.is_some() || row.finished_ms.is_none() || row.recovered || row.cancellation_requested '
           '|| row.in_flight != 0 || row.attempts as usize != row.probes.len() || row.model_key.is_empty() || row.tool_key.is_empty() '
           '|| row.task_id == row.held_out_id || row.tokens.is_none() || row.cost_microusd.is_none()',
           '|| row.probes.iter().any(|probe| {probe.stop.is_some() || probe.verified.is_none() || probe.attempts != 1 '
           '|| probe.tokens.is_none_or(|tokens| tokens == 0) || probe.cost_microusd.is_none() '
           '|| !probe.receipt.as_ref().is_some_and(|id| !id.is_empty() && receipts.insert(id.clone()))}) '
           '|| self.revisions.iter().any(|revision| revision.receipts.iter().any(|id| receipts.contains(id))) {return Err(Stop::MissingReceipt);}',
           'let one = |arm| {let mut probes = row.probes.iter().filter(|p| p.arm == arm); let first = probes.next().ok_or(Stop::MissingReceipt)?; '
           'if probes.next().is_some() {return Err(Stop::MissingReceipt);} Ok(first)};',
           'let primary = one(Arm::Baseline)?; let composed = one(Arm::Composed)?; let control = one(Arm::HeldOutBaseline)?; let candidate = one(Arm::HeldOutComposed)?;',
           'if !primary.guidance.is_empty() || !control.guidance.is_empty() || row.guidance != candidate.guidance {return Err(Stop::InvalidProposal);}',
           'let supported = !row.guidance.is_empty() && composed.guidance == row.guidance && plan::improves(composed, primary) '
           '&& row.guidance.iter().all(|g| {row.proposals.iter().any(|p| p.delta == *g && p.supported == Some(true))}); '
           'let win = supported && qualified(candidate, control); let baseline = baseline();',
           'let previous = self.revisions.iter().filter(|r| {r.model == row.model_key && r.tools == row.tool_key && r.graph == row.graph_key '
           '&& r.snapshot == row.snapshot && r.guidance == row.guidance && r.baseline == baseline}); '
           'let pairs = if supported {previous.clone().count() + 1} else {0};',
           'let parent = self.current.clone().unwrap_or_else(|| baseline.clone()); let id = digest(&format!("refinement/v1:{parent}:{}", row.json()));',
           'let corroborated = win && pairs >= PAIRS && previous.clone().all(|r| {r.qualified && r.expires_ms > now() '
           '&& !self.reversals.iter().any(|event| event.from == r.id)}); let expires_ms = row.started_ms + DAY; '
           'let expires_ms = if corroborated {previous.fold(expires_ms, |expiry, r| expiry.min(r.expires_ms))} else {expires_ms};',
           'let disposition = if !supported {Disposition::UnsupportedComposition} else if win && !corroborated {Disposition::InsufficientEvidence} '
           'else {Disposition::Retained}; row.decision = Some(disposition); row.evidence_revision = Some(id.clone());',
           'self.revisions.push(Revision {id: id.clone(), parent, trial: row.id.clone(), task: row.task_id.clone(), held_out: row.held_out_id.clone(), '
           'graph: row.graph_key.clone(), snapshot: row.snapshot.clone(), baseline, model: row.model_key.clone(), tools: row.tool_key.clone(), '
           'expires_ms, guidance: row.guidance.clone(), rejected: row.proposals.iter().filter(|p| p.supported == Some(false)).map(|p| p.delta).collect(), '
           'receipts: receipts.into_iter().collect(), disposition, qualified: win, pairs, canary: None}); self.current = Some(id); Ok(())', adjacent=True, final=True)
    follow(dispatch, "Execution::execute", 'let mut composition = incumbent.guidance; parallel.sort_by_key(|probe| (probe.cost_microusd, probe.tokens)); '
           'for probe in parallel {if composition.len() < row.limits.max_items as usize && !composition.iter().any(|delta| delta.arm() == probe.arm) '
           '{composition.extend(probe.guidance);}} composition.sort_unstable();',
           'let composed = self.batch(row, &resolved, &[Variant::new(Arm::Composed, &composition)]).await?[0].clone(); '
           'if plan::improves(&composed, &baseline) {row.guidance = composed.guidance.clone();}',
           'let mut holdout = [Variant::new(Arm::HeldOutBaseline, &[]), Variant::new(Arm::HeldOutComposed, &row.guidance)]; '
           'if reverse {holdout.reverse();} for variant in holdout {self.batch(row, &resolved, &[variant]).await?;} self.check(&resolved).await',
           adjacent=True, final=True)
    follow(budget, "Ticket::persist", 'row.incumbent_retained = true; if row.stop.is_none() && let Err(reason) = '
           'state.histories.entry(row.repository.clone()).or_default().record(&mut row) {row.stop = Some(reason);}} else {check?;} '
           'state.pending = pending; *current = row.clone(); state.write(&ticket.directory)?;')
    follow(cli, "execute", 'Action::Revert {current, previous} => {let repository = repository()?; let state = refinement::lineage(data, &repository)?; '
           'if state.current.as_ref() != Some(&current) || state.previous.as_ref() != Some(&previous) {return Err(Stop::Stale);} '
           'refinement::rollback(data, &repository, &current)?.json()}}; Ok((output, EXIT_OK))', final=True)
    follow(budget, "rollback", 'let history = state.histories.get_mut(repository).ok_or(Stop::Stale)?; history.rollback(expected_revision)?; '
           'let view = history.view(); state.write(&directory)?; Ok(view)', final=True)
    follow(history, "History::rollback", '-> Result<(), Stop> {if self.current.as_deref() != Some(expected) {return Err(Stop::Stale);} '
           'let to = self.previous().ok_or(Stop::Stale)?; self.reversals.push(Reversal {from: expected.into(), to: to.clone(), at_ms: now(), '
           'automatic: false, trigger: None}); self.current = Some(to); Ok(())', final=True)
    follow(CORE + "harness/resources.rs", "rollback_committed", 'let prepared = rows.first().ok_or_else(|| Error::Invalid("empty adoption journal".into()))?;',
           'if prepared["outcome"] != "prepared" || prepared["repositoryId"] != repository || prepared["beforeSha256"] != sha256(original) '
           '|| prepared["afterSha256"] != sha256(installed) || !rows.last().is_some_and(|row| row["outcome"] == "committed") '
           '{return Err(Error::Conflict("rollback does not match a committed adoption".into()));}',
           'let scope = match prepared["scope"].as_str() {Some("user") => Scope::User, Some("repository") => Scope::Repository, '
           '_ => return Err(Error::Invalid("invalid recorded resource scope".into()))}; '
           'let path = prepared["path"].as_str().ok_or_else(|| Error::Invalid("missing recorded resource path".into()))?;',
           'apply_with_lineage(roots, Proposal {repository, scope, path, before: installed, after: original}, Some(transaction))?.commit()', adjacent=True, final=True)
    return errors


def refinement(inventory):
    schema = CORE + "session/refinement.rs"
    cli = RUNTIME + "launch/trials.rs"
    dispatch = REFINEMENT + "dispatch.rs"
    task = REFINEMENT + "task.rs"
    budget = REFINEMENT + "budget.rs"
    plan = REFINEMENT + "plan.rs"
    inventory.errors += check_learning_policy({path: production(read(path)) for path in LEARNING_POLICY_PATHS})
    inventory.require(CORE + "session/mod.rs", "pub mod refinement;")
    inventory.require(schema, "pub use dispatch::{Runtime, run}", "pub use task::Task;", "pub probes: Vec<Probe>", "pub receipt: Option<String>",
                      "pub use budget::{Ticket, cancel, learning, lineage, load_prior, results, revert_learning, rollback,}",
                      "pub use discovery::{Cycle, Learning, discover};", "pub decision: Option<Disposition>",
                      "pub prior_revision: Option<String>", "pub evidence_revision: Option<String>", "pub held_out_fresh: bool",
                      "pub prior_changed_order: bool", "pub canary_revision: Option<String>",
                      '#[serde(rename_all = "camelCase", deny_unknown_fields)] pub struct Summary',
                      'impl Summary {pub fn json(&self) -> String {serde_json::to_string(self)')
    inventory.require(cli, "mod start;", "harness_config::trial(&config)", "Task::prepare(&options.directory, Path::new(path))",
                      '"local-task-and-policy-only"', "start::run(options, task, trial, config)?", "public_summary(row)?", "rows.iter().map(public_summary)",
                      'parse_json(&row.json())', 'for key in ["ownerKey", "repository"] {object.remove(&key.into());}', '"native-refinement"',
                      'object.insert("improvementEstablished".into(), JsonValue::Bool(false))', "feature_value::trial_comparison(row)",
                      'object.insert("comparison".into(), comparison.encode())', "lines.extend(rows.iter().map(status_line))",
                      "(true, 1, None, Some(success))", "refinement::cancel(data, &id)?", "refinement::rollback(data, &repository, &current)?",
                      "state.current.as_ref() != Some(&current)", "state.previous.as_ref() != Some(&previous)",
                      "refinement::lineage(&roots.data, repository)", 'format!("adoption and rollback: {}", state.json())')
    inventory.errors += check_trial_launch({path: production(read(path)) for path in TRIAL_LAUNCH_PATHS})
    inventory.require(RUNTIME + "production/refinement.rs", "harness_config::trial(&current)", "catalog.configured_default()",
                      "harness_config::trial_documents(configuration).all(|(doc, trusted)|", "!affects_model || trusted",
                      "if !trusted_model(&configuration)", "current.entries != configuration.entries || !trusted_model(&current)",
                      "credentials.resolve_selection(&selected.provider_id.0, integration, &profile.0, &binding)", "!trusted_model(&current)",
                      "model::quota::stored(&client, &location, &selected.provider_id, &account)", "Service::for_refinement(client)",
                      'effect: permission::Effect("deny".into())', "let executor = provider_executor()",
                      "decision::engine::DecisionEngine::new(", "executor: executor.clone()", "runner: runner::Local::new(services)")
    inventory.require(dispatch, "let settings = check_configuration(&configuration)?", "let settings = harness_config::trial(&current)?",
                      "task.limits(settings.limits)? != limits", "configuration.entries != current.entries", "pub decisions: Option<&'a DecisionEngine>",
                      "task.admit(&path, limits, &cancel, Some(&guard), prior.as_ref())?", "route_quota(runtime.quota, selected)?",
                      "prior.filter(|_| limits.recall_limit != 0)", "row.held_out_fresh && prior.model_key == row.model_key && prior.tool_key == row.tool_key",
                      "let initial = self.prior.as_ref().map(|_| plan::proposals(row, None, &baseline))",
                      "let probes = self.batch(row, &resolved, &variants).await?; row.prior_changed_order |= initial.as_ref().is_some_and(|default| {",
                      "group.iter().any(|(index, _)| row.proposals[*index].delta != default[*index].delta)",
                      "if row.prior_changed_order || group.iter().any(|(index, _)| row.proposals[*index].prior)",
                      "row.prior_revision = self.prior.as_ref().map(|prior| prior.revision.clone())",
                      "execution.execute(&mut row).await", "execution.ticket.save(&mut row, true).await?", "isolate(&mut request, &namespace)",
                      "cap(&mut request, resolved)?", "self.ticket.reserve_batch(row, pending.clone()).await?", "self.probe(variant, request, resolved, &cancellation, id)",
                      "helper::stream_observed_with_id(", "trace.sends == 1 && trace.confirmed && !trace.rejected", 'source: "harness-probe"',
                      "read_receipts(&store, &session, total + 1)", "unmatched(row, receipts)?", "Some(build.verify(&artifact))",
                      "slot.take(&mut unmatched, &self.owner.id, &self.agent.id)?", "settle(row, result.probe, &entry, Some(result.sent))?",
                      "plan::proposals(row, self.prior.as_ref(), &baseline)", "plan::with_delta(", "plan::supported(", "plan::improves(&composed, &baseline)",
                      "for variant in holdout {self.batch(row, &resolved, &[variant]).await?;}", "self.controlled().fuse()", "cancellation.cancel()")
    inventory.require(REFINEMENT + "recovery.rs", 'entry.source.as_str() == Some("harness-probe")', "v.reported_attempts == 1",
                      "v.priced_attempts == 1", "probe.receipt = entry.id.as_str().map(digest)", "probe.stop.get_or_insert(Stop::MissingReceipt)",
                      "row.probes.push(probe)", "row.attempts.saturating_add(probe.attempts)")
    inventory.require(budget, "row.tokens = None", "row.cost_microusd = None", "recover(&directory, &mut rows)?", "Stop::Interrupted",
                      "write(&directory, CANCEL, id)?", "row.repository == repository", "limits.bounded(self)", "state.write(&ticket.directory)?",
                      "history.prior(task, limits)", "history.prior(self, limits)", "history.rollback(expected_revision)?", "state.write(&directory)?",
                      "state.histories.entry(row.repository.clone()).or_default().record(&mut row)", "history.retain(&self.rows, repository)",
                      "held_out_fresh: !rows.iter().any(", "r.attempts != 0 || r.in_flight != 0", "r.held_out_id == *id || r.task_id == *id",
                      "*current = row.clone(); state.write(&ticket.directory)?", "write(directory, JOURNAL, Sealed {", "Ok(sealed.journal)")
    inventory.require(task, "waves: schedule(&nodes, target)?", "waves == self.waves")
    inventory.require(plan, "candidate.receipt.is_some()", "incumbent.receipt.is_some()", "candidate.verified == Some(true)",
                      "let previous = prior.map_or(&[][..], |value| value.guidance.as_slice())", "!previous.contains(g)",
                      "prior.is_some_and(|p| p.rejected.contains(g))", "prior: previous.contains(&delta)",
                      "new_cost <= old_cost", "new_tokens < old_tokens", "engine.evaluate_with_deterministic(", "outcome.path == ExecutionPath::Deterministic")
    component = one(r'component:\s*"([\w.]+)"', block(plan, "fn supported(", "\n}"))
    inventory.add("decision.workflow", component, "Decision · " + component, component, plan + "#supported", "decision",
                  "Deterministic verified contrast only; no escalation or extra model request", "runner", coverage="unknown")
    for variant in variants(schema, "Arm"):
        source, handler = (plan, "arm") if variant in {"General", "Domain"} else (dispatch, "execute")
        inventory.require(source, "Arm::" + variant)
        trigger = snake(variant)
        inventory.add("refinement.arm", variant, "Trial arm · " + trigger.replace("_", " "), trigger,
                      schema + "#Arm → " + source + "#" + handler, "trial", "Eligible trial phase with a matching probe receipt", "runner,CLI",
                      coverage="instrumented", selector="harness results probes[].arm=" + trigger + "; match receipt, attempts, stop and verification")
    options = variants(plan, "Guidance")
    inventory.errors += compare(set(options), set(re.findall(r'Self::(\w+)\s*=>', block(plan, "fn text(", "\n    }"))), "trial guidance")
    proposals = block(plan, "fn proposals(", "\n}")
    for option in options:
        if not re.search(r'\b' + option + r'\s*=>', proposals):
            inventory.errors.append("missing proposal owner: " + option)
        trigger = snake(option)
        inventory.add("refinement.guidance", option, "Trial guidance · " + trigger.replace("_", " "), trigger,
                      plan + "#Guidance → " + plan + "#proposals", "trial", "Matching task and candidate; a proposed change is not an execution",
                      "runner,CLI", coverage="unknown")
    for route in literals(block(dispatch, "fn cap(", "return Err(Stop::UnsupportedRoute)")):
        if "route." + snake(route) not in inventory.features:
            inventory.errors.append("unknown refinement route: " + route)


def service_bindings():
    groups = {
        "services": ["Core", "PlatformServices", "CatalogServices", "ProviderUsageServices", "IntegrationServices",
                     "SessionServices", "DestinationServices", "Services", "Environment"],
        "production/globals": ["Globals"], "production": ["Composed"], "locations": ["ServiceSet"],
        "production/refinement": ["Refinement"], "production/standalone": ["Composed"],
    }
    result = set()
    for file, structs in groups.items():
        for name in structs:
            body = block(RUNTIME + file + ".rs", "struct " + name + " {", "\n}")
            body = re.sub(r'#\[cfg\(test\)\]\s*pub [^\n]+', '', body)
            fields = re.findall(r'^    pub(?:\(\w+\))? (\w+):', body, re.M)
            if not fields:
                raise ValueError(f"empty runtime service group {name}")
            scope = "Standalone" if file == "production/standalone" else name
            result.update(scope + "." + field for field in fields)
    return result


def method_owner(body, position):
    scope = body[:position].rsplit("\n}", 1)[-1]
    owner = re.search(r'(?m)^(?:impl(?:<[^>\n]+>)? (?:[^\n{]*? for )?|trait )(\w+(?:::\w+)*)\b[^\n{]*\{', scope)
    return owner[1] if owner else "self"


def services(inventory):
    mapped = set()
    for key, label, trigger, owner, contract, scope, clients, coverage, bindings in tabular(SERVICES, SERVICE_HEADER):
        family, name = key.split(".", 1)
        for location in owner.split(";"):
            path, symbol = location.split("#")
            if not re.fullmatch(r'apps/[a-z-]+/src/[\w/-]+\.rs', path) or re.search(r'(tests?|fixture)s?[/_.]', path):
                raise ValueError(f"invalid service owner: {key}")
            code = production(read(path))
            parent, _, function = symbol.rpartition("::")
            matches = [match for match in re.finditer(r'\bfn\s+' + re.escape(function) + r'\b(?:\[[^\]]+\]|[^;{\[])*\{\s*[^\s}]', code)
                       if not parent or method_owner(code, match.start()) == parent]
            if not matches:
                inventory.errors.append(f"missing service implementation: {key} → {location}")
            elif len(matches) != 1:
                inventory.errors.append(f"ambiguous service implementation: {key} → {location}")
        if bindings != "-":
            for binding in bindings.split(","):
                if binding in mapped:
                    inventory.errors.append(f"ambiguous service registration {binding}")
                mapped.add(binding)
        if key in {"media.image_costs", "media.video_costs", "media.generation"}:
            owner = MEDIA_GATE + ";" + owner
            scope = MEDIA_SCOPE + ". " + scope
        inventory.add(family, name, label, trigger, owner, contract, scope, clients, coverage=coverage,
                      version=2 if key in {"inference.prompt", "service.recall"} else 1)
    inventory.errors += compare(service_bindings(), mapped, "runtime service registrations")
    path = CORE + "process/guardrails/mod.rs"
    inventory.require(path, "fn classify(", "fn parse_rule(")
    for source in re.findall(r'include_str!\("(defaults/[\w-]+\.md)"\)', block(path, "const DEFAULT_RULES:")):
        file = CORE + "process/guardrails/" + source
        rule = one(r'\nid: ([\w-]+)\n', read(file))
        inventory.add("guardrail", rule, "Guardrail · " + rule, rule, file + "#id", "safeguard",
                      "Rule enabled; requested action and resources match", "runtime")
    path = RUNTIME + "production/view_consumers.rs"
    for name in variants(path, "Lane"):
        inventory.require(path, "Lane::" + name, "fn step(")
        inventory.add("projection", name, "Background projection · " + name, name, path + "#Lane", "projection",
                      "Durable cursor has work or reconciliation due", "runtime", coverage="unknown")


def phone_dispatch(path, method, text):
    imports = {name.strip(): PHONE + module + ".tsx"
               for names, module in re.findall(r'import \{ ([^}]+) \} from "\./([\w/-]+)"', text)
               for name in names.split(",")}
    body = one(r'(?s)function ' + method + r'\(.*?switch \((?:props\.)?id\) \{(.*?)\n  \}', text)
    cases = {}
    for branch in re.finditer(r'((?:\s*case "\w+":)+)\s*return ([^\n]+)', body):
        if not re.fullmatch(r'(?:<>)?(?:<\w+ \{\.\.\.props\}/>)+(?:</>)?', branch[2]):
            raise ValueError(f"unparsed phone return: {path}#{method}")
        sites = []
        for name in re.findall(r'<(\w+) ', branch[2]):
            source = imports.get(name)
            if not source or f"export function {name}(" not in production(read(source)):
                raise ValueError(f"unresolved phone component: {path}#{name}")
            sites.append(source + "#" + name)
        for name in literals(branch[1]):
            if name in cases:
                raise ValueError(f"duplicate phone case: {path}#{name}")
            cases[name] = path + "#" + method + " → " + ";".join(sites)
    if not cases or len(cases) != body.count("case "):
        raise ValueError(f"unparsed phone dispatch: {path}#{method}")
    return cases


def phone_destinations(inventory):
    contract = PHONE + "contract.ts"
    navigation = PHONE + "navigation.ts"
    workspace = PHONE + "workspace.tsx"
    details = PHONE + "details.tsx"
    inventory.require(WEB + "shell.tsx", '<Show when={phoneLayout()} fallback={<WideWorkspace />}>',
                      "<PhoneWorkspace navigation={navigation}", "<PhoneAccountResult />", "<PhoneAccess />")
    inventory.require(contract, 'destinations.find(item => hash === `#phone/${item.id}`)?.id')
    inventory.require(navigation, "const id = phoneDestination(hash)", "const id = screenDestinations[number - 1]",
                      "const go = (id: PhoneScreen,", "stack: within(active, next)", "const screen = parseScreenHash(hash)",
                      "if (page().target.screen === undefined) return go(id, { screen: number, sessionID: page().owner })")
    inventory.require(PHONE + "screen-index.tsx", "<ScreenIndexDialog open={open()}", "onJump={select}", "nav.screen(number)")
    inventory.require(WEB + "screen-index-model.ts", 'return `#screen/${screen}`')
    inventory.require(workspace, "if (!value) return destinations", "nav.tab(root.id)", "nav.go(item.id)",
                      'id === "explore" || id === "search" ? <Finder desk={desk} query={query()}/> : content(id, current.target)',
                      "<Body {...actionProps} id={id} target={target} sheet={sheet}/>", "default: return <PhoneDetails {...props}/>")
    primary = phone_dispatch(workspace, "Body", production(read(workspace)))
    secondary = phone_dispatch(details, "PhoneDetails", production(read(details)))
    inventory.errors += compare({"agent"}, primary.keys() & secondary.keys(), "shared phone destinations")
    inventory.require(workspace, 'case "agent": return <><PhoneDetails {...props}/><ChildPreview {...props}/></>')
    body = production(block(contract, "const destinations = [", "] as const"))
    rows = re.findall(r'\{ id: "(\w+)", title: "([^"]+)", group: "([^"]+)", commands: \[[^\]]*\] \}', body)
    if not rows or len(rows) != body.count("{"):
        raise ValueError("unparsed phone destinations: " + contract)
    ids = {name for name, _, _ in rows}
    inventory.errors += compare(ids, primary.keys() | secondary.keys(), "phone destination components")
    inventory.errors += compare(ids, {row.trigger for key, row in inventory.features.items() if key.startswith("tui.destination.")},
                                "phone and terminal destinations")
    special = set(literals(block(contract, "type PhoneScreen =", "\n")))
    inventory.errors += compare({"explore", "search", "commands"}, special, "phone workspace routes")
    pages = literals(block(navigation, "const screenDestinations:", "\n]"))
    if len(pages) != int(one(r'const SCREEN_COUNT = (\d+)', read(WEB + "screen-index-model.ts"))) or set(pages) - ids - special:
        inventory.errors.append("unresolved numbered phone destination")
    aliases = defaultdict(list)
    for number, name in enumerate(pages, 1):
        aliases[name].append(f"#screen/{number}")
    for name, title, group in rows:
        owner = contract + "#" + name + " → " + workspace + "#Finder;" + navigation + "#routeFrom"
        owner += " → " + primary.get(name, workspace + "#Body")
        if name in secondary:
            owner += (";" if name in primary else " → ") + secondary[name]
        inventory.add("mobile.destination", name, "Phone · " + title, name, owner, "journey",
                      "Phone workspace active; " + group + " destination and required scope available", "mobile", ["#phone/" + name, *aliases[name]])
    for name in special - {"commands"}:
        inventory.require(contract, f'if (hash === "#phone/{name}") return "{name}"')
        inventory.add("mobile.route", name, "Phone · " + name.title(), "#phone/" + name,
                      contract + "#phoneDestination → " + navigation + "#routeFrom → " + workspace + "#Finder",
                      "journey", "Phone workspace active", "mobile", aliases[name])
    tabs = set(literals(block(contract, "type PhoneTab =", "\n")))
    inventory.errors += compare(tabs, set(literals(block(workspace, "const menu = [", "]"))), "phone menu")
    inventory.errors += compare(tabs, set(re.findall(r'id: "(\w+)"', block(navigation, "const tabs = [", "] as const"))), "phone tabs")
    inventory.require(workspace, "<For each={tabs}>", "onClick={() => nav.tab(tab.id)}")
    return ids


def phone_sheets(inventory, ids):
    navigation = PHONE + "navigation.ts"
    workspace = PHONE + "workspace.tsx"
    inventory.require(navigation, "const showSheet = (id: PhoneSheet,", "apply({ ...current, sheet: { id, target,")
    inventory.require(workspace, "<PhoneSheet nav={nav}>{openLayer(layer)}</PhoneSheet>", 'if (layer.id === "search") return <FindScreens desk={desk}/>',
                      'if (layer.id === "projectAdd" || layer.id === "projectNew" || layer.id === "projectReview") return content("members", target, layer.id)',
                      'if (layer.id === "run" || layer.id === "trace") return <RunDetails {...actionProps} id="focus" target={target} sheet={layer.id}/>',
                      "return content(layer.id, target, layer.id)")
    sites = defaultdict(set)
    for path in source_files(PHONE, "**/*.tsx"):
        for argument in re.findall(r'\bshowSheet\(([^,\n]+)', production(read(path))):
            names = literals(argument.split(")", 1)[0]) if argument.startswith('"') else literals(argument)
            if not names:
                inventory.errors.append("unparsed phone sheet trigger: " + path)
            for name in names:
                sites[name].add(path + "#showSheet")
    rows = re.findall(r'(\w+): "([^"]+)"', block(navigation, "const sheets = {", "} as const"))
    keys = {name for name, _ in rows}
    inventory.errors += compare(set(literals(block(PHONE + "contract.ts", "type PhoneSheet =", "\n"))), keys, "phone sheets")
    inventory.errors += compare(keys, sites.keys(), "phone sheet triggers")
    inventory.errors += compare({"search", "projectAdd", "projectNew", "projectReview", "run", "trace"}, keys - ids, "phone sheet overrides")
    for name, title in rows:
        owner = ";".join(sorted(sites[name])) + " → " + navigation + "#sheets → " + workspace + "#openLayer;" + workspace + "#PhoneSheet"
        inventory.add("mobile.sheet", name, "Phone sheet · " + title, title, owner, "journey", "Phone workspace and applicable selection", "mobile")


def mobile(inventory):
    phone_sheets(inventory, phone_destinations(inventory))
    paths = [
        ("conversation", "RunDetails", "selector", "Select agent or model", 'props.showSheet("agents", target())', 'props.showSheet("models", target())'),
        ("details/team", "Team", "team", "Team & processes", "selectedTeam(detail)", "<Work phone={props} team={data} sessionID={session().id}/>"),
        ("drafts", "Goals", "goal", "Goal details", 'props.go("goal", target())', '<Goals {...props}/>'),
        ("library", "Locations", "workspace", "Switch workspace", 'props.showSheet("spaces")', "desk.store.selectWorkspace(id)", "props.sheet ? choose(item.id)"),
        ("projects", "Projects", "project", "Project details", 'props.go("project", identity(group.detail))', '<Match when={props.id === "project"}><Overview'),
        ("details/usage", "Filters", "filters", "Usage filters", "<Filters data={data}/>", "commitUsageFilterDraft(draft())"),
        ("details/usage", "Breakdown", "distribution", "Usage distribution", "providerDistribution(data.monthly()?.data,", "distribution().segments"),
        ("details/usage", "Row", "details", "Usage row details", "<Metrics value={row} speed={row.speed}/>", "usageRowNavigation(row, group(),"),
        ("details/incidents", "Incidents", "incidents", "Model incidents", "remote.queries.incidentReport(remote.scope(), detail.online(), input())", "usageRead(query())"),
    ]
    for file, method, name, title, *edges in paths:
        path = PHONE + file + ".tsx"
        inventory.require(path, "function " + method + "(", *edges)
        inventory.add("mobile", name, "Phone · " + title, title, path + "#" + method, "journey",
                      "Phone workspace active and destination available", "mobile")
    controls = {p for p in source_files(WEB, "**/*.tsx")
                if re.search(r'\b(?:isPhone|phone|phoneLayout|mobileOpen|mobileSheet)\(', production(read(p)))}
    responsive = {"phone/details/access": ('phone().go("remote",',), "shell": ("navigation.watchesTeam()",),
                  "status-bar": ("setGoalSheet(true)",), "workspaces": ("setMobileSheet({ id: workspace.id",),
                  "projects": ("renderDetail(true",), "reading-room": ("updateSheet(side,",), "quick-dock": ("props.reader.phone()",),
                  "usage": ("when={usagePhone.phone()}", "distribution().segments", "usage-mobile-row__actions", "ModelIncidents phone={usagePhone.phone()}")}
    for name, edges in responsive.items():
        inventory.require(WEB + name + ".tsx", *edges)
    inventory.errors += compare(controls, {WEB + name + ".tsx" for name in responsive}, "mobile control owners")
    path = "apps/web/src/routes.ts"
    routes = {"/remote/" + view for view in literals(block(path, "const REMOTE_VIEWS = [", "]"))}
    inventory.errors += compare(routes | {"/remote"}, {x.trigger for k, x in inventory.features.items() if k.startswith("web.route.")}, "Remote routes")
    for name in literals(block(path, "const PUBLIC_ROUTE_PATTERNS = [", "]")):
        inventory.add("web.public", "home" if name == "/" else name, "Website · " + name, name,
                      path + "#PUBLIC_ROUTE_PATTERNS", "journey", "Public document route", "Web,mobile")
    inventory.require(path, 'REMOTE_INVITE_PATH = `${REMOTE_ROOT}/invite`')
    inventory.add("web.route", "invite", "Remote · Invitation", "/remote/invite", path + "#REMOTE_INVITE_PATH",
                  "journey", "Remote invitation available", "Web,mobile")
    path = "apps/web/src/service-worker.ts"
    for name in re.findall(r'scope.addEventListener\("([a-z]+)"', read(path)):
        inventory.add("web.pwa", name, "Web app · " + name, name, path + "#" + name, "journey",
                      "Registered service worker; browser support and permissions apply", "Web,mobile")


def extensions(inventory):
    for folder, prefix in [("chrome", "browser"), ("interaction-chrome", "interaction")]:
        path = "extensions/" + folder + "/service-worker.js"
        for name in set(re.findall(r'message\?\.type [!=]== "(\w+)"', production(read(path)))):
            inventory.add("chrome." + prefix, name, "Chrome · " + prefix + " · " + name, name, path + "#" + name,
                          "journey", "Extension available; browser and connection policy permit request", "Chrome")
    path = "extensions/chrome/service-worker.js"
    receiver = block(path, "async function receive(", "\n}")
    for name, handler in re.findall(r'if \(message.type === "(\w+)"\) await (\w+)\(message\)', receiver):
        inventory.require(path, "function " + handler + "(")
        inventory.add("chrome.browser_request", name, "Chrome browser request · " + name, name, path + "#" + handler,
                      "journey", "Paired extension; target and request permitted by browser policy", "Chrome")
    for name in re.findall(r'message.type === "(\w+)" && message.generation === generation', receiver):
        inventory.add("chrome.browser_request", name, "Chrome browser request · " + name, name, path + "#receive",
                      "journey", "Owned tab and current generation", "Chrome")
    worker = "extensions/interaction-chrome/service-worker.js"
    path = "extensions/interaction-chrome/controller.js"
    inventory.require(worker, "operations.has(frame.op)", "await controller[frame.op](input)")
    methods = set(re.findall(r'(?m)^    (?:async )?(\w+)(?:\(|: (?:async )?\()input\b', production(read(path))))
    for name in literals(block(worker, "const operations = new Set([", "])")):
        if name not in methods:
            inventory.errors.append("missing Chrome operation: " + name)
        owner = worker + "#operations → " + path + "#" + name
        scope = "Active extension channel; candidate or current grant required"
        if name == "flow":
            inventory.require("extensions/interaction-chrome/flow-download.js",
                              'const requiredDownloadMethods = ["download", "search", "cancel"]',
                              'return granted === true && requiredDownloadMethods.every((method) => typeof api.downloads?.[method] === "function")')
            inventory.require(worker, 'const advert = first.type !== "forget" && downloadsGranted',
                              'current.flowAvailable = advert',
                              'send(current, { ...first, version: handshakeVersion, ...(advert ? { flowVersion: 1 } : {}) })',
                              'const flowGranted = current.flowAvailable === true && frame.version === handshakeVersion && await hasDownloadsPermission(api)',
                              'current.flow = flowGranted',
                              'if ((frame.op === "flow" || frame.op === "observe" && frame.input.flowJobID !== undefined) && (!current.flow || !await hasDownloadsPermission(api))) throw new ChromeFault("unsupported")')
            inventory.require(path, 'async flow(input) {const current = requireLease(input)', 'admitFlow(lease, input.flow)',
                              'const result = await platform.flow(lease.target, input.flow, check, deadline) check() return settleFlow(lease, input.flow, result)')
            owner = worker + "#operations;" + worker + "#authenticated → " + worker + "#receive → " + path + "#flow"
            scope = "Flow-capable extension with negotiated support and a current job lease; not a general Interaction action"
        inventory.add("chrome.request", name, "Chrome interaction request · " + name, name, owner, "journey", scope, "Chrome")
    tool = BUILTIN + "interaction.rs"
    inventory.require(tool, 'include_str!("interaction.tool.json")', "boundary::execute(&self.authority,")
    inventory.require(path, 'overlays.has(overlay?.kind)', "scriptRun(input)", "platform.run(", "platform.perform(")
    options = {
        "overlay": set(literals(block(path, "const overlays = new Set([", "])"))) | set(re.findall(r'(\w+): \[', block(path, "const pointCounts = {", "}"))),
        "mode": set(literals(one(r'!\[([^\]]+)\]\.includes\(mode\)', read(path)))),
        "run": set(literals(one(r'!\[([^\]]+)\]\.includes\(input.mode\)', read(path)))),
        "chrome": set(re.findall(r'value.type === "(\w+)"', read(path))),
    }
    for kind, names in options.items():
        declared = {feature.trigger.split(".")[-1] for key, feature in inventory.features.items() if key.startswith("action.interaction." + kind + ".")}
        inventory.errors += compare(declared, names, "Chrome interaction " + kind)
    for action in set(re.findall(r'value.type === "(\w+)"', read(path))):
        inventory.add("chrome.action", action, "Chrome action · " + action, action, path + "#chromeAction", "tool",
                      "Live Chrome target, valid grant and matching revision", "Chrome")
    path = "extensions/meeting/view/app.js"
    page = "extensions/meeting/view/index.html"
    for element, action in re.findall(r'node\("([\w-]+)"\)\.addEventListener\("(\w+)"', read(path)):
        inventory.require(page, f'id="{element}"')
        trigger = element + " " + action
        inventory.add("meeting.control", element + "." + action, "Meeting capture · " + trigger, trigger,
                      page + "#" + element + " → " + path + "#" + element, "media", "Local capture page and applicable control state", "Chrome")
    for action in re.findall(r'(?:async )?function (\w+)\(', read(path)):
        if action in {"ask", "associateMeet", "submitChatNote", "control", "ownerRequest", "hostOffer"}:
            inventory.add("meeting.view", action, "Meeting capture page · " + action, action, path + "#" + action,
                          "media", "Active Meeting capture page and permitted action", "Chrome")


def meeting_surfaces(inventory):
    terminal = TUI + "meeting.rs"
    desktop = DESKTOP + "meeting.rs"
    web = "apps/web/src/remote/meeting.ts"
    runtime = RUNTIME + "meeting.rs"
    core = CORE + "meeting/participant.rs"
    schema = "apps/schema/src/meeting.rs"
    modes = set(literals(block(schema, "literal_enum_type!(Mode, {", "});")))
    clients = [(terminal, set(re.findall(r'\("([\w-]+)",', block(terminal, "const MODES:")))),
               (desktop, set(literals(block(desktop, "impl Mode {", "pub fn label(")))),
               (web, set(re.findall(r'value: "([\w-]+)"', block(web, "const participation = [", "] as const"))))]
    for file, names in clients:
        inventory.errors += compare(modes, names, "Meeting participation in " + file)
    inventory.require(runtime, "Mode::decode(", "Control::Mode(mode(value)?)", "CaptureSource::parse(")
    inventory.require(core, "Control::Mode(mode) => self.snapshot.mode = mode", "state.seen.contains(request)")
    for name in modes:
        inventory.add("meeting.mode", name, "Meeting participation · " + name, name, schema + "#Mode → " + runtime + "#mode",
                      "media", "Authorized active participant; speech requires a separate speaking capability", CLIENTS)
    sources = set(re.findall(r'"([\w-]+)" => Some\(Self::\w+\)', block(core, "impl CaptureSource {", "pub fn as_str(")))
    inventory.errors += compare(sources, set(literals(block(web, "type MeetingSource = ", "\n"))), "Web capture sources")
    inventory.errors += compare(sources, set(literals(block(desktop, "impl SourceKind {", "pub fn label("))), "Desktop capture sources")
    for source in sources:
        inventory.require(terminal, '"' + source + '"')
        inventory.add("meeting.source", source, "Meeting capture · " + source, source, core + "#CaptureSource",
                      "media", "Supported audio source and explicit authorized capture", CLIENTS)
    actions = dict(re.findall(r'\("([\w-]+)", (?:None|Some\(value\))\) => Control::(\w+)', block(runtime, "async fn control(", "\n}")))
    inventory.errors += compare(actions.keys(), set(literals(block(web, "type MeetingControlAction = ", "\n"))) | {"capture", "mode"},
                                "Web Meeting control actions")
    inventory.errors += compare(actions.keys(), set(literals(block(desktop, "impl Control {", "\n}"))), "Desktop Meeting control actions")
    for action, kind in actions.items():
        inventory.require(terminal, '"' + action + '"')
        inventory.require(core, "Control::" + kind)
        inventory.add("meeting.operation", action, "Meeting control · " + action, "meeting.control " + action,
                      runtime + "#control → " + core + "#Control::" + kind, "media", "Current meeting and compatible operation state", CLIENTS)
    presentation = TUI + "meeting/presentation.rs"
    items = block(presentation, "fn items(", "\n}")
    activate = block(terminal, "fn activate(", "\n}")
    for item in variants(terminal, "Item"):
        if not re.search(r'\b' + item + r'\b', items) or not re.search(r'Item::' + item + r'\b', activate):
            inventory.errors.append("missing terminal Meeting selection or dispatch: " + item)
        inventory.add("tui.meeting", item, "Terminal Meeting · " + item, item, presentation + "#items → " + terminal + "#activate",
                      "media", "Current Meeting state offers this choice", "TUI")
    path = CORE + "meeting/transcription.rs"
    inventory.require(RUNTIME + "production/meeting.rs", "create_live_provider(transcription, live_credentials.clone())")
    inventory.require(path, "is_live_provider(&config.provider)", "return create_provider(config)", "model_compatibility(config)",
                      "MODELS.iter().any(", "Ok(LIVE_MODELS.iter()", "LiveTranscriptionProvider {", "HuggingFaceProvider {")
    providers = {}
    for table, scope in (("MODELS", "Local transcription model installed"), ("LIVE_MODELS", "Live provider profile and compatible model available")):
        rows = block(path, "const " + table + ":")
        models = re.findall(r'id: "([^"]+)",\s*provider: (\w+),\s*language: "([^"]+)"', rows)
        if not models or len(models) != rows.count("ModelDefinition {"):
            raise ValueError("unparsed transcription models: " + table)
        for model, provider, language in models:
            name = one(r'const ' + provider + r': &str = "([\w-]+)"', read(path))
            providers[name] = (provider, scope)
            inventory.add("meeting.model." + name, model, "Transcription model · " + model, model, path + "#" + table,
                          "media", f"{scope}; catalog language {language}", "runtime")
    for name, (symbol, scope) in providers.items():
        inventory.add("meeting.transcription", name, "Transcription · " + name, name, path + "#" + symbol,
                      "media", scope, "runtime")


def relay(inventory):
    path = "infra/cloudflare/src/router.ts"
    inventory.require(path, "relaySockets.get(url.pathname)", "function adminRoute(", "return health(deps)")
    entries = set()
    scopes = [block(path, 'if (url.pathname === "/health")', 'const socket = relaySockets.get'),
              block(path, 'function adminRoute(', '\n}')]
    for body in scopes:
        starts = list(re.finditer(r'(?m)^ +(?:if \(url.pathname === "(/api/[^\n]+?)\) \{|const \w+ = /\^(.+?)\$/\.exec\(url.pathname\))', body))
        for i, match in enumerate(starts):
            segment = body[match.end():starts[i + 1].start() if i + 1 < len(starts) else len(body)]
            methods = set(re.findall(r'request\.method [!=]== "([A-Z]+)"', segment))
            if match[1]:
                names = literals('"' + match[1])
            else:
                name = match[2].replace(r"\/", "/").replace("([A-Za-z0-9_-]{1,64})", ":device")
                name = name.replace("(inv_[A-Za-z0-9_-]+)", ":invite").replace("([^/]+)", ":id")
                name = name.replace("enrollments/:device", "enrollments/:enrollment")
                choices = re.search(r'\(([a-z]+\|[a-z]+)\)', name)
                names = [name.replace(choices[0], sub) for sub in choices[1].split("|")] if choices else [name]
            if not names or not methods or any("(" in name for name in names):
                raise ValueError("unparsed relay endpoint")
            entries.update((method, name) for method in methods for name in names)
    entries.add(("GET", "/health"))
    for method, name in entries:
        key = method + "." + name
        trigger = method + " " + name
        inventory.add("relay", key, "Relay · " + trigger, trigger, path + "#" + name, "read" if method == "GET" else "mutation",
                      "Admin authority" if name.startswith("/api/admin/") else "Endpoint authentication and device ownership as required", "relay")
    v5 = "apps/shared/src/remote/binary.ts"
    sockets = dict(re.findall(r'(\w+): "([^"]+)"', block(v5, "const RemoteWebSocketPath = {", "}")))
    for ref, role, version in re.findall(r'\[([^,\n]+), \{ role: "(\w+)", protocol: (\d+) \}\]', read(path)):
        name = sockets[role] if ref.startswith("RemoteWebSocketPath.") else ref.strip('"')
        inventory.add("relay.socket", "v" + version + "." + role, "Relay · " + name, name, path + "#relaySockets", "stream",
                      "Authenticated " + role + " WebSocket on negotiated version", "relay")


LEGACY = {
    "transcript_retired_rows", "transcript_retired_display_bytes", "compaction_queue_micros", "tui_render_micros",
    "analytics_query_micros", "transcript_projection_micros", "transcript_session_bytes", "transcript_dirty_keys",
    "transcript_projection_lag_micros", "transcript_cold_window", "transcript_replacement_reclaimed_bytes",
}


def metric_labels() -> dict[str, str]:
    body = production(block(OPERATIONS, "labels!(Metric {", "});"))
    pairs = re.findall(r'(\w+)\s*=>\s*"([\w.]+)"', body)
    if not pairs or len(pairs) != body.count("=>") or len(dict(pairs)) != len({label for _, label in pairs}) or len(dict(pairs)) != len(pairs):
        raise ValueError("empty, duplicate or malformed operational labels")
    return dict(pairs)


def metric_units():
    body = production(block(OPERATIONS, "pub const fn unit(self)", "const fn incident_class"))
    arms = re.findall(r'((?:\s*\|?\s*Self::\w+)+)\s*=>\s*(?:"(\w+)"|\{\s*"(\w+)"\s*\})', body)
    units = [(symbol, unit or braced) for branch, unit, braced in arms for symbol in re.findall(r'Self::(\w+)', branch)]
    if not units or len(units) != len(dict(units)) or len(arms) != body.count("=>"):
        raise ValueError("unparsed or duplicate metric units: " + OPERATIONS)
    return dict(units)


def check_media_availability(sources):
    errors = ["missing media registration source: " + path for path in MEDIA_AVAILABILITY_PATHS if not sources.get(path)]
    if errors:
        return errors
    manifest = "apps/runtime/Cargo.toml"
    tools = RUNTIME + "production/tools.rs"
    runtime = RUNTIME + "production.rs"
    registry = CORE + "tools/registry/mod.rs"
    execute = BUILTIN + "execute.rs"
    features = tomllib.loads(sources[manifest]).get("features", {})
    enabled = set()
    pending = ["default"]
    while pending:
        feature = pending.pop()
        if feature not in enabled:
            enabled.add(feature)
            pending.extend(features.get(feature, ()))
    default = features.get("default", ())
    if not isinstance(default, (list, tuple)) or features.get("subscription-media") != []:
        errors.append("subscription-media must be declared as an empty runtime feature: " + manifest)
    elif "subscription-media" in enabled and "subscription-media" not in default:
        errors.append("subscription-media must not be enabled indirectly via default: " + manifest)
    follow = source_bindings(sources, errors)
    flag = '#[cfg(feature = "subscription-media")]'
    handles = declaration_body(sources[tools], "pub(super) struct Handles<'a> {", "\n}")
    if compact_expression(flag + 'pub attachments: Arc<ycoding_core::resources::attachment_store::Store>, '
                          + flag + 'pub models: Arc<ycoding_core::resources::model::Resolver>,') not in handles:
        errors.append("missing subscription media dependency gate: " + tools)
    follow(runtime, "Factory::compose_started", 'let (registry, registration) = tools::compose(self, services, prepared.disk.clone(), '
           'memory.clone(), &platform, tools::Handles {interaction: &self.globals.interaction, ' + flag + 'attachments: attachments.clone(), '
           + flag + 'models: prepared.models.clone(), skills: skills.clone(), mcp: &mcp})?;')
    follow(tools, "compose", 'let mut entries: Vec<(String, Arc<dyn Tool>)> = vec![' + flag +
           '("video_gen".into(), Arc::new(ycoding_core::tools::builtin::video_gen::VideoGen {',
           'downloads: factory.options.roots.os_home.join("Downloads")})), ' + flag +
           '("image_gen".into(), Arc::new(ycoding_core::tools::builtin::image_gen::ImageGen {',
           'attachments: handles.attachments})), ("interaction".into(), Arc::new(ycoding_core::tools::builtin::interaction::Interaction {',
           'let registration = registry.register(entries, registry::Options::direct()).map_err(|_| unavailable("built-in tool registration"))?; '
           'Ok((registry, registration))', final=True)
    for path in (tools, runtime, RUNTIME + "production/standalone.rs", CORE + "tools/context/consumers.rs", registry, execute):
        body = sources[path]
        if path == execute:
            body = re.sub(r'(?m)^\s*(?:if call.name.as_deref|&& call.tool.as_str)\(\) == Some\("video_gen"\)\s*$', '', body)
        names = re.findall(r'"(image_gen|video_gen|generate_image|generate_video)"|\b(ImageGen|VideoGen)\s*\{', body)
        offered = Counter(name or constructor for name, constructor in names)
        expected = Counter(MEDIA_TOOLS | {"ImageGen", "VideoGen"}) if path == tools else Counter()
        if offered != expected:
            errors.append("unexpected or duplicate subscription media registration: " + path)
    follow(registry, "Options::direct", '-> Self {Self {namespace: None, codemode: false}', final=True)
    follow(registry, "Registry::register", 'self.register_batch(vec![(tools, options)])', final=True)
    follow(registry, "Registry::register_batch", 'self.install(registrations.into_iter().map(|(tools, options)| {'
           'let direct = !options.codemode; (tools, options, direct)}).collect(), None, false)', final=True)
    follow(registry, "Registry::install", 'for (tools, options, direct) in registrations {',
           'planned.push((key, Entry {tool, name, namespace: options.namespace.clone(), codemode: options.codemode, direct}));',
           'for (key, entry) in planned {let entries = local.1.entry(key).or_default(); '
           'let index = entries.partition_point(|(token, _)| *token <= reservation.token); entries.insert(index, (reservation.token, entry));} Ok(reservation)', final=True)
    follow(registry, "Registry::select_entries", 'let mut direct = BTreeMap::new(); let mut codemode = BTreeMap::new(); '
           'for (name, entries) in &local.1 {let Some((_, entry)) = entries.last() else {continue;};',
           'if wholly_disabled(entry.tool.permission().unwrap_or(name), permissions) {continue;} '
           'if entry.namespace.is_none() && disabled_tools.contains(name) {continue;} '
           'if capabilities.is_some_and(|policy| !policy.allows_tool(&name.as_str().into())) {continue;}',
           'if entry.codemode || entry.direct {codemode.insert(name.clone(), entry.clone());} if entry.direct {direct.insert(name.clone(), entry.clone());}}',
           'let execute_allowed = !wholly_disabled("execute", permissions) && !capabilities.is_some_and(|policy| !policy.allows_tool(&"execute".into())); '
           '(direct, codemode, execute_allowed)', adjacent=True, final=True)
    follow(registry, "Registry::select", 'let (direct, mut codemode, execute_allowed) = self.select_entries(permissions); '
           'if !execute_allowed {codemode.clear();} (direct, codemode)', final=True)
    follow(registry, "Registry::available", 'let (direct, codemode) = self.select(permissions); direct.into_keys().chain(codemode.into_keys()).collect()', final=True)
    for method, exposure, external in (("materialize", "false", "false"), ("materialize_for_provider", "expose_code_tools", "false"),
                                       ("materialize_external", "false", "true")):
        follow(registry, "Registry::" + method, '-> Materialization {self.materialize_selected(permissions, ' + exposure + ', ' + external + ')', final=True)
    follow(registry, "Registry::materialize_selected", '-> Materialization {let (mut direct, mut codemode, execute_allowed) = self.select_entries(permissions); '
           'if external {direct.retain(|_, entry| entry.tool.external_support() == ExternalSupport::Session); '
           'codemode.retain(|_, entry| entry.tool.external_support() == ExternalSupport::Session);}',
           'if execute_allowed && !codemode.is_empty() {direct.insert("execute".into(), Entry {tool: Arc::new('
           'super::builtin::execute::Execute::new(codemode, self.collator.clone()).with_hooks(self.hooks.clone())'
           '.with_search_ranking(self.search_ranking.get().cloned())), name: "execute".into(), namespace: None, codemode: false, direct: true});} '
           'let mut definitions = direct.iter().filter(|(name, _)| name.as_str() != "execute").map(|(name, entry)| entry.tool.definition(name)).collect::<Vec<_>>(); '
           'if let Some(entry) = direct.get("execute") {definitions.push(entry.tool.definition("execute"));} '
           'Materialization {ranking: self.search_ranking.get().cloned(), definitions, direct, hooks: self.hooks.clone(), '
           'resources: self.resources.clone(), configuration: self.configuration.clone(), image_limits: self.image_limits}', final=True)
    follow(execute, "Execute::new", '-> Self {Self {registrations, collator, hooks: Arc::new(Hooks::default()), ranking: None}', final=True)
    follow(execute, "Execute::settle", 'let mut registrations = BTreeMap::<String, (String, Entry)>::new(); for (name, entry) in &self.registrations {',
           'let path = match entry.tool.code_path() {Some(path) => path.as_str().ok_or_else(|| Failure::message("Invalid Code Mode tool path"))?.to_owned(), '
           'None => entry.namespace.as_ref().map_or_else(|| entry.name.clone(), |namespace| format!("{namespace}.{}", entry.name))};',
           'crate::tools::registry::validate_namespace(&path).map_err(|_| Failure::message("Invalid Code Mode tool path"))?; '
           'if let Some((existing, _)) = registrations.get(&path) {return Err(Failure::message(format!("Code Mode path {path} is claimed by both {existing} and {name}")));}',
           'registrations.insert(path, (name.clone(), entry.clone()));} context.history.start_program(); let host = Arc::new(Host {registrations,', adjacent=True)
    follow(execute, "Host::catalog", 'self.registrations.keys().filter_map(|path| self.describe_tool(&path.as_str().into())).collect()', final=True)
    follow(execute, "Host::tool_paths", 'self.registrations.keys().map(|path| path.as_str().into()).collect()', final=True)
    follow(execute, "Host::has_tool", 'path.as_str().is_some_and(|path| self.registrations.contains_key(path))', final=True)
    follow(execute, "Host::describe_tool", 'let key = path.as_str()?; let (_, entry) = self.registrations.get(key)?; let definition = entry.tool.definition(key);')
    follow(execute, "Host::invoke", 'let (name, entry) = path.as_str().and_then(|path| self.registrations.get(path)).ok_or(ToolFailure::Internal)?;',
           'invoke_nested(name, entry, input.unwrap_or(JsonValue::Null), context).await;')
    record = VIDEO + "record.rs"
    if 'pubuseartifact::{Artifact,artifact,storage_root};pubuserecord::{recover,retire};' not in compact_expression(sources[VIDEO + "mod.rs"]):
        errors.append("default builds must reconcile saved video jobs: " + VIDEO + "mod.rs")
    follow(runtime, "Core::bootstrap", 'let tasks_fut = async {let tasks_started = Instant::now(); '
           'ycoding_core::tools::builtin::video_gen::recover(&sessions).await.map_err(|error| stage_failed("video job recovery", error))?;')
    follow(runtime, "Maintenance::spawn", '"Session history sweep failed")}} if ycoding_core::tools::builtin::video_gen::retire('
           '&sessions, &factory.options.roots.data).await.is_err() {tracing::warn!("Generated video retirement deferred");}')
    follow(record, "Job::interrupted", '-> Stage {if self.submitted && self.item.is_none() && !self.remote_done {Stage::Uncertain} else {Stage::Interrupted}', final=True)
    follow(record, "recover", '-> Result<usize, Error> {let mut count = 0; loop {let (processed, settled, observations) = sessions.client.submit(|tx| {'
           'let mut processed = 0; let mut settled = 0; let mut observations = Observation::default(); while processed < 16 {',
           'let Some(index) = resources::first_kv(tx, &"video-active:".into())? else {break;}; processed += 1; resources::remove_kv(tx, &index.key)?; '
           'let JsonValue::String(row) = index.value.value() else {continue;}; let Some(saved) = tx.get::<resources::KvTable>(&key(row))? else {continue;};',
           'let mut job = decode(saved.value.value())?; if row != &job_key(&job.owner, &job.id) || index.key.as_str() != Some(&format!("video-active:{}", job.id)) '
           '|| !job.stage.active() {continue;} let previous = job.clone(); job.stage = job.interrupted(); job.code = Some("restart".into());',
           'job.write(tx, Some(&previous), true, &mut observations)?; settled += 1;} Ok((processed, settled, observations))})?.await?; '
           'observations.record(); count += settled; if processed == 0 {return Ok(count);}}', adjacent=True, final=True)
    follow(record, "retire", 'let id = marker.key.as_str().and_then(|s| s.strip_prefix("video-retired:"))'
           '.filter(|id| {super::input::job_id(id).is_ok() && marker.value.value() == &JsonValue::String((*id).into())})'
           '.ok_or(Error::Rejected("invalid video retirement"))?;',
           'let root = super::artifact::root(data, id); exec::spawn_blocking(move || super::media::retire(&root))'
           '.await.map_err(|_| Error::Closed)?.map_err(Error::Rejected)?;',
           'sessions.client.submit_background(move |tx| resources::remove_kv(tx, &marker.key))?.await?; removed += 1;} Ok(removed)', adjacent=True, final=True)
    return errors


def check_media_sources(sources):
    errors = ["missing media source: " + path for path in MEDIA_PATHS if not sources.get(path)]
    if errors:
        return errors
    follow = source_bindings(sources, errors)
    image = IMAGE + "reporting.rs"
    video = VIDEO + "reporting.rs"
    acp = RESOURCES + "acp/images.rs"
    worker = VIDEO + "worker.rs"
    record = VIDEO + "record.rs"
    follow(IMAGE + "mod.rs", "ImageGen::settle", "let request = decode(&input)?;", "if request.operation == Operation::Save",
           "self.export(&context, path, data).await?;", "let mut report = reporting::Report::begin(&self.sessions, &context, provider).await?;",
           "let response = self.dispatch(&context, &request, provider, credentials, images, &mut report).await?;",
           "report.returned(response.usage);", "report.verified(&asset);",
           "report.finish(&result); result })", final=True)
    follow(IMAGE + "mod.rs", "ImageGen::dispatch", "Provider::GptImage => {", "report.dispatch(request.operation); generation.generate(&self.executor).await",
           "Provider::NanoBanana => {", "acp::generate(&self.antigravity, &self.policy, context, generation, report.on_dispatch(request.operation))")
    follow(acp, "generate", "connect_and_run(&source, &policy, &owned, request, on_dispatch)")
    follow(acp, "connect_and_run", "run_with_home(&mut connection.client, &cwd, &home, context, request, on_dispatch)")
    follow(acp, "run_with_home", "prompt(client, context, session, prepared, capture, on_dispatch).await")
    follow(acp, "prompt", ".on_receiving_result(", "on_dispatch(); let mut response = response.fuse();")
    follow(image, "Report::begin", 'Provider::GptImage => ("openai", "gpt-image-2", "chatgpt-images")',
           'Provider::NanoBanana => ("antigravity", "image-generator", "antigravity-acp-images")', "route_id: route_id.into()",
           ".begin_provider_request_attributed(&begin, context.attribution.clone())", "pending: Some(pending)", "failure: Metric::MediaFailureProvider")
    follow(image, "Report::dispatch", "self.on_dispatch(operation)();", final=True)
    images = [(provider, action) for provider in ("GptImage", "NanoBanana") for action in ("Generate", "Edit")]
    follow(image, "Report::on_dispatch", "let cohort = match (route, operation) {",
           *(f"(Provider::{provider}, Operation::{action}) => MediaCohort::{provider}{action}," for provider, action in images),
           "(_, Operation::Save) => return,}; dispatch.get_or_init(|| (cohort, Instant::now()));}", adjacent=True, final=True)
    follow(image, "Report::failed", 'matches!(code, "permission" | "invalid_input" | "unavailable") {self.pending = None; return;}',
           "self.failure = match code {", "Metric::MediaFailureAccess", "Metric::MediaFailureQuota", "Metric::MediaFailurePolicy",
           "Metric::MediaFailureVerification", "Metric::MediaFailureStorage", "Metric::MediaFailureTimeout", "Metric::MediaInterrupted", "Metric::MediaFailureProvider")
    follow(image, "Report::finish", "self.settle(match result { Ok(_) => Outcome::Completed, Err(Failure::Cancelled) => Outcome::Cancelled, Err(_) => Outcome::Failed });", final=True)
    follow(image, "Report::drop", "self.settle(Outcome::Cancelled);", final=True)
    follow(image, "Report::observations", "Outcome::Completed => (Metric::MediaCompleted, Status::Ok)",
           "Outcome::Cancelled => (Metric::MediaCancelled, Status::Cancelled)", "Outcome::Failed => (self.failure, Status::Failed)",
           "let mut observations = vec![(metric, 1, status)];", "if outcome == Outcome::Completed && let Some((width, height, bytes)) = self.original",
           "(Metric::MediaResults, 1, Status::Ok), (Metric::MediaWidthPixels, u64::from(width), Status::Ok), "
           "(Metric::MediaHeightPixels, u64::from(height), Status::Ok), (Metric::MediaBytes, bytes, Status::Ok)",
           "if let Some(usage) = &self.usage", "Provider::GptImage => usage.input_tokens, Provider::NanoBanana => usage.non_cached_input_tokens",
           "(Metric::MediaInputTokens, input), (Metric::MediaOutputTokens, usage.output_tokens), (Metric::MediaTotalTokens, usage.total_tokens)",
           "observations.push((metric, count as u64, Status::Ok));}}} observations", final=True)
    follow(image, "Report::settle", "let (Some(pending), Some(&(cohort, start))) = (self.pending.take(), self.dispatch.get()) else {return;};",
           "let observations = self.observations(outcome);", 'source: "prompt", agent: &"image_gen".into()', "attempts: 1,",
           "usage_reported: usage::reported(usage), timing: None, cost: None, tokens: &usage::tokens(usage)",
           "recorded_fields(&self.begin, &pending, &completion)?", "self.service.client.submit_owned(", "meter.recorded_timing(crate::telemetry::allowed(tx)?)",
           "projector::append(tx, &NewEvent {", 'type_: "session.provider.request.recorded.2".into()',
           "move |status| {if status.is_ok() {for (metric, value, status) in observations {cohort.record(metric, value, status);}}")

    follow(VIDEO + "mod.rs", "VideoGen::settle", '"status" => receipt(&job)', '"cancel" => self.stop(&context, job).await',
           '"save" if job.stage == Stage::Completed', "work.resume().await", 'self.authorize(&context, "flow").await?',
           "if prior.request != signature", "return receipt(&prior);", "job.attribute(&context);", "work.start(request).await })", final=True)
    follow(worker, "Work::start", 'if !matches!(request.route.as_str(), "auto" | "flow")', "self.preflight(false).await?;")
    follow(worker, "Work::preflight", ".prepare(&self.tool, &self.context, &mut self.job, resume).await?")
    follow(VIDEO + "flow.rs", "Lease::prepare", 'let Some(estimate) = credits(&response["estimate"])',
           'response["subscription"] != true || response["paid"] != false || credits(&response["remaining"]).is_none_or(|n| n < estimate)',
           "job.estimate = Some(estimate); super::reporting::observe_estimate(job);")
    follow(video, "observe_estimate", "if let (Some(cohort), Some(estimate)) = (job.cohort(), job.estimate) {"
           "cohort.record(Metric::MediaFlowIncludedEstimateCredits, estimate, Status::Ok);}", final=True)
    follow(worker, "Work::submit", 'self.job.submitted = true; self.record(Stage::Submitting).await?; let reply = self.step("submit",',
           'if reply["state"] != "submitted" {return Err("uncertain");}', "self.record(Stage::Generating).await", final=True)
    follow(worker, "Work::track", 'if self.job.item.is_some() && item != self.job.item {return Err("uncertain");}',
           'Some("complete") if item.is_some() => {self.job.item = item; self.job.credits = self.job.credits.or_else(|| flow::credits(&result["credits"]));',
           'self.job.remote_done = true; self.job.progress = None; return self.record(Stage::Downloading).await;')
    follow(worker, "Work::record", 'self.job.persist(&self.tool.sessions, stage).await.map_err(|_| "storage")', final=True)
    follow(record, "Job::write", "observations.transition(tx, previous, self, recovery)?;", "serde_json::to_string(self)", "resources::set_kv(tx, &row,")
    follow(record, "Job::persist", "let (committed, observations) = sessions.client.submit(move |tx| {",
           "previous.as_ref().map(|job| job.revision) != (next.revision > 0).then_some(next.revision)",
           "next.write(tx, previous.as_ref(), false, &mut observations)?; Ok((next, observations)) }).map_err(|_| unavailable())?.await.map_err(|_| unavailable())?; "
           "*self = committed; observations.record(); Ok(())", final=True)
    follow(record, "recover", "let (processed, settled, observations) = sessions.client.submit(|tx| {", "job.stage = job.interrupted();",
           "job.write(tx, Some(&previous), true, &mut observations)?;", "Ok((processed, settled, observations)) })?.await?; observations.record();")
    videos = [(model, provider, action) for model, provider in (("omni_flash_1_2", "Omni"), ("veo_3_1_lite", "Veo"))
              for action in ("generate", "animate", "reference", "edit", "extend") if provider == "Omni" or action not in ("edit", "extend")]
    follow(video, "Job::cohort", 'match (self.settings["model"].as_str()?, self.settings["operation"].as_str()?) {',
           *(f'("{model}", "{action}") => Some(MediaCohort::{provider}{action.title()}),' for model, provider, action in videos),
           "_ => None,}", adjacent=True, final=True)
    follow(video, "Observation::transition", "if !next.submitted {return Ok(());}", "let Some(previous) = previous.filter(|job| job.submitted)",
           "let Some(cohort) = next.cohort()", "if recovery && tx.get::<SessionTable>", ".is_none_or(|session| session.time_removed.is_some()) {return Ok(());}",
           "let complete = next.stage == Stage::Downloading && next.remote_done && next.item.is_some() && (previous.item.is_none() || previous.item == next.item);",
           "if !next.reporting.settled && !previous.remote_done && (complete || !next.stage.active()) {let (outcome, metric, status) = settlement(next); "
           "if append(tx, next, outcome, recovery)? {self.0.push((cohort, metric, 1, status));} next.reporting.settled = true;",
           "if complete && previous.credits.is_none() && let Some(credits) = next.credits {self.0.push((cohort, Metric::MediaFlowItemConfirmedCredits, credits, Status::Ok));}",
           'if next.stage == Stage::Completed && previous.media.is_none() && next.remote_done && let Some(media) = &next.media && media["original"].is_object()',
           'self.0.push((cohort, Metric::MediaResults, 1, Status::Ok));', '("width", Metric::MediaWidthPixels), ("height", Metric::MediaHeightPixels), '
           '("durationMs", Metric::MediaDurationMs), ("bytes", Metric::MediaBytes)', 'self.0.push((cohort, metric, value, Status::Ok));}}} Ok(())', final=True)
    follow(video, "settlement", "Stage::Downloading | Stage::Completed => {(Outcome::Completed, Metric::MediaCompleted, Status::Ok)}",
           "Stage::Cancelled => (Outcome::Cancelled, Metric::MediaCancelled, Status::Cancelled)",
           "Stage::Uncertain => (Outcome::Failed, Metric::MediaUncertain, Status::Failed)",
           "Stage::Interrupted => (Outcome::Failed, Metric::MediaInterrupted, Status::Failed)", "match job.code.as_deref()",
           "Metric::MediaFailureAccess", "Metric::MediaFailureQuota", "Metric::MediaFailurePolicy", "Metric::MediaFailureStorage", "Metric::MediaFailureProvider")
    follow(video, "append", 'format!("{}:{}", job.owner, job.id)', 'Id::new(format!("prq_video_{digest}"))',
           'if tx.get::<RequestTable>(&identity)?.is_some() || tx.get::<UsageAnalyticsRequestTable>(&identity)?.is_some() {return Ok(false);}',
           'route_id: "flow".into()', "let timing = if !recovery && crate::telemetry::allowed(tx)?", 'source: "prompt", agent: &"video_gen".into()',
           'attempts: 1, cache_read_reported: None, cache_write_reported: None, usage_reported: false, timing, cost: None, tokens: &usage::tokens(None)',
           'projector::append(tx, &NewEvent {', 'type_: "session.provider.request.recorded.2".into()', 'created: time })?; Ok(true)', final=True)
    follow(video, "Observation::record", "for (cohort, metric, value, outcome) in self.0 {cohort.record(metric, value, outcome);}", final=True)

    cohorts = [provider + action for provider, action in images] + [provider + action.title() for _, provider, action in videos]
    labels = [snake(provider + action) for provider, action in images] + [f"flow_{model}_{action}" for model, _, action in videos]
    if declaration_body(sources[OPERATIONS], "pub enum MediaCohort {", "\n}") != cohorts[0] + "=1," + ",".join(cohorts[1:]) + ",":
        errors.append("unexpected media cohort ordinal: " + OPERATIONS)
    follow(OPERATIONS, "MediaCohort::label", json.dumps(labels) + ".get(usize::from(workload.checked_sub(1)?)).copied()", final=True)
    follow(OPERATIONS, "MediaCohort::record", "record_workload(metric, value, outcome, self as u16, 0);", final=True)
    if "CASE WHEN starts_with(metric, 'media_') THEN workload" not in declaration_body(sources[HISTORY], 'const SUMMARIES: &str = "', '";', compact=False):
        errors.append("media history does not separate cohorts: " + HISTORY)
    follow(HISTORY, "group", '(metric, workload, None) if metric.as_str().starts_with("media_") => {super::MediaCohort::label(workload)}')
    follow(HISTORY, "History::report", "let Group {rpc, cohort} = group(metric, workload, settlement)?; Ok(MetricSummary {metric, rpc, cohort,")
    return errors


def check_ranking_cohorts(sources, follow, errors):
    intents = ("Explicit", "Identifier", "Path", "Error", "Natural", "CrossLanguage", "FollowUp", "Relationship")
    routes = ("Exact", "Lexical", "Hybrid")
    outcomes = (("Shadow", "Ok"), ("Selected", "Ok"), ("PolicyOff", "Ok"), ("Cancelled", "Cancelled"),
                ("Timeout", "Timeout"), ("Invalid", "Failed"), ("Limit", "Ok"), ("NoCompetition", "Ok"), ("Insufficient", "Ok"), ("Nested", "Ok"))
    route_labels = [f"route_{snake(intent)}_{route.lower()}" for intent in intents for route in routes]
    local_labels = ["local_rerank_" + snake(name) for name, _ in outcomes]
    route_arms = ''.join(f'Intent::{intent} => {100 + 3 * index},' for index, intent in enumerate(intents))
    offsets = ''.join(f'router::Route::{route} => {index},' for index, route in enumerate(routes))
    follow(RETRIEVAL, "routing_workload", 'let base = match intent {' + route_arms + '}; base + match route {' + offsets + '}', final=True)
    follow(RETRIEVAL, "routing", 'let workload = routing_workload(plan.intent, plan.route); '
           'operations::record_workload(Metric::RecallWork, 1, Outcome::Ok, workload, 0);', final=True)
    arms = []
    for index, (name, status) in enumerate(outcomes, 41):
        variant = f"Fallback(Fallback::{name})" if 45 <= index <= 49 else name
        arms.append(f'Self::{variant} => ({index}, Outcome::{status}),')
    follow(RETRIEVAL, "LocalRerank::sample", 'match self {' + ''.join(arms) + '}', final=True)
    follow(RETRIEVAL, "local_rerank", 'let (workload, outcome) = status.sample(); let micros = started.elapsed().as_micros().try_into().unwrap_or(u64::MAX); '
           'operations::record_workload(Metric::RecallRankMicros, micros, outcome, workload, 0); '
           'operations::record_workload(Metric::RecallRankedCandidates, candidates as u64, outcome, workload, 0);', final=True)
    follow(RETRIEVAL, "ranked", 'let base = match route {Route::MemoryRanked => 10, Route::MemoryAuto => 20, Route::Skills => 30}; '
           'let workload = base + match result.signals.semantic {Semantic::NotNeeded => 1, Semantic::Unavailable => 2, Semantic::Used => 3}; '
           'let record = |metric, value| operations::record_workload(metric, value, Outcome::Ok, workload, 0);',
           'record(Metric::RecallRankMicros, started.elapsed().as_micros().min(u128::from(u64::MAX)) as u64); '
           'record(Metric::RecallRankedCandidates, result.candidates.len() as u64);', adjacent=True)
    work = declaration_body(sources[RECALL_WORK], 'workloads!(\n    Work,', '\n);')
    codes = re.findall(r'(\w+)=(\d+)=>"([a-z_]+)"', work)
    if not codes or len(codes) != work.count('=>') or any(100 <= int(code) <= 123 or label in route_labels for _, code, label in codes):
        errors.append("ambiguous Recall route or work cohort: " + RECALL_WORK)
    follow(RECALL_WORK, "workload_label", 'Metric::RecallWork => Work::label(workload)')
    follow(RECALL_WORK, "Work::record", 'if n > 0 {record_workload(Metric::RecallWork, n, Outcome::Ok, self as u16, 0);}', final=True)
    route_codes = ''.join(f'{code} => Some("{label}"),' for code, label in enumerate(route_labels, 100))
    local_codes = ''.join(f'{code} => Some("{label}"),' for code, label in enumerate(local_labels, 41))
    follow(RANKING, "workload_label", 'match metric {Metric::RecallWork => match workload {' + route_codes + '_ => None},',
           'Metric::RecallRankMicros | Metric::RecallRankedCandidates if workload >= 41 => {match workload {' + local_codes + '_ => None}}', adjacent=True)
    sql = declaration_body(sources[HISTORY], 'const SUMMARIES: &str = "', '";', compact=False)
    if "WHEN (starts_with(metric, 'recall_') AND metric != 'recall_micros') OR metric = 'harness_evaluation'" not in sql:
        errors.append("Recall operational history loses routing cohorts: " + HISTORY)
    follow(HISTORY, "group", '_ => super::recall::workload_label(metric, workload).or_else(|| super::ranking::workload_label(metric, workload))}})', final=True)


def check_controlled_search(sources, follow, errors):
    control = RESOURCES + "recall/mod.rs"
    memory = RESOURCES + "memory/mod.rs"
    search = RESOURCES + "memory/search.rs"
    hybrid = RESOURCES + "recall/hybrid.rs"
    skill = CORE + "session/skill.rs"
    if declaration_body(sources[control], "pub(crate) const SEARCH_LIMIT: Duration = ", ";") != "Duration::from_secs(60)":
        errors.append("unbounded search deadline: " + control)
    follow(control, "SearchControl::new", '-> Self {Self {deadline, cancelled}', final=True)
    follow(control, "SearchControl::active", '-> bool {Instant::now() < self.deadline && !(self.cancelled)()', final=True)
    follow(control, "SearchControl::cancelled", '-> bool {(self.cancelled)()', final=True)
    follow(control, "SearchControl::default", '-> Self {Self::new(Instant::now() + SEARCH_LIMIT, &|| false)', final=True)
    follow(control, "search_blocking", '-> Option<T> {if Instant::now() >= deadline {return None;}',
           'struct Pending(Arc<AtomicBool>); impl Drop for Pending {fn drop(&mut self) {self.0.store(true, Ordering::Release);}}',
           'let pending = Pending(Arc::default()); let cancelled = pending.0.clone();',
           'let job = crate::exec::try_spawn_blocking(move || {let stopped = || cancelled.load(Ordering::Acquire); '
           'let control = SearchControl::new(deadline, &stopped); if !control.active() {return None;}',
           'let result = work(control); control.active().then_some(result)}).ok()?;',
           'let result = crate::exec::timeout_at(deadline, job).await.ok()?.ok()??; (Instant::now() < deadline).then_some(result)',
           adjacent=True, final=True)
    follow(BUILTIN + "memory.rs", "Memory::settle", '"search" => {if context.cancellation.is_cancelled() {return Err(Failure::Cancelled);}',
           'let deadline = std::time::Instant::now() + SEARCH_LIMIT; let cancellation = context.cancellation.clone(); '
           'let search = search_blocking(deadline, move |pending| {let stopped = || pending.cancelled() || cancellation.is_cancelled(); '
           'service.search_until(&status, memory::Search {query: &query, limit, type_: type_.as_deref(), tag: tag.as_deref()}, '
           'SearchControl::new(deadline, &stopped)).map(search_output)}); '
           'let result = futures_util::select_biased! {() = context.cancellation.cancelled().fuse() => return Err(Failure::Cancelled), '
           'result = search.fuse() => result}; if !active(&context).await {return Err(Failure::Cancelled);} result.unwrap_or(Err(memory::Error::Unavailable))}')
    follow(memory, "Service::search_until", 'if !control.active() {return Err(Error::Unavailable);}',
           'let pieces = [options.query.to_owned()]; self.search_pieces(state, options, &pieces, None, control)', final=True)
    follow(memory, "Service::prompt_candidates_until", 'if !control.active() {return Err(Error::Unavailable);} let pieces = evidence::pieces(prompt);',
           'self.search_pieces(state, Search {query: first, limit: Some(limit), type_: None, tag: None}, &pieces, Some(delivered), control)', final=True)
    follow(memory, "Service::search_pieces", 'self.require_current(state)?;',
           'self.projected_until(state, control, |generation, _, current| {Ok(SearchResult {hits: search::rank(self, state, generation, '
           '&search::Query {text: options.query, pieces, limit, type_: options.type_, tag: options.tag, automatic: delivered.is_some(), '
           'delivered: delivered.unwrap_or_default()}, current)?, warnings: generation.warnings.clone()})})', final=True)
    follow(RESOURCES + "memory/recall.rs", "Service::projected_until", 'let (shared, source) = self.binding(state)?; '
           'let cancelled = || !source.active.load(Ordering::Acquire) || control.cancelled(); let current = SearchControl::new(control.deadline, &cancelled);',
           'shared.prepare(&source, current)?;', 'let result = read(&generation, &mut work, current); source.check_active()?; '
           'if !control.active() {return Err(Error::Unavailable);} source.check()?;',
           'if cache.observed != shared.revision() || !cache.generation.as_ref().is_some_and(|current| Arc::ptr_eq(current, &generation)) {continue;} '
           'source.check_active()?; if !control.active() {return Err(Error::Unavailable);}', 'return result;} Err(Error::StaleContent)', final=True)
    follow(search, "rank", 'let allowed = |id: &str| {generation.records.get(id).is_some_and(|record| {let summary = &record.concept.summary; '
           '!warned.contains(id) && summary.meta.status.current() && !summary.meta.stale(now) && summary.meta.superseded_by.is_none() '
           '&& !delivered.contains(summary.digest.as_str())})};',
           'for piece in query.pieces {if !control.active() {return Err(Error::Unavailable);} let started = Instant::now(); '
           'let settings = RecallQuery {text: piece.trim().to_owned(), limit: if query.automatic {query.limit.saturating_mul(4).clamp(50, 1000)} '
           'else {query.limit}, ..request.clone()};',
           'let (result, excluded, plan) = if query.automatic {retriever.search_filtered(&settings, &Calibration {pool: settings.limit, '
           '..Default::default()}, Some(&allowed), control)} else {retriever.search_filtered(&settings, &Calibration {bm25_floor: 0.0, '
           '..Default::default()}, None, control)}.ok_or(Error::Unavailable)?;',
           'let route = if query.automatic {crate::observability::retrieval::Route::MemoryAuto} else {crate::observability::retrieval::Route::MemoryRanked}; '
           'crate::observability::retrieval::ranked(started, route, &result); crate::observability::retrieval::routing(plan);', adjacent=True)
    follow(skill, "ranked_implicit_async", 'let deadline = std::time::Instant::now() + SEARCH_LIMIT; search_blocking(deadline, move |control| {',
           'ranked_implicit(&refs, &query, semantic, control)}).await.unwrap_or_default()', final=True)
    follow(skill, "ranked_implicit", 'let sync = retriever.sync_until(&manifest, |entry| by_id.get(entry.id.as_str()).map(|d| (*d).clone()), '
           'control.deadline, Some(control)); crate::observability::retrieval::sync(started, true, sync.is_ok()); '
           'if sync.is_err() || !control.active() {return Vec::new();}',
           'let Some((ranked, _, plan)) = retriever.search_filtered(&Query {text: query.to_owned(), kinds: vec![Kind::Skill], implicit: true, '
           'limit: documents.len(), ..Query::default()}, &Calibration::default(), None, control) else {return Vec::new();}; '
           'crate::observability::retrieval::ranked(started, crate::observability::retrieval::Route::Skills, &ranked); '
           'crate::observability::retrieval::routing(plan);', 'let selected = ranked.candidates.into_iter().take_while(|_| control.active())',
           'if control.active() {selected} else {Vec::new()}', final=True)
    follow(hybrid, "Retriever::search_profile", 'self.search_calibrated(query, profile, &self.calibration)', final=True)
    follow(hybrid, "Retriever::search_calibrated", 'if let Some((result, _, plan)) = self.retrieve(query, calibration, None, profile, SearchControl::default()) '
           '{return (result, plan);}', '.plan(query, *calibration, profile); (Retrieval {candidates: Vec::new(), signals: Signals {query_terms: 0, '
           'matched_terms: 0, top_bm25: 0.0, second_bm25: 0.0, top_cosine: None, semantic: Used::Unavailable, query_embedding_micros: None, '
           'semantic_coverage: None}}, plan)', final=True)
    follow(hybrid, "Retriever::search_filtered", 'self.retrieve(query, calibration, permitted, Profile::Routed, control)', final=True)
    follow(hybrid, "Retriever::retrieve", '-> Option<(Retrieval, Vec<Candidate>, Plan)> {if !control.active() {return None;}',
           'let mut lexical = self.engine.search_filtered(&query.text, &filter, calibration.pool.max(limit), permitted, control); '
           'if !control.active() {return None;}', 'let plan = Lexical {', '.plan(query, calibration, profile); let sufficient = plan.route != Route::Hybrid;',
           'if !sufficient && let Some(semantic) = &self.semantic && semantic.status() == Status::Ready',
           'let vector = semantic.query_controlled(&query.text, control);', 'let candidates = meta.iter().take_while(|_| control.active())'
           '.filter(|(_, m)| {filter.permits(m) && permitted.is_none_or(|allowed| allowed(&m.id))})',
           'semantic.score_passages_until(&vector, candidates, control)})?; if !control.active() {return None;}',
           'let mut candidates = self.select(candidates, query, control)?; candidates.truncate(limit);',
           'control.active().then_some((Retrieval {candidates: out, signals: Signals {query_terms: lexical.terms.len(), matched_terms: matched, '
           'top_bm25: top, second_bm25: second, top_cosine, semantic: state, query_embedding_micros, semantic_coverage}}, excluded, plan))', final=True)


def check_ranking_sources(sources):
    errors = ["missing ranking source: " + path for path in RANKING_PATHS if not sources.get(path)]
    if errors:
        return errors
    follow = source_bindings(sources, errors)
    router = RESOURCES + "recall/router.rs"
    recall = CORE + "session/recall.rs"
    engine, workflow, feedback = (RESOURCES + "decision/" + name + ".rs" for name in ("engine", "workflows", "feedback"))
    check_ranking_cohorts(sources, follow, errors)
    check_controlled_search(sources, follow, errors)
    follow(router, "Lexical::plan", 'let intent = Intent::classify(&query.text);', 'let route = if profile == Profile::Scaled || !gated || scaled != Route::Hybrid',
           'Plan {intent, route, scaled, thresholds}', final=True)
    for path, declaration, expected in ((router, "pub const SHORTLIST: usize", "24"), (router, "pub const LOCAL_LIMIT: Duration", "Duration::from_millis(5)"),
                                        (recall, "const MAX_CANDIDATES: usize", "router::SHORTLIST")):
        if declaration_body(sources[path], declaration + " = ", ";") != expected:
            errors.append(f"unbounded local reranking: {path}#{declaration}")
    follow(router, "rerank", '-> Result<Vec<usize>, Fallback> {if Instant::now() >= deadline {return Err(Fallback::Timeout);} '
           'if choices.len() > SHORTLIST {return Err(Fallback::Limit);} if choices.iter().any(|c| !c.valid()) {return Err(Fallback::Invalid);}',
           'let mut places = max_items; let mut remaining = token_budget;', 'for c in choices.iter().filter(|c| c.protected())',
           '.filter(|(_, c)| !c.protected() && c.tokens <= remaining)', 'if places == 0 || slots.len() < 2 {return Err(Fallback::NoCompetition);}',
           'if Instant::now() >= deadline {return Err(Fallback::Timeout);} if order.iter().copied().eq(0..choices.len()) {return Err(Fallback::Insufficient);} Ok(order)', final=True)
    follow(RUNTIME + "production.rs", "Factory::compose_started", 'let recall_ranking = ycoding_core::resources::decision::engine::DecisionEngine::new(decisions.clone());',
           '.with_recall(ycoding_core::session::recall::Context {memory: memory.clone(), permissions: services.permissions.clone(), ranking: Some(recall_ranking)})')
    follow(recall, "gather", 'memory.prompt_candidates_until(state, query, MAX_CANDIDATES, delivered, control)?;',
           'for hit in &result.hits {if !control.active() {return Err(memory::Error::Unavailable);}',
           'let local = (rank && (2..=MAX_CANDIDATES).contains(&groups.len())', 'let terms = router::Terms::new(query);',
           'shortlist.iter().zip(&groups)', 'terms.evidence(candidate,', 'Ok(Gathered {groups, items, empty, local})', final=True)
    follow(recall, "PendingRanking::drop", 'self.0.cancel();', final=True)
    follow(workflow, "within_ranking_limit", 'outcome = assessment.as_mut() => Some(outcome), _ = crate::exec::sleep(RANKING_LIMIT).fuse() => {'
           'cancellation.cancel(); futures_util::select_biased! {_ = assessment => None, _ = crate::exec::sleep(RANKING_GRACE).fuse() => None}}}', final=True)
    follow(recall, "Context::rank", 'if !(2..=MAX_CANDIDATES).contains(&groups.len()) || items.iter().filter(|(_, item)| item.rejection.is_none())'
           '.all(|(_, item)| item.method == recall::Method::Exact) || (groups.len() <= 5 && message_tokens(&replay::message(false, groups)) <= budget) '
           '{return None;} let pending = PendingRanking::default(); let cancellation = &pending.0;',
           'if let Some(choices) = &gathered.local {return engine.assess_local_recall(session, workflows::LocalRecall {'
           'scope, space: self.memory.semantic().map(|model| model.space_id()), identity: searched, intent: Intent::classify(&query), '
           'choices, token_budget: budget, max_items: groups.len().min(5)}, cancellation);}',
           'let proposal = within_ranking_limit(cancellation, assess_recall_candidates(engine, session, request, cancellation)).await?.proposal?;',
           '(proposal.ranked.len() == groups.len() && indices.into_iter().eq(0..groups.len())).then_some(proposal)', final=True)
    follow(recall, "Context::select", 'let deadline = std::time::Instant::now() + SEARCH_LIMIT;',
           'let Some(Ok(revision)) = search_blocking(deadline, move |control| {memory.revision_until(&approved, control)}).await else '
           '{return Appended::skipped(Opportunity::Failed);};',
           'let ranking_scope = self.ranking.as_ref().filter(|_| {!query_expanded && prompt.is_some() && agent.as_str() != Some(super::analysis::AGENT)})'
           '.and_then(|_| feedback_scope(&state, agent)); let rank = ranking_scope.is_some();',
           'let gathered = search_blocking(deadline, move |control| {gather(&memory, &approved, &query, &delivered, rank, control)}).await; '
           'operations::record(Metric::RecallMicros, started.elapsed().as_micros().try_into().unwrap_or(u64::MAX), '
           'if matches!(&gathered, Some(Ok(_))) {Outcome::Ok} else {Outcome::Failed}); '
           'let Some(Ok(gathered)) = gathered else {return Appended::skipped(Opportunity::Failed);}; '
           'if !allowed() {return Appended::skipped(Opportunity::Ineligible);}',
           'let proposal = if let Some(scope) = &ranking_scope {let Ok(proposal) = crate::exec::timeout_at(deadline, '
           'self.rank(session, task, &searched, remaining, &gathered, scope)).await else {return Appended::skipped(Opportunity::Failed);}; proposal} else {None};',
           'let alternative = fit(&items, &ranked, remaining);', 'if proposal.applied {order = ranked; fitted = alternative;} Some(contest)',
           'let current = search_blocking(deadline, move |control| {let current = memory_recheck.status(Scope::Repository)?; '
           'if current != state {return Err(memory::Error::NotFound);}', 'for (id, digest, selected) in recheck {if !control.active() '
           '{return Err(memory::Error::Unavailable);} if !memory_recheck.read_at(&current, &id).is_ok_and(|read| {read.digest == digest '
           '&& replay::current_memory(&id, &read.content, &memory_recheck)}) {if selected {return Err(memory::Error::StaleContent);} comparable = false;}',
           'let (comparable, shown) = match current {Some(Ok(validated)) if allowed() => validated',
           '&& !engine.applies(session, &comparison.cohort) {if !comparable {return Appended::skipped(Opportunity::Failed);}',
           'order = (0..items.len()).collect(); fitted = fit(&items, &order, remaining); contest = None;',
           'let (selection, items) = finish_fit(items, candidates, remaining, &order, fitted);',
           'let message = replay::message(false, &selection); let context_tokens = message_tokens(&message); '
           'if std::time::Instant::now() >= deadline {return Appended::skipped(Opportunity::Failed);} request.messages.push(message); '
           'if comparable && let (Some(engine), Some(contest), Some(prompt)) = (&self.ranking, contest, prompt)',
           'engine.recalled(contest, RecallDelivery {prompt, scope: &scope, shown});')
    follow(engine, "DecisionEngine::assess_local_recall", 'super::workflows::assess_local_recall(&self.feedback, session, input, cancellation)', final=True)
    follow(engine, "DecisionEngine::applies", 'session.as_lossless().as_str().is_some_and(|id| self.feedback.applies(id, cohort))', final=True)
    follow(feedback, "Feedback::local_recall_cohort", r'let binding = digest(&locked(&self.book).salt, &format!("{scope}\n{}", space.unwrap_or("lexical")));',
           'Cohort { workflow: super::workflows::RECALL.to_owned(), version: format!("{LOCAL_REVISION}:{}:{}", Profile::Routed.revision(), intent.as_str()), '
           'model: format!("local/{binding}")}', final=True)
    follow(feedback, "Feedback::applies", 'book.expire((self.clock)()); self.use_order(&book, cohort, session)', final=True)
    follow(feedback, "Feedback::use_order", '!watched(&cohort.workflow) && book.policy(cohort) == Policy::On '
           '&& self.draw.as_ref().map_or_else(|| book.arm(cohort, &digest(&book.salt, session)), |draw| draw(session))', final=True)
    follow(workflow, "assess_local_recall", 'let started = std::time::Instant::now(); let record = |status| local_rerank(started, input.choices.len(), status); '
           'let skip = |status| {record(status); None};',
           'let cohort = feedback.local_recall_cohort(input.scope, input.space, input.intent); if cancellation.is_cancelled() {return skip(LocalRerank::Cancelled);} '
           'if feedback.off(&cohort) {return skip(LocalRerank::PolicyOff);} if super::engine::in_decision_call() {return skip(LocalRerank::Nested);}',
           'let deadline = started + router::LOCAL_LIMIT.min(RANKING_LIMIT); let order = router::rerank(input.intent, input.choices, input.token_budget, input.max_items, deadline);',
           'feedback.record(Decision {', 'tokens: Some(0), tokens_complete: true}); feedback.save_later();',
           'let order = match order {Ok(order) => order, Err(reason) => return skip(LocalRerank::Fallback(reason))}; '
           'let applied = feedback.applies(owner, &cohort); if cancellation.is_cancelled() {return skip(LocalRerank::Cancelled);} '
           'if std::time::Instant::now() >= deadline {return skip(LocalRerank::Fallback(router::Fallback::Timeout));} if feedback.off(&cohort) {return skip(LocalRerank::PolicyOff);}',
           'let proposal = Proposal {identity, cohort, applied, ranked: order.into_iter().map(|index| index.to_string()).collect()}; '
           'record(if applied {LocalRerank::Selected} else {LocalRerank::Shadow}); Some(proposal)', final=True)
    return errors


def metric_owners(inventory, labels):
    owners = defaultdict(set)
    inventory.errors += check_media_availability({path: production(read(path)) for path in MEDIA_AVAILABILITY_PATHS})
    inventory.errors += check_media_sources({path: production(read(path)) for path in MEDIA_PATHS})
    inventory.errors += check_ranking_sources({path: production(read(path)) for path in RANKING_PATHS})
    indirect = {
        (RUNTIME + "wire_trace.rs", "start"): ("measure", ("RpcReadMicros", "RpcWriteMicros")),
        (RUNTIME + "liveness.rs", "start_with_dispatch"): ("start", ("CoreReactorHeartbeatAgeMicros", "ReadReactorHeartbeatAgeMicros", "RuntimeStall")),
        (CORE + "session/runner/mod.rs", "reroute"): ("settle_model_fallback", ("QuotaModelFallback", "ModelFallback")),
    }
    for file in source_files("apps", "*/src/**/*.rs"):
        text = read(file)
        if "Metric::" not in text and "TranscriptColdReason::" not in text:
            continue
        body = production(text)
        if file not in (HISTORY, OPERATIONS) and "TranscriptColdReason::" in body:
            inventory.errors.append("legacy-only cold-window recorder referenced in " + file)
        functions = list(re.finditer(r'\bfn (\w+)\b', body))
        counts = Counter(function[1] for function in functions)
        for match in re.finditer(r'\bMetric::(\w+)', body):
            variant = match[1]
            if variant not in labels:
                continue
            function = next((f for f in reversed(functions) if f.start() < match.start()), None)
            if function is None or function[1] == "workload_label":
                continue
            name = function[1]
            if file == HISTORY and name != "sizes":
                continue
            if file == OPERATIONS and name != "run":
                continue
            before = "".join(body[match.start() - 160:match.start()].split())
            if file == IMAGE + "reporting.rs" and name in {"begin", "returned", "verified", "failed", "observations"} and variant.startswith("Media"):
                name = "Report::settle"
            elif file == VIDEO + "reporting.rs" and name in {"transition", "settlement"} and variant.startswith("Media"):
                name = "Observation::record"
            elif (file, name) in indirect and variant in indirect[file, name][1]:
                name = indirect[file, name][0]
            elif re.search(r'\b(?:record(?:_keyed|_workload)?|observe)\((?:\w+::)*$', before):
                pass
            elif file == HISTORY and name == "sizes" and variant.startswith("Analytics"):
                name = "sizes"
            elif file == OPERATIONS and name == "run" and before.endswith("metric:"):
                pass
            else:
                inventory.errors.append(f"unrecognized operational path: {file}#{name} uses {variant}")
                continue
            if counts[name] > 1:
                owner = method_owner(body, function.start())
                if owner == "self" or function[1] != name:
                    inventory.errors.append(f"ambiguous operational emitter: {file}#{name} uses {variant}")
                    continue
                name = owner + "::" + name
            owners[labels[variant]].add(file + "#" + name)
    return owners


def metric_feature(label):
    groups = [
        ("rpc_", "runtime.trace"), ("remote_reconnect", "transport.reconnect"),
        ("remote_reconciliation", "transport.remote_feed"), ("remote_", "transport.remote"),
        ("cancel_", "transport.cancel"), ("moq_credit", "transport.credit"), ("moq_", "transport.live"),
        ("runtime_stall", "runtime.liveness"), ("runtime_", "runtime.resources"), ("retiring_", "runtime.resources"),
        ("blocking_", "runtime.blocking"), ("core_", "runtime.core"), ("read_", "runtime.read_pool"),
        ("transcript_snapshot_", "session.snapshot"), ("transcript_export_", "session.export"),
        ("transcript_", "session.transcript"), ("session_view_", "session.read_cache"),
        ("event_subscriber_overflow", "runtime.gap"), ("event_", "runtime.events"),
        ("store_read_", "storage.snapshot"), ("store_active_", "storage.snapshot"), ("store_", "storage.commit"),
        ("projection_", "analytics.composition"), ("agent_", "team.delegation"), ("tool_", "tools.execution"),
        ("autonomy_", "policy.autonomy"), ("recall_", "service.recall"), ("harness_evaluation", "service.harness_reflect"),
        ("harness_", "service.harness"), ("compaction_", "service.compaction"), ("prediction_", "service.prediction"),
        ("provider_quota_refresh", "inference.quota_refresh"), ("provider_quota_", "inference.quota"),
        ("provider_", "service.provider"), ("quota_model_fallback", "inference.fallback"), ("model_fallback", "inference.fallback"),
        ("media_", "media.generation"),
        ("memory_transition", "runtime.resources"), ("analytics_", "analytics.operational"),
    ]
    return next((feature for prefix, feature in groups if label.startswith(prefix)), None)


def metrics(inventory):
    labels, units = metric_labels(), metric_units()
    inventory.errors += compare(labels.keys(), units.keys(), "metric units")
    inventory.errors += compare(LEGACY, LEGACY & set(labels.values()), "historical label definitions")
    producers = metric_owners(inventory, labels)
    inventory.errors += check_emitters(labels, producers)
    rows = []
    for variant, label in labels.items():
        live = label not in LEGACY
        feature = metric_feature(label) if live else "-"
        if live and feature not in inventory.features:
            inventory.errors.append(f"unmapped metric feature: {label}")
        rows.append((label, "live" if live else "legacy", units.get(variant, "-"),
                     ";".join(sorted(producers[label])) or "-", feature or "-"))
    return sorted(rows)


def check_emitters(labels, producers):
    errors = []
    for label in labels.values():
        if label in LEGACY and producers.get(label):
            errors.append(f"obsolete label emitted: {label}")
        if label not in LEGACY and not producers.get(label):
            errors.append(f"missing production emitter: {label}")
    return errors


def check_history(query, report, monitor):
    errors = []
    sql = " ".join(query.split())
    measures = ["SELECT metric, count(*), count(*) FILTER (WHERE outcome != 'ok'),", "sum(value::HUGEINT)::DOUBLE / count(*)",
                *(f"CASE WHEN count(*) >= {n} THEN quantile_cont(value::DOUBLE, {q}) END" for n, q in ((5, 0.5), (20, 0.95), (100, 0.99))),
                "max(at_ms)", "END AS cohort", "END AS settlement"]
    if (not sql.startswith(measures[0]) or not all(field in sql for field in measures)
            or not sql.endswith("FROM operations_raw WHERE generation = $1 AND at_ms BETWEEN $2 AND $3 GROUP BY metric, cohort, settlement ORDER BY metric, cohort, settlement")):
        errors.append("empty or disconnected projection: operational summary query")
    code = "".join(report.split())
    fields = "metric,samples,failures,mean,p50,p95,p99,last_observed_at_ms,workload,settlement,"
    if (not re.search(r'letrows=summary\.query_map\(params!\[self.generation,window_start_ms,now\],\|row\|\{.*?\}\)\?\.map\(\|row\|\{.*?Ok\(MetricSummary\{metric,rpc,cohort,last_observed_at_ms,samples,failures,mean,p50,p95,p99,\}\)\}\)\.collect::<Result<Vec<_>,Error>>\(\)\?;', code)
            or "let(" + fields + ")=row?;" not in code
            or [int(n) for n in re.findall(r'row\.get(?:::[^()]+)?\((\d+)\)\?', code.split(".map(|row|", 1)[0])] != list(range(10))):
        errors.append("empty or disconnected projection: operational summary rows")
    if code.count("letrows=") != 1 or "dropped_samples,rows,incidents,regressions," not in code:
        errors.append("empty or disconnected projection: prepared operational report")
    code = "".join(monitor.split())
    primary = re.search(r'historical\.rows=report\.rows\.iter\(\)\.map\(\|row\|\{Ok\(v5::MonitoringRow\{(.*?)\}\)\}\)\.collect::<Result<_,Failure>>\(\)\?;', code)
    fields = ["metric:text(row.metric.as_str())?", "unit:text(row.metric.unit())?", "mean:finite(row.mean)?",
              "samples:number(row.samples)?", "failures:number(row.failures)?", "last_observed_at_ms:Some(number(row.last_observed_at_ms)?)",
              "cohort:row.rpc.and_then(rpc_label).or(row.cohort).map(text).transpose()?",
              *(f"{q}:row.{q}.map(finite).transpose()?" for q in ("p50", "p95", "p99"))]
    if not primary or not all(field in primary[1] for field in fields):
        errors.append("empty or disconnected projection: monitoring.get")
    if code.count("historical.rows=") != 1 or re.search(r'historical\.rows\.(?:clear|truncate|drain|retain)\(', code):
        errors.append("empty or replaced projection: monitoring.get")
    return errors


def check_rpc_decode(source):
    decoder = publication_method(source, "Rpc::decode")
    expected = compact_expression("""
        if !(1..=Self::MAX).contains(&workload) { return None; }
        let index = workload - 1;
        Some(Self {
            operation: u32::from(1 + index % Self::PAGE + (index / (2 * Self::PAGE)) * Self::PAGE),
            remote: !(index / Self::PAGE).is_multiple_of(2),
        })
    """)
    if not decoder.endswith("{" + expected):
        return [f"disconnected RPC operation or remote page: {OPERATIONS}#Rpc::decode"]
    return []


def check_projection(inventory, operations):
    inventory.errors += check_history(block(HISTORY, 'const SUMMARIES: &str = "', '";'),
                                      production(block(HISTORY, 'fn report(', 'fn sizes(')), production(read(MONITOR)))
    inventory.require("apps/store/src/analytics/worker.rs", "options.start_operations(", "operations::Worker::start(")
    inventory.require(OPERATIONS, "record_workload(metric, value, outcome, 0, 0)", "record_workload(metric, value, outcome, 0, key)",
                      "capture.enqueue(Sample {", "self.sender.try_send(Some(sample))", "batch.push(evidence.observe(sample))",
                      "db.append(&batch)", "db.report(now, dropped)", "Some(Arc::new(report))", "db.sizes(root)", "observe(metric, value)",
                      "capture.report.try_read().ok()?.clone()", "Some(capture)", "diagnostic.push(Sample {",
                      "mpsc::sync_channel(QUEUE_LIMIT)", "self.dropped.fetch_add(1, Ordering::Relaxed)",
                      "queue_dropped.saturating_add(history_drops).saturating_add(lost)", "samples.try_iter().flatten()")
    inventory.require(HISTORY, "output.append_row(params![", "sample.metric.as_str()", "sample.workload,", "transaction.commit()?",
                      "INSERT INTO operations_raw SELECT * FROM operations_ingest", "prepare_cached(SUMMARIES)",
                      "group(metric, workload, settlement)?",
                      "metric IN ('rpc_read_micros', 'rpc_write_micros') THEN workload", "super::Rpc::decode(workload)",
                      "super::ProviderRoute::label(workload)", "super::recall::workload_label(metric, workload)",
                      "super::ranking::workload_label(metric, workload)", "metric = 'harness_evaluation'")
    inventory.require(MONITOR, "operations::latest()",
                      "metric: text(row.metric.as_str())?", "samples: number(row.samples)?", "failures: number(row.failures)?",
                      "unit: text(row.metric.unit())?", "historical.dropped_samples = Some(number(report.dropped_samples)?)",
                      "ycoding_protocol::OPERATIONS.iter()", 'format!("local:{}", op.diagnostic_name)',
                      'format!("remote:{}", op.diagnostic_name)', "cohort: row.rpc.and_then(rpc_label).or(row.cohort)",
                      "live, historical, provider:")
    inventory.require("apps/client/src/monitoring.rs", '("cohort", "cohort")', '("metric", "metric")', '("samples", "retained samples")')
    for file in (TUI + "services.rs", DESKTOP + "settings.rs"):
        inventory.require(file, '"monitoring.get"', "ycoding_client::monitoring::lines")
    inventory.require("apps/web/src/remote/queries.ts", '"monitoring.get"')
    inventory.require(WEB + "settings.tsx", "data().historical.rows")
    for route, path in [("local", "connection"), ("remote", "connector/transport")]:
        inventory.require(RUNTIME + path + ".rs", "Trace::start(descriptor)", f'trace.settled("{route}",', f'trace.abandoned("{route}",')
    inventory.require(RUNTIME + "wire_trace.rs", '"health.get" | "monitoring.get"', "metric, operation_id: descriptor.operation_id",
                      "self.measure(", 'operation: self.operation_id, remote: route == "remote",',
                      "operations::record_workload(self.metric, micros, outcome, workload, key)")
    inventory.require(OPERATIONS, "const PAGE: u16 = 4096;", "const MAX: u16 = 4 * Self::PAGE;", "index < 2 * Self::PAGE",
                      "&& workload <= Rpc::MAX", "u16::from(self.remote)")
    inventory.errors += check_rpc_decode(production(read(OPERATIONS)))
    for name, op in operations.items():
        if not 1 <= op.number <= 8192 or len(("remote:" + name).encode("utf-16-le")) > 256:
            inventory.errors.append("RPC workload or label out of bounds: " + name)
    inventory.require(RUNTIME + "liveness.rs", "for (metric, age) in [", "operations::record(metric,")
    runner = CORE + "session/runner/mod.rs"
    inventory.require(runner, "operations::record(metric, 1, outcome)", "work.settle_model_fallback(",
                      "diagnostics::record_provider_context(", "work.exposure.evidence()", "super::recall::fit_context(",
                      "self.finish_harness_run(", "harness_hooks::Checkpoint::scan(store, id, previous, start)",
                      "checkpoint.scoped_trigger(&self.0.services, recall, session)", "hooks.engine.schedule(session.clone(), family, agent, trigger)",
                      ".append_scoped(", "opportunity.record()", "work.exposure.begin(", ".exposure.settle(")
    inventory.require(CORE + "session/runner/diagnostics.rs", "route.context(context.recall, context.harness)",
                      "record_workload(metric, value.round() as u64, Outcome::Ok, cohort, 0)")
    inventory.require(CORE + "observability/retrieval.rs", "operations::record_workload(metric, value, Outcome::Ok, workload, 0)")
    inventory.require(CORE + "session/skill.rs", "retrieval::sync(", "retrieval::ranked(")
    inventory.require(RESOURCES + "memory/search.rs", "retrieval::ranked(")
    inventory.require(CORE + "session/recall.rs", "Work::Correction.record(", "add_lessons(", "plan.admission(&message)", "plan.admit(&message)")
    inventory.require(CORE + "session/recall/exposure.rs", "if state.confirmed {self.plan.record(&state.context)",
                      "metric.record(counters[metric as usize - 1])", "if kind == Kind::Lesson {part.bytes =",
                      "slot.inclusion(index, window) != Inclusion::Sent")
    inventory.require(CORE + "session/runner/harness_hooks.rs", "current.detector.push(id, &message)", "self.detector.finish()?",
                      "Access::open(", "access.scope().family.clone()")
    engine = CORE + "harness/engine.rs"
    inventory.require(engine, "operations::record_workload(Metric::HarnessEvaluation, 1, outcome, self as u16, 0)",
                      "self.record(Outcome::Ok)", "engine.reflect_once(")
    names = ["Reflection", "Capacity", "Scope", "Evidence", "Trial", "Abstained", "Limit"]
    codes = re.findall(r'(\w+)\s*=\s*(\d+)', block(engine, "enum Evaluation {", "\n}"))
    if codes != [(name, str(index)) for index, name in enumerate(names, 3)]:
        inventory.errors.append("unrecognized live Harness evaluation workloads")
    for name in names:
        inventory.require(engine, f"Evaluation::{name}.")
    cohorts = re.findall(r'\(Metric::HarnessEvaluation,\s*(\d+),\s*_\)\s*=>\s*Some\("([\w_]+)"\)', production(read(HISTORY)))
    expected = ["native_dry_run", "fixture", "reflection", "skip_capacity", "skip_scope", "skip_evidence", "skip_trial", "abstained", "skip_limit"]
    if cohorts != [(str(index), label) for index, label in enumerate(expected, 1)]:
        inventory.errors.append("missing, obsolete or reassigned Harness evaluation cohort")
    inventory.require(OPERATIONS, "const CONTEXT_BASE: u16 = 101;", "u16::from(r) + 2 * u16::from(h)",
                      '"_v2_neither"', '"_v2_recall"', '"_v2_harness"', '"_v2_both"', '"_v2_unknown"', '"_recall_harness"')


def check_local_control(follow):
    follow(RUNTIME + "session_subagent.rs", "local_control", "-> bool {!invocation.remote && !invocation.older_peer "
           "&& invocation.mcp.is_none() && invocation.external.is_none()", final=True)


def check_retirement_sources(sources):
    errors = ["missing removal source: " + path for path in RETIREMENT_PATHS if not sources.get(path)]
    if errors:
        return errors
    follow = source_bindings(sources, errors)
    local = TUI + "session/retirement.rs"
    runtime = RUNTIME + "session_subagent.rs"
    ingress = RUNTIME + "session_ingress.rs"
    removal = CORE + "session/orchestration/retirement.rs"
    follow(RUNTIME + "handlers.rs", "standard", "crate::session_ingress::register(&mut dispatcher)?;",
           'dispatcher.handle("session.subagent.list", session_subagent::list)?;',
           'dispatcher.handle("session.subagent.removeFinished", session_subagent::remove_finished)?;')
    follow(ingress, "register", 'dispatcher.handle("session.subagent.launch", launch)?;',
           'dispatcher.handle("session.subagent.switchModel", switch_child_model)?;')
    check_local_control(follow)
    follow(runtime, "list", "let preview = local_control(&invocation);",
           "let details = orchestration.list_details(&parent, &page.data, preview).await.map_err(failure)?;",
           "let items = page.data.iter().zip(&details).map(|(task, detail)| project_task(task, detail, preview)).collect::<Result<_, Failure>>()?;",
           "Ok(v5::SessionSubagentListResult {data: v5::SessionOrchestrationPage {data: v5::SessionOrchestrationPageData {items}", adjacent=True)
    follow(ingress, "switch_child_model", "data: crate::session_subagent::task_reply(&core.orchestration, &task, Some(&invocation)).await?})", final=True)
    follow(ingress, "launch", "data: crate::session_subagent::task_reply(&core.orchestration, &task, None).await?})", final=True)
    for method in ("message", "answer", "cancel", "resume"):
        follow(runtime, method, "data: task_reply(&core.orchestration, &task, None).await?})", final=True)
    follow(runtime, "task_reply", "preview_for: Option<&Invocation>) -> Result<v5::SessionOrchestrationTask, Failure> {let preview = preview_for.is_some_and(local_control);",
           "let details = orchestration.list_details(&task.parent_id, std::slice::from_ref(task), preview).await.map_err(failure)?;",
           "let [detail] = details.as_slice() else {return Err(unrepresentable());}; project_task(task, detail, preview)", adjacent=True, final=True)
    follow(runtime, "project_task", "preview: bool) -> Result<v5::SessionOrchestrationTask, Failure> {",
           "let mut wire = convert::task(task).map_err(|_| unrepresentable())?; wire.run = detail.run; wire.run_started_at = detail.run_started_at;",
           "wire.retirement = preview.then(|| v5::SessionSubagentRetirement {eligible: detail.protected.is_none(), reason: detail.protected.map(convert::text)});",
           "Ok(wire)", adjacent=True, final=True)
    follow(removal, "Service::list_details", "preview: bool) -> Result<Vec<Detail>, Error> {if tasks.is_empty() {return Ok(Vec::new());}",
           "let sessions = self.sessions.clone(); let parent = parent.clone();",
           "let targets = tasks.iter().map(|task| {(task.session_id.clone(), task.revision.get() as u64, task.time.created.get() as u64)}).collect::<Vec<_>>();",
           "crate::exec::spawn_blocking(move || {let mut snapshot = sessions.client.control_snapshot()?; let index = sessions.index_snapshot()?;",
           "targets.into_iter().map(|(child_id, revision, created)| {let (run, start) = current_run(&mut snapshot, child_id.as_lossless())?;",
           "if run > 1 && snapshot.get::<TaskTable>(&key(child_id.as_lossless()))?.is_none_or(|row| {row.revision as u64 != revision || row.parent_id != *parent.as_lossless()}) "
           '{return Ok(Detail {run: None, run_started_at: None, protected: Some("changed")});}',
           "let target = Target {child_id, revision, run};",
           "let protected = if preview {protection(&mut snapshot, &sessions, &index, &parent, &target, None, false)?} else {None};",
           "Ok(Detail {run: Some(run), run_started_at: Some(start.unwrap_or(created)), protected})}).collect::<Result<Vec<_>, Error>>()}).await.map_err(|_| StoreError::WriterPanicked)?", adjacent=True, final=True)
    follow(removal, "current_run", "let row = read.get::<KvTable>(&key(&projection::run_key(id)))?; let value = row.as_ref().map(|row| row.value.value());",
           "let run = projection::run_number(value); if let Some(value) = value && (!(1..=MAX_NUMBER).contains(&run) || *value != JsonValue::Number(run as f64)) "
           '{return Err(StoreError::Rejected("invalid managed child run"));}',
           'let started = row.map(|row| {u64::try_from(row.time_updated).ok().filter(|value| *value <= MAX_NUMBER)'
           '.ok_or(StoreError::Rejected("invalid managed child start time"))}).transpose()?; Ok((run, started))', adjacent=True, final=True)
    follow(removal, "protection", "if child == parent || &task.parent_id != parent.as_lossless() || row.parent_id.as_ref() != Some(parent.as_lossless()) "
           '{return Ok(Some("notChild"));} if u64::try_from(task.revision).ok() != Some(target.revision) || current_run(read, id)?.0 != target.run {return Ok(Some("changed"));}')
    follow(runtime, "remove_finished", "if !local_control(&invocation) {return Err(Failure::Forbidden(", "let parent = invocation.session(&request.params.session_id)?;",
           "let command = convert::domain(&request.params.command_id)?;", "child_id: convert::identifier(&target.child_id)?, revision: target.revision, run: target.run",
           ".remove_finished(&parent, &command, targets, request.payload.receipt_only)", ".zip(receipt.outcomes)",
           "command_id: request.params.command_id, replayed: receipt.replayed, results")
    follow(removal, "ResourceOwners::held", "let Ok(owners) = self.0.try_lock() else {return true;}; owners.get(owner).is_some_and(|entry| entry.strong_count() > 0)", final=True)
    follow(RUNTIME + "locations.rs", "Locations::owns_resources", "|| self.0.terminal_owners.held(id.as_lossless())", final=True)
    follow(removal, "Target::identity", '.field("parentID", parent).field("childID", &self.child_id).field("revision", &(self.revision as f64)).field("run", &(self.run as f64)).finish()', final=True)
    follow(removal, "Command::new", "!unique.insert(&target.child_id)", "let id = sha256(&canonical_json(&JsonValue::String(command.clone())));",
           "targets.iter().map(|target| target.identity(parent)).collect()", 'name: format!("remove-finished:{id}").into(), digest: sha256(&canonical_json(&selection)).into()')
    follow(removal, "Service::remove_finished", "let command = Command::new(parent, command, targets)?;", "service.remove_selected(command, receipt_only).await;",
           "!receipt.replayed && receipt.outcomes.contains(&Outcome::Removed)")
    follow(removal, "Service::remove_selected", "let gate = self.sessions.index.task_gate(&command.name);", "snapshot.get::<KvTable>(&name)?",
           "if let Some(receipt) = receipt {return command.replay(receipt);} if receipt_only {return Err(CONFLICT);}",
           "task.revision.get() as u64 != target.revision", ".submit_deletion(move |tx| {let receipt = command.commit(tx, &sessions, &proof, &reserved)?;")
    follow(removal, "Command::commit", "if let Some(row) = tx.get::<KvTable>(&key(&self.name))? {return self.replay(row);}",
           "protection(tx, sessions, &index, &self.parent, target, None, *reserved)?", "if *outcome == Outcome::Removed {delete(tx, &self.parent, target, created)?;}",
           '.field("selection", &self.digest).field("outcomes", &JsonValue::Array(codes)).finish();',
           "set_kv(tx, &self.name, &Document::new(value)?, created)?; Ok(Receipt {replayed: false, outcomes})", final=True)
    follow(removal, "Command::replay", 'fields.get(&"selection".into()), Some(JsonValue::String(digest)) if digest == &self.digest',
           'fields.get(&"outcomes".into())', "if values.len() != self.targets.len() {return Err(CONFLICT);}", "Ok(Receipt {replayed: true, outcomes})", final=True)
    follow(local, "Request::body", '"sessionID":self.preview.parent,"commandID":self.command', '"receiptOnly":self.check,"targets":self.preview.targets.iter().map(Child::payload)')
    follow(local, "Request::receipt", 'if field(data, "commandID")? != self.command || !(data["replayed"].as_bool()? || !self.check) {return None;}',
           'if rows.len() != self.preview.targets.len() {return None;}', 'rows.iter().zip(&self.preview.targets)',
           'if field(result, "childID")? != target.id || result["revision"].as_u64()? != target.revision || result["run"].as_u64()? != target.run {return None;}')
    follow(local, "perform", 'if !client.has_matching_contract()', 'client.call("session.subagent.removeFinished", Scope::Session(current.preview.parent.clone()), wire::encode(current.body()))',
           'current.receipt(&body)', 'if current.check {return Reply(current, Status::Unknown(issue));} current.check = true;}', final=True)
    follow(local, "settle", "state.request.command != request.command || state.request.preview != request.preview || state.request.location != request.location",
           "if let Status::Settled(results) = &status", "request.preview.targets.iter().zip(results)",
           "if !matches!(result, ResultStatus::Refused(_)) {switcher::retired_child(app, &target.id);")
    return errors


def check_recall_sources(sources):
    errors = ["missing recall source: " + path for path in RECALL_PATHS if not sources.get(path)]
    if errors:
        return errors
    follow = source_bindings(sources, errors)
    activation = CORE + "session/activation.rs"
    schema = "apps/schema/src/session_event.rs"
    manifest = "apps/schema/src/durable_event_manifest.rs"
    scores = "apps/schema/src/recall.rs"
    handlers = RUNTIME + "handlers.rs"
    payload = RUNTIME + "log/payload.rs"
    recall = CORE + "session/recall.rs"
    follow(activation, "scores", "let rank = candidate.contribution(method)?.rank;", "bm25: value(Method::Bm25)",
           "semantic: value(Method::Semantic).or_else(|| candidate.unranked_cosine.map(f64::from))",
           "bm25_rank: source_rank(Method::Bm25), semantic_rank: source_rank(Method::Semantic), exact_rank: source_rank(Method::Exact)",
           "chunk: candidate.winning_chunk.as_deref().and_then(|id| recall::Digest::new(id).ok())",
           "decision: candidate.decision, rrf: value(Method::Rrf)", "rank: candidate.score(candidate.method)")
    follow(activation, "item", "method: method(candidate.method), scores: scores(candidate)")
    follow(recall, "gather", "let ranked = super::activation::item(", "item.scores = ranked.scores;",
           "memory::retrieval::Passage::select(&concept, query, candidate.winning_chunk.as_deref())", "passage.resolve(&read.content)",
           'source["passage"] = serde_json::json!(passage);', 'if let Some(raw) = group.get("passage")',
           "let scores = item.scores.get_or_insert_with(Default::default);",
           "scores.start_byte = Some(ycoding_schema::schema::NonNegativeInt::new(passage.start as i64)",
           "scores.end_byte = Some(ycoding_schema::schema::PositiveInt::new(passage.end as i64)",
           "scores.chunk = Some(recall::Digest::new(&passage.chunk)", "scores.digest = Some(recall::Digest::new(&passage.digest)",
           "hits.push((read.digest.clone(), item));")
    follow(recall, "parent_references", "let moved = parent_move(&snapshot, parent)?;",
           'let mut recent = latest_events(&snapshot, parent, "session.recall.recorded.2", 16)?;',
           'recent.extend(latest_events(&snapshot, parent, "session.recall.recorded.1", 16)?);',
           "recent.sort_unstable_by_key(|row| std::cmp::Reverse(row.record.seq));",
           "for row in recent.into_iter().take(16) {if moved.is_some_and(|seq| row.record.seq <= seq) {break;}",
           'event.0.data.0.get(&"sessionID".into()), Some(ycoding_schema::JsonValue::String(id)) if id == parent',
           "if matches!(item.stage, recall::Stage::Injected | recall::Stage::Restored) && seen.insert((item.kind, item.id.clone()))",
           "selected.push(item); if selected.len() == 64 {return Ok((moved, selected));}")
    follow(activation, "recorded", "items.truncate(MAX_ITEMS);", '.field("key", &LosslessString::from(key.as_str()))',
           '.field("outcome", &outcome)', '.field("items", &recall::Items(items))',
           'event("session.recall.recorded.2", recording.session, now, data)?))', final=True)
    follow(activation, "record_recall_selection", '.submit(move |tx| {selection.write(tx, &session, &prompt, now)?; for (key, event) in recordings {'
           'append_once_in(tx, &once_key(&session, "recall", &key), event)?;} Ok(())})?.await', final=True)
    follow(activation, "append_once_in", '.get::<ycoding_store::resources::KvTable>(&super::key(marker))?.is_some() {return Ok(false);}',
           "ycoding_store::resources::set_kv(tx, marker,", "super::projector::append(tx, &event)?; Ok(true)", final=True)
    follow(schema, "definitions", 'durable("session.recall.recorded", 2)')
    for symbol in ("all_definitions", "durable_definitions", "PublicDurableEvent::decode_at"):
        follow(schema, symbol, 'durable("session.recall.recorded", 1)')
    follow(schema, "decode_event_data", 'if event_type.as_str() == Some("session.recall.recorded") && version == Some(1)',
           '!matches!(key.as_str(), Some("bm25" | "semantic" | "rrf" | "rank"))')
    for path, declaration in ((manifest, "const DURABLE:"), (handlers, "const RECALL_TYPES:")):
        names = literals(declaration_body(sources[path], declaration, "\n];", compact=False))
        if sorted(name for name in names if name.startswith("session.recall.recorded.")) != ["session.recall.recorded.1", "session.recall.recorded.2"]:
            errors.append("missing or duplicated Recall receipt version: " + path)
    follow(handlers, "session_log_read", "(query.recall, RECALL_TYPES)", ".flat_map(|(_, types)| types.iter().copied())")
    follow(RUNTIME + "log.rs", "record", 'Some("session.recall.recorded" | "session.task.updated") if version == 2 => 2', '_ => 1,}; let position = event.durable.as_ref()',
           'if entry.version != expected || position.version.get() != entry.version', 'output.durable.version = entry.version;',
           'Some("session.recall.recorded") => item!(', 'items: payload::recall_items(data.field("items")?)?')
    fields = ["bm25", "semantic", "rrf", "rank", "bm25Rank", "semanticRank", "exactRank", "startByte", "endByte", "chunk", "digest", "decision"]
    follow(scores, "Scores::encode", *(f'.optional("{name}", &self.{snake(name)})' for name in fields), ".finish()", adjacent=True, final=True)
    follow(scores, "Scores::decode_at", *(f'{snake(name)}: o.optional("{name}")?' for name in fields[3:]),
           "scores.chunk.is_some() && start.get() < end.get()", "scores.semantic_rank.is_some() && scores.semantic.is_none()",
           "scores.bm25_rank.is_some() && scores.bm25.is_none()", "scores.decision == Some(Decision::Fused)", "Ok(scores)", final=True)
    wire_types = ["double"] * 3 + ["uint64"] * 6 + ["LosslessString"] * 3
    conversions = {"double": "opt_number", "uint64": "opt_count", "LosslessString": "opt_text"}
    follow(payload, "recall_items", *(f'{snake(name)}: {conversions[kind]}(scores, "{name}")?' for name, kind in zip(fields, wire_types)))
    proto = "protocol/ycoding/v5/session.proto"
    message = declaration_body(sources[proto], "message Recall_Scores {", "\n}", compact=False)
    if re.findall(r'optional (\w+) (\w+) = (\d+)', message) != [(kind, name, str(n)) for n, (kind, name) in enumerate(zip(wire_types, fields), 1)]:
        errors.append("mismatched Recall score types or tags: " + proto)
    contract = GENERATED_V5 + "contract.ts"
    data = declaration_body(sources[contract], '"ycoding.v5.Recall_Scores": {', "\n  },", compact=False)
    if re.findall(r'tag: (\d+),\s*name: "(\w+)"', data) != [(str(n), name) for n, name in enumerate(fields, 1)]:
        errors.append("mismatched generated Recall score tags: " + contract)
    ts = GENERATED_V5 + "ycoding/v5/session_pb.ts"
    body = declaration_body(sources[ts], "export type Recall_Scores =", "\n}", compact=False)
    if re.findall(r'^  (\w+)\??: (\w+)', body, re.M) != list(zip(fields, ["number"] * 3 + ["bigint"] * 6 + ["LosslessString"] * 3)):
        errors.append("mismatched generated Recall score fields: " + ts)
    return errors


def check_receipts(inventory):
    session = CORE + "session/"
    runner = session + "runner/mod.rs"
    inventory.require(session + "execution.rs", "if terminal == Terminal::Succeeded", "Completion::new(store.clone(), jobs).complete(&id, coordinated)")
    inventory.require(session + "completion.rs", 'const COMPLETED: &str = "session.work.completed.1"', "unfinished(&mut reader,",
                      "super::review_fold::family_open(", "candidate_is_current(&mut reader,", "type_: COMPLETED.into()",
                      '.field("inputID", &candidate.input_id)', '.field("assistantMessageID", &candidate.assistant_message_id)')
    inventory.require(RUNTIME + "session_services.rs", "reader.latest(completion::Page { after, limit })", "v5::SessionWorkCompletionReceipt {")
    inventory.require(RUNTIME + "connector/notifications.rs", ".latest(completion::Page {")
    for path in (TUI + "attention.rs", DESKTOP + "attention.rs"):
        inventory.require(path, '"session.work.completed"')
    inventory.require(runner, "services.tools.materialize_for_provider(", "ToolMeasurement::new()", "tools.invoke(",
                      "measurement.outcome = Some(match &result", "impl Drop for ToolMeasurement { fn drop(",
                      '"session.tool.success"', '"session.tool.failed"', "super::activation::record_recall_selection(",
                      "trace.resolve_delivery(", "provider_request::recorded_fields(", "pending.record_exposure(",
                      ".with_context(work.exposure.evidence())", '"session.provider.request.recorded.3"')
    publisher = session + "runner/publisher.rs"
    inventory.require(publisher, '"session.tool.input.started"', '.field("name", name)', '"session.tool.called"',
                      'self.queue.submit(&self.store, event)')
    inventory.require(session + "runner/publication.rs", "store.enqueue(event.clone())", "self.wait_front().await")
    inventory.errors += check_retirement_sources({path: production(read(path)) for path in RETIREMENT_PATHS})
    inventory.require(RUNTIME + "production.rs", "orchestration.bind_retirement_resources(move |id|", "locations.owns_resources(id)",
                      ".with_resource_owners(services.terminal_owners.clone())")
    inventory.require(CORE + "platform/pty/mod.rs", "self.resources.hold(input.session_id.as_lossless().clone())")
    inventory.require(CORE + "platform/shell/mod.rs", "self.resources.hold(owner.clone())")
    inventory.require(session + "message_updater.rs", "tool.state = ToolState::Completed(", "tool.state = ToolState::Error(",
                      "tool.time.completed = Some(time)")
    for kind in ("tool.input.started", "tool.called", "tool.success", "tool.failed", "recall.recorded"):
        inventory.require("apps/schema/src/durable_event_manifest.rs", f'"session.{kind}.1"')
        inventory.require(RUNTIME + "log.rs", f'Some("session.{kind}") => item!(')
    inventory.errors += check_recall_sources({path: production(read(path)) for path in RECALL_PATHS})
    inventory.require(session + "recall.rs", "lessons.assign(scope, event, &deliveries)")
    for reason in variants(RESOURCES + "recall/event.rs", "Exclusion"):
        inventory.require(session + "recall.rs", f"lessons.exclude(scope, event, Exclusion::{reason})")
    inventory.require(session + "recall/exposure.rs", "self.plan.unsent(unsent).await", "Kind::Lesson => Some(&mut evidence.harness)",
                      "self.plan.transition(&assigned, &key, outcome).await", "Transport::Confirmed", "Transport::Ambiguous")
    inventory.require(CORE + "harness/engine.rs", "ledger.select(family, &event, &fitting)", "ledger.replay(family, &id, &revision)",
                      "ledger.transport(&rows, &attempt, stage)", "ledger.record(&owner, &draft)")
    inventory.require(CORE + "harness/ledger.rs", "self.save_trials(", 'family_report("offered",', 'family_report("withheld",',
                      "comparison: self.trials(&book)?.comparison((self.clock)())", "family.count(&mut totals, family.trials.values(), now, false)")
    inventory.require(CORE + "harness/engine.rs", "ledger.excluded(family, &event, reason)", "self.events.emit(Event {")
    inventory.require(session + "cleanups.rs", "crate::harness::prune_comparisons(")
    inventory.require(RUNTIME + "production.rs", "engine.import().await", "harness_events::Emitter::spawn(", "runner.install_harness(")
    inventory.require(runner, "self.start_harness_run(&id)?", "harness_events::record_lifecycle(", "checkpoint.unanswered()",
                      "self.harness_marks().save(session, checkpoint)", "self.harness_marks().prune()")
    inventory.require(session + "harness_events.rs", '"session.harness.reflected.1"', "StageRecord::prepare(&event)",
                      "self.sender.try_send(record)", "record.append(&store, clock.now()).await", "projector::append(tx, &event)?")
    for phase in ("before", "after"):
        event = f'"session.harness.{phase}.1"'
        for path in (session + "harness_events.rs", "apps/schema/src/durable_event_manifest.rs", session + "projector.rs"):
            inventory.require(path, event)
        if event not in production(block(RUNTIME + "log.rs", "pub fn excluded(", "\n}")):
            inventory.errors.append("internal Harness boundary no longer excluded: " + phase)
    inventory.require(RUNTIME + "log.rs", 'Some("session.harness.reflected") => item!(', 'Some("session.work.completed") => item!(')
    inventory.require("apps/client/src/lifecycle.rs", '"session.harness.reflected" => Some(EventKind::Reflected)')
    inventory.require("apps/web/src/remote/projection.ts", 'case "session.harness.reflected":', "return applyLifecycleEvent(view, payload)")
    inventory.require(RUNTIME + "bin/ycoding-runtime.rs", "let status = ledger.status()?", "status.report(now)",
                      "feature_value::lesson_comparison(&status.comparison)", "sections.push(trials::comparison(&row))")
    sources = {
        "step": "session/runner/mod.rs", "title": "session/title.rs", "goal": "session/goal.rs",
        "compaction": "session/runner/compaction.rs", "decision": "resources/decision/mod.rs",
        "prediction": "session/prediction.rs", "prompt": "session/prompt_generator.rs",
    }
    for source, file in sources.items():
        inventory.require(CORE + file, f'source: "{source}",')
    inventory.require(session + "harness_reflector.rs", 'const SOURCE: &str = "harness-reflect";', "source: SOURCE,",
                      ".generate(Request {", "self.ask(session, agent, request)")
    inventory.require(session + "runner/helper.rs", "source: request.source,", "source: input.source,", "let mut settlement = Metering {",
                      ".start(begin, pending, Some(handoff.clone()))", "services.executor.stream_observed(&request, handoff)",
                      "settlement.finish(outcome).await.ok()?")
    inventory.require(CORE + "tools/policy/helper.rs", "source: self.source,", "let source = self.input.source;",
                      "input.metering(store).start(begin, pending, Some(handoff.clone()))", "executor.stream_observed(&input.request, handoff)",
                      "settlement.finish(outcome).await?", "self.submit(outcome)?.await", "let (pending, mut meter) = self.active.take()",
                      "trace.state().sends", "!self.has_usage || attempts > 1", "pending.with_usage(self.totals)",
                      '"session.provider.request.recorded.3"', "type_: kind.into()", "provider_request::recorded_fields(",
                      "provider_request::Completion {outcome, source,", "self.input.store.client.submit_owned(",
                      "projector::append(tx, &request)?", "if self.active.is_some()", "self.submit(crate::session::generation_meter::Outcome::Cancelled)")
    inventory.require(session + "provider_request.rs", '.field("source", completion.source)', '.field("measurementVersion", &2.0)',
                      '.field("exposures", &exposures)', '.optional("knownCost", &usage.known_cost)',
                      "RequestTable::insert(", "UsageAnalyticsRequestTable::insert(", "source: source.clone()")
    inventory.require("apps/schema/src/session_event.rs", "crate::provider_request::read_measurement(&object, path, &mut data)")
    for version in (1, 2, 3):
        event = f'"session.provider.request.recorded.{version}"'
        inventory.require("apps/schema/src/durable_event_manifest.rs", event)
        inventory.require(session + "projector.rs", event, "super::provider_request::apply(")
        inventory.require(RUNTIME + "log.rs", event)
    accounting = RUNTIME + "usage_accounting.rs"
    names = literals(block(accounting, "const SOURCES:"))
    domain = literals(block("apps/schema/src/provider_request.rs", "literal_type!(Source[", "]"))
    native = re.findall(r'=\s*(\d+)\s*\[\(ycoding\.v5\.domain_label\)\s*=\s*"([\w-]+)"\]',
                        block("protocol/ycoding/v5/session.proto", "enum UsageAccounting_Helper_source {", "\n}"))
    generated = re.findall(r'"(\d+)":\s*"([\w-]+)"', block("apps/shared/src/client/generated/domain.ts",
                           '"ycoding.v5.UsageAccounting_Helper_source": {', "\n  }"))
    canonical = [(str(index), name) for index, name in enumerate(names, 1)]
    if len(names) != len(set(names)) or domain != names or canonical != native or native != generated:
        inventory.errors.append("usage source labels or ordinals diverge across producer, v5 and client")
    service_sources = {feature.trigger for key, feature in inventory.features.items() if key.startswith("service.harness_")}
    inventory.errors += compare(sources.keys() | (service_sources - {"harness-trial"}), set(names), "accounting source labels")
    inventory.require(accounting, "source: tag(&SOURCES, &helper.source.0)?", ".map(|index| index as i32 + 1)",
                      "items: helpers(&unit.helpers)?", "items: helpers(&task.helpers)?", "known: helper.cost.known.map(")
    inventory.require(RUNTIME + "production/view_consumers.rs", "Lane::Usage => usage_cells::consume(&self.client)?")
    inventory.require("apps/store/src/usage_cells.rs", "analytics::facts::consume_tx(tx, CONSUMER, BATCH, project_fact)",
                      "request_projection(tx, key)?", "fact_projection(tx, key)?", "apply_fact(tx, kind, &fact.identity,",
                      "source: row.source.clone()")
    inventory.require(RUNTIME + "production/composition.rs", "source.views.publish()")
    inventory.require(CORE + "usage_view.rs", "usage_read::presentation_isolated(", "handle.publish_usage_with(build,",
                      "crate::session::usage_accounting::stage(&snapshot, data)")
    inventory.require(session + "usage_accounting.rs", "add_source(unit, &dimensions.source, &cost)?",
                      "unit.helpers.entry(source.clone()).or_default()", "source: Source(source.clone())")
    inventory.require(session + "usage_read.rs", ".read_presentations_in(&keys, &snapshot)", "reports.push(Some(report))",
                      "summary_pres.summary.clone()", "read_report(&self.client, None, None, input)")
    inventory.require(CORE + "usage_dashboard.rs", ".dashboard_isolated(", "summary: prepared.summary,",
                      "let mut reports = prepared.reports.into_iter()", "reports.next().flatten()")
    inventory.require(RUNTIME + "usage.rs", "sessions.usage_report_all(&input)")
    inventory.require(RUNTIME + "usage_dashboard.rs", "service.read(usage_dashboard::Quota::Preparing, &input)",
                      "data: wire(&data)?", "&convert::json_domain(&value.encode())")
    inventory.require(TUI + "usage.rs", '"usage.dashboard"', 'info["summary"].take()')
    inventory.require(DESKTOP + "usage.rs", '"usage.dashboard"', '"session.promptCosts"', '"session.taskCosts"')
    inventory.require("apps/web/src/remote/queries.ts", '"usage.dashboard"', '"usage.report"', "readUsageOverview(data.value)",
                      "validUsageSummary(value.summary)",
                      "settleUsageSection(pending.overview, base)", "owner.setData({overview: nextOverview,")
    inventory.require(WEB + "usage.tsx", "remote.queries.usageStage(", "usagePhone.phone()")


@lru_cache(maxsize=1024)
def compact_expression(text):
    return re.sub(r'"(?:[^"\\]|\\.)*"|\s+|,(?=\s*[)}\]])', lambda m: m[0] if m[0].startswith('"') else "", text)


@lru_cache(maxsize=384)
def publication_method(source, symbol):
    owner, _, name = symbol.rpartition("::")
    declaration = (r"^( *)(?:(?:pub(?:\((?:in )?\w+(?:::\w+)*\))? )?(?:async )?fn|(?:export )?function) "
                   + re.escape(name) + r"(?:<[^>\n]+>)?\(")
    matches = [match for match in re.finditer(declaration, source, re.M)
               if method_owner(source, match.start()) == (owner or "self")]
    if len(matches) != 1:
        return ""
    match = matches[0]
    if re.search(r"#\[cfg\(test\)\]\s*$", source[:match.start()]):
        return ""
    end = re.compile("^" + match[1] + r"}[ \t]*$", re.M).search(source, match.end())
    if not end:
        return ""
    body = re.sub(r"//[^\n]*", "", source[match.end():end.start()])
    if "function " not in match[0]:
        body = re.sub(r"(?m)^( *)#\[cfg\(test\)\]\s*[^\n]+(?:\n\1 [^\n]*)*(?:\n\1[})\]][;,]?)?", "", body)
        depth = 0
        returning = False
        for token in re.finditer(r'"(?:[^"\\]|\\.)*"|[{};]|\breturn\b', body):
            depth += (token[0] == "{") - (token[0] == "}")
            if depth == 1 and token[0] == "return":
                returning = True
            if returning and depth == 1 and token[0] == ";":
                body = body[:token.end()]
                break
    return compact_expression(body)


def check_trial_gauges(sources, follow, errors):
    budget = REFINEMENT + "budget.rs"
    governor = CORE + "exec/governor.rs"
    if declaration_body(sources[governor], "pub const PRESSURE_ELEVATED_PCT: u8 = ", ";") != "70":
        errors.append(f"invalid managed pressure threshold: {governor}#PRESSURE_ELEVATED_PCT")
    follow(governor, "classify_pressure", "let capacity = sample.managed_capacity.max(1);",
           "let pct = sample.managed_bytes.saturating_mul(100).checked_div(capacity).unwrap_or(100).min(100) as u8;",
           "else if pct >= PRESSURE_ELEVATED_PCT {PressureBand::Elevated}",
           "else if sample.queue_age_ms >= 100 || sample.scheduling_delay_ms >= 50",
           "{PressureBand::Elevated} else {PressureBand::Normal}; memory_band.max(os_band).max(latency_band)", final=True)
    follow(budget, "Task::check_pressure", "-> Result<(), Stop> { let budgets = BudgetRegistry::global();",
           "let writer_age = store.map_or(Duration::ZERO, |store| {store.client.write_queue_telemetry().1});",
           "let sample = GaugeSample {managed_bytes: budgets.total_physical_bytes(), managed_capacity: budgets.total_hard_bytes(),",
           "queue_age_ms: blocking_oldest_wait_ms().max(writer_age.as_millis() as u64),",
           "scheduling_delay_ms: scheduling_delay.as_millis() as u64, ..GaugeSample::default()};",
           "let pressure = Governor::global().current().pressure.max(classify_pressure(&sample));",
           "if pressure >= PressureBand::Elevated {return Err(Stop::Pressure);} Ok(())", adjacent=True, final=True)


def check_trial_pressure(follow):
    budget = REFINEMENT + "budget.rs"
    dispatch = REFINEMENT + "dispatch.rs"
    follow(budget, "Task::reserve", "self.admit(data, limits, cancellation, None, None).map(|(ticket, _)| ticket)", final=True)
    follow(budget, "Ticket::checkpoint", "-> Result<(), Stop> { if self.cancellation.is_cancelled() || cancelled(&self.directory, &self.id)? "
           "{return Err(Stop::Cancelled);} if Instant::now() >= self.deadline {return Err(Stop::TimeLimit);} "
           "Task::check_pressure(None, Duration::ZERO)", final=True)
    follow(dispatch, "owner", "let index = store.index_snapshot().map_err(|_| Stop::Storage)?; let record = index.get(id.as_lossless()).ok_or(Stop::Scope)?; "
           "let info = &record.info; if info.scope != session::Scope::Bound || record.archived || record.removed.is_some() || info.parent_id.is_some() "
           "|| info.fork.is_some() || info.revert.is_some() || record.goal_active || info.model.is_none() || store.index_is_degraded() "
           "|| index.has_any_open_review_in_family(id.as_lossless()) || !index.children_of(id.as_lossless()).is_empty() {return Err(Stop::Scope);}",
           "if !index.activity.running.is_empty() || !index.status.pending_sessions.is_empty() || !index.status.active_tasks.is_empty() "
           "|| !index.status.active_goal_sessions.is_empty() || !index.status.durable_waiting.is_empty() {return Err(Stop::Busy);} Ok(info.clone())",
           adjacent=True, final=True)
    follow(dispatch, "Execution::check_owner", "let current = owner(self.runtime.store, self.runtime.session)?; "
           "if current.location != self.owner.location || current.agent != self.owner.agent || current.model != self.owner.model "
           "|| current.project_id != self.owner.project_id || current.permission_ceiling != self.owner.permission_ceiling "
           "|| self.prior.as_ref().is_some_and(|prior| prior.expires_ms <= now()) {return Err(Stop::Stale);} Ok(())", final=True)
    follow(dispatch, "Execution::check", "self.check_owner()?; let check = self.authorization(resolved); "
           "exec::spawn_blocking(move || check()).await.map_err(|_| Stop::Storage)?", final=True)
    follow(dispatch, "Execution::controlled", "ticket.cancellation.cancelled().fuse() => return Stop::Cancelled",
           "exec::sleep_until(ticket.deadline).fuse() => return Stop::TimeLimit",
           "let watch = ticket.clone(); match exec::spawn_read_blocking(move || watch.checkpoint()).await "
           "{Ok(Ok(())) => {} Ok(Err(reason)) => return reason, Err(_) => return Stop::Storage} "
           "if let Err(reason) = self.check_owner() {return reason;} }", final=True)
    follow(dispatch, "Execution::authorization", "let configuration = self.runtime.configuration.clone(); let guard = self.runtime.owner.clone(); "
           "let ticket = self.ticket.clone(); let session = self.owner.clone(); let selected = resolved.selection.clone(); let account = resolved.account_identity.clone();",
           "let models = self.runtime.models; let bound = Models {standalone: None, models: models.models.clone(), credentials: models.credentials.clone(), "
           "auth: models.auth.clone(), claude: models.claude.clone(), store: models.store.clone(), settings: models.settings.clone()};",
           "Arc::new(move || { ticket.checkpoint()?; check_configuration(&configuration)?;",
           "guard.check(&bound.store.client, &session.id)?;",
           "let current = owner(&bound.store, &session.id)?; if current.model != session.model || current.agent != session.agent "
           "|| current.project_id != session.project_id || current.location != session.location "
           "|| current.permission_ceiling != session.permission_ceiling {return Err(Stop::Stale);}",
           "if bound.identity(Some(&session), &selected).map_err(|_| Stop::Stale)? != account {return Err(Stop::Stale);}",
           "ticket.checkpoint() })", adjacent=True, final=True)
    follow(dispatch, "Execution::before_send", "-> HandoffCheck {let once = AtomicBool::new(false); let cancel = cancellation.clone(); let ticket = self.ticket.clone(); "
           "let expires = self.prior.as_ref().map(|prior| prior.expires_ms); let check = self.authorization(resolved);",
           "Arc::new(move || {let ticket = ticket.clone(); let cancel = cancel.clone(); let check = check.clone(); let refusal = refusal.clone();",
           "let duplicate = once.swap(true, Ordering::AcqRel); Box::pin(async move {let reason = if duplicate {Some(Stop::AttemptLimit)} "
           "else {exec::spawn_read_blocking(move || check()).await.unwrap_or(Err(Stop::Storage)).err()}; "
           "let reason = reason.or_else(|| {if cancel.is_cancelled() || ticket.cancellation.is_cancelled() {Some(Stop::Cancelled)} "
           "else if Instant::now() >= ticket.deadline {Some(Stop::TimeLimit)} else if expires.is_some_and(|at| at <= now()) "
           "{Some(Stop::Stale)} else {None}}); if let Some(reason) = reason {refusal.get_or_init(|| reason); return false;} true }) })", adjacent=True, final=True)


def check_trial_records(sources, follow, errors):
    module = CORE + "session/refinement.rs"
    recovery = REFINEMENT + "recovery.rs"
    for path, declaration, fields in (
        (recovery, "struct PendingProbe", "request: String, arm: Arm, guidance: Vec<Guidance>, route: String, system: String, tools: String, "
         "pub(super) tokens: u64, pub(super) cost: u64,"),
        (recovery, "struct Marker", "session: String, creation: String, created: i64, payload: String, repository: String, task: String, "
         "revision: String, previous: Option<String>,"),
        (REFINEMENT + "budget.rs", "struct Journal", 'pub(super) rows: Vec<Summary>, histories: BTreeMap<String, History>, '
         '#[serde(default, skip_serializing_if = "Vec::is_empty")] pub(super) pending: Vec<PendingProbe>,'
         '#[serde(default, skip_serializing_if = "BTreeMap::is_empty")] learning: BTreeMap<String, Learning>,'),
        (module, "pub struct Probe", "pub arm: Arm, pub guidance: Vec<Guidance>, pub verified: Option<bool>, pub receipt: Option<String>, "
         "pub attempts: u32, pub tokens: Option<u64>, pub cost_microusd: Option<i64>, pub elapsed_ms: Option<u64>, pub stop: Option<Stop>,"),
        (module, "pub struct Summary", "pub id: String, pub repository: String, pub task_id: String, pub held_out_id: String, pub snapshot: String, "
         "pub graph_key: String, pub model_key: String, pub tool_key: String, pub prior_revision: Option<String>, pub evidence_revision: Option<String>, "
         "pub cancellation_requested: bool, pub recovered: bool, pub prior_changed_order: bool, pub canary_revision: Option<String>, pub limits: Limits, "
         "pub started_ms: i64, pub finished_ms: Option<i64>, pub stop: Option<Stop>, pub guidance: Vec<Guidance>, pub proposals: Vec<Proposal>, "
         "pub probes: Vec<Probe>, pub attempts: u32, pub tokens: Option<u64>, pub cost_microusd: Option<i64>, pub in_flight: u32, "
         "pub reserved_tokens: u64, pub reserved_microusd: u64, pub elapsed_ms: u64, pub depth: u32, pub max_in_flight: u32, "
         "pub held_out_fresh: bool, pub incumbent_retained: bool, pub decision: Option<Disposition>, "
         '#[serde(default, skip_serializing_if = "Option::is_none")] pub discovery: Option<String>,'
         '#[serde(default, skip_serializing_if = "Option::is_none")] pub source_checks: Option<u32>,'
         '#[serde(default, skip_serializing_if = "Option::is_none")] owner_key: Option<String>,'),
    ):
        if declaration_body(sources[path], declaration + " {", "\n}") != compact_expression(fields):
            errors.append(f"trial record privacy or durable identity changed: {path}#{declaration}")
    follow(module, "Summary::json", '-> String {serde_json::to_string(self).expect("finite bounded refinement measurements")', final=True)


def check_trial_reservations(follow):
    budget = REFINEMENT + "budget.rs"
    dispatch = REFINEMENT + "dispatch.rs"
    follow(budget, "Journal::bytes", "-> Result<Vec<u8>, Stop> {serde_json::to_vec(self).map_err(|_| Stop::Storage)", final=True)
    follow(budget, "Journal::write", "-> Result<(), Stop> { let tag = hmac::sign(&key(directory)?, &self.bytes()?);",
           "write(directory, JOURNAL, Sealed {journal: self, tag: tag.as_ref().try_into().map_err(|_| Stop::Storage)?})", adjacent=True, final=True)
    follow(budget, "write", "let bytes = serde_json::to_vec(&rows).map_err(|_| Stop::Storage)?; if bytes.len() as u64 > MAX_BYTES {return Err(Stop::Storage);}",
           "let mut stage = staging::Stage::create(directory, staging::CATALOG).map_err(unavailable)?;",
           "let result = stage.file.write_all(&bytes).and_then(|()| stage.file.sync_all()).and_then(|()| fs::rename(&stage.path, directory.join(name)));",
           "if result.is_err() {let _ = fs::remove_file(stage.path); return Err(Stop::Storage);}",
           "#[cfg(unix)] File::open(directory).and_then(|file| file.sync_all()).map_err(unavailable)?; Ok(())", adjacent=True, final=True)
    follow(budget, "journal", "-> Result<Journal, Stop> { let Some(sealed) = read::<Option<Sealed>>(directory, JOURNAL, MAX_BYTES)? else {",
           "if directory.join(JOURNAL).try_exists().map_err(unavailable)? || directory.join(KEY).try_exists().map_err(unavailable)? "
           "{return Err(Stop::Storage);} return Ok(Journal::default()); };",
           "hmac::verify(&key(directory)?, &sealed.journal.bytes()?, &sealed.tag).map_err(|_| Stop::Storage)?; let rows = &sealed.journal.rows;",
           "if rows.len() > MAX_ROWS || sealed.journal.pending.len() > 2 || (!sealed.journal.pending.is_empty() && !rows.last().is_some_and(|row| {"
           "row.owner_key.is_some() && row.finished_ms.is_none() && row.in_flight as usize == sealed.journal.pending.len()}))",
           "|| rows.iter().any(|row| {!valid_id(&row.id) || row.probes.len() > MAX_CALLS as usize || row.attempts > MAX_CALLS "
           "|| row.source_checks.is_some_and(|checks| {row.discovery.is_none() || checks > row.limits.max_attempts || checks > MAX_CALLS}) "
           "|| row.in_flight > 2 || row.proposals.len() > 8 || row.started_ms > now()}) {return Err(Stop::Storage);} Ok(sealed.journal)",
           adjacent=True, final=True)
    follow(budget, "Task::admit", "-> Result<(Ticket, Summary), Stop> {self.reserve_inner(data, limits, cancellation, guard, prior, None)", final=True)
    follow(budget, "Task::reserve_inner", "-> Result<(Ticket, Summary), Stop> {let start = Instant::now(); let limits = self.limits(limits)?; "
           "if cancellation.is_cancelled() {return Err(Stop::Cancelled);} Self::check_pressure(None, Duration::ZERO)?;",
           "let Locked {directory, owner, control: _control, mut state} = Locked::acquire(data, self, guard)?; "
           "let owner_key = guard.map(Owner::key); let rows = &mut state.rows; recover(&directory, rows)?;",
           "let started_ms = now(); rows.retain(|row| row.started_ms >= started_ms - 7 * DAY);",
           "if discovery.is_some() && rows.iter().any(|row| row.repository == self.repository() && row.discovery == discovery) {return Err(Stop::RepeatedOwner);}",
           "if owner_key.is_some() && rows.iter().any(|row| row.owner_key == owner_key) {return Err(Stop::RepeatedOwner);}",
           "while rows.len() >= MAX_ROWS {if rows[0].started_ms >= started_ms - DAY {return Err(Stop::Busy);} rows.remove(0);}",
           "state.retain_history(); if let Some(supplied) = prior && state.histories.get(self.repository()).and_then(|history| history.prior(self, limits))"
           ".as_ref() != Some(supplied) {return Err(Stop::InvalidPrior);}",
           "let rows = &mut state.rows; let charged = |row: &&Summary| row.started_ms >= started_ms - DAY; let daily = rows.iter().filter(charged); "
           "let scoped = daily.clone().filter(|row| row.repository == self.repository());",
           "for (entries, scale) in [(daily.collect::<Vec<_>>(), 2u64), (scoped.collect::<Vec<_>>(), 1)] { "
           "let mut attempts = u64::from(limits.max_attempts); let mut tokens = limits.max_tokens; let mut cost = limits.max_cost_microusd; "
           "for entry in entries {attempts += u64::from(entry.attempts) + u64::from(entry.in_flight); "
           "if entry.discovery.is_some() {attempts += u64::from(entry.source_checks.unwrap_or(entry.limits.max_attempts));} "
           "tokens = tokens.saturating_add(entry.tokens.unwrap_or(entry.reserved_tokens)); "
           "cost = cost.saturating_add(entry.cost_microusd.map_or(entry.reserved_microusd, |amount| amount.max(0) as u64));} "
           "if attempts > 64 * scale {return Err(Stop::AttemptLimit);} if tokens > 262_144 * scale {return Err(Stop::TokenLimit);} "
           "if cost > 4_000_000 * scale {return Err(Stop::SpendLimit);}}",
           'let id = platform::identifier("htr_").map_err(unavailable)?;',
           "let ticket = Ticket {_owner: owner, directory, id: id.clone(), cancellation: cancellation.clone(), start, "
           "deadline: start + Duration::from_millis(limits.max_latency_ms)}; ticket.checkpoint()?; let row = Summary {id, "
           "repository: self.repository().to_owned(), task_id: self.id().to_owned(), held_out_id: self.held_out_id().to_owned(), snapshot: digest(self.revision()),",
           "graph_key: self.graph.clone(), model_key: String::new(), tool_key: String::new(), prior_revision: None, canary_revision: None, prior_changed_order: false, "
           "evidence_revision: None, decision: None, discovery, source_checks: None, cancellation_requested: false, recovered: false, limits, started_ms, finished_ms: None, stop: None, "
           "guidance: Vec::new(), proposals: Vec::new(), probes: Vec::new(), attempts: 0, tokens: Some(0), cost_microusd: Some(0), in_flight: 0, "
           "reserved_tokens: 0, reserved_microusd: 0, elapsed_ms: 0, depth: 0, max_in_flight: 0,",
           "held_out_fresh: !rows.iter().any(|r| {r.repository == self.repository() && (r.attempts != 0 || r.in_flight != 0) "
           "&& [self.id(), self.held_out_id()].iter().any(|id| r.held_out_id == *id || r.task_id == *id)}),",
           "incumbent_retained: true, owner_key}; rows.push(row.clone()); state.write(&ticket.directory)?; Ok((ticket, row))", adjacent=True, final=True)
    follow(budget, "Ticket::reserve_batch", "-> Result<(), Stop> { if pending.is_empty() || pending.len() > summary.limits.max_concurrency as usize "
           "{return Err(Stop::ConcurrencyLimit);} if summary.owner_key.is_none() || summary.in_flight != 0 {return Err(Stop::Scope);}",
           "let count = pending.len() as u32; if summary.attempts + count > summary.limits.max_attempts {return Err(Stop::AttemptLimit);}",
           "let mut reservation = summary.clone(); reservation.in_flight = count; reservation.max_in_flight = reservation.max_in_flight.max(count);",
           "reservation.reserved_tokens = summary.tokens.ok_or(Stop::MissingUsage)?; "
           "reservation.reserved_microusd = summary.cost_microusd.ok_or(Stop::MissingUsage)?.max(0) as u64;",
           "for slot in &pending {reservation.reserved_tokens = reservation.reserved_tokens.checked_add(slot.tokens)"
           ".filter(|n| *n <= summary.limits.max_tokens).ok_or(Stop::TokenLimit)?;",
           "reservation.reserved_microusd = reservation.reserved_microusd.checked_add(slot.cost)"
           ".filter(|n| *n <= summary.limits.max_cost_microusd).ok_or(Stop::SpendLimit)?;}",
           "self.persist(&mut reservation, false, pending).await?; *summary = reservation; Ok(())", adjacent=True, final=True)
    follow(budget, "Ticket::save", "-> Result<(), Stop> { if summary.in_flight != 0 {return Err(summary.stop.unwrap_or(Stop::MissingReceipt));} "
           "self.persist(summary, finish, Vec::new()).await", final=True)
    follow(budget, "Ticket::persist", "-> Result<(), Stop> { let ticket = self.clone(); let mut row = summary.clone();",
           "*summary = crate::exec::spawn_blocking(move || {let _control = lock(&ticket.directory, Access::Control, false)?; "
           "let mut state = journal(&ticket.directory)?;",
           "let current = state.rows.last_mut().filter(|entry| entry.id == ticket.id && entry.finished_ms.is_none()).ok_or(Stop::Stale)?;",
           "if current.owner_key != row.owner_key || (!pending.is_empty() && !state.pending.is_empty()) {return Err(Stop::Stale);}",
           "let check = ticket.checkpoint(); row.elapsed_ms = ticket.start.elapsed().as_millis() as u64;",
           "if finish {row.finished_ms = Some(now()); row.cancellation_requested = check == Err(Stop::Cancelled); "
           "row.stop = if row.cancellation_requested {Some(Stop::Cancelled)} else {row.stop.or(check.err())}; row.incumbent_retained = true;",
           "if row.stop.is_none() && let Err(reason) = state.histories.entry(row.repository.clone()).or_default().record(&mut row) "
           "{row.stop = Some(reason);}} else {check?;}",
           "state.pending = pending; *current = row.clone(); state.write(&ticket.directory)?; Ok::<_, Stop>(row) }).await.map_err(|_| Stop::Storage)??; Ok(())",
           adjacent=True, final=True)
    follow(dispatch, "Execution::execute", "row.limits.max_tokens < 2 * row.reserved_tokens.saturating_mul(5) {depth = 1;}",
           "if pending.is_empty() || row.attempts + pending.len() as u32 + 3 > row.limits.max_attempts {break;}",
           "for group in pending.chunks(row.limits.max_concurrency as usize)", "let probes = self.batch(row, &resolved, &variants).await?;")


def check_trial_probes(follow):
    dispatch = REFINEMENT + "dispatch.rs"
    recovery = REFINEMENT + "recovery.rs"
    follow(recovery, "route", '-> String {digest(&prompt_cache::canonical_json(&ObjectEncoder::new().field("model", model).field("route", route)'
           '.optional("account", &account.map(LosslessString::from)).finish()))', final=True)
    follow(recovery, "prepare_probe", "-> Result<(ycoding_schema::provider_request::Id, PendingProbe), Stop> { let id = provider_request::new_id().map_err(storage)?;",
           "let slot = PendingProbe {request: digest(id.as_lossless().as_str().ok_or(Stop::Storage)?), arm, guidance: guidance.to_vec(),",
           "route: route(&resolved.selection, &resolved.model.route.id, resolved.account_identity.as_deref()),",
           "system: prompt_cache::system_digest(&request.system), tools: prompt_cache::tool_digest(&request.tools), tokens, cost}; Ok((id, slot))",
           adjacent=True, final=True)
    follow(dispatch, "read_receipts", "-> Result<Vec<Request>, Stop> { let snapshot = store.client.snapshot().map_err(|_| Stop::Storage)?;",
           "if history::latest_seq(&snapshot, id).map_err(|_| Stop::Storage)?.is_some() {return Err(Stop::Scope);}",
           "requests(&snapshot, id.as_lossless(), IndexOrder::Ascending, None, limit).map(|entries| entries.into_iter().map(|entry| entry.record).collect())"
           ".map_err(|_| Stop::Storage)", adjacent=True, final=True)
    follow(dispatch, "Execution::batch", "-> Result<Vec<Probe>, Stop> { self.check(resolved).await?; "
           "if variants.is_empty() || variants.len() > row.limits.max_concurrency as usize {return Err(Stop::ConcurrencyLimit);}",
           "if self.runtime.generation.active() != 0 {return Err(Stop::Busy);} route_quota(self.runtime.quota, &resolved.selection)?;",
           "let mut prepared = Vec::new(); let mut pending = Vec::new(); for (index, variant) in variants.iter().enumerate() {",
           "let build = if variant.held_out() {&self.task.held_out} else {&self.task.primary}; let system = variant.system(row.limits)?;",
           "let mut request = helper::request(&self.owner, resolved, vec![system.as_str().into()], vec![llm::Message::user(build.input.clone())]);",
           'let namespace = digest(&format!("{}:{}:{}", row.id, row.attempts, index)); isolate(&mut request, &namespace);',
           "let (tokens, cost) = cap(&mut request, resolved)?; let (id, slot) = prepare_probe(variant.arm, &variant.guidance, resolved, &request, tokens, cost)?;",
           "pending.push(slot); prepared.push((variant, request, id));} self.ticket.reserve_batch(row, pending.clone()).await?;",
           "let cancellation = Cancellation::default(); let collect = join_all(prepared.into_iter().map(|(variant, request, id)| "
           "{self.probe(variant, request, resolved, &cancellation, id)}));",
           "let mut collect = std::pin::pin!(collect.fuse()); let (observed, interrupted) = futures_util::select_biased! {"
           "reason = self.controlled().fuse() => {cancellation.cancel(); (collect.await, Some(reason))}, observed = collect.as_mut() => (observed, None)};",
           "let store = self.runtime.store.clone(); let session = self.owner.id.clone(); let offset = row.probes.len(); let total = offset + observed.len();",
           "let receipts = exec::spawn_read_blocking(move || read_receipts(&store, &session, total + 1)).await.map_err(|_| Stop::Storage)??;",
           "let mut unmatched = unmatched(row, receipts)?; let mut reason = interrupted; for (slot, result) in pending.iter().zip(observed) {",
           "let Some(entry) = slot.take(&mut unmatched, &self.owner.id, &self.agent.id)? else "
           "{reason = reason.or(result.probe.stop).or(Some(Stop::MissingReceipt)); continue;};",
           "reason = reason.or(settle(row, result.probe, &entry, Some(result.sent))?);} if let Some(reason) = reason {return Err(reason);}",
           "if !unmatched.is_empty() || row.in_flight != 0 {return Err(Stop::MissingReceipt);}",
           "if row.tokens.is_none_or(|value| value > row.reserved_tokens) {return Err(Stop::TokenLimit);}",
           "if row.cost_microusd.is_none_or(|value| value > row.reserved_microusd as i64) {return Err(Stop::SpendLimit);}",
           "self.ticket.save(row, false).await?; Ok(row.probes[offset..].to_vec())", adjacent=True, final=True)
    follow(dispatch, "Execution::probe", "request_id: provider_request::Id) -> Observation {let start = Instant::now(); let refusal = Arc::new(OnceLock::new());",
           "let check = self.before_send(resolved, cancellation, refusal.clone()); let handoff = Handoff::new(false, Some(check));",
           "let output = helper::stream_observed_with_id(self.runtime.store, self.runtime.executor, helper::StreamInput {generation: self.runtime.generation, "
           'clock: &self.clock, session: &self.owner, resolved, agent: &self.agent, source: "harness-probe", input_id: None, request, cancellation, '
           "byte_limit: Some(ANSWER_BYTES), require_stop: true, attribution: Attribution::Unanchored}, false, handoff.clone(), Some(self.ticket.deadline), request_id).await;",
           "let trace = handoff.state(); let build = if variant.held_out() {&self.task.held_out} else {&self.task.primary};",
           "let (verified, stop) = match output {_ if refusal.get().is_some() => (None, refusal.get().copied()), "
           "Ok(reply) if reply.cancelled => (None, Some(Stop::Cancelled)), Ok(reply) if reply.timed_out => (None, Some(Stop::TimeLimit)),",
           "Ok(reply) if !reply.failed && reply.finished && trace.sends == 1 && trace.confirmed && !trace.rejected && !reply.too_large "
           "&& !reply.saw_tool_call && reply.finish_reason == Some(llm::FinishReason::Stop) => {let artifact = reply.text.to_utf8().unwrap_or_default(); "
           "(Some(build.verify(&artifact)), None)} _ => (None, Some(Stop::ProviderFailed))};",
           "Observation {sent: trace.sends, probe: Probe {arm: variant.arm, guidance: variant.guidance.clone(), verified, receipt: None, attempts: 0, "
           "tokens: None, cost_microusd: None, elapsed_ms: Some(start.elapsed().as_millis() as u64), stop}}", adjacent=True, final=True)


def check_trial_helper(sources, follow, errors):
    helper = CORE + "tools/policy/helper.rs"
    requests = CORE + "session/provider_request.rs"
    follow(helper, "stream_observed", "-> Result<Streamed, String> { let request_id = crate::session::provider_request::new_id().map_err(|error| error.to_string())?;",
           "stream_observed_with_id(store, executor, input, allow_tool_calls, handoff, deadline, request_id).await", adjacent=True, final=True)
    follow(helper, "stream_observed_with_id", "request_id: ycoding_schema::provider_request::Id) -> Result<Streamed, String> { "
           "use crate::session::{compaction_gate, prompt_cache, provider_request}; let input_tokens = compaction_gate::estimated_provider_input_tokens(&input.request);",
           "input.request.fit_output(input_tokens).map_err(|error| error.to_string())?; input.request.id = Some(request_id.as_lossless().clone());",
           "let begin = provider_request::Begin {session: input.session.id.clone(), model: input.resolved.selection.clone(), "
           "route_id: input.request.model.route.id.clone(), connection_identity_digest: input.resolved.account_identity.clone(),",
           "prompt_cache_key: prompt_cache::namespace(&prompt_cache::Namespace {scope: None, project_id: input.session.project_id.as_lossless().clone(), "
           "directory: input.session.location.directory.as_lossless().clone(), workspace_id: input.session.location.workspace_id.as_ref().map(|id| id.as_lossless().clone()), "
           "provider_id: input.resolved.selection.provider_id.0.clone(), model_id: input.resolved.selection.id.clone(), account_identity_digest: input.resolved.account_identity.as_deref()}),",
           "system_digest: prompt_cache::system_digest(&input.request.system), tool_digest: prompt_cache::tool_digest(&input.request.tools)};",
           "let pending = store.begin_provider_request_attributed_with_id(&begin, request_id, input.attribution.clone()).await.map_err(|error| error.to_string())?;",
           "let settlement = input.metering(store).start(begin, pending, Some(handoff.clone())); "
           "consume_inner(&input, settlement, executor.stream_observed(&input.request, handoff), allow_tool_calls, deadline).await", adjacent=True, final=True)
    follow(helper, "Metering::start", "-> Settlement<'a, S> {let clock = self.clock.clone(); let mut meter = self.generation.start(begin.session.clone(), "
           "pending.id.clone(), 1, begin.model.clone(), std::sync::Arc::new(move || clock.nanos())); meter.waiting(self.clock.nanos()); "
           "Settlement {input: self, begin, active: Some((pending, meter)), handoff,")
    follow(helper, "consume_inner", "futures_util::select_biased! { _ = input.cancellation.cancelled().fuse() => result.cancelled = true, "
           "_ = expired.fuse() => result.timed_out = true, _ = reading.fuse() => {}}",
           "let outcome = if result.cancelled {Outcome::Cancelled} else if result.timed_out || result.failed || !result.finished || result.too_large "
           "{Outcome::Failed} else {Outcome::Completed}; (result.tokens, result.reported_usage) = settlement.finish(outcome).await?; Ok(result)", final=True)
    follow(helper, "Settlement::finish", "self.submit(outcome)?.await.map_err(|error| error.to_string())?;")
    follow(helper, "Settlement::submit", 'let (pending, mut meter) = self.active.take().expect("helper settlement is submitted once");',
           "let attempts = self.handoff.as_ref().map_or(1, |trace| trace.state().sends);",
           'let (pending, kind) = match &self.handoff {Some(_) => (pending.with_usage(self.totals), "session.provider.request.recorded.3"), '
           'None => (pending, "session.provider.request.recorded.2")}; let request_id = pending.id.as_lossless().to_utf8().unwrap_or_default(); '
           'let source = self.input.source; let now = self.input.clock.now(); let tokens = self.totals.tokens(); let session = &self.begin.session;',
           "let fields = provider_request::recorded_fields(&self.begin, &pending, &provider_request::Completion {outcome, source, agent: self.input.agent,",
           "aggregate_id: session.as_lossless().clone(), type_: kind.into(), created: now, data: JsonValue::Object(fields)",
           "self.input.store.client.submit_owned(move |tx|", "projector::append(tx, &request)?;")
    follow(requests, "Service::begin_provider_request_attributed_with_id", "-> Result<Pending, Error> {self.begin_provider_request_with_pending_id(begin, id, attribution).await", final=True)
    follow(requests, "Service::begin_provider_request_with_pending_id", "let (id, request, default_invalidation, instruction_reset) = self.client.submit(move |tx|",
           "Ok((id, request, if reset_since_previous", "Ok(Pending {exposure: Default::default(), final_context: None, usage: None, "
           "_activity: Arc::new(usage_activity::request(&self.client, session, usage_anchor.clone())), id, request, usage_anchor, default_invalidation, instruction_reset})", final=True)
    follow(requests, "recorded_fields", "request_fields(begin, &pending.id, pending.request, completion)")
    follow(requests, "request_fields", 'ObjectEncoder::new().field("id", id)', '.field("source", completion.source).field("agent", completion.agent).field("model", &begin.model)')
    follow(requests, "apply", 'let id: LosslessString = object.field("id").map_err(record_error)?;',
           "RequestTable::insert(tx, &Request {id: id.clone(), session_id: session_id.clone(),",
           "source: source.clone(), agent: agent.clone(), model: model_document.clone(),")
    for path, symbol, expected in (
        (helper, "Settlement::submit", {"pending": 0, "attempts": 1, "source": 1, "session": 1}),
        (requests, "Service::begin_provider_request_with_pending_id", {"id": 0, "session": 1}),
        (requests, "apply", {"id": 1, "session_id": 0, "source": 1, "agent": 1, "attempts": 1}),
    ):
        body = publication_method(sources[path], symbol)
        for name, count in expected.items():
            if len(re.findall(r"let(?:mut)?" + name + "[:=]", body)) != count:
                errors.append(f"shadowed trial receipt identity: {path}#{symbol} {name}")


def check_trial_receipts(follow):
    recovery = REFINEMENT + "recovery.rs"
    follow(recovery, "take_receipt", "-> Result<Option<Request>, Stop> { let mut matches = entries.iter().enumerate()"
           ".filter(|(_, entry)| entry.id.as_str().is_some_and(|id| digest(id) == expected));",
           "let Some((index, _)) = matches.next() else {return Ok(None);}; if matches.next().is_some() {return Err(Stop::MissingReceipt);}",
           "Ok(Some(entries.swap_remove(index)))", adjacent=True, final=True)
    follow(recovery, "unmatched", "-> Result<Vec<Request>, Stop> {for probe in &row.probes {let id = probe.receipt.as_deref().ok_or(Stop::MissingReceipt)?;",
           "let entry = take_receipt(&mut entries, id)?.ok_or(Stop::MissingReceipt)?;",
           'if entry.attempts != i64::from(probe.attempts) || entry.source.as_str() != Some("harness-probe") {return Err(Stop::MissingReceipt);}} Ok(entries)',
           adjacent=True, final=True)
    follow(recovery, "PendingProbe::take", "-> Result<Option<Request>, Stop> {let entry = take_receipt(entries, &self.request)?;",
           "if entry.as_ref().is_some_and(|entry| !self.matches(entry, id, agent)) {return Err(Stop::MissingReceipt);} Ok(entry)", adjacent=True, final=True)
    follow(recovery, "PendingProbe::matches", '-> bool {entry.source.as_str() == Some("harness-probe") && &entry.session_id == id.as_lossless() && &entry.agent == agent',
           "&& entry.input_id.is_none() && entry.assistant_message_id.is_none() && entry.usage_anchor.is_none()",
           "&& entry.system_digest.as_str() == Some(self.system.as_str()) && entry.tool_digest.as_str() == Some(self.tools.as_str())",
           "&& entry.route_id.as_str().is_some_and(|route_id| {let account = entry.connection_identity_digest.as_ref().map(LosslessString::as_str); "
           "account != Some(None) && entry.model.domain().is_ok_and(|model| route(&model, route_id, account.flatten()) == self.route)})",
           "&& entry.measurement().is_some_and(|v| v.version == 2) && (0..=1).contains(&entry.attempts)", adjacent=True, final=True)
    follow(REFINEMENT + "dispatch.rs", "token_count", "-> Option<u64> {let tokens = receipt.tokens.domain().ok()?; "
           "[tokens.input, tokens.output, tokens.reasoning, tokens.cache.read, tokens.cache.write].into_iter().try_fold(0u64, |sum, amount| {"
           "let count = amount.get(); if count < 0.0 || count.fract() != 0.0 {return None;} sum.checked_add(count as u64)})", final=True)
    follow(recovery, "settle", "-> Result<Option<Stop>, Stop> {probe.receipt = entry.id.as_str().map(digest); "
           "probe.attempts = u32::try_from(entry.attempts).map_err(|_| Stop::MissingReceipt)?; let v = entry.measurement().ok_or(Stop::MissingReceipt)?;",
           "if entry.usage_reported == Some(1) && v.reported_attempts == 1 {probe.tokens = token_count(entry); "
           "if v.priced_attempts == 1 && v.known_cost == entry.cost {probe.cost_microusd = entry.cost.filter(|v| v.is_finite() && *v >= 0.0)"
           ".map(|v| (v * 1_000_000.0).ceil() as i64);}}",
           'let outcome = entry.outcome.as_ref().and_then(LosslessString::as_str); if outcome != Some("completed") {probe.verified = None; '
           'probe.stop.get_or_insert(if outcome == Some("cancelled") {Stop::Cancelled} else {Stop::ProviderFailed});}',
           "if sent.is_none() {probe.verified = None; probe.stop.get_or_insert(Stop::Interrupted);} "
           "else if probe.attempts != 1 || probe.receipt.is_none() || sent != Some(probe.attempts) {probe.verified = None; probe.stop.get_or_insert(Stop::MissingReceipt);}",
           "if probe.tokens.is_none() || probe.cost_microusd.is_none() {probe.stop.get_or_insert(Stop::MissingUsage);}",
           "row.in_flight = row.in_flight.checked_sub(1).ok_or(Stop::MissingReceipt)?; row.attempts = row.attempts.saturating_add(probe.attempts);",
           *(f"row.{field} = row.{field}.zip(probe.{field}).and_then(|(a,b)| a.checked_add(b));" for field in ("tokens", "cost_microusd")),
           "let reason = probe.stop; row.probes.push(probe); Ok(reason)", adjacent=True, final=True)


def check_trial_locks(sources, follow, errors):
    budget = REFINEMENT + "budget.rs"
    for name, file in (("OWNER", "owner.lock"), ("CONTROL", "control.lock")):
        if declaration_body(sources[budget], f"const {name}: &str = ", ";") != f'"{file}"':
            errors.append(f"unavailable trial lease: {budget}#{name}")
    follow(budget, "read", "let meta = file.metadata().map_err(unavailable)?; if !meta.is_file() || !private(&meta) || meta.len() > max {return Err(Stop::Storage);}",
           "let mut bytes = Vec::new(); file.take(max + 1).read_to_end(&mut bytes).map_err(unavailable)?; "
           "if bytes.len() as u64 != meta.len() {return Err(Stop::Storage);} serde_json::from_slice(&bytes).map_err(|_| Stop::Storage)", adjacent=True, final=True)
    follow(budget, "cancel", "let _control = lock(&directory, Access::Control, false)?; match lock(&directory, Access::Inspect, false) "
           "{Ok(_) => return Ok(false), Err(Stop::Busy) => {} Err(stop) => return Err(stop)}",
           "if !journal(&directory)?.rows.last().is_some_and(|row| row.id == id && row.finished_ms.is_none()) {return Ok(false);} "
           "if !cancelled(&directory, id)? {write(&directory, CANCEL, id)?;} Ok(true)", adjacent=True, final=True)
    follow(budget, "rollback", "let _control = lock(&directory, Access::Control, false)?; let _owner = lock(&directory, Access::Inspect, false)?; "
           "let mut state = journal(&directory)?; if state.rows.iter().any(|row| row.owner_key.is_some() && row.finished_ms.is_none()) {return Err(Stop::Busy);}",
           "history.rollback(expected_revision)?; let view = history.view(); state.write(&directory)?; Ok(view)", final=True)
    follow(budget, "lock", "-> Result<Lease, Stop> { let name = match access { Access::Inspect | Access::Owner => OWNER, "
           "Access::Control | Access::TryControl => CONTROL}; let mut options = File::options();",
           "options.create(create).read(true).write(!matches!(access, Access::Inspect)).truncate(false);",
           "#[cfg(unix)] {use std::os::unix::fs::OpenOptionsExt; options.mode(0o600).custom_flags(staging::unix::FLAGS);}",
           "let file = options.open(directory.join(name)).map_err(unavailable)?; let meta = file.metadata().map_err(unavailable)?; "
           "if !meta.is_file() || !private(&meta) {return Err(Stop::Storage);}",
           "let result = match access {Access::Inspect => file.try_lock_shared(), Access::Owner | Access::TryControl => file.try_lock(), "
           "Access::Control => {file.lock().map_err(unavailable)?; return Ok(Lease(file));}};",
           "result.map_err(|e| match e {fs::TryLockError::WouldBlock => Stop::Busy, fs::TryLockError::Error(_) => Stop::Storage})?; Ok(Lease(file))",
           adjacent=True, final=True)
    follow(budget, "Locked::acquire", "-> Result<Self, Stop> { let data = data.canonicalize().map_err(unavailable)?; "
           "if data.starts_with(&task.root) {return Err(Stop::UnsafeInput);} let directory = data.join(DIRECTORY);",
           "if guard.is_none() {ycoding_crash::ensure_private_directory(&directory).map_err(unavailable)?;} if existing(&data)?.is_none() {return Err(Stop::Storage);}",
           "let initialize = guard.is_none() && !directory.join(KEY).try_exists().map_err(unavailable)? && !directory.join(JOURNAL).try_exists().map_err(unavailable)?;",
           "let control = lock(&directory, Access::TryControl, initialize)?; let owner = match guard {Some(guard) => guard.lease(&directory, task)?, "
           "None => Arc::new(lock(&directory, Access::Owner, initialize)?)}; let state = journal(&directory)?;",
           "if state.rows.iter().any(|row| row.owner_key.is_some() && row.finished_ms.is_none()) {return Err(Stop::Busy);}",
           "if !directory.join(KEY).try_exists().map_err(unavailable)? {if !initialize {return Err(Stop::Storage);} "
           "write(&directory, KEY, platform::random::<32>().map_err(unavailable)?)?; Journal::default().write(&directory)?;}",
           "Ok(Self {directory, owner, control, state})", adjacent=True, final=True)
    follow(budget, "Locked::interrupted", "-> Result<Self, Stop> { let data = data.canonicalize().map_err(|_| Stop::Scope)?; "
           "let directory = existing(&data)?.ok_or(Stop::Scope)?;",
           "let control = lock(&directory, Access::TryControl, false)?; let owner = Arc::new(lock(&directory, Access::Owner, false)?);",
           "let state = journal(&directory)?; Ok(Self {directory, owner, control, state})", adjacent=True, final=True)


def check_trial_owner(sources, follow, errors):
    module = CORE + "session/refinement.rs"
    recovery = REFINEMENT + "recovery.rs"
    dispatch = REFINEMENT + "dispatch.rs"
    for declaration in ("mod recovery;", "pub use recovery::{Owner, begin_owner, recover};"):
        matches = list(re.finditer(r"(?m)^" + re.escape(declaration) + "$", sources[module]))
        if len(matches) != 1 or re.search(r"#\[cfg\([^\n]*\)\]\s*$", sources[module][:matches[0].start()]):
            errors.append(f"unreachable trial recovery: {module}#{declaration}")
    follow(recovery, "Marker::new", "let fields = ObjectDecoder::new(&event.data, &path).map_err(|_| Stop::Scope)?;",
           'let id: session::Id = fields.field("sessionID").map_err(|_| Stop::Scope)?; let location: location::Ref = fields.field("location").map_err(|_| Stop::Scope)?;',
           'let rules: permission::Ruleset = fields.field("permissionCeiling").map_err(|_| Stop::Scope)?; '
           'let directory = location.directory.as_lossless().as_str().ok_or(Stop::Scope)?;',
           'if id.as_lossless() != &event.aggregate_id || event.type_.as_str() != Some("session.created.2") '
           '|| fields.field::<session::Scope>("scope") != Ok(session::Scope::Bound) || fields.optional::<session::Id>("parentID") != Ok(None)',
           '|| fields.field::<LosslessString>("title") != Ok("Harness² local refinement".into()) || fields.field::<f64>("created") != Ok(event.created as f64) '
           '|| fields.field::<model::Ref>("model").is_err() || fields.field::<LosslessString>("agent").is_err()',
           '|| !matches!(rules.as_slice(), [rule] if rule.action.as_str() == Some("*") && rule.resource.as_str() == Some("*") && rule.effect.0.as_str() == Some("deny"))',
           "|| std::fs::canonicalize(directory).map_err(|_| Stop::Scope)? != task.root {return Err(Stop::Scope);}",
           "Ok(Self {session: event.aggregate_id.as_str().ok_or(Stop::Scope)?.to_owned(), creation: event.id.as_str().ok_or(Stop::Scope)?.to_owned(), "
           "created: event.created, payload: digest(&prompt_cache::canonical_json(&event.data)), repository: task.repository().to_owned(), "
           "task: task.id().to_owned(), revision: digest(task.revision()), previous: locked.state.rows.last().map(|r| r.id.clone())})", adjacent=True, final=True)
    follow(recovery, "Marker::bytes", "let db = client.metadata(); serde_json::to_vec(&(OWNER, db.database_identity, db.generation, "
           "directory.as_os_str().as_encoded_bytes(), self)).map_err(|_| Stop::Storage)", final=True)
    follow(recovery, "Marker::seal", "let tag = hmac::sign(&budget::key(directory)?, &self.bytes(client, directory)?); "
           "serde_json::to_string(&(self, tag.as_ref())).map_err(|_| Stop::Storage)", final=True)
    follow(recovery, "Marker::open", "let (marker, tag): (Self, [u8; 32]) = serde_json::from_str(value).map_err(|_| Stop::Storage)?; "
           "hmac::verify(&budget::key(directory)?, &marker.bytes(client, directory)?, &tag).map_err(|_| Stop::Scope)?; Ok(marker)", final=True)
    follow(recovery, "begin_owner", "-> Result<Owner, Stop> {Task::check_pressure(Some(store), Duration::ZERO)?; "
           "let data = data.to_owned(); let task = task.clone(); let event = event.clone(); let client = store.client.clone();",
           "let (owner, control) = exec::spawn_blocking(move || {let locked = Locked::acquire(&data, &task, None)?; "
           "let marker = Marker::new(&event, &task, &locked)?; let sealed = marker.seal(&client, &locked.directory)?;",
           "Ok::<_, Stop>((Owner {marker: Arc::new(marker), sealed: sealed.into(), client: client.downgrade(), directory: locked.directory, lease: locked.owner}, "
           "locked.control))}).await.map_err(|_| Stop::Storage)??;",
           "let claim = owner.clone(); store.client.submit(move |tx| {let _control = control; let id = key(&claim.marker.session.as_str().into());",
           "if tx.get::<KvTable>(&key(&OWNER.into()))?.is_some() {return Ok(Err(Stop::Busy));}",
           "if tx.get::<SessionTable>(&id)?.is_some() || tx.get::<SequenceTable>(&id)?.is_some() "
           "|| tx.get::<EventTable>(&key(&claim.marker.creation.as_str().into()))?.is_some() {return Ok(Err(Stop::RepeatedOwner));}",
           "set_kv(tx, &OWNER.into(), &Document::new(JsonValue::String(claim.sealed.as_ref().into()))?, claim.marker.created)?; "
           "Ok(Ok(()))}).map_err(storage)?.await.map_err(storage)??; Ok(owner)", adjacent=True, final=True)
    follow(recovery, "Owner::key", "-> String {digest(&self.sealed)", final=True)
    follow(recovery, "Owner::lease", "-> Result<Arc<Lease>, Stop> {if self.directory != directory || self.marker.task != task.id() "
           "|| self.marker.repository != task.repository() || self.marker.revision != digest(task.revision()) {return Err(Stop::Scope);} Ok(self.lease.clone())", final=True)
    follow(recovery, "Owner::check", "-> Result<(), Stop> {if !self.client.refers_to(client) || id.as_lossless().as_str() != Some(self.marker.session.as_str()) "
           "{return Err(Stop::Scope);} let mut snapshot = client.snapshot().map_err(storage)?;",
           "let state = State::read(&mut snapshot, id, &self.sealed).map_err(storage)?; state.validate(&self.marker)?; "
           "state.session.is_some().then_some(()).ok_or(Stop::Scope)", adjacent=True, final=True)
    follow(dispatch, "run", "-> Result<Report, Stop> {let limits = task.limits(limits)?; if cancellation.is_cancelled() {return Err(Stop::Cancelled);}",
           "if in_decision_call() || runtime.models.standalone.is_some() || !runtime.models.store.client.downgrade().refers_to(&runtime.store.client) "
           "|| runtime.data != runtime.configuration.roots().data.as_path() {return Err(Stop::Scope);}",
           "let current = owner(runtime.store, runtime.session)?; let selected = current.model.as_ref().ok_or(Stop::ModelUnavailable)?; "
           "if runtime.models.models.catalog().uses_antigravity_cli(selected) {return Err(Stop::UnsupportedRoute);} route_quota(runtime.quota, selected)?;",
           "let prior = prior.filter(|_| limits.recall_limit != 0); let mut agent = agent::empty(current.agent.clone().unwrap_or_else(|| agent::DEFAULT_ID.into())); "
           'agent.model = current.model.clone(); agent.permissions = vec![permission::Rule {action: "*".into(), resource: "*".into(), effect: permission::Effect("deny".into())}];',
           "if current.permission_ceiling.as_ref() != Some(&agent.permissions) || current.agent.as_ref() != Some(&agent.id) "
           "|| runtime.models.models.catalog().configured_default() != Some(selected) {return Err(Stop::Scope);}",
           "let path = runtime.data.to_owned(); let session = current.clone(); let store = runtime.store.clone(); "
           "let runner = runtime.runner.clone(); let acting = agent.clone(); let configuration = runtime.configuration.clone(); let cancel = cancellation.clone();",
           "let guard = runtime.owner.clone(); let (task, ticket, mut row, prior) = exec::spawn_blocking(move || {",
           "let directory = session.location.directory.as_lossless().as_str().ok_or(Stop::Scope)?; "
           "if std::fs::canonicalize(directory).map_err(|_| Stop::Scope)? != task.root {return Err(Stop::Scope);}",
           "let settings = check_configuration(&configuration)?; if task.limits(settings.limits)? != limits {return Err(Stop::Stale);}",
           "if !read_receipts(&store, &session.id, 1)?.is_empty() {return Err(Stop::RepeatedOwner);} "
           "if !runner.resolves(&session, Role::Decision, &acting) {return Err(Stop::ModelUnavailable);} guard.check(&store.client, &session.id)?; "
           "let (ticket, row) = task.admit(&path, limits, &cancel, Some(&guard), prior.as_ref())?; Ok::<_, Stop>((task, Arc::new(ticket), row, prior))})"
           ".await.map_err(|_| Stop::Storage)??;",
           "let mut execution = Execution {runtime, task, prior, ticket, owner: current, agent, clock: Arc::new(runner::WallClock)};",
           "let outcome = execution.execute(&mut row).await; row.stop = outcome.err(); execution.ticket.save(&mut row, true).await?; Ok(Report(row))", adjacent=True, final=True)


def check_trial_owner_projection(follow):
    projector = CORE + "session/projector.rs"
    follow(CORE + "session/runner/ingress.rs", "Local::create", "let binding = match selection.filter(|selection| selection.profile.is_some())",
           "let resolved = self.resolve_model(&selection, &saved, inherited_binding).await?;",
           "resolved.binding} None => None}; Ok(store.create_with_binding(event, binding).await?)", final=True)
    follow(projector, "Service::create_with_binding", "let row = self.client.submit(move |tx| {if let Some(row) = tx.get::<SessionTable>(&key(&event.aggregate_id))? "
           "{return Ok(row);} append(tx, &event)?; if let Some(binding) = binding {bind_profile(tx, &event, &binding)?;}",
           'tx.get::<SessionTable>(&key(&event.aggregate_id))?.ok_or(Error::Rejected("created Session missing"))})?.await?; super::info::from_row(&row)',
           adjacent=True, final=True)
    follow(projector, "bind_profile", "-> Result<Event, Error> {append(tx, &NewEvent {id: random_event_id()?.as_lossless().clone(), "
           'aggregate_id: created.aggregate_id.clone(), created: created.created, type_: "session.profile.bound.1".into(), '
           'data: ObjectEncoder::new().field("sessionID", &created.aggregate_id).field("binding", binding).finish()})', final=True)
    follow(projector, "append", "-> Result<Event, Error> {publish_record(tx, event, None)", final=True)
    follow(projector, "publish_record", 'let appended = tables::append(tx, event, None)?; let tables::Append::Appended(event) = appended else '
           '{return Err(tx.reject(Error::Rejected("new publication did not append")));};',
           'let mut decoded = decode_record(&event, "new Session event").map_err(|error| tx.reject(error))?; '
           'if metadata.is_some() {decoded.0.metadata = metadata;} fold_decoded(tx, &event, decoded).map_err(|error| tx.reject(error))?;', adjacent=True)
    follow(projector, "fold_decoded", 'if id.as_lossless() != &event.aggregate_id',
           'Some("session.archived.2") => {let removed = object.optional::<bool>("removed").map_err(record_error)?.unwrap_or(false); '
           'row.time_archived.get_or_insert(event.created); if removed {row.time_removed.get_or_insert(event.created);}}',
           'SessionTable::put(tx, &row)?; if matches!(event.type_.as_str(), Some("session.execution.succeeded.1"',
           '_ => return super::message_updater::fold(tx, event, &decoded.0)} Ok(())', final=True)
    follow(CORE + "session/message_updater.rs", "fold", 'Some("session.profile.bound") => {let mut session = tx.get::<SessionTable>(&key(&event.aggregate_id))?'
           '.ok_or(Error::Rejected("Session not found"))?; let binding: Option<ycoding_schema::session_event::ProfileBinding> = '
           'object.optional("binding").map_err(record_error)?; session.profile_binding = binding.as_ref().map(Document::from_domain).transpose()?; '
           'SessionTable::put(tx, &session)}')


def check_trial_state(follow):
    recovery = REFINEMENT + "recovery.rs"
    follow(recovery, "Commit::get", "-> Result<Option<T::Record>, Error> {self.0.get::<T>(key)", final=True)
    follow(recovery, "Commit::range", "-> Result<Vec<IndexEntry<T::Record>>, Error> {self.0.index_range::<T>(index, query)", final=True)
    follow(recovery, "State::read", "-> Result<Self, Error> {let prefix = key(id.as_lossless()); let query = |limit| IndexQuery {"
           "lower: Bound::Unbounded, upper: Bound::Unbounded, prefix: Some(&prefix), order: IndexOrder::Ascending, after: None, limit};",
           "let marker = reader.get::<KvTable>(&key(&OWNER.into()))?.ok_or(Error::Rejected(FOREIGN))?; "
           "if !matches!(marker.value.value(), JsonValue::String(v) if v.as_str() == Some(sealed)) || reader.get::<TaskTable>(&prefix)?.is_some()",
           *(f"|| !reader.range::<{table}>({index}, query(1))?.is_empty()" for table, index in (
               ("PendingTable", "PENDING_ORDER"), ("SessionTable", '"session_parent_idx"'), ("GroupTable", '"coordination_group_master_idx"'),
               ("MemberTable", '"coordination_member_session_idx"'),
           )),
           "{return Err(Error::Rejected(FOREIGN));} let session = reader.get::<SessionTable>(&prefix)?; let sequence = reader.get::<SequenceTable>(&prefix)?;",
           "if session.is_some() != sequence.is_some() || sequence.as_ref().is_some_and(|seq| {seq.owner_id.is_some() "
           "|| !(0..=i64::from(MAX_CALLS) + 1).contains(&seq.seq)}) {return Err(Error::Rejected(FOREIGN));}",
           'let events = reader.range::<EventTable>("event_aggregate_seq_idx", query(MAX_CALLS as usize + 3))?.into_iter().map(|entry| entry.record).collect::<Vec<_>>();',
           "if events.len() != sequence.map_or(0, |seq| seq.seq as usize + 1) {return Err(Error::Rejected(FOREIGN));}",
           "let receipts = reader.range::<RequestTable>(provider_request::REQUEST_ORDER, query(MAX_CALLS as usize + 1))?.into_iter().map(|entry| entry.record).collect(); "
           "Ok(Self {session, events, receipts})", adjacent=True, final=True)
    follow(recovery, "State::validate", "-> Result<(), Stop> {let Some(session) = &self.session else {return self.receipts.is_empty().then_some(()).ok_or(Stop::Scope);};",
           "let owner = info::from_row(session).map_err(storage)?; let created = self.events.first().ok_or(Stop::Scope)?;",
           'let expected = ObjectEncoder::new().field("sessionID", &owner.id).field("projectID", &owner.project_id).field("scope", &owner.scope)'
           '.field("location", &owner.location).optional("agent", &owner.agent).optional("model", &owner.model).optional("permissionCeiling", &owner.permission_ceiling)'
           '.field("title", &owner.title).field("created", &(session.time_created as f64)).finish();',
           'if created.id.as_str() != Some(marker.creation.as_str()) || created.created != marker.created || created.type_.as_str() != Some("session.created.2") '
           '|| created.data != expected || digest(&prompt_cache::canonical_json(&expected)) != marker.payload',
           *(f"|| session.{field}.is_some()" for field in ("parent_id", "fork_session_id", "revert", "time_archived", "time_removed", "time_pinned",
                                                          "time_suspended", "autonomy", "origin")),
           "{return Err(Stop::Scope);} let mut events = self.events.iter().skip(1); if let Some(binding) = &session.profile_binding {",
           'let event = events.next().ok_or(Stop::Scope)?; if event.type_.as_str() != Some("session.profile.bound.1") || event.created != marker.created '
           '|| event.data != ObjectEncoder::new().field("sessionID", &session.id).field("binding", binding.value()).finish() {return Err(Stop::Scope);}}',
           'let mut seen = std::collections::BTreeSet::new(); for event in events {if event.type_.as_str() != Some("session.provider.request.recorded.3") '
           '{return Err(Stop::Scope);} let JsonValue::Object(data) = &event.data else {return Err(Stop::MissingReceipt);};',
           'let Some(JsonValue::String(id)) = data.get(&"id".into()) else {return Err(Stop::MissingReceipt);};',
           'if !seen.insert(id) || !self.receipts.iter().any(|entry| {&entry.id == id && entry.source.as_str() == Some("harness-probe") '
           '&& entry.session_id == session.id && Some(&entry.agent) == session.agent.as_ref() && Some(&entry.model) == session.model.as_ref()}) '
           '{return Err(Stop::MissingReceipt);}}',
           "if seen.len() != self.receipts.len() {return Err(Stop::MissingReceipt);} Ok(())", adjacent=True, final=True)


def check_trial_reconciliation(follow):
    recovery = REFINEMENT + "recovery.rs"
    lifecycle = CORE + "session/lifecycle.rs"
    follow(recovery, "reconcile", "-> Result<bool, Stop> { let journal = &mut locked.state; "
           "let Some(row) = journal.rows.last_mut().filter(|row| row.owner_key.as_deref() == Some(owner)) else {",
           "if journal.rows.last().map(|row| &row.id) != marker.previous.as_ref() || !state.receipts.is_empty() || !journal.pending.is_empty() "
           "{return Err(Stop::Scope);} return Ok(false);};",
           "let session = state.session.as_ref().ok_or(Stop::Scope)?; if row.repository != marker.repository || row.task_id != marker.task "
           "|| row.snapshot != marker.revision {return Err(Stop::Scope);}",
           "let agent = session.agent.as_ref().ok_or(Stop::Scope)?; let mut entries = unmatched(row, state.receipts.clone())?;",
           "if row.finished_ms.is_some() {return if entries.is_empty() {Ok(false)} else {Err(Stop::MissingReceipt)};}",
           "if row.in_flight as usize != journal.pending.len() {return Err(Stop::MissingReceipt);} let mut cancelled = false;",
           "for slot in journal.pending.drain(..) {let Some(entry) = slot.take(&mut entries, id, agent)? else {continue;};",
           "let probe = Probe {arm: slot.arm, guidance: slot.guidance, receipt: None, attempts: 0, verified: None, tokens: None, cost_microusd: None, "
           "elapsed_ms: entry.timing.as_ref().and_then(|t| t.domain().ok()?.total_ms).map(|v| v.get() as u64), stop: None};",
           "cancelled |= settle(row, probe, &entry, None)? == Some(Stop::Cancelled);} if !entries.is_empty() {return Err(Stop::MissingReceipt);}",
           "budget::recover(&locked.directory, std::slice::from_mut(row))?; if cancelled {row.stop = Some(Stop::Cancelled);} Ok(true)", adjacent=True, final=True)
    follow(REFINEMENT + "budget.rs", "recover", "-> Result<(), Stop> {for row in rows.iter_mut().filter(|row| row.finished_ms.is_none()) {",
           "row.cancellation_requested = cancelled(directory, &row.id)?; row.recovered = true; "
           "row.stop = Some(if row.cancellation_requested {Stop::Cancelled} else {Stop::Interrupted});",
           "row.finished_ms = Some(row.started_ms.saturating_add(row.elapsed_ms as i64)); row.incumbent_retained = true; "
           "if row.in_flight != 0 {row.tokens = None; row.cost_microusd = None;}} Ok(())", adjacent=True, final=True)
    follow(recovery, "recover", "-> Result<bool, Stop> {let data = data.to_owned(); let reader = client.clone(); let prepared = exec::spawn_blocking(move || {",
           "let Some(record) = get_kv(&reader.snapshot().map_err(storage)?, &OWNER.into()).map_err(storage)? else {return Ok(None);};",
           "let JsonValue::String(value) = record.value() else {return Err(Stop::Storage);}; let sealed = value.as_str().filter(|s| s.len() <= 2048).ok_or(Stop::Storage)?;",
           "let mut locked = Locked::interrupted(&data)?; let marker = Marker::open(sealed, &reader, &locked.directory)?; "
           "let id = session::Id::new(marker.session.as_str()).map_err(|_| Stop::Scope)?;",
           "let state = State::read(&mut reader.snapshot().map_err(storage)?, &id, sealed).map_err(storage)?; state.validate(&marker)?;",
           "let activity = usage_activity::snapshot(&reader); if Execution::global().is_some_and(|current| current.is_active(&id)) "
           "|| activity.requests.iter().chain(&activity.contributors).any(|(session, _)| session == &id) {return Err(Stop::Busy);}",
           "if reconcile(&mut locked, &state, &marker, &digest(sealed), &id)? {locked.state.write(&locked.directory)?;}",
           "Ok(Some((locked.control, locked.owner, id, state, sealed.to_owned()))) }).await.map_err(|_| Stop::Storage)??;",
           "let Some((control, owner, id, state, sealed)) = prepared else {return Ok(false);};",
           "let (retired, _leases) = client.submit(move |tx| {if State::read(&mut Commit(tx), &id, &sealed)? != state {return Err(Error::Rejected(FOREIGN));}",
           "if state.session.is_some() {let event = lifecycle::workspace_removal(&id, projector::random_event_id()?.into_lossless(), now()); projector::append(tx, &event)?;}",
           "Ok((remove_kv(tx, &OWNER.into())?, (control, owner))) }).map_err(storage)?.await.map_err(storage)?; Ok(retired)", adjacent=True, final=True)
    follow(lifecycle, "workspace_removal", '-> NewEvent {NewEvent {id: event_id, aggregate_id: id.as_lossless().clone(), created, type_: "session.archived.2".into(), '
           'data: ObjectEncoder::new().field("sessionID", id).field("removed", &true).finish()}', final=True)
    follow(lifecycle, "Service::change_when", "Change::RemoveFromWorkspace if row.time_removed.is_none() => "
           "{append(tx, &workspace_removal(&id, event_id, created))?; return Ok(true);}")


def check_trial_inspection(sources, follow, errors):
    budget = REFINEMENT + "budget.rs"
    cli = RUNTIME + "launch/trials.rs"
    follow(budget, "results", "-> Result<Vec<Summary>, Stop> {scope(repository)?; retained(data, |row| row.repository == repository)", final=True)
    follow(budget, "latest", "-> Result<Option<Summary>, Stop> {Ok(retained(data, |row| {row.discovery.is_none() && row.started_ms >= since "
           "&& keys.contains(row.repository.as_str())})?.into_iter().next())", final=True)
    follow(budget, "retained", "-> Result<Vec<Summary>, Stop> {let Some(directory) = existing(data)? else {return Ok(Vec::new());}; "
           "let mut rows = journal(&directory)?.rows; if rows.iter().any(|row| row.finished_ms.is_none()) {match lock(&directory, Access::Inspect, false) {",
           "Ok(_guard) => {rows = journal(&directory)?.rows; recover(&directory, &mut rows)?;} Err(Stop::Busy) => {if let Some(row) = rows.last_mut() "
           "{row.cancellation_requested = cancelled(&directory, &row.id)?;}} Err(stop) => return Err(stop)}}",
           "let cutoff = now() - 7 * DAY; rows.retain(|row| eligible(row) && row.started_ms >= cutoff); rows.reverse(); Ok(rows)", adjacent=True, final=True)
    follow(budget, "lineage", "-> Result<Lineage, Stop> {scope(repository)?; let Some(directory) = existing(data)? else {return Ok(History::default().view());}; "
           "let mut state = journal(&directory)?; state.rows.retain(|row| row.started_ms >= now() - 7 * DAY); state.retain_history(); "
           "Ok(state.histories.remove(repository).unwrap_or_default().view())", final=True)
    follow(REFINEMENT + "evidence.rs", "History::record", "if row.owner_key.is_none() || row.stop.is_some() || row.finished_ms.is_none() || row.recovered "
           "|| row.cancellation_requested || row.in_flight != 0 || row.attempts as usize != row.probes.len() || row.model_key.is_empty() || row.tool_key.is_empty() "
           "|| row.task_id == row.held_out_id || row.tokens.is_none() || row.cost_microusd.is_none()",
           "|| row.probes.iter().any(|probe| {probe.stop.is_some() || probe.verified.is_none() || probe.attempts != 1 || probe.tokens.is_none_or(|tokens| tokens == 0) "
           "|| probe.cost_microusd.is_none() || !probe.receipt.as_ref().is_some_and(|id| !id.is_empty() && receipts.insert(id.clone()))})",
           "|| self.revisions.iter().any(|revision| revision.receipts.iter().any(|id| receipts.contains(id))) {return Err(Stop::MissingReceipt);}", adjacent=True)
    follow(cli, "settled_usage", "-> bool {(row.attempts > 0 || row.source_checks.is_some()) && row.in_flight == 0", final=True)
    follow(cli, "public_summary", "-> Result<JsonValue, Stop> {let JsonValue::Object(mut object) = parse_json(&row.json()).map_err(|_| Stop::Storage)? "
           "else {return Err(Stop::Storage);};",
           'for key in ["ownerKey", "repository"] {object.remove(&key.into());} if !settled_usage(row) {for key in ["tokens", "costMicrousd"] '
           '{object.insert(key.into(), JsonValue::Null);}}',
           'object.insert("basis".into(), JsonValue::String("native-refinement".into())); object.insert("improvementEstablished".into(), JsonValue::Bool(false));',
           'if let Some(comparison) = feature_value::trial_comparison(row) {object.insert("comparison".into(), comparison.encode());} Ok(JsonValue::Object(object))',
           adjacent=True, final=True)
    follow(cli, "results", "-> Result<String, Stop> {let rows = refinement::results(data, &repository()?)?; let value = if let Some(id) = id "
           "{public_summary(rows.iter().find(|row| row.id == id).ok_or(Stop::Stale)?)?} else {JsonValue::Array(rows.iter().map(public_summary).collect::<Result<_, _>>()?)}; "
           "Ok(stringify_json(&value))", final=True)
    follow(cli, "status_line", 'if row.discovery.is_some() {let count = row.source_checks.map_or_else(|| "unreported".to_owned(), |n| n.to_string()); '
           'return format!("{}: {state}; {count} local source checks; {} recorded model attempts; {} ms", row.id, row.attempts, row.elapsed_ms);}',
           "match (probe.receipt.is_some(), probe.attempts, probe.stop, probe.verified) {"
           "(true, 1, None, Some(success)) => {checked += 1; verified += usize::from(success);",
           *(f'let {label} = row.{field}.filter(|_| settled_usage(row)).map_or_else(|| "unreported".to_owned(), |v| v.to_string());'
             for label, field in (("tokens", "tokens"), ("cost", "cost_microusd"))),
           'if checked == 0 {"no verified checks".to_owned()}', 'if row.recovered {lines.push("recovered without replay".into());}')
    follow(cli, "status", "match refinement::results(&roots.data, repository)", "lines.extend(rows.iter().map(status_line));",
           "match refinement::lineage(&roots.data, repository)")
    for symbol in ("status", "status_line"):
        body = publication_method(sources[cli], symbol)
        if re.search(r"(?:refinement::(?:recover|begin_owner|run|cancel|rollback|revert_learning|discover)|start::(?:run|discover)|\.write)\(", body):
            errors.append(f"trial inspection is not read-only: {cli}#{symbol}")


def check_discovery(follow):
    cli = RUNTIME + "launch/trials.rs"
    budget = REFINEMENT + "budget.rs"
    discovery = REFINEMENT + "discovery.rs"
    follow(cli, "parse", '("learning", []) => Action::Learning,',
           '("discover", [path, study, transfer, evaluation]) if manifest(path) => Action::Discover(path.clone(), [study.clone(), transfer.clone(), evaluation.clone()])',
           '("revert-learning", [current, previous]) if revision(current) && revision(previous) && current != previous => {Action::RevertLearning')
    follow(cli, "execute", 'Action::Learning => refinement::learning(data, &repository()?)?.json(),',
           'Action::RevertLearning {current, previous} => {refinement::revert_learning(data, &repository()?, &current, &previous)?.json()}',
           'Action::Discover(path, sources) => {let options = options(roots)?; let (task, trial, _) = prepare(&options, &path)?; '
           'start::discover(&options, &task, trial, sources.each_ref().map(String::as_str))?}')
    follow(cli, "status", "match refinement::learning(&roots.data, repository)", "if let Some(cycle) = report.active()",
           "if let Some(row) = feature_value::discovery_comparison(cycle) {lines.push(comparison(&row));}")
    follow(RUNTIME + "launch/trials/start.rs", "discover", "-> Result<String, Stop> {Task::check_pressure(None, Duration::ZERO)?; let (_lease, store) = open(options)?;",
           "let result = idle(&SessionIndex::for_client(&store.client())).and_then(|_| {"
           "refinement::discover(task, &options.roots.data, sources, trial.limits, &Cancellation::default())});",
           "let closed = store.shutdown(); crate::liveness::Deadline::process().disarm(); closed.map_err(|_| Stop::Storage)?; Ok(result?.json())",
           adjacent=True, final=True)
    follow(discovery, "discover", "let limits = task.limits(limits)?;", "inputs.iter().collect::<BTreeSet<_>>().len() != 3",
           "if cancel.is_cancelled() { return Err(Stop::Cancelled); }", "let prior = budget::learning(data, task.repository())?;",
           "if prior.cycles.len() >= MAX_CYCLES", "if limits.max_attempts < needed",
           "let (ticket, row) = task.reserve_inner(data, limits, cancel, None, None, Some(job))?;"
           "let mut attempts = 0; let result = execute(task, &ticket, inputs, limits, &prior, row.started_ms, &mut attempts); "
           "ticket.finish_discovery(result, attempts)", final=True)
    follow(discovery, "Experiment::verify", "self.ticket.checkpoint()?; let start = Instant::now();",
           'self.git.checked("discovery", &self.task.root, &["cat-file", "--batch-check"], Some(requests.as_bytes()), None)',
           "if text.lines().count() != case.paths.len() {return Err(Stop::UnsafeInput);}",
           "self.verification += start.elapsed(); Ok(verified)", final=True)
    follow(discovery, "Experiment::measure", "self.ticket.checkpoint()?; if *self.attempts >= self.limits.max_attempts {return Err(Stop::AttemptLimit);} "
           "*self.attempts += 1; let start = Instant::now();", '"ls-tree", "-lz", self.task.revision()',
           'calls += 1; bytes += output.stdout.len();', 'let micros = start.elapsed().as_micros() as u64;',
           "Ok(Measurement {strategy, calls, bytes, micros, facts: entries.len(), missed, stale, claims, verified: entries == *expected})", final=True)
    follow(discovery, "Run::finish", "-> Self {let discovery_micros = probe.micros + composed.micros;",
           "let later_net_micros = (control.micros + later.micros) as i64 - (discovery_micros + transfer.micros + evaluation.micros) as i64;",
           "let later_net_calls = (control.calls + later.calls) as i64 - (probe.calls + composed.calls + transfer.calls + evaluation.calls) as i64;",
           "Self {policy, proposal: probe.strategy, probe, composed, transfer, evaluation, discovery_micros, later_net_micros, later_net_calls}",
           adjacent=True, final=True)
    follow(discovery, "execute", "limits, attempts, choice, verification: Duration::ZERO}; work.check_head()?;",
           "let [a, b, c] = inputs.map(|p| Case::prepare(task, &work.git, p));", "for case in [&a, &b, &c]",
           "if !groups.insert(key.clone()) || prior.cycles.iter().any(|r| r.groups.contains(&key)) {return Err(Stop::RepeatedOwner);}",
           "let key = work.verify(&a)?; let baseline = work.measure(&a, &key, Strategy::IndividualV1)?;",
           "let transfer_key = work.verify(&b)?; let transfer_control = work.measure(&b, &transfer_key, Strategy::IndividualV1)?;",
           "let evaluation_key = work.verify(&c)?;", "let evaluation_control = work.measure(&c, &evaluation_key, Strategy::IndividualV1)?;",
           "work.check_head()?; if !transfer_control.verified || !evaluation_control.verified {return Err(Stop::InvalidPrior);}",
           "let challenger = challenger.zip(rival_transfer).zip(rival_eval).map(|((pair, t), e)| {"
           "Run::finish(rival_policy, pair, t, e, &transfer_control, &evaluation_control)}); "
           "let incumbent = Run::finish(policy, incumbent, transfer, evaluation, &transfer_control, &evaluation_control);",
           "let (retained_policy, promoted, reason) = select_policy(&incumbent, challenger.as_ref(), &transfer_control, &evaluation_control); "
           "let transferred = beats_controls(&incumbent, &transfer_control, &evaluation_control); "
           "let next = next_choice(choice, transferred, promoted);",
           "baseline, transfer_control, evaluation_control, incumbent, challenger, retained_policy, next, "
           "elapsed_micros: ticket.start.elapsed().as_micros() as u64, verifier_micros: work.verification.as_micros() as u64, "
           "provider_calls: 0, added_tokens: 0, provider_spend_microusd: 0, "
           "reason: reason.into(), "
           "criteria: CHECKS.into(), limit: limits.max_attempts, probes: *work.attempts, "
           "attempt: ticket.id().to_owned(), groups: groups.into_iter().collect()})", final=True)
    follow(discovery, "beats_controls", "run.probe.verified && run.composed.verified && run.transfer.verified && run.evaluation.verified "
           "&& run.transfer.calls < transfer_control.calls && run.evaluation.calls < evaluation_control.calls "
           "&& run.transfer.bytes <= transfer_control.bytes && run.evaluation.bytes <= evaluation_control.bytes", final=True)
    follow(discovery, "select_policy", "let incumbent_ok = beats_controls(incumbent, transfer_control, evaluation_control);",
           "if let Some(rival) = challenger && beats_controls(rival, transfer_control, evaluation_control)",
           'if !incumbent_ok { return (rival.policy, true, "challenger_promoted_incumbent_failed"); }',
           "let rival_calls = rival.transfer.calls + rival.evaluation.calls;",
           "let incumbent_calls = incumbent.transfer.calls + incumbent.evaluation.calls;",
           "let rival_bytes = rival.transfer.bytes + rival.evaluation.bytes;",
           "let incumbent_bytes = incumbent.transfer.bytes + incumbent.evaluation.bytes;",
           "let strictly_better = rival_calls < incumbent_calls || (rival_calls == incumbent_calls && rival_bytes < incumbent_bytes);",
           'if strictly_better && rival.later_net_calls >= incumbent.later_net_calls { return (rival.policy, true, "challenger_promoted_strict_gain"); }',
           'let reason = if incumbent_ok { "transfer_observed_insufficient_independent_pairs" } else { "no_verified_transfer" };',
           "(incumbent.policy, false, reason)", final=True)
    follow(discovery, "next_choice",
           "if promoted || (transferred && choice == Choice::ResolveSources) { Choice::VerifyCitations } else { Choice::Stop }", final=True)
    follow(budget, "Ticket::finish_discovery", "let mut state = journal(&self.directory)?;",
           ".filter(|row| row.id == self.id && row.discovery.is_some() && row.finished_ms.is_none()).ok_or(Stop::Stale)?;",
           "row.elapsed_ms = self.start.elapsed().as_millis() as u64; row.source_checks = Some(checks); row.finished_ms = Some(now());",
           "let result = self.checkpoint().and(outcome).and_then(|cycle| {",
           "let history = state.learning.entry(row.repository.clone()).or_default(); history.record(cycle)?; Ok(history.clone())});",
           "row.stop = result.as_ref().err().copied(); row.cancellation_requested = row.stop == Some(Stop::Cancelled); state.write(&self.directory)?; result", final=True)
    follow(discovery, "Learning::active", "let revision = self.current.as_ref()?; self.cycles.iter().find(|c| &c.revision == revision && c.expires_ms > now())", final=True)
    follow(discovery, "Learning::retain", "r.repository == repo && r.id == cycle.attempt && r.finished_ms.is_some() && r.stop.is_none() && r.discovery.is_some()")
    follow(discovery, "Learning::record", "if self.current != cycle.parent", "if self.cycles.len() >= MAX_CYCLES",
           "other.groups.iter().any(|key| cycle.groups.contains(key))", "self.current = Some(cycle.revision.clone()); self.cycles.push(cycle); Ok(())", final=True)
    follow(budget, "revert_learning", "scope(repository)?;", "let _control = lock(&directory, Access::TryControl, false)?;",
           "let _owner = lock(&directory, Access::Owner, false)?;", "if state.rows.iter().any(|r| r.finished_ms.is_none()) {return Err(Stop::Busy);}",
           "let history = state.learning.get_mut(repository).ok_or(Stop::Stale)?; history.revert(expected, previous)?;",
           "let view = history.clone(); state.write(&directory)?; Ok(view)", final=True)
    follow(discovery, "Learning::revert", "let tip = self.active().ok_or(Stop::Stale)?;", "tip.revision != expected || tip.parent.as_deref() != Some(previous)",
           "c.revision == previous && c.expires_ms > now() && c.snapshot == tip.snapshot", "self.reversals.push(Reversal {from: expected.into(), to: previous.into(),",
           "self.current = Some(previous.into()); Ok(())", final=True)


def check_trial_crash_cases(sources, follow, errors):
    dispatch = REFINEMENT + "dispatch.rs"
    cases = TRIAL_CRASH_TESTS
    if not re.search(r'(?m)^#\[cfg\(test\)\]\s+#\[path = "recovery_tests.rs"\]\s+mod recovery_tests;$', sources[dispatch]):
        errors.append(f"unregistered trial restart tests: {dispatch}#recovery_tests")
    registrations = {
        "crash_after_creation_before_admission": "Created",
        "crash_after_reservation_without_a_receipt": "Reserved",
        "crash_after_cancelled_receipt_before_journal_settlement": "Receipted",
        "crash_after_final_save_before_cleanup": "Finished",
        "preserve_renamed_owner": "Renamed",
        "preserve_new_queued_input": "Queued",
    }
    body = declaration_body(sources[cases], "macro_rules! crash_case {", "\n}")
    if body != compact_expression("($name:ident, $boundary:ident) => {#[test] fn $name() {restart(Boundary::$boundary, stringify!($name));}};"):
        errors.append(f"unreachable trial restart cases: {cases}#crash_case")
    registered = re.findall(r"(?m)^crash_case!\(\s*(\w+),\s*(\w+)\s*\);", sources[cases])
    if re.search(r"(?m)^#\[cfg\(.*\)\]\s+crash_case!", sources[cases]):
        errors.append(f"conditional trial restart coverage: {cases}#crash_case")
    for name, boundary in registrations.items():
        if [value for key, value in registered if key == name] != [boundary]:
            errors.append(f"missing or ambiguous trial restart boundary: {cases}#{name} must exercise {boundary}")
    for symbol in ("restart", "crash", "contention", "inspect"):
        body = publication_method(sources[cases], symbol)
        if "return;" in body or body.count("process::exit(") != (len(registrations) if symbol == "crash" else 0):
            errors.append(f"skipped trial restart checks: {cases}#{symbol}")
    follow(cases, "task", 'Task::prepare(root, Path::new("apps/core/Cargo.toml")).unwrap()', final=True)
    follow(cases, "crash", 'let task = task(); let resolved = resolved(&task); let db = Store::initialize(data.join("trial.redb"),',
           "let store = Service::for_refinement(db.client());", 'let neighbor = session::Id::new(platform::identifier("ses_").unwrap()).unwrap();',
           "runtime.block_on(store.create(create(&neighbor))).unwrap(); let event = create(id); "
           "let guard = runtime.block_on(refinement::begin_owner(data, &store, &task, &event)).unwrap(); let owner = runtime.block_on(store.create(event)).unwrap();",
           "if at == Boundary::Created {process::exit(EXIT_AT_BOUNDARY);}", "task.admit(data, limits, &cancel, Some(&guard), None).unwrap();",
           "assert_eq!(task.reserve(data, limits, &cancel).err(), Some(Stop::Busy));",
           "if at == Boundary::Finished {assert!(refinement::cancel(data, ticket.id()).unwrap()); runtime.block_on(ticket.save(&mut row, true)).unwrap(); "
           "assert_eq!(row.stop, Some(Stop::Cancelled)); assert!(row.finished_ms.is_some() && !row.recovered); process::exit(EXIT_AT_BOUNDARY);}",
           "if at == Boundary::Renamed {assert!(runtime.block_on(store.change(id, Change::Rename(",
           "process::exit(EXIT_AT_BOUNDARY);} if at == Boundary::Queued {", "store.admit(pending::Request {", "delivery: Delivery::Queue",
           "process::exit(EXIT_AT_BOUNDARY);} let variant = Variant::new(Arm::Baseline, &[]);", "let (tokens, cost) = cap(&mut request, &resolved).unwrap();",
           "let (request_id, pending) = prepare_probe(variant.arm, &variant.guidance, &resolved, &request, tokens, cost).unwrap(); "
           "runtime.block_on(ticket.reserve_batch(&mut row, vec![pending])).unwrap(); assert_eq!(row.in_flight, 1);",
           "assert!(read_receipts(&store, id, 1).unwrap().is_empty()); if at == Boundary::Reserved {process::exit(EXIT_AT_BOUNDARY);} "
           "assert!(refinement::cancel(data, ticket.id()).unwrap()); cancel.cancel();",
           'Handoff::new(false, Some(Arc::new(|| panic!("cancelled probe reached dispatch"))))',
           "helper::stream_observed_with_id(&store, &Executor::default_http(),", 'source: "harness-probe", input_id: None, request, cancellation: &cancel,',
           "handoff.clone(), Some(ticket.deadline), request_id.clone())).unwrap(); assert!(result.cancelled && !result.finished && result.tokens.is_none());",
           "assert_eq!(handoff.state().sends, 0); assert_eq!(generation.active(), 0); let receipts = read_receipts(&store, id, 2).unwrap(); "
           "assert_eq!(receipts.len(), 1); assert!(&receipts[0].id == request_id.as_lossless());",
           'assert_eq!(store.log_selected(id, &["session.provider.request.recorded.3"], None, 2).unwrap().events.len(), 1); process::exit(EXIT_AT_BOUNDARY);', final=True)
    follow(cases, "contention", 'let before = versions(store); let charges = journal(data); for name in ["owner.lock", "control.lock"] {',
           'open(data.join("refinement-v1").join(name)).unwrap(); lock.try_lock().unwrap();', "let guard = thread::spawn(", "held.recv_timeout(", "drop(lock);",
           "let result = runtime.block_on(refinement::recover(data, &store.client)); let released = release.send(()).is_ok();",
           "assert!(guard.join().unwrap() && released,", "assert_eq!(result, Err(Stop::Busy),", "assert!(store.client.versions_current(&before),",
           "assert!(journal(data) == charges,")
    follow(cases, "inspect", "let before = journal(data); let rows = refinement::results(data, task.repository()).unwrap();",
           "assert!(lineage.current.is_none() && lineage.previous.is_none()); assert!(journal(data) == before,",
           'assert!(!json.contains("ses_") && !json.contains("evt_") && !json.contains("prq_"));',
           "assert!(!json.contains(task.input()) && !json.contains(task.root.to_str().unwrap())); "
           "assert!(row.incumbent_retained && row.decision.is_none() && row.evidence_revision.is_none());} rows", final=True)
    follow(cases, "restart", "crash(&env::temp_dir().join(value), &id, at);", "Command::new(env::current_exe().unwrap())",
           '.args(["--exact", &format!("{module}::{case}"), "--test-threads=1"]).env(CHILD, value).status().unwrap();',
           "assert_eq!(status.code(), Some(EXIT_AT_BOUNDARY),", 'for pass in 0..2 {let db = Store::open(data.0.join("trial.redb"),',
           "assert_eq!(other.title.as_str(), Some(TITLE)); assert!(other.time_archived.is_none() && other.time_removed.is_none());",
           "assert_eq!(pending.len(), usize::from(at == Boundary::Queued));", "assert_eq!(receipts.len(), usize::from(at == Boundary::Receipted));",
           "let before = inspect(&data.0, &task); assert_eq!(before.len(), usize::from(at != Boundary::Created));",
           "if pass == 0 && matches!(at, Boundary::Reserved | Boundary::Receipted) {contention(&runtime, &data.0, &store);}",
           "runtime.block_on(store.reconcile_interrupted(now())).unwrap(); let recovered = runtime.block_on(refinement::recover(&data.0, &store.client));",
           "if matches!(at, Boundary::Renamed | Boundary::Queued) {assert_eq!(recovered, Err(Stop::Scope)); assert!(store.client.versions_current(&initial));} "
           "else {assert_eq!(recovered, Ok(pass == 0)); if pass != 0 {assert!(store.client.versions_current(&initial),",
           "assert!(store.log(&neighbor, None, 3).unwrap() == untouched,", "assert!(Service::pending_rows(&store.client.snapshot().unwrap(), &id).unwrap() == pending,",
           "assert!(read_receipts(&store, &id, 2).unwrap() == receipts,", "assert_eq!(row.attempts, 0);", "assert!(row.reserved_tokens > 0 && row.reserved_microusd > 0);",
           "assert_eq!((row.tokens, row.cost_microusd), (None, None)); assert!(row.recovered);", "Boundary::Receipted => {let receipt = &receipts[0];",
           "assert_eq!((receipt.attempts, receipt.usage_reported, receipt.cost), (0, Some(0), None));",
           "assert_eq!((measurement.version, measurement.reported_attempts, measurement.priced_attempts), (2, 0, 0));",
           "assert_eq!(probe.receipt, Some(digest(receipt.id.as_str().unwrap())));",
           "assert_eq!((probe.arm, probe.attempts, probe.stop), (Arm::Baseline, 0, Some(Stop::Cancelled)));",
           "assert_eq!((probe.verified, probe.tokens, probe.cost_microusd), (None, None, None)); assert_eq!(row.in_flight, 0);}",
           "Boundary::Reserved => {assert_eq!(row.stop, Some(Stop::Interrupted)); assert_eq!(row.in_flight, 1); "
           "assert_eq!(row.reserved_tokens, before[0].reserved_tokens); assert_eq!(row.reserved_microusd, before[0].reserved_microusd);",
           "Boundary::Finished => {assert_eq!(row.stop, Some(Stop::Cancelled)); assert!(!row.recovered && row.json() == before[0].json());}",
           "assert!(!owner.archived && owner.removed.is_none()); assert!(log == owner_log && journal(&data.0) == bytes,",
           "assert!(owner.archived && owner.removed.is_some(),", 'assert_eq!(store.log_selected(&id, &["session.archived.2"], None, 2).unwrap().events.len(), 1);',
           "if pass == 0 {first = Some(state);} else {assert!(Some(state) == first,", "db.shutdown().unwrap();}", final=True)


def check_trial_launch(sources):
    errors = [f"missing trial launch source: {path}" for path in TRIAL_LAUNCH_PATHS if not sources.get(path)]
    if errors:
        return errors
    follow = source_bindings(sources, errors)
    check_trial_gauges(sources, follow, errors)
    check_trial_pressure(follow)
    check_trial_records(sources, follow, errors)
    check_trial_reservations(follow)
    check_trial_probes(follow)
    check_trial_helper(sources, follow, errors)
    check_trial_receipts(follow)
    check_trial_locks(sources, follow, errors)
    check_trial_owner(sources, follow, errors)
    check_trial_owner_projection(follow)
    check_trial_state(follow)
    check_trial_reconciliation(follow)
    check_trial_inspection(sources, follow, errors)
    check_discovery(follow)
    check_trial_crash_cases(sources, follow, errors)
    start = RUNTIME + "launch/trials/start.rs"
    runtime = RUNTIME + "production.rs"
    follow(runtime, "Core::production_registered", '-> Result<Core, Failure> { if !options.roots_initialized { '
           'production.configuration.roots.initialize().map_err(|_| unavailable("runtime directories"))?; }',
           "if let Err(stop) = ycoding_core::session::refinement::recover(&production.configuration.roots.data, &client).await {",
           'use ycoding_core::session::refinement::Stop; let cause = match stop {Stop::Busy => "busy", Stop::Scope => "scope", '
           'Stop::Storage => "storage", _ => "unresolved"};',
           'tracing::warn!(stage = "refinement_recovery", cause, "Local trial recovery deferred"); }',
           "let credentials = credential::Service::new(client.clone()); let events = Feed::attach(&client);", adjacent=True)
    if publication_method(sources[runtime], "Core::production_registered").count("refinement::recover(") != 1:
        errors.append(f"missing or repeated startup recovery: {runtime}#Core::production_registered")
    follow(start, "open", 'if database == Some(":memory:") || options.env.contains_key("YCODING_REPAIR_SETTINGS") {return Err(Stop::Scope);}',
           "let Storage::File(storage) = select_storage(", "file(&storage.file)?; file(&storage.lease)?;",
           "for target in [&options.roots.data, &storage.file, &storage.lease] { "
           "if target.canonicalize().map_err(|_| Stop::Storage)?.starts_with(&root) {return Err(Stop::UnsafeInput);} }",
           "let mut lease = fs::OpenOptions::new(); lease.write(true); #[cfg(unix)] {use std::os::unix::fs::OpenOptionsExt; "
           "lease.custom_flags(libc::O_NOFOLLOW);} "
           "let lease = lease.open(storage.lease).map_err(|_| Stop::Storage)?; lease.try_lock().map_err(|error| match error { "
           "fs::TryLockError::WouldBlock => Stop::Busy, fs::TryLockError::Error(_) => Stop::Storage })?; "
           "let store = Store::open(storage.file, Options::core(), native::catalog(native::DatabaseKind::Core)).map_err(|_| Stop::Storage)?; "
           "Ok((lease, store))", final=True)
    if publication_method(sources[start], "open").count("Store::open(") != 1:
        errors.append(f"trial store must open once under lease: {start}#open")
    follow(start, "idle", "-> Result<Arc<SessionIndexSnapshot>, Stop> {let snapshot = index.snapshot().map_err(|_| Stop::Storage)?;",
           "if !snapshot.activity.running.is_empty() || !snapshot.status.pending_sessions.is_empty() || !snapshot.status.active_tasks.is_empty() "
           "|| !snapshot.status.active_goal_sessions.is_empty() || !snapshot.status.durable_waiting.is_empty() {return Err(Stop::Busy);} Ok(snapshot)",
           adjacent=True, final=True)
    follow(start, "run", "-> Result<Report, Stop> { Task::check_pressure(None, Duration::ZERO)?; let (_lease, store) = open(&options)?;",
           "let result = execute(store.client(), options, task, trial, configuration); let closed = store.shutdown();",
           "crate::liveness::Deadline::process().disarm(); closed.map_err(|_| Stop::Storage)?; result", adjacent=True, final=True)
    follow(start, "execute", "-> Result<Report, Stop> { let index = SessionIndex::for_client(&client);",
           "let runtime = exec::build_runtime().map_err(|_| Stop::Storage)?; runtime.block_on(refinement::recover(&options.roots.data, &client))?;",
           "let id = ids::session_id().map_err(|_| Stop::Storage)?; if idle(&index)?.get(id.as_lossless()).is_some() {return Err(Stop::RepeatedOwner);}",
           "let composed = Arc::new(compose_refinement(client.clone(), options, configuration, BUNDLED_MODELS)?);",
           "let current = harness_config::trial(&composed.configuration)?; if task.limits(current.limits)? != trial.limits "
           "|| current.review_only != trial.review_only {return Err(Stop::Stale);}",
           "let data = &composed.configuration.roots().data; let prior = if trial.limits.recall_limit == 0 {None} "
           "else {refinement::load_prior(data, &task, trial.limits)?};",
           "let pool = PoolGuard::install().map_err(|_| Stop::Storage)?; "
           "let core = pool.0.core_for_session(id.as_lossless().as_str().ok_or(Stop::Storage)?);",
           "let owner = id; let cancellation = Cancellation::default(); let token = cancellation.clone();",
           "runtime.block_on(async {let mut signals = shutdown_signals(StopReason::new()).map_err(|_| Stop::Storage)?; let job = composed.clone();",
           "let queued = Instant::now(); let work = pool.0.try_spawn_on_core_local(core, move || async move {",
           "if token.is_cancelled() {return Err(Stop::Cancelled);} Task::check_pressure(Some(&job.session_generate.store), queued.elapsed())?;",
           "dispatch(&job, &owner, task, trial.limits, prior, &token).await }).map_err(|_| Stop::Busy)?;",
           "let mut work = work.fuse(); let result = futures_util::select_biased! { _ = (&mut signals.triggered).fuse() => "
           "{cancellation.cancel(); work.await}, result = work => result };",
           "cancellation.cancel(); let shutdown = composed.shutdown().await; let recovered = refinement::recover(data, &client).await?;",
           "shutdown?; let report = result.map_err(|_| Stop::Interrupted)??; if !recovered {return Err(Stop::Storage);} Ok(report) })",
           adjacent=True, final=True)
    follow(start, "dispatch", "-> Result<Report, Stop> { let guard = create_owner(composed, id, &task, cancellation).await?; "
           "let generated = &composed.session_generate;",
           "refinement::run(task, limits, prior, Runtime {owner: &guard, runner: &composed.runner, store: &generated.store, session: id, "
           "models: &generated.models, executor: &generated.executor, generation: &composed.generation, decisions: Some(&composed.decisions), "
           "configuration: &composed.configuration, quota: composed.quota.as_ref(), data: &composed.configuration.roots().data}, cancellation).await",
           adjacent=True, final=True)
    follow(start, "create_owner", "-> Result<refinement::Owner, Stop> { if cancellation.is_cancelled() {return Err(Stop::Cancelled);} "
           "let generated = &composed.session_generate; generated.store.record_project(composed.project.clone(), None).await.map_err(|_| Stop::Storage)?;",
           "if cancellation.is_cancelled() {return Err(Stop::Cancelled);} Task::check_pressure(Some(&generated.store), Duration::ZERO)?; let now = ids::now_millis();",
           "let event = NewEvent {id: ids::event_id().map_err(|_| Stop::Storage)?.as_lossless().clone(), "
           'aggregate_id: id.as_lossless().clone(), created: now, type_: "session.created.2".into(),',
           'data: ObjectEncoder::new().field("sessionID", id).field("projectID", &composed.project.id).field("scope", &session::Scope::Bound)'
           '.field("location", &generated.location).field("agent", &composed.agent.id).field("model", &composed.model)'
           '.field("permissionCeiling", &composed.agent.permissions).field("title", "Harness² local refinement").field("created", &(now as f64)).finish()};',
           "let data = &composed.configuration.roots().data; let guard = refinement::begin_owner(data, &generated.store, task, &event).await?;",
           "if cancellation.is_cancelled() {return Err(Stop::Cancelled);} Task::check_pressure(Some(&generated.store), Duration::ZERO)?; let created = composed",
           ".runner.create(event, Some(&composed.binding)).await.map_err(|_| Stop::ModelUnavailable)?;",
           "if created.id != *id || created.location != generated.location || created.project_id.as_lossless() != &composed.project.id "
           "|| created.scope != session::Scope::Bound || created.parent_id.is_some() || created.model.as_ref() != Some(&composed.model) "
           "|| created.agent.as_ref() != Some(&composed.agent.id) || created.permission_ceiling.as_ref() != Some(&composed.agent.permissions) "
           "{return Err(Stop::Scope);}",
           "let store = generated.store.clone(); let session = id.clone(); let binding = exec::spawn_read_blocking(move || store.profile_binding(&session))"
           ".await.map_err(|_| Stop::Storage)?.map_err(|_| Stop::Storage)?; if binding.as_ref() != Some(&composed.binding) {return Err(Stop::Stale);}",
           "Ok(guard)", adjacent=True, final=True)
    if "Change::RemoveFromWorkspace" in compact_expression(sources[start]):
        errors.append(f"unguarded trial owner retirement: {start} must defer to refinement recovery")
    return errors


def check_history_reuse(follow):
    history = CORE + "session/history/"
    progress = history + "progress.rs"
    source = CORE + "session/runner/success.rs"
    follow(history + "evidence.rs", "Source::plan", "for entry in answers.iter().filter(|entry| entry.receipt.available(access.delivery.as_ref())) {",
           "if entry.step == self.scope.step && entry.query == fingerprint {return (ordinary, Some(entry.answer.clone()));}",
           "if let Query::At(id, offset) = query {if entry.step == self.scope.step && let Some(detail) = entry.answer.detail(id, *offset) {return (ordinary, Some(detail));}",
           "covered |= entry.answer.range(id).is_some_and(|range| range.contains(offset));}",
           "issued |= entry.follow.as_deref() == Some(fingerprint) && entry.receipt.issued(access.delivery.as_ref());}",
           "let lookup = match query {Query::At(..) if issued && !covered => Lookup::MissingRange, Query::Search(_, Some(_)) if issued => Lookup::OlderPage, _ => ordinary}; (lookup, None)", adjacent=True, final=True)
    follow(history + "model.rs", "Service::model_lookup", "let (lookup, prepared) = source.plan(&query, &fingerprint, &context.history); "
           "let (decision, value, limit, answer, mut next) = if let Some(answer) = prepared {(Decision::Reuse, answer.value(id, true, None),",
           "if !scope.same(&latest) || !source.valid() {return Err(failure(changed()));} check(&context.cancellation).map_err(failure)?; "
           "let receipt = answer.and_then(|(query, answer)| {source.insert(&query, fingerprint, answer, &context.history)}); "
           "if receipt.is_none() && matches!(next, Next::MissingRange | Next::ContinueSearch) {next = Next::Stop;} "
           "context.history.returned(&source, decision, next, receipt, &value, encoded); Ok(value)", final=True)
    follow(history + "excerpt.rs", "Answer::detail", "(&hit.message == id && hit.range.start == offset && !hit.range.is_empty()).then(|| Self {"
           "before: None, continuation: self.continuation, hit: Some(Hit {found: None, ..hit.clone()})})", final=True)
    follow(history + "excerpt.rs", "Answer::value", '.field("action", "history").field("sessionID", id)'
           '.field("lookup", if reused {"reused"} else {"scan"}).field("found", &self.hit.is_some())',
           'if let Some(hit) = &self.hit {output = output.field("messageID", &hit.message)',
           '.field("offset", &(hit.range.start as f64)).optional("next", &(hit.range.end < hit.total).then_some(hit.range.end as f64))'
           '.field("total", &(hit.total as f64));', 'output.finish()', final=True)
    follow(CORE + "tools/materialization/mod.rs", "Materialization::invoke",
           'let history = name == "session_control" && crate::session::readable::history_action(&before.input);',
           'let original_output = settlement.output.clone(); let original_result = settlement.result.clone(); '
           'let delivery = (history || name == "execute").then(|| context.history.clone());',
           'let unchanged = after.output_paths.is_empty() && after.result == original_result && after.output == original_output '
           '&& !matches!(after.result, ToolResultValue::Error(_)); if let Some(delivery) = delivery {delivery.finish_output(unchanged.then_some(&after.result));}')
    follow(progress, "Receipt::available", "self.selected.load(Ordering::Acquire) || batch.is_some_and(|batch| self.owner.as_ptr() == Arc::as_ptr(batch))", final=True)
    follow(progress, "super::Access::returned", 'match fields.get(&"text".into()) {Some(JsonValue::String(text)) => '
           '{text.as_str().filter(|s| !s.is_empty()).map(sha256)} _ => None}',
           '.push(Pending {source: Arc::downgrade(source), decision, next, receipt, value: sha256(&stringify_json(value)), text});', final=True)
    follow(progress, "super::Access::finish_output", "for record in pending {let delivery = std::iter::once(&record.value).chain(record.text.as_ref()).find_map(|id| {"
           "let (count, length) = selected.get_mut(id)?; *count = count.checked_sub(1)?; Some((*length, id == &record.value))}); record.settle(delivery);}", final=True)
    follow(progress, "Pending::settle", "if let Some((_, structured)) = selected && let Some(receipt) = self.receipt {"
           "receipt.structured.store(structured, Ordering::Release); receipt.selected.store(true, Ordering::Release);}",
           "progress.attempts = progress.attempts.saturating_add(1); match self.decision {Decision::Reuse => progress.reuses = progress.reuses.saturating_add(1),",
           "decision => {progress.scans = progress.scans.saturating_add(1);",
           "if let Some((bytes, structured)) = selected {progress.bytes = progress.bytes.saturating_add(bytes as u64); "
           "progress.facts = progress.facts.saturating_add(u32::from(self.text.is_some())); progress.next = if structured {self.next} else {Next::UseEvidence};} "
           "else {progress.omitted = progress.omitted.saturating_add(1); progress.next = Next::Revalidate;}", final=True)
    follow(progress, "Progress::invalidate", "self.facts = 0; self.next = Next::Revalidate; self.revalidations = self.revalidations.saturating_add(1);", final=True)
    follow(progress, "Service::history_progress", "let Some(source) = pipeline.transcript_cache().evidence.current(anchor, agent) else {return Ok(None);};",
           'cursor.primary_key == input && transcript::sequence(&cursor.logical_key) == Some(source.scope.request)',
           '&receipt.session_id == id.as_lossless() && receipt.caused_by.is_none() && receipt.input_origin.as_ref().and_then(|v| v.as_str()) == Some("direct")',
           "Ok(progress.filter(|p| {spent.is_some_and(|s| s.matches(&source.scope, p.scans)) "
           "&& pipeline.transcript_cache().evidence.observed(&snapshot) && source.valid()}))}).await", final=True)
    follow(source, "reused_fact", '-> Option<bool> {let receipt = verification::field(call, "structured")?; if text(receipt, "action")? != "history" {return None;}',
           'if text(receipt, "stop") == Some("budget") {return Some(false);}',
           'match (text(receipt, "lookup")?, verification::field(receipt, "found")?) {'
           '("scan", JsonValue::Bool(_)) | ("reused", JsonValue::Bool(false)) => return Some(false), ("reused", JsonValue::Bool(true)) => {} _ => return None}',
           'text(receipt, "messageID")?; let number = |key| NonNegativeInt::decode(verification::field(receipt, key)?).ok();',
           'let start = number("offset")?; let total = number("total")?; match verification::field(receipt, "next") {',
           'Some(next) => {let end = NonNegativeInt::decode(next).ok()?; (start < end && end < total).then_some(true)}',
           'None => (start <= total).then_some(start < total)}', adjacent=True, final=True)
    follow(source, "History::observed", "-> Self {Self {attempts: p.attempts, scans: p.scans, reuses: p.reuses, ranges: p.missing_ranges, facts: p.facts, bytes: p.bytes,",
           "reused_fact: (p.revalidations == 0 && p.omitted == 0 && p.attempts == draft.history_calls)"
           ".then_some(draft.reused_fact && p.reuses > 0 && p.scans > 0 && p.facts > 0)}", adjacent=True, final=True)
    follow(source, "Record::supports_receipt_first", "-> bool {self.verified && self.history.is_some_and(|h| h.reused_fact == Some(true))", final=True)


def check_receipt_first(follow):
    runner = CORE + "session/runner/"
    source = runner + "success.rs"
    check_history_reuse(follow)
    follow(runner + "mod.rs", "Local::run_steps", "if memory_tool && !analysis && !recovery && promoted_input_ids.len() == 1 "
           "&& let Some(user) = loaded.iter().rev().find_map(|item| match item {session_message::Info::User(user) "
           "if user.id.as_lossless() == &promoted_input_ids[0] => {Some(user)} _ => None}) "
           "{Box::pin(success::admit(self, &session, &agent.id, &selection, user)).await;}")
    follow(source, "Draft::family", r'Some(sha256(&format!("local-check/v1\0{}\0{}\0{}\0{:?}\0{}\0{}\0{}\0{}", '
           'repository, agent.as_str()?, route, self.stack, self.checks.len(), std::env::consts::OS, std::env::consts::ARCH, env!("CARGO_PKG_VERSION"))))', final=True)
    follow(source, "Draft::proof", "sha256(&self.checks.iter().map(String::as_str).collect::<String>())", final=True)
    follow(source, "admit", "let Some(draft) = Draft::new(user) else {return false;}; let services = &local.0.services;",
           "if local.0.harness.get().is_none() || local.0.standalone.is_some() || agent.as_str() == Some(analysis::AGENT) "
           "|| owner.location != services.location || owner.parent_id.is_some() || owner.fork.is_some() || owner.origin.is_some() "
           "|| owner.revert.is_some() || owner.time.removed.is_some() || owner.time.archived.is_some() "
           "|| services.analysis.as_ref().is_some_and(|a| a.contains(&owner.id)) {return false;}",
           "let Some(run) = local.0.harness_runs.lock().unwrap_or_else(|e| e.into_inner()).get(&owner.id).cloned() else {return false;}; "
           "let (Some(recall), Some(configuration)) = (&local.0.recall, &services.configuration) else {return false;};",
           "let Some(access) = Access::open(&services.store, &recall.memory, &recall.permissions, configuration, owner, agent).await else {return false;}; "
           "let repository = sha256(access.scope().repository); let route = sha256(&stringify_json(&model.encode())); "
           "let Some(family) = draft.family(&repository, agent, &route) else {return false;}; let proof = draft.proof(); let now = services.clock.now();",
           "let result = local.read_session(&owner.id, move |store, id| {let snapshot = store.client.snapshot()?; "
           "let Some(consent) = snapshot.get::<ConsentTable>(&tuple_key(&[KeyPart::I64(1)]))? else {return Ok(None);}; "
           "if consent.enabled != 1 || consent.notice_version != ycoding_schema::telemetry::CURRENT_NOTICE_VERSION "
           "|| consent.decided_at < 0 || consent.decided_at >= draft.start || draft.start > now {return Ok(None);}",
           "let Some(admission) = snapshot.get::<AdmissionReceiptTable>(&key(draft.input.as_lossless()))? else {return Ok(None);}; "
           "if &admission.session_id != id.as_lossless() || admission.time_created <= consent.decided_at || admission.time_created > now "
           '|| admission.caused_by.is_some() || admission.coordination_group_id.is_some() || admission.input_origin.as_ref().and_then(|s| s.as_str()) != Some("direct") {return Ok(None);}',
           "let Some(window) = Window::read(&snapshot) else {return Ok(None);}; let owner = owner_key(id.as_lossless()); "
           "let reference = window.0.iter().rev().find(|prior| {prior.supports_receipt_first() && prior.repository == repository && prior.family == family "
           "&& prior.owner != owner && prior.proof != proof && prior.time < admission.time_created && prior.time >= consent.decided_at.max(now.saturating_sub(TTL))});",
           "Ok(reference.map(|prior| Plan {input: draft.input, family, proof, reference: prior.event.clone()}))}).await; "
           "let Ok(Some(plan)) = result else {return false}; if !access.current().await {return false;}",
           "let mut run = run.lock().await; if !matches!(run.phase, super::HarnessRunPhase::Before(_) | super::HarnessRunPhase::Open) {return false;} "
           "if let Some(prior) = &run.plan {return prior.input == plan.input && prior.family == plan.family && prior.proof == plan.proof "
           "&& prior.reference == plan.reference;} run.plan = Some(plan); true", adjacent=True, final=True)


def check_verified_detector(follow):
    session = CORE + "session/"
    runner = session + "runner/"
    source = runner + "success.rs"
    answer = runner + "answer.rs"
    verification = session + "autonomy/verification.rs"
    follow(runner + "mod.rs", "Local::run", "self.0.services.store.pipeline.checked.take(&id); let lifecycle = self.start_harness_run(&id)?;",
           "lifecycle.lock().await.after = latest.ok(); let outcome = Box::pin(self.run_steps(request)).await; "
           "let recorded = self.finish_harness_run(&id, &lifecycle, &outcome).await; self.remove_harness_run(&id); recorded.and(outcome)", final=True)
    follow(runner + "mod.rs", "Local::retire_session", "self.harness_marks().take(id); self.0.services.store.pipeline.checked.take(id);")
    follow(runner + "harness_hooks.rs", "Checkpoint::scan",
           "let ordinary = previous.is_none() && ycoding_store::resources::telemetry_allowed(&snapshot, &[]).unwrap_or(false);",
           "success: ordinary.then(super::success::Detector::default)", "if !ordinary {current.success = None;} "
           "if last < start || last.saturating_sub(start) > 512 {return Ok(None);}",
           "if last > start && !history::read_each(&store.client, id.as_lossless(), Bound::Excluded(start), Bound::Included(last), "
           "|_, message| {current.detector.push(id, &message); if let Some(success) = &mut current.success {success.observe(&message);}})? "
           "{return Ok(None);} current.after = last; Ok(Some(current))", final=True)
    follow(source, "Detector::observe", "if self.disqualified {return;} match message {msg::Info::User(user) if !self.started => "
           "{self.started = true; self.draft = Draft::new(user);}",
           "msg::Info::Assistant(assistant) => {if self.draft.as_mut().and_then(|d| d.observe(assistant)).is_none() {self.disqualified = true;}}",
           "_ => self.disqualified = true} if self.disqualified {self.draft = None;}", final=True)
    follow(source, "Draft::new", 'pending::input_origin(Some(metadata)) != Some("direct")',
           '"sharedContext", "expandedCommand", "coordination", "meeting", "voice"].iter().any(|k| metadata.get(&(*k).into()).is_some())',
           "let required = verification::required_checks(task); let suite = stack(required.first()?)?; "
           "if required.len() > 8 || required.iter().any(|s| stack(s) != Some(suite)) {return None;}",
           "let checks = required.iter().map(|cmd| sha256(cmd)).collect::<BTreeSet<_>>(); if checks.len() != required.len() {return None;}",
           "input: user.id.clone()", "checks, observed: BTreeSet::new()", "passed: 0", "history_calls: 0, reused_fact: false, verified_at: None, final_message: None")
    follow(source, "stack", 'command.len() > 1024 || !command.bytes().all(|b| b.is_ascii_alphanumeric() || b" _-.:/=".contains(&b))',
           'match (parts.next(), parts.next()) {(Some("cargo"), Some("test")) => Stack::Cargo, '
           '(Some("bun"), Some("test")) => Stack::Bun, _ => return None}',
           'if parts.any(|arg|', '"--no-run"', '"--list"', '"--skip"', '"--pass-with-no-tests"', '{return None;} Some(stack)', final=True)
    follow(verification, "calls", 'if string(part, "name") == Some("execute") {return field(state, "structured")'
           '.and_then(|structured| field(structured, "toolCalls"))', 'map.insert("executed".into(), JsonValue::Bool(true))',
           'state.insert("executed".into(), JsonValue::Bool(true))', 'vec![JsonValue::Object(state)]', final=True)
    follow(verification, "passed", 'string(call, "status") == Some("completed") && field(structured, "exit") == Some(&JsonValue::Number(0.0)) '
           '&& field(structured, "timeout") != Some(&JsonValue::Bool(true)) && field(structured, "memoryLimit") != Some(&JsonValue::Bool(true))', final=True)
    follow(answer, "output", 'if verification::field(verification::field(call, "structured")?, "truncated") == Some(&JsonValue::Bool(true)) {return None;}',
           'verification::field(call, "content")?', 'verification::field(content.first()?, "text")?', 'text.as_str()', final=True)
    follow(answer, "parse_counts", 'result.strip_prefix("ok. ")?.split_once(" passed; 0 failed; ")?',
           'counts.skipped = counts.skipped.checked_add(ignored.parse().ok()?)?', 'line == "0 fail"',
           'counts.skipped = counts.skipped.checked_add(bun_skipped)?', '(found && bun_pass.is_none()).then_some(counts)', final=True)
    follow(source, "verified_suite", "let suite = stack(command)?; let counts = answer::parse_counts(output)?; "
           "let total = u32::try_from(counts.passed).ok()?; if total == 0 || counts.skipped != 0 {return None;}",
           'line.starts_with("error:") || line.ends_with(" FAILED") || line.starts_with("(fail)")',
           'Stack::Cargo => {let expected = command.split_ascii_whitespace()', 'let n = running.take()?',
           'answer::parse_counts(before)?.passed != n as usize', 'passed = passed.checked_add(n)?; finished += 1;',
           'if running.is_some() || passed != total || finished != expected.max(1) {return None;}',
           'Stack::Bun => {if !lines.clone().next()?.starts_with("bun test v")', 'line.starts_with("(pass) ")).count() != counts.passed',
           'if ran.parse::<u32>().ok()? != total', 'number.parse::<u32>().ok()? == 0', 'Some((suite, total))', final=True)
    follow(source, "Draft::observe", "assistant.retry.is_some() || assistant.reroutes.as_ref().is_some_and(|v| !v.is_empty()) "
           "|| assistant.error.is_some() || assistant.time.completed.is_none() || assistant.rating == Some(msg::Rating::Down) || self.steps >= 64 {return None;}",
           "self.route.get_or_insert_with(|| route.clone()) != &route", "self.final_message = Some(assistant.id.clone());",
           "if tool.executed == Some(true) || !matches!(tool.state, msg::ToolState::Completed(_)) {return None;} "
           "let calls = verification::calls(&tool.encode()); if calls.is_empty() || calls.len() > 64 {return None;}",
           'for call in &calls {if self.actions >= 256 || text(call, "status") != Some("completed") '
           '|| verification::field(call, "executed") == Some(&JsonValue::Bool(true)) {return None;}',
           '"shell" => {let command = text(verification::field(call, "input")?, "command")?;',
           'let digest = sha256(&command.split_ascii_whitespace().collect::<Vec<_>>().join(" ")); '
           'if !verification::passed(call) || !self.checks.contains(&digest) || !self.observed.insert(digest) {return None;} '
           'let (stack, n) = verified_suite(command, answer::output(call)?)?; if stack != self.stack {return None;} '
           'self.passed = self.passed.checked_add(n)?; self.verified_at = Some(assistant.id.clone());',
           '"session_control" => match text(verification::field(call, "input")?, "action")? {"history" => {'
           'if let Some(reused) = reused_fact(call) {self.history_calls += 1; self.reused_fact |= reused;}} "get" | "todos" => {} _ => return None}, '
           '"task_complete" | "todowrite" => {} _ => return None}}} Some(())', final=True)
    check_receipt_first(follow)
    follow(source, "Detector::prepare", "let draft = self.draft?; let agent = draft.agent.clone()?; let final_message = draft.final_message.clone()?; "
           "let owner = services.store.get_async(id).await.ok()??;",
           "if self.disqualified || owner.location != services.location || owner.parent_id.is_some() || owner.fork.is_some() || "
           "owner.origin.is_some() || owner.revert.is_some() || owner.time.archived.is_some() || owner.time.removed.is_some() {return None;}",
           "let access = Access::open(&services.store, &recall.memory, &recall.permissions, services.configuration.as_ref()?, &owner, &agent).await?; "
           "let repository = sha256(access.scope().repository);", "session_id: id.clone(), input_id: draft.input.clone()",
           "let progress = services.store.history_progress(&anchor, &agent).await.ok()?;",
           "let verified = draft.observed == draft.checks && draft.passed > 0 && draft.verified_at.as_ref().is_some_and(|at| at != &final_message);",
           "let family = draft.family(&repository, &agent, draft.route.as_ref()?)?; let proof = draft.proof(); "
           "let history = progress.map(|p| History::observed(p, &draft)); "
           "let strategy = plan.filter(|p| p.input == draft.input && p.family == family && p.proof == proof)"
           ".map(|plan| Strategy {revision: Revision::ReceiptFirstV1, reference: plan.reference, sent: false, "
           "followed: history.and_then(|h| h.reused_fact)}); "
           "Some(Prepared {input: draft.input, final_message, agent, project: owner.project_id.as_lossless().clone(), started: draft.start, at: Instant::now(),",
           "record: Record {repository, family, proof, owner: owner_key(id.as_lossless()), event: String::new(), time: 0, verified, "
           "actions: draft.actions, lookups: draft.lookups, steps: draft.steps, tests: draft.passed, history, strategy, duration: 0}})", final=True)
    follow(runner + "mod.rs", "Local::finish_harness_run", "Ok(()) => RunOutcome::Succeeded", "recorded?; let Some(start) = run.after.take()",
           "let plan = run.plan.take(); drop(run); let previous = self.harness_marks().take(session);",
           "harness_hooks::Checkpoint::scan(store, id, previous, start)", "let Ok(Some(mut checkpoint)) = checkpoint else",
           "if outcome != RunOutcome::Succeeded || checkpoint.unanswered() {self.harness_marks().save(session, checkpoint);}",
           "let success = checkpoint.success.take(); if let Some((family, agent, trigger)) = checkpoint.scoped_trigger(&self.0.services, recall, session).await "
           "{hooks.engine.schedule(session.clone(), family, agent, trigger);} else if let Some(detector) = success "
           "&& let Some(work) = detector.prepare(&self.0.services, recall, session, plan).await {self.0.services.store.pipeline.checked.stage(session.clone(), work);}} Ok(())", final=True)


def check_verified_completion(sources, follow, errors):
    session = CORE + "session/"
    source = session + "runner/success.rs"
    pipeline = session + "read_pipeline.rs"
    completion = session + "completion.rs"
    if "checked:super::runner::success::Pending," not in declaration_body(sources[pipeline], "pub struct ReadPipeline {", "\n}"):
        errors.append(f"missing pending local suite observations: {pipeline}#ReadPipeline")
    follow(source, "Pending::stage", "pending.retain(|_, value| value.at.elapsed() < PUBLISH_WITHIN); "
           "if pending.len() < CAP {pending.insert(id, work);}")
    follow(source, "Pending::take", ".remove(id).filter(|value| value.at.elapsed() < PUBLISH_WITHIN)", final=True)
    follow(session + "execution.rs", "RuntimeDrain::settled", "if !lifecycle(&store, &id, Some(terminal.clone())).await? {return Ok(());} "
           "if terminal == Terminal::Succeeded {let coordinated = Arc::new(|| Execution::global().map_or_else(Vec::new, Execution::active)); "
           "Completion::new(store.clone(), jobs).complete(&id, coordinated).await?;}")
    follow(completion, "Completion::complete", "self.commit(session_id, active).await.map(drop)", final=True)
    follow(completion, "candidate_is_current", "let Some(current) = candidate(reader, session_id)? else {return Ok(false);}; "
           "Ok(current == *expected && reader.get::<EventTable>(&key(&current.id.as_str().into()))?.is_none() "
           "&& !unfinished(reader, jobs, session_id, active)?)", final=True)
    follow(completion, "Completion::commit", "let Some(candidate) = candidate(&mut reader, session_id)? else {return Ok(None);};",
           "if reader.get::<EventTable>(&key(&candidate.id.as_str().into()))?.is_some() || unfinished(&mut reader, &self.jobs, session_id, &active)? "
           "{return Ok(None);} let (open, reviews) = super::review_fold::family_open(&snapshot, session_id.as_lossless())?; "
           "if open > 0 {return Ok(None);} drop(snapshot); let pipeline = self.sessions.pipeline.clone();",
           "self.sessions.client.submit(move |tx| {if !reviews.holds(tx)? {return Ok(None);} let mut reader = Reader::Transaction(tx); "
           "let publishable = candidate_is_current(&mut reader, &jobs, &session_id, &active, &candidate)?; if !publishable {return Ok(None);} "
           "let appended = tables::append(tx, &NewEvent {id: candidate.id.as_str().into(), aggregate_id: session_id.as_lossless().clone(),",
           'type_: COMPLETED.into(), data: ObjectEncoder::new().field("sessionID", &session_id).field("inputID", &candidate.input_id)'
           '.field("assistantMessageID", &candidate.assistant_message_id).finish()}, None)?; match appended {Append::Appended(event) => {'
           'let published = receipt(&event).map_err(|error| tx.reject(error))?; if let Some(evidence) = pipeline.checked.take(&session_id) {'
           'evidence.publish(tx, &published).map_err(|error| tx.reject(error))?;} Ok(Some(published))} '
           '_ => Err(tx.reject(Error::Rejected("completion did not append")))}})?.await', final=True)
    follow(source, "Prepared::publish", "let id = receipt.session_id.as_lossless(); if self.input != receipt.input_id "
           "|| self.final_message != receipt.assistant_message_id || self.record.owner != owner_key(id) || self.at.elapsed() >= PUBLISH_WITHIN {return Ok(());}",
           "let Some(consent) = tx.get::<ConsentTable>(&tuple_key(&[KeyPart::I64(1)]))? else {return Ok(());}; "
           "if consent.enabled != 1 || consent.notice_version != ycoding_schema::telemetry::CURRENT_NOTICE_VERSION "
           "|| consent.decided_at < 0 || consent.decided_at >= self.started || self.started > receipt.created {return Ok(());}",
           "let Some(owner) = tx.get::<SessionTable>(&key(id))? else {return Ok(());}; "
           "if owner.time_removed.is_some() || owner.time_archived.is_some() || owner.revert.is_some() || owner.project_id != self.project "
           '|| owner.agent.as_ref().is_some_and(|a| a != &self.agent) || owner.scope.as_str() != Some("bound") '
           '|| owner.parent_id.is_some() || owner.fork_session_id.is_some() || owner.origin.is_some() {return Ok(());}',
           'let Some(admission) = tx.get::<AdmissionReceiptTable>(&key(self.input.as_lossless()))? else {return Ok(());}; '
           'if &admission.session_id != id || admission.time_created <= consent.decided_at || admission.caused_by.is_some() '
           '|| admission.input_origin.as_ref().and_then(|v| v.as_str()) != Some("direct") || admission.coordination_group_id.is_some() {return Ok(());}',
           "let Some(message) = tx.get::<MessageTable>(&key(self.final_message.as_lossless()))? else {return Ok(());}; "
           "if &message.session_id != id || !matches!(message.info()?, msg::Info::Assistant(reply) if reply.rating != Some(msg::Rating::Down) "
           "&& reply.error.is_none() && reply.time.completed.is_some() && reply.agent == self.agent) {return Ok(());}",
           "let mut window = Window::load(tx)?.unwrap_or_default(); let now = receipt.created; "
           "self.record.event = sha256(&stringify_json(&receipt.id.encode())); self.record.time = now; self.record.duration = now - self.started;",
           "window.0.retain(|value| {value.time >= consent.decided_at.max(now.saturating_sub(TTL)) && value.owner != self.record.owner}); "
           "if window.0.len() >= CAP {window.0.remove(0);} window.0.push(self.record); window.save(tx, now)", adjacent=True, final=True)


def check_verified_window(sources, follow, errors):
    source = CORE + "session/runner/success.rs"
    resources = "apps/store/src/resources/operations.rs"
    records = "apps/store/src/resources/records.rs"
    for field, value in (("CAP: usize", "64"), ("DAY: i64", "86_400_000"), ("TTL: i64", "30*DAY"),
                         ("PUBLISH_WITHIN: Duration", "Duration::from_secs(60)")):
        if declaration_body(sources[source], "const " + field + " = ", ";") != value:
            errors.append(f"unbounded verified work: {source}#{field}")
    history = declaration_body(sources[source], "struct History {", "\n}")
    if not history.endswith('#[serde(default,skip_serializing_if="Option::is_none")]reused_fact:Option<bool>,'):
        errors.append(f"missing optional receipt qualification: {source}#History")
    record = declaration_body(sources[source], "struct Record {", "\n}")
    if 'tests:u32,history:Option<History>,#[serde(default,skip_serializing_if="Option::is_none")]strategy:Option<Strategy>,' not in record:
        errors.append(f"lost history or optional strategy at persistence: {source}#Record")
    if declaration_body(sources[source], "struct Strategy {", "\n}") != "revision:Revision,reference:String,sent:bool,followed:Option<bool>,":
        errors.append(f"incomplete stored receipt strategy: {source}#Strategy")
    follow(source, "Window::load", "match tx.get::<KvTable>(&key(&VERIFIED_WINDOW.into())) {Ok(Some(row)) => Ok(Self::decode(row.value.value())), "
           "Ok(None) | Err(Error::UnregisteredTable(_)) => Ok(None), Err(error) => Err(error)}", final=True)
    follow(source, "Window::decode", "-> Option<Self> {if !matches!(value, JsonValue::Array(items) if items.len() <= CAP) {return None;}",
           "let mut window: Self = serde_json::from_str(&stringify_json(value)).ok()?; window.validate_strategies(); Some(window)", adjacent=True, final=True)
    follow(source, "Window::validate_strategies", "&mut self) {for index in 0..self.0.len() {let (prior, rest) = self.0.split_at_mut(index); let row = &mut rest[0];",
           "let Some(strategy) = &mut row.strategy else {continue;};",
           "if !prior.iter().any(|p| {p.event == strategy.reference && p.supports_receipt_first() && p.family == row.family "
           "&& p.repository == row.repository && p.proof != row.proof && p.owner != row.owner}) {row.strategy = None;}",
           "else if strategy.followed != row.history.and_then(|h| h.reused_fact) {strategy.followed = None;}}", adjacent=True, final=True)
    follow(source, "Window::save", "-> Result<(), Error> {self.validate_strategies();",
           "let key = &VERIFIED_WINDOW.into(); if self.0.is_empty() {resources::remove_kv(tx, key)?; return Ok(());}",
           'let encoded = serde_json::to_string(self).map_err(|_| Error::Rejected("Invalid verified work"))?;',
           'let value = parse_json(&encoded).map_err(|_| Error::Rejected("Invalid verified work"))?;',
           "resources::set_kv(tx, key, &Document::new(value)?, now)", adjacent=True, final=True)
    follow(source, "Window::read", "let doc = resources::get_kv(snapshot, &VERIFIED_WINDOW.into()).ok()??; Self::decode(doc.value())", final=True)
    follow(resources, "set_kv", "let old = tx.get::<KvTable>(&key(key_))?; KvTable::put(tx, &Kv {key: key_.clone(), value: value.clone(), "
           "time_created: old.map_or(now, |row| row.time_created), time_updated: now})", final=True)
    follow(resources, "get_kv", "Ok(snapshot.get::<KvTable>(&key(key_))?.map(|row| row.value))", final=True)
    follow(resources, "remove_kv", "tx.delete::<KvTable>(&key(key_))", final=True)
    follow(source, "Window::summary", "let owners = repositories.iter().map(|id| sha256(id)).collect::<BTreeSet<_>>(); "
           "let mut result = Summary::default(); let mut matched = BTreeMap::new(); let mut supporting = BTreeSet::new();",
           "for row in self.0.iter().filter(|v| {v.time >= since.max(now.saturating_sub(TTL)) && v.time <= now && owners.contains(&v.repository)}) {"
           "result.tasks += 1; if let Some(strategy) = &row.strategy && supporting.contains(&strategy.reference) {"
           "result.planned += 1; result.followed += u64::from(strategy.followed == Some(true)); "
           "result.unobserved += u64::from(strategy.followed.is_none());} if row.supports_receipt_first() {supporting.insert(&row.event);} "
           "if !row.verified {continue;} result.verified += 1; result.tests += u64::from(row.tests); result.actions += u64::from(row.actions);",
           "if let Some(p) = row.history {result.known += 1; result.searches += u64::from(p.attempts); result.scans += u64::from(p.scans); "
           "result.reused += u64::from(p.reuses); result.ranges += u64::from(p.ranges); result.bytes += p.bytes;}",
           "let prior = matched.entry(&row.family).or_insert(row); if prior.owner != row.owner && prior.proof != row.proof {result.comparable += 1;} "
           "if row.lookups > 1 || row.history.is_some_and(|p| p.scans > 1) {result.opportunities += 1;}} (result.tasks > 0).then_some(result)",
           adjacent=True, final=True)
    follow(CORE + "telemetry/mod.rs", "prune", "crate::session::runner::success::expire(tx, cutoff)?;")
    follow(source, "expire", "let Some(mut window) = Window::load(tx)? else {return Ok(());}; let prior = window.0.len(); "
           "window.0.retain(|value| value.time >= cutoff); if window.0.len() != prior {window.save(tx, cutoff)?;} Ok(())", final=True)
    follow(source, "revoke", "let Some(mut window) = Window::load(tx)? else {return Ok(());}; let digest = owner_key(owner); let prior = window.0.len(); "
           "window.0.retain(|value| value.owner != digest); if window.0.len() != prior {window.save(tx, now)?; "
           "ycoding_store::analytics::privacy_changed(tx, Vec::new(), false)?;} Ok(())", final=True)
    revoke = "{super::runner::success::revoke(tx, &event.aggregate_id, event.created)?;}"
    follow(CORE + "session/projector.rs", "fold_decoded", 'if matches!(event.type_.as_str(), Some("session.moved.1" | "session.revert.staged.1" '
           '| "session.revert.committed.1" | "session.archived.2" | "session.deleted.2" | "session.input.deleted.1")) '
           '|| (event.type_.as_str() == Some("session.message.rated.1") && object.optional::<ycoding_schema::session_message::Rating>("rating")'
           '.map_err(record_error)? == Some(ycoding_schema::session_message::Rating::Down))' + revoke,
           'if next.goal.as_ref().and_then(|g| g.rework).unwrap_or(0) > super::autonomy::State::read(row.autonomy.as_ref()).goal'
           '.and_then(|g| g.rework).unwrap_or(0)' + revoke)
    consent = declaration_body(sources[records], 'table!(ConsentTable, Consent, "telemetry_consent", {', "\n});")
    if not consent.endswith("super::operations::forget_verified_window(tx)?;crate::analytics::privacy_changed(tx,Vec::new(),false)?;"):
        errors.append(f"verified work survives consent change: {records}#ConsentTable")
    follow(resources, "ConsentTable::delete", "if deleted {forget_verified_window(tx)?; analytics::privacy_changed(tx, Vec::new(), false)?;} Ok(deleted)", final=True)
    follow(resources, "forget_verified_window", "if tx.registered::<KvTable>() {remove_kv(tx, &VERIFIED_WINDOW.into())?;} Ok(())", final=True)


def check_learning_sources(follow):
    runtime = RUNTIME + "production.rs"
    composition = RUNTIME + "production/composition.rs"
    root = CORE + "feature_value.rs"
    ledger = CORE + "harness/ledger.rs"
    budget = REFINEMENT + "budget.rs"
    follow(runtime, "Core::production_registered", "composition::Composition::start_reports_for_version(",
           "globals::Globals::start_with_catalog(", "Core::bootstrap(")
    follow(runtime, "Factory::compose", "self.compose_started(services, prepared, boot, previous)")
    follow(runtime, "Factory::compose_started", 'harness_config::resolve(prepared.disk.values("harness"))',
           ".filter(ycoding_core::session::harness_config::Resolved::active)",
           "if harness.is_some() && let Some(directory) = harness_directory(roots, repository.as_ref())?",
           "let ledger = Arc::new(ycoding_core::harness::Ledger::new(directory))",
           "let engine = ycoding_core::harness::Engine::new(ledger.clone(),",
           "runner.install_harness(ycoding_core::session::runner::harness_hooks::Hooks::new(engine))",
           "self.globals.usage_views.track_harness(&roots.data, &ledger);", "self.wake_usage();")
    follow(runtime, "harness_directory", 'roots.data.join("repositories").join(key).join("harness")')
    follow(runtime, "Factory::wake_usage", "self.globals.composition.wake().notify()")
    follow(RUNTIME + "production/globals.rs", "Globals::start_with_catalog",
           "let views = ycoding_core::usage_view::Service::new(",
           "let usage_dashboard = ycoding_core::usage_dashboard::Service::new(views.clone(),",
           "usage_dashboard, usage_views: views,", "globals.composition.bind_reports(&client, globals.usage_views.clone(),")
    follow(composition, "Composition::bind_reports", "= Some(Inputs { views, quota: quota.clone()",
           "let observation = client.observe_commit_batches(move |tables| {",
           "if tables.iter().any(|table| is_usage_table(table)) { wake.notify_usage(); }",
           "*self.observation.lock().unwrap_or_else(PoisonError::into_inner) = observation")
    follow(composition, "is_usage_table", "ycoding_core::usage_view::USAGE_SOURCE_TABLES.contains(&table) || matches!(table,",
           "analytics::DeliveryTable::NAME | analytics::facts::BackfillTable::NAME | resources::CredentialTable::NAME)")
    follow(composition, "Wake::notify", "self.notify_usage()")
    follow(composition, "Wake::notify_usage", "self.sender.try_send(())")
    follow(composition, "maintain", "maintain_usage(&client, inputs, &wake, incoming, &waiting_for_usage_cells)")
    follow(CORE + "usage_view.rs", "Service::track_harness", "self.harness.track(data, ledger)")
    follow(root, "Sources::track", "if ledger.usage_key(data).is_none() { return; }",
           "active.retain(|s| s.owner.strong_count() > 0)", "let owner = Arc::downgrade(ledger)",
           "if active.len() < 32 && !active.iter().any(|s| s.owner.ptr_eq(&owner))",
           "active.push(Source { data: data.to_path_buf(), owner })")
    follow(ledger, "Ledger::usage_key", "let key = self.repository()?",
           '(self.directory == data.join("repositories").join(key).join("harness")).then_some(key)')
    follow(root, "Sources::collect", "let Some(since) = since else { return Learning::default(); }",
           ".filter_map(|s| Some((s.data.clone(), s.owner.upgrade()?)))",
           "let Some((data, _)) = active.first() else { return Learning::default(); }",
           "let mut owners = Vec::new();", "let mut comparison = Comparison::default();", "let mut keys = BTreeSet::new();",
           "let mut rows = Vec::new();",
           "for (root, ledger) in &active", "let Some(key) = ledger.usage_key(data) else {continue;}",
           "if root != data || !keys.insert(key) {continue;}", "owners.push(Arc::downgrade(ledger))",
           "if ledger.accumulate_since(since, &mut comparison).is_err() {comparison.incomplete = true;}",
           "if let Some(value) = lesson_comparison(&comparison) { rows.push(value); }",
           "match refinement::latest_discovery(data, &keys, since) { Ok(Some(cycle)) => rows.extend(discovery_comparison(&cycle)), Ok(None) => {}",
           'Err(_) => {if let Some(mut value) = row("learning.discovery", "local_paired", "source_check", '
           '"Local discovery history unavailable. No effect can be inferred.") {value.status = "unavailable".into(); '
           'value.reason = Some("history_unavailable".into()); rows.push(value);}}}',
           "match refinement::latest(data, &keys, since) { Ok(Some(latest)) => rows.extend(trial_comparison(&latest)), Ok(None) => {}",
           'Err(_) => { if let Some(mut value) = row("service.harness_trial", "paired_holdout", "held_out_task", '
           '"Trial history unavailable; no outcome or cost can be inferred.") {value.status = "unavailable".into(); '
           'value.reason = Some("history_unavailable".into()); rows.push(value);}}}',
           "if let Some(summary) = checked.and_then(|w| w.summary(&keys, since, chrono::Utc::now().timestamp_millis())) "
           "{rows.extend(comparison::verified_comparison(&summary));} Learning { rows, owners }", final=True)
    follow(ledger, "Trial::confirmed", "self.attempts.values().any(|attempt| attempt.dispatched && attempt.outcome == Some(Transport::Confirmed))")
    follow(ledger, "Family::count", "totals.overlap += u64::from(self.trials.len() > 1)",
           "let arm = if self.withheld { &mut totals.withheld } else { &mut totals.offered }", "arm.families += 1",
           "for trial in trials { totals.eligible += 1; arm.assignments += 1;", "missing_follow_up |= !trial.returned",
           "confirmed |= trial.confirmed()", "pending |= trial.attempts.is_empty()", "unknown |= trial.incomplete",
           "recurring |= trial.returned && trial.reason == Reason::ToolError", "path_failures |= trial.returned && trial.reason == Reason::Path",
           "attempted |= attempt.dispatched", "unknown |= attempt.dispatched && attempt.outcome.is_none()",
           "let expired = now.saturating_sub(self.assigned_ms) >= OBSERVATION_MS", "let timed_out = expired && (missing_follow_up || pending)",
           "unknown |= evicted || ambiguous || timed_out || now < self.assigned_ms", "arm.confirmed += u64::from(confirmed)",
           "arm.delivered += u64::from(confirmed && !self.withheld)", "arm.pending += u64::from(pending && !expired && !evicted)",
           *(f"arm.{field} += u64::from({field})" for field in ("attempted", "rejected", "aborted", "superseded", "ambiguous", "retried",
                                                             "unknown", "timed_out", "evicted", "recurring", "path_failures")),
           "totals.incomplete |= unknown || pending || !expired || !confirmed")
    follow(ledger, "Ledger::accumulate_since", "let trials = self.trials(&index.book)?",
           "f.assigned_ms >= since && f.assigned_ms <= now", "family.count(totals, family.trials.values(), now, false); included = true;",
           "if included { totals.as_of_ms = totals.as_of_ms.max(trials.updated_ms)",
           "totals.incomplete |= trials.incomplete || trials.evicted.eligible != 0 || !trials.exclusions.is_empty()")
    follow(budget, "latest", "retained(data, |row| { row.discovery.is_none() && row.started_ms >= since && keys.contains(row.repository.as_str()) })?.into_iter().next()")
    follow(budget, "latest_discovery", "let mut state = recent_journal(&directory)?; let selected = state.learning.iter_mut()",
           ".filter(|(key, _)| keys.contains(key.as_str())).filter_map(|(_, history)| history.active())",
           ".filter(|cycle| cycle.started_ms >= since).max_by_key(|cycle| cycle.started_ms); Ok(selected.cloned())", adjacent=True, final=True)
    follow(budget, "recent_journal", "let mut state = journal(directory)?; state.rows.retain(|row| row.started_ms >= now() - 7 * DAY); state.retain_history(); Ok(state)", final=True)
    follow(budget, "retained", "let mut rows = journal(&directory)?.rows", "recover(&directory, &mut rows)?",
           "let cutoff = now() - 7 * DAY", "rows.retain(|row| eligible(row) && row.started_ms >= cutoff); rows.reverse(); Ok(rows)")


@lru_cache(maxsize=64)
def declaration_body(source, start, end, *, compact=True):
    if source.count(start) != 1:
        return ""
    before, _, rest = source.partition(start)
    body, closed, _ = rest.partition(end)
    if not closed or re.search(r"#\[cfg\(test\)\]\s*$", before):
        return ""
    body = re.sub(r"//[^\n]*", "", body)
    return compact_expression(body) if compact else body


def check_cache_producers(sources, follow, errors):
    usage = CORE + "session/usage.rs"
    runner = CORE + "session/runner/mod.rs"
    helper = CORE + "tools/policy/helper.rs"
    request = CORE + "session/provider_request.rs"
    records = "apps/store/src/resources/records.rs"
    codec = "apps/store/src/session/codec.rs"
    follow("apps/ai/src/route.rs", "normalize_input_usage", "let read = count(read); let write = count(write);",
           "let read = read.map(|read| input.map_or(read, |input| read.min(input)))",
           "let write = write.map(|write| remaining.map_or(write, |remaining| write.min(remaining)))",
           "cache_read_input_tokens: read, cache_write_input_tokens: write, ..Default::default()")
    follow(usage, "valid_counter", "value.is_some_and(|value| value.is_finite() && value >= 0.0)")
    follow(usage, "safe", "value.filter(|value| value.is_finite() && *value >= 0.0).unwrap_or(0.0)")
    follow(usage, "tokens", '.field("cache", &ObjectEncoder::new() '
           '.field("read", &safe(usage.and_then(|usage| usage.cache_read_input_tokens))) '
           '.field("write", &safe(usage.and_then(|usage| usage.cache_write_input_tokens))).finish())')
    follow(usage, "AttemptUsage::default", "counts: [0.0; 5]", "usage_reported: true, read_reported: true, write_reported: true")
    follow(usage, "AttemptUsage::missing", "usage_reported: false, read_reported: false, write_reported: false, ..Self::default()")
    follow(usage, "AttemptUsage::reported", "let tokens = tokens(Some(report)); let normalized = ycoding_schema::token_usage::Info::decode(&tokens)",
           "let counts = [normalized.input.get(), normalized.output.get(), normalized.reasoning.get(), "
           "normalized.cache.read.get(), normalized.cache.write.get()]; "
           "let cost = estimated_cost_from_llm(costs, report, &tokens, route_id, context_used); "
           "let usage_reported = complete(report, route_id); Self {counts, cost,",
           "read_reported: valid_counter(report.cache_read_input_tokens), write_reported: valid_counter(report.cache_write_input_tokens)")
    follow(usage, "AttemptUsage::observe", "let attempt = finish.usage.as_ref().map_or_else(Self::missing, |report| { Self::reported(report,",
           "*self = self.add(attempt);")
    follow(usage, "AttemptUsage::add", "counts: std::array::from_fn(|index| self.counts[index] + next.counts[index])",
           "read_reported: self.read_reported && next.read_reported, write_reported: self.write_reported && next.write_reported")
    follow(usage, "AttemptUsage::tokens", "let [input, output, reasoning, read, write] = self.counts;",
           '.field("cache", &ObjectEncoder::new().field("read", &read).field("write", &write).finish())')
    follow(runner, "Work::settle_handoff", "if sends == 0 {return;}", "self.attempts.fetch_add(sends, Ordering::Relaxed);",
           "for offset in 0..sends - 1", "*earlier = earlier.add(AttemptUsage::missing());")
    follow(runner, "Work::request_usage", "let prior = *self.abandoned_usage.lock()", "prior.add(current.or(latest.as_ref())"
           ".map_or_else(AttemptUsage::missing, |report| { AttemptUsage::reported(report, costs, route_id, context_used) }))")
    follow(runner, "Local::record_request", "let totals = work.request_usage(usage, costs, route_id, context_used); "
           "let tokens = totals.tokens(); let reported = settlement.map(",
           "let fields = provider_request::recorded_fields(", ".with_usage(totals)", "attempts: work.attempts.load(std::sync::atomic::Ordering::Relaxed), "
           "cache_read_reported: settlement.map(|_| totals.read_reported), cache_write_reported: settlement.map(|_| totals.write_reported)",
           "cost: totals.cost, tokens: &tokens", '"session.provider.request.recorded", fields,')
    follow(runner, "Local::reroute", "let totals = work.request_usage(None, &costs, &route_id, None);",
           '"session.provider.request.recorded", provider_request::recorded_fields(', ".with_usage(totals)",
           "attempts: work.attempts.load(std::sync::atomic::Ordering::Relaxed), cache_read_reported: Some(totals.read_reported), "
           "cache_write_reported: Some(totals.write_reported)", "tokens: &totals.tokens()", "projector::append(tx, abandoned)?")
    follow(helper, "Settlement::next", "Event::Finish(finish) if !self.has_finish => Some(finish)", "if let Some(finish) = finish {",
           "self.totals.observe(finish, self.input.costs, self.input.request, self.input.clock.now())")
    follow(helper, "Settlement::submit", "let attempts = self.handoff.as_ref().map_or(1, |trace| trace.state().sends)",
           "self.totals = AttemptUsage::reported(&report, self.input.costs, &self.begin.route_id, None)",
           "if !self.has_usage || attempts > 1 {self.totals = self.totals.add(AttemptUsage::missing());", "pending.with_usage(self.totals)",
           "let now = self.input.clock.now(); let tokens = self.totals.tokens();",
           'let cache = source != "title" && (source == "decision" || self.has_finish || self.has_usage);',
           "let fields = provider_request::recorded_fields(", "attempts, cache_read_reported: cache.then_some(self.totals.read_reported), "
           "cache_write_reported: cache.then_some(self.totals.write_reported)", "cost: self.totals.cost, tokens: &tokens",
           "projector::append(tx, &request)?")
    follow(CORE + "voice_usage.rs", "record", "let cache = response.cached_input_tokens.map(count).transpose()?;",
           "cache_read_input_tokens: cache,", "let fields = provider_request::request_fields(",
           "attempts: 1, cache_read_reported: cache.map(|_| true), cache_write_reported: None,", "tokens: &usage::tokens(Some(&report))")
    follow(request, "recorded_fields", "pending.measured(request_fields(begin, &pending.id, pending.request, completion), completion.attempts)")
    follow(request, "request_fields", '.field("attempts", &f64::from(completion.attempts))',
           '.optional("cacheReadReported", &completion.cache_read_reported).optional("cacheWriteReported", &completion.cache_write_reported)',
           '.field("tokens", completion.tokens)')
    follow(CORE + "session/projector.rs", "fold_decoded", 'Some("session.provider.request.recorded.1" | "session.provider.request.recorded.2" '
           '| "session.provider.request.recorded.3") => super::provider_request::apply(tx, &object, &event.aggregate_id)?')
    flags = "cache_read_reported: reported.map(i64::from), cache_write_reported: written.map(i64::from), usage_reported, "
    follow(request, "apply", "if tx.get::<RequestTable>(&key(&id))?.is_some() { return Ok(()); }",
           'let tokens: token_usage::Info = object.field("tokens").map_err(record_error)?;',
           'let reported: Option<bool> = object.optional("cacheReadReported").map_err(record_error)?; '
           'let written: Option<bool> = object.optional("cacheWriteReported").map_err(record_error)?;',
           "let mut tokens_document = Document::from_domain(&tokens)?;", "tokens_document = measurement.attach(tokens_document)",
           "RequestTable::insert(tx, &Request {", flags + "timing: timing_document.clone(), cost: cost_value, tokens: tokens_document.clone()",
           "if tx.get::<UsageAnalyticsRequestTable>(&key(&id))?.is_none()", "UsageAnalyticsRequestTable::insert(tx, &UsageAnalyticsRequest {",
           flags + "tokens: tokens_document, cost: cost_value")
    for row, table in (("Request", "session_provider_request"), ("UsageAnalyticsRequest", "usage_analytics_request")):
        follow(records, row + "::fields", "(&mut self.tokens, &mut self.cache_write_reported)")
        start = f'table!(versioned 4 write 3 with RequestCoverage, {row}Table, {row}, "{table}", {{'
        shape = declaration_body(sources[records], start, "}, r, key(&r.id),")
        fields = ("cache_read_reported:Option<i64>", "tokens:Document<token_usage::Info>",
                  "3=>usage_reported:Option<i64>,4=>cache_write_reported:Option<i64>")
        if not all(shape.count(field) == 1 for field in fields):
            errors.append(f"missing versioned cache counter coverage: {records}#{row}")
    follow(records, "RequestCoverage::pack", "let (tokens, reported) = record.fields();",
           "if reported.is_none() && tokens.measurement().is_none() { return Ok(record); }",
           'if let Some(value) = *reported { check(matches!(value, 0 | 1), "cache_write_reported")?; '
           "if object.insert(CACHE_WRITE.into(), JsonValue::Bool(value == 1)).is_some()",
           "*tokens = Document::new(JsonValue::Object(object))?; Ok(record)")
    follow(records, "RequestCoverage::unpack", "let (tokens, reported) = self.fields();", "let cache = CACHE_WRITE.into();",
           "if let Some(JsonValue::Bool(value)) = object.get(&cache) { *reported = Some(i64::from(*value)); object.remove(&cache); }",
           "*tokens = Document::new(JsonValue::Object(object))?;")
    table = declaration_body(sources[codec], "macro_rules! table {", "\n}")
    if not all(table.count(edge) == 1 for edge in ("$(ifversion==$write{$codec::unpack(&mutrecord)?;})?", "$(let$r=$codec::pack($r)?;)?")):
        errors.append(f"missing request field codec: {codec}#table")
    follow(CORE + "usage_view.rs", "Service::prepare", "let rows = readable::<UsageAnalyticsRequestTable>(&snapshot,",
           "let model = row.model.domain()?;", "if let Some(features) = &mut features { features.request(&row, &model, timing.as_ref()); }")


def check_cache_subtotals(sources, follow, errors):
    path = FEATURE + "requests.rs"
    follow(CORE + "feature_value.rs", "row", "context_tokens: None, latency_samples: None",
           "task_class: None, tokens: None, cache_read_tokens: None, cache_write_tokens: None, arms: None")
    follow(path, "CacheSubtotal::add", "reported: Option<i64>) { let value = value.get(); "
           "if value > 0.0 || (value == 0.0 && reported == Some(1)) { *self.tokens.get_or_insert(0.0) += value; } "
           "self.reported += u64::from(reported == Some(1));", final=True)
    follow(path, "Projection::request", "if request.attempts < 0 || request.time_created < 0 {self.skipped += 1; return;}",
           "let measured = request.measurement().filter(|m| m.version == 2);",
           "let tokens = (request.attempts > 0).then(|| request.tokens.domain().ok()).flatten(); "
           "let reported = measured.is_some_and(|m| m.reported_attempts > 0) || request.usage_reported == Some(1);",
           'for id in [Some("service.provider"), source].into_iter().flatten() {let totals = self.requests.entry(id).or_default();',
           "else { totals.legacy += 1; } if let Some(usage) = &tokens { "
           "totals.cache_read.add(usage.cache.read, request.cache_read_reported); "
           "totals.cache_write.add(usage.cache.write, request.cache_write_reported); "
           "if reported { let sums = totals.token_totals.get_or_insert([0.0; 3]); "
           "for (sum, value) in sums.iter_mut().zip([usage.input, usage.output, usage.reasoning]) { *sum += value.get(); } } }")
    follow(path, "Totals::finish", "self.cache_read.reported, self.cache_write.reported,", "value.known_cost = self.all.spend.amount();",
           "value.cache_read_tokens = self.cache_read.tokens.map(Finite::new).transpose().ok()?; "
           "value.cache_write_tokens = self.cache_write.tokens.map(Finite::new).transpose().ok()?; "
           "if let Some([input, output, reasoning]) = self.token_totals { value.tokens = Some(token_usage::Info {",
           "cache: token_usage::Cache {read: value.cache_read_tokens.unwrap_or(Finite::new(0.0).ok()?), "
           "write: value.cache_write_tokens.unwrap_or(Finite::new(0.0).ok()?) } }); }")
    before_cache = publication_method(sources[path], "Projection::request").partition("ifletSome(usage)=&tokens")[0]
    before_fields = publication_method(sources[path], "Totals::finish").partition("value.cache_read_tokens=")[0]
    if "continue;" in before_cache or before_cache.count("return;") != 1:
        errors.append(f"cache evidence skipped before per-counter coverage: {path}#Projection::request")
    if before_fields.count("return") != 1:
        errors.append(f"cache evidence skipped before publication: {path}#Totals::finish")
    receipt = "Cache reads fully reported on {} requests; writes on {}. Cache subtotals include partial reports."
    if before_fields.count(receipt) != 1:
        errors.append(f"missing cache coverage receipt: {path}#Totals::finish")
    for symbol, steps in (
        ("Projection::request", ("request.tokens.domain(", "lettokens=", "letreported=", "totals.cache_read", "totals.cache_write")),
        ("Totals::finish", ("value.cache_read_tokens=", "value.cache_write_tokens=", "value.tokens=", "self.token_totals", "returnSome(value)")),
    ):
        body = publication_method(sources[path], symbol)
        for step in steps:
            if body.count(step) != 1:
                errors.append(f"missing or repeated cache subtotal binding: {path}#{symbol} needs exactly one {step}")


def check_cache_wire(sources, follow, errors):
    schema = "apps/schema/src/feature_value.rs"
    proto = "protocol/ycoding/v5/resources.proto"
    binding = GENERATED_V5 + "ycoding/v5/resources_pb.ts"
    contract = GENERATED_V5 + "contract.ts"
    domain = declaration_body(sources[schema], "crate::schema::record_type!(Row {", "});")
    optional = domain.partition("}{")[2]
    message = declaration_body(sources[proto], "message FeatureValue_Row {", "\n}")
    generated = declaration_body(sources[binding], 'export type FeatureValue_Row = Message<"ycoding.v5.FeatureValue_Row"> & {', "\n}", compact=False)
    fields = declaration_body(sources[contract], '"ycoding.v5.FeatureValue_Row": {', "\n  },")
    for name, tag in (("cacheReadTokens", 46), ("cacheWriteTokens", 47)):
        field = snake(name)
        descriptor = f'{{tag:{tag},name:"{name}",type:1,required:false,repeated:false,target:""}}'
        if domain.count(field + ":") != 1 or domain.count(f'"{name}"') != 1 or f'{field}:Finite=>"{name}"' not in optional:
            errors.append(f"missing optional cache subtotal: {schema}#Row.{field}")
        if message.count(name) != 1 or message.count(f"={tag};") != 1 or f"optionaldouble{name}={tag};" not in message:
            errors.append(f"missing or renumbered optional cache subtotal: {proto}#FeatureValue_Row.{name}")
        if generated.count(name) != 1 or not re.search(rf"^\s*{name}:\s*number\s*$", generated, re.M):
            errors.append(f"missing numeric cache subtotal: {binding}#FeatureValue_Row.{name}")
        if fields.count(f'tag:{tag},') != 1 or fields.count(f'name:"{name}"') != 1 or descriptor not in fields:
            errors.append(f"invalid optional cache subtotal descriptor: {contract}#FeatureValue_Row.{name}")
    follow(schema, "Report::decode_at", "let row = Row::decode_at(item, &here)?;",
           "|| row.cache_read_tokens.is_some_and(|read| { read.get() < 0.0 || row.tokens.as_ref().is_some_and(|t| t.cache.read != read) }) "
           "|| row.cache_write_tokens.is_some_and(|write| { write.get() < 0.0 || row.tokens.as_ref().is_some_and(|t| t.cache.write != write) })",
           'return Err(here.error(DecodeErrorKind::Expected("consistent feature evidence"))); } rows.push(row);')
    shared = "apps/shared/src/remote/usage-features.ts"
    if (declaration_body(sources[shared], "const row = ", "\n") != 'messages["ycoding.v5.FeatureValue_Row"]'
            or not declaration_body(sources[shared], "export type RemoteFeatureRow = ", "\n}").startswith("Fields<typeofrow>&{")
            or 'Extract<Scalar<T>,{required:false}>asF["name"]]?:F["target"]extends""?number:string'
            not in declaration_body(sources[shared], "type Fields<T extends Shape> = ", "\n}\n")):
        errors.append(f"missing optional row fields from the generated descriptor: {shared}#RemoteFeatureRow")
    follow(shared, "fields", "return record(value) && shape.fields.every((field) => { const item = value[field.name] "
           "if (item === undefined) return !field.required", "return field.type !== 1 || finite(item)")
    follow(shared, "validRow", "if (!fields(value, row) || !value.id",
           "if (value.cacheReadTokens !== undefined && value.cacheReadTokens < 0 || "
           "value.cacheWriteTokens !== undefined && value.cacheWriteTokens < 0) return false "
           "const tokens = value.tokens if (tokens !== undefined) { if (!record(tokens) || !record(tokens.cache) || "
           "![tokens.input, tokens.output, tokens.reasoning, tokens.cache.read, tokens.cache.write].every(finite)) return false "
           "if (value.cacheReadTokens !== undefined && value.cacheReadTokens !== tokens.cache.read || "
           "value.cacheWriteTokens !== undefined && value.cacheWriteTokens !== tokens.cache.write) return false }")


def check_cache_receipts(sources, follow, errors):
    terminal = TUI + "usage/features.rs"
    desktop = DESKTOP + "gpui_view/usage_page/features.rs"
    model = WEB + "usage-feature-model.ts"
    web = WEB + "usage-features.tsx"
    for path in (terminal, desktop):
        if declaration_body(sources[path], "const MISSING: &str = ", ";", compact=False) != '"not reported"':
            errors.append(f"missing cache subtotal label: {path}#MISSING")
    follow(terminal, "Usage::evidence", "parts.push(span(&tokens(row), TEXT))")
    follow(terminal, "tokens", "let tokens = row.tokens.as_ref();",
           'match observed.or_else(|| normalized.filter(|n| n.get() > 0.0)).map(Finite::get) { Some(0.0) => "0 reported".to_owned(), '
           'Some(n) if n.fract() == 0.0 => format!("≥{}", format_number(n)), Some(n) => format!("≥{n}"), None => MISSING.to_owned() }',
           "else if row.cache_read_tokens.is_none() && row.cache_write_tokens.is_none()",
           '("Cache read", row.cache_read_tokens, tokens.map(|t| t.cache.read)), ("Cache write", row.cache_write_tokens, tokens.map(|t| t.cache.write))] '
           '{ fields.push(format!("{label}: {}", subtotal(observed, normalized))); } fields.join(" · ")')
    follow(desktop, "detail", "let mut lines = receipt(row, date);")
    follow(desktop, "receipt", "let tokens = row.tokens.as_ref();",
           'match reported.or_else(|| normalized.filter(|n| n.get() > 0.)) { Some(n) if n.get() == 0. => "0 reported".to_owned(), '
           'Some(n) => format!("≥{}", n.get()), None => MISSING.to_owned() }; '
           'lines.push(format!("Reasoning {} · Cache read {} · Cache write {}", subtotal(None, tokens.map(|t| t.reasoning)), '
           "subtotal(row.cache_read_tokens, tokens.map(|t| t.cache.read)), subtotal(row.cache_write_tokens, tokens.map(|t| t.cache.write))))")
    follow(WEB + "usage-model.ts", "cacheCount", "if (tokens === undefined || !Number.isFinite(tokens) || tokens < 0 || "
           "(tokens === 0 && !reported)) return undefined return {value: tokens, lowerBound: reported !== true}")
    cache = declaration_body(sources[model], "export const hasFeatureCache = ", "\nexport const hasResources")
    resources = declaration_body(sources[model], "export const hasResources = ", "\n\n")
    if (cache != compact_expression("(row: RemoteFeatureRow) => row.cacheReadTokens !== undefined || row.cacheWriteTokens !== undefined || "
                                    "cacheCount(row.tokens?.cache.read) !== undefined || cacheCount(row.tokens?.cache.write) !== undefined")
            or not resources.endswith("||hasFeatureCache(row)")):
        errors.append(f"cache-only resources are hidden: {model}#hasFeatureCache")
    follow(model, "featureTokenBound", '){const observed = cacheCount(value) return observed ? `≥${featureNumber(observed.value)}` : "not reported"',
           final=True)
    follow(model, "featureCacheBound", '){const measured = side === "read" ? row.cacheReadTokens : row.cacheWriteTokens '
           'return measured === 0 ? "0 reported" : featureTokenBound(measured ?? row.tokens?.cache[side])', final=True)
    follow(web, "FeatureComparison", "const resources = createMemo(() => [...rows().values()].some(hasResources))",
           "<FeatureRow row={rows().get(id)!}", "<FeatureReceipt row={row()} report={publication()} day={filters().day} />")
    follow(web, "FeatureRow", '<Show when={hasFeatureCache(row())}><small>Cache read tokens {featureCacheBound(row(), "read")} '
           '· Cache write tokens {featureCacheBound(row(), "write")}</small></Show>')
    follow(WEB + "usage-feature-receipt.tsx", "FeatureReceipt", '<Show when={row().tokens || row().unit === "logical_request" || hasFeatureCache(row())}>',
           '</Show><Fact label="Reasoning tokens">{featureTokenBound(row().tokens?.reasoning)}</Fact> '
           '<Fact label="Cache read tokens">{featureCacheBound(row(), "read")}</Fact> '
           '<Fact label="Cache write tokens">{featureCacheBound(row(), "write")}</Fact></Show>')


def check_usage_notices(sources, follow, errors):
    view = CORE + "usage_view.rs"
    composition = RUNTIME + "production/composition.rs"
    follow(view, "Service::last_publication", "-> Option<Instant> { self.last_build.lock().unwrap_or_else(PoisonError::into_inner)"
           ".map(|(built, _)| built)", final=True)
    if publication_method(sources[view], "Service::publish_inner").count("self.last_build") != 1:
        errors.append(f"only completed accounting can advance the publication time: {view}#Service::publish_inner")
    follow(composition, "Composition::build", "let wake = Wake { usage_published: watch::Sender::new(())",
           "let signal = wake.clone()", "start_analytics(reports, source, signal,")
    follow(composition, "start_analytics", "let signal = wake.clone()", "maintain(reports, inputs, signal, incoming, runtime)")
    follow(composition, "Composition::usage_published", "-> watch::Sender<()> { self.wake.usage_published.clone()")
    follow(composition, "maintain_usage",
           "let mut views = None; let mut announced = None; let mut publication_retry = Duration::from_millis(250); loop {",
           "let source = inputs.lock()", 'if views.is_none() { if let Some(Err(error)) = contained("usage figures restore", || source.views.restore())',
           "views = Some(source.views.clone()); wake.usage_published.send_modify(|_| {}); }",
           "let mut needs_retry = false;", "Some(Ok(Maintenance::Pending)) => {needs_retry = true; wake.notify_usage();}",
           "let result = match maintained {Ok(false) => {std::thread::yield_now(); continue;} Ok(true) => {",
           'if let Some(Ok(Some(wait))) = contained("usage publication", || source.views.refresh_in()) { '
           "let wait = wait.min(next_usage_wait(crate::ids::now_millis(), needs_retry, None)); "
           "if matches!(incoming.recv_timeout(wait), Err(std::sync::mpsc::RecvTimeoutError::Disconnected)) {break;} continue;} "
           'contained("usage publication", || source.views.publish()).unwrap_or(Err(',
           "Err(error) => Err(error) }; let unfinished = matches!(result, Ok(false)); "
           "match result { Ok(false) => { capacity_blocked = false; retry_at = None; needs_retry = true; } Err(error) => {",
           "if capacity_error(&error)", "retry_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(30)); continue; } "
           "capacity_blocked = false; retry_at = None; needs_retry = true;",
           "Ok(true) => { capacity_blocked = false; retry_at = None; wake.notify_presentations(); wake.notify_quota(); "
           "let publication = source.views.last_publication(); if publication != announced { announced = publication; "
           "wake.usage_published.send_modify(|_| {}); } } } "
           "let wait_timeout = next_usage_wait(crate::ids::now_millis(), needs_retry, None); "
           "let wait_timeout = if unfinished {let wait = wait_timeout.min(publication_retry); "
           "publication_retry = if announced.is_some() {(publication_retry * 2).min(Duration::from_secs(30))} else {Duration::from_millis(250)}; wait} "
           "else {publication_retry = Duration::from_millis(250); wait_timeout}; "
           "if matches!(incoming.recv_timeout(wait_timeout), Err(std::sync::mpsc::RecvTimeoutError::Disconnected)) {break;} }")
    worker = publication_method(sources[composition], "maintain_usage")
    wake_targets = re.findall(r"wake\.(\w+)", worker)
    if wake_targets != ["stopped", "usage_published", "notify_usage", "notify_mirror", "notify_presentations", "notify_quota", "usage_published"]:
        errors.append(f"unexpected or idle publication wake: {composition}#maintain_usage")
    for step, expected in (("announced", 4), ("publication_retry", 5), ("needs_retry", 8), ("needs_retry=false", 1),
                           ("needs_retry=true", 5), ("views=", 2), ("source.views.publish()", 1)):
        if worker.count(step) != expected:
            errors.append(f"unexpected publication wake or retry state: {composition}#maintain_usage {step}")
    follow(composition, "until_next_hour", "let elapsed = now_ms.rem_euclid(3_600_000) as u64; "
           "let remaining = 3_600_000_u64.saturating_sub(elapsed).max(1_000); std::time::Duration::from_millis(remaining)", final=True)
    follow(composition, "next_usage_wait", "let overdue = provider_due.is_some_and(|due| due.is_zero()); let mut wait = until_next_hour(now_ms); "
           "if needs_retry || overdue {wait = wait.min(std::time::Duration::from_secs(30));} "
           "provider_due.filter(|due| !due.is_zero()).map_or(wait, |due| wait.min(due))", final=True)
    follow(composition, "Composition::quota_published", "-> watch::Sender<()> { self.wake.quota_published.clone()")
    follow(composition, "Composition::bind_reports", "let quota_published = self.wake.quota_published.clone();",
           "let publication_observation = quota.observe_publications(move |location, generation| {",
           "owner.generation == generation", "quota_published.send_modify(|_| {}); usage_published.send_modify(|_| {});")
    follow(RUNTIME + "production.rs", "Core::bootstrap", "usage_published: Some(factory.globals.composition.usage_published())",
           "quota_published: Some(factory.globals.composition.quota_published())")
    follow(RUNTIME + "tracks.rs", "run_index_track", "target: Some(v5::scope::Target::Machine(v5::Empty {}))",
           "let mut publications = core.usage_published.as_ref().filter(|_| !remote).map(watch::Sender::subscribe); let wake = Arc::new(",
           "if let Some(changes) = &mut publications {changes.changed().await.ok()?; changes.mark_unchanged(); return Some(());}",
           "changed = publication.fuse() => if changed.is_some() {None} else {return}", "let Some(next) = next else {",
           "let record = encode_index_notice(", "kind: v5::IndexNoticeKind::IndexNoticeUsageUpdated as i32, ..Default::default() }); "
           "let frame = event_batch_frame(&connection_epoch, sub_id, scope.clone(), &source_epoch, record); "
           "if let Err((code, reason)) = publish_event(&publisher, frame, &mut delivery).await")
    follow(RUNTIME + "connector/transport.rs", "connect", "let mut quota_published: Option<watch::Receiver<()>> = None; "
           "driver.machine.start(0)",
           "let quota_changed = quota_published.as_mut().is_some_and(|publication| { if publication.has_changed().unwrap_or(false) "
           "{ let _ = publication.borrow_and_update(); true } else { false } }); let woke = std::mem::take(&mut woken) || quota_changed;",
           "invalidation_pending |= raised || quota_changed; let inventory_ready = invalidation_pending && (raised || woke) "
           "&& core.sessions.views_current().unwrap_or(false); if inventory_ready {invalidation_pending = false; "
           "due_invalidation.get_or_insert_with(Instant::now);}",
           "invalidated_at = Some(Instant::now()); let body = v5::frame::Body::Control(v5::Control { "
           "kind: Some(v5::control::Kind::InventoryInvalidated(v5::InventoryInvalidated {})) }); driver.machine.enqueue(",
           "if established && let Some(publication) = &mut quota_published { if publication.changed().await.is_ok() "
           "{let _ = publication.borrow_and_update(); true} else {false}}", "changed = quota_wait => Event::UsageChanged(changed)",
           "Event::UsageChanged(changed) => {if changed {invalidation_pending = true; woken = true;} else {quota_published = None;}}",
           'if quota_published.is_none() && (descriptor.diagnostic_name == "usage.dashboard" '
           '|| descriptor.diagnostic_name.starts_with("providerUsage.")) { '
           'quota_published = core.quota_published.as_ref().map(watch::Sender::subscribe); } let trace = Trace::start(descriptor);')


def check_usage_coverage(sources, follow, errors):
    cells = "apps/store/src/usage_cells.rs"
    coverage = "apps/store/src/usage_cells/coverage.rs"
    engine = "apps/store/src/engine.rs"
    for method in ("request_projection", "fact_projection"):
        follow(cells, method, "projection(Measures {attempts: row.attempts, source: &row.source, continuation: &row.continuation, "
               "cache_read_reported: row.cache_read_reported, cache_write_reported: row.cache_write_reported, "
               "usage_reported: row.usage_reported, cost: row.cost, tokens: &row.tokens,")
    follow(cells, "projection", "let eligible = request.cache_read_reported == Some(1) && request.usage_reported != Some(0); "
           "let aligned = eligible || (request.cache_read_reported == Some(0) && request.usage_reported == Some(1) && tokens.cache.read.get() == 0.0);",
           "i64::from(request.cache_read_reported == Some(1)), i64::from(request.cost.is_some()), i64::from(request.cost.is_none()),",
           "i64::from(request.usage_reported == Some(1)), i64::from(request.cache_write_reported == Some(1)), i64::from(aligned)]; "
           "let known_cost = request.cost.or_else(|| {request.tokens.measurement().and_then(|measurement| measurement.known_cost)}); "
           "let amounts = vec![known_cost.unwrap_or(0.0), tokens.input.get(), tokens.output.get(), tokens.reasoning.get(), tokens.cache.read.get(), tokens.cache.write.get(),",
           "let context = amounts[1].checked_add(&amounts[4])?.checked_add(&amounts[5])?; if eligible {amounts[11] = context.clone();} "
           "Ok(Projection {time: request.time_created, dimensions, counts, partial_cost_requests: i64::from(request.cost.is_none() && known_cost.is_some()), amounts,")
    follow(cells, "update", "for span in [1, 60_000, 900_000]", "apply(tx, &old, -1)?; delete::<LeafTable>(tx, &key)?;",
           "counts: projection.counts.clone(), partial_cost_requests: projection.partial_cost_requests, amounts: projection.amounts.clone()",
           "apply(tx, &leaf, 1)?; put::<LeafTable>(tx, &leaf)?;")
    follow(cells, "apply", "accumulate(tx, &leaf.contribution, sign)?;", "accumulate(tx, &leaf.contribution.session_total(), sign)?;",
           "if leaf.contribution.counts[7] > 0 && leaf.contribution.counts[1] > 0 && leaf.contribution.partial_cost_requests == 0 {let mut row = Unpriced {")
    follow(cells, "accumulate", "for (left, right) in cell.counts.iter_mut().zip(&contribution.counts) {*left = count(*left, *right, sign)?;} "
           "cell.partial_cost_requests = count(cell.partial_cost_requests, contribution.partial_cost_requests, sign)?; "
           "for (left, right) in cell.amounts.iter_mut().zip(&contribution.amounts) {*left = if sign > 0 {left.checked_add(right)?} else {left.checked_sub(right)?};}",
           "if cell.counts[0] == 0 {delete::<CellTable>(tx, &key)} else {put::<CellTable>(tx, &cell)}", final=True)
    follow(cells, "Cell::decode_stored", "counts: Vec::decode(input)?, partial_cost_requests: 0, amounts: Vec::decode(input)?")
    follow(cells, "Cell::decode", "Ok(Self::decode_stored(input)?.normalize_coverage())", final=True)
    follow(cells, "Cell::normalize_coverage", "if (USAGE_REPORTED..COUNTS.len()).contains(&self.counts.len()) {self.counts.resize(COUNTS.len(), 0);} "
           "if self.amounts.len() == AMOUNTS.len() - 1 {self.amounts.push(Decimal::default());} self", final=True)
    follow(cells, "Cell::check", "|| !(0..=self.counts[7]).contains(&self.partial_cost_requests) || self.counts[USAGE_REPORTED] > self.counts[0]")
    follow(cells, "Cell::session_total", "counts: self.counts.clone(), partial_cost_requests: self.partial_cost_requests, amounts: self.amounts.clone(), "
           "generation_rate: self.generation_rate}", final=True)
    tables = declaration_body(sources[coverage], "const TABLES: [&str; 4] = ", ";")
    if tables != "[CellTable::NAME,LeafTable::NAME,SampleTable::NAME,UnpricedTable::NAME]":
        errors.append(f"invalid Usage coverage table order: {coverage}#TABLES")
    follow(coverage, "key", "let slot = TABLES.iter().position(|table| *table == name)?; let mut key = [0; 34]; "
           "key[1] = slot as u8 + 1; key[2..].copy_from_slice(&Digest::of(primary)); Some(key)", final=True)
    follow(coverage, "cell", "-> Option<&Cell> {record.downcast_ref::<Cell>()",
           ".or_else(|| record.downcast_ref::<Leaf>().map(|row| &row.contribution))",
           ".or_else(|| record.downcast_ref::<Sample>().map(|row| &row.cell))",
           ".or_else(|| record.downcast_ref::<Unpriced>().map(|row| &row.cell))", adjacent=True, final=True)
    follow(coverage, "encoded", "if let Some(cell) = record.and_then(cell) && (cell.counts[18] != 0 || cell.counts[19] != 0 "
           "|| !cell.amounts[11].is_zero() || cell.partial_cost_requests != 0) {let mut bytes = Vec::new();",
           "cell.counts[18].encode(&mut bytes)?; cell.counts[19].encode(&mut bytes)?; cell.amounts[11].encode(&mut bytes)?;",
           "if cell.partial_cost_requests != 0 {cell.partial_cost_requests.encode(&mut bytes)?;} return Ok(Some(bytes));} Ok(None)", adjacent=True, final=True)
    follow(coverage, "store", "let Some(key) = key(name, primary) else {return Ok(());}; "
           'let mut table = write.open_table(definition("storage_metadata"))?; if let Some(bytes) = encoded(record)? '
           '{table.insert(key.as_slice(), bytes.as_slice())?;} else {table.remove(key.as_slice())?;} Ok(())', final=True)
    follow(engine, "Write::put_inner", "coverage::store(self.transaction, T::NAME, &key, Some(record))?;")
    follow(engine, "Write::delete", "coverage::store(self.transaction, T::NAME, key, None)?;")
    follow(engine, "Write::materialize", "coverage::restore::<T>(&mut record, |key| {self.work(1)?; "
           'Ok(self.transaction.open_table(definition("storage_metadata"))?.get(key)?.map(|value| value.value().to_vec()))})?;')
    follow(coverage, "restore", "if !TABLES.contains(&T::NAME) {return Ok(());} let Some(key) = key(T::NAME, &T::primary_key(record)) else {return Ok(());};",
           "let record = record as &mut dyn Any; let cell = if let Some(row) = record.downcast_mut::<Cell>() {row} "
           "else if let Some(row) = record.downcast_mut::<Leaf>() {&mut row.contribution} "
           "else if let Some(row) = record.downcast_mut::<Sample>() {&mut row.cell} "
           "else if let Some(row) = record.downcast_mut::<Unpriced>() {&mut row.cell} else {return Ok(());};",
           "if let Some(bytes) = get(&key)? {let mut input = bytes.as_slice(); cell.counts[18] = i64::decode(&mut input)?; "
           "cell.counts[19] = i64::decode(&mut input)?; cell.amounts[11] = Decimal::decode(&mut input)?; "
           "if !input.is_empty() {cell.partial_cost_requests = i64::decode(&mut input)?; "
           'if cell.partial_cost_requests <= 0 {return Err(Error::Incompatible("invalid partial price coverage"));}} '
           'if !input.is_empty() {return Err(Error::Incompatible("invalid Usage coverage"));} cell.check()?;} Ok(())', adjacent=True, final=True)
    snapshot = declaration_body(sources[engine], "pub struct Snapshot {", "\n}")
    if snapshot.count("usage_coverage:OnceLock<bool>,") != 1:
        errors.append(f"Usage coverage absence is not snapshot local: {engine}#Snapshot")
    for method in ("Client::open_snapshot", "Client::submit_with_snapshot"):
        follow(engine, method, "usage_validated, usage_coverage: OnceLock::new(), _permit: permit")
    follow(coverage, "has_entries", '-> Result<bool, Error> {let lower = [0, 1]; let upper = [0, TABLES.len() as u8 + 1]; '
           'Ok(read.open_table(definition("storage_metadata"))?.range(lower.as_slice()..upper.as_slice())?.next().transpose()?.is_some())', final=True)
    follow(engine, "Snapshot::materialize", "-> Result<T::Record, Error> {coverage::restore::<T>(&mut record, |key| {",
           "if self.usage_coverage.get().is_none() {if let Some(budget) = budget {budget.reserve()?;} let present = coverage::has_entries(&self.read)?; "
           'if present && let Some(budget) = budget {budget.observe("storage_metadata");} let _ = self.usage_coverage.set(present);}',
           "if self.usage_coverage.get() == Some(&false) {return Ok(None);} if let Some(budget) = budget {budget.reserve()?;}",
           'Ok(self.read.open_table(definition("storage_metadata"))?.get(key)?.map(|value| {if let Some(budget) = budget '
           '{budget.observe("storage_metadata");} value.value().to_vec()}))})?;',
           "tool_result::read::<T>(self.catalog, record, |k| {self.get_with_budget::<crate::resources::KvTable>(k, budget)})", adjacent=True, final=True)
    follow(engine, "Snapshot::get_with_budget", "self.materialize::<T>(decode_record::<T>(key, value.value())?, budget)}).transpose()", final=True)
    follow(engine, "Snapshot::scan_with_budget", "self.materialize::<T>(decode_record::<T>(key.value(), value.value())?, budget)}).collect()", final=True)


def check_partial_prices(follow):
    read = CORE + "session/usage_read.rs"
    follow(read, "Read::cell_range", "let statement = self.snapshot.read_statement(10_000); let page = statement.scan::<CellTable>(",
           "for mut cell in page {let key = cell.key();", "let (corrections, price_ref) = correct(&self.data, &key, &mut cell)?; "
           "visit(PreparedCell {cell, key, corrections, price_ref}, &mut samples)?;")
    follow(read, "correct", "let correction = data.corrections.get(key); let corrections = apply_correction(cell, correction)?;")
    follow(read, "apply_correction", "let remaining = cell.counts[7].checked_sub(correction.requests)"
           '.filter(|&value| value >= cell.partial_cost_requests && correction.requests >= 0).ok_or(Error::Rejected("Invalid Usage coverage"))?;',
           'let priced = cell.counts[6].checked_add(correction.requests).ok_or(Error::Rejected("Usage count overflow"))?;',
           "cell.amounts[0] = cell.amounts[0].checked_add(&correction.amount)?; cell.counts[6] = priced; cell.counts[7] = remaining; Ok(correction.requests)",
           adjacent=True, final=True)
    follow(read, "session_summary", "cells.iter().any(|cell| cell.counts[7] > cell.partial_cost_requests)",
           "let correction = data.corrections.get(&key).filter(|correction| {correction.requests <= cell.counts[7] - cell.partial_cost_requests}); "
           "let corrections = apply_correction(&mut cell, correction)?;")
    follow(read, "Aggregate::add", 'self.partial_cost_requests = self.partial_cost_requests.checked_add(row.cell.partial_cost_requests)'
           '.ok_or(Error::Rejected("Usage count overflow"))?;')
    follow(read, "Aggregate::metrics", "values.extend([Value::Blob(self.amounts[0].to_bytes()?), Value::BigInt(self.counts[6]), "
           "Value::Boolean(self.counts[5] == self.counts[0]), Value::BigInt(self.corrections), Value::BigInt(self.counts[8]), "
           "Value::BigInt(self.counts[9]), Value::BigInt(self.counts[10]), Value::BigInt(self.counts[ycoding_store::usage_cells::USAGE_REPORTED]),",
           "Value::Boolean(self.counts[18] == self.counts[0]), if self.counts[5] > 0 && self.counts[19] == self.counts[0] "
           "{Value::Blob(self.amounts[11].to_bytes()?)} else {Value::Null}, Value::BigInt(self.partial_cost_requests)]); reports::metrics(&values)", adjacent=True, final=True)
    follow(ANALYTICS + "reports.rs", "metrics", "let known = value(11)? > 0.0 || row.get(20).map(value_number).transpose()?.is_some_and(|count| count > 0.0); "
           "let corrections = value(13)? > 0.0;",
           '.field("costCoverage", &ObjectEncoder::new().field("pricedRequests", &value(11)?).field("unpricedRequests", &(value(0)? - value(11)?)).finish())',
           '.optional("cost", &known.then(|| value(10)).transpose()?)',
           '.optional("cacheWriteReported", &(value(0)? > 0.0).then(|| matches!(row.get(18), Some(Value::Boolean(true)))))'
           '.optional("cacheReportedInput", &row.get(19).filter(|value| !matches!(value, Value::Null)).map(value_number).transpose()?).finish())', final=True)


def check_usage_sources(sources, follow, errors):
    view = CORE + "usage_view.rs"
    outcomes = FEATURE + "outcomes.rs"
    stage = ANALYTICS + "usage.rs"
    engine = "apps/store/src/engine.rs"
    expected = {
        "RequestTable", "UsageAnalyticsRequestTable", "ycoding_store::usage_cells::CellTable",
        "ycoding_store::usage_cells::SampleTable", "UnpricedTable", "ycoding_store::usage_cells::BackfillTable",
        "ycoding_store::project::ProjectTable", "SessionTable", "TaskTable", "AdmissionReceiptTable", "PendingTable",
    }
    declarations = list(re.finditer(r"^pub const USAGE_SOURCE_TABLES:\s*&\[&str\]\s*=\s*&\[([^\]]*)\];", sources[view], re.M))
    if len(declarations) != 1 or re.search(r"#\[cfg\(test\)\]\s*$", sources[view][:declarations[0].start()]):
        errors.append(f"missing or ambiguous production fence: {view}#USAGE_SOURCE_TABLES")
    else:
        tables = [entry.strip() for entry in re.sub(r"//[^\n]*", "", declarations[0][1]).strip().removesuffix(",").split(",")]
        if Counter(tables) != Counter(table + "::NAME" for table in expected):
            errors.append(f"missing, duplicate or unexpected usage invalidation source: {view}#USAGE_SOURCE_TABLES")
    follow(stage, "UsageStageFence::versions", "let mut versions = snapshot.versions(tables)?; versions.exclude::<super::DeliveryTable>(); "
           "versions.exclude::<super::facts::CursorTable>(); Some(versions)")
    follow(stage, "UsageStageFence::unchanged", "store.snapshot().is_ok_and(|snapshot| self.source_versions.current(&snapshot))", final=True)
    follow(stage, "Publication::epoch_current", "-> bool {*self.fence.epoch.lock().unwrap_or_else(|error| error.into_inner()) == self.fence.expected_epoch", final=True)
    follow(stage, "Publication::current", "-> bool {self.epoch_current() && self.servable(store)", final=True)
    follow(stage, "Publication::servable", "-> bool {self.revocation == store.analytics_revocation() && self.fence.servable(store)", final=True)
    follow(stage, "UsageStageFence::servable", "-> bool {!store.is_fenced() && store.snapshot().is_ok_and(|snapshot| {self.privacy_current_in(&snapshot, store) "
           "&& (snapshot.table_version::<super::facts::CursorTable>().is_none() || matches!(super::facts::behind_floor(&snapshot, crate::usage_cells::CONSUMER), Ok(false)))})", final=True)
    follow(stage, "UsageStageFence::privacy_current_in", "-> bool {!store.is_fenced() && Self::capture_delivery(snapshot, store).is_ok_and(|delivery| {"
           "delivery.is_some_and(|current| current.privacy == self.delivery.privacy)})", final=True)
    follow(ANALYTICS + "mod.rs", "Handle::usage_outdated",
           "Ok(publication.is_some_and(|value| {value.current(&self.0.store) && !value.fence.unchanged(&self.0.store)}))", final=True)
    follow(view, "Service::refresh_in", "let Some((built, took)) = *self.last_build.lock()",
           "if !handle.usage_outdated().map_err(usage_read::analytics_error)? { return Ok(None); }",
           "let wait = (took * 4).max(MINIMUM_REFRESH).saturating_sub(built.elapsed()); if !wait.is_zero() {return Ok(Some(wait));}",
           "Ok(handle.presentations_pending().map_err(usage_read::analytics_error)?.then_some(MINIMUM_REFRESH))")
    follow(engine, "Snapshot::versions", "let mut reads = self.reads(); reads.extend(tables); Some(Versions { view, tables: reads })")
    follow(engine, "Versions::current", "snapshot.view.as_ref().is_some_and(|view| self.view.same_reads(view, &self.tables))")
    follow(engine, "SnapshotView::same_reads", "self.same(other) || (Arc::ptr_eq(&self.stamp, &other.stamp) && reads.iter().all(|name| {",
           "self.stamp.tables.index(name).is_some_and(|index| self.versions[index] == other.versions[index])")
    follow(engine, "Versions::same_usage_inputs", "-> bool { self.same_usage_sources(next, true)", final=True)
    follow(engine, "Versions::same_accounting_inputs", "-> bool { self.same_usage_sources(next, false)", final=True)
    follow(engine, "Versions::same_usage_sources", "reuse_aggregates: bool) -> bool {",
           "if self.view.usage_structure != next.view.usage_structure || self.tables != next.tables",
           "|| !self.tables.contains(crate::session::SessionTable::NAME) {return false;}",
           "let mut inputs = self.tables.clone(); inputs.remove(crate::analytics::facts::CursorTable::NAME);",
           "if reuse_aggregates {inputs.remove(crate::session::SessionTable::NAME);}",
           "else {inputs.remove(crate::session::PendingTable::NAME);}",
           "inputs.insert(crate::session::MessageTable::NAME);", "self.view.same_reads(&next.view, &inputs)", adjacent=True, final=True)
    follow(engine, "Client::versions_current", "!Arc::ptr_eq(&self.0.write.stamp, &versions.view.stamp)",
           "let current = before.is_multiple_of(2) && versions.tables.iter().all(|name| {",
           "stamp.tables.versions[index].load(Ordering::SeqCst) == versions.view.versions[index]",
           "current && before == stamp.epoch.load(Ordering::SeqCst)")
    follow(engine, "Client::analytics_privacy_current", "!Arc::ptr_eq(&self.0.write.stamp, &fence.stamp)",
           "before.is_multiple_of(2) && stamp.analytics_privacy.load(Ordering::SeqCst) == fence.generation && before == stamp.epoch.load(Ordering::SeqCst)")
    follow(view, "Service::prepare", "let rows = readable::<AdmissionReceiptTable>(&snapshot,",
           "if let Some(features) = &mut features { features.admission(&snapshot, &row); }")
    follow(outcomes, "Projection::admission", 'if receipt.type_.as_str() != Some("user") {return;}',
           "let totals = &mut self.outcomes.admissions; totals.observations += 1; let key = crate::session::key(&receipt.id)",
           "match snapshot.get::<MessageTable>(&key) { Ok(Some(message)) if message.session_id == receipt.session_id "
           "&& message.type_ == receipt.type_ && message.seq > receipt.admitted_seq => { totals.verified += 1 }",
           "Ok(None) if snapshot.get::<PendingTable>(&key).is_ok_and(|pending| { pending.is_some_and(|row| { "
           "row.session_id == receipt.session_id && row.type_ == receipt.type_ && row.admitted_seq == receipt.admitted_seq "
           "}) }) => { totals.pending += 1 } _ => totals.unknown += 1")
    follow(outcomes, "OutcomesByState::fill", "value.observations = count(self.observations)", "value.pending = count(self.pending)",
           'value.unknown = count(self.unknown); if self.unknown > 0 {value.status = "partial".into();}')
    follow(outcomes, "Outcomes::append", 'if self.admissions.observations > 0 { let mut admission = row("run.admission",',
           "self.admissions.fill(&mut admission); admission.verified = count(self.admissions.verified);",
           'if self.admissions.unknown == 0 {admission.status = "measured".into();} rows.push(admission)')


def check_learning_publication(sources, follow, errors):
    root = CORE + "feature_value.rs"
    view = CORE + "usage_view.rs"
    handle = ANALYTICS + "mod.rs"
    stage = ANALYTICS + "usage.rs"
    for path, method, calls in (
        (view, "Service::publish", ("self.publish_inner(", "if result.is_err()", ".fail_usage(")),
        (view, "Service::publish_inner", ("self.features.contains(", "self.features.baseline(", "handle.reuse_usage(",
                                         "let previous =", "if reused {", "report = previous;",
                                         "handle.publish_usage_with(", "features.stage(", "features.commit(",
                                         "self.warm_standard_presentations(",
                                         "handle.abort_usage(build, false)", "handle.abort_usage(build, true)", "return Ok(true);")),
        (root, "Cache::stage", ("client.versions_current(", "client.analytics_privacy_current(&privacy)",
                                "projection.finish(", "learning.merge(")),
        (root, "Cache::commit", ("self.0.store(",)),
        (stage, "Stage::publish_with", ("let fence =", "let revocation =", "let source =", "data.source_revision =", "data.revision =")),
    ):
        body = publication_method(sources[path], method)
        for call in calls:
            if body.count(compact_expression(call)) != 1:
                errors.append(f"missing or repeated publication step: {path}#{method} needs exactly one {call}")
    published = publication_method(sources[view], "Service::publish_inner").partition("handle.publish_usage_with(build,")[2]
    success = published.partition("Err(Error::Domain{")[0]
    success_arm = success.partition("matchresult{Ok(())=>{")[2]
    if any(token in success_arm for token in ("return", ".abort_usage(", ".fail_usage(", "self.retry_pending.store(true")) or success.count("features.commit(publications)") != 1:
        errors.append(f"feature retry must preserve completed accounting: {view}#Service::publish_inner")
    follow(root, "Candidate::capture", "let privacy = snapshot.analytics_privacy_fence()?",
           "let versions = ycoding_store::analytics::UsageStageFence::versions(snapshot, &[UsageAnalyticsRequestTable::NAME, "
           "AdmissionReceiptTable::NAME, TaskTable::NAME, MessageTable::NAME, PendingTable::NAME, ConsentTable::NAME, resources::RequestTable::NAME])?",
           "let consent = snapshot.get::<ConsentTable>(&tuple_key(&[KeyPart::I64(1)])).ok()?",
           "let (collection, consent_start) = match consent",
           'None => ("undecided", None)', 'resources::telemetry_allowed(snapshot, &[]).ok()? => { ("enabled", Some(row.decided_at)) }',
           'Some(_) => ("disabled", None)', "learning: Learning::default(), "
           "checked: consent_start.and_then(|_| crate::session::runner::success::Window::read(snapshot)), "
           "projection: Projection { collection, consent_start,")
    follow(view, "Service::publish", "let result = self.publish_inner(); if result.is_err() { self.sessions.client.analytics()",
           ".fail_usage().map_err(usage_read::analytics_error)?; } result")
    follow(view, "Service::publish_inner", "let published = match handle.usage_data()", "let (fence, mut evidence) = {",
           "let snapshot = self.sessions.client.snapshot()?; if !ycoding_store::usage_cells::ready(&snapshot)? { return Ok(false); } "
           "let Some(delivery) = UsageStageFence::capture_delivery(&snapshot, &self.sessions.client)? else {return Ok(false);}; "
           "let Some(versions) = UsageStageFence::versions(&snapshot, USAGE_SOURCE_TABLES) else {return Ok(false);};",
           "let fence = UsageStageFence { delivery, source_versions: versions, epoch: self.epoch_handle(), expected_epoch: self.epoch(), price_epochs: self.price_epochs.clone() }",
           "(fence, feature_value::Candidate::capture(&snapshot)) }; let mut fingerprint = None;",
           "if let Some(candidate) = evidence.as_mut() { candidate.learning = self.harness.collect(candidate.projection.consent_start, candidate.checked.take()); "
           "if !expired_price && published.as_ref().is_some_and(|data| { self.features.contains(&self.sessions.client, &data.revision, data.as_of, &candidate.learning) }) "
           "&& !handle.usage_outdated().map_err(usage_read::analytics_error)? { self.retry_pending.store(false, Ordering::Release); let _ = usage_read::register_standard_summary(&self.sessions.client); return Ok(true); }",
           "fingerprint = candidate.learning.digest();",
           "let previous = published.as_ref().and_then(|data| { self.features.baseline(&self.sessions.client, &data.revision, data.as_of) })",
           "let build = match handle.begin_usage(fence)",
           "let mut report = None; let result = previous.as_ref().map_or(Ok(false), |_| handle.reuse_usage(build))"
           ".map_err(usage_read::analytics_error).and_then(|reused| { if reused {report = previous; return Ok(());} "
           "self.stage.store(1, Ordering::Relaxed);",
           "self.prepare(&handle, &build, evidence.as_mut().map(|candidate| &mut candidate.projection))",
           "self.prepare_prices(&handle, &build, evidence.as_mut().map(|candidate| &mut candidate.projection))",
           ".and_then(|()| { if let Some(digest) = fingerprint { handle.bind_usage_features(build, digest).map_err(usage_read::analytics_error)?; }",
           "let features = self.features.clone(); let client = self.sessions.client.clone();",
           ".and_then(|()| { handle.publish_usage_with(build, |data| { let staged = match evidence { "
           "Some(candidate) => { match features.stage(&client, data, candidate, report) { Some(staged) => staged, None => return None, } } "
           "None => None, }; Some(move || { if let Some(publications) = staged { features.commit(publications); } }) }) })",
           "match result { Ok(()) => { self.retry_pending.store(false, Ordering::Release);",
           "*self.last_build.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), started.elapsed())); "
           "let now = self.last_standard_now.lock().unwrap_or_else(PoisonError::into_inner); if let Err(error) = self.warm_standard_presentations(*now) {",
           '} Ok(true) } '
           'Err(Error::Domain { kind: "Usage.PreparedUnavailable", .. }) => {',
           "handle.abort_usage(build, false).map_err(usage_read::analytics_error)?; "
           "self.retry_pending.store(true, Ordering::Release); Ok(false)",
           "Err(error) => { handle.abort_usage(build, true).map_err(usage_read::analytics_error)?; Err(error) }")
    follow(root, "Learning::digest", "if self.rows.is_empty() { return None; }",
           "let json = ycoding_schema::stringify_json(&self.rows.encode())", "let hash = ring::digest::digest(&ring::digest::SHA256, json.as_bytes())",
           "Some(hash.as_ref().try_into()")
    follow(handle, "Handle::bind_usage_features", "self.usage_stage()?.features(build, digest)")
    follow(handle, "Handle::reuse_usage", "-> Result<bool, Error> { self.usage_stage()?.reuse(build)", final=True)
    follow(handle, "Handle::publish_usage", "-> Result<(), Error> { let mut usage = self.usage_stage()?; "
           "usage.publish(&self.0.store, build)?; self.update_usage(&usage)", final=True)
    follow(handle, "Handle::publish_usage_with", "let mut usage = self.usage_stage()?; "
           "usage.publish_with(&self.0.store, build, prepare)?; self.update_usage(&usage)", final=True)
    follow(stage, "Stage::candidate", "-> Result<&UsageStageFence, Error> { self.candidate.as_ref()"
           ".filter(|(id, _, _)| *id == build).map(|(_, fence, _)| fence).ok_or(Error::Invalid)", final=True)
    follow(stage, "Stage::features", "self.candidate.as_mut().filter(|(id, _, _)| *id == build).ok_or(Error::Invalid)?",
           "data.feature_digest = Some(digest); Ok(())")
    follow(stage, "Stage::reuse", "-> Result<bool, Error> { let next = self.candidate(build)?;",
           "let Some(active) = &self.active else {return Ok(false);}; let previous = &active.fence;",
           "if self.failed || previous.expected_epoch != next.expected_epoch || !Arc::ptr_eq(&previous.epoch, &next.epoch)",
           "|| !Arc::ptr_eq(&previous.price_epochs, &next.price_epochs) || previous.delivery.privacy != next.delivery.privacy",
           "|| previous.delivery.source_generation != next.delivery.source_generation",
           "|| !previous.source_versions.same_usage_inputs(&next.source_versions) {return Ok(false);}",
           "self.candidate.as_mut().ok_or(Error::Invalid)?.2.aggregates = active.data.aggregates.clone(); Ok(true)",
           adjacent=True, final=True)
    follow(stage, "Stage::publish", "-> Result<(), Error> { self.publish_with(store, build, |_| Some(|| {}))", final=True)
    follow(stage, "Stage::publish_with", "let fence = self.candidate(build)?.clone(); "
           "let revocation = store.analytics_revocation(); if !fence.current(store) {return Err(Error::Unavailable);}",
           "let (_, _, mut data) = self.candidate.take()")
    before_candidate = publication_method(sources[stage], "Stage::publish_with").partition("self.candidate.take()")[0]
    if "self.active" in before_candidate:
        errors.append(f"premature access to previous usage publication: {stage}#Stage::publish_with")
    follow(stage, "Stage::publish_with", "let (_, _, mut data) = self.candidate.take().ok_or(Error::Invalid)?;",
           "if data.digests.is_none() {let hashes = digests(&data); Arc::get_mut(&mut data.aggregates).ok_or(Error::Invalid)?.digests = Some(hashes);}",
           "let (source, pricing) = data.digests.as_ref().ok_or(Error::Invalid)?;",
           "let bound = data.feature_digest.map(|feature_digest| { let mut digest = crate::digest::Digest::new();",
           "digest.update(source.as_bytes()); digest.update(&feature_digest); digest.finish() });",
           "let source = if let Some(previous) = &self.active && previous.revocation == revocation",
           "&& previous.fence.delivery.privacy == fence.delivery.privacy",
           "&& previous.fence.delivery.source_generation == fence.delivery.source_generation",
           "&& previous.data.feature_digest == data.feature_digest && previous.data.digests.as_ref().is_some_and(|(old, _)| old == source)",
           "&& previous.fence.source_versions.same_accounting_inputs(&fence.source_versions) {previous.data.source_revision.clone()}",
           'else {format!("native-usage-4-{}-{}-{}", fence.delivery.source_generation, fence.delivery.order, bound.as_ref().unwrap_or(source))};',
           'data.revision = format!("{source}-{pricing}").into(); data.source_revision = source;',
           "data.as_of = NonNegativeInt::new(now).map_err(|_| Error::Invalid)?;",
           "let revision = data.revision.clone(); if !fence.current(store) {return Err(Error::Unavailable);}",
           "let Some(commit) = prepare(&data) else {return Err(Error::Unavailable);};",
           "if !fence.current(store) {return Err(Error::Unavailable);} commit();",
           "self.active = Some(Publication { fence, revision, data: Arc::new(data), revocation }); self.failed = false; Ok(())",
           adjacent=True, final=True)
    follow(root, "Learning::current", "self.owners.iter().all(|owner| owner.strong_count() > 0)")
    follow(root, "Cache::contains", "revision: &LosslessString, as_of: NonNegativeInt, learning: &Learning) -> bool { "
           "self.0.load().iter().any(|value| { &value.report.revision == revision && value.report.as_of == as_of && value.learning.current() "
           "&& value.learning.rows == learning.rows && client.analytics_privacy_current(&value.privacy) })")
    follow(root, "Cache::baseline", "revision: &LosslessString, as_of: NonNegativeInt) -> Option<Report> { let cached = self.0.load(); "
           "let value = cached.iter().find(|value| &value.report.revision == revision && value.report.as_of == as_of)?; "
           "client.analytics_privacy_current(&value.privacy).then(|| value.base.as_ref().unwrap_or(&value.report).clone())")
    follow(root, "Cache::get", "let value = cached.iter().find(|value| &value.report.revision == revision)?",
           "let report = value.report.clone(); if !value.learning.current() { return None; }",
           "client.analytics_privacy_current(&value.privacy).then_some(report)")
    follow(root, "Cache::get_for",
           "let value = cached.iter().find(|value| &value.report.revision == revision && value.report.as_of == as_of)?",
           "let report = value.report.clone(); if !value.learning.current() { return None; }",
           "client.analytics_privacy_current(&value.privacy).then_some(report)")
    follow(root, "Projection::finish", 'let mut rows = vec![provider.finish("service.provider", self.skipped)?]',
           "rows.extend(self.context.rows(legacy)?)", "rows.push(telemetry)", "rows.push(totals.finish(id, 0)?)",
           "self.outcomes.append(&mut rows)?", "if rows.len() > MAX_ROWS {partial = true; rows.truncate(MAX_ROWS);}",
           "revision: data.revision.clone(), as_of: data.as_of, legacy: count(legacy)?", "unknown: count(unknown)?, rows, from:")
    follow(root, "Cache::stage", "-> Option<Option<Arc<Vec<Arc<Publication>>>>> { let Candidate { privacy, versions, projection, learning, checked: _ } = candidate",
           "if !client.versions_current(&versions) || !client.analytics_privacy_current(&privacy) { return None; }",
           "let report = match reused { Some(report) => Report {revision: data.revision.clone(), as_of: data.as_of, ..report}",
           "None => { let Some(report) = projection.finish(data) else {return Some(None);}; report }",
           "let base = (!learning.rows.is_empty()).then(|| report.clone());", "let report = learning.merge(report);",
           "let mut publications = vec![Arc::new(Publication { report, privacy, learning, base })]",
           "(last.report.revision != data.revision || last.report.as_of != data.as_of) && client.analytics_privacy_current(&last.privacy)",
           "publications.push(last.clone())", "Some(Some(Arc::new(publications)))")
    follow(root, "Cache::commit", "self.0.store(publications);", final=True)
    follow(root, "Learning::merge", "if !self.rows.is_empty()", 'Some("partial" | "unavailable" | "stale")',
           '|| report.status.as_str() == Some("partial") || report.rows.len() + self.rows.len() > MAX_ROWS',
           '{ "partial" } else { "insufficient_evidence" }', "report.rows.truncate(MAX_ROWS - self.rows.len());",
           "report.rows.extend_from_slice(&self.rows);", "} report")


def check_comparison_rows(follow):
    comparison = FEATURE + "comparison.rs"
    follow(CORE + "feature_value.rs", "row", 'status: "insufficient_evidence".into(), basis: basis.into(), unit: unit.into(), receipt, '
           'observations: None, eligible: None, assigned: None, attempted: None, exposed: None, verified: None',
           "known_cost: None, cost_per_verified: None, effect: None, lower: None, upper: None", "arms: None, trend: None})", final=True)
    follow(comparison, "verified_comparison", 'let mut value = row("learning.verified", "observed", "session_family",',
           'format!("Learning · local acceptance v1. {}/{} latest eligible checks had complete first-pass results ({} tests, {} actions). '
           '{} comparable families, {} lookup opportunities. History observed for {}: {} attempts, {} scans, {} reuses, {} missing ranges, {} bytes. '
           'Receipt-first v1: {} planned, {} followed, {} unknown. No guidance sent. Not a measure of benefit.", '
           'summary.verified, summary.tasks, summary.tests, summary.actions, summary.comparable, '
           'summary.opportunities, summary.known, summary.searches, summary.scans, summary.reused, summary.ranges, summary.bytes, '
           'summary.planned, summary.followed, summary.unobserved))?; '
           'value.observations = count(summary.tasks); value.eligible = value.observations; value.verified = count(summary.verified); '
           'value.unknown = count(summary.tasks - summary.verified); value.task_class = Some("named_local_checks".into()); '
           'value.uncertainty = Some("Observational, one result per root. Incomplete checks remain unknown. No strategy or policy promoted.".into()); '
           'value.reason = Some("no_paired_control".into()); Some(value)', final=True)
    follow(comparison, "discovery_comparison", 'let incumbent = &cycle.incumbent; let transfer = &cycle.transfer_control; let evaluation = &cycle.evaluation_control;',
           'let mut checks = vec![&cycle.baseline, transfer, evaluation]; let mut comparison = String::new();',
           'for run in std::iter::once(incumbent).chain(&cycle.challenger) {checks.extend([&run.probe, &run.composed, &run.transfer, &run.evaluation]);',
           *(f'let {unit} = transfer.{unit} as i128 + evaluation.{unit} as i128 - run.transfer.{unit} as i128 - run.evaluation.{unit} as i128;'
             for unit in ("calls", "bytes")),
           'let micros = i128::from(transfer.micros) + i128::from(evaluation.micros) - i128::from(run.transfer.micros) - i128::from(run.evaluation.micros);',
           'write!(comparison, "{:?} tested {:?}. Transfer {} → {} calls; validation {} → {}. Control minus {:?} on later checks: '
           '{calls} calls, {bytes} bytes, {micros} μs. Net {} calls, {} μs after probes and composition. ", '
           'run.policy, run.proposal, transfer.calls, run.transfer.calls, evaluation.calls, run.evaluation.calls, run.policy, run.later_net_calls, run.later_net_micros).ok()?;}',
           'if cycle.challenger.is_none() {comparison.push_str("No challenger assigned. ");}',
           *(f'let {unit} = checks.iter().map(|m| m.{unit} as u128).sum::<u128>();' for unit in ("calls", "bytes")),
           'let micros = checks.iter().map(|m| u128::from(m.micros)).sum::<u128>();',
           'let mut value = row("learning.discovery", "local_paired", "source_check", format!('
           '"Learning · {:?} · {}. Batch independent lookups. {comparison}Experiment {calls} calls, {bytes} bytes, {micros} μs across {}/{} checks. '
           'Independent verifier {} μs. Whole cycle {} μs. Model {} calls, {} added tokens, {} μUSD. Retained {:?}; next {:?}. Isolated Git only. No live change.", '
           'cycle.choice, cycle.revision.get(..12)?, cycle.probes, cycle.limit, cycle.verifier_micros, cycle.elapsed_micros, cycle.provider_calls, '
           'cycle.added_tokens, cycle.provider_spend_microusd, cycle.retained_policy, cycle.next))?;',
           'let passed = checks.iter().filter(|m| m.verified).count(); value.observations = count(checks.len() as u64); '
           'value.attempted = value.observations; value.verified = count(passed as u64); value.failed = count((checks.len() - passed) as u64); '
           'value.task_class = Some("committed_source_checks".into()); value.reason = Some(cycle.reason.as_str().into()); '
           'value.uncertainty = Some("One untouched evaluation task per policy; no general benefit established. Net excludes shared verification and setup.".into()); Some(value)', adjacent=True, final=True)
    follow(comparison, "lesson_arm", "observations: count(counts.families)?", "attempted: count(counts.attempted)?",
           "exposed: count(counts.delivered)?", "unknown: count(counts.unknown)?", "verified: None, failed: None, cancelled: None",
           *(f"{field}: count(counts.{field})" for field in ("pending", "confirmed", "rejected", "ambiguous", "timed_out",
                                                            "evicted", "recurring", "path_failures")))
    follow(comparison, "lesson_comparison", "let (offered, withheld) = (comparison.offered, comparison.withheld)",
           "let families = offered.families.checked_add(withheld.families)?",
           "if families == 0 && comparison.excluded == 0 && !comparison.incomplete { return None; }",
           'row("learning.comparison", "randomized_assignment", "session_family",', "value.observations = count(families)",
           "value.eligible = count(comparison.eligible)", "value.assigned = count(offered.assignments.checked_add(withheld.assignments)?)",
           "value.attempted = count(offered.attempted.checked_add(withheld.attempted)?)",
           "value.exposed = count(offered.delivered)", "value.overlap = count(comparison.overlap)",
           "value.pending = count(offered.pending.checked_add(withheld.pending)?)",
           "value.unknown = count(offered.unknown.checked_add(withheld.unknown)?)",
           'value.arms = Some(vec![lesson_arm("offered", offered)?, lesson_arm("withheld", withheld)?])',
           'if comparison.incomplete || offered.unknown != 0 || withheld.unknown != 0 { value.status = "partial".into()',
           '"missing_comparison_arm"', '"overlapping_lessons"', '"no_verified_task_outcome"', "value.reason = Some(reason.into())", "Some(value)")
    follow(comparison, "held_out_arm", "let confirmed = probe.receipt.is_some() && probe.attempts == 1 && probe.stop.is_none()",
           "let verified = probe.verified.filter(|_| confirmed)", "exposed: count(u64::from(confirmed && !probe.guidance.is_empty()))?",
           "unknown: count(u64::from(verified.is_none()))?", "verified: verified.and_then(|ok| count(u64::from(ok)))",
           "failed: verified.and_then(|ok| count(u64::from(!ok)))", "confirmed: count(u64::from(confirmed))")
    follow(comparison, "trial_comparison", "if summary.discovery.is_some() {return None;}", "let mut held_out = summary.probes.iter().filter(|probe| {",
           "matches!(probe.arm, refinement::Arm::HeldOutBaseline | refinement::Arm::HeldOutComposed)",
           "let first = held_out.next(); let second = held_out.next();",
           "(refinement::Arm::HeldOutBaseline, refinement::Arm::HeldOutComposed) => Some((a, b))",
           "(refinement::Arm::HeldOutComposed, refinement::Arm::HeldOutBaseline) => Some((b, a))",
           'row("service.harness_trial", "paired_holdout", "held_out_task",', "value.physical = count(u64::from(summary.attempts))",
           "if summary.attempts > 0 && summary.in_flight == 0 && let Some(amount) = summary.cost_microusd.filter(|cost| *cost >= 0)",
           "value.known_cost = Finite::new(amount as f64 / 1_000_000.0).ok()", 'value.cost_basis = Some("all_probe_catalog_estimates".into())',
           "value.observations = count(u64::from(first.is_some()))", "value.pending = count(u64::from(summary.finished_ms.is_none()))",
           "value.cancelled = count(u64::from(summary.stop == Some(Stop::Cancelled)))", "let valid_pair = pair.filter(|(base, candidate)| {",
           "held_out.next().is_none() && base.receipt.as_ref().is_some_and(|id| !id.is_empty()) && base.receipt != candidate.receipt",
           "&& candidate.receipt.as_ref().is_some_and(|id| !id.is_empty()) && base.guidance.is_empty() && !candidate.guidance.is_empty()",
           "&& candidate.guidance == summary.guidance && summary.task_id != summary.held_out_id",
           "let Some((base, candidate)) = valid_pair else {", "value.unknown = value.observations; return Some(value);",
           'held_out_arm("baseline", base)?', 'held_out_arm("composed", candidate)?',
           "verified = baseline.verified.zip(composed.verified)", "value.arms = Some(vec![baseline, composed])",
           "if !summary.held_out_fresh || summary.model_key.is_empty() || summary.task_id.is_empty() || summary.held_out_id.is_empty() || summary.snapshot.is_empty() ||",
           "summary.stop.is_some() || summary.in_flight != 0 || summary.finished_ms.is_none() || value.known_cost.is_none() || summary.tokens.is_none() || verified.is_none()",
           'value.status = if summary.held_out_fresh { "partial" } else { "stale" }', "value.unknown = count(1); return Some(value);",
           "let (baseline, composed) = verified?; value.verified = Some(composed)", "value.failed = count(u64::from(composed.get() == 0))",
           "value.unknown = count(0)", "value.effect = Finite::new((composed.get() - baseline.get()) as f64).ok()",
           "if composed.get() > 0 {value.cost_per_verified = value.known_cost;}",
           'value.reason = Some("single_pair".into()); Some(value)')


def check_dashboard_readers(follow):
    handle = ANALYTICS + "mod.rs"
    read = CORE + "session/usage_read.rs"
    follow(handle, "Handle::update_usage", "let publication = stage.published()", "if !state.replace(publication.ok().cloned())")
    follow(handle, "Presentations::replace", "previous.revision != current.revision || previous.data.as_of != current.data.as_of",
           "let reusable = previous.data.source_revision == current.data.source_revision", "if reusable {",
           "next.revision = current.revision.clone(); next.as_of = current.data.as_of; let updated = Arc::new(next);",
           "*value = updated.clone(); entry.last_good = Some(updated)", "*value = updated;", "self.publication = Some(current)")
    follow(read, "prepare_presentation", "revision: read.data.revision.clone(), as_of: read.data.as_of")
    follow(read, "presentation_isolated", "presentation_inner(client, id, None, inputs, refresh, true)")
    follow(read, "presentation_inner", "let mut batch = handle.read_presentations_in(&keys, &snapshot)",
           "let mut as_of = summary_pres.as_of", "if value.as_of.get() < as_of.get() {as_of = value.as_of;}",
           "revision: summary_pres.revision.clone(), as_of,")
    follow(CORE + "usage_view.rs", "Service::dashboard_isolated", "usage_read::presentation_isolated(&self.sessions.client, None, inputs, refresh)")
    follow(CORE + "usage_view.rs", "Service::features", "self.features.get(&self.sessions.client, revision)")
    follow(CORE + "usage_view.rs", "Service::features_for", "self.features.get_for(&self.sessions.client, revision, as_of)")
    follow(CORE + "usage_dashboard.rs", "Service::read", "self.views.dashboard_isolated(", "domain::Info::Ready(Box::new(domain::Ready {",
           "as_of: prepared.as_of, backfilling:", "features: self.views.features_for(&prepared.revision, prepared.as_of)",
           "revision: prepared.revision, summary: prepared.summary")
    follow(RUNTIME + "production.rs", "Core::bootstrap", "usage_dashboard: Some(factory.globals.usage_dashboard.clone())")
    follow(RUNTIME + "handlers.rs", "standard", 'dispatcher.handle("usage.dashboard", crate::usage_dashboard::read)?')
    follow(RUNTIME + "usage_dashboard.rs", "read", "let service = core.usage_dashboard.as_ref()", "service.read(usage_dashboard::Quota::Preparing, &input)",
           "v5::UsageDashboardResult { data: wire(&data)? }")
    follow(RUNTIME + "usage_dashboard.rs", "wire", '&convert::json_domain(&value.encode())', 'v5::UsageDashboardInfo::decode(bytes.as_slice())')
    follow("apps/schema/src/feature_value.rs", "Report::encode", '.field("revision", &self.revision)',
           '.field("asOf", &self.as_of)', '.field("rows", &self.rows)')
    follow("apps/schema/src/feature_value.rs", "Report::decode_at", "items.len() > MAX_ROWS", "!ids.insert(row.id.clone())",
           "row.verified.is_none_or(|n| n.get() == 0)", "rows.push(row)", 'object.field("revision")?',
           'revision, as_of: object.field("asOf")?', 'unknown: object.field("unknown")?, rows,')
    follow("apps/schema/src/usage_dashboard.rs", "Info::encode", "let JsonValue::Object(fields) = ready.encode()",
           "for (key, value) in fields.iter() { object.insert(key.clone(), value.clone()); }", "JsonValue::Object(object)")
    follow("apps/schema/src/usage_dashboard.rs", "Info::decode_at",
           'if ready.features.as_ref().is_some_and(|report| report.revision != ready.revision) { return Err(path.key("features").key("revision")',
           'if ready.features.as_ref().is_some_and(|report| report.as_of != ready.as_of) { return Err(path.key("features").key("asOf")',
           "Ok(Self::Ready(Box::new(ready)))")
    follow(TUI + "usage.rs", "Usage::apply", "if token / 2 != self.dashboard_token {return Vec::new();}",
           "self.settle_dashboard(token % 2 == 1, response.result)")
    follow(TUI + "usage.rs", "Usage::settle_dashboard", "self.features.publish(&mut result); let mut info = match result")
    follow(TUI + "usage/features.rs", "Comparison::publish", 'info.get_mut("features").map(Value::take)', 'Report::decode(&value).ok()',
           '.filter(|report| { report.revision.as_str().is_some_and(|revision| info["revision"] == revision) && (info["asOf"].as_i64() == Some(report.as_of.get()) || info["asOf"].as_f64().is_some_and(|n| { n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0 && n as i64 == report.as_of.get() })) })',
           "self.report = Some(report)", "Err(problem) => { self.report = None;")
    follow(TUI + "usage/features.rs", "Usage::receipt_source", "let report = self.features.report.as_ref()?; let row = self.features.selected_row()?; "
           "if row.id != receipt.id || row.version != receipt.version {return None;} Some((report, row))", final=True)
    follow(TUI + "usage/features.rs", "Usage::receipt_lines", "let source = self.receipt_source(receipt).and_then(|(report, row)| {"
           "let Some(link) = &receipt.learning else {return Some((report, row));}; let linked = discovery(report)?; "
           "(link.publication == report.revision && link.as_of == report.as_of && link.version == linked.version).then_some((report, linked))}); "
           "let parts = match source {Some((report, row)) => self.evidence(report, row)")
    follow(DESKTOP + "usage.rs", "present", "View::Overview => { report.features = feature_report(value);")
    follow(DESKTOP + "usage.rs", "feature_report", 'dashboard.get("features")', "feature_value::Report::decode(&value).ok()",
           'if report.revision.as_str() != dashboard["revision"].as_str() || dashboard["asOf"].as_i64() != Some(report.as_of.get()) { return Read::Failed(',
           "Read::Ready(Arc::new(report))")
    follow("apps/shared/src/remote/usage-features.ts", "readFeatureReport", "value.revision !== revision || value.asOf !== asOf",
           "!value.rows.every(validRow)", "new Set(value.rows.map((entry) => entry.id)).size !== value.rows.length", "rows: value.rows")
    follow("apps/web/src/remote/queries.ts", "readUsageOverview", "const features = readFeatureReport(value.features, value.revision, value.asOf)",
           "const evidence = value.features === undefined ? {} : features ? { features }", "asOf: value.asOf, revision: value.revision",
           "data: { live, backfilling: value.backfilling, ...evidence }")
    follow(WEB + "usage-feature-model.ts", "visibleFeatureReport", "report.revision !== state?.revision || report.asOf !== state.asOf",
           "consent.status !== report.collection", "consent.consent.decidedAt > report.asOf", "return report")
    follow(WEB + "usage.tsx", "UsagePage", "remote.queries.usageStage(remote.scope())", "const stage = () => stageQuery().data",
           "const overview = () => stage()?.overview", "<UsageFeatures state={overview()} connected={connected()} scope={scopeKey()} consent={remote.state().telemetryConsent}")
    phone = PHONE + "details/usage.tsx"
    follow(phone, "useReports", "remote.queries.usageStage(remote.scope())", "const overview = createMemo(() => stage().data?.overview)",
           "const supported = createMemo(() => visible() && detail.online() && !!remote.scope())",
           "const featureScope = createMemo(() => JSON.stringify([device(), detail.state().generation]))",
           'if (scope && supported()) void remote.queries.loadUsageDashboard(scope, inputs(), "reconnect", "overview")',
           "inputs, now, overview, quota, daily, monthly, breakdown, supported, retry, phases, reading, featureScope, retryFeatures}", final=True)
    follow(phone, "Usage", "const data = useReports(props)", 'when={props.id === "quota"} fallback={<Breakdown data={data}/>}')
    follow(phone, "Breakdown", 'when={data.phone.id === "usage"}',
           '<UsageFeatures state={data.overview()} connected={data.detail.online()} active={data.supported()} scope={data.featureScope()} '
           'consent={data.detail.state().telemetryConsent}', "retry={data.retryFeatures}/>")
    follow(WEB + "usage-features.tsx", "UsageFeatures", "visibleFeatureReport(props.state, props.consent)",
           "<Show when={report()}>", "<FeatureComparison report={current()}")


def source_bindings(sources, errors):
    def follow(path, symbol, *edges, final=False, adjacent=False):
        body = publication_method(sources[path], symbol)
        position = 0
        for edge in edges:
            needle = compact_expression(edge)
            index = body.find(needle, position)
            if index < 0 or body.count(needle) != 1:
                errors.append(f"disconnected, reordered or repeated feature binding: {path}#{symbol} needs {edge}")
                return
            if adjacent and position and index != position:
                errors.append(f"interrupted feature binding: {path}#{symbol} before {edge}")
                return
            position = index + len(needle)
        if final and position != len(body):
            errors.append(f"overridden feature result: {path}#{symbol} must end with {edges[-1]}")

    return follow


def check_tool_states(sources, follow, errors):
    path = "apps/schema/src/session_message.rs"
    follow(path, "base_encode", '.field("type", tag)', final=True)
    for helper, key in (("decode_tag", "type"), ("decode_status", "status")):
        follow(path, helper, f'object.literal("{key}", &JsonValue::String(tag.into()))?; Ok(object)', final=True)
    follow(path, "Info::encode", "Self::Assistant(v) => v.encode()")
    follow(path, "Info::decode_at", 'Some("assistant") => {Assistant::decode_at(v, p).map(|value| Self::Assistant(Box::new(value)))}')
    follow(path, "Assistant::encode", 'base_encode(&self.id, &self.metadata, &self.time, "assistant")', '.field("content", &self.content)')
    follow(path, "Assistant::decode_at", 'decode_tag(v, p, "assistant")?', 'content: o.field("content")?')
    follow(path, "AssistantContent::encode", 'Self::Tool(v) => v.encode()')
    follow(path, "AssistantContent::decode_at", 'Some("tool") => AssistantTool::decode_at(v, p).map(|value| Self::Tool(Box::new(value)))')
    fields = ("id", "name", "state")
    follow(path, "AssistantTool::encode", '.field("type", "tool")', *(f'.field("{key}", &self.{key})' for key in fields))
    follow(path, "AssistantTool::decode_at", 'decode_tag(v, p, "tool")?', *(f'{key}: o.field("{key}")?' for key in fields))
    follow(path, "ToolState::decode_at", '.tag("status", &["streaming", "running", "completed", "error"])?')
    for state in ("Streaming", "Running", "Completed", "Error"):
        status = state.lower()
        follow(path, "ToolState::encode", f'Self::{state}(v) => v.encode()')
        follow(path, "ToolState::decode_at", f'Some("{status}") => ToolState{state}::decode_at(v, p).map(Self::{state})')
        fields = ("input",) if state == "Streaming" else ("input", "structured")
        shape = declaration_body(sources[path], f'pub struct ToolState{state} {{', '\n}')
        kind = "LosslessString" if state == "Streaming" else "JsonObject"
        if any(f'pub{key}:{kind},' not in shape for key in fields):
            errors.append(f"invalid retained tool fields: {path}#ToolState{state}")
        follow(path, f"ToolState{state}::encode", f'.field("status", "{status}")', *(f'.field("{key}", &self.{key})' for key in fields))
        follow(path, f"ToolState{state}::decode_at", f'decode_status(v, p, "{status}")?', *(f'{key}: o.field("{key}")?' for key in fields))


def check_tool_registrations(follow):
    compose = RUNTIME + "production/tools.rs"
    consumers = CORE + "tools/context/consumers.rs"
    follow(RUNTIME + "production.rs", "Factory::compose_started", 'let (registry, registration) = tools::compose(',
           'let meeting_tool = meeting.as_ref().map(|meeting| {let handle = meeting.handle.clone(); ycoding_core::meeting::tool::register(&registry,',
           'let session_tools = self.session_tools(', 'let session_registration = session_tools.as_ref().map(|tools| {'
           'registry.finalize(session_reservation, tools.clone().entries(), ycoding_core::tools::registry::Options::direct())',
           '_registration: registration,', '_meeting_tool: meeting_tool,', '_session_tools: session_registration')
    follow(RUNTIME + "production.rs", "Factory::session_tools", 'Some(SessionTools::new(SessionDependencies {')
    follow(compose, "compose", 'let mut entries: Vec<(String, Arc<dyn Tool>)> = vec![',
           'entries.push((project::NAME.into(), Arc::new(Project {', 'registry.register(entries, registry::Options::direct())',
           'Ok((registry, registration))', final=True)
    follow(BUILTIN + "native.rs", "definition", 'let JsonValue::Object(parts) = parse_json(source)',
           'let part = |key: &str| parts.get(&key.into()).cloned();', 'name: name.into(), description, input_schema: part("inputSchema")')
    for name, path in TOOL_DEFINITIONS.items():
        if name == "meeting":
            follow(path, "register", 'registry.register(vec![(NAME.into(), tool_with(starter))], Options::direct())', final=True)
            follow(path, "tool_with", 'DynamicTool::new(DESCRIPTION, input_schema(), None, None, move |input, _|',
                   'let output = run_action(input, starter).await.map_err(Failure::message)?;')
            continue
        owner = ''.join(word.title() for word in name.split('_'))
        if name in ("goal", "session_control", "subagent_control", "subagent_report"):
            prefix = "crate::tools::builtin::session_control::" if name == "session_control" else ""
            follow(consumers, "SessionTools::new", f'{name}: Arc::new({prefix}{owner} {{')
            follow(consumers, "SessionTools::entries", f'("{name}".into(), self.{name})')
        elif name != "project":
            prefix = f"ycoding_core::tools::builtin::{name}::" if name in TOOL_FIELDS["operation"] else ""
            follow(compose, "compose", f'("{name}".into(), Arc::new({prefix}{owner} {{')
        if name == "worktree":
            continue
        filename = Path(TOOL_SCHEMAS[name]).name
        if name == "memory":
            follow(path, "Memory::definition", f'input_schema: parse_json(include_str!("{filename}")).unwrap()')
            continue
        if name in ("image_gen", "video_gen"):
            filename = "../" + filename
        follow(path, owner + "::definition", f'definition(name, include_str!("{filename}"))', final=True)


def check_tool_discriminators(sources, follow, errors):
    def check(name, path, decoded):
        schema = TOOL_SCHEMAS[name]
        payload = json.loads(sources[schema])
        field = "operation" if name in TOOL_FIELDS["operation"] else "action"
        declared = schema_actions(payload.get("inputSchema", payload), field)
        if not decoded or len(set(decoded)) != len(decoded) or set(decoded) != declared:
            errors.append(f"tool discriminator mismatch: {schema} and {path} for {name}")

    for name, owner in (("goal", "Goal"), ("session_control", "SessionControl"), ("project", "Project"),
                        ("subagent_control", "Control"), ("subagent_report", "Report")):
        path = TOOL_DEFINITIONS[name]
        if name.startswith("subagent_"):
            follow(path, f'Subagent{owner}::settle', f'let input = {owner}::decode(&input).map_err(invalid)?;')
            path = "apps/schema/src/session_orchestration.rs"
            method = owner + "::decode_at"
            follow(path, method, 'let o = ObjectDecoder::new(v, p)?; match o.tag("action",')
        elif name == "project":
            follow(path, "Project::settle", 'let operation = input(&value)?;')
            method = "input"
            follow(path, method, 'let object = decode(value)?; let action = object.tag("action",')
        else:
            method = owner + "::settle"
            follow(path, method, 'let input = decode(&value)?; let action = input.tag("action",')
        body = publication_method(sources[path], method)
        check(name, path, literals(body.partition('.tag("action",&[')[2].partition('])')[0]))

    memory = TOOL_DEFINITIONS["memory"]
    follow(memory, "Memory::settle", 'let input = object(&input)?; let action = text(input, "action")?; validate_input(input, &action)?;')
    allowed = publication_method(sources[memory], "validate_input").partition("matchaction{")[2].partition("_=>")[0]
    arms = re.findall(r'((?:"[a-z-]+"\|)*"[a-z-]+")=>&\["action"', allowed)
    check("memory", memory, [action for arm in arms for action in literals(arm)])
    lsp = TOOL_DEFINITIONS["lsp"]
    follow(lsp, "Lsp::settle", 'self.hub.clone().run(decode(&input)?, context).await})', final=True)
    follow(lsp, "decode", 'serde_json::from_str(&ycoding_schema::stringify_json(input))', 'serde_json::from_value(value)')
    actions = declaration_body(sources[lsp], '#[serde(rename_all = "snake_case")]\nenum Action {', '\n}')
    check("lsp", lsp, [snake(variant) for variant in actions.rstrip(',').split(',')])
    if not declaration_body(sources[lsp], 'struct Input {', '\n}').startswith('action:Action,'):
        errors.append("missing LSP input action: " + lsp)
    worktree = TOOL_DEFINITIONS["worktree"]
    definition = publication_method(sources[worktree], "Worktree::definition").partition('input_schema:')[2].partition('output_schema:')[0]
    if sorted(re.findall(r'"action":\{"type":"string","const":"(\w+)"', definition)) != ["create", "list"]:
        errors.append("invalid worktree action inputs: " + worktree)
    follow(worktree, "Worktree::settle", 'let input = object(&input)?; let action = utf8(input, "action")?;', 'if action == "list"', 'if action != "create"')
    meeting = TOOL_DEFINITIONS["meeting"]
    follow(meeting, "input_schema", '"action":{"type":"string","enum":["start","status","stop"]}')
    follow(meeting, "run_action", 'let action = text("action", 32)?', 'if !matches!(action.as_str(), "start" | "status" | "stop")')
    follow(TOOL_DEFINITIONS["interaction"], "Interaction::settle", 'let input = to_serde(&input)?;',
           'boundary::execute(&self.authority, &policy, &call, input)')
    boundary = CORE + "platform/interaction/boundary.rs"
    follow(boundary, "decode_input", 'serde_json::from_str(include_str!("../../tools/builtin/interaction.tool.json"))',
           'super::validation::compile(&contract["inputSchema"])', 'if INPUT.is_valid(input)')
    follow(boundary, "execute", 'decode_input(&input).map_err(|e| e.to_string())?;', 'let operation = text(&input, "operation");',
           'if operation == "status"', 'if operation == "request"', 'if operation == "stop"',
           'match text(&input, "operation") {"observe" => {', '"highlight" => {', '"confirm" => {',
           'if text(&input, "operation") == "run"', 'authority.run(session,generation,revision,input["script"].clone())',
           'authority.propose(session,generation,revision,&call_id,input["action"].clone(),input["intent"].as_u64(),input.get("expect").cloned())')
    check("interaction", boundary, ("status", "request", "stop", "observe", "highlight", "confirm", "run", "perform"))
    follow(IMAGE + "mod.rs", "ImageGen::settle", 'let request = decode(&input)?;')
    follow(VIDEO + "mod.rs", "VideoGen::settle", 'let request = input::decode(&input)?;')
    follow(IMAGE + "input.rs", "decode", 'let operation = match text(fields, "operation")? {')
    follow(VIDEO + "input.rs", "decode", 'let operation = text(fields, "operation")?.ok_or_else(', 'match operation {')
    image = publication_method(sources[IMAGE + "input.rs"], "decode")
    operations = re.findall(r'Some\("(\w+)"\)=>Operation::(\w+)', image)
    check("image_gen", IMAGE + "input.rs", [literal for literal, variant in operations if literal == snake(variant)])
    video = publication_method(sources[VIDEO + "input.rs"], "decode").partition("matchoperation{")[2].partition("_=>")[0]
    arms = re.findall(r'((?:"\w+"\|)*"\w+")=>\{', video)
    check("video_gen", VIDEO + "input.rs", [operation for arm in arms for operation in literals(arm)])


def check_tool_receipts(sources):
    errors = ["missing tool receipt source: " + path for path in TOOL_RECEIPT_PATHS if not sources.get(path)]
    if errors:
        return errors
    follow = source_bindings(sources, errors)
    check_tool_registrations(follow)
    check_tool_discriminators(sources, follow, errors)
    check_tool_states(sources, follow, errors)
    session = CORE + "session/"
    publisher = session + "runner/publisher.rs"
    runner = session + "runner/mod.rs"
    execute = BUILTIN + "execute.rs"
    updater = session + "message_updater.rs"
    invocation = session + "tool_invocation.rs"
    schema = "apps/schema/src/tool_invocation.rs"
    follow(BUILTIN + "session_control.rs", "SessionControl::settle", 'let earlier = (action == "history").then(|| earlier(&input)).transpose()?;',
           'authorize_control(&self.policy, &context, "session_control", action, &value).await?;',
           'else if let Some(earlier) = earlier {return Ok(ToolOutput {structured: self.sessions.model_lookup(&context, &self.policy, earlier).await?, content: Vec::new()});}')
    follow(publisher, "Publisher::start_tool", 'self.enqueue("session.tool.input.started", ObjectEncoder::new().field("callID", id).field("name", name).finish(), now).await', final=True)
    follow(publisher, "Publisher::push", 'if tool.called || tool.settled || tool.name != call.name {return Err(',
           'self.enqueue("session.tool.called", ObjectEncoder::new().field("callID", &call.id).field("input", &call.input)'
           '.field("executed", &provider).optional("state", &call_state).finish(), now).await?;')
    follow(execute, "Host::invoke", 'let (name, entry) = path.as_str().and_then(|path| self.registrations.get(path)).ok_or(ToolFailure::Internal)?;',
           'let sequence = self.invocations.fetch_add(1, Ordering::Relaxed);',
           'self.context.session_id.encode(), self.context.source.encode(), self.context.invocation_id.encode(), (sequence as f64).encode()',
           'let index = self.record(Call {tool: path.clone(), status: "running", input: input.clone(), id: Some(id.clone()), '
           'index: Some(sequence), name: Some(name.clone()), structured: None});',
           'self.hooks.invoke_nested(name, entry, input.unwrap_or(JsonValue::Null), context).await;',
           'Err(error) => {self.settle_invocation(index, ycoding_schema::tool_invocation::Status::Error, None).await?;',
           'self.settle_invocation(index, ycoding_schema::tool_invocation::Status::Completed, Some(output.structured.clone())).await?;')
    follow(execute, "Host::settle_invocation", 'let call = calls.get(position).ok_or(ToolFailure::Internal)?;',
           'id: call.id.clone().ok_or(ToolFailure::Internal)?,', 'name: call.name.clone().ok_or(ToolFailure::Internal)?.into(), '
           'tool: call.tool.clone(), status, input: call.input.clone(), structured: structured.clone()',
           'if let Some(settle) = &self.context.invocation_settled && let Err(error) = settle(invocation).await',
           'return Err(ToolFailure::Cancelled);}', 'self.settle_call(position, match status {'
           'ycoding_schema::tool_invocation::Status::Completed => "completed", ycoding_schema::tool_invocation::Status::Error => "error"}, '
           'structured); Ok(())', final=True)
    follow(execute, "call_list", 'if settled && call.status == "running" {call.status = "error"; call.structured = None;}',
           'let mut output = ObjectEncoder::new().field("tool", &call.tool).field("status", call.status).optional("id", &call.id)'
           '.optional("name", &call.name.as_deref().map(LosslessString::from)); if !live_history {output = output.optional("input", &call.input)'
           '.optional("structured", &call.structured);}', 'Some(output.finish())}).collect())', final=True)
    settled = declaration_body(sources[schema], 'record_type!(Settled {', '\n});')
    if settled != compact_expression('id: LosslessString => "id", index: NonNegativeInt => "index", name: LosslessString => "name", '
                                     'tool: LosslessString => "tool", status: Status => "status",} {input: JsonValue => "input", structured: JsonValue => "structured",'):
        errors.append("unbound nested tool receipt: " + schema)
    follow(runner, "Local::physical", 'let invocations = (call.name.as_str() == Some("execute")).then(|| {Arc::new(publisher::Invocations::new('
           'store.clone(), session.clone(), assistant.clone(), call.id.clone()))});',
           'let invocation_settled = invocations.as_ref().map(|invocations| {', 'invocations.settle(invocation, now).await.map_err(',
           'invocation_id: call.id.clone(), current: None, invocation_settled,',
           'let structured = match invocations {Some(invocations) => {invocations.finish(structured, clock.now()).await?} None => structured};',
           'let success = ObjectEncoder::new().field("callID", &call.id).field("executed", &false).field("structured", &structured)')
    follow(publisher, "Invocations::settle", 'let event = super::event(&self.session, Some(&self.assistant), "session.tool.invocation-settled", '
           'ObjectEncoder::new().field("callID", &self.call).field("invocation", &invocation).finish(), now)?;',
           'crate::session::projector::closing_write(&self.store.client, move |tx| {crate::session::projector::append_invocation(tx, &event)}).await?; Ok(())',
           adjacent=True, final=True)
    follow(publisher, "Invocations::finish", 'if let Some(JsonValue::Array(calls)) = structured.get(&"toolCalls".into()) {let mut remaining = Vec::new(); '
           'for call in calls {match ycoding_schema::tool_invocation::Settled::decode(call) {Ok(invocation) => self.settle(invocation, now).await?, '
           'Err(_) => remaining.push(call.clone())}} structured.insert("toolCalls".into(), JsonValue::Array(remaining));} Ok(structured)', final=True)
    follow(session + "projector.rs", "append_invocation", 'object.field("assistantMessageID").map_err(record_error)?;',
           'object.field("callID").map_err(record_error)?;', 'object.field("invocation").map_err(record_error)?;',
           'tx.get::<MessageTable>(&key(assistant.as_lossless()))?.filter(|row| row.session_id == event.aggregate_id)',
           'session_message::AssistantContent::Tool(tool) if tool.id == call => Some(tool)', '.filter(|tool| tool.name.as_str() == Some("execute"))',
           'structured.and_then(|state| state.get(&"toolCalls".into())) {for call in calls {if let Ok(previous) = ycoding_schema::tool_invocation::Settled::decode(call) '
           '&& previous.id == invocation.id {return Ok(());}}} if !matches!(tool.state, session_message::ToolState::Running(_)) '
           '{return Err(Error::Rejected("Invocation outer tool is not running"));} append(tx, event)?; Ok(())', final=True)
    follow(session + "projector.rs", "fold_decoded", '_ => return super::message_updater::fold(tx, event, &decoded.0)')
    follow(updater, "fold", '"session.tool.invocation-settled" | "session.tool.success" | "session.tool.failed"',
           'let assistant_id = object.field("assistantMessageID").map_err(record_error)?; if let Some(row) = owned_assistant(tx, event, &assistant_id)? {',
           'update_assistant(&mut assistant, decoded)?; update_message(tx, &row, &session_message::Info::Assistant(assistant))?;')
    follow(updater, "owned_assistant", 'row.session_id == event.aggregate_id && row.type_.as_str() == Some("assistant")')
    follow(updater, "update_assistant", 'Some("session.tool.input.started") => assistant.content.push(AssistantContent::Tool(Box::new(session_message::AssistantTool {'
           'id: object.field("callID").map_err(record_error)?, name: object.field("name").map_err(record_error)?,',
           'tool.id == call_id', 'Some("session.tool.called") => {', 'tool.state = ToolState::Running(session_message::ToolStateRunning {input: object.field("input").map_err(record_error)?,',
           'Some("session.tool.invocation-settled") => {if tool.name.as_str() == Some("execute") && let ToolState::Running(state) = &mut tool.state '
           '{state.structured = super::tool_invocation::settle(&state.structured, &object.field("invocation").map_err(record_error)?);}}',
           'Some("session.tool.success") => {if let ToolState::Running(state) = &tool.state {',
           'let structured = if tool.name.as_str() == Some("execute") {super::tool_invocation::merge_structured(&state.structured, &structured)} else {structured}; '
           'tool.state = ToolState::Completed(session_message::ToolStateCompleted {input: state.input.clone(), structured,',
           'Some("session.tool.failed") => {', 'ToolState::Running(state) => Some((state.input.clone(), state.structured.clone(), state.content.clone()))',
           'tool.state = ToolState::Error(session_message::ToolStateError {input, structured, content,')
    follow(updater, "update_message", 'let JsonValue::Object(value) = message.encode()',
           'ycoding_store::session::source_changed(tx, &row.session_id, row.seq)?; MessageTable::put(tx, &Message {data: JsonValue::Object(data), ..row.clone()})', final=True)
    follow(invocation, "settle", 'object.get(&"id".into()) == Some(&JsonValue::String(invocation.id.clone())) {*call = invocation.encode(); found = true;}} '
           'if !found {calls.push(invocation.encode());} next.insert("toolCalls".into(), JsonValue::Array(calls)); merge_structured(&JsonObject::new(), &next)', final=True)
    follow(invocation, "merge_structured", 'if let Ok(settled) = Settled::decode(call)', 'held.insert(settled.id, call.clone());',
           'seen.insert(id.clone()); if let Some(settled) = held.get(id) {*call = settled.clone();}', 'for id in order {if !seen.contains(&id) {calls.push(held.remove(&id)',
           'ordered.sort_by_key(|(index, _)| *index);', 'result.insert("toolCalls".into(), JsonValue::Array(calls)); result', final=True)
    follow(CORE + "usage_view.rs", "Service::prepare", 'let rows = readable::<MessageTable>(', 'if let Some(features) = &mut features {features.message(&row);}')
    return errors


def check_action_projection(sources, follow, errors):
    root = CORE + "feature_value.rs"
    outcomes = FEATURE + "outcomes.rs"
    schema = "apps/schema/src/feature_value.rs"
    if declaration_body(sources[schema], "pub const MAX_ROWS: usize = ", ";") != "64":
        errors.append("unexpected feature row budget: " + schema)
    registry = declaration_body(sources[root], 'static FEATURES: LazyLock<BTreeMap<&str, Feature>> = LazyLock::new(|| {', '\n});')
    if not registry.endswith(compact_expression('Some((id, Feature {label: fields.next()?, version: NonNegativeInt::new(fields.next()?.parse().ok()?).ok()?, '
                                                'coverage: fields.next()?, trigger: fields.next()?}))}).collect()')):
        errors.append("missing literal trigger in feature lookup: " + root)
    actions = declaration_body(sources[outcomes], 'static ACTIONS: LazyLock<BTreeMap<(&str, &str), &str>> = LazyLock::new(|| {', '\n});')
    if actions != compact_expression('FEATURES.iter().filter(|(id, _)| id.starts_with("action.")).filter_map(|(&id, feature)| {'
                                     "let (name, value) = feature.trigger.split_once(' ')?; "
                                     '''(!value.contains('.') && name != "decision").then_some(((name, value), id))}).collect()'''):
        errors.append("missing literal tool action lookup or included nested facets: " + outcomes)
    follow(outcomes, "text", 'match object.get(&field.into())? {JsonValue::String(value) => value.as_str(), _ => None}', final=True)
    branches = ''.join(' | '.join(json.dumps(tool) for tool in tools) + f' => "{field}",' for field, tools in TOOL_FIELDS.items())
    follow(outcomes, "action_id", "-> Option<&'static str> {let field = match name {" + branches + '_ => return None};',
           'let JsonValue::Object(input) = state.get(&"input".into())? else {return None;}; let value = text(input, field)?; '
           'ACTIONS.get(&(name, value)).copied()', adjacent=True, final=True)
    follow(outcomes, "Projection::message", 'if message.type_.as_str() != Some("assistant") {return;} let JsonValue::Object(data) = &message.data else {return;}; '
           'let Some(JsonValue::Array(parts)) = data.get(&"content".into()) else {return;};',
           'for part in parts {let JsonValue::Object(part) = part else {continue;}; if text(part, "type") != Some("tool") {continue;} '
           'let (Some(name), Some(JsonValue::Object(state))) = (text(part, "name"), part.get(&"state".into())) else {continue;};',
           'if self.outcomes.tool(name, state) {self.observe(message.time_created);}',
           'if name == "execute" && let Some(JsonValue::Object(structured)) = state.get(&"structured".into()) '
           '&& let Some(JsonValue::Array(calls)) = structured.get(&"toolCalls".into()) {for call in calls {if let JsonValue::Object(call) = call '
           '&& let Some(name) = text(call, "name") && text(call, "id").is_some() && matches!(text(call, "status"), Some("completed" | "error")) '
           '{self.outcomes.tool(name, call);}}}}', adjacent=True, final=True)
    follow(outcomes, "Outcomes::tool", '-> bool {if name.len() > 64 {return false;} let id = format!("tool.{name}"); '
           'let Some((&id, _)) = FEATURES.get_key_value(id.as_str()) else {return false;}; let action = action_id(name, state); let status = text(state, "status");',
           'let command_failed = name == "shell" && matches!(state.get(&"structured".into()), Some(JsonValue::Object(fields)) '
           'if matches!(fields.get(&"exit".into()), Some(JsonValue::Number(exit)) if *exit != 0.0) || matches!(fields.get(&"timeout".into()), Some(JsonValue::Bool(true))));',
           'for totals in std::iter::once(self.tools.entry(id).or_default()).chain(action.map(|key| self.actions.entry(key).or_default())) {totals.observations += 1; '
           'match status {Some("completed") if command_failed => totals.failed += 1, Some("completed") => {} Some("error") => totals.failed += 1, '
           'Some("running" | "streaming") => totals.pending += 1, _ => totals.unknown += 1}} true', adjacent=True, final=True)
    follow(outcomes, "Outcomes::append", 'rows.push(route);} for (id, totals) in self.tools.into_iter().chain(self.actions) {'
           'let mut tool = row(id, "observational", "tool_call", "Retained assistant calls, including nested settlements. '
           'Errors and shell failures are not task outcomes. An action is a subset of its tool.")?;',
           'totals.fill(&mut tool); tool.failed = count(totals.failed); tool.reason = Some("downstream_use_unobserved".into()); rows.push(tool);} Some(())',
           adjacent=True, final=True)
    follow(root, "Projection::finish", 'self.outcomes.append(&mut rows)?; if rows.len() > MAX_ROWS {partial = true; rows.truncate(MAX_ROWS);} '
           'let status = if partial {"partial"}', 'scope: "backend".into(), status: status.into()')


def runtime_feature(key):
    family, dot, _ = key.partition(".")
    return bool(dot) and family in RUNTIME_FAMILIES


def runtime_rows(rows):
    return [row for row in rows if runtime_feature(row[0])]


def check_runtime_registry(source):
    root = CORE + "feature_value.rs"
    errors = []
    if declaration_body(source, "const INVENTORY: &str = ", ";") != f'include_str!("../../../{RUNTIME_LABELS}")':
        errors.append(f"wrong embedded feature inventory: {root} must include {RUNTIME_LABELS}")
    registry = declaration_body(source, 'static FEATURES: LazyLock<BTreeMap<&str, Feature>> = LazyLock::new(|| {', '\n});')
    prefix = compact_expression(r"""INVENTORY.lines().skip(1).filter_map(|line| {let mut fields = line.split('\t'); let id = fields.next()?;
                                  if !matches!(id.split_once('.')?.0,""")
    suffix = compact_expression(') {return None;} Some((id, Feature {label: fields.next()?, version: NonNegativeInt::new(fields.next()?.parse().ok()?).ok()?, '
                                'coverage: fields.next()?, trigger: fields.next()?}))}).collect()')
    if not registry.startswith(prefix) or not registry.endswith(suffix):
        errors.append("runtime feature ID or field lookup changed: " + root)
    elif Counter(registry[len(prefix):-len(suffix)].split("|")) != Counter(f'"{family}"' for family in RUNTIME_FAMILIES):
        errors.append("runtime feature families changed: " + root)
    return errors


def check_feature_projection(features, sources):
    missing = [f"missing feature projection source: {path}" for path in FEATURE_PATHS if not sources.get(path)]
    if missing:
        return missing
    errors = []
    follow = source_bindings(sources, errors)
    check_learning_sources(follow)
    check_verified_detector(follow)
    check_verified_completion(sources, follow, errors)
    check_verified_window(sources, follow, errors)
    check_cache_producers(sources, follow, errors)
    check_cache_subtotals(sources, follow, errors)
    check_cache_wire(sources, follow, errors)
    check_cache_receipts(sources, follow, errors)
    check_usage_notices(sources, follow, errors)
    check_usage_coverage(sources, follow, errors)
    check_partial_prices(follow)
    check_usage_sources(sources, follow, errors)
    check_action_projection(sources, follow, errors)
    check_learning_publication(sources, follow, errors)
    check_comparison_rows(follow)
    check_dashboard_readers(follow)
    root = CORE + "feature_value.rs"
    requests = FEATURE + "requests.rs"
    context = FEATURE + "context.rs"
    outcomes = FEATURE + "outcomes.rs"
    comparison = FEATURE + "comparison.rs"
    view = CORE + "usage_view.rs"
    code = {path: "".join(sources[path].split()) for path in (root, requests, context, outcomes, view,
            CORE + "session/refinement.rs", "apps/schema/src/usage_dashboard.rs")}

    def require(path, *edges):
        for edge in edges:
            if "".join(edge.split()) not in code.get(path, ""):
                errors.append(f"disconnected feature projection: {path} needs {edge}")

    errors += check_runtime_registry(sources[root])
    require(root, "let feature = FEATURES.get(id)?", "label: feature.label.into(), version: feature.version, coverage: feature.coverage.into()",
            "owner: Weak<Ledger>", "owners: Vec<Weak<Ledger>>", "pub(crate) learning: Learning")
    for method, truncations in (("Sources::collect", []), ("Projection::finish", ["MAX_ROWS"]),
                                ("Learning::merge", ["MAX_ROWS-self.rows.len()"]), ("Cache::stage", []), ("Cache::commit", [])):
        body = publication_method(sources[root], method)
        if (re.search(r'\b(?:rows|owners|keys|publications)(?:\.(?:clear|drain|retain|pop|remove|split_off)\(|=(?!=))', body)
                or re.findall(r'\brows\.truncate\(([^;]*)\);', body) != truncations
                or body.count("letmutrows=") > 1):
            errors.append(f"empty or replaced projection: usage.dashboard feature rows at {root}#{method}")
    require(CORE + "session/refinement.rs", "pub(crate) use budget::{latest, latest_discovery};")
    require(view, "features: Arc<feature_value::Cache>", "harness: Arc<feature_value::Sources>", "features.request(&row, &model, timing.as_ref())",
            "features.admission(&snapshot, &row)", "features.task(&row)", "features.message(&row)", "features.route(&row)",
            'requests > 0 && row.cell.family.as_str() == Some("backend") && row.cell.span == 900_000',
            "features.corrected(&row.cell, &amount, requests as u64)")
    for table in ("UsageAnalyticsRequestTable", "RequestTable", "TaskTable", "MessageTable", "AdmissionReceiptTable"):
        require(view, f"readable::<{table}>(")
        require(root, table + "::NAME")
    require("apps/schema/src/usage_dashboard.rs", 'features: crate::feature_value::Report => "features"')
    require(requests, "request.measurement().filter(|m| m.version == 2)", "&measurement.exposures,", "totals.legacy += 1",
            'for id in [Some("service.provider"), source].into_iter().flatten()', "totals.all.add(request, amount.as_ref())",
            "self.physical.saturating_add(request.attempts as u64)", "value.physical = count(self.all.physical)",
            "value.reported = count(self.reported)", "value.priced = count(self.priced)", "value.known_cost = self.all.spend.amount()",
            "value.latency_samples = count(times.len() as u64)", "self.consent_start.is_some_and(|start| request.time_created >= start)",
            "totals.days.pop_first()", "source_feature(&request.source, &request.agent)",
            "source_feature(&cell.dimensions.source, &cell.dimensions.agent)", "totals.all.spend.add(amount)",
            "totals.current_catalog = totals.current_catalog.saturating_add(requests)")
    require(context, "self.recall.record(day, exposure.recall)", "self.harness.record(day, exposure.harness)",
            "exposure.recall.zip(exposure.harness)", "self.groups[usize::from(recall) + 2 * usize::from(harness)] += 1",
            'evidence(self.recall, "service.recall",', 'evidence(self.harness, "service.harness",',
            "value.overlap = count(both)", "value.unknown = count(missing)", "value.exposed = count(axis.exposed)")
    require(outcomes, "message.session_id == receipt.session_id", "message.seq > receipt.admitted_seq",
            "request.route_id.as_str()", "u64::try_from(request.attempts)", "request.outcome.as_ref().and_then(LosslessString::as_str)",
            "route.physical = count(totals.physical)", "route.cancelled = count(totals.states.cancelled)",
            "route.failed = count(totals.states.failed)", "totals.states.fill(&mut route)",
            "row.admitted_seq == receipt.admitted_seq", "admission.verified = count(self.admissions.verified)",
            'row("run.admission",', 'row("team.delegation",', "self.outcomes.tool(name, state)", "self.outcomes.tool(name, call)",
            'format!("tool.{name}")',
            'route.starts_with("ai-sdk:")', '"route.ai_sdk"', '''format!("route.{}", route.replace('-', "_"))''',
            *(f"rows.push({group})" for group in ("admission", "task", "route", "tool")))
    require(requests, 'Some("grok") => Some("grok")', 'totals.mixed_provider |= totals.provider != provider')
    routing = publication_method(sources[requests], "source_feature").partition("matchsource.as_str()?{")[2].partition("_=>None")[0]
    routing = re.sub(r'=>\{(Some\("[\w.]+"\))\}', r'=>\1', routing)
    pairs = re.findall(r'"([\w-]+)"=>Some\("([\w.]+)"\)', routing)
    guards = ('crate::voice_usage::SOURCEifagent.as_str()==Some(crate::voice_usage::AGENT)=>Some("media.voice_costs")',
              '"prompt"ifagent.as_str()==Some("image_gen")=>Some("media.image_costs")',
              '"prompt"ifagent.as_str()==Some("video_gen")=>Some("media.video_costs")')
    if (len(pairs) != len(REQUEST_FEATURES) or dict(pairs) != REQUEST_FEATURES or routing.count("=>") != len(pairs) + len(guards)
            or any(not 0 <= routing.find(guard) < routing.find('"prompt"=>') for guard in guards)):
        errors.append("unmapped or misattributed feature request source: " + requests + "#source_feature")
    embedded = {key for key in features if runtime_feature(key)}
    required = set(REQUEST_FEATURES.values()) | {"service.provider", "analytics.telemetry", "service.recall", "service.harness",
                                                 "learning.comparison", "service.harness_trial", "run.admission", "team.delegation",
                                                 "action.session_control.history", "media.voice_costs", "media.image_costs", "media.video_costs"}
    for path in (root, requests, outcomes, context, comparison):
        required.update(re.findall(r'"([a-z][a-z_]+\.[a-z_][a-z0-9_.]*)"', sources[path]))
    registered = Inventory()
    tools(registered)
    providers(registered)
    errors.extend(registered.errors)
    actions = {key for key in features.keys() | registered.features.keys() if key.startswith("action.")}
    for key in sorted(actions):
        item = registered.features.get(key)
        if not item or features.get(key) != item:
            errors.append("unmapped or misattributed tool action: " + key)
        if item and item.coverage == "instrumented":
            required.add(key)
    for key, item in registered.features.items():
        if key.startswith(("tool.", "route.")):
            name = "ai_sdk" if item.trigger == "ai-sdk:*" else item.trigger.replace("-", "_")
            target = key.partition(".")[0] + "." + name
            if target != key or len(item.trigger.encode()) > 64:
                errors.append("unresolvable runtime feature lookup: " + key)
            required.add(target)
    for key in sorted(required - embedded):
        errors.append("feature not found in product lookup: " + key)
    return errors


def check_feature_contract(inventory):
    for lib in (CORE + "lib.rs", "apps/schema/src/lib.rs"):
        inventory.require(lib, "pub mod feature_value;")
    inventory.require(CORE + "session/pending.rs", "PendingTable::insert(tx, &record)?", "AdmissionReceiptTable::insert(")
    inventory.require(CORE + "session/orchestration/projection.rs", "TaskTable::insert(")
    inventory.require(BUILTIN + "session_control.rs", 'action == "history"')
    inventory.errors += check_tool_receipts({path: production(read(path)) for path in TOOL_RECEIPT_PATHS})
    inventory.require(BUILTIN + "execute.rs", 'let calls = call_list(&host.calls, true); let mut structured = ObjectEncoder::new().field("toolCalls", &calls);',
                      'structured: structured.finish()', '.field("tool", &call.tool)', '.field("status", call.status)',
                      '.optional("id", &call.id)', '.optional("name", &call.name.as_deref().map(LosslessString::from))',
                      '.optional("input", &call.input)', '.optional("structured", &call.structured)')
    for entry in ("audition", "conversation"):
        if "voice_usage::record(" not in production(block(RUNTIME + "voice.rs", "async fn " + entry + "(", "\n}")):
            inventory.errors.append("missing voice usage producer: " + entry)
    inventory.require(CORE + "voice_usage.rs", 'const AGENT: &str = "voice";', 'const SOURCE: &str = "prompt";',
                      "source: SOURCE, agent: &AGENT.into()", 'type_: "session.provider.request.recorded.2"',
                      "tx.get::<RequestTable>(&identity)?", "tx.get::<UsageAnalyticsRequestTable>(&identity)?", "projector::append(")
    inventory.require("apps/schema/src/session_message.rs", '.field("type", "tool")', '.field("state", &self.state)', '.field("input", &self.input)')
    inventory.require(RUNTIME + "session_ingress.rs", 'dispatcher.handle("session.generate", generate)', 'services.generate.generate(')
    inventory.require(CORE + "session/generate.rs", "self.executor.generate(&request)")
    inventory.errors += compare(REQUEST_FEATURES.keys(), set(literals(block(RUNTIME + "usage_accounting.rs", "const SOURCES:"))),
                                "feature request receipts")
    schema = "apps/schema/src/feature_value.rs"
    proto = "protocol/ycoding/v5/resources.proto"
    binding = GENERATED_V5 + "ycoding/v5/resources_pb.ts"
    inventory.require(proto, "optional FeatureValue_Report features = 11;", "required FeatureValue_Report_rows rows = 8;")
    inventory.require(binding, "features?: FeatureValue_Report | undefined", "items: FeatureValue_Row[]")
    for limit, member in [("MAX_ROWS", "Report_rows"), ("MAX_TREND", "Row_trend")]:
        size = one(r'const ' + limit + r': usize = (\d+);', production(read(schema)))
        if one(r'count_max: (\d+)', block(proto, "message FeatureValue_" + member + " {", "\n}")) != size:
            inventory.errors.append("feature wire limit mismatch: " + member)
    for name in ("Report", "Row", "Arm", "Point"):
        if name == "Report":
            fields = re.findall(r'\.(?:field|optional)\("(\w+)"', block(schema, 'impl DomainEncode for Report {', '\n}'))
        else:
            fields = literals(block(schema, "record_type!(" + name + " {", "});"))
        message = "FeatureValue_" + name
        declared = re.findall(r'\b(?:required|optional)\s+\w+\s+(\w+)\s*=\s*(\d+)', block(proto, "message " + message + " {", "\n}"))
        generated = re.findall(r'^  (\w+)\??: ', block(binding, "export type " + message + " = ", "\n}"), re.M)
        if not fields or [(field, str(i)) for i, field in enumerate(fields, 1)] != declared or fields != generated:
            inventory.errors.append("feature projection schema, v5 and generated binding disagree: " + name)
    inventory.errors += check_feature_projection(inventory.features, {path: production(read(path)) for path in FEATURE_PATHS})


def latency_surfaces(inventory):
    diagnostics = "apps/web/src/remote/latency.ts"
    store = "apps/web/src/remote/store.ts"
    settings = WEB + "settings.tsx"
    shared = "apps/shared/src/remote/index.ts"
    inventory.require(settings, "remote.store.latency.subscribe(", "setReport(remote.store.latency.snapshot())", "report().trace.length",
                      "report().samples.length", "remote.store.readStoredLatency(before)", "setSaved({ status: \"ready\", data: outcome.data,")
    inventory.require(diagnostics, "new PerformanceObserver(", 'record({ kind: "long-task"', 'observer?.observe({ entryTypes: ["longtask"] })',
                      "samples.length > maxSamples", "trace.length > maxTrace", "samples: [...samples], trace: [...trace]")
    inventory.require(store, 'latency.recordRequest({ operation: "account.read"', "latency.recordTrace(sample)", "latency.recordCreation(",
                      "latency.recordConnection(diagnostic)", 'container.state.telemetryConsent.status !== "enabled"',
                      "latency.subscribe((sample)", "pendingLatency.splice(0, RemoteLimits.maxLatencyBatch)",
                      'if (outcome.status === "unknown") {setState({latencySync: "unknown"})', 'accepted === samples.length ? "saved" : "failed"')
    inventory.require(shared, 'value.kind === "long-task"', 'value.durationMs >= 50', 'value.kind !== "request"',
                      "enumLabels[Telemetry_RequestSample_operationSchema.typeName]", "maxLatencyBatch: 20", "maxLatencyDurationMs: 600_000")
    for name, trigger, locator in [("connection", "connection", "recordConnection"), ("create", "create", "recordCreation"),
                                   ("request_trace", "request", "recordTrace"), ("account_read", "account.read", "recordRequest")]:
        inventory.require(diagnostics, locator + ":")
        inventory.add("web.latency", name, "Web diagnostic · " + trigger, trigger,
                      store + "#latency." + locator + " → " + diagnostics + "#" + locator + " → " + settings + "#LatencySettings",
                      "report", "Recorded in this tab only; not a machine telemetry selector", "Web,mobile", coverage="unknown")
    inventory.add("web.latency", "long_task", "Browser long task", "long-task", diagnostics + "#createLatencyDiagnostics → " +
                  shared + "#isRemoteLatencySample → " + store + "#flushLatency", "projection",
                  "Supported browser; 50–600000 ms; machine storage requires enabled consent", "Web,mobile", coverage="instrumented",
                  selector="telemetry.list data entries: sample.kind=long-task and durationMs")
    for name, title, edge in [("show", "Show report", "setSamplesOpen(!samplesOpen())"), ("copy", "Copy latency report", "navigator.clipboard.writeText(text())"),
                              ("clear", "Clear latency report", "remote.store.latency.clear(); remote.store.latency.clearTrace()"),
                              ("consent", "Save telemetry on this machine", "remote.store.setTelemetryConsent(event.currentTarget.checked)"),
                              ("read", "Read saved latency", "void readSaved()"), ("older", "Load older latency", "void readSaved(next())")]:
        inventory.require(settings, title, edge)
        scope = "Local tab report only" if name in {"show", "copy", "clear"} else "Connected machine and authorized settings scope"
        inventory.add("web.latency", name, "Web latency · " + title, title, settings + "#LatencySettings", "journey", scope, "Web,mobile")


def latency(inventory, operations):
    schema = "apps/schema/src/telemetry.rs"
    source = "protocol/ycoding/v5/platform.proto"
    domain = "apps/shared/src/client/generated/domain.ts"
    remote = "apps/shared/src/remote/index.ts"
    web_store = "apps/web/src/remote/store.ts"
    aliases = transport_aliases()
    inventory.require("apps/shared/src/remote/transport.ts", "handlers.onRequestTiming?.(timing)", "operation: requestedOperation,")
    supported = set(literals(block(remote, "const remoteOperations = [", "] as const")))
    supported.update(literals(block("apps/shared/src/remote/provider-auth.ts", "const providerAuthOperations = [", "] as const")))
    inventory.require(remote, "...providerAuthOperations", "!isOperation(value.operation)", "!telemetryRequestOperations.has(value.operation)")
    inventory.require(web_store, "latency.recordRequest(sample)", "!isRemoteLatencySample(sample)", "pendingLatency.push(sample)",
                      'owner.request("telemetry.append", { input: { samples } })', '"telemetry.list"')
    inventory.require(RUNTIME + "telemetry.rs", "telemetry::Batch::decode(", ".append(batch.samples)", ".list(limit, before.as_deref())",
                      "&convert::json_domain(&page.encode())", "v5::TelemetryPage::decode(", "v5::TelemetryListResult { data }")
    inventory.require(CORE + "telemetry/mod.rs", "resources::append_latency(", "page.data.push(telemetry::PageEntry {",
                      "resources::telemetry_allowed(", "erase_telemetry(", "if !allowed(tx)?", "saturating_sub(MAX_ROWS)",
                      "telemetry::Sample::LongTask(row)", "telemetry::Sample::decode(row.sample.value())", ".fence(snapshot)")
    inventory.require(TUI + "session.rs", "render_telemetry.ready(app.services.telemetry, now)", "render_telemetry.send(",
                      '"metric":"terminal.render"', '"telemetry.append"')
    inventory.require("apps/store/src/analytics/reports.rs", "surface = 'tui' AND metric = 'terminal.render'")
    inventory.require(RUNTIME + "production/composition.rs", "monitoring_provider::refresh(", "start_with_operations(")
    inventory.require(RUNTIME + "monitoring_provider.rs", "reports::terminal_render(analytics, start, end)", "current.terminal = report",
                      "reports::provider_summary(analytics, start, end)", "reports::task_states(analytics, start, end)",
                      "analytics_privacy_current(&publication.fence)", "client.analytics_privacy_current(&fence)")
    inventory.require(MONITOR, "monitoring_provider::terminal_render()", 'metric: text("tui_render")?', 'unit: text("milliseconds")?')
    inventory.require(schema, 'Some("long-task") => LongTaskSample::decode_at(v, p).map(Self::LongTask)',
                      'Self::LongTask(x) => x.encode()', 'o.literal("kind", &JsonValue::String("long-task".into()))?')
    inventory.require(source, "Telemetry_LongTaskSample value_2 = 2;", "Telemetry_LongTaskSample_kind kind = 1;")
    if "account.read" in supported or '"account.read"' in block(schema, "operations! {", "\n}"):
        inventory.errors.append("tab-only account timing added to machine telemetry")
    rows = []
    for name, section in [("RequestSample_operation", block(schema, "operations! {", "\n}")),
                          ("LongTaskSample_kind", block(schema, "impl DomainDecode for LongTaskSample {", "\n}")),
                          ("ClientSample_metric", block(schema, "literal_enum_type!(Metric,", "});"))]:
        enum = "Telemetry_" + name
        declared = re.findall(r'o.literal\("kind", &JsonValue::String\("([\w-]+)"', section) if name == "LongTaskSample_kind" else literals(section)
        wire = re.findall(r'=\s*(\d+)\s*\[\(ycoding\.v5\.domain_label\)\s*=\s*"([\w.-]+)"\]', block(source, "enum " + enum + " {", "\n}"))
        generated = re.findall(r'"(\d+)":\s*"([\w.-]+)"', block(domain, f'"ycoding.v5.{enum}": {{', "\n  }"))
        if not wire or len(declared) != len(set(declared)) or set(declared) != {label for _, label in wire} or len(declared) != len(wire):
            inventory.errors.append("client latency schema diverges from " + enum)
        if len(set(dict(wire))) != len(wire) or len(wire) != len(generated) or dict(wire) != dict(generated):
            inventory.errors.append("invalid generated client latency labels: " + enum)
        for code, label in wire:
            target = aliases.get(label, label)
            if name == "LongTaskSample_kind":
                state, feature = "Web,mobile", "web.latency.long_task"
            elif name == "ClientSample_metric":
                if label != "terminal.render":
                    inventory.require(web_store, f'latency.recordClient("{label}",')
                    inventory.require(remote, f'"{label}"')
                state = "TUI" if label == "terminal.render" else "Web,mobile"
                feature = "analytics.telemetry"
            elif target not in operations:
                state, feature = "legacy", "-"
            else:
                state = "request-eligible" if label in supported and "REMOTE_CLIENT" in operations[target].roles else "schema-only"
                feature = "v5." + snake(target)
            rows.append((label, code, state, feature))
    return sorted(rows)


def compare(required: set[str], actual: set[str], kind: str) -> list[str]:
    errors = []
    for reason, missing in [("unmapped", required - actual), ("obsolete", actual - required)]:
        if missing:
            errors.append(f"{reason} {kind} ({len(missing)}): {', '.join(sorted(missing)[:12])}")
    return errors


def check_table(path, header, expected):
    actual = tabular(path, header)
    required = {row[0]: row for row in expected}
    existing = {row[0]: row for row in actual}
    errors = compare(required.keys(), existing.keys(), path)
    if actual != sorted(actual):
        errors.append(f"unsorted mapping: {path}")
    fields = header.split("\t")
    for key in sorted(required.keys() & existing.keys()):
        if existing[key] != required[key]:
            changed = [name for name, a, b in zip(fields, existing[key], required[key]) if a != b]
            errors.append(f"stale mapping: {path}#{key}: {', '.join(changed)}")
    return errors


def check_catalog(inventory):
    contracts = tabular(PROFILES, PROFILE_HEADER)
    inventory.errors += compare({feature.contract for feature in inventory.features.values()},
                                {row[0] for row in contracts}, "measurement contracts")
    triggers = set()
    selectors = set()
    for key, label, version, state, trigger in inventory.rows():
        if not re.fullmatch(r'[a-z][a-z0-9_]*(?:\.[a-z0-9_]+)+', key) or len(key) > 128:
            inventory.errors.append(f"invalid feature ID: {key}")
        if not re.fullmatch(r'[1-9][0-9]*', version) or state not in {"instrumented", "unknown", "uninstrumented"}:
            inventory.errors.append(f"invalid feature version or coverage: {key}")
        selector = inventory.features[key].evidence
        if (state == "instrumented") != (selector != "-") or (selector != "-" and selector in selectors):
            inventory.errors.append(f"missing or ambiguous evidence selector: {key}")
        selectors.add(selector)
        for value in (label, trigger):
            if (not value or not value.isprintable() or value.strip() != value or len(value.encode()) > 256
                    or re.search(r'(?:https?://|[.][.]/|/(?:Users|home|tmp)/|(?:^|\s)(?:apps|specs|script|protocol)/|["\\]|\$\{)', value)
                    or "@" in value and not (key.endswith(".completion.mention") and value == trigger == "@")):
                inventory.errors.append(f"invalid public label or trigger: {key}")
        family = key.partition(".")[0]
        scope = family if family in {"v5", "tool", "service", "cli"} else key.rpartition(".")[0]
        if (scope, trigger) in triggers:
            inventory.errors.append(f"ambiguous feature lookup: {key}")
        triggers.add((scope, trigger))
        for site in inventory.features[key].owner.replace(" → ", ";").split(";"):
            path, _, locator = site.partition("#")
            if not locator or not (ROOT / path).is_file():
                inventory.errors.append(f"unresolved owner: {key} → {site}")


def discover():
    inventory = Inventory()
    operations = wire_operations()
    check_wire(inventory, operations)
    integrations(inventory, operations)
    for scan in (settings, launch_settings, installation, tools, resources, commands, process_entries, terminal, terminal_actions, desktop, web, mobile, completions, extensions, meeting_surfaces,
                 relay, providers, voice_and_interaction, comparison_surfaces, latency_surfaces, refinement, services):
        scan(inventory)
    check_catalog(inventory)
    check_projection(inventory, operations)
    check_receipts(inventory)
    check_feature_contract(inventory)
    metric_rows = metrics(inventory)
    labels = list(inventory.rows())
    tables = {
        "labels": (LABELS, HEADER, labels),
        "runtime": (RUNTIME_LABELS, HEADER, runtime_rows(labels)),
        "sources": (SOURCES, SOURCE_HEADER, list(inventory.sources(metric_rows))),
        "metrics": (METRICS, METRIC_HEADER, metric_rows),
        "latency": (LATENCY, LATENCY_HEADER, latency(inventory, operations)),
    }
    return inventory, tables


SUMMARY_HEADER = "scope\tkey\ttotal\tinstrumented\tunknown\tuninstrumented\textra"
JOURNEY_GROUPS = {
    "start_and_recover_runtime": "runtime service environment installer storage projection",
    "connect_and_select_model": "auth catalog inference provider route",
    "configure_workspace": "setting setting_value instruction",
    "compose_and_run": "prompt command context run agent",
    "manage_session_history": "session",
    "coordinate_work": "goal subagent team",
    "review_and_authorize": "decision guardrail policy",
    "retrieve_context": "cue memory skill",
    "inspect_and_improve": "advice harness learning refinement",
    "call_tools_and_integrations": "action tool tools integration lsp mcp extension platform",
    "participate_in_meetings": "meeting",
    "talk_while_coding": "voice",
    "create_and_review_media": "image media",
    "monitor_usage_and_cost": "analytics usage",
    "connect_clients": "dots native relay transport v5",
    "work_in_terminal": "cli tui",
    "work_in_desktop": "desktop",
    "work_in_browser": "chrome web",
    "work_on_phone": "mobile",
}

JOURNEY_RULES = (
    ("runtime", "runtime|service"),
    ("delete", "exact:session.remove v5.session.remove mcp.control.session_remove desktop.binding.delete "
               "desktop.command.delete desktop.palette.session_delete tui.binding.session_delete "
               "tui.switcher.delete tui.destination.delete mobile.destination.delete web.dialog.delete_session "
               "web.dialog.project.delete_session"),
    ("archive", "exact:v5.session.archive v5.session.unarchive mcp.control.session_archive mcp.control.session_unarchive "
                "desktop.binding.archive desktop.binding.unarchive desktop.command.archive desktop.command.unarchive "
                "desktop.palette.session_archive desktop.palette.session_unarchive tui.atelier.remove_session "
                "tui.binding.session_archive tui.switcher.archive tui.switcher.unarchive tui.destination.archive mobile.destination.archive"),
    ("compact", "compact|compaction"),
    ("history", "history|older|snapshot|transcript|messages"),
    ("orchestration", "team|subagent|subagents|coordination"),
    ("skill", "skill|skills"),
    ("decision", "decision|decisions"),
    ("voice", "voice"),
    ("media", "media|image|video"),
    ("meeting", "meeting|meetings"),
    ("quota", "quota|quotas"),
    ("telemetry", "telemetry"),
    ("latency", "latency"),
)


def matches_journey(key: str, rule: str) -> bool:
    if rule.startswith("exact:"):
        return key in rule.removeprefix("exact:").split()
    return not set(rule.split("|")).isdisjoint(re.split(r"[._]", key))


def reconciliation_rows(inventory, tables, operations):
    features = inventory.features
    states = Counter(feature.coverage for feature in features.values())
    rows = [("total", "all", str(len(features)), str(states["instrumented"]),
             str(states["unknown"]), str(states["uninstrumented"]),
             "source_coverage_only;not_completion_score")]
    by_family = defaultdict(Counter)
    by_contract = defaultdict(Counter)
    by_client = defaultdict(Counter)
    for key, feature in features.items():
        by_family[key.partition(".")[0]][feature.coverage] += 1
        by_contract[feature.contract][feature.coverage] += 1
        for client in feature.clients.split(","):
            by_client[client][feature.coverage] += 1
    for family in sorted(by_family):
        counts = by_family[family]
        layer = "runtime_embedded" if family in RUNTIME_FAMILIES else "non_runtime"
        rows.append(("family", family, str(sum(counts.values())), str(counts["instrumented"]),
                     str(counts["unknown"]), str(counts["uninstrumented"]), layer))
    assigned = Counter(family for group in JOURNEY_GROUPS.values() for family in group.split())
    if assigned != Counter(by_family.keys()):
        raise ValueError("journey groups must cover each source family exactly once")
    for group, members in JOURNEY_GROUPS.items():
        counts = sum((by_family[family] for family in members.split()), Counter())
        rows.append(("journey_group", group, str(sum(counts.values())), str(counts["instrumented"]),
                     str(counts["unknown"]), str(counts["uninstrumented"]), f"source_families={members}"))
    for contract in sorted(by_contract):
        counts = by_contract[contract]
        rows.append(("contract", contract, str(sum(counts.values())), str(counts["instrumented"]),
                     str(counts["unknown"]), str(counts["uninstrumented"]), "measurement_contract"))
    for client in sorted(by_client):
        counts = by_client[client]
        rows.append(("client", client, str(sum(counts.values())), str(counts["instrumented"]),
                     str(counts["unknown"]), str(counts["uninstrumented"]), "overlapping_client_tag"))
    for name, rule in JOURNEY_RULES:
        counts = Counter(feature.coverage for key, feature in features.items() if matches_journey(key, rule))
        rows.append(("journey", name, str(sum(counts.values())), str(counts["instrumented"]),
                     str(counts["unknown"]), str(counts["uninstrumented"]),
                     f"overlapping_id_match;{rule}"))
    latency_rows = tables["latency"][2]
    latency_states = Counter(row[2] for row in latency_rows)
    for state in sorted(latency_states):
        rows.append(("layer_latency", state, str(latency_states[state]), "-", "-", "-",
                     "client_latency_enum_state"))
    mapped_v5 = {row[3] for row in latency_rows if row[3].startswith("v5.")}
    unmapped_v5 = sum(1 for op in operations if f"v5.{snake(op)}" not in mapped_v5)
    rows.append(("layer_latency", "v5_unmapped_in_latency", str(unmapped_v5), "-", "-", "-",
                 f"v5_ops_total={len(operations)};mapped={len(mapped_v5)}"))
    metric_states = Counter(row[1] for row in tables["metrics"][2])
    for state in sorted(metric_states):
        rows.append(("layer_metrics", state, str(metric_states[state]), "-", "-", "-",
                     "operational_metric_state"))
    return rows


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--emit", choices=("labels", "runtime", "sources", "metrics", "latency", "summary"),
                        help="Print a source-derived table for review, not a coverage verdict")
    args = parser.parse_args()
    try:
        inventory, tables = discover()
        if not args.emit or args.emit == "summary":
            for path, header, expected in tables.values():
                inventory.errors += check_table(path, header, expected)
            summary = reconciliation_rows(inventory, tables, wire_operations())
    except (ValueError, OSError, KeyError, IndexError) as error:
        print(f"feature coverage: {error}", file=sys.stderr)
        return 1
    if inventory.errors:
        for error in inventory.errors[:40]:
            print(error, file=sys.stderr)
        print(f"feature coverage: {len(inventory.errors)} error(s)", file=sys.stderr)
        return 1
    if args.emit == "summary":
        print(SUMMARY_HEADER)
        for row in summary:
            print("\t".join(row))
        return 0
    if args.emit:
        _, header, rows = tables[args.emit]
        print(header)
        for row in rows:
            print("\t".join(row))
        return 0
    states = Counter(feature.coverage for feature in inventory.features.values())
    families = Counter(key.partition(".")[0] for key in inventory.features)
    labels = Counter(row[1] for row in tables["metrics"][2])
    print(f"{len(inventory.features)} feature IDs: {states['instrumented']} instrumented, "
          f"{states['unknown']} unknown, {states['uninstrumented']} uninstrumented")
    print(f"{len(tables['runtime'][2])} embedded runtime IDs across {len(RUNTIME_FAMILIES)} families")
    print(f"{families['v5']} v5 operations, {families['tool']} tools, {families['setting']} settings, "
          f"{len(service_bindings())} runtime registrations, {len(tabular(PROFILES, PROFILE_HEADER))} contracts")
    print(f"Operational metrics: {labels['live']} live, {labels['legacy']} historical; "
          f"{len(tables['latency'][2])} client latency labels. Source coverage only; no observations inferred.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
