import { expect, test } from "bun:test"
import { QueryClient, QueryObserver } from "@tanstack/solid-query"
import { createRemoteQueries, type RemoteLink } from "../queries"
import type { RemoteRequestOutcome } from "../transport"
import { childContextNotice } from "./focus-context-model"

const scope = { deviceID: "machine", generation: 1 }

function child(replies: Array<Promise<RemoteRequestOutcome>>) {
  const link = { request: () => replies.shift()! } as unknown as RemoteLink
  const client = new QueryClient()
  const options = createRemoteQueries(link, client).childSnapshot(scope, true, "ses_child", 1)
  const observer = new QueryObserver(client, client.defaultQueryOptions(options))
  const stop = observer.subscribe(() => {})
  const notice = (connected = true) => {
    const result = observer.getCurrentResult()
    return childContextNotice({ connected, fetching: result.isFetching, error: result.error })
  }
  const settled = async () => {
    for (let turn = 0; turn < 50 && observer.getCurrentResult().isFetching; turn++) await new Promise((done) => setTimeout(done, 1))
  }
  return { observer, notice, settled, stop }
}

test("a child context keeps loading while slow, names the failure, and loads again while a retry is in flight", async () => {
  const first = Promise.withResolvers<RemoteRequestOutcome>()
  const second = Promise.withResolvers<RemoteRequestOutcome>()
  const view = child([first.promise, second.promise])
  expect(view.notice()).toBe("Reading agent context snapshot…")

  first.resolve({ status: "unavailable", reason: "connection-changed" })
  await view.settled()
  expect(view.notice()).toBe(
    "Could not load this agent's context snapshot. Child conversation was not sent again because the connection changed. Check the current state, then try again.",
  )
  expect(view.notice(false)).toBe("Reconnecting. This agent's context loads when the machine is connected.")

  void view.observer.refetch()
  expect(view.notice()).toBe("Reading agent context snapshot…")
  second.resolve({ status: "failed", error: { code: "service_unavailable", message: "The machine is busy" } })
  await view.settled()
  expect(view.notice()).toBe("Could not load this agent's context snapshot. Child conversation: The machine is busy")
  view.stop()
})

test("a failed child context read is read again when the machine reconnects", async () => {
  const view = child([
    Promise.resolve({ status: "unavailable", reason: "not-connected" }),
    Promise.resolve({ status: "failed", error: { code: "service_unavailable", message: "Read again" } }),
  ])
  await view.settled()
  const options = view.observer.options
  view.observer.setOptions({ ...options, enabled: false })
  view.observer.setOptions({ ...options, enabled: true })
  await view.settled()
  expect(view.notice()).toBe("Could not load this agent's context snapshot. Child conversation: Read again")
  view.stop()
})
