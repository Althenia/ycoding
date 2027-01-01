import { useLocation, useRouter } from "@tanstack/solid-router"
import type { RemoteDeviceInfo } from "@ycoding-ai/remote"
import { createEffect, createMemo, createSignal, For, Match, on, onCleanup, onMount, Show, Switch } from "solid-js"
import { appUpdate } from "../../../../pwa/update"
import { REMOTE_INVITE_PATH, REMOTE_ROOT } from "../../../../routes"
import { Modal } from "../../../../ui/modal"
import { ThemeToggle } from "../../../../ui/site"
import { keyboardOcclusion, paintKeyboardChrome, visualViewportFrame, watchVisualViewport } from "../../../../ui/visual-viewport"
import { useRemote } from "../../../context"
import { createInviteHttp, createRemoteHttp, SIGN_IN_PROVIDERS } from "../../../http"
import { formatAccessKey, inviteDetails, inviteLandingView, inviteOutcomePhase, normalizeAccessKey, takeInviteToken } from "../../../invite"
import { meetingPhaseKind } from "../../../meeting"
import type { RemoteStore } from "../../../store"
import { accountReadState, accountSectionView, heldSend, summarizeConnection } from "../../../view-model"
import { voiceBusy } from "../../../voice-preference"
import { useComposerMemory } from "../../composer-memory"
import { createScreenGuide, createScreenReview, ScreenGuide, ScreenIndexDialog, ScreenReviewBar } from "../../screen-index"
import { filterScreenGroups, formatScreenHash, parseScreenHash, SCREEN_GROUPS, screenByNumber, screenReviewKey } from "../../screen-index-model"
import type { PhoneProps } from "../contract"
import { PhoneButton, PhoneIcon, PhoneMark, PhoneNotice, PhoneRow, PhoneSection } from "../controls"
import { monochrome } from "./display"
import { PageList } from "./paging"
import { dateLabel, useActionHold } from "./shared"

type AccessInput = { kind: "invite" | "code"; secret: string }
type Result = { busy: true } | { busy: false; key?: string; error?: string }
type Submit = (input: AccessInput) => void
const receivers = new WeakMap<RemoteStore, Submit>()

export function useSwitchHold(props: PhoneProps) {
  const remote = useRemote()
  const memory = useComposerMemory()
  return createMemo(() => {
    const state = remote.state()
    if (state.upload || state.mutations.some(item => item.state === "sending" || heldSend(item) || item.phase === "evidence") || state.sessionCreation && state.sessionCreation.status !== "failed") return "Finish or check pending delivery before leaving this machine."
    const room = props.meeting.room()
    if (props.meeting.pending() || props.meeting.heldWork() || room && meetingPhaseKind(room.snapshot) !== "recap" || voiceBusy()) return "Finish the active call or check the meeting before changing connections."
    if (props.meetingDraft.link[0]().trim() || props.reader.evidence.attached().length || Object.values(state.drafts).some(text => text.trim()) || memory.unsaved()) return "Send or clear drafts and saved attachments first. Changing connections clears unsent work."
    return undefined
  })
}

function ResultDialog(props: { value: Result; done: () => void }) {
  const [copy, setCopy] = createSignal("")
  let node: HTMLDialogElement | undefined
  const key = () => props.value.busy ? undefined : props.value.key
  const error = () => props.value.busy ? undefined : props.value.error
  onMount(() => {
    node?.showModal()
    onCleanup(() => node?.close())
  })
  const copyKey = async () => {
    const secret = key()
    if (!secret) return
    const ok = await navigator.clipboard?.writeText(secret).then(() => true, () => false)
    if (secret === key()) setCopy(ok ? "Copied." : "Select the key and copy it manually.")
  }
  return <dialog class="phone pd-account-result" aria-label="Sign-in result" ref={node} onCancel={event => {
    event.preventDefault()
    if (!props.value.busy && !key()) props.done()
  }}>
    <section class="pd-stack" aria-busy={props.value.busy}>
      <Switch fallback={<PhoneNotice>Signing in…</PhoneNotice>}>
        <Match when={error()}>{message => <PhoneNotice error>{message()}</PhoneNotice>}</Match>
        <Match when={key()}>{secret => <>
          <h2>Save your access key</h2>
          <p class="pd-prose">It is shown only once. Store it somewhere safe before continuing.</p>
          <label class="phone__field">Access key<input readonly value={secret()} autocomplete="off" spellcheck={false} onFocus={event => event.currentTarget.select()}/></label>
          <PhoneButton tone="secondary" onClick={() => void copyKey()}>Copy access key</PhoneButton>
          <Show when={copy()}><PhoneNotice>{copy()}</PhoneNotice></Show>
        </>}</Match>
        <Match when={!props.value.busy}><PhoneNotice>Sign-in accepted. Check the account shown in this browser.</PhoneNotice></Match>
      </Switch>
      <Show when={!props.value.busy}><PhoneButton onClick={props.done}>{key() ? "I saved the key · Continue" : "Close"}</PhoneButton></Show>
    </section>
  </dialog>
}

