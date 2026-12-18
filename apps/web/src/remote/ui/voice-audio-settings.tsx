import { createEffect, createSignal, For, on, onCleanup, onMount, Show, type JSX } from "solid-js"
import { browserAuditionEngine, createAudition, cueLevels, localVoices, renderCue, type AuditionRequest, type AuditionState, type CueMoment } from "../voice-audition"
import { cloudPreviewEngine, openPcmOutput } from "../voice-preview"
import { voiceBusy, chooseVoicePreferences, voicePreviewRoute, cues, defaultVoicePreferences, locales, personas, sampleLine, setVoiceSettingsOpen, voiceConnection, voicePreferences, voiceProfileChoices, voiceProfileProblem, voiceProfileReady, voiceProfileScope, voiceProfiles, voiceRoute, voiceSummaries, voiceSettingsOpen, voiceSources, type VoicePreferences } from "../voice-preference"
import "./voice-audio-settings.css"

type Tab = "voice" | "persona" | "sounds"
type Row = { readonly id: string; readonly label: string; readonly detail: string }

const bars = 96
const moments: readonly { readonly id: CueMoment; readonly label: string; readonly caption: string }[] = [
  { id: "listen", label: "Listen", caption: "Listening starts." },
  { id: "pause", label: "Pause", caption: "Live Control pauses." },
  { id: "done", label: "Done", caption: "The task finishes." },
]

function Glyph(props: { readonly name: "wave" | "play" | "stop" | "mute" | "check" | "close" | "chevron" | "persona" | "bell"; readonly class?: string }) {
  const shapes: Record<typeof props.name, JSX.Element> = {
    wave: <path d="M2 10v4m5-9v14m5-17v20m5-15v10m5-7v4" />,
    play: <path fill="currentColor" stroke="none" d="M6 4.5q0-2 2-1l12 7.5q1.45 1 0 2L8 20.5q-2 1-2-1Z" />,
    stop: <rect width="14" height="14" rx="3" x="5" y="5" fill="currentColor" stroke="none" />,
    mute: <path d="M3 9h4l5-4v14l-5-4H3zM16 10l5 5m0-5-5 5" />,
    check: <path d="m4 12 5 5L20 6" stroke-width="2.4" />,
    close: <path d="M5 5l14 14M5 19 19 5" />,
    chevron: <path d="m9 5 7 7-7 7" />,
    persona: <path d="M4 4h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H10l-5 4v-4H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2ZM7 9h10M7 13h6" />,
    bell: <path d="M5 10a7 7 0 0 1 14 0c0 5 2 5 2 7H3c0-2 2-2 2-7Zm4 10q3 3 6 0" />,
  }
  return <svg class={`voice-lab__icon ${props.class ?? ""}`} viewBox="0 0 24 24" aria-hidden="true">{shapes[props.name]}</svg>
}

const providerNames = { geminiLive: "Gemini Live", openaiRealtime: "OpenAI Realtime" } as const

const previewScope = () => {
  const connection = voiceConnection()
  const route = voicePreviewRoute()
  return connection && route ? voiceProfileScope(connection, route.sessionID) : ""
}

const previewEngine = () => browserAuditionEngine((request, events) => {
  const route = voicePreviewRoute()
  if (!route) throw new Error(`${providerNames[request.route]} previews play from the machine behind an open Session. Open a Session on a connected machine, or choose On this device.`)
  const scope = previewScope()
  if (!voiceProfileReady(voiceProfiles.directory(), scope, request.route, request.profile)) {
    void voiceProfiles.resolve(route.sessionID)
    throw new Error(voiceProfileProblem(voiceProfiles.directory(), scope, request.route, request.profile) ?? `The API key profile “${request.profile}” is still being checked on this machine. Play again in a moment.`)
  }
  return cloudPreviewEngine(route, openPcmOutput)(request, events)
})

