import { expect, test } from "bun:test"
import { Connector_ErrorSchema, create, encodeStrict, ResultSchema, Settlement, TypedPayloadSchema } from "@ycoding-ai/remote"
import { storeTracksFixture } from "../../test/tracks-store"
import { writeWireMessage } from "./wire"

type Peer = Parameters<NonNullable<NonNullable<Parameters<typeof storeTracksFixture>[0]>["respond"]>>[2]
type Dispatch = Parameters<NonNullable<NonNullable<Parameters<typeof storeTracksFixture>[0]>["respond"]>>[1]

async function withPrompts(run: (input: {
  readonly fixture: ReturnType<typeof storeTracksFixture>
  readonly requested: string[]
  readonly held: { readonly text: string; readonly accept: () => void; readonly refuse: (code: string) => void; readonly reject: () => void }[]
}) => Promise<void>) {
  const requested: string[] = []
  const held: { text: string; accept: () => void; refuse: (code: string) => void; reject: () => void }[] = []
  const fixture = storeTracksFixture({ respond: (request, dispatch: Dispatch, peer: Peer) => {
    if (request.operation !== "session.prompt" && request.operation !== "session.skill") return false
    const text = request.operation === "session.skill" ? `skill ${String(request.input?.skill)}` : String(request.input?.text)
    requested.push(text)
    held.push({
      text,
      accept: () => peer.result(dispatch, { data: { id: request.input?.id, sessionID: "ses_a", type: "user", delivery: "queue", admittedSeq: 1 + requested.length, timeCreated: 1 + requested.length } }),
      reject: () => peer.error(dispatch, "ycoding.v5.InvalidRequestError", { _tag: "InvalidRequestError", kind: "invalid", message: "refused" }),
      refuse: (code) => peer.body({ case: "result", value: create(ResultSchema, {
        requestId: dispatch.requestID, operationId: dispatch.operation.operationId, settlement: Settlement.COMPLETED,
        outcome: { case: "error", value: create(TypedPayloadSchema, {
          typeName: Connector_ErrorSchema.typeName,
          payload: encodeStrict(Connector_ErrorSchema, writeWireMessage(Connector_ErrorSchema, { code, message: "refused" })),
        }) },
      }) }),
    })
    return true
  } })
  try {
    await fixture.flushMicrotasks()
    const selecting = fixture.store.selectSession("ses_a")
    await fixture.advance(0)
    await selecting
    await run({ fixture, requested, held })
  } finally { fixture.cleanup() }
}

const words = ["one", "two", "three"]

test("three prompts sent at once are requested one receipt after another, in order", () => withPrompts(async ({ fixture, requested, held }) => {
  await Promise.all(words.map((text) => fixture.store.sendPrompt({ text, delivery: "queue" })))
  await fixture.advance(0)
  expect(requested).toEqual(["one"])
  held[0]!.accept()
  await fixture.advance(0)
  expect(requested).toEqual(["one", "two"])
  held[1]!.accept()
  await fixture.advance(0)
  expect(requested).toEqual(words)
}))

test("a first prompt that is refused for now and sent again is not overtaken by the later ones", () => withPrompts(async ({ fixture, requested, held }) => {
  await Promise.all(words.map((text) => fixture.store.sendPrompt({ text, delivery: "queue" })))
  await fixture.advance(0)
  held[0]!.refuse("agent_unavailable")
  await fixture.advance(0)
  expect(requested).toEqual(["one"])
  await fixture.advance(200)
  expect(requested).toEqual(["one", "one"])
  expect(fixture.store.state().mutations.map((entry) => entry.input.text)).toEqual(words)
  held[1]!.accept()
  await fixture.advance(0)
  held[2]!.accept()
  await fixture.advance(0)
  expect(requested).toEqual(["one", "one", "two", "three"])
}))

test("a first prompt refused for good lets the later ones go on in order", () => withPrompts(async ({ fixture, requested, held }) => {
  await Promise.all(words.map((text) => fixture.store.sendPrompt({ text, delivery: "queue" })))
  await fixture.advance(0)
  held[0]!.reject()
  await fixture.advance(0)
  held[1]!.accept()
  await fixture.advance(0)
  expect(requested).toEqual(words)
}))

test("a refused skill load keeps retrying without holding back the message sent after it", () => withPrompts(async ({ fixture, requested, held }) => {
  await fixture.store.activateSkill("gone")
  await fixture.store.sendPrompt({ text: "after", delivery: "queue" })
  await fixture.advance(0)
  held[0]!.reject()
  await fixture.advance(0)
  expect(requested).toEqual(["skill gone", "after"])
  expect(fixture.store.state().mutations.find((entry) => entry.kind === "skill")?.state).toBe("sending")
}))

test("a waiting first prompt that is dismissed releases the later ones", () => withPrompts(async ({ fixture, requested, held }) => {
  await Promise.all(words.slice(0, 2).map((text) => fixture.store.sendPrompt({ text, delivery: "queue" })))
  await fixture.advance(0)
  held[0]!.refuse("agent_unavailable")
  await fixture.advance(0)
  const first = fixture.store.state().mutations.find((entry) => entry.input.text === "one")!
  fixture.store.dismissMutation(first.id)
  await fixture.advance(0)
  expect(requested).toEqual(["one", "two"])
}))
