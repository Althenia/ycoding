import type { RemoteDeviceInfo } from "@ycoding-ai/remote"

type RemoteScenarioName = "connected-evidence" | "reading-room" | "atelier-board" | "atelier-board-long" | "atelier-showcase" | "atelier-three-gates" | "conversation-workspace" | "conversation-landing" | "session-list" | "workspace-directory" | "session-list-waiting" | "conversation-tool-terminal-output" | "permission-guardrail-form-requests" | "empty-backend" | "selected-machine-offline" | "signed-out" | "devices-enrollment" | "autonomy-goal-notification-settings" | "usage-quotas" | "coordination-projects"
type RemoteScenarioViewport = 1440 | 768 | 390
type RemoteScenarioView = "chat" | "sessions" | "projects" | "workspaces" | "usage" | "settings"

export type WireSession = {
  readonly id: string
  readonly parentID?: string
  readonly title: string
  readonly projectID?: string
  readonly location?: { readonly directory: string }
  readonly agent?: string
  readonly model?: { readonly providerID: string; readonly id: string }
  readonly time: { readonly created: number; readonly updated: number; readonly active?: number; readonly archived?: number; readonly pinned?: number }
  readonly running?: boolean
}

type WireMessage = Readonly<Record<string, unknown>>
export type WireTask = { readonly sessionID: string; readonly parentID: string; readonly description: string; readonly agent: string; readonly state: string; readonly question?: { readonly id: string; readonly text: string } }
export type WireCapturedChange = { readonly placementMessageID: string; readonly path: string; readonly additions: number; readonly deletions: number; readonly status: string; readonly files: readonly { readonly path: string; readonly diff: string; readonly additions: number; readonly deletions: number; readonly status: string }[] }
type WirePermission = Readonly<Record<string, unknown>> & { readonly id: string }
type WireGuardrail = Readonly<Record<string, unknown>> & { readonly id: string }
type WireForm = {
  readonly id: string
  readonly sessionID: string
  readonly title: string
  readonly metadata?: Readonly<Record<string, unknown>>
  readonly fields: readonly (Readonly<Record<string, unknown>> & { readonly type: string })[]
}

export type RemoteScenario = {
  readonly id: string
  readonly name: RemoteScenarioName
  readonly viewport: RemoteScenarioViewport
  readonly view: RemoteScenarioView
  readonly noSelection?: boolean
  readonly theme: "dark" | "light"
  readonly account: "ok" | "signedout"
  readonly accountID: string
  readonly connection: "open" | "offline"
  readonly emptyBackend: boolean
  readonly devices: readonly RemoteDeviceInfo[]
  readonly sessions: readonly WireSession[]
  readonly attention?: readonly string[]
  readonly messages: readonly WireMessage[]
  readonly permissions: readonly WirePermission[]
  readonly guardrails: readonly WireGuardrail[]
  readonly forms: readonly WireForm[]
  readonly tasks?: readonly WireTask[]
  readonly capturedChanges?: readonly WireCapturedChange[]
  readonly autonomy: Readonly<Record<string, unknown>>
  readonly openControl?: "device" | "enrollment"
  readonly hash?: string
  readonly subpages?: readonly { readonly hash: string; readonly expectedText: readonly string[] }[]
  readonly expectedText: readonly string[]
}

const sessionID = "ses_fixture"
const model = { providerID: "openai", id: "gpt-6" } as const
const now = Date.now()
const time = (secondsAgo: number, archived = false) => ({
  created: now - 3_600_000,
  updated: now - secondsAgo * 1_000,
  active: now - secondsAgo * 1_000,
  ...(archived ? { archived: now - secondsAgo * 1_000 } : {}),
})

const studio = (online = true): RemoteDeviceInfo => ({
  id: "dev_studio",
  name: "Studio Mac",
  createdAt: 1,
  lastSeenAt: now - 20_000,
  status: "active",
  online,
})

const devLinux: RemoteDeviceInfo = {
  id: "dev_linux",
  name: "Dev Linux",
  createdAt: 2,
  lastSeenAt: now - 40_000,
  status: "active",
  online: true,
}

const workstation: RemoteDeviceInfo = {
  id: "dev_workstation",
  name: "Workstation-Box",
  createdAt: 2,
  lastSeenAt: now - 3 * 86_400_000,
  status: "active",
  online: false,
}

