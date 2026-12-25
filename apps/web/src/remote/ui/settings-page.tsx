import { createEffect, createMemo, createRenderEffect, createSignal, For, Match, onCleanup, onMount, Show, Switch } from "solid-js"
import { emptyRecall, recallHint } from "../presentation/cue-recall"
import { Icon } from "../../ui/icon"
import { SessionDefaultSwitches } from "./session-defaults"
import { SegmentedControl, SettingsMore, SettingsRow, SettingsLink } from "./settings-rows"
import { AccountPage, ControlPage, DiagnosticsPage, IntegrationsPage, MachinePage, ModelsPage } from "./settings-v3-pages"
import { SwitchControl } from "./switch-control"
import { approvalWord, autonomyCategories, autonomyModes, readAutonomyMode } from "../autonomy"
import { catalogKey, type CatalogTarget } from "../catalog"
import { useRemote } from "../context"
import type { OfficeSettingsStore } from "../office/storage"
import type { SkillPair } from "../projection"
import { selectedConnectorWorkspace, type SkillScope } from "../store"
import { agentSettingsDefaults, AgentSettingsRows, useAgentSettings, type AgentSettingsInput } from "./agent-settings"
import { agentsSkillsScopeKey, readAgentsSkillsScope, updateAgentsSkillsScope, type AgentsSkillsPrefs } from "./agents-skills-prefs"
import type { PaletteModelBinding } from "./command-palette-model"
import { navigateWorkspace } from "./composer-shortcuts"
import { MeetingDefaults } from "./meeting-settings"
import { resolveVoicePageScreen } from "./voice-audio-page"
import { parseScreenHash, screenByNumber } from "./screen-index-model"
import { createManagementNavigation, ManagementPage } from "./management-pages"
import { AppearanceSettings, DeviceSettings, ExternalNotificationSettings, NotificationSettings, OfficeSettings, PermissionSettings, VoiceSettings } from "./settings"
import { allSettingsPages, isManagementPage, managementMatches, managementPages, settingsDestination, settingsGroups, settingsMatches, settingsPages, type SettingsPageInfo } from "./settings-navigation"
import { useTheme } from "../../theme/theme-store"
import { accents, actionKeys, bindWorkspaceKey, displayDefaults, pasteCollapseModes, resetWorkspaceAppearance, toolCallModes, updateWorkspaceDisplay, workspaceActions, workspaceChord, workspaceDisplay, type PasteCollapseMode, type ToolCallMode, type WorkspaceAction, type WorkspaceDisplay } from "./workspace-display"
import "./settings-page.css"
import "./management-console.css"

type SettingsProps = {
  readonly phoneLayout: boolean
  readonly office: OfficeSettingsStore
  readonly target?: CatalogTarget
  readonly binding?: PaletteModelBinding
  readonly connect: (target: CatalogTarget, returnFocus: HTMLElement) => void
  readonly dots: (returnFocus: HTMLElement) => void
  readonly onOpenSession?: (sessionID: string) => void
  readonly onShownPage?: (pageID: number | undefined) => void
}

export function bindWorkspaceDisplay() {
  createEffect(() => {
    const current = workspaceDisplay()
    const root = document.documentElement
    if (current.accent === displayDefaults.accent) {
      root.style.removeProperty("--yc-preferred-accent")
      delete root.dataset.accent
    } else {
      root.style.setProperty("--yc-preferred-accent", accents[current.accent])
      root.dataset.accent = current.accent.toLowerCase()
    }
    root.dataset.density = current.density
    root.dataset.textSize = current.size
    onCleanup(() => {
      root.style.removeProperty("--yc-preferred-accent")
      delete root.dataset.accent
      delete root.dataset.density
      delete root.dataset.textSize
    })
  })
}

function formatShortcut(chord: string, mac: boolean): string {
  if (!mac) return chord.replace("Mod", "Ctrl")
  return chord
    .split("+")
    .map((part) => part === "Mod" ? "⌘" : part === "Alt" ? "⌥" : part === "Shift" ? "⇧" : part)
    .join(" ")
}

function KeyboardSettings(props: { readonly registerReset: (handler: (() => void) | undefined) => void }) {
  const [recording, record] = createSignal<WorkspaceAction>()
  const [message, report] = createSignal("")
  const isMac = navigator.platform.includes("Mac")
  const resetShortcuts = () => {
    record(undefined)
    report(updateWorkspaceDisplay({ keys: displayDefaults.keys }) ? "Shortcuts reset to defaults." : "Cannot save shortcuts in this browser.")
  }
  props.registerReset(resetShortcuts)
  onCleanup(() => props.registerReset(undefined))
  createEffect(() => {
    const action = recording()
    if (!action) return
    const capture = (event: KeyboardEvent) => {
      if (event.isComposing) return
      if (event.key === "Tab") return record(undefined)
      event.stopImmediatePropagation()
      event.preventDefault()
      if (event.key === "Escape") { record(undefined); report(""); return }
      if (event.repeat || ["Control", "Shift", "Meta", "Alt"].includes(event.key)) return
      const chord = workspaceChord(event)
      const error = chord ? bindWorkspaceKey(action, chord) : "Use a modifier and a non-reserved key."
      report(error ?? "")
      if (!error) record(undefined)
    }
    window.addEventListener("keydown", capture, true)
    onCleanup(() => window.removeEventListener("keydown", capture, true))
  })
  return <>
    <section class="preferences__group" aria-labelledby="keys-workspace-heading">
      <h2 id="keys-workspace-heading">Workspace</h2>
      <For each={actionKeys}>{(action) => <SettingsRow label={workspaceActions[action]}>
        <button type="button" class="button preferences__key-button" aria-pressed={recording() === action} onClick={() => { report(""); record(recording() === action ? undefined : action) }}><kbd>{recording() === action ? "Press keys…" : formatShortcut(workspaceDisplay().keys[action], isMac)}</kbd></button>
      </SettingsRow>}</For>
    </section>
    <section class="preferences__group" aria-labelledby="keys-control-heading">
      <h2 id="keys-control-heading">Live Control</h2>
      <SettingsRow label="Stop immediately" hint="Reserved for interrupting control."><kbd>Esc</kbd></SettingsRow>
    </section>
    <Show when={message()}><p class="preferences__status" role="status">{message()}</p></Show>
  </>
}

