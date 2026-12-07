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

export const hasCrew = () => state.agents.length > 0
export const useCrew = () => useSyncExternalStore(subscribe, () => state)
export const useOwner = (sessionId: string) => {
  const { agents, chats } = useCrew()
  return agents.find((agent) => agent.id === chats[sessionId])
}
export const seedCrew = (agents: CrewAgent[], chats: Record<string, string>) => set({ agents, chats })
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
