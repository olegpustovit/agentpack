import { afterEach, describe, expect, test, vi } from "vitest"
import {
  answerValue,
  byAttention,
  mergeOptimisticItem,
  olderThreadItems,
  openAsks,
  optimisticMessage,
  readItem,
  readItemsPage,
  readPostItemResult,
  readReceipt,
  readThreadDetail,
  readThreads,
  reconcileServerItem,
  refreshThreadItems,
  threadTurns,
  type CrewItem,
} from "./queries"
import { readAgent } from "@/features/crew/queries"

describe("thread readers", () => {
  test("reads thread summaries with string or row members, asks and working shapes", () => {
    const list = readThreads({
      threads: [
        {
          id: "t1",
          title: "Weekly release",
          lead: "pip",
          members: ["pip", "honey"],
          asks: 1,
          asking_agent: "pip",
          working: false,
          last_item: { seq: 5, at: "2026-12-07T12:00:00Z", author_kind: "agent", author_id: "honey", kind: "message", body: { text: "Draft ready" } },
          builds: [{ session_id: "s1", agent_id: "pip" }],
          rev: 2,
          created_at: "2026-12-07T10:00:00Z",
        },
        {
          id: "t2",
          title: "CI triage",
          members: [
            { agent_id: "orbie", active: true, joined_seq: 1, rev: 1 },
            { agent_id: "pip", active: false, joined_seq: 1, rev: 2 },
          ],
          asks: false,
          working: { agent_id: "orbie" },
          created_at: "2026-12-07T13:00:00Z",
        },
      ],
    })
    expect(list[0]).toMatchObject({
      id: "t1",
      members: ["pip", "honey"],
      asks: 1,
      asking_agent: "pip",
      last_item: { text: "Draft ready" },
      builds: [{ session_id: "s1", agent_id: "pip" }],
    })
    expect(list[1]).toMatchObject({
      id: "t2",
      lead: "orbie",
      members: ["orbie"],
      asks: 0,
      working: true,
      working_agent: "orbie",
    })
    // Attention puts asks first even when another thread is newer.
    expect(byAttention(list).map((t) => t.id)).toEqual(["t1", "t2"])

    const wrapped = readThreadDetail({
      thread: { id: "t3", title: "Wrapped", lead: "pip" },
      members: [{ agent_id: "pip", active: true }],
    })
    expect(wrapped).toMatchObject({ id: "t3", members: ["pip"] })

    expect(() => readThreads({ threads: [{ title: "no id" }] })).toThrow("unexpected threads[0].id")
    expect(() => readThreads({ threads: [{ id: "t", asks: "bad" }] })).toThrow("unexpected threads[0].asks")
  })

  test("reads items page, post result, turns and open asks", () => {
    const page = readItemsPage({
      items: [
        { id: "i1", seq: 1, at: "2026-12-07T10:00:00Z", author_kind: "owner", author_id: "owner", kind: "message", body: { text: "Ship it" }, to: ["pip"], op_id: "op-1" },
        { id: "i2", seq: 2, at: "2026-12-07T10:01:00Z", author_kind: "agent", author_id: "pip", kind: "message", body: { text: "Starting", turn_id: "turn-1" }, to: [] },
        { id: "i3", seq: 3, at: "2026-12-07T10:02:00Z", author_kind: "agent", author_id: "pip", kind: "message", body: { text: "Still me" }, to: [] },
        { id: "i4", seq: 4, at: "2026-12-07T10:03:00Z", author_kind: "agent", author_id: "pip", kind: "build_request", body: { objective: "Publish v0.14.7" }, to: [] },
        { id: "i5", seq: 5, at: "2026-12-07T10:04:00Z", author_kind: "agent", author_id: "honey", kind: "question", body: { question: "Tag now?", options: ["Yes", "No"] }, to: [] },
        { id: "i6", seq: 6, at: "2026-12-07T10:05:00Z", author_kind: "owner", author_id: "owner", kind: "answer", body: { value: "Yes" }, reply_to: 5, to: [] },
      ],
      high_water: 6,
    })
    expect(page.high_water).toBe(6)
    expect(threadTurns(page.items)).toEqual([{ agent: "pip", seq: 2, turnId: "turn-1", text: "Starting" }])
    expect(openAsks(page.items).map((item) => item.seq)).toEqual([4])
    expect(answerValue(page.items[4]!, page.items)).toBe("Yes")

    const posted = readPostItemResult({
      item: { id: "i7", seq: 7, at: "2026-12-07T10:06:00Z", author_kind: "owner", author_id: "owner", kind: "message", body: { text: "Go" }, op_id: "op-7" },
      turn: { id: "turn-2", agent_id: "pip", trigger_seq: 7, status: "queued" },
    })
    expect(posted.item.op_id).toBe("op-7")
    expect(posted.turn?.id).toBe("turn-2")

    expect(() => readItem({ id: "i", seq: "bad", author_kind: "owner", kind: "message" })).toThrow("unexpected item.seq")
    expect(() => readItem({ id: "i", seq: 1, author_kind: "robot", kind: "message" })).toThrow("unexpected item.author_kind")
  })

  test("deduplicates optimistic items by op_id when server confirms", () => {
    const optimistic: CrewItem = {
      id: "pending-op-9",
      seq: 2,
      at: "2026-12-07T10:00:00Z",
      author_kind: "owner",
      author_id: "owner",
      kind: "message",
      body: { text: "Hello" },
      to: ["pip"],
      op_id: "op-9",
      pending: true,
    }
    const afterOpt = mergeOptimisticItem({ items: [], high_water: 0 }, optimistic)
    expect(afterOpt.items).toHaveLength(1)
    const serverItem: CrewItem = { ...optimistic, id: "real-9", seq: 5, pending: false }
    const reconciled = reconcileServerItem(afterOpt, serverItem)
    expect(reconciled.items).toHaveLength(1)
    expect(reconciled.items[0]!.id).toBe("real-9")
    expect(reconciled.high_water).toBe(5)
  })

  test("reads receipts preserving nullable usage fields and overflow memories", () => {
    const receipt = readReceipt({
      turn_id: "turn-1",
      agent_id: "pip",
      harness: "claude",
      model: "Opus 5.5",
      instructions: "Keep diffs small.",
      instructions_tokens: 11,
      memories: [{ id: "m1", text: "Rule one", scope: "project", tokens: 8 }, "m2"],
      not_loaded: [{ id: "m3", text: "Overflow" }],
      summary: "Earlier summary",
      covered_posts: 3,
      context_start_seq: 4,
      posts_count: 2,
      posts_tokens: 45,
      results: [{ session_id: "s1", name: "Installer check", tokens: 120 }],
      usage: { used: 82000, size: 200000, input: 1200, output: null, cost: null },
    })
    expect(receipt.usage).toEqual({ used: 82000, size: 200000, input: 1200, output: undefined, cost: undefined })
    expect(receipt.memories).toHaveLength(2)
    expect(receipt.not_loaded).toHaveLength(1)
    expect(receipt.context_start_seq).toBe(4)

    expect(() => readReceipt({ usage: "bad" })).toThrow("unexpected crew.receipt.usage")
    expect(() => readReceipt({ results: [{ tokens: 10 }] })).toThrow("unexpected results[0].name")
  })
})

