import type { AtelierSpec } from "@ycoding-ai/remote/atelier"

export type RolloutSchedule = {
  readonly people: number
  readonly days: number
  readonly low: number
  readonly remainder: number
  readonly daily: readonly number[]
  readonly cumulative: readonly number[]
  readonly summary: string
}

export type RolloutInputs = {
  readonly peopleID: string
  readonly daysID: string
}

export function rolloutSchedule(people: number, days: number): RolloutSchedule | undefined {
  if (!Number.isInteger(people) || !Number.isInteger(days)) return undefined
  if (people < 10 || people > 500 || people % 10 !== 0) return undefined
  if (days < 1 || days > 14) return undefined
  const low = Math.floor(people / days)
  const remainder = people % days
  const daily: number[] = []
  const cumulative: number[] = []
  let total = 0
  for (let index = 0; index < days; index++) {
    const count = low + (index < remainder ? 1 : 0)
    total += count
    daily.push(count)
    cumulative.push(total)
  }
  const range = remainder > 0 ? `${low}–${low + 1}` : `${low}`
  const unit = days === 1 ? "day" : "days"
  return {
    people,
    days,
    low,
    remainder,
    daily,
    cumulative,
    summary: `Invite ${range} people per day to reach ${people} in ${days} ${unit}.`,
  }
}

export function detectRolloutInputs(spec: AtelierSpec.Spec): RolloutInputs | undefined {
  const people = spec.inputs.find(input =>
    input.id === "people"
    && input.control.type === "slider"
    && input.control.min >= 10
    && input.control.max <= 500
    && input.control.step === 10
  )
  const days = spec.inputs.find(input =>
    input.id === "days"
    && input.control.type === "slider"
    && input.control.min >= 1
    && input.control.max <= 14
    && input.control.step === 1
  )
  if (!people || !days) return undefined
  return { peopleID: people.id, daysID: days.id }
}
