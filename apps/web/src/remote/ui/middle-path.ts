export function middlePath(label: string, limit = 34): string {
  if (label.length <= limit || !label.includes("/")) return label
  const parts = label.split("/")
  const short = [...parts.slice(0, label.startsWith("/") ? 2 : 1), "…", ...parts.slice(-2)].join("/")
  if (short.length <= limit) return short
  return `…${label.slice(1 - limit)}`
}
