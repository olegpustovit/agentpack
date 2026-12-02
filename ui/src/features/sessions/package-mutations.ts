import { api } from "@/lib/api"
import type { Draft, MCPServerInput, PackagePin } from "@/lib/api-types"

// Shapes from internal/gateway/library*.go and internal/registry/drafts.go.
export type PackageDiff = { add: string[]; update: string[]; remove: string[]; mode?: string; preview_digest?: string }

export type DraftReview = {
  draft: Draft
  ready: boolean
  pins_match: boolean
  folder_match: boolean
  reason: string
  diff?: PackageDiff
}

export type DraftInput = {
  item: string
  revision?: string
  node: string
  directory: string
  reason: string
  pack_id?: string
  folder_identity: string
  expected_pins: Record<string, PackagePin>
}

// `machine` is the gateway id ("local" for this gateway). The api helper omits `node` for it.
export function installPackage(machine: string, directory: string, spec: string, restart: boolean, previewDigest?: string) {
  return api<{ installed: boolean }>("/api/packages", {
    machine,
    body: { directory, spec, restart, ...(previewDigest ? { preview_digest: previewDigest } : {}) },
  })
}

export function installMCP(machine: string, directory: string, server: MCPServerInput, restart: boolean) {
  return api<{ installed: boolean }>("/api/mcp/servers", { machine, body: { ...server, directory, restart } })
}

function restoreRevision(machine: string, packId: string, revisionId: string, directory: string, restart: boolean, previewDigest: string) {
  return api<{ restored: boolean }>(
    `/api/library/agentpacks/${encodeURIComponent(packId)}/revisions/${encodeURIComponent(revisionId)}/restore`,
    { machine, body: { directory, restart, preview_digest: previewDigest } },
  )
}

export function reviewDraft(id: string) {
  return api<DraftReview>(`/api/library/drafts/${encodeURIComponent(id)}/review`, { body: {} })
}

export function discardDraft(id: string) {
  return api<{ discarded: boolean }>(`/api/library/drafts/${encodeURIComponent(id)}`, { method: "DELETE" })
}

// Applies a draft through the normal install or restore endpoint, then discards it.
export async function applyDraft(draft: Draft, restart: boolean, previewDigest: string) {
  if (draft.pack_id) {
    if (!draft.revision) throw new Error("This pending restore has no revision. Discard it and save again.")
    await restoreRevision(draft.node, draft.pack_id, draft.revision, draft.directory, restart, previewDigest)
  } else {
    await installPackage(draft.node, draft.directory, draft.item, restart, previewDigest)
  }
  await discardDraft(draft.id)
}
