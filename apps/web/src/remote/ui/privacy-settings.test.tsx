import { expect, test } from "bun:test"
import { renderToString } from "solid-js/web"
import { RemoteProvider } from "../context"
import { createRemoteHttp } from "../http"
import { createRemoteStore, type RemoteStoreState } from "../store"
import { PermissionSettings } from "./settings"

function renderPrivacy(
  patch: Partial<RemoteStoreState> = {},
  props: {
    readonly capabilities?: Readonly<Record<string, unknown>>
    readonly machine?: string
    readonly onOpenDiagnostics?: () => void
    readonly onOpenSettingsUrl?: (url: string) => void
  } = {},
): string {
  const previousWindow = Object.getOwnPropertyDescriptor(globalThis, "window")
  Object.defineProperty(globalThis, "window", { configurable: true, value: { location: { search: "" } } })
  const store = createRemoteStore({
    http: createRemoteHttp(),
    createTransport: () => {
      throw new Error("Rendering must not connect")
    },
  })
  try {
    store.container.setState((current) => ({ ...current, ...patch }))
    return renderToString(() => (
      <RemoteProvider createStore={() => ({ ...store, load: async () => {} })}>
        <PermissionSettings
          capabilities={props.capabilities}
          machine={props.machine}
          onOpenDiagnostics={props.onOpenDiagnostics}
          onOpenSettingsUrl={props.onOpenSettingsUrl}
        />
      </RemoteProvider>
    ))
  } finally {
    store.dispose()
    if (previousWindow) Object.defineProperty(globalThis, "window", previousWindow)
    else Reflect.deleteProperty(globalThis, "window")
  }
}

test("Privacy #61 renders actual Mac grant rows from capability contracts without inventing statuses", () => {
  const html = renderPrivacy(
    {
      transport: { kind: "open" },
      telemetryConsent: { status: "enabled", consent: { enabled: true, noticeVersion: 1, decidedAt: 1 } },
    },
    {
      machine: "Studio Mac",
      capabilities: { accessibility: "granted", screenRecording: "missing", microphone: "unsupported" },
      onOpenSettingsUrl: () => {},
    },
  )
  expect(html).toContain("On this Mac")
  expect(html).toContain("Studio Mac")
  expect(html).toContain("Accessibility")
  expect(html).toContain("Available")
  expect(html).toContain("Screen Recording")
  expect(html).toContain("Off")
  expect(html).toContain("Microphone")
  expect(html).toContain("Unsupported")
  expect(html).toContain("Open Settings for Screen Recording")
  expect(html).not.toContain("Open Settings for Accessibility")
  expect(html).not.toContain("Open Settings for Microphone")
  expect(html).not.toContain("Preview only")
})

test("Privacy #61 keeps unchecked capability rows honest when no device capabilities have arrived", () => {
  const html = renderPrivacy({
    transport: { kind: "closed", code: 1000, reason: "closed", retryable: false },
    telemetryConsent: { status: "undecided" },
  })
  expect(html).toContain("On this Mac")
  expect(html).toContain("Accessibility")
  expect(html).toContain("Screen Recording")
  expect(html).toContain("Microphone")
  expect(html).toContain("Not checked")
  expect(html).not.toContain("Open Settings for Accessibility")
  expect(html).not.toContain("Open Settings for Screen Recording")
  expect(html).not.toContain("Open Settings for Microphone")
})

test("Privacy #61 exposes Data local measurements consent, Diagnostics link, and preserves saved rules", () => {
  const html = renderPrivacy(
    {
      transport: { kind: "open" },
      telemetryConsent: { status: "disabled", consent: { enabled: false, noticeVersion: 1, decidedAt: 1 } },
    },
    {
      onOpenDiagnostics: () => {},
    },
  )
  expect(html).toContain("Data")
  expect(html).toContain("Save local measurements")
  expect(html).toContain("Off")
  expect(html).toContain("Diagnostics")
  expect(html).toContain("Review saved rules")
  expect(html).toContain('aria-controls="permission-settings-rules"')
  expect(html).toContain("Saved permissions are managed in YCoding on the enrolled machine.")
})
