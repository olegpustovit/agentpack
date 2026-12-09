import { useState } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { ChevronDown } from "lucide-react"
import { Banner, Pending, RowSkeleton, Working } from "@/components/kit/feedback"
import { FieldError, PopupSelect } from "@/components/kit/forms"
import { ConfirmAlert, ConfirmAlertContent, Menu, MenuContent, MenuItem, MenuTrigger, Sheet, SheetActions, SheetContent, SheetDescription, SheetTitle, useDismiss } from "@/components/kit/overlays"
import { Button } from "@/components/ui/button"
import { api, ApiError, errorText, traceOf } from "@/lib/api"
import { hud } from "@/lib/hud"
import { useIntent } from "@/lib/intent"
import type { AgentpackConflict, AgentpackWithRevisions, ProjectPack, ProjectRow } from "@/lib/api-types"
import { plural } from "@/lib/format"
import { array, object, string } from "@/lib/validate"
import { DiffList } from "./package-diff"
import { parsePack, projectsQuery, selectedProjectQuery } from "./queries"

type PackAction = "eject" | "fold" | "use_repo" | "fold_again"
type PackMove = { action: PackAction; machine: string; directory: string; key?: string; preview_digest?: string }
type PackView = "compare" | "files" | "history" | "resolve"

export const packLabels: Record<ProjectPack["state"], string> = {
  none: "No packages",
  ejected: "In repo",
  folded: "In agentpack",
  conflict: "Conflict",
  missing_here: "In repo · not on this branch",
}

