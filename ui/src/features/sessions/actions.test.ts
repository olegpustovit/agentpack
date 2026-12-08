import { QueryClient } from "@tanstack/react-query"
import { afterEach, describe, expect, it, vi } from "vitest"
import { LOCAL } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { closeSession, finishSessionIntent, optimisticSessions } from "./actions"
import type { ListedSession, PendingSession } from "./group"
import { sessionHistoryKey, sessionsQuery } from "./queries"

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

describe("optimistic session actions", () => {
  it("closes cached rows immediately and rolls back only failed rows", () => {
    const client = new QueryClient()
    const key = sessionsQuery(false).queryKey
    const one = session("s1")
    const two = session("s2")
    client.setQueryData<SessionInfo[]>(key, [one, two])
    client.setQueryData(sessionHistoryKey, { pages: [{ sessions: [one, two], next: "" }], pageParams: [""] })

    const closed_at = "2026-01-02T03:04:05Z"
    optimisticSessions(client, [one, two], "closed_at", closed_at, "close")
    expect(client.getQueryData<PendingSession[]>(key)).toMatchObject([
      { id: "s1", closed_at, pendingIntents: { closed_at: "close" } }, { id: "s2", closed_at, pendingIntents: { closed_at: "close" } },
    ])
    expect(client.getQueryData(sessionHistoryKey)).toMatchObject({ pages: [{ sessions: [{ closed_at }, { closed_at }] }] })

    finishSessionIntent(client, [one], "closed_at", "close")
    finishSessionIntent(client, [two], "closed_at", "close", (item, original) => ({ ...item, closed_at: original.closed_at }))
    expect(client.getQueryData<PendingSession[]>(key)).toEqual([{ ...one, closed_at }, two])
  })

  it("keeps a newer optimistic rename when an earlier request fails", () => {
    const client = new QueryClient()
    const key = sessionsQuery(false).queryKey
    const row = session("s1", { name: "Original" })
    client.setQueryData(key, [row])
    const undo = optimisticSessions(client, [row], "name", "First", "first")
    optimisticSessions(client, [row], "name", "Second", "second")
    undo()
    expect(client.getQueryData(key)).toMatchObject([{ name: "Second", pendingIntents: { name: "second" } }])
  })
})
