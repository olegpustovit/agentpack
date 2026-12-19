// @vitest-environment node

import { describe, expect, it } from "vitest"
import { buildList, sessionLabel, sessionSubtitle, shortTitle, type ListedSession } from "./group"

const at = (minute: number) => new Date(Date.UTC(2026, 11, 8, 6, minute)).toISOString()
const idle = { interactive: false, running: true, restarting: false, rows: 0, columns: 0, exit_code: -1 }

// Rows shaped like GET /api/sessions: agent starts carry started_by.agent, helpers a parent_id.
function chat(id: string, extra: Partial<ListedSession> = {}): ListedSession {
  return {
    id, directory: "/work/agentpack", harness: "claude", mode: "default", transport: "acp", conversation_state: "idle",
    state: idle, started_at: at(0), started_by: { kind: "peer", user: "o@example.com" }, project_key: "github.com/o/agentpack",
    machine: "local", machineName: "laptop", offline: false, ...extra,
  }
}
const byAgent = (id: string, extra: Partial<ListedSession> = {}) => chat(id, { started_by: { kind: "peer", user: "o@example.com", agent: "codex" }, ...extra })

// The owner's Metro family: 10 helpers at depth 1, 36 below them, most ended, one still working.
function metro(): ListedSession[] {
  const rows = [chat("metro", { title: "Metro redesign", started_at: at(1) })]
  for (let lane = 0; lane < 10; lane++) {
    rows.push(byAgent(`lane-${lane}`, { parent_id: "metro", title: `Metro UI kit lane ${lane} brief`, started_at: at(2 + lane), ended_at: at(50) }))
    for (let worker = 0; worker < (lane < 5 ? 4 : 3); worker++) {
      rows.push(byAgent(`lane-${lane}-${worker}`, { parent_id: `lane-${lane}`, title: "Metro-inspired UI kit redesign", started_at: at(20 + lane * 3 + worker), ended_at: at(55) }))
    }
  }
  rows.push(byAgent("lane-0-busy", { parent_id: "lane-0", title: "Go personal agent memory routes", started_at: at(3), conversation_state: "working", state: { ...idle, running: true } }))
  return rows
}