export function PhoneAccountResult() {
  const remote = useRemote()
  const store = remote.store
  const [result, show] = createSignal<Result>()
  const client = createInviteHttp()
  const submit = async (input: AccessInput) => {
    if (result() || receivers.get(store) !== receive) return
    show({ busy: true })
    const response = input.kind === "invite" ? await client.redeem(input.secret) : await client.signIn(input.secret)
    if (receivers.get(store) !== receive) return
    if (!response.ok) {
      const uncertain = response.kind !== "http" || response.status >= 500
      const failure = response.status === 429 ? "Too many attempts. Try later."
        : uncertain ? "The reply was not confirmed. Check the browser account. Nothing was sent again."
        : input.kind === "invite" ? inviteLandingView(inviteOutcomePhase(response.status)).message
        : response.status === 401 ? "That access key isn’t valid." : "Sign-in was refused."
      show({ busy: false, error: failure })
      if (uncertain) await store.load()
      return
    }
    const key = response.value && normalizeAccessKey(response.value.accessKey)
    show(input.kind === "invite" && !key ? { busy: false, error: "The returned key is invalid. Check this browser’s account before trying another invitation." }
      : { busy: false, key: key ? formatAccessKey(key) : undefined })
    await store.load()
  }
  const receive: Submit = input => { void submit(input) }
  onMount(() => {
    receivers.set(store, receive)
    onCleanup(() => {
      if (receivers.get(store) === receive) receivers.delete(store)
      show(undefined)
    })
  })
  onCleanup(appUpdate.holdWhile(() => !!result()))
  return <Show when={result()}>{value => <ResultDialog value={value()} done={() => { if (!result()?.busy) show(undefined) }}/> }</Show>
}

function invitation(value: string) {
  const input = value.trim()
  if (!URL.canParse(input)) return takeInviteToken(`#${input}`, () => {})
  const link = new URL(input)
  if (link.origin !== location.origin || link.username || link.password || link.pathname !== REMOTE_INVITE_PATH || link.search) return undefined
  return takeInviteToken(link.hash, () => {})
}

type Method = "signin" | "invite" | "code"
type AccessPage = { id: Method; choose: (method: Method) => void; back: () => void; hold?: string; account?: () => void }

