import { useState, type ReactNode } from "react"
import { Link } from "@tanstack/react-router"
import { meta, quiet, word } from "@/features/sessions/galley"
import { scopeName, source } from "@/features/threads/memory"
import { useThreads } from "@/features/threads/store"
import { cn } from "@/lib/utils"
import { forgetMemory, PINNED_MAX, restoreMemory, reviseMemory, updateMemory, useCrew, type CrewAgent, type Memory } from "./store"

// The needs-you bar: lime in the margin, the text stays on the column edge.
export const yours = "-ml-4 border-l-[6px] border-(--signal) pl-[10px]"
const act = cn(word, "self-auto")
const soft = cn(quiet, "shrink-0")
const order = ["owner", "agent", "project", "thread"]

/** Facts an agent works from, or with no agent all of them. */
export function Ledger({ agent, title }: { agent?: CrewAgent; title: ReactNode }) {
  const { agents, memories } = useCrew()
  const threads = useThreads()
  const [history, setHistory] = useState(false)
  const [editing, setEditing] = useState("")

  const seen = memories.filter((m) =>
    !agent ? true
      : m.status === "proposed" ? m.by === agent.id
      : m.scope === "owner" ? true
      : m.scope === "agent" ? m.of === agent.id
      : m.scope === "project" ? agent.projects.some((p) => p.name === m.of)
      : Boolean(threads.find((t) => t.id === m.of)?.agents.includes(agent.id)))
    .toSorted((a, b) => order.indexOf(a.scope) - order.indexOf(b.scope) || Number(b.pinned ?? 0) - Number(a.pinned ?? 0))
  // The limit is per agent, so only an agent's page can say a pin is left out.
  const unloaded = new Set(agent && seen.filter((m) => m.pinned && m.status === "active").slice(PINNED_MAX).map((m) => m.id))
  const old = seen.filter((m) => m.status === "superseded" || m.status === "forgotten")
  const proposed = seen.filter((m) => m.status === "proposed")
  const rows = history ? old : seen.filter((m) => m.status === "active")

  const row = (m: Memory) => {
    const scope = scopeName(m, agents, threads)
    const from = threads.find((t) => t.id === m.from)
    return (
      <li key={m.id} className={cn("flex min-h-(--row-h-2) items-center gap-x-(--s5) py-(--s2) max-[760px]:flex-wrap", m.status === "proposed" && yours)}>
        <div className="min-w-0 flex-1 max-[760px]:basis-full">
          {m.status === "proposed" && <p className="text-(length:--t-meta) leading-5 font-semibold">{agents.find((a) => a.id === m.by)?.name} proposes · for {m.scope === "owner" ? "all agents" : scope}</p>}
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
            {m.status !== "proposed" && <>{scope} · </>}
            {history && <>{m.status === "forgotten" ? "forgotten" : "replaced"} · </>}
            {m.pinned && (unloaded.has(m.id) ? <span className="text-(--text)">pinned, over the limit of {PINNED_MAX} · </span> : "pinned · ")}
            {source(m)}
            {from && from.title !== scope && <> · from <Link to="/agents/t/$threadId" params={{ threadId: from.id }} className="hover:underline">{from.title}</Link></>}
          </p>
        </div>
        <div className="flex shrink-0 gap-(--s5)">
          {m.status === "proposed" ? <>
            <button type="button" className={act} onClick={() => updateMemory(m.id, { status: "active" })}>Approve</button>
            <button type="button" className={soft} onClick={() => forgetMemory(m.id)}>Dismiss</button>
          </> : history ? <button type="button" className={act} onClick={() => restoreMemory(m.id)}>Restore</button> : <>
            <button type="button" className={soft} onClick={() => setEditing(m.id)}>Edit</button>
            <button type="button" className={soft} onClick={() => updateMemory(m.id, { pinned: !m.pinned })}>{m.pinned ? "Unpin" : "Pin"}</button>
            <button type="button" className={soft} onClick={() => forgetMemory(m.id)}>Forget</button>
          </>}
        </div>
      </li>
    )
  }

  return (
    <section aria-label="Memory">
      <div className="flex items-center justify-between gap-(--s4)">
        {title}
        {history ? <button type="button" className={act} onClick={() => setHistory(false)}>Back</button>
          : old.length > 0 && <button type="button" className={soft} onClick={() => setHistory(true)}>Forgotten and replaced</button>}
      </div>
      {history && <h3 className="pt-(--s3) text-(length:--t-body) font-[650]">Forgotten and replaced</h3>}
      {!history && proposed.length > 0 && <ul className="pb-(--s4)">{proposed.map(row)}</ul>}
      <ul>{rows.map(row)}</ul>
    </section>
  )
}
