import type { VoiceEvent, VoiceOptions, VoiceStream } from "@ycoding-ai/remote"

export function voiceFixture() {
  const starts: Pick<VoiceOptions, "sessionID" | "provider" | "clientEpoch">[] = []
  const actions: (string | boolean | number)[][] = []
  let frames = 0
  let nonzero = false
  let current: ReadableStreamDefaultController<VoiceEvent> | undefined
  const api = {
    report: () => ({ starts, actions, frames, nonzero }),
    play: () => {
      const pcm = new Uint8Array(960)
      for (let frame = 0; frame < 35; frame++) current?.enqueue({ type: "audio", outputID: "fixture_reply", pcm })
    },
  }
  return {
    api,
    async startVoice(input: VoiceOptions): Promise<VoiceStream> {
      if (current || input.signal?.aborted) throw new Error("unexpected voice start")
      starts.push({ sessionID: input.sessionID, provider: input.provider, clientEpoch: input.clientEpoch })
      const events = new ReadableStream<VoiceEvent>({ start: (controller) => { current = controller } }).getReader()
      const stop = () => {
        if (!current) return
        actions.push(["stop"])
        current.close()
        current = undefined
        input.signal?.removeEventListener("abort", stop)
      }
      input.signal?.addEventListener("abort", stop, { once: true })
      return {
        conversationID: "110e8400-e29b-41d4-a716-446655440000",
        async *[Symbol.asyncIterator]() {
          for (;;) {
            const event = await events.read()
            if (event.done) return
            yield event.value
          }
        },
        sendAudio: (pcm) => {
          if (!current || pcm.byteLength !== 960) throw new Error("unexpected voice PCM")
          frames += 1
          nonzero ||= pcm.some((byte) => byte !== 0)
        },
        mute: (muted) => { actions.push(["mute", muted]) },
        interrupt: (id, played) => { actions.push(["interrupt", id, played]) },
        stop,
      }
    },
  }
}