function SignIn(props: AccessPage) {
  const remote = useRemote()
  const account = () => remote.state().owner
  const invite = () => props.id === "invite"
  const [secret, update] = createSignal("")
  const [review, setReview] = createSignal(false)
  const [error, setError] = createSignal<string>()
  const [oauth, setOAuth] = createSignal(false)
  const text = () => invite() ? "Invitation code" : "Access key"
  const credential = createMemo(() => invite() ? invitation(secret()) : normalizeAccessKey(secret()))
  const invalid = () => invite() ? `Use an invitation code or a link from ${location.origin}${REMOTE_INVITE_PATH}.` : "Use the 32-character access key from your invitation."
  const clear = () => { update(""); setReview(false); setError(undefined) }
  createEffect(on(() => account()?.id, clear, { defer: true }))
  const reviewInput = (event: SubmitEvent) => {
    event.preventDefault()
    if (props.hold || review()) return
    if (!credential()) {
      setError(invalid())
      return
    }
    setReview(true)
  }
  const accept = () => {
    const value = credential()
    if (!review() || props.hold || !value) return
    const submit = receivers.get(remote.store)
    if (!submit) {
      setError("Sign-in is not ready. Reopen this page before trying again.")
      return
    }
    clear()
    submit({ kind: invite() ? "invite" : "code", secret: value })
  }
  onCleanup(appUpdate.holdWhile(() => !!secret()))
  onCleanup(clear)
  return <>
    <Show when={props.hold}><PhoneNotice error>{props.hold}</PhoneNotice></Show>
    <Show when={remote.authError}><PhoneNotice error>{remote.authError}</PhoneNotice></Show>
    <Switch>
      <Match when={props.id === "signin"}>
        <p class="pd-prose">{account() ? "Signing in with another account replaces this browser’s current sign-in." : "Review the requested access first."}</p>
        <For each={SIGN_IN_PROVIDERS}>{provider => <PhoneRow title="Browser" detail={provider.name} disabled={!!props.hold || oauth()} icon="globe" value="Continue" onClick={() => {
          if (!props.hold && !oauth()) { setOAuth(true); remote.signIn(provider.id) }
        }}/> }</For>
        <PhoneRow title="Device code" icon="key" value="Manual" onClick={() => props.choose("code")}/>
        <Show when={props.account}>{open => <PhoneRow title="Other account" icon="user" value="Choose" onClick={() => open()()}/>}</Show>
        <PhoneRow title="Workspace invitation" icon="team" onClick={() => props.choose("invite")}/>
      </Match>
      <Match when={review()}>
        <Show when={invite()} fallback={<PhoneRow title="Sign in with access key" detail={location.origin} icon="key"/>}>
          <For each={inviteDetails(location.origin, REMOTE_ROOT)}>{row => <p class="pd-fact"><strong>{row.label}</strong>{row.value}</p>}</For>
        </Show>
        <Show when={account()}><PhoneNotice>This replaces your current sign-in on this browser. Sessions stay on the machine.</PhoneNotice></Show>
        <PhoneButton disabled={!!props.hold || !credential()} popup onClick={accept}>{invite() ? "Accept invitation" : "Sign in"}</PhoneButton>
        <PhoneButton tone="secondary" onClick={clear}>{invite() ? "Decline" : "Cancel"}</PhoneButton>
      </Match>
      <Match when={!review()}>
        <p class="pd-prose">{invite() ? "Confirm the workspace before joining." : "Use the access key issued when you joined YCoding Remote."}</p>
        <form onSubmit={reviewInput}>
          <label class="phone__field">{text()}<input type="password" autocomplete="off" autocapitalize="off" spellcheck={false} maxlength={invite() ? 2048 : 80} aria-invalid={!!error()} value={secret()} placeholder={invite() ? "Paste invitation link or code" : "Enter access key"} onInput={event => { update(event.currentTarget.value); setError(undefined) }}/></label>
          <PhoneButton type="submit" disabled={!!props.hold || !secret().trim()}>{invite() ? "Review invitation" : "Review sign-in"}</PhoneButton>
        </form>
        <PhoneRow title="Back to sign in" icon="arrow-left" value="Cancel" onClick={() => { clear(); props.back() }}/>
      </Match>
    </Switch>
    <Show when={error()}><PhoneNotice error>{error()}</PhoneNotice></Show>
  </>
}

function AccessPages(props: { current?: number; heading: HTMLElement; select: (screen: number) => void; done: () => void }) {
  const [query, setQuery] = createSignal("")
  const matches = createMemo(() => filterScreenGroups(SCREEN_GROUPS, query()))
  let search!: HTMLInputElement
  let results!: HTMLElement
  let close: (() => void) | undefined
  const open = (screen: number) => {
    props.select(screen)
    close?.()
  }
  const key = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return
    if (event.key !== "Escape" && event.key !== "Enter") return
    if (event.isComposing || event.keyCode === 229 || event.repeat) {
      if (event.repeat) event.preventDefault()
      event.stopPropagation()
      return
    }
    if (event.key === "Escape" && query()) {
      event.preventDefault()
      event.stopPropagation()
      setQuery("")
      results.scrollTop = 0
      search.focus()
    }
    if (event.key === "Enter" && event.target === search) {
      event.preventDefault()
      const first = matches().groups[0]?.items[0]
      if (query().trim() && first) open(first.number)
    }
  }
  onMount(() => {
    const dialog = search.closest("dialog")
    dialog?.addEventListener("keydown", key, true)
    onCleanup(() => dialog?.removeEventListener("keydown", key, true))
  })
  return <Modal class="overlay--sheet phone-sheet pd-access__pages" label="All pages" returnFocus={props.heading} requestClose={request => { close = request }} onClose={props.done}>
    <div class="pd-access__search">
      <label class="phone-search"><PhoneIcon name="search"/><input ref={search} autofocus type="search" aria-label="Find a page" placeholder="Find a page" autocomplete="off" autocapitalize="off" spellcheck={false} maxlength={200} value={query()} onInput={event => { setQuery(event.currentTarget.value); results.scrollTop = 0 }}/></label>
      <nav aria-label="Workspace pages" ref={results}>
        <For each={matches().groups} fallback={<PhoneNotice>No matching pages.</PhoneNotice>}>{group => <section>
          <div class="phone__group"><h2>{group.title}</h2><span>{group.items.length}</span></div>
          <For each={group.items}>{item => <button type="button" class="phone__destination" aria-current={item.number === (props.current ?? 65) ? "page" : undefined} onClick={() => open(item.number)}>
            <span>{item.name}</span><PhoneIcon name={item.number === (props.current ?? 65) ? "check" : "chevron-right"} size={15}/>
          </button>}</For>
        </section>}</For>
      </nav>
    </div>
  </Modal>
}

