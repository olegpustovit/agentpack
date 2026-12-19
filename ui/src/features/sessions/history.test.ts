// @vitest-environment node

import { expect, test } from "vitest"
import { matchesFind } from "./history"
import type { ListedSession } from "./group"

test("Find matches every word against title, project, machine, agent, working and the root", () => {
  const row = { id: "a", name: "Fix replication", directory: "/work/alpha", harness: "claude", machine: "m", machineName: "oracle-vm", state: { running: true }, transport: "acp", conversation_state: "working" } as ListedSession
  expect(matchesFind(row, "alpha oracle claude replic working")).toBe(true)
  expect(matchesFind(row, "alpha codex")).toBe(false)
  expect(matchesFind(row, "metro replic", { ...row, name: "Metro redesign" })).toBe(true)
})
