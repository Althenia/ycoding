import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { declarationsWhere, parseStylesheet } from "../styles/css-rules"
import {
  isRemoteSessionActionAuthorized,
  remoteSessionActionAvailability,
  remoteSessionActionOperation,
  remoteSessionActionUnavailableReason,
} from "../../../shared/src/remote/session-actions"
import { RemoteProvider } from "./context"
import { SessionManageActions, SessionManagePanel } from "./ui/session-actions"
import { Connector_ErrorSchema, create, encodeStrict, ResultSchema, TypedPayloadSchema } from "@ycoding-ai/remote"
import { writeWireMessage } from "./wire"
import { storeTracksFixture, type TracksStoreOptions } from "../../test/tracks-store"
import { fixtureSession } from "../../test/wire-peer"

describe("Web 73 session action commands and UI", () => {
  test("maps move strictly to session.relocate and derives authorization from generated v5 descriptors", () => {
    expect(remoteSessionActionOperation("pin")).toBe("session.pin")
    expect(remoteSessionActionOperation("unpin")).toBe("session.unpin")
    expect(remoteSessionActionOperation("archive")).toBe("session.archive")
    expect(remoteSessionActionOperation("unarchive")).toBe("session.unarchive")
    expect(remoteSessionActionOperation("remove")).toBe("session.remove")
    expect(remoteSessionActionOperation("rename")).toBe("session.rename")
    expect(remoteSessionActionOperation("fork")).toBe("session.fork")
    expect(remoteSessionActionOperation("move")).toBe("session.relocate")

    for (const allowed of ["pin", "unpin", "archive", "unarchive", "remove", "rename", "fork", "move"] as const) {
      expect(isRemoteSessionActionAuthorized(allowed)).toBe(true)
      expect(remoteSessionActionUnavailableReason(allowed)).toBeUndefined()
    }
    const list = remoteSessionActionAvailability()
    expect(list.map((entry) => entry.operation)).toContain("session.relocate")
    expect(list.map((entry) => entry.operation)).not.toContain("session.move")
  })

  test("restoreSession calls session.unarchive and updates archived state without widening input", async () => {
    const requests: { readonly operation: string; readonly sessionID?: string; readonly input?: unknown }[] = []
    const f = storeTracksFixture({
      respond: (request, dispatch, peer) => {
        requests.push({ operation: request.operation, sessionID: request.sessionID, input: request.input })
        if (request.operation === "session.unarchive") {
          peer.result(dispatch, { data: {} })
          return true
        }
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      f.store.container.setState((current) => ({
        ...current,
        sessions: [{ id: "ses_archived", title: "Archived session", updatedAt: 10, archived: true }],
      }))
      requests.length = 0

      const result = await f.store.restoreSession("ses_archived")
      expect(result).toEqual({ status: "ok", message: "" })
      expect(requests.filter((entry) => entry.operation === "session.unarchive")).toEqual([
        { operation: "session.unarchive", sessionID: "ses_archived", input: undefined },
      ])
      expect(f.store.state().sessions.find((row) => row.id === "ses_archived")?.archived).toBe(false)
    } finally {
      f.cleanup()
    }
  })

  test("archiveSession deduplicates concurrent commands, syncs carousel and list, and discards stale pre-mutation reads", async () => {
    const rowJson = (id: string, title: string, updatedAt: number, archived = false) => ({
      id,
      projectID: "proj_moved",
      scope: "bound",
      cost: 0,
      tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
      title,
      time: { created: 10, updated: updatedAt, ...(archived ? { archived: updatedAt } : {}) },
      location: { directory: "/tmp/moved", workspaceID: "ws_moved" },
    })
    const requests: { readonly operation: string; readonly sessionID?: string; readonly input?: Record<string, unknown> }[] = []
    const held: { readonly dispatch: Parameters<NonNullable<TracksStoreOptions["respond"]>>[1]; readonly peer: Parameters<NonNullable<TracksStoreOptions["respond"]>>[2]; readonly kind: "stale-list" | "stale-carousel" | "archive" }[] = []
    let archiveCalls = 0
    let serverArchived = false
    let holdNextArchive = true
    let holdStaleReads = false
    const f = storeTracksFixture({
      respond: (request, dispatch, peer) => {
        requests.push({ operation: request.operation, sessionID: request.sessionID, input: request.input })
        if (request.operation === "workspace.list") {
          peer.result(dispatch, { data: serverArchived ? [] : [{ id: "ws_moved", projectID: "proj_moved", directory: "/tmp/moved" }] })
          return true
        }
        if (request.operation === "session.list") {
          const status = request.input?.status
          if (holdStaleReads && status === undefined) {
            held.push({ dispatch, peer, kind: "stale-list" })
            return true
          }
          if (holdStaleReads && status === "idle") {
            held.push({ dispatch, peer, kind: "stale-carousel" })
            return true
          }
          const rows = !serverArchived && (status === undefined || status === "idle") ? [rowJson("ses_moved", "Moved work", 20)] : []
          peer.result(dispatch, { data: { data: rows, cursor: {} } })
          return true
        }
        if (request.operation === "session.archive") {
          archiveCalls += 1
          if (holdNextArchive) {
            held.push({ dispatch, peer, kind: "archive" })
            return true
          }
          serverArchived = true
          peer.result(dispatch, { data: {} })
          return true
        }
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      f.store.container.setState((current) => ({
        ...current,
        sessionGroups: [{ id: "ws_moved", projectID: "proj_moved", directory: "/tmp/moved", name: "moved" }],
        selectedWorkspaceID: "ws_moved",
        sessions: [{ id: "ses_moved", title: "Moved work", updatedAt: 20, archived: false, projectID: "proj_moved", directory: "/tmp/moved", workspaceID: "ws_moved" }],
        carouselSessions: [{ id: "ses_moved", title: "Moved work", workspaceName: "moved", updatedAt: 20, archived: false, projectID: "proj_moved", directory: "/tmp/moved", workspaceID: "ws_moved" }],
        carouselStatus: "ready",
        sessionListStatus: "ready",
      }))
      requests.length = 0

      holdStaleReads = true
      f.store.refreshSessions()
      await f.advance(0)
      await f.flushMicrotasks()
      holdStaleReads = false

      const first = f.store.archiveSession("ses_moved", true)
      const duplicate = await f.store.archiveSession("ses_moved", true)
      expect(duplicate).toEqual({ status: "failed", message: "The session list is already updating." })
      expect(archiveCalls).toBe(1)

      const pendingArchive = held.find((entry) => entry.kind === "archive")!
      serverArchived = true
      pendingArchive.peer.result(pendingArchive.dispatch, { data: {} })
      expect(await first).toEqual({ status: "ok", message: "" })
      expect(f.store.state().sessions.find((row) => row.id === "ses_moved")?.archived).toBe(true)
      expect(f.store.state().carouselSessions).toEqual([])

      await f.advance(0)
      await f.flushMicrotasks()
      expect(requests.some((entry) => entry.operation === "workspace.list" && entry.input?.sessionsOnly === true)).toBe(true)
      expect(requests.some((entry) => entry.operation === "session.list" && entry.input?.status === "idle")).toBe(true)

      for (const stale of held.filter((entry) => entry.kind !== "archive")) {
        stale.peer.result(stale.dispatch, { data: { data: [rowJson("ses_moved", "Moved work", 20)], cursor: {} } })
      }
      await f.advance(0)
      await f.flushMicrotasks()
      expect(f.store.state().sessions.find((row) => row.id === "ses_moved" && !row.archived)).toBeUndefined()
      expect(f.store.state().carouselSessions).toEqual([])
      expect(f.store.state().sessionGroups).toEqual([])
    } finally {
      f.cleanup()
    }
  })

  test("archiveSession reconciles unknown outcomes without mutating state, leaves failed refusals untouched, and restores without synthesizing groups", async () => {
    const rowJson = (id: string, title: string, updatedAt: number) => ({
      id,
      projectID: "proj_moved",
      scope: "bound",
      cost: 0,
      tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
      title,
      time: { created: 10, updated: updatedAt },
      location: { directory: "/tmp/moved", workspaceID: "ws_moved" },
    })
    const requests: { readonly operation: string; readonly input?: Record<string, unknown> }[] = []
    let archiveError: "unknown" | "forbidden" | "ok" = "unknown"
    let serverHasRow = false
    const f = storeTracksFixture({
      respond: (request, dispatch, peer) => {
        requests.push({ operation: request.operation, input: request.input })
        if (request.operation === "workspace.list") {
          peer.result(dispatch, { data: serverHasRow ? [{ id: "ws_moved", projectID: "proj_moved", directory: "/tmp/moved" }] : [] })
          return true
        }
        if (request.operation === "session.list") {
          const rows = serverHasRow && (request.input?.status === undefined || request.input?.status === "idle") ? [rowJson("ses_moved", "Moved work", 25)] : []
          peer.result(dispatch, { data: { data: rows, cursor: {} } })
          return true
        }
        if (request.operation === "session.archive") {
          if (archiveError === "unknown") {
            peer.body({ case: "result", value: create(ResultSchema, {
              requestId: dispatch.requestID, operationId: dispatch.operation.operationId, settlement: dispatch.operation.settlement,
              outcome: { case: "error", value: create(TypedPayloadSchema, {
                typeName: Connector_ErrorSchema.typeName,
                payload: encodeStrict(Connector_ErrorSchema, writeWireMessage(Connector_ErrorSchema, { code: "outcome_unknown", message: "Archive outcome unknown" })),
              }) },
            }) })
            return true
          }
          peer.error(dispatch, "ycoding.v5.UnauthorizedError", { _tag: "UnauthorizedError", message: "Denied" })
          return true
        }
        if (request.operation === "session.unarchive") {
          serverHasRow = true
          peer.result(dispatch, { data: {} })
          return true
        }
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      f.store.container.setState((current) => ({
        ...current,
        sessionGroups: [],
        selectedWorkspaceID: undefined,
        sessions: [{ id: "ses_moved", title: "Moved work", updatedAt: 20, archived: false }],
        carouselSessions: [{ id: "ses_moved", title: "Moved work", workspaceName: "moved", updatedAt: 20, archived: false }],
        carouselStatus: "ready",
        sessionListStatus: "ready",
      }))
      requests.length = 0

      archiveError = "forbidden"
      expect((await f.store.archiveSession("ses_moved", true)).status).toBe("failed")
      expect(f.store.state().sessions.find((row) => row.id === "ses_moved")?.archived).toBe(false)
      expect(f.store.state().carouselSessions?.map((row) => row.id)).toEqual(["ses_moved"])
      expect(requests.filter((entry) => entry.operation === "workspace.list" || entry.operation === "session.list")).toEqual([])

      archiveError = "unknown"
      serverHasRow = true
      const unknownOutcome = await f.store.archiveSession("ses_moved", true)
      expect(unknownOutcome.status).toBe("unknown")
      await f.advance(0)
      await f.flushMicrotasks()
      expect(requests.some((entry) => entry.operation === "workspace.list" && entry.input?.sessionsOnly === true)).toBe(true)
      expect(requests.some((entry) => entry.operation === "session.list" && entry.input?.status === "idle")).toBe(true)

      const another = await f.store.archiveSession("ses_moved", true)
      expect(another.status).toBe("unknown")
      expect(requests.filter(entry => entry.operation === "session.archive")).toHaveLength(2)
      expect(f.store.state().sessions.find(row => row.id === "ses_moved")?.archived).toBe(true)
      expect(f.store.state().carouselSessions?.some(row => row.id === "ses_moved")).toBe(false)
      expect(f.store.state().sessionListNotice).toContain("unconfirmed")

      requests.length = 0
      f.store.container.setState((current) => ({
        ...current,
        sessionGroups: [],
        selectedWorkspaceID: undefined,
        sessions: [],
        carouselSessions: [],
      }))
      const restored = await f.store.archiveSession("ses_moved", false)
      expect(restored).toEqual({ status: "ok", message: "" })
      await f.advance(0)
      await f.flushMicrotasks()
      expect(requests.some((entry) => entry.operation === "workspace.list" && entry.input?.sessionsOnly === true)).toBe(true)
      expect(requests.some((entry) => entry.operation === "session.list" && entry.input?.status === "idle")).toBe(true)
      expect(f.store.state().sessionGroups.map((group) => group.id)).toEqual(["ws_moved"])
      expect(f.store.state().sessions.map((row) => row.id)).toEqual(["ses_moved"])
      expect(f.store.state().carouselSessions?.map((row) => row.id)).toEqual(["ses_moved"])
    } finally {
      f.cleanup()
    }
  })

  test("renameSession validates input, blocks child/managed sessions, sends session.rename once, and updates title", async () => {
    const requests: { readonly operation: string; readonly sessionID?: string; readonly input?: unknown }[] = []
    const f = storeTracksFixture({
      respond: (request, dispatch, peer) => {
        requests.push({ operation: request.operation, sessionID: request.sessionID, input: request.input })
        if (request.operation === "session.rename") {
          peer.result(dispatch, { data: {} })
          return true
        }
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      f.store.container.setState((current) => ({
        ...current,
        sessions: [
          { id: "ses_a", title: "Session A", updatedAt: 10, archived: false },
          { id: "ses_child", parentID: "ses_a", title: "Child", updatedAt: 10, archived: false },
        ],
      }))
      requests.length = 0

      expect((await f.store.renameSession("ses_a", "   ")).status).toBe("failed")
      expect((await f.store.renameSession("ses_child", "Renamed child")).status).toBe("failed")
      expect(requests).toEqual([])

      const res = await f.store.renameSession("ses_a", "  New title  ")
      expect(res).toEqual({ status: "ok", message: "" })
      expect(requests.filter((entry) => entry.operation === "session.rename")).toEqual([
        { operation: "session.rename", sessionID: "ses_a", input: { title: "New title" } },
      ])
      expect(f.store.state().sessions.find((row) => row.id === "ses_a")?.title).toBe("New title")
    } finally {
      f.cleanup()
    }
  })

  test("forkSession blocks child/managed and invalid messageID, sends session.fork once, and confirms returned info", async () => {
    const requests: { readonly operation: string; readonly sessionID?: string; readonly input?: unknown }[] = []
    let returnBad = false
    const f = storeTracksFixture({
      respond: (request, dispatch, peer) => {
        requests.push({ operation: request.operation, sessionID: request.sessionID, input: request.input })
        if (request.operation === "session.fork") {
          peer.result(dispatch, returnBad ? { data: {} } : {
            data: {
              id: "ses_forked",
              projectID: "proj_1",
              scope: "bound",
              cost: 0,
              tokens: { input: 0, output: 0, reasoning: 0, cache: { read: 0, write: 0 } },
              title: "Forked Session",
              time: { created: 10, updated: 20 },
              location: { directory: "/repo", workspaceID: "ws_1" },
            },
          })
          return true
        }
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      f.store.container.setState((current) => ({
        ...current,
        sessions: [
          { id: "ses_a", title: "Session A", updatedAt: 10, archived: false },
          { id: "ses_child", parentID: "ses_a", title: "Child", updatedAt: 10, archived: false },
        ],
      }))
      requests.length = 0

      expect((await f.store.forkSession("ses_a", "invalid")).status).toBe("failed")
      expect((await f.store.forkSession("ses_child", "msg_123")).status).toBe("failed")
      expect(requests).toEqual([])

      const ok = await f.store.forkSession("ses_a", "msg_123")
      expect(ok.status).toBe("ok")
      expect(ok.message).toContain("Forked Session")
      expect(ok).toMatchObject({ sessionID: "ses_forked" })
      expect(requests.filter((entry) => entry.operation === "session.fork")).toEqual([
        { operation: "session.fork", sessionID: "ses_a", input: { messageID: "msg_123" } },
      ])

      returnBad = true
      requests.length = 0
      const unknown = await f.store.forkSession("ses_a")
      expect(unknown.status).toBe("unknown")
      expect(requests.filter((entry) => entry.operation === "session.fork")).toHaveLength(1)
      expect(unknown).not.toHaveProperty("sessionID")
    } finally {
      f.cleanup()
    }
  })

  test("moveSession requires idle root and advertised workspace ID, sends session.relocate once, and never calls session.move", async () => {
    const requests: { readonly operation: string; readonly sessionID?: string; readonly input?: unknown }[] = []
    let mode: "ok" | "forbidden" | "unknown" = "ok"
    const f = storeTracksFixture({
      respond: (request, dispatch, peer) => {
        requests.push({ operation: request.operation, sessionID: request.sessionID, input: request.input })
        if (request.operation === "session.relocate") {
          if (mode === "forbidden") peer.error(dispatch, "ycoding.v5.Connector_Error", { code: "forbidden", message: "Session management requires a root Session" })
          else if (mode === "unknown") peer.error(dispatch, "ycoding.v5.Connector_Error", { code: "outcome_unknown", message: "Outcome unknown" })
          else peer.result(dispatch, { data: {} })
          return true
        }
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      f.store.container.setState((current) => ({
        ...current,
        sessions: [
          { id: "ses_idle", scope: "bound", title: "Idle root", updatedAt: 10, archived: false, running: false },
          { id: "ses_running", scope: "bound", title: "Running root", updatedAt: 10, archived: false, running: true },
          { id: "ses_standalone", scope: "standalone", title: "Standalone root", updatedAt: 10, archived: false, running: false },
          { id: "ses_child", scope: "bound", parentID: "ses_idle", title: "Child", updatedAt: 10, archived: false, running: false },
        ],
        sessionGroups: [{ id: "ws_target", projectID: "proj_1", directory: "/repo", name: "Target workspace" }],
      }))
      requests.length = 0

      const rawPath = await f.store.moveSession("ses_idle", "/tmp/evil")
      expect(rawPath.status).toBe("failed")
      expect(rawPath.message).toMatch(/advertised workspace/i)
      expect((await f.store.moveSession("ses_running", "ws_target")).status).toBe("failed")
      expect((await f.store.moveSession("ses_standalone", "ws_target")).status).toBe("failed")
      expect((await f.store.moveSession("ses_child", "ws_target")).status).toBe("failed")
      expect(requests).toEqual([])

      const ok = await f.store.moveSession("ses_idle", "ws_target")
      expect(ok).toEqual({ status: "ok", message: "" })
      expect(requests.map((entry) => entry.operation)).not.toContain("session.move")
      expect(requests.filter((entry) => entry.operation === "session.relocate")).toEqual([
        { operation: "session.relocate", sessionID: "ses_idle", input: { workspaceID: "ws_target" } },
      ])

      mode = "forbidden"
      requests.length = 0
      const failed = await f.store.moveSession("ses_idle", "ws_target")
      expect(failed.status).toBe("failed")
      expect(requests.filter((entry) => entry.operation === "session.relocate")).toHaveLength(1)

      mode = "unknown"
      requests.length = 0
      const unknown = await f.store.moveSession("ses_idle", "ws_target")
      expect(unknown.status).toBe("unknown")
      expect(requests.filter((entry) => entry.operation === "session.relocate")).toHaveLength(1)
    } finally {
      f.cleanup()
    }
  })

  test("restoreSession fails cleanly without sending when disconnected", async () => {
    const requests: string[] = []
    const f = storeTracksFixture({
      respond: (request) => {
        requests.push(request.operation)
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      f.store.container.setState((current) => ({
        ...current,
        transport: { kind: "closed", code: 1000, reason: "offline", retryable: false },
        sessions: [{ id: "ses_archived", title: "Archived", updatedAt: 10, archived: true }],
      }))
      requests.length = 0
      const result = await f.store.restoreSession("ses_archived")
      expect(result.status).toBe("failed")
      expect(requests).toEqual([])
    } finally {
      f.cleanup()
    }
  })

  test("SessionManageActions supports manageOnly and SessionManagePanel renders real Rename form, Fork button, advertised Move select, and Delete", () => {
    const f = storeTracksFixture({ respond: () => false })
    const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
    Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
    try {
      const manageOnlyHtml = renderToString(() => (
        <RemoteProvider createStore={() => ({ ...f.store, load: async () => {} })}>
          <SessionManageActions session={{ id: "ses_a", title: "Active", updatedAt: 10, archived: false }} manageOnly />
        </RemoteProvider>
      ))
      expect(manageOnlyHtml).toContain("Manage Active")
      expect(manageOnlyHtml).not.toContain("Pin Active")
      expect(manageOnlyHtml).not.toContain("Delete Active")

      const activeHtml = renderToString(() => (
        <RemoteProvider createStore={() => ({ ...f.store, load: async () => {} })}>
          <SessionManageActions session={{ id: "ses_a", title: "Active", updatedAt: 10, archived: false }} />
        </RemoteProvider>
      ))
      expect(activeHtml).toContain("Archive Active")
      expect(activeHtml).toContain("Pin Active")
      expect(activeHtml).toContain("Delete Active")
      expect(activeHtml).toContain("Manage Active")

      const archivedHtml = renderToString(() => (
        <RemoteProvider createStore={() => ({ ...f.store, load: async () => {} })}>
          <SessionManageActions session={{ id: "ses_b", title: "Archived", updatedAt: 10, archived: true }} />
        </RemoteProvider>
      ))
      expect(archivedHtml).toContain("Restore Archived")
      expect(archivedHtml).not.toContain("Archive Archived")

      const panelHtml = renderToString(() => (
        <SessionManagePanel
          sessionTitle="Active"
          pinned={false}
          archived={false}
          busy={undefined}
          pinDisabled={false}
          archiveDisabled={false}
          renameDisabled={false}
          forkDisabled={false}
          moveDisabled={false}
          deleteDisabled={false}
          workspaces={[
            { id: "ws_1", label: "Workspace One" },
            { id: "ws_2", label: "Workspace Two" },
          ]}
          currentWorkspaceID="ws_1"
          selectedWorkspaceID="ws_2"
          renameDraft="Active"
          error=""
          notice=""
          onRenameDraft={() => {}}
          onRenameSubmit={() => {}}
          onFork={() => {}}
          onSelectWorkspace={() => {}}
          onMove={() => {}}
          onPin={() => {}}
          onArchiveToggle={() => {}}
          onDelete={() => {}}
        />
      ))
      expect(panelHtml).toContain("Save name")
      expect(panelHtml).toContain('aria-label="Session title"')
      expect(panelHtml).toContain("Fork session")
      expect(panelHtml).toContain("Workspace Two")
      expect(panelHtml).toContain("Move session")
      expect(panelHtml).toContain("Delete permanently")
    } finally {
      if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
      else delete (globalThis as { window?: unknown }).window
      f.cleanup()
    }
  })

  test("SessionManagePanel omits Pin and Delete when callbacks are omitted for a caller that offers neither", () => {
    const panelHtml = renderToString(() => (
      <SessionManagePanel
        sessionTitle="Active"
        pinned={false}
        archived={false}
        busy={undefined}
        pinDisabled={false}
        archiveDisabled={false}
        renameDisabled={false}
        forkDisabled={false}
        moveDisabled={false}
        deleteDisabled={false}
        workspaces={[{ id: "ws_2", label: "Workspace Two" }]}
        currentWorkspaceID="ws_1"
        selectedWorkspaceID="ws_2"
        renameDraft="Active"
        error=""
        notice=""
        onRenameDraft={() => {}}
        onRenameSubmit={() => {}}
        onFork={() => {}}
        onSelectWorkspace={() => {}}
        onMove={() => {}}
        onArchiveToggle={() => {}}
      />
    ))
    expect(panelHtml).toContain("Archive")
    expect(panelHtml).toContain("Save name")
    expect(panelHtml).toContain("Fork session")
    expect(panelHtml).toContain("Move session")
    expect(panelHtml).not.toContain(">Pin<")
    expect(panelHtml).not.toContain(">Unpin<")
    expect(panelHtml).not.toContain("Delete permanently")
  })

  test("SessionManageActions clears aria-expanded on dismiss, keeps Pin and Delete in the Manage modal, and leaves screen 73 to its own page", async () => {
    const source = await Bun.file(new URL("./ui/session-actions.tsx", import.meta.url)).text()
    expect(source).toContain("onDismiss={() =>")
    expect(source).toContain("aria-expanded={menuExpanded()}")
    expect(source).toContain("onPin={() => void runPin()}")
    expect(source).toContain("onDelete={() => { closeMenu?.();")
    expect(source).not.toContain('root?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus(')
    expect(source).not.toContain("onSessionToolScreen(73")
  })

  test("session-actions.css keeps the labeled Manage target unclipped and bounds modal controls", async () => {
    const cssText = await Bun.file(new URL("./ui/session-actions.css", import.meta.url)).text()
    const sheet = parseStylesheet("session-actions.css", cssText)
    const actionButton = declarationsWhere(sheet, (rule) => rule.header === ".session-actions__button")
    expect(actionButton["min-inline-size"]).toBe("var(--yc-hit-min)")
    expect(actionButton["min-block-size"]).toBe("var(--yc-hit-min)")
    expect(declarationsWhere(sheet, (rule) => rule.header === ".session-actions__button--labeled")["white-space"]).toBe("nowrap")
    expect(declarationsWhere(sheet, (rule) => rule.header === ".session-actions__input,\n.session-actions__select" || rule.header.includes(".session-actions__select"))["max-inline-size"]).toBe("100%")
    expect(declarationsWhere(sheet, (rule) => rule.header.includes(".session-actions__select"))["min-inline-size"]).toBe("0")
    expect(declarationsWhere(sheet, (rule) => rule.header === ".session-actions__form")["max-inline-size"]).toBe("100%")
  })

  test("archiveSession never fabricates removedAt, preserves removed on plain archive retry, and clears only on confirmed restore", async () => {
    const requests: { readonly operation: string; readonly sessionID?: string; readonly input?: unknown }[] = []
    const f = storeTracksFixture({
      respond: (request, dispatch, peer) => {
        requests.push({ operation: request.operation, sessionID: request.sessionID, input: request.input })
        if (request.operation === "session.archive" || request.operation === "session.unarchive") {
          peer.result(dispatch, { data: {} })
          return true
        }
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      f.store.container.setState((current) => ({
        ...current,
        sessions: [
          { id: "ses_a", title: "Alpha", updatedAt: 10, archived: false },
          { id: "ses_b", title: "Beta", updatedAt: 10, archived: false },
          { id: "ses_c", title: "Gamma", updatedAt: 10, archived: true, removed: true, removedAt: 77 },
        ],
      }))
      requests.length = 0

      const remResult = await f.store.archiveSession("ses_a", true, { removed: true })
      expect(remResult).toEqual({ status: "ok", message: "" })
      expect(requests.filter((entry) => entry.operation === "session.archive")).toEqual([
        { operation: "session.archive", sessionID: "ses_a", input: { removed: true } },
      ])
      const removedRow = f.store.state().sessions.find((entry) => entry.id === "ses_a")
      expect(removedRow?.archived).toBe(true)
      expect(removedRow?.removed).toBe(true)
      expect(removedRow?.removedAt).toBeUndefined()

      // Plain archive retry on an already-removed row MUST NOT strip removed or removedAt.
      const retryResult = await f.store.archiveSession("ses_c", true)
      expect(retryResult).toEqual({ status: "ok", message: "" })
      const retriedRow = f.store.state().sessions.find((entry) => entry.id === "ses_c")
      expect(retriedRow?.archived).toBe(true)
      expect(retriedRow?.removed).toBe(true)
      expect(retriedRow?.removedAt).toBe(77)

      const archResult = await f.store.archiveSession("ses_b", true)
      expect(archResult).toEqual({ status: "ok", message: "" })
      const archivedRow = f.store.state().sessions.find((entry) => entry.id === "ses_b")
      expect(archivedRow?.archived).toBe(true)
      expect(archivedRow?.removed).toBeUndefined()

      const restoreResult = await f.store.restoreSession("ses_c")
      expect(restoreResult).toEqual({ status: "ok", message: "" })
      const restoredRow = f.store.state().sessions.find((entry) => entry.id === "ses_c")
      expect(restoredRow?.archived).toBe(false)
      expect(restoredRow?.removed).toBe(false)
      expect(restoredRow?.removedAt).toBeUndefined()
    } finally {
      f.cleanup()
    }
  })

  test("filterSessionLibraryRows keeps Recent, Archived, and Removed strictly disjoint", async () => {
    const { filterSessionLibraryRows } = await import("./ui/shell-model")
    const rows = [
      { id: "ses_recent", title: "Recent", updatedAt: 3, archived: false },
      { id: "ses_archived", title: "Archived", updatedAt: 2, archived: true },
      { id: "ses_removed", title: "Removed", updatedAt: 1, archived: true, removed: true, removedAt: 1 },
    ]
    const recent = filterSessionLibraryRows(rows, "recent").map((row) => row.id)
    const archived = filterSessionLibraryRows(rows, "archived").map((row) => row.id)
    const removed = filterSessionLibraryRows(rows, "removed").map((row) => row.id)
    expect(recent).toEqual(["ses_recent"])
    expect(archived).toEqual(["ses_archived"])
    expect(removed).toEqual(["ses_removed"])
    expect(filterSessionLibraryRows(rows, "all").map((row) => row.id)).toEqual(["ses_recent", "ses_archived", "ses_removed"])
  })

  test("archiveSession refuses deleted sessions, never resurrects on late success after deleteSession, and preserves normal restore", async () => {
    const requests: { readonly operation: string; readonly sessionID?: string; readonly input?: unknown }[] = []
    let finishArchive: (() => void) | undefined
    const f = storeTracksFixture({
      respond: (request, dispatch, peer) => {
        requests.push({ operation: request.operation, sessionID: request.sessionID, input: request.input })
        if (request.operation === "session.archive" && request.sessionID === "ses_race") {
          finishArchive = () => peer.result(dispatch, { data: {} })
          return true
        }
        if (request.operation === "session.remove" || request.operation === "session.unarchive") {
          peer.result(dispatch, { data: {} })
          return true
        }
        return false
      },
    })
    try {
      await f.flushMicrotasks()
      f.store.container.setState((current) => ({
        ...current,
        sessions: [
          { id: "ses_race", title: "Racing", updatedAt: 10, archived: false },
          { id: "ses_live", title: "Live", updatedAt: 10, archived: true, removed: true },
        ],
        carouselSessions: [
          { id: "ses_race", title: "Racing", workspaceName: "work", updatedAt: 10, archived: false },
        ],
      }))
      requests.length = 0

      const archivePromise = f.store.archiveSession("ses_race", true, { removed: true })
      await f.flushMicrotasks()
      expect(finishArchive).toBeDefined()

      const deleted = await f.store.deleteSession("ses_race")
      expect(deleted.status).toBe("ok")
      expect(f.store.state().sessions.some((entry) => entry.id === "ses_race")).toBe(false)

      finishArchive!()
      const lateArchive = await archivePromise
      expect(lateArchive.status).toBe("failed")
      expect(lateArchive.message).toContain("permanently deleted")
      expect(f.store.state().sessions.some((entry) => entry.id === "ses_race")).toBe(false)
      expect(f.store.state().carouselSessions?.some((entry) => entry.id === "ses_race")).toBe(false)

      const beforeRetryCount = requests.length
      const afterDelete = await f.store.archiveSession("ses_race", false)
      expect(afterDelete.status).toBe("failed")
      expect(afterDelete.message).toContain("permanently deleted")
      expect(requests.length).toBe(beforeRetryCount)

      const restored = await f.store.restoreSession("ses_live")
      expect(restored).toEqual({ status: "ok", message: "" })
      const liveRow = f.store.state().sessions.find((entry) => entry.id === "ses_live")
      expect(liveRow?.archived).toBe(false)
      expect(liveRow?.removed).toBe(false)
    } finally {
      f.cleanup()
    }
  })

  test("SessionManagePanel distinguishes Remove from workspace, Archive, and permanent Delete", () => {
    const activeHtml = renderToString(() => (
      <SessionManagePanel
        sessionTitle="Alpha"
        pinned={false}
        archived={false}
        busy={undefined}
        pinDisabled={false}
        archiveDisabled={false}
        renameDisabled={false}
        forkDisabled={false}
        moveDisabled={false}
        deleteDisabled={false}
        workspaces={[]}
        currentWorkspaceID={undefined}
        selectedWorkspaceID=""
        renameDraft="Alpha"
        error=""
        notice=""
        onRenameDraft={() => {}}
        onRenameSubmit={() => {}}
        onFork={() => {}}
        onSelectWorkspace={() => {}}
        onMove={() => {}}
        onArchiveToggle={() => {}}
        onRemoveFromWorkspace={() => {}}
        onDelete={() => {}}
      />
    ))
    expect(activeHtml).toContain("Archive")
    expect(activeHtml).toContain("Remove from workspace")
    expect(activeHtml).toContain(">Delete permanently</button>")

    const removedHtml = renderToString(() => (
      <SessionManagePanel
        sessionTitle="Alpha"
        pinned={false}
        archived={true}
        removed={true}
        busy={undefined}
        pinDisabled={false}
        archiveDisabled={false}
        renameDisabled={false}
        forkDisabled={false}
        moveDisabled={false}
        deleteDisabled={false}
        workspaces={[]}
        currentWorkspaceID={undefined}
        selectedWorkspaceID=""
        renameDraft="Alpha"
        error=""
        notice=""
        onRenameDraft={() => {}}
        onRenameSubmit={() => {}}
        onFork={() => {}}
        onSelectWorkspace={() => {}}
        onMove={() => {}}
        onArchiveToggle={() => {}}
      />
    ))
    expect(removedHtml).toContain("Restore")
    expect(removedHtml).toContain("removed session")
  })
})

describe("Session lifecycle under load", () => {
  for (const finish of ["committed", "restored", "restore refused", "unconfirmed"] as const) {
    test(`lost workspace removal receipt: ${finish} after an early read, without replay`, async () => {
      const commands: string[] = []
      const reads: string[] = []
      const workspace = { id: "ws_fixture", projectID: "prj_fixture", directory: "/work" }
      const row = { ...fixtureSession("ses_b"), location: { directory: workspace.directory, workspaceID: workspace.id } }
      const f = storeTracksFixture({ respond(request, dispatch, peer) {
        if (request.operation === "workspace.list") {
          peer.result(dispatch, { data: [workspace] })
          return true
        }
        if (request.operation === "session.list") {
          const rows = request.input?.status === undefined || request.input.status === "idle" ? [row] : []
          peer.result(dispatch, { data: { data: rows, cursor: {} } })
          return true
        }
        if (request.sessionID !== "ses_b") return false
        if (request.operation === "session.archive") {
          commands.push(request.operation)
          expect(request.input).toEqual({ removed: true })
          peer.body({ case: "result", value: create(ResultSchema, {
            requestId: dispatch.requestID, operationId: dispatch.operation.operationId, settlement: dispatch.operation.settlement,
            outcome: { case: "error", value: create(TypedPayloadSchema, {
              typeName: Connector_ErrorSchema.typeName,
              payload: encodeStrict(Connector_ErrorSchema, writeWireMessage(Connector_ErrorSchema, { code: "outcome_unknown", message: "Removal unconfirmed" })),
            }) },
          }) })
          return true
        }
        if (request.operation === "session.unarchive") {
          commands.push(request.operation)
          if (finish === "restore refused") {
            peer.error(dispatch, "ycoding.v5.UnauthorizedError", { _tag: "UnauthorizedError", message: "Restore denied" })
            return true
          }
          peer.result(dispatch, { data: {} })
          return true
        }
        if (request.operation !== "session.get" || !commands.length) return false
        reads.push(request.sessionID)
        const committed = reads.length > 1 && finish !== "unconfirmed"
        peer.result(dispatch, { data: committed ? { ...row, time: { ...row.time, archived: 27, removed: 27 } } : row })
        return true
      } })
      try {
        await f.flushMicrotasks()
        await f.advance(0)
        expect(f.store.state().sessions.find(entry => entry.id === "ses_b")?.archived).toBe(false)
        expect((await f.store.archiveSession("ses_b", true, { removed: true })).status).toBe("unknown")
        await f.advance(0)
        expect(reads).toEqual(["ses_b"])
        expect(f.store.state().sessionListNotice).toContain("unconfirmed")
        const undo = finish === "restored" || finish === "restore refused"
        if (undo) expect((await f.store.restoreSession("ses_b")).status).toBe(finish === "restored" ? "ok" : "failed")
        await f.advance(60_000)
        expect(commands).toEqual(undo ? ["session.archive", "session.unarchive"] : ["session.archive"])
        expect(reads).toHaveLength(finish === "restored" ? 1 : finish === "unconfirmed" ? 6 : 2)
        if (finish === "unconfirmed") expect(f.store.state().sessionListNotice).toContain("unconfirmed")
        if (finish !== "unconfirmed") expect(f.store.state().sessionListNotice).toBeUndefined()
        const final = f.store.state().sessions.find(entry => entry.id === "ses_b")
        if (finish === "committed" || finish === "restore refused") expect(final).toMatchObject({ archived: true, removed: true, removedAt: 27 })
        if (finish === "restored") expect(final?.archived).toBe(false)
      } finally { f.cleanup() }
    })
  }

  test("a reversible removal hides only its target before acknowledgement and restores on refusal", async () => {
    const pending: (() => void)[] = []
    const f = storeTracksFixture({ respond(request, dispatch, peer) {
      if (request.operation !== "session.archive") return false
      expect(request.sessionID).toBe("ses_b")
      expect(request.input).toEqual({ removed: true })
      pending.push(() => peer.error(dispatch, "ycoding.v5.UnauthorizedError", { _tag: "UnauthorizedError", message: "The store refused the removal" }))
      return true
    } })
    try {
      await f.flushMicrotasks()
      const rows = ["ses_a", "ses_b"].map((id) => ({ id, title: id, workspaceName: "Test", updatedAt: 5, archived: false, running: id === "ses_a" }))
      f.store.container.setState((s) => ({ ...s, sessions: rows, carouselSessions: rows, activeSessionID: "ses_a", sessionListStatus: "loading" }))
      const removing = f.store.archiveSession("ses_b", true, { removed: true })
      const active = () => f.store.state().sessions.filter((row) => !row.archived && !row.removed).map((row) => row.id)
      await f.flushMicrotasks()
      const beforeAck = active()
      const carousel = f.store.state().carouselSessions?.map((row) => row.id)
      const duplicate = await f.store.archiveSession("ses_b", true, { removed: true })
      expect(duplicate.status).toBe("failed")
      expect(pending).toHaveLength(1)
      pending[0]!()
      const result = await removing
      expect(result.status).toBe("failed")
      expect(result.message).toContain("store refused")
      expect(active()).toEqual(["ses_a", "ses_b"])
      expect(f.store.state().activeSessionID).toBe("ses_a")
      expect(beforeAck).toEqual(["ses_a"])
      expect(carousel).toEqual(["ses_a"])
    } finally { f.cleanup() }
  })

  test("one confirmed command hides a family from both lists and stale responses cannot resurrect it", async () => {
    const commands: unknown[] = []
    const pending: (() => void)[] = []
    const f = storeTracksFixture({ respond(request, dispatch, peer) {
      if (request.operation !== "session.remove") return false
      expect(request.sessionID).toBe("ses_b")
      commands.push(request.input)
      pending.push(() => peer.result(dispatch, { data: {} }))
      return true
    } })
    try {
      await f.flushMicrotasks()
      const rows = ["ses_a", "ses_b", "ses_c", "ses_d"].map((id) => ({ id, title: id, workspaceName: "Test", updatedAt: 5, archived: false,
        ...(id === "ses_c" ? { parentID: "ses_b" } : id === "ses_d" ? { parentID: "ses_c" } : {}) }))
      f.store.container.setState((s) => ({ ...s, sessions: rows, carouselSessions: rows, advertised: rows.map((row) => row.id), activeSessionID: "ses_a" }))
      const deleting = f.store.deleteSession("ses_b")
      await f.flushMicrotasks()
      const normal = f.store.state().sessions.map((row) => row.id)
      const pendingIDs = f.store.state().hiddenSessionIDs
      const again = await f.store.deleteSession("ses_b")
      expect(again.status).toBe("failed")
      expect(pending).toHaveLength(1)
      pending[0]!()
      expect((await deleting).status).toBe("ok")
      expect(commands).toEqual([{ commandID: expect.stringMatching(/^.{1,128}$/) }])
      expect(normal).toEqual(["ses_a"])
      expect(pendingIDs).toEqual(["ses_b", "ses_c", "ses_d"])
      expect(f.store.state().hiddenSessionIDs).toEqual(["ses_b", "ses_c", "ses_d"])
      expect(f.store.state().activeSessionID).toBe("ses_a")
      expect(f.store.state().advertised).not.toContain("ses_d")
      for (const id of ["ses_b", "ses_c", "ses_d"]) {
        expect(f.store.state().sessions.some((row) => row.id === id)).toBe(false)
        expect(f.store.state().carouselSessions?.some((row) => row.id === id)).toBe(false)
        expect((await f.store.restoreSession(id)).status).toBe("failed")
      }
    } finally { f.cleanup() }
  })

  test("an early read of an existing Session is not proof that deletion failed", async () => {
    const commands: unknown[] = []
    const events: (() => void)[] = []
    const reads: string[] = []
    const f = storeTracksFixture({ onHandlers(handlers) {
      events.push(() => handlers.onIndexNotices?.([{ kind: "INDEX_NOTICE_SESSION_LIFECYCLE", session_id: "ses_b", event_type: "session.deleted.2" }]))
    }, respond(request, dispatch, peer) {
      if (request.operation === "session.get" && request.sessionID === "ses_b") reads.push(request.sessionID)
      if (request.operation !== "session.remove") return false
      commands.push(request.input)
      peer.body({ case: "result", value: create(ResultSchema, {
        requestId: dispatch.requestID, operationId: dispatch.operation.operationId, settlement: dispatch.operation.settlement,
        outcome: { case: "error", value: create(TypedPayloadSchema, {
          typeName: Connector_ErrorSchema.typeName,
          payload: encodeStrict(Connector_ErrorSchema, writeWireMessage(Connector_ErrorSchema, { code: "outcome_unknown", message: "Deletion outcome unknown" })),
        }) },
      }) })
      return true
    } })
    try {
      await f.flushMicrotasks()
      expect((await f.store.deleteSession("ses_b")).status).toBe("unknown")
      await f.advance(0)
      await f.flushMicrotasks()
      expect(reads).toContain("ses_b")
      expect(f.store.state().mutations.find(row => row.kind === "remove")?.state).toBe("unknown")
      expect(f.store.state().hiddenSessionIDs).toContain("ses_b")
      expect((await f.store.deleteSession("ses_b")).status).toBe("unknown")
      await f.advance(1000)
      events[0]!()
      await f.flushMicrotasks()
      expect(f.store.state().mutations.some(row => row.kind === "remove")).toBe(false)
      expect(f.store.state().hiddenSessionIDs).toContain("ses_b")
      expect(commands).toEqual([{ commandID: expect.stringMatching(/^.{1,128}$/) }])
    } finally { f.cleanup() }
  })

  test("sequence-stamped archive and restore notices cannot reverse a newer action", async () => {
    const events: ((id: string, type: string, seq: number) => void)[] = []
    const f = storeTracksFixture({ onHandlers(handlers) {
      events.push((session_id, event_type, durable_seq) => handlers.onIndexNotices?.([{ kind: "INDEX_NOTICE_SESSION_LIFECYCLE", session_id, event_type, durable_seq }]))
    } })
    try {
      await f.flushMicrotasks()
      const rows = ["ses_a", "ses_b"].map(id => ({ id, title: id, updatedAt: 10, archived: false }))
      f.store.container.setState(s => ({ ...s, sessions: rows }))
      const archived = (id: string) => f.store.state().sessions.find(row => row.id === id)?.archived
      const receive = events[0]!
      receive("ses_a", "session.archived.2", 21)
      receive("ses_b", "session.unarchived.2", 15)
      expect(archived("ses_a")).toBe(true)
      expect(archived("ses_b")).toBe(false)
      receive("ses_a", "session.unarchived.2", 18)
      receive("ses_b", "session.archived.2", 12)
      expect(archived("ses_a")).toBe(true)
      expect(archived("ses_b")).toBe(false)
      receive("ses_a", "session.unarchived.2", 25)
      receive("ses_b", "session.archived.2", 17)
      expect(archived("ses_a")).toBe(false)
      expect(archived("ses_b")).toBe(true)
    } finally { f.cleanup() }
  })

  test("only committed deletion can discard a draft's context and the entire confirmed family", async () => {
    const replies: ((accepted: boolean) => void)[] = []
    const f = storeTracksFixture({ respond(request, dispatch, peer) {
      if (request.operation !== "session.remove") return false
      expect(request.sessionID).toBe("ses_b")
      replies.push(accepted => {
        if (accepted) return peer.result(dispatch, { data: {} })
        peer.error(dispatch, "ycoding.v5.UnauthorizedError", { _tag: "UnauthorizedError", message: "Deletion not permitted" })
      })
      return true
    } })
    try {
      await f.flushMicrotasks()
      const rows = ["ses_a", "ses_b", "ses_child"].map(id => ({ id, title: id, updatedAt: 10, archived: false,
        ...(id === "ses_child" ? { parentID: "ses_b" } : {}) }))
      const drafts = { ses_a: "neighbor", ses_b: "preserve", ses_child: "reply" }
      f.store.container.setState(s => ({ ...s, sessions: rows, drafts }))
      for (const accepted of [false, true]) {
        const deleting = f.store.deleteSession("ses_b")
        await f.flushMicrotasks()
        const pending = f.store.state()
        expect(replies).toHaveLength(1)
        replies.shift()!(accepted)
        expect((await deleting).status).toBe(accepted ? "ok" : "failed")
        expect(pending.hiddenSessionIDs).toEqual(["ses_b", "ses_child"])
        expect(pending.drafts).toEqual(drafts)
        expect(pending.deletedSessionIDs).toEqual([])
        expect(f.store.state().deletedSessionIDs).toEqual(accepted ? ["ses_b", "ses_child"] : [])
        expect(f.store.state().drafts).toEqual(accepted ? { ses_a: "neighbor" } : drafts)
      }
    } finally { f.cleanup() }
  })

  test("a newer restore notice wins over the older workspace removal response", async () => {
    const pending: (() => void)[] = []
    const events: ((kind: string) => void)[] = []
    const f = storeTracksFixture({ onHandlers(handlers) {
      events.push((kind) => handlers.onIndexNotices?.([{ kind: "INDEX_NOTICE_SESSION_LIFECYCLE", session_id: "ses_b", event_type: kind }]))
    }, respond(request, dispatch, peer) {
      if (request.operation !== "session.archive") return false
      pending.push(() => peer.result(dispatch, { data: {} }))
      return true
    } })
    try {
      await f.flushMicrotasks()
      f.store.container.setState((s) => ({ ...s, sessions: [{ id: "ses_b", title: "B", updatedAt: 5, archived: false }] }))
      const removing = f.store.archiveSession("ses_b", true, { removed: true })
      await f.flushMicrotasks()
      events[0]!("session.archived.2")
      events[0]!("session.unarchived.2")
      pending[0]!()
      await removing
      expect(f.store.state().sessions.find((row) => row.id === "ses_b")).toMatchObject({ archived: false, removed: false })
    } finally { f.cleanup() }
  })
})
