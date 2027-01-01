import { expect, test } from "bun:test"
import type { JSX } from "solid-js"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createSessionView } from "../projection"
import { createRemoteStore, type RemoteStoreState } from "../store"
import { AtelierViewTabs } from "./board"
import { FocusActivity } from "./focus-activity"
import { FocusContext } from "./focus-context"
import { FocusReview } from "./focus-review"
import { ModelControl } from "./model-control"
import { SessionBoard } from "./session-board"
import { createReadingRoom, ReaderPanels, ReaderSwitch } from "./reading-room"
import { createAtelierView } from "./atelier-view"
import { readInteractionStatus } from "../interaction-control"

const source = (name: string) => Bun.file(new URL(name, import.meta.url)).text()

test("the selected shell shares one evidence desk across the reader, live transcript and resident composer", async () => {
  const shell = await source("shell.tsx")
  expect(shell.match(/createReadingRoom\(/g)).toHaveLength(1)
  const frames = shell.split("<EvidenceContext.Provider value={reader.evidence}>").slice(1).map(body => body.split("</EvidenceContext.Provider>")[0])
  expect(frames).toHaveLength(2)
  const wide = frames.find(frame => frame?.includes("<ReaderPanels room={reader}"))
  expect(wide).toContain("<ReaderPanels room={reader}")
  expect(wide).toContain("<ConversationView reader={reader}")
  expect(wide).toMatch(/preserve class="composer-resident">\s*<Composer\s/)
  const phone = frames.find(frame => frame?.includes("<PhoneWorkspace "))
  expect(phone).toContain("reader={reader}")
  const workspace = await source("phone/workspace.tsx")
  expect(workspace).toContain("<Composer phone={options}")
  expect(workspace).toContain("<NewSessionComposer phone={options}")
  expect(shell.match(/aria-label="Activity"/g)).toHaveLength(2)
})

function withRemote(render: () => JSX.Element, state?: Partial<RemoteStoreState>): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("Rendering must not connect") } })
  try {
    store.container.setState(current => ({ ...current, activeSessionID: "ses_a", history: { status: "idle", before: "earlier" },
      view: { ...createSessionView("ses_a"), status: "running", messages: [
        { kind: "user", id: "u1", text: "Review chart", state: "consumed", created: 1, attachments: [{ name: "chart.png", mime: "image/png", bytes: 9, digest: "sha256:abc" }] },
        { kind: "assistant", id: "a1", created: 2, completed: 3, parts: [{ kind: "text", text: "Reviewed", ordinal: 0 }] },
        { kind: "user", id: "u2", text: "Check next", state: "consumed", created: 4 },
      ] }, ...state,
    }))
    return renderToString(() => <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>{render()}</RemoteProvider>)
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

const board = (mode: "board" | "timeline", state?: Partial<RemoteStoreState>) => withRemote(() => {
  const atelier = createAtelierView(() => false, null)
  atelier.set(mode)
  const reader = createReadingRoom(atelier, () => true, () => false)
  return <SessionBoard reader={reader} mode={mode} sessionID="ses_a" zoom={1} onZoom={() => {}} scrollTop={() => undefined}
    decisions={[]} renderDecision={() => null} onOpenUnit={() => {}} onOpenSession={() => {}} onOpenTeam={() => {}} onReturned={() => {}} />
}, state)

test("Board shows the last partial followed by its failure once, without a fabricated reply or prior progress", () => {
  const view = { ...createSessionView("ses_a"), status: "failed", lastError: { code: "provider", message: "Stream ended early" }, messages: [
    { kind: "user", id: "u", text: "Find the total", state: "consumed", created: 1 },
    { kind: "assistant", id: "a1", created: 2, completed: 3, parts: [{ kind: "text", text: "Checking", phase: "commentary", ordinal: 0 }] },
    { kind: "assistant", id: "a2", created: 4, completed: 5, parts: [{ kind: "text", text: "Subtotal 17", phase: "final_answer", ordinal: 0 }], error: "Stream ended early" },
  ] } as const
  const failed = board("board", { view })
  expect(failed).toMatch(/Working result[\s\S]*Subtotal 17[\s\S]*Stream ended early/)
  expect(failed.match(/Stream ended early/g)).toHaveLength(1)
  expect(failed.match(/Subtotal 17/g)).toHaveLength(1)
  expect(failed).not.toContain("No answer reported")
  expect(failed).not.toContain("Checking")
  const onlyFailure = board("board", { view: { ...view, messages: view.messages.slice(0, 2) } })
  expect(onlyFailure.match(/Stream ended early/g)).toHaveLength(1)
  expect(onlyFailure).not.toContain("Checking")
  const interrupted = board("board", { view: { ...view, status: "interrupted", messages: [
    view.messages[0], { ...view.messages[2], error: "User cancelled" },
  ] } })
  expect(interrupted).toMatch(/Working result[\s\S]*Interrupted[\s\S]*Subtotal 17[\s\S]*User cancelled/)
  expect(interrupted).not.toContain("Stream ended early")
  const next = board("board", { view: { ...view, status: "running", messages: [...view.messages,
    { kind: "user", id: "u2", text: "Try again", state: "consumed", created: 6 },
  ] } })
  expect(next).toMatch(/data-sheet-id="agent:u"[\s\S]*Subtotal 17[\s\S]*Stream ended early/)
  expect(next.match(/Stream ended early/g)).toHaveLength(1)
  const recovered = board("board", { view: { ...view, status: "idle", messages: [...view.messages,
    { kind: "assistant", id: "a3", created: 6, completed: 7, parts: [{ kind: "text", text: "Total 23", ordinal: 0 }] },
  ] } })
  expect(recovered.match(/Total 23/g)).toHaveLength(1)
  expect(recovered).not.toContain("Stream ended early")
  expect(recovered).not.toContain("Subtotal 17")
})

test("a failed check beside a successful retry has its own inspection target on the Board", () => {
  const html = withRemote(() => {
    const atelier = createAtelierView(() => false, null)
    const reader = createReadingRoom(atelier, () => true, () => false)
    return <SessionBoard reader={reader} mode="board" sessionID="ses_a" zoom={1} onZoom={() => {}} scrollTop={() => undefined}
      decisions={[]} renderDecision={() => null} onOpenUnit={() => {}} onOpenSession={() => {}} onOpenTeam={() => {}} onReturned={() => {}} />
  }, { activeDeviceID: "machine", view: { ...createSessionView("ses_a"), messages: [
    { kind: "user", id: "p", text: "Check selection", state: "consumed", created: 1 },
    { kind: "assistant", id: "a", created: 2, completed: 8, parts: [
      { kind: "tool", name: "shell", callID: "first", status: "completed", input: { command: "bun test selection.test.ts" }, structured: { exit: 1 }, content: [], started: 3, completed: 4 },
      { kind: "tool", name: "shell", callID: "retry", status: "completed", input: { command: "bun test selection.test.ts" }, structured: { exit: 0 }, content: [], started: 5, completed: 6 },
    ] },
  ] } })
  expect(html).toContain("exit 1")
  expect(html).toContain("exit 0")
  expect(html.match(/data-attempt="[^"]+"/g)).toEqual(['data-attempt="tool:first"', 'data-attempt="tool:retry"'])
  expect(html).not.toContain("selection.test.ts")
})

test("Reading Room exposes only closed view-specific panels and one phone disclosure without mounting either pane", () => {
  const render = (mode: "focus" | "timeline", phone: boolean) => withRemote(() => {
    const atelier = createAtelierView(() => phone, null)
    atelier.set(mode)
    const room = createReadingRoom(atelier, () => true, () => phone)
    return <><ReaderSwitch room={room} /><ReaderPanels room={room} sessions={() => "Session list"} newChat={() => "New chat"} /></>
  })
  for (const mode of ["focus", "timeline"] as const) {
    const wide = render(mode, false)
    expect(wide).toMatch(/aria-controls="reader-sessions" aria-expanded="false".*Sessions/)
    expect(wide).toContain(`aria-controls="reader-changes" aria-expanded="false"`)
    expect(wide).toContain(mode === "timeline" ? "Inspector" : "Changes")
    expect(wide).not.toContain("<aside")
    const phone = render(mode, true)
    expect(phone).toContain("Panels")
    expect(phone).not.toContain("reader-switch__options")
    expect(phone).not.toContain("<dialog")
  }
})

test("Focus Changes opens a five-tab right inspector on Changes during reported work", () => {
  const html = withRemote(() => {
    const atelier = createAtelierView(() => false, null)
    atelier.set("focus")
    const room = createReadingRoom(atelier, () => true, () => false)
    return <ReaderPanels room={{ ...room, opened: side => side === "changes" }} sessions={() => "Session list"} newChat={() => "New chat"} />
  })
  expect(html).toContain('id="reader-changes"')
  const tabs = [...html.matchAll(/<button[^>]*role="tab"[^>]*>/g)].map(match => match[0])
  expect(tabs.map(tab => tab.match(/aria-label="([^"]+)"/)?.[1])).toEqual(["Activity", "Review", "Running", "Changes", "Context"])
  expect(tabs.map(tab => tab.includes('aria-selected="true"'))).toEqual([false, false, false, true, false])
  expect(html).toContain('role="tabpanel"')
  expect(html).toContain('class="focus-note" role="status"')
  expect(html).toContain("Captured changes")
  expect(html).not.toContain("Session list")
})

test("Focus distinguishes waiting from execution and excludes finished work from Running", () => {
  const task = { sessionID: "ses_child", parentID: "ses_a", description: "Check index", state: "waiting", revision: 1, updatedAt: 1 } as const
  const team = { rootID: "ses_a", status: "ready", tasks: [task, { ...task, sessionID: "ses_done", description: "Earlier work", state: "completed" }],
    pageLoading: false, shells: [], shellStatus: "ready", sideChats: [], sideChatStatus: "ready", sideChatLoading: false } as const
  const inspect = (running: boolean) => withRemote(() => {
    const atelier = createAtelierView(() => false, null)
    atelier.set("focus")
    const room = createReadingRoom(atelier, () => true, () => false)
    return <ReaderPanels room={{ ...room, opened: side => side === "changes" }} sessions={() => null} newChat={() => null} />
  }, { view: { ...createSessionView("ses_a"), capturedChanges: [] }, team: { ...team, shells: running ? [{ id: "sh_active", ownerID: "ses_a", status: "running", command: "Proof", startedAt: 1 }] : [] } })
  expect(inspect(false)).not.toContain('aria-label="Running"')
  expect(inspect(false)).toContain("No captured changes reported")
  expect(inspect(true)).toContain('aria-label="Running"')
  const live = withRemote(() => <FocusActivity room={createReadingRoom(createAtelierView(() => false, null), () => true, () => false)} running onOutput={() => {}} onOpenSession={() => {}} />, { team })
  expect(live).toContain("Check index")
  expect(live).not.toContain("Earlier work")
})

test("Focus Context separates the measured window, estimates and recorded spend from missing counts", () => {
  const model = { providerID: "synthetic", id: "editor" }
  const contextWindow = { model, used: 230, limit: 1000, breakdown: { system: 10, tools: 20, user: 40, assistant: 20, reasoning: 5, toolCalls: 5, other: 0 } }
  const context = (id: string) => withRemote(() => <FocusContext />, {
    view: { ...createSessionView("ses_a"), contextWindow, model: { ...model, id } },
    sessionUsage: { sessionID: "ses_a", total: { cost: 1.25, costCoverage: { pricedRequests: 1, unpricedRequests: 1 } } },
    todos: [{ content: "Check index", priority: "high", status: "pending" }],
  })
  const current = context("editor")
  expect(current).toContain('aria-valuenow="23"')
  expect(current).toContain("100 estimated input tokens")
  expect(current).toContain("$1.25 recorded")
  expect(current).toContain("1 of 2 requests priced")
  expect(current).toContain("This response did not include cache counts.")
  expect(current).toContain("Check index")
  const stale = context("other")
  expect(stale).toContain("The model changed after the last measurement.")
  expect(stale).not.toContain('role="progressbar"')
  expect(stale).not.toContain("100 estimated input tokens")
})

test("Review never says nothing is waiting while a child approval is pending or its read has not succeeded", () => {
  const render = (view: Partial<ReturnType<typeof createSessionView>>) => withRemote(() => <FocusReview onOpenSession={() => {}} />, {
    view: { ...createSessionView("ses_a"), review: { status: "ready", items: [] }, ...view },
  })
  const pending = render({ requestsStatus: "ready", requests: [{ kind: "guardrail", id: "grq_child", sessionID: "ses_child", rootSessionID: "ses_a", action: "shell", resources: ["rm -rf ../stale-team-output"], reason: "Recursive deletion", askedAt: 1 }] })
  expect(pending).toContain("stale-team-output")
  expect(pending).not.toContain("Nothing waiting on you")
  expect(render({})).not.toContain("Nothing waiting on you")
  const failed = render({ requestsStatus: "error" })
  expect(failed).toContain("Pending approvals could not be loaded")
  expect(failed).not.toContain("Nothing waiting on you")
})

test("Focus Review separates read failure from an empty queue and does not select a decision", () => {
  const render = (status: "ready" | "error") => withRemote(() => <FocusReview onOpenSession={() => {}} />, {
    view: { ...createSessionView("ses_a"), requestsStatus: "ready", review: { status, items: [] } },
  })
  expect(render("ready")).toContain("Nothing waiting on you")
  const failed = render("error")
  expect(failed).toContain("Retry")
  expect(failed).not.toContain("Nothing waiting on you")
  expect(failed).not.toContain("data-decision-key")
})

test("Focus Review counts and presents only the current session family", () => {
  const item = { itemID: "rvw_a", sessionID: "ses_child", rootSessionID: "ses_a", sessionTitle: "Cover", created: 1, reason: "disabled", kind: "permission", action: "Print cover", resources: [] } as const
  const view = { ...createSessionView("ses_a"), review: { status: "ready", items: [item, { ...item, rootSessionID: "ses_other", sessionID: "ses_unrelated", itemID: "rvw_b", sessionTitle: "Separate job" }] } } as const
  const html = withRemote(() => <FocusReview onOpenSession={() => {}} />, { view })
  expect(html).toContain("Cover")
  expect(html).not.toContain("Separate job")
  const panel = withRemote(() => {
    const atelier = createAtelierView(() => false, null)
    atelier.set("focus")
    const room = createReadingRoom(atelier, () => true, () => false)
    return <ReaderPanels room={{ ...room, opened: side => side === "changes" }} sessions={() => null} newChat={() => null} />
  }, { view })
  expect(panel).toContain('aria-description="1 waiting"')
})

test("the Canvas mounts alone: no Timeline view exists in its DOM", () => {
  const html = board("board")
  expect(html).toContain('class="canvas"')
  expect(html).not.toContain("timeline-view")
  expect(html).not.toContain("swimlanes")
})

test("the Timeline mounts alone: no Canvas lanes, zoom or minimap exist in its DOM", () => {
  const html = board("timeline")
  expect(html).toContain("timeline-view")
  expect(html).not.toContain('class="canvas"')
  expect(html).not.toContain("canvas__plane")
  expect(html).not.toContain("board-zoom")
})

test("Board and Timeline keep the managed preview and earlier history action with all prompts in order", () => {
  for (const mode of ["board", "timeline"] as const) {
    const html = board(mode)
    expect(html).toMatch(/Load older history[\s\S]*Review chart[\s\S]*transcript-attachment[\s\S]*Check next/)
    expect(html).not.toContain('class="river"')
  }
  const html = board("timeline")
  expect(html.match(/class="swimlanes__graph"/g)).toHaveLength(1)
  expect(html).toMatch(/event:prompt:u1[\s\S]*event:reply:a1:0[\s\S]*event:prompt:u2/)
})

test("the view tabs are one tablist with the active tab selected, roving focus and a shortcut on every tab", () => {
  const html = renderToString(() => <AtelierViewTabs value="focus" onChange={() => {}} />)
  expect(html).toContain('role="tablist"')
  expect(html).toContain('aria-label="Session view"')
  expect(html.match(/role="tab"/g)).toHaveLength(3)
  expect(html).not.toContain('role="radio"')
  const tabs = [...html.matchAll(/<button[^>]*role="tab"[^>]*>/g)].map((match) => match[0])
  expect(tabs.map((tab) => tab.includes('aria-selected="true"'))).toEqual([false, true, false])
  expect(tabs.map((tab) => tab.includes('tabindex="0"'))).toEqual([false, true, false])
  expect(tabs.map((tab) => /aria-keyshortcuts="Alt\+[123]"/.test(tab))).toEqual([true, true, true])
  expect(tabs.map((tab) => tab.includes('aria-controls="atelier-view-panel"'))).toEqual([false, true, false])
  expect(html).toMatch(/Board[\s\S]*Focus[\s\S]*Timeline/)
})

test("each view tab renders its text label only without decorative icons, in the order Board, Focus, Timeline", () => {
  const html = renderToString(() => <AtelierViewTabs value="board" onChange={() => {}} />)
  const tabs = [...html.matchAll(/<button[^>]*role="tab"[^>]*>([\s\S]*?)<\/button>/g)].map((match) => match[1]!)
  expect(tabs).toHaveLength(3)
  expect(tabs.map((tab) => tab.replace(/<[^>]*>/g, ""))).toEqual(["Board", "Focus", "Timeline"])
  for (const tab of tabs) expect(tab).not.toContain("<svg")
})

test("the shell renders the top bar once, keeps no inert copy of it, and mounts only the active route and view", async () => {
  const shell = await source("./shell.tsx")
  expect(shell.match(/<AtelierTopBar/g)).toHaveLength(1)
  const bar = shell.slice(shell.indexOf("function AtelierTopBar("), shell.indexOf("function useNavigationAttention("))
  expect(bar).not.toContain("inert")
  expect(bar).not.toContain("aria-hidden={")
  expect(shell).not.toContain(".top-bar:not([inert])")
  expect(shell).toContain('<RoutePanel active={!conversationHidden()} class="remote-conversation-view">')
  expect(shell).not.toMatch(/<RoutePanel[^>]*class="remote-conversation-view"[^>]*preserve|<RoutePanel[^>]*preserve[^>]*class="remote-conversation-view"/)
  const conversation = shell.slice(shell.indexOf("function ConversationView("), shell.indexOf("const presentations"))
  expect(conversation).not.toMatch(/\b(hidden|inert)=/)
  expect(conversation).toContain('<Show when={sessionView() === "focus"} fallback={')
})

test("the view tabs and shortcuts are wired from the shell", async () => {
  const shell = await source("./shell.tsx")
  expect(shell).toContain("<AtelierViewTabs value={atelier.view()} onChange={atelier.set} />")
  expect(shell).toContain("runAtelierShortcut(event, atelier.view(), atelier.set, () => plainShortcutBlocked(event.target))")
})

test("the model control shows provider and catalog base name alongside effort and speed", () => {
  const models = [
    { providerID: "provider", providerName: "Studio", id: "base", name: "Atlas", variants: ["high"] },
    { providerID: "provider", providerName: "Studio", id: "express", name: "Express", variants: ["high"], speed: { base: "base", tier: "fast" } },
  ] as const
  const html = renderToString(() => <ModelControl models={models} selected={{ providerID: "provider", id: "express", variant: "high" }} onChange={() => {}} />)
  expect(html).toContain("Studio/Atlas")
  expect(html).toContain('data-tier="fast"')
  expect(html).toContain("High")
})

test("Signal Board exposes the actual resident thread, role headings and a labelled minimap", () => {
  const html = board("board")
  expect(html).toContain('class="canvas__thread"')
  expect(html).toContain("2 prompts")
  expect(html).toMatch(/canvas__lane-head[\s\S]*Prompt[\s\S]*Review chart/)
  expect(html).toContain('class="minimap__caption"')
  expect(html).not.toContain("4 lanes")
})

test("Signal Timeline identifies prompt and reply cards without changing their navigation targets", () => {
  const html = board("timeline")
  expect(html).toMatch(/event:prompt:u1[\s\S]*swimlanes__kind[\s\S]*Prompt[\s\S]*Review chart/)
  expect(html).toMatch(/event:reply:a1:0[\s\S]*swimlanes__kind[\s\S]*Reply[\s\S]*Reviewed/)
})

test("Focus shows the same live control instruction and status that Board anchors, and nothing once control ends", () => {
  const status = readInteractionStatus({
    state: "active", platform: "macos", generation: "cf3aa01e-85ca-42fd-af3a-dd706075cb34", label: "Selected macOS window", control: "show_me", machine: "Build Mac",
    task: { intent: 2, step: "Highlighting Parallel jobs", outcome: "offered", anchor: { messageID: "u1", agent: "zeus" }, pendingDecisions: 0 },
  })
  if (!status) throw new Error("status")
  const room = () => createReadingRoom(createAtelierView(() => false, null), () => true, () => false)
  const live = withRemote(() => <FocusActivity room={room()} running onOutput={() => {}} onOpenSession={() => {}} />, { interaction: { status, revealed: false } })
  expect(live).toContain('aria-labelledby="focus-live-control"')
  expect(live).toContain("macOS control active · Selected macOS window · Show me")
  expect(live).toContain("Controlling Build Mac")
  expect(live).toContain("Step Highlighting Parallel jobs")
  const stopped = readInteractionStatus({ state: "stopped", platform: "macos", generation: "cf3aa01e-85ca-42fd-af3a-dd706075cb34", reason: "stopped", cleanup: "complete" })
  const ended = withRemote(() => <FocusActivity room={room()} running onOutput={() => {}} onOpenSession={() => {}} />, { interaction: { status: stopped!, revealed: false } })
  expect(ended).not.toContain("focus-live-control")
})
