import { expect, test } from "bun:test"
import { AttentionNeed, ControlSchema, create } from "../../../apps/shared/src/protocol/v5"
import type { Frame } from "../../../apps/shared/src/protocol/v5"
import type { Connection } from "../../../apps/shared/src/protocol/v5/connection"
import { frameReservation } from "../../../apps/shared/src/remote/index"
import { harness } from "./support/relay"

type Harness = Awaited<ReturnType<typeof harness>>

function status(attention: string[]): Frame["body"] {
  return {
    case: "control",
    value: create(ControlSchema, {
      kind: { case: "status", value: {
        running: ["ses_a"],
        attention,
        ...(attention.length === 0 ? {} : { details: { items: attention.map((sessionId) => ({ sessionId, need: AttentionNeed.PERMISSION })) } }),
      } },
    }),
  }
}

async function report(h: Harness, agent: Connection, attention: string[]) {
  const body = status(attention)
  agent.enqueue(body, frameReservation(body), h.now())
  await h.send("agent")
  h.receive("agent")
}

test("a permission that starts waiting on a connected computer stores exactly one notice", async () => {
  const h = await harness()
  const agent = await h.attach("agent", "agent")
  await report(h, agent, [])
  await report(h, agent, ["ses_a"])
  await report(h, agent, ["ses_a"])
  expect(h.notices.page().notices.map((notice) => [notice.category, notice.sessionID])).toEqual([["approval-requested", "ses_a"]])
})
