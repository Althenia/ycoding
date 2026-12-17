import { For, Show, createEffect, createMemo, createSignal, onCleanup, type JSX } from "solid-js"
import { useLocation, useNavigate } from "@tanstack/solid-router"
import { Link } from "./link"
import { DOC_INDEX, DOC_PAGES, docsByGroup, findDocPage, sectionId } from "../content/docs/registry"
import { searchDocs } from "../content/docs/search"
import type { DocBlock, DocPage, DocSection } from "../content/docs/types"
import { Modal } from "./modal"
import { Icon } from "./icon"
import { inlineSegments } from "../content/docs/inline"

function DocsNav(props: { readonly onNavigate?: () => void }): JSX.Element {
  const groups = docsByGroup()
  const current = useLocation({ select: (location) => location.pathname })
  return (
    <nav class="docs-nav" aria-label="Documentation">
      <For each={groups}>
        {(group) => (
          <div class="docs-nav__group" data-doc-group={docGroupID(group.group)}>
            <p class="docs-nav__title">{docGroupLabel(group.group)}</p>
            <For each={group.pages}>
              {(page) => (
                <Link
                  to={`/docs/${page.slug}`}
                  class={`docs-nav__link${current() === `/docs/${page.slug}` ? " docs-nav__link--active" : ""}`}
                  ariaCurrent={current() === `/docs/${page.slug}` ? "page" : undefined}
                  onClick={props.onNavigate}
                >
                  {page.title}
                </Link>
              )}
            </For>
          </div>
        )}
      </For>
    </nav>
  )
}

/**
 * A terminal plate with a label and a copy control.
 *
 * The body scrolls horizontally instead of wrapping, so a long command stays one
 * readable line, and the copy control sits in a 44px header row on the plate.
 */
export function CodeBlock(props: {
  readonly code: string
  readonly language: string
  readonly label?: string
  readonly class?: string
}): JSX.Element {
  const [copied, setCopied] = createSignal(false)
  let timer: ReturnType<typeof setTimeout> | undefined
  onCleanup(() => clearTimeout(timer))
  const name = () => props.label ?? props.language
  return (
    <figure class={`code-block${props.class ? ` ${props.class}` : ""}`}>
      <figcaption class="code-block__head">
        <span class="code-block__label">{name()}</span>
        <button
          type="button"
          class="button button--ghost button--small code-block__copy"
          aria-label={copied() ? "Copied" : `Copy ${name()} block`}
          data-feedback={copied() ? "success" : undefined}
          onClick={() => {
            void navigator.clipboard?.writeText(props.code)
            setCopied(true)
            clearTimeout(timer)
            timer = setTimeout(() => setCopied(false), 1_500)
          }}
        >
          <Icon name={copied() ? "check" : "copy"} size={16} />
          <span>{copied() ? "Copied" : "Copy"}</span>
        </button>
      </figcaption>
      <pre tabindex="0">
        <code>{props.code}</code>
      </pre>
    </figure>
  )
}

/** Documentation text with its backtick spans rendered as inline code. */
function Inline(props: { readonly text: string }): JSX.Element {
  return (
    <For each={inlineSegments(props.text)}>
      {(segment) => (segment.code ? <code class="inline-code">{segment.text}</code> : segment.strong ? <strong>{segment.text}</strong> : segment.text)}
    </For>
  )
}

