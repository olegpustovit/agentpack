import { afterEach, describe, expect, it, vi } from "vitest"
import { LOCAL } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { mergeProvisional, parsePack, projectFilesQuery, projectsQuery, sessionHistoryQuery } from "./queries"

afterEach(() => vi.unstubAllGlobals())

const row = (id: string, extra: Partial<SessionInfo> = {}) => ({ id, ...extra }) as SessionInfo

describe("mergeProvisional", () => {
  it("keeps pending starts until listed, and drops an unreplicated accepted start after two minutes", () => {
    const now = Date.parse("2026-01-01T00:10:00Z")
    const current = [
      row("claim", { provisionalStart: "claim", started_at: "2026-01-01T00:00:00Z" }),
      row("fresh", { provisionalStart: "replica", started_at: "2026-01-01T00:09:00Z" }),
      row("stale", { provisionalStart: "replica", started_at: "2026-01-01T00:07:00Z" }),
      row("listed", { provisionalStart: "replica", started_at: "2026-01-01T00:09:30Z" }),
      row("old"),
    ]
    const merged = mergeProvisional(current, [row("listed")], now)
    expect(merged.map((item) => item.id)).toEqual(["claim", "fresh", "listed"])
    expect(merged.at(-1)?.provisionalStart).toBeUndefined()
  })
})

describe("projectFilesQuery", () => {
  it("loads project-relative tracked files for local and peer nodes", async () => {
    const fetch = vi.fn().mockResolvedValue(new Response(JSON.stringify({ files: ["README.md", "src/app.ts"], truncated: true }), {
      headers: { "Content-Type": "application/json" },
    }))
    vi.stubGlobal("fetch", fetch)
    const query = projectFilesQuery("birch", "/srv/repo")
    expect(query.queryKey).toEqual(["m", "birch", "project-files", "/srv/repo"])
    const result = await query.queryFn!({ signal: new AbortController().signal } as never)
    expect(result).toEqual({ files: ["README.md", "src/app.ts"], truncated: true })
    const url = new URL(fetch.mock.calls[0]![0] as URL)
    expect(url.pathname).toBe("/api/projects/files")
    expect(url.searchParams.get("node")).toBe("birch")
    expect(url.searchParams.get("directory")).toBe("/srv/repo")
  })

  it("treats missing routes on older peers as an empty file list", async () => {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response("404 page not found\n", { status: 404 })))
    const result = await projectFilesQuery(LOCAL, "/work/repo").queryFn!({ signal: new AbortController().signal } as never)
    expect(result).toEqual({ files: [], truncated: false })
  })
})

describe("sessionHistoryQuery", () => {
  const signal = new AbortController().signal

  it("passes the cursor to the local gateway and reads the page", async () => {
    const page = { sessions: [row("old-chat")], next: "1:old-chat" }
    const fetch = vi.fn().mockResolvedValue(Response.json(page))
    vi.stubGlobal("fetch", fetch)
    const query = sessionHistoryQuery(true)
    expect(await query.queryFn!({ signal, pageParam: "2:recent-chat" } as never)).toEqual(page)
    expect(fetch.mock.calls[0]![0].searchParams.toString()).toBe("history=1&before=2%3Arecent-chat")
  })

  it("keys a session recorded before project keys by its origin", async () => {
    const page = { sessions: [{ ...row("old-chat"), project_origin: "github.com/o/agentpack" }], next: "" }
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json(page)))
    const result = (await sessionHistoryQuery(true).queryFn!({ signal, pageParam: "" } as never)) as { sessions: { project_key?: string }[] }
    expect(result.sessions[0]!.project_key).toBe("github.com/o/agentpack")
  })

  it.each([() => Response.json([]), () => new Response("not found", { status: 404 })])(
    "reports an older gateway as missing paged History",
    async (response) => {
      vi.stubGlobal("fetch", vi.fn().mockResolvedValue(response()))
      await expect(sessionHistoryQuery(true).queryFn!({ signal, pageParam: "" } as never)).rejects.toMatchObject({ status: 404 })
    },
  )
})

describe("project pack reader", () => {
  it.each([
    ["none", "none"], ["repo", "ejected"], ["agentpack", "folded"],
    ["agentpack", "conflict"], ["repo", "missing_here"],
  ])("reads %s packs in the %s state", (location, state) => {
    expect(parsePack({ location, state, added: 0 })).toMatchObject({ location, state, added: 0 })
  })

  it("tolerates older projects and zero-value packs on deferred or discovered rows", async () => {
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json([
      { directory: "/old" },
      { directory: "/found", pack: { location: "", state: "" } },
      { directory: "/app", key: "github.com/owner/app", pack: { location: "agentpack", state: "folded", heads: ["a"], preview_digest: "preview" } },
    ])))
    const rows = await projectsQuery(LOCAL).queryFn!({} as never)
    expect(rows.map((project) => project.pack?.state)).toEqual([undefined, undefined, "folded"])
    expect(rows[2]?.pack).toMatchObject({ heads: ["a"], preview_digest: "preview" })
  })

  it("rejects unknown pack states and malformed counts", () => {
    expect(() => parsePack({ location: "repo", state: "unknown" })).toThrow("pack state")
    expect(() => parsePack({ location: "repo", state: "ejected", added: "2" })).toThrow("pack added count")
  })
})
