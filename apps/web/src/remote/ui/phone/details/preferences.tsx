import { createMutation } from "@tanstack/solid-query"
import { batch, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import darkPreview from "../../../../../../../assets/appearance/dark.svg?url"
import lightPreview from "../../../../../../../assets/appearance/light.svg?url"
import systemPreview from "../../../../../../../assets/appearance/system.svg?url"
import { DEFAULT_SCHEME, SCHEME_IDS, SCHEMES, type SchemeID } from "../../../../theme/schemes"
import type { ThemePreference } from "../../../../theme/theme"
import { useTheme } from "../../../../theme/theme-store"
import { CustomSelect } from "../../../../ui/custom-select"
import { approvalWord, autonomyCategories, autonomyModes, executionModes, executionModeWord } from "../../../autonomy"
import { createRemoteQuery } from "../../../query"
import type { SessionDefaultsChange } from "../../../session-defaults"
import { workspaceLabels } from "../../../view-model"
import { openCommandPalette } from "../../status-footer"
import { moveRadio } from "../../settings"
import { settingsGroups } from "../../settings-navigation"
import { accents, actionKeys, bindWorkspaceKey, displayDefaults, pasteCollapseModes, resetWorkspaceAppearance, toolCallModes, updateWorkspaceDisplay, workspaceActions, workspaceChord, workspaceDisplay, type WorkspaceAction, type WorkspaceDisplay } from "../../workspace-display"
import { destination, type PhoneProps } from "../contract"
import { PhoneButton, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import { activityRail, alphabetical, avatars, fileContext, monochrome, wrapDiff } from "./display"
import { Pick, SwitchRow, useDetail } from "./shared"

const groups = [
  [["setappearance", "sparkles"], ["setworkspace", "folder"], ["setnotifications", "audio-lines"], ["setshortcuts", "menu"], ["setoffice", "team"]],
  [["setmodels", "run"], ["setagents", "team"], ["setvoice", "microphone"], ["setmeet", "audio-lines"], ["setcontrol", "shield"]],
  [["setmachine", "devices"], ["setintegrations", "menu"], ["setprivacy", "shield"], ["setapp", "code"], ["setaccount", "user"]],
] as const

export function Settings(props: PhoneProps) {
  return <For each={groups}>{(group, i) => <section class="pd-settings">
    <h2>{settingsGroups[i()]}</h2>
    <For each={group}>{item => <PhoneRow title={destination(item[0])!.title} icon={item[1]} tone={item[0] === "setagents" ? "note" : item[0] === "setvoice" ? "tool" : "muted"} onClick={() => props.go(item[0])}/>}</For>
  </section>}</For>
}

const storageError = "This browser couldn’t save your change. Check site storage and try again."

function setDisplay(props: PhoneProps, value: Partial<WorkspaceDisplay>) {
  if (!updateWorkspaceDisplay(value)) props.notify(storageError, true)
}

function LocalSwitch(props: { phone: PhoneProps; title: string; preference: typeof activityRail }) {
  return <SwitchRow title={props.title} value={props.preference.value()} onChange={value => {
    if (!props.preference.save(value)) props.phone.notify(storageError, true)
  }}/>
}

const modes = [
  { name: "Trace", value: "Dark", icon: "moon", mode: "dark", preview: darkPreview },
  { name: "Paper", value: "Light", icon: "sun", mode: "light", preview: lightPreview },
  { name: "System", value: "Automatic", icon: "devices", mode: "system", preview: systemPreview },
] as const

export function Appearance(props: PhoneProps) {
  const theme = useTheme()
  const system = window.matchMedia("(prefers-reduced-motion: reduce)")
  const [reduced, setReduced] = createSignal(system.matches)
  const sync = () => setReduced(system.matches)
  system.addEventListener("change", sync)
  onCleanup(() => system.removeEventListener("change", sync))
  const explicitContrast = () => theme.scheme() === "high-contrast"
  const automaticContrast = () => theme.scheme() !== theme.resolvedScheme()
  const palette = () => monochrome.value() ? "No color" : explicitContrast() ? "Contrast" : theme.scheme() !== DEFAULT_SCHEME ? SCHEMES[theme.scheme()].label
    : modes.find(row => row.mode === theme.preference())!.name
  const painted = () => {
    const scheme = SCHEMES[theme.resolvedScheme()]
    if (theme.resolvedScheme() === DEFAULT_SCHEME || scheme.palettes[theme.resolved()]) return scheme.label
    return `${SCHEMES[DEFAULT_SCHEME].label} (${scheme.label} has no ${theme.resolved()} palette)`
  }
  const checkSaved = (saved: boolean) => {
    if (!saved) props.notify("Applied in this tab only. Check browser storage.", true)
  }
  const changeMode = (mode: ThemePreference) => checkSaved(theme.setPreference(mode))
  const changeScheme = (scheme: SchemeID) => checkSaved(theme.setScheme(scheme))
  const toggleContrast = () => changeScheme(explicitContrast() ? DEFAULT_SCHEME : "high-contrast")
  const toggleColor = () => { if (!monochrome.save(!monochrome.value())) props.notify(storageError, true) }
  const motion = (value: "on" | "off") => checkSaved(theme.setAnimations(value))
  const reset = () => {
    if (!resetWorkspaceAppearance() || !activityRail.save(true) || !wrapDiff.save(true) || !monochrome.save(false)) return props.notify(storageError, true)
    batch(() => { changeMode("dark"); changeScheme(DEFAULT_SCHEME); motion("on") })
  }
  if (props.id === "themes") return <>
    <p class="pd-prose">Preview the same screen in each palette.</p>
    <div role="radiogroup" aria-label="Theme">
      <For each={modes}>{(row, index) => {
        const checked = () => theme.preference() === row.mode
        const key = (event: KeyboardEvent) => {
          if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return
          moveRadio(event, index(), modes.length, next => changeMode(modes[next]!.mode))
        }
        return <PhoneRow title={row.name} value={row.value} preview={row.preview} icon={checked() ? "check" : row.icon} tone={checked() ? "accent" : "muted"}
          radio={{ checked: checked(), key }} onClick={() => changeMode(row.mode)}/>
      }}</For>
    </div>
    <PhoneRow title="Contrast" value={automaticContrast() ? "Automatic" : "High"} icon={explicitContrast() ? "check" : "monitor"} tone={explicitContrast() ? "accent" : "muted"} pressed={explicitContrast()} onClick={toggleContrast}/>
    <PhoneRow title="No color" value="Mono" icon={monochrome.value() ? "check" : "eraser"} tone={monochrome.value() ? "accent" : "muted"} pressed={monochrome.value()} onClick={toggleColor}/>
    <PhoneSection title="Color scheme"/>
    <CustomSelect label="Color scheme" sheetTitle="Select Color Scheme" sheetSubtitle="Applies on top of Light, Dark, or System" surfaceClass="pd-schemes"
      value={theme.scheme()} placeholder="Default" options={SCHEME_IDS.map(id => ({ value: id, label: SCHEMES[id].label }))}
      onChange={value => {
        const scheme = SCHEME_IDS.find(id => id === value)
        if (scheme) changeScheme(scheme)
      }}/>
    <p class="pd-detail" role="status">{theme.resolved() === "dark" ? "Dark" : "Light"} · {painted()}{automaticContrast() ? " (System)" : ""}{monochrome.value() ? " · Monochrome on phone" : ""}</p>
  </>
  return <>
    <PhoneRow title="Theme" icon="file" value={palette()} onClick={() => props.go("themes")}/>
    <PhoneRow title="Contrast" icon="file" value={automaticContrast() ? "Automatic" : explicitContrast() ? "High" : "Standard"} pressed={explicitContrast()} onClick={toggleContrast}/>
    <PhoneRow title="Motion" icon="file" value={theme.animations() === "off" || reduced() ? "Reduced" : "Standard"} onClick={() => motion(theme.animations() === "on" ? "off" : "on")}/>
    <LocalSwitch phone={props} title="Activity rail" preference={activityRail}/>
    <LocalSwitch phone={props} title="Wrap diffs" preference={wrapDiff}/>
    <Show when={reduced()}><p class="pd-detail">Your device reduces motion. Animations are saved as {theme.animations()}.</p></Show>
    <Show when={automaticContrast()}><p class="pd-detail">High contrast follows your system setting.</p></Show>
    <PhoneSection title="Display" action="Reset" onClick={reset}/>
    <Pick title="Text size" value={workspaceDisplay().size} options={["Small", "Default", "Large"].map(label => ({ id: label, label }))} onChange={value => {
      if (value === "Small" || value === "Default" || value === "Large") setDisplay(props, { size: value })
    }}/>
    <Pick title="Accent color" value={workspaceDisplay().accent} options={Object.keys(accents).map(label => ({ id: label, label }))} onChange={value => {
      const accent = Object.keys(accents).find((name): name is keyof typeof accents => name === value)
      if (accent) setDisplay(props, { accent })
    }}/>
    <PhoneSection title="Wide workspace"/>
    <Pick title="Density" value={workspaceDisplay().density} options={[{ id: "Comfortable", label: "Comfortable" }, { id: "Compact", label: "Compact" }]} onChange={density => setDisplay(props, { density })}/>
    <Pick title="Panel position" value={workspaceDisplay().side} options={[{ id: "left", label: "Left" }, { id: "right", label: "Right" }]} onChange={side => setDisplay(props, { side })}/>
    <SwitchRow title="Open panel at startup" value={workspaceDisplay().startup} onChange={startup => setDisplay(props, { startup })}/>
    <p class="pd-detail">Saved in this browser on this device.</p>
  </>
}

const titles = { permissions: "Permissions", guardrails: "Guardrails", answers: "Answers" } as const

function Defaults(props: PhoneProps) {
  const detail = useDetail(props)
  const remote = detail.remote
  const query = createRemoteQuery(remote.store.queryClient, () => remote.queries.sessionDefaults(remote.scope(), detail.online()))
  const change = createMutation(() => remote.queries.sessionDefaultsMutation(remote.scope()), () => remote.store.queryClient)
  const saved = () => query().data?.defaults
  const pending = () => change.isPending || !!query().data?.sending
  const disabled = () => !detail.online() || !saved() || pending() || query().isFetching || query().isError || query().data?.read !== "ready"
  const revision = createMemo(() => JSON.stringify([detail.scope(), saved()]))
  const [proposal, propose] = createSignal<{ revision: string; patch: SessionDefaultsChange; label: string }>()
  const pick = (label: string, patch: SessionDefaultsChange) => {
    if (!disabled()) propose({ revision: revision(), label, patch })
  }
  const apply = () => {
    const chosen = proposal()
    if (!chosen || disabled() || chosen.revision !== revision()) return
    propose(undefined)
    change.mutate(chosen.patch)
  }
  return <div aria-busy={query().isFetching || pending()}>
    <PhoneSection title="New Sessions"/>
    <p class="pd-detail">On the connected machine. Existing Sessions keep their settings.</p>
    <Show when={saved()}>{value => <>
      <For each={autonomyCategories}>{id => <Pick title={titles[id]} disabled={disabled()} value={value()[id]} options={autonomyModes.map(mode => ({ id: mode, label: approvalWord(mode) }))} onChange={mode => pick(`${titles[id]}: ${approvalWord(mode)}`, { [id]: mode })}/>}</For>
      <Show when={value().execution} fallback={<PhoneNotice>Update YCoding on this machine to change the execution default.</PhoneNotice>}>{current => <Pick title="Execution" value={current()} disabled={disabled()} options={executionModes.map(mode => ({ id: mode, label: executionModeWord(mode) }))} onChange={execution => pick(`Execution: ${executionModeWord(execution)}`, { execution })}/>}</Show>
    </>}</Show>
    <Show when={proposal()}>{chosen => <div class="pd-stack">
      <p class="pd-prose">{chosen().revision !== revision() ? "The machine or its defaults changed. Choose again." : `${chosen().label} for new Sessions on this machine.`}</p>
      <PhoneButton tone="secondary" onClick={() => propose(undefined)}>Cancel</PhoneButton>
      <PhoneButton disabled={disabled() || chosen().revision !== revision()} onClick={apply}>Save default</PhoneButton>
    </div>}</Show>
    <Show when={pending() || query().isFetching}><PhoneNotice>{pending() ? "Saving default…" : "Reading defaults…"}</PhoneNotice></Show>
    <Show when={!detail.online()}><PhoneRow title="Reconnect to read defaults" icon="devices" onClick={() => props.go("status")}/></Show>
    <Show when={query().data?.message || query().error?.message || change.error?.message}>{message => <>
      <PhoneNotice error>{message()}</PhoneNotice>
      <PhoneButton tone="secondary" disabled={!detail.online() || pending() || query().isFetching} onClick={() => void query().refetch()}>Refresh defaults</PhoneButton>
    </>}</Show>
  </div>
}

export function Workspace(props: PhoneProps) {
  const detail = useDetail(props)
  const workspace = createMemo(() => detail.state().sessionGroups.find(item => item.id === (props.workspaceID ?? detail.state().selectedWorkspaceID)))
  const name = () => workspace() ? workspaceLabels(detail.state().sessionGroups).get(workspace()!.id) ?? workspace()!.directory : "Choose"
  const policy = () => detail.view()?.autonomy
  return <>
    <PhoneRow title="Default folder" value={name()} icon="folder" onClick={() => props.go("directory", { file: workspace()?.directory })}/>
    <PhoneRow title="Autonomy" value={policy() ? approvalWord(policy()!.permissions) : "Choose chat"} icon="shield" onClick={() => props.go("autonomy", { sessionID: detail.session()?.id })}/>
    <Pick title="Show tool calls" value={workspaceDisplay().toolCalls} options={toolCallModes.map(id => ({ id, label: id === "grouped" ? "Grouped" : "Separate" }))} onChange={toolCalls => setDisplay(props, { toolCalls })}/>
    <LocalSwitch phone={props} title="File context" preference={fileContext}/>
    <SwitchRow title="Summarize paste" value={workspaceDisplay().collapsePastes !== "never"} onChange={next => setDisplay(props, { collapsePastes: next ? displayDefaults.collapsePastes : "never" })}/>
    <Pick title="Collapse long pastes" value={workspaceDisplay().collapsePastes} options={pasteCollapseModes.map(id => ({ id, label: id === "never" ? "Never" : `${id} lines` }))} onChange={collapsePastes => setDisplay(props, { collapsePastes })}/>
    <p class="pd-detail">File context adds a reference when you choose to mention a file. Turn it off to insert just the path.</p>
    <PhoneRow title="Switch workspace" icon="folder" popup onClick={() => props.showSheet("spaces")}/>
    <PhoneRow title="Session goal" icon="target" onClick={() => props.go("goal", { sessionID: detail.session()?.id })}/>
    <Defaults {...props}/>
  </>
}

export function OfficeSettings(props: PhoneProps) {
  const office = props.office
  const prefs = office.preferences
  const reset = () => {
    const saved = [office.reset(), avatars.save(true), alphabetical.save(false)].every(Boolean)
    props.notify(saved ? "Office settings reset." : storageError, !saved)
  }
  return <>
    <LocalSwitch phone={props} title="Show avatars" preference={avatars}/>
    <Pick title="Seat order" value={alphabetical.value() ? "name" : "task"} options={[{ id: "task", label: "By task" }, { id: "name", label: "By name" }]} onChange={order => {
      if (!alphabetical.save(order === "name")) props.notify(storageError, true)
    }}/>
    <PhoneRow title="Open office" icon="office" value="View" onClick={() => props.go("office")}/>
    <p class="pd-detail">Phones use the simplified Office floor. The detailed interactive map is available on wider screens.</p>
    <PhoneSection title="Office" action="Reset" onClick={reset}/>
    <SwitchRow title="Character labels" value={prefs().labels} onChange={labels => office.update({ labels })}/>
    <SwitchRow title="Follow selected character" value={prefs().followSelected} onChange={followSelected => office.update({ followSelected })}/>
    <Pick title="Speech bubbles" value={prefs().bubbles} options={[{ id: "off", label: "Off" }, { id: "status", label: "Status" }, { id: "excerpt", label: "Completed text" }]} onChange={bubbles => office.update({ bubbles })}/>
    <PhoneSection title="Wide workspace"/>
    <Pick title="Workspace view" value={office.presentation()} options={[{ id: "conversation", label: "Conversation" }, { id: "office", label: "Office" }]} onChange={office.present}/>
    <Pick title="Rendering quality" value={prefs().quality} options={[{ id: "standard", label: "Standard · 30 FPS" }, { id: "battery", label: "Battery · 20 FPS" }]} onChange={quality => office.update({ quality })}/>
    <Pick title="Motion" value={prefs().motion} options={[{ id: "system", label: "Follow system" }, { id: "reduced", label: "Reduce" }]} onChange={motion => office.update({ motion })}/>
  </>
}

export function shortcut(action: WorkspaceAction) {
  const keys = workspaceDisplay().keys[action]
  if (!/Mac|iPad|iPhone/.test(navigator.platform)) return keys.replace("Mod", "Ctrl")
  return keys.replace("Mod", "⌘").replace("Shift", "⇧").replace("Alt", "⌥").replaceAll("+", " ")
}

export function Shortcuts(props: PhoneProps) {
  const defaults = () => {
    if (!updateWorkspaceDisplay({ keys: displayDefaults.keys })) props.notify(storageError, true)
  }
  return <>
    <PhoneRow title="Search commands" icon="search" value={shortcut("commands")} popup onClick={event => { if (event.currentTarget instanceof HTMLElement) openCommandPalette(event.currentTarget) }}/>
    <PhoneRow title="Open screens" icon="menu" value="Explore" onClick={() => props.tab("explore")}/>
    <PhoneRow title="Help" icon="help" value="Guide" onClick={() => props.go("help")}/>
    <PhoneRow title="Edit binding" icon="edit" value="Choose" onClick={() => props.go("binding")}/>
    <PhoneSection title="Workspace" action="Reset" onClick={defaults}/>
    <For each={actionKeys}>{id => <PhoneRow title={workspaceActions[id]} icon="key" value={shortcut(id)} onClick={() => props.go("binding", { itemID: id })}/>}</For>
    <PhoneRow title="Stop Live Control" detail="Reserved on the controlled machine" value="Esc" icon="stop"/>
  </>
}

const modifiers = ["Mod", "Mod+Shift", "Alt", "Alt+Shift", "Mod+Alt", "Mod+Alt+Shift"]
const letters = Array.from("ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789,./;")

export function Binding(props: PhoneProps) {
  const [action, select] = createSignal(actionKeys.find(key => key === props.target.itemID))
  const [recording, record] = createSignal(false)
  const [modifier, setModifier] = createSignal("Mod")
  const [letter, setLetter] = createSignal("")
  const [error, setError] = createSignal("")
  const [saved, setSaved] = createSignal("")
  const stop = () => record(false)
  const clear = () => { stop(); setSaved(""); setError(""); setLetter("") }
  const save = (chord: string) => {
    const key = action()
    if (!key) return
    const issue = chord === "Alt+2" && key !== "focus" ? "Already used by Focus view." : bindWorkspaceKey(key, chord)
    clear()
    if (issue) {
      setError(issue)
      return
    }
    setSaved(`${workspaceActions[key]} · ${shortcut(key)} saved.`)
  }
  onMount(() => {
    const capture = (event: KeyboardEvent) => {
      if (!recording() || event.isComposing || event.keyCode === 229 || event.defaultPrevented) return
      if (event.key === "Tab") return stop()
      event.stopImmediatePropagation()
      event.preventDefault()
      if (event.key === "Escape") return clear()
      if (event.repeat || ["Shift", "Alt", "Control", "Meta"].includes(event.key)) return
      const chord = event.getModifierState("AltGraph") ? undefined : workspaceChord(event)
      if (!chord) return setError("Use a modifier and a non-reserved letter, number or punctuation key.")
      save(chord)
    }
    window.addEventListener("keydown", capture, true)
    window.addEventListener("blur", stop)
    onCleanup(() => {
      window.removeEventListener("keydown", capture, true)
      window.removeEventListener("blur", stop)
    })
  })
  return <>
    <p class="pd-prose">Choose a key combination.</p>
    <Pick title="Action" value={action() ?? ""} options={[{ id: "", label: "Choose an action", disabled: true }, ...actionKeys.map(id => ({ id, label: workspaceActions[id] }))]} onChange={value => { clear(); select(actionKeys.find(id => id === value)) }}/>
    <Show when={action()} keyed>{key => <>
      <PhoneRow title="Binding" value={recording() ? "Press keys…" : shortcut(key)} icon="key" onClick={() => { const next = !recording(); clear(); record(next) }}/>
      <PhoneRow title="Reset to default" value={displayDefaults.keys[key]} icon="reset" onClick={() => save(displayDefaults.keys[key])}/>
      <Show when={recording()} fallback={<>
        <Pick title="Modifier" value={modifier()} options={modifiers.map(id => ({ id, label: id.replace("Mod", "Ctrl / ⌘") }))} onChange={value => { clear(); setModifier(value) }}/>
        <Pick title="Key" value={letter()} options={[{ id: "", label: "Choose a key", disabled: true }, ...letters.map(id => ({ id, label: id }))]} onChange={value => { clear(); setLetter(value) }}/>
        <PhoneButton disabled={!letter()} onClick={() => save(`${modifier()}+${letter()}`)}>Save binding</PhoneButton>
      </>}>
        <PhoneNotice>Press the shortcut now. Escape cancels.</PhoneNotice>
        <PhoneButton tone="secondary" onClick={clear}>Cancel recording</PhoneButton>
      </Show>
      <Show when={error() || saved()}><PhoneNotice error={!!error()}>{error() || saved()}</PhoneNotice></Show>
    </>}</Show>
    <PhoneRow title="Keyboard shortcuts" icon="list" onClick={() => props.go("setshortcuts")}/>
  </>
}
