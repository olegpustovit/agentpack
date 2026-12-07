import type { ReactNode } from "react"
import { Link } from "@tanstack/react-router"
import { useCrew } from "@/features/crew/store"
import { useMachines } from "@/features/machines/queries"
import { plural } from "@/lib/format"
import { ActivityViewer } from "./activity"
import { ConnectionWords } from "./connection"
import { PageHead } from "./toolbar-slot"
import { useIsPhone } from "./use-is-phone"
import { useRoutePosition } from "./views"

// The app frame. `list` fills the left column (the whole screen on a phone), `children` the work.
// The frame owns the words around them (offline, activity, System / ‹ Chats); routes never draw them.
export function ListDetail({ list, children }: { list: ReactNode; children: ReactNode }) {
  const phone = useIsPhone()
  const { view, detail } = useRoutePosition()
  if (!phone) {
    return (
      <div className="grid h-full min-h-0 grid-cols-[var(--column,var(--list-w))_minmax(0,1fr)] grid-rows-[minmax(0,1fr)]">
        <div role="region" aria-label="Sidebar" className="flex min-h-0 min-w-0 flex-col">
          <ConnectionWords />
          <div className="flex min-h-0 flex-1 flex-col">{list}</div>
          <ActivityViewer />
          <ColumnFoot />
        </div>
        <Work>{children}</Work>
      </div>
    )
  }
  const back = detail || view === "system"
  return (
    <div className="flex h-full min-h-0 min-w-0 flex-col pt-(--safe-t) pb-(--safe-b)">
      {back && <BackWord />}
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
  return (
    <div data-slot="page" className="flex h-full min-h-0 min-w-0 flex-1 flex-col">
      <PageHead />
      <div className="min-h-0 flex-1">{children}</div>
    </div>
  )
}

const word = "inline-flex min-h-(--ctl) items-center text-(length:--t-body) font-bold hover:bg-(--press)"

function BackWord() {
  // A subagent view keeps its own way back to the chat.
  const { view } = useRoutePosition()
  const crew = useCrew().agents.length > 0
  if (view === "sessions" && new URLSearchParams(location.hash.split("?")[1]).has("sub")) return null
  return (
    <div className="shrink-0 px-(--margin)">
      {view === "agents"
        ? <Link to={crew ? "/agents" : "/sessions"} data-ui="toolbar.back" className={word}>‹ {crew ? "Agents" : "Build"}</Link>
        : <Link to="/sessions" data-ui="toolbar.back" className={word}>‹ Build</Link>}
    </div>
  )
}

// Where else there is to go. Offline machines are named beside it only when there are some.
function ColumnFoot() {
  const { view } = useRoutePosition()
  const offline = useMachines().filter((machine) => !machine.online).length
  const crew = useCrew().agents.length > 0
  // System's own column already lists these.
  if (view === "system") return null
  return (
    <nav aria-label="Views" className="flex shrink-0 items-center gap-(--s4) bg-(--bg) px-(--s5) py-(--s3) max-[760px]:px-(--margin) max-[760px]:py-(--s2)">
      {view === "agents" && crew && <Link to="/agents/crew" data-ui="toolbar.crew" className={word}>Crew</Link>}
      <Link to="/usage" data-ui="toolbar.view-system" className={word}>System</Link>
      {offline > 0 && (
        <Link to="/machines/topology" className="ms-auto inline-flex min-h-(--ctl) items-center text-(length:--t-meta) text-(--text2) hover:bg-(--press)">
          {plural(offline, "machine")} offline
        </Link>
      )}
    </nav>
  )
}
