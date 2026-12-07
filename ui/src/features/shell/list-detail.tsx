import type { ReactNode } from "react"
import { Link } from "@tanstack/react-router"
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
        <div role="region" aria-label="Sidebar" className="flex min-h-0 min-w-0 flex-col pt-(--s5)">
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

const word = "inline-flex min-h-(--ctl) items-center text-(length:--t-body) font-[650] hover:underline underline-offset-4"

function BackWord() {
  // A subagent view keeps its own way back to the chat.
  const { view } = useRoutePosition()
  if (view === "sessions" && new URLSearchParams(location.hash.split("?")[1]).has("sub")) return null
  return (
    <div className="shrink-0 px-(--margin)">
      <Link to="/sessions" data-ui="toolbar.back" className={word}>‹ Chats</Link>
    </div>
  )
}

// The view switch: one word. Offline machines are named beside it only when there are some.
function ColumnFoot() {
  const { view } = useRoutePosition()
  const offline = useMachines().filter((machine) => !machine.online).length
  return (
    <nav aria-label="Views" className="flex shrink-0 items-baseline justify-between gap-(--s4) px-(--margin) py-(--s4) max-[760px]:py-(--s2)">
      {view === "system"
        ? <Link to="/sessions" data-ui="toolbar.view-sessions" className={word}>‹ Chats</Link>
        : <Link to="/usage" data-ui="toolbar.view-system" className={word}>System</Link>}
      {offline > 0 && view !== "system" && (
        <Link to="/machines/topology" className="inline-flex min-h-(--ctl) items-center text-(length:--t-meta) text-(--text2) hover:underline">
          {plural(offline, "machine")} offline
        </Link>
      )}
    </nav>
  )
}
