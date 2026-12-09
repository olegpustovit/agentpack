import { useState } from "react"
import { useMutationState, useQuery, useQueryClient } from "@tanstack/react-query"
import { LoadError, Pending, RowSkeleton } from "@/components/kit/feedback"
import { ConfirmAlert, ConfirmAlertContent } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { worktreeSettingsQuery, worktreeState, worktreesQuery, type WorktreeRow, type WorktreeSettings } from "@/features/sessions/git"
import { Group, Row, Word, Words } from "@/features/system/row"
import { api, routeMissing } from "@/lib/api"
import { basename, plural, shortAge } from "@/lib/format"
import { hud } from "@/lib/hud"
import { useIntent } from "@/lib/intent"

function size(bytes: number): string {
  if (bytes === 0) return "0 MB"
  const mb = bytes / 1024 ** 2
  return mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${Math.max(1, Math.round(mb))} MB`
}

function removeDisabledReason(row: WorktreeRow, online: boolean): string | undefined {
  if (!online) return "Machine offline"
  if (row.running > 0) return `Stop ${plural(row.running, "running session")} first`
  return undefined
}

const cleanAfter: [string, string][] = [["1d", "After 1 day"], ["3d", "After 3 days"], ["7d", "After 1 week"], ["30d", "After 1 month"], ["never", "Never"]]

function used(row: WorktreeRow): string {
  if (row.running > 0) return "Running"
  return row.last_used ? shortAge(new Date(row.last_used)) : ""
}

// Where this machine keeps worktrees and the projects it clones for moved chats, and when idle ones go.
function WorktreeSettingsRows({ machine, online }: { machine: string; online: boolean }) {
  const queryClient = useQueryClient()
  const settings = useQuery({ ...worktreeSettingsQuery(machine), enabled: online })
  const [editing, setEditing] = useState<string | null>(null)
  const scope = { id: `worktree-settings:${machine}` }
  const changes = useMutationState({
    filters: { status: "pending", predicate: (mutation) => mutation.options.scope?.id === scope.id },
    select: (mutation) => (mutation.state.variables as { input: Partial<WorktreeSettings> }).input,
  })
  const pending = Object.assign({}, ...changes) as Partial<WorktreeSettings>
  const save = useIntent({
    scope,
    request: (next: Partial<WorktreeSettings>) => api<WorktreeSettings>("/api/worktrees/settings", { machine, method: "PUT", body: next }),
    apply: (next) => { if (next.folder !== undefined) setEditing(null) },
    accepted: (next) => { queryClient.setQueryData(worktreeSettingsQuery(machine).queryKey, next) },
    failed: (error, input, retry) => {
      const folder = input.folder
      if (folder !== undefined) setEditing((current) => current ?? folder)
      hud.error(`Couldn't save worktree settings: ${error.message}`, retry, error)
    },
  })
  if (routeMissing(settings.error)) {
    return <p className="mb-(--s4) text-(--fg2)">Needs update</p>
  }
  if (settings.error) return <LoadError what="worktree settings" error={settings.error} retry={() => void settings.refetch()} />
  if (!settings.data) return online ? <RowSkeleton lines={2} /> : null
  const shown = { ...settings.data, ...pending }
  return (
    <>
      <Row label="Folder" note={editing === null && <Pending pending={pending.folder !== undefined} className="min-w-0 break-all">{shown.folder}</Pending>}
        detail={editing !== null && (
          <form className="flex items-center gap-(--s2) pb-(--s3)" onSubmit={(event) => { event.preventDefault(); if (editing.trim()) save.mutate({ folder: editing.trim() }) }}>
            <Input aria-label="Folder" className="min-w-0 flex-1" value={editing} disabled={!online} autoFocus onChange={(event) => setEditing(event.target.value)} onKeyDown={(event) => { if (event.key === "Escape") setEditing(null) }} />
            <Button type="submit" size="sm" variant="primary" disabled={!online || !editing.trim()}>Save</Button>
          </form>
        )}>
        {editing === null && <Word data-ui="machine.worktrees.folder" disabled={!online} onClick={() => setEditing(shown.folder)}>Change…</Word>}
      </Row>
      <Row label="Clean up idle worktrees">
        <Pending pending={pending.clean_after !== undefined}><Words label="Clean up idle worktrees" value={shown.clean_after} items={cleanAfter} onChange={(value) => save.mutate({ clean_after: value })} /></Pending>
      </Row>
    </>
  )
}

