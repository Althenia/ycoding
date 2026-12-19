export type InvitePhase = "ready" | "accepting" | "invalid" | "expired" | "declined" | "revealed" | "error"

export type InviteDetailRow = {
  readonly label: "Issuer" | "Destination" | "Account"
  readonly value: string
}

export function normalizeAccessKey(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined
  const normalized = value.toUpperCase().replace(/[\s-]/g, "").replaceAll("O", "0").replaceAll("I", "1").replaceAll("L", "1")
  return /^[0-9A-HJKMNP-TV-Z]{32}$/.test(normalized) ? normalized : undefined
}

export function formatAccessKey(value: string): string {
  return value.replaceAll("-", "").match(/.{4}/g)?.join("-") ?? value
}

export function takeInviteToken(fragment: string, clearFragment: () => void): string | undefined {
  if (fragment) clearFragment()
  const token = fragment.startsWith("#") ? fragment.slice(1) : ""
  return /^[A-Za-z0-9_-]{43}$/.test(token) ? token : undefined
}

export function inviteDetails(origin: string, destinationPath: string): readonly InviteDetailRow[] {
  const issuer = URL.canParse(origin) ? new URL(origin).origin : "null"
  return [
    { label: "Issuer", value: issuer !== "null" ? issuer : "This site" },
    { label: "Destination", value: `YCoding Remote (${destinationPath})` },
    { label: "Account", value: "New remote account · one-time access key" },
  ]
}

export function inviteOutcomePhase(status: number): "expired" | "invalid" | "error" {
  if (status === 410) return "expired"
  if (status === 404) return "invalid"
  return "error"
}

export function inviteLandingView(phase: InvitePhase) {
  return {
    title: "You're invited to YCoding Remote",
    canAccept: phase === "ready" || phase === "error",
    canDecline: phase === "ready" || phase === "error",
    showDetails: phase === "ready" || phase === "accepting" || phase === "error",
    showKey: phase === "revealed",
    showSignIn: phase === "invalid" || phase === "expired" || phase === "declined",
    message: phase === "invalid" ? "This invite link was already used or is no longer valid."
      : phase === "expired" ? "This invite link has expired. Ask for a new invitation."
      : phase === "declined" ? "Invitation declined. No account or access key was created."
      : phase === "error" ? "The invite could not be accepted. Try again." : undefined,
  }
}
