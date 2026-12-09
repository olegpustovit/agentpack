import { useEffect, useState } from "react"
import { queryOptions } from "@tanstack/react-query"
import { api } from "@/lib/api"
import type { Agentpack, AgentpackWithRevisions, ArtifactItem, Catalog, CatalogItem, CatalogSource, Draft, ExtractedReceipt, MCPServerInput, Package, ProjectArtifacts, ReplicationPeers } from "@/lib/api-types"
import { array, boolean, number, object, optional, string, stringList } from "@/lib/validate"

const FIVE_MINUTES = 5 * 60 * 1000

// A peer older than ?include=revisions ignores it and answers bare agentpacks. Peers update on their own schedule.
function withRevisions(row: AgentpackWithRevisions | Agentpack): AgentpackWithRevisions {
  return "agentpack" in row ? row : { agentpack: row, revisions: [] }
}

export const packagesQuery = (machine: string) =>
  queryOptions({
    queryKey: ["m", machine, "library", "packages"],
    queryFn: () => api<Package[]>("/api/library/packages", { machine }),
    staleTime: FIVE_MINUTES,
  })

export const agentpacksQuery = (machine: string) =>
  queryOptions({
    queryKey: ["m", machine, "library", "agentpacks"],
    queryFn: async () => (await api<(AgentpackWithRevisions | Agentpack)[]>("/api/library/agentpacks?include=revisions", { machine })).map(withRevisions),
    staleTime: FIVE_MINUTES,
  })

// Public sources, read through this gateway only: the server caches them for a day.
// The registry is searched server-side, so typing settles before fetching.
export function useSettled(value: string): string {
  const [settled, setSettled] = useState(value)
  useEffect(() => {
    const timer = setTimeout(() => setSettled(value), 300)
    return () => clearTimeout(timer)
  }, [value])
  return settled
}

function parseCatalogServer(raw: unknown, path: string): MCPServerInput {
  const server = object(raw, path)
  return {
    name: string(server.name, `${path}.name`),
    command: optional(server.command, `${path}.command`, string),
    args: server.args == null ? undefined : stringList(server.args, `${path}.args`),
    cwd: optional(server.cwd, `${path}.cwd`, string),
    url: optional(server.url, `${path}.url`, string),
    type: optional(server.type, `${path}.type`, string),
  }
}

export function parseCatalog(raw: unknown): Catalog {
  const data = object(raw, "catalog")
  const items: CatalogItem[] = (optional(data.items, "catalog.items", array) ?? []).flatMap((entry, index) => {
    const path = `catalog.items[${index}]`
    const item = object(entry, path)
    if (item.kind !== "plugin" && item.kind !== "mcp") return []
    return [{
      kind: item.kind,
      name: string(item.name, `${path}.name`),
      description: optional(item.description, `${path}.description`, string),
      publisher: optional(item.publisher, `${path}.publisher`, string),
      source: optional(item.source, `${path}.source`, string) ?? "",
      spec: optional(item.spec, `${path}.spec`, string),
      library_id: optional(item.library_id, `${path}.library_id`, string),
      revision: optional(item.revision, `${path}.revision`, string),
      commit: optional(item.commit, `${path}.commit`, string),
      command: optional(item.command, `${path}.command`, string),
      server: optional(item.server, `${path}.server`, parseCatalogServer),
      url: optional(item.url, `${path}.url`, string),
    }]
  })
  const sources: CatalogSource[] = (optional(data.sources, "catalog.sources", array) ?? []).map((entry, index) => {
    const path = `catalog.sources[${index}]`
    const source = object(entry, path)
    return {
      name: string(source.name, `${path}.name`),
      count: number(source.count, `${path}.count`),
      error: optional(source.error, `${path}.error`, string),
    }
  })
  return { items, sources }
}

