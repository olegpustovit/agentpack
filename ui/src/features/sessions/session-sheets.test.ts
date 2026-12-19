// @vitest-environment node

import { expect, it } from "vitest"
import { moveFailure } from "./session-sheets"

it("reports only a failure from the current move", () => {
  const previous = { seq: 10, kind: "notice", payload: { code: "move_failed", description: "Old failure" } }
  const moving = { seq: 11, kind: "notice", payload: { code: "moving" } }
  const failed = { seq: 12, kind: "notice", payload: { code: "move_failed", description: "Folder unavailable" } }
  expect(moveFailure([previous], 10)).toBeUndefined()
  expect(moveFailure([previous, moving], 10)).toBeUndefined()
  expect(moveFailure([previous, moving, failed], 10)).toBe("Folder unavailable")
})
