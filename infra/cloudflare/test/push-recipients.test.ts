import { expect, test } from "bun:test"
import { addressedSubscriptions, noticeAudience, pushSubscriptionID } from "../../../apps/shared/src/remote/index"

const phone = { id: "AAAAAAAAAAAAAAAAAAAAAA", value: "phone" }
const laptop = { id: "BBBBBBBBBBBBBBBBBBBBBB", value: "laptop" }
const foreign = "CCCCCCCCCCCCCCCCCCCCCC"
const owner = [phone, laptop]
const list = (excludedSubscriptionIds: readonly string[], muted = false) => ({ muted, excludedSubscriptionIds })

test("a Project left at its default reaches every subscription of the owner", () => {
  expect(addressedSubscriptions(owner, list([]), false)).toEqual(["phone", "laptop"])
})

test("one recipient turned off gets nothing and the others still do", () => {
  expect(addressedSubscriptions(owner, list([phone.id]), false)).toEqual(["laptop"])
})

test("a foreign subscription ID changes nothing and adds nobody", () => {
  expect(addressedSubscriptions(owner, list([foreign]), false)).toEqual(["phone", "laptop"])
})

test("a pending decision that reaches nobody goes to all of the owner's subscriptions, anything else to none", () => {
  for (const audience of [list([phone.id, laptop.id]), list([], true)]) {
    expect(addressedSubscriptions(owner, audience, true)).toEqual(["phone", "laptop"])
    expect(addressedSubscriptions(owner, audience, false)).toEqual([])
  }
})

test("a notice without a list goes to everyone", () => {
  expect(addressedSubscriptions(owner, undefined, false)).toEqual(["phone", "laptop"])
  expect(noticeAudience(undefined)).toEqual({})
  expect(noticeAudience({ muted: false, excludedSubscriptionIds: ["https://push.example/secret"] })).toEqual({})
})

test("a subscription ID is opaque and does not carry the endpoint", async () => {
  const id = await pushSubscriptionID("https://push.example/secret")
  expect(id).toMatch(/^[A-Za-z0-9_-]{22}$/)
  expect(id).not.toContain("secret")
})
