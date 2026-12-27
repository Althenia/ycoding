import { createEffect, createRoot, createSignal } from "solid-js"
import { Store } from "@tanstack/solid-store"
import { render } from "solid-js/web"
import { TranscriptNavigation } from "../src/remote/ui/transcript-nav"
import { TodoPanel } from "../src/remote/ui/todo-panel"
import { accountedTask } from "../test/usage-fixture"
import { RemoteProvider } from "../src/remote/context"
import { createRemoteStore } from "../src/remote/store"
import { createRemoteHttp } from "../src/remote/http"
import { applySessionEvent, createSessionView, readMessageList, readSnapshot, type RemoteMessageView, type SessionView } from "../src/remote/projection"
import "../src/styles/tokens.css"
import "../src/styles/base.css"
import "../src/styles/remote.css"
import "../src/remote/ui/transcript-fixture.css"


document.documentElement.dataset.theme = new URLSearchParams(location.search).get("theme") === "dark" ? "dark" : "light"

const initial: readonly RemoteMessageView[] = [
  { kind: "user", id: "msg_user", text: "A long prompt ".repeat(14), state: "pending", delivery: "queue", created: 1 },
  { kind: "assistant", id: "msg_agent", agent: "god", parts: [
    { kind: "reasoning", ordinal: 0, text: "**Important** idea <img src=x onerror=alert(1)>", started: 100, completed: 2_100 },
    { kind: "reasoning", ordinal: 1, text: "More `code` and *emphasis*", started: 2_200, completed: 2_400 },
    { kind: "reasoning", ordinal: 2, text: "   " },
    { kind: "tool", callID: "call_1", name: "shell", status: "completed", input: { command: "bun test ./src" }, content: [{ kind: "text", text: "23 pass · 0 fail" }], started: 2_200, ran: 2_300, completed: 2_437 },
    { kind: "tool", callID: "call_2", name: "read", status: "failed", input: { path: "src/long-file.ts" }, content: [], error: "A very long JSON error ".repeat(3), started: 2_500, completed: 2_600 },
    { kind: "text", ordinal: 0, text: "# Final answer\n\n**Important** changes and ~~old plan~~:\n- First item with `inline code`\n- Nested:\n  - Sub item\n1. Ordered item\n2. Another item\n- [x] Verified task\n\n> A quoted detail\n\n---\n\n| Item | Result |\n| --- | --- |\n| Build | pass |\n\n```ts\nconst answer = 42\n```\n\n[Safe](https://example.com) [Unsafe](javascript:alert(1)) ![No image](https://example.com/image.png) <script>alert(1)</script>" },
  ], model: { providerID: "anthropic", id: "claude-opus-5-5", variant: "high" }, created: 2, completed: 5_000 },
  { kind: "synthetic", id: "msg_state", text: 'Authoritative current Session state (JSON):\n{"autonomy":{"mode":"normal","permissions":"auto","guardrails":"manual","answers":"manual","goal":{"text":"Ship","status":"active","iteration":0,"noProgress":0,"maxNoProgress":3}},"todos":[{}]}', source: "session-state", created: 5_100 },
]
const synthetic = new URLSearchParams(location.search).get("synthetic")
const markdown = new URLSearchParams(location.search).has("markdown")
const markdownMessages: readonly RemoteMessageView[] = [
  { kind: "user", id: "msg_markdown_user", text: `**User emphasis**\n\n\`\`\`ts\n  const line = '${"longCode".repeat(90)}'\n\n    return line\n\`\`\``, state: "consumed", created: 1 },
  { kind: "system", id: "msg_markdown_system", text: "**System emphasis**", created: 2 },
  { kind: "synthetic", id: "msg_markdown_goal", text: "**Goal emphasis**", description: "Goal steer", metadata: { autonomy: { goal: true } }, created: 3 },
  { kind: "synthetic", id: "msg_markdown_member", text: "Project member update", description: "Project notification", metadata: { source: "project_notification", event: "review", memberSessionID: "ses_child", title: "Reviewer", excerpt: "**Member emphasis**" }, created: 4 },
  { kind: "synthetic", id: "msg_markdown_excerpt", text: "Subagent update", description: "Subagent notification", metadata: { source: "subagent_notification", type: "completed", childID: "ses_child", excerpt: "**Child emphasis**" }, created: 5 },
  { kind: "assistant", id: "msg_markdown_tool", agent: "build", parts: [{ kind: "tool", callID: "call_markdown", name: "subagent", status: "completed", content: [{ kind: "text", text: "**Tool emphasis**" }] }], created: 6, completed: 7 },
]
const toolOutput = new URLSearchParams(location.search).get("tool-output")
const navigation = new URLSearchParams(location.search).has("navigation")
const runningStep = new URLSearchParams(location.search).has("running")
const notification = new URLSearchParams(location.search).has("notification")
const visibility = new URLSearchParams(location.search).has("visibility")
const historyMode = new URLSearchParams(location.search).has("history")
const imagesMode = new URLSearchParams(location.search).has("images")
const longMode = new URLSearchParams(location.search).has("long")
const oversizedMode = new URLSearchParams(location.search).has("oversized")
const pendingOversized = new URLSearchParams(location.search).get("oversized") === "pending"
const compactionMode = new URLSearchParams(location.search).get("compaction")
const fileChangesMode = new URLSearchParams(location.search).get("file-changes")
const costsMode = new URLSearchParams(location.search).has("costs")
const dotSteerMode = new URLSearchParams(location.search).has("dot-steer")
const dotSteerMessages: readonly RemoteMessageView[] = [
  { kind: "user", id: "msg_human", text: "Check the claim decisions and readiness log.", state: "consumed", created: 1 },
  { kind: "assistant", id: "msg_reply_before", agent: "god", model: { providerID: "anthropic", id: "claude-opus-5-5", variant: "high" }, parts: [{ kind: "text", ordinal: 0, text: "This session can't write files, so today's work log isn't updated." }], created: 2, completed: 3_000 },
  { kind: "synthetic", id: "msg_subagent_notice", text: "Subagent updated", description: "Subagent updated", metadata: { source: "subagent_notification", type: "updated", childID: "ses_task_c6de7f60e010244c053d4832" }, created: 3_500 },
  { kind: "synthetic", id: "msg_dot_steer_argo", description: "Install and verify the pinned official Argo CD MCP in Work project config", text: "<system-update>{\"autonomy\":{\"mode\":\"normal\"}}</system-update>\nInstall and verify the pinned official Argo CD MCP in Work project config by checking the project settings and docs first.", created: 4_000 },
  { kind: "synthetic", id: "msg_dot_steer_empty", description: "Hidden empty steer title", text: "<system-update>{}</system-update>", created: 4_100 },
  { kind: "synthetic", id: "msg_goal_steer", description: "Goal · steer", text: "Continue remaining work", metadata: { autonomy: { goal: true } }, created: 4_200 },
  { kind: "synthetic", id: "msg_dot_peer", description: "Peer message", text: "Room peer message", metadata: { dots: { origin: "dots-peer", profile: "synthetic", dotID: "dot-1", threadID: "thread-1", itemID: "item-1" } }, created: 4_300 },
  { kind: "synthetic", id: "msg_side_snapshot", description: "Parent session history snapshot", text: "Recent parent session history:\nUser: Earlier context", created: 4_400 },
  { kind: "assistant", id: "msg_reply_after", agent: "god", model: { providerID: "anthropic", id: "claude-opus-5-5", variant: "high" }, parts: [{ kind: "reasoning", ordinal: 0, text: "Inspecting project config", started: 4_500, completed: 8_500 }, { kind: "tool", callID: "call_project", name: "project", status: "completed", content: [{ kind: "text", text: "Checked" }], started: 8_500, completed: 8_520 }, { kind: "text", ordinal: 1, text: "Verified the pinned Argo CD MCP configuration." }], created: 4_500, completed: 10_500 },
]
const costUnit = (inputID: string, partial: boolean) => {
  const task = accountedTask("ses_a", 0.25, 20)
  const cost = partial ? { known: 0.25, pricedRequests: 1, unpricedRequests: 1, provenance: "recorded" as const } : task.total.cost
  return { anchor: { sessionID: "ses_a", inputID }, status: partial ? "so-far" as const : "settled" as const, attribution: partial ? "partial" as const : "complete" as const, history: "retained" as const,
    total: { ...task.total, cost }, main: task.main, children: partial ? { ...task.total, cost: { pricedRequests: 0, unpricedRequests: 1 } } : task.children, helpers: partial ? [{ ...task.total, source: "decision" as const, cost: { pricedRequests: 0, unpricedRequests: 1 } }] : [] }
}
const costMessages: readonly RemoteMessageView[] = [
  { kind: "user", id: "msg_cost_known", text: "Known cost", state: "consumed", created: 1 },
  { kind: "user", id: "msg_cost_partial", text: "Partial cost", state: "consumed", created: 2 },
  { kind: "user", id: "msg_cost_unreported", text: "Unreported cost", state: "promoted", created: 3 },
  { kind: "user", id: "msg_cost_pending", text: "Queued prompt", state: "pending", delivery: "queue", created: 4 },
]
const initialFileChangeStatus = new URLSearchParams(location.search).get("status")
const [fileChangeStatus, setFileChangeStatus] = createSignal<SessionView["status"]>(
  initialFileChangeStatus === "running" || initialFileChangeStatus === "interrupted" ? initialFileChangeStatus : "idle",
)
const fileChanges = [
  { path: "apps/web/src/remote/ui/conversation.tsx", patch: fileChangesMode === "unavailable" ? "Binary files a/a.png and b/a.png differ" : "@@ -1,2 +1,3 @@\n-old value\n+new value\n+extra line\n tail", additions: 30, deletions: 5 },
  { path: "apps/web/src/remote/ui/long.ts", patch: `@@ -0,0 +1 @@\n+${"long line ".repeat(100)}`, additions: 1, deletions: 0 },
  { path: "packages/core/src/session.ts", patch: "@@ -1 +1 @@\n-return false\n+return true", additions: 1, deletions: 1 },
  { path: "README.md", patch: "@@ -1 +1 @@\n-before\n+after", additions: 1, deletions: 1 },
]
const capturedFiles = fileChanges.map((file, index) => {
  const unavailable = fileChangesMode === "unavailable" && index === 0
  const additions = unavailable ? 0 : index === 0 ? 2 : 1
  const deletions = unavailable ? 0 : index === 1 ? 0 : 1
  return { placementMessageID: "msg_latest", path: file.path, additions, deletions, status: "modified" as const, files: [{ path: file.path, diff: unavailable ? "" : file.patch, additions, deletions, status: "modified" as const, ...(unavailable ? { unavailable: true } : {}) }] }
})
const capturedChanges = fileChangesMode === "no-edits" ? []
  : fileChangesMode === "segments" ? [{ ...capturedFiles[2]!, placementMessageID: "msg_first_reply" }, ...capturedFiles.slice(0, 2)]
  : fileChangesMode === "child-only" ? capturedFiles.slice(0, 1)
  : fileChangesMode === "repeated" ? [{ ...capturedFiles[0]!, additions: 3, deletions: 2,
      files: [...capturedFiles[0]!.files, { path: capturedFiles[0]!.path, diff: "@@ -2 +2 @@\n-before second\n+after second", additions: 1, deletions: 1, status: "modified" as const }] }]
  : capturedFiles
