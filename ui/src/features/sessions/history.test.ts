import { expect, test } from "vitest"
import { matchesFind } from "./history"
import type { ListedSession } from "./group"

test("Find matches every word against name, project, machine and agent", () => {
  const row = { id: "a", name: "Fix replication", directory: "/work/alpha", harness: "claude", machine: "m", machineName: "oracle-vm" } as ListedSession
  expect(matchesFind(row, "alpha oracle claude replic")).toBe(true)
  expect(matchesFind(row, "alpha codex")).toBe(false)
})
