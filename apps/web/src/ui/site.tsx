import { For, Show, createEffect, createSignal, onCleanup, type JSX } from "solid-js"
import { useLocation, useNavigate } from "@tanstack/solid-router"
import { Link } from "./link"
import { SITE } from "../content/site"
import { REMOTE_ROOT } from "../routes"
import { useTheme } from "../theme/theme-store"
import { themePreferenceLabel } from "../theme/theme"
import { shouldShowOfflineNotice, useOnlineStatus } from "./online"
import { Modal } from "./modal"
import { Icon } from "./icon"
import { ExampleBoard } from "./example-board"
import { CodeBlock, DocsSearch } from "./docs"

export function BrandMark(props: { readonly compact?: boolean }): JSX.Element {
  return (
    <>
      <span class="brand__mark">
        <img src="/brand/ycoding-mark.svg" alt="" width="28" height="28" />
      </span>
      <span class="brand__text">
        <span class="brand__name">{SITE.productName}</span>
        <Show when={!props.compact}>
          <span class="brand__descriptor">{SITE.descriptor}</span>
        </Show>
      </span>
    </>
  )
}

export function ThemeToggle(): JSX.Element {
  const theme = useTheme()
  const label = () => `Theme: ${themePreferenceLabel(theme.preference())}. Switch theme.`
  const icon = () => (theme.preference() === "system" ? "monitor" : theme.resolved() === "dark" ? "moon" : "sun")
  return (
    <button
      type="button"
      class="button button--ghost button--icon"
      aria-label={label()}
      data-tooltip={label()}
      onClick={() => theme.cycle()}
    >
      <Icon name={icon()} />
    </button>
  )
}

function OfflineBanner(): JSX.Element {
  const online = useOnlineStatus()
  return (
    <Show when={shouldShowOfflineNotice(online())}>
      <div class="offline-banner" role="status">
        <Icon name="alert" size={16} />
        <span>You are offline. Documentation already loaded stays readable; remote controls need a live connection.</span>
      </div>
    </Show>
  )
}

export function MarketingLayout(props: { readonly children: JSX.Element }): JSX.Element {
  const [open, setOpen] = createSignal(false)
  let menuTrigger: HTMLButtonElement | undefined
  const pathname = useLocation({ select: (location) => location.pathname })
  createEffect(() => {
    pathname()
    const root = document.querySelector(".marketing > main")
    if (!(root instanceof HTMLElement)) return
    const observer = typeof IntersectionObserver === "undefined" ? undefined : new IntersectionObserver((entries) => {
      entries.forEach((entry) => {
        if (!entry.isIntersecting || !(entry.target instanceof HTMLElement)) return
        entry.target.classList.add("motion-reveal--visible")
        observer?.unobserve(entry.target)
      })
    }, { rootMargin: "0px 0px -8% 0px" })
    const observe = () => root.querySelectorAll<HTMLElement>(".motion-reveal:not(.motion-reveal--visible)").forEach((target) => {
      if (observer) observer.observe(target)
      else target.classList.add("motion-reveal--visible")
    })
    observe()
    const changes = new MutationObserver(observe)
    changes.observe(root, { childList: true, subtree: true })
    onCleanup(() => {
      observer?.disconnect()
      changes.disconnect()
    })
  })
  createEffect(() => {
    pathname()
    const root = document.querySelector(".marketing > main")
    if (!(root instanceof HTMLElement)) return
    root.classList.remove("public-page-entry")
    requestAnimationFrame(() => root.classList.add("public-page-entry"))
  })
  const installing = () => pathname() === "/docs/installation"
  const inDocs = () => pathname().startsWith("/docs") && !installing()
  const inChangelog = () => pathname().startsWith("/changelog")
  return (
    <div class="marketing">
      <a class="skip-link" href="#main">
        Skip to content
      </a>
      <OfflineBanner />
      <header class="app-header">
        <div class="container app-header__inner">
          <Link to="/" class="brand">
            <BrandMark compact />
          </Link>
          <nav class="nav" aria-label="Primary">
            <Link to="/" class={`nav__link${pathname() === "/" ? " nav__link--active" : ""}`} ariaCurrent={pathname() === "/" ? "page" : undefined}>
              Home
            </Link>
            <Link to="/docs" class={`nav__link${inDocs() ? " nav__link--active" : ""}`} ariaCurrent={inDocs() ? "page" : undefined}>
              Docs
            </Link>
            <Link to="/docs/installation" class={`nav__link${installing() ? " nav__link--active" : ""}`} ariaCurrent={installing() ? "page" : undefined}>
              Install
            </Link>
            <Link to="/changelog" class={`nav__link${inChangelog() ? " nav__link--active" : ""}`} ariaCurrent={inChangelog() ? "page" : undefined}>
              Changelog
            </Link>
          </nav>
          <div class="app-header__end">
            <span class="app-header__docs-search"><DocsSearch /></span>
            <span class="app-header__theme">
              <ThemeToggle />
            </span>
            <span class="app-header__cta">
              <a href={REMOTE_ROOT} class="button button--primary">
                Open workspace
                <Icon name="chevron-right" size={16} />
              </a>
            </span>
            <button
              ref={menuTrigger}
              type="button"
              class="button button--ghost button--icon app-header__menu"
              aria-label="Navigation"
              aria-expanded={open()}
              aria-haspopup="dialog"
              onClick={() => setOpen(true)}
            >
              <Icon name="menu" />
            </button>
          </div>
        </div>
      </header>

      <Show when={open()}>
        <Modal
          class="overlay--sheet overlay--primary-nav"
          label="Navigation"
          returnFocus={menuTrigger!}
          header={
            <Link to="/" class="primary-nav__brand" onClick={() => setOpen(false)}>
              <BrandMark compact />
            </Link>
          }
          onClose={() => setOpen(false)}
        >
          <div class="primary-nav pane">
            <nav class="docs-nav primary-nav__routes" aria-label="Site">
              <Link to="/" class={`docs-nav__link${pathname() === "/" ? " docs-nav__link--active" : ""}`} ariaCurrent={pathname() === "/" ? "page" : undefined} onClick={() => setOpen(false)}>
                Home
              </Link>
              <Link to="/docs" class={`docs-nav__link${inDocs() ? " docs-nav__link--active" : ""}`} ariaCurrent={inDocs() ? "page" : undefined} onClick={() => setOpen(false)}>
                Docs
              </Link>
              <Link to="/docs/installation" class={`docs-nav__link${installing() ? " docs-nav__link--active" : ""}`} ariaCurrent={installing() ? "page" : undefined} onClick={() => setOpen(false)}>
                Install
              </Link>
              <Link to="/changelog" class={`docs-nav__link${inChangelog() ? " docs-nav__link--active" : ""}`} ariaCurrent={inChangelog() ? "page" : undefined} onClick={() => setOpen(false)}>
                Changelog
              </Link>
            </nav>
            <nav class="primary-nav__aux" aria-label="Additional navigation">
              <a href={REMOTE_ROOT} class="docs-nav__link">
                Remote workspace
              </a>
              <a class="docs-nav__link" href={SITE.repositoryURL} rel="noreferrer noopener" target="_blank">
                GitHub
              </a>
            </nav>
            <div class="primary-nav__actions">
              <a href={REMOTE_ROOT} class="button button--primary">
                Open workspace
                <Icon name="chevron-right" size={16} />
              </a>
              <DocsSearch onNavigate={() => setOpen(false)} />
            </div>
          </div>
        </Modal>
      </Show>

      <main id="main" tabindex="-1">
        {props.children}
      </main>

      <footer class="site-footer">
        <div class="container">
          <div class="footer">
            <div class="footer__brand">
              <Link to="/" class="brand">
                <BrandMark compact />
              </Link>
              <p>AGPL-3.0 licensed.</p>
            </div>
            <nav class="footer__columns" aria-label="Footer">
              <For each={SITE.footerColumns}>
                {(column) => (
                  <div class="footer__column">
                    <p class="footer__title">{column.title}</p>
                    <For each={column.links}>
                      {(link) =>
                        link.href.startsWith("http") ? (
                          <a href={link.href} rel="noreferrer noopener" target="_blank">
                            {link.label}
                          </a>
                        ) : link.href === REMOTE_ROOT ? (
                          <a href={link.href}>{link.label}</a>
                        ) : (
                          <Link to={link.href}>{link.label}</Link>
                        )
                      }
                    </For>
                  </div>
                )}
              </For>
            </nav>
          </div>
        </div>
      </footer>
    </div>
  )
}

