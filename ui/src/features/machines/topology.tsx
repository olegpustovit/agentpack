import { useEffect, useState } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { Link } from "@tanstack/react-router"
import { Banner, Pending, RowSkeleton, Working } from "@/components/kit/feedback"
import { useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { ConfirmAlert, ConfirmAlertContent } from "@/components/kit/overlays"
import { useEventsConnected } from "@/features/events/use-events"
import { replicationQuery } from "@/features/sessions/package-queries"
import { useListedSessions } from "@/features/sessions/queries"
import { word } from "@/features/sessions/galley"
import { Word } from "@/features/system/row"
import { Chapter } from "@/features/system/system-page"
import { useGatewayActions } from "@/features/settings/actions"
import { settingsQuery } from "@/features/settings/queries"
import { LOCAL, traceOf } from "@/lib/api"
import type { TailnetNode } from "@/lib/api-types"
import { useNow } from "@/lib/use-now"
import { cn } from "@/lib/utils"
import { machinesToUpdate, nodesQuery, topologyQuery, useAgentpackVersions, useMachines } from "./queries"
import { isUpdateJobActive, restoreUpdateJobs, startUpdateJob, updateJobLabel, useUpdateJob } from "./update-jobs"
import { machinePeers, meshState, type MeshState } from "./topology-model"

// Is everything up and joined: each machine's name and the one phrase about it.
export function MachinesSection() {
  const live = useEventsConnected()
  const queryClient = useQueryClient()
  const topology = useQuery(topologyQuery(live))
  const machines = useMachines()
  const discovery = useQuery(nodesQuery(live, true))
  const discovered = discovery.data ?? []
  const replication = useQuery({ ...replicationQuery, refetchInterval: live ? false : 30_000 }).data
  const settings = useQuery(settingsQuery).data
  const versionOf = useAgentpackVersions()
  const sessions = useListedSessions().sessions
  useEffect(() => restoreUpdateJobs(queryClient), [queryClient])
  const now = useNow(true, 15_000)
  const data = topology.data
  const targets = machinesToUpdate(machines)
  const error = topology.error ?? discovery.error
  const trace = traceOf(error)
  const failure = error && (
    <Banner tone="danger" action={<Word onClick={() => void (topology.error ? topology.refetch() : discovery.refetch())}>Retry</Word>}>
      {`Couldn't ${topology.error ? "load topology" : "discover machines"}: ${error.message}`}{trace && <> · Trace <code>{trace}</code></>}
    </Banner>
  )
  const updateAll = useIntent({
    request: async (targets: typeof machines) => {
      const update = (machine: (typeof machines)[number]) => startUpdateJob(queryClient, {
        machineId: machine.id, machineName: machine.name, targetVersion: versionOf(machine.id).latest ?? "the latest version",
      })
      await Promise.all(targets.filter((machine) => machine.id !== LOCAL).map(update))
      const gateway = targets.find((machine) => machine.id === LOCAL)
      if (gateway) await update(gateway)
    },
    failed: (error, _, retry) => hud.error("Couldn’t update machines.", retry, error),
  })

  if (!data) {
    return (
      <Chapter id="machines" title="Machines">
        {failure ?? <RowSkeleton lines={2} />}
      </Chapter>
    )
  }

  const peers = machinePeers(data.peers, machines.filter((machine) => machine.id !== LOCAL))
  const enrolled = new Map((replication?.peers ?? []).map((peer) => [peer.node, peer] as const))
  const sharing = settings?.sharing_enabled !== false
  const canManage = settings?.can_manage !== false
  const schema = machines.find((machine) => machine.id === LOCAL)?.schema
  // A different schema is why two machines stop syncing; the release check reads it here.
  const schemaOf = (node: TailnetNode) => {
    const theirs = replication?.contacts?.[node.id]?.schema_version ?? node.schema_version
    return theirs && schema && theirs !== schema ? `schema ${theirs}` : undefined
  }
  // Machines on the mesh, then tailnet gateways that could join it.
  const others: TailnetNode[] = [
    ...machines.filter((machine) => machine.id !== LOCAL),
    ...discovered.filter((node) => !machines.some((machine) => machine.id === node.id)),
  ]
  const rows = [
    { node: { id: LOCAL, name: data.self.name, online: true, main: data.self.main } as TailnetNode, mesh: { text: "This machine", glyph: "running" } as MeshState },
    ...others.map((node) => ({
      node,
      mesh: meshState(node, enrolled.get(node.id), replication?.contacts?.[node.id], peers.find((peer) => peer.id === node.id)?.last_seen, sharing, now),
    })),
  ]

  const running = (id: string) => sessions.filter((session) => session.machine === id && session.state.running).length
  return (
    <Chapter id="machines" title="Machines" action={(targets.length > 0 || updateAll.isPending) &&
      <Word onClick={() => { if (!updateAll.isPending) updateAll.mutate(targets) }}>{`Update all (${updateAll.isPending ? updateAll.input?.length : targets.length})`}</Word>
    }>
      {failure}
      {!sharing && <p className="text-(length:--t-meta) text-(--text2)">Turn on Tailscale in Settings to add machines.</p>}
      <div aria-hidden className={cn(table, "mt-(--s5) text-(length:--t-meta) text-(--text2) max-[760px]:hidden")}><span>Name</span><span>Online</span><span>Running</span><span className="max-[760px]:hidden">Version</span></div>
      {discovery.isPending && <RowSkeleton lines={2} />}
      <ul aria-label="Machines">
        {rows.map((row) => (
          <MachineLine key={row.node.id} node={row.node} schema={schemaOf(row.node)} mesh={row.mesh} running={running(row.node.id)} version={versionOf(row.node.id).version}
            enrolled={enrolled.get(row.node.id)?.mesh === true} outdated={versionOf(row.node.id).outdated} canAdd={sharing && canManage} />
        ))}
      </ul>
    </Chapter>
  )
}

const table = "grid min-h-(--row-h) grid-cols-[minmax(0,1fr)_4rem_4.5rem_5rem_8rem] items-center gap-x-(--s5) min-h-(--row-h-2)! max-[760px]:flex max-[760px]:flex-wrap max-[760px]:py-(--s4)"

function MachineLine({ node, schema, mesh, running, version, enrolled, outdated, canAdd }: {
  node: TailnetNode
  schema?: string
  mesh: MeshState
  running: number
  version?: string
  enrolled: boolean
  outdated: boolean
  canAdd: boolean
}) {
  const { enroll } = useGatewayActions()
  const job = useUpdateJob(node.id)
  const active = job && isUpdateJobActive(job)
  const enrolling = enroll.isPending
  const [confirm, setConfirm] = useState(false)
  const local = node.id === LOCAL
  const linked = local || mesh.member
  // Healthy sync is silent; only what needs a look is written.
  const words = [
    local && "This machine",
    node.main && "main",
    !active && outdated && "needs update",
    enrolling && "Added to sync",
    mesh.warn && mesh.text.toLowerCase(),
    schema,
  ].filter(Boolean).join(" · ")
  const name = cn("truncate", !node.online && "text-(--text2)")
  return (
    <li data-context-copy className={cn(table, "text-(length:--t-body)")}>
      <span className="min-w-0 max-[760px]:w-full" title={mesh.detail}>
        {linked
          ? <Link data-context-label="Open machine" data-context-copy-link to="/machines/$machine" params={{ machine: node.id }} className={cn(name, "block font-bold hover:bg-(--press)")}>{node.name}</Link>
          : <span className={cn(name, "block")}>{node.name}</span>}
        {words && <Pending pending={enrolling} className="block truncate text-(length:--t-meta) text-(--text2)">{words}</Pending>}
        {active && <Working label={updateJobLabel(job)} since={job.startedAt} />}
      </span>
      <span className={node.online ? undefined : "text-(--text2)"}>{node.online ? "Online" : "Offline"}</span>
      <span className="tabular-nums">{running || ""}{running ? <span className="min-[761px]:hidden"> running</span> : null}</span>
      <span className="truncate text-(--text2) tabular-nums max-[760px]:hidden">{version}</span>
      <span className="justify-self-end max-[760px]:ms-auto">{!local && !enrolled && !enrolling && canAdd && node.online && <button type="button" className={word} aria-label={`${mesh.member ? "Approve" : "Add to sync"} ${node.name}`} onClick={() => setConfirm(true)}>{mesh.member ? "Approve" : "Add to sync"}</button>}</span>
      <ConfirmAlert open={confirm} onOpenChange={setConfirm}>
        {confirm && <ConfirmAlertContent
          title={`Add ${node.name} to this mesh?`}
          description={`${node.name} gets shared accounts and password hashes, chat history, limits, Library data and MCP logins. Add this machine on ${node.name} too to start syncing.`}
          destructiveLabel="Add"
          destructive={false}
          onConfirm={() => { setConfirm(false); enroll.mutate(node) }}
        />}
      </ConfirmAlert>
    </li>
  )
}