export function PhoneAccess() {
  const history = useRouter().history
  const screen = useLocation({ select: location => parseScreenHash(`#${location.hash}`) })
  const requested = () => screen() === 65 ? undefined : screenByNumber(screen() ?? 0)
  const review = createScreenReview(() => screenReviewKey())
  const guide = createScreenGuide(() => "signed-out")
  const [mode, choose] = createSignal<Method>("signin")
  const [panel, show] = createSignal<"pages" | "directory">()
  const title = () => mode() === "signin" ? "Sign in to YCoding" : mode() === "invite" ? "Workspace invitation" : "Manual sign-in"
  let root!: HTMLElement
  let heading!: HTMLHeadingElement
  let opener: HTMLElement | undefined
  const openIndex = () => {
    opener = document.activeElement instanceof HTMLButtonElement ? document.activeElement : undefined
    show("directory")
  }
  const closeIndex = () => {
    show(undefined)
    const target = opener?.isConnected ? opener : heading
    target.focus({ preventScroll: true })
    opener = undefined
  }
  const select = (next?: number) => {
    if (panel() === "directory") closeIndex()
    const current = history.location
    history.replace(`${current.pathname}${current.search}${next === undefined ? "" : formatScreenHash(next)}`, current.state)
    if (!panel()) heading.focus()
  }
  const key = (event: KeyboardEvent) => {
    if (event.defaultPrevented || event.repeat || event.isComposing || event.keyCode === 229 || event.metaKey || event.ctrlKey || event.altKey || panel() || document.querySelector("dialog[open]")) return
    if (event.key === "/" && !(event.target instanceof HTMLElement && event.target.closest("input,textarea,select,[contenteditable]"))) {
      event.preventDefault()
      show("pages")
    }
    if (event.key === "Escape" && mode() !== "signin") {
      event.preventDefault()
      choose("signin")
    }
  }
  onMount(() => {
    onCleanup(watchVisualViewport(viewport => {
      const frame = visualViewportFrame(viewport)
      root.style.setProperty("--phone-top", frame ? `${frame.top}px` : null)
      root.style.setProperty("--phone-height", frame ? `${frame.height}px` : null)
      paintKeyboardChrome(root, keyboardOcclusion({ layoutWidth: innerWidth, layoutHeight: innerHeight, offsetTop: frame?.top ?? 0, height: frame?.height ?? innerHeight }), frame?.height)
    }))
    document.addEventListener("keydown", key)
    onCleanup(() => document.removeEventListener("keydown", key))
  })
  createEffect(on(mode, () => heading.focus(), { defer: true }))
  return <main ref={root} id="remote-main" class="phone pd-access" data-phone-screen={mode()} data-phone-mono={monochrome.value() || undefined}>
    <div class="phone__scroll"><div class="phone__page">
      <div class="pd-access__brand"><PhoneMark/>
        <button type="button" class="pd-access__find" aria-haspopup="dialog" onClick={() => show("pages")}><PhoneIcon name="search"/>All pages</button>
        <button type="button" class="pd-access__index" aria-label="Screen index" aria-haspopup="dialog" onClick={event => { event.currentTarget.focus({ preventScroll: true }); openIndex() }}><PhoneIcon name="grid"/></button>
        <ThemeToggle/>
      </div>
      <h1 ref={heading} tabindex="-1">{title()}</h1>
      <Show when={requested()}>{page => <PhoneNotice>Sign in to open {page().name}.</PhoneNotice>}</Show>
      <Show when={mode()} keyed>{id => <SignIn id={id} choose={choose} back={() => choose("signin")}/>}</Show>
      <Show when={mode() === "signin"}>
        <a class="pd-link" href="/">Cancel</a>
        <details class="pd-access__trust"><summary>Remote access details</summary>
          <p class="pd-prose">Sign in with the account that owns the machine. The connected machine runs tools and keeps your Sessions. This browser displays their progress.</p>
          <a class="pd-link" href="/docs/usage/remote">How remote access works</a>
        </details>
      </Show>
    </div></div>
    <ScreenIndexDialog unscoped open={panel() === "directory"} reviewAt={screen()} reviewed={review.checked()} onClose={closeIndex}
      onJump={select} onGuide={() => { closeIndex(); guide.start() }} onToggleCheck={review.toggle} onRecheckAll={review.reset}/>
    <Show when={guide.current()} fallback={<ScreenReviewBar unscoped reviewAt={screen()} checked={false} onOpenIndex={openIndex} onStep={select} onToggleCheck={review.toggle} onExit={() => select()}/> }>
      <ScreenGuide guide={guide} detail={() => "Sign in to open this screen."} onOpen={select}/>
    </Show>
    <Show when={panel() === "pages"}><AccessPages current={screen()} heading={heading} select={select} done={() => show(undefined)}/></Show>
  </main>
}

