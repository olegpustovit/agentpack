import { createFileRoute, Navigate, Outlet, useNavigate, useParams } from "@tanstack/react-router"
import { lazy, Suspense, useState } from "react"
import { RowSkeleton } from "@/components/kit/feedback"
import { SessionList } from "@/features/sessions/session-list"
import { useListedSessions } from "@/features/sessions/queries"
import { sessionGlyphState } from "@/features/sessions/session-status"
import { ListDetail } from "@/features/shell/list-detail"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { looseSearch } from "@/lib/search"

const NewChat = lazy(() => import("@/features/sessions/new-session-sheet").then((module) => ({ default: module.NewChat })))

function SessionsLayout() {
  const search = Route.useSearch()
  const { sessionId, folder } = useParams({ strict: false })
  const navigate = useNavigate()
  const isPhone = useIsPhone()
  const [draft, setDraft] = useState("")
  // An open chat or project wins over a New chat left in the search.
  const asked = search.new === "1" && !sessionId && !folder
  const launch = search.launch === "chat" || search.launch === "terminal" || search.launch === "worktree" ? search.launch : undefined
  const chat = (
    <NewChat key={`${search.machine}\0${search.folder}\0${search.with}\0${launch}`} initialLaunch={launch} initialMachine={search.machine} initialDirectory={search.folder} initialAgent={search.with} initialPrompt={draft} onPrompt={setDraft}
      onClose={asked ? () => void navigate({ to: ".", search: (prev) => ({ ...prev, new: undefined, with: undefined, machine: undefined, folder: undefined, launch: undefined }), replace: true }) : undefined} />
  )
  const loading = <RowSkeleton className="mx-(--margin)" />
  const newChat = <Suspense fallback={loading}>{chat}</Suspense>
  const { sessions, queries } = useListedSessions()
  const bare = !isPhone && !sessionId && !folder && !asked
  const waiting = bare ? sessions.find((session) => !session.closed_at && (!search.on || session.machine === search.on) && sessionGlyphState(session) === "needsYou") : undefined
  // A phone has one column: the new chat takes all of it, pushed in like every other page.
  // The page mounts with its content, so the push carries the form rather than an empty sheet.
  if (isPhone && asked) return <Suspense fallback={loading}><div data-slot="page" className="flex h-full min-h-0 min-w-0 flex-1 flex-col">{chat}</div></Suspense>

  return (
    <ListDetail list={<SessionList />}>
      {waiting ? <Navigate to="/sessions/$machine/$sessionId" params={{ machine: waiting.machine, sessionId: waiting.id }} search={true} replace />
        : asked || (bare && !queries.firstLoadPending) ? newChat : <Outlet />}
    </ListDetail>
  )
}

export const Route = createFileRoute("/_app/sessions")({
  // machine and folder preselect where New chat starts. Child routes add their own keys.
  validateSearch: looseSearch({
    q: "text",
    group: "text",
    agent: "text",
    status: "text",
    host: "text",
    tab: "text",
    new: "flag",
    launch: "text",
    machine: "text",
    folder: "text",
    // The personal agent New chat starts with.
    with: "text",
    // Old History links still parse; they land on the one list.
    view: "text",
    find: "text",
    project: "text",
    on: "text",
    by: "text",
  }),
  component: SessionsLayout,
})
