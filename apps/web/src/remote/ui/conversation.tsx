import { For, Show, createEffect, createMemo, createSignal, createUniqueId, onCleanup, onMount, useContext, type JSX } from "solid-js"
import { answerProse } from "./intelligent/answer"
import { Icon } from "../../ui/icon"
import { Collapsible } from "../../ui/collapsible"
import { remoteDotsPeerLabel } from "@ycoding-ai/remote"
import { commandPreview, toolComponent } from "@ycoding-ai/remote/atelier"
import { EvidenceContext } from "./evidence-context"
import { NativeCard } from "./native-composition"
import { isProcessPart } from "./prompt-units"
import { catalogKey, modelDisplayLabel } from "../catalog"
import { useRemote } from "../context"
import { messagePart } from "../history-window"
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
  type AssistantPart,
  type MessageAttachment,
  type OversizedMessage,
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
  dotSteerReceipt,
  latestPromptProcessing,
  messageCopyText,
  promptReceipt,
  reasoningSummary,
  shellOutputPaging,
  transcriptActivity,
  userMessageDisplay,
} from "../view-model"
import { parentAnswer, questionAnswerState, questionHistory } from "../question-history"
import { FormAssessment } from "./form-request"
import { DecisionActions } from "./decision-actions"
import { currentPromptActivity } from "./prompt-units"
import { liveStatusLine } from "./unit-status"
import { FormRequest } from "./form-request"
import { guardrailCommand, guardrailHeader, permissionHeader, uniqueStrings, withQueuePosition } from "../decision-dock"
import { humanReviewText, readGradedAnswers } from "../decision-grades"
import { DecisionGrades, DecisionProvenance } from "./decision-grades"
import { ProjectEscalationNote } from "./project-escalation"
import { guardrailWaiting } from "../guardrail-wait"
import { ExcerptMarkdown, LinkifiedText, Markdown, MarkdownLinkContext } from "./markdown"
import { isManagedArtifactLink, previewBlocked } from "../artifact"
import type { PreviewTarget } from "./artifact-preview"
import { matchesCapturedFile, previewImageMime, type ResolvedFileReference } from "./transcript-links"
import { DotTrail } from "./dot-trail"
import { SharedDeliveryStatus, SharedMessageTurn, SharedTurnHead } from "./shared-workspace"
import { FileChangeCard } from "./file-change-card"
import { MessageDelete } from "./message-delete"
import { ReplyReactions, isOutputResponse, showsReactions } from "./reply-reactions"
import { LifecycleEntryView, RecallEntryView } from "./recall-entry"
import { ImagePreview, UserImage } from "./image"
import { ImageResults } from "./image-results"
import { VideoResults } from "./video-results"
import { videoResults } from "../presentation/video-results"
import { imageResults } from "../presentation/image-results"
import { AttachmentDownload } from "./attachment-download"
import { LoadingPlaceholder } from "./loading"
import { currentAppSource, McpAppResult, type AppSource } from "./mcp-app-result"
import { groupAssistantParts, summarizeToolGroup } from "./tool-grouping"
import { workspaceDisplay } from "./workspace-display"
import "./transcript.css"
import "./processing-glow.css"
import { noAnswer, sessionWorking, unansweredID } from "./transcript-rows"

type ToolPartView = Extract<AssistantPart, { kind: "tool" }>
type AssistantMessageView = Extract<RemoteMessageView, { kind: "assistant" }>

