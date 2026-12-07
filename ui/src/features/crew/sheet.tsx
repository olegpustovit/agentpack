import { Link } from "@tanstack/react-router"
import { head, hero, meta, pane, primary, word } from "@/features/sessions/galley"
import { harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { Crew } from "./crew"
import { MASCOTS, useCrew } from "./store"

const row = "flex min-h-16 items-center gap-(--s4)"
const name = "min-w-0 flex-1 truncate text-(length:--t-body) font-[650]"

// Everyone you can start a chat with. Their states are shown on /motion.
export function CrewSheet() {
  const { agents } = useCrew()
  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <div className={cn(pane, "gap-(--s5)")}>
        <div className="flex items-center justify-between gap-(--s4)">
          <h1 className={hero}>Agents</h1>
          <Link to="/agents/$id" params={{ id: "new" }} className={primary}>New agent</Link>
        </div>
        <ul>
          {agents.map((agent) => (
            <li key={agent.id} className={row}>
              <Crew seed={agent.seed} traits={agent.traits} harness={agent.harness} size={48} />
              <div className="min-w-0 flex-1">
                <p className={name}>{agent.name}</p>
                <p className={cn(meta, "truncate")}>{[harnessName(agent.harness), agent.model].filter(Boolean).join(" · ")}</p>
              </div>
              <Link to="/agents/$id" params={{ id: agent.id }} aria-label={`Edit ${agent.name}`} className={cn(word, "self-center")}>Edit</Link>
            </li>
          ))}
        </ul>
        <section>
          <h2 className={head}>Built in</h2>
          <ul>
            {Object.entries(MASCOTS).map(([id, look]) => (
              <li key={id} className={row}>
                <Crew seed={look.seed} traits={look.traits} harness={id} size={48} />
                <p className={name}>{harnessName(id)}</p>
              </li>
            ))}
          </ul>
        </section>
      </div>
    </div>
  )
}
