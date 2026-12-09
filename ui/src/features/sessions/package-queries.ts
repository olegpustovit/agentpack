import { useEffect, useState } from "react"
import { queryOptions } from "@tanstack/react-query"
import { api } from "@/lib/api"
import type { Agentpack, AgentpackWithRevisions, Catalog, Draft, Package, ProjectArtifacts, ReplicationPeers } from "@/lib/api-types"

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

export const catalogQuery = (q: string) =>
  queryOptions({
    queryKey: ["library", "catalog", q],
    queryFn: async ({ signal }): Promise<Catalog> => {
      const value = await api<Partial<Catalog> | undefined>("/api/library/catalog", { query: q ? { q } : undefined, signal: AbortSignal.any([signal, AbortSignal.timeout(15_000)]) })
      const items = Array.isArray(value?.items) ? value.items.filter((item) => typeof item?.name === "string" && (item.kind === "plugin" || item.kind === "mcp")) : []
      return { items, sources: Array.isArray(value?.sources) ? value.sources : [] }
    },
    staleTime: 60 * 60 * 1000,
    placeholderData: (previous) => previous,
  })

// What the checkout keeps in .claude/ and .agents/. An older peer answers 404 and the page shows nothing.
export const artifactsQuery = (machine: string, directory: string) =>
  queryOptions({
    queryKey: ["m", machine, "artifacts", directory],
    queryFn: async (): Promise<ProjectArtifacts> => {
      const value = await api<Partial<ProjectArtifacts> | undefined>("/api/projects/artifacts", { machine, query: { directory } })
      const items = Array.isArray(value?.items) ? value.items.filter((item) => typeof item?.id === "string")
        .map((item) => ({ ...item, paths: item.paths ?? [], blockers: item.blockers ?? [], duplicates: item.duplicates ?? [], saved: item.saved ?? [] })) : []
      return { directory, items, extracted: Array.isArray(value?.extracted) ? value.extracted : [], extraction: { allowed: value?.extraction?.allowed === true } }
    },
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
