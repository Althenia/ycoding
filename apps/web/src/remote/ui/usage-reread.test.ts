import { expect, test } from "bun:test"
import { keepUsageCurrent, usageRereadMs } from "./usage-reread"

function harness(provider: { state: string }) {
  const card = { state: "", reads: 0 }
  const listeners = new Set<() => void>()
  const scheduled: { run: () => void; ms: number; repeat: boolean }[] = []
  const page = {
    visibilityState: "visible" as DocumentVisibilityState,
    addEventListener: (_: string, listener: EventListenerOrEventListenerObject) => void listeners.add(listener as () => void),
    removeEventListener: (_: string, listener: EventListenerOrEventListenerObject) => void listeners.delete(listener as () => void),
  }
  const add = (run: () => void, ms: number, repeat: boolean) => {
    const item = { run, ms, repeat }
    scheduled.push(item)
    return () => void scheduled.splice(scheduled.indexOf(item), 1)
  }
  const held: (() => void)[] = []
  const keeper = keepUsageCurrent(
    () => {
      card.reads += 1
      card.state = provider.state
      return held.length === 0 ? undefined : new Promise<void>((resolve) => held.push(resolve))
    },
    page,
    { every: (run, ms) => add(run, ms, true), later: (run, ms) => add(run, ms, false) },
  )
  const settle = () => new Promise((resolve) => setTimeout(resolve, 0))
  return {
    card,
    keeper,
    held,
    scheduled,
    async tick(ms: number) {
      scheduled.filter((item) => item.ms === ms).forEach((item) => item.run())
      await settle()
    },
    async show(state: DocumentVisibilityState) {
      page.visibilityState = state
      listeners.forEach((listener) => listener())
      await settle()
    },
  }
}

test("an open card shows the provider's recovery without a reload", async () => {
  const provider = { state: "stale" }
  const page = harness(provider)
  await page.tick(usageRereadMs)
  expect(page.card.state).toBe("stale")
  provider.state = "available"
  await page.tick(usageRereadMs)
  expect(page.card.state).toBe("available")
})

test("a hidden page reads nothing and rereads at once on return", async () => {
  const page = harness({ state: "available" })
  await page.show("hidden")
  await page.tick(usageRereadMs)
  expect(page.card.reads).toBe(0)
  await page.show("visible")
  expect(page.card.reads).toBe(1)
})

test("one read runs at a time and a stopped card reads no more", async () => {
  const page = harness({ state: "available" })
  page.held.push(() => {})
  await page.tick(usageRereadMs)
  await page.tick(usageRereadMs)
  expect(page.card.reads).toBe(1)
  page.keeper.stop()
  expect(page.scheduled).toHaveLength(0)
})

test("a user's check is followed by two early rereads", async () => {
  const page = harness({ state: "available" })
  page.keeper.afterCheck()
  page.keeper.afterCheck()
  await page.tick(2_000)
  await page.tick(10_000)
  expect(page.card.reads).toBe(2)
})
