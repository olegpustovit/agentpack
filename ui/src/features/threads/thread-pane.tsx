import { contextActions, pasteText } from "@/components/kit/context-actions"
import { useQuery } from "@tanstack/react-query"
import { Link, Navigate, useNavigate, useRouter, useSearch } from "@tanstack/react-router"
import { useEffect, useRef, useState } from "react"
import { useStickToBottom } from "@/features/conversation/stick-to-bottom"
import { Banner, Pending, RowSkeleton, Working } from "@/components/kit/feedback"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { moveHint, type ComposerHint } from "@/features/conversation/composer-hints"
import { ComposerHintsMenu, insertComposerHint } from "@/features/conversation/composer-hints-menu"
import type { ThreadItem } from "@/features/conversation/model"
import { quoteMessage, ThreadView } from "@/features/conversation/thread-view"
import { charterUndo, crewErrorText, projectLabel, useCrewAgents, useUpdateAgent, type CrewAgent } from "@/features/crew/queries"
import { agentsQuery } from "@/features/agents/queries"
import { identityQuery, useMachines } from "@/features/machines/queries"
import { quiet, value as underlined, word as bold } from "@/features/sessions/galley"
import { projectDirectory } from "@/features/sessions/git"
import { buildList, sessionLabel } from "@/features/sessions/group"
import { Picker } from "@/features/sessions/picker"
import { useListedSessions } from "@/features/sessions/queries"
import { sessionGlyphState } from "@/features/sessions/session-status"
import { StickyHead } from "@/features/shell/column-head"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { ApiError, LOCAL, traceOf } from "@/lib/api"
import { newIntentID } from "@/lib/intent"
import { basename, harnessName, plural } from "@/lib/format"
import { cn } from "@/lib/utils"
import { mentioned, mentionHints } from "./context"
import { Face, Faces } from "./faces"
import { Inspector } from "./inspector"
import {
  answerValue,
  crewReceiptQuery,
  crewThreadItemsQuery,
  crewThreadQuery,
  isAnswered,
  loadThreadSends,
  provisionalThread,
  readThreadDraft,
  threadPlaceholder,
  useClaimThread,
  writeThreadDraft,
  itemText,
  openAsks,
  optimisticMessage,
  threadTurns,
  useAnswerThreadItem,
  useContinueThread,
  useCrewThreads,
  useDeleteThread,
  useOlderThreadItems,
  usePostThreadItem,
  useSetThreadHarness,
  useStopThread,
  type CrewItem,
} from "./queries"
import { HandoffRow, NoticeRow, SaveRow, SummaryRow, UsedRow, WakeRow, type Handoff } from "./rows"

const settled = "flex min-h-(--row-h) items-center text-(length:--t-meta) text-(--text2)"

function BuildRow({ body }: { body: Record<string, unknown> }) {
  const sessionId = typeof body.session_id === "string" ? body.session_id : ""
  const { sessions } = useListedSessions()
  const session = sessionId ? sessions.find((row) => row.id === sessionId) : undefined
  if (session) {
    const chats = buildList(sessions).families.get(session.id)?.chats.length ?? 0
    const state = sessionGlyphState(session)
    const word = state === "needsYou" ? "needs you" : state === "running" ? "working" : "done"
    return (
      <Link to="/sessions/$machine/$sessionId" params={{ machine: session.machine, sessionId: session.id }}
        className="flex min-w-0 flex-col border-l-2 border-(--text) py-(--s1) ps-(--s5) text-(length:--t-small) leading-5 hover:bg-(--press) focus-visible:bg-(--press)">
        <span className={cn("truncate font-[650]", underlined)}>{sessionLabel(session)}</span>
        <span className="truncate text-(length:--t-meta) text-(--text2)">
          Build · <span className={cn(word !== "done" && "font-bold text-(--text)")}>{word}</span>
          {[chats ? plural(chats, "chat") : undefined, basename(projectDirectory(session)), session.machineName].filter(Boolean).map((part) => ` · ${part}`)}
        </span>
      </Link>
    )
  }
  const title = typeof body.title === "string" ? body.title : sessionId || "Build"
  const state = typeof body.state === "string" ? body.state : "done"
  const machine = typeof body.machine === "string" ? body.machine : LOCAL
  const result = typeof body.result === "string" ? body.result : ""
  const inner = (
    <>
      <span className={cn("truncate font-[650]", sessionId && underlined)}>{title}</span>
      <span className="truncate text-(length:--t-meta) text-(--text2)">
        Build · <span className={cn(state !== "done" && state !== "completed" && "font-bold text-(--text)")}>{state}</span>
        {result && ` · ${result}`}
      </span>
    </>
  )
  const cls = "flex min-w-0 flex-col border-l-2 border-(--text) py-(--s1) ps-(--s5) text-(length:--t-small) leading-5"
  return sessionId ? (
    <Link to="/sessions/$machine/$sessionId" params={{ machine, sessionId }} className={cn(cls, "hover:bg-(--press) focus-visible:bg-(--press)")}>{inner}</Link>
  ) : <div className={cls}>{inner}</div>
}

