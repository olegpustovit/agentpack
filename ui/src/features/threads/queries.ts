import { queryOptions, useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { api, ApiError, routeMissing } from "@/lib/api"
import { hud } from "@/lib/hud"
import { newIntentID, useIntent } from "@/lib/intent"
import { array, boolean, number, object, optional, string } from "@/lib/validate"
import { crewErrorText, isMainUnavailable, isStaleRev, useCrewAgents, useCrewAvailable, type CrewAgent } from "@/features/crew/queries"

export type AuthorKind = "owner" | "agent" | "system"

export type ThreadMember = {
  agent_id: string
  active: boolean
  joined_seq: number
  rev: number
}

export type ThreadLastItem = {
  seq: number
  at: string
  author_kind: AuthorKind
  author_id: string
  kind: string
  text?: string
}

export type ThreadBuildRef = {
  session_id: string
  agent_id?: string
}

export type CrewThreadSummary = {
  id: string
  title: string
  lead: string
  project_key: string
  members: string[]
  member_rows?: ThreadMember[]
  last_item?: ThreadLastItem
  asks: number
  asking_agent?: string
  working: boolean
  working_agent?: string
  working_builds: number
  builds: ThreadBuildRef[]
  archived_at?: string
  summary?: string
  summary_through?: number
  rev: number
  created_at: string
  updated_at: string
}

export type CrewItem = {
  id: string
  seq: number
  at: string
  author_kind: AuthorKind
  author_id: string
  kind: string
  body: Record<string, unknown>
  to: string[]
  reply_to?: number
  op_id?: string
  turn_id?: string
  pending?: boolean
}

export type CrewTurnSummary = {
  id: string
  agent_id: string
  trigger_seq?: number
  status?: string
  started_at?: string
  ended_at?: string
}

export type ThreadItemsPage = {
  items: CrewItem[]
  high_water: number
  turns?: CrewTurnSummary[]
}

export type ReceiptMemory = {
  id: string
  text?: string
  scope?: string
  scope_id?: string
  tokens?: number
  bytes?: number
}

export type ReceiptResult = {
  session_id?: string
  name: string
  tokens?: number
  bytes?: number
  seq?: number
}

export type ReceiptUsage = {
  used?: number
  size?: number
  input?: number
  output?: number
  cost?: number
}

export type CrewReceipt = {
  turn_id: string
  agent_id: string
  harness?: string
  model?: string
  instructions?: string
  instructions_tokens?: number
  memories: ReceiptMemory[]
  memories_tokens?: number
  not_loaded: ReceiptMemory[]
  summary?: string
  summary_tokens?: number
  covered_posts?: number
  context_start_seq?: number
  posts_count: number
  posts_tokens?: number
  results: ReceiptResult[]
  results_tokens?: number
  usage?: ReceiptUsage
}

const AUTHOR_KINDS = new Set<AuthorKind>(["owner", "agent", "system"])

function readAuthorKind(value: unknown, path: string): AuthorKind {
  const kind = string(value, path)
  if (!AUTHOR_KINDS.has(kind as AuthorKind)) throw new Error(`unexpected ${path} in gateway response`)
  return kind as AuthorKind
}

function stringList(value: unknown, path: string): string[] {
  if (value === undefined || value === null) return []
  return array(value, path).map((item, index) => string(item, `${path}[${index}]`))
}

function readMembers(value: unknown, path: string): { members: string[]; rows?: ThreadMember[] } {
  if (value === undefined || value === null) return { members: [] }
  const list = array(value, path)
  const members: string[] = []
  const rows: ThreadMember[] = []
  for (let index = 0; index < list.length; index++) {
    const entry = list[index]
    const entryPath = `${path}[${index}]`
    if (typeof entry === "string") {
      members.push(entry)
    } else {
      const row = object(entry, entryPath)
      const agent_id = string(row.agent_id, `${entryPath}.agent_id`)
      const active = optional(row.active, `${entryPath}.active`, boolean) ?? true
      const joined_seq = optional(row.joined_seq, `${entryPath}.joined_seq`, number) ?? 0
      const rev = optional(row.rev, `${entryPath}.rev`, number) ?? 0
      rows.push({ agent_id, active, joined_seq, rev })
      if (active) members.push(agent_id)
    }
  }
  return { members, rows: rows.length ? rows : undefined }
}

function readLastItem(value: unknown, path: string): ThreadLastItem | undefined {
  if (value === undefined || value === null) return undefined
  const raw = object(value, path)
  const body = raw.body !== undefined && raw.body !== null ? object(raw.body, `${path}.body`) : undefined
  const text = optional(raw.text, `${path}.text`, string)
    ?? optional(body?.text, `${path}.body.text`, string)
    ?? optional(body?.question, `${path}.body.question`, string)
    ?? optional(body?.objective, `${path}.body.objective`, string)
  return {
    seq: optional(raw.seq, `${path}.seq`, number) ?? 0,
    at: optional(raw.at, `${path}.at`, string) ?? "",
    author_kind: raw.author_kind !== undefined && raw.author_kind !== null ? readAuthorKind(raw.author_kind, `${path}.author_kind`) : "agent",
    author_id: optional(raw.author_id, `${path}.author_id`, string) ?? "",
    kind: optional(raw.kind, `${path}.kind`, string) ?? "message",
    text,
  }
}

export function readThreadSummary(value: unknown, path = "thread"): CrewThreadSummary {
  const raw = object(value, path)
  const { members, rows } = readMembers(raw.members ?? raw.agents, `${path}.members`)
  const last_item = readLastItem(raw.last_item, `${path}.last_item`)
  let asks = 0
  let asking_agent = optional(raw.asking_agent, `${path}.asking_agent`, string) || undefined
  if (typeof raw.asks === "number") asks = raw.asks
  else if (typeof raw.asks === "boolean") asks = raw.asks ? 1 : 0
  else if (Array.isArray(raw.asks)) {
    asks = raw.asks.length
    if (!asking_agent && raw.asks.length > 0 && raw.asks[0] && typeof raw.asks[0] === "object") {
      const first = object(raw.asks[0], `${path}.asks[0]`)
      asking_agent = optional(first.author_id, `${path}.asks[0].author_id`, string) || undefined
    }
  } else if (raw.asks !== undefined && raw.asks !== null) {
    throw new Error(`unexpected ${path}.asks in gateway response`)
  }
  let working = false
  let working_agent = optional(raw.working_agent, `${path}.working_agent`, string) || undefined
  if (typeof raw.working === "boolean") working = raw.working
  else if (typeof raw.working === "number") working = raw.working > 0
  else if (raw.working !== undefined && raw.working !== null) {
    const work = object(raw.working, `${path}.working`)
    working = true
    working_agent = optional(work.agent_id, `${path}.working.agent_id`, string) || working_agent
  }
  const builds = optional(raw.builds, `${path}.builds`, array)?.map((entry, index) => {
    const item = object(entry, `${path}.builds[${index}]`)
    return {
      session_id: string(item.session_id, `${path}.builds[${index}].session_id`),
      agent_id: optional(item.agent_id, `${path}.builds[${index}].agent_id`, string) || undefined,
    }
  }) ?? []
  const created_at = optional(raw.created_at, `${path}.created_at`, string) ?? ""
  const updated_at = optional(raw.updated_at, `${path}.updated_at`, string) || last_item?.at || created_at
  const lead = optional(raw.lead, `${path}.lead`, string) ?? members[0] ?? ""
  return {
    id: string(raw.id, `${path}.id`),
    title: optional(raw.title, `${path}.title`, string) ?? "",
    lead,
    project_key: optional(raw.project_key, `${path}.project_key`, string) ?? "",
    members,
    member_rows: rows,
    last_item,
    asks,
    asking_agent,
    working,
    working_agent,
    working_builds: optional(raw.working_builds, `${path}.working_builds`, number) ?? 0,
    builds,
    archived_at: optional(raw.archived_at, `${path}.archived_at`, string) || undefined,
    summary: optional(raw.summary, `${path}.summary`, string) || undefined,
    summary_through: optional(raw.summary_through, `${path}.summary_through`, number),
    rev: optional(raw.rev, `${path}.rev`, number) ?? 0,
    created_at,
    updated_at,
  }
}

export function readThreads(value: unknown): CrewThreadSummary[] {
  return array(object(value, "crew.threads").threads, "crew.threads.threads").map((item, index) =>
    readThreadSummary(item, `threads[${index}]`),
  )
}

export function readThreadDetail(value: unknown, path = "thread"): CrewThreadSummary {
  const raw = object(value, path)
  if (raw.thread && typeof raw.thread === "object") {
    const inner = object(raw.thread, `${path}.thread`)
    return readThreadSummary(raw.members !== undefined && inner.members === undefined ? { ...inner, members: raw.members } : inner, `${path}.thread`)
  }
  return readThreadSummary(raw, path)
}

export function readItem(value: unknown, path = "item"): CrewItem {
  const raw = object(value, path)
  const body = raw.body === undefined || raw.body === null ? {} : object(raw.body, `${path}.body`)
  return {
    id: string(raw.id, `${path}.id`),
    seq: number(raw.seq, `${path}.seq`),
    at: optional(raw.at, `${path}.at`, string) ?? "",
    author_kind: readAuthorKind(raw.author_kind, `${path}.author_kind`),
    author_id: optional(raw.author_id, `${path}.author_id`, string) ?? "",
    kind: string(raw.kind, `${path}.kind`),
    body,
    to: stringList(raw.to, `${path}.to`),
    reply_to: optional(raw.reply_to, `${path}.reply_to`, number),
    op_id: optional(raw.op_id, `${path}.op_id`, string) || undefined,
    turn_id: optional(raw.turn_id, `${path}.turn_id`, string)
      || optional(body.turn_id, `${path}.body.turn_id`, string)
      || undefined,
  }
}

function readTurnSummary(value: unknown, path: string): CrewTurnSummary {
  const raw = object(value, path)
  return {
    id: string(raw.id, `${path}.id`),
    agent_id: string(raw.agent_id, `${path}.agent_id`),
    trigger_seq: optional(raw.trigger_seq, `${path}.trigger_seq`, number),
    status: optional(raw.status, `${path}.status`, string),
    started_at: optional(raw.started_at, `${path}.started_at`, string),
    ended_at: optional(raw.ended_at, `${path}.ended_at`, string),
  }
}

export function readItemsPage(value: unknown): ThreadItemsPage {
  const raw = object(value, "crew.items")
  const items = array(raw.items, "crew.items.items").map((item, index) => readItem(item, `items[${index}]`))
  const high_water = optional(raw.high_water, "crew.items.high_water", number) ?? items.at(-1)?.seq ?? 0
  const turns = optional(raw.turns, "crew.items.turns", array)?.map((turn, index) => readTurnSummary(turn, `turns[${index}]`))
  return { items, high_water, turns }
}

export function readPostItemResult(value: unknown): { item: CrewItem; turn?: CrewTurnSummary } {
  const raw = object(value, "crew.postItem")
  return {
    item: readItem(raw.item, "crew.postItem.item"),
    turn: raw.turn !== undefined && raw.turn !== null ? readTurnSummary(raw.turn, "crew.postItem.turn") : undefined,
  }
}

function readReceiptMemory(value: unknown, path: string): ReceiptMemory {
  if (typeof value === "string") return { id: value }
  const raw = object(value, path)
  return {
    id: string(raw.id, `${path}.id`),
    text: optional(raw.text, `${path}.text`, string),
    scope: optional(raw.scope, `${path}.scope`, string),
    scope_id: optional(raw.scope_id, `${path}.scope_id`, string),
    tokens: optional(raw.tokens, `${path}.tokens`, number),
    bytes: optional(raw.bytes, `${path}.bytes`, number),
  }
}

function readReceiptResult(value: unknown, path: string): ReceiptResult {
  const raw = object(value, path)
  return {
    session_id: optional(raw.session_id, `${path}.session_id`, string),
    name: string(raw.name ?? raw.title, `${path}.name`),
    tokens: optional(raw.tokens, `${path}.tokens`, number),
    bytes: optional(raw.bytes, `${path}.bytes`, number),
    seq: optional(raw.seq, `${path}.seq`, number),
  }
}

export function readReceipt(value: unknown): CrewReceipt {
  const raw = object(value, "crew.receipt")
  const usageRaw = raw.usage !== undefined && raw.usage !== null ? object(raw.usage, "crew.receipt.usage") : undefined
  const usage: ReceiptUsage | undefined = usageRaw
    ? {
        used: optional(usageRaw.used, "crew.receipt.usage.used", number),
        size: optional(usageRaw.size, "crew.receipt.usage.size", number),
        input: optional(usageRaw.input, "crew.receipt.usage.input", number),
        output: optional(usageRaw.output, "crew.receipt.usage.output", number),
        cost: optional(usageRaw.cost, "crew.receipt.usage.cost", number),
      }
    : undefined
  const memories = optional(raw.memories, "crew.receipt.memories", array)?.map((m, i) => readReceiptMemory(m, `memories[${i}]`)) ?? []
  const omitted = raw.not_loaded ?? raw.omitted_memories
  const not_loaded = optional(omitted, "crew.receipt.not_loaded", array)?.map((m, i) => readReceiptMemory(m, `not_loaded[${i}]`)) ?? []
  const results = optional(raw.results, "crew.receipt.results", array)?.map((r, i) => readReceiptResult(r, `results[${i}]`)) ?? []
  return {
    turn_id: optional(raw.turn_id, "crew.receipt.turn_id", string) ?? "",
    agent_id: optional(raw.agent_id, "crew.receipt.agent_id", string) ?? "",
    harness: optional(raw.harness, "crew.receipt.harness", string),
    model: optional(raw.model, "crew.receipt.model", string),
    instructions: optional(raw.instructions, "crew.receipt.instructions", string),
    instructions_tokens: optional(raw.instructions_tokens, "crew.receipt.instructions_tokens", number),
    memories,
    memories_tokens: optional(raw.memories_tokens, "crew.receipt.memories_tokens", number),
    not_loaded,
    summary: optional(raw.summary, "crew.receipt.summary", string) || undefined,
    summary_tokens: optional(raw.summary_tokens, "crew.receipt.summary_tokens", number),
    covered_posts: optional(raw.covered_posts, "crew.receipt.covered_posts", number),
    context_start_seq: optional(raw.context_start_seq, "crew.receipt.context_start_seq", number),
    posts_count: optional(raw.posts_count, "crew.receipt.posts_count", number) ?? 0,
    posts_tokens: optional(raw.posts_tokens, "crew.receipt.posts_tokens", number),
    results,
    results_tokens: optional(raw.results_tokens, "crew.receipt.results_tokens", number),
    usage,
  }
}

export function itemText(item: CrewItem): string {
  const text = item.body.text
  if (typeof text === "string") return text
  if (text && typeof text === "object" && "text" in text && typeof (text as { text?: unknown }).text === "string") {
    return (text as { text: string }).text
  }
  return ""
}

export function isAnswered(item: CrewItem, items: CrewItem[]): boolean {
  if (item.body.answered === true || typeof item.body.decision === "string" || typeof item.body.answer === "string") return true
  return items.some((other) => other.kind === "answer" && (other.reply_to === item.seq || other.body.reply_to === item.seq))
}

export function openAsks(items: CrewItem[]): CrewItem[] {
  return items.filter((item) => (item.kind === "question" || item.kind === "build_request") && !isAnswered(item, items))
}

export function answerValue(item: CrewItem, items: CrewItem[]): string | undefined {
  if (typeof item.body.decision === "string") return item.body.decision
  if (typeof item.body.answer === "string") return item.body.answer
  const match = items.find((other) => other.kind === "answer" && (other.reply_to === item.seq || other.body.reply_to === item.seq))
  return match && typeof match.body.value === "string" ? match.body.value : undefined
}

export type ThreadTurnRef = {
  agent: string
  seq: number
  turnId: string
  text: string
}

/** First message of each unbroken run by one agent, paired with its turn ID for receipts. */
export function threadTurns(items: CrewItem[]): ThreadTurnRef[] {
  let speaker: string | undefined
  const out: ThreadTurnRef[] = []
  for (const item of items) {
    if (item.kind === "message" && item.author_kind === "owner") speaker = undefined
    if (item.kind !== "message" || item.author_kind !== "agent" || !item.author_id || item.author_id === speaker) continue
    speaker = item.author_id
    out.push({
      agent: item.author_id,
      seq: item.seq,
      turnId: item.turn_id ?? String(item.seq),
      text: itemText(item),
    })
  }
  return out
}

/** Needs you first, then newest. */
export function byAttention(list: CrewThreadSummary[]): CrewThreadSummary[] {
  return list
    .filter((thread) => !thread.archived_at)
    .toSorted((a, b) => Number(b.asks > 0) - Number(a.asks > 0) || Date.parse(b.updated_at || "0") - Date.parse(a.updated_at || "0"))
}

export function mergeOptimisticItem(page: ThreadItemsPage | undefined, optimistic: CrewItem): ThreadItemsPage {
  const existing = page?.items ?? []
  const filtered = optimistic.op_id ? existing.filter((item) => item.op_id !== optimistic.op_id) : existing
  return {
    items: [...filtered, optimistic],
    high_water: page?.high_water ?? 0,
    turns: page?.turns,
  }
}

export function reconcileServerItem(page: ThreadItemsPage | undefined, serverItem: CrewItem): ThreadItemsPage {
  const existing = page?.items ?? []
  const filtered = existing.filter((item) => {
    if (serverItem.op_id && item.op_id === serverItem.op_id) return false
    if (item.seq === serverItem.seq) return false
    return true
  })
  const items = [...filtered, serverItem].toSorted((a, b) => a.seq - b.seq)
  return {
    items,
    high_water: Math.max(page?.high_water ?? 0, serverItem.seq),
    turns: page?.turns,
  }
}

export const crewThreadsQuery = queryOptions({
  queryKey: ["crew", "threads"] as const,
  queryFn: async (): Promise<CrewThreadSummary[]> => {
    try {
      return readThreads(await api<unknown>("/api/crew/threads"))
    } catch (error) {
      if (routeMissing(error) || (error instanceof ApiError && error.status === 404)) return []
      throw error
    }
  },
  staleTime: 15_000,
})

export const crewThreadQuery = (id: string) =>
  queryOptions({
    queryKey: ["crew", "thread", id] as const,
    queryFn: async (): Promise<CrewThreadSummary> =>
      readThreadDetail(await api<unknown>(`/api/crew/threads/${encodeURIComponent(id)}`)),
    staleTime: 15_000,
    retry: (count, error) => !(error instanceof ApiError && error.status === 404) && count < 2,
  })

const ITEMS_PAGE = 200

/** Without a cursor the server answers with the latest page. */
async function fetchItems(id: string, after?: number, limit = ITEMS_PAGE): Promise<ThreadItemsPage> {
  const query: Record<string, string> = { limit: String(limit) }
  if (after !== undefined) query.after = String(after)
  return readItemsPage(await api<unknown>(`/api/crew/threads/${encodeURIComponent(id)}/items`, { query }))
}

// Re-reads the latest page, so items updated in place show, and fetches whatever arrived between it and the last loaded seq.
export async function refreshThreadItems(id: string, loaded: () => CrewItem[]): Promise<ThreadItemsPage> {
  const page = await fetchItems(id)
  let seen = loaded().findLast((item) => !item.pending)?.seq
  const missed: CrewItem[] = []
  while (seen !== undefined && seen + 1 < (page.items[0]?.seq ?? 0)) {
    const next = (await fetchItems(id, seen)).items
    if (!next.length) break
    missed.push(...next)
    seen = next.at(-1)!.seq
  }
  const bySeq = new Map([...loaded().filter((item) => !item.pending), ...missed, ...page.items].map((item) => [item.seq, item]))
  return { ...page, items: [...bySeq.values()].toSorted((a, b) => a.seq - b.seq) }
}

export async function olderThreadItems(id: string, first: number): Promise<CrewItem[]> {
  const after = Math.max(0, first - 1 - ITEMS_PAGE)
  return (await fetchItems(id, after, first - 1 - after)).items
}

export const crewThreadItemsQuery = (id: string) =>
  queryOptions({
    queryKey: ["crew", "thread-items", id] as const,
    // shortcut: items older than the latest page are not re-read, so a late in-place build update there stays stale; add a revision cursor if that shows up.
    queryFn: ({ client, queryKey }): Promise<ThreadItemsPage> =>
      refreshThreadItems(id, () => client.getQueryData<ThreadItemsPage>(queryKey)?.items ?? []),
    staleTime: 5_000,
    retry: (count, error) => !(error instanceof ApiError && error.status === 404) && count < 2,
  })

export const crewReceiptQuery = (threadId: string, turnId: string) =>
  queryOptions({
    queryKey: ["crew", "receipt", threadId, turnId] as const,
    queryFn: async (): Promise<CrewReceipt> =>
      readReceipt(await api<unknown>(`/api/crew/threads/${encodeURIComponent(threadId)}/turns/${encodeURIComponent(turnId)}/receipt`)),
    staleTime: Infinity,
    retry: (count, error) => !(error instanceof ApiError && error.status === 404) && count < 1,
  })

export function useCrewThreads() {
  const available = useCrewAvailable()
  const query = useQuery({ ...crewThreadsQuery, enabled: available })
  return { ...query, threads: query.data ?? [] }
}

/** Find the thread and personal agent that started an ordinary build session, from loaded crew state. */
export function useBuildOrigin(sessionId: string): { thread?: CrewThreadSummary; agent?: CrewAgent } {
  const { threads } = useCrewThreads()
  const { allAgents } = useCrewAgents()
  const queryClient = useQueryClient()
  for (const thread of threads) {
    const ref = thread.builds.find((b) => b.session_id === sessionId)
    if (ref) {
      const agent = allAgents.find((a) => a.id === (ref.agent_id ?? thread.lead))
      return { thread, agent }
    }
    const page = queryClient.getQueryData<ThreadItemsPage>(crewThreadItemsQuery(thread.id).queryKey)
    const item = page?.items.find((row) => row.kind === "build" && row.body.session_id === sessionId)
    if (item) {
      const agent = allAgents.find((a) => a.id === (item.author_id || thread.lead))
      return { thread, agent }
    }
  }
  return {}
}

export function useOwner(sessionId: string): CrewAgent | undefined {
  return useBuildOrigin(sessionId).agent
}

export function useCreateThread() {
  const queryClient = useQueryClient()
  return useMutation({
    mutationFn: async (input: { title?: string; agents: string[]; lead?: string; text: string; to?: string[]; op_id?: string }) => {
      const created = readThreadDetail(await api<unknown>("/api/crew/threads", {
        method: "POST",
        body: { title: input.title, agents: input.agents, lead: input.lead ?? input.agents[0] },
      }))
      const op_id = input.op_id ?? newIntentID()
      const posted = readPostItemResult(await api<unknown>(`/api/crew/threads/${encodeURIComponent(created.id)}/items`, {
        method: "POST",
        body: { op_id, text: input.text, ...(input.to?.length ? { to: input.to } : {}) },
      }))
      return { thread: created, item: posted.item, turn: posted.turn }
    },
    onSuccess: ({ thread, item, turn }) => {
      const summary: CrewThreadSummary = {
        ...thread,
        working: Boolean(turn) || thread.working,
        working_agent: turn?.agent_id ?? thread.working_agent,
        last_item: { seq: item.seq, at: item.at, author_kind: item.author_kind, author_id: item.author_id, kind: item.kind, text: itemText(item) },
        updated_at: item.at || thread.updated_at,
      }
      queryClient.setQueryData<CrewThreadSummary>(crewThreadQuery(thread.id).queryKey, summary)
      queryClient.setQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey, (current) => [
        summary,
        ...(current ?? []).filter((row) => row.id !== thread.id),
      ])
      queryClient.setQueryData<ThreadItemsPage>(crewThreadItemsQuery(thread.id).queryKey, {
        items: [item],
        high_water: item.seq,
        turns: turn ? [turn] : undefined,
      })
      void queryClient.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
    },
  })
}

