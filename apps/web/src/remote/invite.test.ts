import { expect, test } from "bun:test"
import {
  formatAccessKey,
  inviteDetails,
  inviteLandingView,
  inviteOutcomePhase,
  normalizeAccessKey,
  takeInviteToken,
} from "./invite"

test("normalizes a 32-character Crockford key without accepting other lengths or alphabet symbols", () => {
  const key = "0123-4567-89AB-CDEF-GHJK-MNPQ-RSTV-WXYZ"
  expect(normalizeAccessKey(`  ${key.toLowerCase()}  `)).toBe("0123456789ABCDEFGHJKMNPQRSTVWXYZ")
  expect(normalizeAccessKey("OOOO-IIII-LLLL-0000-1111-2222-3333-4444")).toBe("00001111111100001111222233334444")
  for (const invalid of ["short", "Z".repeat(33), "!".repeat(32), undefined]) expect(normalizeAccessKey(invalid)).toBeUndefined()
  expect(formatAccessKey("0123456789ABCDEFGHJKMNPQRSTVWXYZ")).toBe(key)
})

test("invite landing view does not redeem on load and distinguishes invalid and revealed states", () => {
  expect(inviteLandingView("ready")).toMatchObject({ title: "You're invited to YCoding Remote", canAccept: true, showKey: false })
  expect(inviteLandingView("invalid")).toMatchObject({ canAccept: false, message: "This invite link was already used or is no longer valid." })
  expect(inviteLandingView("revealed")).toMatchObject({ canAccept: false, showKey: true })
  expect(inviteLandingView("error")).toMatchObject({ canAccept: true, message: "The invite could not be accepted. Try again." })
})

test("takes an invite fragment into memory and strips the URL before any action", () => {
  let cleared = 0
  const clearFragment = () => { cleared++ }
  expect(takeInviteToken("#" + "A".repeat(43), clearFragment)).toBe("A".repeat(43))
  expect(cleared).toBe(1)
  expect(takeInviteToken("#invalid", clearFragment)).toBeUndefined()
  expect(takeInviteToken("", clearFragment)).toBeUndefined()
  expect(cleared).toBe(2)
})

test("derives issuer, destination and account details solely from real origin and remote destination", () => {
  expect(inviteDetails("https://relay.example.com", "/remote")).toEqual([
    { label: "Issuer", value: "https://relay.example.com" },
    { label: "Destination", value: "YCoding Remote (/remote)" },
    { label: "Account", value: "New remote account · one-time access key" },
  ])
  expect(inviteDetails("http://127.0.0.1:46001/ignored?x=1#secret", "/remote")).toEqual([
    { label: "Issuer", value: "http://127.0.0.1:46001" },
    { label: "Destination", value: "YCoding Remote (/remote)" },
    { label: "Account", value: "New remote account · one-time access key" },
  ])
  expect(inviteDetails("not-a-url", "/remote")[0]).toEqual({ label: "Issuer", value: "This site" })
  expect(inviteDetails("", "/remote")[0]).toEqual({ label: "Issuer", value: "This site" })
  const serialized = JSON.stringify(inviteDetails("https://relay.example.com", "/remote"))
  expect(serialized).not.toContain("Studio")
  expect(serialized).not.toContain("Design lab")
  expect(serialized).not.toContain("member")
})

test("handles declined and expired states and maps HTTP 404/410/other accurately", () => {
  expect(inviteLandingView("declined")).toMatchObject({
    canAccept: false,
    canDecline: false,
    showKey: false,
    showDetails: false,
    message: "Invitation declined. No account or access key was created.",
  })
  expect(inviteLandingView("expired")).toMatchObject({
    canAccept: false,
    canDecline: false,
    showKey: false,
    showDetails: false,
    message: "This invite link has expired. Ask for a new invitation.",
  })
  expect(inviteLandingView("ready")).toMatchObject({
    canAccept: true,
    canDecline: true,
    showDetails: true,
    showKey: false,
  })
  expect(inviteLandingView("accepting")).toMatchObject({
    canAccept: false,
    canDecline: false,
    showDetails: true,
    showKey: false,
  })
  expect(inviteLandingView("error")).toMatchObject({
    canAccept: true,
    canDecline: true,
    showDetails: true,
    showKey: false,
  })
  expect(inviteLandingView("invalid")).toMatchObject({
    canAccept: false,
    canDecline: false,
    showDetails: false,
    showKey: false,
    message: "This invite link was already used or is no longer valid.",
  })
  expect(inviteLandingView("revealed")).toMatchObject({
    canAccept: false,
    canDecline: false,
    showDetails: false,
    showKey: true,
  })
  expect(inviteOutcomePhase(410)).toBe("expired")
  expect(inviteOutcomePhase(404)).toBe("invalid")
  expect(inviteOutcomePhase(503)).toBe("error")
  expect(inviteOutcomePhase(0)).toBe("error")
})

test("invite.tsx renders v3 metadata, Decline, expired/declined states, fragment clearing and credential cleanup without invented identity", async () => {
  const source = await Bun.file(new URL("./ui/invite.tsx", import.meta.url)).text()
  expect(source).toContain('import "./invite.css"')
  expect(source).toContain("takeInviteToken(window.location.hash")
  expect(source).toContain("window.history.replaceState")
  expect(source).toContain("inviteDetails(window.location.origin, REMOTE_ROOT)")
  expect(source).toContain("inviteOutcomePhase(result.status)")
  expect(source).toContain("Decline")
  expect(source).toContain("token = undefined")
  expect(source).toContain("onCleanup(() => { revision++; token = undefined })")
  expect(source).toContain("if (request !== revision) return")
  expect(source).toContain('window.addEventListener("hashchange", onHashChange)')
  expect(source).toContain('window.removeEventListener("hashchange", onHashChange)')
  expect(source).toContain('autocomplete="off"')
  expect(source).toContain("spellcheck={false}")
  expect(source).toContain('class="invite__details"')
  expect(source).toContain('class="invite__actions"')
  expect(source).not.toContain("Studio")
  expect(source).not.toContain("Design lab")
  expect(source).toContain('phase() === "declined"')
  expect(source).toContain('role="status"')
  expect(source).toContain('referrerPolicy="no-referrer"')
  expect(source).toContain("Sign in with an access key")
  expect(source).toContain("Expired, used, or malformed links cannot be verified before acceptance.")
})
