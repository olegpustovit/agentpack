import { describe, expect, it } from "vitest"
import type { ThreadItem } from "./model"
import { contextParts } from "./context-parts"

const say = (kind: string, text: string): ThreadItem => ({ kind, data: { text: { text } } })

describe("context parts", () => {
  it("counts the thread since the last compaction and leaves the rest to the agent's system part", () => {
    const items: ThreadItem[] = [say("user_message_chunk", "x".repeat(4000)), { kind: "compaction", data: {} }, say("user_message_chunk", "x".repeat(400)), say("agent_message_chunk", "y".repeat(400))]
    const parts = Object.fromEntries(contextParts(items, 10_000, 2_000).map((part) => [part.key, part.tokens]))
    expect(parts).toEqual({ system: 7_800, rules: 2_000, messages: 200, tools: 0 })
  })

  it("counts what tools brought in", () => {
    const parts = Object.fromEntries(contextParts([{ kind: "tool", data: { rawOutput: "x".repeat(3996) } }], 5_000).map((part) => [part.key, part.tokens]))
    expect(parts.tools).toBe(1_004) // the text plus its JSON framing
  })

  it("shrinks overshooting estimates to the reported total", () => {
    const parts = contextParts([say("agent_message_chunk", "z".repeat(40_000))], 3_000, 1_000)
    expect(parts.reduce((sum, part) => sum + part.tokens, 0)).toBe(3_000)
    expect(parts.find((part) => part.key === "system")?.tokens).toBe(0)
  })
})
