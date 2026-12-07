import { Link } from "@tanstack/react-router"
import { useEffect, useRef, type ReactNode } from "react"
import { useCrew } from "@/features/crew/store"
import { quiet, word } from "@/features/sessions/galley"
import { useIsPhone } from "./use-is-phone"
import { use as trackUse } from "@/lib/telemetry"
import { cn } from "@/lib/utils"

export const headWord = quiet

/** The Agents / Build switch, a plain "Build" title with no agents. Neither is current in System. */
export function ViewTabs({ view }: { view?: "agents" | "sessions" }) {
  const crew = useCrew().agents.length > 0
  const tab = (id: "agents" | "sessions", to: "/agents" | "/sessions", text: string) => (
    <Link to={to} data-ui={`toolbar.view-${id}`} aria-current={view === id ? "page" : undefined}
      className={cn("page-title hover:text-(--text)", view !== id && "font-semibold! text-(--text2)")}>{text}</Link>
  )
  if (crew) return <nav aria-label="Agents or Build" className="me-auto flex gap-(--s5)">{tab("agents", "/agents", "Agents")}{tab("sessions", "/sessions", "Build")}</nav>
  return view ? <h1 className="page-title me-auto">Build</h1> : tab("sessions", "/sessions", "Build")
}

export const columnHead = "mt-[20px] mb-(--s3) flex min-h-10 shrink-0 flex-wrap items-center gap-x-(--s5) px-(--s5) max-[760px]:mt-(--s3) max-[760px]:px-(--margin)"

/** The one sticky line over a chat or thread: avatar, name, meta; its actions end where the content column ends. */
export function StickyHead({ children, actions, back }: { children: ReactNode; actions?: ReactNode; back?: "/sessions" | "/agents" }) {
  const phone = useIsPhone()
  return (
    <header data-motion="continuum" data-head className="shrink-0 bg-(--bg) px-(--origin) max-[760px]:border-b max-[760px]:border-(--edge)">
      <div className="flex min-h-10 w-full max-w-(--measure) items-center gap-(--s5) max-[760px]:min-h-11">
        {phone && back && <Link to={back} data-ui="toolbar.back" aria-label={back === "/agents" ? "Back to Agents" : "Back to Build"} className={cn(word, "min-w-6 self-center text-(length:--t-head)")}>‹</Link>}
        <div className="flex min-w-0 flex-1 items-center gap-(--s4)">{children}</div>
        {actions}
      </div>
    </header>
  )
}

/** The left column's header line. */
export function ColumnHead({ view, create, find, onFind, findLabel, findHint }: {
  view: "agents" | "sessions"
  create: ReactNode
  find: string | null
  onFind: (next: string | null) => void
  findLabel: string
  findHint: string
}) {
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
  return (
    <header className={columnHead}>
      <ViewTabs view={view} />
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
