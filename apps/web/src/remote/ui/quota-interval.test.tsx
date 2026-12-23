import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import {
  DEFAULT_QUOTA_INTERVAL_SECONDS,
  QUOTA_INTERVAL_PRESETS,
  QuotaInterval,
  formatQuotaInterval,
  parseQuotaIntervalSeconds,
} from "./quota-interval"

test("interval presets, formatting and validation match the runtime contract", () => {
  expect(DEFAULT_QUOTA_INTERVAL_SECONDS).toBe(300)
  expect(QUOTA_INTERVAL_PRESETS.map((preset) => preset.seconds)).toEqual([60, 300, 600, 1800])
  expect(formatQuotaInterval(60)).toBe("1 minute")
  expect(formatQuotaInterval(300)).toBe("5 minutes")
  expect(formatQuotaInterval(600)).toBe("10 minutes")
  expect(formatQuotaInterval(1800)).toBe("30 minutes")
  expect(formatQuotaInterval(120)).toBe("120 seconds")
  expect(formatQuotaInterval(1)).toBe("1 second")

  expect(parseQuotaIntervalSeconds("1")).toBe(1)
  expect(parseQuotaIntervalSeconds("300")).toBe(300)
  expect(parseQuotaIntervalSeconds("86400")).toBe(86400)
  expect(parseQuotaIntervalSeconds("0")).toBeUndefined()
  expect(parseQuotaIntervalSeconds("86401")).toBeUndefined()
  expect(parseQuotaIntervalSeconds("-5")).toBeUndefined()
  expect(parseQuotaIntervalSeconds("12.5")).toBeUndefined()
  expect(parseQuotaIntervalSeconds("abc")).toBeUndefined()
  expect(parseQuotaIntervalSeconds("")).toBeUndefined()
})

test("the provider limits screen shows v3's two facts around the providers and never invents an interval", () => {
  const html = renderToString(() => (
    <QuotaInterval variant="limits" providerCount={2} lastCheckedLabel="Last checked 2 minutes ago" onRefresh={() => {}} onOpenSettings={() => {}}>
      <p>provider rows</p>
    </QuotaInterval>
  ))
  expect(html.indexOf("Quota checks")).toBeLessThan(html.indexOf("provider rows"))
  expect(html.indexOf("provider rows")).toBeLessThan(html.indexOf("Refresh quotas"))
  expect(html).toContain("Interval not reported")
  expect(html).not.toContain("5 minutes")
  expect(html).toContain(">2<")
  expect(html).toContain("Refresh interval")
  expect(html).toContain("Last checked 2 minutes ago")
  expect(html).not.toContain("quota-interval__preset")
  expect(html).not.toContain("disabled")
})

test("QuotaInterval renders settings variant with active reported interval, writable presets and error recovery", () => {
  const html = renderToString(() => (
    <QuotaInterval
      variant="settings"
      intervalSeconds={600}
      configured={true}
      status="error"
      errorMessage="Permission denied by local runtime"
      onSave={() => {}}
    />
  ))
  expect(html).toContain("Refresh provider quotas")
  expect(html).toContain("Configured interval")
  expect(html).toContain("1 minute")
  expect(html).toContain("5 minutes")
  expect(html).toContain("10 minutes")
  expect(html).toContain("30 minutes")
  expect(html).toContain('aria-pressed="true"')
  expect(html).toContain("Permission denied by local runtime")
  expect(html).toContain("Retry")
})

test("QuotaInterval distinguishes default runtime interval from configured interval", () => {
  const defaultHtml = renderToString(() => (
    <QuotaInterval variant="settings" intervalSeconds={300} configured={false} onSave={() => {}} />
  ))
  expect(defaultHtml).toContain("Default interval")
  expect(defaultHtml).not.toContain("not reported by runtime")
})