export function useDeleteThread() {
  const queryClient = useQueryClient()
  const mutation = useMutation({
    mutationFn: async (id: string) => {
      await api(`/api/crew/threads/${encodeURIComponent(id)}`, { method: "DELETE" })
      return id
    },
    onMutate: async (id) => {
      await queryClient.cancelQueries({ queryKey: crewThreadsQuery.queryKey })
      const previous = queryClient.getQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey)
      if (previous) {
        queryClient.setQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey, previous.filter((row) => row.id !== id))
      }
      return { previous }
    },
    onError: (error, id, context) => {
      if (context?.previous) queryClient.setQueryData(crewThreadsQuery.queryKey, context.previous)
      hud.error(`Couldn't delete thread: ${crewErrorText(error)}`, isMainUnavailable(error) ? undefined : () => mutation.mutate(id))
    },
    onSuccess: (id) => {
      queryClient.removeQueries({ queryKey: crewThreadQuery(id).queryKey })
      queryClient.removeQueries({ queryKey: crewThreadItemsQuery(id).queryKey })
      void queryClient.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
    },
  })
  return mutation
}

export function useOlderThreadItems(threadId: string) {
  const queryClient = useQueryClient()
  const mutation = useMutation({
    mutationFn: (first: number) => olderThreadItems(threadId, first),
    onSuccess: (older, first) => {
      queryClient.setQueryData<ThreadItemsPage>(crewThreadItemsQuery(threadId).queryKey, (current) =>
        current && { ...current, items: [...older, ...current.items.filter((item) => item.seq >= first)] },
      )
    },
    onError: (error, first) => hud.error(`Couldn't load earlier messages: ${crewErrorText(error)}`, () => mutation.mutate(first)),
  })
  return mutation
}

