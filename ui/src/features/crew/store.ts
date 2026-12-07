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

// Built-in harness mascots: lab characters and seeds in the identity colours.
const lab = (index: number, color: Traits["color"]) => ({ seed: CREW[index]!.seed, traits: { ...CREW[index]!, color } })
export const MASCOTS: Record<string, { seed: number; traits: Traits }> = {
  claude: { seed: 4, traits: { color: "tangerine" } },
  codex: lab(3, "cobalt"),
  cursor: lab(2, "violet"),
  grok: lab(4, "sun"),
  opencode: lab(5, "aqua"),
  omp: { seed: 18, traits: { color: "pink" } },
  agy: { seed: 27, traits: { color: "tomato" } },
}
