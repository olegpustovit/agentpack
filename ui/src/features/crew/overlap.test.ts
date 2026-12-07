import { expect, test } from "vitest"
import { forgetMemory, overlap, getCrew, restoreMemory, seedMemory, type CrewAgent, type Memory } from "./store"

const honey = { id: "honey", name: "Honey", job: "Writes release notes and docs", brings: ["Release notes drafts"] } as CrewAgent

test("a job that repeats another agent's brings-me is named", () => {
  expect(overlap({ id: "", job: "Writes the release note", brings: [] }, [honey])?.name).toBe("Honey")
  expect(overlap({ id: "", job: "Ships releases", brings: [] }, [honey])).toBeUndefined()
  expect(overlap(honey, [honey])).toBeUndefined()
})

test("forget keeps a fact restorable but drops a proposal", () => {
  seedMemory([{ id: "a", status: "active" } as Memory, { id: "p", status: "proposed" } as Memory], [])
  forgetMemory("a")
  forgetMemory("p")
  expect(getCrew().memories.map((m) => [m.id, m.status])).toEqual([["a", "forgotten"]])
  restoreMemory("a")
  expect(getCrew().memories[0]!.status).toBe("active")
})

test("restore leaves one live side, in both directions", () => {
  seedMemory([{ id: "a", status: "superseded" } as Memory, { id: "b", status: "active", replaces: "a" } as Memory], [])
  const live = () => getCrew().memories.filter((m) => m.status === "active").map((m) => m.id)
  restoreMemory("a")
  expect(live()).toEqual(["a"])
  restoreMemory("b")
  expect(live()).toEqual(["b"])
})
