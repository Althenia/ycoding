import { createEffect, createMemo, createRenderEffect, createSignal, on, Show, type JSX } from "solid-js"
import { Modal } from "../../../ui/modal"
import { textOf } from "../../meeting"
import { contextWindowDisplay } from "../../projection"
import { voicePreferences, voiceRoute } from "../../voice-preference"
import { MotionSpecimen } from "../component-states"
import { componentStateByNumber, isComponentStateScreen } from "../component-states-model"
import { NotificationsInboxPage } from "../notifications"
import { DecisionHistoryPage, TeamReviewPage } from "../review-box"
import { createScreenGuide, createScreenReview, ScreenGuide, ScreenIndexDialog, ScreenReviewBar, SuitePages } from "../screen-index"
import { screenReviewKey } from "../screen-index-model"
import { filterSessionLibraryRows } from "../shell-model"
import { SkillConflictPage } from "../skill-conflict"
import { readableSessionTitle } from "../team-model"
import { PhoneIcon, PhoneNotice, PhoneRow } from "./controls"
import type { PhoneDesk } from "./desk"
import { PageList } from "./details/paging"
import "./screen-index.css"

function SessionsSheet(props: { readonly desk: PhoneDesk }) {
  const desk = props.desk
  const [opener, open] = createSignal<HTMLElement>()
  const sessions = createMemo(() => filterSessionLibraryRows(desk.state().sessions, "recent")
    .filter(row => !row.parentID && desk.visible(row.id) && desk.belongs(row)))
  return <details class="component-state__more">
    <summary>More</summary>
    <PhoneRow title="Sessions sheet" icon="sessions" popup onClick={event => {
      if (event.currentTarget instanceof HTMLElement) open(event.currentTarget)
    }}/>
    <Show when={opener()} keyed>{trigger =>
      <Modal label="Sessions" class="overlay--sheet phone-sheet" returnFocus={trigger} onClose={() => open(undefined)}>
        <PageList items={sessions()} fallback={<PhoneNotice>No chats loaded in this workspace.</PhoneNotice>}>{session =>
          <PhoneRow title={readableSessionTitle(session.title)} value={session.id === desk.current() ? "Current" : undefined}
            disabled={desk.state().sessionRowsStale} onClick={() => desk.nav.openSession(session.id)}/>
        }</PageList>
        <PhoneRow title="Session library" icon="chat" onClick={() => desk.nav.screen(71)}/>
      </Modal>
    }</Show>
  </details>
}

export function PhoneScreenPage(props: { readonly desk: PhoneDesk; readonly children: JSX.Element }): JSX.Element {
  const desk = props.desk
  const nav = desk.nav
  const page = nav.page()
  const screen = page.target.screen
  const directory = (event?: MouseEvent) => {
    if (event?.currentTarget instanceof HTMLElement) event.currentTarget.focus({ preventScroll: true })
    nav.directory[1](true)
  }
  if (page.id === "components") return <>
    {props.children}
    <PhoneRow title="Review all screens" icon="list" popup onClick={directory}/>
  </>
  if (!screen) return props.children
  if (isComponentStateScreen(screen)) {
    const info = componentStateByNumber(screen)
    if (screen !== 135) return <section data-component-state={screen} data-component-key={info.key} aria-label={`${screen} ${info.title}`}>
      {props.children}
      <Show when={screen === 133}><SessionsSheet desk={desk}/></Show>
    </section>
    const context = createMemo(() => {
      const view = desk.view()
      return contextWindowDisplay(view, view?.model ?? desk.session()?.model) ? view?.contextWindow : undefined
    })
    return <section class="component-state" data-component-state={screen} data-component-key={info.key} aria-label={`${screen} ${info.title}`}>
      <div class="component-state__inner">
        <div class="component-state__topbar">
          <button type="button" class="component-state__back" aria-haspopup="dialog" onClick={directory}><PhoneIcon name="arrow-left" size={16}/>All pages</button>
          <button type="button" class="component-state__close" onClick={nav.exitReview}>Close</button>
        </div>
        <div class="component-state__heading-group">
          <span class="component-state__kicker">COMPONENT STATES</span>
          <h2 class="component-state__title">{info.title}</h2>
        </div>
        <MotionSpecimen phone contextUsed={context()?.used} contextLimit={context()?.limit}
          onOpenAppearance={() => nav.screen(49)} onOpenVoiceSettings={() => nav.screen(56)}/>
        {props.children}
      </div>
    </section>
  }
  if (screen === 113 || screen === 114 || screen === 115) return <SuitePages
    screen={screen} group="Audio & access" class="audio-access" onNavigate={nav.screen} onIndex={directory}>
    <Show when={screen === 115} fallback={props.children}><section aria-label="Mac setup">{props.children}</section></Show>
  </SuitePages>
  if (screen === 69) return <SuitePages screen={screen} group="Access & navigation" onNavigate={nav.screen} onIndex={directory}>
    {props.children}
  </SuitePages>
  if (screen === 71) return <SuitePages screen={71} group="Session tools" wide hideHeading onNavigate={nav.screen} onIndex={directory}>
    {props.children}
  </SuitePages>
  if (screen !== 70 && screen !== 88 && screen !== 94 && screen !== 95) return props.children
  const content = () => {
    if (screen === 70) return <NotificationsInboxPage inbox={desk.props.inbox} onOpenSession={nav.openSession} onOpenTurn={nav.openSession}
      onOpenSettings={() => nav.screen(51)} onOpenUsage={device => {
        if (device === desk.device()) nav.screen(117)
        else nav.go("remote", { itemID: device })
      }}/>
    if (screen === 88) return <TeamReviewPage review={() => desk.view()?.review} onOpenSession={nav.openSession}
      onOpenHistory={() => nav.screen(94)} onViewDiff={desk.session() ? () => nav.go("changes", { sessionID: desk.owner() }) : undefined}/>
    if (screen === 94) return <DecisionHistoryPage decisions={() => desk.view()?.guardrailDecisions} onOpenReview={() => nav.screen(88)}/>
    return <SkillConflictPage scoped={desk.verified} onOpenReview={() => nav.screen(88)} onOpenHistory={() => nav.screen(94)}/>
  }
  return <SuitePages screen={screen} group={screen === 70 ? "Access & navigation" : "Decisions & recovery"} onNavigate={nav.screen} onIndex={directory}>
    {content()}
  </SuitePages>
}