function DisplaySettings(props: { readonly reducedMotion: boolean; readonly registerReset: (handler: (() => void) | undefined) => void }) {
  const theme = useTheme()
  const [failed, setFailed] = createSignal<{ readonly kind: "reset" } | { readonly kind: "patch"; readonly patch: Partial<WorkspaceDisplay> }>()
  const [status, setStatus] = createSignal("")
  const change = (patch: Partial<WorkspaceDisplay>) => {
    setStatus("")
    setFailed(updateWorkspaceDisplay(patch) ? undefined : { kind: "patch", patch })
  }
  const resetAppearance = () => {
    if (!resetWorkspaceAppearance()) {
      setStatus("")
      setFailed({ kind: "reset" })
      return
    }
    setFailed(undefined)
    theme.setPreference("dark")
    theme.setScheme("default")
    theme.setAnimations("on")
    setStatus("Appearance reset to defaults.")
  }
  props.registerReset(resetAppearance)
  onCleanup(() => props.registerReset(undefined))

  const accentRow = (
    <div class="list__row preferences__accent-row">
      <span class="list__label">
        Accent color
        <small>Selected controls, links and highlights.</small>
      </span>
      <div class="preferences__swatches" role="group" aria-label="Accent color">
        <For each={Object.keys(accents) as (keyof typeof accents)[]}>
          {(name) => {
            const pressed = () => workspaceDisplay().accent === name
            return (
              <button
                type="button"
                class="preferences__swatch"
                aria-label={name}
                aria-pressed={pressed()}
                onClick={() => change({ accent: name })}
              >
                <span class="preferences__swatch-dot" style={{ "--swatch-color": accents[name] }}>
                  <Show when={pressed()}>
                    <Icon name="check" size={15} />
                  </Show>
                </span>
              </button>
            )
          }}
        </For>
      </div>
    </div>
  )

  return <>
    <AppearanceSettings showAnimations={false} accentRow={accentRow} />
    <section class="preferences__group" aria-labelledby="interface-settings">
      <h2 id="interface-settings">Interface</h2>
      <SettingsRow label="Density" hint="Spacing between settings and lists.">
        <SegmentedControl
          label="Density"
          value={workspaceDisplay().density}
          options={[{ value: "Comfortable", label: "Comfortable" }, { value: "Compact", label: "Compact" }]}
          onChange={(density) => change({ density })}
        />
      </SettingsRow>
      <SettingsRow label="Text size" hint="Text in the conversation.">
        <select aria-label="Text size" value={workspaceDisplay().size} onChange={(event) => { const size = (["Small", "Default", "Large"] as const).find((value) => value === event.currentTarget.value); if (size) change({ size }) }}>
          <option value="Small">Small</option><option value="Default">Default</option><option value="Large">Large</option>
        </select>
      </SettingsRow>
      <SettingsRow
        label="Animations"
        hintID="animations-hint"
        hint={props.reducedMotion ? "Reduced by your device setting. Stored preference stays saved." : "Transitions, glow and motion effects."}
      >
        <SwitchControl
          label="Animations"
          checked={theme.animations() === "on"}
          describedBy="animations-hint"
          onToggle={() => {
            setStatus("")
            theme.setAnimations(theme.animations() === "on" ? "off" : "on")
          }}
        />
      </SettingsRow>
    </section>
    <section class="preferences__group" aria-labelledby="side-panel-settings">
      <h2 id="side-panel-settings">Side panel</h2>
      <SettingsRow label="Panel position" hint="Dock the panel beside your conversation.">
        <SegmentedControl
          label="Panel position"
          value={workspaceDisplay().side}
          options={[{ value: "left", label: "Left" }, { value: "right", label: "Right" }]}
          onChange={(side) => change({ side })}
        />
      </SettingsRow>
      <SettingsRow label="Open at launch" hint="Only when there’s room to dock.">
        <SwitchControl
          label="Open at launch"
          checked={workspaceDisplay().startup}
          onToggle={() => change({ startup: !workspaceDisplay().startup })}
        />
      </SettingsRow>
    </section>
    <Show when={failed()}>{(failure) => <p class="preferences__alert" role="alert">This browser could not save your preference. <button type="button" class="button button--small" onClick={() => {
      const current = failure()
      if (current.kind === "reset") resetAppearance()
      else change(current.patch)
    }}>Retry</button></p>}</Show>
    <Show when={status()}><p class="preferences__status" role="status">{status()}</p></Show>
    <p class="preferences__notice">Changes stay in this browser on this device.</p>
  </>
}

const pasteCollapseLabels: Record<PasteCollapseMode, string> = {
  "5": "5 lines",
  "10": "10 lines",
  "25": "25 lines",
  never: "Never",
}

const toolCallLabels: Record<ToolCallMode, string> = {
  grouped: "Grouped",
  separate: "Separate",
}

