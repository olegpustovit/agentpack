import { useState } from "react"
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query"
import { DataGrid, DataGridCell, DataGridHead, DataGridHeaderCell, DataGridRow, Section } from "@/components/kit/data"
import { PopupSelect } from "@/components/kit/forms"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, RowMoreButton } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { Input } from "@/components/ui/input"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { worktreeSettingsQuery, worktreeState, worktreesQuery, type WorktreeRow, type WorktreeSettings } from "@/features/sessions/git"
import { api, routeMissing } from "@/lib/api"
import { basename, plural, shortAge } from "@/lib/format"
import { hud } from "@/lib/hud"

function size(bytes: number): string {
  if (bytes === 0) return "—"
  const mb = bytes / 1024 ** 2
  return mb >= 1024 ? `${(mb / 1024).toFixed(1)} GB` : `${Math.max(1, Math.round(mb))} MB`
}

function removeDisabledReason(row: WorktreeRow, online: boolean): string | undefined {
  if (!online) return "Machine offline"
  if (row.running > 0) return `Stop ${plural(row.running, "running session")} first`
  return undefined
}

const cleanAfter = [
  { value: "1d", label: "After 1 day" },
  { value: "3d", label: "After 3 days" },
  { value: "7d", label: "After 1 week" },
  { value: "30d", label: "After 1 month" },
  { value: "never", label: "Never" },
]

function used(row: WorktreeRow): string {
  if (row.running > 0) return "Running"
  return row.last_used ? shortAge(new Date(row.last_used)) : "—"
}

// Where this machine keeps worktrees and the projects it clones for moved chats, and when idle ones go.
function WorktreeSettingsRows({ machine, online }: { machine: string; online: boolean }) {
  const queryClient = useQueryClient()
  const settings = useQuery({ ...worktreeSettingsQuery(machine), enabled: online })
  const [editing, setEditing] = useState<string | null>(null)
  const save = useMutation({
    mutationFn: (next: Partial<WorktreeSettings>) => api<WorktreeSettings>("/api/worktrees/settings", { machine, method: "PUT", body: next }),
    onSuccess: (next) => {
      queryClient.setQueryData(worktreeSettingsQuery(machine).queryKey, next)
      setEditing(null)
    },
    onError: (error) => hud.error(`Couldn't save: ${error.message}`),
  })
  if (routeMissing(settings.error)) {
    return <p className="mb-(--s4) text-(--fg2)">Needs update</p>
  }
  if (!settings.data) return null
  return (
    <dl className="mb-(--s4) flex flex-col gap-(--s2)">
      <div className="flex min-h-(--ctl-h) items-center gap-(--s3)">
        <dt className="w-20 shrink-0 text-(--fg2)">Folder</dt>
        {editing === null ? (
          <dd className="flex min-w-0 flex-1 items-center gap-(--s3)">
            <span className="min-w-0 truncate" title={settings.data.folder}>{settings.data.folder}</span>
            <Button type="button" size="sm" variant="ghost" data-ui="machine.worktrees.folder" disabled={!online} onClick={() => setEditing(settings.data.folder)}>Change…</Button>
          </dd>
        ) : (
          <dd className="min-w-0 flex-1">
            <form className="flex items-center gap-(--s2)" onSubmit={(event) => { event.preventDefault(); save.mutate({ folder: editing.trim() }) }}>
              <Input aria-label="Folder" className="min-w-0 flex-1" value={editing} disabled={!online} autoFocus onChange={(event) => setEditing(event.target.value)} onKeyDown={(event) => { if (event.key === "Escape") setEditing(null) }} />
              <Button type="submit" size="sm" variant="primary" disabled={!online || !editing.trim() || save.isPending}>Save</Button>
            </form>
          </dd>
        )}
      </div>
      <div className="flex min-h-(--ctl-h) items-center gap-(--s3)">
        <dt className="w-20 shrink-0 text-(--fg2)">Clean up</dt>
        <dd><PopupSelect label="Clean up idle worktrees" value={settings.data.clean_after} items={cleanAfter} disabled={!online} onValueChange={(value) => save.mutate({ clean_after: value })} /></dd>
      </div>
    </dl>
  )
}

