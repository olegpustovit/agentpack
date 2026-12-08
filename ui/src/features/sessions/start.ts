import { useQueryClient } from "@tanstack/react-query"
import { useNavigate, useParams, useRouter } from "@tanstack/react-router"
import { useEffect, useRef } from "react"
import { api, ApiError, LOCAL } from "@/lib/api"
import { useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import type { SessionInfo } from "@/lib/api-types"
import { forgetStart, loadStart, saveStart } from "./start-storage"
import { saveStartChoices } from "./choices"
import { sessionRowQuery, sessionsQuery } from "./queries"
import { needsImagesUpdate, reusesOperationId, startSessionBody, type FirstImage, type SessionView } from "./rules"
import { onSignOut } from "@/lib/persist"
import type { SendInput } from "@/features/conversation/composer"
import { search } from "@/lib/search"
import { isPreviewImage } from "@/features/conversation/composer-attach"
import { loadImageSize } from "@/features/conversation/upload-blob"

// `prompt` is the new chat's first queued message.
// `worktree` is "new", an existing worktree of directory, or "" for the folder itself (remembered as the
// choice); a new worktree's branch is named from the prompt.
export type StartInput = { machine: string; directory: string; harness: string; mode: string; view: SessionView; agentSessionId?: string; prompt?: string; sendOnResume?: boolean; files?: File[]; folderReady?: () => Promise<string>; model?: string; effort?: string; worktree?: string; carry?: boolean; forkFrom?: string; switchFrom?: string; gitIdentity?: string; crew?: string; github?: { account: string; owner: string; name: string; branch: string } }

// Messages on their way, kept with the chat's draft so they survive a reload (composer.tsx re-sends them).
// `files` names a start's attachments, shown until the log has them.
export type SendingIntent = SendInput & { id: string; startedAt?: number; files?: string[] }
export const sendingKey = (machine: string, sessionId: string) => `agentpack:draft:${machine}/${sessionId}:sending`

export function loadSending(key: string): SendingIntent[] {
  try {
    const stored: unknown = JSON.parse(sessionStorage.getItem(key) ?? "[]")
    return Array.isArray(stored) ? stored.filter((item): item is SendingIntent => typeof item?.id === "string" && typeof item.text === "string" && Array.isArray(item.attachments)) : []
  } catch {
    return []
  }
}

// A chat's first message, sent with its start, shows as on its way like any other until the log has it.
// `id` is the start's queue ID, so the composer re-sending it after a reload is taken only once.
export function rememberSending(machine: string, sessionId: string, item: { id: string; text: string; files?: string[] }) {
  const key = sendingKey(machine, sessionId)
  try {
    sessionStorage.setItem(key, JSON.stringify([...loadSending(key).filter((sent) => sent.id !== item.id), { ...item, attachments: [], clearComposer: false }]))
  } catch {
    // Storage can be blocked; the message then shows once the log has it.
  }
}

const chatClaims = new Map<string, Promise<SessionInfo>>()
const sessionSearch = search({ q: "text", group: "text", tab: "text" })
const starting = new Set<string>()
onSignOut(() => { chatClaims.clear(); starting.clear() })

export function pendingChatClaim(id: string): Promise<SessionInfo> | undefined {
  return chatClaims.get(id)
}

function trackChatClaim(id: string, claim: Promise<SessionInfo>) {
  chatClaims.set(id, claim)
  const clear = () => {
    if (chatClaims.get(id) === claim) chatClaims.delete(id)
  }
  void claim.then(clear, clear)
  return claim
}

async function readFirstImage(file: File): Promise<FirstImage> {
  const preview = isPreviewImage(file.type) ? loadImageSize(file) : { width: 0, height: 0 }
  const base64 = new Promise<string>((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(String(reader.result).split(",")[1] ?? "")
    reader.onerror = () => reject(new Error("Could not read " + file.name))
    reader.readAsDataURL(file)
  })
  const [dimensions, data] = await Promise.all([preview, base64])
  return { name: file.name, ...dimensions, data }
}

export function useStartSession(review?: { onAccepted?: (input: StartInput) => void }) {
  const navigate = useNavigate()
  const { machine: routeMachine, sessionId: routeID } = useParams({ strict: false })
  const router = useRouter()
  const queryClient = useQueryClient()
  const key = sessionsQuery(false).queryKey
  const openings = useRef(new Map<string, Promise<void>>())
  const requestedSessionID = (input: StartInput, intentID: string) =>
    review || input.view === "chat" || input.switchFrom ? `session-${intentID}` : undefined
  const open = (machine: string, sessionId: string, replace = false) => navigate({
    to: "/sessions/$machine/$sessionId", params: { machine, sessionId }, replace,
    search: review ? sessionSearch : undefined,
  })
  const onRoute = (id: string) => router.state.location.pathname.endsWith(`/${id}`)
  function accepted(info: SessionInfo, input: StartInput, intentID: string) {
    const id = requestedSessionID(input, intentID)
    if (!input.forkFrom && !input.switchFrom) saveStartChoices(input.directory, {
      harness: input.harness, mode: input.mode, view: input.view,
    })
    queryClient.setQueryData<SessionInfo[]>(key, (current) => {
      const replicated = current?.find((row) => row.id === info.id && !row.provisionalStart)
      return [replicated ?? {
        ...info,
        directory: info.directory || input.directory,
        state: input.view === "terminal" ? { ...info.state, interactive: true } : info.state,
        node_id: info.node_id ?? (input.machine === LOCAL ? undefined : input.machine),
        started_at: info.started_at ?? new Date().toISOString(),
        provisionalStart: "replica",
      }, ...(current ?? []).filter((row) => row.id !== id && row.id !== info.id)]
    })
    if (id && input.view === "chat") {
      starting.delete(id)
      forgetStart(id, Boolean(input.files?.length))
    }
    review?.onAccepted?.(input)
    if (!id || (id !== info.id && onRoute(id))) void open(input.machine, info.id, Boolean(id))
    void queryClient.invalidateQueries({ queryKey: key })
  }
  const start = useIntent({
    request: (input: StartInput, intentID) => {
      const id = requestedSessionID(input, intentID)
      const path: `/api/${string}` = input.forkFrom ? `/api/sessions/${encodeURIComponent(input.forkFrom)}/fork` : "/api/sessions"
      const lookup = id && !input.switchFrom ? sessionRowQuery(input.machine, id) : undefined
      const opened = openings.current.get(intentID)
      openings.current.delete(intentID)
      const claim = (async () => {
        const stored = id && input.view === "chat" ? saveStart(id, input) : undefined
        // The gateway already claimed this terminal. Retry only the lookup until its worker attaches.
        if (input.view === "terminal" && lookup && queryClient.getQueryData(lookup.queryKey)) {
          const existing = await queryClient.fetchQuery({ ...lookup, staleTime: 0 })
          if (existing?.state.interactive) return existing
          throw new Error("This terminal has not connected yet.")
        }
        const [directory, images] = await Promise.all([
          input.folderReady?.() ?? input.directory,
          input.files?.length ? Promise.all(input.files.map(readFirstImage)) : undefined,
        ])
        await stored
        return api<SessionInfo>(path, {
          machine: input.machine,
          method: "POST",
          signal: AbortSignal.timeout(120_000),
          body: input.forkFrom ? { id } : {
            ...startSessionBody({ ...input, directory, images, worktreeName: input.view === "chat" ? input.prompt?.trim() : undefined }),
            ...(id && (review || input.view === "chat") && { id }),
          },
        }).catch(async (error: unknown) => {
          // A lost response can leave the exact claimed ID behind. Opening it needs no second start.
          if (lookup && reusesOperationId(error)) {
            const existing = await queryClient.fetchQuery({ ...lookup, staleTime: 0 }).catch(() => undefined)
            if (existing && (input.view === "chat" || existing.state.interactive)) return existing
          }
          throw error
        })
      })().finally(() => opened).then((info) => {
        if (!info?.id || !info.state) throw new Error("The gateway did not return a session.")
        return info
      })
      return id && input.view === "chat" ? trackChatClaim(id, claim) : claim
    },
    apply: (input, intentID) => {
      const id = requestedSessionID(input, intentID)
      if (!id) return
      if (input.view === "chat") starting.add(id)
      const info: SessionInfo = {
        id,
        node_id: input.machine === LOCAL ? undefined : input.machine,
        reachable: true,
        directory: input.directory,
        harness: input.harness,
        mode: input.mode,
        transport: input.view === "chat" ? "acp" : "terminal",
        conversation_state: "starting",
        started_at: new Date().toISOString(),
        last_used: new Date().toISOString(),
        state: { interactive: input.view === "terminal", running: false, restarting: false, rows: 0, columns: 0, exit_code: -1 },
        provisionalStart: "claim",
      }
      queryClient.setQueryData<SessionInfo[]>(key, (current) => {
        if (current?.some((row) => row.id === id && row.provisionalStart !== "claim")) return current
        return [info, ...(current ?? []).filter((row) => row.id !== id)]
      })
      const text = startSessionBody(input).first_message ?? ""
      const files = (!input.agentSessionId || input.sendOnResume) ? input.files?.map((file) => file.name) : undefined
      if (text || files?.length) rememberSending(input.machine, id, { id: intentID, text, files })
      if (!onRoute(id)) {
        // Close the sheet in its history entry so Back still returns to the previous view.
        const opened = review && router.state.location.search.new
          ? navigate({ to: ".", search: (previous) => ({ ...previous, new: undefined, machine: undefined, folder: undefined, with: undefined }), replace: true })
            .then(() => open(input.machine, id))
          : open(input.machine, id)
        openings.current.set(intentID, opened)
      }
      return () => {
        starting.delete(id)
        const terminal = input.view === "terminal" && queryClient.getQueryData(sessionRowQuery(input.machine, id).queryKey)
        if (terminal && !terminal.state.interactive) return
        queryClient.setQueryData<SessionInfo[]>(key, (current) => current?.filter((row) => row.id !== id || row.provisionalStart !== "claim"))
        if (onRoute(id)) {
          const source = input.forkFrom ?? input.switchFrom
          if (source) void open(input.machine, source, true)
          else void navigate({ to: "/sessions", replace: true })
        }
      }
    },
    accepted,
    failed: (error, input, retry) => {
      const action = input.forkFrom ? "fork conversation" : input.switchFrom || input.view === "terminal" ? "open terminal" : "start chat"
      const needsUpdate = needsImagesUpdate(error, Boolean(input.files?.length)) ||
        (input.view === "terminal" && error instanceof ApiError && error.status === 400 && error.message === "invalid chat ID")
      const detail = needsUpdate ? "Needs update · Install a newer Agentpack on this machine." : error.message
      hud.error("Couldn't " + action + ": " + detail, retry, error)
    },
  })
  const replay = useRef(start.mutate)
  useEffect(() => { replay.current = start.mutate }, [start.mutate])
  useEffect(() => {
    if (!routeID?.startsWith("session-") || !routeMachine || starting.has(routeID)) return
    let cancelled = false
    starting.add(routeID)
    void loadStart(routeID, routeMachine).then((input) => {
      if (input && !cancelled) replay.current(input, routeID.slice("session-".length))
      else starting.delete(routeID)
    }, (error: unknown) => {
      starting.delete(routeID)
      if (!cancelled) hud.error(error instanceof Error ? error.message : "Couldn't restore the first message.", () => location.reload(), error)
    })
    return () => { cancelled = true }
  }, [routeMachine, routeID])

  return {
    ...start,
    mutate: (input: StartInput, options?: Parameters<typeof start.mutate>[2]) => start.mutate(input, undefined, options),
  }
}

export function useRetryStartPreparation(machine: string, sessionId: string) {
  const client = useQueryClient()
  const listKey = sessionsQuery(false).queryKey
  const rowKey = sessionRowQuery(machine, sessionId).queryKey
  return useIntent({
    request: (trace: string) => trackChatClaim(sessionId, api<SessionInfo>("/api/sessions", {
      machine, query: { retry_start: trace }, body: { id: sessionId }, signal: AbortSignal.timeout(30_000),
    })),
    apply: () => {
      const starting = (row: SessionInfo): SessionInfo => ({ ...row, ended_at: undefined, conversation_state: "starting" })
      const previous = client.getQueryData<SessionInfo[]>(listKey)?.find((row) => row.id === sessionId)
      const detail = client.getQueryData<SessionInfo | null>(rowKey)
      client.setQueryData<SessionInfo[]>(listKey, (rows) => rows?.map((row) => row.id === sessionId ? starting(row) : row))
      if (detail) client.setQueryData(rowKey, starting(detail))
      return () => {
        client.setQueryData<SessionInfo[]>(listKey, (rows) => rows?.map((row) => row.id === sessionId ? previous ?? row : row))
        if (detail) client.setQueryData(rowKey, detail)
      }
    },
    accepted: () => {
      void client.invalidateQueries({ queryKey: listKey })
      void client.invalidateQueries({ queryKey: rowKey })
    },
    failed: (error, _trace, retry) => hud.error("Could not prepare this chat: " + error.message, retry, error),
  })
}
