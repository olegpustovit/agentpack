import { RowSkeleton } from "@/components/kit/feedback"
import { Link } from "@tanstack/react-router"
import { useMachines, identityQuery } from "@/features/machines/queries"
import { useQuery } from "@tanstack/react-query"
import { ApiError, LOCAL, traceOf } from "@/lib/api"
import { basename, harnessName, shortAge } from "@/lib/format"
import { cn } from "@/lib/utils"
import { projectDirectory } from "./git"
import { sessionLabel, type ListedSession } from "./group"
import { useSessionHistory } from "./queries"
import { sessionGlyphState } from "./session-status"
import { meta, word } from "./galley"

// Find is history: every word must match the chat's full title, project, machine, agent, "working", or the root it was started from.
export function matchesFind(session: ListedSession, find: string, root?: ListedSession): boolean {
  const text = [sessionLabel(session), session.title, session.project_key, basename(projectDirectory(session)), session.machineName, harnessName(session.harness),
    sessionGlyphState(session) === "running" && "working", root && sessionLabel(root)].filter(Boolean).join(" ").toLowerCase()
  return find.toLowerCase().split(/\s+/).every((part) => text.includes(part))
}

// Closed and cold-stored chats matching Find, for the end of the one list. Mount it only while finding:
// it reads the paged history. `shown` holds the ids the list already has.
export function OlderChats({ find, shown }: { find: string; shown: ReadonlySet<string> }) {
  const machines = useMachines()
  const localID = useQuery(identityQuery).data?.node.id
  const { data, error, isPending, isFetchingNextPage, isFetchNextPageError, hasNextPage, fetchNextPage, refetch } = useSessionHistory()
  const rows = new Map<string, ListedSession>()
  for (const page of data?.pages ?? []) {
    for (const session of page.sessions) {
      const machine = !session.node_id || session.node_id === localID ? LOCAL : session.node_id
      const known = machines.find((item) => item.id === machine)
      const row = { ...session, machine, machineName: known?.name ?? machine, offline: session.reachable === false || known?.online === false }
      if (!shown.has(session.id) && matchesFind(row, find)) rows.set(session.id, row)
    }
  }
  const now = Date.now()
  return (
    <section aria-label="Older chats">
      <ul>
        {[...rows.values()].map((row) => (
          <li key={row.id}>
            <Link to="/sessions/$machine/$sessionId" params={{ machine: row.machine, sessionId: row.id }} className="flex min-h-(--row-h-2) flex-col justify-center px-(--margin) py-(--s2) hover:bg-(--press)">
              <span className="truncate text-(length:--t-body)">{sessionLabel(row)}</span>
              <span className={cn(meta, "truncate")}>{[row.last_used && shortAge(new Date(row.last_used), now), basename(projectDirectory(row)), machines.length > 1 && row.machineName, harnessName(row.harness)].filter(Boolean).join(" · ")}</span>
            </Link>
          </li>
        ))}
      </ul>
      <div className="px-(--margin)">
        {error instanceof ApiError && error.status === 404 ? <p className={meta}>Update agentpack to find older chats.</p>
          : error ? <p role="alert">Couldn't load older chats.{" "}<button type="button" className={word} onClick={() => void (isFetchNextPageError ? fetchNextPage({ cancelRefetch: false }) : refetch())}>Retry</button>{traceOf(error) && <> · Trace {traceOf(error)}</>}</p>
          : isPending || isFetchingNextPage ? <RowSkeleton />
          : hasNextPage && <button type="button" className={word} onClick={() => void fetchNextPage({ cancelRefetch: false })}>Find older</button>}
      </div>
    </section>
  )
}
