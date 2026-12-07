import { Link } from "@tanstack/react-router"
import { harnessName } from "@/lib/format"
import { Crew, type CrewState } from "./crew"
import { MASCOTS, useCrew } from "./store"

const STATES: CrewState[] = ["idle", "working", "needs", "done", "asleep"]
const head = "text-(length:--t-head) font-[650] tracking-[-.015em]"

// Everyone you can start a chat with, in every state.
export function CrewSheet() {
  const { agents } = useCrew()
  const groups = [
    { title: "Yours", rows: agents.map((a) => ({ ...a, key: a.id, detail: `${harnessName(a.harness)} ${a.model}`, to: a.id })) },
    { title: "Built in", rows: Object.entries(MASCOTS).map(([id, look]) => ({ key: id, name: harnessName(id), detail: "", to: undefined, ...look })) },
  ]
  return (
    <div className="h-full min-h-0 overflow-auto p-(--margin)">
      <div className="flex items-baseline justify-between gap-(--s4)">
        <h1 className="text-(length:--t-hero) leading-none font-bold tracking-[-.03em]">Agents</h1>
        <Link to="/agents/$id" params={{ id: "new" }} className="text-(length:--t-body) font-semibold underline-offset-4 hover:underline">New agent</Link>
      </div>
      {groups.map((group) => (
        <section key={group.title} className="mt-(--s5)">
          <h2 className={head}>{group.title}</h2>
          {group.rows.map((row) => (
            <div key={row.key} className="flex items-center gap-(--s4) py-(--s1)">
              <div className="w-40 min-w-0 shrink-0">
                {row.to ? <Link to="/agents/$id" params={{ id: row.to }} className="text-(length:--t-body) font-semibold underline-offset-4 hover:underline">{row.name}</Link>
                  : <span className="text-(length:--t-body) font-semibold">{row.name}</span>}
                {row.detail && <div className="truncate text-(length:--t-meta) text-(--text2)">{row.detail}</div>}
              </div>
              {STATES.map((state) => <Crew key={state} seed={row.seed} traits={row.traits} state={state} size={64} label={`${row.name}, ${state}`} />)}
              <span className="ms-(--s4) flex items-center gap-(--s2) max-[760px]:hidden">
                {STATES.map((state) => <Crew key={state} seed={row.seed} traits={row.traits} state={state} size="var(--av-row)" />)}
              </span>
            </div>
          ))}
        </section>
      ))}
    </div>
  )
}
