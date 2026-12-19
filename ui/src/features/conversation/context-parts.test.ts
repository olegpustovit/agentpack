// @vitest-environment node

import { describe, expect, it } from "vitest"
import type { ThreadItem } from "./model"
import { contextParts } from "./context-parts"

const say = (kind: string, text: string): ThreadItem => ({ kind, data: { text: { text } } })

describe("context parts", () => {
  it("uses the last completed compaction as the start of the breakdown", () => {
    const items: ThreadItem[] = [say("user_message_chunk", "x".repeat(4000)), { kind: "compaction", data: { status: "completed" } }, { kind: "compaction", data: { status: "failed" } }, say("user_message_chunk", "x".repeat(400)), say("agent_message_chunk", "y".repeat(400))]
    const { parts, partial } = contextParts(items, 10_000, true)
    expect(partial).toBe(false)
    expect(Object.fromEntries(parts.map((part) => [part.key, part.tokens]))).toEqual({ messages: 200, tools: 0, unattributed: 9_800 })
  })

  it("counts what tools brought in once, without JSON escaping or rendered diffs", () => {
    const command = `python3 -c "print(\\"${"x".repeat(3990)}\\")"`
    const tool = {
      rawInput: { command },
      content: [{ type: "content", content: { type: "text", text: `Action: exec ${command}` } }, { type: "diff", oldText: "y".repeat(8000), newText: "z" }],
      rawOutput: "w".repeat(400),
    }
    const { parts } = contextParts([{ kind: "tool", data: tool }], 5_000)
    const tools = parts.find((part) => part.key === "tools")!.tokens
    const once = Math.ceil((`Action: exec ${command}`.length + 400) / 4)
    expect(tools).toBeGreaterThanOrEqual(once)
    expect(tools).toBeLessThan(once + 5) // block type tags are counted too
  })

  it("shrinks overshooting estimates to the reported total", () => {
    const { parts } = contextParts([say("agent_message_chunk", "1234"), { kind: "tool", data: { rawOutput: "1234" } }], 1)
    expect(parts.map((part) => part.tokens)).toEqual([1, 0, 0])
  })
})