function Block(props: { readonly block: DocBlock }): JSX.Element {
  const block = props.block
  switch (block.kind) {
    case "paragraph":
      return <p class="prose"><Inline text={block.text} /></p>
    case "code":
      return <CodeBlock code={block.code} language={block.language} label={block.label} />
    case "list":
      return block.ordered ? (
        <ol class="prose">
          <For each={block.items}>{(item) => <li><Inline text={item} /></li>}</For>
        </ol>
      ) : (
        <ul class="prose">
          <For each={block.items}>{(item) => <li><Inline text={item} /></li>}</For>
        </ul>
      )
    case "steps":
      return (
        <ol class="steps">
          <For each={block.items}>
            {(item) => (
              <li class="steps__item">
                <div>
                  <p class="steps__title"><Inline text={item.title} /></p>
                  <p class="steps__text"><Inline text={item.text} /></p>
                </div>
              </li>
            )}
          </For>
        </ol>
      )
    case "callout":
      return (
        <aside class={`callout callout--${block.tone}`}>
          <p class="callout__title"><Inline text={block.title} /></p>
          <p><Inline text={block.text} /></p>
        </aside>
      )
    case "table":
      return (
        <div class="table-scroll" tabindex="0">
          <table class="doc-table">
            <thead>
              <tr>
                <For each={block.head}>{(cell) => <th scope="col"><Inline text={cell} /></th>}</For>
              </tr>
            </thead>
            <tbody>
              <For each={block.rows}>
                {(row) => (
                  <tr>
                    <For each={row}>{(cell) => <td><Inline text={cell} /></td>}</For>
                  </tr>
                )}
              </For>
            </tbody>
          </table>
        </div>
      )
    case "cards":
      return (
        <ul class="card-grid">
          <For each={block.items}>
            {(item) => (
              <li class="card">
                <Link to={item.href} class="card__link">
                  <span class="card__title">{item.title}</span>
                  <span class="card__text"><Inline text={item.text} /></span>
                </Link>
              </li>
            )}
          </For>
        </ul>
      )
    case "related":
      return (
        <ul class="related">
          <For each={block.slugs}>
            {(slug) => {
              const page = findDocPage(slug)
              return (
                <Show when={page}>
                  <li>
                    <Link to={`/docs/${slug}`}>{page!.title}</Link>
                  </li>
                </Show>
              )
            }}
          </For>
        </ul>
      )
    default:
      return null
  }
}

function Section(props: { readonly page: DocPage; readonly section: DocSection; readonly index: number }): JSX.Element {
  return (
    <section class="doc-section motion-reveal">
      <h2 id={sectionId(props.page, props.index)}>{props.section.heading}</h2>
      <For each={props.section.blocks}>{(block) => <Block block={block} />}</For>
    </section>
  )
}

function Breadcrumbs(props: { readonly page: DocPage; readonly label: string; readonly class?: string }): JSX.Element {
  // The surface already names itself in the bar title, so the crumb only repeats the
  // page title when it adds information.
  const showTitle = () => props.page.title !== props.label
  return (
    <nav class={`breadcrumbs${props.class ? ` ${props.class}` : ""}`} aria-label="Breadcrumb">
      <Link to="/docs">{props.label}</Link>
      <Show when={showTitle()}>
        <span aria-hidden="true">/</span>
        <span>{props.page.title}</span>
      </Show>
    </nav>
  )
}

function SearchMatch(props: { readonly text: string; readonly query: string }): JSX.Element {
  const term = () => props.query.trim()
  const start = () => props.text.toLowerCase().indexOf(term().toLowerCase())
  const end = () => start() + term().length
  return <Show when={term() && start() >= 0} fallback={props.text}>
    {props.text.slice(0, start())}<mark>{props.text.slice(start(), end())}</mark>{props.text.slice(end())}
  </Show>
}

