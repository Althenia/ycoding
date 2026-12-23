export type SkippedFile = { readonly file: string; readonly reason: string }

export function revertReport(verb: "undone" | "redone", files: readonly string[], skipped: readonly SkippedFile[]): string {
  const missed = skipped.length === 0 ? "" : `Not restored: ${skipped.map(item => `${item.file} (${item.reason})`).join("; ")}.`
  if (files.length > 0) return [`${verb === "undone" ? "Undone" : "Redone"}: ${files.join(", ")}.`, missed].filter(Boolean).join(" ")
  if (missed) return `Nothing was ${verb}. ${missed}`
  return `Conversation ${verb}. No files changed.`
}

type TurnMessage = { readonly kind: string; readonly id: string; readonly snapshotUnavailable?: string }

export function undoRefusal(messages: readonly TurnMessage[], changedIn: readonly string[]): string | undefined {
  const assistants = messages.filter(message => message.kind === "assistant")
  const covered = changedIn.length === 0 ? assistants.slice(-1) : assistants.filter(message => changedIn.includes(message.id))
  if (!covered.every(message => message.snapshotUnavailable) || !covered[0]) return undefined
  return `Undo is not available for this turn: ${covered[0].snapshotUnavailable}. Nothing was changed.`
}