export function LandingPage(): JSX.Element {
  const navigate = useNavigate()
  return (
    <>
      <section class="hero hero--compact">
        <div class="container hero__content">
          <div class="hero__intro">
            <p class="hero__eyebrow enter">Terminal-first coding agent</p>
            <h1 class="hero__headline enter">{SITE.hero.headline}</h1>
            <p class="hero__support enter enter-1">{SITE.hero.support}</p>
            <div class="hero__actions enter enter-2">
              <button
                type="button"
                class="button button--primary button--large"
                onClick={() => navigate({ to: SITE.hero.primaryAction.href })}
              >
                {SITE.hero.primaryAction.label}
              </button>
              <For each={SITE.hero.workspaceActions}>
                {(action) => <a href={action.href} class="button button--secondary button--large">{action.label}</a>}
              </For>
            </div>
            <div class="hero__install">
              <CodeBlock code={SITE.installing.command} language="shell" label="Install command" class="enter enter-3" />
              <p class="hero__platforms">{SITE.installing.platforms.join(" · ")}</p>
            </div>
          </div>
          <ExampleBoard />
        </div>
      </section>

      <section class="section features" aria-label="Capabilities">
        <div class="container">
          <div class="features__grid">
            <For each={SITE.features}>
              {(feature, index) => (
                <article class="feature motion-reveal">
                  <div class="feature__heading">
                    <span class="feature__icon"><Icon name={feature.icon} size={20} /></span>
                    <span aria-hidden="true">{String(index() + 1).padStart(2, "0")} / {feature.label}</span>
                  </div>
                  <h2 class="feature__title">{feature.title}</h2>
                  <p class="feature__text">{feature.text}</p>
                </article>
              )}
            </For>
          </div>
        </div>
      </section>

    </>
  )
}

export function NotFoundPage(): JSX.Element {
  return (
    <div class="not-found">
      <div class="not-found__card">
        <div class="not-found__icon">
          <Icon name="search" size={28} />
        </div>
        <h1>Page not found</h1>
        <p class="prose">The requested page does not exist or may have moved into the documentation.</p>
        <div class="not-found__actions">
          <Link to="/docs" class="button button--primary">
            Browse documentation
          </Link>
          <Link to="/" class="button button--secondary">
            Go home
          </Link>
        </div>
        <a href={REMOTE_ROOT} class="text-link not-found__workspace">
          <Icon name="terminal" size={16} />
          Open workspace
        </a>
      </div>
    </div>
  )
}
