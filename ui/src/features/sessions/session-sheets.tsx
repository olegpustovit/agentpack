import { useState, type ComponentProps, type FormEvent } from "react"
import { useMutation, useQueries, useQuery } from "@tanstack/react-query"
import { GitBranch } from "lucide-react"
import { FieldError } from "@/components/kit/forms"
import { Sheet, SheetActions, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { api, errorText, routeMissing } from "@/lib/api"
import { basename, plural } from "@/lib/format"
import { useMachines } from "@/features/machines/queries"
import { sessionLabel, type ListedSession } from "./group"
import { projectDirectory, sessionGitQuery } from "./git"
import { projectsQuery } from "./queries"
import { sessionRules } from "./rules"

export type SheetState = { kind: "move"; row: ListedSession }

// Each dialog body mounts only while open, so its form starts clean.
export function RowSheet({ sheet, onClose, finalFocus }: {
  sheet: SheetState | null
  onClose: () => void
  finalFocus?: ComponentProps<typeof SheetContent>["finalFocus"]
}) {
  return (
    <Sheet open={sheet !== null} onOpenChange={(open) => { if (!open) onClose() }}>
      {sheet && (
        <SheetContent className="w-90" {...(finalFocus !== undefined && { finalFocus })}>
          <MoveForm row={sheet.row} onDone={onClose} />
        </SheetContent>
      )}
    </Sheet>
  )
}

// Moves a chat to another machine with its work: the branch, its commits and the uncommitted files.
// The other machine uses its own copy of the project, or clones it into its agentpack folder.
function MoveForm({ row, onDone }: { row: ListedSession; onDone: () => void }) {
  const machines = useMachines().filter((machine) => machine.id !== row.machine)
  const project = basename(projectDirectory(row))
  const sourceOrigin = useQuery(projectsQuery(row.machine)).data?.find((item) => basename(item.directory) === project)?.git?.origin
  const projects = useQueries({ queries: machines.map((machine) => ({ ...projectsQuery(machine.id), enabled: machine.online })) })
  const git = useQuery(sessionGitQuery(row.machine, row.id)).data
  const [to, setTo] = useState<string>()
  const move = useMutation({
    mutationFn: (target: string) => api(`/api/sessions/${encodeURIComponent(row.id)}/move`, { machine: row.machine, method: "POST", body: { to: target } }),
    onSuccess: onDone,
  })
  const changed = git ? git.dirty + git.untracked : 0
  const carried = git?.available || git?.parked
    ? [git.worktree ? git.branch : undefined, git.worktree && git.ahead > 0 ? plural(git.ahead, "commit") : undefined, changed > 0 ? plural(changed, "changed file") : undefined].filter(Boolean).join(" · ")
    : ""
  const busy = sessionRules(row).busy

  function submit(event: FormEvent) {
    event.preventDefault()
    if (to) move.mutate(to)
  }

  return (
    <form onSubmit={submit} className="contents">
      <SheetTitle>Move to another machine</SheetTitle>
      <SheetDescription className="truncate">{sessionLabel(row)}</SheetDescription>
      <div role="radiogroup" aria-label="Machine" className="flex flex-col gap-(--s2)">
        {machines.map((machine, index) => {
          const query = projects[index]
          const outdated = query?.isError && routeMissing(query.error)
          const has = query?.data?.some((item) => (sourceOrigin && item.git?.origin ? item.git.origin === sourceOrigin : basename(item.directory) === project))
          const disabled = !machine.online || outdated || move.isPending
          return (
            <label key={machine.id} className="flex min-h-6 min-w-0 items-center gap-(--s3) text-(length:--fs) max-[760px]:min-h-(--ctl)">
              <input type="radio" name="move-to" data-ui="move.to" className="size-4 shrink-0 accent-(--accent)" checked={to === machine.id} disabled={disabled} onChange={() => setTo(machine.id)} />
              <span className={machine.online ? "min-w-0 flex-1 truncate" : "min-w-0 flex-1 truncate text-(--fg3)"}>{machine.name}</span>
              <span className="shrink-0 text-(length:--fs-sm) text-(--fg2)">{!machine.online ? "Offline" : outdated ? "Needs update" : has === undefined ? "" : has ? `Has ${project}` : `Clones ${project}`}</span>
            </label>
          )
        })}
      </div>
      {carried && (
        <p className="flex min-w-0 items-center gap-(--s2) text-(length:--fs-sm) text-(--fg2)">
          <GitBranch aria-hidden className="size-(--fs-sm) shrink-0" />
          <span className="truncate">{carried}</span>
        </p>
      )}
      {move.error && <FieldError>{errorText(move.error)}</FieldError>}
      <SheetActions>
        <Button type="submit" variant="primary" data-ui="move.submit" disabled={!to || move.isPending}>
          {move.isPending ? "Moving…" : busy ? "Stop and move" : "Move"}
        </Button>
      </SheetActions>
    </form>
  )
}
