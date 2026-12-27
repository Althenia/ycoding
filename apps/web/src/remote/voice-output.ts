import { browserStorage, readStored, writeStored } from "../lib/storage"

export const voiceOutputKey = "ycoding.voice.output"
export const outputUnavailable = "Audio output is unavailable. Choose another output in Voice & audio and try again."

export function readVoiceOutput() {
  return readStored(browserStorage(), voiceOutputKey, value => value) ?? ""
}

export function saveVoiceOutput(id: string) {
  return writeStored(browserStorage(), voiceOutputKey, id)
}

export function supportsVoiceOutput(context: AudioContext): context is AudioContext & { setSinkId: (id: string) => Promise<void> } {
  return "setSinkId" in context && typeof context.setSinkId === "function"
}

function unavailable(): never {
  throw new DOMException(outputUnavailable, "AudioOutputError")
}

export function outputIssue(cause: unknown) {
  return cause instanceof DOMException && cause.name === "AudioOutputError" ? outputUnavailable : undefined
}

export async function routeVoiceOutput(context: AudioContext, id: string) {
  if (!id && (!("sinkId" in context) || context.sinkId === "")) return
  if (!supportsVoiceOutput(context)) unavailable()
  await Promise.resolve().then(() => context.setSinkId(id)).catch(unavailable)
  if ("sinkId" in context && context.sinkId !== id) unavailable()
}

export function watchVoiceOutput(context: AudioContext, id: string, lost: () => void) {
  if (!id || !("sinkId" in context)) return undefined
  if (context.sinkId !== id) unavailable()
  const changed = () => { if (context.sinkId !== id) lost() }
  context.addEventListener("sinkchange", changed)
  return () => context.removeEventListener("sinkchange", changed)
}
