import { For, Match, Switch, createMemo, type Component } from "solid-js"
import { AtelierSpec, type AtelierStream } from "@ycoding-ai/remote/atelier"
import { NativeCard, type AnswerOrigin } from "../native-composition"
import { blockScope } from "./block-state"
import { IntelligentBlock, type Answer } from "./intelligent-block"
import { dispatchRetryBlock, sanitizeIssuePath } from "./screen-nav"

type Piece =
  | { readonly key: string; readonly type: "text"; readonly text: string }
  | { readonly key: string; readonly type: "block"; readonly id: string }
  | { readonly key: string; readonly type: "legacy"; readonly index: number }
  | { readonly key: string; readonly type: "issue"; readonly message: string }
  | { readonly key: string; readonly type: "pending" }

function pieces(compiled: AtelierStream.Compiled): readonly Piece[] {
  const texts = { count: 0 }
  return compiled.segments.map((segment): Piece => {
    if (segment.type === "text") return { key: `text:${texts.count++}`, type: "text", text: segment.text }
    if (segment.type === "block") return { key: `block:${segment.id}`, type: "block", id: segment.id }
    if (segment.type === "legacy") return { key: `legacy:${compiled.legacy[segment.index]?.id ?? segment.index}`, type: "legacy", index: segment.index }
    if (segment.type === "issue") {
      const issue = compiled.issues[segment.index]
      return { key: `issue:${segment.index}`, type: "issue", message: issue ? AtelierSpec.messages[issue.code] : "Malformed UI component" }
    }
    return { key: "pending", type: "pending" }
  })
}

export function answer(compiled: AtelierStream.Compiled, block: AtelierStream.Block): Answer {
  const issue = block.issue === undefined ? undefined : compiled.issues[block.issue]
  const path = sanitizeIssuePath(issue?.path)
  const issueText = issue
    ? path
      ? `${AtelierSpec.messages[issue.code]} (${path})`
      : AtelierSpec.messages[issue.code]
    : undefined
  return {
    id: block.id, revision: block.revision, spec: block.spec,
    state: block.state.type,
    reason: block.state.type === "invalid" ? block.state.reason : undefined,
    issue: issueText,
  }
}

export function Interleaved(props: { readonly compiled: AtelierStream.Compiled; readonly origin: AnswerOrigin; readonly text: Component<{ readonly text: string }> }) {
  const all = createMemo(() => pieces(props.compiled))
  const byKey = createMemo(() => new Map(all().map(piece => [piece.key, piece])))
  const blocks = createMemo(() => new Map(props.compiled.blocks.map(block => [block.id, answer(props.compiled, block)])))
  const Text = props.text
  return <For each={all().map(piece => piece.key)}>{key => {
    const piece = () => byKey().get(key)
    const text = () => { const value = piece(); return value?.type === "text" ? value : undefined }
    const block = () => { const value = piece(); return value?.type === "block" ? blocks().get(value.id) : undefined }
    const legacy = () => { const value = piece(); return value?.type === "legacy" ? props.compiled.legacy[value.index] : undefined }
    const issue = () => { const value = piece(); return value?.type === "issue" ? value : undefined }
    return <Switch>
      <Match when={text()}>{value => <Text text={value().text} />}</Match>
      <Match when={block()}>{block =>
        <IntelligentBlock block={block()} scope={blockScope(props.origin.messageID, props.origin.ordinal, block().id)} origin={props.origin} />}
      </Match>
      <Match when={legacy()}>{item => <NativeCard item={item()} origin={props.origin} />}</Match>
      <Match when={issue()}>{value => <div class="intelligent-block__warning" role="alert" data-interrupted-update="true">
        <div class="intelligent-block__warning-copy">
          <strong>Update failed. Your last valid content is retained.</strong>
          <span>{value().message}. The surrounding answer is unaffected.</span>
        </div>
        <button type="button" class="button button--secondary button--small" data-action="retry-update"
          onClick={() => dispatchRetryBlock({ origin: props.origin }, () => undefined)}>Retry</button>
      </div>}</Match>
      <Match when={piece()?.type === "pending"}><div class="intelligent-block intelligent-block--pending" role="status" aria-busy="true"><span class="intelligent-block__provenance">Preparing an interactive view</span></div></Match>
    </Switch>
  }}</For>
}
