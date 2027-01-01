import { expect, test } from "bun:test"
import { evidencePrompt } from "@ycoding-ai/remote/atelier"
import type { JSX } from "solid-js"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { readableText } from "../history-window"
import { createRemoteHttp } from "../http"
import { applySessionEvent, createSessionView, readMessageList, readSnapshot, type PendingRequestView, type RemoteMessageView } from "../projection"
import { createRemoteStore, type MutationToast, type PendingMutation } from "../store"
import { declarationsWhere, readStylesheet } from "../../styles/css-rules"
import { messageCopyText, pendingTrayItems, userMessageDisplay } from "../view-model"
import { transcriptContextMessages } from "./shell-model"
import { collectSessionArtifacts } from "./artifact-dock-model"
import { promptPreview } from "./transcript-rail"
import { MiniComposer } from "./composer"
import { evidenceHistory, evidenceReference } from "./evidence-model"
import { answerText } from "./intelligent/answer"
import { promptUnits, responseReason } from "./prompt-units"
import { swimlanes } from "./timeline-model"
import { noAnswer, transcriptRows, unansweredID } from "./transcript-rows"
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
const labels = (html: string) => [...html.matchAll(/aria-label="([^"]*)"/g)].map((match) => match[1]!)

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

test("a compaction in any state leaves no trace in a message row", () => {
  for (const status of ["pending", "running", "completed", "failed"] as const) {
    const html = render(() => <MessageRow message={() => ({ kind: "compaction", id: "cmp_live", jobID: "cmp_live", status, summary: "Raw checkpoint", error: "Superseded" })} />)
    expect(html).not.toMatch(/compact(ed|ing|ion) |tokens|Raw checkpoint|Superseded|role="status"/i)
  }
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

test("question, form, and review-item cards use exact headers, aligned fields, plain ghost actions and real recovery buttons", () => {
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
  expect(decisionRow(recoveryHtml)).toEqual([["Continue", "button button--primary button--small"], ["Stop", "button button--secondary button--small"]])
  expect(recoveryHtml).not.toContain("msg_1")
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
  const entry = foldRecallEvents([{ type: "session.recall.recorded", id: "recall_1", created: 3, data: { sessionID: "ses_a", key: "k", trigger: "prompt", methods: ["rrf"], outcome: "injected", elapsedMs: 9, injectedTokens: 80, items: [{ kind: "skill", id: "rust-build", stage: "injected", method: "rrf", reason: "", source: { id: "skill:project/rust-build", revision: "pav_1" } }] } }]).entries[0]!
  const html = render(() => <MessageRow message={() => ({ kind: "recall", id: "recall_1", entry, created: 3 })} />)
  expect(html).toContain("transcript-message--recall")
  expect(html).toContain('aria-label="Recalled 1 skill: rust-build · 9 ms · ~80 tokens"')
  expect(html).toContain('aria-expanded="false"')
  expect(html).toContain('data-outcome="injected"')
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

const generated = (name = "crane.png", digest = "a".repeat(64)) => ({
  uri: `ycoding-attachment://sha256/${digest}`,
  file: { name, mime: "image/png", content: { type: "managed", digest, path: `attachments/sha256/${digest.slice(0, 2)}/${digest}`, bytes: 20 * 1024 * 1024 } },
  provider: "gpt_image", operation: "generate", width: 4096, height: 4096, transparent: true,
})
const imageTool = (structured: unknown, status = "completed") => ({
  type: "tool", name: "image_gen", executed: false, id: "call_art",
  state: { status, input: { prompt: "private-input", savePath: "/private/folder/crane.png" }, structured, content: [{ type: "text", text: "private-receipt" }] },
})
function imageRow(part: unknown) {
  const messages = readMessageList({ data: [{ type: "assistant", id: "msg_art", content: [part], finish: "stop", time: { created: 2, completed: 4 } }] })
  expect(messages).toHaveLength(1)
  const html = turnRows(messages)[0]!
  return { html, copy: messageCopyText(messages[0]!) }
}

test("subscription images: a completed native result survives reopen at the size boundary without copying private fields", () => {
  const result = imageRow(imageTool({ image: generated(), export: "failed" }))
  expect(labels(result.html)).toContain("Generated image: crane.png")
  expect(result.html).toContain("GPT Image")
  expect(result.html).toContain("4096 × 4096")
  expect(result.html).toContain("Transparent")
  expect(result.html).toContain("Couldn’t save the copy")
  expect(result.html).not.toContain("finished without writing an answer")
  expect([result.html, result.copy].join(" ")).not.toMatch(/private-|\/private\/|ycoding-attachment|attachments\/sha256|data:image|a{64}/)
})

test("subscription images: settled Code Mode outputs remain separate after outer failure and repeated receipts", () => {
  const first = { id: "leaf_one", index: 0, name: "image_gen", tool: "tools.image_gen", status: "completed", structured: { image: generated() } }
  const second = { ...first, id: "leaf_two", index: 1, structured: { image: { ...generated("teapot.png", "b".repeat(64)), operation: "edit", provider: "nano_banana", transparent: false }, export: "saved" } }
  const data = { sessionID: "ses_a", assistantMessageID: "msg_outer", callID: "call_outer" }
  const called = applySessionEvent(createSessionView("ses_a"), { type: "session.tool.called", data: { ...data, name: "execute", executed: false, input: { code: "private-script" } } }, 1)
  const settled = [second, first, first].reduce((view, invocation) => applySessionEvent(view, { type: "session.tool.invocation-settled", data: { ...data, invocation } }, 2), called)
  const failed = applySessionEvent(settled, { type: "session.tool.failed", data: { ...data, executed: false, error: { message: "Outer failure" } } }, 3)
  const reopened = imageRow({ type: "tool", id: data.callID, name: "execute", executed: false, state: { status: "error", input: { code: "private-script" }, structured: { toolCalls: [first, second] }, error: { message: "Outer failure" } } })
  for (const html of [turnRows(settled.messages)[0]!, turnRows(failed.messages)[0]!, reopened.html]) {
    expect(labels(html).filter(label => label.startsWith("Generated image:") || label.startsWith("Edited image:"))).toEqual(["Generated image: crane.png", "Edited image: teapot.png"])
    expect(html).toContain("Nano Banana")
    expect(html).toContain("Copy saved")
    expect(html).not.toMatch(/private-script|leaf_one|leaf_two|a{64}|b{64}/)
  }
})

test("subscription images: forged, malformed and oversized receipts never become image or download controls", () => {
  const original = generated()
  const file = original.file
  for (const image of [undefined, { ...original, uri: "https://invalid.example/private-link" }, { ...original, uri: "data:image/png;base64,AAAA" },
    { ...original, uri: generated("other.png", "b".repeat(64)).uri }, generated("../secret.png"), generated("x\u202epng.exe"),
    { ...original, file: { ...file, mime: "image/svg+xml" } }, { ...original, provider: "unreported" }, { ...original, operation: "preview" },
    { ...original, width: 0 }, { ...original, height: 4097 }, { ...original, width: 8193, height: 1 }, { ...original, transparent: "true" },
    ...[{ type: "inline" }, { bytes: file.content.bytes + 1 }, { bytes: 0 }, { path: "attachments/sha256/aa/../secret" }].map(change => ({ ...original, file: { ...file, content: { ...file.content, ...change } } })),
  ]) {
    const result = imageRow(imageTool({ image }))
    expect(result.html).toContain("Image result unavailable")
    expect(result.html).not.toMatch(/Generated image:|Download |Attach |Open image |private-link|secret|data:image/)
  }
})

test("subscription images: progress, cancellation and refusal never treat a provisional result as completed", () => {
  const running = imageTool({ image: generated() }, "running")
  expect(imageRow(running).html).toContain("Creating image")
  for (const [message, label] of [["Cancelled", "Image cancelled"], ["Image quota exceeded", "Image quota"]] as const) {
    const result = imageRow({ ...running, state: { ...running.state, status: "error", error: { message } } })
    expect(result.html).toContain(label)
    expect(result.html).not.toMatch(/Generated image:|Download |Attach |Open image |[0-9]+%/)
  }
})

test("subscription images: unrelated and provider-executed tools do not authorize managed previews", () => {
  const tool = imageTool({ image: generated() })
  for (const part of [{ ...tool, name: "read" }, { ...tool, executed: true }, { ...tool, executed: undefined }, { ...tool, name: "execute" }]) {
    expect(imageRow(part).html).not.toMatch(/Generated image:|Download crane|Attach crane|Open image crane/)
  }
  expect(imageRow({ ...tool, name: "read" }).html).toContain("Read file")
})

test("subscription images: the history reader and Files shelf never turn an image receipt or script into text and links", () => {
  const image = generated()
  const direct = imageTool({ image })
  const nested = { ...direct, name: "execute", state: { ...direct.state, input: { code: "private-script" },
    structured: { toolCalls: [{ name: "image_gen", id: "leaf", index: 0, status: "completed", tool: "image_gen", structured: { image } }] } } }
  for (const tool of [direct, nested]) {
    const messages = readMessageList({ data: [{ type: "assistant", id: "msg_art", time: { created: 2, completed: 4 }, content: [
      { type: "text", text: "[Public notes](notes/readme.md)" },
      { ...tool, state: { ...tool.state, content: [{ type: "text", text: `[private-receipt](private/copy.png) ${image.uri}` }] } },
    ] }] })
    const files = collectSessionArtifacts({ sessionID: "ses_a", sessionDirectory: "/workspace", messages })
    expect({ text: readableText(messages[0]!), paths: files.session.map(item => item.path) }).toEqual({
      text: "[Public notes](notes/readme.md)\n\nGenerated image: crane.png", paths: ["/workspace/notes/readme.md"],
    })
  }
})

test("subscription images: a settled save survives Code Mode interruption without repeating it or exposing inputs", () => {
  const invocation = { id: "leaf_save", index: 0, name: "image_gen", tool: "image_gen", status: "completed", input: { operation: "save", savePath: "private-destination" }, structured: { export: "saved" } }
  const result = imageRow({ type: "tool", id: "outer", name: "execute", executed: false, state: { status: "error", input: { code: "private-script" },
    structured: { toolCalls: [invocation, { id: "leaf_read", index: 1, name: "read", tool: "read", status: "error", input: { path: "private-file" } }] }, error: { message: "Interrupted" } } })
  expect(result.html).toContain("Original image saved")
  expect(result.html).toContain("Code Mode did not finish successfully.")
  expect(result.html).toContain("Read")
  expect(result.html).toContain("Failed")
  expect(result.html).not.toMatch(/private-|leaf_read|leaf_save|Download |Attach |Open image /)
})

test("subscription images: interrupted effects and confirmed cancellations are distinct on reopen", () => {
  const direct = imageTool({}, "error")
  const message = "The service restarted while image_gen was running; its effect is unknown and it was not retried."
  const result = imageRow({ ...direct, state: { ...direct.state, error: { type: "aborted", message } } })
  expect(result.html).toContain("Image request interrupted. Check the Session before trying again.")
  expect(result.html).not.toMatch(/Image cancelled|Download |Attach |Open image /)
})

const videoID = `vid_${"a".repeat(32)}`
const clip = {
  jobID: videoID, revision: 2, operation: "generate", model: "omni_flash_1_2", duration: 6, aspectRatio: "16:9", resolution: "720p", audio: true, route: "flow",
  stage: "generating", progress: 29, estimatedCredits: 12,
}
const original = { artifactID: `video:${videoID}:original`, mime: "video/mp4", digest: "d".repeat(64), bytes: 134217728, width: 1280, height: 720, durationMs: 6000, audio: true }
const poster = { artifactID: `video:${videoID}:poster`, mime: "image/jpeg", digest: "b".repeat(64), bytes: 1048576 }
const available = { ...clip, stage: "completed", revision: 4, progress: 100, original, poster, confirmedCredits: 9, export: "failed" }
const videoTool = (video: unknown) => ({ type: "tool", id: "video_call", name: "video_gen", executed: false, state: {
  status: "completed", input: { operation: "generate", prompt: "private-prompt", savePath: "/private/copy.mp4" },
  content: [{ type: "text", text: "[private-link](private/copy.mp4) https://private-link.example/signed" }], structured: { video },
} })
const videoLeaf = (video: unknown, id = "private-leaf", index = 0) => ({ name: "video_gen", tool: "tools.video_gen", status: "completed", id, index, structured: { video } })
const codeVideo = (toolCalls: readonly unknown[]) => ({ ...videoTool(clip), name: "execute", state: {
  ...videoTool(clip).state, input: { code: "private-script" }, structured: { toolCalls },
} })
const privateVideo = /private-|\/private\/|video:vid_|vid_[a-f0-9]{32}|d{64}|b{64}|data:video|https?:\/\/private-link/

test("subscription videos: an idle Session shows the real background stage, setting, credit estimate and job cancellation", () => {
  const row = imageRow(videoTool(clip))
  expect(labels(row.html)).toContain("Video job")
  for (const text of ["Generating", "29%", "Google Flow", "Omni Flash 1.2", "6 s", "16:9", "720p", "Audio on", "12 credits estimated", "Cancel video job"]) expect(row.html).toContain(text)
  expect(row.html).not.toMatch(/finished without writing an answer|Stop this step|Download original|Play video|credits confirmed/)
  expect(`${row.html} ${row.copy}`).not.toMatch(privateVideo)
  expect(row.copy).toContain("Generating")
})

test("subscription videos: preflight progress is real and remains distinct from provider confirmation", () => {
  const data = { sessionID: "ses_a", assistantMessageID: "msg_video", callID: "video_call" }
  const called = applySessionEvent(createSessionView("ses_a"), { type: "session.tool.called", data: { ...data, name: "video_gen", executed: false, input: videoTool(clip).state.input } }, 1)
  const prepared = applySessionEvent(called, { type: "session.tool.progress", data: { ...data, structured: { video: { ...clip, stage: "preparing", progress: undefined, estimatedCredits: 0 } } } }, 2)
  const html = turnRows(prepared.messages)[0]!
  for (const value of ["Preparing", "Omni Flash 1.2", "0 credits estimated", "720p", "16:9", "6 s"]) expect(html).toContain(value)
  expect(html).not.toMatch(/\d+%|credits confirmed|private-|Play video/)
  for (const stage of ["queued", "submitting", "downloading", "verifying", "paused"]) {
    const state = imageRow(videoTool({ ...clip, stage, progress: undefined, estimatedCredits: undefined }))
    expect(state.html.toLowerCase()).toContain(stage)
    expect(state.html).not.toMatch(/\d+%|0 credits|Download original/)
    if (stage === "paused") expect(state.html).toContain("Resume")
  }
})

test("subscription videos: Code Mode preflight accepts only its own named progress without exposing code or provisional originals", () => {
  const data = { sessionID: "ses_a", assistantMessageID: "msg_video", callID: "video_outer" }
  const called = applySessionEvent(createSessionView("ses_a"), { type: "session.tool.called", data: { ...data, name: "execute", executed: false, input: { code: "private-script" } } }, 1)
  const progress = (leaf: unknown) => applySessionEvent(called, { type: "session.tool.progress", data: { ...data,
    structured: { toolCalls: [leaf] }, content: [{ type: "text", text: "private-message: 999 credits" }] } }, 2)
  const nested = { ...videoLeaf({ ...clip, stage: "preparing", progress: undefined }), status: "running" }
  const html = turnRows(progress(nested).messages)[0]!
  expect(html).toContain("Preparing")
  expect(html).toContain("12 credits estimated")
  expect(html).not.toMatch(/private-|999|Download original|Play video/)
  for (const call of [{ ...nested, tool: "fake" }, { ...nested, id: "" }, { ...nested, index: -1 }, { ...nested, structured: { video: available } }]) {
    const result = turnRows(progress(call).messages)[0]!
    expect(result).toContain("Video result unavailable")
    expect(result).not.toMatch(/private-|999|Download original|Play video|Cancel video job/)
  }
  const unnamed = applySessionEvent(called, { type: "session.tool.progress", data: { ...data,
    structured: nested.structured, content: [{ type: "text", text: "private-message: 999 credits" }] } }, 3)
  expect(turnRows(unnamed.messages)[0]).not.toMatch(/private-|999|12 credits estimated|Cancel video job/)
})

test("subscription videos: completed and failed export stay separate, while unsupported Veo actions stay absent", () => {
  for (const model of ["omni_flash_1_2", "veo_3_1_lite"]) {
    const html = imageRow(videoTool({ ...available, model })).html
    for (const value of ["Completed", "1280 × 720", "128.0 MiB", "9 credits confirmed", "12 credits estimated", "Play video", "Download original", "Save", "Couldn’t save the copy"]) expect(html).toContain(value)
    expect(html.includes("Edit video")).toBe(model === "omni_flash_1_2")
    expect(html.includes("Extend video")).toBe(model === "omni_flash_1_2")
    expect(html).not.toMatch(privateVideo)
    expect(html).not.toMatch(/Cancel video job|Show MCP App|autoplay|href="https:/)
  }
})

test("subscription videos: repeated direct and nested status receipts update one job and ordered distinct children survive an outer failure", () => {
  const chained = { ...clip, jobID: `vid_${"c".repeat(32)}`, operation: "extend", duration: 3, parentJobID: clip.jobID, stage: "queued", progress: undefined }
  const nested = codeVideo([videoLeaf(available), videoLeaf(available), videoLeaf(chained, "private-second", 1),
    { id: "private-image", index: 2, name: "image_gen", tool: "image_gen", status: "completed", structured: { image: generated() } },
    { id: "private-read", index: 3, name: "read", tool: "read", status: "error", input: { path: "private-file" } }])
  const messages = readMessageList({ data: [videoTool(clip), { ...nested, id: "outer_call", state: { ...nested.state, status: "error", error: { message: "private-error" } } }].map((part, index) => ({
    id: `msg_v${index}`, type: "assistant", content: [part], finish: "stop", time: { created: 1 + index * 2, completed: 2 + index * 2 },
  })) })
  const html = turnRows(messages).join(" ")
  expect(labels(html).filter(value => value === "Video job")).toHaveLength(2)
  expect(labels(html)).toContain("Generated image: crane.png")
  expect(html).toContain("Completed")
  expect(html).toContain("+3 s")
  expect(html).toContain("Queued")
  expect(html).toContain("Code Mode did not finish successfully.")
  expect(html).toContain("Failed")
  expect(html).not.toMatch(privateVideo)
})

test("subscription videos: unsafe or provisional media never authorizes a read, playback, draft or download", () => {
  const invalid = [undefined, {}, { ...clip, route: "acp" }, { ...clip, jobID: "vid_forged" }, { ...clip, revision: 0 }, { ...clip, model: "private-model" },
    { ...clip, aspectRatio: "1:1" }, { ...clip, operation: "cancel" }, { ...clip, duration: 16 }, { ...clip, duration: 3.5 }, { ...clip, progress: 101 },
    { ...clip, estimatedCredits: -1 }, { ...clip, audio: "true" }, { ...clip, stage: "external" }, { ...clip, original }, { ...clip, poster },
    { ...clip, model: "veo_3_1_lite", operation: "edit" }, { ...clip, model: "veo_3_1_lite", operation: "reference" }, { ...clip, operation: "extend", duration: 11 },
    { ...available, original: undefined }, { ...available, poster: { ...poster, bytes: poster.bytes + 1 } }, { ...available, poster: { ...poster, artifactID: original.artifactID } },
    ...[{ bytes: 0 }, { bytes: original.bytes + 1 }, { height: 0 }, { width: -1 }, { durationMs: 0 }, { audio: "yes" }, { digest: "0" }, { mime: "text/html" },
      { artifactID: "data:video/mp4;base64,private-link" }, { artifactID: `video:vid_${"b".repeat(32)}:original` }].map(change => ({ ...available, original: { ...original, ...change } }))]
  const direct = videoTool(available)
  for (const tool of [...invalid.map(videoTool), { ...direct, executed: true }, { ...direct, executed: undefined },
    { ...direct, state: { ...direct.state, status: "running" } }, { ...codeVideo([videoLeaf(available)]), executed: true },
    codeVideo([{ ...videoLeaf(available), tool: "other" }]), codeVideo([{ ...videoLeaf(available), status: "unknown" }])]) {
    const result = imageRow(tool)
    expect(result.html).toContain("Video result unavailable")
    expect(result.html).not.toMatch(/Play video|Download original|Save video|Cancel video job|Show MCP App|<video/)
    expect(`${result.html} ${result.copy}`).not.toMatch(privateVideo)
  }
  expect(imageRow({ ...direct, name: "read" }).html).toContain("Read file")
})

test("subscription videos: a lost response, stopped work and a failed upload never suggest a new submission", () => {
  for (const [stage, message] of [["uncertain", "Submission uncertain"], ["interrupted", "Interrupted"], ["cancelled", "Cancelled"], ["failed", "Failed"]]) {
    const result = imageRow(videoTool({ ...clip, stage, code: "private-error", remoteMayContinue: true }))
    expect(result.html).toContain(message!)
    expect(result.html).toContain("Flow may still be working and may use credits")
    expect(result.html).not.toMatch(/Play video|Download original|Try again|Regenerate|private-|Cancel video job/)
  }
  const tool = videoTool(undefined)
  for (const [message, label] of [["Flow quota exhausted: private-error", "quota"], ["its effect is unknown and it was not retried", "interrupted"], ["Upload denied: private-file", "refused"]] as const) {
    const result = imageRow({ ...tool, state: { ...tool.state, status: "error", error: { message } } })
    expect(result.html.toLowerCase()).toContain(label)
    expect(result.html).not.toMatch(/private-|Play video|Cancel video job/)
  }
})

test("subscription videos: copy, history, Files, Board and Timeline evidence omit raw prompts, paths and script receipts", () => {
  for (const tool of [videoTool(available), codeVideo([videoLeaf(available)])]) {
    const messages = readMessageList({ data: [{ type: "assistant", id: "msg_video", content: [tool], finish: "stop", time: { created: 2, completed: 4 } }] })
    const units = promptUnits(messages)
    const view = { ...createSessionView("ses_a"), messages }
    const nodes = swimlanes({ messages, units, tasks: [], changes: [], gates: [] }).nodes
    const entry = evidenceHistory(view, nodes).find(item => item.node.kind === "tool")
    const files = collectSessionArtifacts({ sessionID: "ses_a", sessionDirectory: "/workspace", messages })
    expect(responseReason(units[0]!)).toBeUndefined()
    expect(files.session).toEqual([])
    expect(entry?.tool).toBeUndefined()
    for (const text of [entry?.output, readableText(messages[0]!), messageCopyText(messages[0]!), units[0]?.recent[0]?.summary]) {
      expect(text).toContain("Completed")
      expect(text).not.toMatch(privateVideo)
    }
  }
})

const plan = ["**Staged rollout**", "", "```ycoding-ui", JSON.stringify({
  v: 2, op: "create", id: "rollout", kind: "simulator", title: "Team rollout", fallback: "120 people over 7 days",
  inputs: [{ id: "people", type: "slider", label: "People", min: 10, max: 500, step: 10, default: 120 }],
  nodes: [], views: [{ id: "vals", type: "values", items: ["people"] }],
}), "```"].join("\n")
const previewRow = (content: readonly unknown[], shortened: boolean) => ({
  type: "assistant", id: "msg_reply", time: { created: 2, completed: 5 }, agent: "build", finish: "stop",
  metadata: { "ycoding.shortened": shortened }, content,
})
const rollout = [
  { type: "tool", id: "call_check", name: "shell", state: { status: "completed", input: {}, content: [], structured: { exit: 0 } } },
  { type: "text", phase: "final_answer", text: plan },
]

test("shortened assistant keeps Markdown and a route to the original, not controls from a complete-looking fence", () => {
  const complete = readSnapshot({ messages: [previewRow(rollout, false)] })!.messages
  expect(turnRows(complete)[0]).toContain('data-block="rollout"')
  const cached = new WeakMap<object, RemoteMessageView>()
  const row = previewRow(rollout, true)
  for (const oversized of [[], [row.id]]) {
    const messages = readSnapshot({ messages: [row], oversized }, cached)!.messages
    const html = turnRows(messages)[0]!
    expect(html).toContain("<strong>Staged rollout</strong>")
    expect(html).not.toContain('data-block="rollout"')
    expect(html).not.toContain('aria-label="Reply reactions"')
    expect(html).toMatch(/shortened/i)
    expect(html).toContain("Read the whole message in parts")
    expect(html).not.toContain(noAnswer)
    expect(messageCopyText(messages[0]!)).toBe(plan)
  }
})

test("shortened assistant cannot become a Board, Timeline, evidence or follow-up target", () => {
  for (const shortened of [false, true]) {
    const messages = readSnapshot({ messages: [previewRow(rollout, shortened)] })!.messages
    const view = { ...createSessionView("ses_a"), messages }
    const units = promptUnits(messages)
    expect(units[0]?.shells.map(part => part.id)).toEqual(["call_check"])
    expect(answerText(view, "msg_reply", 0)).toBe(shortened ? undefined : plan)
    expect(units[0]?.final?.text).toBe(shortened ? undefined : plan)
    expect(units[0]?.partial?.text).toBe(shortened ? plan : undefined)
    if (shortened) expect(responseReason(units[0]!)).toMatch(/shortened/i)
    const nodes = swimlanes({ messages, units, gates: [], tasks: [], changes: [] }).nodes
    const reply = evidenceHistory(view, nodes).find(item => item.node.kind === "reply")!
    expect(reply.node.summary).toContain("Staged rollout")
    expect(reply.node.answer?.text).toBe(shortened ? undefined : plan)
    expect(reply.answer?.text).toBe(shortened ? undefined : plan)
    if (shortened) expect(evidenceReference(reply)).toBeUndefined()
  }
})

test("shortened excerpts keep phases and tool outcomes without private, actionable or raw tool content", () => {
  const row = previewRow([
    { type: "text", text: "First", phase: "commentary" },
    { type: "reasoning", text: "Private notes" },
    { type: "tool", id: "call_check", name: "shell", state: { status: "completed", input: { command: "secret argument" },
      structured: { exit: 0, result: "raw result" }, content: [{ type: "text", text: "raw output" }] } },
    { type: "text", text: "**Done**", phase: "final_answer" },
  ], true)
  const snapshot = readSnapshot({ messages: [row], headToken: "unsafe" })!
  expect(snapshot.headToken).toBeUndefined()
  expect(snapshot.messages[0]).toMatchObject({ parts: [
    { kind: "text", ordinal: 0, text: "First", phase: "commentary" },
    { kind: "tool", name: "shell", callID: "call_check", status: "completed", structured: { exit: 0 } },
    { kind: "text", ordinal: 1, text: "**Done**", phase: "final_answer" },
  ] })
  const view = { ...createSessionView("ses_a"), messages: snapshot.messages }
  const live = applySessionEvent(view, { type: "session.tool.success", data: { assistantMessageID: row.id,
    callID: "call_check", input: { command: "late argument" }, content: [{ type: "text", text: "late output" }] } }, 6)
  const html = turnRows(live.messages)[0]!
  expect(html).toMatch(/First[\s\S]*<strong>Done<\/strong>/)
  expect(JSON.stringify([snapshot.messages, live.messages, html])).not.toMatch(/Private notes|secret argument|raw result|raw output|late argument|late output/)
})

test("shortened Markdown cannot open links, export a table or code, discover artifacts or reveal shell output", () => {
  const text = ["**Result** [report](./reports/summary.html) [site](https://example.org)", "", "|A|B|", "|-|-|", "|1|2|", "", "```sh", "echo example", "```"].join("\n")
  const content = [
    { type: "tool", id: "call_check", name: "shell", state: { status: "completed", input: {}, structured: { shellID: "sh_check", exit: 0 }, content: [] } },
    { type: "text", text, phase: "final_answer" },
  ]
  for (const shortened of [true, false]) {
    const messages = readSnapshot({ messages: [previewRow(content, shortened)] })!.messages
    const html = turnRows(messages)[0]!
    expect(html).toContain("<strong>Result</strong>")
    expect(html).toContain("report")
    expect(html).toContain("site")
    expect(html).toContain("<table")
    expect(html).toContain("<code")
    const controls = ['data-file-ref=', 'href="https://example.org/', 'aria-label="Copy table"', 'aria-label="Copy code"', 'aria-label="Wrap lines"']
    expect(controls.filter(key => html.includes(key))).toEqual(shortened ? [] : controls)
    const artifacts = collectSessionArtifacts({ sessionID: "ses_a", sessionDirectory: "/workspace/ycoding", messages })
    expect(artifacts.session.map(item => item.path)).toEqual(shortened ? [] : ["/workspace/ycoding/reports/summary.html"])
    const view = { ...createSessionView("ses_a"), messages }
    const nodes = swimlanes({ messages, units: promptUnits(messages), gates: [], tasks: [], changes: [] }).nodes
    const tool = evidenceHistory(view, nodes).find(item => item.node.id === "tool:call_check")!
    expect(tool.exit).toBe(0)
    expect(tool.shellID).toBe(shortened ? undefined : "sh_check")
    if (shortened) expect(evidenceReference(tool)).toBeUndefined()
  }
})

test("shortened assistant with no visible text is readable, not a silent model response", () => {
  for (const finish of ["stop", "tool-calls"]) {
    const messages = readSnapshot({ messages: [{ ...previewRow([], true), finish }] })!.messages
    expect(unansweredID(messages, false)).toBeUndefined()
    expect(transcriptRows(messages, []).map(row => row.id)).toEqual(["msg_reply"])
    const html = turnRows(messages)[0]!
    expect(html).toContain("Read the whole message in parts")
    expect(html).not.toContain(noAnswer)
    expect(responseReason(promptUnits(messages)[0]!)).toMatch(/shortened/i)
  }
})

test("shortened assistant with only an oversized ID never treats a flattened tool log as authored Markdown", () => {
  const row = { ...previewRow([{ type: "text", text: "shell __file__\n" + plan }], false), metadata: {} }
  const cached = new WeakMap<object, RemoteMessageView>()
  for (const oversized of [[], [row.id], []]) {
    const messages = readSnapshot({ messages: [row], oversized }, cached)!.messages
    const html = turnRows(messages)[0]!
    expect(html.includes('data-block="rollout"')).toBe(!oversized.length)
    expect(html.includes("<strong>file</strong>")).toBe(!oversized.length)
    expect(answerText({ ...createSessionView("ses_a"), messages }, row.id, 0)).toBe(oversized.length ? undefined : "shell __file__\n" + plan)
  }
})
