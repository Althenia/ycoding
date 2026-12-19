import { remoteDescriptors } from "./binary"

export type RemoteSessionAction =
  | "pin"
  | "unpin"
  | "archive"
  | "unarchive"
  | "remove"
  | "rename"
  | "fork"
  | "move"

export const REMOTE_SESSION_ACTIONS: readonly RemoteSessionAction[] = [
  "pin",
  "unpin",
  "archive",
  "unarchive",
  "remove",
  "rename",
  "fork",
  "move",
]

const OPERATION_BY_ACTION: Readonly<Record<RemoteSessionAction, string>> = {
  pin: "session.pin",
  unpin: "session.unpin",
  archive: "session.archive",
  unarchive: "session.unarchive",
  remove: "session.remove",
  rename: "session.rename",
  fork: "session.fork",
  move: "session.relocate",
}

const LABEL_BY_ACTION: Readonly<Record<RemoteSessionAction, string>> = {
  pin: "Pin",
  unpin: "Unpin",
  archive: "Archive",
  unarchive: "Restore",
  remove: "Delete",
  rename: "Rename",
  fork: "Fork",
  move: "Move",
}

const remoteDescriptorNames = new Set(remoteDescriptors.map((descriptor) => descriptor.diagnosticName))

export type RemoteSessionActionAvailability = {
  readonly action: RemoteSessionAction
  readonly label: string
  readonly operation: string
  readonly authorized: boolean
  readonly reason?: string
}

export type RemoteSessionEligibilityTarget = {
  readonly parentID?: string
  readonly scope?: "bound" | "standalone"
  readonly running?: boolean
}

export function remoteSessionActionOperation(action: RemoteSessionAction): string {
  return OPERATION_BY_ACTION[action]
}

export function isRemoteSessionActionAuthorized(action: RemoteSessionAction): boolean {
  return remoteDescriptorNames.has(OPERATION_BY_ACTION[action])
}

export function remoteSessionActionUnavailableReason(action: RemoteSessionAction): string | undefined {
  if (isRemoteSessionActionAuthorized(action)) return undefined
  return `${LABEL_BY_ACTION[action]} requires ${OPERATION_BY_ACTION[action]}, which is not authorized for remote clients on this runtime.`
}

export function remoteSessionActionEligibilityReason(
  action: RemoteSessionAction,
  target: RemoteSessionEligibilityTarget,
): string | undefined {
  const unauthorized = remoteSessionActionUnavailableReason(action)
  if (unauthorized !== undefined) return unauthorized
  if (action === "rename" || action === "fork" || action === "move") {
    if (target.parentID !== undefined) return "Session management requires a root Session."
  }
  if (action === "move") {
    if (target.scope === "standalone" || target.running === true) return "Choose an idle workspace Session to move."
  }
  return undefined
}

export function remoteSessionActionAvailability(): readonly RemoteSessionActionAvailability[] {
  return REMOTE_SESSION_ACTIONS.map((action) => {
    const operation = OPERATION_BY_ACTION[action]
    const authorized = isRemoteSessionActionAuthorized(action)
    const reason = remoteSessionActionUnavailableReason(action)
    return {
      action,
      label: LABEL_BY_ACTION[action],
      operation,
      authorized,
      ...(reason === undefined ? {} : { reason }),
    }
  })
}

export function validSessionRenameTitle(value: unknown): value is string {
  return typeof value === "string" && value.trim().length > 0 && value.length <= 256 && !/[\u0000-\u001f\u007f]/.test(value)
}

export function validSessionForkMessageID(value: unknown): value is string | undefined {
  return value === undefined || (typeof value === "string" && /^msg_[A-Za-z0-9_-]+$/.test(value) && value.length <= 128)
}

export function validSessionRelocateWorkspaceID(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= 128 && !/[\u0000-\u001f\u007f]/.test(value)
}
