import { afterEach, describe, expect, it } from "vitest"
import { loadProjectFilters, loadStartChoices, saveProjectFilters, saveStartChoices } from "./choices"

describe("remembered new-session choices", () => {
  afterEach(() => {
    localStorage.clear()
  })

  it("keeps agent, mode and view per folder and ignores junk", () => {
    saveStartChoices("/a", { harness: "codex", mode: "review", view: "terminal" })
    expect(loadStartChoices("/a")).toEqual({ harness: "codex", mode: "review", view: "terminal" })
    expect(loadStartChoices("/b")).toEqual({ harness: undefined, mode: undefined, view: undefined })
    localStorage.setItem("agentpack.newSession./c", JSON.stringify({ harness: 3, view: "tv" }))
    expect(loadStartChoices("/c")).toEqual({ harness: undefined, mode: undefined, view: undefined })
  })

  it("keeps the GitHub filter on by default and persists turning it off", () => {
    expect(loadProjectFilters()).toEqual({ machine: "all", agent: "all", github: true })
    saveProjectFilters({ machine: "birch", agent: "claude", github: false })
    expect(loadProjectFilters()).toEqual({ machine: "birch", agent: "claude", github: false })
    localStorage.setItem("agentpack.projectFilters", JSON.stringify({ machine: "x" }))
    expect(loadProjectFilters()).toEqual({ machine: "x", agent: "all", github: true })
  })
})
