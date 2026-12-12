export const ACTIVATE_UPDATE = "ycoding:activate-update"

export async function buildIdentity(entryDocument: string): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(entryDocument)))
  return Array.from(digest.subarray(0, 8), byte => byte.toString(16).padStart(2, "0")).join("")
}
