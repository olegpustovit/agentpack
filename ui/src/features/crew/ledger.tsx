import { useState, type ReactNode } from "react"
import { Link } from "@tanstack/react-router"
import { ConfirmAlert, ConfirmAlertContent } from "@/components/kit/overlays"
import { label, meta, word } from "@/features/sessions/galley"
import { useThreads } from "@/features/threads/store"
import { cn } from "@/lib/utils"
import { forgetMemory, PINNED_MAX, restoreMemory, reviseMemory, updateMemory, useCrew, type CrewAgent, type Memory } from "./store"

// The needs-you bar: lime in the margin, the text stays on the column edge.
export const yours = "-ml-4 border-l-[6px] border-(--signal) pl-[10px]"
const act = cn(word, "self-auto")

/** Facts an agent works from, or with no agent the ones every agent gets. */
export function Ledger({ agent, title }: { agent?: CrewAgent; title: ReactNode }) {
  const { memories } = useCrew()
  const threads = useThreads()
  const [history, setHistory] = useState(false)
  const [editing, setEditing] = useState("")
  const [forgetting, setForgetting] = useState<Memory>()
  const threadName = (id: string) => threads.find((t) => t.id === id)?.title ?? "a deleted thread"

  const seen = memories.filter((m) =>
    m.scope === "owner" ? true
      : !agent ? false
      : m.scope === "agent" ? m.of === agent.id
      : m.scope === "project" ? agent.projects.some((p) => p.name === m.of)
      : Boolean(threads.find((t) => t.id === m.of)?.agents.includes(agent.id)))
  const pinned = seen.filter((m) => m.pinned && m.status === "active")
  const unloaded = new Set(pinned.slice(PINNED_MAX).map((m) => m.id))
  const old = seen.filter((m) => m.status === "superseded")
  const proposed = seen.filter((m) => m.status === "proposed")
  const scopeName = (m: Memory) => (m.scope === "owner" ? "You" : m.scope === "agent" ? agent!.name : m.scope === "thread" ? threadName(m.of) : m.of)
  const order = ["owner", "agent", "project", "thread"]
  const groups = new Map<string, Memory[]>()
  for (const m of seen.filter((m) => m.status === (history ? "superseded" : "active")).toSorted((a, b) => order.indexOf(a.scope) - order.indexOf(b.scope) || Number(b.pinned ?? 0) - Number(a.pinned ?? 0)))
    groups.set(scopeName(m), [...(groups.get(scopeName(m)) ?? []), m])

  const row = (m: Memory) => (
    <li key={m.id} className={cn("group flex min-h-(--row-h-2) items-center gap-x-(--s4) py-(--s2) max-[760px]:flex-wrap", m.status === "proposed" && yours)}>
      <div className="min-w-0 flex-1 max-[760px]:basis-full">
        {editing === m.id ? (
          <input autoFocus aria-label="Memory" defaultValue={m.text} maxLength={500}
            className="w-full border-b-2 border-(--text) bg-(--surface) text-(length:--t-body) outline-none"
            onBlur={() => setEditing("")}
            onKeyDown={(event) => {
              if (event.key === "Escape") setEditing("")
              if (event.key !== "Enter") return
              const text = event.currentTarget.value.trim()
              if (text && text !== m.text) reviseMemory(m.id, text)
              setEditing("")
            }} />
        ) : <p className={cn("text-(length:--t-body) leading-5 wrap-anywhere", history && "text-(--text2)")}>{m.text}</p>}
        <p className={cn(meta, "leading-5")}>
          {m.pinned && (unloaded.has(m.id) ? <span className="text-(--text)">pinned, not loaded · </span> : "pinned · ")}
          {m.stated ? "stated" : "inferred"} · from <Link to="/agents/t/$threadId" params={{ threadId: m.from }} className="hover:underline">{threadName(m.from)}</Link> · {m.age} · used {m.used}x
        </p>
      </div>
      <div className={cn("flex shrink-0 gap-(--s4)", m.status === "active" && "opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 max-[760px]:opacity-100 pointer-coarse:opacity-100")}>
        {m.status === "proposed" ? <>
          <button type="button" className={act} onClick={() => updateMemory(m.id, { status: "active" })}>Approve</button>
          <button type="button" className={act} onClick={() => forgetMemory(m.id)}>Dismiss</button>
        </> : m.status === "superseded" ? <button type="button" className={act} onClick={() => restoreMemory(m.id)}>Restore</button> : <>
          <button type="button" className={act} onClick={() => setEditing(m.id)}>Edit</button>
          <button type="button" className={act} onClick={() => updateMemory(m.id, { pinned: !m.pinned })}>{m.pinned ? "Unpin" : "Pin"}</button>
          <button type="button" className={act} onClick={() => setForgetting(m)}>Forget</button>
        </>}
      </div>
    </li>
  )

  return (
    <section aria-label="Memory">
      <div className="flex items-center justify-between gap-(--s4)">
        {title}
        {(old.length > 0 || history) && <button type="button" aria-pressed={history} className={cn(act, "aria-pressed:bg-(--press)")} onClick={() => setHistory(!history)}>History</button>}
      </div>
      {!history && proposed.length > 0 && <>
        <h3 className={cn(label, "pt-(--s4)")}>Proposed</h3>
        <ul>{proposed.map(row)}</ul>
      </>}
      {[...groups].map(([name, rows]) => (
        <div key={name}>
          <h3 className={cn(label, "pt-(--s4)")}>{name}</h3>
          <ul>{rows.map(row)}</ul>
        </div>
      ))}
      <ConfirmAlert open={forgetting !== undefined} onOpenChange={(open) => { if (!open) setForgetting(undefined) }}>
        {forgetting && <ConfirmAlertContent title="Forget this?" description={<>{forgetting.text}<br />The messages it came from stay.</>} destructiveLabel="Forget"
          onConfirm={() => { forgetMemory(forgetting.id); setForgetting(undefined) }} />}
      </ConfirmAlert>
    </section>
  )
}