export function usePostThreadItem(threadId: string, onMainUnavailable?: () => void) {
  const queryClient = useQueryClient()
  const itemsKey = crewThreadItemsQuery(threadId).queryKey
  return useIntent({
    scope: { id: `crew-post:${threadId}` },
    request: async (input: { text: string; to?: string[]; reply_to?: number }, op_id) =>
      readPostItemResult(await api<unknown>(`/api/crew/threads/${encodeURIComponent(threadId)}/items`, {
        method: "POST",
        body: {
          op_id,
          text: input.text,
          ...(input.to?.length ? { to: input.to } : {}),
          ...(input.reply_to !== undefined ? { reply_to: input.reply_to } : {}),
        },
      })),
    apply: (input, op_id) => {
      const previous = queryClient.getQueryData<ThreadItemsPage>(itemsKey)
      const seq = (previous?.items.at(-1)?.seq ?? 0) + 1
      const optimistic: CrewItem = {
        id: `pending-${op_id}`,
        seq,
        at: new Date().toISOString(),
        author_kind: "owner",
        author_id: "owner",
        kind: "message",
        body: { text: input.text },
        to: input.to ?? [],
        reply_to: input.reply_to,
        op_id,
        pending: true,
      }
      queryClient.setQueryData<ThreadItemsPage>(itemsKey, (current) => mergeOptimisticItem(current, optimistic))
      return () => {
        queryClient.setQueryData<ThreadItemsPage>(itemsKey, (current) =>
          current ? { ...current, items: current.items.filter((item) => item.op_id !== op_id) } : previous,
        )
      }
    },
    accepted: ({ item, turn }) => {
      queryClient.setQueryData<ThreadItemsPage>(itemsKey, (current) => reconcileServerItem(current, item))
      queryClient.setQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey, (current) =>
        current?.map((row) =>
          row.id !== threadId
            ? row
            : {
                ...row,
                working: Boolean(turn) || row.working,
                working_agent: turn?.agent_id ?? row.working_agent,
                last_item: { seq: item.seq, at: item.at, author_kind: item.author_kind, author_id: item.author_id, kind: item.kind, text: itemText(item) },
                updated_at: item.at || row.updated_at,
              },
        ),
      )
      void queryClient.invalidateQueries({ queryKey: itemsKey })
      void queryClient.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
    },
    failed: (error, _input, retry) => {
      if (isMainUnavailable(error)) {
        if (onMainUnavailable) onMainUnavailable()
        else hud.error(crewErrorText(error))
        return
      }
      hud.error(`Couldn't send message: ${crewErrorText(error)}`, retry)
    },
  })
}

