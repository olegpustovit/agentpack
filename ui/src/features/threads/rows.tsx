import { Pending } from "@/components/kit/feedback"
// The typed one-line rows of a thread: handoff, wake, memory receipts, saves, proposals and notices.
import { useState } from "react"
import { useMemoryAction } from "@/features/crew/queries"
import { cn } from "@/lib/utils"
import { act, Fact, useThreadMemories } from "./memory"

const line = "flex min-h-(--ctl) min-w-0 flex-wrap items-baseline content-center gap-x-(--s4) text-(length:--t-small)"
const toggle = "cursor-pointer text-left hover:bg-(--press) max-[760px]:min-h-(--ctl)"

export type Handoff = {
  from: string
  to: string
  objective: string
  done_when?: string
  state?: string
  messages?: { by: string; text: string }[]
}

export function HandoffRow({ handoff, name }: { handoff: Handoff; name: (id: string) => string }) {
  const [open, setOpen] = useState(false)
  const messages = handoff.messages ?? []
  const content = (
    <>
      <span>{name(handoff.from)} → <b className="font-[650]">{name(handoff.to)}</b></span>
      <span className="min-w-0 truncate">{handoff.objective}</span>
      {handoff.state && <span className="text-(--text2)">{handoff.state}</span>}
    </>
  )
  if (!messages.length) return <p className={line}>{content}</p>
  return (
    <div>
      <button type="button" aria-expanded={open} className={cn(line, toggle, "w-full")} onClick={() => setOpen(!open)}>
        {content}
      </button>
      {open && messages.map((message, index) => (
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

export function SaveRow({ id, who, action, fallbackText, skill }: { id: string; who: string; action?: string; fallbackText?: string; skill?: string }) {
  const memory = useThreadMemories().find((row) => row.id === id)
  const memoryAction = useMemoryAction()
  const [kept, setKept] = useState(false)
  if (action === "skill_saved") return skill ? <p className={cn(line, "text-(--text2)")}><span className="min-w-0">{who} learned skill {skill}</span></p> : null
  if (memory && action === "forget_requested") {
    if (kept) return null
    return (
      <p className={cn(line, "border-l-6 border-(--signal) ps-(--s5)")}>
        <span className="min-w-0">{who} wants to forget: {memory.text}</span>
        <button type="button" className={cn(act, "font-bold text-(--text)")} onClick={() => memoryAction.mutate({ id: memory.live, op: "forget" })}>Forget</button>
        <button type="button" className={act} onClick={() => { setKept(true); memoryAction.mutate({ id: memory.live, op: "dismiss" }) }}>Keep</button>
      </p>
    )
  }
  if (!memory) {
    if (action === "forget_requested") return null
    if (!fallbackText) return null
    return <p className={cn(line, "text-(--text2)")}><span className="min-w-0">{who} {action === "proposed" ? "proposed" : "remembered"}: {fallbackText}</span></p>
  }
  const drop = () => memoryAction.mutate({ id: memory.live, op: memory.proposed ? "dismiss" : "forget" })
  const approve = () => memoryAction.mutate({ id: memory.live, op: "approve" })
  return (
    <p className={cn(line, memory.proposed && "border-l-6 border-(--signal) ps-(--s5)")}>
      <span className={cn("min-w-0", !memory.proposed && "text-(--text2)")}>{who} {memory.proposed ? "wants to" : "will"} remember: {memory.text}</span>
      {/* A proposal waits on you, so lime, as on the agent page. */}
      {memory.proposed ? <>
        <button type="button" className={cn(act, "font-bold text-(--text)")} onClick={approve}>Approve</button>
        <button type="button" className={act} onClick={drop}>Dismiss</button>
      </> : <button type="button" className={act} onClick={drop}>Undo</button>}
    </p>
  )
}

export function NoticeRow({ text, pending, canContinue, onContinue, onUndo }: { text: string; pending?: boolean; canContinue?: boolean; onContinue?: () => void; onUndo?: () => void }) {
  return (
    <p className={cn(line, "text-(--text2)")}>
      <Pending pending={Boolean(pending)} className="min-w-0">{text}</Pending>
      {canContinue && onContinue && (
        <button type="button" className={cn(act, "font-bold text-(--text)")} onClick={onContinue}>Continue</button>
      )}
      {onUndo && <button type="button" className={cn(act, "font-bold text-(--text)")} onClick={onUndo}>Undo</button>}
    </p>
  )
}

export function SummaryRow({ text }: { text: string }) {
  return <p className={cn(line, "text-(--text2)")}><span className="min-w-0">Summary: {text}</span></p>
}
