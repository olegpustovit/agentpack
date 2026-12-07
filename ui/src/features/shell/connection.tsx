import { useQuery, useQueryClient } from "@tanstack/react-query"
import { useEventsConnected, usePausedEvents } from "@/features/events/use-events"
import { nodesQuery } from "@/features/machines/queries"
import { ApiError } from "@/lib/api"

// Healthy is the normal state and takes no space.
export function ConnectionWords() {
  const live = useEventsConnected()
  const paused = usePausedEvents()
  const nodes = useQuery(nodesQuery(live))
  const queryClient = useQueryClient()
  // A network failure (not an HTTP status) means the gateway itself did not answer.
  const unreachable = nodes.error !== null && !(nodes.error instanceof ApiError)
  if (!unreachable && !paused) return null
  return (
    <p role="status" className="flex shrink-0 items-center gap-(--s2) px-(--margin) text-(length:--t-meta) font-semibold">
      {unreachable ? "offline" : "live updates paused"} ·
      <button type="button" className="min-h-(--ctl) underline underline-offset-4"
        onClick={() => { paused?.reconnect(); void queryClient.invalidateQueries() }}>
        retry
      </button>
    </p>
  )
}