export function useAnswerThreadItem(threadId: string, onMainUnavailable?: () => void) {
  const queryClient = useQueryClient()
  const itemsKey = crewThreadItemsQuery(threadId).queryKey
  return useIntent({
    scope: { id: `crew-answer:${threadId}` },
    request: async (input: { seq: number; value: string }, op_id) =>
      api<unknown>(`/api/crew/threads/${encodeURIComponent(threadId)}/items/${input.seq}/answer`, {
        method: "POST",
        body: { op_id, value: input.value },
      }),
    apply: (input, op_id) => {
      const previousItems = queryClient.getQueryData<ThreadItemsPage>(itemsKey)
      const previousThreads = queryClient.getQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey)
      const seq = (previousItems?.items.at(-1)?.seq ?? input.seq) + 1
      const optimistic: CrewItem = {
        id: `pending-answer-${op_id}`,
        seq,
        at: new Date().toISOString(),
        author_kind: "owner",
        author_id: "owner",
        kind: "answer",
        body: { value: input.value, reply_to: input.seq },
        to: [],
        reply_to: input.seq,
        op_id,
        pending: true,
      }
      queryClient.setQueryData<ThreadItemsPage>(itemsKey, (current) => mergeOptimisticItem(current, optimistic))
      queryClient.setQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey, (current) =>
        current?.map((row) => (row.id === threadId ? { ...row, asks: Math.max(0, row.asks - 1) } : row)),
      )
      return () => {
        if (previousItems) queryClient.setQueryData(itemsKey, previousItems)
        if (previousThreads) queryClient.setQueryData(crewThreadsQuery.queryKey, previousThreads)
      }
    },
    accepted: () => {
      void queryClient.invalidateQueries({ queryKey: itemsKey })
      void queryClient.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
    },
    failed: (error, _input, retry) => {
      if (isMainUnavailable(error)) {
        if (onMainUnavailable) onMainUnavailable()
        else hud.error(crewErrorText(error))
        return
      }
      if (isStaleRev(error)) void queryClient.invalidateQueries({ queryKey: itemsKey })
      hud.error(`Couldn't send answer: ${crewErrorText(error)}`, retry)
    },
  })
}

