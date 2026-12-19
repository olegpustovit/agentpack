// @vitest-environment node

import { describe, expect, it } from "vitest"
import { levelLabel, shortModeLabel } from "./chat-config"

describe("composer labels", () => {
  it("shortens the row's words and keeps the agent's others", () => {
    expect(shortModeLabel("Bypass permissions")).toBe("Bypass")
    expect(shortModeLabel("Full access")).toBe("Full access")
    expect(levelLabel("Xhigh")).toBe("Extra high")
    expect(levelLabel("Max")).toBe("Max")
  })
})
