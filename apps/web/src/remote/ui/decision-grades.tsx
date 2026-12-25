import { For, Show, createMemo } from "solid-js"
import { Icon } from "../../ui/icon"
import { escalationText, gradeLabel, type DecisionProvenanceView, type GradeView, type GuardrailDecisionView } from "../decision-grades"

export function DecisionGrades(props: { readonly grades: readonly GradeView[]; readonly selected?: string }) {
  return <ul class="decision-grades" aria-label="Choice grades">
    <For each={props.grades}>{(grade) => <li data-selected={grade.choice === props.selected ? "true" : undefined}>
      <strong class="decision-grades__choice">{gradeLabel(grade.choice)}</strong>
      <span class="decision-grades__meta">confidence {String(grade.confidence)}<Show when={grade.choice === props.selected}> · Selected</Show></span>
      <p>{grade.evidence}</p>
    </li>}</For>
  </ul>
}

export function DecisionProvenance(props: { readonly provenance: DecisionProvenanceView }) {
  return <>
    <Show when={props.provenance.reason}><p class="request__note">{escalationText(props.provenance)}</p></Show>
    <Show when={props.provenance.grades?.length} fallback={<Show when={props.provenance.reason === undefined && (props.provenance.choice !== undefined || props.provenance.confidence !== undefined)}>
      <p class="request__note">model choice {props.provenance.choice ?? "not recorded"} · confidence {props.provenance.confidence === undefined ? "not recorded" : String(props.provenance.confidence)}</p>
    </Show>}><DecisionGrades grades={props.provenance.grades ?? []} selected={props.provenance.choice} /></Show>
  </>
}

export function GuardrailDecisionRows(props: { readonly decisions: readonly GuardrailDecisionView[]; readonly list?: boolean; readonly describe?: (decision: GuardrailDecisionView) => { readonly action?: string; readonly source: string } }) {
  return <Show when={props.decisions.length}><section class="guardrail-decisions" aria-label="Guardrail decisions">
    <For each={props.decisions.map((item) => item.requestID)}>{(id) => {
      const item = () => props.decisions.find((entry) => entry.requestID === id)!
      const timestamp = () => new Date(item().created)
      const description = createMemo(() => props.describe?.(item()))
      return <article data-guardrail-request={id}><details class="transcript-notice">
        <summary>
          <Icon name={props.list ? "check" : "chevron-right"} size={16} />
          <Show when={props.list} fallback={<strong>Guardrail</strong>}>
            <span class="guardrail-decisions__row">
              <Show when={description()?.action} fallback={<strong>Guardrail decision</strong>}>{action => <strong>{action()}</strong>}</Show>
              <small>{description()?.source ?? "This Session"} · <Show when={Number.isFinite(timestamp().getTime())} fallback="Time unrecorded"><time datetime={timestamp().toISOString()}>{timestamp().toLocaleString()}</time></Show> · {item().reply === "always" && !item().closed ? "Session family" : "This request only"}</small>
            </span>
          </Show>
          <span class="transcript-notice__status">{item().closed ? `${item().closed} · did not run` : item().reply === "reject" ? "rejected" : item().reply === "always" ? "approved always" : "approved once"}<Show when={props.list}> · {item().decidedBy === "decision-model" ? "Automatic" : item().decidedBy === "coordinator" ? "Coordinator" : item().decidedBy === "manual" ? "Manual" : "Recorded"}</Show></span>
        </summary>
        <p class="request__note"><Show when={Number.isFinite(timestamp().getTime())} fallback="Time unrecorded"><time datetime={timestamp().toISOString()}>{timestamp().toLocaleString()}</time></Show> · {item().decidedBy === "decision-model" ? "Automatic · decision model" : item().decidedBy === "coordinator" ? "Coordinator" : item().decidedBy === "manual" ? "Manual" : "Decision maker unrecorded"}</p>
        <p class="request__note">Session <code>{item().sessionID}</code></p>
        <Show when={item().source}>{source => <p class="request__note">Source <code>{sourceLabel(source())}</code></p>}</Show>
        <p class="request__note">Request <code>{id}</code><Show when={item().ruleIDs?.length}> · Rules: {item().ruleIDs?.join(", ")}</Show></p>
        <DecisionProvenance provenance={item()} />
      </details></article>
    }}</For>
  </section></Show>
}

function sourceLabel(source: NonNullable<GuardrailDecisionView["source"]>) {
  return source.type === "external" ? `Invocation ${source.invocationID}` : `Message ${source.messageID} · Call ${source.callID}`
}
