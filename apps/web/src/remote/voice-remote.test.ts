import { expect, test } from "bun:test"
import { VoiceStartError, type VoiceEvent, type VoiceOptions, type VoiceStream } from "@ycoding-ai/remote"
import { checkRemoteVoice } from "./voice-remote"

const input: VoiceOptions = { sessionID: "ses_1", provider: "geminiLive", clientEpoch: "check_epoch", profile: "studio" }

function machine(events: () => AsyncIterator<VoiceEvent>) {
  const calls: unknown[] = []
  const start = (options: VoiceOptions) => {
    calls.push(options.check)
    const stream: VoiceStream = { conversationID: "voice_1", sendAudio: () => undefined, mute: () => undefined, interrupt: () => undefined, stop: () => { calls.push("stop") }, [Symbol.asyncIterator]: events }
    return Promise.resolve(stream)
  }
  return { start, calls }
}

const once = (...items: VoiceEvent[]) => () => { const queue = [...items]; return { next: async () => queue.length ? { done: false as const, value: queue.shift()! } : { done: true as const, value: undefined } } }

test("only Ready followed at once by End approves a route check, and the check never carries audio", async () => {
  const run = machine(once({ type: "end" }))
  expect(await checkRemoteVoice(run.start, input)).toBeUndefined()
  expect(run.calls).toEqual([true, "stop"])
})

test("the check request is the caller's request with the check flag and nothing else", async () => {
  const seen: VoiceOptions[] = []
  const run = machine(once({ type: "end" }))
  await checkRemoteVoice((options) => { seen.push(options); return run.start(options) }, input)
  expect(seen).toEqual([{ sessionID: "ses_1", provider: "geminiLive", clientEpoch: "check_epoch", profile: "studio", check: true }])
  expect(input).not.toHaveProperty("check")
})

test("a stream that ends with nothing, throws, reports an error, or starts a conversation instead is refused and stopped", async () => {
  const empty = machine(once())
  expect(await checkRemoteVoice(empty.start, input)).toContain("did not confirm")
  expect(empty.calls).toEqual([true, "stop"])
  const broken = machine(() => ({ next: () => Promise.reject(new Error("transport reset")) }))
  expect(await checkRemoteVoice(broken.start, input)).toContain("did not confirm")
  const denied = machine(once({ type: "error", error: "denied" }, { type: "end" }))
  expect(await checkRemoteVoice(denied.start, input)).toContain("did not allow")
  const conversation = machine(once({ type: "status", status: "listening" }, { type: "end" }))
  expect(await checkRemoteVoice(conversation.start, input)).toContain("did not confirm")
  expect(conversation.calls).toEqual([true, "stop"])
})

test("an older machine that ignores the check and keeps a conversation open is refused when it stays silent and its stream is stopped", async () => {
  const silent = machine(() => ({ next: () => new Promise<never>(() => undefined) }))
  expect(await checkRemoteVoice(silent.start, input, 20)).toContain("did not confirm")
  expect(silent.calls).toEqual([true, "stop"])
})

test("a refused, aborted or unreachable start settles with its typed message and never throws", async () => {
  expect(await checkRemoteVoice(() => Promise.reject(new VoiceStartError("unavailable")), input)).toContain("unavailable")
  expect(await checkRemoteVoice(() => Promise.reject(new VoiceStartError("denied")), input)).toContain("did not allow")
  expect(await checkRemoteVoice(() => Promise.reject(new Error("socket closed")), input)).toContain("did not confirm")
})
