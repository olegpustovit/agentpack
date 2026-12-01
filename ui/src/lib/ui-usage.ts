import { breadcrumb } from "./telemetry"

type UseRow = { id: string; route: string; device: string; n: number }

const uses = new Map<string, UseRow>()
let routeOf = () => ""
let lastView = ""
let pulse: ReturnType<typeof setInterval> | undefined

export function bindUsage(route: () => string) {
  routeOf = route
  clearInterval(pulse)
  pulse = setInterval(() => flushUses(), 300_000)
  document.addEventListener("visibilitychange", () => { if (document.hidden) flushUses(true) })
  window.addEventListener("pagehide", () => flushUses(true))
}

export function use(id: string) {
  if (!id) return
  const route = routeOf() || "/", device = matchMedia("(max-width:760px)").matches ? "phone" : "desktop", key = `${id}\0${route}\0${device}`
  const row = uses.get(key)
  if (row) row.n++
  else uses.set(key, { id, route, device, n: 1 })
  breadcrumb({ kind: "click", name: id.slice(0, 80) })
}

export function trackView(route: string) {
  if (!route || route === lastView) return
  lastView = route
  use(`view.${route.replace(/[$_]/g, "").replace(/[^a-z0-9.-]+/gi, ".").replace(/^\.+|\.+$/g, "").toLowerCase().slice(0, 58) || "root"}`)
}

export function flushUses(beacon = false) {
  const chunk = [...uses.values()]
  uses.clear()
  while (chunk.length) {
    const uses = chunk.splice(0, 200)
    const body = JSON.stringify({ events: [], uses })
    if (beacon && navigator.sendBeacon?.("/api/telemetry", new Blob([body], { type: "application/json" }))) continue
    void fetch("/api/telemetry", { method: "POST", headers: { "Content-Type": "application/json" }, body, keepalive: beacon }).catch(() => {})
  }
}
