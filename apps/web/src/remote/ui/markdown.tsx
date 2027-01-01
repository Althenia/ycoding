import { For, Show, createContext, createMemo, createSignal, onCleanup, useContext, type JSX } from "solid-js"
import { marked, type Token, type Tokens } from "marked"
import { AtelierSpec, AtelierStream, composition, type Composition } from "@ycoding-ai/remote/atelier"
import { interruptedUpdate, NativeComposition, type AnswerOrigin } from "./native-composition"
import { Interleaved } from "./intelligent/interleaved"
import { Icon } from "../../ui/icon"
import { copyText } from "./clipboard"
import { copySources } from "./transcript-copy"
import { codeLanguage, codeLanguageLabel, highlightCode } from "./code-highlight"
import {
  detectTranscriptLinks,
  parseFileReference,
  resolveFileReference,
  safeHref,
  type FileReference,
  type ResolvedFileReference,
} from "./transcript-links"

export { safeHref } from "./transcript-links"

const Excerpt = createContext(false)

export const MarkdownClipboard = createContext<(text: string) => Promise<void>>()

export type TranscriptLinkContextValue = {
  readonly baseDirectory?: () => string | undefined
  readonly onOpenFile?: (reference: ResolvedFileReference) => void
}

export const MarkdownLinkContext = createContext<TranscriptLinkContextValue>()

async function writeClipboard(text: string, nativeCopy?: (value: string) => Promise<void>): Promise<boolean> {
  if (nativeCopy) return nativeCopy(text).then(() => true, () => false)
  return copyText(text)
}

function escapeMarkdownCell(text: string): string {
  return text.trim().replace(/\r?\n/g, "<br>").replace(/\|/g, "\\|")
}

export function tableToMarkdown(table: {
  readonly header: readonly { readonly text: string }[]
  readonly align: readonly ("left" | "center" | "right" | null)[]
  readonly rows: readonly (readonly { readonly text: string }[])[]
}): string {
  const headerCells = table.header.map((cell) => escapeMarkdownCell(cell.text))
  const alignments = table.header.map((_, index) => {
    const align = table.align[index]
    if (align === "left") return ":---"
    if (align === "center") return ":---:"
    if (align === "right") return "---:"
    return "---"
  })
  const lines = [
    `| ${headerCells.join(" | ")} |`,
    `| ${alignments.join(" | ")} |`,
    ...table.rows.map((row) => `| ${table.header.map((_, index) => escapeMarkdownCell(row[index]?.text ?? "")).join(" | ")} |`),
  ]
  return lines.join("\n")
}

function FileReferenceLink(props: { readonly reference: FileReference; readonly children: JSX.Element }): JSX.Element {
  const linkContext = useContext(MarkdownLinkContext)
  const resolved = createMemo(() => resolveFileReference(props.reference, linkContext?.baseDirectory?.()))
  return (
    <Show when={linkContext?.onOpenFile} fallback={<>{props.children}</>}>
      {(open) => (
        <button
          type="button"
          class="transcript-link transcript-link--file"
          data-file-ref={resolved().display}
          title={resolved().display}
          onClick={(event) => { event.stopPropagation(); open()(resolved()) }}
        >
          {props.children}
        </button>
      )}
    </Show>
  )
}

export function LinkifiedText(props: { readonly text: string }): JSX.Element {
  const segments = createMemo(() => detectTranscriptLinks(props.text))
  return (
    <For each={segments()}>
      {(segment) => segment.kind === "url" ? (
        <a href={segment.href} target="_blank" rel="noopener noreferrer" onClick={(event) => event.stopPropagation()}>{segment.text}</a>
      ) : segment.kind === "file" ? (
        <FileReferenceLink reference={segment.reference}>{segment.text}</FileReferenceLink>
      ) : (
        <>{segment.text}</>
      )}
    </For>
  )
}

