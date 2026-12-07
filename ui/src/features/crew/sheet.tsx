import { Link } from "@tanstack/react-router"
import { hero, meta, pane, primary, word } from "@/features/sessions/galley"
import { harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { Crew } from "./crew"
import { useCrew } from "./store"

export function CrewSheet() {
  const { agents } = useCrew()
  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <div className={cn(pane, "gap-(--s5)")}>
        <div className="flex items-center justify-between gap-(--s4)">
          <h1 className={hero}>Crew</h1>
          <Link to="/agents/crew/$id" params={{ id: "new" }} className={primary}>{agents.length ? "New agent" : "Create an agent"}</Link>
        </div>
        <ul>
          {agents.map((agent) => (
            <li key={agent.id} className="flex min-h-16 items-center gap-(--s4)">
              <Crew seed={agent.seed} traits={agent.traits} harness={agent.harness} size={48} />
              <div className="min-w-0 flex-1">
                <p className="truncate text-(length:--t-body) font-[650]">{agent.name}</p>
                <p className={cn(meta, "truncate")}>{[harnessName(agent.harness), agent.model].filter(Boolean).join(" · ")}</p>
              </div>
              <Link to="/agents/crew/$id" params={{ id: agent.id }} aria-label={`Edit ${agent.name}`} className={cn(word, "self-center")}>Edit</Link>
            </li>
          ))}
        </ul>
      </div>
    </div>
  )
}
