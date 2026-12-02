import { QueryClient } from "@tanstack/react-query"
import { afterEach, describe, expect, it, vi } from "vitest"
import { LOCAL } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { closeRows, closeSession } from "./actions"
import type { ListedSession } from "./group"
import { sessionsQuery } from "./queries"

afterEach(() => vi.unstubAllGlobals())

function session(id: string, extra: Partial<ListedSession> = {}): ListedSession {
  return {
    id,
    directory: "/work/agentpack",
    harness: "claude",
    mode: "default",
    transport: "acp",
    state: { interactive: false, running: true, restarting: false, rows: 30, columns: 100, exit_code: 0 },
    machine: LOCAL,
    machineName: "host-a",
    offline: false,
    ...extra,
  }
}

describe("closeSession", () => {
  it("closes a running session with a single PATCH without calling /stop", async () => {
    const calls: string[] = []
    vi.stubGlobal("fetch", vi.fn(async (url: URL | string, init?: RequestInit) => {
      calls.push(`${init?.method ?? "GET"} ${new URL(String(url), "http://localhost").pathname}`)
      return Response.json({ closed: true })
    }))
    await closeSession(session("s1"))
    expect(calls).toEqual(["PATCH /api/sessions/s1"])
  })

  it("falls back to stop-then-close-retry when an older peer returns 409", async () => {
    const calls: string[] = []
    let patches = 0
    vi.stubGlobal("fetch", vi.fn(async (url: URL | string, init?: RequestInit) => {
      const path = new URL(String(url), "http://localhost").pathname
      calls.push(`${init?.method ?? "GET"} ${path}`)
      if (path.endsWith("/stop")) return Response.json({ stopped: true })
      patches += 1
      if (patches <= 2) return new Response("Stop the session before closing it.\n", { status: 409 })
      return Response.json({ closed: true })
    }))
    const waits: number[] = []
    await closeSession(session("s1", { machine: "peer-old" }), async (ms) => { waits.push(ms) })
    expect(calls).toEqual([
      "PATCH /api/sessions/s1",
      "POST /api/sessions/s1/stop",
      "PATCH /api/sessions/s1",
      "PATCH /api/sessions/s1",
    ])
    expect(waits).toEqual([150])
  })

  it("does not call /stop on other 409 conflicts", async () => {
    const calls: string[] = []
    vi.stubGlobal("fetch", vi.fn(async (url: URL | string, init?: RequestInit) => {
      calls.push(`${init?.method ?? "GET"} ${new URL(String(url), "http://localhost").pathname}`)
      return new Response("session unavailable\n", { status: 409 })
    }))
    await expect(closeSession(session("s1"))).rejects.toMatchObject({ status: 409, message: "session unavailable" })
    expect(calls).toEqual(["PATCH /api/sessions/s1"])
  })
})

describe("closeRows", () => {
  it("hides rows optimistically and rolls back only failed ones", async () => {
    const queryClient = new QueryClient()
    const key = sessionsQuery(false).queryKey
    const one = session("s1")
    const two = session("s2")
    queryClient.setQueryData<SessionInfo[]>(key, [one, two])

    let release!: () => void
    const gate = new Promise<void>((resolve) => { release = resolve })
    vi.stubGlobal("fetch", vi.fn(async (url: URL | string) => {
      await gate
      const path = new URL(String(url), "http://localhost").pathname
      if (path.endsWith("/s2")) return new Response("boom", { status: 500 })
      return Response.json({ closed: true })
    }))

    const pending: string[] = []
    const run = closeRows([one, two], undefined, queryClient, (row, active) => {
      pending.push(`${row.id}:${active}`)
    })

    const during = queryClient.getQueryData<SessionInfo[]>(key)!
    expect(during.every((item) => Boolean(item.closed_at))).toBe(true)
    expect(pending).toEqual(["s1:true", "s2:true"])

    release()
    await run

    const after = queryClient.getQueryData<SessionInfo[]>(key)!
    expect(Boolean(after.find((item) => item.id === "s1")?.closed_at)).toBe(true)
    expect(after.find((item) => item.id === "s2")?.closed_at).toBeUndefined()
    expect(pending).toEqual(["s1:true", "s2:true", "s1:false", "s2:false"])
  })
})
