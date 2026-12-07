import { createFileRoute, Outlet } from "@tanstack/react-router"
import { SessionList } from "@/features/sessions/session-list"
import { ListDetail } from "@/features/shell/list-detail"

// The builder is a work pane beside the chats, like New chat.
export const Route = createFileRoute("/_app/agents")({
  component: () => <ListDetail list={<SessionList />}><Outlet /></ListDetail>,
})
