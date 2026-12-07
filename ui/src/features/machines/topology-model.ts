import type { PeerReplica, ReplicationPeers, TailnetNode, TopologyPeer } from "@/lib/api-types"
import { relativeTime } from "@/lib/format"

// The topology shows the same machines as the sidebar, with the same online state; the tailnet adds OS and path.
export function machinePeers(peers: TopologyPeer[], machines: { id: string; name: string; online: boolean }[]): TopologyPeer[] {
  return machines.map((machine) => {
    const peer = peers.find((candidate) => candidate.id === machine.id) ?? { id: machine.id, name: machine.name, os: "", state: "", connection: "", relay: "", sessions: 0 }
    return { ...peer, name: machine.name, state: machine.online ? "reachable" : "offline" }
  })
}

export type MeshState = { text: string; glyph: "running" | "idle" | "offline" | "stopped" | "needsYou" | "needsUpdate"; warn?: boolean; detail?: string; member?: boolean }

// One line for a machine's place in the mesh: whether it syncs, and the one thing to do when it doesn't.
export function meshState(node: TailnetNode, replica: PeerReplica | undefined, contact: ReplicationPeers["contacts"][string] | undefined, lastSeen: string | undefined, sharing: boolean, now: number): MeshState {
  const age = (at: string) => relativeTime(new Date(at), Math.max(now, Date.parse(at)))
  if (!replica) return { text: node.online ? "Not in mesh" : "Not in mesh · offline", glyph: node.online ? "stopped" : "offline" }
  if (contact?.needs_trust || replica.mesh === false) {
    return { text: replica.mesh ? `Add this machine on ${node.name} to sync` : "Waiting for your approval", glyph: "needsYou", warn: true, member: true }
  }
  if (contact?.needs_update || node.needs_update) return { text: "Needs update to sync", glyph: "needsUpdate", warn: true, member: true }
  const seen = lastSeen ?? contact?.at
  if (!node.online) return { text: seen ? `Offline · last seen ${age(seen)}` : "Offline", glyph: "offline", member: true }
  const lag = contact?.lag ?? 0
  const behind = lag > 0 ? `${lag} ${lag === 1 ? "batch" : "batches"} behind` : ""
  if (contact?.error) return { text: behind ? `Sync failed · ${behind}` : "Sync failed", glyph: "needsYou", warn: true, detail: contact.error, member: true }
  const stale = !sharing || contact?.reachable === false || (!!contact?.at && now - Date.parse(contact.at) > 90_000)
  if (!stale && behind) return { text: behind, glyph: "idle", member: true }
  const synced = contact?.last_sync
  if (synced) return { text: `${stale ? "Last synced" : "Synced"} ${age(synced)}`, glyph: stale ? "idle" : "running", member: true }
  return { text: "Not synced yet", glyph: "idle", member: true }
}
