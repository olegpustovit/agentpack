import { useQuery, useQueryClient } from "@tanstack/react-query"
import { useNavigate } from "@tanstack/react-router"
import { lazy, Suspense, useEffect, useLayoutEffect, useRef, useState } from "react"
import { ArrowLeft, ChevronLeft, ChevronRight, Ellipsis, FileDiff, PanelRight, RotateCcw, Square, SquareTerminal } from "lucide-react"
import { Section } from "@/components/kit/data"
import { Menu, MenuContent, MenuItem, MenuTrigger } from "@/components/kit/overlays"
import { Banner, Spinner } from "@/components/kit/feedback"
import { FieldError } from "@/components/kit/forms"
import { Button } from "@/components/ui/button"
import { ToolbarSlot, ToolbarTitle } from "@/features/shell/toolbar-slot"
import { InlineRename } from "@/features/sessions/inline-rename"
import { sessionRules } from "@/features/sessions/rules"
import type { ListedSession } from "@/features/sessions/group"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { chatShellsQuery } from "@/features/terminal/chat-shells"
import { rememberChatTerminal, takeChatTerminalCommand, terminalCommandEvent, type TerminalCommand, type TerminalRequest } from "@/features/terminal/shortcuts"
import { useStartSession } from "@/features/sessions/start"
import { sessionLabel } from "@/features/sessions/group"
import { sessionsQuery } from "@/features/sessions/queries"
import { openWaits, waitingDetail } from "@/features/sessions/session-status"
import { useEventsConnected } from "@/features/events/use-events"
import { identityQuery, useMachines } from "@/features/machines/queries"
import type { SessionInfo } from "@/lib/api-types"
import { harnessName, plural, relativeTime } from "@/lib/format"
import { liveGoal } from "@/lib/goal"
import { useNow } from "@/lib/use-now"
import { cacheBuildID, restoreChatQuery } from "@/lib/persist"
import { useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { api, ApiError, LOCAL } from "@/lib/api"
import { use as trackUse } from "@/lib/telemetry"
import { configQuery } from "@/lib/config"
import { archiveUnavailableMessage, conversationEventsQuery, conversationErrorMessage, conversationNeedsUpdate, mergeConversationPages, type ConversationPage } from "./queries"
import type { PromptFrom, ThreadItem } from "./model"
import { helperSubagents, isOpenRequest } from "./reducer"
import { latestUserPrompt, quoteMessage, signInNotice, ThreadView } from "./thread-view"
import { ElicitationCard, PermissionCard } from "./request-cards"
import { GoalPill, parseGoalCommand, useGoalActions, type GoalAction } from "./goal-sheet"
import { subagentRunning } from "./subagent-card"
import { ConversationInspector } from "./conversation-inspector"
import { useConversationStream, useHistoryPaging, type DerivedState } from "./conversation-log"
import { useChatConfig } from "./chat-config"
import { GitInspectorSections, GitToolbarActions, branchLine, useSessionGit } from "./session-git"
import { advertises, agentCommands } from "./composer-hints"
import { listDiffChanges } from "./diff-summary"
import { retryPromptInput } from "./composer-attach"
import { chatTiming, Composer, useComposer, withSending } from "./composer"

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

function RequestDock({ items, machine, sessionId, agent }: { items: ThreadItem[]; machine: string; sessionId: string; agent: string }) {
  const pending = items.filter(isOpenRequest)
  const first = pending[0]?.seq
  const [selected, setSelected] = useState(first)
  const [answered, setAnswered] = useState<number[]>([])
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
  if (!pending.length && !resolvedElsewhere) return null
  return (
    <section aria-label="Requests from the agent" data-slot="pinned-requests" className="max-h-[42dvh] overflow-auto rounded-(--r-sheet) border-[0.5px] border-(--sep) bg-(--window)">
      {resolvedElsewhere ? (
        <div className="flex flex-wrap items-center justify-between gap-(--s2) px-(--s4) py-(--s2) text-(length:--fs-sm)">
          <span role="status">{(selectedItem.data as { resolved?: boolean }).resolved ? "Answered elsewhere" : "Request is no longer active"}</span>
          <Button type="button" size="sm" variant="ghost" onClick={() => setSelected(first)}>{pending.length ? "Show next request" : "Dismiss"}</Button>
        </div>
      ) : pending.length > 1 && (
        <div className="flex items-center gap-(--s2) px-(--s3) py-(--s1)">
          <span role="status" className="flex-1 text-(length:--fs-sm) text-(--fg2)">Request {index + 1} of {pending.length}</span>
          <Button type="button" variant="ghost" size="icon" aria-label="Previous request" disabled={index === 0} onClick={() => setSelected(pending[index - 1]?.seq)}><ChevronLeft aria-hidden /></Button>
          <Button type="button" variant="ghost" size="icon" aria-label="Next request" disabled={index === pending.length - 1} onClick={() => setSelected(pending[index + 1]?.seq)}><ChevronRight aria-hidden /></Button>
        </div>
      )}
      {pending.map((item, position) => {
        function onAnswer(active: boolean) {
          if (item.seq === undefined) return
          const seq = item.seq
          setAnswered((current) => {
            const other = current.filter((id) => id !== seq && pending.some((open) => open.seq === id))
            return active ? [...other, seq] : other
          })
        }
        return (
          <div key={item.seq} hidden={resolvedElsewhere || position !== index}>
            {item.kind === "permission"
              ? <PermissionCard item={item} machine={machine} sessionId={sessionId} agent={agent} onAnswer={onAnswer} />
              : <ElicitationCard item={item} machine={machine} sessionId={sessionId} onAnswer={onAnswer} />}
          </div>
        )
      })}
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
  // A starting chat accepts text before the worker completes its handshake.
  const starting = !readOnly && info?.conversation_state === "starting" && !info.ended_at
  const live = !readOnly && !starting && info?.state.running === true
  // A stopped chat comes back on its next message: the gateway restarts it under the same ID, reloads
  // the agent's conversation and sends the message once it runs.
  // One that never started (its agent wasn't signed in, say) starts fresh the same way.
  const resumable = !readOnly && !starting && !live && Boolean(info?.ended_at)
  const [streamConnected, setStreamConnected] = useState(false)
  const [derived, setDerived] = useState<DerivedState>()
  const { data: tail, error: conversationError } = useQuery({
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
  const logConfig = config?.conversation_config_log === true
  const reportTimings = config?.debug_chat_timings === true
  const chatConfig = useChatConfig({ machine, sessionId, info, parent, live, starting, logConfig })
  const { snapshot } = chatConfig
  const needsUpdate = conversationNeedsUpdate(conversationError, live && !logConfig ? chatConfig.configError : undefined)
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
  useConversationStream(machine, sessionId, (live || (starting && info?.provisionalStart !== "claim")) && !needsUpdate && tailLoaded, setStreamConnected, setDerived)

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
  const plan = currentPlan(parent.items)
  // The live record is the log; the session row is the fallback for chats whose loaded log has no goal yet.
  // Once the log has one, its last word wins, so a goal just cleared never comes back from a stale row.
  const goal = parent.items.some((item) => item.kind === "goal") ? parent.goal : liveGoal(info?.goal) ? info?.goal : undefined
  const [goalSheet, setGoalSheet] = useState<{ objective: string }>()
  // The editor loads on first open and then stays mounted, so closing it still animates.
  const [goalEditorLoaded, setGoalEditorLoaded] = useState(false)
  if (goalSheet && !goalEditorLoaded) setGoalEditorLoaded(true)
  const goalActions = useGoalActions(machine, sessionId)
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
  const cancelTurn = useIntent({
    request: (_input: void, idempotencyKey) =>
      api(`/api/sessions/${encodeURIComponent(sessionId)}/conversation/cancel`, { machine, method: "POST", idempotencyKey }),
    failed: (error, _input, retry) =>
      hud.error(conversationErrorMessage(machine, "stop the conversation", error), conversationNeedsUpdate(error) ? undefined : retry),
  })
  const working = parent.working
  const stopping = cancelTurn.isPending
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
      hud.error(conversationErrorMessage(machine, "stop the subagent", error), conversationNeedsUpdate(error) ? undefined : retry),
  })
  const composer = useComposer({ machine, sessionId, info, entries, reportTimings })
  const { send, resume } = composer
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
    if (resumable) resume.mutate(text)
    else submitPrompt({ text, attachments: [], clearComposer: false })
  }
  const { git, canLoad: canLoadGit, details: gitDetails } = useSessionGit(machine, sessionId, info, offline)
  const branch = branchLine(git)
  const [renaming, setRenaming] = useState(false)
  const machineName = machines.find((candidate) => candidate.id === machine)?.name ?? machine
  const listed: ListedSession | undefined = info && {
    ...info,
    machine,
    machineName,
    offline,
  }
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
    else goalActions.set.mutate(
      { goal: { objective: command.objective }, edit: false },
      { onError: (error) => hud.error(conversationErrorMessage(machine, "set the goal", error)) },
    )
  }
  const agentName = harnessName(info?.harness ?? "agent")
  const phone = useIsPhone()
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
      {subagentId ? (
        <ToolbarTitle title={`${title ?? agentName} › ${subagent?.title || "Subagent"}`} subtitle={subagent?.description ?? subtitle} />
      ) : title && (
        <ToolbarTitle
          title={title}
          subtitle={[subtitle, branch].filter(Boolean).join(" · ") || undefined}
          onRename={canRename ? () => setRenaming(true) : undefined}
          editing={renaming && listed ? (
            <InlineRename row={listed} className="h-(--ctl-h) text-(length:--fs-lg) font-semibold" onDone={() => setRenaming(false)} onCancel={() => setRenaming(false)} />
          ) : undefined}
        />
      )}
      <ToolbarSlot>
        {!subagentId && <GitToolbarActions machine={machine} sessionId={sessionId} info={info} git={git} readOnly={readOnly || needsUpdate} />}
        {subagentId && (
          <Button type="button" variant="ghost" size="sm" aria-label="Back to the conversation" title="Back (Esc)" onClick={closeSubagent}>
            <ArrowLeft aria-hidden /> Back
          </Button>
        )}
        {terminalAvailable && (phone ? (
          <Menu>
            <MenuTrigger render={<Button type="button" variant="ghost" size="icon" aria-label="Chat actions"><Ellipsis aria-hidden /></Button>} />
            <MenuContent align="end"><MenuItem icon={<SquareTerminal />} onClick={toggleTerminal}>Terminal</MenuItem></MenuContent>
          </Menu>
        ) : (
          <Button type="button" variant="ghost" size="icon" aria-label="Terminal" title="Terminal (⌘J)" aria-pressed={terminalOpen} onClick={toggleTerminal} className="aria-pressed:text-(--accent)">
            <SquareTerminal aria-hidden />
          </Button>
        ))}
        {!subagentId && (changedFiles > 0 || reviewOpen) && (
          <Button
            ref={reviewButtonRef}
            type="button"
            variant="ghost"
            size="icon"
            data-ui="toolbar.review"
            aria-label={reviewOpen ? "Close review" : `Review changes, ${plural(changedFiles, "file")}`}
            aria-pressed={reviewOpen}
            title={reviewOpen ? "Close review" : "Review changes"}
            onClick={() => (reviewOpen ? closeReview() : openReview())}
            className="w-auto gap-(--s1) px-(--s2) aria-pressed:text-(--accent)"
          >
            <FileDiff aria-hidden />
            {changedFiles > 0 && <span className="text-(length:--fs-xs) tabular-nums text-(--fg2)">{changedFiles}</span>}
          </Button>
        )}
        <Button
          type="button"
          variant="ghost"
          size="icon"
          data-ui="panel.toggle"
          aria-label={inspectorOpen ? "Hide inspector" : "Show inspector"}
          aria-controls="conversation-inspector-content"
          aria-expanded={inspectorOpen}
          aria-pressed={inspectorOpen}
          title={inspectorOpen ? "Hide inspector" : "Show inspector"}
          onClick={() => setInspectorOpen(!inspectorOpen)}
          className="aria-pressed:text-(--accent)"
        >
          <PanelRight aria-hidden />
        </Button>
      </ToolbarSlot>
      {readOnly && (
        <Banner action={!info?.archived_at && (
          <Button type="button" size="sm" disabled={retryingOffline} onClick={() => void retryOffline()}>
            {retryingOffline ? "Checking…" : "Retry"}
          </Button>
        )}>
          {info?.archived_at
            ? "In History · read-only"
            : `Offline · saved history${lastSync ? ` · Last seen ${relativeTime(new Date(lastSync), waitNow)}` : ""}`}
        </Banner>
      )}
      {/* Opened from History: say so once, with the one action that undoes Close. A message sent here reopens it too. */}
      {!readOnly && info?.closed_at && (
        <Banner action={<Button type="button" size="sm" onClick={() => void api(`/api/sessions/${encodeURIComponent(sessionId)}`, { machine, method: "PATCH", body: { closed: false } })
          .then(() => queryClient.invalidateQueries({ queryKey: sessionsQuery(false).queryKey }), (error: unknown) => hud.error(`Couldn't reopen: ${error instanceof Error ? error.message : String(error)}`))}>Reopen</Button>}>
          Closed · in History
        </Banner>
      )}
      {archiveUnavailable && <Banner>{archiveUnavailable}</Banner>}
      {live && parent.unsaved && <Banner tone="warn">Not saving chat history · retrying</Banner>}
      <div className="flex min-h-0 min-w-0 flex-1">
        <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
          <div className="relative flex min-h-0 min-w-0 flex-1 flex-col">
        <div
          ref={threadScrollRef}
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
          tabIndex={0} aria-label="Conversation" className="min-h-0 min-w-0 flex-1 overflow-auto px-(--s4) pt-(--s4) pb-[calc(var(--composer-h,0px)+36px)]">
          <div ref={threadContentRef} className="mx-auto w-full max-w-180">
            {needsUpdate ? (
              <Banner tone="warn">
                {machine === LOCAL ? "The gateway needs an update to show this conversation." : "This peer needs an update to show this conversation."}
              </Banner>
            ) : (
              <>
              {(hasOlder || older) && (
                <div data-slot="earlier-history" className="mb-(--s5) flex min-h-(--row-h) items-center justify-center gap-(--s3) text-(length:--fs-sm) text-(--fg2)">
                  {older?.loading ? (
                    <><Spinner aria-hidden /> Loading earlier messages…</>
                  ) : older?.error ? (
                    conversationNeedsUpdate(older.error) ? (
                      <span>{machine === LOCAL ? "Update the gateway" : "Update this peer"} to see earlier messages.</span>
                    ) : (
                      <>
                        <span>{conversationErrorMessage(machine, "load earlier messages", older.error)}</span>
                        <Button size="sm" onClick={() => void loadOlder(true)}>Retry</Button>
                      </>
                    )
                  ) : hasOlder ? (
                    <Button size="sm" variant="ghost" onClick={() => void loadOlder()}>Load earlier messages</Button>
                  ) : (
                    <span className="text-(--fg3)">Beginning of conversation</span>
                  )}
                </div>
              )}
              {subagentId && !subagent ? (
                <p className="py-(--s7) text-center text-(length:--fs-sm) text-(--fg3)">This subagent isn't in the loaded part of the conversation.</p>
              ) : (
                <ThreadView
                  scrollRef={threadScrollRef}
                  pinRequests={!readOnly && !subagentId}
                  retry={!subagent && thread.retry ? {
                    status: thread.retry,
                    model: retryModel,
                    actions: readOnly ? undefined : (
                      <>
                        {/* Stop first: the resent prompt waits in the queue until the stopped turn ends. */}
                        <Button type="button" size="sm" variant="ghost" disabled={!canRetry || stopping} onClick={() => cancelTurn.mutate(undefined, undefined, { onSuccess: retryLastPrompt })}><RotateCcw aria-hidden /> Retry now</Button>
                        {chatConfig.modelOption && <Button type="button" size="sm" variant="ghost" onClick={() => document.querySelector<HTMLElement>('[data-slot="model-effort"]')?.click()}>Change model</Button>}
                        <Button type="button" size="sm" variant="ghost" disabled={stopping} onClick={() => stopTurn()}><Square aria-hidden className="fill-current" /> Stop</Button>
                      </>
                    ),
                  } : undefined}
                  items={subagent ? thread.items : withSending(thread.items, entries, composer.pendingSends)}
                  machine={machine}
                  sessionId={sessionId}
                  readOnly={readOnly}
                  agent={subagent?.title || agentName}
                  working={live && (subagent ? subagentRunning(subagent) && !thread.needs_you : thread.working && !thread.needs_you)}
                  onQuote={readOnly || subagent ? undefined : quoteReply}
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
                  // The gateway restarts a running chat once its agent is signed in; a stopped one resumes here.
                  onSignedIn={!subagent && !readOnly && (resumable || live)
                    ? () => { if (resumable) resume.mutate("") }
                    : undefined}
                />
              )}
              </>
            )}
          </div>
        </div>
      {!readOnly && subagent && (
        <div className="pointer-events-none absolute inset-x-0 bottom-0 z-20 px-(--s4) pb-(--s5)">
          <div className="pointer-events-auto mx-auto flex w-full max-w-180 items-center gap-(--s3) rounded-(--r-sheet) bg-(--window) px-(--s4) py-(--s2) text-(length:--fs-sm) shadow-(--shadow-composer)">
            <span className="min-w-0 flex-1 truncate text-(--fg2)">{`${agentName} owns this conversation. Approvals and Stop work here.`}</span>
            {subagentRunning(subagent) && subagent.cancellable && !subagent.id.startsWith("tool:") && (
              <Button type="button" size="sm" disabled={stopSubagent.isPending} onClick={() => stopSubagent.mutate(subagent.id)}>
                <Square aria-hidden className="fill-current" /> Stop
              </Button>
            )}
            <Button type="button" size="sm" variant="ghost" onClick={closeSubagent}><ArrowLeft aria-hidden /> Back</Button>
          </div>
        </div>
      )}
      {!readOnly && !subagentId && (
        <Composer
          composer={composer} machine={machine} machineName={machineName} sessionId={sessionId} info={info} parent={parent} history={history}
          chatConfig={chatConfig} commands={commands} compact={canCompact ? compact : undefined}
          starting={starting} resumable={resumable} awaitingSignIn={resumable && signInOpen} needsUpdate={needsUpdate} stopping={cancelTurn.isPending} onStop={() => cancelTurn.mutate()}
          onFork={canFork && !fork.isPending ? forkChat : undefined} onSwitchTerminal={onSwitchTerminal} onGoalCommand={goalCommand}
          threadScrollRef={threadScrollRef} stickToBottomRef={stickToBottomRef}
        >
          <GoalPill
            goal={goal}
            plan={plan}
            readOnly={readOnly || needsUpdate}
            signInOpen={signInOpen}
            onEdit={() => setGoalSheet({ objective: goal?.objective ?? "" })}
            onAction={goalAction}
          />
          {waits.length > 0 && (
            <div data-slot="waiting-strip" role="status" className="flex min-w-0 items-center gap-(--s3) rounded-(--r-ctl) bg-(--card) bg-[linear-gradient(var(--accent-soft),var(--accent-soft))] px-(--s3) py-(--s2) text-(length:--fs-sm) text-(--fg2)">
              <span aria-hidden data-slot="agent-dot" data-state="waiting" className="agent-dot static! shrink-0" />
              <span className="min-w-0 truncate">
                <strong className="font-semibold text-(--fg)">Waiting</strong> for {waitingDetail(waits, chatName, waitNow)} · {agentName} wakes by itself
              </span>
            </div>
          )}
          <RequestDock key={sessionId} items={parent.items} machine={machine} sessionId={sessionId} agent={agentName} />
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
          offline={offline}
          sessionId={sessionId}
          readOnly={readOnly || needsUpdate}
          onOpenReview={(path) => openReview(path)}
          git={git ? (
            <GitInspectorSections machine={machine} sessionId={sessionId} git={git} readOnly={readOnly || needsUpdate} onAskRebase={askAgent} />
          ) : canLoadGit && !readOnly ? (
            <Section title="Branch">
              <div className="flex flex-col items-start gap-(--s2)">
                <Button type="button" size="sm" data-ui="panel.load-git" disabled={gitDetails.isFetching} onClick={() => void gitDetails.refetch()}>
                  {gitDetails.isFetching ? "Loading Git details…" : "Load Git details"}
                </Button>
                {gitDetails.error && <FieldError>{gitDetails.error.message}</FieldError>}
              </div>
            </Section>
          ) : undefined}
        />
        {goalEditorLoaded && (
          <Suspense>
            <GoalSheet open={Boolean(goalSheet)} onOpenChange={(open) => !open && setGoalSheet(undefined)} machine={machine} sessionId={sessionId} goal={goal} initialObjective={goalSheet?.objective} />
          </Suspense>
        )}
      </div>
    </div>
  )
}
