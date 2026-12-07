import { useRef, useState, type KeyboardEvent, type ReactNode, type RefObject } from "react"
import { useQueryClient, type QueryClient } from "@tanstack/react-query"
import { CornerDownRight } from "lucide-react"
import { SourceList, SourceRow } from "@/components/kit/list"
import { ConfirmAlert, ConfirmAlertContent, RowContextMenu, RowContextMenuContent, RowContextMenuItem, RowContextMenuTrigger } from "@/components/kit/overlays"
import { api, ApiError, errorText } from "@/lib/api"
import type { ProjectRow } from "@/lib/api-types"
import { basename, plural } from "@/lib/format"
import { hud, useCopied } from "@/lib/hud"
import { cn } from "@/lib/utils"
import { array, boolean, object, optional, string } from "@/lib/validate"
import { selectCheckout } from "./checkout-selection"
import { foundQuery, projectsQuery, sessionsQuery } from "./queries"
import { canStart, stubRow, type ProjectPlace } from "./rules"

type Removal = { rows: ProjectPlace[]; dirty: number; open: number }

type RemovalControls = {
  client: QueryClient
  inFlight: RefObject<boolean>
  setBusy: (busy: boolean) => void
  setHidden: (rows: ReadonlySet<string>) => void
  setOld: (update: (current: ReadonlySet<string>) => ReadonlySet<string>) => void
  setQuestion: (question: Removal) => void
}

async function deleteCheckoutBatch({ machine, rows, force }: { machine: string; rows: ProjectPlace[]; force: boolean }) {
  const body = object(await api<unknown>("/api/projects/checkouts", {
    machine, method: "DELETE", body: { directories: rows.map((row) => row.row.directory), force },
  }), "checkout removal")
  return new Map(array(body.results, "checkout removal results").map((raw) => {
    const result = object(raw, "checkout removal result")
    const directory = string(result.directory, "removed checkout directory")
    const removed = optional(result.removed, "checkout removed", boolean)
    const forgotten = optional(result.forgotten, "checkout forgotten", boolean)
    return [directory, removed || forgotten ? "" : optional(result.error, "checkout removal error", string) || "The machine did not remove this checkout."]
  }))
}

async function removeCheckouts(rows: ProjectPlace[], force: boolean, controls: RemovalControls) {
  const { client, inFlight, setBusy, setHidden, setOld, setQuestion } = controls
  if (inFlight.current) return
  inFlight.current = true
  setBusy(true)
  setHidden(new Set(rows.map((row) => row.key)))
  const batches = new Map<string, ProjectPlace[]>()
  for (const row of rows) batches.set(row.machine, [...(batches.get(row.machine) ?? []), row])
  const outcomes = await Promise.all([...batches].map(async ([machine, batch]) => {
    try {
      const byDirectory = await deleteCheckoutBatch({ machine, rows: batch, force })
      const gone = new Set([...byDirectory].filter(([, error]) => !error).map(([directory]) => directory))
      if (gone.size > 0) {
        const filter = (projects: ProjectRow[] | undefined) => projects?.flatMap((row) => {
          const checkouts = row.checkouts?.filter((item) => !gone.has(item.directory))
          if (!gone.has(row.directory)) return [{ ...row, checkouts }]
          const next = checkouts?.[0]
          return next ? [{ ...row, ...stubRow(next.directory), name: row.name, checkouts, details_deferred: true }] : []
        })
        client.setQueryData<ProjectRow[]>(projectsQuery(machine).queryKey, filter)
        client.setQueryData<ProjectRow[]>(foundQuery(machine).queryKey, filter)
        void client.invalidateQueries({ queryKey: projectsQuery(machine).queryKey })
        void client.invalidateQueries({ queryKey: sessionsQuery(false).queryKey })
      }
      return batch.map((row) => ({ row, error: byDirectory.get(row.row.directory) ?? "The machine did not report this checkout." }))
    } catch (error) {
      const missing = error instanceof ApiError && error.status === 404
      if (missing) setOld((current) => new Set([...current, machine]))
      return batch.map((row) => ({ row, error: missing ? "Needs update" : errorText(error) }))
    }
  }))
  const failures = outcomes.flat().filter(({ error }) => error)
  const blocked = failures.filter(({ error }) => !force && (error === "dirty" || error === "open_chat"))
  if (blocked.length) setQuestion({
    rows: blocked.map(({ row }) => row),
    dirty: blocked.filter(({ error }) => error === "dirty").length,
    open: blocked.filter(({ error }) => error === "open_chat").length,
  })
  const failed = failures.filter((item) => !blocked.includes(item))
  if (failed.length) {
    const retry = failed.filter(({ error }) => error !== "Needs update").map(({ row }) => row)
    hud.error(failed.map(({ row, error }) => basename(row.row.directory) + ": " + error).join(" · "),
      retry.length ? () => void removeCheckouts(retry, force, controls) : undefined)
  }
  setHidden(new Set())
  inFlight.current = false
  setBusy(false)
}

