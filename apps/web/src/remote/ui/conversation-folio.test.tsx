import { expect, test } from "bun:test"
import { evidencePrompt } from "@ycoding-ai/remote/atelier"
import type { JSX } from "solid-js"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { applySessionEvent, createSessionView, readMessageList, type PendingRequestView, type RemoteMessageView } from "../projection"
import { createRemoteStore, type MutationToast, type PendingMutation } from "../store"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"
import { messageCopyText, pendingTrayItems, userMessageDisplay } from "../view-model"
import { transcriptContextMessages } from "./shell-model"
import { promptPreview } from "./transcript-rail"
import { MiniComposer } from "./composer"
import { MessageRow, RequestCard, TranscriptActivityRow } from "./conversation"
import { ToastLayer } from "./notifications"
import { ReviewItemCard } from "./review-box"
import { foldRecallEvents } from "../presentation/cue-recall"

function render(view: () => JSX.Element, running = false, mutations: readonly PendingMutation[] = [], mutationToasts: readonly MutationToast[] = [], messages: readonly RemoteMessageView[] = []): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Transcript rendering must not connect") } })
  try {
    store.container.setState((current) => ({ ...current, mutations, mutationToasts, activeSessionID: "ses_a", view: { ...createSessionView("ses_a"), status: running ? "running" : "idle", messages: [...messages] }, connection: { kind: "connected", deviceName: "Fixture" }, transport: { kind: "open" } }))
    return renderToString(() => <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>{view()}</RemoteProvider>)
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

const user: RemoteMessageView = { kind: "user", id: "msg_user", text: "Review the change", state: "consumed", delivery: "queue", created: 1 }
const assistant: RemoteMessageView = { kind: "assistant", id: "msg_agent", created: 2, completed: 5, agent: "build", parts: [{ kind: "text", ordinal: 0, text: "Done" }] }
const labels = (html: string) => [...html.matchAll(/aria-label="([^"]*)"/g)].map((match) => match[1])

for (const retry of [true, false]) test(`review outcome reserves a trailing dismiss track ${retry ? "with" : "without"} Retry`, async () => {
  const toast = { id: "review_fixture", sessionID: "ses_a", label: "Review decision", state: "failed", detail: "Restart recovery cannot be decided in the current task state" } as const
  const html = render(() => <ToastLayer sessionID="ses_a" onOpenSession={() => {}} />, false,
    retry ? [{ ...toast, kind: "review", operation: "session.review.decide", input: {} }] : [], [toast])
  expect(html).toContain('role="alert"')
  expect(html).toContain(toast.detail)
  expect(labels(html)).toEqual(["Toasts", ...(retry ? ["Retry Review decision"] : []), "Dismiss Review decision outcome"])
  const sheet = await readStylesheet("../remote/ui/notifications.css")
  const tracks = [false, true].map(coarse => {
    const columns = (selector: string) => declarationsWhere(sheet, rule => rule.header === selector &&
      (!rule.conditions.length || coarse && rule.conditions.includes("@media (pointer: coarse)")))["grid-template-columns"]
    const shared = columns(".yc-toast.mutation-toast") ?? columns(".yc-toast")
    return html.includes("yc-toast__open") ? shared : columns(".yc-toast:not(:has(> .yc-toast__open))") ?? shared
  })
  expect(tracks).toEqual(retry
    ? ["34px minmax(0, 1fr) auto 28px", "34px minmax(0, 1fr) auto var(--yc-hit-min)"]
    : ["34px minmax(0, 1fr) auto", "34px minmax(0, 1fr) auto"])
})

test("an empty toast layer does not attach a header measurement listener", () => {
  const measurements: string[] = []
  const html = render(() => {
    Object.assign(window, { addEventListener: (name: string) => measurements.push(name), removeEventListener: () => {} })
    return <ToastLayer sessionID="ses_a" onOpenSession={() => {}} />
  })
  expect(html).not.toContain("yc-toasts")
  expect(measurements).toEqual([])
})

for (const state of ["unknown", "failed"] as const) test(`${state} model switch shows its held receipt and manual recovery without changing the editor`, () => {
  const label = state === "unknown" ? "Model switch unconfirmed" : "Model switch refused"
  const pending = { ...user, state: "pending" } as const
  const mutation: PendingMutation = { id: pending.id, sessionID: "ses_a", operation: "session.prompt", kind: "prompt", label: "Prompt",
    state, phase: "preparing", detail: `${label}. Check the Session before retrying.`, input: { text: pending.text } }
  const html = render(() => <><MessageRow message={() => pending} /><MiniComposer target={{ sessionID: "ses_a" }} text="Newer draft" onText={() => {}} onSubmit={() => {}} /></>, false, [mutation])
  expect(html).toContain(`aria-label="${label}"`)
  expect(html).toContain(mutation.detail!)
  expect(html).not.toContain("delivery-status__dots")
  expect(html).toContain("Retry model switch and send")
  expect(html).toContain("Discard unsent")
  expect(html).toContain("Newer draft")
})

test("rejected prompt admission shows its held receipt and manual Retry control without changing the editor", () => {
  const pending = { ...user, state: "pending" } as const
  const mutation: PendingMutation = { id: pending.id, sessionID: "ses_a", operation: "session.prompt", kind: "prompt", label: "Prompt",
    state: "failed", phase: "admitting", detail: "Prompt admission was rejected", input: { text: pending.text } }
  const html = render(() => <><MessageRow message={() => pending} /><MiniComposer target={{ sessionID: "ses_a" }} text="Newer draft" onText={() => {}} onSubmit={() => {}} /></>, false, [mutation])
  expect(html).toContain('aria-label="Send failed"')
  expect(html).toContain("Prompt not sent. Prompt admission was rejected")
  expect(html).not.toContain("delivery-status__dots")
  expect(html).toContain("Retry prompt")
  expect(html).toContain("Discard unsent Prompt")
  expect(html).toContain("Newer draft")
})

test("an uncertain evidence receipt offers deliberate recovery without claiming the prompt failed or clearing newer text", () => {
  const pending = { ...user, state: "pending" } as const
  const mutation: PendingMutation = { id: pending.id, sessionID: "ses_a", operation: "session.prompt", kind: "prompt", label: "Prompt",
    state: "unknown", phase: "evidence", detail: "Receipt unavailable", input: { text: pending.text } }
  const html = render(() => <><MessageRow message={() => pending} /><MiniComposer target={{ sessionID: "ses_a" }} text="Newer draft" onText={() => {}} onSubmit={() => {}} /></>, false, [mutation])
  expect(html).toContain('aria-label="Outcome unknown"')
  expect(html).toContain("Receipt unavailable")
  expect(html).toContain("Recheck and retry prompt")
  expect(html).toContain("Newer draft")
  expect(html).not.toMatch(/not sent|Retry model switch|delivery-status__dots/)
})

test("transient activity renders a polite Working live state and no markup at idle", () => {
  const active = render(() => <TranscriptActivityRow />, true)
  expect(active).toContain('class="transcript-activity" role="status" aria-live="polite" aria-atomic="true"')
  expect(active).toContain("Thinking")
  expect(active).toContain('class="transcript-activity__typing" aria-hidden="true"><span></span></span>')
  expect(active).toContain('class="transcript-activity__word working-shimmer" data-label="Working" aria-hidden="true"></span>')
  expect(render(() => <TranscriptActivityRow />)).not.toContain("transcript-activity")
})

test("a settled compaction never renders running progress", () => {
  const started = applySessionEvent(createSessionView("ses_a"), { type: "session.compaction.started", data: { sessionID: "ses_a", jobID: "cmp_live" } }, 1)
  const running = render(() => <MessageRow message={() => started.messages[0]!} />)
  expect(running).toContain('data-status="running"')
  expect(running).toContain("transcript-compaction__indeterminate")

  const failed = applySessionEvent(started, { type: "session.compaction.failed", data: { sessionID: "ses_a", jobID: "cmp_live", code: "superseded", error: { type: "compaction.failed", message: "Superseded" } } }, 2)
  const superseded = render(() => <MessageRow message={() => failed.messages[0]!} />)
  expect(superseded).toContain("compaction superseded")
  expect(superseded).not.toContain("transcript-compaction__indeterminate")
  const completed: RemoteMessageView = { kind: "compaction", id: "msg_compact", status: "completed", jobID: "cmp_live" }
  const bare = render(() => <MessageRow message={() => completed} />)
  expect(bare).toContain('data-status="completed"')
  expect(bare).not.toContain("transcript-compaction__indeterminate")
})

test("an assistant turn opens with a mark and one metadata line and never a section ordinal", () => {
  const html = render(() => <MessageRow message={() => assistant} />)
  expect(html).toContain("transcript-message__head")
  expect(html).toMatch(/<img class="transcript-message__mark" src="\/brand\/ycoding-mark.svg" alt[ =>]/)
  expect(html).toContain("transcript-message__footer")
  expect(html).not.toContain("§")
  expect(html).not.toContain("transcript-message__ordinal")
  expect(html).toContain('<span class="transcript-message__speaker">YCoding</span><span class="transcript-message__role">/ Build</span>')
  expect(html).not.toContain("Execution")
})

test("a user prompt is a capsule followed by a static status receipt and carries no head", () => {
  const html = render(() => <MessageRow message={() => user} />)
  expect(html).not.toContain("transcript-message__head")
  expect(html).not.toContain("§")
  expect(html).not.toContain("Directive")
  expect(html).toContain('class="transcript-message__bubble"')
  expect(html).toContain('role="status" aria-label="Read by YCoding"')
  expect(html.indexOf("transcript-message__bubble")).toBeLessThan(html.indexOf("transcript-message__receipt"))
  expect(labels(html)).toContain("Read by YCoding")
})

const read = { sessionID: "ses_a", messageID: "msg_read", eventID: "tool:read", label: "Read file", source: "private source", excerpt: "src/selection.ts\nreturn rows[index]" }

test("the sent file reference and comparison are readable literal evidence, not prompt markup or wire JSON", async () => {
  const draft = "Explain **this change**."
  const refs = [read, { ...read, eventID: "tool:check", label: "Run tests · exit 1", excerpt: "@row $value `key` [open](https://example.invalid) <script>ignored</script>" }]
  const text = (await evidencePrompt("ses_a", draft, refs, refs))!
  const message = readMessageList({ data: [{ type: "user", id: user.id, text, time: { created: 1, consumed: 2 } }] })[0]!
  const html = render(() => <MessageRow message={() => message} />)
  expect(html).not.toMatch(/sessionID|messageID|eventID|revision|private source|msg_read|tool:read/)
  expect(html).toContain("<strong>this change</strong>")
  expect(html).toMatch(/Read file[\s\S]*src\/selection\.ts\nreturn rows\[index\][\s\S]*Run tests · exit 1/)
  expect(html).toContain("@row $value `key` [open](https://example.invalid) &lt;script")
  expect(html).not.toMatch(/<script|<iframe|<a\b|href=|data-component=/)
  expect(html).toContain('aria-label="Read by YCoding"')
  expect(messageCopyText(message)).toBe(text)
  expect(text).toContain('"eventID":"tool:read"')
})

test("queue, context, rail and held send previews show the question, not serialized evidence", async () => {
  const text = (await evidencePrompt("ses_a", "Why?", [read], [read]))!
  const message = { ...user, kind: "user", text, state: "pending", delivery: "queue" } as const
  expect(pendingTrayItems([message])).toEqual([{ id: user.id, text: "Why?" }])
  expect(transcriptContextMessages([message])[0]?.summary).toBe("Why?")
  expect(promptPreview(text)).toBe("Why?")
  const held: PendingMutation = { id: user.id, sessionID: "ses_a", operation: "session.prompt", kind: "prompt", label: "Prompt", state: "failed", phase: "preparing", input: { text } }
  const html = render(() => <MiniComposer target={{ sessionID: "ses_a" }} text="Newer draft" onText={() => {}} onSubmit={() => {}} />, false, [held])
  expect(html).toContain("Why?")
  expect(html).toContain("Newer draft")
  expect(html).not.toContain("sessionID")
  expect(held.input.text).toBe(text)
})

test("only complete bounded recorded context is presented separately from ordinary text and image markers", async () => {
  const file = { ...read, excerpt: "[Image 1]" }
  const text = (await evidencePrompt("ses_a", "Look [Image 1] here", [file], [file]))!
  const image = { name: "sample.png", mime: "image/png", bytes: 100, digest: "a".repeat(64) }
  expect(userMessageDisplay({ text, attachments: [image] }).text).toBe("Look here")
  const data = text.slice(text.lastIndexOf("\n") + 1)
  const entry = data.slice(1, -1)
  for (const input of [data, text + "\nAnother note", text.slice(0, -1), text.replace(data, "[]"), text.replace(data, `[${entry},${entry}]`),
    text.replace(data, `[${entry},${entry.replace("ses_a", "ses_b").replace("tool:read", "other")}]`), text.replace(/"revision":"\w+"/, '"revision":"short"'),
    text.replace('"excerpt":', '"extra":1,"excerpt":'), text.replace('"[Image 1]"', JSON.stringify("界".repeat(683))), text.replace('"label":"Read file"', '"label":null')]) {
    expect(userMessageDisplay({ text: input }).text).toBe(input)
  }
})

test("a continued assistant segment carries no second head, and the turn keeps one metadata line", () => {
  const first = render(() => <MessageRow message={() => assistant} continued head />)
  const later = render(() => <MessageRow message={() => assistant} continued head={false} />)
  expect(first.match(/transcript-message__head/g)).toHaveLength(1)
  expect(first.match(/transcript-message__footer/g)).toHaveLength(1)
  expect(later).not.toContain("transcript-message__head")
  expect(later).not.toContain("transcript-message__footer")
})

test("a tool-only or thought-only reply keeps its head but names no agent heading", () => {
  const tool: RemoteMessageView = { kind: "assistant", id: "msg_tool", created: 2, completed: 5, agent: "build", parts: [{ kind: "reasoning", ordinal: 0, text: "thinking", started: 2, completed: 3 }] }
  const html = render(() => <MessageRow message={() => tool} />)
  expect(html).toContain("transcript-message__footer")
  expect(html).not.toContain("transcript-message__agent")
})

test("per-message cost never renders in a turn head", () => {
  const html = render(() => <MessageRow message={() => assistant} />)
  expect(html).not.toMatch(/\$\d|Cost|cost/)
})

const decisionRow = (html: string) => [...(html.match(/<div class="request__actions">([\s\S]*?)<\/div>/)?.[1] ?? "").matchAll(/<button[^>]*class="([^"]*)"[^>]*>([^<]*)<\/button>/g)].map((match) => [match[2], match[1]])

test("permission and guardrail requests share one lean decision surface: headers, aligned fields, plain ghost actions, and no marker glyphs", () => {
  const guardrail: PendingRequestView = { kind: "guardrail", id: "guard_a", sessionID: "ses_a", action: "shell", resources: ["git push -f"], ruleIDs: ["force-push"], reason: "Force push", askedAt: 1 }
  const saved: PendingRequestView = { kind: "permission", id: "per_a", action: "shell", resources: ["python run.py"], save: ["python *"], askedAt: 1 }
  const unsaved: PendingRequestView = { kind: "permission", id: "per_b", action: "edit", resources: ["src/a.ts"], askedAt: 1 }
  const row = [["Deny", "button button--ghost button--small"], ["Allow once", "button button--ghost button--small"], ["Allow for this Session", "button button--ghost button--small"]]
  const reviewed = render(() => <RequestCard request={() => guardrail} activeSessionID="ses_a" position={{ index: 1, total: 2 }} />)
  expect(reviewed).toContain("request request--guardrail")
  expect(reviewed).toContain("Guardrail · force-push")
  expect(reviewed).toContain("1 of 2")
  expect(reviewed).toContain('class="request__fields"')
  for (const label of [">Reason<", ">Rule<", ">Operation<", ">Command<"]) expect(reviewed).toContain(label)
  expect(decisionRow(reviewed)).toEqual(row)
  expect(reviewed).toMatch(/<div class="request__recovery"[^>]*>[\s\S]*?>Cancel<[\s\S]*?>Retry</)
  expect(reviewed).not.toMatch(/request--hard|Hard review|hard review|Approve once|>Reject<|Review details|>Impact<|>Details<|>Choice<|>Options<|\[ \]|\[x\]|▸/)
  const permissionHtml = render(() => <RequestCard request={() => saved} activeSessionID="ses_a" />)
  expect(permissionHtml).toContain("Permission · Shell")
  for (const label of [">Action<", ">Resources<", ">Always<"]) expect(permissionHtml).toContain(label)
  expect(permissionHtml).toContain("python *")
  expect(decisionRow(permissionHtml)).toEqual(row)
  expect(decisionRow(render(() => <RequestCard request={() => unsaved} activeSessionID="ses_a" />))).toEqual(row.slice(0, 2))
})

test("question, form, and review-item cards use exact headers, aligned fields, and plain ghost actions", () => {
  const chooseOne: PendingRequestView = { kind: "form", id: "frm_one", askedAt: 1, form: { id: "frm_one", sessionID: "ses_a", title: "Question", metadata: { kind: "question" }, fields: [{ key: "q0", type: "string", title: "Target", options: [{ value: "a", label: "Alpha" }] }] } }
  const chooseAny: PendingRequestView = { kind: "form", id: "frm_any", askedAt: 1, form: { id: "frm_any", sessionID: "ses_a", title: "Question", metadata: { kind: "question" }, fields: [{ key: "q0", type: "multiselect", title: "Scopes", options: [{ value: "a", label: "Alpha" }] }] } }
  const freeText: PendingRequestView = { kind: "form", id: "frm_free", askedAt: 1, form: { id: "frm_free", sessionID: "ses_a", title: "Question", metadata: { kind: "question" }, fields: [{ key: "q0", type: "string", title: "Notes" }] } }
  const multiField: PendingRequestView = { kind: "form", id: "frm_multi", askedAt: 1, form: { id: "frm_multi", sessionID: "ses_a", title: "Deploy", fields: [{ key: "env", type: "string", title: "Env" }, { key: "confirm", type: "boolean", title: "Confirm" }] } }
  expect(render(() => <RequestCard request={() => chooseOne} activeSessionID="ses_a" />)).toContain("Question · choose one")
  expect(render(() => <RequestCard request={() => chooseAny} activeSessionID="ses_a" />)).toContain("Question · choose any")
  expect(render(() => <RequestCard request={() => freeText} activeSessionID="ses_a" />)).toContain("Question · free text")
  const formHtml = render(() => <RequestCard request={() => multiField} activeSessionID="ses_a" position={{ index: 1, total: 3 }} />)
  expect(formHtml).toContain("Form · field 1 of 2 · 1 of 3")
  expect(decisionRow(formHtml)).toEqual([["Send answer", "button button--ghost button--small"], ["Cancel", "button button--ghost button--small"]])
  const recoveryHtml = render(() => <ReviewItemCard item={() => ({
    itemID: "rvw_rec", sessionID: "ses_child", rootSessionID: "ses_a", sessionTitle: "Child", created: 1, reason: "restart",
    child: { agent: "worker", description: "Run tests" }, kind: "recovery", tools: [{ messageID: "msg_1", callID: "call_1", name: "shell" }],
  })} onOpenSession={() => {}} position={{ index: 1, total: 2 }} />)
  expect(recoveryHtml).toContain("Restart recovery · 1 of 2")
  expect(recoveryHtml).toContain('class="request__fields"')
  expect(decisionRow(recoveryHtml)).toEqual([["Continue", "button button--ghost button--small"], ["Stop", "button button--ghost button--small"]])
})

test("msg_goal_ restart continuation renders cleanly as Goal · restart", () => {
  const restart: RemoteMessageView = { kind: "synthetic", id: "msg_goal_1234", description: "Goal · restart", text: "Inspect interrupted tool calls and continue.", metadata: { autonomy: { goal: true, iteration: 2, restart: true } }, created: 3 }
  const html = render(() => <MessageRow message={() => restart} />)
  expect(html).toContain("Goal · restart")
  expect(html).toContain("Inspect interrupted tool calls and continue.")
  expect(html).not.toContain("Goal · steer")
})

test("genuine Dot-originated steer prompts render as user-styled bubbles with cleaned steer text and non-human provenance", () => {
  const steer: RemoteMessageView = {
    kind: "synthetic",
    id: "msg_v_0120_dot_steer",
    description: "Install and verify the pinned official Argo CD MCP in Work project config",
    text: "<shared-context>\nUser evidence:\nprior turn\n</shared-context>\n\n<system-update>{\"autonomy\":{\"mode\":\"normal\"}}</system-update>\nInstall and verify the pinned official Argo CD MCP by checking Work project config first.\n<!-- hidden:trace -->",
    created: 3,
  }
  const html = render(() => <MessageRow message={() => steer} />)
  expect(html).toContain("transcript-message--synthetic")
  expect(html).toContain("transcript-message--user")
  expect(html).toContain('aria-label="Dot steer prompt"')
  expect(html).toContain('class="transcript-message__bubble"')
  expect(html).toContain("Install and verify the pinned official Argo CD MCP by checking Work project config first.")
  expect(html).not.toContain("<shared-context>")
  expect(html).not.toContain("<system-update>")
  expect(html).not.toContain("hidden:trace")
  expect(html).not.toContain("transcript-message__system")
  expect(html.replace(/aria-label="[^"]*"/g, "")).not.toContain("Dot steer")
  expect(html).toContain('class="transcript-message__origin" role="img" aria-label="ChatGPT" title="Sent via ChatGPT"')
  expect(html).not.toContain("transcript-message__receipt")
  expect(html).not.toContain("Read by YCoding")

  const pendingSteer: RemoteMessageView = {
    kind: "synthetic",
    id: "msg_v_pending_steer",
    description: "Pending steer title",
    text: "Run the targeted suite now.",
    pending: true,
    created: 4,
  }
  const pendingHtml = render(() => <MessageRow message={() => pendingSteer} />)
  expect(pendingHtml).toContain('class="transcript-message__bubble"')
  expect(pendingHtml).toContain("Run the targeted suite now.")
  expect(pendingHtml).toContain('aria-label="Sent"')
  expect(pendingHtml).toContain('data-state="processing"')
  expect(pendingHtml.replace(/aria-label="[^"]*"/g, "")).not.toContain("Dot steer")
  expect(pendingHtml).not.toContain("Read by YCoding")

  const emptySteer: RemoteMessageView = {
    kind: "synthetic",
    id: "msg_v_empty_steer",
    description: "Title that must not become fake user text",
    text: "<system-update>{\"autonomy\":{}}</system-update>",
    created: 5,
  }
  const emptyHtml = render(() => <MessageRow message={() => emptySteer} />)
  expect(emptyHtml).not.toContain('class="transcript-message__bubble"')
  expect(emptyHtml).not.toContain("Title that must not become fake user text")
})

test("non-steer synthetic notices keep their notice or system rendering", () => {
  const notices: readonly RemoteMessageView[] = [
    { kind: "synthetic", id: "msg_peer", description: "Peer", text: "Hello from room", metadata: { dots: { origin: "dots-peer", profile: "synthetic", dotID: "dot-1", threadID: "thread-1", itemID: "item-1" } }, created: 1 },
    { kind: "synthetic", id: "msg_audit", description: "Read 12 bytes from config.ts", text: "Read 12 bytes from config.ts", metadata: { dots: { operation: "read", path: "config.ts", bytes: 12 } }, created: 2 },
    { kind: "synthetic", id: "msg_goal", description: "Goal · steer", text: "Continue the goal", metadata: { autonomy: { goal: true } }, created: 3 },
    { kind: "synthetic", id: "msg_project", description: "Project notification", text: "Project notification", metadata: { source: "project_notification", event: "started", memberSessionID: "ses_member", title: "Worker" }, created: 4 },
    { kind: "synthetic", id: "msg_subagent", description: "Subagent notification", text: "Subagent notification", metadata: { source: "subagent_notification", type: "completed", childID: "ses_child" }, created: 5 },
    { kind: "synthetic", id: "msg_parent_msg", description: "Parent subagent message", text: "Parent message", metadata: { source: "subagent_parent", kind: "message" }, created: 6 },
    { kind: "synthetic", id: "msg_snapshot", description: "Parent session history snapshot", text: "Recent parent session history:\nUser: Hi", created: 7 },
  ]
  for (const notice of notices) {
    const html = render(() => <MessageRow message={() => notice} />)
    expect(html).not.toContain('class="transcript-message__bubble"')
    expect(html).not.toContain('aria-label="Dot steer prompt"')
  }
})

test("adaptive Goal intervention renders its label without falling back to steer", () => {
  const realign: RemoteMessageView = {
    kind: "synthetic",
    id: "msg_goal_realign",
    description: "Goal · Realign",
    text: "Resume from verified state.",
    metadata: { autonomy: { goal: true, iteration: 2, intervention: "realign" } },
    created: 3,
  }
  const html = render(() => <MessageRow message={() => realign} />)
  expect(html).toContain("transcript-notice--goal")
  expect(html).toContain("Goal · Realign")
  expect(html).toContain("Resume from verified state.")
  expect(html).not.toContain("Goal · steer")
})

test("a recall message renders as one collapsed disclosure from the recorded entry", () => {
  const entry = foldRecallEvents([{ type: "session.recall.recorded", id: "recall_1", created: 3, data: { sessionID: "ses_a", key: "k", trigger: "compaction", methods: ["rrf"], outcome: "restored", elapsedMs: 9, injectedTokens: 80, items: [{ kind: "skill", id: "rust-build", stage: "restored", method: "rrf", reason: "", source: { id: "skill:project/rust-build", revision: "pav_1" } }] } }]).entries[0]!
  const html = render(() => <MessageRow message={() => ({ kind: "recall", id: "recall_1", entry, created: 3 })} />)
  expect(html).toContain("transcript-message--recall")
  expect(html).toContain('aria-label="Restored 1 skill: rust-build · 9 ms · ~80 tokens"')
  expect(html).toContain('aria-expanded="false"')
  expect(html).toContain('data-outcome="restored"')
})

test("pending command, model effort, approval and answer render before acknowledgement without a success label", () => {
  const form: PendingRequestView = { kind: "form", id: "frm_read", askedAt: 1, form: { id: "frm_read", sessionID: "ses_a", title: "Question", fields: [{ key: "q", type: "string", title: "Notes" }] } }
  const mutations: PendingMutation[] = [
    { id: "msg_one", kind: "command", label: "/dev:xxxx", operation: "session.command", sessionID: "ses_a", state: "sending", phase: "preparing", requestedModel: { providerID: "test", id: "fast", variant: "high" }, input: { command: "dev:xxxx" } },
    { id: "answer", kind: "form", label: "Answer", operation: "session.form.reply", sessionID: "ses_a", state: "sending", input: { formID: form.id } },
    { id: "mode", kind: "autonomy", label: "Autonomous", operation: "session.autonomy.set", sessionID: "ses_a", state: "sending", input: { permissions: "auto" } },
  ]
  const html = render(() => <><MiniComposer target={{ sessionID: "ses_a" }} text="Next draft" onText={() => {}} onCycleApproval={() => {}} onSubmit={() => {}} /><RequestCard request={() => form} activeSessionID="ses_a" /></>, false, mutations)
  expect(html).toContain("Preparing test/Fast · high")
  expect(html).toContain("/dev:xxxx")
  expect(html).toContain("Sending answer…")
  expect(html).toContain("Updating approval…")
  expect(html).toContain("Next draft")
  expect(html).not.toContain('aria-label="Sent"')
})

const toolStep = (id: string, created: number): RemoteMessageView => ({ kind: "assistant", id, created, completed: created + 1, agent: "build", parts: [
  { kind: "reasoning", ordinal: 0, text: "Checking the tree", started: created, completed: created + 1 },
  { kind: "text", ordinal: 1, text: "\n  " },
  { kind: "tool", ordinal: 2, callID: `call_${id}`, name: "bash", status: "completed", content: [{ kind: "text", text: "ok" }] },
] } as RemoteMessageView)
const turnRows = (messages: readonly RemoteMessageView[]) => messages.map((message) => render(() => <MessageRow message={() => message} />, false, [], [], messages))
const actionRows = (html: string) => html.split('aria-label="Reply reactions"').length - 1
const copyIcons = (html: string) => html.split("transcript-message__copy--assistant").length - 1

test("a turn of three tool-only steps and a text reply shows exactly one action row, on the reply", () => {
  const reply: RemoteMessageView = { ...assistant, id: "msg_reply", created: 9, completed: 10 }
  const rows = turnRows([user, toolStep("msg_step_1", 2), toolStep("msg_step_2", 4), toolStep("msg_step_3", 6), reply])
  expect(rows.map(actionRows)).toEqual([0, 0, 0, 0, 1])
  expect(rows.map(copyIcons)).toEqual([0, 0, 0, 0, 1])
})

test("a tool-only turn that ends without text shows no action row", () => {
  const rows = turnRows([user, toolStep("msg_step_1", 2), toolStep("msg_step_2", 4), toolStep("msg_step_3", 6)])
  expect(rows.map(actionRows)).toEqual([0, 0, 0, 0])
  expect(rows.map(copyIcons)).toEqual([0, 0, 0, 0])
})