describe("buildList", () => {
  it("nests every chat an agent started under the person's chat, at every depth, ended ones included", () => {
    const rows = metro()
    expect(rows.length).toBe(47)
    const list = buildList(rows)
    const family = list.families.get("metro")!
    expect(family.chats).toHaveLength(46)
    // Sort by start time so a change in activity keeps the chat in place.
    expect(family.chats[0]!.session.id).toBe("lane-9-2")
    expect(family.chats.find((entry) => entry.session.id === "lane-0-busy")?.via).toBe("UI kit lane 0 brief")
    const updated = buildList(rows.map((row) => row.id === "lane-0-busy" ? { ...row, conversation_state: "idle" } : row))
    expect(updated.families.get("metro")?.chats.map((entry) => entry.session.id)).toEqual(family.chats.map((entry) => entry.session.id))
    expect(family.chats.find((entry) => entry.session.id === "lane-3")!.via).toBeUndefined()
    expect(list.rootOf.get("lane-4-1")?.id).toBe("metro")
    expect(list.projects.map((project) => [project.label, project.families.map((entry) => entry.root.id)])).toEqual([["agentpack", ["metro"]]])
    expect(list.strays).toEqual([])
  })

  it("lists only the person's chats as roots: projects A–Z, newest start first, whatever the activity", () => {
    const list = buildList([
      chat("old", { started_at: at(1), last_event_at: at(59), conversation_state: "working" }),
      chat("new", { started_at: at(9) }),
      chat("paper", { project_key: "github.com/o/xtrackr", directory: "/w/xtrackr" }),
      chat("loose", { project_key: undefined, directory: "/tmp/Beta/" }),
    ])
    expect(list.projects.map((project) => [project.label, project.families.map((entry) => entry.root.id)])).toEqual([
      ["agentpack", ["new", "old"]], ["Beta", ["loose"]], ["xtrackr", ["paper"]],
    ])
  })

  it("nests a top-level agent start under its origin and keeps legacy ones as strays", () => {
    const list = buildList([
      chat("lead", { title: "Session list jumping" }),
      byAgent("made", { origin_id: "lead", title: "Fix linked build privacy leaks" }),
      byAgent("legacy", { title: "Galley review fixes", started_at: at(5) }),
      byAgent("orphan", { parent_id: "gone", title: "Audit catalog drift", started_at: at(2) }),
      byAgent("orphan-kid", { parent_id: "orphan" }),
    ])
    expect(list.families.get("lead")!.chats.map((entry) => entry.session.id)).toEqual(["made"])
    expect(list.strays.map((family) => [family.root.id, family.chats.length])).toEqual([["legacy", 0], ["orphan", 1]])
  })

  it("lists a top-level start under its own project when its creator is in another one or isn't listed", () => {
    const list = buildList([
      chat("lead", { project_key: "github.com/o/astrosims" }),
      byAgent("vault", { origin_id: "lead" }),
      byAgent("vault-helper", { parent_id: "vault" }),
      byAgent("from-crew", { origin_id: "hidden-crew-chat", started_at: at(1) }),
    ])
    expect(list.projects.map((project) => [project.label, project.families.map((family) => family.root.id)])).toEqual([
      ["agentpack", ["from-crew", "vault"]], ["astrosims", ["lead"]],
    ])
    expect(list.families.get("vault")!.chats.map((entry) => entry.session.id)).toEqual(["vault-helper"])
    expect(list.strays).toEqual([])
  })

  it("lends a family member's needs-you to its root, and survives a creator loop", () => {
    const list = buildList([chat("root"), byAgent("ask", { parent_id: "root", conversation_state: "needs_you" }), byAgent("a", { parent_id: "b" }), byAgent("b", { parent_id: "a" })])
    expect(list.families.get("root")!.needsYou).toBe(true)
    expect(list.strays.flatMap((family) => [family.root.id, ...family.chats.map((entry) => entry.session.id)]).sort()).toEqual(["a", "b"])
  })

  it("tells exact sibling repeats apart by start time, and by order when they started together", () => {
    const repeats = buildList(metro()).families.get("metro")!.chats.filter((entry) => entry.session.id.startsWith("lane-1-"))
    expect(repeats.map((entry) => entry.title)).toEqual(Array(4).fill("Metro-inspired UI kit redesign"))
    expect(new Set(repeats.map((entry) => entry.started)).size).toBe(4)
    expect(buildList(metro()).families.get("metro")!.chats.find((entry) => entry.session.id === "lane-1")!.started).toBeUndefined()
    const twins = buildList([chat("p"), byAgent("a", { parent_id: "p", title: "Same", started_at: "2026-12-08T06:00:01Z" }), byAgent("b", { parent_id: "p", title: "Same", started_at: "2026-12-08T06:00:01Z" })])
    expect(twins.families.get("p")!.chats.map((entry) => entry.started?.replace(/^.* /, "")).sort()).toEqual(["#1", "#2"])
  })
})

describe("shortTitle", () => {
  const root = chat("root", { title: "Grokbot macOS desktop prototype" })
  it.each([
    ["VISUAL DESIGN critic (art-director level): hierarchy, typography, spacing rhyth…", "Visual design critic"],
    ["ACCESSIBILITY + PERFORMANCE + AGENT-OPS critic: contrast of every text token vs…", "Accessibility + performance + agent-ops critic"],
    ["UX / usability critic: cognitive walkthroughs as a first-time user", "UX / usability critic"],
    ["Grokbot desktop visual design review", "Visual design review"],
    ["Grokbot Computer DATUM UX review", "Computer DATUM UX review"],
    ["Grokbot prototype", "Grokbot prototype"],
    ["JIOS FPTA related work section", "JIOS FPTA related work section"],
  ])("%s → %s", (title, short) => {
    expect(shortTitle(chat("x", { title }), root)).toBe(short)
  })
  it("keeps a name verbatim", () => {
    expect(shortTitle(chat("x", { name: "VISUAL: mine", title: "Other" }), root)).toBe("VISUAL: mine")
  })
})

describe("sessionLabel", () => {
  it("prefers name, then title, then the harness", () => {
    const base = chat("a", { transport: undefined })
    expect(sessionLabel({ ...base, name: "Mine", title: "Fix it" })).toBe("Mine")
    expect(sessionLabel({ ...base, title: "Fix it" })).toBe("Fix it")
    expect(sessionLabel({ ...base, transport: "acp" })).toBe("Claude")
    expect(sessionLabel(base)).toBe("Terminal · Claude")
  })
})

describe("sessionSubtitle", () => {
  it("names the machine only when it is not this gateway", () => {
    expect(sessionSubtitle(chat("a", { machine: "local" }))).toBe("agentpack")
    expect(sessionSubtitle(chat("a", { machine: "peer", machineName: "vm" }))).toBe("agentpack · vm")
  })
})
