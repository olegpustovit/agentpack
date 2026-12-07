import { useState } from "react"
import { projectLabel, useCrewAgents, useCrewMemories, useMemoryAction, type CrewAgent, type CrewMemory } from "@/features/crew/queries"
import { meta, quiet } from "@/features/sessions/galley"
import { shortAge } from "@/lib/format"
import { useNow } from "@/lib/use-now"
import { cn } from "@/lib/utils"
import { useCrewThreads, type CrewThreadSummary } from "./queries"

export const act = cn(quiet, "shrink-0 self-baseline")

export type ThreadMemoryView = {
  id: string
  live: string
  text: string
  scope: string
  source: string
  proposed: boolean
}

export function source(memory: CrewMemory, now: number): string {
  const origin = memory.stated ? "you said" : "guessed"
  const ms = Date.parse(memory.recorded_at)
  return Number.isNaN(ms) ? origin : `${origin} · ${shortAge(new Date(ms), now)}`
}

export function scopeName(memory: CrewMemory, agents: CrewAgent[], threads: CrewThreadSummary[]): string {
  if (memory.scope === "owner") return "You"
  if (memory.scope === "agent") return agents.find((a) => a.id === memory.scope_id)?.name ?? memory.scope_id
  if (memory.scope === "thread") return threads.find((t) => t.id === memory.scope_id)?.title ?? "a deleted thread"
  return projectLabel(memory.scope_id)
}

// A fact's id and the ids of everything it replaced.
function lineage(memory: CrewMemory, all: CrewMemory[], seen = new Set<string>()): string[] {
  if (seen.has(memory.id)) return []
  seen.add(memory.id)
  const older = memory.supersedes ? all.find((row) => row.id === memory.supersedes) : undefined
  return [memory.id, ...(older ? lineage(older, all, seen) : [])]
}

/** The live facts from the crew memory query, indexed under every id a thread item may reference. */
export function useThreadMemories(): ThreadMemoryView[] {
  const { allAgents } = useCrewAgents()
  const { memories } = useCrewMemories()
  const { threads } = useCrewThreads()
  const now = useNow(true, 60_000)
  return memories
    .filter((m) => m.status === "active" || m.status === "proposed" || m.status === "unsure")
    .flatMap((m) =>
      lineage(m, memories).map((id) => ({
        id,
        live: m.id,
        text: m.text,
        scope: scopeName(m, allAgents, threads),
        source: source(m, now),
        proposed: m.status === "proposed" || m.status === "unsure",
      })),
    )
}

/** One remembered fact with where it came from and what you can do to it. */
export function Fact({ memory }: { memory: Pick<ThreadMemoryView, "id" | "text" | "scope" | "source"> & { live?: string } }) {
  const [draft, setDraft] = useState<string | null>(null)
  const memoryAction = useMemoryAction()
  const live = memory.live ?? memory.id
  const save = () => {
    const text = draft?.trim()
    if (text && text !== memory.text) memoryAction.mutate({ id: live, op: "edit", text })
    setDraft(null)
  }
  return (
    <li className="py-(--s2) text-(length:--t-small) leading-5">
      {draft === null ? <p>{memory.text}</p> : (
        <input autoFocus aria-label="Memory" value={draft} maxLength={500} onChange={(event) => setDraft(event.currentTarget.value)}
          onKeyDown={(event) => { if (event.key === "Enter") save(); if (event.key === "Escape") setDraft(null) }} onBlur={save}
          className="w-full border-0 border-b-2 border-(--edge) bg-transparent outline-none" />
      )}
      <p className="flex flex-wrap items-baseline gap-x-(--s5)">
        <span className={cn(meta, "me-auto min-w-0")}>{memory.scope} · {memory.source}</span>
        <button type="button" className={act} onClick={() => setDraft(memory.text)}>Edit</button>
        <button type="button" className={act} onClick={() => memoryAction.mutate({ id: live, op: "forget" })}>Forget</button>
      </p>
    </li>
  )
}
