// @vitest-environment node

import { readdirSync, readFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { describe, expect, it } from "vitest"
import type { LogEntry } from "./model"
import type { SessionInfo } from "@/lib/api-types"
import type { ThreadItem } from "./model"
import { listDiffChanges } from "./diff-summary"
import { helperSubagents, reduceLog, reduceThread } from "./reducer"

const fixture = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..", "..", "testdata", "acp", "full.jsonl")

function loadFixture(): LogEntry[] {
  const entries: LogEntry[] = []
  for (const line of readFileSync(fixture, "utf8").split("\n")) {
    if (!line) continue
    entries.push(JSON.parse(line) as LogEntry)
  }
  return entries
}

describe("script cells", () => {
  const start = (seq: number, toolCallId: string, title: string, cell?: string): LogEntry => ({
    seq, ts: seq, kind: "tool_call", payload: {
      toolCallId, title, status: "in_progress", ...(cell ? { _cell: cell } : { rawInput: { code: "return 42" } }),
    },
  })
  const finish = (seq: number, toolCallId: string, payload: object): LogEntry => ({
    seq, ts: seq, kind: "tool_call_update", payload: { toolCallId, status: "completed", ...payload },
  })
  const ids = (item?: ThreadItem) => item?.script?.rows.map((row) => (row.data as { toolCallId: string }).toolCallId)

  it("uses the latest running execute, then reassigns rows for interleaved cells once the IDs arrive", () => {
    const prefix = [
      start(1, "a", "mcp__agentpack__execute"),
      start(2, "b", "execute"),
      start(3, "a1", "list_nodes", "cell-a"),
      start(4, "b1", "get_limits", "cell-b"),
    ]
    const pending = reduceThread("script-interleaving", prefix)
    expect(ids(pending.items[0])).toEqual([])
    expect(ids(pending.items[1])).toEqual(["a1", "b1"])
    const known = reduceThread("script-interleaving", [...prefix,
      finish(5, "b", { content: [{ type: "content", content: { type: "text", text: '{"cell_id":"cell-b","result":42}' } }] }),
    ])
    expect(ids(known.items[0])).toEqual(["a1"])
    expect(ids(known.items[1])).toEqual(["b1"])
    const final = reduceLog([...prefix,
      finish(5, "a", { rawOutput: { structuredContent: { cell_id: "cell-a", running: true } } }),
      finish(6, "a1", { _cell: "cell-a", rawOutput: "nodes" }),
      finish(7, "b", { content: [{ type: "content", content: { type: "text", text: '{"cell_id":"cell-b","result":42}' } }] }),
    ])
    expect(ids(known.items[0])).toEqual(["a1"])
    expect(ids(known.items[1])).toEqual(["b1"])
    expect(final.items[0]?.script?.rows[0]?.data).toMatchObject({ title: "list_nodes", status: "completed", rawOutput: "nodes" })
    expect(final.items[1]?.script?.results[0]?.result).toBe(42)
    expect(ids(pending.items[1])).toEqual(["a1", "b1"])
  })

  it("recognizes execute as every harness reports it", () => {
    const code = { code: "return 1" }
    const shapes = [
      { title: "agentpack: execute", rawInput: { args: code, providerIdentifier: "agentpack", toolName: "execute" } }, // Cursor
      { title: "agentpack_execute", rawInput: code }, // OpenCode
      { title: "use_tool", rawInput: { tool_input: code, tool_name: "agentpack__execute" } }, // Grok
      { title: "MCP Tool execute", rawInput: { Arguments: code, ServerName: "agentpack", ToolName: "execute" } }, // Antigravity
      { title: "mcp__agentpack__execute", rawInput: code }, // Claude, OMP
      { title: "mcp.agentpack.execute", rawInput: { server: "agentpack", tool: "execute", arguments: code } }, // Codex
    ]
    for (const shape of shapes) {
      const state = reduceLog([
        { seq: 1, ts: 1, kind: "tool_call", payload: { toolCallId: "x", status: "in_progress", ...shape } },
        start(2, "nested", "write answer.txt", "cell-a"),
      ])
      expect(state.items, shape.title).toHaveLength(1)
      expect(ids(state.items[0]), shape.title).toEqual(["nested"])
    }
  })

  const recorded = (seq: number, cell: string, code: string): LogEntry => ({
    ...start(seq, "script-cell-" + cell, "execute"),
    payload: { toolCallId: "script-cell-" + cell, title: "execute", status: "in_progress", rawInput: { code } },
  })
  const nativeShapes = [
    { agent: "Cursor", title: "agentpack: execute", args: (code: string) => ({ args: { code }, providerIdentifier: "agentpack", toolName: "execute" }), output: { success: true } },
    { agent: "OpenCode", title: "agentpack_execute", args: (code: string) => ({ code }), output: { output: "(no output)", metadata: {} } },
    { agent: "Grok", title: "use_tool", args: (code: string) => ({ tool_input: { code }, tool_name: "agentpack__execute" }), output: { output: { OkayOutput: "42" } } },
  ]

  it.each(nativeShapes)("keeps concurrent identical $agent scripts separate by cell ID", ({ title, args, output }) => {
    const code = "return tools.list_nodes({})"
    const native = (seq: number, toolCallId: string): LogEntry => ({
      ...start(seq, toolCallId, title), payload: { toolCallId, title, status: "in_progress", rawInput: args(code) },
    })
    const entries = [
      native(1, "native-a"),
      native(2, "native-b"),
      recorded(3, "b", code),
      recorded(4, "a", code),
      start(5, "b1", "list_nodes", "script-cell-b"),
      start(6, "a1", "list_nodes", "script-cell-a"),
    ]
    const live = reduceLog(entries)
    expect(live.items.map(ids)).toEqual([["b1"], ["a1"]])
    expect(live.items.map((row) => row.data)).toMatchObject([{ status: "in_progress" }, { status: "in_progress" }])
    const completed = reduceLog([...entries,
      finish(7, "native-a", { rawOutput: output }),
      finish(8, "script-cell-a", { rawOutput: { cell_id: "a", result: "a done" } }),
      finish(9, "native-b", { rawOutput: output }),
      finish(10, "script-cell-b", { rawOutput: { cell_id: "b", result: "b done" } }),
    ])
    expect(completed.items.map(ids)).toEqual([["b1"], ["a1"]])
    expect(completed.items.map((row) => row.script?.results.at(-1)?.result)).toEqual(["b done", "a done"])
  })

  it("attaches a wait and its continued calls to the original cell across turns", () => {
    const image = { type: "content", content: { type: "image", blob: "first-image" } }
    const lastImage = { type: "content", content: { type: "image", blob: "last-image" } }
    const state = reduceLog([
      recorded(1, "first", "text('before')"),
      finish(2, "script-cell-first", { status: "in_progress", rawOutput: { cell_id: "first", running: true, output: "before" }, content: [image] }),
      { seq: 3, ts: 3, kind: "turn_end", payload: { stopReason: "end_turn" } },
      recorded(4, "second", "return 2"),
      { ...start(5, "wait", "agentpack_wait_cell"), payload: { title: "agentpack_wait_cell", toolCallId: "wait", rawInput: { cell_id: "first" } } },
      start(6, "continued", "list_nodes", "script-cell-first"),
      finish(7, "wait", { rawOutput: { success: true } }),
      finish(8, "script-cell-first", { rawOutput: { cell_id: "first", output: "after", result: 42 }, content: [lastImage] }),
    ])
    expect(state.items.map(ids)).toEqual([["wait", "continued"], []])
    expect(state.items[0]?.script?.attachments).toEqual([image, lastImage])
    expect(state.items[0]?.data).not.toMatchObject({ content: [lastImage] })
    expect(state.items[0]?.script?.results).toMatchObject([{ running: true, output: "before" }, { running: false, output: "after", result: 42 }])
  })

  it("shows a zero-call error from the gateway and keeps an unrelated native failure", () => {
    const code = "const message = 'boom'\nthrow Error(message)"
    const state = reduceLog([
      { ...start(1, "native", "agentpack_execute"), payload: { title: "agentpack_execute", toolCallId: "native", rawInput: { code } } },
      recorded(2, "failed", code),
      finish(3, "script-cell-failed", { status: "failed", rawOutput: { cell_id: "failed", error: "boom", line: 2 } }),
      finish(4, "native", { rawOutput: { success: true } }),
      { seq: 5, ts: 5, kind: "turn_end", payload: { stopReason: "end_turn" } },
      { ...start(6, "unreached", "agentpack_execute"), payload: { title: "agentpack_execute", toolCallId: "unreached", rawInput: { code } } },
      finish(7, "unreached", { status: "failed", rawOutput: "unavailable" }),
    ])
    expect(state.items).toHaveLength(2)
    expect(ids(state.items[0])).toEqual([])
    expect(state.items[0]?.script?.results.at(-1)).toMatchObject({ error: "boom", line: 2, running: false })
    expect(state.items[1]?.data).toMatchObject({ toolCallId: "unreached", status: "failed" })
  })

  it("keeps a recorded cell's calls standalone when its execute row is outside the window", () => {
    const state = reduceLog([start(1, "unrelated", "execute"), start(2, "orphan", "list_nodes", "script-cell-missing")])
    expect(state.items).toHaveLength(2)
    expect(ids(state.items[0])).toEqual([])
  })

  it("removes a refused execute from the duplicate-row count", () => {
    const state = reduceLog([
      start(1, "refused", "agentpack_execute"),
      start(2, "native", "agentpack_execute"),
      recorded(3, "cell-a", "return 42"),
      finish(4, "refused", { status: "failed", _codeModeRefused: true }),
      finish(5, "native", { rawOutput: { success: true } }),
      finish(6, "script-cell-cell-a", { rawOutput: { cell_id: "cell-a", result: 42 } }),
    ])
    expect(state.items.map((row) => row.seq)).toEqual([3])
    expect(state.items[0]?.script?.results.at(-1)?.result).toBe(42)
  })

  it("keeps rows, output, and attachments from wait_cell under the original execute", () => {
    const attachment = { type: "content", content: { type: "image", blob: "image-sha", mimeType: "image/png" } }
    const state = reduceLog([
      start(1, "execute", "mcp__agentpack__execute"),
      finish(2, "execute", { rawOutput: '{"cell_id":"cell-a","running":true,"output":"before"}' }),
      start(3, "wait", "mcp__agentpack__wait_cell"),
      start(4, "nested", "list_nodes", "cell-a"),
      finish(5, "nested", { _cell: "cell-a", rawOutput: "nodes" }),
      finish(6, "wait", { content: [attachment], rawOutput: { result: { content: [{ text: '{"cell_id":"cell-a","output":"after","result":42}' }] } } }),
    ])
    expect(state.items).toHaveLength(1)
    expect(ids(state.items[0])).toEqual(["nested"])
    expect(state.items[0]?.script?.attachments).toEqual([attachment])
    expect(state.items[0]?.script?.results).toMatchObject([{ running: true, output: "before" }, { running: false, output: "after", result: 42 }])
  })

  it("keeps the final result when overlapping waits respond out of order", () => {
    const state = reduceLog([
      start(1, "execute", "execute"),
      finish(2, "execute", { rawOutput: [{ type: "text", text: '{"cell_id":"cell-a","running":true}' }] }),
      start(3, "early", "wait_cell"),
      start(4, "late", "wait_cell"),
      finish(5, "late", { rawOutput: { cell_id: "cell-a", result: 42, error: { ignored: true } } }),
      finish(6, "early", { rawOutput: { cell_id: "cell-a", running: true, output: "before" } }),
    ])
    expect(state.items[0]?.script?.results.at(-2)?.output).toBe("before")
    expect(state.items[0]?.script?.results.at(-1)).toMatchObject({ result: 42, error: undefined })
  })

  it("still updates nested rows after a move completes", () => {
    const state = reduceLog([
      { seq: 1, ts: 1, kind: "notice", payload: { code: "moving" } },
      start(2, "execute", "execute"),
      start(3, "nested", "list_nodes", "cell-a"),
      { seq: 4, ts: 4, kind: "notice", payload: { code: "moved" } },
      finish(5, "execute", { rawOutput: { cell_id: "cell-a", result: 42 } }),
      finish(6, "nested", { _cell: "cell-a", rawOutput: "nodes" }),
    ])
    expect(state.items.map((item) => item.kind)).toEqual(["tool", "divider"])
    expect(state.items[0]?.script?.rows[0]?.data).toMatchObject({ status: "completed", rawOutput: "nodes" })
  })

  it("preserves standalone rows in old history and when the owning execute is outside the window", () => {
    const history = [
      start(1, "execute", "execute"),
      start(2, "native", "other"),
      finish(3, "execute", { rawOutput: '{"result":42}' }),
      start(4, "orphan", "list_nodes", "missing"),
      start(5, "wait", "wait_cell"),
      finish(6, "wait", { rawOutput: { cell_id: "missing", result: 42 } }),
    ]
    const state = reduceLog(history)
    expect(state.items.map((item) => (item.data as { toolCallId: string }).toolCallId)).toEqual(["execute", "native", "orphan", "wait"])
    expect(state.items.every((item) => item.script === undefined)).toBe(true)
  })
})

describe("reduceLog", () => {
  // Shared with TestReduceRichFixture in internal/acp/content_blobs_test.go.
  it("folds agent and tool images and skips retired cards", () => {
    const lines = readFileSync(join(dirname(fixture), "rich.jsonl"), "utf8").split("\n").filter(Boolean)
    const events = lines.map((line) => JSON.parse(line) as LogEntry)
    events.splice(4, 0, { seq: 5, ts: 2004, kind: "rich_block", payload: { title: "Retired card" } })
    const state = reduceLog(events)
    expect(state.items.map((item) => item.kind)).toEqual(["agent_message_chunk", "tool"])
    expect(state.items[0]?.data).toMatchObject({ text: { text: "Here is the failing page:" }, images: [{ blob: expect.stringMatching(/^sha256:5e/) }] })
    expect(state.items[1]?.data).toMatchObject({ content: expect.arrayContaining([{ type: "content", content: { type: "image", blob: expect.stringMatching(/^sha256:5e/), mimeType: "image/png" } }]) })
  })
  it("shows a prompt once even when the agent echoes it", () => {
    const state = reduceLog([
      { seq: 1, ts: 1, kind: "prompt", payload: { text: { text: "hi" } } },
      { seq: 2, ts: 2, kind: "user_message_chunk", payload: { text: { text: "hi" } } },
      { seq: 3, ts: 3, kind: "agent_message_chunk", payload: { text: { text: "ok" } } },
    ])
    expect(state.items.map((item) => item.kind)).toEqual(["user_message_chunk", "agent_message_chunk"])
  })
  it("shows a delivered steer and keeps the original turn clock", () => {
    const entries: LogEntry[] = [
      { seq: 1, ts: 10, kind: "prompt", payload: { text: { text: "Go" } } },
      { seq: 2, ts: 20, kind: "queued_prompt", payload: { queueId: "steer", steer: true, text: { text: "ETA?" } } },
      { seq: 3, ts: 30, kind: "prompt", payload: { queueId: "steer", steered: true, text: { text: "ETA?" } } },
    ]
    const running = reduceLog(entries)
    expect(running).toMatchObject({ working: true, turn_started: 10 })
    expect(running.queue).toBeUndefined()
    expect(running.items.map((item) => item.kind)).toEqual(["user_message_chunk", "user_message_chunk"])
    expect(reduceLog([...entries, { seq: 4, ts: 40, kind: "turn_end", payload: { stopReason: "end_turn" } }]).working).toBe(false)
  })
  it("takes the prepared Stop target from the replayed active prompt", () => {
    const first: LogEntry = { seq: 1, ts: 10, kind: "prompt", payload: { preparedTurnId: "first" } }
    const ended: LogEntry = { seq: 2, ts: 10, kind: "turn_end", payload: { stopReason: "cancelled" } }
    expect(reduceLog([first]).prepared_turn_id).toBe("first")
    expect(reduceLog([first, ended]).prepared_turn_id).toBeUndefined()
    expect(reduceLog([first, ended, { ...first, seq: 3, payload: { preparedTurnId: "second" } }]).prepared_turn_id).toBe("second")
    expect(reduceLog([first, ended, { ...first, seq: 3, payload: {} }]).prepared_turn_id).toBeUndefined()
  })
  it("tracks failing saves as state, not as a transcript item", () => {
    const failing: LogEntry = { seq: 2, ts: 2, kind: "persistence", payload: { failing: true } }
    const legacy: LogEntry = { seq: 1, ts: 1, kind: "notice", payload: { title: "Chat history is not being saved" } }
    expect(reduceLog([legacy, failing])).toMatchObject({ items: [], unsaved: true })
    expect(reduceLog([failing, { seq: 3, ts: 3, kind: "persistence", payload: { failing: false } }]).unsaved).toBe(false)
  })
  it("folds the full fixture into a rich thread with usage, notices, compaction, and permission", () => {
    const state = reduceLog(loadFixture())
    expect(state.items.length).toBeGreaterThanOrEqual(8)
    expect(state.context_limit).toBe(200_000)
    expect(state.plan_kind).toBe("Publish the branch")
    expect(state.items.some((item) => item.kind === "permission")).toBe(true)
    expect(state.items.some((item) => item.kind === "elicitation")).toBe(true)
    const notice = state.items.find((item) => item.kind === "divider")
    expect(notice?.data).toMatchObject({ title: "Context compacted", description: "Older messages were summarized." })
    const compactions = state.items.filter((item) => item.kind === "compaction")
    expect(compactions).toHaveLength(1)
    expect(compactions[0]?.data).toMatchObject({
      compactionId: "cmp_001",
      status: "completed",
      summary: "Compaction summary retained.",
    })
    const editTool = state.items.find(
      (item) =>
        item.kind === "tool" &&
        Array.isArray((item.data as { content?: { type?: string }[] }).content) &&
        (item.data as { content?: { type?: string }[] }).content?.some((block) => block.type === "diff"),
    )
    expect(editTool).toBeTruthy()
  })

  it("restores compact tool diffs from the call input and hides unresolved changes", () => {
    const call: LogEntry = {
      seq: 1, ts: 1, kind: "tool_call", payload: { toolCallId: "write", rawInput: { content: "new" } },
    }
    const update: LogEntry = {
      seq: 2, ts: 2, kind: "tool_call_update",
      payload: { toolCallId: "write", content: [{ type: "diff", path: "file", oldText: "old", newTextFromInput: true }] },
    }
    expect(listDiffChanges(reduceLog([call, update]).items)).toMatchObject([{ path: "file", block: { newText: "new" } }])
    expect(listDiffChanges(reduceLog([update]).items)).toEqual([])
  })

  it("normalizes raw ACP usage from the shared fixture without rewriting it", () => {
    const entry = loadFixture().find((item) => item.kind === "usage_update")!
    expect(entry.payload).toEqual({
      sessionUpdate: "usage_update",
      used: 120_000,
      size: 200_000,
      cost: { amount: 0.42, currency: "USD" },
    })
    const originalPayload = entry.payload
    const state = reduceLog([entry])
    expect(state).toMatchObject({ context_tokens: 120_000, context_limit: 200_000, cost_usd: 0.42 })
    expect(entry.payload).toBe(originalPayload)
    expect(reduceLog([{ seq: 2, ts: 2, kind: "usage_update", payload: { used: 1, size: 2 } }]).cost_usd).toBeUndefined()
    expect(reduceLog([{ seq: 3, ts: 3, kind: "usage_update", payload: { used: 1, size: 2, cost: { amount: 3, currency: "EUR" } } }]).cost_usd).toBeUndefined()
    // Antigravity reports used: 0 before its first model call; leave context_tokens unset until usage is non-zero.
    const zeroInitial = reduceLog([{ seq: 1, ts: 1, kind: "usage_update", payload: { used: 0, size: 1_048_576 } }])
    expect(zeroInitial.context_tokens).toBeUndefined()
    expect(zeroInitial.context_limit).toBe(1_048_576)
  })
  it("keeps compactions at their original position while appending and replacing summaries", () => {
    const entries: LogEntry[] = [
      { seq: 1, ts: 1, kind: "compaction_update", payload: { compactionId: "cmp_1", status: "in_progress" } },
      { seq: 2, ts: 2, kind: "agent_message_chunk", payload: { text: { text: "Between" } } },
      { seq: 3, ts: 3, kind: "compaction_summary_chunk", payload: { compactionId: "cmp_1", content: { type: "text", text: "first " } } },
      { seq: 4, ts: 4, kind: "compaction_summary_chunk", payload: { compactionId: "cmp_1", content: { type: "text", text: "summary" } } },
      { seq: 5, ts: 5, kind: "compaction_update", payload: { compactionId: "cmp_2", status: "in_progress" } },
      {
        seq: 6,
        ts: 6,
        kind: "compaction_update",
        payload: { compactionId: "cmp_1", status: "completed", summary: [{ type: "text", text: "replacement" }] },
      },
    ]
    const chunked = reduceLog(entries.slice(0, 4))
    expect(chunked.items[0]?.data).toMatchObject({ compactionId: "cmp_1", summary: "first summary" })

    const rawPatch = entries[5]!.payload
    const replaced = reduceLog(entries)
    expect(replaced.items.map((item) => item.kind)).toEqual(["compaction", "agent_message_chunk", "compaction"])
    expect(replaced.items[0]?.data).toMatchObject({ compactionId: "cmp_1", status: "completed", summary: "replacement" })
    expect(entries[5]!.payload).toBe(rawPatch)

    entries.push({
      seq: 7,
      ts: 7,
      kind: "compaction_update",
      payload: { compactionId: "cmp_1", status: "completed", summary: null },
    })
    expect(reduceLog(entries).items[0]?.data).toMatchObject({ compactionId: "cmp_1", summary: "" })
  })
  it("preserves logged multi-image references while merging user text chunks", () => {
    const images = [
      { blob: "sha256:one", name: "one.png", width: 10, height: 20, kind: "image" as const },
      { blob: "sha256:two", name: "two.webp", width: 30, height: 40, kind: "resource_link" as const },
    ]
    const state = reduceLog([
      { seq: 1, ts: 1, kind: "user_message_chunk", payload: { text: { text: "Review" }, images } },
      { seq: 2, ts: 2, kind: "user_message_chunk", payload: { text: { text: " these" } } },
    ])
    expect(state.items).toMatchObject([{ kind: "user_message_chunk", data: { text: { text: "Review these" }, images } }])
  })



  it("resolves only the matching request among overlapping permission and elicitation cards", () => {
    const entries: LogEntry[] = [
      { seq: 1, ts: 1, kind: "permission_request", payload: { requestId: "p1" } },
      { seq: 2, ts: 2, kind: "elicitation", payload: { elicitationId: "e1" } },
      { seq: 3, ts: 3, kind: "permission_request", payload: { requestId: "p2" } },
      { seq: 4, ts: 4, kind: "permission_result", payload: { requestId: "p1", optionId: "allow" } },
      { seq: 5, ts: 5, kind: "elicitation_result", payload: { elicitationId: "e1", value: "Direct" } },
    ]
    const state = reduceLog(entries)
    expect(state.needs_you).toBe(true)
    expect(state.items).toMatchObject([
      {
        kind: "permission",
        data: { requestId: "p1", resolved: true, result: { requestId: "p1", optionId: "allow" } },
      },
      {
        kind: "elicitation",
        data: { elicitationId: "e1", resolved: true, result: { elicitationId: "e1", value: "Direct" } },
      },
      { kind: "permission", data: { requestId: "p2" } },
    ])
  })

  it("keeps a question past turn_end and makes it inactive after agent_exit", () => {
    const entries: LogEntry[] = [
      { seq: 1, ts: 1, kind: "elicitation", payload: { elicitationId: "e1" } },
      { seq: 2, ts: 2, kind: "turn_end", payload: {} },
    ]
    const ended = reduceLog(entries)
    expect(ended.working).toBe(false)
    expect(ended.needs_you).toBe(true)
    const exited = reduceLog([...entries, { seq: 3, ts: 3, kind: "agent_exit", payload: {} }])
    expect(exited.needs_you).toBe(false)
    const inactiveItem = exited.items[0]!.data as { inactive?: boolean; result?: unknown }
    expect(inactiveItem.inactive).toBe(true)
    expect(inactiveItem).not.toHaveProperty("result")
  })

  it("releases a question when its turn is cancelled or the agent withdraws it", () => {
    const entries: LogEntry[] = [
      { seq: 1, ts: 1, kind: "elicitation", payload: { elicitationId: "e1" } },
      { seq: 2, ts: 2, kind: "elicitation", payload: { elicitationId: "e2", agentElicitationId: "oauth" } },
      { seq: 3, ts: 3, kind: "turn_end", payload: { stopReason: "cancelled" } },
    ]
    const ended = reduceLog(entries)
    expect(ended.items.map((item) => (item.data as { inactive?: boolean }).inactive)).toEqual([true, undefined])
    expect(ended.needs_you).toBe(true)
    const withdrawn = reduceLog([...entries, { seq: 4, ts: 4, kind: "elicitation_result", payload: { elicitationId: "e2", cancelled: true } }])
    expect(withdrawn.needs_you).toBe(false)
    expect(withdrawn.items[1]!.data).not.toHaveProperty("resolved")
  })

  it("clears working after turn_end", () => {
    const entries: LogEntry[] = [
      { seq: 1, ts: 1, kind: "prompt", payload: { text: "hi" } },
      { seq: 2, ts: 2, kind: "turn_end", payload: { status: "completed" } },
    ]
    expect(reduceLog(entries).working).toBe(false)
  })

  it("ends Claude's own follow-up cycle on its origin-stamped usage, but not inside a user turn", () => {
    const origin = { _meta: { "_claude/origin": { kind: "task-notification" } }, used: 10 }
    const cycle: LogEntry[] = [
      { seq: 1, ts: 1, kind: "prompt", payload: { text: { text: "go" } } },
      { seq: 2, ts: 2, kind: "turn_end", payload: {} },
      { seq: 3, ts: 3, kind: "agent_message_chunk", payload: { text: { text: "summary" } } },
    ]
    expect(reduceLog(cycle).working).toBe(true)
    expect(reduceLog([...cycle, { seq: 4, ts: 4, kind: "usage_update", payload: origin }]).working).toBe(false)
    expect(reduceLog([...cycle, { seq: 4, ts: 4, kind: "prompt", payload: {} }, { seq: 5, ts: 5, kind: "usage_update", payload: origin }]).working).toBe(true)
  })

  it("bounds Codex's unprompted goal work by its thread status, but not inside a user turn", () => {
    const thread = (seq: number, type: string): LogEntry => ({ seq, ts: seq, kind: "session_info_update", payload: { _meta: { codex: { threadStatus: { type } } } } })
    const ended: LogEntry[] = [{ seq: 1, ts: 1, kind: "prompt", payload: { text: { text: "/goal ship" } } }, { seq: 2, ts: 2, kind: "turn_end", payload: {} }]
    expect(reduceLog([...ended, thread(3, "active")]).working).toBe(true)
    expect(reduceLog([...ended, thread(3, "active"), thread(4, "idle")]).working).toBe(false)
    expect(reduceLog([ended[0]!, thread(2, "idle")]).working).toBe(true)
  })
  it("clears working after agent_exit", () => {
    const entries: LogEntry[] = [
      { seq: 1, ts: 1, kind: "prompt", payload: { text: "hi" } },
      { seq: 2, ts: 2, kind: "agent_exit", payload: {} },
    ]
    const state = reduceLog(entries)
    expect(state.working).toBe(false)
    expect(state.needs_you).toBe(false)
  })

  it("gives items a stable seq as the log grows", () => {
    const log: LogEntry[] = [
      { seq: 5, ts: 50, kind: "tool_call", payload: { toolCallId: "t" } },
      { seq: 6, ts: 60, kind: "tool_call_update", payload: { toolCallId: "t", status: "completed" } },
      { seq: 7, ts: 70, kind: "agent_message_chunk", payload: { text: { text: "a" } } },
      { seq: 8, ts: 80, kind: "agent_message_chunk", payload: { text: { text: "b" } } },
    ]
    const short = reduceLog(log.slice(0, 3)).items
    const full = reduceLog(log).items
    expect(short.map((i) => i.seq)).toEqual([5, 7])
    expect(full.map((i) => i.seq)).toEqual([5, 7])
    expect(full[0]).toMatchObject({ ts: 50, endTs: 60 })
  })

  it("keeps a tool's title and kind through partial updates", () => {
    const { items } = reduceLog([
      { seq: 1, ts: 1, kind: "tool_call", payload: { toolCallId: "t", kind: "execute", title: "Terminal", status: "pending" } },
      { seq: 2, ts: 2, kind: "tool_call_update", payload: { toolCallId: "t", title: "go test ./..." } },
      { seq: 3, ts: 3, kind: "tool_call_update", payload: { toolCallId: "t", status: "completed", rawOutput: "ok" } },
    ])
    expect(items[0]!.data).toMatchObject({ kind: "execute", title: "go test ./...", status: "completed", rawOutput: "ok" })
  })

  it("retires a permission left behind by a failed turn", () => {
    const state = reduceLog([
      { seq: 1, ts: 1, kind: "permission_request", payload: { requestId: "p1", options: [] } },
      { seq: 2, ts: 2, kind: "turn_end", payload: { stopReason: "error" } },
    ])
    expect(state.needs_you).toBe(false)
    expect(state.items[0]!.data).toMatchObject({ inactive: true })
  })
})

function loadJSONL(name: string): LogEntry[] {
  const path = join(dirname(fileURLToPath(import.meta.url)), "..", "..", "..", "..", "testdata", "acp", name)
  return readFileSync(path, "utf8").split("\n").filter(Boolean).map((line) => JSON.parse(line) as LogEntry)
}

describe("reduceLog subagents", () => {
  it("routes child entries into their own threads and links the spawning tool", () => {
    const state = reduceLog(loadJSONL("subagents.jsonl"))
    const subagents = state.subagents ?? {}
    expect(Object.keys(subagents).sort()).toEqual(["sub-explore", "sub-review"])
    const explore = subagents["sub-explore"]!
    expect(explore).toMatchObject({ title: "Explore", toolCallId: "toolu_explore", cancellable: true, state: "idle", stopReason: "end_turn" })
    expect(explore.thread.items[0]?.kind).toBe("task")
    expect(explore.tools).toBeGreaterThan(0)
    // No child text leaks into the parent thread.
    const parentText = state.items.filter((item) => item.kind === "agent_message_chunk").map((item) => JSON.stringify(item.data)).join(" ")
    expect(parentText).not.toContain("Searching the worker routes")
    expect(state.needs_you).toBe(false)
  })

  it("opens a Claude child with its brief, then its own text and tools", () => {
    // Claude (AIR) never logs the Agent tool call: the brief arrives only as the announcement's description.
    const child = reduceLog(loadJSONL("subagents-claude.jsonl")).subagents?.["a8e94770c47f3bd03"]
    expect(child?.thread.items.map((item) => item.kind)).toEqual(["task", "agent_message_chunk", "tool", "agent_message_chunk"])
    expect(child?.thread.items[0]?.data).toEqual({ text: { text: "Read the reducer and find where the child's brief is dropped." } })
    expect(child?.tools).toBe(1)
    // An RFD child already has its brief as a session message; the short description is not repeated.
    const explore = reduceLog(loadJSONL("subagents.jsonl")).subagents?.["sub-explore"]
    expect(explore?.thread.items.filter((item) => item.kind === "task")).toEqual([expect.objectContaining({ data: { text: { text: "Find where POST /conversation/cancel is handled." } } })])
  })

  it("briefs a flattened child from its parent tool call's prompt", () => {
    const state = reduceLog([
      { seq: 1, ts: 1, kind: "tool_call", payload: { toolCallId: "t1", title: "Task", rawInput: { description: "Find it", prompt: "Find the cancel route." } } },
      { seq: 2, ts: 2, kind: "agent_message_chunk", payload: { _subagent: "tool:t1", text: { text: "Searching." } } },
    ])
    expect(state.subagents?.["tool:t1"]?.thread.items.map((item) => [item.kind, item.data])).toEqual([
      ["task", { text: { text: "Find the cancel route." } }],
      ["agent_message_chunk", { _subagent: "tool:t1", text: { text: "Searching." } }],
    ])
  })

  it("a pending child permission makes the chat need you", () => {
    const entries = loadJSONL("subagents.jsonl")
    const cut = entries.findIndex((entry) => entry.kind === "permission_result")
    expect(reduceLog(entries.slice(0, cut)).needs_you).toBe(true)
  })

  it("groups Claude's flat parentToolUseId stamping under the Task tool", () => {
    const state = reduceLog([
      { seq: 1, ts: 1, kind: "tool_call", payload: { toolCallId: "t1", title: "Task", status: "in_progress" } },
      { seq: 2, ts: 2, kind: "tool_call", payload: { _subagent: "tool:t1", toolCallId: "c1", title: "grep" } },
      { seq: 3, ts: 3, kind: "agent_message_chunk", payload: { _subagent: "tool:t1", text: { text: "child" } } },
    ])
    expect(state.subagents?.["tool:t1"]).toMatchObject({ toolCallId: "t1", tools: 1, state: "running" })
    expect(state.items.map((item) => item.kind)).toEqual(["tool", "subagent"])
  })

  it("ends a flattened subagent with its parent's turn, which waited for it", () => {
    const state = reduceLog([
      { seq: 1, ts: 1, kind: "tool_call", payload: { _subagent: "tool:t1", toolCallId: "c1", title: "sleep 20" } },
      { seq: 2, ts: 9, kind: "turn_end", payload: { stopReason: "end_turn" } },
    ])
    expect(state.subagents?.["tool:t1"]).toMatchObject({ state: "idle", endTs: 9 })
  })

  it("does not show a subagent from a settings broadcast alone", () => {
    // Its work lies before the loaded tail; only a worker restart's config update is in it.
    const state = reduceLog([
      { seq: 6140, ts: 1, kind: "config_option_update", payload: { _subagent: "a1", configOptions: [] } },
      { seq: 6141, ts: 2, kind: "agent_message_chunk", payload: { text: { text: "parent" } } },
    ])
    expect(state.subagents).toBeUndefined()
    expect(state.items.map((item) => item.kind)).toEqual(["agent_message_chunk"])
  })
})

describe("reduceLog queue, goal and turns", () => {
  it("tracks the queue from queued and dequeued entries, edits replace", () => {
    const state = reduceLog([
      { seq: 1, ts: 1, kind: "queued_prompt", payload: { queueId: "q1", text: { text: "a" } } },
      { seq: 2, ts: 2, kind: "queued_prompt", payload: { queueId: "q2", text: { text: "b" } } },
      { seq: 3, ts: 3, kind: "queued_prompt", payload: { queueId: "q1", text: { text: "a2" } } },
      { seq: 4, ts: 4, kind: "dequeued_prompt", payload: { queueId: "q2", reason: "removed" } },
    ])
    expect(state.queue?.map((item) => [item.queueId, item.text?.text])).toEqual([["q1", "a2"]])
  })

  it("shows a delivered prompt in the queue until the agent takes it in", () => {
    const delivered: LogEntry[] = [
      { seq: 1, ts: 1, kind: "prompt", payload: { text: { text: "go" } } },
      { seq: 2, ts: 2, kind: "queued_prompt", payload: { queueId: "q1", text: { text: "also" }, delivered: true } },
    ]
    expect(reduceLog(delivered).queue).toMatchObject([{ queueId: "q1", delivered: true }])
    const taken = reduceLog([...delivered, { seq: 3, ts: 3, kind: "prompt", payload: { queueId: "q1", text: { text: "also" } } }])
    expect(taken.queue).toBeUndefined()
    expect(taken.items.filter((item) => item.kind === "user_message_chunk")).toHaveLength(2)
  })

  it("keeps the latest goal and records one thread line per state change", () => {
    const goal = { objective: "Ship", state: "active" as const, active_ms: 0 }
    const state = reduceLog([
      { seq: 1, ts: 1, kind: "goal_update", payload: goal },
      { seq: 2, ts: 2, kind: "goal_update", payload: { ...goal, turns: 1 } },
      { seq: 3, ts: 3, kind: "goal_update", payload: { ...goal, state: "met", turns: 2, active_ms: 5000 } },
    ])
    expect(state.goal).toMatchObject({ state: "met", turns: 2 })
    expect(state.items.filter((item) => item.kind === "goal")).toHaveLength(2)
    expect(reduceLog([{ seq: 1, ts: 1, kind: "goal_update", payload: { ...goal, state: "cleared" } }]).goal).toBeUndefined()
  })

  it("measures the last turn and a compaction's before and after", () => {
    const state = reduceLog([
      { seq: 1, ts: 1000, kind: "usage_update", payload: { used: 1000, size: 10_000, cost: { amount: 0.1, currency: "USD" } } },
      { seq: 2, ts: 2000, kind: "prompt", payload: { text: { text: "go" } } },
      { seq: 3, ts: 3000, kind: "usage_update", payload: { used: 9000, size: 10_000, cost: { amount: 0.25, currency: "USD" } } },
      { seq: 4, ts: 9000, kind: "turn_end", payload: { stopReason: "end_turn" } },
      { seq: 5, ts: 9100, kind: "compaction_update", payload: { compactionId: "c", status: "in_progress" } },
      { seq: 6, ts: 9200, kind: "compaction_update", payload: { compactionId: "c", status: "completed", summary: [] } },
      { seq: 7, ts: 9300, kind: "usage_update", payload: { used: 2000, size: 10_000 } },
    ])
    expect(state.last_turn?.ms).toBe(7000)
    expect(state.last_turn?.tokens).toBe(8000)
    expect(state.last_turn?.cost).toBeCloseTo(0.15)
    expect(state.items.find((item) => item.kind === "compaction")?.data).toMatchObject({ before: 9000, after: 2000 })
  })
})

describe("reduceThread", () => {
  it("applies streamed entries alone, matches a full replay, and keeps finished items identical", () => {
    const all = loadFixture()
    let shown: LogEntry[] = []
    let previous = reduceThread("fixture", shown)
    for (const entry of all) {
      shown = [...shown, entry]
      const next = reduceThread("fixture", shown)
      expect(next).toEqual(reduceLog(shown))
      // Items before the newest change are the same objects, so React skips them.
      const untouched = previous.items.findIndex((item, index) => next.items[index] !== item)
      for (let i = 0; i < (untouched < 0 ? previous.items.length : untouched); i++) expect(next.items[i]).toBe(previous.items[i])
      previous = next
    }
    // A refetch hands over new objects; the result is rebuilt, not appended twice.
    const refetched = all.map((entry) => ({ ...entry }))
    expect(reduceThread("fixture", refetched)).toEqual(reduceLog(all))
  })
  it("re-snapshots only the subagents an entry touched", () => {
    const all = loadJSONL("subagents.jsonl")
    let previous = reduceThread("subagents", [])
    for (let n = 1; n <= all.length; n++) {
      const shown = all.slice(0, n)
      const next = reduceThread("subagents", shown)
      expect(next).toEqual(reduceLog(shown))
      const touched = (all[n - 1]!.payload as { _subagent?: string } | undefined)?._subagent
      for (const [id, sub] of Object.entries(previous.subagents ?? {})) {
        // Answers reach every child, so only plain entries for another child prove reuse.
        if (touched && id !== touched) expect(next.subagents?.[id]?.thread).toBe(sub.thread)
      }
      previous = next
    }
  })
})

describe("tool calls outside the loaded window (P1.34)", () => {
  const call: LogEntry = { seq: 1, ts: 1, kind: "tool_call", payload: { toolCallId: "t1", title: "Read config.go", kind: "read", status: "pending" } }
  const update = (seq: number, status: string): LogEntry => ({ seq, ts: seq, kind: "tool_call_update", payload: { toolCallId: "t1", status } })

  it("keeps one row per orphan update stream, and titles it once older entries are prepended", () => {
    const tail = [update(2, "in_progress"), update(3, "completed")]
    expect(reduceThread("p134", tail).items.filter((item) => item.kind === "tool")).toHaveLength(1)
    const tools = reduceThread("p134", [call, ...tail]).items.filter((item) => item.kind === "tool")
    expect(tools).toHaveLength(1)
    expect(tools[0]!.data).toMatchObject({ title: "Read config.go", kind: "read", status: "completed" })
  })
})

it("removes code-mode refusals from live and saved threads while keeping other failures and approvals", () => {
  const tool = (seq: number, toolCallId: string): LogEntry => ({
    seq, ts: seq, kind: "tool_call", payload: { toolCallId, status: "pending" },
  })
  const fail = (seq: number, toolCallId: string, fields: object = {}): LogEntry => ({
    seq, ts: seq, kind: "tool_call_update", payload: { toolCallId, status: "failed", ...fields },
  })
  const refuse = (seq: number, id: string) => fail(seq, id, { _codeModeRefused: true })
  const entries = [tool(1, "worker"), tool(2, "hook")]
  expect(reduceThread("code-mode-refusals", entries)).toMatchObject({ working: true })
  entries.push(refuse(3, "worker"), refuse(4, "hook"), fail(5, "worker"))
  expect(reduceThread("code-mode-refusals", entries)).toMatchObject({ items: [], working: false, needs_you: false })
  expect(reduceLog(entries.slice(2))).toMatchObject({ items: [], working: false, needs_you: false })
  const late = [refuse(1, "late"), tool(2, "late")]
  expect(reduceLog(late)).toMatchObject({ items: [], working: false, needs_you: false })
  const child = late.map((entry) => ({ ...entry, payload: { ...entry.payload as object, _subagent: "child" } }))
  expect(reduceLog(child).items).toEqual([])

  entries.push(
    { seq: 6, ts: 6, kind: "prompt", payload: {} },
    tool(7, "hidden"),
    tool(8, "person"),
    { seq: 9, ts: 9, kind: "permission_request", payload: { requestId: "p", toolCallId: "person" } },
    refuse(10, "hidden"),
  )
  expect(reduceThread("code-mode-refusals", entries)).toMatchObject({ working: true, needs_you: true })
  entries.push(
    { seq: 11, ts: 11, kind: "permission_result", payload: { requestId: "p", optionId: "deny" } },
    fail(12, "person", { rawOutput: { permissionDenied: true } }),
    tool(13, "failure"),
    fail(14, "failure"),
    { seq: 15, ts: 15, kind: "turn_end", payload: {} },
  )
  const state = reduceThread("code-mode-refusals", entries)
  expect(state).toEqual(reduceLog(entries))
  expect(state).toMatchObject({ working: false, needs_you: false })
  expect(state.items.filter((item) => item.kind === "tool").map((item) => item.data)).toMatchObject([
    { toolCallId: "person", status: "failed" },
    { toolCallId: "failure", status: "failed" },
  ])
})

describe("helperSubagents", () => {
  const tool = (seq: number, id: string, rawOutput: unknown): ThreadItem => ({ kind: "tool", seq, ts: seq, data: { toolCallId: id, rawOutput } }) as ThreadItem
  const helper = { id: "session-H1", harness: "claude", name: "Find the bug", conversation_state: "working", state: { running: true } } as SessionInfo

  it("cards the helper on the tool call that started it, not on later reads", () => {
    const cards = helperSubagents([tool(1, "start", { session: { id: "session-H1" } }), tool(2, "wait", { sessions: [{ id: "session-H1" }] })], [helper])
    expect(Object.keys(cards)).toEqual(["helper:session-H1"])
    expect(cards["helper:session-H1"]).toMatchObject({ toolCallId: "start", title: "Find the bug", harness: "claude", state: "working", cancellable: true })
  })

  it("keeps a script card when its result mentions a helper ID", () => {
    const script = { ...tool(1, "script", { result: "session-H1" }), script: { rows: [], results: [] } }
    expect(helperSubagents([script], [helper])).toEqual({})
  })

  it("links by start time when the agent sends no tool result", () => {
    const started = { ...helper, started_at: new Date(5000).toISOString() } as SessionInfo
    const items = [{ kind: "tool", seq: 1, ts: 1000, data: { toolCallId: "grep", title: "grep" } }, { kind: "tool", seq: 2, ts: 4000, data: { toolCallId: "run", title: "Run mcp_agentpack_run_helper" } }] as ThreadItem[]
    expect(helperSubagents(items, [started])["helper:session-H1"]?.toolCallId).toBe("run")
  })

  it("shows a finished helper as done", () => {
    const done = { ...helper, conversation_state: "idle" } as SessionInfo
    expect(helperSubagents([tool(1, "start", "session-H1")], [done])["helper:session-H1"]).toMatchObject({ state: "idle", cancellable: false })
  })
})

// Go is authoritative: TestReducedTraces in internal/acp writes each fixture's per-entry state.
describe("Go reducer conformance", () => {
  const dir = dirname(fixture)
  for (const name of readdirSync(dir).filter((file) => file.endsWith(".reduced.json"))) {
    it(`matches ${name}`, () => {
      const entries = readFileSync(join(dir, name.replace(".reduced.json", ".jsonl")), "utf8").split("\n").filter(Boolean).map((line) => JSON.parse(line) as LogEntry)
      const want = (JSON.parse(readFileSync(join(dir, name), "utf8")) as Record<string, unknown>[]).map(({ waiting: _waiting, ...step }) => step)
      const got = entries.map((entry, i) => {
        const state = reduceLog(entries.slice(0, i + 1))
        return {
          seq: entry.seq,
          working: state.working,
          needs_you: state.needs_you,
          ...(state.context_tokens ? { context_tokens: state.context_tokens } : {}),
          ...(state.context_limit ? { context_limit: state.context_limit } : {}),
          ...(state.cost_usd ? { cost_usd: state.cost_usd } : {}),
        }
      })
      expect(got).toEqual(want)
    })
  }  it("opens a compaction from a summary chunk that arrives before its status", () => {
    const state = reduceLog([{ seq: 1, ts: 1, kind: "compaction_summary_chunk", payload: { compactionId: "c0", content: { type: "text", text: "Summary" } } }])
    expect(state.items.map((item) => item.data)).toEqual([{ compactionId: "c0", status: "in_progress", summary: "Summary" }])
  })
})

describe("retry status", () => {
  const capacity = { sessionUpdate: "retry_status", title: "Model at capacity", details: "Selected model is at capacity. Please try a different model.", attempt: 1, maxAttempts: 5 }
  const prompt: LogEntry = { seq: 1, ts: 1_000, kind: "prompt", payload: { text: { text: "go" } } }
  const retry: LogEntry = { seq: 2, ts: 2_000, kind: "retry_status", payload: capacity }
  const wait: LogEntry = { seq: 3, ts: 3_000, kind: "retry_status", payload: { ...capacity, retryAt: 341_000 } }

  it("shows the agent's retry and adds the wait it logged", () => {
    expect(reduceThread("retry-wait", [prompt, retry, wait]).retry).toEqual({ ...capacity, ts: 2_000, retryAt: 341_000 })
  })

  it("clears on progress or the turn's end, and a late wait does not bring it back", () => {
    const chunk: LogEntry = { seq: 3, ts: 2_500, kind: "agent_message_chunk", payload: { content: { type: "text", text: "back" } } }
    expect(reduceThread("retry-progress", [prompt, retry, chunk, { ...wait, seq: 4 }]).retry).toBeUndefined()
    expect(reduceThread("retry-end", [prompt, retry, { seq: 3, ts: 3_000, kind: "turn_end", payload: { stopReason: "cancelled" } }]).retry).toBeUndefined()
  })
})
