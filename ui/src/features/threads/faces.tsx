import { Crew, type CrewState } from "@/features/crew/crew"
import type { CrewAgent } from "@/features/crew/queries"

export const Face = ({ agent, size = 24, state }: { agent: CrewAgent; size?: number; state?: CrewState }) =>
  <Crew seed={agent.seed} traits={agent.traits} harness={agent.harness} size={size} state={state} label={agent.name} />

/** Participants, side by side. In a list: 32px, two at most, in a fixed slot so titles align. */
export function Faces({ agents, size = 32, asks }: { agents: CrewAgent[]; size?: number; asks?: string }) {
  return (
    <span className={size === 32 ? "flex w-16 shrink-0" : "flex shrink-0"}>
      {agents.slice(0, size === 32 ? 2 : 3).map((agent) => <Face key={agent.id} agent={agent} size={size} state={agent.id === asks ? "needs" : undefined} />)}
    </span>
  )
}