export function VoiceAudioPanel(props: { readonly initial?: VoicePreferences; readonly onClose: () => void; readonly onSaved: (saved: VoicePreferences, persisted: boolean) => void }): JSX.Element {
  const [draft, setDraft] = createSignal<VoicePreferences>(props.initial ?? voicePreferences())
  const [tab, setTab] = createSignal<Tab>("voice")
  const [moment, setMoment] = createSignal<CueMoment>("listen")
  const [audition, setAudition] = createSignal<AuditionState>({ kind: "idle" })
  const [levels, setLevels] = createSignal<readonly number[] | undefined>()
  const [deviceVoices, setDeviceVoices] = createSignal<readonly SpeechSynthesisVoice[]>([])
  const [measuredKey, setMeasuredKey] = createSignal("")
  const player = createAudition(previewEngine(), setAudition, (pcm) => {
    const peaks: number[] = []
    for (let offset = 0; offset < pcm.length; offset += 240) {
      const peak = pcm.subarray(offset, offset + 240).reduce((value, sample) => Math.max(value, Math.abs(sample)), 0)
      peaks.push(Math.sqrt(peak))
    }
    setLevels((previous) => [...(previous ?? []), ...peaks].slice(-bars))
  })
  createEffect(on([voicePreviewRoute, voiceBusy], () => player.stop(), { defer: true }))
  const update = (change: Partial<VoicePreferences>) => {
    setLevels(undefined)
    setDraft((current) => ({ ...current, ...change }))
  }
  const route = () => voiceRoute(draft().source)
  const cloud = () => draft().source !== "device"
  const voiceID = () => draft().source === "device" ? draft().voices.device : draft().voices[draft().source as "geminiLive" | "openaiRealtime"]
  const localeTag = () => locales.find((locale) => locale.id === draft().locale)!.tag
  const deviceVoice = () => deviceVoices().find((voice) => voice.voiceURI === draft().voices.device)
  const voiceName = () => draft().source === "device" ? deviceVoice()?.name ?? "Choose a voice" : voiceID()
  const personaLabel = () => personas.find((persona) => persona.id === draft().persona)!.label
  const cueLabel = () => cues.find((cue) => cue.id === draft().cue)!.label
  const speaks = () => draft().source !== "device" || deviceVoice() !== undefined
  const playingKey = () => { const state = audition(); return state.kind === "playing" || state.kind === "loading" ? state.key : undefined }
  const refreshDevices = () => {
    const available = localVoices(localeTag())
    setDeviceVoices(available)
    if (draft().source === "device" && !available.some((voice) => voice.voiceURI === draft().voices.device) && available[0]) update({ voices: { ...draft().voices, device: available[0].voiceURI } })
  }
  const cloudSource = () => { const source = draft().source; return source === "device" ? undefined : source }
  const profile = () => { const source = cloudSource(); return source ? draft().profiles[source] : undefined }
  const profileChoices = () => { const source = cloudSource(); return source && voiceProfiles.directory().scope === previewScope() ? voiceProfileChoices(voiceProfiles.directory().integrations, source) : [] }
  const profileProblem = () => { const source = cloudSource(); return source ? voiceProfileProblem(voiceProfiles.directory(), previewScope(), source, profile()) : undefined }
  const lookupFailed = () => voiceProfiles.directory().phase === "failed" && voiceProfiles.directory().scope === previewScope()
  const retryLookup = () => { const route = voicePreviewRoute(); if (route) void voiceProfiles.resolve(route.sessionID, { refresh: true }) }
  const chooseProfile = (name: string) => {
    const source = cloudSource()
    if (!source) return
    player.stop()
    const profiles: { geminiLive?: string; openaiRealtime?: string } = { ...draft().profiles }
    if (name) profiles[source] = name
    else delete profiles[source]
    update({ profiles })
  }
  const speechRequest = (key: string): AuditionRequest => ({ key, route: draft().source, text: sampleLine(draft().persona, draft().locale), voice: voiceID(), persona: draft().persona, locale: localeTag(), speed: route().speed ? draft().speed : 100, ...(profile() ? { profile: profile() } : {}) })
  const cueRequest = (key: string): AuditionRequest | undefined => draft().cue === "off" ? undefined : { key, route: "cue", cue: draft().cue as "glass" | "felt", moment: moment() }
  const listen = (key: string) => {
    if (voiceBusy()) {
      setAudition({ kind: "error", key, message: "End voice chat to play samples. Saved choices apply to the next call." })
      return
    }
    const request = tab() === "sounds" ? cueRequest(key) : speechRequest(key)
    if (!request) return
    setMeasuredKey(key)
    if (request.route !== "cue") setLevels(undefined)
    player.play(request)
  }
  const choose = (key: string, change: Partial<VoicePreferences>) => {
    const again = playingKey() === key
    player.stop()
    update(change)
    if (!again) listen(key)
  }
  const switchTab = (next: Tab) => { player.stop(); setLevels(undefined); setTab(next); setMoment("listen") }
  const close = () => { player.stop(); props.onClose() }
  const save = () => {
    if (!speaks() || profileProblem() !== undefined) return
    player.stop()
    const saved = draft()
    props.onSaved(saved, chooseVoicePreferences(saved))
  }
  createEffect(() => {
    if (tab() !== "sounds") return
    const cue = draft().cue
    const selected = moment()
    setLevels(undefined)
    if (cue === "off" || typeof OfflineAudioContext === "undefined") return
    let current = true
    onCleanup(() => { current = false })
    void renderCue(cue, selected).then((buffer) => {
      if (current) setLevels(cueLevels(buffer, bars))
    }, () => undefined)
  })
  createEffect(() => {
    if (tab() !== "voice") return
    const selected = voiceID()
    const index = voiceRows().findIndex((row) => row.id === selected)
    queueMicrotask(() => {
      const list = document.querySelector(".voice-lab__voices")
      const row = list?.children.item(index)
      if (!list || !row) return
      const box = row.getBoundingClientRect()
      if (box.top < list.getBoundingClientRect().top || box.bottom > list.getBoundingClientRect().bottom) {
        list.scrollTop += box.top - list.getBoundingClientRect().top - (list.clientHeight - box.height) / 2
      }
    })
  })
  onMount(() => {
    refreshDevices()
    globalThis.speechSynthesis?.addEventListener("voiceschanged", refreshDevices)
    onCleanup(() => globalThis.speechSynthesis?.removeEventListener("voiceschanged", refreshDevices))
  })
  onCleanup(() => player.stop())
  const progress = () => { const state = audition(); return state.kind === "playing" ? state.progress : 0 }
  const status = () => {
    const state = audition()
    if (state.kind === "loading") return "Starting…"
    if (state.kind === "playing") return state.duration > 0 ? `${Math.ceil(state.duration * (1 - state.progress))}s left` : "Playing"
    if (tab() === "sounds" && draft().cue === "off") return "Muted"
    if (state.kind === "error") return "Preview stopped"
    if (!speaks()) return "No voice"
    return "Ready"
  }
  const caption = () => tab() === "sounds" ? draft().cue === "off" ? "Only spoken replies will play." : moments.find((item) => item.id === moment())!.caption : sampleLine(draft().persona, draft().locale)
  const heading = () => tab() === "sounds" ? `${cueLabel()}${draft().cue === "off" ? "" : ` · ${moments.find((item) => item.id === moment())!.label}`}` : `${voiceName()} · ${personaLabel()}`
  const heroKey = () => tab() === "sounds" ? `cue:${draft().cue}:${moment()}` : `hero:${draft().source}:${voiceID()}:${draft().persona}`
  const voiceRows = (): readonly Row[] => draft().source === "device"
    ? deviceVoices().map((voice) => ({ id: voice.voiceURI, label: voice.name, detail: `${voice.lang} · On this device` }))
    : route().voices.map((voice) => ({ id: voice.id, label: voice.id, detail: voice.description }))
  const error = () => { const state = audition(); return profileProblem() ?? (state.kind === "error" ? state.message : "") }
  const note = () => {
    if (draft().source === "device") return `${deviceVoices().length === 0 ? "No local voices for this language are available in this browser. Choose another language or a provider voice. " : ""}Device samples play in this browser only and open no microphone, provider, Session or tool. Session voice chat is local only and will not start.`
    const provider = route().label
    return `Voices play from the connected machine through your ${provider} account${profile() ? ` (API key profile “${profile()}”)` : ""}, which may charge for audio.`
  }
  const choiceRow = (row: Row, selected: boolean, key: string, change: Partial<VoicePreferences>, muted = false) => (
    <button type="button" class="voice-lab__choice" aria-pressed={selected} onClick={() => choose(key, change)}>
      <span class="voice-lab__disc"><Glyph name={muted ? "mute" : playingKey() === key ? "stop" : "play"} /></span>
      <span class="voice-lab__labels"><strong>{row.label}</strong><small>{row.detail}</small></span>
      <Show when={tab() === "voice"}>
        <span class="voice-lab__mini" aria-hidden="true"><For each={Array.from({ length: 20 }, (_, i) => i)}>{(i) => <i style={{ height: `${2 + 17 * (key === measuredKey() ? levels()?.[Math.floor(i * (levels()?.length ?? 0) / 20)] ?? 0 : 0)}px` }} />}</For></span>
      </Show>
      <Glyph name="check" class="voice-lab__selected" />
    </button>
  )
  return (
    <div class="voice-lab__frame" data-tab={tab()} onKeyDown={(event) => { if (event.key === "Escape") { event.preventDefault(); close() } }}>
      <div class="voice-lab__scroll">
      <header class="voice-lab__head">
        <h1 id="voice-lab-title"><small>Settings</small><Glyph name="chevron" class="voice-lab__crumb" /><Glyph name="wave" />Voice &amp; audio</h1>
        <button type="button" class="voice-lab__close" aria-label="Close without saving" title="Close without saving" onClick={close}><Glyph name="close" /></button>
      </header>
      <div class="voice-lab__preview">
        <section class="voice-lab__hero" aria-label="Voice preview">
          <button type="button" class="voice-lab__listen" autofocus aria-label={playingKey() ? "Stop preview" : "Play sample"} title={playingKey() ? "Stop preview" : "Play sample"} disabled={tab() === "sounds" ? draft().cue === "off" : !speaks()} onClick={() => playingKey() ? player.stop() : listen(heroKey())}><Glyph name={playingKey() ? "stop" : "play"} /></button>
          <div class="voice-lab__copy">
            <div class="voice-lab__rowhead"><strong class="voice-lab__name">{heading()}</strong><span class="voice-lab__state" role="status">{status()}</span></div>
            <div class="voice-lab__bars" aria-hidden="true" data-measured={levels() ? "true" : "false"}>
              <For each={Array.from({ length: bars }, (_, index) => index)}>{(index) => <b classList={{ past: index / bars < progress() }} style={{ height: `${8 + (levels()?.[index] ?? 0) * 88}%`, background: `hsl(${329 - index * 1.44} 89% 80%)` }} />}</For>
            </div>
            <p class="voice-lab__caption" lang={draft().locale === "th" && tab() !== "sounds" ? "th" : undefined}>{caption()}</p>
          </div>
        </section>
      </div>
      <div class="voice-lab__body">
        <Show when={error()}><p class="voice-lab__error" role="alert">{error()}<Show when={lookupFailed()}> <button type="button" class="voice-lab__retry" onClick={retryLookup}>Retry</button></Show></p></Show>
        <nav class="voice-lab__tabs" aria-label="Audio settings">
          <button type="button" aria-pressed={tab() === "voice"} onClick={() => switchTab("voice")}><Glyph name="wave" />Voice</button>
          <button type="button" aria-pressed={tab() === "persona"} onClick={() => switchTab("persona")}><Glyph name="persona" />Persona</button>
          <button type="button" aria-pressed={tab() === "sounds"} onClick={() => switchTab("sounds")}><Glyph name="bell" />Sounds</button>
        </nav>
        <Show when={tab() === "voice"}>
          <section>
            <div class="voice-lab__sources">
              <div class="voice-lab__source"><label for="voice-lab-source">Source</label>
                <select id="voice-lab-source" value={draft().source} onChange={(event) => { const next = event.currentTarget.value as VoicePreferences["source"]; player.stop(); update({ source: next, chat: next }); refreshDevices() }}>
                  <For each={voiceSources}>{(source) => <option value={source.id}>{source.label}</option>}</For>
                </select>
              </div>
              <div class="voice-lab__source"><label for="voice-lab-locale">Language</label>
                <select id="voice-lab-locale" value={draft().locale} onChange={(event) => { player.stop(); update({ locale: event.currentTarget.value as VoicePreferences["locale"] }); refreshDevices() }}>
                  <For each={locales}>{(locale) => <option value={locale.id}>{locale.label}</option>}</For>
                </select>
              </div>
              <Show when={cloudSource() !== undefined && (profileChoices().length > 0 || profile() !== undefined)}>
                <div class="voice-lab__source"><label for="voice-lab-profile">API key profile</label>
                  <select id="voice-lab-profile" value={profile() ?? ""} onChange={(event) => chooseProfile(event.currentTarget.value)}>
                    <option value="">Active profile</option>
                    <For each={profileChoices()}>{(choice) => <option value={choice.name} selected={choice.name === profile()}>{choice.active ? `${choice.name} · active` : choice.name}</option>}</For>
                    <Show when={profile() !== undefined && !profileChoices().some((choice) => choice.name === profile())}><option value={profile()} selected>{profile()}{profileProblem() ? " · unavailable" : ""}</option></Show>
                  </select>
                </div>
              </Show>
            </div>
            <div class="voice-lab__choices voice-lab__voices">
              <For each={voiceRows()}>{(row) => choiceRow(row, row.id === voiceID(), `voice:${draft().source}:${row.id}`, { voices: { ...draft().voices, [draft().source]: row.id } })}</For>
            </div>
            <Show when={cloudSource() !== undefined}><p class="voice-lab__note voice-lab__hint">{route().speed ? "" : "This route speaks at its natural speed. "}Changes apply the next time you start voice chat.</p></Show>
          </section>
        </Show>
        <Show when={tab() === "persona"}>
          <section>
            <p class="voice-lab__intro">Choose how YCoding replies. Hear the same task in three styles.</p>
            <div class="voice-lab__choices voice-lab__personas">
              <For each={personas}>{(persona) => choiceRow(persona, persona.id === draft().persona, `persona:${persona.id}:${draft().source}:${voiceID()}`, { persona: persona.id })}</For>
            </div>
            <p class="voice-lab__note">Persona changes the wording and pace of a reply. Your coding model and permissions stay the same.</p>
          </section>
        </Show>
        <Show when={tab() === "sounds"}>
          <section>
            <p class="voice-lab__intro">Pick a sound for Live Control, then try each cue below.</p>
            <div class="voice-lab__choices">
              <For each={cues}>{(cue) => choiceRow(cue, cue.id === draft().cue, `cue:${cue.id}:${moment()}`, { cue: cue.id }, cue.id === "off")}</For>
            </div>
            <div class="voice-lab__cues">
              <For each={moments}>{(item) => <button type="button" disabled={draft().cue === "off"} aria-pressed={moment() === item.id} onClick={() => { const key = `cue:${draft().cue}:${item.id}`; const again = playingKey() === key; player.stop(); setMoment(item.id); if (!again) listen(key) }}><Glyph name={playingKey() === `cue:${draft().cue}:${item.id}` ? "stop" : "play"} />{item.label}</button>}</For>
            </div>
            <p class="voice-lab__note">Turning off cues keeps spoken replies on.</p>
          </section>
        </Show>
        <Show when={tab() !== "sounds" && route().speed}>
          <div class="voice-lab__speed"><label for="voice-lab-speed">Speaking speed</label>
            <input id="voice-lab-speed" type="range" min="75" max="130" step="5" value={draft().speed} onInput={(event) => { player.stop(); update({ speed: Number(event.currentTarget.value) }) }} />
            <output for="voice-lab-speed">{(draft().speed / 100).toFixed(2)}×</output>
          </div>
        </Show>
      </div>
      </div>
      <footer class="voice-lab__foot">
        <p class="voice-lab__note voice-lab__disclosure">{note()}</p>
        <button type="button" class="voice-lab__restore" onClick={() => { player.stop(); setLevels(undefined); setDraft(defaultVoicePreferences); setTab("voice"); refreshDevices() }}>Reset defaults</button>
        <div class="voice-lab__lineup">
          <button type="button" onClick={close}>Cancel</button>
          <button type="button" class="voice-lab__save" disabled={!speaks() || profileProblem() !== undefined} onClick={save}>Save &amp; try</button>
        </div>
      </footer>
    </div>
  )
}

