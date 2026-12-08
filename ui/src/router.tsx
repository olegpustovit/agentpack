import { createRouter } from "@tanstack/react-router"
import { Banner } from "./components/kit/feedback"
import { Button } from "./components/ui/button"
import { createViewHistory } from "./features/shell/views"
import { routeTree } from "./routeTree.gen"
import { errorText, traceOf } from "./lib/api"
import { createQueryClient } from "./lib/query-client"
import { cacheBuildID } from "./lib/persist"
import { checkServedBuildAndRecover, staleChunk } from "./lib/stale-chunk"
import { reportError } from "./lib/telemetry"

export const queryClient = createQueryClient()

export const router = createRouter({
  routeTree,
  history: createViewHistory(),
  context: { queryClient },
  defaultPreload: "intent",
  defaultPreloadStaleTime: 0,
  // TanStack catches failed lazy route imports; Vite's unhandledrejection may never fire.
  defaultOnCatch: (error) => {
    reportError(error)
    if (staleChunk(error)) void checkServedBuildAndRecover(cacheBuildID)
  },
  defaultErrorComponent: ({ error, reset }) => {
    const trace = traceOf(error)
    return (
      <Banner tone="danger" action={<Button variant="ghost" onClick={reset}>Retry</Button>}>
        {`Couldn't open this view: ${errorText(error)}`}{trace && <> · Trace <code>{trace}</code></>}
      </Banner>
    )
  },
})

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router
  }
}
