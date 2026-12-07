// Personal agents, kept in memory: the prototype's stand-in for a replicated table. demo.ts seeds it.
import { useSyncExternalStore } from "react"
import type { Traits } from "./generator"

export type CrewAgent = {
  id: string
  name: string
  seed: number
  traits: Traits
  harness: string
  model: string
  instructions: string
  project: string
}

let state: { agents: CrewAgent[]; chats: Record<string, string> } = { agents: [], chats: {} }
const listeners = new Set<() => void>()
const set = (next: typeof state) => {
  state = next
  for (const listener of listeners) listener()
}
const subscribe = (listener: () => void) => {
  listeners.add(listener)
  return () => void listeners.delete(listener)
}

export const useCrew = () => useSyncExternalStore(subscribe, () => state)
export const seedCrew = (agents: CrewAgent[], chats: Record<string, string>) => set({ agents, chats })
export const saveAgent = (agent: CrewAgent) =>
  set({ ...state, agents: state.agents.some((a) => a.id === agent.id) ? state.agents.map((a) => (a.id === agent.id ? agent : a)) : [...state.agents, agent] })
export const removeAgent = (id: string) => set({ ...state, agents: state.agents.filter((a) => a.id !== id) })
export const assignChat = (sessionId: string, agentId: string) => set({ ...state, chats: { ...state.chats, [sessionId]: agentId } })

// Each built-in harness has a fixed mascot in its identity colour.
export const MASCOTS: Record<string, { seed: number; traits: Traits }> = {
  claude: { seed: 12, traits: { color: "tangerine", body: "puff", eyes: "big", mouth: "smile", motion: "stable" } },
  codex: { seed: 33, traits: { color: "cobalt", body: "drop", eyes: "wide", mouth: "smirk", motion: "stable" } },
  cursor: { seed: 21, traits: { color: "violet", body: "sprite", eyes: "big", mouth: "wavy", motion: "floaty" } },
  grok: { seed: 5, traits: { color: "sun", body: "round", eyes: "small", mouth: "o", motion: "jittery" } },
  opencode: { seed: 56, traits: { color: "aqua", body: "waddle", eyes: "wide", mouth: "o", motion: "stable" } },
  omp: { seed: 42, traits: { color: "pink", body: "bear", eyes: "big", mouth: "blep", motion: "stable" } },
  agy: { seed: 64, traits: { color: "tomato", body: "orbit", eyes: "sleepy", mouth: "smile", motion: "floaty" } },
}
