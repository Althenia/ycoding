import type { SessionAutonomyView } from "@ycoding-ai/client"
import { For } from "solid-js"
import { useTheme } from "../../context/theme"
import { readableForeground } from "../../theme/component"
import { approvalChip } from "../../util/session-autonomy"

export type ModeChip = {
  key: "goal" | "autonomy" | "defer" | "review"
  label: string;
  tone: "off" | "on" | "warning" | "danger"
}

export function modeChips(input: {
  autonomy?: SessionAutonomyView;
  guardrailPending?: boolean
  machineAwake?: boolean
  review?: number
}): ModeChip[] {
  const active = input.autonomy?.goal?.status === "active"
  const deferred = input.autonomy?.effective?.deferred
  const approval = approvalChip(input.autonomy)
  return [
    {
      key: "goal",
      label: active ? "goal" : "goal off",
      tone: active ? "on" : "off",
    },
    { key: "autonomy", label: approval.label, tone: approval.tone === "yolo" ? "danger" : approval.tone === "auto" ? "warning" : "off" },
    ...(deferred
      ? [
          {
            key: "defer" as const,
            label: "deferred",
            tone: "on" as const,
          },
        ]
      : []),
    ...(input.review
      ? [
          {
            key: "review" as const,
            label: `review ${input.review}`,
            tone: "warning" as const,
          },
        ]
      : []),
  ]
}

export function ModeChips(props: {
  autonomy?: SessionAutonomyView;
  guardrailPending?: boolean
  machineAwake?: boolean
  review?: number
  keys?: readonly ModeChip["key"][]
  onOpenApproval?: () => void
}) {
  const { theme } = useTheme()
  const style = (tone: ModeChip["tone"]) => {
    if (tone === "danger")
      return {
        fg: readableForeground(theme.text.action.destructive.default, theme.background.action.destructive.default),
        bg: theme.background.action.destructive.default,
      }
    if (tone === "on") return { fg: theme.text.action.primary.focused, bg: theme.background.action.primary.focused }
    if (tone === "warning")
      return {
        fg: readableForeground(theme.text.action.primary.focused, theme.text.feedback.warning.default),
        bg: theme.text.feedback.warning.default,
      }
    return { fg: theme.text.subdued }
  }

  return (
    <For
      each={modeChips({
        autonomy: props.autonomy,
        guardrailPending: props.guardrailPending,
        machineAwake: props.machineAwake,
        review: props.review,
      }).filter((chip) => !props.keys || props.keys.includes(chip.key))}
    >
      {(chip) => <text
        wrapMode="none"
        flexShrink={0}
        fg={style(chip.tone).fg}
        onMouseUp={chip.key === "autonomy" ? props.onOpenApproval : undefined}
      >
        <span style={style(chip.tone)}>{chip.tone === "off" ? chip.label : ` ${chip.label} `}</span>
      </text>}
    </For>
  )
}