function toViewItems(items: CrewItem[], contextStartSeq?: number): ThreadItem[] {
  let speaker: string | undefined
  const out: ThreadItem[] = []
  for (const item of items) {
    if (contextStartSeq !== undefined && item.seq === contextStartSeq) {
      out.push({ kind: "context-start", seq: item.seq - 0.7 })
    }
    if (item.kind === "answer") continue
    if (item.kind === "message" && item.author_kind === "owner") {
      speaker = undefined
      out.push({ kind: "user_message_chunk", seq: item.seq, pending: item.pending && !item.failure, data: { text: { text: itemText(item) } } })
      if (item.failure) out.push({ kind: "crew-post-failed", seq: item.seq + 0.1, data: item.failure })
      continue
    }
    if (item.kind === "message" && item.author_kind === "agent") {
      if (item.author_id !== speaker) {
        speaker = item.author_id
        out.push({ kind: "author", seq: item.seq - 0.5, data: { by: speaker, turnId: item.turn_id ?? String(item.seq) } })
      }
      out.push({ kind: "agent_message_chunk", seq: item.seq, data: { by: item.author_id, text: { text: itemText(item) } } })
      continue
    }
    if (item.kind === "question" || item.kind === "build_request") {
      if (!isAnswered(item, items)) continue
      out.push({ kind: "crew-settled", seq: item.seq, data: { item, answer: answerValue(item, items), pending: items.some((row) => row.pending && row.kind === "answer" && row.reply_to === item.seq) } })
      continue
    }
    out.push({ kind: `crew-${item.kind}`, seq: item.seq, data: item })
  }
  return out
}

function buildScopeText(body: Record<string, unknown>, machineName: (id: string) => string): string | undefined {
  if (typeof body.scope === "string" && body.scope) return body.scope
  const parts: string[] = []
  const project = typeof body.project_key === "string" ? projectLabel(body.project_key) : ""
  const machine = typeof body.machine === "string" ? machineName(body.machine) : ""
  if (project && machine) parts.push(`${project} on ${machine}`)
  else if (project) parts.push(project)
  if (typeof body.harness === "string" && body.harness) parts.push(harnessName(body.harness))
  if (typeof body.done_when === "string" && body.done_when) parts.push(`done when ${body.done_when}`)
  return parts.length ? parts.join(" · ") : undefined
}

