import { Crew, type CrewState } from "@/features/crew/crew"
import type { CrewAgent } from "@/features/crew/queries"

export const Face = ({ agent, size = 24, state }: { agent: CrewAgent; size?: number; state?: CrewState }) =>
  <Crew seed={agent.seed} traits={agent.traits} size={size} state={state} label={agent.name} />

/** Participants, side by side. In a list: one 32px slot so titles align; two faces share it diagonally. */
export function Faces({ agents, size = 32, asks }: { agents: CrewAgent[]; size?: number; asks?: string }) {
  const list = size === 32
  const shown = agents.slice(0, list ? 2 : 3)
  const face = list && shown.length > 1 ? 22 : size
  return (
    <span className={list ? "flex size-8 shrink-0 items-start *:not-first:-ms-3 *:not-first:mt-2.5" : "flex shrink-0"}>
      {shown.map((agent) => <Face key={agent.id} agent={agent} size={face} state={agent.id === asks ? "needs" : undefined} />)}
    </span>
  )
}
