import { For, Show, createEffect, createMemo, createSignal, createUniqueId, onCleanup, onMount, useContext, type JSX } from "solid-js"
import { Portal } from "solid-js/web"
import { Icon } from "../../ui/icon"
import { Collapsible } from "../../ui/collapsible"
import { remoteDotsPeerLabel } from "@ycoding-ai/remote"
import { commandPreview, toolComponent } from "@ycoding-ai/remote/atelier"
import { EvidenceContext } from "./evidence-context"
import { NativeCard } from "./native-composition"
import { isProcessPart } from "./prompt-units"
import { catalogKey, modelDisplayLabel } from "../catalog"
import { useRemote } from "../context"
import {
  formatPartDuration,
  toolElapsed,
  guardrailContextAvailable,
  isDotSteerSynthetic,
  dotSteerDisplay,
  permissionDisplay,
  classifySyntheticNotice,
  noticeSummary,
  previewText,
  shellOutputNotice,
  shellFailure,
  toolShellID,
  toolSummary,
  toolTone,
  transcriptPartVisible,
  type AssistantPart,
  type MessageAttachment,
  type PendingRequestView,
  type RemoteMessageView,
  type ShellOutputFetch,
  type ShellOutputView,
  type ToolContentBlock,
} from "../projection"
import { ToolInvocation } from "../presentation/tool-invocation"
import { escapeDisplayText, toolDisplayName, toolSourceLabel } from "../presentation/tool-display"
import {
  canUndoOrEditMessage,
  capturedChangesVisible,
  clampOverlayPosition,
  draftWithEditedMessage,
  dotSteerReceipt,
  familyTaskActivity,
  latestPromptProcessing,
  messageCopyText,
  promptReceipt,
  reasoningSummary,
  shellOutputPaging,
  shouldOpenMessageOverlay,
  transcriptActivity,
  userMessageDisplay,
} from "../view-model"
import { parentAnswer, questionAnswerState, questionHistory } from "../question-history"
import { FormAssessment } from "./form-request"
import { DecisionActions } from "./decision-actions"
import { promptUnits } from "./prompt-units"
import { liveStatusLine } from "./unit-status"
import { FormRequest } from "./form-request"
import { guardrailCommand, guardrailHeader, permissionHeader, uniqueStrings, withQueuePosition } from "../decision-dock"
import { humanReviewText, readGradedAnswers } from "../decision-grades"
import { DecisionGrades, DecisionProvenance } from "./decision-grades"
import { ProjectEscalationNote } from "./project-escalation"
import { guardrailWaiting } from "../guardrail-wait"
import { LinkifiedText, Markdown, MarkdownClipboard, MarkdownLinkContext } from "./markdown"
import { isManagedArtifactLink } from "../artifact"
import type { PreviewTarget } from "./artifact-preview"
import { matchesCapturedFile, previewImageMime, type ResolvedFileReference } from "./transcript-links"
import { copyText as copyToClipboard } from "./clipboard"
import { DotTrail } from "./dot-trail"
import { SharedCompactionDivider, SharedDeliveryStatus, SharedMessageTurn, SharedTurnHead } from "./shared-workspace"
import { FileChangeCard } from "./file-change-card"
import { MessageDelete } from "./message-delete"
import { ReplyReactions } from "./reply-reactions"
import { LifecycleEntryView, RecallEntryView } from "./recall-entry"
import { ImagePreview, UserImage } from "./image"
import { AttachmentDownload } from "./attachment-download"
import { LoadingPlaceholder } from "./loading"
import { McpAppResult } from "./mcp-app-result"
import "./transcript.css"
import "./processing-glow.css"

type ToolPartView = Extract<AssistantPart, { kind: "tool" }>
type AssistantMessageView = Extract<RemoteMessageView, { kind: "assistant" }>