export function parseProjectArtifacts(raw: unknown): ProjectArtifacts {
  const data = object(raw, "artifacts")
  const items: ArtifactItem[] = (optional(data.items, "artifacts.items", array) ?? []).map((entry, index) => {
    const path = `artifacts.items[${index}]`
    const item = object(entry, path)
    if (item.kind !== "skill" && item.kind !== "command" && item.kind !== "agent") {
      throw new Error(`unexpected ${path}.kind in gateway response`)
    }
    return {
      id: string(item.id, `${path}.id`),
      kind: item.kind,
      name: string(item.name, `${path}.name`),
      paths: stringList(item.paths, `${path}.paths`),
      content_hash: optional(item.content_hash, `${path}.content_hash`, string),
      blockers: (optional(item.blockers, `${path}.blockers`, array) ?? []).map((rawBlocker, at) => {
        const bPath = `${path}.blockers[${at}]`
        const blocker = object(rawBlocker, bPath)
        return {
          code: string(blocker.code, `${bPath}.code`),
          path: string(blocker.path, `${bPath}.path`),
          target: optional(blocker.target, `${bPath}.target`, string),
        }
      }),
      duplicates: (optional(item.duplicates, `${path}.duplicates`, array) ?? []).map((rawDup, at) => {
        const dPath = `${path}.duplicates[${at}]`
        const dup = object(rawDup, dPath)
        if (dup.match !== "exact" && dup.match !== "name_collision") {
          throw new Error(`unexpected ${dPath}.match in gateway response`)
        }
        return {
          module: string(dup.module, `${dPath}.module`),
          commit: string(dup.commit, `${dPath}.commit`),
          match: dup.match,
        }
      }),
      saved: (optional(item.saved, `${path}.saved`, array) ?? []).map((rawSaved, at) => {
        const sPath = `${path}.saved[${at}]`
        const saved = object(rawSaved, sPath)
        if (saved.state !== "saved" && saved.state !== "changed") {
          throw new Error(`unexpected ${sPath}.state in gateway response`)
        }
        return {
          id: string(saved.id, `${sPath}.id`),
          name: string(saved.name, `${sPath}.name`),
          revision: string(saved.revision, `${sPath}.revision`),
          state: saved.state,
        }
      }),
    }
  })
  const extracted: ExtractedReceipt[] = (optional(data.extracted, "artifacts.extracted", array) ?? []).map((entry, index) => {
    const path = `artifacts.extracted[${index}]`
    const receipt = object(entry, path)
    return {
      id: string(receipt.id, `${path}.id`),
      module: optional(receipt.module, `${path}.module`, string),
      name: string(receipt.name, `${path}.name`),
      revision: string(receipt.revision, `${path}.revision`),
      paths: stringList(receipt.paths, `${path}.paths`),
      content_hash: optional(receipt.content_hash, `${path}.content_hash`, string) ?? "",
    }
  })
  const extraction = object(data.extraction, "artifacts.extraction")
  const duplicateCheck = optional(data.duplicate_check, "artifacts.duplicate_check", string)
  if (duplicateCheck !== undefined && duplicateCheck !== "incomplete") {
    throw new Error("unexpected artifacts.duplicate_check in gateway response")
  }
  return {
    directory: string(data.directory, "artifacts.directory"),
    items,
    extracted,
    extraction: {
      allowed: boolean(extraction.allowed, "artifacts.extraction.allowed"),
      reason: optional(extraction.reason, "artifacts.extraction.reason", string),
    },
    ...(duplicateCheck ? { duplicate_check: duplicateCheck } : {}),
  }
}

export const catalogQuery = (q: string) =>
  queryOptions({
    queryKey: ["library", "catalog", q],
    queryFn: async ({ signal }): Promise<Catalog> =>
      parseCatalog(await api<unknown>("/api/library/catalog", { query: q ? { q } : undefined, signal: AbortSignal.any([signal, AbortSignal.timeout(15_000)]) })),
    staleTime: 60 * 60 * 1000,
    placeholderData: (previous) => previous,
  })

// What the checkout keeps in .claude/ and .agents/. An older peer answers 404, shown as Needs update.
export const artifactsQuery = (machine: string, directory: string) =>
  queryOptions({
    queryKey: ["m", machine, "artifacts", directory],
    queryFn: async ({ signal }): Promise<ProjectArtifacts> =>
      parseProjectArtifacts(await api<unknown>("/api/projects/artifacts", { machine, query: { directory }, signal })),
    staleTime: FIVE_MINUTES,
    retry: false,
  })

export const draftsQuery = queryOptions({
  queryKey: ["drafts"],
  queryFn: () => api<Draft[]>("/api/library/drafts"),
  staleTime: FIVE_MINUTES,
})

export const replicationQuery = queryOptions({
  queryKey: ["replication"],
  queryFn: () => api<ReplicationPeers>("/api/library/replication/peers"),
  staleTime: FIVE_MINUTES,
})
