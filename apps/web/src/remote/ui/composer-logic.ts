import { availableCommands, catalogKey, modelDisplayLabel, modelDisplayName, type AgentAttachmentInput, type CatalogTarget, type CatalogView, type FileAttachmentInput, type FileOption, type ModelOption } from "../catalog"
import type { ModelRefView } from "../projection"
import type { RemoteDeviceInfo } from "@ycoding-ai/remote"
import { displayDeviceName } from "../device-alias"

export type Trigger = "/" | "@" | "$" | "#"
export type MentionPart =
  | { readonly kind: "file"; readonly uri: string; readonly name?: string; readonly description?: string; readonly mention: { readonly start: number; readonly end: number; readonly text: string } }
  | { readonly kind: "agent"; readonly name: string; readonly mention: { readonly start: number; readonly end: number; readonly text: string } }
  | { readonly kind: "skill"; readonly id: string; readonly mention: { readonly start: number; readonly end: number; readonly text: string } }
export type ComposerOption = { readonly label: string; readonly description?: string; readonly kind: "command" | "file" | "agent" | "skill"; readonly value: string; readonly uri?: string }
const unsupportedSlashActions = new Set(["cd", "editor", "skills", "btw", "btw-send", "daybreak", "move", "dots", "sleep", "wake"])
const autonomyActions = {
  defer: { kind: "defer", description: "Toggle deferral of unresolved decisions" },
  sandbox: { kind: "sandbox", description: "Toggle Sandboxed and Full Access execution mode" },
  "keep-awake": { kind: "keepAwake", description: "Toggle keeping this machine awake" },
} as const
export const approvalActions = {
  "always-ask": { mode: "manual", description: "Set approval mode to Always Ask" },
  "approve-for-me": { mode: "approve_for_me", description: "Set approval mode to Approve for me" },
  auto: { mode: "auto", description: "Set approval mode to Auto" },
} as const
const localSessionActions = new Set(["goal", "suggest", ...Object.keys(autonomyActions), ...Object.keys(approvalActions)])

export type PromptGenerateMode = "start" | "steer" | "queue" | "goal"

export function promptGenerateModes(sessionSelected: boolean) {
  return [
    { id: "start" as const, label: "Start a task" },
    ...(sessionSelected ? [{ id: "steer" as const, label: "Steer" }, { id: "queue" as const, label: "Queue follow-up" }] : []),
    { id: "goal" as const, label: "Goal objective" },
  ]
}

export function queuedPromptIndicator(draft: string, queued: string | undefined) {
  return queued !== undefined && queued === draft && draft !== "" ? "This message will be queued" : undefined
}

export function queuedDraftDelivery(draft: string, queued: string | undefined, selected: "steer" | "queue"): "steer" | "queue" {
  return queuedPromptIndicator(draft, queued) ? "queue" : selected
}

export function effortLabel(variant: string): string {
  const labels: Record<string, string> = { none: "None", minimal: "Minimal", low: "Low", medium: "Medium", high: "High", xhigh: "Extra High", "extra high": "Extra High", max: "Max", persistent: "Persistent", default: "Default" }
  return Object.hasOwn(labels, variant.toLowerCase()) ? labels[variant.toLowerCase()]! : variant
}

export function orderedVariants(variants: readonly string[]): string[] {
  const intensity = ["none", "minimal", "low", "medium", "high", "xhigh", "max", "persistent"]
  return [...variants].sort((a, b) => {
    const left = intensity.indexOf(a === "persistent" ? a : effortLevel(a))
    const right = intensity.indexOf(b === "persistent" ? b : effortLevel(b))
    return (left < 0 ? intensity.length : left) - (right < 0 ? intensity.length : right)
  })
}

export function sameModel(left: ModelRefView | undefined, right: ModelRefView | undefined): boolean {
  return left !== undefined && right !== undefined && left.providerID === right.providerID && left.id === right.id && left.variant === right.variant && left.profile === right.profile
}

export function variantsForModel(model: ModelOption | undefined, profile: string | undefined) {
  if (model === undefined) return []
  if (profile === undefined) return model.variants
  return model.profiles?.find((item) => item.name === profile)?.variants ?? []
}

export function modelSelectionKey(target: CatalogTarget | undefined, deviceID: string | undefined, generation: number) {
  return target === undefined ? undefined : JSON.stringify([catalogKey(target), deviceID ?? null, generation])
}

