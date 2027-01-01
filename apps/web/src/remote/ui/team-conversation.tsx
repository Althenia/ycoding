import { For, Show, createMemo, type JSX } from "solid-js"
import { answerProse } from "./intelligent/answer"
import { useRemote } from "../context"
import { createRemoteQuery } from "../query"
import { isCompactionRecord, type AssistantPart, type RemoteMessageView } from "../projection"
import { imageResults } from "../presentation/image-results"
import { videoResults } from "../presentation/video-results"
import { userMessageDisplay } from "../view-model"
import { isActiveSubagent, type TeamSubagent } from "./team-model"
import { createDocumentVisibility } from "./visibility"
import { Markdown } from "./markdown"
import { LoadingPlaceholder } from "./loading"
import { attachmentKey, SentContext } from "./conversation"
import { ImagePreview, UserImage } from "./image"

function ChildPart(props: { readonly part: () => AssistantPart; readonly onOpen: () => void }): JSX.Element {
  const prose = () => { const part = props.part(); return part.kind === "text" ? part.text : undefined }
  const reasoning = () => { const part = props.part(); return part.kind === "reasoning" ? part.text : undefined }
  const tool = () => { const part = props.part(); return part.kind === "tool" ? part : undefined }
  const images = createMemo(() => { const part = tool(); return part ? imageResults(part) : [] })
  const videos = createMemo(() => { const part = tool(); return part ? videoResults(part) : [] })
  return <>
    <Show when={prose()}>{(text) => <Markdown text={answerProse(text())} />}</Show>
    <Show when={reasoning()}>{(text) => <details class="transcript-reasoning"><summary>Reasoning</summary><Markdown text={text()} /></details>}</Show>
    <For each={images().map(result => result.id)}>{id => {
      const result = () => images().find(entry => entry.id === id)!
      return <Show when={result().image} fallback={<p role="status">{result().label}</p>}>{image =>
        <button type="button" class="button transcript-file" aria-label={`Open child Session to view ${image().name}`} onClick={props.onOpen}>{result().label}</button>
      }</Show>
    }}</For>
    <For each={videos()}>{result => <Show when={result.job} fallback={<p role="status">{result.label}</p>}>
      <button type="button" class="button transcript-file" aria-label="Open child Session to view video job" onClick={props.onOpen}>{result.label}</button>
    </Show>}</For>
    <Show when={!images().length && !videos().length && tool()}>{(part) => <details class="transcript-tool"><summary>{part().name} · {part().status}</summary>
      <Show when={part().inputText ?? (part().input ? JSON.stringify(part().input, null, 2) : undefined)}>{(text) => <pre tabindex="0">{text()}</pre>}</Show>
      <For each={part().content}>{(block) => block.kind === "image" ? <ImagePreview src={block.uri} name={block.name ?? "Tool image"} /> : <pre tabindex="0">{block.kind === "text" ? block.text : block.summary}</pre>}</For>
      <Show when={part().shellOutput?.text}>{(text) => <pre tabindex="0">{text()}</pre>}</Show>
      <Show when={part().shellOutput?.truncated || part().content.some((block) => block.kind === "text" && block.sourceTruncated)}><p>Output was truncated on the machine.</p></Show>
      <Show when={part().error}>{(text) => <p role="status">{text()}</p>}</Show>
    </details>}</Show>
  </>
}

