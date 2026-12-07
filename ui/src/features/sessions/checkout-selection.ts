export function selectCheckout(
  keys: string[], selected: ReadonlySet<string>, anchor: string | undefined, key: string,
  gesture: "range" | "toggle" | "single",
): Set<string> {
  if (gesture === "range" && anchor !== undefined) {
    const first = keys.indexOf(anchor)
    const last = keys.indexOf(key)
    if (first >= 0 && last >= 0) return new Set(keys.slice(Math.min(first, last), Math.max(first, last) + 1))
  }
  if (gesture !== "toggle") return new Set([key])
  const next = new Set(selected)
  if (next.has(key)) next.delete(key)
  else next.add(key)
  return next
}
