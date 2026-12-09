import type { PeerReplica, PublicAccess, TailnetNode } from "@/lib/api-types"

export function sharingLabel(enabled: boolean): string {
  return enabled ? "Enabled for allowed Tailscale identities" : "Disabled. Local CLI sessions still work."
}

export function allowListLabel(peers: string[] | null | undefined): string {
  return peers?.length ? peers.join(", ") : "No additional machines or tags"
}

type PublicCheck = { check: string; ok: boolean; detail: string }

export function publicProbeResult(text: string, action: "check" | "enable" | "disable") {
  const checks: PublicCheck[] = []
  let status: PublicAccess | undefined
  let verifiedOrigin: string | undefined
  let failure: string | undefined
  for (const raw of text.split("\n")) {
    if (!raw.trim()) continue
    let line: Record<string, unknown> | null
    try {
      line = JSON.parse(raw)
    } catch {
      failure = "The gateway returned an incomplete HTTPS check."
      break
    }
    if (!line || typeof line !== "object") continue
    if (typeof line.check === "string" && typeof line.ok === "boolean" && typeof line.detail === "string") {
      checks.push({ check: line.check, ok: line.ok, detail: line.detail })
      if (!line.ok) failure ??= "Couldn’t verify HTTPS for this address."
    }
    if (typeof line.error === "string") failure = line.error
    if (typeof line.verified_origin === "string") verifiedOrigin = line.verified_origin
    if (line.public && typeof line.public === "object" && "enabled" in line.public && typeof line.public.enabled === "boolean") {
      status = { ...line.public, enabled: line.public.enabled }
    }
  }
  if (!(action === "check" ? verifiedOrigin : status)) failure ??= "The gateway did not finish checking public access."
  return { checks, status, verifiedOrigin, failure }
}

// Enrollment persists when a machine goes offline.
export function replicationStatus(peer: TailnetNode, replica: PeerReplica | undefined): string {
  if (replica) return `${replica.mesh ? "Enrolled" : "Needs mesh approval"} · ${peer.online ? "online" : "offline"}`
  return peer.online ? "Not enrolled" : "Offline · enrollment unavailable"
}