function SyntheticNotice(props: { readonly notice: NonNullable<ReturnType<typeof classifySyntheticNotice>> }): JSX.Element {
  const remote = useRemote()
  const notice = props.notice
  if (notice.kind === "member") return <div class="project-event" data-event={notice.event} role="group" aria-label={`Member update: ${notice.label}`}><span class="project-event__glyph" aria-hidden="true"><Icon name={notice.event === "failed" ? "alert" : notice.event === "completed" ? "check" : "team"} size={16} /></span><div class="project-event__heading"><strong>{notice.label}</strong><span class="project-event__status">{notice.event}<Show when={notice.escalatedBy}> by {notice.escalatedBy}</Show></span></div><Show when={notice.excerpt}>{(excerpt) => <div class="project-event__excerpt"><Markdown text={answerProse(excerpt())} /></div>}</Show><a class="button button--ghost button--small" href={`/remote/session?session_id=${encodeURIComponent(notice.memberSessionID)}${remote.state().activeDeviceID ? `&device_id=${encodeURIComponent(remote.state().activeDeviceID!)}` : ""}`} aria-label={`Open session ${notice.label}`} onClick={(event) => {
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
    <Collapsible open={open()} id={id}><div class="transcript-notice__excerpt"><Markdown text={answerProse(props.excerpt)} /></div></Collapsible>
  </div>
}

/**
 * A part's identity inside one message. A tool call keeps the call ID the device
 * published; text and reasoning keep their ordinal. A projection update replaces the
 * part object, so the key is what lets the row survive that update with its state.
 */
const oversizedNotice = (message: OversizedMessage | undefined) => {
  if (message === undefined || message.state === "parts") return undefined
  if (message.state === "error") return message.failure ?? (message.part === undefined ? "Content too large or unavailable" : "This part could not be loaded")
  return message.state === "pending" ? "Waiting for content" : message.part === undefined ? "Loading content" : "Loading part"
}

/** A message too large to show at once, read one part at a time. */
function MessageParts(props: { readonly message: OversizedMessage; readonly automatic?: boolean }) {
  const remote = useRemote()
  const read = (offset?: number) => void remote.store.loadOversizedMessage(props.message.id, offset)
  createEffect(() => { if (props.automatic && props.message.state === "parts" && props.message.part === undefined) read() })
  const share = (at: number, total: number) => total === 0 ? 100 : Math.floor(at * 100 / total)
  const current = createMemo(() => props.message.part)
  let content: HTMLPreElement | undefined
  createEffect(() => {
    const part = current()
    if (!part || !content) return
    const node = content
    queueMicrotask(() => {
      if (!node.isConnected || current() !== part) return
      const hit = node.querySelector("mark")
      node.scrollTop = hit ? node.scrollTop + hit.getBoundingClientRect().top - node.getBoundingClientRect().top - node.clientHeight / 3 : 0
    })
  })
  return <Show when={current()}>{(part) => <section class="message-parts" aria-label="Very large message, shown in parts">
    <p class="message-parts__place">Very large message · {share(part().offset, part().total)}–{share(part().next ?? part().total, part().total)}%</p>
    <pre class="message-parts__text" ref={content} tabindex="0" data-native-pan><Show when={part().match} fallback={part().text || "This message has no readable text."}>{match =>
      <>{part().text.slice(0, match().start)}<mark>{part().text.slice(match().start, match().end)}</mark>{part().text.slice(match().end)}</>
    }</Show></pre>
    <Show when={part().offset > 0 || part().next !== undefined}><div class="message-parts__actions">
      <button type="button" class="button button--ghost button--small" disabled={part().offset === 0 || props.message.state === "loading"} onClick={() => read(part().offset - messagePart)}>Previous part</button>
      <button type="button" class="button button--ghost button--small" disabled={part().next === undefined || props.message.state === "loading"} onClick={() => read(part().next)}>Next part</button>
    </div></Show>
  </section>}</Show>
}

export function ShortenedReply(props: { readonly reader: OversizedMessage }) {
  const remote = useRemote()
  const read = () => void remote.store.loadOversizedMessage(props.reader.id, props.reader.wanted ?? 0)
  return <section class="message-parts" aria-label="Shortened reply">
    <div class="message-parts__actions" data-copy-skip>
      <p class="transcript-message__footer" role="status">This reply is shortened. {oversizedNotice(props.reader)}</p>
      <Show when={props.reader.state === "error" || (props.reader.state === "parts" && !props.reader.part)}>
        <button type="button" class="button button--ghost button--small" onClick={read}>{props.reader.state !== "error" ? "Read the whole message in parts" : props.reader.wanted === 0 ? "Read from the beginning" : "Retry this part"}</button>
      </Show>
    </div>
    <MessageParts message={props.reader} />
  </section>
}

export function ReplyMarkdown(props: { readonly text: string; readonly messageID: string; readonly ordinal: number; readonly shortened: boolean; readonly streaming: boolean }) {
  return <Show when={props.shortened} fallback={<Markdown text={props.text} assistant={{ messageID: props.messageID, ordinal: props.ordinal }} streaming={props.streaming} />}>
    <ExcerptMarkdown text={answerProse(props.text)} />
  </Show>
}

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

export function hasNativeToolDetail(name: string): boolean {
  return ["read", "edit", "write", "patch", "apply_patch", "todowrite"].includes(name)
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
export function ShellOutputSection(props: {
  readonly shellID: string
  readonly output?: ShellOutputView
  readonly fetch?: ShellOutputFetch
  readonly status?: string
}): JSX.Element {
  const remote = useRemote()
  createEffect(() => {
    if ((props.output?.status ?? props.status) !== "running" || (props.fetch && props.fetch.state !== "idle")) return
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

export function ToolPart(props: { readonly part: () => ToolPartView; readonly messageID: string; readonly longest: () => number | undefined }): JSX.Element {
  const images = createMemo(() => imageResults(props.part()))
  const videos = createMemo(() => videoResults(props.part()))
  const media = () => images().length || videos().length
  const siblings = createMemo(() => media() && props.part().name === "execute" ? toolNestedInvocations(props.part()).filter(call => call.name !== "image_gen" && call.name !== "video_gen") : [])
  return <Show when={media()} fallback={<ToolDetail {...props} />}>
    <Show when={images().length}><ImageResults results={images()} messageID={props.messageID} part={props.part()} /></Show>
    <Show when={videos().length}><VideoResults results={videos()} messageID={props.messageID} part={props.part()} /></Show>
    <Show when={props.part().name === "execute" && (props.part().status === "failed" || props.part().structured?.error === true)}>
      <span class="image-result__warning" role="status">Code Mode did not finish successfully.</span>
    </Show>
    <Show when={siblings().length}>
      <ul class="transcript-tool__invocations" aria-label="Other nested tool calls">
        <For each={siblings()}>{call => <li class="transcript-tool__invocation" data-status={call.status}>
          <span class="transcript-tool__invocation-name">{toolDisplayName(call.name)}</span>
          <span class="transcript-tool__invocation-status">{call.status === "error" ? "Failed" : call.status === "completed" ? "Completed" : call.status === "running" ? "Running" : "Unknown"}</span>
        </li>}</For>
      </ul>
    </Show>
  </Show>
}

function ToolDetail(props: { readonly part: () => ToolPartView; readonly messageID: string; readonly longest: () => number | undefined }): JSX.Element {
  const remote = useRemote()
  const evidence = useContext(EvidenceContext)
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
  const shortened = createMemo(() => {
    const row = remote.state().view?.messages.find(message => message.id === props.messageID)
    return row?.kind === "assistant" && !!row.shortened
  })
  const shellID = () => shortened() ? undefined : toolShellID(props.part())
  const shellStatus = () => { const status = props.part().structured?.status; return typeof status === "string" ? status : undefined }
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
    if (!expanded() || shortened() || part.status !== "completed" || !hasNativeToolDetail(part.name)) return undefined
    const component = toolComponent(part.name, part.input, part.structured, part.content.flatMap(block => block.kind === "text" ? [block.text] : []).join("\n"))
    return component.kind !== "tool" && (component.rows.length || component.text) ? component : undefined
  })
  const appSource = createMemo((): AppSource | undefined => {
    const part = props.part()
    const state = remote.state()
    if (!expanded() || shortened() || part.status !== "completed" || !state.activeDeviceID || !state.activeSessionID || state.view?.id !== state.activeSessionID) return undefined
    return {
      deviceID: state.activeDeviceID, generation: state.generation, sessionID: state.activeSessionID, sourceEpoch: state.view.sourceEpoch,
      messageID: props.messageID, callID: part.callID, name: part.name, completed: part.completed,
    }
  }, undefined, { equals: (a, b) => a === b || a !== undefined && b !== undefined && a.deviceID === b.deviceID && a.generation === b.generation &&
    a.sessionID === b.sessionID && a.sourceEpoch === b.sourceEpoch && a.messageID === b.messageID && a.callID === b.callID && a.name === b.name && a.completed === b.completed })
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
        <Show when={!shortened() && evidence && !isProcessPart(props.part()) && props.part().name !== "subagent"}>
          <button type="button" class="button button--ghost button--icon" data-copy-skip="" aria-label={`Inspect ${summary()}`} data-tooltip="Inspect evidence" onClick={() => evidence?.open(`tool:${props.part().callID}`, props.messageID)}><Icon name="target" size={16} /></button>
        </Show>
      </header>
      <Show when={share()}>{(value) => <span class="transcript-tool__duration" style={{ "--tool-share": value().toFixed(3) }} aria-hidden="true" />}</Show>
      <Collapsible open={expanded()} id={bodyID} class="transcript-tool__body">
        <div class="transcript-tool__content">
        <Show when={shortened()}><p class="transcript-tool__note">Read the original message for the tool input and output.</p></Show>
        <Show when={native()}>{item => <NativeCard item={item()} />}</Show>
        <Show when={appSource()} keyed>{source => {
          const current = () => currentAppSource(source, remote.state())
          const scope = JSON.stringify([source.deviceID, source.generation, source.sessionID])
          return <McpAppResult scope={scope} text={output().content.flatMap(block => block.kind === "text" ? [block.text] : []).join("\n")}
            load={async () => current() ? remote.store.loadMcpApp(source.sessionID, source.messageID, source.callID) : undefined}
            handlers={{
              callTool: async (tool, args) => current() ? remote.store.callMcpAppTool(source.sessionID, source.messageID, source.callID, tool, args) : undefined,
              readResource: async uri => current() ? remote.store.readMcpAppResource(source.sessionID, source.messageID, source.callID, uri) : undefined,
              sendMessage: async text => {
                if (!current() || !await remote.store.sendPrompt({ text, delivery: "queue", evidenceCurrent: current })) throw new Error("The message was not confirmed for this tool result.")
              },
            }}
            onOpen={app => {
              if (!current()) return
              window.dispatchEvent(new CustomEvent("ycoding:companion-app", { detail: { ...app, get scope() { return current() ? scope : undefined } } }))
            }} />
        }}</Show>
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
          {(id) => <ShellOutputSection shellID={id()} output={props.part().shellOutput} fetch={props.part().shellOutputFetch} status={shellStatus()} />}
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
function ToolGroupPart(props: { readonly parts: () => readonly ToolPartView[]; readonly messageID: string; readonly longest: () => number | undefined }): JSX.Element {
  const [open, setOpen] = createSignal(true)
  const bodyID = createUniqueId()
  const summary = createMemo(() => summarizeToolGroup(props.parts()))
  const duration = () => summary().durationMs === undefined ? undefined : formatPartDuration(summary().durationMs!)
  const callKeys = createMemo(() => props.parts().map((part) => part.callID))
  const toolByKey = (callID: string) => props.parts().find((part) => part.callID === callID)!
  return (
    <article class={`transcript-tool-group transcript-tool-group--${summary().tone}`}>
      <button
        type="button"
        class="transcript-tool-group__toggle"
        aria-expanded={open()}
        aria-controls={bodyID}
        onClick={(event) => {
          event.stopPropagation()
          setOpen((value) => !value)
        }}
      >
        <span class="transcript-tool-group__tag" aria-hidden="true">{summary().tone === "running" ? <DotTrail /> : <Icon name={summary().tone === "success" ? "check" : "alert"} size={16} />}</span>
        <span class="transcript-tool-group__name">{summary().label}</span>
        <span class="transcript-tool-group__status">{summary().status}{duration() ? ` · ${duration()}` : ""}</span>
        <Icon name={open() ? "chevron-down" : "chevron-right"} size={16} />
      </button>
      <Collapsible open={open()} id={bodyID} class="transcript-tool-group__body">
        <div class="transcript-tool-group__items">
          <For each={callKeys()}>{(callID) => <ToolPart part={() => toolByKey(callID)} messageID={props.messageID} longest={props.longest} />}</For>
        </div>
      </Collapsible>
    </article>
  )
}

function AssistantParts(props: { readonly parts: () => readonly AssistantPart[]; readonly messageID: string; readonly shortened: boolean; readonly streaming: () => boolean }): JSX.Element {
  const groups = createMemo(() => groupAssistantParts(props.parts(), workspaceDisplay().toolCalls))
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
        {(key) => <PartView group={() => group(key)} messageID={props.messageID} shortened={props.shortened} longest={longest} streaming={() => props.streaming() && keys().at(-1) === key} />}
      </For>
    </div>
  )
}

function PartView(props: { readonly group: () => ReturnType<typeof groupAssistantParts>[number]; readonly messageID: string; readonly shortened: boolean; readonly longest: () => number | undefined; readonly streaming: () => boolean }): JSX.Element {
  const parts = () => props.group().parts
  const part = () => parts()[0]!
  const reasoning = () => parts().map((item) => partText(item)).join("\n\n")
  const answer = () => { const value = part(); return value.kind === "text" ? value : undefined }
  const kind = () => props.group().kind
  const questions = createMemo(() => {
    const tool = toolOf(part())
    return tool ? questionHistory(tool) : []
  })
  return (
    <>
      <Show when={answer()}>{text =>
        <div class="transcript-message__text" data-streaming={props.streaming() ? "" : undefined}><ReplyMarkdown text={text().text} messageID={props.messageID} ordinal={text().ordinal} shortened={props.shortened} streaming={props.streaming()} /></div>
      }</Show>
      <Show when={kind() === "reasoning"}>
        <ReasoningPart text={reasoning} parts={parts} />
      </Show>
      <Show when={kind() === "tool-group"}>
        <ToolGroupPart parts={() => parts().filter((item): item is ToolPartView => item.kind === "tool")} messageID={props.messageID} longest={props.longest} />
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

function QueuedMessageActions(props: {
  readonly onUndo: () => Promise<string | undefined>
  readonly onEdit?: () => void
}): JSX.Element {
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal<string>()
  const run = async (action: () => Promise<string | undefined>) => {
    if (busy()) return
    setBusy(true)
    setError(undefined)
    setError(await action().finally(() => setBusy(false)))
  }
  return <span class="message-queued-actions">
    <Show when={props.onEdit}><button type="button" class="message-queued-action" aria-label="Edit queued message" data-tooltip="Edit queued message" disabled={busy()} onClick={(event) => { event.stopPropagation(); props.onEdit?.() }}><Icon name="edit" size={16} /></button></Show>
    <button type="button" class="message-queued-action" aria-label="Undo queued message" data-tooltip="Undo queued message" disabled={busy()} onClick={(event) => { event.stopPropagation(); void run(props.onUndo) }}><Icon name="undo" size={16} /></button>
    <Show when={error()}>{(text) => <span class="message-queued-actions__error" role="alert">{text()}</span>}</Show>
  </span>
}

export function agentTitle(id: string) {
  return id.replace(/\b\w/g, letter => letter.toUpperCase())
}

export function MessageRow(props: { readonly preview?: (target: PreviewTarget) => void; readonly message: () => RemoteMessageView; readonly continued?: boolean; readonly head?: boolean }): JSX.Element {
  const kind = () => props.message().kind
  const remote = useRemote()
  const selectedView = () => remote.state().view
  const unanswered = createMemo(() => {
    const state = remote.state()
    const view = state.view
    if (!view) return false
    const working = sessionWorking(view.status, state.team?.tasks ?? [], state.team?.shells ?? [])
    return props.message().id === unansweredID(view.messages, working)
  })
  const sessionDirectory = () => remote.state().selectedSessionInfo?.directory
    ?? remote.state().sessions.find((session) => session.id === remote.state().activeSessionID)?.directory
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
      if (previewBlocked(state)) {
        showLinkNotice(`Cannot open ${reference.display}: the machine is offline or reconnecting. Try again in a moment.`)
        return
      }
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
    return catalog()?.agents.find((option) => option.id === id)?.name ?? agentTitle(id)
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
  const outputResponse = () => kind() === "assistant" && isOutputResponse(selectedView()?.messages ?? [], props.message().id)
  const settledReply = () => outputResponse() && showsReactions(selectedView()?.messages ?? [], props.message().id, selectedView()?.status === "running") ? assistantOf(props.message()) : undefined
  const shownCopyText = () => kind() === "assistant" && !outputResponse() ? undefined : copyText()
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
  const shortened = () => assistantOf(props.message())?.shortened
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
  const undoQueued = () => remote.store.settlePendingInput("remove", props.message().id)
  const editQueued = () => {
    const message = props.message()
    if (message.kind !== "user" || message.editRevision === undefined) return undefined
    const state = remote.state()
    const detail = { id: message.id, editRevision: message.editRevision, sessionID: state.activeSessionID,
      deviceID: state.activeDeviceID, generation: state.generation, epoch: state.view?.sourceEpoch }
    return () => window.dispatchEvent(new CustomEvent("ycoding:edit-pending", { detail }))
  }
  return (
    <Show when={kind() !== "notice"} fallback={<p class="notice">{noticeText(props.message())}</p>}>
      <Show when={!hiddenEmptySteer()}>
      <MarkdownLinkContext.Provider value={{ baseDirectory: sessionDirectory, onOpenFile: handleOpenFile }}>
      <SharedMessageTurn kind={kind()} bubble={steer() !== undefined} origin={dotOrigin() ? "chatgpt" : undefined} steer={steer() !== undefined || dotsDelivery() === "steer"} reactions={<Show when={settledReply()}>{(reply) => <ReplyReactions rating={reply().rating} regenerate={regenerateState(reply().id)} onRate={(rating) => remote.store.rateReply(reply().id, rating)} onRegenerate={() => remote.store.regenerateReply(reply().id)} />}</Show>} copyText={shownCopyText()} actions={<><Show when={canUndoEdit()}><QueuedMessageActions onUndo={undoQueued} onEdit={editQueued()} /></Show><Show when={ownMessage()}><MessageDelete eligible={userState(props.message()) === "promoted"} onDelete={() => remote.store.deleteMessage(props.message().id)} /></Show></>} articleLabel={steer() !== undefined ? "Dot steer prompt" : undefined} deliveryState={steerDeliveryState()} markdownText={steer()?.text ?? (display().text || undefined)} bubbleAttachments={display().references || display().images.length > 0 || display().files.length > 0 ? <>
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
          </> : undefined} receiptLabel={receipt()?.label} receiptTitle={receiptTitle()} receipt={receipt() === undefined ? undefined : <SharedDeliveryStatus state={receipt()!.state} label={receipt()!.label} />} head={<Show when={props.head !== false}><TurnHead><span class="transcript-message__speaker">YCoding</span><Show when={agent() !== "YCoding"}><span class="transcript-message__role">/ {agent()}</span></Show><span class="transcript-message__footer">{turnDetail()}</span></TurnHead></Show>} agent={assistantOf(props.message())?.parts.some((part) => part.kind === "text" && part.text.trim() !== "") ? agent() : undefined} body={<>
            <AssistantParts messageID={props.message().id} shortened={!!shortened()} parts={() => assistantOf(props.message())?.parts ?? []} streaming={() => remote.state().view?.status === "running" && assistantOf(props.message())?.completed === undefined} />
            <Show when={!props.continued && shortened()}>{reader => <ShortenedReply reader={reader()} />}</Show>
          </>} error={<><Show when={!props.continued && assistantOf(props.message())?.error}><p class="transcript-message__error" role="status">{assistantOf(props.message())?.error}</p></Show><Show when={!props.continued && unanswered()}><p class="transcript-message__footer" role="status">{noAnswer}</p></Show></>} fileChanges={<Show when={!props.continued && showFileChanges()}><FileChangeCard files={fileChanges} /></Show>} shellHeader={<><Icon name="terminal" size={16} /><code>{shellOf(props.message())?.command ?? ""}</code><span class="shell__status">{shellStatus(props.message())}</span></>} shellOutput={<ShellOutputSection shellID={shellOf(props.message())?.shellID ?? ""} output={shellOf(props.message())?.output} fetch={shellOf(props.message())?.outputFetch} status={shellStatus(props.message())} />} content={<>
        <Show when={(kind() === "system" || kind() === "synthetic") && !peer()}>
          <Show when={guardrail()} fallback={
          <Show when={parentAnswer(props.message())} fallback={<Show when={syntheticNotice()} fallback={<Show when={observation()} fallback={<div class="transcript-message__system"><Markdown text={fallbackText()} /></div>}>{(summary) => <details class="transcript-message__observation"><summary>{summary()}</summary><pre tabindex="0">{systemText(props.message())}</pre></details>}</Show>}>
            {(notice) => <SyntheticNotice notice={notice()} />}
          </Show>}>{(answer) => <section class="request request--form" aria-label="Recorded parent answer"><header class="request__header"><Icon name="chat" size={16} /><span>Parent answer</span></header><div class="request__body"><Markdown text={answerProse(answer())} /></div></section>}</Show>
          }>{(provenance) => <details class="transcript-notice transcript-notice--waiting"><summary><Icon name="chevron-right" size={16} />{fallbackText()}</summary><DecisionProvenance provenance={provenance()} /></details>}</Show>
        </Show>

      </>} parts={<Show when={oversized()}>{(message) => <MessageParts message={message()} automatic />}</Show>} unavailable={oversizedNotice(oversized())} onRetry={oversized()?.state === "error" ? () => void remote.store.loadOversizedMessage(props.message().id) : undefined} peerLabel={peer()} peerText={systemText(props.message())} recall={<Show when={recallOf(props.message())}>{(entry) => <RecallEntryView entry={entry()} />}</Show>} lifecycle={<Show when={lifecycleOf(props.message())}>{(entry) => <LifecycleEntryView entry={entry()} />}</Show>} />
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
const guardrailAction = (request: PendingRequestView) => (request.kind === "guardrail" ? request.action : "")
const guardrailReason = (request: PendingRequestView) => (request.kind === "guardrail" ? request.reason : "")
const formOf = (request: PendingRequestView) => (request.kind === "form" ? request.form : undefined)
const partText = (part: AssistantPart) => (part.kind === "text" || part.kind === "reasoning" ? part.text : "")
const toolOf = (part: AssistantPart): ToolPartView | undefined => (part.kind === "tool" ? part : undefined)

export function TranscriptActivityRow(props: { readonly visible?: boolean } = {}): JSX.Element {
  const remote = useRemote()
  const activity = createMemo(() => {
    const state = remote.state()
    const view = state.view
    if (!view || view.id !== state.activeSessionID) return undefined
    const sending = state.mutations.some((mutation) => (mutation.kind === "prompt" || mutation.kind === "command") && mutation.sessionID === view.id && mutation.state === "sending")
    const background = (view.status !== "running" || view.executionObserved === "settled") && !sending && state.team?.rootID === view.id &&
      sessionWorking(undefined, state.team.tasks, state.team.shells)
    const current = transcriptActivity({
      status: background ? "running" : view.status,
      connection: state.connection.kind,
      transport: state.transport.kind,
      messages: view.messages,
      requests: view.requests.length,
      sending,
      lastError: view.lastError?.message,
    })
    return background && current?.kind === "typing" ? { kind: "typing" as const, label: "Background" } : current
  }, undefined, { equals: (previous, next) => previous?.kind === next?.kind && previous?.label === next?.label && (previous?.kind !== "status" || next?.kind !== "status" || previous.tone === next.tone) })
  const running = createMemo(() => {
    const view = remote.state().view
    return view?.status === "running" && view.executionObserved !== "settled" ? currentPromptActivity(view.messages) : undefined
  }, undefined, { equals: (a, b) => a?.started === b?.started && a?.steps === b?.steps && a?.activity === b?.activity })
  const clockOwner = createMemo(() => props.visible !== false && activity()?.kind === "typing" && running()?.started !== undefined ? remote.state().activeSessionID : undefined)
  const [now, setNow] = createSignal(Date.now())
  createEffect(() => {
    if (clockOwner() === undefined) return
    setNow(Date.now())
    const timer = setInterval(() => setNow(Date.now()), 1_000)
    onCleanup(() => clearInterval(timer))
  })
  const typing = () => {
    const label = activity()?.label
    const unit = running()
    return unit === undefined || label === "Sending" ? label : liveStatusLine({ ...unit, activity: unit.activity ?? label }, now())
  }
  const status = createMemo(() => {
    const current = activity()
    return current?.kind === "status" ? current : undefined
  })
  return <Show when={activity()}><div class="transcript-activity" role="status" aria-live="polite" aria-atomic="true">
    <Show when={status()} fallback={<span class="transcript-activity__live">
      <span class="transcript-activity__typing" aria-hidden="true"><span /></span>
      <Show when={activity()?.label === "Sending"} fallback={<>
        <span class="transcript-activity__word working-shimmer" data-label="Working" aria-hidden="true" />
        <span class="transcript-activity__line">{typing()}</span>
      </>}><span class="transcript-activity__word">Sending</span></Show>
    </span>}>{(current) => <p class={`transcript-activity__status transcript-activity__status--${current().tone}`}><Icon name={current().label.startsWith("Reconnecting") ? "refresh" : "alert"} size={16} /><span>{current().label}</span></p>}</Show>
  </div></Show>
}
