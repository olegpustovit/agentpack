import type { ReactNode } from "react"
import { head, label, meta, primary, word } from "@/features/sessions/galley"
import { cn } from "@/lib/utils"
import { parts, rebuild, REBUILD_AT, tokens } from "./context"
import { Fact, useThreadMemories } from "./memory"
import { updateThread, type Context, type Thread } from "./store"

function Section({ title, certainty, children }: { title: string; certainty?: string; children: ReactNode }) {
  return (
    <section aria-label={title} className="pt-(--s6)">
      <h3 className={cn(label, "flex justify-between gap-(--s4) border-b border-(--edge)")}>{title}<span className="font-normal">{certainty}</span></h3>
      {children}
    </section>
  )
}

const Row = ({ name, value }: { name: string; value: string }) => (
  <li className="flex min-h-6 items-baseline justify-between gap-(--s4) text-(length:--t-small)">
    <span className="min-w-0 truncate">{name}</span><span className={cn(meta, "shrink-0 tabular-nums")}>{value}</span>
  </li>
)

/** What one member knows right now. */
export function Inspector({ thread, agent, name, context, onClose }: { thread: Thread; agent: string; name: string; context: Context; onClose: () => void }) {
  const remembered = useThreadMemories()
  const { posts, memories, sizes, unseen } = parts({ ...thread, memories: remembered }, context)
  const edit = (change: Partial<Context>) => updateThread(thread.id, (row) => ({ ...row, context: { ...row.context, [agent]: { ...context, ...change } } }))
  const measured = context.used !== undefined && context.size !== undefined
  return (
    <aside aria-label={`${name}'s context`} className="flex w-80 shrink-0 flex-col overflow-y-auto border-l border-(--edge) bg-(--bg) px-(--s6) pb-(--s6) max-[1100px]:absolute max-[1100px]:inset-0 max-[1100px]:z-30 max-[1100px]:w-auto max-[1100px]:border-0 max-[760px]:px-(--margin)">
      <div className="flex min-h-10 shrink-0 items-center justify-between max-[760px]:min-h-11">
        <h2 className={head}>{name}</h2>
        <button type="button" className={cn(word, "self-center")} onClick={onClose}>Close</button>
      </div>
      <p className="text-(length:--t-body) tabular-nums">{measured ? `${tokens(context.used!)} of ${tokens(context.size!)}` : "Context size not reported"}{measured && <span className={meta}> · measured</span>}</p>
      {measured && (
        // The rule is the window; the tick is where a rebuild happens.
        <div aria-hidden className="relative my-(--s3) h-1.5 border-b-2 border-(--text2)">
          <div className="absolute bottom-[-2px] left-0 h-1.5 bg-(--text)" style={{ width: `${Math.min(100, (context.used! / context.size!) * 100)}%` }} />
          <div className="absolute bottom-[-2px] h-2.5 w-0.5 bg-(--text)" style={{ left: `${REBUILD_AT * 100}%` }} />
        </div>
      )}
      <p className={meta}>{measured && `Rebuilds at ${REBUILD_AT * 100}% · `}Rebuilt {context.rebuilt}</p>
      <p className={meta}>Charter {context.charter}</p>
      <button type="button" className={cn(primary, "mt-(--s4) self-start")} onClick={() => updateThread(thread.id, (row) => rebuild({ ...row, memories: remembered }, agent))}>Rebuild now</button>

      <Section title="Memory" certainty={`≈${tokens(sizes.memories)} estimated`}>
        <ul>{memories.map((memory) => <Fact key={memory.id} memory={memory} removed={context.removed?.includes(memory.id)}
          onRemove={() => edit({ removed: [...(context.removed ?? []), memory.id] })} />)}</ul>
      </Section>
      {context.summary && (
        <Section title="Summary" certainty={`≈${tokens(sizes.summary)} estimated`}>
          <p className="pt-(--s2) text-(length:--t-small) leading-5">{context.summary}</p>
          <p className={meta}>Covers everything above the mark</p>
        </Section>
      )}
      <Section title="Posts" certainty={`≈${tokens(sizes.posts)} estimated`}>
        <ul><Row name="From the mark to now" value={String(posts.length)} /></ul>
      </Section>
      {context.tools.length > 0 && (
        <Section title="Tool results" certainty="estimated">
          <ul>{context.tools.map((tool) => <Row key={tool.name} name={tool.name} value={`≈${tokens(tool.tokens)} · ${tool.cleared ? "cleared" : "kept"}`} />)}</ul>
        </Section>
      )}
      {context.files.length > 0 && (
        <Section title="Files" certainty="estimated">
          <ul>{context.files.map((file) => <Row key={file.path} name={file.path} value={`≈${tokens(file.tokens)}`} />)}</ul>
        </Section>
      )}
      <Section title="Not visible" certainty={unseen === undefined ? "not reported" : "estimated"}>
        <ul><Row name="Harness prompt, tools" value={unseen === undefined ? "" : `≈${tokens(unseen)}`} /></ul>
      </Section>
    </aside>
  )
}
