import { For, Show, createSignal } from "solid-js"
import { Icon } from "../../../ui/icon"
import { onAnswerPurge } from "../../answer-purge"
import type { SessionView } from "../../projection"
import { answerBlocks, answerText } from "./answer"
import { partLabel, reading, stateFor, type Spec } from "./engine"
import { answerOwner, type Values } from "./block-state"

export type AnswerChip = {
  readonly key: string
  readonly kind: "part" | "scenario"
  readonly accountID?: string
  readonly sourceEpoch?: string
  readonly deviceID?: string
  readonly sessionID?: string
  readonly messageID: string
  readonly ordinal: number
  readonly blockID: string
  readonly revision: number
  readonly part?: string
  readonly values?: Values
  readonly label: string
  readonly text: string
}

type Origin = { readonly deviceID?: string; readonly sessionID?: string; readonly messageID: string; readonly ordinal: number; readonly blockID: string; readonly revision: number; readonly spec: Spec }

const [chips, setChips] = createSignal<readonly AnswerChip[]>([])

onAnswerPurge((deviceID, sessionID) => {
  setChips(current => current.filter(chip => !(chip.deviceID === deviceID && chip.sessionID === sessionID)))
})

const provenance = (spec: Spec, origin: Origin) => `From the interactive answer "${spec.title}" (block ${origin.blockID}, revision ${origin.revision}; illustrative model calculation, not a measurement)`

export function partChip(origin: Origin, part: string): AnswerChip | undefined {
  const label = partLabel(origin.spec, part)
  if (!label) return undefined
  const owner = answerOwner()
  const about = (origin.spec.scene?.parts ?? []).filter(entry => entry.id === part || entry.group === part).flatMap(entry => entry.text ? [entry.text] : []).join(" ")
  return { key: `${origin.messageID}/${origin.ordinal}/${origin.blockID}/part`, kind: "part", accountID: owner?.accountID, sourceEpoch: owner?.sourceEpoch, deviceID: origin.deviceID ?? owner?.deviceID, sessionID: origin.sessionID ?? owner?.sessionID, messageID: origin.messageID, ordinal: origin.ordinal, blockID: origin.blockID, revision: origin.revision, part,
    label: `Part · ${label}`, text: `${provenance(origin.spec, origin)}\n- Selected part: ${label}${about ? ` — ${about}` : ""}` }
}

export type Snapshot = { readonly id: string; readonly label: string; readonly revision: number }

export function scenarioChip(origin: Origin, values: Values, snapshot?: Snapshot): AnswerChip {
  const owner = answerOwner()
  const state = stateFor(origin.spec, values)
  const inputs = origin.spec.inputs.filter(input => input.control.type !== "scenario").map(input => {
    const control = input.control
    const value = state[input.id]
    const option = control.type === "segmented" ? control.options.find(entry => entry.value === value)?.label : undefined
    const unit = control.type === "slider" && control.unit ? ` ${control.unit}` : ""
    return `${input.label} ${option ?? (typeof value === "boolean" ? (value ? "on" : "off") : `${value}${unit}`)}`
  })
  const result = reading(origin.spec, values)
  return { key: `${origin.messageID}/${origin.ordinal}/${origin.blockID}/scenario`, kind: "scenario", accountID: owner?.accountID, sourceEpoch: owner?.sourceEpoch, deviceID: origin.deviceID ?? owner?.deviceID, sessionID: origin.sessionID ?? owner?.sessionID, messageID: origin.messageID, ordinal: origin.ordinal, blockID: origin.blockID, revision: origin.revision, values: { ...values },
    label: `Scenario · ${result ? `${result.label} ${result.value}` : origin.spec.title}`,
    text: `${provenance(origin.spec, origin)}${snapshot ? `\n- Referenced snapshot: ${snapshot.label} (${snapshot.id}, saved at revision ${snapshot.revision}${snapshot.revision === origin.revision ? "" : `; the answer is now revision ${origin.revision}`})` : ""}\n- Scenario: ${inputs.join(", ")}${result ? ` → ${result.label} ${result.value}` : ""}` }
}

const sameTarget = (a: AnswerChip, b: AnswerChip) => a.key === b.key && a.sessionID === b.sessionID && a.deviceID === b.deviceID && a.accountID === b.accountID

export function attachChip(chip: AnswerChip | undefined) {
  if (chip) setChips(current => [...current.filter(entry => !sameTarget(entry, chip)), chip])
}

function belongsTo(view: SessionView | undefined, chip: AnswerChip): boolean {
  const owner = answerOwner()
  return view !== undefined && chip.accountID === owner?.accountID && chip.deviceID === owner?.deviceID &&
    (chip.sessionID === undefined ? view.messages.some(message => message.id === chip.messageID) : chip.sessionID === view.id)
}

const inView = (view: SessionView | undefined) => chips().filter(chip => belongsTo(view, chip))

function current(view: SessionView | undefined, chip: AnswerChip): boolean {
  if (chip.sourceEpoch !== undefined && chip.sourceEpoch !== view?.sourceEpoch) return false
  const text = answerText(view, chip.messageID, chip.ordinal)
  const block = text === undefined ? undefined : answerBlocks(chip.messageID, chip.ordinal, text).find(entry => entry.id === chip.blockID)
  return !!block && block.revision === chip.revision && (chip.part === undefined || partLabel(block.spec, chip.part) !== undefined)
}

export function answerTargetsCurrent(view: SessionView | undefined, targets: readonly AnswerChip[]): boolean {
  const owner = answerOwner()
  if (targets.length && owner && owner.sessionID !== view?.id) return false
  return targets.every(chip => belongsTo(view, chip) && current(view, chip))
}

export const answerChips = (view: SessionView | undefined) => inView(view)
export const answerContextBlocked = (view: SessionView | undefined) => !answerTargetsCurrent(view, inView(view))
export const answerContextText = (view: SessionView | undefined) => inView(view).map(chip => chip.text).join("\n")

export function answerPrompt(view: SessionView | undefined, draft: string): string {
  const context = answerContextText(view)
  return context ? `${draft}\n\n${context}` : draft
}

export function clearAnswerChips(sent: readonly AnswerChip[]) {
  setChips(current => current.filter(chip => !sent.includes(chip)))
}

export function AnswerContextTray(props: { readonly view: SessionView | undefined }) {
  return <Show when={answerChips(props.view).length}>
    <For each={answerChips(props.view)}>{chip => {
      const stale = () => !current(props.view, chip)
      return <div class="composer__attachment answer-chip" data-answer-chip={chip.kind} data-stale={stale() || undefined}>
        <Icon name="target" size={16} /><span>{chip.label}</span>
        <Show when={stale()}><span role="status">{chip.label} is no longer in the answer · remove or reselect</span></Show>
        <button type="button" data-action="remove" aria-label={`Remove ${chip.label}`} onClick={() => setChips(list => list.filter(entry => entry !== chip))}><Icon name="close" size={16} /></button>
      </div>
    }}</For>
    <details class="answer-context__preview">
      <summary>Send preview</summary>
      <pre>{answerContextText(props.view)}</pre>
    </details>
  </Show>
}
