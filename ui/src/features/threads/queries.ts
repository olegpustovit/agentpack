import { queryOptions, useQuery, useQueryClient, type QueryClient } from "@tanstack/react-query"
import { useSyncExternalStore } from "react"
import { useRouter } from "@tanstack/react-router"
import { api, ApiError, LOCAL } from "@/lib/api"
import { hud } from "@/lib/hud"
import { newIntentID, useIntent } from "@/lib/intent"
import { loadSending, saveSending, sendingKey } from "@/lib/sending"
import { array, boolean, number, object, optional, string, stringList } from "@/lib/validate"
import { crewAgentsQuery, crewErrorText, isStaleRev, useCrewAgents, useCrewAvailable, type CrewAgent } from "@/features/crew/queries"
import { identityQuery } from "@/features/machines/queries"
import { projectDirectory } from "@/features/sessions/git"
import { lastActivity, sessionLabel } from "@/features/sessions/group"
import { useListedSessions } from "@/features/sessions/queries"
import { sessionGlyphState } from "@/features/sessions/session-status"
import { basename } from "@/lib/format"
import { crewRoute, referenceHints, sessionTag, tagSessionIds, type SessionRef } from "./context"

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
  /** How the latest turn ended when it failed or was stopped (failed, interrupted). Older gateways omit it. */
  last_turn?: string
  builds: ThreadBuildRef[]
  archived_at?: string
  summary?: string
  summary_through?: number
  /** The forced harness and model of this thread; empty means Auto. Older gateways omit both. */
  harness?: string
  model?: string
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
  failure?: { error: Error; retry: () => void }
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
  /** Why agentpack picked this harness, such as "62% left". */
  harness_reason?: string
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
    last_turn: optional(raw.last_turn, `${path}.last_turn`, string) || undefined,
    builds,
    archived_at: optional(raw.archived_at, `${path}.archived_at`, string) || undefined,
    summary: optional(raw.summary, `${path}.summary`, string) || undefined,
    summary_through: optional(raw.summary_through, `${path}.summary_through`, number),
    harness: optional(raw.harness, `${path}.harness`, string) || undefined,
    model: optional(raw.model, `${path}.model`, string) || undefined,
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
    harness_reason: optional(raw.harness_reason ?? raw.reason, "crew.receipt.harness_reason", string) || undefined,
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
    if (!item.pending && item.seq === serverItem.seq) return false
    return true
  })
  const confirmed = [...filtered.filter((item) => !item.pending), serverItem].toSorted((a, b) => a.seq - b.seq)
  const items = [...confirmed, ...filtered.filter((item) => item.pending).map((item, index) => ({ ...item, seq: (confirmed.at(-1)?.seq ?? 0) + index + 1 }))]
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
      return readThreads(await api<unknown>("/api/crew/threads", { signal: AbortSignal.timeout(15_000) }))
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) return []
      throw error
    }
  },
  staleTime: 15_000,
})

export const crewThreadQuery = (id: string) =>
  queryOptions({
    queryKey: ["crew", "thread", id] as const,
    queryFn: async (): Promise<CrewThreadSummary> =>
      readThreadDetail(await api<unknown>(`/api/crew/threads/${encodeURIComponent(id)}`, { signal: AbortSignal.timeout(15_000) })),
    staleTime: 15_000,
    retry: (count, error) => !(error instanceof ApiError && error.status === 404) && count < 2,
  })

const ITEMS_PAGE = 200

/** Without a cursor the server answers with the latest page. */
async function fetchItems(id: string, after?: number, limit = ITEMS_PAGE): Promise<ThreadItemsPage> {
  const query: Record<string, string> = { limit: String(limit) }
  if (after !== undefined) query.after = String(after)
  return readItemsPage(await api<unknown>(`/api/crew/threads/${encodeURIComponent(id)}/items`, { query, signal: AbortSignal.timeout(15_000) }))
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
  const confirmed = [...bySeq.values()].toSorted((a, b) => a.seq - b.seq)
  const known = new Set(confirmed.map((item) => item.op_id))
  const pending = loaded().filter((item) => item.pending && !known.has(item.op_id))
  return { ...page, items: [...confirmed, ...pending.map((item, index) => ({ ...item, seq: (confirmed.at(-1)?.seq ?? 0) + index + 1 }))] }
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
      readReceipt(await api<unknown>(`/api/crew/threads/${encodeURIComponent(threadId)}/turns/${encodeURIComponent(turnId)}/receipt`, { signal: AbortSignal.timeout(15_000) })),
    staleTime: Infinity,
    retry: (count, error) => !(error instanceof ApiError && error.status === 404) && count < 1,
  })

