export function middlePath(label: string, limit = 34): string {
  if (label.length <= limit) return label
  const separator = label.includes("/") ? "/" : "\\"
  if (!label.includes(separator)) return label
  const parts = label.split(separator)
  const prefix = label.startsWith(separator.repeat(2)) ? 3 : label.startsWith(separator) ? 2 : 1
  const short = [...parts.slice(0, prefix), "…", ...parts.slice(-2)].join(separator)
  if (short.length <= limit) return short
  const end = label.length - limit + 1
  const next = label.charCodeAt(end)
  return `…${label.slice(next >= 0xdc00 && next <= 0xdfff ? end + 1 : end)}`
}
