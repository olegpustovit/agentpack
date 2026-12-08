import { createRootRouteWithContext, Outlet } from "@tanstack/react-router"
import type { QueryClient } from "@tanstack/react-query"
import { RowSkeleton } from "@/components/kit/feedback"
import { GatewayUnavailable, PageNotFound } from "@/features/auth/recovery"
import { statusQuery } from "@/features/status/queries"

export const Route = createRootRouteWithContext<{ queryClient: QueryClient }>()({
  beforeLoad: ({ context: { queryClient } }) => {
    const cached = queryClient.getQueryData(statusQuery.queryKey)
    if (cached && (cached.authenticated || !queryClient.getQueryState(statusQuery.queryKey)?.isInvalidated)) return { accountStatus: cached }
    return queryClient.fetchQuery(statusQuery).then((status) => ({ accountStatus: status }))
  },
  pendingMs: 0,
  pendingMinMs: 0,
  pendingComponent: () => (
    <div data-slot="app-boot" aria-busy="true" className="grid min-h-dvh grid-cols-[var(--list-w)_minmax(0,1fr)] bg-(--bg) max-[760px]:grid-cols-1">
      <RowSkeleton className="mx-(--margin) mt-(--s8)" />
      <main className="page max-[760px]:hidden">
        <RowSkeleton lines={2} className="max-w-80" />
        <RowSkeleton lines={2} className="max-w-80" />
      </main>
    </div>
  ),
  component: () => <Outlet />,
  errorComponent: ({ error }) => <GatewayUnavailable error={error instanceof Error ? error : undefined} />,
  notFoundComponent: PageNotFound,
})
