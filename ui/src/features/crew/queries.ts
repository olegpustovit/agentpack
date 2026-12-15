import { queryOptions, useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query"
import { api, ApiError, errorText } from "@/lib/api"
import { hud } from "@/lib/hud"
import { useIntent } from "@/lib/intent"
import { array, boolean, number, object, optional, string, stringList } from "@/lib/validate"
import type { Traits } from "./generator"

export type BuildsPolicy = "never" | "ask" | "auto"
export type CrewProject = { project_key: string; machines: string[] }

export type CrewAgent = {
  id: string
  name: string
  seed: number
  traits: Traits
  harness: string
  model: string
  instructions: string
  job: string
  handles: string[]
  hands_off: string
  done_when: string
  builds: BuildsPolicy
  builds_max: number
  /** Legacy allowlist: when non-empty, builds stay inside it. */
  projects: CrewProject[]
  exclude_projects: string[]
  exclude_machines: string[]
  connectors: string[]
  rev: number
  /** The agent's own folder on its owner machine, whose project pack holds its packages. Older gateways omit it. */
  workspace?: { node: string; path: string }
  pending?: boolean
  retired_at?: string
  created_at?: string
}

export type CrewAgentInput = Omit<CrewAgent, "id" | "rev" | "workspace" | "retired_at" | "created_at"> & {
  id?: string
  rev?: number
}

export type CrewAgentsResult = {
  available: boolean
  agents: CrewAgent[]
}

export type MemoryScope = "owner" | "agent" | "project" | "thread"
export type MemoryKind = "preference" | "fact" | "decision" | "lesson"
export type MemoryStatus = "proposed" | "active" | "unsure" | "superseded" | "forgotten"
export type MemoryOp = "approve" | "dismiss" | "edit" | "pin" | "unpin" | "forget" | "restore"

export type CrewMemory = {
  id: string
  scope: MemoryScope
  scope_id: string
  kind: MemoryKind
  text: string
  stated: boolean
  status: MemoryStatus
  supersedes?: string
  pinned: boolean
  author: string
  source_thread?: string
  source_seq?: number
  source_quote?: string
  valid_from?: string
  valid_to?: string
  recorded_at: string
}

export type WakeKind = "build_finished" | "build_needs_you" | "once" | "daily" | "ci"
export type WakeSpec = {
  time?: string
  tz?: string
  project_key?: string
  repo?: string
  branch?: string
}

export type CrewWake = {
  id: string
  agent_id: string
  thread_id: string
  name: string
  kind: WakeKind
  spec: WakeSpec
  enabled: boolean
  next_due?: string
  last_slot?: string
  last_status?: string
  failures: number
  silent_runs: number
  expires_at?: string
  rev: number
}

// Prompt context caps pinned and selected memories at ~2,000 tokens (personal-agents.md).
export const PINNED_TOKEN_CAP = 2000

const BUILDS_POLICIES = new Set<BuildsPolicy>(["never", "ask", "auto"])
const MEMORY_SCOPES = new Set<MemoryScope>(["owner", "agent", "project", "thread"])
const MEMORY_KINDS = new Set<MemoryKind>(["preference", "fact", "decision", "lesson"])
const MEMORY_STATUSES = new Set<MemoryStatus>(["proposed", "active", "unsure", "superseded", "forgotten"])
const WAKE_KINDS = new Set<WakeKind>(["build_finished", "build_needs_you", "once", "daily", "ci"])

function oneOf<T extends string>(value: unknown, path: string, allowed: Set<T>, fallback?: T): T {
  if (value === undefined || value === null) {
    if (fallback !== undefined) return fallback
    throw new Error(`unexpected ${path} in gateway response`)
  }
  const text = string(value, path)
  if (!allowed.has(text as T)) throw new Error(`unexpected ${path} in gateway response`)
  return text as T
}

function readTraits(value: unknown, path: string): Traits {
  if (value === undefined || value === null) return {}
  return object(value, path) as Traits
}

function readWorkspace(value: unknown, path: string): CrewAgent["workspace"] {
  if (value === undefined || value === null) return undefined
  const raw = object(value, path)
  const node = optional(raw.node, `${path}.node`, string)
  const dir = optional(raw.path, `${path}.path`, string)
  return node && dir ? { node, path: dir } : undefined
}

export function readAgent(value: unknown, path = "agent"): CrewAgent {
  const raw = object(value, path)
  const projects = optional(raw.projects, `${path}.projects`, array)?.map((entry, index) => {
    const item = object(entry, `${path}.projects[${index}]`)
    return {
      project_key: string(item.project_key, `${path}.projects[${index}].project_key`),
      machines: stringList(item.machines, `${path}.projects[${index}].machines`),
    }
  }) ?? []
  const retired = optional(raw.retired_at, `${path}.retired_at`, string)
  return {
    id: string(raw.id, `${path}.id`),
    name: string(raw.name, `${path}.name`),
    seed: optional(raw.seed, `${path}.seed`, number) ?? 0,
    traits: readTraits(raw.traits, `${path}.traits`),
    harness: optional(raw.harness, `${path}.harness`, string) ?? "",
    model: optional(raw.model, `${path}.model`, string) ?? "",
    instructions: optional(raw.instructions, `${path}.instructions`, string) ?? "",
    job: optional(raw.job, `${path}.job`, string) ?? "",
    handles: stringList(raw.handles, `${path}.handles`),
    hands_off: optional(raw.hands_off, `${path}.hands_off`, string) ?? "",
    done_when: optional(raw.done_when, `${path}.done_when`, string) ?? "",
    builds: oneOf(raw.builds, `${path}.builds`, BUILDS_POLICIES, "ask"),
    builds_max: optional(raw.builds_max, `${path}.builds_max`, number) ?? 1,
    projects,
    exclude_projects: stringList(raw.exclude_projects, `${path}.exclude_projects`),
    exclude_machines: stringList(raw.exclude_machines, `${path}.exclude_machines`),
    connectors: stringList(raw.connectors, `${path}.connectors`),
    rev: optional(raw.rev, `${path}.rev`, number) ?? 0,
    workspace: readWorkspace(raw.workspace, `${path}.workspace`),
    retired_at: retired || undefined,
    created_at: optional(raw.created_at, `${path}.created_at`, string) || undefined,
  }
}

export function readAgents(value: unknown): CrewAgent[] {
  return array(object(value, "crew.agents").agents, "crew.agents.agents").map((item, index) => readAgent(item, `agents[${index}]`))
}

export function readMemory(value: unknown, path = "memory"): CrewMemory {
  const raw = object(value, path)
  return {
    id: string(raw.id, `${path}.id`),
    scope: oneOf(raw.scope, `${path}.scope`, MEMORY_SCOPES),
    scope_id: optional(raw.scope_id, `${path}.scope_id`, string) ?? "",
    kind: oneOf(raw.kind, `${path}.kind`, MEMORY_KINDS, "fact"),
    text: string(raw.text, `${path}.text`),
    stated: optional(raw.stated, `${path}.stated`, boolean) ?? false,
    status: oneOf(raw.status, `${path}.status`, MEMORY_STATUSES),
    supersedes: optional(raw.supersedes, `${path}.supersedes`, string) || undefined,
    pinned: optional(raw.pinned, `${path}.pinned`, boolean) ?? false,
    author: optional(raw.author, `${path}.author`, string) ?? "",
    source_thread: optional(raw.source_thread, `${path}.source_thread`, string) || undefined,
    source_seq: optional(raw.source_seq, `${path}.source_seq`, number),
    source_quote: optional(raw.source_quote, `${path}.source_quote`, string) || undefined,
    valid_from: optional(raw.valid_from, `${path}.valid_from`, string) || undefined,
    valid_to: optional(raw.valid_to, `${path}.valid_to`, string) || undefined,
    recorded_at: optional(raw.recorded_at, `${path}.recorded_at`, string) ?? "",
  }
}

export function readMemories(value: unknown): CrewMemory[] {
  return array(object(value, "crew.memories").memories, "crew.memories.memories").map((item, index) => readMemory(item, `memories[${index}]`))
}

export function readWake(value: unknown, path = "wake"): CrewWake {
  const raw = object(value, path)
  const specRaw = raw.spec === undefined || raw.spec === null ? {} : object(raw.spec, `${path}.spec`)
  const spec: WakeSpec = {
    time: optional(specRaw.time, `${path}.spec.time`, string) || undefined,
    tz: optional(specRaw.tz, `${path}.spec.tz`, string) || undefined,
    project_key: optional(specRaw.project_key, `${path}.spec.project_key`, string) || undefined,
    repo: optional(specRaw.repo, `${path}.spec.repo`, string) || undefined,
    branch: optional(specRaw.branch, `${path}.spec.branch`, string) || undefined,
  }
  return {
    id: string(raw.id, `${path}.id`),
    agent_id: string(raw.agent_id, `${path}.agent_id`),
    thread_id: optional(raw.thread_id, `${path}.thread_id`, string) ?? "",
    name: string(raw.name, `${path}.name`),
    kind: oneOf(raw.kind, `${path}.kind`, WAKE_KINDS),
    spec,
    enabled: optional(raw.enabled, `${path}.enabled`, boolean) ?? false,
    next_due: optional(raw.next_due, `${path}.next_due`, string) || undefined,
    last_slot: optional(raw.last_slot, `${path}.last_slot`, string) || undefined,
    last_status: optional(raw.last_status, `${path}.last_status`, string) || undefined,
    failures: optional(raw.failures, `${path}.failures`, number) ?? 0,
    silent_runs: optional(raw.silent_runs, `${path}.silent_runs`, number) ?? 0,
    expires_at: optional(raw.expires_at, `${path}.expires_at`, string) || undefined,
    rev: optional(raw.rev, `${path}.rev`, number) ?? 0,
  }
}

export function readWakes(value: unknown): CrewWake[] {
  return array(object(value, "crew.wakes").wakes, "crew.wakes.wakes").map((item, index) => readWake(item, `wakes[${index}]`))
}

export function isThreadOffline(error: unknown): boolean {
  return error instanceof ApiError && error.status === 503
}

export function isStaleRev(error: unknown): boolean {
  return error instanceof ApiError && error.status === 409
}

export function crewErrorText(error: unknown, fallback = "the request did not complete"): string {
  if (isThreadOffline(error)) return "This thread's machine is offline"
  if (error instanceof ApiError && error.message === "build_limit") return "this agent's earlier Build is still running. Start again when it ends."
  if (isStaleRev(error)) return "Updated elsewhere — refreshed. Try again."
  return errorText(error, fallback)
}

export function projectLabel(projectKey: string): string {
  const clean = projectKey.replace(/^folder:/, "")
  return clean.split("/").filter(Boolean).at(-1) ?? projectKey
}

export function wakeWhen(wake: CrewWake): string {
  const project = wake.spec.project_key ? projectLabel(wake.spec.project_key) : undefined
  const build = project ? `${/^[aeiou]/i.test(project) ? "an" : "a"} ${project} build` : "a build"
  switch (wake.kind) {
    case "build_finished":
      return `when ${build} ends`
    case "build_needs_you":
      return `when ${build} needs you`
    case "daily":
      return wake.spec.time ? `daily ${wake.spec.time}${wake.spec.tz ? ` ${wake.spec.tz}` : ""}` : "daily"
    case "once":
      return wake.spec.time ? `once ${wake.spec.time}` : "once"
    case "ci": {
      const target = wake.spec.repo || project || "CI"
      return `when ${target}${wake.spec.branch ? ` ${wake.spec.branch}` : ""} turns red`
    }
  }
}

const stop = new Set(["about", "and", "the", "for", "with", "that", "this", "from", "into", "only", "your", "their"])
const keywords = (line: string) => new Set(line.toLowerCase().split(/[^a-z0-9]+/).filter((w) => w.length > 2 && !stop.has(w)).map((w) => w.replace(/s$/, "")))

/** The first other agent whose "handles" shares two words with this job or one of its lines. */
export function overlap(draft: Pick<CrewAgent, "id" | "job" | "handles">, agents: CrewAgent[]) {
  const mine = [draft.job, ...draft.handles].map(keywords)
  for (const agent of agents) {
    if (agent.id === draft.id || agent.retired_at) continue
    const line = agent.handles.find((theirs) => {
      const words = [...keywords(theirs)]
      return mine.some((set) => words.filter((w) => set.has(w)).length >= 2)
    })
    if (line) return { name: agent.name, line }
  }
}

const CHARTER = ["name", "job", "instructions", "handles", "hands_off", "done_when"] as const

/** The PATCH that restores what an update_charter notice replaced, while the agent still differs from it. */
export function charterUndo(item: { author_id: string; body: Record<string, unknown> }, agents: CrewAgent[]) {
  const previous = item.body.previous
  const agent = agents.find((row) => row.id === (item.body.agent_id ?? item.author_id))
  if (!agent || agent.retired_at || agent.pending || !previous || typeof previous !== "object") return
  const old = previous as Record<string, unknown>
  const changed = CHARTER.filter((key) => key in old && JSON.stringify(old[key]) !== JSON.stringify(agent[key]))
  if (changed.length) return { id: agent.id, patch: { ...Object.fromEntries(changed.map((key) => [key, old[key]])), rev: agent.rev } }
}

export const crewAgentsQuery = queryOptions({
  queryKey: ["crew", "agents"] as const,
  queryFn: async (): Promise<CrewAgentsResult> => {
    try {
      return { available: true, agents: readAgents(await api<unknown>("/api/crew/agents", { signal: AbortSignal.timeout(15_000) })) }
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) {
        return { available: false, agents: [] }
      }
      throw error
    }
  },
  staleTime: 30_000,
  retry: (count, error) => !(error instanceof ApiError && error.status === 404) && count < 2,
})

