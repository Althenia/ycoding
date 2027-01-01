import { For, Show, type JSX } from "solid-js"
import type { RemoteFeatureArm, RemoteFeatureReport, RemoteFeatureRow } from "@ycoding-ai/remote"
import { featureCacheBound, featureCost, featureDay, featureLabel, featureNumber, featureSubtotal, featureTime, featureTokenBound, harnessFeature, hasFeatureCache } from "./usage-feature-model"

const measures = [
  ["observations", "Observations"], ["eligible", "Eligible"], ["assigned", "Assigned"], ["attempted", "Attempted"], ["exposed", "Exposed"],
  ["verified", "Verified"], ["failed", "Failed"], ["cancelled", "Cancelled"], ["pending", "Pending"], ["unknown", "Unknown"], ["overlap", "Overlap"],
  ["logical", "Logical requests"], ["physical", "Physical attempts"], ["reported", "Usage received"], ["priced", "Priced attempts"], ["fallback", "Fallbacks"],
  ["contextTokens", "Added context tokens (estimate)"], ["latencySamples", "Latency samples"], ["p50Ms", "P50 (ms)"], ["p95Ms", "P95 (ms)"], ["p99Ms", "P99 (ms)"],
  ["effect", "Effect"], ["lower", "Lower bound"], ["upper", "Upper bound"],
] as const
const groupMeasures = [
  ["observations", "Observations"], ["attempted", "Attempted"], ["exposed", "Exposed"], ["unknown", "Unknown"], ["verified", "Verified"],
  ["failed", "Failed"], ["cancelled", "Cancelled"], ["pending", "Pending"], ["confirmed", "Confirmed"], ["rejected", "Rejected"],
  ["ambiguous", "Ambiguous"], ["timedOut", "Timed out"], ["evicted", "Evicted"], ["recurring", "Recurring"], ["pathFailures", "Path failures"],
] as const

function Fact(props: { readonly label: string; readonly children: JSX.Element }) {
  return <div><dt>{props.label}</dt><dd>{props.children}</dd></div>
}

function Counts<T extends RemoteFeatureRow | RemoteFeatureArm>(props: { readonly source: T; readonly fields: readonly (readonly [keyof T, string])[] }) {
  return <For each={props.fields}>{([key, label]) => {
    const value = () => props.source[key]
    return <Show when={typeof value() === "number"}><Fact label={label}>{featureNumber(Number(value()))}</Fact></Show>
  }}</For>
}

export function FeatureReceipt(props: { readonly row: RemoteFeatureRow; readonly report: RemoteFeatureReport; readonly day?: string }) {
  const row = () => props.row
  const points = () => row().trend?.filter((point) => !props.day || featureDay(point.from) === props.day)
  return <article class="feature-receipt">
    <div>
      <h3>{featureLabel(row().status)} · {featureLabel(row().basis)}</h3>
      <Show when={row().reason}>{(reason) => <p>{featureLabel(reason())}</p>}</Show>
      <Show when={row().uncertainty}>{(note) => <p>{note()}</p>}</Show>
      <Show when={row().effect !== undefined && !row().uncertainty && row().lower === undefined && row().upper === undefined}><p>No uncertainty estimate was published.</p></Show>
      <p class="feature-receipt__source">{row().receipt}</p>
      <Show when={harnessFeature(row()) && row().id !== "learning.discovery" && !row().arms?.length}><p>Policy decisions and holdout results are not included in this receipt.</p></Show>
    </div>
    <dl class="feature-facts">
      <Fact label="Feature">{row().id} · v{row().version}</Fact>
      <Fact label="Unit">{featureLabel(row().unit)}</Fact>
      <Fact label="Coverage">{featureLabel(row().coverage)}</Fact>
      <For each={[["build", "Build"], ["taskClass", "Task class"], ["providerID", "Provider"], ["modelID", "Model"], ["route", "Route"]] as const}>{([key, label]) =>
        <Show when={row()[key]}>{(value) => <Fact label={label}>{value()}</Fact>}</Show>
      }</For>
      <Counts source={row()} fields={measures} />
      <Show when={featureSubtotal(row())}>{(subtotal) => <Fact label="Known subtotal">{subtotal()}</Fact>}</Show>
      <Show when={row().costBasis}>{(value) => <Fact label="Cost basis">{featureLabel(value())}</Fact>}</Show>
      <Show when={row().costPerVerified !== undefined}><Fact label="Cost per verified outcome">{featureCost(row().costPerVerified!)}</Fact></Show>
      <Show when={row().tokens || row().unit === "logical_request" || hasFeatureCache(row())}>
        <Show when={row().tokens}>{(tokens) => <>
          <Fact label="Reported input tokens">{featureNumber(tokens().input)}</Fact><Fact label="Reported output tokens">{featureNumber(tokens().output)}</Fact>
        </>}</Show>
        <Fact label="Reasoning tokens">{featureTokenBound(row().tokens?.reasoning)}</Fact>
        <Fact label="Cache read tokens">{featureCacheBound(row(), "read")}</Fact>
        <Fact label="Cache write tokens">{featureCacheBound(row(), "write")}</Fact>
      </Show>
    </dl>
    <For each={row().arms}>{(arm) => <section>
      <h3>{featureLabel(arm.name)} · {featureLabel(row().unit)}</h3>
      <dl class="feature-facts"><Counts source={arm} fields={groupMeasures} /></dl>
    </section>}</For>
    <Show when={points()?.length}><section>
      <h3>Daily trend · UTC</h3>
      <ol class="feature-trend"><For each={points()}>{(point) => <li>
        <time datetime={featureTime(point.from)}>{featureDay(point.from)}</time>
        <span>{featureNumber(point.observations)} {row().id === "service.harness" || row().id === "service.recall" ? "exposures" : "observations"}</span>
        <Show when={point.physical !== undefined}><span>{featureNumber(point.physical!)} physical</span></Show>
        <Show when={point.failed !== undefined}><span>{featureNumber(point.failed!)} failed</span></Show>
        <Show when={point.knownCost !== undefined}><span>Known subtotal {featureCost(point.knownCost!)}</span></Show>
      </li>}</For></ol>
    </section></Show>
    <footer class="feature-receipt__source">
      <p>Backend · Updated <time datetime={featureTime(props.report.asOf)}>{featureTime(props.report.asOf)}</time></p>
      <p>Publication {props.report.revision}</p>
    </footer>
  </article>
}
