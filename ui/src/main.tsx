import "./demo" // prototype only: must run before anything touches fetch or storage
import "@fontsource-variable/source-sans-3/wght.css"
import "./index.css"
import "./motion.css"
import { StrictMode } from "react"
import { createRoot } from "react-dom/client"
import { QueryClientProvider } from "@tanstack/react-query"
import { RouterProvider } from "@tanstack/react-router"
import { safeReturnTo } from "./features/auth/return-to"
import { setUnauthorizedHandler } from "./lib/api"
import { terminalPool } from "./features/terminal/pool"
import { queryClient, router } from "./router"
import { breadcrumb, installTelemetry, reportError, setUseHandler } from "./lib/telemetry"
import { bindUsage, trackView, use as recordUse } from "./lib/ui-usage"
import { checkServedBuildAndRecover, recoverStaleChunk, staleChunk } from "./lib/stale-chunk"
import { configQuery } from "./lib/config"
import { cacheBuildID, forgetQueries, persistQueries, restoreQueries } from "./lib/persist"

installTelemetry(() => ({
  route: router.state.matches.at(-1)?.fullPath ?? "", search: router.state.location.search,
  ui_build_id: cacheBuildID || queryClient.getQueryData(configQuery.queryKey)?.ui_build_id || "dev",
}))
setUseHandler(recordUse)
bindUsage(() => router.state.matches.at(-1)?.fullPath ?? "")
router.subscribe("onBeforeNavigate", ({ fromLocation, toLocation }) => {
  if (fromLocation?.pathname === toLocation.pathname) return
  performance.clearMarks("agentpack:chat-switch")
  if (/^\/sessions\/[^/]+\/[^/]+$/.test(toLocation.pathname)) performance.mark("agentpack:chat-switch")
})
router.subscribe("onResolved", () => {
  const route = router.state.matches.at(-1)?.fullPath ?? ""
  breadcrumb({ kind: "navigate", name: route })
  trackView(route)
})

// A deploy removes the previous build's chunks, so an open tab fails its next lazy import:
// reload once to pick up the new build. The stamp stops a loop if the chunk is really broken.
window.addEventListener("vite:preloadError", (event) => {
  // Report first: the reload otherwise erases the only record of which chunk failed.
  reportError((event as Event & { payload?: unknown }).payload ?? new Error("Failed to fetch dynamically imported module"))
  // preventDefault only when reloading: otherwise Vite resolves the import as undefined
  // and TanStack hits `undefined is not an object (evaluating 'e[t??default]')`.
  if (recoverStaleChunk(true)) event.preventDefault()
})
// Safari has no vite:preloadError. configQuery is staleTime:Infinity, so fetch a fresh build id.
// A failed check must not swallow the rejection (no preventDefault here).
window.addEventListener("unhandledrejection", (event) => {
  if (!staleChunk(event.reason)) return
  void checkServedBuildAndRecover(cacheBuildID)
})

// A 401 ends the session: close every terminal socket before the login screen takes over.
setUnauthorizedHandler(() => {
  terminalPool.disposeAll()
  forgetQueries()
  const { pathname, href } = router.history.location
  // Old requests can still return 401 while the login route is loading its status.
  if (pathname === "/login") return
  queryClient.clear()
  void router.navigate({ to: "/login", search: { return_to: safeReturnTo(href) }, replace: true })
})

// Secure origins only; on a plain-HTTP tailnet address registration fails and the app just loads from the network.
if ("serviceWorker" in navigator) {
  void navigator.serviceWorker
    .register("/sw.js")
    .then(() => import("@/features/settings/push"))
    .then((push) => push.renewPushSubscription())
    .catch(() => undefined)
}

const build = cacheBuildID || "dev"
void restoreQueries(queryClient, build).finally(() => {
  persistQueries(queryClient, build)
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <QueryClientProvider client={queryClient}>
        <RouterProvider router={router} />
      </QueryClientProvider>
    </StrictMode>,
  )
})