export async function loadCrewAgents(queryClient: QueryClient): Promise<CrewAgentsResult> {
  try {
    return await queryClient.query(crewAgentsQuery)
  } catch {
    return { available: false, agents: [] }
  }
}

export function useCrewAgents() {
  const query = useQuery(crewAgentsQuery)
  const allAgents = query.data?.agents ?? []
  const agents = allAgents.filter((agent) => !agent.retired_at)
  const available = query.data?.available ?? false
  return { ...query, available, agents, allAgents }
}

export function useHasCrew(): boolean {
  return useCrewAgents().agents.length > 0
}

export function useCrewAvailable(): boolean {
  return useCrewAgents().available
}

export type MemoryFilter = { scope?: MemoryScope; scope_id?: string; status?: MemoryStatus }

export const crewMemoriesQuery = (filter: MemoryFilter = {}) =>
  queryOptions({
    queryKey: ["crew", "memories", filter.scope ?? "", filter.scope_id ?? "", filter.status ?? ""] as const,
    queryFn: async (): Promise<CrewMemory[]> => {
      const query: Record<string, string> = {}
      if (filter.scope) query.scope = filter.scope
      if (filter.scope_id) query.scope_id = filter.scope_id
      if (filter.status) query.status = filter.status
      try {
        return readMemories(await api<unknown>("/api/crew/memories", { query: Object.keys(query).length ? query : undefined, signal: AbortSignal.timeout(15_000) }))
      } catch (error) {
        if (error instanceof ApiError && error.status === 404) return []
        throw error
      }
    },
    staleTime: 30_000,
  })

