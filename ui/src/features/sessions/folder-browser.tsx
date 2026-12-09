import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react"
import { useQuery, useQueryClient } from "@tanstack/react-query"
import { RowSkeleton } from "@/components/kit/feedback"
import { useIntent } from "@/lib/intent"
import type { Machine } from "@/features/machines/queries"
import { api, ApiError, routeMissing, traceOf } from "@/lib/api"
import type { ProjectRow } from "@/lib/api-types"
import { basename } from "@/lib/format"
import { cn } from "@/lib/utils"
import { object, string } from "@/lib/validate"
import { isFolderPath, matchingFolders, parentFolderInput, splitFolderPath, withFolderSeparator } from "./folder-path"
import { foldersQuery } from "./queries"
import { placeKey, stubRow } from "./rules"
import { meta, quiet } from "./galley"

type FolderChoice = { name: string; go?: string; row?: ProjectRow; git?: string; pack?: boolean; recent?: boolean }

export function useFolderBrowser(machine: Machine | undefined, needsUpdate: boolean, browsing: boolean, query: string, projects: ProjectRow[]) {
  const [selection, setSelection] = useState({ key: "", index: 0 })
  const [showHidden, setShowHidden] = useState(false)
  const machineId = machine?.id ?? ""
  const machineName = machine?.name ?? "this machine"
  const absolute = isFolderPath(query)
  const { dir, segment } = splitFolderPath(query)
  const listing = useQuery({ ...foldersQuery(machineId, dir), enabled: browsing && absolute && machine?.online === true && !needsUpdate })
  const data = listing.data
  const queryClient = useQueryClient()
  const refresh = ({ machine, dir }: { machine: string; dir: string }) => void queryClient.invalidateQueries({ queryKey: foldersQuery(machine, dir).queryKey, exact: true })
  const creation = useIntent({
    request: async ({ machine, parent, name }: { machine: string; dir: string; parent: string; name: string }) => {
      const created = object(await api<unknown>("/api/folders", { machine, body: { parent, name }, signal: AbortSignal.timeout(15_000) }), "created folder")
      return string(created.path, "created folder path")
    },
    accepted: (_, input) => refresh(input),
    failed: (error, input) => { if (error instanceof ApiError && error.status === 409) refresh(input) },
  })
  const key = `${machineId}\0${query}`
  const choices: FolderChoice[] = []
  const error = browsing && !absolute
    ? "Enter an absolute path or start with ~/."
    : machine && !machine.online
      ? `${machineName} is offline. Choose an online machine to browse.`
      : (needsUpdate || routeMissing(listing.error))
        ? `Update Agentpack on ${machineName} to browse its folders`
        : listing.error instanceof ApiError && listing.error.status === 404
          ? `No folder ${dir} on ${machineName}.`
          : listing.error?.message
  if (browsing && data && !error) {
    const recent = new Map(projects.map((row) => [placeKey(machineId, row.directory), row]))
    if (!segment && data.row) {
      choices.push({ name: basename(data.path) || data.path, row: data.row, git: data.row.git?.branch, recent: recent.has(placeKey(machineId, data.path)) })
    }
    for (const entry of matchingFolders(data.entries, segment, showHidden)) {
      const path = data.path ? withFolderSeparator(data.path) + entry.name : entry.name
      choices.push({ ...entry, go: withFolderSeparator(dir + entry.name), recent: recent.has(placeKey(machineId, path)) })
    }
  }
  const active = selection.key === key && choices.length ? Math.min(selection.index, choices.length - 1) : 0
  return {
    active, browsing, choices, creation, listing: data, dir, segment, error, machineId, machineName,
    showHidden, setShowHidden, listingError: listing.error,
    retry: listing.isError && !routeMissing(listing.error) ? listing.refetch : undefined,
    moved: selection.key === key,
    select: (index: number) => setSelection({ key, index }),
    reset: () => setSelection({ key: "", index: 0 }),
  }
}