const fileChangeMessages: readonly RemoteMessageView[] = fileChangesMode === "segments"
  ? [
      { kind: "user", id: "msg_first_request", state: "consumed", text: "Make the first edit", created: 1 },
      { kind: "assistant", id: "msg_first_reply", parts: [{ kind: "text", ordinal: 0, text: "The first edit is done." }], created: 2, completed: 3 },
      { kind: "user", id: "msg_file_request", state: "consumed", text: "Make the second edit", created: 4 },
      { kind: "assistant", id: "msg_latest", parts: [{ kind: "text", ordinal: 0, text: "The second edit is done." }], created: 5, completed: 6 },
    ]
  : [
      { kind: "user", id: "msg_file_request", state: "consumed", text: "Edit the files", created: 1 },
      { kind: "assistant", id: "msg_tool_steps", parts: [
        { kind: "tool", callID: "call_edit", name: "edit", status: "completed", input: { path: "src/a.ts" }, content: [], started: 2, completed: 3 },
        { kind: "tool", callID: "call_patch", name: "patch", status: "completed", input: { path: "src/b.ts" }, content: [], started: 4, completed: 5 },
      ], created: 2, completed: 5 },
      { kind: "assistant", id: "msg_earlier", parts: [{ kind: "text", ordinal: 0, text: "Starting the edits." }], created: 2, completed: 3 },
      { kind: "assistant", id: "msg_latest", parts: [{ kind: "text", ordinal: 0, text: "The files are updated." }], created: 4, completed: 5 },
    ]