const legacy: RemoteDeviceInfo = {
  id: "dev_legacy",
  name: "Legacy-MacBook",
  createdAt: 3,
  lastSeenAt: now - 14 * 86_400_000,
  status: "revoked",
  online: false,
  revokedAt: now - 14 * 86_400_000,
}

const baseSession = (patch: Partial<WireSession> = {}): WireSession => ({
  id: sessionID,
  title: "Token expiry refactor",
  projectID: "project-auth",
  location: { directory: "/workspace/ycoding-engine/auth" },
  agent: "YCoding Agent",
  model,
  time: time(24),
  running: false,
  ...patch,
})

const messageTime = (minutesAgo: number) => ({ created: now - minutesAgo * 60_000, completed: now - minutesAgo * 60_000 + 1_000 })
const user = (id: string, text: string, minutesAgo: number): WireMessage => ({
  id,
  type: "user",
  text,
  time: { created: now - minutesAgo * 60_000, consumed: now - minutesAgo * 60_000 + 500 },
})
const assistant = (id: string, content: readonly Readonly<Record<string, unknown>>[], minutesAgo: number): WireMessage => ({
  id,
  type: "assistant",
  agent: "YCoding Agent",
  model,
  content,
  time: messageTime(minutesAgo),
})
const text = (value: string) => ({ type: "text", text: value })
const tool = (id: string, name: string, input: Readonly<Record<string, unknown>>, output: string, minutesAgo: number) => ({
  type: "tool",
  id,
  name,
  executed: true,
  state: {
    status: "completed",
    input,
    content: [{ type: "text", text: output }],
    structured: {},
  },
  time: { created: now - minutesAgo * 60_000, ran: now - minutesAgo * 60_000 + 200, completed: now - minutesAgo * 60_000 + 800 },
})

const permission = (id: string, action: string, resources: readonly string[] = []): WirePermission => ({
  id,
  sessionID,
  action,
  resources,
  metadata: {},
})

const guardrail = (id: string, action: string, reason: string, ruleID: string, resources: readonly string[]): WireGuardrail => ({
  id,
  sessionID,
  rootSessionID: sessionID,
  action,
  resources,
  ruleIDs: [ruleID],
  reason,
})

const form = (
  id: string,
  title: string,
  fields: WireForm["fields"],
  kind: "question" | "form" = "question",
): WireForm => ({ id, sessionID, title, metadata: { kind }, fields })

const conversationWorkspaceSessions = [
  baseSession(),
  baseSession({ id: "ses_indexer", title: "Query batch indexer", projectID: "project-indexer", location: { directory: "/workspace/ycoding-engine/indexer" }, running: true, time: time(120) }),
  baseSession({ id: "ses_mesh", title: "Mesh peer sync daemon", projectID: "project-mesh", location: { directory: "/workspace/ycoding-engine/mesh" }, time: time(600) }),
]

const sessionListSessions = [
  baseSession({ title: "Async Auth Token Revocation Migration", location: { directory: "/workspace/auth-gate" }, running: true, time: time(24) }),
  baseSession({ id: "ses_telemetry", title: "Telemetry Event Buffer Flush Daemon", location: { directory: "/workspace/telemetry-daemon" }, running: true, time: time(120) }),
  baseSession({ id: "ses_redis", title: "Redis Cache Cluster Rebalancing Spec", location: { directory: "/workspace/cache-redis" }, time: time(1_080) }),
  baseSession({ id: "ses_postgres", title: "Postgres Partition Pruning Worker", location: { directory: "/workspace/db-pruner" }, time: time(3_600) }),
]

function conversationWorkspaceMessages(viewport: RemoteScenarioViewport): readonly WireMessage[] {
  if (viewport === 1440) return [
    assistant("msg_assistant", [text("I've examined the token expiry check in auth_guard.go. Would you like me to update the lock retention duration and dispatch tests on Studio Mac?")], 19),
    user("msg_user", "Proceed with non-blocking lock retention and verify auth expiration tests.", 18),
  ]
  if (viewport === 768) return [
    assistant("msg_assistant", [text("Connected to Studio Mac. Updated lock retention parameters are ready for execution.")], 19),
    user("msg_user", "Run test suite against auth services.", 18),
  ]
  return [
    assistant("msg_assistant", [text("Session bound to Studio Mac in auth. Ready for prompt execution.")], 19),
    user("msg_user", "Verify non-blocking lock on expiration.", 18),
  ]
}