describe("crew v2 fields", () => {
  test("thread harness, receipt reason and agent workspace are optional", () => {
    expect(readThreadDetail({ id: "t", members: [] }).harness).toBeUndefined()
    expect(readThreadDetail({ id: "t", members: [], harness: "codex", model: "" })).toMatchObject({ harness: "codex", model: undefined })
    expect(readReceipt({ turn_id: "x", reason: "62% left" }).harness_reason).toBe("62% left")
    expect(readAgent({ id: "a", name: "A", workspace: { node: "n", path: "/h/crew/agents/a" } }).workspace).toEqual({ node: "n", path: "/h/crew/agents/a" })
    expect(readAgent({ id: "a", name: "A" }).workspace).toBeUndefined()
  })
})

describe("thread paging", () => {
  afterEach(() => vi.unstubAllGlobals())

  // Mirrors the gateway: no cursor is the latest page, otherwise items after it.
  function serve(count: () => number) {
    vi.stubGlobal("fetch", async (input: RequestInfo | URL) => {
      const url = new URL(String(input instanceof Request ? input.url : input), "http://gateway")
      const limit = Number(url.searchParams.get("limit"))
      const after = url.searchParams.has("after") ? Number(url.searchParams.get("after")) : Math.max(0, count() - limit)
      const items = Array.from({ length: Math.min(limit, count() - after) }, (_, i) => ({ id: `i${after + i + 1}`, seq: after + i + 1, author_kind: "owner", kind: "message" }))
      return Response.json({ items, high_water: count() })
    })
  }

  const seqs = (items: CrewItem[]) => [items[0]?.seq, items.at(-1)?.seq, items.length]

  test("a refetch renumbers a pending row without losing its operation ID", async () => {
    serve(() => 2)
    const queued = optimisticMessage({ id: "local-op", text: "queued" }, 2)
    const refreshed = await refreshThreadItems("t", () => [queued])
    expect(refreshed.items.map((row) => [row.seq, row.id])).toEqual([[1, "i1"], [2, "i2"], [3, "pending-local-op"]])
    expect(refreshed.items.at(-1)).toMatchObject({ op_id: "local-op", pending: true })
  })

  test("opens on the latest page, pages back, and keeps additions after a reload", async () => {
    let count = 201
    serve(() => count)
    const open = await refreshThreadItems("t", () => [])
    expect(seqs(open.items)).toEqual([2, 201, 200])
    const older = await olderThreadItems("t", 2)
    expect(seqs(older)).toEqual([1, 1, 1])
    count = 650
    const live = await refreshThreadItems("t", () => [...older, ...open.items])
    expect(seqs(live.items)).toEqual([1, 650, 650])
    expect(seqs((await refreshThreadItems("t", () => [])).items)).toEqual([451, 650, 200])
  })
})
