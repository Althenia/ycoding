import { createEffect, createMemo, createSignal, on, onCleanup, onMount, Show, untrack } from "solid-js"
import { browserStorage, readStored, writeStored } from "../../../../lib/storage"
import { openVoiceAudio } from "../../../voice-audio"
import { playAttentionCue } from "../../../voice-audition"
import { readVoiceOutput, voiceOutputKey } from "../../../voice-output"
import {
  chooseVoicePreferences, composerVoiceBusy, cues, locales,
  personas, SESSIONLESS_PREVIEW_ID, setConversationBusy, setVoiceSessionlessPreviewRoute, setVoiceSettingsOpen, stepSpeed, voiceChatPlan,
  voiceConnection, voicePreferences, voiceReadiness, voiceRoute, voiceSelection, voiceSessionlessPreviewRoute,
  voiceSourceChange, voiceSourceOptions, type VoicePreferences,
} from "../../../voice-preference"
import { checkRemoteVoice, openRemoteVoice, remoteVoiceError } from "../../../voice-remote"
import { createVoiceSession, playVoiceTransitionCue, voiceScope, type VoiceSessionState } from "../../../voice-session"
import { cloudPreviewDisclosure, resolveVoiceScreen, VoiceAccountPicker, VoiceAudioDialog } from "../../voice-audio-settings"
import { createVoiceSettingsSectionModel } from "../../voice-audio-settings-section"
import { createVoiceOutput } from "../../voice-output"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import type { PhoneProps } from "../contract"
import { Confirm, Pick, SignalPlot, SoundCard, useDetail } from "./shared"

const microphoneKey = "ycoding.voice.input"
const selectedInput = () => readStored(browserStorage(), microphoneKey, value => value) ?? ""

function InputDevice(props: { cancel: () => void }) {
  const [choice, select] = createSignal(selectedInput())
  const [devices, setDevices] = createSignal<readonly MediaDeviceInfo[]>([])
  const [reading, setReading] = createSignal(false)
  const [notice, setNotice] = createSignal("")
  const available = () => devices().some(item => item.deviceId === choice()) || choice() === ""
  onMount(() => {
    const manager = navigator.mediaDevices
    let generation = 0
    const read = () => {
      if (!manager?.enumerateDevices) {
        setNotice("This browser cannot list microphones. Check device permissions.")
        return
      }
      const current = ++generation
      setReading(true)
      void manager.enumerateDevices().then(rows => {
        if (current !== generation) return
        setDevices(rows.filter(row => row.kind === "audioinput" && row.deviceId && row.deviceId !== "default"))
        setNotice("")
      }, () => {
        if (current !== generation) return
        setDevices([])
        setNotice("Could not list microphones. Check the browser’s device permissions.")
      }).finally(() => {
        if (current === generation) setReading(false)
      })
    }
    const sync = (event: StorageEvent) => {
      if (event.key && event.key !== microphoneKey && event.key !== voiceOutputKey) return
      props.cancel()
      select(selectedInput())
    }
    read()
    manager?.addEventListener?.("devicechange", read)
    window.addEventListener("storage", sync)
    onCleanup(() => {
      generation++
      manager?.removeEventListener?.("devicechange", read)
      window.removeEventListener("storage", sync)
    })
  })
  return <div aria-busy={reading()}>
    <Pick title="Input" label="Input device" value={choice()} options={[
      { id: "", label: "System default" },
      ...available() ? [] : [{ id: choice(), label: "Unavailable microphone", disabled: true }],
      ...devices().map((item, index) => ({ id: item.deviceId, label: item.label || `Microphone ${index + 1}` })),
    ]} onChange={id => {
      props.cancel()
      if (!writeStored(browserStorage(), microphoneKey, id)) {
        setNotice("Input not saved. Check browser storage.")
        return
      }
      select(id)
      setNotice("")
    }}/>
    <Show when={!reading() && !available()}><PhoneNotice error>The selected microphone is missing. Choose a different input before starting.</PhoneNotice></Show>
    <Show when={notice()}><PhoneNotice error>{notice()}</PhoneNotice></Show>
  </div>
}