export const crewProgressQuery = (threadId: string, turnId: string) =>
  queryOptions({
    queryKey: ["crew", "progress", threadId, turnId] as const,
    enabled: Boolean(turnId),
    queryFn: async ({ signal }) => {
      const value = await api<unknown>(`/api/crew/threads/${encodeURIComponent(threadId)}/progress`, {
        signal: AbortSignal.any([signal, AbortSignal.timeout(5_000)]),
      })
      if (value === undefined) return null
      const progress = object(value, "crew.progress")
      return string(progress.turn_id, "crew.progress.turn_id") === turnId ? string(progress.text, "crew.progress.text") : null
    },
    refetchInterval: ({ state }) => state.error instanceof ApiError && state.error.status === 404 ? false : state.error ? 10_000 : 2_000,
    retry: false,
  })

/** The step the open thread's pane is polling (crewProgressQuery), so its sidebar row acts the same turn out. */
export function useLiveStep(threadId: string) {
  const cache = useQueryClient().getQueryCache()
  return useSyncExternalStore((change) => cache.subscribe(change), () =>
    cache.findAll({ queryKey: ["crew", "progress", threadId], type: "active" }).map((query) => query.state.data as string | null | undefined).find(Boolean) ?? undefined)
}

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

type NewThread = { title: string; agents: string[]; lead: string; wanted?: string }
/** A file attached to an owner's message, stored with the thread on its gateway. */
export type CrewImage = { sha: string; name?: string; mime?: string; width?: number; height?: number }
type ThreadSend = { id: string; text: string; images?: CrewImage[]; to?: string[]; reply_to?: number }
export const crewBlobSrc = (threadId: string, sha: string) => `/api/crew/threads/${encodeURIComponent(threadId)}/blobs/${sha}` as const
export const threadDraftKey = (id: string) => "agentpack:draft:crew/" + id
const pendingKey = (id: string) => sendingKey(LOCAL, "crew-" + id)

export function readThreadDraft(key: string) {
  try { return sessionStorage.getItem(threadDraftKey(key)) ?? "" } catch { return "" }
}

export function writeThreadDraft(key: string, value: string) {
  try {
    if (value) sessionStorage.setItem(threadDraftKey(key), value)
    else sessionStorage.removeItem(threadDraftKey(key))
  } catch { /* Storage may be unavailable. */ }
}

export function provisionalThread(id: string) {
  const stored = readThreadDraft(id + "/claim")
  if (!stored) return undefined
  try { return JSON.parse(stored) as NewThread } catch { return undefined }
}

export function saveProvisionalThread(id: string, input: NewThread, first: ThreadSend) {
  writeThreadDraft(id + "/claim", JSON.stringify(input))
  saveSending(pendingKey(id), [first])
}

export function loadThreadSends(id: string): ThreadSend[] {
  return loadSending<ThreadSend>(pendingKey(id))
}

export function threadPlaceholder(id: string, input?: NewThread): CrewThreadSummary {
  return {
    id, title: input?.title ?? "", lead: input?.lead ?? "", members: input?.agents ?? [],
    project_key: "", asks: 0, working: false, working_builds: 0, builds: [], rev: 0, created_at: "", updated_at: "",
  }
}

function postThreadMessage(threadId: string, { id: op_id, text, images, to, reply_to }: ThreadSend) {
  return api<unknown>(`/api/crew/threads/${encodeURIComponent(threadId)}/items`, {
    method: "POST", body: { op_id, text, images, to, reply_to }, signal: AbortSignal.timeout(15_000),
  }).then(readPostItemResult)
}

/** Sends a chat message that opens with @Agent to that agent's Crew thread; the chat's own agent never sees it. */
export function tellAgent(client: QueryClient, route: { thread: string; agent: string; name: string }, text: string, id = newIntentID()) {
  postThreadMessage(route.thread, { id, text, to: [route.agent] }).then(() => {
    hud.success("Sent to " + route.name)
    void client.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
  }, (error) => hud.error("Couldn't send to " + route.name + ": " + crewErrorText(error), () => tellAgent(client, route, text, id), error))
}