function Inline(props: { readonly tokens: readonly Token[]; readonly plain?: boolean }): JSX.Element {
  const excerpt = useContext(Excerpt)
  const plain = () => excerpt || props.plain
  return <For each={props.tokens.map(tokenKey)}>{(key) => {
    const current = () => props.tokens[Number(key.slice(0, key.indexOf(":")))]!
    const token = current()
    const text = () => { const value = current(); return "text" in value && typeof value.text === "string" ? value.text : value.raw }
    const tokens = () => { const value = current(); return "tokens" in value ? value.tokens ?? [] : [] }
    if (token.type === "text" || token.type === "escape") return plain() ? <>{text()}</> : <LinkifiedText text={text()} />
    if (token.type === "codespan") return <code>{plain() ? text() : <LinkifiedText text={text()} />}</code>
    if (token.type === "strong") return <strong><Inline tokens={tokens()} plain={props.plain} /></strong>
    if (token.type === "em") return <em><Inline tokens={tokens()} plain={props.plain} /></em>
    if (token.type === "del") return <del><Inline tokens={tokens()} plain={props.plain} /></del>
    if (token.type === "br") return <br />
    if (token.type === "link" || token.type === "image") {
      if (excerpt) return token.type === "image" ? <>{text()}</> : <Inline tokens={tokens()} plain />
      const href = () => { const value = current(); return (value.type === "link" || value.type === "image") ? safeHref(value.href) : undefined }
      const fileRef = () => {
        const value = current()
        if (value.type !== "link" && value.type !== "image") return undefined
        return parseFileReference(value.href, true)
      }
      return (
        <Show
          when={href()}
          fallback={
            <Show when={fileRef()} fallback={<span>{token.type === "image" ? text() : current().raw}</span>}>
              {(ref) => <FileReferenceLink reference={ref()}>{token.type === "image" ? text() || ref().path : <Inline tokens={tokens()} plain />}</FileReferenceLink>}
            </Show>
          }
        >
          <a href={href()} target="_blank" rel="noopener noreferrer" onClick={(event) => event.stopPropagation()}>
            {token.type === "image" ? text() : <Inline tokens={tokens()} plain />}
          </a>
        </Show>
      )
    }
    if (token.type === "html") return <>{current().raw}</>
    return plain() ? <>{text()}</> : <LinkifiedText text={text()} />
  }}</For>
}

function MarkdownTable(props: { readonly table: () => Tokens.Table | undefined }): JSX.Element {
  const excerpt = useContext(Excerpt)
  const nativeCopy = useContext(MarkdownClipboard)
  const [result, setResult] = createSignal<{ readonly markdown: string; readonly label: string }>()
  const [copying, setCopying] = createSignal(false)
  let reset: ReturnType<typeof setTimeout> | undefined
  onCleanup(() => clearTimeout(reset))

  const markdown = createMemo(() => {
    const value = props.table()
    return value ? tableToMarkdown(value) : ""
  })

  const label = () => {
    const value = result()
    return copying() ? "Copying…" : value?.markdown === markdown() ? value.label : "Copy table"
  }

  const copyTable = async () => {
    if (copying()) return
    const text = markdown()
    setCopying(true)
    clearTimeout(reset)
    const ok = await writeClipboard(text, nativeCopy)
    setResult({ markdown: text, label: ok ? "Copied" : "Copy failed" })
    setCopying(false)
    if (ok) reset = setTimeout(() => setResult(undefined), 1600)
  }

  return (
    <div class="transcript-md__table" ref={(element) => copySources.set(element, markdown)}>
      <Show when={!excerpt}>
        <div class="transcript-md__table-head" data-copy-skip>
          <button
            type="button"
            class="transcript-md__code-button"
            data-action="copy-table"
            aria-live="polite"
            aria-busy={copying()}
            data-feedback={label() === "Copied" ? "success" : label() === "Copy failed" ? "failure" : undefined}
            aria-label={label()}
            onClick={(event) => { event.stopPropagation(); void copyTable() }}
          >
            <Icon name={label() === "Copied" ? "check" : label() === "Copy failed" ? "alert" : "copy"} size={16} />
            <span>{label()}</span>
          </button>
        </div>
      </Show>
      <div class="transcript-md__table-scroll" tabindex="0">
        <table>
          <thead>
            <tr>
              <For each={props.table()?.header.map((_: unknown, index: number) => index)}>
                {(index) => {
                  const align = () => props.table()?.align[index] ?? undefined
                  return (
                    <th data-align={align()} style={align() ? { "text-align": align() } : undefined}>
                      <Inline tokens={props.table()!.header[index]!.tokens} />
                    </th>
                  )
                }}
              </For>
            </tr>
          </thead>
          <tbody>
            <For each={props.table()?.rows.map((_: unknown, index: number) => index)}>
              {(row) => (
                <tr>
                  <For each={props.table()!.rows[row]!.map((_: unknown, index: number) => index)}>
                    {(cell) => {
                      const align = () => props.table()?.align[cell] ?? undefined
                      return (
                        <td data-align={align()} style={align() ? { "text-align": align() } : undefined}>
                          <Inline tokens={props.table()!.rows[row]![cell]!.tokens} />
                        </td>
                      )
                    }}
                  </For>
                </tr>
              )}
            </For>
          </tbody>
        </table>
      </div>
    </div>
  )
}

