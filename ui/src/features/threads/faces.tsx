import { Crew, type CrewState } from "@/features/crew/crew"
import type { CrewAgent } from "@/features/crew/store"

export const Face = ({ agent, size = 24, state }: { agent: CrewAgent; size?: number; state?: CrewState }) =>
  <Crew seed={agent.seed} traits={agent.traits} harness={agent.harness} size={size} state={state} label={agent.name} />

/** Participants. In a list: two at most, overlapped, in a fixed 40px slot. */
export function Faces({ agents, size = 28, asks }: { agents: CrewAgent[]; size?: number; asks?: string }) {
  return (
    <span className={size === 28 ? "flex w-10 shrink-0 [&>*+*]:-ms-4" : "flex shrink-0 [&>*+*]:-ms-2"}>
      {agents.slice(0, size === 28 ? 2 : 3).map((agent) => <Face key={agent.id} agent={agent} size={size} state={agent.id === asks ? "needs" : undefined} />)}
    </span>
  )
}
