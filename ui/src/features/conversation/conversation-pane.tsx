import { sessionMenuActions } from "@/features/sessions/context-actions"
import { SessionActionAlert } from "@/features/sessions/session-action-alert"
import { projectDirectory } from "@/features/sessions/git"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { lazy, Suspense, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react"
import { projectPage, usePendingSessionMoves, useSessionCommands } from "@/features/sessions/actions"
import { RowSheet, type SheetState } from "@/features/sessions/session-sheets"
import { Section } from "@/components/kit/data"
import { MenuItem } from "@/components/kit/overlays"
import { Banner, LoadError, Pending, RowSkeleton } from "@/components/kit/feedback"
import { FieldError } from "@/components/kit/forms"
import { Button } from "@/components/ui/button"
import { InlineRename } from "@/features/sessions/inline-rename"
import { sessionRules } from "@/features/sessions/rules"
import type { ListedSession } from "@/features/sessions/group"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { chatShellsQuery } from "@/features/terminal/chat-shells"
import { rememberChatTerminal, takeChatTerminalCommand, terminalCommandEvent, type TerminalCommand, type TerminalRequest } from "@/features/terminal/shortcuts"
import { useRetryStart, useStartSession } from "@/features/sessions/start"
import { sessionLabel } from "@/features/sessions/group"
import { FromChat } from "@/features/sessions/session-row"
import { sessionsQuery } from "@/features/sessions/queries"
import { chatLifecycle, openWaits, waitingDetail } from "@/features/sessions/session-status"
import { useEventsConnected } from "@/features/events/use-events"
import { identityQuery, useMachines } from "@/features/machines/queries"
import type { SessionInfo } from "@/lib/api-types"
import { basename, harnessName, plural, relativeTime } from "@/lib/format"
import { liveGoal } from "@/lib/goal"
import { useNow } from "@/lib/use-now"
import { cacheBuildID, restoreChatQuery } from "@/lib/persist"
import { useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { api, ApiError, LOCAL, traceOf } from "@/lib/api"
import { use as trackUse } from "@/lib/telemetry"
import { configQuery } from "@/lib/config"
import { archiveUnavailableMessage, conversationEventsQuery, conversationErrorMessage, conversationNeedsUpdate, mergeConversationPages, type ConversationPage } from "./queries"
import type { NoticePayload, PromptFrom, ThreadItem } from "./model"
import { helperSubagents, isOpenRequest } from "./reducer"
import { latestUserPrompt, quoteMessage, signInNotice, ThreadView } from "./thread-view"
import { ElicitationCard, PermissionCard } from "./request-cards"
import { FromThread } from "@/features/threads/from-thread"
import { StickyHead } from "@/features/shell/column-head"
import { quiet, word } from "@/features/sessions/galley"
import { cn } from "@/lib/utils"
import { GoalPill, parseGoalCommand, useGoalActions, type GoalAction } from "./goal-sheet"
import { SubagentCard, subagentRunning } from "./subagent-card"
import { ConversationInspector } from "./conversation-inspector"
import { useConversationStream, useHistoryPaging, type DerivedState } from "./conversation-log"
import { useChatConfig } from "./chat-config"
import { ChatActionsMenu, GitInspectorSections, branchLine, useSessionGit } from "./session-git"
import { advertises, agentCommands } from "./composer-hints"
import { listDiffChanges } from "./diff-summary"
import { retryPromptInput } from "./composer-attach"
import { chatTiming, Composer, startingQueue, useComposer, withSending } from "./composer"

const TerminalPanel = lazy(() => import("@/features/terminal/terminal-panel"))

const GoalSheet = lazy(() => import("./goal-editor").then((module) => ({ default: module.GoalSheet })))
const ReviewPane = lazy(() => import("./review-pane").then((module) => ({ default: module.ReviewPane })))

// One remembered choice for every chat, closed by default; the panel never opens by itself.
const INSPECTOR_KEY = "agentpack.inspector"

type PlanEntry = { id?: string; status?: string; content?: string }

function currentPlan(items: ThreadItem[]): PlanEntry[] {
  let plan: PlanEntry[] = []
  for (const item of items) {
    if (item.kind === "plan") plan = (item.data as { entries?: PlanEntry[] } | undefined)?.entries ?? []
  }
  return plan
}

export function RequestDock({ items, machine, sessionId, agent, who, scope }: { items: ThreadItem[]; machine: string; sessionId: string; agent: string; who?: ReactNode; scope?: string }) {
  const [answered, setAnswered] = useState<number[]>([])
  // An answered request leaves at once, so the next one (or nothing) shows while the answer travels.
  const open = items.filter(isOpenRequest)
  const pending = open.filter((item) => !answered.includes(item.seq!))
  const first = pending[0]?.seq
  const [selected, setSelected] = useState(first)
  const selectedItem = selected === undefined ? undefined : items.find((item) => item.seq === selected)
  // A message sent after it dismissed the request (Send now does that): nothing is left to report.
  const dismissed = selected !== undefined && (selectedItem?.data as { inactive?: boolean } | undefined)?.inactive === true &&
    items.some((item) => item.kind === "user_message_chunk" && (item.seq ?? 0) > selected)
  const resolvedElsewhere = selected !== undefined && selectedItem && !dismissed &&
    (selectedItem.kind === "permission" || selectedItem.kind === "elicitation") &&
    !isOpenRequest(selectedItem) && !answered.includes(selected)
  const active = pending.findIndex((item) => item.seq === selected)
  const index = active < 0 ? 0 : active
  // The initial log can contain only history. Select an item when a new request reaches this view.
  if ((selected === undefined || !selectedItem || dismissed || answered.includes(selected)) && selected !== first && active < 0) {
    setSelected(first)
  }
  if (!open.length && !resolvedElsewhere) return null
  return (
    <section aria-label="Requests from the agent" data-slot="pinned-requests" hidden={!open.length && !resolvedElsewhere} className="max-h-[50dvh] overflow-auto px-(--origin) max-[760px]:px-0">
      <div className="w-full max-w-(--measure)">
      {resolvedElsewhere && (
        <div className="flex flex-wrap items-center gap-4 px-(--margin) py-2 text-(length:--t-meta)">
          <span role="status">{(selectedItem.data as { resolved?: boolean }).resolved ? "Answered elsewhere" : "Request is no longer active"}</span>
          <button type="button" className="min-h-(--ctl) font-semibold" onClick={() => setSelected(first)}>{pending.length ? "Show next request" : "Dismiss"}</button>
        </div>
      )}
      {open.map((item) => {
        const position = pending.indexOf(item)
        function onAnswer(active: boolean) {
          if (item.seq === undefined) return
          const seq = item.seq
          // A failed answer rolls back: bring its card, with the error, back in front.
          if (!active) setSelected(seq)
          setAnswered((current) => {
            const other = current.filter((id) => id !== seq)
            return active ? [...other, seq] : other
          })
        }
        return (
          <div key={item.seq} hidden={resolvedElsewhere || (position !== index && !answered.includes(item.seq!))}>
            {item.kind === "permission"
              ? <PermissionCard item={item} machine={machine} sessionId={sessionId} agent={agent} scope={scope} who={who} count={pending.length > 1 ? `${index + 1} of ${pending.length}` : undefined} onAnswer={onAnswer} />
              : <ElicitationCard item={item} machine={machine} sessionId={sessionId} agent={agent} who={who} count={pending.length > 1 ? `${index + 1} of ${pending.length}` : undefined} onAnswer={onAnswer} />}
          </div>
        )
      })}
      </div>
    </section>
  )
}


// Loaded on demand so the conversation UI stays out of the initial bundle.
export default function ConversationPane({
  machine,
  sessionId,
  info,
  title,
  subtitle,
  onSwitchTerminal,
  readOnly: unavailable = false,
  subagent: subagentId,
  review = false,
  reviewFile,
  helpers = [],
}: {
  machine: string
  /** Helper chats this chat's agent started. */
  helpers?: SessionInfo[]
  sessionId: string
  /** A subagent open in the main view. */
  subagent?: string
  /** Review changes overlay open over the chat pane. */
  review?: boolean
  /** Optional focused file path when Review is open. */
  reviewFile?: string
  info?: SessionInfo
  title?: string
  subtitle?: string
  onSwitchTerminal?: () => void
  readOnly?: boolean
}) {
  const queryClient = useQueryClient()
  const navigate = useNavigate()
  const machines = useMachines()
  const stickToBottomRef = useRef(true)
  // Remembered per-browser choice, closed by default; never opens on its own.
  const [inspectorOpen, setInspectorState] = useState(() => localStorage.getItem(INSPECTOR_KEY) === "1")
  function setInspectorOpen(open: boolean) {
    setInspectorState(open)
    localStorage.setItem(INSPECTOR_KEY, open ? "1" : "")
  }
  const reviewButtonRef = useRef<HTMLButtonElement>(null)
  const threadScrollRef = useRef<HTMLDivElement>(null)
  const threadContentRef = useRef<HTMLDivElement>(null)
  const lastScrollRef = useRef({ top: 0, height: 0 })
  // Follow the end while the reader is there: content that grows (streaming, images, measured rows) or
  // a pane revealed again keeps the latest line on screen. Runs before paint, so nothing flickers.
  useLayoutEffect(() => {
    const thread = threadScrollRef.current
    const content = threadContentRef.current
    if (!thread || !content) return
    const observer = new ResizeObserver(() => {
      if (thread.clientHeight === 0) return // hidden by Activity
      const last = lastScrollRef.current
      const top = thread.scrollTop
      // The reader can scroll up before this frame's scroll event arrives.
      if (top < last.top && thread.scrollHeight - top - thread.clientHeight >= 8) stickToBottomRef.current = false
      // A reader who reached the end in the same frame the output grew has no scroll event yet: follow too.
      if (stickToBottomRef.current || top >= last.top && Math.abs(last.height - top - thread.clientHeight) < 8) {
        stickToBottomRef.current = true
        thread.scrollTop = thread.scrollHeight
      }
      lastScrollRef.current = { top: thread.scrollTop, height: thread.scrollHeight }
    })
    observer.observe(content)
    observer.observe(thread)
    return () => observer.disconnect()
  }, [])
  const offline = unavailable || info?.reachable === false
  const readOnly = offline || Boolean(info?.archived_at)
  // A starting chat accepts text before the worker completes its handshake. A stopped one comes back on
  // its next message: the gateway restarts it under the same ID and sends the message once it runs.
  const lifecycle = chatLifecycle(info, readOnly)
  const pendingMove = usePendingSessionMoves().find(({ row, to }) => row.id === sessionId && to === machine)
  const starting = lifecycle === "starting"
  const live = lifecycle === "live"
  const [streamConnected, setStreamConnected] = useState(false)
  const [derived, setDerived] = useState<DerivedState>()
  const { data: tail, error: conversationError, refetch: refetchConversation } = useQuery({
    ...conversationEventsQuery(machine, sessionId),
    enabled: info?.provisionalStart !== "claim",
    staleTime: streamConnected ? Infinity : undefined,
    structuralSharing: (previous, next) => mergeConversationPages(previous as ConversationPage | undefined, next as ConversationPage),
    retry: false,
  })
  useEffect(() => {
    const key = conversationEventsQuery(machine, sessionId).queryKey
    if (!queryClient.getQueryData(key)) void restoreChatQuery(queryClient, cacheBuildID || "dev", key)
  }, [machine, queryClient, sessionId])
  const history = useHistoryPaging(machine, sessionId, tail, threadScrollRef)
  const { historyKey, older, entries, hasOlder, transcript, loadOlder } = history
  // The owner's fold is the live state; the row, then this browser's reducer, are the fallbacks for older owners.
  const activity = derived?.conversation_state ?? info?.conversation_state
  // Idle with background work open: the agent will wake by itself (internal/acp WaitItem).
  const waitNow = useNow(true, 60_000)
  const waits = activity === "idle" && info && !readOnly && !subagentId ? openWaits(derived ?? info, waitNow) : []
  const knownChats = useQuery({ ...sessionsQuery(false), enabled: waits.some((item) => item.kind === "reply") }).data
  const chatName = (id: string) => {
    const chat = knownChats?.find((row) => row.id === id) ?? helpers.find((row) => row.id === id)
    return chat && sessionLabel({ ...chat, machine, machineName: "", offline: false })
  }
  const parent = activity ? {
    ...transcript,
    working: activity === "working",
    needs_you: activity === "needs_you",
  } : transcript
  const config = useQuery(configQuery).data
  const reportTimings = config?.debug_chat_timings === true
  const chatConfig = useChatConfig({ machine, sessionId, info, parent })
  const { snapshot } = chatConfig
  const missingConversationRoute = conversationNeedsUpdate(conversationError) || chatConfig.needsUpdate
  const archiveUnavailable = archiveUnavailableMessage(conversationError)
  const tailLoaded = tail !== undefined
  useLayoutEffect(() => {
    if (!tailLoaded && !starting) return
    const opened = performance.getEntriesByName("agentpack:chat-switch", "mark").at(-1)
    if (!opened) return
    const frame = requestAnimationFrame(() => {
      performance.clearMarks("agentpack:chat-switch")
      chatTiming("chat-first-frame", opened.startTime, reportTimings)
    })
    return () => cancelAnimationFrame(frame)
  }, [historyKey, reportTimings, starting, tailLoaded])
  useConversationStream(machine, sessionId, (live || (starting && info?.provisionalStart !== "claim")) && !missingConversationRoute && tailLoaded, setStreamConnected, setDerived)

  const subagent = subagentId ? parent.subagents?.[subagentId] : undefined
  const thread = subagent?.thread ?? parent
  // Entries already loaded on first paint are history and never animate.
  const [animateAfter, setAnimateAfter] = useState<number>()
  if (animateAfter === undefined && tail) setAnimateAfter(tail.entries.at(-1)?.seq ?? 0)
  const closeSubagent = () => void navigate({ to: ".", search: (prev: Record<string, unknown>) => ({ ...prev, sub: undefined }) })
  const identity = useQuery(identityQuery).data
  // A sender on the machine serving this page is "local" in routes.
  const openChat = (from: PromptFrom) =>
    void navigate({ to: "/sessions/$machine/$sessionId", params: { machine: !from.node ? machine : from.node === identity?.node.id ? LOCAL : from.node, sessionId: from.session } })
  const openSubagent = (id: string) =>
    id.startsWith("helper:")
      ? void navigate({ to: "/sessions/$machine/$sessionId", params: { machine, sessionId: id.slice("helper:".length) } })
      : void navigate({ to: ".", search: (prev: Record<string, unknown>) => ({ ...prev, sub: id }) })
  // Second level of a build: native subagents and agentpack helper chats, one list.
  const helperList = Object.values({ ...parent.subagents, ...helperSubagents(parent.items, helpers) })
  const helpersWorking = helperList.filter(subagentRunning).length
  const [helpersOpen, setHelpersOpen] = useState(false)
  // The header word points at the helpers where they are; the list is only for a group not on the page.
  // shortcut: a virtualised-away group counts as not loaded; scroll by index if that bites.
  function showHelpers() {
    const group = threadScrollRef.current?.querySelector('[data-slot="subagent-group"]')
    if (!group) return setHelpersOpen(!helpersOpen)
    stickToBottomRef.current = false
    group.scrollIntoView({ block: "center", behavior: "smooth" })
    group.animate?.([{ background: "var(--press)" }, { background: "var(--press)", offset: 0.6 }, { background: "transparent" }], 1600)
  }
  const plan = currentPlan(parent.items)
  // The live record is the log; the session row is the fallback for chats whose loaded log has no goal yet.
  // Once the log has one, its last word wins, so a goal just cleared never comes back from a stale row.
  const goal = parent.items.some((item) => item.kind === "goal") ? parent.goal : liveGoal(info?.goal) ? info?.goal : undefined
  const [goalSheet, setGoalSheet] = useState<{ objective: string }>()
  // The editor loads on first open and then stays mounted, so closing it still animates.
  const [goalEditorLoaded, setGoalEditorLoaded] = useState(false)
  if (goalSheet && !goalEditorLoaded) setGoalEditorLoaded(true)
  const goalActions = useGoalActions(machine, sessionId, goal)
  // Clear drops the objective you typed, so it offers Undo instead of asking first.
  function goalAction(action: GoalAction) {
    const cleared = action === "clear" && goal ? { objective: goal.objective, checks: goal.checks, limits: goal.limits } : undefined
    goalActions.act.mutate(action, cleared && { onSuccess: () => hud.success("Goal cleared", () => goalActions.set.mutate({ goal: cleared, edit: false })) })
  }
  const signInOpen = !!signInNotice(parent.items)

  const fork = useStartSession()
  const forkChat = () => {
    if (!info || !canFork || fork.isPending) return
    fork.mutate({ machine, directory: info.directory, harness: info.harness, mode: info.mode, view: "chat", forkFrom: sessionId })
  }
  const [stoppedTurn, setStoppedTurn] = useState<{ start?: number }>()
  if (stoppedTurn && (!parent.working || stoppedTurn.start !== parent.turn_started)) setStoppedTurn(undefined)
  const cancelTurn = useIntent({
    request: (_input: void, idempotencyKey) =>
      api(`/api/sessions/${encodeURIComponent(sessionId)}/conversation/cancel`, { machine, method: "POST", idempotencyKey }),
    apply: () => {
      setStoppedTurn({ start: parent.turn_started })
      return () => setStoppedTurn(undefined)
    },
    failed: (error, _input, retry) =>
      hud.error(conversationErrorMessage(machine, "stop the conversation", error), conversationNeedsUpdate(error) ? undefined : retry, error),
  })
  const working = parent.working
  const stopping = cancelTurn.isPending || Boolean(stoppedTurn && parent.working && stoppedTurn.start === parent.turn_started)
  const stopTurn = cancelTurn.mutate
  useEffect(() => {
    // Esc anywhere in the pane leaves a subagent; ⌘. / Ctrl+. stops the turn, so Esc can never end one (CHT-02).
    const onKey = (event: KeyboardEvent) => {
      const stop = event.key === "." && (event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey
      if ((event.key !== "Escape" && !stop) || event.defaultPrevented || event.repeat || event.isComposing) return
      const target = event.target instanceof Element ? event.target : undefined
      if (target?.closest("[role=dialog], [role=alertdialog], [role=menu], .xterm")) return
      if (!stop && target?.closest("input, textarea")) return
      if (!stop && subagentId) {
        trackUse("key.escape")
        void navigate({ to: ".", search: (prev: Record<string, unknown>) => ({ ...prev, sub: undefined }) })
      } else if (stop && working && !stopping && !readOnly) {
        trackUse("key.stop")
        stopTurn()
      } else return
      event.preventDefault()
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  }, [subagentId, navigate, working, stopping, readOnly, stopTurn])
  const stopSubagent = useIntent({
    request: (id: string, idempotencyKey) =>
      id.startsWith("helper:")
        ? api(`/api/sessions/${encodeURIComponent(id.slice("helper:".length))}/conversation/cancel`, { machine, method: "POST", idempotencyKey })
        : api(`/api/sessions/${encodeURIComponent(sessionId)}/conversation/cancel`, { machine, method: "POST", idempotencyKey, body: { subagent: id } }),
    failed: (error, _id, retry) =>
      hud.error(conversationErrorMessage(machine, "stop the subagent", error), conversationNeedsUpdate(error) ? undefined : retry, error),
  })
  const composer = useComposer({ machine, sessionId, info, entries, reportTimings, readOnly: readOnly || missingConversationRoute })
  const needsUpdate = missingConversationRoute || conversationNeedsUpdate(composer.send.error)
  const { send } = composer
  const retryStart = useRetryStart(machine, sessionId)
  const notice = thread.items.findLast((item) => item.kind === "divider")
  const startCode = (notice?.data as NoticePayload | undefined)?.code
  const failedStart = lifecycle === "stopped" && (startCode === "start_failed" || startCode === "start_preparation_failed")
  const submitPrompt = send.mutate
  const retryInput = (() => {
    const prompt = latestUserPrompt(thread.items)
    return prompt
      ? retryPromptInput(prompt, info?.agent_capabilities?.promptCapabilities?.image === true)
      : undefined
  })()
  const retryModel = chatConfig.modelOption?.items.find((item) => item.value === chatConfig.modelOption?.value)?.label.replace(/\s*\(recommended\)$/i, "") ?? chatConfig.modelOption?.value
  const canRetry = !readOnly && Boolean(retryInput && !thread.needs_you && !needsUpdate && !send.isPending)
  const canFork = !readOnly && Boolean(!needsUpdate && info?.agent_session_id && info.agent_capabilities?.sessionCapabilities?.fork)
  function retryLastPrompt() {
    if (retryInput && canRetry) {
      submitPrompt({
        text: retryInput.text,
        attachments: retryInput.attachments,
        resourceLink: retryInput.resourceLink,
        clearComposer: false,
      })
    }
  }
  // A merge conflict goes back to the agent, which resolves it in its own worktree.
  function askAgent(text: string) {
    submitPrompt({ text, attachments: [], clearComposer: false })
  }
  const { git, canLoad: canLoadGit, details: gitDetails } = useSessionGit(machine, sessionId, info, offline)
  const branch = branchLine(git)
  const [renaming, setRenaming] = useState(false)
  const [sheet, setSheet] = useState<SheetState | null>(null)
  const sessionCommands = useSessionCommands()
  const machineName = machines.find((candidate) => candidate.id === machine)?.name ?? machine
  const listed: ListedSession | undefined = info && {
    ...info,
    machine,
    machineName,
    offline,
  }
  const [confirmSession, setConfirmSession] = useState<"stop" | "restart" | "close" | null>(null)
  function closeSession(row: ListedSession) {
    void sessionCommands.close([row])
    void navigate({ to: "/sessions" })
  }
  const headerItems = () => listed && !subagentId ? sessionMenuActions(listed, true, {
    rename: () => setRenaming(true),
    restart: () => setConfirmSession("restart"),
    stop: () => setConfirmSession("stop"),
    close: () => sessionRules(listed).busy ? setConfirmSession("close") : closeSession(listed),
    move: () => setSheet({ kind: "move", row: listed }),
    installPackage: () => void navigate(projectPage(machine, projectDirectory(listed), true)),
    projectSettings: () => void navigate(projectPage(machine, projectDirectory(listed))),
    tools: () => void sessionCommands.setTools(listed, !listed.tools),
    reconnect: toggleTerminal,
    closeTerminal: toggleTerminal,
  }) : []
  const canRename = Boolean(listed && sessionRules(listed).rename && !subagentId)
  const changedFiles = new Set(listDiffChanges(parent.items).map((change) => change.path)).size
  const reviewOpen = review && !subagentId
  function openReview(file?: string) {
    void navigate({ to: ".", search: (prev: Record<string, unknown>) => ({ ...prev, review: "1", file }) })
  }
  function selectReviewFile(file: string) {
    void navigate({ to: ".", search: (prev: Record<string, unknown>) => ({ ...prev, review: "1", file }), replace: true })
  }
  function closeReview() {
    void navigate({ to: ".", search: (prev: Record<string, unknown>) => ({ ...prev, review: undefined, file: undefined }), replace: true })
    requestAnimationFrame(() => reviewButtonRef.current?.focus())
  }
  function compact() {
    if (!canCompact || readOnly) return
    submitPrompt({ text: "/compact", attachments: [], clearComposer: false })
  }
  const commands = agentCommands(entries) ?? snapshot?.commands?.availableCommands ?? []
  const canCompact = advertises(commands, "compact")
  function quoteReply(text: string) {
    composer.setDraft((current) => `${current}${current ? "\n\n" : ""}${quoteMessage(text)}\n`)
    composer.inputRef.current?.focus()
  }
  function goalCommand(command: NonNullable<ReturnType<typeof parseGoalCommand>>) {
    if (command.kind === "sheet") setGoalSheet({ objective: "" })
    else if (command.kind === "action") goalAction(command.action)
    else goalActions.set.mutate({ goal: { objective: command.objective }, edit: false })
  }
  const agentName = harnessName(info?.harness ?? "agent")
  const phone = useIsPhone()
  function reopen() {
    if (listed) sessionCommands.reopen([listed])
  }
  const eventsConnected = useEventsConnected()
  const [terminalOpen, setTerminalOpen] = useState(false)
  const [terminalLoaded, setTerminalLoaded] = useState(false)
  const [newShellRequest, setNewShellRequest] = useState(0)
  const chatAllowsTerminal = info?.transport === "acp" && !info.archived_at && !subagentId
  const shells = useQuery({
    ...chatShellsQuery(machine, sessionId),
    enabled: chatAllowsTerminal && !readOnly,
    refetchInterval: eventsConnected ? false : 15_000,
  })
  const terminalAvailable = chatAllowsTerminal && !readOnly && !(shells.error instanceof ApiError && [403, 409].includes(shells.error.status))
  useEffect(() => {
    if (!terminalAvailable) return
    const run = (command: TerminalCommand | "open") => {
      if (command === "new" && readOnly) return
      if (command === "toggle" && terminalOpen) {
        setTerminalOpen(false)
        requestAnimationFrame(() => composer.inputRef.current?.focus())
        return
      }
      rememberChatTerminal({ machine, sessionId })
      setTerminalLoaded(true)
      setTerminalOpen(true)
      if (command === "new") setNewShellRequest((count) => count + 1)
    }
    const queued = takeChatTerminalCommand(machine, sessionId)
    if (queued) run(queued)
    const onCommand = (event: Event) => {
      event.preventDefault()
      const { command, repeat } = (event as CustomEvent<TerminalRequest>).detail
      if (!repeat) run(command)
    }
    window.addEventListener(terminalCommandEvent, onCommand)
    return () => window.removeEventListener(terminalCommandEvent, onCommand)
  }, [machine, sessionId, terminalAvailable, terminalOpen, readOnly])

  function hideTerminal() {
    setTerminalOpen(false)
    requestAnimationFrame(() => composer.inputRef.current?.focus())
  }

  function toggleTerminal() {
    if (terminalOpen) hideTerminal()
    else {
      rememberChatTerminal({ machine, sessionId })
      setTerminalLoaded(true)
      setTerminalOpen(true)
    }
  }

  const [retryingOffline, setRetryingOffline] = useState(false)
  const lastSync = info?.last_sync ?? info?.last_used
  async function retryOffline() {
    setRetryingOffline(true)
    await Promise.all([
      queryClient.refetchQueries({ queryKey: sessionsQuery(false).queryKey, type: "active" }),
      queryClient.refetchQueries({ queryKey: conversationEventsQuery(machine, sessionId).queryKey, type: "active" }),
    ])
    setRetryingOffline(false)
  }

  return (
    <div className="relative flex h-full min-h-0 flex-col bg-(--window)">
      {live && parent.unsaved && <p role="status" className="px-(--margin) py-2 text-(length:--t-meta) text-(--danger)">Not saving chat history · retrying</p>}
      <div className="flex min-h-0 min-w-0 flex-1">
        <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
          <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
        <StickyHead contextItems={headerItems} back={subagentId ? undefined : "/sessions"} actions={<>
          {live && parent.working && !stopping && !readOnly && !subagentId && <button type="button" data-ui="composer.stop" title="Stop turn (⌘. / Ctrl+.)" onClick={() => stopTurn()} className={cn(word, "shrink-0 self-center")}>Stop</button>}
          {!subagentId && changedFiles > 0 && !needsUpdate && (
            <button ref={reviewButtonRef} type="button" data-ui="toolbar.review" onClick={() => openReview()} className={cn(word, "shrink-0 self-center max-[760px]:hidden")}>
              {plural(changedFiles, "file")} changed
            </button>
          )}
          {!subagentId && helperList.length > 0 && (
            <button type="button" onClick={showHelpers} className={cn(word, "shrink-0 self-center")}>
              {helpersWorking ? `${plural(helpersWorking, "helper")}${phone ? "" : " working"}` : plural(helperList.length, "helper")}
            </button>
          )}
          {terminalAvailable && !phone && <button type="button" aria-pressed={terminalOpen} title="Terminal (⌘J)" onClick={toggleTerminal} className={cn(quiet, "shrink-0")}>Terminal</button>}
          {!subagentId && (
            <ChatActionsMenu machine={machine} sessionId={sessionId} info={info} git={git} readOnly={readOnly || needsUpdate}>
              {canRename && <MenuItem onClick={() => setRenaming(true)}>Rename</MenuItem>}
              {listed && sessionRules(listed).move && <MenuItem data-ui="row.move" onClick={() => setSheet({ kind: "move", row: listed })}>Move to…</MenuItem>}
              {changedFiles > 0 && <MenuItem onClick={() => openReview()}>Review changes</MenuItem>}
              {terminalAvailable && <MenuItem shortcut={phone ? undefined : "⌘J"} onClick={toggleTerminal}>{terminalOpen ? "Hide terminal" : "Terminal"}</MenuItem>}
              <MenuItem data-ui="panel.toggle" onClick={() => setInspectorOpen(!inspectorOpen)}>{inspectorOpen ? "Hide details" : "Details"}</MenuItem>
              {listed && sessionRules(listed).close && <MenuItem onClick={() => closeSession(listed)}>Close chat</MenuItem>}
            </ChatActionsMenu>
          )}
        </>}>
          {subagentId && <button type="button" className={cn(quiet, "min-w-0 shrink")} aria-label="Back to the conversation" onClick={closeSubagent}><span className="truncate">‹ {phone ? "" : title ?? agentName}</span></button>}
            {renaming && listed ? (
              <InlineRename row={listed} className="h-(--ctl) w-full text-(length:--t-body) font-[650]" onDone={() => setRenaming(false)} onCancel={() => setRenaming(false)} />
            ) : (
              <h1 tabIndex={-1} className="min-w-0 truncate text-(length:--t-body) font-[650]">{subagentId ? subagent?.title || "Subagent" : title ?? agentName}</h1>
            )}
            <span className="min-w-0 shrink-[3] truncate text-(length:--t-meta) text-(--text2) max-[760px]:hidden">{[subtitle, branch].filter(Boolean).join(" · ")}</span>
            {!subagentId && <FromChat id={sessionId} />}
            {!phone && <FromThread sessionId={sessionId} />}
            {info?.archived_at ? <span className="shrink-0 text-(length:--t-meta) text-(--text2)">In History · read-only</span> : offline ? (
              <>
                <span className="min-w-0 truncate text-(length:--t-meta) text-(--text2)">Offline · saved history{lastSync ? ` · last seen ${relativeTime(new Date(lastSync), waitNow)}` : ""}</span>
                <button type="button" className={word} onClick={() => void retryOffline()}><Pending pending={retryingOffline}>Retry</Pending></button>
              </>
            ) : info?.closed_at && <button type="button" className={word} onClick={reopen}>Closed · reopen</button>}
        </StickyHead>
        {helpersOpen && !subagentId && (
          <div className="shrink-0 border-b border-(--edge) px-(--origin) py-(--s3)">
            <div className="flex max-w-(--measure) flex-col gap-(--s3)">
              {helperList.map((sub) => (
                <SubagentCard key={sub.id} subagent={sub} renderPermission={() => <span className="text-(length:--t-meta) font-bold">needs you</span>}
                  onOpen={() => openSubagent(sub.id)} onStop={readOnly ? undefined : () => stopSubagent.mutate(sub.id)} />
              ))}
            </div>
          </div>
        )}
        {archiveUnavailable && <div className="px-(--origin)"><p className="max-w-(--measure) text-(length:--t-meta) text-(--text2)">{archiveUnavailable}</p></div>}
        <div
          ref={threadScrollRef} data-context-background
          onScroll={(event) => {
            const el = event.currentTarget
            if (el.clientHeight === 0) return // hidden by Activity: the browser zeroed the offset, not the reader
            const last = lastScrollRef.current
            // At the end it follows; moving up without the content changing is the reader leaving it.
            if (el.scrollHeight - el.scrollTop - el.clientHeight < 8) stickToBottomRef.current = true
            // Landed on the end as it was before output grew in the same frame: follow and catch up.
            else if (el.scrollTop > last.top && Math.abs(last.height - el.scrollTop - el.clientHeight) < 8) {
              stickToBottomRef.current = true
              el.scrollTop = el.scrollHeight
            } else if (el.scrollTop < last.top) stickToBottomRef.current = false
            lastScrollRef.current = { top: el.scrollTop, height: el.scrollHeight }
            // Fetch the previous page a screen before the reader reaches the top.
            if (el.scrollTop < el.clientHeight) void loadOlder()
          }}
          data-motion="transcript" tabIndex={0} aria-label="Conversation" className="min-h-0 min-w-0 flex-1 overflow-auto px-(--origin) pt-(--s5) pb-[calc(var(--composer-h,0px)+16px)] text-(length:--t-chat) leading-[1.6] [&_.md]:text-(length:--t-chat) [&_.md]:leading-[1.6]">
          <div ref={threadContentRef} className="w-full max-w-(--measure)">
            {phone && <div className="flex"><FromThread sessionId={sessionId} /></div>}
            {needsUpdate ? (
              <Banner tone="warn">
                {machine === LOCAL ? "The gateway needs an update to show this conversation." : "This peer needs an update to show this conversation."}
              </Banner>
            ) : (
              <>
              {(hasOlder || older) && (
                <div data-slot="earlier-history" className="mb-(--s5) flex min-h-(--row-h) items-center justify-center gap-(--s3) text-(length:--fs-sm) text-(--fg2)">
                  {older?.loading ? (
                    <RowSkeleton lines={2} className="w-full" />
                  ) : older?.error ? (
                    conversationNeedsUpdate(older.error) ? (
                      <span>{machine === LOCAL ? "Update the gateway" : "Update this peer"} to see earlier messages.</span>
                    ) : (
                      <LoadError what="earlier messages" error={older.error} retry={() => void loadOlder(true)} />
                    )
                  ) : hasOlder ? (
                    <button type="button" className={quiet} onClick={() => void loadOlder()}>Load earlier messages</button>
                  ) : (
                    <span className="text-(--fg3)">Beginning of conversation</span>
                  )}
                </div>
              )}
              {conversationError && !archiveUnavailable && !tailLoaded && (
                <LoadError what="the conversation" error={conversationError} retry={() => void refetchConversation()} />
              )}
              {!tailLoaded && !starting && !pendingMove && !parent.working && !conversationError && composer.pendingSends.length === 0 ? (
                <div role="status" aria-label="Loading conversation"><RowSkeleton lines={2} /><RowSkeleton lines={2} /><RowSkeleton lines={2} /></div>
              ) : subagentId && !subagent ? (
                <p className="py-(--s7) text-center text-(length:--fs-sm) text-(--fg3)">This subagent isn't in the loaded part of the conversation.</p>
              ) : (
                <ThreadView
                  scrollRef={threadScrollRef}
                  pinRequests={!readOnly && !subagentId}
                  retry={!subagent && !stopping && thread.retry ? {
                    status: thread.retry,
                    model: retryModel,
                    actions: readOnly ? undefined : (
                      <>
                        {/* Stop first: the resent prompt waits in the queue until the stopped turn ends. */}
                        <button type="button" className={word} disabled={!canRetry || stopping} onClick={() => cancelTurn.mutate(undefined, undefined, { onSuccess: retryLastPrompt })}>Retry now</button>
                        {chatConfig.modelOption && <button type="button" className={word} onClick={() => document.querySelector<HTMLElement>('[data-slot="model-effort"]')?.click()}>Change model</button>}
                        <button type="button" className={quiet} disabled={stopping} onClick={() => stopTurn()}>Stop</button>
                      </>
                    ),
                  } : undefined}
                  // While the agent starts, queued messages are still on their way: they show in the thread, not as chips.
                  items={subagent ? thread.items : [...withSending(thread.items, composer.pendingSends, info), ...(starting || failedStart ? startingQueue(parent.queue, starting) : [])]}
                  machine={machine}
                  sessionId={sessionId}
                  readOnly={readOnly}
                  agent={subagent?.title || agentName}
                  working={live && (!stopping || Boolean(subagent)) && (subagent ? subagentRunning(subagent) && !thread.needs_you : thread.working && !thread.needs_you)}
                  onQuote={readOnly || needsUpdate || subagent ? undefined : quoteReply}
                  onFork={!subagent && canFork && !fork.isPending ? forkChat : undefined}
                  onRetry={!subagent && canRetry ? retryLastPrompt : undefined}
                  subagents={subagent ? thread.subagents : { ...thread.subagents, ...helperSubagents(thread.items, helpers) }}
                  lastTurn={thread.last_turn}
                  turnStarted={thread.turn_started ?? subagent?.startedTs}
                  animateAfter={animateAfter}
                  onOpenSubagent={openSubagent}
                  onOpenChat={openChat}
                  onStopSubagent={readOnly ? undefined : (id) => stopSubagent.mutate(id)}
                  authHarness={info?.harness}
                  // The gateway restarts chats waiting on this sign-in.
                  onRetryStart={!subagent && failedStart ? (trace) => retryStart.mutate(trace) : undefined}
                  onSignedIn={!subagent && !readOnly
                    ? () => { void queryClient.invalidateQueries({ queryKey: sessionsQuery(false).queryKey }); void refetchConversation() }
                    : undefined}
                  phase={subagent || signInOpen || info?.startFailure ? undefined
                    : pendingMove ? `Moving to ${pendingMove.machineName}`
                    : parent.moving ? parent.moving.label
                    : lifecycle === "stopped" && info?.resume_pending ? "Waiting for sign-ins to sync"
                    : starting || (lifecycle === "stopped" && composer.pendingSends.length > 0) ? info?.startStep ?? `Starting ${agentName}`
                    : undefined}
                />
              )}
              {info?.startFailure && (
                <div className="flex flex-wrap items-center gap-(--s3)">
                  <FieldError>{info.startFailure.message}{traceOf(info.startFailure.error) && <> · Trace <code>{traceOf(info.startFailure.error)}</code></>}</FieldError>
                  <Button size="sm" onClick={info.startFailure.retry}>Retry</Button>
                </div>
              )}
              </>
            )}
          </div>
        </div>
      {!readOnly && subagent && subagentRunning(subagent) && subagent.cancellable && !subagent.id.startsWith("tool:") && (
        <div data-slot="subagent-foot" className="shrink-0 bg-(--bg) px-(--origin) pb-(--s5)">
          <div className="flex w-full max-w-(--measure) items-center justify-between gap-(--s5) border-t-2 border-(--edge) pt-(--s2)">
            <span className="text-(length:--t-meta) text-(--text2)">{`${agentName}'s helper`}</span>
            <button type="button" className={quiet} disabled={stopSubagent.isPending} onClick={() => stopSubagent.mutate(subagent.id)}>Stop</button>
          </div>
        </div>
      )}
      {!readOnly && !subagentId && (
        <Composer
          composer={composer} machine={machine} sessionId={sessionId} info={info} parent={failedStart ? { ...parent, queue: [] } : parent} history={history}
          chatConfig={chatConfig} commands={commands} compact={canCompact ? compact : undefined}
          starting={starting} needsUpdate={needsUpdate} stopping={stopping}
          onFork={canFork && !fork.isPending ? forkChat : undefined} onSwitchTerminal={onSwitchTerminal} onGoalCommand={goalCommand}
          threadScrollRef={threadScrollRef} stickToBottomRef={stickToBottomRef}
        >
          <GoalPill
            goal={goalActions.goal}
            pending={goalActions.pending}
            plan={plan}
            readOnly={readOnly || needsUpdate}
            signInOpen={signInOpen}
            onEdit={() => setGoalSheet({ objective: goal?.objective ?? "" })}
            onAction={goalAction}
          />
          {waits.length > 0 && (
            <div className="px-(--origin)">
              <p data-slot="waiting-strip" role="status" className="max-w-(--measure) truncate py-2 text-(length:--t-meta) text-(--text2)">
                Waiting for {waitingDetail(waits, chatName, waitNow)} · {agentName} wakes by itself
              </p>
            </div>
          )}
          <RequestDock key={sessionId} items={parent.items} machine={machine} sessionId={sessionId} agent={agentName}
            scope={info?.directory ? `in ${basename(info.directory)} on ${machineName}` : undefined} />
        </Composer>
      )}
          </div>
          {terminalAvailable && (terminalLoaded || !!shells.data?.length) && (
            <Suspense>
              <TerminalPanel
                chat={info} machine={machine} machineName={machineName} phone={phone} offline={readOnly}
                open={terminalOpen} onHide={hideTerminal} newShellRequest={newShellRequest} shells={shells}
              />
            </Suspense>
          )}
          {reviewOpen && (
            <Suspense>
              <ReviewPane
                thread={parent}
                info={info}
                initialFile={reviewFile}
                onSelectFile={selectReviewFile}
                onClose={closeReview}
                readOnly={readOnly || needsUpdate}
                onSendComments={(text, sent) => submitPrompt({ text, attachments: [], clearComposer: false }, undefined, { onSuccess: sent })}
                sendingComments={send.isPending}
              />
            </Suspense>
          )}
        </div>
        <ConversationInspector
          thread={parent}
          info={info}
          machine={machine}
          open={inspectorOpen}
          onClose={() => setInspectorOpen(false)}
          offline={offline}
          sessionId={sessionId}
          readOnly={readOnly || needsUpdate}
          onOpenReview={(path) => openReview(path)}
          git={git ? (
            <GitInspectorSections machine={machine} sessionId={sessionId} git={git} readOnly={readOnly || needsUpdate} onAskRebase={askAgent} />
          ) : canLoadGit && !readOnly ? (
            <Section title="Branch">
              <div className="flex flex-col items-start gap-(--s2)">
                <Button type="button" size="sm" data-ui="panel.load-git" onClick={() => void gitDetails.refetch()}>
                  Load Git details
                </Button>
                {gitDetails.isFetching && <RowSkeleton lines={2} className="w-full" />}
                {gitDetails.error && <FieldError>{gitDetails.error.message}{traceOf(gitDetails.error) && <> · Trace <code>{traceOf(gitDetails.error)}</code></>}</FieldError>}
              </div>
            </Section>
          ) : undefined}
        />
        {confirmSession && listed && <SessionActionAlert kind={confirmSession} rows={[listed]} onClose={() => setConfirmSession(null)} onConfirm={() => {
          if (confirmSession === "close") closeSession(listed)
          else if (confirmSession === "stop") void sessionCommands.stop(listed)
          else void sessionCommands.restart(listed)
          setConfirmSession(null)
        }} />}
        <RowSheet sheet={sheet} onClose={() => setSheet(null)} />
        {goalEditorLoaded && (
          <Suspense>
            <GoalSheet open={Boolean(goalSheet)} onOpenChange={(open) => !open && setGoalSheet(undefined)} machine={machine} sessionId={sessionId} goal={goal} initialObjective={goalSheet?.objective} />
          </Suspense>
        )}
      </div>
    </div>
  )
}
