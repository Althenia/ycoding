import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "./context"
import { actionableDecisions } from "./decision-dock"
import { createRemoteHttp } from "./http"
import { createSessionView } from "./projection"
import { createRemoteStore } from "./store"
import { ReviewItemCard } from "./ui/review-box"
import { ComposerStatus } from "./ui/status-bar"
import { SubagentBar } from "./ui/subagent-bar"
import { fixtureSession } from "../../test/wire-peer"
import { storeTracksFixture } from "../../test/tracks-store"

const recoveryText =
  "The service restarted while these tool calls were running: shell. Their effects are unknown and they were not retried. Await a Continue or Stop decision through the review box."

describe("recovery review and control priority parity", () => {
  test("restart recovery review settles via session.review.decide without free-text subagent question", async () => {
    const decided: unknown[] = []
    const f = storeTracksFixture({
      respond: (request, dispatch, peer) => {
        if (request.operation === "session.review.list") {
          peer.result(dispatch, {
            data: [
              {
                itemID: "rvw_restart_1",
                sessionID: "ses_child",
                rootSessionID: "ses_a",
                sessionTitle: "Child task",
                created: 10,
                reason: "restart",
                kind: "recovery",
                origin: { questionID: "qst_restart" },
                payload: { type: "recovery", tools: [{ messageID: "msg_1", callID: "call_1", name: "shell" }] },
              },
            ],
          })
          return true
        }
        if (request.operation === "session.subagent.list") {
          peer.result(dispatch, {
            data: [
              {
                sessionID: "ses_child",
                parentID: "ses_a",
                description: "Child task",
                agent: "build",
                state: "waiting",
                revision: 1,
                time: { created: 1, updated: 11 },
                question: { id: "qst_restart", text: recoveryText },
              },
            ],
          })
          return true
        }
        if (request.operation === "session.review.decide") {
          decided.push(request)
          peer.result(dispatch, { data: {} })
          return true
        }
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      const selecting = f.store.selectSession("ses_a")
      await f.advance(0)
      await selecting

      const queue = actionableDecisions({ view: f.store.state().view, team: f.store.state().team, activeSessionID: "ses_a" })
      expect(queue).toHaveLength(1)
      expect(queue[0]?.kind).toBe("recovery")

      const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
      Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
      const cardHtml = (() => {
        try {
          return renderToString(() => (
            <RemoteProvider createStore={() => ({ ...f.store, load: async () => {} })}>
              <ReviewItemCard item={() => queue[0]!.source === "review" ? queue[0]!.item : (() => { throw new Error("expected review") })()} onOpenSession={() => {}} />
            </RemoteProvider>
          ))
        } finally {
          if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
          else Reflect.deleteProperty(globalThis, "window")
        }
      })()
      expect(cardHtml).toContain("Restart recovery")
      expect(cardHtml).toContain(">Continue<")
      expect(cardHtml).toContain(">Stop<")
      expect(cardHtml).not.toContain("<textarea")
      expect(cardHtml).not.toContain("Subagent question")

      const ok = await f.store.decideReview("rvw_restart_1", { kind: "recovery", choice: "continue" })
      expect(ok).toBe(true)
      expect(decided).toEqual([
        expect.objectContaining({
          operation: "session.review.decide",
          input: { itemID: "rvw_restart_1", decision: { kind: "recovery", choice: "continue" } },
        }),
      ])
    } finally {
      f.cleanup()
    }
  })

  test("deleteSession, interrupt, setAutonomous, and setExecution run immediately with pending state, unblocked by streaming or ordinary reads, and report failures clearly", async () => {
    const heldReads: { readonly resolve: () => void }[] = []
    let failMode: "none" | "failed" = "none"
    const f = storeTracksFixture({
      respond: (request, dispatch, peer) => {
        if (request.operation === "workspace.list" && request.input?.sessionsOnly === true) {
          peer.result(dispatch, { data: [{ id: "wsp_work", projectID: "prj_fixture", directory: "/work", name: "Work" }] })
          return true
        }
        if (request.operation === "session.list" && request.input?.workspace === "wsp_work") {
          const page = { data: { data: [fixtureSession("ses_a"), fixtureSession("ses_b")], cursor: {} } }
          if (request.input.search === "stall") {
            heldReads.push({ resolve: () => peer.result(dispatch, page) })
            return true
          }
          peer.result(dispatch, page)
          return true
        }
        if (request.operation === "session.autonomy.set") {
          if (request.input && "execution" in request.input) {
            if (failMode === "failed") {
              peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "unavailable", ref: "fixture", message: "Sandbox toggle failed" })
              return true
            }
            const execution = String(request.input.execution)
            peer.result(dispatch, {
              data: {
                permissions: "manual",
                guardrails: "manual",
                answers: "manual",
                execution,
                mode: "normal",
                revision: 2,
                effective: { permissions: "manual", guardrails: "manual", answers: "manual", execution, deferred: false, inherited: {}, guardrailsEnabled: true },
              },
            })
            return true
          }
          heldReads.push({
            resolve: () => peer.result(dispatch, {
              data: {
                permissions: "auto",
                guardrails: "auto",
                answers: "auto",
                execution: "sandboxed",
                mode: "normal",
                revision: 3,
                effective: { permissions: "auto", guardrails: "auto", answers: "auto", execution: "sandboxed", deferred: false, inherited: {}, guardrailsEnabled: true },
              },
            }),
          })
          return true
        }
        if (request.operation === "session.interrupt") {
          if (failMode === "failed") {
            peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "unavailable", ref: "fixture", message: "Interrupt rejected" })
            return true
          }
          peer.result(dispatch, { data: {} })
          return true
        }
        if (request.operation === "session.remove") {
          if (failMode === "failed") {
            peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "unavailable", ref: "fixture", message: "Session store unavailable" })
            return true
          }
          peer.result(dispatch, { data: {} })
          return true
        }
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      const selecting = f.store.selectSession("ses_a")
      await f.advance(0)
      await selecting
      f.store.container.setState((current) => ({
        ...current,
        view: {
          ...current.view!,
          status: "running",
          autonomy: { mode: "normal", permissions: "manual", guardrails: "manual", answers: "manual", execution: "sandboxed", revision: 1 },
        },
      }))
      f.store.searchSessions("stall")
      await f.advance(250)
      expect(heldReads).toHaveLength(1)
      expect(f.store.state().sessionRowsStale).toBe(true)

      const autoPromise = f.store.setAutonomous({ permissions: "auto", guardrails: "auto", answers: "auto" })
      expect(f.store.state().mutations.some((m) => m.kind === "autonomy" && m.state === "sending" && m.input.permissions === "auto")).toBe(true)

      const execPromise = f.store.setExecution("full_access")
      expect(f.store.state().mutations.some((m) => m.kind === "autonomy" && m.state === "sending" && m.input.execution === "full_access")).toBe(true)
      await f.advance(0)
      expect(await execPromise).toBe(true)
      expect(f.store.state().view?.autonomy?.effective?.execution ?? f.store.state().view?.autonomy?.execution).toBe("full_access")

      for (const item of heldReads.splice(0)) item.resolve()
      await f.advance(0)
      expect(await autoPromise).toBe(true)

      const interruptPromise = f.store.interrupt("ses_a")
      expect(f.store.state().mutations.some((m) => m.kind === "interrupt" && m.state === "sending" && m.sessionID === "ses_a")).toBe(true)
      await f.advance(0)
      await interruptPromise

      failMode = "failed"
      const failedInterrupt = f.store.interrupt("ses_a")
      await f.advance(0)
      await failedInterrupt
      expect(f.store.state().mutationToasts?.find((toast) => toast.label === "Interrupt")).toMatchObject({
        label: "Interrupt",
        state: "failed",
        detail: expect.stringContaining("Interrupt rejected"),
      })

      failMode = "none"
      const deletePromise = f.store.deleteSession("ses_b")
      expect(f.store.state().mutations.some((m) => m.kind === "remove" && m.state === "sending" && m.sessionID === "ses_b")).toBe(true)
      await f.advance(0)
      expect(await deletePromise).toEqual({ status: "ok", message: "" })
      expect(f.store.state().sessions.some((s) => s.id === "ses_b")).toBe(false)

      failMode = "failed"
      const listedBefore = f.store.state().sessions.map(row => row.id)
      const failedDelete = f.store.deleteSession("ses_a")
      const pending = f.store.state().hiddenSessionIDs
      await f.advance(0)
      expect(await failedDelete).toEqual({ status: "failed", message: "Delete Session: Session store unavailable" })
      expect(pending).toContain("ses_a")
      expect(f.store.state().hiddenSessionIDs).not.toContain("ses_a")
      expect(f.store.state().sessions.map(row => row.id)).toEqual(listedBefore)
      expect(f.store.state().mutationToasts?.some((toast) => toast.label === "Delete Session" && toast.state === "failed" && toast.detail?.includes("Session store unavailable"))).toBe(true)
    } finally {
      f.cleanup()
    }
  })

  test("ComposerStatus shows immediate pending state for execution mode toggle and SubagentBar hides restart recovery prompt", () => {
    const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
    Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" }, matchMedia: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }) } })
    const store = createRemoteStore({ http: createRemoteHttp(), createTransport: () => { throw new Error("must not connect") } })
    try {
      store.container.setState((current) => ({
        ...current,
        activeSessionID: "ses_a",
        connection: { kind: "connected", deviceName: "Fixture" },
        transport: { kind: "open" },
        view: {
          ...createSessionView("ses_a"),
          autonomy: { mode: "normal", permissions: "manual", guardrails: "manual", answers: "manual", execution: "sandboxed", revision: 1 },
        },
        mutations: [
          {
            id: "autonomy_settings_1",
            kind: "autonomy",
            label: "Full Access",
            state: "sending",
            sessionID: "ses_a",
            operation: "session.autonomy.set",
            input: { execution: "full_access" },
          },
        ],
      }))
      const statusHtml = renderToString(() => (
        <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
          <ComposerStatus onCycleApproval={() => {}} />
        </RemoteProvider>
      ))
      expect(statusHtml).toContain("session-status__execution-trigger")
      expect(statusHtml).toContain('aria-busy="true"')
      expect(statusHtml).toContain("Updating execution…")

      const subagentHtml = renderToString(() => (
        <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
          <SubagentBar
            sessionID="ses_child"
            parentTitle="Root"
            status="waiting"
            question={undefined}
            onMain={() => {}}
            onPrevious={() => {}}
            onNext={() => {}}
          />
        </RemoteProvider>
      ))
      expect(subagentHtml).not.toContain("<textarea")
    } finally {
      store.dispose()
      if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
      else Reflect.deleteProperty(globalThis, "window")
    }
  })

  test("MiniComposer handles Escape to interrupt when running without open suggestions or predictions", async () => {
    const composerSource = await Bun.file(new URL("./ui/composer.tsx", import.meta.url)).text()
    const shellSource = await Bun.file(new URL("./ui/shell.tsx", import.meta.url)).text()
    expect(composerSource).toContain("props.onInterrupt")
    expect(composerSource).toMatch(/event\.key === "Escape"[\s\S]*props\.running[\s\S]*props\.onInterrupt/)
    expect(shellSource).toContain("remote.store.interrupt(")
    expect(shellSource).toContain("<SessionManageActions")
    expect(await Bun.file(new URL("./ui/session-actions.tsx", import.meta.url)).text()).toContain("remote.store.deleteSession(")
  })
})