export function useClaimThread(id: string, onClaim: (thread: CrewThreadSummary) => void) {
  const client = useQueryClient()
  const router = useRouter()
  return useIntent({
    scope: { id },
    request: (input: NewThread) => client.fetchQuery({
      queryKey: ["crew", "claim", id], staleTime: Infinity, retry: false,
      queryFn: async () => {
        // shortcut: the create API assigns an ID, so a response lost before this checkpoint can leave an empty thread.
        const checkpoint = readThreadDraft(id + "/created")
        let { agents, lead } = input
        if (!checkpoint && !lead) {
          const crew = await client.fetchQuery(crewAgentsQuery)
          const active = crew.agents.filter((agent) => !agent.retired_at)
          lead = (active.find((agent) => agent.id === input.wanted) ?? active[0])?.id ?? ""
          if (!lead) throw new Error("Choose an agent first.")
          agents = [lead]
        }
        const thread = checkpoint ? readThreadDetail(JSON.parse(checkpoint)) : readThreadDetail(await api<unknown>("/api/crew/threads", {
          method: "POST", body: { title: input.title, agents, lead }, signal: AbortSignal.timeout(15_000),
        }))
        writeThreadDraft(id + "/created", JSON.stringify(thread))
        const queued = loadThreadSends(id)
        const items: CrewItem[] = []
        const turns: CrewTurnSummary[] = []
        for (const send of queued) {
          const { item, turn } = await postThreadMessage(thread.id, send)
          items.push({ ...item, op_id: item.op_id ?? send.id })
          if (turn) turns.push(turn)
        }
        return { thread, items, turns }
      },
    }),
    accepted: ({ thread, items, turns }) => {
      const draft = readThreadDraft(id)
      if (draft) writeThreadDraft(thread.id, draft)
      writeThreadDraft(thread.id + "/to", readThreadDraft(id + "/to"))
      writeThreadDraft(id + "/to", "")
      const remaining = loadThreadSends(id).filter((item) => !items.some((sent) => sent.op_id === item.id))
      if (remaining.length) saveSending(pendingKey(thread.id), [...loadThreadSends(thread.id), ...remaining])
      saveSending(pendingKey(id), [])
      writeThreadDraft(id, "")
      writeThreadDraft(id + "/claim", "")
      writeThreadDraft(id + "/created", "")
      writeThreadDraft(id + "/resolved", thread.id)
      const last = items.at(-1)
      const visible: CrewThreadSummary = {
        ...thread, working: turns.length > 0 || thread.working, working_agent: turns.at(-1)?.agent_id ?? thread.working_agent,
        last_item: last && { ...last, text: itemText(last) }, updated_at: last?.at || thread.updated_at,
      }
      client.setQueryData(crewThreadQuery(thread.id).queryKey, visible)
      client.setQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey, (current) => [visible, ...(current ?? []).filter((row) => row.id !== thread.id)])
      client.setQueryData<ThreadItemsPage>(crewThreadItemsQuery(thread.id).queryKey, { items, turns, high_water: last?.seq ?? 0 })
      void client.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
      onClaim(visible)
    },
    failed: (error, _input, retry) => {
      if (router.state.location.pathname !== "/agents/t/" + id) hud.error("Couldn't start thread: " + crewErrorText(error), retry, error)
    },
  })
}

export function useDeleteThread() {
  const client = useQueryClient()
  return useIntent({
    request: (id: string) => api(`/api/crew/threads/${encodeURIComponent(id)}`, { method: "DELETE", signal: AbortSignal.timeout(15_000) }),
    apply: (id) => {
      void client.cancelQueries({ queryKey: crewThreadsQuery.queryKey }, { revert: false })
      const previous = client.getQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey)?.find((row) => row.id === id)
      client.setQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey, (rows) => rows?.filter((row) => row.id !== id))
      return () => {
        if (previous) client.setQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey, (rows) => [previous, ...(rows ?? []).filter((row) => row.id !== id)])
      }
    },
    failed: (error, _id, retry) => hud.error("Couldn't delete thread: " + crewErrorText(error), retry, error),
    accepted: (_result, id) => {
      client.removeQueries({ queryKey: crewThreadQuery(id).queryKey })
      client.removeQueries({ queryKey: crewThreadItemsQuery(id).queryKey })
      void client.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
    },
  })
}

