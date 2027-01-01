import type { AssistantPart } from "../projection"
import { imageResults } from "./image-results"
import { videoResults } from "./video-results"

export function mediaLabels(part: Extract<AssistantPart, { kind: "tool" }>): readonly string[] {
  return [...imageResults(part), ...videoResults(part)].map(item => item.label)
}