export function DocsSearch(props: { readonly onNavigate?: () => void }): JSX.Element {
  const [open, setOpen] = createSignal(false)
  const [closing, setClosing] = createSignal(false)
  const [generation, setGeneration] = createSignal(1)
  const [query, setQuery] = createSignal("")
  const [active, setActive] = createSignal(0)
  const [navigationError, setNavigationError] = createSignal("")
  const navigate = useNavigate()
  let trigger: HTMLButtonElement | undefined
  let requestClose: (() => void) | undefined
  const hits = createMemo(() => searchDocs(query(), 8))
  const optionId = (index: number) => `docs-search-option-${index}`
  createEffect(() => {
    const id = hits()[active()] ? optionId(active()) : undefined
    if (open() && id) document.getElementById(id)?.scrollIntoView({ block: "nearest" })
  })
  const openSearch = () => {
    if (closing()) setGeneration((current) => current + 1)
    setOpen(true)
    setClosing(false)
  }

  const ownsShortcut = () => {
    const openDialogs = document.querySelectorAll("dialog[open]")
    const activeDialog = openDialogs.item(openDialogs.length - 1)
    return activeDialog === trigger?.closest("dialog[open]")
  }

  const keydown = (event: KeyboardEvent) => {
    const target = event.target
    const typing =
      target instanceof HTMLElement &&
      (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable)
    if (event.key === "Escape" && open()) {
      event.preventDefault()
      requestClose?.()
      return
    }
    if ((event.key === "k" && (event.metaKey || event.ctrlKey)) || (event.key === "/" && !typing)) {
      if (!ownsShortcut()) return
      event.preventDefault()
      openSearch()
      return
    }
    if (!open() || event.target !== document.getElementById("docs-search-field")) return
    if (event.key === "ArrowDown") {
      event.preventDefault()
      setActive((current) => Math.min(current + 1, Math.max(hits().length - 1, 0)))
      return
    }
    if (event.key === "ArrowUp") {
      event.preventDefault()
      setActive((current) => Math.max(current - 1, 0))
      return
    }
    if (event.key === "Enter") {
      const hit = hits()[active()]
      if (!hit) return
      event.preventDefault()
      navigateTo(hit)
    }
  }

  const navigateTo = (hit: ReturnType<typeof searchDocs>[number]) => {
    setNavigationError("")
    navigate({ to: `/docs/${hit.page.slug}`, hash: hit.matchedHeading ? anchorFor(hit.matchedHeading) : undefined }).then(
      () => { setOpen(false); props.onNavigate?.() },
      (cause: unknown) => { setNavigationError(cause instanceof Error ? cause.message : "The documentation page could not be opened. Try again.") },
    )
  }

  window.addEventListener("keydown", keydown)
  onCleanup(() => window.removeEventListener("keydown", keydown))

  return (
    <>
      <button
        ref={trigger}
        type="button"
        class="docs-search-trigger"
        aria-label="Search docs"
        aria-haspopup="dialog"
        aria-expanded={open()}
        onClick={openSearch}
      >
        <Icon name="search" size={16} />
        <span>Search docs</span>
        <kbd>/</kbd>
      </button>
      <Show when={open() || closing()}>
        <Show when={generation()} keyed>{(current) => <Modal class="overlay--dialog overlay--docs-search" label="Search docs" returnFocus={trigger!}
          requestClose={(close) => { requestClose = close }} onDismiss={() => { setClosing(true); setOpen(false) }}
          onClose={() => { if (generation() === current) setClosing(false) }} header={
            <label class="docs-search__field" for="docs-search-field">
              <Icon name="search" size={16} />
              <span class="visually-hidden">Search documentation</span>
              <input
                class="input"
                id="docs-search-field"
                type="search"
                placeholder="Search documentation"
                aria-controls={hits().length ? "docs-search-results" : undefined}
                aria-activedescendant={hits()[active()] ? optionId(active()) : undefined}
                autofocus
                value={query()}
                onInput={(event) => {
                  setQuery(event.currentTarget.value)
                  setActive(0)
                }}
              />
            </label>
          }>
          <div class="pane docs-search-pane">
            <Show when={navigationError()}><p class="search__empty" role="alert">{navigationError()}</p></Show>
            <Show
              when={hits().length > 0}
              fallback={
                <div class="search__suggestions">
                  <Icon name="search" size={24} />
                  <p role="status">{query().trim() ? `No results for “${query().trim()}”` : "Type to search the documentation."}</p>
                  <p>Explore these topics</p>
                  <div>
                    <For each={DOC_PAGES.slice(0, 4)}>
                      {(page) => <Link class="button button--secondary" to={`/docs/${page.slug}`} onClick={() => { setOpen(false); props.onNavigate?.() }}>{page.title}</Link>}
                    </For>
                  </div>
                </div>
              }
            >
              <ul class="search__results" id="docs-search-results" role="listbox" aria-label="Search results">
                <For each={hits()}>
                  {(hit, index) => (
                    <li>
                      <button
                        type="button"
                        id={optionId(index())}
                        role="option"
                        aria-selected={index() === active()}
                        class={`search__result${index() === active() ? " search__result--active" : ""}`}
                        onClick={() => navigateTo(hit)}
                      >
                        <span class="search__result-heading"><Icon name="file" size={16} /><span class="search__result-title"><SearchMatch text={hit.page.title} query={query()} /></span><span class="search__result-group">{docGroupLabel(hit.page.group)}</span></span>
                        <span class="search__result-text"><SearchMatch text={hit.matchedHeading ?? hit.page.description} query={query()} /></span>
                      </button>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
            <footer class="docs-search__footer">↑↓ navigate · ↵ open · Esc close<span role="status">{hits().length} shown</span></footer>
          </div>
        </Modal>}</Show>
      </Show>
    </>
  )
}

function anchorFor(heading: string): string {
  return heading
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
}

export function DocsShell(props: {
  readonly page: DocPage
  readonly crumbLabel: string
  readonly navLabel: string
  readonly children: JSX.Element
  readonly rail?: JSX.Element
  readonly class?: "docs--article" | "docs--changelog" | "docs--index"
}): JSX.Element {
  const [navOpen, setNavOpen] = createSignal(false)
  let navTrigger: HTMLButtonElement | undefined
  const [contentsOpen, setContentsOpen] = createSignal(false)
  let contentsTrigger: HTMLButtonElement | undefined
  let closeContents: (() => void) | undefined
  // A surface without sections has nothing to put on this page, so it renders no
  // rail instead of an empty one.
  const showToc = () => props.class !== "docs--index" && props.page.sections.length > 0
  createEffect(() => {
    if (!showToc()) return
    const article = document.querySelector(".docs-article")
    if (!(article instanceof HTMLElement)) return
    const headings = article.querySelectorAll<HTMLElement>(".doc-section > h2[id]")
    const list = document.querySelector<HTMLElement>(".docs-toc__list")
    const links = list?.querySelectorAll<HTMLAnchorElement>("a")
    if (!list || !links) return
    if (typeof IntersectionObserver === "undefined") return
    const observer = new IntersectionObserver(() => {
      const active = [...headings].filter((heading) => heading.getBoundingClientRect().top <= innerHeight * 0.25).at(-1) ?? headings.item(0)
      if (!(active instanceof HTMLElement)) return
      links.forEach((link) => {
        const selected = link.hash === `#${active.id}`
        if (selected) link.setAttribute("aria-current", "location")
        else link.removeAttribute("aria-current")
        if (selected) list.style.setProperty("--toc-offset", `${link.offsetTop}px`)
      })
      list.classList.add("docs-toc__list--active")
    }, { rootMargin: "-12% 0px -72% 0px" })
    headings.forEach((heading) => observer.observe(heading))
    onCleanup(() => observer.disconnect())
  })
  return (
    <div class={`docs${props.class ? ` ${props.class}` : ""}`}>
      <div class="container docs-shell">
        <div class="docs-shell__nav">
          <Show when={props.rail} fallback={<DocsNav />}>
            {props.rail}
          </Show>
        </div>
        <article class="docs-article">
          <Show when={props.class !== "docs--index"}>
            <button
              ref={navTrigger}
              type="button"
              class="docs-bar__nav-toggle"
              aria-label={props.navLabel}
              aria-haspopup="dialog"
              aria-expanded={navOpen()}
              onClick={() => setNavOpen(true)}
            >
              <Icon name="menu" size={20} />
              <span>{props.navLabel}</span>
            </button>
          </Show>
          <Breadcrumbs page={props.page} label={props.crumbLabel} class="breadcrumbs--article" />
          <Show when={showToc()}><button ref={contentsTrigger} type="button" class="docs-bar__toc-toggle" aria-haspopup="dialog" aria-expanded={contentsOpen()} onClick={() => setContentsOpen(true)}><Icon name="list" size={16} />On this page</button></Show>
          <h1>{props.page.title}</h1>
          <p class="docs-article__lede"><Inline text={props.page.description} /></p>
          {props.children}
        </article>
        <Show when={showToc()}>
          <div class="docs-shell__toc">
            <nav class="docs-toc" aria-label="On this page">
              <p class="docs-toc__title">On this page</p>
              <div class="docs-toc__list">
                <For each={props.page.sections}>
                  {(section, index) => <a href={`#${sectionId(props.page, index())}`}>{section.heading}</a>}
                </For>
              </div>
            </nav>
          </div>
        </Show>
      </div>
      <Show when={navOpen()}>
        <Modal class="overlay--sheet overlay--docs-nav" label={props.navLabel} returnFocus={navTrigger!} onClose={() => setNavOpen(false)}>
          <div class="pane">
            <Show when={props.rail} fallback={<DocsNav onNavigate={() => setNavOpen(false)} />}>
              {props.rail}
            </Show>
          </div>
        </Modal>
      </Show>
      <Show when={contentsOpen()}><Modal class="overlay--sheet overlay--docs-toc" label="On this page" returnFocus={contentsTrigger!} requestClose={(close) => { closeContents = close }} onClose={() => setContentsOpen(false)}><nav class="pane docs-toc__sheet" aria-label="Article contents"><For each={props.page.sections}>{(section, index) => <a href={`#${sectionId(props.page, index())}`} onClick={() => closeContents?.()}>{section.heading}</a>}</For></nav></Modal></Show>
    </div>
  )
}

const topicIcons = { "Get started": "terminal", Use: "sessions", Configuration: "settings", Help: "chat" } as const

export function DocsIndexPage(): JSX.Element {
  return (
    <DocsShell page={DOC_INDEX} crumbLabel="Docs" navLabel="Docs menu" class="docs--index">
      <div class="docs-topic-index">
        <For each={docsByGroup()}>
          {(group) => (
            <section class="doc-section motion-reveal" data-doc-group={docGroupID(group.group)}>
              <h2><span class="docs-topic-index__label">{docGroupLabel(group.group)}</span><span class="docs-topic-index__count">{group.pages.length} topics</span></h2>
              <ul class="card-grid">
                <For each={group.pages}>
                  {(page) => (
                    <li class="card motion-reveal">
                      <Link to={`/docs/${page.slug}`} class="card__link">
                        <span class="topic-heading"><Icon name={topicIcons[page.group]} size={20} /><span>{page.slug}</span></span>
                        <span class="card__title">{page.title}</span>
                        <span class="card__text"><Inline text={page.description} /></span>
                      </Link>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          )}
        </For>
      </div>
    </DocsShell>
  )
}

function docGroupID(group: string): string {
  return group.toLowerCase().replaceAll(" ", "-")
}

function docGroupLabel(group: string): string {
  if (group === "Get started") return "Getting started"
  return group === "Use" ? "Usage" : group
}

export function DocsPage(props: { readonly slug: string }): JSX.Element {
  const page = () => findDocPage(props.slug)
  const position = () => DOC_PAGES.findIndex(item => item.slug === props.slug)
  return (
    <Show when={page()} fallback={<DocsNotFound />}>
      <DocsShell page={page()!} crumbLabel="Docs" navLabel="Docs menu" class="docs--article">
        <div classList={{ "docs-install": props.slug === "installation" }}>
          <Show when={props.slug === "installation"}>
            <nav aria-label="Installation steps" class="docs-install__links">
              <For each={page()!.sections}>
                {(section, index) => <a href={`#${sectionId(page()!, index())}`}>{section.heading}</a>}
              </For>
            </nav>
          </Show>
          <For each={page()!.sections}>
            {(section, index) => <Section page={page()!} section={section} index={index()} />}
          </For>
        </div>
        <nav class="topic-pagination" aria-label="Adjacent topics">
          <Show when={DOC_PAGES[position() - 1]}>{previous => <Link to={`/docs/${previous().slug}`}><span>← Previous</span>{previous().title}</Link>}</Show>
          <Show when={DOC_PAGES[position() + 1]}>{next => <Link to={`/docs/${next().slug}`}><span>Next →</span>{next().title}</Link>}</Show>
        </nav>
      </DocsShell>
    </Show>
  )
}

function DocsNotFound(): JSX.Element {
  return (
    <DocsShell
      page={{ ...DOC_INDEX, title: "Page not found", description: "That documentation page is not published." }}
      crumbLabel="Docs"
      navLabel="Docs menu"
    >
      <p class="prose">The requested documentation page is not part of the published documentation.</p>
      <ul class="related">
        <li>
          <Link to="/docs">Documentation index</Link>
        </li>
        <For each={DOC_PAGES.slice(0, 4)}>
          {(entry) => (
            <li>
              <Link to={`/docs/${entry.slug}`}>{entry.title}</Link>
            </li>
          )}
        </For>
      </ul>
    </DocsShell>
  )
}

/** Scrolls to a documentation anchor after navigation. */
export function useDocAnchor(hash: () => string) {
  createEffect(() => {
    const id = hash()
    if (id.length === 0) return
    const element = document.getElementById(id)
    if (element) element.scrollIntoView({ block: "start" })
  })
}