function WorkspaceSettings(props: {
  readonly goalDrafts: () => Readonly<Record<string, string>>
  readonly setGoalDraft: (sessionID: string, value: string | undefined) => void
  readonly registerReset: (handler: (() => void) | undefined) => void
  readonly onOpenModels: (source: HTMLElement) => void
}) {
  const remote = useRemote()
  const session = () => remote.state().view
  const sessionID = () => session()?.id
  const autonomy = () => session()?.autonomy
  const sessionLabel = () => remote.state().selectedSessionInfo?.title || sessionID()
  const enabled = () => remote.state().transport.kind === "open" && session()?.id === remote.state().activeSessionID && !autonomy()?.effectivePending
  const [goalStatus, setGoalStatus] = createSignal("")
  const [goalSaving, setGoalSaving] = createSignal(false)
  const [failed, setFailed] = createSignal<Partial<WorkspaceDisplay>>()
  const [displayStatus, setDisplayStatus] = createSignal("")
  const changeDisplay = (patch: Partial<WorkspaceDisplay>) => {
    setDisplayStatus("")
    setFailed(updateWorkspaceDisplay(patch) ? undefined : patch)
  }
  const resetConversationPrefs = () => {
    const patch: Partial<WorkspaceDisplay> = {
      toolCalls: displayDefaults.toolCalls,
      collapsePastes: displayDefaults.collapsePastes,
    }
    const saved = updateWorkspaceDisplay(patch)
    setFailed(saved ? undefined : patch)
    setDisplayStatus(saved ? "Local tool grouping and paste preferences reset." : "")
  }
  props.registerReset(resetConversationPrefs)
  onCleanup(() => props.registerReset(undefined))
  const currentDraft = () => {
    const id = sessionID()
    return id ? props.goalDrafts()[id] : undefined
  }
  const saveGoal = async () => {
    const id = sessionID()
    const text = currentDraft()?.trim() ?? ""
    if (!id || !enabled() || !text || goalSaving()) return
    setGoalSaving(true)
    setGoalStatus("")
    const accepted = await remote.store.setGoal(text)
    setGoalSaving(false)
    if (accepted) {
      props.setGoalDraft(id, undefined)
      setGoalStatus("Session goal updated.")
      return
    }
    setGoalStatus("Could not update session goal.")
  }
  const stopGoal = async () => {
    if (!enabled() || goalSaving()) return
    setGoalSaving(true)
    setGoalStatus("")
    await remote.store.stopGoal()
    setGoalSaving(false)
    setGoalStatus("Requested goal stop.")
  }
  return <>
    <section class="preferences__group" aria-labelledby="workspace-defaults-heading">
      <h2 id="workspace-defaults-heading">Workspace defaults</h2>
      <SessionDefaultSwitches />
      <Show when={autonomy()}>{(modes) =>
        <div class="preferences__goal">
          <div class="preferences__goal-head">
            <strong>Session goal</strong>
            <small>{modes().goal?.text ? `Current: ${modes().goal!.text}` : "Update the current objective."}</small>
          </div>
          <div class="preferences__goal-controls">
            <input
              type="text"
              aria-label="Session goal draft"
              placeholder={modes().goal?.text ?? "Describe the session objective"}
              value={currentDraft() ?? ""}
              disabled={!enabled() || goalSaving()}
              onInput={(event) => {
                const id = sessionID()
                if (id) props.setGoalDraft(id, event.currentTarget.value)
              }}
              onKeyDown={(event) => {
                if (event.key === "Enter" && !event.isComposing) {
                  event.preventDefault()
                  void saveGoal()
                }
              }}
            />
            <button type="button" class="button preferences__select-action" disabled={!enabled() || goalSaving() || !(currentDraft()?.trim())} onClick={() => void saveGoal()}>Save goal</button>
            <Show when={currentDraft() !== undefined && currentDraft()!.length > 0}>
              <button type="button" class="button preferences__select-action" disabled={goalSaving()} onClick={() => { const id = sessionID(); if (id) props.setGoalDraft(id, undefined) }}>Discard draft</button>
            </Show>
            <Show when={modes().goal?.text}>
              <button type="button" class="button preferences__select-action" disabled={!enabled() || goalSaving()} onClick={() => void stopGoal()}>Stop goal</button>
            </Show>
            <button type="button" class="button preferences__select-action" onClick={() => navigateWorkspace(76)}>Manage goal</button>
          </div>
          <Show when={goalStatus()}><p class="preferences__status" role="status">{goalStatus()}</p></Show>
        </div>
      }</Show>
    </section>
    <SettingsMore summary="More">
    <section class="preferences__group" aria-labelledby="workspace-current-session">
      <h2 id="workspace-current-session">Live session</h2>
      <p class="preferences__scope">
        {autonomy()
          ? `Live session · changes apply immediately to ${sessionLabel()}.`
          : "Select a live session to change autonomy, sandbox, or session goal."}
      </p>
      <Show when={autonomy()} fallback={<div class="preferences__row"><span class="preferences__copy"><strong>No active session</strong><small>Select a session to edit live autonomy and sandbox settings.</small></span><button type="button" class="button preferences__select-action" onClick={() => navigateWorkspace(4)}>Select a session</button></div>}>{(modes) => <>
        <For each={autonomyCategories}>{(category) => <SettingsRow label={category.charAt(0).toUpperCase() + category.slice(1)}>
          <select aria-label={category} value={modes()[category]} disabled={!enabled()} onChange={(event) => {
            const mode = readAutonomyMode(event.currentTarget.value)
            event.currentTarget.value = modes()[category]
            if (mode && enabled()) void remote.store.setAutonomous({ [category]: mode })
          }}><For each={autonomyModes}>{(mode) => <option value={mode}>{approvalWord(mode)}</option>}</For></select>
        </SettingsRow>}</For>
        <Show when={modes().execution}>{(execution) => <SettingsRow label="Sandbox" hint="Isolate commands from the host."><SwitchControl label="Sandbox" checked={execution() === "sandboxed"} disabled={!enabled()} onToggle={() => void remote.store.setExecution(execution() === "sandboxed" ? "full_access" : "sandboxed")} /></SettingsRow>}</Show>
      </>}</Show>
    </section>
    </SettingsMore>
    <section class="preferences__group" aria-labelledby="workspace-conversation-heading">
      <h2 id="workspace-conversation-heading">Conversation</h2>
      <p class="preferences__scope">Workspace defaults · saved in this browser on this device.</p>
      <SettingsRow label="Tool calls" hint="Group related activity in the transcript.">
        <SegmentedControl
          label="Tool calls"
          value={workspaceDisplay().toolCalls}
          options={toolCallModes.map((value) => ({ value, label: toolCallLabels[value] }))}
          onChange={(toolCalls) => changeDisplay({ toolCalls })}
        />
      </SettingsRow>
      <SettingsRow label="Collapse long pastes" hint="Large text stays editable.">
        <select
          aria-label="Collapse long pastes"
          value={workspaceDisplay().collapsePastes}
          onChange={(event) => {
            const next = event.currentTarget.value as PasteCollapseMode
            if (pasteCollapseModes.includes(next)) changeDisplay({ collapsePastes: next })
          }}
        >
          <For each={pasteCollapseModes}>{(mode) => <option value={mode}>{pasteCollapseLabels[mode]}</option>}</For>
        </select>
      </SettingsRow>
      <div class="preferences__row">
        <span class="preferences__copy"><strong>Model & reasoning</strong><small>Use your own model and variant.</small></span>
        <button type="button" class="preferences__link-action" onClick={(event) => props.onOpenModels(event.currentTarget)}>Model & reasoning<Icon name="chevron-right" size={18} aria-hidden="true" /></button>
      </div>
      <Show when={failed()}>{(patch) => <p class="preferences__alert" role="alert">This browser could not save your preference. <button type="button" class="button button--small" onClick={() => changeDisplay(patch())}>Retry</button></p>}</Show>
      <Show when={displayStatus()}><p class="preferences__status" role="status">{displayStatus()}</p></Show>
    </section>
  </>
}

