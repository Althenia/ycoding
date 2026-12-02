import { expect, test } from "bun:test"
import type { Frame } from "../../../apps/shared/src/protocol/v5"
import { harness } from "./support/relay"

function offlineNotices(frames: readonly { frame?: Frame }[]) {
  return frames.flatMap(({ frame }) => {
    if (frame?.body.case !== "control") return []
    const kind = frame.body.value.kind
    if (kind.case !== "notice" || kind.value.kind.case !== "offline") return []
    return [kind.value.kind.value.atMs]
  })
}

test("a request that finds no agent gets the offline notice, then the 1012 close, in that order", async () => {
  const order: string[] = []
  let closes = () => 0
  const h = await harness({
    start: 7_000,
    send: (id) => order.push(`send:${id}:closes=${closes()}`),
  })
  closes = () => h.close.length
  const client = await h.attach("client")
  h.request(client)
  order.length = 0
  await h.send("client")

  expect(h.close).toEqual([{ id: "client", code: 1012, reason: "EPOCH" }])
  expect(order).toEqual(["send:client:closes=0"])
  expect(offlineNotices(h.receive("client"))).toEqual([7_000n])
})

test("the offline notice carries the relay clock at the moment it saw no agent", async () => {
  const h = await harness({ start: 1_000 })
  const client = await h.attach("client")
  h.at(41_234)
  h.request(client)
  await h.send("client")

  expect(offlineNotices(h.receive("client"))).toEqual([41_234n])
  expect(h.close.map((entry) => entry.code)).toEqual([1012])
})

test("the immediate offline notice raises no push or page alert and reaches only the requesting peer", async () => {
  const pushes: unknown[] = []
  const h = await harness({ notifyPush: async (_owner, event) => { pushes.push(event); return [] } })
  const bystander = await h.attach("bystander")
  const client = await h.attach("client")
  h.request(client)
  await h.send("client")
  await Bun.sleep(20)

  const frames = h.receive("client")
  expect(offlineNotices(frames)).toHaveLength(1)
  const presented = frames.flatMap(({ frame }) =>
    frame?.body.case === "control" && frame.body.value.kind.case === "notice" && frame.body.value.kind.value.kind.case === "present"
      ? [frame.body.value.kind.value.kind.value] : [])
  expect(presented).toEqual([])
  expect(pushes).toEqual([])
  expect(offlineNotices(h.receive("bystander"))).toEqual([])
  expect(h.close.map((entry) => entry.id)).toEqual(["client"])
  expect(bystander.state).toBe("established")
})
