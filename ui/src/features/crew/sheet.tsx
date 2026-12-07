import { Link } from "@tanstack/react-router"
import { hero, meta, pane, primary } from "@/features/sessions/galley"
import { harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { Crew } from "./crew"
import { useCrew } from "./store"

export function CrewSheet({ saved }: { saved?: string }) {
  const { agents } = useCrew()
  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <div className={cn(pane, "gap-(--s5)")}>
        <div className="flex items-center justify-between gap-(--s4)">
          <h1 tabIndex={-1} className={hero}>Crew</h1>
          <Link to="/agents/crew/$id" params={{ id: "new" }} className={primary}>New agent</Link>
        </div>
        <ul>
          {agents.map((agent) => (
            <li key={agent.id}>
              <Link to="/agents/crew/$id" params={{ id: agent.id }} data-saved={agent.id === saved || undefined}
                className="flex min-h-14 items-center gap-(--s4) border-l-[3px] border-transparent px-(--s4) hover:bg-(--press) focus-visible:bg-(--press) data-saved:border-(--text) data-saved:bg-(--press)">
                <Crew seed={agent.seed} traits={agent.traits} harness={agent.harness} size={40} />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-(length:--t-body) font-[650]">{agent.name}</span>
                  <span className={cn(meta, "block truncate")}>{[harnessName(agent.harness), agent.model].filter(Boolean).join(" · ")}</span>
                </span>
              </Link>
            </li>
          ))}
        </ul>
      </div>
    </div>
  )
}