function ThreadAskDock({
  asks,
  agents,
  disabled,
  draftKey,
  machineName,
  onAnswer,
}: {
  asks: CrewItem[]
  agents: CrewAgent[]
  disabled: boolean
  draftKey: string
  machineName: (id: string) => string
  onAnswer: (seq: number, value: string) => void
}) {
  const [replyText, setReplyText] = useState(() => readThreadDraft(draftKey))
  const ask = asks[0]
  if (!ask) return null
  const asker = agents.find((agent) => agent.id === ask.author_id)
  const count = asks.length > 1 ? `1 of ${asks.length}` : undefined

  if (ask.kind === "build_request") {
    const objective = typeof ask.body.objective === "string" ? ask.body.objective : typeof ask.body.summary === "string" ? ask.body.summary : ""
    const scope = buildScopeText(ask.body, machineName)
    return (
      <section aria-label="Requests from the agent" data-slot="pinned-requests" className="max-h-[50dvh] overflow-auto px-(--origin) max-[760px]:px-0">
        <div className="w-full max-w-(--measure)">
          <div data-slot="permission-card" data-ui="request.permission" role="group" aria-label="Permission request: start_build" tabIndex={-1} className="slab p-(--s6)">
            <div className="flex flex-wrap items-center gap-x-(--s6) gap-y-(--s4)">
              <div className="min-w-0 flex-1 basis-72">
                <div className="flex items-start gap-(--s4)">
                  {asker && <Face agent={asker} size={24} state="needs" />}
                  <p className="text-(length:--t-head) leading-tight font-[650] tracking-[-.01em]">{asker?.name ?? "The agent"} wants to start a build</p>
                  {count && <span role="status" className="shrink-0 text-(length:--t-small) leading-5">{count}</span>}
                </div>
                {objective && <pre data-slot="permission-command" className="mt-(--s2) max-h-32 overflow-auto font-(family-name:--mono) text-(length:--t-small) whitespace-pre-wrap break-words">{objective}</pre>}
                {scope && <p data-slot="permission-scope" className="mt-(--s2) text-(length:--t-meta)">{scope}</p>}
              </div>
              <div className="flex shrink-0 flex-wrap items-center justify-end gap-(--s4) max-[760px]:w-full">
                <Button type="button" variant="default" disabled={disabled} onClick={() => onAnswer(ask.seq, "deny")}
                  className="cursor-pointer text-(length:--t-small) font-bold max-[760px]:h-11 max-[760px]:flex-1 pointer-coarse:h-11">Not now</Button>
                <Button type="button" variant="primary" disabled={disabled} onClick={() => onAnswer(ask.seq, "allow")}
                  className="cursor-pointer text-(length:--t-small) font-bold max-[760px]:h-11 max-[760px]:flex-1 pointer-coarse:h-11">Start</Button>
              </div>
            </div>
          </div>
        </div>
      </section>
    )
  }

  const question = typeof ask.body.question === "string" ? ask.body.question : typeof ask.body.prompt === "string" ? ask.body.prompt : "Input needed"
  const options = Array.isArray(ask.body.options) ? ask.body.options.filter((v): v is string => typeof v === "string") : []
  return (
    <section aria-label="Requests from the agent" data-slot="pinned-requests" className="max-h-[50dvh] overflow-auto px-(--origin) max-[760px]:px-0">
      <div className="w-full max-w-(--measure)">
        <div data-slot="elicitation-card" data-ui="request.ask" className="slab p-(--s6)">
          <p className="mb-(--s2) flex items-center gap-(--s4) text-(length:--t-small)">{asker && <Face agent={asker} size={24} state="needs" />}{asker?.name ?? "The agent"} asks</p>
          <div className="flex items-start gap-(--s4)">
            <p className="text-(length:--t-head) leading-tight font-[650] tracking-[-.01em]">{question}</p>
            {count && <span role="status" className="shrink-0 text-(length:--t-small) leading-5">{count}</span>}
          </div>
          {options.length > 0 ? (
            <div className="mt-(--s3) flex flex-wrap gap-(--s2)">
              {options.map((option) => (
                <Button key={option} type="button" variant="default" disabled={disabled} onClick={() => onAnswer(ask.seq, option)}>
                  {option}
                </Button>
              ))}
            </div>
          ) : (
            <form className="mt-(--s3) flex gap-(--s3)" onSubmit={(event) => {
              event.preventDefault()
              const trimmed = replyText.trim()
              if (!trimmed || disabled) return
              onAnswer(ask.seq, trimmed)
            }}>
              <input aria-label="Answer" value={replyText} disabled={disabled} onChange={(event) => { setReplyText(event.target.value); writeThreadDraft(draftKey, event.target.value) }}
                placeholder="Your answer" className="h-(--ctl) min-w-0 flex-1 border-b-2 border-(--text) bg-(--bg) px-(--s3) text-(length:--t-body) outline-none" />
              <Button type="submit" variant="primary" disabled={disabled || !replyText.trim()}>Answer</Button>
            </form>
          )}
        </div>
      </div>
    </section>
  )
}

export function ThreadPane({ threadId }: { threadId: string }) {
  const resolved = readThreadDraft(threadId + "/resolved")
  return resolved ? <Navigate to="/agents/t/$threadId" params={{ threadId: resolved }} replace /> : <Conversation key={threadId} threadId={threadId} />
}

// "Auto · Codex" or the forced harness; Auto lets agentpack choose by sign-in and what is left of each limit.
function HarnessPicker({ thread, turnId = "" }: { thread: { id: string; harness?: string }; turnId?: string }) {
  const picked = useQuery({ ...crewReceiptQuery(thread.id, turnId), enabled: Boolean(turnId) }).data?.harness
  const accounts = useQuery(agentsQuery(LOCAL)).data ?? []
  const set = useSetThreadHarness(thread.id)
  const forced = thread.harness ?? ""
  const choices = accounts.filter((a) => a.installed && a.signedIn && a.harness !== "shell").map((a) => a.harness)
  if (forced && !choices.includes(forced)) choices.push(forced)
  return (
    <Menu>
      <MenuTrigger render={<button type="button" aria-label="Coding agent" className={cn(quiet, "shrink-0 max-[760px]:hidden")} />}>
        <Pending pending={set.isPending}>{forced ? harnessName(forced) : picked ? `Auto · ${harnessName(picked)}` : "Auto"}</Pending>
      </MenuTrigger>
      <MenuContent align="end">
        <MenuItem onClick={() => set.mutate("")}>{!forced && "✓ "}Auto</MenuItem>
        {choices.map((id) => <MenuItem key={id} onClick={() => set.mutate(id)}>{forced === id && "✓ "}{harnessName(id)}</MenuItem>)}
      </MenuContent>
    </Menu>
  )
}

