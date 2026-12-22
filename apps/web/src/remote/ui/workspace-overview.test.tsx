import { describe, expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { create, encodeStrict } from "@ycoding-ai/remote"
import { decodeCompatible, IndexNoticeKind, IndexNoticeSchema } from "../../../../shared/src/protocol/v5/index"
import { storeTracksFixture } from "../../../test/tracks-store"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore, type RemoteStore, type RemoteStoreState } from "../store"
import type { RemoteTransportHandlers } from "../transport"
import { readWireMessage } from "../wire"
import { landingActiveRows } from "./landing-model"
import { WorkspaceOverview } from "./workspace-overview"

const now = Date.UTC(2026, 11, 21, 15, 0, 0)

function renderOverviewWithStore(
  store: RemoteStore,
  props: { readonly selected?: boolean; readonly onOpenSession?: (sessionID: string) => void } = {},
): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  try {
    return renderToString(() => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {}, dispose: () => {} })}>
        <WorkspaceOverview
          selected={props.selected ?? true}
          view="focus"
          onOpenSession={props.onOpenSession ?? (() => {})}
        />
      </RemoteProvider>
    ))
  } finally {
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    if (!previousWindow) delete (globalThis as { window?: unknown }).window
  }
}

function renderOverview(patch: Partial<RemoteStoreState>, props: { readonly selected?: boolean; readonly onOpenSession?: (sessionID: string) => void } = {}): string {
  const store = createRemoteStore({
    http: createRemoteHttp(),
    createTransport: () => {
      throw new Error("Rendering must not connect")
    },
  })
  try {
    store.container.setState((current) => ({
      ...current,
      activeDeviceID: "dev_alpha",
      transport: { kind: "open" },
      connection: { kind: "connected", deviceName: "Build Box" },
      devices: [
        { id: "dev_alpha", name: "macbook-alpha", alias: "Build Box", status: "active", online: true, createdAt: now - 60_000, lastSeenAt: now },
      ],
      ...patch,
    }))
    return renderOverviewWithStore(store, props)
  } finally {
    store.dispose()
  }
}

