import { useState } from "react"
import { FieldError } from "@/components/kit/forms"
import { ConfirmAlert, ConfirmAlertContent } from "@/components/kit/overlays"
import { Pending } from "@/components/kit/feedback"
import { Input } from "@/components/ui/input"
import { Group } from "@/features/system/row"
import type { ArtifactItem } from "@/lib/api-types"
import { basename } from "@/lib/format"
import { newIntentID } from "@/lib/intent"
import { cn } from "@/lib/utils"
import { label, meta as metaText, primary, quiet, word } from "./galley"

// One save or move the person started, shown in place until the listing reads it back. `operation` makes a retry
// idempotent; a move carries the digest of the preview its confirmation showed.
export type LocalChange = {
  items: ArtifactItem[]
  name: string
  move: boolean
  operation: string
  // Save again appends a revision to this package.
  package?: { id: string; revision: string }
  digest?: Promise<string>
}

export type LocalRejection = { key: string; items: string[]; name: string; message: string }

const kinds = [["skill", "Skills"], ["command", "Commands"], ["agent", "Agents"]] as const
const packageName = /^[a-z][a-z0-9]*(?:-[a-z0-9]+)*$/

// "4 skills, 1 command"
export function counted(items: Pick<ArtifactItem, "kind">[]): string {
  return kinds.map(([kind]) => [kind, items.filter((item) => item.kind === kind).length] as const)
    .filter(([, count]) => count > 0).map(([kind, count]) => `${count} ${kind}${count === 1 ? "" : "s"}`).join(", ")
}

const provider = (module: string) => basename(module)
const blocker = (item: ArtifactItem) => item.blockers[0] && (item.blockers[0].target ? <>links to <code className="text-(length:--t-meta)">{item.blockers[0].target}</code></> : item.blockers[0].code.replaceAll("_", " "))

