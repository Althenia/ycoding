import { createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { readVoiceOutput, saveVoiceOutput, supportsVoiceOutput, voiceOutputKey } from "../voice-output"
import "./voice-output.css"

type Speaker = { readonly id: string; readonly label: string }

export function createVoiceOutput(cancel: () => void) {
  const [speakers, setSpeakers] = createSignal<readonly Speaker[]>([])
  const [selected, setSelected] = createSignal(readVoiceOutput())
  const [failed, setFailed] = createSignal(false)
  const missing = () => selected() !== "" && !speakers().some(speaker => speaker.id === selected())
  const available = () => speakers().length > 0 || selected() !== ""
  const change = (id: string) => {
    if (id === selected()) return
    cancel()
    const saved = saveVoiceOutput(id)
    setFailed(!saved)
    if (saved) setSelected(id)
  }
  onMount(() => {
    const devices = navigator.mediaDevices
    let generation = 0
    const refresh = () => {
      if (!devices?.enumerateDevices || typeof AudioContext === "undefined" || !supportsVoiceOutput(AudioContext.prototype)) return
      const current = ++generation
      void devices.enumerateDevices().then(list => {
        if (current !== generation) return
        const outputs = list.filter(item => item.kind === "audiooutput" && item.deviceId && item.deviceId !== "default")
        setSpeakers(outputs.map((item, index) => ({ id: item.deviceId, label: item.label || `Speaker ${index + 1}` })))
      }).catch(() => { if (current === generation) setSpeakers([]) })
    }
    const stored = (event: StorageEvent) => {
      if (event.key !== voiceOutputKey && event.key !== null) return
      cancel()
      setSelected(readVoiceOutput())
      setFailed(false)
    }
    refresh()
    devices?.addEventListener?.("devicechange", refresh)
    window.addEventListener("storage", stored)
    onCleanup(() => {
      generation++
      devices?.removeEventListener?.("devicechange", refresh)
      window.removeEventListener("storage", stored)
    })
  })
  const hint = () => {
    if (failed()) return "Output not saved. Check browser storage and try again."
    if (missing()) return "Selected output unavailable. Choose another speaker or System default."
    if (!available()) return "Uses the system audio route."
    return "Saved in this browser for the next call, sample or cue. Device voices use system audio."
  }
  const control = () => (
    <Show when={available()} fallback={<span class="voice-output__default">System default</span>}>
      <select class="voice-output__select" aria-label="Output device" value={selected()} onChange={event => {
        change(event.currentTarget.value)
        event.currentTarget.value = selected()
      }}>
        <option value="" selected={!selected()}>System default</option>
        <Show when={missing()}><option value={selected()} disabled selected>Unavailable output</option></Show>
        <For each={speakers()}>{speaker => <option value={speaker.id} selected={selected() === speaker.id}>{speaker.label}</option>}</For>
      </select>
    </Show>
  )
  return { control, hint, reset: () => change("") }
}
