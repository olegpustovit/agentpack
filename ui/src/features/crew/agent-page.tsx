import { LoadError, Pending, RowSkeleton, Working } from "@/components/kit/feedback"
import { Sheet } from "@/components/kit/overlays"
import { Fragment, useState, type ReactNode } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { identityQuery, useMachineQueries, useMachines } from "@/features/machines/queries"
import { useEventsConnected } from "@/features/events/use-events"
import { AddConnection } from "@/features/settings/connections-pane"
import { connectionsQuery, installedServers, serverName, waitForSignIn } from "@/features/settings/connections-model"
import { hero, meta, pane, pick, quiet, word } from "@/features/sessions/galley"
import { Group, OnOff, Row, Word } from "@/features/system/row"
import { projectsQuery } from "@/features/sessions/queries"
import { useCrewThreads } from "@/features/threads/queries"
import { LOCAL, traceOf } from "@/lib/api"
import { harnessName, shortAge } from "@/lib/format"
import { useNow } from "@/lib/use-now"
import { cn } from "@/lib/utils"
import { Crew } from "./crew"
import { Ledger, yours } from "./ledger"
import { crewErrorText, projectLabel, useCrewAgents, useCrewWakes, useRunWake, useUpdateAgent, useUpdateWake, wakeWhen, type CrewAgent, type CrewWake } from "./queries"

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
    ["Build scope", <>
      {agent.projects.length === 0 && <div>All projects and machines</div>}
      {agent.projects.map((p) => (
        <div key={p.project_key}>
          Only {projectLabel(p.project_key)}{p.machines.length > 0 && <span className="text-(--text2)"> on {p.machines.map(machineName).join(", ")}</span>}
        </div>
      ))}
      {agent.exclude_projects.map((key) => <div key={key}>Excluding {projectLabel(key)}</div>)}
      {agent.exclude_machines.map((nodeId) => <div key={nodeId}>Excluding {machineName(nodeId)}</div>)}
    </>],
    ["Coding agent", [agent.harness ? harnessName(agent.harness) : "Auto", agent.model].filter(Boolean).join(" · ")],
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
    <li className={cn("set-item flex min-h-(--row-h-2) items-center gap-(--s5) py-(--s2)", paused && yours)}>
      {/* Paused is said in the row, with Resume; the state column stays empty. */}
      <span className="set-state">{!paused && (
        <button type="button" role="switch" aria-checked={wake.enabled} aria-label={name}
          className={cn(pick, "min-h-(--ctl) w-8 shrink-0 cursor-pointer text-start text-(length:--t-small) hover:bg-(--press)", !wake.enabled && "text-(--text2)!")}
          onClick={() => updateWake.mutate({ id: wake.id, patch: { enabled: !wake.enabled, rev: wake.rev } })}>{wake.enabled ? "On" : "Off"}</button>
      )}</span>
      <div className="set-label min-w-0 flex-1">
        <p className="text-(length:--t-body) leading-5"><Pending pending={updateWake.isPending}>{wake.name} <span className="text-(--text2)">· {when}</span></Pending></p>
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
        {runWake.isPending && <Working label="Running trigger" since={runWake.submittedAt} />}
      </div>
      <button type="button" aria-label={`Run ${wake.name} now`} className={cn(quiet, "shrink-0")} onClick={() => { if (!runWake.isPending) runWake.mutate(wake.id) }}>Run now</button>
    </li>
  )
}