export function useStopThread(threadId: string) {
  const queryClient = useQueryClient()
  const mutation = useMutation({
    mutationFn: async () => {
      await api(`/api/crew/threads/${encodeURIComponent(threadId)}/stop`, { method: "POST" })
    },
    onMutate: async () => {
      const previous = queryClient.getQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey)
      if (previous) {
        queryClient.setQueryData<CrewThreadSummary[]>(
          crewThreadsQuery.queryKey,
          previous.map((row) => (row.id === threadId ? { ...row, working: false } : row)),
        )
      }
      return { previous }
    },
    onError: (error, _vars, context) => {
      if (context?.previous) queryClient.setQueryData(crewThreadsQuery.queryKey, context.previous)
      hud.error(`Couldn't stop thread: ${crewErrorText(error)}`, isMainUnavailable(error) ? undefined : () => mutation.mutate())
    },
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
      void queryClient.invalidateQueries({ queryKey: crewThreadItemsQuery(threadId).queryKey })
    },
  })
  return mutation
}

export function useContinueThread(threadId: string) {
  const queryClient = useQueryClient()
  const mutation = useMutation({
    mutationFn: async () => {
      await api(`/api/crew/threads/${encodeURIComponent(threadId)}/continue`, { method: "POST" })
    },
    onError: (error) => {
      hud.error(`Couldn't continue thread: ${crewErrorText(error)}`, isMainUnavailable(error) ? undefined : () => mutation.mutate())
    },
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
      void queryClient.invalidateQueries({ queryKey: crewThreadItemsQuery(threadId).queryKey })
    },
  })
  return mutation
}