function conversationToolTerminalOutputMessages(viewport: RemoteScenarioViewport): readonly WireMessage[] {
  if (viewport === 1440) return [
    user("msg_user", "Please check the session bus synchronization logic during agent cancellation and review the diff patch.", 18),
    assistant("msg_assistant", [
      tool("call_ast", "Tool Output AST Symbol Analysis", { path: "session_bus.rs" }, "// Evaluated session bus dispatch\npub async fn cancel_session(&self, id: SessionId) -> Result<(), DaemonError> {\n  let mut session = self.active_sessions.lock().await;\n}", 17),
      tool("call_tests", "Test Suite Execution Output", { command: "cargo test session_cancellation" }, "Running concurrency verification tests\ntest session_cancellation_flow ... ok\ntest mutex_guard_scope ... ok", 16),
      tool("call_diff", "Diff Preview: session_bus.rs", { path: "session_bus.rs" }, "184 - let mut session = self.active_sessions.lock().await;\n184 + { let mut session = self.active_sessions.lock().await; session.mark_cancelled(id); }", 15),
    ], 17),
  ]
  if (viewport === 768) return [
    user("msg_user", "Add defensive timeout handling to the WebSocket connector in ws_adapter.rs.", 16),
    assistant("msg_assistant", [
      text("Updated connection logic with 5000ms handshake deadline."),
      tool("call_patch", "write_file_patch", { path: "ws_adapter.rs" }, "ws_adapter.rs (diff preview)\n- let socket = TcpStream::connect(&addr).await?;\n+ let socket = timeout(Duration::from_millis(5000), TcpStream::connect(&addr)).await??;", 15),
    ], 15),
  ]
  return [
    user("msg_user", "Run sanity checks on worker threads.", 12),
    assistant("msg_assistant", [
      text("Checked worker threads. All pools active without lock contention."),
      tool("call_pool", "Tool Output", { command: "pool_spin" }, "> pool_spin_ok ... ok", 11),
    ], 11),
  ]
}

function permissionGuardrailFormRequestsForms(viewport: RemoteScenarioViewport): readonly WireForm[] {
  if (viewport === 768) return [form("frm_endpoints", "Multi-Choice Question Prompt", [{
    key: "endpoints",
    type: "multiselect",
    title: "Select telemetry endpoints to bridge for this remote session",
    required: true,
    default: ["syslog", "otel"],
    options: [
      { value: "syslog", label: "syslog daemon bridge (UDP 514)" },
      { value: "otel", label: "opentelemetry otlp-grpc (Port 4317)" },
      { value: "prometheus", label: "prometheus metrics scrape (/metrics)" },
    ],
  }], "form")]
  if (viewport === 390) return [form("frm_cluster", "Select Target Cluster", [{
    key: "cluster",
    type: "string",
    title: "Select Target Cluster",
    required: true,
    default: "production",
    options: [
      { value: "production", label: "Production Cluster (us-east)" },
      { value: "staging", label: "Staging Canary Cluster" },
    ],
  }])]
  return [
    form("frm_arch", "Select Target Runtime Architecture", [{
      key: "architecture",
      type: "string",
      title: "Select Target Runtime Architecture",
      required: true,
      default: "amd64",
      options: [
        { value: "amd64", label: "linux/amd64 (glibc-2.35)", description: "Default production Kubernetes cluster" },
        { value: "arm64", label: "linux/arm64 (musl)", description: "Edge IoT deployment gateway" },
      ],
    }]),
    form("frm_harness", "Enable Optional Test Harnesses", [{
      key: "harnesses",
      type: "multiselect",
      title: "Enable Optional Test Harnesses",
      default: ["browser", "audit"],
      options: [
        { value: "browser", label: "e2e-matrix-browser" },
        { value: "audit", label: "cargo-audit-vulnerabilities" },
      ],
    }], "form"),
    form("frm_custom", "Clarify Disambiguation Query", [{
      key: "directive",
      type: "string",
      title: "Clarify Disambiguation Query",
      description: "Specify override directive or path for conflicting module imports.",
      placeholder: "e.g. import { parseSessionPayload } from '@/v2/stream.ts'",
    }]),
  ]
}