// What the checkout keeps in .claude/ and .agents/. Tapping rows selects them; a selection saves to the Library as one
// package, or moves out of the repo into one. A saved row names its package; a Changed row saves again the same way.
// A blocked item is listed with its reason and can't be picked.
export function LocalGroup({ project, items, pending, canMove, rejected, preview, onSave }: {
  project: string
  items: ArtifactItem[]
  pending: LocalChange[]
  canMove: boolean
  rejected?: LocalRejection
  preview: (change: LocalChange) => Promise<string>
  onSave: (change: LocalChange) => void
}) {
  const [selected, setSelected] = useState<string[]>([])
  const [name, setName] = useState<string>()
  const [problem, setProblem] = useState("")
  const [confirm, setConfirm] = useState<LocalChange>()
  const [seenRejected, setSeenRejected] = useState<string>()
  if (rejected && rejected.key !== seenRejected) {
    setSeenRejected(rejected.key)
    setSelected(rejected.items)
    setName(rejected.name)
    setProblem(rejected.message)
  }
  const moving = new Set(pending.filter((change) => change.move).flatMap((change) => change.items.map((item) => item.id)))
  const saving = new Map(pending.filter((change) => !change.move).flatMap((change) => change.items.map((item) => [item.id, change.name] as const)))
  const shown = items.filter((item) => !moving.has(item.id))
  if (shown.length === 0) return null

  const open = shown.filter((item) => item.blockers.length === 0)
  const chosen = open.filter((item) => selected.includes(item.id))
  const saved = [...new Map(items.flatMap((item) => item.saved).map((entry) => [entry.id, entry])).values()]
  // The selection's package, else the one package saved from here, else a new one named for the project.
  const target = name ?? chosen.flatMap((item) => item.saved)[0]?.name ?? (saved.length === 1 ? saved[0]!.name : project.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, ""))
  // A name saved from here adds a revision with its other items still in the repo; the button names it.
  const existing = saved.find((entry) => entry.name === target)
  const clear = () => {
    setSelected([])
    setName(undefined)
    setProblem("")
  }
  const toggle = (id: string) => {
    setSelected(selected.includes(id) ? selected.filter((item) => item !== id) : [...selected, id])
    setProblem("")
  }
  function submit(move: boolean) {
    if (!packageName.test(target) || target.length > 48) return setProblem("Use lowercase letters, numbers and single hyphens, starting with a letter.")
    // A revision carries the whole package, and a move takes all of it: a copy left here would load twice.
    const members = existing ? open.filter((item) => item.saved.some((entry) => entry.id === existing.id) && !chosen.includes(item)) : []
    const provided = [...chosen, ...members].filter((item) => item.duplicates.length > 0)
    if (move && provided[0]) return setProblem(`${provided.map((item) => item.name).join(", ")} already come${provided.length === 1 ? "s" : ""} with ${provider(provided[0].duplicates[0]!.module)}, so moving would load two copies.`)
    const change: LocalChange = { items: [...chosen, ...members], name: target, move, operation: newIntentID(), package: existing && { id: existing.id, revision: existing.revision } }
    if (!move) {
      onSave(change)
      return clear()
    }
    // The server previews while the person reads the confirmation; Move out submits that preview's digest.
    const digest = preview(change)
    digest.catch(() => {})
    setConfirm({ ...change, digest })
  }
  const groups = kinds.map(([kind, title]) => [title, shown.filter((item) => item.kind === kind)] as const).filter(([, rows]) => rows.length > 0)

  return (
    <Group title="In this repo" action={chosen.length > 0
      ? <button type="button" className={quiet} onClick={clear}>Clear</button>
      : open.length > 1 && <button type="button" className={quiet} onClick={() => setSelected(open.map((item) => item.id))}>Select all</button>}>
      <div onKeyDown={(event) => { if (event.key === "Escape" && chosen.length) { event.preventDefault(); clear() } }}>
        {groups.map(([title, rows]) => (
          <section key={title} aria-label={title}>
            {groups.length > 1 && <h3 className={cn(label, "pt-(--s4) pb-(--s1)")}>{title}</h3>}
            {rows.map((item) => {
              const on = chosen.includes(item)
              const savedTo = saving.get(item.id) ?? item.saved[0]?.name
              const changed = !saving.has(item.id) && item.saved.some((saved) => saved.state === "changed")
              const duplicate = item.duplicates[0]
              const blocked = blocker(item)
              const state = blocked ? "Blocked" : changed ? "Changed" : savedTo ? "Saved" : duplicate ? "Duplicate" : ""
              const meta = blocked || (duplicate ? `${duplicate.match === "exact" ? "same as" : "differs from"} ${provider(duplicate.module)}` : savedTo)
              const body = <>
                <span className={cn("set-state", changed ? "font-[650]" : metaText)}>{state}</span>
                <span className="set-label flex min-w-0 flex-1 flex-col">
                  <Pending pending={saving.has(item.id)} className={cn("truncate text-(length:--t-body)", on && "font-[650]", blocked && "text-(--text2)")}>{item.name}</Pending>
                  {meta && <span className={cn(metaText, "truncate")}>{meta}</span>}
                </span>
              </>
              const rowClass = "set-item -ml-[16px] flex min-h-(--row-h-2) w-[calc(100%+16px)] min-w-0 items-center gap-(--s4) border-l-[3px] border-transparent py-(--s2) pl-[13px] text-left"
              return blocked
                ? <div key={item.id} data-context-row data-context-copy className={rowClass}>{body}</div>
                : <button key={item.id} type="button" role="checkbox" aria-checked={on} aria-label={item.name} aria-description={[state, meta && typeof meta === "string" ? meta : ""].filter(Boolean).join(", ") || undefined}
                  onClick={() => toggle(item.id)} data-context-row data-context-copy
                  className={cn(rowClass, "cursor-pointer outline-none focus-visible:bg-(--press)", on && "border-(--text)")}>{body}</button>
            })}
          </section>
        ))}
        {chosen.length > 0 && (
          <div className="sticky bottom-0 flex flex-col gap-(--s2) bg-(--bg) py-(--s4)">
            <div className="flex flex-wrap items-center gap-(--s5)">
              <Input aria-label="Package name" value={target} spellCheck={false} autoComplete="off" className="w-56 max-[760px]:w-full"
                onChange={(event) => { setName(event.target.value.trim()); setProblem("") }}
                onKeyDown={(event) => { if (event.key === "Enter") submit(false) }} />
              <button type="button" className={primary} onClick={() => submit(false)}>{existing ? `Save to ${existing.name}` : "Save to Library"}</button>
              {canMove && <button type="button" className={cn(word, "self-center")} onClick={() => submit(true)}>Move out of repo</button>}
              <span className={metaText}>{counted(chosen)}</span>
            </div>
            {problem && <FieldError>{problem}</FieldError>}
          </div>
        )}
      </div>
      <ConfirmAlert open={Boolean(confirm)} onOpenChange={(next) => { if (!next) setConfirm(undefined) }}>
        {confirm && (
          <ConfirmAlertContent title={`Move ${counted(confirm.items)} out of ${project}?`} destructiveLabel="Move out"
            description={<>
              <span className="flex flex-col font-mono text-(length:--t-meta)">{confirm.items.flatMap((item) => item.paths).slice(0, 6).map((path) => <span key={path} className="truncate">{path}</span>)}</span>
              {confirm.items.flatMap((item) => item.paths).length > 6 && <span className="block text-(length:--t-meta)">and {confirm.items.flatMap((item) => item.paths).length - 6} more</span>}
            </>}
            onConfirm={() => {
              onSave(confirm)
              setConfirm(undefined)
              clear()
            }} />
        )}
      </ConfirmAlert>
    </Group>
  )
}
