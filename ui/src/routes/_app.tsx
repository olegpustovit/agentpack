import { lazy, Suspense, useEffect } from "react"
import { useQuery } from "@tanstack/react-query"
import { createFileRoute, Outlet, redirect, useRouter, useRouterState } from "@tanstack/react-router"
import { RowSkeleton } from "@/components/kit/feedback"
import { safeReturnTo } from "@/features/auth/return-to"
import { EventsProvider } from "@/features/events/use-events"
import { draftsQuery } from "@/features/sessions/package-queries"
import { AppShell, preloadCommandPalette } from "@/features/shell/shell"
import { routePosition } from "@/features/shell/views"

// Usage, machines and settings share one sidebar, kept mounted so its scroll and search survive.
const loadSystemLayout = () => import("@/features/system/system-layout")
const SystemLayout = lazy(loadSystemLayout)

function preloadViews(router: ReturnType<typeof useRouter>) {
  // Usage, Machines, Memory and Settings share the System page chunk.
  for (const to of ["/agents", "/agents/new-thread", "/agents/crew", "/sessions", "/system"] as const) {
    void router.preloadRoute({ to })
  }
  void router.preloadRoute({ to: "/agents/t/$threadId", params: { threadId: "preload" } })
  void router.preloadRoute({ to: "/agents/crew/$id", params: { id: "new" } })
  void router.preloadRoute({ to: "/machines/$machine", params: { machine: "local" } })
  void Promise.allSettled([
    loadSystemLayout(), preloadCommandPalette(),
    import("@/features/sessions/new-session-sheet"),
    import("@/features/conversation/conversation-pane"),
    import("@/features/terminal/terminal-pane"),
    import("@/features/terminal/terminal-panel"),
    import("@/features/settings/diagnostics-pane"),
  ])
}

export const Route = createFileRoute("/_app")({
  beforeLoad: ({ context, location }) => {
    if (!context.accountStatus.authenticated) {
      throw redirect({ to: "/login", search: { return_to: safeReturnTo(location.href) } })
    }
  },
  component: AppLayout,
})

function AppLayout() {
  // Keep drafts subscribed so reconnect catch-up refreshes pending installs in the session list.
  useQuery(draftsQuery)
  // Every view's code loads right after start, so switching views never waits on a download (AGENTS.md).
  const router = useRouter()
  useEffect(() => {
    const timer = setTimeout(() => preloadViews(router))
    return () => clearTimeout(timer)
  }, [router])
  return (
    <EventsProvider>
      <AppShell>
        <View />
      </AppShell>
    </EventsProvider>
  )
}

function View() {
  // The rendered match, not the URL: the URL moves first, and the page being left must not be rewrapped.
  const system = useRouterState({ select: (state) => routePosition(state.matches.at(-1)?.pathname ?? "").view === "system" })
  if (!system) return <Outlet />
  return (
    <Suspense fallback={<RowSkeleton className="mx-(--margin)" />}>
      <SystemLayout><Outlet /></SystemLayout>
    </Suspense>
  )
}