const boardRoot = "ses_fixture"
const boardSessions: readonly WireSession[] = [
  baseSession({ title: "Harden relay reconnect backoff", projectID: "project-relay", location: { directory: "/workspace/ycoding" }, running: true, time: time(1) }),
  baseSession({ id: "ses_audit_moq", parentID: boardRoot, title: "Audit the MoQ carrier reconnect path", location: { directory: "/workspace/ycoding" }, running: true, time: time(2) }),
  baseSession({ id: "ses_audit_ws", parentID: boardRoot, title: "Audit the WebSocket fallback retry", location: { directory: "/workspace/ycoding" }, time: time(4) }),
]
const boardTasks: readonly WireTask[] = [
  { sessionID: "ses_audit_moq", parentID: boardRoot, description: "Audit the MoQ carrier reconnect path", agent: "researcher", state: "running" },
  { sessionID: "ses_audit_ws", parentID: boardRoot, description: "Audit the WebSocket fallback retry", agent: "researcher", state: "completed" },
]
const capturedFile = (path: string, status: "created" | "modified", removed: readonly string[], added: readonly string[]): WireCapturedChange => {
  const diff = [`@@ -1,${removed.length} +1,${added.length} @@`, ...removed.map((line) => `-${line}`), ...added.map((line) => `+${line}`)].join("\n")
  return { placementMessageID: "msg_board_reply_cap", path, additions: added.length, deletions: removed.length, status, files: [{ path, diff, additions: added.length, deletions: removed.length, status }] }
}
const boardChanges: readonly WireCapturedChange[] = [
  capturedFile("apps/client/src/reconnect.rs", "modified",
    ["    let delay = self.backoff.next();", "    sleep(delay).await;"],
    ["    let delay = self.backoff.next().min(MAX_DELAY);", "    sleep(delay).await;", "    if handshake.completed() {", "        self.backoff.reset();", "    }"]),
  capturedFile("apps/client/tests/reconnect.rs", "created", [],
    ["#[test]", "fn delay_never_exceeds_the_cap() {", "    let mut backoff = Backoff::default();", "    for _ in 0..32 { assert!(backoff.next().min(MAX_DELAY) <= MAX_DELAY); }", "}", "", "#[test]", "fn handshake_resets_the_delay() {", "    let mut backoff = Backoff::default();", "    backoff.next();", "    backoff.reset();", "    assert_eq!(backoff.next(), BASE_DELAY);", "}"]),
]

function boardMessages(earlier: number, showcase: boolean): readonly WireMessage[] {
  const history = Array.from({ length: earlier }, (_, index) => [
    user(`msg_board_history_${index}`, `Review ${["store", "runtime", "client", "protocol"][index % 4]} module ${index + 1} for blocking calls on compio workers.`, 400 - index * 20),
    assistant(`msg_board_history_reply_${index}`, [tool(`call_board_history_${index}`, "grep", { pattern: "block_on" }, "2 matches", 399 - index * 20), text(`No blocking call runs on a compio worker in module ${index + 1}; both matches use exec::spawn_blocking.`)], 399 - index * 20),
  ]).flat()
  return [
    ...history,
    user("msg_board_trace", "Trace how the relay connector retries after the socket drops.", 42),
    assistant("msg_board_reply_trace", [
      { type: "reasoning", text: "Start at the connector loop, then follow the backoff type." },
      tool("call_board_read", "read", { path: "apps/client/src/reconnect.rs" }, "pub async fn reconnect(&mut self) { … }", 41),
      tool("call_board_grep", "grep", { pattern: "Backoff::" }, "apps/client/src/reconnect.rs:44", 41),
      text("The connector retries with no ceiling: `reconnect()` doubles the delay from 250 ms on every drop and never resets it after a successful handshake, so a flaky link waits minutes between attempts."),
    ], 40),
    user("msg_board_cap", "Cap the backoff at 30 seconds, reset it after a handshake, and cover both with tests.", 30),
    assistant("msg_board_reply_cap", [
      tool("call_board_cap_read", "read", { path: "apps/client/src/reconnect.rs" }, "const BASE: Duration", 29),
      tool("call_board_patch", "apply_patch", { path: "apps/client/src/reconnect.rs" }, "Updated 2 files", 28),
      text("Capped the retry delay at 30 s and reset it once a handshake completes. Six reconnect tests cover the cap, the reset and jitter bounds."),
    ], 27),
    { id: "msg_board_shell", type: "shell", shellID: "sh_board_tests", command: "cargo test --locked -p ycoding-client --test reconnect", status: "exited", exit: 0,
      output: { output: "running 6 tests\ntest result: ok. 6 passed; 0 failed\n", cursor: 48, size: 48, truncated: false }, time: { created: now - 26 * 60_000, completed: now - 25 * 60_000 } },
    { ...user("msg_board_audit", "Check the other transports for the same unbounded retry, in parallel.", 6), ...(showcase ? { files: [{ name: "relay-layout.png", mime: "image/png", content: { type: "managed", digest: `a${"0".repeat(63)}`, bytes: 2_048, path: `attachments/sha256/a0/a${"0".repeat(63)}` } }] } : {}) },
    { id: "msg_board_reply_audit", type: "assistant", agent: "YCoding Agent", model, time: { created: now - 5 * 60_000 }, content: boardTasks.map((task, index) => ({
        type: "tool", id: `call_board_subagent_${index}`, name: "subagent", executed: true,
        state: { status: task.state === "completed" ? "completed" : "running", input: { agent: task.agent, description: task.description }, content: [], structured: { sessionID: task.sessionID, status: task.state === "completed" ? "completed" : "running" } },
        time: { created: now - 5 * 60_000, ran: now - 5 * 60_000 + 200, ...(task.state === "completed" ? { completed: now - 2 * 60_000 } : {}) },
      })) },
    ...(showcase ? [{ id: "msg_board_audit_shell", type: "shell", shellID: "sh_board_audit", command: "cargo test --locked -p ycoding-client --test reconnect", status: "exited", exit: 0, time: messageTime(3) }] : []),
  ]
}