function SyntheticNotice(props: { readonly notice: NonNullable<ReturnType<typeof classifySyntheticNotice>> }): JSX.Element {
  const remote = useRemote()
  const notice = props.notice
  if (notice.kind === "member") return <div class="project-event" data-event={notice.event} role="group" aria-label={`Member update: ${notice.label}`}><span class="project-event__glyph" aria-hidden="true"><Icon name={notice.event === "failed" ? "alert" : notice.event === "completed" ? "check" : "team"} size={16} /></span><div class="project-event__heading"><strong>{notice.label}</strong><span class="project-event__status">{notice.event}<Show when={notice.escalatedBy}> by {notice.escalatedBy}</Show></span></div><Show when={notice.excerpt}>{(excerpt) => <div class="project-event__excerpt"><Markdown text={excerpt()} /></div>}</Show><a class="button button--ghost button--small" href={`/remote/session?session_id=${encodeURIComponent(notice.memberSessionID)}${remote.state().activeDeviceID ? `&device_id=${encodeURIComponent(remote.state().activeDeviceID!)}` : ""}`} aria-label={`Open session ${notice.label}`} onClick={(event) => {
    if (event.button !== 0 || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return
    event.preventDefault()
    window.dispatchEvent(new CustomEvent("ycoding:open-session", { detail: { sessionID: notice.memberSessionID, deviceID: remote.state().activeDeviceID } }))
  }}>Open<Icon name="chevron-right" size={16} /></a></div>
  if (notice.kind === "liveControl") return <p class="transcript-notice transcript-notice--live" data-state={notice.state}><strong><Icon name="monitor" size={16} />{notice.label}</strong><Show when={notice.summary}>{(summary) => <span class="transcript-notice__status">{summary()}</span>}</Show></p>
  if (notice.kind === "goal") return <div class="transcript-notice transcript-notice--goal"><strong><Icon name="target" size={16} />{notice.label}</strong><Markdown text={notice.text} /></div>
  if (notice.kind === "completion") return <div class={`transcript-notice transcript-notice--${notice.status}`}><strong><Icon name={notice.status === "failed" ? "alert" : "check"} size={16} />{notice.label} {notice.status}</strong><Show when={notice.description}>{(description) => <Markdown text={description()} />}</Show></div>
  const heading = <><span class="transcript-notice__mark" aria-hidden="true"><Icon name={notice.status === "failed" ? "alert" : notice.status === "completed" ? "check" : "team"} size={16} /></span><strong>Subagent · {notice.label}</strong><span class="transcript-notice__status">{notice.status}</span></>
  return <Show when={notice.excerpt} fallback={<p class={`transcript-notice transcript-notice--${notice.status}`}>{heading}</p>}>
    {(excerpt) => <SubagentNotice class={`transcript-notice transcript-notice--${notice.status}`} label={`Subagent ${notice.label} ${notice.status}`} heading={heading} excerpt={excerpt()} />}
  </Show>
}

function SubagentNotice(props: { readonly class: string; readonly label: string; readonly heading: JSX.Element; readonly excerpt: string }): JSX.Element {
  const [open, setOpen] = createSignal(false)
  const id = createUniqueId()
  return <div class={props.class} data-open={open() ? "" : undefined}>
    <button type="button" class="transcript-notice__toggle" aria-label={props.label} aria-expanded={open()} aria-controls={id} onClick={() => setOpen(!open())}>{props.heading}<Icon name="chevron-right" size={16} /></button>
    <Collapsible open={open()} id={id}><div class="transcript-notice__excerpt"><Markdown text={props.excerpt} /></div></Collapsible>
  </div>
}

/**
 * A part's identity inside one message. A tool call keeps the call ID the device
 * published; text and reasoning keep their ordinal. A projection update replaces the
 * part object, so the key is what lets the row survive that update with its state.
 */
export function partKey(part: AssistantPart): string {
  return part.kind === "tool" ? `tool:${part.callID}` : `${part.kind}:${part.ordinal}`
}

export function attachmentKey(attachment: MessageAttachment, index: number): string {
  return `${index}:${attachment.mime}:${attachment.digest}`
}

export function SentContext(props: { readonly references: ReturnType<typeof userMessageDisplay>["references"] }) {
  return <Show when={props.references}>{refs => <div class="sent-context" role="group" aria-label="Attached context">
    <span class="evidence-kicker">Attached context · untrusted</span>
    <For each={refs()}>{ref => <div>
      <strong>{ref.label}</strong>
      <div class="evidence-reading__text">{ref.excerpt.trim() ? ref.excerpt : "Excerpt unavailable"}</div>
    </div>}</For>
  </div>}</Show>
}

export function toolContentKey(block: ToolContentBlock, index: number): string {
  return `${block.kind}:${index}`
}

export function toolPartExpanded(input: {
  readonly touched: boolean
  readonly manual: boolean
  readonly status: ToolPartView["status"]
}): boolean {
  if (input.touched) return input.manual
  return false
}

export function toolInputDisplay(part: Pick<ToolPartView, "status" | "input" | "inputText">): string | undefined {
  const hasParsed = part.input !== undefined && Object.keys(part.input).length > 0
  if (part.status !== "streaming" && hasParsed) return JSON.stringify(part.input, null, 2)
  if (part.inputText !== undefined) return part.inputText
  if (part.input !== undefined) return JSON.stringify(part.input, null, 2)
  return undefined
}

export function toolStatusLabel(part: Pick<ToolPartView, "name" | "status" | "rawStatus" | "structured">): string {
  if (part.name.toLowerCase() === "subagent" && part.structured?.status === "running") return "Background"
  if (part.status === "streaming") return "Preparing input"
  if (part.status === "running") return "Running"
  if (part.status === "completed") return shellFailure(part) ?? "Completed"
  if (part.status === "unknown") return part.rawStatus ? escapeDisplayText(part.rawStatus) : "Unknown"
  return "Failed"
}

export function toolNestedInvocations(part: Pick<ToolPartView, "callID" | "name" | "status" | "input" | "structured">): readonly ToolInvocation.Invocation[] {
  if (!Array.isArray(part.structured?.toolCalls) || part.structured.toolCalls.length === 0) return []
  return ToolInvocation.list({
    type: "tool",
    id: part.callID,
    name: "execute",
    state: { status: part.status, input: part.input, structured: part.structured },
  })
}

/**
 * Renders the text the client holds: a collapsed preview by default, the whole
 * available page once expanded. The toggle appears only when the preview is shorter
 * than the available text, so it always changes what is rendered.
 */
function BoundedText(props: { readonly text: string }): JSX.Element {
  const [expanded, setExpanded] = createSignal(false)
  const preview = createMemo(() => previewText(props.text))
  return (
    <>
      <pre class="output" tabindex="0">
        <code><LinkifiedText text={expanded() ? props.text : preview().text} /></code>
      </pre>
      <Show when={preview().hasMore}>
        <button type="button" class="button button--ghost button--small" onClick={(event) => { event.stopPropagation(); setExpanded(!expanded()) }}>
          {expanded() ? "Show less" : "Show more"}
        </button>
      </Show>
    </>
  )
}

/**
 * One shell's captured output. It keeps two separate controls: "Show more" / "Show less"
 * expands only the text the client already holds, while "Load output" / "Load more output"
 * asks the device for one more explicit page. While the shell runs, the section re-polls
 * for the next page on an interval and keeps only the bounded tail. The device's own
 * retained-bytes limit stays a notice, so neither control stands in for output the device
 * never sent, and a failed page offers a retry instead of repeating itself.
 */
function ShellOutputSection(props: {
  readonly shellID: string
  readonly output?: ShellOutputView
  readonly fetch?: ShellOutputFetch
  readonly status?: string
}): JSX.Element {
  const remote = useRemote()
  createEffect(() => {
    const state = props.output?.status ?? props.status
    const live = state === "running"
    const more = props.output !== undefined && props.output.cursor < props.output.size
    if ((!live && !more) || props.fetch?.state === "loading" || props.fetch?.state === "error") return
    if (props.output === undefined) void remote.store.loadShellOutputPage(props.shellID)
    const interval = setInterval(() => void remote.store.loadShellOutputPage(props.shellID), 1_000)
    onCleanup(() => clearInterval(interval))
  })
  const paging = () => shellOutputPaging(props.output, props.fetch)
  const status = () => {
    const current = paging().status
    return current.kind === "idle" || current.kind === "loading" ? undefined : current.label
  }
  return (
    <div class="transcript-shell-output">
      <Show when={props.output !== undefined}>
        <BoundedText text={props.output?.text ?? ""} />
      </Show>
      <Show when={props.fetch?.state === "loading"}><LoadingPlaceholder kind={props.output === undefined ? "output" : "history"} label={props.output === undefined ? "Loading output…" : "Loading more output…"} /></Show>
      <Show when={props.output === undefined ? undefined : shellOutputNotice(props.output)}>
        {(notice) => <p class="shell__pending">{notice()}</p>}
      </Show>
      <Show when={paging().hasMore}>
        <button
          type="button"
          class="button button--ghost button--small"
          disabled={paging().status.kind === "loading"}
          onClick={() => void remote.store.loadShellOutputPage(props.shellID)}
        >
          {paging().label}
        </button>
      </Show>
      <Show when={status()}>{(label) => <p class="shell__pending" role="status">{label()}</p>}</Show>
    </div>
  )
}

function ToolPart(props: { readonly part: () => ToolPartView; readonly messageID: string; readonly longest: () => number | undefined }): JSX.Element {
  const remote = useRemote()
  const evidence = useContext(EvidenceContext)
  const appScope = () => JSON.stringify([remote.state().activeDeviceID, remote.state().generation, remote.state().activeSessionID])
  const [touched, setTouched] = createSignal(false)
  const [manual, setManual] = createSignal(false)
  const bodyID = createUniqueId()
  const output = createMemo(() => {
    let remaining = 4_000
    const content = props.part().content.flatMap((block): readonly ToolContentBlock[] => {
      if (block.kind !== "text") return [block]
      if (remaining === 0) return []
      const visible = block.text.slice(0, remaining)
      remaining -= visible.length
      return [{ ...block, text: visible }]
    })
    return {
      content,
      clientTruncated: props.part().content.reduce((length, block) => length + (block.kind === "text" ? block.text.length : 0), 0) > 4_000,
      sourceTruncated: props.part().structured?.truncated === true ||
        props.part().content.some((block) => block.kind === "text" && block.sourceTruncated === true),
    }
  })
  const expanded = () => toolPartExpanded({ touched: touched(), manual: manual(), status: props.part().status })
  const shellID = () => toolShellID(props.part())
  const markdownOutput = () => props.part().name === "subagent" || props.part().name === "question"
  const tone = () => toolTone(props.part())
  const graded = () => props.part().name === "decision" ? readGradedAnswers(props.part().structured) : []
  const invocations = createMemo(() => toolNestedInvocations(props.part()))
  const sourceBadge = () => toolSourceLabel(props.part().name, props.part().structured, props.part().providerExecuted)
  const inputDisplay = () => toolInputDisplay(props.part())
  const statusLabel = () => toolStatusLabel(props.part())
  const summary = () => {
    const part = props.part()
    if (!/^(shell|bash)$/i.test(part.name)) return toolSummary(part)
    const command = part.input?.command ?? part.input?.commandPreview
    return commandPreview(typeof command === "string" ? command : undefined) ?? "Run command"
  }
  const native = createMemo(() => {
    const part = props.part()
    if (!expanded() || part.status !== "completed" || !["read", "edit", "patch", "apply_patch", "todowrite"].includes(part.name)) return undefined
    const component = toolComponent(part.name, part.input, part.structured, part.content.flatMap(block => block.kind === "text" ? [block.text] : []).join("\n"))
    return component.kind !== "tool" && (component.rows.length || component.text) ? component : undefined
  })
  const duration = () => props.part().completed === undefined ? undefined : formatPartDuration(props.part().completed! - (props.part().ran ?? props.part().started ?? props.part().completed!))
  const share = () => {
    const elapsed = toolElapsed(props.part())
    const longest = props.longest()
    return elapsed === undefined || longest === undefined || longest <= 0 ? undefined : Math.max(elapsed / longest, 0.02)
  }
  return (
    <article class={`transcript-tool transcript-tool--${tone()}`} data-call-id={props.part().callID}>
      <header class="transcript-tool__header">
        <button
          type="button"
          class="transcript-tool__toggle"
          aria-expanded={expanded()}
          aria-controls={bodyID}
          onClick={(event) => {
            event.stopPropagation()
            setManual(!expanded())
            setTouched(true)
          }}
        >
          <span class="transcript-tool__tag" aria-hidden="true">{tone() === "running" ? <DotTrail /> : <Icon name={tone() === "success" ? "check" : "alert"} size={16} />}</span>
          <span class="transcript-tool__name">{summary()}</span>
          <Show when={sourceBadge()}>{(badge) => <span class="transcript-tool__source">{badge()}</span>}</Show>
          <span class="transcript-tool__status">{statusLabel()}{duration() ? ` · ${duration()}` : ""}</span>
          <Icon name={expanded() ? "chevron-down" : "chevron-right"} size={16} />
        </button>
        <Show when={evidence && !isProcessPart(props.part()) && props.part().name !== "subagent"}>
          <button type="button" class="button button--ghost button--icon" data-copy-skip="" aria-label={`Inspect ${summary()}`} data-tooltip="Inspect evidence" onClick={() => evidence?.open(`tool:${props.part().callID}`, props.messageID)}><Icon name="target" size={16} /></button>
        </Show>
      </header>
      <Show when={share()}>{(value) => <span class="transcript-tool__duration" style={{ "--tool-share": value().toFixed(3) }} aria-hidden="true" />}</Show>
      <Collapsible open={expanded()} id={bodyID} class="transcript-tool__body">
        <div class="transcript-tool__content">
        <Show when={native()}>{item => <NativeCard item={item()} />}</Show>
        <Show when={expanded() && props.part().status === "completed" && remote.state().activeDeviceID !== undefined && remote.state().activeSessionID !== undefined}>
          <McpAppResult scope={appScope()} text={output().content.flatMap((block) => block.kind === "text" ? [block.text] : []).join("\n")}
            load={() => remote.store.loadMcpApp(remote.state().activeSessionID!, props.messageID, props.part().callID)}
            handlers={{
              callTool: (tool, args) => remote.store.callMcpAppTool(remote.state().activeSessionID!, props.messageID, props.part().callID, tool, args),
              readResource: (uri) => remote.store.readMcpAppResource(remote.state().activeSessionID!, props.messageID, props.part().callID, uri),
              sendMessage: async (text) => { await remote.store.sendPrompt({ text, delivery: "queue" }) },
            }}
            onOpen={(app) => window.dispatchEvent(new CustomEvent("ycoding:companion-app", { detail: app }))} />
        </Show>
        <Show when={inputDisplay() !== undefined}>
          <BoundedText text={inputDisplay()!} />
        </Show>
        <Show when={invocations().length > 0}>
          <ul class="transcript-tool__invocations" aria-label="Nested tool calls">
            <For each={invocations()}>{(invocation) => {
              const inputSummary = invocation.input === undefined ? undefined : typeof invocation.input === "string" ? invocation.input : JSON.stringify(invocation.input)
              return (
                <li class="transcript-tool__invocation" data-status={invocation.status}>
                  <span class="transcript-tool__invocation-name">{toolDisplayName(invocation.name, invocation.structured)}</span>
                  <Show when={invocation.status}><span class="transcript-tool__invocation-status">{invocation.status}</span></Show>
                  <Show when={inputSummary}><code class="transcript-tool__invocation-input">{inputSummary!.length > 120 ? `${inputSummary!.slice(0, 117)}…` : inputSummary}</code></Show>
                </li>
              )
            }}</For>
          </ul>
        </Show>
        <For each={graded()}>{(answer) => <section aria-label={`Graded choice ${answer.name}`}><h4 class="decision-grades__title">{answer.name}</h4><DecisionGrades grades={answer.grades} /></section>}</For>
        <For each={output().content.map(toolContentKey)}>
          {(key) => {
            const block = () => output().content[Number(key.slice(key.lastIndexOf(":") + 1))]!
            const text = () => { const current = block(); return current.kind === "text" ? current.text : "" }
            const image = () => { const current = block(); return current.kind === "image" ? current : undefined }
            const other = () => { const current = block(); return current.kind === "other" ? current : undefined }
            return key.startsWith("text:") ? (
              <Show when={markdownOutput()} fallback={<pre class="output" tabindex="0"><code><LinkifiedText text={text()} /></code></pre>}><Markdown text={text()} /></Show>
            ) : key.startsWith("image:") ? (
              <ImagePreview src={image()?.uri ?? ""} name={image()?.name ?? "Image"} />
            ) : (
              <p class="transcript-tool__note">
                {other()?.type} content: {other()?.summary}
              </p>
            )
          }}
        </For>
        <Show when={output().clientTruncated}>
          <p class="transcript-tool__note">Showing the first 4,000 characters of available tool output in this browser.</p>
        </Show>
        <Show when={output().sourceTruncated}>
          <p class="transcript-tool__note">Tool output was truncated on the device.</p>
        </Show>
        <Show when={shellID()}>
          {(id) => <ShellOutputSection shellID={id()} output={props.part().shellOutput} fetch={props.part().shellOutputFetch} status={typeof props.part().structured?.status === "string" ? props.part().structured!.status as string : undefined} />}
        </Show>
        </div>
      </Collapsible>
      <Show when={props.part().error}><p class="transcript-tool__error" role="status"><span aria-hidden="true">↳ </span><LinkifiedText text={props.part().error!} /></p></Show>
    </article>
  )
}

/**
 * One assistant message's parts. The keys come from the parts the projection currently
 * holds, so a part that is replaced keeps its row — and with it an open tool body, an
 * open reasoning block, and the focus of the control that was used to open it.
 */
function AssistantParts(props: { readonly parts: () => readonly AssistantPart[]; readonly messageID: string; readonly streaming: () => boolean }): JSX.Element {
  const groups = createMemo(() => props.parts().reduce<{ readonly key: string; readonly parts: readonly AssistantPart[] }[]>((result, part) => {
    if (!transcriptPartVisible(part)) return result
    const previous = result.at(-1)
    if (part.kind === "reasoning" && previous?.parts[0]?.kind === "reasoning") {
      result[result.length - 1] = { ...previous, parts: [...previous.parts, part] }
      return result
    }
    result.push({ key: partKey(part), parts: [part] })
    return result
  }, []))
  const keys = createMemo(() => groups().map((group) => group.key))
  const group = (key: string) => groups().find((entry) => entry.key === key)!
  const longest = createMemo(() => {
    const times = props.parts().flatMap((part) => {
      const elapsed = part.kind === "tool" ? toolElapsed(part) : undefined
      return elapsed === undefined ? [] : [elapsed]
    })
    return times.length === 0 ? undefined : Math.max(...times)
  })
  return (
    <div class="transcript-message__parts">
      <For each={keys()}>
        {(key) => <PartView parts={() => group(key).parts} messageID={props.messageID} longest={longest} streaming={() => props.streaming() && keys().at(-1) === key} />}
      </For>
    </div>
  )
}

function PartView(props: { readonly parts: () => readonly AssistantPart[]; readonly messageID: string; readonly longest: () => number | undefined; readonly streaming: () => boolean }): JSX.Element {
  const part = () => props.parts()[0]!
  const reasoning = () => props.parts().map((item) => partText(item)).join("\n\n")
  const answer = () => { const value = part(); return value.kind === "text" ? value : undefined }
  const kind = () => part().kind
  const questions = createMemo(() => {
    const tool = toolOf(part())
    return tool ? questionHistory(tool) : []
  })
  return (
    <>
      <Show when={answer()}>{text =>
        <div class="transcript-message__text" data-streaming={props.streaming() ? "" : undefined}><Markdown text={text().text} assistant={{ messageID: props.messageID, ordinal: text().ordinal }} streaming={props.streaming()} /></div>
      }</Show>
      <Show when={kind() === "reasoning"}>
        <ReasoningPart text={reasoning} parts={props.parts} />
      </Show>
      <Show when={kind() === "tool"}>
        <For each={questions().map((_, index) => index)}>{(index) => {
          const question = () => questions()[index]!
          const multiple = () => {
            const input = toolOf(part())?.input?.questions
            const item: unknown = Array.isArray(input) ? input[index] : undefined
            return typeof item === "object" && item !== null && "multiple" in item && item.multiple === true
          }
          const answered = () => {
            const answers = toolOf(part())?.structured?.answers
            return question().answer !== undefined && Array.isArray(answers) && Array.isArray(answers[index]) && answers[index].length > 0
          }
          return <section class="request request--form" aria-label="Recorded question">
            <header class="request__header"><Icon name="chat" size={16} /><span>{question().title}</span></header>
            <div class="request__body"><Markdown text={question().text} /></div>
            <p class="request__body"><strong>{question().answer === undefined ? questionAnswerState(toolOf(part())!) : "Answer"}</strong></p>
            <Show when={question().answer}>{(answer) => <div class="request__body"><Markdown text={answer()} /></div>}</Show>
            <Show when={!answered()}><FormAssessment value={toolOf(part())?.structured?.assessment} fieldKey={`q${index}`} grades multiple={multiple()} /></Show>
          </section>
        }}</For>
        <ToolPart part={() => toolOf(part())!} messageID={props.messageID} longest={props.longest} />
      </Show>
    </>
  )
}

function ReasoningPart(props: { readonly text: () => string; readonly parts: () => readonly AssistantPart[] }): JSX.Element {
  const [open, setOpen] = createSignal(false)
  const bodyID = createUniqueId()
  const summary = () => {
    const items = props.parts().filter((item) => item.kind === "reasoning")
    return reasoningSummary({ started: items[0]?.started, completed: items.findLast((item) => item.text.trim())?.completed, open: open() })
  }
  return (
    <div class="transcript-reasoning" data-open={open() ? "" : undefined}>
      <button type="button" class="transcript-reasoning__toggle" aria-expanded={open()} aria-controls={bodyID} onClick={() => setOpen(!open())}><span class="transcript-reasoning__tag">{summary().done ? <Icon name="sparkles" size={16} /> : <DotTrail />}</span><span>{summary().label}</span><span class="transcript-reasoning__hint">{summary().hint}</span></button>
      <Collapsible open={open()} id={bodyID} class="transcript-reasoning__body"><div class="transcript-reasoning__content"><Markdown text={props.text()} /></div></Collapsible>
    </div>
  )
}

function TurnHead(props: { readonly children: JSX.Element }): JSX.Element {
  return <SharedTurnHead>{props.children}</SharedTurnHead>
}

function MessageActionOverlay(props: {
  readonly anchor: { readonly x: number; readonly y: number }
  readonly copyText?: string
  readonly canUndoEdit: boolean
  readonly onCopy: () => Promise<boolean>
  readonly onUndo: () => Promise<string | undefined>
  readonly onEdit: () => Promise<string | undefined>
  readonly onClose: () => void
}): JSX.Element {
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal<string>()
  const [position, setPosition] = createSignal(clampOverlayPosition({
    x: props.anchor.x,
    y: props.anchor.y,
    width: props.canUndoEdit ? 232 : 112,
    height: 44,
    viewportWidth: typeof window === "undefined" ? 1280 : window.innerWidth,
    viewportHeight: typeof window === "undefined" ? 800 : window.innerHeight,
  }))
  let surface: HTMLDivElement | undefined

  createEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return
      event.preventDefault()
      event.stopPropagation()
      props.onClose()
    }
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target instanceof Node ? event.target : null
      if (surface && target && surface.contains(target)) return
      props.onClose()
    }
    window.addEventListener("keydown", onKeyDown, { capture: true })
    window.addEventListener("pointerdown", onPointerDown, { capture: true })
    onCleanup(() => {
      window.removeEventListener("keydown", onKeyDown, { capture: true })
      window.removeEventListener("pointerdown", onPointerDown, { capture: true })
    })
  })

  const measure = (element: HTMLDivElement) => {
    surface = element
    queueMicrotask(() => {
      const rect = element.getBoundingClientRect()
      if (rect.width === 0 || rect.height === 0) return
      setPosition(clampOverlayPosition({
        x: props.anchor.x,
        y: props.anchor.y,
        width: rect.width,
        height: rect.height,
        viewportWidth: window.innerWidth,
        viewportHeight: window.innerHeight,
      }))
    })
  }

  const runCopy = async () => {
    if (busy()) return
    setBusy(true)
    setError(undefined)
    const ok = await props.onCopy()
    setBusy(false)
    if (ok) props.onClose()
    else setError("Copy failed — clipboard unavailable.")
  }

  const runUndo = async () => {
    if (busy()) return
    setBusy(true)
    setError(undefined)
    const message = await props.onUndo()
    setBusy(false)
    if (message === undefined) props.onClose()
    else setError(message)
  }

  const runEdit = async () => {
    if (busy()) return
    setBusy(true)
    setError(undefined)
    const message = await props.onEdit()
    setBusy(false)
    if (message === undefined) props.onClose()
    else setError(message)
  }

  return (
    <Portal>
      <div
        ref={measure}
        class="message-action-overlay"
        role="menu"
        aria-label="Message actions"
        style={{ "inset-inline-start": `${position().left}px`, "inset-block-start": `${position().top}px` }}
        onClick={(event) => event.stopPropagation()}
      >
        <div class="message-action-overlay__actions">
          <Show when={props.copyText !== undefined}>
            <button type="button" role="menuitem" class="message-action-overlay__button" disabled={busy()} onClick={() => void runCopy()}>
              <Icon name="copy" size={14} /><span>Copy</span>
            </button>
          </Show>
          <Show when={props.canUndoEdit}>
            <button type="button" role="menuitem" class="message-action-overlay__button" disabled={busy()} onClick={() => void runEdit()}>
              <Icon name="edit" size={14} /><span>Edit</span>
            </button>
            <button type="button" role="menuitem" class="message-action-overlay__button message-action-overlay__button--danger" disabled={busy()} onClick={() => void runUndo()}>
              <Icon name="undo" size={14} /><span>Undo</span>
            </button>
          </Show>
        </div>
        <Show when={error()}>{(text) => <p class="message-action-overlay__error" role="alert">{text()}</p>}</Show>
      </div>
    </Portal>
  )
}

