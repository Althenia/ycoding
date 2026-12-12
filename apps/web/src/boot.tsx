import { ErrorBoundary, type JSX } from "solid-js"
import type { CrashCategory } from "./lib/crash"

export type RecordCrash = (category: CrashCategory) => boolean

/** Starts the application and records a failure that prevents it from starting, then lets it propagate unchanged. */
export function boot<Root>(options: { readonly record: RecordCrash; readonly root: Root | null; readonly start: (root: Root) => void }): void {
  if (!options.root) {
    options.record("boot")
    throw new Error("Missing application root")
  }
  try {
    options.start(options.root)
  } catch (error) {
    options.record("boot")
    throw error
  }
}

/** Records a render failure that no inner boundary handled, then rethrows it so the failure surfaces as before. */
export function RootBoundary(props: { readonly record: RecordCrash; readonly children: JSX.Element }): JSX.Element {
  return (
    <ErrorBoundary
      fallback={(error: unknown) => {
        props.record("root_render")
        throw error
      }}
    >
      {props.children}
    </ErrorBoundary>
  )
}
