import { expect, test } from "vitest"
import { forget, measured, mentioned, mentionHints, receipt, turns } from "./context"
import type { Thread } from "./store"

const post = (seq: number, by?: string) => ({ kind: by ? "agent_message_chunk" : "user_message_chunk", seq, data: { by, text: { text: "x".repeat(40) } } })
const thread: Thread = {
  id: "t", title: "t", agents: ["a"], at: 0, items: [post(1), post(2, "a"), post(3, "a"), post(4), post(5, "a")],
  memories: [{ id: "m", text: "x".repeat(40), scope: "project", source: "here" }],
  context: { a: { size: 2000, used: { 5: 1000 }, memories: ["m"], summary: "s", start: 3, results: [{ name: "build", tokens: 300, seq: 4 }] } },
}

test("a receipt holds what was sent before that turn; forget removes everywhere", () => {
  const context = thread.context!.a!
  expect(measured(context.used![5], context.size)).toBe("50% of 2k")
  expect(turns(thread).map((turn) => turn.seq)).toEqual([2, 5])
  const first = receipt(thread, context, 2)
  expect([first.posts.length, first.summary, first.results]).toEqual([1, undefined, []])
  const last = receipt(thread, context, 5)
  expect([last.posts.length, last.covered, last.sizes.results]).toEqual([2, 2, 300])
  expect(forget(thread, "m").context!.a!.memories).toEqual([])
})

test("@names pick the members, and complete while typing", () => {
  const members = [{ id: "p", name: "Pip" }, { id: "h", name: "Honey" }]
  expect(mentioned("@honey, draft it", members)).toEqual(["h"])
  expect(mentioned("mail@pip.dev @Pippa", members)).toEqual([])
  expect(mentionHints("ask @ho", ["Pip", "Honey"]).map((hint) => hint.value)).toEqual(["@Honey"])
  expect(mentionHints("ask @honey", ["Pip", "Honey"])).toEqual([])
})