function guideDetail(desk: PhoneDesk, index: number) {
  const room = desk.props.meeting.room()
  const current = room && room.scope.deviceID === desk.device() && room.scope.generation === desk.generation()
    && room.workspaceID === desk.props.workspaceID && room.sessionID === desk.session()?.id ? room : undefined
  const notes = current && textOf(current.notes?.meetingId) === current.meetingID ? current.notes : undefined
  if (index === 0) return textOf(notes?.segments.at(-1)?.text) || (current ? "Waiting for speech" : "Open a meeting with a transcript.")
  if (index === 1) return textOf(notes?.findings.find(item => item.segmentIds.length)?.text) || "Open a meeting with a linked finding."
  if (index === 2) return current ? "Ask privately in the meeting Session." : "Open a meeting to ask a question."
  if (index === 3 || index === 4) return desk.session()?.title || "Open a chat to explore its history."
  if (index <= 7) return "Open a chat with a 3D answer."
  if (index === 8) return `${voiceRoute(voicePreferences().source).label} · Open Voice & audio to preview.`
  if (index === 9) return "Check Mac access in Live Control."
  if (index === 10) return "Drawing needs an authorized target."
  return textOf(notes?.summary) || "Open a completed meeting to read its recap."
}

export function PhoneScreenIndex(props: { readonly desk: PhoneDesk }) {
  const desk = props.desk
  const nav = desk.nav
  const review = createScreenReview(() => desk.online() ? screenReviewKey(desk.account(), desk.device()) : undefined)
  const guide = createScreenGuide(() => JSON.stringify([desk.scope(), nav.change(), desk.online()]))
  const [open, setOpen] = nav.directory
  const screen = () => nav.page().target.screen
  let opener: HTMLElement | undefined
  createRenderEffect(on(open, visible => {
    if (visible) opener = document.activeElement instanceof HTMLElement && document.activeElement !== document.body ? document.activeElement : undefined
  }))
  createEffect(on(nav.page, () => setOpen(false), { defer: true }))
  const close = () => {
    setOpen(false)
    const target = opener?.isConnected ? opener : document.querySelector<HTMLElement>('.phone #checkBar [data-action="screens"], .phone__scroll')
    opener = undefined
    target?.focus({ preventScroll: true })
  }
  const select = (number: number) => {
    if (open()) close()
    nav.screen(number)
  }
  return <>
    <ScreenIndexDialog open={open()} unscoped={!review.scoped()} reviewAt={screen()} reviewed={review.checked()} saveError={review.saveError()}
      onGuide={() => { close(); guide.start() }} onClose={close} onJump={select} onToggleCheck={review.toggle}
      onRecheckAll={() => { if (review.reset()) select(1) }}/>
    <Show when={guide.current()} fallback={<ScreenReviewBar unscoped={!review.scoped()} reviewAt={screen()}
      checked={review.checked().has(screen() ?? 0)} saveError={review.saveError()} onOpenIndex={() => setOpen(true)}
      onToggleCheck={review.toggle} onStep={select} onExit={nav.exitReview}/> }>
      <ScreenGuide guide={guide} detail={index => guideDetail(desk, index)} onOpen={select}/>
    </Show>
  </>
}
