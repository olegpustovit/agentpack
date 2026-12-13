import { contextActions, pasteText } from "@/components/kit/context-actions"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { useEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from "react"
import { AttachmentRow } from "./attachment-row"
import { Pending } from "@/components/kit/feedback"
import { ConfirmAlert, ConfirmAlertContent } from "@/components/kit/overlays"
import { agentsQuery } from "@/features/agents/queries"
import { pendingSessionMove } from "@/features/sessions/actions"
import { pendingChatClaim, type SendingIntent } from "@/features/sessions/start"
import { loadSending, saveSending, sendingKey } from "@/lib/sending"
import { sessionsQuery } from "@/features/sessions/queries"
import { agentIds } from "@/features/sessions/rules"
import type { SessionInfo } from "@/lib/api-types"
import { harnessName } from "@/lib/format"
import { newIntentID, useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { api } from "@/lib/api"
import { use as trackUse } from "@/lib/telemetry"
import { conversationErrorMessage, conversationNeedsUpdate, promptNotQueued } from "./queries"
import type { LogEntry, ThreadItem, ThreadState, UserMessagePayload } from "./model"
import { reduceThread } from "./reducer"
import { userImageSrc } from "./thread-view"
import { parseGoalCommand } from "./goal-sheet"
import { QueueChips, sendNowDismisses } from "./queue-chips"
import { quiet } from "@/features/sessions/galley"
import { cn } from "@/lib/utils"
import type { useHistoryPaging } from "./conversation-log"
import { ModelEffortControl, PermissionControl, type useChatConfig } from "./chat-config"
import { ContextMeter } from "./context-meter"
import { commandSpans, type AgentCommand, filterAtHints, filterSlashHints, moveHint, slashQuery, type ComposerHint } from "./composer-hints"
import { ComposerHintsMenu, insertComposerHint } from "./composer-hints-menu"
import { listDiffChanges } from "./diff-summary"
import { tellAgent, useReferences } from "@/features/threads/queries"
import { forgetStagedFile, loadAttachments, readStagedFile, revokePreview, saveAttachments, stageFile, uploadBlob, type DraftUpload, type PendingAttachment } from "./upload-blob"
import { filesFromClipboard, isPreviewImage, promptRequest } from "./composer-attach"

type UploadedAttachment = PendingAttachment & { name: string }
export type SendInput = {
  text: string
  /** Send into the current turn when supported, or send this next. */
  steer?: boolean
  attachments: (Pick<PendingAttachment, "sha" | "mime" | "width" | "height"> & { name?: string })[]
  uploads?: DraftUpload[]
  resourceLink?: { sha: string; name: string }
  clearComposer: boolean
}
type GoalCommand = NonNullable<ReturnType<typeof parseGoalCommand>>

const draftKey = (machine: string, sessionId: string) => `agentpack:draft:${machine}/${sessionId}`

type SentPrompt = { text: string; ts: number }
const PROMPT_HISTORY = 50
const promptHistoryKey = (machine: string, directory: string) => `agentpack:prompts:${machine}:${directory}`
function loadPromptHistory(key: string): SentPrompt[] {
  try {
    const stored: unknown = JSON.parse(localStorage.getItem(key) ?? "[]")
    return Array.isArray(stored) ? stored.filter((item): item is SentPrompt => typeof item?.text === "string" && typeof item?.ts === "number") : []
  } catch {
    return []
  }
}
// Newest first, one entry per text, at most PROMPT_HISTORY.
export function mergePromptHistory(...lists: SentPrompt[][]): SentPrompt[] {
  const seen = new Set<string>()
  return lists.flat().sort((a, b) => b.ts - a.ts).filter((item) => item.text.trim() && !seen.has(item.text) && seen.add(item.text)).slice(0, PROMPT_HISTORY)
}
function rememberPrompt(key: string, text: string) {
  try {
    localStorage.setItem(key, JSON.stringify(mergePromptHistory([{ text, ts: Date.now() }], loadPromptHistory(key))))
  } catch {
    // Storage can be blocked; recall then covers only this chat.
  }
}
// Prompts a person typed in this chat; messages sent by another chat's agent carry `from`.
function humanPrompts(items: ThreadItem[]): SentPrompt[] {
  return items.flatMap((item) => {
    const data = item.data as UserMessagePayload
    const text = data.text?.text
    return item.kind === "user_message_chunk" && !data.from && text?.trim() ? [{ text, ts: item.ts ?? 0 }] : []
  })
}
function loadDraft(key: string) {
  try {
    return sessionStorage.getItem(key) ?? ""
  } catch {
    return ""
  }
}

function loadUploads(key: string): DraftUpload[] {
  try {
    const saved: unknown = JSON.parse(sessionStorage.getItem(key) ?? "[]")
    return Array.isArray(saved) ? saved.filter((file) => typeof file?.id === "string" && typeof file.name === "string") : []
  } catch {
    return []
  }
}

// The text, attachments and uploads of one draft, kept under key so switching away and reloading keep them.
export function useComposerDraft({ key, upload, previewSrc, readOnly }: {
  key: string
  upload: (file: File) => Promise<PendingAttachment>
  previewSrc: (sha: string) => string
  readOnly?: boolean
}) {
  const [draft, setDraft] = useState(() => loadDraft(key))
  const recalledPromptRef = useRef<{ index: number; text: string } | null>(null)
  const inputRef = useRef<HTMLTextAreaElement>(null)
  const [attachments, setAttachmentsState] = useState<UploadedAttachment[]>(() => loadAttachments(`${key}:attachments`, previewSrc))
  // Saved with the draft, so switching chats and coming back keeps them.
  function setAttachments(update: (current: UploadedAttachment[]) => UploadedAttachment[]) {
    setAttachmentsState((current) => {
      const next = update(current)
      for (const item of current) if (!next.includes(item)) revokePreview(item.previewUrl)
      saveAttachments(`${key}:attachments`, next)
      return next
    })
  }
  const uploadKey = key + ":uploads"
  const [uploads, setUploads] = useState<(DraftUpload & { error?: Error })[]>(() => loadUploads(uploadKey))
  const draftUploads = useRef(uploads)
  const uploading = useRef(new Map<string, Promise<UploadedAttachment>>())
  function updateUploads(next: typeof uploads) {
    draftUploads.current = next
    setUploads(next)
    try {
      if (next.length) sessionStorage.setItem(uploadKey, JSON.stringify(next.map(({ id, name }) => ({ id, name }))))
      else sessionStorage.removeItem(uploadKey)
    } catch {
      // Storage can be blocked; the files then stay in this draft until it closes.
    }
  }
  function uploadFile(item: DraftUpload) {
    const previous = uploading.current.get(item.id)
    if (previous) return previous
    const promise = readStagedFile(item).then(async (file) => ({ ...await upload(file), name: item.name }))
    uploading.current.set(item.id, promise)
    void promise.catch(() => { uploading.current.delete(item.id) })
    return promise
  }
  function forgetUpload(id: string) {
    uploading.current.delete(id)
    forgetStagedFile(id)
  }
  function removeUpload(id: string) {
    updateUploads(draftUploads.current.filter((item) => item.id !== id))
    void uploading.current.get(id)?.then(({ previewUrl }) => revokePreview(previewUrl), () => undefined)
    forgetUpload(id)
  }
  // Uploads that went out with a message leave the draft.
  function sentUploads(sent: DraftUpload[] = []) {
    updateUploads(draftUploads.current.filter((item) => !sent.some(({ id }) => id === item.id)))
  }
  function retryUpload(item: DraftUpload) {
    updateUploads(draftUploads.current.map((current) => current.id === item.id ? { id: item.id, name: item.name } : current))
    void uploadFile(item).then((attachment) => {
      if (!draftUploads.current.some(({ id }) => id === item.id)) return
      setAttachments((current) => [...current, attachment])
      updateUploads(draftUploads.current.filter(({ id }) => id !== item.id))
      forgetUpload(item.id)
    }, (error: Error) => {
      updateUploads(draftUploads.current.map((current) => current.id === item.id ? { ...item, error } : current))
    })
  }
  function attachFiles(files: File[]) {
    if (!files.length) return
    const picked = files.map((file) => {
      const id = newIntentID()
      void stageFile(id, file).catch((error: unknown) => hud.error("Couldn't save the attachment locally.", undefined, error))
      return { id, name: file.name }
    })
    updateUploads([...draftUploads.current, ...picked])
    picked.forEach(retryUpload)
  }
  const restoredUploads = useRef(false)
  useEffect(() => {
    if (readOnly || restoredUploads.current) return
    restoredUploads.current = true
    draftUploads.current.forEach(retryUpload)
  })
  useEffect(() => {
    const save = draft && recalledPromptRef.current?.text !== draft
    try {
      if (save) sessionStorage.setItem(key, draft)
      else sessionStorage.removeItem(key)
    } catch {
      // Storage can be blocked; the draft then lives only in memory.
    }
  }, [draft, key])
  useEffect(() => {
    const input = inputRef.current
    if (!input) return
    input.style.height = "auto"
    input.style.height = `${Math.min(input.scrollHeight, 180)}px`
  }, [draft])
  return { draft, setDraft, recalledPromptRef, inputRef, attachments, setAttachments, uploads, attachFiles, retryUpload, removeUpload, uploadFile, forgetUpload, sentUploads, uploading }
}

// The draft and the sends in flight. The pane holds it because quoting, retrying,
// sign-in and the inspector also write to the composer or send through it.
export function useComposer({ machine, sessionId, info, entries, reportTimings, readOnly }: {
  machine: string
  sessionId: string
  info?: SessionInfo
  entries: LogEntry[]
  reportTimings: boolean
  readOnly?: boolean
}) {
  const target = async () => (await (pendingChatClaim(sessionId) ?? pendingSessionMove(sessionId)))?.id ?? sessionId
  const composerDraft = useComposerDraft({
    key: draftKey(machine, sessionId),
    upload: async (file) => uploadBlob(`/api/sessions/${encodeURIComponent(await target())}/conversation/blobs`, file, machine),
    previewSrc: (sha) => userImageSrc(machine, sessionId, sha),
    readOnly,
  })
  const { setDraft, setAttachments, uploadFile, forgetUpload, sentUploads, uploading } = composerDraft

  // Messages on their way are saved with the draft: after a reload they show again and go out once more
  // under the same ID, which the gateway and worker take only once.
  const key = sendingKey(machine, sessionId)
  const received = useMemo(() => confirmedPrompts(entries), [entries])
  const [pendingSends, setPendingSendsState] = useState<SendingIntent[]>(() => loadSending<SendingIntent>(key))
  const [failedSends, setFailedSends] = useState<string[]>([])
  function setPendingSends(update: SendingIntent[] | ((current: SendingIntent[]) => SendingIntent[])) {
    setPendingSendsState((current) => {
      const next = typeof update === "function" ? update(current) : update
      saveSending(key, next.map((item) => ({ ...item, startedAt: undefined })))
      return next
    })
  }
  useEffect(() => {
    if (!pendingSends.length) return
    const pending = pendingSends.filter((item) => {
      if (!received.has(item.id)) return true
      if (item.startedAt !== undefined) {
        chatTiming("prompt-confirmed", item.startedAt, reportTimings)
      }
      return false
    })
    if (pending.length !== pendingSends.length) setPendingSends(pending)
  }, [received, pendingSends, reportTimings])
  const discardSend = (id: string) => setPendingSends((pending) => pending.filter((item) => item.id !== id))
  const send = useIntent({
    scope: { id: sessionId },
    request: async (input: SendInput, id) => {
      const uploaded = await Promise.all((input.uploads ?? []).map(uploadFile))
      const attachments = [...input.attachments, ...uploaded]
      const request = promptRequest(
        input.text,
        attachments,
        info?.conversation_state === "starting" ? undefined : info?.agent_capabilities?.promptCapabilities?.image,
        input.resourceLink,
      )
      const path = `/api/sessions/${encodeURIComponent(await target())}` as const
      const result = await api<{ queued?: string }>(`${path}/conversation/${request.path}`, {
        machine,
        method: "POST",
        idempotencyKey: id,
        body: input.steer ? { ...request.body, steer: true } : request.body,
      })
      return { result, attachments }
    },
    // Keep failed sends and their attachments under the same ID for Retry and reload.
    apply: (input, id) => {
      const startedAt = performance.now()
      setFailedSends((current) => current.filter((failed) => failed !== id))
      setPendingSends((pending) => [...pending.filter((item) => item.id !== id), { ...input, id, startedAt }])
      if (input.clearComposer) {
        setDraft((current) => current.trim() === input.text ? "" : current)
        setAttachments((current) => current.filter((item) => !input.attachments.includes(item)))
        sentUploads(input.uploads)
      }
      return () => {
        setFailedSends((current) => [...current, id])
        if (input.clearComposer && !input.attachments.length && !input.uploads?.length) setDraft((current) => current || input.text)
      }
    },
    accepted: ({ result, attachments }, input, id) => {
      for (const item of input.uploads ?? []) {
        void uploading.current.get(item.id)?.then(({ previewUrl }) => revokePreview(previewUrl), () => undefined)
        forgetUpload(item.id)
      }
      if (input.uploads?.length && result?.queued === id) {
        setPendingSends((pending) => pending.map((item) => item.id === id ? { ...item, attachments, uploads: undefined } : item))
      }
      if (result?.queued !== id) discardSend(id)
    },
    failed: (error, input, retry) => {
      hud.error(
        conversationErrorMessage(machine, input.steer ? "steer the agent" : input.attachments.length > 1 ? "send attachments" : "send a message", error),
        conversationNeedsUpdate(error) ? undefined : retry, error,
      )
    },
  })
  const resent = useRef(false)
  useEffect(() => {
    if (resent.current || readOnly) return
    resent.current = true
    if (pendingChatClaim(sessionId)) return
    // A start's attachments are not in storage; one with nothing else to send waits for its start to record it.
    for (const item of loadSending<SendingIntent>(key)) if (item.text || item.attachments.length || item.uploads?.length) send.mutate({ ...item, clearComposer: false }, item.id)
  }, [send, key, sessionId, readOnly])
  return { ...composerDraft, pendingSends: pendingSends.filter(({ id }) => !received.has(id) && !failedSends.includes(id)), send }
}

// The dock floating over the thread: queued messages, the pane's strips (children), and the message field.
export function Composer({
  composer, machine, sessionId, info, parent, history, chatConfig, commands, compact, contextReport,
  starting, needsUpdate, stopping, onFork, onSwitchTerminal, onGoalCommand,
  threadScrollRef, stickToBottomRef, children, to, members,
}: {
  /** A chat's useComposer, or an agent thread's draft with its own send. */
  composer: ReturnType<typeof useComposerDraft> & { send: { mutate: (input: SendInput) => void } }
  machine: string
  sessionId: string
  info?: SessionInfo
  parent: ThreadState
  /** Absent in an agent thread, whose earlier prompts are not recalled. */
  history?: ReturnType<typeof useHistoryPaging>
  /** Absent in an agent thread, which shows `to` instead of the model controls. */
  chatConfig?: ReturnType<typeof useChatConfig>
  to?: ReactNode
  /** An agent thread's members, ranked first in @; marks an agent thread, which tags pasted session IDs and lists no files. */
  members?: string[]
  commands: AgentCommand[]
  /** Absent when the agent doesn't offer compaction. */
  compact?: () => void
  contextReport?: () => void
  starting: boolean
  needsUpdate: boolean
  stopping?: boolean
  /** Absent when the chat can't be forked now. */
  onFork?: () => void
  onSwitchTerminal?: () => void
  onGoalCommand?: (command: GoalCommand) => void
  threadScrollRef: RefObject<HTMLDivElement | null>
  stickToBottomRef: RefObject<boolean>
  children?: ReactNode
}) {
  const queryClient = useQueryClient()
  const { draft, setDraft, recalledPromptRef, inputRef, attachments, setAttachments, uploads, attachFiles, retryUpload, removeUpload, send } = composer
  const [hintIndex, setHintIndex] = useState(0)
  const [asked, setAsked] = useState(false)
  const [hintsClosed, setHintsClosed] = useState(false)
  // The caret, valid only for the draft it was read from; a draft set by code puts it at the end.
  const [caret, setCaret] = useState<{ draft: string; at: number }>()
  const backdropRef = useRef<HTMLDivElement>(null)
  const fileInputRef = useRef<HTMLInputElement>(null)
  const dockRef = useRef<HTMLDivElement>(null)
  const agentName = harnessName(info?.harness ?? "agent")
  const steering = info?.agent_capabilities?.steering === true
  // Prompt history is shared by every chat in the folder; a chat without one keeps its own.
  const promptKey = promptHistoryKey(machine, info?.directory || sessionId)
  const projectPrompts = (items: ThreadItem[]) => mergePromptHistory(humanPrompts(items), loadPromptHistory(promptKey))

  // Opening a chat (the pane is keyed by session) puts the caret in the composer, unless focus is
  // already in another field. Touch screens skip it so the keyboard does not cover the thread.
  useEffect(() => {
    if (!matchMedia("(pointer: fine)").matches) return
    const active = document.activeElement
    if (active && active !== document.body && !active.closest("a, [data-source-row]")) return
    inputRef.current?.focus({ preventScroll: true })
  }, [inputRef])
  // The composer floats over the thread; the thread reserves exactly its height, so the last
  // message sits a short gap above it however many attachments or lines the composer holds.
  useEffect(() => {
    const dock = dockRef.current
    const thread = threadScrollRef.current
    if (!dock || !thread) return
    const observer = new ResizeObserver(() => {
      thread.style.setProperty("--composer-h", `${dock.offsetHeight}px`)
      if (stickToBottomRef.current) thread.scrollTop = thread.scrollHeight
    })
    observer.observe(dock)
    return () => {
      observer.disconnect()
      thread.style.removeProperty("--composer-h")
    }
  }, [threadScrollRef, stickToBottomRef])

  // The chat carries on with another agent, which gets the transcript with the next message.
  const [agentMenuOpen, setAgentMenuOpen] = useState(false)
  const [confirmAgent, setConfirmAgent] = useState<string>()
  const { data: agents } = useQuery({ ...agentsQuery(machine), enabled: agentMenuOpen })
  const switchAgent = useIntent({
    request: (harness: string, idempotencyKey) =>
      api(`/api/sessions/${encodeURIComponent(sessionId)}/harness`, { machine, method: "POST", idempotencyKey, body: { harness } }),
    accepted: () => queryClient.invalidateQueries({ queryKey: sessionsQuery(false).queryKey }),
    failed: (error, harness, retry) =>
      hud.error(conversationErrorMessage(machine, `switch to ${harnessName(harness)}`, error), conversationNeedsUpdate(error) ? undefined : retry, error),
  })
  const steerQueued = useIntent({
    request: (queueId: string, idempotencyKey) =>
      api(`/api/sessions/${encodeURIComponent(sessionId)}/conversation/queue/${encodeURIComponent(queueId)}/steer`, { machine, method: "POST", idempotencyKey }),
    failed: (error, _queueId, retry) => promptNotQueued(error) ? undefined : hud.error(
      conversationErrorMessage(machine, "steer with the queued message", error), conversationNeedsUpdate(error) ? undefined : retry, error,
    ),
  })
  const canSend = (draft.trim().length > 0 || attachments.length > 0 || uploads.length > 0) && !needsUpdate
  // Stop takes effect at once: the turn reads as over while the cancel is on its way.
  const working = !starting && parent.working && !stopping
  // A permission or question is open: Enter queues, and sending now dismisses it first. Not tied to
  // `working`, which is false while the worker reports needs_you.
  const held = !starting && parent.needs_you
  const nextQueued = parent.queue?.find((item) => !item.steer && !item.delivered)

  const references = useReferences()

  function submit(steer = false) {
    // OWNER REQUIREMENT: removed once by an audit (fdc2f019); do not remove.
    if (!draft.trim() && attachments.length === 0 && uploads.length === 0) {
      if (nextQueued && !needsUpdate && !starting && !parent.needs_you && !steerQueued.isPending) steerQueued.mutate(nextQueued.queueId)
      else setAsked(true)
      return
    }
    if (!canSend) return
    // Sending always goes to the end, wherever the reader was, even when the message only queues.
    stickToBottomRef.current = true
    const thread = threadScrollRef.current
    if (thread) thread.scrollTop = thread.scrollHeight
    recalledPromptRef.current = null
    const text = draft.trim()
    if (text) rememberPrompt(promptKey, text)
    const goalCommand = attachments.length === 0 && uploads.length === 0 && !members ? parseGoalCommand(text) : undefined
    if (goalCommand) {
      setDraft("")
      onGoalCommand?.(goalCommand)
      return
    }
    // A message that opens with @Agent is for that Crew agent, not for this chat's agent, which would start its own session.
    const route = !members && attachments.length === 0 && uploads.length === 0 ? references.route(text, sessionId) : undefined
    if (route) {
      setDraft("")
      tellAgent(queryClient, route, route.text)
      return
    }
    // An agent that takes messages mid-turn gets them at once; one that would have to be interrupted queues them.
    send.mutate({ text, attachments, uploads, clearComposer: true, steer: !starting && (steer || (!held && working && steering)) })
  }

  const diffPaths = listDiffChanges(parent.items).map((change) => change.path)
  const caretAt = caret?.draft === draft ? caret.at : draft.length
  const beforeCaret = draft.slice(0, caretAt)
  // An agent thread runs no gateway commands.
  const slashHints = filterSlashHints(beforeCaret, commands, { includeGateway: !members }).filter((hint) => hint.value !== "/fork" || onFork)
  const atHints = [...references.hints(beforeCaret, members), ...(members ? [] : filterAtHints(beforeCaret, diffPaths))]
  const spans = draft.includes("/") ? commandSpans(draft, commands, { includeGateway: !members }) : []
  const composerHints = hintsClosed ? [] : slashHints.length > 0 ? slashHints : atHints
  const activeHint = Math.min(hintIndex, Math.max(composerHints.length - 1, 0))
  const hintTitle = slashHints.length > 0 ? "Commands" : members ? "Agents" : "Files in this thread"
  // Up on an empty composer walks back through the prompts typed in this project, newest first.
  async function recallPrompt(direction: -1 | 1, input: HTMLTextAreaElement) {
    const current = recalledPromptRef.current
    const index = (current?.text === draft ? current.index : -1) - direction
    let prompts = projectPrompts(history?.transcript.items ?? [])
    if (index >= prompts.length && history?.hasOlder && prompts.length < PROMPT_HISTORY) {
      const known = prompts.length
      const loaded = await history.loadOlder(true, (rows) => projectPrompts(reduceThread(history.historyKey, rows).items).length > known)
      if (!loaded || inputRef.current !== input || input.value !== draft || recalledPromptRef.current !== current) return
      prompts = projectPrompts(reduceThread(history.historyKey, loaded).items)
    }
    if (index >= prompts.length) return
    const next = index >= 0 ? { index, text: prompts[index]!.text } : null
    recalledPromptRef.current = next
    setHintsClosed(Boolean(next))
    setCaret(undefined)
    setDraft(next?.text ?? "")
  }
  function pickHint(hint: ComposerHint) {
    setHintIndex(0)
    if (hint.value === "/fork") {
      onFork?.()
      setDraft("")
      return
    }
    if (hint.value === "/goal" && draft.trim() === "/goal") {
      setDraft("/goal ")
      return
    }
    if (hint.value === "/terminal") {
      onSwitchTerminal?.()
      setDraft("")
      return
    }
    insertComposerHint(inputRef.current, draft, caretAt, hint, (value, at) => {
      setDraft(value)
      setCaret({ draft: value, at })
    })
  }
  return (
    <div
      className="pointer-events-none absolute inset-x-0 bottom-0 z-20"
      onDragOver={(event) => {
        if (event.dataTransfer.types.includes("Files")) event.preventDefault()
      }}
      onDrop={(event) => {
        event.preventDefault()
        if (!needsUpdate) attachFiles(Array.from(event.dataTransfer.files))
      }}
    >
      <div ref={dockRef} className="pointer-events-auto flex w-full flex-col bg-(--bg)">
        <div className="px-(--origin)"><div className="max-w-(--measure)"><QueueChips
          queue={starting ? [] : parent.queue ?? []}
          machine={machine}
          sessionId={sessionId}
          readOnly={needsUpdate || starting}
          steering={steerQueued.isPending ? steerQueued.input : undefined}
          steerJoins={steering}
          held={held}
          onSteer={steerQueued.mutate}
        /></div></div>
        {children}
        <div {...contextActions(() => needsUpdate ? [] : [
          { label: "Attach files", run: () => fileInputRef.current?.click() },
          { label: "Paste", disabled: !navigator.clipboard?.readText, run: () => pasteText(inputRef.current, setDraft) },
        ])} className="px-(--origin) pt-(--s4) pb-(--s2) min-[761px]:pb-[max(var(--s2),env(safe-area-inset-bottom))]">
        <div className="flex w-full max-w-(--measure) flex-col">
          <div className="relative flex min-h-(--ctl-h) flex-col gap-(--s2)">
            {attachments.map((item, index) => (
              <AttachmentRow key={`${item.sha}-${index}`} name={item.name} previewUrl={item.previewUrl} disabled={needsUpdate} onRemove={() => setAttachments((current) => current.filter((_, attachmentIndex) => attachmentIndex !== index))} />
            ))}
            {uploads.map((file) => (
              <AttachmentRow key={file.id} name={file.name} previewUrl="" pending={!file.error} disabled={needsUpdate} error={file.error} retry={file.error && !needsUpdate ? () => retryUpload(file) : undefined} onRemove={() => removeUpload(file.id)} />
            ))}
            <ComposerHintsMenu id="composer-hints-list" activeIndex={activeHint} title={hintTitle} hints={composerHints} onPick={pickHint} query={slashQuery(beforeCaret)?.query ?? ""} agentName={agentName} />
            <div className="flex items-end gap-(--s4) border-b-2 border-(--edge) py-(--s1)">
            <div className="relative min-w-0 flex-1">
              {spans.some((span) => span.command) && (
                // Marks commands behind the transparent textarea, which cannot style its own text.
                <div ref={backdropRef} aria-hidden className="pointer-events-none absolute inset-0 overflow-hidden py-0.5 text-(length:--t-chat) leading-6 wrap-break-word whitespace-pre-wrap text-transparent">
                  {spans.map((span, index) => span.command ? <mark key={index} data-command className=" bg-(--accent-soft) text-transparent">{span.text}</mark> : span.text)}{" "}
                </div>
              )}
              <textarea
                ref={inputRef}
                id="conversation-message"
                data-ui="composer.message"
                aria-label="Message"
                rows={1}
                placeholder={needsUpdate && !members ? "Update this peer to open the conversation…" : held || nextQueued || (working && !steering) ? "Message · sends after this turn" : "Message"}
                value={draft}
                disabled={needsUpdate}
                aria-controls={composerHints.length > 0 ? "composer-hints-list" : undefined}
                aria-activedescendant={composerHints.length > 0 ? `composer-hints-list-${activeHint}` : undefined}
                onScroll={(event) => { if (backdropRef.current) backdropRef.current.scrollTop = event.currentTarget.scrollTop }}
                onSelect={(event) => setCaret({ draft: event.currentTarget.value, at: event.currentTarget.selectionStart })}
                onChange={(event) => {
                  recalledPromptRef.current = null
                  setAsked(false)
                  setDraft(event.currentTarget.value)
                  setCaret({ draft: event.currentTarget.value, at: event.currentTarget.selectionStart })
                  setHintIndex(0)
                  setHintsClosed(false)
                }}
                onPaste={(event) => {
                  const files = filesFromClipboard(event.clipboardData)
                  if (files.length > 0) {
                    event.preventDefault()
                    if (!needsUpdate) attachFiles(files)
                    return
                  }
                  const tagged = members && references.tag(event.clipboardData.getData("text/plain"))
                  if (!tagged) return
                  event.preventDefault()
                  // insertText keeps the paste on the field's own undo stack and fires onChange.
                  const field = event.currentTarget
                  if (!document.execCommand("insertText", false, tagged)) {
                    field.setRangeText(tagged, field.selectionStart, field.selectionEnd, "end")
                    setDraft(field.value)
                    setCaret({ draft: field.value, at: field.selectionStart })
                  }
                }}
                onKeyDown={(event) => {
                  if (event.nativeEvent.isComposing || event.keyCode === 229) return
                  if (event.key === "Enter" && !event.shiftKey && (event.metaKey || event.ctrlKey)) {
                    event.preventDefault()
                    if (!event.repeat) {
                      trackUse("key.send-mod")
                      submit(true)
                    }
                    return
                  }
                  if (composerHints.length > 0) {
                    const move = event.key === "ArrowDown" ? 1 : event.key === "ArrowUp" ? -1 : 0
                    if (move) {
                      event.preventDefault()
                      setHintIndex(moveHint(activeHint, move, composerHints.length))
                      return
                    }
                    if (event.key === "Tab" || (event.key === "Enter" && !event.shiftKey)) {
                      event.preventDefault()
                      pickHint(composerHints[activeHint]!)
                      return
                    }
                    if (event.key === "Escape") {
                      event.preventDefault()
                      trackUse("key.escape")
                      setHintsClosed(true)
                      return
                    }
                  }
                  if (!event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey &&
                    ((event.key === "ArrowUp" && !draft) ||
                      ((event.key === "ArrowUp" || event.key === "ArrowDown") && recalledPromptRef.current?.text === draft))) {
                    event.preventDefault()
                    trackUse("key.recall")
                    void recallPrompt(event.key === "ArrowUp" ? -1 : 1, event.currentTarget)
                    return
                  }
                  if (event.key === "Enter" && !event.shiftKey) {
                    event.preventDefault()
                    if (!event.repeat) {
                      trackUse("key.send")
                      submit()
                    }
                  }
                }}
                className="relative block field-sizing-content min-h-7 max-h-45 w-full resize-none border-0 bg-transparent py-0.5 text-(length:--t-chat) leading-6 text-(--text) caret-(--signal-text) outline-none! placeholder:text-(--text2)"
              />
            </div>
            <button
              type="button"
              data-ui="composer.send"
              aria-disabled={!canSend}
              title={held ? `Queue for after your answer (↵) · ${sendNowDismisses}` : working && !steering ? "Queue for after this turn (↵) · ⌘↵ interrupts and sends now" : "Send (↵)"}
              // A rule, not a box: Galley marks things with rules. Text starts on the transcript's edge; Send is a word, so Send is text that darkens when there is something to send.
              // The word centres on the last text line (14 px up): a touch-height control would otherwise ride above it.
              className="-mb-[calc(var(--ctl)/2_-_14px)] inline-flex h-(--ctl) shrink-0 cursor-pointer items-center px-(--s2) text-(length:--t-body) font-[650] text-(--text) hover:bg-(--press) aria-disabled:cursor-default aria-disabled:text-(--text2) aria-disabled:hover:bg-transparent"
              onClick={() => submit()}
            >
              Send
            </button>
            </div>
          </div>
          {asked && !canSend && <p role="status" className="pt-(--s2) text-(length:--t-meta) text-(--text2)">Write a message first.</p>}
          <div data-slot="composer-controls" className="mt-(--s2) flex min-h-(--ctl) min-w-0 items-center gap-5 text-(length:--t-small) [&_button]:text-(length:--t-small) [&_button:disabled]:opacity-100 [&_[data-slot=model-effort]]:text-(--text) [&_[data-slot=model-effort]]:underline [&_[data-slot=model-effort]]:decoration-2 [&_[data-slot=model-effort]]:underline-offset-4 [&_[data-slot=permission-control]:not([data-danger=true])]:text-(--text) [&_[data-slot=permission-control]]:underline [&_[data-slot=permission-control]]:decoration-2 [&_[data-slot=permission-control]]:underline-offset-4 [&_[data-slot=context-meter]]:text-(--text2)">
            <input
              ref={fileInputRef}
              type="file"
              multiple
              className="sr-only"
              onChange={(event) => {
                const files = Array.from(event.currentTarget.files ?? [])
                event.currentTarget.value = ""
                if (!needsUpdate) attachFiles(files)
              }}
            />
            <button type="button" aria-label="Attach files" data-ui="composer.attach" data-context-label="Attach files" disabled={needsUpdate} onClick={() => fileInputRef.current?.click()} className={cn(quiet, "shrink-0 disabled:inline-flex")}>Attach</button>
            {to}
            {chatConfig && <PermissionControl config={chatConfig} needsUpdate={needsUpdate} />}
            <ConfirmAlert open={!!confirmAgent} onOpenChange={(open) => !open && setConfirmAgent(undefined)}>
              {confirmAgent && (
                <ConfirmAlertContent
                  title={`Switch to ${harnessName(confirmAgent)}?`}
                  description={`Your next message goes to ${harnessName(confirmAgent)} with a summary of this conversation.`}
                  destructive={false}
                  destructiveLabel={`Switch to ${harnessName(confirmAgent)}`}
                  onConfirm={() => {
                    switchAgent.mutate(confirmAgent)
                    setConfirmAgent(undefined)
                  }}
                />
              )}
            </ConfirmAlert>
            {switchAgent.isPending && switchAgent.input && <Pending pending className="truncate text-(--text2)">{harnessName(switchAgent.input)}</Pending>}
            {chatConfig && (
              <ModelEffortControl
                config={chatConfig}
                harness={info?.harness}
                needsUpdate={needsUpdate}
                continueWith={info?.transport === "acp" && !starting && !needsUpdate ? {
                  current: info.harness,
                  agents: agentIds.map((id) => {
                    const installed = agents?.find((agent) => agent.harness === id)?.installed
                    return { id, label: harnessName(id), disabled: installed === false, note: installed === false ? "Not installed" : undefined }
                  }),
                  onOpenChange: setAgentMenuOpen,
                  onPick: setConfirmAgent,
                } : undefined}
              />
            )}
            {parent.context_limit !== undefined && parent.context_tokens !== undefined && (
              <ContextMeter
                used={parent.context_tokens}
                limit={parent.context_limit}
                items={parent.items}
                hasOlder={history?.hasOlder ?? false}
                claude={info?.harness === "claude"}
                report={contextReport}
                compact={compact}
                compactReason={`${agentName} doesn't offer compaction.`}
                onCompactDraft={() => {
                  setDraft("/compact ")
                  inputRef.current?.focus()
                }}
                disabled={needsUpdate}
              />
            )}
          </div>
        </div>
        </div>
      </div>
    </div>
  )
}

export function chatTiming(name: "chat-first-frame" | "prompt-confirmed", start: number, report: boolean) {
  const key = `agentpack:${name}`
  performance.clearMeasures(key)
  const { duration } = performance.measure(key, { start })
  if (report) {
    void api("/api/debug/timings", { method: "POST", body: { name, duration_ms: duration } }).catch(() => undefined)
  }
}

function confirmedPrompts(entries: LogEntry[]): Set<string> {
  const received = new Set<string>()
  for (const { kind, payload } of entries) {
    if (kind !== "prompt" && kind !== "queued_prompt" && kind !== "dequeued_prompt") continue
    const id = (payload as { queueId?: string }).queueId
    if (id) received.add(id)
  }
  return received
}

// A starting chat's queued messages, shown in the thread as on their way.
// Their payload is the message itself, so text and images both show.
export function startingQueue(queue: ThreadState["queue"], pending: boolean): ThreadItem[] {
  return (queue ?? []).filter((item) => !item.delivered).map((item): ThreadItem => ({ kind: "user_message_chunk", data: item, pending }))
}

// Messages on their way show at the end of the thread until the log records them.
export function withSending(items: ThreadItem[], sending: SendingIntent[], start?: SessionInfo): ThreadItem[] {
  if (!sending.length) return items
  const pending = sending.filter(({ text, files, uploads, attachments, resourceLink }) =>
    text || files?.length || uploads?.length || attachments.length || resourceLink,
  ).map(({ id, text, files, uploads, attachments, resourceLink }): ThreadItem => {
    const first = start?.id === "session-" + id ? start : undefined
    const images: NonNullable<UserMessagePayload["images"]> = files?.map((name, index) => ({ name, pendingFile: first?.startFiles?.[index] })) ?? []
    for (const { name } of uploads ?? []) images.push({ name, kind: "file" })
    for (const { sha, mime, ...file } of attachments) {
      images.push({ ...file, blob: sha, mime, kind: isPreviewImage(mime) ? "image" : "file" })
    }
    if (resourceLink) images.push({ name: resourceLink.name, blob: resourceLink.sha, kind: "file" })
    return { kind: "user_message_chunk", data: { text: { text }, images }, pending: !first?.startFailure, sendId: id }
  })
  return [...items, ...pending]
}
