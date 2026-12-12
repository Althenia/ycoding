/** @jsxImportSource @opentui/solid */
import { expect, test } from "bun:test"
import { testRender } from "@opentui/solid"
import { createSignal, Show } from "solid-js"
import { ClientProvider, useClient } from "../../src/context/client"
import { DataProvider, useData } from "../../src/context/data"
import { LogProvider } from "../../src/context/log"
import { createApi, createEventStream, createFetch, json } from "../fixture/tui-client"
import { TestTuiContexts } from "../fixture/tui-environment"

test("an interrupted background form read renders the recovered form without a transport error", async () => {
  const sessionID = "ses_transport_recovery"
  const events = createEventStream()
  const requested = Promise.withResolvers<void>()
  const release = Promise.withResolvers<void>()
  let attempts = 0
  const fixture = createFetch(async (url) => {
    if (url.pathname !== `/api/session/${sessionID}/form`) return undefined
    const attempt = ++attempts
    if (attempt === 1) {
      requested.resolve()
      await release.promise
    }
    return json({
      data: [
        {
          id: `frm_attempt_${attempt}`,
          sessionID,
          title: "Recovered form",
          fields: [{ key: "authorization", type: "external", url: "https://example.invalid" }],
        },
      ],
    })
  }, events)
  const api = createApi(fixture.fetch)
  let data!: ReturnType<typeof useData>
  let client!: ReturnType<typeof useClient>
  function Probe() {
    data = useData()
    client = useClient()
    return (
      <text>
        {data.session.form
          .list(sessionID)
          ?.map((form) => form.title)
          .join(", ") ?? "Waiting for forms"}
      </text>
    )
  }
  const screen = await testRender(
    () => (
      <TestTuiContexts>
        <ClientProvider api={api}>
          <DataProvider>
            <Probe />
          </DataProvider>
        </ClientProvider>
      </TestTuiContexts>
    ),
    { width: 80, height: 5 },
  )
  try {
    await screen.waitFor(() => client.connection.status() === "connected")
    const read = data.session.form.sync(sessionID)
    void read.catch(() => undefined)
    await requested.promise
    events.disconnect()
    await screen.waitFor(() => client.connection.status() === "reconnecting")
    await screen.renderOnce()
    expect(screen.captureCharFrame()).toContain("Waiting for forms")
    release.resolve()
    await read
    await screen.renderOnce()
    expect(screen.captureCharFrame()).toContain("Recovered form")
    expect(screen.captureCharFrame()).not.toContain("may not have completed")
    expect(data.session.form.list(sessionID)?.map((form) => form.id)).toEqual(["frm_attempt_2"])
    expect(attempts).toBe(2)
  } finally {
    release.resolve()
    screen.renderer.destroy()
  }
})

test("the TUI keeps the event connection timeout as the reconnect diagnostic", async () => {
  const api = createApi(createFetch(undefined, createEventStream({ ready: false })).fetch)
  const disconnected = Promise.withResolvers<void>()
  function Probe() {
    const client = useClient()
    return <text>{client.connection.error()}</text>
  }
  const screen = await testRender(
    () => (
      <LogProvider
        log={(_, message) => {
          if (message === "event stream disconnected") disconnected.resolve()
        }}
      >
        <ClientProvider api={api}>
          <Probe />
        </ClientProvider>
      </LogProvider>
    ),
    { width: 80, height: 5 },
  )
  try {
    await disconnected.promise
    await screen.renderOnce()
    expect(screen.captureCharFrame()).toContain("Timed out connecting to server")
  } finally {
    screen.renderer.destroy()
  }
})

test("disposing the TUI during server.connected prevents a stale connected state", async () => {
  const api = createApi()
  const [mounted, setMounted] = createSignal(true)
  const disposed = Promise.withResolvers<void>()
  let client!: ReturnType<typeof useClient>
  function Probe() {
    client = useClient()
    client.event.on("server.connected", () => {
      setMounted(false)
      disposed.resolve()
    })
    return <text>{client.connection.status()}</text>
  }
  const screen = await testRender(
    () => (
      <LogProvider log={() => {}}>
        <Show when={mounted()} fallback={<text>Closed</text>}>
          <ClientProvider api={api}>
            <Probe />
          </ClientProvider>
        </Show>
      </LogProvider>
    ),
    { width: 80, height: 5 },
  )
  try {
    await disposed.promise
    await screen.renderOnce()
    expect(screen.captureCharFrame()).toContain("Closed")
    expect(client.connection.status()).toBe("connecting")
  } finally {
    screen.renderer.destroy()
  }
})