const raw = "first line\n" + "x".repeat(20_000) + "\n... output truncated; full content saved to /private/fixture/tool-output.txt ..."
const outputMessages: readonly RemoteMessageView[] = [{ kind: "assistant", id: "msg_tool", created: 1, parts: [
  { kind: "tool", callID: "call_store", name: "read", status: "completed", content: [{ kind: "text", text: raw.replace(/\.\.\. output truncated; full content saved to [^\r\n]*/g, "[full output retained on the device]"), sourceTruncated: true }], structured: { truncated: true } },
  { kind: "tool", callID: "call_shell", name: "shell", status: "completed", content: [{ kind: "text", text: "shell result\n[full output retained on the device]", sourceTruncated: true }] },
] }]
const longShellOutput = `result-${"y".repeat(512)}-end`
const shellLayoutMessages: readonly RemoteMessageView[] = [{ kind: "assistant", id: "msg_shell_layout", created: 1, completed: 4, parts: [
  { kind: "tool", callID: "call_ordinary_shell", name: "shell", status: "completed", input: { command: "echo ready" }, content: [{ kind: "text", text: "ready\nfinished" }], ran: 2, completed: 3 },
  { kind: "tool", callID: "call_long_shell", name: "shell", status: "completed", input: { command: `sample-${"x".repeat(512)}-end` }, content: [{ kind: "text", text: longShellOutput }],
    structured: { shellID: "sh_fixture", status: "exited" }, shellOutput: { status: "exited", text: longShellOutput, cursor: longShellOutput.length, size: longShellOutput.length, truncated: false }, ran: 3, completed: 4 },
] }]
const navigationMessages: readonly RemoteMessageView[] = Array.from({ length: 12 }, (_, index): readonly RemoteMessageView[] => [
  { kind: "user", id: `prompt_${index}`, text: `Prompt ${index + 1}: ${"inspect the current work ".repeat(4)}`, state: "consumed", created: index * 2 },
  { kind: "assistant", id: `answer_${index}`, agent: "god", parts: [{ kind: "text", ordinal: 0, text: `Response ${index + 1}\n\n${"A detailed paragraph of work. ".repeat(12)}` }], created: index * 2 + 1, ...(index === 11 ? {} : { completed: index * 2 + 2 }) },
]).flat()
const runningMessages: readonly RemoteMessageView[] = [{ kind: "assistant", id: "running_step", agent: "god", created: 1, parts: [{ kind: "tool", callID: "running_tool", name: "shell", status: "running", input: { command: "bun test" }, content: [], started: 2 }] }]
const notificationMetadata = { source: "subagent_notification", childID: "ses_child", type: "completed", revision: 3, excerpt: "Tests pass and the repair is verified." }
const notificationMessages: readonly RemoteMessageView[] = [
  { kind: "user", id: "msg_ordinary", text: "Check the repair", state: "consumed", created: 1 },
  { kind: "synthetic", id: "msg_notification", text: `Subagent notification:\n${JSON.stringify(notificationMetadata)}`, description: "Subagent notification", metadata: notificationMetadata, created: 2 },
]
const projectVisibilityMessages = ["started", "completed", "progress", "progress", "failed"].map((event, index) => {
  const metadata = { source: "project_notification", groupID: "cgrp_sample", memberSessionID: "ses_member", title: "Fixture worker", event, memberSequence: [2, 3, 4, 8, 9][index], ...(index === 3 ? { held: { count: 2 } } : {}) }
  return { kind: "synthetic" as const, id: `msg_project_${index}`, text: `Project notification:\n${JSON.stringify(metadata)}`, description: "Project notification", metadata, created: index + 6 }
})
const visibilityMessages: readonly RemoteMessageView[] = [
  notificationMessages[0]!,
  { kind: "system", id: "msg_internal_state", text: 'Authoritative current Session state (JSON):\n{"autonomy":{"mode":"normal","permissions":"manual","guardrails":"manual","answers":"manual"},"todos":[]}', source: "session-state", created: 2 },
  { kind: "synthetic", id: "msg_internal_team", text: 'Internal orchestration context (JSON). Use it to coordinate work. Do not surface subagent status unless the user explicitly asks; report a failure only when it blocks the requested outcome:\n{"children":[{"state":"running"}]}', description: "TeamView update", source: "team-view", created: 3 },
  { kind: "synthetic", id: "msg_empty_synthetic", text: "Internal", description: " ", created: 4 },
  notificationMessages[1]!,
  ...projectVisibilityMessages,
  { kind: "user", id: "msg_follow_up", text: "Review the result", state: "consumed", created: 11 },
]
const plot = document.createElement("canvas")
plot.width = 320
plot.height = 180
const plotContext = plot.getContext("2d")
if (!plotContext) throw new Error("Image fixture requires a canvas")
plotContext.fillStyle = "#122b25"
plotContext.fillRect(0, 0, 320, 180)
plotContext.fillStyle = "#43c292"
plotContext.fillRect(30, 90, 50, 60)
plotContext.fillRect(105, 60, 50, 90)
plotContext.fillRect(180, 25, 50, 125)
const tall = document.createElement("canvas")
tall.width = 390
tall.height = 1800
const tallContext = tall.getContext("2d")
if (!tallContext) throw new Error("Image fixture requires a canvas")
tallContext.fillStyle = "#122b25"
tallContext.fillRect(0, 0, 390, 1800)
tallContext.fillStyle = "#43c292"
for (let row = 0; row < 12; row++) tallContext.fillRect(30, 60 + row * 150, 330, 60)
const imageMessages: readonly RemoteMessageView[] = [
  { kind: "user", id: "msg_image", text: "Review these files", state: "consumed", created: 1, attachments: [
    { name: "screen.png", mime: "image/png", bytes: 4_096, digest: "a".repeat(64) },
    { name: "report.pdf", mime: "application/pdf", bytes: 1_024, digest: "b".repeat(64) },
    { name: "broken.png", mime: "image/png", bytes: 2_048, digest: "c".repeat(64) },
  ] },
  { kind: "user", id: "msg_image_only", text: "", state: "consumed", created: 1, attachments: [
    { name: "screen.png", mime: "image/png", bytes: 4_096, digest: "a".repeat(64) },
  ] },
  { kind: "assistant", id: "msg_tool_image", created: 2, parts: [{ kind: "tool", callID: "call_image", name: "read", status: "completed", content: [
    { kind: "image", uri: plot.toDataURL("image/png"), mime: "image/png", name: "plot.png" },
    { kind: "image", uri: tall.toDataURL("image/png"), mime: "image/png", name: "tall.png" },
  ] }] },
]
const compressionMetrics = { excludedMessages: 11, excludedParts: 1, inputTokens: 1_000, retainedTokens: 400 }
const compactionMessages: readonly RemoteMessageView[] = [
  { kind: "user", id: "msg_before", text: "Before compression", state: "consumed", created: 1 },
  { kind: "compaction", id: "cmp_live", jobID: "cmp_live", status: "running", created: 3 },
  { kind: "user", id: "msg_after", text: "Neighbouring row remains in place", state: "consumed", created: 4 },
]
const longMessages = (prefix: string, count: number): readonly RemoteMessageView[] => Array.from({ length: count }, (_, index): readonly RemoteMessageView[] => [
  { kind: "user", id: `${prefix}_user_${index}`, text: `Prompt ${index}: ${"inspect the current work ".repeat(1 + index % 4)}`, state: "consumed", created: index * 2 },
  { kind: "assistant", id: `${prefix}_answer_${index}`, agent: "god", parts: [{ kind: "text", ordinal: 0, text: `Response ${index}\n\n${Array.from({ length: 1 + index % 5 }, () => "A detailed paragraph of work. ".repeat(6)).join("\n\n")}` }], created: index * 2 + 1, completed: index * 2 + 2 },
]).flat()
let imageFetches = 0
const imageBytes = Uint8Array.from(atob(plot.toDataURL("image/png").split(",")[1]!), (char) => char.charCodeAt(0))
let streamedImageText = ""
const imageSnapshot = () => readSnapshot({ sourceEpoch: "epoch_1", session: { id: "ses_a" }, watermark: { type: "log.synced", aggregateID: "ses_a", seq: 12 }, messages: [
  { id: "msg_image", type: "user", text: "Review these files", time: { created: 1, consumed: 2 }, files: [
    { name: "screen.png", mime: "image/png", content: { type: "managed", bytes: 4_096, digest: "a".repeat(64) } },
    { name: "report.pdf", mime: "application/pdf", content: { type: "managed", bytes: 1_024, digest: "b".repeat(64) } },
    { name: "broken.png", mime: "image/png", content: { type: "managed", bytes: 2_048, digest: "c".repeat(64) } },
  ] },
  { id: "msg_image_only", type: "user", text: "", time: { created: 1, consumed: 2 }, files: [
    { name: "screen.png", mime: "image/png", content: { type: "managed", bytes: 4_096, digest: "a".repeat(64) } },
  ] },
  { id: "msg_tool_image", type: "assistant", time: { created: 2 }, content: [
    { type: "tool", id: "call_image", name: "read", state: { status: "completed", content: [{ type: "file", uri: plot.toDataURL("image/png"), mime: "image/png", name: "plot.png" }, { type: "file", uri: tall.toDataURL("image/png"), mime: "image/png", name: "tall.png" }] } },
    ...(streamedImageText ? [{ type: "text", text: streamedImageText }] : []),
  ] },
] })?.messages ?? imageMessages
const toolNavigation: readonly RemoteMessageView[] = [
  { kind: "lifecycle", id: "step", created: 1, entry: { id: "step", created: 1, kind: "step", step: 1, decision: "recover", basis: "silent", recovery: true, recalled: false } },
  { kind: "recall", id: "receipt", created: 2, entry: { id: "receipt", key: "receipt", created: 2, trigger: "prompt", outcome: "injected", elapsedMs: 12, injectedTokens: 10, methods: ["exact"], items: [{ kind: "memory", id: "notes", stage: "injected", method: "exact", reason: "matched", source: { id: "notes", revision: "1" } }] } },
  ...initial.filter(message => message.kind === "assistant"),
  ...new URLSearchParams(location.search).has("olderTools") ? longMessages("later", 50) : [],
]
const checkpoint = new URLSearchParams(location.search).has("checkpoint") ? readSnapshot({ session: {}, before: "covered", messages: [
  { id: "msg_covered_old", type: "user", text: "covered old", time: { created: 1 } },
  { id: "msg_old_compaction", type: "compaction", jobID: "cmp_old", status: "completed", boundary: { messageID: "msg_covered_old", seq: 1 }, metrics: compressionMetrics, time: { created: 2 } },
  { id: "msg_covered_new", type: "user", text: "covered new", time: { created: 3 } },
  { id: "msg_checkpoint", type: "compaction", jobID: "cmp_latest", status: "completed", boundary: { messageID: "msg_covered_new", seq: 3 }, metrics: compressionMetrics, time: { created: 4 } },
  ...Array.from({ length: 20 }, (_, i) => ({ id: `msg_after_${i}`, type: "user", text: `Retained message ${i}`, time: { created: i + 5 } })),
] }) : undefined
const checkpointView: SessionView | undefined = checkpoint && {
  ...createSessionView("ses_a"), messages: checkpoint.messages,
  compactionHistory: { data: [
    { jobID: "cmp_old", trigger: "auto", status: "completed", created: 2, metrics: compressionMetrics },
    { jobID: "cmp_latest", trigger: "manual", status: "completed", created: 4, metrics: compressionMetrics },
  ], truncated: false, completedBefore: 0, completedCount: 2, totalSavedTokens: 1_200 },
}
const [messages, setMessages] = createSignal(checkpoint ? checkpoint.messages : new URLSearchParams(location.search).has("sessionTools") ? toolNavigation : markdown ? markdownMessages : dotSteerMode ? dotSteerMessages : longMode ? longMessages("long", 150) : synthetic ? syntheticMessages(synthetic === "compacted") : fileChangesMode ? fileChangeMessages : costsMode ? costMessages : toolOutput === "long-lines" ? shellLayoutMessages : toolOutput !== null ? outputMessages : historyMode ? navigationMessages.slice(12) : imagesMode ? imageMessages : oversizedMode ? [{ kind: "oversized", id: "msg_big", projected: !pendingOversized, state: pendingOversized ? "pending" : "loading" }] as const : navigation ? navigationMessages : runningStep ? runningMessages : visibility ? visibilityMessages : notification ? notificationMessages : compactionMode ? compactionMessages : initial)
const [history, setHistory] = createSignal<{ readonly status: "idle" | "loading"; readonly before?: string }>(checkpoint ? { status: "idle", before: checkpoint.before } : historyMode || longMode ? { status: "idle", before: "older" } : { status: "idle" })