function ChildMessage(props: { readonly message: () => RemoteMessageView; readonly sessionID: string; readonly onOpen: () => void }): JSX.Element {
  const remote = useRemote()
  const assistant = () => { const message = props.message(); return message.kind === "assistant" ? message : undefined }
  const text = () => { const message = props.message(); return message.kind !== "user" && "text" in message ? message.text : undefined }
  const shell = () => { const message = props.message(); return message.kind === "shell" ? message : undefined }
  const display = createMemo(() => { const message = props.message(); return userMessageDisplay(message.kind === "user" ? message : { text: "" }) })
  const parts = createMemo(() => new Map((assistant()?.parts ?? []).map((part) => [part.kind === "tool" ? `tool:${part.callID}` : `${part.kind}:${part.ordinal}`, part])))
  return <article class="team-conversation__message" data-kind={props.message().kind}>
    <header>{assistant()?.agent ?? props.message().kind}</header>
    <Show when={assistant()}>{(message) => <><For each={[...parts().keys()]}>{(key) => <ChildPart part={() => parts().get(key)!} onOpen={props.onOpen} />}</For><Show when={message().error}>{(error) => <p role="status">{error()}</p>}</Show></>}</Show>
    <Show when={text()}>{(value) => <Markdown text={value()} />}</Show>
    <Show when={props.message().kind === "user" && (display().text !== "" || display().references || display().images.length > 0)}><div class="team-conversation__prompt">
      <Show when={display().text !== ""}><div class="transcript-message__bubble-text"><Markdown text={display().text} /></div></Show>
      <SentContext references={display().references} />
      <Show when={display().images.length > 0}><span class="transcript-message__images" role="group" aria-label={`${display().images.length} attached images`}><For each={display().images.map(attachmentKey)}>{(key) => {
        const image = () => display().images[Number(key.slice(0, key.indexOf(":")))]!
        return <UserImage name={image().name} mime={image().mime} digest={image().digest} deviceID={remote.state().activeDeviceID ?? ""} sessionID={props.sessionID} />
      }}</For></span></Show>
    </div></Show>
    <For each={display().files.map(attachmentKey)}>{(key) => {
      const file = () => display().files[Number(key.slice(0, key.indexOf(":")))]!
      return <button type="button" class="button transcript-file" aria-label={`Open child Session to download ${file().name}`} onClick={props.onOpen}>{file().name} · {file().bytes} bytes</button>
    }}</For>
    <Show when={shell()}>{(message) => <><code>{message().command} · {message().status}</code><Show when={message().output?.text}>{(value) => <pre tabindex="0">{value()}</pre>}</Show></>}</Show>
    <Show when={props.message().kind === "oversized" || assistant()?.shortened}><p>This message is shortened. Open the child Session to read it in parts.</p></Show>
  </article>
}

export function TeamConversation(props: { readonly live?: boolean; readonly task: () => TeamSubagent; readonly onOpen: () => void }): JSX.Element {
  const remote = useRemote()
  const connected = () => remote.state().transport.kind === "open" && remote.state().connection.kind === "connected"
  const visible = createDocumentVisibility()
  const snapshot = createRemoteQuery(remote.store.queryClient, () => ({
    ...remote.queries.childSnapshot(remote.scope(), connected(), props.task().sessionID, props.task().revision),
    refetchInterval: props.live && connected() && visible() && isActiveSubagent(props.task().state)
      ? query => query.state.status === "error" ? false : 2_000
      : false,
  }))
  const messages = createMemo(() => (snapshot().data?.messages ?? []).filter((message) => !isCompactionRecord(message)))
  const byID = createMemo(() => new Map(messages().map((message) => [message.id, message])))
  return <section class="team-conversation" aria-label="Child conversation" aria-busy={snapshot().isFetching}>
    <div class="team-conversation__heading"><h3>{props.live ? "Output" : "Latest conversation"}</h3><button type="button" class="team-view__button" disabled={!connected() || snapshot().isFetching} onClick={() => void snapshot().refetch()}>Refresh</button></div>
    <Show when={!connected()}><p role="status">Reconnect the machine to refresh this conversation.</p></Show>
    <Show when={snapshot().isError}><p role="alert">{snapshot().error?.message}</p></Show>
    <Show when={snapshot().isPending}><LoadingPlaceholder kind="history" label="Loading child conversation…" /></Show>
    <Show when={snapshot().isSuccess && messages().length === 0}><p role="status">No conversation messages have been reported.</p></Show>
    <For each={messages().map((message) => message.id)}>{(id) => <ChildMessage message={() => byID().get(id)!} sessionID={props.task().sessionID} onOpen={props.onOpen} />}</For>
    <Show when={snapshot().data?.before}><button type="button" class="team-view__button" onClick={props.onOpen}>Open full child history</button></Show>
  </section>
}
