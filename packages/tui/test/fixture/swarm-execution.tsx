/** @jsxImportSource @opentui/solid */
import { testRender } from "@opentui/solid"
import type { JSX } from "solid-js"
import fixture from "../../../protocol/test/fixtures/swarm-execution.json"
import { ConfigProvider } from "../../src/config"
import { ClientProvider } from "../../src/context/client"
import { CoordinationProvider } from "../../src/context/coordination"
import { Keymap } from "../../src/context/keymap"
import { RouteProvider } from "../../src/context/route"
import { ThemeProvider } from "../../src/context/theme"
import { SWARM_BOARD_COMMAND, SwarmBoard, SwarmStatusRow, useSwarmAvailable } from "../../src/routes/session/swarm-board"
import { DialogProvider, useDialog } from "../../src/ui/dialog"
import { ToastProvider } from "../../src/ui/toast"
import { createApi, createEventStream, createFetch, json } from "./tui-client"
import { TestTuiContexts } from "./tui-environment"
import { createTuiResolvedConfig } from "./tui-runtime"

export type Expected = {
  id: string
  title: string
  role: string
  state: string
  reason?: string
  running?: boolean
  children?: Expected[]
}

export type FeedExpectation = { eventID: string; type: string; label: string; sessionID: string; summary: string }

export const { events, expected, blockedEventIndex } = fixture as unknown as {
  blockedEventIndex: number
  events: Array<Record<string, any>>
  expected: {
    masterID: string
    hierarchy: Expected
    states: Record<string, string>
    counts: Record<string, number>
    summary: string
    blocked: Array<{ id: string; parentID: string; agent: string; reason: string; message: string; running: boolean }>
    statusRow: { active: number; waiting: number; blocked: number; text: string }
    feed: FeedExpectation[]
  }
}

export const recorded = events.filter((_, index) => index !== blockedEventIndex)
const blockedRequest = events[blockedEventIndex]!

/**
 * The generated wire codec for the blocked-request event is absent in this tree, so that one event joins
 * the decoded stream at its recorded position; every other event travels through the wire codec.
 */
export function withBlockedRequest(api: ReturnType<typeof createApi>) {
  type Subscribe = typeof api.event.subscribe
  const subscribe: Subscribe = (options) =>
    (async function* () {
      let delivered = 0
      for await (const event of api.event.subscribe(options)) {
        yield event
        if (event.type !== "server.connected" && ++delivered === blockedEventIndex) yield blockedRequest as never
      }
    })()
  return new Proxy(api, {
    get: (target, key) => (key === "event" ? { ...target.event, subscribe } : Reflect.get(target, key)),
  })
}

export const flatten = (node: Expected, depth = 0): Array<Expected & { depth: number }> => [
  { ...node, depth },
  ...(node.children ?? []).flatMap((child) => flatten(child, depth + 1)),
]

export const lineOf = (frame: string, text: string) => frame.split("\n").find((line) => line.includes(text)) ?? ""

function Board() {
  const dialog = useDialog()
  const available = useSwarmAvailable(() => expected.masterID)
  Keymap.createLayer(() => ({
    commands: [
      {
        title: "Open swarm board",
        id: SWARM_BOARD_COMMAND,
        group: "Session",
        enabled: available(),
        run: () => dialog.replace(() => <SwarmBoard sessionID={expected.masterID} />),
      },
    ],
  }))
  return <SwarmStatusRow sessionID={expected.masterID} />
}

export async function mountSwarm(body?: () => JSX.Element, size = { width: 110, height: 60 }) {
  const stream = createEventStream()
  const fetch = createFetch(async (url) => {
    if (url.pathname === "/api/location") {
      const directory = url.searchParams.get("location[directory]") ?? "/tmp/ycoding"
      return json({ directory, project: { id: "proj_test", directory } })
    }
    if (url.pathname === "/api/coordination") return json({ data: [] })
    if (url.pathname === "/api/session") return json({ data: [], cursor: {} })
    if (url.pathname.startsWith("/api/coordination"))
      return json({ _tag: "CoordinationError", reason: "unavailable" }, { status: 409 })
  }, stream)
  const app = await testRender(
    () => (
      <TestTuiContexts>
        <ConfigProvider config={createTuiResolvedConfig()}>
          <Keymap.Provider>
            <ClientProvider api={withBlockedRequest(createApi(fetch.fetch))}>
              <ThemeProvider mode="dark" source={{ discover: () => Promise.resolve({}) }}>
                <RouteProvider initialRoute={{ type: "home" }}>
                  <ToastProvider>
                    <CoordinationProvider>
                      <DialogProvider>{body ? body() : <Board />}</DialogProvider>
                    </CoordinationProvider>
                  </ToastProvider>
                </RouteProvider>
              </ThemeProvider>
            </ClientProvider>
          </Keymap.Provider>
        </ConfigProvider>
      </TestTuiContexts>
    ),
    size,
  )
  app.renderer.start()
  return { app, stream }
}
