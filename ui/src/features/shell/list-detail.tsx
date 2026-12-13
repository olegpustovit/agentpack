import { useLayoutEffect, useRef, type ReactNode } from "react"
import { leave } from "@/motion"
import { Link, useRouterState } from "@tanstack/react-router"
import { useCrewAvailable, useHasCrew } from "@/features/crew/queries"
import { cn } from "@/lib/utils"
import { ActivityViewer } from "./activity"
import { columnHead, ViewTabs } from "./column-head"
import { ConnectionWords } from "./connection"
import { PageHead } from "./toolbar-slot"
import { useIsPhone } from "./use-is-phone"
import { useRoutePosition } from "./views"

// The app frame. `list` fills the left column (the whole screen on a phone), `children` the work.
// The frame owns the words around them (connection, activity, System / ‹ Chats); routes never draw them.
export function ListDetail({ list, children }: { list: ReactNode; children: ReactNode }) {
  const phone = useIsPhone()
  const { view, detail } = useRoutePosition()
  if (!phone) {
    return (
      <div className="grid h-full min-h-0 grid-cols-[var(--column,var(--list-w))_minmax(0,1fr)] grid-rows-[minmax(0,1fr)]">
        <div role="region" aria-label="Sidebar" className="flex min-h-0 min-w-0 flex-col">
          <ConnectionWords />
          <div className="flex min-h-0 flex-1 flex-col overflow-hidden">{list}</div>
          <ActivityViewer />
          <ColumnFoot />
        </div>
        <Work>{children}</Work>
      </div>
    )
  }
  // System keeps the Agents / Build switch instead of a back word.
  const back = detail || view === "system"
  return (
    <div className="flex h-full min-h-0 min-w-0 flex-col pt-(--safe-t) pb-(--safe-b) [&:has([data-head])>[data-back]]:hidden">
      {view === "system" ? <div className={columnHead}><ViewTabs /></div> : back && <BackWord />}
      <ConnectionWords />
      {back && <ActivityViewer />}
      {detail ? <Work>{children}</Work> : (
        <>
          <PageHead />
          <div className="flex min-h-0 flex-1 flex-col">{list}</div>
          {!back && <><ActivityViewer /><ColumnFoot /></>}
        </>
      )}
    </div>
  )
}

function Work({ children }: { children: ReactNode }) {
  const page = useRef<HTMLDivElement>(null)
  // Back on a phone: the page leaves to the right while the list returns.
  useLayoutEffect(() => {
    const node = page.current
    return () => { if (matchMedia("(max-width: 760px)").matches) leave(node, "var(--shift-xl) 0", "--dur-2") }
  }, [])
  return (
    <div ref={page} data-slot="page" className="flex h-full min-h-0 min-w-0 flex-1 flex-col">
      <PageHead />
      <div className="min-h-0 flex-1">{children}</div>
    </div>
  )
}

const word = "inline-flex min-h-(--ctl) items-center text-(length:--t-body) font-bold hover:bg-(--press)"

function BackWord() {
  const { view } = useRoutePosition()
  const crew = useHasCrew()
  const path = useRouterState({ select: (state) => state.location.pathname })
  // A subagent view and the agent builder draw their own way back.
  if (view === "sessions" && new URLSearchParams(location.hash.split("?")[1]).has("sub")) return null
  if (path.startsWith("/agents/crew/")) return null
  return (
    <div data-back className="shrink-0 px-(--margin)">
      <Link to={view === "agents" && crew ? "/agents" : "/sessions"} data-ui="toolbar.back" className={word}>‹ {view === "agents" && crew ? "Agents" : "Build"}</Link>
    </div>
  )
}

// Where else there is to go. Machine availability lives in System → Machines, not here.
function ColumnFoot() {
  const { view } = useRoutePosition()
  const crewAvailable = useCrewAvailable()
  const crewPage = useRouterState({ select: (state) => state.location.pathname.startsWith("/agents/crew") })
  const here = (on: boolean) => ({ "aria-current": on ? "page" as const : undefined, className: cn(word, "border-b-2 border-transparent", on && "border-(--text)"), activeProps: {} })
  return (
    <nav data-context-row aria-label="Views" className="flex shrink-0 items-center gap-(--s6) border-t border-(--edge) bg-(--bg) px-(--s5) py-(--s3) max-[760px]:px-(--margin) max-[760px]:py-(--s2)">
      {crewAvailable && <Link to="/agents/crew" data-ui="toolbar.crew" data-context-label="Crew" {...here(crewPage)}>Crew</Link>}
      <Link to="/usage" data-ui="toolbar.view-system" data-context-label="System" data-context-shortcut="G 3" {...here(view === "system")}>System</Link>
    </nav>
  )
}
