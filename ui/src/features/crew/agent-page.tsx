import { Fragment, type ReactNode } from "react"
import { useQuery } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { identityQuery, useMachines } from "@/features/machines/queries"
import { head, hero, meta, pane, pick, quiet, word } from "@/features/sessions/galley"
import { useCrewThreads } from "@/features/threads/queries"
import { LOCAL } from "@/lib/api"
import { harnessName, shortAge } from "@/lib/format"
import { useNow } from "@/lib/use-now"
import { cn } from "@/lib/utils"
import { Crew } from "./crew"
import { Ledger, yours } from "./ledger"
import { projectLabel, useCrewAgents, useCrewWakes, useRunWake, useUpdateWake, wakeWhen, type CrewAgent, type CrewWake } from "./queries"

function formatStamp(value: string | undefined, now: number): string | undefined {
  if (!value) return undefined
  const ms = Date.parse(value)
  if (Number.isNaN(ms)) return value
  return ms <= now ? `${shortAge(new Date(ms), now)} ago` : new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
}

function Charter({ agent, machineName }: { agent: CrewAgent; machineName: (id: string) => string }) {
  const rows: [string, ReactNode][] = [
    ["Handles", agent.handles.length > 0 && agent.handles.map((line) => <div key={line}>{line}</div>)],
    ["Hands off", agent.hands_off],
    ["Done when", agent.done_when],
    ["Builds", agent.builds === "never" ? "never" : `${agent.builds === "ask" ? "asks first" : "starts on its own"} · ${agent.builds_max} at a time`],
    ["Projects", agent.projects.length > 0 && agent.projects.map((p) => (
      <div key={p.project_key}>
        {projectLabel(p.project_key)}{p.machines.length > 0 && <span className="text-(--text2)"> on {p.machines.map(machineName).join(", ")}</span>}
      </div>
    ))],
    ["Connectors", agent.connectors.join(", ")],
    ["Budget", <>{agent.used_today} of {agent.budget_replies} replies today</>],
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

function TriggerRow({ wake, now }: { wake: CrewWake; now: number }) {
  const { threads } = useCrewThreads()
  const updateWake = useUpdateWake()
  const runWake = useRunWake()
  const thread = threads.find((t) => t.id === wake.thread_id)
  const paused = !wake.enabled && wake.failures > 0
  const when = wakeWhen(wake)
  const name = `${wake.name} · ${when}`
  const next = formatStamp(wake.next_due, now) ?? (wake.enabled && wake.kind === "build_finished" ? "when one ends" : undefined)
  const lastAt = formatStamp(wake.last_slot, now)
  const last = [lastAt, wake.last_status].filter(Boolean).join(", ")
  return (
    <li className={cn("flex min-h-(--row-h-2) items-center gap-(--s5) py-(--s2)", paused && yours)}>
      <div className="min-w-0 flex-1">
        <p className="text-(length:--t-body) leading-5">{wake.name} <span className="text-(--text2)">· {when}</span></p>
        {paused && (
          <p className="flex items-baseline gap-(--s3) text-(length:--t-meta) leading-5">Paused after {wake.failures} failures ·
            <button type="button" aria-label={`Resume ${wake.name}`} className="cursor-pointer font-bold hover:bg-(--press) max-[760px]:min-h-(--ctl)"
              onClick={() => updateWake.mutate({ id: wake.id, patch: { enabled: true, rev: wake.rev } })}>Resume</button>
          </p>
        )}
        <p className={cn(meta, "leading-5")}>
          {thread && <><Link to="/agents/t/$threadId" params={{ threadId: thread.id }} className="hover:underline">{thread.title}</Link> · </>}
          {wake.enabled && next && <>next {next}{last ? " · " : ""}</>}
          {last && <>last {last}</>}
        </p>
      </div>
      <button type="button" aria-label={`Run ${wake.name} now`} className={cn(quiet, "shrink-0")} onClick={() => runWake.mutate(wake.id)}>Run now</button>
      {!paused && (
        <button type="button" role="switch" aria-checked={wake.enabled} aria-label={name}
          className={cn(pick, "min-h-(--ctl) w-8 shrink-0 cursor-pointer text-right text-(length:--t-small) hover:bg-(--press)", !wake.enabled && "text-(--text2)!")}
          onClick={() => updateWake.mutate({ id: wake.id, patch: { enabled: !wake.enabled, rev: wake.rev } })}>{wake.enabled ? "On" : "Off"}</button>
      )}
    </li>
  )
}

export function AgentPage({ id }: { id: string }) {
  const { allAgents, isPending } = useCrewAgents()
  const { wakes } = useCrewWakes()
  const machines = useMachines()
  const identity = useQuery(identityQuery).data
  const now = useNow(true, 60_000)
  const agent = allAgents.find((a) => a.id === id)
  const own = wakes.filter((w) => w.agent_id === id)
  const machineName = (nodeId: string) => {
    if (identity && (nodeId === LOCAL || nodeId === identity.node.id)) return identity.node.name
    return machines.find((m) => m.id === nodeId)?.name ?? nodeId
  }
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
          ) : !isPending ? <h1 tabIndex={-1} className={hero}>No such agent</h1> : null}
        </div>
        {agent && <>
          <Charter agent={agent} machineName={machineName} />
          {own.length > 0 && (
            <section aria-label="Triggers">
              <h2 className={head}>Triggers</h2>
              <ul>{own.map((wake) => <TriggerRow key={wake.id} wake={wake} now={now} />)}</ul>
            </section>
          )}
          <Ledger agent={agent} title={<h2 className={head}>Memory</h2>} />
        </>}
      </div>
    </div>
  )
}
