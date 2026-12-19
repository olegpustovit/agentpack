import { afterEach, beforeEach, expect, it, vi } from "vitest"

beforeEach(async () => {
  vi.resetModules()
  vi.useFakeTimers()
  vi.setSystemTime(60_000)
  vi.stubGlobal("fetch", vi.fn(async () => new Response(null, { status: 204 })))
  vi.stubGlobal("matchMedia", vi.fn(() => ({ matches: false })))
  const { setUseHandler } = await import("./telemetry")
  const { use, bindUsage } = await import("./ui-usage")
  setUseHandler(use)
  bindUsage(() => "/sessions/$machine/$sessionId")
})
afterEach(() => {
  vi.clearAllTimers()
  vi.useRealTimers()
  vi.unstubAllGlobals()
  document.body.innerHTML = ""
})

function batches() {
  return vi.mocked(fetch).mock.calls.flatMap(([, options]) => JSON.parse(String(options?.body)).events ?? [])
}

function useBatches() {
  return vi.mocked(fetch).mock.calls.flatMap(([, options]) => JSON.parse(String(options?.body)).uses ?? [])
}

it("keeps only the last 30 breadcrumbs and correlates the last API trace", async () => {
  const { breadcrumb, traceRequest, recordAPI, reportError, flushTelemetry } = await import("./telemetry")
  for (let n = 0; n < 40; n++) breadcrumb({ kind: "click", name: String(n) })
  const trace = traceRequest()
  recordAPI("GET", "/api/sessions?secret=telemetry-fixture-secret", trace, 200)
  traceRequest() // A request still in flight has no breadcrumb.
  reportError(new Error("component failed"))
  flushTelemetry()
  const [event] = batches()
  expect(event.breadcrumbs).toHaveLength(30)
  expect(event.breadcrumbs[0].name).toBe("11")
  expect(event.breadcrumbs.at(-1)).toMatchObject({ kind: "api", name: "GET /api/sessions", trace_id: trace.slice(3, 35), status: 200 })
  expect(event.traceparent).toBe(trace)
  expect(JSON.stringify(event)).not.toContain("telemetry-fixture-secret")
})

it("deduplicates ten seconds, limits twenty per minute and batches flushes", async () => {
  const { reportError, flushTelemetry } = await import("./telemetry")
  reportError(new Error("same failure"))
  reportError(new Error("same failure"))
  await vi.advanceTimersByTimeAsync(200)
  expect(batches()).toHaveLength(1)
  await vi.advanceTimersByTimeAsync(9800)
  reportError(new Error("same failure"))
  for (let n = 0; n < 30; n++) reportError(new Error(`failure ${n}`))
  flushTelemetry()
  expect(batches()).toHaveLength(20)
  expect(vi.mocked(fetch).mock.calls.every(([, options]) => JSON.parse(String(options?.body)).events.length <= 5)).toBe(true)
  await vi.advanceTimersByTimeAsync(50_000)
  reportError(new Error("new minute"))
  flushTelemetry()
  expect(batches()).toHaveLength(21)
})

it("reports only network failures and server errors with no response text", async () => {
  const { api } = await import("./api")
  const { reportError } = await import("./telemetry")
  for (const status of [200, 400, 401, 404, 409, 429, 500, 502]) {
    vi.mocked(fetch).mockResolvedValueOnce(new Response("telemetry-fixture-secret response", { status }))
    await api(`/api/status-${status}`).catch(reportError)
  }
  vi.mocked(fetch).mockRejectedValueOnce(new Error("telemetry-fixture-secret network details"))
  await api("/api/offline").catch(reportError)
  vi.mocked(fetch).mockResolvedValueOnce(Object.assign(new Response(null), { text: async () => { throw new Error("telemetry-fixture-secret partial response") } }))
  await api("/api/interrupted").catch(reportError)
  const { flushTelemetry } = await import("./telemetry")
  vi.mocked(fetch).mockClear()
  flushTelemetry()
  expect(batches()).toHaveLength(4)
  expect(batches().map((event) => event.message)).toEqual([
    "API GET /api/status-500 (500)", "API GET /api/status-502 (502)", "API GET /api/offline (0)", "API GET /api/interrupted (0)",
  ])
  expect(JSON.stringify(batches())).not.toContain("telemetry-fixture-secret")
})

it("skips nullish noise and never stringifies rejection bodies into diagnostics", async () => {
  const { installTelemetry, reportError, flushTelemetry } = await import("./telemetry")
  installTelemetry(() => ({ route: "/library/", search: {}, ui_build_id: "build" }))
  window.dispatchEvent(new ErrorEvent("error", { error: null }))
  reportError(null)
  reportError(undefined)
  reportError("telemetry-fixture-secret prompt text")
  reportError({ constructor: { name: "CustomReject" } })
  reportError(new TypeError("Importing a module script failed."))
  flushTelemetry()
  expect(batches().map((event) => ({ name: event.name, message: event.message }))).toEqual([
    { name: "string", message: "Unhandled rejection" },
    { name: "CustomReject", message: "Unhandled rejection (CustomReject)" },
    { name: "TypeError", message: "Importing a module script failed." },
  ])
  expect(JSON.stringify(batches())).not.toContain("telemetry-fixture-secret prompt")
})

