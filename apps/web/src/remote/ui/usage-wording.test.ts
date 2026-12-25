import { describe, expect, test } from "bun:test"
import { Glob } from "bun"
import ts from "typescript"
import { createSessionView } from "../projection"
import { footerStatus, sessionCostText } from "./status-footer-model"
import { costCoverage, inclusiveCostText, unitCostLines } from "./usage-accounting"
import { providerLimitStatus, reportCostText, visibleProviders, type UsageProvider } from "./usage-model"

const provider = (status: UsageProvider["status"], extra: Partial<UsageProvider> = {}): UsageProvider =>
  ({ providerID: "openai", label: "OpenAI", status, source: "provider_api", stability: "stable", updatedAt: Date.UTC(2026, 11, 16, 14, 5), windows: [], ...extra })

describe("recorded cost wording", () => {
  test("the family screenshot reads $167.65 recorded with 927 of 4,022 requests priced", () => {
    const family = { cost: 167.6525095, costCoverage: { pricedRequests: 927, unpricedRequests: 3095 } }
    expect(reportCostText(family)).toBe("$167.65 recorded")
    expect(costCoverage({ known: family.cost, ...family.costCoverage })).toBe("927 of 4,022 requests priced")
  })

  test("the seven-day Overview amount stays its own fully priced value", () => {
    expect(reportCostText({ cost: 213.32, costCoverage: { pricedRequests: 4653, unpricedRequests: 0 } })).toBe("$213.32")
  })

  test("requests without any price never render $0.00", () => {
    expect(reportCostText({ costCoverage: { pricedRequests: 0, unpricedRequests: 12 } })).toBe("No prices for these 12 requests")
    expect(sessionCostText({ costCoverage: { pricedRequests: 0, unpricedRequests: 2 } })).toBe("No prices for these 2 requests")
  })

  test("catalog estimates are labelled estimated and confirmed zero stays $0.00", () => {
    expect(reportCostText({ cost: 2, costProvenance: "current_catalog", costCoverage: { pricedRequests: 2, unpricedRequests: 0 } })).toBe("$2.00 estimated")
    expect(sessionCostText({ cost: 0, costCoverage: { pricedRequests: 2, unpricedRequests: 0 } })).toBe("$0.00")
  })

  test("a partly priced Session total names what it is and a previously confirmed total stays unmarked", () => {
    expect(sessionCostText({ cost: 0.14, costCoverage: { pricedRequests: 3, unpricedRequests: 1 } })).toBe("$0.14 recorded")
    expect(sessionCostText({ cost: 0.14, costCoverage: { pricedRequests: 3, unpricedRequests: 0 } })).toBe("$0.14")
  })

  test("prompt and task costs state bounds and coverage instead of a generic qualifier", () => {
    const partial = { known: 0.25, pricedRequests: 1, unpricedRequests: 1, provenance: "recorded" as const }
    const lines = unitCostLines({ settled: false, complete: false, cost: partial, main: partial, children: { pricedRequests: 0, unpricedRequests: 0 }, helpers: [] })
    expect(lines[0]).toBe("Prompt cost $0.25 recorded · so far")
    expect(lines).toContain("1 of 2 requests priced")
    const task = { sessionID: "ses_child", status: "settled", attribution: "complete", history: "partial",
      total: { cost: { known: 0.5, total: 0.5, pricedRequests: 2, unpricedRequests: 0 } }, main: { cost: { pricedRequests: 0, unpricedRequests: 0 } }, children: { cost: { pricedRequests: 0, unpricedRequests: 0 } }, helpers: [] }
    expect(inclusiveCostText(task as unknown as Parameters<typeof inclusiveCostText>[0])).toBe("at least $0.50")
  })
})

describe("provider limits", () => {
  test("accounts requiring sign-in and providers without limits stay on the page", () => {
    const providers = [provider("unauthorized"), provider("unsupported", { providerID: "ollama", label: "Ollama" }), provider("available", { source: "local_session" })]
    expect(visibleProviders(providers).map((item) => item.status)).toEqual(["unauthorized", "unsupported"])
  })

  test("each provider state has its own sentence and action", () => {
    const now = Date.UTC(2026, 11, 16, 14, 30)
    expect(providerLimitStatus(provider("unauthorized"), "UTC")).toEqual({ text: "Sign in to OpenAI to see limits", action: "sign-in" })
    expect(providerLimitStatus(provider("unsupported"), "UTC")).toEqual({ text: "OpenAI does not provide limits for this account type." })
    expect(providerLimitStatus(provider("available", { source: "response_headers" }), "UTC")).toEqual({ text: "Limits appear after the first response that includes quota data." })
    const saved = provider("stale", { message: "The latest check timed out.", windows: [{ id: "5h", label: "5 hours", unit: "percent", used: 40 }] })
    expect(providerLimitStatus(saved, "UTC")).toEqual({ text: "Last checked successfully at 14:05 UTC. The latest check timed out.", action: "retry" })
    expect(providerLimitStatus(provider("error", { message: "OpenAI returned HTTP 503." }), "UTC")).toEqual({ text: "OpenAI returned HTTP 503.", action: "retry" })
    expect(providerLimitStatus(provider("available", { windows: saved.windows, updatedAt: now }), "UTC")).toBeUndefined()
  })
})

test("a response without cache counts omits the footer cache value", () => {
  const model = { providerID: "synthetic", id: "editor" }
  const meters = footerStatus({ ...createSessionView("ses_a"), model, contextWindow: { model, used: 10, limit: 100 } }, undefined).meters
  expect(meters.map((item) => item.key)).toEqual(["context"])
})

const banned = /\bunreported\b|\bincomplete\b/i
const generic = /^(Not reported|Partial data|Unavailable|Loading…|Something went wrong|The backend did not confirm the operation|Queued for preparation)\.?$/

function productText(file: string, source: string) {
  const texts: string[] = []
  const visit = (node: ts.Node): void => {
    if (ts.isLiteralTypeNode(node) || ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) return
    if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node) || ts.isTemplateHead(node) || ts.isTemplateMiddle(node) || ts.isTemplateTail(node) || ts.isJsxText(node))
      texts.push(node.text.trim())
    ts.forEachChild(node, visit)
  }
  visit(ts.createSourceFile(file, source, ts.ScriptTarget.Latest, true, file.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS))
  return texts.filter((text) => text !== "")
}

test("product text in the Web client avoids ambiguous status words", async () => {
  const root = new URL("../../", import.meta.url).pathname
  const offenders: string[] = []
  for await (const file of new Glob("{remote,ui,pwa}/**/*.{ts,tsx}").scan(root)) {
    if (/\.test\.tsx?$/.test(file)) continue
    const text = productText(file, await Bun.file(root + file).text())
    offenders.push(...text.filter((value) => value !== "· incomplete").filter((value) => generic.test(value) || banned.test(value) && /\s|^[A-Z]/.test(value)).map((value) => `${file}: ${value}`))
  }
  expect(offenders).toEqual([])
})
