import { RowSkeleton } from "@/components/kit/feedback"
import { traceOf } from "@/lib/api"
import type { ReactNode } from "react"
import { useQuery } from "@tanstack/react-query"
import { head, label, meta, quiet, value as underlined } from "@/features/sessions/galley"
import { crewErrorText, type CrewAgent } from "@/features/crew/queries"
import { harnessName, plural } from "@/lib/format"
import { cn } from "@/lib/utils"
import { estimate, measured, tokens } from "./context"
import { Fact, useThreadMemories } from "./memory"
import { crewReceiptQuery, type ThreadTurnRef } from "./queries"

function Section({ title, size, children }: { title: string; size?: number; children: ReactNode }) {
  return (
    <section aria-label={title} className="pt-(--s6)">
      <h3 className={cn(label, "flex justify-between gap-(--s4) border-b border-(--edge)")}>{title}{size !== undefined && <span className="font-normal">≈{tokens(size)}</span>}</h3>
      {children}
    </section>
  )
}

const Row = ({ name, value }: { name: string; value: string }) => (
  <li className="flex min-h-6 items-baseline justify-between gap-(--s4) text-(length:--t-small)">
    <span className="min-w-0 truncate">{name}</span><span className={cn(meta, "shrink-0 tabular-nums")}>{value}</span>
  </li>
)

/** The receipt of one turn: what agentpack sent the member for that reply. */
export function Inspector({
  threadId,
  members,
  agent,
  turn,
  onPick,
  onClose,
}: {
  threadId: string
  members: CrewAgent[]
  agent: CrewAgent
  turn: ThreadTurnRef
  onPick: (id: string) => void
  onClose: () => void
}) {
  const receiptQuery = useQuery(crewReceiptQuery(threadId, turn.turnId))
  const receipt = receiptQuery.data
  const remembered = useThreadMemories()
  const size = measured(receipt?.usage?.used, receipt?.usage?.size)
  const instructions = receipt?.instructions ?? agent.instructions
  const instructionsTokens = receipt?.instructions_tokens ?? (instructions ? estimate(instructions) : undefined)
  const loadedMemories = (receipt?.memories ?? []).map((entry) => {
    const live = remembered.find((m) => m.id === entry.id)
    if (live) return live
    return {
      id: entry.id,
      live: entry.id,
      text: entry.text ?? entry.id,
      scope: entry.scope ?? "memory",
      source: "loaded",
    }
  })
  const memoriesTokens = receipt?.memories_tokens ?? loadedMemories.reduce((sum, m) => sum + estimate(m.text), 0)
  const summaryTokens = receipt?.summary ? receipt.summary_tokens ?? estimate(receipt.summary) : undefined
  const resultsTokens = receipt?.results_tokens ?? (receipt?.results ?? []).reduce((sum, r) => sum + (r.tokens ?? Math.ceil((r.bytes ?? 0) / 4)), 0)

  return (
    <aside aria-label={`${agent.name}'s context`} className="flex w-80 shrink-0 flex-col overflow-y-auto border-l border-(--edge) bg-(--bg) px-(--s6) pb-(--s6) max-[1100px]:absolute max-[1100px]:inset-0 max-[1100px]:z-30 max-[1100px]:w-auto max-[1100px]:border-0 max-[760px]:px-(--margin)">
      <div className="flex min-h-10 shrink-0 items-center gap-(--s5) max-[760px]:min-h-11">
        <h2 className={head}>Context</h2>
        <button type="button" className={cn(quiet, "ms-auto")} onClick={onClose}>Close</button>
      </div>
      {members.length > 1 && (
        <div className="flex gap-(--s5)">
          {members.map((member) => (
            <button key={member.id} type="button" aria-pressed={member.id === agent.id} onClick={() => onPick(member.id)}
              className={cn("min-h-(--ctl) cursor-pointer text-(length:--t-small) font-bold", member.id === agent.id ? underlined : "text-(--text2)")}>{member.name}</button>
          ))}
        </div>
      )}
      {turn.text && <p className={cn(meta, "truncate")}>Sent for “{turn.text}”</p>}
      {receiptQuery.isPending ? (
        <RowSkeleton lines={2} className="px-0" />
      ) : receiptQuery.error && !receipt ? (
        <p role="alert" className={cn(meta, "pt-(--s4)")}>Couldn't load receipt: {crewErrorText(receiptQuery.error)}
          {traceOf(receiptQuery.error) && <> · <code>{traceOf(receiptQuery.error)}</code></>}
          {" "}<button type="button" className={quiet} onClick={() => void receiptQuery.refetch()}>Retry</button>
        </p>
      ) : receipt && (
        <>
          <p className="text-(length:--t-body) tabular-nums">
            {size ? <>{size}<span className={meta}> · measured</span></> : `${harnessName(receipt.harness || agent.harness || "claude")} doesn't report context size`}
          </p>
          {receipt.harness_reason && <p className={meta}>{harnessName(receipt.harness || agent.harness || "claude")} · {receipt.harness_reason}</p>}
          {instructions && (
            <Section title="Instructions" size={instructionsTokens}>
              <p className="pt-(--s2) text-(length:--t-small) leading-5">{instructions}</p>
            </Section>
          )}
          {(loadedMemories.length > 0 || receipt.not_loaded.length > 0) && (
            <Section title="Memory" size={memoriesTokens}>
              <ul>{loadedMemories.map((memory) => <Fact key={memory.id} memory={memory} />)}</ul>
              {receipt.not_loaded.length > 0 && (
                <p className={cn(meta, "pt-(--s2)")}>{plural(receipt.not_loaded.length, "memory")} not loaded (2,000-token cap)</p>
              )}
            </Section>
          )}
          {receipt.summary && (
            <Section title="Summary" size={summaryTokens}>
              <p className="pt-(--s2) text-(length:--t-small) leading-5">{receipt.summary}</p>
              {receipt.covered_posts !== undefined && <p className={meta}>Covers {plural(receipt.covered_posts, "earlier post")}</p>}
            </Section>
          )}
          <Section title="Posts" size={receipt.posts_tokens}>
            <ul><Row name={`From “${agent.name}'s context starts here”`} value={String(receipt.posts_count)} /></ul>
          </Section>
          {receipt.results.length > 0 && (
            <Section title="Build results" size={resultsTokens}>
              <ul>{receipt.results.map((result) => <Row key={result.session_id ?? result.name} name={result.name} value={`≈${tokens(result.tokens ?? Math.ceil((result.bytes ?? 0) / 4))}`} />)}</ul>
            </Section>
          )}
        </>
      )}
    </aside>
  )
}
