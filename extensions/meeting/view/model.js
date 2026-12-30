export function readCredentials(hash) {
  const values = new URLSearchParams(hash.replace(/^#/, ""))
  const fields = [...values.keys()]
  const credential = /^[0-9a-f]{64}$/
  if (new Set(fields).size !== fields.length || fields.some((field) => !["key", "owner"].includes(field)))
    return undefined
  const key = values.get("key")
  if (!credential.test(key ?? "")) return undefined
  const owner = values.get("owner")
  if (owner !== null && !credential.test(owner)) return undefined
  return owner ? { key, owner } : { key }
}

export function encodeModelChoice(providerID, id) {
  return JSON.stringify([providerID, id])
}

export function decodeModelChoice(value) {
  try {
    const parsed = JSON.parse(value)
    return Array.isArray(parsed) &&
      parsed.length === 2 &&
      parsed.every((part) => typeof part === "string" && part.length > 0)
      ? { providerID: parsed[0], id: parsed[1] }
      : undefined
  } catch {
    return undefined
  }
}

export function resolveAskSelection(selected, loaded) {
  if (
    selected === "inherit" ||
    !loaded ||
    typeof loaded !== "object" ||
    typeof loaded.profile !== "string" ||
    !loaded.profile ||
    selected.providerID !== loaded.providerID
  )
    return selected
  return { ...selected, profile: loaded.profile }
}

export function ownerModelStatus(model) {
  if (!model || (typeof model.enabled !== "boolean" && typeof model.status !== "string")) return "Unreported"
  if (model.enabled === false) return "Unavailable · disabled in catalog"
  if (model.status === "deprecated") return "Unavailable · deprecated"
  return "Available"
}

export function ownerBindingStatus(binding, servers) {
  const server = (Array.isArray(servers) ? servers : []).find((item) => item?.name === binding?.server)
  const state = !server?.status
    ? "Server unreported"
    : server.status === "connected"
      ? "Server connected"
      : `Server ${server.status}`
  if (!binding?.write) return state
  const capability =
    binding.writeCapability === "revision-aware"
      ? " · revision-aware"
      : binding.writeCapability === "manual-only"
        ? " · manual proposals only"
        : binding.writeCapability === "unavailable"
          ? " · write tool unavailable"
          : ""
  return `${state} · write requires approval${capability}`
}

export function chatNoteDraft(previous, sender, text, createID) {
  if (previous?.sender === sender && previous.text === text) return previous
  return { sender, text, noteID: createID() }
}

export function formatSeconds(value) {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? `${value.toFixed(1)} s` : "Unreported"
}

export function describeView(view) {
  const meeting = view.meeting
  const audioFailed = !!view.audio?.error
  const analysisFailed = view.analysis?.status === "error"
  const degraded = !!view.health?.warning || (typeof view.audio?.backlog === "number" && view.audio.backlog > 1)
  const status =
    meeting?.status === "recording"
      ? view.audio?.captureState === "paused"
        ? "Paused"
        : view.audio?.captureState === "flowing"
          ? "REC · Recording"
          : "Waiting for audio"
      : audioFailed
        ? "Capture stopped · audio failed"
        : analysisFailed
          ? "Analysis failed"
          : meeting?.status === "ready"
            ? "Ready · nothing is recording"
            : meeting?.status === "stopping"
              ? "Finalizing audio"
              : ["stopped", "interrupted"].includes(meeting?.status) && view.analysis?.status === "analyzing"
                ? "Finalizing analysis"
                : meeting?.status === "stopped" && view.summary?.final
                  ? "Summary ready"
                  : meeting?.status === "interrupted"
                    ? "Capture interrupted"
                    : meeting?.status === "error"
                      ? "Meeting error"
                      : meeting?.status === "stopped"
                        ? "Capture stopped"
                        : "Waiting for a meeting"
  return {
    phase:
      meeting?.status === "recording"
        ? "live"
        : audioFailed || analysisFailed || ["interrupted", "error"].includes(meeting?.status)
          ? "recovery"
          : meeting?.status === "stopping" || (meeting?.status === "stopped" && view.analysis?.status === "analyzing")
            ? "finalizing"
            : meeting?.status === "stopped"
              ? "review"
              : "setup",
    status,
    tone: audioFailed || analysisFailed || view.health?.status === "error" ? "error" : degraded ? "warning" : "ready",
    health: view.health?.warning
      ? "Degraded"
      : ({ ready: "Ready", error: "Error", loading: "Loading", unloaded: "Unloaded" }[view.health?.status] ??
        "Unreported"),
    canStop: ["ready", "recording"].includes(meeting?.status),
    canRetry: audioFailed && typeof view.audio?.backlog === "number" && view.audio.backlog > 0,
    notice: audioFailed
      ? "Audio inference failed. Retry failed audio retained in this process. Capture remains stopped; recording requires a ready meeting on this page."
      : analysisFailed
        ? "Analysis failed; the transcript is retained. Use /meeting summary in the terminal to retry analysis."
        : meeting?.status === "interrupted"
          ? "The capture source disconnected. Re-arm the meeting in YCoding, then Start on this page."
          : meeting?.error ||
            view.health?.error ||
            view.health?.warning ||
            (degraded
              ? "Audio backlog is growing. Processing continues locally; stop and finalize if the delay persists."
              : ""),
    buffered: formatSeconds(view.audio?.bufferedSeconds),
    processed: formatSeconds(view.audio?.processedSeconds),
    backlog:
      typeof view.audio?.backlog === "number" && Number.isInteger(view.audio.backlog) && view.audio.backlog >= 0
        ? `${view.audio.backlog} chunks`
        : "Unreported",
    lag: "Unreported",
    remote: view.audio?.captureState || view.audio?.sources?.remote || "Unreported",
    microphone: view.audio?.sources?.microphone || "Unreported",
  }
}

export function formatSegmentSource(segment) {
  if (!segment || typeof segment !== "object") return "Source unreported"
  if (segment.source === "ocr") return "Screen text · OCR"
  if (segment.source === "visual") return "Visual observation"
  if (segment.track === "mixed") return "Mixed audio · speaker unknown"
  if (segment.track === "mic") return "Recorded microphone"
  if (segment.track && segment.source === "remote") return `Recorded audio · ${segment.track}`
  if (segment.source === "remote") return "Remote / Meet tab"
  if (segment.source === "microphone") return "You / microphone"
  if (segment.source === "chat") {
    const raw = typeof segment.speakerID === "string" && segment.speakerID ? segment.speakerID : "participant"
    return `Google Meet chat · ${raw.replace(/^chat:/, "") || "participant"}`
  }
  return "Source unreported"
}

const sourcePrefix = {
  segment: "segment",
  chat: "chat",
  skill: "skill",
  document: "doc",
  mcp: "mcp",
  knowledge: "knowledge",
}

export function formatQuestionSources(sources) {
  const refs = Array.isArray(sources) ? sources : []
  const parts = ["Context"]
  for (const ref of refs) {
    if (!ref || typeof ref !== "object" || typeof ref.id !== "string" || !ref.id) continue
    const prefix = typeof ref.kind === "string" && ref.kind ? (sourcePrefix[ref.kind] ?? ref.kind) : "ref"
    parts.push(`${prefix}:${ref.id}`)
  }
  return parts.join(" · ")
}

export function catchupPayload(question) {
  const trimmed = typeof question === "string" ? question.trim() : ""
  return trimmed ? { mode: "catchup", question: trimmed } : { mode: "catchup" }
}

export function formatChatAuthor(entry) {
  if (entry && typeof entry === "object" && entry.mode === "catchup")
    return entry.question ? `You · Catch me up · ${entry.question}` : "You · Catch me up"
  const question = entry && typeof entry === "object" && entry.question ? entry.question : ""
  return `You · ${question || "Question unreported"}`
}

export function canCatchup(state) {
  return !!(state && state.hasTranscript === true && state.busy !== true)
}

export function questionError(error) {
  return (
    {
      busy: "Only one question can be answered at a time. Wait for the pending answer.",
      no_transcript: "No transcript is available yet. Start recording on this page and wait for text, then retry.",
      select_meeting: "No meeting is selected. Arm a meeting in YCoding, then reopen its view.",
      invalid_question: "Enter a question of at most 2,000 characters.",
      unauthorized: "This view key is invalid. Reopen the meeting from YCoding.",
      ask_unavailable: "Ask AI is unavailable in this runtime. Reopen the meeting from YCoding.",
      answer_failed: "The AI provider could not answer. Retry the same question when the provider is available.",
    }[error] ?? "Could not answer. Retry when the runtime is ready."
  )
}

export function startPlan(view, microphone) {
  const offer = view?.audio?.offer
  const native = offer ? offer.source === "system-audio" : view?.audio?.native === true && !microphone
  if (offer)
    return {
      native,
      label: native ? "Start · capture system audio" : "Start · choose Meet tab",
      hint: `Start shares ${native ? "this Mac’s system audio, including other apps" : "audio from the tab you choose"} ${offer.microphone ? "and your microphone" : "without your microphone"} for this meeting only. Keep this page open.`,
    }
  return native
    ? {
        native,
        label: "Start · capture system audio",
        hint: "Start records this Mac’s system audio, including the Meet call, until you stop. macOS may ask for System Audio Recording permission. This tab must stay open while recording.",
      }
    : {
        native,
        label: "Start · choose Meet tab",
        hint: "Start shares tab audio in one click. This tab must stay open while recording.",
      }
}
