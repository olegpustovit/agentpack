// @vitest-environment node

import { describe, expect, test } from "vitest"
import {
  applyMemoryOp,
  projectLabel,
  readAgent,
  readAgents,
  readMemories,
  readMemory,
  readWake,
  readWakes,
  wakeWhen,
  type CrewMemory,
  charterUndo,
} from "./queries"

describe("crew readers", () => {
  test("reads valid agents with defaults and rejects invalid fields", () => {
    const agents = readAgents({
      agents: [
        {
          id: "pip",
          name: "Pip",
          seed: 7,
          traits: { lobes: 6 },
          harness: "claude",
          model: "Opus 5.5",
          instructions: "Keep diffs small.",
          job: "Ships releases",
          handles: ["Cutting a version"],
          hands_off: "Release notes to Honey",
          done_when: "Every machine shows Synced",
          builds: "ask",
          builds_max: 2,
          projects: [{ project_key: "github.com/acme/agentpack", machines: ["gateway"] }],
          exclude_projects: ["github.com/acme/site"],
          exclude_machines: ["node-b"],
          connectors: [],
          rev: 3,
          retired_at: null,
        },
        { id: "minimal", name: "Min", harness: "claude" },
      ],
    })
    expect(agents).toHaveLength(2)
    expect(agents[0]).toMatchObject({
      id: "pip",
      builds: "ask",
      builds_max: 2,
      rev: 3,
      retired_at: undefined,
      projects: [{ project_key: "github.com/acme/agentpack", machines: ["gateway"] }],
      exclude_projects: ["github.com/acme/site"],
      exclude_machines: ["node-b"],
    })
    expect(agents[1]).toMatchObject({
      id: "minimal",
      builds: "ask",
      builds_max: 1,
      handles: [],
      projects: [],
      exclude_projects: [],
      exclude_machines: [],
      connectors: [],
      rev: 0,
    })

    expect(() => readAgent({ id: 1, name: "Bad", harness: "claude" })).toThrow("unexpected agent.id")
    expect(() => readAgent({ id: "a", name: "Bad", harness: "claude", builds: "yolo" })).toThrow("unexpected agent.builds")
    expect(() => readAgent({ id: "a", name: "Bad", harness: "claude", projects: [{ project_key: 9 }] })).toThrow("unexpected agent.projects[0].project_key")
    expect(() => readAgent({ id: "a", name: "Bad", exclude_machines: [1] })).toThrow("unexpected agent.exclude_machines")
    expect(() => readAgents({ agents: "nope" })).toThrow("unexpected crew.agents.agents")
  })

  test("reads valid memories and rejects invalid enums or types", () => {
    const memories = readMemories({
      memories: [
        {
          id: "m1",
          scope: "project",
          scope_id: "github.com/acme/agentpack",
          kind: "decision",
          text: "CSS stays under 30 KB.",
          stated: true,
          status: "active",
          pinned: true,
          author: "owner",
          source_thread: "t1",
          source_seq: 4,
          source_quote: "CSS stays under 30 KB",
          recorded_at: "2026-12-07T10:00:00Z",
        },
        {
          id: "m2",
          scope: "owner",
          scope_id: "",
          text: "Prefer short summaries.",
          status: "proposed",
          author: "pip",
        },
      ],
    })
    expect(memories[0]).toMatchObject({ id: "m1", kind: "decision", pinned: true, source_seq: 4 })
    expect(memories[1]).toMatchObject({ id: "m2", kind: "fact", stated: false, pinned: false })

    expect(() => readMemory({ id: "m", scope: "world", text: "x", status: "active" })).toThrow("unexpected memory.scope")
    expect(() => readMemory({ id: "m", scope: "owner", text: "x", status: "deleted" })).toThrow("unexpected memory.status")
    expect(() => readMemory({ id: "m", scope: "owner", text: 123, status: "active" })).toThrow("unexpected memory.text")
  })

  test("reads valid wakes, formats wakeWhen, and rejects bad kinds", () => {
    const wakes = readWakes({
      wakes: [
        {
          id: "w1",
          agent_id: "pip",
          thread_id: "t1",
          name: "Build follow-up",
          kind: "build_finished",
          spec: { project_key: "github.com/acme/agentpack" },
          enabled: true,
          failures: 0,
          rev: 1,
        },
        {
          id: "w2",
          agent_id: "orbie",
          thread_id: "t2",
          name: "Morning report",
          kind: "daily",
          spec: { time: "07:00", tz: "Europe/Kyiv" },
          enabled: false,
          failures: 3,
          rev: 2,
        },
        {
          id: "w3",
          agent_id: "orbie",
          thread_id: "t2",
          name: "Red CI",
          kind: "ci",
          spec: { repo: "acme/agentpack", branch: "main" },
          enabled: true,
          rev: 1,
        },
      ],
    })
    expect(wakeWhen(wakes[0]!)).toBe("when an agentpack build ends")
    expect(wakeWhen(wakes[1]!)).toBe("daily 07:00 Europe/Kyiv")
    expect(wakeWhen(wakes[2]!)).toBe("when acme/agentpack main turns red")
    expect(projectLabel("folder:agentpack")).toBe("agentpack")
    expect(projectLabel("github.com/acme/agentpack")).toBe("agentpack")

    expect(() => readWake({ id: "w", agent_id: "pip", name: "x", kind: "hourly" })).toThrow("unexpected wake.kind")
    expect(() => readWake({ id: "w", name: "x", kind: "daily" })).toThrow("unexpected wake.agent_id")
  })

  test("applyMemoryOp handles approve, dismiss, pin, unpin and edit", () => {
    const base: CrewMemory[] = [
      { id: "m1", scope: "owner", scope_id: "", kind: "fact", text: "One", stated: false, status: "proposed", pinned: false, author: "pip", recorded_at: "2026-12-07T00:00:00Z" },
    ]
    const approved = applyMemoryOp(base, "m1", "approve")
    expect(approved[0]!.status).toBe("active")
    const pinned = applyMemoryOp(approved, "m1", "pin")
    expect(pinned[0]!.pinned).toBe(true)
    const unpinned = applyMemoryOp(pinned, "m1", "unpin")
    expect(unpinned[0]!.pinned).toBe(false)
    const edited = applyMemoryOp(unpinned, "m1", "edit", "Two")
    expect(edited).toHaveLength(2)
    expect(edited[0]!.status).toBe("superseded")
    expect(edited[1]).toMatchObject({ text: "Two", status: "active", supersedes: "m1", stated: true })
    expect(applyMemoryOp(base, "m1", "dismiss")).toEqual([])
  })
})

describe("charterUndo", () => {
  const agent = readAgent({ id: "moss", name: "Moss", job: "new job", rev: 3 })
  const item = { author_id: "moss", body: { previous: { job: "old job", name: "Moss", harness: "x" } } }
  test("restores only changed charter fields at the current rev", () => {
    expect(charterUndo(item, [agent])).toEqual({ id: "moss", patch: { job: "old job", rev: 3 } })
    expect(charterUndo(item, [{ ...agent, job: "old job" }])).toBeUndefined()
  })
})