export function defaultVariantForModel(model: ModelOption, profile: string | undefined, preferred?: string): string | undefined {
  const variants = variantsForModel(model, profile)
  if (preferred !== undefined && variants.includes(preferred)) return preferred
  if (model.enabled !== false || (model.profiles?.length ?? 0) > 0 || variants.length === 0) return undefined
  for (const candidate of ["medium", "high", "low"]) {
    const match = variants.find((variant) => variant.toLowerCase() === candidate)
    if (match !== undefined) return match
  }
  return orderedVariants(variants)[0]
}

export function modelSelection(models: readonly ModelOption[], selected: ModelRefView | undefined): { readonly model?: ModelRefView; readonly warning?: string; readonly blocked?: boolean } {
  if (!selected) return {}
  const option = models.find((item) => item.providerID === selected.providerID && item.id === selected.id)
  if (!option) return { model: selected, blocked: true, warning: `Model ${selected.id} is not offered by this machine. Choose another model before sending.` }
  const name = modelDisplayName(models, option)
  const profile = selected.profile === undefined ? undefined : option.profiles?.find((item) => item.name === selected.profile)
  if (selected.profile !== undefined && profile === undefined) return { model: selected, blocked: true,
    warning: `Profile ${selected.profile} is not offered for ${name}. Choose an available profile or use the provider default before sending.` }
  if (selected.profile === undefined && option.enabled === false) {
    if ((option.profiles?.length ?? 0) > 0) return { model: selected, blocked: true,
      warning: `${name} requires a named profile. Choose an available profile before sending.` }
    if (option.variants.length === 0) return { model: selected, blocked: true,
      warning: `Model ${selected.id} is not offered by this machine. Choose another model before sending.` }
    if (selected.variant === undefined) return { model: selected, blocked: true,
      warning: `${name} requires an offered effort. Choose an effort before sending.` }
  }
  if (selected.variant !== undefined && !variantsForModel(option, selected.profile).includes(selected.variant)) return { model: selected, blocked: true,
    warning: `Saved effort ${selected.variant} is not offered${selected.profile === undefined ? ` for ${name}` : ` by profile ${selected.profile} for ${name}`}. Clear the reasoning effort override, or select this model again and choose an offered effort before sending.` }
  return { model: selected }
}

const modelKey = (providerID: string, id: string) => JSON.stringify([providerID, id])
function indexModels(models: readonly ModelOption[]) {
  const byKey = new Map<string, ModelOption>()
  for (const option of models) {
    const key = modelKey(option.providerID, option.id)
    if (!byKey.has(key)) byKey.set(key, option)
  }
  return byKey
}

export function visibleModels(models: readonly ModelOption[]): ModelOption[] {
  const byKey = indexModels(models)
  return models.filter(({ providerID, speed }) => {
    if (speed === undefined) return true
    if (byKey.has(modelKey(providerID, speed.base))) return false
    return speed.tier === "fast" || !models.some((item) => item.providerID === providerID && item.speed?.base === speed.base && item.speed.tier === "fast")
  }).map((option) => ({ ...option, name: modelDisplayName(models, option) }))
}

export type ModelPickerOption = ModelOption & { readonly recentSelection?: ModelRefView }

export function orderedModelOptions(models: readonly ModelOption[], recent: readonly ModelRefView[], selected: ModelRefView | undefined): ModelPickerOption[] {
  const available = visibleModels(models)
  const byKey = indexModels(available)
  const all = indexModels(models)
  const seenRecent = new Set<string>()
  const recentOptions = recent.flatMap((model) => {
    const original = all.get(modelKey(model.providerID, model.id))
    if (!original) return []
    const base = original.speed?.base
    const option = base === undefined ? byKey.get(modelKey(model.providerID, model.id))
      : byKey.get(modelKey(model.providerID, base)) ?? available.find((item) => item.providerID === model.providerID && item.speed?.base === base)
    if (!option) return []
    const row = { ...option, recentSelection: model }
    const key = JSON.stringify([option.providerID, option.id, profileForModel(models, selected, row)])
    if (seenRecent.has(key)) return []
    seenRecent.add(key)
    return [row]
  })
  const recentKeys = new Set(recentOptions.map((item) => modelKey(item.providerID, item.id)))
  const byProvider = new Map<string, ModelOption[]>()
  for (const item of available) {
    if (recentKeys.has(modelKey(item.providerID, item.id))) continue
    const group = byProvider.get(item.providerID)
    if (group) group.push(item)
    else byProvider.set(item.providerID, [item])
  }
  const providers = [...byProvider.keys()].sort((left, right) => {
    if (left === selected?.providerID) return right === selected.providerID ? 0 : -1
    if (right === selected?.providerID) return 1
    return left.localeCompare(right)
  })
  return [...recentOptions, ...providers.flatMap((provider) => byProvider.get(provider)!)]
}