// Worktrees agentpack made on this machine that are still there, with what is left in each.
export function WorktreesSection({ machine, online, settings }: { machine: string; online: boolean; settings: boolean }) {
  const queryClient = useQueryClient()
  const options = worktreesQuery(machine)
  const worktrees = useQuery({ ...options, enabled: online })
  const [removing, setRemoving] = useState<WorktreeRow | null>(null)
  const refresh = () => queryClient.invalidateQueries({ queryKey: options.queryKey })
  const worktreeScope = { id: `worktree-changes:${machine}` }
  const refreshList = () => Promise.all([
    queryClient.invalidateQueries({ queryKey: options.queryKey, exact: true, refetchType: "all" }),
    queryClient.invalidateQueries({ queryKey: options.queryKey, predicate: (query) => query.queryKey.length > options.queryKey.length }),
  ])
  const remove = useIntent({
    scope: worktreeScope,
    request: (input: { path: string; discard: boolean }) => api("/api/worktrees/remove", { machine, method: "POST", body: input }),
    accepted: refreshList,
    failed: (error, _input, retry) => hud.error(`Couldn't remove the worktree: ${error.message}`, retry, error),
  })
  const push = useIntent({
    request: (row: WorktreeRow) => api("/api/worktrees/push", { machine, method: "POST", body: { path: row.path } }),
    accepted: (_, row) => {
      hud.success(`Pushed ${row.branch}`)
      return refresh()
    },
    failed: (error, row, retry) => hud.error(`Couldn't push ${row.branch}: ${error.message}`, retry, error),
  })
  const clean = useIntent({
    scope: worktreeScope,
    request: (_paths: string[]) => api<{ freed: number }>("/api/worktrees/clean", { machine, method: "POST" }),
    accepted: async (result) => {
      await refreshList()
      if (result.freed > 0) hud.success(`Freed ${size(result.freed)}`)
    },
    failed: (error, _paths, retry) => hud.error(`Couldn't clean up worktrees: ${error.message}`, retry, error),
  })
  // Project pending paths over the live list so a refetch or a view switch cannot undo the gesture.
  const pending = useMutationState({
    filters: { status: "pending", predicate: (mutation) => mutation.options.scope?.id === worktreeScope.id },
    select: (mutation) => (mutation.state.variables as { input: string[] | { path: string } }).input,
  })
  const cleaning = pending.some(Array.isArray)
  const pendingPaths = new Set(pending.flatMap((input) => Array.isArray(input) ? input : input.path))
  const needsUpdate = routeMissing(worktrees.error)
  // Running first, then the most recently used; parked ones last.
  const rows = (worktrees.data?.worktrees ?? []).filter((row) => !pendingPaths.has(row.path)).toSorted((a, b) =>
    Number(a.parked) - Number(b.parked) || b.running - a.running || (b.last_used ?? "").localeCompare(a.last_used ?? ""))
  const total = rows.reduce((sum, row) => sum + row.size, 0)
  const cleanable = rows.filter((row) => !row.parked && row.running === 0)
  const changed = removing ? removing.dirty + removing.untracked : 0
  // Nothing to look after: only the settings, and only under About.
  if (rows.length === 0 && !settings && !cleaning && !worktrees.error && !(online && worktrees.isPending)) return null
  return (
    <Group title="Worktrees">
      {(rows.length > 0 || cleaning) && (
        <Row label={`${plural(rows.length, "worktree")} · ${size(total)}`}>
          {(cleanable.length > 0 || cleaning) && online && <Pending pending={cleaning}><Word data-ui="machine.worktrees.clean-now" onClick={() => { if (!cleaning) clean.mutate(cleanable.map((row) => row.path)) }}>Clean up</Word></Pending>}
        </Row>
      )}
      {needsUpdate ? <p>Needs update</p> : worktrees.error ? <LoadError what="worktrees" error={worktrees.error} retry={() => void worktrees.refetch()} /> : online && worktrees.isPending ? <RowSkeleton lines={2} /> : null}
      <ul aria-label="Worktrees">
        {rows.map((row) => {
          const disabledReason = removeDisabledReason(row, online)
          return (
            <li key={row.path}>
              <Row label={<span className="block truncate" title={row.path}>{row.branch || basename(row.path)}</span>}
                note={[row.main ? basename(row.main) : undefined, worktreeState(row), used(row), size(row.size)].filter(Boolean).join(" · ")}>
              {row.unpushed > 0 && !row.merged && !row.orphaned && !row.parked && online && <Pending pending={push.isPending && push.input?.path === row.path}><Word onClick={() => { if (!push.isPending || push.input?.path !== row.path) push.mutate(row) }}>Push</Word></Pending>}
              {!row.parked && !disabledReason && <Word onClick={() => setRemoving(row)}>Remove…</Word>}
              </Row>
            </li>
          )
        })}
      </ul>
      {settings && !needsUpdate && online && <WorktreeSettingsRows machine={machine} online={online} />}
      <ConfirmAlert open={removing !== null} onOpenChange={(open) => { if (!open) setRemoving(null) }}>
        {removing && (
          <ConfirmAlertContent
            title={changed > 0 ? `Discard ${plural(changed, "uncommitted file")}?` : `Remove ${removing.branch || basename(removing.path)}?`}
            description={
              removing.orphaned
                ? "Its main folder is gone. Deletes the leftover folder."
                : changed > 0
                  ? `Removes the worktree for ${removing.branch || basename(removing.path)} and loses ${plural(changed, "file")} that were never committed${removing.unpushed > 0 ? ` (${plural(removing.unpushed, "unpushed commit")} remain on the branch)` : ""}. The branch stays.`
                  : `Removes the worktree folder for ${removing.branch || basename(removing.path)}. The branch and its commits stay.`
            }
            destructiveLabel={changed > 0 ? "Discard and remove" : "Remove"}
            onConfirm={() => {
              const row = removing
              setRemoving(null)
              remove.mutate({ path: row.path, discard: changed > 0 })
            }}
          />
        )}
      </ConfirmAlert>
    </Group>
  )
}
