import { For, Show, createEffect, createMemo, createSignal, on, onCleanup, type JSX } from "solid-js"
import {
  isRemoteSessionActionAuthorized,
  remoteSessionActionEligibilityReason,
  validSessionRenameTitle,
} from "../../../../shared/src/remote/session-actions"
import { Icon } from "../../ui/icon"
import { Modal } from "../../ui/modal"
import { useRemote } from "../context"
import type { SessionInfoView } from "../store"
import { sessionToolPrerequisite } from "./session-tool-nav"
import "./session-actions.css"

export type SessionActionBusy = "pin" | "archive" | "rename" | "fork" | "move" | "delete"

export type SessionWorkspaceOption = {
  readonly id: string
  readonly label: string
}

export function SessionManagePanel(props: {
  readonly sessionTitle: string
  readonly pinned: boolean
  readonly archived: boolean
  readonly removed?: boolean
  readonly busy: SessionActionBusy | undefined
  readonly pinDisabled: boolean
  readonly archiveDisabled: boolean
  readonly renameDisabled: boolean
  readonly renameReason?: string
  readonly forkDisabled: boolean
  readonly forkReason?: string
  readonly moveDisabled: boolean
  readonly moveReason?: string
  readonly deleteDisabled: boolean
  readonly workspaces: readonly SessionWorkspaceOption[]
  readonly currentWorkspaceID: string | undefined
  readonly selectedWorkspaceID: string
  readonly renameDraft: string
  readonly error: string
  readonly notice: string
  readonly onRenameDraft: (value: string) => void
  readonly onRenameSubmit: () => void
  readonly onFork: () => void
  readonly onSelectWorkspace: (workspaceID: string) => void
  readonly onMove: () => void
  readonly onPin?: () => void
  readonly onArchiveToggle: () => void
  readonly onRemoveFromWorkspace?: () => void
  readonly onDelete?: () => void
}): JSX.Element {
  const renameSaveDisabled = () =>
    props.renameDisabled
    || !validSessionRenameTitle(props.renameDraft)
    || props.renameDraft.trim() === props.sessionTitle.trim()

  const targetWorkspaces = () => props.workspaces.filter((entry) => entry.id !== props.currentWorkspaceID)
  const moveSubmitDisabled = () =>
    props.moveDisabled
    || props.selectedWorkspaceID.length === 0
    || props.selectedWorkspaceID === props.currentWorkspaceID
    || !targetWorkspaces().some((entry) => entry.id === props.selectedWorkspaceID)

  return (
    <div class="session-actions__panel">
      <ul class="session-actions__list">
        <Show when={props.onPin}>{(onPin) => (
          <li class="session-actions__row">
            <div class="session-actions__meta">
              <span class="session-actions__label">{props.pinned ? "Unpin" : "Pin"}</span>
              <span class="session-actions__reason">{props.pinned ? "Remove from pinned sessions." : "Keep this session at the top."}</span>
            </div>
            <button type="button" class="button button--secondary button--small" disabled={props.pinDisabled} onClick={() => onPin()()}>{props.busy === "pin" ? "Saving…" : props.pinned ? "Unpin" : "Pin"}</button>
          </li>
        )}</Show>
        <li class="session-actions__row">
          <div class="session-actions__meta">
            <span class="session-actions__label">{props.archived ? "Restore" : "Archive"}</span>
            <span class="session-actions__reason">{props.archived ? props.removed ? "Brings this removed session and its history back. No task restarts." : "Brings this session back to the session list." : "Hides this session and keeps its history."}</span>
          </div>
          <button type="button" class="button button--secondary button--small" disabled={props.archiveDisabled} onClick={() => props.onArchiveToggle()}>{props.busy === "archive" ? "Saving…" : props.archived ? "Restore" : "Archive"}</button>
        </li>
        <Show when={!props.archived && !props.removed && props.onRemoveFromWorkspace}>{(onRemove) => (
          <li class="session-actions__row">
            <div class="session-actions__meta">
              <span class="session-actions__label">Remove from workspace</span>
              <span class="session-actions__reason">Moves this session to Removed. You can restore it from there.</span>
            </div>
            <button type="button" class="button button--secondary button--small" disabled={props.archiveDisabled} onClick={() => onRemove()()}>{props.busy === "archive" ? "Saving…" : "Remove from workspace"}</button>
          </li>
        )}</Show>
        <li class="session-actions__row">
          <div class="session-actions__meta">
            <span class="session-actions__label">Rename</span>
            <span class="session-actions__reason">{props.renameReason ?? "Changes the session title."}</span>
          </div>
          <form class="session-actions__form" onSubmit={(event) => { event.preventDefault(); if (!renameSaveDisabled()) props.onRenameSubmit() }}>
            <input
              type="text"
              class="session-actions__input"
              aria-label="Session title"
              maxlength={256}
              value={props.renameDraft}
              disabled={props.renameDisabled}
              onInput={(event) => props.onRenameDraft(event.currentTarget.value)}
            />
            <button type="submit" class="button button--secondary button--small" disabled={renameSaveDisabled()}>{props.busy === "rename" ? "Saving…" : "Save name"}</button>
          </form>
        </li>
        <li class="session-actions__row">
          <div class="session-actions__meta">
            <span class="session-actions__label">Fork</span>
            <span class="session-actions__reason">{props.forkReason ?? "Starts a new session from this one's history."}</span>
          </div>
          <button type="button" class="button button--secondary button--small" disabled={props.forkDisabled} onClick={() => props.onFork()}>{props.busy === "fork" ? "Forking…" : "Fork session"}</button>
        </li>
        <li class="session-actions__row">
          <div class="session-actions__meta">
            <span class="session-actions__label">Move</span>
            <span class="session-actions__reason">{props.moveReason ?? "Moves this session to another workspace on this machine."}</span>
          </div>
          <div class="session-actions__form">
            <select
              class="session-actions__select"
              aria-label="Target workspace"
              value={props.selectedWorkspaceID}
              disabled={props.moveDisabled || targetWorkspaces().length === 0}
              onChange={(event) => props.onSelectWorkspace(event.currentTarget.value)}
            >
              <option value="" disabled>{targetWorkspaces().length ? "Choose workspace" : "No other advertised workspace"}</option>
              <For each={targetWorkspaces()}>{(workspace) => (
                <option value={workspace.id}>{workspace.label}</option>
              )}</For>
            </select>
            <button type="button" class="button button--secondary button--small" disabled={moveSubmitDisabled()} onClick={() => props.onMove()}>{props.busy === "move" ? "Moving…" : "Move session"}</button>
          </div>
        </li>
        <Show when={props.onDelete}>{(onDelete) => (
          <li class="session-actions__row">
            <div class="session-actions__meta">
              <span class="session-actions__label">Delete permanently</span>
              <span class="session-actions__reason">Permanently deletes this session and its history.</span>
            </div>
            <button type="button" class="button button--danger button--small" disabled={props.deleteDisabled} onClick={() => onDelete()()}>Delete permanently</button>
          </li>
        )}</Show>
      </ul>
      <Show when={props.notice}>{(message) => <p class="session-actions__notice" role="status">{message()}</p>}</Show>
      <Show when={props.error}>{(message) => <p class="session-actions__error" role="alert">{message()}</p>}</Show>
    </div>
  )
}

