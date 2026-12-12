/** @jsxImportSource @opentui/solid */
import { expect, test } from "bun:test"
import { testRender } from "@opentui/solid"
import { ClientProvider, useClient } from "../src/context/client"
import { createApi, createEventStream, createFetch, json } from "./fixture/tui-client"
import { TestTuiContexts } from "./fixture/tui-environment"

const outstanding = { data: [], running: ["ses_running"], waiting: [], failed: [], lost: [] }

async function mount(options: { hold: () => Promise<void> }) {
  const events = createEventStream()
  const reads: string[] = []
  const calls = createFetch(async (url) => {
    if (url.pathname !== "/api/session/outstanding") return undefined
    reads.push(url.pathname)
    if (reads.length === 1) await options.hold()
    return json(outstanding)
  }, events)
  let client!: ReturnType<typeof useClient>
  function Fixture() {
    client = useClient()
    return <text>client</text>
  }
  const app = await testRender(
    () => (
      <TestTuiContexts>
        <ClientProvider api={createApi(calls.fetch)}>
          <Fixture />
        </ClientProvider>
      </TestTuiContexts>
    ),
    { width: 20, height: 2 },
  )
  app.renderer.start()
  return { app, events, reads, client: () => client }
}

async function waitFor(condition: () => boolean, description: string) {
  const deadline = Date.now() + 5_000
  while (Date.now() < deadline) {
    if (condition()) return
    await Bun.sleep(10)
  }
  throw new Error(`timed out waiting for ${description}`)
}

test("an unsignalled read interrupted by a reconnect is read again once the event stream returns", async () => {
  const release = Promise.withResolvers<void>()
  const { app, events, reads, client } = await mount({ hold: () => release.promise })
  try {
    await waitFor(() => events.subscriptions() === 1, "connected event stream")
    const read = client().api.session.outstanding().catch((error: unknown) => error)
    await waitFor(() => reads.length === 1, "first read")
    events.disconnect()
    release.resolve()
    expect(await read).toMatchObject({ running: ["ses_running"] })
    expect(reads).toHaveLength(2)
  } finally {
    release.resolve()
    app.renderer.destroy()
    events.disconnect()
  }
}, 10_000)

test("disposing the client while a read waits for reconnect neither cancels nor resends it", async () => {
  const release = Promise.withResolvers<void>()
  const { app, events, reads, client } = await mount({ hold: () => release.promise })
  const settled = Symbol("settled")
  try {
    await waitFor(() => events.subscriptions() === 1, "connected event stream")
    const read = client().api.session.outstanding().then(() => settled, (error: unknown) => error)
    await waitFor(() => reads.length === 1, "first read")
    events.disconnect()
    release.resolve()
    app.renderer.destroy()
    expect(await Promise.race([read, Bun.sleep(300).then(() => "waiting")])).toBe("waiting")
    expect(reads).toHaveLength(1)
  } finally {
    release.resolve()
    events.disconnect()
  }
}, 10_000)