function scenario(name: RemoteScenarioName, viewport: RemoteScenarioViewport): RemoteScenario {
  const common = {
    id: `${name}-${viewport}`,
    name,
    viewport,
    theme: viewport === 768 ? "light" as const : "dark" as const,
    account: "ok" as const,
    accountID: "user_fixture",
    connection: "open" as const,
    emptyBackend: false,
    devices: [studio()],
    sessions: [baseSession()],
    messages: [] as readonly WireMessage[],
    permissions: [] as readonly WirePermission[],
    guardrails: [] as readonly WireGuardrail[],
    forms: [] as readonly WireForm[],
    autonomy: { mode: "normal", permissions: "manual", guardrails: "manual", answers: "manual" },
    expectedText: [] as readonly string[],
  }

  if (name === "connected-evidence") {
    const path = "src/selection.ts"
    const check = (id: string, exit: number, output: string, at: number) => ({
      type: "tool", id, name: "shell", executed: true, time: { created: at, ran: at, completed: at + 1000 },
      state: { status: "completed", input: { command: "bun test selection.test.ts" }, content: [text(output)], structured: { exit } },
    })
    const title = "Keep selection on sort"
    return {
      ...common, view: "chat", tasks: [], sessions: [baseSession({ title, location: { directory: "/synthetic/repo" } })],
      messages: [
        { id: "msg_baseline", type: "user", time: { created: 1000 }, text: "Check the current selection behavior." },
        { id: "msg_control", type: "assistant", agent: "YCoding", model, time: { created: 2000, completed: 4000 }, content: [check("call_before", 0, "18 passed, 0 failed", 2400), text("All selection checks passed.")] },
        { id: "msg_reverse", type: "user", time: { created: 5000 }, text: "Reverse the list and keep the selected row in view." },
        { id: "msg_candidate", type: "assistant", agent: "YCoding", model, time: { created: 6000, completed: 8000 }, content: [
          { id: "call_edit", type: "tool", name: "edit", executed: true, time: { created: 6100, ran: 6100, completed: 6300 }, state: { status: "completed", input: { path }, content: [text("Updated selection")], structured: {} } },
          check("call_after", 1, "17 passed, 1 failed\nselection.test.ts:24 · expected row B, received row A", 6500), text("The selection moved after sorting."),
        ] },
      ],
      capturedChanges: [{ placementMessageID: "msg_candidate", path, status: "modified", additions: 1, deletions: 1, files: [
        { path, status: "modified", additions: 1, deletions: 1, diff: "@@ -1 +1 @@\n-return byId.get(id)\n+return rows[index]" },
      ] }],
      expectedText: [title],
    }
  }
  if (name === "reading-room") {
    const path = "src/page.ts"
    const checks = tool("call_sort_tests", "shell", { command: "bun test sort.test.ts selection.test.ts" }, "18 pass, 0 fail", 4)
    const phone = viewport === 390
    return {
      ...common,
      view: "chat",
      tasks: [],
      sessions: ["Reverse sorting", "Session pagination", "Build warnings", "Keyboard navigation", "Landing copy"].map((title, index) => baseSession({
        id: index === 0 ? sessionID : `ses_sort_${index}`, title, agent: "architect", location: { directory: "/workspace/atlas" }, projectID: "atlas", time: time(1 + index * 30),
      })),
      messages: [
        user("msg_sort", phone ? "Reverse the sort order.\n\nKeep equal dates stable and keep my selected row in view. Which tests cover the change?" : "Reverse the sort order without losing my place.\n\nKeep equal timestamps stable. When I change direction, the same record should stay selected. Show me which tests cover the change.", 9),
        { ...assistant("msg_sorted", [
          tool("call_sort_read", "read", { path }, "const selected = rows[index]", 8),
          tool("call_sort_change", "edit", { path }, "Updated selection", 6),
          { ...checks, state: { ...checks.state, structured: { exit: 0 } } },
          text(phone ? "## The selected row stays in view.\n\nI saved the selection by ID, so the same record stays open when you reverse the list. Equal timestamps keep their order." : "## The selected row now stays in view.\n\nThe list reverses by date. Rows with the same timestamp keep their original order. I saved the selection by ID instead of position, so moving a row no longer changes which record is open.\n\n| Case | Before | Now |\n| --- | --- | --- |\n| Reverse order | Jumps to the first row | Keeps the selected record |\n| Equal dates | Changes their order | Preserves the original order |"),
        ], 3), agent: "architect" },
        user("msg_twice", "What if I reverse twice?", 2),
        { ...assistant("msg_twice_reply", [text("You land on the same row, in the original order.")], 1), agent: "architect" },
      ],
      capturedChanges: [{ ...capturedFile(path, "modified", ["const selected = rows[index]"], ["const selected = byId.get(id)"]), placementMessageID: "msg_sorted" }],
      expectedText: ["Reverse sorting", "What if I reverse twice?"],
    }
  }
  if (name === "atelier-three-gates") return {
    ...common,
    view: "chat",
    theme: "light",
    sessions: boardSessions,
    messages: boardMessages(0, true),
    tasks: boardTasks.map((task) => task.sessionID === "ses_audit_moq" ? { ...task, state: "waiting", question: { id: "qst_board_backoff", text: "Should the reconnect delay cap at 30 seconds or follow the relay's advertised limit?" } } : task),
    capturedChanges: [...boardChanges, ...boardChanges.map((change) => ({ ...change, placementMessageID: "msg_board_reply_audit" }))],
    permissions: [permission("per_board_cleanup", "Run shell command", ["rm -rf target/reconnect-fixtures"])],
    guardrails: [guardrail("grd_board_push", "Run shell command", "Pushing to a protected branch needs a reviewer.", "no-protected-push", ["git push origin main"])],
    expectedText: ["Harden relay reconnect backoff"],
  }
  if (name === "atelier-board" || name === "atelier-board-long" || name === "atelier-showcase") return {
    ...common,
    view: "chat",
    theme: "light",
    sessions: boardSessions,
    messages: boardMessages(name === "atelier-board-long" ? 14 : 0, name === "atelier-showcase"),
    tasks: boardTasks,
    capturedChanges: name === "atelier-showcase" ? [...boardChanges, ...boardChanges.map((change) => ({ ...change, placementMessageID: "msg_board_reply_audit" }))] : boardChanges,
    permissions: [permission("per_board_cleanup", "Run shell command", ["rm -rf target/reconnect-fixtures"])],
    expectedText: ["Harden relay reconnect backoff", "Check the other transports for the same unbounded retry, in parallel."],
  }
  if (name === "conversation-workspace") return {
    ...common,
    view: "chat",
    devices: [studio(), devLinux],
    sessions: conversationWorkspaceSessions,
    messages: conversationWorkspaceMessages(viewport),
    ...(viewport === 1440 || viewport === 390 ? { openControl: "device" as const } : {}),
    expectedText: viewport === 390
      ? ["Session bound to Studio Mac in auth.", "Verify non-blocking lock on expiration.", "Studio Mac"]
      : ["Token expiry refactor", "auth", viewport === 768 ? "Run test suite against auth services." : "auth_guard.go"],
  }
  if (name === "session-list") return {
    ...common,
    view: "sessions",
    sessions: sessionListSessions,
    expectedText: ["Async Auth Token Revocation Migration", "auth-gate"],
  }
  if (name === "workspace-directory") return { ...common, view: "workspaces", sessions: sessionListSessions, expectedText: viewport === 390 ? ["Workspaces", "auth-gate", "Current", "Other repository"] : ["Workspaces", "CURRENT WORKSPACE"] }
  if (name === "session-list-waiting") return {
    ...common, view: "sessions", noSelection: true, permissions: [], guardrails: [], forms: [],
    sessions: [
      baseSession({ id: "ses_recent", title: "Recent result", time: time(1) }),
      baseSession({ id: "ses_running", title: "Running build", running: true, time: time(10) }),
      baseSession({ id: "ses_waiting", title: "Waiting review", running: true, time: time(100) }),
    ],
    attention: ["ses_waiting"], expectedText: ["Waiting review", "Running build", "Recent result"],
  }
  if (name === "conversation-landing") return {
    ...common,
    view: "chat",
    noSelection: true,
    expectedText: viewport === 390 ? ["Choose a workspace", "Studio Mac", "Start a new chat", "Recent chats"] : ["Ready for a new session", "Default agent"],
  }
  if (name === "conversation-tool-terminal-output") return {
    ...common,
    view: "chat",
    messages: conversationToolTerminalOutputMessages(viewport),
    expectedText: viewport === 1440
      ? ["session bus synchronization", "Test Suite Execution Output", "Diff Preview · Session Bus · Rs"]
      : viewport === 768
        ? ["Add defensive timeout handling", "Write File Patch", "5000ms handshake deadline"]
        : ["Run sanity checks on worker threads.", "Checked worker threads."],
  }
  if (name === "permission-guardrail-form-requests") return {
    ...common,
    view: "chat",
    messages: [user("msg_user", "Review the planned refactor and answer the pending questions.", 18)],
    permissions: viewport === 768 ? [] : [permission("per_socket", viewport === 390 ? "Network Socket Access" : "Write File Request", viewport === 390 ? ["bind 0.0.0.0:8080 (TCP / LISTEN)"] : ["/etc/systemd/system/ycoding-worker.service"])],
    guardrails: viewport === 1440
      ? [
          guardrail("grq_context", "High Context Consumption", "Refactoring involves 48 modules in src/compiler/*.", "compiler-refactor", ["src/compiler/*"]),
          guardrail("grq_force", "Destructive Database Alteration & Git Force Push", "Matches the destructive SQL and force push rules.", "force-push", ["ALTER TABLE sessions DROP COLUMN status", "git push -f"]),
        ]
      : [guardrail("grq_force", viewport === 768 ? "git reset --hard HEAD~12 && git push -f" : "rm -rf /var/log/audit/*", "Matches the destructive Git and deletion rules.", "destructive-git",
          [viewport === 768 ? "git reset --hard HEAD~12 && git push -f" : "rm -rf /var/log/audit/*"])],
    forms: permissionGuardrailFormRequestsForms(viewport),
    expectedText: viewport === 390
      ? ["Network Socket Access · bind 0.0.0.0:8080 (TCP / LISTEN)", "Matches the destructive Git and deletion rules.", "Select Target Cluster", "Waiting for you"]
      : viewport === 768
        ? ["Guardrail · destructive-git · 1 of 2", "Matches the destructive Git and deletion rules.", "git reset --hard HEAD~12 && git push -f"]
        : ["Permission · Write File Request · 1 of 6", "/etc/systemd/system/ycoding-worker.service"],
  }
  if (name === "usage-quotas") return {
      ...common,
      view: "usage",
      expectedText: viewport === 390
        ? ["Provider limits", "OpenRouter · Pay as you go", "Balance: $38.42 left", "Claude · Max", "Current session: 41% used", "By model", "Share of known spend", "70%", "20%", "10%"]
        : ["Provider limits", "OpenRouter\nPay as you go", "Balance", "$38.42", "Claude", "Current session", "Provider distribution", "Breakdown"],
    }
  if (name === "empty-backend") return {
      ...common,
      view: "chat",
      noSelection: true,
      emptyBackend: true,
      sessions: [],
      expectedText: ["No active tasks", "Default agent"],
    }
  if (name === "selected-machine-offline") return {
      ...common,
      view: "chat",
      noSelection: true,
      connection: "offline",
      devices: [studio(false)],
      sessions: [],
      expectedText: ["Studio Mac is not reachable", "Reconnect"],
    }
  if (name === "signed-out") return {
      ...common,
      view: "settings",
      account: "signedout",
      devices: [],
      sessions: [],
      expectedText: ["Sign in to YCoding", "Browser", "Google", "Continue", "Device code", "Workspace invitation", "Cancel"],
    }
  if (name === "devices-enrollment") return {
    ...common,
    view: "settings",
    hash: "#settings/account",
    accountID: "account_fixture",
    devices: [studio(), workstation, legacy],
    openControl: "enrollment",
    expectedText: viewport === 390
      ? ["Profile & devices", "Account", "Signed in", "Pair device"]
      : ["Account", "Studio Mac", "Workstation-Box", "Legacy-MacBook", "Enrollment ID", "Enrollment code (shown once)"],
  }
  if (name === "coordination-projects") return {
    ...common,
    view: "projects",
    sessions: [
      baseSession({ id: "ses_lead", title: "Release lead", time: time(5) }),
      baseSession({ id: "ses_docs", title: "Docs worker", time: time(8) }),
      baseSession({ id: "ses_tests", title: "Test runner", time: time(12) }),
      baseSession({ id: "ses_spare", title: "Spare research session", time: time(30) }),
      baseSession({ id: "ses_api", title: "Update checkout API", time: time(1) }),
      baseSession({ id: "ses_audit", title: "Audit dashboards", time: time(26) }),
      baseSession({ id: "ses_available", title: "Triage flaky tests", time: time(35) }),
    ],
    expectedText: viewport === 390
      ? ["Projects", "Release train", "Docs sweep", "Release lead", "Spare research session", "2 running · 1 waiting · 1 failed", "New project"]
      : ["Projects", "Release train", "Docs sweep", "Project Home", "Release lead", "Spare research session", "TEAM & PROCESSES"],
  }
  const goalText = viewport === 1440 ? "Refactor remote settings pane for responsive review board" : viewport === 768 ? "Refactor telemetry UI" : "Mobile refactor"
  return {
    ...common,
    view: "settings",
    autonomy: {
      mode: "normal",
      permissions: "auto",
      guardrails: viewport === 768 ? "manual" : "auto",
      answers: "manual",
      goal: {
        text: goalText,
        status: "active",
        iteration: 1,
        noProgress: 0,
        maxNoProgress: 5,
      },
    },
    expectedText: ["Appearance"],
    subpages: [
      { hash: "#settings/workspace", expectedText: viewport === 390
        ? ["Workspace", "Default folder", "Autonomy", "Session goal", "Show tool calls"]
        : ["Workspace", "Permissions", "Guardrails", "Answers", "Session goal", goalText] },
      { hash: "#settings/notice", expectedText: viewport === 390
        ? ["Notifications", "Needs attention", "Task finished", "Machine offline", "Private preview"]
        : ["Notifications", "Needs your input", "Task complete", "Machine offline"] },
    ],
  }
}

