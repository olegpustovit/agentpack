import { type InfiniteData, type QueryClient, useQuery, useQueryClient } from "@tanstack/react-query"
import { useState } from "react"
import { ApiError, api, errorText } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { onSignOut } from "@/lib/persist"
import { newIntentID, useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { rowKey, sessionLabel, type ListedSession, type PendingSession } from "./group"
import { projectHistoryKey, sessionHistoryKey, sessionRowQuery, sessionsQuery } from "./queries"
import { reusesOperationId } from "./rules"

export function useSessionCommands() {
  const queryClient = useQueryClient()
  const operations = useState(() => new Map<string, string>())[0]
  const refresh = () => queryClient.invalidateQueries({ queryKey: sessionsQuery(false).queryKey })

  const stop = useIntent({
    request: (session: ListedSession, id) => api(`/api/sessions/${encodeURIComponent(session.id)}/stop`, { machine: session.machine, method: "POST", idempotencyKey: id }),
    apply: (session, id) => optimisticSessions(queryClient, [session], "ended_at", new Date().toISOString(), id),
    accepted: (_, session, id) => {
      finishSessionIntent(queryClient, [session], "ended_at", id)
      return refresh()
    },
    failed: (error, session, retry) => hud.error(`Couldn't stop ${sessionLabel(session)} on ${session.machineName}: ${errorText(error)}`, retry, error),
  })
  const restart = useIntent({
    request: async (session: ListedSession, id) => {
      const key = rowKey(session)
      if (!operations.has(key)) operations.set(key, id)
      try {
        const result = await api(`/api/sessions/${encodeURIComponent(session.id)}/restart`, {
          machine: session.machine,
          method: "POST",
          body: { operation_id: id },
        })
        if (operations.get(key) === id) operations.delete(key)
        return result
      } catch (error) {
        if (!reusesOperationId(error) && operations.get(key) === id) operations.delete(key)
        throw error
      }
    },
    apply: (session, id) => optimisticSessions(queryClient, [session], "state", { ...session.state, restarting: true }, id),
    accepted: (_, session, id) => {
      finishSessionIntent(queryClient, [session], "state", id)
      return refresh()
    },
    retryID: (error, id) => reusesOperationId(error) ? id : newIntentID(),
    failed: (error, session, retry) => hud.error(`Couldn't restart ${sessionLabel(session)} on ${session.machineName}: ${errorText(error)}`, retry, error),
  })
  const visibility = useIntent({
    scope: { id: "session-visibility" },
    apply: ({ rows, closed }: Visibility, id) => optimisticSessions(queryClient, rows, "closed_at", closed ? new Date().toISOString() : undefined, id),
    request: ({ rows, closed }: Visibility) => Promise.allSettled(rows.map((row) => closed ? closeSession(row) : setClosed(row, false))),
    accepted: (results, { rows, closed, name }, id) => {
      const completed = rows.filter((_, index) => results[index]?.status === "fulfilled")
      const failed = rows.filter((_, index) => results[index]?.status === "rejected")
      finishSessionIntent(queryClient, completed, "closed_at", id)
      finishSessionIntent(queryClient, failed, "closed_at", id, (item, row) => ({ ...item, closed_at: row.closed_at }))
      const reason = results.find((result) => result.status === "rejected")?.reason
      if (completed.length && closed) {
        const what = name ?? (rows.length === 1 ? `“${sessionLabel(rows[0]!)}”` : `${rows.length} sessions`)
        hud.success(`Closed ${failed.length ? `${completed.length} of ${rows.length} sessions` : what}`, () => visibility.mutate({ rows: completed, closed: false }))
      }
      if (failed.length) reportVisibilityFailure(reason, failed, closed, () => visibility.mutate({ rows: failed, closed }))
      return refresh()
    },
    failed: (error, { rows, closed }, retry) => reportVisibilityFailure(error, rows, closed, retry),
  })

  const tools = useIntent({
    request: ({ session, enabled }: { session: ListedSession; enabled: boolean }) => api(`/api/sessions/${encodeURIComponent(session.id)}/tools`, { machine: session.machine, method: "POST", body: { enabled } }),
    apply: ({ session, enabled }, id) => optimisticSessions(queryClient, [session], "tools", enabled, id),
    accepted: (_, { session }, id) => {
      finishSessionIntent(queryClient, [session], "tools", id)
      return refresh()
    },
    failed: (error, { enabled }, retry) => hud.error(`Couldn't turn agentpack tools ${enabled ? "on" : "off"}: ${errorText(error)}`, retry, error),
  })

  return {
    stop: (session: ListedSession) => stop.mutateAsync(session).then(() => true, () => false),
    restart: (session: ListedSession) => {
      // A second click after an ambiguous response must keep the pending operation ID.
      const key = rowKey(session)
      const id = operations.get(key) ?? newIntentID()
      operations.set(key, id)
      restart.mutate(session, id)
    },
    close: (rows: ListedSession[], name?: string) => visibility.mutate({ rows, name, closed: true }),
    reopen: (rows: ListedSession[]) => visibility.mutate({ rows, closed: false }),
    setTools: async (session: ListedSession, enabled: boolean) => {
      await tools.mutateAsync({ session, enabled }).catch(() => undefined)
    },
  }
}

// Project settings and Install package open the project's page in the main pane; Install focuses its search.
export function projectPage(machine: string, directory: string, install = false) {
  return { to: "/sessions/project/$machine/$folder", params: { machine, folder: directory }, search: install ? { install: 1 } : {} } as const
}

const setClosed = (session: ListedSession, closed: boolean) =>
  api(`/api/sessions/${encodeURIComponent(session.id)}`, { machine: session.machine, method: "PATCH", body: { closed } })

// Older peers reject close while a worker is still live; stop first and retry while it exits.
const LEGACY_CLOSE_DELAYS = [150, 300, 600, 1200]

function needsStopBeforeClose(error: unknown): boolean {
  return error instanceof ApiError && error.status === 409 && error.message === "Stop the session before closing it."
}

export async function closeSession(
  session: ListedSession,
  wait: (ms: number) => Promise<void> = (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
): Promise<void> {
  try {
    await setClosed(session, true)
  } catch (error) {
    if (!needsStopBeforeClose(error)) throw error
    await api(`/api/sessions/${encodeURIComponent(session.id)}/stop`, { machine: session.machine, method: "POST" }).catch(() => undefined)
    for (const delay of LEGACY_CLOSE_DELAYS) {
      try {
        await setClosed(session, true)
        return
      } catch (retryError) {
        if (!needsStopBeforeClose(retryError)) throw retryError
        await wait(delay)
      }
    }
    await setClosed(session, true)
  }
}

function closeNeedsUpdate(error: unknown, session: ListedSession) {
  if (error instanceof ApiError && error.status === 400 && error.message === "name is required") {
    return `Update agentpack on ${session.machineName} to close sessions`
  }
}

type Visibility = { rows: ListedSession[]; closed: boolean; name?: string }

function reportVisibilityFailure(error: unknown, rows: ListedSession[], closed: boolean, retry: () => void) {
  const what = rows.length === 1 ? sessionLabel(rows[0]!) : `${rows.length} sessions`
  hud.error((closed && closeNeedsUpdate(error, rows[0]!)) || `Couldn't ${closed ? "close" : "reopen"} ${what}: ${errorText(error)}`, retry, error)
}

// The sidebar, toolbar, and both histories can hold the same row.
function updateSessionRows(
  client: QueryClient,
  rows: Pick<ListedSession, "id" | "machine">[],
  update: (item: PendingSession) => PendingSession,
  cancel = false,
) {
  if (!rows.length) return
  const ids = new Set(rows.map((row) => row.id))
  const patch = (item: PendingSession) => ids.has(item.id) ? update(item) : item
  const list = (items: PendingSession[] | undefined) => items?.map(patch)
  const key = sessionsQuery(false).queryKey
  const details = rows.map((row) => sessionRowQuery(row.machine, row.id).queryKey)
  if (cancel) {
    void client.cancelQueries({ queryKey: key })
    for (const queryKey of details) void client.cancelQueries({ queryKey, exact: true })
  }
  client.setQueryData<PendingSession[]>(key, list)
  client.setQueriesData<PendingSession[]>({ queryKey: projectHistoryKey }, list)
  client.setQueryData<InfiniteData<{ sessions: PendingSession[]; next: string }>>(sessionHistoryKey, (history) => history && ({
    ...history, pages: history.pages.map((page) => ({ ...page, sessions: page.sessions.map(patch) })),
  }))
  for (const queryKey of details) client.setQueryData<PendingSession | null>(queryKey, (item) => item && patch(item))
}

export function optimisticSessions<Field extends keyof SessionInfo>(
  client: QueryClient, rows: Pick<ListedSession, "id" | "machine">[], field: Field, value: SessionInfo[Field], id: string,
) {
  const previous = new Map<string, SessionInfo[Field]>()
  updateSessionRows(client, rows, (item) => {
    if (!previous.has(item.id)) previous.set(item.id, item[field])
    return { ...item, [field]: value, pendingIntents: { ...item.pendingIntents, [field]: id } }
  }, true)
  return () => finishSessionIntent(client, rows, field, id, (item) => ({ ...item, [field]: previous.get(item.id) }))
}

export function finishSessionIntent<Row extends Pick<ListedSession, "id" | "machine">>(
  client: QueryClient, rows: Row[], field: keyof SessionInfo, id: string, resolve?: (item: PendingSession, row: Row) => PendingSession,
) {
  const byID = new Map(rows.map((row) => [row.id, row]))
  updateSessionRows(client, rows, (item) => {
    if (item.pendingIntents?.[field] !== id) return item
    const result = resolve ? resolve(item, byID.get(item.id)!) : item
    const { [field]: _, ...pendingIntents } = item.pendingIntents
    return { ...result, pendingIntents: Object.keys(pendingIntents).length ? pendingIntents : undefined }
  })
}

export type PendingMove = { row: ListedSession; to: string; machineName: string; id: string }
export const pendingMovesKey = ["session-moves"] as const
const pendingHandoffs = new Map<string, Promise<SessionInfo>>()
onSignOut(() => pendingHandoffs.clear())

export function pendingSessionMove(sessionId: string): Promise<SessionInfo> | undefined {
  return pendingHandoffs.get(sessionId)
}

export function trackSessionMove(sessionId: string, handoff: Promise<SessionInfo>) {
  pendingHandoffs.set(sessionId, handoff)
  const clear = () => { if (pendingHandoffs.get(sessionId) === handoff) pendingHandoffs.delete(sessionId) }
  void handoff.then(clear, clear)
}

export function usePendingSessionMoves() {
  return useQuery({ queryKey: pendingMovesKey, queryFn: (): PendingMove[] => [], enabled: false }).data ?? []
}
