import { createMemo, onCleanup, Show } from "solid-js"
import type { MeetingSnapshot } from "../../../../shared/src/protocol/generated/v5/ycoding/v5/meeting_pb"
import { textOf, validLabel, validMeet, type Join, type MeetingReadiness } from "../meeting"

function route(snapshot?: MeetingSnapshot, defaults?: MeetingReadiness) {
  return {
    provider: textOf(snapshot?.liveProvider) ?? defaults?.provider,
    model: textOf(snapshot?.liveModel) ?? defaults?.model,
    profile: textOf(snapshot?.liveProfile) ?? defaults?.profile,
    voice: textOf(snapshot?.voice) ?? defaults?.voice,
  }
}

export function createJoinTarget(draft: () => Join, readiness: () => MeetingReadiness | undefined, room: () => MeetingSnapshot | undefined, context: () => readonly unknown[]) {
  const profile = () => room() ? route(room()) : route(undefined, readiness())
  const identity = createMemo(() => {
    const current = room()
    return JSON.stringify([draft(), profile(), readiness(), textOf(current?.meetingId), textOf(current?.sessionId), current?.revision.toString(), ...context()])
  })
  const revision = createMemo(() => ({ identity: identity() }))
  let active = true
  onCleanup(() => { active = false })
  const take = () => {
    if (!active || !validMeet(draft().meet)) return undefined
    const selected = revision()
    const expected = profile()
    return (snapshot: MeetingSnapshot) => {
      if (!active || selected !== revision()) return false
      const actual = route(snapshot)
      return expected.provider === actual.provider && expected.profile === actual.profile && expected.model === actual.model && expected.voice === actual.voice
    }
  }
  return { input: draft, take, profile }
}

export function MeetTarget(props: { value: Join; profile?: Pick<MeetingReadiness, "provider" | "profile" | "model" | "voice"> }) {
  const details = () => [props.profile?.provider, props.profile?.model, props.profile?.profile, props.profile?.voice].filter(value => value && validLabel(value)).join(" · ")
  const speaking = () => props.value.speaking_enabled && ["when-addressed", "active"].includes(props.value.mode)
  return <Show when={validMeet(props.value.meet)}>
    <div class="meeting-target">
      <strong>Google Meet · <bdi>{props.value.meet.slice(-12)}</bdi></strong>
      <Show when={details()} fallback={<span>Voice profile not reported</span>}>{text => <span>{text()}</span>}</Show>
      <span>Others will see the participant. {speaking() ? "Everyone can hear its replies." : "Room speech is off."} The provider processes everyone’s audio together.</span>
    </div>
  </Show>
}