type Removal = {
  owner: string
  id?: string
  targets: readonly RemoteDeviceInfo[]
  trigger: HTMLButtonElement
}

function revokedTargets(devices: readonly RemoteDeviceInfo[], id?: string) {
  return devices.filter(device => device.status === "revoked" && (id === undefined || device.id === id))
}

function sameTargets(before: readonly RemoteDeviceInfo[], after: readonly RemoteDeviceInfo[]) {
  const current = new Map(after.map(device => [device.id, device]))
  return before.length === current.size && before.every(device => {
    const next = current.get(device.id)
    return next && next.createdAt === device.createdAt && next.revokedAt === device.revokedAt && next.name === device.name && next.alias === device.alias
  })
}

export function RemoveRevokedDevices(props: { phone?: PhoneProps }) {
  const remote = useRemote()
  const store = remote.store
  const owner = remote.select(state => state.owner?.id)
  const devices = remote.select(state => state.devices)
  const inventory = createMemo(() => new Map(devices().map(device => [device.id, device])))
  const revoked = createMemo(() => revokedTargets(devices()))
  const hold = useActionHold(store, () => JSON.stringify(["remove-revoked", owner()]))
  const [choice, choose] = createSignal<Removal>()
  const [error, fail] = createSignal<string>()
  const [notice, report] = createSignal<string>()
  const [reading, setReading] = createSignal(false)
  const busy = () => hold.pending() || reading()
  let host!: HTMLDivElement
  let active: Removal | undefined
  const name = (device: RemoteDeviceInfo) => device.alias ? `${device.alias} (${device.name})` : device.name
  const review = (event: MouseEvent, id?: string) => {
    const account = owner()
    const targets = revokedTargets(devices(), id)
    if (!account || !targets.length || busy() || active || !(event.currentTarget instanceof HTMLButtonElement)) return
    fail(undefined)
    report(undefined)
    active = { owner: account, id, targets, trigger: event.currentTarget }
    choose(active)
  }
  const refresh = async (account: string) => {
    const previous = store.state().owner
    await store.load()
    const current = store.state().owner
    return current !== previous && current?.id === account && current.expiresAt > Date.now()
  }
  const check = async () => {
    const account = owner()
    if (!account || busy()) return
    setReading(true)
    const updated = await refresh(account)
    setReading(false)
    if (account === owner()) fail(updated ? undefined : store.state().notice ?? "Could not check the device list.")
  }
  const restore = () => {
    const page = host.closest(".phone__page")
    if (!page?.isConnected || page.closest("[inert]") || document.querySelector("dialog[open]")) return
    const next = host.querySelector<HTMLButtonElement>('button[aria-label="Remove all revoked devices"]:enabled')
      ?? page.querySelector<HTMLButtonElement>("[data-issue] button:enabled")
      ?? page.querySelector<HTMLButtonElement>('button[aria-label="Pair device"]:enabled')
    next?.focus({ preventScroll: true })
    next?.scrollIntoView({ block: "nearest", behavior: "instant" })
  }
  const remove = async (candidate: Removal, close: () => void) => {
    const owns = () => host.isConnected && candidate.owner === owner() && candidate === active
    if (!owns() || busy() || document.hidden) return
    const finish = hold.begin()
    if (!finish) return
    fail(undefined)
    const checked = await refresh(candidate.owner)
    if (!owns() || document.hidden) { finish(); return }
    if (!checked || !sameTargets(candidate.targets, revokedTargets(store.state().devices, candidate.id))) {
      finish()
      fail(!checked ? store.state().notice ?? "Could not verify this account. Check the connection and try again." : "The device list changed. Cancel and review the current devices.")
      return
    }
    const result = await createRemoteHttp().removeRevokedDevices(candidate.id)
    const refreshed = owner() === candidate.owner && await refresh(candidate.owner)
    finish()
    if (!host.isConnected || owner() !== candidate.owner) return
    const gone = refreshed && candidate.targets.every(device => !inventory().has(device.id))
    if (!gone) {
      const message = result.ok ? "Removal accepted. Check the device list for the result." : result.message
      fail(!refreshed ? `${message} ${store.state().notice ?? "The device list could not be refreshed."}` : message)
      return
    }
    report(result.ok ? "Revoked devices removed." : "The selected devices are no longer listed.")
    if (owns()) { close(); queueMicrotask(restore) }
  }
  createEffect(on(owner, () => { active = undefined; choose(undefined); fail(undefined); report(undefined) }, { defer: true }))
  onCleanup(appUpdate.holdWhile(hold.pending))
  return <div ref={host} class="pd-devices">
    <Show when={props.phone}>{phone => <section aria-label="Registered devices">
      <PhoneSection title="Registered devices"/>
      <p class="pd-detail">All existing and future Sessions are accessible while this device is connected.</p>
      <PageList items={[...inventory().keys()]} fallback={<PhoneNotice>No registered devices.</PhoneNotice>}>{id =>
        <Show when={inventory().get(id)}>{entry => {
          const revoked = () => entry().status === "revoked"
          const title = () => remote.deviceName(entry())
          const repeated = () => devices().some(device => device.id !== id && remote.deviceName(device) === title())
          const description = () => [title(), entry().alias ? entry().name : undefined, repeated() ? id : undefined].filter(Boolean).join(" · ")
          return <article class="pd-device" aria-label={description()}>
            <strong>{title()}</strong><span class="pd-device__registration">{revoked() ? "Revoked" : "Enrolled"}</span>
            <span class="pd-device__connection">{revoked() ? "Disconnected" : entry().online ? "Online" : "Offline"}</span>
            <time aria-label={`Last seen · ${dateLabel(entry().lastSeenAt)}`}>{dateLabel(entry().lastSeenAt)}</time>
            <Show when={entry().alias || repeated()}><small class="pd-detail">{entry().name} · {id}</small></Show>
            <button type="button" aria-label={`${revoked() ? "Remove" : "Manage"} ${description()}`} aria-haspopup={revoked() ? "dialog" : undefined}
              disabled={busy()} onClick={event => revoked() ? review(event, id) : phone().go("remote", { itemID: id })}>
              {revoked() ? "Remove" : "Manage"}<PhoneIcon name="chevron-right" size={16}/>
            </button>
          </article>
        }}</Show>
      }</PageList>
    </section>}</Show>
    <Show when={revoked().length && owner()}>
      <PhoneButton tone="secondary" popup label="Remove all revoked devices" disabled={busy()} onClick={event => review(event)}>Remove all revoked devices</PhoneButton>
    </Show>
    <Show when={hold.message()}>{message => <PhoneNotice>{message()}</PhoneNotice>}</Show>
    <Show when={notice()}><PhoneNotice>{notice()}</PhoneNotice></Show>
    <Show when={!choice() && error()}>{message => <>
      <PhoneNotice error>{message()}</PhoneNotice>
      <PhoneButton busy={reading()} disabled={hold.pending()} tone="secondary" onClick={() => void check()}>Check devices</PhoneButton>
    </>}</Show>
    <Show when={choice()} keyed>{candidate => {
      let close!: () => void
      const all = candidate.id === undefined
      const targets = candidate.targets.map(device => `${name(device)} · ${device.id}`).join(", ")
      return <Modal class="overlay--confirm overlay--device-cleanup pd-device-confirm" label={all ? "Remove all revoked devices" : "Remove revoked device"}
        returnFocus={candidate.trigger} requestClose={dismiss => { close = dismiss }} onDismiss={() => { active = undefined }} onClose={() => choose(undefined)}>
        <p>Remove {all ? `all revoked devices (${targets})` : targets} from this account? This cannot be undone. Enrolled machines stay registered.</p>
        <Show when={error()}><PhoneNotice error>{error()}</PhoneNotice></Show>
        <div class="device-cleanup-actions">
          <button type="button" class="phone-button" data-tone="secondary" autofocus onClick={() => close()}>Cancel</button>
          <button type="button" class="phone-button" data-tone="danger" data-confirm-remove disabled={busy()} onClick={() => void remove(candidate, close)}>
            {busy() ? "Removing…" : all ? "Remove revoked devices" : "Remove device"}
          </button>
        </div>
      </Modal>
    }}</Show>
  </div>
}

