import { Pending, RowSkeleton } from "@/components/kit/feedback"
import { traceOf } from "@/lib/api"
import { useState, type ReactNode } from "react"
import { Link } from "@tanstack/react-router"
import { meta, quiet, word } from "@/features/sessions/galley"
import { estimate } from "@/features/threads/context"
import { scopeName, source } from "@/features/threads/memory"
import { useCrewThreads } from "@/features/threads/queries"
import { useNow } from "@/lib/use-now"
import { cn } from "@/lib/utils"
import { Group } from "@/features/system/row"
import { crewErrorText, PINNED_TOKEN_CAP, projectLabel, useCrewAgents, useCrewMemories, useMemoryAction, type CrewAgent, type CrewMemory } from "./queries"

// The needs-you bar: lime in the margin, the text stays on the column edge.
export const yours = "-ml-4 border-l-[6px] border-(--signal) pl-[10px]"
const act = cn(word, "self-auto")
const soft = cn(quiet, "shrink-0")
const order = ["owner", "agent", "project", "thread"]

function overCapIds(memories: CrewMemory[]): Set<string> {
  let total = 0
  const over = new Set<string>()
  for (const m of memories) {
    if (!m.pinned || m.status !== "active") continue
    const size = estimate(m.text)
    if (total + size > PINNED_TOKEN_CAP) over.add(m.id)
    total += size
  }
  return over
}

/** Facts an agent works from (a group on its page), or with no agent all of them (System's Memory page, titled). */
export function Ledger({ agent, title }: { agent?: CrewAgent; title?: ReactNode }) {
  const { allAgents } = useCrewAgents()
  const memoryQuery = useCrewMemories()
  const { memories } = memoryQuery
  const { threads } = useCrewThreads()
  const memoryAction = useMemoryAction()
  const now = useNow(true, 60_000)
  const [history, setHistory] = useState(false)
  const [editing, setEditing] = useState("")

  const seen = memories.filter((m) =>
    !agent ? true
      : m.status === "proposed" || m.status === "unsure" ? m.author === agent.id
      : m.scope === "owner" ? true
      : m.scope === "agent" ? m.scope_id === agent.id
      : m.scope === "project" ? agent.projects.some((p) => p.project_key === m.scope_id || projectLabel(p.project_key) === m.scope_id)
      : Boolean(threads.find((t) => t.id === m.scope_id)?.members.includes(agent.id)))
    .toSorted((a, b) => order.indexOf(a.scope) - order.indexOf(b.scope) || Number(b.pinned) - Number(a.pinned))
  // The cap is per agent, so only an agent's page can say a pin is left out.
  const unloaded = agent ? overCapIds(seen) : new Set<string>()
  const old = seen.filter((m) => m.status === "superseded" || m.status === "forgotten")
  const proposed = seen.filter((m) => m.status === "proposed" || m.status === "unsure")
  const rows = history ? old : seen.filter((m) => m.status === "active")

  const row = (m: CrewMemory) => {
    const scope = scopeName(m, allAgents, threads)
    const from = m.source_thread ? threads.find((t) => t.id === m.source_thread) : undefined
    const waiting = m.status === "proposed" || m.status === "unsure"
    return (
      <li key={m.id} data-context-copy className={cn("set-item flex min-h-(--row-h-2) items-center gap-x-(--s5) py-(--s2) max-[760px]:flex-wrap", waiting && yours)}>
        <div className="set-label min-w-0 flex-1 max-[760px]:basis-full">
          {waiting && <p className="text-(length:--t-meta) leading-5 font-semibold">{allAgents.find((a) => a.id === m.author)?.name ?? m.author} proposes · for {m.scope === "owner" ? "all agents" : scope}</p>}
          {editing === m.id ? (
            <input autoFocus aria-label="Memory" defaultValue={m.text} maxLength={500}
              className="w-full border-b-2 border-(--text) bg-(--surface) text-(length:--t-body) outline-none"
              onBlur={() => setEditing("")}
              onKeyDown={(event) => {
                if (event.key === "Escape") setEditing("")
                if (event.key !== "Enter") return
                const text = event.currentTarget.value.trim()
                if (text && text !== m.text) memoryAction.mutate({ id: m.id, op: "edit", text })
                setEditing("")
              }} />
          ) : <p className={cn("text-(length:--t-body) leading-5 wrap-anywhere", history && "text-(--text2)")}><Pending pending={memoryAction.isPending && (memoryAction.input?.id === m.id || m.id === memoryAction.input?.id + "+pending")}>{m.text}</Pending></p>}
          <p className={cn(meta, "leading-5")}>
            {!waiting && <>{scope} · </>}
            {history && <>{m.status === "forgotten" ? "forgotten" : "replaced"} · </>}
            {m.pinned && (unloaded.has(m.id) ? <span className="text-(--text)">pinned, over the 2,000-token cap · </span> : "pinned · ")}
            {source(m, now)}
            {from && from.title !== scope && <> · from <Link to="/agents/t/$threadId" params={{ threadId: from.id }} className="hover:underline">{from.title}</Link></>}
          </p>
        </div>
        <div className="flex shrink-0 gap-(--s5)">
          {waiting ? <>
            <button type="button" className={act} onClick={() => memoryAction.mutate({ id: m.id, op: "approve" })}>Approve</button>
            <button type="button" className={soft} onClick={() => memoryAction.mutate({ id: m.id, op: "dismiss" })}>Dismiss</button>
          </> : history ? <button type="button" className={act} onClick={() => memoryAction.mutate({ id: m.id, op: "restore" })}>Restore</button> : <>
            <button type="button" data-context-label="Edit" className={soft} onClick={() => setEditing(m.id)}>Edit</button>
            <button type="button" data-context-label={m.pinned ? "Unpin" : "Pin"} className={soft} onClick={() => memoryAction.mutate({ id: m.id, op: m.pinned ? "unpin" : "pin" })}>{m.pinned ? "Unpin" : "Pin"}</button>
            <button type="button" data-context-label="Forget" data-context-last className={soft} onClick={() => memoryAction.mutate({ id: m.id, op: "forget" })}>Forget</button>
          </>}
        </div>
      </li>
    )
  }

  const toggle = history ? <button type="button" className={act} onClick={() => setHistory(false)}>Back</button>
    : old.length > 0 && <button type="button" className={soft} onClick={() => setHistory(true)}>Forgotten and replaced</button>
  const body = <>
      {memoryQuery.isPending && <RowSkeleton className="px-0" />}
      {!memoryQuery.data && memoryQuery.error && (
        <p role="alert">Couldn't load memory: {crewErrorText(memoryQuery.error)}{traceOf(memoryQuery.error) && <> · <code>{traceOf(memoryQuery.error)}</code></>}
          {" "}<button type="button" className={word} onClick={() => void memoryQuery.refetch()}>Retry</button>
        </p>
      )}
      {history && <h3 className="pt-(--s3) text-(length:--t-body) font-[650]">Forgotten and replaced</h3>}
      {!history && proposed.length > 0 && <ul className="pb-(--s4)">{proposed.map(row)}</ul>}
      <ul>{rows.map(row)}</ul>
  </>
  // The margin holds only the head, so the history word ends the list on an agent's page.
  if (agent) return <Group title="Memory">{body}{toggle && <div className="pt-(--s3)">{toggle}</div>}</Group>
  return (
    <section aria-label="Memory" className="ledger">
      <div className="flex items-center justify-between gap-(--s4)">{title}{toggle}</div>
      {body}
    </section>
  )
}
