import { useState } from "react"
import { forgetMemory, reviseMemory, useCrew, type CrewAgent, type Memory as Stored } from "@/features/crew/store"
import { meta, quiet } from "@/features/sessions/galley"
import { cn } from "@/lib/utils"
import { useThreads, type Memory, type Thread } from "./store"

export const act = cn(quiet, "shrink-0 self-baseline")

export const source = (memory: Stored) => `${memory.stated ? "you said" : "guessed"} · ${memory.age}`

export const scopeName = (memory: Stored, agents: CrewAgent[], threads: Thread[]) =>
  memory.scope === "owner" ? "You"
    : memory.scope === "agent" ? agents.find((a) => a.id === memory.of)?.name ?? memory.of
    : memory.scope === "thread" ? threads.find((t) => t.id === memory.of)?.title ?? "a deleted thread"
    : memory.of

// A fact's id and the ids of everything it replaced.
function lineage(memory: Stored, all: Stored[]): string[] {
  const older = all.find((row) => row.id === memory.replaces)
  return [memory.id, ...(older ? lineage(older, all) : [])]
}

/** The live facts of the one store, under every id a thread may still name them by. */
export function useThreadMemories(): (Memory & { live: string })[] {
  const { agents, memories } = useCrew()
  const threads = useThreads()
  return memories.filter((m) => m.status === "active" || m.status === "proposed").flatMap((m) =>
    lineage(m, memories).map((id) => ({ id, live: m.id, text: m.text, scope: scopeName(m, agents, threads), source: source(m), proposed: m.status === "proposed" })))
}

/** One remembered fact with where it came from and what you can do to it. */
export function Fact({ memory, onRemove, removed }: { memory: Memory & { live?: string }; onRemove?: () => void; removed?: boolean }) {
  const [draft, setDraft] = useState<string | null>(null)
  const live = memory.live ?? memory.id
  const save = () => {
    const text = draft?.trim()
    if (text && text !== memory.text) reviseMemory(live, text)
    setDraft(null)
  }
  return (
    <li className="py-(--s2) text-(length:--t-small) leading-5">
      {draft === null ? <p className={cn(removed && "text-(--text2) line-through")}>{memory.text}</p> : (
        <input autoFocus aria-label="Memory" value={draft} maxLength={500} onChange={(event) => setDraft(event.currentTarget.value)}
          onKeyDown={(event) => { if (event.key === "Enter") save(); if (event.key === "Escape") setDraft(null) }} onBlur={save}
          className="w-full border-0 border-b-2 border-(--edge) bg-transparent outline-none" />
      )}
      <p className="flex flex-wrap items-baseline gap-x-(--s5)">
        <span className={cn(meta, "me-auto min-w-0", onRemove && "basis-full")}>{memory.scope} · {memory.source}{removed && " · dropped from this thread"}</span>
        {onRemove ? !removed && <button type="button" className={act} onClick={onRemove}>Drop from this thread</button>
          : <button type="button" className={act} onClick={() => setDraft(memory.text)}>Edit</button>}
        <button type="button" className={act} onClick={() => forgetMemory(live)}>Forget</button>
      </p>
    </li>
  )
}