export function useCrewMemories(filter: MemoryFilter = {}) {
  const available = useCrewAvailable()
  const query = useQuery({ ...crewMemoriesQuery(filter), enabled: available })
  return { ...query, memories: query.data ?? [] }
}

export const crewWakesQuery = queryOptions({
  queryKey: ["crew", "wakes"] as const,
  queryFn: async (): Promise<CrewWake[]> => {
    try {
      return readWakes(await api<unknown>("/api/crew/wakes", { signal: AbortSignal.timeout(15_000) }))
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) return []
      throw error
    }
  },
  staleTime: 30_000,
})

export function useCrewWakes() {
  const available = useCrewAvailable()
  const query = useQuery({ ...crewWakesQuery, enabled: available })
  return { ...query, wakes: query.data ?? [] }
}

export function applyMemoryOp(list: CrewMemory[], id: string, op: MemoryOp, text?: string): CrewMemory[] {
  const target = list.find((m) => m.id === id)
  if (!target) return list
  switch (op) {
    case "approve":
      return list.map((m) => (m.id === id ? { ...m, status: "active" } : m))
    case "dismiss":
      // On an active memory it only declines a forget request.
      return list.filter((m) => m.id !== id || m.status === "active")
    case "pin":
      return list.map((m) => (m.id === id ? { ...m, pinned: true } : m))
    case "unpin":
      return list.map((m) => (m.id === id ? { ...m, pinned: false } : m))
    case "forget":
      return list.flatMap((m) => (m.id !== id ? [m] : m.status === "proposed" ? [] : [{ ...m, status: "forgotten", pinned: false }]))
    case "edit":
      if (!text) return list
      return [
        ...list.map((m) => (m.id === id ? { ...m, status: "superseded" as const, pinned: false } : m)),
        { ...target, id: `${id}+pending`, text, stated: true, status: "active", supersedes: id, recorded_at: new Date().toISOString() },
      ]
    case "restore":
      return list.map((m) => {
        if (m.id === id) return { ...m, status: "active" }
        if ((m.supersedes === id || (target.supersedes && m.id === target.supersedes)) && m.status === "active") {
          return { ...m, status: "superseded" }
        }
        return m
      })
  }
}

