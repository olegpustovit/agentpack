import { infiniteQueryOptions, queryOptions, useInfiniteQuery } from "@tanstack/react-query"
import { array, boolean, number, object, optional, string } from "@/lib/validate"
import { api, ApiError, LOCAL, routeMissing } from "@/lib/api"
import type { ProjectCheckout, ProjectPack, ProjectRow, SessionInfo } from "@/lib/api-types"
import { useMachines, useReplicatedQueries } from "@/features/machines/queries"
import { useEventsConnected } from "@/features/events/use-events"
import type { ListedSession } from "./group"

export function parsePack(raw: unknown): ProjectPack {
  const pack = object(raw, "project pack")
  const { location, state } = pack
  if (location !== "none" && location !== "repo" && location !== "agentpack") throw new Error("unexpected pack location in gateway response")
  if (state !== "none" && state !== "ejected" && state !== "folded" && state !== "conflict" && state !== "missing_here") throw new Error("unexpected pack state in gateway response")
  return {
    location, state,
    agentpack_id: optional(pack.agentpack_id, "pack agentpack ID", string),
    definition_root: optional(pack.definition_root, "pack definition root", string),
    heads: optional(pack.heads, "pack heads", array)?.map((head) => string(head, "pack head")),
    preview_digest: optional(pack.preview_digest, "pack preview digest", string),
    added: optional(pack.added, "pack added count", number),
    changed: optional(pack.changed, "pack changed count", number),
    removed: optional(pack.removed, "pack removed count", number),
  }
}

function parseCheckout(raw: unknown): ProjectCheckout {
  const checkout = object(raw, "checkout")
  const { kind } = checkout
  if (kind !== "main" && kind !== "clone" && kind !== "worktree") throw new Error("unexpected checkout kind in gateway response")
  return {
    kind,
    directory: string(checkout.directory, "checkout directory"),
    agentpack_worktree: optional(checkout.agentpack_worktree, "checkout agentpack worktree", boolean),
    branch: optional(checkout.branch, "checkout branch", string),
    dirty: optional(checkout.dirty, "checkout dirty count", number),
    sessions: optional(checkout.sessions, "checkout session count", number),
    main: optional(checkout.main, "checkout main directory", string),
  }
}

// Go sends a nil slice as null, and a peer may predate a field. Unknown fields pass through.
function parseProjects(raw: unknown): ProjectRow[] {
  return array(raw, "projects").map((item, index) => {
    const row = object(item, `projects[${index}]`)
    const list = (key: string) => (optional(row[key], `projects[${index}].${key}`, array) ?? []).map((entry, at) => object(entry, `projects[${index}].${key}[${at}]`))
    return {
      ...row,
      directory: string(row.directory, `projects[${index}].directory`),
      key: optional(row.key, "project key", string),
      pack: optional(row.pack, "project pack", (raw) => {
        const pack = object(raw, "project pack")
        // Deferred and discovered projects can carry the gateway's zero-value pack.
        return pack.location === "" && pack.state === "" ? undefined : parsePack(pack)
      }),
      checkouts: optional(row.checkouts, "project checkouts", array)?.map(parseCheckout),
      name: typeof row.name === "string" ? row.name : "",
      available: typeof row.available === "boolean" ? row.available : false,
      launches: list("launches"),
      packages: list("packages"),
      mcp: list("mcp"),
      modes: list("modes"),
    } as ProjectRow
  })
}

// Sessions started before project keys were recorded carry only the origin, which is the key (network.projectKey).
function sessionWithProjectKey(row: SessionInfo): SessionInfo {
  const key = optional(row.project_key, "session project key", string) || optional(row.project_origin, "session project origin", string)
  return key === row.project_key ? row : { ...row, project_key: key }
}

// A start shows a provisional row until the list reports the session. An accepted start whose
// row never replicates (a peer gone quiet, a session that ended at once) stops showing after this.
const PROVISIONAL_REPLICA_MS = 2 * 60 * 1000
const sessionsKey = ["m", LOCAL, "sessions"]
export const projectHistoryKey = [...sessionsKey, "project"]

export function mergeProvisional(current: SessionInfo[] | undefined, rows: SessionInfo[], now = Date.now()): SessionInfo[] {
  const ids = new Set(rows.map((row) => row.id))
  const kept = (current ?? []).filter((row) =>
    row.provisionalStart && !ids.has(row.id) &&
    (row.provisionalStart === "claim" || now - Date.parse(row.started_at ?? "") < PROVISIONAL_REPLICA_MS))
  return [...kept, ...rows]
}

export const sessionsQuery = (live: boolean) =>
  queryOptions({
    queryKey: sessionsKey,
    queryFn: async ({ client, queryKey }): Promise<SessionInfo[]> => {
      const rows = (await api<SessionInfo[] | null>("/api/sessions")) ?? []
      return mergeProvisional(client.getQueryData<SessionInfo[]>(queryKey), rows.map(sessionWithProjectKey))
    },
    staleTime: 15 * 1000,
    // Events cover changes; polling covers only a dropped stream.
    refetchInterval: live ? false : 15 * 1000,
  })

export const sessionHistoryKey = [...sessionsKey, "history"]

