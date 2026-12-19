// @vitest-environment node

import { describe, expect, it } from "vitest"
import { reduceThread } from "./reducer"

const notice = (seq: number, code: string, title: string) => ({ seq, ts: seq, kind: "notice", payload: { sessionUpdate: "notice", severity: "info", code, title } })

describe("move lines", () => {
  it("keeps an in-progress move in the Working step", () => {
    const thread = reduceThread("moving", [notice(1, "moving", "Moving to kyiv-grid…")])
    expect(thread.items).toEqual([])
    expect(thread.moving).toEqual({ label: "Moving to kyiv-grid", since: 1 })
  })

  it("replaces the progress line with how the move ended", () => {
    const moved = reduceThread("t", [notice(1, "moving", "Moving to kyiv-grid…"), notice(2, "moved", "Moved from gigacomp to kyiv-grid")])
    expect(moved.items.map((item) => (item.data as { title: string }).title)).toEqual(["Moved from gigacomp to kyiv-grid"])
    expect(moved.moving).toBeUndefined()
    const failed = reduceThread("t", [notice(1, "moving", "Moving to kyiv-grid…"), notice(2, "move_failed", "Couldn't move to kyiv-grid")])
    expect(failed.items.map((item) => (item.data as { title: string }).title)).toEqual(["Couldn't move to kyiv-grid"])
    expect(failed.moving).toBeUndefined()
  })
})