export function useCreateAgent(onSaved: (id: string, created: CrewAgent) => void) {
  const client = useQueryClient()
  const key = crewAgentsQuery.queryKey
  const patch = (update: (agents: CrewAgent[]) => CrewAgent[]) =>
    client.setQueryData<CrewAgentsResult>(key, (current) => ({ available: true, agents: update(current?.agents ?? []) }))
  return useIntent({
    // An empty name is chosen by the gateway, which also picks the coding agent.
    request: async (input: { name?: string; job: string; seed: number; traits: Traits }) =>
      readAgent(await api<unknown>("/api/crew/agents", { method: "POST", body: input, signal: AbortSignal.timeout(15_000) })),
    apply: (input, id) => {
      void client.cancelQueries({ queryKey: key }, { revert: false })
      patch((agents) => [...agents, {
        ...input, id, name: input.name || "New agent", harness: "", model: "", instructions: "", handles: [], hands_off: "", done_when: "",
        builds: "ask", builds_max: 1, projects: [], exclude_projects: [], exclude_machines: [], connectors: [], rev: 0, pending: true,
      }])
      return () => patch((agents) => agents.filter((agent) => agent.id !== id))
    },
    accepted: (created, _input, id) => {
      patch((agents) => [...agents.filter((agent) => agent.id !== id && agent.id !== created.id), created])
      onSaved(id, created)
      void client.invalidateQueries({ queryKey: key })
    },
    failed: (error, _input, retry) => hud.error("Couldn't save agent: " + crewErrorText(error), retry, error),
  })
}

