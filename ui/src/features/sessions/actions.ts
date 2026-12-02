import { type QueryClient, useQueryClient } from "@tanstack/react-query"
import { useState } from "react"
import { ApiError, api, errorText } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { newIntentID, useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { rowKey, sessionLabel, type ListedSession } from "./group"
import { sessionsQuery } from "./queries"
import { reusesOperationId } from "./rules"

export function useSessionCommands(onClosePending?: (session: ListedSession, pending: boolean) => void) {
  const queryClient = useQueryClient()
  const operations = useState(() => new Map<string, string>())[0]
  const refresh = () => queryClient.invalidateQueries({ queryKey: sessionsQuery(false).queryKey })

  const stop = useIntent({
    request: (session: ListedSession, id) => api(`/api/sessions/${encodeURIComponent(session.id)}/stop`, { machine: session.machine, method: "POST", idempotencyKey: id }),
    accepted: refresh,
    failed: (error, session, retry) => hud.error(`Couldn't stop ${sessionLabel(session)} on ${session.machineName}: ${errorText(error)}`, retry),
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
    accepted: refresh,
    retryID: (error, id) => reusesOperationId(error) ? id : newIntentID(),
    failed: (error, session, retry) => hud.error(`Couldn't restart ${sessionLabel(session)} on ${session.machineName}: ${errorText(error)}`, retry),
  })
  const resume = useIntent({
    request: (session: ListedSession, id) => api(`/api/sessions/${encodeURIComponent(session.id)}/resume`, { machine: session.machine, method: "POST", idempotencyKey: id, body: { text: "" } }),
    accepted: refresh,
    failed: (error, session, retry) => hud.error(`Couldn't resume ${sessionLabel(session)} on ${session.machineName}: ${errorText(error)}`, retry),
  })
  const reopen = (rows: ListedSession[]) => reopenRows(rows, refresh)
  const close = (rows: ListedSession[], name?: string) => closeRows(rows, name, queryClient, onClosePending)

  const tools = useIntent({
    request: ({ session, enabled }: { session: ListedSession; enabled: boolean }) => api(`/api/sessions/${encodeURIComponent(session.id)}/tools`, { machine: session.machine, method: "POST", body: { enabled } }),
    accepted: refresh,
    failed: (error, { enabled }, retry) => hud.error(`Couldn't turn agentpack tools ${enabled ? "on" : "off"}: ${errorText(error)}`, retry),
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
    resume: resume.mutate,
    close,
    reopen,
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

async function reopenRows(rows: ListedSession[], refresh: () => Promise<unknown>) {
  const results = await Promise.allSettled(rows.map((row) => setClosed(row, false)))
  await refresh()
  const failed = rows.filter((_, index) => results[index]!.status === "rejected")
  if (failed.length) hud.error(`Couldn't reopen ${failed.length === 1 ? sessionLabel(failed[0]!) : `${failed.length} sessions`}`, () => void reopenRows(failed, refresh))
}

// Close hides the rows optimistically while the server records closed_at and stops any live agent in the background.
// One outcome per gesture, so closing a project reads as one line with one Undo.
export async function closeRows(
  rows: ListedSession[],
  name: string | undefined,
  queryClient: QueryClient,
  onPending?: (session: ListedSession, pending: boolean) => void,
  wait?: (ms: number) => Promise<void>,
) {
  const what = name ?? (rows.length === 1 ? `“${sessionLabel(rows[0]!)}”` : `${rows.length} sessions`)
  const key = sessionsQuery(false).queryKey
  const refresh = () => queryClient.invalidateQueries({ queryKey: key })
  const stamp = new Date().toISOString()
  const closingIds = new Set(rows.map((row) => row.id))
  for (const row of rows) onPending?.(row, true)
  queryClient.setQueryData<SessionInfo[]>(key, (current) =>
    current?.map((item) => closingIds.has(item.id) && !item.closed_at ? { ...item, closed_at: stamp } : item),
  )
  const results = await Promise.allSettled(rows.map((row) => closeSession(row, wait)))
  const done = rows.filter((_, index) => results[index]!.status === "fulfilled")
  const failed = rows.filter((_, index) => results[index]!.status === "rejected")
  if (failed.length) {
    const failedIds = new Set(failed.map((row) => row.id))
    queryClient.setQueryData<SessionInfo[]>(key, (current) =>
      current?.map((item) => failedIds.has(item.id) && item.closed_at === stamp ? { ...item, closed_at: undefined } : item),
    )
  }
  await refresh()
  for (const row of rows) onPending?.(row, false)
  if (done.length) hud.success(`Closed ${failed.length ? `${done.length} of ${rows.length} sessions` : what}`, () => void reopenRows(done, refresh))
  if (failed.length) {
    const reason = (results.find((result) => result.status === "rejected") as PromiseRejectedResult).reason
    hud.error(
      closeNeedsUpdate(reason, failed[0]!) ?? `Couldn't close ${failed.length === 1 ? sessionLabel(failed[0]!) : `${failed.length} sessions`}: ${errorText(reason)}`,
      () => void closeRows(failed, undefined, queryClient, onPending, wait),
    )
  }
}