export function MessageRow(props: { readonly preview?: (target: PreviewTarget) => void; readonly message: () => RemoteMessageView; readonly continued?: boolean; readonly head?: boolean }): JSX.Element {
  const kind = () => props.message().kind
  const remote = useRemote()
  const nativeCopy = useContext(MarkdownClipboard)
  const selectedView = () => remote.state().view
  const sessionDirectory = () => remote.state().selectedSessionInfo?.directory
    ?? remote.state().sessions.find((session) => session.id === remote.state().activeSessionID)?.directory
  const [overlayAnchor, setOverlayAnchor] = createSignal<{ readonly x: number; readonly y: number }>()
  const [linkNotice, setLinkNotice] = createSignal<string>()
  const [localFileRequest, setLocalFileRequest] = createSignal<ResolvedFileReference>()
  const [htmlOpenRequest, setHtmlOpenRequest] = createSignal<ResolvedFileReference>()
  const [htmlOpening, setHtmlOpening] = createSignal(false)
  const [filePreview, setFilePreview] = createSignal<{ readonly name: string; readonly filename: string; readonly url?: string; readonly text?: string; readonly binary?: boolean; readonly html?: boolean }>()
  let fileController: AbortController | undefined
  let filePicker: HTMLInputElement | undefined
  let previewURL: string | undefined
  let htmlSequence = 0
  let linkNoticeTimer: ReturnType<typeof setTimeout> | undefined
  let pointerOrigin: { readonly x: number; readonly y: number } | undefined
  const clearFilePreview = () => {
    htmlSequence++
    fileController?.abort()
    if (previewURL) URL.revokeObjectURL(previewURL)
    previewURL = undefined
    setLocalFileRequest(undefined)
    setHtmlOpenRequest(undefined)
    setHtmlOpening(false)
    setFilePreview(undefined)
  }
  onCleanup(() => { clearTimeout(linkNoticeTimer); clearFilePreview() })
  const fileScope = createMemo(() => `${remote.state().activeDeviceID ?? ""}:${remote.state().activeSessionID ?? ""}`)
  createEffect(() => { fileScope(); clearFilePreview() })

  const showLinkNotice = (text: string) => {
    setLinkNotice(text)
    clearTimeout(linkNoticeTimer)
    linkNoticeTimer = setTimeout(() => setLinkNotice(undefined), 2800)
  }

  const writeClipboard = async (text: string): Promise<boolean> => {
    if (nativeCopy) return nativeCopy(text).then(() => true, () => false)
    return copyToClipboard(text)
  }

  const presentFile = (data: Uint8Array, name: string, filename: string) => {
    const mime = previewImageMime(data)
    const html = /\.html?$/i.test(filename)
    if (mime) {
      previewURL = URL.createObjectURL(new Blob([Uint8Array.from(data)], { type: mime }))
      setFilePreview({ name, filename, url: previewURL })
    } else if (!html && !data.includes(0)) {
      setFilePreview({ name, filename, text: new TextDecoder().decode(data) })
    } else {
      previewURL = URL.createObjectURL(new Blob([Uint8Array.from(data)], { type: "application/octet-stream" }))
      setFilePreview({ name, filename, url: previewURL, binary: true, html })
    }
    setLocalFileRequest(undefined)
    setLinkNotice(undefined)
  }

  const handleOpenFile = (reference: ResolvedFileReference) => {
    const changed = selectedView()?.capturedChanges?.some((file) =>
      matchesCapturedFile(reference, file.path, sessionDirectory())) ?? false
    const directory = sessionDirectory()?.replace(/\/+$/, "")
    const state = remote.state()
    if (props.preview && isManagedArtifactLink(reference, directory) && state.activeDeviceID && state.activeSessionID) {
      clearFilePreview()
      setLinkNotice(undefined)
      props.preview({ reference, deviceID: state.activeDeviceID, sessionID: state.activeSessionID,
        generation: state.generation, opener: document.activeElement, changed })
      return
    }
    if (/\.html?$/i.test(reference.path)) {
      clearFilePreview()
      setLinkNotice(undefined)
      setHtmlOpenRequest(reference)
      return
    }
    if (changed) {
      window.dispatchEvent(new CustomEvent("ycoding:open-companion", { detail: "changes" }))
      showLinkNotice(`Opened ${reference.display} in Changes`)
      return
    }
    const { activeDeviceID, activeSessionID } = remote.state()
    if (!activeDeviceID || !activeSessionID) {
      showLinkNotice(`Cannot open ${reference.display}: Session unavailable`)
      return
    }
    clearFilePreview()
    const controller = new AbortController()
    fileController = controller
    showLinkNotice(`Loading ${reference.display}`)
    void remote.store.loadSessionFile({ deviceID: activeDeviceID, sessionID: activeSessionID, path: reference.resolvedPath }, controller.signal).then((data) => {
      if (controller.signal.aborted) return
      presentFile(data, reference.display, reference.path.split(/[\\/]/).at(-1) ?? "file")
    }, (error: unknown) => {
      if (!controller.signal.aborted) {
        showLinkNotice(`Cannot open ${reference.display}: ${error instanceof Error ? error.message : "file unavailable"}`)
        setLocalFileRequest(reference)
      }
    })
  }

  const openHtmlOnSessionMachine = () => {
    const reference = htmlOpenRequest()
    const { activeDeviceID, activeSessionID } = remote.state()
    if (!reference || !activeDeviceID || !activeSessionID || htmlOpening()) return
    const sequence = ++htmlSequence
    setHtmlOpening(true)
    void remote.store.openSessionHtml({ deviceID: activeDeviceID, sessionID: activeSessionID, path: reference.resolvedPath }).then(() => {
      if (htmlSequence !== sequence) return
      setHtmlOpening(false)
      setHtmlOpenRequest(undefined)
      showLinkNotice("The Session machine started its file opener; the application may open on that machine")
    }, (error: unknown) => {
      if (htmlSequence !== sequence) return
      setHtmlOpening(false)
      showLinkNotice(`Could not open HTML on the Session machine: ${error instanceof Error ? error.message : "unknown error"}`)
    })
  }

  const selectLocalFile = (event: Event) => {
    const input = event.currentTarget
    if (!(input instanceof HTMLInputElement)) return
    const file = input.files?.[0]
    input.value = ""
    const reference = localFileRequest()
    if (!file || !reference) return
    if (file.size > 4 * 1024 * 1024) {
      showLinkNotice("The selected file exceeds 4 MiB")
      return
    }
    const controller = fileController
    void file.arrayBuffer().then((buffer) => {
      if (controller?.signal.aborted || localFileRequest() !== reference) return
      presentFile(new Uint8Array(buffer), `Selected on this device: ${file.name}`, file.name)
    }, () => showLinkNotice("Could not read the selected file"))
  }

  const fileChanges = () => selectedView()?.capturedChanges?.filter((group) => group.placementMessageID === props.message().id) ?? []
  const showFileChanges = () => remote.state().activeSessionID === selectedView()?.id && fileChanges().length > 0 &&
    capturedChangesVisible(selectedView()?.status, selectedView()?.messages ?? [], props.message().id)
  const catalog = () => remote.state().catalogs[catalogKey({ sessionID: remote.state().activeSessionID ?? "" })]
  const agent = () => {
    const id = assistantOf(props.message())?.agent
    if (!id) return "YCoding"
    return catalog()?.agents.find((option) => option.id === id)?.name ?? id.replace(/\b\w/g, (letter) => letter.toUpperCase())
  }
  const observation = () => {
    const message = props.message()
    return message.kind === "synthetic" || message.kind === "system" ? noticeSummary(message.source, message.text) : undefined
  }
  const syntheticNotice = () => classifySyntheticNotice(props.message())
  const peer = () => { const message = props.message(); return message.kind === "synthetic" ? remoteDotsPeerLabel(message.metadata) : undefined }
  const steer = createMemo(() => dotSteerDisplay(props.message()))
  const hiddenEmptySteer = () => isDotSteerSynthetic(props.message()) && steer() === undefined
  const guardrail = () => { const message = props.message(); return message.kind === "system" ? message.guardrail : undefined }
  const display = createMemo(() => { const message = props.message(); return message.kind === "user" ? userMessageDisplay(message) : userMessageDisplay({ text: "" }) })
  const sendMutation = () => remote.state().mutations.find((mutation) => (mutation.kind === "prompt" || mutation.kind === "command") && mutation.id === props.message().id && mutation.sessionID === remote.state().activeSessionID)
  const unadmittedIDs = createMemo(() => new Set(remote.state().mutations.filter((mutation) => mutation.kind === "prompt" || mutation.kind === "command").map((mutation) => mutation.id)))
  const canUndoEdit = () => canUndoOrEditMessage(props.message(), unadmittedIDs())
  const receipt = createMemo(() => {
    const message = props.message()
    if (message.kind !== "user" && steer() === undefined) return undefined
    if (message.kind === "user" && message.state === "consumed") return promptReceipt(message.state, message.delivery)
    const processing = latestPromptProcessing(selectedView()?.status, selectedView()?.messages ?? [], message.id)
    if (steer() !== undefined && message.kind === "synthetic") return dotSteerReceipt(message.pending, message.delivery, processing)
    return promptReceipt(userState(message), userDelivery(message), sendMutation(), processing)
  }, undefined, { equals: (prior, next) => prior?.state === next?.state && prior?.label === next?.label && prior?.detail === next?.detail })
  const promptTime = createMemo(() => {
    if (!receipt()) return undefined
    const message = props.message()
    return "created" in message && typeof message.created === "number" ? new Date(message.created).toLocaleTimeString(undefined, { timeStyle: "short" }) : undefined
  })
  const receiptTitle = () => {
    const time = promptTime()
    return time === undefined ? receipt()?.detail : `${receipt()?.detail} · ${time}`
  }
  const copyText = () => messageCopyText(props.message())
  const settledReply = () => {
    const message = assistantOf(props.message())
    return message !== undefined && message.completed !== undefined && message.retry === undefined && (copyText() !== undefined || message.error !== undefined) ? message : undefined
  }
  const regenerateState = (id: string) => {
    const view = remote.state().view
    if (view === undefined || view.messages.findLast((message) => message.kind === "assistant")?.id !== id) return "hidden"
    return view.status === "running" ? "busy" : "ready"
  }
  const turnDetail = () => {
    const message = assistantOf(props.message())
    if (!message) return ""
    return [message.model ? modelDisplayLabel(message.model, catalog()) : undefined, message.model?.variant, message.completed === undefined ? undefined : formatPartDuration(message.completed - (message.created ?? message.completed))].filter(Boolean).join(" · ")
  }
  const imageKeys = () => display().images.map(attachmentKey)
  const fileKeys = () => display().files.map(attachmentKey)
  const oversized = () => { const message = props.message(); return message.kind === "oversized" ? message : undefined }
  const fallbackText = () => {
    const message = props.message()
    return message.kind === "synthetic" && message.description ? message.description : systemText(message)
  }
  const dotsDelivery = () => { const message = props.message(); return message.kind === "user" ? message.dotsDelivery : undefined }
  const dotOrigin = () => steer() !== undefined || dotsDelivery() !== undefined
  const ownMessage = () => { const message = props.message(); return message.kind === "user" && message.owned === true }
  const steerDeliveryState = () => {
    const message = props.message()
    return steer() !== undefined && message.kind === "synthetic" && message.pending ? (message.delivery ?? "steer") : undefined
  }
  const supportsOverlay = () => {
    const message = props.message()
    return (message.kind === "user" || message.kind === "assistant" || message.kind === "synthetic" || message.kind === "system" || message.kind === "shell")
      && (copyText() !== undefined || canUndoEdit())
  }
  const onPointerDown = (event: PointerEvent) => {
    if (event.button !== 0) return
    pointerOrigin = { x: event.clientX, y: event.clientY }
  }
  const onMessageClick = (event: MouseEvent) => {
    if (!supportsOverlay()) return
    const origin = pointerOrigin
    pointerOrigin = undefined
    const target = event.target instanceof HTMLElement ? event.target : undefined
    const interactiveTarget = target?.closest("a, button, summary, input, textarea, select, pre, table, img, dialog, .transcript-image, .transcript-tool, [role='button'], [role='link'], [contenteditable='true']") !== null
    const selection = typeof window === "undefined" ? null : window.getSelection()
    const selectionCollapsed = !selection || selection.isCollapsed
    const distancePx = origin ? Math.hypot(event.clientX - origin.x, event.clientY - origin.y) : 0
    if (!shouldOpenMessageOverlay({ distancePx, selectionCollapsed, interactiveTarget })) return
    setOverlayAnchor({ x: event.clientX, y: event.clientY })
  }
  return (
    <Show when={kind() !== "notice"} fallback={<p class="notice">{noticeText(props.message())}</p>}>
      <Show when={!hiddenEmptySteer()}>
      <MarkdownLinkContext.Provider value={{ baseDirectory: sessionDirectory, onOpenFile: handleOpenFile }}>
      <SharedMessageTurn kind={kind()} bubble={steer() !== undefined} origin={dotOrigin() ? "chatgpt" : undefined} steer={steer() !== undefined || dotsDelivery() === "steer"} reactions={<Show when={settledReply()}>{(reply) => <ReplyReactions rating={reply().rating} regenerate={regenerateState(reply().id)} onRate={(rating) => remote.store.rateReply(reply().id, rating)} onRegenerate={() => remote.store.regenerateReply(reply().id)} />}</Show>} copyText={copyText()} onPointerDown={onPointerDown} onClick={onMessageClick} actions={<Show when={ownMessage()}><MessageDelete eligible={userState(props.message()) === "promoted"} onDelete={() => remote.store.deleteMessage(props.message().id)} /></Show>} articleLabel={steer() !== undefined ? "Dot steer prompt" : undefined} deliveryState={steerDeliveryState()} markdownText={steer()?.text ?? (display().text || undefined)} bubbleAttachments={display().references || display().images.length > 0 || display().files.length > 0 ? <>
            <SentContext references={display().references} />
            <Show when={display().images.length > 0}><span class="transcript-message__images" aria-label={`${display().images.length} attached image${display().images.length === 1 ? "" : "s"}`} role="group">
              <For each={imageKeys()}>{(key) => {
                const image = () => display().images[Number(key.slice(0, key.indexOf(":")))]!
                return <UserImage name={image().name} mime={image().mime} digest={image().digest} deviceID={remote.state().activeDeviceID ?? ""} sessionID={remote.state().activeSessionID ?? ""} />
              }}</For>
            </span></Show>
            <For each={fileKeys()}>{(key) => {
              const file = () => display().files[Number(key.slice(0, key.indexOf(":")))]!
              return <AttachmentDownload file={file()} />
            }}</For>
          </> : undefined} receiptLabel={receipt()?.label} receiptTitle={receiptTitle()} receipt={receipt() === undefined ? undefined : <SharedDeliveryStatus state={receipt()!.state} label={receipt()!.label} />} head={<Show when={props.head !== false}><TurnHead><span class="transcript-message__speaker">YCoding</span><Show when={agent() !== "YCoding"}><span class="transcript-message__role">/ {agent()}</span></Show><span class="transcript-message__footer">{turnDetail()}</span></TurnHead></Show>} agent={assistantOf(props.message())?.parts.some((part) => part.kind === "text" && part.text.trim() !== "") ? agent() : undefined} body={<AssistantParts messageID={props.message().id} parts={() => assistantOf(props.message())?.parts ?? []} streaming={() => remote.state().view?.status === "running" && assistantOf(props.message())?.completed === undefined} />} error={<Show when={!props.continued && assistantOf(props.message())?.error}><p class="transcript-message__error" role="status">{assistantOf(props.message())?.error}</p></Show>} fileChanges={<Show when={!props.continued && showFileChanges()}><FileChangeCard files={fileChanges} /></Show>} shellHeader={<><Icon name="terminal" size={16} /><code>{shellOf(props.message())?.command ?? ""}</code><span class="shell__status">{shellStatus(props.message())}</span></>} shellOutput={<ShellOutputSection shellID={shellOf(props.message())?.shellID ?? ""} output={shellOf(props.message())?.output} fetch={shellOf(props.message())?.outputFetch} status={shellStatus(props.message())} />} content={<>
        <Show when={(kind() === "system" || kind() === "synthetic") && !peer()}>
          <Show when={guardrail()} fallback={
          <Show when={parentAnswer(props.message())} fallback={<Show when={syntheticNotice()} fallback={<Show when={observation()} fallback={<div class="transcript-message__system"><Markdown text={fallbackText()} /></div>}>{(summary) => <details class="transcript-message__observation"><summary>{summary()}</summary><pre tabindex="0">{systemText(props.message())}</pre></details>}</Show>}>
            {(notice) => <SyntheticNotice notice={notice()} />}
          </Show>}>{(answer) => <section class="request request--form" aria-label="Recorded parent answer"><header class="request__header"><Icon name="chat" size={16} /><span>Parent answer</span></header><div class="request__body"><Markdown text={answer()} /></div></section>}</Show>
          }>{(provenance) => <details class="transcript-notice transcript-notice--waiting"><summary><Icon name="chevron-right" size={16} />{fallbackText()}</summary><DecisionProvenance provenance={provenance()} /></details>}</Show>
        </Show>

      </>} unavailable={oversized()?.state === "error" ? "Content too large or unavailable" : oversized()?.state === "pending" ? "Waiting for content" : "Loading content"} onRetry={oversized()?.state === "error" ? () => void remote.store.loadOversizedMessage(props.message().id) : undefined} peerLabel={peer()} peerText={systemText(props.message())} compaction={<CompactionDivider message={props.message} />} recall={<Show when={recallOf(props.message())}>{(entry) => <RecallEntryView entry={entry()} />}</Show>} lifecycle={<Show when={lifecycleOf(props.message())}>{(entry) => <LifecycleEntryView entry={entry()} />}</Show>} />
      <Show when={linkNotice()}>{(text) => <p class="transcript-link-toast" role="status" aria-live="polite">{text()}</p>}</Show>
      <Show when={htmlOpenRequest()}>{(reference) => <div class="transcript-file-preview" role="status"><span>Open {reference().display} with the default application on the Session machine. It may be a different machine. Interactive content can access the network and local resources under that application's permissions.</span><button type="button" class="button button--ghost" disabled={htmlOpening()} onClick={openHtmlOnSessionMachine}>Open on Session machine</button><button type="button" class="button button--ghost" disabled={htmlOpening()} onClick={clearFilePreview}>Cancel</button></div>}</Show>
      <Show when={localFileRequest()}><div class="transcript-file-preview" role="status"><span>The Session file could not be read. You can choose a file on this browser device; it may be a different machine.</span><button type="button" class="button button--ghost" onClick={() => filePicker?.click()}>Choose file on this device</button><input ref={filePicker} type="file" class="visually-hidden" tabindex="-1" onChange={selectLocalFile} /></div></Show>
      <Show when={filePreview()}>{(preview) => <section class="transcript-file-preview" aria-label={`File ${preview().name}`}>
        <header><span>{preview().name}</span><button type="button" class="button button--ghost" onClick={clearFilePreview}>Close</button></header>
        <Show when={preview().text !== undefined}><pre tabindex="0">{preview().text}</pre></Show>
        <Show when={preview().url && !preview().binary}><img src={preview().url} alt={preview().name} /></Show>
        <Show when={preview().html}><p>Interactive HTML is not rendered here. Download it to open it with a trusted viewer; its companion files are not included.</p></Show>
        <Show when={preview().binary}><a href={preview().url} download={preview().filename}>Download file</a></Show>
      </section>}</Show>
      <Show when={overlayAnchor()}>{(anchor) => (
        <MessageActionOverlay
          anchor={anchor()}
          copyText={copyText()}
          canUndoEdit={canUndoEdit()}
          onCopy={async () => {
            const text = copyText()
            return text === undefined ? false : writeClipboard(text)
          }}
          onUndo={() => remote.store.settlePendingInput("remove", props.message().id)}
          onEdit={async () => {
            const message = props.message()
            const sessionID = remote.state().activeSessionID
            const result = await remote.store.settlePendingInput("remove", message.id)
            if (result === undefined && message.kind === "user" && sessionID !== undefined) {
              remote.store.setDraft(sessionID, draftWithEditedMessage(remote.state().drafts[sessionID] ?? "", message.text))
              window.dispatchEvent(new Event("ycoding:composer-expand"))
            }
            return result
          }}
          onClose={() => setOverlayAnchor(undefined)}
        />
      )}</Show>
      </MarkdownLinkContext.Provider>
      </Show>
    </Show>
  )
}

/**
 * One pending request. The reply draft and the selected answers live in this component,
 * so the card survives a projection update that replaces its request object.
 */
function ResourceList(props: { readonly items: readonly string[] }): JSX.Element {
  const [open, setOpen] = createSignal(false)
  const [overflow, setOverflow] = createSignal(false)
  let list: HTMLDivElement | undefined
  onMount(() => {
    if (!list) return
    const observer = new ResizeObserver(() => { if (list && !open()) setOverflow(list.scrollHeight > list.clientHeight + 1) })
    observer.observe(list)
    onCleanup(() => observer.disconnect())
  })
  return <dd>
    <div ref={list} class="request__clamp" data-open={open() ? "" : undefined}><For each={props.items}>{(resource) => <code>{resource}</code>}</For></div>
    <Show when={overflow() || open()}><button type="button" class="request__more" aria-expanded={open()} onClick={() => setOpen(!open())}>{open() ? "Show less" : "Show more"}</button></Show>
  </dd>
}

export function RequestCard(props: {
  readonly request: () => PendingRequestView
  readonly activeSessionID?: string
  readonly position?: { readonly index: number; readonly total: number }
}): JSX.Element {
  const remote = useRemote()
  const canReply = () => {
    const request = props.request()
    if (request.kind !== "guardrail") return true
    return props.activeSessionID !== undefined && remote.state().activeSessionID === props.activeSessionID && remote.state().view?.id === props.activeSessionID && remote.state().view?.requests.some((item) => item.kind === "guardrail" && item.id === request.id) === true
  }
  const reply = () => remote.state().mutations.findLast((entry) => (entry.kind === "guardrail" || entry.kind === "permission") && entry.kind === props.request().kind && entry.input.requestID === props.request().id)
  const disabled = () => !canReply() || reply()?.state === "sending"
  const review = () => { const request = props.request(); return request.kind === "guardrail" ? request : undefined }
  const permission = () => { const request = props.request(); return request.kind === "permission" ? request : undefined }
  const permissionView = () => { const request = permission(); return request ? permissionDisplay(request) : undefined }
  const command = () => { const request = review(); return request ? guardrailCommand(request) : undefined }
  const rules = () => uniqueStrings(review()?.ruleIDs ?? [])
  const resources = () => uniqueStrings(review()?.resources ?? [])
  const titled = (base: string) => props.position === undefined ? base : withQueuePosition(base, props.position.index, props.position.total)
  const [clock, setClock] = createSignal(Date.now())
  const ticker = setInterval(() => setClock(Date.now()), 15_000)
  onCleanup(() => clearInterval(ticker))
  const waiting = () => guardrailWaiting(review()?.created, clock())

  return (
    <article class={`request request--${props.request().kind}`} aria-live="polite">
      <Show when={props.request().kind === "permission"}>
        <header class="request__header">
          <Icon name="shield" size={16} />
          <span>{titled(permissionHeader(permissionView()?.action ?? ""))}</span>
        </header>
        <dl class="request__fields">
          <dt>Action</dt><dd>{permissionView()?.action}</dd>
          <Show when={permissionView()?.resources.length}><dt>Resources</dt><ResourceList items={permissionView()?.resources ?? []} /></Show>
          <Show when={permissionView()?.always}>{(scope) => <><dt>Always</dt><dd><code>{scope()}</code></dd></>}</Show>
          <For each={permissionView()?.details}>{(line) => {
            const colon = line.indexOf(":")
            return colon > 0
              ? <><dt>{line.slice(0, colon)}</dt><dd>{line.slice(colon + 1).trim()}</dd></>
              : <><dt>Info</dt><dd>{line}</dd></>
          }}</For>
        </dl>
        <Show when={permission()?.escalation}>{(escalation) => <><p class="request__note" role="status">{humanReviewText(escalation())}</p><Show when={escalation().grades?.length}><DecisionGrades grades={escalation().grades ?? []} selected={escalation().choice} /></Show></>}</Show>
        <Show when={permission()?.projectEscalation}>{(escalation) => <ProjectEscalationNote escalation={escalation()} />}</Show>
        <Show when={reply()}><p class="request__note" role="status">{reply()?.state === "sending" ? "Sending human decision…" : reply()?.detail}</p></Show>
        <div class="request__footer">
          <DecisionActions disabled={disabled()} session={permissionView()?.always !== undefined} decide={(reply) => void remote.store.replyPermission(props.request().id, reply)} />
        </div>
      </Show>

      <Show when={props.request().kind === "guardrail"}>
        <header class="request__header">
          <Icon name="alert" size={16} />
          <span>{titled(guardrailHeader(rules(), guardrailAction(props.request())))}</span>
        </header>
        <dl class="request__fields">
          <dt>Reason</dt><dd>{guardrailReason(props.request())}</dd>
          <Show when={rules().length > 0}><dt>Rule</dt><dd><For each={rules()}>{(rule) => <code>{rule}</code>}</For></dd></Show>
          <dt data-detail>Operation</dt><dd data-detail>{guardrailAction(props.request())}</dd>
          <Show when={command()} fallback={<Show when={resources().length > 0}><dt>Resources</dt><ResourceList items={resources()} /></Show>}>
            {(value) => <><dt>Command</dt><dd><code class="request__code">{value()}</code></dd></>}
          </Show>
          <dt data-detail>Session</dt><dd data-detail><code>{review()?.sessionID}</code></dd>
          <dt data-detail>Request</dt><dd data-detail><code>{review()?.id}</code></dd>
          <Show when={waiting()}>{(age) => <><dt>Waiting</dt><dd class="request__waiting"><span data-guardrail-age>{age().label}</span><Show when={age().stale}><span class="request__badge request__badge--stale" data-guardrail-stale>Stale</span></Show></dd></>}</Show>
        </dl>
        <Show when={review()?.escalation}>{(escalation) => <><p class="request__note" role="status">{humanReviewText(escalation())}</p><Show when={escalation().grades?.length}><DecisionGrades grades={escalation().grades ?? []} selected={escalation().choice} /></Show></>}</Show>
        <Show when={review()?.projectEscalation}>{(escalation) => <ProjectEscalationNote escalation={escalation()} />}</Show>
        <Show when={!canReply()}>
          <p class="request__note">This review is no longer pending in the selected Session's family. Reload before replying.</p>
        </Show>
        <Show when={!guardrailContextAvailable(props.request())}><p class="request__note">No concrete targets or command are reported. Deny this review or reload before allowing it.</p></Show>
        <Show when={reply()}><p class="request__note" role="status">{reply()?.state === "sending" ? "Sending human decision…" : reply()?.detail}</p></Show>
        <div class="request__footer">
        <div class="request__recovery" role="group" aria-label="Review recovery">
          <button type="button" class="button button--ghost button--small" disabled={disabled()} onClick={() => void remote.store.cancelGuardrail(props.request().id)}>Cancel</button>
          <button type="button" class="button button--ghost button--small" disabled={disabled()} onClick={() => void remote.store.retryGuardrail(props.request().id)}>Retry</button>
        </div>
        <DecisionActions disabled={disabled()} allowDisabled={!guardrailContextAvailable(props.request())} session decide={(reply) => void remote.store.replyGuardrail(props.request().id, reply)} />
        </div>
      </Show>

      <Show when={formOf(props.request())}>
        {form => <><Show when={props.request().projectEscalation}>{(escalation) => <ProjectEscalationNote escalation={escalation()} />}</Show><FormRequest form={form} activeSessionID={props.activeSessionID} position={props.position} /></>}
      </Show>
    </article>
  )
}

const userDelivery = (message: RemoteMessageView) => (message.kind === "user" ? message.delivery : undefined)
const userState = (message: RemoteMessageView) => (message.kind === "user" ? message.state : undefined)
const assistantOf = (message: RemoteMessageView): AssistantMessageView | undefined => (message.kind === "assistant" ? message : undefined)
const systemText = (message: RemoteMessageView) => (message.kind === "system" || message.kind === "synthetic" ? message.text : "")
const recallOf = (message: RemoteMessageView) => (message.kind === "recall" ? message.entry : undefined)
const lifecycleOf = (message: RemoteMessageView) => (message.kind === "lifecycle" ? message.entry : undefined)
const noticeText = (message: RemoteMessageView) => (message.kind === "notice" ? message.text : "")
const shellOf = (message: RemoteMessageView) => (message.kind === "shell" ? message : undefined)
const shellStatus = (message: RemoteMessageView) => {
  const shell = shellOf(message)
  return shell === undefined ? "" : `${shell.status}${shell.exit === undefined ? "" : ` (exit ${shell.exit})`}`
}
function compactTokenCount(tokens: number) {
  return tokens < 1_000 ? new Intl.NumberFormat().format(tokens) : `${Math.round(tokens / 1_000)}k`
}

function CompactionDivider(props: { readonly message: () => RemoteMessageView }): JSX.Element {
  const remote = useRemote()
  const current = () => { const message = props.message(); return message.kind === "compaction" ? message : undefined }
  const history = () => remote.state().view?.compactionHistory
  const entry = () => history()?.data.find((item) => item.jobID === current()?.jobID)
  const metrics = () => current()?.metrics ?? entry()?.metrics
  const saved = () => metrics() ? metrics()!.inputTokens - metrics()!.retainedTokens : 0
  const reduction = () => metrics()?.inputTokens ? Math.round(saved() / metrics()!.inputTokens * 100) : 0
  const ordinal = () => {
    const found = history()?.data.findIndex((item) => item.jobID === current()?.jobID) ?? -1
    if (found < 0) return undefined
    return history()!.completedBefore + history()!.data.slice(0, found + 1).filter((item) => item.status === "completed" && item.metrics !== undefined).length
  }
  const trigger = () => current()?.trigger ?? entry()?.trigger
  const timestamp = () => {
    const date = new Date(current()?.created ?? entry()?.created ?? 0)
    const now = new Date()
    const time = date.toLocaleTimeString(undefined, { timeStyle: "short" })
    return date.getFullYear() === now.getFullYear() && date.getMonth() === now.getMonth() && date.getDate() === now.getDate()
      ? time : `${time} · ${date.toLocaleDateString()}`
  }
  const label = () => {
    const message = current()
    if (!message) return ""
    if (message.status === "pending") return "~ compaction pending"
    if (message.status === "running") return `~ compacting${trigger() ? ` · ${trigger()}` : ""}`
    if (message.status === "completed") return metrics()
      ? `~ compacted · ${metrics()!.excludedMessages} items excluded · ${compactTokenCount(metrics()!.inputTokens)} → ${compactTokenCount(metrics()!.retainedTokens)} tokens`
      : "~ compacted"
    if (message.failureCode === "cancelled") return "~ compaction cancelled"
    if (message.failureCode === "superseded") return "~ compaction superseded"
    return ""
  }
  const completed = () => current()?.status === "completed" && metrics() !== undefined
  return <SharedCompactionDivider completed={completed()} status={current()?.status} label={label()} total={completed() && history() ? `~${compactTokenCount(history()!.totalSavedTokens)} tokens saved total` : ""} reduction={reduction()} number={completed() ? `${ordinal() === undefined ? "" : `Compression #${ordinal()} (`}~${compactTokenCount(saved())} tokens removed, ${reduction()}% reduction${ordinal() === undefined ? "" : ")"}` : ""} items={completed() ? `Items: ${metrics()!.excludedMessages} messages compressed · ${timestamp()}` : ""} />
}
const guardrailAction = (request: PendingRequestView) => (request.kind === "guardrail" ? request.action : "")
const guardrailReason = (request: PendingRequestView) => (request.kind === "guardrail" ? request.reason : "")
const formOf = (request: PendingRequestView) => (request.kind === "form" ? request.form : undefined)
const partText = (part: AssistantPart) => (part.kind === "text" || part.kind === "reasoning" ? part.text : "")
const toolOf = (part: AssistantPart): ToolPartView | undefined => (part.kind === "tool" ? part : undefined)

export function TranscriptActivityRow(): JSX.Element {
  const remote = useRemote()
  const activity = createMemo(() => {
    const state = remote.state()
    const view = state.view
    if (!view || view.id !== state.activeSessionID) return undefined
    const family = familyTaskActivity(state.team?.tasks ?? [])
    const running = family.running || (state.sessionStatus?.running.has(view.id) ?? state.selectedSessionInfo?.running ?? false)
    return transcriptActivity({
      status: running && view.status === "idle" ? "running" : view.status,
      connection: state.connection.kind,
      transport: state.transport.kind,
      messages: view.messages,
      requests: view.requests.length,
      sending: state.mutations.some((mutation) => (mutation.kind === "prompt" || mutation.kind === "command") && mutation.sessionID === view.id && mutation.state === "sending"),
      lastError: view.lastError?.message,
    })
  }, undefined, { equals: (previous, next) => previous?.kind === next?.kind && previous?.label === next?.label && (previous?.kind !== "status" || next?.kind === "status" && previous.tone === next.tone) })
  const running = createMemo(() => {
    const view = remote.state().view
    return view?.status === "running" ? promptUnits(view.messages, view.status).at(-1) : undefined
  })
  const [now, setNow] = createSignal(Date.now())
  createEffect(() => {
    if (running() === undefined) return
    const timer = setInterval(() => setNow(Date.now()), 1_000)
    onCleanup(() => clearInterval(timer))
  })
  const typing = (label: string) => {
    const unit = running()
    return unit === undefined || label === "Sending" ? label : liveStatusLine({ ...unit, activity: unit.activity ?? label }, now())
  }
  return <Show when={activity()} keyed>{(current) => <div class="transcript-activity" role="status" aria-live="polite" aria-atomic="true">
    {current.kind === "typing"
      ? <span class="transcript-activity__live"><span class="transcript-activity__typing" aria-hidden="true"><span /></span><Show when={current.label === "Sending"} fallback={<><span class="transcript-activity__word working-shimmer" data-label="Working" aria-hidden="true" /><span class="transcript-activity__line">{typing(current.label)}</span></>}><span class="transcript-activity__word">Sending</span></Show></span>
      : <p class={`transcript-activity__status transcript-activity__status--${current.tone}`}><Icon name={current.label.startsWith("Reconnecting") ? "refresh" : "alert"} size={16} /><span>{current.label}</span></p>}
  </div>}</Show>
}