export function useCheckoutRemoval() {
  const client = useQueryClient()
  const [hidden, setHidden] = useState<ReadonlySet<string>>(new Set())
  const [old, setOld] = useState<ReadonlySet<string>>(new Set())
  const [question, setQuestion] = useState<Removal>()
  const [busy, setBusy] = useState(false)
  const inFlight = useRef(false)

  const controls = { client, inFlight, setBusy, setHidden, setOld, setQuestion }

  function request(rows: ProjectPlace[]) {
    const targets = rows.filter((row) => row.online && row.checkout && !old.has(row.machine))
    if (busy || targets.length === 0) return
    // Let the owning machine identify dirty worktrees and open chats before any forced removal.
    void removeCheckouts(targets, false, controls)
  }

  const worktrees = question?.rows.filter((row) => row.checkout?.kind === "worktree").length ?? 0
  const other = (question?.rows.length ?? 0) - worktrees
  const alert = question && (
    <ConfirmAlert open onOpenChange={(open) => { if (!open) setQuestion(undefined) }}>
      <ConfirmAlertContent
        title={[worktrees > 0 && "Remove " + plural(worktrees, "worktree"), other > 0 && (worktrees ? "forget " : "Forget ") + plural(other, "checkout")].filter(Boolean).join(" and ") + "?"}
        description={[question.dirty > 0 && plural(question.dirty, "worktree") + " with uncommitted changes will be removed.", question.open > 0 && plural(question.open, "checkout") + (question.open === 1 ? " still has an open chat." : " still have open chats.")].filter(Boolean).join(" ")}
        destructiveLabel={worktrees ? "Remove" : "Forget"}
        onConfirm={() => { setQuestion(undefined); void removeCheckouts(question.rows, true, controls) }} />
    </ConfirmAlert>
  )
  return { hidden, old, busy, request, alert }
}

type CheckoutListProps = {
  label: string
  rows: ProjectPlace[]
  active?: string
  onSelect: (row: ProjectPlace) => void
  onNewSession: (row: ProjectPlace) => void
  removal: ReturnType<typeof useCheckoutRemoval>
  showMachine?: boolean
  children?: ReactNode
}

export function CheckoutList({ label, rows, active, onSelect, onNewSession, removal, showMachine, children }: CheckoutListProps) {
  const [marked, setMarked] = useState<ReadonlySet<string>>()
  const [anchor, setAnchor] = useState<string>()
  const [copied, copy] = useCopied()
  const selected = marked ?? new Set(active ? [active] : [])
  const visible = rows.filter((row) => !removal.hidden.has(row.key))
  const removable = visible.filter((row) => row.online && row.checkout && !removal.old.has(row.machine))

  function keyDown(event: KeyboardEvent<HTMLElement>) {
    if (event.key === "Backspace" || event.key === "Delete") {
      event.preventDefault()
      const targets = removable.filter((row) => selected.has(row.key))
      if (targets.length && !removal.busy) {
        event.currentTarget.focus({ preventScroll: true })
        removal.request(targets)
      }
    } else if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "a") {
      event.preventDefault()
      setMarked(new Set(removable.filter((row) => row.checkout?.kind === "worktree").map((row) => row.key)))
    }
  }

  return <SourceList aria-label={label} tabIndex={-1} onKeyDown={keyDown}>
    {visible.map((row) => {
      const checkout = row.checkout
      const worktree = checkout?.kind === "worktree"
      const directory = row.row.directory
      const targets = selected.has(row.key) ? removable.filter((item) => selected.has(item.key)) : removable.filter((item) => item.key === row.key)
      const name = worktree ? checkout.branch || basename(directory) : directory
      return <RowContextMenu key={row.key}>
        <RowContextMenuTrigger render={<SourceRow type="button" title={[directory, checkout?.branch, showMachine && row.machineName].filter(Boolean).join(" · ")} selected={selected.has(row.key)}
          className={cn(worktree && "ps-(--s6)", !canStart(row) && "opacity-50")}
          onClick={(event) => {
            const gesture = event.shiftKey ? "range" : event.metaKey || event.ctrlKey ? "toggle" : "single"
            if (gesture === "single") {
              setMarked(undefined)
              if (canStart(row)) onSelect(row)
              else setMarked(new Set([row.key]))
            } else setMarked(selectCheckout(visible.map((item) => item.key), selected, anchor ?? active, row.key, gesture))
            if (gesture !== "range") setAnchor(row.key)
          }} />}>
          {worktree && <CornerDownRight aria-hidden className="size-3 shrink-0" />}
          <span className="min-w-0 flex-1 truncate">{name}</span>
          {!worktree && checkout?.branch && <span className="max-w-[30%] truncate text-(length:--fs-xs) opacity-75">{checkout.branch}</span>}
          {Boolean(checkout?.sessions) && <span className="shrink-0 text-(length:--fs-xs) tabular-nums" aria-label={plural(checkout?.sessions ?? 0, "session")}>● {checkout?.sessions}</span>}
          {showMachine && <span className="max-w-[34%] truncate text-(length:--fs-xs) opacity-75">{row.machineName}</span>}
        </RowContextMenuTrigger>
        <RowContextMenuContent>
          <RowContextMenuItem disabled={!canStart(row)} onClick={() => onNewSession(row)}>New session here</RowContextMenuItem>
          <RowContextMenuItem onClick={() => copy(directory)}>{copied ? "Copied" : "Reveal path (copy)"}</RowContextMenuItem>
          <RowContextMenuItem onClick={() => copy(directory)}>{copied ? "Copied" : "Copy path"}</RowContextMenuItem>
          <RowContextMenuItem disabled={!targets.length || removal.busy} onClick={() => removal.request(targets)}>
            {removal.old.has(row.machine) || !checkout ? "Needs update" : targets.some((item) => item.checkout?.kind === "worktree") ? "Remove…" : "Forget…"}
          </RowContextMenuItem>
        </RowContextMenuContent>
      </RowContextMenu>
    })}
    {children}
  </SourceList>
}
