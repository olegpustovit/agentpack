import { createFileRoute, Navigate } from "@tanstack/react-router"
import { useIsPhone } from "@/features/shell/use-is-phone"
import { byAttention, useThreads } from "@/features/threads/store"

// Desktop opens the thread that needs you, else the newest. A phone shows the list.
export const Route = createFileRoute("/_app/agents/")({ component: Open })

function Open() {
  const first = byAttention(useThreads())[0]
  const phone = useIsPhone()
  if (phone) return null
  return first ? <Navigate to="/agents/t/$threadId" params={{ threadId: first.id }} search={true} replace /> : <Navigate to="/agents/new-thread" replace />
}