export function VoiceSettings(props: PhoneProps) {
  const detail = useDetail(props)
  const model = createVoiceSettingsSectionModel({ readiness: voiceReadiness })
  const speakers = createVoiceOutput(model.cancel)
  const draft = model.draft
  const requested = () => props.target.screen && resolveVoiceScreen(props.target.screen) || undefined
  const voices = () => draft().source === "device"
    ? model.deviceVoices().map(item => ({ id: item.voiceURI, label: item.name }))
    : model.activeRoute().voices.map(item => ({ id: item.id, label: `${item.id} · ${item.description}` }))
  const save = (patch: Partial<VoicePreferences>) => {
    model.cancel()
    if (!chooseVoicePreferences({ ...draft(), ...patch })) props.notify("Saved for this tab only. Check browser storage.", true)
  }
  createEffect(() => {
    if (!detail.online() || untrack(voiceSessionlessPreviewRoute)) return
    const route = { sessionID: SESSIONLESS_PREVIEW_ID, start: detail.remote.store.startVoice }
    setVoiceSessionlessPreviewRoute(route)
    onCleanup(() => setVoiceSessionlessPreviewRoute(previous => previous === route ? undefined : previous))
  })
  createEffect(on(() => draft().locale, model.refreshDevices))
  onMount(() => {
    const hidden = () => { if (document.hidden) model.cancel() }
    globalThis.speechSynthesis?.addEventListener("voiceschanged", model.refreshDevices)
    document.addEventListener("visibilitychange", hidden)
    onCleanup(() => {
      model.cancel()
      globalThis.speechSynthesis?.removeEventListener("voiceschanged", model.refreshDevices)
      document.removeEventListener("visibilitychange", hidden)
    })
  })
  return <>
    <Pick title="Persona" value={draft().persona} options={personas} onChange={persona => save({ persona })}/>
    <InputDevice cancel={model.cancel}/>
    <div class="pd-pick"><span>Output</span>{speakers.control()}</div>
    <Pick title="Language" value={draft().locale} options={locales} onChange={locale => save({ locale })}/>
    <PhoneRow title="Voice preview" label="Voice preview" value="Open" icon="microphone" tone="tool" onClick={() => props.go("voice", { sessionID: detail.session()?.id })}/>
    <PhoneSection title="Speech & sounds"/>
    <Show when={requested()?.provider}>{choice => <PhoneNotice>{voiceRoute(choice()).label} was requested. Select it below if your machine offers it.</PhoneNotice>}</Show>
    <Pick title="Voice service" value={draft().source} options={voiceSourceOptions(voiceReadiness(), draft().source)} onChange={source => save(voiceSourceChange(source, voiceReadiness()))}/>
    <Show when={draft().source !== "device" && voiceReadiness()?.voiceRoutes}>
      <div class="pd-pick"><span>Account</span><VoiceAccountPicker readiness={voiceReadiness()} draft={draft()} onPick={routeToken => save({ routeToken })}/></div>
    </Show>
    <Show when={voices().length} fallback={<PhoneNotice>No voices for this language. Choose another language or service.</PhoneNotice>}>
      <Pick title="Voice" value={draft().voices[draft().source]} options={voices()} onChange={value => save({ voices: { ...draft().voices, [draft().source]: value } })}/>
    </Show>
    <Show when={model.activeRoute().speed}>
      <Pick title="Speed" value={String(draft().speed)} options={Array.from({ length: 12 }, (_, i) => ({ id: String(stepSpeed(75, i)), label: `${stepSpeed(75, i)}%` }))} onChange={value => save({ speed: Number(value) })}/>
    </Show>
    <Pick title="Sounds" value={draft().cue} options={cues} onChange={cue => save({ cue })}/>
    <div class="pd-stack">
      <p class="pd-detail">{speakers.hint()}</p>
      <PhoneNotice error={!!model.errorMessage()}>{model.errorMessage() || model.subtitle()}</PhoneNotice>
      <Show when={model.barLevels()}>{levels => <div class="pd-sample"><SignalPlot wave label="Sample audio" values={levels()}/></div>}</Show>
      <Show when={model.pendingDisclosure()} fallback={
        <PhoneButton disabled={!model.previewReady() && !model.playingKey()} onClick={model.togglePreview}>{model.playingKey() ? "Stop sample" : "Play sample"}</PhoneButton>
      }>{pending => <Confirm title="Cloud preview disclosure" submit="Allow cloud preview" tone="accent"
        disabled={!model.previewReady()} onCancel={model.cancel} onConfirm={model.allowCloudPreview}>
        {cloudPreviewDisclosure(pending().provider, pending().profile)}
      </Confirm>}</Show>
      <Show when={model.canRetry()}><PhoneButton tone="secondary" onClick={model.retry}>Retry sample</PhoneButton></Show>
    </div>
    <PhoneRow title="Spoken meeting responses" icon="audio-lines" onClick={() => props.go("speech")}/>
  </>
}

