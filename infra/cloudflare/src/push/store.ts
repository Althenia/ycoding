import type { CoordinationPushFilter, PushCategories, PushKeys, PushProjectFilter, PushRegistration, PushRenewal } from "../../../../apps/shared/src/remote/index"

export type PushSubscription = {
  readonly endpoint: string
  readonly keys: PushKeys
  readonly categories: PushCategories
  readonly coordinationFilter?: CoordinationPushFilter
  readonly projectFilters?: readonly PushProjectFilter[]
  readonly accountID: string
  readonly browserSessionID: string
  readonly createdAt: number
  readonly failures: number
}

type PushTestClaim = { readonly status: "missing" } | { readonly status: "limited" } | { readonly status: "claimed"; readonly subscription: PushSubscription }

export type PushStore = {
  readonly upsert: (accountID: string, browserSessionID: string, input: PushRegistration, now: number, label?: string) => Promise<boolean>
  readonly renew: (accountID: string, browserSessionID: string, input: PushRenewal, now: number) => Promise<"written" | "missing" | "unauthorized">
  readonly remove: (accountID: string, endpoint: string) => Promise<void>
  readonly list: (accountID: string) => Promise<readonly PushSubscription[]>
  readonly describe: (accountID: string) => Promise<readonly { readonly endpoint: string; readonly browserSessionID: string; readonly label?: string; readonly lastUsedAt: number }[]>
  readonly claimTest: (accountID: string, endpoint: string, now: number) => Promise<PushTestClaim>
  readonly recordFailure: (subscription: PushSubscription, permanent: boolean) => Promise<void>
  readonly recordSuccess: (subscription: PushSubscription) => Promise<void>
}