function AgentsSkillsSettings(props: SettingsProps & {
  readonly onOpenWorkspace: (source: HTMLElement) => void
  readonly onOpenSkillsManager: (source: HTMLElement) => void
  readonly registerReset: (handler: (() => void) | undefined) => void
}) {
  const remote = useRemote()
  const catalog = () => props.target && remote.state().catalogs[catalogKey(props.target)]
  createEffect(() => { if (props.target && !catalog()) void remote.store.loadCatalog(props.target) })
  const workspaceID = () => selectedConnectorWorkspace(remote.state(), props.target && "workspaceID" in props.target ? props.target.workspaceID : undefined)
  const scopeKey = () => agentsSkillsScopeKey(remote.state().activeDeviceID, workspaceID(), remote.state().owner?.id)
  const scopedPrefs = () => readAgentsSkillsScope(scopeKey())
  const recallState = () => remote.state().view?.id === remote.state().activeSessionID ? remote.state().view?.recall : undefined
  const latestRecall = () => recallState()?.entries.at(-1)
  const [failed, setFailed] = createSignal<Partial<AgentsSkillsPrefs>>()
  const [agentStatus, setAgentStatus] = createSignal("")
  const [switchingAgent, setSwitchingAgent] = createSignal(false)
  const [conflicts, setConflicts] = createSignal<readonly SkillPair[]>()
  const [conflictError, setConflictError] = createSignal("")
  const [conflictRefresh, retryConflicts] = createSignal(0)
  const [activatingSkill, setActivatingSkill] = createSignal<string>()
  const [skillStatus, setSkillStatus] = createSignal("")

  const agentSettings = useAgentSettings()
  const saveAgentSettings = async (input: AgentSettingsInput) => {
    if (await agentSettings.save(input) && input.defaultAgent !== undefined) updateScoped({ defaultAgent: undefined })
  }
  createEffect(() => props.registerReset(agentSettings.status() ? () => void saveAgentSettings(agentSettingsDefaults) : undefined))
  onCleanup(() => props.registerReset(undefined))
  const updateScoped = (patch: Partial<AgentsSkillsPrefs>) => {
    setFailed(updateAgentsSkillsScope(scopeKey(), patch) ? undefined : patch)
  }

  const availableAgents = () => catalog()?.status === "ready" ? catalog()!.agents.filter((agent) => !agent.hidden && agent.mode !== "subagent") : []
  const sessionAgent = () => remote.state().view?.id === remote.state().activeSessionID ? remote.state().view?.agent : undefined
  const skillScope = createMemo((): SkillScope | undefined => {
    const state = remote.state()
    if (state.connection.kind !== "connected" || !state.activeDeviceID || !state.activeSessionID || state.view?.id !== state.activeSessionID) return undefined
    return { sessionID: state.activeSessionID, deviceID: state.activeDeviceID, generation: state.generation }
  }, undefined, { equals: (a, b) => a?.sessionID === b?.sessionID && a?.deviceID === b?.deviceID && a?.generation === b?.generation })

  createEffect(() => {
    const owner = skillScope()
    conflictRefresh()
    setConflicts(undefined)
    setConflictError("")
    if (!owner) return
    const controller = new AbortController()
    onCleanup(() => controller.abort())
    void remote.store.readSkillConflicts(owner, controller.signal).then(
      (pairs) => { if (!controller.signal.aborted) setConflicts(pairs) },
      (error: unknown) => { if (!controller.signal.aborted) setConflictError(error instanceof Error ? error.message : "Could not read active skills.") },
    )
  })

  const switchLiveAgent = async (agentID: string) => {
    if (!agentID || switchingAgent() || remote.state().transport.kind !== "open" || !remote.state().activeSessionID) return
    setSwitchingAgent(true)
    setAgentStatus("")
    const ok = await remote.store.switchAgent(agentID)
    setSwitchingAgent(false)
    setAgentStatus(ok ? `Switched current session to ${agentID}.` : `Could not switch current session to ${agentID}.`)
  }

  const activate = async (skillID: string) => {
    if (activatingSkill() || remote.state().transport.kind !== "open" || !remote.state().activeSessionID) return
    setActivatingSkill(skillID)
    setSkillStatus("")
    const ok = await remote.store.activateSkill(skillID)
    setActivatingSkill(undefined)
    setSkillStatus(ok ? `Activated ${skillID} in the active session.` : `Could not activate ${skillID}.`)
    if (ok) retryConflicts((value) => value + 1)
  }

  return <>
    <section class="preferences__group" aria-labelledby="agents-defaults-heading">
      <h2 id="agents-defaults-heading">Defaults</h2>
      <AgentSettingsRows status={agentSettings.status()} agents={availableAgents()} saving={agentSettings.saving()} failure={agentSettings.failure()} onSave={(input) => void saveAgentSettings(input)} />
    </section>
    <section class="preferences__group" aria-labelledby="agents-team-heading">
      <h2 id="agents-team-heading">Team</h2>
      <SettingsLink label="Team tree" hint="Trace each agent and its running processes." onOpen={() => navigateWorkspace(8)} />
      <SettingsLink label="Workspace" hint="Autonomy, sandbox and session goal." onOpen={props.onOpenWorkspace} />
    </section>
    <details class="preferences__more"><summary>More</summary>
    <section class="preferences__group" aria-labelledby="agents-browser-heading">
      <h2 id="agents-browser-heading">This browser</h2>
      <p class="preferences__scope">
        {workspaceID()
          ? `Workspace defaults (${workspaceID()}) · saved in this browser for this workspace.`
          : "Browser defaults · select a workspace to scope agent choices."}
      </p>
      <SettingsRow label="Workspace agent for new chats" hint={availableAgents().length > 0 ? "Used when starting a new conversation in this scope." : "Choose a workspace with a ready catalog to pick an agent."}>
        <div class="preferences__inline-actions">
          <select
            aria-label="Workspace agent for new chats"
            value={scopedPrefs().defaultAgent ?? ""}
            disabled={availableAgents().length === 0}
            onChange={(event) => {
              const value = event.currentTarget.value
              updateScoped({ defaultAgent: value || undefined })
            }}
          >
            <option value="">Catalog default</option>
            <For each={availableAgents()}>{(agent) => <option value={agent.id}>{agent.name}</option>}</For>
          </select>
          <Show when={sessionAgent() && scopedPrefs().defaultAgent && scopedPrefs().defaultAgent !== sessionAgent() && remote.state().transport.kind === "open"}>
            <button type="button" class="button preferences__select-action" disabled={switchingAgent()} onClick={() => void switchLiveAgent(scopedPrefs().defaultAgent!)}>Use on session</button>
          </Show>
        </div>
      </SettingsRow>
      <Show when={sessionAgent()}>{(agent) => <p class="preferences__scope">Live session agent: {agent()}</p>}</Show>
      <Show when={agentStatus()}><p class="preferences__status" role="status">{agentStatus()}</p></Show>
      <Show when={failed()}>{(patch) => <p class="preferences__alert" role="alert">This browser could not save your preference. <button type="button" class="button button--small" onClick={() => updateScoped(patch())}>Retry</button></p>}</Show>
    </section>
    <section class="preferences__group" aria-labelledby="agents-recall-heading">
      <h2 id="agents-recall-heading">Memory & recall</h2>
      <Show when={skillScope()} fallback={<div class="preferences__row"><span class="preferences__copy"><strong>Repository recall</strong><small>Select a connected session to inspect recorded recall receipts.</small></span><button type="button" class="button preferences__select-action" onClick={() => navigateWorkspace(4)}>Select a session</button></div>}>
        <SettingsRow
          label="Recorded recall"
          hint={recallHint(recallState() ?? emptyRecall)}
        >
          <span class="preferences__agent-meta">
            {latestRecall()
              ? latestRecall()!.outcome === "injected"
                ? `Injected · ${latestRecall()!.injectedTokens} tok`
                : latestRecall()!.outcome === "abstained"
                  ? "Abstained"
                  : "Restored"
              : "Idle"}
          </span>
        </SettingsRow>
      </Show>
      <p class="preferences__notice">Automatic skill activation and automatic repository recall are configured on the runtime and repository, not through remote toggles.</p>
    </section>
    <section class="preferences__group" aria-labelledby="agents-active-skills-heading">
      <h2 id="agents-active-skills-heading">Active skills</h2>
      <Show when={skillScope()} fallback={<div class="preferences__row"><span class="preferences__copy"><strong>Session skills</strong><small>Select a connected session to inspect active skills and conflicts.</small></span><button type="button" class="button preferences__select-action" onClick={() => navigateWorkspace(4)}>Select a session</button></div>}>
        <Show when={conflictError()}>
          <p class="preferences__alert" role="alert">{conflictError()} <button type="button" class="button button--small" onClick={() => retryConflicts((value) => value + 1)}>Retry</button></p>
        </Show>
        <Show when={!conflictError() && conflicts()}>
          {(pairs) => <SettingsRow label="Skill conflicts" hint={pairs().length > 0 ? `${pairs().length} conflicting skill pair${pairs().length === 1 ? "" : "s"} in the active session.` : "No active skill conflicts reported."}>
            <div class="preferences__inline-actions">
              <button type="button" class="button preferences__select-action" onClick={() => navigateWorkspace(95)}>Inspect conflicts</button>
              <button type="button" class="button preferences__select-action" onClick={() => retryConflicts((value) => value + 1)}>Refresh</button>
            </div>
          </SettingsRow>}
        </Show>
        <Show when={!conflictError() && !conflicts()}><p class="preferences__notice" role="status">Reading active session skills…</p></Show>
      </Show>
      <Show when={skillStatus()}><p class="preferences__status" role="status">{skillStatus()}</p></Show>
      <SettingsRow label="Manage skills" hint="Search installed skills, inspect details, and resolve conflicts.">
        <button type="button" class="button preferences__select-action" onClick={(event) => props.onOpenSkillsManager(event.currentTarget)}>Skills</button>
      </SettingsRow>
    </section>
    <Show when={props.target} fallback={<section class="preferences__group"><div class="preferences__row"><span class="preferences__copy"><strong>Workspace</strong><small>Choose a workspace to load available agents and skills.</small></span><button type="button" class="button preferences__select-action" onClick={() => navigateWorkspace(81)}>Choose a workspace</button></div></section>}>{(target) =>
      <Show when={catalog()?.status === "ready" && catalog()} fallback={<section class="preferences__group"><p role="status" class="preferences__notice">{catalog()?.status === "loading" ? "Loading catalog…" : "The catalog is unavailable."} <button type="button" class="button" disabled={catalog()?.status === "loading"} onClick={() => void remote.store.loadCatalog(target(), { refresh: true })}>Refresh catalog</button></p></section>}>{(data) => <>
        <section class="preferences__group" aria-labelledby="agents-available-heading">
          <h2 id="agents-available-heading">Available agents</h2>
          <For each={data().agents.filter((agent) => !agent.hidden)} fallback={<p class="preferences__notice">No agents available in this workspace.</p>}>{(agent) =>
            <SettingsRow label={agent.name}><span class="preferences__agent-meta">{agent.mode}</span></SettingsRow>
          }</For>
        </section>
        <section class="preferences__group" aria-labelledby="skills-available-heading">
          <h2 id="skills-available-heading">Skills</h2>
          <For each={data().skills} fallback={<p class="preferences__notice">No skills available in this workspace.</p>}>{(skill) =>
            <SettingsRow label={skill.name} hint={skill.description}>
              <div class="preferences__inline-actions">
                <span class="preferences__agent-meta">{skill.slash ? "Slash command" : "Skill"}</span>
                <Show when={remote.state().activeSessionID && remote.state().transport.kind === "open"}>
                  <button type="button" class="button preferences__select-action" disabled={activatingSkill() !== undefined} onClick={() => void activate(skill.id)}>
                    {activatingSkill() === skill.id ? "Activating…" : "Activate"}
                  </button>
                </Show>
              </div>
            </SettingsRow>
          }</For>
        </section>
      </>}</Show>
    }</Show>
    <p class="preferences__notice">The workspace agent choice stays in this browser for your account and workspace.</p>
    </details>
  </>
}

