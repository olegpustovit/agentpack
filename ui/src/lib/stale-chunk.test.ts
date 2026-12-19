// @vitest-environment node

import { afterEach, beforeEach, expect, it, vi } from "vitest"

beforeEach(() => {
  vi.resetModules()
  // Draft detection enumerates the storage keys. Keep the methods on its prototype.
  vi.stubGlobal("sessionStorage", Object.create({
    getItem(this: Record<string, string>, key: string) { return this[key] ?? null },
    setItem(this: Record<string, string>, key: string, value: string) { this[key] = value },
    removeItem(this: Record<string, string>, key: string) { delete this[key] },
    clear(this: Record<string, string>) {
      for (const key of Object.keys(this)) delete this[key]
    },
  }))
  vi.stubGlobal("navigator", { sendBeacon: () => true })
})
afterEach(() => vi.unstubAllGlobals())

it("recovers when verified or when a fresh /api/config build id disagrees", async () => {
  const reload = vi.fn()
  vi.stubGlobal("location", { reload })
  const fetchMock = vi.fn()
  vi.stubGlobal("fetch", fetchMock)

  const { recoverStaleChunk, staleChunk, checkServedBuildAndRecover } = await import("./stale-chunk")

  expect(staleChunk(new TypeError("Importing a module script failed."))).toBe(true)
  expect(staleChunk(new TypeError("Failed to fetch dynamically imported module"))).toBe(true)
  expect(staleChunk(new TypeError("Failed to fetch"))).toBe(false)

  expect(recoverStaleChunk(true)).toBe(true)
  expect(reload).toHaveBeenCalledOnce()
  expect(fetchMock).not.toHaveBeenCalled()

  reload.mockClear()
  sessionStorage.clear()
  expect(recoverStaleChunk(false, "old", "old")).toBe(false)
  expect(recoverStaleChunk(false, "old", undefined)).toBe(false)

  sessionStorage.setItem("agentpack:draft:local/s1", "half typed")
  expect(recoverStaleChunk(true)).toBe(false)
  sessionStorage.removeItem("agentpack:draft:local/s1")
  sessionStorage.setItem("agentpack:draft:local/s1:attachments", "[]")
  expect(recoverStaleChunk(true)).toBe(true)
  reload.mockClear()
  sessionStorage.clear()

  // Denied / malformed config must not reload (and must not be treated as verified).
  fetchMock.mockResolvedValueOnce(new Response("forbidden", { status: 403 }))
  await expect(checkServedBuildAndRecover("old-build")).resolves.toBe(false)
  fetchMock.mockResolvedValueOnce(new Response(JSON.stringify({ conversation_events: true }), { status: 200 }))
  await expect(checkServedBuildAndRecover("old-build")).resolves.toBe(false)
  fetchMock.mockRejectedValueOnce(new TypeError("Failed to fetch"))
  await expect(checkServedBuildAndRecover("old-build")).resolves.toBe(false)
  expect(reload).not.toHaveBeenCalled()

  // Actual gateway shape: ui_build_id string. Stale Safari/tab reloads once.
  fetchMock.mockResolvedValueOnce(new Response(JSON.stringify({
    ui_build_id: "EntryHash", conversation_events: true, conversation_config_log: true,
  }), { status: 200, headers: { "Content-Type": "application/json" } }))
  await expect(checkServedBuildAndRecover("old-build")).resolves.toBe(true)
  expect(reload).toHaveBeenCalledOnce()
  expect(fetchMock.mock.calls.at(-1)).toEqual(["/api/config", expect.objectContaining({ cache: "no-store" })])

  // Already-current tab does not reload; concurrent checks share one fetch.
  reload.mockClear()
  sessionStorage.clear()
  fetchMock.mockClear()
  let resolve!: (value: Response) => void
  fetchMock.mockReturnValueOnce(new Promise<Response>((r) => { resolve = r }))
  const a = checkServedBuildAndRecover("EntryHash")
  const b = checkServedBuildAndRecover("EntryHash")
  expect(fetchMock).toHaveBeenCalledTimes(1)
  resolve(new Response(JSON.stringify({ ui_build_id: "EntryHash" }), { status: 200 }))
  await expect(a).resolves.toBe(false)
  await expect(b).resolves.toBe(false)
  expect(reload).not.toHaveBeenCalled()
})

it("does not stick after a draft-blocked check; a later stale check can still recover", async () => {
  const reload = vi.fn()
  vi.stubGlobal("location", { reload })
  const fetchMock = vi.fn()
  vi.stubGlobal("fetch", fetchMock)
  const { checkServedBuildAndRecover } = await import("./stale-chunk")

  sessionStorage.setItem("agentpack:draft:local/s1", "half typed")
  await expect(checkServedBuildAndRecover("old-build")).resolves.toBe(false)
  expect(fetchMock).not.toHaveBeenCalled()

  sessionStorage.clear()
  fetchMock.mockResolvedValueOnce(new Response(JSON.stringify({ ui_build_id: "EntryHash" }), { status: 200 }))
  await expect(checkServedBuildAndRecover("old-build")).resolves.toBe(true)
  expect(reload).toHaveBeenCalledOnce()
  expect(fetchMock).toHaveBeenCalledWith("/api/config", expect.objectContaining({ cache: "no-store" }))
})

it("clears the in-flight slot when fetch throws before suspending", async () => {
  const reload = vi.fn()
  vi.stubGlobal("location", { reload })
  const fetchMock = vi.fn<() => Promise<Response>>(() => {
    throw new TypeError("Failed to fetch")
  })
  vi.stubGlobal("fetch", fetchMock)
  const { checkServedBuildAndRecover } = await import("./stale-chunk")

  await expect(checkServedBuildAndRecover("old-build")).resolves.toBe(false)
  fetchMock.mockImplementation(async () => new Response(JSON.stringify({ ui_build_id: "EntryHash" }), { status: 200 }))
  await expect(checkServedBuildAndRecover("old-build")).resolves.toBe(true)
  expect(reload).toHaveBeenCalledOnce()
})