export type ManageSessionLinks = {
  readonly onLibrary: () => void
  readonly onRestoreChanges: () => void
  readonly onConversation: () => void
}

export function ManageSessionScreen(props: ManageSessionLinks) {
  const remote = useRemote()
  const session = createMemo(() => {
    const state = remote.state()
    const id = state.activeSessionID
    if (id === undefined || state.hiddenSessionIDs?.includes(id)) return undefined
    return state.sessions.find((entry) => entry.id === id) ?? (state.selectedSessionInfo?.id === id ? state.selectedSessionInfo : undefined)
  })
  return <div class="session-tool-page">
    <Show when={session()?.id} keyed fallback={<>
      <p class="session-tool-page__empty">{sessionToolPrerequisite(73)}</p>
      <div class="session-tool-page__actions"><button type="button" class="button button--secondary" onClick={props.onLibrary}>Session library</button></div>
    </>}>
      {(_id) => <SessionManageActions session={session()!} page={props} />}
    </Show>
  </div>
}

export function SessionManageActions(props: {
  readonly session: SessionInfoView
  readonly disabled?: boolean
  readonly manageOnly?: boolean
  readonly page?: ManageSessionLinks
  readonly onArchived?: (session: SessionInfoView) => void
  readonly onRemoved?: (session: SessionInfoView) => void
}): JSX.Element {
  const remote = useRemote()
  const [busy, setBusy] = createSignal<SessionActionBusy>()
  const [menuOpen, setMenuOpen] = createSignal(false)
  const [menuExpanded, setMenuExpanded] = createSignal(false)
  const [confirmDelete, setConfirmDelete] = createSignal<string>()
  const [renameDraft, setRenameDraft] = createSignal(props.session.title)
  const [selectedWorkspaceID, setSelectedWorkspaceID] = createSignal("")
  const [error, setError] = createSignal("")
  const [notice, setNotice] = createSignal("")
  let root: HTMLSpanElement | undefined
  let manageTrigger: HTMLButtonElement | undefined
  let deleteTrigger: HTMLButtonElement | undefined
  let closeMenu: (() => void) | undefined
  let closeConfirm: (() => void) | undefined

  const owner = createMemo(() => JSON.stringify([remote.state().owner?.id, remote.state().activeDeviceID, remote.state().generation,
    props.session.id, props.session.projectID, props.session.directory, props.session.workspaceID]))
  let revision = 0
  createEffect(on(owner, () => {
    revision++
    setMenuOpen(false)
    setMenuExpanded(false)
    setConfirmDelete(undefined)
    setBusy(undefined)
    setNotice("")
    setError("")
  }, { defer: true }))
  onCleanup(() => { revision++ })
  const pinned = () => props.session.pinnedAt !== undefined
  const archived = () => props.session.archived
  const removed = () => props.session.removed === true
  const offline = () => remote.state().transport.kind !== "open" || remote.state().connection.kind === "offline"
  const isChildOrManaged = () => props.session.parentID !== undefined
    || remote.state().team?.tasks.some((task) => task.sessionID === props.session.id && task.parentID !== undefined) === true
  const isRunning = () => props.session.running === true || remote.state().sessionStatus?.running.has(props.session.id) === true

  const workspaces = createMemo<readonly SessionWorkspaceOption[]>(() =>
    remote.state().sessionGroups.map((group) => ({ id: group.id, label: group.name ?? group.id })),
  )
  const currentWorkspaceID = createMemo(() => {
    const match = remote.state().sessionGroups.find(group => props.session.workspaceID !== undefined
      ? group.workspaceID === props.session.workspaceID
      : props.session.projectID !== undefined && group.projectID === props.session.projectID && group.directory === props.session.directory)
    return match?.id
  })
  const targetWorkspaces = createMemo(() => workspaces().filter((entry) => entry.id !== currentWorkspaceID()))

  const openMenu = () => {
    if (menuOpen()) return
    setError("")
    setNotice("")
    setRenameDraft(props.session.title)
    setSelectedWorkspaceID("")
    setMenuExpanded(true)
    setMenuOpen(true)
  }
  createEffect(() => {
    if (selectedWorkspaceID() && !targetWorkspaces().some(entry => entry.id === selectedWorkspaceID())) setSelectedWorkspaceID("")
  })

  const eligibilityTarget = () => ({
    ...(isChildOrManaged() ? { parentID: props.session.parentID ?? remote.state().team?.rootID ?? "root" } : {}),
    ...(props.session.scope === undefined ? {} : { scope: props.session.scope }),
    running: isRunning(),
  })

  const renameBlockedReason = () => remoteSessionActionEligibilityReason("rename", eligibilityTarget())
  const forkBlockedReason = () => remoteSessionActionEligibilityReason("fork", eligibilityTarget())
  const moveBlockedReason = () => remoteSessionActionEligibilityReason("move", eligibilityTarget())
    ?? (targetWorkspaces().length === 0 ? "No other advertised workspace is available." : undefined)

  const pinDisabled = () => props.disabled === true || offline() || busy() !== undefined || !isRemoteSessionActionAuthorized(pinned() ? "unpin" : "pin")
  const archiveDisabled = () => props.disabled === true || offline() || busy() !== undefined || !isRemoteSessionActionAuthorized(archived() ? "unarchive" : "archive")
  const renameDisabled = () => props.disabled === true || offline() || busy() !== undefined || renameBlockedReason() !== undefined
  const forkDisabled = () => props.disabled === true || offline() || busy() !== undefined || forkBlockedReason() !== undefined
  const moveDisabled = () => props.disabled === true || offline() || busy() !== undefined || moveBlockedReason() !== undefined
  const deleteDisabled = () => props.disabled === true || offline() || busy() !== undefined || !isRemoteSessionActionAuthorized("remove")

  const runPin = async () => {
    if (pinDisabled()) return
    setBusy("pin")
    setError("")
    setNotice("")
    const scope = revision
    const result = await remote.store.pinSession(props.session.id, !pinned())
    if (scope !== revision) return
    setBusy(undefined)
    if (result.status !== "ok") setError(result.message)
  }

  const runArchiveToggle = async () => {
    if (archiveDisabled()) return
    const target = props.session
    const notify = props.onArchived
    const device = remote.scope()
    const wasArchived = archived()
    setBusy("archive")
    setError("")
    setNotice("")
    const scope = revision
    const result = wasArchived
      ? await remote.store.restoreSession(target.id)
      : await remote.store.archiveSession(target.id, true)
    if (!wasArchived && result.status === "ok" && remote.scope()?.deviceID === device?.deviceID && remote.scope()?.generation === device?.generation) notify?.(target)
    if (scope !== revision) return
    setBusy(undefined)
    if (result.status !== "ok") {
      setError(result.message)
      return
    }
  }

  const runRemoveFromWorkspace = async () => {
    if (archiveDisabled() || archived() || removed()) return
    setBusy("archive")
    setError("")
    setNotice("")
    const scope = revision
    const target = props.session
    const notify = props.onRemoved
    const device = remote.scope()
    const result = await remote.store.archiveSession(target.id, true, { removed: true })
    if (result.status === "ok" && remote.scope()?.deviceID === device?.deviceID && remote.scope()?.generation === device?.generation) notify?.(target)
    if (scope !== revision) return
    setBusy(undefined)
    if (result.status !== "ok") {
      setError(result.message)
      return
    }
  }

  const runRename = async () => {
    if (renameDisabled()) return
    setBusy("rename")
    setError("")
    setNotice("")
    const scope = revision
    const result = await remote.store.renameSession(props.session.id, renameDraft())
    if (scope !== revision) return
    setBusy(undefined)
    if (result.status !== "ok") setError(result.message)
    else setNotice("Session title updated.")
  }

  const runFork = async () => {
    if (forkDisabled()) return
    setBusy("fork")
    setError("")
    setNotice("")
    const scope = revision
    const result = await remote.store.forkSession(props.session.id)
    if (scope !== revision) return
    setBusy(undefined)
    if (result.status !== "ok") setError(result.message)
    else setNotice(result.message || "Session forked.")
  }

  const runMove = async () => {
    if (moveDisabled() || !targetWorkspaces().some(entry => entry.id === selectedWorkspaceID())) return
    setBusy("move")
    setError("")
    setNotice("")
    const scope = revision
    const result = await remote.store.moveSession(props.session.id, selectedWorkspaceID())
    if (scope !== revision) return
    setBusy(undefined)
    if (result.status !== "ok") setError(result.message)
    else setNotice("Session moved.")
  }

  const runDelete = async () => {
    if (deleteDisabled() || confirmDelete() !== owner()) return
    setBusy("delete")
    setError("")
    setNotice("")
    const scope = revision
    const result = await remote.store.deleteSession(props.session.id)
    if (scope !== revision) return
    setBusy(undefined)
    if (result.status === "ok") {
      closeConfirm?.()
      closeMenu?.()
      return
    }
    setError(result.message)
  }

  const titleChanged = () => validSessionRenameTitle(renameDraft()) && renameDraft().trim() !== props.session.title.trim()
  const moveChosen = () => targetWorkspaces().some(entry => entry.id === selectedWorkspaceID())
  const saveDisabled = () => !(titleChanged() || moveChosen()) || titleChanged() && renameDisabled() || moveChosen() && moveDisabled()
  const runSave = async () => {
    if (saveDisabled()) return
    const move = moveChosen()
    if (titleChanged()) {
      await runRename()
      if (error()) return
    }
    if (move) await runMove()
  }
  const blockedReasons = () => [...new Set([renameBlockedReason(), forkBlockedReason(), moveBlockedReason()].filter((reason) => reason !== undefined))]

  const pinLabel = () => `${pinned() ? "Unpin" : "Pin"} ${props.session.title}`
  const archiveLabel = () => `${archived() ? "Restore" : "Archive"} ${props.session.title}`
  const deleteLabel = () => `Delete ${props.session.title}`

  return (
    <span ref={root} class="session-actions" classList={{ "session-actions--page": props.page !== undefined }} data-session-id={props.session.id}>
      <Show when={props.page}>{(links) => <>
        <form class="session-page__card" onSubmit={(event) => { event.preventDefault(); void runSave() }}>
          <label class="session-page__field">Title
            <input type="text" class="session-actions__input" aria-label="Session title" maxlength={256} value={renameDraft()} disabled={renameDisabled()} onInput={(event) => setRenameDraft(event.currentTarget.value)} />
          </label>
          <label class="session-page__move">
            <Icon name="settings" size={18} />
            <span>Move to</span>
            <select class="session-actions__select" aria-label="Target workspace" value={selectedWorkspaceID()} disabled={moveDisabled()} onChange={(event) => setSelectedWorkspaceID(event.currentTarget.value)}>
              <option value="">{workspaces().find((entry) => entry.id === currentWorkspaceID())?.label ?? "Current workspace"}</option>
              <For each={targetWorkspaces()}>{(workspace) => <option value={workspace.id}>{workspace.label}</option>}</For>
            </select>
          </label>
          <div class="session-page__actions">
            <button type="submit" class="button button--primary" disabled={saveDisabled()}>{busy() === "rename" || busy() === "move" ? "Saving…" : "Save changes"}</button>
            <button type="button" class="button button--secondary" disabled={forkDisabled()} onClick={() => void runFork()}>{busy() === "fork" ? "Forking…" : "Fork"}</button>
            <button type="button" class="button button--secondary" disabled={archiveDisabled()} onClick={() => void runArchiveToggle()}>{archived() ? "Restore" : "Archive"}</button>
            <button type="button" class="button button--danger" disabled={archiveDisabled() || archived() || removed()} onClick={() => void runRemoveFromWorkspace()}>Remove</button>
          </div>
          <For each={blockedReasons()}>{(reason) => <p class="session-actions__reason">{reason}</p>}</For>
          <Show when={notice()}>{(message) => <p class="session-actions__notice" role="status">{message()}</p>}</Show>
          <Show when={error()}>{(message) => <p class="session-actions__error" role="alert">{message()}</p>}</Show>
        </form>
        <div class="session-page__actions">
          <button type="button" class="button button--secondary" onClick={links().onLibrary}>Session library</button>
          <button type="button" class="button button--secondary" onClick={links().onRestoreChanges}>Restore changes</button>
          <button type="button" class="button button--secondary" onClick={links().onConversation}>Open conversation</button>
        </div>
        <details class="session-page__more">
          <summary>More</summary>
          <div class="session-page__actions">
            <button type="button" class="button button--secondary" disabled={pinDisabled()} onClick={() => void runPin()}>{pinned() ? "Unpin" : "Pin"}</button>
            <button ref={deleteTrigger} type="button" class="button button--danger" disabled={deleteDisabled()} onClick={() => { setError(""); setNotice(""); setConfirmDelete(owner()) }}>Delete permanently</button>
          </div>
        </details>
      </>}</Show>
      <Show when={!props.page && !props.manageOnly}>
        <button
          type="button"
          class="session-actions__button"
          aria-label={pinLabel()}
          aria-pressed={pinned()}
          aria-busy={busy() === "pin" || undefined}
          data-tooltip={pinned() ? "Unpin session" : "Pin session"}
          disabled={pinDisabled()}
          onClick={() => void runPin()}
        >
          <Icon name="pin" size={16} />
        </button>
        <button
          type="button"
          class="session-actions__button"
          aria-label={archiveLabel()}
          aria-busy={busy() === "archive" || undefined}
          data-tooltip={archived() ? "Restore session" : "Archive session"}
          disabled={archiveDisabled()}
          onClick={() => void runArchiveToggle()}
        >
          <Icon name={archived() ? "undo" : "archive"} size={16} />
        </button>
        <button
          ref={deleteTrigger}
          type="button"
          class="session-actions__button session-actions__button--danger"
          aria-label={deleteLabel()}
          aria-busy={busy() === "delete" || undefined}
          data-tooltip="Delete session"
          disabled={deleteDisabled()}
          onClick={() => { setError(""); setNotice(""); setConfirmDelete(owner()) }}
        >
          <Icon name="trash" size={16} />
        </button>
      </Show>
      <Show when={!props.page}><button
        ref={manageTrigger}
        type="button"
        class={props.manageOnly ? "session-actions__button session-actions__button--labeled" : "session-actions__button"}
        aria-label={`Manage ${props.session.title}`}
        aria-haspopup="dialog"
        aria-expanded={menuExpanded()}
        data-tooltip="Manage session"
        disabled={props.disabled === true}
        onClick={openMenu}
      >
        <Show when={props.manageOnly} fallback={<Icon name="more" size={16} />}>
          Manage
        </Show>
      </button></Show>
      <Show when={!props.page && !props.manageOnly && error()}>{(message) => <span class="session-actions__error" role="alert">{message()}</span>}</Show>
      <Show when={menuOpen()}>
        <Modal
          class="overlay--confirm"
          label={`Manage ${props.session.title}`}
          returnFocus={manageTrigger!}
          onDismiss={() => setMenuExpanded(false)}
          onClose={() => { setMenuExpanded(false); setMenuOpen(false) }}
          requestClose={(close) => { closeMenu = close }}
        >
          <SessionManagePanel
            sessionTitle={props.session.title}
            pinned={pinned()}
            archived={archived()}
            removed={removed()}
            busy={busy()}
            pinDisabled={pinDisabled()}
            archiveDisabled={archiveDisabled()}
            renameDisabled={renameDisabled()}
            renameReason={renameBlockedReason()}
            forkDisabled={forkDisabled()}
            forkReason={forkBlockedReason()}
            moveDisabled={moveDisabled()}
            moveReason={moveBlockedReason()}
            deleteDisabled={deleteDisabled()}
            workspaces={workspaces()}
            currentWorkspaceID={currentWorkspaceID()}
            selectedWorkspaceID={selectedWorkspaceID()}
            renameDraft={renameDraft()}
            error={error()}
            notice={notice()}
            onRenameDraft={setRenameDraft}
            onRenameSubmit={() => void runRename()}
            onFork={() => void runFork()}
            onSelectWorkspace={setSelectedWorkspaceID}
            onMove={() => void runMove()}
            onPin={() => void runPin()}
            onArchiveToggle={() => void runArchiveToggle()}
            onRemoveFromWorkspace={() => void runRemoveFromWorkspace()}
            onDelete={() => { closeMenu?.(); setConfirmDelete(owner()) }}
          />
        </Modal>
      </Show>
      <Show when={confirmDelete()}>
        <Modal
          class="overlay--confirm"
          label="Delete Session"
          returnFocus={(props.manageOnly ? manageTrigger : deleteTrigger) ?? manageTrigger ?? root!}
          onClose={() => setConfirmDelete(undefined)}
          requestClose={(close) => { closeConfirm = close }}
        >
          <p>Delete <strong>{props.session.title}</strong> permanently? This stops any running turn and deletes the Session, its descendants and their history. Separate forks are kept. It cannot be undone.</p>
          <Show when={error()}>{(message) => <p role="alert" class="session-actions__error">{message()}</p>}</Show>
          <div class="device-cleanup-actions">
            <button type="button" class="button button--secondary" onClick={() => closeConfirm?.()}>Cancel</button>
            <button type="button" class="button button--danger" aria-busy={busy() === "delete" || undefined} disabled={deleteDisabled()} onClick={() => void runDelete()}>{busy() === "delete" ? "Deleting…" : "Delete Session"}</button>
          </div>
        </Modal>
      </Show>
    </span>
  )
}
