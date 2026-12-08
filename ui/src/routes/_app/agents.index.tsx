import { createFileRoute, Navigate } from "@tanstack/react-router"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { byAttention, useCrewThreads } from "@/features/threads/queries"

// Desktop opens the thread that needs you, else the newest. A phone shows the list.
export const Route = createFileRoute("/_app/agents/")({ component: Open })

function Open() {
  const { threads, isPending, isError } = useCrewThreads()
  const phone = useIsPhone()
  if (phone || isPending || isError) return null
  const first = byAttention(threads)[0]
  return first ? <Navigate to="/agents/t/$threadId" params={{ threadId: first.id }} search={true} replace /> : <Navigate to="/agents/new-thread" replace />
}