function Conversation({ threadId }: { threadId: string }) {
  const [provisional] = useState(() => provisionalThread(threadId))
  const { threads } = useCrewThreads()
  const detail = useQuery({ ...crewThreadQuery(threadId), enabled: !provisional })
  const known = threads.find((row) => row.id === threadId) ?? detail.data
  const thread = known ?? threadPlaceholder(threadId, provisional)
  const { allAgents } = useCrewAgents()
  const updateAgent = useUpdateAgent()
  const itemsQuery = useQuery({ ...crewThreadItemsQuery(threadId), enabled: !provisional })
  const [queued] = useState(() => loadThreadSends(threadId).map((send, index) => optimisticMessage(send, index + 1)))
  const items = itemsQuery.data?.items ?? queued
  const machines = useMachines()
  const identity = useQuery(identityQuery).data
  const navigate = useNavigate()
  const router = useRouter()
  const phone = useIsPhone()
  const scrollRef = useRef<HTMLDivElement>(null)
  const contentRef = useRef<HTMLDivElement>(null)
  const stickRef = useStickToBottom(scrollRef, contentRef, Boolean(provisional) || !itemsQuery.isPending)
  const inputRef = useRef<HTMLTextAreaElement>(null)
  const dockRef = useRef<HTMLDivElement>(null)
  const [draft, setDraft] = useState(() => readThreadDraft(threadId))
  const changeDraft = (value: string) => {
    setDraft(value)
    writeThreadDraft(threadId, value)
  }
  const [to, setTo] = useState(() => readThreadDraft(threadId + "/to"))
  const [caret, setCaret] = useState(0)
  const [hintIndex, setHintIndex] = useState(0)
  const [hintsClosed, setHintsClosed] = useState(false)
  const [asked, setAsked] = useState(false)
  const unavailable = Boolean(thread.archived_at) || (!known && !provisional && detail.error instanceof ApiError && detail.error.status === 404)
  const postItem = usePostThreadItem(threadId, Boolean(provisional))
  const claim = useClaimThread(threadId, (created) => {
    if (router.state.location.pathname === "/agents/t/" + threadId) {
      void navigate({ to: "/agents/t/$threadId", params: { threadId: created.id }, replace: true })
    }
  })
  const replayed = useRef(false)
  useEffect(() => {
    if (replayed.current) return
    replayed.current = true
    for (const send of loadThreadSends(threadId)) postItem.mutate(send, send.id)
    if (provisional) claim.mutate(provisional)
  }, [claim, postItem, provisional, threadId])
  const answerItem = useAnswerThreadItem(thread.id)
  const stopThread = useStopThread(thread.id)
  const continueThread = useContinueThread(thread.id)
  const loadOlder = useOlderThreadItems(thread.id)
  const firstSeq = items.find((item) => !item.pending)?.seq ?? 1
  const deleteThread = useDeleteThread()
  const [confirmDelete, setConfirmDelete] = useState(false)

  useEffect(() => {
    const el = dockRef.current
    if (!el) return
    const update = () => {
      scrollRef.current?.style.setProperty("--composer-h", `${el.offsetHeight}px`)
      if (stickRef.current && scrollRef.current) scrollRef.current.scrollTop = scrollRef.current.scrollHeight
    }
    update()
    const observer = new ResizeObserver(update)
    observer.observe(el)
    return () => observer.disconnect()
  }, [])

  useEffect(() => {
    const input = inputRef.current
    if (!input) return
    input.style.height = "auto"
    input.style.height = `${Math.min(input.scrollHeight, 180)}px`
  }, [draft])

  const agents = thread.members
    .map((id) => allAgents.find((agent) => agent.id === id))
    .filter((agent): agent is CrewAgent => agent !== undefined)
  const lead = agents.find((agent) => agent.id === thread.lead) ?? agents[0]
  const others = agents.filter((agent) => agent.id !== lead?.id)

  const { context: open } = useSearch({ strict: false }) as { context?: string }
  const inspect = (context?: string) => void navigate({ to: ".", search: context ? { context } : {}, replace: true })

  const replies = threadTurns(items)
  const memberIdsWithTurns = new Set(replies.map((turn) => turn.agent))
  const membersWithTurns = agents.filter((agent) => memberIdsWithTurns.has(agent.id))
  const [openAgent, openSeq] = (open ?? "").split("@")
  const shown = membersWithTurns.find((agent) => agent.id === openAgent)
  const selectedTurn = shown && (openSeq
    ? replies.find((row) => row.agent === shown.id && (String(row.seq) === openSeq || row.turnId === openSeq))
    : replies.findLast((row) => row.agent === shown.id))
  const activeReceipt = useQuery({
    ...crewReceiptQuery(thread.id, selectedTurn?.turnId ?? ""),
    enabled: Boolean(shown && selectedTurn),
  }).data
  const toggleContext = () => inspect(shown ? undefined : replies.at(-1)?.agent)

  const name = (id: string) => allAgents.find((agent) => agent.id === id)?.name ?? id
  const machineName = (nodeId: string) => {
    if (identity && (nodeId === LOCAL || nodeId === identity.node.id)) return identity.node.name
    return machines.find((m) => m.id === nodeId)?.name ?? nodeId
  }

  const asks = openAsks(items)
  const firstLabel = agents.length > 1 && lead ? `${lead.name}, lead` : lead?.name ?? ""
  const named = mentioned(draft, agents)
  // An @name in the draft wins over the picker, so it never goes to the lead instead.
  const addressee = named.length ? named.map(name).join(", ") : to ? name(to) : firstLabel
  const hints = hintsClosed ? [] : mentionHints(draft.slice(0, caret), agents.map((agent) => agent.name))
  const activeHint = Math.min(hintIndex, Math.max(hints.length - 1, 0))
  const canSend = Boolean(draft.trim()) && !unavailable

  const pickHint = (chosen: ComposerHint) => {
    setHintIndex(0)
    insertComposerHint(inputRef.current, draft, caret, chosen, (value, at) => {
      changeDraft(value)
      setCaret(at)
    })
  }

  const submit = () => {
    const text = draft.trim()
    if (!text) return setAsked(true)
    if (unavailable) return
    const targetIds = named.length ? named : to ? [to] : undefined
    changeDraft("")
    setAsked(false)
    setHintsClosed(true)
    const id = newIntentID()
    stickRef.current = true
    if (scrollRef.current) scrollRef.current.scrollTop = scrollRef.current.scrollHeight
    postItem.mutate({ id, text, to: targetIds }, id)
  }

  const contextStartSeq = shown && selectedTurn
    ? (activeReceipt?.context_start_seq ?? items.find((item) => item.kind === "message")?.seq)
    : undefined
  const viewItems = toViewItems(items, contextStartSeq)
  const workingAgent = thread.working_agent && name(thread.working_agent)
  const activeTurn = itemsQuery.data?.turns?.findLast((turn) => turn.agent_id === thread.working_agent && !turn.ended_at)
  const workSince = Date.parse(activeTurn?.started_at || thread.last_item?.at || thread.updated_at)
  const lastTurn = itemsQuery.data?.turns?.at(-1)
  const failedAgent = !thread.working && (lastTurn?.status === "failed" || lastTurn?.status === "interrupted") ? name(lastTurn.agent_id) ?? "The agent" : undefined
  const error = !known && !provisional ? detail.error : itemsQuery.isError && !itemsQuery.data ? itemsQuery.error : undefined
  const trace = traceOf(error)
  const finish = (text: string, pending?: boolean) => <p role="status" className={settled}><Pending pending={Boolean(pending)}>{text}</Pending></p>

  return (
    <div className="relative flex h-full min-h-0">
      <div className="relative flex min-h-0 min-w-0 flex-1 flex-col bg-(--window)">
        <StickyHead back="/agents" actions={<>
          {membersWithTurns.length > 0 && (
            <button type="button" aria-pressed={Boolean(shown)} className={cn(quiet, "shrink-0 max-[760px]:hidden")} onClick={toggleContext}>Context</button>
          )}
          {known && !thread.archived_at && <HarnessPicker thread={thread} turnId={lastTurn?.id} />}
          {thread.working && (
            <button type="button" className={cn(bold, "shrink-0 self-center max-[760px]:hidden")} onClick={() => stopThread.mutate(undefined)}>Stop</button>
          )}
          {(known || phone && membersWithTurns.length > 0) && <Menu>
            <MenuTrigger render={<button type="button" className={cn(quiet, "shrink-0")} />}>More</MenuTrigger>
            <MenuContent align="end">
              {phone && membersWithTurns.length > 0 && <MenuItem onClick={toggleContext}>Context</MenuItem>}
              {phone && thread.working && <MenuItem onClick={() => stopThread.mutate(undefined)}>Stop</MenuItem>}
              {known && <MenuItem onClick={() => setConfirmDelete(true)}>Delete thread</MenuItem>}
            </MenuContent>
          </Menu>}
        </>}>
          <span className="contents max-[760px]:hidden"><Faces agents={agents} size={24} /></span>
          <h1 tabIndex={-1} className="min-w-0 truncate text-(length:--t-body) font-[650]">{thread.title || (detail.isPending ? "Thread" : "Untitled thread")}</h1>
        </StickyHead>
        <ConfirmAlert open={confirmDelete} onOpenChange={setConfirmDelete}>
          {confirmDelete && <ConfirmAlertContent title={`Delete ${thread.title || "this thread"}?`}
            description="Running replies stop and the thread leaves your list."
            destructiveLabel="Delete"
            onConfirm={() => { setConfirmDelete(false); deleteThread.mutate(thread.id); void navigate({ to: "/agents" }) }} />}
        </ConfirmAlert>

        <div ref={scrollRef} data-motion="transcript" tabIndex={0} aria-label="Conversation"
          className="min-h-0 min-w-0 flex-1 overflow-auto px-(--origin) pt-(--s5) pb-[calc(var(--composer-h,0px)+16px)] text-(length:--t-chat) leading-[1.6] [&_.md]:text-(length:--t-chat) [&_.md]:leading-[1.6]">
          <div ref={contentRef} className="w-full max-w-(--measure) [&_[data-slot=answer-actions]]:hidden">
            {!provisional && (detail.isPending && !known || itemsQuery.isPending && !itemsQuery.data) && !error && <RowSkeleton lines={2} className="px-0" />}
            {error && !unavailable && <p role="alert" className={settled}>
              Couldn't load thread: {crewErrorText(error)}{trace && <> · <code>{trace}</code></>}
              <button type="button" className={cn(quiet, "ms-(--s3)")} onClick={() => void (known ? itemsQuery.refetch() : detail.refetch())}>Retry</button>
            </p>}
            {firstSeq > 1 && (
              <div data-slot="earlier-history" className="mb-(--s5) flex min-h-(--row-h) items-center justify-center">
                <button type="button" className={quiet} onClick={() => {
                  if (loadOlder.isPending) return
                  // Keep the reader's place: Safari has no scroll anchoring for prepended rows.
                  const el = scrollRef.current
                  const from = el ? el.scrollHeight - el.scrollTop : 0
                  loadOlder.mutate(firstSeq, undefined, { onSuccess: () => requestAnimationFrame(() => { if (el) el.scrollTop = el.scrollHeight - from }) })
                }}>Load earlier messages</button>
                {loadOlder.isPending && <RowSkeleton className="flex-1" />}
              </div>
            )}
            <ThreadView items={viewItems} machine={LOCAL} sessionId={thread.id} pinRequests
              onQuote={unavailable ? undefined : (text) => {
                changeDraft(draft + (draft ? "\n\n" : "") + quoteMessage(text) + "\n")
                inputRef.current?.focus()
              }}
              custom={(viewItem) => {
                if (viewItem.kind === "crew-post-failed") {
                  const { error, retry } = viewItem.data as NonNullable<CrewItem["failure"]>
                  const trace = traceOf(error)
                  return <p role="alert" className={settled}>Couldn't send message: {crewErrorText(error)}{trace && <> · <code>{trace}</code></>}
                    <button type="button" className={cn(quiet, "ms-(--s3)")} onClick={retry}>Retry</button>
                  </p>
                }
                if (viewItem.kind === "context-start") {
                  return <p className="border-t-2 border-(--text) text-(length:--t-meta) font-semibold">{shown?.name}'s context starts here</p>
                }
                if (viewItem.kind === "author") {
                  const data = viewItem.data as { by: string; turnId: string }
                  const agent = allAgents.find((row) => row.id === data.by)
                  const seq = Math.round((viewItem.seq ?? 0) + 0.5)
                  const pressed = Boolean(selectedTurn && selectedTurn.seq === seq && data.by === openAgent)
                  return agent && (
                    <p className="flex items-center gap-(--s5) text-(length:--t-body) font-[650]">
                      <Link to="/agents/crew/$id" params={{ id: agent.id }} className="inline-flex items-center gap-(--s3) hover:bg-(--press)">
                        <span aria-hidden className="flex"><Face agent={agent} size={24} /></span>{agent.name}
                      </Link>
                      {shown && (
                        <button type="button" aria-pressed={pressed} onClick={() => inspect(`${agent.id}@${seq}`)}
                          className={cn("cursor-pointer text-(length:--t-meta) font-normal hover:bg-(--press) max-[760px]:min-h-11", pressed ? cn("font-bold", underlined) : "text-(--text2)")}>
                          {pressed ? "Shown in context" : "Show context"}
                        </button>
                      )}
                    </p>
                  )
                }
                if (viewItem.kind === "crew-settled") {
                  const { item, answer, pending } = viewItem.data as { item: CrewItem; answer?: string; pending?: boolean }
                  if (item.kind === "build_request") {
                    const objective = typeof item.body.objective === "string" ? item.body.objective : ""
                    const verdict = answer === "allow" ? "Allowed" : answer === "deny" ? "Denied" : answer ? `Answered ${answer}` : "Answered"
                    return finish(verdict + (objective ? ": " + objective : ""), pending)
                  }
                  return finish("Answered: " + (answer ?? "—"), pending)
                }
                if (!viewItem.kind.startsWith("crew-")) return
                const item = viewItem.data as CrewItem
                if (item.kind === "build") return <BuildRow body={item.body} />
                if (item.kind === "handoff") {
                  const handoff: Handoff = {
                    from: typeof item.body.from === "string" ? item.body.from : item.author_id,
                    to: typeof item.body.to === "string" ? item.body.to : "",
                    objective: typeof item.body.objective === "string" ? item.body.objective : "",
                    done_when: typeof item.body.done_when === "string" ? item.body.done_when : undefined,
                    state: typeof item.body.state === "string" ? item.body.state : undefined,
                    messages: Array.isArray(item.body.messages) ? item.body.messages as { by: string; text: string }[] : undefined,
                  }
                  return <HandoffRow handoff={handoff} name={name} />
                }
                if (item.kind === "wake") {
                  const trigger = typeof item.body.name === "string" ? item.body.name
                    : typeof item.body.trigger === "string" ? item.body.trigger
                    : typeof item.body.kind === "string" ? item.body.kind : "wake"
                  return <WakeRow trigger={trigger} />
                }
                if (item.kind === "memory_used") {
                  const ids = Array.isArray(item.body.ids) ? item.body.ids.filter((v): v is string => typeof v === "string") : []
                  return <UsedRow ids={ids} />
                }
                if (item.kind === "memory") {
                  const memoryId = typeof item.body.memory_id === "string" ? item.body.memory_id : ""
                  const action = typeof item.body.action === "string" ? item.body.action : undefined
                  const fallbackText = typeof item.body.text === "string" ? item.body.text : undefined
                  return <SaveRow id={memoryId} who={name(item.author_id)} action={action} fallbackText={fallbackText} skill={typeof item.body.name === "string" ? item.body.name : undefined} />
                }
                if (item.kind === "summary") {
                  const text = itemText(item)
                  return text ? <SummaryRow text={text} /> : null
                }
                if (item.kind === "notice") {
                  const text = itemText(item)
                  const canContinue = item.body.can_continue === true || /stopped after/i.test(text)
                  const continued = items.some((row) => row.kind === "handoff" && row.reply_to === item.seq && row.op_id?.startsWith("continue:"))
                  const pending = continueThread.isPending && continueThread.input === item.seq
                  const undo = charterUndo(item, allAgents)
                  return <NoticeRow onUndo={undo && (() => updateAgent.mutate(undo))} text={text} pending={pending} canContinue={canContinue && !continued && !pending && !unavailable} onContinue={() => continueThread.mutate(item.seq)} />
                }
                return null
              }}
            />
            {claim.error && provisional ? (
              <Banner tone="danger" action={<Button variant="ghost" onClick={() => claim.mutate(provisional)}>Retry</Button>}>
                Couldn't start thread: {crewErrorText(claim.error)} {traceOf(claim.error) && <code>{traceOf(claim.error)}</code>}
              </Banner>
            ) : claim.isPending ? <Working label="Starting thread" since={claim.submittedAt} /> : thread.working && asks.length === 0 && (
              <Working label={workingAgent ? workingAgent + " is working" : "Working"} since={Number.isNaN(workSince) ? undefined : workSince} />
            )}
            {failedAgent && <p role="alert" className={settled}>{failedAgent} couldn't reply. Send again to retry.</p>}
          </div>
        </div>

        <div className="pointer-events-none absolute inset-x-0 bottom-0 z-10 flex flex-col">
          <div ref={dockRef} className="pointer-events-auto flex w-full flex-col bg-(--bg)">
            <ThreadAskDock key={asks[0]?.seq} draftKey={threadId + "/answer/" + asks[0]?.seq} asks={asks} agents={allAgents} disabled={unavailable} machineName={machineName}
              onAnswer={(seq, value) => answerItem.mutate({ seq, value })} />
            {unavailable && (
              <div className="px-(--origin) pt-(--s3)">
                <Banner className="max-w-(--measure)">{thread.archived_at ? "Read-only" : "No such thread."}</Banner>
              </div>
            )}
            <div {...contextActions(() => unavailable ? [] : [{ label: "Paste", disabled: !navigator.clipboard?.readText, run: () => pasteText(inputRef.current, changeDraft) }])} className="px-(--origin) pt-(--s4) pb-[max(var(--s2),env(safe-area-inset-bottom))]">
              <div className="flex w-full max-w-(--measure) flex-col">
                <div className="relative flex min-h-(--ctl-h) flex-col gap-(--s2)">
                  <ComposerHintsMenu id="thread-hints-list" activeIndex={activeHint} title="Agents" hints={hints} onPick={pickHint} />
                  <div className="flex items-end gap-(--s4) border-b-2 border-(--edge) py-(--s1)">
                    <div className="relative min-w-0 flex-1">
                      <textarea
                        ref={inputRef}
                        id="thread-message"
                        data-ui="composer.message"
                        aria-label="Message"
                        rows={1}
                        placeholder="Message"
                        value={draft}
                        disabled={unavailable}
                        aria-controls={hints.length > 0 ? "thread-hints-list" : undefined}
                        aria-activedescendant={hints.length > 0 ? `thread-hints-list-${activeHint}` : undefined}
                        onSelect={(event) => setCaret(event.currentTarget.selectionStart)}
                        onChange={(event) => {
                          setAsked(false)
                          changeDraft(event.currentTarget.value)
                          setCaret(event.currentTarget.selectionStart)
                          setHintIndex(0)
                          setHintsClosed(false)
                        }}
                        onKeyDown={(event) => {
                          if (event.nativeEvent.isComposing || event.keyCode === 229) return
                          if (hints.length > 0) {
                            const move = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0
                            if (move) {
                              event.preventDefault()
                              setHintIndex(moveHint(activeHint, move, hints.length))
                              return
                            }
                            if (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey)) {
                              event.preventDefault()
                              pickHint(hints[activeHint]!)
                              return
                            }
                            if (event.key === "Escape") {
                              event.preventDefault()
                              setHintsClosed(true)
                              return
                            }
                          }
                          if (event.key === "Enter" && !event.shiftKey ) {
                            event.preventDefault()
                            if (!event.repeat) submit()
                          }
                        }}
                        className="relative block field-sizing-content min-h-7 max-h-45 w-full resize-none border-0 bg-transparent py-0.5 text-(length:--t-chat) leading-6 text-(--text) caret-(--signal-text) outline-none! placeholder:text-(--text2)"
                      />
                    </div>
                    <button
                      type="button"
                      data-ui="composer.send"
                      aria-disabled={!canSend}
                      disabled={unavailable}
                      className="inline-flex h-(--ctl) shrink-0 cursor-pointer items-center px-(--s2) text-(length:--t-body) font-[650] text-(--text) hover:bg-(--press) aria-disabled:cursor-default aria-disabled:text-(--text2) aria-disabled:hover:bg-transparent"
                      onClick={submit}
                    >
                      Send
                    </button>
                  </div>
                </div>
                {asked && !draft.trim() && <p role="status" className="pt-(--s2) text-(length:--t-meta) text-(--text2)">Write a message first.</p>}
                <div data-slot="composer-controls" className="mt-(--s2) flex min-h-(--ctl) min-w-0 items-center gap-5 text-(length:--t-small) [&_button]:text-(length:--t-small)">
                  <span className="flex shrink-0 items-center gap-(--s2)">To{" "}
                    {agents.length > 1 && !named.length ? (
                      <Picker label="To" className={underlined} value={addressee} current={to}
                        items={[{ value: "", label: firstLabel }, ...others.map((agent) => ({ value: agent.id, label: agent.name, icon: <Face agent={agent} size={20} /> }))]}
                        onPick={(value) => { setTo(value); writeThreadDraft(threadId + "/to", value) }} />
                    ) : <span>{addressee}</span>}
                  </span>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
      {shown && selectedTurn && (
        <Inspector threadId={thread.id} members={membersWithTurns} agent={shown} turn={selectedTurn} onPick={inspect} onClose={() => inspect()} />
      )}
    </div>
  )
}