it("uses beacon on page hide and does not recurse when uploads fail", async () => {
  const { reportError, flushTelemetry } = await import("./telemetry")
  const beacon = vi.fn(() => true)
  vi.stubGlobal("navigator", { sendBeacon: beacon })
  reportError(new Error("leaving"))
  flushTelemetry(true)
  expect(beacon).toHaveBeenCalledOnce()
  expect(fetch).not.toHaveBeenCalled()
  vi.mocked(fetch).mockRejectedValue(new Error("offline"))
  reportError(new Error("upload failure"))
  flushTelemetry()
  await vi.advanceTimersByTimeAsync(60_000)
  expect(fetch).toHaveBeenCalledOnce()
})

it("records data-ui ids and never reads textContent for breadcrumbs", async () => {
  const { installTelemetry, reportError, flushTelemetry } = await import("./telemetry")
  const { flushUses } = await import("./ui-usage")
  installTelemetry(() => ({ route: "/sessions/$machine/$sessionId", ui_build_id: "EntryHash", search: { view: "active", prompt: "telemetry-fixture-secret prompt", token: "telemetry-fixture-secret token", q: "telemetry-fixture-secret query" } }))
  const textContent = vi.spyOn(Element.prototype, "textContent", "get")
  document.body.innerHTML = '<button data-ui="toolbar.commands" aria-label="Command palette">telemetry-fixture-secret label</button><button aria-label="Refresh">icon</button><div data-slot="agent-message"><a data-ui="request.ask" href="#">telemetry-fixture-secret chat</a></div>'
  for (const control of document.querySelectorAll<HTMLElement>("button,a")) control.click()
  reportError(new Error("render failed"))
  flushTelemetry()
  flushUses()
  const [event] = batches()
  expect(event.route).toBe("/sessions/$machine/$sessionId")
  expect(event.ui_build_id).toBe("EntryHash")
  expect(event.search).toEqual({ view: "active" })
  expect(event.breadcrumbs.map((crumb: { name: string }) => crumb.name)).toEqual(["toolbar.commands", "untagged.button"])
  expect(useBatches()).toEqual([
    { id: "toolbar.commands", route: "/sessions/$machine/$sessionId", device: "desktop", n: 1 },
    { id: "untagged.button", route: "/sessions/$machine/$sessionId", device: "desktop", n: 1 },
  ])
  expect(textContent).not.toHaveBeenCalled()
  expect(JSON.stringify(event)).not.toContain("telemetry-fixture-secret")
})

it("flushes uses every five minutes", async () => {
  const { use, flushUses } = await import("./ui-usage")
  vi.mocked(fetch).mockClear()
  use("toolbar.commands")
  use("toolbar.commands")
  flushUses()
  expect(useBatches()).toEqual([{ id: "toolbar.commands", route: "/sessions/$machine/$sessionId", device: "desktop", n: 2 }])
  vi.mocked(fetch).mockClear()
  use("sidebar.work")
  await vi.advanceTimersByTimeAsync(5 * 60_000)
  expect(useBatches().filter((row) => row.id === "sidebar.work")).toEqual([{ id: "sidebar.work", route: "/sessions/$machine/$sessionId", device: "desktop", n: 1 }])
})

it("splits multibyte bursts below the server's byte limit without dropping errors", async () => {
  const { breadcrumb, reportError, flushTelemetry } = await import("./telemetry")
  for (let n = 0; n < 30; n++) breadcrumb({ kind: "click", name: "日".repeat(128) })
  for (let n = 0; n < 5; n++) {
    const error = new Error(`${n}${"日".repeat(1024)}`)
    error.stack = "日".repeat(2048)
    reportError(error)
  }
  flushTelemetry()
  expect(batches()).toHaveLength(5)
  expect(vi.mocked(fetch).mock.calls.length).toBeGreaterThan(1)
  for (const [, options] of vi.mocked(fetch).mock.calls) expect(new Blob([String(options?.body)]).size).toBeLessThanOrEqual(64 << 10)
})

it("reports unexpected query and mutation errors once, skipping sign-in, older peers and aborts", async () => {
  const { ApiError } = await import("./api")
  const { createQueryClient } = await import("./query-client")
  const { flushTelemetry } = await import("./telemetry")
  const client = createQueryClient()
  const fail = (key: string, error: unknown) => client.fetchQuery({ queryKey: [key], queryFn: () => Promise.reject(error), retry: false }).catch(() => {})
  await fail("signed-out", new ApiError("unauthorized", 401))
  await fail("old-peer", new ApiError("not found", 404))
  await fail("aborted", new DOMException("The operation was aborted.", "AbortError"))
  await fail("shape", new Error("unexpected sessions in gateway response"))
  await fail("shape-again", new Error("unexpected sessions in gateway response"))
  const pending = client.fetchQuery({ queryKey: ["slow"], queryFn: () => new Promise(() => {}) }).catch(() => {})
  await client.cancelQueries({ queryKey: ["slow"] })
  await pending
  await client.getMutationCache().build(client, { mutationFn: () => Promise.reject(new TypeError("bad mutation input")) }).execute(undefined).catch(() => {})
  flushTelemetry()
  expect(batches().map((event) => event.message)).toEqual(["unexpected sessions in gateway response", "bad mutation input"])
})