export function SettingsPage(props: SettingsProps) {
  const remote = useRemote()
  const navigationScope = createMemo(() => JSON.stringify([remote.state().owner?.id, remote.state().activeDeviceID, props.target && catalogKey(props.target)]))
  const navigation = createMemo(() => {
    navigationScope()
    return createManagementNavigation()
  })
  const [query, setQuery] = createSignal("")
  const [list, showList] = createSignal(false)
  const motionQuery = window.matchMedia("(prefers-reduced-motion: reduce)")
  const [reducedMotion, setReducedMotion] = createSignal(motionQuery.matches)
  const [pageReset, setPageReset] = createSignal<() => void>()
  const registerReset = (handler: (() => void) | undefined) => { setPageReset(() => handler) }
  onMount(() => {
    const syncMotion = (event: MediaQueryListEvent) => setReducedMotion(event.matches)
    motionQuery.addEventListener("change", syncMotion)
    onCleanup(() => motionQuery.removeEventListener("change", syncMotion))
  })
  const fromHash = () => {
    const bySlug = allSettingsPages.find((page) => location.hash === `#settings/${page.slug}`)
    if (bySlug) return bySlug
    const screen = parseScreenHash(location.hash)
    const target = screen === undefined ? undefined : settingsDestination(screen)
    return target === undefined ? undefined : allSettingsPages.find((page) => page.id === target)
  }
  const [current, select] = createSignal(fromHash() ?? settingsPages[0]!)
  const [accessScreen, setAccessScreen] = createSignal(parseScreenHash(location.hash))
  const [voiceScreen, setVoiceScreen] = createSignal(resolveVoicePageScreen(parseScreenHash(location.hash))?.screen ?? 56)
  const voiceOverview = () => current().id === 56 && voiceScreen() === 56
  const management = () => isManagementPage(current().id)
  createRenderEffect(() => props.onShownPage?.(props.phoneLayout && list() ? undefined : current().id))
  onCleanup(() => props.onShownPage?.(undefined))
  const [goalDrafts, setGoalDrafts] = createSignal<Readonly<Record<string, string>>>({})
  const setGoalDraft = (sessionID: string, value: string | undefined) => {
    setGoalDrafts((prev) => {
      if (value === undefined) return Object.fromEntries(Object.entries(prev).filter(([id]) => id !== sessionID))
      return { ...prev, [sessionID]: value }
    })
  }
  const [origins, setOrigins] = createSignal<readonly { readonly page: SettingsPageInfo; readonly scrollTop: number; readonly triggerLabel?: string }[]>([])
  const origin = () => origins().at(-1)
  const matches = createMemo(() => settingsMatches(query()))
  const mgMatches = createMemo(() => managementMatches(query()))
  const allMatches = createMemo(() => {
    const term = query().trim().toLowerCase()
    const pages = [...matches(), ...mgMatches()]
    const exact = pages.find((page) => page.title.toLowerCase() === term)
    return exact ? [exact, ...pages.filter((page) => page !== exact)] : pages
  })
  const offsets = new Map<number, number>()
  let input!: HTMLInputElement
  let railNav!: HTMLElement
  let body!: HTMLElement
  let inner!: HTMLDivElement
  let title!: HTMLHeadingElement
  const narrowQuery = window.matchMedia("(max-width: 760px)")
  const saveScrollOffset = () => {
    if (!list() && body?.isConnected) offsets.set(current().id, body.scrollTop)
  }
  const revealCurrentNav = () => {
    queueMicrotask(() => {
      railNav?.parentElement?.querySelector<HTMLButtonElement>('button[aria-current="page"]')?.scrollIntoView({ block: "nearest" })
    })
  }
  const restoreScroll = (pageID: number, targetOffset: number) => {
    const apply = () => {
      if (!body.isConnected || current().id !== pageID) return
      body.scrollTop = targetOffset
    }
    queueMicrotask(() => {
      apply()
      if (targetOffset > 0) requestAnimationFrame(apply)
    })
  }
  const open = (page: SettingsPageInfo, updateHash = true, options?: { readonly screen?: number; readonly resetOrigin?: boolean; readonly restoreFocusLabel?: string; readonly scrollTop?: number }) => {
    const nextVoice = resolveVoicePageScreen(options?.screen)?.screen ?? 56
    const changedAccess = accessScreen() !== options?.screen && (page.id === 59 || page.id === 63)
    setAccessScreen(options?.screen)
    const samePage = !changedAccess && current().id === page.id && !list() && (page.id !== 56 || voiceScreen() === nextVoice)
    if (options?.resetOrigin) setOrigins([])
    if (samePage) {
      if (updateHash) history.replaceState(history.state, "", `#settings/${page.slug}`)
      revealCurrentNav()
      return
    }
    saveScrollOffset()
    const targetOffset = changedAccess ? 0 : options?.scrollTop ?? offsets.get(page.id) ?? 0
    if (page.id === 56) setVoiceScreen(nextVoice)
    select(page)
    inner.classList.remove("preferences__scene")
    inner.getAnimations()
    inner.classList.add("preferences__scene")
    showList(false)
    if (updateHash) history.replaceState(history.state, "", `#settings/${page.slug}`)
    revealCurrentNav()
    restoreScroll(page.id, targetOffset)
    queueMicrotask(() => {
      if (!body.isConnected || current().id !== page.id) return
      const label = options?.restoreFocusLabel
      if (label) {
        const trigger = [...body.querySelectorAll<HTMLElement>("button, a")].find((node) => (node.getAttribute("aria-label") ?? node.textContent?.trim()) === label)
        if (trigger) {
          trigger.focus({ preventScroll: true })
          return
        }
      }
      title.focus({ preventScroll: true })
    })
  }
  const drillTo = (page: SettingsPageInfo, source?: HTMLElement) => {
    if (page.id === current().id) return
    const active = source ?? document.activeElement
    const triggerLabel = active instanceof HTMLElement && body.contains(active)
      ? (active.getAttribute("aria-label") ?? active.textContent?.trim() ?? undefined)
      : undefined
    setOrigins((stack) => [...stack, { page: current(), scrollTop: body.scrollTop, triggerLabel }])
    open(page, true)
  }
  const returnToOrigin = () => {
    const stack = origins()
    const frame = stack.at(-1)
    if (!frame) return
    setOrigins(stack.slice(0, -1))
    open(frame.page, true, { restoreFocusLabel: frame.triggerLabel, scrollTop: frame.scrollTop })
  }
  const search = () => {
    if (props.phoneLayout || narrowQuery.matches) {
      saveScrollOffset()
      showList(true)
    }
    input.focus()
  }
  const backToList = () => {
    saveScrollOffset()
    showList(true)
    queueMicrotask(() => {
      const active = railNav?.parentElement?.querySelector<HTMLButtonElement>('button[aria-current="page"]')
      if (active) {
        active.scrollIntoView({ block: "nearest" })
        active.focus({ preventScroll: true })
        return
      }
      input.focus({ preventScroll: true })
    })
  }
  const pairingScreen = () => current().id === 63 && accessScreen() === 67
  const relatedLinks = createMemo(() => current().related.flatMap((id) => {
    if (voiceOverview() || pairingScreen()) return []
    const entry = screenByNumber(id)
    if (!entry) return []
    const dest = settingsDestination(id)
    const target = dest === undefined ? undefined : allSettingsPages.find((page) => page.id === dest)
    if (target && target.id === current().id) return []
    return [{ id, name: entry.name, target }]
  }))
  onMount(() => {
    revealCurrentNav()
    const syncNarrow = (event: MediaQueryListEvent) => {
      if (!event.matches && list()) {
        showList(false)
        restoreScroll(current().id, offsets.get(current().id) ?? 0)
        revealCurrentNav()
      }
    }
    const jump = (event: Event) => {
      if (!(event instanceof CustomEvent) || typeof event.detail !== "number") return
      const page = allSettingsPages.find((entry) => entry.id === settingsDestination(event.detail))
      if (page) open(page, false, { resetOrigin: true, screen: event.detail })
    }
    const hash = () => {
      const page = fromHash()
      if (page) open(page, false, { resetOrigin: true, screen: parseScreenHash(location.hash) })
    }
    const key = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.ctrlKey || event.altKey || event.metaKey || document.querySelector("dialog[open]") || body.closest("[inert]")) return
      if (event.key === "/" && !(event.target instanceof HTMLElement && event.target.closest("input,textarea,select,[contenteditable]"))) { event.preventDefault(); search() }
      if (event.key === "Escape" && (list() || query())) {
        event.preventDefault()
        if (query()) {
          setQuery("")
        } else {
          showList(false)
          restoreScroll(current().id, offsets.get(current().id) ?? 0)
          title.focus({ preventScroll: true })
        }
      }
    }
    narrowQuery.addEventListener("change", syncNarrow)
    window.addEventListener("ycoding-screen", jump)
    window.addEventListener("hashchange", hash)
    document.addEventListener("keydown", key, true)
    const mountedPage = fromHash()
    if (mountedPage && mountedPage.id !== current().id) open(mountedPage, false, { resetOrigin: true, screen: parseScreenHash(location.hash) })
    onCleanup(() => {
      narrowQuery.removeEventListener("change", syncNarrow)
      window.removeEventListener("ycoding-screen", jump)
      window.removeEventListener("hashchange", hash)
      document.removeEventListener("keydown", key, true)
    })
  })
  const accountLabel = () => remote.state().owner?.id?.trim() || "Account"
  const accountInitial = () => accountLabel().slice(0, 1).toUpperCase()
  const item = (page: SettingsPageInfo) => <button class="button button--secondary button--small" type="button" aria-current={current().id === page.id ? "page" : undefined} onClick={() => open(page, true, { resetOrigin: true })}><Icon name={page.icon} size={18} />{page.title}</button>
  return <section class="preferences" classList={{ "preferences--list": list(), "preferences--management": management() }} data-reduced-motion={reducedMotion() ? "system" : undefined} aria-label="Settings">
    <aside class="preferences__rail"><label><Icon name="search" size={17} /><input ref={input} type="search" placeholder="Search settings" aria-label="Search settings" value={query()} onInput={(event) => setQuery(event.currentTarget.value)} onKeyDown={(event) => {
      const first = allMatches()[0]
      if (!event.isComposing && event.key === "Enter" && query().trim().length > 0 && first) { event.preventDefault(); open(first, true, { resetOrigin: true }) }
    }} /><kbd>/</kbd></label><nav aria-label="Settings sections" ref={railNav}>
      <Show when={query().trim()} fallback={<><For each={settingsGroups}>{(group, index) => <><h3>{group}</h3><For each={settingsPages.slice(index() * 5, Math.min(index() * 5 + 5, 14))}>{item}</For></>}</For><h3>Management</h3><For each={managementPages}>{item}</For></>}>
        <For each={allMatches()} fallback={<><p>No matching settings.</p><button type="button" onClick={() => { setQuery(""); input.focus() }}>Clear search</button></>}>{item}</For>
      </Show>
    </nav><button type="button" class="preferences__person" aria-current={current().id === settingsPages[14]!.id ? "page" : undefined} onClick={() => open(settingsPages[14]!, true, { resetOrigin: true })}>
      <span class="preferences__person-avatar" aria-hidden="true">{accountInitial()}</span>
      <span class="preferences__person-copy"><span class="preferences__person-name">{accountLabel()}</span><small>Account & devices</small></span>
      <Icon name="chevron-right" size={16} />
    </button></aside>
    <article ref={body} class="preferences__body" aria-label="Settings details"><div ref={inner} class="preferences__inner preferences__scene">
      <button type="button" class="preferences__back" onClick={backToList}><Icon name="chevron-left" size={17} />{management() ? "All pages" : "All settings"}</button>
      <Show when={origin()}>{(frame) => <button type="button" class="preferences__origin" onClick={returnToOrigin}><Icon name="arrow-left" size={16} />Back to {frame().page.title}</button>}</Show>
      <div class="preferences__heading">
        <div class="preferences__title">
          <Show when={management() || pairingScreen()}><span class="mg-kicker">{management() ? "Management" : "Access & navigation"}</span></Show>
          <h1 ref={title} tabIndex={-1}>{pairingScreen() ? "Pair a device" : current().title}</h1>
        </div>
        <Show when={!pairingScreen() && ([49, 50, 51, 52, 53, 54, 57, 58, 59, 60, 61, 62, 63].includes(current().id) || voiceOverview())}>
          <button type="button" class="preferences__reset" aria-label={current().id === 49 ? "Reset Appearance settings" : current().id === 50 ? "Reset local tool grouping and paste preferences" : `Reset ${current().title}`} disabled={!pageReset()} title={pageReset() ? undefined : "Nothing on this page is stored in this browser."} onClick={() => pageReset()?.()}>
            <Icon name="reset" size={15} />Reset
          </button>
        </Show>
      </div>
      <div class="settings"><Switch>
        <Match when={management()}><ManagementPage navigation={navigation()} pageID={current().id} phoneLayout={props.phoneLayout} target={props.target} connect={props.connect} dots={props.dots} onOpenPage={drillTo} onOpenSession={props.onOpenSession} /></Match>
        <Match when={current().id === 49}><DisplaySettings reducedMotion={reducedMotion()} registerReset={registerReset} /></Match>
        <Match when={current().id === 50}><WorkspaceSettings goalDrafts={goalDrafts} setGoalDraft={setGoalDraft} registerReset={registerReset} onOpenModels={(source) => drillTo(settingsPages[5]!, source)} /></Match>
        <Match when={current().id === 51}><NotificationSettings registerReset={registerReset} onOpenVoice={(source) => drillTo(settingsPages.find((page) => page.id === 56)!, source)}><ExternalNotificationSettings /></NotificationSettings></Match>
        <Match when={current().id === 52}><KeyboardSettings registerReset={registerReset} /></Match>
        <Match when={current().id === 53}><OfficeSettings office={props.office} registerReset={registerReset} /><Show when={props.phoneLayout}><p class="preferences__notice">Phones use the simplified Office floor; the detailed interactive map is available on wider screens.</p></Show></Match>
        <Match when={current().id === 54}><ModelsPage target={props.target} binding={props.binding} connect={props.connect} /></Match>
        <Match when={current().id === 60}><IntegrationsPage target={props.target} dots={props.dots} openPrivacy={(source) => drillTo(settingsPages.find((page) => page.id === 61)!, source)} /></Match>
        <Match when={current().id === 55}><AgentsSkillsSettings {...props} registerReset={registerReset} onOpenWorkspace={(source) => drillTo(settingsPages[1]!, source)} onOpenSkillsManager={(source) => drillTo(managementPages[4]!, source)} /></Match>
        <Match when={current().id === 56}><VoiceSettings screen={voiceScreen()} registerReset={registerReset} /></Match>
        <Match when={current().id === 57}><MeetingDefaults registerReset={registerReset} /></Match>
        <Match when={current().id === 58}><ControlPage openPrivacy={(source) => drillTo(settingsPages.find((page) => page.id === 61)!, source)} /></Match>
        <Match when={current().id === 59}><MachinePage phoneLayout={props.phoneLayout} recovery={accessScreen() === 68} openDevices={(source) => drillTo(settingsPages[14]!, source)} /></Match>
        <Match when={current().id === 61}><PermissionSettings onOpenDiagnostics={(source) => drillTo(settingsPages[13]!, source)} /></Match>
        <Match when={current().id === 62}><DiagnosticsPage registerReset={registerReset} openMachine={(source) => drillTo(settingsPages.find((page) => page.id === 59)!, source)} openPrivacy={(source) => drillTo(settingsPages.find((page) => page.id === 61)!, source)} /></Match>
        <Match when={current().id === 63}>
          <Show when={accessScreen() === 66}>
            <section class="preferences__group" data-invite-required aria-labelledby="invite-required-title">
              <h2 id="invite-required-title">Workspace invitation</h2>
              <p class="settings__hint">Open the private invitation link from the workspace owner. Review the issuer and destination before accepting. Accepting replaces this browser’s current account.</p>
            </section>
          </Show>
          <Show when={pairingScreen()} fallback={<AccountPage expanded={accessScreen() === 65} openMachine={(source) => drillTo(settingsPages.find((page) => page.id === 59)!, source)} />}>
            <DeviceSettings pairingCard onCancelPairing={() => open(settingsPages[14]!, true, { resetOrigin: true })} />
          </Show>
        </Match>
      </Switch></div>
      <Show when={relatedLinks().length}><section class="preferences__group" aria-labelledby="related-pages-heading"><h2 id="related-pages-heading">Related pages</h2><For each={relatedLinks()}>{(entry) => <button type="button" class="preferences__link" onClick={(event) => { if (entry.target) drillTo(entry.target, event.currentTarget); else navigateWorkspace(entry.id) }}>{entry.name}<Icon name="chevron-right" /></button>}</For></section></Show>
    </div></article>
  </section>
}