// Worktrees agentpack made on this machine that are still there, with what is left in each.
export function WorktreesSection({ machine, online }: { machine: string; online: boolean }) {
  const isPhone = useIsPhone()
  const queryClient = useQueryClient()
  const worktrees = useQuery({ ...worktreesQuery(machine), enabled: online })
  const [showSettings, setShowSettings] = useState(false)
  const [removing, setRemoving] = useState<WorktreeRow | null>(null)
  const refresh = () => void queryClient.invalidateQueries({ queryKey: worktreesQuery(machine).queryKey })
  const remove = useMutation({
    mutationFn: ({ row, discard }: { row: WorktreeRow; discard: boolean }) => api("/api/worktrees/remove", { machine, method: "POST", body: { path: row.path, discard } }),
    onSuccess: refresh,
    onError: (error) => hud.error(`Couldn't remove the worktree: ${error.message}`),
  })
  const push = useMutation({
    mutationFn: (row: WorktreeRow) => api("/api/worktrees/push", { machine, method: "POST", body: { path: row.path } }),
    onSuccess: (_, row) => {
      hud.success(`Pushed ${row.branch}`)
      refresh()
    },
    onError: (error, row) => hud.error(`Couldn't push ${row.branch}: ${error.message}`, () => push.mutate(row)),
  })
  const clean = useMutation({
    mutationFn: () => api<{ parked: number; removed: number; freed: number }>("/api/worktrees/clean", { machine, method: "POST" }),
    onSuccess: (result) => {
      hud.success(result.freed > 0 ? `Freed ${size(result.freed)}` : "Nothing to clean up")
      refresh()
    },
    onError: (error) => hud.error(`Couldn't clean up: ${error.message}`, () => clean.mutate()),
  })
  const needsUpdate = routeMissing(worktrees.error)
  // Running first, then the most recently used; parked ones last.
  const rows = (worktrees.data?.worktrees ?? []).toSorted((a, b) =>
    Number(a.parked) - Number(b.parked) || b.running - a.running || (b.last_used ?? "").localeCompare(a.last_used ?? ""))
  const total = rows.reduce((sum, row) => sum + row.size, 0)
  const cleanable = rows.filter((row) => !row.parked && row.running === 0)
  const changed = removing ? removing.dirty + removing.untracked : 0
  return (
    <Section
      title={rows.length ? `Worktrees · ${size(total)}` : "Worktrees"}
      className="col-span-full"
      action={!needsUpdate && (online || rows.length > 0) && (
        <Menu>
          <MenuTrigger render={<RowMoreButton aria-label="Worktree actions" className="opacity-100" />} />
          <MenuContent align="end">
            <MenuItem disabled={!online} onClick={() => setShowSettings(!showSettings)}>
              {showSettings ? "Hide settings" : "Worktree settings"}
            </MenuItem>
            {rows.length > 0 && <MenuItem data-ui="machine.worktrees.clean-now" disabled={!online || cleanable.length === 0 || clean.isPending} onClick={() => clean.mutate()}>Clean up now</MenuItem>}
          </MenuContent>
        </Menu>
      )}
    >
      {!needsUpdate && showSettings && <WorktreeSettingsRows machine={machine} online={online} />}
      {needsUpdate ? (
        <p className="text-(--fg2)">Needs update</p>
      ) : rows.length === 0 ? (
        <p className="text-(--fg2)">{worktrees.isPending && online ? "Loading…" : "None"}</p>
      ) : isPhone ? (
        <ul aria-label="Worktrees" className="flex flex-col divide-y-[0.5px] divide-(--sep)">
          {rows.map((row) => {
            const disabledReason = removeDisabledReason(row, online)
            return (
              <li key={row.path} className="flex min-w-0 flex-col gap-(--s2) py-(--s3)">
                <div className="flex min-w-0 items-baseline justify-between gap-(--s2)">
                  <span className="min-w-0 truncate font-medium" title={row.path}>{row.branch || basename(row.path)}</span>
                  <span className="shrink-0 text-(length:--fs-xs) text-(--fg2) tabular-nums">{size(row.size)}</span>
                </div>
                <p className="text-(length:--fs-sm) text-(--fg2)">
                  {[row.main ? basename(row.main) : undefined, worktreeState(row), used(row)].filter(Boolean).join(" · ")}
                </p>
                <div className="flex flex-wrap items-center gap-(--s2)">
                  {row.unpushed > 0 && !row.merged && !row.orphaned && !row.parked && (
                    <Button type="button" size="sm" disabled={!online || push.isPending} onClick={() => push.mutate(row)}>
                      Push
                    </Button>
                  )}
                  {!row.parked && (
                    <Button type="button" size="sm" disabled={Boolean(disabledReason) || remove.isPending} onClick={() => setRemoving(row)}>Remove…</Button>
                  )}
                  {disabledReason && <span className="text-(length:--fs-xs) text-(--fg2)">{disabledReason}</span>}
                </div>
              </li>
            )
          })}
        </ul>
      ) : (
        <DataGrid aria-label="Worktrees">
          <DataGridHead>
            <DataGridRow>
              <DataGridHeaderCell className="w-56">Branch</DataGridHeaderCell>
              <DataGridHeaderCell className="w-36">Project</DataGridHeaderCell>
              <DataGridHeaderCell>State</DataGridHeaderCell>
              <DataGridHeaderCell className="w-24 text-right">Used</DataGridHeaderCell>
              <DataGridHeaderCell className="w-20 text-right">Size</DataGridHeaderCell>
              <th className="w-52 border-b-[0.5px] border-(--sep)"><span className="sr-only">Actions</span></th>
            </DataGridRow>
          </DataGridHead>
          <tbody>
            {rows.map((row) => {
              const disabledReason = removeDisabledReason(row, online)
              return (
                <DataGridRow key={row.path}>
                  <DataGridCell title={row.path}>{row.branch || basename(row.path)}</DataGridCell>
                  <DataGridCell className="text-(--fg2)" title={row.main}>{row.main ? basename(row.main) : "—"}</DataGridCell>
                  <DataGridCell>{worktreeState(row)}</DataGridCell>
                  <DataGridCell className="text-right tabular-nums text-(--fg2)">{used(row)}</DataGridCell>
                  <DataGridCell className="text-right tabular-nums text-(--fg2)">{size(row.size)}</DataGridCell>
                  <DataGridCell>
                    <div className="flex flex-wrap items-center justify-end gap-(--s2)">
                      {row.unpushed > 0 && !row.merged && !row.orphaned && !row.parked && (
                        <Button type="button" size="sm" disabled={!online || push.isPending} onClick={() => push.mutate(row)}>
                          Push
                        </Button>
                      )}
                      {!row.parked && (
                        <Button type="button" size="sm" disabled={Boolean(disabledReason) || remove.isPending} onClick={() => setRemoving(row)}>Remove…</Button>
                      )}
                      {disabledReason && <span className="text-(length:--fs-xs) text-(--fg2)">{disabledReason}</span>}
                    </div>
                  </DataGridCell>
                </DataGridRow>
              )
            })}
          </tbody>
        </DataGrid>
      )}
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
              remove.mutate({ row, discard: changed > 0 })
            }}
          />
        )}
      </ConfirmAlert>
    </Section>
  )
}