export function useUpdateAgent() {
  const client = useQueryClient()
  const key = crewAgentsQuery.queryKey
  const put = (agent: CrewAgent) => client.setQueryData<CrewAgentsResult>(key, (current) => current && ({
    ...current, agents: current.agents.map((row) => row.id === agent.id ? agent : row),
  }))
  return useIntent({
    request: async ({ id, patch }: { id: string; patch: Partial<CrewAgentInput> & { rev: number } }) => {
      const current = client.getQueryData<CrewAgentsResult>(key)?.agents.find((row) => row.id === id)
      return readAgent(await api<unknown>(`/api/crew/agents/${encodeURIComponent(id)}`, {
        method: "PATCH", body: { ...patch, rev: current?.rev ?? patch.rev }, signal: AbortSignal.timeout(15_000),
      }))
    },
    apply: ({ id, patch }) => {
      void client.cancelQueries({ queryKey: key }, { revert: false })
      const previous = client.getQueryData<CrewAgentsResult>(key)?.agents.find((row) => row.id === id)
      if (!previous) return
      put({ ...previous, ...patch, pending: true })
      return () => { put(previous) }
    },
    failed: (error, _input, retry) => {
      if (isStaleRev(error)) void client.invalidateQueries({ queryKey: key })
      hud.error("Couldn't save agent: " + crewErrorText(error), retry, error)
    },
    accepted: (updated) => {
      put(updated)
      void client.invalidateQueries({ queryKey: key })
    },
  })
}

