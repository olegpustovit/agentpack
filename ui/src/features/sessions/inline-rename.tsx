import { useEffect, useRef, useState, type KeyboardEvent, type MouseEvent } from "react"
import { useQueryClient } from "@tanstack/react-query"
import { Input } from "@/components/ui/input"
import { api, errorText } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { useIntent } from "@/lib/intent"
import { hud } from "@/lib/hud"
import { cn } from "@/lib/utils"
import { sessionLabel, type ListedSession } from "./group"
import { finishSessionIntent, optimisticSessions } from "./actions"
import { sessionRowQuery, sessionsQuery } from "./queries"

// Optimistic rename shared by the sidebar row, toolbar title, and history lists.
export function useRenameSession(row: Pick<ListedSession, "id" | "machine">) {
  const queryClient = useQueryClient()
  return useIntent({
    scope: { id: `rename:${row.id}` },
    request: (next: string) =>
      api<SessionInfo>(`/api/sessions/${encodeURIComponent(row.id)}`, { machine: row.machine, method: "PATCH", body: { name: next } }),
    apply: (name, id) => optimisticSessions(queryClient, [row], "name", name, id),
    accepted: (updated, _, id) => {
      finishSessionIntent(queryClient, [row], "name", id, (item) => ({ ...item, name: updated?.name ?? item.name }))
      void queryClient.invalidateQueries({ queryKey: sessionsQuery(false).queryKey })
      void queryClient.invalidateQueries({ queryKey: sessionRowQuery(row.machine, row.id).queryKey })
    },
    failed: (error, _, retry) => hud.error(`Couldn't rename the session: ${errorText(error)}`, retry, error),
  })
}

// In-place name field: Enter/blur save, Esc cancels.
export function InlineRename({
  row,
  className,
  onDone,
  onCancel,
}: {
  row: ListedSession
  className?: string
  onDone: () => void
  onCancel: () => void
}) {
  const rename = useRenameSession(row)
  const initial = sessionLabel(row)
  const [value, setValue] = useState(row.name || row.title || "")
  const ref = useRef<HTMLInputElement>(null)
  const finished = useRef(false)

  useEffect(() => {
    ref.current?.focus()
    ref.current?.select()
  }, [])

  function finish(save: boolean) {
    if (finished.current) return
    const next = value.trim()
    if (!save || !next || next === initial) {
      finished.current = true
      onCancel()
      return
    }
    // Lock before mutate so Enter+blur cannot double-submit.
    finished.current = true
    rename.mutate(next)
    onDone()
  }

  function onKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    event.stopPropagation()
    if (event.key === "Enter") {
      event.preventDefault()
      finish(true)
    } else if (event.key === "Escape") {
      event.preventDefault()
      finished.current = true
      onCancel()
    }
  }

  function onClick(event: MouseEvent<HTMLInputElement>) {
    event.preventDefault()
    event.stopPropagation()
  }

  return (
    <Input
      ref={ref}
      aria-label="Session name"
      maxLength={80}
      value={value}
      onChange={(event) => setValue(event.target.value)}
      onKeyDown={onKeyDown}
      onBlur={() => finish(true)}
      onClick={onClick}
      onDoubleClick={onClick}
      className={cn("h-(--ctl-h-sm) min-w-0 flex-1 px-(--s2)", className)}
    />
  )
}