export type ModelSpeed = "standard" | "fast" | "ultrafast"

export function modelSpeeds(models: readonly ModelOption[], selected: ModelRefView | undefined) {
  const current = models.find((item) => item.providerID === selected?.providerID && item.id === selected.id)
  if (!current) return undefined
  const baseID = current.speed?.base ?? current.id
  const options = (["standard", "fast", "ultrafast"] as const).flatMap((speed) => {
    const model = models.find((item) => item.providerID === current.providerID
      && (speed === "standard" ? item.id === baseID && item.speed === undefined : item.speed?.base === baseID && item.speed.tier === speed))
    return model ? [{ speed, label: speed === "standard" ? "Standard" : speed === "fast" ? "Fast" : "Ultrafast", model,
      available: !modelSelection([model], { providerID: model.providerID, id: model.id, ...(selected?.profile === undefined ? {} : { profile: selected.profile }) }).blocked }] : []
  })
  const base = options[0]!.model
  return { base: { ...base, name: modelDisplayName(models, base) }, active: current.speed?.tier ?? "standard", options } as const
}

export function nextMessageModel(
  session: { readonly model?: ModelRefView; readonly agent?: string },
  catalog: Pick<CatalogView, "agents" | "defaultModel"> | undefined,
): ModelRefView | undefined {
  return session.model ?? catalog?.agents.find((item) => item.id === session.agent)?.model ?? catalog?.defaultModel
}

export function autoModelLabel(models: readonly ModelOption[], using: ModelRefView | undefined): string {
  const option = models.find((item) => item.providerID === using?.providerID && item.id === using?.id)
  const name = using?.providerID === "grok" ? footerModelName(using, option) : option?.name ?? using?.id
  return name === undefined ? "Auto" : `Auto · ${name}`
}

export function footerModelName(selected: ModelRefView | undefined, base: ModelOption | undefined): string {
  if (base?.providerID === "grok") return modelDisplayName([base], base)
  if (base) return `${base.providerName ?? base.providerID}/${base.name}`
  return selected ? modelDisplayLabel({ providerID: selected.providerID, id: selected.id }) : "Model"
}

export function switchModelSpeed(models: readonly ModelOption[], selected: ModelRefView | undefined, speed: ModelSpeed): ModelRefView | undefined {
  const option = modelSpeeds(models, selected)?.options.find((item) => item.speed === speed && item.available)
  if (!option) return undefined
  const target = option.model
  const profile = selected?.providerID === target.providerID ? selected.profile : undefined
  const variant = selected?.variant && variantsForModel(target, profile).includes(selected.variant) ? selected.variant : undefined
  return { providerID: target.providerID, id: target.id, ...(variant ? { variant } : {}), ...(profile ? { profile } : {}) }
}

export function pickModelOption(models: readonly ModelOption[], item: ModelPickerOption, current: ModelRefView | undefined, rememberedVariant?: (model: ModelOption, profile?: string) => string | undefined): ModelRefView | undefined {
  const recent = item.recentSelection
  const target = recent ? models.find((model) => model.providerID === recent.providerID && model.id === recent.id) : item
  if (!target) return undefined
  const profile = profileForModel(models, current, item)
  const speeds = modelSpeeds(models, current)
  if (!recent && current && speeds?.base.providerID === item.providerID && speeds.base.id === item.id && current.profile === profile && !modelSelection(models, current).blocked) return current
  const currentVariant = current?.providerID === target.providerID && current.id === target.id && current.profile === profile ? current.variant : undefined
  const variant = defaultVariantForModel(target, profile, recent?.variant ?? currentVariant ?? rememberedVariant?.(target, profile))
  const chosen = { providerID: target.providerID, id: target.id, ...(variant === undefined ? {} : { variant }), ...(profile === undefined ? {} : { profile }) }
  return !recent && speeds && speeds.active !== "standard" ? switchModelSpeed(models, chosen, speeds.active) ?? chosen : chosen
}