function syntheticMessages(compacted: boolean): readonly RemoteMessageView[] {
  const raw = Array.from({ length: 1_200 }, (_, index) => ({ id: `msg_${index}`, type: "assistant", agent: "god", content: [{ type: "reasoning", text: "**Check context** with `code` and *verify the next step*." }, { type: "text", text: `Answer ${index}` }], time: { created: index } }))
  if (!compacted) return readMessageList({ data: raw })
  const messages = [...raw.slice(0, 1_080), { id: "msg_compact", type: "compaction", jobID: "cmp_1", trigger: "manual", status: "completed", revision: 1, boundary: { messageID: "msg_1079", seq: 1_080 }, metrics: { excludedMessages: 1_080, excludedParts: 0, inputTokens: 1_000, retainedTokens: 400 }, time: { created: 1_080 } }, ...raw.slice(1_080)]
  return readSnapshot({ session: {}, messages })?.messages ?? []
}
const root = document.getElementById("app")
if (!root) throw new Error("Missing transcript root")
const store = createRemoteStore({
  http: createRemoteHttp({ fetch: Object.assign(async () => imagesMode
    ? Response.json({ user: { id: "user_fixture" }, session: { expiresAt: Date.now() + 60_000 }, devices: [{ id: "dev_1", name: "Fixture", createdAt: 1, status: "active", online: true }] })
    : new Response(null, { status: 401 }), { preconnect: () => {} }) }),
  createTransport: (_id, handlers) => {
    if (!imagesMode) throw new Error("Fixture transport must not connect")
    return {
      connect: () => handlers.onStatus?.({ kind: "open" }), close: () => {}, setPriority: () => {}, status: () => ({ kind: "open" }), hasMatchingContract: () => true,
      request: async (operation, input) => {
        const digest = input?.input?.digest
        if (operation !== "session.attachment.read" || typeof digest !== "string" || digest === "c".repeat(64))
          return { status: "failed", error: { code: "not_found", message: "Attachment not found" } }
        if (digest === "a".repeat(64)) {
          imageFetches++
          await new Promise((resolve) => setTimeout(resolve, 35))
        }
        return { status: "ok", value: { data: imageBytes, mime: "image/png", release: () => {} } }
      },
    }
  },
})
if (imagesMode) store.connect("dev_1")
const fixtureState = { ...store.state(), activeSessionID: "ses_a", activeDeviceID: "dev_1", live: { sessionID: "ses_a", status: "live", verified: true } as const }
const fixtureSnapshot = () => ({ ...fixtureState, history: history(), view: checkpointView ?? (costsMode ? { ...createSessionView("ses_a"), messages: messages(), promptCosts: [costUnit("msg_cost_known", false), costUnit("msg_cost_partial", true)], promptCostState: "ready" as const } : fileChangesMode ? { ...createSessionView("ses_a"), status: fileChangeStatus(), messages: messages(), capturedChanges } : fileChangeStatus() === "running" ? { ...createSessionView("ses_a"), status: fileChangeStatus(), messages: messages() } : fixtureState.view) })
Object.defineProperty(store, "container", { value: new Store(fixtureSnapshot()) })
createRoot(() => createEffect(() => store.container.setState(() => fixtureSnapshot())))
const checkpointReads = { olderRequests: 0 }
if (checkpoint) Object.defineProperty(window, "olderRequests", { get: () => checkpointReads.olderRequests })
Object.defineProperty(store, "loadOlderMessages", { value: async () => {
  if (checkpoint) {
    checkpointReads.olderRequests++
    return
  }
  if (!history().before) return
  if (longMode) {
    setHistory({ status: "loading", before: "older" })
    await new Promise((resolve) => setTimeout(resolve, 150))
    setMessages((current) => [...longMessages("older", 50), ...current])
    setHistory({ status: "idle" })
    return
  }
  setMessages((current) => [...navigationMessages.slice(0, 12), ...current])
  setHistory({ status: "idle" })
} })
Object.defineProperty(store, "loadOversizedMessage", { value: async () => setMessages([{ kind: "user", id: "msg_big", text: "Recovered full content", state: "consumed", created: 2 }]) })
if (fileChangesMode) Object.assign(window, { setFileChangeStatus: (status: SessionView["status"]) => {
  setFileChangeStatus(status)
} })
if (compactionMode) Object.assign(window, { compactionUpdate: () => {
  setMessages((current) => current.map((message) => message.kind === "compaction" ? { ...message, id: "msg_compact", status: "completed", trigger: "manual", metrics: compressionMetrics } : message))
} })
if (compactionMode) Object.assign(window, { compactionFail: () => {
  setMessages((current) => current.map((message) => message.kind === "compaction" ? { ...message, status: "failed", failureCode: "cancelled" } : message))
} })
if (longMode) Object.assign(window, {
  longDelta: (text: string) => setMessages((current) => current.map((item, index) => item.kind === "assistant" && index === current.length - 1 ? { ...item, parts: item.parts.map((part) => part.kind === "text" ? { ...part, text: `${part.text}${text}` } : part) } : item)),
})
if (imagesMode) Object.assign(window, {
  imageFetchCount: () => imageFetches,
  imageUpdate: (kind: "stream" | "live" | "reconcile" | "prepend" | "reconnect" | "corrupt-tool" | "repair-tool" | "evict") => {
    if (kind === "evict") return (async () => {
      for (let index = 0; index < 33; index++) await store.loadImageSource({ deviceID: "dev_1", sessionID: "ses_a", digest: index.toString(16).padStart(64, "0"), mime: "image/png" })
      await store.loadImageSource({ deviceID: "dev_1", sessionID: "ses_a", digest: "a".repeat(64), mime: "image/png" })
    })()
    if (kind === "stream") {
      streamedImageText += "more "
      setMessages((current) => applySessionEvent({ ...createSessionView("ses_a"), messages: current }, { type: "session.text.delta", data: { sessionID: "ses_a", assistantMessageID: "msg_tool_image", ordinal: 1, delta: "more " } }, 10).messages)
    }
    if (kind === "live") setMessages((current) => applySessionEvent({ ...createSessionView("ses_a"), messages: current }, { type: "session.input.consumed", data: { sessionID: "ses_a", inputIDs: ["msg_image"] } }, 11).messages)
    if (kind === "reconcile" || kind === "reconnect") setMessages(imageSnapshot())
    if (kind === "prepend") setMessages((current) => [{ kind: "user", id: "msg_older", text: "An older prompt", state: "consumed", created: 0 }, ...current])
    if (kind === "corrupt-tool" || kind === "repair-tool") setMessages((current) => current.map((message) => message.kind === "assistant" && message.id === "msg_tool_image"
      ? { ...message, parts: message.parts.map((part) => part.kind === "tool"
        ? { ...part, content: part.content.map((block) => block.kind === "image" ? { ...block, uri: kind === "corrupt-tool" ? "data:image/png;base64,AAEC" : plot.toDataURL("image/png") } : block) }
        : part) }
      : message))
  },
})
render(() => <RemoteProvider createStore={() => store}><main class="transcript-fixture workspace__main"><div class="workspace__scroll"><div class="transcript-fixture__controls"><button id="admit" onClick={() => setMessages((current) => current.map((message) => message.kind === "user" ? { ...message, state: "promoted" } : message))}>Admit</button><button id="consume" onClick={() => setMessages((current) => applySessionEvent({ ...createSessionView("ses_a"), messages: current }, { type: "session.input.consumed", data: { sessionID: "ses_a", inputIDs: ["msg_user"] } }, 3).messages)}>Consume</button><button id="stream" onClick={() => setMessages((current) => applySessionEvent({ ...createSessionView("ses_a"), messages: current }, { type: "session.reasoning.delta", data: { sessionID: "ses_a", assistantMessageID: "msg_agent", ordinal: 2, delta: "Streamed detail" } }, 4).messages)}>Stream</button><button id="append" onClick={() => setMessages((current) => current.map((item) => item.kind === "assistant" && item.id === "answer_11" ? { ...item, parts: item.parts.map((part) => part.kind === "text" ? { ...part, text: `${part.text}\n${"Streaming detail expands this answer. ".repeat(12)}` } : part) } : item))}>Append</button><button id="prune" onClick={() => setMessages((current) => current.slice(-12))}>Prune</button>{oversizedMode && <button id="fail-oversized" onClick={() => setMessages([{ kind: "oversized", id: "msg_big", projected: true, state: "error" }])}>Fail content</button>}</div><TranscriptNavigation messages={messages} /></div><div class="conversation-jump-slot" /><TodoPanel todos={[{ content: "Review the transcript", status: "in_progress", priority: "medium" }]} /><div class="composer transcript-fixture__composer">Composer preview</div></main></RemoteProvider>, root)
