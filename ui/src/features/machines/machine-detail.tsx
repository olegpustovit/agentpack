import { useEffect, useState } from "react"
import { useMutationState, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { Button } from "@/components/ui/button"
import { Banner, Empty, Pending, RowSkeleton, Working } from "@/components/kit/feedback"
import { ConfirmAlert, ConfirmAlertContent, Sheet, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { useEventsConnected } from "@/features/events/use-events"
import { agentsQuery, signOutConfirm } from "@/features/agents/queries"
import { SignIn } from "@/features/agents/sign-in"
import { sessionsQuery } from "@/features/sessions/queries"
import { replicationQuery } from "@/features/sessions/package-queries"
import { useGatewayActions } from "@/features/settings/actions"
import { settingsQuery } from "@/features/settings/queries"
import { Row, Word } from "@/features/system/row"
import { label as groupLabel, value as linked } from "@/features/sessions/galley"
import { cn } from "@/lib/utils"
import type { TailnetNode } from "@/lib/api-types"
import { api, LOCAL, routeMissing, traceOf } from "@/lib/api"
import { harnessName, plural, relativeTime } from "@/lib/format"
import { hud } from "@/lib/hud"
import { useIntent } from "@/lib/intent"
import { WorktreesSection } from "./worktrees-section"
import { compareAgentpackVersions, identityQuery, machineInfoQuery, machineUpdateQuery, nodesQuery, topologyQuery, useAgentpackVersions, useMachines, useReplicatedQueries, type Machine, type MachineAgent } from "./queries"
import { isUpdateJobActive, restoreUpdateJobs, startUpdateJob, updateJobLabel, useUpdateJob } from "./update-jobs"

export function formatBytes(bytes: number): string {
  const gb = bytes / 1024 ** 3
  return gb >= 10 ? `${Math.round(gb)} GB` : `${gb.toFixed(1)} GB`
}

export function MachineDetail({ id }: { id: string }) {
  const machines = useMachines()
  const live = useEventsConnected()
  const nodes = useQuery(nodesQuery(live))
  const identity = useQuery(identityQuery)
  const machine = machines.find((item) => item.id === id)
  if (!machine) {
    if (nodes.isPending || identity.isPending) {
      return (
        <div className="p-(--s6)">
          <RowSkeleton lines={2} />
        </div>
      )
    }
    const error = nodes.error ?? identity.error
    if (error) {
      const trace = traceOf(error)
      return (
        <Banner tone="danger" action={<Button size="sm" variant="ghost" onClick={() => void (nodes.error ? nodes.refetch() : identity.refetch())}>Retry</Button>}>
          {`Couldn't find ${id}: ${error.message}`}{trace && <> · Trace <code>{trace}</code></>}
        </Banner>
      )
    }
    return (
      <Empty title="Not on this mesh">
        <p>{`${id} isn't on this mesh.`}</p>
        <p className="mt-(--s3)">
          <Link to="/system" hash="machines" className="underline">Machines</Link>
        </p>
      </Empty>
    )
  }
  return <MachineView machine={machine} />
}

function MachineView({ machine }: { machine: Machine }) {
  const live = useEventsConnected()
  const queryClient = useQueryClient()
  useEffect(() => restoreUpdateJobs(queryClient), [queryClient])
  const info = useQuery({ ...machineInfoQuery(machine.id), enabled: machine.online })
  const topology = useQuery({ ...topologyQuery(live), enabled: machine.id !== LOCAL })
  const versionOf = useAgentpackVersions()
  const updateJob = useUpdateJob(machine.id)
  const updateStatus = useQuery({ ...machineUpdateQuery(machine.id), enabled: machine.online && !isUpdateJobActive(updateJob) })
  // Offline machines are disabled, so these return the last known rows from the cache.
  const sessions = useReplicatedQueries(sessionsQuery).byMachine[machine.id]?.data ?? []
  const checkAgents = useIntent({
    request: () => Promise.all([
      queryClient.fetchQuery({ ...agentsQuery(machine.id, true), staleTime: 0, retry: false }),
      queryClient.fetchQuery({ ...machineInfoQuery(machine.id, true), staleTime: 0, retry: false }),
    ]),
    accepted: ([accounts, machineInfo]) => {
      queryClient.setQueryData(agentsQuery(machine.id).queryKey, accounts)
      queryClient.setQueryData(machineInfoQuery(machine.id).queryKey, machineInfo)
    },
    failed: (error, _, retry) => hud.error(`Couldn't check CLIs on ${machine.name}: ${error.message}`, retry, error),
  })

  const known = versionOf(machine.id)
  const latest = known.latest
  const version = info.data?.version ?? known.version
  const outdated = !!version && !!latest && compareAgentpackVersions(version, latest) < 0
  const needsUpdate = machine.needsUpdate || (machine.id !== LOCAL && routeMissing(info.error))
  const activeJob = updateJob && isUpdateJobActive(updateJob) ? updateJob : undefined
  const externallyUpdating = updateStatus.data?.state === "running"
  const updating = Boolean(activeJob) || externallyUpdating
  const [observedAt, setObservedAt] = useState<number>()
  if (externallyUpdating && observedAt === undefined) setObservedAt(updateStatus.dataUpdatedAt)
  else if (!externallyUpdating && observedAt !== undefined) setObservedAt(undefined)

  const targetVersion = latest ?? "the latest version"
  const update = () => void startUpdateJob(queryClient, { machineId: machine.id, machineName: machine.name, targetVersion })
  const detailsTrace = traceOf(info.error)

  const peer = topology.data?.peers.find((item) => item.id === machine.id)
  const running = sessions.filter((session) => session.state.running && !session.archived_at && !session.ended_at).length
  const settings = useQuery(settingsQuery).data
  const replication = useQuery({ ...replicationQuery, enabled: machine.id !== LOCAL }).data
  const { sync, remove, stopAgents, stopGateway } = useGatewayActions()
  const [confirm, setConfirm] = useState<"agents" | "gateway" | "remove" | null>(null)
  const local = machine.id === LOCAL
  const canManage = settings?.can_manage !== false
  const enrolled = replication?.peers.find((item) => item.node === machine.id)?.mesh === true
  const node = { id: machine.id, name: machine.name, online: machine.online } as TailnetNode
  const confirms = {
    agents: { title: `Stop all chats on ${machine.name}?`, description: `${plural(running, "running session")} on ${machine.name} may stop, including in-progress turns. Shells and chats owned by another device keep running.`, destructiveLabel: "Stop all chats" },
    gateway: { title: `Stop the gateway on ${machine.name}?`, description: `Browser access to ${machine.name} disconnects. ${plural(running, "running session")} keep running in the CLI. Run ap gateway start on ${machine.name} to reconnect.`, destructiveLabel: "Stop gateway" },
    remove: { title: `Remove ${machine.name} from the mesh?`, description: `Stops syncing with ${machine.name}. Both machines keep what they already have, including MCP logins: sign out of OAuth logins in Vault and rotate other credentials at their providers.`, destructiveLabel: "Remove" },
  }
  const state = [
    machine.online ? "Online" : peer?.last_seen ? `Offline · last seen ${relativeTime(new Date(peer.last_seen))}` : "Offline",
    local && "this machine",
    (needsUpdate || outdated) && "needs update",
  ].filter(Boolean).join(" · ")
  const lowDisk = info.data?.disk_total && (info.data.disk_free ?? 0) / info.data.disk_total < 0.1
  const failed = updateJob?.phase === "failed" || (!updateJob && updateStatus.data?.state === "failed")
  const canUpdate = (outdated || needsUpdate) && !updating && !failed && updateJob?.phase !== "timed_out" && machine.online

  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <div className="page">
        <h1 tabIndex={-1} className="page-title">{machine.name}</h1>
        <div aria-live="polite" className="text-(length:--t-body)">
          {updating && <Working label={!machine.online ? "Reconnecting" : activeJob ? updateJobLabel(activeJob) : updateStatus.data?.phase === "restarting" ? "Restarting" : "Downloading"} since={activeJob?.startedAt ?? observedAt} />}
          {updateJob?.phase === "timed_out" && <Banner tone="warn" action={<Word disabled={!machine.online} onClick={update}>Retry</Word>}>No new version reported yet. <Link to="/system" hash="problems" className="underline">Problems</Link>{updateJob.trace && <> · Trace <code>{updateJob.trace}</code></>}</Banner>}
          {failed && <Banner tone="danger" action={<Word disabled={!machine.online} onClick={update}>Retry</Word>}>{`Couldn't update: ${updateJob?.error || updateStatus.data?.error || "Update failed"}`}{updateJob?.trace && <> · Trace <code>{updateJob.trace}</code></>}</Banner>}
          {info.error && !needsUpdate && !updating && <Banner tone="danger" action={<Word onClick={() => void info.refetch()}>Retry</Word>}>{`Couldn't read details: ${info.error.message}`}{detailsTrace && <> · Trace <code>{detailsTrace}</code></>}</Banner>}
          {lowDisk ? <p className="font-semibold">{`Disk almost full: ${formatBytes(info.data!.disk_free ?? 0)} free`}</p> : null}
        </div>
        {canUpdate && <Button variant="primary" className="my-(--s3)" onClick={update}>{latest ? `Update to ${latest}` : "Update"}</Button>}

        <div className="mt-(--s5)">
          <section aria-label="This machine" className="min-w-0">
            <Row label="State"><Value>{state}</Value></Row>
            <Row label="Running">
              {running > 0
                ? <Link to="/sessions" search={{ on: machine.id }} className={cn("inline-flex min-h-(--ctl) items-center text-(length:--t-body) hover:bg-(--press)", linked)}>{`${running} running`}</Link>
                : <Value>None</Value>}
            </Row>
            {info.data && <Row label="System"><Value>{[`${info.data.os} ${info.data.arch}`, plural(info.data.cores, "core"), info.data.memory && formatBytes(info.data.memory)].filter(Boolean).join(" · ")}</Value></Row>}
            {info.data?.disk_total ? <Row label="Disk"><Value>{`${formatBytes(info.data.disk_free ?? 0)} free of ${formatBytes(info.data.disk_total)}`}</Value></Row> : null}
            {version && <Row label="agentpack"><Value>{[version, outdated && `${latest} available`, !local && peer?.connection].filter(Boolean).join(" · ")}</Value></Row>}
            {info.data?.os === "darwin" && machine.online && <Row label="CLI accounts"><Pending pending={checkAgents.isPending}><Word onClick={() => { if (!checkAgents.isPending) checkAgents.mutate(undefined) }}>Check</Word></Pending></Row>}
            {!local && enrolled && canManage && machine.online && <Row label="Sync"><Pending pending={sync.isPending}><Word onClick={() => { if (!sync.isPending) sync.mutate(node) }}>Sync now</Word></Pending></Row>}
            {!local && enrolled && canManage && <Row label="Mesh"><Pending pending={remove.isPending}>{remove.isPending ? "Removed" : <Word className="text-(--danger)" onClick={() => setConfirm("remove")}>Remove…</Word>}</Pending></Row>}
            {local && canManage && settings?.running && <>
              <Row label="Running chats"><Pending pending={stopAgents.isPending}><Word className="text-(--danger)" onClick={() => setConfirm("agents")}>Stop all…</Word></Pending></Row>
              <Row label="Gateway"><Pending pending={stopGateway.isPending}><Word className="text-(--danger)" onClick={() => setConfirm("gateway")}>Stop…</Word></Pending></Row>
            </>}
            <WorktreesSection machine={machine.id} online={machine.online} settings />
          </section>
          <section aria-label="CLIs on this machine" className="min-w-0">
            <h2 className={cn(groupLabel, "pt-(--s8)")}>CLIs</h2>
            {machine.online && info.isPending && <RowSkeleton lines={2} />}{info.data && <Agents machine={machine} agents={info.data.agents} />}
          </section>
        </div>
        <ConfirmAlert open={confirm !== null} onOpenChange={(open) => !open && setConfirm(null)}>
          {confirm && <ConfirmAlertContent {...confirms[confirm]} onConfirm={() => {
            setConfirm(null)
            if (confirm === "agents" && !stopAgents.isPending) stopAgents.mutate(undefined)
            if (confirm === "gateway" && !stopGateway.isPending) stopGateway.mutate(undefined)
            if (confirm === "remove" && !remove.isPending) remove.mutate(node)
          }} />}
        </ConfirmAlert>
      </div>
    </div>
  )
}

const Value = ({ children }: { children: React.ReactNode }) => <span className="text-(length:--t-body) text-(--text2)">{children}</span>

function Agents({ machine, agents }: { machine: Machine; agents: MachineAgent[] }) {
  // A peer without /api/agents falls back to what its limit probes imply.
  const queryClient = useQueryClient()
  const accounts = useQuery({ ...agentsQuery(machine.id), enabled: machine.online }).data
  const [signingIn, setSigningIn] = useState<string>()
  const [signingOut, setSigningOut] = useState<string>()
  const signOutScope = { id: `machine-agent-signout:${machine.id}` }
  const signOut = useIntent({
    scope: signOutScope,
    request: (harness: string) => api(`/api/agents/${encodeURIComponent(harness)}/logout`, { machine: machine.id, method: "POST" }),
    accepted: () => queryClient.invalidateQueries({ queryKey: agentsQuery(machine.id).queryKey, exact: true, refetchType: "all" }),
    failed: (error, harness, retry) => hud.error(`Couldn't sign ${harnessName(harness)} out on ${machine.name}: ${routeMissing(error) ? "needs an update" : error.message}`, routeMissing(error) ? undefined : retry, error),
  })
  const signOutPending = useMutationState({
    filters: { status: "pending", predicate: (mutation) => mutation.options.scope?.id === signOutScope.id },
    select: (mutation) => (mutation.state.variables as { input: string }).input,
  })
  const signingInAccount = accounts?.find((account) => account.harness === signingIn)
  return (
    <>
      <ul aria-label="CLIs">
        {agents.filter((agent) => agent.installed).map((agent) => {
          const account = accounts?.find((item) => item.harness === agent.harness)
          const pending = signOutPending.includes(agent.harness)
          const signedOut = account?.installed && (!account.signedIn || pending) && !account.checkRequired
          const name = harnessName(agent.harness)
          return (
            <li key={agent.harness}>
              <Row label={name}>
                <Pending pending={pending}><Value>{[agent.version, signedOut ? "signed out" : account?.signedIn ? account.label : account?.checkRequired ? "unchecked" : undefined].filter(Boolean).join(" · ")}</Value></Pending>
                {signedOut && account.methods.length > 0 && <Word aria-label={`Sign in to ${name}`} onClick={() => setSigningIn(agent.harness)}>Sign in</Word>}
                {account?.signedIn && !pending && account.signOut && <Word aria-label={`Sign out of ${name}`} onClick={() => setSigningOut(agent.harness)}>Sign out…</Word>}
              </Row>
            </li>
          )
        })}
      </ul>
      {agents.some((agent) => !agent.installed) && <p className="mt-(--s3) text-(length:--t-meta) text-(--text2)">{`Not installed: ${agents.filter((agent) => !agent.installed).map((agent) => harnessName(agent.harness)).join(", ")}`}</p>}
      <ConfirmAlert open={signingOut !== undefined} onOpenChange={(open) => { if (!open) setSigningOut(undefined) }}>
        {signingOut && (
          <ConfirmAlertContent
            {...signOutConfirm(harnessName(signingOut), machine.name)}
            destructiveLabel="Sign out"
            onConfirm={() => {
              const harness = signingOut
              setSigningOut(undefined)
              signOut.mutate(harness)
            }}
          />
        )}
      </ConfirmAlert>
      <Sheet open={signingIn !== undefined} onOpenChange={(open) => !open && setSigningIn(undefined)}>
        {signingIn && (
          <SheetContent>
            <SheetTitle>Sign in to {harnessName(signingIn)}</SheetTitle>
            <SheetDescription>{`Starts on ${machine.name}. ${harnessName(signingIn)} sign-ins are shared with every enrolled machine. Sign-in links expire if not completed in time.`}</SheetDescription>
            <SignIn machine={machine.id} machineName={machine.name} harness={signingIn} methods={signingInAccount?.methods ?? []} />
          </SheetContent>
        )}
      </Sheet>
    </>
  )
}
