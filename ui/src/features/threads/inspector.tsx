import type { ReactNode } from "react"
import { head, label, meta, quiet, value as underlined } from "@/features/sessions/galley"
import { harnessName, plural } from "@/lib/format"
import { cn } from "@/lib/utils"
import type { CrewAgent } from "@/features/crew/store"
import { estimate, measured, receipt, tokens } from "./context"
import { Fact, useThreadMemories } from "./memory"
import { updateThread, type Context, type Thread } from "./store"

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
export function Inspector({ thread, members, agent, turn, onPick, onClose }: { thread: Thread; members: CrewAgent[]; agent: CrewAgent; turn: number; onPick: (id: string) => void; onClose: () => void }) {
  const context = thread.context![agent.id]!
  // Memory text comes from the one crew store; the thread keeps ids only.
  const remembered = useThreadMemories()
  const { posts, memories, results, summary, covered, sizes } = receipt({ ...thread, memories: remembered }, context, turn)
  const edit = (change: Partial<Context>) => updateThread(thread.id, (row) => ({ ...row, context: { ...row.context, [agent.id]: { ...context, ...change } } }))
  const size = measured(context.used?.[turn], context.size)
  const reply = (thread.items.find((item) => item.seq === turn)?.data as { text?: { text?: string } } | undefined)?.text?.text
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
      <p className={cn(meta, "truncate")}>Sent for “{reply}”</p>
      <p className="text-(length:--t-body) tabular-nums">
        {size ? <>{size}<span className={meta}> · measured</span></> : `${harnessName(agent.harness)} doesn't report context size`}
      </p>

      <Section title="Instructions" size={estimate(agent.instructions)}>
        <p className="pt-(--s2) text-(length:--t-small) leading-5">{agent.instructions}</p>
      </Section>
      <Section title="Memory" size={sizes.memories}>
        <ul>{memories.map((memory) => <Fact key={memory.id} memory={memory} removed={context.removed?.includes(memory.id)}
          onRemove={() => edit({ removed: [...(context.removed ?? []), memory.id] })} />)}</ul>
      </Section>
      {summary && (
        <Section title="Summary" size={estimate(summary)}>
          <p className="pt-(--s2) text-(length:--t-small) leading-5">{summary}</p>
          <p className={meta}>Covers {plural(covered, "earlier post")}</p>
        </Section>
      )}
      <Section title="Posts" size={sizes.posts}>
        <ul><Row name={`From “${agent.name}'s context starts here”`} value={String(posts.length)} /></ul>
      </Section>
      {results.length > 0 && (
        <Section title="Build results" size={sizes.results}>
          <ul>{results.map((result) => <Row key={result.name} name={result.name} value={`≈${tokens(result.tokens)}`} />)}</ul>
        </Section>
      )}
    </aside>
  )
}