describe("WorkspaceOverview #01 identity boundary and shell index notice refresh", () => {
  test("renders data-task-id and data-session-id on .landing-task-row so same-label rows stay distinguishable and map to each target session", () => {
    const tasks = [
      {
        sessionID: "child_alpha",
        parentID: "ses_alpha",
        description: "Verify checks",
        agent: "zeus",
        state: "running" as const,
        revision: 1,
        startedAt: now - 30_000,
        updatedAt: now - 1_000,
        machineName: "Build Box",
      },
      {
        sessionID: "child_beta",
        parentID: "ses_beta",
        description: "Verify checks",
        agent: "zeus",
        state: "running" as const,
        revision: 1,
        startedAt: now - 20_000,
        updatedAt: now - 1_000,
        machineName: "Build Box",
      },
    ]
    const shells = [
      {
        id: "sh_alpha",
        ownerID: "ses_alpha",
        ownerAgent: "zeus",
        ownerTitle: "Build runner",
        cwd: "/work/app",
        machineName: "Build Box",
        command: "/bin/sleep 12",
        status: "running" as const,
        startedAt: now - 12_000,
      },
      {
        id: "sh_beta",
        ownerID: "ses_beta",
        ownerAgent: "zeus",
        ownerTitle: "Build runner",
        cwd: "/work/app",
        machineName: "Build Box",
        command: "/bin/sleep 12",
        status: "running" as const,
        startedAt: now - 8_000,
      },
    ]
    const sessions = [
      { id: "ses_alpha", title: "Release audit", agent: "architech", updatedAt: now - 5_000, activeAt: now - 10_000, archived: false, running: true },
      { id: "ses_beta", title: "Release audit", agent: "architech", updatedAt: now - 4_000, activeAt: now - 9_000, archived: false, running: true },
    ]

    const rows = landingActiveRows({ tasks, shells, sessions, workspaceLabel: () => "app" })
    expect(rows.map((row) => ({ group: row.group, id: row.id, openSessionID: row.openSessionID, title: row.title }))).toEqual([
      { group: "Subagent", id: "child_alpha", openSessionID: "child_alpha", title: "zeus" },
      { group: "Subagent", id: "child_beta", openSessionID: "child_beta", title: "zeus" },
      { group: "Shell", id: "sh_alpha", openSessionID: "ses_alpha", title: "Build runner" },
      { group: "Shell", id: "sh_beta", openSessionID: "ses_beta", title: "Build runner" },
      { group: "Session", id: "ses_alpha", openSessionID: "ses_alpha", title: "Release audit" },
      { group: "Session", id: "ses_beta", openSessionID: "ses_beta", title: "Release audit" },
    ])

    const html = renderOverview({
      sessions,
      team: {
        rootID: "ses_alpha",
        status: "ready",
        tasks,
        pageLoading: false,
        shells,
        shellStatus: "ready",
        sideChats: [],
        sideChatStatus: "ready",
        sideChatLoading: false,
      },
    })

    const items = [...html.matchAll(/<li[^>]*class="landing-task-row"[^>]*>[\s\S]*?<\/li>/g)].map((entry) => entry[0])
    expect(items).toHaveLength(6)
    for (const row of rows) {
      const item = items.find((entry) => entry.includes(`data-task-id="${row.id}"`) && entry.includes(`data-session-id="${row.openSessionID}"`))
      expect(item).toBeDefined()
      expect(item).toContain(`data-group="${row.group}"`)
      expect(item).toContain('class="landing-task-hit"')
      expect(item).not.toContain("disabled")
    }
  })

  test("updates rendered shell rows from real INDEX_NOTICE_SHELL_CHANGED notices without idle polling or foreign-family reloads", async () => {
    const transportHandlers: RemoteTransportHandlers[] = []
    let shells: readonly Record<string, unknown>[] = []
    let shellReads = 0
    const f = storeTracksFixture({
      onHandlers: (handlers) => {
        transportHandlers.push(handlers)
      },
      respond(request, dispatch, peer) {
        if (request.operation === "session.subagent.list") {
          peer.result(dispatch, {
            data: {
              data: [],
              summary: { total: 0, active: 0, running: 0, waiting: 0 },
              cursor: {},
            },
          })
          return true
        }
        if (request.operation === "session.team.shell.list") {
          expect(request.sessionID).toBe("ses_a")
          shellReads += 1
          peer.result(dispatch, { data: shells, truncated: false })
          return true
        }
        return false
      },
    })
    const emitIndexNotice = (notice: Parameters<typeof create<typeof IndexNoticeSchema>>[1]) => {
      const decoded = decodeCompatible(IndexNoticeSchema, encodeStrict(IndexNoticeSchema, create(IndexNoticeSchema, notice)))
      transportHandlers.at(-1)?.onIndexNotices?.([readWireMessage(IndexNoticeSchema, decoded)])
    }
    try {
      const settle = async (ready: () => boolean) => {
        for (let step = 0; step < 8 && !ready(); step += 1) await f.advance(0)
      }
      await f.advance(0)
      f.store.watchTeam(true)
      await f.store.selectSession("ses_a")
      await settle(() => f.store.state().team?.status === "ready" && f.store.state().team?.shellStatus === "ready")

      expect(f.store.state().team).toMatchObject({ rootID: "ses_a", status: "ready", shellStatus: "ready", shells: [] })
      expect(shellReads).toBe(1)

      const initialHtml = renderOverviewWithStore(f.store)
      expect(initialHtml).not.toContain('data-task-id="sh_live"')

      await f.advance(10_000)
      expect(shellReads).toBe(1)

      emitIndexNotice({
        kind: IndexNoticeKind.INDEX_NOTICE_SHELL_CHANGED,
        rootSessionId: "ses_other",
        requestId: "sh_foreign",
      })
      await f.advance(0)
      expect(shellReads).toBe(1)

      shells = [
        {
          id: "sh_live",
          ownerID: "ses_a",
          ownerAgent: "zeus",
          ownerTitle: "Build runner",
          cwd: "/work/app",
          command: "/bin/sleep 12",
          status: "running",
          startedAt: f.clock.now,
        },
      ]
      emitIndexNotice({
        kind: IndexNoticeKind.INDEX_NOTICE_SHELL_CHANGED,
        requestId: "sh_live",
      })
      await settle(() => f.store.state().team?.shells.some((shell) => shell.id === "sh_live" && shell.status === "running") === true)
      expect(shellReads).toBe(2)
      expect(f.store.state().team?.shells.map((shell) => shell.id)).toEqual(["sh_live"])

      const liveHtml = renderOverviewWithStore(f.store)
      const liveRows = [...liveHtml.matchAll(/<li[^>]*class="landing-task-row"[^>]*>/g)].map((entry) => entry[0])
      const liveShellTag = liveRows.find((entry) => entry.includes('data-task-id="sh_live"'))
      expect(liveShellTag).toBeDefined()
      expect(liveShellTag).toContain('data-session-id="ses_a"')
      expect(liveShellTag).toContain('data-group="Shell"')

      shells = [
        {
          id: "sh_live",
          ownerID: "ses_a",
          ownerAgent: "zeus",
          ownerTitle: "Build runner",
          cwd: "/work/app",
          command: "/bin/sleep 12",
          status: "exited",
          exit: 0,
          startedAt: f.clock.now - 5_000,
          completedAt: f.clock.now,
        },
      ]
      emitIndexNotice({
        kind: IndexNoticeKind.INDEX_NOTICE_SHELL_CHANGED,
        rootSessionId: "ses_a",
        requestId: "sh_live",
      })
      await settle(() => f.store.state().team?.shells[0]?.status === "exited")
      expect(shellReads).toBe(3)
      expect(f.store.state().team?.shells[0]?.status).toBe("exited")

      const settledHtml = renderOverviewWithStore(f.store)
      expect(settledHtml).not.toContain('data-task-id="sh_live"')
    } finally {
      f.cleanup()
    }
  })
})
