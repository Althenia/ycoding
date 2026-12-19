export const ASSEMBLE_MS = 740
export const MODEL_MS = 450

export const motionAllowed = () => document.documentElement.dataset.animations !== "off" && !matchMedia("(prefers-reduced-motion: reduce)").matches

export function settle(from: number, to: number, elapsed: number, duration: number): number {
  const progress = Math.min(1, Math.max(0, elapsed / duration))
  return progress >= 1 ? to : from + (to - from) * (1 - (1 - progress) ** 3.5)
}