export function useProjectPack(machine: string, directory: string, project: ProjectRow | undefined, library: AgentpackWithRevisions[], refresh: () => Promise<unknown>) {
  const client = useQueryClient()
  const [confirm, setConfirm] = useState<PackMove>()
  const [view, setView] = useState<PackView>()
  const move = useIntent({
    request: async ({ machine, ...body }: PackMove) => {
      const raw = object(await api<unknown>("/api/projects/pack", { machine, body, signal: AbortSignal.timeout(30_000) }), "pack move")
      return parsePack(raw.pack)
    },
    accepted: (pack, { machine, directory }) => {
      client.setQueryData(projectsQuery(machine).queryKey, (rows: ProjectRow[] | undefined) =>
        rows?.map((row) => row.directory === directory ? { ...row, pack } : row))
      client.setQueryData(selectedProjectQuery(machine, directory).queryKey, (row: ProjectRow | null | undefined) => row && { ...row, pack })
      return refresh()
    },
    failed: (error, _, retry) => {
      if (error instanceof ApiError && error.status === 409) void refresh()
      hud.error("Couldn't change the project pack. " + errorText(error), retry, error)
    },
  })
  const pack = project?.pack
  const outdated = Boolean(project && (!project.key || !pack)) || move.error instanceof ApiError && move.error.status === 404
  const label = outdated ? "Needs update" : pack && packLabels[pack.state]
  const git = Boolean(project?.git) || Boolean(project?.key && !project.key.startsWith("dir:"))
  const entry = library.find((item) => item.agentpack.id === pack?.agentpack_id)
  const history = entry?.revisions ?? []
  const heads = pack?.heads ?? entry?.agentpack.heads ?? []
  const head = heads[0]
  const available = Boolean(project?.available && !outdated)
  const revisionConflict = heads.length > 1
  const conflict = pack?.state === "conflict" && !revisionConflict
  const intent = (action: PackAction): PackMove => ({ action, machine, directory, key: project?.key, preview_digest: pack?.preview_digest })

  const movePending = move.isPending && move.input?.directory === directory
  const mutatePack = (input: PackMove) => { if (!movePending) move.mutate(input) }
  const chip = label && (outdated || pack?.state === "none" ? (
    <Button type="button" size="sm" className="rounded-(--r-pill)" disabled>{label}</Button>
  ) : (
    <Menu>
      <MenuTrigger render={<Button type="button" size="sm" className="rounded-(--r-pill)" disabled={!available} />}>
        <Pending pending={movePending}>{label}</Pending><ChevronDown aria-hidden className="size-3" />
      </MenuTrigger>
      <MenuContent align="end">
        {pack?.state === "folded" && <MenuItem disabled={revisionConflict} onClick={() => mutatePack(intent("eject"))}>Eject to repo…</MenuItem>}
        {pack?.state === "folded" && <MenuItem disabled={!history.some((item) => item.id === head)} onClick={() => setView("files")}>Show files</MenuItem>}
        {pack?.state === "ejected" && <MenuItem disabled={!git} onClick={() => setConfirm(intent("fold"))}>
          {git ? "Fold into agentpack…" : "Fold into agentpack · Needs a Git repository"}
        </MenuItem>}
        {conflict && <MenuItem onClick={() => mutatePack(intent("use_repo"))}>Use the repo's</MenuItem>}
        {conflict && <MenuItem onClick={() => setConfirm(intent("fold_again"))}>Fold again…</MenuItem>}
        {revisionConflict && <MenuItem onClick={() => setView("resolve")}>Resolve saved revisions…</MenuItem>}
        {history.length > 0 && <MenuItem onClick={() => setView("history")}>History</MenuItem>}
        {pack?.state === "missing_here" && !history.length && <MenuItem disabled>The pack files are missing on this branch</MenuItem>}
      </MenuContent>
    </Menu>
  ))

  const counts = [pack?.added && pack.added + " added", pack?.changed && pack.changed + " changed", pack?.removed && pack.removed + " removed"].filter(Boolean).join(", ")
  const banner = <>
    {conflict && <Banner tone="warn" className="max-[760px]:flex-wrap max-[760px]:[&>span]:basis-[80%]" action={
      <div className="flex flex-wrap gap-(--s2) max-[760px]:basis-full max-[760px]:ps-(--s7)">
        <Button type="button" size="sm" disabled={!available} onClick={() => mutatePack(intent("use_repo"))}>Use the repo's</Button>
        <Button type="button" size="sm" disabled={!available} onClick={() => setConfirm(intent("fold_again"))}>Fold again</Button>
        <Button type="button" variant="ghost" size="sm" disabled={!head || outdated} onClick={() => setView("compare")}>Compare</Button>
      </div>
    }>{"This checkout's agentpack.toml differs from agentpack's pack" + (counts ? " (" + counts + ")." : ".")}</Banner>}
    {revisionConflict && <Banner tone="warn" action={<Button type="button" size="sm" disabled={!available} onClick={() => setView("resolve")}>Resolve…</Button>}>
      This pack has conflicting saved revisions.
    </Banner>}
    {movePending && <Working label={move.input?.action === "eject" ? "Ejecting project pack" : "Updating project pack"} since={move.submittedAt} />}
  </>

  const overlays = <>
    {confirm && <ConfirmAlert open onOpenChange={(open) => { if (!open) setConfirm(undefined) }}>
      <ConfirmAlertContent title="Fold the pack into agentpack?" destructiveLabel="Fold"
        description="agentpack.toml and pack.lock are removed from this checkout and the deletion is staged. Commit it yourself. Other branches that still have the files keep using them."
        onConfirm={() => { mutatePack(confirm); setConfirm(undefined) }} />
    </ConfirmAlert>}
    {view && pack?.agentpack_id && <PackDetails machine={machine} directory={directory} id={pack.agentpack_id} head={head} view={view}
      history={history} definitionRoot={pack.definition_root} close={() => setView(undefined)} refresh={refresh} />}
  </>
  return { chip, banner, overlays, reset: () => { move.reset(); setView(undefined); setConfirm(undefined) } }
}

function PackDetails({ machine, directory, id, head, view, history, definitionRoot, close, refresh }: {
  machine: string; directory: string; id: string; head?: string; view: PackView
  history: AgentpackWithRevisions["revisions"]; definitionRoot?: string; close: () => void; refresh: () => Promise<unknown>
}) {
  const [choices, setChoices] = useState<Record<string, string>>({})
  const dismiss = useDismiss(close)
  const path = ("/api/library/agentpacks/" + encodeURIComponent(id)) as `/api/${string}`
  const comparison = useQuery({
    queryKey: ["pack-comparison", machine, directory, id, head], enabled: view === "compare" && Boolean(head), retry: false,
    queryFn: async () => {
      const raw = object(await api<unknown>(`${path}/revisions/${encodeURIComponent(head!)}/restore-preview`, { machine, query: { directory } }), "pack comparison")
      const read = (key: string) => array(raw[key] ?? [], key).map((part) => string(part, key))
      return { add: read("add"), update: read("update"), remove: read("remove") }
    },
  })
  const conflict = useQuery({
    queryKey: ["pack-conflict", machine, id], enabled: view === "resolve", retry: false, staleTime: 0,
    queryFn: () => api<AgentpackConflict>(`${path}/conflict`, { machine }),
  })
  const resolve = useIntent({
    request: (selected: Record<string, string>) => api(`${path}/resolve`, { machine, body: { heads: conflict.data?.heads, choices: selected }, signal: AbortSignal.timeout(30_000) }),
    accepted: async () => { await refresh(); close() },
    failed: (error, _, retry) => {
      void conflict.refetch()
      hud.error("Couldn't resolve pack revisions. " + errorText(error), retry, error)
    },
  })
  const details = view === "compare" ? comparison : view === "resolve" ? conflict : undefined
  const fields = conflict.data?.fields ?? []
  const revision = history.find((item) => item.id === head)
  const title = { compare: "Compare pack files", files: "Pack files", history: "Pack history", resolve: "Resolve pack revisions" }[view]
  return <Sheet {...dismiss}>
    <SheetContent className="max-h-[min(42rem,calc(100dvh-var(--bar-h)-var(--s4)))] overflow-y-auto">
      <SheetTitle>{title}</SheetTitle>
      <SheetDescription>{view === "compare" ? "Package changes from this checkout to the saved pack." : view === "files" ? definitionRoot || "Files from the saved pack revision." : view === "resolve" ? "Choose a revision for each conflicting field." : plural(history.length, "saved revision")}</SheetDescription>
      {view === "compare" && (comparison.isPending ? <RowSkeleton lines={2} /> : comparison.data && <DiffList diff={comparison.data} />)}
      {view === "files" && revision && <div className="grid min-w-0 gap-(--s4)">
        {[["agentpack.toml", revision.manifest], ["pack.lock", revision.lock]].map(([name, value]) => <details key={name} open>
          <summary className="text-(length:--fs-sm) font-medium">{name}</summary>
          <pre className="max-w-full overflow-x-auto bg-(--sunken) p-(--s3) text-(length:--fs-xs)">{value}</pre>
        </details>)}
      </div>}
      {view === "history" && <ol className="grid gap-(--s2) text-(length:--fs-sm)">
        {[...history].sort((a, b) => b.created_at.localeCompare(a.created_at)).map((item) => <li key={item.id}>
          {item.label || item.id.slice(0, 7)} · <time dateTime={item.created_at}>{new Date(item.created_at).toLocaleString()}</time>
        </li>)}
      </ol>}
      {view === "resolve" && (conflict.isPending ? <RowSkeleton lines={2} /> : fields.map((field) => <div key={field.path} className="grid gap-(--s2)">
        <span className="text-(length:--fs-sm)">{field.name || field.path}</span>
        <PopupSelect label={field.name || field.path} value={choices[field.path] ?? ""} onValueChange={(head) => setChoices((current) => ({ ...current, [field.path]: head }))}
          items={Object.entries(field.values).map(([head, value]) => ({ value: head, label: head.slice(0, 7) + ": " + (value || "Removed") }))} />
      </div>))}
      {details?.error && <FieldError>{errorText(details.error)} <button type="button" onClick={() => void details.refetch()}>Retry</button>{traceOf(details.error) && <> · Trace {traceOf(details.error)}</>}</FieldError>}
      {resolve.isPending && <Working label="Resolving pack revisions" since={resolve.submittedAt} />}
      <SheetActions>
        <Button type="button" onClick={close}>Close</Button>
        {view === "resolve" && <Button type="button" disabled={!fields.length || fields.some((field) => !choices[field.path])}
          onClick={() => { if (!resolve.isPending) resolve.mutate(choices) }}>Resolve revisions</Button>}
      </SheetActions>
    </SheetContent>
  </Sheet>
}
