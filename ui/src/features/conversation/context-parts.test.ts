import { describe, expect, it } from "vitest"
import type { ThreadItem } from "./model"
import { contextParts } from "./context-parts"

const say = (kind: string, text: string): ThreadItem => ({ kind, data: { text: { text } } })

describe("context parts", () => {
  it("counts the thread since the last compaction and leaves the rest to the agent's system part", () => {
    const items: ThreadItem[] = [say("user_message_chunk", "x".repeat(4000)), { kind: "compaction", data: { status: "completed" } }, { kind: "compaction", data: { status: "failed" } }, say("user_message_chunk", "x".repeat(400)), say("agent_message_chunk", "y".repeat(400))]
    const parts = Object.fromEntries(contextParts(items, 10_000).map((part) => [part.key, part.tokens]))
    expect(parts).toEqual({ system: 9_800, messages: 200, tools: 0 })
  })

  it("counts what tools brought in once, without JSON escaping or rendered diffs", () => {
    const command = `python3 -c "print(\\"${"x".repeat(3990)}\\")"`
    const tool = {
      rawInput: { command },
      content: [{ type: "content", content: { type: "text", text: `Action: exec ${command}` } }, { type: "diff", oldText: "y".repeat(8000), newText: "z" }],
      rawOutput: "w".repeat(400),
    }
    const parts = Object.fromEntries(contextParts([{ kind: "tool", data: tool }], 5_000).map((part) => [part.key, part.tokens]))
    const once = Math.ceil((`Action: exec ${command}`.length + 400) / 4)
    expect(parts.tools).toBeGreaterThanOrEqual(once)
    expect(parts.tools).toBeLessThan(once + 5) // block type tags are counted too

  })

  it("shrinks overshooting estimates to the reported total", () => {
    const parts = contextParts([say("agent_message_chunk", "z".repeat(40_000))], 3_000)
    expect(parts.reduce((sum, part) => sum + part.tokens, 0)).toBe(3_000)
    expect(parts.find((part) => part.key === "system")?.tokens).toBe(0)
  })
})