const scenarioNames: readonly RemoteScenarioName[] = ["conversation-workspace", "session-list", "workspace-directory", "conversation-tool-terminal-output", "permission-guardrail-form-requests", "devices-enrollment", "autonomy-goal-notification-settings", "usage-quotas", "coordination-projects"]
const viewports: readonly RemoteScenarioViewport[] = [1440, 768, 390]

export const REMOTE_SCENARIOS = [
  scenario("connected-evidence", 1440),
  scenario("connected-evidence", 390),
  ...scenarioNames.flatMap((name) => viewports.map((viewport) => scenario(name, viewport))),
  scenario("reading-room", 1440),
  scenario("reading-room", 390),
  scenario("atelier-board", 1440),
  scenario("atelier-board", 390),
  scenario("atelier-board-long", 1440),
  scenario("atelier-showcase", 1440),
  scenario("atelier-three-gates", 1440),
  scenario("atelier-showcase", 390),
  scenario("session-list-waiting", 390),
  scenario("session-list-waiting", 1440),
  scenario("conversation-landing", 390),
  scenario("empty-backend", 1440),
  scenario("selected-machine-offline", 768),
  scenario("signed-out", 390),
]

export function remoteScenario(params: URLSearchParams): RemoteScenario | undefined {
  const id = params.get("scenario")
  return REMOTE_SCENARIOS.find((candidate) => candidate.id === id)
}
