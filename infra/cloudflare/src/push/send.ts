import { addressedSubscriptions, coordinationPushAllows, pushSubscriptionID, type RemoteNoticeAudience, parsePushEndpoint, quotaKey, type PushTestResponse, type RemoteAlertDetail, type RemoteNoticeCategory, type RemoteQuota } from "../../../../apps/shared/src/remote/index"
import { base64UrlEncode, cryptoBytes } from "../auth/crypto"
import { encryptWebPushPayload, vapidJwt } from "./crypto"
import type { PushStore, PushSubscription } from "./store"

export type PushEvent = { readonly audience?: RemoteNoticeAudience } & (
  | ({ readonly category: RemoteNoticeCategory; readonly sessionID: string; readonly deviceID: string; readonly noticeID?: string } & RemoteAlertDetail)
  | { readonly category: "machine-offline"; readonly deviceID: string; readonly offlineAt: number }
  | { readonly category: RemoteNoticeCategory; readonly deviceID: string; readonly overflow: number }
  | QuotaPushEvent)

export type QuotaPushEvent = { readonly category: "quota-pace"; readonly deviceID: string } & RemoteQuota

export const pushDeliveryTimeoutMs = 10_000

export type PushOutcome = { readonly owner: string; readonly outcome: "accepted" | "unreachable" | "rejected" | "expired" | "unsent" }

type PushSender = {
  readonly publicKey: string
  readonly privateKey: string
  readonly subject: string
  readonly now: () => number
  readonly fetch: typeof fetch
}

type RelayPushSender = PushSender & {
  readonly store: PushStore
  readonly event: PushEvent
  readonly relayProtocol?: 5
}

type PushMessage = {
  readonly category: PushEvent["category"] | "test"
  readonly payload: Uint8Array
  readonly ttl: string
  readonly urgency: "high" | "normal"
  readonly topic?: string
  readonly targetCount: number
}

export async function sendPushToOwner(input: RelayPushSender & { readonly accountID: string }): Promise<readonly PushOutcome[]> {
  return sendPush({ ...input, subscriptions: await input.store.list(input.accountID) })
}

export async function sendPush(input: RelayPushSender & { readonly subscriptions: readonly PushSubscription[] }): Promise<readonly PushOutcome[]> {
  const subscriptions = input.subscriptions
  const allows = (subscription: PushSubscription) => subscription.categories[input.event.category] &&
    coordinationPushAllows(subscription.coordinationFilter, {
      category: input.event.category,
      ...("need" in input.event && input.event.need !== undefined ? { need: input.event.need } : {}),
      ...("sessionID" in input.event ? { sessionID: input.event.sessionID } : {}),
      ...("coordinatorSessionIDs" in input.event && input.event.coordinatorSessionIDs !== undefined ? { coordinatorSessionIDs: input.event.coordinatorSessionIDs } : {}),
    }, subscription.projectFilters)
  const addressed = addressedSubscriptions(
    await Promise.all(subscriptions.map(async (subscription) => ({ id: await pushSubscriptionID(subscription.endpoint), value: subscription }))),
    input.event.audience,
    input.event.category === "approval-requested" && !("need" in input.event && ["failed", "lost", "blocked"].includes(input.event.need ?? "")),
  )
  const targets = addressed.filter(allows)
  const unsent = subscriptions.filter((subscription) => !targets.includes(subscription))
    .map((subscription): PushOutcome => ({ owner: subscription.browserSessionID, outcome: "unsent" }))
  if (targets.length === 0) {
    console.info(JSON.stringify({ component: "web-push", category: input.event.category, host: "none", targetCount: 0,
      errorClass: subscriptions.length === 0 ? "no_subscriptions" : "category_off" }))
    return unsent
  }
  const quota = input.event.category === "quota-pace" ? input.event : undefined
  const scope = input.event.category === "quota-pace" ? `quota:${quotaKey(input.event)}`
    : "offlineAt" in input.event ? `${input.event.deviceID}:${input.event.offlineAt}`
    : "overflow" in input.event ? `${input.event.deviceID}:overflow` : `${input.event.deviceID}:${input.event.noticeID ?? input.event.sessionID}`
  const relayProtocol = input.relayProtocol === 5 ? 5 : undefined
  const payload = quota === undefined ? input.event : { category: quota.category, deviceID: quota.deviceID,
    providerID: quota.providerID, windowID: quota.windowID, milestone: quota.milestone, resetAt: quota.resetAt }
  const topic = `${scope}:${input.event.category}${relayProtocol === 5 ? ":v5" : ""}`
  const message: PushMessage = {
    category: input.event.category,
    payload: new TextEncoder().encode(JSON.stringify({ ...payload, audience: undefined, relayProtocol })),
    ttl: quota === undefined ? "3600" : String(Math.max(1, Math.min(3600, Math.floor((quota.resetAt - input.now()) / 1000)))),
    urgency: input.event.category === "approval-requested" ? "high" : "normal",
    topic: base64UrlEncode(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(topic)))).slice(0, 32),
    targetCount: targets.length,
  }
  const sent = await Promise.all(targets.map(async (subscription): Promise<PushOutcome> => {
    const result = await deliver(input, input.store, subscription, message).catch((): PushTestResponse => ({ outcome: "unreachable" }))
    return { owner: subscription.browserSessionID, outcome: result.outcome }
  }))
  return [...unsent, ...sent]
}

