import { useQuery } from "@tanstack/react-query"
import { Link, useNavigate, useSearch } from "@tanstack/react-router"
import { useEffect, useRef, useState } from "react"
import { Banner } from "@/components/kit/feedback"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { applyHint, moveHint, type ComposerHint } from "@/features/conversation/composer-hints"
import { ComposerHintsMenu } from "@/features/conversation/composer-hints-menu"
import type { ThreadItem } from "@/features/conversation/model"
import { ThreadView } from "@/features/conversation/thread-view"
import { projectLabel, useCrewAgents, type CrewAgent } from "@/features/crew/queries"
import { identityQuery, useMachines } from "@/features/machines/queries"
import { quiet, value as underlined, word as bold } from "@/features/sessions/galley"
import { projectDirectory } from "@/features/sessions/git"
import { helperCount, sessionLabel, treeSessions } from "@/features/sessions/group"
import { Picker } from "@/features/sessions/picker"
import { useListedSessions } from "@/features/sessions/queries"
import { sessionGlyphState } from "@/features/sessions/session-status"
import { StickyHead } from "@/features/shell/column-head"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { LOCAL } from "@/lib/api"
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
  itemText,
  openAsks,
  threadTurns,
  useAnswerThreadItem,
  useContinueThread,
  useCrewThreads,
  useDeleteThread,
  useOlderThreadItems,
  usePostThreadItem,
  useStopThread,
  type CrewItem,
  type CrewThreadSummary,
} from "./queries"
import { HandoffRow, NoticeRow, SaveRow, SummaryRow, UsedRow, WakeRow, type Handoff } from "./rows"

const settled = "flex min-h-(--row-h) items-center text-(length:--t-meta) text-(--text2)"

function BuildRow({ body }: { body: Record<string, unknown> }) {
  const sessionId = typeof body.session_id === "string" ? body.session_id : ""
  const { sessions } = useListedSessions()
  const tree = treeSessions(sessions)
  const session = sessionId ? tree.find((row) => row.id === sessionId) : undefined
  if (session) {
    const helpers = helperCount(session, tree)
    const state = sessionGlyphState(session)
    const word = state === "needsYou" ? "needs you" : state === "running" ? "working" : "done"
    return (
      <Link to="/sessions/$machine/$sessionId" params={{ machine: session.machine, sessionId: session.id }}
        className="flex min-w-0 flex-col border-l-2 border-(--text) py-(--s1) ps-(--s5) text-(length:--t-small) leading-5 hover:bg-(--press) focus-visible:bg-(--press)">
        <span className={cn("truncate font-[650]", underlined)}>{sessionLabel(session)}</span>
        <span className="truncate text-(length:--t-meta) text-(--text2)">
          Build · <span className={cn(word !== "done" && "font-bold text-(--text)")}>{word}</span>
          {[helpers ? plural(helpers, "helper") : undefined, basename(projectDirectory(session)), session.machineName].filter(Boolean).map((part) => ` · ${part}`)}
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
      out.push({ kind: "user_message_chunk", seq: item.seq, data: { text: { text: itemText(item) } } })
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
      out.push({ kind: "crew-settled", seq: item.seq, data: { item, answer: answerValue(item, items) } })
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
  machineName,
  onAnswer,
}: {
  asks: CrewItem[]
  agents: CrewAgent[]
  disabled: boolean
  machineName: (id: string) => string
  onAnswer: (seq: number, value: string) => void
}) {
  const [replyText, setReplyText] = useState("")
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
              setReplyText("")
              onAnswer(ask.seq, trimmed)
            }}>
              <input aria-label="Answer" value={replyText} disabled={disabled} onChange={(event) => setReplyText(event.target.value)}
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
  const { threads } = useCrewThreads()
  const detailQuery = useQuery(crewThreadQuery(threadId))
  const thread = detailQuery.data ?? threads.find((row) => row.id === threadId)
  if (!thread) {
    if (detailQuery.isPending) return null
    return (
      <div className="px-(--origin) py-(--s7) text-(length:--t-body) text-(--text2)">
        No such thread.
      </div>
    )
  }
  return <Conversation key={thread.id} thread={thread} />
}

