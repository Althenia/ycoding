import { createSignal } from "solid-js"
import { render } from "solid-js/web"
import { DiffCompare, type RevisionDiffSource } from "../src/remote/ui/diff-compare"
import { ChangesRestore, type RestoreBoundary, type RestoreOutcome, type StagedRestore } from "../src/remote/ui/changes-restore"
import { ReviewChangesPanel, type FileReviewOutcome, type ReviewableChangeFile } from "../src/remote/ui/review-changes-panel"
import "../src/styles/tokens.css"
import "../src/styles/base.css"

const root = document.getElementById("root")
if (!root) throw new Error("Fixture root missing")

const params = new URLSearchParams(location.search)
document.documentElement.dataset.theme = params.get("theme") === "light" ? "light" : "dark"

const capturedFiles = [
  {
    placementMessageID: "msg_turn_3",
    path: "src/VoicePreview.tsx",
    additions: 1,
    deletions: 1,
    status: "modified" as const,
    files: [{ path: "src/VoicePreview.tsx", additions: 1, deletions: 1, status: "modified" as const, diff: "@@ -1 +1 @@\n-if (!session) return\n+await player.preview(voice)", unavailable: false }],
  },
  {
    placementMessageID: "msg_turn_3",
    path: "src/meeting.css",
    additions: 1,
    deletions: 1,
    status: "modified" as const,
    files: [{ path: "src/meeting.css", additions: 1, deletions: 1, status: "modified" as const, diff: "@@ -1 +1 @@\n-height: auto\n+min-height: 84px", unavailable: false }],
  },
]

const workingFiles = [
  {
    placementMessageID: "working",
    path: "src/VoicePreview.tsx",
    additions: 2,
    deletions: 1,
    status: "modified" as const,
    files: [{ path: "src/VoicePreview.tsx", additions: 2, deletions: 1, status: "modified" as const, diff: "@@ -1 +1,2 @@\n-if (!session) return\n+if (!voice) return\n+await player.preview(voice)", unavailable: false }],
  },
]

declare global {
  interface Window {
    __diffLog: Array<Record<string, unknown>>
    __bumpPatchHash: () => void
    __bumpEpoch: () => void
    __setRestoreMode: (mode: "ok" | "unknown" | "unavailable") => void
    __resolveWorking?: () => void
  }
}

window.__diffLog = []

function Fixture() {
  const [epoch, setEpoch] = createSignal("ep_1")
  const [patchHash, setPatchHash] = createSignal("hash_v1")
  const [restoreMode, setRestoreMode] = createSignal<"ok" | "unknown" | "unavailable">(
    params.get("restore") === "unavailable" ? "unavailable" : params.get("restore") === "unknown" ? "unknown" : "ok",
  )
  const [workingSource, setWorkingSource] = createSignal<RevisionDiffSource>(
    params.get("working") === "loading"
      ? { status: "loading", files: [] }
      : params.get("working") === "unavailable"
        ? { status: "unavailable", files: [], reason: "Reconnect to the device to read this diff." }
        : { status: "ready", files: workingFiles },
  )

  const [staged, setStaged] = createSignal<StagedRestore>()

  window.__bumpPatchHash = () => setPatchHash((current) => `${current}_next`)
  window.__bumpEpoch = () => setEpoch((current) => `${current}_next`)
  window.__setRestoreMode = (mode) => setRestoreMode(mode)
  window.__resolveWorking = () => setWorkingSource({ status: "ready", files: workingFiles })

  const boundary = (): RestoreBoundary => ({
    sessionID: "ses_fx",
    messageID: "msg_turn_3",
    revisionEpoch: epoch(),
    label: "Voice previews · Turn 3",
    files: capturedFiles,
  })

  const reviewFiles = (): readonly ReviewableChangeFile[] => [
    { path: "src/VoicePreview.tsx", placementMessageID: "msg_turn_3", additions: 1, deletions: 1, patchHash: patchHash() },
    { path: "src/meeting.css", placementMessageID: "msg_turn_3", additions: 1, deletions: 1, patchHash: "css_v1" },
  ]

  const onUndo = async (target: RestoreBoundary): Promise<RestoreOutcome> => {
    window.__diffLog.push({ event: "undo", messageID: target.messageID, epoch: target.revisionEpoch })
    await new Promise((resolve) => setTimeout(resolve, 60))
    if (restoreMode() === "unknown") {
      return { status: "unknown", message: "Outcome unknown. Check the workspace before retrying." }
    }
    setStaged({ messageID: target.messageID, label: target.label, files: target.files.map((file) => file.path) })
    return { status: "ok" }
  }

  const onRedo = async (target: StagedRestore): Promise<RestoreOutcome> => {
    window.__diffLog.push({ event: "redo", messageID: target.messageID })
    setStaged(undefined)
    return { status: "ok" }
  }

  const onDecide = async (input: { readonly file: ReviewableChangeFile; readonly status: "reviewed" | "needs_work" | "cleared" }): Promise<FileReviewOutcome> => {
    window.__diffLog.push({ event: "review", path: input.file.path, status: input.status, patchHash: input.file.patchHash })
    await new Promise((resolve) => setTimeout(resolve, 30))
    return { status: "ok" }
  }

  return (
    <main style={{ display: "grid", gap: "24px", padding: "16px", background: "var(--yc-plane-sheet)", color: "var(--yc-ink)", "max-inline-size": "980px", margin: "0 auto" }}>
      <DiffCompare
        deviceID="dev_fx"
        sessionID="ses_fx"
        revisionEpoch={epoch()}
        turnScope="Turn 3"
        captured={capturedFiles}
        working={workingSource()}
        onOpenReview={() => window.__diffLog.push({ event: "open-review" })}
        onOpenRestore={() => window.__diffLog.push({ event: "open-restore" })}
        onOpenFile={(path) => window.__diffLog.push({ event: "open-file", path })}
      />
      <ChangesRestore
        boundary={boundary()}
        staged={staged()}
        availability={restoreMode() === "unavailable" ? "unavailable" : "available"}
        unavailableReason="Reconnect to the device to undo or redo changes."
        onUndo={onUndo}
        onRedo={onRedo}
        onBack={() => window.__diffLog.push({ event: "back-to-changes" })}
      />
      <ReviewChangesPanel
        sessionID="ses_fx"
        revisionEpoch={epoch()}
        files={reviewFiles()}
        persistence="session-local"
        onDecide={onDecide}
        onOpenDiff={(path, placementMessageID) => window.__diffLog.push({ event: "view-diff", path, placementMessageID })}
        onOpenTeamReview={() => window.__diffLog.push({ event: "team-review" })}
      />
    </main>
  )
}

render(() => <Fixture />, root)
