import { Fragment, type ReactNode } from "react"
import { Link } from "@tanstack/react-router"
import { head, hero, meta, pane, pick, quiet, word } from "@/features/sessions/galley"
import { useThreads } from "@/features/threads/store"
import { harnessName } from "@/lib/format"
import { cn } from "@/lib/utils"
import { Crew } from "./crew"
import { Ledger, yours } from "./ledger"
import { updateWake, useCrew, type CrewAgent, type Wake } from "./store"

function Charter({ agent }: { agent: CrewAgent }) {
  const rows: [string, ReactNode][] = [
    ["Handles", agent.brings.length > 0 && agent.brings.map((line) => <div key={line}>{line}</div>)],
    ["Hands off", agent.passes],
    ["Done when", agent.done],
    ["Builds", agent.builds === "never" ? "never" : `${agent.builds === "ask" ? "asks first" : "starts on its own"} · ${agent.max} at a time`],
    ["Projects", agent.projects.length > 0 && agent.projects.map((p) => <div key={p.name}>{p.name} <span className="text-(--text2)">on {p.machines.join(", ")}</span></div>)],
    ["Connectors", agent.connectors.join(", ")],
    ["Budget", <>{agent.used} of {agent.budget} replies today</>],
    ["Coding agent", [harnessName(agent.harness), agent.model].filter(Boolean).join(" · ")],
  ]
  return (
    <dl className="grid grid-cols-[120px_minmax(0,1fr)] gap-x-(--s3) gap-y-(--s3) text-(length:--t-body) leading-5">
      {rows.filter(([, value]) => value).map(([name, value]) => (
        <Fragment key={name}><dt className={cn(meta, "leading-5")}>{name}</dt><dd className="min-w-0 wrap-anywhere">{value}</dd></Fragment>
      ))}
    </dl>
  )
}

function TriggerRow({ wake }: { wake: Wake }) {
  const thread = useThreads().find((t) => t.id === wake.thread)
  const paused = !wake.on && Boolean(wake.failures)
  const name = `${wake.name} · ${wake.when}`
  return (
    <li className={cn("flex min-h-(--row-h-2) items-center gap-(--s5) py-(--s2)", paused && yours)}>
      <div className="min-w-0 flex-1">
        <p className="text-(length:--t-body) leading-5">{wake.name} <span className="text-(--text2)">· {wake.when}</span></p>
        {paused && (
          <p className="flex items-baseline gap-(--s3) text-(length:--t-meta) leading-5">Paused after {wake.failures} failures ·
            <button type="button" aria-label={`Resume ${wake.name}`} className="cursor-pointer font-bold hover:bg-(--press) max-[760px]:min-h-(--ctl)" onClick={() => updateWake(wake.id, { on: true, failures: 0 })}>Resume</button>
          </p>
        )}
        <p className={cn(meta, "leading-5")}>
          {thread && <><Link to="/agents/t/$threadId" params={{ threadId: thread.id }} className="hover:underline">{thread.title}</Link> · </>}
          {wake.on && <>next {wake.next} · </>}last {wake.last}
        </p>
      </div>
      <button type="button" aria-label={`Run ${wake.name} now`} className={cn(quiet, "shrink-0")} onClick={() => updateWake(wake.id, { last: "just now" })}>Run now</button>
      {!paused && (
        <button type="button" role="switch" aria-checked={wake.on} aria-label={name} className={cn(pick, "min-h-(--ctl) w-8 shrink-0 cursor-pointer text-right text-(length:--t-small) hover:bg-(--press)", !wake.on && "text-(--text2)!")}
          onClick={() => updateWake(wake.id, { on: !wake.on })}>{wake.on ? "On" : "Off"}</button>
      )}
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
          {own.length > 0 && (
            <section aria-label="Triggers">
              <h2 className={head}>Triggers</h2>
              <ul>{own.map((wake) => <TriggerRow key={wake.id} wake={wake} />)}</ul>
            </section>
          )}
          <Ledger agent={agent} title={<h2 className={head}>Memory</h2>} />
        </>}
      </div>
    </div>
  )
}
