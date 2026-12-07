import { Crew, type CrewState } from "@/features/crew/crew"
import type { CrewAgent } from "@/features/crew/store"

export const Face = ({ agent, size = 24, state }: { agent: CrewAgent; size?: number; state?: CrewState }) =>
  <Crew seed={agent.seed} traits={agent.traits} harness={agent.harness} size={size} state={state} label={agent.name} />

/** Up to three participants, overlapped. */
export function Faces({ agents, size = 24, asks }: { agents: CrewAgent[]; size?: number; asks?: string }) {
  return (
    <span className="flex shrink-0 [&>*+*]:-ms-2">
      {agents.slice(0, 3).map((agent) => <Face key={agent.id} agent={agent} size={size} state={agent.id === asks ? "needs" : undefined} />)}
    </span>
  )
}
