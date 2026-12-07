import { Fragment, type ReactNode } from "react"
import { Link } from "@tanstack/react-router"
import { head, hero, meta, pane, word } from "@/features/sessions/galley"
import { OnOff } from "@/features/system/row"
import { useThreads } from "@/features/threads/store"
import { harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { Crew } from "./crew"
import { Ledger, yours } from "./ledger"
import { updateWake, useCrew, type CrewAgent, type Wake } from "./store"

function Charter({ agent }: { agent: CrewAgent }) {
  const rows: [string, ReactNode][] = [
    ["Brings me", agent.brings.length > 0 && agent.brings.map((line) => <div key={line}>{line}</div>)],
    ["Passes on", agent.passes],
    ["Done when", agent.done],
    ["Builds", agent.builds === "never" ? "never" : `${agent.builds} · ${agent.max} at once`],
    ["Projects", agent.projects.length > 0 && agent.projects.map((p) => <div key={p.name}>{p.name} <span className="text-(--text2)">on {p.machines.join(", ")}</span></div>)],
    ["Connectors", agent.connectors.join(", ")],
    ["Today", <>{agent.used} of {agent.budget} turns</>],
    ["Runs on", [harnessName(agent.harness), agent.model].filter(Boolean).join(" · ")],
  ]
  return (
    <dl className="grid grid-cols-[120px_minmax(0,1fr)] gap-x-(--s3) gap-y-(--s3) text-(length:--t-body) leading-5">
      {rows.filter(([, value]) => value).map(([name, value]) => (
        <Fragment key={name}><dt className={cn(meta, "leading-5")}>{name}</dt><dd className="min-w-0 wrap-anywhere">{value}</dd></Fragment>
      ))}
    </dl>
  )
}

function WakeRow({ wake }: { wake: Wake }) {
  const thread = useThreads().find((t) => t.id === wake.thread)
  const paused = !wake.on && Boolean(wake.failures)
  const name = wake.kind[0]!.toUpperCase() + wake.kind.slice(1)
  return (
    <li className={cn("flex min-h-(--row-h-2) items-center gap-(--s4) py-(--s2)", paused && yours)}>
      <div className="min-w-0 flex-1">
        <p className="text-(length:--t-body) leading-5">{name} <span className="text-(--text2)">{wake.when}</span></p>
        <p className={cn(meta, "leading-5")}>
          {thread && <><Link to="/agents/t/$threadId" params={{ threadId: thread.id }} className="hover:underline">{thread.title}</Link> · </>}
          {paused ? <span className="text-(--text)">paused after {wake.failures} failures</span> : wake.on ? `next ${wake.next}` : "off"} · last {wake.last}
        </p>
      </div>
      <button type="button" aria-label={`Test ${name}`} className={cn(word, "self-auto")} onClick={() => updateWake(wake.id, { last: "just now, test" })}>Test</button>
      <OnOff label={`${name} ${wake.when}`} on={wake.on} onChange={(on) => updateWake(wake.id, { on, failures: 0 })} />
    </li>
  )
}

export function AgentPage({ id }: { id: string }) {
  const { agents, wakes } = useCrew()
  const agent = agents.find((a) => a.id === id)
  const own = wakes.filter((w) => w.agent === id)
  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <div className={cn(pane, "gap-(--s7)")}>
        <div className="flex flex-col items-start gap-(--s2)">
          <Link to="/agents/crew" data-ui="toolbar.back" className={word}>‹ Crew</Link>
          {agent ? (
            <div className="flex w-full items-center gap-(--s4)">
              <Crew seed={agent.seed} traits={agent.traits} harness={agent.harness} size={48} />
              <div className="min-w-0 flex-1">
                <h1 tabIndex={-1} className={hero}>{agent.name}</h1>
                <p className="text-(length:--t-body) wrap-anywhere">{agent.job}</p>
              </div>
              <Link to="/agents/crew/$id" params={{ id }} search={{ edit: "1" }} className={word}>Edit</Link>
            </div>
          ) : <h1 tabIndex={-1} className={hero}>No such agent</h1>}
        </div>
        {agent && <>
          <Charter agent={agent} />
          <Ledger agent={agent} title={<h2 className={head}>Memory</h2>} />
          {own.length > 0 && (
            <section aria-label="Wakes">
              <h2 className={head}>Wakes</h2>
              <ul>{own.map((wake) => <WakeRow key={wake.id} wake={wake} />)}</ul>
            </section>
          )}
        </>}
      </div>
    </div>
  )
}