function Blocks(props: { readonly tokens: readonly Token[]; readonly assistant?: AnswerOrigin; readonly components?: ReadonlyMap<Token, Composition> }): JSX.Element {
  return <For each={props.tokens.map(tokenKey)}>{(key) => {
    const current = () => props.tokens[Number(key.slice(0, key.indexOf(":")))]!
    const token = current()
    const tokens = () => { const value = current(); return "tokens" in value ? value.tokens ?? [] : [] }
    const text = () => { const value = current(); return "text" in value && typeof value.text === "string" ? value.text : value.raw }
    if (token.type === "space") return null
    if (token.type === "heading") {
      const depth = () => { const value = current(); return value.type === "heading" ? value.depth : 1 }
      return <div class={`transcript-md__heading transcript-md__heading--${depth()}`} role="heading" aria-level={depth()}><Inline tokens={tokens()} /></div>
    }
    if (token.type === "paragraph") return <p><Inline tokens={tokens()} /></p>
    if (token.type === "text") return <p><Inline tokens={tokens().length ? tokens() : marked.Lexer.lexInline(text())} /></p>
    if (token.type === "hr") return <hr />
    if (token.type === "html") return <p>{current().raw}</p>
    if (token.type === "blockquote") return <blockquote><Blocks tokens={tokens()} /></blockquote>
    if (token.type === "list") {
      const list = () => { const value = current(); return value.type === "list" ? value : undefined }
      const items = <For each={list()?.items.map((_: unknown, index: number) => index)}>{(index) => {
        const item = () => list()!.items[index]!
        return <li><Show when={item().task}><input type="checkbox" disabled checked={item().checked} aria-label={item().checked ? "Completed task" : "Open task"} /></Show><Blocks tokens={item().tokens.filter((entry: Token) => entry.type !== "checkbox")} /></li>
      }}</For>
      return token.ordered ? <ol start={list()?.start || 1}>{items}</ol> : <ul>{items}</ul>
    }
    if (token.type === "table") {
      const table = () => { const value = current(); return value.type === "table" ? value as Tokens.Table : undefined }
      return <MarkdownTable table={table} />
    }
    if (token.type === "code") {
      const language = () => { const value = current(); return value.type === "code" ? value.lang : undefined }
      const record = () => props.components?.get(current())
      return <Show when={record()} fallback={<FencedCode text={text()} language={language()} />}>{value =>
        <NativeComposition value={value()} origin={props.assistant!}><FencedCode text={text()} language={language()} /></NativeComposition>}
      </Show>
    }
    return <p>{current().raw}</p>
  }}</For>
}

function tokenKey(token: Token, index: number): string {
  return `${index}:${token.type}${token.type === "list" && token.ordered ? ":ordered" : ""}`
}