function Conversation({ thread }: { thread: CrewThreadSummary }) {
  const { allAgents } = useCrewAgents()
  const itemsQuery = useQuery(crewThreadItemsQuery(thread.id))
  const items = itemsQuery.data?.items ?? []
  const machines = useMachines()
  const identity = useQuery(identityQuery).data
  const navigate = useNavigate()
  const phone = useIsPhone()
  const scrollRef = useRef<HTMLDivElement>(null)
  const inputRef = useRef<HTMLTextAreaElement>(null)
  const dockRef = useRef<HTMLDivElement>(null)
  const [draft, setDraft] = useState("")
  const [to, setTo] = useState("")
  const [caret, setCaret] = useState(0)
  const [hintIndex, setHintIndex] = useState(0)
  const [hintsClosed, setHintsClosed] = useState(false)
  const [asked, setAsked] = useState(false)
  const [mainUnavailable, setMainUnavailable] = useState(false)

  const onMainUnavailable = () => setMainUnavailable(true)
  const postItem = usePostThreadItem(thread.id, onMainUnavailable)
  const answerItem = useAnswerThreadItem(thread.id, onMainUnavailable)
  const stopThread = useStopThread(thread.id)
  const continueThread = useContinueThread(thread.id)
  const loadOlder = useOlderThreadItems(thread.id)
  const firstSeq = items[0]?.seq ?? 1
  const deleteThread = useDeleteThread()
  const [confirmDelete, setConfirmDelete] = useState(false)

  useEffect(() => {
    const el = dockRef.current
    if (!el) return
    const update = () => scrollRef.current?.style.setProperty("--composer-h", `${el.offsetHeight}px`)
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
  const canSend = Boolean(draft.trim()) && !mainUnavailable

  const pickHint = (chosen: ComposerHint) => {
    const head = applyHint(draft.slice(0, caret), chosen)
    const next = head + draft.slice(caret).replace(/^ /, "")
    setDraft(next)
    setCaret(head.length)
    setHintIndex(0)
    requestAnimationFrame(() => {
      inputRef.current?.focus()
      inputRef.current?.setSelectionRange(head.length, head.length)
    })
  }

  const submit = () => {
    const text = draft.trim()
    if (!text) return setAsked(true)
    if (mainUnavailable) return
    const targetIds = named.length ? named : to ? [to] : undefined
    setDraft("")
    setAsked(false)
    setHintsClosed(true)
    postItem.mutate({ text, to: targetIds })
  }

  const contextStartSeq = shown && selectedTurn
    ? (activeReceipt?.context_start_seq ?? items.find((item) => item.kind === "message")?.seq)
    : undefined
  const viewItems = toViewItems(items, contextStartSeq)

  return (
    <div className="relative flex h-full min-h-0">
      <div className="relative flex min-h-0 min-w-0 flex-1 flex-col bg-(--window)">
        <StickyHead back="/agents" actions={<>
          {membersWithTurns.length > 0 && (
            <button type="button" aria-pressed={Boolean(shown)} className={cn(quiet, "shrink-0 max-[760px]:hidden")} onClick={toggleContext}>Context</button>
          )}
          {thread.working && (
            <button type="button" className={cn(bold, "shrink-0 self-center max-[760px]:hidden")} onClick={() => stopThread.mutate()}>Stop</button>
          )}
          <Menu>
            <MenuTrigger render={<button type="button" className={cn(quiet, "shrink-0")} />}>More</MenuTrigger>
            <MenuContent align="end">
              {phone && membersWithTurns.length > 0 && <MenuItem onClick={toggleContext}>Context</MenuItem>}
              {phone && thread.working && <MenuItem onClick={() => stopThread.mutate()}>Stop</MenuItem>}
              <MenuItem onClick={() => setConfirmDelete(true)}>Delete thread</MenuItem>
            </MenuContent>
          </Menu>
        </>}>
          <span className="contents max-[760px]:hidden"><Faces agents={agents} size={24} /></span>
          <h1 tabIndex={-1} className="min-w-0 truncate text-(length:--t-body) font-[650]">{thread.title || "Untitled thread"}</h1>
        </StickyHead>
        <ConfirmAlert open={confirmDelete} onOpenChange={setConfirmDelete}>
          {confirmDelete && <ConfirmAlertContent title={`Delete ${thread.title || "this thread"}?`}
            description="Running replies stop and the thread leaves your list."
            destructiveLabel="Delete"
            onConfirm={() => { setConfirmDelete(false); deleteThread.mutate(thread.id); void navigate({ to: "/agents" }) }} />}
        </ConfirmAlert>

        <div ref={scrollRef} tabIndex={0} aria-label="Conversation"
          className="min-h-0 min-w-0 flex-1 overflow-auto px-(--origin) pt-(--s5) pb-[calc(var(--composer-h,0px)+16px)] text-(length:--t-chat) leading-[1.6] [&_.md]:text-(length:--t-chat) [&_.md]:leading-[1.6]">
          <div className="w-full max-w-(--measure) [&_[data-slot=answer-actions]]:hidden">
            {firstSeq > 1 && (
              <div data-slot="earlier-history" className="mb-(--s5) flex min-h-(--row-h) items-center justify-center">
                <button type="button" className={quiet} disabled={loadOlder.isPending} onClick={() => {
                  // Keep the reader's place: Safari has no scroll anchoring for prepended rows.
                  const el = scrollRef.current
                  const from = el ? el.scrollHeight - el.scrollTop : 0
                  loadOlder.mutate(firstSeq, { onSuccess: () => requestAnimationFrame(() => { if (el) el.scrollTop = el.scrollHeight - from }) })
                }}>Load earlier messages</button>
              </div>
            )}
            <ThreadView items={viewItems} machine={LOCAL} sessionId={thread.id} pinRequests
              custom={(viewItem) => {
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
                  const { item, answer } = viewItem.data as { item: CrewItem; answer?: string }
                  if (item.kind === "build_request") {
                    const objective = typeof item.body.objective === "string" ? item.body.objective : ""
                    const verdict = answer === "allow" ? "Allowed" : answer === "deny" ? "Denied" : answer ? `Answered ${answer}` : "Answered"
                    return <p role="status" className={settled}>{verdict}{objective ? `: ${objective}` : ""}</p>
                  }
                  return <p role="status" className={settled}>Answered: {answer ?? "—"}</p>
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
                  return <SaveRow id={memoryId} who={name(item.author_id)} action={action} fallbackText={fallbackText} />
                }
                if (item.kind === "summary") {
                  const text = itemText(item)
                  return text ? <SummaryRow text={text} /> : null
                }
                if (item.kind === "notice") {
                  const text = itemText(item)
                  const canContinue = item.body.can_continue === true || /stopped after/i.test(text)
                  return <NoticeRow text={text} canContinue={canContinue && !mainUnavailable} onContinue={() => continueThread.mutate()} />
                }
                return null
              }}
            />
          </div>
        </div>

        <div className="pointer-events-none absolute inset-x-0 bottom-0 z-10 flex flex-col">
          <div ref={dockRef} className="pointer-events-auto flex w-full flex-col bg-(--bg)">
            <ThreadAskDock asks={asks} agents={allAgents} disabled={mainUnavailable} machineName={machineName}
              onAnswer={(seq, value) => answerItem.mutate({ seq, value })} />
            {mainUnavailable && (
              <div className="px-(--origin) pt-(--s3)">
                <div className="w-full max-w-(--measure)">
                  <Banner tone="warn" action={<button type="button" className={bold} onClick={() => setMainUnavailable(false)}>Retry</button>}>
                    Main is unavailable. Reading still works, but sending is paused until Main reconnects.
                  </Banner>
                </div>
              </div>
            )}
            <div className="px-(--origin) pt-(--s4) pb-[max(var(--s2),env(safe-area-inset-bottom))]">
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
                        placeholder={mainUnavailable ? "Main is unavailable — sending is paused…" : "Message"}
                        value={draft}
                        disabled={mainUnavailable}
                        aria-controls={hints.length > 0 ? "thread-hints-list" : undefined}
                        aria-activedescendant={hints.length > 0 ? `thread-hints-list-${activeHint}` : undefined}
                        onSelect={(event) => setCaret(event.currentTarget.selectionStart)}
                        onChange={(event) => {
                          setAsked(false)
                          setDraft(event.currentTarget.value)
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
                          if (event.key === "Enter" && !event.shiftKey && (!phone || event.metaKey || event.ctrlKey)) {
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
                      disabled={mainUnavailable}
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
                        onPick={setTo} />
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