export function useDeleteAgent() {
  const client = useQueryClient()
  const key = crewAgentsQuery.queryKey
  return useIntent({
    request: (id: string) => api(`/api/crew/agents/${encodeURIComponent(id)}`, { method: "DELETE", signal: AbortSignal.timeout(15_000) }),
    apply: (id) => {
      void client.cancelQueries({ queryKey: key }, { revert: false })
      const previous = client.getQueryData<CrewAgentsResult>(key)?.agents.find((row) => row.id === id)
      client.setQueryData<CrewAgentsResult>(key, (current) => current && { ...current, agents: current.agents.filter((row) => row.id !== id) })
      return () => {
        if (previous) client.setQueryData<CrewAgentsResult>(key, (current) => current && { ...current, agents: [...current.agents.filter((row) => row.id !== id), previous] })
      }
    },
    failed: (error, _id, retry) => hud.error("Couldn't delete agent: " + crewErrorText(error), retry, error),
    accepted: () => {
      void client.invalidateQueries({ queryKey: key })
      void client.invalidateQueries({ queryKey: ["crew", "threads"] })
    },
  })
}

export function useMemoryAction() {
  const client = useQueryClient()
  const filter = { queryKey: ["crew", "memories"] }
  return useIntent({
    request: ({ id, op, text }: { id: string; op: MemoryOp; text?: string }) =>
      api(`/api/crew/memories/${encodeURIComponent(id)}`, { method: "PATCH", body: { op, text }, signal: AbortSignal.timeout(15_000) }),
    apply: ({ id, op, text }) => {
      void client.cancelQueries(filter, { revert: false })
      const snapshots = client.getQueriesData<CrewMemory[]>(filter)
      for (const [key, list] of snapshots) {
        if (list) client.setQueryData(key, applyMemoryOp(list, id, op, text))
      }
      return () => {
        // Refresh related lineage after rolling back only the edited fact and its local replacement.
        for (const [key, list] of snapshots) {
          const related = list?.filter((row) => row.id === id || row.supersedes === id || list.find((fact) => fact.id === id)?.supersedes === row.id) ?? []
          const ids = new Set([id + "+pending", ...related.map((row) => row.id)])
          client.setQueryData<CrewMemory[]>(key, (rows) => rows && [...rows.filter((row) => !ids.has(row.id)), ...related])
        }
        void client.invalidateQueries(filter)
      }
    },
    failed: (error, _input, retry) => hud.error("Couldn't update memory: " + crewErrorText(error), retry, error),
    accepted: () => { void client.invalidateQueries(filter) },
  })
}

export function useUpdateWake() {
  const client = useQueryClient()
  const key = crewWakesQuery.queryKey
  const put = (wake: CrewWake) => client.setQueryData<CrewWake[]>(key, (rows) => rows?.map((row) => row.id === wake.id ? wake : row))
  return useIntent({
    request: async ({ id, patch }: { id: string; patch: { enabled: boolean; rev: number } }) => {
      const current = client.getQueryData<CrewWake[]>(key)?.find((row) => row.id === id)
      return readWake(await api<unknown>(`/api/crew/wakes/${encodeURIComponent(id)}`, {
        method: "PATCH", body: { ...patch, rev: current?.rev ?? patch.rev }, signal: AbortSignal.timeout(15_000),
      }))
    },
    apply: ({ id, patch }) => {
      void client.cancelQueries({ queryKey: key }, { revert: false })
      const previous = client.getQueryData<CrewWake[]>(key)?.find((row) => row.id === id)
      if (!previous) return
      put({ ...previous, ...patch, failures: patch.enabled ? 0 : previous.failures })
      return () => { put(previous) }
    },
    failed: (error, _input, retry) => {
      if (isStaleRev(error)) void client.invalidateQueries({ queryKey: key })
      hud.error("Couldn't update trigger: " + crewErrorText(error), retry, error)
    },
    accepted: (updated) => {
      put(updated)
      void client.invalidateQueries({ queryKey: key })
    },
  })
}

export function useRunWake() {
  const client = useQueryClient()
  return useIntent({
    request: (id: string, intent) => api(`/api/crew/wakes/${encodeURIComponent(id)}/run`, { method: "POST", idempotencyKey: intent, signal: AbortSignal.timeout(15_000) }),
    failed: (error, _id, retry) => hud.error("Couldn't run trigger: " + crewErrorText(error), retry, error),
    accepted: () => {
      void client.invalidateQueries({ queryKey: crewWakesQuery.queryKey })
      void client.invalidateQueries({ queryKey: ["crew", "threads"] })
    },
  })
}
