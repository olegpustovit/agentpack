import { Pending, RowSkeleton } from "@/components/kit/feedback"
import { traceOf } from "@/lib/api"
import { contextActions } from "@/components/kit/context-actions"
import { Link, useNavigate } from "@tanstack/react-router"
import { hero, meta, pane, primary, word } from "@/features/sessions/galley"
import { cn } from "@/lib/utils"
import { Crew } from "./crew"
import { crewErrorText, useCrewAgents } from "./queries"

export function CrewSheet({ saved }: { saved?: string }) {
  const navigate = useNavigate()
  const { agents, data, error, isPending, refetch } = useCrewAgents()
  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <div className={cn(pane, "gap-(--s5)")}>
        <div className="flex items-center justify-between gap-(--s4)">
          <h1 tabIndex={-1} className={hero}>Crew</h1>
          <Link to="/agents/crew/$id" params={{ id: "new" }} className={primary}>New agent</Link>
        </div>
        {isPending ? <RowSkeleton lines={2} className="px-0" /> : !data && error ? (
          <p role="alert">Couldn't load Crew: {crewErrorText(error)}{traceOf(error) && <> · <code>{traceOf(error)}</code></>}
            {" "}<button type="button" className={word} onClick={() => void refetch()}>Retry</button>
          </p>
        ) : agents.length === 0 ? (
          <p className={meta}>No agents yet.</p>
        ) : (
          <ul>
            {agents.map((agent) => (
              <li key={agent.id} {...contextActions(() => agent.pending ? [] : [
                { label: "Open agent", run: () => void navigate({ to: "/agents/crew/$id", params: { id: agent.id } }) },
                { label: "New thread with " + agent.name, disabled: Boolean(agent.pending), run: () => void navigate({ to: "/agents/new-thread", search: { with: agent.id } }) },
              ])} className="flex flex-wrap items-center gap-x-(--s5)">
                <Link to="/agents/crew/$id" params={{ id: agent.id }} data-saved={agent.id === saved || undefined}
                  className="flex min-h-14 min-w-0 flex-1 items-center gap-(--s4) border-l-[3px] border-transparent px-(--s4) hover:bg-(--press) focus-visible:bg-(--press) data-saved:border-(--text) data-saved:bg-(--press)">
                  <Crew seed={agent.seed} traits={agent.traits} harness={agent.harness} size={32} />
                  <Pending pending={Boolean(agent.pending)} className="min-w-0 flex-1">
                    <span className="block truncate text-(length:--t-body) font-[650]">{agent.name}</span>
                    <span className={cn(meta, "block truncate")}>{agent.job}</span>
                  </Pending>
                </Link>
                {agent.id === saved && !agent.pending && <Link to="/agents/new-thread" search={{ with: agent.id }} className={cn(word, "self-center")}>New thread with {agent.name}</Link>}
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  )
}
