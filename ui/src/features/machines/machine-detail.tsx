import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { Button } from "@/components/ui/button"
import { Empty, RowSkeleton } from "@/components/kit/feedback"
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
import { api, LOCAL, routeMissing } from "@/lib/api"
import { harnessName, plural, relativeTime } from "@/lib/format"
import { hud } from "@/lib/hud"
import { WorktreesSection } from "./worktrees-section"
import { compareAgentpackVersions, identityQuery, machineInfoQuery, machineUpdateQuery, topologyQuery, useAgentpackVersions, useDiscovering, useMachines, useReplicatedQueries, type Machine, type MachineAgent } from "./queries"
import { dismissUpdateJob, isUpdateJobActive, startUpdateJob, updateJobLabel, useUpdateJob } from "./update-jobs"

export function formatBytes(bytes: number): string {
  const gb = bytes / 1024 ** 3
  return gb >= 10 ? `${Math.round(gb)} GB` : `${gb.toFixed(1)} GB`
}

export function MachineDetail({ id }: { id: string }) {
  const machines = useMachines()
  const discovering = useDiscovering()
  const identityPending = useQuery(identityQuery).isPending
  const machine = machines.find((item) => item.id === id)
  if (!machine) {
    if (discovering || identityPending) {
      return (
        <div className="p-(--s6)">
          <p className="mb-(--s3) text-(length:--fs-sm) text-(--fg2)">{`Looking for ${id}…`}</p>
          <RowSkeleton lines={2} />
        </div>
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
  const info = useQuery({ ...machineInfoQuery(machine.id), enabled: machine.online })
  const topology = useQuery({ ...topologyQuery(live), enabled: machine.id !== LOCAL })
  const versionOf = useAgentpackVersions()
  const updateJob = useUpdateJob(machine.id)
  const updateStatus = useQuery({ ...machineUpdateQuery(machine.id), enabled: machine.online && !isUpdateJobActive(updateJob) })
  // Offline machines are disabled, so these return the last known rows from the cache.
  const sessions = useReplicatedQueries(sessionsQuery).byMachine[machine.id]?.data ?? []
  const checkAgents = useMutation({
    mutationFn: () => Promise.all([
      queryClient.fetchQuery({ ...agentsQuery(machine.id, true), staleTime: 0, retry: false }),
      queryClient.fetchQuery({ ...machineInfoQuery(machine.id, true), staleTime: 0, retry: false }),
    ]),
    onSuccess: ([accounts, machineInfo]) => {
      queryClient.setQueryData(agentsQuery(machine.id).queryKey, accounts)
      queryClient.setQueryData(machineInfoQuery(machine.id).queryKey, machineInfo)
    },
    onError: (error) => hud.error(`Couldn't check CLIs on ${machine.name}: ${error.message}`),
  })

  const known = versionOf(machine.id)
  const latest = known.latest
  const version = info.data?.version ?? known.version
  const outdated = !!version && !!latest && compareAgentpackVersions(version, latest) < 0
  const needsUpdate = machine.needsUpdate || (machine.id !== LOCAL && routeMissing(info.error))
  const updating = isUpdateJobActive(updateJob) || updateStatus.data?.state === "running"

  const update = useMutation({
    mutationFn: () => api<{ started: boolean; version?: string }>("/api/node/update", { machine: machine.id, method: "POST" }),
    onSuccess: (result) => {
      const target = result.version ?? latest ?? "the latest version"
      hud.success(`Updating ${machine.name} to ${target}`)
      startUpdateJob(queryClient, {
        machineId: machine.id,
        machineName: machine.name,
        targetVersion: target,
      })
    },
    onError: (error) => hud.error(`Couldn't update ${machine.name}: ${error.message}`),
  })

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
  const canUpdate = (outdated || needsUpdate || updating || failed || updateJob?.phase === "timed_out") && machine.online

  return (
    <div className="h-full min-h-0 overflow-y-auto">
      <div className="page">
        <h1 tabIndex={-1} className="page-title">{machine.name}</h1>
        <div aria-live="polite" className="text-(length:--t-body)">
          {updateJob && isUpdateJobActive(updateJob) && <p>{`Updating to ${updateJob.targetVersion} · ${updateJobLabel(updateJob)}`}</p>}
          {updateJob?.phase === "verified" && <p className="flex items-center gap-(--s4)">{`Now running ${updateJob.targetVersion}.`}<Word onClick={() => dismissUpdateJob(machine.id)}>Dismiss</Word></p>}
          {updateJob?.phase === "timed_out" && <p>No new version reported yet. <Link to="/system" hash="problems" className="underline">Problems</Link></p>}
          {failed && <p className="text-(--danger)">{`Couldn't update: ${updateJob?.error || updateStatus.data?.error || "Update failed"}`}</p>}
          {info.error && !needsUpdate && <p className="text-(--danger)">{`Couldn't read details: ${info.error.message}`}</p>}
          {lowDisk ? <p className="font-semibold">{`Disk almost full: ${formatBytes(info.data!.disk_free ?? 0)} free`}</p> : null}
        </div>
        {canUpdate && <Button variant="primary" className="my-(--s3)" disabled={updating || update.isPending} onClick={() => update.mutate()}>{updating || update.isPending ? "Updating…" : latest ? `Update to ${latest}` : "Update"}</Button>}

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
            {info.data?.os === "darwin" && machine.online && <Row label="CLI accounts"><Word disabled={checkAgents.isPending} onClick={() => checkAgents.mutate()}>{checkAgents.isPending ? "Checking…" : "Check"}</Word></Row>}
            {!local && enrolled && canManage && machine.online && <Row label="Sync"><Word disabled={sync.isPending} onClick={() => sync.mutate(node)}>Sync now</Word></Row>}
            {!local && enrolled && canManage && <Row label="Mesh"><Word className="text-(--danger)" onClick={() => setConfirm("remove")}>Remove…</Word></Row>}
            {local && canManage && settings?.running && <>
              <Row label="Running chats"><Word className="text-(--danger)" onClick={() => setConfirm("agents")}>Stop all…</Word></Row>
              <Row label="Gateway"><Word className="text-(--danger)" onClick={() => setConfirm("gateway")}>Stop…</Word></Row>
            </>}
            <WorktreesSection machine={machine.id} online={machine.online} settings />
          </section>
          <section aria-label="CLIs on this machine" className="min-w-0">
            <h2 className={cn(groupLabel, "pt-(--s8)")}>CLIs</h2>
            {info.data && <Agents machine={machine} agents={info.data.agents} />}
          </section>
        </div>
        <ConfirmAlert open={confirm !== null} onOpenChange={(open) => !open && setConfirm(null)}>
          {confirm && <ConfirmAlertContent {...confirms[confirm]} onConfirm={() => {
            setConfirm(null)
            if (confirm === "agents") stopAgents.mutate()
            else if (confirm === "gateway") stopGateway.mutate()
            else remove.mutate(node)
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
  const signOut = useMutation({
    mutationFn: (harness: string) => api(`/api/agents/${encodeURIComponent(harness)}/logout`, { machine: machine.id, method: "POST" }),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: agentsQuery(machine.id).queryKey })
    },
    onError: (error, harness) => hud.error(`Couldn't sign ${harnessName(harness)} out on ${machine.name}: ${routeMissing(error) ? "needs an update" : error.message}`, routeMissing(error) ? undefined : () => signOut.mutate(harness)),
  })
  const signingInAccount = accounts?.find((account) => account.harness === signingIn)
  return (
    <>
      <ul aria-label="CLIs">
        {agents.filter((agent) => agent.installed).map((agent) => {
          const account = accounts?.find((item) => item.harness === agent.harness)
          const signedOut = account?.installed && !account.signedIn && !account.checkRequired
          const name = harnessName(agent.harness)
          return (
            <li key={agent.harness}>
              <Row label={name}>
                <Value>{[agent.version, account?.signedIn ? account.label : account?.checkRequired ? "unchecked" : signedOut ? "signed out" : undefined].filter(Boolean).join(" · ")}</Value>
                {signedOut && account.methods.length > 0 && <Word aria-label={`Sign in to ${name}`} onClick={() => setSigningIn(agent.harness)}>Sign in</Word>}
                {account?.signedIn && account.signOut && <Word aria-label={`Sign out of ${name}`} disabled={signOut.isPending && signOut.variables === agent.harness} onClick={() => setSigningOut(agent.harness)}>Sign out…</Word>}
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
