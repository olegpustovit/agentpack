import { flushTelemetry } from "./telemetry"

export const staleChunk = (error: unknown) => error instanceof Error && /Importing a module script failed|Failed to fetch dynamically imported module|error loading dynamically imported module/i.test(error.message)

function hasComposerDraft() {
  try {
    for (const key of Object.keys(sessionStorage)) {
      if (!key.startsWith("agentpack:draft:")) continue
      const value = sessionStorage.getItem(key)
      if (value && value !== "[]") return true
    }
  } catch {
    return true
  }
  return false
}

// Reload once for a missing chunk. verified=vite:preloadError (sync). Draft keys: agentpack:draft:<machine>/<id>.
export function recoverStaleChunk(verified: boolean, running?: string, served?: string): boolean {
  try {
    if (hasComposerDraft()) return false
    if (!verified && (!running || !served || running === served)) return false
    if (Date.now() - Number(sessionStorage.getItem("agentpack:reloaded") ?? 0) < 10_000) return false
    sessionStorage.setItem("agentpack:reloaded", String(Date.now()))
  } catch {
    return false
  }
  flushTelemetry(true)
  location.reload()
  return true
}

// Safari has no vite:preloadError. configQuery is staleTime:Infinity, so fetch a fresh build id.
// Failed/denied fetches return false and must not swallow Vite's rejection (callers never preventDefault on false).
let checking: Promise<boolean> | undefined
export function checkServedBuildAndRecover(running?: string): Promise<boolean> {
  if (checking) return checking
  // Guards before creating the in-flight promise: a sync finally inside the async IIFE used to clear
  // `checking` before assignment, leaving the settled false promise stuck forever after a draft.
  if (!running || hasComposerDraft()) return Promise.resolve(false)
  const request = (async () => {
    const res = await fetch("/api/config", { cache: "no-store", headers: { Accept: "application/json" } })
    if (!res.ok) return false
    const data: unknown = await res.json()
    const served = data && typeof data === "object" && typeof (data as { ui_build_id?: unknown }).ui_build_id === "string"
      ? (data as { ui_build_id: string }).ui_build_id
      : undefined
    return recoverStaleChunk(false, running, served)
  })().catch(() => false)
  checking = request
  void request.finally(() => { if (checking === request) checking = undefined })
  return request
}