export function fencedMarkdown(text: string, language?: string): string {
  const fence = "`".repeat(Math.max(3, ...Array.from(text.matchAll(/`+/g), (run) => run[0].length + 1)))
  return `${fence}${language ?? ""}\n${text}\n${fence}`
}

function FencedCode(props: { readonly text: string; readonly language?: string }) {
  const excerpt = useContext(Excerpt)
  const nativeCopy = useContext(MarkdownClipboard)
  const [wrapped, setWrapped] = createSignal(false)
  const [result, setResult] = createSignal<{ text: string; label: string }>()
  const [copying, setCopying] = createSignal(false)
  const tokens = createMemo(() => highlightCode(props.text, props.language))
  const label = () => {
    const value = result()
    return copying() ? "Copying…" : value?.text === props.text ? value.label : "Copy code"
  }
  let reset: ReturnType<typeof setTimeout> | undefined
  onCleanup(() => clearTimeout(reset))
  const copy = async () => {
    if (copying()) return
    const text = props.text
    setCopying(true)
    clearTimeout(reset)
    const ok = await writeClipboard(text, nativeCopy)
    setResult({ text, label: ok ? "Copied" : "Copy failed" })
    setCopying(false)
    if (ok) reset = setTimeout(() => setResult(undefined), 1600)
  }
  return <div class="transcript-md__code" data-language={codeLanguage(props.language) ?? "code"} ref={(element) => copySources.set(element, () => fencedMarkdown(props.text, props.language))}>
    <div class="transcript-md__code-head" data-copy-skip>
      <span class="transcript-md__code-lang"><Icon name="code" size={16} /><span>{codeLanguageLabel(props.language)}</span></span>
      <Show when={!excerpt}>
        <span class="transcript-md__code-actions">
          <button type="button" class="transcript-md__code-button" data-action="wrap" aria-label="Wrap lines" data-tooltip="Wrap lines" aria-pressed={wrapped()} onClick={(event) => { event.stopPropagation(); setWrapped(!wrapped()) }}><Icon name="wrap" size={16} /></button>
          <button type="button" class="transcript-md__code-button" data-action="copy" aria-live="polite" aria-busy={copying()} aria-label={label()} data-tooltip={label()} data-feedback={label() === "Copied" ? "success" : label() === "Copy failed" ? "failure" : undefined} onClick={(event) => { event.stopPropagation(); void copy() }}><Icon name={label() === "Copied" ? "check" : label() === "Copy failed" ? "alert" : "copy"} size={16} /></button>
        </span>
      </Show>
    </div>
    <pre tabindex="0" data-wrap={wrapped() ? "true" : undefined}><code><For each={tokens()}>{(token) => token.kind ? <span class={`code-token code-token--${token.kind}`}>{token.text}</span> : <>{token.text}</>}</For></code></pre>
  </div>
}

export function Markdown(props: { readonly text: string; readonly assistant?: AnswerOrigin; readonly streaming?: boolean }): JSX.Element {
  const compiled = createCompiled(() => props.assistant && props.text.includes("```ycoding-ui") ? props.text : undefined, () => !!props.streaming)
  const interleaved = () => {
    const value = compiled()
    return value && (value.blocks.length > 0 || (!value.legacy.length && value.segments.some(segment => segment.type === "pending"))) ? value : undefined
  }
  return <Show when={interleaved() && props.assistant} fallback={<LegacyMarkdown text={props.text} assistant={props.assistant} />}>{origin =>
    <div class="transcript-md"><Interleaved compiled={interleaved()!} origin={origin()} streaming={props.streaming} text={TextBlocks} /></div>}
  </Show>
}

function createCompiled(source: () => string | undefined, streaming: () => boolean) {
  const state: { compiler?: AtelierStream.Compiler; fed: string } = { fed: "" }
  return createMemo(() => {
    const text = source()
    if (text === undefined) return undefined
    if (!streaming()) {
      state.compiler = undefined
      return AtelierStream.compile(text)
    }
    if (!state.compiler || !text.startsWith(state.fed)) {
      state.compiler = new AtelierStream.Compiler()
      state.fed = ""
    }
    state.compiler.push(text.slice(state.fed.length))
    state.fed = text
    return state.compiler.snapshot()
  })
}

export function ExcerptMarkdown(props: { readonly text: string }): JSX.Element {
  return <Excerpt.Provider value={true}><div class="transcript-md"><TextBlocks text={props.text} /></div></Excerpt.Provider>
}

function TextBlocks(props: { readonly text: string }): JSX.Element {
  const tokens = createMemo<readonly Token[]>((previous = []) => marked.lexer(props.text).map((token, index) => previous[index]?.raw === token.raw ? previous[index] : token))
  return <Blocks tokens={tokens()} />
}

function LegacyMarkdown(props: { readonly text: string; readonly assistant?: AnswerOrigin }): JSX.Element {
  const tokens = createMemo<readonly Token[]>((previous = []) => marked.lexer(props.text).map((token, index) => previous[index]?.raw === token.raw ? previous[index] : token))
  const components = createMemo(() => {
    if (!props.assistant || !props.text.includes("```ycoding-ui")) return undefined
    const result = composition(props.text)
    const remaining = new Map(result.components.map(item => [item.id, item]))
    const blocks = new Map<Token, Composition & { readonly sourceHidden?: boolean }>()
    for (const token of tokens()) {
      if (token.type !== "code" || token.lang !== "ycoding-ui" || !token.raw.startsWith("```ycoding-ui")) continue
      const block = composition(token.raw)
      const accepted = block.components.filter(item => remaining.delete(item.id))
      const sourceHidden = /"v"\s*:\s*2\b/.test(token.raw)
      if (sourceHidden && !accepted.length) {
        const fault = AtelierStream.compile(token.raw).issues[0]
        if (fault) blocks.set(token, { components: [], issue: fault.code === "partial" ? interruptedUpdate : AtelierSpec.messages[fault.code], sourceHidden })
        continue
      }
      const issue = block.issue ?? (accepted.length !== block.components.length ? result.issue : undefined)
      if (accepted.length || issue) blocks.set(token, { components: accepted, issue, sourceHidden })
    }
    return blocks
  })
  return <div class="transcript-md"><Blocks tokens={tokens()} assistant={props.assistant} components={components()} /></div>
}