export const sessionHistoryQuery = (live: boolean) =>
  infiniteQueryOptions({
    queryKey: sessionHistoryKey,
    initialPageParam: "",
    queryFn: async ({ pageParam, signal }) => {
      const raw = await api<unknown>("/api/sessions", {
        query: pageParam ? { history: "1", before: pageParam } : { history: "1" },
        signal,
      })
      // Older gateways ignore the query flag and return the recent list.
      if (raw === null || Array.isArray(raw)) throw new ApiError("not found", 404)
      const page = object(raw, "history page")
      // Older gateways do not filter helpers out of History on the server.
      const sessions = (array(page.sessions, "history sessions") as SessionInfo[]).filter((row) => !row.parent_id).map(sessionWithProjectKey)
      return { sessions, next: string(page.next, "history cursor") }
    },
    getNextPageParam: (page) => page.next || undefined,
    staleTime: 15_000,
    refetchInterval: live ? false : 15_000,
    retry: false,
  })

export function useSessionHistory() {
  return useInfiniteQuery(sessionHistoryQuery(useEventsConnected()))
}

export const projectHistoryQuery = (machine: string, directory: string, live: boolean) =>
  queryOptions({
    queryKey: [...projectHistoryKey, machine, directory],
    queryFn: async ({ signal }) =>
      ((await api<SessionInfo[] | null>("/api/sessions", { machine, query: { directory }, signal })) ?? []).filter((row) => !row.parent_id).map(sessionWithProjectKey),
    staleTime: 15_000,
    refetchInterval: live ? false : 15_000,
  })

export const sessionRowQuery = (machine: string, id: string) =>
  queryOptions({
    queryKey: ["m", LOCAL, "session-row", machine, id],
    queryFn: async ({ signal }) => {
      const row = await api<SessionInfo>(`/api/sessions/${encodeURIComponent(id)}`, { machine, signal })
      return row?.id === id && row.state ? sessionWithProjectKey(row) : null
    },
    staleTime: 15_000,
    retry: false,
  })

// One machine's project folders. Events invalidate it; the poll covers only a dropped stream.
export const projectsQuery = (machine: string, live = true) =>
  queryOptions({
    queryKey: ["m", machine, "projects"],
    queryFn: async (): Promise<ProjectRow[]> => parseProjects(await api<unknown>("/api/projects", { machine })),
    staleTime: 5 * 60 * 1000,
    refetchInterval: live ? false : 60 * 1000,
  })

export const selectedProjectQuery = (machine: string, directory: string) =>
  queryOptions({
    queryKey: ["m", machine, "project-details", directory],
    queryFn: async () => {
      const rows = parseProjects(await api<unknown>("/api/projects", { machine, query: { directory } }))
      return rows.find((row) => row.directory === directory) ?? null
    },
    staleTime: 30 * 1000,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
    retry: false,
  })

// Every machine's sessions as the sidebar lists them. Offline rows are last-known.
export function useListedSessions() {
  const machines = useMachines()
  const queries = useReplicatedQueries(sessionsQuery)
  const sessions: ListedSession[] = machines.flatMap((machine) =>
    (queries.byMachine[machine.id]?.data ?? []).map((session) => ({
      ...session,
      machine: machine.id,
      machineName: machine.name,
      offline: session.reachable === false || !machine.online,
    })),
  )
  return { machines, queries, sessions }
}

export const foundQuery = (machine: string) =>
  queryOptions({
    queryKey: ["m", machine, "folders", "found"],
    queryFn: async () => parseProjects(await api<unknown>("/api/folders/found", { machine })),
    staleTime: 10 * 60 * 1000,
    retry: false,
  })

export const foldersQuery = (machine: string, dir: string) =>
  queryOptions({
    queryKey: ["m", machine, "folders", dir],
    queryFn: async () => {
      const listing = object(await api<unknown>("/api/folders", { machine, query: { path: dir } }), "folders")
      return {
        path: string(listing.path, "folders.path"),
        parent: string(listing.parent, "folders.parent"),
        row: listing.row == null ? undefined : parseProjects([listing.row])[0],
        entries: array(listing.entries, "folders.entries").map((raw) => {
          const entry = object(raw, "folders entry")
          return {
            name: string(entry.name, "folders entry name"),
            hidden: boolean(entry.hidden, "folders entry hidden"),
            pack: boolean(entry.pack, "folders entry pack"),
            git: optional(entry.git, "folders entry git", string),
          }
        }),
        truncated: boolean(listing.truncated, "folders.truncated"),
      }
    },
    staleTime: 10 * 1000,
    retry: false,
  })

export const projectFilesQuery = (machine: string, directory: string) =>
  queryOptions({
    queryKey: ["m", machine, "project-files", directory] as const,
    queryFn: async ({ signal }): Promise<{ files: string[]; truncated: boolean }> => {
      try {
        const raw = object(
          await api<unknown>("/api/projects/files", { machine, query: { directory }, signal }),
          "project files",
        )
        return {
          files: array(raw.files, "project files.files").map((item, index) => string(item, `project files.files[${index}]`)),
          truncated: boolean(raw.truncated, "project files.truncated"),
        }
      } catch (error) {
        if (routeMissing(error)) return { files: [], truncated: false }
        throw error
      }
    },
    staleTime: 60_000,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
    retry: false,
  })
