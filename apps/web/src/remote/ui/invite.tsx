import { For, Show, createSignal, onCleanup, onMount, type JSX } from "solid-js"
import { Link } from "../../ui/link"
import { Icon } from "../../ui/icon"
import { BrandMark, ThemeToggle } from "../../ui/site"
import { REMOTE_INVITE_PATH, REMOTE_ROOT } from "../../routes"
import { createInviteHttp } from "../http"
import {
  formatAccessKey,
  inviteDetails,
  inviteLandingView,
  inviteOutcomePhase,
  takeInviteToken,
  type InvitePhase,
} from "../invite"
import "./invite.css"

export function InvitePage(): JSX.Element {
  const clearFragment = () => {
    window.history.replaceState(window.history.state, "", REMOTE_INVITE_PATH + window.location.search)
  }
  let token = takeInviteToken(window.location.hash, clearFragment)
  let revision = 0
  onCleanup(() => { revision++; token = undefined })
  const [phase, setPhase] = createSignal<InvitePhase>(token ? "ready" : "invalid")
  const [key, setKey] = createSignal("")
  const [copyStatus, setCopyStatus] = createSignal("")
  onMount(() => {
    const onHashChange = () => {
      if (!window.location.hash) return
      revision++
      token = takeInviteToken(window.location.hash, clearFragment)
      setKey("")
      setCopyStatus("")
      setPhase(token ? "ready" : "invalid")
    }
    window.addEventListener("hashchange", onHashChange)
    onCleanup(() => window.removeEventListener("hashchange", onHashChange))
  })
  const details = inviteDetails(window.location.origin, REMOTE_ROOT)
  const view = () => inviteLandingView(phase())
  const accept = async () => {
    if (!token || !view().canAccept) return
    const request = revision
    setPhase("accepting")
    const result = await createInviteHttp().redeem(token)
    if (request !== revision) return
    if (!result.ok) {
      const nextPhase = inviteOutcomePhase(result.status)
      if (nextPhase !== "error") token = undefined
      setPhase(nextPhase)
      return
    }
    setKey(formatAccessKey(result.value.accessKey))
    token = undefined
    setPhase("revealed")
  }
  const decline = () => {
    if (!view().canDecline) return
    token = undefined
    setPhase("declined")
  }
  return (
    <main id="remote-main" class="sign-in desk">
      <header class="sign-in__bar">
        <Link to="/" reloadDocument referrerPolicy="no-referrer" class="brand" data-tooltip="YCoding home"><BrandMark compact /></Link>
        <ThemeToggle />
      </header>
      <div class="invite-stage" data-invite-stage>
        <div class="invite-head">
          <p class="sign-in__kicker">Access &amp; navigation</p>
          <p class="invite-head__title">Workspace invitation</p>
        </div>
        <section class="sign-in__panel" data-invite-card aria-labelledby="invite-card-title">
          <img src="/brand/ycoding-mark.svg" alt="" width="48" height="48" />
          <div class="sign-in__head">
            <h1 id="invite-card-title" class="sign-in__title">{view().title}</h1>
            <Show when={view().showDetails}><p class="sign-in__lede">{details[0]!.value} invited you. Accept to create your remote account and its access key.</p></Show>
          </div>
          <Show when={view().showDetails}>
            <details class="invite__more"><summary>More</summary>
            <dl class="invite__details">
              <For each={details}>{(entry) => (
                <div class="invite__detail">
                  <dt>{entry.label}</dt>
                  <dd>{entry.value}</dd>
                </div>
              )}</For>
            </dl>
            <p class="invite__note">Accepting replaces any active browser session on this origin. Confirm the issuer above before continuing.</p>
            </details>
          </Show>
          <Show when={phase() === "declined" ? view().message : undefined}>{(message) => (
            <p class="invite__status" role="status">{message()}</p>
          )}</Show>
          <Show when={phase() !== "declined" ? view().message : undefined}>{(message) => (
            <p class="sign-in__error" role="alert"><Icon name="alert" size={16} /><span>{message()}</span></p>
          )}</Show>
          <Show when={phase() === "invalid"}>
            <p class="invite__note">Expired, used, or malformed links cannot be verified before acceptance.</p>
          </Show>
          <Show when={view().canAccept || phase() === "accepting"}>
            <div class="invite__actions">
              <button class="button button--primary sign-in__provider" type="button" disabled={phase() === "accepting"}
                onClick={() => void accept()}>{phase() === "accepting" ? "Accepting…" : "Accept invitation"}</button>
              <button class="button button--ghost invite__decline" type="button" disabled={phase() === "accepting"}
                onClick={decline}>Decline</button>
            </div>
          </Show>
          <Show when={view().showKey}>
            <div class="field invite__key-field">
              <label class="field__label" for="new-access-key">Access key</label>
              <input id="new-access-key" class="input" value={key()} readOnly autocomplete="off" spellcheck={false} />
              <p class="field__hint">Use this key to sign in on your other devices. It is shown only once. Store it somewhere safe.</p>
            </div>
            <div class="invite__key-actions">
              <button type="button" class="button button--secondary" onClick={() => {
                const clipboard = navigator.clipboard
                if (!clipboard) { setCopyStatus("Copy unavailable"); return }
                const request = revision
                void clipboard.writeText(key()).then(
                  () => { if (request === revision) setCopyStatus("Copied") },
                  () => { if (request === revision) setCopyStatus("Copy unavailable") },
                )
              }}>Copy</button>
              <Show when={copyStatus()}><p role="status" class="field__hint">{copyStatus()}</p></Show>
            </div>
            <button type="button" class="button button--primary sign-in__provider" onClick={() => window.location.assign(REMOTE_ROOT)}>Continue</button>
          </Show>
          <Show when={view().showSignIn}>
            <Link to="/remote" reloadDocument referrerPolicy="no-referrer" class="text-link">Sign in with an access key</Link>
          </Show>
        </section>
      </div>
    </main>
  )
}
