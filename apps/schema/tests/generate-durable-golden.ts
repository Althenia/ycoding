import legacyDurable from "./fixtures/durable-event-manifest-legacy.json"

export function durableManifestGolden() {
  const predecessor = "session.provider.request.recorded.1"
  const covered = "session.provider.request.recorded.2"
  const current = "session.provider.request.recorded.3"
  if (legacyDurable.indexOf(predecessor) === -1 || legacyDurable.includes(covered) || legacyDurable.includes(current))
    throw new Error("Invalid legacy provider-request versions in the durable golden input")
  return legacyDurable.flatMap((key) => {
    if (key === "session.revert.committed.1") return [key, "session.message.rated.1", "session.scenario.saved.1"]
    if (key === "session.task.updated.1") return [key, "session.task.updated.2"]
    if (key === "session.recall.recorded.1") return [key, "session.recall.recorded.2"]
    if (key === predecessor) return [key, covered, current]
    if (key === "session.guardrail.approved.1") return [key, "session.guardrail.approved.2"]
    if (key === "session.question.settled.1") return ["session.input.edited.1", key]
    return [key]
  })
}

if (import.meta.main) {
  if (process.argv.length > 3) throw new Error("Expected at most one domain-support.json path")
  const path = process.argv[2] ?? new URL("./fixtures/domain-support.json", import.meta.url)
  const original = await Bun.file(path).text()
  const fixture: { eventManifests?: { durable?: unknown } } | null = JSON.parse(original)
  if (!Array.isArray(fixture?.eventManifests?.durable)) throw new Error("Missing durable manifest in the support fixture")
  const serialize = (value: unknown) => `${JSON.stringify(value, null, 2)}\n`
  if (serialize(fixture) !== original) throw new Error("Expected a canonically formatted support fixture")
  const updated = serialize({
    ...fixture,
    eventManifests: { ...fixture.eventManifests, durable: durableManifestGolden() },
  })
  if (updated !== original) await Bun.write(path, updated)
}
