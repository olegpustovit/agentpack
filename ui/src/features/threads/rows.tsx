// The typed one-line rows of a thread: handoff, wake, memory receipts, saves and proposals.
import { useState } from "react"
import { cn } from "@/lib/utils"
import { forget } from "./context"
import { act, Fact } from "./memory"
import { updateThread, type Thread } from "./store"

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

export function UsedRow({ thread, ids }: { thread: Thread; ids: string[] }) {
  const [open, setOpen] = useState(false)
  const used = (thread.memories ?? []).filter((memory) => ids.includes(memory.id))
  if (!used.length) return null
  return (
    <div>
      <button type="button" aria-expanded={open} className={cn(line, toggle, "text-(--text2)")} onClick={() => setOpen(!open)}>
        Used {used.length} {used.length === 1 ? "memory" : "memories"}
      </button>
      {open && <ul className="border-l border-(--text2) ps-(--s5)">{used.map((memory) => <Fact key={memory.id} threadId={thread.id} memory={memory} />)}</ul>}
    </div>
  )
}

export function SaveRow({ thread, id, who }: { thread: Thread; id: string; who: string }) {
  const memory = thread.memories?.find((row) => row.id === id)
  if (!memory) return null
  const drop = () => updateThread(thread.id, (row) => forget(row, id))
  const approve = () => updateThread(thread.id, (row) => ({ ...row, memories: row.memories?.map((m) => (m.id === id ? { ...m, proposed: false } : m)) }))
  return (
    <p className={cn(line, memory.proposed && "border-l-6 border-(--signal) ps-(--s5)")}>
      <span className={cn("min-w-0", !memory.proposed && "text-(--text2)")}>{who} {memory.proposed ? "wants to" : "will"} remember: {memory.text}</span>
      {memory.proposed ? <><button type="button" className={act} onClick={approve}>Approve</button><button type="button" className={act} onClick={drop}>Dismiss</button></>
        : <button type="button" className={act} onClick={drop}>Undo</button>}
    </p>
  )
}
