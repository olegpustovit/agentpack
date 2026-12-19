// @vitest-environment node

import { describe, expect, it } from "vitest"
import { reduceThread } from "./reducer"

const goal = (seq: number, state: string, extra: Record<string, unknown> = {}) =>
  ({ seq, ts: seq, kind: "goal_update", payload: { objective: "Ship it", engine: "native", state, ...extra } })

describe("goal lines", () => {
  it("drops a quiet met line when the same goal picks up again, and keeps the last one", () => {
    const thread = reduceThread("t", [
      goal(1, "active"),
      goal(2, "met", { last_reason: "the agent finished", turns: 3 }),
      goal(3, "active", { turns: 3 }),
      goal(4, "met", { last_reason: "the agent finished", turns: 6 }),
    ])
    expect(thread.items.filter((item) => item.kind === "goal").map((item) => (item.data as { state: string }).state)).toEqual(["active", "met"])
  })

  it("shows the gateway's goal commands as goal lines, not as your messages", () => {
    const thread = reduceThread("t", [
      { seq: 1, ts: 1, kind: "prompt", payload: { text: { text: "/goal Ship it" }, goal: true } },
      goal(2, "active"),
      { seq: 3, ts: 3, kind: "prompt", payload: { text: { text: "keep going" } } },
    ])
    expect(thread.items.map((item) => item.kind)).toEqual(["goal", "user_message_chunk"])
  })

  it("keeps a pause and a resume by you", () => {
    const thread = reduceThread("t", [goal(1, "active"), goal(2, "paused", { last_reason: "stopped by the user" }), goal(3, "active", { turns: 2 })])
    expect(thread.items.filter((item) => item.kind === "goal").map((item) => (item.data as { state: string }).state)).toEqual(["active", "paused", "active"])
  })
})
