// @vitest-environment node

import { expect, test } from "vitest"
import { applyMemoryOp, overlap, type CrewAgent, type CrewMemory } from "./queries"

const honey = { id: "honey", name: "Honey", job: "Writes release notes and docs", handles: ["Release notes drafts"] } as CrewAgent

test("a job that repeats another agent's handles is named", () => {
  expect(overlap({ id: "", job: "Writes the release note", handles: [] }, [honey])?.name).toBe("Honey")
  expect(overlap({ id: "", job: "Ships releases", handles: [] }, [honey])).toBeUndefined()
  expect(overlap(honey, [honey])).toBeUndefined()
  expect(overlap({ id: "", job: "Writes the release note", handles: [] }, [{ ...honey, retired_at: "2026-12-01T00:00:00Z" }])).toBeUndefined()
})

test("forget keeps an active fact restorable but drops a proposal", () => {
  const initial: CrewMemory[] = [
    { id: "a", scope: "owner", scope_id: "", kind: "fact", text: "Keep it short", stated: true, status: "active", pinned: true, author: "owner", recorded_at: "2026-12-01T00:00:00Z" },
    { id: "p", scope: "owner", scope_id: "", kind: "fact", text: "Ship on Fridays", stated: false, status: "proposed", pinned: false, author: "honey", recorded_at: "2026-12-01T00:00:00Z" },
  ]
  const afterForget = applyMemoryOp(applyMemoryOp(initial, "a", "forget"), "p", "forget")
  expect(afterForget.map((m) => [m.id, m.status, m.pinned])).toEqual([["a", "forgotten", false]])
  const restored = applyMemoryOp(afterForget, "a", "restore")
  expect(restored[0]!.status).toBe("active")
})

test("restore leaves one live side, in both directions", () => {
  const initial: CrewMemory[] = [
    { id: "a", scope: "project", scope_id: "agentpack", kind: "fact", text: "Old", stated: true, status: "superseded", pinned: false, author: "owner", recorded_at: "2026-11-01T00:00:00Z" },
    { id: "b", scope: "project", scope_id: "agentpack", kind: "fact", text: "New", stated: true, status: "active", pinned: false, supersedes: "a", author: "owner", recorded_at: "2026-12-01T00:00:00Z" },
  ]
  const live = (list: CrewMemory[]) => list.filter((m) => m.status === "active").map((m) => m.id)
  const first = applyMemoryOp(initial, "a", "restore")
  expect(live(first)).toEqual(["a"])
  const second = applyMemoryOp(first, "b", "restore")
  expect(live(second)).toEqual(["b"])
})
