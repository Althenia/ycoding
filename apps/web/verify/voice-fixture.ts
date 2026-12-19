import { VoiceStartError, type ProviderAuthInfo, type VoiceEvent, type VoiceOptions, type VoiceStream } from "@ycoding-ai/remote"

export function voiceFixture() {
  const starts: Pick<VoiceOptions, "sessionID" | "provider" | "clientEpoch">[] = []
  const checks: Omit<VoiceOptions, "signal">[] = []
  const named = { google: ["studio"], openai: ["work"] }
  const absent = new Set<string>()
  const actions: (string | boolean | number)[][] = []
  let frames = 0
  let nonzero = false
  let current: ReadableStreamDefaultController<VoiceEvent> | undefined
  const api = {
    report: () => ({ starts, checks, actions, frames, nonzero }),
    runtimeLacks: (name: string, lacks: boolean) => { if (lacks) absent.add(name); else absent.delete(name) },
    play: () => {
      const pcm = new Uint8Array(960)
      for (let frame = 0; frame < 35; frame++) current?.enqueue({ type: "audio", outputID: "fixture_reply", pcm })
    },
  }
  return {
    api,
    integrations: () => Object.entries(named).map(([id, names]) => ({ id, name: id, providers: [id], methods: [], profiles: names.map((name) => ({ name, active: false, kind: "key" as const, status: "connected" as const })) })) satisfies ProviderAuthInfo[],
    async startVoice(input: VoiceOptions): Promise<VoiceStream> {
      if (input.check) {
        const { signal: _signal, ...request } = input
        checks.push(request)
        const serverProfile = input.provider === "openaiRealtime" ? named.openai[0] : named.google[0]
        if (serverProfile && absent.has(serverProfile)) throw new VoiceStartError("unavailable")
        return {
          conversationID: "110e8400-e29b-41d4-a716-446655440001",
          async *[Symbol.asyncIterator]() { yield { type: "end" as const } },
          sendAudio: () => { throw new Error("a route check carries no audio") },
          mute: () => undefined,
          interrupt: () => undefined,
          stop: () => undefined,
        }
      }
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