export function sendTestPush(input: PushSender & { readonly store: PushStore; readonly subscription: PushSubscription }): Promise<PushTestResponse> {
  return deliver(input, input.store, input.subscription, { category: "test", payload: new TextEncoder().encode(JSON.stringify({ category: "test" })),
    ttl: "60", urgency: "high", targetCount: 1 })
}

async function deliver(sender: PushSender, store: PushStore, subscription: PushSubscription, message: PushMessage): Promise<PushTestResponse> {
  const outcome = { component: "web-push", category: message.category, targetCount: message.targetCount }
  if (!parsePushEndpoint({ endpoint: subscription.endpoint }).ok) {
    console.info(JSON.stringify({ ...outcome, host: "invalid", errorClass: "invalid_subscription" }))
    await store.recordFailure(subscription, true)
    return { outcome: "unreachable" }
  }
  const host = new URL(subscription.endpoint).hostname
  const send = sender.fetch
  const response = await (async () => {
    try {
      const body = await encryptWebPushPayload(message.payload, subscription.keys.p256dh, subscription.keys.auth)
      const jwt = await vapidJwt(subscription.endpoint, sender.publicKey, sender.privateKey, sender.subject, Math.floor(sender.now() / 1000))
      return await send(subscription.endpoint, { method: "POST", body: cryptoBytes(body), signal: AbortSignal.timeout(pushDeliveryTimeoutMs),
        headers: { authorization: `vapid t=${jwt}, k=${sender.publicKey}`,
          "content-encoding": "aes128gcm", "content-type": "application/octet-stream",
          ttl: message.ttl, urgency: message.urgency, ...(message.topic === undefined ? {} : { topic: message.topic }) } })
    } catch { return undefined }
  })()
  if (response === undefined) {
    console.info(JSON.stringify({ ...outcome, host, errorClass: "delivery_error" }))
    await store.recordFailure(subscription, false)
    return { outcome: "unreachable" }
  }
  console.info(JSON.stringify({ ...outcome, host, status: response.status }))
  if (response.status === 404 || response.status === 410) {
    await store.recordFailure(subscription, true)
    return { outcome: "expired", status: response.status }
  }
  if (!response.ok) {
    await store.recordFailure(subscription, false)
    return { outcome: "rejected", status: response.status }
  }
  if (subscription.failures > 0) await store.recordSuccess(subscription)
  return { outcome: "accepted", status: response.status }
}