export function profileForModel(models: readonly ModelOption[], current: ModelRefView | undefined, target: ModelPickerOption) {
  return target.recentSelection?.profile ?? (current?.providerID === target.providerID ? current.profile : undefined)
}

export function filterModelOptions(options: ModelPickerOption[], current: ModelRefView | undefined, query: string) {
  const term = query.trim().toLowerCase()
  if (!term) return options
  return options.filter(item => [item.name, item.id, item.providerName ?? item.providerID, item.providerID,
    profileForModel(options, current, item), ...(item.profiles?.map(profile => profile.name) ?? [])].join(" ").toLowerCase().includes(term))
}

export function effortLevel(variant: string | undefined) {
  const label = variant === undefined ? undefined : effortLabel(variant).toLowerCase()
  const level = label === "extra high" ? "xhigh" : label
  return level === "none" || level === "minimal" || level === "low" || level === "medium" || level === "high" || level === "xhigh" || level === "max" ? level : "fallback"
}

export function triggerAt(text: string, cursor: number): { trigger: Trigger; start: number; query: string } | undefined {
  const prefix = text.slice(0, cursor)
  const match = prefix.match(/(^|\s)([/@$#])([^\s]*)$/)
  if (!match) return undefined
  const trigger: Trigger = match[2] === "/" ? "/" : match[2] === "@" ? "@" : match[2] === "$" ? "$" : "#"
  const start = prefix.length - match[3]!.length - 1
  if (trigger === "/" && start !== 0) return undefined
  return { trigger, start, query: match[3]! }
}

export function tokenKey(match: { readonly trigger: Trigger; readonly start: number; readonly query: string }): string {
  return `${match.trigger}${match.start}:${match.query}`
}

export function suggestionTrigger(text: string, cursor: number, dismissed: string | undefined) {
  const match = triggerAt(text, cursor)
  return match && tokenKey(match) !== dismissed ? match : undefined
}

export function autocompleteBound(availableAbove: number, viewportHeight: number, phone = false): number {
  const share = phone ? viewportHeight * 0.75 : Math.min(360, viewportHeight * 0.4)
  return Math.floor(Math.max(54, Math.min(share, availableAbove - 8)))
}

export function autocompleteGap(availableAbove: number): number {
  return Math.floor(Math.max(0, Math.min(8, availableAbove - 54)))
}

const canonical = (value: string) => value.toLocaleLowerCase().replace(/[:/._]+/g, "-")

function fuzzy(value: string, search: string): number {
  if (!search) return 1
  const target = canonical(value)
  const at = target.indexOf(search)
  if (at >= 0) return 100 - at
  let offset = 0
  let score = 0
  for (const character of search) {
    const index = target.indexOf(character, offset)
    if (index < 0) return -Infinity
    offset = index + character.length
    score -= index
  }
  return score
}

export function needsCatalogRead(target: CatalogTarget | undefined, catalog: CatalogView | undefined, transportOpen: boolean) {
  return target !== undefined && transportOpen && catalog === undefined
}

export function optionsForTrigger(trigger: Trigger, query: string, source: CatalogView | undefined, files: readonly FileOption[], sessionActions = true): ComposerOption[] {
  const catalog = source?.status === "ready" ? source : { skills: [], agents: [], references: [], resources: [], commands: [] }
  const skills: ComposerOption[] = catalog.skills.map((skill) => ({ label: `$${skill.id}`, description: skill.description ?? skill.name, kind: "skill", value: skill.id }))
  const agents: ComposerOption[] = catalog.agents.filter((agent) => !agent.hidden && agent.mode !== "primary" && agent.id !== "btw")
    .map((agent) => ({ label: `@${agent.id}`, description: agent.description ?? agent.name, kind: "agent", value: agent.id }))
  const resources: ComposerOption[] = [...catalog.references, ...catalog.resources]
    .map((resource) => ({ label: `@${resource.name}`, description: resource.description, kind: "file", value: resource.name, uri: resource.uri }))
  const candidates: ComposerOption[] = trigger === "/"
    ? [...(sessionActions ? [{ label: "/compact", description: "Compact this Session's context", kind: "command" as const, value: "compact" }, { label: "/goal", description: "Set an autonomous goal", kind: "command" as const, value: "goal" }, { label: "/suggest", description: "Suggest your next message", kind: "command" as const, value: "suggest" }, ...Object.entries({ ...autonomyActions, ...approvalActions }).map(([name, action]) => ({ label: `/${name}`, description: action.description, kind: "command" as const, value: name }))] : []), { label: "/prompt", description: "Generate a prompt from a rough intent", kind: "command" as const, value: "prompt" }, ...availableCommands(source).filter((command) => !unsupportedSlashActions.has(command.name) && command.name !== "compact" && command.name !== "prompt" && (!sessionActions || !localSessionActions.has(command.name))).map((command) => ({ label: `/${command.name}`, description: command.description, kind: "command" as const, value: command.name })), ...(sessionActions ? skills.filter((_, index) => catalog.skills[index]?.slash).map((skill) => ({ ...skill, label: `/${skill.value}` })) : [])]
    : trigger === "@" ? [...catalog.references.map((resource) => resources.find((item) => item.uri === resource.uri)!), ...agents, ...catalog.resources.map((resource) => resources.find((item) => item.uri === resource.uri)!), ...files.map((file) => ({ label: `@${file.path}`, kind: "file" as const, value: file.path, uri: file.uri }))]
      : trigger === "$" ? skills : [...skills.map((skill) => ({ ...skill, label: catalog.skills.find((item) => item.id === skill.value)?.name ?? skill.label })), ...agents.map((agent) => ({ ...agent, label: catalog.agents.find((item) => item.id === agent.value)?.name ?? agent.label }))]
  const search = canonical(query)
  return candidates.map((option) => ({ option, score: Math.max(fuzzy(option.value, search), fuzzy(option.description ?? "", search) - 20) }))
    .filter((entry) => entry.score > -Infinity)
    .sort((a, b) => b.score - a.score || a.option.label.localeCompare(b.option.label))
    .map((entry) => entry.option)
}

export function applyMention(text: string, start: number, end: number, option: ComposerOption, parts: readonly MentionPart[]) {
  const prefix = option.kind === "skill" && text[start] !== "/" ? "$" : option.kind === "command" || text[start] === "/" ? "/" : "@"
  const mention = `${prefix}${option.value}`
  const next = `${text.slice(0, start)}${mention}${text[end] === " " ? "" : " "}${text.slice(end)}`
  const retained = reconcileMentions(text, next, parts)
  if (option.kind === "command" || prefix === "/") return { text: next, cursor: start + mention.length + (text[end] === " " ? 0 : 1), parts: retained }
  const range = { start, end: start + mention.length, text: mention }
  const part: MentionPart = option.kind === "skill" ? { kind: "skill", id: option.value, mention: range }
    : option.kind === "agent" ? { kind: "agent", name: option.value, mention: range }
      : { kind: "file", uri: option.uri!, name: option.value, mention: range }
  return { text: next, cursor: start + mention.length + (text[end] === " " ? 0 : 1), parts: [...retained, part] }
}

export function reconcileMentions(before: string, after: string, parts: readonly MentionPart[]): MentionPart[] {
  let first = 0
  while (first < before.length && first < after.length && before[first] === after[first]) first++
  let sharedEnd = 0
  while (sharedEnd < before.length - first && sharedEnd < after.length - first && before[before.length - sharedEnd - 1] === after[after.length - sharedEnd - 1]) sharedEnd++
  const oldEnd = before.length - sharedEnd
  const shift = after.length - before.length
  return parts.flatMap((part) => {
    if (part.mention.start < oldEnd && part.mention.end > first) return []
    const start = part.mention.start >= oldEnd ? part.mention.start + shift : part.mention.start
    return after.slice(start, start + part.mention.text.length) === part.mention.text
      ? [{ ...part, mention: { ...part.mention, start, end: start + part.mention.text.length } }]
      : []
  })
}

export function submission(text: string, parts: readonly MentionPart[], catalog: CatalogView | undefined, delivery: "steer" | "queue", agent?: string, model?: ModelRefView, forceModelSwitch = false) {
  const trimmed = text.trim()
  const command = trimmed.match(/^\/([^\s]+)(?:\s+([\s\S]*))?$/)
  if (command?.[1] === "compact") return command[2]?.trim()
    ? { kind: "invalid" as const, message: "Use /compact without arguments." }
    : { kind: "compact" as const }
  if (command?.[1] === "goal") return command[2]?.trim()
    ? { kind: "goal" as const, input: { goal: command[2].trim() } }
    : { kind: "invalid" as const, message: "Enter goal text after /goal." }
  const approval = Object.entries(approvalActions).find(([action]) => action === command?.[1])?.[1]
  if (approval) return command?.[2]?.trim()
    ? { kind: "invalid" as const, message: `Use /${command[1]} without arguments.` }
    : { kind: "approvalMode" as const, mode: approval.mode }
  const autonomy = Object.entries(autonomyActions).find(([action]) => action === command?.[1])?.[1]
  if (autonomy) return command?.[2]?.trim()
    ? { kind: "invalid" as const, message: `Use /${command[1]} without arguments.` }
    : { kind: autonomy.kind }
  if (command?.[1] === "suggest") {
    const hint = command[2]?.trim()
    return { kind: "suggest" as const, input: hint ? { hint } : {} }
  }
  if (command?.[1] === "prompt") {
    const intent = command[2]?.trim()
    const input: { intent?: string; mode?: PromptGenerateMode; memory?: readonly ("repository" | "knowledge")[]; agent?: string; model?: ModelRefView } = intent ? { intent } : {}
    return { kind: "promptGenerate" as const, input }
  }
  if (command && unsupportedSlashActions.has(command[1]!)) return { kind: "invalid" as const, message: "This slash action is unavailable in the web composer." }
  const files: FileAttachmentInput[] = parts.filter((part): part is Extract<MentionPart, { kind: "file" }> => part.kind === "file")
    .map((part) => ({ uri: part.uri, name: part.name, description: part.description, mention: part.mention }))
  const agents: AgentAttachmentInput[] = parts.filter((part): part is Extract<MentionPart, { kind: "agent" }> => part.kind === "agent")
    .map((part) => ({ name: part.name, mention: part.mention }))
  const base = { delivery, ...(files.length ? { files } : {}), ...(agents.length ? { agents } : {}), ...(agent ? { agent } : {}), ...(model ? { model } : {}), ...(forceModelSwitch ? { forceModelSwitch: true } : {}) }
  if (command && availableCommands(catalog).some((item) => item.name === command[1])) return { kind: "command" as const, input: { command: command[1]!, ...(command[2] ? { arguments: command[2] } : {}), ...base } }
  if (command && catalog?.status !== "ready" && !command[1]!.includes("/")) return { kind: "invalid" as const, unresolved: true, message: catalog?.status === "loading" && catalog.commandStatus !== "error"
    ? "Checking slash commands. Send again when the catalog is ready."
    : "Slash command not verified. Retry the catalog before sending." }
  if (command && catalog?.status === "ready" && catalog.skills.some((skill) => skill.id === command[1] && skill.slash)) return { kind: "skill" as const, input: { skill: command[1]! } }
  const skills = [...new Set([...parts.filter((part): part is Extract<MentionPart, { kind: "skill" }> => part.kind === "skill").map((part) => part.id), ...(catalog?.skills ?? []).filter((skill) => new RegExp(`(^|\\s)\\$${skill.id.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(?=[\\s.,!?;:)\\]'"\x60]|$)`).test(trimmed)).map((skill) => skill.id)])]
  return { kind: "prompt" as const, input: { text: trimmed, ...base, ...(skills.length ? { skills } : {}) } }
}

export function createDraftRevisions() {
  const revisions = new Map<string, number>()
  const current = (key: string) => revisions.get(key) ?? 0
  return {
    edit: (key: string) => { revisions.set(key, current(key) + 1) },
    capture: (key: string) => {
      const sent = current(key)
      return () => current(key) === sent
    },
  }
}

export function selectedMachineName(devices: readonly Pick<RemoteDeviceInfo, "id" | "name" | "alias">[], deviceID: string | undefined) {
  const device = devices.find((entry) => entry.id === deviceID)
  return device ? displayDeviceName(device) : undefined
}

export function createSelectionSlots() {
  const slots = new Map<string, { readonly start: number; readonly end: number; readonly direction: "forward" | "backward" | "none" }>()
  return {
    clear: () => slots.clear(),
    forget: (key: string) => { slots.delete(key) },
    park: (key: string, start: number, end: number, direction: "forward" | "backward" | "none" | null = "none") => { slots.set(key, { start, end, direction: direction ?? "none" }) },
    recall: (key: string, text: string) => {
      const slot = slots.get(key)
      return slot && { start: settledCursor(text, slot.start), end: settledCursor(text, slot.end), direction: slot.direction }
    },
  }
}

export const settledCursor = (text: string, cursor: number) => Math.min(Math.max(cursor, 0), text.length)