export function Account(props: PhoneProps) {
  const remote = useRemote()
  const hold = useSwitchHold(props)
  const [pending, setPending] = createSignal(false)
  const account = createMemo(() => {
    const view = accountSectionView(accountReadState(remote.state()), remote.authError)
    return view.kind === "message" ? view.detail : undefined
  })
  const refresh = async () => {
    if (pending()) return
    setPending(true)
    await remote.store.load().finally(() => setPending(false))
  }
  const owner = () => remote.state().owner
  if (props.sheet === "account") {
    const reason = () => !owner() || owner()?.id !== props.target.itemID ? "The account changed. Check this browser’s account before signing out." : hold()
    const logout = () => {
      if (pending() || reason()) return
      setPending(true)
      void remote.store.logout()
    }
    return <div class="pd-stack">
      <p class="pd-prose" id="phone-signout-detail">This browser will disconnect. Enrolled machines and their Sessions keep running.</p>
      <Show when={reason()}>{message => <PhoneNotice>{message()}</PhoneNotice>}</Show>
      <PhoneButton tone="secondary" autofocus disabled={pending()} onClick={props.back}>Cancel</PhoneButton>
      <PhoneButton tone="danger" busy={pending()} disabled={!!reason()} onClick={logout}>Sign out</PhoneButton>
    </div>
  }
  if (props.id === "signin" || props.id === "invite" || props.id === "code") return <SignIn id={props.id} choose={props.go} back={props.back} hold={hold()} account={() => props.go("account")}/>
  return <>
    <Show when={owner()} fallback={<>
      <PhoneNotice error={!!remote.authError}>{account()}</PhoneNotice>
      <PhoneButton busy={pending()} onClick={() => void refresh()}>Retry account</PhoneButton>
    </>}>{value => <>
      <PhoneRow title={props.id === "setaccount" ? "Account" : "Local profile"} detail={value().id} icon="user" value="Signed in" onClick={props.id === "setaccount" ? () => props.go("account") : undefined}/>
      <Show when={props.id === "account"}>
        <PhoneRow title="Manage devices" icon="devices" value={String(remote.state().devices.length)} onClick={() => props.go("machines")}/>
        <PhoneRow title="Sign in" icon="globe" value="Choose" onClick={() => props.go("signin")}/>
      </Show>
      <PhoneRow title={props.id === "account" ? "Join workspace" : "Workspace invitation"} value={props.id === "account" ? "Invite" : "Open"} icon="team" onClick={() => props.go("invite")}/>
      <PhoneRow title="Pair device" icon="plus" value={props.id === "account" ? "New" : "Add"} onClick={() => props.go("pair")}/>
      <Show when={props.id === "setaccount"}>
        <p class="pd-detail pd-connection">{summarizeConnection(remote.state().connection).label}</p>
        <RemoveRevokedDevices phone={props}/>
      </Show>
      <Show when={props.id === "account"}>
        <p class="pd-fact"><strong>Browser sign-in expires</strong>{dateLabel(value().expiresAt)}</p>
        <Show when={hold()}><PhoneNotice>{hold()}</PhoneNotice></Show>
        <PhoneRow title="Sign out" icon="user" popup disabled={!!hold()} onClick={() => props.showSheet("account", { itemID: value().id })}/>
      </Show>
    </>}</Show>
  </>
}
