import { useEffect, useState } from "react"
import { Crew, type CrewState } from "@/features/crew/crew"
import type { CrewAgent } from "@/features/crew/queries"
import { cn } from "@/lib/utils"

/** What an agent is doing, as its face acts it out (crew.css). */
export type Mood = "idle" | "thinking" | "searching" | "found" | "needs" | "failed" | "stopped"
const moods: Record<Mood, [CrewState, string?]> = {
  idle: ["idle"], thinking: ["working"], searching: ["working", "scan"], found: ["done", "poke"],
  needs: ["needs"], failed: ["asleep", "down fail"], stopped: ["asleep", "down"],
}

/** A progress step's mood: a result pops, thinking and writing knead, any tool step looks around. */
export const stepMood = (step?: string | null): Mood =>
  !step || /^(think|writ|draft|plan)/i.test(step) ? "thinking" : /^(found|got|done|finished)\b/i.test(step) ? "found" : "searching"

/** The mood, with a turn that just ended well shown as found for `hold` ms. */
export function useLanding(mood: Mood, hold: number): Mood {
  const [was, setWas] = useState(mood)
  const [landed, setLanded] = useState(false)
  if (mood !== was) {
    setWas(mood)
    setLanded(mood === "idle" && (was === "thinking" || was === "searching" || was === "found"))
  }
  useEffect(() => {
    if (!landed) return
    const timer = setTimeout(() => setLanded(false), hold)
    return () => clearTimeout(timer)
  }, [landed, hold])
  return landed ? "found" : mood
}

export function Face({ agent, size = 24, state, mood, className }: { agent: CrewAgent; size?: number; state?: CrewState; mood?: Mood; className?: string }) {
  const [shown, motion] = mood ? moods[mood] : [state]
  return <Crew seed={agent.seed} traits={agent.traits} size={size} state={shown} label={agent.name} className={cn(motion, className)} />
}

/** Participants, side by side (header), or a sidebar row's slot: 44px, 52px on a phone; two share it diagonally at 70%, the active one in front. */
export function Faces({ agents, size, mood = "idle", active }: { agents: CrewAgent[]; size?: number; mood?: Mood; active?: string }) {
  if (size) return <span className="flex shrink-0">{agents.slice(0, 3).map((agent) => <Face key={agent.id} agent={agent} size={size} />)}</span>
  const lead = agents.find((agent) => agent.id === active) ?? agents[0]
  const other = agents.find((agent) => agent !== lead)
  return (
    <span className="relative size-11 shrink-0 max-[760px]:size-13">
      {other && <Face agent={other} size={31} className="absolute right-0 bottom-0 max-[760px]:size-9!" />}
      {lead && <Face agent={lead} size={other ? 31 : 44} mood={mood} className={cn("absolute top-0 left-0", other ? "max-[760px]:size-9!" : "max-[760px]:size-13!")} />}
    </span>
  )
}
