// Personal agents, kept in memory: the prototype's stand-in for a replicated table. demo.ts seeds it.
import { useSyncExternalStore } from "react"
import type { Traits } from "./generator"
import { CREW } from "./squish"

export type CrewAgent = {
  id: string
  name: string
  seed: number
  traits: Traits
  harness: string
  model: string
  instructions: string
  // The charter.
  job: string
  brings: string[]
  passes: string
  done: string
  projects: { name: string; machines: string[] }[]
  builds: "never" | "ask" | "auto"
  max: number // builds at once
  connectors: string[] // MCP connections from the Vault, by name
  budget: number // turns a day
  used: number // today
}

// shortcut: fixed names; the product lists the Vault's MCP connections.
export const CONNECTORS = ["GitHub", "Linear", "Notion"]

export type Memory = {
  id: string
  scope: "owner" | "agent" | "project" | "thread"
  of: string // agent id, project name or thread id; "" for the owner
  text: string
  stated: boolean
  from: string // thread id
  age: string
  used: number
  status: "active" | "proposed" | "superseded"
  pinned?: boolean
  replaces?: string
}

export type Wake = {
  id: string
  agent: string
  kind: "once" | "schedule" | "build finished" | "needs you" | "CI"
  when: string
  thread: string
  next: string
  last: string
  on: boolean
  failures?: number
}

// shortcut: the real cap is 2,000 tokens; the prototype counts pinned facts.
export const PINNED_MAX = 3

const stop = new Set(["about", "and", "the", "for", "with", "that", "this", "from", "into", "only", "your", "their"])
const keywords = (line: string) => new Set(line.toLowerCase().split(/[^a-z0-9]+/).filter((w) => w.length > 2 && !stop.has(w)).map((w) => w.replace(/s$/, "")))

/** The first other agent whose "brings me" shares two words with this job or one of its lines. */
export function overlap(draft: Pick<CrewAgent, "id" | "job" | "brings">, agents: CrewAgent[]) {
  const mine = [draft.job, ...draft.brings].map(keywords)
  for (const agent of agents) {
    if (agent.id === draft.id) continue
    const line = agent.brings.find((theirs) => {
      const words = [...keywords(theirs)]
      return mine.some((set) => words.filter((w) => set.has(w)).length >= 2)
    })
    if (line) return { name: agent.name, line }
  }
}

let state: { agents: CrewAgent[]; chats: Record<string, string>; memories: Memory[]; wakes: Wake[] } = { agents: [], chats: {}, memories: [], wakes: [] }
const listeners = new Set<() => void>()
const set = (next: typeof state) => {
  state = next
  for (const listener of listeners) listener()
}
const subscribe = (listener: () => void) => {
  listeners.add(listener)
  return () => void listeners.delete(listener)
}

export const getCrew = () => state
export const hasCrew = () => state.agents.length > 0
export const useCrew = () => useSyncExternalStore(subscribe, () => state)
export const useOwner = (sessionId: string) => {
  const { agents, chats } = useCrew()
  return agents.find((agent) => agent.id === chats[sessionId])
}
export const seedCrew = (agents: CrewAgent[], chats: Record<string, string>) => set({ ...state, agents, chats })
export const seedMemory = (memories: Memory[], wakes: Wake[]) => set({ ...state, memories, wakes })

const patchMemory = (id: string, patch: Partial<Memory>) => state.memories.map((m) => (m.id === id ? { ...m, ...patch } : m))
export const updateMemory = (id: string, patch: Partial<Memory>) => set({ ...state, memories: patchMemory(id, patch) })
export const forgetMemory = (id: string) => {
  // Forget takes the fact's predecessors with it.
  const gone = new Set<string>()
  for (let next: string | undefined = id; next && !gone.has(next); next = state.memories.find((m) => m.id === next)?.replaces) gone.add(next)
  set({ ...state, memories: state.memories.filter((m) => !gone.has(m.id)) })
}
// Text is never edited in place: the old fact moves to History.
export const reviseMemory = (id: string, text: string) => {
  const old = state.memories.find((m) => m.id === id)!
  set({ ...state, memories: [...patchMemory(id, { status: "superseded", pinned: false }), { ...old, id: `${id}+`, text, stated: true, age: "now", used: 0, replaces: id }] })
}
export const restoreMemory = (id: string) => {
  // Whichever side of the replacement is live steps down.
  const older = state.memories.find((m) => m.id === id)?.replaces
  set({ ...state, memories: state.memories.map((m) => (m.id === id ? { ...m, status: "active" as const } : (m.replaces === id || m.id === older) && m.status === "active" ? { ...m, status: "superseded" as const } : m)) })
}
export const updateWake = (id: string, patch: Partial<Wake>) => set({ ...state, wakes: state.wakes.map((w) => (w.id === id ? { ...w, ...patch } : w)) })
export const saveAgent = (agent: CrewAgent) =>
  set({ ...state, agents: state.agents.some((a) => a.id === agent.id) ? state.agents.map((a) => (a.id === agent.id ? agent : a)) : [...state.agents, agent] })
export const removeAgent = (id: string) => set({ ...state, agents: state.agents.filter((a) => a.id !== id) })
export const assignChat = (sessionId: string, agentId: string) => set({ ...state, chats: { ...state.chats, [sessionId]: agentId } })

// Built-in harness mascots: lab characters and seeds. The colour always comes from the base agent.
const lab = (index: number) => ({ seed: CREW[index]!.seed, traits: CREW[index]! })
export const MASCOTS: Record<string, { seed: number; traits?: Traits }> = {
  claude: { seed: 4 },
  codex: lab(3),
  cursor: lab(2),
  grok: lab(4),
  opencode: lab(5),
  omp: { seed: 18 },
  agy: { seed: 27 },
}
