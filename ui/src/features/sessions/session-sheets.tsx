import { useState, type ComponentProps, type FormEvent } from "react"
import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query"
import { GitBranch } from "lucide-react"
import { useNavigate, useRouter } from "@tanstack/react-router"
import { conversationEventsQuery } from "@/features/conversation/queries"
import { Sheet, SheetActions, SheetContent, SheetDescription, SheetTitle } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { ApiError, errorText, LOCAL, request, routeMissing } from "@/lib/api"
import { basename, plural } from "@/lib/format"
import { identityQuery, useMachines } from "@/features/machines/queries"
import { sessionLabel, type ListedSession } from "./group"
import { projectDirectory, sessionGitQuery } from "./git"
import { projectsQuery, sessionsQuery } from "./queries"
import { sessionRules } from "./rules"
import { hud } from "@/lib/hud"
import { useIntent } from "@/lib/intent"
import { pendingMovesKey, trackSessionMove, type PendingMove } from "./actions"

export type SheetState = { kind: "move"; row: ListedSession }

// Each dialog body mounts only while open, so its form starts clean.
export function RowSheet({ sheet, onClose, finalFocus }: {
  sheet: SheetState | null
  onClose: () => void
  finalFocus?: ComponentProps<typeof SheetContent>["finalFocus"]
}) {
  const client = useQueryClient()
  const router = useRouter()
  const navigate = useNavigate()
  const open = (machine: string, sessionId: string) => void navigate({ to: "/sessions/$machine/$sessionId", params: { machine, sessionId }, search: true })
  const clear = (id: string) => client.setQueryData<PendingMove[]>(pendingMovesKey, (current) => current?.filter((item) => item.id !== id))
  const move = useIntent({
    apply: (input: Omit<PendingMove, "id">, id) => {
      const { row, to } = input
      client.setQueryData<PendingMove[]>(pendingMovesKey, (current) => [...(current ?? []).filter((item) => item.row.id !== row.id), { ...input, id }])
      const source = client.getQueryData(conversationEventsQuery(row.machine, row.id).queryKey)
      if (source) client.setQueryData(conversationEventsQuery(to, row.id).queryKey, source)
      open(to, row.id)
      return () => {
        clear(id)
        if (router.matchRoute({ to: "/sessions/$machine/$sessionId", params: { machine: to, sessionId: row.id } })) {
          void navigate({ to: "/sessions/$machine/$sessionId", params: { machine: row.machine, sessionId: row.id }, search: true, replace: true })
        }
      }
    },
    request: ({ row, to }: Omit<PendingMove, "id">) => {
      const handoff = (async () => {
        const source = conversationEventsQuery(row.machine, row.id)
        const before = await client.fetchQuery({ ...source, retry: false }).catch(() => undefined)
        const after = before ? before.entries.at(-1)?.seq ?? 0 : undefined
        const node = to === LOCAL ? client.getQueryData(identityQuery.queryKey)?.node.id : to
        const { res } = await request(`/api/sessions/${encodeURIComponent(row.id)}/move`, {
          machine: row.machine, method: "POST", body: { to: node ?? to }, signal: AbortSignal.timeout(120_000),
        })
        const fail = (message: string) => new ApiError(message, 500, res.headers)
        const deadline = Date.now() + 30 * 60_000
        while (Date.now() < deadline) {
          const rows = await client.fetchQuery({ ...sessionsQuery(false), staleTime: 0, retry: false }).catch(() => undefined)
          const transferred = rows?.find((item) => item.id === row.id && (item.node_id ?? LOCAL) === (node ?? LOCAL))
          if (transferred) return transferred
          const log = await client.fetchQuery({ ...source, staleTime: 0, retry: false }).catch(() => undefined)
          const failure = moveFailure(log?.entries ?? [], after)
          if (failure) throw fail(failure)
          await new Promise<void>((resolve) => setTimeout(resolve, 3_000))
        }
        throw fail("The destination did not confirm the move")
      })()
      trackSessionMove(row.id, handoff)
      return handoff
    },
    accepted: (_, __, id) => { clear(id) },
    failed: (error, { row, machineName }, retry) => hud.error(`Couldn't move ${sessionLabel(row)} to ${machineName}: ${errorText(error)}`, retry, error),
  })
  return (
    <Sheet open={sheet !== null} onOpenChange={(open) => { if (!open) onClose() }}>
      {sheet && (
        <SheetContent className="w-90" {...(finalFocus !== undefined && { finalFocus })}>
          <MoveForm row={sheet.row} onMove={(to, machineName) => {
            move.mutate({ row: sheet.row, to, machineName })
            onClose()
          }} />
        </SheetContent>
      )}
    </Sheet>
  )
}

// Moves a chat to another machine with its work: the branch, its commits and the uncommitted files.
// The other machine uses its own copy of the project, or clones it into its agentpack folder.
function MoveForm({ row, onMove }: { row: ListedSession; onMove: (to: string, machineName: string) => void }) {
  const machines = useMachines().filter((machine) => machine.id !== row.machine)
  const project = basename(projectDirectory(row))
  const sourceOrigin = useQuery(projectsQuery(row.machine)).data?.find((item) => basename(item.directory) === project)?.git?.origin
  const projects = useQueries({ queries: machines.map((machine) => ({ ...projectsQuery(machine.id), enabled: machine.online })) })
  const git = useQuery(sessionGitQuery(row.machine, row.id)).data
  const [to, setTo] = useState<string>()
  const changed = git ? git.dirty + git.untracked : 0
  const carried = git?.available || git?.parked
    ? [git.worktree ? git.branch : undefined, git.worktree && git.ahead > 0 ? plural(git.ahead, "commit") : undefined, changed > 0 ? plural(changed, "changed file") : undefined].filter(Boolean).join(" · ")
    : ""
  const busy = sessionRules(row).busy

  function submit(event: FormEvent) {
    event.preventDefault()
    const target = machines.find((machine) => machine.id === to)
    if (target?.online && !routeMissing(projects[machines.indexOf(target)]?.error)) onMove(target.id, target.name)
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
          const disabled = !machine.online || outdated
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
      <SheetActions>
        <Button type="submit" variant="primary" data-ui="move.submit" disabled={!to}>
          {busy ? "Stop and move" : "Move"}
        </Button>
      </SheetActions>
    </form>
  )
}

export function moveFailure(entries: { seq: number; kind: string; payload: unknown }[], after: number | undefined): string | undefined {
  const latest = entries.findLast((entry) => entry.kind === "notice" && ["moving", "moved", "move_failed"].includes(String((entry.payload as { code?: string } | null)?.code)))
  const notice = latest?.payload as { code?: string; description?: string } | undefined
  if (latest && after !== undefined && latest.seq > after && notice?.code === "move_failed") return notice.description || "The destination could not receive the session"
}
