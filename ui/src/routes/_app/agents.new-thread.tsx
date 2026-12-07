import { createFileRoute } from "@tanstack/react-router"
import { NewThread } from "@/features/threads/new-thread"

export const Route = createFileRoute("/_app/agents/new-thread")({ component: NewThread })