export function FolderBrowser({ browser, query, setQuery, setBrowsing, pick, machines, onMachine }: {
  browser: ReturnType<typeof useFolderBrowser>
  query: string
  setQuery: (query: string) => void
  setBrowsing: (browse: boolean) => void
  pick: (machine: string, row: ProjectRow, folderReady?: () => Promise<string>) => void
  machines: Machine[]
  onMachine: (id: string) => void
}) {
  const id = useId()
  const aside = useRef<HTMLElement>(null)
  const { active, browsing, choices, creation, listing: data, dir, segment, error, machineId, machineName, moved, select, reset } = browser
  const canCreate = Boolean(!error && data?.path && segment.trim() && segment !== "." && segment !== ".." && !data.entries.some((entry) => entry.name === segment))
  const parent = segment ? dir : parentFolderInput(dir) ?? (data?.parent ? withFolderSeparator(data.parent) : undefined)
  useEffect(() => {
    if (browsing) aside.current?.querySelector("input")?.focus()
  }, [browsing])

  useEffect(() => {
    if (browsing && moved && choices.length) {
      document.getElementById(`${id}-${active}`)?.scrollIntoView({ block: "nearest" })
    }
  }, [active, browsing, choices.length, id, moved])

  function commit(choice: FolderChoice) {
    reset()
    if (choice.go) setQuery(choice.go)
    else if (choice.row) pick(machineId, choice.row)
    aside.current?.querySelector("input")?.focus()
  }

  function createFolder() {
    if (!canCreate || !data) return
    const input = { machine: machineId, dir, parent: data.path, name: segment }
    let pending: Promise<string> | undefined
    function folderReady() {
      if (pending) return pending
      pending = creation.mutateAsync(input).catch((error: unknown) => {
        pending = undefined
        throw error
      })
      return pending
    }
    reset()
    pick(machineId, stubRow(withFolderSeparator(input.parent) + input.name), folderReady)
    void folderReady().catch(() => undefined)
  }

  function onKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "Escape") {
      event.preventDefault()
      event.stopPropagation()
      setBrowsing(false)
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault()
      if (choices.length) {
        const step = event.key === "ArrowDown" ? 1 : -1
        select((active + step + choices.length) % choices.length)
      }
    } else if ((event.key === "Enter" && !event.ctrlKey && !event.metaKey) || (event.key === "Tab" && !event.shiftKey)) {
      const choice = choices[active]
      if (event.key === "Tab" && !choice?.go) return
      event.preventDefault()
      if (choice) commit(choice)
    } else if (event.key === "Backspace" && !event.metaKey && !event.ctrlKey && event.currentTarget.selectionStart === query.length) {
      const parent = parentFolderInput(query)
      if (parent) {
        event.preventDefault()
        reset()
        setQuery(parent)
      }
    }
  }

  return (
    <aside ref={aside} aria-label="Browse folders" className="flex shrink-0 flex-col">
      <div className="flex flex-wrap items-center gap-x-(--s4) px-(--s4)">
        <button type="button" onClick={() => setBrowsing(false)} className={quiet}>‹ Projects</button>
        {parent && <button type="button" onClick={() => setQuery(parent)} className={quiet}>Go up</button>}
        {machines.filter((machine) => machines.length > 1 && machine.id !== machineId).map((machine) => (
          <button key={machine.id} type="button" onClick={() => onMachine(machine.id)} className={quiet}>on {machine.name}</button>
        ))}
      </div>
      <input type="text" aria-label="Folder path" autoComplete="off" spellCheck={false} aria-controls={id} value={query}
        onChange={(event) => { reset(); setQuery(event.target.value) }} onKeyDown={onKeyDown}
        className="mx-(--s4) min-h-(--ctl) shrink-0 border-b-2 border-(--edge) bg-transparent outline-none focus:border-(--ring)" />
      <div id={id} className="py-(--s2)">
        <p aria-label="Current folder" className={cn(meta, "px-(--s4) wrap-anywhere")}>{machineName} · {data?.path ?? dir}</p>
        {error ? <>
          <p role="alert" className="px-(--s4) py-(--s2) wrap-anywhere">{error}{traceOf(browser.listingError) && <> · Trace {traceOf(browser.listingError)}</>}</p>
          {browser.retry && <button type="button" onClick={() => void browser.retry?.()} className="flex min-h-(--ctl) w-full shrink-0 cursor-pointer items-baseline gap-(--s3) px-(--s4) py-(--s2) text-left hover:bg-(--press)">Retry</button>}
        </> : <>
          {!data && <RowSkeleton className="mx-(--s4)" />}
          {choices.map((choice, index) => (
            <button key={choice.name + index} id={`${id}-${index}`} type="button" aria-current={active === index || undefined} onClick={() => commit(choice)}
              className="flex min-h-(--ctl) w-full shrink-0 cursor-pointer items-baseline gap-(--s3) px-(--s4) py-(--s2) text-left hover:bg-(--press) aria-[current]:bg-(--press)">
              <span className="min-w-0 flex-1 truncate">{!choice.go && <strong>Use this folder </strong>}{choice.name}</span>
              <span className={cn(meta, "shrink-0 truncate")}>{[choice.git, choice.recent && "project"].filter(Boolean).join(" · ")}</span>
            </button>
          ))}
          {canCreate && <button type="button" onClick={createFolder} className="flex min-h-(--ctl) w-full shrink-0 cursor-pointer items-baseline gap-(--s3) px-(--s4) py-(--s2) text-left hover:bg-(--press)">{`Create folder “${segment}”`}</button>}
          {data && !choices.length && <p className={cn(meta, "px-(--s4) wrap-anywhere")}>{segment ? `No folder starting with “${segment}”.` : "No folders here."}</p>}
          {data?.entries.some((entry) => entry.hidden) && (
            <label className={cn(meta, "flex min-h-(--ctl) items-center gap-(--s2) px-(--s4)")}>
              <input type="checkbox" checked={browser.showHidden} onChange={(event) => browser.setShowHidden(event.target.checked)} />
              Show hidden folders
            </label>
          )}
          {data?.truncated && <p className={cn(meta, "px-(--s4)")}>Showing the first 1,000 folders.</p>}
        </>}
      </div>
    </aside>
  )
}
