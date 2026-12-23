import { expect, test } from "bun:test"
import { telemetryConsentAlert } from "./view-model"

test("a background consent read that failed does not warn across every screen", () => {
  expect(telemetryConsentAlert({ status: "failed", error: "Could not read telemetry consent." })).toBeUndefined()
})

test("a decision that was not saved is still reported where the user made it", () => {
  expect(telemetryConsentAlert({ status: "undecided", error: "The decision could not be saved." })).toBe("The decision could not be saved.")
  expect(telemetryConsentAlert({ status: "disabled", error: "The decision was not confirmed; it was not resent." })).toBe("The decision was not confirmed; it was not resent.")
  expect(telemetryConsentAlert({ status: "enabled" })).toBeUndefined()
})