export function VoiceMenu(props: PhoneProps) {
  return <>
    <PhoneRow title="Start voice" icon="microphone" tone="tool" onClick={() => props.go("voice", props.target)}/>
    <PhoneRow title="Choose voice" icon="audio-lines" onClick={() => props.go("setvoice")}/>
    <PhoneRow title="Speech output" icon="settings" onClick={() => props.go("speech")}/>
  </>
}

export function VoicePage(props: PhoneProps) {
  const detail = useDetail(props)
  const [state, setState] = createSignal<VoiceSessionState>({ kind: "idle" })
  const [levels, setLevels] = createSignal<readonly number[]>([])
  const [input, setInput] = createSignal(selectedInput())
  const [output, setOutput] = createSignal(readVoiceOutput())
  const owner = createMemo(() => {
    const session = detail.session()
    if (!session || !detail.current() || detail.view()?.scope === "standalone" || !props.projects.connected() || !props.projects.ready() || props.projects.query().isError) return undefined
    return voiceScope(session, props.projects.membership())
  })
  const sessionID = () => owner() ? detail.session()?.id : undefined
  const plan = createMemo(() => voiceChatPlan(voicePreferences(), voiceConnection()?.machine, voiceReadiness()))
  const identity = createMemo(() => {
    const route = plan()
    const connection = voiceConnection()
    if (!sessionID() || !connection || composerVoiceBusy() || route.kind !== "cloud") return undefined
    const destination = JSON.stringify([detail.scope(), owner(), connection.key, route.provider, route.profile, route.routeToken, voiceReadiness()?.voiceRoutes?.revision, input(), output()])
    const selection = voiceSelection(voicePreferences(), route.provider, route.routeToken)
    return { destination, selection, key: JSON.stringify([destination, route.key, selection]) }
  }, undefined, { equals: (previous, next) => previous?.key === next?.key })
  const live = () => { const item = state(); return item.kind === "live" ? item : undefined }
  const busy = () => state().kind !== "idle" && state().kind !== "error"
  const changed = "The chat, audio device or voice service changed. Review the new selection before starting."
  let started: ReturnType<typeof identity>
  const sameDevices = () => selectedInput() === input() && readVoiceOutput() === output()
  const owns = (id: string, signal: AbortSignal) => !signal.aborted && !!started && identity() === started && sessionID() === id && sameDevices() && !document.hidden
  let cue: ReturnType<typeof playAttentionCue>
  const silence = () => { cue?.stop(); cue = undefined }
  const play = (sound: VoicePreferences["cue"], moment: "listen" | "done") => {
    silence()
    if (started && !document.hidden && sameDevices()) cue = playAttentionCue(sound, moment)
  }
  let lastFrame = -Infinity
  const voice = createVoiceSession({
    onState: next => {
      const previous = state().kind
      setState(next)
      setConversationBusy(busy())
      if (next.kind !== "live" || next.muted) setLevels([])
      if (next.kind === "error") { started = undefined; silence() }
      playVoiceTransitionCue(next.kind, previous, voicePreferences().cue, play)
    },
    refuse: async (provider, selection, id, signal) => {
      if (!owns(id, signal)) return changed
      const verdict = await checkRemoteVoice(detail.remote.store.startVoice, { sessionID: id, provider, clientEpoch: crypto.randomUUID(), ...selection, signal })
      return owns(id, signal) ? verdict : changed
    },
    openAudio: (events, signal) => {
      const id = sessionID()
      if (!id || !owns(id, signal)) return Promise.reject(new Error(changed))
      return openVoiceAudio(pcm => {
        if (signal.aborted || document.hidden || !started) return
        events.frame(pcm)
        const now = performance.now()
        if (!live() || live()?.muted || signal.aborted || now - lastFrame < 80 || pcm.byteLength < 2) return
        lastFrame = now
        const frame = new DataView(pcm.buffer, pcm.byteOffset, pcm.byteLength)
        let energy = 0
        for (let i = 0; i + 1 < frame.byteLength; i += 2) energy += (frame.getInt16(i, true) / 32768) ** 2
        const rms = Math.sqrt(energy / (frame.byteLength / 2))
        setLevels(previous => [...previous.slice(-36), rms])
      }, events.lost, events.playback, signal, input())
    },
    openStream: (request, receive, signal) => owns(request.sessionID, signal)
      ? openRemoteVoice(detail.remote.store.startVoice, request, receive, signal)
      : Promise.reject(new Error(changed)),
    streamError: remoteVoiceError,
  })
  const stop = () => {
    started = undefined
    silence()
    voice.stop()
  }
  const end = () => {
    voice.stop()
    started = undefined
  }
  const devicesChanged = () => {
    stop()
    setInput(selectedInput())
    setOutput(readVoiceOutput())
    setState({ kind: "error", message: changed })
  }
  const start = () => {
    const request = identity()
    const id = sessionID()
    const route = plan()
    if (busy() || !request || !id || document.hidden || route.kind !== "cloud") return
    if (!sameDevices()) return devicesChanged()
    silence()
    started = request
    const selection = request.selection
    void voice.start(id, route.provider, route.profile && !route.routeToken ? { ...selection, profile: route.profile } : selection)
  }
  createEffect(on(identity, next => {
    if (live() && started && next?.destination === started.destination) return
    const active = busy()
    stop()
    if (active) setState({ kind: "error", message: changed })
  }, { defer: true }))
  const hidden = () => { if (document.hidden) stop() }
  const sync = (event: StorageEvent) => {
    if (event.key && event.key !== microphoneKey && event.key !== voiceOutputKey) return
    devicesChanged()
  }
  window.addEventListener("pagehide", stop)
  window.addEventListener("storage", sync)
  document.addEventListener("visibilitychange", hidden)
  onCleanup(() => {
    window.removeEventListener("pagehide", stop)
    window.removeEventListener("storage", sync)
    document.removeEventListener("visibilitychange", hidden)
    setVoiceSettingsOpen(false)
    stop()
  })
  const status = () => {
    const item = state()
    if (item.kind === "live" && item.muted) return item.playing ? "Playing reply · muted" : "Microphone muted"
    if (item.kind === "live") return item.playing ? "Playing reply" : item.thinking ? "Preparing reply…" : "Listening"
    if (item.kind === "permission") return "Waiting for microphone permission…"
    if (item.kind === "connecting") return "Connecting…"
    const route = plan()
    if (route.kind === "disabled") return "Voice unavailable"
    return `${voiceRoute(route.kind === "cloud" ? route.provider : "device").label} · ${voicePreferences().locale === "th" ? "ไทย" : "English"}`
  }
  const reason = () => {
    const item = state()
    if (item.kind === "error") return item.message
    if (composerVoiceBusy()) return "End the current voice chat first."
    if (!sessionID()) return "Open a connected root chat or the active Project’s master chat before starting voice."
    const route = plan()
    return route.kind === "cloud" ? undefined : route.message
  }
  const routeNote = () => {
    const current = plan()
    return !busy() && current.kind === "cloud" && sessionID() ? current.disclosure : undefined
  }
  const action = () => busy() ? "End voice" : "Start voice"
  return <>
    <SoundCard title="Voice conversation" status={status()} values={levels()} gap={live()?.muted ? "Muted" : live() ? "Waiting for audio…" : "Microphone off"}>
      <Show when={live()}>{current =>
        <button type="button" class="phone-button" data-tone="secondary" aria-label={current().muted ? "Unmute microphone" : "Mute microphone"}
          aria-pressed={current().muted} onClick={() => voice.mute(!current().muted)}>{current().muted ? "Unmute" : "Mute"}</button>
      }</Show>
      <button type="button" class="phone-button" data-tone={busy() ? "danger" : "accent"} aria-label={action()} aria-pressed={busy()}
        aria-description={reason() ?? routeNote()} disabled={!busy() && !identity()} onClick={() => busy() ? end() : start()}>{action()}</button>
    </SoundCard>
    <Show when={reason()}>{text => <PhoneNotice error={state().kind === "error"}>{text()}</PhoneNotice>}</Show>
    <Show when={routeNote()}>{text => <p class="pd-detail">{text()}</p>}</Show>
    <PhoneSection title="Audio" action="Settings" onClick={() => setVoiceSettingsOpen(true)}/>
    <Show when={live()?.playing}><PhoneButton onClick={voice.interrupt}>Interrupt playback</PhoneButton></Show>
    <PhoneRow title="Output" icon="audio-lines" value={output() ? "Selected speaker" : "System default"} onClick={() => props.go("setvoice")}/>
    <PhoneRow title="Microphone" icon="microphone" value={input() ? "Selected input" : "System default"} onClick={() => props.go("setvoice")}/>
    <PhoneRow title={detail.session() ? "Return to chat" : "Choose a chat"} icon="chat" onClick={() => { const item = detail.session(); if (item) props.openSession(item.id); else props.tab("sessions") }}/>
    <VoiceAudioDialog/>
  </>
}
