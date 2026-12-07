import { expect, test } from "vitest"
import { forget, parts, percent, rebuild } from "./context"
import type { Thread } from "./store"

const thread: Thread = {
  id: "t", title: "t", agents: ["a"], at: 0, items: [{ kind: "user_message_chunk", seq: 1, data: { text: { text: "x".repeat(40) } } }],
  memories: [{ id: "m", text: "x".repeat(40), scope: "project", source: "here" }],
  context: { a: { used: 1000, size: 2000, rebuilt: "never", charter: "v1", memories: ["m"], removed: ["m"], start: 1, tools: [{ name: "sh", tokens: 300 }], files: [] } },
}

test("rebuild drops tool results and removed facts; forget removes everywhere", () => {
  expect(percent(thread.context!.a)).toBe("50%")
  expect(parts(thread, thread.context!.a!).unseen).toBe(1000 - 10 - 10 - 300)
  const next = rebuild(thread, "a").context!.a!
  expect([next.used, next.memories, next.tools[0]!.cleared]).toEqual([690, [], true])
  expect(forget(thread, "m").context!.a!.memories).toEqual([])
})