/** Force a harness for one thread, or "" for Auto. */
export function useSetThreadHarness(threadId: string) {
  const client = useQueryClient()
  const put = (patch: Partial<CrewThreadSummary>) => {
    client.setQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey, (rows) => rows?.map((row) => row.id === threadId ? { ...row, ...patch } : row))
    client.setQueryData<CrewThreadSummary>(crewThreadQuery(threadId).queryKey, (row) => row && { ...row, ...patch })
  }
  const current = () => client.getQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey)?.find((row) => row.id === threadId)
    ?? client.getQueryData<CrewThreadSummary>(crewThreadQuery(threadId).queryKey)
  return useIntent({
    request: async (harness: string) => readThreadDetail(await api<unknown>(`/api/crew/threads/${encodeURIComponent(threadId)}`, {
      method: "PATCH", body: { harness, model: "", rev: current()?.rev ?? 0 }, signal: AbortSignal.timeout(15_000),
    })),
    apply: (harness) => {
      const previous = current()
      if (!previous) return
      put({ harness: harness || undefined, model: undefined })
      return () => put({ harness: previous.harness, model: previous.model })
    },
    failed: (error, _harness, retry) => {
      if (isStaleRev(error)) void client.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
      const old = error instanceof ApiError && (error.status === 404 || error.status === 400)
      hud.error((old ? "Couldn't change coding agent (Needs update): " : "Couldn't change coding agent: ") + crewErrorText(error), retry, error)
    },
    accepted: (thread) => {
      put({ harness: thread.harness, model: thread.model, rev: thread.rev })
      void client.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
    },
  })
}

export function useOlderThreadItems(threadId: string) {
  const queryClient = useQueryClient()
  return useIntent({
    request: (first: number) => olderThreadItems(threadId, first),
    accepted: (older, first) => {
      queryClient.setQueryData<ThreadItemsPage>(crewThreadItemsQuery(threadId).queryKey, (current) =>
        current && { ...current, items: [...older, ...current.items.filter((item) => item.seq >= first)] },
      )
    },
    failed: (error, _first, retry) => hud.error(`Couldn't load earlier messages: ${crewErrorText(error)}`, retry, error),
  })
}

export function usePostThreadItem(threadId: string, provisional: boolean) {
  const client = useQueryClient()
  const itemsKey = crewThreadItemsQuery(threadId).queryKey
  return useIntent({
    scope: { id: "crew-post:" + threadId },
    request: async (input: ThreadSend) => {
      if (!provisional) return postThreadMessage(threadId, input)
    },
    apply: (send) => {
      const op_id = send.id
      const saved = loadThreadSends(threadId)
      if (!saved.some((item) => item.id === op_id)) saveSending(pendingKey(threadId), [...saved, send])
      client.setQueryData<ThreadItemsPage>(itemsKey, (page) => page?.items.some((item) => !item.pending && item.op_id === op_id)
        ? page : mergeOptimisticItem(page, optimisticMessage(send, (page?.items.at(-1)?.seq ?? 0) + 1)))
    },
    accepted: (result, { id: op_id }) => {
      if (!result) return
      const { item, turn } = result
      saveSending(pendingKey(threadId), loadThreadSends(threadId).filter((item) => item.id !== op_id))
      client.setQueryData<ThreadItemsPage>(itemsKey, (page) => {
        const next = reconcileServerItem(page, { ...item, op_id: item.op_id ?? op_id })
        return turn ? { ...next, turns: [...(next.turns ?? []).filter((row) => row.id !== turn.id), turn] } : next
      })
      const update = (row: CrewThreadSummary): CrewThreadSummary => ({
        ...row, working: Boolean(turn) || row.working, working_agent: turn?.agent_id ?? row.working_agent,
        last_item: { seq: item.seq, at: item.at, author_kind: item.author_kind, author_id: item.author_id, kind: item.kind, text: itemText(item) },
        updated_at: item.at || row.updated_at,
      })
      client.setQueryData<CrewThreadSummary>(crewThreadQuery(threadId).queryKey, (row) => row && update(row))
      client.setQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey, (rows) => rows?.map((row) => row.id === threadId ? update(row) : row))
      void client.invalidateQueries({ queryKey: itemsKey })
      void client.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
    },
    failed: (error, input, retry) => {
      const pending = client.getQueryData<ThreadItemsPage>(itemsKey)?.items.find((item) => item.pending && item.op_id === input.id)
      if (pending) {
        client.setQueryData<ThreadItemsPage>(itemsKey, (page) => page && { ...page, items: page.items.map((row) => row.id === pending.id ? { ...row, failure: { error, retry } } : row) })
      } else {
        hud.error("Couldn't send message: " + crewErrorText(error), retry, error)
      }
    },
  })
}

export function optimisticMessage(send: ThreadSend, seq: number): CrewItem {
  return {
    id: "pending-" + send.id, seq, at: new Date().toISOString(), author_kind: "owner", author_id: "owner",
    kind: "message", body: { text: send.text, images: send.images }, to: send.to ?? [], reply_to: send.reply_to, op_id: send.id, pending: true,
  }
}

