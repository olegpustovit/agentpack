import { Link } from "@tanstack/react-router"
import { useEffect, useRef, type ReactNode } from "react"
import { useCrew } from "@/features/crew/store"
import { use as trackUse } from "@/lib/telemetry"
import { cn } from "@/lib/utils"

export const headWord = "inline-flex min-h-(--ctl) items-center text-(length:--t-body) font-bold text-(--text) hover:bg-(--press)"

/** The left column's header line. Its title is the Agents / Build switch once you have an agent. */
export function ColumnHead({ view, create, find, onFind, findLabel, findHint }: {
  view: "agents" | "sessions"
  create: ReactNode
  find: string | null
  onFind: (next: string | null) => void
  findLabel: string
  findHint: string
}) {
  const crew = useCrew().agents.length > 0
  const input = useRef<HTMLInputElement>(null)
  const open = () => { onFind(find ?? ""); requestAnimationFrame(() => input.current?.focus()) }
  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "f") {
        event.preventDefault()
        trackUse("key.find")
        open()
      }
    }
    window.addEventListener("keydown", onKey)
    return () => window.removeEventListener("keydown", onKey)
  })
  const tab = (id: "agents" | "sessions", to: "/agents" | "/sessions", label: string) => (
    <Link to={to} data-ui={`toolbar.view-${id}`} aria-current={view === id ? "page" : undefined}
      className={cn("page-title hover:text-(--text)", view !== id && "font-semibold! text-(--text2)")}>{label}</Link>
  )
  return (
    <header className="mt-[20px] mb-(--s3) flex min-h-10 shrink-0 flex-wrap items-center gap-x-(--s5) px-(--s5) max-[760px]:mt-(--s3) max-[760px]:px-(--margin)">
      {crew ? (
        <nav aria-label="Agents or Build" className="me-auto flex gap-(--s5)">{tab("agents", "/agents", "Agents")}{tab("sessions", "/sessions", "Build")}</nav>
      ) : <h1 className="page-title me-auto">Build</h1>}
      {create}
      {find === null ? (
        <button type="button" data-ui="sidebar.view-options" className={headWord} onClick={open}>Find</button>
      ) : (
        <input ref={input} aria-label={findLabel} placeholder={findHint} value={find}
          onChange={(event) => onFind(event.currentTarget.value)}
          onKeyDown={(event) => { if (event.key === "Escape") onFind(null) }}
          onBlur={() => { if (!find) onFind(null) }}
          className="order-last min-h-(--ctl) w-full min-w-0 border-0 border-b-2 border-(--edge) bg-transparent text-(length:--t-body) outline-none placeholder:text-(--text2)" />
      )}
    </header>
  )
}