export function voiceSummary(preferences: VoicePreferences) {
  const lines = voiceSummaries(preferences)
  return `Samples: ${lines.samples} · Chat: ${lines.chat} · Live Control: ${lines.live}`
}

export function VoiceAudioDialog(): JSX.Element {
  const [notice, setNotice] = createSignal("")
  createEffect(() => {
    const route = voicePreviewRoute()
    if (voiceSettingsOpen() && route) void voiceProfiles.resolve(route.sessionID, { refresh: true })
  })
  const tryout = createAudition(previewEngine(), (state) => { if (state.kind === "error") setNotice((current) => `${current}. ${state.message}`) })
  onCleanup(() => tryout.stop())
  createEffect(on([voicePreviewRoute, voiceBusy], () => tryout.stop(), { defer: true }))
  createEffect(on(voiceSettingsOpen, (open) => { if (open) tryout.stop() }))
  let returnFocus: Element | null = null
  return <>
    <Show when={voiceSettingsOpen()}>
      <dialog class="voice-lab" aria-labelledby="voice-lab-title" ref={(element) => { returnFocus = document.activeElement; queueMicrotask(() => { if (!element.open) element.showModal() }) }} onCancel={(event) => event.preventDefault()}>
        <VoiceAudioPanel
          onClose={() => { setVoiceSettingsOpen(false); (returnFocus as HTMLElement | null)?.focus?.() }}
          onSaved={(saved, persisted) => {
            setVoiceSettingsOpen(false)
            setNotice(`${persisted ? "Saved in this browser" : "Saved for this tab only"} · ${voiceSummary(saved)}`)
            if (returnFocus instanceof HTMLElement) returnFocus.focus()
            if (voiceBusy()) {
              setNotice("Saved for the next voice chat. End the current call to try the new voice.")
              return
            }
            const locale = locales.find((item) => item.id === saved.locale)!.tag
            const voice = saved.source === "device" ? saved.voices.device : saved.voices[saved.source]
            tryout.play({ key: `try:${Date.now()}`, route: saved.source, text: sampleLine(saved.persona, saved.locale), voice, persona: saved.persona, locale, speed: voiceRoute(saved.source).speed ? saved.speed : 100, ...(saved.source !== "device" && saved.profiles[saved.source] ? { profile: saved.profiles[saved.source] } : {}) })
          }}
        />
      </dialog>
    </Show>
    <Show when={notice()}><p class="voice-lab__toast" role="status" ref={() => { const shown = notice(); setTimeout(() => { if (notice() === shown) setNotice("") }, 5200) }}>{notice()}</p></Show>
  </>
}
