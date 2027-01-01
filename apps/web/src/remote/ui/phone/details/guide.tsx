import { createSignal, For, Show } from "solid-js"
import { ATELIER_VIEWS } from "../../atelier-view"
import { actionKeys, workspaceActions } from "../../workspace-display"
import type { PhoneProps } from "../contract"
import { PhoneButton, PhoneRow, PhoneSection } from "../controls"
import { shortcut } from "./preferences"
import { useDetail } from "./shared"

export function Exit(props: PhoneProps) {
  const detail = useDetail(props)
  const target = detail.session
  const resume = () => {
    const session = target()
    if (session) props.openSession(session.id)
    else props.tab("sessions")
  }
  if (props.id === "exit") return <div class="pd-stack">
    <p class="pd-prose">{target() ? `${target()!.title} stays available for later. Leaving this view won’t stop work or sign you out.` : "Leave this view without signing out or stopping work."}</p>
    <PhoneButton tone="secondary" autofocus onClick={props.back}>Cancel</PhoneButton>
    <PhoneButton onClick={() => props.go("farewell", { sessionID: target()?.id, projectID: props.workspaceID })}>Leave</PhoneButton>
  </div>
  return <>
    <p class="pd-prose">{target() ? "Your session is ready to reopen." : "Choose a chat or start a new one."}</p>
    <PhoneRow title={target() ? "Resume session" : "Choose a chat"} icon="chat" value={target() ? "Return" : "Chats"} detail={target()?.title} onClick={resume}/>
    <PhoneRow title="Start fresh" icon="plus" value="New" onClick={() => props.newChat(props.target.projectID ?? props.workspaceID)}/>
  </>
}

const guides = [
  { title: "Quick start", icon: "sparkles", action: "Open Home", screen: "home", text: "Choose a machine and workspace on Home, then start a new conversation. Type your request and tap Send. Use Attach for files, or type @ to mention a file or agent." },
  { title: "Sessions", icon: "chat", action: "Open Chats", screen: "sessions", text: "Open a chat to read it in Focus. Tap its heading for run details or use More to rename it. Swipe left on a chat to reveal Remove. Archive keeps the chat available to restore." },
  { title: "Team controls", icon: "team", action: "Open Runs", screen: "team", text: "Select a chat, then open Runs. Choose a worker to read its assignment, send guidance or review a stop. Pending decisions shows requests that need an answer." },
  { title: "Meeting setup", icon: "microphone", action: "Choose audio source", screen: "source", text: "Choose the workspace, then a meeting tab or system audio. The microphone starts off. Review the source before recording. For a meeting link, check the preview before joining." },
  { title: "Keyboard guide", icon: "key", action: "Open keyboard guide", screen: "help", text: "Keyboard shortcuts shows the bindings saved in this browser. Select an action to record a replacement or restore its default." },
] as const

export function Documentation(props: PhoneProps) {
  const [active, select] = createSignal<string>()
  return <>
    <For each={guides}>{item => {
      const expanded = () => active() === item.screen
      const open = () => {
        if (item.screen === "source") return props.showSheet("source")
        if (item.screen === "help") return props.go("help")
        props.tab(item.screen)
      }
      return <>
        <PhoneRow title={item.title} value={expanded() ? "Close" : "Open"} icon={item.icon} onClick={() => select(expanded() ? undefined : item.screen)}/>
        <Show when={expanded()}><section class="pd-guide" aria-label={item.title}>
          <p class="pd-prose">{item.text}</p>
          <PhoneButton tone="secondary" popup={item.screen === "source"} onClick={open}>{item.action}</PhoneButton>
        </section></Show>
      </>
    }}</For>
    <PhoneRow title="Component library" icon="layers" onClick={() => props.go("components")}/>
    <PhoneRow title="Connection status" icon="plug" onClick={() => props.go("status")}/>
  </>
}

export function Help(props: PhoneProps) {
  const detail = useDetail(props)
  const open = (id: "focus" | "timeline" | "board") => {
    const session = detail.session()
    if (!session) return props.tab("sessions")
    if (id === "focus") return props.openSession(session.id)
    props.go(id, { sessionID: session.id })
  }
  const move = (event: KeyboardEvent & { currentTarget: HTMLDivElement }) => {
    if (event.defaultPrevented || event.isComposing || event.keyCode === 229 || event.altKey || event.metaKey || event.shiftKey || event.ctrlKey || !["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return
    const rows = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")]
    const index = rows.findIndex(item => item === event.target)
    if (index < 0) return
    event.preventDefault()
    const next = event.key === "Home" ? 0 : event.key === "End" ? rows.length - 1 : (index + (event.key === "ArrowDown" ? 1 : -1) + rows.length) % rows.length
    rows[next]?.focus()
  }
  return <div onKeyDown={move}>
    <p class="pd-prose">Use arrows and Enter to choose an item.</p>
    <PhoneRow title="All screens" icon="menu" onClick={() => props.go("search")}/>
    <PhoneRow title="Chat" value={shortcut("focus")} icon="chat" tone="info" onClick={() => open("focus")}/>
    <For each={ATELIER_VIEWS.filter(view => view.id !== "focus")}>{item => <PhoneRow title={item.label} value={item.shortcut} icon={item.id === "board" ? "layers" : "history"} onClick={() => open(item.id)}/>}</For>
    <PhoneRow title="Meetings" icon="audio-lines" tone="tool" value="Meet" onClick={() => props.tab("meet")}/>
    <PhoneRow title="Next action" value="Tab" icon="arrow-right"/>
    <PhoneRow title="Return" value="Esc" icon="arrow-left" onClick={props.back}/>
    <PhoneRow title="Keyboard shortcuts" value="Edit" icon="key" onClick={() => props.go("setshortcuts")}/>
    <PhoneSection title="Workspace"/>
    <For each={actionKeys}>{id => <PhoneRow title={workspaceActions[id]} value={shortcut(id)} icon="key" onClick={() => props.go("binding", { itemID: id })}/>}</For>
    <PhoneRow title="Previous or next view" value="Alt+[ / ]" icon="columns"/>
    <PhoneRow title="Focus the composer" value="/" icon="slash"/>
    <PhoneRow title="Documentation" value="Open" icon="file-text" onClick={() => props.go("docs")}/>
    <PhoneRow title="Leave YCoding?" icon="arrow-left" onClick={() => props.go("exit", { sessionID: detail.session()?.id })}/>
  </div>
}
