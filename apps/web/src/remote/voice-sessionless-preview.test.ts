import { expect, test } from "bun:test"
import { VoiceStartError, type VoiceOptions, type VoiceStream } from "@ycoding-ai/remote"
import { createRemoteHttp } from "./http"
import { createNotificationDelivery } from "./notifications"
import { normalizeNotificationPreferences } from "./preferences"
import { createRemoteStore } from "./store"
import type {
  RemoteTransport,
  RemoteTransportHandlers,
  RemoteTransportStatus,
} from "../../../shared/src/remote/transport"
import { VisibilitySignals } from "../../test/tracks-store"

function fakeStream(conversationID: string): VoiceStream {
  return {
    conversationID,
    [Symbol.asyncIterator]: () => ({
      next: async () => ({ done: true, value: undefined }),
    }),
    sendAudio: () => {},
    mute: () => {},
    interrupt: () => {},
    stop: () => {},
  }
}

function createHarness() {
  const page = new VisibilitySignals()
  const win = new VisibilitySignals()
  const calls: VoiceOptions[] = []
  let setStatus: ((next: RemoteTransportStatus) => void) | undefined
  let currentStatus: RemoteTransportStatus = { kind: "idle" }
  const delivery = createNotificationDelivery({
    preferences: () => normalizeNotificationPreferences(undefined),
    desktop: { show: () => {}, dispose: () => {} },
    now: () => 1_000,
  })
  const store = createRemoteStore({
    http: createRemoteHttp(),
    batchMs: 0,
    now: () => 1_000,
    monotonicNow: () => 1_000,
    schedule: () => () => {},
    document: page,
    window: win,
    notificationDelivery: delivery,
    createTransport: (_deviceID, handlers: RemoteTransportHandlers): RemoteTransport => {
      setStatus = (next) => {
        currentStatus = next
        handlers.onStatus?.(next)
      }
      return {
        connect: () => {
          currentStatus = { kind: "connecting", attempt: 1 }
          handlers.onStatus?.(currentStatus)
        },
        close: () => {
          currentStatus = { kind: "closed", code: 1000, reason: "closed", retryable: false }
        },
        hasMatchingContract: () => true,
        request: async (operation) => {
          if (operation === "notice.subscribe") return { status: "ok", value: { notices: [], total: 0, unavailable: false } }
          if (operation === "workspace.list") return { status: "ok", value: { data: [] } }
          if (operation === "session.list") return { status: "ok", value: { data: { data: [], cursor: {} } } }
          if (operation === "session.status") return { status: "ok", value: { running: [], attention: [] } }
          if (operation === "telemetry.consent.get") return { status: "ok", value: { data: { noticeVersion: 1 } } }
          return { status: "ok", value: { data: {} } }
        },
        startVoice: async (options) => {
          calls.push(options)
          return fakeStream("voice_preview_1")
        },
        status: () => currentStatus,
        setPriority: () => {},
      }
    },
  })
  const connect = async () => {
    store.connect("dev_1")
    setStatus?.({ kind: "open" })
    await Promise.resolve()
    await Promise.resolve()
  }
  const disconnect = () => {
    setStatus?.({ kind: "closed", code: 1000, reason: "closed", retryable: false })
  }
  return { store, calls, connect, disconnect }
}

test("store.startVoice permits sessionless cloud preview on a connected machine with zero open sessions", async () => {
  const harness = createHarness()
  expect(harness.store.state().activeSessionID).toBeUndefined()
  await expect(
    harness.store.startVoice({
      sessionID: "__preview__",
      provider: "geminiLive",
      clientEpoch: "epoch_1",
      preview: true,
      profile: "work",
    }),
  ).rejects.toThrow(VoiceStartError)
  expect(harness.calls).toHaveLength(0)

  await harness.connect()
  expect(harness.store.state().activeSessionID).toBeUndefined()

  const stream = await harness.store.startVoice({
    sessionID: "__preview__",
    provider: "geminiLive",
    clientEpoch: "epoch_2",
    preview: true,
    profile: "work",
  })
  expect(stream.conversationID).toBe("voice_preview_1")
  expect(harness.calls).toHaveLength(1)
  expect(harness.calls[0]?.sessionID).toBe("__preview__")
  expect(harness.calls[0]?.preview).toBe(true)
  expect(harness.calls[0]?.profile).toBe("work")
})

test("store.startVoice refuses non-preview, check, or mismatched session requests without falling back", async () => {
  const harness = createHarness()
  await harness.connect()

  await expect(
    harness.store.startVoice({
      sessionID: "__preview__",
      provider: "openaiRealtime",
      clientEpoch: "epoch_non_preview",
      preview: false,
    }),
  ).rejects.toThrow(VoiceStartError)
  await expect(
    harness.store.startVoice({
      sessionID: "__preview__",
      provider: "openaiRealtime",
      clientEpoch: "epoch_check",
      preview: true,
      check: true,
    }),
  ).rejects.toThrow(VoiceStartError)
  await expect(
    harness.store.startVoice({
      sessionID: "ses_other",
      provider: "openaiRealtime",
      clientEpoch: "epoch_other",
      preview: true,
    }),
  ).rejects.toThrow(VoiceStartError)
  expect(harness.calls).toHaveLength(0)
})
