import { expect, test } from "bun:test"

test("Voice capture uses only the selected input and leaves the system default unconstrained", async () => {
  const audio = await import("../../../voice-audio")
  const inputID = "selected microphone"
  expect(audio.voiceInputConstraints?.(inputID)).toEqual({ audio: { deviceId: { exact: inputID }, echoCancellation: true, channelCount: 1 }, video: false })
  const defaults = { audio: { echoCancellation: true, channelCount: 1 }, video: false }
  expect(audio.voiceInputConstraints()).toEqual(defaults)
  expect(audio.voiceInputConstraints("")).toEqual(defaults)
  const reason = new DOMException("Selection changed", "AbortError")
  const signal = AbortSignal.abort(reason)
  const result = await audio.openVoiceAudio(() => { throw new Error("Unexpected frame") }, () => { throw new Error("Unexpected loss") }, undefined, signal, inputID).catch((error: unknown) => error)
  expect(result).toBe(reason)
})
