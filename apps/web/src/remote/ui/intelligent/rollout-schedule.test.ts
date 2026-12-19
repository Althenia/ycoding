import { expect, test } from "bun:test"
import { AtelierStream } from "@ycoding-ai/remote/atelier"
import { detectRolloutInputs, rolloutSchedule } from "./rollout-schedule"

const corpus = (name: string) => Bun.file(new URL(`../../../../../schema/tests/fixtures/ui-v2/${name}.md`, import.meta.url)).text()

test("rolloutSchedule distributes exact integers and assigns remainder to the earliest days", () => {
  const even = rolloutSchedule(50, 5)
  expect(even).toBeDefined()
  expect(even!.daily).toEqual([10, 10, 10, 10, 10])
  expect(even!.cumulative).toEqual([10, 20, 30, 40, 50])
  expect(even!.summary).toBe("Invite 10 people per day to reach 50 in 5 days.")

  const uneven = rolloutSchedule(50, 7)
  expect(uneven).toBeDefined()
  expect(uneven!.daily).toEqual([8, 7, 7, 7, 7, 7, 7])
  expect(uneven!.cumulative).toEqual([8, 15, 22, 29, 36, 43, 50])
  expect(uneven!.cumulative.at(-1)).toBe(50)
  expect(uneven!.summary).toBe("Invite 7–8 people per day to reach 50 in 7 days.")

  const sparse = rolloutSchedule(10, 14)
  expect(sparse).toBeDefined()
  expect(sparse!.daily.slice(0, 10)).toEqual(Array(10).fill(1))
  expect(sparse!.daily.slice(10)).toEqual([0, 0, 0, 0])
  expect(sparse!.cumulative.at(-1)).toBe(10)

  const single = rolloutSchedule(500, 1)
  expect(single).toBeDefined()
  expect(single!.daily).toEqual([500])
  expect(single!.cumulative).toEqual([500])
  expect(single!.summary).toBe("Invite 500 people per day to reach 500 in 1 day.")
})

test("rolloutSchedule rejects out-of-range, non-integer, or off-step inputs", () => {
  expect(rolloutSchedule(0, 5)).toBeUndefined()
  expect(rolloutSchedule(510, 5)).toBeUndefined()
  expect(rolloutSchedule(55, 5)).toBeUndefined()
  expect(rolloutSchedule(50, 0)).toBeUndefined()
  expect(rolloutSchedule(50, 15)).toBeUndefined()
  expect(rolloutSchedule(50, 2.5)).toBeUndefined()
  expect(rolloutSchedule(Number.NaN, 5)).toBeUndefined()
})

test("detectRolloutInputs matches real people/days slider specs and ignores unrelated specs", async () => {
  const bike = AtelierStream.compile(await corpus("bicycle")).blocks[0]!
  expect(detectRolloutInputs(bike.spec)).toBeUndefined()

  const rolloutMd = [
    "```ycoding-ui",
    JSON.stringify({
      v: 2,
      op: "create",
      id: "beta-rollout",
      kind: "simulator",
      title: "Beta invitations",
      fallback: "Invite 10 people per day to reach 50 in 5 days.",
      inputs: [
        { id: "people", type: "slider", label: "People", min: 10, max: 500, step: 10, default: 50 },
        { id: "days", type: "slider", label: "Days", min: 1, max: 14, step: 1, default: 5 },
      ],
      nodes: [
        { id: "per-day", label: "Per day", round: 1, expr: { op: "div", args: [{ ref: "people" }, { ref: "days" }] } },
      ],
      views: [
        { id: "out", type: "values", items: ["per-day"] },
      ],
    }),
    "```",
  ].join("\n")
  const rollout = AtelierStream.compile(rolloutMd).blocks[0]!
  expect(detectRolloutInputs(rollout.spec)).toEqual({ peopleID: "people", daysID: "days" })
})
