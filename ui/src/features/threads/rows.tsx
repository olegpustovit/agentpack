// The typed one-line rows of a thread: handoff, wake, memory receipts, saves and proposals.
import { useState } from "react"
import { cn } from "@/lib/utils"
import { forgetMemory, updateMemory } from "@/features/crew/store"
import { act, Fact, useThreadMemories } from "./memory"

const line = "flex min-h-(--ctl) min-w-0 flex-wrap items-baseline content-center gap-x-(--s4) text-(length:--t-small)"
const toggle = "cursor-pointer text-left hover:bg-(--press) max-[760px]:min-h-(--ctl)"

export type Handoff = { from: string; to: string; objective: string; state: string; messages: { by: string; text: string }[] }

export function HandoffRow({ handoff, name }: { handoff: Handoff; name: (id: string) => string }) {
  const [open, setOpen] = useState(false)
  return (
    <div>
      <button type="button" aria-expanded={open} className={cn(line, toggle, "w-full")} onClick={() => setOpen(!open)}>
        <span>{name(handoff.from)} → <b className="font-[650]">{name(handoff.to)}</b></span>
        <span className="min-w-0 truncate">{handoff.objective}</span>
        <span className="text-(--text2)">{handoff.state}</span>
      </button>
      {open && handoff.messages.map((message, index) => (
        <p key={index} className="ps-(--s6) text-(length:--t-small) text-(--text2)">{name(message.by)}: {message.text}</p>
      ))}
    </div>
  )
}

export const WakeRow = ({ trigger }: { trigger: string }) => <p className={cn(line, "text-(--text2)")}>Woke · {trigger}</p>

export function UsedRow({ ids }: { ids: string[] }) {
  const [open, setOpen] = useState(false)
  const used = useThreadMemories().filter((memory) => ids.includes(memory.id))
  if (!used.length) return null
  return (
    <div>
      <button type="button" aria-expanded={open} className={cn(line, toggle, "text-(--text2)")} onClick={() => setOpen(!open)}>
        Used {used.length} {used.length === 1 ? "memory" : "memories"}
      </button>
      {open && <ul className="border-l border-(--text2) ps-(--s5)">{used.map((memory) => <Fact key={memory.id} memory={memory} />)}</ul>}
    </div>
  )
}

export function SaveRow({ id, who }: { id: string; who: string }) {
  const memory = useThreadMemories().find((row) => row.id === id)
  if (!memory) return null
  const drop = () => forgetMemory(memory.live)
  const approve = () => updateMemory(memory.live, { status: "active" })
  return (
    <p className={cn(line, memory.proposed && "border-l-6 border-(--signal) ps-(--s5)")}>
      <span className={cn("min-w-0", !memory.proposed && "text-(--text2)")}>{who} {memory.proposed ? "wants to" : "will"} remember: {memory.text}</span>
      {/* A proposal waits on you, so lime, as on the agent page. */}
      {memory.proposed ? <><button type="button" className={cn(act, "font-bold text-(--text)")} onClick={approve}>Approve</button><button type="button" className={act} onClick={drop}>Dismiss</button></>
        : <button type="button" className={act} onClick={drop}>Undo</button>}
    </p>
  )
}