export function useAnswerThreadItem(threadId: string) {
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
        queryClient.setQueryData<ThreadItemsPage>(itemsKey, (page) => page && { ...page, items: page.items.filter((item) => item.op_id !== op_id) })
        const previous = previousThreads?.find((row) => row.id === threadId)
        if (previous) queryClient.setQueryData<CrewThreadSummary[]>(crewThreadsQuery.queryKey, (rows) => rows?.map((row) => row.id === threadId ? { ...row, asks: row.asks + 1 } : row))
      }
    },
    accepted: (_result, { seq }) => {
      writeThreadDraft(threadId + "/answer/" + seq, "")
      void queryClient.invalidateQueries({ queryKey: itemsKey })
      void queryClient.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
    },
    failed: (error, _input, retry) => {
      if (isStaleRev(error)) void queryClient.invalidateQueries({ queryKey: itemsKey })
      hud.error("Couldn't send answer: " + crewErrorText(error), retry, error)
    },
  })
}

export function useStopThread(threadId: string) {
  const client = useQueryClient()
  const detail = crewThreadQuery(threadId).queryKey
  const list = crewThreadsQuery.queryKey
  return useIntent({
    request: (_input: undefined) => api(`/api/crew/threads/${encodeURIComponent(threadId)}/stop`, { method: "POST", signal: AbortSignal.timeout(15_000) }),
    apply: () => {
      const previous = client.getQueryData<CrewThreadSummary>(detail) ?? client.getQueryData<CrewThreadSummary[]>(list)?.find((row) => row.id === threadId)
      if (!previous) return
      const setWorking = (working: boolean) => {
        client.setQueryData<CrewThreadSummary>(detail, (row) => row && { ...row, working })
        client.setQueryData<CrewThreadSummary[]>(list, (rows) => rows?.map((row) => row.id === threadId ? { ...row, working } : row))
      }
      setWorking(false)
      return () => setWorking(previous.working)
    },
    failed: (error, _input, retry) => hud.error("Couldn't stop thread: " + crewErrorText(error), retry, error),
    accepted: () => {
      void client.invalidateQueries({ queryKey: detail })
      void client.invalidateQueries({ queryKey: list })
      void client.invalidateQueries({ queryKey: crewThreadItemsQuery(threadId).queryKey })
    },
  })
}

export function useContinueThread(threadId: string) {
  const client = useQueryClient()
  const items = crewThreadItemsQuery(threadId).queryKey
  return useIntent({
    request: async (_seq: number) => readPostItemResult(await api(`/api/crew/threads/${encodeURIComponent(threadId)}/continue`, { method: "POST", signal: AbortSignal.timeout(15_000) })),
    accepted: ({ item }) => {
      client.setQueryData<ThreadItemsPage>(items, (page) => reconcileServerItem(page, item))
      void client.invalidateQueries({ queryKey: crewThreadsQuery.queryKey })
      void client.invalidateQueries({ queryKey: crewThreadQuery(threadId).queryKey })
      void client.invalidateQueries({ queryKey: items })
    },
    failed: (error, _seq, retry) => hud.error("Couldn't continue thread: " + crewErrorText(error), retry, error),
  })
}

/** The @ picker every composer shares: Crew agents (a thread's members first), then sessions; and pasted session IDs as tags. */
export function useReferences() {
  const { agents } = useCrewAgents()
  const { sessions } = useListedSessions()
  const identity = useQuery(identityQuery).data
  const { threads } = useCrewThreads()
  const refs = sessions.map((session): SessionRef => {
    const state = sessionGlyphState(session)
    return {
      id: session.id,
      node: session.machine === LOCAL && identity ? identity.node.id : session.machine,
      label: sessionLabel(session),
      detail: [state === "needsYou" ? "needs you" : state === "running" ? "working" : "", basename(projectDirectory(session)), session.machineName].filter(Boolean).join(" · "),
      attention: state === "needsYou" ? 0 : state === "running" ? 1 : 2,
      at: Date.parse(lastActivity(session) ?? "") || 0,
    }
  })
  return {
    hints: (before: string, members: string[] = []) => referenceHints(before, [...new Set([...members, ...agents.map((agent) => agent.name)])], refs),
    // The agent cannot see the chat, so the post links back to it, as the tell_agent tool does.
    route: (text: string, sessionId: string) => {
      const route = crewRoute(text, agents, threads, sessionId)
      const ref = refs.find((row) => row.id === sessionId)
      return route && { ...route, text: ref ? `${text}\n\nFrom ${sessionTag(ref)}` : text }
    },
    tag: (text: string) => tagSessionIds(text, (id) => refs.find((ref) => ref.id === id)),
  }
}