function MCPAccess({ agent, login }: { agent: CrewAgent; login?: string }) {
  const [adding, setAdding] = useState(false)
  const [loginSince] = useState(Date.now)
  const connections = useQuery(connectionsQuery(useEventsConnected()))
  const machines = useMachines()
  const projects = useMachineQueries(projectsQuery, adding)
  const installed = installedServers(machines.flatMap((machine) => projects.byMachine[machine.id]?.data ?? []))
  const update = useUpdateAgent()
  const client = useQueryClient()
  const outcome = useQuery({
    queryKey: ["crew-mcp-login", login],
    enabled: Boolean(login),
    retry: false,
    staleTime: Infinity,
    queryFn: async ({ signal }) => {
      const id = await waitForSignIn(login ?? "", AbortSignal.any([signal, AbortSignal.timeout(60_000)]))
      await client.invalidateQueries({ queryKey: ["mcp-credentials"] })
      return id
    },
  })
  const remote = (connections.data?.credentials ?? []).filter((connection) => connection.match && (connection.kind === "oauth" || connection.kind === "header"))
  const missing = connections.data ? agent.connectors.filter((id) => !remote.some((connection) => connection.id === id)) : []
  function setAccess(id: string, enabled: boolean) {
    if (update.isPending || agent.pending) return
    const connectors = enabled ? [...agent.connectors, id] : agent.connectors.filter((value) => value !== id)
    update.mutate({ id: agent.id, patch: { rev: agent.rev, connectors } })
  }
  return (
    <Group title="MCP access" action={<Word onClick={() => setAdding(true)}>Connect server</Word>}>
      <p className={meta}>Allow Vault connections in {agent.name}’s Crew chats and builds. Project packages have their own settings.</p>
      {login && outcome.isFetching && <Working label="Finishing MCP sign-in" since={loginSince} />}
      {login && outcome.isSuccess && <p role="status" className={meta}>Connection saved. Turn it on below to grant access.</p>}
      {login && outcome.isError && <p role="alert" className={meta}>Sign-in did not finish. Choose Connect server to try again.</p>}
      {connections.error && <LoadError what="MCP connections" error={connections.error} retry={() => void connections.refetch()} />}
      {connections.isPending && <RowSkeleton className="px-0" />}
      {connections.data && remote.length === 0 && <Row label="No remote connections" />}
      <ul>
        {remote.map((connection) => {
          const enabled = agent.connectors.includes(connection.id)
          const needsLogin = connection.status === "needs_login"
          const name = connection.label || serverName(connection.match)
          return <li key={connection.id}><Row label={name} note={needsLogin ? "Sign-in required" : serverName(connection.match)} lead>
            {needsLogin && <a className={word} href="/settings/connections">Manage sign-in</a>}
            {(enabled || !needsLogin) && <OnOff label={name} on={enabled} busy={update.isPending} onChange={(on) => setAccess(connection.id, on)} />}
          </Row></li>
        })}
        {missing.map((id) => <li key={id}><Row label="Connection unavailable"><Word onClick={() => setAccess(id, false)}>Remove grant</Word></Row></li>)}
      </ul>
      <Sheet open={adding} onOpenChange={setAdding}>
        {adding && <AddConnection callbackURL={connections.data?.callbackURL ?? ""} initialURL="" remote={remote} installed={installed}
          crewReturn={"/agents/crew/" + encodeURIComponent(agent.id)} onDone={() => setAdding(false)} />}
      </Sheet>
    </Group>
  )
}

export function AgentPage({ id, login }: { id: string; login?: string }) {
  const agents = useCrewAgents()
  const { allAgents, isPending } = agents
  const wakeQuery = useCrewWakes()
  const { wakes } = wakeQuery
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
              <Crew seed={agent.seed} traits={agent.traits} size={48} />
              <div className="min-w-0 flex-1">
                <h1 tabIndex={-1} className={hero}><Pending pending={Boolean(agent.pending)}>{agent.name}</Pending></h1>
                <p className="text-(length:--t-body) wrap-anywhere">{agent.job}</p>
              </div>
              {agent.workspace && <Link to="/sessions/project/$machine/$folder" params={{ machine: agent.workspace.node, folder: agent.workspace.path }} className={word}>Packages</Link>}
              {!agent.pending && <Link to="/agents/crew/$id" params={{ id }} search={{ edit: "1" }} className={word}>Edit</Link>}
            </div>
          ) : isPending ? <RowSkeleton lines={2} className="w-full px-0" /> : agents.error ? (
            <p role="alert">Couldn't load agent: {crewErrorText(agents.error)}{traceOf(agents.error) && <> · <code>{traceOf(agents.error)}</code></>}
              {" "}<button type="button" className={word} onClick={() => void agents.refetch()}>Retry</button>
            </p>
          ) : <h1 tabIndex={-1} className={hero}>No such agent</h1>}
        </div>
        {agent && <div className="ledger">
          <Group title="Charter"><Charter agent={agent} machineName={machineName} /></Group>
          {agent.rev > 0 && !agent.retired_at && <MCPAccess agent={agent} login={login} />}
          {(wakeQuery.isPending || (!wakeQuery.data && wakeQuery.error) || own.length > 0) && (
            <Group title="Triggers">
              {wakeQuery.isPending && <RowSkeleton className="px-0" />}
              {!wakeQuery.data && wakeQuery.error && (
                <p role="alert">Couldn't load triggers: {crewErrorText(wakeQuery.error)}{traceOf(wakeQuery.error) && <> · <code>{traceOf(wakeQuery.error)}</code></>}
                  {" "}<button type="button" className={word} onClick={() => void wakeQuery.refetch()}>Retry</button>
                </p>
              )}
              <ul>{own.map((wake) => <TriggerRow key={wake.id} wake={wake} now={now} />)}</ul>
            </Group>
          )}
          <Ledger agent={agent} />
        </div>}
      </div>
    </div>
  )
}
