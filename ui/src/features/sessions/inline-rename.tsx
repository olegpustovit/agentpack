import { useEffect, useRef, useState, type KeyboardEvent, type MouseEvent } from "react"
import { useMutation, useQueryClient } from "@tanstack/react-query"
import { Input } from "@/components/ui/input"
import { api, LOCAL } from "@/lib/api"
import type { SessionInfo } from "@/lib/api-types"
import { hud } from "@/lib/hud"
import { cn } from "@/lib/utils"
import { sessionLabel, type ListedSession } from "./group"
import { projectHistoryKey, sessionHistoryKey, sessionsQuery } from "./queries"

// Optimistic rename shared by the sidebar row, toolbar title, and history lists.
export function useRenameSession(row: Pick<ListedSession, "id" | "machine">) {
  const queryClient = useQueryClient()
  const listKey = sessionsQuery(false).queryKey
  const withName = (items: SessionInfo[] | undefined, name: string | undefined) =>
    items?.map((item) => item.id === row.id ? { ...item, name } : item)
  const setListedName = (name: string | undefined) =>
    queryClient.setQueryData<SessionInfo[]>(listKey, (items) => withName(items, name))

  return useMutation({
    mutationFn: (next: string) =>
      api<SessionInfo>(`/api/sessions/${encodeURIComponent(row.id)}`, { machine: row.machine, method: "PATCH", body: { name: next } }),
    onMutate: async (next) => {
      await queryClient.cancelQueries({ queryKey: listKey, exact: true })
      const previous = queryClient.getQueryData<SessionInfo[]>(listKey)?.find((item) => item.id === row.id)?.name
      setListedName(next)
      return { previous }
    },
    onError: (error, _, context) => {
      setListedName(context?.previous)
      hud.error(error instanceof Error ? error.message : "Couldn't rename the session")
    },
    onSuccess: (updated) => {
      setListedName(updated.name)
      queryClient.setQueriesData<SessionInfo[]>({ queryKey: projectHistoryKey }, (items) => withName(items, updated.name))
      void queryClient.invalidateQueries({ queryKey: projectHistoryKey })
      void queryClient.invalidateQueries({ queryKey: sessionHistoryKey })
      void queryClient.invalidateQueries({ queryKey: ["m", LOCAL, "session-row", row.machine, row.id] })
      hud.success("Session renamed")
    },
  })
}

// In-place name field: Enter/blur save, Esc cancels. Keeps the draft open when the save fails.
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
    rename.mutate(next, {
      onSuccess: () => onDone(),
      onError: () => { finished.current = false },
    })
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
      disabled={rename.isPending}
      onChange={(event) => setValue(event.target.value)}
      onKeyDown={onKeyDown}
      onBlur={() => finish(true)}
      onClick={onClick}
      onDoubleClick={onClick}
      className={cn("h-(--ctl-h-sm) min-w-0 flex-1 px-(--s2)", className)}
    />
  )
}
